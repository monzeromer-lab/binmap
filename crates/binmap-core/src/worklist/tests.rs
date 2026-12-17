use super::*;
use crate::attribution::{Group as Bytes, Monomorphization};
use crate::crash::Grounding;
use crate::crash::{FrameConfidence, StackEntry};
use crate::event::RunId;
use crate::gate::{GateOutcome, VerificationReport};
use crate::load::{Network, PhaseTime, Spread};
use crate::profile::{Change, Comparison, HotFunction};
use crate::replay::{Moment, MomentKind, Origin, ReplayReport};

fn everything() -> Capabilities {
    [
        Capability::SizeAttribution,
        Capability::ConfigurationSweep,
        Capability::PerformanceAttribution,
        Capability::CrashAnalysis,
    ]
    .into_iter()
    .collect()
}

fn built(id: &str, bytes: u64, tests: GateResult) -> Measurement {
    Measurement {
        id: id.into(),
        flags: id.into(),
        settings: vec![("panic".into(), if id == "abort" { "abort" } else { "unwind" }.into())],
        size_bytes: Some(bytes),
        size_delta: Some(bytes as i64 - 1_000_000),
        runtime_nanos: None,
        build_time_nanos: None,
        gates: VerificationReport {
            candidate: id.into(),
            outcomes: vec![GateOutcome::new(Gate::TestsPass, tests, "failures:\n  one")],
        },
        on_frontier: false,
        built: true,
        gives_up: Vec::new(),
        by_hand: None,
    }
}

fn sweep(measured: Vec<Measurement>) -> SweepSummary {
    SweepSummary {
        run: RunId("r".into()),
        target: "app::app".into(),
        baseline_bytes: Some(1_000_000),
        noise_floor: None,
        noise_floor_samples: 0,
        measured,
        complete: true,
        product: Default::default(),
    }
}

fn attribution(crates: &[(&str, u64)]) -> Attribution {
    Attribution {
        crates: crates
            .iter()
            .map(|(key, bytes)| Bytes {
                key: (*key).into(),
                bytes: *bytes,
                symbols: 1,
                examples: Vec::new(),
            })
            .collect(),
        drivers: Vec::new(),
        regions: Vec::new(),
        monomorphizations: Vec::new(),
        remarks: Vec::new(),
        delivered: None,
        files: None,
        attributed_bytes: crates.iter().map(|(_, bytes)| bytes).sum(),
        inferred_fraction: 0.0,
        generic_arguments_available: true,
    }
}

fn profile(basis: Basis, before: u64, after: u64) -> ProfileReport {
    ProfileReport {
        target: "app::app".into(),
        command: "app".into(),
        build: "release".into(),
        taken_unix: 0,
        commit: None,
        samples: 1_000 + after - before,
        waiting_samples: 0,
        threads: 1,
        interval_micros: 5_000,
        duration_millis: 5_000,
        exited: basis == Basis::Time,
        unresolved_samples: 0,
        hot: vec![HotFunction {
            function: "app::hot".into(),
            owner: "app::hot".into(),
            file: None,
            line: None,
            self_samples: after,
            total_samples: after,
            inlined: false,
            yours: true,
        }],
        owners: vec![("app::hot".into(), after)],
        logical: Vec::new(),
        physical: Vec::new(),
        listings: Vec::new(),
        unmeasured: Vec::new(),
        comparison: Some(Comparison {
            basis,
            baseline_taken_unix: 0,
            baseline_commit: None,
            baseline_samples: 1_000,
            changes: vec![Change {
                function: "app::hot".into(),
                before,
                after,
                significant_delta: Some(after as i64 - before as i64),
            }],
        }),
    }
}

fn crash() -> CrashReport {
    CrashReport {
        title: "Null pointer read".into(),
        what_to_look_at: "The pointer loaded on the first line of yours.".into(),
        entries: Vec::new(),
        provenance: Grounding {
            binary_matches: true,
            correspondence: "The build ids match.".into(),
            bias_corroborated: true,
            resolved: 0,
            total: 0,
            no_lines_because: None,
            incomplete_because: None,
        },
        pid: 7,
        signal: 11,
        ran: Vec::new(),
        said: None,
        records_variables: None,
        code: Vec::new(),
        no_code: None,
    }
}

fn recording(crashed_at: u32) -> ReplayReport {
    let moment = |at, kind, line| Moment {
        at,
        kind,
        value: "64".into(),
        function: "app::run".into(),
        file: "src/main.rs".into(),
        line,
        variables: Vec::new(),
    };
    ReplayReport {
        target: "app".into(),
        command: "app".into(),
        recorder: "gdb 17.1".into(),
        ended: "a panic".into(),
        instructions: 900,
        moments: vec![
            moment(100, MomentKind::Written, 4),
            moment(900, MomentKind::Crashed, crashed_at),
        ],
        origin: Origin::Constant,
        steps: Vec::new(),
        watched: None,
    }
}

fn page_load() -> LoadReport {
    let at = |median: f64| Spread { median, low: median * 0.95, high: median * 1.05 };
    let part = |phase, median| PhaseTime { phase, time: at(median) };
    LoadReport {
        page: "/".into(),
        stand_in: None,
        browser: "Chrome".into(),
        network: Network::Slow4g,
        cpu: 4.0,
        loads: 9,
        until: at(2_000.0),
        shows_content: true,
        phases: vec![
            part(Phase::Download, 800.0),
            part(Phase::CompileScript, 300.0),
            part(Phase::RunScript, 700.0),
            part(Phase::Layout, 200.0),
        ],
        files: Vec::new(),
        elsewhere: Vec::new(),
        limit_ms: None,
    }
}

#[test]
fn script_is_one_part_of_a_load_however_many_it_is_shown_as() {
    let load = page_load();
    let readings = Readings { load: Some(&load), ..Readings::default() };
    let list = Worklist::read(&readings, &everything());
    let case = list.case("load").unwrap();
    // Neither compiling nor running is the largest. Together they are.
    assert_eq!(case.title, "JavaScript is half of the load time");
    assert_eq!((case.figure.as_str(), &case.proof), ("2.00 s", &Proof::Measured));
    assert!(case.unit.ends_with("±100 ms"), "{}", case.unit);
    assert_eq!(list.headline, "2.00 s to load the page");
    assert!(!case.facts.iter().any(|fact| fact.statement.contains("limit")));
}

#[test]
fn a_panic_is_listed_by_what_it_said_and_a_long_one_is_cut() {
    let mut crash = crash();
    crash.title = format!("panicked: order 42 was not saved\n{}", "detail ".repeat(40));
    crash.said = Some("the only text there".into());
    let readings = Readings { crash: Some(&crash), ..Readings::default() };
    let case = Worklist::read(&readings, &everything()).cases.remove(0);
    assert_eq!(case.title, "Panicked: order 42 was not saved…");
    let whole = case.facts.iter().find(|fact| fact.statement.contains("detail detail"));
    assert_eq!(whole.unwrap().provenance.label(), "Derived");
}

#[test]
fn a_recording_adds_its_answer_and_says_when_it_is_of_another_crash() {
    let mut crash = crash();
    crash.entries.push(StackEntry {
        yours: None,
        frame: 0,
        address: 0x1000,
        variables: Vec::new(),
        function: Some("app::run".into()),
        file: Some("src/main.rs".into()),
        line: Some(12),
        module: None,
        inlined: false,
        confidence: FrameConfidence::Certain,
    });
    let own = ["app".to_string()];
    let says = |replay: &ReplayReport| {
        let readings = Readings {
            crash: Some(&crash),
            replay: Some(replay),
            own: &own,
            ..Readings::default()
        };
        let list = Worklist::read(&readings, &everything());
        list.cases[0].facts.iter().map(|fact| fact.statement.clone()).collect::<Vec<_>>().join("\n")
    };
    let same = says(&recording(12));
    assert!(same.contains("was set in src/main.rs:4"), "{same}");
    assert!(!same.contains("different crash"), "{same}");
    assert!(says(&recording(30)).contains("different crash"));
}

#[test]
fn a_crash_outranks_a_slowdown_which_outranks_a_saving() {
    let (crash, profile) = (crash(), profile(Basis::Time, 200, 500));
    let sweep = sweep(vec![built("small", 600_000, GateResult::Passed)]);
    let list = Worklist::read(
        &Readings {
            crash: Some(&crash),
            profile: Some(&profile),
            sweep: Some(&sweep),
            ..Readings::default()
        },
        &everything(),
    );
    let groups: Vec<Group> = list.cases.iter().map(|case| case.group).collect();
    assert_eq!(groups, [Group::Broken, Group::Slower, Group::Better]);
    assert_eq!(list.headline, "One crash, one slowdown and 400 kB to save");
    assert_eq!(list.open(), 3);
}

#[test]
fn every_entry_names_a_cost_and_a_reason() {
    let (crash, profile) = (crash(), profile(Basis::Share, 200, 500));
    let sweep = sweep(vec![
        built("small", 600_000, GateResult::Passed),
        built("abort", 500_000, GateResult::Failed),
    ]);
    let mut bytes = attribution(&[("app", 900_000)]);
    bytes.monomorphizations.push(Monomorphization {
        generic_path: "app::dispatch".into(),
        total_bytes: 90_000,
        instantiations: 3,
        arguments: vec![("A".into(), 30_000)],
    });
    let own = ["app".to_string()];
    let readings = Readings {
        crash: Some(&crash),
        profile: Some(&profile),
        sweep: Some(&sweep),
        attribution: Some(&bytes),
        own: &own,
        ..Readings::default()
    };
    let list = Worklist::read(&readings, &everything());
    assert_eq!(list.cases.len(), 5);
    for case in &list.cases {
        assert!(!case.cost.is_empty(), "{} names no cost", case.id);
        assert!(!case.facts.is_empty(), "{} gives no reason", case.id);
    }
    assert!(list.unchecked.is_empty());
}

#[test]
fn a_smaller_build_that_failed_is_kept_and_never_offered() {
    let sweep = sweep(vec![
        built("small", 600_000, GateResult::Passed),
        built("abort", 500_000, GateResult::Failed),
    ]);
    let readings = Readings { sweep: Some(&sweep), ..Readings::default() };
    let list = Worklist::read(&readings, &everything());
    assert_eq!(list.cases[0].proof, Proof::Proven);
    assert_eq!(list.cases[0].figure, "−400 kB");
    let rejected = &list.cases[1];
    assert_eq!(rejected.group, Group::DidNotHold);
    assert!(rejected.title.contains("your tests fail"), "{}", rejected.title);
    assert!(rejected.cost.contains("instead of unwinding"), "{}", rejected.cost);
    assert_eq!(list.open(), 1, "a rejected build asks nothing of the reader");
    assert!(list.headline.contains("400 kB"), "the failed saving is not promised");
}

#[test]
fn a_build_no_manifest_can_describe_is_not_called_ready_to_apply() {
    let mut silent = built("silent", 100_000, GateResult::Passed);
    silent.settings = vec![("panic".into(), "immediate-abort".into())];
    silent.by_hand = Some("cargo +nightly build".into());
    let sweep = sweep(vec![silent]);
    let list =
        Worklist::read(&Readings { sweep: Some(&sweep), ..Readings::default() }, &everything());
    assert_eq!(list.cases[0].proof, Proof::ByHand);
    assert!(!list.cases[0].proof.label().contains("apply"));
    assert!(list.cases[0].cost.contains("prints nothing"), "{}", list.cases[0].cost);
    assert!(list.headline.contains("900 kB to save"), "{}", list.headline);
}

#[test]
fn an_applied_build_is_done_rather_than_offered_again() {
    let sweep = sweep(vec![built("small", 600_000, GateResult::Passed)]);
    let readings = Readings { sweep: Some(&sweep), applied: Some("small"), ..Readings::default() };
    let list = Worklist::read(&readings, &everything());
    assert_eq!(list.cases.len(), 1);
    assert_eq!(list.cases[0].group, Group::Done);
    assert_eq!(list.headline, "Nothing to fix in what was checked");
}

#[test]
fn nothing_checked_is_not_the_same_as_nothing_wrong() {
    let list = Worklist::read(&Readings::default(), &everything());
    assert_eq!(list.headline, "Nothing has been checked yet");
    assert_eq!(list.unchecked.len(), 4);

    let rlib: Capabilities = [Capability::ConfigurationSweep].into_iter().collect();
    let list = Worklist::read(&Readings::default(), &rlib);
    assert_eq!(list.unchecked, [Question::Settings], "only what this target can answer");
}

#[test]
fn a_share_is_not_reported_as_a_time() {
    let clocked = profile(Basis::Share, 200, 500);
    let readings = Readings { profile: Some(&clocked), ..Readings::default() };
    let list = Worklist::read(&readings, &everything());
    assert!(list.cases[0].figure.ends_with("points"), "{}", list.cases[0].figure);
    let cpu = list.scores.iter().find(|score| score.label == "CPU time").unwrap();
    assert_eq!(cpu.better, None, "a run stopped by the clock cannot be slower");

    let finished = profile(Basis::Time, 200, 500);
    let readings = Readings { profile: Some(&finished), ..Readings::default() };
    let list = Worklist::read(&readings, &everything());
    assert_eq!(list.cases[0].figure, "+30.0%");
    let cpu = list.scores.iter().find(|score| score.label == "CPU time").unwrap();
    assert_eq!(cpu.better, Some(false));
}

#[test]
fn a_crate_that_vanished_counts_as_moved() {
    let before = attribution(&[("app", 500), ("regex", 9_000)]);
    let now = attribution(&[("app", 700)]);
    let readings =
        Readings { attribution: Some(&now), earlier: Some(&before), ..Readings::default() };
    let list = Worklist::read(&readings, &everything());
    assert_eq!(list.bigger_or_smaller[0].name, "regex");
    assert!(!list.bigger_or_smaller[0].worse);
    assert_eq!(list.bigger_or_smaller[1].change, "+200 B");
    assert_eq!(list.scores[0].better, Some(true));
}

#[test]
fn next_walks_the_open_entries_and_stops_at_the_only_one() {
    let (crash, profile) = (crash(), profile(Basis::Time, 200, 500));
    let readings = Readings { crash: Some(&crash), profile: Some(&profile), ..Readings::default() };
    let list = Worklist::read(&readings, &everything());
    assert_eq!(list.after("crash").map(|c| c.id.as_str()), Some("slower-app::hot"));
    assert_eq!(list.after("slower-app::hot").map(|c| c.id.as_str()), Some("crash"));

    let readings = Readings { crash: Some(&crash), ..Readings::default() };
    let list = Worklist::read(&readings, &everything());
    assert_eq!(list.after("crash"), None);
}

#[test]
fn paths_and_sizes_read_as_a_person_says_them() {
    assert_eq!(short_path("app::router::Router<M>::dispatch"), "Router::dispatch");
    assert_eq!(short_path("<app::Thing as core::fmt::Debug>::fmt"), "Thing::fmt");
    assert_eq!(short_path("main"), "main");
    assert_eq!(
        short_path(
            "<hashbrown::raw::RawTable<(u8, fn(u8) -> u8)>>::reserve::<app::make<u8>::{closure#0}>"
        ),
        "RawTable::reserve"
    );
    assert_eq!(short_path("app::build::run::{closure#17}"), "build::run");
    assert_eq!(bytes(999), "999 B");
    assert_eq!(bytes(1_400_000), "1.40 MB");
    assert_eq!(signed_bytes(-233_000), "−233 kB");
    assert_eq!(duration(238_000_000_000), "3m 58s");
}

#[test]
fn a_build_of_no_use_is_not_said_to_do_anything() {
    let mut sweep = sweep(vec![built("es2015", 10, GateResult::Passed)]);
    sweep.product = Product::Page;
    sweep.measured[0].built = false;
    sweep.measured[0].gives_up = vec!["It works on very old browsers.".into()];
    assert!(!cost_of(&sweep, &sweep.measured[0]).contains("works on"));
}

#[test]
fn visitors_are_not_given_up_for_next_to_nothing() {
    let mut sweep = sweep(vec![
        built("fewer-browsers", 159_000, GateResult::Passed),
        built("same-browsers", 160_000, GateResult::Passed),
    ]);
    sweep.product = Product::Page;
    sweep.baseline_bytes = Some(1_000_000);
    for build in &mut sweep.measured {
        build.gives_up = vec!["Source maps become files of their own.".into()];
    }
    sweep.measured[0].gives_up.push("It works on fewer browsers.".into());
    let found = |sweep: &SweepSummary| settings(sweep, None)[0].id.clone();
    assert_eq!(found(&sweep), "settings-same-browsers");
    // For enough of a difference it is worth asking.
    sweep.measured[0].size_bytes = Some(60_000);
    assert_eq!(found(&sweep), "settings-fewer-browsers");
}

/// Ways to publish a program that carries .NET today.
fn ways(tests: GateResult) -> SweepSummary {
    let way = |id: &str, size, flags: &str, tests| {
        let shape = ("publish".to_string(), id.to_string());
        Measurement { flags: flags.into(), settings: vec![shape], ..built(id, size, tests) }
    };
    let mut sweep = sweep(vec![
        way("self-contained", 82_700_000, "", tests.clone()),
        way("framework-dependent", 99_000, "--no-self-contained", tests.clone()),
        way("trimmed", 24_000_000, "-p:PublishTrimmed=true", tests),
    ]);
    sweep.product = Product::Folder;
    sweep.baseline_bytes = Some(82_700_000);
    for build in &mut sweep.measured {
        build.size_delta = build.size_bytes.map(|size| size as i64 - 82_700_000);
    }
    sweep
}

#[test]
fn needing_dotnet_installed_is_not_a_better_way_to_carry_it() {
    let not_run = GateResult::Skipped { reason: "there is none".into() };
    let mut sweep = ways(not_run);
    let found = settings(&sweep, None);
    assert_eq!(found[0].id, "settings-trimmed");
    assert_eq!(found[0].proof, Proof::Untried);
    assert!(found[0].cost.contains("Nothing has run this build"), "{}", found[0].cost);

    // Somebody who does not carry it today may like another of those.
    sweep.measured[0].settings[0].1 = "framework-dependent".into();
    assert_eq!(settings(&sweep, None)[0].id, "settings-framework-dependent");
}

#[test]
fn a_way_to_publish_is_proven_by_the_users_own_check() {
    let sweep = ways(GateResult::Passed);
    let found = settings(&sweep, None);
    assert_eq!(found[0].proof, Proof::ByHand);
    assert!(!found[0].cost.contains("Nothing has run"), "{}", found[0].cost);

    let mut sweep = ways(GateResult::Failed);
    sweep.measured[0].gates.outcomes.clear();
    let found = settings(&sweep, None);
    assert_eq!(found[0].proof, Proof::Failed(Gate::TestsPass));
    assert!(!found[0].cost.contains("Nothing has run"), "{}", found[0].cost);
}
