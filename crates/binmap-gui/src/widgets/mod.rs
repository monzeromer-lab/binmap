//! Everything drawn in more than one place.
//!
//! One module, so that a framework change touches one place rather than every
//! view. Nothing here knows about the engine.

pub mod code;
pub mod controls;
pub mod fact;
pub mod flame;
pub mod squarify;

pub use controls::{
    button, card, chevron, figure, heading, icon, mono, page, primary, proof, quiet_button, row,
    segmented, swatch,
};
pub use fact::fact;
pub use squarify::{Tile, cull, squarify};
