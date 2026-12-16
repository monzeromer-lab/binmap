//! The design system, in Rust.
//!
//! One look, called Bench, and it is dark: near-black ground, panels one step
//! above it, and teal for the reader's own code. The names are the ones the
//! approved screens use, so the two can be compared by a person.
//!
//! Three rules that are easy to break later:
//!
//! - **Colour is for data.** Teal means "yours", amber "look here", red "bad".
//!   Chrome is grey, so that when colour appears it is saying something.
//! - **Depth is surface value, not shadow.** Ground, sheet, raised, hover,
//!   press. Only what floats over the page has a shadow.
//! - **A figure is set in the code face** so that columns of them line up.

use binmap_core::attribution::Owner;
use binmap_core::finding::Provenance;
use gpui_kit::{Background, Hsla, pattern_slash, rgba, solid_background};

/// For words.
pub const SANS: &str = "IBM Plex Sans";
/// For figures, names and source.
pub const MONO: &str = "Lilex";

/// The faces above, so a machine without them still looks like this.
pub fn fonts() -> Vec<std::borrow::Cow<'static, [u8]>> {
    vec![
        include_bytes!("../../assets/fonts/IBMPlexSans-Regular.ttf").as_slice().into(),
        include_bytes!("../../assets/fonts/IBMPlexSans-SemiBold.ttf").as_slice().into(),
        include_bytes!("../../assets/fonts/Lilex-Regular.ttf").as_slice().into(),
        include_bytes!("../../assets/fonts/Lilex-Bold.ttf").as_slice().into(),
    ]
}

#[derive(Debug, Clone, Copy)]
pub struct Colours {
    /// Behind everything.
    pub ground: Hsla,
    /// A panel.
    pub sheet: Hsla,
    /// A card on a panel.
    pub raised: Hsla,
    pub hover: Hsla,
    pub press: Hsla,
    /// Sunk below its panel: source, and fields.
    pub well: Hsla,
    pub line: Hsla,
    pub line_strong: Hsla,

    /// What to read first.
    pub ink: Hsla,
    pub text: Hsla,
    pub quiet: Hsla,

    /// The one thing to press, and code the reader wrote.
    pub act: Hsla,
    pub act_hover: Hsla,
    /// On top of `act`.
    pub act_ink: Hsla,
    pub act_text: Hsla,

    pub good: Hsla,
    pub bad: Hsla,
    pub warn: Hsla,
    pub bad_wash: Hsla,
    pub warn_wash: Hsla,
    /// Takes more than it did.
    pub slower: Hsla,
    /// Types, in source.
    pub kind: Hsla,

    pub dependency: Hsla,
    pub std: Hsla,
    pub made: Hsla,
    /// Coldest to hottest.
    pub heat: [Hsla; 5],
    pub scrim: Hsla,
}

impl Default for Colours {
    fn default() -> Self {
        let solid = |value: u32| Hsla::from(rgba(value << 8 | 0xFF));
        let wash = |value: u32| Hsla::from(rgba(value));
        let act = solid(0x4CC3B0);
        Self {
            ground: solid(0x0C0E0E),
            sheet: solid(0x171A1A),
            raised: solid(0x1F2323),
            hover: solid(0x262B2B),
            press: solid(0x303737),
            well: solid(0x101313),
            line: wash(0xDCF0EC14),
            line_strong: wash(0xDCF0EC2E),

            ink: solid(0xECF1F0),
            text: solid(0xBDC7C5),
            quiet: solid(0x8D9997),

            act,
            act_hover: solid(0x6AD6C4),
            act_ink: solid(0x04201B),
            act_text: solid(0x7ADBCB),

            good: solid(0x7CD39A),
            bad: solid(0xF59089),
            warn: solid(0xE9BF68),
            bad_wash: wash(0xF0786E24),
            warn_wash: wash(0xECBE6024),
            slower: solid(0xEC9A6A),
            kind: solid(0xA9B8F0),

            dependency: solid(0x465150),
            std: solid(0x343D3C),
            made: solid(0x252B2A),
            heat: [solid(0x1F2424), solid(0x1E3B37), solid(0x22564E), solid(0x2A776B), act],
            scrim: wash(0x060808A8),
        }
    }
}

impl Colours {
    /// What an area is painted with, and what is readable on top of it.
    pub fn owner(&self, owner: Owner) -> (Background, Hsla) {
        match owner {
            Owner::Yours => (solid_background(self.act), self.act_ink),
            Owner::Dependency => (solid_background(self.dependency), self.ink),
            Owner::Std => (solid_background(self.std), self.ink),
            // Hatched over `made`: nobody wrote this, so it should not look
            // like one more crate.
            Owner::Compiler => (pattern_slash(self.line_strong, 1., 6.), self.ink),
        }
    }

    /// The heat scale, and what is readable on it. `heat` is from 0 to 1.
    pub fn heat(&self, heat: f64) -> (Hsla, Hsla) {
        let step = match heat {
            h if h <= 0.0 => 0,
            h if h < 0.15 => 1,
            h if h < 0.4 => 2,
            h if h < 0.75 => 3,
            _ => 4,
        };
        (self.heat[step], if step == 4 { self.act_ink } else { self.ink })
    }

    /// The colour of a provenance mark. Decided here and nowhere else, so one
    /// cannot be drawn in another's colour by accident.
    pub fn provenance(&self, provenance: &Provenance) -> Hsla {
        match provenance {
            Provenance::Measured => self.good,
            Provenance::Derived { .. } => self.act_text,
            Provenance::InferredNatively { .. } | Provenance::InferredExternally { .. } => {
                self.warn
            }
        }
    }
}

#[cfg(test)]
mod tests;
