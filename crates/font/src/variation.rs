//! Fonts whose shape can change along axes.

use crate::read::{f2dot14_at, fixed_at, from, i16_at, index_at, offset_at, u8_at, u16_at, u32_at};

/// An axis a font can change along.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Axis {
    /// Its name, such as `wght`.
    pub tag: [u8; 4],
    /// The smallest value.
    pub least: f32,
    /// The value without a choice.
    pub default: f32,
    /// The largest value.
    pub most: f32,
}

/// Reads the axes of a table `fvar`.
pub fn axes(fvar: &[u8]) -> Vec<Axis> {
    let start = index_at(fvar, 4);
    let count = index_at(fvar, 8);
    let size = index_at(fvar, 10);
    (0..count.min(64))
        .map(|number| {
            let axis = from(fvar, start + number * size);
            Axis {
                tag: u32_at(axis, 0).to_be_bytes(),
                least: fixed_at(axis, 4),
                default: fixed_at(axis, 8),
                most: fixed_at(axis, 12),
            }
        })
        .collect()
}

/// Turns values of axes into places between -1 and 1. Axes without a value
/// stay where they are by default.
pub fn normalize(axes: &[Axis], avar: &[u8], values: &[([u8; 4], f32)]) -> Vec<f32> {
    let mut at = 8;
    let has_map = !avar.is_empty() && index_at(avar, 6) == axes.len();
    axes.iter()
        .map(|axis| {
            let value = values.iter().rfind(|(tag, _)| *tag == axis.tag);
            let value = value.map_or(axis.default, |(_, value)| *value);
            let value = value.clamp(axis.least.min(axis.default), axis.most.max(axis.default));
            let mut place = if value < axis.default {
                (value - axis.default) / (axis.default - axis.least)
            } else if value > axis.default {
                (value - axis.default) / (axis.most - axis.default)
            } else {
                0.0
            };
            if has_map {
                let count = index_at(avar, at);
                place = bend(from(avar, at + 2), count, place);
                at += 2 + count * 4;
            }
            place
        })
        .collect()
}

/// Moves a place the way a map of `avar` tells.
fn bend(map: &[u8], count: usize, place: f32) -> f32 {
    let pair = |at: usize| (f2dot14_at(map, at * 4), f2dot14_at(map, at * 4 + 2));
    for at in 1..count {
        let ((low, low_to), (high, high_to)) = (pair(at - 1), pair(at));
        if place >= low && place <= high && high > low {
            return low_to + (place - low) / (high - low) * (high_to - low_to);
        }
    }
    place
}

/// Returns how much of a change applies at a place, for one axis with where
/// the change starts, is whole and ends.
#[inline]
fn share(place: f32, start: f32, peak: f32, end: f32) -> f32 {
    if peak == 0.0 || start > peak || peak > end || start < 0.0 && end > 0.0 {
        return 1.0;
    }
    if place == peak {
        return 1.0;
    }
    if place <= start || place >= end {
        return 0.0;
    }
    if place < peak {
        (place - start) / (peak - start)
    } else {
        (end - place) / (end - peak)
    }
}

/// Changes of numbers, shared by many tables.
#[derive(Clone, Copy, Debug)]
pub struct Store<'a>(pub &'a [u8]);

impl Store<'_> {
    /// Returns how much of the change of each region applies, for one set of
    /// data.
    pub fn shares(&self, outer: usize, places: &[f32]) -> Vec<f32> {
        let regions = from(self.0, offset_at(self.0, 2));
        let data = from(self.0, offset_at(self.0, 8 + outer * 4));
        let count = index_at(data, 4);
        (0..count)
            .map(|at| region_share(regions, index_at(data, 6 + at * 2), places))
            .collect()
    }

    /// Returns how much a number changes.
    pub fn delta(&self, outer: usize, inner: usize, places: &[f32]) -> f32 {
        if places.is_empty() || outer >= index_at(self.0, 6) {
            return 0.0;
        }
        let regions = from(self.0, offset_at(self.0, 2));
        let data = from(self.0, offset_at(self.0, 8 + outer * 4));
        if inner >= index_at(data, 0) {
            return 0.0;
        }
        let words = u16_at(data, 2);
        let is_long = words & 0x8000 != 0;
        let words = usize::from(words & 0x7fff);
        let count = index_at(data, 4);
        let (large, small) = if is_long { (4, 2) } else { (2, 1) };
        let size = words * large + (count - words.min(count)) * small;
        let row = from(data, 6 + count * 2 + inner * size);
        let mut sum = 0.0;
        let mut at = 0;
        for number in 0..count {
            let is_large = number < words;
            let delta = match (is_large, is_long) {
                (true, true) => u32_at(row, at) as i32 as f32,
                (true, false) | (false, true) => f32::from(i16_at(row, at)),
                (false, false) => f32::from(u8_at(row, at) as i8),
            };
            at += if is_large { large } else { small };
            if delta != 0.0 {
                sum += delta * region_share(regions, index_at(data, 6 + number * 2), places);
            }
        }
        sum
    }
}

/// Returns how much of the change of a region applies.
fn region_share(regions: &[u8], number: usize, places: &[f32]) -> f32 {
    let axes = index_at(regions, 0);
    let region = from(regions, 4 + number * axes * 6);
    let mut whole = 1.0;
    for axis in 0..axes {
        let place = places.get(axis).copied().unwrap_or(0.0);
        let at = axis * 6;
        whole *= share(
            place,
            f2dot14_at(region, at),
            f2dot14_at(region, at + 2),
            f2dot14_at(region, at + 4),
        );
        if whole == 0.0 {
            return 0.0;
        }
    }
    whole
}

/// Finds the place of a glyph in a map of a table such as `HVAR`.
pub fn mapped(map: Option<&[u8]>, glyph: u16) -> (usize, usize) {
    let glyph = usize::from(glyph);
    let Some(map) = map else { return (0, glyph) };
    let format = u8_at(map, 0);
    let kind = u8_at(map, 1);
    let (count, start) = if format == 1 {
        (offset_at(map, 2), 6)
    } else {
        (index_at(map, 2), 4)
    };
    if count == 0 {
        return (0, glyph);
    }
    let size = usize::from(kind >> 4 & 3) + 1;
    let at = start + glyph.min(count - 1) * size;
    let entry = (0..size).fold(0, |sum, byte| sum << 8 | usize::from(u8_at(map, at + byte)));
    let bits = usize::from(kind & 15) + 1;
    (entry >> bits, entry & ((1 << bits) - 1))
}

/// Reads packed numbers of points. Nothing stands for all of them.
fn point_numbers(data: &[u8], at: &mut usize) -> Option<Vec<usize>> {
    let mut count = usize::from(u8_at(data, *at));
    *at += 1;
    if count == 0 {
        return None;
    }
    if count & 0x80 != 0 {
        count = (count & 0x7f) << 8 | usize::from(u8_at(data, *at));
        *at += 1;
    }
    let mut points = Vec::with_capacity(count);
    let mut last = 0;
    while points.len() < count && *at < data.len() {
        let control = u8_at(data, *at);
        *at += 1;
        for _ in 0..=(control & 0x7f) {
            if control & 0x80 != 0 {
                last += index_at(data, *at);
                *at += 2;
            } else {
                last += usize::from(u8_at(data, *at));
                *at += 1;
            }
            points.push(last);
        }
    }
    points.truncate(count);
    Some(points)
}

/// Reads packed changes.
fn deltas(data: &[u8], at: &mut usize, count: usize) -> Vec<f32> {
    let mut found = Vec::with_capacity(count);
    while found.len() < count && *at < data.len() {
        let control = u8_at(data, *at);
        *at += 1;
        for _ in 0..=(control & 0x3f) {
            if control & 0x80 != 0 {
                found.push(0.0);
            } else if control & 0x40 != 0 {
                found.push(f32::from(i16_at(data, *at)));
                *at += 2;
            } else {
                found.push(f32::from(u8_at(data, *at) as i8));
                *at += 1;
            }
        }
    }
    found.resize(count, 0.0);
    found
}

/// Moves the points of a glyph. `ends` are the last points of each shape; four
/// points for the sides of the glyph follow those of the shapes.
pub fn move_points(
    gvar: &[u8],
    glyph: u16,
    places: &[f32],
    points: &mut [(f32, f32)],
    ends: &[usize],
) {
    let axes = index_at(gvar, 4);
    let shared = from(gvar, offset_at(gvar, 8));
    let is_long = index_at(gvar, 14) & 1 != 0;
    let glyph = usize::from(glyph);
    if glyph >= index_at(gvar, 12) {
        return;
    }
    let offset = |at: usize| {
        if is_long {
            offset_at(gvar, 20 + at * 4)
        } else {
            index_at(gvar, 20 + at * 2) * 2
        }
    };
    let (start, end) = (offset(glyph), offset(glyph + 1));
    if end <= start {
        return;
    }
    let base = offset_at(gvar, 16);
    let Some(data) = gvar.get(base + start..(base + end).min(gvar.len())) else {
        return;
    };
    let original = points.to_vec();
    let count = index_at(data, 0);
    let mut at = index_at(data, 2);
    let all = if count & 0x8000 != 0 {
        point_numbers(data, &mut at)
    } else {
        None
    };
    let mut head = 4;
    for _ in 0..count & 0xfff {
        let size = index_at(data, head);
        let kind = index_at(data, head + 2);
        head += 4;
        let peaks = if kind & 0x8000 != 0 {
            head += axes * 2;
            from(data, head - axes * 2)
        } else {
            from(shared, (kind & 0xfff) * axes * 2)
        };
        let middle = (kind & 0x4000 != 0).then(|| {
            head += axes * 4;
            from(data, head - axes * 4)
        });
        let mut whole = 1.0;
        for axis in 0..axes {
            let peak = f2dot14_at(peaks, axis * 2);
            let (first, last) = match middle {
                Some(middle) => (
                    f2dot14_at(middle, axis * 2),
                    f2dot14_at(middle, axes * 2 + axis * 2),
                ),
                None => (peak.min(0.0), peak.max(0.0)),
            };
            let place = places.get(axis).copied().unwrap_or(0.0);
            whole *= share(place, first, peak, last);
        }
        let mut inner = at;
        at += size;
        if whole == 0.0 {
            continue;
        }
        let own = if kind & 0x2000 != 0 {
            point_numbers(data, &mut inner)
        } else {
            all.clone()
        };
        let count = own.as_ref().map_or(points.len(), Vec::len);
        let across = deltas(data, &mut inner, count);
        let up = deltas(data, &mut inner, count);
        let Some(own) = own else {
            for (at, point) in points.iter_mut().enumerate() {
                point.0 += across[at] * whole;
                point.1 += up[at] * whole;
            }
            continue;
        };
        let mut moved: Vec<Option<(f32, f32)>> = vec![None; points.len()];
        for (at, number) in own.iter().enumerate() {
            if let Some(place) = moved.get_mut(*number) {
                *place = Some((across[at], up[at]));
            }
        }
        fill_between(&original, &mut moved, ends);
        for (point, delta) in points.iter_mut().zip(moved) {
            if let Some((x, y)) = delta {
                point.0 += x * whole;
                point.1 += y * whole;
            }
        }
    }
}

/// Gives points without a change one between those of their neighbours.
fn fill_between(original: &[(f32, f32)], moved: &mut [Option<(f32, f32)>], ends: &[usize]) {
    let mut start = 0;
    for end in ends {
        let shape = start..(*end + 1).min(moved.len());
        start = *end + 1;
        let known: Vec<usize> = shape.clone().filter(|at| moved[*at].is_some()).collect();
        if known.is_empty() || known.len() == shape.len() {
            continue;
        }
        for (number, one) in known.iter().enumerate() {
            let other = known[(number + 1) % known.len()];
            let mut at = *one;
            loop {
                at = if at + 1 == shape.end {
                    shape.start
                } else {
                    at + 1
                };
                if at == other {
                    break;
                }
                let (from, to) = (moved[*one], moved[other]);
                let (Some(from), Some(to)) = (from, to) else {
                    break;
                };
                moved[at] = Some((
                    between(
                        original[at].0,
                        original[*one].0,
                        original[other].0,
                        from.0,
                        to.0,
                    ),
                    between(
                        original[at].1,
                        original[*one].1,
                        original[other].1,
                        from.1,
                        to.1,
                    ),
                ));
                if at == *one {
                    break;
                }
            }
        }
    }
}

/// Returns the change of a coordinate between two whose changes are known.
fn between(value: f32, one: f32, other: f32, from: f32, to: f32) -> f32 {
    let ((low, low_to), (high, high_to)) = if one <= other {
        ((one, from), (other, to))
    } else {
        ((other, to), (one, from))
    };
    if low == high {
        return if from == to { from } else { 0.0 };
    }
    if value <= low {
        low_to
    } else if value >= high {
        high_to
    } else {
        low_to + (value - low) / (high - low) * (high_to - low_to)
    }
}
