//! Plays the playlists of HTTP Live Streaming: parts are loaded one after the
//! other and kept as if a program had appended them to a `MediaSource`.

use super::load::read_range;
use super::reel::{Content, Reel};
use super::spans::{micros, seconds};
use super::stock::{Part as Buffer, State, Stock};
use super::{HAVE_CURRENT_DATA, HAVE_FUTURE_DATA, HAVE_NOTHING, IDLE, LOADING, Media, UNSUPPORTED};
use crate::fetching::{Piece, Response, Tainting};
use crate::web::Web;
use dom::NodeRef;
use gc::{AnyGc, Gc};
use media::playlist::{self, Choice, Parts, Playlist, Start};
use media::{Kind, decrypt};
use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use url::Url;

/// What is said about a playlist, or a part of it, that cannot be used.
const BAD_PLAYLIST: &str = "PipelineStatus::DEMUXER_ERROR_COULD_NOT_PARSE";
/// What is said about parts that hold nothing that can be played.
const BAD_PART: &str = "PipelineStatus::CHUNK_DEMUXER_ERROR_APPEND_FAILED: RunSegmentParserLoop: \
                        stream parsing failed. append_window_start=0 append_window_end=inf";
/// How much is loaded ahead of the position, in microseconds.
const AHEAD: i64 = 10_000_000;
/// How much is kept behind it.
const BEHIND: i64 = 30_000_000;
/// How many parts from the end playback of something live starts.
const FROM_END: usize = 3;
/// How many bytes a playlist has at most.
const MOST_LIST: usize = 32 << 20;
/// How many bytes a part has at most.
const MOST_PART: usize = 64 << 20;
/// The shortest time between two loads of a playlist.
const LEAST_WAIT: Duration = Duration::from_millis(500);
/// The shortest time between two `progress` events.
const PROGRESS_EVERY: Duration = Duration::from_millis(350);
/// How long nothing may come before `stalled` is fired.
const STALLED_AFTER: Duration = Duration::from_secs(3);

/// What is loaded.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Want {
    /// A playlist.
    List,
    /// The key of the next part.
    Key,
    /// What has to be read before the next part.
    Start,
    /// The next part.
    Part,
}

/// Something that is being loaded.
struct Job {
    /// The number of the request.
    flow: u32,
    /// What it is.
    want: Want,
    /// The bytes of the file that are wanted, if not all.
    range: Option<Range<u64>>,
    /// Where the next byte that comes belongs.
    at: u64,
    /// What came.
    data: Vec<u8>,
    /// Where it comes from.
    url: Url,
    /// When it was asked for.
    since: Instant,
}

/// A playlist whose parts follow each other in a source buffer.
#[derive(Default)]
struct Line {
    /// The address of the playlist, if there is one.
    url: Option<Url>,
    /// The address it came from in the end.
    base: Option<Url>,
    /// Its parts, once they are known.
    parts: Option<Rc<Parts>>,
    /// The index of the part that comes next.
    next: usize,
    /// When that starts, in microseconds.
    time: i64,
    /// The number of the last part that was read, and how many breaks came before
    /// it.
    last: Option<(u64, u64)>,
    /// What was read before the last part.
    start: Option<Arc<Start>>,
    /// The bytes that have to be read before the next part.
    head: Vec<u8>,
    /// The last key and its address.
    key: Option<(Url, Vec<u8>)>,
    /// The number of the source buffer, or 0 before there is one.
    buffer: u32,
    /// What is being loaded.
    job: Option<Job>,
    /// When the playlist was asked for last.
    asked: Option<Instant>,
    /// Whether it had nothing new then.
    is_stale: bool,
    /// Whether all was read.
    is_over: bool,
    /// Where to go on once the parts are known, in microseconds.
    goal: Option<i64>,
}

impl Line {
    /// Goes on with a playlist that came: with what follows the last part, or
    /// near the end of something live.
    fn renew(&mut self, parts: Parts, is_live: bool) {
        let after = self.last;
        let is_new = |own: &playlist::Part| after.is_none_or(|last| (own.era, own.number) > last);
        let next = parts.list.iter().position(is_new);
        let next = next.unwrap_or(parts.list.len());
        self.is_stale = next == parts.list.len();
        self.next = match after {
            None if is_live => parts.list.len().saturating_sub(FROM_END),
            _ => next,
        };
        self.parts = Some(Rc::new(parts));
        if let Some(goal) = self.goal.take() {
            self.go_to(goal);
        }
    }

    /// Goes on with the part that is played at a time, once the parts are known.
    fn go_to(&mut self, time: i64) {
        (self.last, self.start, self.is_over) = (None, None, false);
        self.head.clear();
        let Some(parts) = &self.parts else {
            self.goal = Some(time);
            return;
        };
        let (mut start, mut next) = (0, 0);
        for part in &parts.list {
            if start + part.duration > time || next + 1 == parts.list.len() {
                break;
            }
            (start, next) = (start + part.duration, next + 1);
        }
        (self.next, self.time) = (next, start);
    }

    /// Returns how many parts are left.
    fn left(&self) -> usize {
        let all = self.parts.as_ref().map_or(0, |parts| parts.list.len());
        all.saturating_sub(self.next)
    }

    /// Returns when the playlist has to be loaded again, as it may have more by
    /// then.
    fn due(&self) -> Instant {
        let target = self.parts.as_ref().map_or(1.0, |parts| parts.target);
        let wait = match self.is_stale {
            true => target / 2.0,
            false => target * self.left().max(1) as f64,
        };
        let wait = Duration::from_secs_f64(wait.min(3600.0)).max(LEAST_WAIT);
        self.asked.map_or_else(Instant::now, |asked| asked + wait)
    }

    /// Returns the address of something the playlist names.
    fn resolve(&self, address: &str) -> Option<Url> {
        let base = self.base.as_ref()?;
        let url = Url::parse(address, Some(base))?;
        let is_open = matches!(url.scheme(), "http" | "https" | "data" | "blob");
        (is_open || url.scheme() == base.scheme()).then_some(url)
    }
}

/// How a playlist is played.
#[derive(Default)]
pub struct Show {
    /// The playlists to choose from and the address they came from, if there are
    /// several.
    choice: RefCell<Option<Rc<(Choice, Url)>>>,
    /// The variant that is played, or is about to be.
    variant: Cell<usize>,
    /// The playlist with the pictures, and one with other sound if there is one.
    lines: RefCell<[Line; 2]>,
    /// How many bits came in a second, once with the latest counting more and once
    /// less.
    speeds: Cell<(f64, f64)>,
    /// Whether more is added to what is played.
    is_live: Cell<bool>,
    /// When playback of something live was paused.
    paused: Cell<Option<Instant>>,
    /// Whether it was played.
    was_played: Cell<bool>,
    /// The number of the timer that looks what to load, or 0.
    timer: Cell<u32>,
    /// When `progress` was fired last.
    told: Cell<Option<Instant>>,
    /// When something came last.
    came: Cell<Option<Instant>>,
    /// Whether it is looked whether nothing comes.
    is_watched: Cell<bool>,
}

impl Show {
    /// Returns the numbers of the requests under way.
    pub fn flows(&self) -> Vec<u32> {
        let lines = self.lines.borrow();
        let jobs = lines.iter().filter_map(|line| line.job.as_ref());
        jobs.map(|job| job.flow).collect()
    }

    /// Reports whether more is added to what is played.
    pub fn is_live(&self) -> bool {
        self.is_live.get()
    }

    /// Counts how fast a part came.
    fn count(&self, bytes: usize, time: Duration) {
        let speed = bytes as f64 * 8.0 / time.as_secs_f64().max(1e-4);
        let (slow, fast) = self.speeds.get();
        self.speeds
            .set((slow * 0.8 + speed * 0.2, fast * 0.2 + speed * 0.8));
    }
}

/// Reports whether bytes are the start of a playlist.
pub fn is_start(bytes: &[u8]) -> bool {
    bytes.starts_with(b"#EXTM3U")
}

impl Web {
    /// Plays the playlist whose address an element was given.
    pub(super) fn start_show(&self, node: NodeRef, url: Url) {
        let media = self.media(node);
        media.network.set(LOADING);
        let show = Rc::new(Show::default());
        show.lines.borrow_mut()[0].url = Some(url);
        *media.show.borrow_mut() = Some(show);
        *media.reel.borrow_mut() = Some(Reel::new(Content::Stock(Stock::new())));
        media.look_anew();
        self.watch_show(node);
        self.drive_show(node);
    }

    /// Returns how the playlist of an element is played, if it has one.
    fn show_of(&self, node: NodeRef) -> Option<Rc<Show>> {
        let media = self.media(node);
        let show = media.show.borrow().clone();
        show.filter(|_| media.code.get() == 0)
    }

    /// Says after a while that nothing came, unless that is looked at.
    fn watch_show(&self, node: NodeRef) {
        let Some(show) = self.show_of(node) else {
            return;
        };
        show.came.set(Some(Instant::now()));
        if !show.is_watched.replace(true) {
            self.watch_later(node, Rc::downgrade(&show), STALLED_AFTER);
        }
    }

    /// Looks after some time whether nothing came.
    fn watch_later(&self, node: NodeRef, show: std::rc::Weak<Show>, wait: Duration) {
        self.queue_timer(wait, 0, vec![node.erase()], move |web, held| {
            let node: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            let Some(own) = show.upgrade() else { return };
            let passed = own.came.get().map_or(STALLED_AFTER, |came| came.elapsed());
            if passed < STALLED_AFTER {
                return web.watch_later(node, show, STALLED_AFTER - passed);
            }
            own.is_watched.set(false);
            if web.media(node).network.get() == LOADING {
                web.media_event(node, "stalled");
            }
        });
    }

    /// Looks what the playlists of an element need next, and loads that.
    pub(super) fn drive_show(&self, node: NodeRef) {
        let media = self.media(node);
        let Some(show) = self.show_of(node) else {
            return;
        };
        if !media.paused.get() && media.ready.get() >= HAVE_FUTURE_DATA {
            show.was_played.set(true);
        }
        let mut wait: Option<Instant> = None;
        for side in 0..2 {
            if media.code.get() != 0 {
                return;
            }
            let due = self.drive_line(node, &media, &show, side);
            wait = wait.into_iter().chain(due).min();
        }
        self.end_show(node, &media, &show);
        let old = show.timer.take();
        if old != 0 {
            self.stop_timer(old);
        }
        if let Some(wait) = wait {
            let wait = wait.saturating_duration_since(Instant::now());
            let own = Rc::downgrade(&show);
            let number = self.queue_timer(wait, 0, vec![node.erase()], move |web, held| {
                let node: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
                if let Some(show) = own.upgrade() {
                    show.timer.set(0);
                    web.drive_show(node);
                }
            });
            show.timer.set(number);
        }
        self.skip_gap(node, &media);
    }

    /// Loads what a playlist needs next, if it is time for that. Returns when to
    /// look again if only time has to pass.
    fn drive_line(
        &self,
        node: NodeRef,
        media: &Media,
        show: &Show,
        side: usize,
    ) -> Option<Instant> {
        let mut lines = show.lines.borrow_mut();
        let line = &mut lines[side];
        let url = line.url.clone().filter(|_| line.job.is_none())?;
        let Some(parts) = line.parts.clone() else {
            drop(lines);
            self.load_for(node, side, Want::List, url, None);
            return None;
        };
        let now = micros(media.position.get().max(media.passed()));
        let reel = media.reel()?;
        let end = reel.with_stock(|stock| {
            let part = stock.part(line.buffer)?;
            part.forget_before(now - BEHIND.max(micros(2.0 * parts.target)));
            part.buffered(false).end()
        });
        let ahead = end.flatten().map_or(0, |end| end - now) as f64;
        let is_full = ahead / media.rate.get().max(1.0) >= AHEAD as f64;
        let is_paused = show.is_live() && media.paused.get() && show.was_played.get();
        if is_paused {
            return None;
        }
        while let Some(part) = parts.list.get(line.next).filter(|own| own.is_gap) {
            line.next += 1;
            line.time += part.duration;
            line.last = Some((part.era, part.number));
            let time = line.time;
            reel.with_stock(|stock| {
                let _ = stock.flush(line.buffer);
                if let Some(own) = stock.part(line.buffer) {
                    own.reset();
                    own.go_on_at(time);
                }
            });
        }
        let can_grow = show.is_live() && !parts.is_over;
        if line.next == parts.list.len() || (is_full && can_grow) {
            line.is_over = !can_grow && line.next == parts.list.len();
            if !can_grow {
                return None;
            }
            let due = line.due();
            if due > Instant::now() {
                return Some(due);
            }
            drop(lines);
            self.load_for(node, side, Want::List, url, None);
            return None;
        }
        if !is_full {
            drop(lines);
            self.load_part(node, show, side);
        }
        None
    }

    /// Loads the next part of a playlist, or what is needed for it first.
    fn load_part(&self, node: NodeRef, show: &Show, side: usize) {
        let next = {
            let lines = show.lines.borrow();
            let line = &lines[side];
            let part = line.parts.as_ref().and_then(|all| all.list.get(line.next));
            let Some(part) = part else { return };
            let key = part.key.as_ref().map(|key| line.resolve(&key.address));
            let is_known = |url: &Url| line.key.as_ref().is_some_and(|own| own.0 == *url);
            match (key, &part.start) {
                (Some(Some(url)), _) if !is_known(&url) => Some((Want::Key, url, None)),
                (Some(None), _) => None,
                (_, Some(start)) if line.start.as_ref() != Some(start) => line
                    .resolve(&start.address)
                    .map(|url| (Want::Start, url, start.range.clone())),
                _ => line
                    .resolve(&part.address)
                    .map(|url| (Want::Part, url, part.range.clone())),
            }
        };
        match next {
            Some((want, url, range)) => self.load_for(node, side, want, url, range),
            None => self.quit_show(node, BAD_PLAYLIST),
        }
    }

    /// Asks for something a playlist needs.
    fn load_for(
        &self,
        node: NodeRef,
        side: usize,
        want: Want,
        url: Url,
        range: Option<Range<u64>>,
    ) {
        let Some(show) = self.show_of(node) else {
            return;
        };
        let bytes = match &range {
            Some(range) => format!("bytes={}-{}", range.start, range.end - 1),
            None => "bytes=0-".to_owned(),
        };
        let coding = match want {
            Want::List => "gzip, identity;q=1, *;q=0",
            _ => "identity;q=1, *;q=0",
        };
        let request = self.media_request(node, url.clone(), bytes, coding);
        let number = Rc::new(Cell::new(0));
        let known = Rc::clone(&number);
        let own = Rc::downgrade(&show);
        let held: Vec<AnyGc> = vec![node.erase()];
        let flow = self.fetch_pieces(request, held, move |web, held, piece| {
            let node: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            let Some(show) = own.upgrade() else { return };
            let is_ours = {
                let lines = show.lines.borrow();
                let job = lines[side].job.as_ref();
                job.is_some_and(|job| job.flow == known.get())
            };
            if is_ours {
                web.take_for(node, &show, side, piece);
            }
        });
        number.set(flow);
        let line = &mut show.lines.borrow_mut()[side];
        let since = Instant::now();
        if want == Want::List {
            line.asked = Some(since);
        }
        line.job = Some(Job {
            flow,
            want,
            range,
            at: 0,
            data: Vec::new(),
            url,
            since,
        });
    }

    /// Follows a piece of something a playlist needs.
    fn take_for(&self, node: NodeRef, show: &Show, side: usize, piece: Piece) {
        let mut lines = show.lines.borrow_mut();
        let line = &mut lines[side];
        let Some(job) = &mut line.job else { return };
        let is_good = match piece {
            Piece::Start(response) => {
                let is_good = begin(job, &response, line.base.as_ref());
                drop(lines);
                if response.tainting == Tainting::Opaque {
                    let media = self.media(node);
                    if let Some(supply) = &*media.supply.borrow() {
                        supply.is_clean.set(false);
                    }
                    self.tune_media(node);
                }
                is_good
            }
            Piece::Data(bytes) => {
                let most = match job.want {
                    Want::List => MOST_LIST,
                    _ => MOST_PART,
                };
                let is_whole = add(job, &bytes);
                let is_good = job.data.len() <= most;
                let flow = job.flow;
                drop(lines);
                self.note_progress(node, show);
                if is_whole && is_good {
                    self.stop_fetch(flow);
                    return self.finish_job(node, show, side);
                }
                is_good
            }
            Piece::End(_) => {
                drop(lines);
                return self.finish_job(node, show, side);
            }
            Piece::Failed(_) => {
                drop(lines);
                false
            }
        };
        if !is_good {
            self.quit_show(node, BAD_PLAYLIST);
        }
    }

    /// Tells that something came.
    fn note_progress(&self, node: NodeRef, show: &Show) {
        self.watch_show(node);
        let told = show.told.get();
        if told.is_none_or(|told| told.elapsed() >= PROGRESS_EVERY) {
            if told.is_some() {
                self.media_event(node, "progress");
            }
            show.told.set(Some(Instant::now()));
        }
    }

    /// Uses what was loaded for a playlist.
    fn finish_job(&self, node: NodeRef, show: &Show, side: usize) {
        let Some(job) = show.lines.borrow_mut()[side].job.take() else {
            return;
        };
        let result = match job.want {
            Want::List => self.take_list(node, show, side, job),
            Want::Key => {
                let line = &mut show.lines.borrow_mut()[side];
                line.key = Some((job.url, job.data));
                Ok(())
            }
            Want::Start => {
                let line = &mut show.lines.borrow_mut()[side];
                let parts = line.parts.clone();
                let part = parts.as_ref().and_then(|all| all.list.get(line.next));
                line.start = part.and_then(|part| part.start.clone());
                line.head = job.data;
                Ok(())
            }
            Want::Part => self.take_part(node, show, side, job),
        };
        match result {
            Ok(()) => {
                self.follow_reel(node);
                self.drive_show(node);
            }
            Err(message) => self.quit_show(node, message),
        }
    }

    /// Reads a playlist that came.
    ///
    /// # Errors
    ///
    /// Fails when it is broken or offers nothing that can be played, and returns
    /// what is said about that.
    fn take_list(
        &self,
        node: NodeRef,
        show: &Show,
        side: usize,
        job: Job,
    ) -> Result<(), &'static str> {
        let choice = show.choice.borrow().clone();
        let names = choice.as_ref().map(|own| &own.0.names);
        let text = String::from_utf8_lossy(&job.data);
        let mut base = job.url;
        if base.scheme() == "data" {
            base = choice
                .as_ref()
                .map(|own| own.1.clone())
                .ok_or(BAD_PLAYLIST)?;
        }
        let parts = match playlist::read(&text, names).map_err(|_| BAD_PLAYLIST)? {
            Playlist::Choice(made) if choice.is_none() => {
                *show.choice.borrow_mut() = Some(Rc::new((made, base)));
                return self.choose_variant(show).ok_or(BAD_PLAYLIST);
            }
            Playlist::Choice(_) => return Err(BAD_PLAYLIST),
            Playlist::Parts(parts) => parts,
        };
        let mut lines = show.lines.borrow_mut();
        let duration = parts.duration();
        let is_first = lines.iter().all(|line| line.parts.is_none());
        if is_first {
            show.is_live.set(duration.is_none());
        }
        let line = &mut lines[side];
        if parts.list.is_empty() && line.parts.is_none() {
            return Err(BAD_PLAYLIST);
        }
        line.base = Some(base);
        line.renew(parts, show.is_live());
        if let Some(reel) = self.media(node).reel().filter(|_| is_first) {
            let duration = duration.map_or(f64::INFINITY, seconds);
            reel.with_stock(|stock| stock.duration = duration);
        }
        Ok(())
    }

    /// Chooses the variant that fits the speed of the network, and the sound for
    /// it. Returns nothing if there is none.
    fn choose_variant(&self, show: &Show) -> Option<()> {
        let choice = show.choice.borrow().clone()?;
        let (choice, base) = &*choice;
        let variants = choice.playable();
        let speeds = show.speeds.get();
        let speed = speeds.0.min(speeds.1);
        let fits = variants.partition_point(|own| own.speed as f64 <= speed);
        let index = fits.saturating_sub(1);
        let variant = variants.get(index)?;
        show.variant.set(index);
        let mut lines = show.lines.borrow_mut();
        let sound = choice.sound(variant, None);
        let sound = sound.and_then(|own| own.address.as_deref());
        let (main, extra) = match sound {
            Some(sound) if variant.is_sound() => (sound, None),
            sound => (variant.address.as_str(), sound),
        };
        for (line, address) in lines.iter_mut().zip([Some(main), extra]) {
            let url = match address {
                Some(address) => Some(Url::parse(address, Some(base))?),
                None => None,
            };
            if line.url != url && line.job.is_none() {
                line.url = url;
                (line.parts, line.start) = (None, None);
            }
        }
        Some(())
    }

    /// Goes over to another variant if the network got faster or slower. The sound
    /// that is played by itself stays.
    fn change_variant(&self, show: &Show) {
        let before = show.variant.get();
        let has_extra = show.lines.borrow()[1].url.is_some();
        let choice = show.choice.borrow().clone();
        let Some(choice) = choice else { return };
        let variants = choice.0.playable();
        let speeds = show.speeds.get();
        let speed = speeds.0.min(speeds.1);
        let fits = variants.partition_point(|own| own.speed as f64 <= speed);
        let index = fits.saturating_sub(1);
        let Some(variant) = variants.get(index).filter(|_| index != before) else {
            return;
        };
        let sound = choice.0.sound(variant, None);
        let is_extra = sound.is_some_and(|own| own.address.is_some());
        if has_extra == is_extra && !variant.is_sound() {
            let _ = self.choose_variant(show);
        }
    }

    /// Reads a part that came.
    ///
    /// # Errors
    ///
    /// Fails when it cannot be decrypted or played, and returns what is said about
    /// that.
    fn take_part(
        &self,
        node: NodeRef,
        show: &Show,
        side: usize,
        job: Job,
    ) -> Result<(), &'static str> {
        show.count(job.data.len(), job.since.elapsed());
        let has_extra = show.lines.borrow()[1].url.is_some();
        let mut lines = show.lines.borrow_mut();
        let line = &mut lines[side];
        let parts = line.parts.clone().ok_or(BAD_PLAYLIST)?;
        let part = parts.list.get(line.next).ok_or(BAD_PLAYLIST)?;
        let mut data = job.data;
        if let Some(key) = &part.key {
            let known = line.key.as_ref().filter(|_| key.is_known);
            let known = known.ok_or(BAD_PLAYLIST)?;
            data = decrypt(&known.1, key.first(part), &data).ok_or(BAD_PLAYLIST)?;
        }
        let mut head = std::mem::take(&mut line.head);
        if !head.is_empty() {
            head.append(&mut data);
            data = head;
        }
        let has_break = line.last.is_some_and(|last| last.0 != part.era);
        line.last = Some((part.era, part.number));
        line.next += 1;
        line.time += part.duration;
        let is_last = parts.is_over && line.next == parts.list.len();
        if data.is_empty() {
            return Ok(());
        }
        let media = self.media(node);
        let now = micros(media.now());
        let reel = media.reel().ok_or(BAD_PLAYLIST)?;
        let result = reel.with_stock(|stock| {
            stock.least = if has_extra { 2 } else { 1 };
            let kind = Kind::of_part(&data);
            let is_other = |own: &mut Buffer| kind.as_ref().is_some_and(|kind| !own.is_of(kind));
            let has_change = stock.part(line.buffer).is_some_and(is_other);
            if has_break || has_change {
                let _ = stock.flush(line.buffer);
            }
            let old = stock.part(line.buffer);
            if let Some(own) = old.filter(|_| has_break || has_change) {
                own.reset();
                if let Some(kind) = kind.clone().filter(|_| has_change) {
                    own.change(kind);
                    own.set_sequence(true);
                }
            }
            if line.buffer == 0 {
                let kind = kind.ok_or(BAD_PLAYLIST)?;
                if kind.is_mpeg() {
                    return Err(BAD_PART);
                }
                let number = self.next_number();
                let mut made = Buffer::new(number, kind).ok_or(BAD_PLAYLIST)?;
                made.set_sequence(true);
                line.buffer = number;
                let place = if side == 1 { 0 } else { stock.parts.len() };
                stock.parts.insert(place, made);
            }
            stock.playhead = now;
            stock.make_room(line.buffer, data.len());
            stock.append(line.buffer, &data).map_err(|_| BAD_PART)?;
            if is_last {
                let _ = stock.flush(line.buffer);
            }
            Ok(())
        });
        drop(lines);
        result.unwrap_or(Ok(()))?;
        self.change_variant(show);
        Ok(())
    }

    /// Notes that all of what an element plays is there, once it is.
    fn end_show(&self, node: NodeRef, media: &Media, show: &Show) {
        let is_over = {
            let lines = show.lines.borrow();
            let mut needed = lines.iter().filter(|line| line.url.is_some());
            needed.all(|line| line.is_over && line.job.is_none())
        };
        let Some(reel) = media.reel().filter(|_| is_over) else {
            return;
        };
        let ended = reel.with_stock(|stock| {
            if stock.is_ended() {
                return None;
            }
            let (_, end) = stock.last();
            let is_empty = !stock.is_ready() || end <= 0.0;
            if !is_empty {
                (stock.state, stock.duration) = (State::Ended, end);
            }
            Some(is_empty)
        });
        match ended.flatten() {
            Some(true) => self.quit_show(node, BAD_PLAYLIST),
            Some(false) => self.follow_reel(node),
            None => {}
        }
    }

    /// Goes on behind a gap if playback waits before one and nothing can fill it.
    fn skip_gap(&self, node: NodeRef, media: &Media) {
        let is_waiting = media.has_data.get()
            && !media.paused.get()
            && !media.seeking.get()
            && media.ready.get() != HAVE_NOTHING
            && media.ready.get() <= HAVE_CURRENT_DATA;
        let Some(reel) = media.reel().filter(|_| is_waiting) else {
            return;
        };
        let now = micros(media.now());
        let next = reel.with_stock(|stock| {
            let spans = stock.buffered().0;
            let later = spans.iter().find(|own| own.0 > now).copied();
            later.filter(|_| {
                spans
                    .iter()
                    .all(|own| now < own.0 || now + 100_000 >= own.1)
            })
        });
        if let Some((start, _)) = next.flatten() {
            self.jump_media(node, seconds(start));
        }
    }

    /// Moves the position without telling programs.
    fn jump_media(&self, node: NodeRef, to: f64) {
        let media = self.media(node);
        media.stop_clock();
        media.hush();
        media.put(to);
        media.look_anew();
        self.follow_reel(node);
        self.update_clock(node);
    }

    /// Follows a jump of the position: goes on loading there if nothing is there.
    pub(super) fn seek_show(&self, node: NodeRef) {
        let media = self.media(node);
        let Some(show) = self.show_of(node).filter(|show| !show.is_live()) else {
            return;
        };
        let (Some(reel), time) = (media.reel(), micros(media.position.get())) else {
            return;
        };
        let mut gone = Vec::new();
        for line in &mut *show.lines.borrow_mut() {
            if line.url.is_none() {
                continue;
            }
            let is_there = reel.with_stock(|stock| {
                let is_ended = stock.is_ended();
                let part = stock.part(line.buffer)?;
                let last = part.buffered(is_ended).0.last().copied()?;
                Some((last.0..=last.1).contains(&time))
            });
            if is_there.flatten() == Some(true) {
                continue;
            }
            line.go_to(time);
            let start = line.time;
            gone.extend(line.job.take().map(|job| job.flow));
            reel.with_stock(|stock| {
                stock.state = State::Open;
                stock.edition += 1;
                if let Some(part) = stock.part(line.buffer) {
                    part.clear();
                    part.go_on_at(start);
                }
            });
        }
        for flow in gone {
            self.stop_fetch(flow);
        }
    }

    /// Follows a pause of something live, which goes on without being played.
    pub(super) fn pause_show(&self, node: NodeRef) {
        if let Some(show) = self.show_of(node).filter(|show| show.is_live()) {
            show.paused.set(Some(Instant::now()));
        }
    }

    /// Goes on with something live after a pause: as much later as that took, or
    /// near its end if what was there is too old.
    pub(super) fn resume_show(&self, node: NodeRef) {
        let media = self.media(node);
        let Some(show) = self.show_of(node).filter(|show| show.was_played.get()) else {
            return;
        };
        let Some(paused) = show.paused.take() else {
            return;
        };
        let to = media.now() + paused.elapsed().as_secs_f64();
        let Some(reel) = media.reel() else { return };
        let there = reel.with_stock(|stock| stock.buffered().at(micros(to)).is_some());
        if there == Some(true) {
            return self.jump_media(node, to);
        }
        let start = micros(to);
        for line in &mut *show.lines.borrow_mut() {
            if line.url.is_none() || line.parts.as_ref().is_some_and(|parts| parts.is_over) {
                continue;
            }
            if let Some(job) = line.job.take() {
                self.stop_fetch(job.flow);
            }
            (line.parts, line.last, line.start) = (None, None, None);
            line.time = start;
            line.head.clear();
            reel.with_stock(|stock| {
                stock.edition += 1;
                if let Some(part) = stock.part(line.buffer) {
                    part.clear();
                    part.go_on_at(start);
                }
            });
        }
        self.jump_media(node, to);
    }

    /// Gives up a playlist that cannot be played, or not to its end. Programs are
    /// not told why if it comes from another site that did not allow that.
    fn quit_show(&self, node: NodeRef, message: &'static str) {
        let media = self.media(node);
        let message = if media.is_clean() { message } else { "" };
        self.stop_show(&media);
        match media.ready.get() {
            HAVE_NOTHING => self.refuse_file(node, message),
            _ => {
                self.fail_media(node, UNSUPPORTED, message);
                self.pause_media(node);
            }
        }
    }

    /// Stops loading what a playlist names.
    pub(super) fn stop_show(&self, media: &Media) {
        let Some(show) = &*media.show.borrow() else {
            return;
        };
        for flow in show.flows() {
            self.stop_fetch(flow);
        }
        for line in &mut *show.lines.borrow_mut() {
            line.job = None;
        }
        self.stop_timer(show.timer.take());
    }

    /// Goes over from a file to the playlist it turned out to be.
    pub(super) fn become_show(&self, node: NodeRef) {
        let media = self.media(node);
        let url = {
            let supply = media.supply.borrow();
            let Some(supply) = &*supply else { return };
            let flow = supply.flow.take();
            if flow != 0 {
                self.stop_fetch(flow);
            }
            supply.url.clone()
        };
        let is_loaded = matches!(url.scheme(), "http" | "https");
        if is_loaded {
            self.media_event(node, "suspend");
        }
        self.start_show(node, url);
        if is_loaded {
            media.network.set(IDLE);
        }
    }
}

/// Reads what a server says about something before it sends it. Returns whether
/// that can be used: something of another site that did not allow it has to come
/// from the site of the playlist, whose address is `list`.
fn begin(job: &mut Job, response: &Response, list: Option<&Url>) -> bool {
    if !response.is_ok() {
        return false;
    }
    if response.tainting == Tainting::Opaque {
        let near = match (&job.want, list) {
            (Want::List, _) => &job.url,
            (_, Some(list)) => list,
            (_, None) => return false,
        };
        if response.url.origin() != near.origin() {
            return false;
        }
    }
    if job.want == Want::List && response.url.scheme() != "data" {
        job.url = response.url.clone();
    }
    let wanted = job.range.as_ref().map_or(0, |range| range.start);
    let range = match response.status {
        206 => response.header("content-range").and_then(read_range),
        _ => None,
    };
    job.at = range.map_or(0, |range| range.0);
    job.at <= wanted
}

/// Keeps what is wanted of bytes that came. Returns whether all of that is there.
fn add(job: &mut Job, bytes: &[u8]) -> bool {
    let from = job.at;
    job.at += bytes.len() as u64;
    let Some(range) = &job.range else {
        job.data.extend_from_slice(bytes);
        return false;
    };
    let inside = |place: u64| (place.clamp(from, job.at) - from) as usize;
    job.data
        .extend_from_slice(&bytes[inside(range.start)..inside(range.end)]);
    job.at >= range.end
}
