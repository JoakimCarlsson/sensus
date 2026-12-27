//! The shapes of boxes: their round corners and the sides of backgrounds.

use crate::fragment::{Extra, Fragment, Shape};
use crate::geometry::{Bounds, Offset, Sides};
use crate::view::View;
use css::Property;
use css::style::Style;
use paint::{Outline, Rect};

/// The radii of corners, clockwise from the top left one.
pub type Corners = [(f32, f32); 4];

/// The properties of corners, clockwise from the top left one.
const CORNERS: [Property; 4] = [
    Property::BORDER_TOP_LEFT_RADIUS,
    Property::BORDER_TOP_RIGHT_RADIUS,
    Property::BORDER_BOTTOM_RIGHT_RADIUS,
    Property::BORDER_BOTTOM_LEFT_RADIUS,
];

/// Returns the radii a style asks for in a rectangle.
pub fn radii(style: &Style, rect: &Rect) -> Corners {
    let read = |property: Property| {
        let items = style.get(property).items();
        let first = &items[0];
        let second = items.get(1).unwrap_or(first);
        let x = first.resolve(f64::from(rect.width)).unwrap_or(0.0);
        let y = second.resolve(f64::from(rect.height)).unwrap_or(0.0);
        if x <= 0.0 || y <= 0.0 {
            (0.0, 0.0)
        } else {
            (x as f32, y as f32)
        }
    };
    let own = CORNERS.map(read);
    if own == [(0.0, 0.0); 4] {
        return own;
    }
    paint::round_corners(rect, own)
}

/// Returns the radii of a rectangle that is inside another one by some sides.
pub fn inner_radii(outer: &Corners, sides: [f32; 4]) -> Corners {
    let [top, right, bottom, left] = sides;
    let less = |own: (f32, f32), x: f32, y: f32| {
        let made = (own.0 - x, own.1 - y);
        if own.0 <= 0.0 || own.1 <= 0.0 || made.0 <= 0.0 || made.1 <= 0.0 {
            (0.0, 0.0)
        } else {
            made
        }
    };
    [
        less(outer[0], left, top),
        less(outer[1], right, top),
        less(outer[2], right, bottom),
        less(outer[3], left, bottom),
    ]
}

/// Returns the radii of a rectangle that is around another one by a distance.
pub fn outer_radii(inner: &Corners, by: f32) -> Corners {
    inner.map(|own| {
        let grow = |radius: f32| {
            if radius <= 0.0 {
                return 0.0;
            }
            let share = radius / by.max(1e-6);
            let part = if share >= 1.0 {
                1.0
            } else {
                1.0 + (share - 1.0).powi(3)
            };
            radius + by * part
        };
        if by <= 0.0 {
            let less = ((own.0 + by).max(0.0), (own.1 + by).max(0.0));
            return less;
        }
        (grow(own.0), grow(own.1))
    })
}

/// Adds a rectangle with round corners.
pub fn add(outline: &mut Outline, rect: &Rect, corners: &Corners) {
    if corners.iter().all(|own| *own == (0.0, 0.0)) {
        paint::add_rect(outline, rect);
    } else {
        paint::add_round_rect(outline, rect, *corners);
    }
}

/// Returns sides in pixels.
pub fn sides(own: &Sides) -> [f32; 4] {
    [
        own.top.to_f32(),
        own.right.to_f32(),
        own.bottom.to_f32(),
        own.left.to_f32(),
    ]
}

/// Returns the rectangle a box paints its borders around: not its captions, if
/// it is a table.
pub fn border_box(fragment: &Fragment) -> Bounds {
    match fragment.extra.as_deref() {
        Some(Extra::Table(grid, _)) => *grid,
        _ => Bounds::new(Offset::default(), fragment.size),
    }
}

/// Reports whether a point of a box is not outside of its round corners.
pub fn is_in_corners(view: &View, fragment: &Fragment, x: f64, y: f64) -> bool {
    if matches!(fragment.shape, Shape::Text(_) | Shape::Line(_)) {
        return true;
    }
    let style = &view.tree[fragment.id].style;
    let rect = border_box(fragment).to_rect();
    let own = radii(style, &rect);
    let (x, y) = (x as f32 - rect.x, y as f32 - rect.y);
    let (width, height) = (rect.width, rect.height);
    let places = [
        (x, y),
        (width - x, y),
        (width - x, height - y),
        (x, height - y),
    ];
    own.iter().zip(places).all(|((across, down), (x, y))| {
        if x >= *across || y >= *down || *across <= 0.0 {
            return true;
        }
        let (x, y) = (1.0 - x / across, 1.0 - y / down);
        x * x + y * y <= 1.0
    })
}
