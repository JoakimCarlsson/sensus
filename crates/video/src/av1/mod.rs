//! AV1, as the AV1 Bitstream & Decoding Process Specification describes it.

mod area;
mod bits;
mod block;
mod cdef;
mod cdf;
mod coef;
mod compose;
mod deblock;
mod edge;
mod grain;
mod header;
mod inter;
mod intra;
mod mask;
mod modes;
mod motion;
mod paint;
mod residual;
mod restore;
mod shape;
mod store;
mod symbol;
mod tables;
mod task;
mod threads;
mod tile;
mod transform;
mod weigh;

use crate::crew::{Crew, Later, Promise, Shelf};
use crate::{Broken, Decode, Frame, Layout, Meaning};
use bits::{Bits, ENDS, take_size};
use block::Reference;
use header::{Header, Kind, Said, Sequence, Size, Slots};
use std::collections::VecDeque;
use std::sync::{Arc, mpsc};
use store::{Pictures, Stored};
use task::{Notes, Task};

/// The most pixels of a frame.
const MOST_PIXELS: u64 = 1 << 28;
/// How many threads paint a frame at most while others are decoded.
const MOST_THREADS: usize = 6;

/// What the header of a sequence says about its frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Description {
    /// The largest width.
    pub width: u32,
    /// The largest height.
    pub height: u32,
    /// The bits of samples.
    pub depth: u8,
    /// How many colour samples there are.
    pub layout: Layout,
    /// What the samples mean.
    pub meaning: Meaning,
}

/// Returns what the first header of a sequence in a packet, or in the content
/// of an `av1C` box, says, if there is one.
pub fn describe(data: &[u8]) -> Option<Description> {
    let own = Units(units_of(data))
        .map_while(Result::ok)
        .find(|unit| unit.kind == SEQUENCE)?;
    let sequence = Sequence::read(own.data).ok()?;
    Some(Description {
        width: sequence.width,
        height: sequence.height,
        depth: sequence.depth as u8,
        layout: sequence.layout,
        meaning: sequence.meaning,
    })
}

/// Skips the fields of an `av1C` box, which no unit can start with.
fn units_of(data: &[u8]) -> &[u8] {
    match data {
        [0x81, _, _, _, units @ ..] => units,
        units => units,
    }
}

/// The kind of units that hold the header of a sequence.
const SEQUENCE: u8 = 1;
/// The kind of units that hold the header of a frame.
const HEADER: u8 = 3;
/// The kind of units that hold tiles.
const TILES: u8 = 4;
/// The kind of units that hold the header of a frame and tiles.
const FRAME: u8 = 6;

/// A unit of a packet.
struct ObuUnit<'a> {
    /// The kind.
    kind: u8,
    /// The temporal and spatial layer, if it says so.
    layers: Option<[u32; 2]>,
    /// The content.
    data: &'a [u8],
}

/// Splits a packet into units.
struct Units<'a>(&'a [u8]);

impl<'a> Units<'a> {
    /// Takes the next unit off the front.
    fn take(&mut self) -> Result<ObuUnit<'a>, Broken> {
        let mut take = || {
            let (first, rest) = self.0.split_first().ok_or(ENDS)?;
            self.0 = rest;
            Ok(*first)
        };
        let first = take()?;
        if first & 0x80 != 0 {
            return Err(Broken("a unit starts with a wrong bit"));
        }
        let layers = if first & 4 != 0 {
            let own = u32::from(take()?);
            Some([own >> 5, own >> 3 & 3])
        } else {
            None
        };
        let size = if first & 2 != 0 {
            take_size(&mut self.0)?
        } else {
            self.0.len()
        };
        let (data, rest) = self.0.split_at_checked(size).ok_or(ENDS)?;
        self.0 = rest;
        Ok(ObuUnit {
            kind: first >> 3 & 15,
            layers,
            data,
        })
    }
}

impl<'a> Iterator for Units<'a> {
    type Item = Result<ObuUnit<'a>, Broken>;

    /// Returns the next unit; none follow a broken one.
    fn next(&mut self) -> Option<Self::Item> {
        if self.0.is_empty() {
            return None;
        }
        let unit = self.take();
        if unit.is_err() {
            self.0 = &[];
        }
        Some(unit)
    }
}

/// A frame whose tiles are collected.
struct Started<'a> {
    /// The header.
    header: Box<Header>,
    /// The data of the tiles so far.
    tiles: Vec<&'a [u8]>,
}

impl<'a> Started<'a> {
    /// Adds a group of tiles. Reports whether these were the last.
    fn add(&mut self, data: &'a [u8]) -> Result<bool, Broken> {
        let tiles = &self.header.tiles;
        let count = tiles.count();
        let bits = &mut Bits::new(data);
        let (mut first, mut last) = (0, count - 1);
        if count > 1 && bits.bit()? {
            first = bits.number(tiles.bits)? as usize;
            last = bits.number(tiles.bits)? as usize;
        }
        if first != self.tiles.len() || last < first || last >= count {
            return Err(Broken("tiles are out of order"));
        }
        let mut data = bits.rest();
        for _ in first..last {
            let (size, rest) = data.split_at_checked(tiles.size_bytes).ok_or(ENDS)?;
            let size = size
                .iter()
                .rev()
                .fold(0, |sum, byte| sum << 8 | usize::from(*byte));
            let (own, rest) = rest.split_at_checked(size + 1).ok_or(ENDS)?;
            self.tiles.push(own);
            data = rest;
        }
        if data.is_empty() {
            return Err(ENDS);
        }
        self.tiles.push(data);
        Ok(last + 1 == count)
    }
}

/// What a decoder knew before a frame.
struct Before {
    /// The frames others are predicted from.
    slots: Slots,
    /// The sequence.
    sequence: Option<Arc<Sequence>>,
}

/// A frame of a packet.
struct Step {
    /// The frame, if it is a new one.
    stored: Option<Arc<Stored>>,
    /// What was known before it, until it is certain that it is not broken.
    before: Option<Box<Before>>,
    /// The frame as it is shown, if it is.
    shown: Option<Arc<Later<Arc<Frame>>>>,
}

/// A packet whose frames are being decoded.
struct Waiting {
    /// The packet.
    data: Vec<u8>,
    /// When it is shown.
    time: i64,
    /// Its frames.
    steps: Vec<Step>,
    /// What is wrong with it behind these.
    end: Result<(), Broken>,
}

impl Waiting {
    /// Reports whether nobody has to wait for its frames.
    fn is_settled(&self) -> bool {
        self.steps.iter().all(|step| {
            let is_read = |own: &Arc<Stored>| own.read.is_settled();
            step.stored.as_ref().is_none_or(is_read)
                && step.shown.as_ref().is_none_or(|own| own.is_settled())
        })
    }
}

/// How many threads read tiles of frames while others are read.
const READERS: usize = 3;
/// How many frames are painted at once at most.
const PAINTERS: usize = 3;
/// How many frames there may be of which it is not certain that they are not
/// broken.
const MOST_UNSURE: usize = 8;
/// From how many pixels on no other frame is decoded beside one, since that
/// takes too much memory.
const LARGE: u64 = 4096 * 2304;

/// Decodes AV1. Packets are temporal units.
///
/// Frames may be decoded while those before them are not done. All that is
/// needed to read the headers of frames is known at once. When a frame turns
/// out to be broken, the decoder goes back to what it knew before it and decodes
/// the packets behind it again, so that the result is always the same.
pub struct Decoder {
    /// The sequence.
    sequence: Option<Arc<Sequence>>,
    /// The operating point.
    point: usize,
    /// The spatial layer that is shown, or nothing for the highest one.
    layer: Option<u32>,
    /// The frames others are predicted from.
    slots: Slots,
    /// Memory for pictures.
    pictures: Arc<Pictures>,
    /// Room for what is known about frames.
    notes: Arc<Shelf<Notes>>,
    /// How many packets may wait.
    ahead: usize,
    /// The threads that read tiles, and those that paint, if packets may wait.
    crews: Option<[Crew; 2]>,
    /// The packets whose frames were not handed out.
    waiting: VecDeque<Waiting>,
    /// Whether the last frame was so large that nothing may wait.
    is_large: bool,
}

impl Decoder {
    /// Starts with the content of an `av1C` box, which may be empty.
    ///
    /// # Errors
    ///
    /// Fails when the header of the sequence in it is broken.
    pub fn new(setup: &[u8]) -> Result<Decoder, Broken> {
        Decoder::with_layer(setup, 0, None)
    }

    /// Starts like [`Decoder::new`], but decodes some operating point and
    /// shows some spatial layer, or the highest one.
    ///
    /// # Errors
    ///
    /// Fails when the header of the sequence is broken.
    pub fn with_layer(setup: &[u8], point: u8, layer: Option<u8>) -> Result<Decoder, Broken> {
        let mut own = Decoder {
            sequence: None,
            point: point.into(),
            layer: layer.map(u32::from),
            slots: Slots::default(),
            pictures: Arc::new(Shelf::new(4)),
            notes: Arc::new(Shelf::new(READERS)),
            ahead: 0,
            crews: None,
            waiting: VecDeque::new(),
            is_large: false,
        };
        for unit in Units(units_of(setup)) {
            let unit = unit?;
            if unit.kind == SEQUENCE {
                own.sequence = Some(Arc::new(Sequence::read(unit.data)?));
            }
        }
        Ok(own)
    }

    /// Puts a frame into slots, given as bits.
    fn keep(&mut self, stored: &Arc<Stored>, slots: u32) {
        for (at, slot) in self.slots.iter_mut().enumerate() {
            if slots >> at & 1 == 1 {
                *slot = Some(stored.clone());
            }
        }
    }

    /// Returns the frame in a slot that is shown again.
    fn show_again(&mut self, slot: usize) -> Result<Arc<Stored>, Broken> {
        let stored = self.slots[slot].clone();
        let stored = stored.ok_or(Broken("a frame to show is missing"))?;
        if !stored.is_showable {
            return Err(Broken("a frame cannot be shown again"));
        }
        if stored.kind == Kind::Key {
            let mut own = Stored::clone(&stored);
            own.is_showable = false;
            self.keep(&Arc::new(own), 0xff);
        }
        Ok(stored)
    }

    /// Does a job now, or lets a crew do it: 0 for one that reads and 1 for one
    /// that paints.
    fn run(&self, crew: usize, job: impl FnOnce() + Send + 'static) {
        match &self.crews {
            Some(crews) if !self.is_large => crews[crew].add(job),
            _ => job(),
        }
    }

    /// Returns how many threads paint a frame of some size.
    fn threads(&self, size: &Size) -> usize {
        let threads = threads::count(size.full_width as usize * size.height as usize);
        if self.crews.is_some() && !self.is_large {
            threads.min(MOST_THREADS)
        } else {
            threads
        }
    }

    /// Starts to decode a frame.
    fn start(&self, sequence: &Arc<Sequence>, header: Box<Header>, tiles: &[&[u8]]) -> Arc<Stored> {
        let (made, read) = Promise::new();
        let (painted, picture) = Promise::new();
        let stored = Arc::new(Stored {
            size: header.size,
            depth: sequence.depth,
            layout: sequence.layout,
            kind: header.kind,
            is_showable: header.is_showable,
            order: header.order,
            orders: header.orders,
            warps: header.warps,
            filter_deltas: header.loop_filter.deltas,
            features: header.segments.features,
            grain: header.grain,
            read,
            picture,
        });
        let size = &header.size;
        let mut references = [const { None }; 8];
        if !header.is_intra() {
            for (reference, slot) in references[1..].iter_mut().zip(header.slots) {
                *reference = self.slots[slot].as_ref().map(|stored| Reference {
                    stored: stored.clone(),
                    scale: [
                        scale(stored.size.full_width, size.width),
                        scale(stored.size.height, size.height),
                    ],
                });
            }
        }
        let primary = header.primary.map(|at| header.slots[at]);
        let mut end = 0;
        let mut place = |tile: &&[u8]| {
            let start = end;
            end += tile.len();
            start..end
        };
        let task = Arc::new(Task {
            sequence: sequence.clone(),
            data: tiles.concat(),
            tiles: tiles.iter().map(&mut place).collect(),
            references,
            primary: primary.and_then(|slot| self.slots[slot].clone()),
            pictures: self.pictures.clone(),
            notes: self.notes.clone(),
            threads: self.threads(size),
            header,
        });
        let (send, receive) = mpsc::channel();
        let reader = task.clone();
        self.run(0, move || match reader.read() {
            Ok((notes, read)) => {
                made.keep(Ok(read));
                let _ = send.send(notes);
            }
            Err(broken) => made.keep(Err(broken)),
        });
        self.run(1, move || {
            let notes = receive.recv().ok();
            if let Some(picture) = notes.and_then(|notes| task.paint(notes)) {
                painted.keep(picture);
            }
        });
        stored
    }

    /// Makes what is shown of a frame.
    fn show(&self, stored: Arc<Stored>, meaning: Meaning, time: i64) -> Step {
        let (promise, shown) = Promise::new();
        let threads = self.threads(&stored.size);
        self.run(1, move || {
            if let Some(picture) = stored.picture.wait() {
                let frame = grain::shown(&stored, picture, meaning, time, threads);
                promise.keep(Arc::new(frame));
            }
        });
        Step {
            stored: None,
            before: None,
            shown: Some(shown),
        }
    }

    /// Waits until there are at most `most` frames that may be broken. Reports
    /// whether none is.
    fn confirm(&mut self, most: usize) -> bool {
        let steps = self.waiting.iter_mut().flat_map(|own| &mut own.steps);
        let mut unsure: Vec<_> = steps.filter(|step| step.before.is_some()).collect();
        let count = unsure.len().saturating_sub(most);
        unsure.iter_mut().take(count).all(|step| {
            let is_whole = step
                .stored
                .as_ref()
                .is_none_or(|own| own.read().is_ok() && own.picture.wait().is_some());
            if is_whole {
                step.before = None;
            }
            is_whole
        })
    }

    /// Adds something to the last packet.
    fn push(&mut self, step: Step) {
        if let Some(last) = self.waiting.back_mut() {
            last.steps.push(step);
        }
    }

    /// Starts to decode a packet.
    fn submit(&mut self, data: Vec<u8>, time: i64) {
        self.waiting.push_back(Waiting {
            data: Vec::new(),
            time,
            steps: Vec::new(),
            end: Ok(()),
        });
        let end = self.read_units(&data, time);
        if let Some(last) = self.waiting.back_mut() {
            (last.data, last.end) = (data, end);
        }
    }

    /// Waits for the frames of the first packet and hands them out.
    ///
    /// # Errors
    ///
    /// Fails when the packet is broken. Those behind it are decoded again if they
    /// need that.
    fn settle_first(&mut self, out: &mut Vec<Arc<Frame>>) -> Result<(), Broken> {
        let Some(own) = self.waiting.pop_front() else {
            return Ok(());
        };
        for step in own.steps {
            if let Some(Err(broken)) = step.stored.map(|own| own.read().map(drop)) {
                if let Some(before) = step.before {
                    (self.slots, self.sequence) = (before.slots, before.sequence);
                }
                for own in std::mem::take(&mut self.waiting) {
                    self.submit(own.data, own.time);
                }
                return Err(broken);
            }
            out.extend(step.shown.and_then(|own| own.wait().cloned()));
        }
        own.end
    }

    /// Starts to decode the frames of a packet.
    ///
    /// # Errors
    ///
    /// Fails when the headers in it are broken.
    fn read_units(&mut self, data: &[u8], time: i64) -> Result<(), Broken> {
        let mut started: Option<Started> = None;
        let mut highest: Option<(u32, Arc<Stored>)> = None;
        for unit in Units(data) {
            let unit = unit?;
            if unit.kind == SEQUENCE {
                let sequence = Sequence::read(unit.data)?;
                if self.sequence.as_deref() != Some(&sequence) {
                    self.sequence = Some(Arc::new(sequence));
                }
                continue;
            }
            if !matches!(unit.kind, HEADER | TILES | FRAME) {
                continue;
            }
            let sequence = self.sequence.clone();
            let sequence = sequence.ok_or(Broken("the header of the sequence is missing"))?;
            let wanted = sequence.layers(self.point);
            let layers = unit.layers.unwrap_or_default();
            let is_in = wanted >> layers[0] & wanted >> (layers[1] + 8) & 1 == 1;
            if wanted != 0 && unit.layers.is_some() && !is_in {
                continue;
            }
            let mut tiles = unit.data;
            let mut shown = None;
            if unit.kind != TILES {
                if started.is_some() {
                    continue;
                }
                let mut bits = Bits::new(unit.data);
                match Header::read(&mut bits, &sequence, &self.slots, layers)? {
                    Said::Show(slot) => shown = Some(self.show_again(slot)?),
                    Said::New(header) => {
                        started = Some(Started {
                            header,
                            tiles: Vec::new(),
                        });
                    }
                }
                tiles = bits.rest();
            }
            if unit.kind != HEADER && shown.is_none() {
                let own = started.as_mut();
                let own = own.ok_or(Broken("the header of a frame is missing"))?;
                if own.add(tiles)?
                    && let Some(own) = started.take()
                {
                    let (is_shown, refresh) = (own.header.is_shown, own.header.refresh);
                    let size = &own.header.size;
                    let pixels = u64::from(size.full_width) * u64::from(size.height);
                    if pixels > MOST_PIXELS {
                        return Err(Broken("a frame is too large"));
                    }
                    self.is_large = pixels > LARGE;
                    if self.is_large && !self.confirm(0) {
                        return Ok(());
                    }
                    let stored = self.start(&sequence, own.header, &own.tiles);
                    self.push(Step {
                        stored: Some(stored.clone()),
                        before: Some(Box::new(Before {
                            slots: self.slots.clone(),
                            sequence: self.sequence.clone(),
                        })),
                        shown: None,
                    });
                    self.keep(&stored, refresh);
                    let has_crew = self.crews.is_some() && !self.is_large;
                    if !self.confirm(if has_crew { MOST_UNSURE } else { 0 }) {
                        return Ok(());
                    }
                    if is_shown {
                        shown = Some(stored);
                    }
                }
            }
            let Some(shown) = shown else {
                continue;
            };
            if self.layer.is_some_and(|layer| layer != layers[1]) {
                continue;
            }
            if wanted >> 9 == 0 {
                let step = self.show(shown, sequence.meaning, time);
                self.push(step);
            } else if highest.as_ref().is_none_or(|own| own.0 <= layers[1]) {
                highest = Some((layers[1], shown));
            }
        }
        if let (Some((_, shown)), Some(sequence)) = (highest, &self.sequence) {
            let step = self.show(shown, sequence.meaning, time);
            self.push(step);
        }
        if started.is_some() {
            return Err(ENDS);
        }
        Ok(())
    }
}

/// Returns how much larger a length of a reference is, in 16384ths.
fn scale(from: u32, to: u32) -> i64 {
    ((i64::from(from) << 14) + i64::from(to / 2)) / i64::from(to)
}

impl Decode for Decoder {
    fn decode(&mut self, data: &[u8], time: i64, out: &mut Vec<Arc<Frame>>) -> Result<(), Broken> {
        self.submit(data.to_vec(), time);
        let most = if self.is_large { 0 } else { self.ahead };
        while let Some(first) = self.waiting.front() {
            if self.waiting.len() <= most && !first.is_settled() {
                break;
            }
            self.settle(out)?;
        }
        Ok(())
    }

    fn work_ahead(&mut self, packets: usize) {
        self.ahead = packets;
        if packets == 0 {
            self.crews = None;
        } else if self.crews.is_none() {
            self.crews = Some([READERS, PAINTERS].map(Crew::new));
        }
    }

    fn settle(&mut self, out: &mut Vec<Arc<Frame>>) -> Result<(), Broken> {
        self.settle_first(out)
    }

    fn behind(&self) -> usize {
        self.waiting.len()
    }

    fn flush(&mut self, out: &mut Vec<Arc<Frame>>) {
        while !self.waiting.is_empty() {
            let _ = self.settle(out);
        }
    }

    fn reset(&mut self) {
        self.slots = Slots::default();
        self.waiting.clear();
        for crew in self.crews.iter().flatten() {
            crew.clear();
        }
    }
}
