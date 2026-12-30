//! macOS: the `.app`, and the disk image around it, put together and signed here as the iOS app
//! and the Android package are, and notarized when the environment holds the credentials.
//!
//! The bundle holds the app's executable in `Contents/MacOS`, its `Info.plist`, its icon and
//! resources in `Contents/Resources`, the workspace helpers and libraries it carries
//! (`carried.rs`), and any prebuilt frameworks it carries in `Contents/Frameworks`
//! (`frameworks.rs`). It is signed with `APPLE_SIGNING_IDENTITY`'s identity, else the keychain's
//! Apple Development certificate, so that permission grants such as Accessibility survive a
//! rebuild, else ad hoc; with an identity of the keychain's, under the hardened runtime. It is
//! signed inside out: each workspace helper and library with no entitlements of its own, each
//! prebuilt framework (with its nested bundles and Mach-O binaries) preserving any existing nested
//! entitlements, then the bundle with the app's own and the hardened runtime's leave to open each
//! device it declares a usage description for. A build for distribution (`build macos`, `build
//! dmg`) is notarized when the environment holds the credentials (`notarization`); `run` never is.

mod disk_image;
mod frameworks;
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
            preserve_entitlements: false,
            timestamp: self.notarization.is_some(),
        })
    }

    /// How the bundle is signed, with `entitlements`, and each workspace helper and library in it,
    /// with none.
    fn settings<'a>(&'a self, entitlements: Option<&'a Path>) -> SigningSettings<'a> {
        SigningSettings {
            identity: &self.identity,
            hardened_runtime: matches!(self.identity, SigningIdentity::Keychain(_)),
            entitlements,
            preserve_entitlements: false,
            timestamp: self.notarization.is_some(),
        }
    }

    /// How a prebuilt framework and its nested binaries are signed: under the hardened runtime
    /// when signed with a certificate, preserving any entitlements the framework ships with.
    fn framework_settings(&self) -> SigningSettings<'_> {
        SigningSettings {
            identity: &self.identity,
            hardened_runtime: matches!(self.identity, SigningIdentity::Keychain(_)),
            entitlements: None,
            preserve_entitlements: true,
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
    let resolved_frameworks = frameworks::resolve(&project.macos)?;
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
    let placed_executable = contents.join("MacOS").join(&project.bin);
    fs::copy(&executable, &placed_executable)?;
    let needs_frameworks_rpath = !resolved_frameworks.is_empty();
    if needs_frameworks_rpath {
        frameworks::ensure_rpath(&placed_executable)?;
    }
    let icon = write_icon(project, &resources, &out)?;
    let info = apple::merge_info_plist(
        info_plist(project, icon, &minimum_version),
        project.macos.info_plist.as_deref(),
        &default_keys(),
    )?;
    plist::to_file_xml(contents.join("Info.plist"), &Value::Dictionary(info))?;
    copy_resources(project, &resources)?;
    let helper_dir = contents.join("Helpers");
    for placed in carried::put_in(&contents, &carried, &carried_files)? {
        if needs_frameworks_rpath && placed.starts_with(&helper_dir) {
            frameworks::ensure_rpath(&placed)?;
        }
        apple::sign(&placed, &signing.settings(None))?;
    }
    for placed in frameworks::put_in(&contents, &resolved_frameworks)? {
        frameworks::sign(&placed, &signing.framework_settings())?;
    }
    let entitlements = write_entitlements(project, &out)?;
    apple::sign(&app, &signing.settings(entitlements.as_deref()))?;
    Ok(app)
}

/// The bundle's `Info.plist`: what every Apple bundle has, and what a Mac app adds: its icon,
/// the system it needs, its high-resolution drawing, whether it stays out of the Dock, and the
/// kinds of file it opens.
/// The keys of a macOS app's `Info.plist` that are defaults, which the app's own overrides, besides
/// every bundle's (`apple::DEFAULT_KEYS`): drawing at the screen's resolution, and the bundle's
/// build version (`CFBundleVersion`, so updaters such as Sparkle can use an incrementing build
/// number independent of the Cargo version). Every other key [`info_plist`] writes is Waft's,
/// `LSMinimumSystemVersion` among them.
const DEFAULT_KEYS: [apple::KeyPath; 2] = [&["NSHighResolutionCapable"], &["CFBundleVersion"]];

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

    #[test]
    fn an_apps_info_plist_may_override_cf_bundle_version_on_macos() {
        let dir = std::env::temp_dir().join(format!("waft-macos-build-ver-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let apps = dir.join("Info.plist");
        let mut info = Dictionary::new();
        info.insert("CFBundleVersion".into(), "42".into());
        info.insert("SUFeedURL".into(), "https://example.com/appcast.xml".into());
        Value::Dictionary(info).to_file_xml(&apps).unwrap();

        let merged = apple::merge_info_plist(
            info_plist(&Project::example(), None, "12.0"),
            Some(&apps),
            &default_keys(),
        )
        .unwrap();

        assert_eq!(merged["CFBundleVersion"].as_string(), Some("42"));
        assert_eq!(
            merged["SUFeedURL"].as_string(),
            Some("https://example.com/appcast.xml")
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Compiles a minimal real Mach-O binary (`dylib` or executable) with the system C compiler
    /// and strips any automatic Apple-silicon linker signature so tests verify our own signing.
    #[cfg(target_os = "macos")]
    fn compile_unsigned_mach_o(src: &Path, out: &Path, extra_args: &[&str]) {
        fs::create_dir_all(out.parent().unwrap()).unwrap();
        let status = Command::new("cc")
            .args(extra_args)
            .arg(src)
            .arg("-o")
            .arg(out)
            .status()
            .unwrap();
        assert!(status.success(), "cc failed building {}", out.display());
        let strip = Command::new("codesign")
            .args(["--remove-signature"])
            .arg(out)
            .status()
            .unwrap();
        assert!(
            strip.success(),
            "codesign --remove-signature failed for {}",
            out.display()
        );
    }

    #[cfg(target_os = "macos")]
    fn write_bundle_plist(path: &Path, id: &str, exe: &str, pkg_type: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut dict = Dictionary::new();
        dict.insert("CFBundleIdentifier".into(), id.into());
        dict.insert("CFBundleExecutable".into(), exe.into());
        dict.insert("CFBundlePackageType".into(), pkg_type.into());
        dict.insert("CFBundleShortVersionString".into(), "1.0".into());
        dict.insert("CFBundleVersion".into(), "1".into());
        Value::Dictionary(dict).to_file_xml(path).unwrap();
    }

    #[cfg(target_os = "macos")]
    fn build_sparkle_fixture(root: &Path) -> PathBuf {
        use std::os::unix::fs::symlink;

        let c_exe = root.join("stub_main.c");
        let c_lib = root.join("stub_lib.c");
        fs::write(&c_exe, "int main(void) { return 0; }\n").unwrap();
        fs::write(&c_lib, "int waft_stub(void) { return 42; }\n").unwrap();

        let fw = root.join("vendor/Sparkle.framework");
        let ver_b = fw.join("Versions/B");
        compile_unsigned_mach_o(
            &c_lib,
            &ver_b.join("Sparkle"),
            &[
                "-dynamiclib",
                "-install_name",
                "@rpath/Sparkle.framework/Versions/B/Sparkle",
            ],
        );
        compile_unsigned_mach_o(&c_exe, &ver_b.join("Autoupdate"), &[]);

        write_bundle_plist(
            &ver_b.join("Resources/Info.plist"),
            "org.example.Sparkle",
            "Sparkle",
            "FMWK",
        );

        let updater = ver_b.join("Updater.app");
        write_bundle_plist(
            &updater.join("Contents/Info.plist"),
            "org.example.Sparkle.Updater",
            "Updater",
            "APPL",
        );
        compile_unsigned_mach_o(&c_exe, &updater.join("Contents/MacOS/Updater"), &[]);

        let downloader = ver_b.join("XPCServices/Downloader.xpc");
        write_bundle_plist(
            &downloader.join("Contents/Info.plist"),
            "org.example.Sparkle.Downloader",
            "Downloader",
            "XPC!",
        );
        compile_unsigned_mach_o(&c_exe, &downloader.join("Contents/MacOS/Downloader"), &[]);

        symlink("B", fw.join("Versions/Current")).unwrap();
        symlink("Versions/Current/Sparkle", fw.join("Sparkle")).unwrap();
        symlink("Versions/Current/Autoupdate", fw.join("Autoupdate")).unwrap();
        symlink("Versions/Current/Resources", fw.join("Resources")).unwrap();
        symlink("Versions/Current/Updater.app", fw.join("Updater.app")).unwrap();
        symlink("Versions/Current/XPCServices", fw.join("XPCServices")).unwrap();
        fw
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_bundled_framework_with_symlinks_and_nested_code_passes_strict_codesign_verification() {
        let mut project = app("macos-framework-signing");
        let fw = build_sparkle_fixture(&project.root);

        project.macos.frameworks = vec![fw];
        let app = built(&project);

        let placed_fw = app.join("Contents/Frameworks/Sparkle.framework");
        assert!(
            fs::symlink_metadata(placed_fw.join("Versions/Current"))
                .unwrap()
                .file_type()
                .is_symlink(),
            "framework version symlink must be preserved"
        );
        assert!(
            fs::symlink_metadata(placed_fw.join("Sparkle"))
                .unwrap()
                .file_type()
                .is_symlink(),
            "framework top-level symlink must be preserved"
        );

        for target in [
            placed_fw.join("Versions/B/Autoupdate"),
            placed_fw.join("Versions/B/Updater.app"),
            placed_fw.join("Versions/B/XPCServices/Downloader.xpc"),
            placed_fw.clone(),
        ] {
            let verify = Command::new("codesign")
                .args(["--verify", "--strict"])
                .arg(&target)
                .output()
                .unwrap();
            assert!(
                verify.status.success(),
                "codesign --verify failed for {}: {}",
                target.display(),
                String::from_utf8_lossy(&verify.stderr)
            );
            let details = Command::new("codesign")
                .args(["-dvv"])
                .arg(&target)
                .output()
                .unwrap();
            let info = String::from_utf8_lossy(&details.stderr);
            assert!(
                !info.contains("linker-signed"),
                "expected {} to be explicitly signed, not linker-signed: {info}",
                target.display()
            );
        }

        let deep_verify = Command::new("codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(&app)
            .output()
            .unwrap();
        assert!(
            deep_verify.status.success(),
            "codesign --verify --deep --strict failed: {}",
            String::from_utf8_lossy(&deep_verify.stderr)
        );
        fs::remove_dir_all(&project.root).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn extended_attributes_and_finder_info_are_stripped_from_frameworks_and_dylibs() {
        let mut project = app("macos-framework-xattr");
        let fw = build_sparkle_fixture(&project.root);
        let c_lib = project.root.join("stub_lib.c");
        let dylib = project.root.join("vendor/libextra.dylib");
        compile_unsigned_mach_o(&c_lib, &dylib, &["-dynamiclib"]);

        for target in [fw.join("Versions/B/Sparkle"), dylib.clone()] {
            let status = Command::new("xattr")
                .args(["-w", "com.apple.quarantine", "0081;00000000;Safari;"])
                .arg(&target)
                .status()
                .unwrap();
            assert!(status.success());
            let status = Command::new("xattr")
                .args([
                    "-wx",
                    "com.apple.FinderInfo",
                    "4142434400000000000000000000000000000000000000000000000000000000",
                ])
                .arg(&target)
                .status()
                .unwrap();
            assert!(status.success());
            let before = Command::new("xattr").arg(&target).output().unwrap();
            let before_names = String::from_utf8_lossy(&before.stdout);
            assert!(
                before_names.contains("com.apple.quarantine")
                    && before_names.contains("com.apple.FinderInfo"),
                "expected fixture xattrs on {}: {before_names}",
                target.display()
            );
        }

        project.macos.frameworks = vec![fw, dylib];
        let app = built(&project);

        for placed in [
            app.join("Contents/Frameworks/Sparkle.framework/Versions/B/Sparkle"),
            app.join("Contents/Frameworks/libextra.dylib"),
        ] {
            let attrs = Command::new("xattr").arg(&placed).output().unwrap();
            let names = String::from_utf8_lossy(&attrs.stdout);
            assert!(
                !names.contains("com.apple.quarantine") && !names.contains("com.apple.FinderInfo"),
                "unexpected xattrs remained on {}: {names}",
                placed.display()
            );
        }
        fs::remove_dir_all(&project.root).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn nested_framework_entitlements_are_preserved_when_resigning() {
        let mut project = app("macos-framework-entitlements");
        let fw = build_sparkle_fixture(&project.root);
        let entitlements_path = project.root.join("jit.entitlements");
        let mut entitlements = Dictionary::new();
        entitlements.insert("com.apple.security.cs.allow-jit".into(), true.into());
        Value::Dictionary(entitlements)
            .to_file_xml(&entitlements_path)
            .unwrap();

        let downloader = fw.join("Versions/B/XPCServices/Downloader.xpc");
        let pre_sign = Command::new("codesign")
            .args(["--force", "--sign", "-", "--entitlements"])
            .arg(&entitlements_path)
            .arg(&downloader)
            .status()
            .unwrap();
        assert!(pre_sign.success());

        project.macos.frameworks = vec![fw];
        let app = built(&project);

        let placed_downloader =
            app.join("Contents/Frameworks/Sparkle.framework/Versions/B/XPCServices/Downloader.xpc");
        let dumped = Command::new("codesign")
            .args(["-d", "--entitlements", ":-"])
            .arg(&placed_downloader)
            .output()
            .unwrap();
        assert!(dumped.status.success());
        let xml = String::from_utf8_lossy(&dumped.stdout);
        assert!(
            xml.contains("com.apple.security.cs.allow-jit"),
            "expected preserved entitlement on Downloader.xpc, got: {xml}"
        );
        fs::remove_dir_all(&project.root).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn an_app_dynamically_linked_against_an_rpath_framework_launches_without_build_rs_rpath() {
        let mut project = app("macos-framework-rpath-launch");
        let fw = build_sparkle_fixture(&project.root);
        fs::write(
            project.root.join("build.rs"),
            format!(
                "fn main() {{\n    println!(\"cargo:rustc-link-search=framework={}\");\n    println!(\"cargo:rustc-link-lib=framework=Sparkle\");\n}}\n",
                project.root.join("vendor").display()
            ),
        )
        .unwrap();
        fs::write(
            project.root.join("src/main.rs"),
            "unsafe extern \"C\" { fn waft_stub() -> i32; }\nfn main() { assert_eq!(unsafe { waft_stub() }, 42); }\n",
        )
        .unwrap();

        project.macos.frameworks = vec![fw];
        let app = built(&project);

        let status = Command::new(app.join("Contents/MacOS").join(&project.bin))
            .status()
            .unwrap();
        assert!(
            status.success(),
            "linked app failed to launch against Contents/Frameworks: {status}"
        );
        fs::remove_dir_all(&project.root).unwrap();
    }
}
