//! Where it stopped, and how it got there.

use super::replay;
use crate::dispatch::Ui;
use crate::state::{Action, AppState};
use crate::theme::MONO;
use crate::widgets::{button, code, heading};
use binmap_core::crash::StackEntry;
use binmap_core::worklist::short_path;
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
