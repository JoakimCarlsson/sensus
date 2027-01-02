//! Custom elements.

use crate::bind::{Class, NEW, call, proto_for_new};
use crate::idl::Interface;
use crate::info::info;
use crate::node::{interface_for_name, is_connected, with_shadows};
use crate::object::data;
use crate::web::Web;
use crate::window::Window;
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
    /// The registry it is in.
    registry: Gc<Registry>,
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
        self.registry.trace(marker);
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

/// The definitions of a window, or of a registry a program made.
#[derive(Default)]
pub struct Registry {
    /// What was defined.
    definitions: RefCell<Vec<Gc<Definition>>>,
    /// Promises for names not defined yet.
    waiting: RefCell<Vec<(Atom, Obj)>>,
    /// Whether something is being defined.
    is_defining: Cell<bool>,
    /// Whether a program made it, rather than a window.
    is_scoped: bool,
    /// The object that stands for it.
    object: Cell<Option<Obj>>,
    /// The documents something of a scoped one was in.
    documents: RefCell<Vec<NodeRef>>,
}

unsafe impl Trace for Registry {
    fn trace(&self, marker: &mut Marker) {
        self.definitions.borrow().trace(marker);
        for (_, promise) in &*self.waiting.borrow() {
            promise.trace(marker);
        }
        self.object.trace(marker);
        self.documents.borrow().trace(marker);
    }
}

impl Registry {
    /// Reports whether a program made it, rather than a window.
    pub fn is_scoped(&self) -> bool {
        self.is_scoped
    }

    /// Notes that something of a scoped registry is in a document.
    fn note(&self, document: NodeRef) {
        let mut documents = self.documents.borrow_mut();
        if self.is_scoped && !documents.contains(&document) {
            documents.push(document);
        }
    }
}

/// Which registry an element has.
#[derive(Clone, Copy, Default)]
pub enum Binding {
    /// That of the window of its document, or none without one.
    #[default]
    Document,
    /// None, though its document has a window.
    Null,
    /// A registry a program made, or that of another window.
    Scoped(Gc<Registry>),
}

unsafe impl Trace for Binding {
    fn trace(&self, marker: &mut Marker) {
        if let Binding::Scoped(registry) = self {
            registry.trace(marker);
        }
    }
}

/// The data of an object that stands for a registry.
struct RegistryData(Gc<Registry>);

unsafe impl Trace for RegistryData {
    fn trace(&self, marker: &mut Marker) {
        self.0.trace(marker);
    }
}

/// Returns the registry a shadow root was given.
fn shadow_registry(root: NodeRef) -> Option<Gc<Registry>> {
    let registry = root.as_shadow()?.registry.get()?;
    Some(unsafe { Gc::from_ptr(registry.as_ptr().cast()) })
}

/// Returns which registry an element was given.
fn binding(node: NodeRef) -> Binding {
    info(node).map_or(Binding::Document, |info| info.binding.get())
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
            let mut barred = None;
            loop {
                let Some(reaction) = info.reactions.borrow_mut().pop_front() else {
                    break;
                };
                match reaction {
                    Reaction::Upgrade(definition) => {
                        let is_barred = info.bars_markup.replace(false);
                        barred =
                            is_barred.then(|| definition.callbacks[Callback::Attribute as usize]);
                        let upgraded = self
                            .barring_markup(*node, is_barred, || self.upgrade(*node, definition));
                        if let Err(error) = upgraded {
                            let _ = error;
                            let thrown = self.take_exception();
                            crate::error::report(self, thrown);
                        }
                    }
                    Reaction::Call(function, list) => {
                        let list = List::from_vec(&self.heap, list);
                        self.barring_markup(*node, barred == Some(function), || {
                            self.invoke(function, self.wrap(*node), &list);
                        });
                    }
                }
            }
        }
    }

    /// Runs `run`, during which programs cannot write into the document of an
    /// element if `is_barred` says so.
    fn barring_markup<T>(&self, node: NodeRef, is_barred: bool, run: impl FnOnce() -> T) -> T {
        let own = is_barred
            .then(|| crate::document::info(node.owner()))
            .flatten();
        if let Some(own) = &own {
            own.bars_write.set(own.bars_write.get() + 1);
        }
        let result = run();
        if let Some(own) = &own {
            own.bars_write.set(own.bars_write.get() - 1);
        }
        result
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

    /// Returns the registry of a window, which is made when it is first asked
    /// for.
    pub fn window_registry(&self, window: &Window) -> Gc<Registry> {
        if let Some(registry) = window.registry.get() {
            return registry;
        }
        let registry = self.heap.alloc(Registry::default());
        window.registry.set(Some(registry));
        registry
    }

    /// Returns the registry of the window a document is shown in.
    fn shown_registry(&self, document: NodeRef) -> Option<Gc<Registry>> {
        let scope = self.scope_of(self.global_for(document)?)?;
        Some(self.window_registry(scope.window.as_ref()?))
    }

    /// Returns the registry of a document.
    pub fn document_registry(&self, document: NodeRef) -> Option<Gc<Registry>> {
        let given = crate::document::info(document).and_then(|info| info.registry.get());
        given.or_else(|| self.shown_registry(document))
    }

    /// Returns the registry of a node, if it has one.
    pub fn registry_of(&self, node: NodeRef) -> Option<Gc<Registry>> {
        match node.kind() {
            dom::Kind::Element => match binding(node) {
                Binding::Scoped(registry) => Some(registry),
                Binding::Null => None,
                Binding::Document => self.shown_registry(node.owner()),
            },
            dom::Kind::Shadow => shadow_registry(node).or_else(|| {
                let shadow = node.as_shadow()?;
                let is_null = shadow.options.get().null_registry;
                (!is_null).then(|| self.shown_registry(node.owner()))?
            }),
            _ => self.document_registry(node.owner()),
        }
    }

    /// Gives an element a registry, or none.
    pub fn bind(&self, node: NodeRef, registry: Option<Gc<Registry>>) {
        let document = node.owner();
        let made = match registry {
            Some(registry)
                if !registry.is_scoped && self.shown_registry(document) == Some(registry) =>
            {
                Binding::Document
            }
            Some(registry) => {
                registry.note(document);
                Binding::Scoped(registry)
            }
            None if self.global_for(document).is_some() => Binding::Null,
            None => Binding::Document,
        };
        if !matches!(made, Binding::Document) || info(node).is_some() {
            self.info(node).binding.set(made);
        }
    }

    /// Gives a new shadow root the registry a program chose for it: nothing
    /// if it did not choose, which leaves it with that of its document.
    pub fn bind_shadow(&self, root: NodeRef, chosen: Option<Option<Gc<Registry>>>) {
        let Some(shadow) = root.as_shadow() else {
            return;
        };
        let document = root.owner();
        let given = match chosen {
            Some(None) => {
                let mut options = shadow.options.get();
                options.null_registry = true;
                options.forgets_null_registry = true;
                shadow.options.set(options);
                None
            }
            Some(Some(registry)) => Some(registry),
            None => crate::document::info(document).and_then(|info| info.registry.get()),
        };
        if let Some(registry) = given
            && (registry.is_scoped || self.shown_registry(document) != Some(registry))
        {
            registry.note(document);
            shadow.registry.set(Some(registry.erase()));
        }
    }

    /// Returns the registry the options of a method name, or nothing if they
    /// name none.
    ///
    /// # Errors
    ///
    /// Fails when it is that of a window other than the document's.
    pub fn chosen_registry(
        &self,
        document: NodeRef,
        options: Value,
    ) -> Result<Option<Option<Gc<Registry>>>> {
        if options.as_object().is_none() {
            return Ok(None);
        }
        let given = self.field(options, "customElementRegistry");
        if given.is_undefined() {
            return Ok(None);
        }
        let registry = given
            .as_object()
            .and_then(|object| data::<RegistryData>(&object).map(|data| data.0));
        if let Some(registry) = registry
            && !registry.is_scoped
            && self.document_registry(document) != Some(registry)
        {
            let message = "The registry is not that of the document";
            return Err(self.fail_dom("NotSupportedError", message));
        }
        Ok(Some(registry))
    }

    /// Reports whether the markup of an element has to say that its registry
    /// is not the one of the node around it: it has none or a scoped one, and
    /// its parent, or else its document, has another.
    pub fn marks_registry(&self, node: NodeRef) -> bool {
        let registry = self.registry_of(node);
        if registry.is_some_and(|registry| !registry.is_scoped) {
            return false;
        }
        let around = node
            .parent()
            .filter(|parent| matches!(parent.kind(), dom::Kind::Element | dom::Kind::Shadow));
        let expected = match around {
            Some(parent) => self.registry_of(parent),
            None => self.document_registry(node.owner()),
        };
        registry != expected
    }

    /// Changes the registry of an element that went to another document, which
    /// had a window if `was_shown` is set.
    pub fn rebind_adopted(&self, node: NodeRef, was_shown: bool) {
        if let Some(shadow) = node.as_shadow() {
            if shadow_registry(node).is_some_and(|registry| !registry.is_scoped) {
                shadow.registry.set(None);
            }
            let mut options = shadow.options.get();
            if options.forgets_null_registry {
                options.null_registry = false;
                options.forgets_null_registry = false;
                shadow.options.set(options);
            }
            return;
        }
        if node.kind() != dom::Kind::Element {
            return;
        }
        let had_none = match binding(node) {
            Binding::Scoped(registry) if registry.is_scoped => {
                registry.note(node.owner());
                return;
            }
            Binding::Scoped(_) => false,
            Binding::Null => true,
            Binding::Document => !was_shown,
        };
        let is_under_global = node.parent().is_none_or(|parent| match parent.kind() {
            dom::Kind::Element => match binding(parent) {
                Binding::Document => true,
                Binding::Null => false,
                Binding::Scoped(registry) => !registry.is_scoped,
            },
            dom::Kind::Shadow => {
                shadow_registry(parent).is_none()
                    && !parent
                        .as_shadow()
                        .is_some_and(|shadow| shadow.options.get().null_registry)
            }
            _ => true,
        });
        let made = if !had_none || is_under_global {
            Binding::Document
        } else {
            Binding::Null
        };
        if !matches!(made, Binding::Document) || info(node).is_some() {
            self.info(node).binding.set(made);
        }
    }

    /// Reports whether what an element or shadow root holds has no registry
    /// because it was told so.
    fn withholds(&self, node: NodeRef) -> bool {
        match node.as_shadow() {
            Some(shadow) => shadow.options.get().null_registry && shadow.registry.get().is_none(),
            None => matches!(binding(node), Binding::Null),
        }
    }

    /// Gives an element the parser inserted the registry its markup asks for.
    pub fn bind_parsed(&self, node: NodeRef) {
        let Some(element) = node.as_element() else {
            return;
        };
        self.note_is(node);
        let is_told = element.namespace == Namespace::Html
            && element
                .attribute(Atom::new("customelementregistry"))
                .is_some();
        if is_told || node.parent().is_some_and(|parent| self.withholds(parent)) {
            self.bind(node, None);
        }
        let is = info(node).map_or(Atom::EMPTY, |info| info.is.get());
        let is_defined = (element.local.as_str().contains('-') || !is.is_empty())
            && self.registry_of(node).is_some_and(|registry| {
                self.find_definition(registry, element.local, is).is_some()
            });
        if is_defined {
            self.info(node).bars_markup.set(true);
        }
    }

    /// Notes what customized element the markup of an element says it is.
    fn note_is(&self, node: NodeRef) {
        let own = node.as_element();
        let own = own.filter(|own| own.namespace == Namespace::Html);
        if let Some(is) = own.and_then(|own| own.attribute(dom::name::is)) {
            self.info(node).is.set(Atom::new(&is));
        }
        crate::details::note_parsed(self, node);
    }

    /// Gives an element that was read right into a page the registry of the
    /// node around it, unless its markup says otherwise.
    pub fn bind_flowing(&self, node: NodeRef) {
        let Some(element) = node.as_element() else {
            return;
        };
        self.note_is(node);
        if node.is_template_contents() {
            return;
        }
        let is_told = element.namespace == Namespace::Html
            && element
                .attribute(Atom::new("customelementregistry"))
                .is_some();
        let around = node.parent().and_then(|parent| self.registry_of(parent));
        self.bind(node, around.filter(|_| !is_told));
        let shadow = node.shadow().filter(|root| {
            root.as_shadow()
                .is_some_and(|shadow| !shadow.options.get().null_registry)
        });
        if let Some(root) = shadow {
            self.bind_shadow(root, None);
        }
        self.try_upgrade(node);
    }

    /// Gives the elements of markup parsed inside of a node their registries
    /// and makes them custom ones.
    pub fn inherit_registry(&self, around: NodeRef, fragment: NodeRef) {
        let is_stored = around.is_html(dom::name::template);
        let outer = self.registry_of(around).filter(|_| !is_stored);
        let nodes = List::from_vec(&self.heap, with_shadows(fragment).collect());
        for node in nodes.iter().copied() {
            if node.kind() == dom::Kind::Shadow {
                if !node
                    .as_shadow()
                    .is_some_and(|shadow| shadow.options.get().null_registry)
                {
                    self.bind_shadow(node, None);
                }
                continue;
            }
            let Some(element) = node.as_element() else {
                continue;
            };
            self.note_is(node);
            let is_told = element.namespace == Namespace::Html
                && element
                    .attribute(Atom::new("customelementregistry"))
                    .is_some();
            let inherited = match node.parent() {
                Some(parent) if parent != fragment => self.registry_of(parent),
                _ => outer,
            };
            self.bind(node, inherited.filter(|_| !is_told));
            if !is_stored {
                self.try_upgrade(node);
            }
        }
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
        let definition = self
            .registry_of(node)
            .and_then(|registry| self.find_definition(registry, element.local, is));
        let Some(definition) = definition else {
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

    /// Returns what a name is defined as in a registry. A definition of an
    /// autonomous element with the local name wins over one by `is`.
    pub fn find_definition(
        &self,
        registry: Gc<Registry>,
        local: Atom,
        is: Atom,
    ) -> Option<Gc<Definition>> {
        let definitions = registry.definitions.borrow();
        let autonomous = definitions
            .iter()
            .find(|known| known.name == local && known.local == local)
            .copied();
        if autonomous.is_some() {
            return autonomous;
        }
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
        node.touch_defined();
        if definition.is_form {
            node.touch();
            self.watch_face(node);
        }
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
        let made = self.constructing(definition, || self.construct(class, &[], class))?;
        if self.as_node(made) != Some(node) {
            let message = "The custom element constructor returned another object";
            return Err(self.fail(ErrorKind::Type, message));
        }
        Ok(())
    }

    /// Runs the constructor of a definition, during which it makes elements of
    /// the definition's registry.
    fn constructing(&self, definition: Gc<Definition>, run: impl FnOnce() -> Result) -> Result {
        let entry = (definition.constructor, definition.registry);
        self.roots.constructing.borrow_mut().push(entry);
        let result = run();
        self.roots.constructing.borrow_mut().pop();
        result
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
        let registry = self.document_registry(document);
        self.create_element_in(registry, document, namespace, prefix, local, is, now)
    }

    /// Does what [`Web::create_element`] does with a registry, or none.
    #[allow(clippy::too_many_arguments)]
    pub fn create_element_in(
        &self,
        registry: Option<Gc<Registry>>,
        document: NodeRef,
        namespace: Namespace,
        prefix: Atom,
        local: Atom,
        is: Atom,
        now: bool,
    ) -> NodeRef {
        let may_be_custom =
            namespace == Namespace::Html && (!is.is_empty() || local.as_str().contains('-'));
        let definition = registry
            .filter(|_| may_be_custom)
            .and_then(|registry| self.find_definition(registry, local, is));
        let plain = || {
            let node = Node::element(&self.heap, document, namespace, prefix, local);
            if !is.is_empty() {
                self.info(node).is.set(is);
            }
            self.bind(node, registry);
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
            Ok(node) => {
                if let Some(element) = node.as_element() {
                    element.prefix.set(prefix);
                }
                self.bind(node, registry);
                node
            }
            Err(_) => {
                let thrown = self.take_exception();
                crate::error::report(self, thrown);
                let node = plain();
                self.info(node).custom.set(CustomState::Failed);
                let unknown = crate::idl::Interface::named("HTMLUnknownElement");
                let proto = self.proto_in(&self.scope(), unknown);
                self.wrapper(node).set_proto(self, Some(proto));
                node
            }
        }
    }

    /// Runs the constructor of a custom element and checks what it made.
    fn construct_new(&self, document: NodeRef, definition: Gc<Definition>) -> Result<NodeRef> {
        let class = definition.constructor;
        let made = self.constructing(definition, || self.construct(class, &[], class))?;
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
    let constructing = web
        .roots
        .constructing
        .borrow()
        .iter()
        .rev()
        .find(|(class, _)| *class == target.into())
        .map(|(_, registry)| *registry);
    let registry = constructing.unwrap_or_else(|| web.window_registry(web.scope().window()));
    let found = {
        let definitions = registry.definitions.borrow();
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
            if registry.is_scoped {
                web.bind(node, Some(registry));
            }
            let info = web.info(node);
            info.custom.set(CustomState::Custom);
            info.definition.set(Some(definition));
            if definition.name != definition.local {
                info.is.set(definition.name);
            }
            if definition.is_form {
                web.watch_face(node);
            }
            Ok(web.wrap_with(node, interface, proto).into())
        }
    }
}

/// Returns the registry an object stands for.
fn registry(this: Obj) -> Gc<Registry> {
    data::<RegistryData>(&this)
        .expect("the interface was checked")
        .0
}

impl Web {
    /// Returns the object that stands for a registry, made in the current
    /// realm if there is none yet.
    pub fn registry_object(&self, registry: Gc<Registry>) -> Obj {
        if let Some(object) = registry.object.get() {
            return object;
        }
        let interface = Interface::named("CustomElementRegistry");
        let object = self.new_platform(interface, RegistryData(registry));
        registry.object.set(Some(object));
        object
    }
}

/// Gives the elements of a tree that have no registry this one, and upgrades
/// those that have it.
fn initialize(web: &Web, this: Obj, args: &[Value]) -> Result {
    let registry = registry(this);
    let Some(root) = web.as_node(args[0]) else {
        return Ok(Value::UNDEFINED);
    };
    let is_document = root.kind() == dom::Kind::Document;
    if !registry.is_scoped && (is_document || web.document_registry(root.owner()) != Some(registry))
    {
        let message = "Only a scoped registry can initialize this node";
        return Err(web.fail_dom("NotSupportedError", message));
    }
    if is_document && web.document_registry(root).is_none() {
        if let Some(info) = crate::document::info(root) {
            info.registry.set(Some(registry));
        }
        registry.note(root);
    }
    if let Some(shadow) = root.as_shadow()
        && web.registry_of(root).is_none()
    {
        let mut options = shadow.options.get();
        options.null_registry = false;
        shadow.options.set(options);
        web.bind_shadow(root, Some(Some(registry)));
    }
    let elements = std::iter::once(root)
        .chain(dom::Tree::descendants(root))
        .filter(|node| node.kind() == dom::Kind::Element)
        .collect();
    let elements = List::from_vec(&web.heap, elements);
    for node in elements.iter().copied() {
        if web.registry_of(node).is_none() {
            web.bind(node, Some(registry));
        }
    }
    for node in elements.iter().copied() {
        if web.registry_of(node) == Some(registry) {
            web.try_upgrade(node);
        }
    }
    Ok(Value::UNDEFINED)
}
/// Defines a name.
fn define(web: &Web, this: Obj, args: &[Value]) -> Result {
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
    let registry = registry(this);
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
        if registry.is_scoped {
            let message = "A scoped registry cannot extend built-in elements";
            return Err(web.fail_dom("NotSupportedError", message));
        }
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
    let made = read_class(web, registry, class, name, local);
    registry.is_defining.set(false);
    let definition = web.heap.alloc(made?);
    registry.definitions.borrow_mut().push(definition);
    let documents = if registry.is_scoped {
        registry.documents.borrow().clone()
    } else {
        let globals = web.roots.globals.borrow();
        let shown = globals.iter().find_map(|global| {
            let window = web.scope_of(*global)?.window.as_ref()?;
            (window.registry.get() == Some(registry)).then(|| window.document())
        });
        vec![shown.unwrap_or_else(|| web.document())]
    };
    let mut found = List::new(&web.heap);
    for document in documents {
        for node in with_shadows(document) {
            let fits = node.as_element().is_some_and(|element| {
                element.namespace == Namespace::Html && element.local == local
            });
            if fits && web.registry_of(node) == Some(registry) {
                found.push(node);
            }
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
fn read_class(
    web: &Web,
    registry: Gc<Registry>,
    class: Obj,
    name: Atom,
    local: Atom,
) -> Result<Definition> {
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
        registry,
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
fn when_defined(web: &Web, this: Obj, args: &[Value]) -> Result {
    let name = web.string(args[0]);
    if !is_valid_name(&name) {
        let message = format!("\"{name}\" is not a valid custom element name");
        return Err(web.fail_dom("SyntaxError", &message));
    }
    let name = Atom::new(&name);
    let registry = registry(this);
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
    let find = |own: &&(Atom, Obj)| own.0 == name;
    let known = registry.waiting.borrow().iter().find(find).copied();
    if let Some((_, promise)) = known {
        return Ok(promise.into());
    }
    let promise = web.new_promise();
    registry.waiting.borrow_mut().push((name, promise));
    Ok(promise.into())
}

/// Reports whether elements of a document can be custom ones at all.
pub fn is_html_document(document: NodeRef) -> bool {
    document
        .as_document()
        .is_some_and(|document| document.mode.get() == Mode::Html)
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "CustomElementRegistry",
        &[
            call(NEW, |web, proto, _| {
                let registry = web.heap.alloc(Registry {
                    is_scoped: true,
                    ..Registry::default()
                });
                let interface = Interface::named("CustomElementRegistry");
                let object = web.new_platform_with(proto, interface, RegistryData(registry));
                registry.object.set(Some(object));
                Ok(object.into())
            }),
            call("define", define),
            call("get", |web, this, args| {
                let name = web.string(args[0]);
                let registry = registry(this);
                let definitions = registry.definitions.borrow();
                let mut known = definitions.iter();
                let found = known.find(|known| known.name == *name.as_str());
                Ok(found.map_or(Value::UNDEFINED, |known| known.constructor))
            }),
            call("getName", |web, this, args| {
                let registry = registry(this);
                let definitions = registry.definitions.borrow();
                let mut known = definitions.iter();
                let found = known.find(|known| known.constructor == args[0]);
                Ok(web.optional(found.map(|known| known.name.as_str())))
            }),
            call("whenDefined", when_defined),
            call("initialize", initialize),
            call("upgrade", |web, this, args| {
                let registry = registry(this);
                if let Some(root) = web.as_node(args[0]) {
                    let nodes = List::from_vec(&web.heap, with_shadows(root).collect());
                    for node in nodes.iter() {
                        if web.registry_of(*node) == Some(registry) {
                            web.try_upgrade(*node);
                        }
                    }
                }
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
    (
        "Element Document ShadowRoot",
        &[call("customElementRegistry", |web, this, _| {
            let Some(registry) = web.registry_of(web.node(this)) else {
                return Ok(Value::NULL);
            };
            Ok(web.registry_object(registry).into())
        })],
    ),
];
