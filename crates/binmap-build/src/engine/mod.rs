//! The concrete engine: the thing behind the facade.
//!
//! It lives here rather than in `binmap-gui` because the interface may not
//! compute (§2.4). The shipped binary constructs one of these and hands the
//! interface an `Arc<dyn Engine>`; the interface never names this type.
//!
//! The struct is a handle around a shared inner, which is what lets a run
//! detach onto a background thread while the caller keeps using the engine.
//! Nothing here blocks a caller, and nothing here paints.

mod dotnet;
mod dotnet_crash;
mod dotnet_native_crash;
mod dotnet_speed;
mod kept;
mod load;
pub mod manifest;
pub mod patch;
mod profile;
mod replay;
mod shared;
mod tools;
mod web;
pub use shared::is_session;

pub use tools::Measured;

use kept::{Sizes, Written};

use crate::cargo::CargoBuildSystem;
use crate::sweep::{Sweep, SweepOptions, SweepState};
use binmap_agent::keys::KeyStore;
use binmap_core::config::{PanicStrategy, ProjectConfig, TrustTier};
use binmap_core::configuration::BuildConfiguration;
use binmap_core::error::{Error, Result};
use binmap_core::event::{Cancellation, EngineEvent, EventSink, RunId};
use binmap_core::evidence::{Evidence, EvidenceStore};
use binmap_core::facade::{
    Engine, Measurement, Probe, Proposal, Request, SweepSummary, TriedPatch,
};
use binmap_core::finding::Finding;
use binmap_core::tool::ToolRunner;
use binmap_core::traits::{BuildSystem, MeasurementSource, Target, TargetFamily};
use binmap_measure::HyperfineBenchmark;
use binmap_session::SessionStore;
use binmap_session::artifact::{SessionArtifact, TargetMetadata};
use binmap_verify::GatePlan;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

/// One project, open.
///
/// Cheap to clone: every clone shares one evidence store, one set of findings
/// and one set of runs, which is what makes it safe to hand the same engine to
/// a view and to a background thread.
#[derive(Clone)]
pub struct BinmapEngine {
    inner: Arc<Inner>,
}

struct Inner {
    config: RwLock<ProjectConfig>,
    runner: ToolRunner,
    builder: CargoBuildSystem,
    benchmark: Option<Arc<dyn MeasurementSource>>,
    gates: GatePlan,
    targets: RwLock<Vec<Target>>,
    /// By target.
    findings: Mutex<BTreeMap<String, Vec<Finding>>>,
    proposals: Mutex<Vec<Offered>>,
    /// Sweep state per run, so a cancelled sweep can be resumed and a finished
    /// one can be written into the session artifact.
    runs: Mutex<BTreeMap<RunId, SweepState>>,
    /// Sizes by target, each with the one it is compared against.
    sizes: Mutex<BTreeMap<String, Sizes>>,
    /// The most recent crash, by target.
    crashes: Mutex<BTreeMap<String, binmap_core::crash::CrashReport>>,
    /// Crashes followed back in this session. Never saved.
    loads: Mutex<BTreeMap<String, binmap_core::load::LoadReport>>,
    /// The last change tried on each. Not kept: the source moves on.
    patches: Mutex<BTreeMap<String, TriedPatch>>,
    replays: Mutex<BTreeMap<String, binmap_core::replay::ReplayReport>>,
    watched: Mutex<BTreeMap<String, binmap_core::replay::ReplayReport>>,
    /// Profiles by target, each with the one it is compared against.
    profiles: Mutex<BTreeMap<String, profile::History>>,
    /// The last sweep of each page.
    pages: Mutex<BTreeMap<String, web::PageSweep>>,
    /// The last comparison of ways to publish, by target.
    published: Mutex<BTreeMap<String, SweepSummary>>,
    /// The last change we made to the user's manifest.
    written: Mutex<Option<Written>>,
    next_run: AtomicU64,
    /// Targets whose saved session has been read back, or looked for.
    restored: Mutex<BTreeSet<String>>,
    /// Where sessions live.
    ///
    /// Until an audit found it, nothing in production ever wrote one:
    /// `SessionStore` had no caller outside its own tests, so `F0.7`'s
    /// persistence and `F0.8`'s resume-after-exit were both unreachable
    /// however complete the types looked.
    sessions: SessionStore,
    /// Where models' keys are. Only the environment, until told otherwise.
    keys: RwLock<Arc<dyn KeyStore>>,
    /// What to say about the file this came from, when there is no project.
    shared: Option<String>,
}

fn needing_a_key(provider: &str) -> Result<&'static binmap_agent::ProviderSpec> {
    binmap_agent::provider::provider(provider).filter(|spec| spec.cloud).ok_or_else(|| {
        let known: Vec<_> = binmap_agent::PROVIDERS.iter().filter(|spec| spec.cloud).collect();
        let known: Vec<_> = known.iter().map(|spec| spec.id).collect();
        Error::Other(format!(
            "no provider `{provider}` needs a key. These do: {}",
            known.join(", ")
        ))
    })
}

/// A question for a model, and which one.
struct Asked {
    question: String,
    reasoner: String,
    measured: Measured,
}

/// A proposal, and what it was made from.
#[derive(Clone)]
struct Offered {
    proposal: Proposal,
    target: String,
    configuration: BuildConfiguration,
    /// The manifest the reader was shown a change to.
    before: String,
    after: String,
}

impl BinmapEngine {
    /// Open a project. Discovery runs here, so a caller holding an engine
    /// already knows what the project offers.
    ///
    /// If the project declares a benchmark and hyperfine is installed, runtime
    /// becomes an objective; otherwise it does not, and the frontier ranks on
    /// what was actually measured. We never invent a workload.
    pub fn open(config: ProjectConfig, gates: GatePlan) -> Result<Self> {
        Self::open_overriding(config, gates, |_| {})
    }

    /// Open a project with settings that win over its `binmap.toml`.
    ///
    /// The order is the point. Set on `config` beforehand they would be
    /// replaced by whatever the file says.
    pub fn open_overriding(
        mut config: ProjectConfig,
        gates: GatePlan,
        overrides: impl FnOnce(&mut ProjectConfig),
    ) -> Result<Self> {
        // The project's own settings, if it has any. F0.2's "configurable".
        crate::settings::apply(&mut config)?;
        overrides(&mut config);
        let benchmark = config.benchmark.clone().and_then(|command| {
            let runner = ToolRunner::new(EvidenceStore::new(), config.root.clone());
            HyperfineBenchmark::new(runner, command)
                .map(|b| Arc::new(b) as Arc<dyn MeasurementSource>)
        });
        Self::open_with(config, gates, benchmark)
    }

    /// Open a project with the user's benchmark attached. Without one, runtime
    /// is simply not an objective — never a guessed one.
    pub fn open_with(
        config: ProjectConfig,
        gates: GatePlan,
        benchmark: Option<Arc<dyn MeasurementSource>>,
    ) -> Result<Self> {
        // A page may be beside a program, or be all there is.
        let page = load::target(&config);
        let programs = dotnet::targets(&config);
        let others = page.is_some() || !programs.is_empty();
        let mut targets = match others && !config.root.join("Cargo.toml").is_file() {
            true => Vec::new(),
            false => CargoBuildSystem::new(
                ToolRunner::new(EvidenceStore::new(), config.root.clone()),
                config.target_directory.clone(),
            )
            .targets(&config.root)?,
        };
        targets.extend(page);
        targets.extend(programs);
        Ok(Self::open_with_targets(config, gates, benchmark, targets))
    }

    fn open_with_targets(
        config: ProjectConfig,
        gates: GatePlan,
        benchmark: Option<Arc<dyn MeasurementSource>>,
        targets: Vec<Target>,
    ) -> Self {
        // Beside our own build products, never in the user's tree.
        let sessions = SessionStore::new(config.target_directory.join("sessions"));
        let runner = ToolRunner::new(EvidenceStore::new(), config.root.clone());
        let builder = CargoBuildSystem::new(runner.clone(), config.target_directory.clone())
            .with_profile(config.profile.clone());

        Self {
            inner: Arc::new(Inner {
                config: RwLock::new(config),
                runner,
                builder,
                benchmark,
                gates,
                targets: RwLock::new(targets),
                findings: Mutex::default(),
                proposals: Mutex::new(Vec::new()),
                runs: Mutex::new(BTreeMap::new()),
                sizes: Mutex::new(BTreeMap::new()),
                crashes: Mutex::new(BTreeMap::new()),
                loads: Mutex::new(BTreeMap::new()),
                patches: Mutex::new(BTreeMap::new()),
                replays: Mutex::new(BTreeMap::new()),
                watched: Mutex::new(BTreeMap::new()),
                profiles: Mutex::new(BTreeMap::new()),
                pages: Mutex::default(),
                published: Mutex::default(),
                written: Mutex::new(None),
                next_run: AtomicU64::new(0),
                restored: Mutex::new(BTreeSet::new()),
                sessions,
                keys: RwLock::new(Arc::new(binmap_agent::keys::NoStore)),
                shared: None,
            }),
        }
    }

    /// Keep models' keys in the desktop's keyring. Asked for by whoever opens
    /// this, so that no test ever reaches the keyring of who runs it.
    pub fn with_keyring(self) -> Self {
        self.with_keys(Arc::new(binmap_agent::keys::Keyring))
    }

    pub fn with_keys(self, keys: Arc<dyn KeyStore>) -> Self {
        *self.inner.keys.write().expect("keys poisoned") = keys;
        self
    }

    pub fn evidence_store(&self) -> &EvidenceStore {
        self.inner.runner.store()
    }

    /// The state of one run, for the session artifact.
    pub fn run_state(&self, run: &RunId) -> Option<SweepState> {
        self.inner.runs.lock().expect("runs poisoned").get(run).cloned()
    }

    pub fn run_states(&self) -> Vec<(RunId, SweepState)> {
        self.inner
            .runs
            .lock()
            .expect("runs poisoned")
            .iter()
            .map(|(id, state)| (id.clone(), state.clone()))
            .collect()
    }

    /// Adopt a sweep a previous session left unfinished, so
    /// [`Request::ResumeSweep`] has something to resume.
    pub fn adopt_run(&self, state: SweepState) {
        self.inner.runs.lock().expect("runs poisoned").insert(state.run.clone(), state);
    }

    /// Read back what a previous session on this target measured.
    ///
    /// Returns the number of runs adopted. Findings arrive already
    /// revalidated: import re-runs the grounding check, so a hand-edited
    /// artifact cannot inject a claim that cites evidence nobody issued.
    ///
    /// Once per target. What is on disk is older than what has been measured
    /// since, so reading it a second time would put old figures back.
    pub fn restore(&self, target_id: &str) -> Result<usize> {
        if !self.inner.restored.lock().expect("restored poisoned").insert(target_id.to_string()) {
            return Ok(0);
        }
        let loaded = self.inner.sessions.load(target_id).map_err(|error| {
            // The next run saves over it. What is in there may still be worth
            // something to a newer version, or to whoever can mend it.
            match self.inner.sessions.set_aside(target_id) {
                Ok(aside) => Error::Other(format!(
                    "what was measured before cannot be read, so it was kept as {}: {error}",
                    aside.display()
                )),
                Err(_) => error,
            }
        });
        let Some(outcome) = loaded? else { return Ok(0) };
        self.adopt(target_id, outcome)
    }

    /// Take in a session, and say how many measurements it had.
    fn adopt(&self, target_id: &str, outcome: binmap_session::ImportOutcome) -> Result<usize> {
        self.inner.runner.store().adopt(outcome.artifact.evidence.clone());
        self.inner.keep_findings(target_id, outcome.findings);
        // One without areas was written by a version that did not divide the
        // file into them. It cannot be drawn, so it counts as not checked.
        let attribution = outcome.artifact.attribution.clone().filter(|a| !a.regions.is_empty());
        let mut adopted = usize::from(attribution.is_some());
        if let Some(current) = attribution {
            let baseline = outcome.artifact.run_state(kept::SIZE_BASELINE).and_then(Result::ok);
            self.inner
                .sizes
                .lock()
                .expect("sizes poisoned")
                .insert(target_id.to_string(), Sizes { current: Some(current), baseline });
        }
        if let Some(Ok(crash)) = outcome.artifact.run_state(kept::CRASH) {
            self.inner
                .crashes
                .lock()
                .expect("crashes poisoned")
                .insert(target_id.to_string(), crash);
            adopted += 1;
        }
        if let Some(Ok(load)) = outcome.artifact.run_state(kept::LOAD) {
            self.inner.loads.lock().expect("loads poisoned").insert(target_id.to_string(), load);
            adopted += 1;
        }
        if let Some(Ok(page)) = outcome.artifact.run_state::<web::PageSweep>(kept::PAGE_SWEEP) {
            self.inner.pages.lock().expect("pages poisoned").insert(target_id.to_string(), page);
            adopted += 1;
        }
        if let Some(Ok(sweep)) = outcome.artifact.run_state::<SweepSummary>(kept::PUBLISH_SWEEP) {
            let mut published = self.inner.published.lock().expect("published poisoned");
            published.insert(target_id.to_string(), sweep);
            adopted += 1;
        }
        // Each target's session has its own copy of this. Only the one that
        // still matches the file is true. One that came in a file is nobody's:
        // undoing it would write what a stranger chose where they chose.
        if self.inner.shared.is_none()
            && let Some(Ok(written)) = outcome.artifact.run_state::<Written>(kept::WRITTEN)
            && written.is_untouched()
        {
            *self.inner.written.lock().expect("written poisoned") = Some(written);
        }

        let mut sweeps: Vec<SweepState> = Vec::new();
        for record in &outcome.artifact.runs {
            if record.kind == profile::RECORD {
                if let Some(Ok(history)) =
                    outcome.artifact.run_state::<profile::History>(&record.id)
                {
                    adopted += usize::from(history.current.is_some());
                    self.inner
                        .profiles
                        .lock()
                        .expect("profiles poisoned")
                        .insert(target_id.to_string(), history);
                }
                continue;
            }
            if record.kind != "sweep" {
                continue;
            }
            // An older version wrote every target's sweeps into each session.
            if let Some(Ok(state)) = outcome.artifact.run_state::<SweepState>(&record.id)
                && state.target == target_id
            {
                sweeps.push(state);
            }
        }
        adopted += sweeps.len();
        // Names are given in the order of the sweeps and are only unique in
        // one session, so two targets have the same ones. All are renamed or
        // none, to keep that order.
        let taken = |state: &SweepState| {
            self.inner.runs.lock().expect("runs poisoned").contains_key(&state.run)
        };
        let renamed = sweeps.iter().any(taken);
        for mut state in sweeps {
            if renamed {
                state.run = self.inner.mint_run();
            }
            self.inner.runs.lock().expect("runs poisoned").insert(state.run.clone(), state);
        }
        Ok(adopted)
    }

    /// Write a proposal into the working tree.
    ///
    /// The one place in Phase 0 that touches a file the user owns, and it is
    /// gated three ways:
    ///
    /// - The tier must be at least `Tune`. Below it the write is refused with
    ///   the tier it would need, not silently skipped (`U9`).
    /// - The proposal must be one we produced. Applying an id we never issued
    ///   is the same class of mistake as citing evidence we never issued.
    /// - The configuration it came from must have passed its gates. Writing a
    ///   configuration whose tests failed is the exact thing the gates exist
    ///   to prevent, however good its size looked.
    ///
    /// The write is recorded as evidence, so what was changed and when is on
    /// the same record as everything else.
    pub fn apply(&self, proposal_id: &str) -> Result<String> {
        let tier = self.inner.config.read().expect("config poisoned").trust_tier;
        tier.require(TrustTier::Tune, "write [profile.release] into Cargo.toml")?;

        let offered = self
            .inner
            .proposals
            .lock()
            .expect("proposals poisoned")
            .iter()
            .rfind(|offered| offered.proposal.id == proposal_id)
            .cloned()
            .ok_or_else(|| {
                Error::Other(format!("`{proposal_id}` is not a proposal this session produced"))
            })?;

        // The configuration behind it must have passed. A proposal is only as
        // good as the measurement it came from.
        let Offered { proposal, target, configuration, before, after } = offered;
        let name = configuration.name();
        let measured = self.inner.measured(&target, &name).ok_or_else(|| {
            Error::Other(format!("`{name}` was not measured, so nothing says it works"))
        })?;
        if let Some(gate) = measured.report.rejected_by() {
            return Err(Error::Other(format!(
                "`{name}` was rejected by {gate} and will not be written"
            )));
        }
        if !measured.built {
            return Err(Error::Other(format!("`{name}` did not build and will not be written")));
        }

        let manifest = proposal
            .writes
            .first()
            .ok_or_else(|| Error::Other(format!("`{proposal_id}` writes nothing")))?;
        // Written over, an undo would put back the settings we just replaced
        // and call them the ones from before.
        if before == after {
            return Err(Error::Other(format!("{} already has these settings", manifest.display())));
        }
        let now =
            std::fs::read_to_string(manifest).map_err(|source| Error::io(manifest, source))?;
        if now != before {
            return Err(Error::Other(format!(
                "{} has changed since these lines were shown. Look at them again",
                manifest.display()
            )));
        }

        // Recorded before the write, like every other tool invocation.
        let pending = self.inner.runner.store().begin(binmap_core::evidence::ToolInvocation::new(
            "binmap:apply",
            [proposal_id.to_string(), manifest.display().to_string()],
        ));
        match std::fs::write(manifest, &after) {
            Ok(()) => {
                self.inner.runner.store().complete(
                    pending,
                    manifest::unified_diff(manifest, &before, &after),
                    0,
                );
            }
            Err(source) => {
                self.inner.runner.store().complete(
                    pending,
                    format!("failed to write: {source}"),
                    -1,
                );
                return Err(Error::io(manifest, source));
            }
        }

        *self.inner.written.lock().expect("written poisoned") = Some(Written {
            manifest: manifest.clone(),
            configuration: name.clone(),
            before,
            after,
        });
        self.keep_written(&target);

        Ok(format!("Wrote {} into {}", configuration.describe(), manifest.display()))
    }

    /// Put the manifest back the way it was before the last [`apply`].
    ///
    /// Refused once the file has been edited since: putting the old text back
    /// would take the user's own edits with it.
    ///
    /// [`apply`]: BinmapEngine::apply
    pub fn undo(&self) -> Result<String> {
        let tier = self.inner.config.read().expect("config poisoned").trust_tier;
        tier.require(TrustTier::Tune, "put Cargo.toml back")?;

        let written = self
            .inner
            .written
            .lock()
            .expect("written poisoned")
            .clone()
            .ok_or_else(|| Error::Other("there is no change of ours to undo".into()))?;
        if !written.is_untouched() {
            return Err(Error::Other(format!(
                "{} has been edited since Binmap wrote to it, so putting the old version back \
                 would lose those edits. Remove the settings by hand instead.",
                written.manifest.display()
            )));
        }

        let pending = self.inner.runner.store().begin(binmap_core::evidence::ToolInvocation::new(
            "binmap:undo",
            [written.configuration.clone(), written.manifest.display().to_string()],
        ));
        if let Err(source) = std::fs::write(&written.manifest, &written.before) {
            self.inner.runner.store().complete(pending, format!("failed to write: {source}"), -1);
            return Err(Error::io(&written.manifest, source));
        }
        self.inner.runner.store().complete(
            pending,
            manifest::unified_diff(&written.manifest, &written.after, &written.before),
            0,
        );
        *self.inner.written.lock().expect("written poisoned") = None;
        let targets: BTreeSet<String> = self
            .inner
            .runs
            .lock()
            .expect("runs poisoned")
            .values()
            .filter(|state| state.measured.iter().any(|m| m.name == written.configuration))
            .map(|state| state.target.clone())
            .collect();
        for target in targets {
            self.keep_written(&target);
        }
        Ok(format!("{} is back the way it was", written.manifest.display()))
    }

    /// Save the session of a target a change was made for.
    ///
    /// The manifest is already written by now, so failing to note it is not a
    /// failure of the write.
    fn keep_written(&self, target: &str) {
        // Saving writes the whole session, so what is there is read first.
        if let Err(error) = self.restore(target) {
            tracing::warn!("{error}");
        }
        if let Ok(target) = self.target_by_id(target)
            && let Err(error) = self.inner.persist(&target)
        {
            tracing::warn!("the change could not be noted in the session: {error}");
        }
    }

    /// Write the session now. Exposed for tests; production persists at the
    /// end of every run.
    #[doc(hidden)]
    pub fn persist_for_test(&self, target: &Target) -> Result<()> {
        self.inner.persist(target)
    }

    /// Export this session for someone else to read, with the redaction pass
    /// applied (`U13`).
    pub fn export(&self, target: &Target, path: &std::path::Path) -> Result<String> {
        let mut artifact = SessionArtifact::new(self.inner.metadata_for(target))
            .with_findings(self.inner.findings_about(&target.id))
            .with_evidence(self.inner.runner.store().records())
            .with_gates(self.inner.gate_reports(&target.id));
        for state in self.inner.runs_of(&target.id) {
            artifact = artifact.with_run(state.run.to_string(), "sweep", &state)?;
        }
        if let Some(history) = self.inner.profile_history(&target.id) {
            artifact =
                artifact.with_run(profile::RECORD, profile::RECORD, &history.without_source())?;
        }
        // What was written into Cargo.toml stays out: it is the user's whole
        // file, and nobody reading the export needs it.
        artifact = self.inner.with_readings(artifact, &target.id)?;
        Ok(self.inner.sessions.export(&artifact, path)?.describe())
    }

    /// Run a sweep to completion on the calling thread.
    ///
    /// The headless harness uses this; the interface never does, because it
    /// would block a frame on ninety-six builds.
    pub fn sweep_blocking(
        &self,
        run: RunId,
        target: &Target,
        events: &dyn EventSink,
        cancellation: &Cancellation,
    ) {
        // Saving writes the whole session, so what is there is read first.
        if let Err(error) = self.restore(&target.id) {
            tracing::warn!("{error}");
        }
        self.inner.run_sweep(run, target, events, cancellation);
    }

    /// A name for a sweep that no other has. Read the session back first: a
    /// name that is already in it goes on with that sweep.
    pub fn mint_run(&self) -> RunId {
        self.inner.mint_run()
    }

    pub fn target_by_id(&self, id: &str) -> Result<Target> {
        self.inner.target_by_id(id)
    }
}

impl Inner {
    /// One configuration's result, from the sweep whose results are shown.
    ///
    /// The same settings can have been tried before, when a test was broken,
    /// or on another program. Those are not what the reader is looking at.
    fn measured(&self, target: &str, name: &str) -> Option<crate::sweep::MeasuredConfiguration> {
        let runs = self.runs.lock().expect("runs poisoned");
        let state = binmap_core::facade::in_view(runs.values(), |state| {
            (state.target == target && !state.measured.is_empty()).then_some(state.complete)
        })?;
        state.measured.iter().find(|m| m.name == name).cloned()
    }

    /// Whether this project permits a cloud model (`DESIGN-AI §6.3`).
    fn allow_cloud_models(&self) -> bool {
        self.config.read().expect("config poisoned").allow_cloud_models
    }

    /// The very program that crashed, if it is still on this machine.
    ///
    /// Our own build is a poor first guess: it goes to a directory of its own,
    /// so its build id differs from the one cargo made for the user, and a
    /// core from `cargo run` was refused every time. Only a matching build id
    /// is taken here. Anything weaker is left to the build, which says so.
    fn binary_that_crashed(
        &self,
        target: &Target,
        dump: &binmap_crash::CoreDump,
        core: &[u8],
    ) -> Option<std::path::PathBuf> {
        use binmap_crash::correspondence::{self, Correspondence};

        // The path the kernel wrote down, then every profile cargo has built.
        let recorded = dump.executable_mapping().map(|mapping| mapping.path.clone().into());
        let built = self.config.read().expect("config poisoned").root.join("target");
        let profiles = std::fs::read_dir(built)
            .into_iter()
            .flatten()
            .filter_map(|entry| Some(entry.ok()?.path().join(&target.name)));
        recorded.into_iter().chain(profiles).find(|path: &std::path::PathBuf| {
            std::fs::read(path).is_ok_and(|binary| {
                let verdict =
                    correspondence::verify(dump, core, &binary, &path.display().to_string());
                matches!(verdict, Ok(Correspondence::Certain { .. }))
            })
        })
    }

    /// Analyse a core dump against a target's binary (`F2.1`–`F2.8`).
    ///
    /// Refuses before symbolizing rather than after: a binary that did not
    /// produce this core yields a stack of real-looking symbols at
    /// real-looking lines, every one of them wrong, and nothing in the output
    /// would say so.
    fn analyse_crash(
        &self,
        target: &Target,
        core: &std::path::Path,
    ) -> Result<binmap_core::crash::CrashReport> {
        use binmap_crash::CoreDump;

        let core_data = std::fs::read(core).map_err(|source| Error::io(core, source))?;
        let dump = CoreDump::parse(&core_data)?;
        if target.capabilities.is_read_as_built() {
            return self.published_crash(target, &core_data, &dump);
        }

        let artifact = match self.binary_that_crashed(target, &dump, &core_data) {
            Some(found) => found,
            None => {
                // The build goes where a sweep's baseline does.
                let directory =
                    self.config.read().expect("config poisoned").target_directory.clone();
                let _lock = crate::lock::ProjectLock::acquire(&directory)?;
                self.builder
                    .build(target, &BuildConfiguration::default_release())?
                    .artifact
                    .ok_or_else(|| {
                        Error::Other(format!(
                            "{} did not produce a binary to compare against",
                            target.name
                        ))
                    })?
            }
        };
        let binary = std::fs::read(&artifact).map_err(|source| Error::io(&artifact, source))?;
        let analysis = binmap_crash::analyse(&core_data, &binary, &artifact)?;
        let mut report = analysis.report();
        // Worth having and not worth failing for: the stack stands without it.
        match binmap_crash::instructions::read(&self.runner, &artifact, &analysis) {
            Ok(code) => report.code = code,
            Err(error) => report.no_code = Some(error.to_string()),
        }
        Ok(report)
    }

    /// Drive one reasoning session, relaying its transcript as it goes
    /// (`A1.1`, `U1.3`).
    ///
    /// The direction here is the one `§2.4` insists on and that is easy to get
    /// backwards: orchestration reaches into the model layer, and the model
    /// layer never reaches back into an analysis. The question came from the
    /// interface; what answers it is decided here.
    fn run_reasoning(
        &self,
        run: RunId,
        target: &Target,
        Asked { question, reasoner, measured }: &Asked,
        events: &dyn EventSink,
        cancellation: &Cancellation,
    ) {
        use binmap_agent::backend::ModelBackend;

        events.emit(EngineEvent::Started {
            run: run.clone(),
            description: format!("Asking {reasoner} about {}", target.name),
            total: None,
        });

        let registry = binmap_agent::Registry::built_in();
        let mut gate = binmap_agent::Gate::new();
        let config = binmap_agent::AgentConfig::default();

        // Build the backend the chosen row describes. "none" is a legitimate
        // choice rather than an error, and it is the default.
        let backend: Box<dyn ModelBackend> = match self.backend_for(reasoner) {
            Ok(backend) => backend,
            Err(error) => {
                events.emit(EngineEvent::Failed { run, error: error.to_string() });
                return;
            }
        };

        let tier = self.config.read().expect("config poisoned").trust_tier;
        let mut session = binmap_agent::Session {
            backend: backend.as_ref(),
            registry: &registry,
            gate: &mut gate,
            store: self.runner.store(),
            tools: measured,
            config,
            tier,
            // As it happens, on the same stream as everything else.
            on_event: Some(&|event| {
                let event = Box::new(event.clone());
                events.emit(EngineEvent::Transcript { run: run.clone(), event });
            }),
            cancellation: cancellation.clone(),
        };
        let outcome = session.run(question);

        // Findings are persisted before the terminal event, as everywhere else:
        // a harness that exits on the terminal event would otherwise lose them.
        if !outcome.findings.is_empty() {
            for finding in &outcome.findings {
                events.emit(EngineEvent::Finding {
                    run: run.clone(),
                    finding: Box::new(finding.clone()),
                });
            }
            self.keep_findings(&target.id, outcome.findings.clone());
        }

        // A session that failed is a failed run, and must not leave on
        // `Finished`. The same hole in the headless harness made a refused
        // sweep exit 0, which in CI is indistinguishable from success.
        //
        // Budget exhaustion is *not* a failure: the session did its job and
        // said what it believed, which §8 is explicit is a useful answer.
        match &outcome.stop_reason {
            binmap_core::transcript::StopReason::Failed { error } => {
                events.emit(EngineEvent::Failed { run, error: error.clone() })
            }
            binmap_core::transcript::StopReason::Cancelled => {
                events.emit(EngineEvent::Cancelled { run, completed: 0 })
            }
            _ => events.emit(EngineEvent::Finished { run, summary: outcome.summary() }),
        }
    }

    /// The backend a reasoner id names.
    fn backend_for(&self, reasoner: &str) -> Result<Box<dyn binmap_agent::backend::ModelBackend>> {
        if reasoner == "none" || reasoner.is_empty() {
            return Ok(Box::new(binmap_agent::NullBackend::new()));
        }
        let (provider_id, model) = reasoner.split_once('/').ok_or_else(|| {
            Error::Other(format!(
                "`{reasoner}` is not a reasoner id; they look like `local/qwen3-coder`"
            ))
        })?;
        let spec = binmap_agent::provider::provider(provider_id)
            .ok_or_else(|| Error::Other(format!("there is no provider `{provider_id}`")))?;
        if spec.cloud && !self.allow_cloud_models() {
            return Err(Error::Other(format!(
                "{} is a cloud provider and this project does not allow cloud models",
                spec.display
            )));
        }
        binmap_agent::backend::backend_for(
            spec,
            model,
            std::sync::Arc::new(binmap_agent::UreqTransport::new()),
            self.keys(),
        )
    }

    fn keys(&self) -> Arc<dyn KeyStore> {
        Arc::clone(&self.keys.read().expect("keys poisoned"))
    }

    /// The manifest we may write to, and the profile in it that is swept.
    fn manifest(&self) -> (std::path::PathBuf, String) {
        let config = self.config.read().expect("config poisoned");
        (config.root.join("Cargo.toml"), config.profile.clone())
    }

    fn target_by_id(&self, id: &str) -> Result<Target> {
        self.targets
            .read()
            .expect("targets poisoned")
            .iter()
            .find(|target| target.id == id)
            .cloned()
            .ok_or_else(|| Error::Other(format!("no target `{id}` in this project")))
    }

    /// A run identifier nothing else is using.
    ///
    /// The counter restarts at zero each process, so after a restored session
    /// adopted `run-0001` the next sweep minted `run-0001` too — and, finding
    /// state under that key, resumed the old run instead of starting a new
    /// one. Past the highest that is there, and not into a gap: the names are
    /// also how the sweeps are ordered.
    fn mint_run(&self) -> RunId {
        let runs = self.runs.lock().expect("runs poisoned");
        let highest = runs
            .keys()
            .filter_map(|run| run.0.strip_prefix("run-")?.parse::<u64>().ok())
            .max()
            .unwrap_or(0);
        self.next_run.fetch_max(highest, Ordering::SeqCst);
        RunId(format!("run-{:04}", self.next_run.fetch_add(1, Ordering::SeqCst) + 1))
    }

    fn run_sweep(
        &self,
        run: RunId,
        target: &Target,
        events: &dyn EventSink,
        cancellation: &Cancellation,
    ) {
        if target.capabilities.is_a_page() {
            return self.run_page_sweep(run, target, events, cancellation);
        }
        if target.family == TargetFamily::CSharp {
            return self.run_publish_sweep(run, target, events, cancellation);
        }
        let mut state =
            self.runs.lock().expect("runs poisoned").get(&run).cloned().unwrap_or_else(|| {
                let matrix = self.config.read().expect("config poisoned").matrix.clone();
                SweepState::new(run.clone(), target.id.clone(), BuildConfiguration::expand(&matrix))
            });

        // Before the first build: each of them would fail, and the same way.
        let asks = {
            let matrix = &self.config.read().expect("config poisoned").matrix;
            matrix.panic.contains(&PanicStrategy::ImmediateAbort)
        };
        if asks && let Some(error) = self.builder.cannot_rebuild_std() {
            return events.emit(EngineEvent::Failed { run, error });
        }

        let parallelism = self.config.read().expect("config poisoned").parallelism;
        let keep_build_directories =
            self.config.read().expect("config poisoned").keep_build_directories;

        let (gates, unsafety) = self.gates_here();
        let touches_unsafe = unsafety.present;
        let sweep = Sweep {
            builder: &self.builder,
            runner: &self.runner,
            benchmark: self.benchmark.as_deref(),
            options: SweepOptions::new(gates)
                .with_parallelism(parallelism)
                .keeping_build_directories(keep_build_directories)
                .touching_unsafe(touches_unsafe),
        };

        // Findings are kept as they stream, so a view opened mid-run has
        // something to show without waiting for the end.
        let collector = FindingCollector::holding(events);
        let outcome = sweep.run(target, &mut state, &collector, cancellation);
        let ended = collector.held.into_inner().expect("collector poisoned");

        let found = collector.findings.into_inner().expect("collector poisoned");
        self.keep_findings(&target.id, found);
        self.runs.lock().expect("runs poisoned").insert(run.clone(), state);

        // Persist before reporting, so a session that is interrupted a moment
        // later still has everything this run measured. A sweep the user
        // cannot resume after closing the window is a sweep they will simply
        // run again.
        // One terminal event per run. Emitting Failed for a save problem and
        // again for the sweep's own error broke that invariant, which the
        // interface relies on to stop showing progress exactly once.
        let saved = self.persist(target);
        match (outcome, saved) {
            (Err(error), _) => events.emit(EngineEvent::Failed { run, error: error.to_string() }),
            (Ok(()), Err(error)) => events.emit(EngineEvent::Failed {
                run,
                error: format!("the run finished but the session could not be saved: {error}"),
            }),
            (Ok(()), Ok(())) => {
                // The sweep says how it ended; it is passed on only now that
                // there is something behind it to read.
                events.emit(ended.unwrap_or(EngineEvent::Finished { run, summary: String::new() }));
            }
        }
    }

    /// The gates as this project and this machine have them, and what its
    /// sources say about `unsafe`.
    fn gates_here(&self) -> (GatePlan, crate::unsafety::Unsafety) {
        // Give the harness a sanitizer if the machine has one. Without this,
        // MiriClean reported "no sanitizer is available" on machines that had
        // just been probed and found one.
        let mut gates = self.gates.clone();
        let declared = self.config.read().expect("config poisoned").test_command.clone();
        if let Some(test) = &declared {
            gates = gates.testing_with(binmap_core::evidence::ToolInvocation::new(
                test.program.clone(),
                test.arguments.clone(),
            ));
        }
        if gates.miri.is_none() && self.runner.is_available("cargo-miri") {
            gates = gates.sanitizing_with(binmap_core::evidence::ToolInvocation::new(
                "cargo",
                ["miri", "test", "--quiet"],
            ));
        }

        // And tell it whether there is any unsafe to check. Nothing set this,
        // so MiriClean reported "the change does not touch unsafe" for every
        // project including ones full of it — and the FFI caveat, the sentence
        // §6 says the interface must show, could never appear.
        let root = self.config.read().expect("config poisoned").root.clone();
        let unsafety = crate::unsafety::Unsafety::scan(&root);
        gates = gates.with_substantial_ffi(unsafety.foreign_calls);

        // A cross-compiled project's tests are built for a machine that is not
        // this one, so `cargo test` compiles them and then cannot run them.
        // Reporting that as a failing suite condemned every configuration of a
        // perfectly healthy crate — corpus/wasm swept ninety-six and passed
        // none of them.
        if declared.is_none()
            && let Some(target) = crate::project::default_target(&root)
            && !self.builder.host().is_some_and(|host| host == target)
        {
            gates = gates.without_tests(format!(
                "this project builds for {target}, so its tests cannot run on this machine. \
                 Declare a test command in binmap.toml if you have a runner for it."
            ));
        }
        (gates, unsafety)
    }

    /// What the environment probe learned about the working tree.
    ///
    /// The git probe already establishes both; the artifact was hardcoding
    /// `dirty: false` and discarding it.
    fn provenance_of_the_tree(&self) -> (Option<String>, bool) {
        match crate::environment::commit(&self.runner) {
            Some((commit, dirty)) => (Some(commit), dirty),
            None => (None, false),
        }
    }

    fn metadata_for(&self, target: &Target) -> TargetMetadata {
        let (commit, dirty) = self.provenance_of_the_tree();
        TargetMetadata::of(target)
            .at_commit(commit, dirty)
            .at_root(self.config.read().expect("config poisoned").root.clone())
    }

    /// Every gate report this session produced for one target.
    fn gate_reports(&self, target: &str) -> Vec<binmap_core::gate::VerificationReport> {
        self.runs_of(target)
            .iter()
            .flat_map(|state| state.measured.iter().map(|m| m.report.clone()))
            .collect()
    }

    /// Attribute the artifact's bytes, keeping whatever it finds.
    fn run_attribution(
        &self,
        run: RunId,
        target: &Target,
        events: &dyn EventSink,
        cancellation: &Cancellation,
    ) {
        if target.capabilities.is_a_page() {
            return self.run_page_size(run, target, events, cancellation);
        }
        if target.family == TargetFamily::CSharp {
            return self.run_published_size(run, target, events, cancellation);
        }
        let analysis = crate::attribute::SizeAnalysis {
            builder: &self.builder,
            runner: &self.runner,
            own_crates: self.own_crates(),
        };

        let collector = FindingCollector::new(events);
        match analysis.run(run.clone(), target, &collector, cancellation) {
            Ok(attribution) => {
                let found = collector.findings.into_inner().expect("collector poisoned");
                self.drop_findings(&target.id, &["driver-", "mono-"]);
                self.keep_findings(&target.id, found);
                let summary = analysis.summary(&attribution);
                self.sizes
                    .lock()
                    .expect("sizes poisoned")
                    .entry(target.id.clone())
                    .or_default()
                    .record(attribution);

                // Persist before reporting, so a harness that exits on the
                // terminal event does not exit during the write.
                match self.persist(target) {
                    Ok(()) => events.emit(EngineEvent::Finished { run, summary }),
                    Err(error) => events.emit(EngineEvent::Failed {
                        run,
                        error: format!("the attribution finished but could not be saved: {error}"),
                    }),
                }
            }
            Err(Error::Cancelled) => {
                events.emit(EngineEvent::Cancelled { run, completed: 0 });
            }
            Err(error) => {
                events.emit(EngineEvent::Failed { run, error: error.to_string() });
            }
        }
    }

    /// The crates the user wrote.
    ///
    /// Read from the workspace members, because there is no marker in a symbol
    /// name for "mine" and guessing from the crate name would be wrong for
    /// anyone whose crate is called `serde`.
    fn own_crates(&self) -> Vec<String> {
        self.targets
            .read()
            .expect("targets poisoned")
            .iter()
            // The package and the target: `wf`'s code is in a crate called `wf`,
            // whatever the package around it is called.
            .flat_map(|target| [&target.package, &target.name])
            .map(|name| name.replace('-', "_"))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    fn profile_history(&self, target: &str) -> Option<profile::History> {
        self.profiles.lock().expect("profiles poisoned").get(target).cloned()
    }

    /// Put a run's findings in place of the ones the same analysis left last
    /// time.
    ///
    /// Not appended. A function that is no longer hot would otherwise keep its
    /// finding for the rest of the session, beside the ones that contradict it.
    fn replace_findings(
        &self,
        analysis: &str,
        target: &Target,
        found: Vec<Finding>,
        run: &RunId,
        events: &dyn EventSink,
    ) {
        self.drop_findings(&target.id, &[&format!("{analysis}-{}-", target.id)]);
        for finding in &found {
            events.emit(EngineEvent::Finding {
                run: run.clone(),
                finding: Box::new(finding.clone()),
            });
        }
        self.keep_findings(&target.id, found);
    }

    /// Add what was found about a target. One found before under the same name
    /// is the older answer to the same question.
    fn keep_findings(&self, target: &str, found: Vec<Finding>) {
        let mut findings = self.findings.lock().expect("findings poisoned");
        let kept = findings.entry(target.to_string()).or_default();
        for finding in found {
            match kept.iter_mut().find(|old| old.id() == finding.id()) {
                Some(old) => *old = finding,
                None => kept.push(finding),
            }
        }
    }

    /// Forget what an analysis found that is about to be found again.
    fn drop_findings(&self, target: &str, prefixes: &[&str]) {
        let mut findings = self.findings.lock().expect("findings poisoned");
        if let Some(kept) = findings.get_mut(target) {
            kept.retain(|finding| !prefixes.iter().any(|prefix| finding.id().starts_with(prefix)));
        }
    }

    fn findings_about(&self, target: &str) -> Vec<Finding> {
        self.findings.lock().expect("findings poisoned").get(target).cloned().unwrap_or_default()
    }

    /// The sweeps of one target. A session is one target's, and another's
    /// written into it would come back over whatever that one had since.
    fn runs_of(&self, target: &str) -> Vec<SweepState> {
        let runs = self.runs.lock().expect("runs poisoned");
        runs.values().filter(|state| state.target == target).cloned().collect()
    }

    /// Run one analysis on a thread of its own.
    ///
    /// A profile's sampler is tied to its thread: only the thread that started
    /// the traced process may trace it.
    fn detach(
        self: &Arc<Self>,
        run: RunId,
        events: Arc<dyn EventSink>,
        cancellation: &Cancellation,
        work: impl FnOnce(&Inner, RunId, &dyn EventSink, &Cancellation) + Send + 'static,
    ) -> Result<(RunId, Cancellation)> {
        let inner = Arc::clone(self);
        let detached = run.clone();
        let cancel = cancellation.clone();
        std::thread::Builder::new()
            .name(format!("binmap-{run}"))
            .spawn(move || {
                let run = detached.clone();
                let work = || work(&inner, detached, events.as_ref(), &cancel);
                // Whoever is waiting for the end would wait for ever, and a
                // window that thinks something is running refuses everything.
                if let Err(panic) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)) {
                    let said = panic
                        .downcast_ref::<String>()
                        .cloned()
                        .or_else(|| panic.downcast_ref::<&str>().map(|said| said.to_string()))
                        .unwrap_or_else(|| "no reason was given".into());
                    let error = format!("Binmap itself failed, which is a bug in it: {said}");
                    events.emit(EngineEvent::Failed { run, error });
                }
            })
            .map_err(|source| Error::Other(format!("could not start the run: {source}")))?;
        Ok((run, cancellation.clone()))
    }

    /// Analyse a crash, keep it, and say how it went.
    ///
    /// The target is built first, which can take minutes, so this is never
    /// done on the thread that asked.
    fn run_crash(
        &self,
        run: RunId,
        target: &Target,
        core: &std::path::Path,
        events: &dyn EventSink,
        cancellation: &Cancellation,
    ) {
        events.emit(EngineEvent::Started {
            run: run.clone(),
            description: format!("Reading the crash in {}", target.name),
            total: None,
        });
        let kept = self.analyse_crash(target, core).and_then(|report| {
            cancellation.check()?;
            let summary = format!("{} · {}", report.title, report.describe());
            self.crashes.lock().expect("crashes poisoned").insert(target.id.clone(), report);
            // Whatever was followed back belonged to the crash before this.
            self.replays.lock().expect("replays poisoned").remove(&target.id);
            self.watched.lock().expect("watched poisoned").remove(&target.id);
            self.persist(target)?;
            Ok(summary)
        });
        events.emit(match kept {
            Ok(summary) => EngineEvent::Finished { run, summary },
            Err(Error::Cancelled) => EngineEvent::Cancelled { run, completed: 0 },
            Err(error) => EngineEvent::Failed { run, error: error.to_string() },
        });
    }

    /// Add one target's size and crash to what is being written.
    fn with_readings(&self, artifact: SessionArtifact, target: &str) -> Result<SessionArtifact> {
        let sizes =
            self.sizes.lock().expect("sizes poisoned").get(target).cloned().unwrap_or_default();
        let mut artifact = artifact.with_attribution(sizes.current);
        if let Some(baseline) = &sizes.baseline {
            artifact = artifact.with_run(kept::SIZE_BASELINE, kept::SIZE_BASELINE, baseline)?;
        }
        if let Some(crash) = self.crashes.lock().expect("crashes poisoned").get(target) {
            artifact = artifact.with_run(kept::CRASH, kept::CRASH, crash)?;
        }
        if let Some(load) = self.loads.lock().expect("loads poisoned").get(target) {
            artifact = artifact.with_run(kept::LOAD, kept::LOAD, load)?;
        }
        if let Some(page) = self.pages.lock().expect("pages poisoned").get(target) {
            artifact = artifact.with_run(kept::PAGE_SWEEP, kept::PAGE_SWEEP, page)?;
        }
        if let Some(sweep) = self.published.lock().expect("published poisoned").get(target) {
            artifact = artifact.with_run(kept::PUBLISH_SWEEP, kept::PUBLISH_SWEEP, sweep)?;
        }
        Ok(artifact)
    }

    /// Write everything this session knows to disk.
    fn persist(&self, target: &Target) -> Result<()> {
        let mut artifact = SessionArtifact::new(self.metadata_for(target))
            .with_findings(self.findings_about(&target.id))
            .with_evidence(self.runner.store().records())
            .with_gates(self.gate_reports(&target.id));
        artifact = self.with_readings(artifact, &target.id)?;
        if let Some(written) = self.written.lock().expect("written poisoned").as_ref() {
            artifact = artifact.with_run(kept::WRITTEN, kept::WRITTEN, written)?;
        }

        // Run state travels as opaque JSON: its shape is this crate's
        // business, and the interface must not learn it.
        for state in self.runs_of(&target.id) {
            artifact = artifact.with_run(state.run.to_string(), "sweep", &state)?;
        }
        if let Some(history) = self.profile_history(&target.id) {
            artifact = artifact.with_run(profile::RECORD, profile::RECORD, &history)?;
        }

        self.sessions.save(&artifact)?;
        Ok(())
    }
}

/// Turn a sweep's state into what the Profile Lab reads.
///
/// The frontier is derived here rather than stored, so it cannot drift from
/// the measurements it is derived from — and it is derived against the
/// machine's measured noise floor, so a difference the machine invented does
/// not decide which configuration is shown.
fn summarise(state: &SweepState) -> SweepSummary {
    let frontier: std::collections::BTreeSet<usize> = state.frontier().into_iter().collect();

    let measured = state
        .measured
        .iter()
        .enumerate()
        .map(|(index, m)| Measurement {
            id: m.name.clone(),
            flags: m.configuration.describe(),
            settings: m
                .configuration
                .settings()
                .into_iter()
                .map(|(axis, value)| (axis.to_string(), value))
                .collect(),
            size_bytes: m.size_bytes,
            size_delta: match (state.baseline_bytes, m.size_bytes) {
                (Some(baseline), Some(bytes)) => Some(bytes as i64 - baseline as i64),
                _ => None,
            },
            runtime_nanos: m.runtime_nanos,
            build_time_nanos: m.build_time_nanos,
            gates: m.report.clone(),
            on_frontier: frontier.contains(&index),
            built: m.built,
            gives_up: Vec::new(),
            by_hand: None,
        })
        .collect();

    SweepSummary {
        run: state.run.clone(),
        target: state.target.clone(),
        baseline_bytes: state.baseline_bytes,
        noise_floor: state.noise_floor.as_ref().map(|floor| floor.relative),
        noise_floor_samples: state
            .noise_floor
            .as_ref()
            .map(|floor| floor.samples.len())
            .unwrap_or(0),
        measured,
        complete: state.complete,
        product: binmap_core::facade::Product::Program,
    }
}

/// Passes events through while keeping the findings, so the engine can answer
/// [`Engine::findings`] for a view that opened after the run began.
struct FindingCollector<'a> {
    inner: &'a dyn EventSink,
    findings: Mutex<Vec<Finding>>,
    /// Keep the last event back rather than pass it on: whoever hears a run
    /// has ended reads its result at once, so the result has to be there.
    holds: bool,
    held: Mutex<Option<EngineEvent>>,
}

impl<'a> FindingCollector<'a> {
    fn new(inner: &'a dyn EventSink) -> Self {
        Self { inner, findings: Mutex::default(), holds: false, held: Mutex::default() }
    }

    fn holding(inner: &'a dyn EventSink) -> Self {
        Self { holds: true, ..Self::new(inner) }
    }
}

impl EventSink for FindingCollector<'_> {
    fn emit(&self, event: EngineEvent) {
        if let EngineEvent::Finding { finding, .. } = &event {
            self.findings.lock().expect("collector poisoned").push((**finding).clone());
        }
        if self.holds && event.is_terminal() {
            *self.held.lock().expect("collector poisoned") = Some(event);
            return;
        }
        self.inner.emit(event);
    }
}

impl Engine for BinmapEngine {
    fn targets(&self) -> Result<Vec<Target>> {
        Ok(self.inner.targets.read().expect("targets poisoned").clone())
    }

    fn probe_environment(&self) -> Vec<Probe> {
        crate::environment::probe_all(&self.inner.runner)
    }

    fn start(&self, request: Request, events: Arc<dyn EventSink>) -> Result<(RunId, Cancellation)> {
        self.inner.require_project()?;
        let cancellation = Cancellation::new();

        // Every run ends by writing the whole session. One that started
        // without reading it first would write over everything measured
        // before: measuring the size from a script erased the timings.
        if let Request::Sweep { target }
        | Request::AttributeSize { target }
        | Request::NoiseFloor { target }
        | Request::AnalyseCrash { target, .. }
        | Request::Profile { target }
        | Request::Load { target }
        | Request::Replay { target }
        | Request::Watch { target, .. } = &request
        {
            // One that cannot be read has been set aside, so nothing is lost
            // by measuring; whoever opened the target was told.
            if let Err(error) = self.restore(target) {
                tracing::warn!("{error}");
            }
        }

        let (run, target) = match request {
            Request::Sweep { target } => {
                let target = self.inner.target_by_id(&target)?;
                target.capabilities.require(binmap_core::Capability::ConfigurationSweep)?;
                (self.inner.mint_run(), target)
            }
            Request::ResumeSweep { run } => {
                let about = self.inner.runs.lock().expect("runs poisoned").get(&run).cloned();
                if let Some(Err(error)) = about.map(|state| self.restore(&state.target)) {
                    tracing::warn!("{error}");
                }
                let state = self
                    .inner
                    .runs
                    .lock()
                    .expect("runs poisoned")
                    .get(&run)
                    .cloned()
                    .ok_or_else(|| Error::Other(format!("no sweep `{run}` to resume")))?;
                let target = self.inner.target_by_id(&state.target)?;
                (run, target)
            }
            Request::NoiseFloor { target } => {
                // The noise floor is measured as the baseline of any sweep, so
                // asking for it alone is a sweep with an empty matrix.
                let target = self.inner.target_by_id(&target)?;
                if target.capabilities.is_read_as_built() {
                    return Err(Error::Other(
                        "only Rust programs are timed by their build settings, so there is no \
                         noise to measure for this"
                            .into(),
                    ));
                }
                let run = self.inner.mint_run();
                self.inner.runs.lock().expect("runs poisoned").insert(
                    run.clone(),
                    SweepState::new(run.clone(), target.id.clone(), Vec::new()),
                );
                (run, target)
            }
            // Attribution is a single build and a read, so it detaches like a
            // sweep does — a large binary's symbol table takes long enough
            // that blocking the interface on it would be felt.
            Request::AttributeSize { target } => {
                let target = self.inner.target_by_id(&target)?;
                target.capabilities.require(binmap_core::Capability::SizeAttribution)?;

                let run = RunId(format!("size-{}", target.id.replace("::", "-")));
                return self.inner.detach(
                    run,
                    events,
                    &cancellation,
                    move |inner, run, events, cancellation| {
                        inner.run_attribution(run, &target, events, cancellation);
                    },
                );
            }
            // Applying is not a sweep: it is one write, it finishes in
            // milliseconds, and the user is waiting for the answer. It runs
            // here rather than being detached onto a thread.
            Request::Apply { proposal } => {
                let outcome = self.apply(&proposal);
                let run = RunId(format!("apply-{proposal}"));
                match outcome {
                    Ok(summary) => events.emit(EngineEvent::Finished { run: run.clone(), summary }),
                    Err(error) => events
                        .emit(EngineEvent::Failed { run: run.clone(), error: error.to_string() }),
                }
                return Ok((run, cancellation));
            }
            Request::Undo => {
                let run = RunId("undo".into());
                events.emit(match self.undo() {
                    Ok(summary) => EngineEvent::Finished { run: run.clone(), summary },
                    Err(error) => {
                        EngineEvent::Failed { run: run.clone(), error: error.to_string() }
                    }
                });
                return Ok((run, cancellation));
            }
            Request::Verify { proposal } => {
                return Err(Error::Other(format!(
                    "`{proposal}` cannot be verified on its own yet: a configuration is \
                     verified by the sweep that measured it, and its gate rows are already \
                     beside it"
                )));
            }
            // A reasoning session detaches like a sweep: a model call takes
            // seconds at best, and blocking the interface on one would be felt.
            //
            // This is the wiring `§2.4` describes in the direction it insists
            // on: orchestration reaches the model layer, and the model layer
            // never reaches back. The interface asked a question; what answers
            // it is decided here.
            Request::AnalyseCrash { target, core } => {
                let target = self.inner.target_by_id(&target)?;
                let run = RunId(format!("crash-{}", target.id.replace("::", "-")));
                return self.inner.detach(
                    run,
                    events,
                    &cancellation,
                    move |inner, run, events, cancellation| {
                        inner.run_crash(run, &target, &core, events, cancellation);
                    },
                );
            }
            Request::Profile { target } => {
                let target = self.inner.target_by_id(&target)?;
                target.capabilities.require(binmap_core::Capability::PerformanceAttribution)?;
                let run = RunId(format!("profile-{}", target.id.replace("::", "-")));
                return self.inner.detach(
                    run,
                    events,
                    &cancellation,
                    move |inner, run, events, cancellation| {
                        inner.run_profile(run, &target, events, cancellation);
                    },
                );
            }
            Request::Load { target } => {
                let target = self.inner.target_by_id(&target)?;
                target.capabilities.require(binmap_core::Capability::LoadTime)?;
                let run = RunId(format!("load-{}", target.id.replace("::", "-")));
                return self.inner.detach(
                    run,
                    events,
                    &cancellation,
                    move |inner, run, events, cancellation| {
                        inner.run_load(run, &target, events, cancellation);
                    },
                );
            }
            Request::Replay { target } => {
                let target = self.inner.target_by_id(&target)?;
                target.capabilities.require(binmap_core::Capability::ReplayDebugging)?;
                let run = RunId(format!("replay-{}", target.id.replace("::", "-")));
                return self.inner.detach(
                    run,
                    events,
                    &cancellation,
                    move |inner, run, events, cancellation| {
                        inner.run_replay(run, &target, events, cancellation);
                    },
                );
            }
            Request::Watch { target, variable } => {
                let target = self.inner.target_by_id(&target)?;
                target.capabilities.require(binmap_core::Capability::ReplayDebugging)?;
                let run = RunId(format!("watch-{}", target.id.replace("::", "-")));
                return self.inner.detach(
                    run,
                    events,
                    &cancellation,
                    move |inner, run, events, cancellation| {
                        inner.run_watch(run, &target, &variable, events, cancellation);
                    },
                );
            }
            Request::TryPatch { target, patch } => {
                let target = self.inner.target_by_id(&target)?;
                target.capabilities.require(binmap_core::Capability::SourceChange)?;
                let run = RunId(format!("patch-{}", target.id.replace("::", "-")));
                return self.inner.detach(
                    run,
                    events,
                    &cancellation,
                    move |inner, run, events, cancellation| {
                        inner.run_patch(run, &target, &patch, events, cancellation);
                    },
                );
            }
            Request::Reason { target, question, reasoner } => {
                let target = self.inner.target_by_id(&target)?;
                let measured = Measured::of(self, &target);
                let run = RunId(format!("reason-{}", target.id.replace("::", "-")));
                return self.inner.detach(
                    run,
                    events,
                    &cancellation,
                    move |inner, run, events, cancellation| {
                        let asked = Asked { question, reasoner, measured };
                        inner.run_reasoning(run, &target, &asked, events, cancellation);
                    },
                );
            }
        };

        // Detached, so `start` returns as soon as the run is registered. The
        // shared inner outlives this call by construction.
        self.inner.detach(run, events, &cancellation, move |inner, run, events, cancellation| {
            inner.run_sweep(run, &target, events, cancellation);
        })
    }

    fn findings(&self) -> Vec<Finding> {
        let findings = self.inner.findings.lock().expect("findings poisoned");
        findings.values().flatten().cloned().collect()
    }

    fn evidence(&self, finding: &str) -> Vec<Evidence> {
        let findings = self.inner.findings.lock().expect("findings poisoned");
        let Some(finding) = findings.values().flatten().find(|f| f.id() == finding) else {
            return Vec::new();
        };
        finding.evidence().iter().filter_map(|id| self.inner.runner.store().get(id)).collect()
    }

    fn log(&self) -> Vec<Evidence> {
        self.inner.runner.store().records()
    }

    fn shared(&self) -> Option<String> {
        self.inner.shared.clone()
    }

    fn export_session(&self, target: &str) -> Result<(std::path::PathBuf, String)> {
        self.inner.require_project()?;
        let target = self.target_by_id(target)?;

        let directory = self.inner.config.read().expect("config poisoned").target_directory.clone();
        let path = directory.join("sessions").join(format!(
            "{}.export.binmap.json",
            target.id.replace(|c: char| !c.is_ascii_alphanumeric() && c != '-', "_")
        ));

        let described = self.export(&target, &path)?;
        Ok((path, described))
    }

    fn benchmark_command(&self) -> Option<String> {
        self.inner.config.read().expect("config poisoned").benchmark.as_ref().map(|command| {
            std::iter::once(command.program.clone())
                .chain(command.arguments.iter().cloned())
                .collect::<Vec<_>>()
                .join(" ")
        })
    }

    fn restore_session(&self, target: &str) -> Result<usize> {
        self.restore(target)
    }

    fn own_crates(&self) -> Vec<String> {
        let mut own = self.inner.own_crates();
        if self.inner.shared.is_some() {
            own.extend(self.inner.crates_called_yours());
        }
        own
    }

    fn applied_configuration(&self, target: &str) -> Option<String> {
        self.inner.require_project().ok()?;
        let (manifest, profile) = self.inner.manifest();
        let text = std::fs::read_to_string(manifest).ok()?;
        self.inner
            .runs
            .lock()
            .expect("runs poisoned")
            .values()
            .filter(|state| state.target == target)
            .flat_map(|state| state.measured.iter())
            .filter(|m| m.built && !m.configuration.settings().is_empty())
            // Writing it would change nothing, so it is already there.
            .filter(|m| {
                manifest::with_profile(&text, &profile, &m.configuration).is_ok_and(|t| t == text)
            })
            // `opt-level = 3` is also "there" in a manifest that sets five
            // other things. The one that accounts for the most is the one.
            .max_by_key(|m| m.configuration.settings().len())
            .map(|m| m.name.clone())
    }

    fn undoable(&self) -> Option<String> {
        let written = self.inner.written.lock().expect("written poisoned").clone()?;
        written.is_untouched().then_some(written.configuration)
    }

    fn attribution(&self, target: &str) -> Option<binmap_core::attribution::Attribution> {
        self.inner.sizes.lock().expect("sizes poisoned").get(target)?.current.clone()
    }

    fn earlier_attribution(&self, target: &str) -> Option<binmap_core::attribution::Attribution> {
        self.inner.sizes.lock().expect("sizes poisoned").get(target)?.baseline.clone()
    }

    fn sweeps(&self) -> Vec<SweepSummary> {
        let runs = self.inner.runs.lock().expect("runs poisoned");
        let pages = self.inner.pages.lock().expect("pages poisoned");
        let pages = pages.iter().map(|(target, page)| page.summarise(target));
        let runs = runs.values().map(|state| {
            let mut sweep = summarise(state);
            if let Ok(target) = self.inner.target_by_id(&state.target) {
                for (shown, measured) in sweep.measured.iter_mut().zip(&state.measured) {
                    shown.by_hand =
                        self.inner.builder.command_by_hand(&target, &measured.configuration);
                }
            }
            sweep
        });
        let published = self.inner.published.lock().expect("published poisoned");
        runs.chain(pages).chain(published.values().cloned()).collect()
    }

    fn trust_tier(&self) -> TrustTier {
        self.inner.config.read().expect("config poisoned").trust_tier
    }

    fn set_trust_tier(&self, tier: TrustTier) {
        self.inner.config.write().expect("config poisoned").trust_tier = tier;
    }

    /// Every reasoner the table offers, as the picker reads them.
    ///
    /// `allow_cloud` comes from the project's own configuration, because `§6.3`
    /// lets a project forbid sending its code off the machine and that
    /// decision belongs to the project rather than to the picker.
    fn cores(&self) -> Vec<std::path::PathBuf> {
        let root = self.inner.config.read().expect("config poisoned").root.clone();
        // The three places a core actually is: beside the project, in a
        // `cores/` directory someone made, or under the target directory
        // where a test harness dropped it. Not a recursive walk — a project
        // with a large `target/` would take seconds to search and find
        // nothing.
        let mut found = Vec::new();
        for directory in [root.clone(), root.join("cores"), root.join("target")] {
            let Ok(entries) = std::fs::read_dir(&directory) else { continue };
            found.extend(
                entries
                    .filter_map(|entry| entry.ok())
                    .map(|entry| entry.path())
                    .filter(|path| path.is_file())
                    .filter(|path| {
                        let name = path.file_name().unwrap_or_default().to_string_lossy();
                        // `core`, `core.1234`, and anything ending `.core`,
                        // which covers what the kernel writes and what gdb's
                        // `generate-core-file` produces. .NET calls its own
                        // `coredump.1234`.
                        name.starts_with("coredump.")
                            || name == "core"
                            || name.starts_with("core.")
                            || name.ends_with(".core")
                    }),
            );
        }
        found.sort();
        found.dedup();
        found
    }

    fn crash(&self, target: &str) -> Option<binmap_core::crash::CrashReport> {
        self.inner.crashes.lock().expect("crashes poisoned").get(target).cloned()
    }

    fn load(&self, target: &str) -> Option<binmap_core::load::LoadReport> {
        self.inner.loads.lock().expect("loads poisoned").get(target).cloned()
    }

    fn tried_patch(&self, target: &str) -> Option<TriedPatch> {
        self.inner.patches.lock().expect("patches poisoned").get(target).cloned()
    }

    fn replay_arguments(&self, target: &str) -> Vec<String> {
        let targets = self.inner.targets.read().expect("targets poisoned");
        let target = targets.iter().find(|candidate| candidate.id == target);
        target.map(|target| self.inner.replay_arguments(target)).unwrap_or_default()
    }

    fn replay(&self, target: &str) -> Option<binmap_core::replay::ReplayReport> {
        self.inner.replays.lock().expect("replays poisoned").get(target).cloned()
    }

    fn watched(&self, target: &str) -> Option<binmap_core::replay::ReplayReport> {
        self.inner.watched.lock().expect("watched poisoned").get(target).cloned()
    }

    fn source(&self, file: &str, line: u32) -> binmap_core::profile::Listing {
        if self.inner.shared.is_some() {
            // A file of that name here is not the one that was measured.
            return binmap_core::profile::Listing {
                function: String::new(),
                file: file.to_string(),
                lines: Vec::new(),
                unavailable: Some("The source is not in the file you were sent".into()),
            };
        }
        let root = self.inner.config.read().expect("config poisoned").root.clone();
        binmap_perf::report::around(file, line, &root)
    }

    fn profile(&self, target: &str) -> Option<binmap_core::profile::ProfileReport> {
        self.inner.profile_history(target)?.current
    }

    fn rebase(&self, target: &str) -> bool {
        if self.inner.shared.is_some() {
            return false;
        }
        let profile = self
            .inner
            .profiles
            .lock()
            .expect("profiles poisoned")
            .get_mut(target)
            .is_some_and(profile::History::rebase);
        let size = self
            .inner
            .sizes
            .lock()
            .expect("sizes poisoned")
            .get_mut(target)
            .is_some_and(Sizes::rebase);
        let rebased = profile || size;
        // Kept, so the choice survives the window closing.
        if rebased
            && let Ok(target) = self.inner.target_by_id(target)
            && let Err(error) = self.inner.persist(&target)
        {
            tracing::warn!("the new baseline could not be saved: {error}");
        }
        rebased
    }

    fn reasoners(&self) -> Vec<binmap_core::reasoner::Reasoner> {
        let allowed = self.inner.allow_cloud_models();
        binmap_agent::provider::reasoners_with(allowed, self.inner.keys().as_ref())
    }

    fn keys(&self) -> binmap_core::reasoner::ProviderKeys {
        binmap_agent::keys::about(self.inner.keys().as_ref())
    }

    fn keep_key(&self, provider: &str, key: binmap_core::reasoner::Secret) -> Result<()> {
        let key = binmap_agent::keys::checked(&key)?;
        self.inner.keys().keep(needing_a_key(provider)?, &key)
    }

    fn forget_key(&self, provider: &str) -> Result<()> {
        self.inner.keys().forget(needing_a_key(provider)?.id)
    }

    fn try_key(&self, provider: &str) -> Result<String> {
        let spec = needing_a_key(provider)?;
        // It sends the key and none of the project, but where the project has
        // said nothing may be sent, nothing is.
        if !self.inner.allow_cloud_models() {
            return Err(Error::Other("this project does not allow cloud models".into()));
        }
        let transport =
            binmap_agent::UreqTransport::new().with_timeout(std::time::Duration::from_secs(20));
        let keys = self.inner.keys();
        let count = binmap_agent::keys::try_out(spec, spec.default_base_url, keys, &transport)?;
        Ok(format!("{} accepted it, and offers {count} models", spec.display))
    }

    fn proposals(&self) -> Vec<Proposal> {
        let offered = self.inner.proposals.lock().expect("proposals poisoned");
        offered.iter().map(|offered| offered.proposal.clone()).collect()
    }

    fn propose_configuration(
        &self,
        target: &str,
        configuration: &BuildConfiguration,
    ) -> Result<Proposal> {
        self.inner.require_project()?;
        if self.inner.target_by_id(target).is_ok_and(|t| t.capabilities.is_a_page()) {
            return Err(Error::Other(
                "Binmap does not write to package.json. Change your build script yourself".into(),
            ));
        }
        if self.inner.target_by_id(target).is_ok_and(|t| t.family == TargetFamily::CSharp) {
            return Err(Error::Other(
                "Binmap does not write to a .csproj. Put the settings there yourself, or publish \
                 with the command"
                    .into(),
            ));
        }
        let (manifest, profile) = self.inner.manifest();
        let before =
            std::fs::read_to_string(&manifest).map_err(|source| Error::io(&manifest, source))?;
        let after = manifest::with_profile(&before, &profile, configuration)?;

        let proposal = Proposal {
            id: format!("apply-{}", configuration.name()),
            finding: format!("frontier-{}", configuration.name()),
            summary: format!("Write {} into [profile.{profile}]", configuration.describe()),
            diff: manifest::unified_diff(&manifest, &before, &after),
            writes: vec![manifest],
        };
        self.inner.proposals.lock().expect("proposals poisoned").push(Offered {
            proposal: proposal.clone(),
            target: target.to_string(),
            configuration: configuration.clone(),
            before,
            after,
        });
        Ok(proposal)
    }
}

#[cfg(test)]
mod tests;
