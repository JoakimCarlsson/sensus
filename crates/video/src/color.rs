//! Turns decoded pictures into red, green and blue.

use crate::{Frame, Layout, Meaning, Plane, Samples, Shades};

/// How samples become red, green and blue, in 64ths of a colour step.
#[derive(Clone, Copy)]
struct Mix {
    /// How much brightness counts, as a part of 65536 of its 16 bits.
    light: u16,
    /// What is added to that.
    base: i16,
    /// How much the blue plane adds to blue.
    blue: i16,
    /// How much the blue plane takes from green.
    blue_green: i16,
    /// How much the red plane takes from green.
    red_green: i16,
    /// How much the red plane adds to red.
    red: i16,
}

impl Mix {
    /// Makes a mix of samples that use a part of their numbers or all.
    const fn new(is_full: bool, [blue, blue_green, red_green, red]: [i16; 4]) -> Mix {
        Mix {
            light: if is_full { 16320 } else { 18997 },
            base: if is_full { 32 } else { -1160 },
            blue,
            blue_green,
            red_green,
            red,
        }
    }

    /// Finds the mix of a matrix with the numbers Chrome uses, if it has some
    /// for it.
    fn of(matrix: u8, is_full: bool) -> Option<Mix> {
        let parts = match (matrix, is_full) {
            (1, false) => [128, 14, 34, 115],
            (1, true) => [119, 12, 30, 101],
            (2 | 5 | 6, false) => [128, 25, 52, 102],
            (2 | 5 | 6, true) => [113, 22, 46, 90],
            (9 | 10, false) => [128, 12, 42, 107],
            (9 | 10, true) => [120, 11, 37, 94],
            _ => return None,
        };
        let mut mix = Mix::new(is_full, parts);
        if matches!(matrix, 9 | 10) && !is_full {
            mix.light = 19003;
        }
        Some(mix)
    }
}

/// How samples become red, green and blue, for matrices Chrome computes
/// exactly.
#[derive(Clone, Copy)]
enum Exact {
    /// The planes are green, blue and red.
    Same,
    /// The planes are brightness, green and orange.
    Lifted,
    /// The parts red and blue have in brightness.
    Parts(f32, f32),
}

impl Exact {
    /// Returns how a matrix is meant.
    fn of(meaning: Meaning) -> Exact {
        match meaning.matrix {
            0 => Exact::Same,
            8 => Exact::Lifted,
            1 => Exact::Parts(0.2126, 0.0722),
            4 => Exact::Parts(0.3, 0.11),
            7 => Exact::Parts(0.212, 0.087),
            9 | 10 => Exact::Parts(0.2627, 0.0593),
            12 => {
                let made = crate::light::to_xyz(meaning.primaries);
                Exact::Parts(made[1][0], made[1][2])
            }
            _ => Exact::Parts(0.299, 0.114),
        }
    }

    /// Computes red, green and blue from brightness and colours around 0.
    #[inline(always)]
    fn mix(self, light: f32, blue: f32, red: f32) -> [f32; 3] {
        match self {
            Exact::Same => [red, light, blue],
            Exact::Lifted => {
                let rest = light - blue;
                [rest + red, light + blue, rest - red]
            }
            Exact::Parts(of_red, of_blue) => {
                let high = light + 2.0 * (1.0 - of_red) * red;
                let low = light + 2.0 * (1.0 - of_blue) * blue;
                let middle = light
                    - 2.0 * (of_red * (1.0 - of_red) * red + of_blue * (1.0 - of_blue) * blue)
                        / (1.0 - of_red - of_blue);
                [high, middle, low]
            }
        }
    }
}

/// Copies the start of a row of a plane; what is missing stays as it was.
fn copy_row(plane: &Plane, y: usize, out: &mut [u16]) {
    let from = y * plane.stride;
    match &plane.samples {
        Samples::Bytes(all) => {
            let row = all.get(from..).unwrap_or_default();
            for (out, sample) in out.iter_mut().zip(row) {
                *out = u16::from(*sample);
            }
        }
        Samples::Words(all) => {
            let row = all.get(from..).unwrap_or_default();
            for (out, sample) in out.iter_mut().zip(row) {
                *out = *sample;
            }
        }
    }
}

/// Repeats the samples of a row for the pixels they stand for.
#[inline(always)]
fn repeat(row: &[u16], out: &mut [u16]) {
    for (pair, sample) in out.chunks_mut(2).zip(row) {
        pair.fill(*sample);
    }
}

/// Blends two rows, the first of which is nearer.
#[inline(always)]
fn blend_rows(near: &[u16], far: &[u16], out: &mut [u16]) {
    for ((out, near), far) in out.iter_mut().zip(near).zip(far) {
        *out = near * 3 + far;
    }
}

/// Stretches a row to twice the width, blending neighbours, and divides four
/// times the sum by `1 << shift`. The last pixel of an odd number is only blended
/// where Chrome computes exactly, which is where there is nothing to divide.
#[inline(always)]
fn stretch(row: &[u16], shift: u32, out: &mut [u16]) {
    let half = (1 << shift) >> 1;
    let last = out.len() - 1;
    out[0] = (row[0] * 4 + half) >> shift;
    let inner = &mut out[1..];
    for (pair, two) in inner.as_chunks_mut::<2>().0.iter_mut().zip(row.windows(2)) {
        pair[0] = (two[0] * 3 + two[1] + half) >> shift;
        pair[1] = (two[1] * 3 + two[0] + half) >> shift;
    }
    out[last] = if shift == 0 && last > 0 && last.is_multiple_of(2) {
        row[last / 2] * 3 + row[last / 2 - 1]
    } else {
        (row[last / 2] * 4 + half) >> shift
    };
}

/// Mixes a row of samples of `depth` bits.
#[inline(always)]
fn mix_row(mix: Mix, depth: u32, [light, blue, red]: [&[u16]; 3], out: &mut [[u8; 4]]) {
    let (up, down) = (16 - depth, 2 * depth - 16);
    let colours = blue.iter().zip(red);
    for ((out, light), (blue, red)) in out.iter_mut().zip(light).zip(colours) {
        let wide = light << up | light >> down;
        let light = ((u32::from(wide) * u32::from(mix.light)) >> 16) as i16 + mix.base;
        let blue = (blue >> (depth - 8)).min(255) as i16 - 128;
        let red = (red >> (depth - 8)).min(255) as i16 - 128;
        let green = light.saturating_sub(blue * mix.blue_green + red * mix.red_green);
        let step = |value: i16| (value >> 6).clamp(0, 255) as u8;
        *out = [
            step(light.saturating_add(red.saturating_mul(mix.red))),
            step(green),
            step(light.saturating_add(blue.saturating_mul(mix.blue))),
            255,
        ];
    }
}

/// How brightness and colours are read as numbers from 0 to 1 and around 0.
struct Ranges {
    /// The sample of black.
    black: f32,
    /// How many steps there are from black to white.
    light: f32,
    /// The sample of no colour.
    middle: f32,
    /// How many steps there are from no colour to the most, twice.
    colour: f32,
}

impl Ranges {
    /// Returns the ranges of samples of `depth` bits, where those of colours
    /// were multiplied by 16.
    fn of(meaning: Meaning, depth: u32) -> Ranges {
        let scale = f32::from(1u16 << (depth - 8));
        let most = ((1u32 << depth) - 1) as f32;
        let (black, light, colour) = if meaning.is_full {
            (0.0, most, most)
        } else {
            (16.0 * scale, 219.0 * scale, 224.0 * scale)
        };
        let (middle, colour) = if meaning.matrix == 0 {
            (black, light)
        } else {
            (128.0 * scale, colour)
        };
        Ranges {
            black,
            light,
            middle: middle * 16.0,
            colour: colour * 16.0,
        }
    }
}

/// Mixes a row of samples as exactly as numbers go, colours multiplied by 16.
#[inline(always)]
fn mix_exact(exact: Exact, ranges: &Ranges, rows: [&[u16]; 3], out: &mut [[f32; 3]]) {
    let [light, blue, red] = rows;
    let colours = blue.iter().zip(red);
    for ((out, light), (blue, red)) in out.iter_mut().zip(light).zip(colours) {
        let light = (f32::from(*light) - ranges.black) / ranges.light;
        let blue = (f32::from(*blue) - ranges.middle) / ranges.colour;
        let red = (f32::from(*red) - ranges.middle) / ranges.colour;
        *out = exact
            .mix(light, blue, red)
            .map(|value| value.clamp(0.0, 1.0));
    }
}

/// How a frame is turned into pixels.
#[derive(Clone, Copy)]
struct Way<'a> {
    /// The mix, or nothing to compute exactly.
    mix: Option<Mix>,
    /// Whether colours are blended between the places they stand for. Chrome
    /// does not do that to those of 12 bits that are smaller in both ways.
    is_smooth: bool,
    /// What the numbers mean, if not those of sRGB.
    shades: Option<&'a Shades>,
}

/// The places rows of colour are computed in.
struct Rows {
    /// The nearest row of a plane.
    near: Vec<u16>,
    /// The second nearest row.
    far: Vec<u16>,
    /// Both blended.
    both: Vec<u16>,
}

/// Runs work on parts of an image at once if it is large. It is told which row
/// a part starts with.
pub(crate) fn share<T: Send>(out: &mut [T], width: usize, work: impl Fn(usize, &mut [T]) + Sync) {
    let height = out.len() / width.max(1);
    if height == 0 {
        return;
    }
    let count = if out.len() < 1 << 20 { 1 } else { 4 };
    let rows = height.div_ceil(count);
    let work = &work;
    std::thread::scope(|scope| {
        for (at, part) in out.chunks_mut(rows * width).enumerate() {
            let mut run = move || {
                crate::wide(
                    #[inline(always)]
                    || work(at * rows, part),
                );
            };
            if (at + 1) * rows < height {
                scope.spawn(run);
            } else {
                run();
            }
        }
    });
}

impl Frame {
    /// Returns the pixels as red, green, blue and full alpha, the way Chrome
    /// shows videos: colours are repeated for the pixels they stand for, and
    /// primaries and transfer do not count.
    pub fn to_rgba(&self) -> Vec<[u8; 4]> {
        let Meaning {
            matrix, is_full, ..
        } = self.meaning;
        self.mixed(Way {
            mix: match matrix {
                0 | 8 => None,
                1 | 5 | 6 | 9 | 10 => Mix::of(matrix, is_full),
                _ => Mix::of(6, false),
            },
            is_smooth: false,
            shades: None,
        })
    }

    /// Returns the pixels as red, green, blue and full alpha, the way Chrome
    /// shows still pictures: colours are blended between the places they
    /// stand for. The shades are what the numbers mean, if not those of sRGB.
    pub fn to_rgba_still(&self, shades: Option<&Shades>) -> Vec<[u8; 4]> {
        let Meaning {
            primaries, matrix, ..
        } = self.meaning;
        let same = match (matrix, primaries) {
            (12, 1 | 5 | 6 | 9) => primaries,
            _ => matrix,
        };
        let is_deep = self.depth > 8 && shades.is_some_and(Shades::is_bright);
        let mix = Mix::of(same, self.meaning.is_full).filter(|_| !is_deep);
        self.mixed(Way {
            mix,
            is_smooth: mix.is_none() || self.depth < 12 || self.layout != Layout::Half,
            shades,
        })
    }

    /// Returns the pixels as red, green, blue and full alpha from 0 to 1, computed
    /// with all their bits as Chrome does for pictures it keeps so. What the
    /// numbers mean is not looked at.
    pub fn to_numbers(&self) -> Vec<[f32; 4]> {
        let (width, height) = (self.width as usize, self.height as usize);
        let mut out = vec![[0.0; 4]; width * height];
        if out.is_empty() || self.planes.is_empty() {
            return out;
        }
        share(
            &mut out,
            width,
            #[inline(always)]
            |top, out| {
                let mut numbers = vec![[0.0; 3]; width];
                let (exact, ranges) = self.exact();
                self.each_row(
                    top,
                    true,
                    4,
                    out,
                    #[inline(always)]
                    |rows, out| {
                        mix_exact(exact, &ranges, rows, &mut numbers);
                        for (out, [red, green, blue]) in out.iter_mut().zip(&numbers) {
                            *out = [*red, *green, *blue, 1.0];
                        }
                    },
                );
            },
        );
        out
    }

    /// Returns the pixels, computed in some way.
    fn mixed(&self, way: Way) -> Vec<[u8; 4]> {
        let (width, height) = (self.width as usize, self.height as usize);
        let mut out = vec![[0; 4]; width * height];
        if out.is_empty() || self.planes.is_empty() {
            return out;
        }
        share(
            &mut out,
            width,
            #[inline(always)]
            |top, out| self.mix_rows(way, top, out),
        );
        out
    }

    /// Returns the bits of samples that are looked at.
    fn bits(&self) -> u32 {
        u32::from(self.depth).clamp(8, 12)
    }

    /// Reports whether there are planes of colour.
    fn has_colour(&self) -> bool {
        self.layout != Layout::Gray && self.planes.len() == 3
    }

    /// Returns how samples are mixed exactly.
    fn exact(&self) -> (Exact, Ranges) {
        let meaning = if self.has_colour() {
            self.meaning
        } else {
            Meaning {
                matrix: 6,
                ..self.meaning
            }
        };
        (Exact::of(meaning), Ranges::of(meaning, self.bits()))
    }

    /// Computes the rows from `top` on.
    #[inline(always)]
    fn mix_rows(&self, way: Way, top: usize, out: &mut [[u8; 4]]) {
        let Some(mix) = way.mix else {
            let mut numbers = vec![[0.0; 3]; self.width as usize];
            let (exact, ranges) = self.exact();
            self.each_row(
                top,
                way.is_smooth,
                4,
                out,
                #[inline(always)]
                |rows, out| {
                    mix_exact(exact, &ranges, rows, &mut numbers);
                    match way.shades {
                        Some(shades) => shades.show_numbers(&numbers, out),
                        None => {
                            for (out, numbers) in out.iter_mut().zip(&numbers) {
                                let [red, green, blue] =
                                    numbers.map(|value| (value * 255.0 + 0.5) as u8);
                                *out = [red, green, blue, 255];
                            }
                        }
                    }
                },
            );
            return;
        };
        let depth = self.bits();
        self.each_row(
            top,
            way.is_smooth,
            0,
            out,
            #[inline(always)]
            |rows, out| {
                mix_row(mix, depth, rows, out);
                if let Some(shades) = way.shades {
                    shades.show(out);
                }
            },
        );
    }

    /// Hands over the samples of the rows from `top` on, one of each plane for
    /// every pixel, with where the pixels go. Those of colours are multiplied by
    /// `1 << up`.
    #[inline(always)]
    fn each_row<T>(
        &self,
        top: usize,
        is_smooth: bool,
        up: u32,
        out: &mut [T],
        mut show: impl FnMut([&[u16]; 3], &mut [T]),
    ) {
        let width = self.width as usize;
        let part_width = width.div_ceil(1 << self.layout.shifts().0);
        let middle = 1u16 << (self.bits() - 1);
        let mut light = vec![0; width];
        let mut colours = [vec![middle << up; width], vec![middle << up; width]];
        let mut parts = Rows {
            near: vec![middle; part_width],
            far: vec![middle; part_width],
            both: vec![0; part_width],
        };
        for (at, out) in out.chunks_exact_mut(width).enumerate() {
            copy_row(&self.planes[0], top + at, &mut light);
            if self.has_colour() {
                for (plane, to) in self.planes[1..].iter().zip(&mut colours) {
                    self.colour_row(plane, top + at, is_smooth, up, &mut parts, to);
                }
            }
            show([&light, &colours[0], &colours[1]], out);
        }
    }

    /// Computes the samples of a row of a colour plane for all pixels,
    /// multiplied by `1 << up`.
    #[inline(always)]
    fn colour_row(
        &self,
        plane: &Plane,
        y: usize,
        is_smooth: bool,
        up: u32,
        parts: &mut Rows,
        out: &mut [u16],
    ) {
        let (right, down) = self.layout.shifts();
        let Rows { near, far, both } = parts;
        if right == 0 {
            copy_row(plane, y, out);
        } else {
            copy_row(plane, y >> down, near);
        }
        if right > 0 && is_smooth && down > 0 {
            let last = (self.height as usize).div_ceil(2) - 1;
            let other = if y & 1 == 0 {
                (y / 2).saturating_sub(1)
            } else {
                (y / 2 + 1).min(last)
            };
            copy_row(plane, other, far);
            blend_rows(near, far, both);
            stretch(both, 4 - up, out);
            return;
        }
        if right > 0 && is_smooth && up > 0 {
            near.iter_mut().for_each(|sample| *sample <<= 2);
            stretch(near, 0, out);
            return;
        }
        if right > 0 && is_smooth {
            stretch(near, 2, out);
            return;
        }
        if right > 0 {
            repeat(near, out);
        }
        out.iter_mut().for_each(|sample| *sample <<= up);
    }
}
