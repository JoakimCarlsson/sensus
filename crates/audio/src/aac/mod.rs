//! AAC with its low complexity, SBR and PS, as ISO/IEC 14496-3 describes it.

mod bank;
pub(crate) mod bits;
mod config;
mod couple;
mod qmf;
mod render;
mod replica;
mod stream;
mod tables;
mod tools;
mod upper;
mod widen;

use crate::{Broken, Decode, Sound};
use bank::{Bank, Past};
use bits::Bits;
use config::{Config, Kind, Place, numbered, read_program};
use couple::Coupling;
use render::Banks;
use stream::{Bands, Info, Stream};
use tools::{Middle, Predictors, copy_left, split_middle};
use upper::Upper;

pub use config::Header;

/// Where the noise starts.
const NOISE_SEED: u32 = 0x1f2e_3d4c;

/// One channel of an element.
struct Channel {
    /// What its frame holds.
    stream: Stream,
    /// What it needs of the frames before.
    past: Past,
    /// The predictors, for the main profile.
    predictors: Option<Predictors>,
    /// The samples of the frame.
    samples: Vec<f32>,
}

impl Channel {
    /// Starts a channel.
    fn new(config: &Config) -> Self {
        Self {
            stream: Stream::new(config.lines),
            past: Past::new(config.lines),
            predictors: config.main.then(Predictors::new),
            samples: vec![0.0; config.lines],
        }
    }
}

/// An element that holds channels.
struct Element {
    /// What it is and where it is heard.
    place: Place,
    /// Its channels.
    channels: Vec<Channel>,
    /// Which channels of the sound they are.
    outputs: [usize; 2],
    /// The number it had in this frame, if it was there.
    tag: Option<u8>,
    /// What makes its high subbands, if anything does.
    upper: Option<Box<Upper>>,
}

impl Element {
    /// Returns how many channels it has in the output.
    fn count(&self) -> usize {
        match &self.upper {
            Some(upper) => upper.outputs.len(),
            None => self.place.count(),
        }
    }

    /// Reads an element of one channel.
    fn read_single(&mut self, bits: &mut Bits, tools: &mut Shared) -> Result<(), Broken> {
        let Shared {
            bands,
            config,
            noise,
            ..
        } = tools;
        let channel = &mut self.channels[0];
        channel.stream.read(bits, bands, config.main, None, noise)?;
        if let Some(predictors) = &mut channel.predictors {
            predictors.run(&mut channel.stream, bands);
        }
        Ok(())
    }

    /// Reads an element of two channels.
    fn read_pair(&mut self, bits: &mut Bits, tools: &mut Shared) -> Result<(), Broken> {
        let Shared {
            bands,
            config,
            noise,
            ..
        } = tools;
        let [left, right] = &mut self.channels[..] else {
            return Err(Broken("no pair"));
        };
        let mut middle: Middle = 0;
        let mut shared = None;
        if bits.flag() {
            let info = Info::read(bits, bands, config.main, true)?;
            let groups = info.groups.iter().filter(|&&count| count > 0).count();
            let count = groups * info.bands;
            middle = match bits.take(2) {
                0 => 0,
                1 => (0..count).fold(0, |all, at| all | Middle::from(bits.flag()) << at),
                2 => Middle::MAX,
                _ => return Err(Broken("no such stereo")),
            };
            shared = Some(info);
        }
        let shared = shared.as_ref();
        left.stream.read(bits, bands, config.main, shared, noise)?;
        right.stream.read(bits, bands, config.main, shared, noise)?;
        if let Some(info) = shared {
            right.stream.info.echoes[0] = info.echoes[1].clone();
            split_middle(&mut left.stream, &mut right.stream, bands, middle);
        }
        if let Some(predictors) = &mut left.predictors {
            predictors.run(&mut left.stream, bands);
        }
        if let Some(predictors) = &mut right.predictors {
            predictors.run(&mut right.stream, bands);
        }
        copy_left(&left.stream, &mut right.stream, bands, middle);
        Ok(())
    }

    /// Turns lines into samples.
    fn run(&mut self, bank: &mut Bank, tools: &Shared, couplings: &[Coupling]) {
        let bands = &tools.bands;
        let tag = self.tag.filter(|_| self.place.kind != Kind::Low);
        let coupled = |channel| {
            let wanted = (self.place.kind == Kind::Pair, tag, channel);
            couplings
                .iter()
                .filter(|coupling| coupling.used)
                .flat_map(move |coupling| {
                    coupling.gains(wanted).map(move |gains| (coupling, gains))
                })
        };
        for (at, channel) in self.channels.iter_mut().enumerate() {
            let Channel {
                stream,
                past,
                samples,
                ..
            } = channel;
            if self.tag.is_none() {
                stream.lines.fill(0.0);
                stream.filters.clear();
                stream.info.echoes[0] = None;
            }
            if let Some(echo) = stream.info.echoes[0].take() {
                bank.predict(stream, bands, past, &echo);
            }
            for (coupling, gains) in coupled(at).filter(|(coupling, _)| coupling.early()) {
                coupling.add_lines(stream, bands, gains);
            }
            for filter in &stream.filters {
                filter.run(&mut stream.lines, bands, &stream.info);
            }
            for (coupling, gains) in coupled(at).filter(|(coupling, _)| coupling.late()) {
                coupling.add_lines(stream, bands, gains);
            }
            bank.run(stream, past, samples);
            for (coupling, gains) in coupled(at) {
                coupling.add_samples(samples, gains);
            }
            if tools.config.echo {
                past.hear(samples);
            }
        }
    }
}

/// What all elements of a stream share.
struct Shared {
    /// How the stream is set up.
    config: Config,
    /// How lines are grouped.
    bands: Bands,
    /// The state of the noise.
    noise: u32,
}

/// Decodes the packets of a stream, each of which is a raw data block.
pub struct Decoder {
    /// What all elements share.
    shared: Shared,
    /// The filter bank.
    bank: Bank,
    /// The elements that are heard.
    elements: Vec<Element>,
    /// The elements that are added to others.
    couplings: Vec<Coupling>,
    /// The filter banks for high subbands, if there are any.
    banks: Option<Banks>,
    /// The element that was read last.
    last: Option<usize>,
}

impl Decoder {
    /// Prepares to decode a stream that an AudioSpecificConfig describes.
    ///
    /// # Errors
    ///
    /// Fails when it is broken or of a kind that browsers do not play.
    pub fn new(setup: &[u8]) -> Result<Self, Broken> {
        let config = Config::read(setup)?;
        let mut decoder = Self {
            bank: Bank::new(config.lines),
            shared: Shared {
                bands: Bands::new(config.rate, config.lines),
                config,
                noise: NOISE_SEED,
            },
            elements: Vec::new(),
            couplings: Vec::new(),
            banks: None,
            last: None,
        };
        decoder.arrange();
        Ok(decoder)
    }

    /// Makes the elements that the set up lists.
    fn arrange(&mut self) {
        let config = &self.shared.config;
        let places = &config.places;
        let all = places
            .iter()
            .flat_map(|place| &place.channels[..place.count()]);
        let all: Vec<u8> = all.copied().collect();
        let output = |channel: u8| all.iter().filter(|&&other| other < channel).count();
        self.elements = places
            .iter()
            .map(|&place| Element {
                place,
                channels: (0..place.count()).map(|_| Channel::new(config)).collect(),
                outputs: place.channels.map(output),
                tag: None,
                upper: None,
            })
            .collect();
        self.last = None;
        if self.shared.config.replicated == Some(true) {
            self.replicate();
        }
    }

    /// Prepares all elements for high subbands.
    fn replicate(&mut self) {
        let config = &self.shared.config;
        let banks = self.banks.insert(Banks::new(config.halved));
        let widened = config.widened == Some(true) && self.elements.len() == 1;
        for element in &mut self.elements {
            let kind = element.place.kind;
            let widened = widened && kind == Kind::Single;
            let count = element.place.count();
            let upper = Upper::new(config.rate, config.lines, count, widened, banks);
            element.upper = Some(Box::new(upper));
            if widened {
                element.outputs = [0, 1];
            }
        }
    }

    /// Reads what fills a packet up to a place, which may be about high subbands.
    fn read_filling(&mut self, bits: &mut Bits, end: usize) {
        if end < bits.at() + 8 {
            return;
        }
        let kind = bits.take(4);
        let Some(at) = self.last.filter(|_| matches!(kind, 13 | 14)) else {
            return;
        };
        let config = &mut self.shared.config;
        let open = config.replicated.is_none();
        if open || (config.replicated == Some(true) && config.widened.is_none()) {
            config.replicated = Some(true);
            let single = self.elements.len() == 1 && self.elements[0].place.count() == 1;
            config.widened = config.widened.or(Some(single));
            self.replicate();
        }
        if let Some(upper) = &mut self.elements[at].upper {
            upper.read(bits, kind == 14, end);
        }
    }

    /// Finds the element that one in the stream is, and says it was there.
    fn find(&mut self, kind: Kind, tag: u8) -> Option<usize> {
        if self.elements.is_empty() {
            let number = 1 + u32::from(kind == Kind::Pair);
            self.shared.config.places = numbered(number).unwrap_or_default();
            self.arrange();
        }
        let fits = |element: &Element| {
            let place = element.place;
            element.tag.is_none() && place.kind == kind && place.tag.is_none_or(|own| own == tag)
        };
        let at = self.elements.iter().position(fits)?;
        self.elements[at].tag = Some(tag);
        self.last = Some(at);
        Some(at)
    }

    /// Reads all elements of a packet, and tells whether any is heard.
    fn read(&mut self, bits: &mut Bits) -> Result<bool, Broken> {
        let mut heard = false;
        loop {
            let id = bits.take(3);
            if bits.over() {
                return Err(Broken("packet cut off"));
            }
            match id {
                0 | 1 | 3 => {
                    let kind = [Kind::Single, Kind::Pair, Kind::Low, Kind::Low][id as usize];
                    let tag = bits.take(4) as u8;
                    let at = self.find(kind, tag).ok_or(Broken("element out of place"))?;
                    let element = &mut self.elements[at];
                    match kind {
                        Kind::Pair => element.read_pair(bits, &mut self.shared)?,
                        _ => element.read_single(bits, &mut self.shared)?,
                    }
                    heard = true;
                }
                2 => {
                    let tag = bits.take(4) as u8;
                    let known = self
                        .couplings
                        .iter()
                        .position(|coupling| coupling.tag == tag);
                    let at = known.unwrap_or_else(|| {
                        self.couplings.push(Coupling::new(tag, &self.shared.config));
                        self.couplings.len() - 1
                    });
                    let Shared {
                        config,
                        bands,
                        noise,
                    } = &mut self.shared;
                    self.couplings[at].read(bits, bands, config.main, noise)?;
                }
                4 => {
                    bits.skip(4);
                    let aligned = bits.flag();
                    let mut count = bits.take(8);
                    if count == 255 {
                        count += bits.take(8);
                    }
                    if aligned {
                        bits.align();
                    }
                    bits.skip(8 * count as usize);
                }
                5 => {
                    let places = read_program(bits)?;
                    if self.elements.is_empty() {
                        self.shared.config.places = places;
                        self.arrange();
                    }
                }
                6 => {
                    let mut count = bits.take(4);
                    if count == 15 {
                        count = 14 + bits.take(8);
                    }
                    let end = bits.at() + 8 * count as usize;
                    self.read_filling(bits, end);
                    bits.go(end);
                }
                _ => return Ok(heard),
            }
        }
    }
}

impl Decode for Decoder {
    fn decode(&mut self, data: &[u8], out: &mut Sound) -> Result<(), Broken> {
        for element in &mut self.elements {
            element.tag = None;
            if let Some(upper) = &mut element.upper {
                upper.start();
            }
        }
        for coupling in &mut self.couplings {
            coupling.used = false;
        }
        self.last = None;
        if !self.read(&mut Bits::new(data))? {
            return Ok(());
        }
        self.shared.config.replicated.get_or_insert(false);
        self.shared.config.widened.get_or_insert(false);
        for coupling in self.couplings.iter_mut().filter(|coupling| coupling.used) {
            coupling.run(&mut self.bank, &self.shared.bands);
        }
        let count = self.elements.iter().map(Element::count).sum();
        if out.is_empty() {
            let config = &self.shared.config;
            let doubled = config.replicated == Some(true) && !config.halved;
            out.rate = config.rate << u32::from(doubled);
            out.channels = vec![Vec::new(); count];
        }
        if out.channels.len() != count {
            return Err(Broken("channels changed"));
        }
        for element in &mut self.elements {
            element.run(&mut self.bank, &self.shared, &self.couplings);
            let Element {
                channels,
                outputs,
                upper,
                ..
            } = element;
            if let (Some(upper), Some(banks)) = (upper, &mut self.banks) {
                for (at, channel) in channels.iter().enumerate() {
                    upper.run(at, &channel.samples, banks);
                }
                for (samples, &output) in upper.outputs.iter().zip(&*outputs) {
                    out.channels[output].extend_from_slice(samples);
                }
                continue;
            }
            for (channel, &output) in channels.iter().zip(&*outputs) {
                out.channels[output].extend_from_slice(&channel.samples);
            }
        }
        Ok(())
    }

    fn reset(&mut self) {
        self.shared.noise = NOISE_SEED;
        self.couplings.clear();
        self.arrange();
    }
}
