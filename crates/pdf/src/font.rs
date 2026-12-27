//! Fonts that hold only the glyphs that are used, with outlines as `CFF`
//! describes them, and what text each stands for.

use crate::file::{File, number};
use ::font::{Face, Matrix, Outline, Point, Segment};
use paint::{Run, glyph_outline};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::Arc;

/// Glyphs of one font as one place of its axes, leaning and boldness.
pub(crate) struct Subset {
    /// Its number in the file.
    pub id: usize,
    /// The font.
    font: ::font::Font,
    /// How far glyphs lean.
    lean: f32,
    /// How much bolder they are.
    bold: f32,
    /// The glyphs that are used, with what they stand for. Their places are
    /// their numbers in the file; the first is empty.
    glyphs: Vec<(u16, Box<str>)>,
    /// The numbers of glyphs in the file.
    numbers: HashMap<(u16, Box<str>), u16>,
    /// The characters of glyphs, for runs that do not tell them.
    characters: Option<HashMap<u16, char>>,
}

/// The fonts of a file.
#[derive(Default)]
pub(crate) struct Fonts {
    /// The subsets in the order in which they were needed.
    pub subsets: Vec<Subset>,
    /// Their places by face, axes, lean and boldness.
    places: HashMap<(usize, Vec<u32>, u32, u32), usize>,
}

impl Fonts {
    /// Returns the place of the subset of a run, which is added if needed.
    pub(crate) fn of(&mut self, file: &mut File, run: &Run<'_>) -> usize {
        let places = run.font.places.iter().map(|place| place.to_bits());
        let key = (
            Arc::as_ptr(&run.font.face).addr(),
            places.collect(),
            run.lean.to_bits(),
            run.bold.to_bits(),
        );
        *self.places.entry(key).or_insert_with(|| {
            self.subsets.push(Subset {
                id: file.reserve(),
                font: run.font.clone(),
                lean: run.lean,
                bold: run.bold,
                glyphs: vec![(0, "".into())],
                numbers: HashMap::new(),
                characters: None,
            });
            self.subsets.len() - 1
        })
    }
}

/// Returns a character for each glyph of a face that has one.
fn characters(face: &Face) -> HashMap<u16, char> {
    let mut found = HashMap::new();
    let mut left = 100_000u32;
    face.ranges(|start, end| {
        for code in start..=end.min(start.saturating_add(left)) {
            left = left.saturating_sub(1);
            if let Some(c) = char::from_u32(code) {
                let glyph = face.glyph(c);
                if glyph != 0 {
                    found.entry(glyph).or_insert(c);
                }
            }
        }
    });
    found
}

impl Subset {
    /// Returns the number a glyph has in the file. `said` is what it stands
    /// for, or nothing if that has to be looked up.
    pub(crate) fn glyph(&mut self, glyph: u16, said: Option<&str>) -> u16 {
        let said: Box<str> = match said {
            Some(said) => said.into(),
            None => {
                let face = &self.font.face;
                let found = self.characters.get_or_insert_with(|| characters(face));
                found
                    .get(&glyph)
                    .map(|c| c.to_string().into())
                    .unwrap_or_default()
            }
        };
        let glyphs = &mut self.glyphs;
        *self.numbers.entry((glyph, said)).or_insert_with_key(|key| {
            glyphs.push(key.clone());
            u16::try_from(glyphs.len() - 1).unwrap_or(0)
        })
    }

    /// Returns how wide a glyph is in thousandths of the size.
    pub(crate) fn width(&self, glyph: u16) -> f32 {
        let face = &self.font.face;
        (face.width(glyph, &self.font.places) * 1000.0 / face.units).round()
    }

    /// Returns the outline of a glyph in units of the font, from the base line
    /// up.
    fn outline(&self, glyph: u16) -> Outline {
        let units = self.font.face.units;
        let run = Run {
            font: &self.font,
            size: units,
            lean: self.lean,
            bold: self.bold,
            glyphs: &[],
            text: &[],
        };
        let mut outline = glyph_outline(&run, glyph);
        outline.transform(&Matrix {
            yy: -1.0,
            ..Matrix::IDENTITY
        });
        outline
    }

    /// Writes the font with all that belongs to it.
    pub(crate) fn write(&self, file: &mut File, tag: usize) {
        let face = &self.font.face;
        let mut letters = String::new();
        let mut rest = tag;
        for _ in 0..6 {
            letters.push(char::from(b'A' + (rest % 26) as u8));
            rest /= 26;
        }
        let own = face.text(6).unwrap_or_default();
        let own: String = own
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
            .take(48)
            .collect();
        let name = format!("{letters}+{own}");
        let mut widths = String::new();
        let mut charstrings = Vec::with_capacity(self.glyphs.len());
        let (mut low, mut high) = (Point::default(), Point::default());
        for (place, (glyph, _)) in self.glyphs.iter().enumerate() {
            let width = if place == 0 { 0.0 } else { self.width(*glyph) };
            number(&mut widths, width);
            let outline = if place == 0 {
                Outline::default()
            } else {
                self.outline(*glyph)
            };
            if let Some((from, to)) = outline.bounds() {
                low = Point::new(low.x.min(from.x), low.y.min(from.y));
                high = Point::new(high.x.max(to.x), high.y.max(to.y));
            }
            charstrings.push(charstring(&outline, face.width(*glyph, &self.font.places)));
        }
        let bounds = [low.x, low.y, high.x, high.y];
        let program = cff(&charstrings, face.units, bounds);
        let program = file.add_packed("/Subtype /CIDFontType0C", &program);
        let scaled = bounds.map(|side| (side * 1000.0 / face.units).round());
        let metrics = face.metrics(&self.font.places);
        let thousandths = |value: f32| (value * 1000.0 / face.units).round();
        let descriptor = file.add(format!(
            "<< /Type /FontDescriptor /FontName /{name} /Flags 4 /FontBBox [{} {} {} {}] \
             /ItalicAngle 0 /Ascent {} /Descent {} /CapHeight {} /StemV 80 /FontFile3 {program} 0 R >>",
            scaled[0],
            scaled[1],
            scaled[2],
            scaled[3],
            thousandths(metrics.ascent),
            -thousandths(metrics.descent),
            thousandths(metrics.cap_height),
        ));
        let descendant = file.add(format!(
            "<< /Type /Font /Subtype /CIDFontType0 /BaseFont /{name} \
             /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> \
             /FontDescriptor {descriptor} 0 R /W [0 [{widths}]] >>"
        ));
        let map = file.add_packed("", self.unicode_map().as_bytes());
        file.set(
            self.id,
            format!(
                "<< /Type /Font /Subtype /Type0 /BaseFont /{name} /Encoding /Identity-H \
                 /DescendantFonts [{descendant} 0 R] /ToUnicode {map} 0 R >>"
            ),
        );
    }

    /// Returns the map from numbers of glyphs to the text they stand for.
    fn unicode_map(&self) -> String {
        let mut out = String::from(
            "/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n\
             /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
             /CMapName /Adobe-Identity-UCS def /CMapType 2 def\n\
             1 begincodespacerange <0000> <FFFF> endcodespacerange\n",
        );
        let entries: Vec<(usize, &str)> = self
            .glyphs
            .iter()
            .enumerate()
            .filter(|(_, (_, said))| !said.is_empty())
            .map(|(place, (_, said))| (place, &**said))
            .collect();
        for block in entries.chunks(100) {
            let _ = writeln!(out, "{} beginbfchar", block.len());
            for (place, said) in block {
                let _ = write!(out, "<{place:04X}> <");
                for unit in said.encode_utf16() {
                    let _ = write!(out, "{unit:04X}");
                }
                out.push_str(">\n");
            }
            out.push_str("endbfchar\n");
        }
        out.push_str("endcmap CMapName currentdict /CMap defineresource pop end end\n");
        out
    }
}

/// Writes a number of a glyph program.
fn operand(out: &mut Vec<u8>, value: f32) {
    let value = value.clamp(-32000.0, 32000.0);
    if value.fract() != 0.0 {
        out.push(255);
        out.extend(((value * 65536.0) as i32).to_be_bytes());
        return;
    }
    let whole = value as i32;
    match whole {
        -107..=107 => out.push((whole + 139) as u8),
        108..=1131 => {
            let own = whole - 108;
            out.extend([(own / 256 + 247) as u8, (own % 256) as u8]);
        }
        -1131..=-108 => {
            let own = -whole - 108;
            out.extend([(own / 256 + 251) as u8, (own % 256) as u8]);
        }
        _ => {
            out.push(28);
            out.extend((whole as i16).to_be_bytes());
        }
    }
}

/// Returns the program of a glyph with its width.
fn charstring(outline: &Outline, width: f32) -> Vec<u8> {
    let fine = |point: Point| {
        Point::new(
            (point.x * 64.0).round() / 64.0,
            (point.y * 64.0).round() / 64.0,
        )
    };
    let mut out = Vec::with_capacity(outline.segments.len() * 8 + 4);
    operand(&mut out, width.round());
    let mut pen = Point::default();
    let mut at = Point::default();
    let step = |out: &mut Vec<u8>, pen: &mut Point, to: Point| {
        let to = fine(to);
        operand(out, to.x - pen.x);
        operand(out, to.y - pen.y);
        *pen = to;
    };
    for segment in &outline.segments {
        match *segment {
            Segment::Move(to) => {
                step(&mut out, &mut pen, to);
                out.push(21);
                at = to;
            }
            Segment::Line(to) => {
                step(&mut out, &mut pen, to);
                out.push(5);
                at = to;
            }
            Segment::Quad(one, to) => {
                let toward = |from: Point| {
                    Point::new(
                        from.x + (one.x - from.x) * 2.0 / 3.0,
                        from.y + (one.y - from.y) * 2.0 / 3.0,
                    )
                };
                for point in [toward(at), toward(to), to] {
                    step(&mut out, &mut pen, point);
                }
                out.push(8);
                at = to;
            }
            Segment::Cubic(one, two, to) => {
                for point in [one, two, to] {
                    step(&mut out, &mut pen, point);
                }
                out.push(8);
                at = to;
            }
            Segment::Close => {}
        }
    }
    out.push(14);
    out
}

/// Returns a list of items with their places, as `CFF` writes it.
fn index(items: &[Vec<u8>]) -> Vec<u8> {
    let mut out = (items.len() as u16).to_be_bytes().to_vec();
    if items.is_empty() {
        return out;
    }
    out.push(4);
    let mut at = 1u32;
    out.extend(at.to_be_bytes());
    for item in items {
        at += item.len() as u32;
        out.extend(at.to_be_bytes());
    }
    items.iter().for_each(|item| out.extend(item));
    out
}

/// Writes a whole number of a dictionary in five bytes.
fn entry(out: &mut Vec<u8>, value: usize) {
    out.push(29);
    out.extend((value as i32).to_be_bytes());
}

/// Writes a number with a fraction of a dictionary.
fn real(out: &mut Vec<u8>, value: f32) {
    out.push(30);
    let text = value.to_string();
    let mut half = Vec::with_capacity(text.len() + 2);
    half.extend(text.bytes().map(|byte| match byte {
        b'.' => 0xa,
        b'-' => 0xe,
        digit => digit - b'0',
    }));
    half.push(0xf);
    if half.len() % 2 == 1 {
        half.push(0xf);
    }
    out.extend(half.chunks(2).map(|pair| pair[0] << 4 | pair[1]));
}

/// Returns a font keyed by numbers of glyphs with some programs of glyphs.
fn cff(charstrings: &[Vec<u8>], units: f32, bounds: [f32; 4]) -> Vec<u8> {
    let count = charstrings.len() as u16;
    let top = |places: [usize; 5]| {
        let [charset, select, strings, array, _] = places;
        let mut out = Vec::new();
        entry(&mut out, 391);
        entry(&mut out, 392);
        entry(&mut out, 0);
        out.extend([12, 30]);
        for value in [1.0 / units, 0.0, 0.0, 1.0 / units, 0.0, 0.0] {
            real(&mut out, value);
        }
        out.extend([12, 7]);
        for side in bounds {
            entry(&mut out, side as i32 as usize);
        }
        out.push(5);
        entry(&mut out, usize::from(count));
        out.extend([12, 34]);
        entry(&mut out, charset);
        out.push(15);
        entry(&mut out, strings);
        out.push(17);
        entry(&mut out, array);
        out.extend([12, 36]);
        entry(&mut out, select);
        out.extend([12, 37]);
        out
    };
    let mut head = vec![1, 0, 4, 4];
    head.extend(index(&[b"F".to_vec()]));
    let names = index(&[b"Adobe".to_vec(), b"Identity".to_vec()]);
    let after = head.len() + index(&[top([0; 5])]).len() + names.len() + 2;
    let mut charset = vec![0];
    if count > 1 {
        charset = vec![2, 0, 1];
        charset.extend((count - 2).to_be_bytes());
    }
    let mut select = vec![3, 0, 1, 0, 0, 0];
    select.extend(count.to_be_bytes());
    let strings = index(charstrings);
    let select_at = after + charset.len();
    let strings_at = select_at + select.len();
    let array_at = strings_at + strings.len();
    let font = |private_at: usize| {
        let mut own = Vec::new();
        entry(&mut own, 0);
        entry(&mut own, private_at);
        own.push(18);
        index(&[own])
    };
    let private_at = array_at + font(0).len();
    let mut out = head;
    out.extend(index(&[top([
        after, select_at, strings_at, array_at, private_at,
    ])]));
    out.extend(names);
    out.extend([0, 0]);
    out.extend(charset);
    out.extend(select);
    out.extend(strings);
    out.extend(font(private_at));
    out
}
