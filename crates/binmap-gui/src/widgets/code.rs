//! Source, with a line of it lit.

use crate::dispatch::Ui;
use crate::theme::{Colours, MONO};
use binmap_core::profile::{Listing, SourceLine};
use gpui_kit::prelude::*;
use gpui_kit::{Div, FontStyle, FontWeight, HighlightStyle, SharedString, StyledText, div, px};
use std::ops::Range;

/// Draw a listing under its path, or say why there is none.
///
/// `share` turns the samples on a line into the figure beside it.
pub fn listing(
    ui: &Ui,
    root: Option<&str>,
    listing: &Listing,
    lit: Option<u32>,
    share: Option<&dyn Fn(u64) -> f64>,
) -> Div {
    let c = ui.c;
    let path = root
        .and_then(|root| listing.file.strip_prefix(root))
        .map_or(listing.file.as_str(), |rest| rest.trim_start_matches('/'));
    let body = match &listing.unavailable {
        Some(reason) => div().px(px(16.)).py(px(4.)).text_color(c.quiet).child(reason.clone()),
        None => {
            let indent = common_indent(&listing.lines);
            div().flex().flex_col().font_family(MONO).text_size(px(12.)).children(
                listing.lines.iter().map(|line| {
                    let percent = share.map(|share| match line.samples {
                        0 => String::new(),
                        samples => format!("{:.1}%", share(samples) * 100.0),
                    });
                    source_line(ui, line, indent, lit == Some(line.number), percent)
                }),
            )
        }
    };
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(
            div().font_family(MONO).text_size(px(12.)).text_color(c.quiet).child(path.to_string()),
        )
        .child(
            body.py(px(9.))
                .rounded(px(10.))
                .bg(c.well)
                .border_1()
                .border_color(c.line)
                .overflow_hidden(),
        )
}

fn source_line(
    ui: &Ui,
    line: &SourceLine,
    indent: usize,
    lit: bool,
    percent: Option<String>,
) -> Div {
    let c = ui.c;
    let text = line.text.get(indent..).unwrap_or("").trim_end().replace('\t', "    ");
    let styles: Vec<(Range<usize>, HighlightStyle)> =
        paint(&text).into_iter().map(|(range, part)| (range, style(&c, part))).collect();
    div()
        .flex()
        .items_center()
        .h(px(20.))
        .px(px(16.))
        .when(lit, |line| line.bg(c.warn_wash))
        .child(div().flex_none().w(px(40.)).text_color(c.quiet).child(line.number.to_string()))
        .when_some(percent, |row, percent| {
            row.child(
                div()
                    .flex()
                    .flex_none()
                    .justify_end()
                    .w(px(48.))
                    .text_color(c.ink)
                    .font_weight(FontWeight::BOLD)
                    .child(percent),
            )
        })
        .child(
            div()
                .ml(px(16.))
                .min_w_0()
                .whitespace_nowrap()
                .overflow_hidden()
                .text_color(c.text)
                .child(StyledText::new(SharedString::from(text)).with_highlights(styles)),
        )
}

/// Spaces every line starts with, which say nothing in an excerpt.
fn common_indent(lines: &[SourceLine]) -> usize {
    lines
        .iter()
        .filter(|line| !line.text.trim().is_empty())
        .map(|line| line.text.len() - line.text.trim_start_matches(' ').len())
        .min()
        .unwrap_or(0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Keyword,
    Type,
    Comment,
    Text,
}

fn style(c: &Colours, part: Part) -> HighlightStyle {
    match part {
        Part::Keyword => HighlightStyle {
            color: Some(c.ink),
            font_weight: Some(FontWeight::BOLD),
            ..HighlightStyle::default()
        },
        Part::Type => HighlightStyle { color: Some(c.kind), ..HighlightStyle::default() },
        Part::Comment => HighlightStyle {
            color: Some(c.quiet),
            font_style: Some(FontStyle::Italic),
            ..HighlightStyle::default()
        },
        Part::Text => HighlightStyle { color: Some(c.act_text), ..HighlightStyle::default() },
    }
}

const KEYWORDS: [&str; 40] = [
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern",
    "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub",
    "ref", "return", "self", "static", "struct", "super", "trait", "true", "type", "unsafe", "use",
    "where", "while", "int", "void", "char",
];

/// Which parts of one line to set apart.
///
/// One line at a time and no further, so a comment or a text that began on an
/// earlier line is drawn as if it had not. Enough to read by; not a parser.
fn paint(line: &str) -> Vec<(Range<usize>, Part)> {
    let mut parts = Vec::new();
    let mut rest = line.char_indices().peekable();
    while let Some((start, character)) = rest.next() {
        if line[start..].starts_with("//") {
            parts.push((start..line.len(), Part::Comment));
            break;
        }
        if character == '"' {
            let mut escaped = false;
            let mut end = line.len();
            for (at, next) in rest.by_ref() {
                if next == '"' && !escaped {
                    end = at + 1;
                    break;
                }
                escaped = next == '\\' && !escaped;
            }
            parts.push((start..end, Part::Text));
            continue;
        }
        if character.is_alphabetic() || character == '_' {
            let mut end = start + character.len_utf8();
            while let Some((at, next)) = rest.peek().copied() {
                if !next.is_alphanumeric() && next != '_' {
                    break;
                }
                end = at + next.len_utf8();
                rest.next();
            }
            let word = &line[start..end];
            if KEYWORDS.contains(&word) {
                parts.push((start..end, Part::Keyword));
            } else if character.is_uppercase() {
                parts.push((start..end, Part::Type));
            }
        }
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn painted(line: &str) -> Vec<(&str, Part)> {
        paint(line).into_iter().map(|(range, part)| (&line[range], part)).collect()
    }

    #[test]
    fn a_line_is_set_apart_by_what_its_words_are() {
        assert_eq!(
            painted(r#"let name: String = "a \" // b"; // why"#),
            [
                ("let", Part::Keyword),
                ("String", Part::Type),
                (r#""a \" // b""#, Part::Text),
                ("// why", Part::Comment),
            ]
        );
        assert_eq!(painted("letter_if"), []);
    }

    #[test]
    fn lines_that_would_split_a_character_are_survived() {
        for line in ["\"عربي", "/// — dash", "é", "'\"'", "\\"] {
            paint(line);
        }
    }

    #[test]
    fn the_shared_indent_goes_and_blank_lines_do_not_count() {
        let line = |text: &str| SourceLine { number: 1, text: text.into(), samples: 0 };
        assert_eq!(common_indent(&[line("    a"), line(""), line("      b")]), 4);
        assert_eq!(common_indent(&[]), 0);
    }
}
