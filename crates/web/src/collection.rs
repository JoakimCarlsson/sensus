//! Lists of nodes, most of which follow the tree.

use crate::bind::{Class, call};
use crate::exotic::Rules;
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use dom::{Atom, Kind, Namespace, NodeRef, Tree, name};
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use std::cell::{Cell, RefCell};

/// Which nodes a list holds.
pub enum Filter {
    /// All children.
    Nodes,
    /// The children that are elements.
    Children,
    /// Elements below with a name as written and one for HTML, or all.
    Tag(Option<(Atom, Atom)>),
    /// Elements below in a namespace with a name, or any.
    TagIn(Option<Namespace>, Option<Atom>),
    /// Elements below that have classes; without case in quirks mode.
    Classes(Vec<Atom>, bool),
    /// Elements below with a `name`.
    Named(Atom),
    /// Nodes below a function picks. It is given the root and a node.
    Picked(fn(NodeRef, NodeRef) -> bool),
    /// Nodes below that go by a name in the way a function says.
    Goes(fn(NodeRef, &str) -> bool, Atom),
    /// The nodes a function returns for the root.
    Listed(fn(NodeRef) -> Vec<NodeRef>),
    /// The nodes a function returns for the root that go by a name.
    ListedNamed(fn(NodeRef) -> Vec<NodeRef>, Atom),
    /// Always the same nodes.
    Fixed,
}

/// The data of a list.
pub struct ListData {
    /// Where the nodes are below.
    root: Option<NodeRef>,
    /// Which nodes it holds.
    filter: Filter,
    /// The nodes when it was asked last.
    nodes: RefCell<Vec<NodeRef>>,
    /// The version of the document then.
    version: Cell<u64>,
}

unsafe impl Trace for ListData {
    fn trace(&self, marker: &mut Marker) {
        self.root.trace(marker);
        self.nodes.borrow().trace(marker);
    }
}

impl ListData {
    /// Brings the nodes up to date.
    fn refresh(&self) {
        let Some(root) = self.root else { return };
        let owner = root.owner();
        let version = owner.as_document().map_or(0, |owner| owner.version.get()) + 1;
        if self.version.replace(version) == version {
            return;
        }
        let mut nodes = self.nodes.borrow_mut();
        nodes.clear();
        match &self.filter {
            Filter::Nodes => nodes.extend(root.children()),
            Filter::Children => {
                nodes.extend(root.children().filter(|node| node.kind() == Kind::Element));
            }
            Filter::Listed(list) => *nodes = list(root),
            Filter::ListedNamed(list, wanted) => {
                *nodes = list(root);
                nodes.retain(|node| has_name(*node, wanted.as_str()));
            }
            filter => nodes.extend(root.descendants().filter(|node| fits(filter, root, *node))),
        }
    }
}

/// Reports whether a node below the root belongs to a list.
fn fits(filter: &Filter, root: NodeRef, node: NodeRef) -> bool {
    if let Filter::Picked(pick) = filter {
        return pick(root, node);
    }
    if let Filter::Goes(goes_by, name) = filter {
        return goes_by(node, name.as_str());
    }
    let Some(element) = node.as_element() else {
        return false;
    };
    match filter {
        Filter::Tag(None) => true,
        Filter::Tag(Some((written, lower))) => {
            let wanted = if element.namespace == Namespace::Html {
                lower
            } else {
                written
            };
            element.qualified() == *wanted
        }
        Filter::TagIn(namespace, local) => {
            namespace.is_none_or(|namespace| namespace == element.namespace)
                && local.is_none_or(|local| local == element.local)
        }
        Filter::Classes(wanted, ignores_case) => {
            let classes = element.classes();
            !wanted.is_empty()
                && wanted.iter().all(|wanted| {
                    classes.iter().any(|known| {
                        known == wanted
                            || (*ignores_case
                                && known.as_str().eq_ignore_ascii_case(wanted.as_str()))
                    })
                })
        }
        Filter::Named(wanted) => {
            element.namespace == Namespace::Html
                && element
                    .attribute(name::name)
                    .is_some_and(|name| *name == *wanted.as_str())
        }
        _ => false,
    }
}

/// Returns the data of a list.
fn list(object: &Obj) -> &ListData {
    data::<ListData>(object).expect("the object is a list")
}

/// Makes a list with an interface.
fn make(
    web: &Web,
    interface: Interface,
    root: Option<NodeRef>,
    filter: Filter,
    nodes: Vec<NodeRef>,
) -> Obj {
    let made = ListData {
        root,
        filter,
        nodes: RefCell::new(nodes),
        version: Cell::new(0),
    };
    let rules = if interface == Interface::named("NodeList") {
        &NODES
    } else if interface == Interface::named("HTMLOptionsCollection") {
        &crate::select::OPTIONS
    } else {
        &ELEMENTS
    };
    web.new_exotic(interface, rules, made)
}

/// Makes a `NodeList` that follows the tree.
pub fn live(web: &Web, root: NodeRef, filter: Filter) -> Obj {
    make(
        web,
        Interface::named("NodeList"),
        Some(root),
        filter,
        Vec::new(),
    )
}

/// Makes a `NodeList` that never changes.
pub fn fixed(web: &Web, nodes: Vec<NodeRef>) -> Obj {
    make(
        web,
        Interface::named("NodeList"),
        None,
        Filter::Fixed,
        nodes,
    )
}

/// Makes an `HTMLCollection`.
pub fn elements(web: &Web, root: NodeRef, filter: Filter) -> Obj {
    elements_as(web, Interface::named("HTMLCollection"), root, filter)
}

/// Makes a collection with an interface that extends `HTMLCollection`.
pub fn elements_as(web: &Web, interface: Interface, root: NodeRef, filter: Filter) -> Obj {
    make(web, interface, Some(root), filter, Vec::new())
}

/// Returns the node at an index.
pub fn item(object: Obj, index: u32) -> Option<NodeRef> {
    let list = list(&object);
    if let (Filter::Nodes, Some(root), 0) = (&list.filter, list.root, index) {
        return root.first();
    }
    list.refresh();
    list.nodes.borrow().get(index as usize).copied()
}

/// Returns the number of nodes.
pub fn count(object: Obj) -> u32 {
    let list = list(&object);
    list.refresh();
    list.nodes.borrow().len() as u32
}

/// Returns the root of a list.
pub fn root_of(object: Obj) -> Option<NodeRef> {
    list(&object).root
}

/// Returns all nodes of a list.
pub fn nodes_of(object: Obj) -> Vec<NodeRef> {
    let list = list(&object);
    list.refresh();
    list.nodes.borrow().clone()
}

/// Reports whether an element goes by a name.
pub fn has_name(node: NodeRef, wanted: &str) -> bool {
    let Some(element) = node.as_element() else {
        return false;
    };
    element.id() == *wanted
        || (element.namespace == Namespace::Html
            && element
                .attribute(name::name)
                .is_some_and(|name| *name == *wanted))
}

/// Reports whether an element goes by a name on the window: by its `id`, or by
/// its `name` if it is one of the kinds of elements that have one there.
pub fn has_window_name(node: NodeRef, wanted: &str) -> bool {
    let Some(element) = node.as_element() else {
        return false;
    };
    element.id() == *wanted
        || ([name::embed, name::form, name::img, name::object]
            .iter()
            .any(|local| node.is_html(*local))
            && element
                .attribute(name::name)
                .is_some_and(|name| *name == *wanted))
}

/// Returns the element with an `id` or `name`.
pub fn named(object: Obj, wanted: &str) -> Option<NodeRef> {
    if wanted.is_empty() {
        return None;
    }
    let list = list(&object);
    list.refresh();
    let nodes = list.nodes.borrow();
    nodes.iter().find(|node| has_name(**node, wanted)).copied()
}

/// Returns the names of all elements of a list.
pub fn names_of(nodes: &[NodeRef]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let mut add = |name: &str| {
        if !name.is_empty() && !names.iter().any(|known| known == name) {
            names.push(name.to_owned());
        }
    };
    for node in nodes {
        let Some(element) = node.as_element() else {
            continue;
        };
        add(element.id().as_str());
        if element.namespace == Namespace::Html
            && let Some(name) = element.attribute(name::name)
        {
            add(&name);
        }
    }
    names
}

/// The properties of a `NodeList`.
static NODES: Rules = Rules {
    item: Some(|web, object, index| item(object, index).map(|node| web.wrap(node))),
    count: Some(|_, object| count(object)),
    ..Rules::NONE
};

/// The properties of an `HTMLCollection`.
static ELEMENTS: Rules = Rules {
    item: Some(|web, object, index| item(object, index).map(|node| web.wrap(node))),
    count: Some(|_, object| count(object)),
    named: Some(|web, object, name| {
        let is_form = crate::object::is_a(object, Interface::named("HTMLFormControlsCollection"));
        if is_form {
            return crate::form::named_controls(web, object, name);
        }
        named(object, name).map(|node| web.wrap(node))
    }),
    names: Some(|_, object| names_of(&nodes_of(object))),
    ..Rules::NONE
};

/// Returns the item an argument asks for.
fn get_item(web: &Web, this: Obj, args: &[Value]) -> Result {
    let index = args[0].as_number().unwrap_or(0.0) as u32;
    Ok(web.wrap_or_null(item(this, index)))
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "NodeList HTMLCollection RadioNodeList",
        &[
            call("length", |_, this, _| Ok(count(this).into())),
            call("item", get_item),
        ],
    ),
    (
        "HTMLCollection",
        &[call("namedItem", |web, this, args| {
            Ok(web.wrap_or_null(named(this, &web.string(args[0]))))
        })],
    ),
    (
        "HTMLFormControlsCollection",
        &[call("namedItem", |web, this, args| {
            let found = crate::form::named_controls(web, this, &web.string(args[0]));
            Ok(found.unwrap_or(Value::NULL))
        })],
    ),
];
