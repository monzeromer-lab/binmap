//! Building one configuration with cargo.
//!
//! Nothing here edits the user's `Cargo.toml`. A configuration is put into
//! effect with `--config` arguments and a `RUSTFLAGS` environment, so a sweep
//! of ninety-six configurations leaves the manifest exactly as it found it.

use binmap_core::config::PanicStrategy;
use binmap_core::configuration::BuildConfiguration;
use binmap_core::error::{Error, Result};
use binmap_core::evidence::ToolInvocation;
use binmap_core::tool::ToolRunner;
use binmap_core::traits::{BuildOutcome, BuildSystem, Target};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Cargo, driven against one project.
pub struct CargoBuildSystem {
    runner: ToolRunner,
    /// The profile being swept. `release` unless the project ships from
    /// somewhere else.
    profile: String,
    /// The target triple, needed to build the standard library again.
    host_triple: Option<String>,
    /// Our own target directory. The user's stays untouched, so the
    /// incremental cache they will want back the moment the sweep finishes is
    /// still there.
    target_directory: PathBuf,
}

impl CargoBuildSystem {
    pub fn new(runner: ToolRunner, target_directory: impl Into<PathBuf>) -> Self {
        // Cargo runs with the project root as its working directory, so a
        // relative target directory would be resolved against that root and
        // the sweep would build into `project/project/target`.
        let target_directory = target_directory.into();
        let target_directory = if target_directory.is_absolute() {
            target_directory
        } else {
            runner.root().join(target_directory)
        };
        let host_triple = Self::host_triple(&runner);
        Self { runner, target_directory, host_triple, profile: "release".to_string() }
    }

    /// Sweep a profile other than `release`.
    pub fn with_profile(mut self, profile: impl Into<String>) -> Self {
        self.profile = profile.into();
        self
    }

    pub fn profile(&self) -> &str {
        &self.profile
    }

    /// What this toolchain builds for by default.
    pub fn host(&self) -> Option<&str> {
        self.host_triple.as_deref()
    }

    /// Ask rustc what it builds for. Building the standard library needs it
    /// named, and guessing is how a sweep produces ninety-six identical
    /// failures.
    fn host_triple(runner: &ToolRunner) -> Option<String> {
        let output = runner.run(ToolInvocation::new("rustc", ["-vV"])).ok()?;
        output
            .stdout
            .lines()
            .find_map(|line| line.strip_prefix("host: "))
            .map(|triple| triple.trim().to_string())
    }

    pub fn runner(&self) -> &ToolRunner {
        &self.runner
    }

    /// Where this configuration's build products go.
    ///
    /// Per configuration, so a resumed sweep finds the builds it already did
    /// rather than repeating them, and so two configurations never overwrite
    /// each other's artifact.
    pub fn target_directory_for(&self, configuration: &BuildConfiguration) -> PathBuf {
        self.target_directory.join(configuration.name())
    }

    /// What cargo is given, the same for every configuration.
    pub fn build_arguments(&self, target: &Target) -> Vec<String> {
        // `--profile <name>` rather than `--release`, so a project that ships
        // from a custom profile is swept as it ships. They mean the same thing
        // when the profile is `release`.
        let mut arguments =
            vec!["build".to_string(), "--profile".to_string(), self.profile.clone()];
        arguments.push("--package".into());
        arguments.push(target.package.clone());

        // Name the target, not just the package. A package with a lib and a
        // bin builds both otherwise, and the artifact lookup then takes
        // whichever cargo mentioned last — which is not necessarily the one
        // that was asked for.
        match target.kind.as_str() {
            "bin" => {
                arguments.push("--bin".into());
                arguments.push(target.name.clone());
            }
            "lib" | "rlib" | "cdylib" | "staticlib" => arguments.push("--lib".into()),
            _ => {}
        }
        // The target directory and the settings travel in the environment
        // rather than on the command line, so the gates inherit them.
        // JSON on stdout for the artifact paths, rendered diagnostics on
        // stderr so the Builds gate can count warnings the way a person does.
        arguments.push("--message-format".into());
        arguments.push("json-render-diagnostics".into());
        arguments
    }

    /// The command for a build whose settings a profile cannot hold.
    pub fn command_by_hand(
        &self,
        target: &Target,
        configuration: &BuildConfiguration,
    ) -> Option<String> {
        (configuration.needs_nightly() || configuration.target_cpu.is_some())
            .then(|| self.reproduction_command(target, configuration))
    }

    /// The command a user would retype to reproduce one point by hand.
    ///
    /// The sweep configures cargo through the environment; this is the same
    /// configuration spelled as `--config` arguments. Each is quoted, because
    /// a shell would otherwise take the quotes cargo needs.
    pub fn reproduction_command(
        &self,
        target: &Target,
        configuration: &BuildConfiguration,
    ) -> String {
        let mut parts = Vec::new();
        let flags = configuration.rustflags();
        if !flags.is_empty() {
            parts.push(format!("RUSTFLAGS='{}'", flags.join(" ")));
        }
        parts.push("cargo".to_string());
        if configuration.needs_nightly() {
            parts.push("+nightly".into());
        }
        parts.extend(["build".to_string(), format!("--profile={}", self.profile)]);
        if configuration.needs_nightly() {
            parts.push(format!("-Zbuild-std={STANDARD_LIBRARY}"));
            parts.push("-Zpanic-immediate-abort".into());
            parts.extend(self.triple().map(|triple| format!("--target={triple}")));
        }
        parts.push("--package".into());
        parts.push(target.package.clone());
        if target.kind == "bin" {
            parts.push(format!("--bin={}", target.name));
        }
        for setting in configuration.cargo_config_for(&self.profile) {
            parts.push(format!("--config '{setting}'"));
        }
        parts.join(" ")
    }

    /// The environment one configuration is built under.
    ///
    /// TOOLING §3.2: a sweep is a loop over environment maps. The working tree
    /// is never modified, which is what makes cancellation leave nothing to
    /// clean up.
    fn env_for(&self, configuration: &BuildConfiguration) -> BTreeMap<String, String> {
        let mut env = configuration.cargo_profile_env_for(&self.profile);
        let flags = configuration.rustflags();
        if !flags.is_empty() {
            // Append rather than replace. Setting RUSTFLAGS outright dropped
            // whatever the caller's environment already carried, so a
            // target-cpu point was built without the project's own flags and
            // its number was not comparable to the others.
            //
            // Note the limitation this cannot fix: RUSTFLAGS in the
            // environment makes cargo ignore `build.rustflags` in the
            // project's own `.cargo/config.toml`. Only the target-cpu axis
            // sets it, so only that axis is affected, and the environment
            // probe is where that belongs being said.
            let inherited = std::env::var("RUSTFLAGS").unwrap_or_default();
            let combined = if inherited.trim().is_empty() {
                flags.join(" ")
            } else {
                format!("{} {}", inherited.trim(), flags.join(" "))
            };
            env.insert("RUSTFLAGS".to_string(), combined);
        }
        // In the environment like everything else, so the gates build with it.
        if configuration.needs_nightly() {
            env.insert("RUSTUP_TOOLCHAIN".into(), "nightly".into());
            env.insert("CARGO_UNSTABLE_BUILD_STD".into(), STANDARD_LIBRARY.into());
            env.insert("CARGO_UNSTABLE_PANIC_IMMEDIATE_ABORT".into(), "true".into());
            if let Some(triple) = self.triple() {
                env.insert("CARGO_BUILD_TARGET".into(), triple);
            }
        }
        // Per configuration, and never the user's own. This is in the
        // environment rather than on the command line precisely so the gates
        // inherit it: a gate that built in the user's cache would both
        // disturb it and measure the wrong thing.
        env.insert(
            "CARGO_TARGET_DIR".to_string(),
            self.target_directory_for(configuration).display().to_string(),
        );
        env
    }

    /// What the project builds for: its own choice, and this machine otherwise.
    fn triple(&self) -> Option<String> {
        crate::project::default_target(self.runner.root()).or_else(|| self.host_triple.clone())
    }

    /// Why this machine or this project cannot have the standard library built
    /// again, found out before the first build and not by every one of them.
    pub fn cannot_rebuild_std(&self) -> Option<String> {
        const WHAT: &str = "panic = \"immediate-abort\" builds the standard library again";
        if let Some(triple) = self.triple().filter(|triple| triple.contains("-none")) {
            return Some(format!("{WHAT}, and {triple} has none."));
        }
        match nightly_with_source(&self.runner) {
            Ok(true) => None,
            _ => Some(format!(
                "{WHAT}, which needs nightly and its source. Install them with \
                 `{INSTALL_NIGHTLY}`, or take it out of binmap.toml."
            )),
        }
    }

    /// Exposed so the sweep's own integration test can assert that each axis
    /// actually changes the build — the mitigation TOOLING §8 asks for against
    /// cargo's profile-variable naming shifting under us.
    pub fn environment_for(&self, configuration: &BuildConfiguration) -> BTreeMap<String, String> {
        self.env_for(configuration)
    }
}

/// What is built again. `panic_abort` is what `std` hands a panic to.
const STANDARD_LIBRARY: &str = "std,panic_abort";

pub(crate) const INSTALL_NIGHTLY: &str =
    "rustup toolchain install nightly && rustup component add rust-src --toolchain nightly";

/// Whether nightly and the library's source are here.
///
/// Whether nightly is here at all comes first, because an older rustup answers
/// what a missing one has by installing it, and cannot be told not to.
pub(crate) fn nightly_with_source(runner: &ToolRunner) -> Result<bool> {
    let toolchains = runner.run(ToolInvocation::new("rustup", ["toolchain", "list"]))?;
    if !has_nightly(&toolchains.stdout) {
        return Ok(false);
    }
    let components = ["component", "list", "--toolchain", "nightly"];
    let listed = runner.run(ToolInvocation::new("rustup", components))?;
    Ok(listed.succeeded() && has_rust_src(&listed.stdout))
}

/// `nightly-x86_64-…`, and not `nightly-2026-11-19-…`, which is another one.
fn has_nightly(listed: &str) -> bool {
    listed.lines().filter_map(|line| line.trim().strip_prefix("nightly")).any(|rest| {
        rest.strip_prefix('-').is_none_or(|rest| !rest.starts_with(|c: char| c.is_ascii_digit()))
    })
}

fn has_rust_src(listed: &str) -> bool {
    listed.lines().any(|line| line.starts_with("rust-src") && line.contains("(installed)"))
}

/// The compiler-artifact messages cargo emits on stdout, reduced to what we
/// read.
#[derive(Debug, Deserialize)]
struct CargoMessage {
    reason: String,
    #[serde(default)]
    target: Option<MessageTarget>,
    #[serde(default)]
    executable: Option<PathBuf>,
    #[serde(default)]
    filenames: Vec<PathBuf>,
}

#[derive(Debug, Deserialize)]
struct MessageTarget {
    name: String,
}

/// Pick the artifact this target produced out of cargo's message stream.
///
/// Reading the path from cargo rather than guessing `target/release/<name>`
/// keeps us correct for libraries, for renamed binaries, and for whatever
/// cargo does next.
fn artifact_from_messages(stdout: &str, target_name: &str) -> Option<PathBuf> {
    let mut found = None;
    for line in stdout.lines() {
        let Ok(message) = serde_json::from_str::<CargoMessage>(line) else { continue };
        if message.reason != "compiler-artifact" {
            continue;
        }
        if message.target.as_ref().is_none_or(|t| t.name != target_name) {
            continue;
        }
        if let Some(executable) = message.executable {
            found = Some(executable);
        } else if let Some(first) = message.filenames.into_iter().next() {
            found = Some(first);
        }
    }
    found
}

fn count_warnings(stderr: &str) -> usize {
    stderr.lines().filter(|line| line.trim_start().starts_with("warning:")).count()
}

impl BuildSystem for CargoBuildSystem {
    fn targets(&self, root: &Path) -> Result<Vec<Target>> {
        crate::project::discover(&self.runner, root).map(|(_, targets)| targets)
    }

    fn build_environment(&self, configuration: &BuildConfiguration) -> BTreeMap<String, String> {
        self.env_for(configuration)
    }

    /// A test harness catches panics, so it cannot be linked with a standard
    /// library that has none to catch.
    fn test_environment(
        &self,
        configuration: &BuildConfiguration,
    ) -> Option<(BTreeMap<String, String>, String)> {
        configuration.needs_nightly().then(|| {
            let tested =
                BuildConfiguration { panic: Some(PanicStrategy::Abort), ..configuration.clone() };
            let mut env = self.env_for(&tested);
            // The same folder, so that one is all there is to clear away.
            let directory = self.target_directory_for(configuration);
            env.insert("CARGO_TARGET_DIR".into(), directory.display().to_string());
            let instead = "built with the ordinary standard library, because tests cannot be \
                           built with this one";
            (env, instead.to_string())
        })
    }

    fn build_directory(&self, configuration: &BuildConfiguration) -> Option<PathBuf> {
        Some(self.target_directory_for(configuration))
    }

    fn build(&self, target: &Target, configuration: &BuildConfiguration) -> Result<BuildOutcome> {
        let arguments = self.build_arguments(target);
        let invocation = ToolInvocation::new("cargo", arguments)
            .in_directory(self.runner.root().display().to_string());
        let output = self.runner.run_with_env(invocation, &self.env_for(configuration))?;

        let artifact = if output.succeeded() {
            let found = artifact_from_messages(&output.stdout, &target.name);
            if found.is_none() {
                // The build reported success and produced nothing we can find.
                // Better to say so than to measure a stale artifact from a
                // previous configuration.
                return Err(Error::Other(format!(
                    "cargo reported success for `{}` but named no artifact",
                    target.name
                )));
            }
            found
        } else {
            None
        };

        Ok(BuildOutcome {
            configuration: configuration.clone(),
            artifact,
            succeeded: output.succeeded(),
            duration: output.duration,
            warnings: count_warnings(&output.stderr),
            evidence: output.evidence,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use binmap_core::capability::Capabilities;
    use binmap_core::config::{Lto, OptLevel};
    use binmap_core::evidence::EvidenceStore;
    use binmap_core::traits::TargetFamily;

    #[test]
    fn a_dated_nightly_is_not_the_one_that_is_asked_for() {
        // As rustup 1.29 lists them.
        let dated = "stable-x86_64-unknown-linux-gnu (active, default)\n\
                     nightly-2026-11-19-x86_64-unknown-linux-gnu\n";
        assert!(!has_nightly(dated));
        assert!(has_nightly(&format!("{dated}nightly-x86_64-unknown-linux-gnu\n")));
        assert!(!has_nightly("no installed toolchains"));
    }

    fn system() -> CargoBuildSystem {
        CargoBuildSystem::new(ToolRunner::new(EvidenceStore::new(), "."), "/tmp/binmap-target")
    }

    fn target() -> Target {
        Target {
            id: "app::app".into(),
            name: "app".into(),
            family: TargetFamily::Rust,
            kind: "bin".to_string(),
            package: "app".into(),
            manifest: "Cargo.toml".into(),
            capabilities: Capabilities::none(),
        }
    }

    #[test]
    fn a_relative_target_directory_does_not_nest_inside_the_project() {
        // Cargo runs in the project root, so a relative path would be resolved
        // there a second time — the sweep built into `project/project/target`
        // until this was fixed.
        let system = CargoBuildSystem::new(
            ToolRunner::new(EvidenceStore::new(), "/home/ada/app"),
            "target/binmap",
        );
        let directory = system.target_directory_for(&BuildConfiguration::default());
        assert!(directory.is_absolute(), "{}", directory.display());
        assert_eq!(directory, PathBuf::from("/home/ada/app/target/binmap/profile-default"));
    }

    #[test]
    fn a_sweep_never_touches_the_users_target_directory() {
        let system = system();
        let env = system.environment_for(&BuildConfiguration::default_release());
        let directory = env.get("CARGO_TARGET_DIR").expect("always set");
        assert!(directory.starts_with("/tmp/binmap-target"), "{directory}");
    }

    #[test]
    fn the_gates_inherit_the_environment_the_build_used() {
        // The whole point of putting the target directory in the environment:
        // a gate command the caller wrote knows nothing about configurations,
        // and must still build where the sweep built, under the same profile.
        let system = system();
        let configuration =
            BuildConfiguration { opt_level: Some(OptLevel::Size), ..Default::default() };
        let env = BuildSystem::build_environment(&system, &configuration);
        assert_eq!(env.get("CARGO_PROFILE_RELEASE_OPT_LEVEL").map(String::as_str), Some("s"));
        assert!(env.contains_key("CARGO_TARGET_DIR"));
    }

    #[test]
    fn each_configuration_builds_into_its_own_directory_so_a_resume_finds_it() {
        let system = system();
        let small = BuildConfiguration { opt_level: Some(OptLevel::Size), ..Default::default() };
        let fat = BuildConfiguration { lto: Some(Lto::Fat), ..Default::default() };
        assert_ne!(system.target_directory_for(&small), system.target_directory_for(&fat));
    }

    #[test]
    fn the_configuration_reaches_cargo_through_the_environment_not_a_manifest_edit() {
        let system = system();
        let configuration =
            BuildConfiguration { opt_level: Some(OptLevel::Size), ..Default::default() };
        let env = system.environment_for(&configuration);
        assert_eq!(env.get("CARGO_PROFILE_RELEASE_OPT_LEVEL").map(String::as_str), Some("s"));
        // Nothing on the command line mentions the manifest, and nothing
        // writes to it.
        let arguments = system.build_arguments(&target());
        assert!(!arguments.iter().any(|a| a.contains("Cargo.toml")));
    }

    #[test]
    fn the_reproduction_command_is_something_a_user_can_retype() {
        let system = system();
        let configuration =
            BuildConfiguration { opt_level: Some(OptLevel::Size), ..Default::default() };
        let command = system.reproduction_command(&target(), &configuration);
        assert!(command.starts_with("cargo build --profile=release"), "{command}");
        assert!(command.contains("--config 'profile.release.opt-level=\"s\"'"), "{command}");
    }

    #[test]
    fn a_rebuilt_standard_library_reaches_the_build_and_not_the_tests() {
        let system = system();
        let configuration =
            BuildConfiguration { panic: Some(PanicStrategy::ImmediateAbort), ..Default::default() };
        let env = system.environment_for(&configuration);
        assert_eq!(env["CARGO_PROFILE_RELEASE_PANIC"], "immediate-abort");
        assert_eq!(env["RUSTUP_TOOLCHAIN"], "nightly");
        assert!(env.contains_key("CARGO_UNSTABLE_BUILD_STD"));
        assert!(env.contains_key("CARGO_BUILD_TARGET"), "cargo refuses without one");

        let (tests, instead) = system.test_environment(&configuration).unwrap();
        assert_eq!(tests["CARGO_PROFILE_RELEASE_PANIC"], "abort");
        assert!(!tests.contains_key("CARGO_UNSTABLE_BUILD_STD"));
        assert_eq!(tests["CARGO_TARGET_DIR"], env["CARGO_TARGET_DIR"]);
        assert!(instead.contains("ordinary standard library"));

        let command = system.reproduction_command(&target(), &configuration);
        assert!(command.starts_with("cargo +nightly build"), "{command}");
        assert!(command.contains("-Zpanic-immediate-abort"), "{command}");

        // And nothing of it is in any other build.
        let usual = system.environment_for(&BuildConfiguration::default_release());
        assert!(!usual.contains_key("RUSTUP_TOOLCHAIN"));
        assert!(system.test_environment(&BuildConfiguration::default_release()).is_none());
    }

    #[test]
    fn the_artifact_path_comes_from_cargo_rather_than_from_a_guess() {
        let stdout = concat!(
            r#"{"reason":"compiler-artifact","target":{"name":"other"},"executable":"/x/other"}"#,
            "\n",
            r#"{"reason":"compiler-artifact","target":{"name":"app"},"executable":"/x/app"}"#,
            "\n",
            r#"{"reason":"build-finished","success":true}"#,
        );
        assert_eq!(artifact_from_messages(stdout, "app"), Some(PathBuf::from("/x/app")));
        assert_eq!(artifact_from_messages(stdout, "absent"), None);
    }

    #[test]
    fn a_library_is_found_through_its_filenames_since_it_has_no_executable() {
        let stdout = r#"{"reason":"compiler-artifact","target":{"name":"lib"},"filenames":["/x/liblib.rlib"]}"#;
        assert_eq!(artifact_from_messages(stdout, "lib"), Some(PathBuf::from("/x/liblib.rlib")));
    }
}
