//! Shapes of SVG.

use crate::cut::Cut;
use crate::painter::Painter;
use css::style::Style;
use css::value::Value;
use css::{Property, Word};
use dom::{Atom, Namespace, NodeRef};
use layout::shaping::{Direction, Spacing};
use layout::view::{origin, own_transform};
use paint::{Area, Blend, Cap, Extend, Gradient, Join, Matrix, Outline, Paint, Point, Projection};
use paint::{Rect, Rule, Run, Segment, Shape, Source, Stroke, Surface, Tile};
use std::rc::Rc;
use std::sync::Arc;

/// How deep elements may refer to each other.
const DEEPEST: u32 = 24;

/// The most shapes that are read for the cut of one element.
pub(crate) const MOST_SHAPES: u32 = 4096;

/// Where something is drawn.
#[derive(Clone)]
pub(crate) struct Scope {
    /// The style of what is around it, if that is not its parent.
    around: Option<Rc<Style>>,
    /// The size percentages are of.
    pub(crate) view: (f64, f64),
    /// How many elements referred to others so far.
    depth: u32,
}

impl Scope {
    /// Reports whether elements with a name are shown this deep.
    pub(crate) fn is_shown(&self, name: &str) -> bool {
        self.depth <= DEEPEST
            && !matches!(
                name,
                "defs"
                    | "clipPath"
                    | "mask"
                    | "linearGradient"
                    | "radialGradient"
                    | "pattern"
                    | "marker"
                    | "symbol"
                    | "title"
                    | "desc"
                    | "style"
                    | "script"
                    | "metadata"
                    | "filter"
                    | "stop"
            )
    }

    /// Returns the one for what is in an element with a style.
    pub(crate) fn inside(&self, style: &Rc<Style>) -> Scope {
        Scope {
            around: self.around.as_ref().map(|_| style.clone()),
            ..self.clone()
        }
    }

    /// Returns the one for what an element with a style refers to.
    pub(crate) fn deeper(&self, style: &Rc<Style>) -> Scope {
        Scope {
            around: Some(style.clone()),
            view: self.view,
            depth: self.depth + 1,
        }
    }

    /// Makes one for something in a room.
    pub(crate) fn new(view: (f64, f64)) -> Scope {
        Scope {
            around: None,
            view,
            depth: 0,
        }
    }
}

/// Returns an attribute.
pub fn attribute(node: NodeRef, name: &str) -> Option<String> {
    let element = node.as_element()?;
    element
        .attribute(Atom::new(name))
        .map(|value| value.to_string())
}

/// Returns the address an element refers to.
pub(crate) fn link(node: NodeRef) -> Option<String> {
    let element = node.as_element()?;
    let attributes = element.attributes();
    let mut old = None;
    for each in attributes
        .iter()
        .filter(|each| each.local.as_str() == "href")
    {
        if each.namespace == Namespace::None {
            return Some(each.value.to_string());
        }
        old = Some(each.value.to_string());
    }
    old.or_else(|| attribute(node, "xlink:href"))
}

/// Reads all numbers of a text.
pub fn numbers(text: &str) -> Vec<f64> {
    let mut found = Vec::new();
    let bytes = text.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        let start = at;
        if matches!(bytes[at], b'+' | b'-') {
            at += 1;
        }
        let mut has_dot = false;
        while at < bytes.len() && (bytes[at].is_ascii_digit() || bytes[at] == b'.' && !has_dot) {
            has_dot |= bytes[at] == b'.';
            at += 1;
        }
        let power = at;
        if at < bytes.len() && matches!(bytes[at], b'e' | b'E') {
            at += 1;
            if at < bytes.len() && matches!(bytes[at], b'+' | b'-') {
                at += 1;
            }
            let digits = at;
            while at < bytes.len() && bytes[at].is_ascii_digit() {
                at += 1;
            }
            if at == digits {
                at = power;
            }
        }
        match text[start..at].parse() {
            Ok(number) => found.push(number),
            Err(_) => at = start + 1,
        }
        while at < bytes.len() && !text.is_char_boundary(at) {
            at += 1;
        }
    }
    found
}

/// Reads a length. `whole` is what percentages are of.
pub(crate) fn measure(text: &str, whole: f64, font_size: f64) -> Option<f64> {
    let text = text.trim();
    let font_unit = ["rem", "em", "ex"]
        .iter()
        .find_map(|unit| text.strip_suffix(unit).map(str::len));
    let end = font_unit
        .or_else(|| {
            text.find(|c: char| c == '%' || c.is_ascii_alphabetic() && !matches!(c, 'e' | 'E'))
        })
        .unwrap_or(text.len());
    let number: f64 = text[..end].trim().parse().ok()?;
    Some(match &text[end..] {
        "%" => number * whole / 100.0,
        "em" | "rem" => number * font_size,
        "ex" => number * font_size / 2.0,
        "in" => number * 96.0,
        "cm" => number * 96.0 / 2.54,
        "mm" => number * 96.0 / 25.4,
        "pt" => number * 4.0 / 3.0,
        "pc" => number * 16.0,
        _ => number,
    })
}

/// Returns a map that moves everything.
pub(crate) fn shift(x: f64, y: f64) -> Matrix {
    Matrix {
        dx: x as f32,
        dy: y as f32,
        ..Matrix::IDENTITY
    }
}

/// Returns a map that makes everything larger.
fn scale(x: f64, y: f64) -> Matrix {
    Matrix {
        xx: x as f32,
        yy: y as f32,
        ..Matrix::IDENTITY
    }
}

/// Returns the map `transform` stands for.
pub(crate) fn transform(style: &Style, bounds: Option<&Rect>, view: (f64, f64)) -> Matrix {
    if !layout::tree::is_transformed(style) {
        return Matrix::IDENTITY;
    }
    let is_own = matches!(
        style.word(Property::TRANSFORM_BOX),
        Word::FILL_BOX | Word::CONTENT_BOX | Word::STROKE_BOX | Word::BORDER_BOX
    );
    let is_stroked = matches!(
        style.word(Property::TRANSFORM_BOX),
        Word::STROKE_BOX | Word::BORDER_BOX
    ) && !style.get(Property::STROKE).is(Word::NONE)
        && style.word(Property::VECTOR_EFFECT) != Word::NON_SCALING_STROKE;
    let pen = if is_stroked {
        style.px(Property::STROKE_WIDTH).max(0.0) as f32
    } else {
        0.0
    };
    let (at, size) = match bounds.filter(|_| is_own).map(|own| own.grown(pen / 2.0)) {
        Some(own) => (
            (f64::from(own.x), f64::from(own.y)),
            (f64::from(own.width), f64::from(own.height)),
        ),
        None => ((0.0, 0.0), view),
    };
    let map = own_transform(style, size, None).plane();
    let (x, y, _) = origin(style.get(Property::TRANSFORM_ORIGIN), size);
    let (x, y) = (x + at.0, y + at.1);
    let [xx, yx, xy, yy, dx, dy] = map.map(|own| own as f32);
    let own = Matrix {
        xx,
        yx,
        xy,
        yy,
        dx,
        dy,
    };
    shift(x, y).after(&own).after(&shift(-x, -y))
}

/// Returns how wide the stroke of an element is, which may be written as a
/// number without a unit.
fn stroke_width(style: &Style) -> f32 {
    let value = style.get(Property::STROKE_WIDTH);
    let width = value.number().or_else(|| value.resolve(0.0));
    width.unwrap_or(1.0).max(0.0) as f32
}

/// Returns the map from the box an element names to the room it has, and the
/// size of that box.
pub fn view_map(node: NodeRef, room: (f64, f64)) -> (Matrix, (f64, f64)) {
    let view = attribute(node, "viewBox").map(|view| numbers(&view));
    let Some([x, y, width, height]) = view.and_then(|view| <[f64; 4]>::try_from(view).ok()) else {
        return (Matrix::IDENTITY, room);
    };
    if width < 0.0 || height < 0.0 {
        return (Matrix::IDENTITY, room);
    }
    if width == 0.0 || height == 0.0 {
        return (scale(0.0, 0.0), (width, height));
    }
    let ratio = attribute(node, "preserveAspectRatio").unwrap_or_default();
    let (map, _) = fit(&ratio, (width, height), room);
    (map.after(&shift(-x, -y)), (width, height))
}

/// Returns the map that fits something into a room, and whether it may stick
/// out.
pub(crate) fn fit(ratio: &str, (width, height): (f64, f64), room: (f64, f64)) -> (Matrix, bool) {
    let (across, down) = (room.0 / width, room.1 / height);
    if ratio.contains("none") {
        return (scale(across, down), false);
    }
    let is_slice = ratio.contains("slice");
    let by = if is_slice {
        across.max(down)
    } else {
        across.min(down)
    };
    let place = |low: &str, high: &str, free: f64| {
        if ratio.contains(low) {
            0.0
        } else if ratio.contains(high) {
            free
        } else {
            free / 2.0
        }
    };
    let x = place("xMin", "xMax", room.0 - width * by);
    let y = place("YMin", "YMax", room.1 - height * by);
    (shift(x, y).after(&scale(by, by)), is_slice)
}

/// Adds an outline after a map.
fn append(outline: &mut Outline, mut other: Outline, matrix: &Matrix) {
    other.transform(matrix);
    outline.segments.append(&mut other.segments);
}

/// Returns the rectangle around an outline.
pub(crate) fn bounds(outline: &Outline) -> Option<Rect> {
    let (low, high) = outline.bounds()?;
    Some(Rect::new(low.x, low.y, high.x - low.x, high.y - low.y))
}

/// Returns the outline of points.
fn points(text: &str, is_closed: bool) -> Outline {
    let mut outline = Outline::default();
    for pair in numbers(text).chunks_exact(2) {
        let point = Point::new(pair[0] as f32, pair[1] as f32);
        outline.segments.push(if outline.segments.is_empty() {
            Segment::Move(point)
        } else {
            Segment::Line(point)
        });
    }
    if is_closed && !outline.segments.is_empty() {
        outline.segments.push(Segment::Close);
    }
    outline
}

/// Returns the outline of an element that is a shape.
pub fn outline(node: NodeRef, style: &Style, view: (f64, f64)) -> Option<Outline> {
    let element = node.as_element()?;
    let whole = (view.0.hypot(view.1)) / std::f64::consts::SQRT_2;
    let read = |property: Property, whole: f64| style.get(property).resolve(whole);
    let plain = |name: &str, whole: f64| {
        let text = attribute(node, name);
        text.and_then(|text| measure(&text, whole, style.font_size()))
            .unwrap_or(0.0)
    };
    let mut outline = Outline::default();
    match element.local.as_str() {
        "path" => {
            let value = style.get(Property::D);
            let text = value.as_function().and_then(|own| {
                own.items.iter().find_map(|item| match item {
                    Value::Text(text) => Some(text),
                    _ => None,
                })
            })?;
            outline = paint::read_commands(text).0;
        }
        "rect" => {
            let (width, height) = (
                read(Property::WIDTH, view.0).unwrap_or(0.0),
                read(Property::HEIGHT, view.1).unwrap_or(0.0),
            );
            if width <= 0.0 || height <= 0.0 {
                return Some(outline);
            }
            let (x, y) = (
                read(Property::X, view.0).unwrap_or(0.0),
                read(Property::Y, view.1).unwrap_or(0.0),
            );
            let rect = Rect::new(x as f32, y as f32, width as f32, height as f32);
            let (across, down) = (read(Property::RX, view.0), read(Property::RY, view.1));
            let across_own = across.or(down).unwrap_or(0.0).clamp(0.0, width / 2.0);
            let down_own = down.or(across).unwrap_or(0.0).clamp(0.0, height / 2.0);
            if across_own > 0.0 && down_own > 0.0 {
                let own = (across_own as f32, down_own as f32);
                paint::add_round_rect(&mut outline, &rect, [own; 4]);
            } else {
                paint::add_rect(&mut outline, &rect);
            }
        }
        "circle" | "ellipse" => {
            let center = Point::new(
                read(Property::CX, view.0).unwrap_or(0.0) as f32,
                read(Property::CY, view.1).unwrap_or(0.0) as f32,
            );
            let (across, down) = if element.local.as_str() == "circle" {
                let own = read(Property::R, whole).unwrap_or(0.0);
                (own, own)
            } else {
                let (across, down) = (read(Property::RX, view.0), read(Property::RY, view.1));
                (
                    across.or(down).unwrap_or(0.0),
                    down.or(across).unwrap_or(0.0),
                )
            };
            if across <= 0.0 || down <= 0.0 {
                return Some(outline);
            }
            let radii = (across as f32, down as f32);
            paint::add_ellipse(&mut outline, center, radii, 0.0, 0.0, std::f64::consts::TAU);
            outline.segments.push(Segment::Close);
        }
        "line" => {
            let (from, to) = (
                Point::new(plain("x1", view.0) as f32, plain("y1", view.1) as f32),
                Point::new(plain("x2", view.0) as f32, plain("y2", view.1) as f32),
            );
            outline.segments = vec![Segment::Move(from), Segment::Line(to)];
        }
        "polyline" => outline = points(&attribute(node, "points")?, false),
        "polygon" => outline = points(&attribute(node, "points")?, true),
        _ => return None,
    }
    Some(outline)
}

/// Returns the points markers are at, with the angle of the line there, the
/// first and the last one at the ends.
fn corners(outline: &Outline) -> Vec<(Point, f32)> {
    let mut found: Vec<(Point, Option<Point>, Option<Point>)> = Vec::new();
    let mut start = 0;
    let way = |from: Point, to: Point| {
        let own = Point::new(to.x - from.x, to.y - from.y);
        (own.x != 0.0 || own.y != 0.0).then_some(own)
    };
    for segment in &outline.segments {
        let last = found.last().map_or(Point::new(0.0, 0.0), |own| own.0);
        let (to, leaves, comes) = match *segment {
            Segment::Move(to) => {
                start = found.len();
                found.push((to, None, None));
                continue;
            }
            Segment::Line(to) => (to, way(last, to), way(last, to)),
            Segment::Quad(one, to) => (to, way(last, one), way(one, to)),
            Segment::Cubic(one, two, to) => (
                to,
                way(last, one).or(way(last, two)),
                way(two, to).or(way(one, to)),
            ),
            Segment::Close => {
                let to = found.get(start).map_or(last, |own| own.0);
                (to, way(last, to), way(last, to))
            }
        };
        if let Some(before) = found.last_mut() {
            before.2 = leaves;
        }
        let after = matches!(segment, Segment::Close)
            .then(|| found.get(start).and_then(|own| own.2))
            .flatten();
        found.push((to, comes, after));
    }
    found
        .into_iter()
        .map(|(point, comes, leaves)| {
            let angle = |own: Point| own.y.atan2(own.x);
            let own = match (comes, leaves) {
                (Some(one), Some(other)) => {
                    let (one, other) = (angle(one), angle(other));
                    (one.sin() + other.sin()).atan2(one.cos() + other.cos())
                }
                (Some(own), None) | (None, Some(own)) => angle(own),
                (None, None) => 0.0,
            };
            (point, own)
        })
        .collect()
}

/// Glyphs of a text with where they are and the style they are in.
struct Written {
    /// The style.
    style: Rc<Style>,
    /// The element, for what it refers to.
    node: NodeRef,
    /// The glyphs by font.
    pieces: Vec<(Rc<layout::Used>, f32, Vec<(u16, Point)>)>,
}

/// Where the next letter of a text goes.
#[derive(Default)]
struct Cursor {
    /// To the right.
    x: f64,
    /// Down.
    y: f64,
    /// The first part of what is aligned together, and where it starts.
    chunk: (usize, f64),
    /// Whether the last letter was a space.
    after_space: bool,
}

impl Painter<'_> {
    /// Returns the style of an element of a drawing.
    pub(crate) fn look(&self, node: NodeRef, scope: &Scope) -> Rc<Style> {
        match &scope.around {
            Some(around) => self.stage.style_in(node, around),
            None => self.stage.style(node),
        }
    }

    /// Draws an `svg` element that has some size. The shapes in it are not
    /// made larger by its `zoom` themselves, so all of it is.
    pub(crate) fn drawing(&mut self, root: NodeRef, size: (f64, f64), matrix: &Matrix) {
        let zoom = self.stage.style(root).zoom;
        let (map, view) = view_map(root, (size.0 / zoom, size.1 / zoom));
        let map = matrix.after(&scale(zoom, zoom)).after(&map);
        self.children(root, &map, &Scope::new(view), None);
    }

    /// Draws all elements in one. `around` is the style they inherit from, if
    /// that is not the one of their parent.
    fn children(
        &mut self,
        node: NodeRef,
        matrix: &Matrix,
        scope: &Scope,
        around: Option<&Rc<Style>>,
    ) {
        let scope = Scope {
            around: around.cloned(),
            ..scope.clone()
        };
        for child in self.stage.children(node) {
            self.element(child, matrix, &scope);
        }
    }

    /// Draws an element another one refers to, wherever it is.
    pub(crate) fn referred(&mut self, target: NodeRef, matrix: &Matrix) {
        let area = self.clip_area();
        let view = (f64::from(area.width()), f64::from(area.height()));
        self.element(target, matrix, &Scope::new(view));
    }

    /// Draws an element with its effects.
    fn element(&mut self, node: NodeRef, matrix: &Matrix, scope: &Scope) {
        let Some(element) = node.as_element() else {
            return;
        };
        let name = element.local.as_str();
        if element.namespace != Namespace::Svg || !scope.is_shown(name) {
            return;
        }
        let style = self.look(node, scope);
        if style.get(Property::DISPLAY).is(Word::NONE) {
            return;
        }
        let needs_bounds = !style.get(Property::CLIP_PATH).is(Word::NONE)
            || !style.get(Property::MASK_IMAGE).is(Word::NONE)
            || !style.get(Property::FILTER).is(Word::NONE)
            || style.word(Property::TRANSFORM_BOX) != Word::VIEW_BOX;
        let own_bounds = needs_bounds
            .then(|| self.bounds_of(node, &style, scope))
            .flatten();
        let own = transform(&style, own_bounds.as_ref(), scope.view);
        let matrix = matrix.after(&own);
        if paint::invert(&matrix).is_none() {
            return;
        }
        let opacity = style.number(Property::OPACITY) as f32;
        if opacity <= 0.0 {
            return;
        }
        let blend = style.word(Property::MIX_BLEND_MODE);
        let blend = Blend::named(blend.name()).unwrap_or(Blend::Over);
        let clip = self.svg_clip(node, &style, own_bounds.as_ref(), scope);
        let is_masked = !style.get(Property::MASK_IMAGE).is(Word::NONE);
        let mask = self
            .reference(node, style.get(Property::MASK_IMAGE))
            .filter(|_| is_masked)
            .filter(|mask| {
                mask.as_element()
                    .is_some_and(|own| own.local.as_str() == "mask")
            });
        let pictured = is_masked && mask.is_none();
        let has_filter = !style.get(Property::FILTER).is(Word::NONE);
        let is_basic = matches!(
            name,
            "rect" | "circle" | "ellipse" | "path" | "polygon" | "polyline" | "image"
        );
        let is_empty = own_bounds.is_none_or(|own| own.width <= 0.0 && own.height <= 0.0);
        let is_flat = matches!(name, "rect" | "circle" | "ellipse" | "image")
            && own_bounds.is_some_and(|own| own.is_empty());
        if has_filter && is_basic && (is_empty || is_flat) {
            return;
        }
        let is_isolated = style.word(Property::ISOLATION) == Word::ISOLATE;
        let needs_group =
            opacity < 1.0 || blend != Blend::Over || is_masked || has_filter || is_isolated;
        let draw = |painter: &mut Self, matrix: &Matrix| {
            painter.shape(node, &style, matrix, scope);
        };
        let whole = |painter: &mut Self| {
            if !needs_group {
                return draw(painter, &matrix);
            }
            let mut area = painter.clip_area();
            let far = if has_filter { 64 } else { 0 };
            area = Area::new(
                area.left - far,
                area.top - far,
                area.right + far,
                area.bottom + far,
            );
            if let Some(own) = &own_bounds
                && !has_filter
            {
                let pen = stroke_width(&style) * 4.0 + 2.0;
                let own = own.grown(pen).mapped(&matrix);
                if !matches!(name, "g" | "use" | "svg" | "text" | "a") {
                    area = area.shared(&Area::around(&own));
                }
            }
            let moved = shift(-f64::from(area.left), -f64::from(area.top)).after(&matrix);
            let made = painter.apart(area, |painter| draw(painter, &moved));
            let Some((mut surface, at)) = made else {
                return;
            };
            if has_filter {
                let grows = (matrix.xx * matrix.yy - matrix.xy * matrix.yx).abs().sqrt();
                let value = style.get(Property::FILTER);
                painter.change(
                    &mut surface,
                    node,
                    &style,
                    value,
                    grows,
                    own_bounds.as_ref(),
                    &moved,
                );
            }
            if let Some(mask) = mask
                && let Some(mut own) =
                    painter.mask_surface(mask, area, &moved, own_bounds.as_ref(), scope)
            {
                crate::decor::multiply(&mut surface, &mut own);
            }
            if pictured && let Some(fill) = own_bounds {
                let stroke = match style.get(Property::STROKE).is(Word::NONE) {
                    true => fill,
                    false => fill.grown(stroke_width(&style) / 2.0),
                };
                let view = Rect::new(0.0, 0.0, scope.view.0 as f32, scope.view.1 as f32);
                let made = painter.drawing_mask(node, &style, area, &moved, (fill, stroke), view);
                if let Some(mut own) = made {
                    crate::decor::multiply(&mut surface, &mut own);
                }
            }
            painter.draw(surface, at, opacity, blend);
        };
        match clip {
            Some(cut) => self.within_cut(&cut, &matrix, whole),
            None => whole(self),
        }
    }

    /// Returns the element of a drawing a value refers to.
    pub(crate) fn reference(&self, near: NodeRef, value: &Value) -> Option<NodeRef> {
        let Value::Url(address) = value.items().first()? else {
            return None;
        };
        self.stage.target(Some(near), &address.text)
    }

    /// Returns what an element is cut to. `own` is its fill box, in whose
    /// coordinates the cut is.
    pub(crate) fn svg_clip(
        &self,
        node: NodeRef,
        style: &Style,
        own: Option<&Rect>,
        scope: &Scope,
    ) -> Option<Cut> {
        self.shape_clip(node, style, own, scope, &mut MOST_SHAPES.clone())
    }

    /// Returns what an element is cut to, with at most `left` shapes more.
    fn shape_clip(
        &self,
        node: NodeRef,
        style: &Style,
        own: Option<&Rect>,
        scope: &Scope,
        left: &mut u32,
    ) -> Option<Cut> {
        let value = style.get(Property::CLIP_PATH);
        if value.is(Word::NONE) {
            return None;
        }
        if let Some(target) = self.reference(node, value) {
            let own = own.copied().unwrap_or_default();
            return self.clip_element(target, own, scope.view, scope.depth, left);
        }
        let function = value.items().iter().find_map(Value::as_function);
        let geometry = value.items().iter().find_map(Value::word);
        if function.is_none() && geometry.is_none() {
            return None;
        }
        let fill = own.copied().unwrap_or_default();
        let around = match geometry {
            Some(Word::VIEW_BOX) => Rect::new(0.0, 0.0, scope.view.0 as f32, scope.view.1 as f32),
            Some(Word::FILL_BOX | Word::CONTENT_BOX | Word::PADDING_BOX) => fill,
            _ if style.get(Property::STROKE).is(Word::NONE) => fill,
            _ => fill.grown(stroke_width(style) / 2.0),
        };
        match function {
            Some(function) => {
                let (outline, rule) = layout::shape::basic(function, &around, None)?;
                Some(Cut::of(outline, rule))
            }
            None => {
                let mut outline = Outline::default();
                paint::add_rect(&mut outline, &around);
                Some(Cut::of(outline, Rule::NonZero))
            }
        }
    }

    /// Returns the cut of a `clipPath` for something with some bounds, with at
    /// most `left` shapes more. `depth` is how many references led here.
    pub(crate) fn clip_element(
        &self,
        target: NodeRef,
        own: Rect,
        view: (f64, f64),
        depth: u32,
        left: &mut u32,
    ) -> Option<Cut> {
        if target.as_element()?.local.as_str() != "clipPath" || depth > 4 {
            return None;
        }
        let is_relative =
            attribute(target, "clipPathUnits").as_deref() == Some("objectBoundingBox");
        let base = if is_relative {
            shift(own.x.into(), own.y.into()).after(&scale(own.width.into(), own.height.into()))
        } else {
            Matrix::IDENTITY
        };
        let target_style = self.stage.style(target);
        let base = base.after(&transform(&target_style, Some(&own), view));
        let scope = Scope {
            around: None,
            view,
            depth: depth + 1,
        };
        let mut cut = Cut::default();
        for child in self.stage.children(target) {
            if *left == 0 {
                break;
            }
            self.clip_child(&mut cut, child, &base, &scope, left);
        }
        let outer = Scope { view, ..scope };
        cut.keep_to(self.shape_clip(target, &target_style, Some(&own), &outer, left));
        Some(cut)
    }

    /// Adds the shape a child of a `clipPath` stands for to its cut.
    fn clip_child(
        &self,
        cut: &mut Cut,
        child: NodeRef,
        base: &Matrix,
        scope: &Scope,
        left: &mut u32,
    ) {
        let Some(element) = child.as_element() else {
            return;
        };
        let style = self.stage.style(child);
        let is_hidden = |style: &Style| {
            style.get(Property::DISPLAY).is(Word::NONE)
                || style.word(Property::VISIBILITY) != Word::VISIBLE
        };
        if is_hidden(&style) {
            return;
        }
        let mut map = base.after(&transform(&style, None, scope.view));
        let mut shape = child;
        let mut shape_style = style.clone();
        if element.local.as_str() == "use" {
            let to = link(child).and_then(|own| self.stage.target(Some(child), &own));
            let Some(to) = to else {
                return;
            };
            let place = |name| {
                let own = attribute(child, name);
                own.and_then(|own| measure(&own, 0.0, 16.0)).unwrap_or(0.0)
            };
            shape = to;
            shape_style = self.stage.style_in(to, &style);
            if is_hidden(&shape_style) {
                return;
            }
            map = map.after(&shift(place("x"), place("y"))).after(&transform(
                &shape_style,
                None,
                scope.view,
            ));
        }
        let outline = outline(shape, &shape_style, scope.view).or_else(|| {
            let is_text = shape.as_element()?.local.as_str() == "text";
            is_text.then(|| {
                let mut all = Outline::default();
                for written in self.write_text(shape, &shape_style, scope) {
                    append(&mut all, letters(&written), &Matrix::IDENTITY);
                }
                all
            })
        });
        let Some(mut outline) = outline else {
            return;
        };
        *left -= 1;
        let own = bounds(&outline);
        let inner = self.shape_clip(child, &style, own.as_ref(), scope, left);
        let inner = inner.map(|mut inner| {
            inner.map(&map, false);
            inner
        });
        outline.transform(&map);
        let rule = match shape_style.word(Property::CLIP_RULE) {
            Word::EVENODD => Rule::EvenOdd,
            _ => Rule::NonZero,
        };
        cut.add(outline, rule, inner);
    }

    /// Returns the pixels of a `mask` element as how much is seen.
    pub(crate) fn mask_surface(
        &mut self,
        mask: NodeRef,
        area: Area,
        matrix: &Matrix,
        own: Option<&Rect>,
        scope: &Scope,
    ) -> Option<Surface> {
        if mask.as_element()?.local.as_str() != "mask" {
            return None;
        }
        let own = own.copied().unwrap_or_default();
        let style = self.stage.style(mask);
        let units = |name: &str, usual: &str| {
            attribute(mask, name).unwrap_or_else(|| usual.to_owned()) == "objectBoundingBox"
        };
        let bound =
            shift(own.x.into(), own.y.into()).after(&scale(own.width.into(), own.height.into()));
        let is_relative = units("maskUnits", "objectBoundingBox");
        let side = |name: &str, usual: &str, whole: f64| {
            let text = attribute(mask, name).unwrap_or_else(|| usual.to_owned());
            measure(
                &text,
                if is_relative { 1.0 } else { whole },
                style.font_size(),
            )
            .unwrap_or(0.0)
        };
        let region = Rect::new(
            side("x", "-10%", scope.view.0) as f32,
            side("y", "-10%", scope.view.1) as f32,
            side("width", "120%", scope.view.0) as f32,
            side("height", "120%", scope.view.1) as f32,
        );
        let region_map = if is_relative {
            matrix.after(&bound)
        } else {
            *matrix
        };
        let is_content_relative = units("maskContentUnits", "userSpaceOnUse");
        let map = if is_content_relative {
            matrix.after(&bound)
        } else {
            *matrix
        };
        let inner = Scope {
            around: None,
            view: if is_content_relative {
                (1.0, 1.0)
            } else {
                scope.view
            },
            depth: scope.depth + 1,
        };
        let size = Area::new(0, 0, area.width(), area.height());
        let (mut surface, _) = self.apart(size, |painter| {
            let mut outline = Outline::default();
            paint::add_rect(&mut outline, &region);
            painter.within(&outline, &region_map, Rule::NonZero, |painter| {
                painter.children(mask, &map, &inner, None);
            });
        })?;
        if style.word(Property::MASK_TYPE) != Word::ALPHA {
            surface.rasterize();
            for pixel in &mut surface.pixels {
                let [red, green, blue, _] = pixel.map(u32::from);
                *pixel = [0, 0, 0, ((red * 54 + green * 183 + blue * 19) >> 8) as u8];
            }
        }
        Some(surface)
    }

    /// Returns the rectangle around an element, without its own map.
    pub(crate) fn bounds_of(
        &self,
        node: NodeRef,
        style: &Rc<Style>,
        scope: &Scope,
    ) -> Option<Rect> {
        let element = node.as_element()?;
        if let Some(own) = outline(node, style, scope.view) {
            return bounds(&own);
        }
        match element.local.as_str() {
            "text" => {
                let mut all: Option<Rect> = None;
                for written in self.write_text(node, style, scope) {
                    for (used, size, glyphs) in &written.pieces {
                        let part = size / used.size.max(1e-6);
                        for (_, point) in glyphs {
                            let own = Rect::new(
                                point.x,
                                point.y - used.ascent * part,
                                size * 0.5,
                                (used.ascent + used.descent) * part,
                            );
                            all = Some(all.map_or(own, |known| known.joined(&own)));
                        }
                    }
                }
                all
            }
            "image" | "foreignObject" | "svg" => {
                let side = |property: Property, whole: f64| {
                    style.get(property).resolve(whole).unwrap_or(0.0) as f32
                };
                Some(Rect::new(
                    side(Property::X, scope.view.0),
                    side(Property::Y, scope.view.1),
                    side(Property::WIDTH, scope.view.0),
                    side(Property::HEIGHT, scope.view.1),
                ))
            }
            "use" => {
                let to = link(node).and_then(|own| self.stage.target(Some(node), &own))?;
                if scope.depth > DEEPEST {
                    return None;
                }
                let inner = Scope {
                    around: Some(style.clone()),
                    view: scope.view,
                    depth: scope.depth + 1,
                };
                let own_style = self.look(to, &inner);
                let own = self.bounds_of(to, &own_style, &inner)?;
                let place = |name: &str, whole: f64| {
                    let own = attribute(node, name);
                    own.and_then(|own| measure(&own, whole, style.font_size()))
                        .unwrap_or(0.0)
                };
                let map = shift(place("x", scope.view.0), place("y", scope.view.1))
                    .after(&transform(&own_style, None, scope.view));
                Some(own.mapped(&map))
            }
            _ => {
                let mut all: Option<Rect> = None;
                let inner = Scope {
                    around: scope.around.as_ref().map(|_| style.clone()),
                    ..scope.clone()
                };
                for child in self.stage.children(node) {
                    if child.as_element().is_none() {
                        continue;
                    }
                    let style = self.look(child, &inner);
                    if style.get(Property::DISPLAY).is(Word::NONE) {
                        continue;
                    }
                    if let Some(own) = self.bounds_of(child, &style, &inner) {
                        let own = own.mapped(&transform(&style, Some(&own), scope.view));
                        all = Some(all.map_or(own, |known| known.joined(&own)));
                    }
                }
                all
            }
        }
    }

    /// Draws what an element is, without its effects.
    fn shape(&mut self, node: NodeRef, style: &Rc<Style>, matrix: &Matrix, scope: &Scope) {
        let Some(element) = node.as_element() else {
            return;
        };
        let around = scope.around.as_ref().map(|_| style.clone());
        match element.local.as_str() {
            "g" | "a" => self.children(node, matrix, scope, around.as_ref()),
            "switch" => {
                let first = self.stage.children(node).into_iter().find(|child| {
                    child.as_element().is_some_and(|own| {
                        own.attribute(Atom::new("requiredExtensions")).is_none()
                            && own
                                .attribute(Atom::new("systemLanguage"))
                                .is_none_or(|own| {
                                    own.split(',').any(|own| own.trim().starts_with("en"))
                                })
                    })
                });
                if let Some(first) = first {
                    let scope = Scope {
                        around,
                        ..scope.clone()
                    };
                    self.element(first, matrix, &scope);
                }
            }
            "use" => self.used(node, style, matrix, scope),
            "svg" => self.inner_view(node, style, matrix, scope, (None, None)),
            "image" => self.svg_image(node, style, matrix, scope),
            "text" => self.svg_text(node, style, matrix, scope),
            _ => {
                if style.word(Property::VISIBILITY) != Word::VISIBLE {
                    return;
                }
                if let Some(own) = outline(node, style, scope.view) {
                    self.filled(node, style, &own, matrix, scope);
                    self.markers(node, style, &own, matrix, scope);
                }
            }
        }
    }

    /// Draws what a `use` element refers to.
    fn used(&mut self, node: NodeRef, style: &Rc<Style>, matrix: &Matrix, scope: &Scope) {
        let to = link(node).and_then(|own| self.stage.target(Some(node), &own));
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
        let inner = Scope {
            around: Some(style.clone()),
            view: scope.view,
            depth: scope.depth + 1,
        };
        let name = to.as_element().map(|own| own.local.as_str());
        if matches!(name, Some("symbol" | "svg")) && inner.depth < DEEPEST {
            let own = self.look(to, &inner);
            let size = (read("width", scope.view.0), read("height", scope.view.1));
            let map = matrix.after(&transform(&own, None, scope.view));
            self.inner_view(to, &own, &map, &inner, size);
        } else {
            self.element(to, &matrix, &inner);
        }
    }

    /// Draws an `svg` or `symbol` element in another one.
    fn inner_view(
        &mut self,
        node: NodeRef,
        style: &Rc<Style>,
        matrix: &Matrix,
        scope: &Scope,
        size: (Option<f64>, Option<f64>),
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
        let inner = Scope {
            view,
            ..scope.clone()
        };
        let around = scope.around.as_ref().map(|_| style.clone());
        let map = matrix.after(&map);
        if style.word(Property::OVERFLOW_X) == Word::VISIBLE {
            return self.children(node, &map, &inner, around.as_ref());
        }
        let mut outline = Outline::default();
        paint::add_rect(
            &mut outline,
            &Rect::new(0.0, 0.0, room.0 as f32, room.1 as f32),
        );
        self.within(&outline, &matrix, Rule::NonZero, |painter| {
            painter.children(node, &map, &inner, around.as_ref());
        });
    }

    /// Draws a picture.
    fn svg_image(&mut self, node: NodeRef, style: &Rc<Style>, matrix: &Matrix, scope: &Scope) {
        let picture = link(node).and_then(|own| {
            let address = self.stage.address(node, &own)?;
            Some((self.stage.picture(&address, style)?, address))
        });
        let Some((picture, surface)) = picture.and_then(|(own, address)| {
            let surface = match own.vector {
                Some(vector) => {
                    let size = (own.natural.width?, own.natural.height?);
                    self.vector(vector, size, style)?
                }
                None => self.stage.pixels(&address, style)?,
            };
            Some((own.natural, surface))
        }) else {
            return;
        };
        let read = |property: Property, whole: f64| style.get(property).resolve(whole);
        let own = (
            picture.width.unwrap_or(f64::from(surface.width)),
            picture.height.unwrap_or(f64::from(surface.height)),
        );
        let (width, height) = (
            read(Property::WIDTH, scope.view.0),
            read(Property::HEIGHT, scope.view.1),
        );
        let room = match (width, height) {
            (Some(width), Some(height)) => (width, height),
            (Some(width), None) => (width, width * own.1 / own.0.max(1e-9)),
            (None, Some(height)) => (height * own.0 / own.1.max(1e-9), height),
            (None, None) => own,
        };
        if room.0 <= 0.0 || room.1 <= 0.0 || own.0 <= 0.0 || own.1 <= 0.0 {
            return;
        }
        let matrix = matrix.after(&shift(
            read(Property::X, scope.view.0).unwrap_or(0.0),
            read(Property::Y, scope.view.1).unwrap_or(0.0),
        ));
        let ratio = attribute(node, "preserveAspectRatio").unwrap_or_default();
        let (map, _) = fit(&ratio, own, room);
        let whole = Rect::new(0.0, 0.0, room.0 as f32, room.1 as f32);
        let mut outline = Outline::default();
        let shown = Rect::new(0.0, 0.0, own.0 as f32, own.1 as f32).mapped(&map);
        paint::add_rect(&mut outline, &shown.shared(&whole));
        let (across, down) = (surface.width as f32, surface.height as f32);
        let pixels = matrix
            .after(&map)
            .after(&scale(own.0 / f64::from(across), own.1 / f64::from(down)));
        let paint = Paint::new(Source::Tile(Tile {
            surface,
            part: [0.0, 0.0, across, down],
            projection: Projection::from(&pixels),
            repeats: (false, false),
            smoothing: Self::smoothing(style),
        }));
        self.fill(&outline, &matrix, Rule::NonZero, &paint);
    }

    /// Returns the paint of a value of `fill` or `stroke`.
    #[allow(clippy::too_many_arguments)]
    fn server(
        &mut self,
        node: NodeRef,
        style: &Rc<Style>,
        value: &Value,
        opacity: f64,
        own: Option<Rect>,
        matrix: &Matrix,
        scope: &Scope,
    ) -> Option<Paint> {
        if value.is(Word::NONE) || opacity <= 0.0 {
            return None;
        }
        let items = value.items();
        let fallback = |painter: &Self| {
            let value = items.last()?;
            let color = css::color::resolve(value, &painter.around(style))?
                .to_rgba()
                .0;
            let mut paint = Paint::color(color);
            paint.alpha = opacity as f32;
            Some(paint)
        };
        let Some(Value::Url(_)) = items.first() else {
            return fallback(self);
        };
        let Some(target) = self.reference(node, value) else {
            return fallback(self);
        };
        let source = match target.as_element()?.local.as_str() {
            "linearGradient" | "radialGradient" => self.svg_gradient(target, own, matrix, scope)?,
            "pattern" => self.pattern(target, own, matrix, scope)?,
            _ => return fallback(self),
        };
        let mut paint = Paint::new(source);
        paint.alpha = opacity as f32;
        Some(paint)
    }

    /// Returns an element with all it refers to by `href`.
    fn chain(&self, node: NodeRef) -> Vec<NodeRef> {
        let mut chain = vec![node];
        while let Some(next) = chain
            .last()
            .and_then(|own| self.stage.target(Some(*own), &link(*own)?))
        {
            if chain.contains(&next) || chain.len() > 10 {
                break;
            }
            chain.push(next);
        }
        chain
    }

    /// Returns a gradient of a drawing.
    fn svg_gradient(
        &mut self,
        node: NodeRef,
        own: Option<Rect>,
        matrix: &Matrix,
        scope: &Scope,
    ) -> Option<Source> {
        let chain = self.chain(node);
        let is_line = node.as_element()?.local.as_str() == "linearGradient";
        let find = |name: &str| chain.iter().find_map(|own| attribute(*own, name));
        let holder = chain.iter().find(|own| {
            own.children().any(|child| {
                child
                    .as_element()
                    .is_some_and(|own| own.local.as_str() == "stop")
            })
        })?;
        let mut stops: Vec<(f32, [f32; 4])> = Vec::new();
        for stop in holder.children() {
            if !stop
                .as_element()
                .is_some_and(|own| own.local.as_str() == "stop")
            {
                continue;
            }
            let style = self.stage.style(stop);
            let text = attribute(stop, "offset").unwrap_or_default();
            let at = measure(&text, 1.0, 16.0).unwrap_or(0.0).clamp(0.0, 1.0) as f32;
            let at = stops.last().map_or(at, |last| last.0.max(at));
            let color = style
                .rgba(Property::STOP_COLOR)
                .0
                .map(|part| f32::from(part) / 255.0);
            let alpha = color[3] * style.number(Property::STOP_OPACITY) as f32;
            stops.push((at, [color[0], color[1], color[2], alpha]));
        }
        let last = stops.last()?.1;
        let plain = |color: [f32; 4]| {
            let bytes = color.map(|part| (part * 255.0 + 0.5) as u8);
            Some(Source::Color(paint::premultiply(bytes)))
        };
        if stops.len() == 1 {
            return plain(last);
        }
        let is_relative = find("gradientUnits").as_deref() != Some("userSpaceOnUse");
        let view = if is_relative { (1.0, 1.0) } else { scope.view };
        let whole = view.0.hypot(view.1) / std::f64::consts::SQRT_2;
        let read = |name: &str, usual: &str, whole: f64| {
            let text = find(name).unwrap_or_else(|| usual.to_owned());
            measure(&text, whole, 16.0).unwrap_or(0.0)
        };
        let point = |x: f64, y: f64| Point::new(x as f32, y as f32);
        let shape = if is_line {
            let from = point(read("x1", "0%", view.0), read("y1", "0%", view.1));
            let to = point(read("x2", "100%", view.0), read("y2", "0%", view.1));
            if from == to {
                return plain(last);
            }
            Shape::Line(from, to)
        } else {
            let (x, y) = (read("cx", "50%", view.0), read("cy", "50%", view.1));
            let radius = read("r", "50%", whole);
            if radius <= 0.0 {
                return plain(last);
            }
            let focus = |name: &str, usual: f64, whole: f64| {
                find(name)
                    .and_then(|text| measure(&text, whole, 16.0))
                    .unwrap_or(usual)
            };
            let small = read("fr", "0%", whole);
            let (mut near_x, mut near_y) = (focus("fx", x, view.0), focus("fy", y, view.1));
            let far = (near_x - x).hypot(near_y - y);
            let most = (radius - small).max(0.0) * 0.999;
            if far > most && far > 0.0 {
                near_x = x + (near_x - x) * most / far;
                near_y = y + (near_y - y) * most / far;
            }
            Shape::Circles(
                point(near_x, near_y),
                small as f32,
                point(x, y),
                radius as f32,
            )
        };
        let mut map = *matrix;
        if is_relative {
            let own = own?;
            if own.width <= 0.0 || own.height <= 0.0 {
                return None;
            }
            map = map
                .after(&shift(own.x.into(), own.y.into()))
                .after(&scale(own.width.into(), own.height.into()));
        }
        let turned = chain
            .iter()
            .find(|own| attribute(**own, "gradientTransform").is_some());
        if let Some(turned) = turned {
            map = map.after(&transform(&self.stage.style(*turned), None, view));
        }
        let extend = match find("spreadMethod").as_deref() {
            Some("reflect") => Extend::Reflect,
            Some("repeat") => Extend::Repeat,
            _ => Extend::Pad,
        };
        if extend != Extend::Pad {
            if stops[0].0 > 0.0 {
                stops.insert(0, (0.0, stops[0].1));
            }
            if stops[stops.len() - 1].0 < 1.0 {
                stops.push((1.0, last));
            }
        }
        Some(Source::Gradient(Arc::new(Gradient {
            shape,
            stops,
            is_premultiplied: false,
            extend,
            matrix: map,
        })))
    }

    /// Returns a pattern as a picture that is repeated.
    fn pattern(
        &mut self,
        node: NodeRef,
        own: Option<Rect>,
        matrix: &Matrix,
        scope: &Scope,
    ) -> Option<Source> {
        if scope.depth > 6 {
            return None;
        }
        let chain = self.chain(node);
        let find = |name: &str| chain.iter().find_map(|own| attribute(*own, name));
        let is_relative = find("patternUnits").as_deref() != Some("userSpaceOnUse");
        let own = own.unwrap_or_default();
        let read = |name: &str, whole: f64| {
            let whole = if is_relative { 1.0 } else { whole };
            find(name)
                .and_then(|text| measure(&text, whole, 16.0))
                .unwrap_or(0.0)
        };
        let (mut x, mut y) = (read("x", scope.view.0), read("y", scope.view.1));
        let (mut width, mut height) = (read("width", scope.view.0), read("height", scope.view.1));
        if is_relative {
            let (across, down) = (f64::from(own.width), f64::from(own.height));
            x = f64::from(own.x) + x * across;
            y = f64::from(own.y) + y * down;
            width *= across;
            height *= down;
        }
        if width <= 0.0 || height <= 0.0 {
            return None;
        }
        let turned = chain
            .iter()
            .find(|own| attribute(**own, "patternTransform").is_some());
        let mut map = *matrix;
        if let Some(turned) = turned {
            map = map.after(&transform(&self.stage.style(*turned), None, scope.view));
        }
        let holder = *chain
            .iter()
            .find(|own| own.children().any(|own| own.as_element().is_some()))?;
        let pixels = |size: f64, by: f32| (size * f64::from(by)).ceil().clamp(1.0, 4096.0);
        let across = pixels(width, map.xx.hypot(map.yx));
        let down = pixels(height, map.xy.hypot(map.yy));
        let base = scale(across / width, down / height);
        let boxed = chain
            .iter()
            .find(|own| attribute(**own, "viewBox").is_some());
        let mut view = scope.view;
        let inner = if let Some(boxed) = boxed {
            let (fit, own) = view_map(*boxed, (width, height));
            view = own;
            base.after(&fit)
        } else if find("patternContentUnits").as_deref() == Some("objectBoundingBox") {
            base.after(&shift(f64::from(own.x) - x, f64::from(own.y) - y))
                .after(&scale(own.width.into(), own.height.into()))
        } else {
            base.after(&shift(-x, -y))
        };
        let inner_scope = Scope {
            around: None,
            view,
            depth: scope.depth + 1,
        };
        let area = Area::new(0, 0, across as i32, down as i32);
        let (surface, _) = self.apart(area, |painter| {
            painter.children(holder, &inner, &inner_scope, None);
        })?;
        let place = map
            .after(&shift(x, y))
            .after(&scale(width / across, height / down));
        Some(Source::Tile(Tile {
            part: [0.0, 0.0, surface.width as f32, surface.height as f32],
            surface: Arc::new(surface),
            projection: Projection::from(&place),
            repeats: (true, true),
            smoothing: paint::Smoothing::Smooth,
        }))
    }

    /// Fills an outline and draws along it.
    fn filled(
        &mut self,
        node: NodeRef,
        style: &Rc<Style>,
        own: &Outline,
        matrix: &Matrix,
        scope: &Scope,
    ) {
        let around = bounds(own);
        let rule = if style.word(Property::FILL_RULE) == Word::EVENODD {
            Rule::EvenOdd
        } else {
            Rule::NonZero
        };
        let is_smooth = !matches!(
            style.word(Property::SHAPE_RENDERING),
            Word::CRISPEDGES | Word::OPTIMIZESPEED
        );
        let order = style.get(Property::PAINT_ORDER).items();
        let find = |word: Word| order.iter().position(|item| item.is(word)).unwrap_or(9);
        let is_edge_first = find(Word::STROKE) < find(Word::FILL);
        for is_edge in [is_edge_first, !is_edge_first] {
            let (value, opacity) = if is_edge {
                (Property::STROKE, Property::STROKE_OPACITY)
            } else {
                (Property::FILL, Property::FILL_OPACITY)
            };
            let value = style.get(value).clone();
            let opacity = style.number(opacity);
            let Some(mut paint) = self.server(node, style, &value, opacity, around, matrix, scope)
            else {
                continue;
            };
            paint.is_smooth = is_smooth;
            if !is_edge {
                self.fill(own, matrix, rule, &paint);
                continue;
            }
            let pen = self.pen(node, style, own, scope);
            if pen.width <= 0.0 {
                continue;
            }
            if style.word(Property::VECTOR_EFFECT) == Word::NON_SCALING_STROKE {
                let mut turned = own.clone();
                turned.transform(matrix);
                let pen = Stroke {
                    width: pen.width * self.scale as f32,
                    ..pen
                };
                let made = paint::stroke(&turned, &pen, 1.0);
                self.fill(&made, &Matrix::IDENTITY, Rule::NonZero, &paint);
                continue;
            }
            let grows = (matrix.xx * matrix.yy - matrix.xy * matrix.yx).abs().sqrt();
            let made = paint::stroke(own, &pen, grows.max(1e-3));
            self.fill(&made, matrix, Rule::NonZero, &paint);
        }
    }

    /// Returns the pen lines of a style are drawn with.
    pub(crate) fn pen(&self, node: NodeRef, style: &Style, own: &Outline, scope: &Scope) -> Stroke {
        let whole = scope.view.0.hypot(scope.view.1) / std::f64::consts::SQRT_2;
        let read = |value: &Value| {
            let number = value.number().or_else(|| value.resolve(whole));
            number.unwrap_or(0.0)
        };
        let dashes = style.get(Property::STROKE_DASHARRAY);
        let mut lengths: Vec<f32> = if dashes.is(Word::NONE) {
            Vec::new()
        } else {
            let items = dashes
                .items()
                .iter()
                .filter(|own| !matches!(own, Value::Mark(_)));
            items.map(|own| read(own) as f32).collect()
        };
        if lengths.iter().any(|own| *own < 0.0) || lengths.iter().all(|own| *own == 0.0) {
            lengths.clear();
        }
        let mut offset = read(style.get(Property::STROKE_DASHOFFSET)) as f32;
        let named = attribute(node, "pathLength").and_then(|own| own.trim().parse::<f32>().ok());
        if let Some(named) = named.filter(|own| *own > 0.0)
            && !lengths.is_empty()
        {
            let by = length(own) / named;
            lengths.iter_mut().for_each(|own| *own *= by);
            offset *= by;
        }
        Stroke {
            width: read(style.get(Property::STROKE_WIDTH)) as f32,
            cap: match style.word(Property::STROKE_LINECAP) {
                Word::ROUND => Cap::Round,
                Word::SQUARE => Cap::Square,
                _ => Cap::Butt,
            },
            join: match style.word(Property::STROKE_LINEJOIN) {
                Word::ROUND => Join::Round,
                Word::BEVEL => Join::Bevel,
                _ => Join::Miter,
            },
            miter_limit: style.number(Property::STROKE_MITERLIMIT) as f32,
            dashes: lengths,
            offset,
            has_dots: true,
        }
    }

    /// Draws the markers of a line.
    fn markers(
        &mut self,
        node: NodeRef,
        style: &Rc<Style>,
        own: &Outline,
        matrix: &Matrix,
        scope: &Scope,
    ) {
        let has = [
            Property::MARKER_START,
            Property::MARKER_MID,
            Property::MARKER_END,
        ]
        .map(|property| self.reference(node, style.get(property)));
        if has.iter().all(Option::is_none) || scope.depth > 6 {
            return;
        }
        let places = corners(own);
        let count = places.len();
        for (at, (point, angle)) in places.into_iter().enumerate() {
            let mut own = Vec::new();
            if at == 0 {
                own.push((has[0], true));
            }
            if at > 0 && at + 1 < count {
                own.push((has[1], false));
            }
            if at + 1 == count {
                own.push((has[2], false));
            }
            for (marker, is_start) in own {
                if let Some(marker) = marker {
                    self.marker(marker, style, point, (angle, is_start), matrix, scope);
                }
            }
        }
    }

    /// Draws a marker at a point.
    fn marker(
        &mut self,
        marker: NodeRef,
        style: &Style,
        point: Point,
        (angle, is_start): (f32, bool),
        matrix: &Matrix,
        scope: &Scope,
    ) {
        if marker
            .as_element()
            .is_none_or(|own| own.local.as_str() != "marker")
        {
            return;
        }
        let read = |name: &str, usual: f64, whole: f64| {
            attribute(marker, name)
                .and_then(|text| measure(&text, whole, 16.0))
                .unwrap_or(usual)
        };
        let room = (
            read("markerWidth", 3.0, scope.view.0),
            read("markerHeight", 3.0, scope.view.1),
        );
        if room.0 <= 0.0 || room.1 <= 0.0 {
            return;
        }
        let by = if attribute(marker, "markerUnits").as_deref() == Some("userSpaceOnUse") {
            1.0
        } else {
            let width = style.get(Property::STROKE_WIDTH);
            width.number().or_else(|| width.resolve(0.0)).unwrap_or(1.0)
        };
        let angle = match attribute(marker, "orient").as_deref().map(str::trim) {
            Some("auto") => angle,
            Some("auto-start-reverse") if is_start => angle + std::f32::consts::PI,
            Some("auto-start-reverse") => angle,
            Some(own) => numbers(own)
                .first()
                .map_or(0.0, |own| own.to_radians() as f32),
            None => 0.0,
        };
        let (sin, cos) = angle.sin_cos();
        let turned = Matrix {
            xx: cos,
            yx: sin,
            xy: -sin,
            yy: cos,
            dx: point.x,
            dy: point.y,
        };
        let (map, view) = view_map(marker, room);
        let (x, y) = (read("refX", 0.0, view.0), read("refY", 0.0, view.1));
        let near = map.apply(Point::new(x as f32, y as f32));
        let place = matrix
            .after(&turned)
            .after(&scale(by, by))
            .after(&shift(-f64::from(near.x), -f64::from(near.y)));
        let inner = Scope {
            around: None,
            view,
            depth: scope.depth + 1,
        };
        let own = self.stage.style(marker);
        let content = place.after(&map);
        if own.word(Property::OVERFLOW_X) == Word::VISIBLE {
            return self.children(marker, &content, &inner, None);
        }
        let mut outline = Outline::default();
        paint::add_rect(
            &mut outline,
            &Rect::new(0.0, 0.0, room.0 as f32, room.1 as f32),
        );
        self.within(&outline, &place, Rule::NonZero, |painter| {
            painter.children(marker, &content, &inner, None);
        });
    }

    /// Finds the glyphs of a text and where they go.
    fn write_text(&self, node: NodeRef, style: &Rc<Style>, scope: &Scope) -> Vec<Written> {
        let mut out = Vec::new();
        let mut cursor = Cursor {
            after_space: true,
            ..Cursor::default()
        };
        self.write_part(node, style, scope, &mut cursor, &mut out);
        end_chunk(&mut out, &mut cursor);
        out
    }

    /// Finds the glyphs of a part of a text.
    fn write_part(
        &self,
        node: NodeRef,
        style: &Rc<Style>,
        scope: &Scope,
        cursor: &mut Cursor,
        out: &mut Vec<Written>,
    ) {
        let list = |name: &str, whole: f64| -> Vec<f64> {
            let text = attribute(node, name).unwrap_or_default();
            text.split(|c: char| c == ',' || c.is_ascii_whitespace())
                .filter(|part| !part.is_empty())
                .filter_map(|part| measure(part, whole, style.font_size()))
                .collect()
        };
        let (xs, ys) = (list("x", scope.view.0), list("y", scope.view.1));
        let (dxs, dys) = (list("dx", scope.view.0), list("dy", scope.view.1));
        let set = self.book.set(style);
        let spacing = layout::inline::spacing_of(style, &set);
        let keeps = !matches!(
            style.word(Property::WHITE_SPACE_COLLAPSE),
            Word::COLLAPSE | Word::PRESERVE_BREAKS
        );
        let mut count = 0;
        for child in self.stage.children(node) {
            if let Some(text) = child.as_text() {
                let mut own = String::with_capacity(text.len());
                for c in text.chars() {
                    let is_space = matches!(c, ' ' | '\n' | '\r' | '\t');
                    if !is_space || keeps {
                        own.push(if is_space { ' ' } else { c });
                        cursor.after_space = false;
                    } else if !cursor.after_space {
                        own.push(' ');
                        cursor.after_space = true;
                    }
                }
                let most = xs.len().max(ys.len()).max(dxs.len()).max(dys.len());
                let mut rest = &own[..];
                while !rest.is_empty() {
                    let has_place = count < most;
                    let end = if has_place && count + 1 < most {
                        rest.chars().next().map_or(rest.len(), char::len_utf8)
                    } else {
                        rest.len()
                    };
                    let (part, after) = rest.split_at(end);
                    rest = after;
                    if has_place {
                        let (x, y) = (xs.get(count), ys.get(count));
                        if x.is_some() || y.is_some() {
                            end_chunk(out, cursor);
                            cursor.x = x.copied().unwrap_or(cursor.x);
                            cursor.y = y.copied().unwrap_or(cursor.y);
                            cursor.chunk = (out.len(), cursor.x);
                        }
                        cursor.x += dxs.get(count).copied().unwrap_or(0.0);
                        cursor.y += dys.get(count).copied().unwrap_or(0.0);
                    }
                    count += part.chars().count();
                    self.write_run(node, style, part, spacing, cursor, out);
                }
                continue;
            }
            let Some(element) = child.as_element() else {
                continue;
            };
            if !matches!(element.local.as_str(), "tspan" | "a" | "textPath") {
                continue;
            }
            let inner = Scope {
                around: scope.around.as_ref().map(|_| style.clone()),
                ..scope.clone()
            };
            let own = self.look(child, &inner);
            if !own.get(Property::DISPLAY).is(Word::NONE) {
                self.write_part(child, &own, &inner, cursor, out);
            }
        }
    }

    /// Finds the glyphs of a run of letters.
    fn write_run(
        &self,
        node: NodeRef,
        style: &Rc<Style>,
        text: &str,
        spacing: Spacing,
        cursor: &mut Cursor,
        out: &mut Vec<Written>,
    ) {
        let set = self.book.set(style);
        let is_reversed = style.word(Property::DIRECTION) == Word::RTL;
        let shaped = set.shape_line(
            text,
            "",
            if is_reversed {
                Direction::Left
            } else {
                Direction::Right
            },
            spacing,
        );
        let first = set.first();
        let part = |own: f32| f64::from(own);
        let down = match style.get(Property::DOMINANT_BASELINE).word() {
            Some(Word::MIDDLE) => part(first.metrics.x_height * first.scale()) / 2.0,
            Some(Word::CENTRAL) => (part(first.ascent) - part(first.descent)) / 2.0,
            Some(Word::HANGING) => part(first.ascent) * 0.8,
            Some(Word::TEXT_TOP | Word::TEXT_BEFORE_EDGE) => part(first.ascent),
            Some(Word::TEXT_BOTTOM | Word::TEXT_AFTER_EDGE) => -part(first.descent),
            _ => 0.0,
        };
        let mut pieces = Vec::new();
        for piece in &shaped.pieces {
            let mut glyphs = Vec::with_capacity(piece.glyphs.len());
            for glyph in &piece.glyphs {
                let x = cursor.x as f32 + glyph.x;
                let y = (cursor.y + down) as f32 - glyph.y;
                glyphs.push((glyph.id, Point::new(x, y)));
                cursor.x += f64::from(glyph.advance);
            }
            pieces.push((piece.used.clone(), piece.size, glyphs));
        }
        out.push(Written {
            style: style.clone(),
            node,
            pieces,
        });
    }

    /// Draws a text.
    fn svg_text(&mut self, node: NodeRef, style: &Rc<Style>, matrix: &Matrix, scope: &Scope) {
        let all = self.write_text(node, style, scope);
        let around = self.bounds_of(node, style, scope);
        for written in &all {
            let style = &written.style;
            if style.word(Property::VISIBILITY) != Word::VISIBLE {
                continue;
            }
            let fill = style.get(Property::FILL).clone();
            let opacity = style.number(Property::FILL_OPACITY);
            let paint = self.server(written.node, style, &fill, opacity, around, matrix, scope);
            if let Some(paint) = paint {
                let layer = self.layer();
                let clip = layer.clips.last().expect("there is always one");
                for (used, size, glyphs) in &written.pieces {
                    let run = Run {
                        font: &used.font,
                        size: *size,
                        lean: used.lean,
                        bold: used.bold,
                        glyphs,
                        text: &[],
                    };
                    paint::draw_glyphs(&mut layer.surface, &run, matrix, &paint, clip);
                }
            }
            if style.get(Property::STROKE).is(Word::NONE) {
                continue;
            }
            let own = letters(written);
            let stroke = style.get(Property::STROKE).clone();
            let opacity = style.number(Property::STROKE_OPACITY);
            let paint = self.server(written.node, style, &stroke, opacity, around, matrix, scope);
            let pen = self.pen(written.node, style, &own, scope);
            if let Some(paint) = paint.filter(|_| pen.width > 0.0) {
                let grows = matrix.xx.hypot(matrix.yx).max(1e-3);
                let made = paint::stroke(&own, &pen, grows);
                self.fill(&made, matrix, Rule::NonZero, &paint);
            }
        }
    }
}

/// Aligns the letters written since the last place that was given.
fn end_chunk(out: &mut [Written], cursor: &mut Cursor) {
    let (first, start) = cursor.chunk;
    let Some(own) = out.get(first) else {
        cursor.chunk = (out.len(), cursor.x);
        return;
    };
    let width = cursor.x - start;
    let is_reversed = own.style.word(Property::DIRECTION) == Word::RTL;
    let by = match own.style.word(Property::TEXT_ANCHOR) {
        Word::MIDDLE => width / 2.0,
        Word::END if !is_reversed => width,
        Word::START if is_reversed => width,
        _ => 0.0,
    };
    if by != 0.0 {
        for written in &mut out[first..] {
            for (_, _, glyphs) in &mut written.pieces {
                glyphs.iter_mut().for_each(|own| own.1.x -= by as f32);
            }
        }
        cursor.x -= by;
    }
    cursor.chunk = (out.len(), cursor.x);
}

/// Returns the outlines of letters.
fn letters(written: &Written) -> Outline {
    let mut all = Outline::default();
    for (used, size, glyphs) in &written.pieces {
        let run = Run {
            font: &used.font,
            size: *size,
            lean: used.lean,
            bold: used.bold,
            glyphs,
            text: &[],
        };
        for (glyph, point) in glyphs {
            let own = paint::glyph_outline(&run, *glyph);
            append(&mut all, own, &shift(point.x.into(), point.y.into()));
        }
    }
    all
}

/// Returns how long an outline is.
pub fn length(outline: &Outline) -> f32 {
    let mut sum = 0.0;
    let (mut last, mut start) = (Point::new(0.0, 0.0), Point::new(0.0, 0.0));
    let far = |one: Point, other: Point| (other.x - one.x).hypot(other.y - one.y);
    for segment in &outline.segments {
        match *segment {
            Segment::Move(to) => (last, start) = (to, to),
            Segment::Line(to) => {
                sum += far(last, to);
                last = to;
            }
            Segment::Quad(..) | Segment::Cubic(..) => {
                let (one, two, to) = match *segment {
                    Segment::Quad(one, to) => (
                        Point::new(
                            last.x + (one.x - last.x) * 2.0 / 3.0,
                            last.y + (one.y - last.y) * 2.0 / 3.0,
                        ),
                        Point::new(
                            to.x + (one.x - to.x) * 2.0 / 3.0,
                            to.y + (one.y - to.y) * 2.0 / 3.0,
                        ),
                        to,
                    ),
                    Segment::Cubic(one, two, to) => (one, two, to),
                    _ => continue,
                };
                let mut before = last;
                for step in 1..=32 {
                    let t = step as f32 / 32.0;
                    let s = 1.0 - t;
                    let mix = |a: f32, b: f32, c: f32, d: f32| {
                        s * s * s * a + 3.0 * s * s * t * b + 3.0 * s * t * t * c + t * t * t * d
                    };
                    let own = Point::new(
                        mix(last.x, one.x, two.x, to.x),
                        mix(last.y, one.y, two.y, to.y),
                    );
                    sum += far(before, own);
                    before = own;
                }
                last = to;
            }
            Segment::Close => {
                sum += far(last, start);
                last = start;
            }
        }
    }
    sum
}
