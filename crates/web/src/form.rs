//! Forms and their controls.

use crate::bind::{Class, both, call};
use crate::collection::{self, Filter, elements_as};
use crate::confines::Confines;
use crate::custom::{Callback, CustomState};
use crate::event::{self, flag};
use crate::exotic::Rules;
use crate::fetching::Request;
use crate::idl::Interface;
use crate::info::info;
use crate::navigation::{How, Opening};
use crate::node::root;
use crate::voyage::Errand;
use crate::web::Web;
use dom::{Atom, Kind, NodeRef, Tree, name};
use encoding::Encoding;
use gc::{AnyGc, Gc};
use js::object::Obj;
use js::value::{Result, Value};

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
        || is_face(node)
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
    if let Some(form) = info(node).and_then(|info| info.parsed_form.get()) {
        return Some(form);
    }
    node.ancestors().find(|node| node.is_html(name::form))
}

/// Reports whether an element is a custom one that takes part in forms.
pub fn is_face(node: NodeRef) -> bool {
    info(node).is_some_and(|info| {
        info.custom.get() == CustomState::Custom
            && info
                .definition
                .get()
                .is_some_and(|definition| definition.is_form)
    })
}

/// Reports whether a form-associated custom element is disabled, by itself or
/// by a group around it.
pub fn is_face_disabled(node: NodeRef) -> bool {
    let has = |node: NodeRef| {
        node.as_element()
            .is_some_and(|element| element.has_attribute(name::disabled))
    };
    if has(node) {
        return true;
    }
    let mut below = node;
    for ancestor in node.ancestors() {
        if ancestor.is_html(name::fieldset) && has(ancestor) {
            let legend = ancestor
                .children()
                .find(|child| child.is_html(name::legend));
            if legend != Some(below) {
                return true;
            }
        }
        below = ancestor;
    }
    false
}

/// Reports whether a control of either kind is disabled.
pub fn is_disabled(node: NodeRef) -> bool {
    css::is_disabled(node) || is_face(node) && is_face_disabled(node)
}

impl Web {
    /// Follows a form-associated custom element that was just made, telling it
    /// of the form it has and whether it is disabled.
    pub fn watch_face(&self, node: NodeRef) {
        self.roots.faces.borrow_mut().push(node);
        self.settle_face(node);
    }

    /// Tells all form-associated custom elements whose form or disabledness
    /// changed.
    pub fn settle_faces(&self) {
        let count = self.roots.faces.borrow().len();
        for at in 0..count {
            let node = self.roots.faces.borrow()[at];
            self.settle_face(node);
        }
    }

    /// Tells one form-associated custom element what changed for it.
    fn settle_face(&self, node: NodeRef) {
        if !is_face(node) {
            return;
        }
        let own = self.info(node);
        let form = owner_of(node);
        if own.face_form.replace(form) != form {
            let told = [self.wrap_or_null(form)];
            self.tell_custom(node, Callback::FormAssociated, &told);
            node.touch();
        }
        let is_disabled = is_face_disabled(node);
        if own.face_disabled.replace(is_disabled) != is_disabled {
            self.tell_custom(node, Callback::FormDisabled, &[is_disabled.into()]);
            node.touch();
        }
    }
}

/// Notes which forms the parser gave controls that are not inside of them.
pub fn note_owners(web: &Web, owned: Vec<(NodeRef, NodeRef)>) {
    for (control, form) in owned {
        if root(control) == root(form) {
            web.has_parsed_owners.set(true);
            web.info(control).parsed_form.set(Some(form));
            web.info(form).parsed_controls.borrow_mut().push(control);
        }
    }
}

/// Takes the controls the parser gave forms from them if a node that was moved
/// out of a tree is what kept them together.
pub fn leave_owners(moved: NodeRef) {
    let part = |control: NodeRef, form: NodeRef| {
        if root(control) != root(form) {
            info(control).inspect(|own| own.parsed_form.set(None));
        }
    };
    for node in std::iter::once(moved).chain(moved.descendants()) {
        let Some(own) = info(node) else { continue };
        if let Some(form) = own.parsed_form.get() {
            part(node, form);
        }
        own.parsed_controls.borrow_mut().retain(|control| {
            let is_ours = |control: NodeRef| {
                info(control).and_then(|own| own.parsed_form.get()) == Some(node)
            };
            if is_ours(*control) {
                part(*control, node);
            }
            is_ours(*control)
        });
    }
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
            _ if node.parent().is_some_and(|it| it.is_html(name::select)) => "button",
            _ => "submit",
        }
        .to_owned();
    }
    input_type(value)
}

/// Returns the type of an `input` whose attribute has a value in lower case.
pub fn input_type(value: Option<String>) -> String {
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

/// Unchecks the other buttons of a group a button came to that is checked.
pub fn settle_radio(web: &Web, node: NodeRef) {
    if !node.is_html(name::input) || control_type(node) != "radio" || !is_checked(node) {
        return;
    }
    if !crate::node::is_connected(node) && owner_of(node).is_none() {
        return;
    }
    for other in group(node) {
        if is_checked(other) {
            web.info(other).checked.set(Some(false));
            other.touch();
        }
    }
}

/// Settles what is checked in the groups of buttons and lists that nodes came
/// to, which are in the order of the tree: the last one stays.
pub fn settle_checked(web: &Web, nodes: &[NodeRef]) {
    for node in nodes.iter().rev() {
        if !node.is_html(name::option) {
            settle_radio(web, *node);
        } else if is_checked(*node) {
            crate::select::follow_selected(web, *node);
        }
    }
}

/// Settles the groups of buttons and the lists that nodes were inserted into
/// which are in no document.
pub fn settle_inserted(web: &Web, parent: NodeRef, nodes: &[NodeRef]) {
    let mut around = std::iter::once(parent).chain(parent.ancestors());
    if !around.any(|node| node.is_html(name::form) || node.is_html(name::select)) {
        return;
    }
    let all = nodes.iter().flat_map(|node| {
        let inside = node.descendants();
        std::iter::once(*node).chain(inside)
    });
    settle_checked(web, &all.collect::<Vec<_>>());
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

/// Returns the button that sends a form when no other is pressed.
pub fn default_button(form: NodeRef) -> Option<NodeRef> {
    controls(form).into_iter().find(|node| {
        (node.is_html(name::button) || node.is_html(name::input))
            && matches!(control_type(*node).as_str(), "submit" | "image")
    })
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
        let chosen = if attribute(node, name::multiple).is_some() {
            let mut options = crate::select::options_of(node).into_iter();
            options.find(|option| is_checked(*option))
        } else {
            crate::select::chosen_of(node)
        };
        return chosen.map(value_of).unwrap_or_default();
    }
    attribute(node, name::value).unwrap_or_default()
}

/// Reports whether an option is selected, also because no other is.
pub fn is_selected(option: NodeRef) -> bool {
    let select = crate::select::select_of(option);
    match select.filter(|node| attribute(*node, name::multiple).is_none()) {
        Some(select) => crate::select::chosen_of(select) == Some(option),
        None => is_checked(option),
    }
}

/// Sends a form, after asking its controls and listeners whether that is fine.
pub fn submit(web: &Web, form: NodeRef, button: Option<NodeRef>) {
    if !crate::node::is_connected(form) || web.info(form).is_asking.replace(true) {
        return;
    }
    let realm = web.realm_for(form);
    web.in_realm(realm, || {
        let is_careless = attribute(form, name::novalidate).is_some()
            || button.is_some_and(|button| attribute(button, name::formnovalidate).is_some());
        let is_fine = (is_careless || crate::control::ask_form(web, form)) && {
            let submitter = web.wrap_or_null(button);
            let interface = Interface::named("SubmitEvent");
            let flags = flag::BUBBLES | flag::CANCELABLE;
            let fields = [("submitter", submitter)];
            let made = event::new_event(web, interface, "submit", flags, &fields);
            event::dispatch_to(web, event::Target::Node(form), made, None)
        };
        web.info(form).is_asking.set(false);
        if is_fine {
            web.send_form(form, button);
        }
    });
}

/// Sends a form for a program, which may name the button.
fn request_submit(web: &Web, this: Obj, args: &[Value]) -> Result {
    let (form, button) = (web.node(this), web.as_node(args[0]));
    if let Some(button) = button {
        let is_button = (button.is_html(name::button) || button.is_html(name::input))
            && matches!(control_type(button).as_str(), "submit" | "image");
        if !is_button {
            let message = "The specified element is not a submit button.";
            return Err(web.fail(js::vm::ErrorKind::Type, message));
        }
        if owner_of(button) != Some(form) {
            let message = "The specified element is not owned by this form element.";
            return Err(web.fail_dom("NotFoundError", message));
        }
    }
    submit(web, form, button);
    Ok(Value::UNDEFINED)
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
        if node.is_html(name::output)
            && let Some(value) = info(node).and_then(|info| info.value.borrow_mut().take())
        {
            crate::node::set_text(web, node, &value);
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
                crate::front::close_dialog(self, dialog, value, button);
            }
            return;
        }
        let action = read(name::action, name::formaction).unwrap_or_default();
        let Some(mut url) = self.resolve_url(form.owner(), &action) else {
            return;
        };
        let target = read(name::target, name::formtarget);
        let target = target.unwrap_or_else(|| self.base_target(form.owner()));
        let target = crate::navigation::clean_target(target);
        let Some(from) = self.global_for(form.owner()) else {
            return;
        };
        if !self.is_free(form.owner(), Confines::FORMS, "form submission") {
            return;
        }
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
            self.queue_form((form, button), target, request, how, None);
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
        self.queue_form((form, button), target, request, how, Some(data));
    }

    /// Sends a form in a task, unless it is sent again before. The sender is the
    /// form with the button that sends it, and `data` is what goes into the
    /// body.
    fn queue_form(
        &self,
        sender: (NodeRef, Option<NodeRef>),
        target: String,
        request: Request,
        how: Opening,
        data: Option<Obj>,
    ) {
        let (form, button) = sender;
        let own = self.info(form);
        let number = own.sending.get() + 1;
        own.sending.set(number);
        let is_over = crate::document::info(form.owner()).is_some_and(|info| info.is_over.get());
        let step = if is_over { How::Push } else { How::Replace };
        let (is_sent, is_button) = (data.is_some(), button.is_some());
        let held = [Some(form.erase()), data.map(|data| data.erase())];
        let held = held
            .into_iter()
            .chain([button.map(|button| button.erase())]);
        self.queue_task(held.flatten().collect(), move |web, held| {
            let node = |cell: AnyGc| -> NodeRef { unsafe { Gc::from_ptr(cell.as_ptr().cast()) } };
            let form = node(held[0]);
            let data = is_sent.then(|| -> Obj { unsafe { Gc::from_ptr(held[1].as_ptr().cast()) } });
            let source = is_button.then(|| node(held[held.len() - 1]));
            if web.info(form).sending.get() == number
                && let Some(from) = web.global_for(form.owner())
            {
                let errand = Errand {
                    source: Some(source.unwrap_or(form)),
                    form: data,
                    ..Errand::default()
                };
                let step = match web.find_window(from, &target) {
                    Some(there) if there == from => step,
                    _ => How::Push,
                };
                web.open_window(from, &target, Some(request), how, step, errand);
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
            let filter = Filter::ListedNamed(listed, Atom::new(wanted));
            let interface = Interface::named("RadioNodeList");
            Some(elements_as(web, interface, root, filter).into())
        }
    }
}

/// Returns the elements a form shows by index and name.
fn shown(object: Obj, web: &Web) -> Vec<NodeRef> {
    listed(web.node(object))
}

/// Returns the elements of a form that go by a name.
fn form_named(web: &Web, object: Obj, wanted: &str) -> Option<Value> {
    if wanted.is_empty() {
        return None;
    }
    let form = web.node(object);
    let mut nodes = shown(object, web);
    nodes.retain(|node| collection::has_name(*node, wanted));
    let are_images = nodes.is_empty();
    if are_images {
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
            let filter = if are_images {
                Filter::Goes(collection::has_name, Atom::new(wanted))
            } else {
                Filter::ListedNamed(listed, Atom::new(wanted))
            };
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
                    Ok(elements_as(web, interface, form, Filter::Listed(listed)))
                })
            }),
            call("length", |web, this, _| {
                Ok((listed(web.node(this)).len() as u32).into())
            }),
            call("submit", |web, this, _| {
                web.send_form(web.node(this), None);
                Ok(Value::UNDEFINED)
            }),
            call("requestSubmit", request_submit),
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

/// Returns the elements a form lists.
fn listed(form: NodeRef) -> Vec<NodeRef> {
    let mut nodes = controls(form);
    nodes.retain(|node| is_control_of(form, *node));
    nodes
}

/// Reports whether a node is an element that belongs to a form.
pub fn is_control_of(form: NodeRef, node: NodeRef) -> bool {
    node.kind() == Kind::Element
        && is_listed(node)
        && !(node.is_html(name::input) && control_type(node) == "image")
        && owner_of(node) == Some(form)
}
