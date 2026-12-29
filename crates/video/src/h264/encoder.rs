//! Encodes H.264: I and P frames of 8 bits with 4:2:0, in the constrained
//! baseline, main and high profiles.
//!
//! Each thread encodes a slice of rows of macroblocks, then the edges of the
//! whole picture are smoothed as a decoder does it. Pictures of the lowest
//! layer of time and golden ones are kept long, that of the middle layer for a
//! short time, so that a receiver may drop the higher layers.

use std::sync::Arc;

use super::cabac::first_states;
use super::cabac_writer::CabacWriter;
use super::choose::{Coder, Reference, Rows, Shared, Writer};
use super::filter::Filter;
use super::head::{Entry, Marking, NUMBER_BITS, Picture, Sets, bounds, put_unit};
use super::header::{Kind, Part};
use super::inter::View;
use super::picture::{Map, SliceNote};
use super::sets::{Scales, Sequence, Set};
use super::slice::{Canvas, color_quantizer};
use crate::encode::picture::{Bordered, Input, Shape};
use crate::encode::rate::{Pace, Plan, Planner};
use crate::encode::search::{Field, detail};
use crate::encode::{Encode, Order, Packet, Rate, Settings, threads};
use crate::vp8::pool::share_out;
use crate::{Broken, Frame, Layout, Meaning, Plane, Samples};

/// The most macroblocks on a side.
const MOST_SIDE: usize = 1055;
/// The quantizer of pictures none is given for.
const MIDDLE: u8 = 26;
/// The largest quantizer.
const MOST_QUANTIZER: u8 = 51;
/// The long term number of the golden picture, which the key frame is at first.
const GOLDEN: usize = 0;

/// A picture others may come from.
struct Old {
    /// What a decoder gets, with all of its macroblocks.
    frame: Arc<Frame>,
    /// Its brightness with a border.
    bright: Bordered<u8>,
    /// The same with a quarter of the samples in each direction.
    quarter: Bordered<u8>,
    /// What tells it apart for the smoothing of edges.
    name: u32,
    /// The number of its frame.
    number: u32,
}

/// The pictures that are kept.
#[derive(Default)]
struct Kept {
    /// Those kept long, under 0 and 1.
    long: [Option<Arc<Old>>; 2],
    /// The number of the last one of the lowest layer.
    last: usize,
    /// That of the middle layer, kept for a short time.
    middle: Option<Arc<Old>>,
}

/// Encodes H.264.
pub struct Encoder {
    /// What pictures it takes.
    shape: Shape,
    /// What the parameter sets say.
    sets: Sets,
    /// The sequence as a decoder reads it.
    sequence: Sequence,
    /// What levels are multiplied with.
    scales: Scales,
    /// What each picture is for.
    planner: Planner,
    /// Chooses steps.
    pace: Pace,
    /// Whether quantizers are given.
    is_told: bool,
    /// The picture that is encoded.
    input: Input<u8>,
    /// The pictures that are kept.
    kept: Kept,
    /// Whether there is a golden picture besides the last one.
    has_golden: bool,
    /// Whether the picture of the middle layer is kept.
    has_middle: bool,
    /// The number of the last frame that others may come from.
    number: u32,
    /// The number of the next key frame.
    key_number: u32,
    /// How many pictures were kept.
    name: u32,
    /// What is known about the macroblocks.
    map: Map,
    /// The last picture as a decoder shows it.
    made: Option<Arc<Frame>>,
    /// Pictures whose room can be used again.
    spare: Vec<Arc<Frame>>,
}

/// Returns the parameter sets as a decoder reads them.
fn read_sets(sets: &Sets) -> Option<(Sequence, Scales)> {
    let (_, sequence) = Sequence::read(&sets.sequence()).ok()?;
    let (_, set) = Set::read(&sets.picture(), |_| false).ok()?;
    let scales = set.scales(&sequence);
    Some((sequence, scales))
}

/// Returns the quantizer whose step, in the numbers of [`Pace`], is closest.
fn quantizer_of(step: f64) -> u8 {
    (6.0 * (step / 5.0).log2())
        .round()
        .clamp(0.0, MOST_QUANTIZER.into()) as u8
}

/// Returns the step of a quantizer in the numbers of [`Pace`].
fn step_of(quantizer: u8) -> f64 {
    5.0 * (f64::from(quantizer) / 6.0).exp2()
}

impl Encoder {
    /// Makes one, or nothing if the format cannot have such pictures: sizes must
    /// be even, samples of 8 bits and the profile 66, 77 or 100.
    pub fn new(settings: &Settings) -> Option<Encoder> {
        let (width, height) = (settings.width as usize, settings.height as usize);
        let is_even = width > 0 && height > 0 && width % 2 == 0 && height % 2 == 0;
        let extent = (width.div_ceil(16), height.div_ceil(16));
        if !is_even
            || extent.0.max(extent.1) > MOST_SIDE
            || settings.depth != 8
            || !matches!(settings.profile, 66 | 77 | 100)
        {
            return None;
        }
        let bounds = bounds(settings, extent)?;
        let layers = settings.layers.clamp(1, 3);
        let has_middle = layers == 3 && bounds.kept >= 2;
        let sets = Sets {
            profile: settings.profile,
            bounds,
            size: (width, height),
            frames: settings.frames,
            meaning: Meaning::UNKNOWN,
            has_gaps: has_middle,
        };
        let (sequence, scales) = read_sets(&sets)?;
        Some(Encoder {
            shape: Shape {
                width,
                height,
                depth: 8,
                layout: Layout::Half,
                unit: 16,
            },
            sets,
            sequence,
            scales,
            planner: Planner::new(layers),
            pace: Pace::new(settings),
            is_told: settings.rate == Rate::Quantizer,
            input: Input::default(),
            kept: Kept::default(),
            has_golden: bounds.kept >= 2 + usize::from(has_middle),
            has_middle,
            number: 0,
            key_number: 0,
            name: 0,
            map: Map::new(extent.0 * extent.1),
            made: None,
            spare: Vec::new(),
        })
    }

    /// Returns how many macroblocks there are in a row and in a column.
    fn extent(&self) -> (usize, usize) {
        (
            self.shape.width.div_ceil(16),
            self.shape.height.div_ceil(16),
        )
    }

    /// Returns the pictures a picture refers to, with what its slice headers say
    /// of them.
    fn list(&self, plan: &Plan) -> Vec<(Entry, Arc<Old>)> {
        let mut list = Vec::new();
        if plan.is_key {
            return list;
        }
        let kept = &self.kept;
        let long = |index: usize| {
            kept.long[index]
                .clone()
                .map(|old| (Entry::Long(index as u32), old))
        };
        if plan.reads[0] {
            list.extend(long(kept.last));
        }
        if plan.reads[2] && kept.last != GOLDEN {
            list.extend(long(GOLDEN));
        }
        if plan.reads[1]
            && let Some(old) = &kept.middle
        {
            list.push((Entry::Short(old.number), old.clone()));
        }
        list
    }

    /// Returns what becomes of a picture that is planned.
    fn marking(&self, plan: &Plan) -> Marking {
        if plan.is_key {
            return Marking::Key;
        }
        if plan.saves[0] {
            let is_golden = plan.saves[2] || !self.has_golden;
            return Marking::Long {
                index: u32::from(!is_golden),
            };
        }
        match plan.saves[1] && self.has_middle {
            true => Marking::Short,
            false => Marking::None,
        }
    }

    /// Returns room for the samples of a picture.
    fn canvas(&mut self) -> Canvas<u8> {
        let (across, down) = self.extent();
        let free = self
            .spare
            .iter_mut()
            .position(|own| Arc::get_mut(own).is_some());
        let old = free.and_then(|at| Arc::into_inner(self.spare.swap_remove(at)));
        self.spare.truncate(4);
        let mut old = old.into_iter().flat_map(|frame| frame.planes);
        let planes = [16, 8, 8].map(|side| {
            let mut samples = match old.next().map(|plane| plane.samples) {
                Some(Samples::Bytes(samples)) => samples,
                _ => Vec::new(),
            };
            samples.resize(across * down * side * side, 0);
            samples
        });
        Canvas {
            planes,
            strides: [across * 16, across * 8, across * 8],
        }
    }

    /// Encodes the picture that was taken into a canvas, and returns the units
    /// of its slices.
    fn code(
        &mut self,
        picture: &Picture,
        list: &[(Entry, Arc<Old>)],
        field: Option<&Field>,
        canvas: &mut Canvas<u8>,
    ) -> Vec<u8> {
        let (across, down) = self.extent();
        let references: Vec<Reference> = list
            .iter()
            .map(|(_, old)| {
                let planes = std::array::from_fn(|at| {
                    let plane = &old.frame.planes[at];
                    let side = if at == 0 { 16 } else { 8 };
                    View {
                        samples: match &plane.samples {
                            Samples::Bytes(samples) => &samples[..],
                            Samples::Words(_) => &[],
                        },
                        stride: plane.stride,
                        width: across * side,
                        height: down * side,
                        strips: None,
                    }
                });
                Reference {
                    planes,
                    bright: &old.bright,
                }
            })
            .collect();
        let quantizer = usize::from(picture.quantizer);
        let lambda = ((f64::from(picture.quantizer) - 12.0) / 6.0).exp2();
        let shared = Shared {
            input: &self.input,
            list: &references,
            field,
            scales: &self.scales,
            quantizer,
            color_quantizer: color_quantizer(quantizer as i32, 0, 0) as usize,
            price: ((16.0 * lambda).round() as u32).max(8),
            width: across,
            is_high: self.sets.profile == 100,
            is_arithmetic: picture.is_arithmetic,
            vertical: self.sets.bounds.vertical,
        };
        let count = threads(self.shape.width * self.shape.height).min(down);
        let rows = down.div_ceil(count);
        let blocks = rows * across;
        let mut units = vec![Vec::new(); down.div_ceil(rows)];
        let [bright, blue, red] = &mut canvas.planes;
        let map = &mut self.map;
        let jobs = units
            .iter_mut()
            .zip(bright.chunks_mut(blocks * 256))
            .zip(blue.chunks_mut(blocks * 64))
            .zip(red.chunks_mut(blocks * 64))
            .zip(map.blocks.chunks_mut(blocks))
            .zip(map.motion[0].chunks_mut(blocks))
            .zip(map.indexes.chunks_mut(blocks))
            .zip(map.steps[0].chunks_mut(blocks))
            .enumerate();
        share_out(count, jobs, || {
            |(at, (((((((unit, bright), blue), red), blocks), motion), indexes), steps))| {
                let first = at * rows;
                let mut head = picture.head(first * across);
                let writer = if shared.is_arithmetic {
                    head.align_ones();
                    let states =
                        first_states(usize::from(!picture.is_key), picture.quantizer.into());
                    Writer::Arithmetic(Box::new(CabacWriter::new(head.into_bytes(), states)))
                } else {
                    Writer::Plain(head, 0)
                };
                let own = Rows {
                    planes: [bright, blue, red],
                    blocks,
                    motion,
                    indexes,
                    steps,
                };
                *unit = Coder::new(&shared, own, writer, at as u16 + 1, first).run();
            }
        });
        let note = SliceNote {
            names: std::array::from_fn(|_| {
                std::array::from_fn(|at| list.get(at).map_or(0, |(_, old)| old.name))
            }),
            kind: if picture.is_key { Kind::I } else { Kind::P },
            filter: 0,
            filter_offsets: [0; 2],
        };
        let notes = vec![note; units.len()];
        super::wide::wide(
            #[inline(always)]
            || {
                Filter {
                    sequence: &self.sequence,
                    canvas,
                    map: &self.map,
                    notes: &notes,
                    part: Part::Frame,
                    is_adaptive: false,
                    plane: 0,
                }
                .run();
            },
        );
        let mut data = Vec::new();
        for unit in units {
            put_unit(picture.unit(), &unit, &mut data);
        }
        data
    }

    /// Keeps a picture as its marking says.
    fn keep(&mut self, marking: Marking, frame: &Arc<Frame>) {
        if matches!(marking, Marking::None) {
            return;
        }
        let (across, down) = self.extent();
        let size = (across * 16, down * 16);
        self.name = self.name.wrapping_add(1);
        let mut old = Old {
            frame: frame.clone(),
            bright: Bordered::default(),
            quarter: Bordered::default(),
            name: (self.name & 0xff_ffff) << 2 | 3,
            number: self.number,
        };
        old.bright.fill(&frame.planes[0], size, size);
        old.bright.quarter(&mut old.quarter, 8);
        let old = Arc::new(old);
        let kept = &mut self.kept;
        match marking {
            Marking::None => {}
            Marking::Key => {
                *kept = Kept {
                    long: [Some(old), None],
                    ..Kept::default()
                };
            }
            Marking::Short => kept.middle = Some(old),
            Marking::Long { index } => {
                let index = index as usize;
                kept.long[index] = Some(old);
                kept.last = index;
            }
        }
    }
}

impl Encode for Encoder {
    fn encode(&mut self, frame: &Frame, order: Order, out: &mut Vec<Packet>) -> Result<(), Broken> {
        self.input.take(frame, &self.shape)?;
        let is_new = frame.meaning != self.sets.meaning;
        if is_new {
            self.sets.meaning = frame.meaning;
            (self.sequence, self.scales) =
                read_sets(&self.sets).ok_or(Broken("the parameter sets are broken"))?;
        }
        let plan = self.planner.next(order.is_key || is_new);
        let list = self.list(&plan);
        let count = threads(self.shape.width * self.shape.height);
        let field = list
            .first()
            .map(|(_, old)| Field::of(&self.input.quarter, &old.quarter, count));
        let work = field
            .as_ref()
            .map_or_else(|| detail(&self.input.quarter), Field::rest);
        let mut step = self.pace.step(&plan, work, frame.time);
        let number = match plan.is_key {
            true => 0,
            false => (self.number + 1) % (1 << NUMBER_BITS),
        };
        let marking = self.marking(&plan);
        let mut canvas = self.canvas();
        let data = loop {
            let quantizer = match self.is_told {
                true => order.quantizer.unwrap_or(MIDDLE).min(MOST_QUANTIZER),
                false => quantizer_of(step),
            };
            let picture = Picture {
                is_key: plan.is_key,
                number,
                key_number: self.key_number,
                list: list.iter().map(|(entry, _)| *entry).collect(),
                marking,
                quantizer,
                is_arithmetic: self.sets.profile != 66,
            };
            let data = self.code(&picture, &list, field.as_ref(), &mut canvas);
            let size = data.len() * 8;
            self.pace.spent(&plan, work, step_of(quantizer), size);
            if !self.pace.is_too_much(&plan, size) || quantizer == MOST_QUANTIZER {
                break data;
            }
            step = (step * 2.0).min(step_of(MOST_QUANTIZER));
        };
        if plan.is_key {
            self.key_number = (self.key_number + 1) % 65536;
        }
        if !matches!(marking, Marking::None) {
            self.number = number;
        }
        let planes = canvas.planes.into_iter().zip(canvas.strides);
        let made = Arc::new(Frame {
            width: self.shape.width as u32,
            height: self.shape.height as u32,
            depth: 8,
            layout: Layout::Half,
            meaning: self.sets.meaning,
            planes: planes
                .map(|(samples, stride)| Plane {
                    samples: Samples::Bytes(samples),
                    stride,
                })
                .collect(),
            time: frame.time,
        });
        drop(list);
        self.keep(marking, &made);
        self.spare.push(made.clone());
        self.made = Some(made);
        out.push(Packet {
            data,
            time: frame.time,
            is_key: plan.is_key,
            layer: plan.layer,
        });
        Ok(())
    }

    fn flush(&mut self, _out: &mut Vec<Packet>) {}

    fn setup(&self) -> Vec<u8> {
        self.sets.setup()
    }

    fn retune(&mut self, settings: &Settings) {
        self.is_told = settings.rate == Rate::Quantizer;
        self.pace.retune(settings);
    }

    fn made(&self) -> Option<Arc<Frame>> {
        self.made.clone()
    }
}

/// Encodes and decodes again.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::Decode;
    use crate::h264::Decoder;

    /// Returns a picture of shapes that move.
    fn picture(width: usize, height: usize, at: usize) -> Frame {
        let planes = [
            (width, height),
            (width / 2, height / 2),
            (width / 2, height / 2),
        ]
        .into_iter()
        .enumerate()
        .map(|(plane, (width, height))| {
            let sample = |place: usize| {
                let (x, y) = (place % width + at * 2, place / width + at);
                let shape = if (x / 8 + y / 8) % 3 == 0 { 90 } else { 0 };
                (shape + x * 2 + y * (plane + 1) + x * y % 7) as u8
            };
            Plane {
                samples: Samples::Bytes((0..width * height).map(sample).collect()),
                stride: width,
            }
        })
        .collect();
        Frame {
            width: width as u32,
            height: height as u32,
            depth: 8,
            layout: Layout::Half,
            meaning: Meaning::UNKNOWN,
            planes,
            time: at as i64 * 33_333,
        }
    }

    /// Returns the samples that are shown.
    fn shown(frame: &Frame) -> Vec<u8> {
        let mut out = Vec::new();
        for (at, plane) in frame.planes.iter().enumerate() {
            let shift = u32::from(at > 0);
            let (width, height) = (frame.width >> shift, frame.height >> shift);
            let Samples::Bytes(samples) = &plane.samples else {
                continue;
            };
            for row in samples.chunks(plane.stride).take(height as usize) {
                out.extend_from_slice(&row[..width as usize]);
            }
        }
        out
    }

    /// Encodes some pictures and checks what a decoder shows of those up to a
    /// layer of time.
    fn run(profile: u8, layers: u8, top: u8) {
        let settings = Settings {
            width: 90,
            height: 70,
            frames: 30.0,
            rate: Rate::Even(300_000),
            profile,
            level: 0,
            depth: 8,
            layers,
            is_live: true,
        };
        let mut encoder = Encoder::new(&settings).expect("the settings are fine");
        let mut decoder = Decoder::new(&encoder.setup()).expect("the setup is fine");
        for at in 0..24 {
            let frame = picture(90, 70, at);
            let mut packets = Vec::new();
            encoder
                .encode(&frame, Order::default(), &mut packets)
                .expect("the picture fits");
            let made = encoder.made().expect("there is a picture");
            if packets[0].layer > top {
                continue;
            }
            let mut out = Vec::new();
            decoder
                .decode(&packets[0].data, packets[0].time, &mut out)
                .expect("the packet is fine");
            assert!(!decoder.was_damaged());
            let last = out.last().expect("a picture is shown at once");
            assert_eq!(shown(last), shown(&made), "picture {at} of {profile}");
        }
    }

    /// Every profile is decoded to what the encoder says.
    #[test]
    fn profiles() {
        for profile in [66, 77, 100] {
            run(profile, 1, 0);
        }
    }

    /// Noise, small pictures, the finest and the coarsest quantizers and a
    /// change of what samples mean are decoded to what the encoder says.
    #[test]
    fn extremes() {
        let mut state = 1u64;
        for (width, height) in [(2, 2), (16, 16), (34, 18), (176, 144)] {
            for (profile, quantizer) in [(66, 0), (66, 51), (77, 0), (100, 0), (100, 30)] {
                let settings = Settings {
                    width: width as u32,
                    height: height as u32,
                    frames: 0.0,
                    rate: Rate::Quantizer,
                    profile,
                    level: 10,
                    depth: 8,
                    layers: 1,
                    is_live: true,
                };
                let mut encoder = Encoder::new(&settings).expect("the settings are fine");
                let mut decoder = Decoder::new(&encoder.setup()).expect("the setup is fine");
                for at in 0..8 {
                    let mut frame = picture(width, height, at);
                    if at % 3 != 0 {
                        for plane in &mut frame.planes {
                            if let Samples::Bytes(samples) = &mut plane.samples {
                                for sample in samples {
                                    state ^= state << 13;
                                    state ^= state >> 7;
                                    state ^= state << 17;
                                    *sample = if at % 3 == 1 {
                                        state as u8
                                    } else {
                                        (state & 1) as u8 * 255
                                    };
                                }
                            }
                        }
                    }
                    if at >= 5 {
                        frame.meaning.primaries = 1;
                        frame.meaning.is_full = true;
                    }
                    let order = Order {
                        quantizer: Some(quantizer),
                        ..Order::default()
                    };
                    let mut packets = Vec::new();
                    encoder
                        .encode(&frame, order, &mut packets)
                        .expect("the picture fits");
                    assert_eq!(packets[0].is_key, at == 0 || at == 5);
                    if at == 5 {
                        decoder = Decoder::new(&encoder.setup()).expect("the setup is fine");
                    }
                    let mut out = Vec::new();
                    decoder
                        .decode(&packets[0].data, packets[0].time, &mut out)
                        .expect("the packet is fine");
                    assert!(!decoder.was_damaged());
                    let last = out.last().expect("a picture is shown at once");
                    let made = encoder.made().expect("there is a picture");
                    assert_eq!(
                        shown(last),
                        shown(&made),
                        "{width}x{height} {profile} {quantizer} {at}"
                    );
                }
            }
        }
    }

    /// Pictures of higher layers can be left out.
    #[test]
    fn layers() {
        for layers in [2, 3] {
            for top in 0..layers {
                run(100, layers, top);
                run(66, layers, top);
            }
        }
    }
}
