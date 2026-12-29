//! Forms and their controls.

use crate::bind::{Class, both, call};
use crate::collection::{self, Filter, elements_as};
use crate::event::{self, flag};
use crate::exotic::Rules;
use crate::fetching::Request;
use crate::idl::Interface;
use crate::info::info;
use crate::navigation::{How, Opening};
use crate::node::root;
use crate::web::Web;
use dom::{Atom, Kind, NodeRef, Tree, name};
use encoding::Encoding;
use gc::Gc;
use js::object::Obj;
use js::value::Value;

/// Returns the text directly inside of an element.
pub fn own_text(node: NodeRef) -> String {
    let mut out = String::new();
    for child in node.children() {
        if let Some(text) = child.as_text() {
            out.push_str(&text);
        }
    }
    out
}

/// Returns an attribute of an element.
pub fn attribute(node: NodeRef, local: Atom) -> Option<String> {
    Some(node.as_element()?.attribute(local)?.to_string())
}

/// Reports whether an element takes part in forms.
pub fn is_listed(node: NodeRef) -> bool {
    [
        name::button,
        name::fieldset,
        name::input,
        name::object,
        name::output,
        name::select,
        name::textarea,
    ]
    .iter()
    .any(|local| node.is_html(*local))
        || info(node)
            .and_then(|info| info.definition.get())
            .is_some_and(|definition| definition.is_form)
}

/// Returns the form a control belongs to.
pub fn owner_of(node: NodeRef) -> Option<NodeRef> {
    if !is_listed(node) && !node.is_html(name::img) {
        return None;
    }
    if is_listed(node)
        && crate::node::is_connected(node)
        && let Some(id) = attribute(node, name::form)
    {
        let found = crate::text::by_id(root(node), &id);
        return found.filter(|found| found.is_html(name::form));
    }
    node.ancestors().find(|node| node.is_html(name::form))
}

/// Returns the type of a control in lower case.
pub fn control_type(node: NodeRef) -> String {
    let value = attribute(node, name::type_).map(|value| value.to_ascii_lowercase());
    if node.is_html(name::button) {
        let commands = ["command", "commandfor"]
            .iter()
            .any(|local| attribute(node, dom::Atom::new(local)).is_some());
        return match value.as_deref() {
            Some("reset") => "reset",
            Some("button") => "button",
            Some("submit") => "submit",
            _ if commands => "button",
            _ => "submit",
        }
        .to_owned();
    }
    const KNOWN: [&str; 22] = [
        "hidden",
        "text",
        "search",
        "tel",
        "url",
        "email",
        "password",
        "date",
        "month",
        "week",
        "time",
        "datetime-local",
        "number",
        "range",
        "color",
        "checkbox",
        "radio",
        "file",
        "submit",
        "image",
        "reset",
        "button",
    ];
    let found = value.filter(|value| KNOWN.contains(&value.as_str()));
    found.unwrap_or_else(|| "text".to_owned())
}

/// Reports whether a box is checked or an option selected.
pub fn is_checked(node: NodeRef) -> bool {
    if let Some(known) = info(node).and_then(|info| info.checked.get()) {
        return known;
    }
    let local = if node.is_html(name::option) {
        name::selected
    } else {
        name::checked
    };
    node.as_element()
        .is_some_and(|element| element.has_attribute(local))
}

/// Returns the other buttons of a group.
fn group(node: NodeRef) -> Vec<NodeRef> {
    let Some(wanted) = attribute(node, name::name).filter(|name| !name.is_empty()) else {
        return Vec::new();
    };
    let form = owner_of(node);
    root(node)
        .descendants()
        .filter(|other| {
            *other != node
                && other.is_html(name::input)
                && control_type(*other) == "radio"
                && attribute(*other, name::name).as_deref() == Some(&wanted)
                && owner_of(*other) == form
        })
        .collect()
}

/// Reports whether a button of a group must be checked.
pub fn is_group_required(node: NodeRef) -> bool {
    let mut others = group(node).into_iter();
    others.any(|node| attribute(node, name::required).is_some())
}

/// Returns the button that is checked in a group.
pub fn checked_in_group(node: NodeRef) -> Option<NodeRef> {
    group(node).into_iter().find(|node| is_checked(*node))
}

/// Checks or unchecks a box.
pub fn set_checked(web: &Web, node: NodeRef, checked: bool) {
    let info = web.info(node);
    info.checked.set(Some(checked));
    info.is_dirty.set(true);
    if checked && control_type(node) == "radio" {
        for other in group(node) {
            if is_checked(other) {
                web.info(other).checked.set(Some(false));
            }
        }
    }
    node.touch();
}

/// Returns the control a label is for.
pub fn labeled(label: NodeRef) -> Option<NodeRef> {
    let is_labelable = |node: &NodeRef| {
        let known = [
            name::button,
            name::meter,
            name::output,
            name::progress,
            name::select,
            name::textarea,
        ];
        known.iter().any(|local| node.is_html(*local))
            || (node.is_html(name::input) && control_type(*node) != "hidden")
            || info(*node)
                .and_then(|info| info.definition.get())
                .is_some_and(|definition| definition.is_form)
    };
    match attribute(label, name::for_) {
        Some(id) => crate::text::by_id(root(label), &id).filter(is_labelable),
        None => label.descendants().find(is_labelable),
    }
}

/// Returns the controls of a form.
pub fn controls(form: NodeRef) -> Vec<NodeRef> {
    root(form)
        .descendants()
        .filter(|node| is_listed(*node) && owner_of(*node) == Some(form))
        .collect()
}

/// Returns the value of a control.
pub fn value_of(node: NodeRef) -> String {
    if node.is_html(name::input) {
        return crate::control::input_value(node);
    }
    if node.is_html(name::textarea) {
        return crate::control::area_value(node);
    }
    if let Some(value) = info(node).and_then(|info| info.value.borrow().clone()) {
        return value;
    }
    if node.is_html(name::option) {
        return attribute(node, name::value).unwrap_or_else(|| crate::select::option_text(node));
    }
    if node.is_html(name::select) {
        let chosen = node
            .descendants()
            .find(|node| node.is_html(name::option) && is_selected(*node));
        return chosen.map(value_of).unwrap_or_default();
    }
    attribute(node, name::value).unwrap_or_default()
}

/// Reports whether an option is selected, also because no other is.
pub fn is_selected(option: NodeRef) -> bool {
    if is_checked(option) {
        let select = option.ancestors().find(|node| node.is_html(name::select));
        let Some(select) = select.filter(|node| attribute(*node, name::multiple).is_none()) else {
            return true;
        };
        let mut options = select
            .descendants()
            .filter(|node| node.is_html(name::option));
        return options.rfind_checked() == Some(option);
    }
    let Some(select) = option.ancestors().find(|node| node.is_html(name::select)) else {
        return false;
    };
    if info(select).is_some_and(|info| info.is_dirty.get()) {
        return false;
    }
    let size = attribute(select, name::size).and_then(|size| crate::reflect::parse_integer(&size));
    if attribute(select, name::multiple).is_some() || size.unwrap_or(1) > 1 {
        return false;
    }
    let options = select
        .descendants()
        .filter(|node| node.is_html(name::option));
    let options: Vec<NodeRef> = options.collect();
    !options.iter().any(|node| is_checked(*node))
        && options.iter().find(|node| !css::is_disabled(**node)) == Some(&option)
}

/// Finds the last option that is checked.
trait LastChecked {
    /// Returns it.
    fn rfind_checked(&mut self) -> Option<NodeRef>;
}

impl<I: Iterator<Item = NodeRef>> LastChecked for I {
    fn rfind_checked(&mut self) -> Option<NodeRef> {
        self.filter(|node| is_checked(*node)).last()
    }
}

/// Sends a form, after asking whether that is fine.
pub fn submit(web: &Web, form: NodeRef, button: Option<NodeRef>) {
    let realm = web.realm_for(form);
    web.in_realm(realm, || {
        let submitter = web.wrap_or_null(button);
        let interface = Interface::named("SubmitEvent");
        let flags = flag::BUBBLES | flag::CANCELABLE;
        let made = event::new_event(web, interface, "submit", flags, &[("submitter", submitter)]);
        if event::dispatch_to(web, event::Target::Node(form), made, None) {
            web.send_form(form, button);
        }
    });
}

/// Brings the controls of a form back to how they were.
pub fn reset(web: &Web, form: NodeRef) {
    if !event::fire_at(web, form, "reset", flag::BUBBLES | flag::CANCELABLE) {
        return;
    }
    for node in controls(form) {
        let clear = |node: NodeRef| {
            if let Some(info) = info(node) {
                info.value.borrow_mut().take();
                info.checked.set(None);
                info.is_dirty.set(false);
            }
        };
        clear(node);
        if node.is_html(name::select) {
            node.descendants()
                .filter(|node| node.is_html(name::option))
                .for_each(clear);
        }
        web.tell_custom(node, crate::custom::Callback::FormReset, &[]);
    }
    form.touch();
}

/// Returns the encoding a form is sent in.
fn encoding_of(web: &Web, form: NodeRef) -> Encoding {
    let wanted = attribute(form, name::accept_charset).unwrap_or_default();
    let known = wanted
        .split_ascii_whitespace()
        .find_map(Encoding::for_label);
    known.map_or_else(|| web.encoding_in(form.owner()), Encoding::output)
}

impl Web {
    /// Sends what is in a form.
    fn send_form(&self, form: NodeRef, button: Option<NodeRef>) {
        let charset = encoding_of(self, form);
        let Some(data) = self.collect_form(form, button, charset) else {
            return;
        };
        if !crate::node::is_connected(form) {
            return;
        }
        let read = |local: Atom, own: Atom| {
            let by_button = button.and_then(|button| attribute(button, own));
            by_button.or_else(|| attribute(form, local))
        };
        let method = read(name::method, name::formmethod).unwrap_or_default();
        if method.eq_ignore_ascii_case("dialog") {
            let mut outer = form.ancestors();
            let dialog = outer.find(|node| node.is_html(name::dialog));
            if let Some(dialog) = dialog.filter(|node| attribute(*node, name::open).is_some()) {
                let value = button.and_then(|button| attribute(button, name::value));
                crate::html::close_dialog(self, dialog, value);
            }
            return;
        }
        let action = read(name::action, name::formaction).unwrap_or_default();
        let Some(mut url) = self.resolve_url(form.owner(), &action) else {
            return;
        };
        let target = read(name::target, name::formtarget);
        let target = target.unwrap_or_else(|| self.base_target(form.owner()));
        let Some(from) = self.global_for(form.owner()) else {
            return;
        };
        let rel = attribute(form, name::rel).unwrap_or_default();
        let has = |word: &str| {
            let mut words = rel.split_ascii_whitespace();
            words.any(|known| known.eq_ignore_ascii_case(word))
        };
        let is_quiet = has("noreferrer");
        let is_new = target.eq_ignore_ascii_case("_blank");
        let how = Opening {
            is_apart: is_quiet || has("noopener") || is_new && !has("opener"),
            is_quiet,
            is_popup: false,
            bounds: [0; 4],
            is_users: false,
        };
        let entries = crate::formdata::entries_of(&data).expect("it was just made");
        let entries = entries.borrow();
        let encoding = read(name::enctype, name::formenctype).unwrap_or_default();
        let pairs = crate::formdata::flatten(&entries);
        let query = || {
            let pairs = pairs.iter();
            let pairs = pairs.map(|(name, value)| (name.as_str(), value.as_str()));
            url::serialize_form(pairs, charset)
        };
        if !method.eq_ignore_ascii_case("post") {
            if url.scheme() != "javascript" {
                url.set_raw_query(Some(query()));
            }
            let request = self.request_for(from, url, is_quiet);
            self.queue_form(form, target, request, how);
            return;
        }
        let (kind, body) = if encoding.eq_ignore_ascii_case("multipart/form-data") {
            let boundary = crate::formdata::new_boundary();
            let body = crate::formdata::write_multipart(&entries, &boundary, charset);
            (format!("multipart/form-data; boundary={boundary}"), body)
        } else if encoding.eq_ignore_ascii_case("text/plain") {
            let lines = pairs.iter();
            let lines = lines.map(|(name, value)| format!("{name}={value}\r\n"));
            (
                "text/plain".to_owned(),
                crate::formdata::write_text(&lines.collect::<String>(), charset),
            )
        } else {
            let kind = "application/x-www-form-urlencoded".to_owned();
            (kind, query().into_bytes())
        };
        let mut request = self.request_for(from, url, is_quiet);
        request.method = "POST".to_owned();
        request.headers.push(("Content-Type".to_owned(), kind));
        request.body = Some(body);
        self.queue_form(form, target, request, how);
    }

    /// Sends a form in a task, unless it is sent again before.
    fn queue_form(&self, form: NodeRef, target: String, request: Request, how: Opening) {
        let own = self.info(form);
        let number = own.sending.get() + 1;
        own.sending.set(number);
        let is_over = crate::document::info(form.owner()).is_some_and(|info| info.is_over.get());
        let step = if is_over { How::Push } else { How::Replace };
        self.queue_task(vec![form.erase()], move |web, held| {
            let form: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            if web.info(form).sending.get() == number
                && let Some(from) = web.global_for(form.owner())
            {
                web.open_window(from, &target, Some(request), how, step);
            }
        });
    }
}

/// Returns the control or controls of a form that go by a name.
pub fn named_controls(web: &Web, object: Obj, wanted: &str) -> Option<Value> {
    if wanted.is_empty() {
        return None;
    }
    let nodes: Vec<NodeRef> = collection::nodes_of(object)
        .into_iter()
        .filter(|node| collection::has_name(*node, wanted))
        .collect();
    match nodes[..] {
        [] => None,
        [one] => Some(web.wrap(one)),
        _ => {
            let root = collection::root_of(object)?;
            let filter = Filter::Goes(collection::has_name, Atom::new(wanted));
            let interface = Interface::named("RadioNodeList");
            Some(elements_as(web, interface, root, filter).into())
        }
    }
}

/// Returns the elements a form shows by index and name.
fn shown(object: Obj, web: &Web) -> Vec<NodeRef> {
    let form = web.node(object);
    let mut nodes = controls(form);
    nodes.retain(|node| is_control_of(form, *node));
    nodes
}

/// Returns the elements of a form that go by a name.
fn form_named(web: &Web, object: Obj, wanted: &str) -> Option<Value> {
    if wanted.is_empty() {
        return None;
    }
    let form = web.node(object);
    let mut nodes = shown(object, web);
    nodes.retain(|node| collection::has_name(*node, wanted));
    if nodes.is_empty() {
        let images = root(form).descendants();
        nodes = images
            .filter(|node| node.is_html(name::img) && owner_of(*node) == Some(form))
            .filter(|node| collection::has_name(*node, wanted))
            .collect();
    }
    match nodes[..] {
        [] => None,
        [one] => Some(web.wrap(one)),
        _ => {
            let filter = Filter::Goes(collection::has_name, Atom::new(wanted));
            let interface = Interface::named("RadioNodeList");
            Some(elements_as(web, interface, form, filter).into())
        }
    }
}

/// The properties of a `form` element.
pub static RULES: Rules = Rules {
    item: Some(|web, object, index| {
        let nodes = shown(object, web);
        nodes.get(index as usize).map(|node| web.wrap(*node))
    }),
    count: Some(|web, object| shown(object, web).len() as u32),
    named: Some(form_named),
    names: Some(|web, object| collection::names_of(&shown(object, web))),
    ..Rules::NONE
};

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "HTMLElement",
        &[call("click", |web, this, _| {
            let node = web.node(this);
            if !(is_listed(node) && css::is_disabled(node)) {
                crate::activation::click(web, node);
            }
            Ok(Value::UNDEFINED)
        })],
    ),
    (
        "HTMLInputElement",
        &[
            both(
                "checked",
                |web, this, _| Ok(is_checked(web.node(this)).into()),
                |web, this, args| {
                    set_checked(web, web.node(this), args[0] == Value::TRUE);
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "indeterminate",
                |web, this, _| {
                    let known = info(web.node(this)).is_some_and(|info| info.indeterminate.get());
                    Ok(known.into())
                },
                |web, this, args| {
                    let node = web.node(this);
                    web.info(node).indeterminate.set(args[0] == Value::TRUE);
                    node.touch();
                    Ok(Value::UNDEFINED)
                },
            ),
        ],
    ),
    (
        "HTMLFormElement",
        &[
            call("elements", |web, this, _| {
                web.kept(this, "elements", || {
                    let interface = Interface::named("HTMLFormControlsCollection");
                    let form = web.node(this);
                    Ok(elements_as(
                        web,
                        interface,
                        form,
                        Filter::Picked(is_control_of),
                    ))
                })
            }),
            call("length", |web, this, _| {
                Ok((controls(web.node(this)).len() as u32).into())
            }),
            call("submit", |web, this, _| {
                web.send_form(web.node(this), None);
                Ok(Value::UNDEFINED)
            }),
            call("requestSubmit", |web, this, args| {
                submit(web, web.node(this), web.as_node(args[0]));
                Ok(Value::UNDEFINED)
            }),
            call("reset", |web, this, _| {
                reset(web, web.node(this));
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
    (
        "HTMLButtonElement HTMLInputElement HTMLSelectElement HTMLTextAreaElement \
         HTMLFieldSetElement HTMLOutputElement HTMLObjectElement",
        &[call("form", |web, this, _| {
            Ok(web.wrap_or_null(owner_of(web.node(this))))
        })],
    ),
    (
        "HTMLLabelElement",
        &[call("control", |web, this, _| {
            Ok(web.wrap_or_null(labeled(web.node(this))))
        })],
    ),
];

/// Reports whether a node is an element that belongs to a form.
pub fn is_control_of(form: NodeRef, node: NodeRef) -> bool {
    node.kind() == Kind::Element
        && is_listed(node)
        && !(node.is_html(name::input) && control_type(node) == "image")
        && owner_of(node) == Some(form)
}
