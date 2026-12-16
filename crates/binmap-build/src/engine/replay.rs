//! Recording a crash and following it back (`F4.1`–`F4.5`).

use super::Inner;
use super::profile::workload_arguments;
use binmap_core::config::{DebugInfo, OptLevel, Strip};
use binmap_core::configuration::BuildConfiguration;
use binmap_core::error::{Error, Result};
use binmap_core::event::{Cancellation, EngineEvent, EventSink, RunId};
use binmap_core::evidence::ToolInvocation;
use binmap_core::replay::ReplayReport;
use binmap_core::traits::{BuildSystem, Target};
use binmap_replay::Run;
use std::time::Duration;

impl Inner {
    pub(super) fn run_replay(
        &self,
        run: RunId,
        target: &Target,
        events: &dyn EventSink,
        cancellation: &Cancellation,
    ) {
        let found = self.replay(&run, target, None, OptLevel::Three, events, cancellation);
        events.emit(match found {
            Ok(report) => {
                let summary = report.answer();
                self.replays.lock().expect("replays poisoned").insert(target.id.clone(), report);
                EngineEvent::Finished { run, summary }
            }
            Err(Error::Cancelled) => EngineEvent::Cancelled { run, completed: 0 },
            Err(error) => EngineEvent::Failed { run, error: error.to_string() },
        });
    }

    /// Every change to one variable.
    ///
    /// The optimised program first, because that is the one that crashed. It
    /// keeps many variables only in registers, where there is nothing to
    /// watch, and then the program is built without optimisation.
    pub(super) fn run_watch(
        &self,
        run: RunId,
        target: &Target,
        variable: &str,
        events: &dyn EventSink,
        cancellation: &Cancellation,
    ) {
        let record = |level| self.replay(&run, target, Some(variable), level, events, cancellation);
        let found = match record(OptLevel::Three) {
            Err(Error::Other(said)) if said.contains(binmap_replay::NO_PLACE) => {
                record(OptLevel::Zero)
                    .map(|mut report| {
                        if let Some(watched) = &mut report.watched {
                            watched.unoptimised = true;
                        }
                        report
                    })
                    .map_err(|error| match error {
                        Error::Other(said) if said.contains(binmap_replay::NO_PLACE) => {
                            Error::Other(format!(
                                "`{variable}` has no place in memory that can be watched, even in \
                             the program built without optimisation"
                            ))
                        }
                        error => error,
                    })
            }
            found => found,
        };
        events.emit(match found {
            Ok(report) => {
                let summary = report.answer();
                self.watched.lock().expect("watched poisoned").insert(target.id.clone(), report);
                EngineEvent::Finished { run, summary }
            }
            Err(Error::Cancelled) => EngineEvent::Cancelled { run, completed: 0 },
            Err(error) => EngineEvent::Failed { run, error: error.to_string() },
        });
    }

    /// What the user said, then what the crash itself was given, then what
    /// the program is usually given here.
    pub(super) fn replay_arguments(&self, target: &Target) -> Vec<String> {
        let config = self.config.read().expect("config poisoned");
        if let Some(arguments) = &config.replay.arguments {
            return arguments.clone();
        }
        let crashes = self.crashes.lock().expect("crashes poisoned");
        match crashes.get(&target.id).and_then(|crash| crash.ran.split_first()) {
            Some((_, arguments)) => arguments.to_vec(),
            None => workload_arguments(&config, &target.name),
        }
    }

    fn replay(
        &self,
        run: &RunId,
        target: &Target,
        watch: Option<&str>,
        level: OptLevel,
        events: &dyn EventSink,
        cancellation: &Cancellation,
    ) -> Result<ReplayReport> {
        let config = self.config.read().expect("config poisoned").clone();
        events.emit(EngineEvent::Started {
            run: run.clone(),
            description: format!("Recording {}", target.name),
            total: None,
        });
        let mut say = |message: &str| {
            events.emit(EngineEvent::Progress {
                run: run.clone(),
                completed: 0,
                message: message.to_string(),
            });
        };

        let _lock = crate::lock::ProjectLock::acquire(&config.target_directory)?;
        // Before a build and a slow recording, and not after them.
        if let Some(variable) = watch.filter(|name| !binmap_replay::names_a_variable(name)) {
            return Err(Error::Other(format!("`{variable}` is not the name of a variable")));
        }
        say(match level {
            OptLevel::Zero => "Building without optimisation, so it has a place in memory",
            _ => "Building with full debug information, so values have names",
        });
        let configuration = BuildConfiguration {
            debug: Some(DebugInfo::Full),
            strip: Some(Strip::None),
            opt_level: Some(level),
            ..BuildConfiguration::default_release()
        };
        let program = self.builder.build(target, &configuration)?.artifact.ok_or_else(|| {
            Error::Other(format!("{} did not build, so there is nothing to run", target.name))
        })?;
        cancellation.check()?;

        let arguments = self.replay_arguments(target);

        let invocation = ToolInvocation::new(
            "binmap:replay",
            std::iter::once(program.display().to_string()).chain(arguments.iter().cloned()),
        )
        .in_directory(config.root.display().to_string());
        let pending = self.runner.store().begin(invocation);
        let found = binmap_replay::explain(
            &Run {
                target: target.name.clone(),
                program,
                arguments,
                directory: config.root.clone(),
                root: config.root.clone(),
                limit: Duration::from_secs(u64::from(config.replay.seconds)),
                watch: watch.map(str::to_string),
            },
            cancellation.clone(),
            &mut say,
        );
        match &found {
            Ok(report) => self.runner.store().complete(pending, report.steps.join("\n"), 0),
            Err(error) => self.runner.store().complete(pending, error.to_string(), -1),
        };
        found
    }
}
