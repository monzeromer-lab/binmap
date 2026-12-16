//! One reason to believe something.
//!
//! A claim never appears without how it is known. This is the only thing that
//! draws one, and it takes the whole [`Fact`] rather than its parts, so a
//! caller cannot put the wrong mark on a claim.

use crate::dispatch::Ui;
use binmap_core::worklist::Fact;
use gpui_kit::prelude::*;
use gpui_kit::{Div, div, px};

pub fn fact(ui: &Ui, fact: &Fact) -> Div {
    let c = ui.c;
    div()
        .flex()
        .gap(px(12.))
        .py(px(9.))
        .border_t_1()
        .border_color(c.line)
        .child(
            div()
                .flex_none()
                .w(px(12.))
                .text_color(c.provenance(&fact.provenance))
                .child(fact.provenance.glyph().to_string()),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .flex_1()
                .child(div().child(fact.statement.clone()))
                .child(div().text_size(px(12.)).text_color(c.quiet).child(source(fact))),
        )
}

/// How it is known, in the fixed words.
fn source(fact: &Fact) -> String {
    format!("{}, {}", fact.provenance.label(), fact.source)
}

#[cfg(test)]
mod tests {
    use super::*;
    use binmap_core::finding::Provenance;

    #[test]
    fn a_fact_says_how_it_is_known_in_the_fixed_words() {
        for (provenance, word, glyph) in [
            (Provenance::Measured, "Measured", '●'),
            (Provenance::Derived { rule: "one copy has to stay".into() }, "Derived", '◈'),
            (Provenance::InferredNatively { model: "m".into() }, "Inferred, natively", '◆'),
        ] {
            assert_eq!(provenance.glyph(), glyph);
            let fact = Fact { statement: "s".into(), provenance, source: "there".into() };
            assert_eq!(source(&fact), format!("{word}, there"));
        }
    }
}
