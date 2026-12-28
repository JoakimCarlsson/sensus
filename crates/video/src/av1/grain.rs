//! Puts grain on frames that are shown.

use super::header::Grain;
use super::store::{Picture, Stored};
use super::tables;
use super::threads;
use crate::{Broken, Frame, Layout, Meaning, Plane, Samples};

/// The width of the noise that blocks of grain are cut from.
const NOISE_WIDTH: usize = 82;
/// The height of this noise.
const NOISE_HEIGHT: usize = 73;

/// Divides by a power of two and rounds.
#[inline(always)]
fn round(value: i32, shift: u32) -> i32 {
    (value + (1 << shift >> 1)) >> shift
}

/// Makes random numbers.
struct Random(u32);

impl Random {
    /// Returns the next number of some bits.
    fn next(&mut self, bits: u32) -> usize {
        let own = self.0;
        let bit = (own ^ own >> 1 ^ own >> 3 ^ own >> 12) & 1;
        self.0 = own >> 1 | bit << 15;
        (self.0 >> (16 - bits)) as usize & ((1 << bits) - 1)
    }
}

/// Noise that blocks of grain are cut from.
type Noise = Vec<[i16; NOISE_WIDTH]>;

/// The grain of a frame, ready to be put on it.
struct Maker<'a> {
    /// What the frame says about it.
    grain: &'a Grain,
    /// The bits of samples.
    depth: u32,
    /// By how many bits places in the colour planes are smaller.
    shifts: (u32, u32),
    /// The smallest and largest grain.
    limits: (i32, i32),
    /// The noise of each plane.
    noise: [Noise; 3],
    /// The strength of grain for all samples, for each plane.
    strengths: [Vec<i16>; 3],
}

impl<'a> Maker<'a> {
    /// Makes the noise and strengths of all planes.
    fn new(grain: &'a Grain, depth: u32, layout: Layout) -> Maker<'a> {
        let middle = 128 << (depth - 8);
        let mut own = Maker {
            grain,
            depth,
            shifts: layout.shifts(),
            limits: (-middle, (256 << (depth - 8)) - 1 - middle),
            noise: Default::default(),
            strengths: Default::default(),
        };
        let planes = if layout == Layout::Gray { 1 } else { 3 };
        for plane in 0..planes {
            if own.has(plane) {
                own.strengths[plane] = own.strengths_of(plane);
                own.noise[plane] = own.noise_of(plane);
            }
        }
        own
    }

    /// Reports whether a plane has grain.
    fn has(&self, plane: usize) -> bool {
        let is_as_light = plane > 0 && self.grain.is_from_light;
        is_as_light || !self.grain.points[plane].list().is_empty()
    }

    /// Makes the noise of a plane. That of brightness must be there already.
    fn noise_of(&self, plane: usize) -> Noise {
        let grain = self.grain;
        let (right, down) = if plane == 0 { (0, 0) } else { self.shifts };
        let width = if right == 0 { NOISE_WIDTH } else { 44 };
        let height = if down == 0 { NOISE_HEIGHT } else { 38 };
        let mut random = Random(grain.seed ^ [0, 0xb524, 0x49d8][plane]);
        let shift = 12 - self.depth + grain.scale_shift;
        let mut noise = vec![[0; NOISE_WIDTH]; height];
        for sample in noise.iter_mut().flat_map(|row| &mut row[..width]) {
            *sample = round(i32::from(tables::noise(random.next(11))), shift) as i16;
        }
        let reach = grain.reach;
        let weights = &grain.weights[plane];
        let has_light = plane > 0 && !grain.points[0].list().is_empty();
        let count = 2 * reach * (reach + 1);
        for y in 3..height {
            for x in 3..width - 3 {
                let mut sum = 0;
                for (weight, at) in weights[..count].iter().zip(0..) {
                    let (row, column) = (at / (2 * reach + 1), at % (2 * reach + 1));
                    sum += weight * i32::from(noise[y + row - reach][x + column - reach]);
                }
                if has_light {
                    let (light_x, light_y) = (((x - 3) << right) + 3, ((y - 3) << down) + 3);
                    let rows = &self.noise[0][light_y..=light_y + down as usize];
                    let light = rows
                        .iter()
                        .flat_map(|row| &row[light_x..=light_x + right as usize])
                        .map(|sample| i32::from(*sample))
                        .sum();
                    sum += round(light, right + down) * weights[count];
                }
                let value = i32::from(noise[y][x]) + round(sum, grain.weight_shift);
                noise[y][x] = value.clamp(self.limits.0, self.limits.1) as i16;
            }
        }
        noise
    }

    /// Returns the strength of grain for all samples of a plane.
    fn strengths_of(&self, plane: usize) -> Vec<i16> {
        let from = if self.grain.is_from_light { 0 } else { plane };
        let points = self.grain.points[from].list();
        let mut coarse = [0; 257];
        let (Some(first), Some(last)) = (points.first(), points.last()) else {
            return vec![0; 1 << self.depth];
        };
        coarse[..usize::from(first[0])].fill(i32::from(first[1]));
        for two in points.windows(2) {
            let [[x, y], [next_x, next_y]] = [two[0], two[1]].map(|own| own.map(i32::from));
            let across = next_x - x;
            let slope = (next_y - y) * ((65536 + (across >> 1)) / across);
            for step in 0..across {
                coarse[(x + step) as usize] = y + ((step * slope + 32768) >> 16);
            }
        }
        coarse[usize::from(last[0])..].fill(i32::from(last[1]));
        let shift = self.depth - 8;
        let all = (0..1usize << self.depth).map(|sample| {
            let part = (sample & ((1 << shift) - 1)) as i32;
            let (start, end) = (coarse[sample >> shift], coarse[(sample >> shift) + 1]);
            (start + round((end - start) * part, shift)) as i16
        });
        all.collect()
    }

    /// Returns the random places the blocks of a stripe of 32 rows are cut
    /// from.
    fn places(&self, stripe: usize, width: usize) -> Vec<(usize, usize)> {
        let high = ((stripe * 37 + 178) & 255) << 8;
        let low = (stripe * 173 + 105) & 255;
        let mut random = Random(self.grain.seed ^ (high | low) as u32);
        let blocks = 0..width.div_ceil(32);
        blocks
            .map(|_| {
                let place = random.next(8);
                (place >> 4, place & 15)
            })
            .collect()
    }

    /// Blends grain where blocks meet, the first of `steps` pixels.
    #[inline(always)]
    fn blend(&self, old: i16, new: i16, at: usize, is_halved: bool) -> i16 {
        let (old_part, new_part) = match (is_halved, at) {
            (true, _) => (23, 22),
            (false, 0) => (27, 17),
            _ => (17, 27),
        };
        let sum = i32::from(old) * old_part + i32::from(new) * new_part;
        round(sum, 5).clamp(self.limits.0, self.limits.1) as i16
    }

    /// Computes the grain of a row within a stripe.
    fn stripe_row(&self, plane: usize, places: &[(usize, usize)], row: usize, out: &mut [i16]) {
        let (right, down) = if plane == 0 { (0, 0) } else { self.shifts };
        let start = |place: usize, shift: u32| {
            if shift > 0 { 6 + place } else { 9 + place * 2 }
        };
        let size = 32 >> right;
        let mut before: Option<&[i16]> = None;
        for (block, (across, along)) in out.chunks_mut(size).zip(places) {
            let noise = &self.noise[plane][start(*along, down) + row];
            let from = start(*across, right);
            let own = &noise[from..from + block.len()];
            block.copy_from_slice(own);
            if let Some(before) = before.filter(|_| self.grain.has_overlap) {
                for (at, (out, old)) in block.iter_mut().zip(before).enumerate() {
                    *out = self.blend(*old, *out, at, right > 0);
                }
            }
            before = Some(&noise[from + size..from + (34 >> right)]);
        }
    }

    /// Computes the grain of a row of a plane.
    fn row(&self, plane: usize, y: usize, width: usize, out: &mut [i16], spare: &mut [i16]) {
        let down = if plane == 0 { 0 } else { self.shifts.1 };
        let stripe = y >> (5 - down);
        let row = y & ((32 >> down) - 1);
        self.stripe_row(plane, &self.places(stripe, width), row, out);
        if self.grain.has_overlap && stripe > 0 && row < 2 >> down {
            let places = self.places(stripe - 1, width);
            self.stripe_row(plane, &places, row + (32 >> down), spare);
            for (out, old) in out.iter_mut().zip(spare) {
                *out = self.blend(*old, *out, row, down > 0);
            }
        }
    }
}

/// Puts grain on rows.
struct Rows<'a> {
    /// The grain.
    maker: Maker<'a>,
    /// The width of the frame.
    width: usize,
    /// The largest samples of brightness and colours, and the smallest.
    limits: (i32, i32, i32),
}

impl Rows<'_> {
    /// Puts grain on a row of brightness.
    fn light(&self, y: usize, row: &mut [u16], noise: &mut [i16], spare: &mut [i16]) {
        self.maker.row(0, y, self.width, noise, spare);
        let strengths = &self.maker.strengths[0];
        let shift = self.maker.grain.strength_shift;
        for (sample, noise) in row.iter_mut().zip(noise) {
            let strength = i32::from(strengths[usize::from(*sample)]);
            let value = i32::from(*sample) + round(strength * i32::from(*noise), shift);
            *sample = value.clamp(self.limits.2, self.limits.0) as u16;
        }
    }

    /// Puts grain on a row of a colour plane, given the row of brightness it
    /// belongs to as it was without grain.
    fn colour(
        &self,
        plane: usize,
        y: usize,
        light: &[u16],
        row: &mut [u16],
        [noise, spare]: [&mut [i16]; 2],
    ) {
        self.maker.row(plane, y, self.width, noise, spare);
        let strengths = &self.maker.strengths[plane];
        let grain = self.maker.grain;
        let mix = grain.mixes[plane - 1];
        let offset = mix.offset << (self.maker.depth - 8);
        let most = (1 << self.maker.depth) - 1;
        let is_halved = self.maker.shifts.0 > 0;
        for (x, (sample, noise)) in row.iter_mut().zip(noise).enumerate() {
            let light = if is_halved {
                let next = (2 * x + 1).min(light.len() - 1);
                (i32::from(light[2 * x]) + i32::from(light[next]) + 1) >> 1
            } else {
                i32::from(light[x])
            };
            let own = i32::from(*sample);
            let at = if grain.is_from_light {
                light
            } else {
                (((light * mix.light + own * mix.own) >> 6) + offset).clamp(0, most)
            };
            let strength = i32::from(strengths[at as usize]);
            let value = own + round(strength * i32::from(*noise), grain.strength_shift);
            *sample = value.clamp(self.limits.2, self.limits.1) as u16;
        }
    }
}

/// Cuts a plane out of a picture as it is shown.
fn cut(picture: &Picture, plane: usize, width: usize, height: usize, depth: u32) -> Plane {
    let rows = (0..height).map(|y| &picture.row(plane, y)[..width]);
    let samples = if depth == 8 {
        let mut bytes = Vec::with_capacity(width * height);
        crate::wide(
            #[inline(always)]
            || {
                for row in rows {
                    bytes.extend(row.iter().map(|sample| *sample as u8));
                }
            },
        );
        Samples::Bytes(bytes)
    } else {
        let mut words = Vec::with_capacity(width * height);
        for row in rows {
            words.extend_from_slice(row);
        }
        Samples::Words(words)
    };
    Plane {
        samples,
        stride: width,
    }
}

/// Puts grain on a copy of a picture.
fn grainy(stored: &Stored, grain: &Grain, matrix: u8) -> Picture {
    let depth = stored.depth;
    let (width, height) = (stored.size.full_width as usize, stored.size.height as usize);
    let (right, down) = stored.layout.shifts();
    let maker = Maker::new(grain, depth, stored.layout);
    let scale = depth - 8;
    let limits = if grain.is_clipped {
        let colour = if matrix == 0 { 235 } else { 240 };
        (235 << scale, colour << scale, 16 << scale)
    } else {
        let most = (1 << depth) - 1;
        (most, most, 0)
    };
    let rows = Rows {
        maker,
        width,
        limits,
    };
    let mut out = Picture::clone(&stored.picture);
    let mut jobs = Vec::new();
    for (plane, (samples, stride)) in out.planes.iter_mut().zip(out.strides).enumerate() {
        if (plane > 0 && stored.layout == Layout::Gray) || !rows.maker.has(plane) {
            continue;
        }
        let (right, down) = if plane == 0 { (0, 0) } else { (right, down) };
        let height = height.div_ceil(1 << down);
        let parts = samples[..height * stride].chunks_mut(32 * stride);
        for (at, part) in parts.enumerate() {
            jobs.push((plane, at * 32, part, stride, width.div_ceil(1 << right)));
        }
    }
    threads::each(
        jobs,
        threads::count(width * height),
        || [vec![0; width], vec![0; width]],
        |[noise, spare], (plane, first, part, stride, own_width)| {
            for (at, row) in part.chunks_exact_mut(stride).enumerate() {
                let y = first + at;
                let row = &mut row[..own_width];
                if plane == 0 {
                    rows.light(y, row, noise, spare);
                    continue;
                }
                let light = &stored.picture.row(0, y << down)[..width];
                let buffers = [&mut noise[..own_width], &mut spare[..own_width]];
                rows.colour(plane, y, light, row, buffers);
            }
        },
    );
    out
}

/// Returns a frame as it is shown at some time, with its grain.
///
/// # Errors
///
/// Fails when the frame has no samples.
pub(super) fn shown(stored: &Stored, meaning: Meaning, time: i64) -> Result<Frame, Broken> {
    let made = stored
        .grain
        .as_ref()
        .map(|grain| grainy(stored, grain, meaning.matrix));
    let picture = made.as_ref().unwrap_or(&stored.picture);
    let (width, height) = (stored.size.full_width as usize, stored.size.height as usize);
    if picture.planes[0].len() < width * height {
        return Err(Broken("a frame has no samples"));
    }
    let (right, down) = stored.layout.shifts();
    let count = if stored.layout == Layout::Gray { 1 } else { 3 };
    let planes = (0..count).map(|plane| {
        let (right, down) = if plane == 0 { (0, 0) } else { (right, down) };
        let (width, height) = (width.div_ceil(1 << right), height.div_ceil(1 << down));
        cut(picture, plane, width, height, stored.depth)
    });
    Ok(Frame {
        width: stored.size.full_width,
        height: stored.size.height,
        depth: stored.depth as u8,
        layout: stored.layout,
        meaning,
        planes: planes.collect(),
        time,
    })
}
