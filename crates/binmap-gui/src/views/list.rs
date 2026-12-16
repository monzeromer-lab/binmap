//! The list of things worth doing. The spine of the application.

use super::panel;
use crate::dispatch::Ui;
use crate::state::{Action, AppState, Place};
use crate::theme::MONO;
use crate::widgets::{button, heading, proof, quiet_button, row};
use binmap_core::worklist::{Case, Group, Question};
use gpui_kit::prelude::*;
use gpui_kit::{Div, FontWeight, Stateful, div, px};

pub fn list(ui: &Ui, s: &AppState) -> Div {
    let c = ui.c;
    let mut rows =
        div().id("list").flex().flex_col().flex_1().min_h_0().overflow_y_scroll().p(px(6.));

    let open = s.list.open();
    let here = s.place == Place::Summary;
    rows = rows.child(
        ui.on(line(ui, "summary", here), Action::Go(Place::Summary))
            .flex()
            .items_center()
            .justify_between()
            .child(heading(ui, "Summary"))
            .when(open > 0, |r| {
                let ink = if here { c.ink } else { c.quiet };
                r.child(div().text_color(ink).child(format!("{open} to look at")))
            }),
    );

    for group in Group::ALL {
        let mut cases = s.list.cases.iter().filter(|case| case.group == group).peekable();
        if cases.peek().is_some() {
            rows = rows.child(title(ui, group.label()));
            rows = rows.children(cases.map(|case| entry(ui, s, case)));
        }
    }
    if !s.list.unchecked.is_empty() {
        rows = rows.child(title(ui, "Not checked yet"));
        rows = rows.children(s.list.unchecked.iter().map(|question| unchecked(ui, s, *question)));
    }
    let foot = div()
        .flex()
        .flex_none()
        .gap(px(4.))
        .p(px(6.))
        .border_t_1()
        .border_color(c.line)
        .child(quiet_button(ui, "machine", "This computer", Action::Go(Place::Machine)))
        .child(quiet_button(ui, "log", "What was run", Action::Go(Place::Log)))
        .when(s.can_try_a_change(), |foot| {
            foot.child(quiet_button(ui, "change", "Try a change", Action::Go(Place::Change)))
        });
    panel(ui).flex_none().w(px(372.)).child(rows).child(foot)
}

fn title(ui: &Ui, text: &'static str) -> Div {
    div()
        .flex_none()
        .px(px(9.))
        .pt(px(16.))
        .pb(px(5.))
        .text_size(px(12.))
        .text_color(ui.c.quiet)
        .font_weight(FontWeight::SEMIBOLD)
        .child(text)
}

fn line(ui: &Ui, id: impl Into<gpui_kit::ElementId>, here: bool) -> Stateful<Div> {
    let c = ui.c;
    div().id(id).flex_none().px(px(9.)).py(px(7.)).rounded(px(7.)).map(|row| match here {
        true => row.bg(c.press),
        false => row.hover(move |s| s.bg(c.hover)),
    })
}

fn entry(ui: &Ui, s: &AppState, case: &Case) -> Stateful<Div> {
    let c = ui.c;
    let place = Place::Case(case.id.clone());
    let here = s.place == place;
    // Nothing more to do about these, so they do not compete.
    let settled = case.group >= Group::DidNotHold;
    let ink = if settled && !here { c.text } else { c.ink };
    ui.on(line(ui, gpui_kit::SharedString::from(case.id.clone()), here), Action::Go(place))
        .flex()
        .gap(px(8.))
        .child(
            div()
                .flex_none()
                .w(px(80.))
                .font_family(MONO)
                .text_size(px(12.))
                .font_weight(FontWeight::BOLD)
                .text_color(ink)
                .child(case.figure.clone()),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(div().text_color(ink).child(case.title.clone()))
                .child(proof(ui, &case.proof)),
        )
}

fn unchecked(ui: &Ui, s: &AppState, question: Question) -> Div {
    let label = if question == Question::Crash { "Choose" } else { "Check" };
    let id = ("check", question as usize);
    row()
        .flex_none()
        .px(px(9.))
        .py(px(8.))
        .child(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .child(heading(ui, question.title()))
                .child(div().text_color(ui.c.quiet).child(question.price(&s.capabilities()))),
        )
        .child(match s.progress {
            // One thing at a time, and the strip says which.
            Some(_) => div().flex_none().text_color(ui.c.quiet).child("Waiting").into_any_element(),
            None => button(ui, id, label, Action::Check(question)).w(px(74.)).into_any_element(),
        })
}
