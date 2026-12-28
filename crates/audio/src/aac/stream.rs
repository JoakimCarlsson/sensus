//! Reads what one channel of an AAC frame holds.

use super::bits::{Bits, Codes, powers, quarter};
use super::tables;
use crate::Broken;
use std::sync::LazyLock;

/// The most scale factor bands of a frame, over all groups of windows.
pub(crate) const BANDS: usize = 8 * 15;

/// The codebook of bands without lines.
pub(crate) const ZERO: u8 = 0;
/// The codebook with escapes for large values.
const ESCAPE: u8 = 11;
/// The codebook of bands filled with noise.
pub(crate) const NOISE: u8 = 13;
/// The codebook of bands taken from the left channel with the sign changed.
pub(crate) const INTENSITY_AWAY: u8 = 14;
/// The codebook of bands taken from the left channel.
pub(crate) const INTENSITY: u8 = 15;

/// The code of scale factors.
pub(crate) static SCALES: LazyLock<Codes> = LazyLock::new(|| Codes::new(&tables::SCALES));

/// The codebooks of spectral lines, from the first on.
static BOOKS: LazyLock<Vec<Book>> = LazyLock::new(|| {
    let lists: [&'static [u16]; 11] = [
        &tables::SPECTRUM1,
        &tables::SPECTRUM2,
        &tables::SPECTRUM3,
        &tables::SPECTRUM4,
        &tables::SPECTRUM5,
        &tables::SPECTRUM6,
        &tables::SPECTRUM7,
        &tables::SPECTRUM8,
        &tables::SPECTRUM9,
        &tables::SPECTRUM10,
        &tables::SPECTRUM11,
    ];
    let kinds = [
        (3, true),
        (3, true),
        (3, false),
        (3, false),
        (9, true),
        (9, true),
        (8, false),
        (8, false),
        (13, false),
        (13, false),
        (17, false),
    ];
    let books = lists.into_iter().zip(kinds);
    books
        .map(|(list, (base, signed))| Book::new(list, base, signed))
        .collect()
});

/// A codebook of spectral lines, of which each word stands for two or four.
struct Book {
    /// The code.
    codes: Codes,
    /// The lines of each symbol, raised to 4/3.
    lines: Vec<[f32; 4]>,
    /// Whether signs are part of the symbols instead of following them.
    signed: bool,
}

impl Book {
    /// Prepares a codebook whose lines have `base` different values.
    fn new(list: &'static [u16], base: usize, signed: bool) -> Self {
        let line = |place: usize| {
            let value = place % base;
            let middle = if signed { base / 2 } else { 0 };
            let power = powers()[value.abs_diff(middle)];
            if value < middle { -power } else { power }
        };
        let lines = (0..list.len()).map(|symbol| match base {
            3 => [27, 9, 3, 1].map(|weight| line(symbol / weight)),
            _ => [line(symbol / base), line(symbol), 0.0, 0.0],
        });
        Self {
            codes: Codes::new(list),
            lines: lines.collect(),
            signed,
        }
    }

    /// Reads `lines`, which are a multiple of `N`, and multiplies them.
    #[inline(always)]
    fn read<const N: usize>(&self, bits: &mut Bits, lines: &mut [f32], gain: f32) {
        for lines in lines.as_chunks_mut::<N>().0 {
            let word = bits.peek();
            let (symbol, mut length) = self.codes.find(word);
            let values = &self.lines[symbol];
            if self.signed {
                *lines = std::array::from_fn(|at| values[at] * gain);
            } else {
                let mut signs = word << length;
                for (line, &value) in lines.iter_mut().zip(values) {
                    *line = f32::from_bits((value * gain).to_bits() ^ (signs & 1 << 31));
                    let filled = usize::from(value != 0.0);
                    signs <<= filled;
                    length += filled;
                }
            }
            bits.skip(length);
        }
    }

    /// Reads pairs of lines of which each may be followed by an escape.
    fn read_escapes(&self, bits: &mut Bits, lines: &mut [f32], gain: f32) -> Result<(), Broken> {
        for pair in lines.as_chunks_mut::<2>().0 {
            let symbol = self.codes.read(bits);
            let values = [symbol / 17, symbol % 17];
            let negative = values.map(|value| value != 0 && bits.flag());
            for ((line, value), negative) in pair.iter_mut().zip(values).zip(negative) {
                let power = match value {
                    16 => {
                        let more = bits.peek().leading_ones();
                        if more > 8 {
                            return Err(Broken("escape too long"));
                        }
                        bits.skip(more as usize + 1);
                        powers()[(1 << (more + 4)) + bits.take(more + 4) as usize]
                    }
                    _ => powers()[value],
                };
                *line = if negative {
                    -power * gain
                } else {
                    power * gain
                };
            }
        }
        Ok(())
    }
}

/// What decides how lines are grouped, for one rate and frame length.
pub(crate) struct Bands {
    /// How many lines a frame has: 1024 or 960.
    pub lines: usize,
    /// Where the bands of long windows start, and the last ends.
    pub long: Vec<u16>,
    /// Where the bands of short windows start, and the last ends.
    pub short: Vec<u16>,
    /// How many bands temporal noise shaping reaches, for long and short
    /// windows.
    pub shaped: (usize, usize),
    /// How many bands prediction reaches.
    pub predicted: usize,
}

impl Bands {
    /// Returns what applies to a rate and a number of lines.
    pub fn new(rate: u32, lines: usize) -> Self {
        let (long, short, shaped, predicted): (&[u16], &[u16], _, _) = match rate {
            75132.. => (&tables::LONG_96, &tables::SHORT_96, (31, 9), 33),
            55426.. => (&tables::LONG_64, &tables::SHORT_96, (34, 10), 38),
            46009.. => (&tables::LONG_48, &tables::SHORT_48, (40, 14), 40),
            37566.. => (&tables::LONG_48, &tables::SHORT_48, (42, 14), 40),
            27713.. => (&tables::LONG_32, &tables::SHORT_48, (51, 14), 40),
            18783.. => (&tables::LONG_24, &tables::SHORT_24, (46, 14), 41),
            9391.. => (&tables::LONG_16, &tables::SHORT_16, (42, 14), 37),
            _ => (&tables::LONG_8, &tables::SHORT_8, (39, 14), 34),
        };
        let cut = |list: &[u16], end: usize| {
            let starts = list.iter().copied();
            let starts = starts.take_while(|&start| usize::from(start) < end);
            starts.chain([end as u16]).collect()
        };
        Self {
            lines,
            long: cut(long, lines),
            short: cut(short, lines / 8),
            shaped,
            predicted,
        }
    }
}

/// How the windows of a frame follow each other.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Sequence {
    /// One long window.
    #[default]
    Long,
    /// One long window that ends like a short one.
    Start,
    /// Eight short windows.
    Short,
    /// One long window that starts like a short one.
    Stop,
}

/// Prediction from what was heard some time ago.
#[derive(Clone, Default)]
pub(crate) struct Echo {
    /// How many samples ago.
    pub lag: usize,
    /// How much of it.
    pub gain: f32,
    /// The bands that use it, a bit for each.
    pub used: u64,
}

/// How the lines of a frame are arranged.
#[derive(Clone, Default)]
pub(crate) struct Info {
    /// The windows.
    pub sequence: Sequence,
    /// Whether windows are of the Kaiser-Bessel kind instead of sines.
    pub kaiser: bool,
    /// How many bands are sent.
    pub bands: usize,
    /// How many windows each group has; the rest are zero.
    pub groups: [usize; 8],
    /// The group of predictors to start anew, from 1, or 0 for none.
    pub fresh: usize,
    /// The bands that use prediction from the frames before, a bit for each.
    pub predicted: u64,
    /// The prediction from the past for this channel and, in pairs that share
    /// this, for the second one.
    pub echoes: [Option<Echo>; 2],
}

impl Info {
    /// Reads it. `main` tells that prediction is that of the main profile, and
    /// `shared` that it is for two channels.
    pub fn read(bits: &mut Bits, bands: &Bands, main: bool, shared: bool) -> Result<Self, Broken> {
        bits.skip(1);
        let mut info = Self {
            sequence: match bits.take(2) {
                0 => Sequence::Long,
                1 => Sequence::Start,
                2 => Sequence::Short,
                _ => Sequence::Stop,
            },
            kaiser: bits.flag(),
            ..Self::default()
        };
        if info.sequence == Sequence::Short {
            info.bands = bits.take(4) as usize;
            let mut group = 0;
            info.groups[0] = 1;
            for _ in 1..8 {
                group += usize::from(!bits.flag());
                info.groups[group] += 1;
            }
        } else {
            info.bands = bits.take(6) as usize;
            info.groups[0] = 1;
            if bits.flag() {
                if main {
                    info.read_prediction(bits, bands)?;
                } else {
                    for echo in &mut info.echoes[..1 + usize::from(shared)] {
                        *echo = bits.flag().then(|| Echo::read(bits, info.bands));
                    }
                }
            }
        }
        if info.bands >= info.starts(bands).len() {
            return Err(Broken("too many bands"));
        }
        Ok(info)
    }

    /// Reads which predictors to use.
    fn read_prediction(&mut self, bits: &mut Bits, bands: &Bands) -> Result<(), Broken> {
        if bits.flag() {
            self.fresh = bits.take(5) as usize;
            if self.fresh == 0 || self.fresh > 30 {
                return Err(Broken("no such group of predictors"));
            }
        }
        for band in 0..self.bands.min(bands.predicted) {
            self.predicted |= u64::from(bits.flag()) << band;
        }
        Ok(())
    }

    /// Returns where the bands start.
    pub fn starts<'a>(&self, bands: &'a Bands) -> &'a [u16] {
        match self.sequence {
            Sequence::Short => &bands.short,
            _ => &bands.long,
        }
    }

    /// Calls a function with the place in lists of bands, the group, and the
    /// lines of each band in each window that is sent.
    pub fn each(&self, bands: &Bands, mut call: impl FnMut(usize, std::ops::Range<usize>)) {
        let starts = self.starts(bands);
        let mut window = 0;
        for (group, &count) in self.groups.iter().enumerate() {
            for _ in 0..count {
                let first = window * bands.lines / 8;
                for band in 0..self.bands {
                    let lines = usize::from(starts[band])..usize::from(starts[band + 1]);
                    call(
                        group * self.bands + band,
                        first + lines.start..first + lines.end,
                    );
                }
                window += 1;
            }
        }
    }
}

impl Echo {
    /// Reads it for a long window with a number of bands.
    fn read(bits: &mut Bits, bands: usize) -> Self {
        let lag = bits.take(11) as usize;
        let gain = [
            0.570829, 0.696616, 0.813004, 0.911304, 0.984900, 1.067894, 1.194601, 1.369533,
        ][bits.take(3) as usize];
        let mut used = 0;
        for band in 0..bands.min(40) {
            used |= u64::from(bits.flag()) << band;
        }
        Self { lag, gain, used }
    }
}

/// A filter that shapes noise over time.
#[derive(Clone, Copy)]
pub(crate) struct Filter {
    /// The window it is for.
    pub window: usize,
    /// The bands it is for.
    pub bands: (usize, usize),
    /// Whether it runs from high lines to low ones.
    pub down: bool,
    /// How many factors it has.
    pub order: usize,
    /// The factors, of which the one for the line itself is left out.
    pub factors: [f32; 20],
}

/// Single lines that are added to others.
#[derive(Default)]
struct Pulses {
    /// The band that the first is counted from, or nothing.
    start: Option<usize>,
    /// How far each is from the one before.
    gaps: Vec<(usize, usize)>,
}

/// What a frame holds for one channel.
pub(crate) struct Stream {
    /// How the lines are arranged.
    pub info: Info,
    /// The codebook of each band of each group.
    pub books: [u8; BANDS],
    /// The scale factor of each band of each group, or the position or the
    /// level of noise.
    pub scales: [i16; BANDS],
    /// The filters.
    pub filters: Vec<Filter>,
    /// The lines, for short windows one window after the other.
    pub lines: Vec<f32>,
    /// Single lines.
    pulses: Pulses,
}

impl Stream {
    /// Makes room for a channel.
    pub fn new(lines: usize) -> Self {
        Self {
            info: Info::default(),
            books: [ZERO; BANDS],
            scales: [0; BANDS],
            filters: Vec::new(),
            lines: vec![0.0; lines],
            pulses: Pulses::default(),
        }
    }

    /// Reads a channel. `shared` is how the lines are arranged if that was
    /// read before for both channels of a pair. `level` is the size of a line
    /// of one with a scale factor of 100 in long windows, and `noise` the state
    /// of the noise.
    pub fn read(
        &mut self,
        bits: &mut Bits,
        bands: &Bands,
        main: bool,
        shared: Option<&Info>,
        noise: &mut u32,
    ) -> Result<(), Broken> {
        let first = bits.take(8);
        self.info = match shared {
            Some(info) => info.clone(),
            None => Info::read(bits, bands, main, false)?,
        };
        self.read_books(bits)?;
        self.read_scales(bits, first as i32)?;
        self.pulses.start = None;
        if bits.flag() {
            self.read_pulses(bits, bands)?;
        }
        self.filters.clear();
        if bits.flag() {
            self.read_filters(bits, bands, main);
        }
        if bits.flag() {
            return Err(Broken("gain control"));
        }
        self.read_lines(bits, bands, noise)?;
        if self.pulses.start.is_some() {
            self.add_pulses(bands);
        }
        Ok(())
    }

    /// Reads the codebooks.
    fn read_books(&mut self, bits: &mut Bits) -> Result<(), Broken> {
        let size = match self.info.sequence {
            Sequence::Short => 3,
            _ => 5,
        };
        for group in 0..self.info.groups.iter().filter(|&&count| count > 0).count() {
            let books = &mut self.books[group * self.info.bands..][..self.info.bands];
            let mut band = 0;
            while band < books.len() {
                let book = bits.take(4) as u8;
                if book == 12 {
                    return Err(Broken("no such codebook"));
                }
                let start = band;
                loop {
                    let more = bits.take(size);
                    band += more as usize;
                    if more != (1 << size) - 1 {
                        break;
                    }
                }
                if bits.over() || band > books.len() {
                    return Err(Broken("section too long"));
                }
                books[start..band].fill(book);
            }
        }
        Ok(())
    }

    /// Reads the scale factors, which start at `first`.
    fn read_scales(&mut self, bits: &mut Bits, first: i32) -> Result<(), Broken> {
        let mut scale = first;
        let mut position = 0;
        let mut level = first - 90;
        let mut noisy = false;
        let groups = self.info.groups.iter().filter(|&&count| count > 0).count();
        let count = groups * self.info.bands;
        for (&book, place) in self.books[..count].iter().zip(&mut self.scales) {
            let mut change = || SCALES.read(bits) as i32 - 60;
            *place = match book {
                ZERO => 0,
                INTENSITY | INTENSITY_AWAY => {
                    position += change();
                    position.clamp(-155, 100) as i16
                }
                NOISE => {
                    level += if noisy {
                        change()
                    } else {
                        bits.take(9) as i32 - 256
                    };
                    noisy = true;
                    level.clamp(-100, 155) as i16
                }
                _ => {
                    scale += change();
                    if !(0..256).contains(&scale) {
                        return Err(Broken("scale factor out of range"));
                    }
                    scale as i16
                }
            };
        }
        Ok(())
    }

    /// Reads single lines.
    fn read_pulses(&mut self, bits: &mut Bits, bands: &Bands) -> Result<(), Broken> {
        let count = bits.take(2) + 1;
        let start = bits.take(6) as usize;
        if self.info.sequence == Sequence::Short || start + 1 >= bands.long.len() {
            return Err(Broken("pulses out of place"));
        }
        self.pulses.start = Some(start);
        self.pulses.gaps.clear();
        for _ in 0..count {
            let gap = bits.take(5) as usize;
            self.pulses.gaps.push((gap, bits.take(4) as usize));
        }
        Ok(())
    }

    /// Adds the single lines to the values the others were made of.
    fn add_pulses(&mut self, bands: &Bands) {
        let mut at = usize::from(bands.long[self.pulses.start.unwrap_or_default()]);
        for &(gap, size) in &self.pulses.gaps {
            at += gap;
            let band = bands
                .long
                .partition_point(|&start| usize::from(start) <= at);
            if band > self.info.bands || matches!(self.books[band - 1], ZERO | NOISE..) {
                continue;
            }
            let gain = quarter(i32::from(self.scales[band - 1]) - 100) * self.level(bands);
            let line = &mut self.lines[at];
            let value = f64::from(line.abs() / gain).powf(0.75).round() as usize + size;
            let power = powers()[value.min(powers().len() - 1)] * gain;
            *line = if *line > 0.0 { power } else { -power };
        }
    }

    /// Reads the filters.
    fn read_filters(&mut self, bits: &mut Bits, bands: &Bands, main: bool) {
        let short = self.info.sequence == Sequence::Short;
        let (windows, sizes, most) = match (short, main) {
            (true, _) => (8, (1, 4, 3), 7),
            (false, true) => (1, (2, 6, 5), 20),
            (false, false) => (1, (2, 6, 5), 12),
        };
        for window in 0..windows {
            let count = bits.take(sizes.0);
            if count == 0 {
                continue;
            }
            let size = 3 + bits.take(1);
            let mut top = self.info.starts(bands).len() - 1;
            for _ in 0..count {
                let end = top;
                top = top.saturating_sub(bits.take(sizes.1) as usize);
                let order = bits.take(sizes.2) as usize;
                if order == 0 {
                    continue;
                }
                let down = bits.flag();
                let width = size - bits.take(1);
                let mut factors = [0.0; 20];
                for m in 0..order {
                    let value = (bits.take(width) << (32 - width)) as i32 >> (32 - width);
                    if m >= most {
                        continue;
                    }
                    let half = f64::from(1 << (size - 1));
                    let steps = if value < 0 { half + 0.5 } else { half - 0.5 };
                    let angle = f64::from(value) * std::f64::consts::FRAC_PI_2 / steps;
                    let factor = angle.sin() as f32;
                    let before = factors;
                    for i in 0..m {
                        factors[i] += factor * before[m - 1 - i];
                    }
                    factors[m] = factor;
                }
                self.filters.push(Filter {
                    window,
                    bands: (top, end),
                    down,
                    order: order.min(most),
                    factors,
                });
            }
        }
    }

    /// Returns the size of a line of one with a scale factor of 100, such that
    /// the filter bank need not scale and full scale is one.
    pub fn level(&self, bands: &Bands) -> f32 {
        let lines = match self.info.sequence {
            Sequence::Short => bands.lines / 8,
            _ => bands.lines,
        };
        1.0 / (lines as f32 * 32768.0)
    }

    /// Reads the spectral lines and makes up those that are noise.
    fn read_lines(
        &mut self,
        bits: &mut Bits,
        bands: &Bands,
        noise: &mut u32,
    ) -> Result<(), Broken> {
        self.lines.fill(0.0);
        let level = self.level(bands);
        let starts = self.info.starts(bands);
        let mut first = 0;
        for (group, &count) in self.info.groups.iter().enumerate() {
            if count == 0 {
                break;
            }
            for band in 0..self.info.bands {
                let place = group * self.info.bands + band;
                let book = self.books[place];
                if matches!(book, ZERO | INTENSITY | INTENSITY_AWAY) {
                    continue;
                }
                let scale = i32::from(self.scales[place]);
                for window in first..first + count {
                    let from = window * bands.lines / 8;
                    let lines =
                        from + usize::from(starts[band])..from + usize::from(starts[band + 1]);
                    let lines = &mut self.lines[lines];
                    match book {
                        NOISE => make_noise(lines, quarter(scale) * level, noise),
                        1..=4 => {
                            let gain = quarter(scale - 100) * level;
                            BOOKS[usize::from(book) - 1].read::<4>(bits, lines, gain);
                        }
                        5..ESCAPE => {
                            let gain = quarter(scale - 100) * level;
                            BOOKS[usize::from(book) - 1].read::<2>(bits, lines, gain);
                        }
                        _ => {
                            let gain = quarter(scale - 100) * level;
                            BOOKS[10].read_escapes(bits, lines, gain)?;
                        }
                    }
                }
                if bits.over() {
                    return Err(Broken("lines cut off"));
                }
            }
            first += count;
        }
        Ok(())
    }
}

/// Fills lines with noise of a level.
fn make_noise(lines: &mut [f32], level: f32, state: &mut u32) {
    let mut energy = 0.0;
    for line in lines.iter_mut() {
        *state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        *line = *state as i32 as f32;
        energy += *line * *line;
    }
    let gain = level / energy.max(1.0).sqrt();
    lines.iter_mut().for_each(|line| *line *= gain);
}
