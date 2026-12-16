//! What floats over the page.

use super::frame::TITLE_BAR;
use crate::dispatch::Ui;
use crate::state::{Action, AppState, Overlay, permission};
use crate::theme::MONO;
use crate::widgets::{button, heading, mono, row};
use binmap_core::config::TrustTier;
use gpui_kit::prelude::*;
use gpui_kit::{Div, Stateful, div, px};

pub fn overlay(ui: &Ui, s: &AppState) -> Option<Stateful<Div>> {
    let c = ui.c;
    Some(match s.overlay.as_ref()? {
        Overlay::Find { query, index } => {
            let find = find(ui, s, query, *index);
            behind(ui).bg(c.scrim).items_center().pt(px(90.)).child(find)
        }
        Overlay::Permission => {
            behind(ui).items_end().pt(px(TITLE_BAR)).pr(px(8.)).child(may(ui, s))
        }
        Overlay::Targets => {
            behind(ui).items_start().pt(px(TITLE_BAR)).pl(px(16.)).child(targets(ui, s))
        }
        Overlay::Cores { index } => {
            behind(ui).bg(c.scrim).items_center().pt(px(90.)).child(cores(ui, s, *index))
        }
    })
}

/// Covers the window, so that a click anywhere else puts the overlay away.
fn behind(ui: &Ui) -> Stateful<Div> {
    ui.on(
        div().id("behind").absolute().inset_0().occlude().flex().flex_col().cursor_default(),
        Action::Close,
    )
    .cursor_default()
}

fn floating(ui: &Ui, id: &'static str, width: f32) -> Stateful<Div> {
    let c = ui.c;
    div()
        .id(id)
        .flex()
        .flex_col()
        .flex_none()
        .w(px(width))
        .rounded(px(12.))
        .bg(c.raised)
        .border_1()
        .border_color(c.line_strong)
        .shadow_lg()
        .overflow_hidden()
        // A click on it is not a click beside it.
        .on_click(|_, _, cx| cx.stop_propagation())
}

/// A key, drawn as one.
pub fn key(ui: &Ui, name: &'static str) -> Div {
    let c = ui.c;
    div()
        .flex_none()
        .px(px(5.))
        .rounded(px(4.))
        .border_1()
        .border_color(c.line_strong)
        .font_family(MONO)
        .text_size(px(11.))
        .text_color(c.text)
        .child(name)
}

fn find(ui: &Ui, s: &AppState, query: &str, chosen: usize) -> Stateful<Div> {
    /// What fits, and what anyone reads before typing another letter.
    const MOST: usize = 12;
    let c = ui.c;
    let commands = s.commands(query);
    // Keep the chosen one in view as it moves past the end.
    let first = (chosen + 1).saturating_sub(MOST);
    let mut group = "";
    let rows: Vec<_> = commands
        .iter()
        .enumerate()
        .skip(first)
        .take(MOST)
        .map(|(index, command)| {
            let title = (command.group != group).then_some(command.group);
            group = command.group;
            let here = index == chosen;
            div()
                .flex()
                .flex_col()
                .children(title.map(|title| {
                    div()
                        .px(px(10.))
                        .pt(px(8.))
                        .pb(px(3.))
                        .text_size(px(12.))
                        .text_color(c.quiet)
                        .child(title)
                }))
                .child(
                    ui.on(
                        row()
                            .id(("command", index))
                            .h(px(32.))
                            .px(px(10.))
                            .rounded(px(7.))
                            .text_color(if here { c.ink } else { c.text })
                            .when(here, |row| row.bg(c.press))
                            .hover(move |s| s.bg(c.hover)),
                        command.action.clone(),
                    )
                    .child(div().min_w_0().truncate().child(command.label.clone()))
                    .children(command.shortcut.map(|name| key(ui, name))),
                )
        })
        .collect();
    let after = commands.len().saturating_sub(first + MOST);

    floating(ui, "find-panel", 620.)
        .child(
            div()
                .flex()
                .items_center()
                .h(px(48.))
                .px(px(16.))
                .border_b_1()
                .border_color(c.line)
                .text_size(px(15.))
                .map(|field| match query.is_empty() {
                    true => field
                        .child(caret(ui))
                        .child(div().text_color(c.quiet).child("Find or do anything")),
                    false => field
                        .child(div().text_color(c.ink).child(query.to_string()))
                        .child(caret(ui)),
                }),
        )
        .child(div().flex().flex_col().p(px(6.)).children(rows).when(commands.is_empty(), |d| {
            d.child(div().p(px(10.)).text_color(c.quiet).child("Nothing here goes by that name."))
        }))
        .when(after > 0, |d| {
            let text = format!("{after} more. Type to narrow them down.");
            d.child(div().px(px(16.)).pb(px(10.)).text_color(c.quiet).child(text))
        })
}

fn caret(ui: &Ui) -> Div {
    div().flex_none().w(px(1.5)).h(px(18.)).mx(px(1.)).bg(ui.c.act)
}

fn may(ui: &Ui, s: &AppState) -> Stateful<Div> {
    let c = ui.c;
    // The fourth, editing source, has nothing behind it yet.
    let tiers = [TrustTier::Observe, TrustTier::Propose, TrustTier::Tune];
    floating(ui, "may", 400.)
        .p(px(14.))
        .gap(px(4.))
        .child(heading(ui, "What Binmap may do here").mb(px(6.)))
        .children(tiers.into_iter().enumerate().map(|(index, tier)| {
            let (name, about) = permission(tier);
            let here = s.tier == tier;
            let mark = div().flex_none().mt(px(3.)).size(px(13.)).rounded_full().border_2();
            let mark = match here {
                true => mark.border_color(c.act).bg(c.act),
                false => mark.border_color(c.quiet),
            };
            ui.on(
                div()
                    .id(("tier", index))
                    .flex()
                    .gap(px(10.))
                    .p(px(8.))
                    .rounded(px(8.))
                    .when(here, |row| row.bg(c.press))
                    .hover(move |s| s.bg(c.hover)),
                Action::SetTier(tier),
            )
            .child(mark)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .child(heading(ui, name))
                    .child(div().child(about)),
            )
        }))
}

fn targets(ui: &Ui, s: &AppState) -> Stateful<Div> {
    let c = ui.c;
    floating(ui, "targets", 380.)
        .p(px(6.))
        .max_h(px(520.))
        .overflow_y_scroll()
        .children(s.targets.iter().enumerate().map(|(index, target)| {
            let here = s.selected_target.as_ref() == Some(&target.id);
            let kind = if target.kind == "bin" { "program" } else { target.kind.as_str() };
            ui.on(
                row()
                    .id(("target", index))
                    .flex_none()
                    .h(px(34.))
                    .px(px(10.))
                    .rounded(px(7.))
                    .when(here, |row| row.bg(c.press))
                    .hover(move |s| s.bg(c.hover)),
                Action::SelectTarget(target.id.clone()),
            )
            .child(heading(ui, target.name.clone()).min_w_0().truncate())
            .child(
                div()
                    .flex_none()
                    .text_color(c.quiet)
                    .child(format!("{kind} in {}", target.package)),
            )
        }))
        .child(
            div().flex_none().mt(px(6.)).pt(px(6.)).border_t_1().border_color(c.line).child(
                ui.on(
                    div()
                        .id("other")
                        .flex()
                        .items_center()
                        .h(px(34.))
                        .px(px(10.))
                        .rounded(px(7.))
                        .hover(move |s| s.bg(c.hover)),
                    Action::ChooseFolder,
                )
                .child(heading(ui, "Open another project")),
            ),
        )
}

fn cores(ui: &Ui, s: &AppState, chosen: usize) -> Stateful<Div> {
    let c = ui.c;
    let root = s.root.as_deref().unwrap_or_default();
    let found =
        div().id("found-cores").flex().flex_col().gap(px(6.)).max_h(px(380.)).overflow_y_scroll();
    let found = found.children(s.cores.iter().enumerate().map(|(index, core)| {
        let path = core.display().to_string();
        let shown = path.strip_prefix(root).unwrap_or(&path).trim_start_matches('/');
        ui.on(
            div()
                .id(("core", index))
                .flex_none()
                .px(px(10.))
                .py(px(7.))
                .rounded(px(7.))
                .border_1()
                .border_color(if index == chosen { c.line_strong } else { c.hover })
                .bg(if index == chosen { c.press } else { c.hover })
                .hover(move |s| s.bg(c.press)),
            Action::CheckCrash(core.clone()),
        )
        .child(mono(shown.to_string()).text_color(c.ink).truncate())
    }));
    floating(ui, "cores", 560.)
        .p(px(16.))
        .gap(px(6.))
        .child(heading(ui, "Which core dump?"))
        .child(div().mb(px(6.)).child(
            "A core dump is what Linux saves of a program at the moment it crashes. It has to \
             come from this build.",
        ))
        .child(found)
        .when(s.cores.is_empty(), |d| {
            d.child(div().text_color(c.quiet).child("None were found beside this project."))
        })
        .child(
            div().flex().mt(px(8.)).child(
                button(ui, "choose-core", "Choose a file", Action::ChooseCore)
                    .when(chosen == s.cores.len(), |button| button.border_color(c.act)),
            ),
        )
}
