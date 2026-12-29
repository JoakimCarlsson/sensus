//! Puts colors onto pictures: mixes them with what is there and rounds them to
//! the format of the picture.

use crate::format::{Format, Kind, srgb_table, to_srgb};
use crate::image::{MOST_SAMPLES, clamp_whole};
use crate::limit;
use crate::names::*;
use crate::shader::{LANES, Word};

/// How new colors are mixed with old ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Blending {
    /// The factors of new and old colors.
    pub color: [u32; 2],
    /// The factors of new and old alpha.
    pub alpha: [u32; 2],
    /// What is done with both, for colors and for alpha.
    pub equations: [u32; 2],
}

impl Default for Blending {
    fn default() -> Blending {
        Blending {
            color: [ONE, ZERO],
            alpha: [ONE, ZERO],
            equations: [FUNC_ADD; 2],
        }
    }
}

/// How colors are put onto a picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mixer {
    /// The parts that change, as bits.
    pub mask: u8,
    /// How they are mixed, if they are.
    pub blending: Option<Blending>,
    /// The color factors can name.
    pub constant: [f32; 4],
    /// Whether rounding differs from pixel to pixel.
    pub dithers: bool,
}

impl Mixer {
    /// Returns a factor for a part of a color.
    #[inline(always)]
    fn factor(&self, name: u32, new: &[f32; 4], old: &[f32; 4], part: usize) -> f32 {
        match name {
            ZERO => 0.0,
            ONE => 1.0,
            SRC_COLOR => new[part],
            ONE_MINUS_SRC_COLOR => 1.0 - new[part],
            DST_COLOR => old[part],
            ONE_MINUS_DST_COLOR => 1.0 - old[part],
            SRC_ALPHA => new[3],
            ONE_MINUS_SRC_ALPHA => 1.0 - new[3],
            DST_ALPHA => old[3],
            ONE_MINUS_DST_ALPHA => 1.0 - old[3],
            CONSTANT_COLOR => self.constant[part],
            ONE_MINUS_CONSTANT_COLOR => 1.0 - self.constant[part],
            CONSTANT_ALPHA => self.constant[3],
            ONE_MINUS_CONSTANT_ALPHA => 1.0 - self.constant[3],
            _ if part == 3 => 1.0,
            _ => new[3].min(1.0 - old[3]),
        }
    }

    /// Mixes a new color with an old one.
    #[inline(always)]
    fn mix(&self, blending: &Blending, new: [f32; 4], old: [f32; 4]) -> [f32; 4] {
        let is_over = blending.color[1] == ONE_MINUS_SRC_ALPHA
            && blending.alpha == [ONE, ONE_MINUS_SRC_ALPHA]
            && blending.equations == [FUNC_ADD; 2];
        if is_over && (blending.color[0] == ONE || blending.color[0] == SRC_ALPHA) {
            let alpha = new[3];
            let own = if blending.color[0] == ONE { 1.0 } else { alpha };
            let rest = 1.0 - alpha;
            return [
                new[0] * own + old[0] * rest,
                new[1] * own + old[1] * rest,
                new[2] * own + old[2] * rest,
                alpha + old[3] * rest,
            ];
        }
        std::array::from_fn(|part| {
            let at = usize::from(part == 3);
            let factors = [blending.color, blending.alpha][at];
            let own = new[part] * self.factor(factors[0], &new, &old, part);
            let other = old[part] * self.factor(factors[1], &new, &old, part);
            match blending.equations[at] {
                FUNC_SUBTRACT => own - other,
                FUNC_REVERSE_SUBTRACT => other - own,
                MIN => new[part].min(old[part]),
                MAX => new[part].max(old[part]),
                _ => own + other,
            }
        })
    }
}

/// Rows of texels kept as `T`.
pub struct Rows<'a, T> {
    /// The first samples.
    pub first: &'a mut [T],
    /// The others, or nothing.
    pub rest: &'a mut [[T; MOST_SAMPLES - 1]],
    /// Whether they differ from the first.
    pub is_mixed: &'a mut [bool],
}

impl<T: Copy> Rows<'_, T> {
    /// Changes the samples of a texel that are covered. `change` turns an old
    /// texel into a new one.
    #[inline(always)]
    fn put(&mut self, at: usize, cover: u8, change: impl Fn(T) -> T) {
        let Some(first) = self.first.get_mut(at) else {
            return;
        };
        if self.rest.is_empty() {
            *first = change(*first);
            return;
        }
        let (rest, is_mixed) = (&mut self.rest[at], &mut self.is_mixed[at]);
        if cover == 15 && !*is_mixed {
            *first = change(*first);
            return;
        }
        if !*is_mixed {
            *rest = [*first; MOST_SAMPLES - 1];
            *is_mixed = true;
        }
        if cover & 1 != 0 {
            *first = change(*first);
        }
        for (sample, own) in rest.iter_mut().enumerate() {
            if cover >> (sample + 1) & 1 != 0 {
                *own = change(*own);
            }
        }
    }
}

/// The texels of rows.
pub enum Cells<'a> {
    /// Parts of eight bits.
    Bytes(Rows<'a, [u8; 4]>),
    /// Parts of up to 32 bits.
    Words(Rows<'a, [u32; 4]>),
}

/// Some rows of a picture that is drawn on.
pub struct Strip<'a> {
    /// The format.
    pub format: &'static Format,
    /// Pixels in a row.
    pub width: usize,
    /// The texels.
    pub cells: Cells<'a>,
}

/// Colors of all lanes that are ready to be put onto a picture.
pub enum Ready {
    /// As the picture keeps them.
    Bytes([[u8; 4]; LANES]),
    /// The same with longer numbers.
    Words([[u32; 4]; LANES]),
    /// Fractions that have to be mixed or rounded yet.
    Floats([[f32; 4]; LANES]),
}

/// Encodes a fraction as sRGB in eight bits.
fn to_srgb_byte(value: f32) -> u8 {
    static STEPS: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    const COUNT: usize = 4096;
    let encode = |value: f32| (to_srgb(value) * 255.0 + 0.5) as u8;
    let steps = STEPS.get_or_init(|| {
        let step = |at: usize| encode(at as f32 / COUNT as f32);
        (0..=COUNT).map(step).collect()
    });
    let place = value.clamp(0.0, 1.0) * COUNT as f32;
    let at = place as usize;
    let (low, high) = (steps[at.min(COUNT)], steps[(at + 1).min(COUNT)]);
    if low == high { low } else { encode(value) }
}

/// Returns how much is added to a pixel before it is rounded, from -0.5 to 0.5
/// of a step.
fn unevenness(x: i32, y: i32) -> f32 {
    const ORDER: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
    let order = ORDER[(y & 3) as usize][(x & 3) as usize];
    (f32::from(order) + 0.5) / 16.0 - 0.5
}

/// Rounds a color to what a picture of bytes keeps.
#[inline(always)]
fn encode(format: &Format, color: [f32; 4], unevenness: f32) -> [u8; 4] {
    let byte = |part: f32| (part.clamp(0.0, 1.0) * 255.0).round_ties_even() as u8;
    if format.kind == Kind::Srgb {
        let [red, green, blue, alpha] = color;
        return [
            to_srgb_byte(red),
            to_srgb_byte(green),
            to_srgb_byte(blue),
            byte(alpha),
        ];
    }
    if format.is_even() {
        return color.map(byte);
    }
    std::array::from_fn(|part| {
        let most = ((1u32 << format.bits[part].max(1)) - 1) as f32;
        let value = color[part].clamp(0.0, 1.0) * most + unevenness;
        byte(value.round() / most)
    })
}

/// Turns the bytes of a texel into fractions.
#[inline(always)]
fn decode(format: &Format, texel: [u8; 4]) -> [f32; 4] {
    if format.kind == Kind::Srgb {
        let table = srgb_table();
        return [
            table[usize::from(texel[0])],
            table[usize::from(texel[1])],
            table[usize::from(texel[2])],
            f32::from(texel[3]) / 255.0,
        ];
    }
    texel.map(|part| f32::from(part) * (1.0 / 255.0))
}

impl Strip<'_> {
    /// Returns the mask of the parts of a texel that change.
    fn mask(&self, mask: u8) -> [bool; 4] {
        std::array::from_fn(|part| mask >> part & 1 != 0 && self.format.has(part))
    }

    /// Makes the colors of a run of a shader ready.
    pub fn prepare(&self, color: &[Word; 4], mixer: &Mixer) -> Ready {
        let dithers = mixer.dithers && !self.format.is_even();
        let is_bytes = matches!(self.cells, Cells::Bytes(_));
        if self.format.is_whole() {
            return Ready::Words(std::array::from_fn(|lane| {
                self.format.round(color.map(|word| word[lane]))
            }));
        }
        let float = |word: &Word, lane: usize| f32::from_bits(word[lane]);
        if mixer.blending.is_none() && !(dithers && is_bytes) {
            if !is_bytes {
                return Ready::Words(std::array::from_fn(|lane| {
                    self.format.round(color.map(|word| word[lane]))
                }));
            }
            if self.format.kind == Kind::Unorm && self.format.is_even() {
                let mut made = [[0u8; 4]; LANES];
                for (part, word) in color.iter().enumerate() {
                    for (lane, made) in made.iter_mut().enumerate() {
                        let value = limit(float(word, lane), 0.0, 1.0);
                        made[part] = (value * 255.0 + 0.5) as i32 as u8;
                    }
                }
                return Ready::Bytes(made);
            }
            return Ready::Bytes(std::array::from_fn(|lane| {
                let color = [0, 1, 2, 3].map(|part| float(&color[part], lane));
                encode(self.format, color, 0.0)
            }));
        }
        let is_bounded = matches!(self.format.kind, Kind::Unorm | Kind::Srgb);
        Ready::Floats(std::array::from_fn(|lane| {
            [0, 1, 2, 3].map(|part| {
                let value = float(&color[part], lane);
                if is_bounded {
                    limit(value, 0.0, 1.0)
                } else {
                    value
                }
            })
        }))
    }

    /// Puts the color of a lane onto the covered samples of a pixel. The row
    /// is counted from the first of the strip.
    #[inline]
    pub fn put(&mut self, x: i32, y: i32, cover: u8, ready: &Ready, lane: usize, mixer: &Mixer) {
        if x as usize >= self.width {
            return;
        }
        let at = y as usize * self.width + x as usize;
        let mask = self.mask(mixer.mask);
        let format = self.format;
        match ready {
            Ready::Bytes(colors) => {
                let color = colors[lane];
                if let Cells::Bytes(rows) = &mut self.cells {
                    if mask == [true; 4] {
                        rows.put(at, cover, |_| color);
                    } else {
                        rows.put(at, cover, |old| choose(mask, color, old));
                    }
                }
            }
            Ready::Words(colors) => {
                let color = colors[lane];
                if let Cells::Words(rows) = &mut self.cells {
                    rows.put(at, cover, |old| choose(mask, color, old));
                }
            }
            Ready::Floats(colors) => {
                let color = colors[lane];
                let uneven = if mixer.dithers { unevenness(x, y) } else { 0.0 };
                match &mut self.cells {
                    Cells::Bytes(rows) => rows.put(at, cover, |old| {
                        let made = match &mixer.blending {
                            Some(blending) => mixer.mix(blending, color, decode(format, old)),
                            None => color,
                        };
                        choose(mask, encode(format, made, uneven), old)
                    }),
                    Cells::Words(rows) => rows.put(at, cover, |old| {
                        let before = old.map(f32::from_bits);
                        let made = match &mixer.blending {
                            Some(blending) => mixer.mix(blending, color, before),
                            None => color,
                        };
                        choose(mask, format.round(made.map(f32::to_bits)), old)
                    }),
                }
            }
        }
    }

    /// Fills pixels of a row with a color: fractions as bits of `f32` or whole
    /// numbers.
    pub fn fill(&mut self, y: i32, across: std::ops::Range<i32>, color: [u32; 4], mask: u8) {
        let start = y as usize * self.width;
        let clip = |x: i32| start + (x.max(0) as usize).min(self.width);
        let range = clip(across.start)..clip(across.end);
        let parts = self.mask(mask);
        let is_all = (0..4).all(|part| parts[part] || !self.format.has(part));
        let bytes = encode(self.format, color.map(f32::from_bits), 0.0);
        let words = self.format.round(clamp_whole(self.format, color));
        match &mut self.cells {
            Cells::Bytes(rows) => {
                let bytes = std::array::from_fn(|part| match part {
                    _ if self.format.has(part) => bytes[part],
                    3 => 255,
                    _ => 0,
                });
                fill_rows(rows, range, bytes, is_all, parts);
            }
            Cells::Words(rows) => fill_rows(rows, range, words, is_all, parts),
        }
    }
}

/// Takes the parts of a new texel that change and the others of an old one.
#[inline(always)]
fn choose<T: Copy>(mask: [bool; 4], new: [T; 4], old: [T; 4]) -> [T; 4] {
    std::array::from_fn(|part| if mask[part] { new[part] } else { old[part] })
}

/// Fills texels of rows, all of their parts or some.
fn fill_rows<T: Copy>(
    rows: &mut Rows<[T; 4]>,
    range: std::ops::Range<usize>,
    texel: [T; 4],
    is_all: bool,
    mask: [bool; 4],
) {
    if is_all {
        if let Some(first) = rows.first.get_mut(range.clone()) {
            first.fill(texel);
        }
        if let Some(is_mixed) = rows.is_mixed.get_mut(range) {
            is_mixed.fill(false);
        }
        return;
    }
    for at in range {
        rows.put(at, 15, |old| choose(mask, texel, old));
    }
}
