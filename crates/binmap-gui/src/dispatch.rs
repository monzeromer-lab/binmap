//! One way for a view to ask for something.

use crate::state::Action;
use crate::theme::Colours;
use gpui_kit::prelude::*;
use gpui_kit::{App, ClickEvent, Div, Stateful, Window};
use std::rc::Rc;

/// What a view calls to ask for something.
pub type Dispatch = Rc<dyn Fn(Action, &mut Window, &mut App)>;

/// What every view is handed beside the state: the colours, and a way to ask.
#[derive(Clone)]
pub struct Ui {
    pub c: Colours,
    pub dispatch: Dispatch,
    /// There is a file and no project, so what needs one is not drawn.
    pub reading: bool,
    /// Everything drawn that can be clicked, for a test to read.
    #[cfg(test)]
    pub offered: Rc<std::cell::RefCell<Vec<Action>>>,
}

impl Ui {
    pub fn new(dispatch: Dispatch) -> Self {
        Self {
            c: Colours::default(),
            dispatch,
            reading: false,
            #[cfg(test)]
            offered: Rc::default(),
        }
    }

    /// Make an element ask for `action` when clicked.
    ///
    /// The pointer is part of it: something that answers a click and does not
    /// say so is a control found only by accident.
    pub fn on(&self, element: Stateful<Div>, action: Action) -> Stateful<Div> {
        if self.reading && action.needs_the_project() {
            return element.hidden();
        }
        #[cfg(test)]
        self.offered.borrow_mut().push(action.clone());
        let dispatch = Rc::clone(&self.dispatch);
        element.cursor_pointer().on_click(move |_: &ClickEvent, window, cx| {
            dispatch(action.clone(), window, cx);
        })
    }
}
