//! `AudioEncoder`: what programs ask of it, and encoding beside the page.

use super::chunk::Chunk;
use super::fail_type;
use super::line::{self, Job, Line, Member, News, Outbox, State, of};
use super::sound::{Piece, RATES, SoundData};
use crate::bind::{Class, NEW, call};
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use audio::opus::encode::{Purpose, Settings, Signal};
use audio::opus::pieces::{Packet, Pieces};
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};

/// The most channels sound may have, of which Opus takes fewer.
const MOST_CHANNELS: u32 = 32;
/// The most channels of Opus.
const MOST_OPUS_CHANNELS: u32 = 2;
/// The fewest bits in a second.
const LEAST_BITS: u64 = 6000;
/// The most bits in a second that can be asked for.
const MOST_BITS: u64 = i32::MAX as u64;
/// The shortest and longest packets of Opus, in microseconds. All are a multiple
/// of the shortest.
const DURATIONS: (u64, u64) = (2500, 120_000);
/// The rates decoders of Opus can have.
const OPUS_RATES: [u32; 5] = [8000, 12000, 16000, 24000, 48000];

/// Something an encoder is to do.
pub enum Work {
    /// Get ready for sound.
    Prepare(Box<Config>),
    /// Encode sound.
    Sound(Piece),
    /// Hand over all that is left.
    Flush(u32),
}

/// The data of an `AudioEncoder`.
pub struct AudioEncoder(Line<Work>);

unsafe impl Trace for AudioEncoder {
    fn trace(&self, marker: &mut Marker) {
        self.0.trace(marker);
    }
}

impl Member for AudioEncoder {
    type Job = Encoding;

    fn line(&self) -> &Line<Work> {
        &self.0
    }

    fn job() -> Encoding {
        Encoding::default()
    }

    fn take(&self, web: &Web, news: News) {
        if let News::Made(made) = news {
            web.invoke(self.0.output, Value::UNDEFINED, &made.to_arguments(web));
        }
    }
}

/// What the thread of an encoder does.
#[derive(Default)]
pub struct Encoding(Option<Machine>);

impl Encoding {
    /// Hands over what is left.
    fn finish(&mut self, out: &Outbox<Work>) {
        if let Some(machine) = &mut self.0 {
            give(machine.finish(), out);
        }
    }
}

/// Hands over chunks.
fn give(made: Vec<Made>, out: &Outbox<Work>) {
    for own in made {
        out.hand(News::Made(Box::new(own)));
    }
}

impl Job for Encoding {
    type Work = Work;

    fn forget(&mut self) {
        self.0 = None;
    }

    fn follow(&mut self, work: Work, out: &Outbox<Work>) {
        match work {
            Work::Prepare(config) => {
                self.finish(out);
                self.0 = match Machine::new(*config) {
                    Ok(machine) => Some(machine),
                    Err(message) => {
                        out.tell(News::Failed("NotSupportedError", message.into()));
                        None
                    }
                };
            }
            Work::Sound(piece) => {
                let Some(machine) = &mut self.0 else {
                    return;
                };
                let made = machine.encode(&piece);
                out.tell(News::Taken);
                match made {
                    Some(made) => give(made, out),
                    None => {
                        self.0 = None;
                        let message = "Input audio buffer is incompatible with codec parameters";
                        out.tell(News::Failed("EncodingError", message.into()));
                    }
                }
            }
            Work::Flush(number) => {
                if self.0.is_some() {
                    self.finish(out);
                    out.tell(News::Flushed(number));
                }
            }
        }
    }
}

/// How sound is to be encoded.
#[derive(Clone, Debug)]
pub struct Config {
    /// How it is encoded, if that can be done.
    settings: std::result::Result<Settings, String>,
}

/// Fails unless a number of a configuration of Opus is small enough.
fn check_most(web: &Web, name: &str, given: u32, most: u32) -> Result<()> {
    if given > most {
        let message = format!(
            "The Opus {name} provided ({given}) is greater than the maximum bound ({most})."
        );
        return Err(fail_type(web, &message));
    }
    Ok(())
}

/// Fails unless what a configuration says about Opus is valid.
fn check_opus(web: &Web, opus: Value) -> Result<()> {
    let number = |name: &str| web.field(opus, name).as_number();
    let duration = number("frameDuration").unwrap_or(20_000.0) as u64;
    let (least, most) = DURATIONS;
    if !(least..=most).contains(&duration) {
        let message = format!(
            "The Opus frameDuration provided ({duration}) is outside the range [{least}, {most}]."
        );
        return Err(fail_type(web, &message));
    }
    if !duration.is_multiple_of(least) {
        let message = format!(
            "Invalid Opus frameDuration; expected a multiple of {least}, received {duration}."
        );
        return Err(fail_type(web, &message));
    }
    let small = |name: &str| number(name).unwrap_or(0.0) as u32;
    check_most(web, "complexity", small("complexity"), 10)?;
    check_most(web, "packetlossperc", small("packetlossperc"), 100)?;
    if web.string_field(opus, "format").as_deref() == Some("ogg") {
        return Err(web.fail_dom("NotSupportedError", "Opus Ogg format is unsupported"));
    }
    Ok(())
}

/// Returns settings with what a configuration says about Opus.
fn with_opus(web: &Web, opus: Value, plain: Settings) -> Settings {
    let number = |name: &str| web.field(opus, name).as_number();
    let duration = number("frameDuration").unwrap_or(20_000.0) as usize;
    Settings {
        samples: duration / 500 * 24,
        complexity: number("complexity").map_or(plain.complexity, |own| own as u8),
        lost: number("packetlossperc").unwrap_or(0.0) as u8,
        copies: web.flag(opus, "useinbandfec"),
        pauses: web.flag(opus, "usedtx"),
        purpose: match web.string_field(opus, "application").as_deref() {
            Some("voip") => Purpose::Speech,
            Some("lowdelay") => Purpose::Quick,
            _ => Purpose::Sound,
        },
        signal: match web.string_field(opus, "signal").as_deref() {
            Some("voice") => Signal::Voice,
            Some("music") => Signal::Music,
            _ => Signal::Unknown,
        },
        ..plain
    }
}

/// Reads an `AudioEncoderConfig`.
///
/// # Errors
///
/// Fails if it is not valid.
fn read(web: &Web, config: Value) -> Result<Config> {
    let number = |name: &str| web.field(config, name).as_number();
    let codec = web.string_field(config, "codec").unwrap_or_default();
    if codec.trim().is_empty() {
        return Err(fail_type(web, "Invalid codec; codec is required."));
    }
    let channels = number("numberOfChannels").unwrap_or(0.0) as u32;
    let rate = number("sampleRate").unwrap_or(0.0) as u32;
    if channels == 0 {
        let message = "Invalid channel count; channel count must be non-zero, received 0.";
        return Err(fail_type(web, message));
    }
    if rate == 0 {
        let message = "Invalid sample rate; sample rate must be non-zero, received 0.";
        return Err(fail_type(web, message));
    }
    let bits = number("bitrate").map(|own| own as u64);
    if let Some(bits) = bits.filter(|bits| *bits > MOST_BITS) {
        let message =
            format!("Bitrate is too large; expected at most {MOST_BITS}, received {bits}");
        return Err(fail_type(web, &message));
    }
    let is_opus = matches!(codec.as_str(), "opus" | "Opus");
    let opus = web.field(config, "opus");
    if is_opus && opus.is_object() {
        check_opus(web, opus)?;
    }
    let (least, most) = (RATES.0 as u32, RATES.1 as u32);
    let refusal = if !is_opus {
        Some("Unsupported codec type.".to_owned())
    } else if channels > MOST_CHANNELS {
        Some(format!(
            "Unsupported channel count; expected range from 1 to {MOST_CHANNELS}, received \
             {channels}."
        ))
    } else if !(least..=most).contains(&rate) {
        Some(format!(
            "Unsupported sample rate; expected range from {least} to {most}, received {rate}."
        ))
    } else if channels > MOST_OPUS_CHANNELS {
        Some(format!(
            "Too many channels for Opus encoder; expected at most {MOST_OPUS_CHANNELS}, received \
             {channels}."
        ))
    } else {
        let few = bits.filter(|bits| *bits < LEAST_BITS);
        few.map(|bits| {
            format!("Opus bitrate is too low; expected at least {LEAST_BITS}, received {bits}.")
        })
    };
    let plain = Settings {
        bits: bits.map(|bits| bits as u32),
        varies: web.string_field(config, "bitrateMode").as_deref() != Some("constant"),
        ..Settings::new(rate, channels as usize)
    };
    Ok(Config {
        settings: match refusal {
            Some(message) => Err(message),
            None if opus.is_object() => Ok(with_opus(web, opus, plain)),
            None => Ok(plain),
        },
    })
}

/// The members of configurations that are told back if they are given.
const KNOWN: [&str; 7] = [
    "aac",
    "bitrate",
    "bitrateMode",
    "codec",
    "numberOfChannels",
    "opus",
    "sampleRate",
];

/// The members of what is said about Opus.
const KNOWN_OPUS: [&str; 8] = [
    "application",
    "complexity",
    "format",
    "frameDuration",
    "packetlossperc",
    "signal",
    "usedtx",
    "useinbandfec",
];

/// Returns the member of a dictionary that a program is told back.
fn shown(web: &Web, given: Value, name: &str) -> Value {
    let own = web.field(given, name);
    match name {
        "complexity" if own.is_undefined() => 9u32.into(),
        "opus" if own.is_object() => {
            let fields = KNOWN_OPUS.map(|name| (name, shown(web, own, name)));
            web.object_with(&fields).into()
        }
        _ => own,
    }
}

/// Answers whether a configuration is supported.
fn is_supported(web: &Web, _: Obj, args: &[Value]) -> Result {
    let config = read(web, args[0])?;
    let fields = KNOWN.map(|name| (name, shown(web, args[0], name)));
    let fields: Vec<_> = fields
        .into_iter()
        .filter(|own| !own.1.is_undefined())
        .collect();
    let answer = web.object_with(&[
        ("config", web.object_with(&fields).into()),
        ("supported", config.settings.is_ok().into()),
    ]);
    Ok(answer.into())
}

/// Makes an `AudioEncoder` for a program.
fn construct(web: &Web, proto: Obj, args: &[Value]) -> Result {
    let made = AudioEncoder(Line::new(web, args[0]));
    let interface = Interface::named("AudioEncoder");
    Ok(web.new_platform_with(proto, interface, made).into())
}

/// Tells an encoder how sound is to be encoded.
fn configure(web: &Web, this: Obj, args: &[Value]) -> Result {
    let config = read(web, args[0])?;
    let line = of::<AudioEncoder>(&this).line();
    line.check(web, "configure", false)?;
    line.state.set(State::Configured);
    line::send::<AudioEncoder>(web, this, Work::Prepare(Box::new(config)));
    Ok(Value::UNDEFINED)
}

/// Gives an encoder sound.
fn encode(web: &Web, this: Obj, args: &[Value]) -> Result {
    let line = of::<AudioEncoder>(&this).line();
    line.check(web, "encode", true)?;
    let object = args[0].as_object().expect("it was converted");
    let sound = data::<SoundData>(&object).expect("it was converted");
    let Some(piece) = sound.piece() else {
        return Err(fail_type(web, "Cannot encode closed input."));
    };
    line.waiting.set(line.waiting.get() + 1);
    line::send::<AudioEncoder>(web, this, Work::Sound(piece));
    Ok(Value::UNDEFINED)
}

/// Lets an encoder hand over all it was given, and returns a promise for that.
fn flush(web: &Web, this: Obj, _: &[Value]) -> Result {
    let line = of::<AudioEncoder>(&this).line();
    line.check(web, "flush", true)?;
    Ok(line::flush::<AudioEncoder>(web, this, Work::Flush))
}

/// What a decoder has to know about encoded sound.
#[derive(Clone, Debug)]
pub struct Description {
    /// Samples in a second.
    rate: u32,
    /// How many channels there are.
    channels: u32,
    /// The header of Opus.
    head: Vec<u8>,
}

impl Description {
    /// Describes what is made with some settings: at the rate of the input if
    /// Opus has it, and with the sound to leave out in samples of that rate, as
    /// Chrome has it.
    fn new(settings: &Settings) -> Description {
        let is_known = OPUS_RATES.contains(&settings.rate);
        let rate = if is_known { settings.rate } else { 48000 };
        let mut head = settings.head();
        let skip = settings.skip() as u32 * rate / 48000;
        head[10..12].copy_from_slice(&(skip as u16).to_le_bytes());
        Description {
            rate,
            channels: settings.channels as u32,
            head,
        }
    }

    /// Makes the `AudioDecoderConfig`.
    fn to_object(&self, web: &Web) -> Result<Obj> {
        Ok(web.object_with(&[
            ("codec", web.text("opus")),
            ("description", web.new_bytes(&self.head)?),
            ("numberOfChannels", self.channels.into()),
            ("sampleRate", self.rate.into()),
        ]))
    }
}

/// An encoded chunk, and what a decoder has to know if that is new.
pub struct Made(Chunk, Option<Description>);

impl Made {
    /// Makes what the function of a program gets.
    pub fn to_arguments(&self, web: &Web) -> [Value; 2] {
        let config = self.1.as_ref().and_then(|own| own.to_object(web).ok());
        let fields = config.map(|own| ("decoderConfig", own.into()));
        let more = web.object_with(fields.as_slice());
        [self.0.to_object(web).into(), more.into()]
    }
}

/// Encodes beside the page.
struct Machine {
    /// How sound is encoded.
    settings: Settings,
    /// What encodes.
    pieces: Pieces,
    /// The time of the first sound since the last end, in microseconds.
    start: Option<i64>,
    /// What decoders have to know, until it was told.
    news: Option<Description>,
}

impl Machine {
    /// Makes one.
    ///
    /// # Errors
    ///
    /// Fails with a message if the configuration is not supported.
    fn new(config: Config) -> std::result::Result<Machine, String> {
        let settings = config.settings?;
        Ok(Machine {
            settings,
            pieces: Pieces::new(settings),
            start: None,
            news: Some(Description::new(&settings)),
        })
    }

    /// Encodes sound. Returns nothing if it does not have the rate and channels
    /// that were agreed on.
    fn encode(&mut self, piece: &Piece) -> Option<Vec<Made>> {
        let is_ours =
            piece.rate == self.settings.rate && piece.channels as usize == self.settings.channels;
        if !is_ours {
            return None;
        }
        self.start.get_or_insert(piece.time);
        let mut packets = Vec::new();
        self.pieces.push(&piece.channels(), &mut packets);
        Some(self.told(packets))
    }

    /// Encodes what is left.
    fn finish(&mut self) -> Vec<Made> {
        let mut packets = Vec::new();
        self.pieces.finish(&mut packets);
        let made = self.told(packets);
        self.start = None;
        made
    }

    /// Turns packets into chunks.
    fn told(&mut self, packets: Vec<Packet>) -> Vec<Made> {
        let start = self.start.unwrap_or(0);
        let micros = |samples: u64| samples * 125 / 6;
        let chunk = |own: Packet| {
            let time = start.saturating_add(micros(own.start) as i64);
            let duration = micros(self.settings.samples as u64);
            let chunk = Chunk::of_sound(time, duration, own.data);
            Made(chunk, self.news.take())
        };
        packets.into_iter().map(chunk).collect()
    }
}

/// The members.
pub const CLASSES: &[Class] = &[(
    "AudioEncoder",
    &[
        call(NEW, construct),
        call("isConfigSupported", is_supported),
        call("state", line::state::<AudioEncoder>),
        call("encodeQueueSize", line::queue_size::<AudioEncoder>),
        call("configure", configure),
        call("encode", encode),
        call("flush", flush),
        call("reset", line::reset::<AudioEncoder>),
        call("close", line::close::<AudioEncoder>),
    ],
)];
