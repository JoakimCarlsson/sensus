//! Turns corners into shapes on the grid of pixels: puts them together, cuts
//! off what cannot be seen and works out how values change across them.

use crate::names::*;
use crate::shader::Blend;

/// The parts of a pixel places are rounded to.
pub const PARTS: i64 = 256;
/// How far corners go on the grid, so that areas fit whole numbers.
const FARTHEST: f64 = (1u32 << 28) as f64;
/// Rows that are drawn together.
pub const BAND: i32 = 16;
/// How far from the first pixel corners may lie before they are cut off.
const REACH: f64 = 65536.0;
/// The largest size of points.
pub const LARGEST_POINT: f32 = 1023.0;

/// A side of a shape: inside of it `a * x + b * y + c` is not negative, in
/// parts of pixels.
#[derive(Clone, Copy, Debug, Default)]
pub struct Edge {
    /// The change to the right.
    pub a: i32,
    /// The change upwards.
    pub b: i32,
    /// The value at the first pixel.
    pub c: i64,
}

impl Edge {
    /// Makes the side from one corner to another. What lies on it only counts
    /// for sides on the left and the top.
    fn new(from: [i64; 2], to: [i64; 2]) -> Edge {
        let (a, b) = (from[1] - to[1], to[0] - from[0]);
        let is_kept = a > 0 || a == 0 && b < 0;
        Edge {
            a: a as i32,
            b: b as i32,
            c: -(a * from[0] + b * from[1]) - i64::from(!is_kept),
        }
    }
}

/// A value that changes evenly: at the origin of a shape, and how much for each
/// pixel to the right and up.
pub type Slope = [f32; 3];

/// A shape with up to four sides.
#[derive(Clone, Copy, Debug)]
pub struct Shape {
    /// Its sides.
    pub edges: [Edge; 4],
    /// How many of them there are.
    pub count: u8,
    /// Whether its front is seen.
    pub is_front: bool,
    /// Whether perspective does not matter.
    pub is_even: bool,
    /// The first row and the one behind the last.
    pub rows: [i32; 2],
    /// The origin of its slopes.
    pub origin: [f32; 2],
    /// The shares of the second and third corner, or the place in a point.
    pub shares: [Slope; 2],
    /// The depth.
    pub depth: Slope,
    /// 1 / w.
    pub inverse: Slope,
    /// 1 / w of the second and third corner.
    pub inverses: [f32; 2],
    /// Where its words start.
    pub words: u32,
}

/// The shapes of a part of a draw call.
#[derive(Clone, Debug, Default)]
pub struct Geometry {
    /// The shapes.
    pub shapes: Vec<Shape>,
    /// What pixels take from vertices. For each word: its value at the first
    /// corner and what the second and third add to it.
    pub words: Vec<[f32; 3]>,
    /// How many pixels are covered, roughly.
    pub cost: u64,
    /// Where the numbers of the shapes of a band start.
    starts: Vec<u32>,
    /// Numbers of shapes.
    order: Vec<u32>,
}

impl Geometry {
    /// Returns the bands a shape is in.
    fn bands(shape: &Shape, count: usize) -> std::ops::Range<usize> {
        let first = (shape.rows[0].max(0) / BAND) as usize;
        let last = ((shape.rows[1] - 1).max(0) / BAND) as usize;
        first.min(count)..(last + 1).min(count)
    }

    /// Notes which shapes are in which band.
    pub fn sort(&mut self, bands: usize) {
        self.starts = vec![0; bands + 1];
        for shape in &self.shapes {
            for band in Self::bands(shape, bands) {
                self.starts[band + 1] += 1;
            }
        }
        for band in 0..bands {
            self.starts[band + 1] += self.starts[band];
        }
        self.order = vec![0; self.starts[bands] as usize];
        let mut next = self.starts.clone();
        for (number, shape) in self.shapes.iter().enumerate() {
            for band in Self::bands(shape, bands) {
                self.order[next[band] as usize] = number as u32;
                next[band] += 1;
            }
        }
    }

    /// Returns the numbers of the shapes in a band, in order.
    pub fn band(&self, band: usize) -> &[u32] {
        let range = |at: usize| self.starts.get(at).map_or(0, |start| *start as usize);
        &self.order[range(band)..range(band + 1)]
    }

    /// Returns how much memory it takes, roughly.
    pub fn size(&self) -> usize {
        self.shapes.len() * size_of::<Shape>() + self.words.len() * 12 + self.order.len() * 4
    }
}

/// What a vertex shader gave for some vertices.
#[derive(Clone, Debug, Default)]
pub struct Vertices {
    /// Their places.
    pub places: Vec<[f32; 4]>,
    /// The sizes of points.
    pub sizes: Vec<f32>,
    /// The words pixels take.
    pub words: Vec<u32>,
    /// How many words a vertex has.
    pub width: usize,
}

/// How corners become shapes.
#[derive(Clone, Copy, Debug)]
pub struct Setup<'a> {
    /// The place of the picture: left, bottom, width and height.
    pub view: [f64; 4],
    /// The nearest and farthest depth.
    pub depths: [f64; 2],
    /// The rows that are drawn.
    pub rows: [i32; 2],
    /// Whether triangles with corners to the left are seen from the front.
    pub is_left_front: bool,
    /// Whether those seen from the front and from the back are left out.
    pub culls: [bool; 2],
    /// How far depths are moved: by the slope and by steps.
    pub offset: [f64; 2],
    /// The smallest step between depths, or nothing for floating point
    /// numbers.
    pub step: Option<f64>,
    /// How each word is mixed.
    pub blends: &'a [Blend],
}

/// A corner on the grid.
#[derive(Clone, Copy, Debug)]
struct Corner {
    /// The place, in parts of pixels.
    place: [i64; 2],
    /// The depth.
    depth: f64,
    /// 1 / w.
    inverse: f64,
}

/// A corner of a triangle that is cut: its place and the shares of the corners
/// of the whole.
#[derive(Clone, Copy, Debug, Default)]
struct Cut {
    /// Its place.
    place: [f64; 4],
    /// The shares.
    shares: [f64; 3],
}

impl Setup<'_> {
    /// Returns how far to the sides corners may lie, in halves of the picture.
    fn guard(&self) -> [f64; 2] {
        [2, 3].map(|side| (REACH / self.view[side].max(1.0)).max(1.0))
    }

    /// Returns by how much a place lies inside of each plane things are cut at.
    fn inside(&self, [x, y, z, w]: [f64; 4], guard: [f64; 2]) -> [f64; 7] {
        [
            w - 1e-20,
            w + z,
            w - z,
            w * guard[0] + x,
            w * guard[0] - x,
            w * guard[1] + y,
            w * guard[1] - y,
        ]
    }

    /// Puts a corner on the grid.
    fn project(&self, [x, y, z, w]: [f64; 4]) -> Corner {
        let inverse = 1.0 / w;
        let [left, bottom, width, height] = self.view;
        let across = (x * inverse + 1.0) * 0.5 * width + left;
        let up = (y * inverse + 1.0) * 0.5 * height + bottom;
        let [near, far] = self.depths;
        let round = |value: f64| (value * PARTS as f64).round().clamp(-FARTHEST, FARTHEST) as i64;
        Corner {
            place: [round(across), round(up)],
            depth: (z * inverse * (far - near) + far + near) * 0.5,
            inverse,
        }
    }

    /// Adds the triangle of three vertices.
    pub fn triangle(&self, made: &mut Geometry, vertices: &Vertices, corners: [usize; 3]) {
        let places = corners.map(|at| vertices.places[at].map(f64::from));
        let outside = |test: fn([f64; 4]) -> bool| places.iter().all(|place| test(*place));
        if outside(|[x, _, _, w]| x < -w)
            || outside(|[x, _, _, w]| x > w)
            || outside(|[_, y, _, w]| y < -w)
            || outside(|[_, y, _, w]| y > w)
            || outside(|[_, _, z, w]| z < -w)
            || outside(|[_, _, z, w]| z > w)
            || places.as_flattened().iter().any(|part| !part.is_finite())
        {
            return;
        }
        let guard = self.guard();
        let is_whole = |place: &[f64; 4]| self.inside(*place, guard).iter().all(|by| *by >= 0.0);
        if places.iter().all(is_whole) {
            let words = |at: usize, word: usize| {
                f64::from(f32::from_bits(
                    vertices.words[corners[at] * vertices.width + word],
                ))
            };
            let last = corners[2] * vertices.width;
            let last = &vertices.words[last..last + vertices.width];
            self.put(made, places.map(|place| self.project(place)), words, last);
            return;
        }
        let mut polygon = [Cut::default(); 12];
        let mut count = 3;
        for at in 0..3 {
            polygon[at].place = places[at];
            polygon[at].shares[at] = 1.0;
        }
        for plane in 0..7 {
            let mut next = [Cut::default(); 12];
            let mut length = 0;
            for at in 0..count {
                let (one, two) = (polygon[at], polygon[(at + 1) % count]);
                let inner = self.inside(one.place, guard)[plane];
                let outer = self.inside(two.place, guard)[plane];
                if inner >= 0.0 && length < 12 {
                    next[length] = one;
                    length += 1;
                }
                if (inner >= 0.0) != (outer >= 0.0) && length < 12 {
                    let share = inner / (inner - outer);
                    let mix = |one: f64, two: f64| one + (two - one) * share;
                    next[length] = Cut {
                        place: std::array::from_fn(|part| mix(one.place[part], two.place[part])),
                        shares: std::array::from_fn(|part| mix(one.shares[part], two.shares[part])),
                    };
                    length += 1;
                }
            }
            polygon = next;
            count = length;
            if count < 3 {
                return;
            }
        }
        let last = corners[2] * vertices.width;
        let last = &vertices.words[last..last + vertices.width];
        for at in 1..count - 1 {
            let cuts = [polygon[0], polygon[at], polygon[at + 1]];
            let words = |corner: usize, word: usize| {
                let shares = cuts[corner].shares;
                let own = |at: usize| {
                    let at = corners[at] * vertices.width + word;
                    f64::from(f32::from_bits(vertices.words[at]))
                };
                shares[0] * own(0) + shares[1] * own(1) + shares[2] * own(2)
            };
            self.put(made, cuts.map(|cut| self.project(cut.place)), words, last);
        }
    }

    /// Adds a triangle on the grid. `words` gives a word of a corner; those
    /// that are not mixed come from `last`.
    fn put(
        &self,
        made: &mut Geometry,
        corners: [Corner; 3],
        words: impl Fn(usize, usize) -> f64,
        last: &[u32],
    ) {
        let [one, two, three] = corners.map(|corner| corner.place);
        let area =
            (two[0] - one[0]) * (three[1] - one[1]) - (three[0] - one[0]) * (two[1] - one[1]);
        let is_front = (area > 0) == self.is_left_front;
        if area == 0 || self.culls[usize::from(!is_front)] {
            return;
        }
        let low = one[1].min(two[1]).min(three[1]);
        let high = one[1].max(two[1]).max(three[1]);
        let rows = self.rows_of(low, high);
        if rows[0] >= rows[1] {
            return;
        }
        let edges = if area > 0 {
            [
                Edge::new(one, two),
                Edge::new(two, three),
                Edge::new(three, one),
            ]
        } else {
            [
                Edge::new(one, three),
                Edge::new(three, two),
                Edge::new(two, one),
            ]
        };
        let origin = [
            (one[0] as f64 / PARTS as f64).clamp(0.0, 8192.0),
            (one[1] as f64 / PARTS as f64).clamp(f64::from(self.rows[0]), f64::from(self.rows[1])),
        ];
        let share = |from: [i64; 2], to: [i64; 2]| {
            let scale = 1.0 / area as f64;
            let across = (from[1] - to[1]) as f64 * scale;
            let up = (to[0] - from[0]) as f64 * scale;
            let parts = PARTS as f64;
            let start = across * (origin[0] * parts - one[0] as f64)
                + up * (origin[1] * parts - one[1] as f64);
            [start, across * parts, up * parts]
        };
        let shares = [share(three, one), share(one, two)];
        let slope = |values: [f64; 3]| {
            let own = |at: usize| {
                shares[0][at] * (values[1] - values[0]) + shares[1][at] * (values[2] - values[0])
            };
            [values[0] + own(0), own(1), own(2)]
        };
        let mut depth = slope(corners.map(|corner| corner.depth));
        if self.offset != [0.0; 2] {
            let steep = depth[1].abs().max(depth[2].abs());
            let step = self.step.unwrap_or_else(|| {
                let most = corners
                    .iter()
                    .fold(0f64, |most, own| most.max(own.depth.abs()));
                2f64.powi(most.max(1e-30).log2().floor() as i32 - 23)
            });
            depth[0] += steep * self.offset[0] + step * self.offset[1];
        }
        let whole = self.view[2] * self.view[3];
        made.cost += 32 + ((area.abs() / (2 * PARTS * PARTS)) as f64).min(whole) as u64;
        let inverses = corners.map(|corner| corner.inverse);
        let is_even = inverses[0] == inverses[1] && inverses[0] == inverses[2];
        let start = made.words.len();
        for (word, blend) in self.blends.iter().enumerate() {
            made.words.push(match blend {
                Blend::Smooth => {
                    let first = words(0, word);
                    let more = |at: usize| (words(at, word) - first) as f32;
                    [first as f32, more(1), more(2)]
                }
                Blend::Flat => [f32::from_bits(last[word]), 0.0, 0.0],
            });
        }
        let short = |slope: [f64; 3]| slope.map(|part| part as f32);
        let mut sides = [Edge::default(); 4];
        sides[..3].copy_from_slice(&edges);
        made.shapes.push(Shape {
            edges: sides,
            count: 3,
            is_front,
            is_even,
            rows,
            origin: origin.map(|part| part as f32),
            shares: shares.map(short),
            depth: short(depth),
            inverse: if is_even {
                [inverses[0] as f32, 0.0, 0.0]
            } else {
                short(slope(inverses))
            },
            inverses: [inverses[1] as f32, inverses[2] as f32],
            words: start as u32,
        });
    }

    /// Returns the rows that lie between two heights.
    fn rows_of(&self, low: i64, high: i64) -> [i32; 2] {
        let first = low.div_euclid(PARTS) as i32;
        let last = high.div_euclid(PARTS) as i32 + 1;
        [first.max(self.rows[0]), last.min(self.rows[1])]
    }

    /// Adds the line between two vertices.
    pub fn line(&self, made: &mut Geometry, vertices: &Vertices, corners: [usize; 2]) {
        let mut places = corners.map(|at| vertices.places[at].map(f64::from));
        if places.as_flattened().iter().any(|part| !part.is_finite()) {
            return;
        }
        let guard = [1.0, 1.0].map(|side: f64| side + 1e-3);
        let (mut from, mut to) = (0.0f64, 1.0f64);
        let insides = places.map(|place| self.inside(place, guard));
        for plane in 0..7 {
            let (one, two) = (insides[0][plane], insides[1][plane]);
            if one < 0.0 && two < 0.0 {
                return;
            }
            if one < 0.0 {
                from = from.max(one / (one - two));
            } else if two < 0.0 {
                to = to.min(one / (one - two));
            }
        }
        if from >= to && corners[0] != corners[1] && from > 0.0 {
            return;
        }
        let whole = places;
        let at = |share: f64| -> [f64; 4] {
            std::array::from_fn(|part| whole[0][part] + (whole[1][part] - whole[0][part]) * share)
        };
        if from > 0.0 {
            places[0] = at(from);
        }
        if to < 1.0 {
            places[1] = at(to);
        }
        let [one, two] = places.map(|place| self.project(place));
        let (across, up) = (two.place[0] - one.place[0], two.place[1] - one.place[1]);
        if across == 0 && up == 0 {
            return;
        }
        let half = PARTS / 2;
        let is_wide = across.abs() >= up.abs();
        let side = if is_wide { [0, half] } else { [half, 0] };
        let corner = |own: [i64; 2], way: i64| [own[0] + side[0] * way, own[1] + side[1] * way];
        let mut round = [
            corner(one.place, -1),
            corner(two.place, -1),
            corner(two.place, 1),
            corner(one.place, 1),
        ];
        let is_right = if is_wide { across > 0 } else { up < 0 };
        if !is_right {
            round.reverse();
        }
        let heights = round.map(|own| own[1]);
        let rows = self.rows_of(
            heights.iter().copied().min().unwrap_or(0),
            heights.iter().copied().max().unwrap_or(0),
        );
        if rows[0] >= rows[1] {
            return;
        }
        let long = if is_wide { across } else { up } as f64;
        let step = PARTS as f64 / long;
        let origin = one.place.map(|part| part as f64 / PARTS as f64);
        let share = if is_wide {
            [0.0, step, 0.0]
        } else {
            [0.0, 0.0, step]
        };
        let slope = |first: f64, second: f64| {
            let own = |at: usize| ((second - first) * share[at]) as f32;
            [first as f32, own(1), own(2)]
        };
        let start = made.words.len();
        let row = |at: usize| &vertices.words[corners[at] * vertices.width..][..vertices.width];
        for (word, blend) in self.blends.iter().enumerate() {
            let own = [0, 1].map(|at| f64::from(f32::from_bits(row(at)[word])));
            let at = |share: f64| own[0] + (own[1] - own[0]) * share;
            made.words.push(match blend {
                Blend::Smooth => [at(from) as f32, (at(to) - at(from)) as f32, 0.0],
                Blend::Flat => [f32::from_bits(row(1)[word]), 0.0, 0.0],
            });
        }
        made.shapes.push(Shape {
            edges: [0, 1, 2, 3].map(|at| Edge::new(round[at], round[(at + 1) % 4])),
            count: 4,
            is_front: true,
            is_even: one.inverse == two.inverse,
            rows,
            origin: origin.map(|part| part as f32),
            shares: [share.map(|part| part as f32), [0.0; 3]],
            depth: slope(one.depth, two.depth),
            inverse: slope(one.inverse, two.inverse),
            inverses: [two.inverse as f32, two.inverse as f32],
            words: start as u32,
        });
    }

    /// Adds the point of a vertex.
    pub fn point(&self, made: &mut Geometry, vertices: &Vertices, corner: usize) {
        let place = vertices.places[corner].map(f64::from);
        let [_, _, z, w] = place;
        if w <= 0.0 || z < -w || z > w || place.iter().any(|part| !part.is_finite()) {
            return;
        }
        let own = self.project(place);
        let size = vertices.sizes.get(corner).copied().unwrap_or(1.0);
        let size = f64::from(if size.is_nan() {
            1.0
        } else {
            size.clamp(1.0, LARGEST_POINT)
        });
        let far = 1 << 26;
        if own.place.iter().any(|part| part.abs() > far) {
            return;
        }
        let half = (size * 0.5 * PARTS as f64).round() as i64;
        let (left, right) = (own.place[0] - half, own.place[0] + half);
        let (low, high) = (own.place[1] - half, own.place[1] + half);
        let rows = self.rows_of(low, high);
        if rows[0] >= rows[1] {
            return;
        }
        let round = [[left, low], [right, low], [right, high], [left, high]];
        let start = made.words.len();
        let row = &vertices.words[corner * vertices.width..][..vertices.width];
        made.words.extend(
            row[..self.blends.len()]
                .iter()
                .map(|word| [f32::from_bits(*word), 0.0, 0.0]),
        );
        let step = (1.0 / size) as f32;
        made.shapes.push(Shape {
            edges: [0, 1, 2, 3].map(|at| Edge::new(round[at], round[(at + 1) % 4])),
            count: 4,
            is_front: true,
            is_even: true,
            rows,
            origin: own.place.map(|part| part as f32 / PARTS as f32),
            shares: [[0.5, step, 0.0], [0.5, 0.0, -step]],
            depth: [own.depth as f32, 0.0, 0.0],
            inverse: [own.inverse as f32, 0.0, 0.0],
            inverses: [own.inverse as f32; 2],
            words: start as u32,
        });
    }

    /// Adds the shape with a number among those a list of vertices makes.
    pub fn shape(
        &self,
        made: &mut Geometry,
        vertices: &Vertices,
        mode: u32,
        number: usize,
        length: usize,
        vertex: impl Fn(usize) -> usize,
    ) {
        match mode {
            POINTS => self.point(made, vertices, vertex(number)),
            LINES => self.line(made, vertices, [0, 1].map(|at| vertex(number * 2 + at))),
            LINE_STRIP | LINE_LOOP => {
                let next = if number + 1 == length { 0 } else { number + 1 };
                self.line(made, vertices, [vertex(number), vertex(next)]);
            }
            _ => {
                let corners = corners_of(mode, number).map(vertex);
                self.triangle(made, vertices, corners);
            }
        }
    }
}

/// Returns the places of the corners of a triangle in a list of vertices.
pub fn corners_of(mode: u32, number: usize) -> [usize; 3] {
    match mode {
        TRIANGLE_STRIP if number % 2 == 1 => [number + 1, number, number + 2],
        TRIANGLE_STRIP => [number, number + 1, number + 2],
        TRIANGLE_FAN => [0, number + 1, number + 2],
        _ => [number * 3, number * 3 + 1, number * 3 + 2],
    }
}

/// Returns how many shapes a number of vertices makes.
pub fn shape_count(mode: u32, length: usize) -> usize {
    match mode {
        POINTS => length,
        LINES => length / 2,
        LINE_STRIP => length.saturating_sub(1),
        LINE_LOOP if length >= 2 => length,
        LINE_LOOP => 0,
        TRIANGLES => length / 3,
        _ => length.saturating_sub(2),
    }
}
