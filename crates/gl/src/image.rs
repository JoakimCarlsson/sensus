//! The memory of images: a level of a texture, a renderbuffer or a part of the
//! drawing buffer. Rows go from the bottom up, as in WebGL.

use crate::format::{Class, Format, Kind, Layout, ONE, from_srgb, srgb_table, to_srgb};
use crate::names::*;

/// How many places in a pixel lines and shapes are tested at with
/// `antialias`.
pub const MOST_SAMPLES: usize = 4;

/// Texels kept as `T`. The first of several samples lies apart from the others,
/// which only count for pixels that shapes cover in part.
#[derive(Clone, Debug, Default)]
pub struct Grid<T> {
    /// The first sample of each texel.
    pub first: Vec<T>,
    /// The others, or nothing if there is only one.
    pub rest: Vec<[T; MOST_SAMPLES - 1]>,
    /// Whether the others differ from the first.
    pub is_mixed: Vec<bool>,
}

impl<T: Copy> Grid<T> {
    /// Makes one that is filled with a texel.
    fn new(texel: T, count: usize, samples: usize) -> Grid<T>
    where
        Vec<T>: Clone,
        T: Default,
    {
        let others = if samples > 1 { count } else { 0 };
        Grid {
            first: vec![texel; count],
            rest: vec![[T::default(); MOST_SAMPLES - 1]; others],
            is_mixed: vec![false; others],
        }
    }

    /// Changes all samples of a texel.
    #[inline]
    fn set(&mut self, at: usize, texel: T) {
        self.first[at] = texel;
        if let Some(is_mixed) = self.is_mixed.get_mut(at) {
            *is_mixed = false;
        }
    }

    /// Returns the samples of a texel.
    #[inline]
    pub fn samples(&self, at: usize) -> [T; MOST_SAMPLES] {
        let first = self.first[at];
        if self.is_mixed.get(at) != Some(&true) {
            return [first; MOST_SAMPLES];
        }
        let [second, third, fourth] = self.rest[at];
        [first, second, third, fourth]
    }
}

/// The texels of an image.
#[derive(Clone, Debug)]
pub enum Texels {
    /// Colors whose parts have eight bits.
    Bytes(Grid<[u8; 4]>),
    /// Colors whose parts have up to 32 bits.
    Words(Grid<[u32; 4]>),
    /// Depths and stencils, of which one may be missing. Samples of a texel lie
    /// next to each other.
    Depth(Vec<f32>, Vec<u8>),
}

/// An image.
#[derive(Clone, Debug)]
pub struct Image {
    /// The format.
    pub format: &'static Format,
    /// Texels in a row.
    pub width: u32,
    /// Rows.
    pub height: u32,
    /// Planes above each other.
    pub depth: u32,
    /// How many samples a texel has.
    pub samples: usize,
    /// The texels.
    pub texels: Texels,
}

/// Where the texels of programs lie.
#[derive(Clone, Copy, Debug)]
pub struct Rows<'a> {
    /// The bytes from the first texel on.
    pub bytes: &'a [u8],
    /// How a texel looks.
    pub layout: Layout,
    /// The bytes from a row to the next.
    pub row: usize,
    /// The bytes from a plane to the next.
    pub plane: usize,
    /// Whether the last row comes first.
    pub is_flipped: bool,
    /// Whether colors are to be multiplied by alpha.
    pub multiplies: bool,
}

/// A part of an image: where it starts and how large it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Part {
    /// The first texel, row and plane.
    pub at: [u32; 3],
    /// Texels in a row, rows and planes.
    pub size: [u32; 3],
}

impl Part {
    /// Reports whether it has no texels.
    pub fn is_empty(&self) -> bool {
        self.size.contains(&0)
    }
}

impl Image {
    /// Makes an image filled with zeros. Colors without alpha are opaque.
    pub fn new(format: &'static Format, size: [u32; 3], samples: usize) -> Image {
        let [width, height, depth] = size;
        let count = width as usize * height as usize * depth as usize;
        let texels = match format.class() {
            Class::Bytes => {
                let alpha = if format.has(3) || format.base == ALPHA {
                    0
                } else if format.kind == Kind::Snorm {
                    127
                } else {
                    255
                };
                Texels::Bytes(Grid::new([0, 0, 0, alpha], count, samples))
            }
            Class::Words => {
                let alpha = match (format.has(3), format.is_whole()) {
                    (true, _) => 0,
                    (_, true) => 1,
                    _ => ONE,
                };
                Texels::Words(Grid::new([0, 0, 0, alpha], count, samples))
            }
            Class::Depth => {
                let depths = if format.depth > 0 { count * samples } else { 0 };
                let stencils = if format.stencil > 0 {
                    count * samples
                } else {
                    0
                };
                Texels::Depth(vec![0.0; depths], vec![0; stencils])
            }
        };
        Image {
            format,
            width,
            height,
            depth,
            samples,
            texels,
        }
    }

    /// Returns its size.
    pub fn size(&self) -> [u32; 3] {
        [self.width, self.height, self.depth]
    }

    /// Returns the number of texels in a plane.
    pub fn plane(&self) -> usize {
        self.width as usize * self.height as usize
    }

    /// Returns the number of a texel.
    #[inline]
    pub fn place(&self, x: u32, y: u32, z: u32) -> usize {
        x as usize + self.width as usize * (y as usize + self.height as usize * z as usize)
    }

    /// Returns the first sample of a texel. Fractions are the bits of `f32`,
    /// encoded colors stay so and a stencil comes after the depth.
    #[inline]
    pub fn load(&self, at: usize) -> [u32; 4] {
        match &self.texels {
            Texels::Bytes(grid) => self.widen(grid.first[at]),
            Texels::Words(grid) => grid.first[at],
            Texels::Depth(depths, stencils) => {
                let at = at * self.samples;
                let depth = depths.get(at).map_or(0, |depth| depth.to_bits());
                [depth, stencils.get(at).map_or(0, |own| (*own).into()), 0, 0]
            }
        }
    }

    /// Turns the bytes of a texel into fractions.
    #[inline]
    fn widen(&self, texel: [u8; 4]) -> [u32; 4] {
        if self.format.kind == Kind::Snorm {
            texel.map(|part| (f32::from(part as i8) / 127.0).max(-1.0).to_bits())
        } else {
            texel.map(|part| (f32::from(part) / 255.0).to_bits())
        }
    }

    /// Changes a texel to what [`Image::load`] returns, rounded to what the
    /// format holds.
    #[inline]
    pub fn store(&mut self, at: usize, texel: [u32; 4]) {
        let format = self.format;
        match &mut self.texels {
            Texels::Bytes(grid) => {
                let texel = format.round(texel).map(f32::from_bits);
                let texel = if format.kind == Kind::Snorm {
                    texel.map(|part| (part * 127.0).round_ties_even() as i8 as u8)
                } else {
                    texel.map(|part| (part * 255.0).round_ties_even() as u8)
                };
                grid.set(at, texel);
            }
            Texels::Words(grid) => grid.set(at, format.round(texel)),
            Texels::Depth(depths, stencils) => {
                let range = at * self.samples..(at + 1) * self.samples;
                if let Some(depths) = depths.get_mut(range.clone()) {
                    depths.fill(round_depth(format, f32::from_bits(texel[0])));
                }
                if let Some(stencils) = stencils.get_mut(range) {
                    stencils.fill(texel[1] as u8);
                }
            }
        }
    }

    /// Returns the mean of the samples of a texel. Whole numbers, depths and
    /// stencils are those of the first sample.
    pub fn resolve(&self, at: usize) -> [u32; 4] {
        let mean = |samples: [f32; MOST_SAMPLES]| samples.iter().sum::<f32>() / MOST_SAMPLES as f32;
        match &self.texels {
            Texels::Bytes(grid) if grid.is_mixed.get(at) == Some(&true) => {
                let samples = grid.samples(at);
                let is_encoded = self.format.kind == Kind::Srgb;
                std::array::from_fn(|part| {
                    let value = |sample: [u8; 4]| match is_encoded && part < 3 {
                        true => srgb_table()[usize::from(sample[part])],
                        false => f32::from(sample[part]) / 255.0,
                    };
                    let value = mean(samples.map(value));
                    let value = match is_encoded && part < 3 {
                        true => to_srgb(value),
                        false => value,
                    };
                    value.to_bits()
                })
            }
            Texels::Words(grid)
                if grid.is_mixed.get(at) == Some(&true) && !self.format.is_whole() =>
            {
                let samples = grid.samples(at);
                std::array::from_fn(|part| {
                    mean(samples.map(|sample| f32::from_bits(sample[part]))).to_bits()
                })
            }
            _ => self.load(at),
        }
    }

    /// Reads texels of programs into a part of the image.
    pub fn write(&mut self, part: Part, rows: &Rows) {
        let [width, height, depth] = part.size.map(|side| side as usize);
        let layout = rows.layout;
        let step = layout.size();
        let is_plain = layout.kind == UNSIGNED_BYTE && self.format.is_even();
        for z in 0..depth {
            for y in 0..height {
                let from = if rows.is_flipped { height - 1 - y } else { y };
                let start = z * rows.plane + from * rows.row;
                let Some(row) = rows.bytes.get(start..start + width * step) else {
                    return;
                };
                let at = [part.at[0], part.at[1] + y as u32, part.at[2] + z as u32];
                let at = self.place(at[0], at[1], at[2]);
                if is_plain && self.write_plain(at, width, row, layout, rows.multiplies) {
                    continue;
                }
                for (x, texel) in row.chunks_exact(step).enumerate() {
                    let mut texel = layout.read(texel);
                    if rows.multiplies && layout.kind != UNSIGNED_INT_24_8 {
                        let alpha = f32::from_bits(texel[3]);
                        for part in &mut texel[..3] {
                            *part = (f32::from_bits(*part) * alpha).to_bits();
                        }
                    }
                    self.store(at + x, texel);
                }
            }
        }
    }

    /// Does what [`Image::write`] does for a row of bytes that stay as they
    /// are. Reports whether it could.
    fn write_plain(
        &mut self,
        at: usize,
        width: usize,
        row: &[u8],
        layout: Layout,
        multiplies: bool,
    ) -> bool {
        let has_alpha = self.format.has(3);
        let base = self.format.base;
        let Texels::Bytes(grid) = &mut self.texels else {
            return false;
        };
        if self.format.kind == Kind::Snorm || !grid.rest.is_empty() {
            return false;
        }
        let own = &mut grid.first[at..at + width];
        let by = |part: u8, alpha: u8| ((u32::from(part) * u32::from(alpha) * 2 + 255) / 510) as u8;
        match layout.base {
            RGBA | SRGB_ALPHA_EXT if !multiplies && self.format.bits == [8; 4] => {
                own.as_flattened_mut().copy_from_slice(row);
            }
            RGBA | SRGB_ALPHA_EXT => {
                for (own, texel) in own.iter_mut().zip(row.as_chunks::<4>().0) {
                    let [red, green, blue, alpha] = *texel;
                    *own = if multiplies {
                        [by(red, alpha), by(green, alpha), by(blue, alpha), alpha]
                    } else {
                        [red, green, blue, alpha]
                    };
                    *own = match base {
                        ALPHA => [0, 0, 0, own[3]],
                        LUMINANCE | LUMINANCE_ALPHA => [own[0], own[0], own[0], own[3]],
                        RED => [own[0], 0, 0, 255],
                        RG => [own[0], own[1], 0, 255],
                        _ => *own,
                    };
                    if !has_alpha {
                        own[3] = 255;
                    }
                }
            }
            RGB | SRGB_EXT => {
                for (own, texel) in own.iter_mut().zip(row.as_chunks::<3>().0) {
                    *own = [texel[0], texel[1], texel[2], 255];
                }
            }
            LUMINANCE => {
                for (own, texel) in own.iter_mut().zip(row) {
                    *own = [*texel, *texel, *texel, 255];
                }
            }
            ALPHA => {
                for (own, texel) in own.iter_mut().zip(row) {
                    *own = [0, 0, 0, *texel];
                }
            }
            RED => {
                for (own, texel) in own.iter_mut().zip(row) {
                    *own = [*texel, 0, 0, 255];
                }
            }
            _ => return false,
        }
        true
    }

    /// Unpacks blocks into a part of the image, which starts at the corner of
    /// one.
    pub fn write_blocks(&mut self, part: Part, bytes: &[u8]) {
        let Some(packing) = self.format.packing else {
            return;
        };
        let (across, down) = packing.block();
        let [width, height, depth] = part.size;
        let mut blocks = bytes.chunks_exact(packing.bytes());
        let mut small = [[0u8; 4]; 144];
        let mut wide = [[0u32; 4]; 144];
        for z in 0..depth {
            for top in (0..height).step_by(down as usize) {
                for left in (0..width).step_by(across as usize) {
                    let Some(block) = blocks.next() else { return };
                    if packing.is_wide() {
                        packing.unpack_wide(block, &mut wide);
                    } else {
                        packing.unpack(block, &mut small);
                    }
                    let count = across.min(width - left) as usize;
                    for y in 0..down.min(height - top) {
                        let from = (y * across) as usize;
                        let at =
                            self.place(part.at[0] + left, part.at[1] + top + y, part.at[2] + z);
                        match &mut self.texels {
                            Texels::Bytes(grid) => grid.first[at..at + count]
                                .copy_from_slice(&small[from..from + count]),
                            Texels::Words(grid) => grid.first[at..at + count]
                                .copy_from_slice(&wide[from..from + count]),
                            Texels::Depth(..) => {}
                        }
                    }
                }
            }
        }
    }

    /// Copies a part of another image, whose samples are mixed. Texels are
    /// rounded to what the format holds.
    pub fn copy(&mut self, part: Part, from: &Image, start: [u32; 3]) {
        let [width, height, depth] = part.size;
        for z in 0..depth {
            for y in 0..height {
                let at = self.place(part.at[0], part.at[1] + y, part.at[2] + z);
                let other = from.place(start[0], start[1] + y, start[2] + z);
                let count = width as usize;
                if let (Texels::Bytes(own), Texels::Bytes(other_grid)) =
                    (&mut self.texels, &from.texels)
                    && self.format.bits == [8; 4]
                    && self.format.kind != Kind::Snorm
                    && from.format.kind != Kind::Snorm
                    && own.rest.is_empty()
                    && other_grid.rest.is_empty()
                {
                    own.first[at..at + count]
                        .copy_from_slice(&other_grid.first[other..other + count]);
                    continue;
                }
                for x in 0..count {
                    let mut texel = from.resolve(other + x);
                    if self.format.is_whole() {
                        texel = clamp_whole(self.format, texel);
                    }
                    self.store(at + x, texel);
                }
            }
        }
    }

    /// Makes the next smaller level: the mean of two texels in each
    /// direction. Planes are mixed if `is_solid` is set.
    pub fn half(&self, is_solid: bool) -> Image {
        let less = |side: u32| (side / 2).max(1);
        let depth = if is_solid {
            less(self.depth)
        } else {
            self.depth
        };
        let mut made = Image::new(self.format, [less(self.width), less(self.height), depth], 1);
        let is_encoded = self.format.kind == Kind::Srgb;
        for z in 0..depth {
            for y in 0..made.height {
                for x in 0..made.width {
                    let mut sum = [0f32; 4];
                    let mut plain = [0u32; 4];
                    let mut count = 0;
                    let planes = if is_solid {
                        z * 2..(z * 2 + 2).min(self.depth)
                    } else {
                        z..z + 1
                    };
                    for z in planes {
                        for y in y * 2..(y * 2 + 2).min(self.height) {
                            for x in x * 2..(x * 2 + 2).min(self.width) {
                                let at = self.place(x, y, z);
                                count += 1;
                                if let Texels::Bytes(grid) = &self.texels
                                    && self.format.kind == Kind::Unorm
                                {
                                    for (sum, part) in plain.iter_mut().zip(grid.first[at]) {
                                        *sum += u32::from(part);
                                    }
                                    continue;
                                }
                                let texel = self.load(at).map(f32::from_bits);
                                for part in 0..4 {
                                    sum[part] += match is_encoded && part < 3 {
                                        true => from_srgb(texel[part]),
                                        false => texel[part],
                                    };
                                }
                            }
                        }
                    }
                    let at = made.place(x, y, z);
                    if let Texels::Bytes(grid) = &mut made.texels
                        && self.format.kind == Kind::Unorm
                        && self.format.is_even()
                    {
                        grid.first[at] = plain.map(|sum| ((sum + count / 2) / count) as u8);
                        continue;
                    }
                    let mean = std::array::from_fn(|part| {
                        let value = if self.format.kind == Kind::Unorm && plain != [0; 4] {
                            plain[part] as f32 / 255.0
                        } else {
                            sum[part]
                        };
                        let value = value / count as f32;
                        match is_encoded && part < 3 {
                            true => to_srgb(value).to_bits(),
                            false => value.to_bits(),
                        }
                    });
                    made.store(at, mean);
                }
            }
        }
        made
    }
}

/// Moves whole numbers into the range of a format.
pub fn clamp_whole(format: &Format, texel: [u32; 4]) -> [u32; 4] {
    std::array::from_fn(|part| {
        let bits = u32::from(format.bits[part]);
        match format.kind {
            _ if bits == 0 || bits == 32 => texel[part],
            Kind::Int => {
                let most = (1i32 << (bits - 1)) - 1;
                (texel[part] as i32).clamp(-most - 1, most) as u32
            }
            Kind::Uint => texel[part].min((1 << bits) - 1),
            _ => texel[part],
        }
    })
}

/// Rounds a depth to what a format holds.
#[inline]
pub fn round_depth(format: &Format, depth: f32) -> f32 {
    match format.depth {
        32 => depth,
        16 => (depth.clamp(0.0, 1.0) * 65535.0).round() / 65535.0,
        _ => depth.clamp(0.0, 1.0),
    }
}
