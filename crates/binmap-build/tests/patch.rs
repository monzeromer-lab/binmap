//! Changes to the source, tried on real crates with real cargo and git.

use binmap_build::engine::BinmapEngine;
use binmap_build::engine::patch::TriedPatch;
use binmap_core::config::ProjectConfig;
use binmap_core::event::{EngineEvent, RecordedEvents};
use binmap_core::evidence::ToolInvocation;
use binmap_core::facade::{Engine, Request};
use binmap_core::gate::{Gate, GateResult};
use binmap_core::{config::TrustTier, traits::Target};
use binmap_verify::GatePlan;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn corpus() -> PathBuf {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    here.ancestors().nth(2).expect("the workspace root").join("corpus")
}

fn try_on(root: &Path, kind: &str, patch: &Path) -> binmap_core::Result<TriedPatch> {
    let (engine, target) = open(root, kind)?;
    engine.try_patch(&target, patch)
}

fn open(root: &Path, kind: &str) -> binmap_core::Result<(BinmapEngine, Target)> {
    let cargo =
        |what: &str| ToolInvocation::new("cargo", [what, "--release", "--quiet", "--offline"]);
    let gates = GatePlan::new(cargo("build")).testing_with(cargo("test"));
    // Its benchmark would judge this machine, and what else is running on it.
    let engine = BinmapEngine::open_overriding(ProjectConfig::new(root), gates, |config| {
        config.benchmark = None;
    })?;
    let targets = engine.targets()?;
    let target = targets.iter().find(|target| target.kind == kind).expect("a target of this kind");
    let target = target.clone();
    Ok((engine, target))
}

/// How a run ended. They are short, and a minute is not.
fn wait(events: &RecordedEvents) -> EngineEvent {
    for _ in 0..6_000 {
        if let Some(last) = events.events().into_iter().find(EngineEvent::is_terminal) {
            return last;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("it never ended: {:?}", events.events());
}

/// One test, because one project is worked on by one run at a time.
#[test]
fn a_change_is_judged_by_what_it_does_and_never_made_to_the_project() {
    let stress = corpus().join("stress");
    let source = || std::fs::read(stress.join("src/lib.rs")).unwrap();
    let was = source();
    let tried = |name: &str| {
        try_on(&stress, "bin", &corpus().join("patches").join(format!("{name}.diff"))).unwrap()
    };

    let smaller = tried("smaller");
    assert!(smaller.report.passed(), "{:?}", smaller.report);
    assert_eq!(smaller.files, ["src/lib.rs"]);
    assert!(smaller.smaller_by().unwrap() > 1.0, "{smaller:?}");
    // The file it changes has an unsafe block, checked or said not to be.
    let miri = smaller.report.outcome(Gate::MiriClean).unwrap();
    assert_ne!(miri.detail, "no unsafe touched");

    assert_eq!(tried("breaks").report.rejected_by(), Some(Gate::TestsPass));
    assert_eq!(tried("fewer").report.rejected_by(), Some(Gate::TestsPass));
    // With colours always on, as CI has them, this once said "0 new".
    assert_eq!(tried("warns").report.rejected_by(), Some(Gate::NoNewWarnings));

    // The road the application takes: started, followed and asked about after.
    let (engine, target) = open(&stress, "bin").unwrap();
    let events = Arc::new(RecordedEvents::new());
    let patch = corpus().join("patches/smaller.diff");
    let request = Request::TryPatch { target: target.id.clone(), patch: patch.clone() };
    engine.start(request.clone(), events.clone()).unwrap();
    let ended = wait(&events);
    assert!(matches!(ended, EngineEvent::Finished { .. }), "{ended:?}");
    let tried = engine.tried_patch(&target.id).unwrap();
    assert_eq!(tried.after, smaller.after);
    assert_eq!(tried.by_hand, smaller.by_hand);
    assert!(tried.undo.is_none() && tried.was_tested());

    // Stopped at once, it leaves what it knew and no copy.
    let events = Arc::new(RecordedEvents::new());
    let (_, cancellation) = engine.start(request, events.clone()).unwrap();
    cancellation.cancel();
    let ended = wait(&events);
    assert!(matches!(ended, EngineEvent::Cancelled { .. }), "{ended:?}");
    assert!(engine.tried_patch(&target.id).is_some());

    assert_eq!(source(), was);
    assert!(!stress.join("target/binmap/patched").exists(), "the copy was left behind");
}

/// A package of two, with a patch beside it.
fn two_members(outside: bool) -> tempfile::TempDir {
    let folder = tempfile::tempdir().unwrap();
    let write = |name: &str, text: &str| {
        let path = folder.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    let package = |name: &str| format!("[package]\nname = \"{name}\"\nedition = \"2024\"\n");
    if !outside {
        write("Cargo.toml", "[workspace]\nresolver = \"3\"\nmembers = [\"app\", \"lib\"]\n");
    }
    write("app/Cargo.toml", &format!("{}[dependencies]\nlib.path = \"../lib\"\n", package("app")));
    write("app/src/main.rs", "fn main() {\n    println!(\"{}\", lib::said());\n}\n");
    write("lib/Cargo.toml", &package("lib"));
    write("lib/src/lib.rs", "pub fn said() -> &'static str {\n    \"one\"\n}\n");
    write(
        "change.diff",
        "--- a/lib/src/lib.rs\n+++ b/lib/src/lib.rs\n@@ -1,3 +1,3 @@\n \
         pub fn said() -> &'static str {\n-    \"one\"\n+    \"two\"\n }\n",
    );
    folder
}

#[test]
fn a_change_to_another_member_of_the_workspace_is_tried_with_it() {
    let folder = two_members(false);
    let tried =
        try_on(&folder.path().join("app"), "bin", &folder.path().join("change.diff")).unwrap();
    assert!(tried.report.passed(), "{:?}", tried.report);
    assert_eq!(tried.files, ["lib/src/lib.rs"]);
    let lib = std::fs::read_to_string(folder.path().join("lib/src/lib.rs")).unwrap();
    assert!(lib.contains("one"));
}

/// Only ever on a folder made for the test and thrown away after it.
#[test]
fn a_change_is_made_only_where_it_passed_and_both_the_user_and_the_project_allow_it() {
    let folder = two_members(false);
    let (top, patch) = (folder.path(), folder.path().join("change.diff"));
    let app = top.join("app");
    let source = top.join("lib/src/lib.rs");
    let holds = |text: &str| std::fs::read_to_string(&source).unwrap().contains(text);
    let make = |tier: TrustTier| {
        let (engine, target) = open(&app, "bin")?;
        engine.set_trust_tier(tier);
        engine.make_patch(&target, &patch)
    };

    let error = make(TrustTier::Tune).unwrap_err().to_string();
    assert!(error.contains("Autonomous"), "{error}");
    let error = make(TrustTier::Autonomous).unwrap_err().to_string();
    assert!(error.contains("allow_source_patches"), "{error}");
    std::fs::write(app.join("binmap.toml"), "allow_source_patches = true\n").unwrap();

    // It has no tests, so passing says only that it builds.
    let untested = make(TrustTier::Autonomous).unwrap();
    let tests = &untested.report.outcome(Gate::TestsPass).unwrap().result;
    assert!(matches!(tests, GateResult::Skipped { .. }), "{tests:?}");
    assert!(untested.undo.is_none() && holds("one"));

    let test = |wanted: &str| {
        let text = format!(
            "fn main() {{\n    println!(\"{{}}\", lib::said());\n}}\n\n#[test]\nfn says() {{\n    \
             assert!(lib::said().len() == 3 && {wanted});\n}}\n"
        );
        std::fs::write(app.join("src/main.rs"), text).unwrap();
    };
    test("lib::said() == \"one\"");
    let broken = make(TrustTier::Autonomous).unwrap();
    assert_eq!(broken.report.rejected_by(), Some(Gate::TestsPass));
    assert!(broken.undo.is_none() && holds("one"));

    test("true");
    let undo = make(TrustTier::Autonomous).unwrap().undo.expect("it passed, so it was made");
    assert!(holds("two"));
    let undone = std::process::Command::new("sh").args(["-c", &undo]).status().unwrap();
    assert!(undone.success() && holds("one"), "{undo}");
}

#[test]
fn a_project_built_from_outside_itself_is_refused() {
    let folder = two_members(true);
    let error =
        try_on(&folder.path().join("app"), "bin", &folder.path().join("change.diff")).unwrap_err();
    assert!(error.to_string().contains("outside this project"), "{error}");
}
