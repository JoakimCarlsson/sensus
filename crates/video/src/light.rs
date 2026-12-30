//! Shows colours of other primaries and transfers as those of sRGB.

use crate::Meaning;

/// Three rows of three numbers.
type Matrix = [[f32; 3]; 3];

/// The light of white in pictures of high dynamic range, in candela per square
/// metre.
const WHITE: f32 = 203.0;

/// The light of the brightest pixel where nothing else is known, in candela
/// per square metre.
const BRIGHTEST: f32 = 1000.0;

/// The smallest normal floating point number of 16 bits.
const SMALL: f32 = 1.0 / 16384.0;

/// How many numbers of 16 bits there are from 0 to 1, without the last one.
const HALVES: usize = 0x3c00;

/// Returns the floating point number of 16 bits below one from 0 to 1, as its
/// bits.
#[inline(always)]
fn half_below(value: f32) -> usize {
    if value >= SMALL {
        (value.to_bits() >> 13) as usize - 0x1_c000
    } else {
        (value * 16_777_216.0) as usize
    }
}

/// Undoes [`half_below`].
#[inline(always)]
fn from_half(half: usize) -> f32 {
    if half < 0x400 {
        half as f32 / 16_777_216.0
    } else {
        f32::from_bits((half as u32 + 0x1_c000) << 13)
    }
}

/// Returns the floating point number of 16 bits nearest to one from 0 to 1.
pub fn nearest_half(value: f32) -> f32 {
    let half = half_below(value.clamp(0.0, 1.0));
    let (below, above) = (from_half(half), from_half(half + 1));
    let (down, up) = (value - below, above - value);
    if down < up || down == up && half & 1 == 0 {
        below
    } else {
        above
    }
}

/// Multiplies a matrix by numbers.
#[inline(always)]
fn apply(matrix: &Matrix, by: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|row| {
        let row = &matrix[row];
        row[0] * by[0] + row[1] * by[1] + row[2] * by[2]
    })
}

/// Returns the matrix that does the work of two, the second one first.
fn product(second: &Matrix, first: &Matrix) -> Matrix {
    let columns: Matrix = std::array::from_fn(|column| apply(second, first.map(|row| row[column])));
    std::array::from_fn(|row| columns.map(|column| column[row]))
}
/// Returns the inverse of a matrix.
fn inverse(of: &Matrix) -> Matrix {
    let minor = |row: usize, column: usize| {
        let (above, below) = ((row + 1) % 3, (row + 2) % 3);
        let (left, right) = ((column + 1) % 3, (column + 2) % 3);
        of[above][left] * of[below][right] - of[above][right] * of[below][left]
    };
    let whole = (0..3)
        .map(|column| of[0][column] * minor(0, column))
        .sum::<f32>();
    std::array::from_fn(|row| std::array::from_fn(|column| minor(column, row) / whole))
}

/// The place of the white of daylight, D65, in the diagram of the CIE.
const DAY: [f32; 2] = [0.3127, 0.329];

/// Returns the matrix from red, green and blue of some primaries, numbered as
/// in ISO/IEC 23091-2, to XYZ.
pub(crate) fn to_xyz(primaries: u8) -> Matrix {
    let day = DAY;
    let points = match primaries {
        4 => [[0.67, 0.33], [0.21, 0.71], [0.14, 0.08], [0.31, 0.316]],
        5 => [[0.64, 0.33], [0.29, 0.6], [0.15, 0.06], day],
        6 | 7 => [[0.63, 0.34], [0.31, 0.595], [0.155, 0.07], day],
        8 => [
            [0.681, 0.319],
            [0.243, 0.692],
            [0.145, 0.049],
            [0.31, 0.316],
        ],
        9 => [[0.708, 0.292], [0.17, 0.797], [0.131, 0.046], day],
        11 => [[0.68, 0.32], [0.265, 0.69], [0.15, 0.06], [0.314, 0.351]],
        12 => [[0.68, 0.32], [0.265, 0.69], [0.15, 0.06], day],
        22 => [[0.63, 0.34], [0.295, 0.605], [0.155, 0.077], day],
        _ => [[0.64, 0.33], [0.3, 0.6], [0.15, 0.06], day],
    };
    points_to_xyz(points)
}

/// Returns the matrix from red, green and blue to XYZ, given the places of
/// those and of white in the diagram of the CIE.
fn points_to_xyz([red, green, blue, white]: [[f32; 2]; 4]) -> Matrix {
    let day = DAY;
    let stretched = |[x, y]: [f32; 2]| [x / y, 1.0, (1.0 - x - y) / y];
    let points = [red, green, blue].map(stretched);
    let plain: Matrix = std::array::from_fn(|row| points.map(|point| point[row]));
    let parts = apply(&inverse(&plain), stretched(white));
    let mut made = plain.map(|row| std::array::from_fn(|column| row[column] * parts[column]));
    let white = stretched(white);
    if white != stretched(day) {
        made = adapted(made, white, stretched(day));
    }
    made
}

/// Changes a matrix to XYZ so that one white becomes another, by the method
/// of Bradford.
fn adapted(matrix: Matrix, from: [f32; 3], to: [f32; 3]) -> Matrix {
    let cones = [
        [0.8951, 0.2664, -0.1614],
        [-0.7502, 1.7135, 0.0367],
        [0.0389, -0.0685, 1.0296],
    ];
    let back = inverse(&cones);
    let (old, new) = (apply(&cones, from), apply(&cones, to));
    let columns: Matrix = std::array::from_fn(|column| {
        let seen = apply(&cones, matrix.map(|row| row[column]));
        apply(
            &back,
            std::array::from_fn(|cone| seen[cone] * new[cone] / old[cone]),
        )
    });
    std::array::from_fn(|row| columns.map(|column| column[row]))
}

/// Returns the light a number of a transfer stands for, where 1 is white.
/// The light of [`Transfer::Scene`] still has to be made that of a display.
fn light_of(transfer: u8, value: f32) -> f32 {
    match transfer {
        4 => value.powf(2.2),
        5 => value.powf(2.8),
        7 => {
            if value < 0.0913 {
                value / 4.0
            } else {
                ((value + 0.1115) / 1.1115).powf(1.0 / 0.45)
            }
        }
        8 => value,
        9 if value > 0.0 => 10f32.powf(2.0 * (value - 1.0)),
        10 if value > 0.0 => 10f32.powf(2.5 * (value - 1.0)),
        16 => {
            let root = value.powf(32.0 / 2523.0);
            let above = (root - 3424.0 / 4096.0).max(0.0);
            let below = 2413.0 / 128.0 - 2392.0 / 128.0 * root;
            (above / below).powf(16384.0 / 2610.0) * 10000.0 / WHITE
        }
        17 => value.powf(2.6) * 52.37 / 48.0,
        18 if value <= 0.5 => value * value / 3.0,
        18 => (((value - 0.559_910_7) / 0.178_832_77).exp() + 0.284_668_92) / 12.0,
        _ if value <= 0.04045 => value / 12.92,
        _ => ((value + 0.055) / 1.055).powf(2.4),
    }
}

/// Raises a number from 0 on to a power in the way Skia does, whose small
/// errors decide how some bytes are rounded.
#[inline(always)]
fn raised(value: f32, power: f32) -> f32 {
    if value == 0.0 || value == 1.0 {
        return value;
    }
    let bits = value.to_bits();
    let part = f32::from_bits(bits & 0x7f_ffff | 0x3f00_0000);
    let log = bits as f32 / 8_388_608.0
        - 124.225_52
        - 1.498_030_3 * part
        - 1.725_88 / (0.352_088_7 + part);
    let whole = log * power;
    let part = whole - whole.floor();
    let bits = whole + 121.274_06 - 1.490_129_1 * part + 27.728_024 / (4.842_525_5 - part);
    f32::from_bits((bits.clamp(0.0, 255.0) * 8_388_608.0).round_ties_even() as u32)
}

/// Returns the byte of sRGB for light, as Skia does.
#[inline(always)]
fn byte_of_light(light: f32) -> u8 {
    let number = if light <= 0.003_130_8 {
        light.max(0.0) * 12.92
    } else {
        raised(light * 1.137_286_3, 1.0 / 2.4) - 0.054_979_563
    };
    (number.min(1.0) * 255.0 + 0.5) as u8
}

/// The matrix from sRGB to XYZ for white paper.
const SRGB_ON_PAPER: Matrix = [
    [0.436_065_67, 0.385_147_1, 0.143_066_4],
    [0.222_488_4, 0.716_873_17, 0.060_607_91],
    [0.013_916_016, 0.097_076_416, 0.714_096_07],
];

/// How many steps the table from light to sRGB has.
const STEPS: usize = 1 << 14;

/// Returns the bytes of sRGB for light from 0 to 1, spaced by the square
/// root.
fn bytes_of_light() -> Vec<u8> {
    let bytes = (0..=STEPS).map(|at| {
        let light = (at as f32 / STEPS as f32).powi(2);
        let value = if light <= 0.003_130_8 {
            light * 12.92
        } else {
            1.055 * light.powf(1.0 / 2.4) - 0.055
        };
        (value * 255.0).round() as u8
    });
    bytes.collect()
}

/// A curve that brings bright light to what a common display shows, after the
/// reference white tone mapping of SMPTE ST 2094-50.
struct Curve {
    /// The brightest light there is.
    most: f32,
    /// What white becomes.
    white: f32,
    /// The factors of the squares of both axes behind white.
    squares: [f32; 2],
    /// The factors of both axes behind white.
    slopes: [f32; 2],
}

impl Curve {
    /// Makes the curve for the brightest light, in candela per square metre.
    fn new(brightest: f32) -> Curve {
        let most = (brightest / WHITE).max(1.0);
        let part = (most.log2() / (BRIGHTEST / WHITE).log2()).min(1.0);
        let white = 1.0 - 0.5 * part;
        let middle = [0.35 + 0.65 / white, 0.35 * white + 0.65];
        Curve {
            most,
            white,
            squares: [1.0 - 2.0 * middle[0] + most, white - 2.0 * middle[1] + 1.0],
            slopes: [2.0 * (middle[0] - 1.0), 2.0 * (middle[1] - white)],
        }
    }

    /// Returns by what light has to be multiplied, given the most of red,
    /// green and blue.
    fn factor(&self, light: f32) -> f32 {
        if light <= 1.0 {
            return self.white;
        }
        if light >= self.most {
            return 1.0 / light;
        }
        let ([square, _], [slope, _]) = (self.squares, self.slopes);
        let under = slope * slope + 4.0 * square * (light - 1.0);
        let at = 2.0 * (light - 1.0) / (slope + under.max(0.0).sqrt());
        (self.white + at * (self.slopes[1] + at * self.squares[1])) / light
    }
}

/// What lights need besides a matrix before a common display shows them.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Glow {
    /// Nothing.
    None,
    /// To be brought into the range of a display.
    Display,
    /// To be made the light of a display first, as they are that of a scene.
    Scene,
}

/// What says how the numbers of a still picture are to be shown.
#[derive(Clone, Copy, Debug)]
pub enum Colours<'a> {
    /// The primaries and the transfer, numbered as in ISO/IEC 23091-2.
    Numbered(u8, u8),
    /// An ICC profile.
    Profile(&'a [u8]),
    /// The power of numbers that gives light, and the places of red, green,
    /// blue and white in the diagram of the CIE.
    Power(f32, [[f32; 2]; 4]),
}

impl Colours<'_> {
    /// The colours of sRGB.
    pub const SRGB: Colours<'static> = Colours::Numbered(1, 13);

    /// Returns the colours of numbers that mean something, or nothing if they
    /// are those of sRGB anyway. Chrome looks at neither primaries nor transfer
    /// if it does not know the matrix.
    pub fn of(meaning: Meaning) -> Option<Colours<'static>> {
        let Meaning {
            primaries,
            transfer,
            matrix,
            is_full: _,
        } = meaning;
        let has_transfer = matches!(transfer, 4 | 5 | 7..=10 | 16..=18);
        let is_plain = matrix >= 10 || matches!(primaries, 0..=3) && !has_transfer;
        (!is_plain).then_some(Colours::Numbered(primaries, transfer))
    }

    /// Returns the light some numbers stand for, for red, green and blue, or
    /// nothing if a profile is broken or not made of a matrix and curves.
    fn lights(self, numbers: &[f32]) -> Option<[Vec<f32>; 3]> {
        let same = |light: &dyn Fn(f32) -> f32| {
            let own: Vec<f32> = numbers.iter().map(|value| light(*value)).collect();
            Some([own.clone(), own.clone(), own])
        };
        match self {
            Colours::Numbered(_, transfer) => same(&|value| light_of(transfer, value)),
            Colours::Power(power, _) => same(&|value| raised(value, power)),
            Colours::Profile(profile) => {
                let mut lights = [const { Vec::new() }; 3];
                for (lights, name) in lights.iter_mut().zip([b"rTRC", b"gTRC", b"bTRC"]) {
                    let own = profile.get(find_in_profile(profile, name)?..)?;
                    *lights = curve_of_profile(own, numbers)?;
                }
                Some(lights)
            }
        }
    }

    /// Returns the matrix that leads from light of the picture to that of other
    /// primaries, or nothing if a profile has none.
    fn matrix(self, primaries: u8) -> Option<Matrix> {
        let goal = to_xyz(primaries);
        let day = [0.3127 / 0.329, 1.0, 0.3583 / 0.329];
        let paper = [0.9642, 1.0, 0.8249];
        let on_paper = || match primaries {
            1 => SRGB_ON_PAPER,
            _ => adapted(goal, day, paper),
        };
        let made = match self {
            Colours::Numbered(own, _) => product(&inverse(&goal), &to_xyz(own)),
            Colours::Power(_, points) => {
                let own = adapted(points_to_xyz(points), day, [0.96422, 1.0, 0.82521]);
                product(&inverse(&on_paper()), &own)
            }
            Colours::Profile(profile) => {
                if profile.get(16..20)? != b"RGB " {
                    return None;
                }
                let part = |at: usize| Some(word_of(profile, at)? as i32 as f32 / 65536.0);
                let mut columns = [[0.0; 3]; 3];
                for (column, name) in columns.iter_mut().zip([b"rXYZ", b"gXYZ", b"bXYZ"]) {
                    let at = find_in_profile(profile, name)?;
                    *column = [part(at + 8)?, part(at + 12)?, part(at + 16)?];
                }
                let own: Matrix = std::array::from_fn(|row| columns.map(|column| column[row]));
                product(&inverse(&on_paper()), &own)
            }
        };
        let is_finite = made.as_flattened().iter().all(|part| part.is_finite());
        is_finite.then_some(made)
    }

    /// Returns what lights need besides a matrix.
    fn glow(self) -> Glow {
        match self {
            Colours::Numbered(_, 16) => Glow::Display,
            Colours::Numbered(_, 18) => Glow::Scene,
            _ => Glow::None,
        }
    }
}

/// Reads four bytes of an ICC profile.
fn word_of(profile: &[u8], at: usize) -> Option<u32> {
    let bytes = profile.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes(bytes.try_into().ok()?))
}

/// Returns where a part of an ICC profile starts.
fn find_in_profile(profile: &[u8], name: &[u8; 4]) -> Option<usize> {
    let count = word_of(profile, 128)?.min(200) as usize;
    let mut entries = (0..count).map(|at| 132 + at * 12);
    let entry = entries.find(|at| profile.get(*at..at + 4) == Some(name))?;
    Some(word_of(profile, entry + 4)? as usize)
}

/// Returns by what the light of a scene in BT.2020 is multiplied to be that of
/// a display.
#[inline(always)]
fn scene_factor(light: [f32; 3]) -> f32 {
    let whole = 0.2627 * light[0] + 0.678 * light[1] + 0.0593 * light[2];
    whole.powf(0.2) * BRIGHTEST / WHITE
}

/// Turns numbers with more than 8 bits of a still picture into those of another
/// display. Light such a display cannot show leads to numbers below 0 or above
/// 1.
pub struct Depths {
    /// The light of all numbers of 16 bits from 0 to 1, for red, green and
    /// blue.
    lights: [Vec<f32>; 3],
    /// Leads from light of the picture to that of the display.
    matrix: Matrix,
    /// Whether light is that of a scene.
    is_scene: bool,
}

impl Depths {
    /// Makes one for a display of sRGB, or of Display P3 if it `is_wide`.
    /// Returns nothing if a profile cannot be used.
    pub fn new(colours: Colours, is_wide: bool) -> Option<Depths> {
        let numbers: Vec<f32> = (0..=HALVES).map(from_half).collect();
        Some(Depths {
            matrix: colours.matrix(if is_wide { 12 } else { 1 })?,
            lights: colours.lights(&numbers)?,
            is_scene: colours.glow() == Glow::Scene,
        })
    }

    /// Returns the numbers for a colour, given as bits of 16.
    #[inline(always)]
    fn shown(&self, halves: [usize; 3]) -> [f32; 3] {
        let mut light: [f32; 3] = std::array::from_fn(|at| self.lights[at][halves[at]]);
        if self.is_scene {
            let factor = scene_factor(light);
            light = light.map(|value| value * factor);
        }
        apply(&self.matrix, light).map(|value| {
            let own = value.abs();
            let number = if own <= 0.003_130_8 {
                own * 12.92
            } else {
                1.055 * own.powf(1.0 / 2.4) - 0.055
            };
            number.copysign(value)
        })
    }
}

/// Finishes pixels from 0 to 1 with alpha that does not count in the colours:
/// they get the precision of 16 bits, as in Chrome, and are then turned into
/// those of a display if `depths` are given.
pub fn finish_deep(pixels: &mut [[f32; 4]], depths: Option<&Depths>) {
    crate::color::share(pixels, 1, |_, pixels| {
        for pixel in pixels {
            let halves = pixel.map(|value| half_below(value.clamp(0.0, 1.0)));
            *pixel = halves.map(from_half);
            if let Some(depths) = depths {
                let [red, green, blue] = depths.shown([halves[0], halves[1], halves[2]]);
                *pixel = [red, green, blue, pixel[3]];
            }
        }
    });
}

/// What the numbers of a still picture mean, and how a display of sRGB shows
/// them.
pub struct Shades {
    /// The light of the numbers from 0 to 255, for red, green and blue.
    lights: [Vec<f32>; 3],
    /// The light of the numbers from 0 to [`FINE`], if more than bytes are
    /// looked at.
    fine: Vec<f32>,
    /// Leads from light of the picture to that of sRGB.
    matrix: Matrix,
    /// Leads from light of the picture to that of BT.2020, in which it is found
    /// out how bright pixels are.
    wide: Matrix,
    /// What else is done with light.
    glow: Glow,
    /// Brings light into the range of a display.
    curve: Curve,
    /// The bytes of sRGB for light, see [`bytes_of_light`].
    bytes: Vec<u8>,
}

/// Returns the numbers from 0 to 1 that `most` steps apart lead to.
fn numbers_to(most: usize) -> Vec<f32> {
    let steps = 0..=most;
    steps.map(|value| value as f32 / most as f32).collect()
}

/// The largest number of colours that are finer than bytes.
const FINE: usize = 4095;

impl Shades {
    /// Makes the shades of numbers that mean something, or nothing if they
    /// are those of sRGB anyway. `brightest` is the light of the brightest
    /// pixel in candela per square metre, if the picture tells.
    pub fn of(meaning: Meaning, brightest: Option<f32>) -> Option<Shades> {
        let colours = Colours::of(meaning)?;
        let mut made = Shades::new(colours, brightest.unwrap_or(BRIGHTEST))?;
        made.wide = colours.matrix(9)?;
        if made.glow != Glow::None {
            let [fine, ..] = colours.lights(&numbers_to(FINE))?;
            made.fine = fine;
        }
        Some(made)
    }

    /// Reads the shades of an ICC profile made of a matrix and curves.
    /// Returns nothing for others and those that are broken.
    pub fn of_profile(profile: &[u8]) -> Option<Shades> {
        Shades::of_samples(Colours::Profile(profile), 255)
    }

    /// Makes the shades of samples from 0 to `most`. Returns nothing if a profile
    /// is broken or not made of a matrix and curves.
    pub fn of_samples(colours: Colours, most: u16) -> Option<Shades> {
        let mut made = Shades::new(colours, BRIGHTEST)?;
        if most != 255 {
            made.lights = colours.lights(&numbers_to(most.into()))?;
        }
        if made.glow != Glow::None {
            made.wide = colours.matrix(9)?;
        }
        Some(made)
    }

    /// Returns red, green and blue of sRGB for three samples.
    pub fn shown_samples(&self, samples: [u16; 3]) -> [u8; 3] {
        let light = |at: usize| self.lights[at][usize::from(samples[at])];
        let [red, green, blue, _] = self.shown(std::array::from_fn(light));
        [red, green, blue]
    }

    /// Makes the shades of colours that are only looked at as bytes.
    fn new(colours: Colours, brightest: f32) -> Option<Shades> {
        Some(Shades {
            matrix: colours.matrix(1)?,
            lights: colours.lights(&numbers_to(255))?,
            fine: Vec::new(),
            wide: [[0.0; 3]; 3],
            glow: colours.glow(),
            curve: Curve::new(brightest),
            bytes: bytes_of_light(),
        })
    }

    /// Reports whether there may be more light than common displays show.
    pub(crate) fn is_bright(&self) -> bool {
        self.glow != Glow::None
    }

    /// Returns the bytes of sRGB for the light of a pixel.
    #[inline(always)]
    fn shown(&self, mut light: [f32; 3]) -> [u8; 4] {
        if self.glow == Glow::Scene {
            let factor = scene_factor(light);
            light = light.map(|value| value * factor);
        }
        if self.glow != Glow::None {
            let [red, green, blue] = apply(&self.wide, light);
            let factor = self.curve.factor(red.max(green).max(blue));
            light = light.map(|value| value * factor);
        }
        let light = apply(&self.matrix, light);
        let [red, green, blue] = if self.glow == Glow::None {
            light.map(byte_of_light)
        } else {
            light.map(|value| {
                let at = value.clamp(0.0, 1.0).sqrt() * STEPS as f32;
                self.bytes[(at + 0.5) as usize]
            })
        };
        [red, green, blue, 255]
    }

    /// Turns opaque pixels into those of sRGB.
    #[inline(always)]
    pub(crate) fn show(&self, pixels: &mut [[u8; 4]]) {
        for pixel in pixels {
            *pixel = self.shown(std::array::from_fn(|at| {
                self.lights[at][usize::from(pixel[at])]
            }));
        }
    }

    /// Turns numbers from 0 to 1 into pixels of sRGB.
    #[inline(always)]
    pub(crate) fn show_numbers(&self, numbers: &[[f32; 3]], out: &mut [[u8; 4]]) {
        for (out, numbers) in out.iter_mut().zip(numbers) {
            *out = self.shown(std::array::from_fn(|at| {
                let lights = if self.fine.is_empty() {
                    &self.lights[at]
                } else {
                    &self.fine
                };
                lights[(numbers[at] * (lights.len() - 1) as f32 + 0.5) as usize]
            }));
        }
    }
}

/// Returns the light a curve of an ICC profile gives numbers.
fn curve_of_profile(data: &[u8], numbers: &[f32]) -> Option<Vec<f32>> {
    let half = |at: usize| {
        let bytes = data.get(at..at + 2)?;
        Some(u16::from_be_bytes([bytes[0], bytes[1]]))
    };
    let long = |at: usize| Some(u32::from(half(at)?) << 16 | u32::from(half(at + 2)?));
    let values = numbers.iter().copied();
    match data.get(..4)? {
        b"curv" => {
            let count = long(8)? as usize;
            if count == 0 {
                return Some(values.collect());
            }
            if count == 1 {
                let power = f32::from(half(12)?) / 256.0;
                return Some(values.map(|value| raised(value, power)).collect());
            }
            let table = data.get(12..count.checked_mul(2)?.checked_add(12)?)?;
            let entry = |at: usize| {
                let at = at.min(count - 1) * 2;
                f32::from(u16::from_be_bytes([table[at], table[at + 1]])) / 65535.0
            };
            let blend = |value: f32| {
                let place = value * (count - 1) as f32;
                let part = place.fract();
                entry(place as usize) * (1.0 - part) + entry(place as usize + 1) * part
            };
            Some(values.map(blend).collect())
        }
        b"para" => {
            let kind = half(8)?;
            let count = *[1, 3, 4, 5, 7].get(usize::from(kind))?;
            let mut given = [0.0; 7];
            for (at, value) in given[..count].iter_mut().enumerate() {
                *value = long(12 + at * 4)? as i32 as f32 / 65536.0;
            }
            let [power, a, b, c, d, e, f] = given;
            let (a, b, c, d, e, f) = match kind {
                0 => (1.0, 0.0, 0.0, 0.0, 0.0, 0.0),
                1 => (a, b, 0.0, -b / a, 0.0, 0.0),
                2 => (a, b, 0.0, -b / a, c, c),
                3 => (a, b, c, d, 0.0, 0.0),
                _ => (a, b, c, d, e, f),
            };
            let light = |value: f32| {
                let light = if value >= d {
                    raised((a * value + b).max(0.0), power) + e
                } else {
                    c * value + f
                };
                if light.is_finite() {
                    light.clamp(0.0, 1.0)
                } else {
                    0.0
                }
            };
            Some(values.map(light).collect())
        }
        _ => None,
    }
}
