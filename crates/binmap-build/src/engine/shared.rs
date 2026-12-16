//! A session somebody else measured, opened from the file they sent (`U13`).
//!
//! What was measured is there and the project is not. Everything can be read,
//! and nothing can be run, written or compared from now on: a file is not a
//! reason to touch this computer, whatever it says.

use super::{BinmapEngine, Inner};
use binmap_core::attribution::Owner;
use binmap_core::config::ProjectConfig;
use binmap_core::error::{Error, Result};
use binmap_core::traits::{Target, TargetFamily};
use binmap_core::{Capabilities, Capability};
use binmap_verify::GatePlan;
use std::path::Path;

impl BinmapEngine {
    /// Open an exported `binmap.json`.
    pub fn open_shared(path: &Path) -> Result<Self> {
        // Anywhere but beside the file: the tools that are asked their version
        // read settings from the folder they run in, and that one is full of
        // what other people sent.
        let mut engine = Self::open_with_targets(
            ProjectConfig::new("/"),
            GatePlan::new(binmap_core::evidence::ToolInvocation::new("false", [""; 0])),
            None,
            Vec::new(),
        );
        let outcome = engine.inner.sessions.read(path).map_err(|error| match error {
            Error::Serialization { .. } => Error::Other(format!(
                "{} is not a session Binmap exported: {error}",
                path.display()
            )),
            other => other,
        })?;
        let about = &outcome.artifact.target;
        let id = about.id.clone();

        let mut said = format!("Measured by Binmap {}", outcome.artifact.binmap_version);
        if let Some(commit) = &about.commit {
            said += &format!(" at commit {commit}");
            said += if about.dirty { ", with changes that were not committed" } else { "" };
        }
        said += ". This is a file and not the project, so nothing can be measured or changed here.";
        if let Some(refused) = outcome.refusal_notice() {
            said += &format!(" Part of it was left out: {refused}.");
        }
        let target = Target {
            id: id.clone(),
            name: about.name.clone(),
            family: about.family,
            package: about.package.clone(),
            kind: match about.family {
                TargetFamily::TypeScript => "bundle".into(),
                _ => "bin".into(),
            },
            manifest: path.to_path_buf(),
            capabilities: Capabilities::default(),
        };
        let inner = std::sync::Arc::get_mut(&mut engine.inner).expect("nothing else has it yet");
        inner.shared = Some(said);
        inner.targets.get_mut().expect("targets poisoned").push(target);

        // Never looked for on this disk, where another project may have the
        // same name.
        engine.inner.restored.lock().expect("restored poisoned").insert(id.clone());
        if engine.adopt(&id, outcome)? == 0 {
            return Err(Error::Other(format!(
                "{} is a Binmap session with nothing measured in it",
                path.display()
            )));
        }
        let measured = engine.inner.answered(&id);
        for target in engine.inner.targets.write().expect("targets poisoned").iter_mut() {
            target.capabilities = measured.clone();
        }
        Ok(engine)
    }
}

impl Inner {
    /// Refuse anything that needs the project when there is only a file.
    pub(super) fn require_project(&self) -> Result<()> {
        match self.shared {
            None => Ok(()),
            Some(_) => Err(Error::Other(
                "this is a file somebody sent, and not the project. Open the project itself for \
                 that"
                    .into(),
            )),
        }
    }

    /// What was asked of a target and answered. Nothing else can be, so it is
    /// not offered.
    fn answered(&self, target: &str) -> Capabilities {
        let has = |capability, held: bool| held.then_some(capability);
        let page = self.pages.lock().expect("pages poisoned").contains_key(target)
            || self.loads.lock().expect("loads poisoned").contains_key(target)
            || (self.sizes.lock().expect("sizes poisoned").get(target))
                .and_then(|sizes| sizes.current.as_ref())
                .is_some_and(|current| current.delivered.is_some());
        let swept = !self.runs_of(target).is_empty()
            || self.published.lock().expect("published poisoned").contains_key(target)
            || self.pages.lock().expect("pages poisoned").contains_key(target);
        let folder = (self.sizes.lock().expect("sizes poisoned").get(target))
            .and_then(|sizes| sizes.current.as_ref())
            .is_some_and(|current| current.files.is_some())
            || self.published.lock().expect("published poisoned").contains_key(target);
        [
            has(Capability::DeploymentSize, folder),
            has(
                Capability::SizeAttribution,
                self.sizes.lock().expect("sizes poisoned").contains_key(target),
            ),
            has(Capability::ConfigurationSweep, swept),
            has(
                Capability::PerformanceAttribution,
                self.profile_history(target).is_some_and(|history| history.current.is_some()),
            ),
            has(
                Capability::CrashAnalysis,
                self.crashes.lock().expect("crashes poisoned").contains_key(target),
            ),
            has(Capability::LoadTime, page),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    /// The names the reader's own code goes by in a file.
    pub(super) fn crates_called_yours(&self) -> Vec<String> {
        let sizes = self.sizes.lock().expect("sizes poisoned");
        let regions = sizes.values().filter_map(|sizes| sizes.current.as_ref());
        regions
            .flat_map(|attribution| &attribution.regions)
            .filter(|region| region.owner == Owner::Yours)
            .map(|region| region.name.clone())
            .collect()
    }
}

/// Whether a path is something to open this way, and not a project.
pub fn is_session(path: &Path) -> bool {
    path.is_file() && path.extension().is_some_and(|extension| extension == "json")
}

#[cfg(test)]
mod tests {
    use super::super::kept::{WRITTEN, Written};
    use super::*;
    use binmap_core::attribution::{Attribution, Region};
    use binmap_core::event::EngineEvent;
    use binmap_core::facade::{Engine, Request};
    use binmap_session::{SessionArtifact, TargetMetadata};

    fn a_session() -> SessionArtifact {
        let region = |name: &str, owner, bytes| Region {
            name: name.into(),
            owner,
            bytes,
            largest: Vec::new(),
            brought_in_by: Vec::new(),
        };
        SessionArtifact::new(TargetMetadata {
            id: "shop::till".into(),
            name: "till".into(),
            package: "shop".into(),
            family: TargetFamily::Rust,
            commit: Some("abc1234".into()),
            dirty: true,
            root: None,
        })
        .with_attribution(Some(Attribution {
            crates: Vec::new(),
            drivers: Vec::new(),
            regions: vec![region("till", Owner::Yours, 10), region("serde", Owner::Dependency, 5)],
            monomorphizations: Vec::new(),
            remarks: Vec::new(),
            delivered: None,
            files: None,
            attributed_bytes: 15,
            inferred_fraction: 0.0,
            generic_arguments_available: true,
        }))
    }

    fn sent(folder: &Path, artifact: &SessionArtifact) -> std::path::PathBuf {
        let path = folder.join("till.binmap.json");
        std::fs::write(&path, serde_json::to_string(artifact).unwrap()).unwrap();
        path
    }

    #[test]
    fn what_was_measured_is_there_and_nothing_can_be_run() {
        let folder = tempfile::tempdir().unwrap();
        let path = sent(folder.path(), &a_session());
        assert!(is_session(&path) && !is_session(folder.path()));
        let engine = BinmapEngine::open_shared(&path).unwrap();

        let targets = engine.targets().unwrap();
        assert_eq!(targets[0].id, "shop::till");
        let can: Vec<_> = targets[0].capabilities.iter().collect();
        assert_eq!(can, [Capability::SizeAttribution], "only what was answered");
        assert_eq!(engine.attribution("shop::till").unwrap().attributed_bytes, 15);
        let said = engine.shared().unwrap();
        assert!(said.contains("abc1234, with changes that were not committed"), "{said}");

        let silent: std::sync::Arc<dyn binmap_core::event::EventSink> = std::sync::Arc::new(Silent);
        let target = || "shop::till".to_string();
        for request in [Request::AttributeSize { target: target() }, Request::Undo] {
            assert!(engine.start(request, std::sync::Arc::clone(&silent)).is_err());
        }
        assert!(engine.export_session("shop::till").is_err());
        assert!(!engine.rebase("shop::till"));
        // The file is all there is, and it is as it was sent.
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 1);
    }

    struct Silent;
    impl binmap_core::event::EventSink for Silent {
        fn emit(&self, _: EngineEvent) {}
    }

    #[test]
    fn a_change_to_undo_is_never_taken_from_a_file() {
        // Undoing writes `before` into `manifest`. From a stranger, both are
        // whatever they liked.
        let folder = tempfile::tempdir().unwrap();
        let victim = folder.path().join("profile");
        std::fs::write(&victim, "mine").unwrap();
        let written = Written {
            manifest: victim.clone(),
            configuration: "o3".into(),
            before: "theirs".into(),
            after: "mine".into(),
        };
        let artifact = a_session().with_run(WRITTEN, WRITTEN, &written).unwrap();
        let engine = BinmapEngine::open_shared(&sent(folder.path(), &artifact)).unwrap();
        engine.set_trust_tier(binmap_core::config::TrustTier::Tune);
        assert_eq!(engine.undoable(), None);
        assert!(engine.undo().is_err());
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "mine");
    }

    #[test]
    fn what_is_not_a_session_says_so() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("package.json");
        std::fs::write(&path, r#"{ "name": "shop" }"#).unwrap();
        let error = BinmapEngine::open_shared(&path).err().unwrap().to_string();
        assert!(error.contains("package.json is not a session Binmap exported"), "{error}");

        let mut empty = a_session();
        empty.attribution = None;
        let error = BinmapEngine::open_shared(&sent(folder.path(), &empty)).err().unwrap();
        assert!(error.to_string().contains("nothing measured in it"), "{error}");
    }
}
