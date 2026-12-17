//! One thing on the list: what it is, what it gains, what it costs, and why
//! to believe it.

use super::{crash, load, settings, speed};
use crate::dispatch::Ui;
use crate::state::{Action, AppState, Place};
use crate::widgets::{button, card, fact, figure, heading, mono, proof, quiet_button, row};
use binmap_core::map::{area_of_case, inside};
use binmap_core::worklist::{Case, Question, Subject, bytes, short_path};
use gpui_kit::prelude::*;
use gpui_kit::{Div, SharedString, div, px, relative};

pub fn page(ui: &Ui, s: &AppState, case: &Case) -> Div {
    let body = div()
        .child(top(ui, s, case))
        .child(match &case.subject {
            // These two follow the build that is selected in them.
            Subject::Settings { .. } => settings::worth(ui, s),
            _ => worth(ui, &case.figure, &case.unit, &case.cost),
        })
        .child(match &case.subject {
            Subject::Crash => crash::evidence(ui, s),
            Subject::Slowdown { .. } => speed::evidence(ui, s),
            Subject::Load => load::evidence(ui, s),
            Subject::Settings { .. } => settings::evidence(ui, s),
            Subject::Copies { generic } => copies(ui, s, generic),
            Subject::Weight { area } => files(ui, s, area.as_deref()),
        })
        .child(known(ui, s, case));
    // An answer about a variable is at the top, wherever it was asked from.
    let watched = s.holdings.watched.as_ref().and_then(|report| report.watched.as_ref());
    let subject = match (&case.subject, watched) {
        (Subject::Crash, Some(watched)) if s.watching => format!("{} {}", case.id, watched.name),
        _ => case.id.clone(),
    };
    div()
        .flex()
        .flex_col()
        .size_full()
        .child(crate::widgets::page(SharedString::from(subject), body))
        .child(match &case.subject {
            Subject::Settings { .. } => settings::actions(ui, s),
            _ => no_fix(ui, s),
        })
}

fn top(ui: &Ui, s: &AppState, case: &Case) -> Div {
    let area = area_of_case(case, &s.holdings.readings());
    let on_map = area.filter(|area| {
        s.holdings.attribution.as_ref().is_some_and(|a| a.regions.iter().any(|r| &r.name == area))
    });
    let next = s.list.after(&case.id).map(|next| next.id.clone());
    div()
        .flex()
        .flex_col()
        .child(
            row()
                .h(px(30.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(div().text_color(ui.c.quiet).child(case.group.label()))
                        .child(proof(ui, &case.proof)),
                )
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .gap(px(8.))
                        .children(next.map(|id| {
                            quiet_button(ui, "next", "Next in list", Action::Go(Place::Case(id)))
                        }))
                        .children(on_map.map(|area| {
                            button(ui, "on-map", "Show on the map", Action::Region(Some(area)))
                        })),
                ),
        )
        .child(heading(ui, case.title.clone()).mt(px(4.)).text_size(px(21.)).line_height(px(29.)))
}

/// The gain, and beside it what it costs. Never one without the other.
pub fn worth(ui: &Ui, gain: &str, unit: &str, cost: &str) -> Div {
    let c = ui.c;
    div()
        .flex()
        .gap(px(8.))
        .mt(px(16.))
        .child(
            card(ui)
                .w(relative(0.33))
                .flex_none()
                .child(figure(ui, gain.to_string(), 22.))
                .child(div().text_color(c.quiet).child(unit.to_string())),
        )
        .child(
            card(ui)
                .flex_1()
                .gap(px(4.))
                .child(div().text_color(c.quiet).child("What it costs"))
                .child(div().text_size(px(14.)).text_color(c.ink).child(cost.to_string())),
        )
}

fn known(ui: &Ui, s: &AppState, case: &Case) -> Div {
    div()
        .flex()
        .gap(px(34.))
        .mt(px(26.))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(heading(ui, "How we know").mb(px(8.)))
                .children(case.facts.iter().map(|reason| fact(ui, reason))),
        )
        .when(matches!(case.subject, Subject::Settings { .. }), |columns| {
            columns.child(settings::checks(ui, s).flex_1().min_w_0())
        })
}

/// The files of the package an entry is about.
fn files(ui: &Ui, s: &AppState, area: Option<&str>) -> Div {
    const MOST: usize = 12;
    let c = ui.c;
    let regions = s.holdings.attribution.iter().flat_map(|attribution| &attribution.regions);
    let Some(region) = regions.into_iter().find(|region| Some(region.name.as_str()) == area) else {
        return div();
    };
    let whole = region.bytes.max(1) as f32;
    div()
        .flex()
        .flex_col()
        .mt(px(22.))
        .gap(px(8.))
        .child(heading(ui, format!("Inside {}, {}", region.name, bytes(region.bytes))))
        .children(inside(region, MOST).into_iter().map(|(name, size)| {
            div()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    row()
                        .child(mono(name).min_w_0().truncate())
                        .child(mono(bytes(size)).flex_none().text_color(c.ink)),
                )
                .child(
                    div()
                        .h(px(3.))
                        .rounded(px(2.))
                        .bg(c.dependency)
                        .w(relative((size as f32 / whole).max(0.005))),
                )
        }))
}

/// Where a generic's copies sit, and what each was made for.
fn copies(ui: &Ui, s: &AppState, generic: &str) -> Div {
    /// More than this and the rest say nothing new.
    const MOST: usize = 20;
    let c = ui.c;
    let Some(attribution) = &s.holdings.attribution else { return div() };
    let area = binmap_core::map::area_of(generic);
    let region = attribution.regions.iter().find(|region| region.name == area);

    let tiles = region.map(|region| {
        let parts = inside(region, 6);
        let whole = region.bytes.max(1) as f32;
        div()
            .flex()
            .flex_col()
            .mt(px(22.))
            .gap(px(10.))
            .child(heading(ui, format!("Inside {area}, {}", bytes(region.bytes))))
            .child(div().flex().gap(px(2.)).h(px(64.)).children(parts.into_iter().map(
                |(name, size)| {
                    let (fill, ink) = match name == generic {
                        true => (c.act, c.act_ink),
                        false => (c.dependency, c.ink),
                    };
                    let share = size as f32 / whole;
                    div()
                        .flex()
                        .flex_col()
                        .justify_center()
                        .w(relative(share))
                        .min_w(px(2.))
                        .overflow_hidden()
                        .rounded(px(6.))
                        .bg(fill)
                        .text_color(ink)
                        .when(share > 0.1, |tile| {
                            tile.px(px(9.))
                                .child(div().truncate().child(short_path(&name)))
                                .child(mono(bytes(size)))
                        })
                },
            )))
    });

    let made_for = attribution.monomorphizations.iter().find(|m| m.generic_path == generic);
    let table = made_for.map(|m| {
        let rest = m.arguments.len().saturating_sub(MOST);
        div()
            .flex()
            .flex_col()
            .mt(px(22.))
            .child(heading(ui, "One copy for each of these").mb(px(8.)))
            .children(m.arguments.iter().take(MOST).map(|(types, size)| {
                row()
                    .h(px(28.))
                    .border_t_1()
                    .border_color(c.line)
                    .child(mono(types.clone()).min_w_0().truncate().text_color(c.text))
                    .child(mono(bytes(*size)).flex_none().text_color(c.ink))
            }))
            .when(rest > 0, |table| {
                table.child(div().pt(px(6.)).text_color(c.quiet).child(format!("and {rest} more")))
            })
    });
    div().flex().flex_col().children(tiles).children(table)
}

/// The bar at the foot of a page.
pub fn action_bar(ui: &Ui) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(12.))
        .px(px(26.))
        .py(px(11.))
        .border_t_1()
        .border_color(ui.c.line_strong)
}

/// No analysis proposes source changes yet, and a button that pretended
/// otherwise would be worse than none.
fn no_fix(ui: &Ui, s: &AppState) -> Div {
    let subject = s.case().map(|case| &case.subject);
    let crashed = subject == Some(&Subject::Crash);
    let says = match subject {
        Some(Subject::Crash) => {
            "Binmap finds this and does not fix it. If it still crashes after a change, give it \
             the new core dump."
        }
        Some(Subject::Weight { .. })
            if s.capabilities().is_read_as_built() && !s.capabilities().is_a_page() =>
        {
            "Binmap finds this and does not fix it. Publish it again without them, then measure \
             again."
        }
        _ if s.capabilities().is_read_as_built() && !s.capabilities().is_a_page() => {
            "Binmap finds this and does not fix it. Change the code and publish it again, then \
             measure again to see if it worked."
        }
        Some(Subject::Load) => "Build it again after a change, then measure again.",
        _ => {
            "Binmap finds this and does not fix it. Change the code, then measure again to see \
             if it worked."
        }
    };
    action_bar(ui)
        .child(div().flex_1().min_w_0().text_color(ui.c.quiet).child(says))
        .when(!s.ask, |bar| bar.child(button(ui, "ask-case", "Ask about it", Action::ToggleAsk)))
        .when(s.progress.is_none(), |bar| {
            bar.child(match crashed {
                true => button(ui, "another", "Choose another", Action::Check(Question::Crash)),
                false => button(ui, "measure", "Measure again", Action::MeasureAgain),
            })
        })
}
