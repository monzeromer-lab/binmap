//! One page in a window, with results nobody measured.
//!
//!     cargo run -p binmap-gui --example pages -- map
//!
//! `scripts/pictures.sh` draws each of them and compares it with the one that
//! was kept. With no name, or a wrong one, it lists them.

use binmap_core::Capability;
use binmap_core::attribution::{Owner, Remark};
use binmap_core::crash::{FrameConfidence, Held, Instruction, StackEntry, Variable};
use binmap_core::facade::ProbeStatus;
use binmap_core::gate::GateResult;
use binmap_core::worklist::Question;
use binmap_gui::control::Control;
use binmap_gui::state::{Action, AtKeys, Change, Overlay, Place, Progress};
use binmap_gui::testing::{ScriptedEngine, Way, crash, load, replay, tried};
use std::process::ExitCode;
use std::sync::Arc;

const PAGES: [&str; 27] = [
    "summary",
    "map",
    "settings",
    "bundle",
    "crash",
    "replay",
    "load",
    "machine",
    "log",
    "ask",
    "keys",
    "find",
    "change",
    "empty",
    "running",
    "refused",
    "change-fails",
    "csharp",
    "csharp-case",
    "csharp-settings",
    "csharp-list",
    "csharp-crash",
    "small-summary",
    "small-map",
    "small-settings",
    "small-crash",
    "small-change-fails",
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
        yours: None,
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

/// What a call held: one value that was saved, one that was worked out, and
/// one that is gone.
fn holding() -> Vec<Variable> {
    let one = |name: &str, kind: &str, held| Variable {
        name: name.into(),
        kind: kind.into(),
        argument: true,
        held,
    };
    let step = |address, text: &str| Instruction { address, text: text.into(), here: false };
    vec![
        one("pointer", "*const u64", Held::Value("null".into())),
        one(
            "price",
            "f64",
            Held::WorkedOut {
                value: "2.5".into(),
                how: "app::run passed it in xmm0".into(),
                from: vec![
                    step(0x15274, "mov rax, 0x4004000000000000"),
                    step(0x1527e, "mov qword [rsp + 0x40], rax"),
                    step(0x152a9, "movsd xmm0, qword [rsp + 0x40]"),
                ],
            },
        ),
        one("flag", "bool", Held::OptimisedAway),
    ]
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
            StackEntry {
                yours: None,
                variables: holding(),
                ..call("app::parse", "src/parse.rs", 4, FrameConfidence::Certain)
            },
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

/// A C# program, with the sizes of the one in `corpus/dotnet/published`.
fn csharp() -> Control {
    let debug = Remark {
        id: "debug-files".into(),
        title: "Debug files ship with it".into(),
        detail: "The program runs without its 2 debug files. Publishing with -p:DebugType=none \
                 leaves out those of your own projects."
            .into(),
        cost: "Errors no longer say which file and line they came from.".into(),
        saves_at_most: 22_200,
        rule: "debug-files-are-published".into(),
        area: Some("debug files".into()),
    };
    let sizes = [
        ("what starts it", Owner::Compiler, 80_506),
        ("debug files", Owner::Compiler, 22_200),
        ("Phrases", Owner::Dependency, 19_776),
        ("Shop", Owner::Yours, 10_752),
        ("Prices", Owner::Yours, 4_608),
        ("stock.json", Owner::Yours, 29),
    ];
    let can = [
        Capability::SizeAttribution,
        Capability::DeploymentSize,
        Capability::PerformanceAttribution,
        Capability::CrashAnalysis,
    ];
    let engine = ScriptedEngine::new()
        .with_target("Shop.csproj::Shop", "C# program", &can)
        .with_folder(&sizes, 13, debug)
        .finishing();
    Control::new(Arc::new(engine), "shop")
}

/// Ways to publish one that carries .NET with it today. The figures are those
/// of `corpus/dotnet/odd`.
fn ways() -> Control {
    const WARNED: &str = "4 places that may stop working. The first is IL3050 [AOT] in \
                          Loader.Plugins.ListOf(Type): Using member \
                          'System.Type.MakeGenericType(Type[])' which has \
                          'RequiresDynamicCodeAttribute' can break functionality when AOT compiling.";
    const NATIVE: &str = "It cannot make or load code while it runs, and reflection finds only \
                          what was kept. Some libraries do not work like this.";
    const ONE: &str = "Code that looks for a file beside its assembly does not find it.";
    let ways = [
        Way {
            settings: &[("publish", "self-contained")],
            size: Some(82_700_733),
            seconds: 4,
            ..Way::default()
        },
        Way {
            settings: &[("publish", "framework-dependent")],
            size: Some(99_402),
            seconds: 3,
            flags: "--no-self-contained",
            gives_up: &["It needs .NET installed on the machine that runs it."],
            wrong: None,
        },
        Way {
            settings: &[("publish", "single-file")],
            size: Some(73_693_798),
            seconds: 4,
            flags: "-r linux-x64 -p:PublishSingleFile=true",
            gives_up: &[ONE],
            wrong: None,
        },
        Way {
            settings: &[("publish", "trimmed")],
            size: Some(24_172_696),
            seconds: 9,
            flags: "-r linux-x64 -p:PublishTrimmed=true",
            gives_up: &["Code that nothing seems to use is left out. Reflection is where that \
                         goes wrong, and only when the program runs."],
            wrong: Some(
                "2 places that may stop working. The first is IL2057 [trim] at \
                         Program.cs:5: Unrecognized value passed to the parameter 'typeName'.",
            ),
        },
        Way {
            settings: &[("publish", "ReadyToRun")],
            size: Some(82_703_801),
            seconds: 3,
            flags: "-r linux-x64 -p:PublishReadyToRun=true",
            gives_up: &["Your assemblies have machine code as well as their own."],
            wrong: None,
        },
        Way {
            settings: &[("publish", "NativeAOT")],
            size: Some(6_960_048),
            seconds: 8,
            flags: "-r linux-x64 -p:PublishAot=true",
            gives_up: &[NATIVE],
            wrong: Some(WARNED),
        },
        Way {
            settings: &[("publish", "NativeAOT"), ("StackTraceSupport", "false")],
            flags: "-r linux-x64 -p:PublishAot=true -p:StackTraceSupport=false",
            wrong: Some("it needs packages that are not on this computer"),
            ..Way::default()
        },
    ];
    let can =
        [Capability::SizeAttribution, Capability::DeploymentSize, Capability::ConfigurationSweep];
    let engine = ScriptedEngine::new()
        .with_target("cs::Odd", "C# program", &can)
        .with_publish_sweep("cs::Odd", &ways)
        .finishing();
    Control::new(Arc::new(engine), "odd")
}

/// A program nobody has measured yet.
fn empty() -> Control {
    let engine = ScriptedEngine::new().with_target("app::app", "bin", EVERYTHING);
    Control::new(Arc::new(engine), "app")
}

/// Wait for what the window itself would wait for.
fn settle(control: &mut Control) {
    for _ in 0..200 {
        control.drain();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

fn page(name: &str) -> Control {
    let mut control = match name {
        "bundle" => bundle(),
        "csharp" | "csharp-case" | "csharp-crash" => csharp(),
        "csharp-settings" | "csharp-list" => ways(),
        "empty" => empty(),
        _ => measured(),
    };
    let go = |control: &mut Control, place| drop(control.act(Action::Go(place)));
    match name {
        "csharp-case" => go(&mut control, Place::Case("weight-debug-files".into())),
        "csharp-crash" => drop(control.act(Action::Check(Question::Crash))),
        "map" => go(&mut control, Place::Map),
        "settings" | "csharp-settings" => go(&mut control, Place::Settings),
        "change" => {
            let text = include_str!("../../../corpus/patches/smaller.diff").to_string();
            control.state.change = Some(Change { path: "/app/smaller.diff".into(), text });
            control.state.change_did = Some(tried(Some(467_776), GateResult::Passed));
            go(&mut control, Place::Change);
        }
        "change-fails" => {
            // Long lines, and a character that would hide what follows it.
            let text = format!(
                "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,2 +1,2 @@\n-    old();\n+    {}\n \
                 // \u{202e}the end\n",
                "a_call_with_a_long_name(and, several, arguments); ".repeat(6)
            );
            control.state.change = Some(Change { path: "/app/smaller.diff".into(), text });
            control.state.change_did = Some(tried(Some(467_776), GateResult::Failed));
            go(&mut control, Place::Change);
        }
        "running" => {
            control.state.progress = Some(Progress {
                title: "Trying other build settings".into(),
                completed: 12,
                total: Some(96),
                message: "opt-level=z lto=fat codegen-units=1 panic=abort strip=symbols".into(),
                stopping: false,
                keeps: true,
            });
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
    if name == "refused" {
        control.state.warn(
            "a copy of this project does not build even without the change, so the change cannot \
             be judged. error[E0432]: unresolved import `crate::generated`",
        );
    }
    control
}

fn main() -> ExitCode {
    let name = std::env::args().nth(1).unwrap_or_default();
    if !PAGES.contains(&name.as_str()) {
        println!("{}", PAGES.join("\n"));
        return if name.is_empty() { ExitCode::SUCCESS } else { ExitCode::FAILURE };
    }
    let (small, of) = match name.strip_prefix("small-") {
        Some(of) => (true, of),
        None => (false, name.as_str()),
    };
    binmap_gui::app::show(page(of), small);
    ExitCode::SUCCESS
}
