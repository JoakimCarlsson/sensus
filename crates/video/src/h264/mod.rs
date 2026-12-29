//! H.264, as ITU-T H.264 describes it.

mod bits;
mod buffer;
mod cabac;
mod cabac_writer;
mod choose;
mod clock;
mod encoder;
mod filter;
mod forward;
mod frame;
mod head;
mod header;
mod inter;
mod intra;
mod macroblock;
mod motion;
mod picture;
mod put;
mod sets;
mod slice;
mod strips;
mod syntax;
mod tables;
mod transform;
#[cfg_attr(not(target_arch = "x86_64"), path = "narrow.rs")]
mod wide;

pub use encoder::Encoder;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use bits::{Bits, unescape};
use buffer::{Buffer, Kept, Shown};
use clock::Clock;
use frame::{Open, Outcome};
use header::{Header, Kind, Part, set_number};
use picture::{Picture, Rooms, Whole, order_of};
use sets::{Scales, Sequence, Set};
use slice::Data;
use strips::Strips;

use crate::crew::{Crew, Later, Promise};
use crate::{Broken, Decode, Frame};

/// How pictures are coded, and what follows from that for a sequence.
struct Known {
    /// The set.
    set: Arc<Set>,
    /// What levels are multiplied with in pictures of a sequence.
    scales: Option<(Arc<Sequence>, Arc<Scales>)>,
}

/// How many packets wait at most. More would be faster, but each takes much
/// memory.
const MOST_WAITING: usize = 2;
/// How many pictures are decoded at once at most.
const MOST_THREADS: usize = MOST_WAITING + 1;
/// How many pictures wait to be decoded at most.
const MOST_JOBS: usize = 8;
/// Pictures of more macroblocks are decoded one after the other, since several
/// at once take too much memory.
const LARGE: u32 = 4096 * 2304 / 256;

/// Decodes H.264.
///
/// What is kept and shown follows from the headers alone, so that whole frames
/// can be decoded beside each other. Where one refers to another it waits for the
/// rows it needs.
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
    /// Memory that is used again.
    rooms: Arc<Rooms>,
    /// How many packets may wait.
    ahead: usize,
    /// The threads that decode pictures, if packets may wait.
    crew: Option<Crew>,
    /// The packets whose pictures were not handed out.
    waiting: VecDeque<Waiting>,
    /// How the last pictures are.
    jobs: VecDeque<Arc<Later<Outcome>>>,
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
            rooms: Arc::new(Rooms::new()),
            ahead: 0,
            crew: None,
            waiting: VecDeque::new(),
            jobs: VecDeque::new(),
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
    fn read_unit(&mut self, unit: &[u8], time: i64, out: &mut Vec<Shown>) -> Result<bool, Broken> {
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
                return self.read_slice(kind, first >> 5 & 3, data, time, out);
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

    /// Decodes a slice, or its first part. Returns whether it is known to be
    /// fine, which it is not yet if it was kept.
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
        out: &mut Vec<Shown>,
    ) -> Result<bool, Broken> {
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
                return Ok(true);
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
            return Ok(true);
        }
        self.decode_slice(data, true)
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
            let _ = self.decode_slice(data, false);
        }
    }

    /// Decodes a slice of the picture that is open, or keeps it until all are
    /// there. Then `is_counted` tells whether it matters if it is broken. Returns
    /// whether it was decoded.
    ///
    /// # Errors
    ///
    /// Fails when it is broken.
    fn decode_slice(&mut self, data: Data, is_counted: bool) -> Result<bool, Broken> {
        let Some(open) = &mut self.open else {
            return Ok(true);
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
        if open.keeps_slices() {
            open.keep((data, lists, is_counted));
            return Ok(false);
        }
        open.decode(&data, &lists).map(|()| true)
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
        out: &mut Vec<Shown>,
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
            self.rooms.clear();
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
        let rooms = self.rooms.clone();
        self.open = Some(Open::new(id, header, sequence, order, time, rooms));
        self.is_running = true;
        Ok(())
    }

    /// Returns the number of the next frame.
    fn take_id(&mut self) -> u32 {
        self.next = (self.next + 1) & 0xff_ffff;
        self.next
    }

    /// Fills in frames whose numbers were left out before a picture.
    fn fill_gap(&mut self, header: &Header, sequence: &Arc<Sequence>, out: &mut Vec<Shown>) {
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
                .find_map(|kept| kept.picture.as_ref())
                .and_then(|last| last.whole.wait());
            let samples = match last {
                Some(last) => last.samples.clone(),
                None => Picture::gray_frame(sequence),
            };
            let whole = Whole {
                samples,
                maps: Vec::new(),
                notes: Vec::new(),
                rooms: None,
            };
            let picture = Picture::finished(self.take_id(), whole);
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
    fn finish(&mut self, out: &mut Vec<Shown>) {
        self.decode_parts();
        if !std::mem::take(&mut self.is_running) {
            return;
        }
        let Some(mut open) = self.open.take() else {
            return;
        };
        let kept = self.buffer.kept.iter().rev();
        let last = kept
            .filter_map(|kept| kept.picture.as_ref())
            .next()
            .cloned();
        if !open.keeps_slices() {
            open.finish(last.as_deref());
        }
        let part = open.header.part;
        let mut keeping = buffer::Keeping::default();
        if open.header.is_referred {
            keeping = self
                .buffer
                .mark(&open.header, &open.sequence, open.is_second);
        }
        let mut order = open.order;
        let mut number = open.header.number;
        if open.header.is_reset() {
            self.buffer.show_all(out);
            order = self.clock.reset(order, part);
            number = 0;
        }
        if !open.is_second {
            self.buffer.kept.push(Kept {
                picture: None,
                sequence: open.sequence.clone(),
                number,
                order,
                short: 0,
                long: 0,
                long_number: 0,
                is_missing: false,
                is_waiting: true,
            });
        }
        if let Some(kept) = self.buffer.kept.last_mut() {
            kept.order = order;
            if keeping.is_short {
                kept.short |= part.fields();
            }
            if let Some(number) = keeping.long {
                kept.long |= part.fields();
                kept.long_number = number;
            }
        }
        if open.keeps_slices() {
            let sequence = open.sequence.clone();
            let picture = self.decode_beside(open, last);
            if let Some(kept) = self.buffer.kept.last_mut() {
                kept.picture = Some(picture);
            }
            self.buffer.show_ready(&sequence, out);
            return;
        }
        (open.order, open.header.number) = (order, number);
        let is_whole = part == Part::Frame || open.is_second;
        self.open = Some(open);
        if is_whole {
            self.close(out);
        }
    }

    /// Lets the crew decode a frame whose slices were kept, or decodes it now if
    /// there is none or the frame is so large that several at once take too much
    /// memory. `last` is the frame before.
    fn decode_beside(&mut self, open: Open, last: Option<Arc<Picture>>) -> Arc<Picture> {
        let size = open.sequence.width * open.sequence.height;
        let crew = self.crew.as_ref().filter(|_| size <= LARGE);
        let is_needed = crew.is_some() && open.header.is_referred;
        let (writer, strips) = is_needed.then(|| Strips::new(&open.sequence)).unzip();
        let (promise, whole) = Promise::new();
        let picture = Arc::new(Picture {
            id: open.id,
            whole,
            strips: Mutex::new(strips),
            has_fields: false,
            is_adaptive: false,
        });
        let (told, outcome) = Promise::new();
        let own = picture.clone();
        let job = move || {
            let (whole, outcome) = open.complete(writer, last.as_deref());
            promise.keep(whole);
            own.drop_strips();
            told.keep(outcome);
        };
        while self.jobs.len() >= if crew.is_some() { MOST_JOBS } else { 1 } {
            self.jobs.pop_front().map(|job| job.wait().is_some());
        }
        match crew {
            Some(crew) => crew.add(job),
            None => job(),
        }
        self.jobs.push_back(outcome.clone());
        if let Some(last) = self.waiting.back_mut() {
            last.jobs.push(outcome);
        }
        picture
    }

    /// Finishes the frame that is decoded, and shows those that are ready.
    fn close(&mut self, out: &mut Vec<Shown>) {
        let Some(mut open) = self.open.take() else {
            return;
        };
        let whole = open.close();
        if let Some(last) = self.waiting.back_mut() {
            let (promise, outcome) = Promise::new();
            promise.keep(open.outcome);
            last.jobs.push(outcome);
        }
        if let Some(kept) = self.buffer.kept.last_mut() {
            kept.picture = Some(Arc::new(open.picture(whole)));
        }
        self.buffer.show_ready(&open.sequence, out);
    }

    /// Starts to decode a packet, and adds it to those that wait.
    fn submit(&mut self, data: &[u8], time: i64) {
        self.waiting.push_back(Waiting::default());
        let mut own = Waiting::default();
        let mut rest = data;
        while !rest.is_empty() {
            let next = match self.length {
                0 => take_started(rest),
                length => take_unit(rest, length),
            };
            let Some((unit, behind)) = next else {
                own.outcome.add(Err(Broken("a packet is cut off")));
                break;
            };
            rest = behind;
            own.is_damaged |= unit.first().is_some_and(|head| head & 0x80 != 0);
            match self.read_unit(unit, time, &mut own.shown) {
                Ok(is_picture) => own.outcome.is_good |= is_picture,
                Err(broken) => own.outcome.add(Err(broken)),
            }
        }
        self.finish(&mut own.shown);
        if let Some(last) = self.waiting.back_mut() {
            own.jobs = std::mem::take(&mut last.jobs);
            *last = own;
        }
    }

    /// Waits for the first packet and hands out what is shown then.
    ///
    /// # Errors
    ///
    /// Fails when nothing of a picture in the packet could be decoded.
    fn settle_first(&mut self, out: &mut Vec<Arc<Frame>>) -> Result<(), Broken> {
        let Some(own) = self.waiting.pop_front() else {
            return Ok(());
        };
        let mut outcome = own.outcome;
        for job in &own.jobs {
            let done = job.wait().copied().unwrap_or_default();
            outcome.is_good |= done.is_good;
            outcome.error = outcome.error.or(done.error);
        }
        out.extend(own.shown.iter().filter_map(Shown::frame));
        self.is_damaged = own.is_damaged || outcome.error.is_some();
        match outcome.error {
            Some(error) if !outcome.is_good => Err(error),
            _ => Ok(()),
        }
    }
}

/// A packet whose pictures are being decoded.
#[derive(Default)]
struct Waiting {
    /// How those of its slices are that do not belong to a job.
    outcome: Outcome,
    /// Whether it is said to be damaged.
    is_damaged: bool,
    /// How the pictures are that are decoded elsewhere.
    jobs: Vec<Arc<Later<Outcome>>>,
    /// What is shown after it.
    shown: Vec<Shown>,
}

impl Waiting {
    /// Reports whether nobody has to wait for it.
    fn is_settled(&self) -> bool {
        self.jobs.iter().all(|job| job.is_settled())
            && self.shown.iter().all(|own| own.picture.whole.is_settled())
    }
}

impl Decode for Decoder {
    fn decode(&mut self, data: &[u8], time: i64, out: &mut Vec<Arc<Frame>>) -> Result<(), Broken> {
        self.submit(data, time);
        while let Some(first) = self.waiting.front() {
            if self.waiting.len() <= self.ahead && !first.is_settled() {
                break;
            }
            self.settle_first(out)?;
        }
        Ok(())
    }

    fn work_ahead(&mut self, packets: usize) {
        self.ahead = packets.min(MOST_WAITING);
        if packets == 0 {
            self.crew = None;
        } else if self.crew.is_none() {
            let most = std::thread::available_parallelism().map_or(1, usize::from);
            self.crew = Some(Crew::new(most.min(MOST_THREADS)));
        }
    }

    fn settle(&mut self, out: &mut Vec<Arc<Frame>>) -> Result<(), Broken> {
        self.settle_first(out)
    }

    fn behind(&self) -> usize {
        self.waiting.len()
    }

    fn was_damaged(&self) -> bool {
        self.is_damaged
    }

    fn flush(&mut self, out: &mut Vec<Arc<Frame>>) {
        let mut shown = Vec::new();
        self.finish(&mut shown);
        self.close(&mut shown);
        self.buffer.show_all(&mut shown);
        while !self.waiting.is_empty() {
            let _ = self.settle_first(out);
        }
        out.extend(shown.iter().filter_map(Shown::frame));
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
        self.waiting.clear();
        if let Some(crew) = &self.crew {
            crew.clear();
        }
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
