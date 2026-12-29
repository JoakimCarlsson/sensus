//! Spectral band replication: what a stream says about high subbands.

use super::bits::{Bits, Codes};
use super::tables;
use crate::Broken;
use std::sync::LazyLock;

/// The most envelopes of a frame.
pub(crate) const ENVELOPES: usize = 5;
/// The most bands of an envelope.
pub(crate) const BANDS: usize = 48;

/// The codes of envelopes: over time and over frequency, for levels and for the
/// balance, in fine and in coarse steps, and after that those of noise.
static CODES: LazyLock<[[Codes; 2]; 6]> = LazyLock::new(|| {
    let pair =
        |time: &'static [u16], frequency: &'static [u16]| [Codes::new(frequency), Codes::new(time)];
    [
        pair(
            &tables::ENVELOPE_TIME_FINE,
            &tables::ENVELOPE_FREQUENCY_FINE,
        ),
        pair(&tables::ENVELOPE_TIME, &tables::ENVELOPE_FREQUENCY),
        pair(&tables::BALANCE_TIME_FINE, &tables::BALANCE_FREQUENCY_FINE),
        pair(&tables::BALANCE_TIME, &tables::BALANCE_FREQUENCY),
        pair(&tables::NOISE_TIME, &tables::ENVELOPE_FREQUENCY),
        pair(&tables::NOISE_BALANCE_TIME, &tables::BALANCE_FREQUENCY),
    ]
});

/// What rarely changes from frame to frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Header {
    /// Whether envelopes come in coarse steps.
    coarse: bool,
    /// The start and the stop of the subbands, whether and how they are grouped,
    /// how many of the lowest groups are left out, and how many bands noise has.
    layout: [u8; 6],
    /// How many bands per octave limit the gain.
    limits: u8,
    /// How much the gain is limited.
    pub limit: u8,
    /// Whether each subband is measured alone.
    pub single: bool,
    /// Whether gains change slowly.
    pub smooth: bool,
}

impl Header {
    /// Reads it.
    fn read(bits: &mut Bits) -> Self {
        let coarse = bits.flag();
        let [start, stop] = [(); 2].map(|()| bits.take(4) as u8);
        let cross = bits.take(3) as u8;
        bits.skip(2);
        let (first, second) = (bits.flag(), bits.flag());
        let mut layout = [start, stop, cross, 2, 1, 2];
        if first {
            layout[3] = bits.take(2) as u8;
            layout[4] = bits.take(1) as u8;
            layout[5] = bits.take(2) as u8;
        }
        let mut header = Self {
            coarse,
            layout,
            limits: 2,
            limit: 2,
            single: true,
            smooth: false,
        };
        if second {
            header.limits = bits.take(2) as u8;
            header.limit = bits.take(2) as u8;
            header.single = bits.flag();
            header.smooth = !bits.flag();
        }
        header
    }
}

/// Which subbands belong together. All lists hold where bands start and the last
/// ends.
#[derive(Clone, Debug, Default)]
pub(crate) struct Layout {
    /// The first subband that may be made up.
    pub first: usize,
    /// The bands of fine envelopes.
    pub fine: Vec<usize>,
    /// The bands of rough envelopes.
    pub rough: Vec<usize>,
    /// The bands of noise.
    pub noise: Vec<usize>,
    /// The bands that limit the gain.
    pub limits: Vec<usize>,
    /// From where and how many subbands are copied.
    pub patches: Vec<(usize, usize)>,
}

/// Returns the widths of `count` bands that grow from one subband to another.
fn widths(from: usize, to: usize, count: usize) -> Vec<usize> {
    let ratio = to as f64 / from as f64;
    let border = |at: usize| (from as f64 * ratio.powf(at as f64 / count as f64)).round() as usize;
    let mut list: Vec<usize> = (0..count).map(|at| border(at + 1) - border(at)).collect();
    list.sort_unstable();
    list
}

/// Returns how many bands of a number per octave fit between two subbands.
fn octaves(from: usize, to: usize, bands: f64) -> usize {
    2 * (bands * (to as f64 / from as f64).log2() / 2.0).round() as usize
}

impl Layout {
    /// Works out the bands for a header at a rate, which is that of the output.
    fn new(header: &Header, rate: u32) -> Result<Self, Broken> {
        let [start, stop, cross, scale, alter, noise] = header.layout.map(usize::from);
        let offsets: [i32; 16] = match rate {
            0..18783 => [-8, -7, -6, -5, -4, -3, -2, -1, 0, 1, 2, 3, 4, 5, 6, 7],
            18783..23004 => [-5, -4, -3, -2, -1, 0, 1, 2, 3, 4, 5, 6, 7, 9, 11, 13],
            23004..27713 => [-5, -3, -2, -1, 0, 1, 2, 3, 4, 5, 6, 7, 9, 11, 13, 16],
            27713..37566 => [-6, -4, -2, -1, 0, 1, 2, 3, 4, 5, 6, 7, 9, 11, 13, 16],
            37566..=64000 => [-4, -2, -1, 0, 1, 2, 3, 4, 5, 6, 7, 9, 11, 13, 16, 20],
            _ => [-2, -1, 0, 1, 2, 3, 4, 5, 6, 7, 9, 11, 13, 16, 20, 24],
        };
        let (low, high) = match rate {
            0..32000 => (3000.0, 6000.0),
            32000..64000 => (4000.0, 8000.0),
            _ => (5000.0, 10000.0),
        };
        let subband = |frequency: f64| (frequency * 128.0 / f64::from(rate)).round();
        let first = subband(low) as i32 + offsets[start];
        let first = usize::try_from(first).unwrap_or_default();
        if first == 0 {
            return Err(Broken("replication starts too low"));
        }
        let last = match stop {
            14 => 2 * first,
            15 => 3 * first,
            _ => {
                let from = subband(high) as usize;
                from + widths(from, 64, 13)[..stop].iter().sum::<usize>()
            }
        }
        .min(64);
        let most = match rate {
            0..=32000 => 48,
            32001..48000 => 35,
            _ => 32,
        };
        if last <= first || last - first > most {
            return Err(Broken("replication covers too much"));
        }
        let master = match scale {
            0 => Self::even(first, last, alter + 1)?,
            _ => Self::growing(first, last, [12.0, 10.0, 8.0][scale - 1], alter == 1)?,
        };
        if cross + 1 >= master.len() {
            return Err(Broken("replication leaves out all"));
        }
        let fine = master[cross..].to_vec();
        let odd = (fine.len() - 1) % 2;
        let rough = (0..fine.len()).filter(|&at| at == 0 || at % 2 == odd);
        let rough: Vec<usize> = rough.map(|at| fine[at]).collect();
        let (from, to) = (fine[0], fine[fine.len() - 1]);
        if from > 32 {
            return Err(Broken("replication starts too high"));
        }
        let count = (noise as f64 * (to as f64 / from as f64).log2()).round();
        let count = (count as usize).max(1);
        if count > 5 || count >= rough.len() {
            return Err(Broken("too many bands of noise"));
        }
        let mut at = 0;
        let mut noise = vec![rough[0]];
        for left in (1..=count).rev() {
            at += (rough.len() - 1 - at) / left;
            noise.push(rough[at]);
        }
        let mut layout = Self {
            first,
            fine,
            rough,
            noise,
            ..Self::default()
        };
        layout.patch(&master, rate)?;
        layout.limit(header.limits);
        Ok(layout)
    }

    /// Returns bands of the same width, or nearly so.
    fn even(first: usize, last: usize, width: usize) -> Result<Vec<usize>, Broken> {
        let room = last - first;
        let count = match width {
            1 => 2 * (room / 2),
            _ => 2 * ((room + 2) / 4),
        };
        if count == 0 {
            return Err(Broken("no bands"));
        }
        let rest = room as isize - (count * width) as isize;
        let mut borders = vec![first];
        for at in 0..count {
            let extra = match rest {
                ..0 => -isize::from((at as isize) < -rest),
                _ => isize::from((count - at) as isize <= rest),
            };
            borders.push(borders[at] + (width as isize + extra) as usize);
        }
        Ok(borders)
    }

    /// Returns bands that grow with the frequency, `bands` for an octave.
    fn growing(first: usize, last: usize, bands: f64, wide: bool) -> Result<Vec<usize>, Broken> {
        let split = last as f64 / first as f64 > 2.2449;
        let middle = if split { 2 * first } else { last };
        let count = octaves(first, middle, bands);
        if count == 0 {
            return Err(Broken("no bands"));
        }
        let mut all = widths(first, middle, count);
        if split {
            let warp = if wide { 1.3 } else { 1.0 };
            let count = octaves(middle, last, bands / warp);
            if count == 0 {
                return Err(Broken("no bands"));
            }
            let mut upper = widths(middle, last, count);
            let widest = all[all.len() - 1];
            if upper[0] < widest {
                let most = (upper[count - 1] - upper[0]) / 2;
                let change = (widest - upper[0]).min(most);
                upper[0] += change;
                upper[count - 1] -= change;
                upper.sort_unstable();
            }
            all.extend(upper);
        }
        if all.contains(&0) {
            return Err(Broken("empty bands"));
        }
        let mut sum = first;
        let ends = all.into_iter().map(|width| {
            sum += width;
            sum
        });
        Ok(std::iter::once(first).chain(ends).collect())
    }

    /// Decides which low subbands are copied to which high ones.
    fn patch(&mut self, master: &[usize], rate: u32) -> Result<(), Broken> {
        let (from, to) = (self.fine[0], self.fine[self.fine.len() - 1]);
        let goal = (2.048e6 / f64::from(rate)).round() as usize;
        let last = master.len() - 1;
        let mut k = match goal < to {
            true => master.iter().filter(|&&border| border < goal).count(),
            false => last,
        };
        let (mut source, mut done) = (self.first, from);
        for _ in 0..16 {
            let mut at = k;
            let (border, odd) = loop {
                let border = master[at];
                let odd = (border + self.first - 2) % 2;
                if border + odd < self.first + source {
                    break (border, odd);
                }
                at = at.checked_sub(1).ok_or(Broken("nothing to copy"))?;
            };
            let count = border.saturating_sub(done);
            if count > 0 {
                if self.patches.len() == 6 {
                    break;
                }
                let start = (self.first - odd).checked_sub(count);
                let start = start.ok_or(Broken("too much to copy"))?;
                self.patches.push((start, count));
                (done, source) = (border, border);
            } else {
                source = from;
            }

            if master[k] < border + 3 {
                k = last;
            }
            if border == to {
                if self.patches.len() > 1 && self.patches.last().is_some_and(|patch| patch.1 < 3) {
                    self.patches.pop();
                }
                return Ok(());
            }
        }
        Err(Broken("too many copies"))
    }

    /// Works out the bands that limit the gain.
    fn limit(&mut self, limits: u8) {
        let (from, to) = (self.fine[0], self.fine[self.fine.len() - 1]);
        if limits == 0 {
            self.limits = vec![from, to];
            return;
        }
        let bands = [1.2, 2.0, 3.0][usize::from(limits) - 1];
        let mut borders = vec![from];
        for patch in &self.patches {
            borders.push(borders[borders.len() - 1] + patch.1);
        }
        let mut list = self.rough.clone();
        list.extend(&borders[1..borders.len() - 1]);
        list.sort_unstable();
        let mut at = 1;
        while at < list.len() {
            let (low, high) = (list[at - 1], list[at]);
            if (high as f64 / low as f64).log2() * bands >= 0.49 {
                at += 1;
            } else if high == low || !borders.contains(&high) {
                list.remove(at);
            } else if !borders.contains(&low) {
                list.remove(at - 1);
            } else {
                at += 1;
            }
        }
        self.limits = list;
    }

    /// Returns the bands of envelopes, fine or rough.
    pub fn bands(&self, fine: bool) -> &[usize] {
        if fine { &self.fine } else { &self.rough }
    }

    /// Returns how many high subbands there are.
    pub fn width(&self) -> usize {
        self.fine[self.fine.len() - 1] - self.fine[0]
    }
}

/// How a frame is divided in time. Times are counted in slots of two samples of
/// a subband.
#[derive(Clone, Debug, Default)]
pub(crate) struct Grid {
    /// Where envelopes start and the last ends.
    pub times: Vec<usize>,
    /// Which envelopes are fine.
    pub fine: [bool; ENVELOPES],
    /// Where noise starts and the last ends.
    pub noise: Vec<usize>,
    /// The envelope before which a sound starts all of a sudden.
    pub attack: Option<usize>,
    /// Whether envelopes come in coarse steps.
    coarse: bool,
}

impl Grid {
    /// Reads it, for a frame of a number of slots.
    fn read(bits: &mut Bits, slots: usize, coarse: bool) -> Result<Self, Broken> {
        let class = bits.take(2);
        let mut grid = Self {
            coarse,
            ..Self::default()
        };
        if class == 0 {
            let count = 1 << bits.take(2);
            if count > 4 {
                return Err(Broken("too many envelopes"));
            }
            grid.coarse &= count > 1;
            grid.fine = [bits.flag(); ENVELOPES];
            let step = (slots as f64 / count as f64).round() as usize;
            grid.times = (0..count).map(|at| at * step).chain([slots]).collect();
            grid.noise = match count {
                1 => vec![0, slots],
                _ => vec![0, grid.times[count / 2], slots],
            };
            return Ok(grid);
        }
        let (late, open) = (class != 1, class != 2);
        let start = if late { bits.take(2) as usize } else { 0 };
        let end = slots + if open { bits.take(2) as usize } else { 0 };
        let mut counts = [0; 2];
        if late {
            counts[0] = bits.take(2) as usize;
        }
        if open {
            counts[1] = bits.take(2) as usize;
        }
        let count = counts[0] + counts[1] + 1;
        if count > ENVELOPES {
            return Err(Broken("too many envelopes"));
        }
        let mut times = vec![start];
        for at in 0..counts[0] {
            times.push(times[at] + 2 * bits.take(2) as usize + 2);
        }
        let mut ends = vec![end];
        for at in 0..counts[1] {
            let step = 2 * bits.take(2) as usize + 2;
            ends.push(
                ends[at]
                    .checked_sub(step)
                    .ok_or(Broken("envelope too long"))?,
            );
        }
        times.extend(ends.into_iter().rev());
        if times.windows(2).any(|pair| pair[0] >= pair[1]) {
            return Err(Broken("envelopes out of order"));
        }
        let pointer = bits.take((count as u32).ilog2() + 1) as usize;
        if pointer > count + 1 {
            return Err(Broken("no such envelope"));
        }
        for at in 0..count {
            let at = if class == 1 { count - 1 - at } else { at };
            grid.fine[at] = bits.flag();
        }
        grid.attack = match (class, pointer) {
            (_, 0) | (2, 1) => None,
            (2, _) => Some(pointer - 1),
            _ => Some(count + 1 - pointer),
        };
        let middle = match (class, pointer) {
            (2, 0) => 1,
            (_, 0 | 1) => count - 1,
            (2, _) => pointer - 1,
            _ => count + 1 - pointer,
        };
        grid.noise = match count {
            1 => vec![start, end],
            _ => vec![start, times[middle], end],
        };
        grid.times = times;
        Ok(grid)
    }

    /// Returns how many envelopes there are.
    pub fn count(&self) -> usize {
        self.times.len().saturating_sub(1)
    }
}

/// What a frame says about the high subbands of one channel.
#[derive(Clone)]
pub(crate) struct Detail {
    /// How it is divided in time.
    pub grid: Grid,
    /// How tonal each band of noise is made.
    pub tones: [u8; 5],
    /// The energy of each band of each envelope.
    pub energies: [[f32; BANDS]; ENVELOPES],
    /// How much noise there is for each part that is not, by time and band.
    pub shares: [[f32; 5]; 2],
    /// Which fine bands have a sine.
    pub sines: u64,
    /// The levels of the last envelope, by subband.
    level: [i16; BANDS],
    /// The levels of the last noise.
    noise: [i16; 5],
}

impl Detail {
    /// Starts with nothing known.
    fn new() -> Self {
        Self {
            grid: Grid::default(),
            tones: [0; 5],
            energies: [[0.0; BANDS]; ENVELOPES],
            shares: [[0.0; 5]; 2],
            sines: 0,
            level: [0; BANDS],
            noise: [0; 5],
        }
    }

    /// Reads the levels of envelopes, which are sent as changes over time or
    /// over frequency.
    fn read_levels(
        &mut self,
        bits: &mut Bits,
        layout: &Layout,
        over_time: [bool; ENVELOPES],
        balance: bool,
    ) -> Result<[[i16; BANDS]; ENVELOPES], Broken> {
        let coarse = self.grid.coarse;
        let codes = &CODES[2 * usize::from(balance) + usize::from(coarse)];
        let middle = [[60, 31], [24, 12]][usize::from(balance)][usize::from(coarse)];
        let step = if balance { 2 } else { 1 };
        let width = 7 - u32::from(balance) - u32::from(coarse);
        let from = layout.fine[0];
        let mut all = [[0; BANDS]; ENVELOPES];
        for (at, levels) in all.iter_mut().enumerate().take(self.grid.count()) {
            let mut sum = 0;
            for (band, borders) in layout.bands(self.grid.fine[at]).windows(2).enumerate() {
                let subbands = borders[0] - from..borders[1] - from;
                sum = if over_time[at] {
                    let change = codes[1].read(bits) as i16 - middle;
                    self.level[subbands.start] + step * change
                } else if band == 0 {
                    step * bits.take(width) as i16
                } else {
                    sum + step * (codes[0].read(bits) as i16 - middle)
                };
                if !(0..128).contains(&sum) {
                    return Err(Broken("envelope out of range"));
                }
                levels[band] = sum;
                self.level[subbands].fill(sum);
            }
        }
        Ok(all)
    }

    /// Reads the levels of noise.
    fn read_noise(
        &mut self,
        bits: &mut Bits,
        layout: &Layout,
        over_time: [bool; 2],
        balance: bool,
    ) -> Result<[[i16; 5]; 2], Broken> {
        let codes = &CODES[4 + usize::from(balance)];
        let (middle, step, most) = if balance { (12, 2, 24) } else { (31, 1, 30) };
        let mut all = [[0; 5]; 2];
        for (at, levels) in all.iter_mut().enumerate().take(self.grid.noise.len() - 1) {
            for band in 0..layout.noise.len() - 1 {
                let level = if over_time[at] {
                    self.noise[band] + step * (codes[1].read(bits) as i16 - middle)
                } else if band == 0 {
                    step * bits.take(5) as i16
                } else {
                    levels[band - 1] + step * (codes[0].read(bits) as i16 - middle)
                };
                if !(0..=most).contains(&level) {
                    return Err(Broken("noise out of range"));
                }
                levels[band] = level;
                self.noise[band] = level;
            }
        }
        Ok(all)
    }

    /// Reads whether levels are changes over time.
    fn read_directions(&self, bits: &mut Bits) -> ([bool; ENVELOPES], [bool; 2]) {
        let mut directions = ([false; ENVELOPES], [false; 2]);
        for direction in &mut directions.0[..self.grid.count()] {
            *direction = bits.flag();
        }
        for direction in &mut directions.1[..self.grid.noise.len() - 1] {
            *direction = bits.flag();
        }
        directions
    }

    /// Reads how tonal the bands of noise are made.
    fn read_tones(&mut self, bits: &mut Bits, layout: &Layout) {
        for tone in &mut self.tones[..layout.noise.len() - 1] {
            *tone = bits.take(2) as u8;
        }
    }

    /// Reads which bands have a sine.
    fn read_sines(&mut self, bits: &mut Bits, layout: &Layout) {
        self.sines = 0;
        if bits.flag() {
            for band in 0..layout.fine.len() - 1 {
                self.sines |= u64::from(bits.flag()) << band;
            }
        }
    }

    /// Turns levels into energies.
    fn scale(&mut self, levels: &[[i16; BANDS]; ENVELOPES], noise: &[[i16; 5]; 2]) {
        let steps = if self.grid.coarse { 1.0 } else { 0.5 };
        for (to, &level) in self
            .energies
            .as_flattened_mut()
            .iter_mut()
            .zip(levels.as_flattened())
        {
            *to = (6.0 + steps * f32::from(level)).min(LOUDEST).exp2();
        }
        for (to, &level) in self
            .shares
            .as_flattened_mut()
            .iter_mut()
            .zip(noise.as_flattened())
        {
            *to = (6.0 - f32::from(level)).exp2();
        }
    }
}

/// The most energy an envelope may have, as a power of two.
const LOUDEST: f32 = 64.0;

/// Turns the levels of a pair, which are the sum and the balance, into energies
/// of both channels.
fn scale_pair(
    pair: &mut [Detail; 2],
    levels: &[[[i16; BANDS]; ENVELOPES]; 2],
    noise: &[[[i16; 5]; 2]; 2],
) {
    let (steps, middle) = if pair[0].grid.coarse {
        (1.0, 12.0)
    } else {
        (0.5, 24.0)
    };
    let split =
        |sum: f32, balance: f32| [balance, -balance].map(|balance| sum / (1.0 + balance.exp2()));
    let [left, right] = pair;
    let places = left.energies.as_flattened_mut().iter_mut();
    let places = places.zip(right.energies.as_flattened_mut());
    let sent = levels[0]
        .as_flattened()
        .iter()
        .zip(levels[1].as_flattened());
    for ((left, right), (&sum, &balance)) in places.zip(sent) {
        let sum = (7.0 + steps * f32::from(sum)).min(LOUDEST).exp2();
        [*left, *right] = split(sum, steps * (middle - f32::from(balance)));
    }
    let places = left.shares.as_flattened_mut().iter_mut();
    let places = places.zip(right.shares.as_flattened_mut());
    let sent = noise[0].as_flattened().iter().zip(noise[1].as_flattened());
    for ((left, right), (&sum, &balance)) in places.zip(sent) {
        let sum = (7.0 - f32::from(sum)).exp2();
        [*left, *right] = split(sum, 12.0 - f32::from(balance));
    }
}

/// What a stream says about the high subbands of an element.
pub(crate) struct Replica {
    /// The rate of the output, before it is halved.
    rate: u32,
    /// How many slots a frame has.
    slots: usize,
    /// What rarely changes.
    header: Option<Header>,
    /// Which subbands belong together.
    layout: Layout,
    /// What the frame says about each channel.
    details: [Detail; 2],
    /// Whether bands changed with this frame.
    fresh: bool,
    /// Whether the frame has anything to say.
    pub active: bool,
}

impl Replica {
    /// Starts without knowing anything.
    pub fn new(rate: u32, slots: usize) -> Self {
        Self {
            rate,
            slots,
            header: None,
            layout: Layout::default(),
            details: [(); 2].map(|()| Detail::new()),
            fresh: false,
            active: false,
        }
    }

    /// Reads what a frame says about one channel or a pair, after a checksum if
    /// `checked`. Returns whether what widens one channel to two follows.
    ///
    /// When it is broken, all is forgotten until the next header.
    pub fn read(&mut self, bits: &mut Bits, pair: bool, checked: bool) -> Result<bool, Broken> {
        self.active = false;
        if checked {
            bits.skip(10);
        }
        let result = self.read_all(bits, pair);
        if result.is_err() || bits.over() {
            self.header = None;
            self.active = false;
        }
        result
    }

    /// Forgets all until the next header, after something broken.
    pub fn forget(&mut self) {
        self.header = None;
        self.active = false;
    }

    /// Returns what the frame says about a channel, the bands, what rarely
    /// changes, and whether the bands are new; or nothing if it says nothing.
    pub fn detail(&self, channel: usize) -> Option<(&Detail, &Layout, &Header, bool)> {
        let header = self.header.as_ref().filter(|_| self.active)?;
        Some((&self.details[channel], &self.layout, header, self.fresh))
    }

    /// Reads what follows the checksum.
    fn read_all(&mut self, bits: &mut Bits, pair: bool) -> Result<bool, Broken> {
        self.fresh = false;
        if bits.flag() {
            let header = Header::read(bits);
            let old = self.header.replace(header);
            if old.is_none_or(|old| old.layout != header.layout) {
                self.layout = Layout::new(&header, self.rate)?;
                self.fresh = true;
            } else {
                self.layout.limit(header.limits);
            }
        }
        let Some(header) = self.header else {
            return Ok(false);
        };
        let layout = &self.layout;
        if bits.flag() {
            bits.skip(if pair { 8 } else { 4 });
        }
        let coupled = pair && bits.flag();
        let [left, right] = &mut self.details;
        left.grid = Grid::read(bits, self.slots, header.coarse)?;
        if coupled {
            right.grid = left.grid.clone();
        } else if pair {
            right.grid = Grid::read(bits, self.slots, header.coarse)?;
        }
        let first = left.read_directions(bits);
        let second = match pair {
            true => right.read_directions(bits),
            false => Default::default(),
        };
        left.read_tones(bits, layout);
        if coupled {
            right.tones = left.tones;
            let level = left.read_levels(bits, layout, first.0, false)?;
            let noise = left.read_noise(bits, layout, first.1, false)?;
            let level = [level, right.read_levels(bits, layout, second.0, true)?];
            let noise = [noise, right.read_noise(bits, layout, second.1, true)?];
            scale_pair(&mut self.details, &level, &noise);
        } else {
            if pair {
                right.read_tones(bits, layout);
            }
            let level = left.read_levels(bits, layout, first.0, false)?;
            if pair {
                let other = right.read_levels(bits, layout, second.0, false)?;
                let noise = left.read_noise(bits, layout, first.1, false)?;
                left.scale(&level, &noise);
                let noise = right.read_noise(bits, layout, second.1, false)?;
                right.scale(&other, &noise);
            } else {
                let noise = left.read_noise(bits, layout, first.1, false)?;
                left.scale(&level, &noise);
            }
        }
        for detail in &mut self.details[..1 + usize::from(pair)] {
            detail.read_sines(bits, layout);
        }
        self.active = true;
        let mut widened = false;
        if bits.flag() {
            let mut count = bits.take(4);
            if count == 15 {
                count += bits.take(8);
            }
            widened = !pair && count > 0 && bits.take(2) == 2;
        }
        Ok(widened)
    }
}
