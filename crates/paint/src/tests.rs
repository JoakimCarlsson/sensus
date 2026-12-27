//! Tests of drawing.

use crate::*;
use std::sync::Arc;

/// Returns the outline of a rectangle.
fn rect(x: f32, y: f32, width: f32, height: f32) -> Outline {
    let mut outline = Outline::default();
    add_rect(&mut outline, &Rect::new(x, y, width, height));
    outline
}

/// Fills an outline with black on a transparent surface and returns it.
fn filled(outline: &Outline, rule: Rule) -> Surface {
    let mut surface = Surface::new(10, 10);
    let clip = Clip::new(surface.area());
    let paint = Paint::color([0, 0, 0, 255]);
    surface.fill(outline, &Matrix::IDENTITY, rule, &paint, &clip);
    surface
}

/// Edges between pixels cover them by their share.
#[test]
fn covers_shares() {
    let surface = filled(&rect(1.5, 2.25, 3.0, 2.0), Rule::NonZero);
    let alpha = |x, y| surface.pixel(x, y)[3];
    assert_eq!(alpha(0, 3), 0);
    assert_eq!(alpha(1, 3), 128);
    assert_eq!(alpha(2, 3), 255);
    assert_eq!(alpha(4, 3), 128);
    assert_eq!(alpha(2, 2), 191);
    assert_eq!(alpha(2, 4), 64);
    assert_eq!(alpha(5, 3), 0);
}

/// Rules differ where an outline goes around twice.
#[test]
fn follows_rules() {
    let mut outline = rect(1.0, 1.0, 8.0, 8.0);
    outline.segments.extend(rect(3.0, 3.0, 4.0, 4.0).segments);
    assert_eq!(filled(&outline, Rule::NonZero).pixel(5, 5)[3], 255);
    assert_eq!(filled(&outline, Rule::EvenOdd).pixel(5, 5)[3], 0);
    let inside = |rule| contains(&outline, &Matrix::IDENTITY, rule, Point::new(5.0, 5.0));
    assert!(inside(Rule::NonZero) && !inside(Rule::EvenOdd));
}

/// Shapes that reach beyond the sides cover what is inside.
#[test]
fn cuts_at_sides() {
    let surface = filled(&rect(-1e7, -5.0, 2e7, 1e6), Rule::NonZero);
    assert!(surface.pixels.iter().all(|pixel| pixel[3] == 255));
    let surface = filled(&rect(-5.0, 2.0, 7.0, 3.0), Rule::NonZero);
    assert_eq!(
        surface
            .pixels
            .iter()
            .filter(|pixel| pixel[3] == 255)
            .count(),
        6
    );
}

/// Lines have the width, corners and ends of the pen.
#[test]
fn strokes() {
    let mut outline = rect(2.0, 2.0, 6.0, 6.0);
    let pen = Stroke {
        width: 2.0,
        ..Stroke::default()
    };
    let surface = filled(&stroke(&outline, &pen, 1.0), Rule::NonZero);
    let count = |surface: &Surface| {
        surface
            .pixels
            .iter()
            .filter(|pixel| pixel[3] == 255)
            .count()
    };
    assert_eq!(count(&surface), 64 - 16);
    outline.segments = vec![
        Segment::Move(Point::new(2.0, 5.0)),
        Segment::Line(Point::new(8.0, 5.0)),
    ];
    assert_eq!(
        count(&filled(&stroke(&outline, &pen, 1.0), Rule::NonZero)),
        12
    );
    let pen = Stroke {
        cap: Cap::Square,
        ..pen
    };
    assert_eq!(
        count(&filled(&stroke(&outline, &pen, 1.0), Rule::NonZero)),
        16
    );
    let pen = Stroke {
        cap: Cap::Butt,
        dashes: vec![1.0],
        ..pen
    };
    assert_eq!(
        count(&filled(&stroke(&outline, &pen, 1.0), Rule::NonZero)),
        6
    );
}

/// Pictures keep their pixels when they are moved and mix them otherwise.
#[test]
fn draws_pictures() {
    let mut picture = Surface::new(2, 1);
    picture.pixels = vec![[255, 0, 0, 255], [0, 0, 255, 255]];
    let picture = Arc::new(picture);
    let mut surface = Surface::new(4, 4);
    let clip = Clip::new(surface.area());
    surface.draw(&picture, 1, 2, 1.0, Blend::Over, &clip);
    assert_eq!(surface.pixel(1, 2), [255, 0, 0, 255]);
    assert_eq!(surface.pixel(2, 2), [0, 0, 255, 255]);
    assert_eq!(surface.pixel(3, 2), [0; 4]);
}

/// Unbounded ways also change what is not covered.
#[test]
fn blends_unbounded() {
    let mut surface = filled(&rect(0.0, 0.0, 10.0, 10.0), Rule::NonZero);
    let clip = Clip::new(Area::new(0, 0, 10, 5));
    let paint = Paint {
        blend: Blend::Copy,
        ..Paint::color([255, 0, 0, 255])
    };
    surface.fill(
        &rect(0.0, 0.0, 5.0, 10.0),
        &Matrix::IDENTITY,
        Rule::NonZero,
        &paint,
        &clip,
    );
    assert_eq!(surface.pixel(2, 2), [255, 0, 0, 255]);
    assert_eq!(surface.pixel(7, 2), [0; 4]);
    assert_eq!(surface.pixel(7, 7), [0, 0, 0, 255]);
}

/// A blur keeps the sum of what is there.
#[test]
fn blurs() {
    for deviation in [0.8, 2.5, 4.0] {
        let mut surface = Surface::new(41, 41);
        for y in 15..26 {
            surface.row_mut(y)[15..26].fill([0, 0, 0, 255]);
        }
        let sum = |surface: &Surface| -> u32 {
            surface.pixels.iter().map(|pixel| u32::from(pixel[3])).sum()
        };
        let before = sum(&surface);
        apply_filter(&mut surface, &[Filter::Blur(deviation, deviation)]);
        assert!(sum(&surface).abs_diff(before) < before / 50, "{deviation}");
        assert_eq!(surface.pixel(15, 20), surface.pixel(25, 20));
        assert_eq!(surface.pixel(20, 15), surface.pixel(20, 25));
    }
}
