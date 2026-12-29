//! Encodes AV1.

use super::area::Area;
use super::bits::Bits;
use super::cdf::Chances;
use super::choose::{Coder, Old, Shared};
use super::head::{FRAME_UNIT, FrameHead, Layout2d, SEQUENCE_UNIT, Stream, level_of, unit};
use super::header::{Header, Said, Sequence};
use super::paint::{Tools, scaled};
use super::store::{Picture, Stored};
use super::task::{Task, split};
use super::{Decoder, grain, tables, threads};
use crate::crew::Promise;
use crate::encode::picture::{Input, Shape};
use crate::encode::rate::{Pace, Plan, Planner};
use crate::encode::search::{Field, detail};
use crate::encode::{Encode, Order, Packet, Rate, Settings, threads as count_threads};
use crate::{Broken, Frame, Layout, Meaning, Plane, Samples};
use std::sync::Arc;

/// The most pixels on a side.
const MOST_SIDE: u32 = 16384;
/// The quantizer of pictures none is given for.
const MIDDLE: u8 = 128;
/// The slot each of the seven references is read from: the last picture, that
/// of the middle layer and the golden one have one each.
const SLOTS: [u8; 7] = [0, 1, 0, 2, 0, 0, 0];

/// A picture that was encoded in one way.
struct Coded {
    /// The unit of time.
    data: Vec<u8>,
    /// What a decoder keeps.
    stored: Arc<Stored>,
    /// The slots it goes into.
    refresh: u8,
}

/// Encodes AV1.
pub struct Encoder {
    /// What the header of the sequence says.
    stream: Stream,
    /// The same as a decoder reads it.
    sequence: Arc<Sequence>,
    /// Keeps and filters pictures as a decoder does.
    decoder: Decoder,
    /// What pictures it takes.
    shape: Shape,
    /// Which pictures come from which.
    planner: Planner,
    /// Chooses steps.
    pace: Pace,
    /// Whether quantizers are given.
    is_told: bool,
    /// Whether pictures are to be done soon.
    is_live: bool,
    /// The pictures a second, about.
    speed: f64,
    /// The level that was asked for.
    asked: u8,
    /// How tiles are laid out.
    tiles: Layout2d,
    /// A picture of 8 bits in samples of 16.
    wide: Frame,
    /// The picture that is encoded.
    input: Input<u16>,
    /// The last picture, that of the middle layer and the golden one.
    olds: [Option<Arc<Old>>; 3],
    /// The last picture as a decoder shows it.
    made: Option<Arc<Frame>>,
}

impl Encoder {
    /// Makes one, or nothing if the format cannot have such pictures.
    pub fn new(settings: &Settings) -> Option<Encoder> {
        let sides = 1..=MOST_SIDE;
        let fits = sides.contains(&settings.width) && sides.contains(&settings.height);
        if !fits || !matches!(settings.depth, 8 | 10) || settings.profile > 1 {
            return None;
        }
        let layout = if settings.profile == 1 {
            Layout::Full
        } else {
            Layout::Half
        };
        let speed = if settings.frames > 0.0 {
            settings.frames.min(1000.0)
        } else {
            30.0
        };
        let size = (settings.width, settings.height);
        let stream = Stream {
            width: settings.width,
            height: settings.height,
            depth: settings.depth,
            layout,
            meaning: Meaning::UNKNOWN,
            level: level_of(settings.level, size, speed),
            layers: settings.layers.clamp(1, 3),
        };
        let pixels = settings.width as usize * settings.height as usize;
        Some(Encoder {
            sequence: Arc::new(Sequence::read(&stream.header()).ok()?),
            stream,
            decoder: Decoder::new(&[]).ok()?,
            shape: Shape {
                width: settings.width as usize,
                height: settings.height as usize,
                depth: settings.depth,
                layout,
                unit: 64,
            },
            planner: Planner::new(settings.layers),
            pace: Pace::new(settings),
            is_told: settings.rate == Rate::Quantizer,
            is_live: settings.is_live,
            speed,
            asked: settings.level,
            tiles: Layout2d::new(size, count_threads(pixels)),
            wide: Frame {
                width: settings.width,
                height: settings.height,
                depth: settings.depth,
                layout,
                meaning: Meaning::UNKNOWN,
                planes: Vec::new(),
                time: 0,
            },
            input: Input::default(),
            olds: [None, None, None],
            made: None,
        })
    }

    /// Takes a picture to encode.
    ///
    /// # Errors
    ///
    /// Fails when it does not have the size, depth or layout.
    fn take(&mut self, frame: &Frame) -> Result<(), Broken> {
        if self.shape.depth > 8 {
            return self.input.take(frame, &self.shape);
        }
        self.wide.width = frame.width;
        self.wide.height = frame.height;
        self.wide.depth = frame.depth;
        self.wide.layout = frame.layout;
        self.wide.planes.resize_with(frame.planes.len(), || Plane {
            samples: Samples::Words(Vec::new()),
            stride: 0,
        });
        for (to, from) in self.wide.planes.iter_mut().zip(&frame.planes) {
            let (Samples::Words(to_samples), Samples::Bytes(own)) =
                (&mut to.samples, &from.samples)
            else {
                return Err(Broken("the picture has another shape"));
            };
            to_samples.clear();
            to_samples.extend(own.iter().map(|&own| u16::from(own)));
            to.stride = from.stride;
        }
        self.input.take(&self.wide, &self.shape)
    }

    /// Returns the index of quantizers whose step is closest to one of
    /// [`Pace`].
    fn quantizer_of(&self, step: f64) -> u8 {
        let depth = u32::from(self.shape.depth);
        let step = step * f64::from(1 << (depth - 8));
        let (mut low, mut high) = (1, 255);
        while low < high {
            let middle = (low + high) / 2;
            if f64::from(tables::quantizer(middle, depth, false)) < step {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        low as u8
    }

    /// Encodes the picture that was taken with an index of quantizers from 1.
    ///
    /// # Errors
    ///
    /// Fails if the header cannot be read back.
    fn code(
        &mut self,
        plan: &Plan,
        fields: &[Option<Field>; 3],
        quantizer: u8,
    ) -> Result<Coded, Broken> {
        let depth = u32::from(self.shape.depth);
        let quantizers =
            [true, false].map(|is_first| tables::quantizer(quantizer.into(), depth, is_first));
        let step = quantizers[1] >> (depth - 8);
        let refresh = if plan.is_key {
            0xff
        } else {
            plan.saves
                .iter()
                .enumerate()
                .fold(0, |sum, (at, &is_saved)| sum | u8::from(is_saved) << at)
        };
        let level = (step / if plan.is_key { 14 } else { 18 }).min(63) as u8;
        let colour = level * 3 / 4;
        let strength = (step / if plan.is_key { 40 } else { 1000 }).min(12) as u8;
        let head = FrameHead {
            is_key: plan.is_key,
            refresh,
            slots: SLOTS,
            quantizer,
            filter: if quantizer < 160 { 2 } else { 0 },
            levels: [level, level, colour, colour],
            damping: 3 + quantizer / 64,
            cdef: [
                [strength, u8::from(strength > 0)],
                [strength / 2, u8::from(strength > 1)],
            ],
        };
        let layers = [u32::from(plan.layer), 0];
        let bytes = head.bytes(&self.tiles, 0);
        let said = Header::read(
            &mut Bits::new(&bytes),
            &self.sequence,
            &self.decoder.slots,
            layers,
        )?;
        let Said::New(header) = said else {
            return Err(Broken("the header of a frame was not written"));
        };
        let task = self.decoder.task(&self.sequence, header, &[]);
        let missing = Broken("a picture is missing");
        let frame = task.painted().ok_or(missing)?;
        let header = frame.header;
        let chances = match &task.primary {
            Some(stored) => stored.read()?.chances.clone(),
            None => Arc::from(Chances::first(header.quantizers.base)),
        };
        let mut picture = Picture::new(
            frame.columns * 4,
            frame.rows * 4,
            self.sequence.layout,
            &self.decoder.pictures,
        );
        let mut notes = task.room(&frame);
        let threads = count_threads(self.shape.width * self.shape.height);
        let shared = Shared {
            frame: &frame,
            input: &self.input,
            olds: std::array::from_fn(|at| {
                let is_read = plan.reads[at] && !plan.is_key;
                let old = self.olds[at].as_deref().filter(|_| is_read);
                old.zip(fields[at].as_ref())
            }),
            quantizers,
            lambda: quantizers[1] as f32 * 0.04,
            filter: head.filter,
            is_live: self.is_live,
        };
        let tiles = &header.tiles;
        let mut planes: Vec<Vec<Area>> = Vec::new();
        planes.resize_with(tiles.count(), || Vec::with_capacity(3));
        let strides = picture.strides;
        for (index, (plane, stride)) in picture.planes.iter_mut().zip(strides).enumerate() {
            let shifts = frame.shifts(index);
            let across = scaled(&tiles.columns, shifts.0, stride);
            let down = scaled(&tiles.rows, shifts.1, plane.len() / stride);
            let areas = Area::split(plane, stride, &across, &down);
            for (part, area) in planes.iter_mut().zip(areas) {
                part.push(area);
            }
        }
        let parts = split(&frame, &mut notes.cells, &mut notes.strengths);
        let mut made: Vec<(Vec<u8>, Option<Box<Chances>>)> = Vec::new();
        made.resize_with(tiles.count(), Default::default);
        let across = tiles.columns.len() - 1;
        let jobs = planes.into_iter().zip(parts).zip(&mut made).enumerate();
        threads::each(
            jobs.collect(),
            threads,
            Tools::new,
            |tools, (at, ((planes, parts), result))| {
                let (row, column) = (at / across, at % across);
                let bounds = super::block::Bounds {
                    left: tiles.columns[column],
                    right: tiles.columns[column + 1],
                    top: tiles.rows[row],
                    bottom: tiles.rows[row + 1],
                };
                let parts = (parts.cells, parts.strengths);
                let own = Box::new(Chances::clone(&chances));
                let coder = Coder::new(&shared, bounds, planes, parts, own, tools);
                let (data, chances) = coder.run();
                *result = (data, Some(chances));
            },
        );
        let kept = (0..made.len())
            .max_by_key(|&at| made[at].0.len())
            .unwrap_or_default();
        let mut after = made[kept].1.take().ok_or(Broken("a tile is missing"))?;
        after.settle();
        let mut content = head.bytes(&self.tiles, kept as u32);
        if made.len() > 1 {
            content.push(0);
        }
        for (at, (data, _)) in made.iter().enumerate() {
            if at + 1 < made.len() {
                content.extend((data.len() as u32 - 1).to_le_bytes());
            }
            content.extend_from_slice(data);
        }
        let known = Task::known(&frame, &notes, Arc::from(after));
        let picture = task.filter(&frame, picture, notes);
        let ((read, known_later), (painted, picture_later)) = (Promise::new(), Promise::new());
        read.keep(Ok(known));
        painted.keep(picture);
        let stored = Stored::new(&self.sequence, header, known_later, picture_later);
        let stored = Arc::new(stored);
        let mut data = Vec::with_capacity(content.len() + 64);
        if plan.is_key {
            unit(&mut data, SEQUENCE_UNIT, None, &self.stream.header());
        }
        let layer = (self.stream.layers > 1).then_some(plan.layer);
        unit(&mut data, FRAME_UNIT, layer, &content);
        Ok(Coded {
            data,
            stored,
            refresh,
        })
    }

    /// Keeps a picture where its plan says.
    ///
    /// # Errors
    ///
    /// Fails if the picture cannot be shown.
    fn keep(&mut self, coded: Coded, time: i64) -> Result<(), Broken> {
        let stored = &coded.stored;
        let missing = Broken("a picture is missing");
        let picture = stored.picture.wait().ok_or(missing)?;
        let threads = count_threads(self.shape.width * self.shape.height);
        let shown = grain::shown(stored, picture, self.stream.meaning, time, threads);
        self.made = Some(Arc::new(shown));
        self.decoder.keep(stored, coded.refresh.into());
        if coded.refresh == 0 {
            return Ok(());
        }
        let (width, height) = (self.shape.width, self.shape.height);
        let size = (width.next_multiple_of(64), height.next_multiple_of(64));
        let mut old = Old {
            bright: Default::default(),
            quarter: Default::default(),
        };
        old.bright.fill_from(
            &picture.planes[0],
            picture.strides[0],
            (width, height),
            size,
        );
        old.bright.quarter(&mut old.quarter, self.shape.depth);
        let old = Arc::new(old);
        for (at, place) in self.olds.iter_mut().enumerate() {
            if coded.refresh >> at & 1 == 1 {
                *place = Some(Arc::clone(&old));
            }
        }
        Ok(())
    }
}

impl Encode for Encoder {
    fn encode(&mut self, frame: &Frame, order: Order, out: &mut Vec<Packet>) -> Result<(), Broken> {
        self.take(frame)?;
        let is_other = self.made.is_none() || frame.meaning != self.stream.meaning;
        if is_other {
            self.stream.meaning = frame.meaning;
            self.stream.level = level_of(
                self.asked,
                (self.stream.width, self.stream.height),
                self.speed,
            );
            self.sequence = Arc::new(Sequence::read(&self.stream.header())?);
        }
        let plan = self.planner.next(order.is_key || is_other);
        let count = count_threads(self.shape.width * self.shape.height);
        let mut fields: [Option<Field>; 3] = [None, None, None];
        for at in 0..3 {
            let Some(old) = self.olds[at].as_ref().filter(|_| plan.reads[at]) else {
                continue;
            };
            let is_last = |own: &Arc<Old>| Arc::ptr_eq(own, old);
            if at == 0 || !self.olds[0].as_ref().is_some_and(is_last) {
                fields[at] = Some(Field::of(&self.input.quarter, &old.quarter, count));
            }
        }
        let rest = fields.iter().flatten().map(Field::rest).min();
        let work = match rest {
            Some(rest) if !plan.is_key => rest,
            _ => detail(&self.input.quarter),
        };
        let weight = match (plan.is_key, plan.saves[2]) {
            (true, _) => 1.5,
            (false, true) => 0.6,
            (false, false) => 1.0,
        };
        let mut step = self.pace.step(&plan, work, frame.time) * weight;
        let coded = loop {
            let quantizer = match self.is_told {
                true => order.quantizer.unwrap_or(MIDDLE).max(1),
                false => self.quantizer_of(step),
            };
            let coded = self.code(&plan, &fields, quantizer)?;
            let size = coded.data.len() * 8;
            let depth = u32::from(self.shape.depth);
            let own = f64::from(tables::quantizer(quantizer.into(), depth, false) >> (depth - 8));
            self.pace.spent(&plan, work, own, size);
            if !self.pace.is_too_much(&plan, size) || quantizer == 255 {
                break coded;
            }
            step = (own * 2.0).min(1828.0);
        };
        out.push(Packet {
            data: coded.data.clone(),
            time: frame.time,
            is_key: plan.is_key,
            layer: plan.layer,
        });
        self.keep(coded, frame.time)
    }

    fn flush(&mut self, _out: &mut Vec<Packet>) {}

    fn setup(&self) -> Vec<u8> {
        self.stream.setup()
    }

    fn retune(&mut self, settings: &Settings) {
        self.is_told = settings.rate == Rate::Quantizer;
        self.pace.retune(settings);
    }

    fn made(&self) -> Option<Arc<Frame>> {
        self.made.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Decode, Plane, Samples, av1::Decoder};

    /// Returns a picture of a moving pattern.
    fn picture(settings: &Settings, layout: Layout, at: u32) -> Frame {
        let (across, down) = layout.shifts();
        let planes = (0..3u32)
            .map(|plane| {
                let shifts = if plane == 0 { (0, 0) } else { (across, down) };
                let width = settings.width.div_ceil(1 << shifts.0);
                let height = settings.height.div_ceil(1 << shifts.1);
                let samples = (0..width * height).map(|place| {
                    let (x, y) = (place % width + at * 3, place / width + at);
                    ((x * 5 + y * 3 + ((x / 8) ^ (y / 8)) * 40 + plane * 70) % 256) as u16
                });
                let samples = match settings.depth {
                    8 => Samples::Bytes(samples.map(|own| own as u8).collect()),
                    _ => Samples::Words(samples.map(|own| own * 4).collect()),
                };
                Plane {
                    samples,
                    stride: width as usize,
                }
            })
            .collect();
        Frame {
            width: settings.width,
            height: settings.height,
            depth: settings.depth,
            layout,
            meaning: Meaning::UNKNOWN,
            planes,
            time: i64::from(at) * 33_333,
        }
    }

    /// Returns the samples of a picture that are shown.
    fn shown(frame: &Frame) -> Vec<u16> {
        let (across, down) = frame.layout.shifts();
        let mut all = Vec::new();
        for (plane, own) in frame.planes.iter().enumerate() {
            let shifts = if plane == 0 { (0, 0) } else { (across, down) };
            let width = frame.width.div_ceil(1 << shifts.0) as usize;
            for row in 0..frame.height.div_ceil(1 << shifts.1) as usize {
                let places = row * own.stride..row * own.stride + width;
                match &own.samples {
                    Samples::Bytes(samples) => {
                        all.extend(samples[places].iter().map(|&own| u16::from(own)));
                    }
                    Samples::Words(samples) => all.extend_from_slice(&samples[places]),
                }
            }
        }
        all
    }

    /// Encodes some pictures and checks that a decoder that only gets the
    /// packets of layers up to `highest` shows what the encoder says.
    fn again(profile: u8, depth: u8, layers: u8, highest: u8) {
        let settings = Settings {
            width: 90,
            height: 70,
            frames: 30.0,
            rate: Rate::Even(300_000),
            profile,
            level: 0,
            depth,
            layers,
            is_live: true,
        };
        let layout = if profile == 1 {
            Layout::Full
        } else {
            Layout::Half
        };
        let mut encoder = Encoder::new(&settings).expect("an encoder");
        let mut decoder = Decoder::new(&[]).expect("a decoder");
        for at in 0..9 {
            let mut packets = Vec::new();
            let frame = picture(&settings, layout, at);
            encoder
                .encode(&frame, Order::default(), &mut packets)
                .expect("a packet");
            for packet in packets.iter().filter(|own| own.layer <= highest) {
                let mut out = Vec::new();
                decoder
                    .decode(&packet.data, packet.time, &mut out)
                    .expect("a picture");
                let made = encoder.made().expect("a picture");
                assert_eq!(out.len(), 1);
                assert_eq!(shown(&out[0]), shown(&made), "picture {at}");
            }
        }
    }

    /// Both profiles and depths decode to what the encoder says.
    #[test]
    fn profiles() {
        for profile in 0..2 {
            for depth in [8, 10] {
                again(profile, depth, 1, 0);
            }
        }
    }

    /// Pictures of higher layers can be left out.
    #[test]
    fn dropped_layers() {
        for highest in 0..3 {
            again(0, 8, 3, highest);
        }
    }
}
