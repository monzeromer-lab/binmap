//! What every control does, without a window.

use super::*;
use crate::testing::{ScriptedEngine, crash, finished, load, replay, started};
use binmap_core::Capability;
use binmap_core::attribution::Owner;
use binmap_core::crash::{FrameConfidence, StackEntry};
use binmap_core::map::Lens;

const EVERYTHING: &[Capability] = &[
    Capability::ConfigurationSweep,
    Capability::SizeAttribution,
    Capability::PerformanceAttribution,
    Capability::CrashAnalysis,
];

fn engine() -> ScriptedEngine {
    ScriptedEngine::new()
        .with_target("app::core", "lib", &[Capability::ConfigurationSweep])
        .with_target("app::app", "bin", EVERYTHING)
}

fn open(engine: ScriptedEngine) -> (Control, Arc<ScriptedEngine>) {
    let engine = Arc::new(engine);
    (Control::new(Arc::clone(&engine) as Arc<dyn Engine>, "app"), engine)
}

fn a_crash() -> binmap_core::crash::CrashReport {
    crash(vec![StackEntry {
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
    }])
}

#[test]
fn it_opens_on_the_program_and_reads_back_what_was_measured_before() {
    let (control, engine) = open(engine().with_sizes(&[("app", Owner::Yours, 10)]));
    // Not the library, though it comes first.
    assert_eq!(control.state.selected_target.as_deref(), Some("app::app"));
    assert_eq!(*engine.restored.lock().unwrap(), ["app::app"]);
    assert!(control.state.has_checked_anything());
}

#[test]
fn a_check_reaches_the_engine_and_a_second_one_waits_its_turn() {
    let (mut control, engine) = open(engine());
    control.act(Action::Check(Question::Size));
    assert!(control.is_running());
    assert!(control.state.progress.is_some(), "a press shows at once");

    control.act(Action::Check(Question::Speed));
    assert_eq!(engine.started.lock().unwrap().len(), 1, "two at once would spoil each other");
    assert!(control.state.notice.as_ref().unwrap().bad);
    // Nor can the program change under a run.
    control.act(Action::SelectTarget("app::core".into()));
    assert_eq!(control.state.selected_target.as_deref(), Some("app::app"));
}

#[test]
fn only_stopping_a_sweep_promises_to_keep_anything() {
    let (mut control, _) = open(engine());
    control.act(Action::Check(Question::Settings));
    assert!(control.state.progress.as_ref().unwrap().keeps);
    control.act(Action::Cancel);
    assert!(control.state.progress.as_ref().unwrap().stopping);

    let (mut control, _) = open(engine());
    control.act(Action::Check(Question::Speed));
    assert!(!control.state.progress.as_ref().unwrap().keeps);
}

#[test]
fn asking_about_a_crash_offers_the_cores_and_then_opens_the_answer() {
    let (mut control, engine) =
        open(engine().with_core("/app/core.7").finding_crash(a_crash()).finishing());
    control.act(Action::Check(Question::Crash));
    assert_eq!(control.state.overlay, Some(Overlay::Cores { index: 0 }));
    assert_eq!(control.state.cores, [std::path::PathBuf::from("/app/core.7")]);

    control.act(Action::CheckCrash("/app/core.7".into()));
    assert!(matches!(engine.started.lock().unwrap()[0], Request::AnalyseCrash { .. }));
    assert_eq!(control.state.place, Place::Case("crash".into()));
    assert!(control.state.source.is_some(), "with the line it stopped on");
}

#[test]
fn a_page_is_timed_and_offers_no_map_it_could_never_fill() {
    let engine = ScriptedEngine::new()
        .with_target("web::shop", "bundle", &[Capability::LoadTime])
        .finding_load(load())
        .finishing();
    let (mut control, engine) = open(engine);
    assert_eq!(control.state.list.unchecked, [Question::Load]);
    assert!(!control.state.has_checked_anything());

    control.act(Action::Check(Question::Load));
    assert!(matches!(engine.started.lock().unwrap()[0], Request::Load { .. }));
    assert_eq!(control.state.list.headline, "2.00 s to load the page");
    assert!(control.state.has_checked_anything(), "so it can be measured again");

    control.act(Action::Go(Place::Map));
    assert_ne!(control.state.place, Place::Map);
    let browses = |command: &crate::state::Command| command.action == Action::Go(Place::Map);
    assert!(!control.state.commands("").iter().any(browses));

    control.act(Action::MeasureAgain);
    assert_eq!(engine.started.lock().unwrap().len(), 2);
}

#[test]
fn a_core_is_chosen_from_the_keyboard() {
    let engine = engine().with_core("/app/core.7").with_core("/app/core.8");
    let (mut control, engine) = open(engine.finding_crash(a_crash()).finishing());
    control.act(Action::Check(Question::Crash));
    control.act(Action::Move(1));
    control.act(Action::Confirm);
    let started = engine.started.lock().unwrap();
    assert!(
        matches!(&started[0], Request::AnalyseCrash { core, .. } if core.ends_with("core.8")),
        "{started:?}"
    );
    assert_eq!(control.state.overlay, None);
}

#[test]
fn a_recording_opens_on_what_set_the_value_and_steps_to_the_crash() {
    let engine = engine().with_core("/app/core.7").finding_crash(a_crash()).finding_cause(replay());
    let (mut control, engine) = open(engine.finishing());
    control.act(Action::CheckCrash("/app/core.7".into()));
    assert_eq!(control.state.moment, None, "nothing was recorded yet");

    control.act(Action::Record);
    assert!(matches!(engine.started.lock().unwrap()[1], Request::Replay { .. }));
    assert_eq!(control.state.moment, Some(0));
    assert_eq!(control.state.moment_beside(-1), None, "nothing is before it");
    assert_eq!(control.state.source.as_ref().unwrap().file, "src/parse.rs");

    control.act(Action::Moment(2));
    assert_eq!(control.state.moment_beside(1), None, "nothing is after the crash");
    assert_eq!(control.state.source.as_ref().unwrap().file, "src/main.rs");
    control.act(Action::Moment(3));
    assert_eq!(control.state.moment, Some(2), "there is no such moment");

    // A call on the stack is the dump again, and back from it is the crash.
    control.act(Action::Frame(0));
    assert_eq!(control.state.moment, None);
    assert_eq!(control.state.moment_beside(-1), Some(2));
}

#[test]
fn a_variables_changes_are_shown_beside_the_way_to_the_cause() {
    let engine = engine().with_core("/app/core.7").finding_crash(a_crash()).finding_cause(replay());
    let (mut control, _engine) = open(engine.finishing());
    control.act(Action::CheckCrash("/app/core.7".into()));
    assert_eq!(control.state.watchable().count(), 0, "nothing was recorded yet");
    control.act(Action::Record);
    assert_eq!(control.state.watchable().collect::<Vec<_>>(), ["length"]);

    control.act(Action::Watch("length".into()));
    assert!(control.state.watching);
    assert_eq!(control.state.moment, Some(0));
    let answer = control.state.recording().unwrap().answer();
    assert_eq!(answer, "length changed twice while it was being recorded.");

    // The first answer is still there, and so is the way back to this one.
    control.act(Action::Watching(false));
    assert!(control.state.recording().unwrap().watched.is_none());
    control.act(Action::Watching(true));
    assert!(control.state.recording().unwrap().watched.is_some());
}

#[test]
fn an_answer_does_not_pull_the_reader_off_another_page() {
    let (mut control, engine) = open(engine().finding_crash(a_crash()));
    engine.script(vec![started(None)]);
    control.act(Action::CheckCrash("/app/core.7".into()));
    control.act(Action::Go(Place::Map));
    engine.script(Vec::new());
    control.sender.send(finished("done")).unwrap();
    assert!(control.drain());
    assert_eq!(control.state.place, Place::Map);
    assert_eq!(control.state.list.cases.len(), 1, "and it is on the list");
}

#[test]
fn nothing_is_written_before_it_is_shown_and_allowed() {
    let (mut control, engine) = open(engine().with_sweep("app::app", 2, 1).finishing());
    let best = control.state.list.cases[0].id.clone();
    control.act(Action::Go(Place::Case(best)));
    assert_eq!(control.state.shown_configuration(), Some("build-1"));

    // Pressing Write with nothing shown does nothing.
    control.act(Action::Write);
    assert!(engine.started.lock().unwrap().is_empty());

    control.act(Action::Propose("build-1".into()));
    assert!(control.state.proposal.as_ref().unwrap().diff.contains("codegen-units=2"));
    assert!(!Control::may_write(control.state.tier), "reading is the default");
    control.act(Action::SetTier(TrustTier::Tune));
    assert!(control.state.proposal.is_some(), "allowing it does not write it");
    assert!(engine.started.lock().unwrap().is_empty());

    control.act(Action::Write);
    assert!(matches!(engine.started.lock().unwrap()[..], [Request::Apply { .. }]));
    assert!(control.state.proposal.is_none());
    assert!(control.state.undoable.is_some());
    control.act(Action::Undo);
    assert!(control.state.undoable.is_none());
}

#[test]
fn looking_at_another_build_puts_the_proposal_away() {
    let (mut control, _) = open(engine().with_sweep("app::app", 2, 0));
    control.act(Action::Propose("build-1".into()));
    control.act(Action::Configuration("build-0".into()));
    assert!(control.state.proposal.is_none(), "or the wrong lines would be written");
}

#[test]
fn escape_undoes_one_thing_at_a_time_and_stops_the_run_last() {
    let (mut control, _) = open(engine().with_sweep("app::app", 1, 0));
    control.act(Action::Check(Question::Size));
    control.act(Action::Propose("build-0".into()));
    control.act(Action::Open(Overlay::Permission));

    control.act(Action::Close);
    assert!(control.state.overlay.is_none() && control.state.proposal.is_some());
    control.act(Action::Close);
    assert!(control.state.proposal.is_none());
    assert!(!control.state.progress.as_ref().unwrap().stopping);
    control.act(Action::Close);
    assert!(control.state.progress.as_ref().unwrap().stopping);
}

#[test]
fn everything_a_page_offers_is_in_find_too() {
    let (control, _) = open(
        engine()
            .with_sizes(&[("app", Owner::Yours, 10), ("serde", Owner::Dependency, 5)])
            .with_sweep("app::app", 1, 0),
    );
    let offered: Vec<Action> =
        control.state.commands("").into_iter().map(|command| command.action).collect();
    for action in [
        Action::Go(Place::Map),
        Action::Go(Place::Settings),
        Action::Go(Place::Machine),
        Action::Check(Question::Speed),
        Action::Check(Question::Crash),
        Action::MeasureAgain,
        Action::Region(Some("serde".into())),
        Action::SelectTarget("app::core".into()),
        Action::Open(Overlay::Permission),
        Action::ToggleAsk,
        Action::Export,
        Action::ChooseFolder,
    ] {
        assert!(offered.contains(&action), "{action:?} is only a click");
    }
    assert!(!offered.contains(&Action::Cancel), "nothing is running");
    assert!(!offered.contains(&Action::Go(Place::Speed)), "nothing was timed");
}

#[test]
fn typing_in_find_narrows_it_and_starts_again_at_the_top() {
    let (mut control, _) = open(engine().with_sizes(&[("serde", Owner::Dependency, 5)]));
    control.act(Action::Open(Overlay::Find { query: String::new(), index: 0 }));
    control.act(Action::Move(-1));
    let Some(Overlay::Find { index, .. }) = control.state.overlay else { panic!("it closed") };
    assert_eq!(index + 1, control.state.commands("").len(), "it wraps");

    control.act(Action::Type("serde".into()));
    assert_eq!(
        control.state.overlay,
        Some(Overlay::Find { query: "serde".into(), index: 0 }),
        "the old position was on something else"
    );
    control.act(Action::Confirm);
    assert!(control.state.overlay.is_none());
    assert_eq!(control.state.region.as_deref(), Some("serde"));
    assert!(control.state.is_browsing());

    control.act(Action::Open(Overlay::Find { query: "zzzz".into(), index: 0 }));
    control.act(Action::Move(1));
    control.act(Action::Confirm);
    assert!(control.state.overlay.is_some(), "nothing to choose, and nothing happened");
}

#[test]
fn a_lens_with_nothing_behind_it_cannot_be_put_on() {
    let (mut control, _) = open(engine().with_sizes(&[("app", Owner::Yours, 10)]));
    control.act(Action::Lens(Lens::Time));
    assert_eq!(control.state.lens, Lens::Size);
    let (mut control, _) =
        open(engine().with_sizes(&[("app", Owner::Yours, 10)]).with_earlier_sizes(&[(
            "app",
            Owner::Yours,
            4,
        )]));
    control.act(Action::Lens(Lens::Change));
    assert_eq!(control.state.lens, Lens::Change);
}

#[test]
fn measuring_again_repeats_what_was_measured_one_after_another() {
    let (mut control, engine) =
        open(engine().with_sizes(&[("app", Owner::Yours, 10)]).with_sweep("app::app", 1, 0));
    control.act(Action::MeasureAgain);
    let first = engine.started.lock().unwrap().clone();
    assert!(
        matches!(first[..], [Request::AttributeSize { .. }]),
        "a sweep takes many builds, so it is not repeated along with the rest"
    );
}

#[test]
fn asking_sends_the_question_the_panel_showed() {
    let reasoner = binmap_core::reasoner::Reasoner {
        id: "local".into(),
        ..binmap_core::reasoner::Reasoner::none()
    };
    let (mut control, engine) = open(engine().with_reasoner(reasoner));
    control.act(Action::SelectReasoner("local".into()));
    let shown = question_for(&control.state);
    control.act(Action::StartReasoning);
    let started = engine.started.lock().unwrap();
    let [Request::Reason { question, reasoner, .. }] = &started[..] else {
        panic!("{started:?}");
    };
    assert_eq!((question, reasoner.as_str()), (&shown, "local"));
}

#[test]
fn exporting_says_where_it_went_and_what_was_taken_out() {
    let (mut control, engine) = open(engine());
    control.act(Action::Export);
    assert_eq!(*engine.exported.lock().unwrap(), ["app::app"]);
    let notice = control.state.notice.unwrap();
    assert!(notice.text.contains("/scripted/export.json") && notice.text.contains("Redacted"));
}

#[test]
fn a_word_from_a_run_that_ended_does_not_end_the_next_one() {
    let (mut control, engine) = open(engine());
    control.act(Action::Check(Question::Size));
    let late = EngineEvent::Finished { run: RunId("another".into()), summary: "Done.".into() };
    control.sender.send(late).unwrap();
    assert!(!control.drain(), "nothing of ours happened");
    assert!(control.is_running());
    assert_eq!(engine.started.lock().unwrap().len(), 1);
}

#[test]
fn what_was_asked_about_one_program_is_not_shown_on_another() {
    let (mut control, _) = open(engine());
    control.state.warn("about the first");
    control.act(Action::SelectTarget("app::core".into()));
    assert_eq!(control.state.selected_target.as_deref(), Some("app::core"));
    assert!(control.state.notice.is_none());
}

#[test]
fn looking_at_the_computer_again_does_not_hold_the_window() {
    let (mut control, _) =
        open(engine().with_probe("perf", binmap_core::facade::ProbeStatus::Present));
    control.state.probes.clear();
    control.act(Action::Recheck);
    assert!(control.state.probing);
    let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while control.state.probing && std::time::Instant::now() < until {
        control.drain();
        std::thread::yield_now();
    }
    assert_eq!(control.state.probes.len(), 1);
}

#[test]
fn a_crash_alone_is_nothing_to_measure_again() {
    let (mut control, engine) =
        open(engine().with_core("/app/core.7").finding_crash(a_crash()).finishing());
    control.act(Action::CheckCrash("/app/core.7".into()));
    assert!(!control.state.can_measure_again());
    control.act(Action::MeasureAgain);
    assert_eq!(engine.started.lock().unwrap().len(), 1);
    assert!(control.state.notice.unwrap().bad);
}

#[test]
fn stopping_before_anything_was_measured_does_not_claim_to_have_kept_it() {
    let (mut control, _) = open(engine());
    for (completed, kept) in [(0, false), (3, true)] {
        control.act(Action::Check(Question::Settings));
        let run = crate::testing::run();
        control.sender.send(EngineEvent::Cancelled { run, completed }).unwrap();
        control.drain();
        let says = control.state.notice.take().unwrap().text;
        assert_eq!(says.contains("is kept"), kept, "{says}");
    }
}

/// Until the keyring has answered, which it does from a thread of its own.
fn answered(control: &mut Control) {
    for _ in 0..500 {
        control.drain();
        if !control.state.keys_busy {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("the keyring never answered");
}

fn kept(control: &Control) -> Option<String> {
    control.state.keys.as_ref()?.providers[0].kept.clone()
}

#[test]
fn a_key_is_typed_mended_kept_and_forgotten() {
    let mut control = Control::new(Arc::new(ScriptedEngine::new()), "demo");
    control.act(Action::Open(Overlay::Keys(AtKeys::List)));
    answered(&mut control);
    assert_eq!(kept(&control), None);

    control.act(Action::TypeKey("anthropic".into()));
    control.act(Action::Type("not-a-real-key-0123456789 ".into()));
    control.act(Action::Confirm);
    answered(&mut control);
    // Refused, and still there to be mended.
    assert!(matches!(control.state.key_outcome, Some(Err(_))));
    control.act(Action::Backspace);
    control.act(Action::Confirm);
    answered(&mut control);
    assert_eq!(kept(&control).as_deref(), Some("6789"));
    assert_eq!(control.state.overlay, Some(Overlay::Keys(AtKeys::List)));

    // Once asks, and Escape goes back without having done it.
    control.act(Action::ForgetKey("anthropic".into()));
    control.act(Action::Close);
    assert_eq!(control.state.overlay, Some(Overlay::Keys(AtKeys::List)));
    assert!(kept(&control).is_some());
    control.act(Action::ForgetKey("anthropic".into()));
    control.act(Action::ForgetKey("anthropic".into()));
    answered(&mut control);
    assert_eq!(kept(&control), None);
}

#[test]
fn a_key_is_in_nothing_that_is_printed() {
    let mut control = Control::new(Arc::new(ScriptedEngine::new()), "demo");
    control.act(Action::TypeKey("anthropic".into()));
    control.act(Action::Type("not-a-real-key-0123456789".into()));
    assert!(!format!("{:?}", control.state.overlay).contains("0123456789"));
}
