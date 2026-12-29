//! `MutationObserver`.

use crate::bind::{Class, NEW, call};
use crate::event;
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use dom::{Atom, Namespace, NodeRef};
use gc::{List, Marker, Trace};
use js::object::Obj;
use js::string::JsStr;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use std::cell::{Cell, RefCell};

/// What an observer wants to know about.
mod want {
    #![allow(missing_docs)]
    pub const CHILDREN: u8 = 1;
    pub const ATTRIBUTES: u8 = 2;
    pub const DATA: u8 = 4;
    pub const SUBTREE: u8 = 8;
    pub const OLD_ATTRIBUTES: u8 = 16;
    pub const OLD_DATA: u8 = 32;
}

/// A node that is observed.
struct Watch {
    /// The node.
    node: NodeRef,
    /// What is wanted.
    wants: u8,
    /// The attributes that matter, or all.
    names: Option<Vec<Atom>>,
    /// The node whose observation this one goes on with after a removal.
    source: Option<NodeRef>,
}

/// The data of an observer.
struct ObserverData {
    /// The function.
    callback: Value,
    /// What is observed.
    watches: RefCell<Vec<Watch>>,
    /// Records that were not delivered yet.
    records: RefCell<Vec<Obj>>,
}

unsafe impl Trace for ObserverData {
    fn trace(&self, marker: &mut Marker) {
        self.callback.trace(marker);
        for watch in &*self.watches.borrow() {
            watch.node.trace(marker);
            watch.source.trace(marker);
        }
        self.records.borrow().trace(marker);
    }
}

/// What happened.
#[derive(Clone, Copy)]
pub enum Change<'c> {
    /// Children came or went.
    Children {
        /// Those that came.
        added: &'c [NodeRef],
        /// Those that went.
        removed: &'c [NodeRef],
        /// The one before them.
        previous: Option<NodeRef>,
        /// The one after them.
        next: Option<NodeRef>,
    },
    /// An attribute is different.
    Attribute {
        /// Its name.
        name: Atom,
        /// Its namespace.
        namespace: Namespace,
        /// The value it had.
        old: Option<&'c str>,
    },
    /// The text is different.
    Data {
        /// The text it was.
        old: &'c str,
    },
}

/// The data of a record.
struct RecordData {
    /// What kind of change it is.
    kind: &'static str,
    /// The node that changed.
    target: NodeRef,
    /// The children that came.
    added: Vec<NodeRef>,
    /// The children that went.
    removed: Vec<NodeRef>,
    /// The one before them.
    previous: Option<NodeRef>,
    /// The one after them.
    next: Option<NodeRef>,
    /// The attribute.
    name: Option<Atom>,
    /// Its namespace.
    namespace: Namespace,
    /// The value it had.
    old: Cell<Option<JsStr>>,
}

unsafe impl Trace for RecordData {
    fn trace(&self, marker: &mut Marker) {
        self.target.trace(marker);
        self.added.trace(marker);
        self.removed.trace(marker);
        self.previous.trace(marker);
        self.next.trace(marker);
        self.old.trace(marker);
    }
}

/// Returns the data of an observer.
fn observer(object: &Obj) -> &ObserverData {
    data::<ObserverData>(object).expect("the object is an observer")
}

/// Returns the data of a record.
fn record(object: &Obj) -> &RecordData {
    data::<RecordData>(object).expect("the object is a record")
}

impl Web {
    /// Lets go of the observers whose functions belong to global objects that
    /// are gone, which nothing would tell them in anymore.
    pub fn drop_observers(&self, gone: &[Obj]) {
        self.roots.observers.borrow_mut().retain(|object| {
            let callback = observer(object).callback.as_object();
            callback
                .and_then(|callback| self.realm_of(callback).ok())
                .is_none_or(|realm| !gone.contains(&realm.global))
        });
    }

    /// Tells observers about a change.
    pub fn record(&self, target: NodeRef, change: Change) {
        if !matches!(change, Change::Attribute { .. }) {
            self.tell(|watcher| watcher.tree_changed(self, target, &change));
        }
        let observers = self.roots.observers.borrow().len();
        for at in 0..observers {
            let object = self.roots.observers.borrow()[at];
            if let Some(needs_old) = wants(observer(&object), target, change) {
                let made = self.new_record(target, change, needs_old);
                observer(&object).records.borrow_mut().push(made);
                self.notify_observers_soon();
            }
        }
    }

    /// Makes a record.
    fn new_record(&self, target: NodeRef, change: Change, needs_old: bool) -> Obj {
        let text = |old: &str| js::string::Str::from_text(&self.heap, old);
        let mut made = RecordData {
            kind: "childList",
            target,
            added: Vec::new(),
            removed: Vec::new(),
            previous: None,
            next: None,
            name: None,
            namespace: Namespace::None,
            old: Cell::new(None),
        };
        match change {
            Change::Children {
                added,
                removed,
                previous,
                next,
            } => {
                made.added = added.to_vec();
                made.removed = removed.to_vec();
                made.previous = previous;
                made.next = next;
            }
            Change::Attribute {
                name,
                namespace,
                old,
            } => {
                made.kind = "attributes";
                made.name = Some(name);
                made.namespace = namespace;
                made.old.set(old.filter(|_| needs_old).map(text));
            }
            Change::Data { old } => {
                made.kind = "characterData";
                made.old.set(needs_old.then(|| text(old)));
            }
        }
        self.new_platform(Interface::named("MutationRecord"), made)
    }

    /// Keeps observing what is below a node that is taken out until observers
    /// were told.
    pub fn keep_watching(&self, node: NodeRef, parent: NodeRef) {
        for object in &*self.roots.observers.borrow() {
            let mut watches = observer(object).watches.borrow_mut();
            let mut made = Vec::new();
            for ancestor in std::iter::once(parent).chain(parent.ancestors()) {
                for watch in &*watches {
                    if watch.node == ancestor && watch.wants & want::SUBTREE != 0 {
                        made.push(Watch {
                            node,
                            wants: watch.wants,
                            names: watch.names.clone(),
                            source: Some(watch.source.unwrap_or(watch.node)),
                        });
                    }
                }
            }
            watches.append(&mut made);
        }
    }

    /// Delivers records in a microtask.
    pub fn notify_observers_soon(&self) {
        if self.notifies.replace(true) {
            return;
        }
        self.queue_microtask(
            |vm, _| {
                Web::of(vm).notify_observers();
                Ok(Value::UNDEFINED)
            },
            Vec::new(),
        );
    }

    /// Delivers records to observers and tells slots about their nodes.
    fn notify_observers(&self) {
        self.notifies.set(false);
        let observers = List::from_vec(&self.heap, self.roots.observers.borrow().clone());
        let slots = List::from_vec(&self.heap, self.roots.slots.take());
        for object in observers.iter() {
            let data = observer(object);
            data.watches
                .borrow_mut()
                .retain(|watch| watch.source.is_none());
            let records = List::from_vec(&self.heap, data.records.take());
            if records.is_empty() {
                continue;
            }
            let list = self.new_array(&[]);
            for record in records.iter() {
                self.push(list, (*record).into());
            }
            self.invoke(
                data.callback,
                (*object).into(),
                &[list.into(), (*object).into()],
            );
        }
        for slot in slots.iter() {
            event::fire_at(self, *slot, "slotchange", event::flag::BUBBLES);
        }
    }
}

/// Reports whether an observer wants to know about a change, and if so whether
/// it wants the old value.
fn wants(data: &ObserverData, target: NodeRef, change: Change) -> Option<bool> {
    let watches = data.watches.borrow();
    let mut found = None;
    for watch in &*watches {
        let is_here = watch.node == target
            || (watch.wants & want::SUBTREE != 0
                && target.ancestors().any(|node| node == watch.node));
        if !is_here {
            continue;
        }
        let (wanted, old) = match change {
            Change::Children { .. } => (watch.wants & want::CHILDREN != 0, false),
            Change::Data { .. } => (
                watch.wants & want::DATA != 0,
                watch.wants & want::OLD_DATA != 0,
            ),
            Change::Attribute {
                name, namespace, ..
            } => {
                let is_named = watch
                    .names
                    .as_ref()
                    .is_none_or(|names| namespace == Namespace::None && names.contains(&name));
                (
                    watch.wants & want::ATTRIBUTES != 0 && is_named,
                    watch.wants & want::OLD_ATTRIBUTES != 0,
                )
            }
        };
        if wanted {
            found = Some(found.unwrap_or(false) || old);
        }
    }
    found
}

/// Starts to observe a node.
fn observe(web: &Web, this: Obj, args: &[Value]) -> Result {
    let node = web.as_node(args[0]).expect("the argument was converted");
    let options = args[1];
    let given = |name: &str| web.field(options, name).as_bool();
    let filter = web.field(options, "attributeFilter").as_object();
    let old_attributes = given("attributeOldValue");
    let old_data = given("characterDataOldValue");
    let implied = old_attributes.is_some() || filter.is_some();
    let attributes = given("attributes").unwrap_or(implied);
    let text = given("characterData").unwrap_or(old_data.is_some());
    let children = given("childList") == Some(true);
    let problem = if !children && !attributes && !text {
        Some(
            "The options object must set at least one of 'attributes', 'characterData', or 'childList' to true.",
        )
    } else if !attributes && (old_attributes == Some(true) || filter.is_some()) {
        Some(
            "The options object may only ask for attributes when 'attributes' is true or not present.",
        )
    } else if !text && old_data == Some(true) {
        Some(
            "The options object may only set 'characterDataOldValue' to true when 'characterData' is true or not present.",
        )
    } else {
        None
    };
    if let Some(problem) = problem {
        return Err(web.fail(ErrorKind::Type, problem));
    }
    let mut wants = 0;
    for (on, bit) in [
        (children, want::CHILDREN),
        (attributes, want::ATTRIBUTES),
        (text, want::DATA),
        (given("subtree") == Some(true), want::SUBTREE),
        (old_attributes == Some(true), want::OLD_ATTRIBUTES),
        (old_data == Some(true), want::OLD_DATA),
    ] {
        if on {
            wants |= bit;
        }
    }
    let names = filter.map(|list| {
        let names = list.dense().iter();
        names.map(|name| Atom::new(&web.string(*name))).collect()
    });
    let mut watches = observer(&this).watches.borrow_mut();
    watches.retain(|watch| watch.source != Some(node));
    let watch = Watch {
        node,
        wants,
        names,
        source: None,
    };
    match watches.iter_mut().find(|known| known.node == node) {
        Some(known) => *known = watch,
        None => watches.push(watch),
    }
    drop(watches);
    let mut observers = web.roots.observers.borrow_mut();
    if !observers.contains(&this) {
        observers.push(this);
    }
    Ok(Value::UNDEFINED)
}

/// Returns nodes as a list that never changes.
fn nodes(
    web: &Web,
    this: Obj,
    name: &'static str,
    read: fn(&RecordData) -> &Vec<NodeRef>,
) -> Result {
    web.kept(this, name, || {
        Ok(crate::collection::fixed(web, read(record(&this)).clone()))
    })
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "MutationObserver",
        &[
            call(NEW, |web, proto, args| {
                let interface = Interface::named("MutationObserver");
                let made = ObserverData {
                    callback: args[0],
                    watches: RefCell::default(),
                    records: RefCell::default(),
                };
                Ok(web.new_platform_with(proto, interface, made).into())
            }),
            call("observe", observe),
            call("disconnect", |web, this, _| {
                let data = observer(&this);
                data.watches.borrow_mut().clear();
                data.records.borrow_mut().clear();
                web.roots
                    .observers
                    .borrow_mut()
                    .retain(|known| *known != this);
                Ok(Value::UNDEFINED)
            }),
            call("takeRecords", |web, this, _| {
                let records = List::from_vec(&web.heap, observer(&this).records.take());
                let list = web.new_array(&[]);
                for record in records.iter() {
                    web.push(list, (*record).into());
                }
                Ok(list.into())
            }),
        ],
    ),
    (
        "MutationRecord",
        &[
            call("type", |web, this, _| Ok(web.text(record(&this).kind))),
            call("target", |web, this, _| Ok(web.wrap(record(&this).target))),
            call("addedNodes", |web, this, _| {
                nodes(web, this, "added", |record| &record.added)
            }),
            call("removedNodes", |web, this, _| {
                nodes(web, this, "removed", |record| &record.removed)
            }),
            call("previousSibling", |web, this, _| {
                Ok(web.wrap_or_null(record(&this).previous))
            }),
            call("nextSibling", |web, this, _| {
                Ok(web.wrap_or_null(record(&this).next))
            }),
            call("attributeName", |web, this, _| {
                Ok(web.optional(record(&this).name.map(Atom::as_str)))
            }),
            call("attributeNamespace", |web, this, _| {
                let url = record(&this).namespace.url();
                Ok(web.optional(Some(url).filter(|url| !url.is_empty())))
            }),
            call("oldValue", |_, this, _| {
                Ok(record(&this).old.get().map_or(Value::NULL, Value::from))
            }),
        ],
    ),
];
