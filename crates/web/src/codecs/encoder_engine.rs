//! Encodes pictures beside the page, in the order in which they come.

use super::chunk::Chunk;
use super::color::ColorSpace;
use super::encoder_config::{Refusal, Setup};
use super::encoder_picture::{Target, convert};
use super::frame::Shot;
use super::line::{Job, News, Outbox};
use std::collections::VecDeque;
use video::Meaning;
use video::encode::{Encode, Kind, Order, Packet, Settings, encoder};

/// How many times of pictures are kept whose packets did not come yet.
const MOST_PENDING: usize = 256;

/// Something an encoder is to do.
pub enum Work {
    /// Get ready for pictures, or fail.
    Setup(Box<std::result::Result<Setup, Refusal>>),
    /// Encode a picture.
    Picture(Box<Shot>, Order),
    /// Hand over all that is left.
    Flush(u32),
}

/// What decoders have to know about encoded pictures.
#[derive(Clone, Debug, PartialEq)]
pub struct Described {
    /// The name of the codec.
    pub codec: String,
    /// The size of the pictures.
    pub size: (u32, u32),
    /// The size they are shown at, if the program says one.
    pub display: Option<(u32, u32)>,
    /// What their numbers mean.
    pub color: ColorSpace,
    /// What the codec has to know before.
    pub setup: Option<Vec<u8>>,
    /// The degrees the pictures are turned to the right.
    pub rotation: u32,
    /// Whether left and right change places after that.
    pub is_flipped: bool,
}

/// An encoded picture for the page.
pub struct Output {
    /// The chunk.
    pub chunk: Chunk,
    /// What decoders have to know, if that is new.
    pub described: Option<Described>,
    /// The layer of time, if it is to be told.
    pub layer: Option<u8>,
}

/// What is kept of a picture until its packet comes.
struct Pending {
    /// When it is shown.
    time: i64,
    /// For how long.
    duration: Option<u64>,
    /// What its numbers mean.
    color: ColorSpace,
    /// How it is turned.
    turn: (u32, bool),
}

/// An encoder with what it was made for.
struct Current {
    /// How pictures are to be encoded.
    setup: Setup,
    /// What encodes.
    encoder: Box<dyn Encode>,
}

/// What the thread of an encoder does.
#[derive(Default)]
pub struct Encoding {
    /// What encodes, unless it failed.
    current: Option<Current>,
    /// The pictures whose packets did not come yet.
    pending: VecDeque<Pending>,
    /// What the page was told last about the pictures.
    described: Option<Described>,
    /// What the numbers of the last picture meant and how it was turned.
    look: Option<(Meaning, (u32, bool))>,
}

impl Job for Encoding {
    type Work = Work;

    fn forget(&mut self) {
        *self = Encoding::default();
    }

    fn follow(&mut self, work: Work, out: &Outbox<Work>) {
        match work {
            Work::Setup(setup) => self.set_up(*setup, out),
            Work::Picture(shot, order) => self.encode(&shot, order, out),
            Work::Flush(number) => {
                if self.current.is_some() {
                    self.finish(out);
                    out.tell(News::Flushed(number));
                }
            }
        }
    }
}

impl Encoding {
    /// Gets ready for pictures. The encoder stays if only the number of bits or
    /// of pictures a second changes, and otherwise hands over what it has before
    /// another one starts.
    fn set_up(&mut self, setup: std::result::Result<Setup, Refusal>, out: &Outbox<Work>) {
        let is_same = |own: &Current, setup: &Setup| {
            let settings = Settings {
                rate: own.setup.settings.rate,
                frames: own.setup.settings.frames,
                is_live: own.setup.settings.is_live,
                ..setup.settings.clone()
            };
            own.setup.kind == setup.kind
                && own.setup.settings == settings
                && own.setup.layout == setup.layout
        };
        if let (Some(current), Ok(setup)) = (&mut self.current, &setup)
            && is_same(current, setup)
        {
            if current.setup.settings != setup.settings {
                current.encoder.retune(&setup.settings);
            }
            current.setup = setup.clone();
            return;
        }
        self.finish(out);
        self.current = None;
        self.look = None;
        let made = setup.and_then(|setup| {
            let encoder = encoder(setup.kind, &setup.settings);
            let failed = || ("OperationError", "Encoder creation error.".to_owned());
            let encoder = encoder.ok_or_else(failed)?;
            Ok(Current { setup, encoder })
        });
        match made {
            Ok(current) => self.current = Some(current),
            Err((name, message)) => out.tell(News::Failed(name, message.into())),
        }
    }

    /// Encodes a picture and hands over what is ready.
    fn encode(&mut self, shot: &Shot, mut order: Order, out: &Outbox<Work>) {
        let Some(current) = &mut self.current else {
            return;
        };
        out.tell(News::Taken);
        let settings = &current.setup.settings;
        let target = Target {
            width: settings.width,
            height: settings.height,
            layout: current.setup.layout,
            depth: settings.depth,
        };
        let (frame, color) = convert(shot, target);
        let turn = shot.turn();
        let look = self.look.replace((frame.meaning, turn));
        order.is_key |= look.is_some_and(|own| own != (frame.meaning, turn));
        let (time, duration) = shot.times();
        self.pending.push_back(Pending {
            time,
            duration,
            color,
            turn,
        });
        if self.pending.len() > MOST_PENDING {
            self.pending.pop_front();
        }
        let mut packets = Vec::new();
        match current.encoder.encode(&frame, order, &mut packets) {
            Ok(()) => self.show(packets, out),
            Err(_) => {
                self.current = None;
                out.tell(News::Failed("OperationError", "Encoding error.".into()));
            }
        }
    }

    /// Hands over the packets that still wait for others.
    fn finish(&mut self, out: &Outbox<Work>) {
        let mut packets = Vec::new();
        if let Some(current) = &mut self.current {
            current.encoder.flush(&mut packets);
        }
        self.show(packets, out);
    }

    /// Hands over packets.
    fn show(&mut self, packets: Vec<Packet>, out: &Outbox<Work>) {
        for packet in packets {
            let at = self.pending.iter().position(|own| own.time == packet.time);
            let Some(own) = at.and_then(|at| self.pending.remove(at)) else {
                continue;
            };
            let Some(current) = &self.current else {
                return;
            };
            let setup = &current.setup;
            let is_h264 = setup.kind == Kind::H264;
            let held = (is_h264 && !setup.is_annexb).then(|| current.encoder.setup());
            let described = Described {
                codec: setup.codec.clone(),
                size: (setup.settings.width, setup.settings.height),
                display: setup.display,
                color: own.color,
                setup: held,
                rotation: own.turn.0,
                is_flipped: own.turn.1,
            };
            let is_new = self.described.as_ref() != Some(&described);
            if is_new {
                self.described = Some(described.clone());
            }
            let data = match is_h264 && setup.is_annexb {
                true => {
                    let setup = packet.is_key.then(|| current.encoder.setup());
                    with_start_codes(&packet.data, setup.as_deref())
                }
                false => packet.data,
            };
            let made = Output {
                chunk: Chunk::video(packet.is_key, packet.time, own.duration, data),
                described: is_new.then_some(described),
                layer: setup.has_layers.then_some(packet.layer),
            };
            out.hand(News::Chunk(Box::new(made)));
        }
    }
}

/// Splits off a part of bytes whose length stands in front in so many bytes.
/// What is missing is left out.
fn split_part(bytes: &[u8], length: usize) -> Option<(&[u8], &[u8])> {
    let (head, rest) = bytes.split_at_checked(length)?;
    let size = head.iter().fold(0, |sum, own| sum << 8 | usize::from(*own));
    Some(rest.split_at(size.min(rest.len())))
}

/// Returns the parameter sets an `avcC` holds.
fn parameter_sets(setup: &[u8]) -> Vec<&[u8]> {
    let mut made = Vec::new();
    let mut rest = setup.get(5..).unwrap_or_default();
    for mask in [31, 255] {
        let Some((count, more)) = rest.split_first() else {
            break;
        };
        rest = more;
        for _ in 0..count & mask {
            let Some((part, more)) = split_part(rest, 2) else {
                return made;
            };
            made.push(part);
            rest = more;
        }
    }
    made
}

/// Puts start codes where units of H.264 have their lengths, and in front of
/// them the parameter sets of an `avcC`, if one is given.
fn with_start_codes(data: &[u8], setup: Option<&[u8]>) -> Vec<u8> {
    let mut made = Vec::with_capacity(data.len() + 64);
    let mut add = |unit: &[u8]| {
        made.extend([0, 0, 0, 1]);
        made.extend_from_slice(unit);
    };
    setup
        .map(parameter_sets)
        .into_iter()
        .flatten()
        .for_each(&mut add);
    let mut rest = data;
    while let Some((unit, more)) = split_part(rest, 4) {
        add(unit);
        rest = more;
    }
    made
}

#[cfg(test)]
mod tests {
    use super::with_start_codes;

    /// Parameter sets and units get start codes, and broken lengths do no harm.
    #[test]
    fn start_codes() {
        let setup = [1, 66, 0, 30, 255, 225, 0, 2, 0x67, 1, 1, 0, 1, 0x68];
        let made = with_start_codes(&[0, 0, 0, 2, 0x65, 9, 0, 0, 0, 9, 7], Some(&setup));
        let wanted = [
            0, 0, 0, 1, 0x67, 1, 0, 0, 0, 1, 0x68, 0, 0, 0, 1, 0x65, 9, 0, 0, 0, 1, 7,
        ];
        assert_eq!(made, wanted);
        assert_eq!(with_start_codes(&[0, 0], Some(&[1, 2])), Vec::<u8>::new());
    }
}
