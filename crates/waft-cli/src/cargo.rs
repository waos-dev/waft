//! Runs cargo and finds what it produced.
//!
//! What one invocation builds is built together: cargo unifies features over every package it is
//! asked for, so a build of several targets compiles each dependency they share once, and a second
//! invocation for another target would resolve the shared dependencies again and compile them anew.

use std::ffi::OsString;
use std::io::BufReader;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};
use cargo_metadata::Message;

use crate::project::{Profile, Project};

/// What a build is for: the target cargo is asked to build, by its name, and the one file
/// taken back.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Artifact<'a> {
    /// A binary target: the one the desktops and iOS run, or a helper an app carries.
    Executable(&'a str),
    /// A `cdylib` target as the target's loader takes it: `.so`, `.dylib` or `.dll`.
    Library(&'a str),
    /// The `.wasm` a `cdylib` target compiles to on a wasm target.
    Wasm(&'a str),
}

impl Artifact<'_> {
    fn target_name(&self) -> &str {
        match self {
            Artifact::Executable(name) | Artifact::Library(name) | Artifact::Wasm(name) => name,
        }
    }

    /// The extensions this artifact's file can have, empty for the binary, which cargo
    /// names outright.
    fn extensions(&self) -> &'static [&'static str] {
        match self {
            Artifact::Executable(_) => &[],
            Artifact::Library(_) => &["so", "dylib", "dll"],
            Artifact::Wasm(_) => &["wasm"],
        }
    }

    fn describe(&self) -> &'static str {
        match self {
            Artifact::Executable(_) => "an executable",
            Artifact::Library(_) => "a library",
            Artifact::Wasm(_) => "a .wasm",
        }
    }
}

/// An artifact of a package of the app's workspace.
#[derive(Clone, Copy)]
pub struct Target<'a> {
    pub package: &'a str,
    pub artifact: Artifact<'a>,
}

pub struct Build<'a> {
    /// The app, in whose workspace cargo runs.
    pub project: &'a Project,
    /// The package the artifact is a target of: the app's own, or another of its workspace.
    pub package: &'a str,
    pub profile: Profile,
    pub triple: Option<&'a str>,
    pub artifact: Artifact<'a>,
    /// Environment for rustc and the linker, such as a deployment target.
    pub env: Vec<(&'a str, String)>,
    /// Files the linker takes into the artifact itself, as a Windows executable's compiled
    /// resources. They go to rustc for the artifact's own crate alone, through `cargo rustc`, so
    /// no dependency is built again for them. Cargo links again when an input's path changes, not
    /// its content: a file whose content changes takes a new name.
    pub link_inputs: Vec<PathBuf>,
}

impl Build<'_> {
    fn target(&self) -> Target<'_> {
        Target {
            package: self.package,
            artifact: self.artifact,
        }
    }
}

/// `cargo build` with JSON messages, so the artifact's path comes from cargo instead of
/// being guessed from the target directory layout; `cargo rustc` where the artifact links inputs
/// of its own.
pub fn build(build: &Build) -> Result<PathBuf> {
    let mut files = run(build, &[build.target()])?;
    Ok(files.remove(0))
}

/// Builds `build`'s artifact and `others` in one `cargo build`, with `build`'s profile, target
/// and environment; answers the file of `build`'s artifact, and each of `others`' in their order.
pub fn build_with(build: &Build, others: &[Target]) -> Result<(PathBuf, Vec<PathBuf>)> {
    if !build.link_inputs.is_empty() && !others.is_empty() {
        bail!("an artifact that links inputs of its own is built alone, through `cargo rustc`");
    }
    let targets: Vec<Target> = [build.target()]
        .into_iter()
        .chain(others.iter().copied())
        .collect();
    let mut files = run(build, &targets)?;
    let own = files.remove(0);
    Ok((own, files))
}

/// Runs cargo for `targets` as `build` says; answers each target's file, in their order.
fn run(build: &Build, targets: &[Target]) -> Result<Vec<PathBuf>> {
    let subcommand = if build.link_inputs.is_empty() {
        "build"
    } else {
        "rustc"
    };
    let mut command = Command::new("cargo");
    command
        .current_dir(&build.project.root)
        .arg(subcommand)
        .arg("--message-format=json-render-diagnostics")
        .args(selection(targets));
    if build.profile.is_release() {
        command.arg("--release");
    }
    if let Some(triple) = build.triple {
        command.args(["--target", triple]);
    }
    for (key, value) in &build.env {
        command.env(key, value);
    }
    if !build.link_inputs.is_empty() {
        command.arg("--");
        for input in &build.link_inputs {
            let mut argument = OsString::from("-Clink-arg=");
            argument.push(input);
            command.arg(argument);
        }
    }
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .context("cargo is not on PATH")?;
    let stdout = child.stdout.take().expect("piped stdout");
    let mut found: Vec<Option<PathBuf>> = vec![None; targets.len()];
    for message in Message::parse_stream(BufReader::new(stdout)) {
        if let Message::CompilerArtifact(artifact) = message? {
            for (target, file) in targets.iter().zip(&mut found) {
                if let Some(path) = wanted_file(target.artifact, &artifact) {
                    *file = Some(path);
                }
            }
        }
    }
    let status = child.wait()?;
    if !status.success() {
        bail!("cargo build failed");
    }
    targets
        .iter()
        .zip(found)
        .map(|(target, file)| {
            file.with_context(|| {
                format!(
                    "cargo did not produce {} `{}` of `{}`",
                    target.artifact.describe(),
                    target.artifact.target_name(),
                    target.package
                )
            })
        })
        .collect()
}

/// Cargo's package and target selection for `targets`: each package once, each binary by name,
/// and `--lib` once, which builds the library of every selected package that has one, since cargo
/// names no library by itself.
fn selection(targets: &[Target]) -> Vec<String> {
    let mut packages: Vec<&str> = Vec::new();
    let mut binaries = Vec::new();
    let mut library = false;
    for target in targets {
        if !packages.contains(&target.package) {
            packages.push(target.package);
        }
        match target.artifact {
            Artifact::Executable(name) => binaries.push(name),
            Artifact::Library(_) | Artifact::Wasm(_) => library = true,
        }
    }
    let packages = packages.into_iter().flat_map(|package| ["-p", package]);
    let binaries = binaries.into_iter().flat_map(|name| ["--bin", name]);
    let library = library.then_some("--lib");
    packages
        .chain(binaries)
        .chain(library)
        .map(str::to_owned)
        .collect()
}

/// The file `wanted` names, out of what cargo says one compilation produced.
///
/// The target's name is checked as well as the extension: a dependency that is a proc
/// macro compiles to a `.dylib` or `.so` of its own, and cargo reports it the same way.
fn wanted_file(wanted: Artifact, artifact: &cargo_metadata::Artifact) -> Option<PathBuf> {
    if artifact.target.name != wanted.target_name() {
        return None;
    }
    if let Artifact::Executable(_) = wanted {
        return artifact
            .executable
            .as_ref()
            .map(|path| path.clone().into_std_path_buf());
    }
    artifact
        .filenames
        .iter()
        .find(|file| {
            file.extension()
                .is_some_and(|extension| wanted.extensions().contains(&extension))
        })
        .map(|file| file.clone().into_std_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_build_selects_each_package_once_each_binary_and_the_libraries() {
        let targets = [
            Target {
                package: "waos-app",
                artifact: Artifact::Executable("waos"),
            },
            Target {
                package: "waos-window",
                artifact: Artifact::Executable("waos-program-loader"),
            },
            Target {
                package: "waos-window",
                artifact: Artifact::Library("waos_window"),
            },
        ];
        assert_eq!(
            selection(&targets),
            [
                "-p",
                "waos-app",
                "-p",
                "waos-window",
                "--bin",
                "waos",
                "--bin",
                "waos-program-loader",
                "--lib"
            ]
        );
    }
}
