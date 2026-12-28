//! Plays the sound of an element in a thread of its own, if somebody can hear
//! it: a device or a node of Web Audio.

use super::reel::{Reel, Spot};
use super::stock::{Side, Step};
use super::stream::Queues;
use crate::shared::lock;
use audio::graph::remote::{Queue, hand};
use audio::graph::{Bus, QUANTUM};
use audio::sink::{Silent, Sink};
use audio::stretch::Stretch;
use audio::{Decode, Sound};
use media::{Packet, Track};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// How many seconds of sound wait to be played.
const AHEAD: f64 = 0.15;
/// How long the thread sleeps at most.
const NAP: Duration = Duration::from_millis(40);
/// The rate at which streams are played.
const RATE: u32 = 48_000;
/// Channels of the sound a device is given.
pub const EARS: usize = 2;
/// How long the end of a sound may take to be played.
const LAST: Duration = Duration::from_millis(300);
/// How much silence follows the end, in microseconds, as devices may keep a last
/// piece that is too short for them.
const TAIL: i64 = 50_000;
/// Gaps between packets that are filled with silence, in microseconds.
const GAP: i64 = 20_000;
/// How many packets may fail one after the other before playback does.
const MOST_BROKEN: u32 = 20;

/// Where the sound goes.
pub enum Output {
    /// To a device, for which it is made when it has the rate and channels.
    Device(Box<dyn FnOnce(u32, usize) -> Box<dyn Sink> + Send>),
    /// To a node of Web Audio.
    Node(Queue),
}

/// How sound is played.
#[derive(Clone, Copy, Debug)]
pub struct Manner {
    /// How fast.
    pub rate: f64,
    /// Whether it sounds as high as it is, whatever the rate.
    pub keeps_pitch: bool,
    /// How loud, from 0 to 1.
    pub volume: f32,
    /// Whether it starts again at the end.
    pub is_loop: bool,
}

/// What the page and the thread both know.
struct State {
    /// How the sound is played.
    manner: Manner,
    /// Whether nobody needs it anymore.
    is_over: bool,
    /// When it is over though there may be more, as the end was reached.
    until: Option<Instant>,
    /// The position that was heard at some moment, counted on when the sound
    /// starts again.
    heard: Option<(i64, Instant)>,
}

/// Where the page and the thread meet.
struct Booth {
    /// What both know.
    state: Mutex<State>,
    /// Wakes the thread.
    wake: Condvar,
    /// What is played.
    reel: Arc<Reel>,
    /// Is told once when decoding fails for good.
    fail: Box<dyn Fn() + Send + Sync>,
}

/// Plays the sound of an element from some position on.
pub struct Speaker {
    /// Where the page meets the thread.
    booth: Arc<Booth>,
    /// Whether the position follows the sound.
    leads: bool,
}

impl Drop for Speaker {
    fn drop(&mut self) {
        let mut state = lock(&self.booth.state);
        state.is_over = state.until.is_none();
        drop(state);
        self.booth.wake.notify_all();
    }
}

impl Speaker {
    /// Plays a reel from a position in microseconds on.
    pub fn new(
        reel: Arc<Reel>,
        from: i64,
        manner: Manner,
        output: Output,
        fail: Box<dyn Fn() + Send + Sync>,
    ) -> Option<Speaker> {
        let leads = matches!(output, Output::Device(_));
        let state = State {
            manner,
            is_over: false,
            until: None,
            heard: None,
        };
        let booth = Arc::new(Booth {
            state: Mutex::new(state),
            wake: Condvar::new(),
            reel,
            fail,
        });
        let own = Arc::clone(&booth);
        let thread = std::thread::Builder::new().name("sound".to_owned());
        let play = move || Player::new(&own, from).run(output);
        thread.spawn(play).ok()?;
        Some(Speaker { booth, leads })
    }

    /// Changes how the sound is played.
    pub fn tune(&self, manner: Manner) {
        lock(&self.booth.state).manner = manner;
        self.booth.wake.notify_all();
    }

    /// Lets what is left of the sound be heard, as its end was reached.
    pub fn finish(self) {
        lock(&self.booth.state).until = Some(Instant::now() + LAST);
    }

    /// Notes that there is more to read.
    pub fn nudge(&self) {
        self.booth.wake.notify_all();
    }

    /// Returns the position that is heard now in seconds, if a device says it.
    /// It goes on when the sound starts again.
    pub fn position(&self) -> Option<f64> {
        let state = lock(&self.booth.state);
        let (time, since) = state.heard.filter(|_| self.leads)?;
        Some(time as f64 / 1e6 + since.elapsed().as_secs_f64() * state.manner.rate)
    }
}

/// The thread.
struct Player<'b> {
    /// Where it meets the page.
    booth: &'b Booth,
    /// The place in the reel.
    spot: Option<Spot>,
    /// What the decoder was told.
    track: Option<Arc<Track>>,
    /// Decodes the sound.
    decoder: Option<Box<dyn Decode>>,
    /// The position of the next sample.
    at: i64,
    /// How often the sound started again, as a time.
    laps: i64,
    /// Changes the speed, if the pitch is to stay.
    stretch: Option<(Stretch, u32, usize)>,
    /// How many packets failed since the last that did not.
    broken: u32,
    /// Whether the end was read.
    is_done: bool,
}

/// What came of reading.
enum Turn {
    /// Sound.
    Sound(Sound),
    /// Nothing, but there is more.
    Nothing,
    /// There is nothing for now.
    Missing,
}

impl<'b> Player<'b> {
    /// Makes one that starts at a position.
    fn new(booth: &'b Booth, from: i64) -> Player<'b> {
        Player {
            booth,
            spot: None,
            track: None,
            decoder: None,
            at: from,
            laps: 0,
            stretch: None,
            broken: 0,
            is_done: false,
        }
    }

    /// Plays until nobody needs it.
    fn run(mut self, output: Output) {
        let (mut make, node) = match output {
            Output::Device(make) => (Some(make), None),
            Output::Node(queue) => (None, Some(queue)),
        };
        let mut sink: Option<Box<dyn Sink>> = None;
        loop {
            let waiting = match (&mut sink, &node) {
                (Some(sink), _) => sink.buffered() as f64 / f64::from(sink.rate().max(1)),
                (None, Some(queue)) => queue.seconds(),
                (None, None) => 0.0,
            };
            let manner = {
                let mut state = lock(&self.booth.state);
                let is_late = state.until.is_some_and(|until| until <= Instant::now());
                if state.is_over || is_late {
                    return;
                }
                let is_heard = sink.is_some() && waiting > 0.0;
                let heard = is_heard.then(|| {
                    let rate = state.manner.rate;
                    let kept = self.stretch.as_ref();
                    let kept = kept.map_or(0.0, |own| own.0.waiting() / f64::from(own.1));
                    let behind = (waiting * rate + kept) * 1e6;
                    (self.laps + self.at - behind as i64, Instant::now())
                });
                state.heard = heard.or(state.heard);
                if waiting >= AHEAD {
                    let nap = Duration::from_secs_f64((waiting - AHEAD / 2.0).max(0.005));
                    let waited = self.booth.wake.wait_timeout(state, nap.min(NAP));
                    drop(waited.unwrap_or_else(PoisonError::into_inner));
                    continue;
                }
                state.manner
            };
            let sound = match self.read(manner.is_loop) {
                Turn::Sound(sound) => self.sped(sound, &manner),
                Turn::Nothing => continue,
                Turn::Missing => {
                    let state = lock(&self.booth.state);
                    if !state.is_over {
                        let waited = self.booth.wake.wait_timeout(state, NAP);
                        drop(waited.unwrap_or_else(PoisonError::into_inner));
                    }
                    continue;
                }
            };
            if let Some(queue) = &node {
                queue.push(sound);
                continue;
            }
            if let Some(make) = make.take() {
                sink = Some(make(sound.rate, EARS));
            }
            if let Some(sink) = &mut sink {
                let rate = sound.rate;
                let ears = mixed(sound, manner.volume);
                let ears = ears.map(|own| fitted(own, rate, sink.rate()));
                sink.write(&[&ears[0], &ears[1]]);
            }
        }
    }

    /// Reads and decodes the next packet.
    fn read(&mut self, is_loop: bool) -> Turn {
        if self.spot.is_none() {
            let mut content = self.booth.reel.open();
            let Some(track) = content.track(Side::Sound) else {
                return Turn::Missing;
            };
            self.spot = content.seek(Side::Sound, self.at - track.warmup);
        }
        let Some(spot) = &mut self.spot else {
            return Turn::Missing;
        };
        let step = self.booth.reel.open().next(Side::Sound, spot);
        match step {
            Step::Packet(packet, track) => self.decode(&packet, track),
            Step::Missing => Turn::Missing,
            Step::End if is_loop => {
                let duration = (self.booth.reel.open().duration() * 1e6) as i64;
                if !(1000..i64::MAX / 4).contains(&duration) {
                    return Turn::Missing;
                }
                let missing = duration - self.at;
                self.laps += duration;
                (self.at, self.spot) = (0, None);
                if let Some(decoder) = &mut self.decoder {
                    decoder.reset();
                }
                self.silence(missing)
            }
            Step::End if self.is_done => Turn::Missing,
            Step::End => {
                self.is_done = true;
                self.at += TAIL;
                self.silence(TAIL)
            }
        }
    }

    /// Makes silence for a gap.
    fn silence(&self, gap: i64) -> Turn {
        let Some(media::Content::Audio { rate, channels }) =
            self.track.as_ref().map(|track| track.content)
        else {
            return Turn::Nothing;
        };
        let count = gap.clamp(0, 1_000_000) * i64::from(rate) / 1_000_000;
        match count > 0 {
            true => Turn::Sound(Sound {
                rate,
                channels: vec![vec![0.0; count as usize]; usize::from(channels.max(1))],
            }),
            false => Turn::Nothing,
        }
    }

    /// Decodes a packet and leaves out what comes before the position.
    fn decode(&mut self, packet: &Packet, track: Arc<Track>) -> Turn {
        let is_same = |own: &Arc<Track>| {
            Arc::ptr_eq(own, &track) || (own.codec == track.codec && own.setup == track.setup)
        };
        if !self.track.as_ref().is_some_and(is_same) {
            self.decoder = media::open_audio(&track).ok();
        }
        self.track = Some(Arc::clone(&track));
        let mut sound = Sound::default();
        let decoder = self.decoder.as_mut();
        let result = decoder.map(|own| own.decode(packet.bytes(), &mut sound));
        if !matches!(result, Some(Ok(()))) {
            self.broken += 1;
            if self.broken == MOST_BROKEN {
                (self.booth.fail)();
            }
            return Turn::Nothing;
        }
        self.broken = 0;
        self.is_done = false;
        media::trim(packet, &track, 0, &mut sound);
        if sound.is_empty() || sound.rate == 0 {
            return Turn::Nothing;
        }
        let own_rate = match track.content {
            media::Content::Audio { rate, .. } => i64::from(rate.max(1)),
            media::Content::Video { .. } => return Turn::Nothing,
        };
        let start = packet.time + i64::from(packet.cut.0) * 1_000_000 / own_rate;
        let early = (self.at - start).max(0) * i64::from(sound.rate) / 1_000_000;
        let early = (early as usize).min(sound.len());
        sound
            .channels
            .iter_mut()
            .for_each(|own| drop(own.drain(..early)));
        let late = start - self.at;
        if late > GAP
            && let Turn::Sound(gap) = self.silence(late)
            && gap.rate == sound.rate
        {
            for (own, mut gap) in sound.channels.iter_mut().zip(gap.channels) {
                gap.append(own);
                *own = gap;
            }
        }
        let length = sound.len() as i64 * 1_000_000 / i64::from(sound.rate);
        self.at = match late > GAP {
            true => start + length - late.min(1_000_000),
            false => self.at + length,
        };
        match sound.is_empty() {
            true => Turn::Nothing,
            false => Turn::Sound(sound),
        }
    }

    /// Plays sound faster or slower.
    fn sped(&mut self, sound: Sound, manner: &Manner) -> Sound {
        if manner.rate == 1.0 && self.stretch.is_none() {
            return sound;
        }
        if !manner.keeps_pitch {
            self.stretch = None;
            return Sound {
                rate: (f64::from(sound.rate) * manner.rate).clamp(1.0, 4e6) as u32,
                ..sound
            };
        }
        let key = (sound.rate, sound.channels.len());
        let known = self.stretch.take().filter(|own| (own.1, own.2) == key);
        let (mut stretch, ..) =
            known.unwrap_or_else(|| (Stretch::new(sound.rate, manner.rate), key.0, key.1));
        stretch.set_speed(manner.rate);
        let made = stretch.push(&sound);
        self.stretch = Some((stretch, key.0, key.1));
        made
    }
}

/// Hands sound to queues at the pace of a clock, for tracks of streams.
pub struct Tapped {
    /// The clock.
    clock: Silent,
    /// The queues.
    queues: Queues,
}

impl Tapped {
    /// Makes one for a rate and a number of channels.
    pub fn new(rate: u32, channels: usize, queues: Queues) -> Tapped {
        Tapped {
            clock: Silent::new(rate, channels),
            queues,
        }
    }
}

impl Sink for Tapped {
    fn rate(&self) -> u32 {
        self.clock.rate()
    }

    fn channels(&self) -> usize {
        self.clock.channels()
    }

    fn write(&mut self, channels: &[&[f32]]) {
        let ahead = self.clock.buffered() as f64 / f64::from(self.rate().max(1));
        self.clock.write(channels);
        let sound = Sound {
            rate: self.rate(),
            channels: channels.iter().map(|own| own.to_vec()).collect(),
        };
        hand(&self.queues, &sound, ahead);
    }

    fn buffered(&mut self) -> usize {
        self.clock.buffered()
    }
}

/// Plays what comes in queues in a thread of its own.
pub struct Relay(Arc<AtomicBool>);

impl Drop for Relay {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

impl Relay {
    /// Plays queues together, as loud as given.
    pub fn new(queues: Vec<Queue>, output: Output, volume: f32) -> Option<Relay> {
        let is_over = Arc::new(AtomicBool::new(false));
        let own = Arc::clone(&is_over);
        let thread = std::thread::Builder::new().name("sound".to_owned());
        thread
            .spawn(move || relay(&queues, output, volume, &own))
            .ok()?;
        Some(Relay(is_over))
    }
}

/// Plays queues until nobody needs that.
fn relay(queues: &[Queue], output: Output, volume: f32, is_over: &AtomicBool) {
    let (mut sink, node) = match output {
        Output::Device(make) => (Some(make(RATE, EARS)), None),
        Output::Node(queue) => (None, Some(queue)),
    };
    let mut bus = Bus::new(1, QUANTUM);
    while !is_over.load(Ordering::Relaxed) {
        let waiting = match (&mut sink, &node) {
            (Some(sink), _) => sink.buffered() as f64 / f64::from(sink.rate().max(1)),
            (None, Some(queue)) => queue.seconds(),
            (None, None) => return,
        };
        if waiting >= AHEAD / 2.0 {
            std::thread::sleep(Duration::from_millis(5));
            continue;
        }
        let rate = sink.as_ref().map_or(RATE, |sink| sink.rate());
        let mut ears = [vec![0.0; QUANTUM], vec![0.0; QUANTUM]];
        for queue in queues {
            queue.play(&mut bus, f64::from(rate));
            let channels = bus.channels().iter().map(|own| own.to_vec()).collect();
            let made = mixed(Sound { rate, channels }, volume);
            for (ear, made) in ears.iter_mut().zip(made) {
                for (out, sample) in ear.iter_mut().zip(made) {
                    *out += sample;
                }
            }
        }
        match (&mut sink, &node) {
            (Some(sink), _) => sink.write(&[&ears[0], &ears[1]]),
            (None, Some(queue)) => queue.push(Sound {
                rate,
                channels: ears.into(),
            }),
            (None, None) => return,
        }
    }
}

/// Turns samples of one rate into those of another.
fn fitted(samples: Vec<f32>, from: u32, to: u32) -> Vec<f32> {
    if from == to || samples.is_empty() {
        return samples;
    }
    let step = f64::from(from) / f64::from(to.max(1));
    let count = (samples.len() as f64 / step) as usize;
    let sample = |at: usize| samples[at.min(samples.len() - 1)];
    let made = (0..count).map(|index| {
        let place = index as f64 * step;
        let (near, part) = (place as usize, place.fract() as f32);
        sample(near) + (sample(near + 1) - sample(near)) * part
    });
    made.collect()
}

/// Turns sound of any number of channels into that for two ears, as loud as
/// wanted.
pub fn mixed(sound: Sound, volume: f32) -> [Vec<f32>; EARS] {
    const HALF: f32 = std::f32::consts::FRAC_1_SQRT_2;
    let count = sound.channels.len();
    let length = sound.len();
    let share = |channel: usize| -> [f32; EARS] {
        match (count, channel) {
            (1, _) => [1.0, 1.0],
            (_, 0) => [1.0, 0.0],
            (_, 1) => [0.0, 1.0],
            (4, 2) => [HALF, 0.0],
            (4, 3) => [0.0, HALF],
            (_, 2) => [HALF, HALF],
            (_, 3) => [0.0, 0.0],
            (_, own) if own % 2 == 0 => [HALF, 0.0],
            _ => [0.0, HALF],
        }
    };
    let mut ears = [vec![0.0; length], vec![0.0; length]];
    for (channel, own) in sound.channels.iter().enumerate() {
        for (ear, part) in ears.iter_mut().zip(share(channel)) {
            let part = part * volume;
            if part != 0.0 {
                for (out, sample) in ear.iter_mut().zip(own) {
                    *out += sample * part;
                }
            }
        }
    }
    ears
}
