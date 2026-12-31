//! Fonts packed for the web, turned back into what they were made from.

use crate::read::{from, i16_at, index_at, offset_at, u8_at, u16_at, u32_at};

/// The largest font that is unpacked.
const LIMIT: usize = 128 << 20;

/// The tags the second version has numbers for.
const TAGS: &[u8; 252] = b"cmapheadhheahmtxmaxpnameOS/2postcvt fpgmglyflocaprepCFF VORGEBDTEBLCgasphdmxkernLTSHPCLTVDMXvheavmtxBASEGDEFGPOSGSUBEBSCJSTFMATHCBDTCBLCCOLRCPALSVG sbixacntavarbdatblocbslncvarfdscfeatfmtxfvargvarhstyjustlcarmortmorxopbdproptrakZapfSilfGlatGlocFeatSill";

/// A table of a font.
struct Table {
    /// Its tag.
    tag: [u8; 4],
    /// Its data.
    data: Vec<u8>,
}

/// Returns the plain font of data that can be packed. Nothing is returned if
/// it is broken.
pub fn unpack(data: Vec<u8>) -> Option<Vec<u8>> {
    match data.get(..4)? {
        b"wOFF" => unpack_first(&data),
        b"wOF2" => unpack_second(&data),
        _ => Some(data),
    }
}

/// Puts tables together to a font.
fn assemble(kind: u32, mut tables: Vec<Table>) -> Vec<u8> {
    tables.sort_by_key(|table| table.tag);
    let head = 12 + tables.len() * 16;
    let total: usize = tables.iter().map(|table| table.data.len() + 3).sum();
    let mut made = Vec::with_capacity(head + total);
    made.extend(kind.to_be_bytes());
    made.extend((tables.len() as u16).to_be_bytes());
    made.extend([0; 6]);
    let mut offset = head;
    for table in &tables {
        made.extend(table.tag);
        made.extend([0; 4]);
        made.extend((offset as u32).to_be_bytes());
        made.extend((table.data.len() as u32).to_be_bytes());
        offset += table.data.len().next_multiple_of(4);
    }
    for table in &tables {
        made.extend(&table.data);
        made.resize(made.len().next_multiple_of(4), 0);
    }
    made
}

/// Unpacks a font of the first version.
fn unpack_first(data: &[u8]) -> Option<Vec<u8>> {
    let mut tables = Vec::new();
    let mut total = 0;
    for number in 0..index_at(data, 12) {
        let entry = data.get(44 + number * 20..64 + number * 20)?;
        let offset = offset_at(entry, 4);
        let packed = offset_at(entry, 8);
        let length = offset_at(entry, 12);
        total += length;
        let bytes = data.get(offset..offset.checked_add(packed)?)?;
        if packed > length || total > LIMIT {
            return None;
        }
        let bytes = if packed < length {
            compress::unzlib(bytes, length).ok()?
        } else {
            bytes.to_vec()
        };
        if bytes.len() != length {
            return None;
        }
        tables.push(Table {
            tag: u32_at(entry, 0).to_be_bytes(),
            data: bytes,
        });
    }
    Some(assemble(u32_at(data, 4), tables))
}

/// Data that is read from its start to its end.
#[derive(Clone, Copy)]
struct Stream<'a> {
    /// The data.
    data: &'a [u8],
    /// Where it is read next.
    at: usize,
}

impl<'a> Stream<'a> {
    /// Returns a stream of data.
    fn new(data: &'a [u8]) -> Stream<'a> {
        Stream { data, at: 0 }
    }

    /// Reads a byte.
    fn byte(&mut self) -> Option<u8> {
        self.at += 1;
        self.data.get(self.at - 1).copied()
    }

    /// Reads bytes.
    fn bytes(&mut self, count: usize) -> Option<&'a [u8]> {
        let start = self.at;
        self.at = start.checked_add(count)?;
        self.data.get(start..self.at)
    }

    /// Reads a 16-bit number.
    fn word(&mut self) -> Option<u16> {
        self.bytes(2).map(|bytes| u16_at(bytes, 0))
    }

    /// Reads a number of one to three bytes.
    fn short(&mut self) -> Option<usize> {
        Some(match self.byte()? {
            253 => usize::from(self.word()?),
            254 => usize::from(self.byte()?) + 506,
            255 => usize::from(self.byte()?) + 253,
            byte => usize::from(byte),
        })
    }

    /// Reads a number of one to five bytes with seven bits each. A number
    /// that starts with zeros or does not fit 32 bits is not one.
    fn long(&mut self) -> Option<usize> {
        let mut value = 0_u32;
        for place in 0..5 {
            let byte = self.byte()?;
            if place == 0 && byte == 0x80 {
                return None;
            }
            value = value.checked_mul(128)? | u32::from(byte & 0x7f);
            if byte & 0x80 == 0 {
                return Some(value as usize);
            }
        }
        None
    }
}

/// What the head of a font of the second version tells of a table.
struct Entry {
    /// Its tag.
    tag: [u8; 4],
    /// Whether its data was changed to pack better.
    is_changed: bool,
    /// How long its packed data is.
    length: usize,
    /// Where its data starts.
    start: usize,
    /// How long the table says it is when it is not packed.
    whole: usize,
}

/// Reports whether the parts of a file of the second version follow each
/// other as they must: the packed tables, which end at `end`, then what tells
/// about the font and then private data, each at a multiple of four bytes,
/// with nothing else than the bytes up to such a multiple between them or
/// after the last.
fn is_laid_out(data: &[u8], end: usize) -> bool {
    let mut end = end;
    for (offset, length) in [(28, 32), (40, 44)] {
        let (at, length) = (offset_at(data, offset), offset_at(data, length));
        if at == 0 && length == 0 {
            continue;
        }
        if Some(at) != end.checked_next_multiple_of(4) {
            return false;
        }
        let Some(next) = at.checked_add(length) else {
            return false;
        };
        end = next;
    }
    data.len() >= end && Some(data.len()) <= end.checked_next_multiple_of(4)
}

/// Unpacks a font of the second version. Of a collection, the first font is
/// taken.
fn unpack_second(data: &[u8]) -> Option<Vec<u8>> {
    if offset_at(data, 8) != data.len() {
        return None;
    }
    let mut kind = u32_at(data, 4);
    let mut stream = Stream::new(data);
    stream.at = 48;
    let mut entries = Vec::new();
    let mut start = 0;
    for _ in 0..u16_at(data, 12) {
        let flags = stream.byte()?;
        let tag = if flags & 63 == 63 {
            stream.bytes(4)?
        } else {
            let at = usize::from(flags & 63) * 4;
            &TAGS[at..at + 4]
        };
        let tag: [u8; 4] = tag.try_into().ok()?;
        let is_changed = match (&tag, flags >> 6) {
            (b"glyf" | b"loca", 0) | (b"hmtx", 1) => true,
            (b"glyf" | b"loca", 3) | (_, 0) => false,
            _ => return None,
        };
        let whole = stream.long()?;
        let length = if is_changed { stream.long()? } else { whole };
        entries.push(Entry {
            tag,
            is_changed,
            length,
            whole,
            start,
        });
        start = start.checked_add(length)?;
    }
    if start > LIMIT {
        return None;
    }
    if kind == u32::from_be_bytes(*b"ttcf") {
        stream.at += 4;
        let count = stream.short()?;
        let mut own = None;
        for _ in 0..count {
            let tables = stream.short()?;
            let flavor = stream.bytes(4)?;
            let numbers: Option<Vec<usize>> = (0..tables).map(|_| stream.short()).collect();
            let numbers = numbers?;
            let place = |tag: &[u8; 4]| {
                numbers
                    .iter()
                    .copied()
                    .find(|at| entries.get(*at).is_some_and(|entry| entry.tag == *tag))
            };
            if place(b"glyf").map(|at| at + 1) != place(b"loca") {
                return None;
            }
            own = own.or(Some((u32_at(flavor, 0), numbers)));
        }
        let (flavor, numbers) = own?;
        kind = flavor;
        let mut number = 0;
        entries.retain(|_| {
            number += 1;
            numbers.contains(&(number - 1))
        });
    }
    let packed = stream.bytes(offset_at(data, 20))?;
    if !is_laid_out(data, stream.at) {
        return None;
    }
    let whole = compress::brotli(packed, start).ok()?;
    if whole.len() != start {
        return None;
    }
    let find = |tag: &[u8; 4]| {
        let entry = entries.iter().find(|entry| entry.tag == *tag)?;
        let data = whole.get(entry.start..entry.start + entry.length)?;
        Some((entry, data))
    };
    let is_packed = |tag: &[u8; 4]| find(tag).map(|(entry, _)| entry.is_changed);
    if is_packed(b"glyf") != is_packed(b"loca") {
        return None;
    }
    if let (Some((glyf, outlines)), Some((loca, _))) = (find(b"glyf"), find(b"loca"))
        && glyf.is_changed
    {
        let size = if u16_at(outlines, 6) == 0 { 2 } else { 4 };
        if loca.length != 0 || loca.whole != (index_at(outlines, 4) + 1) * size {
            return None;
        }
    }
    let mut tables = Vec::new();
    let mut lefts = Vec::new();
    for entry in &entries {
        let data = whole.get(entry.start..entry.start + entry.length)?;
        match &entry.tag {
            b"glyf" if entry.is_changed => {
                let made = Glyphs::read(data)?;
                tables.push(Table {
                    tag: *b"loca",
                    data: made.places,
                });
                tables.push(Table {
                    tag: entry.tag,
                    data: made.data,
                });
                lefts = made.lefts;
            }
            b"loca" if entry.is_changed => {}
            b"hmtx" if entry.is_changed => {}
            _ => tables.push(Table {
                tag: entry.tag,
                data: data.to_vec(),
            }),
        }
    }
    if let Some((entry, data)) = find(b"hmtx")
        && entry.is_changed
    {
        let count = index_at(find(b"hhea")?.1, 34);
        tables.push(Table {
            tag: *b"hmtx",
            data: widths(data, count, &lefts)?,
        });
    }
    if let Some((entry, _)) = find(b"glyf")
        && entry.is_changed
    {
        let head = tables.iter_mut().find(|table| table.tag == *b"head")?;
        head.data.get_mut(50..52)?.copy_from_slice(&[0, 1]);
    }
    Some(assemble(kind, tables))
}

/// Returns the table of widths from one that leaves out what outlines tell.
fn widths(data: &[u8], count: usize, lefts: &[i16]) -> Option<Vec<u8>> {
    let mut stream = Stream::new(data);
    let flags = stream.byte()?;
    if flags & !3 != 0 || flags == 0 {
        return None;
    }
    let count = count.min(lefts.len());
    let advances: Option<Vec<u16>> = (0..count).map(|_| stream.word()).collect();
    let mut read = |is_left_out: bool, range: std::ops::Range<usize>| -> Option<Vec<i16>> {
        if is_left_out {
            return Some(lefts[range].to_vec());
        }
        range
            .map(|_| stream.word().map(|word| word as i16))
            .collect()
    };
    let own = read(flags & 1 != 0, 0..count)?;
    let rest = read(flags & 2 != 0, count..lefts.len())?;
    let mut made = Vec::with_capacity(count * 4 + rest.len() * 2);
    for (advance, left) in advances?.iter().zip(own) {
        made.extend(advance.to_be_bytes());
        made.extend(left.to_be_bytes());
    }
    for left in rest {
        made.extend(left.to_be_bytes());
    }
    Some(made)
}

/// The outlines of a font of the second version.
#[derive(Default)]
struct Glyphs {
    /// The table `glyf`.
    data: Vec<u8>,
    /// The table `loca`.
    places: Vec<u8>,
    /// The leftmost coordinate of each glyph.
    lefts: Vec<i16>,
}

impl Glyphs {
    /// Reads outlines that were changed to pack better.
    fn read(data: &[u8]) -> Option<Glyphs> {
        let count = index_at(data, 4);
        let mut start = 36_usize;
        let mut streams = [Stream::new(&[]); 7];
        for (number, stream) in streams.iter_mut().enumerate() {
            let length = offset_at(data, 8 + number * 4);
            *stream = Stream::new(data.get(start..start.checked_add(length)?)?);
            start += length;
        }
        let [
            mut shapes,
            mut points,
            mut flags,
            mut coordinates,
            mut parts,
            mut boxes,
            mut programs,
        ] = streams;
        let bitmap = boxes.bytes(count.div_ceil(32) * 4)?;
        let mut made = Glyphs::default();
        for glyph in 0..count {
            made.places.extend((made.data.len() as u32).to_be_bytes());
            let number = shapes.word()? as i16;
            let has_box = bitmap[glyph / 8] >> (7 - glyph % 8) & 1 != 0;
            if number == 0 {
                if has_box {
                    return None;
                }
                made.lefts.push(0);
                continue;
            }
            let told = if has_box { Some(boxes.bytes(8)?) } else { None };
            let at = made.data.len();
            made.data.extend(number.to_be_bytes());
            if number < 0 {
                made.data.extend(told?);
                let start = parts.at;
                let mut has_program = false;
                loop {
                    let kind = parts.word()?;
                    has_program |= kind & 0x100 != 0;
                    let size = 2
                        + if kind & 1 != 0 { 4 } else { 2 }
                        + match kind & 0xc8 {
                            8 => 2,
                            0x40 => 4,
                            0x80 => 8,
                            _ => 0,
                        };
                    parts.bytes(size)?;
                    if kind & 0x20 == 0 {
                        break;
                    }
                }
                made.data.extend(&parts.data[start..parts.at]);
                if has_program {
                    let length = coordinates.short()?;
                    made.data.extend((length as u16).to_be_bytes());
                    made.data.extend(programs.bytes(length)?);
                }
            } else {
                made.data.extend([0; 8]);
                let mut total = 0;
                for _ in 0..number {
                    total += points.short()?;
                    made.data
                        .extend((total.checked_sub(1)? as u16).to_be_bytes());
                }
                let path = read_points(&mut flags, &mut coordinates, total)?;
                let length = coordinates.short()?;
                made.data.extend((length as u16).to_be_bytes());
                made.data.extend(programs.bytes(length)?);
                made.write_points(&path);
                let sides = match told {
                    Some(told) => told.try_into().ok()?,
                    None => bounds(&path),
                };
                made.data[at + 2..at + 10].copy_from_slice(&sides);
            }
            made.lefts.push(i16_at(&made.data, at + 2));
            made.data.resize(made.data.len().next_multiple_of(4), 0);
        }
        made.places.extend((made.data.len() as u32).to_be_bytes());
        Some(made)
    }

    /// Writes the points of a glyph.
    fn write_points(&mut self, path: &[(i32, i32, bool)]) {
        let mut last = (0, 0);
        let mut across = Vec::with_capacity(path.len() * 2);
        let mut up = Vec::with_capacity(path.len() * 2);
        for (x, y, is_on) in path {
            let mut flag = u8::from(*is_on);
            flag |= write_step(x - last.0, 2, 16, &mut across);
            flag |= write_step(y - last.1, 4, 32, &mut up);
            self.data.push(flag);
            last = (*x, *y);
        }
        self.data.extend(across);
        self.data.extend(up);
    }
}

/// Writes a step from one coordinate to the next. Returns its flags.
fn write_step(step: i32, short: u8, same: u8, to: &mut Vec<u8>) -> u8 {
    if step == 0 {
        return same;
    }
    if let Ok(byte) = u8::try_from(step.unsigned_abs()) {
        to.push(byte);
        return short | if step > 0 { same } else { 0 };
    }
    to.extend((step as i16).to_be_bytes());
    0
}

/// Returns the smallest and largest coordinates as they are written.
fn bounds(path: &[(i32, i32, bool)]) -> [u8; 8] {
    let across = || path.iter().map(|point| point.0);
    let up = || path.iter().map(|point| point.1);
    let sides = [across().min(), up().min(), across().max(), up().max()];
    let mut made = [0; 8];
    for (side, to) in sides.iter().zip(made.chunks_exact_mut(2)) {
        to.copy_from_slice(&(side.unwrap_or(0) as i16).to_be_bytes());
    }
    made
}

/// Reads the points of a glyph.
fn read_points(
    flags: &mut Stream,
    coordinates: &mut Stream,
    count: usize,
) -> Option<Vec<(i32, i32, bool)>> {
    let mut found = Vec::with_capacity(count.min(1 << 16));
    let (mut x, mut y) = (0_i32, 0_i32);
    for _ in 0..count {
        let flag = flags.byte()?;
        let kind = i32::from(flag & 0x7f);
        let size = match kind {
            0..84 => 1,
            84..120 => 2,
            120..124 => 3,
            _ => 4,
        };
        let bytes = coordinates.bytes(size)?;
        let byte = |at: usize| i32::from(u8_at(bytes, at));
        let signed = |bit: i32, value: i32| if kind >> bit & 1 != 0 { value } else { -value };
        let (across, up) = match kind {
            0..10 => (0, signed(0, ((kind & 14) << 7) + byte(0))),
            10..20 => (signed(0, (((kind - 10) & 14) << 7) + byte(0)), 0),
            20..84 => {
                let rest = kind - 20;
                (
                    signed(0, 1 + (rest & 0x30) + (byte(0) >> 4)),
                    signed(1, 1 + ((rest & 0x0c) << 2) + (byte(0) & 15)),
                )
            }
            84..120 => {
                let rest = kind - 84;
                (
                    signed(0, 1 + ((rest / 12) << 8) + byte(0)),
                    signed(1, 1 + (((rest % 12) >> 2) << 8) + byte(1)),
                )
            }
            120..124 => (
                signed(0, (byte(0) << 4) + (byte(1) >> 4)),
                signed(1, ((byte(1) & 15) << 8) + byte(2)),
            ),
            _ => (
                signed(0, (byte(0) << 8) + byte(1)),
                signed(1, (byte(2) << 8) + byte(3)),
            ),
        };
        x = x.wrapping_add(across);
        y = y.wrapping_add(up);
        found.push((x, y, flag & 0x80 == 0));
    }
    Some(found)
}

/// Reports whether data can be a font.
pub fn is_font(data: &[u8]) -> bool {
    let kind = from(data, 0).get(..4);
    matches!(
        kind,
        Some(b"wOFF" | b"wOF2" | b"OTTO" | b"true" | b"ttcf" | [0, 1, 0, 0])
    )
}
