//! Recording real crashes, where gdb is installed.

use binmap_core::event::Cancellation;
use binmap_core::replay::MomentKind;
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

fn main() {
    let given = std::env::args().nth(1).unwrap_or_default();
    if given.is_empty() { return; }
    if given == "caught" {
        let caught = std::panic::catch_unwind(|| read(&parse("seven"), &[0; 64]));
        assert!(caught.is_err());
        return;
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
    binmap_replay::session::version()?;
    // Named as cargo would: the crate after the program.
    let source = directory.join("program.rs");
    std::fs::write(&source, PROGRAM).unwrap();
    let program = directory.join("program");
    let status = Command::new("rustc")
        .args(["--edition", "2021", "-O", "-g", "-o"])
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
