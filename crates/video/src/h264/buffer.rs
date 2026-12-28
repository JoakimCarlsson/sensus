//! The pictures that are kept, to be referred to or to be shown later.

use std::sync::Arc;

use super::header::{Change, Header, Kind, Mark, Part};
use super::picture::{Picture, Reference, order_of};
use super::sets::{Order, Sequence};
use crate::Frame;

/// Stands for the time at which a field that is not there is shown.
pub const NEVER: i32 = i32::MAX;

/// A frame that is kept, or one of its fields.
pub struct Kept {
    /// The picture; nothing while its second field may still come.
    pub picture: Option<Arc<Picture>>,
    /// The sequence it is of.
    pub sequence: Arc<Sequence>,
    /// The number of the frame.
    pub number: u32,
    /// When its fields are shown.
    pub order: [i32; 2],
    /// The bits of the fields that are referred to by their number.
    pub short: u8,
    /// The bits of the fields that are kept long.
    pub long: u8,
    /// The number it is kept long under.
    pub long_number: u32,
    /// Whether it only stands for a number that was left out.
    pub is_missing: bool,
    /// Whether it is still to be shown.
    pub is_waiting: bool,
}

impl Kept {
    /// Returns when it is shown.
    fn shown_at(&self) -> i32 {
        order_of(self.order, Part::Frame)
    }

    /// Returns a part of it to refer to.
    fn part(&self, part: Part) -> Option<Reference> {
        Some(Reference {
            picture: self.picture.clone()?,
            part,
            order: self.order,
            is_long: self.long & part.fields() != 0,
        })
    }
}

/// How a picture that was just decoded is kept.
#[derive(Clone, Copy, Default)]
pub struct Keeping {
    /// Whether it is referred to by its number.
    pub is_short: bool,
    /// The number it is kept long under.
    pub long: Option<u32>,
}

/// A picture that is to be shown.
pub struct Shown {
    /// The picture.
    pub picture: Arc<Picture>,
    /// The sequence it is of.
    pub sequence: Arc<Sequence>,
}

impl Shown {
    /// Waits for the picture and returns it as it is shown.
    pub fn frame(&self) -> Option<Arc<Frame>> {
        let whole = self.picture.whole.wait()?;
        Some(self.sequence.cut(&whole.samples))
    }
}

/// The pictures that are kept, in the order in which they were decoded.
#[derive(Default)]
pub struct Buffer {
    /// The pictures.
    pub kept: Vec<Kept>,
}

/// Returns the number of a frame relative to that of the picture, given how
/// many numbers there are.
fn wrapped(number: u32, current: u32, count: u32) -> i32 {
    match number > current {
        true => number as i32 - count as i32,
        false => number as i32,
    }
}

/// Returns the frame and the bits of the fields that a picture's number stands
/// for in a picture of some part.
fn split(number: i32, part: Part) -> (i32, u8) {
    match (part, number & 1) {
        (Part::Frame, _) => (number, 3),
        (_, 1) => (number >> 1, part.fields()),
        _ => (number >> 1, 3 - part.fields()),
    }
}

/// Returns the part of a frame that has some fields.
fn part_of(fields: u8) -> Part {
    match fields {
        1 => Part::Top,
        2 => Part::Bottom,
        _ => Part::Frame,
    }
}

/// Lists the fields of frames, of which `fields` tells those that count, so that
/// those of both parities take turns.
fn take_turns(frames: &[&Kept], fields: impl Fn(&Kept) -> u8, part: Part) -> Vec<Reference> {
    let fields = &fields;
    let of = |bits: u8| {
        let frames = frames.iter().filter(move |kept| fields(kept) & bits != 0);
        frames.filter_map(move |kept| kept.part(part_of(bits)))
    };
    let (own, other) = (part.fields(), 3 - part.fields());
    let (mut own, mut other) = (of(own), of(other));
    let mut out = Vec::new();
    loop {
        let (first, second) = (own.next(), other.next());
        let is_end = first.is_none() || second.is_none();
        out.extend(first);
        out.extend(second);
        if is_end {
            out.extend(own);
            out.extend(other);
            return out;
        }
    }
}

impl Buffer {
    /// Returns the pictures both lists of a slice start with. `order` is when
    /// the picture is shown.
    fn first_lists(&self, header: &Header, sequence: &Sequence, order: i32) -> [Vec<Reference>; 2] {
        let is_field = header.part.is_field();
        let is_used = |bits: u8| if is_field { bits != 0 } else { bits == 3 };
        let count = 1 << sequence.frame_bits;
        let mut short: Vec<&Kept> = self
            .kept
            .iter()
            .filter(|kept| is_used(kept.short))
            .collect();
        let mut long: Vec<&Kept> = self.kept.iter().filter(|kept| is_used(kept.long)).collect();
        long.sort_by_key(|kept| kept.long_number);
        let list = |short: &[&Kept]| -> Vec<Reference> {
            if is_field {
                let mut out = take_turns(short, |kept| kept.short, header.part);
                out.extend(take_turns(&long, |kept| kept.long, header.part));
                return out;
            }
            short
                .iter()
                .chain(&long)
                .filter_map(|kept| kept.part(Part::Frame))
                .collect()
        };
        if header.kind != Kind::B {
            short.sort_by_key(|kept| -wrapped(kept.number, header.number, count));
            return [list(&short), Vec::new()];
        }
        if matches!(sequence.order, Order::Bits(_)) {
            short.retain(|kept| !kept.is_missing);
        }
        short.sort_by_key(|kept| kept.shown_at());
        let is_before = |kept: &&Kept| match is_field {
            true => kept.shown_at() <= order,
            false => kept.shown_at() < order,
        };
        let split = short.partition_point(is_before);
        let (before, after) = short.split_at(split);
        let back = || before.iter().rev().copied();
        let ahead = || after.iter().copied();
        let first = list(&back().chain(ahead()).collect::<Vec<_>>());
        let mut second = list(&ahead().chain(back()).collect::<Vec<_>>());
        if second.len() > 1
            && first
                .iter()
                .map(Reference::name)
                .eq(second.iter().map(Reference::name))
        {
            second.swap(0, 1);
        }
        [first, second]
    }

    /// Returns the pictures a slice refers to. `order` is when its picture is
    /// shown. Those that are lost are replaced with others, or `lost`.
    pub fn lists(
        &self,
        header: &Header,
        sequence: &Sequence,
        order: i32,
        lost: impl Fn() -> Arc<Picture>,
    ) -> [Vec<Reference>; 2] {
        let mut lists = self.first_lists(header, sequence, order);
        for (list, (changes, &count)) in lists
            .iter_mut()
            .zip(header.changes.iter().zip(&header.counts))
        {
            list.truncate(count);
            self.change(list, changes, header, sequence);
            list.truncate(count);
            if list.len() < count {
                let last = self
                    .kept
                    .iter()
                    .rev()
                    .find_map(|kept| kept.part(header.part));
                let usual = list.first().cloned().or(last).unwrap_or_else(|| Reference {
                    picture: lost(),
                    part: header.part,
                    order: [order; 2],
                    is_long: false,
                });
                list.resize(count, usual);
            }
        }
        lists
    }

    /// Changes a list as a slice wants it.
    fn change(
        &self,
        list: &mut Vec<Reference>,
        changes: &[Change],
        header: &Header,
        sequence: &Sequence,
    ) {
        let count = 1i32 << sequence.frame_bits;
        let (own, most) = match header.part {
            Part::Frame => (header.number as i32, count),
            _ => (header.number as i32 * 2 + 1, count * 2),
        };
        let mut expected = own;
        let mut at = 0;
        for change in changes {
            let found = match *change {
                Change::Long(number) => {
                    let (number, fields) = split(number.min(1 << 20) as i32, header.part);
                    let is_it = |kept: &&Kept| {
                        kept.long_number as i32 == number && kept.long & fields == fields
                    };
                    self.kept
                        .iter()
                        .find(is_it)
                        .and_then(|kept| kept.part(part_of(fields)))
                }
                Change::Back(by) | Change::Ahead(by) => {
                    let by = by.min(most as u32) as i32;
                    let is_back = matches!(change, Change::Back(_));
                    expected = (expected + if is_back { -by } else { by }).rem_euclid(most);
                    let number = if expected > own {
                        expected - most
                    } else {
                        expected
                    };
                    self.find_short(number, header, sequence)
                        .and_then(|(at, fields)| self.kept[at].part(part_of(fields)))
                }
            };
            let Some(found) = found else {
                continue;
            };
            let name = found.name();
            at = list.len().min(at);
            list.insert(at, found);
            at += 1;
            let mut place = 0;
            list.retain(|other| {
                place += 1;
                place <= at || other.name() != name
            });
        }
    }

    /// Finds a picture that is referred to by its number: its place, and the
    /// bits of its fields.
    fn find_short(&self, number: i32, header: &Header, sequence: &Sequence) -> Option<(usize, u8)> {
        let count = 1 << sequence.frame_bits;
        let (number, fields) = split(number, header.part);
        let is_it = |kept: &Kept| {
            kept.short & fields == fields && wrapped(kept.number, header.number, count) == number
        };
        Some((self.kept.iter().position(is_it)?, fields))
    }

    /// Changes which pictures are referred to after a picture was decoded, and
    /// returns how that one is kept. `is_second` tells whether it is the second
    /// field of the last frame.
    pub fn mark(&mut self, header: &Header, sequence: &Sequence, is_second: bool) -> Keeping {
        let mut keeping = Keeping {
            is_short: true,
            long: None,
        };
        let own = if is_second {
            self.kept.len().wrapping_sub(1)
        } else {
            usize::MAX
        };
        if header.is_key && !is_second {
            self.forget_all();
            if header.is_long {
                keeping = Keeping {
                    is_short: false,
                    long: Some(0),
                };
            }
        } else if let Some(marks) = &header.marks {
            for mark in marks {
                self.apply(mark, header, sequence, own, &mut keeping);
            }
        }
        let is_pair = is_second
            && self
                .kept
                .last()
                .is_some_and(|kept| kept.short | kept.long != 0);
        let most = sequence.kept.max(1) as usize - usize::from(!is_pair);
        self.slide(most, header.number, 1 << sequence.frame_bits);
        keeping
    }

    /// Forgets the oldest pictures until at most `most` are referred to.
    pub fn slide(&mut self, most: usize, number: u32, count: u32) {
        while self
            .kept
            .iter()
            .filter(|kept| kept.short | kept.long != 0)
            .count()
            > most
        {
            let short = self.kept.iter_mut().filter(|kept| kept.short != 0);
            let oldest = short.min_by_key(|kept| wrapped(kept.number, number, count));
            match oldest {
                Some(kept) => (kept.short, kept.long) = (0, 0),
                None => {
                    if let Some(kept) = self.kept.iter_mut().find(|kept| kept.long != 0) {
                        kept.long = 0;
                    }
                }
            }
        }
    }

    /// Makes no picture be referred to.
    pub fn forget_all(&mut self) {
        for kept in &mut self.kept {
            (kept.short, kept.long) = (0, 0);
        }
    }

    /// Does what is written to happen to the pictures. `own` is the place of
    /// the picture's first field.
    fn apply(
        &mut self,
        mark: &Mark,
        header: &Header,
        sequence: &Sequence,
        own: usize,
        keeping: &mut Keeping,
    ) {
        let current = match header.part {
            Part::Frame => header.number as i32,
            _ => header.number as i32 * 2 + 1,
        };
        let back = |by: u32| current.wrapping_sub_unsigned(by);
        match *mark {
            Mark::Forget(by) => {
                if let Some((at, fields)) = self.find_short(back(by), header, sequence) {
                    self.kept[at].short &= !fields;
                }
            }
            Mark::ForgetLong(number) => {
                let (number, fields) = split(number.min(1 << 20) as i32, header.part);
                for kept in &mut self.kept {
                    if kept.long_number as i32 == number {
                        kept.long &= !fields;
                    }
                }
            }
            Mark::Keep(by, number) => {
                if let Some((at, fields)) = self.find_short(back(by), header, sequence) {
                    self.free_long(number, at);
                    let kept = &mut self.kept[at];
                    kept.short &= !fields;
                    kept.long |= fields;
                    kept.long_number = number;
                }
            }
            Mark::Limit(count) => {
                for kept in self
                    .kept
                    .iter_mut()
                    .filter(|kept| kept.long_number >= count)
                {
                    kept.long = 0;
                }
            }
            Mark::Reset => {
                self.forget_all();
                *keeping = Keeping {
                    is_short: true,
                    long: None,
                };
            }
            Mark::KeepThis(number) => {
                self.free_long(number, own);
                *keeping = Keeping {
                    is_short: false,
                    long: Some(number),
                };
            }
        }
    }

    /// Forgets the picture that is kept long under a number, unless it is the
    /// one at a place.
    fn free_long(&mut self, number: u32, own: usize) {
        for (at, kept) in self.kept.iter_mut().enumerate() {
            if at != own && kept.long_number == number {
                kept.long = 0;
            }
        }
    }

    /// Shows pictures until so few are left as a sequence needs.
    pub fn show_ready(&mut self, sequence: &Sequence, out: &mut Vec<Shown>) {
        loop {
            self.drop_unused();
            let waiting = self.kept.iter().filter(|kept| kept.is_waiting).count();
            let is_over = waiting > sequence.reordered.unwrap_or(sequence.held)
                || self.kept.len() > sequence.held;
            if !is_over || !self.show_next(out) {
                return;
            }
        }
    }

    /// Shows all pictures that wait.
    pub fn show_all(&mut self, out: &mut Vec<Shown>) {
        while self.show_next(out) {}
        self.drop_unused();
    }

    /// Shows the picture that comes first, and returns whether there is one.
    fn show_next(&mut self, out: &mut Vec<Shown>) -> bool {
        let waiting = self.kept.iter_mut().filter(|kept| kept.is_waiting);
        let Some(first) = waiting.min_by_key(|kept| kept.shown_at()) else {
            return false;
        };
        first.is_waiting = false;
        if let Some(picture) = &first.picture {
            out.push(Shown {
                picture: picture.clone(),
                sequence: first.sequence.clone(),
            });
        }
        true
    }

    /// Lets go of pictures that are neither referred to nor to be shown.
    fn drop_unused(&mut self) {
        let is_unused = |kept: &mut Kept| !kept.is_waiting && kept.short | kept.long == 0;
        self.kept.retain_mut(|kept| !is_unused(kept));
    }
}
