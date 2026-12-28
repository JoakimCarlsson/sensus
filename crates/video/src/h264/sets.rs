//! Parameter sets, which say how sequences and pictures are coded.

use super::bits::Bits;
use super::tables::{
    STEPS, WEIGHTS_INTER, WEIGHTS_INTRA, WIDE_STEPS, WIDE_WEIGHTS_INTER, WIDE_WEIGHTS_INTRA,
    ZIGZAG, ZIGZAG_WIDE,
};
use crate::{Broken, Layout, Meaning};

/// The most macroblocks a picture may have, which is what level 6.2 allows.
const LARGEST: u32 = 139_264;

/// Weights of coefficients as they are scanned: six lists for blocks of four
/// by four and six for blocks of eight by eight.
#[derive(Clone, PartialEq, Eq)]
pub struct Weights {
    /// Y, Cb and Cr within pictures, then between them.
    small: [[u8; 16]; 6],
    /// Y within and between pictures, then the same for Cb and Cr.
    wide: [[u8; 64]; 6],
}

impl Weights {
    /// Weights that change nothing.
    const FLAT: Weights = Weights {
        small: [[16; 16]; 6],
        wide: [[16; 64]; 6],
    };

    /// The weights the standard proposes.
    const DEFAULT: Weights = Weights {
        small: [
            WEIGHTS_INTRA,
            WEIGHTS_INTRA,
            WEIGHTS_INTRA,
            WEIGHTS_INTER,
            WEIGHTS_INTER,
            WEIGHTS_INTER,
        ],
        wide: [
            WIDE_WEIGHTS_INTRA,
            WIDE_WEIGHTS_INTER,
            WIDE_WEIGHTS_INTRA,
            WIDE_WEIGHTS_INTER,
            WIDE_WEIGHTS_INTRA,
            WIDE_WEIGHTS_INTER,
        ],
    };

    /// Reads weights, of which `wide` lists are for large blocks. The first of
    /// a kind come from `before` if they are missing.
    fn read(bits: &mut Bits, wide: usize, before: &Weights) -> Weights {
        let mut weights = before.clone();
        for at in 0..6 {
            weights.small[at] = match bits.flag() {
                true => list(bits, &Weights::DEFAULT.small[at]),
                false if at % 3 == 0 => before.small[at],
                false => weights.small[at - 1],
            };
        }
        for at in 0..wide {
            weights.wide[at] = match bits.flag() {
                true => list(bits, &Weights::DEFAULT.wide[at]),
                false if at < 2 => before.wide[at],
                false => weights.wide[at - 2],
            };
        }
        for at in wide.max(2)..6 {
            weights.wide[at] = weights.wide[at - 2];
        }
        weights
    }
}

/// Reads a list of weights, or takes `usual` if it says so.
fn list<const COUNT: usize>(bits: &mut Bits, usual: &[u8; COUNT]) -> [u8; COUNT] {
    let mut out = [0; COUNT];
    let mut last = 8;
    let mut next = 8;
    for (at, weight) in out.iter_mut().enumerate() {
        if next != 0 {
            next = (last + bits.signed().rem_euclid(256)) % 256;
            if at == 0 && next == 0 {
                return *usual;
            }
        }
        if next != 0 {
            last = next;
        }
        *weight = last as u8;
    }
    out
}

/// What levels are multiplied with, for each quantizer, by place.
pub struct Scales {
    /// For blocks of four by four; in the order of [`Weights`].
    pub small: [Vec<[i32; 16]>; 6],
    /// For blocks of eight by eight.
    pub wide: [Vec<[i32; 64]>; 6],
}

impl Scales {
    /// Multiplies weights with the steps of all quantizers up to `most`.
    fn new(weights: &Weights, most: usize) -> Scales {
        let small = |at: usize| {
            let scale = |quantizer: usize| {
                let mut out = [0; 16];
                for (&to, &weight) in ZIGZAG.iter().zip(&weights.small[at]) {
                    let kind = small_kind(usize::from(to));
                    let step = i32::from(STEPS[quantizer % 6][kind]);
                    out[usize::from(to)] = (i32::from(weight) * step) << (quantizer / 6);
                }
                out
            };
            (0..=most).map(scale).collect()
        };
        let wide = |at: usize| {
            let scale = |quantizer: usize| {
                let mut out = [0; 64];
                for (&to, &weight) in ZIGZAG_WIDE.iter().zip(&weights.wide[at]) {
                    let step = i32::from(WIDE_STEPS[quantizer % 6][wide_kind(usize::from(to))]);
                    out[usize::from(to)] = (i32::from(weight) * step) << (quantizer / 6);
                }
                out
            };
            (0..=most).map(scale).collect()
        };
        Scales {
            small: std::array::from_fn(small),
            wide: std::array::from_fn(wide),
        }
    }
}

/// Returns which of the [`STEPS`] a place in a block of four by four has.
pub const fn small_kind(place: usize) -> usize {
    match (place / 4 % 2, place % 2) {
        (0, 0) => 0,
        (1, 1) => 1,
        _ => 2,
    }
}

/// Returns which of the [`WIDE_STEPS`] a place in a block of eight by eight
/// has.
pub const fn wide_kind(place: usize) -> usize {
    match (place / 8 % 4, place % 4) {
        (0, 0) => 0,
        (1 | 3, 1 | 3) => 1,
        (2, 2) => 2,
        (0, 1 | 3) | (1 | 3, 0) => 3,
        (0, 2) | (2, 0) => 4,
        _ => 5,
    }
}

/// How a sequence is coded.
#[derive(Clone, PartialEq, Eq)]
pub struct Sequence {
    /// The colour samples of a macroblock; [`Layout::Gray`] also for those
    /// whose colours are coded as three pictures.
    pub chroma: Layout,
    /// Whether the three colours are coded as pictures of their own.
    pub is_separate: bool,
    /// The bits of samples of brightness.
    pub depth: u8,
    /// The bits of samples of colour.
    pub color_depth: u8,
    /// Whether the smallest quantizer stands for no loss.
    pub has_lossless: bool,
    /// The weights of coefficients, if there are any.
    weights: Option<Weights>,
    /// How many bits the number of a frame has.
    pub frame_bits: u32,
    /// How the order in which pictures are shown is written.
    pub order: Order,
    /// How many frames are kept for reference.
    pub kept: u32,
    /// Whether numbers of frames may be left out.
    pub has_gaps: bool,
    /// How many macroblocks are in a row.
    pub width: u32,
    /// How many rows of macroblocks a frame has.
    pub height: u32,
    /// Whether there are no fields.
    pub is_progressive: bool,
    /// Whether pairs of macroblocks choose between frame and field.
    pub is_adaptive: bool,
    /// Whether derived motion is the same for blocks of eight by eight.
    pub is_direct_wide: bool,
    /// How many samples are cut off left, right, at the top and the bottom.
    pub crop: [u32; 4],
    /// What the samples mean.
    pub meaning: Meaning,
    /// How many frames there may be to wait for others or be referred to.
    pub held: usize,
    /// How many frames may come before one that is shown earlier, if that is
    /// known.
    pub reordered: Option<usize>,
}

/// How the order in which pictures are shown is written.
#[derive(Clone, PartialEq, Eq)]
pub enum Order {
    /// As the low bits of a number, which are this many.
    Bits(u32),
    /// As differences from what is expected.
    Cycle {
        /// Whether there never are differences.
        is_exact: bool,
        /// What is added for pictures nothing refers to.
        unreferenced: i32,
        /// How much later the bottom field is.
        bottom: i32,
        /// How much later each frame of a cycle is than the one before.
        steps: Vec<i32>,
    },
    /// It is that of decoding.
    Decoding,
}

/// Returns whether a profile writes which colours it has.
fn is_high(profile: u32) -> bool {
    matches!(
        profile,
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
    )
}

impl Sequence {
    /// Reads a set and its number.
    ///
    /// # Errors
    ///
    /// Fails when it says what cannot be.
    pub fn read(data: &[u8]) -> Result<(usize, Sequence), Broken> {
        let mut bits = Bits::new(data);
        let profile = bits.take(8);
        let constraints = bits.take(8);
        let level = bits.take(8);
        let id = bits.up_to(31)? as usize;
        let mut chroma = Layout::Half;
        let mut is_separate = false;
        let mut depths = [8; 2];
        let mut has_lossless = false;
        let mut weights = None;
        if is_high(profile) {
            chroma = match bits.up_to(3)? {
                0 => Layout::Gray,
                1 => Layout::Half,
                2 => Layout::HalfWide,
                _ => {
                    is_separate = bits.flag();
                    if is_separate {
                        Layout::Gray
                    } else {
                        Layout::Full
                    }
                }
            };
            for depth in &mut depths {
                *depth = 8 + bits.up_to(6)? as u8;
            }
            if is_separate || chroma == Layout::Gray {
                depths[1] = depths[0];
            }
            has_lossless = bits.flag();
            if bits.flag() {
                let wide = if chroma == Layout::Full || is_separate {
                    6
                } else {
                    2
                };
                weights = Some(Weights::read(&mut bits, wide, &Weights::DEFAULT));
            }
        }
        let frame_bits = 4 + bits.up_to(12)?;
        let order = match bits.up_to(2)? {
            0 => Order::Bits(4 + bits.up_to(12)?),
            1 => {
                let is_exact = bits.flag();
                let unreferenced = bits.signed();
                let bottom = bits.signed();
                let count = bits.up_to(255)?;
                let steps = (0..count).map(|_| bits.signed()).collect();
                Order::Cycle {
                    is_exact,
                    unreferenced,
                    bottom,
                    steps,
                }
            }
            _ => Order::Decoding,
        };
        let kept = bits.up_to(16)?;
        let has_gaps = bits.flag();
        let width = bits.up_to(LARGEST)? + 1;
        let units = bits.up_to(LARGEST)? + 1;
        let is_progressive = bits.flag();
        let height = units * (2 - u32::from(is_progressive));
        if u64::from(width) * u64::from(height) > u64::from(LARGEST) || width.max(height) > 1055 {
            return Err(Broken("the pictures are too large"));
        }
        let is_adaptive = !is_progressive && bits.flag();
        let is_direct_wide = bits.flag();
        let mut crop = [0; 4];
        if bits.flag() {
            let shifts = match chroma {
                Layout::Gray => (0, 0),
                _ => chroma.shifts(),
            };
            let down = shifts.1 + u32::from(!is_progressive);
            for (cut, shift) in crop.iter_mut().zip([shifts.0, shifts.0, down, down]) {
                *cut = bits.up_to(1 << 15)? << shift;
            }
            if crop[0] + crop[1] >= width * 16 || crop[2] + crop[3] >= height * 16 {
                return Err(Broken("the pictures are cut away"));
            }
        }
        if bits.is_over() {
            return Err(Broken("a sequence parameter set is cut off"));
        }
        let blocks = match (level, profile) {
            (0..=10, _) => 396,
            (11, 66 | 77 | 88) if constraints & 16 != 0 => 396,
            (11, _) => 900,
            (12 | 13 | 20, _) => 2376,
            (21, _) => 4752,
            (22 | 30, _) => 8100,
            (31, _) => 18000,
            (32, _) => 20480,
            (40 | 41, _) => 32768,
            (42, _) => 34816,
            (50, _) => 110_400,
            (51 | 52, _) => 184_320,
            _ => 696_320,
        };
        let held = (blocks / (width * height)).min(16).max(kept).max(1) as usize;
        let is_intra = matches!(profile, 44 | 86 | 100 | 110 | 122 | 244) && constraints & 16 != 0;
        let mut set = Sequence {
            chroma,
            is_separate,
            depth: depths[0],
            color_depth: depths[1],
            has_lossless,
            weights,
            frame_bits,
            order,
            kept,
            has_gaps,
            width,
            height,
            is_progressive,
            is_adaptive,
            is_direct_wide,
            crop,
            meaning: Meaning::UNKNOWN,
            held,
            reordered: is_intra.then_some(0),
        };
        if set.order == Order::Decoding {
            set.reordered = Some(0);
        }
        if bits.flag() {
            set.read_usage(&mut bits);
        }
        Ok((id, set))
    }

    /// Reads what is said about the use of the pictures.
    fn read_usage(&mut self, bits: &mut Bits) {
        if bits.flag() && bits.take(8) == 255 {
            bits.skip(32);
        }
        if bits.flag() {
            bits.skip(1);
        }
        if bits.flag() {
            bits.skip(3);
            self.meaning.is_full = bits.flag();
            if bits.flag() {
                self.meaning.primaries = bits.take(8) as u8;
                self.meaning.transfer = bits.take(8) as u8;
                self.meaning.matrix = bits.take(8) as u8;
            }
        }
        if bits.flag() {
            bits.number();
            bits.number();
        }
        if bits.flag() {
            bits.skip(65);
        }
        let has_first = bits.flag();
        if has_first {
            skip_buffer(bits);
        }
        let has_second = bits.flag();
        if has_second {
            skip_buffer(bits);
        }
        if has_first || has_second {
            bits.skip(1);
        }
        bits.skip(1);
        if bits.flag() {
            bits.skip(1);
            for _ in 0..4 {
                bits.number();
            }
            let reordered = bits.number() as usize;
            let held = bits.number() as usize;
            if !bits.is_over() && reordered <= held && held <= 16 {
                self.reordered = Some(reordered);
                self.held = held.max(self.kept as usize).max(1);
            }
        }
    }

    /// Returns how many samples of colour a macroblock has in a row and a
    /// column.
    pub fn color_size(&self) -> (usize, usize) {
        match self.chroma {
            Layout::Gray => (0, 0),
            Layout::Half => (8, 8),
            Layout::HalfWide => (8, 16),
            Layout::Full => (16, 16),
        }
    }

    /// Returns how the pictures look, also those whose colours are coded as
    /// three pictures.
    pub fn layout(&self) -> Layout {
        if self.is_separate {
            Layout::Full
        } else {
            self.chroma
        }
    }

    /// Returns whether pictures of two sequences can refer to each other.
    pub fn is_alike(&self, other: &Sequence) -> bool {
        let key = |set: &Sequence| {
            let depths = (set.depth, set.color_depth);
            (
                set.layout(),
                set.is_separate,
                depths,
                set.width,
                set.height,
                set.is_progressive,
            )
        };
        key(self) == key(other)
    }
}

/// Skips the description of a buffer.
fn skip_buffer(bits: &mut Bits) {
    let count = bits.number().min(31) + 1;
    bits.skip(8);
    for _ in 0..count {
        bits.number();
        bits.number();
        bits.skip(1);
    }
    bits.skip(20);
}

/// Which macroblocks belong to which group of slices.
#[derive(Clone)]
pub enum Groups {
    /// There is one group.
    One,
    /// Runs of these lengths take turns.
    Runs(Vec<u32>),
    /// This many groups are mixed.
    Mixed(u32),
    /// Rectangles from one macroblock to another lie on a last group.
    Boxes(Vec<(u32, u32)>),
    /// The first group grows from picture to picture.
    Growing {
        /// How it grows: 3 out of the middle, 4 by rows, 5 by columns.
        kind: u32,
        /// Whether it grows the other way.
        is_turned: bool,
        /// By how many macroblocks it grows.
        rate: u32,
    },
    /// The group is written for each macroblock.
    Listed(Vec<u8>),
}

/// How pictures are coded.
#[derive(Clone)]
pub struct Set {
    /// The number of the sequence's set.
    pub sequence: usize,
    /// Whether levels are coded arithmetically.
    pub is_arithmetic: bool,
    /// Whether slices say when the bottom field is shown.
    pub has_bottom_order: bool,
    /// The groups of slices.
    pub groups: Groups,
    /// How many pictures the two lists have usually.
    pub usual: [u32; 2],
    /// Whether P slices have weights.
    pub is_weighted: bool,
    /// Whether B slices have weights: 1 for written ones, 2 for those that
    /// follow from the distance.
    pub both_weighted: u32,
    /// The quantizer slices start from.
    pub quantizer: i32,
    /// The second quantizer of slices that switch.
    pub switch_quantizer: i32,
    /// How much the quantizers of the two colours differ.
    pub color_offsets: [i32; 2],
    /// Whether slices say how edges are smoothed.
    pub has_filter: bool,
    /// Whether macroblocks are not predicted from those of other pictures
    /// beside them.
    pub is_constrained: bool,
    /// Whether slices may be there twice.
    pub has_redundant: bool,
    /// Whether macroblocks may have blocks of eight by eight.
    pub has_wide: bool,
    /// Weights of its own.
    weights: Option<PictureWeights>,
}

/// The weights in a picture's set, whose missing ones depend on the sequence.
#[derive(Clone)]
struct PictureWeights {
    /// The bytes of the set.
    data: Vec<u8>,
    /// How many of its bits come before the weights.
    skipped: u32,
}

impl Set {
    /// Reads a set and its number. `is_full` tells whether a sequence has as
    /// many samples of colour as of brightness.
    ///
    /// # Errors
    ///
    /// Fails when it says what cannot be.
    pub fn read(data: &[u8], is_full: impl Fn(usize) -> bool) -> Result<(usize, Set), Broken> {
        let mut bits = Bits::new(data);
        let id = bits.up_to(255)? as usize;
        let sequence = bits.up_to(31)? as usize;
        let is_arithmetic = bits.flag();
        let has_bottom_order = bits.flag();
        let groups = Groups::read(&mut bits)?;
        let usual = [bits.up_to(31)? + 1, bits.up_to(31)? + 1];
        let is_weighted = bits.flag();
        let both_weighted = bits.take(2);
        let quantizer = 26 + bits.signed();
        let switch_quantizer = 26 + bits.signed();
        let mut color_offsets = [bits.signed(); 2];
        let has_filter = bits.flag();
        let is_constrained = bits.flag();
        let has_redundant = bits.flag();
        if bits.is_over() || both_weighted == 3 {
            return Err(Broken("a picture parameter set is broken"));
        }
        let mut has_wide = false;
        let mut weights = None;
        if bits.has_more() {
            has_wide = bits.flag();
            if bits.flag() {
                weights = Some(PictureWeights {
                    data: data.to_vec(),
                    skipped: bits.place() as u32,
                });
                Weights::read(
                    &mut bits,
                    wide_lists(has_wide, is_full(sequence)),
                    &Weights::FLAT,
                );
            }
            color_offsets[1] = bits.signed();
        }
        if color_offsets
            .iter()
            .any(|offset| !(-12..=12).contains(offset))
            || !(-36..=51).contains(&quantizer)
            || !(0..=51).contains(&switch_quantizer)
        {
            return Err(Broken("a picture parameter set has a wrong quantizer"));
        }
        let set = Set {
            sequence,
            is_arithmetic,
            has_bottom_order,
            groups,
            usual,
            is_weighted,
            both_weighted,
            quantizer,
            switch_quantizer,
            color_offsets,
            has_filter,
            is_constrained,
            has_redundant,
            has_wide,
            weights,
        };
        Ok((id, set))
    }

    /// Returns what levels are multiplied with in pictures of a sequence.
    pub fn scales(&self, sequence: &Sequence) -> Scales {
        let own = self.weights.as_ref().map(|weights| {
            let mut bits = Bits::new(&weights.data);
            bits.skip(weights.skipped);
            let before = sequence.weights.as_ref().unwrap_or(&Weights::DEFAULT);
            let is_full = sequence.layout() == Layout::Full;
            Weights::read(&mut bits, wide_lists(self.has_wide, is_full), before)
        });
        let weights = own
            .as_ref()
            .or(sequence.weights.as_ref())
            .unwrap_or(&Weights::FLAT);
        let most = 51 + 6 * usize::from(sequence.depth.max(sequence.color_depth) - 8);
        Scales::new(weights, most + 3)
    }
}

/// Returns how many lists of weights for large blocks a picture's set has.
fn wide_lists(has_wide: bool, is_full: bool) -> usize {
    match (has_wide, is_full) {
        (false, _) => 0,
        (true, false) => 2,
        (true, true) => 6,
    }
}

impl Groups {
    /// Reads which macroblocks belong to which group.
    ///
    /// # Errors
    ///
    /// Fails when it says what cannot be.
    fn read(bits: &mut Bits) -> Result<Groups, Broken> {
        let last = bits.up_to(7)?;
        if last == 0 {
            return Ok(Groups::One);
        }
        Ok(match bits.up_to(6)? {
            0 => {
                let runs = (0..=last).map(|_| Ok(bits.up_to(LARGEST)? + 1));
                Groups::Runs(runs.collect::<Result<_, _>>()?)
            }
            1 => Groups::Mixed(last + 1),
            2 => {
                let boxes = (0..last).map(|_| Ok((bits.up_to(LARGEST)?, bits.up_to(LARGEST)?)));
                Groups::Boxes(boxes.collect::<Result<_, _>>()?)
            }
            kind @ 3..=5 => Groups::Growing {
                kind,
                is_turned: bits.flag(),
                rate: bits.up_to(LARGEST)? + 1,
            },
            _ => {
                let count = bits.up_to(LARGEST)? + 1;
                let size = 32 - last.leading_zeros();
                let mut list = Vec::new();
                for _ in 0..count {
                    if bits.is_over() {
                        return Err(Broken("a list of slice groups is cut off"));
                    }
                    list.push(bits.take(size) as u8);
                }
                Groups::Listed(list)
            }
        })
    }

    /// Returns the group of each unit of a picture of `width` times `height`
    /// units, or nothing if there is one group. `cycle` tells how far the first
    /// one has grown.
    pub fn map(&self, width: u32, height: u32, cycle: u32) -> Option<Vec<u8>> {
        let size = width * height;
        Some(match self {
            Groups::One => return None,
            Groups::Runs(runs) => {
                let groups = (0u8..).zip(runs);
                let turns = groups
                    .flat_map(|(group, &run)| std::iter::repeat_n(group, run.min(size) as usize));
                let turns: Vec<u8> = turns.take(size as usize).collect();
                turns.into_iter().cycle().take(size as usize).collect()
            }
            &Groups::Mixed(count) => {
                let group = |at| ((at % width + at / width * count / 2) % count) as u8;
                (0..size).map(group).collect()
            }
            Groups::Boxes(boxes) => {
                let mut map = vec![boxes.len() as u8; size as usize];
                for (group, &(from, to)) in boxes.iter().enumerate().rev() {
                    for y in from / width..=(to / width).min(height - 1) {
                        for x in from % width..=to % width {
                            map[(y * width + x) as usize] = group as u8;
                        }
                    }
                }
                map
            }
            &Groups::Growing {
                kind,
                is_turned,
                rate,
            } => {
                let grown = cycle.saturating_mul(rate).min(size);
                let turned = u8::from(is_turned);
                let first = if is_turned { size - grown } else { grown };
                let group = |at| if at < first { turned } else { 1 - turned };
                match kind {
                    3 => box_out(width as i32, height as i32, grown, is_turned),
                    4 => (0..size).map(group).collect(),
                    _ => (0..size)
                        .map(|at| group(at % width * height + at / width))
                        .collect(),
                }
            }
            Groups::Listed(list) => {
                let mut map = list.clone();
                map.resize(size as usize, 0);
                map
            }
        })
    }
}

/// Returns a map whose first group winds out of the middle until it has
/// `grown` macroblocks.
fn box_out(width: i32, height: i32, grown: u32, is_turned: bool) -> Vec<u8> {
    let mut map = vec![1; (width * height) as usize];
    let turned = i32::from(is_turned);
    let (mut x, mut y) = ((width - turned) / 2, (height - turned) / 2);
    let (mut left, mut top, mut right, mut bottom) = (x, y, x, y);
    let mut step = (turned - 1, turned);
    let mut count = 0;
    while count < grown {
        let unit = &mut map[(y * width + x) as usize];
        count += u32::from(*unit);
        *unit = 0;
        if step.0 == -1 && x == left {
            left = (left - 1).max(0);
            x = left;
            step = (0, 2 * turned - 1);
        } else if step.0 == 1 && x == right {
            right = (right + 1).min(width - 1);
            x = right;
            step = (0, 1 - 2 * turned);
        } else if step.1 == -1 && y == top {
            top = (top - 1).max(0);
            y = top;
            step = (1 - 2 * turned, 0);
        } else if step.1 == 1 && y == bottom {
            bottom = (bottom + 1).min(height - 1);
            y = bottom;
            step = (2 * turned - 1, 0);
        } else {
            x += step.0;
            y += step.1;
        }
    }
    map
}
