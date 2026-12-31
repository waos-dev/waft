//! How an iOS app is signed, by who it is for: the simulator, ad hoc; the developer's own devices,
//! with the keychain's Apple Development certificate and a development profile, which Xcode gets
//! where none it stored will do (`provisioning.rs`); distribution, which Xcode signs as it
//! exports the app (`export.rs`), so the app is left unsigned here; or a store that signs the app
//! again for its user, such as AltStore or SideStore, ad hoc, with the entitlements the app asks for
//! (`build ipa --no-codesign`).
//!
//! Distribution is Xcode's to sign because its certificate may be one Apple keeps in the cloud,
//! which only Xcode signs with. A store that signs again replaces the signature, but reads the
//! entitlements the app asks for from it first, to check them against what its source lists.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};
use clap::ValueEnum;
use plist::{Dictionary, Value};

use super::IosDevice;
use super::minimum_version;
use super::profiles::{self, Signed};
use super::provisioning::{self, Request};
use crate::apple::{self, SigningIdentity, SigningSettings};
use crate::project::Project;

/// Who an iOS app is signed for.
#[derive(Clone, Copy, Debug)]
pub enum Signing<'a> {
    /// A simulator: ad hoc, with no certificate.
    Simulator,
    /// The developer's devices: the one named, which its profile must list, or any of the team's.
    Development(Option<&'a IosDevice>),
    /// Users: left unsigned, for Xcode to sign as it exports the app for an [`ExportMethod`].
    Distribution,
    /// Users of a store that signs the app again with its user's certificate: ad hoc, with no
    /// certificate, and the entitlements the app asks for.
    AdHoc,
}

/// How an `.ipa` is distributed, as `flutter build ipa --export-method` names it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum ExportMethod {
    /// Uploaded to App Store Connect, for TestFlight and the App Store.
    #[default]
    AppStore,
    /// Installed on the devices the distribution profile lists.
    AdHoc,
    /// Installed on the team's development devices.
    Development,
    /// Installed by an Apple Developer Enterprise Program organization's people.
    Enterprise,
}

impl ExportMethod {
    /// The `method` of Xcode's export options.
    pub(super) fn xcode_method(self) -> &'static str {
        match self {
            ExportMethod::AppStore => "app-store-connect",
            ExportMethod::AdHoc => "release-testing",
            ExportMethod::Development => "debugging",
            ExportMethod::Enterprise => "enterprise",
        }
    }
}

impl Signing<'_> {
    pub(super) fn triple(self) -> &'static str {
        match self {
            Signing::Simulator if cfg!(target_arch = "aarch64") => "aarch64-apple-ios-sim",
            Signing::Simulator => "x86_64-apple-ios",
            Signing::Development(_) | Signing::Distribution | Signing::AdHoc => "aarch64-apple-ios",
        }
    }

    pub(super) fn dir_name(self) -> &'static str {
        match self {
            Signing::Simulator => "ios-simulator",
            Signing::Development(_) => "ios",
            Signing::Distribution => "ios-distribution",
            Signing::AdHoc => "ios-ad-hoc",
        }
    }

    pub(super) fn platform_name(self) -> &'static str {
        match self {
            Signing::Simulator => "iphonesimulator",
            Signing::Development(_) | Signing::Distribution | Signing::AdHoc => "iphoneos",
        }
    }

    pub(super) fn supported_platform(self) -> &'static str {
        match self {
            Signing::Simulator => "iPhoneSimulator",
            Signing::Development(_) | Signing::Distribution | Signing::AdHoc => "iPhoneOS",
        }
    }
}

/// Signs `app` as `signing` says; an app for distribution is left for Xcode's export.
pub(super) fn sign(project: &Project, app: &Path, out: &Path, signing: Signing) -> Result<()> {
    match signing {
        Signing::Simulator => sign_ad_hoc(app, None),
        Signing::Development(device) => sign_for_development(project, app, out, device),
        Signing::Distribution => Ok(()),
        Signing::AdHoc => sign_for_a_store_that_signs_again(project, app, out),
    }
}

fn sign_ad_hoc(app: &Path, entitlements: Option<&Path>) -> Result<()> {
    apple::sign(
        app,
        &SigningSettings {
            identity: &SigningIdentity::AdHoc,
            hardened_runtime: false,
            entitlements,
            preserve_entitlements: false,
            timestamp: false,
        },
    )
}

/// Signs `app` ad hoc with the entitlements the app asks for and no more: the store shows its user
/// each one before it signs the app, and the profile it signs with grants what it is made for,
/// leave to be debugged among them, as a development profile does.
fn sign_for_a_store_that_signs_again(project: &Project, app: &Path, out: &Path) -> Result<()> {
    let entitlements = out.join("entitlements.plist");
    plist::to_file_xml(
        &entitlements,
        &Value::Dictionary(app_entitlements(project)?),
    )?;
    sign_ad_hoc(app, Some(&entitlements))
}

/// Signs `app` with the keychain's Apple Development certificate and a profile that lets it run on
/// `device`, or on the team's devices where none is named, and grants the entitlements the app asks
/// for: one Xcode stored, or else one Xcode gets now, as `flutter run` has Xcode get it.
fn sign_for_development(
    project: &Project,
    app: &Path,
    out: &Path,
    device: Option<&IosDevice>,
) -> Result<()> {
    let (identity, team) = apple::development_identity(project.ios.team.as_deref())?;
    let asked_for = app_entitlements(project)?;
    let entitlement_keys: Vec<String> = asked_for.keys().cloned().collect();
    let signed = Signed {
        bundle_id: &project.identifier,
        team: &team,
        device: device.map(|device| device.udid.as_str()),
        entitlements: &entitlement_keys,
    };
    let profile = match profiles::stored_profile(&signed) {
        Some(profile) => profile,
        None => {
            let request = Request {
                bundle_id: signed.bundle_id,
                team: signed.team,
                device: signed.device,
                minimum_version: &minimum_version(project),
                entitlements: project.ios.entitlements.as_deref(),
            };
            provisioning::obtain_profile(&request, &out.join("provisioning"))?;
            profiles::stored_profile(&signed).with_context(|| {
                format!(
                    "Xcode got no provisioning profile for {} (team {}) that Waft finds among those it stores{}",
                    signed.bundle_id,
                    signed.team,
                    granting(&entitlement_keys)
                )
            })?
        }
    };
    fs::copy(&profile.path, app.join("embedded.mobileprovision"))?;
    let entitlements = out.join("entitlements.plist");
    plist::to_file_xml(
        &entitlements,
        &development_entitlements(&project.identifier, &team, asked_for),
    )?;
    println!("signing with {} ({})", identity.name, profile.name);
    apple::sign(
        app,
        &SigningSettings {
            identity: &SigningIdentity::Keychain(identity),
            hardened_runtime: false,
            entitlements: Some(&entitlements),
            preserve_entitlements: false,
            timestamp: false,
        },
    )
}

/// The entitlements the app asks for in its `ios.entitlements` plist; none without one.
fn app_entitlements(project: &Project) -> Result<Dictionary> {
    let Some(path) = &project.ios.entitlements else {
        return Ok(Dictionary::new());
    };
    let value = Value::from_file(path)
        .with_context(|| format!("reading the iOS entitlements {}", path.display()))?;
    match value {
        Value::Dictionary(entitlements) => Ok(entitlements),
        _ => bail!(
            "the iOS entitlements {} are not a dictionary of entitlements",
            path.display()
        ),
    }
}

/// ", granting <keys>", for a message about a profile, where the app asks for any.
fn granting(keys: &[String]) -> String {
    if keys.is_empty() {
        String::new()
    } else {
        format!(", granting {}", keys.join(", "))
    }
}

/// What a development build is signed with: the entitlements the app asks for, `asked_for`, and
/// the ones the profile is made for, the app's id, its team and leave to be debugged, which win
/// where the app names one too, as they must match the profile.
fn development_entitlements(bundle_id: &str, team: &str, asked_for: Dictionary) -> Value {
    let mut entitlements = debuggable(asked_for);
    entitlements.insert(
        "application-identifier".to_owned(),
        Value::String(format!("{team}.{bundle_id}")),
    );
    entitlements.insert(
        "com.apple.developer.team-identifier".to_owned(),
        Value::String(team.to_owned()),
    );
    Value::Dictionary(entitlements)
}

/// `asked_for`, with leave to be debugged, which a development profile grants, whatever the app
/// says of it.
fn debuggable(asked_for: Dictionary) -> Dictionary {
    let mut entitlements = asked_for;
    entitlements.insert("get-task-allow".to_owned(), Value::Boolean(true));
    entitlements
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_export_method_is_xcodes_current_name_for_it() {
        assert_eq!(ExportMethod::default(), ExportMethod::AppStore);
        assert_eq!(ExportMethod::AppStore.xcode_method(), "app-store-connect");
        assert_eq!(ExportMethod::AdHoc.xcode_method(), "release-testing");
        assert_eq!(ExportMethod::Development.xcode_method(), "debugging");
        assert_eq!(ExportMethod::Enterprise.xcode_method(), "enterprise");
    }

    #[test]
    fn a_development_build_is_signed_with_the_apps_entitlements_under_its_own() {
        let mut asked_for = Dictionary::new();
        asked_for.insert(
            "com.apple.developer.kernel.increased-memory-limit".to_owned(),
            Value::Boolean(true),
        );
        asked_for.insert("get-task-allow".to_owned(), Value::Boolean(false));

        let signed_with = development_entitlements("com.example.app", "TEAM123456", asked_for);

        let signed_with = signed_with.as_dictionary().unwrap();
        assert_eq!(
            signed_with["com.apple.developer.kernel.increased-memory-limit"].as_boolean(),
            Some(true)
        );
        assert_eq!(signed_with["get-task-allow"].as_boolean(), Some(true));
        assert_eq!(
            signed_with["application-identifier"].as_string(),
            Some("TEAM123456.com.example.app")
        );
    }

    #[test]
    fn a_build_for_a_store_that_signs_again_is_for_a_device_in_a_folder_of_its_own() {
        let signing = Signing::AdHoc;
        assert_eq!(signing.triple(), "aarch64-apple-ios");
        assert_eq!(signing.platform_name(), "iphoneos");
        assert_eq!(signing.dir_name(), "ios-ad-hoc");
    }

    #[test]
    fn a_distribution_build_is_for_a_device_in_a_folder_of_its_own() {
        let signing = Signing::Distribution;
        assert_eq!(signing.triple(), "aarch64-apple-ios");
        assert_eq!(signing.dir_name(), "ios-distribution");
    }
}
