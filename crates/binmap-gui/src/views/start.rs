//! Before there is a project to show.

use crate::dispatch::Ui;
use crate::state::Action;
use crate::widgets::{button, heading, mono, primary, row};
use gpui_kit::prelude::*;
use gpui_kit::{Div, ExternalPaths, div, px};
use std::path::PathBuf;

/// `refused` is why the last folder could not be opened.
pub fn page(
    ui: &Ui,
    opening: Option<&str>,
    refused: Option<&str>,
    recent: &[PathBuf],
    chosen: Option<usize>,
) -> Div {
    let c = ui.c;
    let drop = ui.clone();
    let choose = primary(ui, "choose", "Choose a folder", Action::ChooseFolder);
    let area = div()
        .id("drop")
        .flex()
        .flex_col()
        .items_center()
        .gap(px(12.))
        .py(px(34.))
        .px(px(24.))
        .rounded(px(12.))
        .border_2()
        .border_dashed()
        .border_color(c.line_strong)
        .bg(c.raised)
        .drag_over::<ExternalPaths>(move |style, _, _, _| style.border_color(c.act))
        .on_drop(move |paths: &ExternalPaths, window, cx| {
            if let Some(path) = paths.paths().first() {
                (drop.dispatch)(Action::OpenProject(path.clone()), window, cx);
            }
        })
        .map(|area| match opening {
            Some(path) => {
                area.child(heading(ui, "Opening")).child(mono(path.to_string()).text_color(c.quiet))
            }
            None => area
                .child(heading(ui, "Drop a project here"))
                .child(
                    div()
                        .text_color(c.quiet)
                        .child("The folder with Cargo.toml, package.json or a .csproj in it. Opening changes nothing in it."),
                )
                .child(
                    div().flex().gap(px(8.)).child(choose).child(button(
                        ui,
                        "session",
                        "Open a file somebody sent",
                        Action::ChooseSession,
                    )),
                ),
        });
    let recent = recent.iter().enumerate().map(|(index, path)| {
        let name = path.file_name().map(|name| name.to_string_lossy().into_owned());
        ui.on(
            row()
                .id(("recent", index))
                .h(px(36.))
                .px(px(10.))
                .rounded(px(8.))
                .when(chosen == Some(index), |row| row.bg(c.press))
                .hover(move |s| s.bg(c.hover)),
            Action::OpenProject(path.clone()),
        )
        .child(heading(ui, name.unwrap_or_default()).flex_none())
        .child(mono(path.display().to_string()).min_w_0().truncate().text_color(c.quiet))
    });
    div().flex().size_full().p(px(8.)).child(
        super::panel(ui).size_full().items_center().justify_center().child(
            div()
                .flex()
                .flex_col()
                .w(px(560.))
                .gap(px(16.))
                .child(
                    heading(ui, "What did your build produce?")
                        .text_size(px(25.))
                        .line_height(px(34.)),
                )
                .children(refused.map(|reason| {
                    div()
                        .p(px(12.))
                        .rounded(px(10.))
                        .bg(c.bad_wash)
                        .text_color(c.ink)
                        .child(reason.to_string())
                }))
                .child(area)
                .when(recent.len() > 0 && opening.is_none(), |d| {
                    d.child(
                        div()
                            .flex()
                            .flex_col()
                            .child(div().pb(px(4.)).px(px(10.)).text_color(c.quiet).child("Recent"))
                            .children(recent),
                    )
                }),
        ),
    )
}
