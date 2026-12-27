//! Reading the commands of paths as SVG writes them.

use crate::path::add_ellipse;
use font::{Outline, Point, Segment};

/// Reads numbers and commands.
struct Reader<'a> {
    /// The text.
    text: &'a [u8],
    /// Where the next character is.
    at: usize,
}

impl Reader<'_> {
    /// Skips spaces and at most one comma.
    fn skip(&mut self, mut commas: usize) {
        while let Some(byte) = self.text.get(self.at) {
            match byte {
                b' ' | b'\t' | b'\n' | b'\r' | b'\x0c' => {}
                b',' if commas > 0 => commas -= 1,
                _ => return,
            }
            self.at += 1;
        }
    }

    /// Reads digits and returns how many there were.
    fn digits(&mut self) -> usize {
        let rest = &self.text[self.at..];
        let count = rest.iter().take_while(|byte| byte.is_ascii_digit()).count();
        self.at += count;
        count
    }

    /// Reads a number.
    fn number(&mut self) -> Option<f64> {
        let start = self.at;
        if matches!(self.text.get(self.at), Some(b'+' | b'-')) {
            self.at += 1;
        }
        let mut count = self.digits();
        if self.text.get(self.at) == Some(&b'.')
            && (count > 0 || self.text.get(self.at + 1).is_some_and(u8::is_ascii_digit))
        {
            self.at += 1;
            count += self.digits();
        }
        if count == 0 {
            self.at = start;
            return None;
        }
        if matches!(self.text.get(self.at), Some(b'e' | b'E')) {
            let mark = self.at;
            self.at += 1;
            if matches!(self.text.get(self.at), Some(b'+' | b'-')) {
                self.at += 1;
            }
            if self.digits() == 0 {
                self.at = mark;
            }
        }
        let text = std::str::from_utf8(&self.text[start..self.at]).ok()?;
        text.parse().ok().filter(|number: &f64| number.is_finite())
    }

    /// Reads the numbers of a command, where `flags` tells which are a single
    /// `0` or `1`.
    fn numbers<const COUNT: usize>(&mut self, flags: u8) -> Option<[f64; COUNT]> {
        let mut out = [0.0; COUNT];
        for (at, slot) in out.iter_mut().enumerate() {
            self.skip(usize::from(at > 0));
            if flags >> at & 1 != 0 {
                *slot = match self.text.get(self.at)? {
                    b'0' => 0.0,
                    b'1' => 1.0,
                    _ => return None,
                };
                self.at += 1;
            } else {
                *slot = self.number()?;
            }
        }
        Some(out)
    }
}

/// Where a path is while it is read.
struct Pen {
    /// What was read so far.
    outline: Outline,
    /// Where it is.
    at: (f64, f64),
    /// Where the shape started.
    start: (f64, f64),
    /// The last control point, with whether it is one of a cubic curve.
    control: Option<((f64, f64), bool)>,
}

/// Returns a point with less precision.
fn point((x, y): (f64, f64)) -> Point {
    Point::new(x as f32, y as f32)
}

impl Pen {
    /// Adds a line.
    fn line(&mut self, to: (f64, f64)) {
        self.outline.segments.push(Segment::Line(point(to)));
        self.at = to;
    }

    /// Returns the mirror image of the last control point.
    fn mirrored(&self, is_cubic: bool) -> (f64, f64) {
        match self.control {
            Some((control, kind)) if kind == is_cubic => {
                (2.0 * self.at.0 - control.0, 2.0 * self.at.1 - control.1)
            }
            _ => self.at,
        }
    }

    /// Adds a cubic curve.
    fn cubic(&mut self, one: (f64, f64), two: (f64, f64), to: (f64, f64)) {
        let made = Segment::Cubic(point(one), point(two), point(to));
        self.outline.segments.push(made);
        self.control = Some((two, true));
        self.at = to;
    }

    /// Adds a curve with one control point.
    fn quad(&mut self, one: (f64, f64), to: (f64, f64)) {
        self.outline
            .segments
            .push(Segment::Quad(point(one), point(to)));
        self.control = Some((one, false));
        self.at = to;
    }

    /// Adds a part of an ellipse up to a point.
    fn arc(
        &mut self,
        radii: (f64, f64),
        degrees: f64,
        is_large: bool,
        sweeps: bool,
        to: (f64, f64),
    ) {
        let (mut across, mut down) = (radii.0.abs(), radii.1.abs());
        if across == 0.0 || down == 0.0 || to == self.at {
            if to != self.at {
                self.line(to);
            }
            return;
        }
        let turn = degrees.to_radians();
        let (sin, cos) = turn.sin_cos();
        let half = ((self.at.0 - to.0) / 2.0, (self.at.1 - to.1) / 2.0);
        let own = (cos * half.0 + sin * half.1, cos * half.1 - sin * half.0);
        let size = (own.0 / across).powi(2) + (own.1 / down).powi(2);
        if size > 1.0 {
            across *= size.sqrt();
            down *= size.sqrt();
        }
        let below = (across * own.1).powi(2) + (down * own.0).powi(2);
        let above = ((across * down).powi(2) - below).max(0.0);
        let mut share = (above / below).sqrt();
        if is_large == sweeps {
            share = -share;
        }
        let middle = (
            share * across * own.1 / down,
            -share * down * own.0 / across,
        );
        let center = (
            cos * middle.0 - sin * middle.1 + f64::midpoint(self.at.0, to.0),
            sin * middle.0 + cos * middle.1 + f64::midpoint(self.at.1, to.1),
        );
        let start = ((own.1 - middle.1) / down).atan2((own.0 - middle.0) / across);
        let end = ((-own.1 - middle.1) / down).atan2((-own.0 - middle.0) / across);
        let mut sweep = end - start;
        if sweeps && sweep < 0.0 {
            sweep += std::f64::consts::TAU;
        } else if !sweeps && sweep > 0.0 {
            sweep -= std::f64::consts::TAU;
        }
        let radii = (across as f32, down as f32);
        add_ellipse(&mut self.outline, point(center), radii, turn, start, sweep);
        self.at = to;
    }
}

/// Reads a path. What is before a mistake is kept; the second value tells
/// whether there was none.
pub fn read_commands(text: &str) -> (Outline, bool) {
    let mut reader = Reader {
        text: text.as_bytes(),
        at: 0,
    };
    let mut pen = Pen {
        outline: Outline::default(),
        at: (0.0, 0.0),
        start: (0.0, 0.0),
        control: None,
    };
    let mut command = None;
    let mut is_closed = false;
    loop {
        reader.skip(usize::from(command.is_some()));
        let Some(byte) = reader.text.get(reader.at) else {
            return (pen.outline, true);
        };
        if byte.is_ascii_alphabetic() {
            command = Some(*byte);
            reader.at += 1;
        } else if matches!(command, None | Some(b'z' | b'Z')) {
            return (pen.outline, false);
        }
        let own = command.expect("it was just set");
        let is_move = matches!(own, b'M' | b'm');
        if pen.outline.segments.is_empty() && !is_move {
            return (pen.outline, false);
        }
        if is_closed && !is_move && !matches!(own, b'z' | b'Z') {
            pen.outline.segments.push(Segment::Move(point(pen.at)));
            is_closed = false;
        }
        let base = if own.is_ascii_lowercase() {
            pen.at
        } else {
            (0.0, 0.0)
        };
        let from = |x: f64, y: f64| (base.0 + x, base.1 + y);
        let before = pen.control.take();
        let done = match own.to_ascii_uppercase() {
            b'M' => reader.numbers::<2>(0).map(|[x, y]| {
                pen.at = from(x, y);
                pen.start = pen.at;
                pen.outline.segments.push(Segment::Move(point(pen.at)));
                command = Some(if own == b'm' { b'l' } else { b'L' });
                is_closed = false;
            }),
            b'L' => reader.numbers::<2>(0).map(|[x, y]| pen.line(from(x, y))),
            b'H' => reader
                .numbers::<1>(0)
                .map(|[x]| pen.line((base.0 + x, pen.at.1))),
            b'V' => reader
                .numbers::<1>(0)
                .map(|[y]| pen.line((pen.at.0, base.1 + y))),
            b'C' => reader.numbers::<6>(0).map(|[a, b, c, d, x, y]| {
                pen.cubic(from(a, b), from(c, d), from(x, y));
            }),
            b'S' => reader.numbers::<4>(0).map(|[c, d, x, y]| {
                pen.control = before;
                pen.cubic(pen.mirrored(true), from(c, d), from(x, y));
            }),
            b'Q' => reader
                .numbers::<4>(0)
                .map(|[a, b, x, y]| pen.quad(from(a, b), from(x, y))),
            b'T' => reader.numbers::<2>(0).map(|[x, y]| {
                pen.control = before;
                pen.quad(pen.mirrored(false), from(x, y));
            }),
            b'A' => reader.numbers::<7>(0b11000).map(|own| {
                let [across, down, degrees, large, sweeps, x, y] = own;
                let to = from(x, y);
                pen.arc((across, down), degrees, large != 0.0, sweeps != 0.0, to);
            }),
            b'Z' => {
                pen.outline.segments.push(Segment::Close);
                pen.at = pen.start;
                is_closed = true;
                Some(())
            }
            _ => None,
        };
        if done.is_none() {
            return (pen.outline, false);
        }
    }
}
