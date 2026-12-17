//! The sampler against real programs (`F3.1`).
//!
//! Compiled here with `rustc` rather than committed, because what is being
//! tested is a live process: its threads, its signals, and where its time is.

use binmap_perf::report::{Context, assemble};
use binmap_perf::sampler::{Capture, Plan, Workload, capture};
use std::path::{Path, PathBuf};
use std::time::Duration;

fn compile(directory: &Path, name: &str, source: &str) -> PathBuf {
    let file = directory.join(format!("{name}.rs"));
    std::fs::write(&file, source).unwrap();
    let program = directory.join(name);
    let status = std::process::Command::new("rustc")
        .args(["-O", "-g", "--edition", "2021", "-o"])
        .arg(&program)
        .arg(&file)
        .status()
        .expect("rustc runs");
    assert!(status.success());
    program
}

const SPIN: &str = r#"
#[inline(never)]
fn spin(rounds: u64) -> u64 {
    let mut state = 0x2545_F491_4F6C_DD1Du64;
    for _ in 0..rounds {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
    }
    state
}
"#;

fn plan(millis: u64) -> Plan {
    Plan { interval: Duration::from_millis(4), duration: Duration::from_millis(millis) }
}

fn run(program: PathBuf, plan: Plan) -> Capture {
    let workload = Workload { program, ..Workload::default() };
    capture(&workload, plan, &mut |_, _| true).expect("captures")
}

fn context(crate_name: &str) -> Context {
    Context { own_crates: vec![crate_name.into()], ..Context::default() }
}

#[test]
fn the_work_is_found_in_a_worker_thread_while_main_waits_to_join_it() {
    // The shape of most real programs, and the one a main-thread-only sampler
    // gets exactly wrong: main is in `join`, and 100% of the profile is
    // `futex_wait`.
    let directory = tempfile::tempdir().unwrap();
    let program = compile(
        directory.path(),
        "threaded",
        &format!(
            "{SPIN}
            fn main() {{
                let workers: Vec<_> = (0..2)
                    .map(|_| std::thread::spawn(|| loop {{ std::hint::black_box(spin(std::hint::black_box(100_000))); }}))
                    .collect();
                for worker in workers {{ let _ = worker.join(); }}
            }}"
        ),
    );
    let plan = plan(1_200);
    let capture = run(program, plan);
    assert_eq!(capture.threads, 3, "main and two workers");
    assert!(capture.waiting > 0, "main is waiting the whole time");

    let report = assemble(&capture, plan, &context("threaded"));
    let hottest = report.first_of_yours().expect("something of ours");
    assert_eq!(hottest.function, "threaded::spin", "{:?}", report.owners);
    // With what was inlined into it: the loop's own counter is `Range::next`,
    // and a varying tenth of the samples land there.
    let (owner, samples) = &report.owners[0];
    assert_eq!(owner, "threaded::spin");
    assert!(report.share(*samples) > 0.95, "{:?}", report.owners);

    // And the line is a line of the loop, with its text beside it.
    let listing = report.listing("threaded::spin").expect("a listing");
    let best = listing.lines.iter().max_by_key(|line| line.samples).unwrap();
    assert!(best.text.contains("state"), "{best:?}");
}

#[test]
fn a_program_that_finishes_early_says_so_and_its_signals_still_arrive() {
    // The child process makes the kernel send SIGCHLD. A sampler that swallows
    // signals leaves a program waiting for one that never comes.
    let directory = tempfile::tempdir().unwrap();
    let program = compile(
        directory.path(),
        "brief",
        &format!(
            "{SPIN}
            fn main() {{
                let status = std::process::Command::new(\"true\").status().unwrap();
                assert!(status.success());
                for _ in 0..20 {{ std::hint::black_box(spin(std::hint::black_box(2_000_000))); }}
            }}"
        ),
    );
    let capture = run(program, plan(20_000));
    assert!(capture.exited, "it finished on its own");
    assert!(capture.elapsed < Duration::from_secs(15), "{:?}", capture.elapsed);
    assert!(!capture.profile.is_empty());
}

#[test]
fn a_sleeping_program_has_no_hot_function_and_the_report_says_why() {
    let directory = tempfile::tempdir().unwrap();
    let program = compile(
        directory.path(),
        "sleepy",
        "fn main() { std::thread::sleep(std::time::Duration::from_secs(60)); }",
    );
    let plan = plan(600);
    let capture = run(program, plan);
    let report = assemble(&capture, plan, &context("sleepy"));
    assert!(report.waiting_samples > report.samples * 5, "{report:?}");
    let caveats = report.caveats().join("\n");
    assert!(caveats.contains("waiting, not computing"), "{caveats}");
}

#[test]
fn stopping_early_keeps_what_was_sampled() {
    let directory = tempfile::tempdir().unwrap();
    let program = compile(
        directory.path(),
        "endless",
        &format!(
            "{SPIN} fn main() {{ loop {{ std::hint::black_box(spin(std::hint::black_box(100_000))); }} }}"
        ),
    );
    let workload = Workload { program, ..Workload::default() };
    let capture =
        capture(&workload, plan(60_000), &mut |elapsed, _| elapsed < Duration::from_millis(600))
            .unwrap();
    assert!(capture.elapsed < Duration::from_secs(5));
    assert!(!capture.exited, "we stopped it; it did not finish");
    assert!(!capture.profile.is_empty());
}

#[test]
fn a_program_that_refuses_to_run_is_a_failure_in_its_own_words() {
    // `wf build` turned down its arguments and exited 2 after 3 ms. That was
    // reported as a workload that was merely too short.
    let directory = tempfile::tempdir().unwrap();
    let program = compile(
        directory.path(),
        "refuses",
        r#"fn main() { eprintln!("reading"); eprintln!("no such project"); std::process::exit(2) }"#,
    );
    let failure = run(program, plan(2_000)).failure.expect("it failed");
    assert!(failure.contains('2') && failure.ends_with("no such project"), "{failure}");

    let fine = compile(directory.path(), "fine", "fn main() {}");
    assert_eq!(run(fine, plan(2_000)).failure, None);

    // Stopped by the clock, not by itself.
    let endless = compile(directory.path(), "endless", "fn main() { loop {} }");
    assert_eq!(run(endless, plan(200)).failure, None);
}

#[test]
fn a_program_that_ends_while_it_starts_threads_does_not_keep_us_waiting() {
    let directory = tempfile::tempdir().unwrap();
    let program = compile(
        directory.path(),
        "births",
        "fn main() {
            let ends = std::env::args().len() > 1;
            let start = std::time::Instant::now();
            for _ in 0..4 {
                std::thread::spawn(|| loop {
                    let _ = std::thread::spawn(|| {}).join();
                });
            }
            while !ends || start.elapsed().as_millis() < 60 {}
        }",
    );
    let (sender, done) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for turn in 0..60 {
            let arguments = if turn % 2 == 0 { Vec::new() } else { vec!["ends".into()] };
            let workload = Workload { program: program.clone(), arguments, ..Workload::default() };
            let millis = if turn % 2 == 0 { 40 } else { 5_000 };
            let capture = capture(&workload, plan(millis), &mut |_, _| true).unwrap();
            sender.send((turn, capture.exited)).unwrap();
        }
        drop(directory);
    });
    for turn in 0..60 {
        let (which, exited) = done
            .recv_timeout(Duration::from_secs(30))
            .unwrap_or_else(|error| panic!("turn {turn} never came back: {error}"));
        assert_eq!(exited, which % 2 == 1, "turn {which}");
    }
}
