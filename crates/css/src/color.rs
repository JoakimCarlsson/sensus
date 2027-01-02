//! Colours.

use crate::calc;
use crate::names::{COLORS, SYSTEM};
use crate::parse::{Input, numeric_word};
use crate::style::Basis;
use crate::token::Token;
use crate::value::{Unit, Value, write_number};
use crate::word::Word;
use std::cell::Cell;
use std::fmt::Write;

/// A colour of sRGB with 8 bits each for red, green, blue and opacity.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub struct Rgba(pub [u8; 4]);

impl Rgba {
    /// No colour.
    pub const CLEAR: Rgba = Rgba([0; 4]);
    /// Black.
    pub const BLACK: Rgba = Rgba([0, 0, 0, 255]);
    /// White.
    pub const WHITE: Rgba = Rgba([255; 4]);

    /// Returns an opaque colour from a number such as `0xff0000`.
    pub fn opaque(number: u32) -> Rgba {
        let [_, red, green, blue] = number.to_be_bytes();
        Rgba([red, green, blue, 255])
    }

    /// Writes the colour.
    pub fn write(self, out: &mut String) {
        let [red, green, blue, alpha] = self.0;
        if alpha == 255 {
            let _ = write!(out, "rgb({red}, {green}, {blue})");
            return;
        }
        let _ = write!(out, "rgba({red}, {green}, {blue}, ");
        write_number(out, short_alpha(alpha));
        out.push(')');
    }
}

/// Returns the shortest number that gives an opacity.
fn short_alpha(alpha: u8) -> f64 {
    let exact = f64::from(alpha) / 255.0;
    let short = (exact * 100.0).round() / 100.0;
    if (short * 255.0).round() as u8 == alpha {
        short
    } else {
        (exact * 1000.0).round() / 1000.0
    }
}

/// The spaces colours are described in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[allow(missing_docs)]
pub enum Space {
    Srgb,
    SrgbLinear,
    DisplayP3,
    DisplayP3Linear,
    A98,
    ProPhoto,
    Rec2020,
    Rec2100Pq,
    Rec2100Hlg,
    Rec2100Linear,
    XyzD50,
    XyzD65,
    Lab,
    Lch,
    Oklab,
    Oklch,
    Hsl,
    Hwb,
}

impl Space {
    /// Returns the space with a name.
    pub fn named(word: Word) -> Option<Space> {
        Some(match word {
            Word::SRGB => Space::Srgb,
            Word::SRGB_LINEAR => Space::SrgbLinear,
            Word::DISPLAY_P3 => Space::DisplayP3,
            Word::DISPLAY_P3_LINEAR => Space::DisplayP3Linear,
            Word::A98_RGB => Space::A98,
            Word::PROPHOTO_RGB => Space::ProPhoto,
            Word::REC2020 => Space::Rec2020,
            Word::REC2100_PQ => Space::Rec2100Pq,
            Word::REC2100_HLG => Space::Rec2100Hlg,
            Word::REC2100_LINEAR => Space::Rec2100Linear,
            Word::XYZ_D50 => Space::XyzD50,
            Word::XYZ | Word::XYZ_D65 => Space::XyzD65,
            Word::LAB => Space::Lab,
            Word::LCH => Space::Lch,
            Word::OKLAB => Space::Oklab,
            Word::OKLCH => Space::Oklch,
            Word::HSL => Space::Hsl,
            Word::HWB => Space::Hwb,
            _ => return None,
        })
    }

    /// Returns the name.
    fn name(self) -> &'static str {
        match self {
            Space::Srgb => "srgb",
            Space::SrgbLinear => "srgb-linear",
            Space::DisplayP3 => "display-p3",
            Space::DisplayP3Linear => "display-p3-linear",
            Space::A98 => "a98-rgb",
            Space::ProPhoto => "prophoto-rgb",
            Space::Rec2020 => "rec2020",
            Space::Rec2100Pq => "rec2100-pq",
            Space::Rec2100Hlg => "rec2100-hlg",
            Space::Rec2100Linear => "rec2100-linear",
            Space::XyzD50 => "xyz-d50",
            Space::XyzD65 => "xyz-d65",
            Space::Lab => "lab",
            Space::Lch => "lch",
            Space::Oklab => "oklab",
            Space::Oklch => "oklch",
            Space::Hsl => "hsl",
            Space::Hwb => "hwb",
        }
    }

    /// Returns the place of the part that is an angle.
    fn hue(self) -> Option<usize> {
        match self {
            Space::Lch | Space::Oklch => Some(2),
            Space::Hsl | Space::Hwb => Some(0),
            _ => None,
        }
    }

    /// Returns the names of the parts.
    fn parts(self) -> [Word; 3] {
        match self {
            Space::Lab | Space::Oklab => [Word::L, Word::A, Word::B],
            Space::Lch | Space::Oklch => [Word::L, Word::C, Word::H],
            Space::Hsl => [Word::H, Word::S, Word::L],
            Space::Hwb => [Word::H, Word::W, Word::B],
            Space::XyzD50 | Space::XyzD65 => [Word::X, Word::Y, Word::Z],
            _ => [Word::R, Word::G, Word::B],
        }
    }

    /// Returns what 100% of each part are.
    fn whole(self) -> [f64; 3] {
        match self {
            Space::Lab => [100.0, 125.0, 125.0],
            Space::Lch => [100.0, 150.0, 360.0],
            Space::Oklab => [1.0, 0.4, 0.4],
            Space::Oklch => [1.0, 0.4, 360.0],
            Space::Hsl | Space::Hwb => [360.0, 100.0, 100.0],
            _ => [1.0; 3],
        }
    }
}

/// A colour with exact parts. Missing parts are NaN.
#[derive(Clone, Copy, Debug)]
pub struct Exact {
    /// The space.
    pub space: Space,
    /// The parts.
    pub parts: [f64; 3],
    /// The opacity.
    pub alpha: f64,
}

impl PartialEq for Exact {
    /// Reports whether both are the same colour, where a missing part is only
    /// the same as another missing one.
    fn eq(&self, other: &Exact) -> bool {
        let is_same = |one: f64, other: f64| one == other || one.is_nan() && other.is_nan();
        let mut parts = self.parts.into_iter().zip(other.parts);
        self.space == other.space
            && is_same(self.alpha, other.alpha)
            && parts.all(|(one, other)| is_same(one, other))
    }
}

/// Which way angles are mixed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HueWay {
    /// The shorter one.
    Shorter,
    /// The longer one.
    Longer,
    /// Always forward.
    Increasing,
    /// Always backward.
    Decreasing,
}

/// A colour that is no plain one.
#[derive(Clone, PartialEq, Debug)]
pub enum Color {
    /// One with exact parts.
    Exact(Exact),
    /// One with exact parts that is shown as red, green and blue.
    Legacy(Exact),
    /// A colour of the system by its place in the list.
    System(usize),
    /// Colours mixed, each with its share.
    Mix(Space, HueWay, Vec<(Value, Option<Value>)>),
    /// One made from the parts of another. The last part is the opacity;
    /// whether it was written as `rgb()` comes last.
    Relative(Space, Option<Value>, Box<[Part; 4]>, bool),
    /// Another colour with another opacity.
    Alpha(Value, Part),
    /// One for light pages and one for dark ones.
    LightDark(Value, Value),
    /// Black or white, whichever is easier to see on another one.
    Contrast(Value),
}

/// A part of a colour made from another one.
#[derive(Clone, PartialEq, Debug)]
pub enum Part {
    /// It is missing.
    None,
    /// A part of the other colour.
    Name(Word),
    /// A number, percentage or angle.
    Value(Value),
    /// It was not written.
    Default,
}

/// Multiplies a matrix with a vector.
fn multiply(matrix: &[[f64; 3]; 3], vector: [f64; 3]) -> [f64; 3] {
    matrix.map(|row| row[0] * vector[0] + row[1] * vector[1] + row[2] * vector[2])
}

/// sRGB to XYZ.
const SRGB_XYZ: [[f64; 3]; 3] = [
    [506752.0 / 1228815.0, 87881.0 / 245763.0, 12673.0 / 70218.0],
    [87098.0 / 409605.0, 175762.0 / 245763.0, 12673.0 / 175545.0],
    [7918.0 / 409605.0, 87881.0 / 737289.0, 1001167.0 / 1053270.0],
];
/// XYZ to sRGB.
const XYZ_SRGB: [[f64; 3]; 3] = [
    [12831.0 / 3959.0, -329.0 / 214.0, -1974.0 / 3959.0],
    [
        -851781.0 / 878810.0,
        1648619.0 / 878810.0,
        36519.0 / 878810.0,
    ],
    [705.0 / 12673.0, -2585.0 / 12673.0, 705.0 / 667.0],
];
/// Display P3 to XYZ.
const P3_XYZ: [[f64; 3]; 3] = [
    [
        608311.0 / 1250200.0,
        189793.0 / 714400.0,
        198249.0 / 1000160.0,
    ],
    [
        35783.0 / 156275.0,
        247089.0 / 357200.0,
        198249.0 / 2500400.0,
    ],
    [0.0, 32229.0 / 714400.0, 5220557.0 / 5000800.0],
];
/// XYZ to Display P3.
const XYZ_P3: [[f64; 3]; 3] = [
    [
        446124.0 / 178915.0,
        -333277.0 / 357830.0,
        -72051.0 / 178915.0,
    ],
    [-14852.0 / 17905.0, 63121.0 / 35810.0, 423.0 / 17905.0],
    [11844.0 / 330415.0, -50337.0 / 660830.0, 316169.0 / 330415.0],
];
/// Adobe RGB to XYZ.
const A98_XYZ: [[f64; 3]; 3] = [
    [
        573536.0 / 994567.0,
        263643.0 / 1420810.0,
        187206.0 / 994567.0,
    ],
    [
        591459.0 / 1989134.0,
        6239551.0 / 9945670.0,
        374412.0 / 4972835.0,
    ],
    [
        53769.0 / 1989134.0,
        351524.0 / 4972835.0,
        4929758.0 / 4972835.0,
    ],
];
/// XYZ to Adobe RGB.
const XYZ_A98: [[f64; 3]; 3] = [
    [
        1829569.0 / 896150.0,
        -506331.0 / 896150.0,
        -308931.0 / 896150.0,
    ],
    [
        -851781.0 / 878810.0,
        1648619.0 / 878810.0,
        36519.0 / 878810.0,
    ],
    [
        16779.0 / 1248040.0,
        -147721.0 / 1248040.0,
        1266979.0 / 1248040.0,
    ],
];
/// ProPhoto to XYZ with a D50 white.
const PROPHOTO_XYZ: [[f64; 3]; 3] = [
    [
        0.797_760_489_672_303,
        0.135_185_837_175_740_3,
        0.031_349_349_581_524_806,
    ],
    [
        0.288_071_128_229_293_4,
        0.711_843_217_810_102_3,
        0.000_085_653_960_605_250_4,
    ],
    [0.0, 0.0, 0.825_104_602_510_460_1],
];
/// XYZ with a D50 white to ProPhoto.
const XYZ_PROPHOTO: [[f64; 3]; 3] = [
    [
        1.345_789_845_807_662_5,
        -0.255_576_885_207_635_6,
        -0.051_106_285_067_534_016,
    ],
    [
        -0.544_630_651_903_132_8,
        1.508_232_771_702_784_7,
        0.020_536_032_391_479_73,
    ],
    [0.0, 0.0, 1.211_967_545_638_945_2],
];
/// Rec. 2020 to XYZ.
const REC2020_XYZ: [[f64; 3]; 3] = [
    [
        63426534.0 / 99577255.0,
        20160776.0 / 139408157.0,
        47086771.0 / 278816314.0,
    ],
    [
        26158966.0 / 99577255.0,
        472592308.0 / 697040785.0,
        8267143.0 / 139408157.0,
    ],
    [0.0, 19567812.0 / 697040785.0, 295819943.0 / 278816314.0],
];
/// XYZ to Rec. 2020.
const XYZ_REC2020: [[f64; 3]; 3] = [
    [
        30757411.0 / 17917100.0,
        -6372589.0 / 17917100.0,
        -4539589.0 / 17917100.0,
    ],
    [
        -19765991.0 / 29648200.0,
        47925759.0 / 29648200.0,
        467509.0 / 29648200.0,
    ],
    [
        792561.0 / 44930125.0,
        -1921689.0 / 44930125.0,
        42328811.0 / 44930125.0,
    ],
];
/// XYZ with a D65 white to one with a D50 white.
const D65_D50: [[f64; 3]; 3] = [
    [
        1.047_929_792_504_472,
        0.022_946_870_601_609_652,
        -0.050_192_266_289_205_24,
    ],
    [
        0.029_627_808_776_694_24,
        0.990_434_426_753_887_8,
        -0.017_073_799_063_418_826,
    ],
    [
        -0.009_243_040_646_204_504,
        0.015_055_191_490_298_152,
        0.751_874_281_422_876_7,
    ],
];
/// XYZ with a D50 white to one with a D65 white.
const D50_D65: [[f64; 3]; 3] = [
    [
        0.955_473_421_488_075,
        -0.023_098_454_948_763_19,
        0.063_259_243_200_570_72,
    ],
    [
        -0.028_369_709_333_863_7,
        1.009_995_398_081_304_1,
        0.021_041_441_191_917_323,
    ],
    [
        0.012_314_014_864_481_998,
        -0.020_507_649_298_898_964,
        1.330_365_926_242_124,
    ],
];
/// XYZ to the cones of Oklab.
const XYZ_LMS: [[f64; 3]; 3] = [
    [
        0.819_022_437_996_703,
        0.361_906_260_052_890_4,
        -0.128_873_781_520_987_9,
    ],
    [
        0.032_983_653_932_388_5,
        0.929_286_861_586_343_4,
        0.036_144_666_350_642_4,
    ],
    [
        0.048_177_189_359_624_2,
        0.264_239_531_752_730_8,
        0.633_547_828_469_430_9,
    ],
];
/// The cones of Oklab to XYZ.
const LMS_XYZ: [[f64; 3]; 3] = [
    [
        1.226_879_875_845_924_3,
        -0.557_814_994_460_217_1,
        0.281_391_045_665_964_7,
    ],
    [
        -0.040_575_745_214_800_8,
        1.112_286_803_280_317,
        -0.071_711_058_065_516_4,
    ],
    [
        -0.076_372_936_674_660_1,
        -0.421_493_332_402_243_2,
        1.586_924_019_836_781_6,
    ],
];
/// The cones to Oklab.
const LMS_OKLAB: [[f64; 3]; 3] = [
    [
        0.210_454_268_309_314,
        0.793_617_774_702_305_4,
        -0.004_072_043_011_619_3,
    ],
    [
        1.977_998_532_431_168_4,
        -2.428_592_242_048_579_9,
        0.450_593_709_617_411,
    ],
    [
        0.025_904_042_465_547_8,
        0.782_771_712_457_529_6,
        -0.808_675_754_923_077_4,
    ],
];
/// Oklab to the cones.
const OKLAB_LMS: [[f64; 3]; 3] = [
    [1.0, 0.396_337_777_376_174_9, 0.215_803_757_309_913_64],
    [1.0, -0.105_561_345_815_658_6, -0.063_854_172_825_813_3],
    [1.0, -0.089_484_177_529_811_9, -1.291_485_548_019_409_2],
];
/// The white of D50.
const WHITE_D50: [f64; 3] = [0.3457 / 0.3585, 1.0, (1.0 - 0.3457 - 0.3585) / 0.3585];

/// The constants of the perceptual quantizer of BT.2100: the two exponents
/// and the three of the ratio.
const PQ: [f64; 5] = [
    2610.0 / 16384.0,
    2523.0 / 32.0,
    3424.0 / 4096.0,
    2413.0 / 128.0,
    2392.0 / 128.0,
];

/// The luminance in cd/m² that standard white has in high dynamic range.
const PQ_WHITE: f64 = 203.0 / 10000.0;

/// The constants `a`, `b` and `c` of the hybrid log-gamma curve of BT.2100.
const HLG: [f64; 3] = [0.178_832_77, 0.284_668_92, 0.559_910_73];

/// Returns the light of a `rec2100-pq` signal, where 1 is standard white.
fn pq_to_linear(value: f64) -> f64 {
    let [m1, m2, c1, c2, c3] = PQ;
    let root = value.abs().powf(1.0 / m2);
    let light = ((root - c1).max(0.0) / (c2 - c3 * root)).powf(1.0 / m1);
    (light / PQ_WHITE).copysign(value)
}

/// Returns the `rec2100-pq` signal of some light.
fn linear_to_pq(value: f64) -> f64 {
    let [m1, m2, c1, c2, c3] = PQ;
    let power = (value.abs() * PQ_WHITE).powf(m1);
    let signal = ((c1 + c2 * power) / (1.0 + c3 * power)).powf(m2);
    signal.copysign(value)
}

/// Returns the scene light of a hybrid log-gamma signal, up to 1.
fn hlg_scene(signal: f64) -> f64 {
    let [a, b, c] = HLG;
    if signal <= 0.5 {
        signal * signal / 3.0
    } else {
        (((signal - c) / a).exp() + b) / 12.0
    }
}

/// Returns the light of a `rec2100-hlg` signal. A signal of 0.75 is standard
/// white, which is 1.
fn hlg_to_linear(value: f64) -> f64 {
    (hlg_scene(value.abs()) / hlg_scene(0.75)).copysign(value)
}

/// Returns the `rec2100-hlg` signal of some light.
fn linear_to_hlg(value: f64) -> f64 {
    let [a, b, c] = HLG;
    let scene = value.abs() * hlg_scene(0.75);
    let signal = if scene <= 1.0 / 12.0 {
        (3.0 * scene).sqrt()
    } else {
        a * (12.0 * scene - b).ln() + c
    };
    signal.copysign(value)
}

/// Removes the curve of sRGB.
pub fn to_linear(value: f64) -> f64 {
    let size = value.abs();
    let linear = if size <= 0.04045 {
        size / 12.92
    } else {
        ((size + 0.055) / 1.055).powf(2.4)
    };
    linear.copysign(value)
}

/// Adds the curve of sRGB.
pub fn from_linear(value: f64) -> f64 {
    let size = value.abs();
    let curved = if size > 0.003_130_8 {
        1.055 * size.powf(1.0 / 2.4) - 0.055
    } else {
        12.92 * size
    };
    curved.copysign(value)
}

/// Returns a value of a hue for `hsl()`.
fn hsl_part(hue: f64, saturation: f64, light: f64, shift: f64) -> f64 {
    let place = (shift + hue / 30.0).rem_euclid(12.0);
    let amount = saturation * light.min(1.0 - light);
    light - amount * (place - 3.0).min(9.0 - place).clamp(-1.0, 1.0)
}

/// Returns red, green and blue of hue, saturation and lightness.
fn hsl_to_rgb([hue, saturation, light]: [f64; 3]) -> [f64; 3] {
    let (saturation, light) = (saturation / 100.0, light / 100.0);
    [0.0, 8.0, 4.0].map(|shift| hsl_part(hue, saturation, light, shift))
}

/// How far apart red, green and blue are at most for grey.
const NO_SPREAD: f64 = 1.05e-5;

/// Returns the hue of red, green and blue, or NaN for grey.
fn hue_of([red, green, blue]: [f64; 3]) -> f64 {
    let most = red.max(green).max(blue);
    let spread = most - red.min(green).min(blue);
    let sixth = if spread.abs() <= NO_SPREAD {
        f64::NAN
    } else if most == red {
        (green - blue) / spread + if green < blue { 6.0 } else { 0.0 }
    } else if most == green {
        (blue - red) / spread + 2.0
    } else {
        (red - green) / spread + 4.0
    };
    60.0 * sixth
}

/// Returns hue, saturation and lightness of red, green and blue.
fn rgb_to_hsl([red, green, blue]: [f64; 3]) -> [f64; 3] {
    let (most, least) = (red.max(green).max(blue), red.min(green).min(blue));
    let light = f64::midpoint(most, least);
    let spread = most - least;
    let mut hue = hue_of([red, green, blue]);
    let mut saturation = if spread.abs() <= NO_SPREAD || light == 0.0 || light == 1.0 {
        0.0
    } else {
        (most - light) / light.min(1.0 - light)
    };
    if saturation < 0.0 {
        hue += 180.0;
        saturation = saturation.abs();
    }
    if hue >= 360.0 {
        hue -= 360.0;
    }
    [hue, saturation * 100.0, light * 100.0]
}

/// Turns coordinates into a length and an angle.
fn to_polar([light, a, b]: [f64; 3], least: f64) -> [f64; 3] {
    let chroma = a.hypot(b);
    let hue = b.atan2(a).to_degrees();
    let hue = if chroma <= least {
        f64::NAN
    } else {
        hue.rem_euclid(360.0)
    };
    [light, chroma, hue]
}

/// Turns a length and an angle into coordinates.
fn from_polar([light, chroma, hue]: [f64; 3]) -> [f64; 3] {
    let (sine, cosine) = hue.to_radians().sin_cos();
    [light, chroma * cosine, chroma * sine]
}

impl Exact {
    /// Returns the parts with zeros for missing ones.
    fn filled(&self) -> [f64; 3] {
        self.parts
            .map(|part| if part.is_nan() { 0.0 } else { part })
    }

    /// Returns the opacity, 0 if it is missing.
    fn filled_alpha(&self) -> f64 {
        if self.alpha.is_nan() { 0.0 } else { self.alpha }
    }

    /// Returns XYZ with a D65 white.
    fn to_xyz(self) -> [f64; 3] {
        let parts = self.filled();
        match self.space {
            Space::Srgb => multiply(&SRGB_XYZ, parts.map(to_linear)),
            Space::SrgbLinear => multiply(&SRGB_XYZ, parts),
            Space::Hsl => multiply(&SRGB_XYZ, hsl_to_rgb(parts).map(to_linear)),
            Space::Hwb => {
                let [hue, white, black] = [parts[0], parts[1] / 100.0, parts[2] / 100.0];
                let rgb = if white + black >= 1.0 {
                    [white / (white + black); 3]
                } else {
                    hsl_to_rgb([hue, 100.0, 50.0]).map(|part| part * (1.0 - white - black) + white)
                };
                multiply(&SRGB_XYZ, rgb.map(to_linear))
            }
            Space::DisplayP3 => multiply(&P3_XYZ, parts.map(to_linear)),
            Space::DisplayP3Linear => multiply(&P3_XYZ, parts),
            Space::A98 => {
                let linear = parts.map(|part| part.abs().powf(563.0 / 256.0).copysign(part));
                multiply(&A98_XYZ, linear)
            }
            Space::ProPhoto => {
                let linear = parts.map(|part| {
                    let size = part.abs();
                    let linear = if size <= 16.0 / 512.0 {
                        size / 16.0
                    } else {
                        size.powf(1.8)
                    };
                    linear.copysign(part)
                });
                multiply(&D50_D65, multiply(&PROPHOTO_XYZ, linear))
            }
            Space::Rec2020 => {
                let linear = parts.map(|part| part.abs().powf(2.4).copysign(part));
                multiply(&REC2020_XYZ, linear)
            }
            Space::Rec2100Pq => multiply(&REC2020_XYZ, parts.map(pq_to_linear)),
            Space::Rec2100Hlg => multiply(&REC2020_XYZ, parts.map(hlg_to_linear)),
            Space::Rec2100Linear => multiply(&REC2020_XYZ, parts),
            Space::XyzD50 => multiply(&D50_D65, parts),
            Space::XyzD65 => parts,
            Space::Lab | Space::Lch => {
                let [light, a, b] = if self.space == Space::Lch {
                    from_polar(parts)
                } else {
                    parts
                };
                let (kappa, epsilon) = (24389.0 / 27.0, 216.0 / 24389.0);
                let middle = (light + 16.0) / 116.0;
                let (first, last) = (a / 500.0 + middle, middle - b / 200.0);
                let cube = |value: f64| {
                    if value.powi(3) > epsilon {
                        value.powi(3)
                    } else {
                        (116.0 * value - 16.0) / kappa
                    }
                };
                let height = if light > kappa * epsilon {
                    middle.powi(3)
                } else {
                    light / kappa
                };
                let xyz = [
                    cube(first) * WHITE_D50[0],
                    height * WHITE_D50[1],
                    cube(last) * WHITE_D50[2],
                ];
                multiply(&D50_D65, xyz)
            }
            Space::Oklab | Space::Oklch => {
                let lab = if self.space == Space::Oklch {
                    from_polar(parts)
                } else {
                    parts
                };
                let cones = multiply(&OKLAB_LMS, lab).map(|cone| cone.powi(3));
                multiply(&LMS_XYZ, cones)
            }
        }
    }

    /// Returns the parts in a space of XYZ with a D65 white.
    fn from_xyz(xyz: [f64; 3], space: Space) -> [f64; 3] {
        let srgb = || multiply(&XYZ_SRGB, xyz).map(from_linear);
        match space {
            Space::Srgb => srgb(),
            Space::SrgbLinear => multiply(&XYZ_SRGB, xyz),
            Space::Hsl => rgb_to_hsl(srgb()),
            Space::Hwb => {
                let rgb = srgb();
                let hue = hue_of(rgb);
                let white = rgb[0].min(rgb[1]).min(rgb[2]);
                let black = 1.0 - rgb[0].max(rgb[1]).max(rgb[2]);
                let hue = if white + black >= 0.999_99 {
                    f64::NAN
                } else {
                    hue
                };
                [hue, white * 100.0, black * 100.0]
            }
            Space::DisplayP3 => multiply(&XYZ_P3, xyz).map(from_linear),
            Space::DisplayP3Linear => multiply(&XYZ_P3, xyz),
            Space::A98 => {
                let linear = multiply(&XYZ_A98, xyz);
                linear.map(|part| part.abs().powf(256.0 / 563.0).copysign(part))
            }
            Space::ProPhoto => multiply(&XYZ_PROPHOTO, multiply(&D65_D50, xyz)).map(|part| {
                let size = part.abs();
                let curved = if size >= 1.0 / 512.0 {
                    size.powf(1.0 / 1.8)
                } else {
                    16.0 * size
                };
                curved.copysign(part)
            }),
            Space::Rec2020 => {
                let linear = multiply(&XYZ_REC2020, xyz);
                linear.map(|part| part.abs().powf(1.0 / 2.4).copysign(part))
            }
            Space::Rec2100Pq => multiply(&XYZ_REC2020, xyz).map(linear_to_pq),
            Space::Rec2100Hlg => multiply(&XYZ_REC2020, xyz).map(linear_to_hlg),
            Space::Rec2100Linear => multiply(&XYZ_REC2020, xyz),
            Space::XyzD50 => multiply(&D65_D50, xyz),
            Space::XyzD65 => xyz,
            Space::Lab | Space::Lch => {
                let (kappa, epsilon) = (24389.0 / 27.0, 216.0 / 24389.0);
                let xyz = multiply(&D65_D50, xyz);
                let root = |at: usize| {
                    let value = xyz[at] / WHITE_D50[at];
                    if value > epsilon {
                        value.cbrt()
                    } else {
                        (kappa * value + 16.0) / 116.0
                    }
                };
                let (first, middle, last) = (root(0), root(1), root(2));
                let lab = [
                    116.0 * middle - 16.0,
                    500.0 * (first - middle),
                    200.0 * (middle - last),
                ];
                if space == Space::Lch {
                    to_polar(lab, 0.0015)
                } else {
                    lab
                }
            }
            Space::Oklab | Space::Oklch => {
                let cones = multiply(&XYZ_LMS, xyz).map(f64::cbrt);
                let lab = multiply(&LMS_OKLAB, cones);
                if space == Space::Oklch {
                    to_polar(lab, 0.000_004)
                } else {
                    lab
                }
            }
        }
    }

    /// Returns the same colour in another space.
    #[must_use]
    pub fn to(self, space: Space) -> Exact {
        if self.space == space {
            return self;
        }
        Exact {
            space,
            parts: Exact::from_xyz(self.to_xyz(), space),
            alpha: self.alpha,
        }
    }

    /// Returns the nearest colour with 8 bits for each part.
    pub fn to_rgba(self) -> Rgba {
        let [red, green, blue] = self.to(Space::Srgb).filled();
        let byte = |part: f64| (part * 255.0 + 1e-6).round().clamp(0.0, 255.0) as u8;
        Rgba([
            byte(red),
            byte(green),
            byte(blue),
            byte(self.filled_alpha()),
        ])
    }

    /// Writes the colour.
    fn write(&self, out: &mut String) {
        let is_plain = matches!(
            self.space,
            Space::Lab | Space::Lch | Space::Oklab | Space::Oklch | Space::Hsl | Space::Hwb
        );
        if is_plain {
            let _ = write!(out, "{}(", self.space.name());
        } else {
            let _ = write!(out, "color({} ", self.space.name());
        }
        for (at, part) in self.parts.iter().enumerate() {
            if at > 0 {
                out.push(' ');
            }
            write_part(out, *part);
            let is_share = at > 0 && matches!(self.space, Space::Hsl | Space::Hwb);
            if is_share && !part.is_nan() {
                out.push('%');
            }
        }
        if self.alpha != 1.0 {
            out.push_str(" / ");
            write_part(out, self.alpha);
        }
        out.push(')');
    }
}

/// Writes a part that can be missing.
fn write_part(out: &mut String, part: f64) {
    if part.is_nan() {
        out.push_str("none");
    } else {
        write_number(out, part);
    }
}

impl From<Rgba> for Exact {
    fn from(color: Rgba) -> Self {
        let [red, green, blue, alpha] = color.0.map(|part| f64::from(part) / 255.0);
        let short = (alpha * 100.0).round() / 100.0;
        let is_short = (short * 255.0 + 1e-6).round() == (alpha * 255.0).round();
        let alpha = if is_short { short } else { alpha };
        Exact {
            space: Space::Srgb,
            parts: [red, green, blue],
            alpha,
        }
    }
}

/// Moves two angles so that they are mixed the way that is wanted.
fn fix_hues(one: f64, other: f64, way: HueWay) -> (f64, f64) {
    let gap = other - one;
    match way {
        HueWay::Shorter if gap > 180.0 => (one + 360.0, other),
        HueWay::Shorter if gap < -180.0 => (one, other + 360.0),
        HueWay::Longer if (0.0..180.0).contains(&gap) && gap > 0.0 => (one + 360.0, other),
        HueWay::Longer if gap > -180.0 && gap <= 0.0 => (one, other + 360.0),
        HueWay::Increasing if gap < 0.0 => (one, other + 360.0),
        HueWay::Decreasing if gap > 0.0 => (one + 360.0, other),
        _ => (one, other),
    }
}

/// Returns the kind of a part, for parts that are missing in both spaces.
fn part_kind(space: Space, at: usize) -> u8 {
    match (space, at) {
        (Space::Lab | Space::Oklab, 1) => 10,
        (Space::Lab | Space::Oklab, 2) => 11,
        (Space::Lab | Space::Oklab | Space::Lch | Space::Oklch, 0) | (Space::Hsl, 2) => 1,
        (Space::Lch | Space::Oklch, 1) | (Space::Hsl, 1) => 2,
        (Space::Lch | Space::Oklch, 2) | (Space::Hsl | Space::Hwb, 0) => 3,
        (Space::Hwb, at) => 20 + at as u8,
        (_, at) => 30 + at as u8,
    }
}

/// Returns the two parts that make a colour differ from grey.
fn tint_of(space: Space) -> Option<[usize; 2]> {
    match space {
        Space::Lab | Space::Oklab | Space::Lch | Space::Oklch => Some([1, 2]),
        Space::Hsl => Some([0, 1]),
        _ => None,
    }
}

/// Returns a colour in another space where missing parts stay missing.
fn carry(color: Exact, space: Space) -> Exact {
    let mut made = color.to(space);
    if color.space == space {
        return made;
    }
    for (at, part) in color.parts.iter().enumerate() {
        if !part.is_nan() {
            continue;
        }
        for to in 0..3 {
            if part_kind(color.space, at) == part_kind(space, to) {
                made.parts[to] = f64::NAN;
            }
        }
    }
    let is_polar = matches!(color.space, Space::Lch | Space::Oklch);
    let known = if is_polar { 2 } else { 3 };
    if color.parts[..known].iter().all(|part| part.is_nan()) {
        made.parts = [f64::NAN; 3];
    }
    let is_share_pair = matches!(
        (color.space, space),
        (Space::Hwb, Space::Hsl) | (Space::Hsl, Space::Hwb)
    );
    let (from, to) = if is_share_pair {
        (Some([1, 2]), Some([1, 2]))
    } else {
        (tint_of(color.space), tint_of(space))
    };
    if let (Some(from), Some(to)) = (from, to)
        && from.iter().all(|at| color.parts[*at].is_nan())
    {
        for at in to {
            made.parts[at] = f64::NAN;
        }
    }
    made
}

/// Mixes two colours in a space, where `share` is that of the second one.
pub fn mix(one: Exact, other: Exact, share: f64, space: Space, way: HueWay) -> Exact {
    let (mut one, mut other) = (carry(one, space), carry(other, space));
    for at in 0..3 {
        if one.parts[at].is_nan() {
            one.parts[at] = other.parts[at];
        }
        if other.parts[at].is_nan() {
            other.parts[at] = one.parts[at];
        }
    }
    if one.alpha.is_nan() {
        one.alpha = other.alpha;
    }
    if other.alpha.is_nan() {
        other.alpha = one.alpha;
    }
    let hue = space.hue();
    if let Some(at) = hue {
        (one.parts[at], other.parts[at]) = fix_hues(one.parts[at], other.parts[at], way);
    }
    let blend = |from: f64, to: f64| from * (1.0 - share) + to * share;
    let alpha = blend(one.alpha, other.alpha);
    let mut parts = [0.0; 3];
    for (at, part) in parts.iter_mut().enumerate() {
        *part = if hue == Some(at) {
            blend(one.parts[at], other.parts[at]).rem_euclid(360.0)
        } else if alpha.is_nan() {
            blend(one.parts[at], other.parts[at])
        } else if alpha == 0.0 {
            0.0
        } else {
            blend(one.parts[at] * one.alpha, other.parts[at] * other.alpha) / alpha
        };
    }
    Exact {
        space,
        parts,
        alpha,
    }
}

thread_local! {
    /// The accent of the element whose values are being computed, unless
    /// `accent-color` leaves it to the system.
    static ACCENT: Cell<Option<Rgba>> = const { Cell::new(None) };
}

/// Sets what the system colors of the accent stand for while values are
/// computed, and returns what they stood for.
pub fn set_accent(accent: Option<Rgba>) -> Option<Rgba> {
    ACCENT.replace(accent)
}

/// Returns black or white, whichever is easier to read on an accent.
fn on_accent(accent: Rgba) -> Rgba {
    let [red, green, blue, _] = accent.0.map(f64::from);
    let brightness = 0.299 * red + 0.587 * green + 0.114 * blue;
    if brightness > 150.0 {
        Rgba::BLACK
    } else {
        Rgba::WHITE
    }
}

/// What colours are worked out with.
#[derive(Clone, Copy, Debug)]
pub struct Surroundings<'a> {
    /// What lengths are worked out with, if there can be any.
    pub basis: Option<&'a Basis<'a>>,
    /// The colour of the text.
    pub current: Exact,
    /// Whether the page is dark.
    pub is_dark: bool,
}

/// Returns the colour a value stands for. Nothing is returned for those that
/// are no colours.
pub fn resolve(value: &Value, around: &Surroundings) -> Option<Exact> {
    match value {
        Value::Rgba(color) => Some((*color).into()),
        Value::Named(color) => Some(color.rgba().into()),
        Value::Word(Word::CURRENTCOLOR) => Some(around.current),
        Value::Color(color) => color.resolve(around),
        _ => None,
    }
}

/// Returns the colour that `light-dark()` stands for, or the same one.
pub fn pick(value: &Value, is_dark: bool) -> &Value {
    match value {
        Value::Color(color) => match &**color {
            Color::LightDark(light, dark) => pick(if is_dark { dark } else { light }, is_dark),
            _ => value,
        },
        _ => value,
    }
}

/// Reports whether a colour depends on that of the text.
pub fn is_current(value: &Value) -> bool {
    match value {
        Value::Word(word) => *word == Word::CURRENTCOLOR,
        Value::Color(color) => match &**color {
            Color::Exact(_) | Color::Legacy(_) | Color::System(_) => false,
            Color::Mix(_, _, list) => list.iter().any(|(color, _)| is_current(color)),
            Color::Relative(_, from, ..) => from.as_ref().is_some_and(is_current),
            Color::Contrast(from) | Color::Alpha(from, _) => is_current(from),
            Color::LightDark(light, dark) => is_current(light) || is_current(dark),
        },
        _ => false,
    }
}

impl Color {
    /// Returns the colour it stands for.
    fn resolve(&self, around: &Surroundings) -> Option<Exact> {
        match self {
            Color::Exact(color) | Color::Legacy(color) => Some(*color),
            Color::System(place) => {
                let (name, light, dark) = SYSTEM[*place];
                if name == "highlight" {
                    return Some(Rgba([0, 65, 198, 204]).into());
                }
                if let Some(accent) = ACCENT.get().filter(|_| name.starts_with("accentcolor")) {
                    return Some(match name {
                        "accentcolor" => accent.into(),
                        _ => on_accent(accent).into(),
                    });
                }
                Some(Rgba::opaque(if around.is_dark { dark } else { light }).into())
            }
            Color::LightDark(light, dark) => {
                resolve(if around.is_dark { dark } else { light }, around)
            }
            Color::Contrast(on) => {
                let color = resolve(on, around)?.to(Space::SrgbLinear).filled();
                let light = 0.2126 * color[0] + 0.7152 * color[1] + 0.0722 * color[2];
                let is_bright = (light + 0.05) / 0.05 >= 1.05 / (light + 0.05);
                Some(if is_bright { Rgba::BLACK } else { Rgba::WHITE }.into())
            }
            Color::Mix(space, way, list) => {
                let shares = shares_of(list, around)?;
                let mut total = 0.0;
                let mut mixed: Option<Exact> = None;
                for ((color, _), share) in list.iter().zip(&shares.0) {
                    let color = resolve(color, around)?;
                    total += share;
                    mixed = Some(match mixed {
                        None => carry(color, *space),
                        Some(before) => {
                            let part = if total == 0.0 { 0.5 } else { share / total };
                            mix(before, color, part, *space, *way)
                        }
                    });
                }
                let mut mixed = mixed?;
                mixed.alpha *= shares.1;
                Some(show_mixed(mixed))
            }
            Color::Alpha(from, part) => {
                let mut color = resolve(from, around)?;
                let known = |_: Word| Some(color.filled_alpha());
                let alpha = match part {
                    Part::None => f64::NAN,
                    Part::Name(_) | Part::Default => color.alpha,
                    Part::Value(value) => around.part_number(value, 1.0, &known)?,
                };
                color.alpha = alpha.clamp(0.0, 1.0);
                Some(color)
            }
            Color::Relative(space, from, parts, is_legacy) => {
                let is_own = from.is_none();
                let from = match from {
                    Some(from) => carry(resolve(from, around)?, *space),
                    None => Rgba::BLACK.into(),
                };
                let scale = if *is_legacy { 255.0 } else { 1.0 };
                let place = |name: Word| space.parts().iter().position(|part| *part == name);
                let known = |name: Word| {
                    if name == Word::ALPHA {
                        return Some(from.filled_alpha());
                    }
                    Some(from.filled()[place(name)?] * scale)
                };
                let whole = space.whole();
                let read = |at: usize| -> Option<f64> {
                    let whole = if at == 3 { 1.0 } else { whole[at] * scale };
                    Some(match &parts[at] {
                        Part::None => f64::NAN,
                        Part::Name(Word::ALPHA) | Part::Default => from.alpha,
                        Part::Name(name) => from.parts[place(*name)?] * scale,
                        Part::Value(value) => around.part_number(value, whole, &known)?,
                    })
                };
                let mut made = [read(0)?, read(1)?, read(2)?].map(|part| part / scale);
                limit(*space, &mut made);
                let color = Exact {
                    space: *space,
                    parts: made,
                    alpha: read(3)?.clamp(0.0, 1.0),
                };
                if is_own {
                    return Some(color);
                }
                Some(show_mixed(color))
            }
        }
    }

    /// Writes the colour.
    pub fn write(&self, out: &mut String) {
        match self {
            Color::Exact(color) => color.write(out),
            Color::Legacy(color) => color.to_rgba().write(out),
            Color::System(place) => out.push_str(SYSTEM[*place].0),
            Color::LightDark(light, dark) => {
                let _ = write!(out, "light-dark({light}, {dark})");
            }
            Color::Contrast(on) => {
                let _ = write!(out, "contrast-color({on})");
            }
            Color::Mix(space, way, list) => {
                out.push_str("color-mix(");
                if *space != Space::Oklab {
                    let _ = write!(out, "in {}", space.name());
                    match way {
                        HueWay::Shorter => {}
                        HueWay::Longer => out.push_str(" longer hue"),
                        HueWay::Increasing => out.push_str(" increasing hue"),
                        HueWay::Decreasing => out.push_str(" decreasing hue"),
                    }
                    out.push_str(", ");
                }
                for (at, ((color, _), share)) in list.iter().zip(shown_shares(list)).enumerate() {
                    if at > 0 {
                        out.push_str(", ");
                    }
                    color.write(out);
                    if let Some(share) = share {
                        let _ = write!(out, " {share}");
                    }
                }
                out.push(')');
            }
            Color::Alpha(from, part) => {
                let _ = write!(out, "alpha(from {from} / ");
                part.write(out);
                out.push(')');
            }
            Color::Relative(space, from, parts, is_legacy) => {
                let is_plain = matches!(
                    space,
                    Space::Lab | Space::Lch | Space::Oklab | Space::Oklch | Space::Hsl | Space::Hwb
                );
                out.push_str(match is_plain {
                    _ if *is_legacy => "rgb",
                    true => space.name(),
                    false => "color",
                });
                out.push('(');
                if let Some(from) = from {
                    let _ = write!(out, "from {from} ");
                }
                if !is_plain && !*is_legacy {
                    let _ = write!(out, "{} ", space.name());
                }
                for (at, part) in parts.iter().enumerate() {
                    if *part == Part::Default {
                        break;
                    }
                    out.push_str(["", " ", " ", " / "][at]);
                    part.write(out);
                }
                out.push(')');
            }
        }
    }
}

/// Returns the shares of mixed colours the way they are shown: nothing if all
/// have the same.
fn shown_shares(list: &[(Value, Option<Value>)]) -> Vec<Option<Value>> {
    let mut sum = 0.0;
    for (_, share) in list {
        match share {
            Some(Value::Percent(share)) => sum += share,
            None => {}
            Some(_) => return list.iter().map(|(_, share)| share.clone()).collect(),
        }
    }
    let missing = list.iter().filter(|(_, share)| share.is_none()).count();
    let rest = (100.0 - sum).max(0.0) / missing.max(1) as f64;
    let share = |(_, share): &(Value, Option<Value>)| match share {
        Some(Value::Percent(share)) => *share,
        _ => rest,
    };
    let shares: Vec<f64> = list.iter().map(share).collect();
    let is_even = shares.iter().all(|share| (share - shares[0]).abs() < 1e-9);
    if is_even && shares.iter().sum::<f64>() > 99.999 {
        return vec![None; list.len()];
    }
    let shares = shares.into_iter();
    shares.map(|share| Some(Value::Percent(share))).collect()
}

/// Returns the shares of mixed colours so that they are 1 together, and the
/// opacity that is left.
fn shares_of(list: &[(Value, Option<Value>)], around: &Surroundings) -> Option<(Vec<f64>, f64)> {
    let mut known = Vec::with_capacity(list.len());
    for (_, share) in list {
        known.push(match share {
            Some(share) => {
                let share = around.part_number(share, 1.0, &|_| None)?;
                Some(share.clamp(0.0, 1.0))
            }
            None => None,
        });
    }
    let sum: f64 = known.iter().flatten().sum();
    let missing = known.iter().filter(|share| share.is_none()).count();
    let rest = if missing > 0 {
        (1.0 - sum).max(0.0) / missing as f64
    } else {
        0.0
    };
    let shares: Vec<f64> = known.iter().map(|share| share.unwrap_or(rest)).collect();
    let total: f64 = shares.iter().sum();
    if total == 0.0 {
        return Some((shares, 0.0));
    }
    let shares = shares.iter().map(|share| share / total).collect();
    Some((shares, total.min(1.0)))
}

/// Returns a mixed colour in the space it is shown in.
fn show_mixed(color: Exact) -> Exact {
    let is_whole = !color.alpha.is_nan() && !color.parts.iter().any(|part| part.is_nan());
    if is_whole && matches!(color.space, Space::Hsl | Space::Hwb) {
        color.to(Space::Srgb)
    } else {
        color
    }
}

/// Keeps parts in the range they can have.
fn limit(space: Space, parts: &mut [f64; 3]) {
    let positive = |part: f64| if part < 0.0 { 0.0 } else { part };
    match space {
        Space::Lab => parts[0] = parts[0].clamp(0.0, 100.0),
        Space::Oklab => parts[0] = parts[0].clamp(0.0, 1.0),
        Space::Lch => {
            parts[0] = parts[0].clamp(0.0, 100.0);
            parts[1] = positive(parts[1]);
        }
        Space::Oklch => {
            parts[0] = parts[0].clamp(0.0, 1.0);
            parts[1] = positive(parts[1]);
        }
        Space::Hsl => parts[1] = positive(parts[1]),
        _ => {}
    }
    if let Some(at) = space.hue() {
        parts[at] = parts[at].rem_euclid(360.0);
    }
}

impl Surroundings<'_> {
    /// Returns the number a part of a colour is, where 100% are `whole` and
    /// `known` tells the numbers of names.
    fn part_number(
        &self,
        value: &Value,
        whole: f64,
        known: &dyn Fn(Word) -> Option<f64>,
    ) -> Option<f64> {
        let Value::Calc(calc) = value else {
            return part_number(value, whole);
        };
        let settled = calc.map(&|leaf| match (leaf, self.basis) {
            (Value::Word(name), _) => known(*name).map_or(leaf.clone(), Value::Number),
            (Value::Size(..), Some(basis)) => crate::style::leaf(leaf, basis),
            _ => leaf.clone(),
        });
        part_number(&settled.simplify().resolve(0.0)?, whole)
    }
}

/// Returns the number a part of a colour is, where 100% are `whole`.
fn part_number(value: &Value, whole: f64) -> Option<f64> {
    let number = match value {
        Value::Percent(number) => number * whole / 100.0,
        Value::Calc(calc) => return part_number(&calc.resolve(0.0)?, whole),
        other => other.canonical()?,
    };
    Some(if number.is_nan() {
        0.0
    } else {
        number.clamp(f64::from(f32::MIN), f64::from(f32::MAX))
    })
}

impl Part {
    /// Writes the part.
    fn write(&self, out: &mut String) {
        match self {
            Part::None => out.push_str("none"),
            Part::Name(name) => out.push_str(name.name()),
            Part::Value(value) => value.write(out),
            Part::Default => {}
        }
    }
}

/// A colour with a name, by its place in the list of them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Named(u8);

impl Named {
    /// No colour at all.
    pub const TRANSPARENT: Named = Named(u8::MAX);

    /// Returns the colour.
    pub fn rgba(self) -> Rgba {
        match COLORS.get(usize::from(self.0)) {
            Some((_, color)) => Rgba::opaque(*color),
            None => Rgba::CLEAR,
        }
    }

    /// Returns the name.
    pub fn name(self) -> &'static str {
        match COLORS.get(usize::from(self.0)) {
            Some((name, _)) => name,
            None => "transparent",
        }
    }
}

/// Reads a number, percentage, angle or calculation.
fn read_part(input: &mut Input, names: &[Word]) -> Option<Value> {
    input.skip_space();
    let value = match input.next()?.clone() {
        Token::Number(number, _) => Value::Number(number),
        Token::Percentage(number) => Value::Percent(number),
        Token::Dimension(number, _, unit) => {
            let unit = Unit::find(&unit)?;
            if unit.measure() != crate::value::Measure::Angle {
                return None;
            }
            Value::Size(number, unit)
        }
        Token::Function(name) => {
            let name = Word::find(&name).filter(|name| calc::is_math(*name))?;
            let (calc, shape) = calc::read(input, name, false, names)?;
            let is_fine =
                shape.is_number() || shape.is_percent() || shape.is(crate::value::Measure::Angle);
            if !is_fine {
                return None;
            }
            Value::Calc(calc.into())
        }
        _ => return None,
    };
    Some(value)
}

/// Returns the colour with a name.
fn named(text: &str) -> Option<Value> {
    let lower = text.to_ascii_lowercase();
    if let Ok(place) = COLORS.binary_search_by(|(name, _)| (*name).cmp(&lower)) {
        return Some(Value::Named(Named(place as u8)));
    }
    let place = SYSTEM
        .binary_search_by(|(name, ..)| (*name).cmp(&lower))
        .ok();
    if let Some(place) = place {
        return Some(Value::Color(Color::System(place).into()));
    }
    match lower.as_str() {
        "transparent" => Some(Value::Named(Named::TRANSPARENT)),
        "currentcolor" => Some(Value::Word(Word::CURRENTCOLOR)),
        _ => None,
    }
}

/// Reads the digits of a colour such as `#fff`.
pub fn read_hex(text: &str) -> Option<Rgba> {
    let digits: Option<Vec<u8>> = text
        .chars()
        .map(|c| c.to_digit(16).map(|digit| digit as u8))
        .collect();
    let digits = digits?;
    let twice = |at: usize| digits[at] * 17;
    let pair = |at: usize| digits[at] * 16 + digits[at + 1];
    match digits.len() {
        3 => Some(Rgba([twice(0), twice(1), twice(2), 255])),
        4 => Some(Rgba([twice(0), twice(1), twice(2), twice(3)])),
        6 => Some(Rgba([pair(0), pair(2), pair(4), 255])),
        8 => Some(Rgba([pair(0), pair(2), pair(4), pair(6)])),
        _ => None,
    }
}

/// Reads a colour.
pub fn read(input: &mut Input) -> Option<Value> {
    input.skip_space();
    match input.next()?.clone() {
        Token::Ident(name) => named(&name),
        Token::Hash(text, _) => read_hex(&text).map(Value::Rgba),
        Token::Function(name) => {
            let word = Word::find(&name)?;
            read_function(input, word)
        }
        _ => None,
    }
}

/// Takes the end of a function.
fn close(input: &mut Input) -> Option<()> {
    input.skip_space();
    (input.is_done() || input.eat(&Token::ParenClose)).then_some(())
}

/// Takes a comma.
fn comma(input: &mut Input) -> Option<()> {
    input.skip_space();
    input.eat(&Token::Comma).then_some(())
}

/// Reads a colour that is a function whose name was taken.
fn read_function(input: &mut Input, name: Word) -> Option<Value> {
    match name {
        Word::RGB | Word::RGBA => read_plain(input, Space::Srgb, true),
        Word::HSL | Word::HSLA => read_plain(input, Space::Hsl, false),
        Word::HWB => read_plain(input, Space::Hwb, false),
        Word::LAB => read_plain(input, Space::Lab, false),
        Word::LCH => read_plain(input, Space::Lch, false),
        Word::OKLAB => read_plain(input, Space::Oklab, false),
        Word::OKLCH => read_plain(input, Space::Oklch, false),
        Word::COLOR => {
            input.skip_space();
            let from = if input.eat_word(Word::FROM) {
                Some(read(input)?)
            } else {
                None
            };
            input.skip_space();
            let space = Space::named(input.word()?)?;
            let is_named = matches!(
                space,
                Space::Lab | Space::Lch | Space::Oklab | Space::Oklch | Space::Hsl | Space::Hwb
            );
            if is_named {
                return None;
            }
            read_parts(input, space, from, false)
        }
        Word::ALPHA => {
            input.skip_space();
            if !input.eat_word(Word::FROM) {
                return None;
            }
            let from = read(input)?;
            input.skip_space();
            if !input.eat(&Token::Delim('/')) {
                return None;
            }
            let part = read_named_part(input, &[Word::ALPHA])?;
            close(input)?;
            Some(Value::Color(Color::Alpha(from, part).into()))
        }
        Word::COLOR_MIX => read_mix(input),
        Word::LIGHT_DARK => {
            let light = read(input)?;
            comma(input)?;
            let dark = read(input)?;
            close(input)?;
            Some(Value::Color(Color::LightDark(light, dark).into()))
        }
        Word::CONTRAST_COLOR => {
            let on = read(input)?;
            close(input)?;
            Some(Value::Color(Color::Contrast(on).into()))
        }
        _ => None,
    }
}

/// Reads the space colours are mixed in.
pub fn read_way(input: &mut Input) -> Option<(Space, HueWay)> {
    input.skip_space();
    if !input.eat_word(Word::IN) {
        return None;
    }
    input.skip_space();
    let space = Space::named(input.word()?)?;
    let mark = input.mark();
    input.skip_space();
    let way = match input.word() {
        Some(Word::SHORTER) => HueWay::Shorter,
        Some(Word::LONGER) => HueWay::Longer,
        Some(Word::INCREASING) => HueWay::Increasing,
        Some(Word::DECREASING) => HueWay::Decreasing,
        _ => {
            input.back(mark);
            return Some((space, HueWay::Shorter));
        }
    };
    input.skip_space();
    (space.hue().is_some() && input.eat_word(Word::HUE)).then_some((space, way))
}

/// Reads mixed colours.
fn read_mix(input: &mut Input) -> Option<Value> {
    let mark = input.mark();
    let (space, way) = if let Some(found) = read_way(input) {
        comma(input)?;
        found
    } else {
        input.back(mark);
        (Space::Oklab, HueWay::Shorter)
    };
    let mut list = Vec::new();
    loop {
        let read_share = |input: &mut Input| {
            let mark = input.mark();
            let found = read_part(input, &[]);
            let is_fine = match &found {
                Some(Value::Percent(number)) => (0.0..=100.0).contains(number),
                Some(Value::Calc(calc)) => calc.has_percent(),
                _ => false,
            };
            if is_fine {
                return found;
            }
            input.back(mark);
            None
        };
        let before = read_share(input);
        let color = read(input)?;
        let share = before.or_else(|| read_share(input));
        list.push((color, share));
        if comma(input).is_none() {
            break;
        }
    }
    close(input)?;
    Some(Value::Color(Color::Mix(space, way, list).into()))
}

/// Reads the parts of a function that names its space, in the old or new way.
fn read_plain(input: &mut Input, space: Space, is_rgb: bool) -> Option<Value> {
    input.skip_space();
    if input.eat_word(Word::FROM) {
        let from = read(input)?;
        return read_parts(input, space, Some(from), is_rgb);
    }
    let start = input.mark();
    if (is_rgb || space == Space::Hsl)
        && let Some(found) = read_old(input, space)
    {
        return Some(found);
    }
    input.back(start);
    read_parts(input, space, None, is_rgb)
}

/// Reads parts with commas between them.
fn read_old(input: &mut Input, space: Space) -> Option<Value> {
    let mut values = Vec::with_capacity(4);
    loop {
        values.push(read_part(input, &[])?);
        if comma(input).is_none() {
            break;
        }
    }
    close(input)?;
    let is_percent = |value: &Value| match value {
        Value::Percent(_) => true,
        Value::Calc(calc) => calc.has_percent(),
        _ => false,
    };
    let is_angle = |value: &Value| match value {
        Value::Size(..) => true,
        Value::Calc(calc) => matches!(calc.resolve(0.0), Some(Value::Size(..))),
        _ => false,
    };
    let is_fine = match space {
        Space::Hsl => !is_percent(&values[0]) && values.get(1..3)?.iter().all(is_percent),
        _ => {
            let kinds = values.get(..3)?;
            kinds.iter().all(|value| !is_angle(value))
                && kinds
                    .iter()
                    .all(|value| is_percent(value) == is_percent(&kinds[0]))
        }
    };
    if !is_fine || values.len() > 4 || values.get(3).is_some_and(is_angle) {
        return None;
    }
    make_legacy(space, &values)
}

/// Makes a plain colour from its parts, if they are known already.
fn make_legacy(space: Space, values: &[Value]) -> Option<Value> {
    if values.iter().any(|value| part_number(value, 1.0).is_none()) {
        let whole = if space == Space::Srgb {
            [255.0; 3]
        } else {
            space.whole()
        };
        let part = |at: usize| match values.get(at) {
            None => Part::Default,
            Some(value @ Value::Calc(_)) => Part::Value(value.clone()),
            Some(value) => {
                let whole = whole.get(at).copied().unwrap_or(1.0);
                let number = part_number(value, whole).unwrap_or(0.0);
                Part::Value(Value::Number(match (space, at) {
                    (Space::Srgb, 0..3) => number.clamp(0.0, 255.0),
                    (_, 1 | 2) => number.max(0.0),
                    (_, 3) => number.clamp(0.0, 1.0),
                    _ => number,
                }))
            }
        };
        let parts = Box::new([part(0), part(1), part(2), part(3)]);
        return Some(Value::Color(
            Color::Relative(space, None, parts, space == Space::Srgb).into(),
        ));
    }
    let alpha = match values.get(3) {
        Some(value) => part_number(value, 1.0)?.clamp(0.0, 1.0),
        None => 1.0,
    };
    let whole = if space == Space::Srgb {
        [255.0; 3]
    } else {
        space.whole()
    };
    let mut parts = [0.0; 3];
    for at in 0..3 {
        parts[at] = part_number(&values[at], whole[at])?;
    }
    if space == Space::Srgb {
        let byte = |number: f64| number.round().clamp(0.0, 255.0) as u8;
        let [red, green, blue] = parts.map(byte);
        let alpha = (alpha * 255.0).round() as u8;
        return Some(Value::Rgba(Rgba([red, green, blue, alpha])));
    }
    limit(space, &mut parts);
    parts[1] = parts[1].clamp(0.0, 100.0);
    parts[2] = parts[2].clamp(0.0, 100.0);
    let color = Exact {
        space,
        parts,
        alpha,
    };
    Some(Value::Color(Color::Legacy(color).into()))
}

/// Reads a part that can be `none` or mention one of the parts of another
/// colour.
fn read_named_part(input: &mut Input, names: &[Word]) -> Option<Part> {
    input.skip_space();
    let mark = input.mark();
    match input.word() {
        Some(Word::NONE) => return Some(Part::None),
        Some(word) if names.contains(&word) => return Some(Part::Name(word)),
        Some(_) => return None,
        None => input.back(mark),
    }
    read_part(input, names).map(Part::Value)
}

/// Reads parts with spaces between them.
fn read_parts(input: &mut Input, space: Space, from: Option<Value>, is_rgb: bool) -> Option<Value> {
    let names = space.parts();
    let mut parts: Vec<Part> = Vec::with_capacity(4);
    let hue = space.hue();
    loop {
        input.skip_space();
        let at = parts.len();
        if at == 3 && !input.eat(&Token::Delim('/')) {
            break;
        }
        input.skip_space();
        let known: &[Word] = match from {
            Some(_) => &[names[0], names[1], names[2], Word::ALPHA],
            None => &[],
        };
        let part = read_named_part(input, known)?;
        if let Part::Value(value) = &part {
            let is_angle = matches!(value, Value::Size(..));
            let is_percent = matches!(value, Value::Percent(_));
            if is_angle && hue != Some(at) || is_percent && hue == Some(at) {
                return None;
            }
        }
        parts.push(part);
        if parts.len() == 4 {
            break;
        }
    }
    close(input)?;
    if parts.len() == 3 {
        parts.push(Part::Default);
    }
    let parts: [Part; 4] = parts.try_into().ok()?;
    if let Some(from) = from {
        return Some(Value::Color(
            Color::Relative(space, Some(from), Box::new(parts), is_rgb).into(),
        ));
    }
    let has_none = parts.contains(&Part::None);
    if !has_none && (is_rgb || matches!(space, Space::Hsl | Space::Hwb)) {
        let values = parts.map(|part| match part {
            Part::Value(value) => value,
            _ => Value::Number(1.0),
        });
        let is_known = |value: &Value| part_number(value, 1.0).is_some();
        if space == Space::Hwb && values.iter().all(is_known) {
            let mut exact = [0.0; 3];
            for at in 0..3 {
                exact[at] = part_number(&values[at], space.whole()[at])?;
            }
            limit(space, &mut exact);
            let alpha = part_number(&values[3], 1.0)?.clamp(0.0, 1.0);
            let exact = [exact[0], exact[1].max(0.0), exact[2].max(0.0)];
            let color = Exact {
                space,
                parts: exact,
                alpha,
            };
            return Some(Value::Color(Color::Legacy(color).into()));
        }
        return make_legacy(space, &values);
    }
    let is_math = |part: &Part| matches!(part, Part::Value(Value::Calc(_)));
    let scale = if is_rgb { 255.0 } else { 1.0 };
    let whole = space.whole();
    if !is_rgb && parts.iter().any(is_math) {
        let mut parts = parts;
        for (at, part) in parts.iter_mut().enumerate() {
            let whole = whole.get(at).copied().unwrap_or(1.0);
            let Part::Value(value) = part else { continue };
            if matches!(value, Value::Calc(_)) {
                continue;
            }
            let mut found = [f64::NAN; 3];
            let number = part_number(value, whole)?;
            let number = if at == 3 {
                number.clamp(0.0, 1.0)
            } else {
                found[at] = number;
                limit(space, &mut found);
                found[at]
            };
            *value = Value::Number(number);
        }
        return Some(Value::Color(
            Color::Relative(space, None, Box::new(parts), false).into(),
        ));
    }
    let mut exact = [0.0; 3];
    for at in 0..3 {
        exact[at] = match &parts[at] {
            Part::Value(value) => part_number(value, whole[at] * scale)? / scale,
            _ => f64::NAN,
        };
    }
    limit(space, &mut exact);
    let alpha = match &parts[3] {
        Part::Value(value) => part_number(value, 1.0)?.clamp(0.0, 1.0),
        Part::Default => 1.0,
        _ => f64::NAN,
    };
    let color = Exact {
        space,
        parts: exact,
        alpha,
    };
    Some(Value::Color(Color::Exact(color).into()))
}

/// Returns the number a word such as `pi` stands for.
pub fn number_word(word: Word) -> Option<f64> {
    numeric_word(word)
}
