//! Looks up the usual textures, plain ones whose texels are bytes, for four
//! pixels at once.

use crate::format::Kind;
use crate::image::Texels;
use crate::names::*;
use crate::sample::{Unit, floor, settle, wrap};
use crate::shader::{Level, Lookup, Numbers, Shape, Word};

/// A number for each pixel of a square.
type Four = [f32; 4];

/// Takes texels apart into fractions of 255 for each part.
#[inline(always)]
fn apart(texels: [u32; 4]) -> [Four; 4] {
    let mut parts = [[0.0; 4]; 4];
    for (part, own) in parts.iter_mut().enumerate() {
        for lane in 0..4 {
            own[lane] = (texels[lane] >> (part * 8) & 255) as i32 as f32;
        }
    }
    parts
}

/// Mixes numbers.
#[inline(always)]
fn mix(one: &Four, two: &Four, share: &Four) -> Four {
    let mut made = [0.0; 4];
    for lane in 0..4 {
        made[lane] = one[lane] + (two[lane] - one[lane]) * share[lane];
    }
    made
}

/// Returns places in texels for fractions of a texture.
#[inline(always)]
fn spread(places: &Four, mode: u32, size: i32) -> Four {
    let mut made = [0.0; 4];
    let size = size as f32;
    match mode {
        REPEAT => (0..4).for_each(|lane| made[lane] = settle(places[lane], REPEAT) * size),
        _ => (0..4).for_each(|lane| made[lane] = settle(places[lane], mode) * size),
    }
    made
}

impl Unit {
    /// Reads a level for four pixels, with fractions of 255.
    #[inline]
    fn gather(&self, level: usize, places: &[Four; 2], is_smooth: bool) -> [Four; 4] {
        let image = &*self.images[level * self.sides];
        let Texels::Bytes(grid) = &image.texels else {
            return [[0.0; 4]; 4];
        };
        let texels = &grid.first[..];
        let size = [image.width as i32, image.height as i32];
        let [across, down, _] = self.params.wrap;
        let mut x = spread(&places[0], across, size[0]);
        let mut y = spread(&places[1], down, size[1]);
        let texel = |x: i32, y: i32| {
            let at = x as usize + y as usize * size[0] as usize;
            texels.get(at).map_or(0, |texel| u32::from_le_bytes(*texel))
        };
        if !is_smooth {
            let mut own = [0; 4];
            for lane in 0..4 {
                let x = wrap(floor(x[lane]) as i32, size[0], across);
                own[lane] = texel(x, wrap(floor(y[lane]) as i32, size[1], down));
            }
            return apart(own);
        }
        let (mut left, mut top) = ([0; 4], [0; 4]);
        for lane in 0..4 {
            let (low, high) = (floor(x[lane] - 0.5), floor(y[lane] - 0.5));
            (left[lane], top[lane]) = (low as i32, high as i32);
            (x[lane], y[lane]) = (x[lane] - 0.5 - low, y[lane] - 0.5 - high);
        }
        let mut corners = [[0; 4]; 4];
        for lane in 0..4 {
            let (left, top) = (left[lane], top[lane]);
            let is_inside = left >= 0 && top >= 0 && left + 1 < size[0] && top + 1 < size[1];
            let (left, right, top, bottom) = if is_inside {
                (left, left + 1, top, top + 1)
            } else {
                (
                    wrap(left, size[0], across),
                    wrap(left + 1, size[0], across),
                    wrap(top, size[1], down),
                    wrap(top + 1, size[1], down),
                )
            };
            corners[0][lane] = texel(left, top);
            corners[1][lane] = texel(right, top);
            corners[2][lane] = texel(left, bottom);
            corners[3][lane] = texel(right, bottom);
        }
        let own = [
            apart(corners[0]),
            apart(corners[1]),
            apart(corners[2]),
            apart(corners[3]),
        ];
        let mut made = [[0.0; 4]; 4];
        for (part, made) in made.iter_mut().enumerate() {
            let upper = mix(&own[0][part], &own[1][part], &x);
            let lower = mix(&own[2][part], &own[3][part], &x);
            *made = mix(&upper, &lower, &y);
        }
        made
    }

    /// Reads one or two levels for four pixels.
    #[inline]
    fn blend(&self, lod: f32, places: &[Four; 2]) -> [Four; 4] {
        let min = self.params.min;
        if lod <= 0.0 {
            return self.gather(0, places, self.params.mag == LINEAR);
        }
        let last = self.images.len() / self.sides - 1;
        let is_smooth = matches!(min, LINEAR | LINEAR_MIPMAP_NEAREST | LINEAR_MIPMAP_LINEAR);
        match min {
            NEAREST | LINEAR => self.gather(0, places, is_smooth),
            NEAREST_MIPMAP_NEAREST | LINEAR_MIPMAP_NEAREST => {
                let level = ((lod + 0.5).ceil() - 1.0).max(0.0) as usize;
                self.gather(level.min(last), places, is_smooth)
            }
            _ => {
                let level = (lod as usize).min(last);
                let mut made = self.gather(level, places, is_smooth);
                let share = lod - floor(lod);
                if level < last && share > 0.0 {
                    let next = self.gather(level + 1, places, is_smooth);
                    for (made, next) in made.iter_mut().zip(&next) {
                        *made = mix(made, next, &[share; 4]);
                    }
                }
                made
            }
        }
    }

    /// Looks up fractions for a square of lanes, if it is a usual one. Reports
    /// whether it was.
    #[inline]
    pub fn quick(&self, how: &Lookup, start: usize, out: &mut [Word; 4]) -> bool {
        let image = &*self.images[0];
        let has_levels = self.params.uses_levels();
        if how.kind != (Shape::Plane, Numbers::Float)
            || how.offset != [0; 3]
            || image.format.kind != Kind::Unorm
            || has_levels && self.params.anisotropy > 1.0
            || !matches!(image.texels, Texels::Bytes(_))
        {
            return false;
        }
        let four = |word: &Word| {
            let mut own = [0.0; 4];
            for (own, bits) in own.iter_mut().zip(&word[start..start + 4]) {
                *own = f32::from_bits(*bits);
            }
            own
        };
        let places = [four(&how.place[0]), four(&how.place[1])];
        let lod = match &how.level {
            _ if self.params.min == self.params.mag => 0.0,
            Level::Bias(None) => {
                let [x, y] = &places;
                let changes = [1, 2].map(|lane| [x[lane] - x[0], y[lane] - y[0], 0.0]);
                self.fit(Shape::Plane, changes).0
            }
            Level::Given(level) => {
                let own = four(level);
                if own != [own[0]; 4] {
                    return false;
                }
                own[0]
            }
            _ => return false,
        };
        let lod = lod.min(self.params.max_lod).max(self.params.min_lod);
        let made = self.blend(lod, &places);
        for (out, made) in out.iter_mut().zip(&made) {
            for (out, made) in out[start..start + 4].iter_mut().zip(made) {
                *out = (made * (1.0 / 255.0)).to_bits();
            }
        }
        true
    }
}
