//! A C# project through the engine, as the application opens it.

use binmap_build::BinmapEngine;
use binmap_core::Capability;
use binmap_core::config::ProjectConfig;
use binmap_core::event::{EngineEvent, EventSink};
use binmap_core::evidence::ToolInvocation;
use binmap_core::facade::{Engine, Request};
use binmap_verify::GatePlan;
use std::path::Path;
use std::sync::{Arc, Mutex, mpsc};

struct Sink(Mutex<mpsc::Sender<EngineEvent>>);

impl EventSink for Sink {
    fn emit(&self, event: EngineEvent) {
        let _ = self.0.lock().unwrap().send(event);
    }
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let to = to.join(entry.file_name());
        match entry.path().is_dir() {
            true => copy(&entry.path(), &to),
            false => drop(std::fs::copy(entry.path(), to).unwrap()),
        }
    }
}

/// How measuring its size ended.
fn measure(engine: &BinmapEngine) -> Result<String, String> {
    let (sender, events) = mpsc::channel();
    let request = Request::AttributeSize { target: "cs::App".into() };
    engine.start(request, Arc::new(Sink(Mutex::new(sender)))).unwrap();
    events
        .iter()
        .find_map(|event| match event {
            EngineEvent::Finished { summary, .. } => Some(Ok(summary)),
            EngineEvent::Failed { error, .. } => Some(Err(error)),
            _ => None,
        })
        .unwrap()
}

#[test]
fn a_csharp_project_opens_is_measured_and_is_remembered() {
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus/dotnet");
    let root = tempfile::tempdir().unwrap();
    copy(&corpus.join("shop"), root.path());
    let bin = root.path().join("App/bin");
    let _ = std::fs::remove_dir_all(&bin);

    let open = || {
        let gates = GatePlan::new(ToolInvocation::new("sh", ["-c", "true"]));
        BinmapEngine::open(ProjectConfig::new(root.path()), gates).unwrap()
    };
    let engine = open();
    let targets = engine.targets().unwrap();
    assert_eq!(targets.len(), 1);
    assert!(targets[0].capabilities.is_read_as_built());
    assert!(targets[0].capabilities.has(Capability::ConfigurationSweep));
    let noise = Request::NoiseFloor { target: "cs::App".into() };
    let (sender, _) = mpsc::channel();
    assert!(engine.start(noise, Arc::new(Sink(Mutex::new(sender)))).is_err());
    assert!(measure(&engine).unwrap_err().contains("has not been published"));

    // Published while it is open.
    copy(&corpus.join("published"), &bin.join("Release/net10.0/publish"));
    let summary = measure(&engine).unwrap();
    assert!(summary.ends_with("in 13 files, from App/bin/Release/net10.0/publish"), "{summary}");
    let found = engine.attribution("cs::App").unwrap();
    drop(engine);
    let again = open();
    assert_eq!(again.restore_session("cs::App").unwrap(), 1);
    assert_eq!(again.attribution("cs::App"), Some(found.clone()));

    // Somebody else gets it as a file, and not the project.
    let sent = root.path().join("sent.json");
    again.export(&again.targets().unwrap()[0], &sent).unwrap();
    let theirs = BinmapEngine::open_shared(&sent).unwrap();
    let target = &theirs.targets().unwrap()[0];
    assert!(target.capabilities.is_read_as_built() && !target.capabilities.is_a_page());
    assert_eq!(theirs.attribution(&target.id).unwrap().files, Some(13));
    // What is kept is where the SDK keeps what can be thrown away.
    assert!(!root.path().join("target").exists());
}
