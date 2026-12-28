//! Decodes and encodes beside the page, in the order in which they come.

use super::Note;
use super::audio_encoder::{self, Made};
use super::color::ColorSpace;
use super::config::{Config, Side};
use super::convert::{Format, Sample};
use super::frame::Shot;
use super::sound::Piece;
use crate::shared::{Mailbox, lock};
use audio::Sound;
use media::{Codec, Sample as Stored};
use std::borrow::Cow;
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use video::Frame;

/// How many pictures or pieces of sound may wait for the page.
const MOST_WAITING: usize = 8;
/// How many durations of chunks are kept whose pictures did not come yet.
const MOST_PENDING: usize = 256;

/// Something a decoder is to do.
pub enum Work {
    /// Get ready for other data.
    Setup(Box<Config>),
    /// Decode a chunk that is shown at some time and for some duration.
    Chunk(Arc<[u8]>, i64, Option<u64>),
    /// Get ready to encode sound.
    Prepare(Box<audio_encoder::Config>),
    /// Encode sound.
    Sound(Piece),
    /// Hand over all that is left.
    Flush(u32),
}

/// What a decoder tells.
pub enum News {
    /// It begins with a chunk.
    Taken,
    /// There is a picture.
    Picture(Box<Shot>),
    /// There is sound.
    Sound(Piece),
    /// There is an encoded chunk.
    Made(Box<Made>),
    /// It handed over all that was left.
    Flushed(u32),
    /// It cannot go on, with the name and message of an error.
    Failed(&'static str, Cow<'static, str>),
    /// It is done with something it was to do.
    Done,
}

/// What the page and the thread know both.
#[derive(Default)]
struct State {
    /// What is to be done, with how often the decoder had been reset by then.
    queue: VecDeque<(u32, Work)>,
    /// How often it was reset.
    epoch: u32,
    /// How many results the page did not look at yet.
    waiting: usize,
    /// Whether nobody needs it anymore.
    is_over: bool,
}

/// Where the page and the thread meet.
#[derive(Default)]
struct Meeting {
    /// What both know.
    state: Mutex<State>,
    /// Wakes the thread.
    wake: Condvar,
}

/// A decoder that works beside the page.
pub struct Engine(Arc<Meeting>);

impl Drop for Engine {
    fn drop(&mut self) {
        let mut state = lock(&self.0.state);
        state.is_over = true;
        state.queue.clear();
        drop(state);
        self.0.wake.notify_all();
    }
}

impl Engine {
    /// Starts one that tells what happens under a number. Returns nothing if the
    /// system refuses.
    pub fn start(mailbox: Arc<Mailbox>, number: u32, epoch: u32) -> Option<Engine> {
        let meeting = Arc::new(Meeting::default());
        lock(&meeting.state).epoch = epoch;
        let worker = Worker {
            meeting: Arc::clone(&meeting),
            mailbox,
            number,
            epoch,
            machine: None,
            pending: VecDeque::new(),
            clock: None,
            skipped: 0,
        };
        let thread = std::thread::Builder::new().name("codec".to_owned());
        thread.spawn(move || worker.run()).ok()?;
        Some(Engine(meeting))
    }

    /// Gives it something to do.
    pub fn send(&self, epoch: u32, work: Work) {
        lock(&self.0.state).queue.push_back((epoch, work));
        self.0.wake.notify_all();
    }

    /// Lets it forget what it was to do.
    pub fn reset(&self, epoch: u32) {
        lock(&self.0.state).epoch = epoch;
        self.0.wake.notify_all();
    }

    /// Notes that the page looked at a result.
    pub fn release(&self) {
        let mut state = lock(&self.0.state);
        state.waiting = state.waiting.saturating_sub(1);
        drop(state);
        self.0.wake.notify_all();
    }
}

/// What decodes.
enum Machine {
    /// Pictures.
    Video(Box<dyn video::Decode>, Look),
    /// Compressed sound, which comes out in some format. As many samples at the
    /// start are left out.
    Audio(Box<dyn audio::Decode>, Format, usize),
    /// AAC whose setup is in every packet.
    Adts(Option<([u8; 2], Box<dyn audio::Decode>)>),
    /// Sound that is to be encoded.
    Encoder(Box<audio_encoder::Machine>),
    /// Samples as they are.
    Plain(Stored, u32, u32),
}

/// What pictures get that the data does not say.
struct Look {
    /// The shape they are shown in.
    aspect: Option<(u32, u32)>,
    /// What their numbers mean.
    color: Option<ColorSpace>,
    /// How they are turned.
    turn: super::frame::Turn,
}

/// Makes the header of Opus for one or two channels.
fn opus_head(channels: u32) -> Vec<u8> {
    let mut head = b"OpusHead\x01".to_vec();
    head.push(channels.clamp(1, 2) as u8);
    head.extend([0, 0, 0x80, 0xbb, 0, 0, 0, 0, 0]);
    head
}

/// Returns how many samples at 48 kHz the header of Opus wants to be left out,
/// which it counts at the rate a program gave if decoders of Opus can have that.
fn opus_skip(head: &[u8], rate: u32) -> usize {
    let [low, high] = head.get(10..12).map_or([0; 2], |own| [own[0], own[1]]);
    let skip = usize::from(u16::from_le_bytes([low, high]));
    match rate {
        8000 | 12000 | 16000 | 24000 => skip * (48000 / rate as usize),
        _ => skip,
    }
}

impl Machine {
    /// Makes one. Returns nothing if the setup is broken.
    fn new(config: &Config) -> Option<Machine> {
        let setup = &config.setup[..];
        let codec = config.codec?;
        let (rate, channels) = match config.side {
            Side::Video {
                aspect,
                color,
                turn,
            } => {
                let decoder: Box<dyn video::Decode> = match codec {
                    Codec::Av1 => Box::new(video::av1::Decoder::new(setup).ok()?),
                    Codec::Vp8 => Box::new(video::vp8::Decoder::new(setup).ok()?),
                    Codec::Vp9 => Box::new(video::vp9::Decoder::new(setup).ok()?),
                    Codec::H264 => Box::new(video::h264::Decoder::new(setup).ok()?),
                    _ => return None,
                };
                let look = Look {
                    aspect,
                    color,
                    turn,
                };
                return Some(Machine::Video(decoder, look));
            }
            Side::Audio { rate, channels } => (rate, channels),
        };
        let decoder: Box<dyn audio::Decode> = match codec {
            Codec::Aac if setup.is_empty() => return Some(Machine::Adts(None)),
            Codec::Aac => Box::new(audio::aac::Decoder::new(setup).ok()?),
            Codec::Opus if setup.is_empty() => {
                Box::new(audio::opus::Decoder::new(&opus_head(channels)).ok()?)
            }
            Codec::Opus => Box::new(audio::opus::Decoder::new(setup).ok()?),
            Codec::Vorbis => Box::new(audio::vorbis::Decoder::new(setup).ok()?),
            Codec::Flac => Box::new(audio::flac::Decoder::new(setup).ok()?),
            Codec::Mp3 => Box::new(audio::mp3::Decoder::new()),
            Codec::Pcm(sample) => return Some(Machine::Plain(sample, rate, channels)),
            _ => return None,
        };
        let format = Format {
            sample: Sample::F32,
            is_planar: codec != Codec::Opus,
        };
        let skip = if codec == Codec::Opus {
            opus_skip(setup, rate)
        } else {
            0
        };
        Some(Machine::Audio(decoder, format, skip))
    }
}

/// Stores sound in a format.
fn stored(sound: &Sound, format: Format, time: i64) -> Piece {
    let (count, channels) = (sound.len(), sound.channels.len());
    let mut bytes = Vec::with_capacity(count * channels * format.sample.size());
    match format.is_planar {
        true => {
            let all = sound.channels.iter().flatten();
            all.for_each(|own| format.sample.write(*own, &mut bytes));
        }
        false => {
            for at in 0..count {
                for channel in &sound.channels {
                    let own = channel.get(at).copied().unwrap_or(0.0);
                    format.sample.write(own, &mut bytes);
                }
            }
        }
    }
    Piece {
        format,
        rate: sound.rate,
        count: count as u32,
        channels: channels as u32,
        time,
        bytes: bytes.into(),
    }
}

/// Changes a byte of one of the laws of telephones to a sample of 16 bits.
fn expanded(byte: u8, sample: Stored) -> i16 {
    if sample == Stored::MuLaw {
        let own = !byte;
        let size = (((i32::from(own & 15) << 3) + 132) << (own >> 4 & 7)) - 132;
        return if own & 0x80 != 0 { -size } else { size } as i16;
    }
    let own = byte ^ 0x55;
    let (step, low) = (own >> 4 & 7, i32::from(own & 15) << 4);
    let size = match step {
        0 => low + 8,
        _ => (low + 0x108) << (step - 1),
    };
    (if own & 0x80 != 0 { size } else { -size }) as i16
}

/// Takes samples that are not compressed.
fn plain(sample: Stored, rate: u32, channels: u32, data: &[u8], time: i64) -> Option<Piece> {
    let (size, own) = match sample {
        Stored::U8 => (1, Sample::U8),
        Stored::I16 => (2, Sample::S16),
        Stored::I24 => (3, Sample::S32),
        Stored::I32 => (4, Sample::S32),
        Stored::F32 => (4, Sample::F32),
        Stored::MuLaw | Stored::ALaw => (1, Sample::S16),
        Stored::F64 => return None,
    };
    let count = data.len() / (size * channels as usize);
    let data = &data[..count * size * channels as usize];
    let bytes: Vec<u8> = match sample {
        Stored::I24 => {
            let parts = data.as_chunks::<3>().0.iter();
            parts.flat_map(|own| [0, own[0], own[1], own[2]]).collect()
        }
        Stored::MuLaw | Stored::ALaw => {
            let parts = data.iter().map(|own| expanded(*own, sample));
            parts.flat_map(i16::to_ne_bytes).collect()
        }
        _ => data.to_vec(),
    };
    Some(Piece {
        format: Format {
            sample: own,
            is_planar: false,
        },
        rate,
        count: count as u32,
        channels,
        time,
        bytes: bytes.into(),
    })
}

/// The time sound goes on from: where it began, how many samples followed and
/// their rate.
#[derive(Clone, Copy)]
struct Clock {
    /// Where it began, in microseconds.
    start: i64,
    /// How many samples followed.
    count: u64,
    /// Samples in a second.
    rate: u32,
}

impl Clock {
    /// Returns the time now.
    fn now(&self) -> i64 {
        let passed = u128::from(self.count) * 1_000_000 / u128::from(self.rate.max(1));
        self.start.saturating_add(passed as i64)
    }
}

/// The thread.
struct Worker {
    /// Where it meets the page.
    meeting: Arc<Meeting>,
    /// Where it leaves notes.
    mailbox: Arc<Mailbox>,
    /// The number of the decoder.
    number: u32,
    /// How often the decoder had been reset when it was told what it does now.
    epoch: u32,
    /// What decodes, unless it failed.
    machine: Option<Machine>,
    /// The times and durations of chunks whose pictures did not come yet.
    pending: VecDeque<(i64, Option<u64>)>,
    /// The time of the sound.
    clock: Option<Clock>,
    /// How many samples were left out since decoding began.
    skipped: usize,
}

impl Worker {
    /// Works until nobody needs it anymore.
    fn run(mut self) {
        while let Some((epoch, work)) = self.next() {
            let is_old = lock(&self.meeting.state).epoch != epoch;
            if epoch != self.epoch {
                (self.epoch, self.machine) = (epoch, None);
            }
            if !is_old {
                self.follow(work);
            }
            self.tell(News::Done);
        }
    }

    /// Waits for something to do. Returns nothing at the end.
    fn next(&self) -> Option<(u32, Work)> {
        let mut state = lock(&self.meeting.state);
        loop {
            if state.is_over {
                return None;
            }
            if let Some(next) = state.queue.pop_front() {
                return Some(next);
            }
            let waited = self.meeting.wake.wait(state);
            state = waited.unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Tells the page something.
    fn tell(&self, news: News) {
        let note = Note {
            number: self.number,
            epoch: self.epoch,
            news,
        };
        self.mailbox.put(crate::shared::Note::Codec(Box::new(note)));
    }

    /// Hands a result to the page once there is room, unless nobody wants it.
    fn hand(&self, news: News) {
        let mut state = lock(&self.meeting.state);
        while state.waiting >= MOST_WAITING && !state.is_over && state.epoch == self.epoch {
            let waited = self.meeting.wake.wait(state);
            state = waited.unwrap_or_else(PoisonError::into_inner);
        }
        if state.is_over || state.epoch != self.epoch {
            return;
        }
        state.waiting += 1;
        drop(state);
        self.tell(news);
    }

    /// Does something.
    fn follow(&mut self, work: Work) {
        match work {
            Work::Setup(config) => {
                self.finish();
                self.pending.clear();
                (self.clock, self.skipped) = (None, 0);
                self.machine = match config.refusal {
                    Some(message) => {
                        self.tell(News::Failed("NotSupportedError", message.into()));
                        return;
                    }
                    None => Machine::new(&config),
                };
                if self.machine.is_none() {
                    let message = super::config::UNSUPPORTED;
                    self.tell(News::Failed("NotSupportedError", message.into()));
                }
            }
            Work::Chunk(bytes, time, duration) => {
                if self.machine.is_none() {
                    return;
                }
                self.tell(News::Taken);
                if !self.decode(&bytes, time, duration) {
                    self.machine = None;
                    self.tell(News::Failed("EncodingError", "Decoding error.".into()));
                }
            }
            Work::Prepare(config) => {
                self.finish();
                self.machine = match audio_encoder::Machine::new(*config) {
                    Ok(machine) => Some(Machine::Encoder(Box::new(machine))),
                    Err(message) => {
                        self.tell(News::Failed("NotSupportedError", message.into()));
                        None
                    }
                };
            }
            Work::Sound(piece) => {
                let Some(Machine::Encoder(machine)) = &mut self.machine else {
                    return;
                };
                let made = machine.encode(&piece);
                self.tell(News::Taken);
                match made {
                    Some(made) => self.give(made),
                    None => {
                        self.machine = None;
                        let message = "Input audio buffer is incompatible with codec parameters";
                        self.tell(News::Failed("EncodingError", message.into()));
                    }
                }
            }
            Work::Flush(number) => {
                if self.machine.is_none() {
                    return;
                }
                self.finish();
                (self.clock, self.skipped) = (None, 0);
                self.tell(News::Flushed(number));
            }
        }
    }

    /// Hands over the pictures that wait for others, and forgets what was
    /// decoded.
    fn finish(&mut self) {
        let mut frames = Vec::new();
        match &mut self.machine {
            Some(Machine::Video(decoder, _)) => {
                decoder.flush(&mut frames);
                decoder.reset();
            }
            Some(Machine::Audio(decoder, ..) | Machine::Adts(Some((_, decoder)))) => {
                decoder.reset();
            }
            Some(Machine::Encoder(machine)) => {
                let made = machine.finish();
                self.give(made);
            }
            _ => {}
        }
        self.show(frames);
    }

    /// Hands over encoded chunks.
    fn give(&self, made: Vec<Made>) {
        for own in made {
            self.hand(News::Made(Box::new(own)));
        }
    }

    /// Hands over pictures.
    fn show(&mut self, frames: Vec<Arc<Frame>>) {
        for frame in frames {
            let own = self.pending.iter().position(|own| own.0 == frame.time);
            let duration = own.and_then(|at| self.pending.remove(at)?.1);
            let Some(Machine::Video(_, look)) = &self.machine else {
                return;
            };
            let color = look.color.unwrap_or(ColorSpace::of(frame.meaning));
            let store = super::store::shared(&frame);
            let mut shot = Shot::new(store, color, frame.time, duration).turned(look.turn);
            if let Some(aspect) = look.aspect {
                shot = shot.shaped(aspect);
            }
            self.hand(News::Picture(Box::new(shot)));
        }
    }

    /// Hands over sound, which follows at once what came before.
    fn play(&mut self, mut piece: Piece, time: i64) {
        if piece.count == 0 {
            return;
        }
        let clock = self.clock.filter(|own| own.rate == piece.rate);
        let mut clock = clock.unwrap_or(Clock {
            start: self.clock.map_or(time, |own| own.now()),
            count: 0,
            rate: piece.rate,
        });
        piece.time = clock.now();
        clock.count += u64::from(piece.count);
        self.clock = Some(clock);
        self.hand(News::Sound(piece));
    }

    /// Decodes a chunk. Reports whether that worked.
    fn decode(&mut self, bytes: &[u8], time: i64, duration: Option<u64>) -> bool {
        let mut frames = Vec::new();
        let mut sound = Sound::default();
        let (is_good, format) = match &mut self.machine {
            None | Some(Machine::Encoder(_)) => return false,
            Some(Machine::Video(decoder, _)) => {
                self.pending.push_back((time, duration));
                if self.pending.len() > MOST_PENDING {
                    self.pending.pop_front();
                }
                let is_good = !bytes.is_empty()
                    && decoder.decode(bytes, time, &mut frames).is_ok()
                    && !decoder.was_damaged();
                if is_good {
                    self.show(frames);
                }
                return is_good;
            }
            Some(Machine::Plain(sample, rate, channels)) => {
                let piece = plain(*sample, *rate, *channels, bytes, time);
                return piece.map(|piece| self.play(piece, time)).is_some();
            }
            Some(Machine::Adts(known)) => {
                let Some((setup, body)) = media::adts(bytes) else {
                    return false;
                };
                if known.as_ref().is_none_or(|own| own.0 != setup) {
                    let made = audio::aac::Decoder::new(&setup).ok();
                    *known = made.map(|own| (setup, Box::new(own) as Box<dyn audio::Decode>));
                }
                let Some((_, decoder)) = known else {
                    return false;
                };
                let format = Format {
                    sample: Sample::F32,
                    is_planar: true,
                };
                (decoder.decode(body, &mut sound).is_ok(), format)
            }
            Some(Machine::Audio(decoder, format, skip)) => {
                let is_good = decoder.decode(bytes, &mut sound).is_ok();
                let early = skip.saturating_sub(self.skipped);
                let early = early.min(sound.len());
                for channel in &mut sound.channels {
                    channel.drain(..early);
                }
                self.skipped += early;
                (is_good, *format)
            }
        };
        if is_good {
            self.play(stored(&sound, format, time), time);
        }
        is_good
    }
}
