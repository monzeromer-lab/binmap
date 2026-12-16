//! Where it stopped, and how it got there.

use super::replay;
use crate::dispatch::Ui;
use crate::state::{Action, AppState};
use crate::theme::{MONO, SANS};
use crate::widgets::{button, code, heading};
use binmap_core::crash::{CodeAt, Held, Instruction, NO_VARIABLES, StackEntry, Variable};
use binmap_core::worklist::{capitalised, short_path};
use gpui_kit::prelude::*;
use gpui_kit::{Div, FontWeight, Stateful, div, px};

pub fn evidence(ui: &Ui, s: &AppState) -> Div {
    let c = ui.c;
    let Some(crash) = &s.holdings.crash else { return div() };
    let shown = s.shown_frame();
    let root = s.root.as_deref();

    // Below the first call to the program's own code is the library starting
    // it, which is the same in every crash there is.
    let outermost = crash.entries.iter().rposition(|e| e.is_probably_yours(&s.holdings.own));
    let kept = match outermost {
        Some(outermost) if !s.show_all => (outermost + 1).max(shown.map_or(0, |at| at + 1)),
        _ => crash.entries.len(),
    };

    // At a moment of the recording, the source is drawn with that moment.
    let source = s.source.as_ref().filter(|_| s.moment.is_none()).map(|listing| {
        let line = shown.and_then(|index| crash.entries[index].line);
        code::listing(ui, root, listing, line, None).mt(px(22.))
    });
    // What makes the stack less certain goes above the stack.
    let caveats = crash
        .provenance
        .caveats()
        .into_iter()
        .map(|caveat| div().mt(px(12.)).text_color(c.warn).child(caveat));
    div()
        .flex()
        .flex_col()
        .children(replay::section(ui, s))
        .children(source)
        .children(shown.filter(|_| s.moment.is_none()).and_then(|at| {
            let said = match (s.shared.is_some(), crash.records_variables) {
                (true, _) => "What the variables held is left out of a session that is sent.",
                (false, Some(false)) => NO_VARIABLES,
                _ => "",
            };
            held(ui, &crash.entries[at], said)
        }))
        .children(caveats)
        .child(heading(ui, "How it got there, latest call first").mt(px(22.)).mb(px(8.)))
        .children(crash.entries.iter().enumerate().take(kept).map(|(index, entry)| {
            call(
                ui,
                index,
                entry,
                entry.is_probably_yours(&s.holdings.own),
                shown == Some(index) && s.moment.is_none(),
                root,
            )
        }))
        .when(kept < crash.entries.len(), |d| {
            let text = format!("Show {} more, from before your code", crash.entries.len() - kept);
            let more = button(ui, "all-calls", text, Action::ShowAll);
            d.child(div().flex().mt(px(8.)).child(more))
        })
        .children(shown.filter(|_| s.moment.is_none()).and_then(|at| {
            let entry = &crash.entries[at];
            match (crash.code_of(entry), &crash.no_code) {
                (Some(code), _) => Some(instructions(ui, code)),
                (None, Some(why)) => Some(
                    div()
                        .mt(px(22.))
                        .text_color(c.quiet)
                        .child(format!("The instructions are not shown. {}", capitalised(why))),
                ),
                (None, None) => None,
            }
        }))
}

/// The machine's own view of the call, for when one line is several steps.
fn instructions(ui: &Ui, code: &CodeAt) -> Div {
    let c = ui.c;
    let line = |line: &Instruction| {
        div()
            .flex()
            .h(px(20.))
            .items_center()
            .px(px(16.))
            .when(line.here, |row| row.bg(c.warn_wash))
            .child(
                div()
                    .flex_none()
                    .w(px(80.))
                    .text_color(c.quiet)
                    .child(format!("{:x}", line.address)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(if line.here { c.ink } else { c.text })
                    .child(line.text.clone()),
            )
    };
    let registers: Vec<String> =
        code.registers.iter().map(|(name, value)| format!("{name} = {value:#x}")).collect();
    div()
        .flex()
        .flex_col()
        .mt(px(22.))
        .child(heading(ui, "The instructions there").mb(px(8.)))
        .child(
            div()
                .flex()
                .flex_col()
                .py(px(9.))
                .rounded(px(10.))
                .bg(c.well)
                .border_1()
                .border_color(c.line)
                .overflow_hidden()
                .font_family(MONO)
                .text_size(px(12.))
                .children(code.lines.iter().map(line)),
        )
        .when(!registers.is_empty(), |list| {
            let said = format!("It took the address from {}.", registers.join(", "));
            list.child(div().mt(px(8.)).text_color(c.quiet).child(said))
        })
}

/// What the call in view was holding. `otherwise` is what to say with nothing
/// to show, and empty when there is nothing to say.
fn held(ui: &Ui, entry: &StackEntry, otherwise: &'static str) -> Option<Div> {
    let c = ui.c;
    if entry.variables.is_empty() && otherwise.is_empty() {
        return None;
    }
    let name = entry.function.as_deref().map_or("it".into(), short_path);
    let row = |variable: &Variable| {
        let (text, from) = match &variable.held {
            Held::WorkedOut { value, how, from } => (value.clone(), Some((how, from))),
            held => (held.describe(), None),
        };
        let known = from.is_some() || matches!(variable.held, Held::Value(_));
        div()
            .flex()
            .gap(px(12.))
            .py(px(5.))
            .border_t_1()
            .border_color(c.line)
            .child(
                div()
                    .w(px(260.))
                    .flex_none()
                    .font_family(MONO)
                    .text_size(px(12.))
                    .child(div().truncate().text_color(c.ink).child(variable.name.clone()))
                    .child(div().truncate().text_color(c.quiet).child(variable.kind.clone())),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .when(known, |value| value.font_family(MONO).text_size(px(12.)))
                    .text_color(if known { c.ink } else { c.quiet })
                    .child(capitalised_unless(known, text))
                    .children(from.map(|(how, from)| worked_out(ui, how, from))),
            )
    };
    let nothing = entry.variables.is_empty();
    Some(
        div()
            .flex()
            .flex_col()
            .mt(px(22.))
            .child(heading(ui, format!("What {name} was holding")).mb(px(8.)))
            .children(entry.variables.iter().map(row))
            .when(nothing, |list| list.child(div().text_color(c.quiet).child(otherwise))),
    )
}

/// Why a value that was not saved is known, with what shows it.
fn worked_out(ui: &Ui, how: &str, from: &[Instruction]) -> Div {
    let c = ui.c;
    let step =
        |step: &Instruction| div().truncate().child(format!("{:x}  {}", step.address, step.text));
    div()
        .mt(px(3.))
        .text_color(c.quiet)
        .child(
            div()
                .font_family(SANS)
                .text_size(px(12.))
                .child(format!("◈ Not saved. Worked out from the code: {how}.")),
        )
        .children(from.iter().map(step))
}

/// A value is shown as it is. A reason is a sentence.
fn capitalised_unless(value: bool, text: String) -> String {
    if value { text } else { capitalised(&text) }
}

fn call(
    ui: &Ui,
    index: usize,
    entry: &StackEntry,
    yours: bool,
    shown: bool,
    root: Option<&str>,
) -> Stateful<Div> {
    let c = ui.c;
    let name = match &entry.function {
        Some(function) => short_path(function),
        None => format!("unknown code at {:#x}", entry.address),
    };
    let mut place = match (&entry.file, entry.line) {
        (Some(file), Some(line)) => format!("{}:{line}", shorten(file, root)),
        (Some(file), None) => shorten(file, root).to_string(),
        _ => match &entry.module {
            Some(module) => format!("no source line, in {}", shorten(module, root)),
            None => "no source line".into(),
        },
    };
    if entry.inlined {
        place += ", inlined";
    }
    let row = div()
        .id(("call", index))
        .flex()
        .flex_col()
        .px(px(10.))
        .py(px(6.))
        .rounded(px(8.))
        .border_1()
        .border_color(if shown { c.line_strong } else { gpui_kit::transparent_black() })
        .when(shown, |row| row.bg(c.raised))
        .hover(move |s| s.bg(c.raised))
        .child(
            div()
                .font_family(MONO)
                .text_size(px(12.))
                .text_color(if yours { c.ink } else { c.quiet })
                .when(yours, |name| name.font_weight(FontWeight::BOLD))
                .truncate()
                .child(name),
        )
        .child(
            div()
                .flex()
                .gap(px(8.))
                .text_size(px(12.))
                .text_color(c.quiet)
                .child(place)
                .when(entry.confidence.needs_a_badge(), |row| {
                    row.child(div().text_color(c.warn).child("guessed, may not be real"))
                }),
        );
    ui.on(row, Action::Frame(index))
}

/// A path as the project spells it, and a toolchain's without its hash.
fn shorten<'a>(path: &'a str, root: Option<&str>) -> &'a str {
    if let Some(rest) = root.and_then(|root| path.strip_prefix(root)) {
        return rest.trim_start_matches('/');
    }
    match path.split_once("/library/") {
        Some((_, rest)) => rest,
        None => path,
    }
}

#[cfg(test)]
mod tests {
    use super::shorten;

    #[test]
    fn a_path_is_shown_as_far_as_the_reader_needs() {
        assert_eq!(shorten("/home/a/app/src/main.rs", Some("/home/a/app")), "src/main.rs");
        assert_eq!(shorten("/rustc/ab12/library/core/src/option.rs", None), "core/src/option.rs");
        assert_eq!(shorten("/usr/lib/libc.so.6", Some("/home/a/app")), "/usr/lib/libc.so.6");
    }
}
