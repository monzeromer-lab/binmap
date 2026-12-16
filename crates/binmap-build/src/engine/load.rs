//! Measuring how long a project's page takes to load.

use super::Inner;
use binmap_core::config::ProjectConfig;
use binmap_core::error::{Error, Result};
use binmap_core::event::{Cancellation, EngineEvent, EventSink, RunId};
use binmap_core::evidence::ToolInvocation;
use binmap_core::load::{LoadReport, milliseconds};
use binmap_core::traits::{Target, TargetFamily};
use binmap_core::{Capabilities, Capability};
use std::path::PathBuf;

/// The page in a project, if it has one: a web project's, or a folder its
/// `binmap.toml` names.
pub(super) fn target(config: &ProjectConfig) -> Option<Target> {
    let capabilities: Capabilities = [Capability::LoadTime].into_iter().collect();
    if config.root.join("package.json").is_file() {
        let project = binmap_web::project::discover(&config.root).ok()?;
        let capabilities = super::web::capabilities(config, &project);
        return Some(Target { capabilities, ..project.target() });
    }
    config.load.folder.as_ref().map(|folder| {
        let name = folder.file_name().unwrap_or(folder.as_os_str()).to_string_lossy().to_string();
        Target {
            id: format!("web::{name}"),
            package: name.clone(),
            name,
            family: TargetFamily::TypeScript,
            kind: "page".into(),
            manifest: config.root.join(crate::settings::FILE),
            capabilities,
        }
    })
}

/// Where the built page is.
fn folder(config: &ProjectConfig) -> Result<PathBuf> {
    let folder = match &config.load.folder {
        Some(folder) => Some(config.root.join(folder)),
        None => binmap_web::project::discover(&config.root)?.output_directory,
    };
    folder.filter(|folder| folder.is_dir()).ok_or_else(|| {
        Error::Other(
            "this has not been built, so there is no page to load. Build it the way you do, or \
             say where the page is with [load] folder in binmap.toml"
                .into(),
        )
    })
}

impl Inner {
    pub(super) fn run_load(
        &self,
        run: RunId,
        target: &Target,
        events: &dyn EventSink,
        cancellation: &Cancellation,
    ) {
        let measured = self.load(&run, target, events, cancellation).and_then(|report| {
            let summary = format!("The page took {}", milliseconds(report.until.median));
            self.loads.lock().expect("loads poisoned").insert(target.id.clone(), report);
            self.persist(target).map(|()| summary)
        });
        events.emit(match measured {
            Ok(summary) => EngineEvent::Finished { run, summary },
            Err(Error::Cancelled) => EngineEvent::Cancelled { run, completed: 0 },
            Err(error) => EngineEvent::Failed { run, error: error.to_string() },
        });
    }

    fn load(
        &self,
        run: &RunId,
        target: &Target,
        events: &dyn EventSink,
        cancellation: &Cancellation,
    ) -> Result<LoadReport> {
        let config = self.config.read().expect("config poisoned").clone();
        let asked = &config.load;
        events.emit(EngineEvent::Started {
            run: run.clone(),
            description: format!("Loading {}", target.name),
            total: Some(asked.loads),
        });
        // A build beside it would be timed along with it.
        let _lock = crate::lock::ProjectLock::acquire(&config.target_directory)?;
        let folder = folder(&config)?;
        let invocation = ToolInvocation::new(
            "binmap:load",
            [
                folder.display().to_string(),
                asked.page.clone(),
                asked.network.name().into(),
                format!("cpu/{}", asked.cpu),
            ],
        );
        let pending = self.runner.store().begin(invocation);
        let measured = binmap_web::load::measure(
            &binmap_web::load::Run {
                folder,
                page: asked.page.clone(),
                network: asked.network,
                cpu: f64::from(asked.cpu),
                loads: asked.loads,
                limit_ms: asked.limit_ms.map(f64::from),
            },
            cancellation.clone(),
            &mut |completed, message| {
                events.emit(EngineEvent::Progress {
                    run: run.clone(),
                    completed,
                    message: message.to_string(),
                });
            },
        );
        match &measured {
            Ok(report) => {
                let text = serde_json::to_string(report).unwrap_or_default();
                self.runner.store().complete(pending, text, 0);
            }
            Err(error) => {
                self.runner.store().complete(pending, error.to_string(), -1);
            }
        }
        measured
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_web_project_is_offered_only_what_can_be_done_for_it() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("package.json"), r#"{ "name": "shop" }"#).unwrap();
        let config = ProjectConfig::new(root.path());
        assert!(config.target_directory.ends_with("node_modules/.binmap"));
        let target = target(&config).unwrap();
        assert_eq!(target.name, "shop");
        for asked in [Capability::ConfigurationSweep, Capability::PerformanceAttribution] {
            assert!(!target.capabilities.has(asked), "nothing here says how: {asked}");
        }
        let error = folder(&config).unwrap_err().to_string();
        assert!(error.contains("not been built"), "{error}");
    }

    #[test]
    fn a_page_is_offered_a_sweep_and_a_profile_where_the_project_says_how() {
        let root = tempfile::tempdir().unwrap();
        let package = r#"{ "name": "shop",
            "scripts": { "build": "esbuild src/a.ts --bundle --outdir=dist" } }"#;
        std::fs::write(root.path().join("package.json"), package).unwrap();
        let mut config = ProjectConfig::new(root.path());
        config.perf.arguments = vec!["bench.js".into()];
        let target = target(&config).unwrap();
        assert!(target.capabilities.has(Capability::ConfigurationSweep));
        assert!(target.capabilities.has(Capability::PerformanceAttribution));
    }

    #[test]
    fn a_folder_can_be_named_where_there_is_no_package() {
        let root = tempfile::tempdir().unwrap();
        let mut config = ProjectConfig::new(root.path());
        assert!(target(&config).is_none());
        config.load.folder = Some("docs".into());
        assert_eq!(target(&config).unwrap().id, "web::docs");
        assert!(folder(&config).is_err(), "it is not there");
        std::fs::create_dir(root.path().join("docs")).unwrap();
        assert!(folder(&config).is_ok());
    }
}
