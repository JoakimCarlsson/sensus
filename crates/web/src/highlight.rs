//! Highlighted parts of texts: those of programs, what is selected, and places
//! in texts.

use crate::bind::{Class, NEW, both, call};
use crate::boxes::text_rects;
use crate::idl::Interface;
use crate::iterate::STORE;
use crate::node::{is_text, length_of, root};
use crate::object::{data, head};
use crate::range::{Point, RangeData, compare, following, range};
use crate::scene::Scene;
use crate::state::Live;
use crate::tree::byte_at;
use crate::web::Web;
use css::cascade::{Overlay, PseudoKey};
use css::color::Rgba;
use css::{Property, Word};
use dom::{Atom, FastMap, NodeRef};
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use render::Highlighted;
use std::cell::Cell;
use std::cmp::Ordering;

/// What a highlight can say about a text.
const KINDS: [&str; 3] = ["highlight", "spelling-error", "grammar-error"];

/// Parts of texts by their nodes, in units, those painted first in front.
pub type Lit = FastMap<NodeRef, Vec<(u32, u32, PseudoKey)>>;

/// The data of a `Highlight`.
struct HighlightData {
    /// The ranges as a `Set`.
    store: Obj,
    /// Which of two highlights is on top.
    priority: Cell<i32>,
    /// What it says, as a place in [`KINDS`].
    kind: Cell<usize>,
}

unsafe impl Trace for HighlightData {
    fn trace(&self, marker: &mut Marker) {
        self.store.trace(marker);
    }
}

/// The data of the `HighlightRegistry` of a window.
struct RegistryData {
    /// The highlights by name as a `Map`.
    store: Obj,
    /// The window.
    global: Obj,
}

unsafe impl Trace for RegistryData {
    fn trace(&self, marker: &mut Marker) {
        self.store.trace(marker);
        self.global.trace(marker);
    }
}

/// The data of a `CaretPosition`.
struct CaretData {
    /// The node, which can be a control, and how much of it comes before.
    at: Point,
}

unsafe impl Trace for CaretData {
    fn trace(&self, marker: &mut Marker) {
        self.at.0.trace(marker);
    }
}

/// Returns the data of a highlight.
fn highlight(object: &Obj) -> &HighlightData {
    data::<HighlightData>(object).expect("the interface was checked")
}

/// Returns the data of a registry.
fn registry(object: &Obj) -> &RegistryData {
    data::<RegistryData>(object).expect("the interface was checked")
}

/// Returns the data of a place in a text.
fn caret(object: &Obj) -> &CaretData {
    data::<CaretData>(object).expect("the interface was checked")
}

/// Reports whether what an interface holds is shown as highlights.
pub fn is_part(interface: Interface) -> bool {
    ["Highlight", "HighlightRegistry"].contains(&interface.name())
}

/// Lets the document of the program that runs be shown anew.
pub fn touch(web: &Web) {
    web.document().touch_shown();
}

/// Returns the parts of texts in a range, in units, and nothing for one that
/// does not fit the tree anymore.
fn spans(own: &RangeData) -> Vec<(NodeRef, u32, u32)> {
    let (start, end) = (own.start.get(), own.end.get());
    let top = root(start.0);
    let is_sound = top == root(end.0)
        && start.1 <= length_of(start.0)
        && end.1 <= length_of(end.0)
        && compare(start, end) == Ordering::Less;
    if !is_sound {
        return Vec::new();
    }
    let child = |(node, index): Point| {
        let mut children = std::iter::successors(node.first(), |child| child.next());
        children
            .nth(index as usize)
            .or_else(|| following(node, top))
    };
    let is_leaf = |node: NodeRef| node.first().is_none() && length_of(node) > 0;
    let mut at = if is_leaf(start.0) {
        Some(start.0)
    } else {
        child(start)
    };
    let stop = if is_leaf(end.0) { None } else { child(end) };
    let mut found = Vec::new();
    while let Some(node) = at.filter(|node| Some(*node) != stop) {
        if is_text(node) {
            let from = if node == start.0 { start.1 } else { 0 };
            let to = if node == end.0 {
                end.1
            } else {
                length_of(node)
            };
            if from < to {
                found.push((node, from, to));
            }
        }
        if node == end.0 && is_leaf(node) {
            break;
        }
        at = node.first().or_else(|| following(node, top));
    }
    found
}

/// Returns the node after another one in a document with its shadow trees, each
/// of which comes before the children of its host. `skips` leaves out what is in
/// the node.
fn next_composed(node: NodeRef, skips: bool) -> Option<NodeRef> {
    let is_open = |shadow: &NodeRef| {
        let own = shadow.as_shadow();
        own.is_some_and(|own| !own.options.get().is_browsers)
    };
    if !skips {
        let inside = node.shadow().filter(is_open).and_then(|own| own.first());
        if let Some(first) = inside.or_else(|| node.first()) {
            return Some(first);
        }
    }
    let mut at = node;
    loop {
        if let Some(next) = at.next() {
            return Some(next);
        }
        let parent = at.parent()?;
        at = match parent.as_shadow() {
            Some(shadow) => {
                if let Some(first) = shadow.host.first() {
                    return Some(first);
                }
                shadow.host
            }
            None => parent,
        };
    }
}

/// Returns the parts of texts between two places, in either order, shadow trees
/// included.
fn selected_spans(anchor: Point, focus: Point) -> Vec<(NodeRef, u32, u32)> {
    let is_leaf = |node: NodeRef| node.first().is_none() && length_of(node) > 0;
    let start = |(node, index): Point| {
        if is_leaf(node) {
            return Some(node);
        }
        let mut children = std::iter::successors(node.first(), |child| child.next());
        let child = children.nth(index as usize);
        let is_whole = index == 0 && node.shadow().is_some();
        match child.filter(|_| !is_whole) {
            Some(child) => Some(child),
            None => next_composed(node, index > 0),
        }
    };
    let walk = |from: Point, to: Point| {
        let stop = if is_leaf(to.0) {
            None
        } else {
            let mut children = std::iter::successors(to.0.first(), |child| child.next());
            let child = children.nth(to.1 as usize);
            child.or_else(|| next_composed(to.0, true))
        };
        let mut found = Vec::new();
        let mut at = start(from);
        while let Some(node) = at {
            if Some(node) == stop {
                return Some(found);
            }
            if is_text(node) {
                let first = if node == from.0 { from.1 } else { 0 };
                let last = if node == to.0 { to.1 } else { length_of(node) };
                if first < last {
                    found.push((node, first, last));
                }
            }
            if node == to.0 && is_leaf(node) {
                return Some(found);
            }
            at = next_composed(node, false);
        }
        (stop.is_none() && !is_leaf(to.0)).then_some(found)
    };
    if root(anchor.0) == root(focus.0) && compare(anchor, focus) == Ordering::Greater {
        return walk(focus, anchor).unwrap_or_default();
    }
    walk(anchor, focus)
        .or_else(|| walk(focus, anchor))
        .unwrap_or_default()
}

impl Web {
    /// Returns the highlights of a document with their names, those further
    /// down first.
    fn highlights(&self, document: NodeRef) -> Vec<(Atom, Obj)> {
        let known = self.global_for(document).and_then(|global| {
            let global = self.scope_of(global)?.global();
            head(&global)?.kept("highlights")?.as_object()
        });
        let Some(known) = known else {
            return Vec::new();
        };
        let Some((_, entries)) = self.collection_entries(registry(&known).store) else {
            return Vec::new();
        };
        let mut found: Vec<(Atom, Obj)> = entries
            .iter()
            .filter_map(|(name, own)| {
                let name = name.as_string()?.to_string();
                Some((Atom::new(&name), own.as_object()?))
            })
            .collect();
        found.sort_by_key(|(_, own)| highlight(own).priority.get());
        found
    }

    /// Returns the ranges of a highlight.
    fn ranges_of(&self, own: Obj) -> Vec<Obj> {
        let entries = self.collection_entries(highlight(&own).store);
        entries.map_or_else(Vec::new, |(_, list)| {
            list.iter()
                .filter_map(|(range, _)| range.as_object())
                .collect()
        })
    }

    /// Returns all that is highlighted in a document.
    pub fn lit(&self, document: NodeRef) -> Lit {
        let mut lit = Lit::default();
        let mut add = |own: &RangeData, key: PseudoKey| {
            for (node, from, to) in spans(own) {
                lit.entry(node).or_default().push((from, to, key));
            }
        };
        for (name, own) in self.highlights(document) {
            for object in self.ranges_of(own) {
                add(range(&object), PseudoKey::Highlight(Some(name)));
            }
        }
        if let Some(own) = crate::document::info(document) {
            let directives = own.directives.borrow();
            if !directives.is_empty() {
                let key = PseudoKey::Other(Atom::new("target-text"));
                for (node, from, to) in crate::directive::spans(document, &directives) {
                    lit.entry(node).or_default().push((from, to, key));
                }
            }
        }
        if let Some((anchor, focus)) = self.selected(document)
            && anchor != focus
        {
            for (node, from, to) in selected_spans(anchor, focus) {
                if self.is_inert(node) {
                    continue;
                }
                lit.entry(node)
                    .or_default()
                    .push((from, to, PseudoKey::Selection));
            }
        }
        lit
    }
}

impl Scene<'_> {
    /// Returns the highlighted parts of a text with how they look, those
    /// painted first in front.
    pub fn highlighted(&self, node: NodeRef) -> Vec<Highlighted> {
        let lit = self.lit.get_or_init(|| self.web.lit(self.document));
        let (Some(parts), Some(text)) = (lit.get(&node), node.as_text()) else {
            return Vec::new();
        };
        let around = node.parent().map(|parent| match parent.as_shadow() {
            Some(shadow) => shadow.host,
            None => parent,
        });
        let Some(around) = around.filter(|own| own.as_element().is_some()) else {
            return Vec::new();
        };
        let live = Live::new(self.web, around);
        let styles = &self.looks.styles;
        let looks = |key: PseudoKey| {
            let found = styles.highlight(around, key, &live);
            if key != PseudoKey::Selection {
                return found;
            }
            let base = styles.style(around, &live);
            if base.word(Property::USER_SELECT) == Word::NONE {
                return None;
            }
            let found = found.unwrap_or_else(|| Overlay::plain(&base));
            if found.has_colors() {
                return Some(found);
            }
            let color = |own: [u8; 4]| css::Value::Rgba(Rgba(own));
            Some(found.colored(color(SELECTED), color(CHOSEN)))
        };
        let made = parts.iter().filter_map(|(from, to, key)| {
            Some(Highlighted {
                from: byte_at(&text, *from) as u32,
                to: byte_at(&text, *to) as u32,
                overlay: looks(*key)?,
            })
        });
        made.collect()
    }
}

/// The color behind what is selected.
const SELECTED: [u8; 4] = [0, 65, 198, 204];
/// The color of letters that are selected.
const CHOSEN: [u8; 4] = [0xff; 4];

/// Moves a place out of the shadow trees a program did not name: it becomes the
/// place of the host.
fn outside(web: &Web, mut at: Point, options: Value) -> Point {
    let known = shadow_roots(web, options);
    while let Some(shadow) = root(at.0).as_shadow() {
        if known.contains(&root(at.0)) {
            break;
        }
        let host = shadow.host;
        match host.parent() {
            Some(parent) => at = (parent, crate::node::index_of(host)),
            None => return (host, 0),
        }
    }
    at
}

/// Returns the shadow trees a program lets a method see.
fn shadow_roots(web: &Web, options: Value) -> Vec<NodeRef> {
    let list = web.field(options, "shadowRoots").as_object();
    list.map_or_else(Vec::new, |list| {
        let items = list.dense().iter();
        items.filter_map(|item| web.as_node(*item)).collect()
    })
}

/// `Document.caretPositionFromPoint`
fn caret_position(web: &Web, this: Obj, args: &[Value]) -> Result {
    let document = web.node(this);
    let read = |at: usize| args[at].as_number().unwrap_or(0.0);
    let (x, y) = (read(0), read(1));
    let Some((scene, view)) = web.view_of(document) else {
        return Ok(Value::NULL);
    };
    let (width, height) = (view.size.width.to_f64(), view.size.height.to_f64());
    if x < 0.0 || y < 0.0 || x > width || y > height {
        return Ok(Value::NULL);
    }
    let nodes = crate::shapes::nodes_at(&scene, &view, x, y);
    let node = nodes.first().copied();
    let Some(node) = node.or_else(|| crate::document::root_element(document)) else {
        return Ok(Value::NULL);
    };
    let control = node.browsers_host().unwrap_or(node);
    let is_control = control.is_html(dom::name::textarea) || control.is_html(dom::name::input);
    let at = if is_control {
        let unit = crate::caret::nearest_in_control(web, control, x, y);
        (control, unit.unwrap_or(0))
    } else {
        crate::caret::nearest(web, control, x, y).unwrap_or((control, 0))
    };
    let options = args.get(2).copied().unwrap_or(Value::UNDEFINED);
    let at = outside(web, at, options);
    let made = CaretData { at };
    Ok(web
        .new_platform(Interface::named("CaretPosition"), made)
        .into())
}

/// `HighlightRegistry.highlightsFromPoint`
fn from_point(web: &Web, this: Obj, args: &[Value]) -> Result {
    let list = web.new_array(&[]);
    let read = |at: usize| args[at].as_number().unwrap_or(0.0);
    let (x, y) = (read(0), read(1));
    let Some(scope) = web.scope_of(registry(&this).global) else {
        return Ok(list.into());
    };
    let document = scope.document();
    let Some((scene, view)) = web.view_of(document) else {
        return Ok(list.into());
    };
    let (width, height) = (view.size.width.to_f64(), view.size.height.to_f64());
    if x < 0.0 || y < 0.0 || x > width || y > height {
        return Ok(list.into());
    }
    let known = shadow_roots(web, args.get(2).copied().unwrap_or(Value::UNDEFINED));
    let is_hit = |object: &Obj| {
        spans(range(object)).into_iter().any(|(node, from, to)| {
            let top = root(node);
            let is_seen = top == document || known.contains(&top);
            is_seen
                && text_rects(&scene, &view, node, from, to).iter().any(
                    |[left, top, width, height]| {
                        (*left..left + width).contains(&x) && (*top..top + height).contains(&y)
                    },
                )
        })
    };
    for (_, own) in web.highlights(document).into_iter().rev() {
        let mut hits = web.ranges_of(own);
        hits.retain(is_hit);
        if hits.is_empty() {
            continue;
        }
        let hits: Vec<Value> = hits.into_iter().map(Value::from).collect();
        let made = web.new_object();
        let all = js::shape::Attributes::ALL;
        web.put(made, web.key("highlight"), own.into(), all);
        web.put(made, web.key("ranges"), web.new_array(&hits).into(), all);
        web.push(list, made.into());
    }
    Ok(list.into())
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "CSS",
        &[call("highlights", |web, _, _| {
            let scope = web.scope_of(web.realm().global);
            let global = scope.map_or(web.realm().global, |scope| scope.global());
            web.kept(global, "highlights", || {
                let store = web.new_collection(true);
                let made = RegistryData { store, global };
                Ok(web.new_platform(Interface::named("HighlightRegistry"), made))
            })
        })],
    ),
    (
        "HighlightRegistry",
        &[
            call(STORE, |_, this, _| Ok(registry(&this).store.into())),
            call("highlightsFromPoint", from_point),
        ],
    ),
    (
        "Highlight",
        &[
            call(NEW, |web, proto, args| {
                let store = web.new_collection(false);
                for range in args {
                    web.add_entry(store, *range, *range);
                }
                let made = HighlightData {
                    store,
                    priority: Cell::new(0),
                    kind: Cell::new(0),
                };
                let interface = Interface::named("Highlight");
                Ok(web.new_platform_with(proto, interface, made).into())
            }),
            call(STORE, |_, this, _| Ok(highlight(&this).store.into())),
            both(
                "priority",
                |_, this, _| Ok(Value::int(highlight(&this).priority.get())),
                |web, this, args| {
                    let wanted = args[0].as_number().unwrap_or(0.0) as i32;
                    highlight(&this).priority.set(wanted);
                    touch(web);
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "type",
                |web, this, _| Ok(web.text(KINDS[highlight(&this).kind.get()])),
                |web, this, args| {
                    let wanted = web.string(args[0]);
                    if let Some(at) = KINDS.iter().position(|own| *own == wanted) {
                        highlight(&this).kind.set(at);
                    }
                    Ok(Value::UNDEFINED)
                },
            ),
        ],
    ),
    (
        "Document",
        &[call("caretPositionFromPoint", caret_position)],
    ),
    (
        "CaretPosition",
        &[
            call("offsetNode", |web, this, _| Ok(web.wrap(caret(&this).at.0))),
            call("offset", |_, this, _| Ok(caret(&this).at.1.into())),
            call("getClientRect", |web, this, _| {
                let found = crate::caret::caret_rect(web, caret(&this).at);
                Ok(found.map_or(Value::NULL, |[x, y, height]| {
                    web.new_rect(x, y, 0.0, height).into()
                }))
            }),
        ],
    ),
];
