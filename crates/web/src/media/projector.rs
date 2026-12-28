//! Decodes pictures beside the page, a few ahead of what is shown, while
//! something looks at them. Without that no picture is decoded at all.

use super::reel::{Reel, Spot};
use super::stock::{Side, Step};
use crate::shared::lock;
use media::{Codec, Content, Packet, Track};
use paint::Surface;
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};
use video::{Decode, Frame, Meaning, Samples};

/// How long pictures are decoded after somebody looked.
const INTEREST: Duration = Duration::from_millis(1500);
/// How far behind decoding may be before it jumps to a key frame.
const MOST_BEHIND: i64 = 500_000;
/// How many packets may fail one after the other before playback does.
const MOST_BROKEN: u32 = 8;
/// How many packets are given to a decoder before the first of them is done.
const AHEAD: usize = 5;
/// How many times of pictures that must not be shown are remembered.
const MOST_HIDDEN: usize = 64;
/// By how many microseconds a position may differ from where playing leads to.
const MOST_DRIFT: i64 = 200_000;

/// The time as something that plays has it.
#[derive(Clone, Copy, Debug)]
pub struct Pace {
    /// The position in microseconds.
    pub time: i64,
    /// When that was, if it goes on from there.
    pub since: Option<Instant>,
    /// How fast it goes on.
    pub rate: f64,
}

impl Pace {
    /// Returns the position now.
    fn now(&self) -> i64 {
        let passed = self
            .since
            .map_or(0.0, |since| since.elapsed().as_secs_f64());
        self.time + (passed * self.rate * 1e6) as i64
    }

    /// Returns how long it takes until a position comes.
    fn until(&self, time: i64) -> Duration {
        let left = (time - self.now()).max(0) as f64 / 1e6;
        match self.since.is_some() && self.rate > 0.0 {
            true => Duration::from_secs_f64((left / self.rate).min(60.0)),
            false => Duration::from_secs(60),
        }
    }
}

/// The rows from which on pictures count as high definition.
const HIGH: u32 = 720;

/// Returns what the samples of a picture mean as Chrome has it, if that is not
/// what its decoder says. What the file says comes first for some codecs, and
/// the size counts for some when nothing says all about the colours.
fn corrected(frame: &Frame, track: &Track) -> Option<Meaning> {
    let Content::Video { meaning, .. } = track.content else {
        return None;
    };
    let is_whole = |own: &Meaning| own.primaries != 2 && own.transfer != 2 && own.matrix != 2;
    let own = frame.meaning;
    let first = match track.codec {
        Codec::H264 | Codec::Av1 => own,
        _ => meaning,
    };
    let is_high = frame.height >= HIGH && !own.is_full;
    let right = match [first, meaning].into_iter().find(is_whole) {
        Some(told) if is_whole(&own) || !own.is_full => told,
        _ if matches!(track.codec, Codec::H264 | Codec::Vp8) => Meaning {
            is_full: own.is_full,
            ..super::stock::same_colors(if is_high { 1 } else { 6 })
        },
        _ => return None,
    };
    (right != own).then_some(right)
}

/// A decoded picture.
pub struct Picture {
    /// Its samples.
    frame: Arc<Frame>,
    /// How opaque it is, as the brightness of another picture.
    alpha: Option<Arc<Frame>>,
    /// By how many quarters it is turned to the right.
    turns: u8,
    /// What its colours mean if that is not what the decoder says.
    meaning: Option<Meaning>,
}

impl Picture {
    /// Returns when it is shown, in microseconds.
    pub fn time(&self) -> i64 {
        self.frame.time
    }

    /// Returns its samples with what they mean, and by how many quarters it is
    /// turned to the right, unless parts of it can be seen through.
    pub fn samples(&self) -> Option<(Frame, u8)> {
        let frame = Frame {
            meaning: self.meaning.unwrap_or(self.frame.meaning),
            ..Frame::clone(&self.frame)
        };
        self.alpha.is_none().then_some((frame, self.turns))
    }

    /// Returns the pixels.
    pub fn surface(&self) -> Surface {
        let (width, height) = (self.frame.width, self.frame.height);
        let mut pixels = match self.meaning {
            Some(meaning) => Frame {
                meaning,
                ..Frame::clone(&self.frame)
            }
            .to_rgba(),
            None => self.frame.to_rgba(),
        };
        if let Some(alpha) = &self.alpha
            && (alpha.width, alpha.height) == (width, height)
            && let Some(plane) = alpha.planes.first()
            && let Samples::Bytes(samples) = &plane.samples
        {
            let rows = pixels.chunks_exact_mut(width.max(1) as usize);
            for (row, opaque) in rows.zip(samples.chunks(plane.stride.max(1))) {
                for (pixel, opaque) in row.iter_mut().zip(opaque) {
                    pixel[3] = *opaque;
                }
            }
        }
        let bitmap = image::Bitmap {
            width,
            height,
            pixels,
        };
        turned(Surface::from_bitmap(bitmap), self.turns)
    }
}

/// Turns pixels by quarters to the right.
fn turned(surface: Surface, turns: u8) -> Surface {
    let (width, height) = (surface.width as usize, surface.height as usize);
    if turns.is_multiple_of(4) || surface.pixels.is_empty() {
        return surface;
    }
    let is_across = turns % 2 == 1;
    let (wide, high) = if is_across {
        (height, width)
    } else {
        (width, height)
    };
    let mut pixels = Vec::with_capacity(surface.pixels.len());
    for y in 0..high {
        pixels.extend((0..wide).map(|x| {
            let (from_x, from_y) = match turns % 4 {
                1 => (y, height - 1 - x),
                2 => (width - 1 - x, height - 1 - y),
                _ => (width - 1 - y, x),
            };
            surface.pixels[from_y * width + from_x]
        }));
    }
    Surface {
        width: wide as u32,
        height: high as u32,
        pixels,
        record: None,
    }
}

/// What the page and the thread know both.
struct State {
    /// What time it is.
    pace: Pace,
    /// The picture that is shown and those that follow, with their times.
    frames: VecDeque<(i64, Arc<Picture>)>,
    /// The time from which on `frames` says what is shown.
    floor: i64,
    /// Whether nothing follows `frames`, at least for now.
    is_drained: bool,
    /// The time somebody waits for the picture of.
    awaited: Option<i64>,
    /// When somebody looked last.
    looked: Instant,
    /// Whether the thread runs.
    is_running: bool,
    /// Whether nobody needs it anymore.
    is_over: bool,
    /// Changes when there may be more to read.
    news: u32,
    /// Whether decoding failed for good.
    is_broken: bool,
    /// The time from which on pictures that come too late are counted.
    counted: i64,
    /// How many pictures came after the time of the next one.
    late: u32,
    /// Whether the position changed otherwise than by playing.
    has_moved: bool,
}

impl State {
    /// Returns the picture for a time, and whether it is certain that no later
    /// one is right.
    fn find(&self, time: i64) -> Option<(Arc<Picture>, bool)> {
        if time < self.floor {
            return None;
        }
        let next = self.frames.partition_point(|own| own.0 <= time);
        let own = self.frames.get(next.saturating_sub(1))?;
        let is_sure = next < self.frames.len() || self.is_drained;
        Some((Arc::clone(&own.1), is_sure))
    }

    /// Returns the time whose picture is wanted most.
    fn wanted(&self) -> i64 {
        self.awaited.unwrap_or_else(|| self.pace.now())
    }

    /// Forgets the pictures that others took the place of.
    fn pass(&mut self, now: i64) {
        while self.frames.get(1).is_some_and(|next| next.0 <= now) {
            self.frames.pop_front();
            self.floor = self.frames[0].0;
        }
    }

    /// Adds decoded pictures and counts those whose time is over.
    fn add(&mut self, frames: Vec<(i64, Arc<Picture>)>) {
        let first = self.frames.len().saturating_sub(1);
        self.frames.extend(frames);
        if self.pace.since.is_none() {
            return;
        }
        let now = self.pace.now();
        let times = self.frames.iter().skip(first).map(|own| own.0);
        let next = times.clone().skip(1);
        let late = times
            .zip(next)
            .filter(|(own, next)| *own >= self.counted && *next <= now);
        self.late += late.count() as u32;
        self.counted = self.counted.max(now);
    }

    /// Reports whether enough pictures are there.
    fn is_full(&self, now: i64) -> bool {
        let Some((_, last)) = self.frames.back() else {
            return false;
        };
        let most = match last.frame.width as usize * last.frame.height as usize {
            size if size > 9 << 20 => 2,
            size if size > 2 << 20 => 5,
            _ => 6,
        };
        let ahead = self.frames.iter().filter(|own| own.0 > now).count();
        ahead >= most
    }
}

/// Where the page and the thread meet.
struct Booth {
    /// What both know.
    state: Mutex<State>,
    /// Wakes the thread.
    wake: Condvar,
    /// Wakes who waits for a picture.
    done: Condvar,
    /// What is played.
    reel: Arc<Reel>,
    /// Is told once when decoding fails for good.
    fail: Box<dyn Fn() + Send + Sync>,
}

/// Decodes the pictures of an element.
pub struct Projector(Arc<Booth>);

impl Drop for Projector {
    fn drop(&mut self) {
        lock(&self.0.state).is_over = true;
        self.0.wake.notify_all();
    }
}

impl Projector {
    /// Makes one that does nothing yet.
    pub fn new(reel: Arc<Reel>, fail: Box<dyn Fn() + Send + Sync>) -> Projector {
        let state = State {
            pace: Pace {
                time: 0,
                since: None,
                rate: 1.0,
            },
            frames: VecDeque::new(),
            floor: i64::MAX,
            is_drained: false,
            awaited: None,
            looked: Instant::now(),
            is_running: false,
            is_over: false,
            news: 0,
            is_broken: false,
            counted: 0,
            late: 0,
            has_moved: false,
        };
        Projector(Arc::new(Booth {
            state: Mutex::new(state),
            wake: Condvar::new(),
            done: Condvar::new(),
            reel,
            fail,
        }))
    }

    /// Notes that there is more to read, or something else.
    pub fn nudge(&self) {
        let mut state = lock(&self.0.state);
        state.news = state.news.wrapping_add(1);
        state.is_drained = false;
        drop(state);
        self.0.wake.notify_all();
    }

    /// Returns how many pictures could not be shown because they were decoded too
    /// late, or not at all for that reason.
    pub fn late(&self) -> u32 {
        lock(&self.0.state).late
    }

    /// Returns the picture that is shown at the time a pace says, for which it
    /// waits at most some time. If it is not there by then, the last one before
    /// it is returned, if there is any.
    pub fn picture(&self, pace: Pace, patience: Duration) -> Option<Arc<Picture>> {
        let mut state = lock(&self.0.state);
        if state.is_broken {
            return state.frames.back().map(|own| Arc::clone(&own.1));
        }
        state.has_moved |= (pace.time - state.pace.now()).abs() > MOST_DRIFT;
        state.pace = pace;
        state.looked = Instant::now();
        if pace.time < state.floor {
            state.is_drained = false;
        }
        if !state.is_running {
            state.is_running = true;
            let booth = Arc::clone(&self.0);
            let thread = std::thread::Builder::new().name("pictures".to_owned());
            if thread.spawn(move || Reader::new(booth).run()).is_err() {
                state.is_running = false;
                return None;
            }
        }
        let end = Instant::now() + patience;
        loop {
            let found = state.find(pace.time);
            let is_sure = found.as_ref().is_some_and(|own| own.1);
            let left = end.saturating_duration_since(Instant::now());
            let is_lost = !state.is_running || state.is_broken || state.is_drained;
            if is_sure || left.is_zero() || is_lost {
                state.awaited = None;
                self.0.wake.notify_all();
                return found.map(|own| own.0);
            }
            state.awaited = Some(pace.time);
            self.0.wake.notify_all();
            let waited = self.0.done.wait_timeout(state, left);
            state = waited.unwrap_or_else(PoisonError::into_inner).0;
        }
    }
}

/// A packet a decoder was given.
struct Sent {
    /// Whether it can be decoded without others.
    is_key: bool,
}

/// The thread.
struct Reader {
    /// Where it meets the page.
    booth: Arc<Booth>,
    /// The place in the reel.
    spot: Option<Spot>,
    /// What the decoder was told.
    track: Option<Arc<Track>>,
    /// Decodes pictures.
    decoder: Option<Box<dyn Decode>>,
    /// The packets it was given that are not done.
    sent: VecDeque<Sent>,
    /// The times of pictures that must not be shown.
    hidden: Vec<i64>,
    /// Decodes how opaque they are.
    alpha: Option<Box<dyn Decode>>,
    /// How opaque pictures are that are not decoded yet.
    alphas: VecDeque<Arc<Frame>>,
    /// The edition of the reel that was read.
    edition: u64,
    /// The time of the last packet.
    last: i64,
    /// How many packets failed since the last that did not.
    broken: u32,
    /// Whether packets are left out until a key frame.
    needs_key: bool,
    /// Whether the next packet was missing.
    is_stuck: bool,
}

impl Reader {
    /// Makes one that has to find its place.
    fn new(booth: Arc<Booth>) -> Reader {
        Reader {
            booth,
            spot: None,
            track: None,
            decoder: None,
            sent: VecDeque::new(),
            hidden: Vec::new(),
            alpha: None,
            alphas: VecDeque::new(),
            edition: 0,
            last: i64::MIN,
            broken: 0,
            needs_key: true,
            is_stuck: false,
        }
    }

    /// Decodes until nobody looks anymore.
    fn run(mut self) {
        let booth = Arc::clone(&self.booth);
        loop {
            let (now, news) = {
                let mut state = lock(&booth.state);
                let idle = state.looked.elapsed();
                if state.is_over || state.is_broken || idle > INTEREST {
                    state.is_running = false;
                    state.frames.clear();
                    state.floor = i64::MAX;
                    booth.done.notify_all();
                    return;
                }
                let now = state.wanted();
                state.pass(now);
                let is_near = now >= state.floor;
                let is_full = self.spot.is_some() && state.is_full(now);
                if is_near && (state.is_drained || is_full) {
                    let next = state.frames.iter().find(|own| own.0 > now);
                    let wait = next.map_or(INTEREST, |own| state.pace.until(own.0));
                    let wait = wait.min(INTEREST - idle).max(Duration::from_millis(1));
                    let waited = booth.wake.wait_timeout(state, wait);
                    drop(waited.unwrap_or_else(PoisonError::into_inner));
                    continue;
                }
                if !is_near {
                    self.spot = None;
                }
                (now, state.news)
            };
            self.find(now);
            self.advance(news);
        }
    }

    /// Goes to the place for a time if it is not near that.
    fn find(&mut self, now: i64) {
        let mut content = self.booth.reel.open();
        let edition = content.edition();
        if edition != self.edition {
            (self.edition, self.spot) = (edition, None);
        }
        if self.spot.is_some() && now - self.last <= MOST_BEHIND && !self.is_stuck {
            return;
        }
        let Some(spot) = content.seek(Side::Pictures, now) else {
            return;
        };
        let mut late = 0;
        if self.spot.is_some() {
            let first = content.next(Side::Pictures, &mut spot.clone());
            let is_later = matches!(first, Step::Packet(first, _) if first.time > self.last);
            if !is_later {
                self.last = self.last.max(now - MOST_BEHIND / 2);
                return;
            }
            if !self.is_stuck {
                late = content.count(self.last..now);
            }
        }
        drop(content);
        self.spot = Some(spot);
        self.needs_key = true;
        self.forget();
        let mut state = lock(&self.booth.state);
        state.frames.clear();
        state.floor = now;
        if !std::mem::take(&mut state.has_moved) {
            state.late += late as u32;
        }
        state.counted = now;
        state.is_drained = false;
    }

    /// Lets the decoders forget what they were given.
    fn forget(&mut self) {
        for decoder in [&mut self.decoder, &mut self.alpha].into_iter().flatten() {
            decoder.reset();
        }
        self.sent.clear();
        self.hidden.clear();
        self.alphas.clear();
    }

    /// Reads and decodes the next packet.
    fn advance(&mut self, news: u32) {
        let step = match &mut self.spot {
            Some(spot) => self.booth.reel.open().next(Side::Pictures, spot),
            None => Step::Missing,
        };
        let mut out = Vec::new();
        let (is_end, is_missing) = match step {
            Step::Packet(packet, track) => {
                self.decode(&packet, track, &mut out);
                (false, false)
            }
            Step::Missing => (false, true),
            Step::End => (true, false),
        };
        self.is_stuck = is_missing;
        let is_awaited = lock(&self.booth.state).awaited.is_some();
        let is_flushed = is_end || (is_missing && is_awaited);
        if is_flushed {
            self.flush(&mut out);
            self.spot = None;
        } else if is_missing {
            self.catch_up(&mut out);
        }
        let mut state = lock(&self.booth.state);
        state.add(out);
        state.is_drained = is_flushed && state.news == news;
        self.booth.done.notify_all();
        if is_missing && !is_flushed && state.news == news {
            let waited = self.booth.wake.wait_timeout(state, INTEREST);
            drop(waited.unwrap_or_else(PoisonError::into_inner));
        }
    }

    /// Waits for all packets the decoder was given.
    fn catch_up(&mut self, out: &mut Vec<(i64, Arc<Picture>)>) {
        while let Some(decoder) = self.decoder.as_mut().filter(|own| own.behind() > 0) {
            let mut frames = Vec::new();
            let is_good = decoder.settle(&mut frames).is_ok();
            self.show(frames, out);
            self.note(is_good);
        }
    }

    /// Takes all pictures out of the decoder.
    fn flush(&mut self, out: &mut Vec<(i64, Arc<Picture>)>) {
        self.catch_up(out);
        if let Some(decoder) = &mut self.decoder {
            let mut frames = Vec::new();
            decoder.flush(&mut frames);
            self.show(frames, out);
        }
    }

    /// Makes pictures of decoded ones.
    fn show(&mut self, frames: Vec<Arc<Frame>>, out: &mut Vec<(i64, Arc<Picture>)>) {
        let content = self.track.as_ref().map(|track| track.content);
        let turns = match content {
            Some(Content::Video { turns, .. }) => turns,
            _ => 0,
        };
        for frame in frames {
            let time = frame.time;
            if let Some(at) = self.hidden.iter().position(|own| *own == time) {
                self.hidden.swap_remove(at);
                continue;
            }
            let near = self.alphas.iter().position(|own| own.time == time);
            let alpha = near.and_then(|at| self.alphas.drain(..=at).next_back());
            let track = self.track.as_ref();
            let meaning = track.and_then(|track| corrected(&frame, track));
            let own = Picture {
                frame,
                alpha,
                turns,
                meaning,
            };
            out.push((time, Arc::new(own)));
        }
    }

    /// Notes that packets are done, of which only the last may be broken.
    /// Nothing is decoded after a broken key frame until there is another.
    fn note(&mut self, is_good: bool) {
        let behind = self.decoder.as_ref().map_or(0, |own| own.behind());
        let done = self.sent.len().saturating_sub(behind);
        let last = self.sent.drain(..done).next_back();
        if is_good {
            self.broken = if done > 0 { 0 } else { self.broken };
            return;
        }
        self.broken = if done > 1 { 1 } else { self.broken + 1 };
        let is_lost = last.is_some_and(|own| own.is_key) && !self.sent.iter().any(|own| own.is_key);
        if is_lost {
            self.needs_key = true;
            self.forget();
        }
        if self.broken > MOST_BROKEN {
            self.fail();
        }
    }

    /// Tells that decoding failed for good.
    fn fail(&self) {
        lock(&self.booth.state).is_broken = true;
        (self.booth.fail)();
    }

    /// Decodes a packet.
    fn decode(&mut self, packet: &Packet, track: Arc<Track>, out: &mut Vec<(i64, Arc<Picture>)>) {
        self.last = self.last.max(packet.time);
        let is_same = |own: &Arc<Track>| {
            Arc::ptr_eq(own, &track) || (own.codec == track.codec && own.setup == track.setup)
        };
        if !self.track.as_ref().is_some_and(is_same) {
            self.flush(out);
            self.decoder = media::open_video(&track).ok();
            if let Some(decoder) = &mut self.decoder {
                decoder.work_ahead(AHEAD);
            }
            (self.alpha, self.needs_key) = (None, true);
        }
        self.track = Some(Arc::clone(&track));
        if self.needs_key && !packet.is_key {
            return;
        }
        self.needs_key = false;
        let time = packet.time;
        if let Some((bytes, range)) = &packet.alpha {
            if self.alpha.is_none() {
                self.alpha = media::open_video(&track).ok();
            }
            if let Some(decoder) = &mut self.alpha {
                let mut alpha = Vec::new();
                let _ = decoder.decode(&bytes[range.clone()], time, &mut alpha);
                self.alphas.extend(alpha);
            }
        }
        if packet.is_hidden {
            if self.hidden.len() == MOST_HIDDEN {
                self.hidden.remove(0);
            }
            self.hidden.push(time);
        }
        let Some(decoder) = &mut self.decoder else {
            self.needs_key = true;
            return self.fail();
        };
        self.sent.push_back(Sent {
            is_key: packet.is_key,
        });
        let mut frames = Vec::new();
        let is_good = decoder.decode(packet.bytes(), time, &mut frames).is_ok();
        self.show(frames, out);
        self.note(is_good);
    }
}
