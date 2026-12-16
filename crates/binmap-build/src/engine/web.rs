//! What a web project's own build is made of, what other settings would make
//! of it, and where its workload's time goes.
//!
//! Orchestration only: the reading and the measuring are `binmap-web`'s.

use super::{FindingCollector, Inner};
use binmap_core::attribution::Attribution;
use binmap_core::config::ProjectConfig;
use binmap_core::error::{Error, Result};
use binmap_core::event::{Cancellation, EngineEvent, EventSink, RunId};
use binmap_core::evidence::{EvidenceId, ToolInvocation};
use binmap_core::facade::{Measurement, Product, SweepSummary};
use binmap_core::finding::{Confidence, Finding, FindingDraft, FindingKind, Impact, Provenance};
use binmap_core::gate::{Gate, GateOutcome, GateResult, VerificationReport};
use binmap_core::location::Location;
use binmap_core::profile::ProfileReport;
use binmap_core::traits::Target;
use binmap_core::worklist::bytes;
use binmap_core::{Capabilities, Capability};
use binmap_web::command::{BuildCommand, Environment, Ran};
use binmap_web::configuration::{Target::Own, WebConfiguration};
use binmap_web::project::{WebProject, discover};
use binmap_web::sweep::{WebSweep, WebSweepPlan};
use binmap_web::{CompressionSettings, Tier};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How many of the reader's own functions have their source shown.
const LISTED: usize = 12;

/// The last sweep of a page, kept whole: what it was compared with is part of
/// the answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct PageSweep {
    run: RunId,
    sweep: WebSweep,
    builds: Vec<Build>,
}

/// What a reader is told about one of its configurations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Build {
    configuration: WebConfiguration,
    flags: String,
    gives_up: Vec<String>,
    #[serde(default)]
    by_hand: Option<String>,
}

/// What can be asked about a web project.
pub(super) fn capabilities(config: &ProjectConfig, project: &WebProject) -> Capabilities {
    // Asked of one that is not built, or does not say what is in it, the size
    // answers with what to do about that.
    let mut can =
        vec![Capability::LoadTime, Capability::SizeAttribution, Capability::CompressedSize];
    if project.detection.chosen >= Tier::SourceMaps {
        can.push(Capability::SourceMapping);
    }
    if BuildCommand::read(&project.scripts).is_ok() {
        can.push(Capability::ConfigurationSweep);
    }
    // A page has no workload of its own. Without one there is nothing to run.
    if !config.perf.arguments.is_empty() {
        can.push(Capability::PerformanceAttribution);
    }
    can.into_iter().collect()
}

impl Inner {
    pub(super) fn run_page_size(
        &self,
        run: RunId,
        target: &Target,
        events: &dyn EventSink,
        cancellation: &Cancellation,
    ) {
        events.emit(EngineEvent::Started {
            run: run.clone(),
            description: format!("Reading what {} was built into", target.name),
            total: None,
        });
        let summary = self.page_size(&run, target, events, cancellation);
        self.page_ended(run, target, summary, events);
    }

    fn page_size(
        &self,
        run: &RunId,
        target: &Target,
        events: &dyn EventSink,
        cancellation: &Cancellation,
    ) -> Result<String> {
        let root = self.config.read().expect("config poisoned").root.clone();
        let project = discover(&root)?;
        let read = project.output_directory.as_ref().map(|folder| folder.display().to_string());
        let pending = self.runner.store().begin(ToolInvocation::new("binmap:bundle", read));
        let attribution =
            match binmap_web::report::attribute(&project, CompressionSettings::default()) {
                Ok(attribution) => attribution,
                Err(error) => {
                    self.runner.store().complete(pending, error.to_string(), -1);
                    return Err(error);
                }
            };
        let text = serde_json::to_string(&attribution).unwrap_or_default();
        let evidence = self.runner.store().complete(pending, text, 0);
        cancellation.check()?;

        let confidence = project.detection.chosen.ceiling();
        let sent = attribution.delivered.as_ref().map_or(0, |sent| sent.first);
        let summary = format!(
            "{} built, {} of it compressed for a first visit",
            bytes(attribution.attributed_bytes),
            bytes(sent)
        );
        self.keep_size(run, target, events, attribution, (evidence, confidence));
        Ok(summary)
    }

    /// Keep a size that was read from what was built, and what its rules
    /// noticed, with the record of reading it and how sure it is.
    pub(super) fn keep_size(
        &self,
        run: &RunId,
        target: &Target,
        events: &dyn EventSink,
        attribution: Attribution,
        (evidence, confidence): (EvidenceId, Confidence),
    ) {
        let prefix = match attribution.files {
            Some(_) => "cs-",
            None => "web-",
        };
        let found: Vec<Finding> = attribution
            .remarks
            .iter()
            .filter_map(|remark| {
                let draft = FindingDraft::new(
                    format!("{prefix}{}", remark.id),
                    FindingKind::SizeAttribution,
                    remark.title.clone(),
                )
                .detail(format!("{} {}", remark.detail, remark.cost))
                .at(Location::symbol(remark.area.clone().unwrap_or_default()))
                .impact(Impact::size(-(remark.saves_at_most as i64)))
                .confidence(confidence)
                .provenance(Provenance::Derived { rule: remark.rule.clone() })
                .cite(evidence.clone());
                Finding::new(draft, self.runner.store()).ok()
            })
            .collect();
        let collector = FindingCollector::new(events);
        for finding in &found {
            collector.emit(EngineEvent::Finding {
                run: run.clone(),
                finding: Box::new(finding.clone()),
            });
        }
        self.drop_findings(&target.id, &[prefix]);
        self.keep_findings(&target.id, found);

        self.sizes
            .lock()
            .expect("sizes poisoned")
            .entry(target.id.clone())
            .or_default()
            .record(attribution);
    }

    pub(super) fn run_page_sweep(
        &self,
        run: RunId,
        target: &Target,
        events: &dyn EventSink,
        cancellation: &Cancellation,
    ) {
        let summary = self.page_sweep(&run, target, events, cancellation);
        self.page_ended(run, target, summary, events);
    }

    fn page_sweep(
        &self,
        run: &RunId,
        target: &Target,
        events: &dyn EventSink,
        cancellation: &Cancellation,
    ) -> Result<String> {
        let config = self.config.read().expect("config poisoned").clone();
        let root = config.root.canonicalize().unwrap_or_else(|_| config.root.clone());
        let project = discover(&root)?;
        let mut command = BuildCommand::read(&project.scripts)?;
        let program = command.program(&root)?;
        // Nothing is written there. It is only where the answer is checked for.
        let nowhere = root.join("node_modules").join(".binmap").join("asked");
        let mut in_project = |program: &str, arguments: Vec<String>, environment: &Environment| {
            let invocation =
                ToolInvocation::new(program, arguments).in_directory(root.display().to_string());
            let output = self.runner.run_with_env(invocation, environment)?;
            Ok(Ran { succeeded: output.succeeded(), said: output.combined() })
        };
        command.ask(&nowhere, &mut in_project)?;

        let matrix = command.matrix();
        let beside = !matrix.configurations().contains(&command.configuration);
        events.emit(EngineEvent::Started {
            run: run.clone(),
            description: format!("Building {} with other settings", target.name),
            total: Some(matrix.cardinality() + usize::from(beside)),
        });
        let _lock = crate::lock::ProjectLock::acquire(&config.target_directory)?;

        let plan = WebSweepPlan {
            root: &root,
            baseline: command.configuration,
            matrix,
            settings: CompressionSettings::default(),
        };
        let mut done = 0;
        let mut folders = Vec::new();
        let swept = plan.run(|configuration, _, folder| {
            cancellation.check()?;
            events.emit(EngineEvent::Progress {
                run: run.clone(),
                completed: done,
                message: match command.changes(configuration) {
                    changes if changes.is_empty() => "Your own settings".into(),
                    changes => changes.join(" "),
                },
            });
            done += 1;
            folders.push(folder.to_path_buf());
            command.make(&program, configuration, folder, &mut in_project)
        });
        if !config.keep_build_directories {
            for folder in &folders {
                let _ = std::fs::remove_dir_all(folder);
            }
        }
        let sweep = swept?;
        if sweep.baseline.is_none() {
            let why = sweep.failed.first().map_or("", |(_, why)| why.as_str());
            return Err(Error::Other(format!(
                "the script `{}` does not build here, so there is nothing to compare with: {why}",
                command.script
            )));
        }

        let built = sweep.measured.iter().map(|measured| measured.configuration);
        let builds = built
            .chain(sweep.failed.iter().map(|(configuration, _)| *configuration))
            .map(|configuration| Build {
                configuration,
                flags: command.changes(&configuration).join(" "),
                gives_up: command.gives_up(&configuration),
                by_hand: command.by_hand(&configuration),
            })
            .collect();
        let summary = sweep.summary();
        let kept = PageSweep { run: run.clone(), sweep, builds };
        self.pages.lock().expect("pages poisoned").insert(target.id.clone(), kept);
        Ok(summary)
    }

    /// Save, and say how it went. In that order, as everywhere.
    pub(super) fn page_ended(
        &self,
        run: RunId,
        target: &Target,
        outcome: Result<String>,
        events: &dyn EventSink,
    ) {
        let saved = outcome.and_then(|summary| self.persist(target).map(|()| summary));
        events.emit(match saved {
            Ok(summary) => EngineEvent::Finished { run, summary },
            Err(Error::Cancelled) => EngineEvent::Cancelled { run, completed: 0 },
            Err(error) => EngineEvent::Failed { run, error: error.to_string() },
        });
    }

    /// Run the project's workload in Node, and read what its profiler saw.
    pub(super) fn page_profile(
        &self,
        run: &RunId,
        target: &Target,
        config: &ProjectConfig,
        events: &dyn EventSink,
        cancellation: &Cancellation,
    ) -> Result<(ProfileReport, EvidenceId)> {
        const NAME: &str = "workload.cpuprofile";
        let root = config.root.canonicalize().unwrap_or_else(|_| config.root.clone());
        let folder = config.target_directory.join("profile");
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).map_err(|source| Error::io(&folder, source))?;
        let folder = folder.canonicalize().map_err(|source| Error::io(&folder, source))?;
        let limit = Duration::from_secs(u64::from(config.perf.seconds.max(1)));
        let given = &config.perf.arguments;

        let arguments: Vec<String> = [
            "--cpu-prof".to_string(),
            format!("--cpu-prof-dir={}", folder.display()),
            format!("--cpu-prof-name={NAME}"),
        ]
        .into_iter()
        .chain(given.iter().cloned())
        .collect();
        let pending = self.runner.store().begin(
            ToolInvocation::new("node", arguments.clone()).in_directory(root.display().to_string()),
        );
        let fail = |pending, why: String| {
            self.runner.store().complete(pending, why.clone(), -1);
            Err(Error::Other(why))
        };

        let complaints = folder.join("stderr");
        let file =
            std::fs::File::create(&complaints).map_err(|source| Error::io(&complaints, source))?;
        let mut command = std::process::Command::new("node");
        command
            .args(&arguments)
            .current_dir(&root)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(file);
        // A group of its own, so that whatever it starts can be ended with it.
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => return fail(pending, format!("node could not be started: {error}")),
        };
        let started = Instant::now();
        let mut told = u64::MAX;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) if cancellation.is_cancelled() || started.elapsed() > limit => break None,
                Ok(None) => {}
                Err(error) => {
                    binmap_perf::sampler::end_group(child.id());
                    return fail(pending, format!("node could not be waited for: {error}"));
                }
            }
            let seconds = started.elapsed().as_secs();
            if seconds != told {
                told = seconds;
                events.emit(EngineEvent::Progress {
                    run: run.clone(),
                    completed: seconds as usize,
                    message: format!("Running node {}", given.join(" ")),
                });
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        // Also after it ended on its own: what it started may not have.
        binmap_perf::sampler::end_group(child.id());
        let _ = child.wait();
        let Some(status) = status else {
            if cancellation.is_cancelled() {
                self.runner.store().complete(pending, "stopped by the user", -1);
                return Err(Error::Cancelled);
            }
            return fail(
                pending,
                format!(
                    "`node {}` was still running after {} s. Node writes a profile when the \
                     program ends and not before, so give it less to do, or more time with \
                     `[perf] seconds` in binmap.toml",
                    given.join(" "),
                    limit.as_secs()
                ),
            );
        };
        if !status.success() {
            let said = std::fs::read_to_string(&complaints).unwrap_or_default();
            let said = said.lines().find(|line| line.contains("Error")).unwrap_or("").trim();
            return fail(
                pending,
                format!(
                    "`node {}` failed, so there is nothing to time. {status}. {said}",
                    given.join(" ")
                ),
            );
        }
        let raw = match std::fs::read(folder.join(NAME)) {
            Ok(raw) => raw,
            Err(error) => return fail(pending, format!("node left no profile: {error}")),
        };
        let _ = std::fs::remove_dir_all(&folder);

        let mut profile = binmap_web::v8::read(&raw)?;
        binmap_web::v8::map_through_files(&mut profile, &root);
        let (commit, dirty) = self.provenance_of_the_tree();
        let mut report = profile.report(binmap_web::v8::Context {
            target: target.id.clone(),
            command: format!("node {}", given.join(" ")),
            build: "what you built, as it is".into(),
            taken_unix: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|since| since.as_secs())
                .unwrap_or_default(),
            commit: commit.map(|commit| if dirty { format!("{commit}+") } else { commit }),
            root: root.clone(),
        });
        report.listings = report
            .hot
            .iter()
            .filter(|hot| hot.yours)
            .take(LISTED)
            .filter_map(|hot| {
                let listing = binmap_perf::report::around(hot.file.as_deref()?, hot.line?, &root);
                Some(binmap_core::profile::Listing { function: hot.function.clone(), ..listing })
            })
            .collect();
        let evidence =
            self.runner.store().complete(pending, super::profile::transcript_of(&report), 0);
        Ok((report, evidence))
    }
}

impl PageSweep {
    /// As the settings page reads it.
    pub fn summarise(&self, target: &str) -> SweepSummary {
        let baseline = self.sweep.baseline.as_ref().map(|measured| measured.download());
        let smallest = self.sweep.smallest().map(|measured| measured.configuration);
        // Worth a word only where the project has them inside.
        let maps_vary =
            self.sweep.baseline.as_ref().is_some_and(|today| today.configuration.maps_inside);
        let row = |configuration: WebConfiguration, built: std::result::Result<u64, &str>| {
            let said = self.builds.iter().find(|build| build.configuration == configuration);
            let skipped = |why: &str| GateResult::Skipped { reason: why.into() };
            let outcomes = match built {
                Ok(_) => vec![
                    GateOutcome::new(Gate::Builds, GateResult::Passed, "it was built"),
                    GateOutcome::new(
                        Gate::TestsPass,
                        skipped("your tests run your source and not what is bundled from it"),
                        "not run",
                    ),
                    GateOutcome::new(Gate::SizeNotWorse, GateResult::Passed, "it was measured"),
                ],
                Err(why) => vec![GateOutcome::new(Gate::Builds, GateResult::Failed, why)],
            };
            let on = |on: bool| if on { "true" } else { "false" }.to_string();
            Measurement {
                id: configuration.name(),
                flags: said.map(|build| build.flags.clone()).unwrap_or_default(),
                settings: [
                    (
                        "target".into(),
                        match configuration.target {
                            Own => "your own".into(),
                            known => known.flag().into(),
                        },
                    ),
                    ("splitting".into(), on(configuration.splitting)),
                    ("minify".into(), on(configuration.minify)),
                    (
                        "NODE_ENV".into(),
                        if configuration.production { "production" } else { "development" }.into(),
                    ),
                ]
                .into_iter()
                .chain(maps_vary.then(|| {
                    let inside = configuration.maps_inside;
                    ("maps".into(), if inside { "inside" } else { "beside" }.into())
                }))
                .collect(),
                size_bytes: built.ok(),
                size_delta: built
                    .ok()
                    .zip(baseline)
                    .map(|(now, before)| now as i64 - before as i64),
                runtime_nanos: None,
                build_time_nanos: None,
                gates: VerificationReport { candidate: configuration.name(), outcomes },
                on_frontier: smallest == Some(configuration),
                built: built.is_ok(),
                gives_up: said.map(|build| build.gives_up.clone()).unwrap_or_default(),
                by_hand: said.and_then(|build| build.by_hand.clone()),
            }
        };
        let mut measured: Vec<Measurement> = self
            .sweep
            .measured
            .iter()
            .map(|measured| row(measured.configuration, Ok(measured.download())))
            .chain(self.sweep.failed.iter().map(|(failed, why)| row(*failed, Err(why))))
            .collect();
        // Whoever picks the smallest takes the first of several, and that
        // should be the one that asks for the fewest changes.
        measured.sort_by_key(|build| build.flags.split_whitespace().count());
        SweepSummary {
            run: self.run.clone(),
            target: target.to_string(),
            baseline_bytes: baseline,
            noise_floor: None,
            noise_floor_samples: 0,
            measured,
            complete: true,
            product: Product::Page,
        }
    }
}
