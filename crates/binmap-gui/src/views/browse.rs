//! The program as a map.

use super::{frame, panel};
use crate::dispatch::Ui;
use crate::state::{Action, AppState, Place};
use crate::theme::Colours;
use crate::widgets::{
    button, card, chevron, cull, heading, mono, row, segmented, squarify, swatch,
};
use binmap_core::attribution::Owner;
use binmap_core::map::{Cell, Lens, caveat, cells, details, inside, questions};
use binmap_core::worklist::{Question, bytes, capitalised, short_path};
use gpui_kit::prelude::*;
use gpui_kit::{Div, FontWeight, Pixels, Size, Stateful, div, px, relative};

const OUTLINE: f32 = 228.;
const ABOUT: f32 = 360.;

/// Cells under their owners, in the fixed order, leaving out owners of
/// nothing.
pub fn groups(cells: &[Cell]) -> Vec<(Owner, u64, Vec<&Cell>)> {
    Owner::ALL
        .into_iter()
        .map(|owner| {
            let mine: Vec<&Cell> = cells.iter().filter(|cell| cell.owner == owner).collect();
            (owner, mine.iter().map(|cell| cell.bytes).sum(), mine)
        })
        .filter(|(_, bytes, _)| *bytes > 0)
        .collect()
}

/// Paint an element as code of one owner.
pub fn painted(element: Div, c: &Colours, owner: Owner) -> Div {
    let (fill, _) = c.owner(owner);
    match owner {
        Owner::Compiler => {
            element.relative().bg(c.made).child(div().absolute().inset_0().rounded(px(6.)).bg(fill))
        }
        _ => element.bg(fill),
    }
}

pub fn outline(ui: &Ui, s: &AppState) -> Div {
    let c = ui.c;
    /// Enough to see the shape of a group; the rest are on the map and in
    /// Find.
    const MOST: usize = 40;
    let cells = cells(s.lens, &s.holdings.readings());
    let mut rows =
        div().id("outline").flex().flex_col().flex_1().min_h_0().overflow_y_scroll().p(px(6.));
    for (owner, _, cells) in groups(&cells) {
        rows = rows.child(
            div()
                .flex_none()
                .px(px(9.))
                .pt(px(12.))
                .pb(px(4.))
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(c.quiet)
                .child(owner.label()),
        );
        let rest = cells.len().saturating_sub(MOST);
        rows = rows.children(cells.into_iter().take(MOST).enumerate().map(|(index, cell)| {
            let here = s.region.as_ref() == Some(&cell.name);
            let next = (!here).then(|| cell.name.clone());
            let ink = if here { c.ink } else { c.text };
            ui.on(
                row()
                    .id((owner.label(), index))
                    .flex_none()
                    .px(px(9.))
                    .h(px(27.))
                    .rounded(px(7.))
                    .when(here, |row| row.bg(c.press))
                    .hover(move |s| s.bg(c.hover)),
                Action::Region(next),
            )
            .child(mono(cell.name.clone()).min_w_0().truncate().text_color(ink))
            .child(mono(cell.figure.clone()).flex_none().text_color(if here {
                c.ink
            } else {
                c.quiet
            }))
        }));
        if rest > 0 {
            let text = format!("and {rest} smaller");
            rows =
                rows.child(div().flex_none().px(px(9.)).py(px(4.)).text_color(c.quiet).child(text));
        }
    }
    panel(ui).flex_none().w(px(OUTLINE)).child(rows)
}

pub fn map(ui: &Ui, s: &AppState, view: Size<Pixels>) -> Div {
    let c = ui.c;
    let readings = s.holdings.readings();
    let sheet = panel(ui).flex_1().p(px(12.)).gap(px(10.));
    if readings.attribution.is_none() {
        return sheet.child(empty(ui, s));
    }
    let lenses = Lens::ALL.map(|lens| {
        let there = lens.missing(&readings).is_none();
        (lens.label().into(), s.lens == lens, there.then_some(Action::Lens(lens)))
    });
    let cells = cells(s.lens, &readings);
    let groups = groups(&cells);

    // The exact size is not known until this is laid out, and only its shape
    // matters: the tiles are placed in shares of whatever they get.
    let width = (f32::from(view.width) - OUTLINE - ABOUT - 56.).max(200.);
    let height = (f32::from(view.height) - frame::TITLE_BAR - 150.).max(200.);
    let shares = shares(&groups.iter().map(|(_, bytes, _)| *bytes).collect::<Vec<_>>());

    let mut hidden = 0;
    let columns: Vec<Div> = groups
        .iter()
        .zip(shares)
        .map(|((owner, total, cells), share)| {
            let wide = width * share;
            let sizes: Vec<u64> = cells.iter().map(|cell| cell.bytes).collect();
            let (tiles, small, _) = cull(squarify(&sizes, wide, height), 9.);
            hidden += small;
            let tiles = tiles.into_iter().map(|at| {
                let cell = cells[at.index];
                let place = div()
                    .absolute()
                    .left(relative(at.x / wide))
                    .top(relative(at.y / height))
                    .w(relative(at.width / wide))
                    .h(relative(at.height / height))
                    .p(px(1.));
                place.child(tile(ui, s, cell, at.index, at.width, at.height))
            });
            div()
                .flex()
                .flex_col()
                .w(relative(share))
                .min_w_0()
                .gap(px(6.))
                .child(
                    div()
                        .flex()
                        .gap(px(5.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(heading(ui, owner.label()).min_w_0().truncate())
                        .when(wide > 150., |label| {
                            label.child(div().flex_none().text_color(c.quiet).child(bytes(*total)))
                        }),
                )
                .child(div().relative().flex_1().min_h_0().children(tiles))
        })
        .collect();

    let note = caveat(s.lens, &readings);
    sheet
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(14.))
                .child(segmented(ui, "lens", lenses))
                .child(div().min_w_0().truncate().text_color(c.quiet).child(s.lens.key())),
        )
        .child(div().flex().flex_1().min_h_0().gap(px(8.)).children(columns))
        .child(legend(ui, s.lens, &groups, hidden))
        .children(note.map(|note| div().flex_none().text_color(c.warn).child(note)))
}

/// How wide each group is: by its bytes, but never too narrow to point at.
fn shares(bytes: &[u64]) -> Vec<f32> {
    const NARROWEST: f32 = 0.07;
    let total = bytes.iter().sum::<u64>().max(1) as f32;
    let raised: Vec<f32> =
        bytes.iter().map(|bytes| (*bytes as f32 / total).max(NARROWEST)).collect();
    let sum: f32 = raised.iter().sum::<f32>().max(f32::MIN_POSITIVE);
    raised.into_iter().map(|share| share / sum).collect()
}

fn tile(
    ui: &Ui,
    s: &AppState,
    cell: &Cell,
    index: usize,
    width: f32,
    height: f32,
) -> Stateful<Div> {
    let c = ui.c;
    let here = s.region.as_ref() == Some(&cell.name);
    let base = div();
    let (base, ink) = match s.lens {
        Lens::Size => (painted(base, &c, cell.owner), c.owner(cell.owner).1),
        Lens::Time => {
            let (fill, ink) = c.heat(cell.heat);
            (base.bg(fill), ink)
        }
        Lens::Crash if cell.heat > 0.0 => {
            (base.bg(c.warn.opacity(0.35 + 0.65 * cell.heat as f32)), c.act_ink)
        }
        Lens::Change => match cell.worse {
            Some(true) => (base.bg(c.slower.opacity(0.4 + 0.6 * cell.heat as f32)), c.act_ink),
            Some(false) => (base.bg(c.heat[3]), c.ink),
            None => (base.bg(c.heat[0]), c.quiet),
        },
        Lens::Crash => (base.bg(c.heat[0]), c.quiet),
    };
    let next = (!here).then(|| cell.name.clone());
    let named = width > 58. && height > 22.;
    ui.on(base.id((cell.owner.label(), index)), Action::Region(next))
        .size_full()
        .overflow_hidden()
        .rounded(px(if width.min(height) > 24. { 6. } else { 2. }))
        .border_2()
        .border_color(if here { c.ink } else { gpui_kit::transparent_black() })
        .hover(move |s| s.border_color(c.ink.opacity(0.5)))
        .when(named, |tile| {
            tile.px(px(if width > 90. { 8. } else { 5. }))
                .py(px(if height > 44. { 6. } else { 0. }))
                .text_size(px(12.))
                .text_color(ink)
                .child(div().font_weight(FontWeight::SEMIBOLD).truncate().child(cell.name.clone()))
                .when(height > 44., |tile| tile.child(mono(cell.figure.clone()).truncate()))
        })
}

fn legend(ui: &Ui, lens: Lens, groups: &[(Owner, u64, Vec<&Cell>)], hidden: usize) -> Div {
    let c = ui.c;
    let solid = gpui_kit::solid_background;
    let entries: Vec<(gpui_kit::Background, &'static str)> = match lens {
        Lens::Size => groups.iter().map(|(owner, ..)| (c.owner(*owner).0, owner.label())).collect(),
        Lens::Time => vec![
            (solid(c.heat[0]), "None seen"),
            (solid(c.heat[2]), "Some"),
            (solid(c.heat[4]), "The most CPU time"),
        ],
        Lens::Crash => {
            vec![(solid(c.warn), "Nearest the crash"), (solid(c.heat[0]), "Not on the stack")]
        }
        Lens::Change => vec![
            (solid(c.slower), "Grew"),
            (solid(c.heat[3]), "Shrank"),
            (solid(c.heat[0]), "No change"),
        ],
    };
    div()
        .flex()
        .flex_none()
        .flex_wrap()
        .gap(px(14.))
        .children(entries.into_iter().map(|(fill, label)| swatch(ui, fill, label)))
        .when(hidden > 0, |legend| {
            let text = format!("{hidden} more are too small to draw");
            legend.child(div().text_size(px(12.)).text_color(c.quiet).child(text))
        })
}

/// Nothing to draw yet, and the one thing to do about it.
fn empty(ui: &Ui, s: &AppState) -> Div {
    let here = s.list.unchecked.contains(&Question::Size);
    div()
        .flex()
        .flex_col()
        .size_full()
        .items_center()
        .justify_center()
        .gap(px(10.))
        .child(heading(ui, "There is no map yet").text_size(px(21.)))
        .child(div().text_color(ui.c.quiet).child(match here {
            true => Question::Size.price(&s.capabilities()),
            false => "This program's file cannot be read for sizes.",
        }))
        .when(here && s.progress.is_none(), |d| {
            d.child(crate::widgets::primary(
                ui,
                "map-it",
                "See what takes the space",
                Action::Check(Question::Size),
            ))
        })
}

/// What is known about the selected area, and what it raises.
pub fn about(ui: &Ui, s: &AppState) -> Div {
    let c = ui.c;
    let readings = s.holdings.readings();
    let region = s.region.as_deref();
    let target = s.target().map_or(String::new(), |target| target.name.clone());
    let (over, name) = match region {
        None => ("The whole program", target),
        Some(name) => {
            let owner = readings
                .attribution
                .and_then(|a| a.regions.iter().find(|region| region.name == name))
                .map_or("Outside this file", |region| region.owner.label());
            (owner, name.to_string())
        }
    };
    let facts = details(region, &readings, &s.capabilities()).into_iter().map(|detail| {
        row()
            .py(px(8.))
            .border_t_1()
            .border_color(c.line)
            .child(div().text_color(c.quiet).child(detail.label))
            .child(mono(detail.value).text_color(if detail.bad { c.bad } else { c.ink }))
    });
    let asked = questions(region, &s.list, &readings);
    let asks = asked.iter().enumerate().map(|(index, asked)| {
        let open = s.question == Some(index);
        let question = ui
            .on(row().id(("asked", index)).py(px(9.)).px(px(2.)), Action::Question(index))
            .child(heading(ui, asked.question.clone()).min_w_0())
            .child(chevron(ui, !open));
        div().flex().flex_col().border_t_1().border_color(c.line).child(question).when(open, |d| {
            let place = Place::Case(asked.case.clone());
            d.child(
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(10.))
                    .px(px(2.))
                    .pb(px(12.))
                    .child(asked.answer.clone())
                    .child(button(ui, ("more", index), "See more", Action::Go(place))),
            )
        })
    });
    let largest = region
        .and_then(|name| readings.attribution?.regions.iter().find(|region| region.name == name))
        .filter(|region| region.largest.len() > 1)
        .map(|region| {
            let whole = region.bytes.max(1) as f32;
            card(ui).mt(px(20.)).gap(px(8.)).child(heading(ui, "The largest in it")).children(
                inside(region, 10).into_iter().map(|(name, size)| {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .child(
                            row()
                                .child(mono(short_path(&name)).min_w_0().truncate())
                                .child(mono(bytes(size)).flex_none().text_color(c.ink)),
                        )
                        .child(
                            div()
                                .h(px(3.))
                                .rounded(px(2.))
                                .bg(c.dependency)
                                .w(relative((size as f32 / whole).max(0.01))),
                        )
                }),
            )
        });

    let chain = region
        .and_then(|name| readings.attribution?.regions.iter().find(|region| region.name == name))
        .filter(|region| region.brought_in_by.len() > 1)
        .map(|region| {
            let steps = region.brought_in_by.iter().enumerate().map(|(index, file)| {
                let word = if index == 0 { "starts at" } else { "imports" };
                div()
                    .flex()
                    .gap(px(8.))
                    .child(div().flex_none().w(px(58.)).text_color(c.quiet).child(word))
                    .child(mono(file.clone()).min_w_0())
            });
            card(ui).mt(px(20.)).gap(px(6.)).child(heading(ui, "Why it is here")).children(steps)
        });

    // Of the whole program only: no area is divided this way.
    let kinds =
        readings.attribution.filter(|a| region.is_none() && !a.drivers.is_empty()).map(|a| {
            let worked_out = a.inferred_fraction * 100.0;
            card(ui)
                .mt(px(20.))
                .gap(px(6.))
                .child(heading(ui, "What kind of thing it is"))
                .children(a.drivers.iter().filter(|(_, size)| *size > 0).map(|(driver, size)| {
                    row()
                        .child(div().min_w_0().truncate().child(capitalised(driver.label())))
                        .child(mono(bytes(*size)).flex_none().text_color(c.ink))
                }))
                .when(worked_out >= 0.5, |card| {
                    let text = format!(
                        "{worked_out:.0}% of these bytes have no size of their own in the file. \
                     Theirs was worked out from where the next thing starts."
                    );
                    card.child(div().text_color(c.quiet).child(text))
                })
                .when(!a.generic_arguments_available, |card| {
                    card.child(div().text_color(c.quiet).child(
                        "This build's names do not say which types a generic was compiled for, so \
                     repeated code cannot be counted.",
                    ))
                })
        });

    let content = div()
        .id("about")
        .flex()
        .flex_col()
        .size_full()
        .overflow_y_scroll()
        .px(px(18.))
        .py(px(16.))
        .child(div().text_color(c.quiet).child(over))
        .child(heading(ui, name).text_size(px(18.)).line_height(px(26.)).mb(px(14.)).min_w_0())
        .children(facts)
        .when(!asked.is_empty(), |d| {
            d.child(heading(ui, "Worth asking").mt(px(20.)).mb(px(8.))).children(asks)
        })
        .children(chain)
        .children(largest)
        .children(kinds);
    panel(ui).flex_none().w(px(ABOUT)).child(content)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_group_of_nearly_nothing_is_still_wide_enough_to_point_at() {
        let shares = shares(&[1_000_000, 10, 500_000]);
        assert!(shares[1] > 0.06, "{shares:?}");
        assert!((shares.iter().sum::<f32>() - 1.0).abs() < 1e-4);
        assert!(shares[0] > shares[2]);
    }

    #[test]
    fn groups_keep_their_order_and_drop_what_is_empty() {
        let cell = |owner, bytes| Cell {
            name: "n".into(),
            owner,
            bytes,
            figure: String::new(),
            heat: 0.0,
            worse: None,
        };
        let cells = [cell(Owner::Std, 5), cell(Owner::Yours, 3), cell(Owner::Yours, 2)];
        let groups: Vec<_> = groups(&cells).into_iter().map(|(o, b, c)| (o, b, c.len())).collect();
        assert_eq!(groups, [(Owner::Yours, 5, 2), (Owner::Std, 5, 1)]);
    }
}
