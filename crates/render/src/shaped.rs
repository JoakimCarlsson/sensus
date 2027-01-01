//! Boxes whose borders, shadows, backgrounds and content follow `border-shape`.

use crate::border::dashes;
use crate::decor::{Boxes, Shadow};
use crate::outline::shape_outline;
use crate::painter::Painter;
use css::style::Style;
use css::value::{Function, Value};
use css::{Property, Word};
use layout::geometry::Axes;
use layout::shape;
use paint::{Area, Blend, Clip, Filter, Join, Matrix, Outline, Paint, Rect, Rule, Stroke};

/// How far a pointed corner of a shaped border may reach.
const MITER_LIMIT: f32 = 1000.0;

/// The styles of borders, clockwise from the top.
const STYLES: [Property; 4] = [
    Property::BORDER_TOP_STYLE,
    Property::BORDER_RIGHT_STYLE,
    Property::BORDER_BOTTOM_STYLE,
    Property::BORDER_LEFT_STYLE,
];

/// The colors of borders.
const COLORS: [Property; 4] = [
    Property::BORDER_TOP_COLOR,
    Property::BORDER_RIGHT_COLOR,
    Property::BORDER_BOTTOM_COLOR,
    Property::BORDER_LEFT_COLOR,
];

/// An edge of a shaped border: everything inside of an outline, and what is
/// within some distance of it, or without that if the distance is negative.
pub(crate) struct Edge {
    /// The outline of the shape.
    outline: Outline,
    /// What of the outline is inside.
    rule: Rule,
    /// How far beyond the outline the edge is.
    reach: f32,
}

/// The shaped border of a box.
pub(crate) struct Shaped {
    /// Where the border starts from the outside.
    pub outer: Edge,
    /// Where it ends.
    pub inner: Edge,
    /// Whether the border is a line along one shape.
    is_stroked: bool,
    /// The width of the side the border takes after.
    width: f32,
    /// The style of that side.
    look: Word,
    /// Its color.
    pub color: [u8; 4],
}

/// Returns the pen that draws a band of some width along a shape.
fn pen(width: f32) -> Stroke {
    Stroke {
        width,
        join: Join::Miter,
        miter_limit: MITER_LIMIT,
        ..Stroke::default()
    }
}

/// Returns how much a matrix makes things larger.
fn scale_of(matrix: &Matrix) -> f32 {
    matrix.xx.hypot(matrix.yx).max(1e-3)
}

impl Edge {
    /// Returns a rectangle around the edge, moved out by `grow`.
    pub(crate) fn bounds(&self, grow: f32) -> Rect {
        let around = |outline: &Outline| {
            outline.bounds().map_or_else(Rect::default, |(low, high)| {
                Rect::new(low.x, low.y, high.x - low.x, high.y - low.y)
            })
        };
        let own = around(&self.outline);
        let reach = self.reach + grow;
        if reach <= 0.0 {
            return own;
        }
        own.joined(&around(&paint::stroke(
            &self.outline,
            &pen(reach * 2.0),
            1.0,
        )))
    }

    /// Returns what of a clip is inside of the edge, moved out by `grow`.
    pub(crate) fn region(&self, before: &Clip, grow: f32, matrix: &Matrix) -> Clip {
        let inside = before.within(&self.outline, matrix, self.rule, true);
        let reach = self.reach + grow;
        if reach == 0.0 || before.is_recorded {
            return inside;
        }
        let band = paint::stroke(&self.outline, &pen(reach.abs() * 2.0), scale_of(matrix));
        let band = before.within(&band, matrix, Rule::NonZero, true);
        if reach > 0.0 {
            before.any(&[inside, band])
        } else {
            inside.without(&band)
        }
    }
}

/// Returns the side a shaped border takes its width, style and color from: the
/// first that has a border, going from the start of the block over the start of
/// lines to their ends.
fn relevant_side(style: &Style) -> usize {
    let axes = Axes::of(style);
    let sides = axes.sides();
    let (start, end) = if axes.is_reversed {
        (sides.right, sides.left)
    } else {
        (sides.left, sides.right)
    };
    [sides.start, start, sides.end, end]
        .into_iter()
        .find(|side| !matches!(style.word(STYLES[*side]), Word::NONE | Word::HIDDEN))
        .unwrap_or(sides.start)
}

/// Returns the box a shape is measured in.
fn reference_box(word: Word, boxes: &Boxes, margins: [f32; 4]) -> Rect {
    let moved = |[top, right, bottom, left]: [f32; 4]| {
        let own = boxes.border;
        Rect::new(
            own.x + left,
            own.y + top,
            (own.width - left - right).max(0.0),
            (own.height - top - bottom).max(0.0),
        )
    };
    match word {
        Word::PADDING_BOX => boxes.padding,
        Word::CONTENT_BOX | Word::FILL_BOX => boxes.content,
        Word::HALF_BORDER_BOX => moved(boxes.sides.map(|side| side / 2.0)),
        Word::MARGIN_BOX => moved(margins.map(|margin| -margin)),
        _ => boxes.border,
    }
}

impl Painter<'_> {
    /// Returns the shaped border of a box, or nothing if it has none.
    pub(crate) fn shaped(&self, spot: u32, boxes: &Boxes) -> Option<Shaped> {
        let style = self.style(spot);
        let value = style.get(Property::BORDER_SHAPE);
        if value.is(Word::NONE) {
            return None;
        }
        let mut shapes: Vec<(&Function, Option<Word>)> = Vec::new();
        for item in value.items() {
            match item {
                Value::Function(function) => shapes.push((function, None)),
                Value::Word(word) => shapes.last_mut()?.1 = Some(*word),
                _ => {}
            }
        }
        let margins = shape::sides(&self.spot(spot).fragment.margin);
        let edge = |(function, word): (&Function, Option<Word>), usual: Word, reach: f32| {
            let around = reference_box(word.unwrap_or(usual), boxes, margins);
            let (outline, rule) = shape_outline(function, &around, style.zoom as f32)?;
            Some(Edge {
                outline,
                rule,
                reach,
            })
        };
        let side = relevant_side(style);
        let width = boxes.sides[side];
        let (outer, inner, is_stroked) = match shapes[..] {
            [only] => (
                edge(only, Word::HALF_BORDER_BOX, width / 2.0)?,
                edge(only, Word::HALF_BORDER_BOX, -width / 2.0)?,
                true,
            ),
            [outer, inner] => (
                edge(outer, Word::BORDER_BOX, 0.0)?,
                edge(inner, Word::PADDING_BOX, 0.0)?,
                false,
            ),
            _ => return None,
        };
        Some(Shaped {
            outer,
            inner,
            is_stroked,
            width,
            look: style.word(STYLES[side]),
            color: style.rgba(COLORS[side]).0,
        })
    }

    /// Returns the clip that lets only what is inside of an edge be seen.
    fn edge_clip(&mut self, edge: &Edge, grow: f32, matrix: &Matrix) -> Clip {
        let before = self.layer().clips.last().expect("there is always one");
        edge.region(before, grow, matrix)
    }

    /// Returns the clip for the content of a box with a shaped border, or nothing
    /// for other boxes.
    pub(crate) fn shaped_content(&self, spot: u32, before: &Clip, matrix: &Matrix) -> Option<Clip> {
        if self.style(spot).get(Property::BORDER_SHAPE).is(Word::NONE) {
            return None;
        }
        let shaped = self.shaped(spot, &self.boxes(spot, matrix))?;
        Some(shaped.inner.region(before, 0.0, matrix))
    }

    /// Returns the clip for the changed backdrop of a box with a shaped border,
    /// or nothing for other boxes.
    pub(crate) fn shaped_backdrop(&mut self, spot: u32, matrix: &Matrix) -> Option<Clip> {
        if self.style(spot).get(Property::BORDER_SHAPE).is(Word::NONE) {
            return None;
        }
        let shaped = self.shaped(spot, &self.boxes(spot, matrix))?;
        Some(self.edge_clip(&shaped.outer, 0.0, matrix))
    }

    /// Returns a rectangle around the shaped border of a box, in the box.
    pub(crate) fn shaped_bounds(&self, spot: u32) -> Option<Rect> {
        let shaped = self.shaped(spot, &self.boxes(spot, &Matrix::IDENTITY))?;
        Some(shaped.outer.bounds(0.0))
    }

    /// Fills what is inside of one edge and outside of another.
    fn ring(&mut self, outer: (&Edge, f32), inner: (&Edge, f32), paint: &Paint, matrix: &Matrix) {
        let outside = self.edge_clip(outer.0, outer.1, matrix);
        let hole = inner.0.region(&outside, inner.1, matrix);
        let bounds = outer.0.bounds(outer.1);
        self.within_clip(outside.without(&hole), |painter| {
            painter.fill_rect(&bounds, matrix, paint);
        });
    }

    /// Paints a shaped border.
    pub(crate) fn shaped_border(&mut self, shaped: &Shaped, matrix: &Matrix) {
        if shaped.color[3] == 0 {
            return;
        }
        let paint = Paint::color(shaped.color);
        if !shaped.is_stroked {
            return self.ring((&shaped.outer, 0.0), (&shaped.inner, 0.0), &paint, matrix);
        }
        if matches!(shaped.look, Word::NONE | Word::HIDDEN) {
            return;
        }
        let width = shaped.width;
        if width <= 0.0 {
            return;
        }
        let outline = &shaped.outer.outline;
        let scale = scale_of(matrix);
        match shaped.look {
            Word::DASHED | Word::DOTTED => {
                let around = shaped.outer.bounds(-shaped.outer.reach);
                let length = (around.width + around.height) * 2.0;
                let dashed = dashes(length, width, shaped.look == Word::DOTTED);
                let made = paint::stroke(outline, &dashed, scale);
                self.fill(&made, matrix, Rule::NonZero, &paint);
            }
            Word::DOUBLE if width >= 3.0 => {
                let whole = paint::stroke(outline, &pen(width), scale);
                let gap = paint::stroke(outline, &pen(width / 3.0), scale);
                let before = self.layer().clips.last().expect("there is always one");
                let whole_clip = before.within(&whole, matrix, Rule::NonZero, true);
                let gap_clip = whole_clip.within(&gap, matrix, Rule::NonZero, true);
                self.within_clip(whole_clip.without(&gap_clip), |painter| {
                    painter.fill(&whole, matrix, Rule::NonZero, &paint);
                });
            }
            _ => {
                let made = paint::stroke(outline, &pen(width), scale);
                self.fill(&made, matrix, Rule::NonZero, &paint);
            }
        }
    }

    /// Paints the outline of a box with a shaped border, `offset` away from it.
    pub(crate) fn shaped_outline(
        &mut self,
        shaped: &Shaped,
        (offset, width): (f32, f32),
        look: Word,
        color: [u8; 4],
        matrix: &Matrix,
    ) {
        if color[3] == 0 {
            return;
        }
        let paint = Paint::color(color);
        let edge = &shaped.outer;
        let ring = |painter: &mut Self, from: f32, to: f32| {
            painter.ring((edge, to), (edge, from), &paint, matrix);
        };
        match look {
            Word::DASHED | Word::DOTTED => {
                let middle = (edge.reach + offset + width / 2.0).abs();
                let around = edge.bounds(-edge.reach);
                let length = (around.width + around.height) * 2.0;
                let mut dashed = dashes(length, width, look == Word::DOTTED);
                dashed.width = middle * 2.0 + width;
                let made = paint::stroke(&edge.outline, &dashed, scale_of(matrix));
                let outside = self.edge_clip(edge, offset + width, matrix);
                let hole = edge.region(&outside, offset, matrix);
                self.within_clip(outside.without(&hole), |painter| {
                    painter.fill(&made, matrix, Rule::NonZero, &paint);
                });
            }
            Word::DOUBLE if width >= 3.0 => {
                ring(self, offset, offset + width / 3.0);
                ring(self, offset + width * 2.0 / 3.0, offset + width);
            }
            _ => ring(self, offset, offset + width),
        }
    }

    /// Paints a shadow of a shaped border: one cast by what the outer edge holds,
    /// or one inside of the inner edge.
    pub(crate) fn shaped_shadow(
        &mut self,
        shadow: &Shadow<'_>,
        shaped: &Shaped,
        matrix: &Matrix,
        style: &Style,
    ) {
        let Some(paint) = self.color(shadow.color, style) else {
            return;
        };
        let (edge, spread) = if shadow.is_inset {
            (&shaped.inner, -shadow.spread)
        } else {
            (&shaped.outer, shadow.spread)
        };
        let moved = matrix.after(&Matrix {
            dx: shadow.x,
            dy: shadow.y,
            ..Matrix::IDENTITY
        });
        let deviation = shadow.blur * scale_of(matrix) / 2.0;
        let far = (deviation * 3.0).ceil() as i32;
        let seen = self.clip_area();
        let seen = Area::new(
            seen.left - far,
            seen.top - far,
            seen.right + far,
            seen.bottom + far,
        );
        let bounds = if shadow.is_inset {
            edge.bounds(0.0)
                .grown(shadow.blur * 1.5 + shadow.x.abs().max(shadow.y.abs()))
        } else {
            let own = edge.bounds(spread);
            let at = Rect::new(own.x + shadow.x, own.y + shadow.y, own.width, own.height);
            at.grown(shadow.blur * 1.5)
        };
        let area = Area::around(&bounds.mapped(matrix).grown(1.0)).shared(&seen);
        let made = self.apart(area, |painter| {
            let local = Matrix {
                dx: moved.dx - area.left as f32,
                dy: moved.dy - area.top as f32,
                ..moved
            };
            let held = painter.edge_clip(edge, spread, &local);
            let cast = if shadow.is_inset {
                let all = painter.layer().clips.last().expect("there is always one");
                all.without(&held)
            } else {
                held
            };
            let (width, height) = (area.width() as f32, area.height() as f32);
            painter.within_clip(cast, |painter| {
                let all = Rect::new(0.0, 0.0, width, height);
                painter.fill_rect(&all, &Matrix::IDENTITY, &paint);
            });
        });
        let Some((mut surface, at)) = made else {
            return;
        };
        if deviation >= 0.05 {
            paint::apply_filter(&mut surface, &[Filter::Blur(deviation, deviation)]);
        }
        let own = self.edge_clip(edge, 0.0, matrix);
        let clip = if shadow.is_inset {
            own
        } else {
            let before = self.layer().clips.last().expect("there is always one");
            before.without(&own)
        };
        self.within_clip(clip, |painter| painter.draw(surface, at, 1.0, Blend::Over));
    }
}
