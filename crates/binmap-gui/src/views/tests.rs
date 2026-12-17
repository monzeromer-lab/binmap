//! The pages, drawn without a window, and read for what they offer.

use super::*;
use crate::control::Control;
use crate::state::{Action, Overlay};
use crate::testing::{ScriptedEngine, crash, load, replay};
use binmap_core::Capability;
use binmap_core::attribution::Owner;
use binmap_core::config::TrustTier;
use binmap_core::crash::{FrameConfidence, StackEntry};
use binmap_core::facade::Engine;
use binmap_core::gate::GateResult;
use binmap_core::worklist::Question;
use gpui_kit::size;
use std::rc::Rc;
use std::sync::Arc;

const EVERYTHING: &[Capability] = &[
    Capability::ConfigurationSweep,
    Capability::SizeAttribution,
    Capability::PerformanceAttribution,
    Capability::CrashAnalysis,
    Capability::ReplayDebugging,
    Capability::LoadTime,
    Capability::SourceChange,
];

fn control() -> Control {
    let entry = StackEntry {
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
    };
    let engine = ScriptedEngine::new()
        .with_target("app::app", "bin", EVERYTHING)
        .with_target("app::core", "lib", &[Capability::SizeAttribution])
        .with_sizes(&[("app", Owner::Yours, 500), ("core", Owner::Std, 400)])
        .with_earlier_sizes(&[("app", Owner::Yours, 300), ("core", Owner::Std, 400)])
        .with_sweep("app::app", 3, 1)
        .with_core("/app/core.7")
        .finding_crash(crash(vec![entry; 20]))
        .finding_load(load())
        .finding_cause(replay())
        .finishing();
    let mut control = Control::new(Arc::new(engine), "app");
    control.act(Action::CheckCrash("/app/core.7".into()));
    control.act(Action::Record);
    control.act(Action::Check(Question::Load));
    control
}

/// Everything that can be clicked on the page in view.
fn offered(state: &AppState) -> Vec<Action> {
    let mut ui = Ui::new(Rc::new(|_, _, _| {}));
    ui.reading = state.shared.is_some();
    let _ = frame::title_bar(&ui, state);
    let _ = frame::strips(&ui, state);
    let _ = body(&ui, state, size(px(1440.), px(900.)));
    ui.offered.take()
}

/// Whether doing this would leave the page as it is.
fn changes_nothing(state: &AppState, action: &Action) -> bool {
    match action {
        Action::Go(place) => *place == state.place,
        Action::Lens(lens) => *lens == state.lens,
        Action::Region(region) => *region == state.region,
        Action::Compare(compare) => *compare != state.on_its_own,
        Action::Since(since) => *since != state.by_owner,
        Action::Moment(index) => state.moment == Some(*index),
        Action::SelectReasoner(id) => *id == state.reasoner.selected,
        // The way into Find is not something to find in it.
        Action::Open(Overlay::Find { .. }) => true,
        _ => false,
    }
}

fn places(control: &Control) -> Vec<Place> {
    let cases = control.state.list.cases.iter().map(|case| Place::Case(case.id.clone()));
    [
        Place::Summary,
        Place::Map,
        Place::Settings,
        Place::Speed,
        Place::Machine,
        Place::Log,
        Place::Change,
    ]
    .into_iter()
    .chain(cases)
    .collect()
}

fn missing(state: &AppState) -> Vec<Action> {
    let found: Vec<Action> = state.commands("").into_iter().map(|c| c.action).collect();
    let mut missing = offered(state);
    missing.retain(|action| !found.contains(action) && !changes_nothing(state, action));
    missing
}

#[test]
fn everything_a_page_offers_is_in_find_too() {
    let mut control = control();
    let places = places(&control);
    assert!(places.len() >= 9, "a crash, a load and a setting are on the list: {places:?}");
    for place in places {
        for ask in [false, true] {
            control.act(Action::Go(place.clone()));
            control.state.ask = ask;
            assert!(offered(&control.state).len() > 5, "{place:?} was not drawn");
            assert_eq!(missing(&control.state), [], "on {place:?}, with Ask open: {ask}");
        }
    }
}

#[test]
fn everything_about_a_variables_changes_is_in_find_too() {
    let mut control = control();
    control.act(Action::Go(Place::Case("crash".into())));
    control.act(Action::Moment(2));
    let watch = Action::Watch("length".into());
    assert!(offered(&control.state).contains(&watch), "at the crash");
    assert_eq!(missing(&control.state), []);
    control.act(Action::Moment(0));
    assert!(!offered(&control.state).contains(&watch), "it is another call's variable there");

    control.act(watch);
    assert!(offered(&control.state).contains(&Action::Watching(false)));
    assert_eq!(missing(&control.state), []);
}

#[test]
fn every_step_of_writing_a_change_is_in_find_too() {
    let mut control = control();
    control.act(Action::Go(Place::Settings));
    let build = control.state.can_apply().expect("the best build passed").to_string();
    for tier in [TrustTier::Observe, TrustTier::Tune] {
        control.act(Action::SetTier(tier));
        control.act(Action::Propose(build.clone()));
        assert!(control.state.proposal.is_some());
        assert!(offered(&control.state).contains(&Action::PutAway));
        assert_eq!(missing(&control.state), [], "at {tier:?}");
    }
}

#[test]
fn a_build_that_failed_its_checks_is_offered_nowhere() {
    let mut control = control();
    control.act(Action::Go(Place::Settings));
    control.act(Action::Configuration("build-3".into()));
    let failed = Action::Propose("build-3".into());
    assert_eq!(control.state.can_apply(), None);
    assert!(!offered(&control.state).contains(&failed));
    assert!(control.state.commands("").iter().all(|command| command.action != failed));
}

#[test]
fn the_flags_of_a_page_are_copied_and_never_written() {
    let can = [Capability::LoadTime, Capability::SizeAttribution, Capability::ConfigurationSweep];
    let engine = ScriptedEngine::new()
        .with_target("web::shop", "bundle", &can)
        .with_sizes(&[("lodash", Owner::Dependency, 900), ("src/a.ts", Owner::Yours, 10)])
        .with_page_sweep("web::shop", 3)
        .finishing();
    let mut control = Control::new(Arc::new(engine), "shop");
    control.act(Action::SetTier(TrustTier::Tune));
    control.act(Action::Check(Question::Settings));
    for place in places(&control) {
        control.act(Action::Go(place.clone()));
        assert_eq!(missing(&control.state), [], "on {place:?}");
        assert_eq!(control.state.can_apply(), None);
    }

    control.act(Action::Go(Place::Settings));
    control.act(Action::Configuration("build-1".into()));
    let copy = Action::CopyPatch("build-1".into());
    assert!(offered(&control.state).contains(&copy));
    let copied = control.act(copy);
    assert!(
        matches!(&copied, Some(crate::control::Effect::Copy(text)) if text == "--target=es2016")
    );

    // There is nothing to add to what they have.
    control.act(Action::Configuration("build-0".into()));
    let copy = Action::CopyPatch("build-0".into());
    assert!(!offered(&control.state).contains(&copy));
}

#[test]
fn a_page_whose_flags_are_not_enough_is_handed_the_whole_command() {
    const WHOLE: &str = "BROWSERSLIST='chrome >= 94' webpack --mode production";
    let can = [Capability::SizeAttribution, Capability::ConfigurationSweep];
    let engine = ScriptedEngine::new()
        .with_target("web::shop", "bundle", &can)
        .with_page_sweep_by_hand("web::shop", WHOLE)
        .finishing();
    let mut control = Control::new(Arc::new(engine), "shop");
    control.act(Action::SetTier(TrustTier::Tune));
    control.act(Action::Check(Question::Settings));
    control.act(Action::Go(Place::Settings));
    control.act(Action::Configuration("build-1".into()));
    assert_eq!(missing(&control.state), []);
    let copied = control.act(Action::CopyPatch("build-1".into()));
    assert!(matches!(&copied, Some(crate::control::Effect::Copy(text)) if text == WHOLE));
}

#[test]
fn a_build_cargo_toml_cannot_describe_is_a_command_to_copy() {
    let engine = ScriptedEngine::new()
        .with_target("app::app", "bin", EVERYTHING)
        .with_sweep_by_hand("app::app", "cargo +nightly build")
        .finishing();
    let mut control = Control::new(Arc::new(engine), "app");
    control.act(Action::SetTier(TrustTier::Tune));
    control.act(Action::Go(Place::Settings));
    control.act(Action::Configuration("build-1".into()));
    assert_eq!(control.state.can_apply(), None, "there is nothing to write");
    let copy = Action::CopyPatch("build-1".into());
    assert!(offered(&control.state).contains(&copy));
    assert_eq!(missing(&control.state), []);
    assert!(matches!(
        control.act(copy),
        Some(crate::control::Effect::Copy(text)) if text == "cargo +nightly build"
    ));

    control.act(Action::Configuration("build-0".into()));
    assert_eq!(control.state.can_apply(), Some("build-0"), "the other is written as ever");
}

#[test]
fn a_file_somebody_sent_is_read_and_offers_nothing_that_needs_the_project() {
    let engine = Arc::new(
        ScriptedEngine::new()
            .with_target("app::app", "bin", EVERYTHING)
            .with_sizes(&[("app", Owner::Yours, 500), ("core", Owner::Std, 400)])
            .with_earlier_sizes(&[("app", Owner::Yours, 300)])
            .with_sweep("app::app", 3, 1)
            .as_a_file()
            .finishing(),
    );
    let mut control = Control::new(Arc::clone(&engine) as Arc<dyn Engine>, "app.binmap.json");
    assert!(control.state.list.unchecked.is_empty(), "there is nothing to check it on");
    assert!(!control.state.list.cases.is_empty());
    for place in places(&control) {
        control.act(Action::Go(place.clone()));
        let found = control.state.commands("").into_iter().map(|command| command.action);
        let asked: Vec<Action> = offered(&control.state)
            .into_iter()
            .chain(found)
            .filter(|action| action.needs_the_project())
            .collect();
        assert_eq!(asked, [], "on {place:?}");
        assert_eq!(missing(&control.state), [], "on {place:?}");
    }
    // Ctrl R is a shortcut and not a button.
    control.act(Action::MeasureAgain);
    assert!(engine.started.lock().unwrap().is_empty());
    assert!(control.state.notice.as_ref().unwrap().bad);
}

#[test]
fn a_change_is_read_before_it_is_tried_and_copied_only_where_it_passed() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().canonicalize().unwrap().join("smaller.diff");
    let text = "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1 +1 @@\n-old\n+new\n";
    std::fs::write(&path, text).unwrap();
    for (tests, size) in [
        (GateResult::Passed, Some(460_000)),
        (GateResult::Skipped { reason: "there are none".into() }, Some(460_000)),
        (GateResult::Failed, Some(460_000)),
        (GateResult::Failed, None),
    ] {
        let can = [Capability::SizeAttribution, Capability::SourceChange];
        let engine = Arc::new(
            ScriptedEngine::new()
                .with_target("app::app", "bin", &can)
                .finding_change(size, tests.clone())
                .finishing(),
        );
        let started = || engine.started.lock().unwrap().len();
        let mut control = Control::new(Arc::clone(&engine) as Arc<dyn Engine>, "app");
        let try_it = Action::Go(Place::Change);
        assert!(offered(&control.state).contains(&try_it));
        control.act(try_it);
        assert!(!offered(&control.state).contains(&Action::TryChange), "there is none yet");
        assert_eq!(missing(&control.state), []);

        control.act(Action::ReadChange(path.clone()));
        assert_eq!(started(), 0, "reading it runs nothing");
        assert!(offered(&control.state).contains(&Action::TryChange));
        assert_eq!(missing(&control.state), []);

        // Somebody edits it between the reading and the trying.
        std::fs::write(&path, text.replace("new", "other")).unwrap();
        control.act(Action::TryChange);
        assert_eq!(started(), 0, "what would run is not what was read");
        assert!(control.state.change.as_ref().unwrap().text.contains("other"));
        std::fs::write(&path, text).unwrap();
        control.act(Action::TryChange);

        control.act(Action::TryChange);
        assert_eq!(started(), 1);
        assert_eq!(control.state.place, Place::Change);
        assert_eq!(control.state.notice, None, "the page says it");
        let copies = offered(&control.state).contains(&Action::CopyChange);
        assert_eq!(copies, tests != GateResult::Failed, "{tests:?}");
        assert_eq!(control.act(Action::CopyChange).is_some(), copies);
        assert_eq!(missing(&control.state), []);

        // Somebody who went elsewhere is told that it ended.
        control.act(Action::Go(Place::Summary));
        control.act(Action::TryChange);
        let told = control.state.notice.as_ref().unwrap().text.clone();
        assert_eq!(told.contains("passed your checks"), copies, "{told}");

        // Another reading of it is another change until it is tried.
        control.act(Action::ReadChange(path.clone()));
        assert_eq!(control.state.tried(), None);
    }
}

#[test]
fn a_file_that_is_no_change_is_refused_and_a_page_is_not_offered_one() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("notes.txt");
    std::fs::write(&path, "buy milk\n").unwrap();
    let can = [Capability::SizeAttribution, Capability::SourceChange];
    let engine = ScriptedEngine::new().with_target("app::app", "bin", &can).with_target(
        "web::shop",
        "bundle",
        &[Capability::SizeAttribution],
    );
    let mut control = Control::new(Arc::new(engine), "app");
    control.act(Action::ReadChange(path));
    assert!(control.state.notice.as_ref().unwrap().text.contains("not a change"));
    assert_eq!(control.state.change, None);
    control.act(Action::Go(Place::Change));
    control.act(Action::SelectTarget("web::shop".into()));
    assert_eq!(control.state.place, Place::Summary);
    assert!(!offered(&control.state).contains(&Action::Go(Place::Change)));
}
