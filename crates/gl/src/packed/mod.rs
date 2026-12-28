//! Unpacks blocks of texels.

mod astc;
mod bc;
mod bptc;
mod etc;

/// The most texels a block has.
pub const TEXELS: usize = 144;

/// How blocks of texels are packed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Packing {
    /// DXT1.
    Bc1 {
        /// Whether texels can be transparent.
        has_alpha: bool,
    },
    /// DXT3.
    Bc2,
    /// DXT5.
    Bc3,
    /// RGTC with one part.
    Bc4 {
        /// Whether numbers have a sign.
        is_signed: bool,
    },
    /// RGTC with two parts.
    Bc5 {
        /// Whether numbers have a sign.
        is_signed: bool,
    },
    /// BPTC with floating point numbers.
    Bc6 {
        /// Whether numbers have a sign.
        is_signed: bool,
    },
    /// BPTC.
    Bc7,
    /// ETC1.
    Etc1,
    /// ETC2 without alpha.
    Etc2,
    /// ETC2 with texels that are transparent or not.
    Etc2Punch,
    /// ETC2 with alpha.
    Etc2Alpha,
    /// EAC with one part.
    Eac {
        /// Whether numbers have a sign.
        is_signed: bool,
    },
    /// EAC with two parts.
    EacPair {
        /// Whether numbers have a sign.
        is_signed: bool,
    },
    /// ASTC with numbers from 0 to 1.
    Astc {
        /// Texels across.
        width: u8,
        /// Texels down.
        height: u8,
        /// Whether colors are encoded as sRGB.
        is_srgb: bool,
    },
}

/// Reads eight bytes, the first of which is the lowest.
fn low_word(block: &[u8]) -> u64 {
    let mut own = [0; 8];
    own.copy_from_slice(&block[..8]);
    u64::from_le_bytes(own)
}

/// Reads sixteen bytes, the first of which is the lowest.
fn low_double(block: &[u8]) -> u128 {
    let mut own = [0; 16];
    own.copy_from_slice(&block[..16]);
    u128::from_le_bytes(own)
}

impl Packing {
    /// Returns the texels of a block across and down.
    pub const fn block(self) -> (u32, u32) {
        match self {
            Packing::Astc { width, height, .. } => (width as u32, height as u32),
            _ => (4, 4),
        }
    }

    /// Returns the bytes of a block.
    pub const fn bytes(self) -> usize {
        match self {
            Packing::Bc1 { .. }
            | Packing::Bc4 { .. }
            | Packing::Etc1
            | Packing::Etc2
            | Packing::Etc2Punch
            | Packing::Eac { .. } => 8,
            _ => 16,
        }
    }

    /// Reports whether texels need more than eight bits.
    pub const fn is_wide(self) -> bool {
        matches!(
            self,
            Packing::Bc4 { is_signed: true }
                | Packing::Bc5 { is_signed: true }
                | Packing::Bc6 { .. }
                | Packing::Eac { .. }
                | Packing::EacPair { .. }
        )
    }

    /// Unpacks a block of a packing that is not wide. Rows follow each other.
    pub fn unpack(self, block: &[u8], out: &mut [[u8; 4]; TEXELS]) {
        match self {
            Packing::Bc1 { has_alpha } => bc::colors(block, out, true, has_alpha),
            Packing::Bc2 => {
                bc::colors(&block[8..], out, false, false);
                let alphas = low_word(block);
                for (at, texel) in out.iter_mut().enumerate().take(16) {
                    texel[3] = (alphas >> (at * 4) & 15) as u8 * 17;
                }
            }
            Packing::Bc3 => {
                bc::colors(&block[8..], out, false, false);
                bc::ramp(block, out, 3);
            }
            Packing::Bc4 { .. } | Packing::Bc5 { .. } => {
                out[..16].fill([0, 0, 0, 255]);
                bc::ramp(block, out, 0);
                if matches!(self, Packing::Bc5 { .. }) {
                    bc::ramp(&block[8..], out, 1);
                }
            }
            Packing::Bc7 => bptc::colors(low_double(block), out),
            Packing::Etc1 => etc::colors(block, out, etc::Flavor::Old),
            Packing::Etc2 => etc::colors(block, out, etc::Flavor::Opaque),
            Packing::Etc2Punch => etc::colors(block, out, etc::Flavor::Punch),
            Packing::Etc2Alpha => {
                etc::colors(&block[8..], out, etc::Flavor::Opaque);
                etc::alphas(block, out);
            }
            Packing::Astc {
                width,
                height,
                is_srgb,
            } => {
                let size = [width.into(), height.into()];
                astc::colors(low_double(block), size, is_srgb, out);
            }
            Packing::Bc6 { .. } | Packing::Eac { .. } | Packing::EacPair { .. } => {}
        }
    }

    /// Unpacks a block of a wide packing to the bits of `f32`.
    pub fn unpack_wide(self, block: &[u8], out: &mut [[u32; 4]; TEXELS]) {
        out[..16].fill([0, 0, 0, crate::format::ONE]);
        match self {
            Packing::Bc4 { .. } => bc::signed_ramp(block, out, 0),
            Packing::Bc5 { .. } => {
                bc::signed_ramp(block, out, 0);
                bc::signed_ramp(&block[8..], out, 1);
            }
            Packing::Bc6 { is_signed } => bptc::floats(low_double(block), is_signed, out),
            Packing::Eac { is_signed } => etc::numbers(block, is_signed, out, 0),
            Packing::EacPair { is_signed } => {
                etc::numbers(block, is_signed, out, 0);
                etc::numbers(&block[8..], is_signed, out, 1);
            }
            _ => {}
        }
    }
}
