//! JPEG, in one pass and in several.

use crate::waves::transform_small;
use crate::{Bitmap, Broken, Picture, Pixel, wide};

/// Where the coefficients of a block go, in the order they are written.
pub(crate) const ORDER: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];
/// How many bits the quick table looks at.
const QUICK: u32 = 9;

/// How many coefficients of a block are guessed from those around it, with the
/// first one.
const GUESSED: usize = 10;
/// How much the first coefficients of the 25 blocks around count for each that is
/// guessed, while nothing but first ones is known. All are in 256ths.
const ROUGH: [[i64; 25]; GUESSED] = [
    [
        -2, -6, -8, -6, -2, -6, 6, 42, 6, -6, -8, 42, 152, 42, -8, -6, 6, 42, 6, -6, -2, -6, -8,
        -6, -2,
    ],
    [
        -1, -1, 0, 1, 1, -3, 13, 0, -13, 3, -3, 38, 0, -38, 3, -3, 13, 0, -13, 3, -1, -1, 0, 1, 1,
    ],
    [
        -1, -3, -3, -3, -1, -1, 13, 38, 13, -1, 0, 0, 0, 0, 0, 1, -13, -38, -13, 1, 1, 3, 3, 3, 1,
    ],
    [
        0, 0, 1, 0, 0, 0, 2, 7, 2, 0, 0, -5, -14, -5, 0, 0, 2, 7, 2, 0, 0, 0, 1, 0, 0,
    ],
    [
        -1, 0, 0, 0, 1, 0, 9, 0, -9, 0, 0, 0, 0, 0, 0, 0, -9, 0, 9, 0, 1, 0, 0, 0, -1,
    ],
    [
        0, 0, 0, 0, 0, 0, 2, -5, 2, 0, 1, 7, -14, 7, 1, 0, 2, -5, 2, 0, 0, 0, 0, 0, 0,
    ],
    [
        0, 0, 0, 0, 0, 0, 1, 0, -1, 0, 0, 2, 0, -2, 0, 0, 1, 0, -1, 0, 0, 0, 0, 0, 0,
    ],
    [
        0, 0, 0, 0, 0, 0, 1, -3, 1, 0, 0, 0, 0, 0, 0, 0, -1, 3, -1, 0, 0, 0, 0, 0, 0,
    ],
    [
        0, 0, 0, 0, 0, 0, 1, 0, -1, 0, 0, -3, 0, 3, 0, 0, 1, 0, -1, 0, 0, 0, 0, 0, 0,
    ],
    [
        0, 0, 0, 0, 0, 0, 1, 2, 1, 0, 0, 0, 0, 0, 0, 0, -1, -2, -1, 0, 0, 0, 0, 0, 0,
    ],
];
/// The same for the second to sixth coefficient, once some others are known.
const FINE: [[i64; 25]; 5] = [
    [
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, -7, 50, 0, -50, 7, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ],
    [
        0, 0, -7, 0, 0, 0, 0, 50, 0, 0, 0, 0, 0, 0, 0, 0, 0, -50, 0, 0, 0, 0, 7, 0, 0,
    ],
    [
        0, 0, -1, 0, 0, 0, 0, 13, 0, 0, 0, 0, -24, 0, 0, 0, 0, 13, 0, 0, 0, 0, -1, 0, 0,
    ],
    [
        0, -1, 0, 1, 0, -1, 10, 0, -10, 1, 0, 0, 0, 0, 0, 1, -10, 0, 10, -1, 0, 1, 0, -1, 0,
    ],
    [
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, -1, 13, -24, 13, -1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ],
];
/// How many low bits of the first coefficients of blocks are not known yet, or
/// nothing where no pass had them.
type Unknown = [Option<u32>; GUESSED];

/// A code of symbols.
#[derive(Clone)]
struct Codes {
    /// The length and symbol of codes by their first bits.
    quick: Vec<(u8, u8)>,
    /// The largest code of each length, shifted to 16 bits, and one more.
    most: [u32; 18],
    /// What to add to a code of each length to find its symbol.
    offset: [i32; 17],
    /// The symbols.
    symbols: Vec<u8>,
}

impl Codes {
    /// Makes the code from how many symbols each length has.
    fn new(counts: &[u8], symbols: &[u8]) -> Codes {
        let mut codes = Codes {
            quick: vec![(0, 0); 1 << QUICK],
            most: [0; 18],
            offset: [0; 17],
            symbols: symbols.to_vec(),
        };
        let (mut code, mut at) = (0u32, 0usize);
        for length in 1..=16u32 {
            let count = usize::from(counts[length as usize - 1]);
            codes.offset[length as usize] = at as i32 - code as i32;
            for _ in 0..count {
                if length <= QUICK
                    && let Some(symbol) = symbols.get(at)
                {
                    let from = (code << (QUICK - length)) as usize;
                    let places = codes.quick.iter_mut().skip(from);
                    let entry = (length as u8, *symbol);
                    let same = places.take(1 << (QUICK - length));
                    same.for_each(|place| *place = entry);
                }
                code += 1;
                at += 1;
            }
            codes.most[length as usize] = code << (16 - length);
            code <<= 1;
        }
        codes.most[17] = u32::MAX;
        codes
    }
}

/// Reads bits.
struct Bits<'d> {
    /// The bytes.
    data: &'d [u8],
    /// Where to go on.
    at: usize,
    /// Bits that were read ahead, the next one highest.
    held: u64,
    /// How many there are.
    count: u32,
    /// How many of them were made up after the end.
    missing: u32,
    /// Whether the file ended where more bits were to come.
    is_cut: bool,
    /// Whether some were asked for that it does not have.
    is_short: bool,
    /// Whether the file has no end, so that this matters.
    is_open: bool,
    /// How many bits libjpeg would hold.
    ahead: u32,
    /// Where it would go on.
    ahead_at: usize,
}

impl Bits<'_> {
    /// Reads ahead until there are enough bits. Behind a mark there are zeros.
    #[inline]
    fn fill(&mut self) {
        if let Some(ahead) = self.data.get(self.at..self.at + 8) {
            let word = u64::from_be_bytes(ahead.try_into().unwrap_or_default());
            let is_full =
                (!word).wrapping_sub(0x0101_0101_0101_0101) & word & 0x8080_8080_8080_8080;
            if is_full == 0 {
                let bytes = (64 - self.count) / 8;
                let kept = !0u64 << (64 - bytes * 8);
                self.held |= (word & kept) >> self.count;
                self.at += bytes as usize;
                self.count += bytes * 8;
                return;
            }
        }
        while self.count <= 56 {
            let byte = match self.data.get(self.at) {
                Some(0xff) => match self.data.get(self.at + 1) {
                    Some(0) => {
                        self.at += 2;
                        0xff
                    }
                    next => {
                        self.is_cut |= next.is_none();
                        self.missing += 8;
                        0
                    }
                },
                Some(byte) => {
                    self.at += 1;
                    *byte
                }
                None => {
                    self.is_cut = true;
                    self.missing += 8;
                    0
                }
            };
            self.held |= u64::from(byte) << (56 - self.count);
            self.count += 8;
        }
    }

    /// Reports whether bits were used that do not exist.
    fn is_over(&self) -> bool {
        self.missing > self.count + 64
    }

    /// Follows how far libjpeg reads ahead in a file without an end: it gives up
    /// where it would read more than there is, though it has all it needs. It
    /// wants some bits at once and uses some.
    fn follow(&mut self, wanted: u32, used: u32) {
        while self.ahead < wanted {
            let mut at = self.ahead_at;
            while self.ahead < 57 {
                let step = match self.data.get(at..at + 2) {
                    Some([0xff, 0]) => 2,
                    Some([0xff, _]) => {
                        self.ahead = u32::MAX;
                        break;
                    }
                    _ if self.data.get(at).is_none_or(|byte| *byte == 0xff) => {
                        self.is_short = true;
                        return;
                    }
                    _ => 1,
                };
                at += step;
                self.ahead += 8;
            }
            self.ahead_at = at;
        }
        self.ahead -= used;
    }

    /// Takes bits.
    #[inline]
    fn take(&mut self, count: u32) -> u32 {
        if count == 0 {
            return 0;
        }
        if self.count < count {
            self.fill();
        }
        let bits = (self.held >> (64 - count)) as u32;
        self.held <<= count;
        self.count -= count;
        if self.is_open {
            self.follow(count, count);
        }
        bits
    }

    /// Takes a number whose first bit says whether it is negative.
    #[inline]
    fn signed(&mut self, count: u32) -> i32 {
        if count == 0 {
            return 0;
        }
        let bits = self.take(count) as i32;
        if bits < 1 << (count - 1) {
            bits - (1 << count) + 1
        } else {
            bits
        }
    }

    /// Takes a symbol.
    #[inline]
    fn symbol(&mut self, codes: &Codes) -> u8 {
        if self.count < 16 {
            self.fill();
        }
        let (length, symbol) = codes.quick[(self.held >> (64 - QUICK)) as usize];
        if length > 0 {
            self.held <<= length;
            self.count -= u32::from(length);
            if self.is_open {
                self.follow(8.max(length.into()), length.into());
            }
            return symbol;
        }
        let next = (self.held >> 48) as u32;
        let longer = (QUICK as usize + 1..17).find(|length| next < codes.most[*length]);
        let length = longer.unwrap_or(16);
        self.held <<= length;
        self.count -= length as u32;
        if self.is_open {
            self.follow(length as u32, length as u32);
        }
        let at = (next >> (16 - length)) as i32 + codes.offset[length];
        codes.symbols.get(at as usize).copied().unwrap_or(0)
    }

    /// Goes behind the next mark that starts the count anew, if there is one.
    fn restart(&mut self) {
        (self.held, self.count, self.missing) = (0, 0, 0);
        (self.ahead, self.ahead_at) = (0, self.at);
        let mut at = self.at;
        while let Some(&[first, second]) = self.data.get(at..at + 2) {
            if first == 0xff && (0xd0..=0xd7).contains(&second) {
                self.at = at + 2;
                return;
            }
            if first == 0xff && second != 0 && second != 0xff {
                return;
            }
            at += 1;
        }
    }
}

/// One of the colors a picture is made of.
struct Part {
    /// Its number.
    id: u8,
    /// How many blocks it has across in a unit.
    across: usize,
    /// How many it has down.
    down: usize,
    /// Which table its coefficients are multiplied with.
    table: usize,
    /// Blocks in a row, with those that fill up the last unit.
    stride: usize,
    /// Rows of blocks, with those that fill up.
    rows: usize,
    /// Blocks in a row that show something.
    width: usize,
    /// Rows of blocks that show something.
    height: usize,
    /// For how many samples across and down one stands, as a power of two.
    shift: u32,
    /// The coefficients of all blocks, or of those in a row of units if there is
    /// one pass only.
    blocks: Vec<[i16; 64]>,
    /// The samples, as far as the only pass came.
    samples: Vec<u8>,
    /// The first coefficient of the block before.
    before: i32,
    /// The code of the first coefficients in this pass.
    first: usize,
    /// The code of the others.
    rest: usize,
    /// What is unknown of its coefficients with the pass that is read.
    unknown: Unknown,
    /// What was unknown before that pass.
    unknown_before: Unknown,
}

impl Part {
    /// Turns the coefficients of rows of blocks into samples and forgets them.
    fn flush(&mut self, row: usize, table: &[u16; 64]) {
        let side = 8 >> self.shift;
        let stride = self.stride * side;
        let Some(out) = self.samples.get_mut(row * side * stride..) else {
            return;
        };
        let count = self.blocks.len().min(out.len() / (side * side));
        transform_small(&self.blocks[..count], table, out, stride, self.shift);
        self.blocks.fill([0; 64]);
    }

    /// Guesses coefficients that no pass had so far from the blocks around, as
    /// libjpeg-turbo does. The last pass came to some row of units.
    fn smooth(&mut self, table: &[u16; 64], reached: usize) {
        let firsts: Vec<i64> = self.blocks.iter().map(|own| own[0].into()).collect();
        let last_unit = self.rows / self.down - 1;
        for row in 0..self.height {
            let unit = row / self.down;
            let unknown = match unit > reached {
                true => self.unknown_before,
                false => self.unknown,
            };
            let is_rough = unknown[1..].iter().all(Option::is_none);
            let weights = if is_rough { &ROUGH[..] } else { &FINE[..] };
            let least = usize::from(!is_rough);
            let bottom = if unit == last_unit {
                self.height
            } else {
                self.rows
            };
            let line = |step: usize| (row + step).clamp(2, bottom + 1) - 2;
            let mut rows: [usize; 5] = std::array::from_fn(|step| line(step) * self.stride);
            let own = (bottom - unit * self.down).min(self.down);
            if unit * own + row % self.down == 1 {
                rows[0] = rows[1];
            }
            for x in 0..self.width {
                let column = |step: usize| (x + step).clamp(2, self.width + 1) - 2;
                let around: [i64; 25] =
                    std::array::from_fn(|at| firsts[rows[at / 5] + column(at % 5)]);
                let block = &mut self.blocks[row * self.stride + x];
                for (at, weights) in weights.iter().enumerate() {
                    let at = at + least;
                    let place = &mut block[usize::from(ORDER[at])];
                    if at > 0 && (unknown[at] == Some(0) || *place != 0) {
                        continue;
                    }
                    let sum: i64 = weights.iter().zip(around).map(|(by, own)| by * own).sum();
                    let sum = sum * i64::from(table[0]);
                    let step = i64::from(table[usize::from(ORDER[at])]);
                    let mut guess = ((step << 7) + sum.abs()) / (step << 8);
                    if let Some(bits) = unknown[at].filter(|_| at > 0) {
                        guess = guess.min((1 << bits) - 1);
                    }
                    *place = (guess * sum.signum()) as i16;
                }
            }
        }
    }
}

/// A file while it is read.
struct Reader {
    /// Pixels in a row.
    width: usize,
    /// Rows.
    height: usize,
    /// For how many pixels across and down one stands, as a power of two.
    shift: u32,
    /// Whether it comes in several passes.
    is_progressive: bool,
    /// How many passes there were so far.
    passes: u32,
    /// The colors.
    parts: Vec<Part>,
    /// What coefficients are multiplied with.
    tables: [[u16; 64]; 4],
    /// The codes for first coefficients.
    firsts: [Option<Codes>; 4],
    /// The codes for the others.
    rests: [Option<Codes>; 4],
    /// After how many units the count starts anew.
    interval: usize,
    /// What Adobe programs say about the colors.
    adobe: Option<u8>,
    /// Whether it says that it is a JFIF file.
    is_jfif: bool,
    /// How it is turned.
    orientation: u8,
    /// How many rows are there, if the file is cut.
    whole: Option<usize>,
    /// Which row of units the last pass came to.
    reached: usize,
}

/// What a pass covers.
#[derive(Clone, Copy)]
struct Pass {
    /// The first coefficient.
    from: usize,
    /// The last one.
    to: usize,
    /// The bits that came before, or 0 in the first pass.
    high: u32,
    /// The bits that are still to come.
    low: u32,
}

/// Reads a number of two bytes.
fn short(data: &[u8], at: usize) -> usize {
    match data.get(at..at + 2) {
        Some(&[a, b]) => usize::from(a) << 8 | usize::from(b),
        _ => 0,
    }
}

/// Reads a file. A damaged one is shown up to where it breaks. `shift` is how
/// often it may be made half as large, which happens as often as both sides
/// allow without a rest.
pub fn read(data: &[u8], shift: u32) -> Result<Picture, Broken> {
    let mut reader = parse(data, shift)?;
    let mut picture = Picture::still(reader.finish()?);
    picture.orientation = reader.orientation;
    Ok(picture)
}

/// Returns the samples of a file with brightness and two colours, if those stand
/// for as many pixels as those of videos do.
pub fn samples(data: &[u8]) -> Option<video::Frame> {
    let mut reader = parse(data, 0).ok()?;
    let planes = reader.planes();
    let [first, blue, red] = &planes[..] else {
        return None;
    };
    let layout = match blue.share {
        (1, 1) => video::Layout::Full,
        (2, 1) => video::Layout::HalfWide,
        (2, 2) => video::Layout::Half,
        _ => return None,
    };
    if reader.is_plain(3) || first.share != (1, 1) || red.share != blue.share {
        return None;
    }
    let planes = planes.into_iter().map(|own| video::Plane {
        samples: video::Samples::Bytes(own.samples),
        stride: own.stride,
    });
    Some(video::Frame {
        width: reader.width as u32,
        height: reader.height as u32,
        depth: 8,
        layout,
        meaning: video::Meaning {
            primaries: 1,
            transfer: 13,
            matrix: 6,
            is_full: true,
        },
        planes: planes.collect(),
        time: 0,
    })
}

/// Reads all of a file but does not put the colors together. `shift` is how
/// often it may be made half as large.
fn parse(data: &[u8], shift: u32) -> Result<Reader, Broken> {
    let mut reader = Reader {
        width: 0,
        height: 0,
        shift: shift.min(3),
        is_progressive: false,
        passes: 0,
        parts: Vec::new(),
        tables: [[1; 64]; 4],
        firsts: [const { None }; 4],
        rests: [const { None }; 4],
        interval: 0,
        adobe: None,
        is_jfif: false,
        orientation: 1,
        whole: None,
        reached: 0,
    };
    let mut at = 2;
    let (mut has_pixels, mut has_end) = (false, false);
    while at + 1 < data.len() {
        if data[at] != 0xff {
            at += 1;
            continue;
        }
        let mark = data[at + 1];
        if matches!(mark, 0 | 1 | 0xd0..=0xd8) {
            at += 2;
            continue;
        }
        if mark == 0xff {
            at += 1;
            continue;
        }
        if mark == 0xd9 {
            has_end = true;
            break;
        }
        at += 2;
        let length = short(data, at).max(2);
        if at + length > data.len() {
            break;
        }
        let end = at + length;
        let body = data.get(at + 2..end).unwrap_or_default();
        at = end;
        match mark {
            0xc0..=0xc2 => reader.start(body, mark == 0xc2)?,
            0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf => {
                return Err(Broken("this way to pack a JPEG is not supported"));
            }
            0xc4 => reader.codes(body),
            0xdb => reader.multipliers(body),
            0xdd => reader.interval = short(body, 0),
            0xda => {
                at = reader.scan(body, data, at)?;
                has_pixels = true;
            }
            0xe0 if body.starts_with(b"JFIF") => reader.is_jfif = true,
            0xe1 => {
                if let Some(orientation) = body.strip_prefix(b"Exif\0\0").and_then(orientation) {
                    reader.orientation = orientation;
                }
            }
            0xee if body.starts_with(b"Adobe") => reader.adobe = body.get(11).copied(),
            _ => {}
        }
    }
    if !has_pixels {
        return Err(Broken("there are no pixels"));
    }
    if reader.is_progressive {
        if !has_end && reader.passes == 1 && reader.whole.is_none() {
            reader.cut(
                reader.parts.len(),
                reader.parts[0].rows / reader.parts[0].down,
            );
        }
        reader.smooth();
    }
    Ok(reader)
}

/// Finds in EXIF data how the picture is turned.
pub(crate) fn orientation(data: &[u8]) -> Option<u8> {
    let is_small = data.starts_with(b"II");
    let short = |at: usize| -> Option<u32> {
        let &[a, b] = data.get(at..at + 2)? else {
            return None;
        };
        let pair = if is_small { [b, a] } else { [a, b] };
        Some(u32::from(u16::from_be_bytes(pair)))
    };
    let long = |at: usize| -> Option<usize> {
        let (one, two) = (short(at)? as usize, short(at + 2)? as usize);
        Some(if is_small {
            two << 16 | one
        } else {
            one << 16 | two
        })
    };
    let from = long(4)?;
    let count = short(from)? as usize;
    let mut entries = (0..count).map(|entry| from + 2 + entry * 12);
    let entry = entries.find(|at| short(*at) == Some(0x112))?;
    let value = short(entry + 8)?;
    (1..=8).contains(&value).then_some(value as u8)
}

impl Reader {
    /// Reads what multiplies coefficients.
    fn multipliers(&mut self, mut body: &[u8]) {
        while let [kind, rest @ ..] = body {
            let size = if kind >> 4 == 0 { 1 } else { 2 };
            if rest.len() < 64 * size {
                return;
            }
            let table = &mut self.tables[usize::from(kind & 3)];
            for (at, place) in ORDER.iter().enumerate() {
                table[usize::from(*place)] = if size == 1 {
                    u16::from(rest[at])
                } else {
                    short(rest, at * 2) as u16
                };
            }
            body = &rest[64 * size..];
        }
    }

    /// Reads codes.
    fn codes(&mut self, mut body: &[u8]) {
        while body.len() > 17 {
            let count: usize = body[1..17].iter().map(|count| usize::from(*count)).sum();
            let end = (17 + count).min(body.len());
            let codes = Codes::new(&body[1..17], &body[17..end]);
            let at = usize::from(body[0] & 3);
            if body[0] >> 4 == 0 {
                self.firsts[at] = Some(codes);
            } else {
                self.rests[at] = Some(codes);
            }
            body = &body[end..];
        }
    }

    /// Reads the size and the colors.
    fn start(&mut self, body: &[u8], is_progressive: bool) -> Result<(), Broken> {
        if !self.parts.is_empty() {
            return Err(Broken("there are two headers"));
        }
        let count = body.get(5).copied().map_or(0, usize::from);
        if body.len() < 6 + count * 3 || !matches!(count, 1 | 3 | 4) || body[0] != 8 {
            return Err(Broken("the header is damaged"));
        }
        self.is_progressive = is_progressive;
        (self.height, self.width) = (short(body, 1), short(body, 3));
        if self.width == 0 || self.height == 0 {
            return Err(Broken("the size is not possible"));
        }
        let sides = (self.width | self.height).trailing_zeros();
        self.shift = self.shift.min(sides);
        let part = |at: usize| &body[6 + at * 3..9 + at * 3];
        let most = |shift: u8| {
            let sizes = (0..count).map(|at| usize::from(part(at)[1] >> shift & 15));
            sizes.max().unwrap_or(1)
        };
        let (across, down) = (most(4), most(0));
        for at in 0..count {
            let &[id, size, table] = part(at) else {
                continue;
            };
            let own = (usize::from(size >> 4), usize::from(size & 15));
            if !(1..=4).contains(&own.0) || !(1..=4).contains(&own.1) {
                return Err(Broken("the header is damaged"));
            }
            let is_halved = across == own.0 * 2 && down == own.1 * 2;
            let shift = self.shift.saturating_sub(u32::from(is_halved));
            let stride = self.width.div_ceil(8 * across) * own.0;
            let rows = self.height.div_ceil(8 * down) * own.1;
            self.parts.push(Part {
                id,
                across: own.0,
                down: own.1,
                table: usize::from(table & 3),
                stride,
                rows,
                width: (self.width * own.0).div_ceil(across).div_ceil(8),
                height: (self.height * own.1).div_ceil(down).div_ceil(8),
                shift,
                blocks: vec![[0; 64]; stride * if is_progressive { rows } else { own.1 }],
                samples: vec![
                    128;
                    if is_progressive {
                        0
                    } else {
                        stride * rows * 64 >> (2 * shift)
                    }
                ],
                before: 0,
                first: 0,
                rest: 0,
                unknown: [None; GUESSED],
                unknown_before: [None; GUESSED],
            });
        }
        Ok(())
    }

    /// Reads a pass and returns where it ends.
    fn scan(&mut self, body: &[u8], data: &[u8], at: usize) -> Result<usize, Broken> {
        self.passes += 1;
        let count = body.first().copied().map_or(0, usize::from);
        if count == 0 || count > 4 || body.len() < 4 + count * 2 {
            return Err(Broken("a pass is damaged"));
        }
        let mut chosen = Vec::with_capacity(count);
        for pair in body[1..=count * 2].as_chunks::<2>().0 {
            let found = self.parts.iter().position(|part| part.id == pair[0]);
            let number = found.ok_or(Broken("a pass is for an unknown color"))?;
            let part = &mut self.parts[number];
            (part.first, part.rest) = (usize::from(pair[1] >> 4 & 3), usize::from(pair[1] & 3));
            part.before = 0;
            chosen.push(number);
        }
        let last = &body[1 + count * 2..];
        let pass = if self.is_progressive {
            Pass {
                from: usize::from(last[0]).min(63),
                to: usize::from(last[1]).min(63),
                high: u32::from(last[2] >> 4),
                low: u32::from(last[2] & 15).min(13),
            }
        } else {
            Pass {
                from: 0,
                to: 63,
                high: 0,
                low: 0,
            }
        };
        for number in &chosen {
            let part = &mut self.parts[*number];
            for at in pass.from.min(1)..GUESSED {
                part.unknown_before[at] = part.unknown[at].filter(|_| self.passes > 1);
            }
            let own = part.unknown.iter_mut().take(pass.to + 1);
            own.skip(pass.from).for_each(|own| *own = Some(pass.low));
        }
        let mut bits = Bits {
            data,
            at,
            held: 0,
            count: 0,
            missing: 0,
            is_cut: false,
            is_short: false,
            is_open: self.is_progressive && !data.ends_with(&[0xff, 0xd9]),
            ahead: 0,
            ahead_at: at,
        };
        let (across, down) = if let [only] = chosen[..] {
            (self.parts[only].width, self.parts[only].height)
        } else {
            let part = &self.parts[0];
            (part.stride / part.across, part.rows / part.down)
        };
        let mut run = 0;
        let units = across * down;
        let mut reached = 0;
        for unit in 0..units {
            if self.interval > 0 && unit > 0 && unit % self.interval == 0 {
                bits.restart();
                run = 0;
                self.parts.iter_mut().for_each(|part| part.before = 0);
            }
            if bits.is_over() || bits.is_short || bits.is_cut && !self.is_progressive {
                break;
            }
            let (x, y) = (unit % across, unit / across);
            reached = y;
            if !self.is_progressive && x == 0 && y > 0 {
                self.flush(&chosen, y - 1);
            }
            let from = if self.is_progressive { y } else { 0 };
            if let [only] = chosen[..] {
                let at = from * self.parts[only].stride + x;
                self.block(only, at, &mut bits, pass, &mut run)?;
                continue;
            }
            for number in &chosen {
                let part = &self.parts[*number];
                let (stride, across, down) = (part.stride, part.across, part.down);
                for row in 0..down {
                    for column in 0..across {
                        let at = (from * down + row) * stride + x * across + column;
                        self.block(*number, at, &mut bits, pass, &mut run)?;
                    }
                }
            }
        }
        if !self.is_progressive {
            self.flush(&chosen, reached);
        }
        let unit = match chosen[..] {
            [only] => reached / self.parts[only].down,
            _ => reached,
        };
        self.reached = unit;
        if bits.is_short || bits.is_cut && !self.is_progressive {
            self.cut(chosen.len(), reached);
        }
        Ok(bits.at)
    }

    /// Notes that the file ends in a row of units of a pass that has some of the
    /// colors. Later passes add detail to rows that are all there.
    fn cut(&mut self, colors: usize, row: usize) {
        if colors < self.parts.len() || self.passes > 1 {
            return;
        }
        let ahead = if self.is_progressive { 2 } else { 0 };
        let down = self.parts.iter().map(|part| part.down).max().unwrap_or(1);
        let is_mixed = self.parts.iter().any(|part| part.down * 2 == down);
        let rows = row.saturating_sub(ahead) * 8 * down;
        self.whole = Some(rows.saturating_sub(if is_mixed { 2 } else { 0 }));
    }

    /// Guesses what the passes that are missing would tell, unless nothing is known
    /// of some color.
    fn smooth(&mut self) {
        let is_known = |part: &Part| {
            let table = &self.tables[part.table];
            let steps = &ORDER[..GUESSED];
            part.unknown[0].is_some() && steps.iter().all(|at| table[usize::from(*at)] != 0)
        };
        let is_unfinished = |part: &Part| part.unknown[1..].iter().any(|own| *own != Some(0));
        if self.parts.iter().all(is_known) && self.parts.iter().any(is_unfinished) {
            for part in &mut self.parts {
                part.smooth(&self.tables[part.table], self.reached);
            }
        }
    }

    /// Turns the coefficients of a row of units into samples.
    fn flush(&mut self, chosen: &[usize], y: usize) {
        for number in chosen {
            let part = &mut self.parts[*number];
            let row = if chosen.len() == 1 { y } else { y * part.down };
            part.flush(row, &self.tables[part.table]);
        }
    }

    /// Reads the coefficients of a block that a pass has.
    fn block(
        &mut self,
        number: usize,
        at: usize,
        bits: &mut Bits<'_>,
        pass: Pass,
        run: &mut u32,
    ) -> Result<(), Broken> {
        const NO_CODE: Broken = Broken("a code is missing");
        let part = &mut self.parts[number];
        let block = &mut part.blocks[at];
        let mut from = pass.from;
        if from == 0 {
            if pass.high > 0 {
                let bit = bits.take(1);
                if !bits.is_short {
                    block[0] |= (bit << pass.low) as i16;
                }
            } else {
                let codes = self.firsts[part.first].as_ref().ok_or(NO_CODE)?;
                let length = u32::from(bits.symbol(codes)).min(16);
                let step = bits.signed(length);
                if bits.is_short {
                    return Ok(());
                }
                part.before = part.before.wrapping_add(step);
                block[0] = (part.before << pass.low) as i16;
            }
            if self.is_progressive {
                return Ok(());
            }
            from = 1;
        }
        let codes = self.rests[part.rest].as_ref().ok_or(NO_CODE)?;
        if pass.high > 0 {
            let before = *block;
            refine(block, bits, codes, pass, run);
            if bits.is_short {
                *block = before;
            }
            return Ok(());
        }
        if *run > 0 {
            *run -= 1;
            return Ok(());
        }
        while from <= pass.to {
            let symbol = bits.symbol(codes);
            let (zeros, length) = (usize::from(symbol >> 4), u32::from(symbol & 15));
            if length == 0 {
                if zeros == 15 {
                    from += 16;
                    continue;
                }
                *run = (1 << zeros) - 1;
                if zeros > 0 {
                    *run += bits.take(zeros as u32);
                }
                break;
            }
            from += zeros;
            let value = bits.signed(length);
            if from > 63 || bits.is_short {
                break;
            }
            block[usize::from(ORDER[from])] = (value << pass.low) as i16;
            from += 1;
        }
        Ok(())
    }

    /// Turns what was read of all colors into samples.
    fn planes(&mut self) -> Vec<Plane> {
        let across = self.parts.iter().map(|part| part.across).max().unwrap_or(1);
        let down = self.parts.iter().map(|part| part.down).max().unwrap_or(1);
        let mut planes = Vec::new();
        for part in &mut self.parts {
            let most = (
                across >> (self.shift - part.shift),
                down >> (self.shift - part.shift),
            );
            planes.push(Plane::new(
                part,
                &self.tables[part.table],
                (
                    (self.width * part.across).div_ceil(most.0),
                    (self.height * part.down).div_ceil(most.1),
                ),
                most,
            ));
        }
        planes
    }

    /// Reports whether the colors are red, green and blue or, for 4 of them, cyan,
    /// magenta, yellow and black themselves.
    fn is_plain(&self, count: usize) -> bool {
        match self.adobe {
            _ if count == 4 => self.adobe != Some(2),
            Some(kind) => kind == 0,
            None => {
                let ids: Vec<u8> = self.parts.iter().map(|part| part.id).collect();
                !self.is_jfif && ids == *b"RGB"
            }
        }
    }

    /// Puts the colors together.
    fn finish(&mut self) -> Result<Bitmap, Broken> {
        (self.width, self.height) = (self.width >> self.shift, self.height >> self.shift);
        let whole = self.whole.map_or(self.height, |rows| rows >> self.shift);
        let mut out = Bitmap::new(self.width as u32, self.height as u32, [0; 4])?;
        let mut planes = self.planes();
        let is_plain = self.is_plain(planes.len());
        let mut lines = vec![vec![0; self.width]; planes.len()];
        for (y, row) in out
            .pixels
            .chunks_exact_mut(self.width)
            .take(whole)
            .enumerate()
        {
            for (plane, line) in planes.iter_mut().zip(&mut lines) {
                plane.read(y, self.height, line);
            }
            let line = |at: usize| &lines[at][..];
            let first = line(0);
            if planes.len() == 1 {
                for (place, gray) in row.iter_mut().zip(first) {
                    *place = [*gray, *gray, *gray, 255];
                }
                continue;
            }
            let (second, third) = (line(1), line(2));
            wide(
                #[inline(always)]
                || color_row(row, first, second, third, is_plain),
            );
            if planes.len() == 4 {
                for (place, black) in row.iter_mut().zip(line(3)) {
                    let black = u32::from(*black);
                    for value in &mut place[..3] {
                        let light = u32::from(if is_plain { *value } else { 255 - *value });
                        *value = ((light * black + 127) / 255) as u8;
                    }
                }
            }
        }
        Ok(out)
    }
}

/// Adds bits to coefficients that earlier passes began.
fn refine(block: &mut [i16; 64], bits: &mut Bits<'_>, codes: &Codes, pass: Pass, run: &mut u32) {
    let bit = 1i16 << pass.low;
    let add = |place: &mut i16, bits: &mut Bits<'_>| {
        if bits.take(1) == 1 && *place & bit == 0 {
            *place += if *place > 0 { bit } else { -bit };
        }
    };
    let mut from = pass.from;
    if *run == 0 {
        while from <= pass.to {
            let symbol = bits.symbol(codes);
            let (mut zeros, length) = (u32::from(symbol >> 4), symbol & 15);
            let mut value = 0;
            if length == 0 {
                if zeros < 15 {
                    *run = 1 << zeros;
                    if zeros > 0 {
                        *run += bits.take(zeros);
                    }
                    break;
                }
            } else {
                value = if bits.take(1) == 1 { bit } else { -bit };
            }
            while from <= pass.to {
                let place = &mut block[usize::from(ORDER[from])];
                from += 1;
                if *place != 0 {
                    add(place, bits);
                } else if zeros == 0 {
                    *place = value;
                    break;
                } else {
                    zeros -= 1;
                }
            }
        }
    }
    if *run > 0 {
        while from <= pass.to {
            let place = &mut block[usize::from(ORDER[from])];
            if *place != 0 {
                add(place, bits);
            }
            from += 1;
        }
        *run -= 1;
    }
}

/// Writes a row of pixels from three colors, or from brightness and two color
/// differences.
#[inline(always)]
fn color_row(row: &mut [Pixel], first: &[u8], second: &[u8], third: &[u8], is_plain: bool) {
    let own = first.iter().zip(second).zip(third);
    let places = row.iter_mut().zip(own);
    if is_plain {
        places.for_each(|(place, ((a, b), c))| *place = [*a, *b, *c, 255]);
    } else {
        places.for_each(|(place, ((a, b), c))| *place = to_rgb([*a, *b, *c]));
    }
}

/// Turns brightness and two color differences into a pixel.
#[inline(always)]
fn to_rgb([y, cb, cr]: [u8; 3]) -> Pixel {
    let y = i32::from(y);
    let (cb, cr) = (i32::from(cb) - 128, i32::from(cr) - 128);
    let half = 1 << 15;
    let red = y + ((91881 * cr + half) >> 16);
    let green = y + ((-22554 * cb - 46802 * cr + half) >> 16);
    let blue = y + ((116130 * cb + half) >> 16);
    let [red, green, blue] = [red, green, blue].map(|value| value.clamp(0, 255) as u32);
    (red | green << 8 | blue << 16 | 255 << 24).to_le_bytes()
}

/// The samples of a color.
struct Plane {
    /// Samples in a row.
    stride: usize,
    /// The samples.
    samples: Vec<u8>,
    /// How many of them show something, across and down.
    size: (usize, usize),
    /// For how many pixels a sample stands, across and down.
    share: (usize, usize),
    /// Whether samples that stand for two pixels are mixed with neighbors.
    is_mixed: bool,
    /// Sums of samples of two rows.
    sums: Vec<u16>,
}

impl Plane {
    /// Turns what was read of a color into samples. `most` is how many blocks a
    /// color can have in a unit.
    fn new(
        part: &mut Part,
        table: &[u16; 64],
        size: (usize, usize),
        most: (usize, usize),
    ) -> Plane {
        let side = 8 >> part.shift;
        let stride = part.stride * side;
        let mut samples = std::mem::take(&mut part.samples);
        if samples.is_empty() {
            samples = vec![0; stride * part.rows * side];
            transform_small(&part.blocks, table, &mut samples, stride, part.shift);
            part.blocks = Vec::new();
        }
        let is_whole = most.0 % part.across == 0 && most.1 % part.down == 0;
        Plane {
            stride,
            samples,
            size,
            share: (most.0 / part.across, most.1 / part.down),
            is_mixed: is_whole && size.0 > 2,
            sums: vec![0; size.0],
        }
    }

    /// Writes the samples for the pixels of a row, of which there are `rows`.
    /// Those that stand for two pixels across or down are mixed with their
    /// neighbors.
    fn read(&mut self, y: usize, rows: usize, line: &mut [u8]) {
        let (width, height) = self.size;
        let row = |y: usize| &self.samples[y * self.stride..y * self.stride + width];
        let far = |near: usize| match y % 2 {
            0 => near.saturating_sub(1),
            _ => (near + 1).min(height - 1),
        };
        let sums = &mut self.sums;
        match self.share {
            (1, 1) if width == line.len() && height == rows => line.copy_from_slice(row(y)),
            (2, 1) if self.is_mixed => {
                for (sum, sample) in sums.iter_mut().zip(row(y)) {
                    *sum = u16::from(*sample);
                }
                mix_across(sums, line, 1, (1, 2), 2);
            }
            (2, 2) if self.is_mixed => {
                let near = y / 2;
                wide(
                    #[inline(always)]
                    || {
                        let pairs = row(near).iter().zip(row(far(near)));
                        for (sum, (near, far)) in sums.iter_mut().zip(pairs) {
                            *sum = u16::from(*near) * 3 + u16::from(*far);
                        }
                        mix_across(sums, line, 4, (8, 7), 4);
                    },
                );
            }
            (1, 2) if self.is_mixed => {
                let near = y / 2;
                let bias = 1 + (y % 2) as u32;
                let pairs = row(near).iter().zip(row(far(near)));
                for (place, (near, far)) in line.iter_mut().zip(pairs) {
                    *place = ((u32::from(*near) * 3 + u32::from(*far) + bias) >> 2) as u8;
                }
            }
            _ => {
                let own = row((y * height / rows).min(height - 1));
                let count = line.len();
                for (x, place) in line.iter_mut().enumerate() {
                    *place = own[(x * width.max(1) / count).min(width - 1)];
                }
            }
        }
    }
}

/// Writes two pixels for each sum, mixed with the neighbors.
///
/// `edge` is what the first and the last sum are multiplied with so that they
/// weigh as much as the others, `bias` is added to left and right pixels before
/// `shift` bits are cut off.
#[inline(always)]
fn mix_across(sums: &[u16], line: &mut [u8], edge: u16, bias: (u16, u16), shift: u32) {
    let last = sums.len() - 1;
    let alone = |sum: u16, bias: u16| match edge {
        1 => sum as u8,
        _ => ((sum * edge + bias) >> shift) as u8,
    };
    line[0] = alone(sums[0], bias.0);
    let inner = line[1..].chunks_exact_mut(2).zip(sums.windows(2));
    for (places, pair) in inner {
        places[0] = ((pair[0] * 3 + pair[1] + bias.1) >> shift) as u8;
        places[1] = ((pair[1] * 3 + pair[0] + bias.0) >> shift) as u8;
    }
    if let Some(place) = line.get_mut(last * 2 + 1) {
        *place = alone(sums[last], bias.1);
    }
}
