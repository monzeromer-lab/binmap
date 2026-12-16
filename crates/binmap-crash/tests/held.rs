//! What real cores are read to contain, against a program that knows.
//!
//! `corpus/holder/capture.sh` makes the cores. Without them these tests pass
//! without looking, as the others here do.

use binmap_core::crash::{CrashReport, Held, Variable};
use std::path::PathBuf;

fn report(build: &str, how: &str) -> Option<CrashReport> {
    let cores = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../corpus/holder/cores");
    let binary_path = cores.join(build).join("holder");
    let core = std::fs::read(cores.join(build).join(format!("{how}.core"))).ok()?;
    let binary = std::fs::read(&binary_path).ok()?;
    Some(binmap_crash::analyse(&core, &binary, &binary_path).expect("a real core").report())
}

fn variables<'a>(report: &'a CrashReport, function: &str) -> &'a [Variable] {
    let named = |name: &String| name.ends_with(function);
    let entry = report.entries.iter().find(|entry| entry.function.as_ref().is_some_and(named));
    &entry.unwrap_or_else(|| panic!("{function} is on the stack")).variables
}

/// Without optimisation every value is there. With it the compiler may have
/// dropped any of them, and then that is what has to be said.
#[track_caller]
fn assert_held(build: &str, variables: &[Variable], name: &str, value: &str) {
    let found = variables.iter().find(|variable| variable.name == name);
    let found = found.unwrap_or_else(|| panic!("no {name} in {variables:#?}"));
    if build == "release" && found.held == Held::OptimisedAway {
        return;
    }
    let shown = match &found.held {
        Held::WorkedOut { value, from, .. } if build == "release" => {
            assert!(!from.is_empty(), "{name} follows from something");
            value.clone()
        }
        held => held.describe(),
    };
    assert_eq!(shown, value, "{name} in {build}");
}

/// The value of a variable the debug information has lost, and how it was
/// found again.
#[track_caller]
fn worked_out(variables: &[Variable], name: &str) -> (String, String) {
    let found = variables.iter().find(|variable| variable.name == name);
    match &found.unwrap_or_else(|| panic!("no {name}")).held {
        Held::WorkedOut { value, how, .. } => (value.clone(), how.clone()),
        held => panic!("{name} is {}", held.describe()),
    }
}

#[test]
fn what_the_debug_information_lost_is_worked_out_from_the_instructions() {
    let Some(floats) = report("release", "floats") else { return };
    let weigh = variables(&floats, "weigh");
    let passed = |value: &str, register: &str| {
        (value.to_string(), format!("holder::main passed it in {register}"))
    };
    assert_eq!(worked_out(weigh, "price"), passed("2.5", "xmm0"));
    assert_eq!(worked_out(weigh, "rate"), passed("0.5", "xmm1"));

    // Doubled in place just before, with a copy left on the stack.
    let values = report("release", "values").unwrap();
    let (total, how) = worked_out(variables(&values, "save"), "total");
    assert_eq!(total, "78");
    assert!(how.contains("where it was last kept"), "{how}");

    // Without optimisation nothing is lost, so nothing is worked out.
    for how in ["floats", "values"] {
        let report = report("debug", how).unwrap();
        let mut held = report.entries.iter().flat_map(|entry| &entry.variables);
        let ours = |held: &Held| matches!(held, Held::WorkedOut { .. });
        assert!(!held.any(|variable| ours(&variable.held)), "{how}");
    }
}

#[test]
fn every_kind_of_value_is_read_back_as_it_was() {
    for build in ["debug", "release"] {
        let Some(report) = report(build, "values") else { return };
        let save = variables(&report, "save");
        assert_held(
            build,
            save,
            "order",
            "&Order { id: 42, name: \"ağ 1\", lines: [1, 2, 3, 4, 5, 6, 7, 8 and 4 more], \
             level: Low, note: None }",
        );
        assert_held(build, save, "shapes", "[Dot, Circle(1.5), Box { w: 3, h: 4 }]");
        assert_held(build, save, "text", "\"héllo\"");
        assert_held(build, save, "pair", "(-3, 'ß')");
        assert_held(build, save, "big", "-5");
        assert_held(build, save, "raw", "null");
        assert_held(build, save, "total", "78");
        assert_held(build, save, "grid", "[[1, 2], [3, 4]]");
        assert_held(build, save, "empty", "None");
        assert_held(build, save, "nested", "Some(Some(78))");

        // Inlined into `save`, and its variables are its own.
        let inner = variables(&report, "inner");
        let names: Vec<&str> = inner.iter().map(|variable| variable.name.as_str()).collect();
        assert_eq!(names, ["pointer", "scale", "twice"], "{build}");
        assert_held(build, inner, "twice", "156");
        assert_eq!(report.records_variables, Some(true));
    }
}

#[test]
fn a_value_in_a_floating_point_register_is_read() {
    for build in ["debug", "release"] {
        let Some(report) = report(build, "floats") else { return };
        let weigh = variables(&report, "weigh");
        assert_held(build, weigh, "price", "2.5");
        assert_held(build, weigh, "rate", "0.5");
        assert_held(build, weigh, "cost", "7.5");
        assert_held(build, weigh, "half", "0.25");
        let read = weigh
            .iter()
            .filter(|variable| matches!(variable.held, Held::Value(_) | Held::WorkedOut { .. }));
        assert!(read.count() >= 3, "{build}: {weigh:#?}");
    }
}

#[test]
fn what_the_compiler_dropped_is_said_to_be_dropped() {
    // Kept in a build without optimisation, and not needed after its last use
    // in one with it.
    let flag = |build: &str| {
        let report = report(build, "values")?;
        let save = variables(&report, "save");
        Some(save.iter().find(|variable| variable.name == "flag")?.held.clone())
    };
    let (Some(kept), Some(dropped)) = (flag("debug"), flag("release")) else { return };
    assert_eq!(kept, Held::Value("true".into()));
    assert_eq!(dropped, Held::OptimisedAway);
}

#[test]
fn a_panic_is_reported_with_what_it_said() {
    for build in ["debug", "release"] {
        for (how, said) in [
            ("literal", "panicked: plain text only"),
            ("formatted", "panicked: order 42 was not saved: disk full"),
            ("index", "panicked: index out of bounds: the len is 3 but the index is 7"),
            ("expect", "panicked: the count in the header: ParseIntError { kind: InvalidDigit }"),
            ("silent", "panicked: silent 9"),
            // Nothing in it is text, so nothing is quoted.
            ("number", "panicked"),
        ] {
            let Some(report) = report(build, how) else { return };
            assert_eq!(report.title, said, "{build} {how}");
            assert_eq!(report.said.is_some(), how != "number");
        }
    }
}

#[test]
fn the_innermost_call_is_the_one_that_was_running() {
    // It was dropped from every stack: the list of inlined calls lost its
    // first entry and not its last.
    let calls = |build: &str| -> Option<Vec<(String, bool)>> {
        let entries = report(build, "values")?.entries.into_iter().take(4);
        Some(entries.filter_map(|entry| Some((entry.function?, entry.inlined))).collect())
    };
    let (Some(debug), Some(release)) = (calls("debug"), calls("release")) else { return };
    assert!(debug[0].0.contains("ptr::read_volatile"), "{debug:?}");
    for calls in [debug, release] {
        let inner = calls.iter().position(|(name, _)| name.ends_with("inner"));
        let inner = inner.unwrap_or_else(|| panic!("inner is on the stack: {calls:?}"));
        assert!(calls[inner].1 && calls[inner + 1].0.ends_with("save"), "{calls:?}");
        assert!(!calls[inner + 1].1, "save was a call of its own: {calls:?}");
    }
}

#[test]
fn running_out_of_stack_is_called_that_whichever_signal_is_left() {
    // Under a debugger the fault itself. On its own, the abort that follows
    // Rust's handler, with the recursion on the far side of a signal frame.
    for build in ["debug", "release"] {
        for how in ["overflow", "overflow-caught"] {
            let Some(report) = report(build, how) else { return };
            assert_eq!(report.title, "stack overflow", "{build} {how}");
            let depth = |entry: &&binmap_core::crash::StackEntry| {
                entry.function.as_deref().is_some_and(|name| name.ends_with("forever"))
            };
            let calls = report.entries.iter().filter(depth).count();
            assert!(calls > 100, "{build} {how}: {calls} of them");
        }
    }
}

#[test]
fn the_instruction_it_stopped_at_is_shown_with_what_it_read() {
    use binmap_core::{EvidenceStore, ToolRunner};

    let cores = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../corpus/holder/cores");
    let binary_path = cores.join("release/holder");
    let Ok(core) = std::fs::read(cores.join("release/values.core")) else { return };
    let binary = std::fs::read(&binary_path).unwrap();
    let analysis = binmap_crash::analyse(&core, &binary, &binary_path).unwrap();
    assert_eq!(analysis.crash, binmap_crash::classify::Crash::NullDereference);

    let runner = ToolRunner::new(EvidenceStore::new(), &cores);
    if !runner.is_available("objdump") {
        return;
    }
    let code = binmap_crash::instructions::read(&runner, &binary_path, &analysis).unwrap();
    let here = code[0].lines.iter().find(|line| line.here).unwrap();
    // It is the load, and what it loaded from was null.
    assert!(here.text.contains('['), "{here:?}");
    assert!(code[0].registers.iter().any(|(_, value)| *value == 0), "{:?}", code[0].registers);
    // Its caller is shown at the call it was making.
    let caller = code[1].lines.iter().find(|line| line.here).unwrap();
    assert!(caller.text.starts_with("call"), "{caller:?}");
    assert!(code[1].registers.is_empty(), "they were the callee's by then");
}
