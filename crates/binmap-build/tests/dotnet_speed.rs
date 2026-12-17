//! What a C# program spends its time on, against its own clock.
//!
//! These need a program that was published, so they are run by name, with
//! `BINMAP_BUSY` as a folder that has `corpus/dotnet/busy/App` published in it.

use binmap_build::BinmapEngine;
use binmap_core::config::ProjectConfig;
use binmap_core::event::{EngineEvent, EventSink};
use binmap_core::evidence::ToolInvocation;
use binmap_core::facade::{Engine, Request};
use binmap_core::profile::ProfileReport;
use binmap_verify::GatePlan;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};

struct Sink(Mutex<mpsc::Sender<EngineEvent>>);

impl EventSink for Sink {
    fn emit(&self, event: EngineEvent) {
        let _ = self.0.lock().unwrap().send(event);
    }
}

fn busy() -> PathBuf {
    std::env::var_os("BINMAP_BUSY").expect("BINMAP_BUSY says where it is").into()
}

fn profiled(arguments: &[&str], seconds: u32) -> ProfileReport {
    let mut config = ProjectConfig::new(busy());
    config.perf.arguments = arguments.iter().map(|one| one.to_string()).collect();
    config.perf.seconds = seconds;
    let gates = GatePlan::new(ToolInvocation::new("sh", ["-c", "true"]));
    let engine = BinmapEngine::open(config, gates).unwrap();
    let target = engine.targets().unwrap().remove(0).id;
    let (sender, events) = mpsc::channel();
    let request = Request::Profile { target: target.clone() };
    engine.start(request, Arc::new(Sink(Mutex::new(sender)))).unwrap();
    for event in events.iter() {
        match event {
            EngineEvent::Finished { .. } => return engine.profile(&target).unwrap(),
            EngineEvent::Failed { error, .. } => panic!("{error}"),
            _ => {}
        }
    }
    panic!("it never ended")
}

#[test]
#[ignore = "needs BINMAP_BUSY"]
fn each_kind_of_work_takes_the_share_its_own_clock_says() {
    let report = profiled(&["12", "own.txt"], 40);
    let own = std::fs::read_to_string(busy().join("own.txt")).unwrap();
    let total = |name: &str| {
        let hot = report.hot.iter().find(|hot| hot.function == name);
        hot.unwrap_or_else(|| panic!("{name} is not there")).total_samples as f64
    };
    // Part of the last one is waiting for another thread, which no processor
    // time is spent on.
    let (names, spent): (Vec<_>, Vec<f64>) = own
        .lines()
        .filter_map(|line| line.split_once(' '))
        .filter(|(name, _)| *name != "Busy.Work.Later")
        .map(|(name, spent)| (name, spent.parse::<f64>().unwrap()))
        .unzip();
    assert_eq!(names.len(), 5);
    let (all, samples) =
        (spent.iter().sum::<f64>(), names.iter().map(|name| total(name)).sum::<f64>());
    for (name, spent) in names.iter().zip(&spent) {
        let (ours, theirs) = (total(name) / samples, spent / all);
        println!("{name}: {:.1}% by Binmap, {:.1}% by its own clock", ours * 100.0, theirs * 100.0);
        assert!((ours - theirs).abs() < 0.05, "{name}");
    }

    // The one too short to have a frame is under who called it, and nowhere
    // else. Two do, and one of those calls itself.
    let callers: Vec<&str> = report
        .physical
        .iter()
        .enumerate()
        .filter(|(_, frame)| frame.function == "Busy.Work.Step")
        .filter_map(|(at, frame)| {
            let above = report.physical[..at].iter().rev().find(|one| one.depth + 1 == frame.depth);
            above.map(|one| one.function.as_str())
        })
        .collect();
    assert!(callers.contains(&"Busy.Work.Tiny"), "{callers:?}");
    assert!(
        callers
            .iter()
            .all(|one| ["Busy.Work.Tiny", "Busy.Work.Deep", "Busy.Work.Throw"].contains(one)),
        "{callers:?}"
    );
    // What runs later is on another thread, under its own name.
    assert!(total("Busy.Work.Later") > 0.0 && total("Busy.Work.Bit") > 0.0);

    // Compiled before or as it ran, each says where it came from.
    let lines = report.unmeasured.iter().find(|one| one.metric.starts_with("Lines"));
    assert!(lines.is_none(), "{lines:?}");

    // Which of them are worth showing is another matter on another computer.
    let mut shown = 0;
    for (name, has) in [
        ("Busy.Work.Step", "static int Step("),
        ("Busy.Work.Bit", "sum = sum * 31 + i"),
        ("Busy.Work.Tiny", "sum = Step(sum, i)"),
    ] {
        let Some(listing) = report.listings.iter().find(|one| one.function == name) else {
            continue;
        };
        assert!(listing.file.ends_with("App/Program.cs"), "{}", listing.file);
        let line = listing.lines.iter().max_by_key(|line| line.samples).unwrap();
        assert!(line.text.contains(has), "{name}: {line:?}");
        shown += 1;
    }
    assert!(shown > 0, "{:?}", report.listings);
}

#[test]
#[ignore = "needs BINMAP_BUSY"]
fn one_that_goes_on_is_asked_before_it_is_ended() {
    let report = profiled(&["60"], 3);
    assert!(!report.exited, "{}", report.describe());
    // Of the framework's own, which it only says at the end or when asked.
    assert!(report.hot.iter().any(|hot| hot.function == "System.String.SplitInternal"));
    assert!(report.share(report.unresolved_samples) < 0.01);
}
