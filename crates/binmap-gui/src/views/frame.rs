//! The title bar, and the strip that says what is running.

use crate::dispatch::Ui;
use crate::state::{Action, AppState, Overlay, Place, permission};
use crate::widgets::{button, heading, icon, quiet_button, segmented};
use gpui_kit::prelude::*;
use gpui_kit::{Div, FontWeight, div, px, relative};

pub const TITLE_BAR: f32 = 44.;

pub fn title_bar(ui: &Ui, s: &AppState) -> Div {
    let c = ui.c;
    let browsing = s.is_browsing();
    let back = match &s.last_case {
        Some(id) if browsing && s.list.case(id).is_some() => Place::Case(id.clone()),
        _ => Place::Summary,
    };
    let target = s.target().map_or("No program found".into(), |target| target.name.clone());

    let left = div()
        .flex()
        .flex_1()
        .items_center()
        .gap(px(4.))
        .min_w_0()
        .child(heading(ui, s.project.clone()).pl(px(16.)).text_size(px(14.)).whitespace_nowrap())
        .child(
            ui.on(
                div()
                    .id("target")
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .h(px(28.))
                    .px(px(8.))
                    .rounded(px(8.))
                    .min_w_0()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c.quiet)
                    .hover(move |s| s.bg(c.hover)),
                Action::Open(Overlay::Targets),
            )
            .child(div().min_w_0().truncate().child(target))
            .child(icon("chevron-down", 14., c.text)),
        )
        .when(s.has_map(), |left| {
            left.child(segmented(
                ui,
                "where",
                [
                    ("To do".into(), !browsing, Some(Action::Go(back))),
                    ("Browse".into(), browsing, Some(Action::Go(Place::Map))),
                ],
            ))
        });

    let find = ui
        .on(
            div()
                .id("find")
                .flex()
                .flex_none()
                .items_center()
                .gap(px(10.))
                .w(px(380.))
                .h(px(32.))
                .px(px(10.))
                .rounded(px(8.))
                .bg(c.sheet)
                .border_1()
                .border_color(c.line)
                .text_color(c.quiet)
                .hover(move |s| s.bg(c.raised)),
            Action::Open(Overlay::Find { query: String::new(), index: 0 }),
        )
        .child(icon("search", 14., c.quiet))
        .child(div().flex_1().child("Find or do anything"))
        .child(super::overlays::key(ui, "Ctrl K"));

    let right = div()
        .flex()
        .flex_1()
        .justify_end()
        .items_center()
        .gap(px(6.))
        .pr(px(8.))
        .child(quiet_button(ui, "ask", "Ask", Action::ToggleAsk).when(s.ask, |b| b.bg(c.press)))
        .child(
            quiet_button(ui, "permission", permission(s.tier).0, Action::Open(Overlay::Permission))
                .gap(px(6.))
                .child(icon("chevron-down", 14., c.text)),
        );

    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(12.))
        .h(px(TITLE_BAR))
        .w_full()
        .child(left)
        .child(find)
        .child(right)
}

/// What is running, or how the last thing ended. Absent when neither.
pub fn strips(ui: &Ui, s: &AppState) -> Vec<Div> {
    let c = ui.c;
    let strip = || {
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(16.))
            .mx(px(8.))
            .mb(px(8.))
            .px(px(16.))
            .py(px(8.))
            .rounded(px(12.))
    };
    let running = s.progress.as_ref().map(|progress| {
        let steps = match progress.total {
            Some(total) if total > 1 => format!("{} of {total}", progress.completed),
            _ => String::new(),
        };
        let bar = div().flex_none().w(px(220.)).h(px(4.)).rounded(px(2.)).bg(c.press);
        // Full and dim where the end is not known: it claims nothing.
        let bar = match progress.fraction() {
            Some(done) => bar.child(div().h_full().w(relative(done)).rounded(px(2.)).bg(c.act)),
            None => bar.child(div().size_full().rounded(px(2.)).bg(c.heat[2])),
        };
        strip()
            .bg(c.raised)
            .child(heading(ui, progress.title.clone()).flex_none())
            .child(bar)
            .when(!steps.is_empty(), |row| row.child(div().flex_none().child(steps)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(c.quiet)
                    .child(progress.message.clone()),
            )
            .child(match progress.stopping {
                true => div().text_color(c.quiet).child("Stopping…").into_any_element(),
                false => button(
                    ui,
                    "stop",
                    if progress.keeps { "Stop, keep these" } else { "Stop" },
                    Action::Cancel,
                )
                .into_any_element(),
            })
    });
    // Both: what was said while something runs is usually about that.
    let notice = s.notice.as_ref().map(|notice| {
        strip()
            .bg(c.raised)
            .child(
                div()
                    .flex_none()
                    .size(px(8.))
                    .rounded(px(if notice.bad { 0. } else { 4. }))
                    .bg(if notice.bad { c.bad } else { c.good }),
            )
            .child(
                div()
                    .id("notice")
                    .flex_1()
                    .min_w_0()
                    .max_h(px(160.))
                    .overflow_y_scroll()
                    .text_color(c.ink)
                    .child(notice.text.clone()),
            )
            .child(quiet_button(ui, "dismiss", "Dismiss", Action::Dismiss))
    });
    let shared = s.shared.as_ref().map(|said| {
        let text = div().flex_1().min_w_0().text_color(c.text).child(said.clone());
        strip().bg(c.raised).child(heading(ui, "Somebody's session").flex_none()).child(text)
    });
    shared.into_iter().chain(notice).chain(running).collect()
}
