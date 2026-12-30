//! Prebuilt macOS frameworks (`.framework`, `.xcframework`) and dynamic libraries (`.dylib`)
//! carried in `Contents/Frameworks` (`[package.metadata.waft.macos] frameworks`).
//!
//! Each item is copied with `ditto --noclone --norsrc --noextattr --noqtn` so framework version
//! symlinks (`Versions/Current`, top-level links) stay intact while Finder detritus and
//! quarantine attributes are stripped even on same-volume APFS copies. Signing walks each placed
//! framework without following symlinks and signs nested Mach-O binaries and nested bundles
//! (`.xpc`, `.app`, `.framework`, …) before the enclosing framework itself, preserving any
//! existing nested entitlements (`--preserve-metadata=entitlements`) without `codesign --deep`.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use plist::{Dictionary, Value};

use crate::apple::{self, SigningSettings};
use crate::project::MacosMetadata;
use crate::tools;

/// Bundle extensions signed as whole bundles when they carry an `Info.plist` (or `Versions/`).
const BUNDLE_EXTENSIONS: [&str; 7] = [
    "framework",
    "app",
    "xpc",
    "appex",
    "plugin",
    "bundle",
    "kext",
];

/// The runpath that lets the main executable (`Contents/MacOS/<bin>`) and carried helpers
/// (`Contents/Helpers/<bin>`) load `@rpath`-linked frameworks from `Contents/Frameworks`.
const FRAMEWORKS_RPATH: &str = "@executable_path/../Frameworks";

/// A validated prebuilt framework or `.dylib`, ready to copy into `Contents/Frameworks`.
pub struct ResolvedFramework {
    source: PathBuf,
    file_name: OsString,
}

/// An entry in an `.xcframework`'s `Info.plist` `AvailableLibraries` array.
struct XcFrameworkSlice {
    library_path: PathBuf,
    architectures: Vec<String>,
}

/// Validates every prebuilt framework configured under `[package.metadata.waft.macos]`, selects
/// the host architecture's macOS slice from any `.xcframework`, and refuses duplicate names in
/// `Contents/Frameworks` (including clashes with workspace `macos.libraries`).
pub fn resolve(macos: &MacosMetadata) -> Result<Vec<ResolvedFramework>> {
    if macos.frameworks.is_empty() {
        return Ok(Vec::new());
    }
    resolve_for_arch(macos, current_macos_arch()?)
}

/// Same as [`resolve`], parameterized by Apple architecture name (`arm64`, `x86_64`) for tests.
fn resolve_for_arch(macos: &MacosMetadata, arch: &str) -> Result<Vec<ResolvedFramework>> {
    let mut names: HashSet<OsString> = macos
        .libraries
        .iter()
        .map(|library| OsString::from(format!("lib{}.dylib", library.lib)))
        .collect();

    let mut resolved = Vec::with_capacity(macos.frameworks.len());
    for path in &macos.frameworks {
        if !path.exists() {
            bail!("the macOS framework {} does not exist", path.display());
        }
        let source = match extension_str(path) {
            Some("framework") => {
                if !path.is_dir() {
                    bail!("macOS framework {} must be a directory", path.display());
                }
                path.clone()
            }
            Some("dylib") => {
                if !path.is_file() {
                    bail!("macOS library {} must be a file", path.display());
                }
                path.clone()
            }
            Some("xcframework") => {
                if !path.is_dir() {
                    bail!("macOS xcframework {} must be a directory", path.display());
                }
                resolve_xcframework(path, arch)?
            }
            _ => bail!(
                "macOS framework {} must be a `.framework`, `.xcframework`, or `.dylib`",
                path.display()
            ),
        };
        let file_name = source
            .file_name()
            .with_context(|| format!("framework {} has no file name", source.display()))?
            .to_os_string();
        if !names.insert(file_name.clone()) {
            bail!(
                "duplicate item `{}` in Contents/Frameworks (from {})",
                file_name.to_string_lossy(),
                path.display()
            );
        }
        resolved.push(ResolvedFramework { source, file_name });
    }
    Ok(resolved)
}

/// Copies every resolved framework into `contents/Frameworks` and returns the placed paths in
/// configuration order.
pub fn put_in(contents: &Path, frameworks: &[ResolvedFramework]) -> Result<Vec<PathBuf>> {
    if frameworks.is_empty() {
        return Ok(Vec::new());
    }
    let dir = contents.join("Frameworks");
    fs::create_dir_all(&dir)?;

    let mut placed = Vec::with_capacity(frameworks.len());
    for framework in frameworks {
        let dest = dir.join(&framework.file_name);
        if dest.exists() {
            bail!(
                "Contents/Frameworks/{} already exists; cannot place {}",
                framework.file_name.to_string_lossy(),
                framework.source.display()
            );
        }
        copy_item(&framework.source, &dest)?;
        placed.push(dest);
    }
    Ok(placed)
}

/// Adds `@executable_path/../Frameworks` to `binary`'s `LC_RPATH` list before signing when it
/// lacks one, so `@rpath`-linked frameworks in `Contents/Frameworks` resolve at launch without
/// requiring a `build.rs` linker flag.
pub fn ensure_rpath(binary: &Path) -> Result<()> {
    let listing = tools::output(Command::new("otool").arg("-l").arg(binary), "otool -l")?;
    if has_rpath(&listing, FRAMEWORKS_RPATH) {
        return Ok(());
    }
    tools::run(
        Command::new("install_name_tool")
            .args(["-add_rpath", FRAMEWORKS_RPATH])
            .arg(binary),
        "install_name_tool",
    )
    .with_context(|| {
        format!(
            "adding {FRAMEWORKS_RPATH} to {} failed; link the binary with \
             `-Wl,-rpath,{FRAMEWORKS_RPATH}` or `-Wl,-headerpad_max_install_names`",
            binary.display()
        )
    })
}

/// Signs `placed` inside out: nested Mach-O binaries and nested bundles first, then `placed`
/// itself.
pub fn sign(placed: &Path, settings: &SigningSettings) -> Result<()> {
    for target in sign_targets(placed)? {
        apple::sign(&target, settings)?;
    }
    Ok(())
}

/// Every path under `placed` that needs `codesign`, in strict inside-out order, ending with
/// `placed` itself.
fn sign_targets(placed: &Path) -> Result<Vec<PathBuf>> {
    let meta = fs::symlink_metadata(placed)
        .with_context(|| format!("reading metadata for {}", placed.display()))?;
    if !meta.is_dir() {
        return Ok(vec![placed.to_path_buf()]);
    }
    let mut targets = Vec::new();
    let main_executable = bundle_main_executable(placed);
    let current_version = active_framework_version(placed);
    collect_nested(
        placed,
        main_executable.as_deref(),
        current_version.as_deref(),
        &mut targets,
    )?;
    targets.push(placed.to_path_buf());
    Ok(targets)
}

/// Walks `dir` without following symlinks and appends nested Mach-O binaries and nested bundles in
/// post-order so every child is signed before its enclosing bundle.
fn collect_nested(
    dir: &Path,
    main_executable: Option<&Path>,
    current_version: Option<&Path>,
    targets: &mut Vec<PathBuf>,
) -> Result<()> {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .with_context(|| format!("reading {}", dir.display()))?
        .collect::<std::io::Result<_>>()
        .with_context(|| format!("listing {}", dir.display()))?;
    entries.sort_by_key(|entry| entry.file_name());

    for entry in entries {
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        if file_type.is_dir() {
            if entry.file_name() == "_CodeSignature" {
                continue;
            }
            if is_bundle(&path) {
                let nested_executable = bundle_main_executable(&path);
                let nested_version = active_framework_version(&path);
                collect_nested(
                    &path,
                    nested_executable.as_deref(),
                    nested_version.as_deref(),
                    targets,
                )?;
                targets.push(path);
            } else if is_framework_version_dir(&path) {
                let version_executable = framework_version_executable(&path);
                collect_nested(&path, version_executable.as_deref(), None, targets)?;
                if current_version != Some(path.as_path()) {
                    targets.push(path);
                }
            } else {
                collect_nested(&path, main_executable, current_version, targets)?;
            }
        } else if file_type.is_file() {
            if main_executable == Some(path.as_path()) {
                continue;
            }
            if is_mach_o(&path)? {
                targets.push(path);
            }
        }
    }
    Ok(())
}

/// Copies a `.framework` directory or `.dylib` file into `dest` using `ditto` with
/// `--noclone --norsrc --noextattr --noqtn`. `--noclone` prevents APFS same-volume clones from
/// silently keeping `com.apple.FinderInfo` or `com.apple.quarantine` attributes.
fn copy_item(source: &Path, dest: &Path) -> Result<()> {
    tools::run(
        Command::new("ditto")
            .args(["--noclone", "--norsrc", "--noextattr", "--noqtn"])
            .arg(source)
            .arg(dest),
        "ditto",
    )
}

/// Selects the macOS slice of `xcframework` that supports `arch`.
fn resolve_xcframework(xcframework: &Path, arch: &str) -> Result<PathBuf> {
    let slices = macos_xcframework_slices(xcframework)?;
    let slice = slices
        .into_iter()
        .find(|slice| {
            slice
                .architectures
                .iter()
                .any(|supported| supported == arch)
        })
        .with_context(|| {
            format!(
                "xcframework {} has no macOS slice for architecture `{arch}`",
                xcframework.display()
            )
        })?;
    if !slice.library_path.exists() {
        bail!(
            "xcframework slice {} does not exist",
            slice.library_path.display()
        );
    }
    Ok(slice.library_path)
}

/// Reads `xcframework/Info.plist` and returns every plain macOS slice (excluding Mac Catalyst or
/// other platform variants).
fn macos_xcframework_slices(xcframework: &Path) -> Result<Vec<XcFrameworkSlice>> {
    let info_path = xcframework.join("Info.plist");
    let info = Value::from_file(&info_path)
        .with_context(|| format!("reading xcframework Info.plist {}", info_path.display()))?
        .into_dictionary()
        .with_context(|| {
            format!(
                "xcframework Info.plist {} is not a dictionary",
                info_path.display()
            )
        })?;
    let libraries = info
        .get("AvailableLibraries")
        .and_then(Value::as_array)
        .with_context(|| {
            format!(
                "xcframework Info.plist {} has no AvailableLibraries array",
                info_path.display()
            )
        })?;

    let mut slices = Vec::new();
    for entry in libraries {
        let Some(dict) = entry.as_dictionary() else {
            continue;
        };
        if dict.get("SupportedPlatform").and_then(Value::as_string) != Some("macos") {
            continue;
        }
        if dict
            .get("SupportedPlatformVariant")
            .and_then(Value::as_string)
            .is_some_and(|variant| !variant.is_empty())
        {
            continue;
        }
        let identifier = required_relative_field(dict, "LibraryIdentifier", &info_path)?;
        let library_path = required_relative_field(dict, "LibraryPath", &info_path)?;
        let architectures = dict
            .get("SupportedArchitectures")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_string)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let resolved = xcframework.join(&identifier).join(&library_path);
        match extension_str(&resolved) {
            Some("framework") | Some("dylib") => {}
            _ => bail!(
                "xcframework slice {} is neither a `.framework` nor a `.dylib`",
                resolved.display()
            ),
        }
        slices.push(XcFrameworkSlice {
            library_path: resolved,
            architectures,
        });
    }
    Ok(slices)
}

/// Reads a required string field from an xcframework plist and refuses absolute or parent-escaping
/// paths.
fn required_relative_field(dict: &Dictionary, key: &str, info_path: &Path) -> Result<PathBuf> {
    let raw = dict
        .get(key)
        .and_then(Value::as_string)
        .filter(|value| !value.is_empty())
        .with_context(|| {
            format!(
                "xcframework Info.plist {} has a macOS library missing `{key}`",
                info_path.display()
            )
        })?;
    let path = Path::new(raw);
    if path
        .components()
        .any(|component| !matches!(component, Component::Normal(_)))
    {
        bail!(
            "xcframework Info.plist {} has an invalid `{key}` path `{raw}`",
            info_path.display()
        );
    }
    Ok(path.to_path_buf())
}

/// The Apple architecture name matching this host's macOS build (`arm64` or `x86_64`).
fn current_macos_arch() -> Result<&'static str> {
    match std::env::consts::ARCH {
        "aarch64" => Ok("arm64"),
        "x86_64" => Ok("x86_64"),
        other => bail!("unsupported macOS architecture `{other}`"),
    }
}

/// Whether `otool -l` output already contains an `LC_RPATH` equal to `wanted`.
fn has_rpath(otool_output: &str, wanted: &str) -> bool {
    let mut in_rpath = false;
    for line in otool_output.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("Load command ") {
            in_rpath = false;
        } else if let Some(cmd) = trimmed.strip_prefix("cmd ") {
            in_rpath = cmd.trim() == "LC_RPATH";
        } else if in_rpath
            && let Some(rest) = trimmed.strip_prefix("path ")
            && let Some(path) = rest.split(" (offset ").next()
            && path == wanted
        {
            return true;
        }
    }
    false
}

/// Whether `path` is a signable macOS bundle: a known bundle extension that actually carries an
/// `Info.plist` (or `Versions/` for a versioned `.framework`). Resource-only `.bundle` folders
/// without an `Info.plist` are walked as plain directories so `codesign` does not reject them.
fn is_bundle(path: &Path) -> bool {
    let Some(ext) = extension_str(path) else {
        return false;
    };
    if !BUNDLE_EXTENSIONS.contains(&ext) {
        return false;
    }
    if ext == "framework" && path.join("Versions").is_dir() {
        return true;
    }
    path.join("Contents/Info.plist").is_file()
        || path.join("Resources/Info.plist").is_file()
        || path.join("Info.plist").is_file()
}

/// Whether `path` is a direct version folder inside a `.framework/Versions` directory.
fn is_framework_version_dir(path: &Path) -> bool {
    let Some(versions_dir) = path.parent() else {
        return false;
    };
    if versions_dir.file_name().and_then(|n| n.to_str()) != Some("Versions") {
        return false;
    }
    versions_dir
        .parent()
        .and_then(extension_str)
        .is_some_and(|ext| ext == "framework")
}

/// For a versioned `.framework`, returns the active `Versions/<V>` directory that
/// `Versions/Current` points to (so signing the outer `.framework` signs that version's main
/// executable).
fn active_framework_version(bundle: &Path) -> Option<PathBuf> {
    if extension_str(bundle) != Some("framework") {
        return None;
    }
    let versions = bundle.join("Versions");
    let current = versions.join("Current");
    let target = fs::read_link(&current).ok()?;
    let resolved = if target.is_absolute() {
        target
    } else {
        versions.join(target)
    };
    resolved.is_dir().then_some(resolved)
}

/// The main executable path inside `bundle`, signed implicitly when `bundle` itself is signed.
fn bundle_main_executable(bundle: &Path) -> Option<PathBuf> {
    if extension_str(bundle) == Some("framework") {
        // Versioned frameworks keep their Info.plist and main binary inside `Versions/<V>/`.
        if bundle.join("Versions").is_dir() {
            return None;
        }
        return framework_version_executable(bundle);
    }
    let exe = bundle_executable_name(&bundle.join("Contents/Info.plist"))
        .or_else(|| bundle_executable_name(&bundle.join("Info.plist")))?;
    let nested = bundle.join("Contents/MacOS").join(&exe);
    if nested.is_file() {
        return Some(nested);
    }
    let shallow = bundle.join(&exe);
    shallow.is_file().then_some(shallow)
}

/// The main binary inside a framework version directory (`Versions/<V>`) or shallow `.framework`.
fn framework_version_executable(version_dir: &Path) -> Option<PathBuf> {
    let exe = bundle_executable_name(&version_dir.join("Resources/Info.plist"))
        .or_else(|| bundle_executable_name(&version_dir.join("Info.plist")))?;
    let candidate = version_dir.join(exe);
    candidate.is_file().then_some(candidate)
}

/// Reads `CFBundleExecutable` from an `Info.plist`, if present.
fn bundle_executable_name(info_plist: &Path) -> Option<String> {
    let dict = Value::from_file(info_plist).ok()?.into_dictionary()?;
    let exe = dict.get("CFBundleExecutable")?.as_string()?;
    (!exe.is_empty()).then(|| exe.to_owned())
}

/// Whether `path` starts with a 32-bit, 64-bit, or universal Mach-O magic header.
fn is_mach_o(path: &Path) -> Result<bool> {
    let mut file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut header = [0u8; 8];
    let read = file
        .read(&mut header)
        .with_context(|| format!("reading {}", path.display()))?;
    if read < 4 {
        return Ok(false);
    }
    let magic = u32::from_be_bytes([header[0], header[1], header[2], header[3]]);
    match magic {
        0xFEED_FACE | 0xCEFA_EDFE | 0xFEED_FACF | 0xCFFA_EDFE => Ok(true),
        // Universal Mach-O (`0xCAFEBABE` / `0xCAFEBABF`, always big-endian on disk) shares its
        // magic with Java `.class` files; distinguish them by the architecture count in bytes 4..8.
        0xCAFE_BABE | 0xCAFE_BABF => {
            if read < 8 {
                return Ok(false);
            }
            let nfat_arch = u32::from_be_bytes([header[4], header[5], header[6], header[7]]);
            Ok((1..=32).contains(&nfat_arch))
        }
        _ => Ok(false),
    }
}

fn extension_str(path: &Path) -> Option<&str> {
    path.extension().and_then(|ext| ext.to_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::Library;

    /// A minimal 64-bit little-endian Mach-O header, enough for `is_mach_o`.
    const MACH_O_64: [u8; 8] = [0xCF, 0xFA, 0xED, 0xFE, 0, 0, 0, 0];

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("waft-frameworks-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_info_plist(path: &Path, executable: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut dict = Dictionary::new();
        dict.insert("CFBundleExecutable".into(), executable.into());
        dict.insert(
            "CFBundleIdentifier".into(),
            format!("com.example.{executable}").into(),
        );
        Value::Dictionary(dict).to_file_xml(path).unwrap();
    }

    fn write_bytes(path: &Path, bytes: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn mach_o_detection_recognizes_thin_and_fat_binaries_but_not_java_class_files() {
        let dir = temp_dir("macho");
        let thin64 = dir.join("thin64");
        let fat = dir.join("fat");
        let java_class = dir.join("Example.class");
        let text = dir.join("Info.plist");

        write_bytes(&thin64, &MACH_O_64);
        // Universal Mach-O with 2 architectures (arm64 + x86_64).
        write_bytes(&fat, &[0xCA, 0xFE, 0xBA, 0xBE, 0x00, 0x00, 0x00, 0x02]);
        // Java `.class` file: minor 0, major 65 (JDK 21).
        write_bytes(
            &java_class,
            &[0xCA, 0xFE, 0xBA, 0xBE, 0x00, 0x00, 0x00, 0x41],
        );
        write_bytes(&text, b"<plist/>");

        assert!(is_mach_o(&thin64).unwrap());
        assert!(is_mach_o(&fat).unwrap());
        assert!(!is_mach_o(&java_class).unwrap());
        assert!(!is_mach_o(&text).unwrap());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn sign_targets_orders_sparkle_style_framework_inside_out_without_following_symlinks() {
        use std::os::unix::fs::symlink;

        let dir = temp_dir("sign-order");
        let fw = dir.join("Sparkle.framework");
        let ver_b = fw.join("Versions/B");
        write_info_plist(&ver_b.join("Resources/Info.plist"), "Sparkle");
        write_bytes(&ver_b.join("Sparkle"), &MACH_O_64);
        write_bytes(&ver_b.join("Autoupdate"), &MACH_O_64);
        write_bytes(&ver_b.join("Resources/en.lproj/Localizable.strings"), b"ok");

        let updater = ver_b.join("Updater.app");
        write_info_plist(&updater.join("Contents/Info.plist"), "Updater");
        write_bytes(&updater.join("Contents/MacOS/Updater"), &MACH_O_64);

        let downloader = ver_b.join("XPCServices/Downloader.xpc");
        write_info_plist(&downloader.join("Contents/Info.plist"), "Downloader");
        write_bytes(&downloader.join("Contents/MacOS/Downloader"), &MACH_O_64);

        let installer = ver_b.join("XPCServices/Installer.xpc");
        write_info_plist(&installer.join("Contents/Info.plist"), "Installer");
        write_bytes(&installer.join("Contents/MacOS/Installer"), &MACH_O_64);

        symlink("B", fw.join("Versions/Current")).unwrap();
        symlink("Versions/Current/Sparkle", fw.join("Sparkle")).unwrap();
        symlink("Versions/Current/Autoupdate", fw.join("Autoupdate")).unwrap();
        symlink("Versions/Current/Updater.app", fw.join("Updater.app")).unwrap();
        symlink("Versions/Current/XPCServices", fw.join("XPCServices")).unwrap();

        let targets = sign_targets(&fw).unwrap();
        let relative: Vec<String> = targets
            .iter()
            .map(|p| p.strip_prefix(&dir).unwrap().to_string_lossy().into_owned())
            .collect();

        assert_eq!(
            relative,
            vec![
                "Sparkle.framework/Versions/B/Autoupdate",
                "Sparkle.framework/Versions/B/Updater.app",
                "Sparkle.framework/Versions/B/XPCServices/Downloader.xpc",
                "Sparkle.framework/Versions/B/XPCServices/Installer.xpc",
                "Sparkle.framework",
            ]
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn resource_only_bundle_without_info_plist_is_not_signed_as_a_bundle() {
        let dir = temp_dir("resource-bundle");
        let fw = dir.join("Kit.framework");
        write_info_plist(&fw.join("Info.plist"), "Kit");
        write_bytes(&fw.join("Kit"), &MACH_O_64);
        write_bytes(&fw.join("Resources/Kit_Assets.bundle/icon.png"), b"png");

        let targets = sign_targets(&fw).unwrap();
        assert_eq!(targets, vec![fw]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn inactive_framework_version_is_signed_before_the_enclosing_framework() {
        use std::os::unix::fs::symlink;

        let dir = temp_dir("inactive-version");
        let fw = dir.join("Legacy.framework");
        let ver_a = fw.join("Versions/A");
        let ver_b = fw.join("Versions/B");
        write_info_plist(&ver_a.join("Resources/Info.plist"), "Legacy");
        write_bytes(&ver_a.join("Legacy"), &MACH_O_64);
        write_info_plist(&ver_b.join("Resources/Info.plist"), "Legacy");
        write_bytes(&ver_b.join("Legacy"), &MACH_O_64);
        symlink("B", fw.join("Versions/Current")).unwrap();

        let targets = sign_targets(&fw).unwrap();
        assert_eq!(targets, vec![ver_a, fw]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn shallow_framework_skips_its_main_binary_and_signs_extra_helpers() {
        let dir = temp_dir("shallow-fw");
        let fw = dir.join("Shallow.framework");
        write_info_plist(&fw.join("Info.plist"), "Shallow");
        write_bytes(&fw.join("Shallow"), &MACH_O_64);
        write_bytes(&fw.join("HelperTool"), &MACH_O_64);

        let targets = sign_targets(&fw).unwrap();
        assert_eq!(targets, vec![fw.join("HelperTool"), fw]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn xcframework_resolution_picks_macos_slice_and_ignores_catalyst() {
        let dir = temp_dir("xcframework");
        let xcfw = dir.join("Sparkle.xcframework");
        let macos_fw = xcfw.join("macos-arm64_x86_64/Sparkle.framework");
        let catalyst_fw = xcfw.join("ios-arm64_x86_64-maccatalyst/Sparkle.framework");
        fs::create_dir_all(&macos_fw).unwrap();
        fs::create_dir_all(&catalyst_fw).unwrap();

        let mut catalyst = Dictionary::new();
        catalyst.insert(
            "LibraryIdentifier".into(),
            "ios-arm64_x86_64-maccatalyst".into(),
        );
        catalyst.insert("LibraryPath".into(), "Sparkle.framework".into());
        catalyst.insert("SupportedPlatform".into(), "ios".into());
        catalyst.insert("SupportedPlatformVariant".into(), "maccatalyst".into());
        catalyst.insert(
            "SupportedArchitectures".into(),
            Value::Array(vec!["arm64".into(), "x86_64".into()]),
        );

        let mut macos = Dictionary::new();
        macos.insert("LibraryIdentifier".into(), "macos-arm64_x86_64".into());
        macos.insert("LibraryPath".into(), "Sparkle.framework".into());
        macos.insert("SupportedPlatform".into(), "macos".into());
        macos.insert(
            "SupportedArchitectures".into(),
            Value::Array(vec!["arm64".into(), "x86_64".into()]),
        );

        let mut info = Dictionary::new();
        info.insert(
            "AvailableLibraries".into(),
            Value::Array(vec![Value::Dictionary(catalyst), Value::Dictionary(macos)]),
        );
        Value::Dictionary(info)
            .to_file_xml(xcfw.join("Info.plist"))
            .unwrap();

        assert_eq!(resolve_xcframework(&xcfw, "arm64").unwrap(), macos_fw);
        assert_eq!(resolve_xcframework(&xcfw, "x86_64").unwrap(), macos_fw);
        assert!(resolve_xcframework(&xcfw, "riscv64").is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn resolve_refuses_unknown_framework_extensions() {
        let dir = temp_dir("bad-ext");
        let txt = dir.join("readme.txt");
        write_bytes(&txt, b"hello");

        let macos = MacosMetadata {
            frameworks: vec![txt],
            ..Default::default()
        };
        assert!(resolve_for_arch(&macos, "arm64").is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn resolve_refuses_duplicate_framework_names_across_libraries_and_frameworks() {
        let dir = temp_dir("dup-name");
        let dylib = dir.join("libfoo.dylib");
        write_bytes(&dylib, &MACH_O_64);

        let macos = MacosMetadata {
            libraries: vec![Library {
                package: "foo".into(),
                lib: "foo".into(),
            }],
            frameworks: vec![dylib],
            ..Default::default()
        };
        assert!(resolve_for_arch(&macos, "arm64").is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rpath_detection_matches_only_lc_rpath_entries() {
        let sample = "\
Load command 12
          cmd LC_LOAD_DYLIB
      cmdsize 56
         name @rpath/Sparkle.framework/Versions/B/Sparkle (offset 24)
Load command 13
          cmd LC_RPATH
      cmdsize 48
         path @executable_path/../Frameworks (offset 12)
";
        assert!(has_rpath(sample, FRAMEWORKS_RPATH));
        assert!(!has_rpath(sample, "@loader_path/../Frameworks"));
    }
}
