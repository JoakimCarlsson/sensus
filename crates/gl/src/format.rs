//! The formats of textures and other images: what they hold, how that is kept
//! in memory and which layouts programs may give or take them in.

use crate::limit;
use crate::names::*;
use crate::packed::Packing;

/// What the numbers of a format mean.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Fractions from 0 to 1.
    Unorm,
    /// The same with colors that are encoded as sRGB.
    Srgb,
    /// Fractions from -1 to 1.
    Snorm,
    /// Floating point numbers.
    Float,
    /// Whole numbers with a sign.
    Int,
    /// Whole numbers without a sign.
    Uint,
    /// Depths, stencils or both.
    Depth,
}

/// When images of a format can be drawn on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drawn {
    /// Always.
    Yes,
    /// With an extension for floating point numbers.
    Float,
    /// With one for numbers of 32 or 16 bits.
    Half,
    /// Only with the extension for numbers of 16 bits.
    OnlyHalf,
    /// Never.
    No,
}

/// Which way texels are kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// Four bytes.
    Bytes,
    /// Four words: the bits of floating point numbers, or whole numbers.
    Words,
    /// A depth, a stencil or both.
    Depth,
}

/// A format.
#[derive(Debug, PartialEq, Eq)]
pub struct Format {
    /// Its sized name.
    pub name: u32,
    /// The layout programs give it in.
    pub base: u32,
    /// What its numbers mean.
    pub kind: Kind,
    /// The bits of red, green, blue and alpha. Luminance counts as red.
    pub bits: [u8; 4],
    /// The bits of depths.
    pub depth: u8,
    /// The bits of stencils.
    pub stencil: u8,
    /// When it can be drawn on.
    pub drawn: Drawn,
    /// Whether neighbours can be mixed. Numbers of 32 bits need an extension.
    pub is_smooth: bool,
    /// The types programs may give its numbers in.
    pub types: &'static [u32],
    /// How blocks of it are packed.
    pub packing: Option<Packing>,
}

impl Format {
    /// Returns which way its texels are kept.
    pub fn class(&self) -> Class {
        match self.kind {
            Kind::Depth => Class::Depth,
            Kind::Unorm | Kind::Srgb | Kind::Snorm if self.bits.iter().all(|bits| *bits <= 8) => {
                Class::Bytes
            }
            _ => Class::Words,
        }
    }

    /// Reports whether it holds whole numbers.
    pub fn is_whole(&self) -> bool {
        matches!(self.kind, Kind::Int | Kind::Uint)
    }

    /// Reports whether it holds colors.
    pub fn is_color(&self) -> bool {
        self.kind != Kind::Depth
    }

    /// Reports whether it is one of the formats without a size that WebGL 1
    /// has for gray.
    pub fn is_gray(&self) -> bool {
        matches!(self.base, ALPHA | LUMINANCE | LUMINANCE_ALPHA)
    }

    /// Reports whether numbers have 32 bits, which are not mixed without an
    /// extension.
    pub fn is_full_float(&self) -> bool {
        self.kind == Kind::Float && (self.bits[0] == 32 || self.bits[3] == 32)
    }

    /// Reports whether a color has a part.
    pub fn has(&self, part: usize) -> bool {
        self.bits[part] > 0
    }

    /// Reports whether all parts have eight bits, so that nothing has to be
    /// rounded more than that.
    pub fn is_even(&self) -> bool {
        self.bits.iter().all(|bits| matches!(bits, 0 | 8))
    }

    /// Rounds a texel to what the format can hold. Fractions come as the bits
    /// of `f32`; parts it does not have get their usual values.
    #[inline]
    pub fn round(&self, texel: [u32; 4]) -> [u32; 4] {
        let mut made = [0, 0, 0, if self.is_whole() { 1 } else { ONE }];
        if self.kind == Kind::Float && self.bits == [9, 9, 9, 0] {
            let parts = [0, 1, 2].map(|part| f32::from_bits(texel[part]));
            let [red, green, blue] = unpack_shared(pack_shared(parts));
            return [red.to_bits(), green.to_bits(), blue.to_bits(), ONE];
        }
        for part in 0..4 {
            let bits = u32::from(self.bits[part]);
            if bits == 0 {
                continue;
            }
            let word = texel[part];
            made[part] = match self.kind {
                Kind::Unorm | Kind::Srgb => {
                    let most = ((1u32 << bits) - 1) as f32;
                    let value = f32::from_bits(word).clamp(0.0, 1.0);
                    ((value * most).round_ties_even() / most).max(0.0).to_bits()
                }
                Kind::Snorm => {
                    let most = ((1u32 << (bits - 1)) - 1) as f32;
                    let value = limit(f32::from_bits(word), -1.0, 1.0);
                    ((value * most).round_ties_even() / most).to_bits()
                }
                Kind::Float => match bits {
                    16 => half_to_float(float_to_half(f32::from_bits(word))).to_bits(),
                    10 | 11 => {
                        let small = float_to_small(f32::from_bits(word), bits - 5);
                        small_to_float(small, bits - 5).to_bits()
                    }
                    _ => word,
                },
                Kind::Int if bits < 32 => (((word << (32 - bits)) as i32) >> (32 - bits)) as u32,
                Kind::Uint if bits < 32 => word & ((1 << bits) - 1),
                _ => word,
            };
        }
        if self.base == LUMINANCE || self.base == LUMINANCE_ALPHA {
            made[1] = made[0];
            made[2] = made[0];
        }
        made
    }
}

/// The bits of 1.
pub const ONE: u32 = 0x3f80_0000;

/// Turns a floating point number into one of 16 bits.
#[inline]
pub fn float_to_half(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = (bits >> 16) as u16 & 0x8000;
    let rest = bits & 0x7fff_ffff;
    if rest >= 0x7f80_0000 {
        return sign | 0x7c00 | if rest > 0x7f80_0000 { 0x200 } else { 0 };
    }
    if rest >= 0x477f_f000 {
        return sign | 0x7c00;
    }
    if rest < 0x3880_0000 {
        let small = (f32::from_bits(rest) * 16_777_216.0).round_ties_even() as u16;
        return sign | small;
    }
    let shifted = rest - 0x3800_0000;
    let odd = shifted >> 13 & 1;
    sign | ((shifted + 0xfff + odd) >> 13) as u16
}

/// Turns a number of 16 bits into a longer one.
#[inline]
pub fn half_to_float(half: u16) -> f32 {
    let sign = u32::from(half & 0x8000) << 16;
    let rest = u32::from(half & 0x7fff);
    let bits = if rest >= 0x7c00 {
        0x7f80_0000 | (rest & 0x3ff) << 13
    } else if rest >= 0x400 {
        (rest << 13) + 0x3800_0000
    } else {
        (rest as f32 / 16_777_216.0).to_bits()
    };
    f32::from_bits(sign | bits)
}

/// Turns a floating point number into one without a sign and with 5 bits for
/// the exponent.
fn float_to_small(value: f32, fraction: u32) -> u32 {
    if value.is_nan() {
        return 0x1f << fraction | 1;
    }
    let most = small_to_float((0x1f << fraction) - 1, fraction);
    if value <= 0.0 {
        return 0;
    }
    if value.is_infinite() {
        return 0x1f << fraction;
    }
    if value >= most {
        return (0x1f << fraction) - 1;
    }
    let bits = value.to_bits();
    if bits < 0x3880_0000 {
        let step = (16384u32 << fraction) as f32;
        return (value * step).round_ties_even() as u32;
    }
    let drop = 23 - fraction;
    let shifted = bits - 0x3800_0000;
    let odd = shifted >> drop & 1;
    ((shifted + (1 << (drop - 1)) - 1 + odd) >> drop).min((0x1f << fraction) - 1)
}

/// Undoes [`float_to_small`].
fn small_to_float(small: u32, fraction: u32) -> f32 {
    let exponent = small >> fraction & 0x1f;
    if exponent == 0 {
        let step = (16384u32 << fraction) as f32;
        return small as f32 / step;
    }
    if exponent == 0x1f {
        let rest = small & ((1 << fraction) - 1);
        return if rest == 0 { f32::INFINITY } else { f32::NAN };
    }
    f32::from_bits((small << (23 - fraction)) + 0x3800_0000)
}

/// Packs three numbers with a common exponent.
fn pack_shared(parts: [f32; 3]) -> u32 {
    const MOST: f32 = 65408.0;
    let parts = parts.map(|part| if part > 0.0 { part.min(MOST) } else { 0.0 });
    let largest = parts[0].max(parts[1]).max(parts[2]);
    let guess = if largest == 0.0 {
        -16
    } else {
        ((largest.to_bits() >> 23) as i32 - 127).max(-16)
    };
    let mut exponent = guess + 16;
    let step = |exponent: i32| 2f32.powi(exponent - 24);
    if (largest / step(exponent) + 0.5).floor() >= 512.0 {
        exponent += 1;
    }
    let [red, green, blue] = parts.map(|part| (part / step(exponent) + 0.5).floor() as u32);
    red | green << 9 | blue << 18 | (exponent as u32) << 27
}

/// Undoes [`pack_shared`].
fn unpack_shared(word: u32) -> [f32; 3] {
    let step = 2f32.powi((word >> 27) as i32 - 24);
    [0, 9, 18].map(|shift| (word >> shift & 0x1ff) as f32 * step)
}

/// Turns a part of a color encoded as sRGB into a plain fraction.
#[inline]
pub fn from_srgb(value: f32) -> f32 {
    if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

/// Encodes a part of a color as sRGB.
#[inline]
pub fn to_srgb(value: f32) -> f32 {
    if value.is_nan() || value <= 0.0 {
        0.0
    } else if value < 0.003_130_8 {
        value * 12.92
    } else if value < 1.0 {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    } else {
        1.0
    }
}

/// Returns the fractions that bytes encoded as sRGB stand for.
pub fn srgb_table() -> &'static [f32; 256] {
    static TABLE: std::sync::OnceLock<[f32; 256]> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| std::array::from_fn(|byte| from_srgb(byte as f32 / 255.0)))
}

/// Describes a format of colors.
const fn color(
    name: u32,
    base: u32,
    kind: Kind,
    bits: [u8; 4],
    drawn: Drawn,
    types: &'static [u32],
) -> Format {
    Format {
        name,
        base,
        kind,
        bits,
        depth: 0,
        stencil: 0,
        drawn,
        is_smooth: !matches!(kind, Kind::Int | Kind::Uint),
        types,
        packing: None,
    }
}

/// Describes a format of depths and stencils.
const fn deep(name: u32, depth: u8, stencil: u8, types: &'static [u32]) -> Format {
    Format {
        name,
        base: match (depth, stencil) {
            (0, _) => STENCIL_INDEX8,
            (_, 0) => DEPTH_COMPONENT,
            _ => DEPTH_STENCIL,
        },
        kind: Kind::Depth,
        bits: [0; 4],
        depth,
        stencil,
        drawn: Drawn::Yes,
        is_smooth: false,
        types,
        packing: None,
    }
}

/// Describes a format of packed blocks.
const fn packed(name: u32, kind: Kind, bits: [u8; 4], packing: Packing) -> Format {
    Format {
        name,
        base: name,
        kind,
        bits,
        depth: 0,
        stencil: 0,
        drawn: Drawn::No,
        is_smooth: true,
        types: &[],
        packing: Some(packing),
    }
}

/// Describes both formats of a size of ASTC blocks.
const fn astc(at: u32, width: u8, height: u8) -> [Format; 2] {
    let plain = Packing::Astc {
        width,
        height,
        is_srgb: false,
    };
    let encoded = Packing::Astc {
        width,
        height,
        is_srgb: true,
    };
    [
        packed(0x93b0 + at, Kind::Unorm, [8; 4], plain),
        packed(0x93d0 + at, Kind::Srgb, [8; 4], encoded),
    ]
}

/// The formats of ASTC blocks.
static ASTC: [[Format; 2]; 14] = [
    astc(0, 4, 4),
    astc(1, 5, 4),
    astc(2, 5, 5),
    astc(3, 6, 5),
    astc(4, 6, 6),
    astc(5, 8, 5),
    astc(6, 8, 6),
    astc(7, 8, 8),
    astc(8, 10, 5),
    astc(9, 10, 6),
    astc(10, 10, 8),
    astc(11, 10, 10),
    astc(12, 12, 10),
    astc(13, 12, 12),
];

/// The types numbers of 16 bits can be given in.
const HALVES: &[u32] = &[HALF_FLOAT, FLOAT];

/// The formats that are not packed.
#[rustfmt::skip]
static PLAIN: [Format; 72] = [
    color(R8, RED, Kind::Unorm, [8, 0, 0, 0], Drawn::Yes, &[UNSIGNED_BYTE]),
    color(R8_SNORM, RED, Kind::Snorm, [8, 0, 0, 0], Drawn::No, &[BYTE]),
    color(R16F, RED, Kind::Float, [16, 0, 0, 0], Drawn::Half, HALVES),
    color(R32F, RED, Kind::Float, [32, 0, 0, 0], Drawn::Float, &[FLOAT]),
    color(R8UI, RED_INTEGER, Kind::Uint, [8, 0, 0, 0], Drawn::Yes, &[UNSIGNED_BYTE]),
    color(R8I, RED_INTEGER, Kind::Int, [8, 0, 0, 0], Drawn::Yes, &[BYTE]),
    color(R16UI, RED_INTEGER, Kind::Uint, [16, 0, 0, 0], Drawn::Yes, &[UNSIGNED_SHORT]),
    color(R16I, RED_INTEGER, Kind::Int, [16, 0, 0, 0], Drawn::Yes, &[SHORT]),
    color(R32UI, RED_INTEGER, Kind::Uint, [32, 0, 0, 0], Drawn::Yes, &[UNSIGNED_INT]),
    color(R32I, RED_INTEGER, Kind::Int, [32, 0, 0, 0], Drawn::Yes, &[INT]),
    color(RG8, RG, Kind::Unorm, [8, 8, 0, 0], Drawn::Yes, &[UNSIGNED_BYTE]),
    color(RG8_SNORM, RG, Kind::Snorm, [8, 8, 0, 0], Drawn::No, &[BYTE]),
    color(RG16F, RG, Kind::Float, [16, 16, 0, 0], Drawn::Half, HALVES),
    color(RG32F, RG, Kind::Float, [32, 32, 0, 0], Drawn::Float, &[FLOAT]),
    color(RG8UI, RG_INTEGER, Kind::Uint, [8, 8, 0, 0], Drawn::Yes, &[UNSIGNED_BYTE]),
    color(RG8I, RG_INTEGER, Kind::Int, [8, 8, 0, 0], Drawn::Yes, &[BYTE]),
    color(RG16UI, RG_INTEGER, Kind::Uint, [16, 16, 0, 0], Drawn::Yes, &[UNSIGNED_SHORT]),
    color(RG16I, RG_INTEGER, Kind::Int, [16, 16, 0, 0], Drawn::Yes, &[SHORT]),
    color(RG32UI, RG_INTEGER, Kind::Uint, [32, 32, 0, 0], Drawn::Yes, &[UNSIGNED_INT]),
    color(RG32I, RG_INTEGER, Kind::Int, [32, 32, 0, 0], Drawn::Yes, &[INT]),
    color(RGB8, RGB, Kind::Unorm, [8, 8, 8, 0], Drawn::Yes, &[UNSIGNED_BYTE, UNSIGNED_SHORT_5_6_5]),
    color(SRGB8, RGB, Kind::Srgb, [8, 8, 8, 0], Drawn::No, &[UNSIGNED_BYTE]),
    color(RGB565, RGB, Kind::Unorm, [5, 6, 5, 0], Drawn::Yes, &[UNSIGNED_BYTE, UNSIGNED_SHORT_5_6_5]),
    color(RGB8_SNORM, RGB, Kind::Snorm, [8, 8, 8, 0], Drawn::No, &[BYTE]),
    color(R11F_G11F_B10F, RGB, Kind::Float, [11, 11, 10, 0], Drawn::Float, &[UNSIGNED_INT_10F_11F_11F_REV, HALF_FLOAT, FLOAT]),
    color(RGB9_E5, RGB, Kind::Float, [9, 9, 9, 0], Drawn::No, &[UNSIGNED_INT_5_9_9_9_REV, HALF_FLOAT, FLOAT]),
    color(RGB16F, RGB, Kind::Float, [16, 16, 16, 0], Drawn::OnlyHalf, HALVES),
    color(RGB32F, RGB, Kind::Float, [32, 32, 32, 0], Drawn::No, &[FLOAT]),
    color(RGB8UI, RGB_INTEGER, Kind::Uint, [8, 8, 8, 0], Drawn::No, &[UNSIGNED_BYTE]),
    color(RGB8I, RGB_INTEGER, Kind::Int, [8, 8, 8, 0], Drawn::No, &[BYTE]),
    color(RGB16UI, RGB_INTEGER, Kind::Uint, [16, 16, 16, 0], Drawn::No, &[UNSIGNED_SHORT]),
    color(RGB16I, RGB_INTEGER, Kind::Int, [16, 16, 16, 0], Drawn::No, &[SHORT]),
    color(RGB32UI, RGB_INTEGER, Kind::Uint, [32, 32, 32, 0], Drawn::No, &[UNSIGNED_INT]),
    color(RGB32I, RGB_INTEGER, Kind::Int, [32, 32, 32, 0], Drawn::No, &[INT]),
    color(RGBA8, RGBA, Kind::Unorm, [8; 4], Drawn::Yes, &[UNSIGNED_BYTE, UNSIGNED_SHORT_4_4_4_4, UNSIGNED_SHORT_5_5_5_1]),
    color(SRGB8_ALPHA8, RGBA, Kind::Srgb, [8; 4], Drawn::Yes, &[UNSIGNED_BYTE]),
    color(RGBA8_SNORM, RGBA, Kind::Snorm, [8; 4], Drawn::No, &[BYTE]),
    color(RGB5_A1, RGBA, Kind::Unorm, [5, 5, 5, 1], Drawn::Yes, &[UNSIGNED_BYTE, UNSIGNED_SHORT_5_5_5_1, UNSIGNED_INT_2_10_10_10_REV]),
    color(RGBA4, RGBA, Kind::Unorm, [4; 4], Drawn::Yes, &[UNSIGNED_BYTE, UNSIGNED_SHORT_4_4_4_4]),
    color(RGB10_A2, RGBA, Kind::Unorm, [10, 10, 10, 2], Drawn::Yes, &[UNSIGNED_INT_2_10_10_10_REV]),
    color(RGBA16F, RGBA, Kind::Float, [16; 4], Drawn::Half, HALVES),
    color(RGBA32F, RGBA, Kind::Float, [32; 4], Drawn::Float, &[FLOAT]),
    color(RGBA8UI, RGBA_INTEGER, Kind::Uint, [8; 4], Drawn::Yes, &[UNSIGNED_BYTE]),
    color(RGBA8I, RGBA_INTEGER, Kind::Int, [8; 4], Drawn::Yes, &[BYTE]),
    color(RGB10_A2UI, RGBA_INTEGER, Kind::Uint, [10, 10, 10, 2], Drawn::Yes, &[UNSIGNED_INT_2_10_10_10_REV]),
    color(RGBA16UI, RGBA_INTEGER, Kind::Uint, [16; 4], Drawn::Yes, &[UNSIGNED_SHORT]),
    color(RGBA16I, RGBA_INTEGER, Kind::Int, [16; 4], Drawn::Yes, &[SHORT]),
    color(RGBA32UI, RGBA_INTEGER, Kind::Uint, [32; 4], Drawn::Yes, &[UNSIGNED_INT]),
    color(RGBA32I, RGBA_INTEGER, Kind::Int, [32; 4], Drawn::Yes, &[INT]),
    color(ALPHA8, ALPHA, Kind::Unorm, [0, 0, 0, 8], Drawn::No, &[UNSIGNED_BYTE]),
    color(LUMINANCE8, LUMINANCE, Kind::Unorm, [8, 0, 0, 0], Drawn::No, &[UNSIGNED_BYTE]),
    color(LUMINANCE8_ALPHA8, LUMINANCE_ALPHA, Kind::Unorm, [8, 0, 0, 8], Drawn::No, &[UNSIGNED_BYTE]),
    color(ALPHA16F, ALPHA, Kind::Float, [0, 0, 0, 16], Drawn::No, HALVES),
    color(LUMINANCE16F, LUMINANCE, Kind::Float, [16, 0, 0, 0], Drawn::No, HALVES),
    color(LUMINANCE_ALPHA16F, LUMINANCE_ALPHA, Kind::Float, [16, 0, 0, 16], Drawn::No, HALVES),
    color(ALPHA32F, ALPHA, Kind::Float, [0, 0, 0, 32], Drawn::No, &[FLOAT]),
    color(LUMINANCE32F, LUMINANCE, Kind::Float, [32, 0, 0, 0], Drawn::No, &[FLOAT]),
    color(LUMINANCE_ALPHA32F, LUMINANCE_ALPHA, Kind::Float, [32, 0, 0, 32], Drawn::No, &[FLOAT]),
    deep(DEPTH_COMPONENT16, 16, 0, &[UNSIGNED_SHORT, UNSIGNED_INT]),
    deep(DEPTH_COMPONENT24, 24, 0, &[UNSIGNED_INT]),
    deep(DEPTH_COMPONENT32F, 32, 0, &[FLOAT]),
    deep(DEPTH24_STENCIL8, 24, 8, &[UNSIGNED_INT_24_8]),
    deep(DEPTH32F_STENCIL8, 32, 8, &[FLOAT_32_UNSIGNED_INT_24_8_REV]),
    deep(STENCIL_INDEX8, 0, 8, &[]),
    packed(COMPRESSED_RGB_S3TC_DXT1_EXT, Kind::Unorm, [8, 8, 8, 0], Packing::Bc1 { has_alpha: false }),
    packed(COMPRESSED_RGBA_S3TC_DXT1_EXT, Kind::Unorm, [8; 4], Packing::Bc1 { has_alpha: true }),
    packed(COMPRESSED_RGBA_S3TC_DXT3_EXT, Kind::Unorm, [8; 4], Packing::Bc2),
    packed(COMPRESSED_RGBA_S3TC_DXT5_EXT, Kind::Unorm, [8; 4], Packing::Bc3),
    packed(COMPRESSED_SRGB_S3TC_DXT1_EXT, Kind::Srgb, [8, 8, 8, 0], Packing::Bc1 { has_alpha: false }),
    packed(COMPRESSED_SRGB_ALPHA_S3TC_DXT1_EXT, Kind::Srgb, [8; 4], Packing::Bc1 { has_alpha: true }),
    packed(COMPRESSED_SRGB_ALPHA_S3TC_DXT3_EXT, Kind::Srgb, [8; 4], Packing::Bc2),
    packed(COMPRESSED_SRGB_ALPHA_S3TC_DXT5_EXT, Kind::Srgb, [8; 4], Packing::Bc3),
];

/// The other packed formats.
#[rustfmt::skip]
static PACKED: [Format; 19] = [
    packed(COMPRESSED_RED_RGTC1_EXT, Kind::Unorm, [8, 0, 0, 0], Packing::Bc4 { is_signed: false }),
    packed(COMPRESSED_SIGNED_RED_RGTC1_EXT, Kind::Float, [32, 0, 0, 0], Packing::Bc4 { is_signed: true }),
    packed(COMPRESSED_RED_GREEN_RGTC2_EXT, Kind::Unorm, [8, 8, 0, 0], Packing::Bc5 { is_signed: false }),
    packed(COMPRESSED_SIGNED_RED_GREEN_RGTC2_EXT, Kind::Float, [32, 32, 0, 0], Packing::Bc5 { is_signed: true }),
    packed(COMPRESSED_RGBA_BPTC_UNORM_EXT, Kind::Unorm, [8; 4], Packing::Bc7),
    packed(COMPRESSED_SRGB_ALPHA_BPTC_UNORM_EXT, Kind::Srgb, [8; 4], Packing::Bc7),
    packed(COMPRESSED_RGB_BPTC_SIGNED_FLOAT_EXT, Kind::Float, [32, 32, 32, 0], Packing::Bc6 { is_signed: true }),
    packed(COMPRESSED_RGB_BPTC_UNSIGNED_FLOAT_EXT, Kind::Float, [32, 32, 32, 0], Packing::Bc6 { is_signed: false }),
    packed(COMPRESSED_RGB_ETC1_WEBGL, Kind::Unorm, [8, 8, 8, 0], Packing::Etc1),
    packed(COMPRESSED_RGB8_ETC2, Kind::Unorm, [8, 8, 8, 0], Packing::Etc2),
    packed(COMPRESSED_SRGB8_ETC2, Kind::Srgb, [8, 8, 8, 0], Packing::Etc2),
    packed(COMPRESSED_RGB8_PUNCHTHROUGH_ALPHA1_ETC2, Kind::Unorm, [8; 4], Packing::Etc2Punch),
    packed(COMPRESSED_SRGB8_PUNCHTHROUGH_ALPHA1_ETC2, Kind::Srgb, [8; 4], Packing::Etc2Punch),
    packed(COMPRESSED_RGBA8_ETC2_EAC, Kind::Unorm, [8; 4], Packing::Etc2Alpha),
    packed(COMPRESSED_SRGB8_ALPHA8_ETC2_EAC, Kind::Srgb, [8; 4], Packing::Etc2Alpha),
    packed(COMPRESSED_R11_EAC, Kind::Float, [32, 0, 0, 0], Packing::Eac { is_signed: false }),
    packed(COMPRESSED_SIGNED_R11_EAC, Kind::Float, [32, 0, 0, 0], Packing::Eac { is_signed: true }),
    packed(COMPRESSED_RG11_EAC, Kind::Float, [32, 32, 0, 0], Packing::EacPair { is_signed: false }),
    packed(COMPRESSED_SIGNED_RG11_EAC, Kind::Float, [32, 32, 0, 0], Packing::EacPair { is_signed: true }),
];

/// Looks for a format by its sized name.
pub fn find(name: u32) -> Option<&'static Format> {
    let all = PLAIN.iter().chain(&PACKED).chain(ASTC.iter().flatten());
    let mut found = all.filter(|format| format.name == name);
    found.next()
}

/// Returns the format an image gets whose internal format has no size, by the
/// layout and type it is given in.
pub fn sized(base: u32, kind: u32) -> Option<&'static Format> {
    let is_half = kind == HALF_FLOAT || kind == HALF_FLOAT_OES;
    let pick = |plain, half, full| match kind {
        FLOAT => full,
        _ if is_half => half,
        UNSIGNED_BYTE => plain,
        _ => 0,
    };
    find(match (base, kind) {
        (RGBA, UNSIGNED_SHORT_4_4_4_4) => RGBA4,
        (RGBA, UNSIGNED_SHORT_5_5_5_1) => RGB5_A1,
        (RGBA, UNSIGNED_INT_2_10_10_10_REV) => RGB10_A2,
        (RGB, UNSIGNED_SHORT_5_6_5) => RGB565,
        (RGBA, _) => pick(RGBA8, RGBA16F, RGBA32F),
        (RGB, _) => pick(RGB8, RGB16F, RGB32F),
        (ALPHA, _) => pick(ALPHA8, ALPHA16F, ALPHA32F),
        (LUMINANCE, _) => pick(LUMINANCE8, LUMINANCE16F, LUMINANCE32F),
        (LUMINANCE_ALPHA, _) => pick(LUMINANCE8_ALPHA8, LUMINANCE_ALPHA16F, LUMINANCE_ALPHA32F),
        (SRGB_EXT, UNSIGNED_BYTE) => SRGB8,
        (SRGB_ALPHA_EXT, UNSIGNED_BYTE) => SRGB8_ALPHA8,
        (DEPTH_COMPONENT, UNSIGNED_SHORT) => DEPTH_COMPONENT16,
        (DEPTH_COMPONENT, UNSIGNED_INT) => DEPTH_COMPONENT24,
        (DEPTH_STENCIL, UNSIGNED_INT_24_8) => DEPTH24_STENCIL8,
        _ => return None,
    })
}

/// How a texel looks in the memory of programs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    /// Which parts there are.
    pub base: u32,
    /// The type of the parts.
    pub kind: u32,
}

impl Layout {
    /// Returns how many parts a texel has.
    fn parts(self) -> usize {
        match self.base {
            RG | RG_INTEGER | LUMINANCE_ALPHA => 2,
            RGB | RGB_INTEGER | SRGB_EXT => 3,
            RGBA | RGBA_INTEGER | SRGB_ALPHA_EXT => 4,
            _ => 1,
        }
    }

    /// Returns the bytes of a texel.
    pub fn size(self) -> usize {
        match self.kind {
            UNSIGNED_SHORT_4_4_4_4 | UNSIGNED_SHORT_5_5_5_1 | UNSIGNED_SHORT_5_6_5 => 2,
            UNSIGNED_INT_2_10_10_10_REV
            | UNSIGNED_INT_10F_11F_11F_REV
            | UNSIGNED_INT_5_9_9_9_REV
            | UNSIGNED_INT_24_8 => 4,
            FLOAT_32_UNSIGNED_INT_24_8_REV => 8,
            _ => self.parts() * self.unit(),
        }
    }

    /// Returns the bytes of a number of its type.
    pub fn unit(self) -> usize {
        match self.kind {
            BYTE | UNSIGNED_BYTE => 1,
            SHORT | UNSIGNED_SHORT | HALF_FLOAT | HALF_FLOAT_OES => 2,
            UNSIGNED_SHORT_4_4_4_4 | UNSIGNED_SHORT_5_5_5_1 | UNSIGNED_SHORT_5_6_5 => 2,
            _ => 4,
        }
    }

    /// Reports whether its numbers are whole ones.
    fn is_whole(self) -> bool {
        matches!(
            self.base,
            RED_INTEGER | RG_INTEGER | RGB_INTEGER | RGBA_INTEGER
        )
    }

    /// Reads a texel of at least [`Layout::size`] bytes. Fractions become the
    /// bits of `f32`; a stencil comes second.
    pub fn read(self, bytes: &[u8]) -> [u32; 4] {
        let half = |at: usize| u16::from_ne_bytes([bytes[at], bytes[at + 1]]);
        let word = |at: usize| {
            u32::from_ne_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
        };
        let is_whole = self.is_whole();
        let split = |word: u32, bits: [u32; 4]| {
            let mut shift = 0;
            bits.map(|bits| {
                let most = (1u32 << bits) - 1;
                let part = word >> shift & most;
                shift += bits;
                match bits {
                    0 => ONE,
                    _ if is_whole => part,
                    _ => (part as f32 / most as f32).to_bits(),
                }
            })
        };
        match self.kind {
            UNSIGNED_SHORT_4_4_4_4 => {
                let [a, b, g, r] = split(half(0).into(), [4; 4]);
                return [r, g, b, a];
            }
            UNSIGNED_SHORT_5_5_5_1 => {
                let [a, b, g, r] = split(half(0).into(), [1, 5, 5, 5]);
                return [r, g, b, a];
            }
            UNSIGNED_SHORT_5_6_5 => {
                let [b, g, r, a] = split(half(0).into(), [5, 6, 5, 0]);
                return [r, g, b, a];
            }
            UNSIGNED_INT_2_10_10_10_REV => return split(word(0), [10, 10, 10, 2]),
            UNSIGNED_INT_10F_11F_11F_REV => {
                let word = word(0);
                return [
                    small_to_float(word & 0x7ff, 6).to_bits(),
                    small_to_float(word >> 11 & 0x7ff, 6).to_bits(),
                    small_to_float(word >> 22, 5).to_bits(),
                    ONE,
                ];
            }
            UNSIGNED_INT_5_9_9_9_REV => {
                let [red, green, blue] = unpack_shared(word(0)).map(f32::to_bits);
                return [red, green, blue, ONE];
            }
            UNSIGNED_INT_24_8 => {
                let depth = f64::from(word(0) >> 8) / 16_777_215.0;
                return [(depth as f32).to_bits(), word(0) & 0xff, 0, 0];
            }
            FLOAT_32_UNSIGNED_INT_24_8_REV => return [word(0), word(4) & 0xff, 0, 0],
            _ => {}
        }
        let part = |at: usize| match self.kind {
            UNSIGNED_BYTE if is_whole => bytes[at].into(),
            UNSIGNED_BYTE => (f32::from(bytes[at]) / 255.0).to_bits(),
            BYTE if is_whole => bytes[at] as i8 as u32,
            BYTE => (f32::from(bytes[at] as i8) / 127.0).max(-1.0).to_bits(),
            UNSIGNED_SHORT if is_whole => half(at * 2).into(),
            UNSIGNED_SHORT => (f32::from(half(at * 2)) / 65535.0).to_bits(),
            SHORT => half(at * 2) as i16 as u32,
            HALF_FLOAT | HALF_FLOAT_OES => half_to_float(half(at * 2)).to_bits(),
            UNSIGNED_INT if !is_whole => {
                ((f64::from(word(at * 4)) / f64::from(u32::MAX)) as f32).to_bits()
            }
            _ => word(at * 4),
        };
        let full = if is_whole { 1 } else { ONE };
        match self.base {
            LUMINANCE => [part(0), part(0), part(0), full],
            LUMINANCE_ALPHA => [part(0), part(0), part(0), part(1)],
            ALPHA => [0, 0, 0, part(0)],
            DEPTH_COMPONENT => [part(0), 0, 0, 0],
            _ => match self.parts() {
                1 => [part(0), 0, 0, full],
                2 => [part(0), part(1), 0, full],
                3 => [part(0), part(1), part(2), full],
                _ => [part(0), part(1), part(2), part(3)],
            },
        }
    }

    /// Writes a texel, undoing [`Layout::read`].
    pub fn write(self, texel: [u32; 4], bytes: &mut [u8]) {
        let float = texel.map(f32::from_bits);
        let is_whole = self.is_whole();
        let scaled = |part: usize, bits: u32| -> u32 {
            if is_whole {
                return texel[part].min((1 << bits) - 1);
            }
            let most = ((1u32 << bits) - 1) as f32;
            (float[part].clamp(0.0, 1.0) * most).round_ties_even() as u32
        };
        let short = |bytes: &mut [u8], value: u32| {
            bytes[..2].copy_from_slice(&(value as u16).to_ne_bytes());
        };
        match self.kind {
            UNSIGNED_SHORT_4_4_4_4 => {
                let word = scaled(0, 4) << 12 | scaled(1, 4) << 8 | scaled(2, 4) << 4;
                return short(bytes, word | scaled(3, 4));
            }
            UNSIGNED_SHORT_5_5_5_1 => {
                let word = scaled(0, 5) << 11 | scaled(1, 5) << 6 | scaled(2, 5) << 1;
                return short(bytes, word | scaled(3, 1));
            }
            UNSIGNED_SHORT_5_6_5 => {
                let word = scaled(0, 5) << 11 | scaled(1, 6) << 5 | scaled(2, 5);
                return short(bytes, word);
            }
            UNSIGNED_INT_2_10_10_10_REV => {
                let word = scaled(0, 10) | scaled(1, 10) << 10 | scaled(2, 10) << 20;
                let word = word | scaled(3, 2) << 30;
                bytes[..4].copy_from_slice(&word.to_ne_bytes());
                return;
            }
            UNSIGNED_INT_10F_11F_11F_REV => {
                let word = float_to_small(float[0], 6)
                    | float_to_small(float[1], 6) << 11
                    | float_to_small(float[2], 5) << 22;
                bytes[..4].copy_from_slice(&word.to_ne_bytes());
                return;
            }
            UNSIGNED_INT_5_9_9_9_REV => {
                let word = pack_shared([float[0], float[1], float[2]]);
                bytes[..4].copy_from_slice(&word.to_ne_bytes());
                return;
            }
            _ => {}
        }
        let count = self.parts();
        let from = |at: usize| match (self.base, at) {
            (ALPHA, _) | (LUMINANCE_ALPHA, 1) => 3,
            _ => at,
        };
        for at in 0..count {
            let part = from(at);
            match self.kind {
                UNSIGNED_BYTE if is_whole => bytes[at] = texel[part].min(255) as u8,
                UNSIGNED_BYTE => bytes[at] = scaled(part, 8) as u8,
                BYTE if is_whole => bytes[at] = (texel[part] as i32).clamp(-128, 127) as u8,
                BYTE => {
                    let value = float[part].clamp(-1.0, 1.0) * 127.0;
                    bytes[at] = value.round_ties_even() as i8 as u8;
                }
                UNSIGNED_SHORT if is_whole => short(&mut bytes[at * 2..], texel[part].min(65535)),
                UNSIGNED_SHORT => short(&mut bytes[at * 2..], scaled(part, 16)),
                SHORT => {
                    let value = (texel[part] as i32).clamp(-32768, 32767);
                    short(&mut bytes[at * 2..], value as u32);
                }
                HALF_FLOAT | HALF_FLOAT_OES => {
                    short(&mut bytes[at * 2..], float_to_half(float[part]).into());
                }
                _ => bytes[at * 4..at * 4 + 4].copy_from_slice(&texel[part].to_ne_bytes()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn halves_survive() {
        for half in 0..=u16::MAX {
            let value = half_to_float(half);
            if !value.is_nan() {
                assert_eq!(float_to_half(value), half);
            }
        }
        assert_eq!(float_to_half(65536.0), 0x7c00);
    }

    #[test]
    fn small_numbers_survive() {
        for bits in [5, 6] {
            for small in 0..0x1f << bits {
                assert_eq!(float_to_small(small_to_float(small, bits), bits), small);
            }
        }
        for word in [0, 0x0a34_5678, 0xffff_ffff, 0x8000_0101] {
            let parts = unpack_shared(word);
            assert_eq!(unpack_shared(pack_shared(parts)), parts);
        }
    }
}
