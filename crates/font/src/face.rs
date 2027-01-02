//! A font of a file with its tables.

use crate::cff::Cff;
use crate::data::Data;
use crate::layout::Classes;
use crate::path::{Outline, Point, Segment};
use crate::read::{from, i16_at, index_at, linked, offset_at, u8_at, u16_at, u32_at};
use crate::variation::{self, Axis, Store};
use crate::{cff, glyf};
use std::ops::Range;
use std::sync::{Arc, OnceLock};

/// Declares the tables a font can have.
macro_rules! tables {
    ($($name:ident $tag:literal,)*) => {
        /// Where the tables of a font are in its data.
        #[derive(Clone, Debug, Default)]
        #[allow(missing_docs)]
        pub struct Tables { $(pub $name: Range<usize>,)* }

        impl Tables {
            /// Notes where a table is.
            fn set(&mut self, tag: &[u8; 4], place: Range<usize>) {
                match tag {
                    $($tag => self.$name = place,)*
                    _ => {}
                }
            }
        }

        impl Face {
            $(
                #[doc = concat!("Returns the table `", stringify!($name), "`, empty if there is none.")]
                #[inline]
                pub fn $name(&self) -> &[u8] {
                    &self.data[self.tables.$name.clone()]
                }
            )*
        }
    };
}

tables! {
    cmap b"cmap", head b"head", hhea b"hhea", hmtx b"hmtx", vhea b"vhea", vmtx b"vmtx",
    maxp b"maxp", os2 b"OS/2", post b"post", name b"name", glyf b"glyf", loca b"loca",
    cff b"CFF ", cff2 b"CFF2", gsub b"GSUB", gpos b"GPOS", gdef b"GDEF", kern b"kern",
    fvar b"fvar", avar b"avar", gvar b"gvar", hvar b"HVAR", vvar b"VVAR", mvar b"MVAR",
    colr b"COLR", cpal b"CPAL", cbdt b"CBDT", cblc b"CBLC", sbix b"sbix", svg b"SVG ",
    vorg b"VORG", math b"MATH", base b"BASE", stat b"STAT",
}

/// Sizes that hold for all glyphs, in units of the font.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Metrics {
    /// How far letters go up.
    pub ascent: f32,
    /// How far letters go down.
    pub descent: f32,
    /// The space between lines.
    pub line_gap: f32,
    /// The height of small letters.
    pub x_height: f32,
    /// The height of capitals.
    pub cap_height: f32,
    /// How far above the base line the middle of the underline is.
    pub underline_position: f32,
    /// How thick the underline is.
    pub underline_thickness: f32,
    /// How far above the base line the middle of the strike is.
    pub strike_position: f32,
    /// How thick the strike is.
    pub strike_thickness: f32,
}

/// A font of a file.
#[derive(Debug)]
pub struct Face {
    /// The data.
    data: Arc<Data>,
    /// Where its tables are.
    tables: Tables,
    /// Whether its letters are plain rectangles, once somebody asked.
    is_blocky: OnceLock<bool>,
    /// The glyphs of the characters of ASCII with their kinds, once somebody
    /// asked.
    plain: OnceLock<Box<[(u16, u8); 128]>>,
    /// How many units the size of the font is.
    pub units: f32,
    /// How many glyphs there are.
    pub glyphs: u16,
    /// How many glyphs have widths of their own.
    widths: usize,
    /// How many glyphs have heights of their own.
    heights: usize,
    /// Whether offsets of outlines are long.
    has_long_offsets: bool,
    /// Where the map of characters is in `cmap`, with its format.
    map: (usize, u16),
    /// Whether the map is one for symbols.
    is_symbol: bool,
    /// Where the map of variation sequences is in `cmap`.
    variants: Option<usize>,
    /// The axes it can change along.
    pub axes: Vec<Axis>,
    /// The parts of outlines made of cubic curves.
    outlines: Option<Cff>,
}

/// Why data is no font.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct NoFont;

/// Returns how many fonts a file has.
pub fn count(data: &[u8]) -> u32 {
    if data.starts_with(b"ttcf") {
        u32_at(data, 8)
    } else {
        1
    }
}

impl Face {
    /// Reads a font of a file by its number.
    ///
    /// # Errors
    ///
    /// Fails if the data is no font or lacks what every font must have.
    pub fn new(data: Arc<Data>, number: u32) -> Result<Face, NoFont> {
        let mut start = 0;
        if data.starts_with(b"ttcf") {
            if number >= u32_at(&data, 8) {
                return Err(NoFont);
            }
            start = offset_at(&data, 12 + number as usize * 4);
        }
        let kind = u32_at(&data, start);
        if ![0x0001_0000, 0x4f54_544f, 0x7472_7565].contains(&kind) {
            return Err(NoFont);
        }
        let mut tables = Tables::default();
        for table in 0..index_at(&data, start + 4) {
            let entry = from(&data, start + 12 + table * 16);
            let first = offset_at(entry, 8);
            let last = first.saturating_add(offset_at(entry, 12)).min(data.len());
            if first < last {
                tables.set(&u32_at(entry, 0).to_be_bytes(), first..last);
            }
        }
        let mut face = Face {
            is_blocky: OnceLock::new(),
            plain: OnceLock::new(),
            data,
            tables,
            units: 1000.0,
            glyphs: 0,
            widths: 0,
            heights: 0,
            has_long_offsets: false,
            map: (0, 0),
            is_symbol: false,
            variants: None,
            axes: Vec::new(),
            outlines: None,
        };
        let units = u16_at(face.head(), 18);
        if !(16..=16384).contains(&units) || face.maxp().is_empty() {
            return Err(NoFont);
        }
        face.units = f32::from(units);
        face.glyphs = u16_at(face.maxp(), 4);
        face.widths = index_at(face.hhea(), 34);
        face.heights = index_at(face.vhea(), 34);
        face.has_long_offsets = u16_at(face.head(), 50) != 0;
        face.axes = variation::axes(face.fvar());
        face.find_map();
        face.outlines = if !face.cff2().is_empty() {
            Cff::new_second(face.cff2())
        } else if !face.cff().is_empty() {
            Cff::new(face.cff())
        } else {
            None
        };
        Ok(face)
    }

    /// Returns a font without glyphs, for systems that have none.
    pub fn nothing() -> Face {
        Face {
            is_blocky: OnceLock::new(),
            plain: OnceLock::new(),
            data: Arc::new(Data::Owned(Vec::new())),
            tables: Tables::default(),
            units: 1000.0,
            glyphs: 0,
            widths: 0,
            heights: 0,
            has_long_offsets: false,
            map: (0, 0),
            is_symbol: false,
            variants: None,
            axes: Vec::new(),
            outlines: None,
        }
    }

    /// Finds the best map of characters.
    fn find_map(&mut self) {
        let mut best = 0;
        let mut found = (0, 0);
        let mut is_symbol = false;
        let mut variants = None;
        let cmap = self.cmap();
        for number in 0..index_at(cmap, 2) {
            let entry = from(cmap, 4 + number * 8);
            let (platform, encoding) = (u16_at(entry, 0), u16_at(entry, 2));
            let offset = offset_at(entry, 4);
            let format = u16_at(cmap, offset);
            if format == 14 {
                variants = Some(offset);
                continue;
            }
            let score = match (platform, encoding) {
                (3, 10) | (0, 4 | 6) => 5,
                (3, 1) | (0, 0..=3) => 4,
                (3, 0) => 3,
                (1, 0) => 2,
                _ => 1,
            };
            if score > best && matches!(format, 0 | 4 | 6 | 10 | 12 | 13) {
                best = score;
                found = (offset, format);
                is_symbol = (platform, encoding) == (3, 0);
            }
        }
        (self.map, self.is_symbol, self.variants) = (found, is_symbol, variants);
    }

    /// Returns the glyph of a character, or 0 if there is none.
    pub fn glyph(&self, c: char) -> u16 {
        match self.plain().get(c as usize) {
            Some((glyph, _)) => *glyph,
            None => self.find_glyph(c),
        }
    }

    /// Returns the glyph of each character of ASCII, or 0 if there is none,
    /// with its kind: 1 for letters, 2 for several in one, 3 for marks.
    #[inline]
    pub(crate) fn plain(&self) -> &[(u16, u8); 128] {
        self.plain.get_or_init(|| {
            let classes = Classes(self.gdef());
            let has_kinds = classes.has_kinds();
            Box::new(std::array::from_fn(|code| {
                let glyph = self.find_glyph(char::from(code as u8));
                let kind = if has_kinds {
                    classes.kind(glyph) as u8
                } else {
                    1
                };
                (glyph, kind)
            }))
        })
    }

    /// Looks for the glyph of a character. Returns 0 if there is none. A hyphen
    /// that keeps lines from ending looks like the usual one.
    fn find_glyph(&self, c: char) -> u16 {
        let code = u32::from(c);
        let found = self.look_up(code);
        if found == 0 && self.is_symbol && code < 0x100 {
            return self.look_up(0xf000 + code);
        }
        if found == 0 && c == '\u{2011}' {
            return self.look_up(0x2010);
        }
        found
    }

    /// Looks a code up in the map.
    fn look_up(&self, code: u32) -> u16 {
        let (offset, format) = self.map;
        let map = from(self.cmap(), offset);
        match format {
            0 if code < 256 => u16::from(u8_at(map, 6 + code as usize)),
            4 if code < 0x10000 => {
                let code = code as usize;
                let count = index_at(map, 6) / 2;
                let (mut low, mut high) = (0, count);
                while low < high {
                    let middle = usize::midpoint(low, high);
                    if index_at(map, 14 + middle * 2) < code {
                        low = middle + 1;
                    } else {
                        high = middle;
                    }
                }
                if low == count {
                    return 0;
                }
                let start = index_at(map, 16 + count * 2 + low * 2);
                if code < start {
                    return 0;
                }
                let delta = u16_at(map, 16 + count * 4 + low * 2);
                let place = 16 + count * 6 + low * 2;
                let range = index_at(map, place);
                if range == 0 {
                    return (code as u16).wrapping_add(delta);
                }
                let glyph = u16_at(map, place + range + (code - start) * 2);
                if glyph == 0 {
                    0
                } else {
                    glyph.wrapping_add(delta)
                }
            }
            6 => {
                let first = u32::from(u16_at(map, 6));
                let count = u32::from(u16_at(map, 8));
                if code < first || code >= first + count {
                    return 0;
                }
                u16_at(map, 10 + (code - first) as usize * 2)
            }
            10 => {
                let (first, count) = (u32_at(map, 12), u32_at(map, 16));
                if code < first || code - first >= count {
                    return 0;
                }
                u16_at(map, 20 + (code - first) as usize * 2)
            }
            12 | 13 => {
                let (mut low, mut high) = (0, offset_at(map, 12));
                while low < high {
                    let middle = usize::midpoint(low, high);
                    if u32_at(map, 16 + middle * 12 + 4) < code {
                        low = middle + 1;
                    } else {
                        high = middle;
                    }
                }
                let group = from(map, 16 + low * 12);
                let start = u32_at(group, 0);
                if low >= offset_at(map, 12) || code < start {
                    return 0;
                }
                let glyph = u32_at(group, 8);
                if format == 12 {
                    (glyph + code - start) as u16
                } else {
                    glyph as u16
                }
            }
            _ => 0,
        }
    }

    /// Returns the glyph of a character with a variation selector after it, or
    /// nothing if the font does not know the two together.
    pub fn variant(&self, c: char, selector: char) -> Option<u16> {
        let map = from(self.cmap(), self.variants?);
        let count = offset_at(map, 6);
        let wide = |data: &[u8], at: usize| u32_at(data, at) >> 8;
        let place = (0..count).find(|at| wide(map, 10 + at * 11) == u32::from(selector))?;
        let entry = from(map, 10 + place * 11);
        let code = u32::from(c);
        let usual = offset_at(entry, 3);
        if usual != 0 {
            let table = from(map, usual);
            let is_usual = (0..offset_at(table, 0)).any(|at| {
                let start = wide(table, 4 + at * 4);
                let more = u32::from(u8_at(table, 7 + at * 4));
                (start..=start + more).contains(&code)
            });
            if is_usual {
                return Some(self.glyph(c));
            }
        }
        let special = offset_at(entry, 7);
        if special == 0 {
            return None;
        }
        let table = from(map, special);
        (0..offset_at(table, 0))
            .find(|at| wide(table, 4 + at * 5) == code)
            .map(|at| u16_at(table, 7 + at * 5))
    }

    /// Calls `found` with every range of characters that have glyphs.
    pub fn ranges(&self, mut found: impl FnMut(u32, u32)) {
        let (offset, format) = self.map;
        let map = from(self.cmap(), offset);
        let shift = if self.is_symbol { 0xf000 } else { 0 };
        match format {
            4 => {
                let count = index_at(map, 6) / 2;
                for at in 0..count {
                    let end = u32::from(u16_at(map, 14 + at * 2));
                    let start = u32::from(u16_at(map, 16 + count * 2 + at * 2));
                    if start <= end && start != 0xffff {
                        found(start.saturating_sub(shift), end.saturating_sub(shift));
                    }
                }
            }
            12 | 13 => {
                for at in 0..offset_at(map, 12).min(map.len() / 12) {
                    let group = from(map, 16 + at * 12);
                    if u32_at(group, 0) <= u32_at(group, 4) {
                        found(u32_at(group, 0), u32_at(group, 4).min(0x0010_ffff));
                    }
                }
            }
            _ => {
                for code in 0..256 {
                    if self.look_up(code) != 0 {
                        found(code, code);
                    }
                }
            }
        }
    }

    /// Returns how wide a glyph is.
    pub fn width(&self, glyph: u16, places: &[f32]) -> f32 {
        let hmtx = self.hmtx();
        if self.widths == 0 {
            return self.units;
        }
        let at = usize::from(glyph).min(self.widths - 1);
        let width = f32::from(u16_at(hmtx, at * 4));
        if places.is_empty() {
            return width;
        }
        width + self.side_delta(self.hvar(), glyph, places, (0, 1))
    }

    /// Returns how much the size of a glyph changes. `sides` are the points of
    /// its sides that tell if there is no table for sizes.
    fn side_delta(&self, table: &[u8], glyph: u16, places: &[f32], sides: (usize, usize)) -> f32 {
        if table.is_empty() {
            let Some(points) = glyf::side_points(self, glyph, places) else {
                return 0.0;
            };
            return points[sides.1].0 - points[sides.0].0;
        }
        let map = offset_at(table, 8);
        let map = (map != 0).then(|| from(table, map));
        let (outer, inner) = variation::mapped(map, glyph);
        Store(from(table, offset_at(table, 4))).delta(outer, inner, places)
    }

    /// Returns how far the outline of a glyph is from its left side.
    pub fn left(&self, glyph: u16) -> f32 {
        let at = usize::from(glyph);
        if at < self.widths {
            f32::from(i16_at(self.hmtx(), at * 4 + 2))
        } else {
            f32::from(i16_at(
                self.hmtx(),
                self.widths * 4 + (at - self.widths.min(at)) * 2,
            ))
        }
    }

    /// Returns how far above the base line of letters the line is that the
    /// font names `tag` for horizontal lines, such as `ideo`, the bottom of
    /// its ideographs, or `icft`, the top of their ink. It is in units of the
    /// font and comes from the `BASE` table, of the default script if that is
    /// listed and of the first one otherwise.
    pub fn baseline_mark(&self, tag: &[u8; 4]) -> Option<f32> {
        let base = self.base();
        let axis = linked(base, 4)?;
        let tags = linked(axis, 0)?;
        let tag = u32::from_be_bytes(*tag);
        let at = (0..index_at(tags, 0)).find(|at| u32_at(tags, 2 + at * 4) == tag)?;
        let scripts = linked(axis, 2)?;
        let wanted = u32::from_be_bytes(*b"DFLT");
        let script = (0..index_at(scripts, 0))
            .find(|number| u32_at(scripts, 2 + number * 6) == wanted)
            .unwrap_or(0);
        let script = linked(scripts, 2 + script * 6 + 4)?;
        let values = linked(script, 0)?;
        if at >= index_at(values, 2) {
            return None;
        }
        let coordinate = linked(values, 4 + at * 2)?;
        Some(f32::from(i16_at(coordinate, 2)))
    }

    /// Reports whether glyphs have sizes for vertical lines.
    pub fn has_heights(&self) -> bool {
        self.heights > 0
    }

    /// Returns how high a glyph is in vertical lines.
    pub fn height(&self, glyph: u16, places: &[f32]) -> f32 {
        if self.heights == 0 {
            let metrics = self.metrics(places);
            return metrics.ascent + metrics.descent;
        }
        let at = usize::from(glyph).min(self.heights - 1);
        let height = f32::from(u16_at(self.vmtx(), at * 4));
        if places.is_empty() || self.vvar().is_empty() {
            return height;
        }
        height + self.side_delta(self.vvar(), glyph, places, (2, 3))
    }

    /// Returns how far above the base line a glyph starts in vertical lines.
    pub fn top(&self, glyph: u16, places: &[f32]) -> f32 {
        let vorg = self.vorg();
        if !vorg.is_empty() {
            let count = index_at(vorg, 6);
            let found = (0..count).find(|at| u16_at(vorg, 8 + at * 4) == glyph);
            return f32::from(match found {
                Some(at) => i16_at(vorg, 10 + at * 4),
                None => i16_at(vorg, 4),
            });
        }
        if self.heights > 0
            && let Some((_, high)) = self.outline(glyph, places).bounds()
        {
            let at = usize::from(glyph);
            let above = if at < self.heights {
                i16_at(self.vmtx(), at * 4 + 2)
            } else {
                i16_at(self.vmtx(), self.heights * 4 + (at - self.heights) * 2)
            };
            return high.y + f32::from(above);
        }
        self.metrics(places).ascent
    }

    /// Returns sizes that hold for all glyphs.
    pub fn metrics(&self, places: &[f32]) -> Metrics {
        let (hhea, os2, post) = (self.hhea(), self.os2(), self.post());
        let number = |table: &[u8], at: usize| f32::from(i16_at(table, at));
        let mut ascent = number(hhea, 4);
        let mut descent = -number(hhea, 6);
        let mut line_gap = number(hhea, 8);
        let uses_typo = !os2.is_empty() && u16_at(os2, 62) & 0x80 != 0;
        if uses_typo || ascent == 0.0 && descent == 0.0 && !os2.is_empty() {
            ascent = number(os2, 68);
            descent = -number(os2, 70);
            line_gap = number(os2, 72);
            if ascent == 0.0 && descent == 0.0 {
                ascent = f32::from(u16_at(os2, 74));
                descent = f32::from(u16_at(os2, 76));
            }
        }
        let has_heights = os2.len() >= 90 && u16_at(os2, 0) >= 2;
        let top_of = |c: char| {
            let glyph = self.glyph(c);
            let bounds = (glyph != 0).then(|| self.outline(glyph, places).bounds());
            bounds.flatten().map(|(_, high)| high.y)
        };
        let mut x_height = if has_heights { number(os2, 86) } else { 0.0 };
        if x_height <= 0.0 {
            x_height = top_of('x').unwrap_or(self.units * 0.5);
        }
        let mut cap_height = if has_heights { number(os2, 88) } else { 0.0 };
        if cap_height <= 0.0 {
            cap_height = top_of('H').unwrap_or(ascent);
        }
        let mut found = Metrics {
            ascent,
            descent,
            line_gap: line_gap.max(0.0),
            x_height,
            cap_height,
            underline_position: number(post, 8),
            underline_thickness: number(post, 10),
            strike_position: number(os2, 28),
            strike_thickness: number(os2, 26),
        };
        if found.underline_thickness <= 0.0 {
            found.underline_thickness = self.units / 20.0;
            found.underline_position = -self.units / 10.0;
        }
        if found.strike_thickness <= 0.0 {
            found.strike_thickness = found.underline_thickness;
            found.strike_position = found.x_height / 2.0;
        }
        self.vary_metrics(&mut found, places);
        found
    }

    /// Changes sizes the way `MVAR` tells.
    fn vary_metrics(&self, metrics: &mut Metrics, places: &[f32]) {
        let mvar = self.mvar();
        if places.is_empty() || mvar.is_empty() {
            return;
        }
        let store = Store(from(mvar, index_at(mvar, 10)));
        for at in 0..index_at(mvar, 8) {
            let entry = from(mvar, 12 + at * index_at(mvar, 6));
            let delta = store.delta(index_at(entry, 4), index_at(entry, 6), places);
            match &u32_at(entry, 0).to_be_bytes() {
                b"hasc" => metrics.ascent += delta,
                b"hdsc" => metrics.descent -= delta,
                b"hlgp" => metrics.line_gap += delta,
                b"xhgt" => metrics.x_height += delta,
                b"cpht" => metrics.cap_height += delta,
                b"undo" => metrics.underline_position += delta,
                b"unds" => metrics.underline_thickness += delta,
                b"stro" => metrics.strike_position += delta,
                b"strs" => metrics.strike_thickness += delta,
                _ => {}
            }
        }
    }

    /// Returns where the outline of a glyph is in `glyf`.
    pub(crate) fn glyph_data(&self, glyph: u16) -> &[u8] {
        if glyph >= self.glyphs {
            return &[];
        }
        let (loca, at) = (self.loca(), usize::from(glyph));
        let (start, end) = if self.has_long_offsets {
            (offset_at(loca, at * 4), offset_at(loca, at * 4 + 4))
        } else {
            (index_at(loca, at * 2) * 2, index_at(loca, at * 2 + 2) * 2)
        };
        let glyf = self.glyf();
        glyf.get(start..end.min(glyf.len())).unwrap_or(&[])
    }

    /// Reports whether letters are plain rectangles, as in fonts for tests. The
    /// edges of those belong on whole pixels.
    pub fn is_blocky(&self) -> bool {
        *self.is_blocky.get_or_init(|| {
            let outline = self.outline(self.glyph('X'), &[]);
            let mut last = None;
            let mut is_level = !outline.segments.is_empty() && outline.segments.len() <= 6;
            for segment in &outline.segments {
                let (Segment::Move(to) | Segment::Line(to)) = segment else {
                    is_level &= matches!(segment, Segment::Close);
                    continue;
                };
                let from: Point = last.replace(*to).unwrap_or(*to);
                is_level &= from.x == to.x || from.y == to.y;
            }
            is_level
        })
    }

    /// Returns the outline of a glyph.
    pub fn outline(&self, glyph: u16, places: &[f32]) -> Outline {
        if let Some(outlines) = &self.outlines {
            let table = if self.cff2().is_empty() {
                self.cff()
            } else {
                self.cff2()
            };
            return cff::outline(outlines, table, glyph, places);
        }
        glyf::outline(self, glyph, places)
    }

    /// Reports whether glyphs have outlines.
    pub fn has_outlines(&self) -> bool {
        self.outlines.is_some() || !self.glyf().is_empty()
    }

    /// Returns a name of the font by its number, that in English if there are
    /// several.
    pub fn text(&self, wanted: u16) -> Option<String> {
        let mut found = None;
        self.texts(wanted, |text, is_english| {
            if found.is_none() || is_english {
                found = Some(text);
            }
        });
        found
    }

    /// Calls `found` with every name that has a number and whether it is in
    /// English.
    pub fn texts(&self, wanted: u16, mut found: impl FnMut(String, bool)) {
        let name = self.name();
        let start = index_at(name, 4);
        for at in 0..index_at(name, 2) {
            let record = from(name, 6 + at * 12);
            if u16_at(record, 6) != wanted {
                continue;
            }
            let (platform, language) = (u16_at(record, 0), u16_at(record, 4));
            let first = start + index_at(record, 10);
            let Some(bytes) = name.get(first..first + index_at(record, 8)) else {
                continue;
            };
            let is_wide = platform == 0 || platform == 3;
            let text = if is_wide {
                let units = bytes.chunks_exact(2);
                let units = units.map(|unit| u16::from_be_bytes([unit[0], unit[1]]));
                char::decode_utf16(units)
                    .map(|c| c.unwrap_or('\u{fffd}'))
                    .collect()
            } else {
                bytes.iter().map(|byte| char::from(*byte)).collect()
            };
            let is_english = match platform {
                3 => language & 0x3ff == 9,
                1 => language == 0,
                _ => true,
            };
            found(text, is_english);
        }
    }

    /// Returns the weight, width and slant the font tells of itself.
    pub fn traits(&self) -> (u16, u16, bool) {
        let os2 = self.os2();
        let head = u16_at(self.head(), 44);
        let kind = u16_at(os2, 62);
        let weight = match u16_at(os2, 4) {
            0 if head & 1 != 0 => 700,
            0 => 400,
            weight @ 1..10 => weight * 100,
            weight => weight.min(1000),
        };
        let is_slanted = kind & 0x201 != 0 || head & 2 != 0;
        (weight, u16_at(os2, 6).clamp(1, 9), is_slanted)
    }

    /// Returns the width letters have on average, in units of the font.
    pub fn average_width(&self) -> f32 {
        let own = self.os2().get(2..4);
        own.map_or(0.0, |own| f32::from(i16::from_be_bytes([own[0], own[1]])))
    }

    /// Reports whether all letters have the same width.
    pub fn is_monospaced(&self) -> bool {
        u32_at(self.post(), 12) != 0
    }

    /// Returns all bytes.
    pub fn bytes(&self) -> &Arc<Data> {
        &self.data
    }
}
