//! Where the shapes of a drawing are, without painting them.

use crate::painter::Painter;
use crate::svg::{Scope, attribute, bounds, link, measure, shift, transform, view_map};
use crate::{Shot, Stage};
use css::style::Style;
use css::{Property, Word};
use dom::{Namespace, NodeRef};
use layout::View;
use paint::{Matrix, Outline, Point, Rect, Rule};
use std::rc::Rc;

/// What a shape is cut to, with the map it is seen through.
#[derive(Clone, Debug)]
struct Cut {
    /// The outline.
    outline: Outline,
    /// The map from it to the drawing.
    matrix: Matrix,
    /// What is inside of it.
    rule: Rule,
}

/// An element of a drawing.
#[derive(Clone, Debug)]
pub struct Traced {
    /// The element.
    pub node: NodeRef,
    /// The map from it to the box of the drawing.
    pub matrix: Matrix,
    /// The rectangle around its shapes.
    pub fill: Option<Rect>,
    /// The rectangle around its shapes with their lines.
    pub whole: Option<Rect>,
    /// What can be pointed at, if it is a shape or text.
    outline: Option<Outline>,
    /// How much of its lines can be pointed at, as an outline.
    lines: Option<Outline>,
    /// What is inside of its outline.
    rule: Rule,
    /// What it is cut to.
    cuts: Rc<Vec<Cut>>,
}

impl Traced {
    /// Reports whether something is at a point of the box of the drawing.
    pub fn is_at(&self, x: f64, y: f64) -> bool {
        let point = Point::new(x as f32, y as f32);
        let has = |own: &Option<Outline>, rule| {
            own.as_ref()
                .is_some_and(|own| paint::contains(own, &self.matrix, rule, point))
        };
        (has(&self.outline, self.rule) || has(&self.lines, Rule::NonZero))
            && self
                .cuts
                .iter()
                .all(|cut| paint::contains(&cut.outline, &cut.matrix, cut.rule, point))
    }
}

/// Finds all elements of an `svg` element whose content has some size, those
/// painted last at the end.
pub fn trace(stage: &dyn Stage, root: NodeRef, size: (f64, f64)) -> Vec<Traced> {
    let view = View::new(stage, None);
    let shot = Shot {
        area: [0.0, 0.0, 1.0, 1.0],
        scale: 1.0,
        base: [0; 4],
    };
    let painter = Painter::new(&view, stage, &shot, false);
    let mut tracer = Tracer {
        painter: &painter,
        found: Vec::new(),
        user: None,
    };
    let (map, view) = view_map(root, size);
    tracer.children(root, &map, &Scope::new(view), &Rc::default());
    tracer.found
}

/// Goes through a drawing.
struct Tracer<'p, 'a> {
    /// Knows styles and shapes.
    painter: &'p Painter<'a>,
    /// What was found.
    found: Vec<Traced>,
    /// The `use` element that shows what is gone through.
    user: Option<NodeRef>,
}

impl Tracer<'_, '_> {
    /// Goes through the children of an element.
    fn children(&mut self, node: NodeRef, matrix: &Matrix, scope: &Scope, cuts: &Rc<Vec<Cut>>) {
        for child in self.painter.stage.children(node) {
            self.element(child, matrix, scope, cuts);
        }
    }

    /// Goes through an element.
    fn element(&mut self, node: NodeRef, matrix: &Matrix, scope: &Scope, cuts: &Rc<Vec<Cut>>) {
        let Some(element) = node.as_element() else {
            return;
        };
        let name = element.local.as_str();
        if element.namespace != Namespace::Svg || !scope.is_shown(name) {
            return;
        }
        let painter = self.painter;
        let style = painter.look(node, scope);
        if style.get(Property::DISPLAY).is(Word::NONE) {
            return;
        }
        let fill = painter.bounds_of(node, &style, scope);
        let matrix = matrix.after(&transform(&style, fill.as_ref(), scope.view));
        let mut cuts = cuts.clone();
        if let Some(clip) = painter.svg_clip(node, &style, fill.as_ref(), scope) {
            for (outline, rule) in clip.outlines() {
                cuts = add_cut(&cuts, outline, matrix, rule);
            }
        }
        self.add(node, &style, &matrix, scope, fill, &cuts);
        let inner = scope.inside(&style);
        match name {
            "g" | "a" | "switch" => self.children(node, &matrix, &inner, &cuts),
            "use" => self.used(node, &style, &matrix, scope, &cuts),
            "svg" => self.inner_view(node, &style, &matrix, &inner, (None, None), &cuts),
            _ => {}
        }
    }

    /// Notes an element.
    fn add(
        &mut self,
        node: NodeRef,
        style: &Rc<Style>,
        matrix: &Matrix,
        scope: &Scope,
        fill: Option<Rect>,
        cuts: &Rc<Vec<Cut>>,
    ) {
        let painter = self.painter;
        let shape = crate::svg::outline(node, style, scope.view);
        let has_lines = !style.get(Property::STROKE).is(Word::NONE);
        let lines = shape.as_ref().filter(|_| has_lines).and_then(|own| {
            let pen = painter.pen(node, style, own, scope);
            (pen.width > 0.0).then(|| paint::stroke(own, &pen, 1.0))
        });
        let around = lines.as_ref().and_then(bounds);
        let whole = match (fill, around) {
            (Some(fill), Some(around)) => Some(fill.joined(&around)),
            (fill, around) => fill.or(around),
        };
        let is_visible = style.word(Property::VISIBILITY) == Word::VISIBLE;
        let is_filled = !style.get(Property::FILL).is(Word::NONE);
        let (takes_fill, takes_lines) = match style.word(Property::POINTER_EVENTS) {
            Word::NONE => (false, false),
            Word::ALL | Word::BOUNDING_BOX => (true, true),
            Word::FILL => (true, false),
            Word::STROKE => (false, true),
            Word::PAINTED => (is_filled, has_lines),
            Word::VISIBLEFILL => (is_visible, false),
            Word::VISIBLESTROKE => (false, is_visible),
            Word::VISIBLE => (is_visible, is_visible),
            _ => (is_visible && is_filled, is_visible && has_lines),
        };
        let is_box = matches!(
            node.as_element().map(|own| own.local.as_str()),
            Some("text" | "image" | "foreignObject")
        );
        let solid = shape.or_else(|| {
            let fill = fill.filter(|_| is_box)?;
            let mut own = Outline::default();
            paint::add_rect(&mut own, &fill);
            Some(own)
        });
        self.found.push(Traced {
            node: self.user.unwrap_or(node),
            matrix: *matrix,
            fill,
            whole,
            outline: solid.filter(|_| takes_fill),
            lines: lines.filter(|_| takes_lines),
            rule: match style.word(Property::FILL_RULE) {
                Word::EVENODD => Rule::EvenOdd,
                _ => Rule::NonZero,
            },
            cuts: cuts.clone(),
        });
    }

    /// Goes through what a `use` element refers to.
    fn used(
        &mut self,
        node: NodeRef,
        style: &Rc<Style>,
        matrix: &Matrix,
        scope: &Scope,
        cuts: &Rc<Vec<Cut>>,
    ) {
        let to = link(node).and_then(|own| self.painter.stage.target(Some(node), &own));
        let Some(to) = to.filter(|to| *to != node) else {
            return;
        };
        let read = |name: &str, whole: f64| {
            attribute(node, name).and_then(|own| measure(&own, whole, style.font_size()))
        };
        let (x, y) = (
            read("x", scope.view.0).unwrap_or(0.0),
            read("y", scope.view.1).unwrap_or(0.0),
        );
        let matrix = matrix.after(&shift(x, y));
        let inner = scope.deeper(style);
        let before = self.user;
        self.user = before.or(Some(node));
        let name = to.as_element().map(|own| own.local.as_str());
        if matches!(name, Some("symbol" | "svg")) && inner.is_shown("svg") {
            let own = self.painter.look(to, &inner);
            let size = (read("width", scope.view.0), read("height", scope.view.1));
            let map = matrix.after(&transform(&own, None, scope.view));
            self.inner_view(to, &own, &map, &inner, size, cuts);
        } else {
            self.element(to, &matrix, &inner, cuts);
        }
        self.user = before;
    }

    /// Goes through an `svg` or `symbol` element in another one.
    fn inner_view(
        &mut self,
        node: NodeRef,
        style: &Rc<Style>,
        matrix: &Matrix,
        scope: &Scope,
        size: (Option<f64>, Option<f64>),
        cuts: &Rc<Vec<Cut>>,
    ) {
        let read = |property: Property, whole: f64| style.get(property).resolve(whole);
        let width = size.0.or(read(Property::WIDTH, scope.view.0));
        let height = size.1.or(read(Property::HEIGHT, scope.view.1));
        let room = (
            width.unwrap_or(scope.view.0),
            height.unwrap_or(scope.view.1),
        );
        if room.0 <= 0.0 || room.1 <= 0.0 {
            return;
        }
        let matrix = matrix.after(&shift(
            read(Property::X, scope.view.0).unwrap_or(0.0),
            read(Property::Y, scope.view.1).unwrap_or(0.0),
        ));
        let (map, view) = view_map(node, room);
        let mut inner = scope.inside(style);
        inner.view = view;
        let cuts = if style.word(Property::OVERFLOW_X) == Word::VISIBLE {
            cuts.clone()
        } else {
            let mut outline = Outline::default();
            let whole = Rect::new(0.0, 0.0, room.0 as f32, room.1 as f32);
            paint::add_rect(&mut outline, &whole);
            add_cut(cuts, outline, matrix, Rule::NonZero)
        };
        self.children(node, &matrix.after(&map), &inner, &cuts);
    }
}

/// Returns what something is cut to with one more outline.
fn add_cut(cuts: &[Cut], outline: Outline, matrix: Matrix, rule: Rule) -> Rc<Vec<Cut>> {
    let mut all = cuts.to_vec();
    all.push(Cut {
        outline,
        matrix,
        rule,
    });
    Rc::new(all)
}
