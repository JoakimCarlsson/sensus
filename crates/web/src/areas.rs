//! Pictures of which parts lead somewhere: `map` and `area` elements.

use crate::form::attribute;
use crate::node::root;
use crate::reflect::parse_double;
use crate::scene::Scene;
use dom::{NodeRef, Tree, name};
use layout::View;

/// Reports whether a character stands between numbers.
fn is_between(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\x0c' | '\r' | ' ' | ',' | ';')
}

/// Reads the numbers of a `coords` attribute. What is no number counts as 0,
/// and what stands before one is left out.
fn numbers(text: &str) -> Vec<f64> {
    let parts = text.split(is_between).filter(|part| !part.is_empty());
    parts
        .filter_map(|part| {
            let starts = |c: char| c.is_ascii_digit() || matches!(c, '-' | '.');
            part.find(starts)
                .map(|start| parse_double(&part[start..]).unwrap_or(0.0))
        })
        .collect()
}

/// Reports whether a place is inside of a shape whose corners are listed, where
/// parts that are covered twice are outside.
fn is_in_corners(corners: &[f64], x: f64, y: f64) -> bool {
    let corners: Vec<(f64, f64)> = corners
        .chunks_exact(2)
        .map(|own| (own[0], own[1]))
        .collect();
    let mut last = corners[corners.len() - 1];
    let mut is_in = false;
    for own in corners {
        let side = (last.0 - own.0) * (y - own.1) - (last.1 - own.1) * (x - own.0);
        let is_near = x >= own.0.min(last.0)
            && x <= own.0.max(last.0)
            && y >= own.1.min(last.1)
            && y <= own.1.max(last.1);
        if side == 0.0 && is_near {
            return true;
        }
        let crosses = (own.1 > y) != (last.1 > y);
        if crosses && x < (last.0 - own.0) * (y - own.1) / (last.1 - own.1) + own.0 {
            is_in = !is_in;
        }
        last = own;
    }
    is_in
}

/// Reports whether a place in a picture is in an area.
fn is_in_area(area: NodeRef, x: f64, y: f64) -> bool {
    let shape = attribute(area, name::shape)
        .unwrap_or_default()
        .to_ascii_lowercase();
    if shape == "default" {
        return true;
    }
    let numbers = numbers(&attribute(area, name::coords).unwrap_or_default());
    match (shape.as_str(), &numbers[..]) {
        ("circle" | "circ", [across, down, radius, ..]) => {
            *radius > 0.0 && (x - across).hypot(y - down) <= *radius
        }
        ("poly" | "polygon", corners) if corners.len() >= 6 => is_in_corners(corners, x, y),
        ("circle" | "circ" | "poly" | "polygon", _) => false,
        (_, [left, top, right, bottom, ..]) => {
            let is_in = |one: f64, other: f64, at: f64| at >= one.min(other) && at < one.max(other);
            is_in(*left, *right, x) && is_in(*top, *bottom, y)
        }
        _ => false,
    }
}

/// Returns the area of a picture at a place in the window.
pub fn area_at(scene: &Scene, view: &View, picture: NodeRef, x: f64, y: f64) -> Option<NodeRef> {
    if !picture.is_html(name::img) {
        return None;
    }
    let usemap = attribute(picture, name::usemap)?;
    let (_, wanted) = usemap.split_once('#')?;
    if wanted.is_empty() {
        return None;
    }
    let number = view.first_spot(picture)?;
    let (x, y) = View::point_in(&view.place(scene, number), x, y)?;
    let start = view.spot(number).fragment.content_box().at;
    let (x, y) = (x - start.x.to_f64(), y - start.y.to_f64());
    let map = root(picture).descendants().find(|node| {
        let is = |local| attribute(*node, local).as_deref() == Some(wanted);
        node.is_html(name::map) && (is(name::name) || is(name::id))
    })?;
    let mut areas = map.descendants().filter(|node| node.is_html(name::area));
    areas.find(|area| is_in_area(*area, x, y))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Numbers are found between all kinds of things.
    #[test]
    fn reads_numbers() {
        assert_eq!(numbers(",,2;,;2,;,10 \t\r\n10;;"), [2.0, 2.0, 10.0, 10.0]);
        assert_eq!(numbers("='2,.4,1e1,-3' "), [2.0, 0.4, 10.0, -3.0]);
        assert_eq!(numbers("2a2b20c20,x,"), [2.0]);
    }

    /// The middle of a star is outside of it.
    #[test]
    fn finds_inside() {
        let star = [
            100.0, 100.0, 200.0, 100.0, 100.0, 200.0, 150.0, 50.0, 200.0, 200.0,
        ];
        assert!(is_in_corners(&star, 101.0, 101.0));
        assert!(!is_in_corners(&star, 150.0, 125.0));
    }
}
