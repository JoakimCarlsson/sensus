//! Floors, the rough shape of a spectrum, sections 6 and 7 of the Vorbis I
//! specification.

use super::bits::{Bits, width};
use super::book::Book;
use std::array::from_fn;
use std::f64::consts::PI;
use std::sync::LazyLock;

/// The most points a line has.
const POINTS: usize = 65;

/// How loud each step of a line is, section 10.1.
static LOUDNESS: LazyLock<[f32; 256]> =
    LazyLock::new(|| from_fn(|n| 10f64.powf((n as f64 - 255.0) * 140.0 / 256.0 / 20.0) as f32));

/// A floor.
pub enum Floor {
    /// The kind that is a filter.
    Filter(Filter),
    /// The kind that is a line.
    Line(Line),
}

impl Floor {
    /// Reads the setup of a floor for spectrums of these sizes. Gives nothing if
    /// it is broken.
    pub fn new(bits: &mut Bits, books: &[Book], sizes: [usize; 2]) -> Option<Self> {
        match bits.read(16)? {
            0 => Filter::new(bits, books, sizes).map(Floor::Filter),
            1 => Line::new(bits, books).map(Floor::Line),
            _ => None,
        }
    }

    /// Reads the floor of a packet and writes it to `curve`, whose length is one
    /// of the sizes, `long` tells which. Gives nothing if there is no sound.
    pub fn read(
        &self,
        bits: &mut Bits,
        books: &[Book],
        long: bool,
        curve: &mut [f32],
    ) -> Option<()> {
        match self {
            Floor::Filter(filter) => filter.read(bits, books, long, curve),
            Floor::Line(line) => line.read(bits, books, curve),
        }
    }
}

/// A floor that is the response of a filter.
pub struct Filter {
    /// How many factors the filter has.
    order: usize,
    /// How many bits the loudness has.
    amplitude_bits: u32,
    /// The loudest a floor can be, in decibels.
    loudest: f64,
    /// The codebooks for the factors.
    books: Vec<usize>,
    /// For both sizes, how many values in a row have the same place on the scale
    /// of hearing, and twice the cosine of that place.
    places: [Vec<(usize, f64)>; 2],
}

impl Filter {
    /// Reads the setup.
    fn new(bits: &mut Bits, all: &[Book], sizes: [usize; 2]) -> Option<Self> {
        let order = bits.index(8)?;
        let rate = f64::from(bits.read(16)?);
        let scale = f64::from(bits.read(16)?);
        let amplitude_bits = bits.read(6)?;
        let loudest = f64::from(bits.read(8)?);
        let count = bits.read(4)? + 1;
        let books: Vec<usize> = (0..count).map(|_| bits.index(8)).collect::<Option<_>>()?;
        let usable = |&book: &usize| all.get(book).is_some_and(Book::has_vectors);
        if order == 0 || rate == 0.0 || scale == 0.0 || amplitude_bits > 32 {
            return None;
        }
        let bark = |x: f64| {
            13.1 * (0.00074 * x).atan() + 2.24 * (0.000_000_018_5 * x * x).atan() + 0.0001 * x
        };
        let places = sizes.map(|size| {
            let mut places: Vec<(usize, f64)> = Vec::new();
            for n in 0..size {
                let place = bark(rate * n as f64 / (2 * size) as f64) * scale / bark(rate / 2.0);
                let place = 2.0 * (PI * place.floor().min(scale - 1.0) / scale).cos();
                match places.last_mut() {
                    Some((count, last)) if *last == place => *count += 1,
                    _ => places.push((1, place)),
                }
            }
            places
        });
        books.iter().all(usable).then_some(Filter {
            order,
            amplitude_bits,
            loudest,
            books,
            places,
        })
    }

    /// Reads the factors of a packet and works out the curve, section 6.2.
    fn read(&self, bits: &mut Bits, books: &[Book], long: bool, curve: &mut [f32]) -> Option<()> {
        let amplitude = bits.read(self.amplitude_bits)?;
        if amplitude == 0 {
            return None;
        }
        let book = &books[*self.books.get(bits.index(width(self.books.len()))?)?];
        let mut factors: Vec<f64> = Vec::with_capacity(self.order + book.dimensions);
        while factors.len() < self.order {
            let last = factors.last().copied().unwrap_or(0.0);
            let vector = book.vector(bits)?;
            factors.extend(vector.iter().map(|&value| f64::from(value) + last));
        }
        factors.truncate(self.order);
        for factor in &mut factors {
            *factor = 2.0 * factor.cos();
        }
        let most = ((1u64 << self.amplitude_bits) - 1) as f64;
        let amplitude = f64::from(amplitude) * self.loudest / most;
        let mut rest = curve;
        for &(count, place) in &self.places[usize::from(long)] {
            let (mut even, mut odd) = (0.5, 0.5);
            for pair in factors.chunks(2) {
                even *= pair[0] - place;
                if let Some(factor) = pair.get(1) {
                    odd *= factor - place;
                }
            }
            let power = if self.order % 2 == 1 {
                odd * odd * (4.0 - place * place) + even * even
            } else {
                odd * odd * (2.0 - place) + even * even * (2.0 + place)
            };
            let decibels = amplitude / power.sqrt() - self.loudest;
            let (now, later) = rest.split_at_mut(count);
            now.fill((0.115_129_25 * decibels).exp() as f32);
            rest = later;
        }
        Some(())
    }
}

/// How a group of points is stored.
struct Class {
    /// How many points there are.
    dimensions: usize,
    /// The logarithm of the number of codebooks to choose from.
    choices: u32,
    /// The codebook for the choice.
    chooser: usize,
    /// The codebooks for the points.
    books: Vec<Option<usize>>,
}

/// A point of a line.
struct Point {
    /// Its place in the spectrum.
    x: usize,
    /// The nearest points on both sides of those before in the list.
    sides: (usize, usize),
}

/// A floor that is a line through points.
pub struct Line {
    /// The class of each group of points.
    groups: Vec<usize>,
    /// The classes.
    classes: Vec<Class>,
    /// What heights are multiplied with.
    factor: usize,
    /// The points in the order they are stored in.
    points: Vec<Point>,
    /// The numbers of the points from low to high places.
    order: Vec<usize>,
}

impl Line {
    /// Reads the setup.
    fn new(bits: &mut Bits, books: &[Book]) -> Option<Self> {
        let count = bits.read(5)?;
        let groups: Vec<usize> = (0..count).map(|_| bits.index(4)).collect::<Option<_>>()?;
        let count = groups.iter().max().map_or(0, |most| most + 1);
        let known = |book: usize| (book < books.len()).then_some(book);
        let mut classes = Vec::new();
        for _ in 0..count {
            let dimensions = bits.index(3)? + 1;
            let choices = bits.read(2)?;
            let chooser = if choices > 0 {
                known(bits.index(8)?)?
            } else {
                0
            };
            let mut own = Vec::new();
            for _ in 0..1 << choices {
                own.push(match bits.index(8)? {
                    0 => None,
                    book => Some(known(book - 1)?),
                });
            }
            classes.push(Class {
                dimensions,
                choices,
                chooser,
                books: own,
            });
        }
        let factor = bits.index(2)? + 1;
        let size = bits.read(4)?;
        let mut places = vec![0, 1 << size];
        for &group in &groups {
            for _ in 0..classes[group].dimensions {
                places.push(bits.index(size)?);
            }
        }
        let mut order: Vec<usize> = (0..places.len()).collect();
        order.sort_by_key(|&n| places[n]);
        let twice = order.windows(2).any(|n| places[n[0]] == places[n[1]]);
        if places.len() > POINTS || twice {
            return None;
        }
        let points = places.iter().enumerate().map(|(n, &x)| {
            let before = 0..n;
            let low = before.clone().filter(|&n| places[n] < x);
            let high = before.filter(|&n| places[n] > x);
            Point {
                x,
                sides: (
                    low.max_by_key(|&n| places[n]).unwrap_or(0),
                    high.min_by_key(|&n| places[n]).unwrap_or(1),
                ),
            }
        });
        Some(Line {
            points: points.collect(),
            groups,
            classes,
            factor,
            order,
        })
    }

    /// Reads the heights of the points of a packet and draws the curve, section
    /// 7.2.
    fn read(&self, bits: &mut Bits, books: &[Book], curve: &mut [f32]) -> Option<()> {
        if !bits.flag()? {
            return None;
        }
        let range = [256, 128, 86, 64][self.factor - 1];
        let mut heights = [0; POINTS];
        heights[0] = bits.read(width(range - 1))?.cast_signed();
        heights[1] = bits.read(width(range - 1))?.cast_signed();
        let mut at = 2;
        for &group in &self.groups {
            let class = &self.classes[group];
            let mut choice = 0;
            if class.choices > 0 {
                choice = books[class.chooser].entry(bits)?;
            }
            for height in &mut heights[at..at + class.dimensions] {
                if let Some(book) = class.books[choice % class.books.len()] {
                    *height = books[book].entry(bits)? as i32;
                }
                choice >>= class.choices;
            }
            at += class.dimensions;
        }
        let used = self.unfold(range as i32, &mut heights);
        self.draw(&heights, &used, curve);
        Some(())
    }

    /// Turns heights from differences to the line through the points before into
    /// heights, and tells which points the line goes through.
    fn unfold(&self, range: i32, heights: &mut [i32; POINTS]) -> [bool; POINTS] {
        let mut used = [false; POINTS];
        used[..2].fill(true);
        for (n, point) in self.points.iter().enumerate().skip(2) {
            let (low, high) = point.sides;
            let start = self.points[low].x as i32;
            let length = self.points[high].x as i32 - start;
            let rise = heights[high] - heights[low];
            let part = rise.abs() * (point.x as i32 - start) / length;
            let guess = heights[low] + part * rise.signum();
            let value = heights[n];
            heights[n] = guess;
            if value == 0 {
                continue;
            }
            used[low] = true;
            used[high] = true;
            used[n] = true;
            let (above, below) = (range - guess, guess);
            let height = if value >= 2 * above.min(below) {
                if above > below {
                    value
                } else {
                    range - 1 - value
                }
            } else if value % 2 == 1 {
                guess - (value + 1) / 2
            } else {
                guess + value / 2
            };
            heights[n] = height.clamp(0, range - 1);
        }
        used
    }

    /// Draws the line through the used points.
    fn draw(&self, heights: &[i32; POINTS], used: &[bool; POINTS], curve: &mut [f32]) {
        let height = |n: usize| (heights[n] * self.factor as i32).min(255);
        let loudness = &*LOUDNESS;
        let (mut from, mut y) = (0, height(0));
        for &n in self.order[1..].iter().filter(|&&n| used[n]) {
            let (to, end) = (self.points[n].x, height(n));
            let length = (to - from) as i32;
            let base = (end - y) / length;
            let rest = (end - y).abs() - base.abs() * length;
            let sign = if end < y { -1 } else { 1 };
            let mut error = 0;
            let stop = to.min(curve.len());
            for value in &mut curve[from.min(stop)..stop] {
                *value = loudness[y as usize];
                error += rest;
                y += base;
                if error >= length {
                    error -= length;
                    y += sign;
                }
            }
            (from, y) = (to, end);
        }
        if let Some(rest) = curve.get_mut(from..) {
            rest.fill(loudness[y as usize]);
        }
    }
}
