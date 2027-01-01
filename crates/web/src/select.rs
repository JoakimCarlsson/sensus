//! Lists of options.

use crate::bind::{Class, both, call};
use crate::collection::{self, Filter, elements_as};
use crate::document::collapse;
use crate::exotic::Rules;
use crate::form::{attribute, is_checked, is_selected, owner_of, value_of};
use crate::idl::Interface;
use crate::info::info;
use crate::web::Web;
use dom::{Kind, Node, NodeRef, Tree, name};
use js::object::Obj;
use js::value::{Result, Value};

/// How many options a program can ask for by setting a length.
const MOST: u32 = 100_000;

/// The properties of a `select` element.
pub static SELECT: Rules = Rules {
    item: Some(|web, object, index| {
        let options = options_of(web.node(object));
        options.get(index as usize).map(|node| web.wrap(*node))
    }),
    count: Some(|web, object| options_of(web.node(object)).len() as u32),
    set_item: Some(|web, object, index, value| set_option(web, web.node(object), index, value)),
    ..Rules::NONE
};

/// The properties of an `HTMLOptionsCollection`.
pub static OPTIONS: Rules = Rules {
    item: Some(|web, object, index| collection::item(object, index).map(|node| web.wrap(node))),
    count: Some(|_, object| collection::count(object)),
    named: Some(|web, object, name| collection::named(object, name).map(|node| web.wrap(node))),
    names: Some(|_, object| collection::names_of(&collection::nodes_of(object))),
    set_item: Some(|web, object, index, value| {
        let select = collection::root_of(object).expect("the list has a root");
        set_option(web, select, index, value)
    }),
    ..Rules::NONE
};

/// Returns the options of a list. Those inside of other options, nested groups
/// and separators do not count.
pub fn options_of(select: NodeRef) -> Vec<NodeRef> {
    let mut found = Vec::new();
    let mut walk = select.descendants();
    while let Some(node) = walk.next() {
        let is_option = node.is_html(name::option);
        if is_option {
            found.push(node);
        }
        let is_nested_group = node.is_html(name::optgroup)
            && node
                .ancestors()
                .take_while(|outer| *outer != select)
                .any(|outer| outer.is_html(name::optgroup));
        let is_closed = [name::select, name::datalist, name::hr]
            .iter()
            .any(|local| node.is_html(*local));
        if is_option || is_nested_group || is_closed {
            walk.skip_children(node);
        }
    }
    found
}

/// Returns the list an option belongs to.
pub fn select_of(option: NodeRef) -> Option<NodeRef> {
    let mut groups = 0;
    for around in option.ancestors() {
        if around.is_html(name::select) {
            return Some(around);
        }
        groups += u32::from(around.is_html(name::optgroup));
        let is_closed = [name::option, name::datalist, name::hr]
            .iter()
            .any(|local| around.is_html(*local));
        if groups > 1 || is_closed {
            return None;
        }
    }
    None
}

/// Reports whether only one option of a list is shown and can be chosen.
fn is_menu(select: NodeRef) -> bool {
    let size = attribute(select, name::size).and_then(|size| crate::reflect::parse_integer(&size));
    attribute(select, name::multiple).is_none() && size.unwrap_or(1) <= 1
}

/// Returns the option that is chosen in a list of which only one can be: the
/// last that is said to be, or the first that can be chosen.
pub fn chosen_of(select: NodeRef) -> Option<NodeRef> {
    let options = options_of(select);
    let told = options.iter().rfind(|option| is_checked(**option));
    if told.is_some() || !is_menu(select) || info(select).is_some_and(|own| own.is_dirty.get()) {
        return told.copied();
    }
    options
        .into_iter()
        .find(|option| !css::is_disabled(*option))
}

/// Puts copies of what is in the chosen option into the `selectedcontent`
/// element of a list.
pub fn show_chosen(web: &Web, select: NodeRef) {
    if !web.has_chosen_copies.get() {
        return;
    }
    let button = select.children().find(|node| node.is_html(name::button));
    let place = button.and_then(|button| {
        let mut inside = button.descendants();
        inside.find(|node| node.is_html(name::selectedcontent))
    });
    let Some(place) = place else { return };
    let chosen = chosen_of(select).filter(|_| attribute(select, name::multiple).is_none());
    let copies = chosen.map(|option| {
        let copies = Node::fragment(&web.heap, select.owner());
        for child in option.children() {
            copies.append(web.clone_tree(child, select.owner(), true));
        }
        copies
    });
    web.replace_all(place, copies);
}

/// Does [`show_chosen`] once the program that runs is over.
pub fn show_chosen_soon(web: &Web, select: NodeRef) {
    if !web.has_chosen_copies.get() || web.info(select).is_copying.replace(true) {
        return;
    }
    web.queue_microtask(
        |vm, args| {
            let web = Web::of(vm);
            let select = web.as_node(args.capture(0)).expect("it is an element");
            web.info(select).is_copying.set(false);
            show_chosen(web, select);
            Ok(Value::UNDEFINED)
        },
        vec![web.wrap(select)],
    );
}

/// Follows an option or a place for the chosen one that came into a document.
pub fn follow_connected(web: &Web, node: NodeRef) {
    let select = if node.is_html(name::option) {
        select_of(node)
    } else if node.is_html(name::selectedcontent) {
        web.has_chosen_copies.set(true);
        node.ancestors().find(|node| node.is_html(name::select))
    } else {
        None
    };
    let Some(select) = select else { return };
    let is_parsed = crate::document::info(node.owner()).is_some_and(|own| own.is_following.get());
    if is_parsed {
        show_chosen_soon(web, select);
    } else {
        show_chosen(web, select);
    }
}

/// Follows a list whose attributes changed so that another option may be
/// chosen. Of several that are, the first stays.
pub fn follow_kind(web: &Web, select: NodeRef) {
    if attribute(select, name::multiple).is_none() {
        let mut told = options_of(select)
            .into_iter()
            .filter(|option| is_checked(*option));
        told.next();
        for other in told.collect::<Vec<_>>() {
            web.info(other).checked.set(Some(false));
        }
    }
    if let Some(own) = info(select) {
        own.is_dirty.set(false);
    }
    show_chosen(web, select);
}

/// Returns the text of an option without its scripts.
pub fn option_text(option: NodeRef) -> String {
    let mut text = String::new();
    let mut walk = option.descendants();
    while let Some(node) = walk.next() {
        if crate::script::is_script(node) || node.is_html(name::img) {
            walk.skip_children(node);
        } else if let Some(own) = node.as_text() {
            text.push_str(&own);
        }
    }
    collapse(&text)
}

/// Puts an option at an index, adding empty ones before it if needed.
fn set_option(web: &Web, select: NodeRef, index: u32, value: Value) -> Result<()> {
    let options = options_of(select);
    let made = web.as_node(value);
    let old = options.get(index as usize).copied();
    let Some(made) = made else {
        if !value.is_nullish() {
            return Err(web.fail(js::vm::ErrorKind::Type, "The value is not an option"));
        }
        if let Some(old) = old {
            web.remove(old);
        }
        return Ok(());
    };
    if !made.is_html(name::option) {
        return Err(web.fail(js::vm::ErrorKind::Type, "The value is not an option"));
    }
    if let Some(old) = old {
        return match old.parent() {
            Some(parent) => web.replace(parent, made, old),
            None => Ok(()),
        };
    }
    let missing = index - options.len() as u32;
    if missing > MOST {
        return Ok(());
    }
    for _ in 0..missing {
        let empty = Node::html(&web.heap, select.owner(), name::option);
        web.insert(select, empty, None)?;
    }
    web.insert(select, made, None)
}

/// Changes the number of options.
fn set_length(web: &Web, select: NodeRef, value: Value) -> Result {
    let wanted = value.as_number().unwrap_or(0.0) as u32;
    let options = options_of(select);
    for extra in options.iter().skip(wanted as usize) {
        web.remove(*extra);
    }
    let count = options.len() as u32;
    if wanted > count && wanted <= MOST {
        let fragment = Node::fragment(&web.heap, select.owner());
        for _ in count..wanted {
            fragment.append(Node::html(&web.heap, select.owner(), name::option));
        }
        web.insert(select, fragment, None)?;
    }
    Ok(Value::UNDEFINED)
}

/// Adds an option before another or at the end.
fn add(web: &Web, select: NodeRef, args: &[Value]) -> Result {
    let made = web.as_node(args[0]).expect("the argument was converted");
    if made.contains(select) {
        let message = "The new child element contains the parent.";
        return Err(web.fail_dom("HierarchyRequestError", message));
    }
    let before = match web.as_node(args[1]) {
        Some(before) => {
            if before == select || !select.contains(before) {
                let message = "The node before which the new node is to be inserted is not a descendant of this node.";
                return Err(web.fail_dom("NotFoundError", message));
            }
            Some(before)
        }
        None => args[1].as_number().and_then(|index| {
            let options = options_of(select);
            (index >= 0.0).then(|| options.get(index as usize).copied())?
        }),
    };
    if before == Some(made) {
        return Ok(Value::UNDEFINED);
    }
    let parent = before.and_then(|before| before.parent()).unwrap_or(select);
    web.insert(parent, made, before)?;
    Ok(Value::UNDEFINED)
}

/// Removes the option at an index.
fn remove_at(web: &Web, select: NodeRef, value: Value) {
    let index = value.as_number().unwrap_or(-1.0);
    let options = options_of(select);
    if index >= 0.0
        && let Some(option) = options.get(index as usize)
    {
        web.remove(*option);
    }
}

/// Selects one option of a list and no other.
fn choose(web: &Web, select: NodeRef, wanted: Option<NodeRef>) {
    for option in options_of(select) {
        let info = web.info(option);
        info.checked.set(Some(Some(option) == wanted));
        info.is_dirty.set(wanted == Some(option));
    }
    web.info(select).is_dirty.set(true);
    select.touch();
    show_chosen(web, select);
}

/// Follows an option of a list of one choice that got the `selected`
/// attribute: the others are not chosen anymore.
pub fn follow_selected(web: &Web, option: NodeRef) {
    let select = select_of(option);
    let Some(select) = select.filter(|node| attribute(*node, name::multiple).is_none()) else {
        return;
    };
    for other in options_of(select) {
        if other != option {
            web.info(other).checked.set(Some(false));
        }
    }
}

/// Selects an option or not, and no other if only one can be.
pub fn set_selected(web: &Web, option: NodeRef, selected: bool) {
    let select = select_of(option);
    if selected
        && let Some(select) = select
        && attribute(select, name::multiple).is_none()
    {
        return choose(web, select, Some(option));
    }
    let info = web.info(option);
    info.checked.set(Some(selected));
    info.is_dirty.set(true);
    if let Some(select) = select {
        web.info(select).is_dirty.set(false);
    }
    option.touch();
    if let Some(select) = select {
        show_chosen(web, select);
    }
}

/// Returns the index of the first selected option.
fn selected_index(select: NodeRef) -> i32 {
    let options = options_of(select);
    let at = if attribute(select, name::multiple).is_some() {
        options.iter().position(|option| is_checked(*option))
    } else {
        chosen_of(select).and_then(|chosen| options.iter().position(|option| *option == chosen))
    };
    at.map_or(-1, |at| at as i32)
}

/// Makes the object `new Option()` returns.
fn new_option(web: &Web, proto: Obj, args: &[Value]) -> Result {
    let document = web.document();
    let option = Node::html(&web.heap, document, name::option);
    let object = web.wrap_with(option, Interface::named("HTMLOptionElement"), proto);
    let text = web.string(args[0]);
    if !text.is_empty() {
        option.append(Node::text(&web.heap, document, text));
    }
    if !args[1].is_undefined() {
        web.set_attribute(option, name::value, &web.string(args[1]));
    }
    if args[2] == Value::TRUE {
        web.set_attribute(option, name::selected, "");
    }
    web.info(option).checked.set(Some(args[3] == Value::TRUE));
    Ok(object.into())
}

/// Returns the options of a list as a collection.
fn options(web: &Web, this: Obj) -> Result {
    web.kept(this, "options", || {
        let interface = Interface::named("HTMLOptionsCollection");
        let filter = Filter::Listed(options_of);
        Ok(elements_as(web, interface, web.node(this), filter))
    })
}

/// Returns the list a collection belongs to.
fn owner(this: Obj) -> NodeRef {
    collection::root_of(this).expect("the list has a root")
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "HTMLSelectElement",
        &[
            call("type", |web, this, _| {
                let is_multiple = attribute(web.node(this), name::multiple).is_some();
                Ok(web.text(if is_multiple {
                    "select-multiple"
                } else {
                    "select-one"
                }))
            }),
            call("options", |web, this, _| options(web, this)),
            both(
                "length",
                |web, this, _| Ok((options_of(web.node(this)).len() as u32).into()),
                |web, this, args| set_length(web, web.node(this), args[0]),
            ),
            call("item", |web, this, args| {
                let index = args[0].as_number().unwrap_or(0.0) as usize;
                let options = options_of(web.node(this));
                Ok(web.wrap_or_null(options.get(index).copied()))
            }),
            call("namedItem", |web, this, args| {
                let wanted = web.string(args[0]);
                let options = options_of(web.node(this));
                let mut fitting = options.into_iter();
                let found =
                    fitting.find(|node| !wanted.is_empty() && collection::has_name(*node, &wanted));
                Ok(web.wrap_or_null(found))
            }),
            call("add", |web, this, args| add(web, web.node(this), args)),
            call("remove", |web, this, args| {
                if args.first().is_none_or(|index| index.is_undefined()) {
                    web.remove(web.node(this));
                } else {
                    remove_at(web, web.node(this), args[0]);
                }
                Ok(Value::UNDEFINED)
            }),
            call("selectedOptions", |web, this, _| {
                web.kept(this, "selectedOptions", || {
                    let filter = Filter::Listed(|select| {
                        let mut options = options_of(select);
                        options.retain(|option| is_selected(*option));
                        options
                    });
                    Ok(collection::elements(web, web.node(this), filter))
                })
            }),
            both(
                "selectedIndex",
                |web, this, _| Ok(Value::int(selected_index(web.node(this)))),
                |web, this, args| {
                    let select = web.node(this);
                    let index = args[0].as_number().unwrap_or(-1.0);
                    let options = options_of(select);
                    let wanted = (index >= 0.0).then(|| options.get(index as usize).copied());
                    choose(web, select, wanted.flatten());
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "value",
                |web, this, _| Ok(web.text(&value_of(web.node(this)))),
                |web, this, args| {
                    let select = web.node(this);
                    let wanted = web.string(args[0]);
                    let mut options = options_of(select).into_iter();
                    let found = options.find(|option| value_of(*option) == wanted);
                    choose(web, select, found);
                    Ok(Value::UNDEFINED)
                },
            ),
        ],
    ),
    (
        "HTMLOptionsCollection",
        &[
            both(
                "length",
                |_, this, _| Ok(collection::count(this).into()),
                |web, this, args| set_length(web, owner(this), args[0]),
            ),
            both(
                "selectedIndex",
                |_, this, _| Ok(Value::int(selected_index(owner(this)))),
                |web, this, args| {
                    let index = args[0].as_number().unwrap_or(-1.0);
                    let options = options_of(owner(this));
                    let wanted = (index >= 0.0).then(|| options.get(index as usize).copied());
                    choose(web, owner(this), wanted.flatten());
                    Ok(Value::UNDEFINED)
                },
            ),
            call("add", |web, this, args| add(web, owner(this), args)),
            call("remove", |web, this, args| {
                remove_at(web, owner(this), args[0]);
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
    (
        "HTMLDataListElement",
        &[call("options", |web, this, _| {
            web.kept(this, "options", || {
                let filter = Filter::Picked(|_, node| node.is_html(name::option));
                Ok(collection::elements(web, web.node(this), filter))
            })
        })],
    ),
    (
        "HTMLOptionElement",
        &[
            call("Option", new_option),
            call("form", |web, this, _| {
                Ok(web.wrap_or_null(select_of(web.node(this)).and_then(owner_of)))
            }),
            call("label", |web, this, _| {
                let node = web.node(this);
                let label = attribute(node, name::label);
                Ok(web.text(&label.unwrap_or_else(|| option_text(node))))
            }),
            both(
                "selected",
                |web, this, _| Ok(is_selected(web.node(this)).into()),
                |web, this, args| {
                    set_selected(web, web.node(this), args[0] == Value::TRUE);
                    Ok(Value::UNDEFINED)
                },
            ),
            call("value", |web, this, _| {
                Ok(web.text(&value_of(web.node(this))))
            }),
            both(
                "text",
                |web, this, _| Ok(web.text(&option_text(web.node(this)))),
                |web, this, args| {
                    crate::node::set_text(web, web.node(this), &web.string(args[0]));
                    Ok(Value::UNDEFINED)
                },
            ),
            call("index", |web, this, _| {
                let node = web.node(this);
                let options = select_of(node).map(options_of).unwrap_or_default();
                let at = options.iter().position(|option| *option == node);
                Ok(Value::int(at.unwrap_or(0) as i32))
            }),
        ],
    ),
    (
        "HTMLFieldSetElement",
        &[
            call("type", |web, _, _| Ok(web.text("fieldset"))),
            call("elements", |web, this, _| {
                web.kept(this, "elements", || {
                    let filter = Filter::Picked(|_, node| {
                        node.kind() == Kind::Element && crate::form::is_listed(node)
                    });
                    let interface = Interface::named("HTMLCollection");
                    Ok(elements_as(web, interface, web.node(this), filter))
                })
            }),
        ],
    ),
    (
        "HTMLLegendElement",
        &[call("form", |web, this, _| {
            let parent = web.node(this).parent();
            let around = parent.filter(|parent| parent.is_html(name::fieldset));
            Ok(web.wrap_or_null(around.and_then(owner_of)))
        })],
    ),
    (
        "HTMLMapElement",
        &[call("areas", |web, this, _| {
            web.kept(this, "areas", || {
                let filter = Filter::Picked(|_, node| node.is_html(name::area));
                Ok(collection::elements(web, web.node(this), filter))
            })
        })],
    ),
];
