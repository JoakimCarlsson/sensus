//! Encodes VP9.

use super::chances::{Chances, Counts};
use super::choose::{Coder, Shared};
use super::finish::{Finish, canvases, make_strips};
use super::forward::Prices;
use super::frame::{adapted, limits};
use super::header::{ANY_FILTER, ANY_SIZE, Format, Header, Kept, Pairs, meaning};
use super::pixel::Pixel;
use super::put::{Frames, Nowhere, Record, Sink, put_chances, put_tile};
use super::tables::{FIRST_STEPS, STEPS};
use super::tile::{Part, Plan as Tiles, Tile};
use crate::encode::measure::Measure;
use crate::encode::picture::{Bordered, Input, Shape};
use crate::encode::rate::{Pace, Plan, Planner};
use crate::encode::search::{Field, detail};
use crate::encode::{Encode, Order, Packet, Rate, Settings, threads};
use crate::vp8::pool::{Pool, share_out};
use crate::vp8::reference::{Layer, Reference};
use crate::vp8::writer::Writer;
use crate::{Broken, Frame, Layout, Meaning};
use std::sync::Arc;

/// The most pixels on a side.
const MOST_SIDE: u32 = 16384;
/// The most pixels of a picture that the decoder takes.
const MOST_PIXELS: u64 = 1 << 28;
/// The quantizer of pictures none is given for.
const MIDDLE: u8 = 80;
/// What a bit is worth in squares of differences, next to the square of a step
/// of a transform that keeps lengths.
const LAMBDA: f32 = 0.12;
/// What a bit is worth in 16ths of a difference of frequencies, next to the step
/// of a coefficient.
const WEIGHT: f32 = 0.8;

/// The levels of the format: their number, the most pixels of a picture and the
/// most pixels a second.
const LEVELS: [(u8, u64, u64); 14] = [
    (10, 36_864, 829_440),
    (11, 73_728, 2_764_800),
    (20, 122_880, 4_608_000),
    (21, 245_760, 9_216_000),
    (30, 552_960, 20_736_000),
    (31, 983_040, 36_864_000),
    (40, 2_228_224, 83_558_400),
    (41, 2_228_224, 160_432_128),
    (50, 8_912_896, 311_951_360),
    (51, 8_912_896, 588_251_136),
    (52, 8_912_896, 1_176_502_272),
    (60, 35_651_584, 1_176_502_272),
    (61, 35_651_584, 2_353_004_544),
    (62, 35_651_584, 4_706_009_088),
];

/// A picture others may come from.
pub(super) struct Old<P> {
    /// What a decoder gets.
    frame: Arc<Frame>,
    /// Its brightness with a border.
    pub bright: Bordered<P>,
    /// The same with a quarter of the samples in each direction.
    quarter: Bordered<u8>,
}

/// What a later picture needs to know of one.
struct Last {
    /// Its blocks.
    parts: Vec<Part>,
    /// Whether it is a key frame.
    is_key: bool,
}

/// How colours are told in the format: the number of their space and whether
/// samples use all their numbers.
type Color = (u32, bool);

/// A picture that was encoded in one way.
struct Coded {
    /// The bytes.
    data: Vec<u8>,
    /// What a decoder gets.
    frame: Frame,
    /// The chances after it.
    chances: Chances,
    /// What later pictures need to know.
    last: Last,
}

/// Puts bits that are as they are.
#[derive(Default)]
struct Head {
    /// The bytes.
    data: Vec<u8>,
    /// How many bits were put.
    count: usize,
}

impl Head {
    /// Puts a bit.
    fn flag(&mut self, bit: bool) {
        if self.count.is_multiple_of(8) {
            self.data.push(0);
        }
        if let Some(last) = self.data.last_mut() {
            *last |= u8::from(bit) << (7 - self.count % 8);
        }
        self.count += 1;
    }

    /// Puts a number.
    fn number(&mut self, value: u32, count: u32) {
        for at in (0..count).rev() {
            self.flag(value >> at & 1 == 1);
        }
    }
}

/// Encodes VP9 with samples of one kind.
pub(super) struct Encoder<P> {
    /// What pictures it takes.
    shape: Shape,
    /// The profile.
    profile: u8,
    /// The level.
    level: u8,
    /// How many layers of time there are.
    layers: u8,
    /// Plans pictures.
    planner: Planner,
    /// Chooses steps.
    pace: Pace,
    /// Whether quantizers are given.
    is_told: bool,
    /// The picture that is encoded.
    input: Input<P>,
    /// The chances frames with references start with.
    chances: Chances,
    /// The last picture, that of the middle layer and the golden one.
    olds: [Option<Arc<Old<P>>>; 3],
    /// What is known about the last picture of the layers up to each one.
    recent: [Option<Arc<Last>>; 3],
    /// How the colours of the last picture were told and what they mean.
    color: Option<(Color, Meaning)>,
    /// The last picture as a decoder shows it.
    made: Option<Arc<Frame>>,
    /// Pictures whose room can be used again.
    pool: Pool,
    /// Room for the samples of columns of tiles.
    strips: Vec<Vec<crate::Plane>>,
}

/// Makes an encoder, or nothing if the format cannot have such pictures.
pub(crate) fn encoder(settings: &Settings) -> Option<Box<dyn Encode>> {
    let sides = 1..=MOST_SIDE;
    let pixels = u64::from(settings.width) * u64::from(settings.height);
    let fits = sides.contains(&settings.width) && sides.contains(&settings.height);
    let layout = match settings.profile {
        0 | 2 => Layout::Half,
        1 | 3 => Layout::Full,
        _ => return None,
    };
    let is_deep = settings.profile >= 2;
    let depths: &[u8] = if is_deep { &[10, 12] } else { &[8] };
    if !fits || pixels > MOST_PIXELS || !depths.contains(&settings.depth) {
        return None;
    }
    Some(if is_deep {
        Box::new(Encoder::<u16>::new(settings, layout))
    } else {
        Box::new(Encoder::<u8>::new(settings, layout))
    })
}

/// Returns the level of pictures of some size and number a second.
fn level_of(settings: &Settings) -> u8 {
    let pixels = u64::from(settings.width) * u64::from(settings.height);
    let frames = if settings.frames > 0.0 {
        settings.frames
    } else {
        30.0
    };
    let speed = (pixels as f64 * frames) as u64;
    let found = LEVELS.iter().find(|own| pixels <= own.1 && speed <= own.2);
    found.map_or(62, |own| own.0)
}

/// Returns how the colours of a picture are told as well as the format can.
fn color_of(meaning: Meaning, layout: Layout) -> Color {
    let space = match meaning.matrix {
        0 if layout == Layout::Full => return (7, true),
        1 => 2,
        5 | 6 => 1,
        7 => 4,
        9 | 10 => 5,
        _ => 0,
    };
    (space, meaning.is_full)
}

/// Returns how strongly edges are smoothed for a step of 8 bits.
fn strength_of(step: u16) -> u32 {
    (u32::from(step) / 10 + 2).min(63)
}

impl<P: Pixel + Measure> Encoder<P> {
    /// Makes one.
    fn new(settings: &Settings, layout: Layout) -> Encoder<P> {
        Encoder {
            shape: Shape {
                width: settings.width as usize,
                height: settings.height as usize,
                depth: settings.depth,
                layout,
                unit: 64,
            },
            profile: settings.profile,
            level: match settings.level {
                0 => level_of(settings),
                own => own,
            },
            layers: settings.layers.clamp(1, 3),
            planner: Planner::new(settings.layers),
            pace: Pace::new(settings),
            is_told: settings.rate == Rate::Quantizer,
            input: Input::default(),
            chances: Chances::default(),
            olds: [None, None, None],
            recent: [None, None, None],
            color: None,
            made: None,
            pool: Pool::default(),
            strips: Vec::new(),
        }
    }

    /// Returns how many times 8 pixels there are in a row and in a column.
    fn extent(&self) -> (usize, usize) {
        (self.shape.width.div_ceil(8), self.shape.height.div_ceil(8))
    }

    /// Returns how samples are stored in pictures with some colours.
    fn format(&self, (space, is_full): Color) -> Format {
        let is_half = self.shape.layout == Layout::Half;
        Format {
            depth: self.shape.depth,
            halves: (is_half, is_half),
            meaning: meaning(space, self.shape.depth, is_full),
        }
    }

    /// Returns what is written before the chances, without the size of those.
    fn head(
        &self,
        plan: &Plan,
        header: &Header,
        (color, quantizer): (Color, u8),
        least_tiles: (u32, u32),
    ) -> Head {
        let mut head = Head::default();
        head.number(2, 2);
        head.flag(self.profile & 1 == 1);
        head.flag(self.profile & 2 == 2);
        if self.profile == 3 {
            head.flag(false);
        }
        head.flag(false);
        head.flag(!plan.is_key);
        head.flag(true);
        head.flag(false);
        let size = |head: &mut Head| {
            head.number(header.width - 1, 16);
            head.number(header.height - 1, 16);
        };
        if plan.is_key {
            head.number(0x49_8342, 24);
            if self.profile >= 2 {
                head.flag(self.shape.depth == 12);
            }
            let (space, is_full) = color;
            head.number(space, 3);
            if space != 7 {
                head.flag(is_full);
                if self.profile & 1 == 1 {
                    head.number(0, 2);
                }
            }
            if self.profile & 1 == 1 {
                head.flag(false);
            }
            size(&mut head);
            head.flag(false);
        } else {
            head.number(0, 2);
            head.number(header.refreshes, 8);
            for slot in header.references {
                head.number(slot as u32, 3);
                head.flag(false);
            }
            head.flag(true);
            head.flag(false);
            head.flag(header.has_fine_vectors);
            head.flag(header.filter == ANY_FILTER);
        }
        head.flag(header.keeps_chances);
        head.flag(header.is_parallel);
        head.number(header.chances as u32, 2);
        head.number(header.level as u32, 6);
        head.number(0, 3);
        head.flag(false);
        head.number(quantizer.into(), 8);
        head.number(0, 3);
        head.flag(false);
        let (least, most) = least_tiles;
        for _ in least..header.tiles.0 {
            head.flag(true);
        }
        if header.tiles.0 < most {
            head.flag(false);
        }
        head.flag(false);
        head
    }

    /// Returns a picture as blocks are predicted from it.
    fn reference<'o>(&self, old: &'o Old<P>) -> Reference<'o, P> {
        let (right, below) = self.shape.layout.shifts();
        let layers = std::array::from_fn(|at| {
            let plane = &old.frame.planes[at];
            let (right, below) = if at == 0 { (0, 0) } else { (right, below) };
            Layer {
                samples: P::of(&plane.samples),
                stride: plane.stride,
                width: self.shape.width.div_ceil(1 << right),
                height: self.shape.height.div_ceil(1 << below),
            }
        });
        Reference {
            layers,
            scale: None,
            most: (1 << self.shape.depth) - 1,
        }
    }

    /// Encodes the picture that was taken with a quantizer.
    ///
    /// # Errors
    ///
    /// Fails if how its chances change is too long for the format.
    fn code(
        &mut self,
        plan: &Plan,
        fields: &[Option<Field>; 3],
        color: Color,
        quantizer: u8,
    ) -> Result<Coded, Broken> {
        let extent = self.extent();
        let count = threads(self.shape.width * self.shape.height);
        let squares = extent.0.div_ceil(8);
        let mut least = 0;
        while 64 << least < squares {
            least += 1;
        }
        let mut most = least;
        while squares >> (most + 1) >= 4 {
            most += 1;
        }
        let tiles = count.next_power_of_two().ilog2().clamp(least, most);
        let format = self.format(color);
        let depth = usize::from(format.depth - 8) / 2;
        let steps = [FIRST_STEPS[depth], STEPS[depth]]
            .map(|table| i32::from(table[usize::from(quantizer)]));
        let variants = &self.recent[usize::from(plan.layer)..usize::from(self.layers)];
        let actual = self.recent[usize::from(self.layers) - 1].as_ref();
        let was_key = actual.is_some_and(|own| own.is_key);
        let is_sure = variants.iter().flatten().all(|own| own.is_key == was_key);
        let keeps = plan.is_key || plan.layer == 0;
        let header = Header {
            is_key: plan.is_key,
            is_shown: true,
            is_resilient: false,
            is_intra: plan.is_key,
            resets: 0,
            refreshes: (0..3).fold(0, |all, at| all | u32::from(plan.saves[at]) << at),
            references: [0, 1, 2],
            biases: [false; 4],
            width: self.shape.width as u32,
            height: self.shape.height as u32,
            has_fine_vectors: true,
            filter: ANY_FILTER,
            keeps_chances: keeps,
            is_parallel: !keeps || !plan.is_key && !is_sure,
            chances: 0,
            level: strength_of(STEPS[0][usize::from(quantizer)]) as i32,
            sharpness: 0,
            has_changes: false,
            coarseness: quantizer.into(),
            coarser: [0; 3],
            is_lossless: false,
            has_segments: false,
            map: None,
            tiles: (tiles, 0),
            start: 0,
            size: 0,
        };
        let kept = Kept {
            format,
            ..Kept::default()
        };
        let olds: [Option<&Old<P>>; 3] = std::array::from_fn(|at| {
            self.olds[at]
                .as_deref()
                .filter(|_| plan.reads[at] && fields[at].is_some())
        });
        let mut lasts: Vec<Option<&[Part]>> = Vec::new();
        if !plan.is_key {
            lasts.push(actual.map(|own| &own.parts[..]));
            let mut seen = vec![actual];
            for own in variants.iter().map(Option::as_ref) {
                let is_old =
                    |other: &Option<&Arc<Last>>| other.map(Arc::as_ptr) == own.map(Arc::as_ptr);
                if !seen.iter().any(is_old) {
                    seen.push(own);
                    lasts.push(own.map(|own| &own.parts[..]));
                }
            }
        }
        let start = if plan.is_key {
            Chances::default()
        } else {
            self.chances.clone()
        };
        let tile_plan = Tiles {
            header: &header,
            kept: &kept,
            chances: &start,
            extent,
            size: ANY_SIZE,
            pairs: Pairs::None,
            steps: [[steps; 2]; 8],
            references: olds.map(|old| old.map(|old| self.reference(old))),
            last: lasts.first().copied().flatten(),
            segments: &[],
            most: (1 << format.depth) - 1,
        };
        let prices = Prices::new(&start);
        let step = steps[1] as f32;
        let shared = Shared {
            input: &self.input,
            olds,
            fields,
            lasts: &lasts,
            is_key: plan.is_key,
            prices: &prices,
            chances: &start,
            steps: [steps; 2],
            lambda: LAMBDA * (step / 8.0) * (step / 8.0) / 256.0,
            weight: ((WEIGHT * step) as u32).max(1),
        };
        let columns = 1 << tiles;
        let bound = |at: usize| (((at * squares) >> tiles) * 8).min(extent.0);
        let bounds = (0..columns).map(|at| (bound(at), bound(at + 1) - bound(at)));
        let widths = bounds.clone().map(|own| own.1);
        make_strips::<P>(&mut self.strips, widths, extent.1, format.halves);
        let mut done: Vec<Option<(Record, Part)>> = (0..columns).map(|_| None).collect();
        let jobs = self.strips.iter_mut().zip(bounds).zip(&mut done);
        share_out(count.min(columns), jobs, || {
            |((strip, (first, columns)), done)| {
                let part = Part {
                    first,
                    columns,
                    infos: Vec::new(),
                };
                *done = canvases::<P>(strip).and_then(|planes| {
                    let tile = Tile::new(&tile_plan, planes, part);
                    let (record, tile) = Coder::new(&shared, &tile_plan, tile).run();
                    tile.finish().map(|own| (record, own.0))
                });
            }
        });
        let mut records = Vec::with_capacity(columns);
        let mut parts = Vec::with_capacity(columns);
        for own in done {
            let (record, part) = own.ok_or(Broken("a tile could not be encoded"))?;
            records.push(record);
            parts.push(part);
        }
        let mut counts = Box::<Counts>::default();
        let mut frames = Frames {
            chances: &start,
            is_key: plan.is_key,
            depth: format.depth,
        };
        for record in &records {
            put_tile(&mut Nowhere, &mut counts, &frames, record);
        }
        let mut chances = start.clone();
        let changes = put_chances(&mut chances, &counts, plan.is_key, ANY_SIZE);
        let size =
            u16::try_from(changes.len()).map_err(|_| Broken("the chances are too long for VP9"))?;
        frames.chances = &chances;
        let mut written: Vec<Vec<u8>> = vec![Vec::new(); columns];
        let jobs = records.iter().zip(&mut written);
        share_out(count.min(columns), jobs, || {
            |(record, out): (&Record, &mut Vec<u8>)| {
                let mut bits = Writer::new(Vec::new());
                bits.bit(false, 128);
                put_tile(&mut bits, &mut Counts::default(), &frames, record);
                *out = bits.finish();
            }
        });
        let mut head = self.head(plan, &header, (color, quantizer), (least, most));
        head.number(size.into(), 16);
        let mut data = head.data;
        data.extend(&changes);
        for (at, own) in written.iter().enumerate() {
            if at + 1 < columns {
                data.extend((own.len() as u32).to_be_bytes());
            }
            data.extend(own);
        }
        if data.last().is_some_and(|last| last >> 5 == 0b110) {
            data.push(0);
        }
        let like = Frame {
            width: header.width,
            height: header.height,
            depth: format.depth,
            layout: self.shape.layout,
            meaning: format.meaning,
            planes: Vec::new(),
            time: 0,
        };
        let finish = Finish {
            parts: &parts,
            strips: &self.strips,
            limits: (header.level > 0).then(|| limits(&header, &kept)),
            extent,
            halves: format.halves,
            depth: format.depth,
        };
        let mut frame = self.pool.take::<P>(like, format.halves);
        finish.run::<P>(&mut frame.planes, count);
        if !header.is_parallel {
            chances = adapted(&start, chances, &counts, &header, ANY_SIZE, was_key);
        }
        Ok(Coded {
            data,
            frame,
            chances,
            last: Last {
                parts,
                is_key: plan.is_key,
            },
        })
    }

    /// Keeps a picture where its plan says.
    fn keep(&mut self, plan: &Plan, time: i64, mut coded: Coded) {
        coded.frame.time = time;
        let frame = self.pool.share(coded.frame);
        self.made = Some(Arc::clone(&frame));
        if plan.layer == 0 {
            self.chances = coded.chances;
        }
        let last = Arc::new(coded.last);
        for place in &mut self.recent[usize::from(plan.layer)..] {
            *place = Some(Arc::clone(&last));
        }
        if plan.saves == [false; 3] {
            return;
        }
        let size = (
            self.shape.width.next_multiple_of(self.shape.unit),
            self.shape.height.next_multiple_of(self.shape.unit),
        );
        let mut old = Old {
            frame,
            bright: Bordered::default(),
            quarter: Bordered::default(),
        };
        let shown = (self.shape.width, self.shape.height);
        old.bright.fill(&old.frame.planes[0], shown, size);
        old.bright.quarter(&mut old.quarter, self.shape.depth);
        let old = Arc::new(old);
        for (place, is_saved) in self.olds.iter_mut().zip(plan.saves) {
            if is_saved {
                *place = Some(Arc::clone(&old));
            }
        }
    }
}

/// Returns the quantizer whose step for 8 bits is closest.
fn quantizer_of(step: f64) -> u8 {
    let found = STEPS[0].partition_point(|own| f64::from(*own) < step);
    found.clamp(1, 255) as u8
}

impl<P: Pixel + Measure> Encode for Encoder<P> {
    fn encode(&mut self, frame: &Frame, order: Order, out: &mut Vec<Packet>) -> Result<(), Broken> {
        self.input.take(frame, &self.shape)?;
        let color = color_of(frame.meaning, self.shape.layout);
        let is_other = self.color.is_some_and(|own| own.1 != frame.meaning);
        self.color = Some((color, frame.meaning));
        let plan = self.planner.next(order.is_key || is_other);
        let count = threads(self.shape.width * self.shape.height);
        let mut fields: [Option<Field>; 3] = [None, None, None];
        for at in 0..3 {
            let Some(old) = self.olds[at].as_ref().filter(|_| plan.reads[at]) else {
                continue;
            };
            let is_same =
                |own: &Option<Arc<Old<P>>>| own.as_ref().is_some_and(|own| Arc::ptr_eq(own, old));
            let is_searched =
                (0..at).any(|before| plan.reads[before] && is_same(&self.olds[before]));
            if !is_searched {
                fields[at] = Some(Field::of(&self.input.quarter, &old.quarter, count));
            }
        }
        let rest = fields.iter().flatten().map(Field::rest).min();
        let work = rest.unwrap_or_else(|| detail(&self.input.quarter));
        let mut step = self.pace.step(&plan, work, frame.time);
        let coded = loop {
            let quantizer = match self.is_told {
                true => order.quantizer.unwrap_or(MIDDLE).max(1),
                false => quantizer_of(step),
            };
            let coded = self.code(&plan, &fields, color, quantizer)?;
            let size = coded.data.len() * 8;
            let own = f64::from(STEPS[0][usize::from(quantizer)]);
            self.pace.spent(&plan, work, own, size);
            if !self.pace.is_too_much(&plan, size) || quantizer == 255 {
                break coded;
            }
            step = (step * 2.0).min(f64::from(STEPS[0][255]));
        };
        out.push(Packet {
            data: coded.data.clone(),
            time: frame.time,
            is_key: plan.is_key,
            layer: plan.layer,
        });
        self.keep(&plan, frame.time, coded);
        Ok(())
    }

    fn flush(&mut self, _out: &mut Vec<Packet>) {}

    fn setup(&self) -> Vec<u8> {
        let meaning = self
            .color
            .map_or(Meaning::UNKNOWN, |own| self.format(own.0).meaning);
        let is_full = self.color.is_some_and(|own| own.0.1);
        let chroma = if self.shape.layout == Layout::Full {
            3
        } else {
            1
        };
        vec![
            1,
            0,
            0,
            0,
            self.profile,
            self.level,
            self.shape.depth << 4 | chroma << 1 | u8::from(is_full),
            meaning.primaries,
            meaning.transfer,
            meaning.matrix,
            0,
            0,
        ]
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
    use crate::encode::{Encode, Kind, Order, Packet, Rate, Settings, encoder};
    use crate::vp9::Decoder;
    use crate::{Decode, Frame, Layout, Meaning, Plane, Samples};
    use std::sync::Arc;

    /// Makes a picture of a slope that moves with its number.
    fn picture(settings: &Settings, number: usize) -> Frame {
        let is_half = settings.profile.is_multiple_of(2);
        let layout = if is_half { Layout::Half } else { Layout::Full };
        let planes = (0..3)
            .map(|plane| {
                let part = if plane > 0 && is_half { 2 } else { 1 };
                let width = (settings.width as usize).div_ceil(part);
                let height = (settings.height as usize).div_ceil(part);
                let most = (1 << settings.depth) - 1;
                let values = (0..width * height).map(|at| {
                    let (x, y) = (at % width + number * 3, at / width + number);
                    ((x * x / 7 + y * 5 + plane * 40) & most) as u16
                });
                let samples = if settings.depth > 8 {
                    Samples::Words(values.collect())
                } else {
                    Samples::Bytes(values.map(|own| own as u8).collect())
                };
                Plane {
                    samples,
                    stride: width,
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
            time: number as i64,
        }
    }

    /// Returns the settings of a small stream.
    fn settings(profile: u8, depth: u8, layers: u8) -> Settings {
        Settings {
            width: 90,
            height: 70,
            frames: 30.0,
            rate: Rate::Quantizer,
            profile,
            level: 0,
            depth,
            layers,
            is_live: true,
        }
    }

    /// Encodes some pictures and returns each packet with the picture a decoder
    /// shows for it.
    fn encode(settings: &Settings) -> Vec<(Packet, Arc<Frame>)> {
        let mut own: Box<dyn Encode> = encoder(Kind::Vp9, settings).expect("an encoder");
        (0..9)
            .map(|number| {
                let order = Order {
                    is_key: false,
                    quantizer: Some(40),
                };
                let mut packets = Vec::new();
                own.encode(&picture(settings, number), order, &mut packets)
                    .expect("a packet");
                (packets.remove(0), own.made().expect("a picture"))
            })
            .collect()
    }

    /// Returns the samples of a picture that are shown, plane by plane and row
    /// by row.
    fn visible(frame: &Frame) -> Vec<u16> {
        let halves = usize::from(frame.layout == Layout::Half);
        let mut out = Vec::new();
        for (at, plane) in frame.planes.iter().enumerate() {
            let part = 1 + usize::from(at > 0) * halves;
            let width = (frame.width as usize).div_ceil(part);
            for y in 0..(frame.height as usize).div_ceil(part) {
                let row = y * plane.stride..y * plane.stride + width;
                match &plane.samples {
                    Samples::Bytes(own) => out.extend(own[row].iter().map(|own| u16::from(*own))),
                    Samples::Words(own) => out.extend_from_slice(&own[row]),
                }
            }
        }
        out
    }

    /// Checks that a decoder that gets the packets of the layers up to one
    /// shows what the encoder says.
    fn check(coded: &[(Packet, Arc<Frame>)], layer: u8) {
        let mut decoder = Decoder::new(&[]).expect("a decoder");
        for (packet, made) in coded.iter().filter(|own| own.0.layer <= layer) {
            let mut shown = Vec::new();
            decoder
                .decode(&packet.data, packet.time, &mut shown)
                .expect("a right packet");
            let shown = shown.last().expect("a picture");
            assert_eq!(
                (shown.width, shown.height),
                (made.width, made.height),
                "size"
            );
            assert!(
                visible(shown) == visible(made),
                "{}x{} differs",
                made.width,
                made.height
            );
        }
    }

    /// Every profile and depth is decoded to what the encoder says.
    #[test]
    fn profiles_decode() {
        for (profile, depth) in [(0, 8), (1, 8), (2, 10), (2, 12), (3, 10), (3, 12)] {
            check(&encode(&settings(profile, depth, 1)), 0);
        }
        assert!(encoder(Kind::Vp9, &settings(0, 10, 1)).is_none());
        assert!(encoder(Kind::Vp9, &settings(2, 8, 1)).is_none());
    }

    /// Very wide and very high pictures, a new meaning of the samples and a
    /// quantizer of nothing are decoded to what the encoder says.
    #[test]
    fn extremes_decode() {
        for (width, height) in [(1, 1), (16384, 2), (2, 16384), (4200, 72)] {
            let settings = Settings {
                width,
                height,
                ..settings(0, 8, 1)
            };
            check(&encode(&settings), 0);
        }
        let settings = settings(0, 8, 1);
        let mut own = encoder(Kind::Vp9, &settings).expect("an encoder");
        let mut packets = Vec::new();
        for number in 0..3 {
            let mut frame = picture(&settings, number);
            frame.meaning.is_full = number == 2;
            let order = Order {
                is_key: false,
                quantizer: Some(0),
            };
            own.encode(&frame, order, &mut packets).expect("a packet");
            let made = own.made().expect("a picture");
            assert_eq!(made.meaning.is_full, frame.meaning.is_full);
        }
        let keys: Vec<bool> = packets.iter().map(|own| own.is_key).collect();
        assert_eq!(keys, [true, false, true]);
    }

    /// Pictures of higher layers of time can be dropped.
    #[test]
    fn layers_can_be_dropped() {
        for layers in [2, 3] {
            let coded = encode(&settings(0, 8, layers));
            for layer in 0..layers {
                check(&coded, layer);
            }
        }
    }
}
