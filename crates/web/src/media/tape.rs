//! Records beside the page: takes pictures and sound as they come, encodes them
//! and hands over the bytes of a file.

use super::Note;
use super::speaker::{EARS, mixed};
use crate::pixels::resized;
use crate::shared::Mailbox;
use audio::graph::remote::Queue;
use audio::opus::encode::Settings as OpusSettings;
use audio::opus::pieces::{Packet as OpusPacket, Pieces};
use audio::resample::Resampler;
use media::write::{Container, Plan, Writer};
use media::{Codec, Content, Packet, Track};
use paint::Surface;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};
use video::encode::{self, Encode, Kind, Order, Rate, Settings};
use video::{Frame, Layout, Meaning, Plane, Samples};

/// How often sound is looked for.
const NAP: Duration = Duration::from_millis(10);
/// How far sound may lag behind before silence takes its place, in microseconds.
const MOST_LAG: i64 = 300_000;
/// How far it lags behind after that.
const LAG: i64 = 100_000;
/// The number of the track with pictures.
const PICTURES: u32 = 1;
/// The number of the track with sound.
const SOUND: u32 = 2;
/// How many pictures there are from one key frame to the next if nothing else is
/// said.
const KEY_EVERY: u32 = 100;
/// The bits in a second Opus can have.
const OPUS_BITS: (u32, u32) = (6000, 510_000);
/// The fewest bits in a second for pictures.
const LEAST_BITS: u32 = 10_000;
/// The rate of Opus.
const OPUS_RATE: u32 = 48_000;
/// The colours of the pictures that are encoded.
const COLORS: Meaning = Meaning {
    primaries: 6,
    transfer: 6,
    matrix: 6,
    is_full: false,
};

/// How much time was recorded.
#[derive(Clone, Copy, Debug)]
pub struct Clock {
    /// When it began, had there been no pauses.
    origin: Instant,
    /// The time at which it stands, if it does.
    stopped: Option<i64>,
}

impl Clock {
    /// Starts one.
    pub fn new() -> Clock {
        Clock {
            origin: Instant::now(),
            stopped: None,
        }
    }

    /// Returns the time in microseconds.
    pub fn now(&self) -> i64 {
        let passed = || self.origin.elapsed().as_micros() as i64;
        self.stopped.unwrap_or_else(passed)
    }

    /// Returns one that stands from now on, or that goes on.
    pub fn turned(&self, is_stopped: bool) -> Clock {
        let now = self.now();
        let passed = Duration::from_micros(now.max(0) as u64);
        Clock {
            origin: Instant::now().checked_sub(passed).unwrap_or(self.origin),
            stopped: is_stopped.then_some(now),
        }
    }
}

/// When pictures have to be key frames.
#[derive(Clone, Copy, Debug)]
pub enum Keys {
    /// After so many pictures.
    Count(u32),
    /// After so many microseconds.
    Time(i64),
}

impl Default for Keys {
    fn default() -> Keys {
        Keys::Count(KEY_EVERY)
    }
}

/// How pictures are recorded.
#[derive(Clone, Copy, Debug)]
pub struct PicturePlan {
    /// The format.
    pub kind: Kind,
    /// The profile, in the numbers of the format.
    pub profile: u8,
    /// Whether packets of H.264 have the parameter sets inside.
    pub has_sets: bool,
    /// Bits in a second.
    pub bits: u32,
    /// When there are key frames.
    pub keys: Keys,
}

impl PicturePlan {
    /// Makes an encoder for pictures of a size, if there is one.
    pub fn encoder(&self, (width, height): (u32, u32)) -> Option<Box<dyn Encode>> {
        let settings = Settings {
            width,
            height,
            frames: 0.0,
            rate: Rate::Varied(self.bits.max(LEAST_BITS).into()),
            profile: self.profile,
            level: 0,
            depth: 8,
            layers: 1,
            is_live: true,
        };
        encode::encoder(self.kind, &settings)
    }
}

/// How sound is recorded.
#[derive(Clone)]
pub struct SoundPlan {
    /// Where it comes from.
    pub queue: Queue,
    /// Whether samples are kept as they are, instead of encoding them with Opus.
    pub is_plain: bool,
    /// Samples in a second of those that are kept as they are.
    pub rate: u32,
    /// Bits in a second.
    pub bits: u32,
    /// Whether packets may differ in size.
    pub varies: bool,
}

/// How a file is recorded.
#[derive(Clone)]
pub struct TapePlan {
    /// The kind of the file.
    pub container: Container,
    /// How pictures are recorded, if there are any.
    pub pictures: Option<PicturePlan>,
    /// How sound is recorded, if there is any.
    pub sound: Option<SoundPlan>,
    /// How long pieces of the file are at least, if it is wanted in pieces.
    pub slice: Option<Duration>,
}

/// Something to do.
enum Work {
    /// Record a picture that is shown at some time.
    Picture(Arc<Surface>, i64),
    /// Follow another clock.
    Turn(Clock),
    /// Hand over what there is.
    Cut,
    /// End at a time.
    Stop(i64),
}

/// What a recording tells the page.
pub enum News {
    /// The file begins. H.264 tells its profile and level.
    Started(Option<[u8; 3]>),
    /// The next bytes.
    Data(Vec<u8>),
    /// The last bytes.
    Ended(Vec<u8>),
}

/// A recording that is under way.
pub struct Tape {
    /// Where it is told what to do.
    sender: Sender<Work>,
    /// How many pictures wait.
    waiting: Arc<AtomicUsize>,
}

impl Tape {
    /// Starts one that tells what happens under a number. Returns nothing if the
    /// system refuses.
    pub fn start(plan: TapePlan, clock: Clock, mailbox: Arc<Mailbox>, number: u32) -> Option<Tape> {
        let (sender, receiver) = channel();
        let waiting = Arc::new(AtomicUsize::new(0));
        let own = Arc::clone(&waiting);
        let thread = std::thread::Builder::new().name("record".to_owned());
        let run = move || {
            let tell = Box::new(move |news| {
                mailbox.put(crate::shared::Note::Media(Note::Recorded(number, news)));
            });
            Recording::new(plan, clock, tell).run(&receiver, &own);
        };
        thread.spawn(run).ok()?;
        Some(Tape { sender, waiting })
    }

    /// Returns how many pictures wait.
    pub fn waiting(&self) -> usize {
        self.waiting.load(Ordering::Relaxed)
    }

    /// Gives it something to do, unless it ended.
    fn send(&self, work: Work) {
        let _ = self.sender.send(work);
    }

    /// Records a picture that is shown at some time.
    pub fn show(&self, picture: Arc<Surface>, time: i64) {
        self.waiting.fetch_add(1, Ordering::Relaxed);
        self.send(Work::Picture(picture, time));
    }

    /// Follows another clock.
    pub fn turn(&self, clock: Clock) {
        self.send(Work::Turn(clock));
    }

    /// Hands over what there is.
    pub fn cut(&self) {
        self.send(Work::Cut);
    }

    /// Ends at a time.
    pub fn stop(&self, time: i64) {
        self.send(Work::Stop(time));
    }
}

/// Makes a plane of samples.
fn plane(samples: Vec<u8>, stride: usize) -> Plane {
    Plane {
        samples: Samples::Bytes(samples),
        stride,
    }
}

/// Turns pixels into brightness and colours. If the picture comes with one of how
/// opaque it is, its colours are as they are without that.
fn colors(surface: &Surface, is_apart: bool, time: i64) -> Frame {
    let (width, height) = (surface.width as usize, surface.height as usize);
    let (across, down) = (width.div_ceil(2), height.div_ceil(2));
    let mut light = Vec::with_capacity(width * height);
    let mut sums = vec![[0i32; 4]; across * down];
    for (y, row) in surface.pixels.chunks_exact(width.max(1)).enumerate() {
        let sums = &mut sums[y / 2 * across..][..across];
        for (x, pixel) in row.iter().enumerate() {
            let own = match is_apart {
                true => paint::unpremultiply(*pixel),
                false => *pixel,
            };
            let [red, green, blue, _] = own.map(i32::from);
            light.push((((66 * red + 129 * green + 25 * blue + 128) >> 8) + 16) as u8);
            let sum = &mut sums[x / 2];
            *sum = [sum[0] + red, sum[1] + green, sum[2] + blue, sum[3] + 1];
        }
    }
    let shade = |factors: [i32; 3]| {
        let own = sums.iter().map(|sum| {
            let own: i32 = factors.iter().zip(sum).map(|(own, sum)| own * sum).sum();
            let whole = 256 * sum[3].max(1);
            ((own + whole / 2).div_euclid(whole) + 128) as u8
        });
        plane(own.collect(), across)
    };
    Frame {
        width: surface.width,
        height: surface.height,
        depth: 8,
        layout: Layout::Half,
        meaning: COLORS,
        planes: vec![
            plane(light, width),
            shade([-38, -74, 112]),
            shade([112, -94, -18]),
        ],
        time,
    }
}

/// Makes a gray picture of how opaque pixels are.
fn opacity(surface: &Surface, time: i64) -> Frame {
    let across = surface.width.div_ceil(2) as usize;
    let gray = || {
        plane(
            vec![128; across * surface.height.div_ceil(2) as usize],
            across,
        )
    };
    let own = surface.pixels.iter().map(|own| own[3]).collect();
    Frame {
        width: surface.width,
        height: surface.height,
        depth: 8,
        layout: Layout::Half,
        meaning: COLORS,
        planes: vec![plane(own, surface.width as usize), gray(), gray()],
        time,
    }
}

/// Returns the parameter sets of an `avcC` box as units with their length in four
/// bytes in front.
fn sets(setup: &[u8]) -> Option<Vec<u8>> {
    let mut made = Vec::new();
    let mut rest = setup.get(5..)?;
    for mask in [31, 255] {
        let (count, mut more) = rest.split_first()?;
        for _ in 0..count & mask {
            let (size, after) = more.split_first_chunk::<2>()?;
            let size = usize::from(u16::from_be_bytes(*size));
            let (unit, after) = after.split_at_checked(size)?;
            made.extend((size as u32).to_be_bytes());
            made.extend(unit);
            more = after;
        }
        rest = more;
    }
    Some(made)
}

/// Makes a packet for a file.
fn packet(track: u32, time: i64, duration: i64, is_key: bool, data: Vec<u8>) -> Packet {
    let size = data.len();
    Packet {
        track,
        data: (data.into(), 0..size),
        time,
        order: time,
        duration,
        is_key,
        is_hidden: false,
        cut: (0, 0),
        alpha: None,
        setup: None,
    }
}

/// Encoders for pictures of a size.
struct Encoders {
    /// Encodes what they show.
    colors: Box<dyn Encode>,
    /// Encodes how opaque they are, if that is wanted.
    opacity: Option<Box<dyn Encode>>,
    /// The size.
    size: (u32, u32),
}

/// Encodes pictures.
struct Eye {
    /// How they are recorded.
    plan: PicturePlan,
    /// Whether all have the size of the first.
    is_fixed: bool,
    /// What encodes, once there was a picture.
    encoders: Option<Encoders>,
    /// Whether pictures come with others of how opaque they are, once there was
    /// one.
    has_alpha: Option<bool>,
    /// The time of the last key frame and how many pictures there were since.
    key: Option<(i64, u32)>,
}

impl Eye {
    /// Encodes a picture and adds its packets.
    fn show(&mut self, surface: Arc<Surface>, time: i64, out: &mut Vec<Packet>) {
        let can_hide = !self.is_fixed && matches!(self.plan.kind, Kind::Vp8 | Kind::Vp9);
        let see_through = || can_hide && surface.pixels.iter().any(|own| own[3] != 255);
        let has_alpha = *self.has_alpha.get_or_insert_with(see_through);
        let known = self.encoders.as_ref().map(|own| own.size);
        let surface = match known {
            Some((width, height))
                if self.is_fixed && (width, height) != (surface.width, surface.height) =>
            {
                Arc::new(resized(&surface, width, height, true))
            }
            _ => surface,
        };
        let size = (surface.width, surface.height);
        if known != Some(size) {
            self.flush(out);
            let Some(colors) = self.plan.encoder(size) else {
                return;
            };
            let opacity = has_alpha.then(|| self.plan.encoder(size)).flatten();
            self.encoders = Some(Encoders {
                colors,
                opacity,
                size,
            });
            self.key = None;
        }
        let Some(encoders) = &mut self.encoders else {
            return;
        };
        let is_key = self.key.is_none_or(|(since, count)| match self.plan.keys {
            Keys::Count(most) => count >= most.max(1),
            Keys::Time(most) => time - since >= most,
        });
        let order = Order {
            is_key,
            quantizer: None,
        };
        let mut made = Vec::new();
        if encoders
            .colors
            .encode(&colors(&surface, has_alpha, time), order, &mut made)
            .is_err()
        {
            return;
        }
        let mut more = Vec::new();
        if let Some(other) = &mut encoders.opacity {
            let _ = other.encode(&opacity(&surface, time), order, &mut more);
        }
        self.key = match self.key {
            Some((since, count)) if !is_key => Some((since, count + 1)),
            _ => Some((time, 1)),
        };
        self.pack(made, more, out);
    }

    /// Adds the packets that wait for others.
    fn flush(&mut self, out: &mut Vec<Packet>) {
        if let Some(encoders) = &mut self.encoders {
            let (mut made, mut more) = (Vec::new(), Vec::new());
            encoders.colors.flush(&mut made);
            if let Some(other) = &mut encoders.opacity {
                other.flush(&mut more);
            }
            self.pack(made, more, out);
        }
    }

    /// Adds encoded pictures, each with the one of how opaque it is.
    fn pack(&self, made: Vec<encode::Packet>, more: Vec<encode::Packet>, out: &mut Vec<Packet>) {
        let sets = match self.plan.has_sets {
            true => sets(&self.setup()).unwrap_or_default(),
            false => Vec::new(),
        };
        let mut more = more.into_iter();
        for own in made {
            let data = match own.is_key && !sets.is_empty() {
                true => [&sets[..], &own.data].concat(),
                false => own.data,
            };
            let mut made = packet(PICTURES, own.time, 0, own.is_key, data);
            made.alpha = more.next().map(|own| {
                let size = own.data.len();
                (own.data.into(), 0..size)
            });
            out.push(made);
        }
    }

    /// Returns what decoders have to know first.
    fn setup(&self) -> Vec<u8> {
        let encoder = self.encoders.as_ref();
        encoder.map_or_else(Vec::new, |own| own.colors.setup())
    }

    /// Describes the track, once there was a picture.
    fn track(&self) -> Option<Track> {
        let (width, height) = self.encoders.as_ref()?.size;
        Some(Track {
            id: PICTURES,
            codec: match self.plan.kind {
                Kind::Av1 => Codec::Av1,
                Kind::H264 => Codec::H264,
                Kind::Vp8 => Codec::Vp8,
                Kind::Vp9 => Codec::Vp9,
            },
            setup: self.setup(),
            content: Content::Video {
                width,
                height,
                turns: 0,
                meaning: COLORS,
            },
            language: "eng".to_owned(),
            label: String::new(),
            is_default: true,
            skip: 0,
            warmup: 0,
        })
    }
}

/// Encodes sound.
struct Ear {
    /// How it is recorded.
    plan: SoundPlan,
    /// Whether there are pictures too, which cannot wait for sound that never
    /// begins.
    has_pictures: bool,
    /// The settings of Opus.
    settings: OpusSettings,
    /// Encodes with Opus.
    pieces: Pieces,
    /// Changes the rate of what comes, with that rate.
    resampler: Option<(u32, Resampler)>,
    /// When the sound began in microseconds, once it did.
    start: Option<i64>,
    /// How many samples there were.
    count: u64,
}

impl Ear {
    /// Makes one.
    fn new(plan: SoundPlan, has_pictures: bool) -> Ear {
        let settings = OpusSettings {
            bits: Some(plan.bits.clamp(OPUS_BITS.0, OPUS_BITS.1)),
            varies: plan.varies,
            ..OpusSettings::new(OPUS_RATE, EARS)
        };
        Ear {
            pieces: Pieces::new(settings),
            settings,
            plan,
            has_pictures,
            resampler: None,
            start: None,
            count: 0,
        }
    }

    /// Returns the rate at which it is recorded.
    fn rate(&self) -> u32 {
        match self.plan.is_plain {
            true => self.plan.rate.max(1),
            false => OPUS_RATE,
        }
    }

    /// Returns up to when there was sound, in microseconds.
    fn end(&self) -> i64 {
        let passed = self.count as i64 * 1_000_000 / i64::from(self.rate());
        self.start.unwrap_or(0) + passed
    }

    /// Encodes samples of both channels.
    fn feed(&mut self, ears: &[Vec<f32>; EARS], out: &mut Vec<Packet>) {
        let count = ears[0].len();
        if count == 0 {
            return;
        }
        if self.plan.is_plain {
            let pairs = ears[0].iter().zip(&ears[1]);
            let bytes = pairs.flat_map(|(left, right)| [left.to_le_bytes(), right.to_le_bytes()]);
            let duration = count as i64 * 1_000_000 / i64::from(self.rate());
            let data = bytes.flatten().collect();
            out.push(packet(SOUND, self.end(), duration, true, data));
        } else {
            let mut made = Vec::new();
            self.pieces.push(ears, &mut made);
            self.pack(made, out);
        }
        self.count += count as u64;
    }

    /// Adds packets of Opus.
    fn pack(&self, made: Vec<OpusPacket>, out: &mut Vec<Packet>) {
        let micros = |samples: u64| (samples * 125 / 6) as i64;
        let start = self.start.unwrap_or(0) - micros(self.settings.skip() as u64);
        for own in made {
            let length = self.settings.samples as u64 - u64::from(own.excess);
            let time = start + micros(own.start);
            let mut made = packet(SOUND, time, micros(length), true, own.data);
            made.cut.1 = own.excess;
            out.push(made);
        }
    }

    /// Takes the sound that came until now.
    fn listen(&mut self, now: i64, out: &mut Vec<Packet>) {
        let (sounds, ahead) = self.plan.queue.take();
        for sound in sounds {
            if self.start.is_none() {
                self.start = Some(now + (ahead * 1e6) as i64);
            }
            let from = sound.rate;
            let mut ears = mixed(sound, 1.0);
            let rate = self.rate();
            if from != rate {
                if self.resampler.as_ref().is_none_or(|own| own.0 != from) {
                    self.resampler = Some((from, Resampler::new(from, rate, EARS)));
                }
                let input = std::mem::take(&mut ears);
                if let Some((_, resampler)) = &mut self.resampler {
                    resampler.push(&input, &mut ears);
                }
            }
            self.feed(&ears, out);
        }
        if (self.start.is_some() || self.has_pictures) && now - self.end() > MOST_LAG {
            self.fill(now - LAG, out);
        }
    }

    /// Records silence up to a time.
    fn fill(&mut self, until: i64, out: &mut Vec<Packet>) {
        self.start.get_or_insert(0);
        let missing = (until - self.end()).max(0) * i64::from(self.rate()) / 1_000_000;
        let mut left = missing as usize;
        while left > 0 {
            let count = left.min(OPUS_RATE as usize);
            self.feed(&[vec![0.0; count], vec![0.0; count]], out);
            left -= count;
        }
    }

    /// Records silence up to the end if some is missing, and adds the last
    /// packets.
    fn finish(&mut self, end: i64, out: &mut Vec<Packet>) {
        self.listen(end, out);
        if self.start.is_some() || self.has_pictures {
            self.fill(end, out);
        }
        if !self.plan.is_plain {
            let mut made = Vec::new();
            self.pieces.finish(&mut made);
            self.pack(made, out);
        }
    }

    /// Describes the track.
    fn track(&self) -> Track {
        let is_plain = self.plan.is_plain;
        Track {
            id: SOUND,
            codec: match is_plain {
                true => Codec::Pcm(media::Sample::F32),
                false => Codec::Opus,
            },
            setup: if is_plain {
                Vec::new()
            } else {
                self.settings.head()
            },
            content: Content::Audio {
                rate: self.rate(),
                channels: EARS as u16,
            },
            language: "eng".to_owned(),
            label: String::new(),
            is_default: true,
            skip: if is_plain {
                0
            } else {
                self.settings.skip() as u32
            },
            warmup: 0,
        }
    }
}

/// The thread.
struct Recording {
    /// The kind of the file.
    container: Container,
    /// How long pieces are at least.
    slice: Option<Duration>,
    /// The time.
    clock: Clock,
    /// Encodes pictures.
    eye: Option<Eye>,
    /// Encodes sound.
    ear: Option<Ear>,
    /// Writes the file, once it is known what is in it.
    writer: Option<Writer>,
    /// The packets that came before that.
    early: Vec<Packet>,
    /// Whether the page was told that the file begins.
    is_told: bool,
    /// When the page got the last bytes, or the start.
    handed: Instant,
    /// Tells the page something.
    tell: Box<dyn Fn(News)>,
}

impl Recording {
    /// Makes one.
    fn new(plan: TapePlan, clock: Clock, tell: Box<dyn Fn(News)>) -> Recording {
        let is_fixed = |own: &PicturePlan| {
            plan.container == Container::Mp4 || matches!(own.kind, Kind::H264 | Kind::Av1)
        };
        Recording {
            container: plan.container,
            slice: plan.slice,
            clock,
            ear: plan.sound.map(|own| Ear::new(own, plan.pictures.is_some())),
            eye: plan.pictures.map(|own| Eye {
                is_fixed: is_fixed(&own),
                plan: own,
                encoders: None,
                has_alpha: None,
                key: None,
            }),
            writer: None,
            early: Vec::new(),
            is_told: false,
            handed: Instant::now(),
            tell,
        }
    }

    /// Records until it is told to stop or nobody needs it anymore.
    fn run(mut self, receiver: &Receiver<Work>, waiting: &AtomicUsize) {
        loop {
            let work = receiver.recv_timeout(NAP);
            let mut made = Vec::new();
            match work {
                Ok(Work::Picture(surface, time)) => {
                    if let Some(eye) = &mut self.eye {
                        eye.show(surface, time, &mut made);
                    }
                    waiting.fetch_sub(1, Ordering::Relaxed);
                }
                Ok(Work::Turn(clock)) => {
                    self.listen(&mut made);
                    self.clock = clock;
                }
                Ok(Work::Cut) => self.hand(),
                Ok(Work::Stop(time)) => return self.finish(time),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            self.listen(&mut made);
            let is_new = !made.is_empty();
            self.write(made, false);
            let is_due = |slice: Duration| self.handed.elapsed() >= slice;
            if is_new && self.is_told && self.slice.is_some_and(is_due) {
                let bytes = self.writer.as_mut().map_or_else(Vec::new, Writer::take);
                if !bytes.is_empty() {
                    self.handed = Instant::now();
                    (self.tell)(News::Data(bytes));
                }
            }
        }
    }

    /// Records the sound that came, or forgets it during a pause.
    fn listen(&mut self, out: &mut Vec<Packet>) {
        if let Some(ear) = &mut self.ear {
            match self.clock.stopped {
                None => ear.listen(self.clock.now(), out),
                Some(_) => drop(ear.plan.queue.take()),
            }
        }
    }

    /// Hands the page what there is, even if that is nothing.
    fn hand(&mut self) {
        let bytes = self.writer.as_mut().map_or_else(Vec::new, Writer::take);
        self.handed = Instant::now();
        (self.tell)(News::Data(bytes));
    }

    /// Writes packets, of which the first ones wait until all tracks are known or
    /// there is nothing more to come.
    fn write(&mut self, packets: Vec<Packet>, is_end: bool) {
        if packets.is_empty() && !is_end {
            return;
        }
        if self.writer.is_none() {
            self.early.extend(packets);
            let pictures = self.eye.as_ref().map(Eye::track);
            if self.early.is_empty() || (pictures == Some(None) && !is_end) {
                return;
            }
            let sound = self.ear.as_ref().map(Ear::track);
            let eye = self.eye.as_ref();
            self.writer = Some(Writer::new(Plan {
                container: self.container,
                tracks: pictures.flatten().into_iter().chain(sound).collect(),
                has_alpha: eye.is_some_and(|own| own.has_alpha == Some(true)),
                has_sets: eye.is_some_and(|own| own.plan.has_sets),
            }));
            let early = std::mem::take(&mut self.early);
            return self.write(early, is_end);
        }
        let Some(writer) = &mut self.writer else {
            return;
        };
        packets.into_iter().for_each(|own| writer.push(own));
        if !self.is_told && writer.has_begun() {
            self.is_told = true;
            let setup = self.eye.as_ref().map(Eye::setup).unwrap_or_default();
            let is_h264 = |own: &Eye| own.plan.kind == Kind::H264;
            let level = setup.get(1..4).and_then(|own| own.try_into().ok());
            let level = level.filter(|_| self.eye.as_ref().is_some_and(is_h264));
            (self.tell)(News::Started(level));
        }
    }

    /// Ends the file at a time.
    fn finish(mut self, end: i64) {
        let mut made = Vec::new();
        if let Some(ear) = &mut self.ear {
            if self.clock.stopped.is_some() {
                drop(ear.plan.queue.take());
            }
            ear.finish(end, &mut made);
        }
        if let Some(eye) = &mut self.eye {
            eye.flush(&mut made);
        }
        self.write(made, true);
        let writer = self.writer.take();
        let bytes = writer.map_or_else(Vec::new, |own| own.finish(end));
        (self.tell)(News::Ended(bytes));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use audio::Sound;
    use media::Movie;
    use std::cell::RefCell;
    use std::rc::Rc;

    /// Returns a recording of the sound of a queue, and what it tells.
    fn recording(
        container: Container,
        is_plain: bool,
    ) -> (Recording, Queue, Rc<RefCell<Vec<News>>>) {
        let queue = Queue::default();
        let plan = TapePlan {
            container,
            pictures: None,
            sound: Some(SoundPlan {
                queue: queue.clone(),
                is_plain,
                rate: 44_100,
                bits: 64_000,
                varies: true,
            }),
            slice: None,
        };
        let news = Rc::new(RefCell::new(Vec::new()));
        let own = Rc::clone(&news);
        let tell = Box::new(move |one| own.borrow_mut().push(one));
        (Recording::new(plan, Clock::new(), tell), queue, news)
    }

    /// Returns a tenth of a second of a tone.
    fn tone() -> Sound {
        let own: Vec<f32> = (0..4410).map(|n| (n as f32 * 0.06).sin() * 0.5).collect();
        Sound {
            rate: 44_100,
            channels: vec![own],
        }
    }

    /// Returns the bytes of the file.
    fn file(news: &RefCell<Vec<News>>) -> Vec<u8> {
        let bytes = |own: &News| match own {
            News::Data(bytes) | News::Ended(bytes) => bytes.clone(),
            News::Started(_) => Vec::new(),
        };
        news.borrow().iter().flat_map(bytes).collect()
    }

    /// Sound becomes a file as long as the recording, whatever kind it is.
    #[test]
    fn sound_is_recorded() {
        for (container, is_plain) in [
            (Container::Webm, false),
            (Container::Webm, true),
            (Container::Mp4, false),
        ] {
            let (mut own, queue, news) = recording(container, is_plain);
            let mut made = Vec::new();
            for _ in 0..10 {
                queue.push(tone());
                own.listen(&mut made);
            }
            own.write(made, false);
            assert!(matches!(news.borrow()[..], [News::Started(None)]));
            own.finish(1_000_000);
            let movie = Movie::open(file(&news)).expect("a file");
            assert_eq!(movie.tracks().len(), 1);
            assert!(
                (movie.duration() - 1.0).abs() < 0.03,
                "{}",
                movie.duration()
            );
        }
    }

    /// What comes during a pause is not recorded, and sound that never came makes
    /// an empty file.
    #[test]
    fn pauses_are_left_out() {
        let (mut own, queue, news) = recording(Container::Webm, false);
        own.clock = own.clock.turned(true);
        queue.push(tone());
        own.listen(&mut Vec::new());
        assert_eq!(queue.seconds(), 0.0);
        own.finish(0);
        assert!(file(&news).is_empty());
        assert!(matches!(news.borrow()[..], [News::Ended(_)]));
    }

    /// A clock that stands does not go on.
    #[test]
    fn clocks_stand() {
        let clock = Clock::new().turned(true);
        let now = clock.now();
        std::thread::sleep(Duration::from_millis(3));
        assert_eq!(clock.now(), now);
        assert!(clock.turned(false).now() - now < 3000);
    }
}
