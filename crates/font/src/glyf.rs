//! Outlines made of curves with one control point.

use crate::face::Face;
use crate::path::{Matrix, Outline, Point, Segment};
use crate::read::{f2dot14_at, i16_at, index_at, u8_at, u16_at};
use crate::variation::move_points;

/// How deep glyphs can be made of others.
const MOST_DEPTH: usize = 16;

/// A glyph with its own points.
struct Shapes {
    /// The points, then those of the four sides.
    points: Vec<(f32, f32)>,
    /// Whether each point is on the outline.
    is_on: Vec<bool>,
    /// The number of the last point of each shape.
    ends: Vec<usize>,
}

/// A glyph that is a part of another one.
struct Part {
    /// The glyph.
    glyph: u16,
    /// Where it goes.
    matrix: Matrix,
    /// Points of the whole and of the part that must meet, instead of a place.
    anchors: Option<(usize, usize)>,
}

/// Returns the points of the four sides of a glyph.
fn sides(face: &Face, glyph: u16, data: &[u8]) -> [(f32, f32); 4] {
    let start = f32::from(i16_at(data, 2)) - face.left(glyph);
    let width = face.width(glyph, &[]);
    let top = f32::from(i16_at(data, 8));
    [(start, 0.0), (start + width, 0.0), (0.0, top), (0.0, 0.0)]
}

/// Reads the points of a glyph.
fn shapes(data: &[u8], count: usize) -> Option<Shapes> {
    let ends: Vec<usize> = (0..count).map(|at| index_at(data, 10 + at * 2)).collect();
    let total = ends.last().map_or(0, |end| end + 1);
    if total > data.len() * 256 || ends.windows(2).any(|pair| pair[0] > pair[1]) {
        return None;
    }
    let mut at = 10 + count * 2;
    at += 2 + index_at(data, at);
    let mut flags = Vec::with_capacity(total);
    while flags.len() < total {
        let flag = *data.get(at)?;
        at += 1;
        flags.push(flag);
        if flag & 8 != 0 {
            let more = usize::from(*data.get(at)?);
            at += 1;
            for _ in 0..more {
                flags.push(flag);
            }
        }
    }
    flags.truncate(total);
    let mut read = |short: u8, same: u8| {
        let mut value = 0;
        let mut found = Vec::with_capacity(total);
        for flag in &flags {
            if flag & short != 0 {
                let step = i32::from(u8_at(data, at));
                at += 1;
                value += if flag & same != 0 { step } else { -step };
            } else if flag & same == 0 {
                value += i32::from(i16_at(data, at));
                at += 2;
            }
            found.push(value as f32);
        }
        found
    };
    let across = read(2, 16);
    let up = read(4, 32);
    Some(Shapes {
        points: across.into_iter().zip(up).collect(),
        is_on: flags.iter().map(|flag| flag & 1 != 0).collect(),
        ends,
    })
}

/// Reads the parts of a glyph made of others.
fn parts(data: &[u8]) -> Vec<Part> {
    let mut found = Vec::new();
    let mut at = 10;
    while at + 4 <= data.len() && found.len() < 256 {
        let flags = u16_at(data, at);
        let glyph = u16_at(data, at + 2);
        at += 4;
        let is_place = flags & 2 != 0;
        let (one, other) = if flags & 1 != 0 {
            at += 4;
            if is_place {
                (
                    i32::from(i16_at(data, at - 4)),
                    i32::from(i16_at(data, at - 2)),
                )
            } else {
                (
                    i32::from(u16_at(data, at - 4)),
                    i32::from(u16_at(data, at - 2)),
                )
            }
        } else {
            at += 2;
            let (one, other) = (u8_at(data, at - 2), u8_at(data, at - 1));
            if is_place {
                (i32::from(one as i8), i32::from(other as i8))
            } else {
                (i32::from(one), i32::from(other))
            }
        };
        let mut matrix = Matrix::IDENTITY;
        if flags & 8 != 0 {
            matrix.xx = f2dot14_at(data, at);
            matrix.yy = matrix.xx;
            at += 2;
        } else if flags & 0x40 != 0 {
            matrix.xx = f2dot14_at(data, at);
            matrix.yy = f2dot14_at(data, at + 2);
            at += 4;
        } else if flags & 0x80 != 0 {
            matrix.xx = f2dot14_at(data, at);
            matrix.yx = f2dot14_at(data, at + 2);
            matrix.xy = f2dot14_at(data, at + 4);
            matrix.yy = f2dot14_at(data, at + 6);
            at += 8;
        }
        let mut anchors = None;
        if is_place {
            (matrix.dx, matrix.dy) = (one as f32, other as f32);
            if flags & 0x800 != 0 && flags & 0x1000 == 0 {
                matrix.dx *= matrix.xx.hypot(matrix.yx);
                matrix.dy *= matrix.xy.hypot(matrix.yy);
            }
        } else {
            anchors = Some((one as usize, other as usize));
        }
        found.push(Part {
            glyph,
            matrix,
            anchors,
        });
        if flags & 0x20 == 0 {
            break;
        }
    }
    found
}

/// Returns the points of a glyph, whether they are on the outline and where
/// shapes end.
fn points(face: &Face, glyph: u16, places: &[f32], depth: usize) -> Shapes {
    let mut made = Shapes {
        points: Vec::new(),
        is_on: Vec::new(),
        ends: Vec::new(),
    };
    let data = face.glyph_data(glyph);
    if data.len() < 10 || depth > MOST_DEPTH {
        return made;
    }
    let count = i16_at(data, 0);
    if let Ok(count) = usize::try_from(count) {
        let Some(mut found) = shapes(data, count) else {
            return made;
        };
        if !places.is_empty() {
            let total = found.points.len();
            found.points.extend(sides(face, glyph, data));
            move_points(face.gvar(), glyph, places, &mut found.points, &found.ends);
            let shift = found.points[total].0;
            found.points.truncate(total);
            if shift != 0.0 {
                for point in &mut found.points {
                    point.0 -= shift;
                }
            }
        }
        return found;
    }
    let mut parts = parts(data);
    if !places.is_empty() {
        let mut moved: Vec<(f32, f32)> = parts
            .iter()
            .map(|part| (part.matrix.dx, part.matrix.dy))
            .collect();
        moved.extend(sides(face, glyph, data));
        let ends: Vec<usize> = (0..parts.len()).collect();
        move_points(face.gvar(), glyph, places, &mut moved, &ends);
        for (part, (dx, dy)) in parts.iter_mut().zip(moved) {
            if part.anchors.is_none() {
                (part.matrix.dx, part.matrix.dy) = (dx, dy);
            }
        }
    }
    for part in parts {
        let mut inner = points(face, part.glyph, places, depth + 1);
        let mut matrix = part.matrix;
        for point in &mut inner.points {
            let to = matrix.apply(Point::new(point.0, point.1));
            *point = (to.x, to.y);
        }
        if let Some((own, other)) = part.anchors
            && let (Some(own), Some(other)) = (made.points.get(own), inner.points.get(other))
        {
            (matrix.dx, matrix.dy) = (own.0 - other.0, own.1 - other.1);
            for point in &mut inner.points {
                point.0 += matrix.dx;
                point.1 += matrix.dy;
            }
        }
        let start = made.points.len();
        made.points.extend(inner.points);
        made.is_on.extend(inner.is_on);
        made.ends.extend(inner.ends.iter().map(|end| end + start));
    }
    made
}

/// Returns how the points of the four sides of a glyph change, or nothing if
/// they do not.
pub fn side_points(face: &Face, glyph: u16, places: &[f32]) -> Option<[(f32, f32); 4]> {
    if face.gvar().is_empty() {
        return None;
    }
    let data = face.glyph_data(glyph);
    let (total, ends) = if data.len() < 10 {
        (0, Vec::new())
    } else if let Ok(count) = usize::try_from(i16_at(data, 0)) {
        let found = shapes(data, count)?;
        (found.points.len(), found.ends)
    } else {
        let count = parts(data).len();
        (count, (0..count).collect())
    };
    let mut points = vec![(0.0, 0.0); total + 4];
    move_points(face.gvar(), glyph, places, &mut points, &ends);
    points[total..].try_into().ok()
}

/// Returns the outline of a glyph.
pub fn outline(face: &Face, glyph: u16, places: &[f32]) -> Outline {
    let found = points(face, glyph, places, 0);
    let mut segments = Vec::with_capacity(found.points.len() + found.ends.len() * 2);
    let mut start = 0;
    for end in &found.ends {
        let last = (*end + 1).min(found.points.len());
        if start < last {
            let shape: Vec<(Point, bool)> = found.points[start..last]
                .iter()
                .zip(&found.is_on[start..last])
                .map(|(point, is_on)| (Point::new(point.0, point.1), *is_on))
                .collect();
            draw(&shape, &mut segments);
        }
        start = last;
    }
    Outline { segments }
}

/// Adds a shape to an outline. Between two control points in a row there is
/// a point on the outline.
fn draw(shape: &[(Point, bool)], segments: &mut Vec<Segment>) {
    let count = shape.len();
    let first = shape.iter().position(|(_, is_on)| *is_on);
    let (start, skip) = match first {
        Some(at) => (shape[at].0, at + 1),
        None => (shape[count - 1].0.middle(shape[0].0), 0),
    };
    segments.push(Segment::Move(start));
    let mut control: Option<Point> = None;
    let steps = if first.is_some() { count - 1 } else { count };
    for step in 0..steps {
        let (point, is_on) = shape[(skip + step) % count];
        match (control, is_on) {
            (None, true) => segments.push(Segment::Line(point)),
            (None, false) => control = Some(point),
            (Some(before), true) => {
                segments.push(Segment::Quad(before, point));
                control = None;
            }
            (Some(before), false) => {
                segments.push(Segment::Quad(before, before.middle(point)));
                control = Some(point);
            }
        }
    }
    if let Some(before) = control {
        segments.push(Segment::Quad(before, start));
    }
    segments.push(Segment::Close);
}
