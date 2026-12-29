//! Parametric stereo: makes two channels of the subbands of one.

use super::bits::{Bits, Codes};
use super::qmf::{Row, Subbands};
use super::tables;
use crate::Broken;
use std::f64::consts::PI;
use std::sync::LazyLock;

/// The most parts that subbands are split into.
const PARTS: usize = 96;
/// The most times of a frame.
const TIMES: usize = 32;
/// How many earlier rows the delays need.
const PAST: usize = 14;
/// The delays of the three links that blur sound.
const DELAYS: [usize; 3] = [3, 4, 5];
/// The most of these delays.
const LINK: usize = 5;
/// How many rows the filters that split low subbands reach to either side.
const SIDE: usize = 6;

/// A number for each part of the subbands.
type Line = [f32; PARTS];
/// A setting for each stereo band.
type Bands = [i8; 34];
/// A complex number.
type Pair = (f32, f32);
/// Four factors: from the sound and from its blurred copy, each to left and
/// right.
type Mix = [Pair; 4];

/// The codes of settings, each over frequency and over time, with the symbol
/// that means no change.
static CODES: LazyLock<[([Codes; 2], i8); 5]> = LazyLock::new(|| {
    let pair = |frequency: &'static [u16], time: &'static [u16], middle| {
        ([Codes::new(frequency), Codes::new(time)], middle)
    };
    [
        pair(&tables::LEVEL_FREQUENCY, &tables::LEVEL_TIME, 14),
        pair(&tables::LEVEL_FREQUENCY_FINE, &tables::LEVEL_TIME_FINE, 30),
        pair(&tables::COHERENCE_FREQUENCY, &tables::COHERENCE_TIME, 7),
        pair(&tables::PHASE_FREQUENCY, &tables::PHASE_TIME, 0),
        pair(&tables::OVERALL_FREQUENCY, &tables::OVERALL_TIME, 0),
    ]
});

/// The settings at a time.
#[derive(Clone, Copy)]
struct Settings {
    /// How much louder the left channel is, in steps.
    levels: Bands,
    /// How alike the channels are, in steps.
    likeness: Bands,
    /// How far the phase is between them, in eighths of a turn.
    phases: Bands,
    /// How far the phase is from the sound to the left channel.
    overall: Bands,
}

/// Settings that change nothing.
const PLAIN: Settings = Settings {
    levels: [0; 34],
    likeness: [0; 34],
    phases: [0; 34],
    overall: [0; 34],
};

/// What is said once and holds until it changes.
#[derive(Clone, Copy, Default)]
struct Head {
    /// How many levels there are, if any, and whether steps are fine.
    levels: Option<(usize, bool)>,
    /// How many likenesses there are, if any.
    likeness: Option<usize>,
    /// Whether the second way to mix is used.
    turned: bool,
    /// Whether phases may follow.
    extended: bool,
}

/// Repeats settings for twice as many bands.
fn double(list: &mut Bands, count: usize) {
    for at in (0..count).rev() {
        list[2 * at + 1] = list[at];
        list[2 * at] = list[at];
    }
    list[2 * count] = 0;
}

/// Spreads what is given for 20 bands to 34, given how to take the middle.
fn spread<T: Copy>(list: &[T], middle: impl Fn(T, T) -> T) -> [T; 34] {
    std::array::from_fn(|at| match at {
        0 => list[0],
        1 => middle(list[0], list[1]),
        2 => list[1],
        3 => list[2],
        4 => middle(list[2], list[3]),
        5 => list[3],
        6 | 7 => list[4],
        8 | 9 => list[5],
        10 => list[6],
        11 => list[7],
        12 | 13 => list[8],
        14 | 15 => list[9],
        16..=19 => list[at - 6],
        20..=27 => list[14 + (at - 20) / 2],
        28..=31 => list[18],
        _ => list[19],
    })
}

/// Gathers what is given for 34 bands to 20, given how to average numbers of
/// which the sum of the weights is known.
fn gather(list: &[f32; 34]) -> [f32; 34] {
    let half = |at: usize| (list[at] + list[at + 1]) / 2.0;
    std::array::from_fn(|at| match at {
        0 => (2.0 * list[0] + list[1]) / 3.0,
        1 => (list[1] + 2.0 * list[2]) / 3.0,
        2 => (2.0 * list[3] + list[4]) / 3.0,
        3 => (list[4] + 2.0 * list[5]) / 3.0,
        4 => half(6),
        5 => half(8),
        6 | 7 => list[at + 4],
        8 => half(12),
        9 => half(14),
        10..=13 => list[at + 6],
        14..=17 => half(2 * at - 8),
        18 => (half(28) + half(30)) / 2.0,
        19 => half(32),
        _ => 0.0,
    })
}

/// How the parts of the subbands belong to stereo bands, and how each is
/// blurred: for 20 or 34 bands.
struct Plan {
    /// Whether there are 34 bands.
    many: bool,
    /// The filters that split the lowest subbands: which, and the factors for
    /// each row.
    filters: Vec<(usize, [Pair; 13])>,
    /// The first subband that is not split.
    whole: usize,
    /// How many parts there are.
    parts: usize,
    /// How many parts are blurred by links instead of delayed.
    blurred: usize,
    /// The stereo band of each part.
    bands: [u8; PARTS],
    /// The parts whose phases are reversed.
    reversed: std::ops::Range<usize>,
    /// What each part is turned by before the links.
    turn: [Line; 2],
    /// What each part is turned by in each link.
    turns: [[Line; 2]; 3],
    /// How strong each link is for each part.
    strengths: [Line; 3],
}

/// Returns the point of the unit circle at an angle.
fn point(angle: f64) -> Pair {
    (angle.cos() as f32, angle.sin() as f32)
}

impl Plan {
    /// Prepares for 34 or 20 bands.
    fn new(many: bool) -> Self {
        let filters = Self::filters(many);
        let whole = if many { 5 } else { 3 };
        let split = filters.len();
        let blurred = if many { 50 } else { 30 };
        let mut plan = Self {
            many,
            whole,
            parts: split + 64 - whole,
            blurred,
            bands: [0; PARTS],
            reversed: if many { 9..12 } else { 0..2 },
            turn: [[0.0; PARTS]; 2],
            turns: [[[0.0; PARTS]; 2]; 3],
            strengths: [[0.0; PARTS]; 3],
            filters,
        };
        let (low, starts): (&[u8], &[u8]) = if many {
            (
                &[
                    0, 1, 2, 3, 4, 5, 6, 6, 7, 2, 1, 0, 10, 10, 4, 5, 6, 7, 8, 9, 10, 11, 12, 9,
                    14, 11, 12, 13, 14, 15, 16, 13,
                ],
                &[
                    5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 21, 24, 27, 30, 33, 37, 41,
                ],
            )
        } else {
            (
                &[1, 0, 0, 1, 2, 3, 4, 5, 6, 7],
                &[3, 4, 5, 6, 7, 8, 9, 11, 14, 18, 23, 35],
            )
        };
        plan.bands[..split].copy_from_slice(low);
        let first = if many { 16 } else { 8 };
        for part in split..plan.parts {
            let subband = (part - split + whole) as u8;
            plan.bands[part] = first + starts.partition_point(|&start| start <= subband) as u8 - 1;
        }
        plan.prepare_links();
        plan
    }

    /// Returns the filters that split the lowest subbands, in the order of the
    /// parts.
    fn filters(many: bool) -> Vec<(usize, [Pair; 13])> {
        /// Half of the filter for 8 parts, up to its middle.
        const EIGHT: [f64; 7] = [
            0.00746082949812,
            0.02270420949825,
            0.04546865930473,
            0.07266113929591,
            0.09885108575264,
            0.11793710567217,
            0.125,
        ];
        /// Half of the filter for 2 parts.
        const TWO: [f64; 7] = [
            0.0,
            0.01899487526049,
            0.0,
            -0.07293139167538,
            0.0,
            0.30596630545168,
            0.5,
        ];
        /// Half of the filter for 12 parts.
        const TWELVE: [f64; 7] = [
            0.04081179924692,
            0.03812810994926,
            0.05144908135699,
            0.06399831151592,
            0.07428313801106,
            0.08100347892914,
            0.08333333333333,
        ];
        /// Half of the other filter for 8 parts.
        const OTHER: [f64; 7] = [
            0.01565675600122,
            0.03752716391991,
            0.05417891378782,
            0.08417044116767,
            0.10307344158036,
            0.12222452249753,
            0.125,
        ];
        /// Half of the filter for 4 parts.
        const FOUR: [f64; 7] = [
            -0.05908211155639,
            -0.04871498374946,
            0.0,
            0.07778723915851,
            0.16486303567403,
            0.23279856662996,
            0.25,
        ];
        let filter = |half: &[f64; 7], turns: f64| -> [Pair; 13] {
            std::array::from_fn(|n| {
                let (sine, cosine) = (2.0 * PI * turns * (n as f64 - 6.0)).sin_cos();
                let factor = half[if n > 6 { 12 - n } else { n }];
                ((factor * cosine) as f32, (factor * sine) as f32)
            })
        };
        let place = |q: usize, count: usize| (q as f64 + 0.5) / count as f64;
        if many {
            let kinds = [
                (&TWELVE, 12),
                (&OTHER, 8),
                (&FOUR, 4),
                (&FOUR, 4),
                (&FOUR, 4),
            ];
            let kinds = kinds.into_iter().enumerate();
            let all = kinds.flat_map(|(subband, (half, count))| {
                (0..count).map(move |q| (subband, filter(half, place(q, count))))
            });
            return all.collect();
        }
        let sum = |a: [Pair; 13], b: [Pair; 13]| {
            std::array::from_fn(|n| (a[n].0 + b[n].0, a[n].1 + b[n].1))
        };
        let part = |q| filter(&EIGHT, place(q, 8));
        let real = |turns| filter(&TWO, turns).map(|factor| (factor.0, 0.0));
        vec![
            (0, part(6)),
            (0, part(7)),
            (0, part(0)),
            (0, part(1)),
            (0, sum(part(2), part(5))),
            (0, sum(part(3), part(4))),
            (1, real(0.5)),
            (1, real(0.0)),
            (2, real(0.0)),
            (2, real(0.5)),
        ]
    }

    /// Prepares how parts are blurred.
    fn prepare_links(&mut self) {
        /// The middle of each split part for 20 bands, in eighths.
        const FEW: [f64; 10] = [-3.0, -1.0, 1.0, 3.0, 5.0, 7.0, 10.0, 14.0, 18.0, 22.0];
        /// The middle of each split part for 34 bands, in parts of 24.
        const MANY: [f64; 32] = [
            2.0, 6.0, 10.0, 14.0, 18.0, 22.0, 26.0, 30.0, 34.0, -10.0, -6.0, -2.0, 51.0, 57.0,
            15.0, 21.0, 27.0, 33.0, 39.0, 45.0, 54.0, 66.0, 78.0, 42.0, 102.0, 66.0, 78.0, 90.0,
            102.0, 114.0, 126.0, 90.0,
        ];
        /// The strengths of the links.
        const STRENGTHS: [f64; 3] = [0.65143905753106, 0.56471812200776, 0.48954165955695];
        /// How much the links turn.
        const TURNS: [f64; 3] = [0.43, 0.75, 0.347];
        let split = self.filters.len();
        for part in 0..self.blurred {
            let middle = match (part < split, self.many) {
                (true, true) => MANY[part] / 24.0,
                (true, false) => FEW[part] / 8.0,
                _ => (part - split + self.whole) as f64 + 0.5,
            };
            let turned = point(-PI * 0.39 * middle);
            [self.turn[0][part], self.turn[1][part]] = turned.into();
            let decay = (1.0 - 0.05 * part.saturating_sub(split) as f64).clamp(0.0, 1.0);
            for link in 0..3 {
                let turned = point(-PI * TURNS[link] * middle);
                [self.turns[link][0][part], self.turns[link][1][part]] = turned.into();
                self.strengths[link][part] = (STRENGTHS[link] * decay) as f32;
            }
        }
    }
}

/// Rows of parts: the real and the imaginary ones.
type Rows = [Vec<Line>; 2];

/// Makes silent rows.
fn rows(count: usize) -> Rows {
    [(); 2].map(|()| vec![[0.0; PARTS]; count])
}

/// What makes one channel into two.
pub(crate) struct Widener {
    /// What holds until it changes.
    head: Head,
    /// Whether phases are given.
    phased: bool,
    /// The last settings as sent.
    last: Settings,
    /// The settings of the frame and until when they are reached.
    list: Vec<(usize, Settings)>,
    /// Whether anything was ever said.
    active: bool,
    /// The plans for 20 and 34 bands.
    plans: [Plan; 2],
    /// Whether there are 34 bands.
    many: bool,
    /// The lowest subbands of the frame and of around it.
    low: [Vec<[f32; 5]>; 2],
    /// The parts, after those of before.
    parts: Rows,
    /// The blurred parts.
    blurred: Rows,
    /// The inputs of the links, after those of before.
    links: [Rows; 3],
    /// For each band its highest power, its mean power, and the mean of what is
    /// between.
    powers: [[f32; 3]; 34],
    /// The factors at the end of the frame before.
    mixes: [Mix; 34],
    /// The phases of the last two settings, as eighths of a turn.
    phases: [[(i8, i8); 34]; 2],
}

impl Widener {
    /// Starts without having heard anything.
    pub fn new() -> Self {
        Self {
            head: Head::default(),
            phased: false,
            last: PLAIN,
            list: Vec::new(),
            active: false,
            plans: [Plan::new(false), Plan::new(true)],
            many: false,
            low: [(); 2].map(|()| vec![[0.0; 5]; TIMES + 2 * SIDE]),
            parts: rows(PAST + TIMES),
            blurred: rows(TIMES),
            links: [(); 3].map(|()| rows(LINK + TIMES)),
            powers: [[0.0; 3]; 34],
            mixes: [[(0.0, 0.0); 4]; 34],
            phases: [[(0, 0); 34]; 2],
        }
    }

    /// Reads the settings of a frame of a number of times, which end at a place.
    /// When they are broken the channels are alike until the next ones.
    pub fn read(&mut self, bits: &mut Bits, times: usize, end: usize) {
        self.list.clear();
        let result = self.read_all(bits, times);
        if result.is_err() || bits.at() > end {
            self.list.clear();
            self.head = Head::default();
            self.phased = false;
            self.last = PLAIN;
        }
        self.active = true;
    }

    /// Reads the settings of a frame.
    fn read_all(&mut self, bits: &mut Bits, times: usize) -> Result<(), Broken> {
        /// How many settings each mode has.
        const COUNTS: [usize; 6] = [10, 20, 34, 10, 20, 34];
        let mode = |bits: &mut Bits| {
            let mode = bits.take(3) as usize;
            let count = COUNTS.get(mode).ok_or(Broken("no such stereo mode"))?;
            Ok((*count, mode > 2))
        };
        if bits.flag() {
            self.head.levels = match bits.flag() {
                true => Some(mode(bits)?),
                false => None,
            };
            self.head.likeness = None;
            if bits.flag() {
                let (count, turned) = mode(bits)?;
                self.head.likeness = Some(count);
                self.head.turned = turned;
            }
            self.head.extended = bits.flag();
        }
        let head = self.head;
        let free = bits.flag();
        let count = bits.take(2) as usize;
        let count = if free { count + 1 } else { [0, 1, 2, 4][count] };
        for at in 0..count {
            let end = match free {
                true => bits.take(5) as usize + 1,
                false => times * (at + 1) / count,
            };
            let before = self.list.last().map_or(0, |last| last.0);
            if end <= before || end > times {
                return Err(Broken("stereo settings out of order"));
            }
            self.list.push((end, PLAIN));
        }
        for at in 0..count {
            let Some((count, fine)) = head.levels else {
                break;
            };
            let most = if fine { 15 } else { 7 };
            let last = &mut self.last.levels;
            Self::read_list(bits, usize::from(fine), &mut last[..count])?;
            if last[..count].iter().any(|level| level.abs() > most) {
                return Err(Broken("stereo level out of range"));
            }
            self.list[at].1.levels = *last;
        }
        for at in 0..count {
            let Some(count) = head.likeness else {
                break;
            };
            let last = &mut self.last.likeness;
            Self::read_list(bits, 2, &mut last[..count])?;
            if last[..count].iter().any(|step| !(0..8).contains(step)) {
                return Err(Broken("stereo likeness out of range"));
            }
            self.list[at].1.likeness = *last;
        }
        if head.levels.is_none() {
            self.last.levels = [0; 34];
        }
        if head.likeness.is_none() {
            self.last.likeness = [0; 34];
        }
        let mut phased = self.phased && count == 0;
        if head.extended {
            let mut size = bits.take(4);
            if size == 15 {
                size += bits.take(8);
            }
            let end = bits.at() + 8 * size as usize;
            if size > 0 && bits.take(2) == 0 {
                phased = bits.flag();
                if let (true, Some((levels, _))) = (phased, head.levels) {
                    let bands = if levels == 34 {
                        17
                    } else {
                        levels / 2 + levels / 20
                    };
                    self.read_phases(bits, bands)?;
                }
            }
            bits.go(end);
        }
        self.phased = phased;
        if !phased {
            (self.last.phases, self.last.overall) = ([0; 34], [0; 34]);
        }
        if count == 0 && !phased {
            self.list.push((times, self.last));
        }
        Ok(())
    }

    /// Reads phases of a number of bands.
    fn read_phases(&mut self, bits: &mut Bits, bands: usize) -> Result<(), Broken> {
        for (_, settings) in &mut self.list {
            for (code, last, list) in [
                (3, &mut self.last.phases, &mut settings.phases),
                (4, &mut self.last.overall, &mut settings.overall),
            ] {
                Self::read_list(bits, code, &mut last[..bands])?;
                last.iter_mut().for_each(|phase| *phase &= 7);
                *list = *last;
            }
        }
        Ok(())
    }

    /// Reads settings that are sent as changes from the last ones or from the
    /// band before.
    fn read_list(bits: &mut Bits, code: usize, last: &mut [i8]) -> Result<(), Broken> {
        let (codes, middle) = &CODES[code];
        let over_time = bits.flag();
        let mut before = 0;
        for value in last {
            let change = codes[usize::from(over_time)].read(bits) as i8 - middle;
            let base = if over_time { *value } else { before };
            *value = base.saturating_add(change);
            before = *value;
        }
        if bits.over() {
            return Err(Broken("stereo settings cut off"));
        }
        Ok(())
    }

    /// Brings settings to 20 or 34 bands.
    fn fit(&self, mut settings: Settings) -> Settings {
        let levels = self.head.levels.map_or(20, |levels| levels.0);
        let likeness = self.head.likeness.unwrap_or(20);
        if levels == 10 {
            double(&mut settings.levels, 10);
            double(&mut settings.phases, 5);
            double(&mut settings.overall, 5);
        }
        if likeness == 10 {
            double(&mut settings.likeness, 10);
        }
        let middle = |a: i8, b: i8| (a + b) / 2;
        if self.many && levels != 34 {
            settings.levels = spread(&settings.levels, middle);
            settings.phases = spread(&settings.phases, middle);
            settings.overall = spread(&settings.overall, middle);
        }
        if self.many && likeness != 34 {
            settings.likeness = spread(&settings.likeness, middle);
        }
        settings
    }

    /// Returns the factors for settings, which follow those of before.
    fn mix(&mut self, settings: &Settings) -> [Mix; 34] {
        /// How much louder the left channel is for each step, in dB.
        const COARSE: [f32; 8] = [0.0, 2.0, 4.0, 7.0, 10.0, 14.0, 18.0, 25.0];
        /// The same in fine steps.
        const FINE: [f32; 16] = [
            0.0, 2.0, 4.0, 6.0, 8.0, 10.0, 13.0, 16.0, 19.0, 22.0, 25.0, 30.0, 35.0, 40.0, 45.0,
            50.0,
        ];
        /// How alike the channels are for each step.
        const LIKENESS: [f32; 8] = [1.0, 0.937, 0.84118, 0.60092, 0.36764, 0.0, -0.589, -1.0];
        let fine = self.head.levels.is_some_and(|levels| levels.1);
        let steps: &[f32] = if fine { &FINE } else { &COARSE };
        let phases = settings.overall.iter().zip(&settings.phases);
        let mut now = [(0, 0); 34];
        for (now, (&overall, &phase)) in now.iter_mut().zip(phases) {
            *now = (overall, phase);
        }
        let mixes = std::array::from_fn(|band| {
            let level = settings.levels[band];
            let size = steps[usize::from(level.unsigned_abs()).min(steps.len() - 1)];
            let ratio = 10f32.powf(size.copysign(f32::from(level)) / 20.0);
            let alike = LIKENESS[settings.likeness[band] as usize & 7];
            let real = match self.head.turned {
                true => Self::turned(ratio, alike),
                false => Self::plain(ratio, alike),
            };
            if !self.phased {
                return real.map(|factor| (factor, 0.0));
            }
            let smooth = |pick: fn((i8, i8)) -> i8| {
                let point = |phase: i8| (f32::from(phase) * std::f32::consts::FRAC_PI_4).sin_cos();
                let [older, old] = [0, 1].map(|at| point(pick(self.phases[at][band])));
                let new = point(pick(now[band]));
                let sine = 0.25 * older.0 + 0.5 * old.0 + new.0;
                let cosine = 0.25 * older.1 + 0.5 * old.1 + new.1;
                sine.atan2(cosine)
            };
            let left = smooth(|phases| phases.0);
            let right = left - smooth(|phases| phases.1);
            let turns = [left, right, left, right];
            std::array::from_fn(|at| {
                let (sine, cosine) = turns[at].sin_cos();
                (real[at] * cosine, real[at] * sine)
            })
        });
        self.phases = [self.phases[1], now];
        mixes
    }

    /// Returns factors for a ratio of the channels and how alike they are.
    fn plain(ratio: f32, alike: f32) -> [f32; 4] {
        let right = (2.0 / (1.0 + ratio * ratio)).sqrt();
        let left = ratio * right;
        let half = 0.5 * alike.acos();
        let turn = half * (right - left) * std::f32::consts::FRAC_1_SQRT_2;
        let (a, b) = ((turn + half).sin_cos(), (turn - half).sin_cos());
        [left * a.1, right * b.1, left * a.0, right * b.0]
    }

    /// Returns factors in the way that turns the sound to its strongest side.
    fn turned(ratio: f32, alike: f32) -> [f32; 4] {
        let alike = alike.max(0.05);
        let mut angle = match ratio == 1.0 {
            true => std::f32::consts::FRAC_PI_4,
            false => 0.5 * (2.0 * ratio * alike / (ratio * ratio - 1.0)).atan(),
        };
        if angle < 0.0 {
            angle += std::f32::consts::FRAC_PI_2;
        }
        let sum = ratio + 1.0 / ratio;
        let shape = (1.0 + (4.0 * alike * alike - 4.0) / (sum * sum))
            .max(0.0)
            .sqrt();
        let blur = ((1.0 - shape) / (1.0 + shape)).max(0.0).sqrt().atan();
        let (angle, blur) = (angle.sin_cos(), blur.sin_cos());
        [
            angle.1 * blur.1,
            angle.0 * blur.1,
            -angle.0 * blur.0,
            angle.1 * blur.0,
        ]
        .map(|factor| factor * std::f32::consts::SQRT_2)
    }

    /// Changes the number of bands, if the settings do.
    fn change(&mut self) {
        let levels = self.head.levels.map(|levels| levels.0);
        let many = match (levels, self.head.likeness) {
            (None, None) => self.many,
            counts => counts.0 == Some(34) || counts.1 == Some(34),
        };
        if many == self.many {
            return;
        }
        self.many = many;
        let before = self.mixes;
        for at in 0..4 {
            let bring = |list: [f32; 34]| match many {
                true => spread(&list, |a, b| (a + b) / 2.0),
                false => gather(&list),
            };
            let re = bring(before.map(|mix| mix[at].0));
            let im = bring(before.map(|mix| mix[at].1));
            for (mix, pair) in self.mixes.iter_mut().zip(re.into_iter().zip(im)) {
                mix[at] = pair;
            }
        }
        self.phases = [[(0, 0); 34]; 2];
        self.powers = [[0.0; 3]; 34];
        let links = self.links.iter_mut().flatten();
        for list in self.parts.iter_mut().chain(links) {
            list.fill([0.0; PARTS]);
        }
    }

    /// Splits the lowest subbands into parts.
    fn split(&mut self, input: &Subbands, times: usize) {
        let plan = &self.plans[usize::from(self.many)];
        for (low, input) in self.low.iter_mut().zip([&input.re, &input.im]) {
            for (to, from) in low[SIDE..].iter_mut().zip(&input[..times + SIDE]) {
                to.copy_from_slice(&from[..5]);
            }
        }
        let split = plan.filters.len();
        for time in 0..times {
            let [re, im] = &mut self.parts;
            let (re, im) = (&mut re[PAST + time], &mut im[PAST + time]);
            for (part, (subband, factors)) in plan.filters.iter().enumerate() {
                let mut sum = (0.0, 0.0);
                for (n, factor) in factors.iter().enumerate() {
                    let row = time + 2 * SIDE - n;
                    let (a, b) = (self.low[0][row][*subband], self.low[1][row][*subband]);
                    sum.0 += a * factor.0 - b * factor.1;
                    sum.1 += a * factor.1 + b * factor.0;
                }
                (re[part], im[part]) = sum;
            }
            re[split..plan.parts].copy_from_slice(&input.re[time][plan.whole..]);
            im[split..plan.parts].copy_from_slice(&input.im[time][plan.whole..]);
        }
        for low in &mut self.low {
            low.copy_within(times..times + SIDE, 0);
        }
    }

    /// Blurs the parts at a time.
    fn blur(&mut self, time: usize) {
        let plan = &self.plans[usize::from(self.many)];
        let [re, im] = &self.parts;
        let count = plan.blurred;
        let (mut x, mut y) = ([0.0; PARTS], [0.0; PARTS]);
        let (from_re, from_im) = (&re[PAST + time - 2], &im[PAST + time - 2]);
        for k in 0..count {
            let turn = (plan.turn[0][k], plan.turn[1][k]);
            x[k] = from_re[k] * turn.0 - from_im[k] * turn.1;
            y[k] = from_re[k] * turn.1 + from_im[k] * turn.0;
        }
        for (link, rows) in self.links.iter_mut().enumerate() {
            let old = LINK + time - DELAYS[link];
            let (old_re, old_im) = (rows[0][old], rows[1][old]);
            let (new_re, new_im) = rows.split_at_mut(1);
            let (new_re, new_im) = (&mut new_re[0][LINK + time], &mut new_im[0][LINK + time]);
            let [turn_re, turn_im] = &plan.turns[link];
            let strengths = &plan.strengths[link];
            for k in 0..count {
                let a = old_re[k] * turn_re[k] - old_im[k] * turn_im[k] - strengths[k] * x[k];
                let b = old_re[k] * turn_im[k] + old_im[k] * turn_re[k] - strengths[k] * y[k];
                new_re[k] = x[k] + strengths[k] * a;
                new_im[k] = y[k] + strengths[k] * b;
                (x[k], y[k]) = (a, b);
            }
        }
        let near = count + 12;
        for (to, from) in [(&mut x, re), (&mut y, im)] {
            to[count..near].copy_from_slice(&from[PAST + time - 14][count..near]);
            to[near..plan.parts].copy_from_slice(&from[PAST + time - 1][near..plan.parts]);
        }
        let mut sums = [0.0; 34];
        let now = re[PAST + time].iter().zip(&im[PAST + time]);
        for ((re, im), &band) in now.zip(&plan.bands).take(plan.parts) {
            sums[usize::from(band)] += re * re + im * im;
        }
        let mut gains = [1.0; 34];
        for ((power, sum), gain) in self.powers.iter_mut().zip(sums).zip(&mut gains) {
            power[0] = (power[0] * 0.765_928_3).max(sum);
            power[1] += 0.25 * (sum - power[1]);
            power[2] += 0.25 * (power[0] - sum - power[2]);
            if 1.5 * power[2] > power[1] {
                *gain = power[1] / (1.5 * power[2]);
            }
        }
        for k in 0..plan.parts {
            let gain = gains[usize::from(plan.bands[k])];
            self.blurred[0][time][k] = x[k] * gain;
            self.blurred[1][time][k] = y[k] * gain;
        }
    }

    /// Returns the factors of each part, given those of each band.
    fn expand(&self, mixes: &[Mix; 34]) -> [[Line; 2]; 4] {
        let plan = &self.plans[usize::from(self.many)];
        let mut lines = [[[0.0; PARTS]; 2]; 4];
        for part in 0..plan.parts {
            let sign = if plan.reversed.contains(&part) {
                -1.0
            } else {
                1.0
            };
            for (line, factor) in lines.iter_mut().zip(mixes[usize::from(plan.bands[part])]) {
                line[0][part] = factor.0;
                line[1][part] = factor.1 * sign;
            }
        }
        lines
    }

    /// Mixes the parts at a time to both channels.
    fn join(
        &self,
        time: usize,
        factors: &[[Line; 2]; 4],
        left: (&mut Row, &mut Row),
        right: (&mut Row, &mut Row),
    ) {
        let plan = &self.plans[usize::from(self.many)];
        let (re, im) = (&self.parts[0][PAST + time], &self.parts[1][PAST + time]);
        let (x, y) = (&self.blurred[0][time], &self.blurred[1][time]);
        let split = plan.filters.len();
        for (side, (to_re, to_im)) in [left, right].into_iter().enumerate() {
            let ([a, b], [c, d]) = (&factors[side], &factors[side + 2]);
            let (mut sum_re, mut sum_im) = ([0.0; PARTS], [0.0; PARTS]);
            for k in 0..PARTS {
                sum_re[k] = a[k] * re[k] - b[k] * im[k] + c[k] * x[k] - d[k] * y[k];
                sum_im[k] = a[k] * im[k] + b[k] * re[k] + c[k] * y[k] + d[k] * x[k];
            }
            to_re[..plan.whole].fill(0.0);
            to_im[..plan.whole].fill(0.0);
            for (part, (subband, _)) in plan.filters.iter().enumerate() {
                to_re[*subband] += sum_re[part];
                to_im[*subband] += sum_im[part];
            }
            to_re[plan.whole..].copy_from_slice(&sum_re[split..plan.parts]);
            to_im[plan.whole..].copy_from_slice(&sum_im[split..plan.parts]);
        }
    }

    /// Makes two channels of the subbands of a frame, which are given with six
    /// more rows of the lowest ones. All above `top` are silent. The left channel
    /// replaces the input.
    pub fn run(&mut self, left: &mut Subbands, right: &mut Subbands, times: usize, top: usize) {
        if !self.active {
            right.re[..times].copy_from_slice(&left.re[..times]);
            right.im[..times].copy_from_slice(&left.im[..times]);
            return;
        }
        self.change();
        let plan = &self.plans[usize::from(self.many)];
        let silent = top + plan.filters.len() - plan.whole;
        let links = self.links.iter_mut().flatten();
        for list in self.parts.iter_mut().chain(links) {
            for row in list {
                row[silent..].fill(0.0);
            }
        }
        self.split(left, times);
        (0..times).for_each(|time| self.blur(time));
        let mut factors = self.expand(&self.mixes);
        let mut time = 0;
        for (end, settings) in std::mem::take(&mut self.list) {
            let settings = self.fit(settings);
            self.mixes = self.mix(&settings);
            let goal = self.expand(&self.mixes);
            let share = 1.0 / (end - time) as f32;
            let mut steps = goal;
            let places = steps.as_flattened_mut().as_flattened_mut().iter_mut();
            let now = factors.as_flattened().as_flattened();
            for (step, now) in places.zip(now) {
                *step = (*step - now) * share;
            }
            while time < end {
                let places = factors.as_flattened_mut().as_flattened_mut().iter_mut();
                for (now, step) in places.zip(steps.as_flattened().as_flattened()) {
                    *now += step;
                }
                self.join_row(time, &factors, left, right);
                time += 1;
            }
            factors = goal;
        }
        while time < times {
            self.join_row(time, &factors, left, right);
            time += 1;
        }
        for list in &mut self.parts {
            list.copy_within(times.., 0);
        }
        for list in self.links.iter_mut().flatten() {
            list.copy_within(times..times + LINK, 0);
        }
    }

    /// Mixes the parts at a time to the rows of both channels.
    fn join_row(
        &self,
        time: usize,
        factors: &[[Line; 2]; 4],
        left: &mut Subbands,
        right: &mut Subbands,
    ) {
        self.join(
            time,
            factors,
            (&mut left.re[time], &mut left.im[time]),
            (&mut right.re[time], &mut right.im[time]),
        );
    }
}
