//! What a published C# program is made of, and what publishing it another way
//! would make of it.
//!
//! Orchestration only: the reading is `binmap-dotnet`'s.

use super::Inner;
use binmap_core::config::ProjectConfig;
use binmap_core::error::{Error, Result};
use binmap_core::event::{Cancellation, EngineEvent, EventSink, RunId};
use binmap_core::evidence::ToolInvocation;
use binmap_core::facade::{Measurement, Product, SweepSummary};
use binmap_core::finding::Confidence;
use binmap_core::gate::{Gate, GateOutcome, GateResult, VerificationReport};
use binmap_core::tool::ToolOutput;
use binmap_core::traits::Target;
use binmap_core::worklist::bytes;
use binmap_dotnet::configuration::{Configuration, DeploymentShape, Own, others};
use binmap_dotnet::project::{Project, discover};
use binmap_dotnet::warnings::Warning;
use binmap_dotnet::{publish, published, warnings};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Tells the user's own check where the build it should try is.
const TRY_THIS: &str = "BINMAP_PUBLISHED";

/// The C# programs in a project.
pub(super) fn targets(config: &ProjectConfig) -> Vec<Target> {
    discover(&config.root).iter().map(Project::target).collect()
}

impl Inner {
    pub(super) fn run_published_size(
        &self,
        run: RunId,
        target: &Target,
        events: &dyn EventSink,
        cancellation: &Cancellation,
    ) {
        events.emit(EngineEvent::Started {
            run: run.clone(),
            description: format!("Reading what {} was published as", target.name),
            total: None,
        });
        let summary = self.published_size(&run, target, events, cancellation);
        self.page_ended(run, target, summary, events);
    }

    fn published_size(
        &self,
        run: &RunId,
        target: &Target,
        events: &dyn EventSink,
        cancellation: &Cancellation,
    ) -> Result<String> {
        let root = self.config.read().expect("config poisoned").root.clone();
        // Found again, because it may have been published since it was opened.
        let project = discover(&root)
            .into_iter()
            .find(|project| project.manifest == target.manifest)
            .ok_or_else(|| Error::Other(format!("{} is no longer here", target.name)))?;
        let folder = project.published.as_ref().map(|folder| folder.display().to_string());
        let pending =
            self.runner.store().begin(ToolInvocation::new("binmap:published", folder.clone()));
        let attribution = match published::attribute(&project) {
            Ok(attribution) => attribution,
            Err(error) => {
                self.runner.store().complete(pending, error.to_string(), -1);
                return Err(error);
            }
        };
        let text = serde_json::to_string(&attribution).unwrap_or_default();
        let evidence = self.runner.store().complete(pending, text, 0);
        cancellation.check()?;

        let folder = project.published.as_deref().unwrap_or(&root);
        let summary = format!(
            "{} in {} files, from {}",
            bytes(attribution.attributed_bytes),
            attribution.files.unwrap_or_default(),
            folder.strip_prefix(&root).unwrap_or(folder).display()
        );
        // Each size is written in the files themselves.
        self.keep_size(run, target, events, attribution, (evidence, Confidence::High));
        Ok(summary)
    }

    pub(super) fn run_publish_sweep(
        &self,
        run: RunId,
        target: &Target,
        events: &dyn EventSink,
        cancellation: &Cancellation,
    ) {
        let summary = self.publish_sweep(&run, target, events, cancellation);
        self.page_ended(run, target, summary, events);
    }

    fn publish_sweep(
        &self,
        run: &RunId,
        target: &Target,
        events: &dyn EventSink,
        cancellation: &Cancellation,
    ) -> Result<String> {
        let config = self.config.read().expect("config poisoned").clone();
        let absolute = |path: &Path| path.canonicalize().map_err(|source| Error::io(path, source));
        let (root, manifest) = (absolute(&config.root)?, absolute(&target.manifest)?);
        let folder = config.target_directory.join("publish");
        std::fs::create_dir_all(&folder).map_err(|source| Error::io(&folder, source))?;
        let folder = absolute(&folder)?;

        let answer = self.dotnet(&root, publish::question(&manifest))?;
        let own = Own::read(&answer.stdout).ok_or_else(|| {
            Error::Other(format!(
                "dotnet cannot say how {} is published: {}",
                target.name,
                publish::failure(&answer.combined())
            ))
        })?;
        let others = others(&own);
        events.emit(EngineEvent::Started {
            run: run.clone(),
            description: format!("Publishing {} in other ways", target.name),
            total: Some(others.len() + 1),
        });
        let _lock = crate::lock::ProjectLock::acquire(&config.target_directory)?;

        let today = own.configuration();
        let ways = Ways { target, root: &root, manifest: &manifest, folder: &folder, own: &own };
        let mut tried: Vec<Tried> = Vec::new();
        let mut native_fails = None;
        for (done, configuration) in std::iter::once(&today).chain(&others).enumerate() {
            cancellation.check()?;
            // The native compiler fails the same way with every setting.
            let native = configuration.shape == DeploymentShape::NativeAot;
            if let Some(why) = native_fails.as_ref().filter(|_| native) {
                let built = Err(String::clone(why));
                tried.push(Tried { configuration: configuration.clone(), built });
                continue;
            }
            let flags = configuration.flags(&own);
            events.emit(EngineEvent::Progress {
                run: run.clone(),
                completed: done,
                message: match flags.is_empty() {
                    true => "Your own settings".into(),
                    false => flags.join(" "),
                },
            });
            let built = self.publish(&ways, configuration, &flags, &config)?;
            if let Err(why) = &built {
                if done == 0 {
                    return Err(Error::Other(format!(
                        "{} does not publish here, so there is nothing to compare with: {why}",
                        target.name
                    )));
                }
                native_fails = native_fails.or(native.then(|| why.clone()));
            }
            tried.push(Tried { configuration: configuration.clone(), built });
        }

        let sweep = ways.summarise(run, &tried);
        let worked = sweep.measured.iter().filter(|build| build.built).count();
        let smallest = sweep.measured.iter().find(|build| build.on_frontier);
        let summary = format!(
            "{worked} of {} ways to publish worked. The smallest is {}",
            sweep.measured.len(),
            smallest.map_or_else(String::new, |build| {
                let named = build.settings.iter().map(|(_, value)| value.as_str()).next();
                let size = bytes(build.size_bytes.unwrap_or_default());
                format!("{size}, {}", named.unwrap_or_default())
            })
        );
        let mut published = self.published.lock().expect("published poisoned");
        published.insert(target.id.clone(), sweep);
        Ok(summary)
    }

    fn dotnet(&self, root: &Path, arguments: Vec<String>) -> Result<ToolOutput> {
        let invocation =
            ToolInvocation::new("dotnet", arguments).in_directory(root.display().to_string());
        let environment = publish::ENVIRONMENT.map(|(name, value)| (name.into(), value.into()));
        self.runner.run_with_env(invocation, &BTreeMap::from(environment))
    }

    /// Publish it one way and measure that. The inner error is the build's.
    fn publish(
        &self,
        ways: &Ways,
        configuration: &Configuration,
        flags: &[String],
        config: &ProjectConfig,
    ) -> Result<std::result::Result<Built, String>> {
        let folder = ways.folder.join(configuration.name());
        let clear = || match std::fs::remove_dir_all(&folder) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                Err(Error::io(&folder, error))
            }
            _ => Ok(()),
        };
        clear()?;
        std::fs::create_dir_all(&folder).map_err(|source| Error::io(&folder, source))?;
        let output = self.dotnet(ways.root, publish::arguments(ways.manifest, &folder, flags))?;
        let built = if output.succeeded() {
            let result = folder.join(publish::RESULT);
            let mut files = Vec::new();
            published::collect(&result, &mut files)?;
            let size = |path: &PathBuf| path.symlink_metadata().map_or(0, |file| file.len());
            let debug =
                |path: &&PathBuf| path.extension().is_some_and(|end| end == "pdb" || end == "dbg");
            Ok(Built {
                bytes: files.iter().map(size).sum(),
                debug: files.iter().filter(debug).map(size).sum(),
                took: output.duration.as_nanos() as u64,
                warnings: warnings::parse(&output.combined()).warnings,
                check: self.check_published(&result, ways.root, config)?,
            })
        } else {
            Err(publish::failure(&output.combined()))
        };
        if !config.keep_build_directories {
            clear()?;
        }
        Ok(built)
    }

    /// Run the user's own check on a build. Binmap does not run the program by
    /// itself: nobody said what it does when it starts.
    fn check_published(
        &self,
        result: &Path,
        root: &Path,
        config: &ProjectConfig,
    ) -> Result<GateOutcome> {
        let Some(test) = &config.test_command else {
            let reason = "no [test] in binmap.toml says how to try it".into();
            return Ok(GateOutcome::new(
                Gate::TestsPass,
                GateResult::Skipped { reason },
                "not run",
            ));
        };
        let invocation = ToolInvocation::new(test.program.clone(), test.arguments.clone())
            .in_directory(root.display().to_string());
        let place = BTreeMap::from([(TRY_THIS.to_string(), result.display().to_string())]);
        let output = self.runner.run_with_env(invocation, &place)?;
        let said = output.combined();
        // What .NET says last is only that it stopped.
        let mut lines = said.lines().filter(|line| !line.trim().is_empty());
        let why = lines.clone().find(|line| line.starts_with("Unhandled exception"));
        let why = why.or_else(|| lines.next_back()).unwrap_or_default();
        let outcome = match output.succeeded() {
            true => GateResult::Passed,
            false => GateResult::Failed,
        };
        Ok(GateOutcome::new(Gate::TestsPass, outcome, why))
    }
}

/// What every build of a comparison has in common.
struct Ways<'a> {
    target: &'a Target,
    root: &'a Path,
    manifest: &'a Path,
    folder: &'a Path,
    own: &'a Own,
}

struct Built {
    bytes: u64,
    /// How much of that is only for finding errors.
    debug: u64,
    took: u64,
    warnings: Vec<Warning>,
    check: GateOutcome,
}

struct Tried {
    configuration: Configuration,
    built: std::result::Result<Built, String>,
}

impl Ways<'_> {
    fn summarise(&self, run: &RunId, tried: &[Tried]) -> SweepSummary {
        // The first is the project's own.
        let baseline = tried.first().and_then(|tried| tried.built.as_ref().ok());
        let mut measured: Vec<Measurement> =
            tried.iter().map(|tried| self.measurement(tried, baseline)).collect();
        let passed = measured.iter().enumerate().filter(|(_, build)| build.passed());
        let smallest = passed.min_by_key(|(_, build)| build.size_bytes).map(|(index, _)| index);
        if let Some(index) = smallest {
            measured[index].on_frontier = true;
        }
        SweepSummary {
            run: run.clone(),
            target: self.target.id.clone(),
            baseline_bytes: baseline.map(|built| built.bytes),
            noise_floor: None,
            noise_floor_samples: 0,
            measured,
            complete: true,
            product: Product::Folder,
        }
    }

    fn measurement(&self, tried: &Tried, baseline: Option<&Built>) -> Measurement {
        let Tried { configuration, built } = tried;
        let flags = configuration.flags(self.own);
        let outcomes = match built {
            Ok(built) => vec![
                GateOutcome::new(Gate::Builds, GateResult::Passed, "it was published"),
                new_warnings(&built.warnings, baseline.map_or(&[], |today| &today.warnings)),
                built.check.clone(),
                GateOutcome::new(Gate::SizeNotWorse, GateResult::Passed, "it was measured"),
            ],
            Err(why) => vec![GateOutcome::new(Gate::Builds, GateResult::Failed, why.clone())],
        };
        let built = built.as_ref().ok();
        let mut gives_up = configuration.gives_up(self.own);
        // A native program has far bigger ones, and that hides what it saves.
        if let Some(built) = built.filter(|built| built.debug > 1_000_000) {
            gives_up.push(format!(
                "{} of it is debug files, which it runs without and which -p:DebugType=none \
                 leaves out.",
                bytes(built.debug)
            ));
        }
        Measurement {
            id: configuration.name(),
            by_hand: (!flags.is_empty())
                .then(|| publish::by_hand(self.manifest, self.root, configuration, self.own)),
            flags: flags.join(" "),
            settings: configuration.settings(),
            size_bytes: built.map(|built| built.bytes),
            size_delta: built
                .zip(baseline)
                .map(|(now, before)| now.bytes as i64 - before.bytes as i64),
            runtime_nanos: None,
            build_time_nanos: built.map(|built| built.took),
            gates: VerificationReport { candidate: configuration.name(), outcomes },
            on_frontier: false,
            built: built.is_some(),
            gives_up,
        }
    }
}

/// What the compiler could not follow, and did not say of the build there is
/// now. Those are the places where a smaller program may stop working.
fn new_warnings(now: &[Warning], before: &[Warning]) -> GateOutcome {
    let known = |warning: &&Warning| {
        before.iter().any(|one| {
            (&one.code, &one.file, one.line) == (&warning.code, &warning.file, warning.line)
        })
    };
    let new: Vec<&Warning> = now.iter().filter(|warning| !known(warning)).collect();
    match new.first() {
        None => GateOutcome::new(Gate::NoNewWarnings, GateResult::Passed, "none were added"),
        Some(first) => GateOutcome::new(
            Gate::NoNewWarnings,
            GateResult::Failed,
            format!(
                "{} that may stop working. The first is {}",
                binmap_core::map::counted(new.len() as u64, "place"),
                first.describe()
            ),
        ),
    }
}
