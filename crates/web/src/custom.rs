//! Custom elements.

use crate::bind::{Class, NEW, call, proto_for_new};
use crate::idl::Interface;
use crate::info::info;
use crate::node::{interface_for_name, is_connected, with_shadows};
use crate::web::Web;
use dom::{Atom, Mode, Namespace, Node, NodeRef};
use gc::{Gc, List, Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::{Args, ErrorKind, Vm};
use std::cell::{Cell, RefCell};

/// How far a custom element is.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum CustomState {
    /// It is none, or nobody asked yet.
    #[default]
    None,
    /// Its constructor failed.
    Failed,
    /// It is one.
    Custom,
}

/// The number of functions a class can have.
const CALLBACKS: usize = 9;
/// Their names.
const NAMES: [&str; CALLBACKS] = [
    "connectedCallback",
    "disconnectedCallback",
    "adoptedCallback",
    "attributeChangedCallback",
    "connectedMoveCallback",
    "formAssociatedCallback",
    "formResetCallback",
    "formDisabledCallback",
    "formStateRestoreCallback",
];

/// The functions of a class, by their place in [`NAMES`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(usize)]
pub enum Callback {
    /// It came into a document.
    Connected,
    /// It left the document.
    Disconnected,
    /// It went to another document.
    Adopted,
    /// An attribute changed.
    Attribute,
    /// It moved within the document.
    Moved,
    /// Its form changed.
    FormAssociated,
    /// Its form was reset.
    FormReset,
    /// It was disabled or enabled.
    FormDisabled,
}

/// What a name was defined as.
pub struct Definition {
    /// The name.
    pub name: Atom,
    /// The name of the elements it is used for.
    pub local: Atom,
    /// The class.
    pub constructor: Value,
    /// Its functions.
    callbacks: [Value; CALLBACKS],
    /// The attributes it wants to know about.
    observed: Vec<Atom>,
    /// Whether it takes part in forms.
    pub is_form: bool,
    /// Whether it refuses a shadow root.
    pub no_shadow: bool,
    /// Whether it refuses internals.
    pub no_internals: bool,
    /// Elements being upgraded; nothing for those already constructed.
    stack: RefCell<Vec<Option<NodeRef>>>,
}

unsafe impl Trace for Definition {
    fn trace(&self, marker: &mut Marker) {
        self.constructor.trace(marker);
        self.callbacks.iter().for_each(|value| value.trace(marker));
        self.stack.borrow().trace(marker);
    }
}

/// Something a custom element is told.
pub enum Reaction {
    /// It becomes one.
    Upgrade(Gc<Definition>),
    /// One of its functions is called.
    Call(Value, Vec<Value>),
}

unsafe impl Trace for Reaction {
    fn trace(&self, marker: &mut Marker) {
        match self {
            Reaction::Upgrade(definition) => definition.trace(marker),
            Reaction::Call(function, list) => {
                function.trace(marker);
                list.trace(marker);
            }
        }
    }
}

/// The definitions of a window.
#[derive(Default)]
pub struct Registry {
    /// What was defined.
    definitions: RefCell<Vec<Gc<Definition>>>,
    /// Promises for names not defined yet.
    waiting: RefCell<Vec<(Atom, Obj)>>,
    /// Whether something is being defined.
    is_defining: Cell<bool>,
}

unsafe impl Trace for Registry {
    fn trace(&self, marker: &mut Marker) {
        self.definitions.borrow().trace(marker);
        for (_, promise) in &*self.waiting.borrow() {
            promise.trace(marker);
        }
    }
}

/// Reports whether a name can be that of a custom element.
pub fn is_valid_name(name: &str) -> bool {
    const TAKEN: [&str; 8] = [
        "annotation-xml",
        "color-profile",
        "font-face",
        "font-face-src",
        "font-face-uri",
        "font-face-format",
        "font-face-name",
        "missing-glyph",
    ];
    let mut bytes = name.bytes();
    bytes.next().is_some_and(|byte| byte.is_ascii_lowercase())
        && name.contains('-')
        && !name
            .bytes()
            .any(|byte| byte.is_ascii_uppercase() || b"\0\t\n\x0c\r />".contains(&byte))
        && !TAKEN.contains(&name)
}

impl Web {
    /// Runs a function and then the reactions of custom elements it caused.
    pub fn with_reactions<R>(&self, body: impl FnOnce() -> R) -> R {
        self.roots.reactions.borrow_mut().push(Vec::new());
        let result = body();
        let queue = self.roots.reactions.borrow_mut().pop().unwrap_or_default();
        if !queue.is_empty() {
            let before = self.state.exception.get();
            self.run_reactions(queue);
            self.state.exception.set(before);
        }
        result
    }

    /// Runs the reactions of elements.
    fn run_reactions(&self, queue: Vec<NodeRef>) {
        let queue = List::from_vec(&self.heap, queue);
        for node in queue.iter() {
            let info = self.info(*node);
            loop {
                let Some(reaction) = info.reactions.borrow_mut().pop_front() else {
                    break;
                };
                match reaction {
                    Reaction::Upgrade(definition) => {
                        if let Err(error) = self.upgrade(*node, definition) {
                            let _ = error;
                            let thrown = self.take_exception();
                            crate::error::report(self, thrown);
                        }
                    }
                    Reaction::Call(function, list) => {
                        let list = List::from_vec(&self.heap, list);
                        self.invoke(function, self.wrap(*node), &list);
                    }
                }
            }
        }
    }

    /// Runs the reactions of an element soon: after the function of the
    /// platform that is running, or in a microtask.
    fn react_soon(&self, node: NodeRef) {
        if let Some(queue) = self.roots.reactions.borrow_mut().last_mut() {
            queue.push(node);
            return;
        }
        let mut late = self.roots.late_reactions.borrow_mut();
        late.push(node);
        if late.len() == 1 {
            drop(late);
            self.queue_microtask(
                |vm, _| {
                    let web = Web::of(vm);
                    let queue = web.roots.late_reactions.take();
                    web.run_reactions(queue);
                    Ok(Value::UNDEFINED)
                },
                Vec::new(),
            );
        }
    }

    /// Tells a custom element something, if it wants to know.
    pub fn tell_custom(&self, node: NodeRef, callback: Callback, list: &[Value]) {
        let Some(info) = info(node) else { return };
        if info.custom.get() != CustomState::Custom {
            return;
        }
        let Some(definition) = info.definition.get() else {
            return;
        };
        let mut function = definition.callbacks[callback as usize];
        if callback == Callback::Moved && function.is_undefined() {
            for step in [Callback::Disconnected, Callback::Connected] {
                self.tell_custom(node, step, &[]);
            }
            return;
        }
        if function.is_undefined() {
            return;
        }
        if callback == Callback::Attribute {
            let name = Atom::new(&self.string(list[0]));
            if !definition.observed.contains(&name) {
                function = Value::UNDEFINED;
            }
        }
        if function.is_undefined() {
            return;
        }
        info.reactions
            .borrow_mut()
            .push_back(Reaction::Call(function, list.to_vec()));
        self.react_soon(node);
    }

    /// Makes an element a custom one soon if its name is defined.
    pub fn try_upgrade(&self, node: NodeRef) {
        let Some(element) = node.as_element() else {
            return;
        };
        let known = info(node);
        let is = known.map_or(Atom::EMPTY, |info| info.is.get());
        if is.is_empty() && !element.local.as_str().contains('-') {
            return;
        }
        if known.is_some_and(|info| info.custom.get() != CustomState::None)
            || element.namespace != Namespace::Html
        {
            return;
        }
        let Some(definition) = self.find_definition(node.owner(), element.local, is) else {
            return;
        };
        let info = self.info(node);
        let is_queued = info
            .reactions
            .borrow()
            .iter()
            .any(|reaction| matches!(reaction, Reaction::Upgrade(_)));
        if !is_queued {
            info.reactions
                .borrow_mut()
                .push_back(Reaction::Upgrade(definition));
            self.react_soon(node);
        }
    }

    /// Returns what a name is defined as in the window of a document.
    pub fn find_definition(
        &self,
        document: NodeRef,
        local: Atom,
        is: Atom,
    ) -> Option<Gc<Definition>> {
        let scope = self.scope_of(self.global_for(document)?)?;
        let definitions = scope.window().registry.definitions.borrow();
        let name = if is.is_empty() { local } else { is };
        let mut fitting = definitions.iter();
        fitting
            .find(|known| known.name == name && known.local == local)
            .copied()
    }

    /// Turns an element into a custom one.
    fn upgrade(&self, node: NodeRef, definition: Gc<Definition>) -> Result<()> {
        let info = self.info(node);
        if info.custom.get() != CustomState::None {
            return Ok(());
        }
        info.definition.set(Some(definition));
        info.custom.set(CustomState::Failed);
        let attributes = node
            .as_element()
            .map(|element| element.attributes().clone())
            .unwrap_or_default();
        for attribute in attributes {
            self.tell_attribute(node, definition, &attribute);
        }
        if is_connected(node) {
            let connected = definition.callbacks[Callback::Connected as usize];
            if !connected.is_undefined() {
                let reaction = Reaction::Call(connected, Vec::new());
                info.reactions.borrow_mut().push_back(reaction);
            }
        }
        definition.stack.borrow_mut().push(Some(node));
        let result = self.construct_for(node, definition);
        definition.stack.borrow_mut().pop();
        if result.is_err() {
            info.definition.set(None);
            info.reactions.borrow_mut().clear();
            return result;
        }
        info.custom.set(CustomState::Custom);
        Ok(())
    }

    /// Queues what a new custom element is told about an attribute it has.
    fn tell_attribute(
        &self,
        node: NodeRef,
        definition: Gc<Definition>,
        attribute: &dom::Attribute,
    ) {
        let function = definition.callbacks[Callback::Attribute as usize];
        if function.is_undefined() || !definition.observed.contains(&attribute.local) {
            return;
        }
        let url = attribute.namespace.url();
        let list = vec![
            self.text(attribute.local.as_str()),
            Value::NULL,
            self.text(&attribute.value),
            self.optional(Some(url).filter(|url| !url.is_empty())),
        ];
        let info = self.info(node);
        info.reactions
            .borrow_mut()
            .push_back(Reaction::Call(function, list));
    }

    /// Runs the constructor for an element that exists.
    fn construct_for(&self, node: NodeRef, definition: Gc<Definition>) -> Result<()> {
        if definition.no_shadow && node.shadow().is_some() {
            let message = "The element already has a shadow root";
            return Err(self.fail_dom("NotSupportedError", message));
        }
        let class = definition.constructor;
        let made = self.construct(class, &[], class)?;
        if self.as_node(made) != Some(node) {
            let message = "The custom element constructor returned another object";
            return Err(self.fail(ErrorKind::Type, message));
        }
        Ok(())
    }

    /// Makes an element the way programs do, running the constructor of custom
    /// ones right away or soon.
    pub fn create_element(
        &self,
        document: NodeRef,
        namespace: Namespace,
        prefix: Atom,
        local: Atom,
        is: Atom,
        now: bool,
    ) -> NodeRef {
        let may_be_custom =
            namespace == Namespace::Html && (!is.is_empty() || local.as_str().contains('-'));
        let definition = may_be_custom
            .then(|| self.find_definition(document, local, is))
            .flatten();
        let plain = || {
            let node = Node::element(&self.heap, document, namespace, prefix, local);
            if !is.is_empty() {
                self.info(node).is.set(is);
            }
            node
        };
        let Some(definition) = definition else {
            return plain();
        };
        if definition.name != definition.local {
            let node = plain();
            if now {
                if self.upgrade(node, definition).is_err() {
                    let thrown = self.take_exception();
                    crate::error::report(self, thrown);
                }
            } else {
                self.try_upgrade(node);
            }
            return node;
        }
        if !now {
            let node = plain();
            self.try_upgrade(node);
            return node;
        }
        match self.construct_new(document, definition) {
            Ok(node) => node,
            Err(_) => {
                let thrown = self.take_exception();
                crate::error::report(self, thrown);
                let node = plain();
                self.info(node).custom.set(CustomState::Failed);
                node
            }
        }
    }

    /// Runs the constructor of a custom element and checks what it made.
    fn construct_new(&self, document: NodeRef, definition: Gc<Definition>) -> Result<NodeRef> {
        let class = definition.constructor;
        let made = self.construct(class, &[], class)?;
        let made = self.as_node(made).unwrap_or(document);
        let node = made;
        let Some(element) = made.as_element() else {
            let message = "The result must implement HTMLElement interface";
            return Err(self.fail(ErrorKind::Type, message));
        };
        let problem = if !element.attributes().is_empty() {
            Some("The result must not have attributes")
        } else if node.first().is_some() {
            Some("The result must not have children")
        } else if node.parent().is_some() {
            Some("The result must not have a parent")
        } else if node.owner() != document {
            Some("The result must be in the same document")
        } else if element.local != definition.local {
            Some("The result must have the same localName")
        } else {
            None
        };
        match problem {
            Some(message) => Err(self.fail_dom("NotSupportedError", message)),
            None => Ok(node),
        }
    }
}

/// The constructor of all elements.
///
/// # Errors
///
/// Fails when the class was not defined for an element.
pub fn construct(vm: &Vm, args: &Args) -> Result {
    let web = Web::of(vm);
    let illegal = || web.fail(ErrorKind::Type, "Illegal constructor");
    let interface = Interface(args.host().1 as u16);
    let Some(target) = args
        .new_target
        .as_object()
        .filter(|target| *target != args.callee)
    else {
        return Err(illegal());
    };
    let found = {
        let definitions = web.scope().window().registry.definitions.borrow();
        let mut known = definitions.iter();
        known
            .find(|known| known.constructor == target.into())
            .copied()
    };
    let definition = found.ok_or_else(illegal)?;
    let expected = if definition.name == definition.local {
        Interface::named("HTMLElement")
    } else {
        interface_for_name(definition.local)
    };
    if expected != interface {
        return Err(illegal());
    }
    let proto = proto_for_new(web, args, interface)?;
    let last = definition.stack.borrow().last().copied();
    match last {
        Some(Some(node)) => {
            if let Some(place) = definition.stack.borrow_mut().last_mut() {
                *place = None;
            }
            let object = web.wrapper(node);
            web.change_proto(object, Some(proto))?;
            Ok(object.into())
        }
        Some(None) => {
            let message = "This instance is already constructed";
            Err(web.fail(ErrorKind::Type, message))
        }
        None => {
            let document = web.document();
            let node = Node::html(&web.heap, document, definition.local);
            let info = web.info(node);
            info.custom.set(CustomState::Custom);
            info.definition.set(Some(definition));
            if definition.name != definition.local {
                info.is.set(definition.name);
            }
            Ok(web.wrap_with(node, interface, proto).into())
        }
    }
}

/// Returns the registry of the window.
fn registry(web: &Web) -> &Registry {
    &web.scope().window().registry
}

/// Defines a name.
fn define(web: &Web, _: Obj, args: &[Value]) -> Result {
    let name = web.string(args[0]);
    let class = web.to_object(args[1])?;
    if !class.is_constructor() {
        let message = "The referenced constructor is not a constructor";
        return Err(web.fail(ErrorKind::Type, message));
    }
    if !is_valid_name(&name) {
        let message = format!("\"{name}\" is not a valid custom element name");
        return Err(web.fail_dom("SyntaxError", &message));
    }
    let name = Atom::new(&name);
    let registry = registry(web);
    let is_taken = {
        let definitions = registry.definitions.borrow();
        definitions
            .iter()
            .any(|known| known.name == name || known.constructor == class.into())
    };
    if is_taken {
        let message = "This name or constructor has already been used with this registry";
        return Err(web.fail_dom("NotSupportedError", message));
    }
    let mut local = name;
    if let Some(extended) = web.string_field(args[2], "extends") {
        let is_plain = !is_valid_name(&extended)
            && interface_for_name(Atom::new(&extended)) != Interface::named("HTMLUnknownElement");
        if !is_plain {
            let message = format!("\"{extended}\" cannot be extended");
            return Err(web.fail_dom("NotSupportedError", &message));
        }
        local = Atom::new(&extended);
    }
    if registry.is_defining.replace(true) {
        let message = "Another definition is running";
        return Err(web.fail_dom("NotSupportedError", message));
    }
    let made = read_class(web, class, name, local);
    registry.is_defining.set(false);
    let definition = web.heap.alloc(made?);
    registry.definitions.borrow_mut().push(definition);
    let document = web.document();
    let mut found = List::new(&web.heap);
    for node in with_shadows(document) {
        let fits = node
            .as_element()
            .is_some_and(|element| element.namespace == Namespace::Html && element.local == local);
        if fits {
            found.push(node);
        }
    }
    for node in found.iter() {
        web.try_upgrade(*node);
    }
    let waiting = {
        let mut waiting = registry.waiting.borrow_mut();
        let at = waiting.iter().position(|(known, _)| *known == name);
        at.map(|at| waiting.remove(at).1)
    };
    if let Some(promise) = waiting {
        web.resolve_promise(promise, class.into());
    }
    Ok(Value::UNDEFINED)
}

/// Reads the functions and switches of a class.
fn read_class(web: &Web, class: Obj, name: Atom, local: Atom) -> Result<Definition> {
    let proto = web.get(class, web.state.keys.prototype)?;
    let Some(proto) = proto.as_object() else {
        let message = "The prototype is not an object";
        return Err(web.fail(ErrorKind::Type, message));
    };
    let mut callbacks = [Value::UNDEFINED; CALLBACKS];
    let read = |callbacks: &mut [Value; CALLBACKS], range: std::ops::Range<usize>| {
        for at in range {
            let value = web.get(proto, web.key(NAMES[at]))?;
            if !value.is_undefined() {
                callbacks[at] = web.to_function(value)?;
            }
        }
        Ok(())
    };
    read(&mut callbacks, 0..5)?;
    let texts = |key: &str| -> Result<Vec<Atom>> {
        let value = web.get(class, web.key(key))?;
        if value.is_undefined() {
            return Ok(Vec::new());
        }
        let mut found = Vec::new();
        let (iterator, next) = web.get_iterator(value)?;
        while let Some(item) = web.next_value(iterator, next)? {
            found.push(Atom::new(&web.to_str(item)?.to_string()));
        }
        Ok(found)
    };
    let mut observed = Vec::new();
    if !callbacks[Callback::Attribute as usize].is_undefined() {
        observed = texts("observedAttributes")?;
    }
    let disabled = texts("disabledFeatures")?;
    let is_form = Vm::to_bool(web.get(class, web.key("formAssociated"))?);
    if is_form {
        read(&mut callbacks, 5..CALLBACKS)?;
    }
    Ok(Definition {
        name,
        local,
        constructor: class.into(),
        callbacks,
        observed,
        is_form,
        no_shadow: disabled.contains(&Atom::new("shadow")),
        no_internals: disabled.contains(&Atom::new("internals")),
        stack: RefCell::default(),
    })
}

/// Returns a promise for the class of a name.
fn when_defined(web: &Web, _: Obj, args: &[Value]) -> Result {
    let name = web.string(args[0]);
    if !is_valid_name(&name) {
        let message = format!("\"{name}\" is not a valid custom element name");
        return Err(web.fail_dom("SyntaxError", &message));
    }
    let name = Atom::new(&name);
    let registry = registry(web);
    let known = {
        let definitions = registry.definitions.borrow();
        let mut known = definitions.iter();
        known
            .find(|known| known.name == name)
            .map(|known| known.constructor)
    };
    if let Some(class) = known {
        let promise = web.new_promise();
        web.resolve_promise(promise, class);
        return Ok(promise.into());
    }
    let mut waiting = registry.waiting.borrow_mut();
    if let Some((_, promise)) = waiting.iter().find(|(known, _)| *known == name) {
        return Ok((*promise).into());
    }
    let promise = web.new_promise();
    waiting.push((name, promise));
    Ok(promise.into())
}

/// Reports whether elements of a document can be custom ones at all.
pub fn is_html_document(document: NodeRef) -> bool {
    document
        .as_document()
        .is_some_and(|document| document.mode == Mode::Html)
}

/// The members.
pub const CLASSES: &[Class] = &[(
    "CustomElementRegistry",
    &[
        call(NEW, |web, _, _| {
            Err(web.fail(ErrorKind::Type, "Illegal constructor"))
        }),
        call("define", define),
        call("get", |web, _, args| {
            let name = web.string(args[0]);
            let definitions = registry(web).definitions.borrow();
            let mut known = definitions.iter();
            let found = known.find(|known| known.name == *name.as_str());
            Ok(found.map_or(Value::UNDEFINED, |known| known.constructor))
        }),
        call("getName", |web, _, args| {
            let definitions = registry(web).definitions.borrow();
            let mut known = definitions.iter();
            let found = known.find(|known| known.constructor == args[0]);
            Ok(web.optional(found.map(|known| known.name.as_str())))
        }),
        call("whenDefined", when_defined),
        call("upgrade", |web, _, args| {
            if let Some(root) = web.as_node(args[0]) {
                let nodes = List::from_vec(&web.heap, with_shadows(root).collect());
                for node in nodes.iter() {
                    web.try_upgrade(*node);
                }
            }
            Ok(Value::UNDEFINED)
        }),
    ],
)];
