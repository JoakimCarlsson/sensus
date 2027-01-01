//! Anchor positioning: boxes that are placed beside other boxes, their anchors.

use crate::align::{self, Placement};
use crate::engine::{INSETS, MARGINS, length};
use crate::fragment::{Fragment, Shape};
use crate::geometry::{Axes, Bounds, Len, Offset, Sides, Size};
use crate::tree::{BoxId, Page, Tree, flag, is_transformed};
use crate::view::{Place, origin, own_transform};
use css::calc::Calc;
use css::style::Style;
use css::transform::Matrix;
use css::value::{Function, Value};
use css::{Flow, Property, Word};
use dom::Atom;

/// The properties of sizes: width and height, then the smallest and the largest.
const SIZES: [Property; 6] = [
    Property::WIDTH,
    Property::HEIGHT,
    Property::MIN_WIDTH,
    Property::MIN_HEIGHT,
    Property::MAX_WIDTH,
    Property::MAX_HEIGHT,
];

use css::position_area::Cells;

/// The values that say where a box goes and how large it is, which the
/// fallbacks of `position-try-fallbacks` change.
#[derive(Clone, PartialEq)]
pub struct Placing {
    /// The insets, clockwise from the top.
    inset: [Value; 4],
    /// The margins, clockwise from the top.
    margin: [Value; 4],
    /// The sizes, in the order of [`SIZES`].
    size: [Value; 6],
    /// `justify-self` and `align-self`, across and down.
    align: [Value; 2],
    /// The cells of `position-area` across and down.
    area: Option<[Cells; 2]>,
    /// `position-anchor`.
    anchor: Value,
}

/// The fallback a box placed by an anchor was given.
#[derive(Clone, PartialEq)]
pub struct Choice {
    /// Its place in `position-try-fallbacks`, counted from 1, or 0 for the
    /// values of the box itself.
    pub entry: usize,
    /// How the lines of the containing block run.
    pub around: Flow,
    /// What the fallbacks were when it was chosen. It counts only while they
    /// stay the same.
    stamp: Stamp,
}

/// The values of `position-try-fallbacks` and `position-try-order` and what
/// the named rules of `@position-try` come to.
#[derive(Clone, PartialEq)]
struct Stamp {
    /// The value of `position-try-fallbacks`.
    fallbacks: Value,
    /// The value of `position-try-order`.
    order: Value,
    /// What the named rules make of the values that place the box.
    rules: Vec<Placing>,
}

impl Stamp {
    /// Reads the stamp of a style, in a holder whose lines run as `axes` says.
    fn of(style: &Style, axes: Axes) -> Stamp {
        let tried = style.tried.iter().flat_map(|list| list.iter());
        Stamp {
            fallbacks: style.get(Property::POSITION_TRY_FALLBACKS).clone(),
            order: style.get(Property::POSITION_TRY_ORDER).clone(),
            rules: tried.map(|(_, own)| Placing::of(own, axes)).collect(),
        }
    }
}

impl Choice {
    /// Returns the choice of an entry for a box with a style, in a holder
    /// whose lines run as `axes` says.
    pub fn new(entry: usize, style: &Style, axes: Axes) -> Choice {
        Choice {
            entry,
            around: flow_of(axes),
            stamp: Stamp::of(style, axes),
        }
    }

    /// Reports whether the choice still counts for a box with a style.
    pub fn counts(&self, style: &Style, axes: Axes) -> bool {
        self.stamp == Stamp::of(style, axes)
    }
}

/// Returns how lines run the way styles say it.
fn flow_of(axes: Axes) -> Flow {
    Flow {
        is_vertical: axes.is_vertical,
        is_flipped: axes.is_flipped,
        is_reversed: axes.is_reversed != axes.is_rising,
    }
}

/// What a [`Placing`] comes to for a box and its anchor.
pub struct Resolved {
    /// The rectangle the box is placed in.
    pub area: Bounds,
    /// The insets.
    pub inset: Sides<Option<Len>>,
    /// How far the edges of a `position-area` are inside the containing block,
    /// which a box that overflows may be moved into.
    pub spill: Sides<Len>,
    /// Whether it is placed by `position-area`.
    pub is_area: bool,
    /// The margins that are not `auto`.
    pub margin: Sides<Option<Len>>,
    /// The width and height that are taken from the anchor.
    pub size: [Option<Len>; 2],
    /// How the box is aligned across and down.
    pub align: [Placement; 2],
    /// The middle of the anchor, for `anchor-center`.
    pub center: Option<Offset>,
    /// The least and most width and height, where they are taken from the
    /// anchor or differ from those of the box.
    pub limits: [[Option<Len>; 2]; 2],
}

/// What values are worked out against.
pub struct Context<'a> {
    /// The boxes.
    pub tree: &'a Tree,
    /// The fragment that holds the placed box.
    pub holder: &'a Fragment,
    /// The placed box.
    pub id: BoxId,
    /// The rectangle it is placed in.
    pub area: Bounds,
    /// The page, which knows how far things are scrolled.
    pub page: &'a dyn Page,
    /// How the lines of the holder run.
    pub axes: Axes,
    /// What `position-anchor` of the placed box is for the values at hand, if
    /// a fallback says something else than its style.
    pub position_anchor: Option<&'a Value>,
}

/// Reports whether a value has `anchor()` or `anchor-size()` in it.
fn has_anchor(value: &Value) -> bool {
    match value {
        Value::Function(function) => matches!(function.name, Word::ANCHOR | Word::ANCHOR_SIZE),
        Value::Calc(calc) => calc_has_anchor(calc),
        _ => false,
    }
}

/// Reports whether a calculation has `anchor()` or `anchor-size()` in it.
fn calc_has_anchor(calc: &Calc) -> bool {
    match calc {
        Calc::Leaf(value) => has_anchor(value),
        Calc::Sum(list) | Calc::Product(list) => list.iter().any(calc_has_anchor),
        Calc::Negate(inner) | Calc::Invert(inner) => calc_has_anchor(inner),
        Calc::Function(_, list) => list.iter().flatten().any(calc_has_anchor),
        Calc::Round(_, value, step) => calc_has_anchor(value) || calc_has_anchor(step),
    }
}

/// Reports whether a box is placed by means of an anchor.
pub fn is_used(style: &Style) -> bool {
    let properties = INSETS.iter().chain(&MARGINS).chain(&SIZES);
    let mut values = properties.map(|property| style.get(*property));
    !style.get(Property::POSITION_AREA).is(Word::NONE)
        || !style.get(Property::POSITION_TRY_FALLBACKS).is(Word::NONE)
        || matches!(style.get(Property::POSITION_ANCHOR), Value::Name(_))
        || asks(style, Word::NO_OVERFLOW)
        || is_anchor_centered(style)
        || values.any(has_anchor)
}

/// Reports whether a box is put in the middle of its anchor on a direction.
fn is_anchor_centered(style: &Style) -> bool {
    [Property::ALIGN_SELF, Property::JUSTIFY_SELF]
        .into_iter()
        .any(|property| align::read(style.get(property)).word == Word::ANCHOR_CENTER)
}

/// Reports whether `position-visibility` of a style has a keyword.
fn asks(style: &Style, word: Word) -> bool {
    let items = style.get(Property::POSITION_VISIBILITY).items();
    items.iter().any(|item| item.is(word))
}

/// Reports whether a value refers to the default anchor: whether it has
/// `anchor()` or `anchor-size()` without a name.
fn refers_to_default(value: &Value) -> bool {
    let is_unnamed = |function: &Function| {
        !function
            .items
            .iter()
            .take_while(|item| **item != Value::Mark(','))
            .any(|item| matches!(item, Value::Name(_)))
    };
    match value {
        Value::Function(function) if has_anchor(value) => is_unnamed(function),
        Value::Calc(calc) if calc_has_anchor(calc) => {
            let found = std::cell::Cell::new(false);
            let _ = calc.map(&|leaf| {
                found.set(found.get() || refers_to_default(leaf));
                leaf.clone()
            });
            found.get()
        }
        _ => false,
    }
}

/// What an anchor is looked for as.
#[derive(Clone, Copy)]
enum Wanted {
    /// The last box with a name, among those a scope limits it to.
    Named(Atom, Option<BoxId>),
    /// A certain box.
    Box(BoxId),
}

/// An anchor that was found.
#[derive(Clone, Copy)]
struct Found {
    /// Its box.
    id: BoxId,
    /// Its border box, from the corner of the holder.
    bounds: Bounds,
    /// Whether any of it can be seen.
    is_seen: bool,
}

/// What is around the boxes that are looked through for an anchor.
#[derive(Clone, Copy)]
struct Around {
    /// Where they are.
    place: Place,
    /// The sides that cut them off, from the left one on, if any do.
    clip: Option<[f64; 4]>,
}

impl Placing {
    /// Reads the values of a style, for a box in a holder whose lines run as
    /// `axes` says.
    pub fn of(style: &Style, axes: Axes) -> Placing {
        Placing {
            inset: INSETS.map(|property| style.get(property).clone()),
            margin: MARGINS.map(|property| style.get(property).clone()),
            size: SIZES.map(|property| style.get(property).clone()),
            area: css::position_area::cells(
                style.get(Property::POSITION_AREA).items(),
                flow_of(axes),
                style.flow(),
            ),
            align: if axes.is_vertical {
                [Property::ALIGN_SELF, Property::JUSTIFY_SELF]
            } else {
                [Property::JUSTIFY_SELF, Property::ALIGN_SELF]
            }
            .map(|property| style.get(property).clone()),
            anchor: style.get(Property::POSITION_ANCHOR).clone(),
        }
    }

    /// Returns the placings to try one after the other: this one and what
    /// `position-try-fallbacks` of a style makes of it, each with its place in
    /// that value, counted from 1, and 0 for this one.
    pub fn with_fallbacks(self, style: &Style, axes: Axes) -> Vec<(usize, Placing)> {
        let value = style.get(Property::POSITION_TRY_FALLBACKS);
        let mut made = vec![(0, self)];
        if value.is(Word::NONE) {
            return made;
        }
        let entries = value.items().split(|item| *item == Value::Mark(','));
        for (at, entry) in entries.enumerate() {
            let entry = match entry {
                [Value::List(items)] => &items[..],
                entry => entry,
            };
            let name = entry.iter().find_map(|item| match item {
                Value::Name(name) => Some(*name),
                _ => None,
            });
            let mut own = match name {
                Some(name) => {
                    let mut tried = style.tried.iter().flat_map(|list| list.iter());
                    let Some((_, other)) = tried.find(|(own, _)| *own == name) else {
                        continue;
                    };
                    Placing::of(other, axes)
                }
                None => made[0].1.clone(),
            };
            let tactics = entry.iter().filter_map(Value::word).filter(|word| {
                matches!(
                    *word,
                    Word::FLIP_BLOCK
                        | Word::FLIP_INLINE
                        | Word::FLIP_START
                        | Word::FLIP_X
                        | Word::FLIP_Y
                )
            });
            let mut is_known = false;
            for tactic in tactics {
                is_known = true;
                match tactic {
                    Word::FLIP_START => own.swap_axes(),
                    Word::FLIP_BLOCK => own.mirror(axes.is_vertical),
                    Word::FLIP_X => own.mirror(true),
                    Word::FLIP_Y => own.mirror(false),
                    _ => own.mirror(!axes.is_vertical),
                }
            }
            if !is_known && name.is_none() {
                let cells = css::position_area::cells(entry, flow_of(axes), style.flow());
                let Some(area) = cells else {
                    continue;
                };
                own.area = Some(area);
                is_known = true;
            }
            if is_known || name.is_some() {
                made.push((at + 1, own));
            }
        }
        made
    }

    /// Swaps what is across with what is down.
    fn swap_axes(&mut self) {
        self.inset.swap(0, 3);
        self.inset.swap(2, 1);
        self.margin.swap(0, 3);
        self.margin.swap(2, 1);
        for pair in [0, 2, 4] {
            self.size.swap(pair, pair + 1);
        }
        self.align.swap(0, 1);
        if let Some(area) = &mut self.area {
            area.swap(0, 1);
        }
        for value in self.inset.iter_mut().chain(&mut self.margin) {
            *value = mapped(value, &|function| renamed(function, swapped_word));
        }
        for value in &mut self.size {
            *value = mapped(value, &|function| renamed(function, swapped_word));
        }
    }

    /// Mirrors the values from left to right, or from top to bottom.
    fn mirror(&mut self, is_x: bool) {
        let (one, other) = if is_x { (3, 1) } else { (0, 2) };
        self.inset.swap(one, other);
        self.margin.swap(one, other);
        if let Some(area) = &mut self.area {
            let cells = &mut area[usize::from(!is_x)];
            *cells = (3 - cells.1, 3 - cells.0);
        }
        let mirrored = |function: &Function| mirrored(function, is_x);
        for sides in [&mut self.inset, &mut self.margin] {
            for side in [one, other] {
                sides[side] = mapped(&sides[side], &mirrored);
            }
        }
        let align = &mut self.align[usize::from(!is_x)];
        *align = match &*align {
            Value::Word(word) => Value::Word(opposite(*word)),
            Value::List(items) => Value::list(
                items
                    .iter()
                    .map(|item| {
                        item.word()
                            .map_or_else(|| item.clone(), |word| opposite(word).into())
                    })
                    .collect(),
            ),
            other => other.clone(),
        };
    }

    /// Works out what the values come to.
    pub fn resolve(&self, context: &Context, style: &Style) -> Resolved {
        let context = &Context {
            position_anchor: Some(&self.anchor),
            ..*context
        };
        let anchor = context.anchor(style, None);
        let mut area = context.area;
        let cells = self.area.filter(|_| anchor.is_some());
        if let (Some(cells), Some(anchor)) = (cells, anchor) {
            let pick = |cells: Cells, start: Len, end: Len, from: Len, to: Len| {
                let lines = [start.min(from), from, to, end.max(to)];
                let (low, high) = (lines[usize::from(cells.0)], lines[usize::from(cells.1)]);
                (low, (high - low).max(Len::ZERO))
            };
            let (x, width) = pick(
                cells[0],
                area.at.x,
                area.right(),
                anchor.at.x,
                anchor.right(),
            );
            let (y, height) = pick(
                cells[1],
                area.at.y,
                area.bottom(),
                anchor.at.y,
                anchor.bottom(),
            );
            area = Bounds::new(Offset::new(x, y), Size::new(width, height));
        }
        let align: [Placement; 2] = std::array::from_fn(|axis| {
            let mut own = align::read(&self.align[axis]);
            let is_usual = matches!(own.word, Word::AUTO | Word::NORMAL);
            let (first, last) = if axis == 0 { (3, 1) } else { (0, 2) };
            let is_auto = |side: usize| self.inset[side].is(Word::AUTO);
            let lone = (is_auto(first) != is_auto(last)).then(|| is_auto(first));
            if let Some(cells) = cells.filter(|_| is_usual) {
                let is_reversed = is_reversed(context.axes, axis == 0);
                let side = |at_end: bool| {
                    if at_end != is_reversed {
                        Word::END
                    } else {
                        Word::START
                    }
                };
                own.word = match (lone, cells[axis]) {
                    (Some(at_end), _) => side(at_end),
                    (None, (1, 2)) => Word::CENTER,
                    (None, (0, 3)) => Word::ANCHOR_CENTER,
                    (None, (0, _)) => side(true),
                    _ => side(false),
                };
            }
            own
        });
        let center = anchor.map(|anchor| {
            Offset::new(
                anchor.at.x + anchor.size.width.half(),
                anchor.at.y + anchor.size.height.half(),
            )
        });
        let is_centered = |axis: usize| align[axis].word == Word::ANCHOR_CENTER && center.is_some();
        let inset = Sides::from_fn(|side| {
            let is_x = side % 2 == 1;
            let whole = if is_x {
                area.size.width
            } else {
                area.size.height
            };
            let own = context.length(&self.inset[side], style, area, side, whole);
            let is_filled = cells.is_some() || is_centered(usize::from(!is_x));
            own.or_else(|| is_filled.then_some(Len::ZERO))
        });
        let base = if context.axes.is_vertical {
            area.size.height
        } else {
            area.size.width
        };
        let margin = Sides::from_fn(|side| {
            let own = context.length(&self.margin[side], style, area, side, base);
            let is_filled = cells.is_some() || is_centered(usize::from(side % 2 == 0));
            own.or_else(|| is_filled.then_some(Len::ZERO))
        });
        let size = std::array::from_fn(|axis| {
            let value = &self.size[axis];
            let limits = [&self.size[axis + 2], &self.size[axis + 4]];
            let is_own = [axis, axis + 2, axis + 4]
                .into_iter()
                .all(|at| !has_anchor(&self.size[at]) && self.size[at] == *style.get(SIZES[at]));
            if is_own {
                return None;
            }
            let whole = [area.size.width, area.size.height][axis];
            let side = if axis == 0 { 3 } else { 0 };
            let read = |value: &Value| context.length(value, style, area, side, whole);
            let own = read(value)?;
            let most = limits[1]
                .word()
                .is_none()
                .then(|| read(limits[1]))
                .flatten();
            let own = most.map_or(own, |most| own.min(most));
            Some(own.max(read(limits[0]).unwrap_or(Len::ZERO)))
        });
        let limits = std::array::from_fn(|axis| {
            let whole = [area.size.width, area.size.height][axis];
            let side = if axis == 0 { 3 } else { 0 };
            [axis + 2, axis + 4].map(|at| {
                let value = &self.size[at];
                let is_own = !has_anchor(value) && *value == *style.get(SIZES[at]);
                let found = (!is_own && value.word().is_none())
                    .then(|| context.length(value, style, area, side, whole));
                found.flatten()
            })
        });
        let room = Sides::from_fn(|side| match side {
            0 => area.at.y - context.area.at.y,
            1 => context.area.right() - area.right(),
            2 => context.area.bottom() - area.bottom(),
            _ => area.at.x - context.area.at.x,
        });
        let spill = Sides::from_fn(|side| {
            let is_inside = room[side] >= Len::ZERO && room[(side + 2) % 4] >= Len::ZERO;
            if cells.is_some() && is_inside {
                room[side]
            } else {
                Len::ZERO
            }
        });
        Resolved {
            area,
            inset,
            margin,
            size,
            align,
            spill,
            is_area: cells.is_some(),
            center,
            limits,
        }
    }
}

impl Context<'_> {
    /// Reports whether a box that was placed is to be hidden, given whether it
    /// fits where it is.
    pub fn hides(&self, style: &Style, fits: bool) -> bool {
        if asks(style, Word::NO_OVERFLOW) && !fits {
            return true;
        }
        if asks(style, Word::ANCHOR_VISIBLE)
            && self.anchor(style, None).is_some()
            && self.found(None).is_some_and(|found| !found.is_seen)
        {
            return true;
        }
        let values = INSETS.iter().chain(&MARGINS).chain(&SIZES);
        asks(style, Word::ANCHOR_VALID)
            && self.found(None).is_none()
            && (!style.get(Property::POSITION_AREA).is(Word::NONE)
                || is_anchor_centered(style)
                || values
                    .into_iter()
                    .any(|property| refers_to_default(style.get(*property))))
    }

    /// Returns the border box of an anchor, from the corner of the holder: that
    /// of `name`, or else the default one.
    fn anchor(&self, _: &Style, name: Option<Atom>) -> Option<Bounds> {
        self.found(name).map(|found| found.bounds)
    }

    /// Finds the anchor with a name, or else the default one.
    fn found(&self, name: Option<Atom>) -> Option<Found> {
        let wanted = match name {
            Some(name) => Wanted::Named(name, self.scope(self.id, name)),
            None => self.default_anchor()?,
        };
        let scroll = match self.holder.id == BoxId::VIEW && self.is_window_fixed(self.id) {
            true => self.page.window_scroll(),
            false => (0.0, 0.0),
        };
        let start = Around {
            place: Place {
                x: -scroll.0,
                y: -scroll.1,
                map: None,
            },
            clip: None,
        };
        let mut found = None;
        self.find(self.holder, start, wanted, &mut found);
        found
    }

    /// Returns what `position-anchor` of the placed box says its anchor is.
    fn default_anchor(&self) -> Option<Wanted> {
        let mut at = self.id;
        loop {
            let style = &self.tree[at].style;
            let given = self.position_anchor.filter(|_| at == self.id);
            let value = given.unwrap_or_else(|| style.get(Property::POSITION_ANCHOR));
            if let Value::Name(name) = value {
                return Some(Wanted::Named(*name, self.scope(self.id, *name)));
            }
            match value.word()? {
                Word::MATCH_PARENT => {
                    at = self.tree[at].parent;
                    if at == BoxId::VIEW || !self.tree[at].is(flag::OUT) {
                        return None;
                    }
                }
                Word::AUTO => return self.implicit_anchor(at),
                Word::NORMAL if !style.get(Property::POSITION_AREA).is(Word::NONE) => {
                    return self.implicit_anchor(at);
                }
                _ => return None,
            }
        }
    }

    /// Returns the anchor a box has without naming one: the element a
    /// pseudo-element is of, or what opened a popover.
    fn implicit_anchor(&self, id: BoxId) -> Option<Wanted> {
        let own = &self.tree[id];
        let node = own.node?;
        let node = match own.pseudo {
            Some(_) => node,
            None => self.page.invoker(node)?,
        };
        self.tree.by_node.get(&node).map(|id| Wanted::Box(*id))
    }

    /// Reports whether a box stays where it is when the window is scrolled.
    fn is_window_fixed(&self, id: BoxId) -> bool {
        self.tree[id].style.word(Property::POSITION) == Word::FIXED
    }

    /// Looks in a fragment for the last box that is wanted.
    fn find(&self, fragment: &Fragment, around: Around, wanted: Wanted, found: &mut Option<Found>) {
        for child in &fragment.children {
            let own = &child.fragment;
            let mut place = around.place;
            place.x += child.place().x.to_f64();
            place.y += child.place().y.to_f64();
            if fragment.id == BoxId::VIEW && self.is_window_fixed(child.fragment.id) {
                place.x -= around.place.x;
                place.y -= around.place.y;
            }
            let id = own.id;
            let style = &self.tree[id].style;
            let is_box = matches!(own.shape, Shape::Block);
            if is_box && is_transformed(style) {
                let size = (own.size.width.to_f64(), own.size.height.to_f64());
                let (x, y, z) = origin(style.get(Property::TRANSFORM_ORIGIN), size);
                let map = Matrix::translation(x, y, z)
                    .after(&own_transform(style, size, None))
                    .after(&Matrix::translation(-x, -y, -z));
                place = Place {
                    x: 0.0,
                    y: 0.0,
                    map: Some(place.matrix().after(&map)),
                };
            }
            let is_part = matches!(own.shape, Shape::Block | Shape::Inline(..))
                && !self.tree[id].is(flag::ANONYMOUS | flag::MARKER);
            let is_wanted = is_part
                && id != self.id
                && match wanted {
                    Wanted::Named(name, scope) => {
                        names(style.get(Property::ANCHOR_NAME), name)
                            && self.scope(id, name) == scope
                    }
                    Wanted::Box(other) => other == id,
                };
            let size = [own.size.width.to_f64(), own.size.height.to_f64()];
            if is_wanted {
                let [x, y, width, height] = place.bounds([0.0, 0.0, size[0], size[1]]);
                let is_seen = !own.is_hidden
                    && style.word(Property::VISIBILITY) == Word::VISIBLE
                    && around.clip.is_none_or(|[left, top, right, bottom]| {
                        x < right && x + width > left && y < bottom && y + height > top
                            || (width == 0.0 || height == 0.0)
                                && x <= right
                                && x + width >= left
                                && y <= bottom
                                && y + height >= top
                    });
                let bounds = Bounds::new(
                    Offset::new(Len::px(x), Len::px(y)),
                    Size::new(Len::px(width), Len::px(height)),
                );
                match found {
                    Some(known) if known.id == id => {
                        known.bounds = joined(known.bounds, bounds);
                        known.is_seen |= is_seen;
                    }
                    Some(known) if known.id.0 > id.0 => {}
                    _ => {
                        *found = Some(Found {
                            id,
                            bounds,
                            is_seen,
                        });
                    }
                }
            }
            if self.tree[id].is(flag::SKIPS) && !self.is_inside(self.id, id) {
                continue;
            }
            let mut clip = around.clip;
            if is_box && self.tree[id].is(flag::CLIPS) {
                let port = own.padding_box();
                let [x, y, width, height] = place.bounds(crate::view::pixels(&port));
                let [left, top, right, bottom] = clip.unwrap_or([
                    f64::NEG_INFINITY,
                    f64::NEG_INFINITY,
                    f64::INFINITY,
                    f64::INFINITY,
                ]);
                clip = Some([
                    left.max(x),
                    top.max(y),
                    right.min(x + width),
                    bottom.min(y + height),
                ]);
            }
            let scroll = match self.tree[id].node {
                Some(node) if is_box && self.tree[id].is(flag::CLIPS) => self.page.scroll(node),
                _ => (0.0, 0.0),
            };
            place.x -= scroll.0;
            place.y -= scroll.1;
            self.find(own, Around { place, clip }, wanted, found);
        }
    }

    /// Reports whether a box is inside of another one.
    fn is_inside(&self, mut id: BoxId, around: BoxId) -> bool {
        while id != BoxId::VIEW {
            id = self.tree[id].parent;
            if id == around {
                return true;
            }
        }
        false
    }

    /// Returns the nearest box around another one, or itself, that limits
    /// where a name of an anchor is seen.
    fn scope(&self, mut id: BoxId, name: Atom) -> Option<BoxId> {
        loop {
            let value = self.tree[id].style.get(Property::ANCHOR_SCOPE);
            if value.is(Word::ALL) || names(value, name) {
                return Some(id);
            }
            if id == BoxId::VIEW {
                return None;
            }
            id = self.tree[id].parent;
        }
    }

    /// Returns the length of an inset, margin or size, on the side `side` of a
    /// rectangle, where 100% are `whole`. Nothing is returned for `auto` and
    /// for a function that leads nowhere and has no fallback.
    fn length(
        &self,
        value: &Value,
        style: &Style,
        area: Bounds,
        side: usize,
        whole: Len,
    ) -> Option<Len> {
        if !has_anchor(value) {
            return length(value, Some(whole));
        }
        match value {
            Value::Function(function) => self.function(function, style, area, side, whole),
            Value::Calc(calc) => {
                let is_lost = std::cell::Cell::new(false);
                let made = calc.map(&|leaf| match leaf {
                    Value::Function(function) => {
                        let own = self.function(function, style, area, side, whole);
                        is_lost.set(is_lost.get() || own.is_none());
                        Value::px(own.map_or(0.0, Len::to_f64))
                    }
                    other => other.clone(),
                });
                if is_lost.get() {
                    return None;
                }
                let made = made.resolve(whole.to_f64())?.resolve(whole.to_f64())?;
                Some(Len::px(made))
            }
            _ => None,
        }
    }

    /// Returns the length `anchor()` or `anchor-size()` stands for.
    fn function(
        &self,
        function: &Function,
        style: &Style,
        area: Bounds,
        side: usize,
        whole: Len,
    ) -> Option<Len> {
        let items = &function.items[..];
        let comma = items.iter().position(|item| *item == Value::Mark(','));
        let is_rest = |item: &Value| !matches!(item, Value::Name(_) | Value::Word(_));
        let end = comma.unwrap_or_else(|| {
            let is_alone = function.name == Word::ANCHOR_SIZE && items.first().is_some_and(is_rest);
            if is_alone { 0 } else { items.len() }
        });
        let own = &items[..end];
        let fallback = || {
            let rest = items[end..].iter().find(|item| **item != Value::Mark(','));
            self.length(rest?, style, area, side, whole)
        };
        let name = own.iter().find_map(|item| match item {
            Value::Name(name) => Some(*name),
            _ => None,
        });
        let Some(anchor) = self.anchor(style, name) else {
            return fallback();
        };
        if function.name == Word::ANCHOR_SIZE {
            let own_axes = Axes::of(style);
            let is_x = match own.iter().find_map(Value::word) {
                Some(Word::WIDTH) => true,
                Some(Word::HEIGHT) => false,
                Some(Word::BLOCK) => self.axes.is_vertical,
                Some(Word::INLINE) => !self.axes.is_vertical,
                Some(Word::SELF_BLOCK) => own_axes.is_vertical,
                Some(Word::SELF_INLINE) => !own_axes.is_vertical,
                _ => side % 2 == 1,
            };
            return Some(if is_x {
                anchor.size.width
            } else {
                anchor.size.height
            });
        }
        let is_x = side % 2 == 1;
        let (low, high) = if is_x {
            (anchor.at.x, anchor.right())
        } else {
            (anchor.at.y, anchor.bottom())
        };
        let is_far = matches!(side, 1 | 2);
        let along = |share: f64, axes: Axes| {
            let share = if is_reversed(axes, is_x) {
                1.0 - share
            } else {
                share
            };
            low + Len::px((high - low).to_f64() * share)
        };
        let part = own.iter().find(|item| !matches!(item, Value::Name(_)))?;
        let at = match part {
            Value::Percent(percent) => along(percent / 100.0, self.axes),
            Value::Calc(_) => along(part.resolve(100.0)? / 100.0, self.axes),
            Value::Word(word) => match *word {
                Word::TOP if !is_x => low,
                Word::BOTTOM if !is_x => high,
                Word::LEFT if is_x => low,
                Word::RIGHT if is_x => high,
                Word::INSIDE => [low, high][usize::from(is_far)],
                Word::OUTSIDE => [high, low][usize::from(is_far)],
                Word::START => along(0.0, self.axes),
                Word::END => along(1.0, self.axes),
                Word::SELF_START => along(0.0, Axes::of(style)),
                Word::SELF_END => along(1.0, Axes::of(style)),
                Word::CENTER => along(0.5, self.axes),
                _ => return fallback(),
            },
            _ => return fallback(),
        };
        Some(match side {
            0 => at - area.at.y,
            1 => area.right() - at,
            2 => area.bottom() - at,
            _ => at - area.at.x,
        })
    }
}

/// Reports whether the first edge of a direction is at the right, or at the
/// bottom.
fn is_reversed(axes: Axes, is_x: bool) -> bool {
    css::position_area::is_reversed(flow_of(axes), is_x)
}

/// Reports whether a value of `anchor-name` or `anchor-scope` has a name.
fn names(value: &Value, name: Atom) -> bool {
    match value {
        Value::Name(own) => *own == name,
        Value::List(items) => items.iter().any(|item| names(item, name)),
        _ => false,
    }
}

/// Returns the rectangle around two.
fn joined(one: Bounds, other: Bounds) -> Bounds {
    let x = one.at.x.min(other.at.x);
    let y = one.at.y.min(other.at.y);
    let size = Size::new(
        one.right().max(other.right()) - x,
        one.bottom().max(other.bottom()) - y,
    );
    Bounds::new(Offset::new(x, y), size)
}

/// Returns a value with every `anchor()` and `anchor-size()` in it changed.
fn mapped(value: &Value, change: &dyn Fn(&Function) -> Value) -> Value {
    match value {
        Value::Function(function) if has_anchor(value) => change(function),
        Value::Calc(calc) if calc_has_anchor(calc) => {
            Value::Calc(std::rc::Rc::new(calc.map(&|leaf| match leaf {
                Value::Function(function) => change(function),
                other => other.clone(),
            })))
        }
        other => other.clone(),
    }
}

/// Returns a function with each of its keywords changed, its fallback too.
fn renamed(function: &Function, change: fn(Word) -> Word) -> Value {
    let items = function.items.iter().map(|item| match item {
        Value::Word(word) => Value::Word(change(*word)),
        Value::Function(inner) => renamed(inner, change),
        other => other.clone(),
    });
    Value::function(function.name, items.collect())
}

/// Returns `anchor()` as it is when mirrored from left to right, or from top to
/// bottom.
fn mirrored(function: &Function, is_x: bool) -> Value {
    if function.name != Word::ANCHOR {
        return Value::function(function.name, function.items.clone());
    }
    let mut past_comma = false;
    let items = function.items.iter().map(|item| match item {
        Value::Mark(',') => {
            past_comma = true;
            item.clone()
        }
        Value::Function(inner) => mirrored(inner, is_x),
        _ if past_comma => item.clone(),
        Value::Percent(percent) => Value::Percent(100.0 - percent),
        Value::Word(word) => Value::Word(match (*word, is_x) {
            (Word::LEFT, true) => Word::RIGHT,
            (Word::RIGHT, true) => Word::LEFT,
            (Word::TOP, false) => Word::BOTTOM,
            (Word::BOTTOM, false) => Word::TOP,
            (other, _) => opposite(other),
        }),
        other => other.clone(),
    });
    Value::function(function.name, items.collect())
}

/// Returns the keyword for the other end.
fn opposite(word: Word) -> Word {
    match word {
        Word::START => Word::END,
        Word::END => Word::START,
        Word::SELF_START => Word::SELF_END,
        Word::SELF_END => Word::SELF_START,
        Word::FLEX_START => Word::FLEX_END,
        Word::FLEX_END => Word::FLEX_START,
        Word::LEFT => Word::RIGHT,
        Word::RIGHT => Word::LEFT,
        other => other,
    }
}

/// Returns the keyword for the same place in the other direction.
fn swapped_word(word: Word) -> Word {
    match word {
        Word::TOP => Word::LEFT,
        Word::LEFT => Word::TOP,
        Word::BOTTOM => Word::RIGHT,
        Word::RIGHT => Word::BOTTOM,
        Word::WIDTH => Word::HEIGHT,
        Word::HEIGHT => Word::WIDTH,
        Word::BLOCK => Word::INLINE,
        Word::INLINE => Word::BLOCK,
        other => other,
    }
}
