//! Finds out what helps to code a frame of the transform layer well: whether it
//! has an attack, where bands need more resolution in time or more bits, and how
//! alike its channels are. None of this is laid down by the standard.

use super::allocation::Shape;
use super::bands::haar;
use super::energy::Energies;
use super::tables::{EDGES, LOG_WIDTH, MEANS};
use super::{BANDS, LONGEST, Resolution, WIDEST, change_of};

/// The coefficients of each channel.
pub type Values = [[f32; LONGEST]; 2];

/// How strong attacks are that short blocks are worth it.
const ATTACK: f32 = 200.0;

/// Returns how much louder some samples of a channel get than others are, on a
/// scale where 200 is an attack that others do not hide.
fn attack(samples: &[f32]) -> f32 {
    let mut pairs = [0.0; LONGEST];
    let count = samples.len() / 2;
    let (mut first, mut second) = (0.0, 0.0);
    let mut sum = 0.0;
    let mut level = 0.0;
    for (n, (pair, out)) in samples
        .as_chunks::<2>()
        .0
        .iter()
        .zip(&mut pairs)
        .enumerate()
    {
        let mut energy = 0.0;
        for &x in pair {
            let high = first + x;
            first = second + high - 2.0 * x;
            second = x - 0.5 * high;
            energy += high * high;
        }
        if n < 6 {
            energy = 0.0;
        }
        sum += energy;
        level += 0.0625 * (energy - level);
        *out = level;
    }
    let (mut level, mut most) = (0.0f32, 0.0f32);
    for out in pairs[..count].iter_mut().rev() {
        level += 0.125 * (*out - level);
        *out = level;
        most = most.max(*out);
    }
    let mean = (sum * most * 0.5 * count as f32).sqrt();
    if mean <= 1e-9 {
        return 0.0;
    }
    let scale = 64.0 * count as f32 / mean;
    let places = pairs[12..count - 5].iter().step_by(4);
    let count = places.len() as f32;
    let hidden: f32 = places
        .map(|own| (384.0 / (scale * own + 0.4)).min(255.0))
        .sum();
    hidden * 64.0 / 6.0 / count
}

/// What the shape of a frame in time is like.
#[derive(Clone, Copy, Debug, Default)]
pub struct Course {
    /// Whether short blocks are worth it.
    pub transient: bool,
    /// How uneven it is, from 0 to 1.
    pub uneven: f32,
    /// The channel that is most uneven.
    pub channel: usize,
}

/// Looks for attacks in the samples of each channel.
pub fn course<'a>(channels: impl Iterator<Item = &'a [f32]>) -> Course {
    let (mut most, mut channel) = (0.0, 0);
    for (n, samples) in channels.enumerate() {
        let own = attack(samples);
        if own > most {
            (most, channel) = (own, n);
        }
    }
    let level = ((27.0 * most).sqrt() - 42.0).clamp(0.0, 163.0);
    Course {
        transient: most > ATTACK,
        uneven: (0.0069 * level - 0.139).max(0.0).sqrt(),
        channel,
    }
}

/// Returns the logarithm of the energy of each band, less its mean.
pub fn energies(shape: Shape, values: &Values) -> Energies {
    let mut energies = [[super::energy::SILENT; BANDS]; 2];
    for (energies, values) in energies.iter_mut().zip(values).take(shape.channels) {
        for (band, energy) in energies.iter_mut().enumerate().take(shape.end) {
            let from = EDGES[band] << shape.size;
            let sum: f32 = values[from..from + shape.width(band)]
                .iter()
                .map(|x| x * x)
                .sum();
            *energy = 0.5 * (sum + 1e-27).log2() - f32::from(MEANS[band]) / 16.0;
        }
    }
    energies
}

/// Returns how hard values are to code at a resolution: less if few of them are
/// large. Finer resolution in time is made a bit less welcome by `bias`.
fn hardness(values: &[f32], places: i32, bias: f32) -> f32 {
    let sum: f32 = values.iter().map(|x| x.abs()).sum();
    sum + sum * bias * places as f32
}

/// Finds how the resolution of a band had better change: twice as many places as
/// frequency gets finer, or as time gets finer if negative.
fn best_change(shape: Shape, band: usize, values: &[f32], transient: bool, bias: f32) -> i32 {
    let size = shape.size as i32;
    let mut own = [0.0; WIDEST];
    let own = &mut own[..values.len()];
    own.copy_from_slice(values);
    let narrow = shape.width(band) >> shape.size == 1;
    let start = if transient { size } else { 0 };
    let mut least = hardness(own, start, bias);
    let mut best = 0;
    if transient && !narrow {
        let mut finer = [0.0; WIDEST];
        let finer = &mut finer[..values.len()];
        finer.copy_from_slice(values);
        haar(finer, 1 << size);
        let own = hardness(finer, size + 1, bias);
        if own < least {
            (least, best) = (own, -1);
        }
    }
    for step in 0..size + i32::from(!transient && !narrow) {
        let places = if transient { size - step - 1 } else { step + 1 };
        haar(own, 1 << step);
        let own = hardness(own, places, bias);
        if own < least {
            (least, best) = (own, step + 1);
        }
    }
    let change = if transient { 2 * best } else { -2 * best };
    if narrow && (change == 0 || change == -2 * size) {
        change - 1
    } else {
        change
    }
}

/// Finds the cheapest way to change the resolution of bands, where each change
/// from band to band costs `price`.
pub fn resolution(
    shape: Shape,
    values: &[f32; LONGEST],
    transient: bool,
    uneven: f32,
    price: i32,
) -> Resolution {
    let bias = 0.04 * (0.5 - uneven).max(-0.25);
    let mut wanted = [0; BANDS];
    for (band, wanted) in wanted.iter_mut().enumerate().take(shape.end) {
        let from = EDGES[band] << shape.size;
        let values = &values[from..from + shape.width(band)];
        *wanted = best_change(shape, band, values, transient, bias);
    }
    let way = |choice: bool| {
        let cost = |band: usize, flag: bool| {
            13 * (wanted[band] - 2 * change_of(shape.size, transient, choice, flag)).abs()
        };
        let first = if transient { 0 } else { price };
        let mut costs = [cost(0, false), cost(0, true) + first];
        let mut from = [[false, true]; BANDS];
        for (band, from) in from.iter_mut().enumerate().take(shape.end).skip(1) {
            let [stay, turn] = costs;
            from[0] = turn + price < stay;
            from[1] = stay + price >= turn;
            costs = [
                stay.min(turn + price) + cost(band, false),
                turn.min(stay + price) + cost(band, true),
            ];
        }
        let mut flag = costs[1] < costs[0];
        let mut flags = [false; BANDS];
        for band in (0..shape.end).rev() {
            flags[band] = flag;
            flag = from[band][usize::from(flag)];
        }
        (costs[0].min(costs[1]), Resolution { flags, choice })
    };
    let (cost, own) = way(false);
    let (other_cost, other) = way(true);
    if transient && other_cost < cost {
        other
    } else {
        own
    }
}

/// What decides how much pulses are spread.
#[derive(Clone, Copy, Debug)]
pub struct Tone {
    /// How much like a tone the last frames were.
    level: i32,
    /// How much the high bands were like one.
    high: i32,
    /// The last choice of how much to spread.
    pub spread: usize,
    /// The shape for the pitch filter that fits.
    pub taps: usize,
}

impl Default for Tone {
    fn default() -> Self {
        Tone {
            level: 256,
            high: 0,
            spread: 2,
            taps: 0,
        }
    }
}

impl Tone {
    /// Chooses how much pulses are spread in a frame of normalized `values`: the
    /// less the fewer of them are large.
    pub fn learn(&mut self, shape: Shape, values: &Values) {
        let (mut sum, mut bands, mut high) = (0, 0, 0);
        for values in &values[..shape.channels] {
            for (band, edge) in EDGES.iter().enumerate().take(shape.end) {
                let width = shape.width(band);
                if width <= 8 {
                    continue;
                }
                let from = edge << shape.size;
                let mut counts = [0; 3];
                for x in &values[from..from + width] {
                    let part = x * x * width as f32;
                    for (count, most) in counts.iter_mut().zip([0.25, 0.0625, 0.015_625]) {
                        *count += usize::from(part < most);
                    }
                }
                if band > BANDS - 4 {
                    high += (32 * (counts[0] + counts[1]) / width) as i32;
                }
                sum += counts
                    .iter()
                    .map(|&count| i32::from(2 * count >= width))
                    .sum::<i32>();
                bands += 1;
            }
        }
        if bands == 0 {
            return;
        }
        if shape.end == BANDS {
            self.high = (self.high + high / (4 * shape.channels as i32)) / 2;
            let lean = match self.taps {
                2 => 4,
                0 => -4,
                _ => 0,
            };
            self.taps = match self.high + lean {
                23.. => 2,
                19..=22 => 1,
                _ => 0,
            };
        }
        let sum = (sum * 256 / bands + self.level) / 2;
        self.level = sum;
        let sum = (3 * sum + ((3 - self.spread as i32) * 128 + 64) + 2) / 4;
        self.spread = match sum {
            ..80 => 3,
            80..256 => 2,
            256..384 => 1,
            _ => 0,
        };
    }
}

/// Which bands stand out and by how much.
#[derive(Clone, Copy, Debug)]
pub struct Peaks {
    /// How many times each band gets more bits than usual.
    pub boosts: [i32; BANDS],
    /// How many eighths of bits that takes.
    pub bits: i32,
    /// How far the loudest band is above what cannot be heard.
    pub depth: f32,
    /// The last band that can be heard.
    pub loudest: usize,
}

/// Returns the energy of the floor below which nothing is heard.
fn floor(band: usize) -> f32 {
    let place = (band + 5) as f32;
    0.0625 * LOG_WIDTH[band] as f32 + 0.5 - 7.0 - f32::from(MEANS[band]) / 16.0
        + 0.0062 * place * place
}

/// Finds bands that are much louder than their neighbors, and so need more bits,
/// at most `most` eighths of bits. `calm` are energies that short blocks did not
/// smear.
pub fn peaks(
    shape: Shape,
    energies: &Energies,
    calm: &Energies,
    transient: bool,
    is_even: bool,
    most: i32,
) -> Peaks {
    let end = shape.end;
    let mut depth = -32.0f32;
    let mut loudest = shape.start;
    for energies in &energies[..shape.channels] {
        for (band, energy) in energies.iter().enumerate().take(end) {
            let own = energy - floor(band);
            depth = depth.max(own);
            if own > -2.0 {
                loudest = loudest.max(band);
            }
        }
    }
    let mut peaks = Peaks {
        boosts: [0; BANDS],
        bits: 0,
        depth,
        loudest: (loudest + 1).min(end - 1),
    };
    if most <= 0 || shape.size == 0 || shape.start > 0 {
        return peaks;
    }
    let mut below = [[0.0f32; BANDS]; 2];
    for (below, calm) in below.iter_mut().zip(calm).take(shape.channels) {
        below[0] = calm[0];
        let mut last = 0;
        for band in 1..end {
            if calm[band] > calm[band - 1] + 0.5 {
                last = band;
            }
            below[band] = (below[band - 1] + 1.5).min(calm[band]);
        }
        for band in (0..last).rev() {
            below[band] = below[band].min((below[band + 1] + 2.0).min(calm[band]));
        }
        for band in 2..end - 2 {
            let mut near: [f32; 5] = std::array::from_fn(|n| calm[band - 2 + n]);
            near.sort_unstable_by(f32::total_cmp);
            below[band] = below[band].max(near[2] - 1.0);
        }
        let edge = |a: usize| {
            let (low, high) = (calm[a].min(calm[a + 1]), calm[a].max(calm[a + 1]));
            high.min(low.max(calm[a + 2])) - 1.0
        };
        let (first, last) = (edge(0), edge(end - 3));
        for (band, least) in [(0, first), (1, first), (end - 2, last), (end - 1, last)] {
            below[band] = below[band].max(least);
        }
        for (band, below) in below.iter_mut().enumerate().take(end) {
            *below = below.max(floor(band));
        }
    }
    for band in 0..end {
        let mut above = if shape.channels == 2 {
            let [left, right] = &mut below;
            right[band] = right[band].max(left[band] - 4.0);
            left[band] = left[band].max(right[band] - 4.0);
            0.5 * ((calm[0][band] - left[band]).max(0.0) + (calm[1][band] - right[band]).max(0.0))
        } else {
            (calm[0][band] - below[0][band]).max(0.0)
        };
        if is_even && !transient {
            above *= 0.5;
        }
        if band < 8 {
            above *= 2.0;
        }
        if band >= 12 {
            above *= 0.5;
        }
        let above = above.min(4.0);
        let width = (shape.channels * shape.width(band)) as i32;
        let (boost, bits) = match width {
            ..6 => {
                let boost = above as i32;
                (boost, boost * width * 8)
            }
            6..=48 => {
                let boost = (above * width as f32 / 6.0) as i32;
                (boost, boost * 6 * 8)
            }
            _ => {
                let boost = (above * 8.0) as i32;
                (boost, boost * width)
            }
        };
        if peaks.bits + bits > most {
            break;
        }
        peaks.boosts[band] = boost;
        peaks.bits += bits;
    }
    peaks
}

/// How alike two channels are.
#[derive(Clone, Copy, Debug, Default)]
pub struct Likeness {
    /// How much the tilt of the bits changes as the low bands of both are alike.
    pub tilt: f32,
    /// How much of the bits both can share.
    pub shared: f32,
    /// Whether they had better be coded apart.
    pub dual: bool,
}

/// Compares normalized channels, given how much could be shared before.
pub fn likeness(shape: Shape, values: &Values, shared: f32) -> Likeness {
    let [left, right] = values;
    let product = |band: usize| {
        let range = EDGES[band] << shape.size..EDGES[band + 1] << shape.size;
        let pairs = left[range.clone()].iter().zip(&right[range]);
        pairs.map(|(a, b)| a * b).sum::<f32>()
    };
    let low = (0..8).map(product).sum::<f32>() / 8.0;
    let low = low.abs().min(1.0);
    let least = (8..shape.end.min(13)).fold(low, |least, band| least.min(product(band).abs()));
    let logarithm = |own: f32| (1.001 - own * own).log2();
    let end = EDGES[13] << shape.size;
    let (mut apart, mut mixed) = (0.0, 0.0);
    for (a, b) in left[..end].iter().zip(&right[..end]) {
        apart += a.abs() + b.abs();
        mixed += (a + b).abs() + (a - b).abs();
    }
    let freedom = (EDGES[13] << (shape.size + 1)) as f32;
    let angles = if shape.size > 1 { 13.0 } else { 5.0 };
    Likeness {
        tilt: (0.75 * logarithm(low)).max(-4.0),
        shared: (shared + 0.25).min(-0.5 * logarithm(least)),
        dual: (freedom + angles) * mixed * std::f32::consts::FRAC_1_SQRT_2 > freedom * apart,
    }
}

/// Chooses the tilt of the bits from low bands to high ones.
pub fn trim(shape: Shape, energies: &Energies, rate: f32, likeness: f32, uneven: f32) -> i32 {
    let mut trim = (4.0 + (rate - 64000.0) / 16000.0).clamp(4.0, 5.0) + likeness;
    let mut slope = 0.0;
    for energies in &energies[..shape.channels] {
        for (band, energy) in energies.iter().enumerate().take(shape.end - 1) {
            slope += energy * (2 + 2 * band as i32 - shape.end as i32) as f32;
        }
    }
    slope /= (shape.channels * (shape.end - 1)) as f32;
    trim -= ((slope + 1.0) / 6.0).clamp(-2.0, 2.0);
    trim -= 2.0 * uneven;
    (trim + 0.5).floor().clamp(0.0, 10.0) as i32
}

/// The rates in thousands of bits a second from which each band has two shapes,
/// and by how much they shift so that choices stay.
const JOINT: [(f32, f32); BANDS] = [
    (1.0, 1.0),
    (2.0, 1.0),
    (3.0, 1.0),
    (4.0, 1.0),
    (5.0, 1.0),
    (6.0, 1.0),
    (7.0, 1.0),
    (8.0, 2.0),
    (16.0, 2.0),
    (24.0, 2.0),
    (36.0, 2.0),
    (44.0, 2.0),
    (50.0, 2.0),
    (56.0, 2.0),
    (62.0, 3.0),
    (67.0, 3.0),
    (72.0, 4.0),
    (79.0, 5.0),
    (88.0, 6.0),
    (106.0, 8.0),
    (134.0, 8.0),
];

/// Returns the band from which channels share one shape at a rate, given the last
/// one.
pub fn intensity(rate: f32, last: usize) -> usize {
    let rate = rate / 1000.0;
    let own = JOINT.iter().take_while(|own| rate >= own.0).count();
    if own > last && last < BANDS && rate < JOINT[last].0 + JOINT[last].1
        || own < last && rate > JOINT[last - 1].0 - JOINT[last - 1].1
    {
        last
    } else {
        own
    }
}
