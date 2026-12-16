//! How long the page takes to load, and what on.

use crate::dispatch::Ui;
use crate::state::AppState;
use crate::theme::MONO;
use crate::widgets::{card, mono, row, swatch};
use binmap_core::load::{FileLoad, LoadReport, Spread, milliseconds};
use binmap_core::worklist::bytes;
use gpui_kit::prelude::*;
use gpui_kit::{Div, div, px, relative, solid_background};

pub fn evidence(ui: &Ui, s: &AppState) -> Div {
    let Some(load) = &s.holdings.load else { return div() };
    div()
        .flex()
        .flex_col()
        .child(parts(ui, load))
        .child(files(ui, load))
        .child(card(ui).mt(px(18.)).text_color(ui.c.text).child(advice(load)))
}

/// Each part begins where the one above ends, so together they are the whole.
fn parts(ui: &Ui, load: &LoadReport) -> Div {
    let c = ui.c;
    let script = load.script_ms();
    let rest: f64 =
        load.phases.iter().filter(|p| !p.phase.is_script()).map(|p| p.time.median).sum();
    let mut before = 0.0;
    let lines = load.phases.iter().map(|part| {
        let from = before;
        let share = load.share(part.time.median);
        before += share;
        div()
            .flex()
            .items_center()
            .gap(px(14.))
            .h(px(30.))
            .child(div().flex_none().w(px(150.)).text_color(c.ink).child(part.phase.label()))
            .child(
                div().relative().flex_1().min_w_0().h(px(14.)).child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(relative(from as f32))
                        .w(relative(share as f32))
                        // One that took next to nothing is still on the list.
                        .min_w(px(2.))
                        .rounded(px(2.))
                        .bg(if part.phase.is_script() { c.act } else { c.line_strong }),
                ),
            )
            .child(
                div().flex().flex_none().w(px(150.)).justify_end().child(mono(spread(&part.time))),
            )
    });
    div().flex().flex_col().mt(px(18.)).children(lines).child(
        row()
            .mt(px(10.))
            .text_size(px(12.))
            .text_color(c.quiet)
            .child(
                div()
                    .flex()
                    .gap(px(14.))
                    .child(swatch(
                        ui,
                        solid_background(c.act),
                        format!("JavaScript, {}", milliseconds(script)),
                    ))
                    .child(swatch(
                        ui,
                        solid_background(c.line_strong),
                        format!("Everything else, {}", milliseconds(rest)),
                    )),
            )
            .child(load.conditions()),
    )
}

/// `214 ms ±18 ms`. A time is never without it.
fn spread(time: &Spread) -> String {
    format!("{} ±{}", milliseconds(time.median), milliseconds(time.half()))
}

fn files(ui: &Ui, load: &LoadReport) -> Div {
    /// Beyond these are icons and the like.
    const MOST: usize = 12;
    let c = ui.c;
    let cell = |width: f32| div().flex().flex_none().justify_end().w(px(width));
    let line = |file: &FileLoad| {
        let script = file.parse_and_compile.median + file.run.median > 0.0;
        let time =
            |spread: &Spread| if script { milliseconds(spread.median) } else { String::new() };
        let number =
            |width: f32, text: String| cell(width).font_family(MONO).text_size(px(12.)).child(text);
        div()
            .flex()
            .items_center()
            .gap(px(12.))
            .h(px(27.))
            .px(px(8.))
            .border_t_1()
            .border_color(c.line)
            .child(div().flex_1().min_w_0().truncate().text_color(c.ink).child(file.path.clone()))
            .child(div().flex_none().w(px(64.)).child(if file.first { "First" } else { "Later" }))
            .child(number(66., bytes(file.bytes)))
            .child(number(
                76.,
                load.milliseconds_for(file.bytes).map(milliseconds).unwrap_or_default(),
            ))
            .child(number(116., time(&file.parse_and_compile)))
            .child(number(60., time(&file.run)))
    };
    let more = load.files.len().saturating_sub(MOST);
    div()
        .flex()
        .flex_col()
        .mt(px(24.))
        .children((!load.files.is_empty()).then(|| {
            div()
                .flex()
                .gap(px(12.))
                .px(px(8.))
                .pb(px(6.))
                .text_color(c.quiet)
                .child(div().flex_1().child("File"))
                .child(div().flex_none().w(px(64.)).child("Asked for"))
                .child(cell(66.).child("Download"))
                .child(cell(76.).child("On its own"))
                .child(cell(116.).child("Parse and compile"))
                .child(cell(60.).child("Run"))
        }))
        .children(load.files.iter().take(MOST).map(line))
        .when(more > 0, |list| {
            let left: u64 = load.files.iter().skip(MOST).map(|file| file.bytes).sum();
            list.child(
                div()
                    .px(px(8.))
                    .pt(px(8.))
                    .text_color(c.quiet)
                    .child(format!("And {more} smaller files, {}", bytes(left))),
            )
        })
}

fn advice(load: &LoadReport) -> String {
    let noise = match load.noise() * 100.0 {
        share if share < 1.0 => "by less than 1%".to_string(),
        share => format!("by about {share:.0}%"),
    };
    let blocks = match load.limit_ms {
        Some(limit) => {
            format!("Your binmap.toml sets a limit of {}.", milliseconds(limit))
        }
        None => "It is not a check unless you set [load] limit-ms in binmap.toml.".into(),
    };
    format!(
        "Load time varied {noise} between these loads, and varies more between computers. {blocks} \
         Download size does not vary, and is the better check."
    )
}
