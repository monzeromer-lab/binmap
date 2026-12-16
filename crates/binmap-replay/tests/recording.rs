//! Recording real crashes, where gdb is installed.

use binmap_core::event::Cancellation;
use binmap_core::replay::{MomentKind, Origin};
use binmap_replay::{Run, explain};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const PROGRAM: &str = r#"
struct Request { length: usize }

#[inline(never)]
fn parse(text: &str) -> Request {
    Request { length: text.len() * 100 } // cause
}

#[inline(never)]
fn read(request: &Request, bytes: &[u8]) -> u8 {
    bytes[request.length] // crash
}

struct Account { owner: u8, balance: i64 }

#[inline(never)]
fn charge(account: &mut Account, amount: i64) {
    account.balance -= amount; // charged
}

#[inline(never)]
fn pay(account: &mut Account, prices: &[i64]) -> u64 {
    let mut spent = 0i64; // begins
    for price in prices {
        spent += price; // spends
        charge(account, *price);
    }
    let left = [10u64, 20, 30];
    left[account.balance as usize] + spent as u64 // owes
}

struct Ring {
    slots: [u64; 4],
    head: usize,
}

#[inline(never)]
fn advance(ring: &mut Ring) {
    ring.head += 1;
}

#[inline(never)]
fn take(ring: &Ring) -> u64 {
    ring.slots[ring.head]
}

fn main() {
    let given = std::env::args().nth(1).unwrap_or_default();
    if given.is_empty() { return; }
    if given == "caught" {
        let caught = std::panic::catch_unwind(|| read(&parse("seven"), &[0; 64]));
        assert!(caught.is_err());
        return;
    }
    if given == "ring" {
        let mut ring = Ring { slots: [1; 4], head: 0 };
        for _ in 0..9 {
            println!("{}", take(std::hint::black_box(&ring)));
            advance(&mut ring);
        }
    }
    if given == "pay" {
        let mut account = Account { owner: 7, balance: 100 };
        println!("{} {}", pay(&mut account, &[98]), account.owner);
        account.balance = 50; // refilled
        println!("{}", pay(&mut account, &[20, 15, 18]));
    }
    let request = parse(&given);
    println!("{}", read(&request, &[0; 64]));
}
"#;

fn line_marked(mark: &str) -> u32 {
    PROGRAM.lines().position(|line| line.ends_with(mark)).expect("it is there") as u32 + 1
}

/// `None` where there is nothing to record with.
fn built(directory: &Path) -> Option<PathBuf> {
    built_with(directory, "-O")
}

fn built_with(directory: &Path, level: &str) -> Option<PathBuf> {
    binmap_replay::session::version()?;
    // Named as cargo would: the crate after the program.
    let source = directory.join("program.rs");
    std::fs::write(&source, PROGRAM).unwrap();
    let program = directory.join("program");
    let status = Command::new("rustc")
        .args(["--edition", "2021", level, "-g", "-o"])
        .arg(&program)
        .arg(&source)
        .status()
        .unwrap();
    assert!(status.success());
    Some(program)
}

fn run(directory: &Path, program: PathBuf, arguments: &[&str]) -> Run {
    Run {
        target: "program".into(),
        program,
        arguments: arguments.iter().map(|argument| argument.to_string()).collect(),
        directory: directory.into(),
        root: directory.into(),
        limit: Duration::from_secs(60),
        watch: None,
    }
}

#[test]
fn a_bad_index_is_followed_to_the_line_that_made_it() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let Some(program) = built(&root) else { return };
    let report =
        explain(&run(&root, program, &["seven"]), Cancellation::new(), &mut |_| {}).unwrap();
    assert_eq!(report.ended, "a panic");
    let crashed = report.moments.last().unwrap();
    assert_eq!((crashed.kind, crashed.line), (MomentKind::Crashed, line_marked("// crash")));
    let cause = report.cause().expect("something set it");
    assert_eq!((cause.value.as_str(), cause.line), ("500", line_marked("// cause")));
}

#[test]
fn a_panic_the_program_catches_is_not_its_end() {
    let directory = tempfile::tempdir().unwrap();
    let Some(program) = built(directory.path()) else { return };
    let run = run(directory.path(), program, &["caught"]);
    let error = explain(&run, Cancellation::new(), &mut |_| {}).expect_err("it went on");
    assert!(error.to_string().contains("without crashing"), "{error}");
}

#[test]
fn a_project_in_a_folder_named_in_arabic_is_recorded_too() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap().join("مشروع");
    std::fs::create_dir(&root).unwrap();
    let Some(program) = built(&root) else { return };
    let report =
        explain(&run(&root, program, &["seven"]), Cancellation::new(), &mut |_| {}).unwrap();
    assert_eq!(report.cause().expect("something set it").line, line_marked("// cause"));
}

#[test]
fn the_time_limit_holds_however_much_gdb_has_to_say() {
    let directory = tempfile::tempdir().unwrap();
    let Some(program) = built(directory.path()) else { return };
    let mut run = run(directory.path(), program, &["seven"]);
    run.limit = Duration::from_millis(1);
    let started = std::time::Instant::now();
    let error = explain(&run, Cancellation::new(), &mut |_| {}).expect_err("no time at all");
    assert!(error.to_string().contains("too long"), "{error}");
    assert!(started.elapsed() < Duration::from_secs(5));
}

/// gdb stops the same way before a program exits as before some crashes.
#[test]
fn a_run_that_ends_well_is_not_called_a_crash() {
    let directory = tempfile::tempdir().unwrap();
    let Some(program) = built(directory.path()) else { return };
    let error = explain(&run(directory.path(), program, &[]), Cancellation::new(), &mut |_| {})
        .expect_err("there is nothing to follow");
    assert!(error.to_string().contains("without crashing"), "{error}");
}

/// Every change to `variable`, as its value and the line that made it.
fn changes(directory: &Path, program: PathBuf, variable: &str) -> (Vec<(String, u32)>, Origin) {
    let mut run = run(directory, program, &["pay"]);
    run.watch = Some(variable.into());
    let report = explain(&run, Cancellation::new(), &mut |_| {}).unwrap();
    assert_eq!(report.watched.unwrap().name, variable);
    let moments = report.moments.into_iter().map(|m| (m.value, m.line)).collect();
    (moments, report.origin)
}

#[test]
fn every_change_to_a_field_is_found_whoever_made_it() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let Some(program) = built(&root) else { return };
    let (found, _) = changes(&root, program, "account.balance");
    let charged = line_marked("// charged");
    let expected = [
        ("2", charged),
        ("50", line_marked("// refilled")),
        ("30", charged),
        ("15", charged),
        ("-3", charged),
        ("-3", line_marked("// owes")),
    ];
    // Being set to 100 comes first where the compiler did not fold it away.
    let last = &found[found.len() - expected.len()..];
    assert_eq!(last, expected.map(|(value, line)| (value.to_string(), line)));
}

#[test]
fn a_local_is_followed_to_where_its_own_call_began_and_no_further() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    // The same function ran before, in the same place on the stack.
    let Some(program) = built_with(&root, "-Copt-level=0") else { return };
    let (found, origin) = changes(&root, program, "spent");
    let spends = line_marked("// spends");
    let expected = [
        ("0", line_marked("// begins")),
        ("20", spends),
        ("35", spends),
        ("53", spends),
        ("53", line_marked("// owes")),
    ];
    assert_eq!(found, expected.map(|(value, line)| (value.to_string(), line)));
    assert_eq!(origin, Origin::CallBegan);
}

#[test]
fn what_cannot_be_watched_is_refused_with_the_reason() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let Some(program) = built(&root) else { return };
    for (variable, why) in [
        ("spent", binmap_replay::NO_PLACE),
        ("nobody", "no `nobody`"),
        ("account.balance=1", "not the name"),
    ] {
        let mut run = run(&root, program.clone(), &["pay"]);
        run.watch = Some(variable.into());
        let error = explain(&run, Cancellation::new(), &mut |_| {}).expect_err(variable);
        assert!(error.to_string().contains(why), "{variable}: {error}");
    }
}

/// The panic's own calls put other things in the register the address of
/// `account` is in, with a move gdb 17.1 does not record.
#[test]
fn an_address_in_a_register_the_recorder_loses_is_still_followed() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let Some(program) = built(&root) else { return };
    let report = explain(&run(&root, program, &["pay"]), Cancellation::new(), &mut |_| {}).unwrap();
    let cause = report.cause().expect("something set it");
    assert_eq!((cause.value.as_str(), cause.line), ("-3", line_marked("// charged")));
}

/// `ring` is in a register at the call into the panic, and the panic's own
/// calls use that register for something else.
#[test]
fn a_variable_reached_by_a_reused_register_is_the_right_one() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let Some(program) = built(&root) else { return };
    let watching =
        |name: &str| Run { watch: Some(name.into()), ..run(&root, program.clone(), &["ring"]) };
    let report = explain(&watching("ring.head"), Cancellation::new(), &mut |_| {}).unwrap();
    let values: Vec<&str> = report.moments.iter().map(|m| m.value.as_str()).collect();
    assert_eq!(values, ["0", "1", "2", "3", "4", "4"], "{:?}", report.steps);
    // It is not there at all, which no other build will change.
    let error = explain(&watching("ring.tail"), Cancellation::new(), &mut |_| {}).unwrap_err();
    assert!(error.to_string().contains("there is no `ring.tail`"), "{error}");
}
