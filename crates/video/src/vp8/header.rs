//! What is written before the blocks of a frame of VP8.

use super::bits::Bits;
use super::blocks::Steps;
use super::smooth::Strength;
use super::tables::{CHANCES, UPDATES, VECTOR_CHANCES, VECTOR_UPDATES};
use crate::Broken;

/// The most pixels of a frame.
const MOST_PIXELS: usize = 1 << 28;
/// Why a frame cannot be decoded.
pub(super) const DAMAGED: Broken = Broken("the frame is damaged");

/// The chances that are changed by frames.
#[derive(Clone, Debug)]
pub(super) struct Chances {
    /// Those of tokens, by kind of block, place and what came before.
    pub tokens: [[[[u8; 11]; 3]; 8]; 4],
    /// Those of how brightness is predicted from neighbors.
    pub modes: [u8; 4],
    /// Those of how colour is.
    pub tints: [u8; 3],
    /// Those of vectors, down and to the right.
    pub vectors: [[u8; 19]; 2],
}

impl Default for Chances {
    fn default() -> Chances {
        Chances {
            tokens: CHANCES,
            modes: [112, 86, 140, 37],
            tints: [162, 101, 204],
            vectors: VECTOR_CHANCES,
        }
    }
}

/// What stays from frame to frame until it is written again.
#[derive(Clone, Debug, Default)]
pub(super) struct Kept {
    /// The chances.
    pub chances: Chances,
    /// Whether the numbers of segments replace those of the frame.
    is_absolute: bool,
    /// How coarse segments are.
    quality: [i32; 4],
    /// How strongly segments are smoothed.
    levels: [i32; 4],
    /// How much stronger blocks are smoothed by their reference and by how they
    /// are predicted.
    changes: [i32; 8],
    /// Whether vectors of the golden and the other picture are turned around.
    /// The first two are those of no and of the last picture.
    pub biases: [bool; 4],
    /// The size in pixels.
    pub size: (usize, usize),
}

/// What is done with one of the two pictures that are kept for longer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Update {
    /// It stays.
    Stay,
    /// It becomes the new one.
    New,
    /// It becomes the last one.
    Last,
    /// It becomes the other one of the two.
    Other,
}

/// How likely the references of blocks are.
#[derive(Clone, Copy, Debug)]
pub(super) struct Likely {
    /// That there is none.
    pub none: u8,
    /// That it is the last picture.
    pub last: u8,
    /// That it is the golden one.
    pub golden: u8,
}

/// What is written before the blocks.
#[derive(Debug)]
pub(super) struct Header {
    /// Whether vectors only mix two samples.
    pub is_plain: bool,
    /// Whether vectors of colour lead to whole samples.
    pub is_whole: bool,
    /// The chances of segments, if they are written.
    pub map: Option<[u8; 3]>,
    /// Whether there are segments.
    pub has_segments: bool,
    /// Whether edges are smoothed in the simple way.
    pub is_simple: bool,
    /// What coefficients are multiplied with, by segment.
    pub steps: [Steps; 4],
    /// How strongly blocks are smoothed, by segment, reference and kind of
    /// prediction.
    pub strengths: [[[Strength; 4]; 4]; 4],
    /// How many parts the coefficients are written in.
    pub parts: usize,
    /// What becomes of the golden and the other picture.
    pub updates: [Update; 2],
    /// Whether it becomes the last picture.
    pub is_last: bool,
    /// The chances to go back to after the frame.
    pub saved: Option<Box<Chances>>,
    /// How likely it is that a block has coefficients, if that is written.
    pub skipped: Option<u8>,
    /// How likely references are, unless it is a key frame.
    pub likely: Option<Likely>,
}

impl Header {
    /// Reads it. `version` is the one that stands before it.
    pub fn read(bits: &mut Bits<'_>, kept: &mut Kept, is_key: bool, version: u8) -> Header {
        if is_key {
            *kept = Kept {
                size: kept.size,
                ..Kept::default()
            };
            bits.number(2);
        }
        let has_segments = bits.flag();
        let mut map = None;
        if has_segments {
            let has_map = bits.flag();
            if bits.flag() {
                kept.is_absolute = bits.flag();
                kept.quality = std::array::from_fn(|_| bits.maybe(7).unwrap_or(0));
                kept.levels = std::array::from_fn(|_| bits.maybe(6).unwrap_or(0));
            }
            map = has_map.then(|| {
                std::array::from_fn(|_| {
                    if bits.flag() {
                        bits.number(8) as u8
                    } else {
                        255
                    }
                })
            });
        }
        let is_simple = bits.flag();
        let base_level = bits.number(6);
        let sharpness = bits.number(3);
        let has_changes = bits.flag();
        if has_changes && bits.flag() {
            for change in &mut kept.changes {
                *change = bits.maybe(6).unwrap_or(*change);
            }
        }
        let parts = 1 << bits.number(2);
        let base = bits.number(7);
        let gaps: [i32; 5] = std::array::from_fn(|_| bits.maybe(4).unwrap_or(0));
        let own = |base: i32, own: &[i32; 4], segment: usize| match (has_segments, kept.is_absolute)
        {
            (false, _) => base,
            (true, true) => own[segment],
            (true, false) => base + own[segment],
        };
        let steps = std::array::from_fn(|segment| {
            Steps::at(own(base, &kept.quality, segment).clamp(0, 127), gaps)
        });
        let changes = if has_changes { kept.changes } else { [0; 8] };
        let strengths = std::array::from_fn(|segment| {
            let own = own(base_level, &kept.levels, segment).clamp(0, 63);
            std::array::from_fn(|reference| {
                std::array::from_fn(|kind| {
                    let has_kind = reference > 0 || kind == 0;
                    let change = if has_kind { changes[4 + kind] } else { 0 };
                    let level = (own + changes[reference] + change).clamp(0, 63);
                    let is_smooth = base_level > 0;
                    Strength::of(if is_smooth { level } else { 0 }, sharpness, is_key)
                })
            })
        });
        let mut updates = [Update::New; 2];
        if !is_key {
            let is_new = [bits.flag(), bits.flag()];
            updates = is_new.map(|is_new| match is_new {
                true => Update::New,
                false => match bits.number(2) {
                    1 => Update::Last,
                    2 => Update::Other,
                    _ => Update::Stay,
                },
            });
            kept.biases = [false, false, bits.flag(), bits.flag()];
        }
        let saved = (!bits.flag()).then(|| Box::new(kept.chances.clone()));
        let is_last = is_key || bits.flag();
        let tokens = kept.chances.tokens.as_flattened_mut().as_flattened_mut();
        let old = tokens.as_flattened_mut().iter_mut();
        for (chance, update) in old.zip(UPDATES.as_flattened().as_flattened().as_flattened()) {
            if bits.bit(*update) {
                *chance = bits.number(8) as u8;
            }
        }
        let skipped = bits.flag().then(|| bits.number(8) as u8);
        let likely = (!is_key).then(|| {
            let mut chance = || bits.number(8) as u8;
            Likely {
                none: chance(),
                last: chance(),
                golden: chance(),
            }
        });
        if likely.is_some() {
            if bits.flag() {
                kept.chances.modes = std::array::from_fn(|_| bits.number(8) as u8);
            }
            if bits.flag() {
                kept.chances.tints = std::array::from_fn(|_| bits.number(8) as u8);
            }
            let old = kept.chances.vectors.as_flattened_mut().iter_mut();
            for (chance, update) in old.zip(VECTOR_UPDATES.as_flattened()) {
                if bits.bit(*update) {
                    *chance = (bits.number(7) as u8 * 2).max(1);
                }
            }
        }
        Header {
            is_plain: version > 0,
            is_whole: version >= 3,
            map,
            has_segments,
            is_simple,
            steps,
            strengths,
            parts,
            updates,
            is_last,
            saved,
            skipped,
            likely,
        }
    }
}

/// What stands before all else in a packet.
pub(super) struct Start<'d> {
    /// Whether nothing from before is needed.
    pub is_key: bool,
    /// Which filters are used.
    pub version: u8,
    /// Whether the picture is shown.
    pub is_shown: bool,
    /// The size, if it is written.
    pub size: Option<(usize, usize)>,
    /// The bits of all but the coefficients. When damaged bits need more than
    /// there are, those of a key frame end, as for WebP, and others go on into
    /// the rest, as libvpx does it.
    pub head: &'d [u8],
    /// The rest.
    pub body: &'d [u8],
}

impl Start<'_> {
    /// Reads it.
    ///
    /// # Errors
    ///
    /// Fails when it cannot be right.
    pub fn read(data: &[u8]) -> Result<Start<'_>, Broken> {
        let &[a, b, c, ref rest @ ..] = data else {
            return Err(DAMAGED);
        };
        let is_key = a & 1 == 0;
        let (mut rest, mut size) = (rest, None);
        if is_key {
            let &[0x9d, 1, 0x2a, w1, w2, h1, h2, ref more @ ..] = rest else {
                return Err(DAMAGED);
            };
            let width = usize::from(w1) | usize::from(w2 & 63) << 8;
            let height = usize::from(h1) | usize::from(h2 & 63) << 8;
            if width * height == 0 || width * height > MOST_PIXELS {
                return Err(DAMAGED);
            }
            (rest, size) = (more, Some((width, height)));
        }
        let count = usize::from(a >> 5) | usize::from(b) << 3 | usize::from(c) << 11;
        let body = rest.get(count..).ok_or(DAMAGED)?;
        Ok(Start {
            is_key,
            version: a >> 1 & 7,
            is_shown: a >> 4 & 1 == 1,
            size,
            head: if is_key { &rest[..count] } else { rest },
            body,
        })
    }
}
