use super::*;
use crate::testing::{crash, finished, run, started};
use binmap_core::crash::{FrameConfidence, StackEntry};
use binmap_core::reasoner::{Mode, Unavailable};
use binmap_core::transcript::{Origin, StopReason, TranscriptEvent};

use std::time::Duration;

fn progress(completed: usize) -> EngineEvent {
    EngineEvent::Progress { run: run(), completed, message: "building".into() }
}

fn entry(function: &str, file: Option<&str>) -> StackEntry {
    StackEntry {
        yours: None,
        frame: 0,
        address: 0x1000,
        variables: Vec::new(),
        function: Some(function.into()),
        file: file.map(Into::into),
        line: file.map(|_| 12),
        module: None,
        inlined: false,
        confidence: FrameConfidence::Certain,
    }
}

fn crashed(entries: Vec<StackEntry>) -> AppState {
    let mut state = AppState::default();
    let holdings =
        Holdings { crash: Some(crash(entries)), own: vec!["app".into()], ..Holdings::default() };
    state.hold(holdings, None);
    state
}

#[test]
fn progress_does_not_go_backwards_when_workers_report_out_of_order() {
    let mut state = AppState::default();
    state.apply(started(Some(8)));
    state.apply(progress(5));
    state.apply(progress(3));
    assert_eq!(state.progress.as_ref().unwrap().completed, 5);
    assert_eq!(state.progress.as_ref().unwrap().fraction(), Some(0.625));
    state.apply(finished("done"));
    assert!(state.progress.is_none());
}

#[test]
fn a_run_of_unknown_length_does_not_claim_a_fraction() {
    let mut state = AppState::default();
    state.apply(started(None));
    assert_eq!(state.progress.unwrap().fraction(), None);
}

#[test]
fn a_failure_says_why_and_a_stop_is_not_a_failure() {
    let mut state = AppState::default();
    state.apply(started(None));
    state.apply(EngineEvent::Failed { run: run(), error: "no linker".into() });
    let notice = state.notice.take().unwrap();
    assert!(notice.bad && notice.text.contains("No linker"), "{notice:?}");

    state.apply(started(None));
    state.apply(EngineEvent::Cancelled { run: run(), completed: 2 });
    assert!(state.progress.is_none());
    assert!(state.notice.is_none_or(|notice| !notice.bad));
}

#[test]
fn a_crash_opens_on_the_readers_own_code() {
    let state = crashed(vec![
        entry("core::panicking::panic", Some("core/src/panicking.rs")),
        entry("app::run", Some("src/main.rs")),
        entry("app::main", Some("src/main.rs")),
    ]);
    assert_eq!(state.shown_frame(), Some(1));
    // None of it theirs: the first with a source, and a guess at nothing.
    let state = crashed(vec![entry("memcpy", None), entry("std::rt", Some("std/src/rt.rs"))]);
    assert_eq!(state.shown_frame(), Some(1));
    assert_eq!(crashed(Vec::new()).shown_frame(), None);
}

#[test]
fn a_page_that_has_nothing_to_show_is_not_gone_to() {
    let mut state = AppState::default();
    assert!(!state.go(Place::Speed));
    assert!(!state.go(Place::Settings));
    assert!(!state.go(Place::Case("crash".into())));
    assert_eq!(state.place, Place::Summary);
    assert!(!state.go(Place::Map), "there is no program yet to map");
    assert!(state.go(Place::Machine));
}

#[test]
fn an_entry_that_is_gone_after_a_new_measurement_leaves_the_summary() {
    let mut state = crashed(vec![entry("app::run", Some("src/main.rs"))]);
    assert!(state.go(Place::Case("crash".into())));
    state.hold(Holdings::default(), None);
    assert_eq!(state.place, Place::Summary);
}

#[test]
fn stepping_through_the_list_stops_at_both_ends() {
    let mut state = crashed(vec![entry("app::run", Some("src/main.rs"))]);
    assert_eq!(state.neighbour(-1), Place::Summary);
    let first = state.neighbour(1);
    assert_eq!(first, Place::Case("crash".into()));
    state.go(first.clone());
    assert_eq!(state.neighbour(1), first);
    assert_eq!(state.neighbour(-1), Place::Summary);
}

fn local() -> Reasoner {
    Reasoner {
        id: "local".into(),
        display: "Local".into(),
        mode: Mode::Native,
        unavailable: None,
        cost_per_mtok: None,
        cloud: false,
    }
}

#[test]
fn a_reasoner_that_cannot_be_used_is_refused_with_its_reason() {
    let mut state = AppState::default();
    let mut missing = local();
    missing.id = "cloud".into();
    missing.unavailable = Some(Unavailable::NoCredential { variable: "SOME_KEY".into() });
    state.set_reasoners(vec![missing, local(), Reasoner::none()]);

    assert!(!state.select_reasoner("cloud"));
    assert!(state.reasoner_refusal.as_ref().unwrap().contains("SOME_KEY"));
    assert_eq!(state.reasoner.selected, Reasoner::none().id);

    assert!(state.select_reasoner("local"));
    assert_eq!(state.reasoner_refusal, None);

    // Still on the list, and no longer usable.
    let mut gone = local();
    gone.unavailable = Some(Unavailable::NoCredential { variable: "SOME_KEY".into() });
    state.set_reasoners(vec![gone, Reasoner::none()]);
    assert_eq!(state.reasoner.selected, Reasoner::none().id);
}

#[test]
fn a_new_session_replaces_the_transcript_of_the_last() {
    let mut state = AppState::default();
    let tell = |event| EngineEvent::Transcript { run: run(), event: Box::new(event) };
    let begin = || TranscriptEvent::Started { reasoner: "Local".into(), origin: Origin::Native };
    state.apply(tell(begin()));
    state.apply(tell(TranscriptEvent::Finished {
        reason: StopReason::Concluded,
        steps: 3,
        elapsed: Duration::from_secs(2),
    }));
    assert_eq!(state.transcript.len(), 2);
    assert_eq!(state.cost.steps, 3);
    state.apply(tell(begin()));
    assert_eq!(state.transcript.len(), 1);
}

#[test]
fn every_permission_says_what_it_allows() {
    let all = [TrustTier::Observe, TrustTier::Propose, TrustTier::Tune, TrustTier::Autonomous];
    let names: std::collections::BTreeSet<_> = all.iter().map(|t| permission(*t).0).collect();
    assert_eq!(names.len(), all.len());
    assert!(all.iter().all(|tier| permission(*tier).1.ends_with('.')));
}
