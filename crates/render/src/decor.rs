//! Backgrounds, shadows and masks of boxes.

use crate::gradient;
use crate::painter::Painter;
use crate::plane::Plane;
use crate::svg::Scope;
use css::color;
use css::style::Style;
use css::value::{Function, Value, function_name};
use css::{Property, Word};
use dom::NodeRef;
use layout::fragment::{Extra, Fragment, Shape};
use layout::shape::{self, border_box};
use layout::tree::{Kind, Natural, flag};
use layout::{Corners, Len, Offset};
use paint::{Area, Blend, Filter, Matrix, Outline, Paint, Projection, Rect, Rule, Smoothing};
use paint::{Source, Surface, Tile};
use std::rc::Rc;
use std::sync::Arc;

/// The most tiles that are painted one by one.
const MOST_TILES: f64 = 20_000.0;

/// A shadow.
pub(crate) struct Shadow<'v> {
    /// Its color.
    pub color: &'v Value,
    /// How far right it is.
    pub x: f32,
    /// How far down.
    pub y: f32,
    /// How blurred it is.
    pub blur: f32,
    /// How much larger it is.
    pub spread: f32,
    /// Whether it is inside.
    pub is_inset: bool,
}

/// Reads shadows that were worked out.
pub(crate) fn shadows(value: &Value) -> impl DoubleEndedIterator<Item = Shadow<'_>> {
    let all: Vec<Shadow<'_>> = if value.is(Word::NONE) {
        Vec::new()
    } else {
        value.layers().filter_map(shadow).collect()
    };
    all.into_iter()
}

/// Reads one shadow.
fn shadow(items: &[Value]) -> Option<Shadow<'_>> {
    let part = |at: usize| {
        let own = items.get(at).and_then(|own| own.resolve(0.0));
        own.unwrap_or(0.0) as f32
    };
    Some(Shadow {
        color: items.first()?,
        x: part(1),
        y: part(2),
        blur: part(3),
        spread: part(4),
        is_inset: items.last().is_some_and(|own| own.is(Word::INSET)),
    })
}

/// How far decorations of a box may be seen outside of it.
const FAR: f32 = 1e5;

/// The rectangles of a box.
#[derive(Clone, Copy)]
pub(crate) struct Boxes {
    /// Around its borders.
    pub border: Rect,
    /// Inside of them.
    pub padding: Rect,
    /// Around its content.
    pub content: Rect,
    /// The radii of its corners.
    pub corners: Corners,
    /// The widths of its borders.
    pub sides: [f32; 4],
    /// Its paddings.
    paddings: [f32; 4],
}

impl Boxes {
    /// Returns the outline of the part a word such as `padding-box` names.
    fn part(&self, word: Word) -> (Rect, Corners) {
        match word {
            Word::PADDING_BOX => (self.padding, self.corners.inside(self.sides)),
            Word::CONTENT_BOX | Word::FILL_BOX => {
                let both = std::array::from_fn(|at| self.sides[at] + self.paddings[at]);
                (self.content, self.corners.inside(both))
            }
            _ => (self.border, self.corners),
        }
    }
}

/// What a picture is painted for, which says how it looks.
#[derive(Clone, Copy)]
pub(crate) enum Of<'s> {
    /// A box.
    Spot(u32),
    /// An element of a drawing, which has no box, with its style.
    Element(NodeRef, &'s Rc<Style>),
}

impl From<u32> for Of<'_> {
    /// Takes a number as that of a box.
    fn from(spot: u32) -> Self {
        Of::Spot(spot)
    }
}

/// A picture that fills a part of a box.
pub(crate) enum Image<'v> {
    /// Pixels.
    Pixels(Arc<Surface>, Natural),
    /// The pixels of the picture at an address, which nobody asked for yet.
    File(&'v str, Natural),
    /// A document made of shapes.
    Vector(NodeRef, Natural),
    /// A gradient.
    Gradient(&'v Function),
    /// One color.
    Plain([u8; 4]),
    /// A picture changed by a list of filters.
    Filtered(Box<Image<'v>>, Value),
}

impl Image<'_> {
    /// Returns the size it has by itself.
    pub(crate) fn natural(&self) -> Natural {
        match self {
            Image::Pixels(_, natural) | Image::File(_, natural) | Image::Vector(_, natural) => {
                *natural
            }
            Image::Filtered(source, _) => source.natural(),
            _ => Natural::default(),
        }
    }

    /// Returns the picture as one that has so many of its pixels for each one
    /// of the page. A document made of shapes has no pixels and stays as it is.
    fn denser(mut self, resolution: f64) -> Self {
        if let Image::Pixels(_, natural) | Image::File(_, natural) = &mut self {
            natural.width = natural.width.map(|width| width / resolution);
            natural.height = natural.height.map(|height| height / resolution);
        }
        self
    }
}

/// One background or mask of several.
struct Layer<'v> {
    /// The picture.
    image: &'v Value,
    /// Its size.
    size: &'v [Value],
    /// Where it is, across and down.
    position: (Option<&'v Value>, Option<&'v Value>),
    /// How it is repeated across and down.
    repeats: (Word, Word),
    /// The part of the box it is placed in.
    origin: Word,
    /// The part of the box it is seen in.
    clip: Word,
    /// Whether it stays where it is in the window.
    is_fixed: bool,
    /// Whether it scrolls with the content of the box.
    is_local: bool,
    /// How it is put onto what is below it.
    mix: Word,
}

impl Layer<'_> {
    /// Returns how a layer of a mask is put onto those below it.
    fn blend(&self) -> Blend {
        match self.mix {
            Word::SUBTRACT => Blend::Out,
            Word::INTERSECT => Blend::In,
            Word::EXCLUDE => Blend::Xor,
            _ => Blend::Over,
        }
    }
}

/// Returns one of several values, from the first one on again if there are not
/// as many.
fn nth(style: &Style, property: Property, at: usize) -> &[Value] {
    let value = style.get(property);
    let count = value.layers().count().max(1);
    value.layers().nth(at % count).unwrap_or(&[])
}

/// Returns the first keyword of one of several values.
fn nth_word(style: &Style, property: Property, at: usize) -> Word {
    nth(style, property, at)
        .first()
        .and_then(Value::word)
        .unwrap_or(Word::NONE)
}

/// Reads how something is repeated across and down.
fn repeats(items: &[Value]) -> (Word, Word) {
    let mut words = items.iter().filter_map(Value::word);
    let first = words.next().unwrap_or(Word::REPEAT);
    match first {
        Word::REPEAT_X => (Word::REPEAT, Word::NO_REPEAT),
        Word::REPEAT_Y => (Word::NO_REPEAT, Word::REPEAT),
        _ => (first, words.next().unwrap_or(first)),
    }
}

/// Returns the backgrounds of a style, the one on top first.
fn backgrounds(style: &Style) -> Vec<Layer<'_>> {
    let images = style.get(Property::BACKGROUND_IMAGE).layers();
    images
        .enumerate()
        .filter_map(|(at, image)| {
            Some(Layer {
                image: image.first()?,
                size: nth(style, Property::BACKGROUND_SIZE, at),
                position: (
                    nth(style, Property::BACKGROUND_POSITION_X, at).first(),
                    nth(style, Property::BACKGROUND_POSITION_Y, at).first(),
                ),
                repeats: repeats(nth(style, Property::BACKGROUND_REPEAT, at)),
                origin: nth_word(style, Property::BACKGROUND_ORIGIN, at),
                clip: nth_word(style, Property::BACKGROUND_CLIP, at),
                is_fixed: nth_word(style, Property::BACKGROUND_ATTACHMENT, at) == Word::FIXED,
                is_local: nth_word(style, Property::BACKGROUND_ATTACHMENT, at) == Word::LOCAL,
                mix: nth_word(style, Property::BACKGROUND_BLEND_MODE, at),
            })
        })
        .collect()
}

/// Returns the masks of a style, the one on top first.
fn masks(style: &Style) -> Vec<Layer<'_>> {
    let images = style.get(Property::MASK_IMAGE).layers();
    images
        .enumerate()
        .filter_map(|(at, image)| {
            let position = nth(style, Property::MASK_POSITION, at);
            Some(Layer {
                image: image.first()?,
                size: nth(style, Property::MASK_SIZE, at),
                position: (position.first(), position.get(1)),
                repeats: repeats(nth(style, Property::MASK_REPEAT, at)),
                origin: nth_word(style, Property::MASK_ORIGIN, at),
                clip: nth_word(style, Property::MASK_CLIP, at),
                is_fixed: false,
                is_local: false,
                mix: nth_word(style, Property::MASK_COMPOSITE, at),
            })
        })
        .collect()
}

/// Returns the size of a picture that is as large as fits, or as small as
/// covers a room.
fn fitted(ratio: f64, room: (f64, f64), covers: bool) -> (f64, f64) {
    if (room.0 / room.1.max(1e-9) > ratio) == covers {
        (room.0, room.0 / ratio)
    } else {
        (room.1 * ratio, room.1)
    }
}

/// Returns the size of a picture in a room.
fn sized(size: &[Value], natural: &Natural, room: (f64, f64)) -> (f64, f64) {
    let ratio = natural.ratio.filter(|ratio| *ratio > 0.0);
    let first = size.first();
    for (word, covers) in [(Word::COVER, true), (Word::CONTAIN, false)] {
        if first.is_some_and(|own| own.is(word)) {
            return ratio.map_or(room, |ratio| fitted(ratio, room, covers));
        }
    }
    let read = |value: Option<&Value>, whole: f64| {
        let own = value.filter(|own| own.word().is_none());
        own.and_then(|own| own.resolve(whole))
            .map(|own| own.max(0.0))
    };
    match (read(first, room.0), read(size.get(1), room.1)) {
        (Some(width), Some(height)) => (width, height),
        (Some(width), None) => {
            let own = ratio.map(|ratio| width / ratio);
            (width, own.or(natural.height).unwrap_or(room.1))
        }
        (None, Some(height)) => {
            let own = ratio.map(|ratio| height * ratio);
            (own.or(natural.width).unwrap_or(room.0), height)
        }
        (None, None) => match (natural.width, natural.height, ratio) {
            (Some(width), Some(height), _) => (width, height),
            (Some(width), None, Some(ratio)) => (width, width / ratio),
            (None, Some(height), Some(ratio)) => (height * ratio, height),
            (Some(width), None, None) => (width, room.1),
            (None, Some(height), None) => (room.0, height),
            (None, None, Some(ratio)) => fitted(ratio, room, false),
            (None, None, None) => room,
        },
    }
}

/// Where tiles are along one direction.
#[derive(Clone, Copy)]
struct Row {
    /// Where one of them starts.
    start: f64,
    /// How large they are.
    size: f64,
    /// How far it is from one to the next, or nothing if there is one only.
    step: Option<f64>,
}

impl Row {
    /// Places tiles in a room that starts at `from`.
    fn new(from: f64, room: f64, size: f64, position: Option<&Value>, repeat: Word) -> Row {
        let mut size = size;
        if repeat == Word::ROUND && size > 0.0 {
            size = room / (room / size).round().max(1.0);
        }
        let place = position.and_then(|own| own.resolve(room - size));
        let start = from + place.unwrap_or(0.0);
        let step = match repeat {
            Word::REPEAT | Word::ROUND => Some(size),
            Word::SPACE => {
                let count = (room / size.max(1e-9) + 1e-6).floor();
                if count >= 2.0 {
                    return Row {
                        start: from,
                        size,
                        step: Some(size + (room - size * count) / (count - 1.0)),
                    };
                }
                None
            }
            _ => None,
        };
        Row { start, size, step }
    }

    /// Returns where the tiles that are in a range start.
    fn starts(&self, low: f64, high: f64) -> Vec<f64> {
        let Some(step) = self.step.filter(|step| *step > 1e-3) else {
            return vec![self.start];
        };
        let first = ((low - self.start - self.size) / step).floor() + 1.0;
        let count = ((high - self.start) / step).ceil() - first;
        (0..count.clamp(0.0, MOST_TILES) as usize)
            .map(|at| self.start + (first + at as f64) * step)
            .collect()
    }
}

/// Reports whether a rectangle covers another one.
fn covers(outer: &Rect, inner: &Rect) -> bool {
    let near = 1e-3;
    outer.x <= inner.x + near
        && outer.y <= inner.y + near
        && outer.right() >= inner.right() - near
        && outer.bottom() >= inner.bottom() - near
}

impl<'a> Painter<'a> {
    /// Returns the rectangles of a box, moved to whole pixels. Those of a piece of
    /// a box that was cut are the ones of the whole box.
    pub(crate) fn boxes(&self, spot: u32, matrix: &Matrix) -> Boxes {
        let fragment = &self.spot(spot).fragment;
        let mut border = match fragment.part.as_deref() {
            Some(part) if self.shows_whole(spot) => {
                layout::Bounds::new(Offset::default() - part.at, part.size)
            }
            _ => border_box(fragment),
        };
        let part = fragment.part.as_deref().filter(|_| self.shows_whole(spot));
        let own = &self.view.tree[fragment.id];
        if own.is(flag::FIELDSET)
            && let Some(legend) = self.legend(spot)
        {
            let shift = (legend.size.height - fragment.border.top).or_zero().half();
            border.at.y += shift;
            border.size.height -= shift;
        }
        let border = self.snap(&border.to_rect(), matrix);
        let is_shared = matches!(fragment.extra.as_deref(), Some(Extra::Table(_, Some(_))));
        let sides = if is_shared {
            [0.0; 4]
        } else {
            shape::sides(part.map_or(&fragment.border, |part| &part.border))
        };
        let paddings = shape::sides(part.map_or(&fragment.padding, |part| &part.padding));
        let inside = |rect: &Rect, [top, right, bottom, left]: [f32; 4]| {
            let made = Rect::new(
                rect.x + left,
                rect.y + top,
                (rect.width - left - right).max(0.0),
                (rect.height - top - bottom).max(0.0),
            );
            self.snap(&made, matrix)
        };
        let padding = inside(&border, sides);
        let mut corners = Corners::of(self.style(spot), &border);
        if let Shape::Inline(starts, ends, _) = fragment.shape {
            if !starts {
                corners.cut(0);
                corners.cut(3);
            }
            if !ends {
                corners.cut(1);
                corners.cut(2);
            }
        }
        Boxes {
            border,
            padding,
            content: inside(&padding, paddings),
            corners,
            sides,
            paddings,
        }
    }

    /// Returns where the legend of a group is.
    pub(crate) fn legend(&self, spot: u32) -> Option<layout::Bounds> {
        let fragment = &self.spot(spot).fragment;
        fragment
            .children
            .iter()
            .find(|child| self.view.tree[child.fragment.id].is(flag::LEGEND))
            .map(|child| layout::Bounds::new(child.place(), child.fragment.size))
    }

    /// Returns the spot whose background fills the page: that of the root
    /// element, or of the body if it has none.
    fn page_spot(&self) -> Option<u32> {
        let tree = &self.view.tree;
        let find = |wanted: u32| {
            let at = tree.boxes.iter().position(|own| own.is(wanted))?;
            self.view.spots_of(layout::tree::BoxId(at as u32)).next()
        };
        let root = find(flag::ROOT)?;
        if has_background(self.style(root)) {
            return Some(root);
        }
        let is_open = |spot: u32| self.style(spot).get(Property::CONTAIN).is(Word::NONE);
        find(flag::BODY)
            .filter(|body| is_open(root) && is_open(*body) && has_background(self.style(*body)))
    }

    /// Returns the map the background of the page is painted with. The root
    /// element's own transform does not move it.
    fn canvas_matrix(&self, root: u32) -> Option<Matrix> {
        if !layout::tree::is_transformed(self.style(root)) {
            return self.matrix(root);
        }
        let mut place = self.places[root as usize];
        place.map = None;
        let layer = self.layers.last().expect("there is always one");
        layer.map.after(&Plane::of_place(&place)).flat()
    }

    /// Paints the background of the page.
    fn page(&mut self) {
        let Some(spot) = self.page_spot() else { return };
        let Some(root) = self
            .view
            .tree
            .boxes
            .iter()
            .position(|own| own.is(flag::ROOT))
        else {
            return;
        };
        let root = self.view.spots_of(layout::tree::BoxId(root as u32)).next();
        let Some(matrix) = root.and_then(|root| self.canvas_matrix(root)) else {
            return;
        };
        let Some(back) = paint::invert(&matrix) else {
            return;
        };
        let mut boxes = self.boxes(root.unwrap_or(spot), &matrix);
        boxes.corners = Default::default();
        let area = self.clip_area();
        let all = Rect::new(0.0, 0.0, area.right as f32, area.bottom as f32).mapped(&back);
        let value = root.map(|root| self.style(root).get(Property::CLIP_PATH));
        let cut = root
            .zip(value.filter(|value| !value.is(Word::NONE)))
            .and_then(|(root, value)| self.clip_outline(root, value));
        let all = Some(all.grown(1.0));
        match cut {
            Some(cut) => self.within_cut(&cut, &matrix, |painter| {
                painter.background(spot, &boxes, &matrix, all);
            }),
            None => self.background(spot, &boxes, &matrix, all),
        }
    }

    /// Paints the shadows, background and borders of a box.
    pub(crate) fn decor(&mut self, spot: u32) {
        if spot == 0 {
            return self.page();
        }
        let style = self.style(spot);
        let fragment = &self.spot(spot).fragment;
        let own = &self.view.tree[fragment.id];
        if own.is(flag::ANONYMOUS) && !matches!(fragment.extra.as_deref(), Some(Extra::Gaps(_))) {
            return;
        }
        let is_simple = fragment.extra.is_none()
            && fragment.part.is_none()
            && style.get(Property::BOX_SHADOW).is(Word::NONE);
        let is_bare = style.shares_group(&self.usual, Property::BORDER_TOP_WIDTH);
        if is_simple && is_bare && !has_background(style) {
            return;
        }
        let Some(matrix) = self.matrix(spot) else {
            return;
        };
        if is_simple && self.is_away(fragment, style, &matrix) {
            return;
        }
        let is_empty_cell = matches!(own.kind, layout::tree::Kind::Cell)
            && fragment.children.is_empty()
            && style.word(Property::EMPTY_CELLS) == Word::HIDE
            && style.word(Property::BORDER_COLLAPSE) == Word::SEPARATE;
        if is_empty_cell {
            return;
        }
        let piece = self.shows_whole(spot);
        let piece = piece.then(|| self.piece_outline(spot, &matrix)).flatten();
        match piece {
            Some(piece) => self.within(&piece, &matrix, Rule::NonZero, |painter| {
                painter.box_decor(spot, &matrix);
            }),
            None => self.box_decor(spot, &matrix),
        }
        if let Some(Extra::Gaps(gaps) | Extra::Grid(_, Some(gaps))) = fragment.extra.as_deref() {
            if !self.view.is_clipping(spot) {
                return self.gap_rules(style, gaps, fragment, &matrix);
            }
            let (x, y) = self.view.scroll(self.stage, spot);
            let (x, y) = (x as f32, y as f32);
            let scrolled = Matrix {
                dx: matrix.dx - (matrix.xx * x + matrix.xy * y),
                dy: matrix.dy - (matrix.yx * x + matrix.yy * y),
                ..matrix
            };
            let mut inside = Outline::default();
            paint::add_rect(&mut inside, &self.boxes(spot, &matrix).padding);
            self.within(&inside, &matrix, Rule::NonZero, |painter| {
                painter.gap_rules(style, gaps, fragment, &scrolled);
            });
        }
    }

    /// Reports whether a box without shadows is painted only where nothing is
    /// seen.
    fn is_away(&self, fragment: &Fragment, style: &Style, matrix: &Matrix) -> bool {
        let is_kept = style.get(Property::BORDER_IMAGE_SOURCE).is(Word::NONE)
            && style.get(Property::BORDER_SHAPE).is(Word::NONE);
        let border = border_box(fragment).to_rect().mapped(matrix).grown(2.0);
        is_kept && Area::around(&border).shared(&self.clip_area()).is_empty()
    }

    /// Reports whether something is a piece of a box that was cut whose
    /// decorations depend on how large the whole box is.
    fn shows_whole(&self, spot: u32) -> bool {
        const RADII: [Property; 4] = [
            Property::BORDER_TOP_LEFT_RADIUS,
            Property::BORDER_TOP_RIGHT_RADIUS,
            Property::BORDER_BOTTOM_RIGHT_RADIUS,
            Property::BORDER_BOTTOM_LEFT_RADIUS,
        ];
        const LOOKS: [Property; 4] = [
            Property::BORDER_TOP_STYLE,
            Property::BORDER_RIGHT_STYLE,
            Property::BORDER_BOTTOM_STYLE,
            Property::BORDER_LEFT_STYLE,
        ];
        if self.spot(spot).fragment.part.is_none() {
            return false;
        }
        let style = self.style(spot);
        let initial = Style::initial();
        let is_plain = |look: &Property| matches!(style.word(*look), Word::NONE | Word::SOLID);
        matches!(
            self.spot(spot).fragment.extra.as_deref(),
            Some(Extra::Table(..))
        ) || !style.get(Property::BACKGROUND_IMAGE).is(Word::NONE)
            || !style.get(Property::BOX_SHADOW).is(Word::NONE)
            || !style.get(Property::BORDER_IMAGE_SOURCE).is(Word::NONE)
            || !style.get(Property::MASK_IMAGE).is(Word::NONE)
            || RADII
                .iter()
                .any(|name| style.get(*name) != initial.get(*name))
            || !LOOKS.iter().all(is_plain)
    }

    /// Returns where the decorations of a piece of a box that was cut are seen:
    /// everywhere but past the sides it was cut at. Returns nothing for boxes that
    /// are whole.
    pub(crate) fn piece_outline(&self, spot: u32, matrix: &Matrix) -> Option<Outline> {
        let fragment = &self.spot(spot).fragment;
        let part = fragment.part.as_deref()?;
        let shown = border_box(fragment);
        let is_table = matches!(fragment.extra.as_deref(), Some(Extra::Table(..)));
        if is_table && (shown.size.width == Len::ZERO || shown.size.height == Len::ZERO) {
            return Some(Outline::default());
        }
        let own = self.snap(&shown.to_rect(), matrix);
        let first = shown.at + part.at;
        let end = first + Offset::new(shown.size.width, shown.size.height);
        let far = |is_cut: bool| if is_cut { 0.0 } else { FAR };
        let (left, top) = (far(first.x > Len::ZERO), far(first.y > Len::ZERO));
        let (right, bottom) = (far(end.x < part.size.width), far(end.y < part.size.height));
        let seen = Rect::new(
            own.x - left,
            own.y - top,
            own.width + left + right,
            own.height + top + bottom,
        );
        let mut outline = Outline::default();
        paint::add_rect(&mut outline, &seen);
        Some(outline)
    }

    /// Paints the shadows, background and borders of a box or, if it was cut, of
    /// the whole box a piece is from.
    fn box_decor(&mut self, spot: u32, matrix: &Matrix) {
        let style = self.style(spot);
        let own = &self.view.tree[self.spot(spot).fragment.id];
        let boxes = self.boxes(spot, matrix);
        let value = style.get(Property::BOX_SHADOW);
        let shaped = self.shaped(spot, &boxes);
        for shadow in shadows(value).rev().filter(|shadow| !shadow.is_inset) {
            match &shaped {
                Some(shaped) => self.shaped_shadow(&shadow, shaped, matrix, style),
                None => self.outer_shadow(&shadow, &boxes, matrix, style),
            }
        }
        let is_page = own.is(flag::ROOT | flag::BODY) && self.page_spot() == Some(spot);
        if !is_page && has_background(style) {
            match self.part_cells(spot, matrix) {
                Some(cells) => self.within(&cells, matrix, Rule::NonZero, |painter| {
                    painter.background(spot, &boxes, matrix, None);
                }),
                None => self.background(spot, &boxes, matrix, None),
            }
        }
        for shadow in shadows(value).rev().filter(|shadow| shadow.is_inset) {
            match &shaped {
                Some(shaped) => self.shaped_shadow(&shadow, shaped, matrix, style),
                None => self.inner_shadow(&shadow, &boxes, matrix, style),
            }
        }
        self.border(spot, &boxes, matrix);
    }

    /// Returns where the background of a row, a column or a group of them is
    /// seen: inside of its cells and not between them. Returns nothing for
    /// other boxes. The outline is relative to the box.
    fn part_cells(&self, spot: u32, matrix: &Matrix) -> Option<Outline> {
        let is_part = |number: u32| {
            let kind = &self.view.tree[self.spot(number).fragment.id].kind;
            matches!(
                kind,
                Kind::Row | Kind::Rows(_) | Kind::Column | Kind::ColumnGroup
            )
        };
        if !is_part(spot) {
            return None;
        }
        let mut table = spot;
        while table != 0 && is_part(table) {
            table = self.spot(table).parent;
        }
        let place = |mut number: u32| {
            let (mut x, mut y) = (0.0, 0.0);
            while number != table && number != 0 {
                let own = self.spot(number);
                x += own.at.x.to_f32();
                y += own.at.y.to_f32();
                number = own.parent;
            }
            (x, y)
        };
        let (left, top) = place(spot);
        let width = self.spot(spot).fragment.size.width.to_f32();
        let kind = &self.view.tree[self.spot(spot).fragment.id].kind;
        let is_column = matches!(kind, Kind::Column | Kind::ColumnGroup);
        let mut outline = Outline::default();
        let mut number = table + 1;
        while number < self.spot(table).end {
            let cell = self.spot(number);
            if !matches!(self.view.tree[cell.fragment.id].kind, Kind::Cell) {
                number += 1;
                continue;
            }
            let (x, y) = place(number);
            let size = cell.fragment.size;
            let middle = x + size.width.to_f32() / 2.0;
            let is_within = if is_column {
                middle >= left && middle < left + width
            } else {
                number > spot && number < self.spot(spot).end
            };
            if is_within {
                let rect = Rect::new(x - left, y - top, size.width.to_f32(), size.height.to_f32());
                paint::add_rect(&mut outline, &self.snap(&rect, matrix));
            }
            number = cell.end;
        }
        Some(outline)
    }

    /// Paints a shape that is blurred.
    fn blurred(
        &mut self,
        outline: &Outline,
        rule: Rule,
        matrix: &Matrix,
        blur: f32,
        paint: &Paint,
    ) {
        let grows = (matrix.xx * matrix.yy - matrix.xy * matrix.yx).abs().sqrt();
        let deviation = blur * grows / 2.0;
        if deviation < 0.05 {
            return self.fill(outline, matrix, rule, paint);
        }
        let far = (deviation * 3.0).ceil() as i32;
        let area = self.clip_area();
        let mut around = Area::new(
            area.left - far,
            area.top - far,
            area.right + far,
            area.bottom + far,
        );
        if let Some((low, high)) = outline.bounds() {
            let own = Rect::new(low.x, low.y, high.x - low.x, high.y - low.y).mapped(matrix);
            around = around.shared(&Area::around(&own.grown(far as f32)));
        }
        let made = self.apart(around, |painter| {
            let moved = Matrix {
                dx: matrix.dx - around.left as f32,
                dy: matrix.dy - around.top as f32,
                ..*matrix
            };
            painter.fill(outline, &moved, rule, paint);
        });
        if let Some((mut surface, at)) = made {
            paint::apply_filter(&mut surface, &[Filter::Blur(deviation, deviation)]);
            self.draw(surface, at, 1.0, Blend::Over);
        }
    }

    /// Paints a shadow around a box.
    fn outer_shadow(&mut self, shadow: &Shadow<'_>, boxes: &Boxes, matrix: &Matrix, style: &Style) {
        let Some(paint) = self.color(shadow.color, style) else {
            return;
        };
        let by = shadow.spread;
        let own = &boxes.border;
        let rect = Rect::new(
            own.x + shadow.x - by,
            own.y + shadow.y - by,
            own.width + by * 2.0,
            own.height + by * 2.0,
        );
        if rect.is_empty() {
            return;
        }
        let mut outline = Outline::default();
        boxes.corners.inside([-by; 4]).add(&mut outline, &rect);
        let mut around = Outline::default();
        let far = shadow.blur * 2.0 + 2.0;
        paint::add_rect(&mut around, &rect.joined(own).grown(far));
        if shadow.blur == 0.0 && boxes.corners.is_rounded() && covers_border(style) {
            let under = own.grown(-1.0);
            boxes.corners.inside([1.0; 4]).add(&mut around, &under);
        } else {
            boxes.corners.add(&mut around, own);
        }
        self.within(&around, matrix, Rule::EvenOdd, |painter| {
            painter.blurred(&outline, Rule::NonZero, matrix, shadow.blur, &paint);
        });
    }

    /// Paints a shadow inside of a box.
    fn inner_shadow(&mut self, shadow: &Shadow<'_>, boxes: &Boxes, matrix: &Matrix, style: &Style) {
        let Some(paint) = self.color(shadow.color, style) else {
            return;
        };
        let (own, corners) = boxes.part(Word::PADDING_BOX);
        let by = shadow.spread;
        let hole = Rect::new(
            own.x + shadow.x + by,
            own.y + shadow.y + by,
            own.width - by * 2.0,
            own.height - by * 2.0,
        );
        let mut outline = Outline::default();
        paint::add_rect(&mut outline, &own.grown(shadow.blur * 3.0 + 2.0));
        if !hole.is_empty() {
            corners.inside([by; 4]).add(&mut outline, &hole);
        }
        let mut around = Outline::default();
        corners.add(&mut around, &own);
        self.within(&around, matrix, Rule::NonZero, |painter| {
            painter.blurred(&outline, Rule::EvenOdd, matrix, shadow.blur, &paint);
        });
    }

    /// Returns the paint of a color, or nothing if it cannot be seen.
    pub(crate) fn color(&self, value: &Value, style: &Style) -> Option<Paint> {
        let color = color::resolve(value, &self.around(style))?.to_rgba().0;
        (color[3] > 0).then(|| Paint::color(color))
    }

    /// Paints the background of a box, or of the page if `all` is what is seen
    /// of it.
    fn background(&mut self, spot: u32, boxes: &Boxes, matrix: &Matrix, all: Option<Rect>) {
        let style = self.style(spot);
        if self.omits_backgrounds && style.word(Property::PRINT_COLOR_ADJUST) != Word::EXACT {
            return;
        }
        let mut layers = backgrounds(style);
        if self.view.is_clipping(spot) && self.view.is_scroller(spot) {
            let seen = layers.iter_mut().filter(|layer| layer.is_local);
            for layer in seen.filter(|layer| layer.clip == Word::BORDER_BOX) {
                layer.clip = Word::PADDING_BOX;
            }
        }
        let clip = layers.last().map_or(Word::BORDER_BOX, |layer| layer.clip);
        let color = style.rgba(Property::BACKGROUND_COLOR).0;
        let is_mixed = layers.iter().any(|layer| layer.mix != Word::NORMAL);
        if is_mixed {
            let mut around = boxes.border;
            if let Some(shaped) = self.shaped(spot, boxes) {
                around = around.joined(&shaped.outer.bounds(0.0));
            }
            let area = Area::around(&around.mapped(matrix)).shared(&self.clip_area());
            let made = self.apart(area, |painter| {
                let moved = Matrix {
                    dx: matrix.dx - area.left as f32,
                    dy: matrix.dy - area.top as f32,
                    ..*matrix
                };
                painter.background_layers(spot, &layers, (clip, color), boxes, &moved, all);
            });
            if let Some((surface, at)) = made {
                self.draw(surface, at, 1.0, Blend::Over);
            }
            return;
        }
        self.background_layers(spot, &layers, (clip, color), boxes, matrix, all);
    }

    /// Paints the color and the pictures of a background.
    fn background_layers(
        &mut self,
        spot: u32,
        layers: &[Layer<'a>],
        (clip, color): (Word, [u8; 4]),
        boxes: &Boxes,
        matrix: &Matrix,
        all: Option<Rect>,
    ) {
        if color[3] > 0 {
            let paint = Paint::color(color);
            self.seen(
                spot,
                clip,
                boxes,
                matrix,
                all,
                |painter, outline, _, matrix| {
                    painter.fill(outline, matrix, Rule::NonZero, &paint);
                },
            );
        }
        for layer in layers.iter().rev() {
            let Some(image) = self.image(spot, layer.image) else {
                continue;
            };
            let blend = Blend::named(layer.mix.name()).unwrap_or(Blend::Over);
            self.seen(
                spot,
                layer.clip,
                boxes,
                matrix,
                all,
                |painter, outline, rect, matrix| {
                    let of = Of::Spot(spot);
                    painter.tiles(of, layer, &image, boxes, (outline, rect), matrix, blend);
                },
            );
        }
    }

    /// Calls a function with the outline a background is seen in, and with the
    /// map to use. Backgrounds that are only seen in text or in what borders
    /// paint are cut to that.
    fn seen(
        &mut self,
        spot: u32,
        clip: Word,
        boxes: &Boxes,
        matrix: &Matrix,
        all: Option<Rect>,
        paint: impl FnOnce(&mut Self, &Outline, &Rect, &Matrix),
    ) {
        let is_area = clip == Word::BORDER_AREA && all.is_none();
        let shaped = all.is_none().then(|| self.shaped(spot, boxes)).flatten();
        if !is_area && let Some(shaped) = &shaped {
            let (own, content) = match clip {
                Word::PADDING_BOX => (&shaped.inner, None),
                Word::CONTENT_BOX | Word::FILL_BOX => (&shaped.inner, Some(boxes.content)),
                _ => (&shaped.outer, None),
            };
            let bounds = own.bounds(0.0);
            let mut outline = Outline::default();
            paint::add_rect(&mut outline, &bounds);
            let layer = self.layer();
            let before = layer.clips.last().expect("there is always one");
            let mut within = own.region(before, 0.0, matrix);
            if let Some(content) = content {
                let mut inside = Outline::default();
                paint::add_rect(&mut inside, &content);
                within = within.within(&inside, matrix, Rule::NonZero, true);
            }
            return self.within_clip(within, |painter| {
                paint(painter, &outline, &bounds, matrix);
            });
        }
        let (rect, corners) = match (all, &shaped) {
            (Some(all), _) => (all, Default::default()),
            (None, Some(shaped)) => (shaped.outer.bounds(0.0), Default::default()),
            (None, None) if is_area => (boxes.border, Default::default()),
            (None, None) => boxes.part(clip),
        };
        if rect.is_empty() {
            return;
        }
        let mut outline = Outline::default();
        corners.add(&mut outline, &rect);
        let is_text = clip == Word::TEXT && all.is_none();
        if !is_text && !is_area {
            return paint(self, &outline, &rect, matrix);
        }
        let area = Area::around(&rect.mapped(matrix)).shared(&self.clip_area());
        let moved = Matrix {
            dx: matrix.dx - area.left as f32,
            dy: matrix.dy - area.top as f32,
            ..*matrix
        };
        let Some((mut surface, at)) = self.apart(area, |painter| {
            paint(painter, &outline, &rect, &moved);
        }) else {
            return;
        };
        let end = self.view.spot(spot).end;
        let clips = self.style(spot).get(Property::BACKGROUND_CLIP);
        let has_text = is_text || clips.items().iter().any(|item| item.is(Word::TEXT));
        let Some((mut mask, _)) = self.apart(area, |painter| {
            if is_area {
                painter.border_mask(spot, boxes, &moved);
            }
            if has_text {
                for number in spot..end {
                    painter.text_mask(number);
                }
            }
        }) else {
            return;
        };
        multiply(&mut surface, &mut mask);
        self.draw(surface, at, 1.0, Blend::Over);
    }
    /// Returns the picture a value stands for.
    pub(crate) fn image<'s, 'v>(
        &self,
        of: impl Into<Of<'s>>,
        value: &'v Value,
    ) -> Option<Image<'v>> {
        let of = of.into();
        let style = self.looks(of).0;
        match value {
            Value::Url(address) => self.pixels(&address.full, style),
            Value::Function(function) if gradient::is_gradient(function) => {
                Some(Image::Gradient(function))
            }
            Value::Function(function) => match function_name(function.name) {
                "image-set" | "-webkit-image-set" => {
                    let (resolution, image) = best_of(function, self.scale)?;
                    Some(self.image(of, image)?.denser(resolution))
                }
                "filter" => {
                    let comma = function
                        .items
                        .iter()
                        .position(|own| *own == Value::Mark(','))?;
                    let source = self.image(of, function.items[..comma].first()?)?;
                    let filters = match &function.items[comma + 1..] {
                        [] => return None,
                        [only] => only.clone(),
                        several => Value::List(Rc::new(several.to_vec())),
                    };
                    Some(Image::Filtered(Box::new(source), filters))
                }
                "image" => {
                    let first = function.items.first()?;
                    if let Value::Url(address) = first
                        && let Some(image) = self.pixels(&address.full, style)
                    {
                        return Some(image);
                    }
                    let color = color::resolve(function.items.last()?, &self.around(style))?;
                    Some(Image::Plain(color.to_rgba().0))
                }
                "cross-fade" | "-webkit-cross-fade" => {
                    let mut own = function.items.iter();
                    own.find_map(|item| self.image(of, item))
                }
                _ => None,
            },
            Value::Text(address) => self.pixels(address, style),
            _ => None,
        }
    }

    /// Returns the picture at an address.
    fn pixels<'v>(&self, address: &'v str, style: &Rc<Style>) -> Option<Image<'v>> {
        let own = self.stage.picture(address, style)?;
        Some(match own.vector {
            Some(vector) => Image::Vector(vector, own.natural),
            None => Image::File(address, own.natural),
        })
    }

    /// Returns how pictures of a style are made larger.
    pub(crate) fn smoothing(style: &Style) -> Smoothing {
        match style.word(Property::IMAGE_RENDERING) {
            Word::PIXELATED | Word::CRISP_EDGES => Smoothing::Nearest,
            _ => Smoothing::Smooth,
        }
    }

    /// Returns a picture drawn as large as a tile and changed by filters. A
    /// picture of pixels that is made larger is changed at its own size, as
    /// far across as its pixels go, so that the filters leave no soft edges
    /// inside it.
    pub(crate) fn filtered(
        &mut self,
        of: Of<'_>,
        source: &Image<'_>,
        filters: &Value,
        tile: &Rect,
    ) -> Option<Surface> {
        let own = Rect::new(0.0, 0.0, tile.width, tile.height);
        let pixels = match source {
            Image::Pixels(_, natural) | Image::File(_, natural) => natural.width,
            _ => None,
        };
        let detail = pixels.map_or(1.0, |width| {
            (width / f64::from(tile.width.max(1.0))).min(1.0)
        });
        let grows = (self.scale * detail) as f32;
        let scale = Matrix {
            xx: grows,
            yy: grows,
            ..Matrix::IDENTITY
        };
        let mut outline = Outline::default();
        paint::add_rect(&mut outline, &own);
        let (mut surface, _) = self.apart(Area::around(&own.mapped(&scale)), |painter| {
            painter.picture(of, source, &own, (&outline, &own), &scale, Blend::Over);
        })?;
        let (style, node) = self.looks(of);
        let node = node?;
        self.change(
            &mut surface,
            node,
            style,
            filters,
            grows,
            Some(&own),
            &scale,
        );
        Some(surface)
    }

    /// Paints a picture into a rectangle, only inside of an outline that has
    /// its own rectangle. `part` is the part of the picture that is used.
    pub(crate) fn picture<'s>(
        &mut self,
        of: impl Into<Of<'s>>,
        image: &Image<'_>,
        tile: &Rect,
        (outline, rect): (&Outline, &Rect),
        matrix: &Matrix,
        blend: Blend,
    ) {
        if tile.is_empty() {
            return;
        }
        let of = of.into();
        let style = self.looks(of).0;
        let moved = matrix.after(&Matrix {
            dx: tile.x,
            dy: tile.y,
            ..Matrix::IDENTITY
        });
        let source = match image {
            Image::Plain(color) => Source::Color(paint::premultiply(*color)),
            Image::File(address, natural) => {
                let is_seen = self.reaches(&tile.shared(rect), matrix);
                let surface = is_seen.then(|| self.stage.pixels(address, style)).flatten();
                let Some(surface) = surface else {
                    return;
                };
                let own = Image::Pixels(surface, *natural);
                return self.picture(of, &own, tile, (outline, rect), matrix, blend);
            }
            Image::Vector(document, natural) => {
                let size = (f64::from(tile.width), f64::from(tile.height));
                let Some(surface) = self.vector(*document, size, style) else {
                    return;
                };
                let own = Image::Pixels(surface, *natural);
                return self.picture(of, &own, tile, (outline, rect), matrix, blend);
            }
            Image::Filtered(source, filters) => {
                let Some(surface) = self.filtered(of, source, filters, tile) else {
                    return;
                };
                let own = Image::Pixels(Arc::new(surface), source.natural());
                return self.picture(of, &own, tile, (outline, rect), matrix, blend);
            }
            Image::Pixels(surface, _) => {
                let (width, height) = (surface.width as f32, surface.height as f32);
                let map = moved.after(&Matrix {
                    xx: tile.width / width,
                    yy: tile.height / height,
                    ..Matrix::IDENTITY
                });
                Source::Tile(Tile {
                    surface: surface.clone(),
                    part: [0.0, 0.0, width, height],
                    projection: Projection::from(&map),
                    repeats: (false, false),
                    smoothing: Self::smoothing(style),
                })
            }
            Image::Gradient(function) => {
                let size = (f64::from(tile.width), f64::from(tile.height));
                let around = self.around(style);
                let Some(mut own) = gradient::read(function, size, &around) else {
                    return;
                };
                own.matrix = moved.after(&own.matrix);
                Source::Gradient(Arc::new(own))
            }
        };
        let paint = Paint {
            blend,
            ..Paint::new(source)
        };
        if covers(tile, rect) {
            self.fill(outline, matrix, Rule::NonZero, &paint);
        } else {
            let own = tile.shared(rect);
            self.fill_rect(&own, matrix, &paint);
        }
    }

    /// Returns the area a layer that scrolls with the content of a box is placed
    /// in: `area` grown by what the box can be scrolled by, past `port`, and
    /// moved by how far it is scrolled.
    fn scrolled_area(&self, spot: u32, area: Rect, port: &Rect) -> Rect {
        let fragment = &self.spot(spot).fragment;
        let inner = fragment.padding_box();
        let all = inner.joined(&fragment.spill);
        let wider = all.size.width.to_f32() - port.width;
        let taller = all.size.height.to_f32() - port.height;
        let (x, y) = self.view.scroll(self.stage, spot);
        Rect::new(
            area.x - x as f32,
            area.y - y as f32,
            area.width + wider.max(0.0),
            area.height + taller.max(0.0),
        )
    }

    /// Paints a picture as often as is asked for.
    #[allow(clippy::too_many_arguments)]
    fn tiles(
        &mut self,
        of: Of<'_>,
        layer: &Layer<'_>,
        image: &Image<'_>,
        boxes: &Boxes,
        (outline, rect): (&Outline, &Rect),
        matrix: &Matrix,
        blend: Blend,
    ) {
        let mut area = boxes.part(layer.origin).0;
        if let Of::Spot(spot) = of {
            let place = &self.places[spot as usize];
            if layer.is_fixed && place.map.is_none() {
                area = Rect::new(
                    -place.x as f32,
                    -place.y as f32,
                    self.view.size.width.to_f32(),
                    self.view.size.height.to_f32(),
                );
            }
            if layer.is_local && self.view.is_scroller(spot) {
                area = self.scrolled_area(spot, area, &boxes.padding);
            }
        }
        let room = (f64::from(area.width), f64::from(area.height));
        let natural = image.natural().times(self.looks(of).0.zoom);
        let (mut width, mut height) = sized(layer.size, &natural, room);
        let is_auto = |at: usize| layer.size.get(at).is_none_or(|own| own.is(Word::AUTO));
        if let Some(ratio) = natural.ratio {
            let round = |size: f64, room: f64| room / (room / size).round().max(1.0);
            if layer.repeats.0 == Word::ROUND && layer.repeats.1 != Word::ROUND && is_auto(1) {
                height = round(width, room.0) / ratio;
            }
            if layer.repeats.1 == Word::ROUND && layer.repeats.0 != Word::ROUND && is_auto(0) {
                width = round(height, room.1) * ratio;
            }
        }
        if width <= 0.0 || height <= 0.0 {
            return;
        }
        let made;
        let mut image = image;
        let own = match image {
            _ if !self.reaches(rect, matrix) => return,
            Image::Vector(document, natural) => self
                .vector(*document, (width, height), self.looks(of).0)
                .map(|surface| Image::Pixels(surface, *natural)),
            Image::File(address, natural) => {
                let surface = self.stage.pixels(address, self.looks(of).0);
                surface.map(|surface| Image::Pixels(surface, *natural))
            }
            _ => None,
        };
        if let Some(own) = own {
            made = own;
            image = &made;
        } else if matches!(image, Image::Vector(..) | Image::File(..)) {
            return;
        }
        let across = Row::new(
            area.x.into(),
            room.0,
            width,
            layer.position.0,
            layer.repeats.0,
        );
        let down = Row::new(
            area.y.into(),
            room.1,
            height,
            layer.position.1,
            layer.repeats.1,
        );
        let is_simple = |row: &Row| row.step.is_none_or(|step| (step - row.size).abs() < 1e-6);
        let is_square = covers_rect(outline);
        if let Image::Pixels(surface, _) = image
            && (across.step.is_some() || down.step.is_some())
            && is_simple(&across)
            && is_simple(&down)
        {
            let (own_width, own_height) = (surface.width as f32, surface.height as f32);
            let map = matrix.after(&Matrix {
                xx: across.size as f32 / own_width,
                yx: 0.0,
                xy: 0.0,
                yy: down.size as f32 / own_height,
                dx: across.start as f32,
                dy: down.start as f32,
            });
            let paint = Paint {
                blend,
                ..Paint::new(Source::Tile(Tile {
                    surface: surface.clone(),
                    part: [0.0, 0.0, own_width, own_height],
                    projection: Projection::from(&map),
                    repeats: (across.step.is_some(), down.step.is_some()),
                    smoothing: Self::smoothing(self.looks(of).0),
                }))
            };
            let mut seen = *rect;
            if across.step.is_none() {
                (seen.x, seen.width) = (across.start as f32, across.size as f32);
            }
            if down.step.is_none() {
                (seen.y, seen.height) = (down.start as f32, down.size as f32);
            }
            if across.step.is_some() && down.step.is_some() {
                return self.fill(outline, matrix, Rule::NonZero, &paint);
            }
            let seen = self.snap(&seen, matrix).shared(rect);
            return self.cut(outline, matrix, is_square, |painter| {
                painter.fill_rect(&seen, matrix, &paint);
            });
        }
        let is_large = across.step.is_none() && down.step.is_none();
        let first = Rect::new(
            across.start as f32,
            down.start as f32,
            across.size as f32,
            down.size as f32,
        );
        if (is_large || covers(&first, rect)) && covers(&self.snap(&first, matrix), rect) {
            let own = self.snap(&first, matrix);
            return self.picture(of, image, &own, (outline, rect), matrix, blend);
        }
        let columns = across.starts(rect.x.into(), rect.right().into());
        let rows = down.starts(rect.y.into(), rect.bottom().into());
        if columns.len() as f64 * rows.len() as f64 > MOST_TILES {
            return;
        }
        self.cut(outline, matrix, is_square, |painter| {
            for y in &rows {
                for x in &columns {
                    let own = Rect::new(*x as f32, *y as f32, first.width, first.height);
                    let own = painter.snap(&own, matrix);
                    painter.picture(of, image, &own, (outline, rect), matrix, blend);
                }
            }
        });
    }

    /// Paints inside of an outline. Nothing is cut off if it `is_square`.
    fn cut(
        &mut self,
        outline: &Outline,
        matrix: &Matrix,
        is_square: bool,
        paint: impl FnOnce(&mut Self),
    ) {
        if is_square {
            paint(self);
        } else {
            self.within(outline, matrix, Rule::NonZero, paint);
        }
    }

    /// Returns the style something painted for has, and its element.
    fn looks<'s>(&self, of: Of<'s>) -> (&'s Rc<Style>, Option<NodeRef>)
    where
        'a: 's,
    {
        match of {
            Of::Spot(spot) => {
                let node = self.view.tree[self.spot(spot).fragment.id].node;
                (self.style(spot), node)
            }
            Of::Element(node, style) => (style, Some(node)),
        }
    }

    /// Returns how much of an element of a drawing is seen through the
    /// pictures of its `mask-image`, on a surface of the size of `area`.
    /// `matrix` leads from the units of the drawing to that surface, `fill` is
    /// the box around the element's shape, `stroke` the one around its stroke
    /// and `view` the size of the drawing.
    pub(crate) fn drawing_mask(
        &mut self,
        node: NodeRef,
        style: &Rc<Style>,
        area: Area,
        matrix: &Matrix,
        (fill, stroke): (Rect, Rect),
        view: Rect,
    ) -> Option<Surface> {
        let layers = masks(style);
        let of = Of::Element(node, style);
        let size = Area::new(0, 0, area.width(), area.height());
        let mut has_picture = false;
        let made = self.apart(size, |painter| {
            for (at, layer) in layers.iter().enumerate().rev() {
                let is_last = at + 1 == layers.len();
                let Some(image) = painter.image(of, layer.image) else {
                    continue;
                };
                has_picture = true;
                let part = |word: Word| match word {
                    Word::VIEW_BOX => view,
                    Word::FILL_BOX | Word::CONTENT_BOX | Word::PADDING_BOX => fill,
                    _ => stroke,
                };
                let boxes = Boxes {
                    border: part(layer.origin),
                    padding: part(layer.origin),
                    content: part(layer.origin),
                    corners: Corners::default(),
                    sides: [0.0; 4],
                    paddings: [0.0; 4],
                };
                let seen = match layer.clip {
                    Word::NO_CLIP => paint::invert(matrix).map(|back| {
                        let whole = Rect::new(0.0, 0.0, size.right as f32, size.bottom as f32);
                        whole.mapped(&back)
                    }),
                    clip => Some(part(clip)),
                };
                let Some(seen) = seen else {
                    continue;
                };
                let mut outline = Outline::default();
                paint::add_rect(&mut outline, &seen);
                let own = painter.apart(size, |painter| {
                    let to = (&outline, &seen);
                    painter.tiles(of, layer, &image, &boxes, to, matrix, Blend::Over);
                });
                if let Some((mut surface, _)) = own {
                    if nth_word(style, Property::MASK_MODE, at) == Word::LUMINANCE {
                        by_light(&mut surface);
                    }
                    let blend = if is_last { Blend::Over } else { layer.blend() };
                    painter.draw(surface, (0, 0), 1.0, blend);
                }
            }
        });
        made.filter(|_| has_picture).map(|(surface, _)| surface)
    }

    /// Makes the layer on top as opaque as the masks of a box are.
    pub(crate) fn mask(&mut self, spot: u32) {
        let style = self.style(spot);
        let Some(matrix) = self.matrix(spot) else {
            return;
        };
        let boxes = self.boxes(spot, &matrix);
        let area = self.clip_area();
        let layers = masks(style);
        let is_light = |at: usize| nth_word(style, Property::MASK_MODE, at) == Word::LUMINANCE;
        let made = self.apart(area, |painter| {
            for (at, layer) in layers.iter().enumerate().rev() {
                let blend = if at + 1 == layers.len() {
                    Blend::Over
                } else {
                    layer.blend()
                };
                let node = painter.view.tree[painter.spot(spot).fragment.id].node;
                let element = node.and_then(|node| painter.reference(node, layer.image));
                if let Some(element) = element {
                    let view = &painter.view.size;
                    let scope = Scope::new((view.width.to_f64(), view.height.to_f64()));
                    let own = Some(&boxes.border);
                    if let Some(mut surface) =
                        painter.mask_surface(element, area, &matrix, own, &scope)
                    {
                        if is_light(at) {
                            by_light(&mut surface);
                        }
                        painter.draw(surface, (0, 0), 1.0, blend);
                    }
                    continue;
                }
                let Some(image) = painter.image(spot, layer.image) else {
                    continue;
                };
                let own = painter.apart(area, |painter| {
                    let seen = Rect::new(0.0, 0.0, area.right as f32, area.bottom as f32);
                    let all = (layer.clip == Word::NO_CLIP)
                        .then(|| paint::invert(&matrix))
                        .flatten()
                        .map(|back| seen.mapped(&back));
                    painter.seen(
                        spot,
                        layer.clip,
                        &boxes,
                        &matrix,
                        all,
                        |painter, outline, rect, matrix| {
                            let to = (outline, rect);
                            let of = Of::Spot(spot);
                            painter.tiles(of, layer, &image, &boxes, to, matrix, Blend::Over);
                        },
                    );
                });
                if let Some((mut surface, _)) = own {
                    if is_light(at) {
                        by_light(&mut surface);
                    }
                    painter.draw(surface, (0, 0), 1.0, blend);
                }
            }
        });
        if let Some((mut made, _)) = made {
            multiply(&mut self.layer().surface, &mut made);
        }
    }
}

/// Reports whether an outline is a rectangle.
fn covers_rect(outline: &Outline) -> bool {
    outline.segments.len() <= 5
}

/// Reports whether an opaque background color covers the whole border box, so
/// that what is under its edge cannot be seen.
fn covers_border(style: &Style) -> bool {
    let clips = style.get(Property::BACKGROUND_CLIP).items();
    style.rgba(Property::BACKGROUND_COLOR).0[3] == u8::MAX
        && clips.last().is_some_and(|clip| clip.is(Word::BORDER_BOX))
}

/// Reports whether a box has a background that can be seen.
fn has_background(style: &Style) -> bool {
    let images = style.get(Property::BACKGROUND_IMAGE);
    !images.is(Word::NONE) || style.rgba(Property::BACKGROUND_COLOR).0[3] > 0
}

/// Makes a surface as opaque as another one of the same size.
pub(crate) fn multiply(surface: &mut Surface, by: &mut Surface) {
    surface.rasterize();
    by.rasterize();
    for (pixel, by) in surface.pixels.iter_mut().zip(&by.pixels) {
        let share = u32::from(by[3]);
        if share < 255 {
            *pixel = pixel.map(|part| ((u32::from(part) * share + 127) / 255) as u8);
        }
    }
}

/// Makes every pixel of a mask that is read by its light as opaque as it is
/// light.
fn by_light(surface: &mut Surface) {
    surface.rasterize();
    for pixel in &mut surface.pixels {
        let [red, green, blue, _] = pixel.map(u32::from);
        let light = (red * 2126 + green * 7152 + blue * 722 + 5000) / 10000;
        *pixel = [light as u8; 4];
    }
}

/// Returns the picture of a set that is best for a number of pixels for each
/// one of the page, with the number it was made for. Pictures of a type that
/// cannot be shown, or for no pixels at all, are left out.
fn best_of(function: &Function, scale: f64) -> Option<(f64, &Value)> {
    let mut best: Option<(f64, &Value)> = None;
    for part in function.items.split(|item| *item == Value::Mark(',')) {
        let Some(image) = part.first() else { continue };
        let own = part[1..].iter().find_map(|item| match item {
            Value::Size(..) | Value::Calc(_) => item.canonical(),
            _ => None,
        });
        let own = own.unwrap_or(1.0);
        let is_strange = part[1..]
            .iter()
            .filter_map(Value::as_function)
            .filter(|function| function_name(function.name) == "type")
            .flat_map(|function| &function.items)
            .any(|item| matches!(item, Value::Text(kind) if !SHOWN_TYPES.contains(&kind.as_str())));
        if is_strange || own <= 0.0 {
            continue;
        }
        let is_better = best.is_none_or(|(known, _)| {
            if known < scale {
                own > known
            } else {
                own >= scale && own < known
            }
        });
        if is_better {
            best = Some((own, image));
        }
    }
    best
}

/// The types of pictures that can be shown.
const SHOWN_TYPES: [&str; 10] = [
    "image/png",
    "image/apng",
    "image/jpeg",
    "image/gif",
    "image/webp",
    "image/avif",
    "image/bmp",
    "image/x-icon",
    "image/vnd.microsoft.icon",
    "image/svg+xml",
];
