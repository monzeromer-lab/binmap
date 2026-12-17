//! What floats over the page.

use super::frame::TITLE_BAR;
use crate::dispatch::Ui;
use crate::state::{Action, AppState, AtKeys, Overlay, permission};
use crate::theme::MONO;
use crate::widgets::{button, heading, mono, primary, quiet_button, row};
use binmap_core::Capability;
use binmap_core::config::TrustTier;
use binmap_core::reasoner::{ProviderKey, Secret};
use gpui_kit::prelude::*;
use gpui_kit::{Div, SharedString, Stateful, div, px};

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
        Overlay::Keys(at) => {
            behind(ui).bg(c.scrim).items_center().pt(px(90.)).child(keys(ui, s, at))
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
        .when(s.capabilities().has(Capability::DeploymentSize), |d| {
            d.child(div().mt(px(6.)).child(
                "To have .NET write one, start the program from this project's folder with these \
                 set, and let it crash:",
            ))
            .child(
                mono("DOTNET_DbgEnableMiniDump=1 DOTNET_DbgMiniDumpName=coredump.%p")
                    .text_color(c.ink),
            )
            .child(div().mt(px(6.)).child(
                "One that carries .NET inside its own file needs a third, and its core dump is \
                 much larger:",
            ))
            .child(mono("DOTNET_DbgMiniDumpType=4").text_color(c.ink))
            .child(div().mt(px(6.)).child(
                "One that was compiled to a native program is saved by Linux. Run this first, in \
                 the same terminal:",
            ))
            .child(mono("ulimit -c unlimited").text_color(c.ink))
        })
        .child(
            div().flex().mt(px(8.)).child(
                button(ui, "choose-core", "Choose a file", Action::ChooseCore)
                    .when(chosen == s.cores.len(), |button| button.border_color(c.act)),
            ),
        )
}

fn keys(ui: &Ui, s: &AppState, at: &AtKeys) -> Stateful<Div> {
    let c = ui.c;
    let known = s.keys.as_ref();
    let name = |provider: &str| {
        let keys = known.map(|keys| keys.providers.as_slice()).unwrap_or_default();
        let key = keys.iter().find(|key| key.provider == provider);
        key.map_or_else(|| provider.to_string(), |key| key.name.clone())
    };
    let panel = floating(ui, "keys-panel", 560.).p(px(16.)).gap(px(6.));
    let panel = match at {
        AtKeys::List => panel
            .child(heading(ui, "Keys"))
            .child(div().mb(px(6.)).child(
                "A model that is not on this computer needs a key from whoever runs it. Binmap \
                 keeps it in this computer's keyring, and never shows it again.",
            ))
            .children(known.and_then(|keys| keys.unreachable.clone()).map(|reason| {
                div().text_color(c.warn).child(format!(
                    "{reason}. A key can still be given in the variable named below."
                ))
            }))
            .children(
                known
                    .into_iter()
                    .flat_map(|keys| keys.providers.iter().map(move |key| (key, keys)))
                    .map(|(key, keys)| provider(ui, key, keys.unreachable.is_none(), s.keys_busy)),
            ),
        AtKeys::Typing { provider, key } => panel
            .child(heading(ui, format!("The key for {}", name(provider))))
            .child(typed(ui, key))
            .when(!s.keys_busy, |d| {
                d.child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .mt(px(8.))
                        .when(!key.reveal().is_empty(), |d| {
                            d.child(primary(ui, "keep-key", "Keep it", Action::Confirm))
                        })
                        .child(quiet_button(ui, "back", "Cancel", Action::Close)),
                )
            }),
        AtKeys::Forgetting(provider) => panel
            .child(heading(ui, format!("Forget the key for {}?", name(provider))))
            .child(div().child(
                "Binmap cannot bring it back, and some providers show a key only once. The key \
                 goes on working until you cancel it with them.",
            ))
            .when(!s.keys_busy, |d| {
                let forget = Action::ForgetKey(provider.clone());
                d.child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .mt(px(8.))
                        .child(button(ui, "forget", "Forget it", forget))
                        .child(quiet_button(ui, "back", "Cancel", Action::Close)),
                )
            }),
    };
    panel
        .when(s.keys_busy, |d| {
            d.child(div().mt(px(6.)).text_color(c.quiet).child(
                "Waiting for an answer. If your keyring is locked, it asks for your password.",
            ))
        })
        .children(s.key_outcome.as_ref().map(|outcome| match outcome {
            Ok(said) => div().mt(px(6.)).text_color(c.good).child(said.clone()),
            Err(reason) => div().mt(px(6.)).text_color(c.bad).child(reason.clone()),
        }))
}

fn provider(ui: &Ui, key: &ProviderKey, can_keep: bool, busy: bool) -> Div {
    let c = ui.c;
    let id = |what: &str| SharedString::from(format!("{what}-{}", key.provider));
    let about = match key.is_there() || can_keep {
        true => key.describe(),
        false => format!("No key. Set {}", key.variable),
    };
    let act = |what, label, action| quiet_button(ui, id(what), label, action);
    row()
        .min_h(px(48.))
        .border_t_1()
        .border_color(c.line)
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(heading(ui, key.name.clone()))
                .child(div().text_size(px(12.)).text_color(c.quiet).child(about)),
        )
        .when(!busy, |d| {
            d.when(key.is_there(), |d| {
                d.child(act("try", "Try it", Action::TryKey(key.provider.clone())))
            })
            .when(key.kept.is_some(), |d| {
                d.child(act("forget", "Forget", Action::ForgetKey(key.provider.clone())))
            })
            .when(can_keep, |d| {
                let label = if key.kept.is_some() { "Replace" } else { "Add a key" };
                d.child(act("add", label, Action::TypeKey(key.provider.clone())))
            })
        })
}

/// What has been typed, without showing it: enough to see that a paste
/// arrived, and that it is the right one.
fn typed(ui: &Ui, key: &Secret) -> Div {
    /// As many as the field has room for.
    const MOST: usize = 40;
    let c = ui.c;
    let count = key.reveal().chars().count();
    let field = row()
        .h(px(36.))
        .px(px(12.))
        .rounded(px(8.))
        .bg(c.ground)
        .border_1()
        .border_color(c.act)
        .overflow_hidden();
    if count == 0 {
        let hint = div().text_color(c.quiet).child("Paste it here with Ctrl V, or type it");
        return field.child(div().flex().items_center().child(caret(ui)).child(hint));
    }
    let ends = key.ends_in();
    let hidden = "•".repeat((count - ends.len()).min(MOST));
    field
        .child(
            div()
                .flex()
                .items_center()
                .child(div().text_color(c.ink).child(format!("{hidden}{ends}")))
                .child(caret(ui)),
        )
        .child(div().flex_none().text_color(c.quiet).child(format!("{count} characters")))
}
