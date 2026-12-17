//! Profiling a target (`F3.1`–`F3.4`), as the engine runs it.
//!
//! Orchestration only: what is built, what is run, what it is compared with
//! and what is kept. The sampling and the attribution are `binmap-perf`'s.

use super::Inner;
use binmap_core::config::{DebugInfo, ProjectConfig, Strip};
use binmap_core::configuration::BuildConfiguration;
use binmap_core::error::{Error, Result};
use binmap_core::event::{Cancellation, EngineEvent, EventSink, RunId};
use binmap_core::evidence::{EvidenceId, PendingEvidence, ToolInvocation};
use binmap_core::finding::{Confidence, Finding, FindingDraft, FindingKind, Impact, Provenance};
use binmap_core::location::Location;
use binmap_core::profile::ProfileReport;
use binmap_core::traits::{BuildSystem, Target};
use binmap_perf::report::{Context, assemble};
use binmap_perf::sampler::{Capture, Plan, Workload, capture};
use serde::{Deserialize, Serialize};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The kind a saved profile is filed under in a session artifact.
pub(super) const RECORD: &str = "profile";

/// Sampling interval. Two hundred a second: each sample stops a thread, and
/// this is what keeps the cost in the low single digits of a per cent.
const INTERVAL: Duration = Duration::from_millis(5);

/// Functions below this share of the time get no finding of their own.
const WORTH_A_FINDING: f64 = 0.05;

/// A target's profiles: the one being looked at, and what it is compared with.
///
/// The baseline is the *first* profile and stays put until the user moves it.
/// Comparing each profile with the one just before would mean that profiling
/// twice after a change reports no change.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct History {
    pub current: Option<ProfileReport>,
    pub baseline: Option<ProfileReport>,
}

impl History {
    /// Take a new profile, comparing it with the baseline.
    ///
    /// False where the program was given something else to do than the last
    /// time, or was built another way. That is not a change in the program, so
    /// the comparing starts again from here.
    fn record(&mut self, mut report: ProfileReport) -> bool {
        if self.baseline.is_none() {
            self.baseline = self.current.take();
        }
        let same = self.baseline.as_ref().is_none_or(|baseline| {
            (&baseline.command, &baseline.build) == (&report.command, &report.build)
        });
        if !same {
            self.baseline = None;
        }
        if let Some(baseline) = &self.baseline {
            report.compare_with(baseline);
        }
        self.current = Some(report);
        same
    }

    /// Make the current profile the one later ones are compared with.
    pub fn rebase(&mut self) -> bool {
        let Some(current) = &mut self.current else { return false };
        current.comparison = None;
        for frame in current.logical.iter_mut().chain(&mut current.physical) {
            frame.change = None;
        }
        self.baseline = None;
        true
    }

    /// The same, without the user's source code in it.
    ///
    /// An export is written to be handed to somebody else, and the redaction
    /// pass looks for paths and credentials. It cannot know that a listing is
    /// the project's own code.
    pub fn without_source(mut self) -> Self {
        for report in self.current.iter_mut().chain(self.baseline.iter_mut()) {
            for listing in &mut report.listings {
                for line in &mut listing.lines {
                    line.text.clear();
                }
                listing.unavailable = Some("source code is left out of an export".into());
            }
        }
        self
    }
}

impl Inner {
    /// Build, sample, attribute, compare, keep.
    pub(super) fn run_profile(
        &self,
        run: RunId,
        target: &Target,
        events: &dyn EventSink,
        cancellation: &Cancellation,
    ) {
        match self.profile(&run, target, events, cancellation) {
            Ok(summary) => match self.persist(target) {
                Ok(()) => events.emit(EngineEvent::Finished { run, summary }),
                Err(error) => events.emit(EngineEvent::Failed {
                    run,
                    error: format!("the profile finished but could not be saved: {error}"),
                }),
            },
            Err(Error::Cancelled) => events.emit(EngineEvent::Cancelled { run, completed: 0 }),
            Err(error) => events.emit(EngineEvent::Failed { run, error: error.to_string() }),
        }
    }

    fn profile(
        &self,
        run: &RunId,
        target: &Target,
        events: &dyn EventSink,
        cancellation: &Cancellation,
    ) -> Result<String> {
        let config = self.config.read().expect("config poisoned").clone();
        let plan = Plan {
            interval: INTERVAL,
            duration: Duration::from_secs(u64::from(config.perf.seconds.max(1))),
        };
        events.emit(EngineEvent::Started {
            run: run.clone(),
            description: format!("Profiling {}", target.name),
            total: Some(plan.duration.as_secs() as usize),
        });

        // A sweep running at the same time would compete for the CPU this is
        // measuring, and for the directory it builds into.
        let _lock = crate::lock::ProjectLock::acquire(&config.target_directory)?;

        if target.capabilities.is_a_page() {
            let (report, evidence) =
                self.page_profile(run, target, &config, events, cancellation)?;
            return self.keep_profile(run, target, report, &evidence, events);
        }
        if target.capabilities.is_read_as_built() {
            let (report, evidence) =
                self.published_profile(run, target, &config, plan, events, cancellation)?;
            return self.keep_profile(run, target, report, &evidence, events);
        }

        events.emit(EngineEvent::Progress {
            run: run.clone(),
            completed: 0,
            message: "Building with line tables, so samples can be traced to source".into(),
        });
        // The profile the project ships, plus what is needed to read it. Debug
        // information describes the code and does not change it.
        //
        // `limited` and not `line-tables-only`, which sounds like exactly
        // enough: rustc leaves the full names out of that one, so
        // `hotloop::compress` came back as `compress` wherever DWARF answered
        // and in full wherever the symbol table did — one function, two rows,
        // and half its time in each.
        let configuration = BuildConfiguration {
            debug: Some(DebugInfo::Limited),
            strip: Some(Strip::None),
            ..BuildConfiguration::default_release()
        };
        let artifact = self.builder.build(target, &configuration)?.artifact.ok_or_else(|| {
            Error::Other(format!("{} did not build, so there is nothing to run", target.name))
        })?;
        cancellation.check()?;

        let arguments = workload_arguments(&config, &target.name);
        let workload = Workload {
            program: artifact.clone(),
            arguments: arguments.clone(),
            environment: Vec::new(),
            directory: Some(config.root.clone()),
        };
        let (sampled, pending) =
            self.sample(run, target, &workload, events, cancellation, &|see| {
                capture(&workload, plan, see)
            })?;
        let report = assemble(
            &sampled,
            plan,
            &Context {
                own_crates: self.own_crates(),
                ..self.context(
                    target,
                    &arguments,
                    format!("--profile {}, with line tables added", config.profile),
                    &config,
                )
            },
        );
        let evidence = self.kept_if_seen(target, &report, pending)?;
        self.keep_profile(run, target, report, &evidence, events)
    }

    /// What a report says about itself that the capture cannot know.
    pub(super) fn context(
        &self,
        target: &Target,
        arguments: &[String],
        build: String,
        config: &ProjectConfig,
    ) -> Context {
        let (commit, dirty) = self.provenance_of_the_tree();
        let command = std::iter::once(&target.name).chain(arguments);
        Context {
            target: target.id.clone(),
            command: command.map(String::as_str).collect::<Vec<_>>().join(" "),
            build,
            taken_unix: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|since| since.as_secs())
                .unwrap_or_default(),
            commit: commit.map(|commit| if dirty { format!("{commit}+") } else { commit }),
            own_crates: Vec::new(),
            root: config.root.clone(),
        }
    }

    /// File what a profile shows, unless there is nothing in it.
    pub(super) fn kept_if_seen(
        &self,
        target: &Target,
        report: &ProfileReport,
        pending: PendingEvidence,
    ) -> Result<EvidenceId> {
        let evidence = self.runner.store().complete(pending, transcript_of(report), 0);
        if report.samples == 0 && report.waiting_samples == 0 {
            return Err(Error::Other(format!(
                "{} finished in {} ms, before a single sample could be taken. Give it a workload \
                 with `[perf] arguments` in binmap.toml.",
                target.name, report.duration_millis
            )));
        }
        Ok(evidence)
    }

    /// Run a workload under the sampler, saying how it goes.
    #[allow(clippy::type_complexity)]
    pub(super) fn sample(
        &self,
        run: &RunId,
        target: &Target,
        workload: &Workload,
        events: &dyn EventSink,
        cancellation: &Cancellation,
        take: &dyn Fn(&mut dyn FnMut(Duration, u64) -> bool) -> Result<Capture>,
    ) -> Result<(Capture, PendingEvidence)> {
        // Recorded as the sampler's own invocation rather than the program's:
        // what is being claimed is what the sampler saw.
        let mut invocation = ToolInvocation::new(
            "binmap:sample",
            std::iter::once(workload.program.display().to_string())
                .chain(workload.arguments.iter().cloned()),
        );
        if let Some(directory) = &workload.directory {
            invocation = invocation.in_directory(directory.display().to_string());
        }
        let pending = self.runner.store().begin(invocation);

        let mut cancelled = false;
        let sampled = take(&mut |elapsed, samples| {
            events.emit(EngineEvent::Progress {
                run: run.clone(),
                completed: elapsed.as_secs() as usize,
                message: format!("Running {} · {samples} samples", target.name),
            });
            cancelled = cancellation.is_cancelled();
            !cancelled
        });
        let sampled = match sampled {
            Ok(sampled) => sampled,
            Err(error) => {
                self.runner.store().complete(pending, error.to_string(), -1);
                return Err(error);
            }
        };
        if cancelled {
            self.runner.store().complete(pending, "stopped by the user", -1);
            return Err(Error::Cancelled);
        }
        if let Some(failure) = &sampled.failure {
            self.runner.store().complete(pending, failure.clone(), -1);
            let command: Vec<&str> = std::iter::once(&target.name)
                .chain(&workload.arguments)
                .map(String::as_str)
                .collect();
            return Err(Error::Other(format!(
                "`{}` failed, so there is nothing to time. It stopped with {failure}. What it \
                 runs is `[perf] arguments` in binmap.toml.",
                command.join(" ")
            )));
        }

        Ok((sampled, pending))
    }

    /// Compare a profile with the one before, keep it, and say what it shows.
    fn keep_profile(
        &self,
        run: &RunId,
        target: &Target,
        report: ProfileReport,
        evidence: &EvidenceId,
        events: &dyn EventSink,
    ) -> Result<String> {
        let (report, same) = {
            let mut profiles = self.profiles.lock().expect("profiles poisoned");
            let history = profiles.entry(target.id.clone()).or_default();
            let same = history.record(report);
            (history.current.clone().expect("just recorded"), same)
        };
        self.replace_findings(
            "perf",
            target,
            self.profile_findings(&report, evidence),
            run,
            events,
        );

        let mut summary = summary(&report);
        if !same {
            summary += ". It was run differently before, so it is not compared with that";
        }
        Ok(summary)
    }

    fn profile_findings(&self, report: &ProfileReport, evidence: &EvidenceId) -> Vec<Finding> {
        let mut drafts = Vec::new();
        let place = |function: &str| {
            let location = Location::symbol(function).with_unit(report.target.clone());
            let line = report.hot.iter().find(|hot| hot.function == function);
            match line.and_then(|hot| hot.file.as_ref().zip(hot.line)) {
                Some((file, line)) => location.with_source(file, line),
                None => location,
            }
        };
        // Too few samples can still hold a real hot spot, but not one to be
        // sure of.
        let confidence =
            if report.has_enough_samples() { Confidence::High } else { Confidence::Speculative };

        for change in report.comparison.iter().flat_map(|c| c.significant()).take(5) {
            let Some(delta) = change.significant_delta else { continue };
            // A share falls when another rises, so a faster function is only
            // news when time itself was compared.
            if delta < 0 {
                continue;
            }
            let basis = report.comparison.as_ref().map(|c| c.basis.describe()).unwrap_or_default();
            drafts.push(
                FindingDraft::new(
                    format!("perf-{}-rose-{}", report.target, change.function),
                    FindingKind::Regression,
                    format!("{} takes more time than it did", change.function),
                )
                .detail(format!(
                    "{:.1}% of samples before, {:.1}% now. {basis}",
                    report.share_before(change.before) * 100.0,
                    report.share(change.after) * 100.0
                ))
                .at(place(&change.function))
                .impact(Impact::none())
                .confidence(confidence)
                .provenance(Provenance::Derived { rule: binmap_core::profile::DELTA_RULE.into() })
                .cite(evidence.clone()),
            );
        }

        let mine = report.owners.iter().filter(|(name, samples)| {
            report.share(*samples) >= WORTH_A_FINDING
                && report.hot.iter().any(|hot| &hot.function == name && hot.yours)
        });
        for (function, samples) in mine.take(5) {
            drafts.push(
                FindingDraft::new(
                    format!("perf-{}-hot-{function}", report.target),
                    FindingKind::Hotspot,
                    format!("{function} uses {:.0}% of CPU time", report.share(*samples) * 100.0),
                )
                .detail(format!(
                    "{samples} of {} samples, ±{:.1} points, counting what was inlined into it. \
                     This says where the time goes, not that any of it is wasted.",
                    report.samples,
                    report.margin(*samples) * 100.0
                ))
                .at(place(function))
                .impact(Impact::none())
                .confidence(confidence)
                .provenance(Provenance::Measured)
                .cite(evidence.clone()),
            );
        }
        drafts
            .into_iter()
            .filter_map(|draft| Finding::new(draft, self.runner.store()).ok())
            .collect()
    }
}

/// What to pass the program.
///
/// The project's own setting first. Failing that, the benchmark it declared,
/// when that benchmark runs this very program — the workload the user said was
/// representative. Otherwise nothing, which the report states as the command.
pub(super) fn workload_arguments(
    config: &binmap_core::config::ProjectConfig,
    name: &str,
) -> Vec<String> {
    if !config.perf.arguments.is_empty() {
        return config.perf.arguments.clone();
    }
    config
        .benchmark
        .as_ref()
        .filter(|benchmark| {
            std::path::Path::new(&benchmark.program).file_name().is_some_and(|file| file == name)
        })
        .map(|benchmark| benchmark.arguments.clone())
        .unwrap_or_default()
}

fn summary(report: &ProfileReport) -> String {
    match report.first_of_yours() {
        Some(hot) => {
            let owned = report
                .owners
                .iter()
                .find(|(name, _)| *name == hot.function)
                .map(|(_, samples)| *samples)
                .unwrap_or(hot.self_samples);
            format!(
                "{} · {} uses the most of your code's time, {:.0}%",
                report.describe(),
                hot.function,
                report.share(owned) * 100.0
            )
        }
        None => format!("{} · none of it in your own code", report.describe()),
    }
}

/// What the evidence record keeps: the counts, as the sampler saw them.
pub(super) fn transcript_of(report: &ProfileReport) -> String {
    let mut text = format!(
        "{}\n{} looks found a thread waiting\n{} samples unresolved\n",
        report.describe(),
        report.waiting_samples,
        report.unresolved_samples
    );
    for hot in report.hot.iter().filter(|hot| hot.self_samples > 0).take(40) {
        text.push_str(&format!(
            "{:>8} self {:>8} total  {}\n",
            hot.self_samples, hot.total_samples, hot.function
        ));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use binmap_core::config::{BenchmarkCommand, ProjectConfig};

    #[test]
    fn a_bigger_job_is_not_a_slower_program() {
        let report = |command: &str, samples| ProfileReport {
            target: "app::app".into(),
            command: command.into(),
            build: "release".into(),
            taken_unix: 0,
            commit: None,
            samples,
            waiting_samples: 0,
            threads: 1,
            interval_micros: 5_000,
            duration_millis: 5_000,
            exited: true,
            unresolved_samples: 0,
            hot: Vec::new(),
            owners: vec![("app::run".into(), samples)],
            logical: Vec::new(),
            physical: Vec::new(),
            listings: Vec::new(),
            unmeasured: Vec::new(),
            comparison: None,
        };
        let mut history = History::default();
        assert!(history.record(report("app small", 1_000)));
        assert!(history.record(report("app small", 3_000)));
        assert!(history.current.as_ref().unwrap().comparison.is_some());
        assert!(!history.record(report("app big", 9_000)));
        assert!(history.current.as_ref().unwrap().comparison.is_none());
        assert!(history.record(report("app big", 9_100)));
        assert_eq!(history.baseline.as_ref().unwrap().samples, 9_000, "from there on");
    }

    #[test]
    fn the_benchmarks_arguments_are_used_only_when_it_runs_this_program() {
        let mut config = ProjectConfig::new("/tmp");
        config.benchmark = Some(BenchmarkCommand {
            program: "./target/release/app".into(),
            arguments: vec!["--input".into(), "big.txt".into()],
            samples: 7,
        });
        assert_eq!(workload_arguments(&config, "app"), ["--input", "big.txt"]);
        assert!(workload_arguments(&config, "other").is_empty());

        config.perf.arguments = vec!["--profile-me".into()];
        assert_eq!(workload_arguments(&config, "app"), ["--profile-me"]);
    }
}
