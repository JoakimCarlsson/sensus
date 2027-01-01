//! What view transitions see of a page: which elements have names, how those
//! look and where they are, and the pseudo-elements made of that.

use crate::scene::{Scene, shown_parent};
use crate::web::Web;
use css::block::LazyBlock;
use css::cascade::{PseudoKey, read_block, read_keyframes};
use css::stage::{Group, Parts};
use css::style::Style;
use css::transform::Matrix;
use css::value::{write_name, write_number};
use css::{Property, Value, Word};
use dom::{Atom, FastMap, Kind, NodeRef};
use js::object::Obj;
use layout::tree::{BoxId, Captured, Page, Shown, flag};
use layout::{Step, View};
use render::Grain;
use std::cell::Cell;
use std::fmt::Write;
use std::rc::Rc;

/// The start of the names of the keyframes of groups.
const MOVE: &str = "-ua-view-transition-group-anim-";
/// The start of the names of the keyframes of what holds nested groups.
const INNER_MOVE: &str = "-ua-view-transition-group-children-anim-";
/// How far around the window pictures reach, in pixels.
const SPARE: f64 = 2000.0;
/// How many pixels all pictures of the transitions of a document may have before
/// more of them only show what is in the window.
const MANY: f64 = 3e7;
/// How many pixels they may have at all.
const MOST: f64 = 1e8;

thread_local! {
    static NUMBER: Cell<u32> = const { Cell::new(0) };
}

/// What styles of an element its group takes over.
const TAKEN: [Property; 5] = [
    Property::WRITING_MODE,
    Property::DIRECTION,
    Property::TEXT_ORIENTATION,
    Property::MIX_BLEND_MODE,
    Property::COLOR_SCHEME,
];

/// What styles of an element the box around nested groups takes over.
const FRAME: [Property; 12] = [
    Property::BORDER_TOP_WIDTH,
    Property::BORDER_RIGHT_WIDTH,
    Property::BORDER_BOTTOM_WIDTH,
    Property::BORDER_LEFT_WIDTH,
    Property::BORDER_TOP_LEFT_RADIUS,
    Property::BORDER_TOP_RIGHT_RADIUS,
    Property::BORDER_BOTTOM_LEFT_RADIUS,
    Property::BORDER_BOTTOM_RIGHT_RADIUS,
    Property::CORNER_TOP_LEFT_SHAPE,
    Property::CORNER_TOP_RIGHT_SHAPE,
    Property::CORNER_BOTTOM_LEFT_SHAPE,
    Property::CORNER_BOTTOM_RIGHT_SHAPE,
];

/// How an element looks and where it is.
#[derive(Clone, PartialEq, Debug)]
pub struct Look {
    /// The size with borders.
    size: (f64, f64),
    /// Where the corner is and how it is turned.
    place: Matrix,
    /// The same on the page.
    on_page: Matrix,
    /// The widths of the left and upper border.
    border: (f64, f64),
    /// What its group takes over, as declarations.
    styles: String,
    /// The `backdrop-filter` as a declaration.
    backdrop: String,
    /// What the box around nested groups takes over, as declarations.
    frame: String,
    /// Whether it cuts off what is too wide and too high.
    clips: [bool; 2],
}

/// An element that takes part in a view transition.
#[derive(Clone, Debug)]
pub struct Taken {
    /// The name.
    pub name: Atom,
    /// The element.
    pub node: NodeRef,
    /// Which of its pseudo-elements it is, if it is one.
    pub pseudo: Option<PseudoKey>,
    /// How it looks.
    pub look: Look,
    /// The classes.
    classes: Rc<[Atom]>,
    /// The name of the one whose group it is nested in.
    around: Option<Atom>,
}

impl Taken {
    /// Returns what has the name.
    fn named(&self) -> css::stage::Named {
        (self.node, self.pseudo)
    }
}

/// Returns the names in a value.
fn names_in(value: &Value) -> impl Iterator<Item = Atom> + '_ {
    value.items().iter().filter_map(|item| match item {
        Value::Name(name) => Some(*name),
        Value::Word(Word::NONE) => None,
        Value::Word(word) => Some(Atom::new(word.name())),
        _ => None,
    })
}

/// Writes a map as a value of `transform`.
fn map_text(map: &Matrix) -> String {
    let flat = map.plane();
    let (name, numbers) = match map.is_flat() {
        true => ("matrix", &flat[..]),
        false => ("matrix3d", &map.0[..]),
    };
    if numbers.iter().any(|number| !number.is_finite()) {
        return "none".to_owned();
    }
    let mut out = format!("{name}(");
    for (at, number) in numbers.iter().enumerate() {
        if at > 0 {
            out.push_str(", ");
        }
        write_number(&mut out, *number);
    }
    out.push(')');
    out
}

/// Writes the values of properties as declarations.
fn declare(style: &Style, properties: &[Property]) -> String {
    let mut out = String::new();
    for property in properties {
        let _ = write!(out, "{}: {}; ", property.name(), style.get(*property));
    }
    out
}

impl Look {
    /// Returns where it is in the group of another one, or by itself, and its
    /// size, as declarations.
    fn placed(&self, around: Option<&Look>) -> String {
        let base = around.and_then(|around| {
            let (x, y) = around.border;
            let inside = around.place.after(&Matrix::translation(x, y, 0.0));
            inside.inverse()
        });
        let own = base.map_or(self.place, |base| base.after(&self.place));
        let (width, height) = self.size;
        let (x, y) = (width / 2.0, height / 2.0);
        let own = Matrix::translation(-x, -y, 0.0)
            .after(&own)
            .after(&Matrix::translation(x, y, 0.0));
        let map = map_text(&own);
        let backdrop = &self.backdrop;
        format!("transform: {map}; width: {width}px; height: {height}px; {backdrop}")
    }
}

/// Returns the name of keyframes for a name as a style sheet has it.
fn move_name(start: &str, name: Atom) -> String {
    let mut out = String::new();
    write_name(&mut out, &format!("{start}{}", name.as_str()));
    out
}

/// Reports whether a name is that of the keyframes a view transition has for
/// one of its groups.
pub fn is_move(name: Atom, is_inner: bool) -> bool {
    let start = if is_inner { INNER_MOVE } else { MOVE };
    name.as_str().starts_with(start)
}

/// Returns the numbers of groups so that each comes after the one around it.
fn nested_order(around: &[Option<usize>]) -> Vec<usize> {
    let mut inner: Vec<Vec<usize>> = vec![Vec::new(); around.len()];
    let mut open = Vec::new();
    for (at, around) in around.iter().enumerate() {
        match around {
            Some(around) => inner[*around].push(at),
            None => open.push(at),
        }
    }
    open.reverse();
    let mut order = Vec::with_capacity(around.len());
    while let Some(at) = open.pop() {
        order.push(at);
        open.extend(inner[at].iter().rev());
    }
    order
}

/// Makes the pseudo-elements of a view transition from how things were and how
/// they are. `scope` is the element it is for, unless that is the root.
pub fn parts_of(old: &[Taken], new: &[Taken], scope: Option<NodeRef>) -> Parts {
    let mut numbers: FastMap<Atom, usize> = FastMap::default();
    let mut pairs: Vec<[Option<&Taken>; 2]> = Vec::new();
    for (side, list) in [old, new].into_iter().enumerate() {
        for own in list {
            let at = *numbers.entry(own.name).or_insert_with(|| {
                pairs.push([None, None]);
                pairs.len() - 1
            });
            pairs[at][side] = Some(own);
        }
    }
    let around: Vec<Option<usize>> = pairs
        .iter()
        .map(|[old, new]| numbers.get(&new.or(*old)?.around?).copied())
        .collect();
    let order = nested_order(&around);
    let mut places = vec![0; pairs.len()];
    for (place, at) in order.iter().enumerate() {
        places[*at] = place;
    }
    let mut has_inner = vec![false; pairs.len()];
    for around in around.iter().flatten() {
        has_inner[*around] = true;
    }
    let groups = order.iter().map(|at| {
        let outer = around[*at].map(|around| pairs[around]);
        let group = group_of(pairs[*at], outer, has_inner[*at], scope);
        Group {
            around: around[*at].map(|around| places[around]),
            ..group
        }
    });
    Parts::new(groups.collect())
}

/// Makes one group from how it was and is, and how the group around it was and
/// is.
fn group_of(
    [old, new]: [Option<&Taken>; 2],
    outer: Option<[Option<&Taken>; 2]>,
    has_inner: bool,
    scope: Option<NodeRef>,
) -> Group {
    let own = new.or(old).expect("a group is made for something");
    let outer = outer.unwrap_or_default();
    let look = |side: Option<&Taken>, around: [Option<&Taken>; 2]| {
        let around = around[0].or(around[1]).map(|around| &around.look);
        side.map(|side| side.look.placed(around))
    };
    let was = look(old, outer);
    let is = look(new, [outer[1], outer[0]]);
    let mut block = own.look.styles.clone();
    block.push_str(is.as_ref().or(was.as_ref()).map_or("", String::as_str));
    let mut keyframes = None;
    if let (Some(was), Some(_)) = (&was, &is) {
        let _ = write!(block, "; animation-name: {}", move_name(MOVE, own.name));
        keyframes = read_keyframes(&format!("@keyframes move {{ from {{ {was} }} }}"));
    }
    let (mut inner_block, mut inner_keyframes) = (String::new(), None);
    if has_inner {
        inner_block.clone_from(&own.look.frame);
        if let (Some(was), Some(_)) = (old, new) {
            let name = move_name(INNER_MOVE, own.name);
            let _ = write!(inner_block, "animation-name: {name}; ");
            let text = format!("@keyframes move {{ from {{ {} }} }}", was.look.frame);
            inner_keyframes = read_keyframes(&text);
        }
        for (axis, name) in ["overflow-x", "overflow-y"].into_iter().enumerate() {
            let mut sides = [old, new].into_iter().flatten();
            if sides.any(|side| Some(side.node) == scope && side.look.clips[axis]) {
                let _ = write!(inner_block, "{name}: clip; ");
            }
        }
    }
    Group {
        name: own.name,
        classes: own.classes.clone(),
        around: None,
        has_inner,
        old: old.map(|old| old.look.size),
        new: new.map(|new| new.look.size),
        node: new.map(Taken::named),
        block: read_block(&block),
        inner_block: match has_inner {
            true => read_block(&inner_block),
            false => Rc::new(LazyBlock::default()),
        },
        keyframes,
        inner_keyframes,
    }
}

/// Looks at the elements of a scope that have names.
struct Finder<'w> {
    /// The engine.
    web: &'w Web,
    /// The page.
    scene: &'w Scene<'w>,
    /// Its boxes.
    view: &'w View,
    /// The root element or the one the transition is for.
    top: NodeRef,
    /// The document or shadow tree whose names count.
    tree: NodeRef,
    /// The transition.
    own: Obj,
    /// Whether elements are out of reach.
    apart: FastMap<NodeRef, bool>,
}

impl Finder<'_> {
    /// Reports whether an element is not in the scope or in one of its own.
    fn is_apart(&mut self, node: NodeRef) -> bool {
        let mut path = Vec::new();
        let mut at = Some(node);
        let found = loop {
            let Some(own) = at.filter(|own| own.kind() == Kind::Element) else {
                break true;
            };
            if own == self.top {
                break false;
            }
            if let Some(known) = self.apart.get(&own) {
                break *known;
            }
            path.push(own);
            let has_scope = self.web.has_other_transition(own, self.own)
                || self
                    .scene
                    .style(own)
                    .get(Property::VIEW_TRANSITION_SCOPE)
                    .is(Word::ALL);
            if has_scope {
                break true;
            }
            at = shown_parent(self.web, own);
        };
        for own in path {
            self.apart.insert(own, found);
        }
        found
    }

    /// Reports whether rules of the tree whose names count set a property of an
    /// element.
    fn is_ours(&self, node: NodeRef, property: Property) -> bool {
        !self.web.has_shadows.get() || self.source(node, property) == self.tree
    }

    /// Returns the tree whose rules set a property of an element.
    fn source(&self, node: NodeRef, property: Property) -> NodeRef {
        let live = crate::state::Live::new(self.web, node);
        self.scene.looks.styles.source_tree(node, property, &live)
    }

    /// Returns the name an element has in the transition.
    fn name(&self, node: NodeRef, value: &Value) -> Option<Atom> {
        const NAME: Property = Property::VIEW_TRANSITION_NAME;
        match value {
            Value::Word(Word::NONE) => None,
            Value::Word(Word::AUTO) => {
                let tree = crate::node::root(node);
                let id = crate::form::attribute(node, dom::name::id);
                let id = id.filter(|id| !id.is_empty());
                match id.filter(|_| !self.web.has_shadows.get() || self.source(node, NAME) == tree)
                {
                    Some(id) => {
                        let shadow = tree.as_shadow().map(|shadow| shadow.host);
                        let place = shadow.map_or(0, |host| self.number(host));
                        Some(Atom::new(&format!("-ua-id-{place}-{id}")))
                    }
                    None => Some(self.own_name(node)),
                }
            }
            Value::Word(Word::MATCH_ELEMENT) => Some(self.own_name(node)),
            value => names_in(value).next().filter(|_| self.is_ours(node, NAME)),
        }
    }

    /// Returns the name a pseudo-element has in the transition.
    fn pseudo_name(&self, value: &Value) -> Option<Atom> {
        match value {
            Value::Word(Word::NONE | Word::AUTO | Word::MATCH_ELEMENT) => None,
            value => names_in(value).next(),
        }
    }

    /// Returns the number of an element among those that got one.
    fn number(&self, node: NodeRef) -> u32 {
        let own = self.web.info(node);
        if own.number.get() == 0 {
            NUMBER.set(NUMBER.get() + 1);
            own.number.set(NUMBER.get());
        }
        own.number.get()
    }

    /// Returns a name that no other element has.
    fn own_name(&self, node: NodeRef) -> Atom {
        Atom::new(&format!("-ua-element-{}", self.number(node)))
    }

    /// Finds out which groups things are nested in.
    fn nest(&self, taken: &mut [Taken]) {
        let numbers: FastMap<NodeRef, usize> = taken
            .iter()
            .enumerate()
            .filter(|(_, own)| own.pseudo.is_none())
            .map(|(at, own)| (own.node, at))
            .collect();
        let ways: Vec<Value> = taken
            .iter()
            .map(|own| {
                if own.pseudo.is_some() {
                    return Value::Word(Word::NORMAL);
                }
                let style = self.scene.style(own.node);
                style.get(Property::VIEW_TRANSITION_GROUP).clone()
            })
            .collect();
        if ways.iter().all(|way| way.is(Word::NORMAL)) {
            return;
        }
        let mut nearest: FastMap<NodeRef, Option<usize>> = FastMap::default();
        let outer = |taken: &Taken| {
            let mut path = Vec::new();
            let node = taken.node;
            let mut at = match taken.pseudo {
                Some(_) => Some(node),
                None => shown_parent(self.web, node),
            };
            let found = loop {
                let Some(own) = at.filter(|own| own.kind() == Kind::Element) else {
                    break None;
                };
                if let Some(at) = numbers.get(&own) {
                    break Some(*at);
                }
                if let Some(known) = nearest.get(&own) {
                    break *known;
                }
                path.push(own);
                at = shown_parent(self.web, own);
            };
            for own in path {
                nearest.insert(own, found);
            }
            found
        };
        let up: Vec<Option<usize>> = taken.iter().map(outer).collect();
        for at in 0..taken.len() {
            let is_none = |way: &Value| names_in(way).any(|name| name.as_str() == "none");
            if is_none(&ways[at]) {
                continue;
            }
            let chain = || std::iter::successors(up[at], |at| up[*at]);
            let wanted = match &ways[at] {
                Value::Word(Word::NORMAL | Word::CONTAIN) => None,
                Value::Word(Word::NEAREST) => up[at],
                value => names_in(value)
                    .next()
                    .and_then(|name| chain().find(|at| taken[*at].name == name)),
            };
            let around = wanted.or_else(|| chain().find(|at| !ways[*at].is(Word::NORMAL)));
            taken[at].around = around.map(|at| taken[at].name);
        }
    }
}

/// Where the element a transition is for is.
struct Base {
    /// The element.
    node: NodeRef,
    /// The map that undoes where its inside is, if there is one.
    back: Option<Matrix>,
}

/// Reports whether what is in one of the boxes around a box is not shown.
fn is_hidden_in(view: &View, id: BoxId) -> bool {
    let mut at = id;
    while at != BoxId::VIEW {
        at = view.tree[at].parent;
        let own = &view.tree[at];
        if own.is(flag::SKIPS) && own.style.word(Property::CONTENT_VISIBILITY) == Word::HIDDEN {
            return true;
        }
    }
    false
}

/// Returns how something with a name looks, unless it has no box or several
/// apart from each other.
fn look_of(
    scene: &Scene<'_>,
    view: &View,
    named: css::stage::Named,
    base: Option<&Base>,
) -> Option<Look> {
    let id = view.named_box(named)?;
    if is_hidden_in(view, id) {
        return None;
    }
    let own = &view.tree[id];
    let style = &own.style;
    let spots = view.pieces_of(id);
    let first = *spots.first()?;
    if spots.len() > 1 && !own.is_inline_box() {
        return None;
    }
    let fragment = &view.spot(first).fragment;
    let clip = |property: Property| {
        !style.get(property).is(Word::VISIBLE) || layout::tree::contains(style, Word::PAINT)
    };
    let mut look = Look {
        size: (view.size.width.to_f64(), view.size.height.to_f64()),
        place: Matrix::IDENTITY,
        on_page: Matrix::IDENTITY,
        border: (0.0, 0.0),
        styles: declare(style, &TAKEN),
        backdrop: declare(style, &[Property::BACKDROP_FILTER]),
        frame: String::new(),
        clips: [clip(Property::OVERFLOW_X), clip(Property::OVERFLOW_Y)],
    };
    if own.is(flag::ROOT) {
        return Some(look);
    }
    look.frame = declare(style, &FRAME);
    look.border = (fragment.border.left.to_f64(), fragment.border.top.to_f64());
    let mut bounds = [
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ];
    for spot in &spots {
        let at = view.page_place(*spot);
        let size = view.spot(*spot).fragment.size;
        let (x, y) = (at.x.to_f64(), at.y.to_f64());
        bounds[0] = bounds[0].min(x);
        bounds[1] = bounds[1].min(y);
        bounds[2] = bounds[2].max(x + size.width.to_f64());
        bounds[3] = bounds[3].max(y + size.height.to_f64());
    }
    look.size = (bounds[2] - bounds[0], bounds[3] - bounds[1]);
    let at = view.page_place(first);
    let shift = Matrix::translation(bounds[0] - at.x.to_f64(), bounds[1] - at.y.to_f64(), 0.0);
    let place = view.place(scene, first).matrix().after(&shift);
    look.on_page = place;
    look.place = match base {
        Some(base) if named == (base.node, None) => {
            Matrix::translation(-look.border.0, -look.border.1, 0.0)
        }
        Some(base) => {
            let inside = base.back.as_ref().map(|back| back.after(&place));
            inside.unwrap_or(Matrix::IDENTITY)
        }
        None => place,
    };
    Some(look)
}

/// Returns where a scope is.
fn base_of(scene: &Scene<'_>, view: &View, scope: NodeRef) -> Base {
    let back = view.first_spot(scope).and_then(|number| {
        let border = &view.spot(number).fragment.border;
        let (x, y) = (border.left.to_f64(), border.top.to_f64());
        let inside = view.place(scene, number).matrix();
        inside.after(&Matrix::translation(x, y, 0.0)).inverse()
    });
    Base { node: scope, back }
}

/// Looks again at elements whose names are known. Returns nothing if one of
/// them is not shown any more. `scope` is the element the transition is for,
/// unless that is the root.
pub fn look_again(
    scene: &Scene<'_>,
    view: &View,
    scope: Option<NodeRef>,
    known: &[Taken],
) -> Option<Vec<Taken>> {
    let base = scope.map(|scope| base_of(scene, view, scope));
    let mut made = Vec::with_capacity(known.len());
    for own in known {
        let mut own = own.clone();
        own.look = look_of(scene, view, own.named(), base.as_ref())?;
        made.push(own);
    }
    Some(made)
}

/// Returns the rectangle of the picture of something that is worth keeping,
/// given how many pixels others have, which it adds to.
fn worth(look: &Look, window: (f64, f64), used: &mut f64) -> [f64; 4] {
    if look.on_page.inverse().is_none() {
        return [0.0; 4];
    }
    let spare = if *used < MANY { SPARE } else { 0.0 };
    let seen = look.on_page.inverse().map(|back| {
        let corners = [(0.0, 0.0), (window.0, 0.0), (0.0, window.1), window];
        let points = corners.map(|(x, y)| {
            let [x, y, _, w] = back.apply([x, y, 0.0, 1.0]);
            (x / w, y / w)
        });
        let fold = |pick: fn(f64, f64) -> f64, of: fn(&(f64, f64)) -> f64| {
            points.iter().map(of).reduce(pick).unwrap_or(0.0)
        };
        let left = fold(f64::min, |at| at.0) - spare;
        let top = fold(f64::min, |at| at.1) - spare;
        let right = fold(f64::max, |at| at.0) + spare;
        let bottom = fold(f64::max, |at| at.1) + spare;
        [left, top, right, bottom]
    });
    let own = [-spare, -spare, look.size.0 + spare, look.size.1 + spare];
    let near = seen.map(|seen| {
        [
            own[0].max(seen[0]),
            own[1].max(seen[1]),
            own[2].min(seen[2]),
            own[3].min(seen[3]),
        ]
    });
    let is_near = |near: &[f64; 4]| {
        near[2].min(look.size.0) > near[0].max(0.0) && near[3].min(look.size.1) > near[1].max(0.0)
    };
    let area = near.filter(is_near).unwrap_or([
        -window.0,
        -window.1,
        look.size.0.min(window.0) + window.0,
        look.size.1.min(window.1) + window.1,
    ]);
    let width = (area[2] - area[0]).clamp(0.0, window.0 + 2.0 * SPARE);
    let height = (area[3] - area[1]).clamp(0.0, window.1 + 2.0 * SPARE);
    *used += width.min(look.size.0 + 100.0) * height.min(look.size.1 + 100.0);
    match *used < MOST {
        true => [area[0], area[1], width, height],
        false => [0.0; 4],
    }
}

impl Web {
    /// Looks at all elements of a scope that have names, those behind others
    /// first.
    ///
    /// # Errors
    ///
    /// Fails with a message when two have the same name or one takes part in
    /// another transition.
    pub(crate) fn take_named(
        &self,
        scene: &Scene<'_>,
        view: &View,
        scope: Option<NodeRef>,
        own: Obj,
    ) -> std::result::Result<Vec<Taken>, &'static str> {
        let top = scope.or_else(|| crate::document::root_element(scene.document));
        let Some(top) = top else {
            return Ok(Vec::new());
        };
        let mut finder = Finder {
            web: self,
            scene,
            view,
            top,
            tree: crate::node::root(top),
            own,
            apart: FastMap::default(),
        };
        let base = scope.map(|scope| base_of(scene, view, scope));
        let mut names: FastMap<Atom, NodeRef> = FastMap::default();
        let mut taken: Vec<Taken> = Vec::new();
        let whole;
        let steps = if view.tree.captured.is_empty() {
            view.steps()
        } else {
            whole = view.steps_of(Shown::Page, &Captured::default());
            &whole
        };
        for step in steps {
            let (Step::Enter(spot) | Step::Frozen(spot)) = step else {
                continue;
            };
            let id = view.spot(*spot).fragment.id;
            let own = &view.tree[id];
            let value = own.style.get(Property::VIEW_TRANSITION_NAME);
            let is_part = matches!(own.pseudo, Some(PseudoKey::Transition(..)));
            if value.is(Word::NONE) || is_part {
                continue;
            }
            let Some(node) = own.node else { continue };
            let named = (node, own.pseudo);
            if view.named_box(named) != Some(id) {
                continue;
            }
            if view.spots_of(id).next() != Some(*spot) || finder.is_apart(node) {
                continue;
            }
            let name = match own.pseudo {
                Some(_) => finder.pseudo_name(value),
                None => finder.name(node, value),
            };
            let Some(name) = name else {
                continue;
            };
            let Some(look) = look_of(scene, finder.view, named, base.as_ref()) else {
                continue;
            };
            if names.insert(name, node).is_some() {
                return Err("Two elements have the same view-transition-name");
            }
            if self.is_captured(node, finder.own) {
                return Err("An element takes part in another transition");
            }
            let classes = own.style.get(Property::VIEW_TRANSITION_CLASS);
            let has_classes =
                !classes.is(Word::NONE) && finder.is_ours(node, Property::VIEW_TRANSITION_CLASS);
            taken.push(Taken {
                name,
                node,
                pseudo: own.pseudo,
                look,
                classes: match has_classes {
                    true => names_in(classes).collect(),
                    false => Rc::default(),
                },
                around: None,
            });
        }
        finder.nest(&mut taken);
        Ok(taken)
    }

    /// Paints an element as it is now, as a transition shows it while the page is
    /// changed.
    pub(crate) fn picture_scope(
        &self,
        scene: &Scene<'_>,
        view: &View,
        node: NodeRef,
    ) -> Option<render::Picture> {
        let id = view.box_of(node)?;
        let look = look_of(scene, view, (node, None), None)?;
        let usual = scene.device().ratio.max(0.1);
        let window = (view.size.width.to_f64(), view.size.height.to_f64());
        let mut used = self.pictured_pixels(scene.document);
        let limit = worth(&look, window, &mut used);
        let grain = Grain::of(
            look.on_page.plane().map(|number| number * usual),
            usual,
            [0; 4],
        );
        let list = [(Shown::Box(id), limit, grain)];
        let captured = &view.tree.captured;
        self.with_pixels(|| render::pictures(view, scene, &list, captured))
            .pop()?
    }

    /// Paints what takes part in a view transition as it is now.
    pub(crate) fn picture_taken(
        &self,
        scene: &Scene<'_>,
        view: &View,
        base: [u8; 4],
        taken: &[Taken],
    ) -> FastMap<Atom, render::Picture> {
        let mut captured = Captured::default();
        let window = (view.size.width.to_f64(), view.size.height.to_f64());
        let mut used = self.pictured_pixels(scene.document);
        let usual = scene.device().ratio.max(0.1);
        let mut list = Vec::with_capacity(taken.len());
        for own in taken {
            let Some(id) = view.named_box(own.named()) else {
                continue;
            };
            let shown = captured.add(id, view.tree[id].is(flag::ROOT));
            let limit = match shown {
                layout::tree::Shown::Page => [0.0, 0.0, window.0, window.1],
                layout::tree::Shown::Box(_) => worth(&own.look, window, &mut used),
            };
            let [a, b, c, d, e, f] = own.look.on_page.plane();
            let map = [a, b, c, d, e, f].map(|number| number * usual);
            let grain = Grain::of(map, usual, base);
            list.push((own.name, (shown, limit, grain)));
        }
        let (names, list): (Vec<_>, Vec<_>) = list.into_iter().unzip();
        let pictures = self.with_pixels(|| render::pictures(view, scene, &list, &captured));
        names
            .into_iter()
            .zip(pictures)
            .filter_map(|(name, picture)| Some((name, picture?)))
            .collect()
    }
}
