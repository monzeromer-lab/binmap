//! Changes to the source, tried on real crates with real cargo and git.

use binmap_build::engine::BinmapEngine;
use binmap_build::engine::patch::TriedPatch;
use binmap_core::config::ProjectConfig;
use binmap_core::evidence::ToolInvocation;
use binmap_core::facade::Engine;
use binmap_core::gate::Gate;
use binmap_verify::GatePlan;
use std::path::{Path, PathBuf};

fn corpus() -> PathBuf {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    here.ancestors().nth(2).expect("the workspace root").join("corpus")
}

fn try_on(root: &Path, kind: &str, patch: &Path) -> binmap_core::Result<TriedPatch> {
    let cargo =
        |what: &str| ToolInvocation::new("cargo", [what, "--release", "--quiet", "--offline"]);
    let gates = GatePlan::new(cargo("build")).testing_with(cargo("test"));
    // Its benchmark would judge this machine, and what else is running on it.
    let engine = BinmapEngine::open_overriding(ProjectConfig::new(root), gates, |config| {
        config.benchmark = None;
    })?;
    let targets = engine.targets()?;
    let target = targets.iter().find(|target| target.kind == kind).expect("a target of this kind");
    engine.try_patch(target, patch)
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

#[test]
fn a_project_built_from_outside_itself_is_refused() {
    let folder = two_members(true);
    let error =
        try_on(&folder.path().join("app"), "bin", &folder.path().join("change.diff")).unwrap_err();
    assert!(error.to_string().contains("outside this project"), "{error}");
}
