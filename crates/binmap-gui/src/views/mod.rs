//! The pages.
//!
//! Each is a function from the state to something drawn. None of them
//! computes anything about the program: the dependency graph does not let them
//! (§2.4), and what looks like a conclusion here was read from
//! `binmap_core::worklist` or `binmap_core::map`.

pub mod ask;
pub mod browse;
pub mod case;
pub mod change;
pub mod crash;
pub mod frame;
pub mod list;
pub mod load;
pub mod log;
pub mod machine;
pub mod overlays;
pub mod replay;
pub mod settings;
pub mod speed;
pub mod start;
pub mod summary;

use crate::dispatch::Ui;
use crate::state::{AppState, Place};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Div, Pixels, Size, div, px};

/// Everything under the title bar, in a window the size of `view`.
pub fn body(ui: &Ui, s: &AppState, view: Size<Pixels>) -> Div {
    let body = div().flex().flex_1().min_h_0().gap(px(8.)).px(px(8.)).pb(px(8.));
    let body = match s.place {
        Place::Map => body.child(browse::outline(ui, s)).child(browse::map(ui, s, view)),
        _ => body.child(list::list(ui, s)).child(panel(ui).flex_1().child(place(ui, s))),
    };
    match (s.ask, s.is_browsing()) {
        (true, _) => body.child(ask::panel(ui, s)),
        (false, true) => body.child(browse::about(ui, s)),
        (false, false) => body,
    }
}

fn place(ui: &Ui, s: &AppState) -> AnyElement {
    match (&s.place, s.case()) {
        (Place::Case(_), Some(case)) => case::page(ui, s, case).into_any_element(),
        (Place::Speed, _) => speed::page(ui, s).into_any_element(),
        (Place::Settings, _) => settings::page(ui, s).into_any_element(),
        (Place::Machine, _) => machine::page(ui, s).into_any_element(),
        (Place::Log, _) => log::page(ui, s).into_any_element(),
        (Place::Change, _) => change::page(ui, s).into_any_element(),
        _ => summary::page(ui, s).into_any_element(),
    }
}

/// One of the rounded sheets the window is made of.
pub fn panel(ui: &Ui) -> Div {
    div().flex().flex_col().min_w_0().min_h_0().rounded(px(12.)).bg(ui.c.sheet).overflow_hidden()
}

#[cfg(test)]
mod tests;
