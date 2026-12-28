//! How the bits of a frame are shared between bands, section 4.3.3 of RFC 6716.
//! Bits are counted in eighths.

use super::BANDS;
use super::energy::FINEST;
use super::tables::*;
use crate::opus::range::Code;

/// One bit.
pub const BIT: i32 = 8;

/// How the bits are shared.
#[derive(Clone, Debug)]
pub struct Allocation {
    /// The bits for the shape of each band.
    pub shape: [i32; BANDS],
    /// How many whole bits refine the energy of each band, for each channel.
    pub fine: [i32; BANDS],
    /// Which bands get left over bits last.
    pub late: [bool; BANDS],
    /// Bits that no band can use yet.
    pub balance: i32,
    /// The end of the bands with bits for their shape.
    pub coded: usize,
    /// The band from which both channels share one shape.
    pub intensity: usize,
    /// Whether channels are coded apart.
    pub dual: bool,
}

/// How whoever writes a frame wants its bits to be shared.
#[derive(Clone, Copy, Debug, Default)]
pub struct Wishes {
    /// How many times each band gets more bits than usual.
    pub boosts: [i32; BANDS],
    /// The tilt from low bands to high ones, from 0 to 10; 5 is none.
    pub trim: i32,
    /// The end of the bands that had bits for their shape in the last frame.
    pub coded: usize,
    /// The last band that is worth coding.
    pub loudest: usize,
    /// The band from which both channels share one shape.
    pub intensity: usize,
    /// Whether channels are coded apart.
    pub dual: bool,
}

impl Wishes {
    /// Reports whether a band is worth the bits it would get.
    fn keeps(&self, shape: Shape, band: usize, bits: i32) -> bool {
        let depth = match band {
            0..17 => 0,
            _ if band < self.coded => 7,
            _ => 9,
        };
        let least = (depth * (shape.channels * shape.width(band)) as i32 * BIT) >> 4;
        band < shape.start + 2 || bits > least && band <= self.loudest
    }
}

/// What a frame is like.
#[derive(Clone, Copy, Debug)]
pub struct Shape {
    /// The first band.
    pub start: usize,
    /// The end of the bands.
    pub end: usize,
    /// How many channels are coded.
    pub channels: usize,
    /// The logarithm of the size in units of 2.5 ms.
    pub size: usize,
}

impl Shape {
    /// Returns how many coefficients a band has.
    pub fn width(&self, band: usize) -> usize {
        (EDGES[band + 1] - EDGES[band]) << self.size
    }

    /// Returns the most bits each band can use.
    fn caps(&self) -> [i32; BANDS] {
        let caps = &CAPS[2 * self.size + self.channels - 1];
        std::array::from_fn(|band| {
            ((i32::from(caps[band]) + 64) * (self.channels * self.width(band)) as i32) >> 2
        })
    }
}

/// Codes which bands get more bits than usual, and returns that with the bits
/// that are left of the frame. `wanted` tells how many times each gets more.
fn boosts(
    range: &mut impl Code,
    shape: Shape,
    caps: &[i32; BANDS],
    wanted: &[i32; BANDS],
) -> ([i32; BANDS], i32) {
    let mut boosts = [0; BANDS];
    let mut total = range.total() * BIT;
    let mut cost = 6;
    for band in shape.start..shape.end {
        let width = (shape.channels * shape.width(band)) as i32;
        let step = (width * BIT).min(width.max(6 * BIT));
        let mut next = cost;
        let mut left = wanted[band];
        while range.used_eighths() + next * BIT < total && boosts[band] < caps[band] {
            if !range.flag(next as u32, left > 0) {
                break;
            }
            left -= 1;
            boosts[band] += step;
            total -= step;
            next = 1;
        }
        if boosts[band] > 0 {
            cost = (cost - 1).max(2);
        }
    }
    (boosts, total)
}

/// Adds up what bands get if they want `wanted`: from the highest band that gets
/// its least amount down each gets what it wants, the ones above at most a bit
/// for each channel.
fn settle(
    shape: Shape,
    caps: &[i32; BANDS],
    least: &[i32; BANDS],
    wanted: impl Fn(usize) -> i32,
) -> ([i32; BANDS], i32) {
    let floor = shape.channels as i32 * BIT;
    let mut bits = [0; BANDS];
    let mut enough = false;
    for band in (shape.start..shape.end).rev() {
        let wants = wanted(band);
        enough |= wants >= least[band];
        bits[band] = if enough {
            wants
        } else if wants >= floor {
            floor
        } else {
            0
        }
        .min(caps[band]);
    }
    let sum = bits[shape.start..shape.end].iter().sum();
    (bits, sum)
}

impl Allocation {
    /// Codes what steers the allocation and shares out the bits. `reserved` are
    /// kept for what follows the shapes.
    pub fn code(
        range: &mut impl Code,
        shape: Shape,
        transient: bool,
        wishes: &Wishes,
    ) -> (Self, i32) {
        let caps = shape.caps();
        let (boosts, left) = boosts(range, shape, &caps, &wishes.boosts);
        let trim = if range.used_eighths() + 6 * BIT <= left {
            range.symbol(&TRIM, 7, wishes.trim as usize) as i32
        } else {
            5
        };
        let mut total = range.total() * BIT - range.used_eighths() - 1;
        let size = shape.size as i32;
        let reserved = if transient && size >= 2 && total >= (size + 2) * BIT {
            BIT
        } else {
            0
        };
        total -= reserved;
        let allocation = Self::share(range, shape, &caps, &boosts, trim, total.max(0), wishes);
        (allocation, reserved)
    }

    /// Shares out `total` bits.
    fn share<C: Code>(
        range: &mut C,
        shape: Shape,
        caps: &[i32; BANDS],
        boosts: &[i32; BANDS],
        trim: i32,
        mut total: i32,
        wishes: &Wishes,
    ) -> Self {
        let Shape {
            start,
            end,
            channels,
            size,
        } = shape;
        let count = channels as i32;
        let skip_bit = if total >= BIT { BIT } else { 0 };
        total -= skip_bit;
        let (mut intensity_bits, mut dual_bit) = (0, 0);
        if channels == 2 && LOG_COUNT[end - start] <= total {
            intensity_bits = LOG_COUNT[end - start];
            total -= intensity_bits;
            if total >= BIT {
                dual_bit = BIT;
                total -= dual_bit;
            }
        }
        let mut least = [0; BANDS];
        let mut tilt = [0; BANDS];
        for band in start..end {
            let narrow = (EDGES[band + 1] - EDGES[band]) as i32;
            least[band] = (count * BIT).max((((3 * narrow) << size) * BIT) >> 4);
            tilt[band] = (count
                * narrow
                * (trim - 5 - size as i32)
                * (end - band - 1) as i32
                * (BIT << size))
                >> 6;
            if narrow << size == 1 {
                tilt[band] -= count * BIT;
            }
        }
        let at_quality = |quality: usize, band: usize| {
            let narrow = (EDGES[band + 1] - EDGES[band]) as i32;
            let bits = ((count * narrow * i32::from(ALLOCATION[quality][band])) << size) >> 2;
            if bits > 0 {
                (bits + tilt[band]).max(0)
            } else {
                0
            }
        };
        let (mut low, mut high) = (1, ALLOCATION.len() - 1);
        while low <= high {
            let middle = (low + high) / 2;
            let wanted = |band: usize| at_quality(middle, band) + boosts[band];
            if settle(shape, caps, &least, wanted).1 > total {
                high = middle - 1;
            } else {
                low = middle + 1;
            }
        }
        let quality = low - 1;
        let mut base = [0; BANDS];
        let mut more = [0; BANDS];
        let mut unskipped = start;
        for band in start..end {
            base[band] = at_quality(quality, band);
            if quality > 0 {
                base[band] += boosts[band];
            }
            let next = if low < ALLOCATION.len() {
                at_quality(low, band)
            } else if caps[band] > 0 {
                (caps[band] + tilt[band]).max(0)
            } else {
                0
            };
            more[band] = (next + boosts[band] - base[band]).max(0);
            if boosts[band] > 0 {
                unskipped = band;
            }
        }
        let between = |part: i32| move |band: usize| base[band] + ((part * more[band]) >> 6);
        let (mut low, mut high) = (0, 64);
        for _ in 0..6 {
            let middle = (low + high) / 2;
            if settle(shape, caps, &least, between(middle)).1 > total {
                high = middle;
            } else {
                low = middle;
            }
        }
        let (mut bits, mut sum) = settle(shape, caps, &least, between(low));
        let mut coded = end;
        loop {
            let band = coded - 1;
            if band <= unskipped {
                total += skip_bit;
                break;
            }
            let left = total - sum;
            let wide = (EDGES[coded] - EDGES[start]) as i32;
            let each = left / wide;
            let rest = (left - each * wide - (EDGES[band] - EDGES[start]) as i32).max(0);
            let mut gets = bits[band] + each * (EDGES[coded] - EDGES[band]) as i32 + rest;
            if gets >= least[band].max((count + 1) * BIT) {
                let stays = C::WRITES && wishes.keeps(shape, band, gets);
                if range.flag(1, stays) {
                    break;
                }
                sum += BIT;
                gets -= BIT;
            }
            sum -= bits[band] + intensity_bits;
            if intensity_bits > 0 {
                intensity_bits = LOG_COUNT[band - start];
            }
            sum += intensity_bits;
            bits[band] = if gets >= count * BIT { count * BIT } else { 0 };
            sum += bits[band];
            coded -= 1;
        }
        let intensity = if intensity_bits > 0 {
            let wanted = wishes.intensity.clamp(start, coded) - start;
            start + range.uniform((coded + 1 - start) as u32, wanted as u32) as usize
        } else {
            0
        };
        if intensity <= start {
            total += dual_bit;
            dual_bit = 0;
        }
        let dual = dual_bit > 0 && range.flag(1, wishes.dual);
        let mut left = total - sum;
        let wide = (EDGES[coded] - EDGES[start]) as i32;
        let each = left / wide;
        left -= each * wide;
        for band in start..coded {
            let narrow = (EDGES[band + 1] - EDGES[band]) as i32;
            let rest = left.min(narrow);
            bits[band] += each * narrow + rest;
            left -= rest;
        }
        let mut allocation = Allocation {
            shape: bits,
            fine: [0; BANDS],
            late: [false; BANDS],
            balance: 0,
            coded,
            intensity,
            dual,
        };
        for (band, &cap) in caps.iter().enumerate().take(end).skip(start) {
            allocation.refine(shape, band, cap);
        }
        allocation
    }

    /// Takes bits for the energy of a band from those for its shape.
    fn refine(&mut self, shape: Shape, band: usize, cap: i32) {
        let count = shape.channels as i32;
        let mut bits = self.shape[band];
        if band >= self.coded {
            self.fine[band] = bits / (count * BIT);
            self.shape[band] = 0;
            self.late[band] = self.fine[band] < 1;
            return;
        }
        let width = shape.width(band) as i32;
        bits += self.balance;
        let mut excess;
        let mut fine = 0;
        if width > 1 {
            excess = (bits - cap).max(0);
            bits -= excess;
            let joint = count == 2 && width > 2 && !self.dual && band < self.intensity;
            let freedom = count * width + i32::from(joint);
            let logs = freedom * (LOG_WIDTH[band] + shape.size as i32 * BIT);
            let mut offset = (logs >> 1) - freedom * 21;
            if width == 2 {
                offset += (freedom * BIT) >> 2;
            }
            if bits + offset < freedom * 2 * BIT {
                offset += logs >> 2;
            } else if bits + offset < freedom * 3 * BIT {
                offset += logs >> 3;
            }
            fine = ((bits + offset + freedom * BIT / 2) / (freedom * BIT)).max(0);
            if count * fine > bits / BIT {
                fine = bits / (count * BIT);
            }
            fine = fine.min(FINEST);
            self.late[band] = fine * freedom * BIT >= bits + offset;
            bits -= count * fine * BIT;
        } else {
            excess = (bits - count * BIT).max(0);
            bits -= excess;
            self.late[band] = true;
        }
        if excess > 0 {
            let more = (excess / (count * BIT)).min(FINEST - fine);
            fine += more;
            let spent = more * count * BIT;
            self.late[band] = spent >= excess - self.balance;
            excess -= spent;
        }
        self.balance = excess;
        self.shape[band] = bits;
        self.fine[band] = fine;
    }
}
