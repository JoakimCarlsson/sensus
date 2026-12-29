//! Writes the units of a stream and the headers of sequences and frames.

use crate::{Layout, Meaning};

/// The kind of units that hold the header of a sequence.
pub(super) const SEQUENCE_UNIT: u8 = 1;
/// The kind of units that hold the header of a frame and its tiles.
pub(super) const FRAME_UNIT: u8 = 6;

/// The levels: their number, the most pixels, pixels in a row and rows of a
/// picture, and the most pixels a second.
const LEVELS: [(u8, u64, u32, u32, u64); 12] = [
    (0, 147_456, 2048, 1152, 4_423_680),
    (1, 278_784, 2816, 1584, 8_363_520),
    (4, 665_856, 4352, 2448, 19_975_680),
    (5, 1_065_024, 5504, 3096, 31_950_720),
    (8, 2_359_296, 6144, 3456, 70_778_880),
    (9, 2_359_296, 6144, 3456, 141_557_760),
    (12, 8_912_896, 8192, 4352, 267_386_880),
    (13, 8_912_896, 8192, 4352, 534_773_760),
    (14, 8_912_896, 8192, 4352, 1_069_547_520),
    (16, 35_651_584, 16384, 8704, 1_069_547_520),
    (17, 35_651_584, 16384, 8704, 2_139_095_040),
    (18, 35_651_584, 16384, 8704, 4_278_190_080),
];

/// The number of the level without limits.
const NO_LEVEL: u8 = 31;

/// Returns the least level from an asked one on that holds pictures of a size
/// at a rate.
pub(super) fn level_of(asked: u8, (width, height): (u32, u32), rate: f64) -> u8 {
    let pixels = u64::from(width) * u64::from(height);
    let speed = (pixels as f64 * rate) as u64;
    LEVELS
        .iter()
        .find(|(level, area, across, down, most)| {
            *level >= asked
                && pixels <= *area
                && width <= *across
                && height <= *down
                && speed <= *most
        })
        .map_or(NO_LEVEL, |own| own.0)
}

/// Writes bits, the highest first.
#[derive(Default)]
struct Bits {
    /// The bytes, of which the last one may not be full.
    out: Vec<u8>,
    /// How many bits of the last byte are not used.
    free: u32,
}

impl Bits {
    /// Writes a bit.
    fn flag(&mut self, value: bool) {
        if self.free == 0 {
            self.out.push(0);
            self.free = 8;
        }
        self.free -= 1;
        if let Some(last) = self.out.last_mut() {
            *last |= u8::from(value) << self.free;
        }
    }

    /// Writes the lowest bits of a number.
    fn put(&mut self, value: u32, bits: u32) {
        for at in (0..bits).rev() {
            self.flag(value >> at & 1 == 1);
        }
    }
}

/// Adds a unit, with the layer of time if there are several.
pub(super) fn unit(out: &mut Vec<u8>, kind: u8, layer: Option<u8>, content: &[u8]) {
    out.push(kind << 3 | u8::from(layer.is_some()) << 2 | 2);
    if let Some(layer) = layer {
        out.push(layer << 5);
    }
    let mut size = content.len();
    loop {
        let more = size >= 128;
        out.push((size & 127) as u8 | u8::from(more) << 7);
        size >>= 7;
        if !more {
            break;
        }
    }
    out.extend_from_slice(content);
}

/// What the header of a sequence says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Stream {
    /// Pixels in a row.
    pub width: u32,
    /// Rows.
    pub height: u32,
    /// The bits of samples.
    pub depth: u8,
    /// How many colour samples there are: half or all.
    pub layout: Layout,
    /// What the samples mean.
    pub meaning: Meaning,
    /// The level.
    pub level: u8,
    /// How many layers of time there are.
    pub layers: u8,
}

impl Stream {
    /// Returns the profile.
    fn profile(&self) -> u32 {
        u32::from(self.layout == Layout::Full)
    }

    /// Returns the content of the header of the sequence.
    pub fn header(&self) -> Vec<u8> {
        let mut bits = Bits::default();
        bits.put(self.profile(), 3);
        bits.put(0, 4);
        let points = u32::from(self.layers);
        bits.put(points - 1, 5);
        for point in 0..points {
            let idc = match self.layers {
                1 => 0,
                layers => 1 << 8 | ((1 << (u32::from(layers) - point)) - 1),
            };
            bits.put(idc, 12);
            bits.put(self.level.into(), 5);
            if self.level > 7 {
                bits.flag(false);
            }
        }
        let width = 32 - (self.width - 1).leading_zeros().min(31);
        let height = 32 - (self.height - 1).leading_zeros().min(31);
        bits.put(width - 1, 4);
        bits.put(height - 1, 4);
        bits.put(self.width - 1, width);
        bits.put(self.height - 1, height);
        bits.put(0, 11);
        bits.put(0b010, 3);
        bits.flag(self.depth > 8);
        if self.profile() == 0 {
            bits.flag(false);
        }
        let Meaning {
            primaries,
            transfer,
            mut matrix,
            is_full,
        } = self.meaning;
        if matrix == 0 && self.layout != Layout::Full {
            matrix = 2;
        }
        bits.flag(true);
        bits.put(primaries.into(), 8);
        bits.put(transfer.into(), 8);
        bits.put(matrix.into(), 8);
        if (primaries, transfer, matrix) != (1, 13, 0) {
            bits.flag(is_full);
            if self.profile() == 0 {
                bits.put(0, 2);
            }
        }
        bits.put(0, 2);
        bits.flag(true);
        bits.out
    }

    /// Returns the content of an `av1C` box.
    pub fn setup(&self) -> Vec<u8> {
        let half = u8::from(self.layout == Layout::Half);
        let mut out = vec![
            0x81,
            (self.profile() as u8) << 5 | self.level,
            u8::from(self.depth > 8) << 6 | half << 3 | half << 2,
            0,
        ];
        unit(&mut out, SEQUENCE_UNIT, None, &self.header());
        out
    }
}

/// How the tiles of frames are laid out.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Layout2d {
    /// The least power of two of the number of columns.
    least_columns: u32,
    /// The most.
    most_columns: u32,
    /// The power that is used.
    columns: u32,
    /// The least power of two of the number of rows.
    least_rows: u32,
    /// The most.
    most_rows: u32,
    /// The power that is used.
    rows: u32,
}

impl Layout2d {
    /// Chooses tiles for a picture of superblocks and about some number of
    /// threads.
    pub fn new((width, height): (u32, u32), threads: usize) -> Layout2d {
        let across = width.div_ceil(64);
        let down = height.div_ceil(64);
        let log2 = |size: u32, target: u32| {
            let mut bits = 0u32;
            while size << bits < target {
                bits += 1;
            }
            bits
        };
        let least_columns = log2(64, across);
        let least = least_columns.max(log2(2304, across * down));
        let most_columns = log2(1, across.min(64));
        let most_rows = log2(1, down.min(64));
        let wanted = log2(1, threads as u32);
        let columns = wanted.div_ceil(2).clamp(least_columns, most_columns);
        let least_rows = least.saturating_sub(columns);
        let rows = wanted
            .saturating_sub(columns)
            .clamp(least_rows.min(most_rows), most_rows);
        Layout2d {
            least_columns,
            most_columns,
            columns,
            least_rows,
            most_rows,
            rows,
        }
    }
}

/// What the header of a frame says that changes from frame to frame.
#[derive(Clone, Copy, Debug)]
pub(super) struct FrameHead {
    /// Whether it needs no others.
    pub is_key: bool,
    /// The slots it is put into, as bits.
    pub refresh: u8,
    /// The slots of the seven references.
    pub slots: [u8; 7],
    /// The index of the quantizer.
    pub quantizer: u8,
    /// The filter for parts of pixels of all blocks: 0 for the usual one, 2
    /// for the sharp one.
    pub filter: u8,
    /// How strongly edges of blocks are smoothed: of brightness across and
    /// down, then of both colours.
    pub levels: [u8; 4],
    /// The damping of the directional filter, from 3 to 6.
    pub damping: u8,
    /// The strengths of the directional filter for brightness and colours.
    pub cdef: [[u8; 2]; 2],
}

impl FrameHead {
    /// Returns the bytes of the header, with the tile whose chances are kept.
    pub fn bytes(&self, tiles: &Layout2d, kept: u32) -> Vec<u8> {
        let mut bits = Bits::default();
        bits.flag(false);
        bits.put(u32::from(!self.is_key), 2);
        bits.flag(true);
        if !self.is_key {
            bits.flag(false);
        }
        bits.put(0, 2);
        if !self.is_key {
            bits.put(0, 3);
            bits.put(self.refresh.into(), 8);
            for slot in self.slots {
                bits.put(slot.into(), 3);
            }
        }
        bits.flag(false);
        if !self.is_key {
            bits.put(u32::from(self.filter) << 1, 5);
        }
        bits.flag(false);
        bits.flag(true);
        for (used, least, most) in [
            (tiles.columns, tiles.least_columns, tiles.most_columns),
            (tiles.rows, tiles.least_rows, tiles.most_rows),
        ] {
            for _ in least..used {
                bits.flag(true);
            }
            if used < most {
                bits.flag(false);
            }
        }
        if tiles.columns + tiles.rows > 0 {
            bits.put(kept, tiles.columns + tiles.rows);
            bits.put(3, 2);
        }
        bits.put(self.quantizer.into(), 8);
        bits.put(0, 3);
        bits.put(0, 1);
        bits.put(0, 1);
        bits.put(0, 1);
        let [across, down, blue, red] = self.levels.map(u32::from);
        bits.put(across, 6);
        bits.put(down, 6);
        if across > 0 || down > 0 {
            bits.put(blue, 6);
            bits.put(red, 6);
        }
        bits.put(0, 3);
        bits.flag(false);
        bits.put(u32::from(self.damping) - 3, 2);
        bits.put(0, 2);
        for [first, second] in self.cdef {
            bits.put(first.into(), 4);
            bits.put(second.into(), 2);
        }
        bits.flag(false);
        if !self.is_key {
            bits.flag(false);
        }
        bits.flag(true);
        if !self.is_key {
            bits.put(0, 7);
        }
        bits.out
    }
}
