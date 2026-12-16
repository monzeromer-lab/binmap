//! Trust tiers, the sweep matrix, and the settings a session runs under.

use crate::load::Network;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// What the application is allowed to do without asking again.
///
/// One dial with four settings, always visible and never raised silently
/// (`U9`). The words and their effects are the design's, not ours:
///
/// | Tier | Effect |
/// |---|---|
/// | Observe | Measures and explains, and writes nothing. |
/// | Propose | Generates diffs and never applies them. **The default.** |
/// | Tune | Writes build configuration only, after the tests pass and the benchmark confirms. |
/// | Autonomous | Applies source patches that passed. Opening a pull request is not built. |
///
/// Ordered, so "requires at least" is a comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TrustTier {
    /// Read the project and measure it. Writes nothing at all.
    Observe,
    /// Additionally: generate patches and show their diffs, and never apply
    /// them. This is the default — the tool is useful without ever writing,
    /// and starting here means the first write is always a decision.
    #[default]
    Propose,
    /// Additionally: write build configuration — `[profile.release]` and
    /// nothing else — and only after the tests pass and the benchmark
    /// confirms. Source is not touched at this tier.
    Tune,
    /// Additionally: apply source patches and open a pull request. Never
    /// reached by inference (`N7`), and additionally gated by
    /// `allow_source_patches = true` in the project's `binmap.toml`.
    Autonomous,
}

impl TrustTier {
    pub fn label(self) -> &'static str {
        match self {
            TrustTier::Observe => "Observe",
            TrustTier::Propose => "Propose",
            TrustTier::Tune => "Tune",
            TrustTier::Autonomous => "Autonomous",
        }
    }

    /// The tier's own description of what it permits, as the tier dialog shows
    /// it. A user deciding whether to raise a tier needs a sentence, not a
    /// permission bit.
    pub fn permits(self) -> &'static str {
        match self {
            TrustTier::Observe => "Observe measures and explains, and writes nothing.",
            TrustTier::Propose => {
                "Propose generates diffs and never applies them. This is the default."
            }
            TrustTier::Tune => {
                "Tune writes build configuration only, after the tests pass and the benchmark \
                 confirms."
            }
            TrustTier::Autonomous => {
                "Autonomous applies source patches that passed every gate. It also requires \
                 allow_source_patches = true in binmap.toml."
            }
        }
    }

    pub const ALL: [TrustTier; 4] =
        [TrustTier::Observe, TrustTier::Propose, TrustTier::Tune, TrustTier::Autonomous];

    /// Where the tier sits on the dial, 0 to 3.
    pub fn rank(self) -> u8 {
        match self {
            TrustTier::Observe => 0,
            TrustTier::Propose => 1,
            TrustTier::Tune => 2,
            TrustTier::Autonomous => 3,
        }
    }

    /// Check an action against the session's tier, producing the error that
    /// states the reason rather than making the action disappear.
    pub fn require(self, required: TrustTier, action: &str) -> crate::Result<()> {
        if self >= required {
            Ok(())
        } else {
            Err(crate::Error::TierTooLow { action: action.to_string(), required, current: self })
        }
    }
}

impl std::fmt::Display for TrustTier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

/// The user's benchmark, where they have one. Runtime is measured through this
/// and through nothing else — we do not invent a workload on their behalf.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BenchmarkCommand {
    pub program: String,
    #[serde(default)]
    pub arguments: Vec<String>,
    /// How many times to run it per configuration. The noise floor is measured
    /// with the same count so the two are comparable.
    #[serde(default = "default_samples")]
    pub samples: u32,
}

/// What to run when profiling (`[perf]` in `binmap.toml`).
///
/// Separate from the benchmark because the two want different things. A
/// benchmark should be short, so it can be repeated; a profile needs a program
/// that keeps working for several seconds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PerfWorkload {
    /// Passed to the program. Empty means none were given.
    #[serde(default)]
    pub arguments: Vec<String>,
    /// How long to sample for, at most.
    pub seconds: u32,
}

impl Default for PerfWorkload {
    fn default() -> Self {
        Self { arguments: Vec::new(), seconds: 8 }
    }
}

/// What to run when recording a crash (`[replay]` in `binmap.toml`).
///
/// Separate again, because recording is thousands of times slower than
/// running: it wants the shortest run that still crashes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayWorkload {
    /// `None` is to use what the core dump says was run.
    #[serde(default)]
    pub arguments: Option<Vec<String>>,
    /// When to give up.
    pub seconds: u32,
}

impl Default for ReplayWorkload {
    fn default() -> Self {
        Self { arguments: None, seconds: 300 }
    }
}

/// What to load, and as if on what. The same for everybody who measures the
/// page, or their figures do not compare.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadWorkload {
    /// The built site. `None` is where the bundler puts it.
    #[serde(default)]
    pub folder: Option<PathBuf>,
    pub page: String,
    pub network: Network,
    /// How many times slower to make the processor.
    pub cpu: u32,
    pub loads: usize,
    /// Longer than this is a failure. Not set unless the project sets it: no
    /// two loads take the same time, and a check that fails by chance is a
    /// check people learn to ignore.
    #[serde(default)]
    pub limit_ms: Option<u32>,
}

impl Default for LoadWorkload {
    fn default() -> Self {
        Self {
            folder: None,
            page: "/".into(),
            network: Network::default(),
            cpu: 4,
            loads: 9,
            limit_ms: None,
        }
    }
}

fn default_samples() -> u32 {
    7
}

/// The axes of the sweep, and the values to try on each.
///
/// An empty axis means "leave it at the profile default", which is different
/// from "try every value" — a sweep that silently expanded would be a sweep
/// the user did not ask for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SweepMatrix {
    pub opt_level: Vec<OptLevel>,
    pub lto: Vec<Lto>,
    pub codegen_units: Vec<u32>,
    pub panic: Vec<PanicStrategy>,
    pub strip: Vec<Strip>,
    pub debug: Vec<DebugInfo>,
    pub overflow_checks: Vec<bool>,
    #[serde(default)]
    pub target_cpu: Vec<String>,
}

impl Default for SweepMatrix {
    /// The default matrix: the axes that pay for themselves on almost every
    /// crate, sized so a first sweep finishes rather than impresses.
    fn default() -> Self {
        Self {
            opt_level: vec![
                OptLevel::Three,
                OptLevel::Two,
                OptLevel::Size,
                OptLevel::SizeNoLoopVec,
            ],
            lto: vec![Lto::Off, Lto::Thin, Lto::Fat],
            codegen_units: vec![16, 1],
            panic: vec![PanicStrategy::Unwind, PanicStrategy::Abort],
            // Not `Strip::None`. Cargo's release profile strips debug info by
            // default, so setting `none` explicitly turns that off and costs
            // megabytes — a real configuration, and one nobody should ship. It
            // stays available through binmap.toml for anyone who wants to see
            // the number; it does not get half the default sweep's builds.
            strip: vec![Strip::Debuginfo, Strip::Symbols],
            debug: vec![DebugInfo::None],
            overflow_checks: vec![false],
            target_cpu: Vec::new(),
        }
    }
}

impl SweepMatrix {
    /// How many configurations this matrix describes. Shown before the sweep
    /// starts, because the honest answer to "how long will this take" is this
    /// number times one build.
    pub fn cardinality(&self) -> usize {
        fn axis(len: usize) -> usize {
            len.max(1)
        }
        axis(self.opt_level.len())
            * axis(self.lto.len())
            * axis(self.codegen_units.len())
            * axis(self.panic.len())
            * axis(self.strip.len())
            * axis(self.debug.len())
            * axis(self.overflow_checks.len())
            * axis(self.target_cpu.len())
    }
}

macro_rules! cargo_value {
    ($name:ident { $($variant:ident => $serialized:literal),* $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        pub enum $name { $($variant),* }

        impl $name {
            /// The value as it appears in `Cargo.toml` and on the `--config`
            /// command line.
            pub fn as_toml(self) -> &'static str {
                match self { $(Self::$variant => $serialized),* }
            }
        }

        impl $name {
            /// The inverse of [`Display`](std::fmt::Display).
            ///
            /// Round-tripping a value through its displayed form is how the
            /// interface reconstructs the configuration a measurement was
            /// built under. A spelling we do not recognise yields `None`
            /// rather than a default, because a silently wrong axis is worse
            /// than an absent one.
            pub fn from_display(value: &str) -> Option<Self> {
                [$(Self::$variant),*]
                    .into_iter()
                    .find(|candidate| candidate.to_string() == value)
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.as_toml().trim_matches('"'))
            }
        }
    };
}

cargo_value!(OptLevel {
    Zero => "0",
    One => "1",
    Two => "2",
    Three => "3",
    Size => "\"s\"",
    SizeNoLoopVec => "\"z\"",
});

cargo_value!(Lto {
    Off => "false",
    Thin => "\"thin\"",
    Fat => "\"fat\"",
});

cargo_value!(PanicStrategy {
    Unwind => "\"unwind\"",
    Abort => "\"abort\"",
    // `F0.3`: the standard library is built again without the code that words
    // a panic. Never tried unless asked for: it needs a nightly toolchain with
    // rust-src, and a program built this way dies without a message.
    ImmediateAbort => "\"immediate-abort\"",
});

cargo_value!(Strip {
    None => "\"none\"",
    Debuginfo => "\"debuginfo\"",
    Symbols => "\"symbols\"",
});

cargo_value!(DebugInfo {
    None => "0",
    LineTablesOnly => "\"line-tables-only\"",
    Limited => "1",
    Full => "2",
});

/// Everything a session needs to know about the project it was opened on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectConfig {
    /// The directory holding the workspace or package manifest.
    pub root: PathBuf,
    /// The package to sweep, when the root is a workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    /// The binary or library target within that package.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub benchmark: Option<BenchmarkCommand>,
    #[serde(default)]
    pub perf: PerfWorkload,
    #[serde(default)]
    pub replay: ReplayWorkload,
    #[serde(default)]
    pub load: LoadWorkload,
    /// The test command, where the user's is not `cargo test`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_command: Option<BenchmarkCommand>,
    #[serde(default)]
    pub matrix: SweepMatrix,
    /// Keep every configuration's build directory rather than reclaiming it.
    ///
    /// Off by default. A ninety-six configuration sweep of a project with
    /// twenty-five dependencies wrote 8.6 GB and filled the disk; a resumed
    /// sweep never reads those intermediates, because resume skips the
    /// configurations they belong to.
    #[serde(default)]
    pub keep_build_directories: bool,
    /// The profile to sweep.
    ///
    /// `release` unless the project ships from somewhere else. `F0.1` asks for
    /// profiles to be enumerated, and this is what the enumeration is for.
    #[serde(default = "release_profile")]
    pub profile: String,
    /// Our target directory, kept separate so the user's own cache is never
    /// disturbed (`F0.8`).
    pub target_directory: PathBuf,
    /// The cap on concurrent builds. Defaults to half the machine's parallelism,
    /// because a sweep that saturates the machine also invalidates its own
    /// timing measurements.
    pub parallelism: usize,
    #[serde(default)]
    pub trust_tier: TrustTier,
    /// Whether this project's code may be sent to a cloud model
    /// (`DESIGN-AI §6.3`).
    ///
    /// True by default, because the design frames this as something a project
    /// opts *out* of. When false the cloud providers are not merely hidden but
    /// unselectable with the reason shown — a picker that silently dropped them
    /// could not explain the absence, and the user would conclude the
    /// application was broken.
    #[serde(default = "allow_cloud_models_default")]
    pub allow_cloud_models: bool,
    /// Whether the Autonomous tier may change this project's source. The
    /// project's own word, read from its `binmap.toml`, as well as the user's.
    #[serde(default)]
    pub allow_source_patches: bool,
}

fn allow_cloud_models_default() -> bool {
    true
}

impl ProjectConfig {
    /// Open a project at `root`.
    ///
    /// The path is made absolute here. Every tool runs with the project root
    /// as its working directory, so a relative target directory would be
    /// resolved against the root a second time and the sweep would build into
    /// `project/project/target` — which it did, until this line existed.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        let root = root.canonicalize().unwrap_or(root);
        // Where each kind of project already keeps what can be thrown away.
        let is_web = root.join("package.json").is_file() && !root.join("Cargo.toml").is_file();
        let is_csharp = !root.join("Cargo.toml").is_file()
            && std::fs::read_dir(&root).into_iter().flatten().flatten().any(|entry| {
                let path = entry.path();
                let ending = path.extension().and_then(|ending| ending.to_str());
                matches!(ending, Some("csproj" | "sln" | "slnx"))
            });
        let target_directory = match is_web {
            true => root.join("node_modules").join(".binmap"),
            false if is_csharp => root.join("obj").join("binmap"),
            false => root.join("target").join("binmap"),
        };
        Self {
            root,
            package: None,
            target: None,
            benchmark: None,
            perf: PerfWorkload::default(),
            replay: ReplayWorkload::default(),
            load: LoadWorkload::default(),
            test_command: None,
            matrix: SweepMatrix::default(),
            keep_build_directories: false,
            profile: release_profile(),
            target_directory,
            parallelism: default_parallelism(),
            trust_tier: TrustTier::default(),
            allow_cloud_models: allow_cloud_models_default(),
            allow_source_patches: false,
        }
    }
}

fn release_profile() -> String {
    "release".to_string()
}

fn default_parallelism() -> usize {
    std::thread::available_parallelism().map(|n| (n.get() / 2).max(1)).unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blocked_action_states_its_reason() {
        let error = TrustTier::Observe.require(TrustTier::Tune, "write Cargo.toml").unwrap_err();
        let message = error.to_string();
        assert!(message.contains("write Cargo.toml"), "{message}");
        assert!(message.contains("Tune") && message.contains("Observe"), "{message}");
    }

    #[test]
    fn the_dial_reads_the_way_the_design_labels_it() {
        assert_eq!(
            TrustTier::ALL.map(TrustTier::label),
            ["Observe", "Propose", "Tune", "Autonomous"]
        );
        assert_eq!(TrustTier::ALL.map(TrustTier::rank), [0, 1, 2, 3]);
    }

    #[test]
    fn propose_is_the_default_so_the_first_write_is_always_a_decision() {
        assert_eq!(TrustTier::default(), TrustTier::Propose);
        // And the default cannot write build configuration.
        assert!(TrustTier::default().require(TrustTier::Tune, "apply").is_err());
    }

    #[test]
    fn the_default_matrix_states_its_own_size() {
        // 4 opt-levels x 3 lto x 2 cgu x 2 panic x 2 strip x 1 debug x 1 overflow
        assert_eq!(SweepMatrix::default().cardinality(), 96);
    }

    #[test]
    fn an_empty_axis_counts_as_the_profile_default_not_as_zero() {
        let matrix = SweepMatrix {
            opt_level: vec![OptLevel::Three],
            lto: Vec::new(),
            codegen_units: Vec::new(),
            panic: Vec::new(),
            strip: Vec::new(),
            debug: Vec::new(),
            overflow_checks: Vec::new(),
            target_cpu: Vec::new(),
        };
        assert_eq!(matrix.cardinality(), 1);
    }

    #[test]
    fn a_configuration_survives_the_round_trip_through_its_own_settings() {
        use crate::configuration::BuildConfiguration;
        let original = BuildConfiguration {
            opt_level: Some(OptLevel::Size),
            lto: Some(Lto::Fat),
            codegen_units: Some(1),
            panic: Some(PanicStrategy::Abort),
            strip: Some(Strip::Symbols),
            debug: Some(DebugInfo::LineTablesOnly),
            overflow_checks: Some(true),
            target_cpu: Some("x86-64-v3".into()),
        };

        let mut restored = BuildConfiguration::default();
        restored.apply_settings(&original.settings());
        assert_eq!(restored, original, "the interface would apply a different configuration");
    }

    #[test]
    fn an_axis_value_we_do_not_recognise_is_left_unset_rather_than_defaulted() {
        use crate::configuration::BuildConfiguration;
        let mut configuration = BuildConfiguration::default();
        configuration.apply_settings(&[("opt-level", "fast"), ("lto", "fat")]);
        assert_eq!(configuration.opt_level, None, "a silently wrong axis is worse than none");
        assert_eq!(configuration.lto, Some(Lto::Fat));
    }

    #[test]
    fn cargo_values_serialize_the_way_cargo_reads_them() {
        assert_eq!(OptLevel::Size.as_toml(), "\"s\"");
        assert_eq!(Lto::Off.as_toml(), "false");
        assert_eq!(OptLevel::Size.to_string(), "s");
    }
}
