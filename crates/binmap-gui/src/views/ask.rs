//! Asking something that thinks.
//!
//! Shows not only what it said but how it got there and what was refused: a
//! panel with only conclusions in it would make a model look more reliable
//! than it is. Whoever comes from outside Binmap is labelled as such, because
//! the check on what it says is weaker.

use super::panel as sheet;
use crate::dispatch::Ui;
use crate::state::{Action, AppState, AtKeys, Overlay};
use crate::widgets::{button, heading, icon, mono, primary, quiet_button, row};
use binmap_core::reasoner::{Mode, Reasoner};
use binmap_core::transcript::{CallStatus, StopReason, TranscriptEvent};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Div, SharedString, div, px};

pub fn panel(ui: &Ui, s: &AppState) -> Div {
    let c = ui.c;
    let events = s.transcript.events();
    let working = !events.is_empty() && s.transcript.stop_reason().is_none();

    let body = div()
        .id("ask-panel")
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .px(px(18.))
        .pb(px(16.))
        .child(div().text_color(c.quiet).child(
            "It reads what Binmap measured, and may only claim what that shows. What was refused \
             is listed too.",
        ))
        .child(heading(ui, "Who should think about it").mt(px(18.)).mb(px(6.)))
        .children(s.reasoner.available.iter().map(|r| reasoner(ui, r, r.id == s.reasoner.selected)))
        .children(
            s.reasoner_refusal
                .clone()
                .map(|refusal| div().mt(px(8.)).text_color(c.warn).child(refusal)),
        )
        .child(div().flex().mt(px(8.)).child(button(
            ui,
            "keys",
            "Keys",
            Action::Open(Overlay::Keys(AtKeys::List)),
        )))
        .child(heading(ui, "What it will be asked").mt(px(18.)).mb(px(4.)))
        .child(div().child(crate::control::question_for(s)))
        .child(div().flex().mt(px(12.)).child(start(ui, s, working)))
        .when(!events.is_empty(), |d| {
            d.child(
                row()
                    .mt(px(20.))
                    .mb(px(6.))
                    .child(heading(ui, "What happened"))
                    .child(div().text_size(px(12.)).text_color(c.quiet).child(s.cost.label())),
            )
            .children(events.iter().map(|event| entry(ui, event)))
        });
    sheet(ui)
        .flex_none()
        .w(px(360.))
        .child(
            row()
                .flex_none()
                .pl(px(18.))
                .pr(px(10.))
                .py(px(10.))
                .child(heading(ui, "Ask").text_size(px(18.)))
                .child(
                    quiet_button(ui, "close-ask", "", Action::ToggleAsk)
                        .px(px(8.))
                        .child(icon("close", 14., c.text)),
                ),
        )
        .child(body)
}

fn start(ui: &Ui, s: &AppState, working: bool) -> AnyElement {
    let quiet = |text: &'static str| div().text_color(ui.c.quiet).child(text).into_any_element();
    if working {
        return quiet("Working on it.");
    }
    if !s.reasoner.uses_a_model() {
        return quiet("Choose one of them above first.");
    }
    if s.progress.is_some() {
        return quiet("Waiting for what is running to finish.");
    }
    primary(ui, "start", "Ask this", Action::StartReasoning).into_any_element()
}

fn reasoner(ui: &Ui, reasoner: &Reasoner, chosen: bool) -> AnyElement {
    let c = ui.c;
    let usable = reasoner.is_selectable();
    let mut about = match &reasoner.unavailable {
        Some(reason) => reason.describe(),
        None => reasoner.price_label(),
    };
    // Where the code goes is said where the choice is made, not in a
    // settings page.
    if reasoner.cloud && usable {
        about = format!("Sends your code off this computer, {about}");
    }
    if reasoner.mode == Mode::External {
        about = format!("Outside agent, checked less strictly. {about}");
    }
    let mark = div().flex_none().mt(px(3.)).size(px(13.)).rounded_full().border_2();
    let line = div()
        .id(SharedString::from(format!("reasoner-{}", reasoner.id)))
        .flex()
        .gap(px(10.))
        .px(px(8.))
        .py(px(6.))
        .rounded(px(8.))
        .when(chosen, |row| row.bg(c.press))
        .child(match chosen {
            true => mark.border_color(c.act).bg(c.act),
            false => mark.border_color(if usable { c.quiet } else { c.line_strong }),
        })
        .child(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .child(
                    div()
                        .text_color(if usable { c.ink } else { c.quiet })
                        .child(reasoner.display.clone()),
                )
                .child(div().text_size(px(12.)).text_color(c.quiet).child(about)),
        );
    match usable {
        true => ui
            .on(line, Action::SelectReasoner(reasoner.id.clone()))
            .hover(move |s| s.bg(c.hover))
            .into_any_element(),
        // Listed with its reason rather than hidden.
        false => line.into_any_element(),
    }
}

fn entry(ui: &Ui, event: &TranscriptEvent) -> Div {
    let c = ui.c;
    let colour = match event {
        TranscriptEvent::ClaimAccepted { .. } => c.good,
        TranscriptEvent::ClaimRejected { .. }
        | TranscriptEvent::ToolResult { status: CallStatus::Failed, .. } => c.bad,
        TranscriptEvent::Finished { reason, .. } => match reason {
            StopReason::Concluded => c.good,
            StopReason::Failed { .. } => c.bad,
            _ => c.warn,
        },
        _ => c.quiet,
    };
    let mark = match event {
        // The mark every inferred claim in the application has.
        TranscriptEvent::ClaimAccepted { .. } => "◆",
        TranscriptEvent::ClaimRejected { .. } => "■",
        _ => "○",
    };
    div()
        .flex()
        .gap(px(10.))
        .py(px(7.))
        .border_t_1()
        .border_color(c.line)
        .child(div().flex_none().w(px(12.)).text_color(colour).child(mark))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(div().child(event.headline()))
                .when(event.origin().needs_badge(), |d| {
                    d.child(
                        div().text_size(px(12.)).text_color(c.warn).child("From outside Binmap"),
                    )
                })
                .children(
                    detail(event).map(|text| {
                        mono(text).text_color(c.quiet).max_h(px(160.)).overflow_hidden()
                    }),
                ),
        )
}

/// What an entry says beyond its first line.
fn detail(event: &TranscriptEvent) -> Option<String> {
    match event {
        // Half of what makes it a hypothesis, so it is always shown.
        TranscriptEvent::Hypothesis { refuted_by, .. } => {
            Some(format!("Would be wrong if: {refuted_by}"))
        }
        TranscriptEvent::ToolCall { arguments, .. } => {
            Some(arguments.to_string()).filter(|text| text != "{}")
        }
        TranscriptEvent::Message { text, .. } | TranscriptEvent::Thought { text, .. } => {
            let rest = text.lines().skip(1).collect::<Vec<_>>().join(" ");
            (!rest.trim().is_empty()).then_some(rest)
        }
        _ => None,
    }
}
