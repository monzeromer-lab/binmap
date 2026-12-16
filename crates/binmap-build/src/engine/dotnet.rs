//! What a published C# program is made of.
//!
//! Orchestration only: the reading is `binmap-dotnet`'s.

use super::Inner;
use binmap_core::config::ProjectConfig;
use binmap_core::error::{Error, Result};
use binmap_core::event::{Cancellation, EngineEvent, EventSink, RunId};
use binmap_core::evidence::ToolInvocation;
use binmap_core::finding::Confidence;
use binmap_core::traits::Target;
use binmap_core::worklist::bytes;
use binmap_dotnet::project::{Project, discover};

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
        let attribution = match binmap_dotnet::published::attribute(&project) {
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
}
