//! Glyphs with colours of their own.

use crate::face::Face;
use crate::read::{from, i16_at, index_at, linked_far, offset_at, u8_at, u16_at, u32_at};

/// A glyph that is a picture in a file format of its own.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Picture<'a> {
    /// The file.
    pub data: &'a [u8],
    /// The size of the font it is made for, in pixels.
    pub size: f32,
    /// How far right of the pen its left side is, in its pixels.
    pub left: f32,
    /// How far above the base line its top is, or its bottom if
    /// `is_from_bottom`.
    pub top: f32,
    /// Whether `top` tells where the bottom is.
    pub is_from_bottom: bool,
}

/// A glyph that is a layer of another one.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Layer {
    /// The glyph.
    pub glyph: u16,
    /// Its colour as red, green, blue and alpha, or nothing for that of the
    /// text.
    pub color: Option<[u8; 4]>,
}

impl Face {
    /// Returns a colour of a palette.
    fn palette_color(&self, palette: usize, number: u16) -> Option<[u8; 4]> {
        if number == 0xffff {
            return None;
        }
        let cpal = self.cpal();
        let palette = if palette < index_at(cpal, 4) {
            palette
        } else {
            0
        };
        let first = index_at(cpal, 12 + palette * 2);
        let place = offset_at(cpal, 8) + (first + usize::from(number)) * 4;
        let [blue, green, red, alpha] = u32_at(cpal, place).to_be_bytes();
        Some([red, green, blue, alpha])
    }

    /// Returns all colours of a palette, of the first one if there is none
    /// with that number.
    pub fn palette(&self, palette: usize) -> Vec<[u8; 4]> {
        let count = index_at(self.cpal(), 2) as u16;
        (0..count)
            .filter_map(|number| self.palette_color(palette, number))
            .collect()
    }

    /// Returns the number of the first palette made for a dark or a light
    /// background, if the font tells.
    pub fn palette_for(&self, is_dark: bool) -> Option<usize> {
        let cpal = self.cpal();
        let count = index_at(cpal, 4);
        if u16_at(cpal, 0) == 0 {
            return None;
        }
        let types = offset_at(cpal, 12 + count * 2);
        let flag = if is_dark { 2 } else { 1 };
        (types != 0).then_some(())?;
        (0..count).find(|at| u32_at(cpal, types + at * 4) & flag != 0)
    }

    /// Returns the layers of a glyph from bottom to top, none if it has none.
    /// Their colours are those of `palette`, or of the first one of the font.
    pub fn layers(&self, glyph: u16, palette: Option<&[[u8; 4]]>) -> Vec<Layer> {
        let colr = self.colr();
        let bases = from(colr, offset_at(colr, 4));
        let (mut low, mut high) = (0, index_at(colr, 2));
        while low < high {
            let middle = usize::midpoint(low, high);
            if u16_at(bases, middle * 6) < glyph {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        if low >= index_at(colr, 2) || u16_at(bases, low * 6) != glyph {
            return Vec::new();
        }
        let first = index_at(bases, low * 6 + 2);
        let count = index_at(bases, low * 6 + 4);
        let layers = from(colr, offset_at(colr, 8));
        (first..first + count)
            .map(|at| {
                let number = u16_at(layers, at * 4 + 2);
                let given = palette.and_then(|palette| palette.get(usize::from(number)));
                Layer {
                    glyph: u16_at(layers, at * 4),
                    color: given.copied().or_else(|| self.palette_color(0, number)),
                }
            })
            .collect()
    }

    /// Reports whether glyphs can have colours of their own.
    pub fn has_colors(&self) -> bool {
        !self.colr().is_empty() || !self.cbdt().is_empty() || !self.sbix().is_empty()
    }

    /// Returns the picture of a glyph for a size in pixels.
    pub fn picture(&self, glyph: u16, size: f32) -> Option<Picture<'_>> {
        self.strike_picture(glyph, size)
            .or_else(|| self.sbix_picture(glyph, size))
    }

    /// Returns the picture of a glyph from the table `sbix`.
    fn sbix_picture(&self, glyph: u16, size: f32) -> Option<Picture<'_>> {
        let sbix = self.sbix();
        let strikes = (0..offset_at(sbix, 4).min(64)).filter_map(|at| linked_far(sbix, 8 + at * 4));
        let strike = best(strikes, size, |strike| f32::from(u16_at(strike, 0)))?;
        let at = 4 + usize::from(glyph) * 4;
        let data = strike.get(offset_at(strike, at)..offset_at(strike, at + 4))?;
        let kind = data.get(4..8)?;
        if !matches!(kind, b"png " | b"jpg ") {
            return None;
        }
        Some(Picture {
            data: from(data, 8),
            size: f32::from(u16_at(strike, 0)),
            left: f32::from(i16_at(data, 0)),
            top: f32::from(i16_at(data, 2)),
            is_from_bottom: true,
        })
    }

    /// Returns the picture of a glyph from the table `CBDT`.
    fn strike_picture(&self, glyph: u16, size: f32) -> Option<Picture<'_>> {
        let cblc = self.cblc();
        let strikes = (0..offset_at(cblc, 4).min(64)).map(|at| from(cblc, 8 + at * 48));
        let strikes = strikes.filter(|strike| {
            (u16_at(strike, 40)..=u16_at(strike, 42)).contains(&glyph) && u8_at(strike, 46) == 32
        });
        let ppem = |strike: &[u8]| f32::from(u8_at(strike, 45));
        let strike = best(strikes, size, ppem)?;
        let list = from(cblc, offset_at(strike, 0));
        let number = (0..offset_at(strike, 8))
            .find(|at| (u16_at(list, at * 8)..=u16_at(list, at * 8 + 2)).contains(&glyph))?;
        let first = u16_at(list, number * 8);
        let table = from(list, offset_at(list, number * 8 + 4));
        let place = usize::from(glyph - first);
        let start = offset_at(table, 4);
        let numbers = |start: usize, step: usize| {
            let count = offset_at(table, start);
            (0..count).find(move |at| u16_at(table, start + 4 + at * step) == glyph)
        };
        let offset = match u16_at(table, 0) {
            1 => offset_at(table, 8 + place * 4),
            2 => place * offset_at(table, 8),
            3 => index_at(table, 8 + place * 2),
            4 => index_at(table, 14 + numbers(8, 4)? * 4),
            5 => numbers(20, 2)? * offset_at(table, 8),
            _ => return None,
        };
        let entry = from(self.cbdt(), start + offset);
        let (sides, head) = match u16_at(table, 2) {
            17 => (entry, 5),
            18 => (entry, 8),
            19 => (from(table, 12), 0),
            _ => return None,
        };
        let length = offset_at(entry, head);
        Some(Picture {
            data: entry.get(head + 4..head + 4 + length)?,
            size: ppem(strike),
            left: f32::from(u8_at(sides, 2) as i8),
            top: f32::from(u8_at(sides, 3) as i8),
            is_from_bottom: false,
        })
    }
}

/// Returns the smallest strike that is not smaller than a size, or the
/// largest one.
fn best<'a>(
    strikes: impl Iterator<Item = &'a [u8]>,
    size: f32,
    size_of: impl Fn(&[u8]) -> f32,
) -> Option<&'a [u8]> {
    strikes.min_by(|one, other| {
        let rank = |strike: &[u8]| {
            let own = size_of(strike);
            if own >= size { (0, own) } else { (1, -own) }
        };
        let (one, other) = (rank(one), rank(other));
        one.0.cmp(&other.0).then(one.1.total_cmp(&other.1))
    })
}
