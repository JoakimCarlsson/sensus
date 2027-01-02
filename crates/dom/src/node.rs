//! Nodes and the links between them.

use crate::walk::{Ancestors, Children, Descendants};
use crate::{Atom, Change, Changes, Named, name};
use gc::{AnyGc, Gc, Heap, Marker, Trace};
use std::cell::{Cell, Ref, RefCell};

/// What a node is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Kind {
    /// An [`Element`].
    Element,
    /// A [`Text`] node.
    Text,
    /// A CDATA section, stored as [`Text`].
    CData,
    /// A comment, stored as [`Text`].
    Comment,
    /// A processing instruction, stored as [`Text`] with a name.
    Instruction,
    /// A document type declaration, stored as [`Text`] with a name.
    Doctype,
    /// A [`Document`].
    Document,
    /// A document fragment.
    Fragment,
    /// The root of a shadow tree.
    Shadow,
    /// An attribute as a node, stored as [`Attr`].
    Attr,
}

/// The namespace of an element or attribute.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Namespace {
    /// No namespace.
    None,
    /// `http://www.w3.org/1999/xhtml`
    Html,
    /// `http://www.w3.org/2000/svg`
    Svg,
    /// `http://www.w3.org/1998/Math/MathML`
    MathMl,
    /// `http://www.w3.org/1999/xlink`
    XLink,
    /// `http://www.w3.org/XML/1998/namespace`
    Xml,
    /// `http://www.w3.org/2000/xmlns/`
    Xmlns,
    /// Any other address.
    Other(Atom),
}

impl Namespace {
    /// Returns the namespace with the given address.
    pub fn from_url(url: &str) -> Namespace {
        match url {
            "" => Namespace::None,
            "http://www.w3.org/1999/xhtml" => Namespace::Html,
            "http://www.w3.org/2000/svg" => Namespace::Svg,
            "http://www.w3.org/1998/Math/MathML" => Namespace::MathMl,
            "http://www.w3.org/1999/xlink" => Namespace::XLink,
            "http://www.w3.org/XML/1998/namespace" => Namespace::Xml,
            "http://www.w3.org/2000/xmlns/" => Namespace::Xmlns,
            other => Namespace::Other(Atom::new(other)),
        }
    }

    /// Returns the address of the namespace, empty for none.
    pub fn url(self) -> &'static str {
        match self {
            Namespace::None => "",
            Namespace::Html => "http://www.w3.org/1999/xhtml",
            Namespace::Svg => "http://www.w3.org/2000/svg",
            Namespace::MathMl => "http://www.w3.org/1998/Math/MathML",
            Namespace::XLink => "http://www.w3.org/1999/xlink",
            Namespace::Xml => "http://www.w3.org/XML/1998/namespace",
            Namespace::Xmlns => "http://www.w3.org/2000/xmlns/",
            Namespace::Other(url) => url.as_str(),
        }
    }
}

/// A pointer to a node of any kind.
pub type NodeRef = Gc<Node>;

/// The bit in the flags of a node that says that somebody keeps its style.
pub const STYLED: u32 = 1;

/// The part every node starts with.
#[repr(C)]
pub struct Node {
    /// What the node is, which fixes the type of the whole cell.
    kind: Kind,
    /// Bits owned by style and layout; see their crates.
    pub flags: Cell<u32>,
    /// The parent, if any.
    parent: Cell<Option<NodeRef>>,
    /// The sibling before this node.
    previous: Cell<Option<NodeRef>>,
    /// The sibling after this node.
    next: Cell<Option<NodeRef>>,
    /// The first child.
    first: Cell<Option<NodeRef>>,
    /// The last child.
    last: Cell<Option<NodeRef>>,
    /// The document the node belongs to; a document names itself.
    document: Cell<Option<NodeRef>>,
    /// The script object that stands for the node.
    pub wrapper: Cell<Option<AnyGc>>,
}

unsafe impl Trace for Node {
    fn trace(&self, marker: &mut Marker) {
        self.parent.trace(marker);
        self.previous.trace(marker);
        self.next.trace(marker);
        self.first.trace(marker);
        self.last.trace(marker);
        self.document.trace(marker);
        self.wrapper.trace(marker);
    }
}

/// One attribute of an element.
#[derive(Clone, Debug, PartialEq)]
pub struct Attribute {
    /// Namespace of the name.
    pub namespace: Namespace,
    /// Prefix, empty for none.
    pub prefix: Atom,
    /// Name without its prefix.
    pub local: Atom,
    /// The value.
    pub value: Box<str>,
}

impl Attribute {
    /// Creates an attribute without a namespace.
    pub fn new(local: Atom, value: impl Into<Box<str>>) -> Self {
        Attribute {
            namespace: Namespace::None,
            prefix: Atom::EMPTY,
            local,
            value: value.into(),
        }
    }

    /// Returns the name with its prefix.
    pub fn qualified(&self) -> Atom {
        qualified(self.prefix, self.local)
    }
}

/// Joins a prefix and a local name.
fn qualified(prefix: Atom, local: Atom) -> Atom {
    if prefix.is_empty() {
        local
    } else {
        Atom::new(&format!("{prefix}:{local}"))
    }
}

/// An element.
#[repr(C)]
pub struct Element {
    /// Links and shared state.
    node: Node,
    /// Namespace of the tag name.
    pub namespace: Namespace,
    /// Prefix of the tag name, empty for none.
    pub prefix: Cell<Atom>,
    /// Tag name without its prefix.
    pub local: Atom,
    /// The `id` attribute, empty for none.
    id: Cell<Atom>,
    /// The words of the `class` attribute.
    classes: RefCell<Box<[Atom]>>,
    /// Attributes in source order.
    attributes: RefCell<Vec<Attribute>>,
    /// The fragment behind a `template`, or the shadow root of a host.
    pub inner: Cell<Option<NodeRef>>,
    /// What the host knows about the element.
    pub info: Cell<Option<AnyGc>>,
}

unsafe impl Trace for Element {
    fn trace(&self, marker: &mut Marker) {
        self.node.trace(marker);
        self.inner.trace(marker);
        self.info.trace(marker);
    }
}

/// A node that carries character data.
#[repr(C)]
pub struct Text {
    /// Links and shared state.
    node: Node,
    /// Target of an instruction or name of a doctype, empty otherwise.
    pub name: Atom,
    /// The characters.
    data: RefCell<String>,
    /// Public and system identifiers of a doctype.
    pub identifiers: Option<Box<(String, String)>>,
}

unsafe impl Trace for Text {
    fn trace(&self, marker: &mut Marker) {
        self.node.trace(marker);
    }
}

/// An attribute as a node.
#[repr(C)]
pub struct Attr {
    /// Links and shared state.
    node: Node,
    /// The attribute. Its value is out of date while an element has it.
    pub attribute: RefCell<Attribute>,
    /// The element that has it.
    pub element: Cell<Option<NodeRef>>,
}

unsafe impl Trace for Attr {
    fn trace(&self, marker: &mut Marker) {
        self.node.trace(marker);
        self.element.trace(marker);
    }
}

/// How a shadow root behaves.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct ShadowOptions {
    /// Whether scripts reach the root through its host.
    pub open: bool,
    /// Whether focusing the host focuses something inside.
    pub delegates_focus: bool,
    /// Whether copies of the host get a copy of the root.
    pub clonable: bool,
    /// Whether the root may be written out as markup.
    pub serializable: bool,
    /// Whether scripts assign nodes to slots.
    pub manual_slots: bool,
    /// Whether the root came from markup.
    pub declarative: bool,
    /// Whether the root was told to have no registry of custom elements.
    pub null_registry: bool,
    /// Whether going to another document gives a root without a registry one,
    /// as it does unless markup said it has none.
    pub forgets_null_registry: bool,
    /// Whether it is the browser's own, of which programs learn nothing.
    pub is_browsers: bool,
}

/// The root of a shadow tree.
#[repr(C)]
pub struct Shadow {
    /// Links and shared state.
    node: Node,
    /// The element the tree belongs to.
    pub host: NodeRef,
    /// How the root behaves.
    pub options: Cell<ShadowOptions>,
    /// The registry of custom elements the host of the program gave the root,
    /// if it is not that of its document.
    pub registry: Cell<Option<AnyGc>>,
}

unsafe impl Trace for Shadow {
    fn trace(&self, marker: &mut Marker) {
        self.node.trace(marker);
        self.host.trace(marker);
        self.registry.trace(marker);
    }
}

/// How a document departs from the standards when it is laid out.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Quirks {
    /// Standards mode.
    No,
    /// Only table cells differ.
    Limited,
    /// Full quirks mode.
    Yes,
}

/// Whether a document holds HTML or XML.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// Names are matched without case.
    Html,
    /// Names are matched as written.
    Xml,
}

/// A document.
#[repr(C)]
pub struct Document {
    /// Links and shared state.
    node: Node,
    /// Whether the document holds HTML or XML.
    pub mode: Cell<Mode>,
    /// The quirks its doctype asked for.
    pub quirks: Cell<Quirks>,
    /// Grows with every change to the tree, attributes or text.
    pub version: Cell<u64>,
    /// How many of these changes were only to what elements show, such as a
    /// picture that arrived, which no style depends on.
    pub shown: Cell<u64>,
    /// What changed since its styles were worked out.
    pub changes: RefCell<Changes>,
    /// The document that owns the contents of this one's templates.
    templates: Cell<Option<NodeRef>>,
    /// What the host knows about the document.
    pub info: Cell<Option<AnyGc>>,
    /// The language the response of the document declared.
    pub language: RefCell<String>,
}

unsafe impl Trace for Document {
    fn trace(&self, marker: &mut Marker) {
        self.node.trace(marker);
        self.templates.trace(marker);
        self.info.trace(marker);
        self.changes.borrow().trace(marker);
    }
}

impl Node {
    /// Creates the shared part of an unlinked node.
    fn new(kind: Kind, document: Option<NodeRef>) -> Node {
        Node {
            kind,
            flags: Cell::new(0),
            parent: Cell::new(None),
            previous: Cell::new(None),
            next: Cell::new(None),
            first: Cell::new(None),
            last: Cell::new(None),
            document: Cell::new(document),
            wrapper: Cell::new(None),
        }
    }

    /// Creates an empty document.
    pub fn document(heap: &Heap, mode: Mode) -> NodeRef {
        let document = upcast(heap.alloc(Document {
            node: Node::new(Kind::Document, None),
            mode: Cell::new(mode),
            quirks: Cell::new(Quirks::No),
            version: Cell::new(0),
            shown: Cell::new(0),
            changes: RefCell::default(),
            templates: Cell::new(None),
            info: Cell::new(None),
            language: RefCell::default(),
        }));
        document.document.set(Some(document));
        document
    }

    /// Creates an element without attributes. A `template` gets its contents.
    pub fn element(
        heap: &Heap,
        document: NodeRef,
        namespace: Namespace,
        prefix: Atom,
        local: Atom,
    ) -> NodeRef {
        let element = heap.alloc(Element {
            node: Node::new(Kind::Element, Some(document)),
            namespace,
            prefix: Cell::new(prefix),
            local,
            id: Cell::new(Atom::EMPTY),
            classes: RefCell::default(),
            attributes: RefCell::default(),
            inner: Cell::new(None),
            info: Cell::new(None),
        });
        if namespace == Namespace::Html && local == name::template {
            let owner = template_document(heap, document);
            element.inner.set(Some(Node::fragment(heap, owner)));
        }
        upcast(element)
    }

    /// Creates an HTML element without attributes.
    pub fn html(heap: &Heap, document: NodeRef, local: Atom) -> NodeRef {
        Node::element(heap, document, Namespace::Html, Atom::EMPTY, local)
    }

    /// Creates a text node.
    pub fn text(heap: &Heap, document: NodeRef, data: impl Into<String>) -> NodeRef {
        Node::character(heap, document, Kind::Text, Atom::EMPTY, data.into(), None)
    }

    /// Creates a comment.
    pub fn comment(heap: &Heap, document: NodeRef, data: impl Into<String>) -> NodeRef {
        Node::character(
            heap,
            document,
            Kind::Comment,
            Atom::EMPTY,
            data.into(),
            None,
        )
    }

    /// Creates a CDATA section.
    pub fn cdata(heap: &Heap, document: NodeRef, data: impl Into<String>) -> NodeRef {
        Node::character(heap, document, Kind::CData, Atom::EMPTY, data.into(), None)
    }

    /// Creates a processing instruction.
    pub fn instruction(
        heap: &Heap,
        document: NodeRef,
        target: Atom,
        data: impl Into<String>,
    ) -> NodeRef {
        Node::character(heap, document, Kind::Instruction, target, data.into(), None)
    }

    /// Creates a document type declaration.
    pub fn doctype(
        heap: &Heap,
        document: NodeRef,
        name: Atom,
        public: String,
        system: String,
    ) -> NodeRef {
        let identifiers = Some(Box::new((public, system)));
        Node::character(
            heap,
            document,
            Kind::Doctype,
            name,
            String::new(),
            identifiers,
        )
    }

    /// Creates an attribute as a node.
    pub fn attr(heap: &Heap, document: NodeRef, attribute: Attribute) -> NodeRef {
        upcast(heap.alloc(Attr {
            node: Node::new(Kind::Attr, Some(document)),
            attribute: RefCell::new(attribute),
            element: Cell::new(None),
        }))
    }

    /// Creates a document fragment.
    pub fn fragment(heap: &Heap, document: NodeRef) -> NodeRef {
        heap.alloc(Node::new(Kind::Fragment, Some(document)))
    }

    /// Gives an element a shadow root, which must not have one yet.
    ///
    /// # Panics
    ///
    /// Panics when `host` is not an element.
    pub fn attach_shadow(heap: &Heap, host: NodeRef, options: ShadowOptions) -> NodeRef {
        let element = host.as_element().expect("only elements have shadow roots");
        let shadow = upcast(heap.alloc(Shadow {
            node: Node::new(Kind::Shadow, Some(host.owner())),
            host,
            options: Cell::new(options),
            registry: Cell::new(None),
        }));
        element.inner.set(Some(shadow));
        host.touch();
        shadow
    }

    /// Creates a node that carries character data.
    fn character(
        heap: &Heap,
        document: NodeRef,
        kind: Kind,
        name: Atom,
        data: String,
        identifiers: Option<Box<(String, String)>>,
    ) -> NodeRef {
        heap.add_external(data.capacity());
        upcast(heap.alloc(Text {
            node: Node::new(kind, Some(document)),
            name,
            data: RefCell::new(data),
            identifiers,
        }))
    }

    /// Returns what the node is.
    #[inline(always)]
    pub fn kind(&self) -> Kind {
        self.kind
    }

    /// Returns the parent.
    #[inline(always)]
    pub fn parent(&self) -> Option<NodeRef> {
        self.parent.get()
    }

    /// Returns the sibling before this node.
    #[inline(always)]
    pub fn previous(&self) -> Option<NodeRef> {
        self.previous.get()
    }

    /// Returns the sibling after this node.
    #[inline(always)]
    pub fn next(&self) -> Option<NodeRef> {
        self.next.get()
    }

    /// Returns the first child.
    #[inline(always)]
    pub fn first(&self) -> Option<NodeRef> {
        self.first.get()
    }

    /// Returns the last child.
    #[inline(always)]
    pub fn last(&self) -> Option<NodeRef> {
        self.last.get()
    }

    /// Returns the node as an element.
    #[inline(always)]
    pub fn as_element(&self) -> Option<&Element> {
        (self.kind == Kind::Element).then(|| unsafe { &*(self as *const Node).cast::<Element>() })
    }

    /// Returns the node as character data, when it is text, a CDATA section, a
    /// comment, an instruction or a doctype.
    #[inline(always)]
    pub fn as_character(&self) -> Option<&Text> {
        matches!(
            self.kind,
            Kind::Text | Kind::CData | Kind::Comment | Kind::Instruction | Kind::Doctype
        )
        .then(|| unsafe { &*(self as *const Node).cast::<Text>() })
    }

    /// Returns the node as an attribute.
    #[inline]
    pub fn as_attr(&self) -> Option<&Attr> {
        (self.kind == Kind::Attr).then(|| unsafe { &*(self as *const Node).cast::<Attr>() })
    }

    /// Returns the characters of a text node or CDATA section.
    #[inline]
    pub fn as_text(&self) -> Option<Ref<'_, String>> {
        matches!(self.kind, Kind::Text | Kind::CData)
            .then(|| unsafe { &*(self as *const Node).cast::<Text>() }.data())
    }

    /// Returns the node as a shadow root.
    #[inline(always)]
    pub fn as_shadow(&self) -> Option<&Shadow> {
        (self.kind == Kind::Shadow).then(|| unsafe { &*(self as *const Node).cast::<Shadow>() })
    }

    /// Returns the shadow root of an element, if it has one programs may know
    /// of.
    pub fn shadow(&self) -> Option<NodeRef> {
        self.any_shadow().filter(|root| {
            root.as_shadow()
                .is_some_and(|shadow| !shadow.options.get().is_browsers)
        })
    }

    /// Returns the shadow root of an element, also one that is the browser's
    /// own.
    pub fn any_shadow(&self) -> Option<NodeRef> {
        let inner = self.as_element()?.inner.get()?;
        (inner.kind == Kind::Shadow).then_some(inner)
    }

    /// Reports whether the node belongs to the document that holds what is
    /// inside of templates.
    pub fn is_template_contents(&self) -> bool {
        let owner = self.owner();
        let own = owner.as_document();
        own.is_some_and(|own| own.templates.get() == Some(owner))
    }

    /// Returns the element whose browser-made shadow tree the node is in, if it
    /// is in one.
    pub fn browsers_host(&self) -> Option<NodeRef> {
        let mut top = self.parent()?;
        while let Some(parent) = top.parent() {
            top = parent;
        }
        let shadow = top.as_shadow()?;
        shadow.options.get().is_browsers.then_some(shadow.host)
    }

    /// Returns the node as a document.
    #[inline(always)]
    pub fn as_document(&self) -> Option<&Document> {
        (self.kind == Kind::Document).then(|| unsafe { &*(self as *const Node).cast::<Document>() })
    }

    /// Returns the document the node belongs to.
    #[inline(always)]
    pub fn owner(&self) -> NodeRef {
        self.document.get().expect("every node has a document")
    }

    /// Reports whether the node is an HTML element with this name.
    #[inline]
    pub fn is_html(&self, local: Atom) -> bool {
        self.as_element()
            .is_some_and(|element| element.local == local && element.namespace == Namespace::Html)
    }

    /// Iterates over the children.
    pub fn children(&self) -> Children {
        Children::new(self.first.get())
    }

    /// Iterates over the parent, its parent and so on.
    pub fn ancestors(&self) -> Ancestors {
        Ancestors::new(self.parent.get())
    }

    /// Joins the text below the node.
    pub fn text_content(&self) -> String {
        let mut out = String::new();
        self.push_text(&mut out);
        out
    }

    /// Appends the text below the node to `out`.
    fn push_text(&self, out: &mut String) {
        let mut at = self.first.get();
        let top = self as *const Node;
        while let Some(node) = at {
            if let Some(text) = node.as_text() {
                out.push_str(&text);
            }
            at = node.first.get().or_else(|| {
                let mut from = node;
                loop {
                    if let Some(next) = from.next.get() {
                        return Some(next);
                    }
                    from = from.parent.get()?;
                    if std::ptr::eq(from.as_ptr(), top) {
                        return None;
                    }
                }
            });
        }
    }
}

/// Forgets which kind of node a cell holds.
fn upcast<T: Trace>(cell: Gc<T>) -> NodeRef {
    unsafe { Gc::from_ptr(cell.as_ptr().cast()) }
}

/// Returns the document that owns the contents of templates in `document`.
fn template_document(heap: &Heap, document: NodeRef) -> NodeRef {
    let owner = document.as_document().expect("nodes belong to documents");
    if let Some(templates) = owner.templates.get() {
        return templates;
    }
    let templates = Node::document(heap, owner.mode.get());
    let inner = templates.as_document().expect("just made");
    inner.templates.set(Some(templates));
    owner.templates.set(Some(templates));
    templates
}

/// Tree surgery. These operations only move links; the rules of the DOM
/// standard about what may go where are checked by the callers.
pub trait Tree: Copy {
    /// Adds `child` after the last child, taking it from its old parent.
    fn append(self, child: NodeRef);
    /// Adds `child` before `before`, or last when there is none.
    fn insert(self, child: NodeRef, before: Option<NodeRef>);
    /// Takes the node out of its parent.
    fn detach(self);
    /// Moves all children to the end of `target`.
    fn move_children(self, target: NodeRef);
    /// Iterates over everything below the node in document order.
    fn descendants(self) -> Descendants;
    /// Reports whether `other` is this node or lies below it.
    fn contains(self, other: NodeRef) -> bool;
    /// Copies the node, and everything below it when `deep`.
    fn copy(self, heap: &Heap, document: NodeRef, deep: bool) -> NodeRef;
    /// Moves the node and everything below it to another document.
    fn adopt(self, heap: &Heap, document: NodeRef);
}

impl Tree for NodeRef {
    fn append(self, child: NodeRef) {
        self.insert(child, None);
    }

    fn insert(self, child: NodeRef, before: Option<NodeRef>) {
        child.detach();
        let previous = match before {
            Some(before) => before.previous.replace(Some(child)),
            None => self.last.replace(Some(child)),
        };
        match previous {
            Some(previous) => previous.next.set(Some(child)),
            None => self.first.set(Some(child)),
        }
        child.previous.set(previous);
        child.next.set(before);
        child.parent.set(Some(self));
        self.note_child(child, before.is_none());
    }

    fn detach(self) {
        let Some(parent) = self.parent.take() else {
            return;
        };
        let previous = self.previous.take();
        let next = self.next.take();
        match previous {
            Some(previous) => previous.next.set(next),
            None => parent.first.set(next),
        }
        match next {
            Some(next) => next.previous.set(previous),
            None => parent.last.set(previous),
        }
        parent.note_child(self, next.is_none());
    }

    fn move_children(self, target: NodeRef) {
        while let Some(child) = self.first.get() {
            target.append(child);
        }
    }

    fn descendants(self) -> Descendants {
        Descendants::new(self)
    }

    fn contains(self, other: NodeRef) -> bool {
        self == other || other.ancestors().any(|node| node == self)
    }

    fn copy(self, heap: &Heap, document: NodeRef, deep: bool) -> NodeRef {
        let copy = copy_one(self, heap, document);
        if !deep {
            return copy;
        }
        let mut stack = gc::List::new(heap);
        stack.push((self, copy));
        while let Some((from, to)) = stack.pop() {
            for child in from.children() {
                let made = copy_one(child, heap, to.owner());
                to.append(made);
                stack.push((child, made));
            }
            let contents = from.as_element().and_then(|element| element.inner.get());
            let target = to.as_element().and_then(|element| element.inner.get());
            if let (Some(contents), Some(target)) = (contents, target) {
                stack.push((contents, target));
            }
        }
        copy
    }

    fn adopt(self, heap: &Heap, document: NodeRef) {
        if self.owner() == document {
            return;
        }
        self.document.set(Some(document));
        for node in self.descendants() {
            node.document.set(Some(document));
        }
        for node in std::iter::once(self).chain(self.descendants()) {
            if !node.is_html(name::template) {
                continue;
            }
            if let Some(contents) = node.as_element().and_then(|element| element.inner.get()) {
                contents.adopt(heap, template_document(heap, document));
            }
        }
    }
}

/// Copies a node without its children.
fn copy_one(node: NodeRef, heap: &Heap, document: NodeRef) -> NodeRef {
    if let Some(element) = node.as_element() {
        let copy = Node::element(
            heap,
            document,
            element.namespace,
            element.prefix.get(),
            element.local,
        );
        let target = copy.as_element().expect("just made");
        target.id.set(element.id.get());
        *target.classes.borrow_mut() = element.classes.borrow().clone();
        *target.attributes.borrow_mut() = element.attributes.borrow().clone();
        return copy;
    }
    if let Some(text) = node.as_character() {
        return Node::character(
            heap,
            document,
            node.kind,
            text.name,
            text.data.borrow().clone(),
            text.identifiers.clone(),
        );
    }
    if let Some(attr) = node.as_attr() {
        return Node::attr(heap, document, attr.attribute.borrow().clone());
    }
    if let Some(old) = node.as_document() {
        let copy = Node::document(heap, old.mode.get());
        copy.as_document()
            .expect("just made")
            .quirks
            .set(old.quirks.get());
        return copy;
    }
    Node::fragment(heap, document)
}

impl Node {
    /// Records that the document changed in a way that can matter for all of
    /// it.
    pub fn touch(&self) {
        if let Some(document) = self.document.get()
            && let Some(document) = document.as_document()
        {
            document.version.set(document.version.get() + 1);
            document.changes.borrow_mut().spread();
        }
    }

    /// Reports whether the node is in its document or in a shadow tree of it.
    fn is_in_document(&self) -> bool {
        let (mut kind, mut up) = (self.kind, self.parent.get());
        if let Some(shadow) = self.as_shadow() {
            up = Some(shadow.host);
        }
        while let Some(node) = up {
            kind = node.kind;
            up = match node.as_shadow() {
                Some(shadow) => Some(shadow.host),
                None => node.parent.get(),
            };
        }
        kind == Kind::Document
    }

    /// Records a change of the document. It is noted only if the node is in the
    /// document or its style is kept.
    fn note(&self, change: impl FnOnce(NodeRef) -> Change) {
        let Some(document) = self.document.get() else {
            return;
        };
        let Some(document) = document.as_document() else {
            return;
        };
        document.version.set(document.version.get() + 1);
        if document.changes.borrow().wants_more()
            && (self.flags.get() & STYLED != 0 || self.is_in_document())
        {
            let own = unsafe { Gc::from_ptr((self as *const Node).cast_mut()) };
            document.changes.borrow_mut().add(change(own));
        }
    }

    /// Records that a child came or left. That is noted too if the style of the
    /// child is kept although the node is in no document.
    fn note_child(&self, child: NodeRef, is_last: bool) {
        let made = |parent: NodeRef| Change::Child {
            parent,
            child,
            is_last,
        };
        let is_kept = child.flags.get() & STYLED != 0;
        let own = self.flags.get();
        self.flags.set(own | if is_kept { STYLED } else { 0 });
        self.note(made);
        self.flags.set(own);
    }

    /// Records that a state of an element that selectors can ask for is another
    /// one.
    pub fn touch_state(&self) {
        self.note(Change::State);
    }

    /// Records that an element became a defined one, which selectors can ask for.
    pub fn touch_defined(&self) {
        self.note(Change::Defined);
    }

    /// Records that something else is shown for an element, such as a picture
    /// that arrived. Styles stay as they are.
    pub fn touch_shown(&self) {
        self.note(Change::Shown);
        if let Some(document) = self.document.get()
            && let Some(document) = document.as_document()
        {
            document.shown.set(document.shown.get() + 1);
        }
    }
}

impl Element {
    /// Returns the `id`, empty for none.
    #[inline(always)]
    pub fn id(&self) -> Atom {
        self.id.get()
    }

    /// Returns the words of the `class` attribute.
    #[inline]
    pub fn classes(&self) -> Ref<'_, [Atom]> {
        Ref::map(self.classes.borrow(), |classes| &**classes)
    }

    /// Returns the attributes in source order.
    pub fn attributes(&self) -> Ref<'_, Vec<Attribute>> {
        self.attributes.borrow()
    }

    /// Returns the value of an attribute without a namespace.
    pub fn attribute(&self, local: Atom) -> Option<Ref<'_, str>> {
        self.attribute_ns(Namespace::None, local)
    }

    /// Returns the value of an attribute.
    pub fn attribute_ns(&self, namespace: Namespace, local: Atom) -> Option<Ref<'_, str>> {
        Ref::filter_map(self.attributes.borrow(), |attributes| {
            attributes
                .iter()
                .find(|item| item.local == local && item.namespace == namespace)
                .map(|item| &*item.value)
        })
        .ok()
    }

    /// Reports whether an attribute without a namespace is present.
    pub fn has_attribute(&self, local: Atom) -> bool {
        self.attributes
            .borrow()
            .iter()
            .any(|item| item.local == local && item.namespace == Namespace::None)
    }

    /// Sets an attribute without a namespace.
    pub fn set_attribute(&self, local: Atom, value: impl Into<Box<str>>) {
        self.put_attribute(Attribute::new(local, value));
    }

    /// Adds an attribute, or replaces the value of the one with its name.
    /// Returns the old value.
    pub fn put_attribute(&self, attribute: Attribute) -> Option<Box<str>> {
        let (namespace, local) = (attribute.namespace, attribute.local);
        if namespace == Namespace::None {
            self.note_attribute(local, &attribute.value);
        }
        let mut attributes = self.attributes.borrow_mut();
        let old = attributes
            .iter_mut()
            .find(|item| item.local == local && item.namespace == namespace);
        let (old, is_same) = match old {
            Some(old) => {
                let is_same = old.value == attribute.value;
                (
                    Some(std::mem::replace(&mut old.value, attribute.value)),
                    is_same,
                )
            }
            None => {
                attributes.push(attribute);
                (None, false)
            }
        };
        drop(attributes);
        if !is_same {
            self.note_value(namespace, local, old.is_some());
        }
        old
    }

    /// Records that an attribute is new, gone or has another value. `stayed`
    /// tells whether it was there before and is now.
    fn note_value(&self, namespace: Namespace, local: Atom, stayed: bool) {
        match namespace {
            Namespace::None | Namespace::XLink => self
                .node
                .note(|node| Change::Attribute(node, local, stayed)),
            _ => self.node.touch(),
        }
    }

    /// Replaces all attributes of a new element; names must be distinct.
    pub fn init_attributes(&self, attributes: Vec<Attribute>) {
        for attribute in &attributes {
            if attribute.namespace == Namespace::None {
                self.note_attribute(attribute.local, &attribute.value);
            }
        }
        *self.attributes.borrow_mut() = attributes;
    }

    /// Removes an attribute and returns it.
    pub fn remove_attribute(&self, namespace: Namespace, local: Atom) -> Option<Attribute> {
        let mut attributes = self.attributes.borrow_mut();
        let at = attributes
            .iter()
            .position(|item| item.local == local && item.namespace == namespace)?;
        let removed = attributes.remove(at);
        drop(attributes);
        if namespace == Namespace::None {
            self.note_attribute(local, "");
        }
        self.note_value(namespace, local, false);
        Some(removed)
    }

    /// Returns the tag name with its prefix.
    pub fn qualified(&self) -> Atom {
        qualified(self.prefix.get(), self.local)
    }

    /// Updates what is remembered about `id` and `class`, and records which
    /// names came and went.
    fn note_attribute(&self, local: Atom, value: &str) {
        let note = |kind: Named, name: Atom| {
            self.node.note(|node| Change::Name(node, kind, name));
        };
        if local == name::id {
            let new = Atom::new(value);
            let old = self.id.replace(new);
            if old != new {
                let both = [old, new].into_iter().filter(|name| !name.is_empty());
                both.for_each(|name| note(Named::Id, name));
            }
        } else if local == name::class {
            let words = value
                .split(['\t', '\n', '\x0c', '\r', ' '])
                .filter(|word| !word.is_empty())
                .map(Atom::new)
                .collect();
            let old = self.classes.replace(words);
            let new = self.classes.borrow();
            let gone = old.iter().filter(|name| !new.contains(name));
            let came = new.iter().filter(|name| !old.contains(name));
            gone.chain(came).for_each(|name| note(Named::Class, *name));
        }
    }
}

impl Text {
    /// Returns the characters.
    #[inline]
    pub fn data(&self) -> Ref<'_, String> {
        self.data.borrow()
    }

    /// Replaces the characters.
    pub fn set_data(&self, data: impl Into<String>) {
        *self.data.borrow_mut() = data.into();
        self.node.note(Change::Text);
    }

    /// Adds characters at the end.
    pub fn push(&self, data: &str) {
        self.data.borrow_mut().push_str(data);
        self.node.note(Change::Text);
    }
}
