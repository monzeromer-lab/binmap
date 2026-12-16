//! The seam between the interface and everything that computes.
//!
//! Dropping the IPC boundary removed the thing that structurally prevented a
//! view from calling an analysis, so the separation is enforced by the
//! dependency graph instead: `binmap-gui` depends on this crate and on
//! `binmap-session`, and reaches analyses through [`Engine`]. It cannot call an
//! analysis because it does not depend on one (§2.4).
//!
//! Every method here either returns immediately or returns a [`RunId`] and
//! streams. Nothing blocks the interface.

use crate::configuration::BuildConfiguration;
use crate::event::{Cancellation, EventSink, RunId};
use crate::evidence::Evidence;
use crate::finding::Finding;
use crate::traits::Target;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// One probe of the environment, and the exact command that fixes it.
///
/// `U10`'s whole point: never assume a capability that has not been confirmed,
/// and when one is missing, say what to type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Probe {
    /// The group the environment panel files this under.
    pub group: String,
    pub name: String,
    pub status: ProbeStatus,
    /// What was found, in one line: a version, a path, or what was missing.
    pub detail: String,
    /// The command that fixes it. `None` when nothing is wrong.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remedy: Option<String>,
    /// The label for the button beside the fix, where the fix can be applied
    /// from inside the application. `U10`: every fix that can be applied
    /// in-app has a button next to it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
}

impl Probe {
    pub fn present(
        group: impl Into<String>,
        name: impl Into<String>,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            group: group.into(),
            name: name.into(),
            status: ProbeStatus::Present,
            detail: detail.into(),
            remedy: None,
            action: None,
        }
    }

    /// Something is wrong, and this is the command that fixes it.
    ///
    /// The remedy is not optional here: a probe that reports a problem without
    /// saying what to type has told the user there is a problem and left them
    /// with it.
    pub fn needs(
        group: impl Into<String>,
        name: impl Into<String>,
        status: ProbeStatus,
        detail: impl Into<String>,
        remedy: impl Into<String>,
    ) -> Self {
        Self {
            group: group.into(),
            name: name.into(),
            status,
            detail: detail.into(),
            remedy: Some(remedy.into()),
            action: None,
        }
    }

    /// Attach the label for the in-app button.
    pub fn with_action(mut self, action: impl Into<String>) -> Self {
        self.action = Some(action.into());
        self
    }

    pub fn needs_attention(&self) -> bool {
        self.status != ProbeStatus::Present
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeStatus {
    /// Present and usable.
    Present,
    /// Absent, and something depends on it. The remedy is populated.
    Missing,
    /// Present but not usable as-is — wrong version, or a kernel setting in the
    /// way. The remedy is populated.
    Unusable,
}

impl ProbeStatus {
    pub fn label(self) -> &'static str {
        match self {
            ProbeStatus::Present => "Present",
            ProbeStatus::Missing => "Missing",
            ProbeStatus::Unusable => "Unusable",
        }
    }
}

/// One configuration, measured, as the Profile Lab renders it.
///
/// The engine held all of this and exposed none of it, so the interface had no
/// source for its table, its scatter or its noise-floor line. Everything here
/// is a measurement or a conclusion drawn from one; nothing is presentation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Measurement {
    /// The configuration's stable name, and the row's identity.
    pub id: String,
    /// The flags, as a user would read them.
    pub flags: String,
    /// The axes this configuration set, for the selected-configuration panel.
    pub settings: Vec<(String, String)>,
    /// `None` when the candidate did not build.
    pub size_bytes: Option<u64>,
    /// Against the baseline. Negative is smaller.
    pub size_delta: Option<i64>,
    /// `None` when no benchmark is declared — which is different from fast.
    pub runtime_nanos: Option<u64>,
    /// `None` when the sweep built concurrently and wall-clock time therefore
    /// measured the machine's load rather than the configuration.
    pub build_time_nanos: Option<u64>,
    pub gates: crate::gate::VerificationReport,
    /// Derived by Pareto dominance, against the machine's noise floor. Never
    /// flagged by whatever produced the point.
    pub on_frontier: bool,
    pub built: bool,
    /// What it gives up, where that is not to be read from `settings`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gives_up: Vec<String>,
    /// The command that makes this build, where a profile cannot say all of it
    /// and so there is nothing to write into Cargo.toml. For a page, where its
    /// flags cannot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by_hand: Option<String>,
}

/// What the builds of a sweep are builds of.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Product {
    /// A file cargo made. Its size is its size on disk.
    #[default]
    Program,
    /// Scripts a page loads. Their size is what a first visit downloads.
    Page,
    /// The folder a C# program ships as. Its size is that of every file in it.
    Folder,
}

impl Measurement {
    pub fn passed(&self) -> bool {
        self.gates.passed()
    }

    /// The gate that rejected it, for the table's Gates column.
    pub fn rejected_by(&self) -> Option<crate::gate::Gate> {
        self.gates.rejected_by()
    }
}

/// One sweep, and everything the Profile Lab needs to draw it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SweepSummary {
    pub run: crate::event::RunId,
    pub target: String,
    /// What `cargo build --release` produces with no help from us. Every delta
    /// is against this.
    pub baseline_bytes: Option<u64>,
    /// How much this machine varies on its own, as a fraction.
    ///
    /// Shown beside every timing number rather than kept as an internal
    /// threshold: a user comparing two numbers deserves to know how far apart
    /// they have to be before the comparison means anything.
    pub noise_floor: Option<f64>,
    pub noise_floor_samples: usize,
    pub measured: Vec<Measurement>,
    pub complete: bool,
    #[serde(default)]
    pub product: Product,
}

impl SweepSummary {
    pub fn frontier(&self) -> impl Iterator<Item = &Measurement> {
        self.measured.iter().filter(|m| m.on_frontier)
    }

    pub fn rejected(&self) -> usize {
        self.measured.iter().filter(|m| !m.passed()).count()
    }

    /// The noise floor as the interface states it: "0.9%".
    pub fn noise_floor_label(&self) -> Option<String> {
        self.noise_floor.map(|floor| format!("{:.1}%", floor * 100.0))
    }

    /// The best size against the baseline, as a fraction.
    pub fn best_reduction(&self) -> Option<f64> {
        let baseline = self.baseline_bytes? as f64;
        if baseline == 0.0 {
            return None;
        }
        let best = self
            .measured
            .iter()
            .filter(|m| m.passed() && m.built)
            .filter_map(|m| m.size_bytes)
            .min()? as f64;
        Some((baseline - best) / baseline)
    }
}

/// Which sweep a target's results are read from, oldest first in `sweeps`:
/// the last that ran to its end, or failing that the last there is.
///
/// Stopping a second sweep after two builds must not hide the ninety-six of
/// the first. `complete` returns `None` for one that does not count.
pub fn in_view<S>(
    sweeps: impl IntoIterator<Item = S>,
    complete: impl Fn(&S) -> Option<bool>,
) -> Option<S> {
    let mut chosen: Option<(S, bool)> = None;
    for sweep in sweeps {
        let Some(whole) = complete(&sweep) else { continue };
        if whole || !chosen.as_ref().is_some_and(|(_, whole)| *whole) {
            chosen = Some((sweep, whole));
        }
    }
    chosen.map(|(sweep, _)| sweep)
}

/// A change the user may apply, and everything they need to decide.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proposal {
    pub id: String,
    /// The finding this proposal acts on.
    pub finding: String,
    pub summary: String,
    /// The unified diff, exactly as it would be written.
    pub diff: String,
    /// The files it touches, so the apply dialog can state what it will write.
    pub writes: Vec<std::path::PathBuf>,
}

/// A run the engine can be asked to start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    /// Sweep the configured matrix over the selected target (`F0.2`, `F0.3`).
    Sweep { target: String },
    /// Resume a sweep that was cancelled, skipping configurations already
    /// measured (`F0.8`).
    ResumeSweep { run: RunId },
    /// Attribute the artifact's bytes to where they came from (`F1.2`-`F1.4`).
    ///
    /// Builds the target's default configuration, reads its symbol table, and
    /// reports per crate, per category and per generic.
    AttributeSize { target: String },
    /// Measure the machine's noise floor by timing one unchanged binary
    /// repeatedly. Runs before any runtime comparison, and its result is shown
    /// beside every timing number.
    NoiseFloor { target: String },
    /// Verify a proposal through the five gates without applying it.
    Verify { proposal: String },
    /// Write a verified proposal into the working tree. Requires
    /// [`TrustTier::Tune`](crate::config::TrustTier::Tune).
    Apply { proposal: String },
    /// Put the manifest back as it was before the last applied proposal.
    /// Requires the same tier as applying did.
    Undo,
    /// Analyse a core dump against a target's binary (`F2.1`–`F2.8`).
    ///
    /// The binary is the target's own build rather than a path the user
    /// supplies: a core is only meaningful beside the binary that produced it,
    /// and the correspondence check refuses the pair when they disagree.
    AnalyseCrash { target: String, core: std::path::PathBuf },
    /// Run the target and sample where its CPU time goes (`F3.1`–`F3.4`).
    Profile { target: String },
    /// Load the page several times in a browser, and time it.
    Load { target: String },
    /// Run the target until it crashes, recording it, and follow the value
    /// that did it back to where it was set (`F4.1`–`F4.5`, `A4.1`).
    Replay { target: String },
    /// Record the crash again and list every change to one variable (`F4.3`).
    Watch { target: String, variable: String },
    /// Build and test a copy of the project without a change to its source
    /// and with it (`A1.5`). Runs what the change contains. The project itself
    /// stays as it is.
    TryPatch { target: String, patch: std::path::PathBuf },
    /// Ask the selected reasoner a question about a target (`A1.1`, `U1.3`).
    ///
    /// The engine decides whether a model is called at all: `§2.4` is that the
    /// model may not lead an analysis, so the interface asks a question and
    /// orchestration chooses how to answer it. A reasoner of "none" is a
    /// legitimate answer to that choice.
    Reason { target: String, question: String, reasoner: String },
}

/// What a change to the source did to a copy of the project.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TriedPatch {
    pub patch: std::path::PathBuf,
    /// The files it changes, from the top of the project.
    pub files: Vec<String>,
    pub before: u64,
    /// `None` where the changed source does not build.
    pub after: Option<u64>,
    pub report: crate::gate::VerificationReport,
    /// The command that makes the change in the project.
    pub by_hand: String,
    /// Where it was made in the project too, the command that takes it out.
    pub undo: Option<String>,
}

impl TriedPatch {
    /// How much smaller it made the program, in percent.
    pub fn smaller_by(&self) -> Option<f64> {
        let (before, after) = (self.before as f64, self.after? as f64);
        (before > 0.0).then(|| (before - after) / before * 100.0)
    }

    /// Whether the project's tests ran and passed with it. A project without
    /// any passes everything else and says nothing about what it does.
    pub fn was_tested(&self) -> bool {
        let tests = self.report.outcome(crate::gate::Gate::TestsPass);
        tests.is_some_and(|tests| tests.result == crate::gate::GateResult::Passed)
    }
}

/// What the interface may ask of the engine.
///
/// Object-safe: the interface holds `Arc<dyn Engine>` and never names a
/// concrete engine type.
pub trait Engine: Send + Sync {
    /// The targets this project offers, grouped by family in the project view.
    fn targets(&self) -> crate::Result<Vec<Target>>;

    /// Every probe, re-run. The environment panel's re-check action calls
    /// this, which is what makes a missing tool recoverable without
    /// restarting.
    fn probe_environment(&self) -> Vec<Probe>;

    /// Start work. Returns as soon as the run is registered; results arrive on
    /// `events`.
    fn start(
        &self,
        request: Request,
        events: Arc<dyn EventSink>,
    ) -> crate::Result<(RunId, Cancellation)>;

    /// Every finding discovered so far, for a view that opened after the run
    /// began.
    fn findings(&self) -> Vec<Finding>;

    /// The evidence behind a finding, for the Inspector's Evidence tab.
    fn evidence(&self, finding: &str) -> Vec<Evidence>;

    /// Everything that was run, oldest first, with what it said.
    fn log(&self) -> Vec<Evidence> {
        Vec::new()
    }

    /// The proposals currently on offer.
    fn proposals(&self) -> Vec<Proposal>;

    /// Who could think about this (`U1.3`, `DESIGN-AI §9.1`).
    ///
    /// The interface renders these and cannot see the provider table behind
    /// them: base URLs, keys and wire quirks are not its business, and `§2.4`
    /// forbids it depending on the crate that holds them. An engine with no
    /// model layer returns just the deterministic choice, which is why that is
    /// the default rather than an error.
    fn reasoners(&self) -> Vec<crate::reasoner::Reasoner> {
        vec![crate::reasoner::Reasoner::none()]
    }

    /// The providers that need a key, and where each one's is. Asks a
    /// keyring, so never on the foreground; nor the three after it, which may
    /// wait for the reader to unlock one.
    fn keys(&self) -> crate::reasoner::ProviderKeys {
        crate::reasoner::ProviderKeys::default()
    }

    /// Keep a key. There is no way to get one back through here.
    fn keep_key(&self, _provider: &str, _key: crate::reasoner::Secret) -> crate::Result<()> {
        Err(crate::Error::Other("there is nowhere to keep a key here".into()))
    }

    fn forget_key(&self, _provider: &str) -> crate::Result<()> {
        Err(crate::Error::Other("no key is kept here".into()))
    }

    /// Ask the provider whether the key works, and say what it answered.
    fn try_key(&self, _provider: &str) -> crate::Result<String> {
        Err(crate::Error::Other("no key is kept here".into()))
    }

    /// Core dumps found near the project.
    ///
    /// Discovered rather than asked for, which is how this product finds
    /// everything else: `N8` says it is not a command-line tool, and a file
    /// dialog for something that is nearly always in one of three places is a
    /// worse answer than looking in those three places.
    fn cores(&self) -> Vec<std::path::PathBuf> {
        Vec::new()
    }

    /// The crates the user wrote, as symbols spell them.
    fn own_crates(&self) -> Vec<String> {
        Vec::new()
    }

    /// Which measured configuration the manifest already asks for, if any.
    ///
    /// Read from the file every time: the user may have edited it since.
    fn applied_configuration(&self, _target: &str) -> Option<String> {
        None
    }

    /// The applied configuration that [`Request::Undo`] would take back out.
    ///
    /// `None` once the manifest has been edited since we wrote to it.
    fn undoable(&self) -> Option<String> {
        None
    }

    /// What is worth doing about a target, in order.
    ///
    /// Assembled from the rest of this trait, so no engine can give a list
    /// that disagrees with the analyses behind it.
    fn worklist(&self, target: &str) -> crate::worklist::Worklist {
        let can = self
            .targets()
            .ok()
            .and_then(|targets| targets.into_iter().find(|t| t.id == target))
            .map(|found| found.capabilities)
            .unwrap_or_default();
        let mut list = crate::worklist::Worklist::read(&self.holdings(target).readings(), &can);
        if self.shared().is_some() {
            list.unchecked.clear();
        }
        list
    }

    /// Everything measured about a target, in one piece.
    fn holdings(&self, target: &str) -> crate::worklist::Holdings {
        crate::worklist::Holdings {
            attribution: self.attribution(target),
            earlier: self.earlier_attribution(target),
            sweep: in_view(self.sweeps(), |sweep| {
                (sweep.target == target && !sweep.measured.is_empty()).then_some(sweep.complete)
            }),
            unfinished: self
                .sweeps()
                .into_iter()
                .rfind(|sweep| sweep.target == target && !sweep.measured.is_empty())
                .filter(|sweep| !sweep.complete)
                .map(|sweep| sweep.run),
            profile: self.profile(target),
            crash: self.crash(target),
            replay: self.replay(target),
            watched: self.watched(target),
            load: self.load(target),
            replay_arguments: self.replay_arguments(target),
            own: self.own_crates(),
            applied: self.applied_configuration(target),
        }
    }

    /// What to say when this is a file somebody sent, and not a project.
    ///
    /// Nothing can be run or changed then, so the interface offers none of it.
    fn shared(&self) -> Option<String> {
        None
    }

    /// A target's most recently analysed crash.
    ///
    /// `None` until one has been. Returned rather than pushed through an event
    /// because a pane that opens after the analysis finished still needs it —
    /// the same reason `findings` and `attribution` are here.
    fn crash(&self, _target: &str) -> Option<crate::crash::CrashReport> {
        None
    }

    /// What the last change tried on a target did, in this session.
    fn tried_patch(&self, _target: &str) -> Option<TriedPatch> {
        None
    }

    /// How long a page took to load, the last time it was measured.
    fn load(&self, _target: &str) -> Option<crate::load::LoadReport> {
        None
    }

    /// What the program would be given, were its crash recorded now.
    fn replay_arguments(&self, _target: &str) -> Vec<String> {
        Vec::new()
    }

    /// Where the value behind a target's crash came from, if it was recorded
    /// in this session.
    ///
    /// Never from an earlier one: a value is read out of a recording, and the
    /// recording is gone (`F4.5`).
    fn replay(&self, _target: &str) -> Option<crate::replay::ReplayReport> {
        None
    }

    /// Every change to the variable last asked about, under the same terms.
    fn watched(&self, _target: &str) -> Option<crate::replay::ReplayReport> {
        None
    }

    /// The source around one line of a file the debug information names.
    ///
    /// Read by the engine because the interface may not go looking for files:
    /// a path in debug information is relative to wherever it was compiled.
    fn source(&self, file: &str, line: u32) -> crate::profile::Listing {
        crate::profile::Listing {
            function: String::new(),
            file: file.to_string(),
            lines: Vec::new(),
            unavailable: Some(format!("{file}:{line} cannot be read here")),
        }
    }

    /// A target's most recent profile, compared with its baseline if it has
    /// one.
    fn profile(&self, _target: &str) -> Option<crate::profile::ProfileReport> {
        None
    }

    /// Compare later measurements with the current ones instead of the first.
    ///
    /// Returns whether there was anything to make the baseline.
    fn rebase(&self, _target: &str) -> bool {
        false
    }

    /// Read back what a previous session on this target measured.
    ///
    /// Returns how many runs were adopted, or why what is there cannot be
    /// read. This is `U13`'s import half, which
    /// had no entry point at all: an hour-long sweep died with the window.
    /// Findings arrive already revalidated — import re-runs the grounding
    /// check and re-applies the provenance ceiling — so a hand-edited
    /// artifact cannot inject a claim.
    fn restore_session(&self, target: &str) -> crate::Result<usize>;

    /// Write this session out for someone else to read (`U13`).
    ///
    /// Returns where it went and what the redaction pass changed. The file
    /// goes beside our own build products rather than into the user's tree:
    /// an export is a new file they asked for, but "Binmap writes nothing to
    /// your working tree" is a promise worth keeping literally, and the path
    /// is reported so it can be attached to a bug report.
    fn export_session(&self, target: &str) -> crate::Result<(std::path::PathBuf, String)>;

    /// The benchmark command the project declares, if it declares one.
    ///
    /// `None` means runtime is not an objective — which is a different thing
    /// from the project being fast, and the interface says so rather than
    /// showing a blank number.
    fn benchmark_command(&self) -> Option<String>;

    /// The size attribution later ones are compared with, if there is one.
    fn earlier_attribution(&self, _target: &str) -> Option<crate::attribution::Attribution> {
        None
    }

    /// A target's most recent size attribution.
    ///
    /// The shape lives in this crate rather than in `binmap-binary`, so the
    /// interface can render it without gaining a dependency on the crate that
    /// reads ELF files — the same split as the gate vocabulary, and for the
    /// same reason (§2.4).
    fn attribution(&self, target: &str) -> Option<crate::attribution::Attribution>;

    /// Every sweep this session has run or restored.
    ///
    /// The Profile Lab's whole source. The engine held the measurements and
    /// exposed none of them, so the table, the scatter and the noise-floor
    /// line had nothing to read.
    fn sweeps(&self) -> Vec<SweepSummary>;

    /// The session's trust tier, so the title bar cannot show one the engine
    /// is not actually running at.
    fn trust_tier(&self) -> crate::config::TrustTier;

    /// Move the dial.
    ///
    /// Always a deliberate act by the user (`U9`, `N7`), which is why this is
    /// a method the tier dialog calls and never a side effect of anything
    /// else. The tier lives in the engine because the engine is what enforces
    /// it; the frame only displays it.
    fn set_trust_tier(&self, tier: crate::config::TrustTier);

    /// Turn a frontier point into a `Cargo.toml` edit, without writing
    /// anything. Writing it is a separate, tier-gated [`Request::Apply`].
    ///
    /// `target` names whose sweep measured it: two of them can have tried the
    /// same settings with different results.
    fn propose_configuration(
        &self,
        target: &str,
        configuration: &BuildConfiguration,
    ) -> crate::Result<Proposal>;
}
