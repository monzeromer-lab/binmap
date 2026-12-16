//! What this computer has, what it lacks, and the command that fixes it.

use crate::dispatch::Ui;
use crate::state::{Action, AppState};
use crate::widgets::{self, button, heading, mono, row};
use binmap_core::facade::{Probe, ProbeStatus};
use gpui_kit::prelude::*;
use gpui_kit::{Div, Stateful, div, px};

pub fn page(ui: &Ui, s: &AppState) -> Stateful<Div> {
    let unmet = s.probes.iter().filter(|probe| probe.needs_attention()).count();
    let about = match unmet {
        0 => "Everything Binmap uses is here.".to_string(),
        1 => "One thing is missing. The rest still works without it.".into(),
        n => format!("{n} things are missing. The rest still works without them."),
    };
    let mut groups: Vec<(&str, Vec<&Probe>)> = Vec::new();
    for probe in &s.probes {
        match groups.iter_mut().find(|(name, _)| *name == probe.group) {
            Some((_, probes)) => probes.push(probe),
            None => groups.push((&probe.group, vec![probe])),
        }
    }
    let body = div()
        .child(
            row()
                .child(heading(ui, "This computer").text_size(px(21.)).line_height(px(29.)))
                .child(match s.probing {
                    true => div().text_color(ui.c.quiet).child("Looking…").into_any_element(),
                    false => {
                        button(ui, "recheck", "Look again", Action::Recheck).into_any_element()
                    }
                }),
        )
        .child(div().text_color(ui.c.quiet).child(about))
        .children(groups.into_iter().map(|(name, probes)| {
            div()
                .flex()
                .flex_col()
                .mt(px(22.))
                .child(heading(ui, name.to_string()).mb(px(6.)))
                .children(probes.into_iter().map(|probe| line(ui, probe)))
        }));
    widgets::page("machine", body)
}

fn line(ui: &Ui, probe: &Probe) -> Div {
    let c = ui.c;
    let (mark, colour) = match probe.status {
        ProbeStatus::Present => ("●", c.good),
        ProbeStatus::Missing => ("■", c.bad),
        ProbeStatus::Unusable => ("▲", c.warn),
    };
    div()
        .flex()
        .gap(px(12.))
        .py(px(8.))
        .border_t_1()
        .border_color(c.line)
        .child(div().flex_none().w(px(12.)).text_color(colour).child(mark))
        .child(div().flex_none().w(px(190.)).text_color(c.ink).child(probe.name.clone()))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap(px(4.))
                .child(div().child(probe.detail.clone()))
                .children(probe.remedy.clone().map(|remedy| mono(remedy).text_color(c.ink))),
        )
}
