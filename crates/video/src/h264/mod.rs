//! H.264, as ITU-T H.264 describes it.

mod bits;
mod buffer;
mod cabac;
mod clock;
mod filter;
mod frame;
mod header;
mod inter;
mod intra;
mod macroblock;
mod motion;
mod picture;
mod sets;
mod slice;
mod tables;
mod transform;
mod wide;

use std::sync::Arc;

use bits::{Bits, unescape};
use buffer::{Buffer, Kept};
use clock::Clock;
use frame::Open;
use header::{Header, Kind, Part, set_number};
use picture::{Picture, order_of};
use sets::{Scales, Sequence, Set};
use slice::Data;

use crate::{Broken, Decode, Frame};

/// How pictures are coded, and what follows from that for a sequence.
struct Known {
    /// The set.
    set: Arc<Set>,
    /// What levels are multiplied with in pictures of a sequence.
    scales: Option<(Arc<Sequence>, Arc<Scales>)>,
}

/// Decodes H.264.
pub struct Decoder {
    /// How many bytes tell the length of a NAL unit, or 0 if start codes stand
    /// between them.
    length: usize,
    /// The sequence parameter sets.
    sequences: Vec<Option<Arc<Sequence>>>,
    /// The picture parameter sets.
    sets: Vec<Option<Known>>,
    /// The sequence that is decoded.
    sequence: Option<Arc<Sequence>>,
    /// The pictures that are kept.
    buffer: Buffer,
    /// Tells when pictures are shown.
    clock: Clock,
    /// The frame that is decoded.
    open: Option<Open>,
    /// Whether slices may still be added to the picture that is decoded.
    is_running: bool,
    /// A slice whose parts are not all there yet, and its number.
    parts: Option<(Data, u32)>,
    /// Whether pictures can be decoded from here on.
    is_started: bool,
    /// Whether the next picture is said to be one to start from.
    is_recovery: bool,
    /// Whether a part of the last packet was broken.
    is_damaged: bool,
    /// When the picture is shown that decoding started from, if ones that come
    /// before it may need others that are not there.
    start: Option<i32>,
    /// The number of the next frame.
    next: u32,
    /// Frames whose memory can be used again once nobody has them any more.
    frames: Vec<Arc<Frame>>,
}

/// Says that a parameter set is missing.
const NO_SET: Broken = Broken("a parameter set is missing");

impl Decoder {
    /// Makes a decoder. `setup` is the content of an `avcC` box, or nothing if
    /// start codes stand between NAL units.
    ///
    /// # Errors
    ///
    /// Fails when the setup is broken.
    pub fn new(setup: &[u8]) -> Result<Decoder, Broken> {
        let mut decoder = Decoder {
            length: 0,
            sequences: vec![None; 32],
            sets: (0..256).map(|_| None).collect(),
            sequence: None,
            buffer: Buffer::default(),
            clock: Clock::default(),
            open: None,
            is_running: false,
            parts: None,
            is_started: false,
            is_recovery: false,
            is_damaged: false,
            start: None,
            next: 0,
            frames: Vec::new(),
        };
        if setup.is_empty() {
            return Ok(decoder);
        }
        let [1, _, _, _, length, count, rest @ ..] = setup else {
            return Err(Broken("the setup is broken"));
        };
        decoder.length = usize::from(length & 3) + 1;
        let rest = decoder.read_sets(rest, count & 31)?;
        if let [count, rest @ ..] = rest {
            decoder.read_sets(rest, *count)?;
        }
        Ok(decoder)
    }

    /// Reads `count` parameter sets with their lengths, and returns what comes
    /// behind them.
    ///
    /// # Errors
    ///
    /// Fails when they are cut off or broken.
    fn read_sets<'d>(&mut self, mut data: &'d [u8], count: u8) -> Result<&'d [u8], Broken> {
        for _ in 0..count {
            let (unit, rest) = take_unit(data, 2).ok_or(Broken("the setup is cut off"))?;
            self.read_set(unit)?;
            data = rest;
        }
        Ok(data)
    }

    /// Reads a parameter set.
    ///
    /// # Errors
    ///
    /// Fails when it is broken.
    fn read_set(&mut self, unit: &[u8]) -> Result<(), Broken> {
        let Some((first, rest)) = unit.split_first() else {
            return Ok(());
        };
        let mut data = Vec::new();
        unescape(rest, &mut data);
        match first & 31 {
            7 => {
                let (id, sequence) = Sequence::read(&data)?;
                let slot = &mut self.sequences[id];
                if slot.as_deref() != Some(&sequence) {
                    *slot = Some(Arc::new(sequence));
                }
            }
            8 => {
                let is_full = |id: usize| {
                    let sequence = self.sequences[id].as_deref();
                    sequence.is_some_and(|sequence| sequence.layout() == crate::Layout::Full)
                };
                let (id, set) = Set::read(&data, is_full)?;
                self.sets[id] = Some(Known {
                    set: Arc::new(set),
                    scales: None,
                });
            }
            _ => {}
        }
        Ok(())
    }

    /// Decodes a NAL unit, and returns whether it had something of a picture.
    ///
    /// # Errors
    ///
    /// Fails when it is broken.
    fn read_unit(
        &mut self,
        unit: &[u8],
        time: i64,
        out: &mut Vec<Arc<Frame>>,
    ) -> Result<bool, Broken> {
        let Some((&first, rest)) = unit.split_first() else {
            return Ok(false);
        };
        let kind = first & 31;
        if !matches!(kind, 3 | 4) {
            self.decode_parts();
        }
        match kind {
            1 | 2 | 5 => {
                let mut data = Vec::new();
                unescape(rest, &mut data);
                self.read_slice(kind, first >> 5 & 3, data, time, out)?;
                return Ok(true);
            }
            3 | 4 => {
                let mut data = Vec::new();
                unescape(rest, &mut data);
                self.add_part(usize::from(kind) - 2, data);
            }
            6 => {
                let mut data = Vec::new();
                unescape(rest, &mut data);
                self.is_recovery |= is_recovery(&data);
            }
            7 | 8 => {
                self.finish(out);
                self.read_set(unit)?;
            }
            _ => {}
        }
        Ok(false)
    }

    /// Decodes a slice, or its first part.
    ///
    /// # Errors
    ///
    /// Fails when its header is broken or nothing can be decoded yet.
    fn read_slice(
        &mut self,
        unit: u8,
        reference: u8,
        data: Vec<u8>,
        time: i64,
        out: &mut Vec<Arc<Frame>>,
    ) -> Result<(), Broken> {
        let mut bits = Bits::new(&data);
        let known = self.sets[set_number(&bits)?].as_mut().ok_or(NO_SET)?;
        let set = known.set.clone();
        let sequence = self.sequences[set.sequence].clone().ok_or(NO_SET)?;
        let header = Header::read(&mut bits, unit, reference, &sequence, &set)?;
        let scales = match &known.scales {
            Some((of, scales)) if Arc::ptr_eq(of, &sequence) => scales.clone(),
            _ => {
                let scales = Arc::new(set.scales(&sequence));
                known.scales = Some((sequence.clone(), scales.clone()));
                scales
            }
        };
        let is_same = self.is_running
            && self
                .open
                .as_ref()
                .is_some_and(|open| open.header.is_same_picture(&header));
        if !is_same {
            if header.redundancy > 0 {
                return Ok(());
            }
            self.finish(out);
            self.start(&header, sequence, time, out)?;
        }
        let mut number = 0;
        if unit == 2 {
            number = bits.number();
            if set.has_redundant {
                bits.number();
            }
        }
        let start = bits.place();
        let data = Data {
            header,
            set,
            scales,
            bytes: [data, Vec::new(), Vec::new()],
            starts: [start, 0, 0],
            is_split: unit == 2,
        };
        if unit == 2 {
            self.parts = Some((data, number));
            return Ok(());
        }
        self.decode_slice(&data)
    }

    /// Adds the second or third part of a slice.
    fn add_part(&mut self, part: usize, data: Vec<u8>) {
        let Some((slice, number)) = &mut self.parts else {
            return;
        };
        let mut bits = Bits::new(&data);
        if bits.number() != *number {
            return;
        }
        if self
            .sequence
            .as_ref()
            .is_some_and(|sequence| sequence.is_separate)
        {
            bits.skip(2);
        }
        if slice.set.has_redundant {
            bits.number();
        }
        slice.starts[part] = bits.place();
        slice.bytes[part] = data;
    }

    /// Decodes the slice whose parts were gathered. What is broken in it is
    /// concealed.
    fn decode_parts(&mut self) {
        if let Some((data, _)) = self.parts.take() {
            let _ = self.decode_slice(&data);
        }
    }

    /// Decodes a slice of the picture that is open.
    ///
    /// # Errors
    ///
    /// Fails when it is broken.
    fn decode_slice(&mut self, data: &Data) -> Result<(), Broken> {
        let Some(open) = &mut self.open else {
            return Ok(());
        };
        let header = &data.header;
        let is_inter = header.kind.is_inter();
        if is_inter
            && open.is_second
            && let Some(first) = self.buffer.kept.last_mut()
            && first.short | first.long != 0
            && first.picture.is_none()
        {
            first.picture = Some(Arc::new(open.copy()));
        }
        let mut lists = [Vec::new(), Vec::new()];
        if is_inter {
            let sequence = &open.sequence;
            let lost = || Arc::new(Picture::gray(sequence));
            lists = self
                .buffer
                .lists(header, sequence, order_of(open.order, header.part), lost);
        }
        open.decode(data, &lists)
    }

    /// Starts a picture.
    ///
    /// # Errors
    ///
    /// Fails when it cannot be decoded because of what is missing.
    fn start(
        &mut self,
        header: &Header,
        sequence: Arc<Sequence>,
        time: i64,
        out: &mut Vec<Arc<Frame>>,
    ) -> Result<(), Broken> {
        let is_recovery = std::mem::take(&mut self.is_recovery);
        if let Some(open) = &mut self.open {
            if open.is_pair(header) && Arc::ptr_eq(&open.sequence, &sequence) {
                let order = self.clock.order(header, &sequence);
                open.start_second(header, order);
                self.is_running = true;
                return Ok(());
            }
            self.close(out);
        }
        let is_alike = self
            .sequence
            .as_ref()
            .is_some_and(|own| own.is_alike(&sequence));
        let can_start = header.is_key || is_recovery || matches!(header.kind, Kind::I | Kind::SI);
        if !(self.is_started && is_alike || can_start) {
            return Err(Broken("there is no key frame yet"));
        }
        if header.is_key || !is_alike {
            self.buffer.show_all(out);
        }
        if !is_alike {
            self.buffer = Buffer::default();
            self.frames.clear();
            self.is_started = false;
        }
        self.sequence = Some(sequence.clone());
        let is_first = !self.is_started;
        if !header.is_key && !is_first {
            self.fill_gap(header, &sequence, out);
        }
        let order = self.clock.order(header, &sequence);
        let shown_at = order_of(order, Part::Frame);
        if header.is_key {
            self.start = None;
        } else if is_first {
            self.start = Some(shown_at);
        } else if self.start.is_some_and(|start| shown_at < start) && header.kind.is_inter() {
            return Err(Broken("the picture needs others that are not there"));
        }
        self.is_started = true;
        let id = self.take_id();
        let spare = self.take_spare();
        self.open = Some(Open::new(id, header, sequence, order, time, spare));
        self.is_running = true;
        Ok(())
    }

    /// Returns the number of the next frame.
    fn take_id(&mut self) -> u32 {
        self.next = (self.next + 1) & 0xff_ffff;
        self.next
    }

    /// Returns memory that can be used again.
    fn take_spare(&mut self) -> (Option<Frame>, Vec<picture::Map>) {
        let mut maps = Vec::new();
        for picture in self.buffer.spare.drain(..) {
            if let Ok(picture) = Arc::try_unwrap(picture) {
                maps = picture.maps;
                self.frames.push(picture.samples);
            }
        }
        let free = self
            .frames
            .iter_mut()
            .position(|frame| Arc::get_mut(frame).is_some());
        let frame = free.and_then(|at| Arc::into_inner(self.frames.swap_remove(at)));
        if self.frames.len() > 8 {
            self.frames.remove(0);
        }
        (frame, maps)
    }

    /// Fills in frames whose numbers were left out before a picture.
    fn fill_gap(&mut self, header: &Header, sequence: &Arc<Sequence>, out: &mut Vec<Arc<Frame>>) {
        let count = 1u32 << sequence.frame_bits;
        let last = self.clock.reference;
        if header.number == last {
            return;
        }
        let missing = (header.number + count - last - 1) % count;
        for back in (1..=missing.min(sequence.kept)).rev() {
            let number = (header.number + count - back) % count;
            let order = self.clock.skip(number, sequence);
            let most = sequence.kept.max(1) as usize - 1;
            self.buffer.slide(most, number, count);
            let last = self
                .buffer
                .kept
                .iter()
                .rev()
                .find_map(|kept| kept.picture.as_ref());
            let samples = match last {
                Some(last) => last.samples.clone(),
                None => Picture::gray(sequence).samples,
            };
            let picture = Picture {
                id: self.take_id(),
                samples,
                maps: Vec::new(),
                notes: Vec::new(),
                has_fields: false,
                is_adaptive: false,
            };
            self.buffer.kept.push(Kept {
                picture: Some(Arc::new(picture)),
                sequence: sequence.clone(),
                number,
                order,
                short: 3,
                long: 0,
                long_number: 0,
                is_missing: true,
                is_waiting: false,
            });
            self.buffer.show_ready(sequence, out);
        }
    }

    /// Finishes the picture that is decoded: a frame or a field.
    fn finish(&mut self, out: &mut Vec<Arc<Frame>>) {
        self.decode_parts();
        if !std::mem::take(&mut self.is_running) {
            return;
        }
        let Some(open) = &mut self.open else {
            return;
        };
        let last = self
            .buffer
            .kept
            .iter()
            .rev()
            .find_map(|kept| kept.picture.as_ref());
        open.finish(last.map(|picture| &*picture.samples));
        let header = &open.header;
        let fields = header.part.fields();
        let mut keeping = buffer::Keeping::default();
        if header.is_referred {
            keeping = self.buffer.mark(header, &open.sequence, open.is_second);
        }
        if header.is_reset() {
            self.buffer.show_all(out);
            open.order = self.clock.reset(open.order, header.part);
            open.header.number = 0;
        }
        if !open.is_second {
            self.buffer.kept.push(Kept {
                picture: None,
                sequence: open.sequence.clone(),
                number: open.header.number,
                order: open.order,
                short: 0,
                long: 0,
                long_number: 0,
                is_missing: false,
                is_waiting: true,
            });
        }
        if let Some(kept) = self.buffer.kept.last_mut() {
            kept.order = open.order;
            if keeping.is_short {
                kept.short |= fields;
            }
            if let Some(number) = keeping.long {
                kept.long |= fields;
                kept.long_number = number;
            }
        }
        if fields == 3 || open.is_second {
            self.close(out);
        }
    }

    /// Finishes the frame that is decoded, and shows those that are ready.
    fn close(&mut self, out: &mut Vec<Arc<Frame>>) {
        let Some(open) = self.open.take() else {
            return;
        };
        let sequence = open.sequence.clone();
        if let Some(kept) = self.buffer.kept.last_mut() {
            kept.picture = Some(Arc::new(open.close()));
        }
        self.buffer.show_ready(&sequence, out);
    }
}

impl Decode for Decoder {
    fn decode(&mut self, data: &[u8], time: i64, out: &mut Vec<Arc<Frame>>) -> Result<(), Broken> {
        let mut error = None;
        let mut has_picture = false;
        let mut is_damaged = false;
        let mut rest = data;
        while !rest.is_empty() {
            let next = match self.length {
                0 => take_started(rest),
                length => take_unit(rest, length),
            };
            let Some((unit, behind)) = next else {
                error = error.or(Some(Broken("a packet is cut off")));
                break;
            };
            rest = behind;
            is_damaged |= unit.first().is_some_and(|head| head & 0x80 != 0);
            match self.read_unit(unit, time, out) {
                Ok(is_picture) => has_picture |= is_picture,
                Err(broken) => error = error.or(Some(broken)),
            }
        }
        self.finish(out);
        self.is_damaged = is_damaged || error.is_some();
        match error {
            Some(error) if !has_picture => Err(error),
            _ => Ok(()),
        }
    }

    fn was_damaged(&self) -> bool {
        self.is_damaged
    }

    fn flush(&mut self, out: &mut Vec<Arc<Frame>>) {
        self.finish(out);
        self.close(out);
        self.buffer.show_all(out);
    }

    fn reset(&mut self) {
        self.buffer = Buffer::default();
        self.clock = Clock::default();
        self.open = None;
        self.is_running = false;
        self.parts = None;
        self.is_started = false;
        self.is_recovery = false;
        self.start = None;
    }
}

/// Takes a NAL unit whose length is written in `length` bytes before it, and
/// returns what comes behind it.
fn take_unit(data: &[u8], length: usize) -> Option<(&[u8], &[u8])> {
    let (size, rest) = data.split_at_checked(length)?;
    let size = size
        .iter()
        .fold(0, |size, &byte| size << 8 | usize::from(byte));
    rest.split_at_checked(size)
}

/// Takes a NAL unit behind a start code, and returns what comes behind it, from
/// the next start code on.
fn take_started(data: &[u8]) -> Option<(&[u8], &[u8])> {
    let find = |data: &[u8]| {
        let mut at = 2;
        while at < data.len() {
            match data[at] {
                1 if data[at - 1] == 0 && data[at - 2] == 0 => return Some(at - 2),
                0 => at += 1,
                _ => at += 3,
            }
        }
        None
    };
    let data = &data[find(data)? + 3..];
    Some(data.split_at(find(data).unwrap_or(data.len())))
}

/// Returns whether a message says that decoding can start at the next picture.
fn is_recovery(mut data: &[u8]) -> bool {
    let take = |data: &mut &[u8]| {
        let mut sum = 0;
        while let Some((&byte, rest)) = data.split_first() {
            *data = rest;
            sum += usize::from(byte);
            if byte != 255 {
                break;
            }
        }
        sum
    };
    while data.len() > 2 {
        let kind = take(&mut data);
        let size = take(&mut data);
        if kind == 6 {
            return true;
        }
        data = data.get(size..).unwrap_or(&[]);
    }
    false
}

#[cfg(test)]
mod tests;
