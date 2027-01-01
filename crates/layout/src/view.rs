//! A page that was laid out: where everything is in the window, and in which
//! order it is painted.

use crate::again::Findings;
use crate::anchor::Choice;
use crate::engine::{Engine, INSETS, Pages, Space, length};
use crate::fragment::{Fragment, Shape};
use crate::geometry::{Bounds, Len, Offset, Size};
use crate::motion;
use crate::tree::{BoxId, Captured, Control, Kind, LayoutBox, Page, Shown};
use crate::tree::{Tree, build, flag, is_transformed};
use css::style::Style;
use css::transform::Matrix;
use css::value::Value;
use css::{Property, Word};
use dom::{FastMap, FastSet, NodeRef};
use std::cell::OnceCell;
use std::rc::Rc;

/// A fragment with its place in the one around it.
#[derive(Debug)]
pub struct Spot {
    /// The fragment.
    pub fragment: Rc<Fragment>,
    /// Its place from the corner of the one around it, moved as it is shown.
    pub at: Offset,
    /// The number of the one around it.
    pub parent: u32,
    /// The number after the last one in it.
    pub end: u32,
    /// Whether it is not seen, because a box around it ended before it.
    pub is_hidden: bool,
}

/// How far away the sides of a clip are that cut off nothing.
const FAR: f64 = 1_000_000.0;

/// A step of painting. Numbers are those of spots.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Step {
    /// Paints the background and borders of a box.
    Decor(u32),
    /// Paints text, or a picture or control.
    Content(u32),
    /// Lets only what is inside of a box be seen from here on.
    Clip(u32),
    /// Lets only what is before the end of the content of a box be seen.
    Cut(u32),
    /// Undoes the last clip.
    Unclip,
    /// Starts something that is painted as a whole.
    Enter(u32),
    /// Ends it.
    Leave(u32),
    /// Paints the outline of a box.
    Outline(u32),
    /// Paints a box as it was before the page is changed for a view
    /// transition.
    Frozen(u32),
}

/// A page that was laid out.
pub struct View {
    /// The boxes.
    pub tree: Tree,
    /// The size of the window.
    pub size: Size,
    /// All fragments, those around others first.
    pub spots: Vec<Spot>,
    /// The numbers of the lines that are too long for their blocks and have
    /// ellipses for that.
    pub(crate) long_lines: Vec<u32>,
    /// Where the spots of each box start among the numbers sorted by box, and
    /// where those of the last one end.
    starts: Vec<u32>,
    /// The numbers of spots by box.
    by_box: Vec<u32>,
    /// The steps of painting.
    steps: OnceCell<Vec<Step>>,
    /// What the order of painting depends on.
    plan: OnceCell<Rc<Plan>>,
    /// The fallbacks boxes placed by anchors were given, by box.
    pub chosen: FastMap<u32, Choice>,
}

/// Where something is: a place, moved by a map if there is one.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Place {
    /// To the right.
    pub x: f64,
    /// Down.
    pub y: f64,
    /// The map from there to the window.
    pub map: Option<Matrix>,
}

impl Place {
    /// Returns the map from the thing to the window.
    pub fn matrix(&self) -> Matrix {
        let moved = Matrix::translation(self.x, self.y, 0.0);
        match &self.map {
            Some(map) => map.after(&moved),
            None => moved,
        }
    }

    /// Returns the corners of a rectangle in the thing, as they are in the
    /// window.
    pub fn corners(&self, rect: [f64; 4]) -> [(f64, f64); 4] {
        let [x, y, width, height] = rect;
        let (x, y) = (x + self.x, y + self.y);
        let corners = [
            (x, y),
            (x + width, y),
            (x + width, y + height),
            (x, y + height),
        ];
        match &self.map {
            Some(map) => corners.map(|(x, y)| {
                let [x, y, _, w] = map.apply([x, y, 0.0, 1.0]);
                if w == 0.0 { (x, y) } else { (x / w, y / w) }
            }),
            None => corners,
        }
    }

    /// Returns the rectangle around one in the thing, as `x`, `y`, width and
    /// height.
    pub fn bounds(&self, rect: [f64; 4]) -> [f64; 4] {
        if self.map.is_none() {
            return [rect[0] + self.x, rect[1] + self.y, rect[2], rect[3]];
        }
        let corners = self.corners(rect);
        let reach = |pick: fn(&(f64, f64)) -> f64| {
            let values = corners.iter().map(pick);
            values.fold((f64::MAX, f64::MIN), |(low, high), own| {
                (low.min(own), high.max(own))
            })
        };
        let ((left, right), (top, bottom)) = (reach(|own| own.0), reach(|own| own.1));
        [left, top, right - left, bottom - top]
    }
}

/// Returns a rectangle in pixels.
pub fn pixels(bounds: &Bounds) -> [f64; 4] {
    [
        bounds.at.x.to_f64(),
        bounds.at.y.to_f64(),
        bounds.size.width.to_f64(),
        bounds.size.height.to_f64(),
    ]
}

/// Returns the place two values stand for in a box, as `transform-origin`
/// writes them.
pub fn origin(value: &Value, size: (f64, f64)) -> (f64, f64, f64) {
    let items = value.items();
    let read = |at: usize, whole: f64| match items.get(at) {
        Some(Value::Word(Word::LEFT | Word::TOP)) => 0.0,
        Some(Value::Word(Word::RIGHT | Word::BOTTOM)) => whole,
        Some(Value::Word(_)) | None => whole / 2.0,
        Some(other) => other.resolve(whole).unwrap_or(0.0),
    };
    let depth = items.get(2).and_then(|own| own.resolve(0.0));
    (read(0, size.0), read(1, size.1), depth.unwrap_or(0.0))
}

/// Returns the map `transform` and the properties like it stand for, without
/// its origin. `offset` is the map a motion path adds between them.
pub fn own_transform(style: &Style, size: (f64, f64), offset: Option<&Matrix>) -> Matrix {
    let mut own = Matrix::IDENTITY;
    let value = style.get(Property::TRANSLATE);
    if !value.is(Word::NONE) {
        let items = value.items();
        let read = |at: usize, whole: f64| {
            let own = items.get(at).and_then(|own| own.resolve(whole));
            own.unwrap_or(0.0)
        };
        own = own.after(&Matrix::translation(
            read(0, size.0),
            read(1, size.1),
            read(2, 0.0),
        ));
    }
    let value = style.get(Property::ROTATE);
    if !value.is(Word::NONE) {
        let items = value.items();
        let numbers: Vec<f64> = items.iter().filter_map(Value::number).collect();
        let angle = items.iter().find_map(|item| match item {
            Value::Size(..) | Value::Calc(_) => item.canonical(),
            _ => None,
        });
        let axis = if items.iter().any(|item| item.is(Word::X)) {
            [1.0, 0.0, 0.0]
        } else if items.iter().any(|item| item.is(Word::Y)) {
            [0.0, 1.0, 0.0]
        } else if let [x, y, z] = numbers[..] {
            [x, y, z]
        } else {
            [0.0, 0.0, 1.0]
        };
        let [x, y, z] = axis;
        own = own.after(&Matrix::rotation(x, y, z, angle.unwrap_or(0.0)));
    }
    let value = style.get(Property::SCALE);
    if !value.is(Word::NONE) {
        let items = value.items();
        let read = |at: usize| items.get(at).and_then(Value::share);
        let x = read(0).unwrap_or(1.0);
        own = own.after(&Matrix::scaling(
            x,
            read(1).unwrap_or(x),
            read(2).unwrap_or(1.0),
        ));
    }
    if let Some(map) = offset {
        own = own.after(map);
    }
    let value = style.get(Property::TRANSFORM);
    if let Some(map) = Matrix::read(value, size) {
        own = own.after(&map);
    }
    own
}

/// Returns the map of a box that is turned or made larger, with its origin.
/// `around` is the containing block.
pub fn map_of(own: &LayoutBox, fragment: &Fragment, around: &motion::Around) -> Option<Matrix> {
    let has_map = own.is(flag::HOLDS_FIXED)
        && !own.is_inline_box()
        && matches!(fragment.shape, Shape::Block)
        && is_transformed(&own.style);
    if !has_map {
        return None;
    }
    let style_box = own.style.word(Property::TRANSFORM_BOX);
    let bounds =
        matches!(style_box, Word::CONTENT_BOX | Word::FILL_BOX).then(|| fragment.content_box());
    let (at, sides) = match bounds {
        Some(bounds) => ((bounds.at.x.to_f64(), bounds.at.y.to_f64()), bounds.size),
        None => ((0.0, 0.0), fragment.size),
    };
    let size = (sides.width.to_f64(), sides.height.to_f64());
    let (x, y, z) = origin(own.style.get(Property::TRANSFORM_ORIGIN), size);
    let offset =
        motion::is_moved(&own.style).then(|| motion::map(&own.style, size, (x, y), around));
    let map = own_transform(&own.style, size, offset.as_ref());
    if map == Matrix::IDENTITY {
        return None;
    }
    let (x, y) = (x + at.0, y + at.1);
    let back = Matrix::translation(-x, -y, -z);
    Some(Matrix::translation(x, y, z).after(&map).after(&back))
}

/// How a box cuts off what sticks out of it.
#[derive(Clone, Copy, Debug)]
pub struct Clipping {
    /// The box that cuts: that of the content, padding or border.
    pub edge: Word,
    /// How far it is made larger.
    pub by: f64,
    /// On which axes it does not cut, across and down.
    pub is_free: [bool; 2],
}

impl Clipping {
    /// Finds out how a box with a style cuts off what sticks out of it.
    pub fn of(own: &LayoutBox) -> Clipping {
        let style = &own.style;
        let words = [Property::OVERFLOW_X, Property::OVERFLOW_Y].map(|axis| style.word(axis));
        let is_contained = own.is_contained(Word::PAINT);
        let is_visible = words.map(|word| word == Word::VISIBLE && !is_contained);
        let is_shapes = matches!(own.kind, Kind::Shapes(_));
        let is_loose = words.contains(&Word::CLIP) || is_visible != [false; 2] || is_shapes;
        let is_loose = is_loose || is_contained && words.contains(&Word::VISIBLE);
        let usual = if is_shapes {
            Word::CONTENT_BOX
        } else {
            Word::PADDING_BOX
        };
        let (mut edge, mut by) = (usual, 0.0);
        for item in style.get(Property::OVERFLOW_CLIP_MARGIN).items() {
            match item {
                Value::Word(word) => edge = *word,
                other => by = other.resolve(0.0).unwrap_or(0.0),
            }
        }
        let is_alternative = matches!(own.kind, Kind::Block)
            && own.node.is_some_and(|node| node.is_html(dom::name::img));
        if !is_loose {
            by = by.min(0.0);
            if edge == Word::BORDER_BOX || is_alternative {
                (edge, by) = (usual, 0.0);
            }
        }
        Clipping {
            edge,
            by,
            is_free: if is_visible == [true; 2] {
                [false; 2]
            } else {
                is_visible
            },
        }
    }

    /// Returns the rectangle in a fragment that is not cut off.
    pub fn area(&self, fragment: &Fragment) -> [f64; 4] {
        let edge = match self.edge {
            Word::CONTENT_BOX => fragment.content_box(),
            Word::BORDER_BOX => Bounds::new(Offset::default(), fragment.size),
            _ => fragment.padding_box(),
        };
        let [x, y, width, height] = pixels(&edge);
        let by = self
            .is_free
            .map(|is_free| if is_free { FAR } else { self.by });
        [
            x - by[0],
            y - by[1],
            (width + 2.0 * by[0]).max(0.0),
            (height + 2.0 * by[1]).max(0.0),
        ]
    }
}

/// The `z-index` from which on is what is shown in front of the page.
const FRONT: i64 = 1 << 40;

/// The `z-index` of a view transition in the element it is for.
const OVER: i64 = 1 << 50;

/// How many boxes with `position: sticky` around another one move it too.
const STICKY_DEPTH: usize = 8;

/// Returns what two rectangles have in common.
fn shared(one: &Bounds, other: &Bounds) -> Bounds {
    let (x, y) = (one.at.x.max(other.at.x), one.at.y.max(other.at.y));
    let right = one.right().min(other.right());
    let bottom = one.bottom().min(other.bottom());
    Bounds::new(
        Offset::new(x, y),
        Size::new((right - x).or_zero(), (bottom - y).or_zero()),
    )
}

/// Reports whether a box is painted as a whole.
fn is_context(tree: &Tree, id: BoxId) -> bool {
    let own = &tree[id];
    let style = &own.style;
    if own.is(flag::ANONYMOUS) || own.node.is_none() {
        return id == BoxId::VIEW;
    }
    if own.is(flag::ROOT) {
        return true;
    }
    let position = style.word(Property::POSITION);
    if matches!(position, Word::FIXED | Word::STICKY) {
        return true;
    }
    let has_index = !style.get(Property::Z_INDEX).is(Word::AUTO);
    if has_index && (position != Word::STATIC || own.is(flag::ITEM)) {
        return true;
    }
    if style.number(Property::OPACITY) < 1.0 {
        return true;
    }
    let is = |property: Property, usual: Word| style.get(property).is(usual);
    if !own.is_inline_box() {
        let is_moved = is_transformed(style)
            || !is(Property::TRANSFORM_STYLE, Word::FLAT)
            || crate::tree::contains(style, Word::LAYOUT)
            || crate::tree::contains(style, Word::PAINT);
        if is_moved {
            return true;
        }
    }
    !is(Property::FILTER, Word::NONE)
        || !is(Property::BACKDROP_FILTER, Word::NONE)
        || !is(Property::MIX_BLEND_MODE, Word::NORMAL)
        || !is(Property::ISOLATION, Word::AUTO)
        || !is(Property::CLIP_PATH, Word::NONE)
        || !is(Property::CLIP, Word::AUTO)
        || !is(Property::MASK_IMAGE, Word::NONE)
        || own.is(flag::WILL_STACK | flag::OVER)
}

/// Reports whether a style makes what is in a box one flat thing even if
/// `transform-style` asks for depth.
fn is_grouping(style: &Style) -> bool {
    let is_open = |property: Property| matches!(style.word(property), Word::VISIBLE | Word::CLIP);
    let has = |property: Property, usual: Word| !style.get(property).is(usual);
    !is_open(Property::OVERFLOW_X)
        || !is_open(Property::OVERFLOW_Y)
        || style.number(Property::OPACITY) < 1.0
        || has(Property::FILTER, Word::NONE)
        || has(Property::BACKDROP_FILTER, Word::NONE)
        || has(Property::CLIP, Word::AUTO)
        || has(Property::CLIP_PATH, Word::NONE)
        || has(Property::ISOLATION, Word::AUTO)
        || has(Property::MASK_IMAGE, Word::NONE)
        || has(Property::MIX_BLEND_MODE, Word::NORMAL)
        || has(Property::VIEW_TRANSITION_NAME, Word::NONE)
        || crate::tree::contains(style, Word::PAINT)
}

/// What the order of painting a page depends on.
struct Plan {
    /// Where each box stands as written, by its number. Those that are not among
    /// the children of others have 0.
    order: OnceCell<Vec<u32>>,
    /// Which spots have their own turn.
    apart: Vec<bool>,
    /// Which spots float or have something in them that does.
    floating: Vec<bool>,
    /// What is placed in a box around the one it is painted with, for each spot
    /// that is painted as a whole.
    strays: FastMap<u32, Vec<u32>>,
    /// Which spots are among those.
    is_stray: Vec<bool>,
}

/// Writes the steps of painting.
struct Order<'v> {
    /// The page.
    view: &'v View,
    /// What was written.
    steps: Vec<Step>,
    /// What the order depends on.
    plan: Rc<Plan>,
    /// What is shown as a picture and not where it is.
    captured: &'v Captured,
    /// What a picture is made of, if one is.
    picture: Option<Shown>,
}

/// Something that is painted at its own turn.
struct Layer {
    /// Its spot.
    spot: u32,
    /// Its `z-index`.
    index: i64,
    /// Whether it is painted as a whole.
    is_whole: bool,
}

/// Returns where each box stands among all of them as they are written, flex
/// and grid items as `order` puts them. The legend of a group comes first in
/// it.
fn written_order(tree: &Tree) -> Vec<u32> {
    let mut order = vec![0; tree.boxes.len()];
    let mut count = 0;
    let mut open = vec![BoxId::VIEW];
    let place = |child: &BoxId| {
        let own = &tree[*child];
        let is_item = own.is(flag::ITEM) && own.is_in_flow();
        if is_item {
            own.style.number(Property::ORDER) as i64
        } else {
            0
        }
    };
    while let Some(id) = open.pop() {
        count += 1;
        order[id.0 as usize] = count;
        let own = &tree[id];
        let first = open.len();
        open.extend(own.children.iter().rev());
        if own.children.iter().any(|child| place(child) != 0) {
            open[first..].reverse();
            open[first..].sort_by_key(place);
            open[first..].reverse();
        }
        open.extend(own.marker.filter(|_| own.is(flag::FIELDSET)));
    }
    order
}

/// Reports whether a spot is that of a box, not a line or text.
fn is_box(view: &View, spot: u32) -> bool {
    !matches!(
        view.spots[spot as usize].fragment.shape,
        Shape::Text(_) | Shape::Line(_)
    )
}

/// Finds out whether a box has its own turn.
fn has_own_turn(view: &View, spot: u32) -> bool {
    if !is_box(view, spot) {
        return false;
    }
    let id = view.spots[spot as usize].fragment.id;
    let own = &view.tree[id];
    if own.flags & (flag::PLAIN | flag::OVER) == flag::PLAIN {
        return false;
    }
    let is_placed = !own.is(flag::ANONYMOUS)
        && own.node.is_some()
        && own.style.word(Property::POSITION) != Word::STATIC;
    is_placed || is_context(&view.tree, id)
}

impl Plan {
    /// Finds out what painting a page depends on.
    fn new(view: &View) -> Plan {
        let count = view.spots.len();
        let mut plan = Plan {
            order: OnceCell::new(),
            apart: vec![false; count],
            floating: vec![false; count],
            strays: FastMap::default(),
            is_stray: vec![false; count],
        };
        let mut apart = Vec::new();
        for (number, spot) in view.spots.iter().enumerate().rev() {
            if has_own_turn(view, number as u32) {
                plan.apart[number] = true;
                apart.push(number as u32);
            }
            let is_float =
                view.tree[spot.fragment.id].is(flag::FLOATS) && is_box(view, number as u32);
            if is_float || plan.floating[number] {
                plan.floating[number] = true;
                plan.floating[spot.parent as usize] = true;
            }
        }
        apart.reverse();
        plan.find_strays(view, &apart);
        plan
    }

    /// Finds what is placed in a box around the one it is painted with, as an
    /// absolute box in one that is only transparent is. `apart` are the spots that
    /// have their own turn.
    fn find_strays(&mut self, view: &View, apart: &[u32]) {
        let tree = &view.tree;
        let id = |spot: u32| view.spots[spot as usize].fragment.id;
        let mut wholes: FastMap<BoxId, u32> = FastMap::default();
        for spot in apart {
            if is_context(tree, id(*spot)) {
                wholes.insert(id(*spot), *spot);
            }
        }
        for spot in apart.iter().copied().filter(|spot| *spot != 0) {
            let own = &tree[id(spot)];
            let is_out = own.is(flag::OUT) && !view.spots[spot as usize].fragment.is_hidden;
            if !is_out || own.is(flag::TOP) {
                continue;
            }
            let mut whole = own.parent;
            while whole != BoxId::VIEW && !wholes.contains_key(&whole) {
                whole = tree[whole].parent;
            }
            let mut around = view.spots[spot as usize].parent;
            while around != 0 && id(around) != whole {
                around = view.spots[around as usize].parent;
            }
            if id(around) != whole {
                self.is_stray[spot as usize] = true;
                let last = wholes.get(&whole).copied().unwrap_or(0);
                self.strays.entry(last).or_default().push(spot);
            }
        }
    }
}

impl<'v> Order<'v> {
    /// Starts to write the steps of painting a page, or a picture of a part of
    /// it.
    fn new(view: &'v View, captured: &'v Captured, picture: Option<Shown>) -> Order<'v> {
        Order {
            view,
            steps: Vec::with_capacity(match picture {
                Some(Shown::Box(_)) => 16,
                _ => view.spots.len() * 2,
            }),
            plan: view.plan.get_or_init(|| Rc::new(Plan::new(view))).clone(),
            captured,
            picture,
        }
    }

    /// Reports whether something with a turn of its own is not painted where
    /// it is.
    fn is_left_out(&self, spot: u32) -> bool {
        let id = self.id(spot);
        let own = &self.view.tree[id];
        if own.is(flag::OVER) {
            return match self.picture {
                Some(Shown::Page) => own.parent == BoxId::VIEW,
                Some(Shown::Box(around)) => own.parent == around,
                None => false,
            };
        }
        if own.is(flag::ROOT) {
            return self.captured.has_page && self.picture != Some(Shown::Page);
        }
        self.captured.boxes.contains_key(&id) && !self.has_over(spot)
    }

    /// Reports whether an element shows a view transition of its own.
    fn has_over(&self, spot: u32) -> bool {
        let tree = &self.view.tree;
        let last = tree[self.id(spot)].children.last();
        last.is_some_and(|last| tree[*last].is(flag::OVER))
    }

    /// Reports whether only the view transition in a box is painted.
    fn is_covered(&self, spot: u32) -> bool {
        if self.captured.is_empty() {
            return false;
        }
        if spot == 0 {
            return self.captured.has_page && self.picture != Some(Shown::Page);
        }
        let id = self.id(spot);
        self.captured.boxes.contains_key(&id)
            && self.picture != Some(Shown::Box(id))
            && self.has_over(spot)
    }

    /// Returns the numbers of the spots directly in another one.
    fn children(&self, spot: u32) -> impl Iterator<Item = u32> + use<'v> {
        let spots = &self.view.spots;
        let end = spots[spot as usize].end;
        let is_skipping = self.view.tree[self.id(spot)].is(flag::SKIPS);
        let first = Some(spot + 1).filter(|at| *at < end && !is_skipping);
        let all = std::iter::successors(first, move |at| {
            Some(spots[*at as usize].end).filter(|at| *at < end)
        });
        all.filter(move |at| !spots[*at as usize].is_hidden)
    }

    /// Returns the box of a spot.
    fn id(&self, spot: u32) -> BoxId {
        self.view.spots[spot as usize].fragment.id
    }

    /// Reports whether a spot is that of a box, not a line or text.
    fn is_box(&self, spot: u32) -> bool {
        is_box(self.view, spot)
    }

    /// Reports whether a spot has its own turn.
    fn is_apart(&self, spot: u32) -> bool {
        self.plan.apart[spot as usize]
    }

    /// Reports whether what is in a box never mixes with what is around, as the
    /// controls of a video do not.
    fn is_sealed(&self, spot: u32) -> bool {
        self.is_box(spot) && self.view.tree[self.id(spot)].is_replaced()
    }

    /// Collects what has its own turn in a box, unless that is painted with the
    /// content of the box.
    fn gather(&self, spot: u32, layers: &mut Vec<Layer>) {
        if !self.is_sealed(spot) {
            self.gather_in(spot, layers);
        }
    }

    /// Collects what has its own turn in a box, whatever that is.
    fn gather_in(&self, spot: u32, layers: &mut Vec<Layer>) {
        for child in self.children(spot) {
            if !self.is_apart(child) {
                self.gather(child, layers);
            } else if !self.plan.is_stray[child as usize] {
                self.gather_one(child, layers);
            }
        }
    }

    /// Collects something that has its own turn, with what is in it.
    fn gather_one(&self, child: u32, layers: &mut Vec<Layer>) {
        if self.is_left_out(child) {
            return;
        }
        let id = self.id(child);
        let own = &self.view.tree[id];
        let is_whole = is_context(&self.view.tree, id);
        let is_placed = own.style.word(Property::POSITION) != Word::STATIC;
        let index = if own.is(flag::TOP) {
            let front = self.view.tree.fronts.get(&id).copied();
            FRONT + i64::from(front.unwrap_or(0))
        } else if own.is(flag::OVER) {
            OVER
        } else if is_placed || own.is(flag::ITEM) {
            own.style.number(Property::Z_INDEX) as i64
        } else {
            0
        };
        layers.push(Layer {
            spot: child,
            index,
            is_whole,
        });
        if !is_whole {
            self.gather(child, layers);
        }
    }

    /// Starts the clips of boxes between something and what it is painted in.
    /// Returns how many there are.
    fn open_clips(&mut self, spot: u32, whole: u32) -> usize {
        let mut chain = Vec::new();
        let mut at = self.view.spots[spot as usize].parent;
        while at != whole && at != 0 {
            if self.view.is_clipping(at) {
                chain.push(at);
            }
            at = self.view.spots[at as usize].parent;
        }
        for clip in chain.iter().rev() {
            self.steps.push(Step::Clip(*clip));
        }
        chain.len() + usize::from(self.cut_float(spot))
    }

    /// Starts the clip of a float in a box that ends after some of its content, at
    /// the end of that content. Returns whether there is one.
    fn cut_float(&mut self, spot: u32) -> bool {
        let tree = &self.view.tree;
        if !tree.has_clamps || !tree[self.id(spot)].is(flag::FLOATS) {
            return false;
        }
        let Some(around) = tree.clamp_around(&tree[self.id(spot)]) else {
            return false;
        };
        let mut at = self.view.spots[spot as usize].parent;
        while at != 0 && self.id(at) != around {
            at = self.view.spots[at as usize].parent;
        }
        self.steps.push(Step::Cut(at));
        true
    }

    /// Ends some clips.
    fn close_clips(&mut self, count: usize) {
        for _ in 0..count {
            self.steps.push(Step::Unclip);
        }
    }

    /// Paints a layer.
    fn layer(&mut self, layer: &Layer, whole: u32) {
        let count = self.open_clips(layer.spot, whole);
        if layer.is_whole {
            self.whole(layer.spot);
        } else {
            self.apart(layer.spot);
        }
        self.close_clips(count);
    }

    /// Paints layers of a box, those that are placed in it with its clip.
    fn layers(&mut self, layers: &[Layer], whole: u32, is_open: &mut bool) {
        let is_clipping = self.view.is_clipping(whole);
        for layer in layers {
            let is_over = self.view.tree[self.id(layer.spot)].is(flag::OVER);
            let is_cut = is_clipping && !is_over && !self.plan.is_stray[layer.spot as usize];
            self.set_clip(whole, is_open, is_cut);
            self.layer(layer, whole);
        }
    }

    /// Starts or ends the clip of a box, unless it is as wanted.
    fn set_clip(&mut self, spot: u32, is_open: &mut bool, is_wanted: bool) {
        if *is_open != is_wanted {
            let step = if is_wanted {
                Step::Clip(spot)
            } else {
                Step::Unclip
            };
            self.steps.push(step);
            *is_open = is_wanted;
        }
    }

    /// Puts layers in the order they are painted in.
    fn sort(&self, layers: &mut [Layer]) {
        if layers.len() < 2 {
            return;
        }
        let tree = &self.view.tree;
        let order = self.plan.order.get_or_init(|| written_order(tree));
        layers.sort_by_key(|layer| (layer.index, order[self.id(layer.spot).0 as usize]));
    }

    /// Paints a box as a whole, with everything in it.
    fn whole(&mut self, spot: u32) {
        let id = self.id(spot);
        if spot != 0 && self.view.tree[id].is(flag::HELD) && self.picture != Some(Shown::Box(id)) {
            self.steps.push(Step::Frozen(spot));
            return;
        }
        self.steps.push(Step::Enter(spot));
        if self.is_covered(spot) {
            self.over(spot);
            self.steps.push(Step::Leave(spot));
            return;
        }
        self.steps.push(Step::Decor(spot));
        let mut layers = Vec::new();
        self.gather(spot, &mut layers);
        let plan = self.plan.clone();
        for stray in plan.strays.get(&spot).into_iter().flatten() {
            self.gather_one(*stray, &mut layers);
        }
        self.sort(&mut layers);
        let is_clipping = self.view.is_clipping(spot);
        let first = layers.partition_point(|layer| layer.index < 0);
        let mut is_open = false;
        self.layers(&layers[..first], spot, &mut is_open);
        self.set_clip(spot, &mut is_open, is_clipping);
        self.inside(spot);
        self.layers(&layers[first..], spot, &mut is_open);
        self.set_clip(spot, &mut is_open, false);
        self.steps.push(Step::Outline(spot));
        self.steps.push(Step::Leave(spot));
    }

    /// Paints only the view transition in a box.
    fn over(&mut self, spot: u32) {
        let tree = &self.view.tree;
        let found = self
            .children(spot)
            .find(|child| tree[self.id(*child)].is(flag::OVER));
        if let Some(over) = found {
            self.whole(over);
        }
    }

    /// Paints a box at once, but not what has its own turn.
    fn apart(&mut self, spot: u32) {
        self.steps.push(Step::Decor(spot));
        let is_clipping = self.view.is_clipping(spot);
        if is_clipping {
            self.steps.push(Step::Clip(spot));
        }
        self.inside(spot);
        if is_clipping {
            self.steps.push(Step::Unclip);
        }
        self.steps.push(Step::Outline(spot));
    }

    /// Paints what is in a box: blocks, then what floats, then lines.
    fn inside(&mut self, spot: u32) {
        let is_inline = matches!(
            self.view.spots[spot as usize].fragment.shape,
            Shape::Inline(..)
        );
        if !is_inline {
            self.blocks(spot);
            self.floats(spot);
        }
        self.content(spot);
    }

    /// Reports whether a box is painted at once in a line or among items.
    fn is_atom(&self, spot: u32) -> bool {
        let own = &self.view.tree[self.id(spot)];
        let shape = &self.view.spots[spot as usize].fragment.shape;
        matches!(shape, Shape::Block)
            && (own.is(flag::ITEM) || own.is_inline_level() && !own.is(flag::FLOATS))
    }

    /// Calls a function for a child that clips, with its clip around.
    fn clipped(&mut self, spot: u32, paint: impl FnOnce(&mut Self)) {
        let is_clipping = self.view.is_clipping(spot);
        if !is_clipping {
            paint(self);
            return;
        }
        let before = self.steps.len();
        self.steps.push(Step::Clip(spot));
        paint(self);
        if self.steps.len() == before + 1 {
            self.steps.pop();
        } else {
            self.steps.push(Step::Unclip);
        }
    }

    /// Paints the backgrounds of blocks.
    fn blocks(&mut self, spot: u32) {
        for child in self.children(spot) {
            let is_block = matches!(self.view.spots[child as usize].fragment.shape, Shape::Block);
            let own = &self.view.tree[self.id(child)];
            if !is_block || own.is(flag::FLOATS) || self.is_apart(child) || self.is_atom(child) {
                continue;
            }
            self.steps.push(Step::Decor(child));
            self.clipped(child, |order| order.blocks(child));
        }
    }

    /// Paints what floats.
    fn floats(&mut self, spot: u32) {
        if !self.plan.floating[spot as usize] {
            return;
        }
        for child in self.children(spot) {
            if self.is_apart(child) || self.is_box(child) && self.is_atom(child) {
                continue;
            }
            if self.is_box(child) && self.view.tree[self.id(child)].is(flag::FLOATS) {
                let is_cut = self.cut_float(child);
                self.apart(child);
                self.close_clips(usize::from(is_cut));
                continue;
            }
            self.clipped(child, |order| order.floats(child));
        }
    }

    /// Paints the ellipses of a line that is too long.
    fn ellipses(&mut self, line: u32) {
        let spots = &self.view.spots;
        let count = crate::ellipsis::ellipses_in(&spots[line as usize].fragment).len();
        if count == 0 {
            return;
        }
        let end = spots[line as usize].end;
        self.steps
            .extend((end - count as u32..end).map(Step::Content));
    }

    /// Paints lines and pictures.
    fn content(&mut self, spot: u32) {
        let view = self.view;
        let own = &view.tree[self.id(spot)];
        if self.is_box(spot) && (own.is_replaced() || own.control.is_some()) {
            self.steps.push(Step::Content(spot));
        }
        for child in self.children(spot) {
            if self.is_apart(child) {
                continue;
            }
            match view.spots[child as usize].fragment.shape {
                Shape::Text(_) => self.steps.push(Step::Content(child)),
                Shape::Line(_) => {
                    self.content(child);
                    self.ellipses(child);
                }
                Shape::Inline(..) => {
                    self.steps.push(Step::Decor(child));
                    self.content(child);
                    self.steps.push(Step::Outline(child));
                }
                Shape::Block => {
                    if view.tree[self.id(child)].is(flag::FLOATS) {
                        continue;
                    }
                    if self.is_atom(child) {
                        self.apart(child);
                        continue;
                    }
                    self.clipped(child, |order| order.content(child));
                    self.steps.push(Step::Outline(child));
                }
            }
        }
        if self.is_sealed(spot) {
            let mut layers = Vec::new();
            self.gather_in(spot, &mut layers);
            self.sort(&mut layers);
            for layer in &layers {
                self.layer(layer, spot);
            }
        }
    }
}

impl View {
    /// Lays out a page.
    pub fn new(page: &dyn Page, root: Option<NodeRef>) -> View {
        View::paged(page, root, None)
    }

    /// Lays out a page, whose content is not cut by the ends of printed pages
    /// of a height, if there is one.
    pub fn paged(page: &dyn Page, root: Option<NodeRef>, pages: Option<Len>) -> View {
        View::of(build(page, root), page, pages, None).0
    }

    /// Lays out boxes that were made before. What an earlier layout of the same
    /// page found out is used if it is given with its boxes and the texts that
    /// are other ones now. Returns what this one found out as well, if another
    /// can use it.
    pub fn of(
        tree: Tree,
        page: &dyn Page,
        pages: Option<Len>,
        earlier: Option<(&Tree, Findings, &FastSet<NodeRef>)>,
    ) -> (View, Option<Findings>) {
        let device = page.device();
        let size = Size::new(Len::px(device.width), Len::px(device.height));
        let mut spots = Vec::new();
        let chosen;
        let findings;
        {
            let engine = Engine::new(&tree, page);
            if let Some((before, findings, edited)) = earlier {
                engine.take_over(before, findings, edited);
            }
            let axes = engine.axes(BoxId::VIEW);
            let logical = axes.size(size);
            let mut space = Space::of(logical.inline, Some(logical.block));
            space.fixed.inline = Some(logical.inline);
            space.fixed.block = Some(logical.block);
            space.is_definite = true;
            space.pages = pages.map(Pages::even);
            let fragment = engine.layout(BoxId::VIEW, &space);
            add_spots(&mut spots, &fragment, (Offset::default(), false), 0);
            chosen = engine.chosen.borrow().clone();
            findings = engine.findings().filter(|_| pages.is_none());
        }
        let long_lines = (0..spots.len() as u32)
            .filter(|spot| crate::ellipsis::counts_of(&spots[*spot as usize].fragment).is_some())
            .collect();
        let (starts, by_box) = spots_by_box(&spots, tree.boxes.len());
        let view = View {
            tree,
            size,
            spots,
            long_lines,
            starts,
            by_box,
            steps: OnceCell::new(),
            plan: OnceCell::new(),
            chosen,
        };
        (view, findings)
    }

    /// Returns the numbers of the spots of a box.
    pub fn spots_of(&self, id: BoxId) -> impl Iterator<Item = u32> + '_ {
        let place = id.0 as usize;
        let all = match self.starts.get(place..place + 2) {
            Some([start, end]) => &self.by_box[*start as usize..*end as usize],
            _ => &[],
        };
        all.iter().copied()
    }

    /// Returns the box of something with a name, if it is shown.
    pub fn named_box(&self, (node, key): css::stage::Named) -> Option<BoxId> {
        match key {
            Some(key) => self.tree.by_pseudo.get(&(node, key)).copied(),
            None => self.box_of(node),
        }
    }

    /// Returns the spots that make up what is seen of a box: its own without its
    /// lines, and those of the blocks in it if it is a part of lines.
    pub fn pieces_of(&self, id: BoxId) -> Vec<u32> {
        let mut found: Vec<u32> = self
            .spots_of(id)
            .filter(|spot| is_box(self, *spot))
            .collect();
        found.extend(self.blocks_in(id));
        found
    }

    /// Returns the spots of the blocks that are in a box in a line.
    pub fn blocks_in(&self, id: BoxId) -> Vec<u32> {
        let own = &self.tree[id];
        if !matches!(own.kind, crate::tree::Kind::Inline) {
            return Vec::new();
        }
        let blocks = own.children.iter().flat_map(|child| {
            let own = &self.tree[*child];
            match own.is_in_flow() && !own.is_inline_level() {
                true => self.spots_of(*child).collect(),
                false => self.blocks_in(*child),
            }
        });
        blocks.collect()
    }

    /// Returns the box of a node.
    pub fn box_of(&self, node: NodeRef) -> Option<BoxId> {
        self.tree.by_node.get(&node).copied()
    }

    /// Returns the first spot of a node.
    pub fn first_spot(&self, node: NodeRef) -> Option<u32> {
        self.spots_of(self.box_of(node)?).next()
    }

    /// Returns a spot.
    pub fn spot(&self, number: u32) -> &Spot {
        &self.spots[number as usize]
    }

    /// Returns the rectangles of a part of a text, from a byte to a byte, each
    /// in a spot.
    pub fn text_rects(&self, node: NodeRef, from: u32, to: u32) -> Vec<(u32, [f64; 4])> {
        let mut found = Vec::new();
        for (number, spot) in self.spots.iter().enumerate() {
            let Shape::Text(part) = &spot.fragment.shape else {
                continue;
            };
            if self.tree[spot.fragment.id].node != Some(node) {
                continue;
            }
            let mut reach: Option<(f64, f64)> = None;
            for origin in &part.paragraph.origins {
                let last = origin.first + (origin.end - origin.start);
                if origin.node != node
                    || origin.end < part.start
                    || origin.start > part.end
                    || to < origin.first
                    || from > last
                {
                    continue;
                }
                let place = |own: u32| origin.start + own.clamp(origin.first, last) - origin.first;
                let (start, end) = (place(from), place(to));
                if end < part.start || start > part.end || start == end && from != to {
                    continue;
                }
                let step = |own: u32| (f64::from(part.reach(own)) * 64.0).round() / 64.0;
                let own = (step(start), step(end));
                reach = Some(reach.map_or(own, |known| (known.0.min(own.0), known.1.max(own.1))));
            }
            let Some((start, end)) = reach else { continue };
            if start == end && from != to {
                continue;
            }
            let size = spot.fragment.size;
            let axes = spot.fragment.axes;
            let along = axes.size(size).inline.to_f64();
            let is_reversed = part.paragraph.items[part.item as usize].level % 2 == 1;
            let start_at = if is_reversed != axes.is_rising {
                along - end
            } else {
                start
            };
            let (width, height) = (size.width.to_f64(), size.height.to_f64());
            let rect = if axes.is_vertical {
                [0.0, start_at, width, end - start]
            } else {
                [start_at, 0.0, end - start, height]
            };
            found.push((number as u32, rect));
            if from == to {
                break;
            }
        }
        found
    }

    /// Returns the text of a spot nearest to a place in the window, as its
    /// number and a byte of its paragraph.
    pub fn caret_at(&self, page: &dyn Page, x: f64, y: f64, around: u32) -> Option<(u32, u32)> {
        let mut best: Option<((f64, f64), u32, f64)> = None;
        for number in around..self.spot(around).end {
            let fragment = &self.spot(number).fragment;
            let Shape::Text(part) = &fragment.shape else {
                continue;
            };
            if part.start == part.end || self.is_ellipsis(number) {
                continue;
            }
            let place = self.place(page, number);
            let (own_x, own_y) = match place.map {
                None => (x - place.x, y - place.y),
                Some(_) => place
                    .matrix()
                    .inverse()
                    .and_then(|back| back_to_plane(&back, x, y))?,
            };
            let size = fragment.size;
            let (width, height) = (size.width.to_f64(), size.height.to_f64());
            let away = |own: f64, size: f64| (-own).max(own - size).max(0.0);
            let is_vertical = fragment.axes.is_vertical;
            let (far, near) = match is_vertical {
                true => (away(own_x, width), away(own_y, height)),
                false => (away(own_y, height), away(own_x, width)),
            };
            let along = if is_vertical { own_y } else { own_x };
            if best.is_none_or(|(known, ..)| (far, near) < known) {
                best = Some(((far, near), number, along));
            }
        }
        let (_, number, along) = best?;
        let fragment = &self.spot(number).fragment;
        let Shape::Text(part) = &fragment.shape else {
            return None;
        };
        let whole = fragment.axes.size(fragment.size).inline.to_f64();
        let is_reversed = part.paragraph.items[part.item as usize].level % 2 == 1;
        let along = if is_reversed != fragment.axes.is_rising {
            whole - along
        } else {
            along
        };
        let text = &part.paragraph.text[part.start as usize..part.end as usize];
        let edges = text.char_indices().map(|(at, _)| part.start + at as u32);
        let edges = edges.chain([part.end]);
        let distance = |at: u32| (f64::from(part.reach(at)) - along).abs();
        let nearest = edges.min_by(|a, b| distance(*a).total_cmp(&distance(*b)));
        nearest.map(|byte| (number, byte))
    }

    /// Returns the node a byte of the paragraph of a spot is from, and the byte
    /// in that node.
    pub fn origin_at(&self, number: u32, byte: u32) -> Option<(NodeRef, u32)> {
        let Shape::Text(part) = &self.spot(number).fragment.shape else {
            return None;
        };
        let origins = &part.paragraph.origins;
        let is_own = |own: &&crate::inline::Origin| own.start <= byte && byte <= own.end;
        let is_inside = |own: &&crate::inline::Origin| {
            is_own(own) && own.end > part.start && own.start < part.end
        };
        let found = origins.iter().find(is_inside);
        let found = found.or_else(|| origins.iter().find(is_own))?;
        Some((found.node, found.first + byte - found.start))
    }

    /// Returns how many letters of the paragraph of a spot come before a byte.
    pub fn letters_before(&self, number: u32, byte: u32) -> usize {
        match &self.spot(number).fragment.shape {
            Shape::Text(part) => part.paragraph.text[..byte as usize].chars().count(),
            _ => 0,
        }
    }

    /// Returns the style of a spot.
    pub fn style(&self, number: u32) -> &Rc<Style> {
        let fragment = &self.spot(number).fragment;
        let own = &self.tree[fragment.id];
        match (&fragment.shape, &own.first_line) {
            (Shape::Text(part), _) if let Some(style) = part.paragraph.style_of(fragment.id) => {
                style
            }
            (Shape::Text(part), Some(style)) if part.paragraph.is_first => style,
            _ => &own.style,
        }
    }

    /// Returns the rectangle floats of a box that ends after some of its content
    /// are seen in: all but what is after the end of the content.
    pub fn shown_content(&self, number: u32) -> Bounds {
        let fragment = &self.spot(number).fragment;
        let content = fragment.content_box();
        let axes = fragment.axes;
        let far = Len::px(FAR);
        let (mut left, mut right) = (-far, far);
        let mut bottom = far;
        match (axes.is_vertical, axes.is_flipped) {
            (false, _) => bottom = content.bottom(),
            (true, false) => right = content.right(),
            (true, true) => left = content.at.x,
        }
        let size = Size::new(right - left, bottom + far);
        Bounds::new(Offset::new(left, -far), size)
    }

    /// Reports whether what sticks out of a spot is not seen.
    pub fn is_clipping(&self, number: u32) -> bool {
        let fragment = &self.spot(number).fragment;
        matches!(fragment.shape, Shape::Block) && self.tree[fragment.id].is(flag::HIDES)
    }

    /// Reports whether the content of a spot can be scrolled.
    pub fn is_scroller(&self, number: u32) -> bool {
        let fragment = &self.spot(number).fragment;
        number != 0
            && matches!(fragment.shape, Shape::Block)
            && self.tree[fragment.id].is(flag::CLIPS)
    }

    /// Reports whether a spot is a field with a line of text, which can be
    /// scrolled whatever its style says.
    pub fn is_field(&self, number: u32) -> bool {
        let own = &self.tree[self.spot(number).fragment.id];
        matches!(own.control.as_deref(), Some(Control::Field(..)))
    }

    /// Returns the rectangle in a spot that cuts off its content which is not cut
    /// off.
    pub fn clip_area(&self, number: u32) -> [f64; 4] {
        let fragment = &self.spot(number).fragment;
        Clipping::of(&self.tree[fragment.id]).area(fragment)
    }

    /// Returns how far the content of a spot is scrolled.
    pub fn scroll(&self, page: &dyn Page, number: u32) -> (f64, f64) {
        if number == 0 {
            return page.window_scroll();
        }
        if !self.is_scroller(number) {
            return (0.0, 0.0);
        }
        let node = self.tree[self.spot(number).fragment.id].node;
        node.map_or((0.0, 0.0), |node| page.scroll(node))
    }

    /// Reports whether a spot stays where it is when what is around it is
    /// scrolled.
    fn is_fixed(&self, number: u32) -> bool {
        let own = &self.tree[self.spot(number).fragment.id];
        own.is(flag::OVER)
            || self.spot(number).parent == 0
                && own.is(flag::OUT)
                && own.style.word(Property::POSITION) == Word::FIXED
    }

    /// Returns the map of a box that is turned or made larger, with its origin.
    pub fn transform(&self, number: u32) -> Option<Matrix> {
        let fragment = &self.spot(number).fragment;
        if !self.tree[fragment.id].is(flag::HOLDS_FIXED) {
            return None;
        }
        map_of(&self.tree[fragment.id], fragment, &self.around(number))
    }

    /// Returns the rectangle around the padding box of a spot and all that is in
    /// it, without its borders.
    pub fn content_spill(&self, number: u32) -> Bounds {
        let fragment = &self.spot(number).fragment;
        let mut all = fragment.padding_box();
        for child in fragment.children.iter().filter(|child| !child.is_hidden) {
            let inner = &child.fragment;
            let own = Bounds::new(Offset::default(), inner.size);
            if own.is_empty() && inner.children.is_empty() {
                continue;
            }
            let is_cut = matches!(inner.shape, Shape::Block) && self.tree[inner.id].is(flag::HIDES);
            let own = if is_cut {
                let clipping = Clipping::of(&self.tree[inner.id]);
                let [x, y, width, height] = clipping.area(inner);
                let area = Bounds::new(
                    Offset::new(Len::px(x), Len::px(y)),
                    Size::new(Len::px(width), Len::px(height)),
                );
                own.joined(&shared(&area, &inner.spill))
            } else {
                own.joined(&inner.spill)
            };
            all = all.joined(&own.moved(child.place()));
        }
        all
    }

    /// Returns the containing block of a box that is not the view: the box
    /// around it, past lines and runs of text.
    fn around(&self, number: u32) -> motion::Around<'_> {
        let spot = self.spot(number);
        let mut at = spot.at;
        let mut parent = spot.parent;
        while parent != 0 && !matches!(self.spot(parent).fragment.shape, Shape::Block) {
            at += self.spot(parent).at;
            parent = self.spot(parent).parent;
        }
        let fragment = &self.spot(parent).fragment;
        motion::Around {
            fragment,
            style: &self.tree[fragment.id].style,
            at,
        }
    }

    /// Returns the map a box has for what is in it because of `perspective`.
    fn perspective(&self, number: u32) -> Option<Matrix> {
        let fragment = &self.spot(number).fragment;
        let own = &self.tree[fragment.id];
        if !matches!(fragment.shape, Shape::Block) {
            return None;
        }
        let distance = own.style.get(Property::PERSPECTIVE).resolve(0.0)?;
        let size = (fragment.size.width.to_f64(), fragment.size.height.to_f64());
        let (x, y, _) = origin(own.style.get(Property::PERSPECTIVE_ORIGIN), size);
        let back = Matrix::translation(-x, -y, 0.0);
        let map = Matrix::perspective(distance.max(1.0));
        Some(Matrix::translation(x, y, 0.0).after(&map).after(&back))
    }

    /// Reports whether what is in a spot lies in its plane and not in the space
    /// around it. Lines and boxes no element made leave that to others.
    fn is_plane(&self, number: u32) -> bool {
        let fragment = &self.spot(number).fragment;
        let own = &self.tree[fragment.id];
        let is_block = matches!(fragment.shape, Shape::Block) && !own.is_inline_box();
        if !is_block || own.is(flag::ANONYMOUS) || own.node.is_none() {
            return false;
        }
        let style = &own.style;
        style.get(Property::TRANSFORM_STYLE).is(Word::FLAT) || is_grouping(style)
    }

    /// Reports whether a spot is simply where the one around it has it: it is not
    /// turned or held in view, and nothing around it changes that.
    fn is_still(&self, number: u32) -> bool {
        let spot = self.spot(number);
        let flags = self.tree[spot.fragment.id].flags;
        let is_own = flags & flag::PLAIN != 0
            || matches!(spot.fragment.shape, Shape::Text(_) | Shape::Line(_));
        if !is_own || flags & flag::OVER != 0 || spot.parent == 0 {
            return false;
        }
        let around = &self.spot(spot.parent).fragment;
        !matches!(around.shape, Shape::Block)
            || self.tree[around.id].is(flag::PLAIN)
            || self.perspective(spot.parent).is_none()
    }

    /// Returns where a spot is in the window, given where the one around it is.
    fn step_down(&self, page: &dyn Page, number: u32, around: &Place) -> Place {
        let spot = self.spot(number);
        let mut place = *around;
        if number != 0 {
            let scroll = if self.is_fixed(number) {
                (0.0, 0.0)
            } else {
                self.scroll(page, spot.parent)
            };
            if let Some(map) = &mut place.map
                && !map.is_flat()
                && self.is_plane(spot.parent)
            {
                *map = map.flattened();
            }
            if let Some(map) = self.perspective(spot.parent) {
                place = Place {
                    x: 0.0,
                    y: 0.0,
                    map: Some(place.matrix().after(&map)),
                };
            }
            let shift = self.sticky_shift(page, number);
            place.x += spot.at.x.to_f64() - scroll.0 + shift.0;
            place.y += spot.at.y.to_f64() - scroll.1 + shift.1;
        }
        if let Some(map) = self.transform(number) {
            place = Place {
                x: 0.0,
                y: 0.0,
                map: Some(place.matrix().after(&map)),
            };
        }
        place
    }

    /// Returns where a spot is in the window.
    pub fn place(&self, page: &dyn Page, number: u32) -> Place {
        let mut chain = vec![number];
        let mut at = number;
        while at != 0 {
            at = self.spot(at).parent;
            chain.push(at);
        }
        let start = Place {
            x: 0.0,
            y: 0.0,
            map: None,
        };
        chain
            .iter()
            .rev()
            .fold(start, |place, number| self.step_down(page, *number, &place))
    }

    /// Returns where all spots are in the window.
    pub fn places(&self, page: &dyn Page) -> Vec<Place> {
        let start = Place {
            x: 0.0,
            y: 0.0,
            map: None,
        };
        let mut places: Vec<Place> = Vec::with_capacity(self.spots.len());
        for (number, spot) in self.spots.iter().enumerate() {
            if number == 0 {
                places.push(self.step_down(page, 0, &start));
                continue;
            }
            let around = &places[spot.parent as usize];
            if around.map.is_none() && self.is_still(number as u32) {
                let (x, y) = self.scroll(page, spot.parent);
                let x = around.x + (spot.at.x.to_f64() - x);
                let y = around.y + (spot.at.y.to_f64() - y);
                places.push(Place { x, y, map: None });
                continue;
            }
            let place = self.step_down(page, number as u32, around);
            places.push(place);
        }
        places
    }

    /// Returns where a spot and all in it are when it lies at the corner of the
    /// window, not moved or turned itself.
    pub fn places_in(&self, page: &dyn Page, number: u32) -> Vec<Place> {
        let end = self.spot(number).end;
        let mut places: Vec<Place> = vec![Place {
            x: 0.0,
            y: 0.0,
            map: None,
        }];
        for own in number + 1..end {
            let around = places[(self.spot(own).parent - number) as usize];
            places.push(self.step_down(page, own, &around));
        }
        places
    }

    /// Returns where a spot is on the page if nothing is scrolled or turned.
    pub fn page_place(&self, number: u32) -> Offset {
        let mut at = number;
        let mut place = Offset::default();
        while at != 0 {
            let spot = self.spot(at);
            place += spot.at;
            at = spot.parent;
        }
        place
    }

    /// Returns the sides a box with `position: sticky` is held at, clockwise
    /// from the top.
    pub fn stuck(&self, page: &dyn Page, number: u32) -> [bool; 4] {
        let (x, y) = self.sticky_shift(page, number);
        [y > 0.0, x < 0.0, y < 0.0, x > 0.0]
    }

    /// Returns where a spot is on the page if nothing is turned, with how far
    /// boxes with `position: sticky` moved.
    pub fn held_place(&self, page: &dyn Page, number: u32) -> (f64, f64) {
        let place = self.page_place(number);
        let mut place = (place.x.to_f64(), place.y.to_f64());
        let mut at = number;
        while at != 0 {
            let shift = self.sticky_shift(page, at);
            place = (place.0 + shift.0, place.1 + shift.1);
            at = self.spot(at).parent;
        }
        place
    }

    /// Returns how far a box with `position: sticky` moves to stay in view.
    fn sticky_shift(&self, page: &dyn Page, number: u32) -> (f64, f64) {
        if !self.is_sticky(number) {
            return (0.0, 0.0);
        }
        (
            self.sticky_along(page, number, true, STICKY_DEPTH),
            self.sticky_along(page, number, false, STICKY_DEPTH),
        )
    }

    /// Reports whether a spot is of a box with `position: sticky`.
    fn is_sticky(&self, number: u32) -> bool {
        let fragment = &self.spot(number).fragment;
        if !matches!(fragment.shape, Shape::Block | Shape::Inline(..)) {
            return false;
        }
        let own = &self.tree[fragment.id];
        own.style.word(Property::POSITION) == Word::STICKY && !own.is(flag::ANONYMOUS)
    }

    /// Reports whether the content of a spot can be scrolled across the page, or
    /// down.
    pub fn scrolls_along(&self, number: u32, is_x: bool) -> bool {
        let property = if is_x {
            Property::OVERFLOW_X
        } else {
            Property::OVERFLOW_Y
        };
        self.is_scroller(number)
            && !matches!(
                self.style(number).word(property),
                Word::CLIP | Word::VISIBLE
            )
    }

    /// Returns the box a box with `position: sticky` stays in: the block around
    /// it, or the table if it is a part of one.
    fn sticky_holder(&self, number: u32) -> u32 {
        let own = &self.tree[self.spot(number).fragment.id];
        let is_part = matches!(own.kind, Kind::Cell | Kind::Row | Kind::Rows(_));
        let mut at = self.spot(number).parent;
        while at != 0 {
            let fragment = &self.spot(at).fragment;
            let around = &self.tree[fragment.id];
            let is_holder = if is_part {
                matches!(around.kind, Kind::Table)
            } else {
                matches!(fragment.shape, Shape::Block) && !around.is(flag::ANONYMOUS)
            };
            if is_holder {
                break;
            }
            at = self.spot(at).parent;
        }
        at
    }

    /// Returns how far a box with `position: sticky` moves across the page, or
    /// down. `depth` is how many such boxes around it are still looked at.
    fn sticky_along(&self, page: &dyn Page, number: u32, is_x: bool, depth: usize) -> f64 {
        let (first, last) = if is_x { (3, 1) } else { (0, 2) };
        let along = |at: Offset| if is_x { at.x } else { at.y }.to_f64();
        let span = |own: Bounds| {
            let size = if is_x {
                own.size.width
            } else {
                own.size.height
            };
            (along(own.at), along(own.at) + size.to_f64())
        };
        let spot = self.spot(number);
        let holder = self.sticky_holder(number);
        let mut at = along(spot.at);
        let mut inner = at;
        let mut scroller = spot.parent;
        let mut passed_holder = false;
        let mut is_loose = self.is_fixed(number);
        while scroller != 0 && !self.scrolls_along(scroller, is_x) {
            passed_holder |= scroller == holder;
            let shift = if depth > 0 && self.is_sticky(scroller) {
                self.sticky_along(page, scroller, is_x, depth - 1)
            } else {
                0.0
            };
            let step = along(self.spot(scroller).at) + shift;
            if !passed_holder {
                inner += step;
            }
            at += step;
            is_loose |= self.is_fixed(scroller);
            scroller = self.spot(scroller).parent;
        }
        let scroll = match self.scroll(page, scroller) {
            _ if scroller == 0 && is_loose => 0.0,
            (x, y) => {
                if is_x {
                    x
                } else {
                    y
                }
            }
        };
        let (low, high) = span(self.spot(scroller).fragment.content_box());
        let around = &self.spot(holder).fragment;
        let mut room = span(around.content_box());
        if holder == scroller {
            let reach = span(around.spill).1 - around.padding[last].to_f64();
            room.1 = room.1.max(reach);
            let start = span(around.spill).0 + around.padding[first].to_f64();
            room.0 = room.0.min(start);
        }
        let (own, margin) = (&spot.fragment, &spot.fragment.margin);
        let size = if is_x {
            own.size.width
        } else {
            own.size.height
        }
        .to_f64();
        let whole = Some(Len::px(high - low));
        let inset = |side: usize| {
            let own = length(own_style(self, number).get(INSETS[side]), whole);
            own.map(Len::to_f64)
        };
        let from = at - scroll;
        let toward_start = |shift: f64| match inset(last) {
            Some(end) if from + shift > high - end - size => {
                let most = (inner - room.0 - margin[first].to_f64()).max(0.0);
                (high - end - size - from).max(-most)
            }
            _ => shift,
        };
        let toward_end = |shift: f64| match inset(first) {
            Some(start) if from + shift < low + start => {
                let most = (room.1 - inner - size - margin[last].to_f64()).max(0.0);
                (low + start - from).min(most)
            }
            _ => shift,
        };
        if around.axes.is_reversed_on(is_x) {
            toward_start(toward_end(0.0))
        } else {
            toward_end(toward_start(0.0))
        }
    }

    /// Returns the steps of painting.
    pub fn steps(&self) -> &[Step] {
        self.steps.get_or_init(|| {
            let mut order = Order::new(self, &self.tree.captured, None);
            order.whole(0);
            order.steps
        })
    }

    /// Returns the steps of painting a picture of the page or a box, without
    /// what is shown in pictures of its own.
    pub fn steps_of(&self, shown: Shown, captured: &Captured) -> Vec<Step> {
        let mut order = Order::new(self, captured, Some(shown));
        match shown {
            Shown::Page => order.whole(0),
            Shown::Box(id) => {
                let pieces = self.pieces_of(id);
                pieces.into_iter().for_each(|spot| order.whole(spot));
            }
        }
        order.steps
    }

    /// Returns where a place in the window is in a spot that is somewhere.
    pub fn point_in(place: &Place, x: f64, y: f64) -> Option<(f64, f64)> {
        match &place.map {
            None => Some((x - place.x, y - place.y)),
            Some(_) => back_to_plane(&place.matrix().inverse()?, x, y),
        }
    }

    /// Returns the nodes at a place in the window, the one in front first.
    pub fn nodes_at(&self, page: &dyn Page, x: f64, y: f64) -> Vec<NodeRef> {
        let places = self.places(page);
        let mut clips: Vec<bool> = Vec::new();
        let mut found: Vec<NodeRef> = Vec::new();
        let hits = |number: u32, rect: [f64; 4], corners: Option<&Fragment>| {
            let place = &places[number as usize];
            let Some((own_x, own_y)) = Self::point_in(place, x, y) else {
                return false;
            };
            let (right, bottom) = (rect[0] + rect[2], rect[1] + rect[3]);
            let is_in = if place.map.is_none() {
                let (left, top) = (x.floor() - place.x, y.floor() - place.y);
                rect[2] > 0.0
                    && rect[3] > 0.0
                    && rect[0] < left + 1.0
                    && right > left
                    && rect[1] < top + 1.0
                    && bottom > top
            } else {
                own_x >= rect[0] && own_x < right && own_y >= rect[1] && own_y < bottom
            };
            is_in
                && corners.is_none_or(|fragment| {
                    let x = own_x.clamp(rect[0], right);
                    let y = own_y.clamp(rect[1], bottom);
                    crate::shape::is_in_corners(self, fragment, x, y)
                })
        };
        for step in self.steps() {
            match *step {
                Step::Clip(number) => {
                    let fragment = &self.spot(number).fragment;
                    let clipping = Clipping::of(&self.tree[fragment.id]);
                    let is_round = clipping.is_free == [false; 2] && clipping.by == 0.0;
                    let corners = is_round.then_some(&**fragment);
                    let is_seen = clips.last().copied().unwrap_or(true)
                        && (number == 0 || hits(number, clipping.area(fragment), corners));
                    clips.push(is_seen);
                }
                Step::Cut(number) => {
                    let mut rect = pixels(&self.shown_content(number));
                    rect[0] = rect[0].max(-FAR);
                    let is_seen = clips.last().copied().unwrap_or(true) && hits(number, rect, None);
                    clips.push(is_seen);
                }
                Step::Unclip => {
                    clips.pop();
                }
                Step::Decor(number) | Step::Content(number) | Step::Frozen(number) => {
                    if !clips.last().copied().unwrap_or(true) || self.is_ellipsis(number) {
                        continue;
                    }
                    let fragment = &self.spot(number).fragment;
                    let own = &self.tree[fragment.id];
                    let is_text = matches!(fragment.shape, Shape::Text(_));
                    let style = &own.style;
                    if style.word(Property::VISIBILITY) != Word::VISIBLE
                        || style.word(Property::POINTER_EVENTS) == Word::NONE
                        || matches!(own.kind, Kind::Rows(_) | Kind::Row)
                    {
                        continue;
                    }
                    let node = if is_text {
                        let around = own.node.and_then(|text| text.parent());
                        around
                            .filter(|node| node.as_element().is_some() && node.shadow().is_none())
                            .or_else(|| self.element_of(fragment.id))
                    } else {
                        own.node.filter(|node| node.as_element().is_some())
                    };
                    let Some(node) = node else { continue };
                    let whole = Bounds::new(Offset::default(), fragment.size);
                    let corners = (!is_text).then_some(&**fragment);
                    if hits(number, pixels(&whole), corners) {
                        found.retain(|own| *own != node);
                        found.push(node);
                    }
                }
                _ => {}
            }
        }
        found.reverse();
        found
    }

    /// Returns the element a text belongs to.
    pub fn element_of(&self, id: BoxId) -> Option<NodeRef> {
        let mut at = id;
        loop {
            let own = &self.tree[at];
            if let Some(node) = own.node.filter(|node| node.as_element().is_some()) {
                return Some(node);
            }
            if at == BoxId::VIEW {
                return None;
            }
            at = own.parent;
        }
    }
}

/// Returns the style of a spot.
fn own_style(view: &View, number: u32) -> &Rc<Style> {
    view.style(number)
}

/// Returns the point of a turned plane that is seen at a place.
fn back_to_plane(back: &Matrix, x: f64, y: f64) -> Option<(f64, f64)> {
    let near = back.apply([x, y, 0.0, 1.0]);
    let far = back.apply([x, y, 1.0, 1.0]);
    let slope = far[2] - near[2];
    let share = if near[2] == 0.0 {
        0.0
    } else if slope == 0.0 {
        return None;
    } else {
        -near[2] / slope
    };
    let mix = |at: usize| near[at] + (far[at] - near[at]) * share;
    let w = mix(3);
    (w > 0.0).then(|| (mix(0) / w, mix(1) / w))
}

/// Returns the numbers of spots sorted by box, after where those of each of
/// `count` boxes start among them.
fn spots_by_box(spots: &[Spot], count: usize) -> (Vec<u32>, Vec<u32>) {
    let mut starts = vec![0; count + 1];
    for spot in spots {
        starts[spot.fragment.id.0 as usize] += 1;
    }
    let mut all = 0;
    for start in &mut starts {
        all += *start;
        *start = all;
    }
    let mut numbers = vec![0; spots.len()];
    for (number, spot) in spots.iter().enumerate().rev() {
        let start = &mut starts[spot.fragment.id.0 as usize];
        *start -= 1;
        numbers[*start as usize] = number as u32;
    }
    (starts, numbers)
}

/// Adds a fragment with all in it.
fn add_spots(
    spots: &mut Vec<Spot>,
    fragment: &Rc<Fragment>,
    (at, is_hidden): (Offset, bool),
    parent: u32,
) {
    let number = spots.len() as u32;
    spots.push(Spot {
        fragment: fragment.clone(),
        at,
        parent,
        is_hidden,
        end: 0,
    });
    for child in &fragment.children {
        let place = (child.place(), child.is_hidden || child.fragment.is_hidden);
        add_spots(spots, &child.fragment, place, number);
    }
    spots[number as usize].end = spots.len() as u32;
}
