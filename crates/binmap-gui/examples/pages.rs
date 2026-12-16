//! One page in a window, with results nobody measured.
//!
//!     cargo run -p binmap-gui --example pages -- map
//!
//! `scripts/pictures.sh` draws each of them and compares it with the one that
//! was kept. With no name, or a wrong one, it lists them.

use binmap_core::Capability;
use binmap_core::attribution::Owner;
use binmap_core::crash::{FrameConfidence, StackEntry};
use binmap_core::facade::ProbeStatus;
use binmap_core::gate::GateResult;
use binmap_core::worklist::Question;
use binmap_gui::control::Control;
use binmap_gui::state::{Action, AtKeys, Change, Overlay, Place};
use binmap_gui::testing::{ScriptedEngine, crash, load, replay, tried};
use std::process::ExitCode;
use std::sync::Arc;

const PAGES: [&str; 13] = [
    "summary", "map", "settings", "bundle", "crash", "replay", "load", "machine", "log", "ask",
    "keys", "find", "change",
];

const EVERYTHING: &[Capability] = &[
    Capability::ConfigurationSweep,
    Capability::SizeAttribution,
    Capability::PerformanceAttribution,
    Capability::CrashAnalysis,
    Capability::ReplayDebugging,
    Capability::LoadTime,
    Capability::SourceChange,
];

fn call(function: &str, file: &str, line: u32, confidence: FrameConfidence) -> StackEntry {
    StackEntry {
        frame: 0,
        address: 0x1000,
        variables: Vec::new(),
        function: Some(function.into()),
        file: Some(file.into()),
        line: Some(line),
        module: None,
        inlined: false,
        confidence,
    }
}

fn measured() -> Control {
    let now = [
        ("app", Owner::Yours, 412_000),
        ("std", Owner::Std, 301_000),
        ("regex", Owner::Dependency, 248_000),
        ("serde_json", Owner::Dependency, 96_000),
        ("clap", Owner::Dependency, 171_000),
    ];
    let before = now.map(|(name, owner, bytes)| (name, owner, bytes - bytes / 9));
    let engine = ScriptedEngine::new()
        .with_target("app::app", "bin", EVERYTHING)
        .with_probe("cargo", ProbeStatus::Present)
        .with_probe("bloaty", ProbeStatus::Missing)
        .with_sizes(&now)
        .with_earlier_sizes(&before)
        .with_sweep("app::app", 4, 2)
        .with_core("/app/core.7")
        .finding_crash(crash(vec![
            call("app::parse", "src/parse.rs", 4, FrameConfidence::Certain),
            call("app::run", "src/main.rs", 12, FrameConfidence::Certain),
            call("std::rt::lang_start", "/rustc/std/src/rt.rs", 205, FrameConfidence::Certain),
        ]))
        .finding_load(load())
        .finding_cause(replay())
        .finishing();
    Control::new(Arc::new(engine), "app")
}

/// The settings of a page that webpack builds, whose command is long.
fn bundle() -> Control {
    let can = [Capability::SizeAttribution, Capability::ConfigurationSweep];
    let engine = ScriptedEngine::new()
        .with_target("web::shop", "bundle", &can)
        .with_sizes(&[("src/index.js", Owner::Yours, 41_000)])
        .with_page_sweep_by_hand(
            "web::shop",
            "BROWSERSLIST='chrome >= 94, edge >= 94, firefox >= 93, safari >= 16.4, ios_saf >= \
             16.4' NODE_ENV=production webpack --config webpack/production.js --devtool=source-map",
        )
        .finishing();
    let mut control = Control::new(Arc::new(engine), "shop");
    control.act(Action::Go(Place::Settings));
    control.act(Action::Configuration("build-1".into()));
    control
}

/// Wait for what the window itself would wait for.
fn settle(control: &mut Control) {
    for _ in 0..200 {
        control.drain();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

fn page(name: &str) -> Control {
    let mut control = if name == "bundle" { bundle() } else { measured() };
    let go = |control: &mut Control, place| drop(control.act(Action::Go(place)));
    match name {
        "map" => go(&mut control, Place::Map),
        "settings" => go(&mut control, Place::Settings),
        "change" => {
            let text = include_str!("../../../corpus/patches/smaller.diff").to_string();
            control.state.change = Some(Change { path: "/app/smaller.diff".into(), text });
            control.state.change_did = Some(tried(Some(467_776), GateResult::Passed));
            go(&mut control, Place::Change);
        }
        "machine" => go(&mut control, Place::Machine),
        "log" => go(&mut control, Place::Log),
        "crash" | "replay" => {
            control.act(Action::CheckCrash("/app/core.7".into()));
            settle(&mut control);
            if name == "replay" {
                control.act(Action::Record);
                settle(&mut control);
            }
            go(&mut control, Place::Case("crash".into()));
        }
        "load" => {
            control.act(Action::Check(Question::Load));
            settle(&mut control);
            let found = control.state.list.cases.iter().find(|case| case.id.contains("load"));
            let id = found.expect("a slow page is on the list").id.clone();
            go(&mut control, Place::Case(id));
        }
        "ask" => drop(control.act(Action::ToggleAsk)),
        "keys" => drop(control.act(Action::Open(Overlay::Keys(AtKeys::List)))),
        "find" => drop(control.act(Action::Open(Overlay::Find { query: "go".into(), index: 0 }))),
        _ => {}
    }
    settle(&mut control);
    control.state.notice = None;
    control
}

fn main() -> ExitCode {
    let name = std::env::args().nth(1).unwrap_or_default();
    if !PAGES.contains(&name.as_str()) {
        println!("{}", PAGES.join("\n"));
        return if name.is_empty() { ExitCode::SUCCESS } else { ExitCode::FAILURE };
    }
    binmap_gui::app::show(page(&name));
    ExitCode::SUCCESS
}
