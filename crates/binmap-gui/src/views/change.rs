//! A change to the source that somebody wrote: what it says, and what it did
//! to a copy of the project.
//!
//! Read first and tried second, because trying it runs what is in it.

use super::case::{action_bar, worth};
use super::settings::{outcomes, whole_diff};
use crate::dispatch::Ui;
use crate::state::{Action, AppState};
use crate::widgets::{self, button, heading, primary};
use binmap_core::facade::TriedPatch;
use binmap_core::worklist::{bytes, signed_bytes};
use gpui_kit::prelude::*;
use gpui_kit::{Div, div, px};

pub fn page(ui: &Ui, s: &AppState) -> Div {
    let c = ui.c;
    let about = match &s.change {
        None => {
            "Choose a .diff or .patch file. Binmap copies your project, builds and tests the copy \
             without the change and then with it, and says what it did to the size."
                .to_string()
        }
        Some(change) => change.path.display().to_string(),
    };
    let body = div()
        .child(heading(ui, "Try a change to the source").text_size(px(21.)).line_height(px(29.)))
        .child(div().text_color(c.quiet).child(about))
        .children(s.tried().map(|tried| {
            let (gain, unit) = size(tried);
            div()
                .child(worth(ui, &gain, &unit, cost(tried)))
                .child(outcomes(ui, &tried.report.outcomes).mt(px(26.)))
        }))
        .children(s.change.as_ref().map(|change| {
            div()
                .mt(px(26.))
                .child(heading(ui, "What it changes").mb(px(8.)))
                .child(whole_diff(ui, &change.text))
        }));
    div().flex().flex_col().size_full().child(widgets::page("change", body)).child(foot(ui, s))
}

fn size(tried: &TriedPatch) -> (String, String) {
    match tried.after {
        Some(after) => (
            signed_bytes(after as i64 - tried.before as i64),
            format!("{}, was {}", bytes(after), bytes(tried.before)),
        ),
        None => ("Does not build".into(), format!("{} without it", bytes(tried.before))),
    }
}

fn cost(tried: &TriedPatch) -> &'static str {
    match (tried.report.passed(), tried.was_tested()) {
        (true, true) => "Nothing your checks can see. Read the change before you make it.",
        (true, false) => {
            "Not known. No test ran, so this says that it builds and not that it works."
        }
        (false, _) => "It failed a check, so there is nothing to weigh up.",
    }
}

fn foot(ui: &Ui, s: &AppState) -> Div {
    let bar = action_bar(ui);
    let say = |text: String| div().flex_1().min_w_0().text_color(ui.c.quiet).child(text);
    if s.change.is_none() {
        return match s.progress {
            Some(_) => bar.child(say("Something else is running. This can start after it.".into())),
            None => bar.child(primary(ui, "choose", "Choose a file", Action::ChooseChange)),
        };
    }
    if s.progress.is_some() {
        return bar.child(say("Something is running. How far it is stands above.".into()));
    }
    let another = button(ui, "choose", "Choose another", Action::ChooseChange);
    match s.tried() {
        None => bar
            .child(primary(ui, "try", "Try it", Action::TryChange))
            .child(another)
            .child(say(
            "This runs what the change contains, so read it first. Your own files stay as they \
             are."
                .into(),
        )),
        Some(tried) if tried.report.passed() => bar
            .child(primary(ui, "copy", "Copy the command", Action::CopyChange))
            .child(another)
            .child(say(format!("Binmap does not make it from here. This does: {}", tried.by_hand))),
        Some(_) => bar.child(another).child(say("It failed a check, for the reason above.".into())),
    }
}
