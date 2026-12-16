//! Where the time goes.

use crate::dispatch::Ui;
use crate::state::{Action, AppState};
use crate::theme::MONO;
use crate::widgets::{
    self, button, code, flame, heading, mono, quiet_button, row, segmented, swatch,
};
use binmap_core::profile::{Basis, FlameFrame, ProfileReport};
use binmap_core::worklist::short_path;
use gpui_kit::prelude::*;
use gpui_kit::{
    Background, Div, FontWeight, Hsla, Stateful, div, pattern_slash, px, relative, solid_background,
};

/// Narrower than this share of the drawing and a bar is only a line.
const THINNEST: f32 = 0.003;
const PITCH: f32 = 26.;

/// The page of its own: everything the profile saw.
pub fn page(ui: &Ui, s: &AppState) -> Stateful<Div> {
    let c = ui.c;
    let Some(profile) = &s.holdings.profile else { return div().id("speed") };
    let top = div()
        .child(
            row()
                .child(heading(ui, "Where the time goes").text_size(px(21.)).line_height(px(29.)))
                .when(s.progress.is_none(), |row| {
                    let action = Action::Check(binmap_core::worklist::Question::Speed);
                    row.child(button(ui, "again", "Measure again", action))
                }),
        )
        .child(div().text_color(c.quiet).child(format!("{}.", profile.describe())))
        .child(mono(profile.command.clone()).mt(px(6.)).text_color(c.text))
        .children(
            profile
                .caveats()
                .into_iter()
                .map(|caveat| div().mt(px(10.)).text_color(c.warn).child(caveat)),
        )
        .child(evidence(ui, s))
        .child(hottest(ui, s, profile));
    widgets::page("speed", top)
}

/// The drawing and the source under it, as a page or a case shows them.
pub fn evidence(ui: &Ui, s: &AppState) -> Div {
    let Some(profile) = &s.holdings.profile else { return div() };
    let compared = profile.comparison.is_some();
    let since = compared && !s.by_owner;
    let frames = profile.graph(true);
    let shown = s.shown_flame();
    let flame = flame::layout(frames, s.zoom(), shown, THINNEST);

    let bars = flame.bars.iter().map(|bar| {
        self::bar(ui, profile, &frames[bar.index], bar, since, shown == Some(bar.index))
    });
    let mut left_out = Vec::new();
    if flame.thin > 0 {
        left_out.push(format!("{} too thin to draw", flame.thin));
    }
    if flame.passing > 0 {
        left_out.push(format!("{} that only call the next one", flame.passing));
    }

    let source = shown.and_then(|index| frames.get(index)).map(|frame| {
        match profile.listing(&frame.function) {
            Some(listing) => {
                let hottest = listing.lines.iter().max_by_key(|line| line.samples);
                let lit = hottest.filter(|line| line.samples > 0).map(|line| line.number);
                let share = |samples| profile.share(samples);
                code::listing(ui, s.root.as_deref(), listing, lit, Some(&share))
            }
            None => div().text_color(ui.c.quiet).child(format!(
                "No source is shown for {}. Binmap reads it for the functions that take the most \
                 time themselves, and this one spends it in what it calls.",
                short_path(&frame.function)
            )),
        }
    });

    div()
        .flex()
        .flex_col()
        .mt(px(22.))
        .child(
            row().min_h(px(30.)).child(legend(ui, since)).child(
                div()
                    .flex()
                    .flex_none()
                    .gap(px(8.))
                    .when(s.zoom().is_some(), |row| {
                        row.child(quiet_button(ui, "whole", "Whole program", Action::Flame(None)))
                    })
                    .when(compared, |row| {
                        let label = format!("Since {}", s.baseline());
                        row.child(segmented(
                            ui,
                            "since",
                            [
                                ("Now".into(), !since, Some(Action::Since(false))),
                                (label.into(), since, Some(Action::Since(true))),
                            ],
                        ))
                    }),
            ),
        )
        .child(
            div().relative().mt(px(10.)).w_full().h(px(flame.rows as f32 * PITCH)).children(bars),
        )
        .when(!left_out.is_empty(), |d| {
            let text = format!("Not drawn: {}.", left_out.join(", and "));
            d.child(div().mt(px(4.)).text_size(px(12.)).text_color(ui.c.quiet).child(text))
        })
        .children(source.map(|source| source.mt(px(22.))))
}

fn legend(ui: &Ui, since: bool) -> Div {
    let c = ui.c;
    let solid = solid_background;
    let entries: Vec<(Background, &'static str)> = if since {
        vec![
            (solid(c.slower), "Takes more time than it did"),
            (solid(c.heat[3]), "Takes less"),
            (solid(c.dependency), "Within noise"),
        ]
    } else {
        vec![(solid(c.act), "Your code"), (solid(c.dependency), "Everything else")]
    };
    div()
        .flex()
        .flex_wrap()
        .gap(px(14.))
        .children(entries.into_iter().map(|(fill, label)| swatch(ui, fill, label)))
        .child(swatch(ui, stripes(c.ink), "Striped: inlined by the compiler"))
}

fn stripes(ink: Hsla) -> Background {
    pattern_slash(ink.opacity(0.22), 1., 6.)
}

fn bar(
    ui: &Ui,
    profile: &ProfileReport,
    frame: &FlameFrame,
    bar: &flame::Bar,
    since: bool,
    shown: bool,
) -> Stateful<Div> {
    let c = ui.c;
    // Of the run it is compared with where time itself is, and otherwise of
    // this one, which the counts from before were brought to the size of.
    let (whole, unit) = match &profile.comparison {
        Some(compared) if compared.basis == Basis::Time => (compared.baseline_samples, "%"),
        _ => (profile.samples, " points"),
    };
    let amount = |change: i64| change as f64 * 100.0 / whole.max(1) as f64;
    let (fill, ink) = match (since, frame.change) {
        (true, _) if frame.depth == 0 => (c.dependency, c.ink),
        (true, Some(change)) if change > 0 => (c.slower, c.act_ink),
        (true, Some(_)) => (c.heat[3], c.ink),
        (false, _) if frame.yours => (c.act, c.act_ink),
        _ => (c.dependency, c.ink),
    };
    let figure = match frame.change {
        Some(change) if since => {
            let sign = if change < 0 { "−" } else { "+" };
            format!("{sign}{:.0}{unit}", amount(change).abs())
        }
        _ => format!("{:.0}%", profile.share(frame.samples) * 100.0),
    };
    // A run compared with itself is always all of it.
    let text = match frame.depth {
        0 => "Everything".to_string(),
        _ => format!("{} {figure}", short_path(&frame.function)),
    };
    let zoom = if frame.depth == 0 { None } else { Some(bar.index) };
    let element = div()
        .id(("bar", bar.index))
        .absolute()
        .top(px(bar.row as f32 * PITCH))
        .left(relative(bar.left))
        .w(relative(bar.width))
        .h(px(PITCH))
        .pr(px(2.))
        .pb(px(2.))
        .child(
            div()
                .relative()
                .flex()
                .items_center()
                .size_full()
                .rounded(px(3.))
                .overflow_hidden()
                .bg(fill)
                .border_2()
                .border_color(if shown { c.ink } else { fill })
                .when(frame.inlined, |bar| bar.child(div().absolute().inset_0().bg(stripes(ink))))
                .when(bar.width > 0.04, |bar| {
                    bar.child(
                        div()
                            .px(px(6.))
                            .min_w_0()
                            .truncate()
                            .font_family(MONO)
                            .font_weight(FontWeight::BOLD)
                            .text_size(px(12.))
                            .text_color(ink)
                            .child(text),
                    )
                }),
        );
    ui.on(element, Action::Flame(zoom))
}

/// The same thing as numbers, for whoever wants to compare them.
fn hottest(ui: &Ui, s: &AppState, profile: &ProfileReport) -> Div {
    const MOST: usize = 15;
    let c = ui.c;
    let cell = |text: String| mono(text).flex().flex_none().justify_end().w(px(110.));
    let rows = profile.hot.iter().filter(|hot| hot.self_samples > 0).take(MOST).enumerate().map(
        |(index, hot)| {
            let place = match (&hot.file, hot.line) {
                (Some(file), Some(line)) => {
                    let root = s.root.as_deref().unwrap_or_default();
                    let file = file.strip_prefix(root).unwrap_or(file).trim_start_matches('/');
                    format!("{}:{line}", file.rsplit("/library/").next().unwrap_or(file))
                }
                _ => "no source line".into(),
            };
            let widest = profile
                .logical
                .iter()
                .enumerate()
                .filter(|(_, frame)| frame.function == hot.function)
                .max_by_key(|(_, frame)| frame.samples)
                .map(|(index, _)| index);
            ui.on(
                row()
                    .id(("hot", index))
                    .py(px(6.))
                    .px(px(8.))
                    .border_t_1()
                    .border_color(c.line)
                    .hover(move |s| s.bg(c.raised)),
                Action::Flame(widest),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(mono(short_path(&hot.function)).truncate().text_color(if hot.yours {
                        c.act_text
                    } else {
                        c.ink
                    }))
                    .child(div().text_size(px(12.)).text_color(c.quiet).truncate().child(place)),
            )
            .child(
                cell(format!(
                    "{:.1}% ±{:.1}",
                    profile.share(hot.self_samples) * 100.0,
                    profile.margin(hot.self_samples) * 100.0
                ))
                .text_color(c.ink),
            )
            .child(cell(format!("{:.1}%", profile.share(hot.total_samples) * 100.0)))
        },
    );
    let head = |text: &'static str| div().flex().flex_none().justify_end().w(px(110.)).child(text);
    div()
        .flex()
        .flex_col()
        .mt(px(26.))
        .child(
            row()
                .px(px(8.))
                .pb(px(6.))
                .text_color(c.quiet)
                .child(div().flex_1().child("Function"))
                .child(head("Itself"))
                .child(head("With its calls")),
        )
        .children(rows)
}
