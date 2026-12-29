//! What stands before the macroblocks of a slice.

use super::bits::Bits;
use super::sets::{Groups, Order, Sequence, Set};
use crate::{Broken, Layout};

/// How the macroblocks of a slice may be predicted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// From one picture at a time.
    P,
    /// From one or two pictures at a time.
    B,
    /// From the picture itself.
    I,
    /// Like P, but what comes out does not depend on which pictures it was
    /// predicted from.
    SP,
    /// Like I, with macroblocks that match those of SP slices.
    SI,
}

impl Kind {
    /// Returns whether macroblocks are predicted from other pictures.
    pub fn is_inter(self) -> bool {
        matches!(self, Kind::P | Kind::B | Kind::SP)
    }

    /// Returns whether the slice is one of those between which streams switch.
    pub fn is_switching(self) -> bool {
        matches!(self, Kind::SP | Kind::SI)
    }
}

/// Which part of a frame a picture is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// The whole frame.
    Frame,
    /// The rows with even numbers.
    Top,
    /// The rows with odd numbers.
    Bottom,
}

impl Part {
    /// Returns the bits of the fields it has: 1 for the top and 2 for the
    /// bottom one.
    pub fn fields(self) -> u8 {
        match self {
            Part::Top => 1,
            Part::Bottom => 2,
            Part::Frame => 3,
        }
    }

    /// Returns whether it is one field.
    pub fn is_field(self) -> bool {
        self != Part::Frame
    }
}

/// How the list of pictures to predict from is changed.
#[derive(Clone, Copy)]
pub enum Change {
    /// The picture whose number is smaller by this comes next.
    Back(u32),
    /// The picture whose number is larger by this comes next.
    Ahead(u32),
    /// The picture that is kept long under this number comes next.
    Long(u32),
}

/// What happens to the pictures that are kept.
#[derive(Clone, Copy)]
pub enum Mark {
    /// Forgets the picture whose number is smaller by this.
    Forget(u32),
    /// Forgets the picture that is kept long under a number.
    ForgetLong(u32),
    /// Keeps the picture whose number is smaller by the first long, under the
    /// second.
    Keep(u32, u32),
    /// Forgets those that are kept long under numbers from this on.
    Limit(u32),
    /// Forgets all.
    Reset,
    /// Keeps the picture itself long, under a number.
    KeepThis(u32),
}

/// How samples are weighted: a factor and what is added.
pub type Weight = (i32, i32);

/// The weights of a slice.
#[derive(Clone)]
pub struct Weighting {
    /// By how many bits the products are shifted, for brightness and colour.
    pub shifts: [u32; 2],
    /// The weights by list, picture and plane.
    pub weights: [Vec<[Weight; 3]>; 2],
}

/// What stands before the macroblocks of a slice.
#[derive(Clone)]
pub struct Header {
    /// Whether nothing before it is needed.
    pub is_key: bool,
    /// Whether other pictures refer to the picture.
    pub is_referred: bool,
    /// The number of the first macroblock, or pair of them.
    pub first: u32,
    /// How macroblocks are predicted.
    pub kind: Kind,
    /// Which of the colours that are pictures of their own it has.
    pub plane: usize,
    /// The number of the frame.
    pub number: u32,
    /// Which part of a frame it belongs to.
    pub part: Part,
    /// Tells key pictures that follow each other apart.
    pub key_number: u32,
    /// The low bits of when it is shown.
    pub order: u32,
    /// How much later the bottom field is shown, or how much later than
    /// expected the picture and the bottom field are.
    pub order_steps: [i32; 2],
    /// How many better copies of the slice there are.
    pub redundancy: u32,
    /// Whether motion is derived from that around rather than that of another
    /// picture.
    pub is_spatial: bool,
    /// How many pictures the two lists have.
    pub counts: [usize; 2],
    /// How the two lists are changed.
    pub changes: [Vec<Change>; 2],
    /// The weights, if they are written.
    pub weighting: Option<Weighting>,
    /// Whether a key picture is kept long.
    pub is_long: bool,
    /// What happens to the pictures that are kept, if it is not the usual.
    pub marks: Option<Vec<Mark>>,
    /// Which of the tables contexts start from: 0 for I slices.
    pub contexts: usize,
    /// The first quantizer.
    pub quantizer: i32,
    /// Whether an SP slice stands for another.
    pub is_switch: bool,
    /// The second quantizer of slices that switch.
    pub switch_quantizer: i32,
    /// Which edges are smoothed: 0 for all, 1 for none and 2 for those within
    /// slices.
    pub filter: u32,
    /// How much the quantizer is changed to look up how edges are smoothed.
    pub filter_offsets: [i32; 2],
    /// How far the first group of slices has grown.
    pub cycle: u32,
}

/// Returns the numbers of the parameter sets, given where a slice's header
/// starts.
///
/// # Errors
///
/// Fails when there cannot be such a set.
pub fn set_number(bits: &Bits) -> Result<usize, Broken> {
    let mut bits = *bits;
    bits.number();
    bits.number();
    Ok(bits.up_to(255)? as usize)
}

impl Header {
    /// Reads a header. `unit` and `reference` are from the NAL unit.
    ///
    /// # Errors
    ///
    /// Fails when it says what cannot be.
    pub fn read(
        bits: &mut Bits,
        unit: u8,
        reference: u8,
        sequence: &Sequence,
        set: &Set,
    ) -> Result<Header, Broken> {
        let is_key = unit == 5;
        let first = bits.number();
        let kind = match bits.up_to(9)? % 5 {
            0 => Kind::P,
            1 => Kind::B,
            2 => Kind::I,
            3 => Kind::SP,
            _ => Kind::SI,
        };
        bits.number();
        let plane = if sequence.is_separate {
            bits.take(2) as usize
        } else {
            0
        };
        let number = bits.take(sequence.frame_bits);
        let mut part = Part::Frame;
        if !sequence.is_progressive && bits.flag() {
            part = if bits.flag() { Part::Bottom } else { Part::Top };
        }
        let key_number = if is_key { bits.up_to(65535)? } else { 0 };
        let mut order = 0;
        let mut order_steps = [0; 2];
        let has_bottom = set.has_bottom_order && part == Part::Frame;
        match &sequence.order {
            &Order::Bits(count) => {
                order = bits.take(count);
                if has_bottom {
                    order_steps[1] = bits.signed();
                }
            }
            Order::Cycle {
                is_exact: false, ..
            } => {
                order_steps[0] = bits.signed();
                if has_bottom {
                    order_steps[1] = bits.signed();
                }
            }
            _ => {}
        }
        let redundancy = if set.has_redundant {
            bits.up_to(127)?
        } else {
            0
        };
        let is_spatial = kind == Kind::B && bits.flag();
        let mut counts = [0; 2];
        if kind.is_inter() {
            let lists = if kind == Kind::B { 2 } else { 1 };
            let is_written = bits.flag();
            let most = if part.is_field() { 32 } else { 16 };
            for (count, usual) in counts.iter_mut().zip(set.usual).take(lists) {
                let wanted = if is_written {
                    bits.up_to(31)? + 1
                } else {
                    usual
                };
                if wanted > most {
                    return Err(Broken("a list of pictures is too long"));
                }
                *count = wanted as usize;
            }
        }
        let mut changes = [Vec::new(), Vec::new()];
        for (list, changes) in changes.iter_mut().enumerate() {
            if counts[list] > 0 && bits.flag() {
                read_changes(bits, changes)?;
            }
        }
        let is_weighted = match kind {
            Kind::P | Kind::SP => set.is_weighted,
            Kind::B => set.both_weighted == 1,
            _ => false,
        };
        let weighting = if is_weighted {
            Some(Weighting::read(bits, counts, sequence)?)
        } else {
            None
        };
        let mut is_long = false;
        let mut marks = None;
        if reference != 0 {
            if is_key {
                bits.skip(1);
                is_long = bits.flag();
            } else if bits.flag() {
                marks = Some(read_marks(bits)?);
            }
        }
        let contexts = match set.is_arithmetic && kind.is_inter() {
            true => bits.up_to(2)? as usize + 1,
            false => 0,
        };
        let lowest = -6 * (i32::from(sequence.depth) - 8);
        let quantizer = set.quantizer.wrapping_add(bits.signed());
        let is_switch = kind == Kind::SP && bits.flag();
        let mut switch_quantizer = 0;
        if kind.is_switching() {
            switch_quantizer = set.switch_quantizer.wrapping_add(bits.signed());
        }
        if !(lowest..=51).contains(&quantizer) || !(0..=51).contains(&switch_quantizer) {
            return Err(Broken("a slice has a wrong quantizer"));
        }
        let mut filter = 0;
        let mut filter_offsets = [0; 2];
        if set.has_filter {
            filter = bits.up_to(2)?;
            if filter != 1 {
                filter_offsets = [bits.signed(), bits.signed()];
                if filter_offsets
                    .iter()
                    .any(|offset| !(-6..=6).contains(offset))
                {
                    return Err(Broken("a slice is smoothed wrongly"));
                }
            }
        }
        let mut cycle = 0;
        if let Groups::Growing { rate, .. } = set.groups {
            let units = sequence.width * sequence.height;
            let units = if sequence.is_progressive {
                units
            } else {
                units / 2
            };
            let most = units.div_ceil(rate) + 1;
            cycle = bits.take(32 - (most - 1).leading_zeros());
        }
        if bits.is_over() || plane > 2 {
            return Err(Broken("the header of a slice is broken"));
        }
        Ok(Header {
            is_key,
            is_referred: reference != 0,
            first,
            kind,
            plane,
            number,
            part,
            key_number,
            order,
            order_steps,
            redundancy,
            is_spatial,
            counts,
            changes,
            weighting,
            is_long,
            marks,
            contexts,
            quantizer,
            is_switch,
            switch_quantizer,
            filter,
            filter_offsets: filter_offsets.map(|offset| offset * 2),
            cycle,
        })
    }

    /// Returns whether a slice belongs to the same picture as this one.
    pub fn is_same_picture(&self, other: &Header) -> bool {
        self.number == other.number
            && self.part == other.part
            && self.is_referred == other.is_referred
            && self.is_key == other.is_key
            && self.key_number == other.key_number
            && self.order == other.order
            && self.order_steps == other.order_steps
    }

    /// Returns whether all pictures from before are forgotten behind this one.
    pub fn is_reset(&self) -> bool {
        self.marks
            .iter()
            .flatten()
            .any(|mark| matches!(mark, Mark::Reset))
    }
}

/// Reads how a list of pictures is changed.
///
/// # Errors
///
/// Fails when there are too many changes.
fn read_changes(bits: &mut Bits, changes: &mut Vec<Change>) -> Result<(), Broken> {
    loop {
        let change = match bits.up_to(3)? {
            0 => Change::Back(bits.number().wrapping_add(1)),
            1 => Change::Ahead(bits.number().wrapping_add(1)),
            2 => Change::Long(bits.number()),
            _ => return Ok(()),
        };
        if changes.len() == 66 {
            return Err(Broken("a list of pictures is changed too often"));
        }
        changes.push(change);
    }
}

/// Reads what happens to the pictures that are kept.
///
/// # Errors
///
/// Fails when too much happens.
fn read_marks(bits: &mut Bits) -> Result<Vec<Mark>, Broken> {
    let mut marks = Vec::new();
    loop {
        let mark = match bits.up_to(6)? {
            0 => return Ok(marks),
            1 => Mark::Forget(bits.number().wrapping_add(1)),
            2 => Mark::ForgetLong(bits.number()),
            3 => Mark::Keep(bits.number().wrapping_add(1), bits.up_to(15)?),
            4 => Mark::Limit(bits.up_to(16)?),
            5 => Mark::Reset,
            _ => Mark::KeepThis(bits.up_to(15)?),
        };
        if marks.len() == 66 {
            return Err(Broken("too much happens to the pictures that are kept"));
        }
        marks.push(mark);
    }
}

impl Weighting {
    /// Reads the weights of the pictures of both lists.
    ///
    /// # Errors
    ///
    /// Fails when they are too large.
    fn read(bits: &mut Bits, counts: [usize; 2], sequence: &Sequence) -> Result<Weighting, Broken> {
        let has_color = sequence.chroma != Layout::Gray;
        let first = bits.up_to(7)?;
        let shifts = [first, if has_color { bits.up_to(7)? } else { 0 }];
        let mut weights = [Vec::new(), Vec::new()];
        for (list, &count) in weights.iter_mut().zip(&counts) {
            for _ in 0..count {
                let mut own = [
                    (1 << shifts[0], 0),
                    (1 << shifts[1], 0),
                    (1 << shifts[1], 0),
                ];
                if bits.flag() {
                    own[0] = read_weight(bits, sequence.depth)?;
                }
                if has_color && bits.flag() {
                    own[1] = read_weight(bits, sequence.color_depth)?;
                    own[2] = read_weight(bits, sequence.color_depth)?;
                }
                list.push(own);
            }
        }
        Ok(Weighting { shifts, weights })
    }
}

/// Reads the weight of a plane whose samples have `depth` bits.
///
/// # Errors
///
/// Fails when it is too large.
fn read_weight(bits: &mut Bits, depth: u8) -> Result<Weight, Broken> {
    let (factor, offset) = (bits.signed(), bits.signed());
    if !(-128..=127).contains(&factor) || !(-128..=127).contains(&offset) {
        return Err(Broken("a weight is too large"));
    }
    Ok((factor, offset << (depth - 8)))
}
