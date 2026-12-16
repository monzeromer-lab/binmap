//! Sweeping the matrix: build, measure, gate, and derive the frontier.
//!
//! Three ordering decisions here are not arbitrary and are the difference
//! between a sweep and a random number generator:
//!
//! 1. **The baseline is measured first**, and every number in the run is
//!    stated against it. "25% smaller" is meaningless without saying than what.
//! 2. **The noise floor is measured before any timing comparison**, by running
//!    one unchanged binary repeatedly (`F0.5`).
//! 3. **Builds may run concurrently; benchmarks never do.** A benchmark timed
//!    while fifteen rustc processes are running measures the machine's load.
//!    When builds do run concurrently, build time is recorded as *unmeasured*
//!    rather than recorded wrong — and an unmeasured axis can never win on the
//!    frontier.

use binmap_core::configuration::BuildConfiguration;
use binmap_core::error::{Error, Result};
use binmap_core::event::{Cancellation, EngineEvent, EventSink, RunId};
use binmap_core::evidence::EvidenceId;
use binmap_core::finding::{Confidence, Finding, FindingDraft, FindingKind, Impact, Provenance};
use binmap_core::location::Location;
use binmap_core::traits::{BuildSystem, MeasurementSource, Target};
use binmap_measure::pareto::{self, Point};
use binmap_measure::timing::{NoiseFloor, Samples};
use binmap_measure::{measure_size, timing};
use binmap_verify::{
    BenchmarkVerdict, Candidate, Gate, GatePlan, Harness, SizeObservation, VerificationReport,
};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

/// How the sweep should run.
#[derive(Debug, Clone)]
pub struct SweepOptions {
    /// The cap on concurrent builds.
    pub parallelism: usize,
    /// Keep every configuration's build directory after measuring it.
    ///
    /// Off by default, and that default was learned the hard way: a
    /// ninety-six configuration sweep of a project with twenty-five
    /// dependencies wrote 8.6 GB of per-configuration target directories and
    /// filled a 468 GB disk. TOOLING §3.2 warned about exactly this and asked
    /// for a flag to trade disk against rebuild time; this is that flag,
    /// pointing the other way from how it was first built.
    ///
    /// Reclaiming costs nothing a resume needs. A resumed sweep skips the
    /// configurations it already measured, so their intermediates are never
    /// read again — only the artifact is, for timing, and that is kept.
    pub keep_build_directories: bool,
    /// Whether the project contains `unsafe`, so `MiriClean` knows to run.
    ///
    /// In a sweep the "change" is the whole build, so this is a property of
    /// the project rather than of a patch. Nothing set it, and the gate was
    /// skipped everywhere as a result.
    pub touches_unsafe: bool,
    /// How many times to run one unchanged binary to establish the machine's
    /// noise floor.
    pub noise_floor_samples: u32,
    /// The gates to apply to every configuration.
    pub gates: GatePlan,
}

impl SweepOptions {
    pub fn new(gates: GatePlan) -> Self {
        Self {
            parallelism: 1,
            noise_floor_samples: 7,
            gates,
            keep_build_directories: false,
            touches_unsafe: false,
        }
    }

    pub fn keeping_build_directories(mut self, keep: bool) -> Self {
        self.keep_build_directories = keep;
        self
    }

    pub fn touching_unsafe(mut self, touches_unsafe: bool) -> Self {
        self.touches_unsafe = touches_unsafe;
        self
    }

    pub fn with_parallelism(mut self, parallelism: usize) -> Self {
        self.parallelism = parallelism.max(1);
        self
    }

    /// Whether wall-clock build times mean anything in this run.
    ///
    /// They do not once builds overlap, and the honest response is to record
    /// no build time at all rather than one inflated by the sweep itself.
    pub fn build_time_is_measurable(&self) -> bool {
        self.parallelism == 1
    }
}

/// One configuration, measured.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeasuredConfiguration {
    pub configuration: BuildConfiguration,
    /// The stable name, which is also the key a resumed sweep looks up.
    pub name: String,
    pub built: bool,
    /// Where the artifact is now.
    ///
    /// Kept so a benchmark pass, which runs after every build, times the right
    /// binary — and re-checked before use, because a path that outlived its
    /// build is how a tool measures the wrong binary convincingly. Where build
    /// directories are reclaimed this points at the preserved copy rather than
    /// into the directory that was removed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact: Option<std::path::PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    /// The section table for this configuration.
    ///
    /// `F0.4` asks for "total and per-section size" per configuration. The
    /// sweep reads the sections to compute the total; keeping them is what
    /// lets the Size Explorer and the design's section breakdown have a
    /// source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sections: Option<Vec<binmap_core::artifact::Section>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_time_nanos: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_nanos: Option<u64>,
    pub report: VerificationReport,
    pub evidence: Vec<EvidenceId>,
}

impl MeasuredConfiguration {
    fn point(&self) -> Point {
        let mut point = Point::new(self.name.clone(), self.size_bytes.unwrap_or(u64::MAX));
        if let Some(nanos) = self.build_time_nanos {
            point = point.with_build_time(nanos);
        }
        if let Some(nanos) = self.runtime_nanos {
            point = point.with_runtime(nanos);
        }
        if !self.report.passed() || !self.built {
            point = point.ineligible();
        }
        point
    }
}

/// A sweep in progress or interrupted, in a form that survives the session.
///
/// Cancellation keeps everything measured so far, and a resumed sweep skips
/// the configurations already in `measured` rather than repeating an
/// afternoon's builds (`F0.8`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SweepState {
    pub run: RunId,
    pub target: String,
    /// The full matrix this run was started against, so a resume knows what it
    /// still owes.
    pub planned: Vec<BuildConfiguration>,
    pub measured: Vec<MeasuredConfiguration>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub noise_floor: Option<NoiseFloor>,
    /// The baseline every number is stated against.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_bytes: Option<u64>,
    /// Warnings the baseline build emitted.
    ///
    /// `NoNewWarnings` is judged against this, never against zero: a project
    /// that already warns is not thereby forbidden a smaller binary. It was
    /// judged against zero until the audit found it.
    #[serde(default)]
    pub baseline_warnings: usize,
    pub complete: bool,
}

impl SweepState {
    pub fn new(run: RunId, target: impl Into<String>, planned: Vec<BuildConfiguration>) -> Self {
        Self {
            run,
            target: target.into(),
            planned,
            measured: Vec::new(),
            noise_floor: None,
            baseline_bytes: None,
            baseline_warnings: 0,
            complete: false,
        }
    }

    /// The configurations still owed. A resume builds exactly these.
    pub fn remaining(&self) -> Vec<BuildConfiguration> {
        let done: std::collections::BTreeSet<String> =
            self.measured.iter().map(|m| m.name.clone()).collect();
        self.planned.iter().filter(|c| !done.contains(&c.name())).cloned().collect()
    }

    pub fn progress(&self) -> (usize, usize) {
        (self.measured.len(), self.planned.len())
    }

    /// The indices of the measured configurations on the Pareto frontier,
    /// smallest-first.
    ///
    /// Judged against this machine's measured noise floor where one was
    /// established: a runtime difference smaller than the machine invents on
    /// its own must not decide which configuration the user is shown.
    pub fn frontier(&self) -> Vec<usize> {
        let points: Vec<Point> = self.measured.iter().map(MeasuredConfiguration::point).collect();
        let noise = self.noise_floor.as_ref().map(|floor| floor.relative).unwrap_or(0.0);
        pareto::frontier_by_size_within(&points, noise)
    }

    /// The best size against the baseline, as a fraction. `0.25` is the
    /// twenty-five per cent Phase 0's acceptance criterion asks for.
    pub fn best_size_reduction(&self) -> Option<f64> {
        let baseline = self.baseline_bytes? as f64;
        if baseline == 0.0 {
            return None;
        }
        let best = self
            .measured
            .iter()
            .filter(|m| m.report.passed() && m.built)
            .filter_map(|m| m.size_bytes)
            .min()? as f64;
        Some((baseline - best) / baseline)
    }
}

/// Runs a matrix over one target.
pub struct Sweep<'a> {
    pub builder: &'a dyn BuildSystem,
    pub runner: &'a binmap_core::tool::ToolRunner,
    /// The user's benchmark, where they declared one. Runtime is measured
    /// through this and through nothing else.
    pub benchmark: Option<&'a dyn MeasurementSource>,
    pub options: SweepOptions,
}

impl<'a> Sweep<'a> {
    /// Run, or resume, a sweep.
    ///
    /// Returns whatever was measured even when cancelled: the state is the
    /// result, and a cancelled sweep is a shorter run rather than a lost one.
    pub fn run(
        &self,
        target: &Target,
        state: &mut SweepState,
        events: &dyn EventSink,
        cancellation: &Cancellation,
    ) -> Result<()> {
        // Claim the project before anything is built. Two sweeps over one
        // project delete each other's build directories as they reclaim disk,
        // which does not crash — it produces a run whose builds keep vanishing
        // and which reports that nothing passed. Refuse instead.
        let _claim = self.claim_project()?;

        let remaining = state.remaining();
        let (already, total) = state.progress();

        events.emit(EngineEvent::Started {
            run: state.run.clone(),
            description: if already == 0 {
                format!("Sweeping {total} configurations over {}", target.name)
            } else {
                format!("Resuming: {} of {total} configurations remain", remaining.len())
            },
            total: Some(total),
        });

        // 1. The baseline, and the machine, measured before anything is
        //    compared to anything.
        if state.baseline_bytes.is_none() {
            match self.measure_baseline(target, state, events, cancellation) {
                Ok(()) => {}
                Err(Error::Cancelled) => {
                    events.emit(EngineEvent::Cancelled {
                        run: state.run.clone(),
                        completed: state.measured.len(),
                    });
                    return Ok(());
                }
                Err(error) => {
                    events.emit(EngineEvent::Failed {
                        run: state.run.clone(),
                        error: error.to_string(),
                    });
                    return Err(error);
                }
            }
        }

        // 2. Build, size and gate every configuration, up to the cap.
        let measured = self.measure_all(target, &remaining, state, events, cancellation);
        state.measured.extend(measured);

        // 3. Benchmarks, strictly serially, over the survivors.
        if self.benchmark.is_some() {
            self.benchmark_survivors(state, events, cancellation);
        }

        if cancellation.is_cancelled() {
            events.emit(EngineEvent::Cancelled {
                run: state.run.clone(),
                completed: state.measured.len(),
            });
            return Ok(());
        }

        // 4. The frontier, derived from what was measured.
        state.complete = true;
        for index in state.frontier() {
            match self.frontier_finding(state, index) {
                Ok(finding) => events.emit(EngineEvent::Finding {
                    run: state.run.clone(),
                    finding: Box::new(finding),
                }),
                Err(error) => events.emit(EngineEvent::Progress {
                    run: state.run.clone(),
                    completed: state.measured.len(),
                    message: format!("a frontier point could not be grounded: {error}"),
                }),
            }
        }

        events.emit(EngineEvent::Finished { run: state.run.clone(), summary: self.summary(state) });
        Ok(())
    }

    fn summary(&self, state: &SweepState) -> String {
        let measured = state.measured.len();
        let passing = state.measured.iter().filter(|m| m.report.passed()).count();
        let frontier = state.frontier().len();
        match state.best_size_reduction() {
            Some(reduction) if reduction > 0.0 => format!(
                "{measured} configurations measured, {passing} passed every gate, \
                 {frontier} on the frontier; the smallest is {:.1}% under default release",
                reduction * 100.0
            ),
            _ => format!(
                "{measured} configurations measured, {passing} passed every gate, \
                 {frontier} on the frontier; none beat default release on size"
            ),
        }
    }

    /// Build default release, measure it, and time it repeatedly to learn how
    /// noisy this machine is.
    fn measure_baseline(
        &self,
        target: &Target,
        state: &mut SweepState,
        events: &dyn EventSink,
        cancellation: &Cancellation,
    ) -> Result<()> {
        cancellation.check()?;
        events.emit(EngineEvent::Progress {
            run: state.run.clone(),
            completed: 0,
            message: "Measuring the baseline: default release".into(),
        });

        let baseline = BuildConfiguration::default_release();
        let outcome = self.builder.build(target, &baseline)?;
        state.baseline_warnings = outcome.warnings;
        let artifact = outcome.artifact.ok_or_else(|| {
            Error::Other("default release does not build; there is nothing to compare to".into())
        })?;
        let (size, _) = measure_size(self.runner, &artifact)?;
        state.baseline_bytes = Some(size.total_bytes);

        // The noise floor, measured on this unchanged binary. Every timing
        // number in the run is shown beside it.
        if let Some(source) = self.benchmark {
            cancellation.check()?;
            events.emit(EngineEvent::Progress {
                run: state.run.clone(),
                completed: 0,
                message: format!(
                    "Establishing the noise floor over {} runs of the unchanged binary",
                    self.options.noise_floor_samples
                ),
            });
            let mut durations: Vec<Duration> = Vec::new();
            for _ in 0..self.options.noise_floor_samples {
                cancellation.check()?;
                durations.extend(source.samples(&artifact)?);
            }
            state.noise_floor = NoiseFloor::from_samples(Samples::new(durations));
        }
        Ok(())
    }

    /// Build, size and gate every configuration, up to `parallelism` at a time.
    fn measure_all(
        &self,
        target: &Target,
        configurations: &[BuildConfiguration],
        state: &SweepState,
        events: &dyn EventSink,
        cancellation: &Cancellation,
    ) -> Vec<MeasuredConfiguration> {
        let next = AtomicUsize::new(0);
        let done = AtomicUsize::new(state.measured.len());
        let results: Mutex<Vec<MeasuredConfiguration>> = Mutex::new(Vec::new());
        let workers = self.options.parallelism.min(configurations.len().max(1));

        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| {
                    loop {
                        if cancellation.is_cancelled() {
                            return;
                        }
                        let index = next.fetch_add(1, Ordering::SeqCst);
                        let Some(configuration) = configurations.get(index) else { return };

                        let measured = self.measure_one(target, configuration, state);
                        let completed = done.fetch_add(1, Ordering::SeqCst) + 1;

                        events.emit(EngineEvent::Progress {
                            run: state.run.clone(),
                            completed,
                            message: format!(
                                "{}: {}",
                                measured.name,
                                measured.report.summary().to_lowercase()
                            ),
                        });
                        // A finding that cannot be constructed is a bug in us,
                        // not a candidate to skip. Swallowing it with
                        // `if let Ok` hid exactly the failure the grounding
                        // gate exists to make loud.
                        match self.configuration_finding(state, &measured) {
                            Ok(finding) => events.emit(EngineEvent::Finding {
                                run: state.run.clone(),
                                finding: Box::new(finding),
                            }),
                            Err(error) => events.emit(EngineEvent::Progress {
                                run: state.run.clone(),
                                completed,
                                message: format!(
                                    "{}: measured, but no finding could be grounded: {error}",
                                    measured.name
                                ),
                            }),
                        }
                        results.lock().expect("sweep results poisoned").push(measured);
                    }
                });
            }
        });

        let mut measured = results.into_inner().expect("sweep results poisoned");
        measured.sort_by(|a, b| a.name.cmp(&b.name));
        measured
    }

    fn measure_one(
        &self,
        target: &Target,
        configuration: &BuildConfiguration,
        state: &SweepState,
    ) -> MeasuredConfiguration {
        let name = configuration.name();
        let mut evidence = Vec::new();

        let outcome = self.builder.build(target, configuration);
        let (built, artifact, build_time) = match &outcome {
            Ok(outcome) => {
                evidence.push(outcome.evidence.clone());
                (outcome.succeeded, outcome.artifact.clone(), outcome.duration)
            }
            Err(_) => (false, None, Duration::ZERO),
        };

        let measured_size = artifact.as_deref().and_then(|path| {
            measure_size(self.runner, path).ok().map(|(size, id)| {
                evidence.push(id);
                size
            })
        });
        let size_bytes = measured_size.as_ref().map(|size| size.total_bytes);
        // `F0.4` asks for total *and per-section* size per configuration. The
        // sections were read to compute the total and then discarded until the
        // audit found it; keeping them is what gives the Size Explorer and the
        // design's section breakdown a source.
        let sections = measured_size.map(|size| size.sections);

        let mut candidate = Candidate::new(name.clone())
            .citing(evidence.clone())
            .touching_unsafe(self.options.touches_unsafe);
        if let (Some(baseline), Some(bytes)) = (state.baseline_bytes, size_bytes) {
            candidate = candidate
                .sized(SizeObservation { baseline_bytes: baseline, candidate_bytes: bytes });
        }

        // Gate the configuration — under *its own* environment.
        //
        // This is the defect the Phase 0 audit found. The gate commands are
        // the user's ("cargo build --release", "cargo test"); they know
        // nothing about configurations. Handing the harness a plan with no
        // environment gated all ninety-six candidates on the same default
        // build, in the user's own target directory, and still reported
        // "tests passing" — about a build that was not the one measured.
        //
        // The environment is the build system's own, so the gates build
        // exactly where and how the sweep built. Cargo answers the repeated
        // build from that directory's cache, which is `F0.8`'s caching doing
        // its job rather than a second full build.
        let mut plan = self.options.gates.clone();
        plan.tested_as = self.builder.test_environment(configuration).map(|(env, instead)| {
            let mut all = plan.env.clone();
            all.extend(env);
            (all, instead)
        });
        plan.env.extend(self.builder.build_environment(configuration));
        plan.baseline_warnings = state.baseline_warnings;
        let report = Harness::new(self.runner, plan).verify(&candidate);
        for outcome in &report.outcomes {
            evidence.extend(outcome.evidence.iter().cloned());
        }

        // Reclaim the build directory, keeping the artifact.
        //
        // Everything else in it is intermediates a resumed sweep never reads:
        // resume skips configurations it already measured. Keeping them cost
        // 8.6 GB on a twenty-five dependency project and filled the disk.
        let artifact = if self.options.keep_build_directories {
            artifact
        } else {
            self.reclaim(configuration, artifact)
        };

        MeasuredConfiguration {
            configuration: configuration.clone(),
            name,
            built,
            artifact,
            size_bytes,
            sections,
            build_time_nanos: if self.options.build_time_is_measurable() && built {
                Some(build_time.as_nanos() as u64)
            } else {
                None
            },
            runtime_nanos: None,
            report,
            evidence,
        }
    }

    /// Preserve the artifact and remove everything else this configuration
    /// built.
    ///
    /// Returns where the artifact now is. On any failure the original path is
    /// returned untouched and the directory is left alone: losing a
    /// measurement to a housekeeping error would be a poor trade for the disk.
    fn reclaim(
        &self,
        configuration: &BuildConfiguration,
        artifact: Option<std::path::PathBuf>,
    ) -> Option<std::path::PathBuf> {
        let artifact = artifact?;
        let directory = self.builder.build_directory(configuration)?;

        // Only ever inside our own directory, and only when the artifact is
        // actually in it.
        if !artifact.starts_with(&directory) {
            return Some(artifact);
        }

        let kept = directory.parent()?.join("artifacts");
        if std::fs::create_dir_all(&kept).is_err() {
            return Some(artifact);
        }
        let destination = kept.join(format!(
            "{}-{}",
            configuration.name(),
            artifact.file_name()?.to_string_lossy()
        ));
        if std::fs::copy(&artifact, &destination).is_err() {
            return Some(artifact);
        }
        let _ = std::fs::remove_dir_all(&directory);
        Some(destination)
    }

    /// Take the project's lock for the duration of the sweep.
    ///
    /// A builder that has no build directory of its own has nothing another
    /// run could delete, so there is nothing to claim and the sweep proceeds.
    fn claim_project(&self) -> Result<Option<crate::lock::ProjectLock>> {
        let Some(directory) = self.builder.build_directory(&BuildConfiguration::default_release())
        else {
            return Ok(None);
        };
        let Some(root) = directory.parent() else { return Ok(None) };
        crate::lock::ProjectLock::acquire(root).map(Some)
    }

    /// Time the configurations that passed their gates — one at a time, always.
    fn benchmark_survivors(
        &self,
        state: &mut SweepState,
        events: &dyn EventSink,
        cancellation: &Cancellation,
    ) {
        let Some(source) = self.benchmark else { return };
        let Some(floor) = state.noise_floor.clone() else { return };

        let baseline_samples = floor.samples.clone();
        for index in 0..state.measured.len() {
            if cancellation.is_cancelled() {
                return;
            }
            if !state.measured[index].report.passed() {
                continue;
            }
            let name = state.measured[index].name.clone();
            events.emit(EngineEvent::Progress {
                run: state.run.clone(),
                completed: index,
                message: format!("Timing {name}, one run at a time"),
            });

            // The artifact this configuration actually produced, confirmed to
            // still be there. A configuration whose binary has gone is skipped
            // rather than timed against whatever now sits at that path.
            let Some(artifact) =
                state.measured[index].artifact.clone().filter(|path| path.exists())
            else {
                continue;
            };
            let Ok(durations) = source.samples(&artifact) else { continue };
            let samples = Samples::new(durations);
            let verdict = timing::compare(
                &baseline_samples,
                &samples,
                &floor,
                self.options.gates.significance,
            );
            state.measured[index].runtime_nanos =
                samples.median().map(|median| median.as_nanos() as u64);

            // Record the verdict, whatever it was.
            //
            // Only a regression used to be written back, so a candidate that
            // was timed and found faster still reported "no benchmark is
            // declared" — and Inconclusive, which §6 makes a distinct outcome,
            // was unreachable. A regression additionally rejects a candidate
            // that had passed everything cheaper; it stays in the table,
            // rejected by the gate that caught it.
            if let Some(outcome) = state.measured[index]
                .report
                .outcomes
                .iter_mut()
                .find(|o| o.gate == Gate::BenchmarkNotWorse)
            {
                use binmap_verify::GateResult;
                let (result, detail) = match &verdict {
                    BenchmarkVerdict::Improved { detail }
                    | BenchmarkVerdict::NoSignificantChange { detail } => {
                        (GateResult::Passed, detail.clone())
                    }
                    BenchmarkVerdict::Regressed { detail } => (GateResult::Failed, detail.clone()),
                    BenchmarkVerdict::Inconclusive { detail } => {
                        (GateResult::Inconclusive { reason: detail.clone() }, detail.clone())
                    }
                };
                outcome.result = result;
                outcome.detail = detail;
            }

            // The finding was streamed before the benchmark ran, so a
            // candidate the benchmark has just rejected is still on screen as
            // measured. Re-emit it, and the interface replaces the row rather
            // than showing a stale verdict.
            if let Ok(finding) = self.configuration_finding(state, &state.measured[index]) {
                events.emit(EngineEvent::Finding {
                    run: state.run.clone(),
                    finding: Box::new(finding),
                });
            }
        }
    }

    fn configuration_finding(
        &self,
        state: &SweepState,
        measured: &MeasuredConfiguration,
    ) -> Result<Finding> {
        let (kind, title) = if !measured.report.passed() {
            (
                FindingKind::RejectedCandidate,
                format!("{}: {}", measured.name, measured.report.summary()),
            )
        } else {
            (FindingKind::Configuration, format!("{}: measured", measured.name))
        };

        let impact = match (state.baseline_bytes, measured.size_bytes) {
            (Some(baseline), Some(bytes)) => Impact::size(bytes as i64 - baseline as i64),
            _ => Impact::none(),
        };

        Finding::new(
            FindingDraft::new(format!("cfg-{}", measured.name), kind, title)
                .detail(measured.configuration.describe())
                .at(Location::configuration(measured.name.clone()))
                .impact(impact)
                .confidence(Confidence::Certain)
                .provenance(Provenance::Measured)
                .citing(measured.evidence.clone()),
            self.runner.store(),
        )
    }

    fn frontier_finding(&self, state: &SweepState, index: usize) -> Result<Finding> {
        let measured = &state.measured[index];
        let impact = match (state.baseline_bytes, measured.size_bytes) {
            (Some(baseline), Some(bytes)) => Impact::size(bytes as i64 - baseline as i64),
            _ => Impact::none(),
        };
        let detail = format!(
            "Nothing else measured in this sweep beat it on every objective at once. {}",
            measured.configuration.describe()
        );

        Finding::new(
            FindingDraft::new(
                format!("frontier-{}", measured.name),
                FindingKind::FrontierPoint,
                format!("{} is on the frontier", measured.name),
            )
            .detail(detail)
            .at(Location::configuration(measured.name.clone()))
            .impact(impact)
            // Derived: a named rule of ours — Pareto dominance — concluded it
            // from measured inputs. The measurements are certain; this
            // conclusion about them is not the same thing.
            .confidence(Confidence::High)
            .provenance(Provenance::Derived { rule: "pareto-dominance".into() })
            .citing(measured.evidence.clone()),
            self.runner.store(),
        )
    }
}

#[cfg(test)]
mod tests;
