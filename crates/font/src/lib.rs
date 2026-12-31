//! Fonts: their tables, the outlines of their glyphs and how text is turned
//! into glyphs.

mod cff;
mod choice;
mod color;
mod data;
mod face;
mod glyf;
mod layout;
mod path;
mod read;
mod script;
mod shape;
mod system;
mod variation;
mod woff;

pub use choice::{Slant, Traits, Wish, choose};
pub use color::{Layer, Picture};
pub use data::Data;
pub use face::{Face, Metrics, NoFont, count};
pub use path::{Matrix, Outline, Point, Segment};
pub use shape::{Feature, Font, Glyph, Request, is_ignorable};
pub use system::{Entry, Stamp, System};
pub use variation::{Axis, normalize};
pub use woff::{is_font, unpack};
