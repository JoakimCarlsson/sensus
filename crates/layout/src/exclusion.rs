//! The parts of boxes that float which lines go around, as `shape-outside`
//! says.

use crate::engine::Engine;
use crate::fragment::Fragment;
use crate::geometry::{Axes, Bounds, Len, Offset, Sides, Size};
use crate::shape::{self, Corners};
use crate::tree::BoxId;
use css::value::{Value, function_name};
use css::{Property, Word};
use paint::{Matrix, Outline, Point, Rect};

/// How far a row is kept away from the rows above and below it, so that what
/// only touches it does not count.
const TOUCH: f32 = 0.01;

/// What lines go around: for each row of pixels of the margin box of a floating
/// box, the first and last place along lines, from its corner. A row without
/// anything has its first place after its last.
#[derive(Debug)]
pub struct Area {
    /// The rows, from the start of the margin box.
    rows: Vec<(f32, f32)>,
}

impl Area {
    /// Returns the first and last place of the rows from one place to another
    /// across lines, or nothing if all of them are empty.
    pub fn extent(&self, from: Len, to: Len) -> Option<(Len, Len)> {
        let first = from.to_f32().floor().max(0.0) as usize;
        let past = to.to_f32().ceil().max(0.0) as usize;
        let past = past.max(first + 1).min(self.rows.len());
        let (min, max) = self.rows.get(first..past)?.iter().fold(
            (f32::INFINITY, f32::NEG_INFINITY),
            |(min, max), row| {
                if row.0 < row.1 {
                    (min.min(row.0), max.max(row.1))
                } else {
                    (min, max)
                }
            },
        );
        (min < max).then(|| (Len::px(min.into()), Len::px(max.into())))
    }

    /// Makes the rows of a box of a size from the edges of a shape, grown by a
    /// distance. Only the places along lines of the edges count, as a shape
    /// reaches furthest at them.
    fn of(edges: &[(Point, Point)], width: f32, height: f32, margin: f32) -> Area {
        let mut rows = vec![(f32::INFINITY, f32::NEG_INFINITY); height.ceil().max(0.0) as usize];
        for (from, to) in edges {
            let (dx, dy) = (to.x - from.x, to.y - from.y);
            let length = dx.hypot(dy);
            let lean = if length > 0.0 {
                margin * dx.abs() / length
            } else {
                0.0
            };
            let first = (from.y.min(to.y) - margin).floor().max(0.0) as usize;
            let past = (from.y.max(to.y) + margin).ceil().max(0.0) as usize;
            for (number, row) in rows.iter_mut().enumerate().take(past).skip(first) {
                let top = number as f32 + TOUCH;
                let bottom = number as f32 + 1.0 - TOUCH;
                let places = [top, bottom, top - lean, bottom + lean];
                let inner = places.map(|y| if dy == 0.0 { 0.0 } else { (y - from.y) / dy });
                for share in inner.into_iter().chain([0.0, 1.0]) {
                    let share = share.clamp(0.0, 1.0);
                    let (x, y) = (from.x + dx * share, from.y + dy * share);
                    let far = (top - y).max(y - bottom).max(0.0);
                    if far <= margin + TOUCH / 2.0 {
                        let reach = (margin * margin - far * far).max(0.0).sqrt();
                        row.0 = row.0.min(x - reach);
                        row.1 = row.1.max(x + reach);
                    }
                }
            }
        }
        for row in &mut rows {
            *row = (row.0.max(0.0), row.1.min(width));
        }
        Area { rows }
    }
}

/// Returns the radii of the corners of a margin box, from those of the border
/// box and the margins.
fn margin_corners(corners: &Corners, margins: &Sides) -> Corners {
    let [top, right, bottom, left] = shape::sides(margins);
    let grow = |radius: f32, by: f32| shape::outer_radii(&[(radius, radius); 4], by)[0].0;
    let at = |own: (f32, f32), x: f32, y: f32| (grow(own.0, x), grow(own.1, y));
    [
        at(corners[0], left, top),
        at(corners[1], right, top),
        at(corners[2], right, bottom),
        at(corners[3], left, bottom),
    ]
}

impl Engine<'_> {
    /// Returns what lines go around of a box that floats, was laid out as a
    /// fragment and is in a box of a width. Returns nothing if that is its
    /// margin box. `around` says how the lines beside it run.
    pub fn float_area(
        &self,
        id: BoxId,
        fragment: &Fragment,
        around: Axes,
        whole: Len,
    ) -> Option<Area> {
        let style = self.style(id);
        let value = style.get(Property::SHAPE_OUTSIDE);
        if value.is(Word::NONE) {
            return None;
        }
        let page = Axes::default();
        let margins = page.from_edges(&self.margins(id, page, Some(whole)));
        let margins = Sides::from_fn(|side| margins[side].unwrap_or_default());
        let border = Bounds::new(Offset::new(margins.left, margins.top), fragment.size);
        let size = Size::new(
            (fragment.size.width + margins.left + margins.right).or_zero(),
            (fragment.size.height + margins.top + margins.bottom).or_zero(),
        );
        let padding = border.inside(&fragment.border);
        let content = padding.inside(&fragment.padding);
        let mut word = None;
        let mut function = None;
        let mut picture = None;
        for item in value.items() {
            match item {
                Value::Word(own) => word = Some(*own),
                Value::Function(own) if !function_name(own.name).ends_with("-gradient") => {
                    function = Some(own);
                }
                Value::Url(_) | Value::Function(_) => picture = Some(item),
                _ => {}
            }
        }
        let margin = style.get(Property::SHAPE_MARGIN);
        let margin = margin.resolve(whole.to_f64()).unwrap_or(0.0).max(0.0) as f32;
        let mut edges: Vec<(Point, Point)> = Vec::new();
        if let Some(picture) = picture {
            let limit = style.get(Property::SHAPE_IMAGE_THRESHOLD);
            let limit = limit.share().unwrap_or(0.0).clamp(0.0, 1.0) * 255.0;
            let rect = content.to_rect();
            let pixels = (rect.width.round() as u32, rect.height.round() as u32);
            let node = self.tree[id].node;
            let surface = self.page.drawn_picture(node, picture, style, pixels)?;
            if surface.width == 0 || surface.height == 0 {
                return None;
            }
            let across = rect.width / surface.width as f32;
            let down = surface.height as f32 / rect.height;
            for row in 0..rect.height.round().max(0.0) as u32 {
                let from = (((row as f32 + 0.5) * down) as u32).min(surface.height - 1);
                let start = (from * surface.width) as usize;
                let pixels = &surface.pixels[start..start + surface.width as usize];
                let is_in = |pixel: &paint::Pixel| f64::from(pixel[3]) > limit;
                let Some(first) = pixels.iter().position(is_in) else {
                    continue;
                };
                let last = pixels.iter().rposition(is_in).unwrap_or(first);
                let top = rect.y + row as f32;
                let (left, right) = (first as f32 * across, (last as f32 + 1.0) * across);
                let [a, b] = [rect.x + left, rect.x + right];
                let corners = [(a, top), (b, top), (b, top + 1.0), (a, top + 1.0)];
                let corners = corners.map(|(x, y)| Point::new(x, y));
                for (at, from) in corners.iter().enumerate() {
                    edges.push((*from, corners[(at + 1) % 4]));
                }
            }
        } else {
            let fallback = match function {
                Some(_) => Word::MARGIN_BOX,
                None => word?,
            };
            let radii = shape::radii(style, &border.to_rect());
            let widths = shape::sides(&fragment.border);
            let (rect, corners): (Rect, Corners) = match word.unwrap_or(fallback) {
                Word::BORDER_BOX => (border.to_rect(), radii),
                Word::PADDING_BOX => (padding.to_rect(), shape::inner_radii(&radii, widths)),
                Word::CONTENT_BOX => {
                    let paddings = shape::sides(&fragment.padding);
                    let both = std::array::from_fn(|at| widths[at] + paddings[at]);
                    (content.to_rect(), shape::inner_radii(&radii, both))
                }
                _ => (
                    Bounds::new(Offset::default(), size).to_rect(),
                    margin_corners(&radii, &margins),
                ),
            };
            let outline = match function {
                Some(function) => shape::basic(function, &rect, None)?.0,
                None => {
                    let mut outline = Outline::default();
                    shape::add(&mut outline, &rect, &corners);
                    outline
                }
            };
            paint::flatten(&outline, &Matrix::IDENTITY, true, &mut |from, to| {
                edges.push((from, to));
            });
        }
        let (mut width, mut height) = (size.width.to_f32(), size.height.to_f32());
        if around.is_vertical {
            let turn = |own: Point| {
                let x = if around.is_rising {
                    height - own.y
                } else {
                    own.y
                };
                let y = if around.is_flipped {
                    width - own.x
                } else {
                    own.x
                };
                Point::new(x, y)
            };
            for edge in &mut edges {
                *edge = (turn(edge.0), turn(edge.1));
            }
            (width, height) = (height, width);
        }
        Some(Area::of(&edges, width, height, margin))
    }
}
