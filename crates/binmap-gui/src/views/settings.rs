//! Every build that was tried, and the one worth having.

use super::case::{action_bar, worth as cards};
use crate::control::Control;
use crate::dispatch::Ui;
use crate::state::{Action, AppState, permission};
use crate::theme::MONO;
use crate::widgets::{self, button, heading, mono, primary, quiet_button, row, swatch};
use binmap_core::config::TrustTier;
use binmap_core::facade::{Measurement, Product, SweepSummary};
use binmap_core::gate::{Gate, GateOutcome, GateResult};
use binmap_core::worklist::{bytes, cost_of, duration, signed_bytes};
use gpui_kit::prelude::*;
use gpui_kit::{Div, FontWeight, SharedString, Stateful, div, px, relative, solid_background};

/// The page of its own.
pub fn page(ui: &Ui, s: &AppState) -> Div {
    let c = ui.c;
    let Some(sweep) = s.sweep() else { return div() };
    let passed = sweep.measured.iter().filter(|m| m.built && m.passed()).count();
    let mut about = match sweep.product {
        Product::Program => {
            format!("{} builds, {passed} passed your checks.", sweep.measured.len())
        }
        Product::Folder => format!(
            "{} ways to publish it, {passed} without a problem that Binmap knows of. A size is \
             everything that ships.",
            sweep.measured.len()
        ),
        Product::Page => format!(
            "{} builds, {passed} worked. A size is what a first visit downloads, compressed. \
             Nothing has run them.",
            sweep.measured.len()
        ),
    };
    if !sweep.complete {
        about += " It was stopped before the end, so there may be better ones.";
    }
    let title = match sweep.product {
        Product::Folder => "Every way to publish it that was tried",
        _ => "Every build that was tried",
    };
    let body = div()
        .child(heading(ui, title).text_size(px(21.)).line_height(px(29.)))
        .child(
            row()
                .child(div().min_w_0().text_color(c.quiet).child(about))
                .when(s.holdings.unfinished.is_some() && s.progress.is_none(), |row| {
                    row.child(button(ui, "carry-on", "Carry on", Action::CarryOn))
                }),
        )
        .children(sweep.noise_floor.map(|noise| {
            div().text_color(c.quiet).child(format!(
                "This computer's own timing varies by {:.1}%, measured {} times on one build. \
                 A difference smaller than that is not counted.",
                noise * 100.0,
                sweep.noise_floor_samples
            ))
        }))
        .child(worth(ui, s))
        .child(evidence(ui, s))
        .child(checks(ui, s).mt(px(26.)));
    div().flex().flex_col().size_full().child(widgets::page("settings", body)).child(actions(ui, s))
}

fn shown(s: &AppState) -> Option<(&SweepSummary, &Measurement)> {
    let sweep = s.sweep()?;
    let id = s.shown_configuration()?;
    Some((sweep, sweep.measured.iter().find(|m| m.id == id)?))
}

/// What the selected build gains and costs.
pub fn worth(ui: &Ui, s: &AppState) -> Div {
    let Some((sweep, m)) = shown(s) else { return div() };
    let gain = match (m.size_delta, m.built) {
        (Some(delta), _) => signed_bytes(delta),
        (None, false) if sweep.product == Product::Page => "No use".into(),
        (None, false) => "Did not build".into(),
        (None, true) => "Not measured".into(),
    };
    let unit = match (m.size_bytes, sweep.baseline_bytes) {
        (Some(now), Some(before)) => format!("{}, was {}", bytes(now), bytes(before)),
        _ => words(&m.settings),
    };
    cards(ui, &gain, &unit, &cost_of(sweep, m))
}

pub fn evidence(ui: &Ui, s: &AppState) -> Div {
    let Some(sweep) = s.sweep() else { return div() };
    let shown = s.shown_configuration();
    div()
        .flex()
        .flex_col()
        .child(goals(ui, sweep, shown))
        .children(plot(ui, sweep, shown))
        .child(table(ui, sweep, shown, s.show_all))
}

/// The builds a person would actually pick between.
fn goals(ui: &Ui, sweep: &SweepSummary, shown: Option<&str>) -> Div {
    let c = ui.c;
    let built = || sweep.measured.iter().filter(|m| m.built && m.size_bytes.is_some());
    let smallest = built().filter(|m| m.passed()).min_by_key(|m| m.size_bytes);
    let fastest =
        built().filter(|m| m.passed() && m.runtime_nanos.is_some()).min_by_key(|m| m.runtime_nanos);
    let any = built().min_by_key(|m| m.size_bytes);
    let quickest = built()
        .filter(|m| m.passed() && m.build_time_nanos.is_some())
        .min_by_key(|m| m.build_time_nanos);

    let mut goals: Vec<(&str, &Measurement)> = Vec::new();
    for (title, pick) in [
        ("Smallest that passes", smallest),
        ("Fastest that passes", fastest),
        ("Quickest to build", quickest),
        ("Smallest of all", any),
    ] {
        // One build can be the answer twice; it is still one build.
        if let Some(m) = pick.filter(|m| goals.iter().all(|(_, other)| other.id != m.id)) {
            goals.push((title, m));
        }
    }
    goals.truncate(3);
    // One card is not a choice, and the figures above already say it.
    if goals.len() < 2 {
        return div();
    }
    div().flex().gap(px(10.)).mt(px(18.)).children(goals.into_iter().enumerate().map(
        |(index, (title, m))| {
            let chosen = shown == Some(m.id.as_str());
            let size = m.size_bytes.map(bytes).unwrap_or_default();
            let mut note = m.size_delta.map(signed_bytes).unwrap_or_default();
            if let Some(nanos) = m.build_time_nanos {
                note += &format!(", builds in {}", duration(nanos));
            }
            if let Some(gate) = m.rejected_by() {
                note += &format!(", but {}", failed(gate));
            }
            ui.on(
                div()
                    .id(("goal", index))
                    .flex()
                    .flex_col()
                    .flex_1()
                    .flex_basis(px(0.))
                    .min_w_0()
                    .px(px(12.))
                    .py(px(9.))
                    .gap(px(3.))
                    .rounded(px(10.))
                    .border_2()
                    .border_color(if chosen { c.ink } else { c.line })
                    .when(chosen, |card| card.bg(c.raised))
                    .hover(move |s| s.bg(c.raised)),
                Action::Configuration(m.id.clone()),
            )
            .child(heading(ui, title))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(size))
            .child(div().text_color(c.quiet).child(note))
        },
    ))
}

/// Round steps across a range, so an axis reads in whole figures.
fn ticks(from: f64, to: f64) -> Vec<f64> {
    let span = to - from;
    if !span.is_finite() || span <= 0.0 {
        return Vec::new();
    }
    let unit = 10f64.powf((span / 5.0).log10().floor());
    // The finest round step that still leaves room for the figures.
    let step = [1.0, 2.0, 5.0, 10.0]
        .into_iter()
        .map(|times| times * unit)
        .find(|step| span / step <= 5.0)
        .unwrap_or(span);
    let first = (from / step).ceil() as i64;
    (first..).map(|n| n as f64 * step).take_while(|at| *at <= to).collect()
}

/// Size against time. Run time where there is a benchmark, build time where
/// there is not, and no drawing where there is neither.
fn plot(ui: &Ui, sweep: &SweepSummary, shown: Option<&str>) -> Option<Div> {
    let (good, bad) = match sweep.product {
        Product::Folder => ("No problem known", "Square: has one"),
        _ => ("Passes your checks", "Square: fails one"),
    };
    const HEIGHT: f32 = 240.;
    const AXIS: f32 = 64.;
    let c = ui.c;
    let running = sweep.measured.iter().any(|m| m.runtime_nanos.is_some());
    let time = |m: &Measurement| if running { m.runtime_nanos } else { m.build_time_nanos };
    let points: Vec<(&Measurement, f64, f64)> = sweep
        .measured
        .iter()
        .filter(|m| m.built)
        .filter_map(|m| Some((m, m.size_bytes? as f64, time(m)? as f64)))
        .collect();
    if points.len() < 2 {
        return None;
    }
    let range = |values: &mut dyn Iterator<Item = f64>| {
        let (low, high) =
            values.fold((f64::MAX, f64::MIN), |(low, high), v| (low.min(v), high.max(v)));
        let room = ((high - low) * 0.08).max(high * 0.005);
        (low - room, high + room)
    };
    let (left, right) =
        range(&mut points.iter().map(|p| p.1).chain(sweep.baseline_bytes.map(|b| b as f64)));
    let (low, high) = range(&mut points.iter().map(|p| p.2));
    let x = |size: f64| ((size - left) / (right - left)) as f32;
    // Less time is further down, as less size is further left.
    let y = |nanos: f64| ((high - nanos) / (high - low)) as f32;

    let grid = ticks(low, high).into_iter().map(|nanos| {
        div().absolute().top(relative(y(nanos))).left_0().right_0().h(px(1.)).bg(c.line)
    });
    let times = ticks(low, high).into_iter().map(|nanos| {
        div()
            .absolute()
            .top(relative(y(nanos)))
            .mt(px(-9.))
            .right(px(8.))
            .text_size(px(12.))
            .text_color(c.quiet)
            .child(duration(nanos as u64))
    });
    let sizes = ticks(left, right).into_iter().map(|size| {
        div()
            .absolute()
            .left(relative(x(size)))
            .ml(px(-28.))
            .w(px(56.))
            .flex()
            .justify_center()
            .text_size(px(12.))
            .text_color(c.quiet)
            .child(bytes(size as u64))
    });
    // The selected one last, so it is on top.
    let mut order: Vec<_> = points.iter().enumerate().collect();
    order.sort_by_key(|(_, (m, ..))| shown == Some(m.id.as_str()));
    let dots = order.into_iter().map(|(index, (m, size, nanos))| {
        let chosen = shown == Some(m.id.as_str());
        let mark = div().size(px(11.)).map(|mark| match m.passed() {
            true => mark.rounded_full().bg(c.act),
            false => mark.border_2().border_color(c.bad),
        });
        let point = div()
            .id(("point", index))
            .absolute()
            .left(relative(x(*size)))
            .top(relative(y(*nanos)))
            .ml(px(-15.))
            .mt(px(-15.))
            .size(px(30.))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .border_2()
            .border_color(if chosen { c.ink } else { gpui_kit::transparent_black() })
            .hover(move |s| s.border_color(c.line_strong))
            .child(mark);
        ui.on(point, Action::Configuration(m.id.clone()))
    });
    let today = sweep.baseline_bytes.map(|size| {
        div().absolute().left(relative(x(size as f64))).top_0().bottom_0().w(px(1.)).bg(c.quiet)
    });

    let what = if running { "Further down is faster." } else { "Further down builds sooner." };
    Some(
        div()
            .flex()
            .flex_col()
            .mt(px(22.))
            .child(
                div()
                    .flex()
                    .h(px(HEIGHT))
                    .child(div().relative().flex_none().w(px(AXIS)).children(times))
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .border_l_1()
                            .border_b_1()
                            .border_color(c.line_strong)
                            .children(grid)
                            .children(today)
                            .children(dots),
                    ),
            )
            .child(div().relative().ml(px(AXIS)).mt(px(6.)).h(px(20.)).children(sizes))
            .child(
                row()
                    .mt(px(8.))
                    .child(
                        div()
                            .flex()
                            .gap(px(14.))
                            .child(swatch(ui, solid_background(c.act), good))
                            .child(swatch(ui, solid_background(c.bad), bad))
                            .child(swatch(ui, solid_background(c.quiet), "The size today")),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(c.quiet)
                            .child(format!("Further left is smaller. {what}")),
                    ),
            ),
    )
}

/// The settings every build was given, which tell none of them apart.
fn shared(sweep: &SweepSummary) -> Vec<(String, String)> {
    let Some((first, rest)) = sweep.measured.split_first() else { return Vec::new() };
    let everywhere = |setting: &&(String, String)| {
        !rest.is_empty() && rest.iter().all(|m| m.settings.contains(setting))
    };
    first.settings.iter().filter(everywhere).cloned().collect()
}

fn table(ui: &Ui, sweep: &SweepSummary, shown: Option<&str>, all: bool) -> Div {
    /// As many as anyone compares by eye.
    const FEW: usize = 12;
    let c = ui.c;
    let shared = shared(sweep);
    let running = sweep.measured.iter().any(|m| m.runtime_nanos.is_some());
    let building = sweep.measured.iter().any(|m| m.build_time_nanos.is_some());
    let number = |text: String| {
        div()
            .flex()
            .flex_none()
            .justify_end()
            .w(px(104.))
            .font_family(MONO)
            .text_size(px(12.))
            .child(text)
    };
    // The ones that can be used first, smallest first.
    let mut order: Vec<&Measurement> = sweep.measured.iter().collect();
    order.sort_by_key(|m| (!(m.built && m.passed()), m.size_bytes.unwrap_or(u64::MAX)));

    let count = order.len();
    let few = !all && count > FEW + 2;
    let rows = order.into_iter().enumerate().filter_map(|(index, m)| {
        let chosen = shown == Some(m.id.as_str());
        if few && index >= FEW && !chosen {
            return None;
        }
        let own: Vec<_> =
            m.settings.iter().filter(|setting| !shared.contains(setting)).cloned().collect();
        let yours = sweep.product != Product::Program && m.flags.is_empty();
        let (verdict, colour) = match m.rejected_by() {
            _ if !m.built && sweep.product == Product::Page => ("No use".to_string(), c.bad),
            _ if !m.built && sweep.product == Product::Folder => {
                ("Does not publish".to_string(), c.bad)
            }
            _ if !m.built => ("Does not build".to_string(), c.bad),
            Some(gate) => (sentence(failed(gate)), c.bad),
            None if sweep.product == Product::Page => ("Builds".into(), c.quiet),
            None if sweep.product == Product::Folder && !ran(m) => ("Publishes".into(), c.quiet),
            None => ("Passes".into(), c.good),
        };
        let row = ui
            .on(
                div()
                    .id(("build", index))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .px(px(8.))
                    .py(px(5.))
                    .border_t_1()
                    .border_color(c.line)
                    .when(chosen, |row| row.bg(c.raised))
                    .hover(move |s| s.bg(c.raised)),
                Action::Configuration(m.id.clone()),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(10.))
                    .text_color(c.ink)
                    .child(words(&own))
                    .when(yours, |name| {
                        name.child(div().text_color(c.quiet).child("What you have now"))
                    }),
            )
            .child(number(m.size_bytes.map(bytes).unwrap_or_else(|| "none".into())))
            .child(number(m.size_delta.map(signed_bytes).unwrap_or_default()))
            .when(running, |row| {
                row.child(number(m.runtime_nanos.map(duration).unwrap_or_default()))
            })
            .when(building, |row| {
                row.child(number(m.build_time_nanos.map(duration).unwrap_or_default()))
            })
            .child(div().flex_none().w(px(150.)).text_color(colour).child(verdict));
        Some(row)
    });
    let head = |text: &'static str| div().flex().flex_none().justify_end().w(px(104.)).child(text);
    div()
        .flex()
        .flex_col()
        .mt(px(22.))
        .child(
            div()
                .flex()
                .gap(px(12.))
                .px(px(8.))
                .pb(px(6.))
                .text_color(c.quiet)
                .child(div().flex_1().child("Settings"))
                .child(head("Size"))
                .child(head("Change"))
                .when(running, |row| row.child(head("Run time")))
                .when(building, |row| row.child(head("Build takes")))
                .child(div().flex_none().w(px(150.)).child(match sweep.product {
                    Product::Program => "Your checks",
                    Product::Page | Product::Folder => "Result",
                })),
        )
        .children(rows)
        .when(few, |d| {
            let text = format!("Show all {count} builds");
            d.child(div().flex().mt(px(10.)).child(button(ui, "all-builds", text, Action::ShowAll)))
        })
        .when(!shared.is_empty(), |d| {
            let text = format!("Every one of them also has: {}.", words(&shared).to_lowercase());
            d.child(div().mt(px(10.)).text_color(c.quiet).child(text))
        })
}

/// What the selected build was put through.
pub fn checks(ui: &Ui, s: &AppState) -> Div {
    let Some((_, m)) = shown(s) else { return div() };
    outcomes(ui, &m.gates.outcomes)
}

/// Each check, and what came of it.
pub fn outcomes(ui: &Ui, outcomes: &[GateOutcome]) -> Div {
    let c = ui.c;
    div().flex().flex_col().child(heading(ui, "Your checks").mb(px(8.))).children(
        outcomes.iter().map(|outcome| {
            let (mark, word, colour) = match &outcome.result {
                GateResult::Passed => ("●", "passed".to_string(), c.good),
                GateResult::Failed => ("■", "failed".into(), c.bad),
                GateResult::Skipped { reason } => ("○", format!("not run, {reason}"), c.quiet),
                GateResult::Inconclusive { reason } => {
                    ("○", format!("could not tell, {reason}"), c.warn)
                }
            };
            let why = Some(&outcome.detail)
                .filter(|why| outcome.result == GateResult::Failed && !why.is_empty());
            let row = div()
                .flex()
                .gap(px(12.))
                .child(div().flex_none().text_color(colour).child(mark))
                .child(div().flex_none().text_color(c.ink).child(check(outcome)))
                .child(
                    div().flex().flex_1().justify_end().min_w_0().text_color(colour).child(word),
                );
            let why = why.map(|why| {
                div()
                    .pl(px(20.))
                    .mt(px(4.))
                    .text_color(c.text)
                    .child(why.lines().take(3).collect::<Vec<_>>().join("\n"))
            });
            div().py(px(7.)).border_t_1().border_color(c.line).child(row).children(why)
        }),
    )
}

/// The foot of the page: write it, or say why not.
pub fn actions(ui: &Ui, s: &AppState) -> Div {
    let c = ui.c;
    let bar = action_bar(ui);
    let Some((sweep, m)) = shown(s) else { return bar };
    let say = |text: &'static str| div().flex_1().text_color(c.quiet).child(text);
    if s.shared.is_some() {
        return bar.child(say("Open the project itself to use these settings."));
    }

    if sweep.product == Product::Page {
        let text = |text: String| div().flex_1().min_w_0().text_color(c.quiet).child(text);
        if let Some(command) = m.by_hand.as_ref().filter(|_| m.built) {
            return bar
                .child(primary(ui, "copy", "Copy the command", Action::CopyPatch(m.id.clone())))
                .child(text(format!(
                    "Put this in your build script, in place of the one that bundles now. \
                     Binmap does not. {command}"
                )));
        }
        return match (m.built, m.flags.is_empty()) {
            (false, _) => bar.child(text("This one is no use, for the reason above.".into())),
            (true, true) => bar.child(text("This is what your build script does now.".into())),
            (true, false) => bar
                .child(primary(ui, "copy", "Copy the flags", Action::CopyPatch(m.id.clone())))
                .child(text(format!("Add {} to your build script. Binmap does not.", m.flags))),
        };
    }
    if sweep.product == Product::Folder {
        let text = |text: String| div().flex_1().min_w_0().text_color(c.quiet).child(text);
        return match m.by_hand.as_ref().filter(|_| m.built) {
            Some(command) => bar
                .child(primary(ui, "copy", "Copy the command", Action::CopyPatch(m.id.clone())))
                .child(text(format!("Binmap does not write to a .csproj. {command}"))),
            None if m.built => bar.child(text("This is how you publish it now.".into())),
            None => bar.child(text("This one is no use, for the reason above.".into())),
        };
    }
    if m.by_hand.is_some() && m.passed() {
        return bar
            .child(primary(ui, "copy", "Copy the command", Action::CopyPatch(m.id.clone())))
            .child(say("Cargo.toml cannot say all of this, so Binmap does not write it."));
    }
    let copy = button(ui, "copy", "Copy the patch", Action::CopyPatch(m.id.clone()));
    if let Some(proposal) = &s.proposal {
        let write = match Control::may_write(s.tier) {
            true => primary(ui, "write", "Write the change", Action::Write),
            // The permission is its own step, so that a first write is never
            // one press away.
            false => primary(
                ui,
                "allow",
                "Allow writing build settings",
                Action::SetTier(TrustTier::Tune),
            ),
        };
        let note = match Control::may_write(s.tier) {
            true => "Only these lines change. Undo puts the old ones back.".to_string(),
            false => format!(
                "Binmap is set to \"{}\", so it cannot write this yet.",
                permission(s.tier).0
            ),
        };
        return action_bar(ui)
            .flex_col()
            .items_start()
            .bg(c.raised)
            .child(heading(ui, "Write this to Cargo.toml?"))
            .child(div().text_color(c.quiet).child(note))
            .child(diff(ui, &proposal.diff))
            .child(div().flex().gap(px(8.)).child(write).child(quiet_button(
                ui,
                "not-yet",
                "Not yet",
                Action::PutAway,
            )));
    }
    if s.holdings.applied.as_deref() == Some(m.id.as_str()) {
        return bar
            .child(
                div()
                    .flex_1()
                    .text_color(c.good)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("✓ In your Cargo.toml"),
            )
            .when(s.undoable.as_deref() == Some(m.id.as_str()), |bar| {
                bar.child(button(ui, "undo", "Undo", Action::Undo))
            });
    }
    if s.can_apply().is_none() {
        return bar
            .child(say("This build failed a check, so Binmap will not write it."))
            .child(copy);
    }
    bar.child(primary(ui, "apply", "Apply to Cargo.toml", Action::Propose(m.id.clone())))
        .child(copy)
        .child(say("Shows you the exact lines first."))
}

fn diff(ui: &Ui, text: &str) -> Stateful<Div> {
    // The two lines naming the file are for `patch`. The heading above has
    // already named it.
    let lines = text.lines().filter(|l| !l.starts_with("+++") && !l.starts_with("---"));
    sheet(ui)
        .max_h(px(220.))
        .overflow_y_scroll()
        .children(lines.map(|line| changed(ui, line.to_string()).h(px(20.)).whitespace_nowrap()))
}

/// All of a change, with nothing left out, cut off or hidden in it.
pub fn whole_diff(ui: &Ui, text: &str) -> Stateful<Div> {
    sheet(ui).children(text.lines().map(|line| changed(ui, shown_whole(line)).min_h(px(20.))))
}

fn sheet(ui: &Ui) -> Stateful<Div> {
    let c = ui.c;
    let sheet = div().id("diff").w_full().py(px(8.)).rounded(px(10.));
    sheet.bg(c.well).border_1().border_color(c.line)
}

fn changed(ui: &Ui, line: String) -> Div {
    let c = ui.c;
    let (wash, ink) = match line.as_bytes().first() {
        Some(b'+') => (Some(c.act.opacity(0.14)), c.ink),
        Some(b'-') => (Some(c.bad_wash), c.ink),
        _ => (None, c.quiet),
    };
    mono(SharedString::from(line))
        .px(px(14.))
        .text_color(ink)
        .when_some(wash, |line, wash| line.bg(wash))
}

/// Characters that are not drawn, or that turn the ones after them round, can
/// make code look like other code. They are spelt out.
fn shown_whole(line: &str) -> String {
    let hides = |letter: char| {
        (letter.is_control() && letter != '\t')
            || matches!(letter, '\u{ad}' | '\u{61c}' | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
    };
    let spelt = line.chars().map(|letter| match hides(letter) {
        true => letter.escape_unicode().to_string(),
        false => letter.to_string(),
    });
    spelt.collect()
}

fn check(outcome: &GateOutcome) -> &'static str {
    match outcome.gate {
        Gate::SizeNotWorse if outcome.result == GateResult::Failed => "Not larger",
        Gate::Builds => "Builds",
        Gate::TestsPass => "Tests pass",
        Gate::NoNewWarnings => "No new warnings",
        Gate::SizeNotWorse => "Size was measured",
        Gate::BenchmarkNotWorse => "Not slower",
        Gate::MiriClean => "Clean under the sanitizer",
    }
}

/// Whether the user's own check ran on it.
fn ran(m: &Measurement) -> bool {
    m.gates.outcome(Gate::TestsPass).is_some_and(|tests| tests.result == GateResult::Passed)
}

fn failed(gate: Gate) -> &'static str {
    match gate {
        Gate::Builds => "it does not build cleanly",
        Gate::TestsPass => "your tests fail",
        Gate::NoNewWarnings => "new warnings appear",
        Gate::SizeNotWorse => "its size is unknown",
        Gate::BenchmarkNotWorse => "it is slower",
        Gate::MiriClean => "the sanitizer objects",
    }
}

fn sentence(text: &str) -> String {
    let mut letters = text.chars();
    letters.next().map(|c| c.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

/// Build settings as a person would say them.
pub fn words(settings: &[(String, String)]) -> String {
    if settings.is_empty() {
        return "Your settings as they are".into();
    }
    let said: Vec<String> = settings
        .iter()
        .map(|(axis, value)| match (axis.as_str(), value.as_str()) {
            ("opt-level", "z") => "smallest code".into(),
            ("opt-level", "s") => "small code".into(),
            ("opt-level", "3") => "fastest code".into(),
            ("opt-level", "2") => "fast code".into(),
            ("lto", "fat" | "true") => "full LTO".into(),
            ("lto", "thin") => "thin LTO".into(),
            ("lto", "off" | "false") => "no LTO".into(),
            ("codegen-units", "1") => "one unit".into(),
            ("codegen-units", units) => format!("{units} units"),
            ("panic", "abort") => "abort on panic".into(),
            ("panic", "immediate-abort") => "end without a word on panic".into(),
            ("panic", "unwind") => "unwind on panic".into(),
            ("strip", "symbols" | "true") => "no symbols".into(),
            ("strip", "debuginfo") => "no debug info".into(),
            ("strip", "none" | "false") => "nothing stripped".into(),
            ("debug", "0" | "false" | "none") => "no debug info".into(),
            ("overflow-checks", "false") => "no overflow checks".into(),
            ("overflow-checks", "true") => "overflow checks".into(),
            ("publish", "framework-dependent") => "needs .NET installed".into(),
            ("publish", "self-contained") => "carries .NET".into(),
            ("publish", "single-file") => "carries .NET, in one file".into(),
            ("publish", "trimmed") => "trimmed, carries the parts of .NET it uses".into(),
            ("publish", "ReadyToRun") => "carries .NET, compiled ahead of time too".into(),
            ("publish", "NativeAOT") => "native program".into(),
            ("OptimizationPreference", "Size") => "small code".into(),
            ("InvariantGlobalization", "true") => "no languages".into(),
            ("StackTraceSupport", "false") => "no stack traces".into(),
            ("target", "your own") => "for the browsers you build for".into(),
            ("target", "esnext") => "for the newest browsers".into(),
            ("target", year) if year.starts_with("es20") => {
                format!("for browsers since {}", &year[2..])
            }
            ("splitting", "true") => "split into parts".into(),
            ("splitting", "false") => "in one part".into(),
            ("minify", "true") => "minified".into(),
            ("minify", "false") => "not minified".into(),
            ("NODE_ENV", mode) => format!("{mode} mode"),
            ("maps", "inside") => "source maps inside".into(),
            ("maps", _) => "source maps in files of their own".into(),
            (axis, value) => format!("{axis} {value}"),
        })
        .collect();
    sentence(&said.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_said_in_words_and_an_unknown_one_is_still_said() {
        let set = |pairs: &[(&str, &str)]| {
            words(&pairs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>())
        };
        assert_eq!(set(&[]), "Your settings as they are");
        assert_eq!(
            set(&[("opt-level", "z"), ("lto", "fat"), ("panic", "abort")]),
            "Smallest code, full LTO, abort on panic"
        );
        assert_eq!(set(&[("target-cpu", "x86-64-v3")]), "Target-cpu x86-64-v3");
    }

    #[test]
    fn nothing_hides_in_a_change_that_is_about_to_be_run() {
        assert_eq!(shown_whole("+\tlet a = \"é\";"), "+\tlet a = \"é\";");
        assert_eq!(shown_whole("+// \u{202e}safe\u{200b}"), "+// \\u{202e}safe\\u{200b}");
    }

    #[test]
    fn an_axis_is_marked_in_round_figures_inside_its_range() {
        assert_eq!(ticks(2.2, 4.4), [2.5, 3.0, 3.5, 4.0]);
        assert_eq!(ticks(371.0, 480.0), [400.0, 450.0]);
        assert!(ticks(5.0, 5.0).is_empty());
        for (from, to) in [(0.1, 93.0), (1e6, 1.02e6), (-3.0, 8.0)] {
            let marks = ticks(from, to);
            assert!((2..=6).contains(&marks.len()), "{marks:?}");
            assert!(marks.iter().all(|mark| *mark >= from && *mark <= to));
        }
    }
}
