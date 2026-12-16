//! The program in one page: what is wrong, what changed, what it is made of.

use super::browse::{groups, painted};
use crate::dispatch::Ui;
use crate::state::{Action, AppState, Place};
use crate::widgets::{self, button, card, chevron, figure, heading, primary, row, segmented};
use binmap_core::map::{Lens, area_of, cells};
use binmap_core::worklist::{Case, Group, Moved, Question, Score, Subject, bytes, short_path};
use gpui_kit::prelude::*;
use gpui_kit::{Div, FontWeight, Stateful, div, px, relative};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn page(ui: &Ui, s: &AppState) -> Stateful<Div> {
    let c = ui.c;
    let list = s.summary();
    let top = div()
        .flex()
        .flex_col()
        .child(heading(ui, list.headline.clone()).text_size(px(25.)).line_height(px(32.)))
        .child(div().mt(px(4.)).text_color(c.quiet).child(about(s)))
        .child(div().flex().gap(px(8.)).mt(px(18.)).children(first_step(ui, s)));

    let mut page = div().child(top);
    if s.target().is_some() {
        page = page.child(
            row()
                .mt(px(22.))
                .mb(px(10.))
                .child(heading(
                    ui,
                    match s.has_baseline() {
                        true => "Before and after",
                        false => "Where it stands",
                    },
                ))
                .when(s.has_baseline(), |row| {
                    let against = format!("Against {}", s.baseline());
                    row.child(segmented(
                        ui,
                        "against",
                        [
                            (against.into(), !s.on_its_own, Some(Action::Compare(true))),
                            ("On its own".into(), s.on_its_own, Some(Action::Compare(false))),
                        ],
                    ))
                }),
        );
        page = page.child(
            div()
                .flex()
                .gap(px(8.))
                .children(list.scores.iter().map(|score| score_card(ui, s, score))),
        );
    }
    if !list.faster_or_slower.is_empty() || !list.bigger_or_smaller.is_empty() {
        page = page
            .child(heading(ui, format!("What moved since {}", s.baseline())).mt(px(26.)))
            .children(moved(ui, "Share of CPU time", &list.faster_or_slower, |name| {
                let id = format!("slower-{name}");
                let action = match s.list.case(&id) {
                    Some(_) => Action::Go(Place::Case(id)),
                    None => Action::Region(Some(area_of(name))),
                };
                (short_path(name), action)
            }))
            .children(moved(ui, "Size", &list.bigger_or_smaller, |name| {
                (name.to_string(), Action::Region(Some(name.to_string())))
            }));
    }
    page = page.children(made_of(ui, s));
    widgets::page("summary", page)
}

/// Which program, and when it was last measured.
fn about(s: &AppState) -> String {
    let Some(target) = s.target() else {
        return "This folder has no program or library that Binmap can measure.".into();
    };
    let kind = if target.kind == "bin" { "program" } else { target.kind.as_str() };
    let mut about = format!("{}, a {kind} in {}.", target.name, target.package);
    if let Some(profile) = &s.holdings.profile {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs());
        about += &format!(" Speed measured {}", ago(profile.taken_unix, now));
        if let Some(commit) = &profile.commit {
            about += &format!(" at {commit}");
        }
        about.push('.');
    }
    about
}

fn ago(then: u64, now: u64) -> String {
    let count = |n: u64, what: &str| format!("{n} {what}{} ago", if n == 1 { "" } else { "s" });
    match now.saturating_sub(then) {
        s if s < 60 => "just now".into(),
        s if s < 3_600 => count(s / 60, "minute"),
        s if s < 86_400 => count(s / 3_600, "hour"),
        s => count(s / 86_400, "day"),
    }
}

fn first_step(ui: &Ui, s: &AppState) -> Vec<Stateful<Div>> {
    let start = |case: &Case| match &case.subject {
        Subject::Crash => "Start with the crash".to_string(),
        Subject::Load => "See what the load time goes on".into(),
        Subject::Slowdown { .. } => "Start with the slowdown".into(),
        Subject::Settings { .. } => {
            format!("See how to save {}", case.figure.trim_start_matches('−'))
        }
        Subject::Copies { .. } => "See the repeated code".into(),
        Subject::Weight { .. } => "See what may not be needed".into(),
    };
    let mut steps = Vec::new();
    let first = s.list.cases.iter().find(|case| case.group < Group::DidNotHold);
    if let Some(case) = first {
        steps.push(primary(ui, "first", start(case), Action::Go(Place::Case(case.id.clone()))));
    } else if s.list.unchecked.contains(&Question::Size) && s.progress.is_none() {
        steps.push(primary(ui, "first", "See what takes the space", Action::Check(Question::Size)));
    } else if s.list.unchecked.contains(&Question::Load) && s.progress.is_none() {
        steps.push(primary(ui, "first", "See how fast it loads", Action::Check(Question::Load)));
    }
    if s.can_measure_again() && s.progress.is_none() {
        steps.push(button(ui, "again", "Measure again", Action::MeasureAgain).h(px(32.)));
    }
    steps
}

fn score_card(ui: &Ui, s: &AppState, score: &Score) -> Stateful<Div> {
    let c = ui.c;
    let h = &s.holdings;
    // A card leads to what it was read from, once there is such a thing.
    let leads_to = match score.label {
        "Size" => h.attribution.as_ref().map(|_| Action::Lens(Lens::Size)),
        "CPU time" => h.profile.as_ref().map(|_| Action::Go(Place::Speed)),
        "Load time" | "First download" | "JavaScript" => {
            h.load.as_ref().map(|_| Action::Go(Place::Case("load".into())))
        }
        "Tests" => h.sweep.as_ref().map(|_| Action::Go(Place::Settings)),
        "Crashes" => h.crash.as_ref().map(|_| Action::Go(Place::Case("crash".into()))),
        _ => None,
    };
    let note = match score.better {
        Some(true) => c.good,
        Some(false) => c.bad,
        None => c.quiet,
    };
    let bars = score.bars.map(|(before, now)| {
        let most = before.max(now).max(1.0);
        let bar = |share: f64, fill| {
            div().h(px(4.)).rounded(px(2.)).bg(fill).w(relative((share / most) as f32))
        };
        div()
            .flex()
            .flex_col()
            .gap(px(3.))
            .mt(px(12.))
            .child(bar(before, c.dependency))
            .child(bar(now, c.act))
    });
    let card = card(ui)
        .id(score.label)
        .flex_1()
        .flex_basis(px(0.))
        .min_h(px(115.))
        .child(
            row()
                .child(div().text_color(c.quiet).child(score.label))
                .when(leads_to.is_some(), |row| row.child(chevron(ui, false))),
        )
        .child(
            // Words are longer than figures, and a card is narrow beside Ask.
            match score.value.contains(|c: char| c.is_ascii_digit()) {
                true => figure(ui, score.value.clone(), 20.),
                false => figure(ui, score.value.clone(), 16.).line_height(px(28.)),
            },
        )
        .child(div().text_color(note).child(score.note.clone()))
        .children(bars);
    match leads_to {
        Some(action) => ui.on(card, action).hover(move |s| s.bg(c.hover)),
        None => card,
    }
}

fn moved(
    ui: &Ui,
    title: &'static str,
    changes: &[Moved],
    read: impl Fn(&str) -> (String, Action),
) -> Option<Div> {
    let c = ui.c;
    let rows = changes.iter().enumerate().map(|(index, change)| {
        let (name, action) = read(&change.name);
        let (bar, ink) = if change.worse { (c.slower, c.bad) } else { (c.act, c.good) };
        ui.on(
            div()
                .id((title, index))
                .flex()
                .items_center()
                .gap(px(12.))
                .h(px(32.))
                .px(px(8.))
                .border_t_1()
                .border_color(c.line)
                .hover(move |s| s.bg(c.raised)),
            action,
        )
        .child(heading(ui, name).w(relative(0.3)).flex_none().min_w_0().truncate())
        .child(div().flex_1().child(
            div().h(px(8.)).rounded(px(2.)).bg(bar).w(relative(change.weight.max(0.01) as f32)),
        ))
        .child(
            div()
                .flex()
                .flex_none()
                .justify_end()
                .w(px(96.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(ink)
                .child(change.change.clone()),
        )
        .child(chevron(ui, false))
    });
    (!changes.is_empty()).then(|| {
        div()
            .flex()
            .flex_col()
            .mt(px(12.))
            .child(div().px(px(8.)).pb(px(6.)).text_color(c.quiet).child(title))
            .children(rows)
    })
}

/// The program as one strip, so its shape is known before the map is opened.
fn made_of(ui: &Ui, s: &AppState) -> Option<Div> {
    /// Below this share of the strip a name does not fit.
    const NAMED: f64 = 0.06;
    let c = ui.c;
    let attribution = s.holdings.attribution.as_ref()?;
    let cells = cells(Lens::Size, &s.holdings.readings());
    let whole = attribution.attributed_bytes.max(1) as f64;
    let strip = groups(&cells).into_iter().map(|(owner, total, cells)| {
        let (_, ink) = c.owner(owner);
        let share = total as f64 / whole;
        let tiles = cells.iter().filter(|cell| cell.bytes as f64 / whole > 0.004).enumerate().map(
            |(index, cell)| {
                let part = cell.bytes as f64 / whole;
                ui.on(
                    painted(div(), &c, owner).id((owner.label(), index)),
                    Action::Region(Some(cell.name.clone())),
                )
                .flex()
                .items_center()
                .h_full()
                .w(relative((cell.bytes as f64 / total.max(1) as f64) as f32))
                .min_w(px(1.))
                .px(px(if part > NAMED { 7. } else { 0. }))
                .rounded(px(4.))
                .overflow_hidden()
                .text_color(ink)
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .when(part > NAMED, |tile| {
                    tile.child(div().min_w_0().truncate().child(cell.name.clone()))
                })
            },
        );
        div()
            .flex()
            .flex_col()
            .min_w(px(40.))
            .w(relative(share as f32))
            .gap(px(5.))
            .child(
                div()
                    .flex()
                    .gap(px(4.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(heading(ui, owner.label()))
                    .when(share > 0.15, |label| {
                        label.child(
                            div().min_w_0().truncate().text_color(c.quiet).child(bytes(total)),
                        )
                    }),
            )
            .child(div().flex().gap(px(2.)).h(px(48.)).children(tiles))
    });
    Some(
        div()
            .flex()
            .flex_col()
            .mt(px(26.))
            .gap(px(8.))
            .child(
                row()
                    .child(heading(
                        ui,
                        format!("What the {} is made of", bytes(attribution.attributed_bytes)),
                    ))
                    .child(button(ui, "browse", "Browse the program", Action::Go(Place::Map))),
            )
            .child(div().flex().gap(px(8.)).children(strip)),
    )
}

#[cfg(test)]
mod tests {
    use super::ago;

    #[test]
    fn a_time_is_said_the_way_a_person_would() {
        assert_eq!(ago(100, 110), "just now");
        assert_eq!(ago(0, 60), "1 minute ago");
        assert_eq!(ago(0, 7_300), "2 hours ago");
        assert_eq!(ago(0, 200_000), "2 days ago");
        assert_eq!(ago(50, 0), "just now", "a clock that went back is not a crash");
    }
}
