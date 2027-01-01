//! How long it took to load something and how much came, as programs are told
//! by the entries of the kinds `resource` and `navigation`.

use crate::bind::{Class, call};
use crate::document::Moment;
use crate::fetching::{Asker, Mode, Request, Response, Tainting};
use crate::idl::Interface;
use crate::mime::Mime;
use crate::object::data;
use crate::timing::{Entry, to_json};
use crate::web::{Scope, Web};
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;
use time::clock;
use url::Url;

/// The bytes the headers of a response count for, whatever their size.
const HEAD_BYTES: u64 = 300;
/// The entries a program can ask for unless it wants more.
const USUAL_LIMIT: u32 = 250;

/// Where a response came from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Source {
    /// The server.
    #[default]
    Server,
    /// What was kept, without asking.
    Kept,
    /// What was kept, after the server said that it is still right.
    Checked,
}

/// When the parts of a request happened, by the clock of the system.
#[derive(Clone, Debug)]
pub struct Trip {
    /// Where the response came from.
    pub source: Source,
    /// The name of the protocol.
    pub protocol: &'static str,
    /// Whether the connection is encrypted.
    pub is_encrypted: bool,
    /// The name lookup began and ended, for a new connection.
    pub lookup: Option<(Instant, Instant)>,
    /// Connecting began and ended, for a new connection.
    pub connect: Option<(Instant, Instant)>,
    /// The encryption of a new connection began.
    pub secure: Option<Instant>,
    /// The request was sent.
    pub sent: Instant,
    /// The first response came that was not the last.
    pub interim: Option<Instant>,
    /// The response began.
    pub answered: Instant,
    /// How it ended, if it did.
    pub ending: Ending,
}

/// How a response ended.
#[derive(Clone, Copy, Debug, Default)]
pub struct Ending {
    /// The bytes of the body as it was sent.
    pub encoded: u64,
    /// When it ended.
    pub at: Option<Instant>,
}

/// The moments of a record.
#[derive(Clone, Copy)]
enum Mark {
    /// A service worker was asked.
    Worker,
    /// The first of several requests began.
    RedirectStart,
    /// The last response that led elsewhere ended.
    RedirectEnd,
    /// The last request began.
    Fetch,
    /// The name lookup began.
    LookupStart,
    /// The name lookup ended.
    LookupEnd,
    /// Connecting began.
    ConnectStart,
    /// The encryption began.
    Secure,
    /// Connecting ended.
    ConnectEnd,
    /// The request was sent.
    Request,
    /// The first response came that was not the last.
    Interim,
    /// The last response began.
    Final,
    /// The response ended.
    End,
}

/// How many kinds of moments there are.
const MARKS: usize = Mark::End as usize + 1;

/// What happened to a request. It can go to other threads.
#[derive(Clone, Debug)]
pub struct Record {
    /// The address it was made for.
    name: String,
    /// What made it.
    pub initiator: &'static str,
    /// When it began, by the clock of the system.
    start: Instant,
    /// The milliseconds from then to each [`Mark`], or less than 0 for those
    /// that never came.
    marks: [f64; MARKS],
    /// Where the response came from.
    source: Source,
    /// The name of the protocol.
    protocol: &'static str,
    /// Whether the page is not drawn before it is there.
    pub is_blocking: bool,
    /// Whether programs are told no times but the start and the end.
    is_secret: bool,
    /// Whether programs are not told what came.
    is_veiled: bool,
    /// How often a server named another address.
    turns: u16,
    /// The responses that led to a document.
    hops: Vec<Hop>,
    /// Whether another origin than that of the asker had a part in it.
    is_away: bool,
    /// Whether the servers were not to know who asked.
    is_quiet: bool,
    /// The status.
    status: u16,
    /// The bytes of the body as it was sent.
    encoded: u64,
    /// The bytes of the body.
    decoded: u64,
    /// The types the server gave.
    kind: Box<str>,
    /// How the body was packed.
    coding: Box<str>,
    /// What the server says it did.
    server: Box<str>,
}

/// A response that led elsewhere.
#[derive(Clone, Debug)]
struct Hop {
    /// The origin it came from.
    origin: String,
    /// The origins the server lets see how long it took.
    told: String,
}

/// Returns the origins a server lets see how long it took, as it wrote them.
fn told_by(response: &Response) -> String {
    let named: Vec<&str> = response.all("timing-allow-origin").collect();
    named.join(",")
}

/// Reports whether an origin is among some that a server wrote.
fn tells(told: &str, origin: &str) -> bool {
    let mut named = told.split(',').map(str::trim);
    named.any(|name| name == "*" || name == origin)
}

impl Record {
    /// Begins the record of a request, unless nobody is to know of it.
    pub fn begin(request: &Request) -> Option<Box<Record>> {
        let is_known = !request.initiator.is_empty()
            && ["http", "https", "blob"].contains(&request.url.scheme())
            && (request.url.scheme() != "blob" || request.mode == Mode::Navigate);
        is_known.then(|| {
            let mut made = Record::new(request.url.to_string(), request.initiator);
            made.is_blocking = request.is_blocking;
            Box::new(made)
        })
    }

    /// Makes the record of something that begins now.
    fn new(name: String, initiator: &'static str) -> Record {
        let mut marks = [-1.0; MARKS];
        marks[Mark::Fetch as usize] = 0.0;
        Record {
            name,
            initiator,
            start: Instant::now(),
            marks,
            source: Source::Server,
            protocol: "",
            is_blocking: false,
            is_secret: false,
            is_veiled: false,
            turns: 0,
            hops: Vec::new(),
            is_away: false,
            is_quiet: false,
            status: 0,
            encoded: 0,
            decoded: 0,
            kind: Box::default(),
            coding: Box::default(),
            server: Box::default(),
        }
    }

    /// Makes the record of a document that nobody was asked for.
    fn unasked(name: String, size: usize, passed: f64) -> Record {
        let mut made = Record::new(name, "navigation");
        made.marks[Mark::Fetch as usize] = -1.0;
        made.marks[Mark::End as usize] = passed;
        made.source = Source::Kept;
        (made.encoded, made.decoded) = (size as u64, size as u64);
        made
    }

    /// Makes the record of a request for a frame that began at some time and of
    /// which only is told that there was one.
    fn lost(url: &Url, initiator: &'static str, start: Instant) -> Option<Box<Record>> {
        ["http", "https"].contains(&url.scheme()).then(|| {
            let mut made = Record::new(url.to_string(), initiator);
            made.start = start;
            made.is_secret = true;
            made.is_veiled = true;
            Box::new(made)
        })
    }

    /// Notes when something happened, which is never before the last request
    /// began.
    fn set(&mut self, mark: Mark, at: Instant) {
        let passed = at.saturating_duration_since(self.start).as_secs_f64() * 1e3;
        self.marks[mark as usize] = passed.max(self.marks[Mark::Fetch as usize]);
    }

    /// Returns when something happened, in milliseconds since the start.
    fn get(&self, mark: Mark) -> Option<f64> {
        let is_told = !self.is_secret || matches!(mark, Mark::Worker | Mark::Fetch | Mark::End);
        let passed = match mark {
            Mark::Fetch if self.is_secret => self.marks[Mark::Worker as usize].max(0.0),
            _ => self.marks[mark as usize],
        };
        Some(passed).filter(|passed| is_told && *passed >= 0.0)
    }

    /// Notes that a service worker is asked. Only the first time counts, and
    /// what follows comes after it.
    pub fn serve(&mut self) {
        let now = Instant::now();
        self.set(Mark::Fetch, now);
        if self.marks[Mark::Worker as usize] < 0.0 {
            self.set(Mark::Worker, now);
        }
    }

    /// Looks at a response to `request` that programs may see as much of as
    /// `tainting` says: whether they are told when it came and what it is.
    pub fn judge(&mut self, request: &Request, tainting: Tainting, response: &Response) {
        self.is_away |= match request.mode {
            Mode::Navigate => request.url.origin() != request.origin,
            _ => tainting != Tainting::Basic,
        };
        self.is_secret |= self.is_away && !tells(&told_by(response), &request.origin);
        self.is_veiled = self.is_away && tainting != Tainting::Cors;
    }

    /// Follows a response that leads elsewhere. `url` is the address it came
    /// from.
    pub fn turn(&mut self, request: &Request, url: &Url, response: &Response) {
        let end = response.trip.as_ref().and_then(|trip| trip.ending.at);
        if request.mode == Mode::Navigate {
            self.is_quiet = request.referrer.is_none() || request.policy == "no-referrer";
            self.hops.push(Hop {
                origin: url.origin(),
                told: told_by(response),
            });
        }
        self.turns = self.turns.saturating_add(1);
        if self.marks[Mark::RedirectStart as usize] < 0.0 {
            let start = self.marks[Mark::Worker as usize].max(0.0);
            self.marks[Mark::RedirectStart as usize] = start;
        }
        self.set(Mark::RedirectEnd, end.unwrap_or_else(Instant::now));
        self.marks[Mark::Fetch as usize] = self.marks[Mark::RedirectEnd as usize];
    }

    /// Notes what the server returned at last.
    pub fn answer(&mut self, response: &Response) {
        let start = self.marks[Mark::Fetch as usize];
        for mark in [
            Mark::LookupStart,
            Mark::LookupEnd,
            Mark::ConnectStart,
            Mark::ConnectEnd,
            Mark::Request,
        ] {
            self.marks[mark as usize] = start;
        }
        self.status = response.status;
        let all = |name| {
            let mut values = response.all(name);
            let first = values.next().unwrap_or_default().to_owned();
            values.fold(first, |all, one| all + "," + one).into()
        };
        self.kind = all("content-type");
        self.coding = all("content-encoding");
        self.server = all("server-timing");
        let Some(trip) = &response.trip else {
            if response.is_served {
                self.set(Mark::Final, Instant::now());
            }
            return;
        };
        self.source = trip.source;
        if let Some((from, to)) = trip.lookup {
            self.set(Mark::LookupStart, from);
            self.set(Mark::LookupEnd, to);
        }
        if let Some((from, to)) = trip.connect {
            self.set(Mark::ConnectStart, from);
            self.set(Mark::ConnectEnd, to);
        }
        if trip.is_encrypted {
            self.marks[Mark::Secure as usize] = start;
        }
        if let Some(at) = trip.secure {
            self.set(Mark::Secure, at);
        }
        self.set(Mark::Request, trip.sent);
        if trip.source == Source::Kept {
            return self.set(Mark::Interim, trip.answered);
        }
        self.protocol = trip.protocol;
        self.set(Mark::Final, trip.answered);
        if let Some(at) = trip.interim {
            self.set(Mark::Interim, at);
        }
    }

    /// Notes the end of a response with a body of a size. Nothing about it came
    /// later than that.
    pub fn end(&mut self, ending: Ending, decoded: u64) {
        (self.encoded, self.decoded) = (ending.encoded, decoded);
        self.set(Mark::End, ending.at.unwrap_or_else(Instant::now));
        let latest = self.marks.iter().copied().fold(0.0, f64::max);
        self.marks[Mark::End as usize] = latest;
    }

    /// Notes that no response came or that it broke off.
    pub fn fail(&mut self, has_begun: bool) {
        self.is_secret |= !has_begun;
        self.is_veiled = true;
        self.set(Mark::End, Instant::now());
    }

    /// Returns the type of what came, in the few words all browsers know.
    fn kind(&self) -> String {
        let kind = Mime::from_headers(std::iter::once(&*self.kind));
        kind.filter(|_| !self.is_veiled)
            .map(plain_kind)
            .unwrap_or_default()
    }

    /// Returns how the body was packed, by one of the names that are known.
    fn coding(&self) -> &'static str {
        const KNOWN: [&str; 6] = ["gzip", "br", "zstd", "deflate", "dcb", "dcz"];
        let text = self.coding.trim();
        if text.is_empty() || self.is_veiled {
            return "";
        }
        if text.contains(',') {
            return "multiple";
        }
        let mut known = KNOWN.iter().filter(|name| name.eq_ignore_ascii_case(text));
        known.next().copied().unwrap_or("@unknown")
    }

    /// Returns the bytes that came over the network, as far as is told.
    fn transferred(&self) -> u64 {
        match self.source {
            Source::Server => self.encoded + HEAD_BYTES,
            Source::Checked => HEAD_BYTES,
            Source::Kept => 0,
        }
    }
}

/// Returns the name of a type that says no more than what browsers do with
/// it, or nothing if that is not much.
fn plain_kind(kind: Mime) -> String {
    const STRANGE_TEXTS: &str = " calendar x-calendar x-vcalendar vcalendar vcard x-vcard directory \
         ldif qif x-qif x-csv x-vcf rtf comma-separated-values csv tab-separated-values tsv ofx \
         vnd.sun.j2me.app-descriptor x-ms-iqy x-ms-odc x-ms-rqy x-ms-contact ";
    const IMAGES: &str = " svg+xml png apng jpeg jpg pjpeg gif webp avif bmp x-icon \
         vnd.microsoft.icon x-xbitmap x-png ";
    const SOUNDS: &str = " mpeg mp3 x-mp3 ogg wav x-wav webm mp4 aac flac x-m4a mpegurl \
         x-mpegurl 3gpp ";
    const VIDEOS: &str = " mp4 webm ogg x-m4v x-matroska 3gpp ";
    const OTHERS: &str = " ogg x-mpegurl vnd.apple.mpegurl ";
    if kind.is_script() {
        return "text/javascript".to_owned();
    }
    if kind.is_json() {
        return "application/json".to_owned();
    }
    let (first, second) = kind.essence.split_once('/').unwrap_or_default();
    let has = |list: &str| list.contains(&format!(" {second} "));
    let is_known = match first {
        _ if second == "xml" || first == "application" && second.ends_with("+xml") => {
            return "application/xml".to_owned();
        }
        "text" => !has(STRANGE_TEXTS),
        "image" => has(IMAGES),
        "audio" => has(SOUNDS),
        "video" => has(VIDEOS),
        "application" => has(OTHERS),
        "multipart" | "message" => true,
        _ => false,
    };
    if is_known {
        kind.essence
    } else {
        String::new()
    }
}

/// How a window came to its document.
#[derive(Debug)]
struct Arrival {
    /// The kind of visit.
    kind: &'static str,
    /// When the document before was told that it is left and when that was
    /// over, if programs may know.
    unload: Option<(f64, f64)>,
}

/// A record in the timeline of a global object.
pub struct Kept {
    /// What happened.
    record: Box<Record>,
    /// The milliseconds from the start of the timeline to that of the record.
    from: f64,
    /// Whether programs are told fine times.
    is_fine: bool,
    /// More about it if it led to the document.
    arrival: Option<Arrival>,
    /// The object that stands for it, once a program wanted one.
    object: Cell<Option<Obj>>,
}

unsafe impl Trace for Kept {
    fn trace(&self, marker: &mut Marker) {
        self.object.trace(marker);
    }
}

impl Kept {
    /// Puts a record into the time of a global object.
    fn new(scope: &Scope, record: Box<Record>) -> Kept {
        let start = clock::shown(record.start);
        let passed = start.saturating_duration_since(scope.started.get());
        Kept {
            from: passed.as_secs_f64() * 1e3,
            is_fine: scope.is_isolated.get(),
            record,
            arrival: None,
            object: Cell::new(None),
        }
    }

    /// Returns when something happened, or 0 if it did not. What led to a
    /// document began a moment after the visit did, so that is never 0.
    fn time(&self, mark: Mark) -> f64 {
        let least = match (&self.arrival, mark) {
            (None, _) | (_, Mark::End) => 0.0,
            _ => 1.0 / steps(self.is_fine),
        };
        let passed = self.record.get(mark);
        passed.map_or(0.0, |passed| {
            coarse(self.from + passed, self.is_fine).max(least)
        })
    }

    /// Returns when the response began.
    fn answered(&self) -> f64 {
        let first = [Mark::Interim, Mark::Final];
        let first = first
            .into_iter()
            .find(|mark| self.record.get(*mark).is_some());
        self.time(first.unwrap_or(Mark::Request))
    }

    /// Returns the name.
    pub fn name(&self) -> &str {
        &self.record.name
    }

    /// Returns the kind of entry.
    pub fn kind(&self) -> &'static str {
        match self.arrival {
            Some(_) => "navigation",
            None => "resource",
        }
    }

    /// Returns when it began.
    pub fn start(&self) -> f64 {
        match self.arrival {
            Some(_) => 0.0,
            None => coarse(self.from, self.is_fine),
        }
    }

    /// Returns how long it took.
    pub fn duration(&self, web: &Web) -> f64 {
        match self.arrival {
            Some(_) => web.moment(Moment::LoadEnd),
            None => self.time(Mark::End) - self.start(),
        }
    }

    /// Returns the object that stands for it.
    pub fn object(self: &Rc<Kept>, web: &Web) -> Obj {
        if let Some(object) = self.object.get() {
            return object;
        }
        let interface = Interface::named(match self.arrival {
            Some(_) => "PerformanceNavigationTiming",
            None => "PerformanceResourceTiming",
        });
        let object = web.new_platform(interface, Shown(Rc::clone(self)));
        self.object.set(Some(object));
        object
    }
}

/// The data of an object that stands for a record.
struct Shown(Rc<Kept>);

unsafe impl Trace for Shown {
    fn trace(&self, marker: &mut Marker) {
        self.0.trace(marker);
    }
}

/// Returns the record an object stands for, if it does for one.
pub fn kept_of(object: &Obj) -> Option<&Rc<Kept>> {
    data::<Shown>(object).map(|shown| &shown.0)
}

/// Returns how many times programs can tell apart in a millisecond.
fn steps(is_fine: bool) -> f64 {
    if is_fine { 200.0 } else { 10.0 }
}

/// Returns a time as exact as programs are told.
fn coarse(time: f64, is_fine: bool) -> f64 {
    let steps = steps(is_fine);
    (time * steps).floor() / steps
}

/// The records of a global object.
pub struct Records {
    /// Those programs can ask for, by the time they began.
    kept: RefCell<Vec<Rc<Kept>>>,
    /// Those that wait for room.
    late: RefCell<Vec<Rc<Kept>>>,
    /// How many are kept.
    limit: Cell<u32>,
    /// How many were lost.
    lost: Cell<u32>,
    /// How the window came to its document.
    arrival: RefCell<Option<Rc<Kept>>>,
    /// What the document around is told once this one is complete.
    owed: Cell<Option<Box<Record>>>,
}

impl Default for Records {
    fn default() -> Records {
        Records {
            kept: RefCell::default(),
            late: RefCell::default(),
            limit: Cell::new(USUAL_LIMIT),
            lost: Cell::new(0),
            arrival: RefCell::default(),
            owed: Cell::default(),
        }
    }
}

unsafe impl Trace for Records {
    fn trace(&self, marker: &mut Marker) {
        for list in [&self.kept, &self.late] {
            list.borrow().iter().for_each(|own| own.trace(marker));
        }
        if let Some(own) = &*self.arrival.borrow() {
            own.trace(marker);
        }
    }
}

impl Records {
    /// Returns those programs can ask for.
    pub fn all(&self) -> Vec<Rc<Kept>> {
        self.kept.borrow().clone()
    }

    /// Returns how many programs could never ask for, with those that wait for
    /// room there is not.
    pub fn lost(&self) -> u32 {
        self.lost.get() + self.late.borrow().len() as u32
    }

    /// Reports whether there is room for another one.
    fn has_room(&self) -> bool {
        self.kept.borrow().len() < self.limit.get() as usize
    }

    /// Keeps a record in its place.
    fn keep(&self, made: Rc<Kept>) {
        let mut kept = self.kept.borrow_mut();
        let place = kept.partition_point(|known| known.from <= made.from);
        kept.insert(place, made);
    }
}

/// How a visit of a window began.
#[derive(Clone, Copy, Debug)]
pub struct Departure {
    /// When, by the clock of the system.
    pub start: Instant,
    /// The name of the frame element that wanted it, or nothing if something
    /// else did.
    pub owner: &'static str,
    /// Whether the browser itself asked for it, as for an address the user typed.
    pub is_typed: bool,
}

impl Departure {
    /// Begins one now.
    pub fn now() -> Departure {
        Departure {
            start: Instant::now(),
            owner: "",
            is_typed: false,
        }
    }
}

impl Web {
    /// Returns the global object that made a request, if it is still there.
    fn asker_of(&self, (place, client): Asker) -> Option<Obj> {
        let globals = self.roots.globals.borrow();
        let mut globals = globals.iter().copied();
        globals.find(|global| {
            let scope = self.scope_of(*global);
            scope.is_some_and(|scope| match &scope.window {
                Some(window) => window.place.id == place && scope.visitor.get() == client,
                None => true,
            })
        })
    }

    /// Adds the record of a request to the timeline of the global object that
    /// made it.
    pub fn note_request(&self, asker: Asker, record: Box<Record>) {
        if let Some(global) = self.asker_of(asker) {
            self.note_record(global, record);
        }
    }

    /// Adds a record to the timeline of a global object and tells those who
    /// watch.
    pub fn note_record(&self, global: Obj, record: Box<Record>) {
        let Some(scope) = self.scope_of(global) else {
            return;
        };
        let records = &scope.timeline.records;
        let made = Rc::new(Kept::new(scope, record));
        crate::timing::tell(self, scope, &Entry::Kept(Rc::clone(&made)));
        let is_full = !records.late.borrow().is_empty();
        if !is_full && records.has_room() {
            return records.keep(made);
        }
        records.late.borrow_mut().push(made);
        if !is_full {
            self.queue_task(vec![global.erase()], |web, held| {
                let global: Obj = unsafe { gc::Gc::from_ptr(held[0].as_ptr().cast()) };
                web.make_room(global);
            });
        }
    }

    /// Tells programs that there is no room for more records and keeps those
    /// that wait if there is some then.
    fn make_room(&self, global: Obj) {
        let Some(scope) = self.scope_of(global) else {
            return;
        };
        let records = &scope.timeline.records;
        loop {
            let before = records.late.borrow().len();
            if before == 0 {
                return;
            }
            let hears = |kept: &Obj| {
                let head = crate::object::head(kept);
                let listeners = head.and_then(|head| Some(!head.listeners()?.is_empty()));
                listeners.unwrap_or(false)
            };
            if !records.has_room()
                && let Some(kept) = crate::object::head(&global)
                    .and_then(|head| head.kept("performance"))
                    .and_then(|kept| kept.as_object())
                    .filter(hears)
            {
                self.in_realm(scope.realm(), || {
                    crate::event::fire(self, kept, "resourcetimingbufferfull", 0);
                });
            }
            while records.has_room() && !records.late.borrow().is_empty() {
                let next = records.late.borrow_mut().remove(0);
                records.keep(next);
            }
            let left = records.late.borrow().len();
            if left >= before {
                records.lost.set(records.lost.get() + left as u32);
                return records.late.borrow_mut().clear();
            }
        }
    }

    /// Returns the record of how the current window came to its document.
    pub fn arrival(&self) -> Option<Rc<Kept>> {
        let scope = self.scope();
        scope.window.as_ref()?;
        let mut arrival = scope.timeline.records.arrival.borrow_mut();
        let made = arrival.get_or_insert_with(|| {
            let info = crate::document::info(scope.document());
            let name = info.map(|info| info.url.borrow().to_string());
            let passed = self.moment(Moment::Interactive);
            let record = Record::unasked(name.unwrap_or_default(), 0, passed);
            Rc::new(Kept {
                record: Box::new(record),
                from: 0.0,
                is_fine: scope.is_isolated.get(),
                arrival: Some(Arrival {
                    kind: "navigate",
                    unload: None,
                }),
                object: Cell::new(None),
            })
        });
        Some(Rc::clone(made))
    }

    /// Lets the time of a window begin with the visit that led to its
    /// document, and notes how that went. `left` is when the document before
    /// was told that it is left, if it is of the same origin.
    pub fn note_arrival(
        &self,
        global: Obj,
        departure: Departure,
        response: &mut Response,
        kind: &'static str,
        left: Option<(Instant, Instant)>,
    ) {
        let Some(scope) = self.scope_of(global) else {
            return;
        };
        scope.begin_at(clock::shown(departure.start));
        let passed = departure.start.elapsed().as_secs_f64() * 1e3;
        let mut record = response.record.take().unwrap_or_else(|| {
            let url = response.url.to_string();
            Box::new(Record::unasked(url, response.body.len(), passed))
        });
        let info = crate::document::info(scope.document());
        if let Some(info) = info {
            record.name = info.url.borrow().to_string();
        }
        let origin = response.url.origin();
        let is_through = record.hops.iter().any(|hop| hop.origin != origin);
        let asker = if record.is_quiet {
            "null"
        } else {
            origin.as_str()
        };
        if is_through && !record.hops.iter().all(|hop| tells(&hop.told, asker)) {
            record.turns = 0;
            record.marks[Mark::RedirectStart as usize] = -1.0;
            record.marks[Mark::RedirectEnd as usize] = -1.0;
        }
        (record.is_secret, record.is_veiled) = (false, false);
        let since = |at: Instant| {
            let passed = at.saturating_duration_since(departure.start);
            coarse(passed.as_secs_f64() * 1e3, scope.is_isolated.get())
        };
        let left = left.filter(|_| !is_through);
        let mut made = Kept::new(scope, record);
        made.arrival = Some(Arrival {
            kind,
            unload: left.map(|(from, to)| (since(from), since(to))),
        });
        let made = Rc::new(made);
        let records = &scope.timeline.records;
        *records.arrival.borrow_mut() = Some(made);
    }

    /// Tells the document around a frame element how loading the frame went, or
    /// notes that to be told once that is complete, if programs there may only
    /// know how long all of it took. `url` is what was asked for.
    pub fn note_frame(
        &self,
        parent: Obj,
        departure: Departure,
        url: &Url,
        response: Option<&Response>,
    ) -> Option<Box<Record>> {
        let record = match response {
            Some(response) => response.record.clone(),
            None => Record::lost(url, departure.owner, departure.start),
        };
        let mut record = record.filter(|record| record.name.starts_with("http"))?;
        record.initiator = departure.owner;
        if record.is_secret {
            record.marks[Mark::Worker as usize] = -1.0;
            return Some(record);
        }
        self.note_record(parent, record);
        None
    }

    /// Notes what the document around the frame of a window is told once this
    /// one is complete.
    pub fn owe_record(&self, global: Obj, record: Option<Box<Record>>) {
        if let Some(scope) = self.scope_of(global) {
            scope.timeline.records.owed.set(record);
        }
    }

    /// Tells the document around the frame of a window that this one is
    /// complete, if it waits for that.
    pub fn pay_record(&self, global: Obj) {
        let owed = self.scope_of(global);
        let owed = owed.and_then(|scope| scope.timeline.records.owed.take());
        if let (Some(record), Some(parent)) = (owed, self.parent_of(global)) {
            self.note_late(parent, record);
        }
    }

    /// Adds a record that ends now to the timeline of a global object.
    pub fn note_late(&self, global: Obj, mut record: Box<Record>) {
        record.set(Mark::End, Instant::now());
        self.note_record(global, record);
    }
}

/// The data of a `PerformanceServerTiming`.
#[derive(Debug, Default, PartialEq)]
struct ServerData {
    /// The name.
    name: String,
    /// How long it took.
    duration: f64,
    /// What it was.
    description: String,
}

unsafe impl Trace for ServerData {
    fn trace(&self, _: &mut Marker) {}
}

/// Takes blanks and then a word from the start of a text.
fn take_word<'t>(text: &mut &'t str) -> &'t str {
    let start = text.trim_start_matches([' ', '\t']);
    let end = start.find(|c| !crate::mime::is_token(c));
    let (word, rest) = start.split_at(end.unwrap_or(start.len()));
    *text = rest;
    word
}

/// Takes blanks and then a text in quotes from the start of a text, if there
/// is one that ends.
fn take_quoted(text: &mut &str) -> Option<String> {
    let start = text.trim_start_matches([' ', '\t']).strip_prefix('"')?;
    let mut made = String::new();
    let mut letters = start.char_indices();
    while let Some((at, letter)) = letters.next() {
        match letter {
            '"' => {
                *text = &start[at + 1..];
                return Some(made);
            }
            '\\' => made.push(letters.next()?.1),
            _ => made.push(letter),
        }
    }
    None
}

/// Passes by everything before one of some letters. Returns whether that is
/// the first of them, which is passed by too.
fn skip_to(text: &mut &str, ends: &[char]) -> bool {
    let at = text.find(ends).unwrap_or(text.len());
    let rest = &text[at..];
    let is_first = rest.starts_with(ends[0]);
    *text = if is_first { &rest[1..] } else { rest };
    is_first
}

/// Reads what a server says it did.
fn read_server(text: &str) -> Vec<ServerData> {
    let mut made = Vec::new();
    let mut rest = text;
    loop {
        let name = take_word(&mut rest);
        if name.is_empty() {
            return made;
        }
        let (mut duration, mut description) = (None, None);
        while skip_to(&mut rest, &[';', ',']) {
            let key = take_word(&mut rest);
            if key.is_empty() {
                break;
            }
            rest = rest.trim_start_matches([' ', '\t']);
            let mut value = String::new();
            if let Some(after) = rest.strip_prefix('=') {
                rest = after;
                value = take_quoted(&mut rest).unwrap_or_else(|| take_word(&mut rest).to_owned());
            }
            if key.eq_ignore_ascii_case("dur") {
                duration.get_or_insert(value);
            } else if key.eq_ignore_ascii_case("desc") {
                description.get_or_insert(value);
            }
        }
        let is_digit = |c: char| c.is_ascii_digit() || "+-.eE".contains(c);
        let duration = duration.filter(|text| text.chars().all(is_digit));
        made.push(ServerData {
            name: name.to_owned(),
            duration: duration.map_or(0.0, |text| text.parse().unwrap_or(0.0)),
            description: description.unwrap_or_default(),
        });
        if !skip_to(&mut rest, &[',']) {
            return made;
        }
    }
}

/// Returns the record an entry stands for.
fn own(this: &Obj) -> &Kept {
    kept_of(this).expect("the interface was checked")
}

/// Returns when something happened to what an entry stands for.
fn at(this: Obj, mark: Mark) -> Result {
    Ok(own(&this).time(mark).into())
}

/// Returns a size of what an entry stands for, if programs may know it.
fn size(this: Obj, read: fn(&Record) -> u64) -> Result {
    let record = &own(&this).record;
    let size = if record.is_secret { 0 } else { read(record) };
    Ok((size as f64).into())
}

/// Returns how the current window came to its document.
fn arrived(this: &Obj) -> &Arrival {
    let arrival = own(this).arrival.as_ref();
    arrival.expect("the interface was checked")
}

/// Returns what the server says it did for what an entry stands for.
fn server_timing(web: &Web, this: Obj, _: &[Value]) -> Result {
    web.kept(this, "serverTiming", || {
        let record = &own(&this).record;
        let text = if record.is_secret { "" } else { &record.server };
        let interface = Interface::named("PerformanceServerTiming");
        let made = read_server(text).into_iter();
        let made: Vec<Value> = made
            .map(|made| web.new_platform(interface, made).into())
            .collect();
        let list = web.new_array(&made);
        web.freeze(list);
        Ok(list)
    })
}

/// Returns the data of a `PerformanceServerTiming`.
fn server(this: &Obj) -> &ServerData {
    data::<ServerData>(this).expect("the interface was checked")
}

impl Web {
    /// Returns when the document before the one of the current window was told
    /// that it is left and when that was over, or 0.
    pub fn unloaded(&self) -> (f64, f64) {
        let arrival = self.arrival();
        let unload = arrival.and_then(|own| own.arrival.as_ref()?.unload);
        unload.unwrap_or_default()
    }

    /// Returns a time of the old `performance.timing` that comes from how the
    /// current window came to its document, by its name.
    pub fn arrived_at(&self, name: &str) -> f64 {
        let Some(own) = self.arrival() else {
            return 0.0;
        };
        match name {
            "redirectStart" => own.time(Mark::RedirectStart),
            "redirectEnd" => own.time(Mark::RedirectEnd),
            "fetchStart" => own.time(Mark::Fetch),
            "domainLookupStart" => own.time(Mark::LookupStart),
            "domainLookupEnd" => own.time(Mark::LookupEnd),
            "connectStart" => own.time(Mark::ConnectStart),
            "connectEnd" => own.time(Mark::ConnectEnd),
            "secureConnectionStart" => own.time(Mark::Secure),
            "requestStart" => own.time(Mark::Request),
            "responseStart" => own.answered(),
            _ => own.time(Mark::End),
        }
    }

    /// Returns the number of the kind of visit that led to the document of the
    /// current window, and how often a server named another address.
    pub fn visit_kind(&self) -> (u32, u32) {
        let Some(own) = self.arrival() else {
            return (0, 0);
        };
        let kind = match own.arrival.as_ref().map(|own| own.kind) {
            Some("reload") => 1,
            Some("back_forward") => 2,
            _ => 0,
        };
        (kind, own.record.turns.into())
    }
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "Performance",
        &[
            call("clearResourceTimings", |web, _, _| {
                web.scope().timeline.records.kept.borrow_mut().clear();
                Ok(Value::UNDEFINED)
            }),
            call("setResourceTimingBufferSize", |web, _, args| {
                let limit = args[0].as_number().unwrap_or(0.0) as u32;
                web.scope().timeline.records.limit.set(limit);
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
    (
        "PerformanceResourceTiming",
        &[
            call("initiatorType", |web, this, _| {
                Ok(web.text(own(&this).record.initiator))
            }),
            call("deliveryType", |web, this, _| {
                let record = &own(&this).record;
                let is_kept = record.source != Source::Server && !record.is_secret;
                Ok(web.text(if is_kept { "cache" } else { "" }))
            }),
            call("nextHopProtocol", |web, this, _| {
                let record = &own(&this).record;
                Ok(web.text(if record.is_secret {
                    ""
                } else {
                    record.protocol
                }))
            }),
            call("workerStart", |_, this, _| at(this, Mark::Worker)),
            call("redirectStart", |_, this, _| at(this, Mark::RedirectStart)),
            call("redirectEnd", |_, this, _| at(this, Mark::RedirectEnd)),
            call("fetchStart", |_, this, _| at(this, Mark::Fetch)),
            call("domainLookupStart", |_, this, _| {
                at(this, Mark::LookupStart)
            }),
            call("domainLookupEnd", |_, this, _| at(this, Mark::LookupEnd)),
            call("connectStart", |_, this, _| at(this, Mark::ConnectStart)),
            call("connectEnd", |_, this, _| at(this, Mark::ConnectEnd)),
            call("secureConnectionStart", |_, this, _| at(this, Mark::Secure)),
            call("requestStart", |_, this, _| at(this, Mark::Request)),
            call("finalResponseHeadersStart", |_, this, _| {
                at(this, Mark::Final)
            }),
            call("firstInterimResponseStart", |_, this, _| {
                at(this, Mark::Interim)
            }),
            call("responseStart", |_, this, _| {
                Ok(own(&this).answered().into())
            }),
            call("responseEnd", |_, this, _| at(this, Mark::End)),
            call("workerRouterEvaluationStart", |_, _, _| Ok(Value::ZERO)),
            call("workerCacheLookupStart", |_, _, _| Ok(Value::ZERO)),
            call("workerMatchedSourceType", |web, _, _| Ok(web.text(""))),
            call("workerFinalSourceType", |web, _, _| Ok(web.text(""))),
            call("transferSize", |_, this, _| size(this, Record::transferred)),
            call("encodedBodySize", |_, this, _| {
                size(this, |record| record.encoded)
            }),
            call("decodedBodySize", |_, this, _| {
                size(this, |record| record.decoded)
            }),
            call("responseStatus", |_, this, _| {
                let record = &own(&this).record;
                let is_told = !record.is_veiled;
                Ok(u32::from(if is_told { record.status } else { 0 }).into())
            }),
            call("renderBlockingStatus", |web, this, _| {
                Ok(web.text(match own(&this).record.is_blocking {
                    true => "blocking",
                    false => "non-blocking",
                }))
            }),
            call("contentType", |web, this, _| {
                Ok(web.text(&own(&this).record.kind()))
            }),
            call("contentEncoding", |web, this, _| {
                Ok(web.text(own(&this).record.coding()))
            }),
            call("serverTiming", server_timing),
            call("toJSON", to_json),
        ],
    ),
    (
        "PerformanceNavigationTiming",
        &[
            call("unloadEventStart", |_, this, _| {
                Ok(arrived(&this).unload.unwrap_or_default().0.into())
            }),
            call("unloadEventEnd", |_, this, _| {
                Ok(arrived(&this).unload.unwrap_or_default().1.into())
            }),
            call("domInteractive", |web, _, _| {
                Ok(web.moment(Moment::Interactive).into())
            }),
            call("domContentLoadedEventStart", |web, _, _| {
                Ok(web.moment(Moment::ReadStart).into())
            }),
            call("domContentLoadedEventEnd", |web, _, _| {
                Ok(web.moment(Moment::ReadEnd).into())
            }),
            call("domComplete", |web, _, _| {
                Ok(web.moment(Moment::Complete).into())
            }),
            call("loadEventStart", |web, _, _| {
                Ok(web.moment(Moment::LoadStart).into())
            }),
            call("loadEventEnd", |web, _, _| {
                Ok(web.moment(Moment::LoadEnd).into())
            }),
            call("type", |web, this, _| Ok(web.text(arrived(&this).kind))),
            call("redirectCount", |_, this, _| {
                Ok(u32::from(own(&this).record.turns).into())
            }),
            call("activationStart", |_, _, _| Ok(Value::ZERO)),
            call("criticalCHRestart", |_, _, _| Ok(Value::ZERO)),
            call("notRestoredReasons", |_, _, _| Ok(Value::NULL)),
            call("confidence", |_, _, _| Ok(Value::NULL)),
            call("toJSON", to_json),
        ],
    ),
    (
        "PerformanceServerTiming",
        &[
            call("name", |web, this, _| Ok(web.text(&server(&this).name))),
            call("duration", |_, this, _| Ok(server(&this).duration.into())),
            call("description", |web, this, _| {
                Ok(web.text(&server(&this).description))
            }),
            call("toJSON", to_json),
        ],
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns what is read from a header in short.
    fn read(text: &str) -> String {
        let made = read_server(text).into_iter();
        let made = made.map(|own| format!("{}/{}/{}", own.name, own.duration, own.description));
        made.collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn server_timing_is_read_as_chrome_does() {
        for (text, wanted) in [
            ("", ""),
            ("a", "a/0/"),
            ("a;dur=1;dur=2", "a/1/"),
            ("a;desc=\"x\\\"y\"", "a/0/x\"y"),
            ("a b", "a/0/"),
            (";a", ""),
            ("a, b;dur=3", "a/0/ b/3/"),
            ("a;dur=\"4\"", "a/4/"),
            ("a ; desc = z ", "a/0/z"),
            ("a;desc=x y", "a/0/x"),
            ("a;DUR=5", "a/5/"),
            ("a;dur=1.5e1;desc", "a/15/"),
            ("\"a\"", ""),
            ("a;dur=-1", "a/-1/"),
            ("a;dur=+2", "a/2/"),
            ("a;dur=5ms", "a/0/"),
            ("a;dur=inf", "a/0/"),
            ("a;=;dur=6", "a/0/"),
            ("a;foo=\",\";dur=7", "a/7/"),
            ("a=1;dur=8", "a/8/"),
            ("a;desc=\"b", "a/0/"),
        ] {
            assert_eq!(read(text), wanted, "{text}");
        }
    }

    #[test]
    fn types_are_told_in_few_words() {
        for (text, wanted) in [
            ("TEXT/HTML;charset=utf-8", "text/html"),
            ("text/csv", ""),
            ("text/json", "application/json"),
            ("foo/bar+json", "application/json"),
            ("foo/bar+xml", ""),
            ("application/rss+xml", "application/xml"),
            ("image/svg+xml", "image/svg+xml"),
            ("text/xml", "application/xml"),
            ("application/x-javascript", "text/javascript"),
            ("image/tiff", ""),
            ("video/mp4", "video/mp4"),
            ("application/octet-stream", ""),
            ("nonsense", ""),
        ] {
            let kind = Mime::parse(text).map(plain_kind).unwrap_or_default();
            assert_eq!(kind, wanted, "{text}");
        }
    }
}
