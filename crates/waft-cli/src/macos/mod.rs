//! macOS: the `.app`, and the disk image around it, put together and signed here as the iOS app
//! and the Android package are, and notarized when the environment holds the credentials.
//!
//! The bundle holds the app's executable in `Contents/MacOS`, its `Info.plist`, its icon and
//! resources in `Contents/Resources`, and the helpers and libraries it carries (`carried.rs`). It
//! is signed with `APPLE_SIGNING_IDENTITY`'s identity, else the keychain's Apple Development
//! certificate, so that permission grants such as Accessibility survive a rebuild, else ad hoc;
//! with an identity of the keychain's, under the hardened runtime. It is signed inside out: each
//! helper and library first, with no entitlements of its own, then the bundle, with the app's own
//! and the hardened runtime's leave to open each device it declares a usage description for. A build for distribution (`build macos`, `build dmg`) is
//! notarized when the environment holds the credentials (`notarization`); `run` never is.

mod disk_image;
mod notarization;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use plist::{Dictionary, Value};

use crate::apple::{self, SigningIdentity, SigningSettings};
use crate::cargo::{self, Artifact, Build, Target};
use crate::carried;
use crate::file_associations;
use crate::icons;
use crate::project::{Profile, Project};
use crate::tools;
use crate::usage_descriptions;

use notarization::Notarization;

/// The name of the app's icon in `Contents/Resources`.
const ICON_FILE: &str = "AppIcon.icns";

/// Builds the `.app` for distribution: signed, and notarized when the environment holds the
/// credentials.
pub fn build_app(project: &Project, profile: Profile) -> Result<PathBuf> {
    let signing = Signing::for_distribution(project)?;
    distributed_app(project, profile, &signing)
}

/// Builds the `.app` for distribution and the disk image around it, both signed, and both
/// notarized when the environment holds the credentials, as Apple advises for a disk image.
pub fn build_dmg(project: &Project, profile: Profile) -> Result<PathBuf> {
    let signing = Signing::for_distribution(project)?;
    let app = distributed_app(project, profile, &signing)?;
    let out = project.out_dir("dmg", profile);
    fs::create_dir_all(&out)?;
    let dmg = disk_image::make(project, &app, &out)?;
    if let Some(settings) = signing.disk_image_settings() {
        apple::sign(&dmg, &settings)?;
    }
    if let Some(notarization) = &signing.notarization {
        notarization.notarize_disk_image(&dmg)?;
    }
    Ok(dmg)
}

/// Builds the `.app` and runs its executable in place, the way Flutter's macOS runner does: the
/// process carries the bundle's identifier, icon, and `Info.plist`, and its stdio is the
/// terminal.
pub fn run(project: &Project, profile: Profile, args: &[String]) -> Result<()> {
    let signing = Signing::for_development(project)?;
    let app = make_app(project, profile, &signing)?;
    let executable = app.join("Contents/MacOS").join(&project.bin);
    let status = Command::new(&executable)
        .args(args)
        .status()
        .with_context(|| format!("could not start {}", executable.display()))?;
    if !status.success() {
        bail!("{} exited with {status}", project.name);
    }
    Ok(())
}

/// Who signs the bundle, and who notarizes it.
struct Signing {
    identity: SigningIdentity,
    /// `None` for a development build, and where the environment holds no credentials.
    notarization: Option<Notarization>,
}

impl Signing {
    /// For a build that runs here: no notarization.
    fn for_development(project: &Project) -> Result<Signing> {
        Ok(Signing {
            identity: signing_identity(project)?,
            notarization: None,
        })
    }

    /// For a build that is handed out: notarized when the environment holds the credentials,
    /// which only an identity named by `APPLE_SIGNING_IDENTITY`, a Developer ID, can be.
    fn for_distribution(project: &Project) -> Result<Signing> {
        let notarization = Notarization::from_env()?;
        if notarization.is_some() && !named_identity_is_set() {
            bail!(
                "notarizing needs a Developer ID: set APPLE_SIGNING_IDENTITY to the one to sign with"
            );
        }
        Ok(Signing {
            identity: signing_identity(project)?,
            notarization,
        })
    }

    /// How a disk image is signed: with the bundle's identity, when it is the keychain's; an
    /// image is not signed ad hoc.
    fn disk_image_settings(&self) -> Option<SigningSettings<'_>> {
        matches!(self.identity, SigningIdentity::Keychain(_)).then(|| SigningSettings {
            identity: &self.identity,
            hardened_runtime: false,
            entitlements: None,
            timestamp: self.notarization.is_some(),
        })
    }

    /// How the bundle is signed, with `entitlements`, and each helper and library in it, with
    /// none.
    fn settings<'a>(&'a self, entitlements: Option<&'a Path>) -> SigningSettings<'a> {
        SigningSettings {
            identity: &self.identity,
            hardened_runtime: matches!(self.identity, SigningIdentity::Keychain(_)),
            entitlements,
            timestamp: self.notarization.is_some(),
        }
    }
}

/// `APPLE_SIGNING_IDENTITY`'s identity, `-` meaning ad hoc; else the keychain's Apple
/// Development certificate; else ad hoc.
fn signing_identity(project: &Project) -> Result<SigningIdentity> {
    let identity = match crate::environment::var("APPLE_SIGNING_IDENTITY") {
        Some(named) if named == "-" => SigningIdentity::AdHoc,
        Some(named) => SigningIdentity::Keychain(apple::keychain_identity(&named)?),
        None => apple::development_identity(project.macos.team.as_deref())
            .map_or(SigningIdentity::AdHoc, |(identity, _)| {
                SigningIdentity::Keychain(identity)
            }),
    };
    match &identity {
        SigningIdentity::Keychain(identity) => println!("signing with {}", identity.name),
        SigningIdentity::AdHoc => println!("signing ad hoc"),
    }
    Ok(identity)
}

fn named_identity_is_set() -> bool {
    crate::environment::var("APPLE_SIGNING_IDENTITY").is_some_and(|named| named != "-")
}

/// The `.app` for distribution, notarized and stapled when `signing` holds credentials.
fn distributed_app(project: &Project, profile: Profile, signing: &Signing) -> Result<PathBuf> {
    let app = make_app(project, profile, signing)?;
    if let Some(notarization) = &signing.notarization {
        notarization.notarize_app(&app)?;
    }
    Ok(app)
}

/// The `.app` in `target/waft/macos/<profile>`, signed as `signing` says.
fn make_app(project: &Project, profile: Profile, signing: &Signing) -> Result<PathBuf> {
    if !cfg!(target_os = "macos") {
        bail!("macOS builds need macOS");
    }
    let minimum_version = minimum_version(project)?;
    let carried = carried::targets(&project.macos);
    let carried_targets: Vec<Target> = carried.iter().map(|carried| carried.target).collect();
    let (executable, carried_files) = cargo::build_with(
        &Build {
            project,
            package: &project.package,
            profile,
            triple: None,
            artifact: Artifact::Executable(&project.bin),
            env: compile_env(&minimum_version),
            link_inputs: Vec::new(),
        },
        &carried_targets,
    )?;
    let out = project.out_dir("macos", profile);
    let app = out.join(format!("{}.app", project.name));
    if app.exists() {
        fs::remove_dir_all(&app)?;
    }
    let contents = app.join("Contents");
    let resources = contents.join("Resources");
    fs::create_dir_all(contents.join("MacOS"))?;
    fs::create_dir_all(&resources)?;
    fs::copy(&executable, contents.join("MacOS").join(&project.bin))?;
    let icon = write_icon(project, &resources, &out)?;
    let info = apple::merge_info_plist(
        info_plist(project, icon, &minimum_version),
        project.macos.info_plist.as_deref(),
        &default_keys(),
    )?;
    plist::to_file_xml(contents.join("Info.plist"), &Value::Dictionary(info))?;
    copy_resources(project, &resources)?;
    for placed in carried::put_in(&contents, &carried, &carried_files)? {
        apple::sign(&placed, &signing.settings(None))?;
    }
    let entitlements = write_entitlements(project, &out)?;
    apple::sign(&app, &signing.settings(entitlements.as_deref()))?;
    Ok(app)
}

/// The bundle's `Info.plist`: what every Apple bundle has, and what a Mac app adds: its icon,
/// the system it needs, its high-resolution drawing, whether it stays out of the Dock, and the
/// kinds of file it opens.
/// The keys of a macOS app's `Info.plist` that are defaults, which the app's own overrides, besides
/// every bundle's (`apple::DEFAULT_KEYS`): drawing at the screen's resolution. Every other key
/// [`info_plist`] writes is Waft's, `LSMinimumSystemVersion` among them.
const DEFAULT_KEYS: [apple::KeyPath; 1] = [&["NSHighResolutionCapable"]];

/// Every default key of a macOS app's `Info.plist`.
fn default_keys() -> Vec<apple::KeyPath> {
    [&apple::DEFAULT_KEYS[..], &DEFAULT_KEYS[..]].concat()
}

/// The environment variable a macOS build takes the version it is compiled for from: rustc's, and
/// the C compilers' a build script runs.
const DEPLOYMENT_TARGET: &str = "MACOSX_DEPLOYMENT_TARGET";

/// The macOS version the app, its helpers and its libraries are compiled for, which its
/// `Info.plist` names as the least it runs on, so the two never differ: the app's
/// `minimum_version`, or else the Rust target's own, as rustc gives it for the package, which
/// follows a `MACOSX_DEPLOYMENT_TARGET` the environment sets.
fn minimum_version(project: &Project) -> Result<String> {
    if let Some(version) = &project.macos.minimum_version {
        return Ok(version.clone());
    }
    let printed = tools::output(
        Command::new("rustc")
            .args(["--print", "deployment-target"])
            .current_dir(&project.root),
        "rustc --print deployment-target",
    )?;
    printed
        .trim()
        .strip_prefix(&format!("{DEPLOYMENT_TARGET}="))
        .map(str::to_owned)
        .with_context(|| format!("rustc gave no deployment target, but `{}`", printed.trim()))
}

/// What each build of the app's code for macOS is given: the version it is compiled for.
fn compile_env(minimum_version: &str) -> Vec<(&'static str, String)> {
    vec![(DEPLOYMENT_TARGET, minimum_version.to_owned())]
}

fn info_plist(project: &Project, icon: Option<&str>, minimum_version: &str) -> Dictionary {
    let mut info = apple::info_plist(project);
    if let Some(icon) = icon {
        info.insert("CFBundleIconFile".into(), icon.into());
    }
    info.insert("LSMinimumSystemVersion".into(), minimum_version.into());
    info.insert("NSHighResolutionCapable".into(), true.into());
    if !project.file_associations.is_empty() {
        info.extend(file_associations::apple_info_plist(
            &project.file_associations,
            &project.identifier,
        ));
    }
    info
}

/// The app's icon as an `.icns` in `resources`, made by `iconutil` from every size of the app's
/// one PNG an `.iconset` holds, in a folder of `work`; `None` for an app without an icon.
fn write_icon(project: &Project, resources: &Path, work: &Path) -> Result<Option<&'static str>> {
    let Some(icon) = &project.icon else {
        return Ok(None);
    };
    let source = icons::load(icon)?;
    let iconset = work.join("AppIcon.iconset");
    if iconset.exists() {
        fs::remove_dir_all(&iconset)?;
    }
    fs::create_dir_all(&iconset)?;
    for (points, scale) in [16, 32, 128, 256, 512]
        .into_iter()
        .flat_map(|points| [(points, 1), (points, 2)])
    {
        let suffix = if scale == 2 { "@2x" } else { "" };
        let file = iconset.join(format!("icon_{points}x{points}{suffix}.png"));
        icons::write_resized(&source, points * scale, &file)?;
    }
    tools::run(
        Command::new("iconutil")
            .args(["--convert", "icns", "--output"])
            .arg(resources.join(ICON_FILE))
            .arg(&iconset),
        "iconutil",
    )?;
    Ok(Some(ICON_FILE))
}

/// Every resource file, at its path in the package, under `resources`.
fn copy_resources(project: &Project, resources: &Path) -> Result<()> {
    for (source, relative) in project.resource_files()? {
        let dest = resources.join(relative);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(source, dest)?;
    }
    Ok(())
}

/// The entitlements the bundle is signed with, in a file in `out`: the app's own, and for each
/// device the app declares a usage description for, the hardened runtime's leave to open it,
/// unless the app's own file says otherwise. `None` when there are none.
fn write_entitlements(project: &Project, out: &Path) -> Result<Option<PathBuf>> {
    let devices = usage_descriptions::macos_entitlements(&project.usage_descriptions);
    let own = project.macos.entitlements.clone();
    if devices.is_empty() {
        return Ok(own);
    }
    let mut entitlements = match &own {
        Some(path) => plist::Value::from_file(path)
            .with_context(|| format!("could not read the entitlements {}", path.display()))?
            .into_dictionary()
            .with_context(|| format!("the entitlements {} are not a dictionary", path.display()))?,
        None => Dictionary::new(),
    };
    for (key, value) in devices {
        if !entitlements.contains_key(&key) {
            entitlements.insert(key, value);
        }
    }
    let path = out.join("entitlements.plist");
    plist::to_file_xml(&path, &entitlements).context("could not write the entitlements")?;
    Ok(Some(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An app of one empty `main`, in a folder of its own under the temporary folder for the test
    /// named `test`.
    #[cfg(target_os = "macos")]
    fn app(test: &str) -> Project {
        let root = std::env::temp_dir().join(format!("waft-{test}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"myapp\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n",
        )
        .unwrap();
        fs::write(root.join("src/main.rs"), "fn main() {}\n").unwrap();
        Project {
            target_dir: root.join("target"),
            workspace_root: root.clone(),
            root,
            ..Project::example()
        }
    }

    /// `project`'s `.app`, built and signed ad hoc, as a development build is without a
    /// certificate.
    #[cfg(target_os = "macos")]
    fn built(project: &Project) -> PathBuf {
        let ad_hoc = Signing {
            identity: SigningIdentity::AdHoc,
            notarization: None,
        };
        make_app(project, Profile::Debug, &ad_hoc).unwrap()
    }

    /// The least macOS version `app`'s `Info.plist` names, and the one its executable `bin` is
    /// compiled for, as `vtool` reads it from the executable's build version.
    #[cfg(target_os = "macos")]
    fn minimum_versions(app: &Path, bin: &str) -> (String, String) {
        let info = Value::from_file(app.join("Contents/Info.plist")).unwrap();
        let named = info.as_dictionary().unwrap()["LSMinimumSystemVersion"]
            .as_string()
            .unwrap()
            .to_owned();
        let build = Command::new("xcrun")
            .args(["vtool", "-show-build"])
            .arg(app.join("Contents/MacOS").join(bin))
            .output()
            .unwrap();
        let compiled = String::from_utf8_lossy(&build.stdout)
            .lines()
            .find_map(|line| line.trim().strip_prefix("minos "))
            .unwrap()
            .to_owned();
        (named, compiled)
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_minimum_version_is_the_info_plists_and_the_one_the_app_is_compiled_for() {
        let mut project = app("macos-minimum-version");
        project.macos.minimum_version = Some("12.0".into());

        let app = built(&project);

        assert_eq!(
            minimum_versions(&app, &project.bin),
            ("12.0".to_owned(), "12.0".to_owned())
        );
        fs::remove_dir_all(&project.root).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn without_a_minimum_version_the_info_plist_names_the_one_the_app_is_compiled_for() {
        let project = app("macos-default-minimum-version");

        let (named, compiled) = minimum_versions(&built(&project), &project.bin);

        assert_eq!(named, compiled);
        assert_eq!(named, minimum_version(&project).unwrap());
        fs::remove_dir_all(&project.root).unwrap();
    }

    #[test]
    fn an_apps_info_plist_naming_the_minimum_version_is_refused() {
        let dir = std::env::temp_dir().join(format!("waft-macos-plist-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let apps = dir.join("Info.plist");
        let mut info = Dictionary::new();
        info.insert("LSMinimumSystemVersion".into(), "10.15".into());
        Value::Dictionary(info).to_file_xml(&apps).unwrap();

        let refusal = apple::merge_info_plist(
            info_plist(&Project::example(), None, "12.0"),
            Some(&apps),
            &default_keys(),
        )
        .unwrap_err();

        assert!(
            format!("{refusal:#}")
                .ends_with("it sets LSMinimumSystemVersion, which Waft writes itself"),
            "{refusal:#}"
        );
        fs::remove_dir_all(&dir).unwrap();
    }
}
