//! Buttons, marks and the few shapes a page is made of.

use crate::dispatch::Ui;
use crate::state::Action;
use crate::theme::MONO;
use binmap_core::worklist::Proof;
use gpui_kit::prelude::*;
use gpui_kit::{
    Background, Div, ElementId, FontWeight, Hsla, SharedString, Stateful, div, px, svg,
};

/// A drawing from the bundled set, in the colour of text.
pub fn icon(name: &str, size: f32, colour: Hsla) -> impl IntoElement {
    svg()
        .path(SharedString::from(format!("icons/{name}.svg")))
        .size(px(size))
        .flex_none()
        .text_color(colour)
}

pub fn chevron(ui: &Ui, down: bool) -> impl IntoElement {
    icon(if down { "chevron-down" } else { "chevron-right" }, 14., ui.c.text)
}

fn blank(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .h(px(30.))
        .px(px(12.))
        .rounded(px(8.))
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        .child(label.into())
}

/// The one thing to do on a page.
pub fn primary(
    ui: &Ui,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    action: Action,
) -> Stateful<Div> {
    let c = ui.c;
    ui.on(blank(id, label).h(px(32.)).px(px(15.)), action)
        .bg(c.act)
        .text_color(c.act_ink)
        .hover(move |s| s.bg(c.act_hover))
}

pub fn button(
    ui: &Ui,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    action: Action,
) -> Stateful<Div> {
    let c = ui.c;
    ui.on(blank(id, label), action)
        .border_1()
        .border_color(c.line_strong)
        .bg(c.raised)
        .text_color(c.ink)
        .hover(move |s| s.bg(c.hover))
        .active(move |s| s.bg(c.press))
}

/// A button that is only words until it is pointed at.
pub fn quiet_button(
    ui: &Ui,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    action: Action,
) -> Stateful<Div> {
    let c = ui.c;
    ui.on(blank(id, label), action)
        .text_color(c.ink)
        .hover(move |s| s.bg(c.hover))
        .active(move |s| s.bg(c.press))
}

/// One choice out of a few. A choice with no action is shown and cannot be
/// made.
pub fn segmented(
    ui: &Ui,
    id: &'static str,
    choices: impl IntoIterator<Item = (SharedString, bool, Option<Action>)>,
) -> Div {
    let c = ui.c;
    div()
        .flex()
        .flex_none()
        .gap(px(1.))
        .p(px(1.))
        .rounded(px(9.))
        .bg(c.well)
        .border_1()
        .border_color(c.line)
        .children(choices.into_iter().enumerate().map(|(index, (label, chosen, action))| {
            let choice = blank((id, index), label).h(px(26.)).px(px(11.)).rounded(px(7.));
            match action {
                _ if chosen => choice.bg(c.press).text_color(c.ink),
                Some(action) => {
                    ui.on(choice, action).text_color(c.quiet).hover(move |s| s.text_color(c.ink))
                }
                None => choice.text_color(c.quiet).opacity(0.5),
            }
        }))
}

/// How far something has been proven. The mark differs in shape as well as
/// colour.
pub fn proof(ui: &Ui, proof: &Proof) -> Div {
    let c = ui.c;
    let mark = div().flex_none().size(px(8.));
    let (mark, colour) = match proof {
        Proof::Unproven | Proof::Measured | Proof::Untried => {
            (mark.rounded_full().border_2().border_color(c.quiet), c.quiet)
        }
        Proof::Proven | Proof::ByHand | Proof::Applied => (mark.rounded_full().bg(c.good), c.good),
        Proof::Failed(_) => (mark.bg(c.bad), c.bad),
    };
    let label = match proof {
        // Which check is on the page; the list says that one did.
        Proof::Failed(_) => "Failed your checks".to_string(),
        other => other.label(),
    };
    div().flex().items_center().gap(px(6.)).min_w_0().text_color(colour).child(mark).child(
        div()
            .text_size(px(12.))
            .font_weight(FontWeight::SEMIBOLD)
            .min_w_0()
            .truncate()
            .child(label),
    )
}

pub fn heading(ui: &Ui, text: impl Into<SharedString>) -> Div {
    div().text_color(ui.c.ink).font_weight(FontWeight::SEMIBOLD).child(text.into())
}

pub fn mono(text: impl Into<SharedString>) -> Div {
    div().font_family(MONO).text_size(px(12.)).child(text.into())
}

/// The large number on a card.
pub fn figure(ui: &Ui, text: impl Into<SharedString>, size: f32) -> Div {
    div()
        .font_family(MONO)
        .font_weight(FontWeight::BOLD)
        .text_size(px(size))
        .line_height(px(size * 1.4))
        .text_color(ui.c.ink)
        .whitespace_nowrap()
        .truncate()
        .child(text.into())
}

pub fn card(ui: &Ui) -> Div {
    div().flex().flex_col().min_w_0().p(px(14.)).rounded(px(10.)).bg(ui.c.raised)
}

/// A line with something at each end.
pub fn row() -> Div {
    div().flex().items_center().justify_between().gap(px(12.)).min_w_0()
}

/// A colour and what it stands for.
pub fn swatch(ui: &Ui, fill: Background, label: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .text_size(px(12.))
        .text_color(ui.c.quiet)
        .child(
            div()
                .size(px(12.))
                .rounded(px(3.))
                .bg(ui.c.made)
                .child(div().size_full().rounded(px(3.)).bg(fill)),
        )
        .child(label.into())
}

/// A page that scrolls, keeping its text to a readable width. `id` should
/// name what the page is about, so that a new subject starts at its top.
pub fn page(id: impl Into<ElementId>, content: Div) -> Stateful<Div> {
    div()
        .id(id)
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_y_scroll()
        .child(content.flex().flex_col().w_full().max_w(px(1072.)).px(px(26.)).py(px(20.)))
}
