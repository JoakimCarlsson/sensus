//! Encodes VP8.

use super::blocks::Steps;
use super::choose::{Coder, Finds, Rows, Weight, find};
use super::fields;
use super::forward::Rounding;
use super::header::Chances;
use super::pool::Pool;
use super::put::{Choice, Counts, Likely, put_blocks};
use super::reference::{Layer, Reference};
use super::sample::Sample;
use super::smooth::{Strength, smooth};
use super::tables::STEPS;
use super::tokens::Tokens;
use super::writer::Writer;
use crate::encode::picture::{BORDER, Bordered, Input, Shape};
use crate::encode::rate::{Pace, Plan, Planner};
use crate::encode::search::{Field, Move, detail};
use crate::encode::{Encode, Order, Packet, Rate, Settings, threads};
use crate::{Broken, Frame, Layout, Meaning};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

/// The most pixels on a side.
const MOST_SIDE: u32 = 16383;
/// The size from which the first part of a frame cannot be told.
const MOST_HEAD: usize = 1 << 19;
/// How many times the steps of [`Pace`] are as large as those of VP8.
const SCALE: f64 = 4.0;
/// The quantizer of pictures none is given for.
const MIDDLE: u8 = 40;

/// A picture others may come from.
pub(super) struct Old {
    /// What a decoder gets.
    frame: Arc<Frame>,
    /// Its brightness with a border.
    pub bright: Bordered<u8>,
    /// The same with a quarter of the samples in each direction.
    quarter: Bordered<u8>,
}

impl Old {
    /// Reports whether a block of 16 by 16 pixels at a place lies in the border
    /// when it is moved, with what filters need.
    pub fn holds(&self, (x, y): (i32, i32), own: Move) -> bool {
        let spare = BORDER as i32 - 8;
        let fits = |own: i32, most: usize| own >= -spare && own + 16 <= most as i32 + spare;
        fits(x + own.x, self.bright.width) && fits(y + own.y, self.bright.height)
    }
}

/// A picture that was encoded in one way.
struct Coded {
    /// The bytes.
    data: Vec<u8>,
    /// What a decoder gets.
    frame: Frame,
    /// The chances after it.
    chances: Chances,
}

/// Encodes VP8.
pub struct Encoder {
    /// What pictures it takes.
    shape: Shape,
    /// How many layers of time there are.
    planner: Planner,
    /// Chooses steps.
    pace: Pace,
    /// Whether quantizers are given.
    is_told: bool,
    /// The picture that is encoded.
    input: Input<u8>,
    /// The chances the next frame starts with.
    chances: Chances,
    /// About how likely references are.
    likely: Likely,
    /// The last picture, that of the middle layer and the golden one.
    olds: [Option<Arc<Old>>; 3],
    /// The last picture as a decoder shows it.
    made: Option<Arc<Frame>>,
    /// Pictures whose room can be used again.
    pool: Pool,
    /// Room for coefficients.
    room: Vec<u16>,
    /// Room for the brightness of a picture others come from.
    spare: Option<(Bordered<u8>, Bordered<u8>)>,
}

impl Encoder {
    /// Makes one, or nothing if the format cannot have such pictures.
    pub fn new(settings: &Settings) -> Option<Encoder> {
        let sides = 1..=MOST_SIDE;
        let fits = sides.contains(&settings.width) && sides.contains(&settings.height);
        if !fits || settings.depth != 8 || settings.profile != 0 {
            return None;
        }
        Some(Encoder {
            shape: Shape {
                width: settings.width as usize,
                height: settings.height as usize,
                depth: 8,
                layout: Layout::Half,
                unit: 16,
            },
            planner: Planner::new(settings.layers),
            pace: Pace::new(settings),
            is_told: settings.rate == Rate::Quantizer,
            input: Input::default(),
            chances: Chances::default(),
            likely: Likely::default(),
            olds: [None, None, None],
            made: None,
            pool: Pool::default(),
            room: Vec::new(),
            spare: None,
        })
    }

    /// Returns how many blocks there are in a row and in a column.
    fn extent(&self) -> (usize, usize) {
        (
            self.shape.width.div_ceil(16),
            self.shape.height.div_ceil(16),
        )
    }

    /// Finds where the blocks of a row come from in the pictures that may be read.
    fn search(
        &self,
        y: usize,
        olds: &[Option<&Old>; 3],
        fields: &[Option<Field>; 3],
        weight: Weight,
    ) -> Vec<Finds> {
        let mut row = vec![[None; 3]; self.extent().0];
        for (number, (old, field)) in olds.iter().zip(fields).enumerate() {
            let (Some(old), Some(field)) = (old, field) else {
                continue;
            };
            let mut before = Move::default();
            for (x, place) in row.iter_mut().enumerate() {
                let (left, top) = (x * 16, y * 16);
                let starts = [
                    Move::new(before.x >> 2, before.y >> 2),
                    field.near(left, top),
                    field.near(left + 16, top),
                    field.near(left, top + 16),
                ];
                let own = find(&self.input, old, (x, y), &starts, (before, weight));
                before = own.whole.0;
                place[number] = Some(own);
            }
        }
        row
    }

    /// Encodes the picture that was taken, with a quantizer from 0 to 127.
    ///
    /// # Errors
    ///
    /// Fails if what is said of its blocks is too long for the format.
    fn code(
        &mut self,
        plan: &Plan,
        fields: &[Option<Field>; 3],
        quantizer: u8,
    ) -> Result<Coded, Broken> {
        let extent = self.extent();
        let steps = Steps::at(quantizer.into(), [0; 5]);
        let weight = Weight::of(steps.bright[1]);
        let olds: [Option<Arc<Old>>; 3] = std::array::from_fn(|at| {
            self.olds[at]
                .clone()
                .filter(|_| plan.reads[at] && fields[at].is_some())
        });
        let olds = olds.each_ref().map(Option::as_deref);
        let found = Rows::new(if plan.is_key { 0 } else { extent.1 });
        let count = threads(self.shape.width * self.shape.height);
        let room = std::mem::take(&mut self.room);
        let like = Frame {
            width: self.shape.width as u32,
            height: self.shape.height as u32,
            depth: 8,
            layout: Layout::Half,
            meaning: Meaning {
                primaries: 6,
                transfer: 6,
                matrix: 6,
                is_full: false,
            },
            planes: Vec::new(),
            time: 0,
        };
        let mut frame = self.pool.take::<u8>(like, (true, true));
        let mut chances = if plan.is_key {
            Chances::default()
        } else {
            self.chances.clone()
        };
        let share = if plan.is_key { 38 } else { 48 };
        let mut coder = Coder {
            input: &self.input,
            fields: fields_of(&mut frame)?,
            olds,
            references: olds.map(|old| old.map(|old| reference(old, extent))),
            found: &found,
            row: &[],
            is_key: plan.is_key,
            extent,
            roundings: [
                Rounding::new(steps.bright, share),
                Rounding::new(steps.means, share),
                Rounding::new(steps.tint, share),
            ],
            weight,
            chances: &chances,
            likely: self.likely,
            tokens: Tokens::new(room),
            choices: Vec::with_capacity(extent.0 * extent.1),
        };
        let look = |y: usize| self.search(y, &olds, fields, weight);
        let next = AtomicUsize::new(0);
        let help = || {
            let rows = std::iter::from_fn(|| Some(next.fetch_add(1, Ordering::Relaxed)));
            rows.take_while(|y| *y < extent.1).for_each(|y| {
                found.get(y, || look(y));
            });
        };
        thread::scope(|scope| {
            for _ in 1..if plan.is_key { 1 } else { count } {
                drop(thread::Builder::new().spawn_scoped(scope, help));
            }
            coder.encode(look);
        });
        let (tokens, choices) = (coder.tokens, coder.choices);
        let level = level_of(steps.bright[1], plan.is_key);
        let edges = Mutex::new(Some(fields_of(&mut frame)?));
        let finish = || {
            let edges = edges.lock().ok().and_then(|mut own| own.take());
            if let Some(edges) = edges.filter(|_| level > 0) {
                let strength = Strength::of(level.into(), 0, plan.is_key);
                let inner = |own: &Choice| (strength, !own.is_skipped || own.info.is_small());
                let blocks: Vec<_> = choices.iter().map(inner).collect();
                smooth(edges, &blocks, extent.0, false);
            }
        };
        let written = thread::scope(|scope| {
            if count > 1 {
                drop(thread::Builder::new().spawn_scoped(scope, finish));
            }
            let written = self.write(plan, (quantizer, level), &tokens, &choices, &mut chances);
            finish();
            written
        });
        self.room = tokens.into_room();
        let (data, likely) = written?;
        if !plan.is_key {
            self.likely = likely;
        }
        Ok(Coded {
            data,
            frame,
            chances,
        })
    }

    /// Writes a frame whose blocks were chosen and improves the chances. Returns
    /// it with how likely references are in it.
    ///
    /// # Errors
    ///
    /// Fails if what is said of its blocks is too long for the format.
    fn write(
        &self,
        plan: &Plan,
        (quantizer, level): (u8, u8),
        tokens: &Tokens,
        choices: &[Choice],
        chances: &mut Chances,
    ) -> Result<(Vec<u8>, Likely), Broken> {
        let extent = self.extent();
        let mut counts = Counts::default();
        put_blocks(
            &mut counts,
            (&*chances, &self.likely),
            plan.is_key,
            extent,
            choices,
        );
        let likely = counts.likely();
        let mut head = vec![0; if plan.is_key { 10 } else { 3 }];
        let start = head.len();
        if plan.is_key {
            let (width, height) = (self.shape.width as u16, self.shape.height as u16);
            head[3..6].copy_from_slice(&[0x9d, 1, 0x2a]);
            head[6..8].copy_from_slice(&width.to_le_bytes());
            head[8..].copy_from_slice(&height.to_le_bytes());
        }
        let mut bits = Writer::new(head);
        put_head(&mut bits, plan, (quantizer, level));
        tokens.improve(chances, &mut bits);
        bits.flag(true);
        bits.number(likely.skipped.into(), 8);
        if !plan.is_key {
            for own in likely.references {
                bits.number(own.into(), 8);
            }
            counts.improve(chances, &mut bits);
        }
        put_blocks(
            &mut bits,
            (&*chances, &likely),
            plan.is_key,
            extent,
            choices,
        );
        let mut data = bits.finish();
        let size = data.len() - start;
        if size >= MOST_HEAD {
            return Err(Broken("the picture is too large for VP8"));
        }
        let first = u32::from(!plan.is_key) | 1 << 4 | (size as u32) << 5;
        data[..3].copy_from_slice(&first.to_le_bytes()[..3]);
        let mut bits = Writer::new(data);
        tokens.write(chances, &mut bits);
        Ok((bits.finish(), likely))
    }

    /// Encodes a picture as a frame that needs no others, with a quantizer from 0
    /// to 127.
    ///
    /// # Errors
    ///
    /// Fails if the picture has another shape or is too large.
    pub fn still(&mut self, frame: &Frame, quantizer: u8) -> Result<Vec<u8>, Broken> {
        self.input.take(frame, &self.shape)?;
        let plan = Planner::new(1).next(true);
        Ok(self
            .code(&plan, &[None, None, None], quantizer.min(127))?
            .data)
    }

    /// Keeps a picture where its plan says.
    fn keep(&mut self, plan: &Plan, coded: Coded) {
        let frame = self.pool.share(coded.frame);
        self.made = Some(Arc::clone(&frame));
        if plan.layer == 0 {
            self.chances = coded.chances;
        }
        if plan.saves == [false; 3] {
            return;
        }
        let extent = self.extent();
        let size = (extent.0 * 16, extent.1 * 16);
        let (bright, quarter) = self.spare.take().unwrap_or_default();
        let mut old = Old {
            frame,
            bright,
            quarter,
        };
        old.bright.fill(&old.frame.planes[0], size, size);
        old.bright.quarter(&mut old.quarter, 8);
        let old = Arc::new(old);
        for (place, is_saved) in self.olds.iter_mut().zip(plan.saves) {
            if !is_saved {
                continue;
            }
            let gone = place.replace(Arc::clone(&old));
            if let Some(gone) = gone.and_then(Arc::into_inner) {
                self.spare = Some((gone.bright, gone.quarter));
            }
        }
    }
}

/// Returns the planes of a picture to write them.
fn fields_of(frame: &mut Frame) -> Result<[super::smooth::Field<'_>; 3], Broken> {
    fields(frame).ok_or(Broken("the picture has no colour"))
}

/// Returns a picture as blocks are predicted from it.
fn reference(old: &Old, extent: (usize, usize)) -> Reference<'_, u8> {
    let layers = std::array::from_fn(|at| {
        let plane = &old.frame.planes[at];
        let side = if at == 0 { 16 } else { 8 };
        Layer {
            samples: u8::of(&plane.samples),
            stride: plane.stride,
            width: extent.0 * side,
            height: extent.1 * side,
        }
    });
    Reference {
        layers,
        scale: None,
        most: 255,
    }
}

/// Returns how strongly edges are smoothed for a step.
fn level_of(step: i32, is_key: bool) -> u8 {
    let own = if is_key { step / 4 } else { step * 3 / 10 };
    own.min(63) as u8
}

/// Puts what is said of a frame up to the chances of its coefficients.
fn put_head(bits: &mut Writer, plan: &Plan, (quantizer, level): (u8, u8)) {
    if plan.is_key {
        bits.number(0, 2);
    }
    bits.flag(false);
    bits.flag(false);
    bits.number(level.into(), 6);
    bits.number(0, 3);
    bits.flag(false);
    bits.number(0, 2);
    bits.number(quantizer.into(), 7);
    bits.number(0, 5);
    if !plan.is_key {
        let [_, middle, golden] = plan.saves;
        bits.flag(middle);
        bits.flag(golden);
        for is_new in [middle, golden] {
            if !is_new {
                bits.number(0, 2);
            }
        }
        bits.number(0, 2);
    }
    bits.flag(plan.layer == 0);
    if !plan.is_key {
        bits.flag(plan.saves[0]);
    }
}

/// Returns the quantizer from 0 to 127 whose step is closest.
fn quantizer_of(step: f64) -> u8 {
    STEPS.partition_point(|own| f64::from(*own) < step).min(127) as u8
}

impl Encode for Encoder {
    fn encode(&mut self, frame: &Frame, order: Order, out: &mut Vec<Packet>) -> Result<(), Broken> {
        self.input.take(frame, &self.shape)?;
        let plan = self.planner.next(order.is_key);
        let count = threads(self.shape.width * self.shape.height);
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
        let work = rest.unwrap_or_else(|| detail(&self.input.quarter));
        let mut step = self.pace.step(&plan, work, frame.time);
        let coded = loop {
            let quantizer = match self.is_told {
                true => order.quantizer.unwrap_or(MIDDLE).min(127),
                false => quantizer_of(step / SCALE),
            };
            let coded = self.code(&plan, &fields, quantizer)?;
            let size = coded.data.len() * 8;
            let own = f64::from(STEPS[usize::from(quantizer)]) * SCALE;
            self.pace.spent(&plan, work, own, size);
            if !self.pace.is_too_much(&plan, size) || quantizer == 127 {
                break coded;
            }
            step = (step * 2.0).min(f64::from(STEPS[127]) * SCALE);
        };
        out.push(Packet {
            data: coded.data.clone(),
            time: frame.time,
            is_key: plan.is_key,
            layer: plan.layer,
        });
        self.keep(&plan, coded);
        Ok(())
    }

    fn flush(&mut self, _out: &mut Vec<Packet>) {}

    fn setup(&self) -> Vec<u8> {
        Vec::new()
    }

    fn retune(&mut self, settings: &Settings) {
        self.is_told = settings.rate == Rate::Quantizer;
        self.pace.retune(settings);
    }

    fn made(&self) -> Option<Arc<Frame>> {
        self.made.clone()
    }
}
