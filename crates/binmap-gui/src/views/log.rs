//! Everything Binmap ran, and what each command said.
//!
//! Where a doubt about any figure ends: the command can be read here, and run
//! again by hand.

use crate::dispatch::Ui;
use crate::state::{Action, AppState};
use crate::widgets::{self, button, heading, mono, row};
use binmap_core::evidence::Evidence;
use gpui_kit::prelude::*;
use gpui_kit::{Div, Stateful, div, px};

/// A sweep runs hundreds. These are the latest.
const MOST: usize = 150;
/// One command can print megabytes. The file that was saved has the rest.
const LONGEST: usize = 20_000;

pub fn page(ui: &Ui, s: &AppState) -> Stateful<Div> {
    let c = ui.c;
    let count = s.log.len();
    let shown = if s.show_all { count } else { count.min(MOST) };
    let about = match count {
        0 => "Nothing has been run yet.".to_string(),
        _ => format!(
            "{count} commands, latest first. Every figure Binmap shows was read from one of \
             these, and is kept with a fingerprint of what it said."
        ),
    };
    let body = div()
        .child(heading(ui, "Everything Binmap ran").text_size(px(21.)).line_height(px(29.)))
        .child(div().mb(px(14.)).text_color(c.quiet).child(about))
        .children(
            s.log
                .iter()
                .take(shown)
                .enumerate()
                .map(|(index, entry)| line(ui, index, entry, s.entry == Some(index))),
        )
        .when(shown < count, |d| {
            let text = format!("Show all {count}");
            d.child(div().flex().mt(px(10.)).child(button(ui, "all-log", text, Action::ShowAll)))
        });
    widgets::page("log", body)
}

fn line(ui: &Ui, index: usize, entry: &Evidence, open: bool) -> Div {
    let c = ui.c;
    let failed = entry.exit_code != 0;
    let head = ui
        .on(
            row()
                .id(("ran", index))
                .py(px(7.))
                .px(px(4.))
                .border_t_1()
                .border_color(c.line)
                .hover(move |s| s.bg(c.raised)),
            Action::Entry(index),
        )
        .child(mono(entry.invocation.command_line()).min_w_0().truncate().text_color(c.ink))
        .when(failed, |row| {
            let text = format!("ended with {}", entry.exit_code);
            row.child(div().flex_none().text_color(c.warn).child(text))
        });
    div().flex().flex_col().child(head).when(open, |d| {
        let said: String = entry.output.chars().take(LONGEST).collect();
        let cut = said.len() < entry.output.len();
        d.child(
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .p(px(12.))
                .mb(px(8.))
                .rounded(px(8.))
                .bg(c.well)
                .child(mono(entry.invocation.command_line()).text_color(c.ink))
                .child(mono(format!("{} · sha256 {}", entry.id, entry.digest)).text_color(c.quiet))
                .child(match said.trim().is_empty() {
                    true => div().text_color(c.quiet).child("It printed nothing."),
                    false => div()
                        .flex()
                        .flex_col()
                        .children(said.lines().map(|line| mono(line.to_string()).min_h(px(17.)))),
                })
                .when(cut, |d| {
                    d.child(div().text_color(c.quiet).child("The rest is too long to show here."))
                }),
        )
    })
}
