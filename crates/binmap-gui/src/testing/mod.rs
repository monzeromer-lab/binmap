//! A scripted engine, for driving the interface without building anything.
//!
//! It answers with whatever a test put in it, so a state that would take a
//! ninety-six build sweep to reach is one line.

use binmap_core::attribution::{Attribution, Owner, Region, Remark};
use binmap_core::config::TrustTier;
use binmap_core::configuration::BuildConfiguration;
use binmap_core::crash::{CrashReport, Grounding};
use binmap_core::event::{Cancellation, EngineEvent, EventSink, RunId};
use binmap_core::evidence::Evidence;
use binmap_core::facade::{
    Engine, Measurement, Probe, ProbeStatus, Product, Proposal, Request, SweepSummary, TriedPatch,
};
use binmap_core::finding::Finding;
use binmap_core::gate::{Gate, GateOutcome, GateResult, VerificationReport};
use binmap_core::load::{LoadReport, Network, Phase, PhaseTime, Spread};
use binmap_core::reasoner::{ProviderKey, ProviderKeys, Reasoner, Secret};
use binmap_core::replay::{Moment, MomentKind, Origin, ReplayReport, Watched};
use binmap_core::traits::{Target, TargetFamily};
use binmap_core::{Capabilities, Capability};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// What a test can change while the interface is holding the engine.
#[derive(Default)]
struct Held {
    attribution: Option<Attribution>,
    earlier: Option<Attribution>,
    crash: Option<CrashReport>,
    sweeps: Vec<SweepSummary>,
    /// What the next crash analysis will find.
    next_crash: Option<CrashReport>,
    /// What the next recording will find.
    next_load: Option<LoadReport>,
    load: Option<LoadReport>,
    next_replay: Option<ReplayReport>,
    /// What the next change will do.
    next_patch: Option<TriedPatch>,
    patch: Option<TriedPatch>,
    replay: Option<ReplayReport>,
    watched: Option<ReplayReport>,
    tier: TrustTier,
    applied: Option<String>,
    /// The only key it keeps.
    key: Option<Secret>,
}

#[derive(Default)]
pub struct ScriptedEngine {
    targets: Vec<Target>,
    probes: Vec<Probe>,
    cores: Vec<PathBuf>,
    /// Besides the choice of none, which is always offered.
    reasoners: Vec<Reasoner>,
    held: Mutex<Held>,
    /// Emitted by every `start`. Empty means the run starts and stays running.
    script: Mutex<Vec<EngineEvent>>,
    pub started: Mutex<Vec<Request>>,
    pub restored: Mutex<Vec<String>>,
    pub exported: Mutex<Vec<String>>,
    /// What it says about itself when it is a file.
    shared: Option<String>,
}

impl ScriptedEngine {
    pub fn new() -> Self {
        Self::default()
    }

    fn held(&self) -> std::sync::MutexGuard<'_, Held> {
        self.held.lock().expect("a test panicked while holding the engine")
    }

    pub fn with_target(mut self, id: &str, kind: &str, capabilities: &[Capability]) -> Self {
        self.targets.push(Target {
            id: id.to_string(),
            name: id.rsplit("::").next().unwrap_or(id).to_string(),
            family: TargetFamily::Rust,
            kind: kind.to_string(),
            package: id.split("::").next().unwrap_or(id).to_string(),
            manifest: "Cargo.toml".into(),
            capabilities: capabilities.iter().copied().collect::<Capabilities>(),
        });
        self
    }

    pub fn with_probe(mut self, name: &str, status: ProbeStatus) -> Self {
        self.probes.push(match status {
            ProbeStatus::Present => Probe::present("Rust", name, "present"),
            other => Probe::needs("Rust", name, other, "missing", "cargo install it"),
        });
        self
    }

    pub fn as_a_file(mut self) -> Self {
        self.shared = Some("Measured by somebody.".into());
        self
    }

    pub fn with_core(mut self, path: &str) -> Self {
        self.cores.push(path.into());
        self
    }

    pub fn with_reasoner(mut self, reasoner: Reasoner) -> Self {
        self.reasoners.push(reasoner);
        self
    }

    pub fn with_sizes(self, regions: &[(&str, Owner, u64)]) -> Self {
        self.held().attribution = Some(sizes(regions));
        self
    }

    /// Sizes that are of a folder of files, and what was noticed about them.
    pub fn with_folder(self, regions: &[(&str, Owner, u64)], files: u32, saw: Remark) -> Self {
        let remarks = vec![saw];
        self.held().attribution =
            Some(Attribution { files: Some(files), remarks, ..sizes(regions) });
        self
    }

    pub fn with_earlier_sizes(self, regions: &[(&str, Owner, u64)]) -> Self {
        self.held().earlier = Some(sizes(regions));
        self
    }

    /// A crash that an analysis will find, once asked for.
    pub fn finding_crash(self, crash: CrashReport) -> Self {
        self.held().next_crash = Some(crash);
        self
    }

    pub fn finding_load(self, load: LoadReport) -> Self {
        self.held().next_load = Some(load);
        self
    }

    pub fn finding_cause(self, replay: ReplayReport) -> Self {
        self.held().next_replay = Some(replay);
        self
    }

    /// What the next change to be tried will have done, whichever it is.
    pub fn finding_change(self, size: Option<u64>, tests: GateResult) -> Self {
        self.held().next_patch = Some(tried(size, tests));
        self
    }

    /// A sweep with `passing` builds that passed, each smaller than the one
    /// before it, and then `rejected` smaller ones that did not.
    pub fn with_sweep(self, target: &str, passing: usize, rejected: usize) -> Self {
        let measured = (0..passing + rejected).map(|index| {
            let passed = index < passing;
            let result = if passed { GateResult::Passed } else { GateResult::Failed };
            let size = 900_000 - index as u64 * 100_000;
            Measurement {
                id: format!("build-{index}"),
                flags: String::new(),
                settings: vec![("codegen-units".into(), (index + 1).to_string())],
                size_bytes: Some(size),
                size_delta: Some(size as i64 - 1_000_000),
                runtime_nanos: None,
                build_time_nanos: None,
                gates: VerificationReport {
                    candidate: format!("build-{index}"),
                    outcomes: vec![
                        GateOutcome::new(Gate::Builds, GateResult::Passed, "it builds"),
                        GateOutcome::new(Gate::TestsPass, result, "the tests"),
                    ],
                },
                on_frontier: passed && index + 1 == passing,
                built: true,
                gives_up: Vec::new(),
                by_hand: None,
            }
        });
        let sweep = SweepSummary {
            run: RunId("scripted".into()),
            target: target.to_string(),
            baseline_bytes: Some(1_000_000),
            noise_floor: None,
            noise_floor_samples: 0,
            measured: measured.collect(),
            complete: true,
            product: Default::default(),
        };
        self.held().sweeps.push(sweep);
        self
    }

    /// The same, with a best build that no manifest can describe.
    pub fn with_sweep_by_hand(self, target: &str, command: &str) -> Self {
        let scripted = self.with_sweep(target, 2, 0);
        for sweep in &mut scripted.held().sweeps {
            sweep.measured[1].by_hand = Some(command.into());
        }
        scripted
    }

    /// The same, of a page: the first build is the project's own.
    pub fn with_page_sweep(self, target: &str, builds: usize) -> Self {
        let scripted = self.with_sweep(target, builds, 0);
        for sweep in &mut scripted.held().sweeps {
            sweep.product = Product::Page;
            for (index, build) in sweep.measured.iter_mut().enumerate().skip(1) {
                build.flags = format!("--target=es{}", 2015 + index);
            }
        }
        scripted
    }

    /// Ways to publish a C# program: what each is called, its size, how long
    /// it took, the command, and the check that failed. The first is how it is
    /// published now.
    pub fn with_publish_sweep(self, target: &str, ways: &[Way]) -> Self {
        let scripted = self.with_sweep(target, ways.len(), 0);
        for sweep in &mut scripted.held().sweeps {
            sweep.product = Product::Folder;
            sweep.baseline_bytes = ways[0].size;
            for (build, way) in sweep.measured.iter_mut().zip(ways) {
                build.settings =
                    way.settings.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
                build.flags = way.flags.into();
                build.built = way.size.is_some();
                build.size_bytes = way.size;
                build.size_delta =
                    way.size.zip(ways[0].size).map(|(now, then)| now as i64 - then as i64);
                build.build_time_nanos = way.size.map(|_| way.seconds * 1_000_000_000);
                build.gives_up = way.gives_up.iter().map(|text| text.to_string()).collect();
                build.by_hand = (!way.flags.is_empty())
                    .then(|| format!("dotnet publish App/App.csproj -c Release {}", way.flags));
                build.on_frontier = false;
                let reason = "no [test] in binmap.toml says how to try it".to_string();
                build.gates.outcomes = match way.size {
                    Some(_) => vec![
                        GateOutcome::new(Gate::Builds, GateResult::Passed, "it was published"),
                        GateOutcome::new(
                            Gate::NoNewWarnings,
                            match way.wrong {
                                Some(_) => GateResult::Failed,
                                None => GateResult::Passed,
                            },
                            way.wrong.unwrap_or_default(),
                        ),
                        GateOutcome::new(
                            Gate::TestsPass,
                            GateResult::Skipped { reason },
                            "not run",
                        ),
                        GateOutcome::new(Gate::SizeNotWorse, GateResult::Passed, "it was measured"),
                    ],
                    None => vec![GateOutcome::new(
                        Gate::Builds,
                        GateResult::Failed,
                        way.wrong.unwrap_or_default(),
                    )],
                };
            }
        }
        scripted
    }

    /// What every `start` will emit from now on.
    pub fn script(&self, events: Vec<EngineEvent>) {
        *self.script.lock().expect("a test panicked while scripting") = events;
    }

    /// The same, where the flags of one are not all it takes.
    pub fn with_page_sweep_by_hand(self, target: &str, command: &str) -> Self {
        let scripted = self.with_page_sweep(target, 2);
        for sweep in &mut scripted.held().sweeps {
            sweep.measured[1].by_hand = Some(command.into());
        }
        scripted
    }

    /// Every `start` runs to its end at once.
    pub fn finishing(self) -> Self {
        self.script(vec![started(None), finished("Done.")]);
        self
    }
}

/// One way to publish a C# program. No size is one that does not publish.
#[derive(Debug, Clone, Copy, Default)]
pub struct Way {
    pub settings: &'static [(&'static str, &'static str)],
    pub size: Option<u64>,
    pub seconds: u64,
    pub flags: &'static str,
    pub gives_up: &'static [&'static str],
    pub wrong: Option<&'static str>,
}

/// A change that left the program this size, with its tests ending so.
pub fn tried(size: Option<u64>, tests: GateResult) -> TriedPatch {
    let passed = |gate| GateOutcome::new(gate, GateResult::Passed, "");
    TriedPatch {
        patch: "/app/smaller.diff".into(),
        files: vec!["src/lib.rs".into()],
        before: 480_000,
        after: size,
        report: VerificationReport {
            candidate: "a change".into(),
            outcomes: vec![
                passed(Gate::Builds),
                GateOutcome::new(Gate::TestsPass, tests, "41 pass where 42 did"),
                passed(Gate::NoNewWarnings),
                passed(Gate::SizeNotWorse),
            ],
        },
        by_hand: "cd '/app' && GIT_CEILING_DIRECTORIES='/' git apply -p1 '/app/smaller.diff'"
            .into(),
        undo: None,
    }
}

pub fn run() -> RunId {
    RunId("scripted".into())
}

pub fn started(total: Option<usize>) -> EngineEvent {
    EngineEvent::Started { run: run(), description: "Building".into(), total }
}

pub fn finished(summary: &str) -> EngineEvent {
    EngineEvent::Finished { run: run(), summary: summary.into() }
}

fn sizes(regions: &[(&str, Owner, u64)]) -> Attribution {
    Attribution {
        crates: Vec::new(),
        drivers: Vec::new(),
        regions: regions
            .iter()
            .map(|(name, owner, bytes)| Region {
                name: name.to_string(),
                owner: *owner,
                bytes: *bytes,
                largest: Vec::new(),
                brought_in_by: Vec::new(),
            })
            .collect(),
        monomorphizations: Vec::new(),
        remarks: Vec::new(),
        delivered: None,
        files: None,
        attributed_bytes: regions.iter().map(|(_, _, bytes)| bytes).sum(),
        inferred_fraction: 0.0,
        generic_arguments_available: true,
    }
}

/// A page that took two seconds, three quarters of it downloading.
pub fn load() -> LoadReport {
    let part =
        |phase, median| PhaseTime { phase, time: Spread { median, low: median, high: median } };
    LoadReport {
        page: "/".into(),
        stand_in: None,
        browser: "Chrome".into(),
        network: Network::Slow4g,
        cpu: 4.0,
        loads: 9,
        until: Spread { median: 2_000.0, low: 1_990.0, high: 2_010.0 },
        shows_content: true,
        phases: vec![part(Phase::Download, 1_500.0), part(Phase::RunScript, 500.0)],
        files: Vec::new(),
        elsewhere: Vec::new(),
        limit_ms: None,
    }
}

/// A value set in `src/parse.rs:4`, passed on, and fatal in `src/main.rs:12`.
pub fn replay() -> ReplayReport {
    let moment = |at, kind, file: &str, line| Moment {
        at,
        kind,
        value: "64".into(),
        function: "app::run".into(),
        file: file.into(),
        line,
        variables: vec![("length".into(), "64".into())],
    };
    ReplayReport {
        target: "app".into(),
        command: "app".into(),
        recorder: "gdb 17.1".into(),
        ended: "SIGSEGV, segmentation fault".into(),
        instructions: 900,
        moments: vec![
            moment(100, MomentKind::Written, "src/parse.rs", 4),
            moment(400, MomentKind::Read, "src/main.rs", 9),
            moment(900, MomentKind::Crashed, "src/main.rs", 12),
        ],
        origin: Origin::Constant,
        steps: vec!["crashed at `mov rax, [rcx]` with 64".into()],
        watched: None,
    }
}

/// A variable that changed twice before the same crash.
fn changes(variable: &str) -> ReplayReport {
    let mut report = replay();
    for (index, moment) in report.moments.iter_mut().enumerate() {
        if moment.kind != MomentKind::Crashed {
            moment.kind = MomentKind::Changed;
        }
        moment.value = index.to_string();
    }
    report.watched = Some(Watched { name: variable.into(), unoptimised: true });
    report
}

/// A crash in `entries`, innermost first.
pub fn crash(entries: Vec<binmap_core::crash::StackEntry>) -> CrashReport {
    CrashReport {
        title: "Null pointer read".into(),
        what_to_look_at: "The pointer read on this line.".into(),
        provenance: Grounding {
            binary_matches: true,
            correspondence: "The build ids match.".into(),
            bias_corroborated: true,
            resolved: entries.len(),
            total: entries.len(),
            no_lines_because: None,
            incomplete_because: None,
        },
        entries,
        pid: 7,
        signal: 11,
        ran: Vec::new(),
        said: None,
        records_variables: None,
        code: Vec::new(),
        no_code: None,
    }
}

impl Engine for ScriptedEngine {
    fn targets(&self) -> binmap_core::Result<Vec<Target>> {
        Ok(self.targets.clone())
    }

    fn shared(&self) -> Option<String> {
        self.shared.clone()
    }

    fn probe_environment(&self) -> Vec<Probe> {
        self.probes.clone()
    }

    fn keys(&self) -> ProviderKeys {
        let key = self.held.lock().expect("held").key.clone();
        let claude = ProviderKey {
            provider: "anthropic".into(),
            name: "Claude".into(),
            kept: key.map(|key| key.ends_in()),
            variable: "ANTHROPIC_API_KEY".into(),
            in_environment: false,
        };
        ProviderKeys { providers: vec![claude], unreachable: None }
    }

    fn keep_key(&self, _: &str, key: Secret) -> binmap_core::Result<()> {
        if key.reveal().contains(' ') {
            return Err(binmap_core::Error::Other("that is more than the key".into()));
        }
        self.held.lock().expect("held").key = Some(key);
        Ok(())
    }

    fn forget_key(&self, _: &str) -> binmap_core::Result<()> {
        self.held.lock().expect("held").key = None;
        Ok(())
    }

    fn reasoners(&self) -> Vec<Reasoner> {
        let mut offered = self.reasoners.clone();
        offered.push(Reasoner::none());
        offered
    }

    fn start(
        &self,
        request: Request,
        events: Arc<dyn EventSink>,
    ) -> binmap_core::Result<(RunId, Cancellation)> {
        match &request {
            Request::AnalyseCrash { .. } => {
                let mut held = self.held();
                held.crash = held.next_crash.take();
            }
            Request::Replay { .. } => {
                let mut held = self.held();
                held.replay = held.next_replay.take();
            }
            Request::TryPatch { patch, .. } => {
                let mut held = self.held();
                held.patch = held.next_patch.clone();
                if let Some(tried) = &mut held.patch {
                    tried.patch = patch.clone();
                }
            }
            Request::Watch { variable, .. } => {
                self.held().watched = Some(changes(variable));
            }
            Request::Load { .. } => {
                let mut held = self.held();
                held.load = held.next_load.take();
            }
            Request::Apply { proposal } => {
                self.held().applied = Some(proposal.clone());
            }
            Request::Undo => self.held().applied = None,
            _ => {}
        }
        self.started.lock().expect("a test panicked").push(request);
        for event in self.script.lock().expect("a test panicked").iter() {
            events.emit(event.clone());
        }
        Ok((run(), Cancellation::new()))
    }

    fn findings(&self) -> Vec<Finding> {
        Vec::new()
    }

    fn evidence(&self, _: &str) -> Vec<Evidence> {
        Vec::new()
    }

    fn proposals(&self) -> Vec<Proposal> {
        Vec::new()
    }

    fn cores(&self) -> Vec<PathBuf> {
        self.cores.clone()
    }

    fn own_crates(&self) -> Vec<String> {
        self.targets.iter().map(|target| target.package.clone()).collect()
    }

    fn undoable(&self) -> Option<String> {
        self.held().applied.clone()
    }

    fn crash(&self, _: &str) -> Option<CrashReport> {
        self.held().crash.clone()
    }

    fn tried_patch(&self, _: &str) -> Option<TriedPatch> {
        self.held().patch.clone()
    }

    fn load(&self, _: &str) -> Option<LoadReport> {
        self.held().load.clone()
    }

    fn replay(&self, _: &str) -> Option<ReplayReport> {
        self.held().replay.clone()
    }

    fn watched(&self, _: &str) -> Option<ReplayReport> {
        self.held().watched.clone()
    }

    fn export_session(&self, target: &str) -> binmap_core::Result<(PathBuf, String)> {
        self.exported.lock().expect("a test panicked").push(target.to_string());
        Ok(("/scripted/export.json".into(), "Redacted: 3 home folder paths.".into()))
    }

    fn benchmark_command(&self) -> Option<String> {
        None
    }

    fn restore_session(&self, target: &str) -> binmap_core::Result<usize> {
        self.restored.lock().expect("a test panicked").push(target.to_string());
        Ok(0)
    }

    fn attribution(&self, _: &str) -> Option<Attribution> {
        self.held().attribution.clone()
    }

    fn earlier_attribution(&self, _: &str) -> Option<Attribution> {
        self.held().earlier.clone()
    }

    fn sweeps(&self) -> Vec<SweepSummary> {
        self.held().sweeps.clone()
    }

    fn trust_tier(&self) -> TrustTier {
        self.held().tier
    }

    fn set_trust_tier(&self, tier: TrustTier) {
        self.held().tier = tier;
    }

    fn propose_configuration(
        &self,
        _: &str,
        configuration: &BuildConfiguration,
    ) -> binmap_core::Result<Proposal> {
        Ok(Proposal {
            id: format!("apply-{}", configuration.name()),
            finding: String::new(),
            summary: "scripted".into(),
            diff: format!("+{}", configuration.describe()),
            writes: Vec::new(),
        })
    }
}
