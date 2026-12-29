//! What is written before the blocks of a frame.

use super::chances::Chances;
use super::tables::CHANGES;
use crate::vp8::bits::Bits;
use crate::{Broken, Meaning};

/// The filter of every block is written.
pub(super) const ANY_FILTER: u8 = 4;
/// The size of transforms is written for every block.
pub(super) const ANY_SIZE: u8 = 4;
/// Segments may have their own coarseness.
const COARSENESS: usize = 0;
/// Segments may have their own strength of smoothing.
const STRENGTH: usize = 1;
/// The blocks of a segment may have a fixed reference.
pub(super) const REFERENCE: usize = 2;
/// The blocks of a segment may have no coefficients.
pub(super) const SKIP: usize = 3;
/// The most pixels of a frame.
const MOST_PIXELS: u64 = 1 << 28;

/// Reads bits that are as they are.
struct Fields<'d> {
    /// The bytes.
    data: &'d [u8],
    /// How many bits were read.
    at: usize,
}

impl Fields<'_> {
    /// Takes a bit.
    fn flag(&mut self) -> bool {
        let byte = self.data.get(self.at / 8).copied().unwrap_or_default();
        let bit = byte >> (7 - self.at % 8) & 1;
        self.at += 1;
        bit == 1
    }

    /// Takes a number.
    fn number(&mut self, count: u32) -> u32 {
        (0..count).fold(0, |number, _| number << 1 | u32::from(self.flag()))
    }

    /// Takes a number with a sign behind it.
    fn signed(&mut self, count: u32) -> i32 {
        let number = self.number(count) as i32;
        if self.flag() { -number } else { number }
    }

    /// Takes a number with a sign, if a bit says that there is one.
    fn maybe(&mut self, count: u32) -> Option<i32> {
        self.flag().then(|| self.signed(count))
    }

    /// Takes a chance, if a bit says that there is one.
    fn chance(&mut self) -> u8 {
        if self.flag() {
            self.number(8) as u8
        } else {
            255
        }
    }
}

/// How samples are stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Format {
    /// The bits of a sample.
    pub depth: u8,
    /// Whether there are half as many samples of colour to the right and
    /// downwards.
    pub halves: (bool, bool),
    /// What the samples mean.
    pub meaning: Meaning,
}

impl Format {
    /// Those of frames that say nothing of it.
    const USUAL: Format = Format {
        depth: 8,
        halves: (true, true),
        meaning: meaning(1, 8, false),
    };
}

/// Returns what samples mean by the number that VP9 has for that.
pub(super) const fn meaning(space: u32, depth: u8, is_full: bool) -> Meaning {
    let (primaries, transfer, matrix) = match space {
        1 | 3 => (6, 6, 6),
        2 => (1, 1, 1),
        4 => (7, 7, 7),
        5 => (9, if depth > 10 { 15 } else { 14 }, 9),
        7 => (1, 13, 0),
        _ => (2, 2, 2),
    };
    Meaning {
        primaries,
        transfer,
        matrix,
        is_full,
    }
}

/// What stays from frame to frame until it is written again.
#[derive(Clone, Debug)]
pub(super) struct Kept {
    /// How samples are stored.
    pub format: Format,
    /// How much stronger blocks are smoothed by their reference.
    pub reference_changes: [i32; 4],
    /// How much stronger blocks are smoothed by how their vector is found.
    pub mode_changes: [i32; 2],
    /// Whether the features of segments replace those of the frame.
    pub is_absolute: bool,
    /// What is different in every segment.
    pub features: [[Option<i32>; 4]; 8],
}

impl Default for Kept {
    fn default() -> Kept {
        Kept {
            format: Format::USUAL,
            reference_changes: [1, 0, -1, -1],
            mode_changes: [0; 2],
            is_absolute: false,
            features: [[None; 4]; 8],
        }
    }
}

/// How the map of segments is written.
#[derive(Clone, Debug)]
pub(super) struct Map {
    /// The chances of segments.
    pub tree: [u8; 7],
    /// The chances that a segment is not that of the last frame, if it can be.
    pub guesses: Option<[u8; 3]>,
}

/// What is written before the blocks.
#[derive(Clone, Debug)]
pub(super) struct Header {
    /// Whether all is started anew.
    pub is_key: bool,
    /// Whether it is shown.
    pub is_shown: bool,
    /// Whether nothing from other frames is needed but the pictures.
    pub is_resilient: bool,
    /// Whether no other pictures are used.
    pub is_intra: bool,
    /// Which chances are reset when no others are used.
    pub resets: u32,
    /// The slots that keep the picture, one bit each.
    pub refreshes: u32,
    /// The slots of the references.
    pub references: [usize; 3],
    /// Whether vectors of references are turned around. The first is that of
    /// no reference.
    pub biases: [bool; 4],
    /// Pixels in a row.
    pub width: u32,
    /// Rows.
    pub height: u32,
    /// Whether vectors may have eighth steps.
    pub has_fine_vectors: bool,
    /// The filter of all blocks or [`ANY_FILTER`].
    pub filter: u8,
    /// Whether the chances are kept.
    pub keeps_chances: bool,
    /// Whether the chances stay as they were written.
    pub is_parallel: bool,
    /// Which chances are used.
    pub chances: usize,
    /// How strongly edges are smoothed.
    pub level: i32,
    /// How much of the detail stays.
    pub sharpness: i32,
    /// Whether that depends on references and modes.
    pub has_changes: bool,
    /// How coarse coefficients are.
    pub coarseness: i32,
    /// How much coarser the first coefficients, and the first and other ones
    /// of colour are.
    pub coarser: [i32; 3],
    /// Whether nothing is lost.
    pub is_lossless: bool,
    /// Whether there are segments.
    pub has_segments: bool,
    /// How the map of segments is written, if it is.
    pub map: Option<Map>,
    /// The powers of two of how many columns and rows of tiles there are.
    pub tiles: (u32, u32),
    /// Where the chances start.
    pub start: usize,
    /// How many bytes they have.
    pub size: usize,
}

/// What a frame is.
pub(super) enum Start {
    /// One that was decoded before and is in a slot.
    Old(usize),
    /// A new one.
    New(Box<Header>),
}

impl Header {
    /// Reads what is written before the chances. `sizes` are the pictures in
    /// the slots.
    ///
    /// # Errors
    ///
    /// Fails when it cannot be right.
    pub fn read(
        data: &[u8],
        kept: &mut Kept,
        sizes: &[Option<(u32, u32)>; 8],
    ) -> Result<Start, Broken> {
        let mut fields = Fields { data, at: 0 };
        if fields.number(2) != 2 {
            return Err(Broken("the frame has no mark"));
        }
        let profile = fields.number(1) | fields.number(1) << 1;
        if profile == 3 && fields.flag() {
            return Err(Broken("the profile is not known"));
        }
        if fields.flag() {
            return Ok(Start::Old(fields.number(3) as usize));
        }
        let mut own = Header {
            is_key: !fields.flag(),
            is_shown: fields.flag(),
            is_resilient: fields.flag(),
            is_intra: true,
            resets: 0,
            refreshes: 0xff,
            references: [0; 3],
            biases: [false; 4],
            width: 0,
            height: 0,
            has_fine_vectors: false,
            filter: 0,
            keeps_chances: false,
            is_parallel: true,
            chances: 0,
            level: 0,
            sharpness: 0,
            has_changes: false,
            coarseness: 0,
            coarser: [0; 3],
            is_lossless: false,
            has_segments: false,
            map: None,
            tiles: (0, 0),
            start: 0,
            size: 0,
        };
        if own.is_key {
            read_mark(&mut fields)?;
            kept.format = read_format(&mut fields, profile)?;
            own.read_size(&mut fields);
            read_shown_size(&mut fields);
        } else {
            own.is_intra = !own.is_shown && fields.flag();
            if !own.is_resilient {
                own.resets = fields.number(2);
            }
            if own.is_intra {
                read_mark(&mut fields)?;
                kept.format = if profile > 0 {
                    read_format(&mut fields, profile)?
                } else {
                    Format::USUAL
                };
                own.refreshes = fields.number(8);
                own.read_size(&mut fields);
                read_shown_size(&mut fields);
            } else {
                own.read_references(&mut fields, sizes)?;
            }
        }
        if u64::from(own.width) * u64::from(own.height) > MOST_PIXELS {
            return Err(Broken("the frame is too large"));
        }
        if !own.is_resilient {
            own.keeps_chances = fields.flag();
            own.is_parallel = fields.flag();
        }
        own.chances = fields.number(2) as usize;
        if own.is_intra || own.is_resilient {
            *kept = Kept {
                format: kept.format,
                ..Kept::default()
            };
        }
        own.read_smoothing(&mut fields, kept);
        own.coarseness = fields.number(8) as i32;
        own.coarser = std::array::from_fn(|_| fields.maybe(4).unwrap_or(0));
        own.is_lossless = own.coarseness == 0 && own.coarser == [0; 3];
        own.read_segments(&mut fields, kept);
        let squares = own.width.div_ceil(64);
        while 64 << own.tiles.0 < squares {
            own.tiles.0 += 1;
        }
        while squares >> (own.tiles.0 + 1) >= 4 && fields.flag() {
            own.tiles.0 += 1;
        }
        if fields.flag() {
            own.tiles.1 = 1 + fields.number(1);
        }
        own.size = fields.number(16) as usize;
        own.start = fields.at.div_ceil(8);
        if own.size == 0 {
            return Err(Broken("the frame has no chances"));
        }
        Ok(Start::New(Box::new(own)))
    }

    /// Reads the size.
    fn read_size(&mut self, fields: &mut Fields<'_>) {
        self.width = fields.number(16) + 1;
        self.height = fields.number(16) + 1;
    }

    /// Reads which pictures are used and the size, which may be that of one of
    /// them.
    fn read_references(
        &mut self,
        fields: &mut Fields<'_>,
        sizes: &[Option<(u32, u32)>; 8],
    ) -> Result<(), Broken> {
        self.refreshes = fields.number(8);
        for at in 0..3 {
            self.references[at] = fields.number(3) as usize;
            self.biases[at + 1] = fields.flag();
        }
        let found = self.references.iter().find(|_| fields.flag());
        if let Some(slot) = found {
            let size = sizes[*slot].ok_or(Broken("a reference is missing"))?;
            (self.width, self.height) = size;
        } else {
            self.read_size(fields);
        }
        read_shown_size(fields);
        self.has_fine_vectors = fields.flag();
        self.filter = if fields.flag() {
            ANY_FILTER
        } else {
            [1, 0, 2, 3][fields.number(2) as usize]
        };
        Ok(())
    }

    /// Reads how edges are smoothed.
    fn read_smoothing(&mut self, fields: &mut Fields<'_>, kept: &mut Kept) {
        self.level = fields.number(6) as i32;
        self.sharpness = fields.number(3) as i32;
        self.has_changes = fields.flag();
        if self.has_changes && fields.flag() {
            let changes = kept.reference_changes.iter_mut();
            for change in changes.chain(&mut kept.mode_changes) {
                if let Some(value) = fields.maybe(6) {
                    *change = value;
                }
            }
        }
    }

    /// Reads what is different in segments.
    fn read_segments(&mut self, fields: &mut Fields<'_>, kept: &mut Kept) {
        self.has_segments = fields.flag();
        if !self.has_segments {
            return;
        }
        if fields.flag() {
            let tree = std::array::from_fn(|_| fields.chance());
            let is_guessed = fields.flag();
            let guesses = is_guessed.then(|| std::array::from_fn(|_| fields.chance()));
            self.map = Some(Map { tree, guesses });
        }
        if fields.flag() {
            kept.is_absolute = fields.flag();
            for features in &mut kept.features {
                for (at, feature) in features.iter_mut().enumerate() {
                    *feature = fields.flag().then(|| match at {
                        COARSENESS => fields.signed(8),
                        STRENGTH => fields.signed(6),
                        REFERENCE => fields.number(2) as i32,
                        _ => 0,
                    });
                }
            }
        }
    }

    /// Returns a feature of a segment, if it has it.
    pub fn feature(&self, kept: &Kept, segment: usize, which: usize) -> Option<i32> {
        kept.features[segment][which].filter(|_| self.has_segments)
    }

    /// Returns what a feature of a segment makes of a number.
    fn changed(&self, kept: &Kept, segment: usize, which: usize, own: i32, most: i32) -> i32 {
        match self.feature(kept, segment, which) {
            Some(value) if kept.is_absolute => value.clamp(0, most),
            Some(value) => (own + value).clamp(0, most),
            None => own,
        }
    }

    /// Returns how coarse the coefficients of a segment are.
    pub fn coarseness_of(&self, kept: &Kept, segment: usize) -> i32 {
        self.changed(kept, segment, COARSENESS, self.coarseness, 255)
    }

    /// Returns how strongly the blocks of a segment are smoothed that have a
    /// reference, or none if it is 0, and whose vector is not zero or is.
    pub fn level_of(&self, kept: &Kept, segment: usize, reference: usize, has_mode: bool) -> i32 {
        let own = self.changed(kept, segment, STRENGTH, self.level, 63);
        if !self.has_changes {
            return own;
        }
        let mut change = kept.reference_changes[reference];
        if reference > 0 {
            change += kept.mode_changes[usize::from(has_mode)];
        }
        (own + (change << (own >> 5))).clamp(0, 63)
    }

    /// Reads how chances change and returns the largest size of transforms and
    /// whether all, some or no blocks have two references.
    ///
    /// # Errors
    ///
    /// Fails when it cannot be right.
    pub fn read_chances(&self, data: &[u8], chances: &mut Chances) -> Result<(u8, Pairs), Broken> {
        let mut bits = Bits::new(data);
        if bits.flag() {
            return Err(Broken("the chances have no mark"));
        }
        let bits = &mut bits;
        let mut size = 0;
        if !self.is_lossless {
            size = bits.number(2) as u8;
            if size == 3 {
                size += bits.number(1) as u8;
            }
        }
        if size == ANY_SIZE {
            for (most, sizes) in chances.sizes.iter_mut().enumerate() {
                change_all(bits, sizes.iter_mut().flat_map(|own| &mut own[..most]));
            }
        }
        for coefficients in &mut chances.coefficients[..=usize::from(size.min(3))] {
            if !bits.flag() {
                continue;
            }
            for bands in coefficients.as_flattened_mut() {
                for (band, sets) in bands.iter_mut().enumerate() {
                    let count = if band == 0 { 3 } else { 6 };
                    change_all(bits, sets[..count].as_flattened_mut());
                }
            }
        }
        change_all(bits, &mut chances.skip);
        let mut pairs = Pairs::None;
        if !self.is_intra {
            change_all(bits, chances.vector_modes.as_flattened_mut());
            if self.filter == ANY_FILTER {
                change_all(bits, chances.filters.as_flattened_mut());
            }
            change_all(bits, &mut chances.inter);
            let [_, last, golden, other] = self.biases;
            if (golden != last || other != last) && bits.flag() {
                pairs = if bits.flag() { Pairs::Some } else { Pairs::All };
            }
            if pairs == Pairs::Some {
                change_all(bits, &mut chances.pair);
            }
            if pairs != Pairs::All {
                change_all(bits, chances.reference.as_flattened_mut());
            }
            if pairs != Pairs::None {
                change_all(bits, &mut chances.pair_reference);
            }
            change_all(bits, chances.modes.as_flattened_mut());
            change_all(bits, chances.partitions.as_flattened_mut());
            self.read_vector_chances(bits, chances);
        }
        if bits.is_over() {
            return Err(Broken("the chances are cut off"));
        }
        Ok((size, pairs))
    }

    /// Reads how the chances of vectors change.
    fn read_vector_chances(&self, bits: &mut Bits<'_>, chances: &mut Chances) {
        let mut replace = |own: &mut [u8]| {
            for chance in own {
                if bits.bit(252) {
                    *chance = (bits.number(7) as u8) << 1 | 1;
                }
            }
        };
        replace(&mut chances.joints);
        for own in &mut chances.vectors {
            replace(std::slice::from_mut(&mut own.sign));
            replace(&mut own.class);
            replace(std::slice::from_mut(&mut own.small));
            replace(&mut own.bits);
        }
        for own in &mut chances.vectors {
            replace(own.small_quarters.as_flattened_mut());
            replace(&mut own.quarters);
        }
        if self.has_fine_vectors {
            for own in &mut chances.vectors {
                replace(std::slice::from_mut(&mut own.small_eighth));
                replace(std::slice::from_mut(&mut own.eighth));
            }
        }
    }
}

/// Which blocks have two references.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Pairs {
    /// None.
    None,
    /// All.
    All,
    /// It is written for every block.
    Some,
}

/// Reads the mark of frames that need no others.
fn read_mark(fields: &mut Fields<'_>) -> Result<(), Broken> {
    if fields.number(24) == 0x49_8342 {
        Ok(())
    } else {
        Err(Broken("the frame has no mark"))
    }
}

/// Reads how large a frame should be shown, which players learn elsewhere.
fn read_shown_size(fields: &mut Fields<'_>) {
    if fields.flag() {
        fields.number(32);
    }
}

/// Reads how samples are stored.
fn read_format(fields: &mut Fields<'_>, profile: u32) -> Result<Format, Broken> {
    let mut depth = 8;
    if profile >= 2 {
        depth = if fields.flag() { 12 } else { 10 };
    }
    let space = fields.number(3);
    let has_choice = profile & 1 == 1;
    let is_rgb = space == 7;
    let is_full = is_rgb || fields.flag();
    let mut halves = (true, true);
    if is_rgb {
        if !has_choice {
            return Err(Broken("the profile has no such colours"));
        }
        halves = (false, false);
    } else if has_choice {
        halves = (fields.flag(), fields.flag());
        if halves == (true, true) {
            return Err(Broken("the profile has no such samples"));
        }
    }
    if has_choice && fields.flag() {
        return Err(Broken("the samples are not known"));
    }
    Ok(Format {
        depth,
        halves,
        meaning: meaning(space, depth, is_full),
    })
}

/// Reads how each of some chances changes.
fn change_all<'c>(bits: &mut Bits<'_>, chances: impl IntoIterator<Item = &'c mut u8>) {
    for chance in chances {
        if bits.bit(252) {
            *chance = changed(*chance, read_change(bits));
        }
    }
}

/// Reads how much a chance changes.
fn read_change(bits: &mut Bits<'_>) -> usize {
    if !bits.flag() {
        return bits.number(4) as usize;
    }
    if !bits.flag() {
        return bits.number(4) as usize + 16;
    }
    if !bits.flag() {
        return bits.number(5) as usize + 32;
    }
    let value = bits.number(7) as usize;
    if value < 65 {
        value + 64
    } else {
        (value << 1) - 1 + usize::from(bits.flag())
    }
}

/// Returns a chance that changed by the number that is written.
pub(super) fn changed(own: u8, change: usize) -> u8 {
    /// Goes to one side or the other of a number by turns.
    fn beside(change: i32, middle: i32) -> i32 {
        if change > 2 * middle {
            change
        } else if change & 1 == 1 {
            middle - ((change + 1) >> 1)
        } else {
            middle + (change >> 1)
        }
    }
    let change = i32::from(CHANGES[change.min(CHANGES.len() - 1)]);
    let own = i32::from(own) - 1;
    let new = if own << 1 <= 255 {
        1 + beside(change, own)
    } else {
        255 - beside(change, 254 - own)
    };
    new.clamp(1, 255) as u8
}
