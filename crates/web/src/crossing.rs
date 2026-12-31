//! Going from one document of a window to the next: what both are told about it
//! and the view transition that shows it.

use crate::bind::{Class, call};
use crate::document::info;
use crate::event;
use crate::idl::Interface;
use crate::navigation::{Entry, How, Landing};
use crate::object::data;
use crate::web::Web;
use css::sheet::RuleKind;
use dom::NodeRef;
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use std::cell::RefCell;
use std::rc::Rc;

/// How a document came to be shown.
pub struct Arrival {
    /// What was shown before, if this one may know.
    from: Option<Rc<Entry>>,
    /// The way in the words of `NavigationType`.
    kind: &'static str,
}

/// The data of a `Navigation`.
struct NavigationData {
    /// The window.
    global: Obj,
    /// The objects made for entries of the history so far.
    known: RefCell<Vec<(Rc<Entry>, Obj)>>,
}

unsafe impl Trace for NavigationData {
    fn trace(&self, marker: &mut Marker) {
        self.global.trace(marker);
        for (_, object) in &*self.known.borrow() {
            object.trace(marker);
        }
    }
}

/// The data of a `NavigationHistoryEntry`.
struct EntryData {
    /// The window it was made for.
    global: Obj,
    /// The entry.
    entry: Rc<Entry>,
}

unsafe impl Trace for EntryData {
    fn trace(&self, marker: &mut Marker) {
        self.global.trace(marker);
    }
}

/// The data of a `NavigationActivation`.
struct ActivationData {
    /// What was shown before, as a `NavigationHistoryEntry` or `null`.
    from: Value,
    /// What is shown then.
    entry: Obj,
    /// The way in the words of `NavigationType`.
    kind: &'static str,
}

unsafe impl Trace for ActivationData {
    fn trace(&self, marker: &mut Marker) {
        self.from.trace(marker);
        self.entry.trace(marker);
    }
}

/// Returns the data of a `NavigationHistoryEntry`.
///
/// # Panics
///
/// Panics if the object is none.
fn entry_of(object: &Obj) -> &EntryData {
    data::<EntryData>(object).expect("the interface was checked")
}

/// Returns the data of a `NavigationActivation`.
///
/// # Panics
///
/// Panics if the object is none.
fn activation_of(object: &Obj) -> &ActivationData {
    data::<ActivationData>(object).expect("the interface was checked")
}

/// Returns the data of a `Navigation`.
///
/// # Panics
///
/// Panics if the object is none.
fn navigation_of(object: &Obj) -> &NavigationData {
    data::<NavigationData>(object).expect("the interface was checked")
}

/// Returns a way to go to a document in the words of `NavigationType`.
fn kind_of(how: &How) -> &'static str {
    match how {
        How::Push => "push",
        How::Replace => "replace",
        How::Reload => "reload",
        How::Traverse(_) => "traverse",
    }
}

impl Web {
    /// Returns the `Navigation` of a window.
    ///
    /// # Errors
    ///
    /// Fails if the object is no window.
    pub fn navigation(&self, global: Obj) -> Result {
        self.kept(global, "navigation", || {
            self.in_realm(self.realm_of_window(global), || {
                let made = NavigationData {
                    global,
                    known: RefCell::default(),
                };
                Ok(self.new_platform(Interface::named("Navigation"), made))
            })
        })
    }

    /// Returns the `NavigationHistoryEntry` of a window for an entry, always the
    /// same one.
    fn entry_object(&self, global: Obj, entry: &Rc<Entry>) -> Result<Obj> {
        let holder = self.navigation(global)?.as_object();
        let holder = holder.expect("it was just made");
        let own = navigation_of(&holder);
        let known = own.known.borrow();
        if let Some((_, object)) = known.iter().find(|(known, _)| known.is_same(entry)) {
            return Ok(*object);
        }
        drop(known);
        let made = EntryData {
            global,
            entry: Rc::clone(entry),
        };
        let made = self.in_realm(self.realm_of_window(global), || {
            self.new_platform(Interface::named("NavigationHistoryEntry"), made)
        });
        own.known.borrow_mut().push((Rc::clone(entry), made));
        Ok(made)
    }

    /// Returns the `NavigationHistoryEntry` for what a window shows, or `null` if
    /// it has none because nothing was loaded or its origin is its own.
    fn current_entry(&self, global: Obj) -> Result {
        match self.shown_entry(global) {
            Some(entry) => Ok(self.entry_object(global, &entry)?.into()),
            None => Ok(Value::NULL),
        }
    }

    /// Makes the `NavigationActivation` for a window.
    fn new_activation(
        &self,
        global: Obj,
        from: Option<&Rc<Entry>>,
        entry: &Rc<Entry>,
        kind: &'static str,
    ) -> Result<Obj> {
        let from = match from {
            Some(from) => self.entry_object(global, from)?.into(),
            None => Value::NULL,
        };
        let entry = self.entry_object(global, entry)?;
        let made = ActivationData { from, entry, kind };
        Ok(self.new_platform(Interface::named("NavigationActivation"), made))
    }

    /// Returns the types of the view transition a document wants when it is left
    /// or shown, or nothing if it wants none.
    fn wanted_crossing(&self, document: NodeRef) -> Option<Vec<String>> {
        let looks = self.looks(document);
        let rules = looks.styles.rules(document)?;
        let rule = rules.crossing.as_ref()?;
        let RuleKind::ViewTransition(list) = &rule.kind else {
            return None;
        };
        let list = list.borrow();
        css::descriptor::crossing(&list)
    }

    /// Notes how a document came to be shown.
    pub fn note_way(&self, document: NodeRef, from: Option<Rc<Entry>>, how: &How) {
        if let Some(own) = info(document) {
            let kind = kind_of(how);
            *own.arrival.borrow_mut() = Some(Arrival { from, kind });
        }
    }

    /// Tells the document of a window that another one is about to take its
    /// place. Gives back what is to be shown, unless a view transition has to
    /// look at the document first, which goes on with it then.
    pub fn swap(&self, global: Obj, landing: Landing) -> Option<Landing> {
        let scope = self.scope_of(global).expect("the object is a window");
        let document = scope.document();
        let place = self.place(global);
        let is_told = info(document).is_some_and(|own| own.is_revealed.get());
        if !is_told || place.is_first() {
            return Some(landing);
        }
        let is_near = landing.stays_in(&self.origin_of(global));
        let is_hidden = info(document).is_some_and(|own| own.is_hidden.get());
        let is_shown = is_near && !is_hidden && landing.may_be_shown();
        let was_leaving = place.set_leaving(true);
        let object = self.in_realm(scope.realm(), || {
            let types = is_shown.then(|| self.wanted_crossing(document)).flatten();
            let object = types.map(|types| self.start_crossing(document, &types));
            let activation = is_near.then(|| {
                let from = self.shown_entry(global);
                let entry = landing.entry();
                self.new_activation(global, from.as_ref(), &entry, kind_of(landing.how()))
            });
            let activation = activation.and_then(|made| made.ok());
            let fields = [
                ("activation", activation.map_or(Value::NULL, Into::into)),
                ("viewTransition", object.map_or(Value::NULL, Into::into)),
            ];
            let interface = Interface::named("PageSwapEvent");
            let made = event::new_event(self, interface, "pageswap", 0, &fields);
            event::dispatch(self, global, made);
            object
        });
        place.set_leaving(was_leaving);
        match object {
            Some(object) if !scope.window().is_closed.get() => {
                let ticket = landing.ticket();
                let left = self.hold_landing(object, landing);
                if left.is_none() {
                    place.await_landing(ticket);
                }
                left
            }
            _ => Some(landing),
        }
    }

    /// Tells a document that it is shown for the first time and starts to show
    /// the view transition that leads to it.
    pub fn tell_reveal(&self, global: Obj, document: NodeRef) {
        let Some(own) = info(document) else {
            return;
        };
        if own.is_revealed.replace(true) {
            return;
        }
        let realm = self.realm_of_window(global);
        let object = self.in_realm(realm, || {
            let is_due = own.crossing.borrow().is_some() && !own.is_hidden.get();
            let types = is_due.then(|| self.wanted_crossing(document)).flatten();
            let Some(types) = types else {
                own.crossing.take();
                return None;
            };
            self.receive_crossing(document, &types)
        });
        self.enter(realm, || {
            let fields = [("viewTransition", object.map_or(Value::NULL, Into::into))];
            let interface = Interface::named("PageRevealEvent");
            let made = event::new_event(self, interface, "pagereveal", 0, &fields);
            event::dispatch(self, global, made);
            Ok(())
        });
        if let Some(object) = object {
            self.activate_crossing(object);
        }
    }
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "Navigation",
        &[
            call("currentEntry", |web, this, _| {
                web.current_entry(navigation_of(&this).global)
            }),
            call("entries", |web, this, _| {
                let global = navigation_of(&this).global;
                let list = web.new_array(&[]);
                for entry in web.near_entries(global) {
                    web.push(list, web.entry_object(global, &entry)?.into());
                }
                Ok(list.into())
            }),
            call("activation", |web, this, _| {
                let global = navigation_of(&this).global;
                let scope = web.scope_of(global).expect("the object is a window");
                let Some(entry) = web.shown_entry(global) else {
                    return Ok(Value::NULL);
                };
                web.kept(this, "activation", || {
                    let own = info(scope.document());
                    let arrival = own.as_ref().map(|own| own.arrival.borrow());
                    let arrival = arrival.as_ref().and_then(|own| own.as_ref());
                    let from = arrival.and_then(|own| own.from.as_ref());
                    let kind = arrival.map_or("push", |own| own.kind);
                    web.new_activation(global, from, &entry, kind)
                })
            }),
        ],
    ),
    (
        "NavigationActivation",
        &[
            call("from", |_, this, _| Ok(activation_of(&this).from)),
            call("entry", |_, this, _| Ok(activation_of(&this).entry.into())),
            call("navigationType", |web, this, _| {
                Ok(web.text(activation_of(&this).kind))
            }),
        ],
    ),
    (
        "NavigationHistoryEntry",
        &[
            call("url", |web, this, _| {
                Ok(web.text(&entry_of(&this).entry.address()))
            }),
            call("key", |web, this, _| {
                Ok(web.text(&entry_of(&this).entry.key()))
            }),
            call("id", |web, this, _| {
                Ok(web.text(&entry_of(&this).entry.id()))
            }),
            call("index", |web, this, _| {
                let own = entry_of(&this);
                let all = web.near_entries(own.global);
                let at = all.iter().position(|entry| entry.is_same(&own.entry));
                Ok(at.map_or(-1.0, |at| at as f64).into())
            }),
            call("sameDocument", |web, this, _| {
                let own = entry_of(&this);
                let shown = web.shown_entry(own.global);
                Ok(shown
                    .is_some_and(|shown| shown.shares_document(&own.entry))
                    .into())
            }),
            call("getState", |_, _, _| Ok(Value::UNDEFINED)),
        ],
    ),
];
