//! PNG, also with several frames.

use crate::reel::{Cell, Film, Leaves};
use crate::{
    Bitmap, Broken, Deep, MOST_DEEP_PIXELS, MOST_PIXELS, Picture, Pixel, Reel, Space, wide,
};
use std::borrow::Cow;
use std::iter::{StepBy, Take};
use std::ops::Range;
use std::slice::IterMut;
use video::{Colours, Shades};

/// The first bytes of a file.
const MARK: [u8; 8] = [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'];
/// Where the passes of an interlaced picture start and how far their pixels are
/// apart.
const PASSES: [(u32, u32, u32, u32); 7] = [
    (0, 0, 8, 8),
    (4, 0, 8, 8),
    (0, 4, 4, 8),
    (2, 0, 4, 4),
    (0, 2, 2, 4),
    (1, 0, 2, 2),
    (0, 1, 1, 2),
];
/// The most bytes a profile may have.
const MOST_PROFILE: usize = 1 << 22;

/// Where the pixels of a row go.
type Places<'p, T> = Take<StepBy<IterMut<'p, T>>>;

/// Reads a number of four bytes.
fn long(data: &[u8], at: usize) -> u32 {
    match data.get(at..at + 4) {
        Some(&[a, b, c, d]) => u32::from_be_bytes([a, b, c, d]),
        _ => 0,
    }
}

/// Reads a number of two bytes.
fn short(data: &[u8], at: usize) -> u16 {
    match data.get(at..at + 2) {
        Some(&[a, b]) => u16::from_be_bytes([a, b]),
        _ => 0,
    }
}

/// What the start of a file says.
struct Header {
    /// Pixels in a row.
    width: u32,
    /// Rows.
    height: u32,
    /// Bits of a sample.
    depth: u8,
    /// What the samples stand for.
    color: u8,
    /// Whether the pixels come in passes.
    is_interlaced: bool,
    /// The colors that numbers stand for.
    palette: Vec<Pixel>,
    /// The color that is transparent.
    clear: Option<[u16; 3]>,
}

impl Header {
    /// Reads the start of a file.
    fn read(body: &[u8]) -> Result<Header, Broken> {
        let made = Header {
            width: long(body, 0),
            height: long(body, 4),
            depth: body[8],
            color: body[9],
            is_interlaced: body[12] == 1,
            palette: Vec::new(),
            clear: None,
        };
        let fits = match made.color {
            0 => [1, 2, 4, 8, 16].contains(&made.depth),
            3 => [1, 2, 4, 8].contains(&made.depth),
            2 | 4 | 6 => [8, 16].contains(&made.depth),
            _ => false,
        };
        let count = u64::from(made.width) * u64::from(made.height);
        if !fits || count == 0 || count > MOST_PIXELS {
            return Err(Broken("the header is damaged"));
        }
        Ok(made)
    }

    /// Reads which colors are transparent.
    fn read_clear(&mut self, body: &[u8]) {
        match self.color {
            3 => {
                for (color, alpha) in self.palette.iter_mut().zip(body) {
                    color[3] = *alpha;
                }
            }
            0 => self.clear = Some([short(body, 0); 3]),
            2 => self.clear = Some([0, 2, 4].map(|at| short(body, at))),
            _ => {}
        }
    }

    /// Returns how many samples a pixel has.
    fn samples(&self) -> usize {
        match self.color {
            2 => 3,
            4 => 2,
            6 => 4,
            _ => 1,
        }
    }

    /// Returns the bytes of a row with some pixels.
    fn stride(&self, width: u32) -> usize {
        (width as usize * self.samples() * usize::from(self.depth)).div_ceil(8)
    }

    /// Returns a pixel of a row.
    fn pixel(&self, row: &[u8], x: usize) -> Pixel {
        let count = self.samples();
        let sample = |at: usize| -> u16 {
            match self.depth {
                16 => short(row, (x * count + at) * 2),
                8 => u16::from(row[x * count + at]),
                depth => {
                    let depth = usize::from(depth);
                    let bit = (x * count + at) * depth;
                    let byte = row[bit / 8] >> (8 - depth - bit % 8);
                    u16::from(byte & ((1 << depth) - 1))
                }
            }
        };
        let byte = |value: u16| match self.depth {
            16 => ((u32::from(value) * 255 + 32895) >> 16) as u8,
            8 => value as u8,
            depth => (value * 255 / ((1 << depth) - 1)) as u8,
        };
        match self.color {
            3 => {
                let number = usize::from(sample(0));
                self.palette.get(number).copied().unwrap_or([0; 4])
            }
            0 | 4 => {
                let gray = sample(0);
                let alpha = if self.color == 4 {
                    byte(sample(1))
                } else if self.clear.is_some_and(|clear| clear[0] == gray) {
                    0
                } else {
                    255
                };
                [byte(gray), byte(gray), byte(gray), alpha]
            }
            _ => {
                let own = [sample(0), sample(1), sample(2)];
                let alpha = if self.color == 6 {
                    byte(sample(3))
                } else if self.clear == Some(own) {
                    0
                } else {
                    255
                };
                [byte(own[0]), byte(own[1]), byte(own[2]), alpha]
            }
        }
    }

    /// Turns the packed data of a frame into pixels, given what the colours are
    /// if not those of sRGB. What is missing stays transparent.
    fn unpack(
        &self,
        data: &[u8],
        (width, height): (u32, u32),
        shades: Option<&Shades>,
    ) -> Result<Bitmap, Broken> {
        let mut out = Bitmap::new(width, height, [0; 4])?;
        let shades = shades.filter(|_| self.color != 3);
        match shades.filter(|_| self.depth == 16) {
            Some(shades) => {
                self.unpack_rows(data, width, height, &mut out.pixels, |row, places| {
                    self.unpack_shaded_row(row, shades, places);
                })
            }
            None => {
                self.unpack_rows(data, width, height, &mut out.pixels, |row, places| {
                    self.unpack_row(row, places);
                });
                if let Some(shades) = shades {
                    shade(&mut out.pixels, shades);
                }
            }
        }
        Ok(out)
    }

    /// Unpacks the data of a frame and hands over each row with the places its
    /// pixels go to, up to where the data is cut or damaged.
    fn unpack_rows<T>(
        &self,
        data: &[u8],
        width: u32,
        height: u32,
        out: &mut [T],
        fill: impl Fn(&[u8], Places<T>),
    ) {
        let passes: &[(u32, u32, u32, u32)] = if self.is_interlaced {
            &PASSES
        } else {
            &[(0, 0, 1, 1)]
        };
        let size = |pass: &(u32, u32, u32, u32)| {
            let across = (width + pass.2 - 1).saturating_sub(pass.0) / pass.2;
            let down = (height + pass.3 - 1).saturating_sub(pass.1) / pass.3;
            (across, down)
        };
        let bytes = |pass: &(u32, u32, u32, u32)| match size(pass) {
            (0, _) => 0,
            (across, down) => (self.stride(across) + 1) * down as usize,
        };
        let total: usize = passes.iter().map(bytes).sum();
        let mut raw = compress::unzlib_some(data, total + 65536);
        let unit = (self.samples() * usize::from(self.depth)).div_ceil(8);
        let mut at = 0;
        for pass in passes {
            let (across, down) = size(pass);
            if across == 0 {
                continue;
            }
            let stride = self.stride(across);
            let mut before = vec![0; stride];
            for y in 0..down {
                let Some((filter @ 0..=4, row)) = raw
                    .get_mut(at..at + 1 + stride)
                    .and_then(<[u8]>::split_first_mut)
                else {
                    return;
                };
                unfilter(*filter, row, &before, unit);
                let to = (pass.1 + y * pass.3) as usize * width as usize + pass.0 as usize;
                let places = out[to..].iter_mut().step_by(pass.2 as usize);
                fill(row, places.take(across as usize));
                before.copy_from_slice(row);
                at += 1 + stride;
            }
        }
    }

    /// Turns a row into pixels.
    fn unpack_row<'p>(&self, row: &[u8], places: impl Iterator<Item = &'p mut Pixel>) {
        match (self.color, self.depth) {
            (6, 8) => {
                for (place, pixel) in places.zip(row.as_chunks::<4>().0) {
                    *place = *pixel;
                }
            }
            (2, 8) if self.clear.is_none() => {
                for (place, &[red, green, blue]) in places.zip(row.as_chunks::<3>().0) {
                    *place = [red, green, blue, 255];
                }
            }
            _ => {
                for (x, place) in places.enumerate() {
                    *place = self.pixel(row, x);
                }
            }
        }
    }

    /// Turns a row of colours with 16 bits into pixels, given the numbers from
    /// 0 to 1 that samples stand for.
    fn unpack_deep_row(&self, row: &[u8], numbers: &[f32], places: Places<[f32; 4]>) {
        let count = self.samples();
        for (place, pixel) in places.zip(row.chunks_exact(count * 2)) {
            let sample = |at: usize| short(pixel, at * 2);
            let own = [sample(0), sample(1), sample(2)];
            let alpha = if count == 4 {
                sample(3)
            } else if self.clear == Some(own) {
                0
            } else {
                u16::MAX
            };
            let [red, green, blue] = own;
            *place = [red, green, blue, alpha].map(|sample| numbers[usize::from(sample)]);
        }
    }

    /// Turns a row of samples with 16 bits into pixels of sRGB.
    fn unpack_shaded_row(&self, row: &[u8], shades: &Shades, places: Places<Pixel>) {
        let count = self.samples();
        for ((x, place), pixel) in places.enumerate().zip(row.chunks_exact(count * 2)) {
            let own = match count {
                1 | 2 => [0; 3],
                _ => [0, 2, 4],
            };
            let [red, green, blue] = shades.shown_samples(own.map(|at| short(pixel, at)));
            *place = [red, green, blue, self.pixel(row, x)[3]];
        }
    }
}

/// Undoes the filter of a row.
fn unfilter(filter: u8, row: &mut [u8], before: &[u8], unit: usize) {
    match filter {
        1 => {
            for at in unit..row.len() {
                row[at] = row[at].wrapping_add(row[at - unit]);
            }
        }
        2 => {
            for (byte, above) in row.iter_mut().zip(before) {
                *byte = byte.wrapping_add(*above);
            }
        }
        3 => {
            for at in 0..row.len() {
                let left = if at >= unit { row[at - unit] } else { 0 };
                row[at] = row[at].wrapping_add(u8::midpoint(left, before[at]));
            }
        }
        4 => {
            for at in 0..row.len() {
                let (left, corner) = if at >= unit {
                    (row[at - unit], before[at - unit])
                } else {
                    (0, 0)
                };
                row[at] = row[at].wrapping_add(paeth(left, before[at], corner));
            }
        }
        _ => {}
    }
}

/// Returns the neighbor that is nearest to what the three suggest.
#[inline(always)]
fn paeth(left: u8, above: u8, corner: u8) -> u8 {
    let (a, b, c) = (i16::from(left), i16::from(above), i16::from(corner));
    let (to_left, to_above) = ((b - c).abs(), (a - c).abs());
    let to_corner = (a + b - 2 * c).abs();
    let other = if to_above <= to_corner { above } else { corner };
    if to_left <= to_above.min(to_corner) {
        left
    } else {
        other
    }
}

/// Turns pixels into those of sRGB. Neighbors are often the same.
fn shade(pixels: &mut [Pixel], shades: &Shades) {
    let mut last = ([0; 3], shades.shown_samples([0; 3]));
    for [red, green, blue, alpha] in pixels {
        if *alpha == 0 {
            continue;
        }
        let own = [*red, *green, *blue];
        if last.0 != own {
            last = (own, shades.shown_samples(own.map(u16::from)));
        }
        [*red, *green, *blue] = last.1;
    }
}

/// What a file says about its colours.
#[derive(Default)]
struct Meaning<'d> {
    /// The numbers of primaries, transfer, matrix and range.
    numbers: Option<&'d [u8; 4]>,
    /// A packed ICC profile.
    profile: Option<&'d [u8]>,
    /// Whether they are those of sRGB.
    is_plain: bool,
    /// The power that leads from light to numbers, multiplied by 100000.
    power: Option<u32>,
    /// The places of white, red, green and blue in the diagram of the CIE.
    points: Option<&'d [u8]>,
}

impl Meaning<'_> {
    /// Returns the numbers of primaries and transfer, if they are known and
    /// samples use their whole range.
    fn numbers(&self) -> Option<(u8, u8)> {
        let &[primaries, transfer, _, range] = self.numbers?;
        let is_known = matches!(primaries, 1 | 4..=12 | 22) && matches!(transfer, 1 | 4..=18);
        (is_known && range == 1).then_some((primaries, transfer))
    }

    /// Unpacks the profile, if it is what counts.
    fn profile(&self) -> Option<Vec<u8>> {
        let own = self.profile.filter(|_| self.numbers().is_none())?;
        let name = own.iter().position(|byte| *byte == 0)?;
        compress::unzlib(own.get(name + 2..)?, MOST_PROFILE).ok()
    }

    /// Returns the colours apart from a profile, or nothing if they are those of
    /// sRGB.
    fn colours(&self) -> Option<Colours<'static>> {
        if let Some((primaries, transfer)) = self.numbers() {
            let colours = Colours::Numbered(primaries, transfer);
            return ((primaries, transfer) != (1, 13)).then_some(colours);
        }
        let power = self.power.filter(|power| *power > 0 && !self.is_plain)?;
        let light = 100_000.0 / power as f32;
        let Some(points) = self.points else {
            return (power != 45455).then_some(Colours::Power(light, SRGB_POINTS));
        };
        let point = |at: usize| [0, 4].map(|next| long(points, at + next) as f32 / 100_000.0);
        Some(Colours::Power(
            light,
            [point(8), point(16), point(24), point(0)],
        ))
    }

    /// Returns how samples up to `most` are shown, or nothing if they are those
    /// of sRGB.
    fn shades(&self, most: u16) -> Option<Shades> {
        let profile = self.profile();
        let own = profile.and_then(|own| Shades::of_samples(Colours::Profile(&own), most));
        own.or_else(|| Shades::of_samples(self.colours()?, most))
    }
}

/// The places of red, green, blue and white of sRGB in the diagram of the CIE.
const SRGB_POINTS: [[f32; 2]; 4] = [[0.64, 0.33], [0.3, 0.6], [0.15, 0.06], [0.3127, 0.329]];

/// Where the parts of packed data are in a file.
type Pieces = Vec<Range<usize>>;

/// What is in a file.
struct File<'d> {
    /// What the start says.
    header: Header,
    /// What the colours are.
    meaning: Meaning<'d>,
    /// How the picture is turned, as EXIF numbers it.
    orientation: u8,
    /// How many frames there are and how often they are shown, if it moves.
    moves: Option<(u32, u32)>,
    /// Where the packed data of the picture is.
    packed: Pieces,
    /// The frames, and where their packed data is.
    frames: Vec<(Cell, Pieces)>,
    /// Whether the picture is the first frame, whose data is missing there.
    first_is_frame: bool,
    /// Whether the last frame ends.
    is_whole: bool,
}

/// Returns parts of a file as a whole.
fn join<'d>(data: &'d [u8], parts: &[Range<usize>]) -> Cow<'d, [u8]> {
    match parts {
        [only] => Cow::Borrowed(&data[only.clone()]),
        parts => {
            let parts = parts.iter().map(|part| &data[part.clone()]);
            Cow::Owned(parts.collect::<Vec<_>>().concat())
        }
    }
}

/// Reads a file, of one with several frames the first.
pub fn read(data: &[u8]) -> Result<Picture, Broken> {
    let file = File::read(data)?;
    if file.is_moving() {
        return file.reel().frame(data, 0);
    }
    if file.is_whole && file.packed.iter().all(Range::is_empty) {
        return Err(Broken("the pixels are empty"));
    }
    let header = &file.header;
    let shades = file.shades();
    let size = (header.width, header.height);
    Ok(Picture {
        bitmap: header.unpack(&join(data, &file.packed), size, shades.as_ref())?,
        orientation: file.orientation,
    })
}

/// Reports whether a file has its end.
pub fn is_whole(data: &[u8]) -> bool {
    File::read(data).is_ok_and(|file| file.is_whole)
}

/// Returns the size of the picture of a file, and how it is turned.
pub fn measure(data: &[u8]) -> Result<((u32, u32), u8), Broken> {
    let File {
        header,
        orientation,
        ..
    } = File::read(data)?;
    Ok(((header.width, header.height), orientation))
}

/// Finds the frames of a file, unless it does not move.
pub fn reel(data: &[u8]) -> Option<Reel> {
    let file = File::read(data).ok()?;
    file.is_moving().then(|| file.reel())
}

/// Reads the first picture of a file whose colours have 16 bits.
pub fn read_deep(data: &[u8], space: Space) -> Option<Deep> {
    if data.get(24) != Some(&16) {
        return None;
    }
    let file = File::read(data).ok()?;
    let (width, height) = (file.header.width, file.header.height);
    let count = u64::from(width) * u64::from(height);
    let is_deep = file.header.depth == 16 && matches!(file.header.color, 2 | 6);
    let is_whole =
        !file.is_moving() || file.first_is_frame && file.frames[0].0.area[2..] == [width, height];
    if !is_deep || !is_whole || file.orientation != 1 || count > MOST_DEEP_PIXELS {
        return None;
    }
    let numbers: Vec<f32> = (0..=u16::MAX)
        .map(|sample| video::nearest_half(f32::from(sample) / 65535.0))
        .collect();
    let mut made = Deep {
        width,
        height,
        pixels: vec![[0.0; 4]; count as usize],
    };
    let header = &file.header;
    let fill = |row: &[u8], places: Places<_>| header.unpack_deep_row(row, &numbers, places);
    let packed = join(data, &file.packed);
    header.unpack_rows(&packed, width, height, &mut made.pixels, fill);
    let profile = file.meaning.profile();
    let colours = profile.as_deref().map(Colours::Profile);
    made.finish(colours.or_else(|| file.meaning.colours()), space);
    Some(made)
}

/// Returns a file without what it says about its colours, or nothing if it says
/// nothing.
pub fn without_colours(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = data.get(..MARK.len())?.to_vec();
    let mut at = MARK.len();
    while at + 8 <= data.len() {
        let next = (at + 12).saturating_add(long(data, at) as usize);
        let part = &data[at..next.min(data.len())];
        if !matches!(&part[4..8], b"gAMA" | b"cHRM" | b"iCCP" | b"cICP") {
            out.extend_from_slice(part);
        }
        at = next;
    }
    (out.len() < data.len()).then_some(out)
}

/// Reads the pixels of frames.
struct Frames {
    /// What the start of the file says.
    header: Header,
    /// How samples are shown.
    shades: Option<Shades>,
    /// The size of the frames and where their packed data is.
    parts: Vec<((u32, u32), Pieces)>,
}

impl Film for Frames {
    fn part(&mut self, data: &[u8], at: usize) -> Result<Bitmap, Broken> {
        let (size, places) = &self.parts[at];
        self.header
            .unpack(&join(data, places), *size, self.shades.as_ref())
    }
}

/// What was found of a file so far.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// What comes before the pixels.
    Head,
    /// Some of the pixels.
    Pixels,
    /// More than those.
    Tail,
}

impl File<'_> {
    /// Reports whether frames are shown, not the picture: if there are several,
    /// or one that is not the picture.
    fn is_moving(&self) -> bool {
        let least = 1 + u32::from(self.first_is_frame);
        self.moves.is_some_and(|(count, _)| count >= least) && !self.frames.is_empty()
    }

    /// Returns how samples are shown, or nothing if they are those of sRGB. The
    /// colors of a palette are already changed.
    fn shades(&self) -> Option<Shades> {
        let is_deep = self.header.depth == 16;
        self.meaning.shades(if is_deep { u16::MAX } else { 255 })
    }

    /// Returns the frames.
    fn reel(self) -> Reel {
        let shades = self.shades();
        let (count, loops) = self.moves.unwrap_or_default();
        let size = (self.header.width, self.header.height);
        let mut packed = self.first_is_frame.then_some(self.packed);
        let frames = self.frames.into_iter().take(count as usize);
        let (cells, parts) = frames
            .map(|(cell, own)| {
                let [_, _, width, height] = cell.area;
                (cell, ((width, height), packed.take().unwrap_or(own)))
            })
            .unzip();
        let film = Frames {
            header: self.header,
            shades,
            parts,
        };
        let made = Reel::new(Box::new(film), cells, size, loops, self.orientation);
        made.cut(self.is_whole)
    }

    /// Finds the parts of a file.
    fn read(data: &[u8]) -> Result<File<'_>, Broken> {
        let mut header: Option<Header> = None;
        let mut meaning = Meaning::default();
        let mut orientation = 1;
        let mut moves = None;
        let mut packed = Vec::new();
        let mut frames: Vec<(Cell, Pieces)> = Vec::new();
        let mut first_is_frame = false;
        let mut number = Some(0);
        let mut stage = Stage::Head;
        let mut is_whole = false;
        let mut at = MARK.len();
        while at + 8 <= data.len() {
            let length = long(data, at) as usize;
            let kind = &data[at + 4..at + 8];
            let place = at + 8..(at + 8).saturating_add(length).min(data.len());
            let body = &data[place.clone()];
            let next = place.end + 4;
            let is_right = || {
                let sum = compress::crc32(0, &data[at + 4..place.end]);
                body.len() == length && next <= data.len() && long(data, place.end) == sum
            };
            let in_order = |own: Option<u32>| own.filter(|own| long(body, 0) == *own);
            if stage == Stage::Pixels && kind != b"IDAT" {
                stage = Stage::Tail;
            }
            match (kind, &mut header) {
                (b"IHDR", None) if body.len() >= 13 && is_right() => {
                    header = Some(Header::read(body)?);
                }
                (b"IDAT", Some(_)) => {
                    if stage != Stage::Tail {
                        stage = Stage::Pixels;
                        packed.push(place.clone());
                    }
                }
                (b"fcTL", Some(header)) => {
                    let is_early = stage == Stage::Head;
                    let cell = read_cell(body, header).filter(|_| is_right());
                    number = in_order(number).filter(|_| cell.is_some());
                    if let Some((own, cell)) = number.as_mut().zip(cell) {
                        *own += 1;
                        first_is_frame |= is_early && frames.is_empty();
                        frames.push((cell, Vec::new()));
                    }
                }
                (b"fdAT", Some(_)) => {
                    number = in_order(number);
                    if let Some((own, (_, places))) = number.as_mut().zip(frames.last_mut()) {
                        *own += 1;
                        places.push((place.start + 4).min(place.end)..place.end);
                    }
                }
                (b"IEND", _) => {
                    is_whole = true;
                    break;
                }
                (_, Some(header)) if stage == Stage::Head => match kind {
                    _ if !is_right() => {}
                    b"PLTE" => {
                        let colors = body.as_chunks::<3>().0.iter();
                        header.palette = colors.map(|&[r, g, b]| [r, g, b, 255]).collect();
                    }
                    b"tRNS" => header.read_clear(body),
                    b"cICP" => {
                        meaning.numbers = body.first_chunk();
                        if meaning.numbers.is_some_and(|own| own[2] != 0) {
                            return Err(Broken("the colours are not possible"));
                        }
                    }
                    b"iCCP" => meaning.profile = Some(body),
                    b"sRGB" => meaning.is_plain = true,
                    b"gAMA" => meaning.power = Some(long(body, 0)),
                    b"cHRM" => meaning.points = Some(body),
                    b"eXIf" => orientation = crate::jpeg::orientation(body).unwrap_or(1),
                    b"acTL" => moves = Some((long(body, 0), long(body, 4))),
                    [first, ..] if first.is_ascii_uppercase() => {
                        return Err(Broken("a part of the file is not known"));
                    }
                    _ => {}
                },
                (_, None) => break,
                _ => {}
            }
            at = next;
        }
        let mut header = header.ok_or(Broken("there is no header"))?;
        if packed.is_empty() {
            return Err(Broken("there are no pixels"));
        }
        let has_data =
            |(at, own): (usize, &(Cell, Pieces))| at == 0 && first_is_frame || !own.1.is_empty();
        let count = frames.iter().enumerate().take_while(|own| has_data(*own));
        let count = count.count();
        is_whole |= count < frames.len();
        frames.truncate(count);
        if header.color == 3
            && let Some(shades) = meaning.shades(255)
        {
            shade(&mut header.palette, &shades);
        }
        Ok(File {
            header,
            meaning,
            orientation,
            moves,
            packed,
            frames,
            first_is_frame,
            is_whole,
        })
    }
}

/// Reads what is said about a frame, unless it is not inside of the picture.
fn read_cell(body: &[u8], header: &Header) -> Option<Cell> {
    if body.len() < 26 {
        return None;
    }
    let [width, height, left, top] = [4, 8, 12, 16].map(|at| long(body, at));
    let fits = |start: u32, size: u32, whole: u32| {
        size > 0 && start.checked_add(size).is_some_and(|end| end <= whole)
    };
    let (over, under) = (short(body, 20), short(body, 22));
    let under = if under == 0 { 100 } else { under };
    let blends = body[25] == 1;
    let cell = Cell {
        area: [left, top, width, height],
        duration: u32::from(over) * 1000 / u32::from(under),
        leaves: match body[24] {
            1 => Leaves::Nothing,
            2 => Leaves::Before,
            _ => Leaves::All,
        },
        blends,
        is_solid: !blends,
    };
    let is_inside = fits(left, width, header.width) && fits(top, height, header.height);
    is_inside.then_some(cell)
}

/// Adds a part of a file.
fn write_part(out: &mut Vec<u8>, kind: [u8; 4], body: &[u8]) {
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    let from = out.len();
    out.extend_from_slice(&kind);
    out.extend_from_slice(body);
    let sum = compress::crc32(0, &out[from..]);
    out.extend_from_slice(&sum.to_be_bytes());
}

/// Writes a bitmap as a PNG file.
pub fn write_png(bitmap: &Bitmap) -> Vec<u8> {
    let is_opaque = bitmap.is_opaque();
    let unit = if is_opaque { 3 } else { 4 };
    let stride = bitmap.width as usize * unit;
    let mut packer = compress::Packer::default();
    let (mut before, mut row) = (vec![0; stride], Vec::with_capacity(stride));
    let (mut tried, mut raw) = (vec![0; stride], vec![0; stride + 1]);
    let mut same = vec![0; stride + 1];
    same[0] = 2;
    for y in 0..bitmap.height {
        if y > 0 && bitmap.row(y) == bitmap.row(y - 1) {
            packer.write(&same);
            continue;
        }
        row.clear();
        for pixel in bitmap.row(y) {
            row.extend_from_slice(&pixel[..unit]);
        }
        let mut best = u32::MAX;
        for filter in [0u8, 1, 2, 4] {
            let cost = wide(
                #[inline(always)]
                || {
                    filter_row(filter, &row, &before, unit, &mut tried);
                    let sizes = tried
                        .iter()
                        .map(|byte| u32::from((*byte as i8).unsigned_abs()));
                    sizes.sum::<u32>()
                },
            );
            if cost < best {
                best = cost;
                raw[0] = filter;
                raw[1..].copy_from_slice(&tried);
            }
        }
        packer.write(&raw);
        std::mem::swap(&mut before, &mut row);
    }
    let mut out = MARK.to_vec();
    let mut header = Vec::with_capacity(13);
    header.extend_from_slice(&bitmap.width.to_be_bytes());
    header.extend_from_slice(&bitmap.height.to_be_bytes());
    header.extend_from_slice(&[8, if is_opaque { 2 } else { 6 }, 0, 0, 0]);
    write_part(&mut out, *b"IHDR", &header);
    write_part(&mut out, *b"IDAT", &packer.finish());
    write_part(&mut out, *b"IEND", &[]);
    out
}

/// Applies a filter to a row.
#[inline(always)]
fn filter_row(filter: u8, row: &[u8], before: &[u8], unit: usize, out: &mut [u8]) {
    match filter {
        1 => {
            out[..unit].copy_from_slice(&row[..unit]);
            for ((place, own), left) in out[unit..].iter_mut().zip(&row[unit..]).zip(row) {
                *place = own.wrapping_sub(*left);
            }
        }
        2 => {
            for ((place, own), above) in out.iter_mut().zip(row).zip(before) {
                *place = own.wrapping_sub(*above);
            }
        }
        4 => {
            for at in 0..unit {
                out[at] = row[at].wrapping_sub(before[at]);
            }
            let near = row.iter().zip(&before[unit..]).zip(before);
            let places = out[unit..].iter_mut().zip(&row[unit..]);
            for ((place, own), ((left, above), corner)) in places.zip(near) {
                *place = own.wrapping_sub(paeth(*left, *above, *corner));
            }
        }
        _ => out.copy_from_slice(row),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes a file with pixels of 16 bits and some parts before them.
    fn file(width: u32, pixels: &[[u16; 4]], parts: &[([u8; 4], &[u8])]) -> Vec<u8> {
        let mut packer = compress::Packer::default();
        for row in pixels.chunks(width as usize) {
            packer.write(&[0]);
            let samples = row.as_flattened().iter();
            packer.write(
                &samples
                    .flat_map(|own| own.to_be_bytes())
                    .collect::<Vec<u8>>(),
            );
        }
        let mut header = width.to_be_bytes().to_vec();
        header.extend((pixels.len() as u32 / width).to_be_bytes());
        header.extend([16, 6, 0, 0, 0]);
        let mut out = MARK.to_vec();
        write_part(&mut out, *b"IHDR", &header);
        for (kind, body) in parts {
            write_part(&mut out, *kind, body);
        }
        write_part(&mut out, *b"IDAT", &packer.finish());
        write_part(&mut out, *b"IEND", &[]);
        out
    }

    /// Reports whether numbers are as near to others as Chrome's are.
    fn are_near(own: [f32; 4], other: [f32; 4]) -> bool {
        own.iter()
            .zip(other)
            .all(|(own, other)| (own - other).abs() < 0.002)
    }

    /// The bits of samples survive, and alpha does not count in colours.
    #[test]
    fn keeps_16_bits() {
        let pixels = [[0, 64, 128, 65535], [192, 256, 65535, 32768]];
        let made = read_deep(&file(1, &pixels, &[]), Space::Srgb).unwrap();
        assert_eq!((made.width, made.height), (1, 2));
        for (own, given) in made.pixels.iter().zip(pixels) {
            assert!(are_near(*own, given.map(|own| f32::from(own) / 65535.0)));
        }
        assert!(made.pixels[0][1] > 0.0 && made.pixels[0][1] < 1.0 / 255.0);
    }

    /// Colours of Display P3 leave the range of sRGB, unless nothing is turned.
    #[test]
    fn turns_colours() {
        let numbers: ([u8; 4], &[u8]) = (*b"cICP", &[12, 13, 0, 1]);
        let data = file(1, &[[0, 65535, 0, 65535]], &[numbers]);
        let read = |space| read_deep(&data, space).unwrap().pixels[0];
        assert!(are_near(read(Space::Srgb), [-0.5118, 1.0183, -0.3107, 1.0]));
        assert!(are_near(read(Space::DisplayP3), [0.0, 1.0, 0.0, 1.0]));
        assert!(are_near(read(Space::Own), [0.0, 1.0, 0.0, 1.0]));
    }

    /// A cut file shows the rows it has, one without any data cannot be shown.
    #[test]
    fn reads_cut_files() {
        let row = [[0xffff, 0, 0, 0xffff]; 64];
        let data = file(64, &row.repeat(64), &[]);
        let body = compress::unzlib(&data[41..data.len() - 16], 1 << 20).unwrap();
        let stored = 40 * (1 + 64 * 8);
        let mut cut = data[..33].to_vec();
        let mut packed = vec![0x78, 1, 0];
        packed.extend((body.len() as u16).to_le_bytes());
        packed.extend((!(body.len() as u16)).to_le_bytes());
        packed.extend(&body[..stored]);
        write_part(&mut cut, *b"IDAT", &packed);
        let own = read(&cut).unwrap().bitmap;
        assert_eq!(
            (own.row(39)[63], own.row(40)[0]),
            ([255, 0, 0, 255], [0; 4])
        );
        let mut empty = data[..33].to_vec();
        write_part(&mut empty, *b"IDAT", &[]);
        write_part(&mut empty, *b"IEND", &[]);
        assert_eq!(measure(&empty), Ok(((64, 64), 1)));
        assert!(read(&empty).is_err());
    }

    /// Colours of 8 bits are turned to those of sRGB, and EXIF turns a picture.
    #[test]
    fn heeds_what_is_said() {
        let gamma: ([u8; 4], &[u8]) = (*b"gAMA", &100_000u32.to_be_bytes());
        let turn = b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0";
        let pixel = [[32896, 32896, 32896, 65535]];
        let own = read(&file(1, &pixel, &[gamma, (*b"eXIf", turn)])).unwrap();
        assert_eq!(own.orientation, 6);
        assert!(own.bitmap.pixels[0][0].abs_diff(188) < 2);
    }

    /// Files of 8 bits have nothing more to give.
    #[test]
    fn leaves_out_bytes() {
        let bitmap = Bitmap::new(2, 2, [1, 2, 3, 4]).unwrap();
        assert_eq!(read_deep(&write_png(&bitmap), Space::Srgb), None);
    }
}
