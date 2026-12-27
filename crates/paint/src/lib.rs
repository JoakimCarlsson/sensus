//! Draws shapes, pictures and glyphs into bitmaps.

mod blend;
mod blur;
mod commands;
mod filter;
mod glyph;
mod path;
mod raster;
mod record;
mod source;
mod stroke;
mod surface;

pub use blend::Blend;
pub use commands::read_commands;
pub use filter::{Filter, apply as apply_filter, grown as grown_by_filter, tinted};
pub use font::{Matrix, Outline, Point, Segment};
pub use glyph::{Run, draw_glyphs, glyph_outline};
pub use path::{Rect, add_ellipse, add_rect, add_round_rect, contains, invert, round_corners};
pub use raster::{Area, Mask, Raster, Rule, flatten};
pub use record::{Op, Record, Trail};
pub use source::{Extend, Gradient, Projection, Shape, Smoothing, Source, Tile};
pub use stroke::{Cap, Join, Stroke, stroke};
pub use surface::{Clip, Paint, Surface};

/// A color whose parts were multiplied by its alpha, as red, green, blue and
/// alpha.
pub type Pixel = [u8; 4];

/// Divides by 255 and rounds.
#[inline(always)]
pub(crate) fn div255(value: u32) -> u32 {
    let value = value + 128;
    (value + (value >> 8)) >> 8
}

/// Multiplies the parts of a color by its alpha.
#[inline]
pub fn premultiply([red, green, blue, alpha]: [u8; 4]) -> Pixel {
    let by = |part: u8| div255(u32::from(part) * u32::from(alpha)) as u8;
    [by(red), by(green), by(blue), alpha]
}

/// Undoes the multiplication by alpha.
#[inline]
pub fn unpremultiply(pixel: Pixel) -> [u8; 4] {
    let alpha = u32::from(pixel[3]);
    if alpha == 255 || alpha == 0 {
        return if alpha == 0 { [0; 4] } else { pixel };
    }
    let by = |part: u8| ((u32::from(part) * 255 + alpha / 2) / alpha).min(255) as u8;
    [by(pixel[0]), by(pixel[1]), by(pixel[2]), pixel[3]]
}

#[cfg(test)]
mod tests;
