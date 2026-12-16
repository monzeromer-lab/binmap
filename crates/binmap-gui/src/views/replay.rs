//! The crash happening again, recorded, and the way back to its cause.

use crate::dispatch::Ui;
use crate::state::{Action, AppState};
use crate::widgets::{button, card, code, heading, mono, quiet_button, row};
use binmap_core::Capability;
use binmap_core::replay::{Moment, MomentKind, ReplayReport, Watched};
use binmap_core::worklist::short_path;
use gpui_kit::prelude::*;
use gpui_kit::{Div, FontWeight, SharedString, div, px, relative};

/// The way back where there is one, and the offer to find it where not.
pub fn section(ui: &Ui, s: &AppState) -> Option<Div> {
    match s.recording() {
        Some(replay) => Some(way_back(ui, s, replay)),
        None => s.can(Capability::ReplayDebugging).then(|| offer(ui, s)),
    }
}

/// What it takes is said before it is asked for, and not after it failed.
fn offer(ui: &Ui, s: &AppState) -> Div {
    let name = s.target().map_or("the program", |target| target.name.as_str());
    let command = std::iter::once(name)
        .chain(s.holdings.replay_arguments.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join(" ");
    card(ui).mt(px(22.)).child(
        row()
            .gap(px(20.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .min_w_0()
                    .child(heading(ui, "Find the line that set the bad value"))
                    .child(div().text_color(ui.c.quiet).child(format!(
                        "Runs {command} again and records every instruction, thousands of times slower than \
                         normal. It has to crash the same way, within five minutes. Whatever the \
                         program does, it does again."
                    ))),
            )
            .when(s.progress.is_none(), |row| {
                row.child(button(ui, "record", "Record it", Action::Record).flex_none())
            }),
    )
}

fn way_back(ui: &Ui, s: &AppState, replay: &ReplayReport) -> Div {
    let c = ui.c;
    if replay.moments.is_empty() {
        let says =
            format!("It crashed again, but not in code whose source is here. {}", replay.answer());
        return div().mt(px(22.)).child(says);
    }
    let last = replay.moments.len() - 1;
    let watched = replay.watched.as_ref();
    let at = s.moment;
    let step = |id: &'static str, label: &'static str, to: Option<usize>| match to {
        Some(to) => button(ui, id, label, Action::Moment(to)),
        // Kept in its place, so the other one does not move under the pointer.
        None => button(ui, id, label, Action::Moment(at.unwrap_or(0))).opacity(0.4),
    };
    let says = at.and_then(|index| replay.moments.get(index)).map(|m| sentence(replay, m));
    let controls = div()
        .flex()
        .items_center()
        .gap(px(10.))
        .mt(px(18.))
        .child(step("earlier", "Step back", s.moment_beside(-1)))
        .child(step("later", "Step forward", s.moment_beside(1)))
        .when(at.is_none_or(|at| at > 1) && last > 0 && watched.is_none(), |row| {
            row.child(button(ui, "cause", "Jump to what set it", Action::Moment(0)))
        })
        .children(says.map(|says| {
            div().min_w_0().font_weight(FontWeight::SEMIBOLD).text_color(c.ink).child(says)
        }));

    let stops = match watched {
        Some(watched) => changes(ui, s, replay, watched, at),
        None => track(ui, replay, at),
    };
    div().flex().flex_col().mt(px(22.)).child(stops).child(controls).when_some(
        at.and_then(|index| replay.moments.get(index)),
        |page, moment| {
            page.children(s.source.as_ref().map(|listing| {
                code::listing(ui, s.root.as_deref(), listing, Some(moment.line), None).mt(px(18.))
            }))
            .child(values(ui, s, moment))
        },
    )
}

/// One row for each change: there can be forty, which is too many side by
/// side, and the value is what the eye runs down.
fn changes(
    ui: &Ui,
    s: &AppState,
    replay: &ReplayReport,
    watched: &Watched,
    at: Option<usize>,
) -> Div {
    let c = ui.c;
    let rows = replay.moments.iter().enumerate().map(|(index, moment)| {
        let here = at == Some(index);
        let crashed = moment.kind == MomentKind::Crashed;
        let line = div()
            .id(("moment", index))
            .flex()
            .items_center()
            .gap(px(14.))
            .h(px(28.))
            .px(px(12.))
            .rounded(px(6.))
            .when(here, |row| row.bg(c.raised))
            .hover(move |row| row.bg(c.raised))
            .child(
                div()
                    .flex_none()
                    .w(px(150.))
                    .truncate()
                    .child(mono(moment.value.clone()).text_color(c.ink)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(mono(format!("{}:{}", moment.file, moment.line))),
            )
            .child(div().flex_none().text_color(if crashed { c.bad } else { c.quiet }).child(
                match crashed {
                    true => "when it crashed".to_string(),
                    false => format!("instruction {}", grouped(moment.at)),
                },
            ));
        ui.on(line, Action::Moment(index))
    });
    let note = watched.unoptimised.then_some(
        "The program you ship keeps it only in a register, where it cannot be watched. This is \
         the same program built without optimisation.",
    );
    div()
        .flex()
        .flex_col()
        .child(row().mb(px(8.)).child(heading(ui, replay.answer())).when(
            s.holdings.replay.is_some(),
            |row| {
                let back = Action::Watching(false);
                row.child(quiet_button(ui, "unwatch", "Back to the bad value", back))
            },
        ))
        .children(note.map(|note| div().mb(px(8.)).text_color(c.quiet).child(note)))
        .children(rows)
}

/// One stop for each moment, evenly spaced: most of a run is nothing to do
/// with the value, and to scale they would all sit at one end.
fn track(ui: &Ui, replay: &ReplayReport, at: Option<usize>) -> Div {
    let c = ui.c;
    let stops = replay.moments.iter().enumerate().map(|(index, moment)| {
        let here = at == Some(index);
        let crashed = moment.kind == MomentKind::Crashed;
        let size = if here { 16. } else { 12. };
        let mark = div()
            .size(px(size))
            .flex_none()
            .border_2()
            .map(|mark| if crashed { mark.rounded(px(2.)) } else { mark.rounded_full() })
            .border_color(if here { c.ink } else { c.quiet })
            .bg(match (crashed, here) {
                (true, _) => c.bad,
                (false, true) => c.act,
                (false, false) => c.sheet,
            });
        let stop = div()
            .id(("moment", index))
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(8.))
            .py(px(6.))
            .rounded(px(8.))
            .hover(move |s| s.bg(c.raised))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if here { c.ink } else { c.text })
                    .child(label(index, moment)),
            )
            .child(
                div()
                    .relative()
                    .flex()
                    .w_full()
                    .h(px(18.))
                    .items_center()
                    .justify_center()
                    .child(
                        div().absolute().left_0().top(px(8.)).w(relative(1.)).h(px(2.)).bg(c.line),
                    )
                    .child(mark),
            )
            .child(mono(format!("{}:{}", file_name(&moment.file), moment.line)).text_size(px(12.)))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(c.quiet)
                    .child(format!("instruction {}", grouped(moment.at))),
            );
        ui.on(stop, Action::Moment(index))
    });
    div().flex().children(stops)
}

fn label(index: usize, moment: &Moment) -> SharedString {
    match (index, moment.kind) {
        (0, MomentKind::Read | MomentKind::Written) => "Set here".into(),
        (_, kind) => kind.label().into(),
    }
}

fn sentence(replay: &ReplayReport, moment: &Moment) -> String {
    let is_cause = replay.cause() == Some(moment);
    match moment.kind {
        MomentKind::Crashed if replay.watched.is_some() => {
            format!("It was {} when the program stopped.", moment.value)
        }
        _ if is_cause && replay.watched.is_none() => replay.origin.describe(&moment.value),
        MomentKind::Crashed if replay.cause().is_none() => replay.answer(),
        MomentKind::Crashed => format!("It stopped here, on {}.", moment.value),
        MomentKind::Read => format!("{} is read here.", moment.value),
        MomentKind::Written => format!("{} is passed on here.", moment.value),
        MomentKind::Changed => format!("It becomes {} here.", moment.value),
    }
}

fn values(ui: &Ui, s: &AppState, moment: &Moment) -> Div {
    let c = ui.c;
    let crashed = moment.kind == MomentKind::Crashed;
    let line = |(index, (name, value)): (usize, &(String, String))| {
        let can = crashed && s.watchable().any(|able| able == name);
        row()
            .min_h(px(27.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(mono(format!("{name} = {value}")).text_color(c.ink)),
            )
            .when(can, |row| {
                let watch = Action::Watch(name.clone());
                let id = ("watch", index);
                row.child(quiet_button(ui, id, "Every change", watch).flex_none())
            })
    };
    div()
        .flex()
        .flex_col()
        .mt(px(18.))
        .child(heading(ui, format!("Values in {} then", short_path(&moment.function))).mb(px(4.)))
        .children(moment.variables.iter().enumerate().map(line))
        .when(moment.variables.is_empty(), |list| {
            list.child(
                div()
                    .text_color(c.quiet)
                    .child("The compiler kept no other variable readable on this line."),
            )
        })
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// `1234567` as `1,234,567`.
fn grouped(number: u64) -> String {
    let digits = number.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::grouped;

    #[test]
    fn a_count_is_grouped_by_thousands() {
        assert_eq!(grouped(7), "7");
        assert_eq!(grouped(1_417), "1,417");
        assert_eq!(grouped(100_000), "100,000");
        assert_eq!(grouped(1_234_567), "1,234,567");
    }
}
