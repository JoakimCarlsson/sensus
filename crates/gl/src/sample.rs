//! Looks up textures for shaders.

use crate::format::{Kind, ONE, srgb_table};
use crate::image::{Image, Texels};
use crate::names::*;
use crate::shader::{LANES, Level, Lookup, Numbers, Shape, Textures, Word};
use std::sync::Arc;

/// How a texture is looked up.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Params {
    /// The filter for textures that get smaller.
    pub min: u32,
    /// The filter for textures that get larger.
    pub mag: u32,
    /// What lies outside, for each direction.
    pub wrap: [u32; 3],
    /// The lowest level.
    pub min_lod: f32,
    /// The highest level.
    pub max_lod: f32,
    /// Whether depths are compared.
    pub compare_mode: u32,
    /// How they are.
    pub compare: u32,
    /// How much longer than wide the seen part of a texture may be.
    pub anisotropy: f32,
}

impl Default for Params {
    fn default() -> Params {
        Params {
            min: NEAREST_MIPMAP_LINEAR,
            mag: LINEAR,
            wrap: [REPEAT; 3],
            min_lod: -1000.0,
            max_lod: 1000.0,
            compare_mode: NONE,
            compare: LEQUAL,
            anisotropy: 1.0,
        }
    }
}

impl Params {
    /// Reports whether smaller levels are used.
    pub fn uses_levels(&self) -> bool {
        self.min != NEAREST && self.min != LINEAR
    }

    /// Reports whether neighbours are mixed.
    pub fn is_smooth(&self) -> bool {
        self.mag == LINEAR || !matches!(self.min, NEAREST | NEAREST_MIPMAP_NEAREST)
    }
}

/// A texture as it was when shapes were drawn with it.
#[derive(Clone, Debug)]
pub struct Unit {
    /// The levels in use, the largest first, with six sides for cubes.
    pub images: Vec<Arc<Image>>,
    /// How many sides there are.
    pub sides: usize,
    /// How it is looked up.
    pub params: Params,
    /// Whether depths are given as gray, as in WebGL 1.
    pub is_gray: bool,
    /// Whether smaller levels have less depth.
    pub is_solid: bool,
}

/// The textures shapes are drawn with, by unit. Those that cannot be looked up
/// are black.
#[derive(Clone, Debug, Default)]
pub struct Units(pub Vec<Option<Unit>>);

/// A place in a level: the side of a cube or the layer, and fractions.
#[derive(Clone, Copy, Debug, Default)]
struct Spot {
    /// The side of a cube, or 0.
    side: usize,
    /// The place in the level, in fractions of it. The layer is a number.
    place: [f32; 3],
}

/// Returns the number of the texel at a place that may lie outside.
#[inline(always)]
pub fn wrap(at: i32, size: i32, mode: u32) -> i32 {
    match mode {
        CLAMP_TO_EDGE => at.clamp(0, size - 1),
        REPEAT => {
            if size & (size - 1) == 0 {
                at & (size - 1)
            } else {
                at.rem_euclid(size)
            }
        }
        MIRRORED_REPEAT => {
            let turn = at.rem_euclid(size * 2);
            if turn < size {
                turn
            } else {
                size * 2 - 1 - turn
            }
        }
        _ => (if at < 0 { -1 - at } else { at }).clamp(0, size - 1),
    }
}

/// Brings a fraction near the texture without changing what is seen, so that
/// large numbers do not matter.
#[inline(always)]
pub fn settle(value: f32, mode: u32) -> f32 {
    match mode {
        REPEAT => value - floor(value),
        MIRRORED_REPEAT => value - floor(value * 0.5) * 2.0,
        _ => value.clamp(-2.0, 2.0),
    }
}

/// Rounds down, without the call `f32::floor` needs on some processors.
#[inline(always)]
pub fn floor(value: f32) -> f32 {
    const WHOLE: f32 = 8_388_608.0;
    if value.abs() < WHOLE {
        let near = value as i32 as f32;
        near - f32::from(u8::from(near > value))
    } else {
        value
    }
}

/// Returns the side of a cube a direction points to and the place on it.
fn side_of([x, y, z]: [f32; 3]) -> Spot {
    let (wide, high, deep) = (x.abs(), y.abs(), z.abs());
    let (side, s, t, most) = if wide >= high && wide >= deep {
        if x >= 0.0 {
            (0, -z, -y, wide)
        } else {
            (1, z, -y, wide)
        }
    } else if high >= deep {
        if y >= 0.0 {
            (2, x, z, high)
        } else {
            (3, x, -z, high)
        }
    } else if z >= 0.0 {
        (4, x, -y, deep)
    } else {
        (5, -x, -y, deep)
    };
    let most = if most > 0.0 { most } else { 1.0 };
    Spot {
        side,
        place: [(s / most + 1.0) * 0.5, (t / most + 1.0) * 0.5, 0.0],
    }
}

/// Returns where a direction meets the plane of a side of a cube.
fn on_side([x, y, z]: [f32; 3], side: usize) -> [f32; 2] {
    let (s, t, most) = match side {
        0 => (-z, -y, x),
        1 => (z, -y, -x),
        2 => (x, z, y),
        3 => (x, -z, -y),
        4 => (x, -y, z),
        _ => (-x, -y, -z),
    };
    [(s / most + 1.0) * 0.5, (t / most + 1.0) * 0.5]
}

/// Returns how much a place changes to the right and down, given the places
/// here and there. For cubes that is measured on the side here.
#[inline(always)]
fn changes(shape: Shape, [here, right, below]: [[f32; 3]; 3]) -> [[f32; 3]; 2] {
    if shape != Shape::Cube {
        let less = |other: [f32; 3]| std::array::from_fn(|axis| other[axis] - here[axis]);
        return [less(right), less(below)];
    }
    let side = side_of(here);
    let less = |other: [f32; 3]| {
        let [s, t] = on_side(other, side.side);
        [s - side.place[0], t - side.place[1], 0.0]
    };
    [less(right), less(below)]
}

/// Returns the direction of a place on a side of a cube.
fn direction(side: usize, s: f32, t: f32) -> [f32; 3] {
    match side {
        0 => [1.0, -t, -s],
        1 => [-1.0, -t, s],
        2 => [s, 1.0, t],
        3 => [s, -1.0, -t],
        4 => [s, -t, 1.0],
        _ => [-s, -t, -1.0],
    }
}

/// Reads a texel as fractions.
#[inline(always)]
fn fetch(image: &Image, at: usize, is_gray: bool) -> [f32; 4] {
    match &image.texels {
        Texels::Bytes(grid) => {
            let Some(texel) = grid.first.get(at) else {
                return [0.0; 4];
            };
            match image.format.kind {
                Kind::Srgb => {
                    let table = srgb_table();
                    [
                        table[usize::from(texel[0])],
                        table[usize::from(texel[1])],
                        table[usize::from(texel[2])],
                        f32::from(texel[3]) / 255.0,
                    ]
                }
                Kind::Snorm => texel.map(|part| (f32::from(part as i8) / 127.0).max(-1.0)),
                _ => texel.map(|part| f32::from(part) * (1.0 / 255.0)),
            }
        }
        Texels::Words(grid) => grid
            .first
            .get(at)
            .map_or([0.0; 4], |texel| texel.map(f32::from_bits)),
        Texels::Depth(depths, stencils) => {
            let depth = depths.get(at * image.samples).copied().unwrap_or(0.0);
            let _ = stencils;
            if is_gray {
                [depth, depth, depth, 1.0]
            } else {
                [depth, 0.0, 0.0, 1.0]
            }
        }
    }
}

/// Reports whether a depth passes a comparison.
#[inline(always)]
pub fn compare(how: u32, own: f32, other: f32) -> bool {
    match how {
        NEVER => false,
        LESS => own < other,
        EQUAL => own == other,
        LEQUAL => own <= other,
        GREATER => own > other,
        NOTEQUAL => own != other,
        GEQUAL => own >= other,
        _ => true,
    }
}

/// Mixes two texels.
#[inline(always)]
fn mix(one: [f32; 4], two: [f32; 4], share: f32) -> [f32; 4] {
    std::array::from_fn(|part| one[part] + (two[part] - one[part]) * share)
}

impl Unit {
    /// Returns the image of a level.
    #[inline(always)]
    fn image(&self, level: usize, side: usize) -> &Image {
        &self.images[level * self.sides + side]
    }

    /// Returns the number of levels.
    fn levels(&self) -> usize {
        self.images.len() / self.sides
    }

    /// Returns the texel at a place of a side of a cube that may lie one beyond
    /// it, on another side.
    fn around(&self, level: usize, side: usize, x: i32, y: i32) -> [f32; 4] {
        let size = self.image(level, side).width as i32;
        let is_out = |at: i32| at < 0 || at >= size;
        let (mut side, mut x, mut y) = (side, x, y);
        if is_out(x) && is_out(y) {
            x = x.clamp(0, size - 1);
            y = y.clamp(0, size - 1);
        } else if is_out(x) || is_out(y) {
            let middle = |at: i32| (at as f32 + 0.5) / size as f32 * 2.0 - 1.0;
            let spot = side_of(direction(side, middle(x), middle(y)));
            side = spot.side;
            x = ((spot.place[0] * size as f32) as i32).clamp(0, size - 1);
            y = ((spot.place[1] * size as f32) as i32).clamp(0, size - 1);
        }
        let image = self.image(level, side);
        fetch(image, image.place(x as u32, y as u32, 0), self.is_gray)
    }

    /// Looks up a level with one filter.
    #[inline(always)]
    fn level(
        &self,
        shape: Shape,
        level: usize,
        spot: &Spot,
        offset: [i32; 3],
        is_smooth: bool,
        depth: Option<f32>,
    ) -> [f32; 4] {
        let image = self.image(level, spot.side);
        let size = [image.width as i32, image.height as i32, image.depth as i32];
        let wraps = self.params.wrap;
        let judge = |texel: [f32; 4]| match depth {
            Some(depth) => {
                let passes = compare(self.params.compare, depth, texel[0]);
                [f32::from(u8::from(passes)), 0.0, 0.0, 1.0]
            }
            None => texel,
        };
        let layer = if shape == Shape::Stack {
            let layer = (spot.place[2] + 0.5).floor() as i32;
            layer.clamp(0, size[2] - 1)
        } else {
            0
        };
        if !is_smooth {
            let at = |axis: usize| {
                let mode = if shape == Shape::Cube {
                    CLAMP_TO_EDGE
                } else {
                    wraps[axis]
                };
                let place = settle(spot.place[axis], mode) * size[axis] as f32;
                wrap(place.floor() as i32 + offset[axis], size[axis], mode)
            };
            let z = if shape == Shape::Solid { at(2) } else { layer };
            let at = image.place(at(0) as u32, at(1) as u32, z as u32);
            return judge(fetch(image, at, self.is_gray));
        }
        if shape == Shape::Cube {
            let place = [0, 1].map(|axis| spot.place[axis] * size[axis] as f32 - 0.5);
            let low = place.map(f32::floor);
            let share = [place[0] - low[0], place[1] - low[1]];
            let [x, y] = low.map(|low| low as i32);
            let texel = |x: i32, y: i32| judge(self.around(level, spot.side, x, y));
            let upper = mix(texel(x, y), texel(x + 1, y), share[0]);
            let lower = mix(texel(x, y + 1), texel(x + 1, y + 1), share[0]);
            return mix(upper, lower, share[1]);
        }
        let axis = |axis: usize| {
            let place = settle(spot.place[axis], wraps[axis]) * size[axis] as f32 - 0.5;
            let low = place.floor();
            let at = low as i32 + offset[axis];
            (
                wrap(at, size[axis], wraps[axis]) as u32,
                wrap(at + 1, size[axis], wraps[axis]) as u32,
                place - low,
            )
        };
        let (left, right, across) = axis(0);
        let (top, bottom, down) = axis(1);
        let plane = |z: u32| {
            let texel = |x: u32, y: u32| judge(fetch(image, image.place(x, y, z), self.is_gray));
            let upper = mix(texel(left, top), texel(right, top), across);
            let lower = mix(texel(left, bottom), texel(right, bottom), across);
            mix(upper, lower, down)
        };
        if shape == Shape::Solid {
            let (near, far, share) = axis(2);
            return mix(plane(near), plane(far), share);
        }
        plane(layer as u32)
    }

    /// Looks up a texture at a level that lies between two.
    #[inline(always)]
    fn at_level(
        &self,
        shape: Shape,
        lod: f32,
        spot: &Spot,
        offset: [i32; 3],
        depth: Option<f32>,
    ) -> [f32; 4] {
        let params = &self.params;
        if lod <= 0.0 {
            return self.level(shape, 0, spot, offset, params.mag == LINEAR, depth);
        }
        let last = self.levels() - 1;
        let is_smooth = matches!(
            params.min,
            LINEAR | LINEAR_MIPMAP_NEAREST | LINEAR_MIPMAP_LINEAR
        );
        match params.min {
            NEAREST | LINEAR => self.level(shape, 0, spot, offset, is_smooth, depth),
            NEAREST_MIPMAP_NEAREST | LINEAR_MIPMAP_NEAREST => {
                let level = ((lod + 0.5).ceil() - 1.0).max(0.0) as usize;
                self.level(shape, level.min(last), spot, offset, is_smooth, depth)
            }
            _ => {
                let lower = lod.floor();
                let level = (lower as usize).min(last);
                let one = self.level(shape, level, spot, offset, is_smooth, depth);
                let share = lod - lower;
                if level == last || share == 0.0 {
                    return one;
                }
                let two = self.level(shape, level + 1, spot, offset, is_smooth, depth);
                mix(one, two, share)
            }
        }
    }

    /// Returns the level that fits how much a place changes to the right and
    /// down, before anything is added to it, and how the seen part of the
    /// texture is stretched: how many looks it takes and the way between them.
    pub fn fit(&self, shape: Shape, changes: [[f32; 3]; 2]) -> (f32, usize, [f32; 3]) {
        let base = self.image(0, 0);
        let depth = if shape == Shape::Solid {
            base.depth as f32
        } else {
            0.0
        };
        let size = [base.width as f32, base.height as f32, depth];
        let square = changes.map(|change| {
            let part = |axis: usize| {
                let own = change[axis] * size[axis];
                own * own
            };
            part(0) + part(1) + part(2)
        });
        let most = square[0].max(square[1]);
        let level = |square: f32| square.max(1e-30).log2() * 0.5;
        if self.params.anisotropy <= 1.0 || !self.params.uses_levels() || shape != Shape::Plane {
            return (level(most), 1, [0.0; 3]);
        }
        let least = square[0].min(square[1]).max(most / 65536.0).max(1e-30);
        let count = (most / least).sqrt().ceil().min(self.params.anisotropy);
        if count <= 1.0 || most.is_nan() {
            return (level(most), 1, [0.0; 3]);
        }
        let way = changes[usize::from(square[1] > square[0])];
        (
            level(most) - count.log2(),
            count as usize,
            way.map(|change| change / count),
        )
    }

    /// Looks up fractions for a square of lanes.
    fn square(&self, how: &Lookup, start: usize, mask: u32, out: &mut [Word; 4]) {
        let (shape, _) = how.kind;
        let float = |word: &Word, lane: usize| f32::from_bits(word[lane]);
        let place =
            |lane: usize| -> [f32; 3] { std::array::from_fn(|axis| float(&how.place[axis], lane)) };

        let (low, high) = (self.params.min_lod, self.params.max_lod);
        let common = match &how.level {
            Level::Bias(_) => {
                let own = [place(start), place(start + 1), place(start + 2)];
                Some(self.fit(shape, changes(shape, own)))
            }
            _ => None,
        };
        #[expect(clippy::needless_range_loop, reason = "lanes belong to many words")]
        for lane in start..start + 4 {
            if mask >> lane & 1 == 0 {
                continue;
            }
            let (lod, count, way) = match (&how.level, common) {
                (Level::Bias(bias), Some((lod, count, way))) => {
                    let bias = bias.map_or(0.0, |bias| float(bias, lane));
                    (lod + bias, count, way)
                }
                (Level::Changes(right, down), _) => {
                    let here = place(lane);
                    let add = |change: &[Word; 3]| {
                        std::array::from_fn(|axis| here[axis] + float(&change[axis], lane))
                    };
                    self.fit(shape, changes(shape, [here, add(right), add(down)]))
                }
                (Level::Given(level), _) => (float(level, lane), 1, [0.0; 3]),
                _ => (0.0, 1, [0.0; 3]),
            };
            let lod = lod.min(high).max(low);
            let depth = how.depth.map(|depth| {
                let depth = float(depth, lane);
                let is_float = self.image(0, 0).format.depth == 32;
                if is_float {
                    depth
                } else {
                    depth.clamp(0.0, 1.0)
                }
            });
            let mut spot = if shape == Shape::Cube {
                side_of(place(lane))
            } else {
                Spot {
                    side: 0,
                    place: place(lane),
                }
            };
            let texel = if count == 1 {
                self.at_level(shape, lod, &spot, how.offset, depth)
            } else {
                let middle = (count as f32 - 1.0) * 0.5;
                let start = spot.place;
                let mut sum = [0.0; 4];
                for step in 0..count {
                    let far = step as f32 - middle;
                    spot.place = std::array::from_fn(|axis| start[axis] + way[axis] * far);
                    let texel = self.at_level(shape, lod, &spot, how.offset, depth);
                    sum.iter_mut()
                        .zip(texel)
                        .for_each(|(sum, part)| *sum += part);
                }
                sum.map(|sum| sum / count as f32)
            };
            for part in 0..4 {
                out[part][lane] = texel[part].to_bits();
            }
        }
    }

    /// Looks up whole numbers, which are never mixed.
    fn whole(&self, how: &Lookup, lane: usize) -> [u32; 4] {
        let (shape, _) = how.kind;
        let place = std::array::from_fn(|axis| f32::from_bits(how.place[axis][lane]));
        let spot = if shape == Shape::Cube {
            side_of(place)
        } else {
            Spot { side: 0, place }
        };
        let start = lane & !3;
        let lod = match &how.level {
            Level::Given(level) => f32::from_bits(level[lane]),
            Level::Bias(bias) if self.params.uses_levels() => {
                let own =
                    |lane: usize| std::array::from_fn(|axis| f32::from_bits(how.place[axis][lane]));
                let change = changes(shape, [own(start), own(start + 1), own(start + 2)]);
                let bias = bias.map_or(0.0, |bias| f32::from_bits(bias[lane]));
                self.fit(shape, change).0 + bias
            }
            Level::Changes(right, down) => {
                let own = |change: &[Word; 3]| {
                    std::array::from_fn(|axis| place[axis] + f32::from_bits(change[axis][lane]))
                };
                self.fit(shape, changes(shape, [place, own(right), own(down)]))
                    .0
            }
            _ => 0.0,
        };
        let lod = lod.min(self.params.max_lod).max(self.params.min_lod);
        let level = if self.params.uses_levels() && lod > 0.0 {
            (((lod + 0.5).ceil() - 1.0).max(0.0) as usize).min(self.levels() - 1)
        } else {
            0
        };
        let image = self.image(level, spot.side);
        let size = [image.width as i32, image.height as i32, image.depth as i32];
        let at = |axis: usize| {
            let mode = match shape {
                Shape::Cube => CLAMP_TO_EDGE,
                _ => self.params.wrap[axis],
            };
            let place = settle(spot.place[axis], mode) * size[axis] as f32;
            wrap(place.floor() as i32 + how.offset[axis], size[axis], mode) as u32
        };
        let z = match shape {
            Shape::Solid => at(2),
            Shape::Stack => ((spot.place[2] + 0.5).floor() as i32).clamp(0, size[2] - 1) as u32,
            _ => 0,
        };
        image.load(image.place(at(0), at(1), z))
    }

    /// Reads a texel by its numbers. What lies outside is 0.
    fn exact(&self, how: &Lookup, level: i32, lane: usize) -> [u32; 4] {
        let level = usize::try_from(level).unwrap_or(usize::MAX);
        if level >= self.levels() {
            return [0; 4];
        }
        let image = self.image(level, 0);
        let size = image.size();
        let mut at = [0u32; 3];
        let axes = match how.kind.0 {
            Shape::Plane | Shape::Cube => 2,
            _ => 3,
        };
        for axis in 0..axes {
            let offset = if axis == 2 && how.kind.0 == Shape::Stack {
                0
            } else {
                how.offset[axis]
            };
            let own = (how.place[axis][lane] as i32).wrapping_add(offset);
            if own < 0 || own as u32 >= size[axis] {
                return [0; 4];
            }
            at[axis] = own as u32;
        }
        let place = image.place(at[0], at[1], at[2]);
        if image.format.is_whole() {
            return image.load(place);
        }
        fetch(image, place, self.is_gray).map(f32::to_bits)
    }
}

impl Textures for Units {
    fn look_up(&self, unit: u32, how: &Lookup, mask: u32, out: &mut [Word; 4]) {
        let Some(Some(unit)) = self.0.get(unit as usize) else {
            let is_whole = matches!(how.kind.1, Numbers::Int | Numbers::Uint);
            *out = [[0; LANES]; 4];
            out[3] = [if is_whole { 1 } else { ONE }; LANES];
            return;
        };
        if let Level::Exact(level) = how.level {
            for lane in (0..LANES).filter(|lane| mask >> lane & 1 != 0) {
                let texel = unit.exact(how, level[lane] as i32, lane);
                (0..4).for_each(|part| out[part][lane] = texel[part]);
            }
            return;
        }
        if matches!(how.kind.1, Numbers::Int | Numbers::Uint) {
            for lane in (0..LANES).filter(|lane| mask >> lane & 1 != 0) {
                let texel = unit.whole(how, lane);
                (0..4).for_each(|part| out[part][lane] = texel[part]);
            }
            return;
        }
        for start in (0..LANES).step_by(4) {
            if mask >> start & 15 != 0 && !unit.quick(how, start, out) {
                unit.square(how, start, mask, out);
            }
        }
    }

    fn size(&self, unit: u32, level: i32) -> [u32; 3] {
        let Some(Some(unit)) = self.0.get(unit as usize) else {
            return [1; 3];
        };
        let [width, height, depth] = unit.image(0, 0).size();
        let longest = width.max(height).max(if unit.is_solid { depth } else { 1 });
        let level = u32::try_from(level).unwrap_or(u32::MAX);
        if level > longest.max(1).ilog2() {
            return [0; 3];
        }
        let less = |side: u32| (side >> level).max(1);
        let depth = if unit.is_solid { less(depth) } else { depth };
        [less(width), less(height), depth]
    }
}
