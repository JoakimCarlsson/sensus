//! JPEG, in one pass and in several.

use crate::{Bitmap, Broken, Picture};

/// Where the coefficients of a block go, in the order they are written.
pub(crate) const ORDER: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];
/// How many bits the quick table looks at.
const QUICK: u32 = 9;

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
}

impl Bits<'_> {
    /// Reads ahead until there are enough bits. Behind a mark there are zeros.
    #[inline]
    fn fill(&mut self) {
        while self.count <= 56 {
            let byte = match self.data.get(self.at) {
                Some(0xff) => match self.data.get(self.at + 1) {
                    Some(0) => {
                        self.at += 2;
                        0xff
                    }
                    _ => {
                        self.missing += 8;
                        0
                    }
                },
                Some(byte) => {
                    self.at += 1;
                    *byte
                }
                None => {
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
            return symbol;
        }
        let next = (self.held >> 48) as u32;
        let longer = (QUICK as usize + 1..17).find(|length| next < codes.most[*length]);
        let length = longer.unwrap_or(16);
        self.held <<= length;
        self.count -= length as u32;
        let at = (next >> (16 - length)) as i32 + codes.offset[length];
        codes.symbols.get(at as usize).copied().unwrap_or(0)
    }

    /// Goes behind the next mark that starts the count anew, if there is one.
    fn restart(&mut self) {
        (self.held, self.count, self.missing) = (0, 0, 0);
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
    /// The coefficients of all blocks.
    blocks: Vec<[i16; 64]>,
    /// The first coefficient of the block before.
    before: i32,
    /// The code of the first coefficients in this pass.
    first: usize,
    /// The code of the others.
    rest: usize,
}

/// A file while it is read.
struct Reader {
    /// Pixels in a row.
    width: usize,
    /// Rows.
    height: usize,
    /// Whether it comes in several passes.
    is_progressive: bool,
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

/// Reads a file. A damaged one is shown up to where it breaks.
pub fn read(data: &[u8]) -> Result<Picture, Broken> {
    let mut reader = Reader {
        width: 0,
        height: 0,
        is_progressive: false,
        parts: Vec::new(),
        tables: [[1; 64]; 4],
        firsts: [const { None }; 4],
        rests: [const { None }; 4],
        interval: 0,
        adobe: None,
        is_jfif: false,
        orientation: 1,
    };
    let mut at = 2;
    let mut has_pixels = false;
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
            break;
        }
        at += 2;
        let length = short(data, at).max(2);
        let end = (at + length).min(data.len());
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
    let mut picture = Picture::still(reader.finish()?);
    picture.orientation = reader.orientation;
    Ok(picture)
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
                blocks: vec![[0; 64]; stride * rows],
                before: 0,
                first: 0,
                rest: 0,
            });
        }
        Ok(())
    }

    /// Reads a pass and returns where it ends.
    fn scan(&mut self, body: &[u8], data: &[u8], at: usize) -> Result<usize, Broken> {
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
        let mut bits = Bits {
            data,
            at,
            held: 0,
            count: 0,
            missing: 0,
        };
        let (across, down) = if let [only] = chosen[..] {
            (self.parts[only].width, self.parts[only].height)
        } else {
            let part = &self.parts[0];
            (part.stride / part.across, part.rows / part.down)
        };
        let mut run = 0;
        let units = across * down;
        for unit in 0..units {
            if self.interval > 0 && unit > 0 && unit % self.interval == 0 {
                bits.restart();
                run = 0;
                self.parts.iter_mut().for_each(|part| part.before = 0);
            }
            if bits.is_over() {
                break;
            }
            let (x, y) = (unit % across, unit / across);
            if let [only] = chosen[..] {
                let at = y * self.parts[only].stride + x;
                self.block(only, at, &mut bits, pass, &mut run)?;
                continue;
            }
            for number in &chosen {
                let part = &self.parts[*number];
                let (stride, across, down) = (part.stride, part.across, part.down);
                for row in 0..down {
                    for column in 0..across {
                        let at = (y * down + row) * stride + x * across + column;
                        self.block(*number, at, &mut bits, pass, &mut run)?;
                    }
                }
            }
        }
        Ok(bits.at)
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
                block[0] |= (bits.take(1) << pass.low) as i16;
            } else {
                let codes = self.firsts[part.first].as_ref().ok_or(NO_CODE)?;
                let length = u32::from(bits.symbol(codes)).min(16);
                part.before = part.before.wrapping_add(bits.signed(length));
                block[0] = (part.before << pass.low) as i16;
            }
            if self.is_progressive {
                return Ok(());
            }
            from = 1;
        }
        let codes = self.rests[part.rest].as_ref().ok_or(NO_CODE)?;
        if pass.high > 0 {
            refine(block, bits, codes, pass, run);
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
            if from > 63 {
                break;
            }
            block[usize::from(ORDER[from])] = (value << pass.low) as i16;
            from += 1;
        }
        Ok(())
    }

    /// Puts the colors together.
    fn finish(&mut self) -> Result<Bitmap, Broken> {
        let mut out = Bitmap::new(self.width as u32, self.height as u32, [0, 0, 0, 255])?;
        let across = self.parts.iter().map(|part| part.across).max().unwrap_or(1);
        let down = self.parts.iter().map(|part| part.down).max().unwrap_or(1);
        let mut planes = Vec::new();
        for part in &mut self.parts {
            let plane = Plane::new(part, &self.tables[part.table]);
            let width = (self.width * part.across).div_ceil(across);
            let height = (self.height * part.down).div_ceil(down);
            planes.push(plane.widened(
                (width, height),
                (across / part.across, down / part.down),
                (across % part.across == 0, down % part.down == 0),
                (self.width, self.height),
            ));
        }
        let is_plain = match self.adobe {
            _ if planes.len() == 4 => self.adobe != Some(2),
            Some(kind) => kind == 0,
            None => {
                let ids: Vec<u8> = self.parts.iter().map(|part| part.id).collect();
                !self.is_jfif && ids == *b"RGB"
            }
        };
        for (y, row) in out.pixels.chunks_exact_mut(self.width).enumerate() {
            let line = |at: usize| &planes[at][y * self.width..(y + 1) * self.width];
            let first = line(0);
            if planes.len() == 1 {
                for (place, gray) in row.iter_mut().zip(first) {
                    *place = [*gray, *gray, *gray, 255];
                }
                continue;
            }
            let (second, third) = (line(1), line(2));
            for (x, place) in row.iter_mut().enumerate() {
                let own = [first[x], second[x], third[x]];
                let [red, green, blue] = if is_plain { own } else { to_rgb(own) };
                *place = [red, green, blue, 255];
            }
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

/// Turns brightness and two color differences into red, green and blue.
#[inline]
fn to_rgb([y, cb, cr]: [u8; 3]) -> [u8; 3] {
    let y = i32::from(y) << 16;
    let (cb, cr) = (i32::from(cb) - 128, i32::from(cr) - 128);
    let half = 1 << 15;
    let cut = |value: i32| (value >> 16).clamp(0, 255) as u8;
    [
        cut(y + ((91881 * cr + half) >> 16 << 16)),
        cut(y + ((-22554 * cb - 46802 * cr + half) >> 16 << 16)),
        cut(y + ((116130 * cb + half) >> 16 << 16)),
    ]
}

/// The samples of a color.
struct Plane {
    /// Samples in a row.
    stride: usize,
    /// The samples.
    samples: Vec<u8>,
}

impl Plane {
    /// Turns the blocks of a color into samples.
    fn new(part: &mut Part, table: &[u16; 64]) -> Plane {
        let stride = part.stride * 8;
        let mut samples = vec![0; stride * part.rows * 8];
        let blocks = std::mem::take(&mut part.blocks);
        for (at, block) in blocks.iter().enumerate() {
            let to = at / part.stride * 8 * stride + at % part.stride * 8;
            transform(block, table, &mut samples[to..], stride);
        }
        Plane { stride, samples }
    }

    /// Returns the samples for every pixel. Those that stand for two pixels
    /// across or down are mixed with their neighbors.
    fn widened(
        self,
        (width, height): (usize, usize),
        (across, down): (usize, usize),
        (is_whole_across, is_whole_down): (bool, bool),
        (to_width, to_height): (usize, usize),
    ) -> Vec<u8> {
        let mut out = vec![0; to_width * to_height];
        let row = |y: usize| &self.samples[y * self.stride..y * self.stride + width];
        let is_mixed = is_whole_across && is_whole_down && width > 2;
        if is_mixed && (across, down) == (2, 1) {
            for (y, line) in out.chunks_exact_mut(to_width).enumerate() {
                let sums = row(y).iter().map(|sample| i32::from(*sample));
                mix_across(&sums.collect::<Vec<_>>(), line, 1, (1, 2), 2);
            }
        } else if is_mixed && (across, down) == (2, 2) {
            let mut sums = vec![0; width];
            for (y, line) in out.chunks_exact_mut(to_width).enumerate() {
                let near = y / 2;
                let far = if y % 2 == 0 {
                    near.saturating_sub(1)
                } else {
                    (near + 1).min(height - 1)
                };
                for (sum, (near, far)) in sums.iter_mut().zip(row(near).iter().zip(row(far))) {
                    *sum = i32::from(*near) * 3 + i32::from(*far);
                }
                mix_across(&sums, line, 4, (8, 7), 4);
            }
        } else if is_mixed && (across, down) == (1, 2) {
            for (y, line) in out.chunks_exact_mut(to_width).enumerate() {
                let near = y / 2;
                let (far, bias) = if y % 2 == 0 {
                    (near.saturating_sub(1), 1)
                } else {
                    ((near + 1).min(height - 1), 2)
                };
                for (place, (near, far)) in line.iter_mut().zip(row(near).iter().zip(row(far))) {
                    *place = ((u32::from(*near) * 3 + u32::from(*far) + bias) >> 2) as u8;
                }
            }
        } else {
            for (y, line) in out.chunks_exact_mut(to_width).enumerate() {
                let own = row((y * height / to_height).min(height - 1));
                for (x, place) in line.iter_mut().enumerate() {
                    *place = own[(x * width.max(1) / to_width).min(width - 1)];
                }
            }
        }
        out
    }
}

/// Writes two pixels for each sum, mixed with the neighbors.
///
/// `edge` is what the first and the last sum are multiplied with so that they
/// weigh as much as the others, `bias` is added to left and right pixels before
/// `shift` bits are cut off.
fn mix_across(sums: &[i32], line: &mut [u8], edge: i32, bias: (i32, i32), shift: u32) {
    let last = sums.len() - 1;
    for (x, place) in line.iter_mut().enumerate() {
        let at = (x / 2).min(last);
        let own = sums[at];
        let (other, bias) = if x % 2 == 0 {
            (at.checked_sub(1), bias.0)
        } else {
            (Some(at + 1).filter(|at| *at <= last), bias.1)
        };
        *place = match other {
            Some(other) => ((own * 3 + sums[other] + bias) >> shift) as u8,
            None if edge == 1 => own as u8,
            None => ((own * edge + bias) >> shift) as u8,
        };
    }
}

/// Turns coefficients into eight rows of samples, with the arithmetic of the
/// slow whole-number transform of libjpeg.
fn transform(block: &[i16; 64], table: &[u16; 64], out: &mut [u8], stride: usize) {
    let mut middle = [0i32; 64];
    if block[1..].iter().all(|value| *value == 0) {
        let value = i32::from(block[0]).wrapping_mul(i32::from(table[0]));
        let sample = (((value << 2) + 16 >> 5) + 128).clamp(0, 255) as u8;
        for y in 0..8 {
            out[y * stride..y * stride + 8].fill(sample);
        }
        return;
    }
    for x in 0..8 {
        let column: [i32; 8] = std::array::from_fn(|y| {
            i32::from(block[y * 8 + x]).wrapping_mul(i32::from(table[y * 8 + x]))
        });
        if column[1..].iter().all(|value| *value == 0) {
            for y in 0..8 {
                middle[y * 8 + x] = column[0] << 2;
            }
            continue;
        }
        for (y, value) in waves(column, 11).into_iter().enumerate() {
            middle[y * 8 + x] = value;
        }
    }
    for y in 0..8 {
        let row = std::array::from_fn(|x| middle[y * 8 + x]);
        let samples = waves(row, 18);
        for (place, value) in out[y * stride..y * stride + 8].iter_mut().zip(samples) {
            *place = (value + 128).clamp(0, 255) as u8;
        }
    }
}

/// Adds up the waves of eight coefficients and cuts bits off the results.
#[inline]
fn waves(own: [i32; 8], shift: u32) -> [i32; 8] {
    let mul = |a: i32, b: i32| a.wrapping_mul(b);
    let shared = mul(own[2].wrapping_add(own[6]), 4433);
    let two = shared.wrapping_add(mul(own[6], -15137));
    let three = shared.wrapping_add(mul(own[2], 6270));
    let zero = own[0].wrapping_add(own[4]) << 13;
    let one = own[0].wrapping_sub(own[4]) << 13;
    let even = [
        zero.wrapping_add(three),
        one.wrapping_add(two),
        one.wrapping_sub(two),
        zero.wrapping_sub(three),
    ];
    let (a, b, c, d) = (own[7], own[5], own[3], own[1]);
    let (z1, z2) = (a.wrapping_add(d), b.wrapping_add(c));
    let (z3, z4) = (a.wrapping_add(c), b.wrapping_add(d));
    let z5 = mul(z3.wrapping_add(z4), 9633);
    let (z1, z2) = (mul(z1, -7373), mul(z2, -20995));
    let z3 = mul(z3, -16069).wrapping_add(z5);
    let z4 = mul(z4, -3196).wrapping_add(z5);
    let odd = [
        mul(d, 12299).wrapping_add(z1).wrapping_add(z4),
        mul(c, 25172).wrapping_add(z2).wrapping_add(z3),
        mul(b, 16819).wrapping_add(z2).wrapping_add(z4),
        mul(a, 2446).wrapping_add(z1).wrapping_add(z3),
    ];
    let half = 1 << (shift - 1);
    std::array::from_fn(|at| {
        let sum = if at < 4 {
            even[at].wrapping_add(odd[at])
        } else {
            even[7 - at].wrapping_sub(odd[7 - at])
        };
        sum.wrapping_add(half) >> shift
    })
}
