//! Outlines made of curves with two control points.

use crate::path::{Matrix, Outline, Point, Segment};
use crate::read::{from, i16_at, index_at, offset_at, u8_at, u16_at, u32_at};
use crate::variation::Store;
use std::ops::Range;

/// How deep procedures can call others.
const MOST_DEPTH: usize = 10;

/// A list of data in a table.
#[derive(Clone, Copy, Debug, Default)]
struct List {
    /// Where the offsets are.
    offsets: usize,
    /// How many there are.
    count: usize,
    /// How long each offset is.
    size: usize,
    /// Where the list ends.
    end: usize,
}

impl List {
    /// Reads a list. Counts are longer in the second version.
    fn new(table: &[u8], at: usize, is_second: bool) -> List {
        let (count, start) = if is_second {
            (offset_at(table, at), at + 4)
        } else {
            (index_at(table, at), at + 2)
        };
        if count == 0 {
            return List {
                end: start,
                ..List::default()
            };
        }
        let mut list = List {
            offsets: start + 1,
            count,
            size: usize::from(u8_at(table, start)),
            end: 0,
        };
        list.end = list.place(table, count);
        list
    }

    /// Returns where an item starts.
    fn place(&self, table: &[u8], number: usize) -> usize {
        let at = self.offsets + number * self.size;
        let bytes = 0..self.size;
        let offset = bytes.fold(0, |sum, byte| {
            sum << 8 | usize::from(u8_at(table, at + byte))
        });
        self.offsets + (self.count + 1) * self.size + offset - 1
    }

    /// Returns an item.
    fn get<'a>(&self, table: &'a [u8], number: usize) -> Option<&'a [u8]> {
        if number >= self.count {
            return None;
        }
        table.get(self.place(table, number)..self.place(table, number + 1))
    }
}

/// Numbers with the name of what they are for.
struct Dictionary(Vec<(u16, Vec<f32>)>);

impl Dictionary {
    /// Reads a dictionary.
    fn new(data: &[u8]) -> Dictionary {
        let mut found = Vec::new();
        let mut numbers = Vec::new();
        let mut at = 0;
        while at < data.len() {
            let byte = u8_at(data, at);
            at += 1;
            match byte {
                12 => {
                    found.push((
                        0xc00 | u16::from(u8_at(data, at)),
                        std::mem::take(&mut numbers),
                    ));
                    at += 1;
                }
                0..=27 if byte != 23 => {
                    found.push((u16::from(byte), std::mem::take(&mut numbers)));
                }
                23 => numbers.clear(),
                28 => {
                    numbers.push(f32::from(i16_at(data, at)));
                    at += 2;
                }
                29 => {
                    numbers.push(u32_at(data, at) as i32 as f32);
                    at += 4;
                }
                30 => numbers.push(decimal(data, &mut at)),
                32..=246 => numbers.push(f32::from(byte) - 139.0),
                247..=250 => {
                    let low = f32::from(u8_at(data, at));
                    numbers.push((f32::from(byte) - 247.0) * 256.0 + low + 108.0);
                    at += 1;
                }
                251..=254 => {
                    let low = f32::from(u8_at(data, at));
                    numbers.push(-(f32::from(byte) - 251.0) * 256.0 - low - 108.0);
                    at += 1;
                }
                _ => {}
            }
        }
        Dictionary(found)
    }

    /// Returns the numbers for something.
    fn get(&self, name: u16) -> Option<&[f32]> {
        let found = self.0.iter().find(|(known, _)| *known == name)?;
        Some(&found.1)
    }

    /// Returns a number for something as an offset.
    fn offset(&self, name: u16) -> Option<usize> {
        Some(*self.get(name)?.last()? as usize)
    }
}

/// Reads a number written with a digit in each half of a byte.
fn decimal(data: &[u8], at: &mut usize) -> f32 {
    let mut text = String::new();
    'all: while *at < data.len() {
        let byte = data[*at];
        *at += 1;
        for half in [byte >> 4, byte & 15] {
            match half {
                0..=9 => text.push(char::from(b'0' + half)),
                10 => text.push('.'),
                11 => text.push('E'),
                12 => text.push_str("E-"),
                14 => text.push('-'),
                _ => break 'all,
            }
        }
    }
    text.parse().unwrap_or(0.0)
}

/// What glyphs of one part of a font share.
#[derive(Clone, Debug, Default)]
struct Private {
    /// Procedures.
    procedures: List,
    /// The set of regions of changes.
    set: usize,
    /// The scale of outlines, if they have one of their own.
    matrix: Option<Matrix>,
}

/// The parts of a table of outlines.
#[derive(Clone, Debug)]
pub struct Cff {
    /// The programs of the glyphs.
    programs: List,
    /// Procedures all glyphs share.
    procedures: List,
    /// The parts of the font.
    parts: Vec<Private>,
    /// Where the map from glyphs to parts is.
    choice: Option<usize>,
    /// Where the changes of numbers are.
    store: Option<Range<usize>>,
    /// The names of the glyphs, for accented letters.
    names: usize,
}

/// Reads the scale of outlines, unless it is the usual one.
fn matrix_of(dictionary: &Dictionary) -> Option<Matrix> {
    let numbers = dictionary.get(0xc07)?;
    let [xx, yx, xy, yy, dx, dy] = *numbers else {
        return None;
    };
    Some(Matrix {
        xx,
        yx,
        xy,
        yy,
        dx,
        dy,
    })
}

/// Reads what the glyphs of one part of a font share.
fn private(table: &[u8], dictionary: &Dictionary) -> Private {
    let Some([size, start]) = dictionary.get(18) else {
        return Private::default();
    };
    let (size, start) = (*size as usize, *start as usize);
    let data = table.get(start..start.saturating_add(size)).unwrap_or(&[]);
    let own = Dictionary::new(data);
    let is_second = u8_at(table, 0) == 2;
    Private {
        procedures: own.offset(19).map_or_else(List::default, |offset| {
            List::new(table, start + offset, is_second)
        }),
        set: own.offset(22).unwrap_or(0),
        matrix: matrix_of(dictionary),
    }
}

impl Cff {
    /// Reads a table of the first version.
    pub fn new(table: &[u8]) -> Option<Cff> {
        let names = List::new(table, usize::from(u8_at(table, 2)), false);
        let tops = List::new(table, names.end, false);
        let texts = List::new(table, tops.end, false);
        let procedures = List::new(table, texts.end, false);
        let top = Dictionary::new(tops.get(table, 0)?);
        let programs = List::new(table, top.offset(17)?, false);
        let whole = matrix_of(&top);
        let mut parts = Vec::new();
        if let Some(offset) = top.offset(0xc24) {
            let list = List::new(table, offset, false);
            for number in 0..list.count {
                let own = Dictionary::new(list.get(table, number)?);
                let mut part = private(table, &own);
                part.matrix = match (whole, part.matrix) {
                    (Some(whole), Some(own)) => Some(whole.after(&own)),
                    (one, other) => one.or(other),
                };
                parts.push(part);
            }
        } else {
            parts.push(private(table, &top));
        }
        for part in &mut parts {
            part.matrix = part.matrix.filter(|matrix| {
                (matrix.xx - 0.001).abs() > 1e-6 || matrix.xy != 0.0 || matrix.yx != 0.0
            });
        }
        Some(Cff {
            programs,
            procedures,
            parts,
            choice: top.offset(0xc25),
            store: None,
            names: top.offset(15).unwrap_or(0),
        })
    }

    /// Reads a table of the second version.
    pub fn new_second(table: &[u8]) -> Option<Cff> {
        let start = usize::from(u8_at(table, 2));
        let size = index_at(table, 3);
        let top = Dictionary::new(table.get(start..start + size)?);
        let procedures = List::new(table, start + size, true);
        let programs = List::new(table, top.offset(17)?, true);
        let list = List::new(table, top.offset(0xc24)?, true);
        let mut parts = Vec::new();
        for number in 0..list.count {
            let own = Dictionary::new(list.get(table, number)?);
            let mut part = private(table, &own);
            part.matrix = None;
            parts.push(part);
        }
        Some(Cff {
            programs,
            procedures,
            parts,
            choice: top.offset(0xc25),
            store: top.offset(24).map(|offset| offset + 2..table.len()),
            names: 0,
        })
    }

    /// Returns the part of the font a glyph belongs to.
    fn part(&self, table: &[u8], glyph: u16) -> Option<&Private> {
        let Some(offset) = self.choice else {
            return self.parts.first();
        };
        let map = from(table, offset);
        let number = match u8_at(map, 0) {
            0 => usize::from(u8_at(map, 1 + usize::from(glyph))),
            3 => {
                let count = index_at(map, 1);
                let place = (0..count).rfind(|at| u16_at(map, 3 + at * 3) <= glyph)?;
                usize::from(u8_at(map, 5 + place * 3))
            }
            4 => {
                let count = offset_at(map, 1);
                let place = (0..count).rfind(|at| u32_at(map, 5 + at * 6) <= u32::from(glyph))?;
                index_at(map, 9 + place * 6)
            }
            _ => 0,
        };
        self.parts.get(number)
    }

    /// Finds the glyph with a number of the standard encoding.
    fn standard(&self, table: &[u8], code: usize) -> Option<u16> {
        let name = usize::from(*STANDARD.get(code)?);
        if self.names <= 2 {
            return u16::try_from(name).ok();
        }
        let list = from(table, self.names);
        let count = self.programs.count;
        if u8_at(list, 0) == 0 {
            let place = (1..count).find(|glyph| index_at(list, glyph * 2 - 1) == name)?;
            return u16::try_from(place).ok();
        }
        let is_wide = u8_at(list, 0) == 2;
        let (mut glyph, mut at) = (1, 1);
        while glyph < count && at < list.len() {
            let first = index_at(list, at);
            let more = if is_wide {
                index_at(list, at + 2)
            } else {
                usize::from(u8_at(list, at + 2))
            };
            if (first..=first + more).contains(&name) {
                return u16::try_from(glyph + name - first).ok();
            }
            glyph += more + 1;
            at += if is_wide { 4 } else { 3 };
        }
        None
    }
}

/// The numbers of the names of the letters in the standard encoding.
const STANDARD: [u8; 256] = {
    let mut table = [0; 256];
    let mut at = 32;
    while at < 127 {
        table[at] = at as u8 - 31;
        at += 1;
    }
    let mut at = 161;
    while at < 176 {
        table[at] = at as u8 - 65;
        at += 1;
    }
    let rest: [(usize, u8); 38] = [
        (177, 111),
        (178, 112),
        (179, 113),
        (180, 114),
        (182, 115),
        (183, 116),
        (184, 117),
        (185, 118),
        (186, 119),
        (187, 120),
        (188, 121),
        (189, 122),
        (191, 123),
        (193, 124),
        (194, 125),
        (195, 126),
        (196, 127),
        (197, 128),
        (198, 129),
        (199, 130),
        (200, 131),
        (202, 132),
        (203, 133),
        (205, 134),
        (206, 135),
        (207, 136),
        (208, 137),
        (225, 138),
        (227, 139),
        (232, 140),
        (233, 141),
        (234, 142),
        (235, 143),
        (241, 144),
        (245, 145),
        (248, 146),
        (249, 147),
        (250, 148),
    ];
    let mut at = 0;
    while at < rest.len() {
        table[rest[at].0] = rest[at].1;
        at += 1;
    }
    table[251] = 149;
    table
};

/// Runs the programs of glyphs.
struct Machine<'a> {
    /// The parts of the table.
    font: &'a Cff,
    /// The table.
    table: &'a [u8],
    /// What glyphs of the part of the font share.
    part: &'a Private,
    /// The numbers it works with.
    stack: Vec<f32>,
    /// Where the pen is.
    pen: Point,
    /// The outline.
    segments: Vec<Segment>,
    /// How many hints there are.
    hints: usize,
    /// Whether the width was read.
    has_width: bool,
    /// Whether a shape was started.
    is_open: bool,
    /// Numbers that are kept.
    kept: [f32; 32],
    /// How much of the change of each region applies.
    shares: Vec<f32>,
    /// The places of the axes.
    places: &'a [f32],
}

/// Returns the outline of a glyph.
pub fn outline(font: &Cff, table: &[u8], glyph: u16, places: &[f32]) -> Outline {
    let mut segments = Vec::new();
    if let Some(part) = font.part(table, glyph)
        && let Some(program) = font.programs.get(table, usize::from(glyph))
    {
        let mut machine = Machine {
            font,
            table,
            part,
            stack: Vec::with_capacity(48),
            pen: Point::default(),
            segments: Vec::new(),
            hints: 0,
            has_width: font.store.is_some() || u8_at(table, 0) == 2,
            is_open: false,
            kept: [0.0; 32],
            shares: Vec::new(),
            places,
        };
        machine.choose(part.set);
        machine.run(program, 0);
        machine.close();
        segments = machine.segments;
        if let Some(matrix) = part.matrix {
            let mut outline = Outline { segments };
            let units = 1000.0;
            let scale = Matrix {
                xx: units,
                yy: units,
                ..Matrix::IDENTITY
            };
            outline.transform(&scale.after(&matrix));
            return outline;
        }
    }
    Outline { segments }
}

impl Machine<'_> {
    /// Chooses the set of regions of changes.
    fn choose(&mut self, set: usize) {
        if let Some(store) = &self.font.store {
            let store = Store(self.table.get(store.clone()).unwrap_or(&[]));
            self.shares = store.shares(set, self.places);
        }
    }

    /// Ends a shape.
    fn close(&mut self) {
        if self.is_open {
            self.segments.push(Segment::Close);
            self.is_open = false;
        }
    }

    /// Starts a shape.
    fn go(&mut self, x: f32, y: f32) {
        self.close();
        self.pen = Point::new(self.pen.x + x, self.pen.y + y);
        self.segments.push(Segment::Move(self.pen));
        self.is_open = true;
    }

    /// Adds a line.
    fn line(&mut self, x: f32, y: f32) {
        self.pen = Point::new(self.pen.x + x, self.pen.y + y);
        self.segments.push(Segment::Line(self.pen));
    }

    /// Adds a curve given with steps from point to point.
    fn curve(&mut self, steps: [f32; 6]) {
        let one = Point::new(self.pen.x + steps[0], self.pen.y + steps[1]);
        let two = Point::new(one.x + steps[2], one.y + steps[3]);
        self.pen = Point::new(two.x + steps[4], two.y + steps[5]);
        self.segments.push(Segment::Cubic(one, two, self.pen));
    }

    /// Drops the width in front of the first numbers if there are more than
    /// `wanted`.
    fn skip_width(&mut self, has_more: bool) {
        if !self.has_width {
            self.has_width = true;
            if has_more && !self.stack.is_empty() {
                self.stack.remove(0);
            }
        }
    }

    /// Notes hints.
    fn hint(&mut self) {
        self.skip_width(self.stack.len() % 2 == 1);
        self.hints += self.stack.len() / 2;
        self.stack.clear();
    }

    /// Runs a procedure.
    fn call(&mut self, list: List, depth: usize) -> bool {
        let shift = match list.count {
            0..1240 => 107,
            1240..33900 => 1131,
            _ => 32768,
        };
        let number = self.stack.pop().unwrap_or(0.0) as i32 + shift;
        let table = self.table;
        let program = usize::try_from(number)
            .ok()
            .and_then(|number| list.get(table, number));
        match program {
            Some(program) if depth < MOST_DEPTH => self.run(program, depth + 1),
            _ => false,
        }
    }

    /// Runs a program. Reports whether the glyph goes on after it.
    fn run(&mut self, program: &[u8], depth: usize) -> bool {
        let mut at = 0;
        while at < program.len() {
            let byte = program[at];
            at += 1;
            match byte {
                28 => {
                    self.stack.push(f32::from(i16_at(program, at)));
                    at += 2;
                }
                32..=246 => self.stack.push(f32::from(byte) - 139.0),
                247..=250 => {
                    let low = f32::from(u8_at(program, at));
                    self.stack
                        .push((f32::from(byte) - 247.0) * 256.0 + low + 108.0);
                    at += 1;
                }
                251..=254 => {
                    let low = f32::from(u8_at(program, at));
                    self.stack
                        .push(-(f32::from(byte) - 251.0) * 256.0 - low - 108.0);
                    at += 1;
                }
                255 => {
                    self.stack.push(u32_at(program, at) as i32 as f32 / 65536.0);
                    at += 4;
                }
                1 | 3 | 18 | 23 => self.hint(),
                19 | 20 => {
                    self.hint();
                    at += self.hints.div_ceil(8);
                }
                10 => {
                    if !self.call(self.part.procedures, depth) {
                        return false;
                    }
                }
                29 => {
                    if !self.call(self.font.procedures, depth) {
                        return false;
                    }
                }
                11 => return true,
                14 => {
                    self.finish(depth);
                    return false;
                }
                12 => {
                    let operator = u8_at(program, at);
                    at += 1;
                    self.escaped(operator);
                }
                _ => self.operate(byte),
            }
            if self.stack.len() > 513 {
                return false;
            }
        }
        true
    }

    /// Ends the glyph, which can be a letter and its accent.
    fn finish(&mut self, depth: usize) {
        let count = self.stack.len();
        self.skip_width(count == 1 || count == 5);
        self.close();
        let [x, y, base, accent] = self.stack[..] else {
            return;
        };
        if depth >= MOST_DEPTH {
            return;
        }
        self.stack.clear();
        for (code, place) in [(base, Point::default()), (accent, Point::new(x, y))] {
            let glyph = self.font.standard(self.table, code as usize);
            let table = self.table;
            let program = glyph.and_then(|glyph| self.font.programs.get(table, usize::from(glyph)));
            if let Some(program) = program {
                self.pen = place;
                self.hints = 0;
                self.has_width = false;
                self.stack.clear();
                self.run(program, depth + 1);
                self.close();
            }
        }
    }

    /// Does what most operators ask for.
    fn operate(&mut self, operator: u8) {
        match operator {
            21 => {
                self.skip_width(self.stack.len() > 2);
                if let [x, y, ..] = self.stack[..] {
                    self.go(x, y);
                }
            }
            22 => {
                self.skip_width(self.stack.len() > 1);
                if let [x, ..] = self.stack[..] {
                    self.go(x, 0.0);
                }
            }
            4 => {
                self.skip_width(self.stack.len() > 1);
                if let [y, ..] = self.stack[..] {
                    self.go(0.0, y);
                }
            }
            15 => {
                let set = self.stack.pop().unwrap_or(0.0) as usize;
                self.choose(set);
                return;
            }
            16 => {
                self.blend();
                return;
            }
            _ => self.draw(operator),
        }
        self.stack.clear();
    }

    /// Adds the changes to numbers.
    fn blend(&mut self) {
        let count = self.stack.pop().unwrap_or(0.0) as usize;
        let regions = self.shares.len();
        let total = count * (regions + 1);
        let Some(start) = self.stack.len().checked_sub(total) else {
            return;
        };
        for number in 0..count {
            let deltas = start + count + number * regions;
            let sum: f32 = (0..regions)
                .map(|region| self.stack[deltas + region] * self.shares[region])
                .sum();
            self.stack[start + number] += sum;
        }
        self.stack.truncate(start + count);
    }

    /// Adds lines and curves.
    fn draw(&mut self, operator: u8) {
        let numbers = std::mem::take(&mut self.stack);
        let count = numbers.len();
        let curve = |at: usize| -> [f32; 6] { std::array::from_fn(|step| numbers[at + step]) };
        match operator {
            5 => {
                for pair in numbers.chunks_exact(2) {
                    self.line(pair[0], pair[1]);
                }
            }
            6 | 7 => {
                for (at, step) in numbers.iter().enumerate() {
                    if (at % 2 == 0) == (operator == 6) {
                        self.line(*step, 0.0);
                    } else {
                        self.line(0.0, *step);
                    }
                }
            }
            8 => {
                for at in (0..count / 6).map(|at| at * 6) {
                    self.curve(curve(at));
                }
            }
            24 => {
                let curves = count.saturating_sub(2) / 6;
                for at in 0..curves {
                    self.curve(curve(at * 6));
                }
                if let [x, y, ..] = numbers[curves * 6..] {
                    self.line(x, y);
                }
            }
            25 => {
                let lines = count.saturating_sub(6) / 2;
                for at in 0..lines {
                    self.line(numbers[at * 2], numbers[at * 2 + 1]);
                }
                if count >= lines * 2 + 6 {
                    self.curve(curve(lines * 2));
                }
            }
            26 | 27 => {
                let extra = count % 4;
                let mut aside = if extra == 1 { numbers[0] } else { 0.0 };
                for four in numbers[extra.min(count)..].chunks_exact(4) {
                    self.curve(if operator == 26 {
                        [aside, four[0], four[1], four[2], 0.0, four[3]]
                    } else {
                        [four[0], aside, four[1], four[2], four[3], 0.0]
                    });
                    aside = 0.0;
                }
            }
            30 | 31 => {
                let mut is_across = operator == 31;
                let curves = count / 4;
                for at in 0..curves {
                    let four = &numbers[at * 4..at * 4 + 4];
                    let is_last = at + 1 == curves && count % 4 == 1;
                    let rest = if is_last { numbers[count - 1] } else { 0.0 };
                    self.curve(if is_across {
                        [four[0], 0.0, four[1], four[2], rest, four[3]]
                    } else {
                        [0.0, four[0], four[1], four[2], four[3], rest]
                    });
                    is_across = !is_across;
                }
            }
            _ => {}
        }
        self.stack = numbers;
    }

    /// Does what operators with two bytes ask for.
    fn escaped(&mut self, operator: u8) {
        let numbers = &self.stack;
        match (operator, &numbers[..]) {
            (34, [a, b, c, d, e, f, g, ..]) => {
                let (one, two) = ([*a, 0.0, *b, *c, *d, 0.0], [*e, 0.0, *f, -*c, *g, 0.0]);
                self.curve(one);
                self.curve(two);
            }
            (35, [a, b, c, d, e, f, g, h, i, j, k, l, ..]) => {
                let (one, two) = ([*a, *b, *c, *d, *e, *f], [*g, *h, *i, *j, *k, *l]);
                self.curve(one);
                self.curve(two);
            }
            (36, [a, b, c, d, e, f, g, h, i, ..]) => {
                let (one, two) = (
                    [*a, *b, *c, *d, *e, 0.0],
                    [*f, 0.0, *g, *h, *i, -(b + d + h)],
                );
                self.curve(one);
                self.curve(two);
            }
            (37, [a, b, c, d, e, f, g, h, i, j, last, ..]) => {
                let across = a + c + e + g + i;
                let up = b + d + f + h + j;
                let (x, y) = if across.abs() > up.abs() {
                    (*last, -up)
                } else {
                    (-across, *last)
                };
                let (one, two) = ([*a, *b, *c, *d, *e, *f], [*g, *h, *i, *j, x, y]);
                self.curve(one);
                self.curve(two);
            }
            _ => {
                self.calculate(operator);
                return;
            }
        }
        self.stack.clear();
    }

    /// Does what operators for numbers ask for.
    fn calculate(&mut self, operator: u8) {
        let mut pop = || self.stack.pop().unwrap_or(0.0);
        let truth = |is_true: bool| if is_true { 1.0 } else { 0.0 };
        let result = match operator {
            3 => truth(pop() != 0.0 && pop() != 0.0),
            4 => truth(pop() != 0.0 || pop() != 0.0),
            5 => truth(pop() == 0.0),
            9 => pop().abs(),
            10 => pop() + pop(),
            11 => {
                let last = pop();
                pop() - last
            }
            12 => {
                let last = pop();
                pop() / last
            }
            14 => -pop(),
            15 => truth(pop() == pop()),
            18 => {
                pop();
                return;
            }
            20 => {
                let place = pop() as usize;
                let value = pop();
                if let Some(slot) = self.kept.get_mut(place) {
                    *slot = value;
                }
                return;
            }
            21 => {
                let place = pop() as usize;
                self.kept.get(place).copied().unwrap_or(0.0)
            }
            22 => {
                let (limit, value, other, one) = (pop(), pop(), pop(), pop());
                if value <= limit { one } else { other }
            }
            23 => 0.5,
            24 => pop() * pop(),
            26 => pop().sqrt(),
            27 => {
                let last = pop();
                self.stack.push(last);
                last
            }
            28 => {
                let (last, other) = (pop(), pop());
                self.stack.push(last);
                other
            }
            29 => {
                let back = pop().max(0.0) as usize;
                let place = self.stack.len().checked_sub(back + 1);
                place.map_or(0.0, |place| self.stack[place])
            }
            30 => {
                let (turns, count) = (pop() as i32, pop() as usize);
                if let Some(start) = self.stack.len().checked_sub(count)
                    && count > 0
                {
                    let turns = turns.rem_euclid(count as i32) as usize;
                    self.stack[start..].rotate_right(turns);
                }
                return;
            }
            _ => return,
        };
        self.stack.push(result);
    }
}
