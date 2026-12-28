//! What `MediaSource` keeps for an element: the packets programs appended, in
//! the tracks of source buffers, as the algorithms of Media Source Extensions
//! put them there.

use super::spans::{Spans, micros, seconds};
use media::{Broken, Codec, Content, Event, Kind, Packet, Parser, Track};
use std::collections::VecDeque;
use std::sync::Arc;
use video::Meaning;

/// How many bytes of sound a source buffer keeps.
const MOST_SOUND: usize = 12 << 20;
/// How many bytes of pictures it keeps.
const MOST_PICTURES: usize = 150 << 20;
/// How much later than asked for playback may start, in microseconds.
const FIRST_GAP: i64 = 1_000_000;
/// How far apart packets of playlists may be and still follow each other, in
/// microseconds. Where variants change sound and pictures do not end together.
const PLAYLIST_GAP: i64 = 250_000;

/// Returns what samples mean whose colours, light and matrix have one number.
pub const fn same_colors(number: u8) -> Meaning {
    Meaning {
        primaries: number,
        transfer: number,
        matrix: number,
        is_full: false,
    }
}

/// What a track holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// Pictures.
    Pictures,
    /// Sound.
    Sound,
}

impl Side {
    /// Tells what a track holds.
    pub fn of(track: &Track) -> Side {
        match track.content {
            Content::Video { .. } => Side::Pictures,
            Content::Audio { .. } => Side::Sound,
        }
    }
}

/// How far a source is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum State {
    /// No element plays it.
    #[default]
    Closed,
    /// More can be appended.
    Open,
    /// All was appended.
    Ended,
}

/// Why a source ended early.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// The program could not load more.
    Network,
    /// What was appended cannot be played.
    Decode,
}

/// A packet in a track.
struct Held {
    /// The packet, at the time at which it is played.
    packet: Packet,
    /// When the key frame it depends on is shown.
    group: i64,
    /// What its decoder has to know.
    track: Arc<Track>,
    /// How large its picture is, if that starts here.
    size: Option<(u32, u32)>,
    /// How much of its start is left out, in microseconds, after which its time
    /// is.
    early: i64,
    /// When the packets begin that were appended together with it, if it is the
    /// first of its track among them.
    from: Option<i64>,
}

impl Held {
    /// Returns when it ends.
    fn end(&self) -> i64 {
        self.packet.time + self.packet.duration
    }

    /// Returns its place in the order of decoding.
    fn place(&self) -> (i64, i64) {
        (self.group, self.packet.order)
    }
}

/// A track of a source buffer.
struct Lane {
    /// What it holds.
    side: Side,
    /// Its number in what is appended.
    id: u32,
    /// What the decoder of new packets has to know.
    track: Arc<Track>,
    /// When the last packet had to be decoded, and how long it lasts.
    last: Option<(i64, i64)>,
    /// When the packets that were appended together end.
    high: Option<i64>,
    /// Whether packets that depend on others are left out until a key frame.
    needs_key: bool,
    /// The key frame the next packet depends on.
    group: i64,
    /// The longest packet.
    longest: i64,
    /// How far apart packets may be at least and still follow each other.
    least_gap: i64,
    /// The packets by their place.
    held: Vec<Held>,
    /// How many bytes they have.
    bytes: usize,
}

impl Lane {
    /// Starts one without packets.
    fn new(track: Track, least_gap: i64) -> Lane {
        Lane {
            side: Side::of(&track),
            id: track.id,
            track: Arc::new(track),
            last: None,
            high: None,
            needs_key: true,
            group: 0,
            longest: 0,
            least_gap,
            held: Vec::new(),
            bytes: 0,
        }
    }

    /// Forgets where the last packet was, as the next one belongs elsewhere.
    fn part(&mut self) {
        (self.last, self.high, self.needs_key) = (None, None, true);
    }

    /// Returns how far apart packets may be and still follow each other.
    fn gap(&self) -> i64 {
        self.least_gap.max(2 * self.longest)
    }

    /// Returns the groups of packets: which ones they are, when the first is
    /// shown and when the last ends.
    fn groups(&self) -> impl Iterator<Item = (std::ops::Range<usize>, i64, i64)> {
        let mut at = 0;
        std::iter::from_fn(move || {
            let first = self.held.get(at)?;
            let rest = &self.held[at..];
            let count = rest.partition_point(|own| own.group == first.group);
            let from = at;
            at += count;
            let own = &self.held[from..at];
            let begun = own.iter().filter_map(|own| own.from);
            let start = own.iter().map(|own| own.packet.time).chain(begun).min()?;
            let end = own.iter().map(Held::end).max()?;
            Some((from..at, start, end))
        })
    }

    /// Returns the times for which there are packets.
    fn buffered(&self) -> Spans {
        let mut made = Spans::default();
        for (_, start, end) in self.groups() {
            match made.0.last_mut() {
                Some(last) if start <= last.1 + self.gap() => last.1 = last.1.max(end),
                _ => made.0.push((start, end)),
            }
        }
        made
    }

    /// Forgets the packets that are shown from one time to before another, and
    /// all that depend on them. Returns whether there were any.
    fn cut(&mut self, from: i64, until: i64) -> bool {
        let is_behind = self.held.last().is_none_or(|last| last.group < from)
            && self.held.iter().rev().take(64).all(|own| own.end() <= from)
            && self.held.len() > 64;
        if is_behind || self.held.is_empty() {
            return false;
        }
        let near = self.held.partition_point(|own| own.group <= from);
        let step = |at: usize| match at.checked_sub(1) {
            Some(last) => {
                let group = self.held[last].group;
                self.held.partition_point(|own| own.group < group)
            }
            None => 0,
        };
        let mut at = step(step(near));
        let mut has_cut = false;
        while let Some(group) = self.held.get(at).map(|own| own.group) {
            let end = self.held.partition_point(|own| own.group <= group);
            let mut own = self.held[at..end].iter();
            let first = own.position(|own| (from..until).contains(&own.packet.time));
            if let Some(first) = first {
                let gone = self.held.drain(at + first..end);
                self.bytes -= gone.map(|own| own.packet.bytes().len()).sum::<usize>();
                has_cut = true;
                at += first;
            } else {
                at = end;
            }
            if group >= until {
                break;
            }
        }
        has_cut
    }

    /// Puts a packet at its place, of whose start a time was left out. `from` is when
    /// those begin that were appended together, if it is the first.
    fn put(&mut self, packet: Packet, early: i64, from: Option<i64>) {
        if packet.is_key {
            self.group = packet.time;
        }
        let own = Held {
            size: packet.picture_size(&self.track),
            group: self.group,
            track: Arc::clone(&self.track),
            packet,
            early,
            from,
        };
        self.bytes += own.packet.bytes().len();
        let place = own.place();
        let is_last = self.held.last().is_none_or(|last| last.place() <= place);
        let at = match is_last {
            true => self.held.len(),
            false => self.held.partition_point(|own| own.place() <= place),
        };
        self.held.insert(at, own);
    }

    /// Forgets groups from the front that end before a time, or groups from the
    /// back that start after one, until some bytes are free. Returns how many
    /// are.
    fn evict(&mut self, before: i64, after: i64, wanted: usize) -> usize {
        let mut free = 0;
        let mut count = 0;
        for (own, _, end) in self.groups() {
            if free >= wanted || end > before {
                break;
            }
            let own = &self.held[own.clone()];
            count += own.len();
            free += own
                .iter()
                .map(|own| own.packet.bytes().len())
                .sum::<usize>();
        }
        self.held.drain(..count);
        while free < wanted
            && let Some(last) = self.held.last().map(|own| own.group)
            && last > after
        {
            let from = self.held.partition_point(|own| own.group < last);
            let gone = self.held.drain(from..);
            free += gone.map(|own| own.packet.bytes().len()).sum::<usize>();
        }
        self.bytes -= free;
        free
    }
}

/// A place in a track from which packets are read.
#[derive(Clone, Copy, Debug)]
pub struct Spot {
    /// The number of the source buffer.
    part: u32,
    /// The place of the packet before, or before the first one.
    last: (i64, i64),
    /// When what was read ends.
    until: i64,
}

/// The width and height of pictures now and at the start of their track, if they
/// are known, and that track.
pub type Sizes = (Option<(u32, u32)>, Option<(u32, u32)>, Arc<Track>);

/// What comes next in a track.
pub enum Step {
    /// A packet and what its decoder has to know.
    Packet(Packet, Arc<Track>),
    /// It is not there yet.
    Missing,
    /// Nothing.
    End,
}

/// What a source buffer keeps.
pub struct Part {
    /// Its number.
    pub id: u32,
    /// The type of what is appended.
    kind: Kind,
    /// Reads what is appended.
    parser: Parser,
    /// Its tracks. None before the first initialization segment.
    lanes: Vec<Lane>,
    /// Whether an element uses it.
    pub is_active: bool,
    /// Whether packets follow each other in the order they are appended in,
    /// whatever their times say.
    pub is_sequence: bool,
    /// Whether the times of packets are made up.
    pub is_timeless: bool,
    /// What is added to the times of packets, in seconds.
    pub offset: f64,
    /// The times of packets that are kept, in seconds.
    pub window: (f64, f64),
    /// When the next packet is played in a sequence, if that is set.
    pub group_start: Option<i64>,
    /// When the packets appended last end.
    group_end: i64,
    /// When the first packet is played of those that follow each other now.
    begun: Option<i64>,
}

impl Part {
    /// Reads a type. Returns nothing if it cannot be played.
    pub fn new(id: u32, kind: Kind) -> Option<Part> {
        let parser = Parser::new(&kind)?;
        let is_timeless = kind.is_timeless();
        Some(Part {
            id,
            kind,
            parser,
            lanes: Vec::new(),
            is_active: false,
            is_sequence: is_timeless,
            is_timeless,
            offset: 0.0,
            window: (0.0, f64::INFINITY),
            group_start: None,
            group_end: 0,
            begun: None,
        })
    }

    /// Lets something of another type be appended. Returns whether that can be
    /// played.
    pub fn change(&mut self, kind: Kind) -> bool {
        let Some(parser) = Parser::new(&kind) else {
            return false;
        };
        self.is_timeless = kind.is_timeless();
        if self.is_timeless {
            self.set_sequence(true);
        }
        (self.parser, self.kind) = (parser, kind);
        true
    }

    /// Sets whether packets follow each other in the order they are appended
    /// in.
    pub fn set_sequence(&mut self, is_sequence: bool) {
        self.is_sequence = is_sequence;
        if is_sequence {
            self.group_start = Some(self.group_end);
        }
    }

    /// Reports whether a segment was begun and not ended, which keeps some
    /// attributes from being changed.
    pub fn is_inside(&self) -> bool {
        self.parser.is_inside()
    }

    /// Reports whether its tracks are known.
    fn is_ready(&self) -> bool {
        !self.lanes.is_empty()
    }

    /// Forgets where the last packets were, as the next ones belong elsewhere.
    fn part(&mut self) {
        self.lanes.iter_mut().for_each(Lane::part);
        self.begun = None;
    }

    /// Forgets what was appended in part.
    pub fn reset(&mut self) {
        self.parser.reset();
        self.part();
        if self.is_sequence {
            self.group_start = Some(self.group_end);
        }
    }

    /// Reports whether something of a type can be appended without a change.
    pub fn is_of(&self, kind: &Kind) -> bool {
        self.kind == *kind
    }

    /// Reports whether transport streams are appended.
    pub fn is_transport(&self) -> bool {
        self.kind.is_transport()
    }

    /// Forgets all packets, and what was appended in part.
    pub fn clear(&mut self) {
        self.reset();
        for lane in &mut self.lanes {
            lane.held.clear();
            lane.bytes = 0;
        }
    }

    /// Lets the next packet be played at a time.
    pub fn go_on_at(&mut self, time: i64) {
        self.part();
        (self.group_start, self.group_end) = (Some(time), time);
    }

    /// Forgets the packets that were played before a time.
    pub fn forget_before(&mut self, time: i64) {
        for lane in &mut self.lanes {
            if lane.held.first().is_some_and(|first| first.end() < time) {
                lane.evict(time, i64::MAX, usize::MAX);
            }
        }
    }

    /// Returns the times for which all tracks have packets.
    pub fn buffered(&self, is_ended: bool) -> Spans {
        let lanes = self.lanes.iter().map(Lane::buffered).collect();
        meet(lanes, is_ended)
    }

    /// Notes what Chrome takes the colours of a track for if its segment does not
    /// say all about them, whatever the size of its pictures.
    fn assume_colors(&self, track: &mut Track) {
        let is_mp4 = self.kind.is_mp4();
        let is_usual = is_mp4 || track.codec == Codec::H264;
        let is_guessed = is_usual || track.codec == Codec::Vp8;
        if let Content::Video { meaning, .. } = &mut track.content
            && [meaning.primaries, meaning.transfer, meaning.matrix].contains(&2)
            && is_guessed
        {
            *meaning = same_colors(if is_usual { 1 } else { 6 });
        }
    }

    /// Follows an initialization segment. Returns whether it is the first.
    ///
    /// # Errors
    ///
    /// Fails when its tracks are not those that were announced.
    fn start(&mut self, mut tracks: Vec<Track>) -> Result<bool, Broken> {
        if tracks.is_empty() {
            return Err(Broken("The initialization segment has no tracks"));
        }
        let mut wanted = self.kind.codecs().peekable();
        if wanted.peek().is_some() {
            let known: Vec<media::Codec> = wanted.collect();
            let is_known = tracks.iter().all(|own| known.contains(&own.codec));
            let is_whole = known
                .iter()
                .all(|codec| tracks.iter().any(|own| own.codec == *codec));
            if !is_known || !is_whole {
                return Err(Broken("The tracks are not those of the type"));
            }
        }
        tracks.iter_mut().for_each(|own| self.assume_colors(own));
        if self.lanes.is_empty() {
            let gap = if self.kind.is_part() { PLAYLIST_GAP } else { 0 };
            let lanes = tracks.into_iter().map(|own| Lane::new(own, gap));
            self.lanes = lanes.collect();
            return Ok(true);
        }
        let count = |side: Side| tracks.iter().filter(|own| Side::of(own) == side).count();
        for side in [Side::Pictures, Side::Sound] {
            let own = self.lanes.iter().filter(|lane| lane.side == side);
            if own.count() != count(side) {
                return Err(Broken("The number of tracks changed"));
            }
        }
        for track in tracks {
            let side = Side::of(&track);
            let is_alone = self.lanes.iter().filter(|own| own.side == side).count() == 1;
            let mut lanes = self.lanes.iter_mut();
            let lane = lanes.find(|own| own.side == side && (is_alone || own.id == track.id));
            let lane = lane.ok_or(Broken("The numbers of the tracks changed"))?;
            lane.id = track.id;
            lane.needs_key = true;
            if *lane.track != track {
                lane.track = Arc::new(track);
            }
        }
        Ok(false)
    }

    /// Follows a packet. Returns whether packets that were there are gone.
    fn add(&mut self, mut packet: Packet) -> bool {
        let Some(at) = self.lanes.iter().position(|own| own.id == packet.track) else {
            return false;
        };
        let (own_time, own_order) = match self.is_timeless {
            true => (0, 0),
            false => (packet.time, packet.order),
        };
        loop {
            if self.is_sequence
                && let Some(start) = self.group_start.take()
            {
                self.offset = seconds(start - own_time);
                self.group_end = start;
                self.lanes.iter_mut().for_each(|own| own.needs_key = true);
            }
            let offset = micros(self.offset);
            (packet.time, packet.order) = (own_time + offset, own_order + offset);
            let has_jumped = self.lanes[at].last.is_some_and(|(order, duration)| {
                packet.order < order || packet.order - order > 2 * duration.max(1)
            });
            if !has_jumped {
                break;
            }
            match self.is_sequence {
                true => self.group_start = Some(self.group_end),
                false => self.group_end = packet.time,
            }
            self.part();
        }
        let lane = &mut self.lanes[at];
        let window = (micros(self.window.0), micros(self.window.1));
        let early = match lane.side {
            Side::Sound => trim(&mut packet, &lane.track, window),
            Side::Pictures => 0,
        };
        let end = packet.time + packet.duration;
        if packet.time < window.0 || end > window.1 || (lane.needs_key && !packet.is_key) {
            lane.needs_key = true;
            return false;
        }
        lane.needs_key = false;
        let begun = *self.begun.get_or_insert(packet.time);
        let is_near = (0..FIRST_GAP).contains(&(packet.time - begun));
        let is_first = lane.high.is_none() && self.kind.is_part();
        let begun = (is_first && is_near).then_some(begun);
        lane.longest = lane.longest.max(packet.duration.min(1_000_000));
        let from = match lane.high {
            Some(high) if high <= packet.time => high,
            Some(_) if !packet.is_key => i64::MAX,
            _ => packet.time,
        };
        let has_cut = from < i64::MAX && lane.cut(from, end.max(from + 1));
        lane.last = Some((packet.order, packet.duration));
        lane.high = Some(lane.high.map_or(end, |high| high.max(end)));
        lane.put(packet, early, begun);
        self.group_end = self.group_end.max(end);
        if self.is_timeless {
            self.offset = seconds(end);
        }
        has_cut
    }
}

/// Leaves out what lies outside of a window of a packet of sound that lies in it
/// in part. Returns how much of its start that is.
fn trim(packet: &mut Packet, track: &Track, window: (i64, i64)) -> i64 {
    let Content::Audio { rate, .. } = track.content else {
        return 0;
    };
    let before = packet.time;
    let samples = |time: i64| (time * i64::from(rate) / 1_000_000) as u32;
    let end = packet.time + packet.duration;
    if packet.time < window.0 && window.0 < end {
        let less = window.0 - packet.time;
        packet.cut.0 = packet.cut.0.saturating_add(samples(less));
        packet.time += less;
        packet.order += less;
        packet.duration -= less;
    }
    if packet.time < window.1 && window.1 < end {
        let less = end - window.1;
        packet.cut.1 = packet.cut.1.saturating_add(samples(less));
        packet.duration -= less;
    }
    packet.time - before
}

/// Returns the times all have something for. After the end the ends of the
/// others count as long as the longest.
fn meet(mut all: Vec<Spans>, is_ended: bool) -> Spans {
    if is_ended {
        let end = all.iter().filter_map(Spans::end).max().unwrap_or(0);
        all.iter_mut().for_each(|own| own.stretch(end));
    }
    let mut all = all.into_iter();
    let first = all.next().unwrap_or_default();
    all.fold(first, |shared, own| shared.shared(&own))
}

/// The packets of a track that wait, each with how many came before it.
type Waiting = (u32, VecDeque<(usize, Packet)>);

/// Puts the packets between initialization segments in the order in which they are
/// decoded, those of each track as they came.
fn in_order(events: Vec<Event>) -> Vec<Event> {
    let mut made = Vec::with_capacity(events.len());
    let mut lanes: Vec<Waiting> = Vec::new();
    for (at, event) in events.into_iter().enumerate() {
        match event {
            Event::Packet(packet) => {
                let id = packet.track;
                match lanes.iter_mut().find(|own| own.0 == id) {
                    Some(lane) => lane.1.push_back((at, packet)),
                    None => lanes.push((id, VecDeque::from([(at, packet)]))),
                }
            }
            start => {
                merge(&mut lanes, &mut made);
                made.push(start);
            }
        }
    }
    merge(&mut lanes, &mut made);
    made
}

/// Takes the packets of tracks, always the one that is decoded first. Of two that
/// are decoded together Chrome takes that of the later track. Where times jump,
/// what came first goes first.
fn merge(lanes: &mut Vec<Waiting>, made: &mut Vec<Event>) {
    let order = |own: &Waiting| own.1.front().map_or(i64::MAX, |own| own.1.order);
    let came = |own: &Waiting| own.1.front().map_or(usize::MAX, |own| own.0);
    loop {
        lanes.retain(|own| !own.1.is_empty());
        let first = lanes.iter().map(|own| (came(own), order(own))).min();
        let next = lanes.iter().map(order).min();
        let Some((first, next)) = first.zip(next) else {
            return;
        };
        let has_jump = first.1.saturating_sub(next) > FIRST_GAP;
        let is_next = |own: &&mut Waiting| match has_jump {
            true => came(own) == first.0,
            false => order(own) == next,
        };
        let lane = lanes.iter_mut().filter(is_next).max_by_key(|own| own.0);
        let packet = lane.and_then(|own| own.1.pop_front());
        made.extend(packet.map(|own| Event::Packet(own.1)));
    }
}

/// What appending led to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// Whether the tracks of the source buffer are known only now.
    pub is_first: bool,
}

/// All that a source keeps.
#[derive(Default)]
pub struct Stock {
    /// How far it is.
    pub state: State,
    /// How long it is, in seconds.
    pub duration: f64,
    /// The live part programs named.
    pub live: Option<(f64, f64)>,
    /// The source buffers.
    pub parts: Vec<Part>,
    /// Why it ended, if that was too early.
    pub fault: Option<Fault>,
    /// Changes when packets that were there are gone.
    pub edition: u64,
    /// Where the element plays, in microseconds.
    pub playhead: i64,
    /// How many source buffers there have to be before anything is played.
    pub least: usize,
}

impl Stock {
    /// Makes one that nobody plays.
    pub fn new() -> Stock {
        Stock {
            duration: f64::NAN,
            ..Stock::default()
        }
    }

    /// Returns a source buffer.
    pub fn part(&mut self, id: u32) -> Option<&mut Part> {
        self.parts.iter_mut().find(|part| part.id == id)
    }

    /// Reads what was appended to a source buffer.
    ///
    /// # Errors
    ///
    /// Fails when it is broken.
    pub fn append(&mut self, id: u32, bytes: &[u8]) -> Result<Outcome, Broken> {
        self.read(id, |parser, events| parser.append(bytes, events))
    }

    /// Takes what a source buffer held back, as nothing more comes that belongs to
    /// what was appended.
    ///
    /// # Errors
    ///
    /// Fails when that is broken.
    pub fn flush(&mut self, id: u32) -> Result<Outcome, Broken> {
        self.read(id, |parser, events| {
            parser.flush(events);
            Ok(())
        })
    }

    /// Follows what the parser of a source buffer finds.
    ///
    /// # Errors
    ///
    /// Fails when `work` does or tracks are not as they should be.
    fn read(
        &mut self,
        id: u32,
        work: impl FnOnce(&mut Parser, &mut Vec<Event>) -> Result<(), Broken>,
    ) -> Result<Outcome, Broken> {
        let mut outcome = Outcome::default();
        let Some(at) = self.parts.iter().position(|part| part.id == id) else {
            return Ok(outcome);
        };
        let mut events = Vec::new();
        let part = &mut self.parts[at];
        let mut result = work(&mut part.parser, &mut events);
        let events = in_order(events);
        let has_news = !events.is_empty();
        for event in events {
            let part = &mut self.parts[at];
            match event {
                Event::Start { tracks, duration } => {
                    if self.duration.is_nan() {
                        self.duration = duration.map_or(f64::INFINITY, seconds);
                    }
                    match part.start(tracks) {
                        Ok(is_first) => outcome.is_first |= is_first,
                        Err(broken) => {
                            result = Err(broken);
                            break;
                        }
                    }
                }
                Event::Packet(packet) => {
                    self.edition += u64::from(part.add(packet));
                }
            }
        }
        let part = &mut self.parts[at];
        part.is_active |= outcome.is_first;
        let end = seconds(part.group_end);
        if has_news && result.is_ok() && end > self.duration {
            self.duration = end;
        }
        result.map(|()| outcome)
    }

    /// Makes room for bytes in a source buffer. Returns whether there is enough.
    pub fn make_room(&mut self, id: u32, size: usize) -> bool {
        let playhead = self.playhead;
        let Some(part) = self.part(id) else {
            return true;
        };
        let limit: usize = match part.lanes.is_empty() {
            true => MOST_PICTURES,
            false => part
                .lanes
                .iter()
                .map(|lane| match lane.side {
                    Side::Pictures => MOST_PICTURES,
                    Side::Sound => MOST_SOUND,
                })
                .sum(),
        };
        let held: usize = part.lanes.iter().map(|lane| lane.bytes).sum();
        let mut wanted = (held + size).saturating_sub(limit);
        if wanted == 0 {
            return true;
        }
        for lane in &mut part.lanes {
            let after = playhead.max(lane.high.unwrap_or(i64::MAX));
            wanted = wanted.saturating_sub(lane.evict(playhead, after, wanted));
        }
        self.edition += 1;
        wanted == 0
    }

    /// Forgets the packets of a source buffer from one time to another, in
    /// seconds.
    pub fn remove(&mut self, id: u32, start: f64, end: f64) {
        let (start, end) = (micros(start), micros(end));
        let Some(part) = self.part(id) else { return };
        let mut has_cut = false;
        for lane in &mut part.lanes {
            let next = lane.held.partition_point(|own| own.group < end);
            let end = lane.held.get(next).map_or(i64::MAX, |own| own.group);
            has_cut |= lane.cut(start, end);
        }
        self.edition += u64::from(has_cut);
    }

    /// Returns when the last packet of any track is shown, and when the last one
    /// ends, in seconds.
    pub fn last(&self) -> (f64, f64) {
        let lanes = self.parts.iter().flat_map(|part| &part.lanes);
        let (mut shown, mut end) = (0, 0);
        for lane in lanes {
            for own in lane.held.iter().rev().take(64) {
                shown = shown.max(own.packet.time);
                end = end.max(own.end());
            }
        }
        (seconds(shown), seconds(end))
    }

    /// Reports whether the tracks of all source buffers are known.
    pub fn is_ready(&self) -> bool {
        let is_whole = !self.parts.is_empty() && self.parts.len() >= self.least;
        is_whole && self.parts.iter().all(Part::is_ready)
    }

    /// Reports whether all was appended.
    pub fn is_ended(&self) -> bool {
        self.state == State::Ended
    }

    /// Returns the times that can be played.
    pub fn buffered(&self) -> Spans {
        let active = self.parts.iter().filter(|part| part.is_active);
        let all = active.map(|part| part.buffered(self.is_ended())).collect();
        meet(all, self.is_ended())
    }

    /// Returns the times playback can jump to, in seconds.
    pub fn seekable(&self) -> Vec<(f64, f64)> {
        if self.duration.is_nan() {
            return Vec::new();
        }
        if self.duration.is_finite() {
            return match self.duration > 0.0 {
                true => vec![(0.0, self.duration)],
                false => Vec::new(),
            };
        }
        let buffered = self.buffered().seconds();
        let (first, last) = (buffered.first(), buffered.last());
        match (self.live, first.zip(last)) {
            (Some(live), Some((first, last))) => {
                vec![(live.0.min(first.0), live.1.max(last.1))]
            }
            (Some(live), None) => vec![live],
            (None, Some((_, last))) if last.1 > 0.0 => vec![(0.0, last.1)],
            (None, _) => Vec::new(),
        }
    }

    /// Returns the track that is played on a side, with the number of its source
    /// buffer.
    fn lane(&self, side: Side) -> Option<(u32, &Lane)> {
        let active = self.parts.iter().filter(|part| part.is_active);
        let mut lanes = active.flat_map(|part| part.lanes.iter().map(|own| (part.id, own)));
        lanes.find(|(_, lane)| lane.side == side)
    }

    /// Returns what the first decoder of a side has to know.
    pub fn track(&self, side: Side) -> Option<Arc<Track>> {
        let (_, lane) = self.lane(side)?;
        let first = lane.held.first().map(|own| &own.track);
        Some(Arc::clone(first.unwrap_or(&lane.track)))
    }

    /// Returns when the packets end that follow each other from a time on, if
    /// there are any for the time. After the end the last ones count.
    pub fn reach(&self, side: Side, time: i64) -> Option<i64> {
        let (_, lane) = self.lane(side)?;
        let mut spans = lane.buffered();
        if self.is_ended() {
            let end = micros(self.last().1);
            if time >= end {
                return Some(time);
            }
            spans.stretch(end);
        }
        let first = spans.0.first().copied();
        let early = first.filter(|own| time < own.0 && time == 0 && own.0 < FIRST_GAP);
        let near = spans.0.iter().find(|own| time < own.0);
        let near = near.filter(|own| own.0 - time <= lane.gap());
        spans.at(time).or(early).or(near.copied()).map(|own| own.1)
    }

    /// Returns the place of the packet from which on a time can be decoded, if
    /// it is there.
    pub fn seek(&self, side: Side, time: i64) -> Option<Spot> {
        let (part, lane) = self.lane(side)?;
        self.reach(side, time)?;
        let near = lane.held.partition_point(|own| own.group <= time);
        let own = lane.held.get(near.saturating_sub(1))?;
        Some(Spot {
            part,
            last: (own.group, i64::MIN),
            until: own.packet.time,
        })
    }

    /// Returns the packet after a place and moves the place there.
    pub fn next(&self, side: Side, spot: &mut Spot) -> Step {
        let Some((part, lane)) = self.lane(side) else {
            return Step::End;
        };
        if part != spot.part {
            return Step::Missing;
        }
        let next = lane.held.partition_point(|own| own.place() <= spot.last);
        let Some(own) = lane.held.get(next) else {
            return match self.is_ended() {
                true => Step::End,
                false => Step::Missing,
            };
        };
        let begins = own.from.unwrap_or(own.packet.time);
        let is_near = begins <= spot.until + lane.gap();
        if own.group != spot.last.0 && !is_near {
            return Step::Missing;
        }
        spot.last = own.place();
        spot.until = spot.until.max(own.end());
        let mut packet = own.packet.clone();
        packet.time -= own.early;
        Step::Packet(packet, Arc::clone(&own.track))
    }

    /// Returns how large the pictures are at a time, as they are compressed, and
    /// how large the first ones of their track are.
    pub fn size(&self, time: i64) -> Option<Sizes> {
        let (_, lane) = self.lane(Side::Pictures)?;
        let near = lane.held.partition_point(|own| own.group <= time);
        let Some(own) = lane.held[..near].last().or(lane.held.first()) else {
            return Some((None, None, Arc::clone(&lane.track)));
        };
        let group = lane.held.partition_point(|other| other.group < own.group);
        let now = lane.held[group].size.or_else(|| own.track.coded_size());
        let mut same = lane
            .held
            .iter()
            .filter(|other| Arc::ptr_eq(&other.track, &own.track));
        Some((
            now,
            same.find_map(|other| other.size),
            Arc::clone(&own.track),
        ))
    }

    /// Counts the pictures that are shown from one time to before another.
    pub fn count(&self, times: std::ops::Range<i64>) -> usize {
        let Some((_, lane)) = self.lane(Side::Pictures) else {
            return 0;
        };
        let shown = lane.held.iter().filter(|own| !own.packet.is_hidden);
        shown.filter(|own| times.contains(&own.packet.time)).count()
    }
}
