//! Recording a crash and following it back (`F4.1`–`F4.5`).

use super::Inner;
use super::profile::workload_arguments;
use binmap_core::config::{DebugInfo, Strip};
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
        events.emit(match self.replay(&run, target, events, cancellation) {
            Ok(report) => {
                let summary = report.answer();
                self.replays.lock().expect("replays poisoned").insert(target.id.clone(), report);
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
        say("Building with full debug information, so values have names");
        let configuration = BuildConfiguration {
            debug: Some(DebugInfo::Full),
            strip: Some(Strip::None),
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
