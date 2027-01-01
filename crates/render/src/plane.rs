//! Maps of the plane that may make things smaller with their distance.

use css::transform::Matrix as Space;
use paint::{Matrix, Outline, Point, Projection, Rect, Segment};

/// How small the distance of a point may get before it is behind the viewer.
const NEAR: f64 = 1e-4;
/// How much smaller than what is nearest something may be before it is given up,
/// which only happens close to the horizon.
const FARTHEST: f64 = 16.0;

/// Returns the rectangle around an outline.
fn around(outline: &Outline) -> Rect {
    match outline.bounds() {
        Some((low, high)) => Rect::new(low.x, low.y, high.x - low.x, high.y - low.y),
        None => Rect::default(),
    }
}

/// A map of the plane, as rows of a matrix.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Plane(pub [f64; 9]);

impl Plane {
    /// Changes nothing.
    pub const IDENTITY: Plane = Plane([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]);

    /// Returns a map that moves everything.
    pub fn translation(x: f64, y: f64) -> Plane {
        Plane([1.0, 0.0, x, 0.0, 1.0, y, 0.0, 0.0, 1.0])
    }

    /// Returns a map that makes everything larger or smaller.
    pub fn scaling(by: f64) -> Plane {
        Plane([by, 0.0, 0.0, 0.0, by, 0.0, 0.0, 0.0, 1.0])
    }

    /// Returns what a map of space does to the plane, as it is seen.
    pub fn of(map: &Space) -> Plane {
        let own = &map.0;
        Plane([
            own[0], own[4], own[12], own[1], own[5], own[13], own[3], own[7], own[15],
        ])
    }

    /// Returns the map of a place.
    pub fn of_place(place: &layout::Place) -> Plane {
        match &place.map {
            Some(map) => Plane::of(map).moved(place.x, place.y),
            None => Plane::translation(place.x, place.y),
        }
    }

    /// Returns the map that does `inner` first and then this one.
    #[must_use]
    pub fn after(&self, inner: &Plane) -> Plane {
        Plane(std::array::from_fn(|at| {
            let (row, column) = (at / 3 * 3, at % 3);
            (0..3)
                .map(|step| self.0[row + step] * inner.0[step * 3 + column])
                .sum()
        }))
    }

    /// Returns the map that moves everything first and then does this one.
    #[must_use]
    pub fn moved(&self, x: f64, y: f64) -> Plane {
        let mut own = self.0;
        for row in 0..3 {
            own[row * 3 + 2] += own[row * 3] * x + own[row * 3 + 1] * y;
        }
        Plane(own)
    }

    /// Returns how many times as long as before a short line gets at the corner of
    /// a rectangle where that is most, as far as those are before the viewer.
    pub fn growth(&self, rect: &Rect) -> f64 {
        let own = &self.0;
        let (left, top) = (f64::from(rect.x), f64::from(rect.y));
        let (right, bottom) = (f64::from(rect.right()), f64::from(rect.bottom()));
        let size = self.size().abs();
        [(left, top), (right, top), (right, bottom), (left, bottom)]
            .into_iter()
            .map(|(x, y)| own[6] * x + own[7] * y + own[8])
            .map(|far| (size / far.max(NEAR).powi(3)).sqrt())
            .fold(0.0, f64::max)
    }

    /// Returns how much larger areas get, less than 0 if they are seen from
    /// behind.
    pub fn size(&self) -> f64 {
        let own = &self.0;
        own[0] * (own[4] * own[8] - own[5] * own[7]) - own[1] * (own[3] * own[8] - own[5] * own[6])
            + own[2] * (own[3] * own[7] - own[4] * own[6])
    }

    /// Returns the map that undoes this one, or nothing if there is none.
    pub fn inverse(&self) -> Option<Plane> {
        let size = self.size();
        if size.abs() < 1e-18 || !size.is_finite() {
            return None;
        }
        let own = &self.0;
        let minor = |a: usize, b: usize, c: usize, d: usize| own[a] * own[d] - own[b] * own[c];
        let parts = [
            minor(4, 5, 7, 8),
            -minor(1, 2, 7, 8),
            minor(1, 2, 4, 5),
            -minor(3, 5, 6, 8),
            minor(0, 2, 6, 8),
            -minor(0, 2, 3, 5),
            minor(3, 4, 6, 7),
            -minor(0, 1, 6, 7),
            minor(0, 1, 3, 4),
        ];
        Some(Plane(parts.map(|part| part / size)))
    }

    /// Returns the map if it makes nothing smaller with its distance.
    pub fn flat(&self) -> Option<Matrix> {
        let own = &self.0;
        let far = own[8];
        if own[6].abs() > 1e-9 || own[7].abs() > 1e-9 || far <= NEAR {
            return None;
        }
        let part = |at: usize| (own[at] / far) as f32;
        let made = Matrix {
            xx: part(0),
            xy: part(1),
            dx: part(2),
            yx: part(3),
            yy: part(4),
            dy: part(5),
        };
        let parts = [made.xx, made.xy, made.dx, made.yx, made.yy, made.dy];
        parts.iter().all(|part| part.is_finite()).then_some(made)
    }

    /// Returns the map for pictures.
    pub fn projection(&self) -> Projection {
        Projection(self.0.map(|part| part as f32))
    }

    /// Returns the outline of a rectangle after the map, without what is
    /// behind the viewer.
    pub fn outline(&self, rect: &Rect) -> Outline {
        self.outline_from(rect, NEAR)
    }

    /// Returns the rectangle around what a rectangle of the screen shows, given
    /// the map from there, without what is too far away.
    pub fn seen(&self, rect: &Rect) -> Rect {
        let own = &self.0;
        let far = |x: f32, y: f32| own[6] * f64::from(x) + own[7] * f64::from(y) + own[8];
        let (right, bottom) = (rect.right(), rect.bottom());
        let corners = [
            far(rect.x, rect.y),
            far(right, rect.y),
            far(right, bottom),
            far(rect.x, bottom),
        ];
        let nearest = corners.into_iter().fold(0.0, f64::max);
        if nearest <= 0.0 {
            return Rect::default();
        }
        around(&self.outline_from(rect, nearest / FARTHEST))
    }

    /// Returns the outline of a rectangle after the map, without what is nearer
    /// than a distance.
    fn outline_from(&self, rect: &Rect, near: f64) -> Outline {
        let own = &self.0;
        let (left, top) = (f64::from(rect.x), f64::from(rect.y));
        let (right, bottom) = (f64::from(rect.right()), f64::from(rect.bottom()));
        let corners = [(left, top), (right, top), (right, bottom), (left, bottom)];
        let points = corners
            .map(|(x, y)| [0, 3, 6].map(|row| own[row] * x + own[row + 1] * y + own[row + 2]));
        let mut kept: Vec<[f64; 3]> = Vec::with_capacity(6);
        for (at, one) in points.iter().enumerate() {
            let other = points[(at + 1) % 4];
            if one[2] >= near {
                kept.push(*one);
            }
            if (one[2] >= near) != (other[2] >= near) {
                let share = (near - one[2]) / (other[2] - one[2]);
                kept.push(std::array::from_fn(|at| {
                    one[at] + (other[at] - one[at]) * share
                }));
            }
        }
        let mut outline = Outline::default();
        let limit = |value: f64| value.clamp(-1e7, 1e7) as f32;
        for (at, [x, y, far]) in kept.iter().enumerate() {
            let point = Point::new(limit(x / far), limit(y / far));
            outline.segments.push(if at == 0 {
                Segment::Move(point)
            } else {
                Segment::Line(point)
            });
        }
        if !outline.segments.is_empty() {
            outline.segments.push(Segment::Close);
        }
        outline
    }

    /// Returns the rectangle around one after the map.
    pub fn bounds(&self, rect: &Rect) -> Rect {
        around(&self.outline(rect))
    }
}
