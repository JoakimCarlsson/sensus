//! The shapes boxes are cut to by `clip-path`.

use crate::cut::Cut;
use crate::painter::Painter;
use css::value::{Function, Value};
use css::{Property, Word};
use layout::Corners;
use layout::shape::{self, basic};
use paint::{Matrix, Outline, Rect, Rule};

/// Returns the outline of a basic shape in a box of a page. The lengths of a
/// `path()` are those of the page before it was zoomed.
pub(crate) fn shape_outline(
    function: &Function,
    around: &Rect,
    zoom: f32,
) -> Option<(Outline, Rule)> {
    if function.name != Word::PATH || zoom == 1.0 {
        return basic(function, around, None);
    }
    let (mut outline, rule) = basic(function, &Rect::default(), None)?;
    outline.transform(&Matrix {
        xx: zoom,
        yy: zoom,
        dx: around.x,
        dy: around.y,
        ..Matrix::IDENTITY
    });
    Some((outline, rule))
}

impl Painter<'_> {
    /// Returns the rectangle `clip` cuts a box to.
    pub(crate) fn clip_rect(&self, spot: u32, value: &Value) -> (Outline, Rule) {
        let border = shape::border_box(&self.spot(spot).fragment).to_rect();
        let mut outline = Outline::default();
        let Value::Function(function) = value else {
            paint::add_rect(&mut outline, &border);
            return (outline, Rule::NonZero);
        };
        let mut sides = function.items.iter().filter_map(|item| match item {
            Value::Mark(_) => None,
            item => Some(item.resolve(0.0).map(|own| own as f32)),
        });
        let mut next = |usual: f32| sides.next().flatten().unwrap_or(usual);
        let (top, right) = (next(0.0), next(border.width));
        let (bottom, left) = (next(border.height), next(0.0));
        let own = Rect::new(
            border.x + left,
            border.y + top,
            (right - left).max(0.0),
            (bottom - top).max(0.0),
        );
        paint::add_rect(&mut outline, &own);
        (outline, Rule::NonZero)
    }

    /// Returns the outline a spot is cut to by `clip-path`, in the spot.
    pub(crate) fn clip_outline(&self, spot: u32, value: &Value) -> Option<Cut> {
        let fragment = &self.spot(spot).fragment;
        let style = self.style(spot);
        let border = shape::border_box(fragment).to_rect();
        if let (Some(Value::Url(_)), Some(node)) =
            (value.items().first(), self.view.tree[fragment.id].node)
        {
            let target = self.reference(node, value)?;
            let view = &self.view.size;
            let view = (view.width.to_f64(), view.height.to_f64());
            let mut left = crate::svg::MOST_SHAPES;
            let mut cut = self.clip_element(target, border, view, 0, &mut left)?;
            let is_relative = crate::svg::attribute(target, "clipPathUnits").as_deref()
                == Some("objectBoundingBox");
            if !is_relative {
                let zoom = style.zoom as f32;
                let shift = Matrix {
                    xx: zoom,
                    yy: zoom,
                    dx: border.x,
                    dy: border.y,
                    ..Matrix::IDENTITY
                };
                cut.map(&shift, false);
            }
            return Some(cut);
        }
        let mut function = None;
        let mut box_word = None;
        for item in value.items() {
            match item {
                Value::Word(word) => box_word = Some(*word),
                Value::Function(own) => function = Some(own),
                _ => {}
            }
        }
        if function.is_none() && box_word.is_none() {
            return None;
        }
        let own = Corners::of(style, &border);
        let sides = shape::sides(&fragment.border);
        let paddings = shape::sides(&fragment.padding);
        let (around, corners) = match box_word {
            Some(Word::PADDING_BOX) => (fragment.padding_box().to_rect(), own.inside(sides)),
            Some(Word::CONTENT_BOX | Word::FILL_BOX) => {
                let both = std::array::from_fn(|at| sides[at] + paddings[at]);
                (fragment.content_box().to_rect(), own.inside(both))
            }
            Some(Word::HALF_BORDER_BOX) => {
                let halves = sides.map(|side| side / 2.0);
                let [top, right, bottom, left] = halves;
                let rect = Rect::new(
                    border.x + left,
                    border.y + top,
                    border.width - left - right,
                    border.height - top - bottom,
                );
                (rect, own.inside(halves))
            }
            Some(Word::MARGIN_BOX) => {
                let margins = shape::sides(&fragment.margin);
                let [top, right, bottom, left] = margins;
                let rect = Rect::new(
                    border.x - left,
                    border.y - top,
                    border.width + left + right,
                    border.height + top + bottom,
                );
                (rect, own.inside(margins.map(|own| -own)))
            }
            Some(Word::VIEW_BOX) => (border, own),
            _ => (border, own),
        };
        match function {
            Some(function) => {
                let (outline, rule) = shape_outline(function, &around, style.zoom as f32)?;
                Some(Cut::of(outline, rule))
            }
            None => {
                let mut outline = Outline::default();
                corners.add(&mut outline, &around);
                Some(Cut::of(outline, Rule::NonZero))
            }
        }
    }

    /// Returns the side of a style in pixels.
    pub(crate) fn px(&self, spot: u32, property: Property) -> f32 {
        self.style(spot).px(property) as f32
    }
}
