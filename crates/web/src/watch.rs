//! Following what happens in a page, for tools that show or drive it, and
//! worlds of their own for their programs.

use crate::document::Ready;
use crate::fetching::{Request, Response};
use crate::idl::Interface;
use crate::navigation::Opening;
use crate::object::{Head, Platform, data};
use crate::passkeys::Passkey;
use crate::web::{WINDOW, Web};
use crate::worker::Failure;
use dom::NodeRef;
use gc::{Gc, Marker, Trace};
use js::object::{Obj, Object};
use js::shape::Attributes;
use js::value::{Kind, Result, Value};
use js::vm::Realm;
use std::cell::Cell;
use std::rc::Rc;

/// Something a policy of a document forbade.
pub struct Violation {
    /// The address of what was forbidden, or `inline` or `eval`.
    pub blocked: String,
    /// The part of the policy that forbids it.
    pub directive: String,
    /// Whether it happened nevertheless.
    pub is_reported_only: bool,
}

/// Is told what happens in a page. Nothing happens by default.
#[allow(unused_variables)]
pub trait Watcher {
    /// A window got a new global object and an empty document.
    fn window_made(&self, web: &Web, global: Obj) {}
    /// A window shows a document, whose content was not read yet. There is no
    /// response for the empty one it begins with.
    fn window_shown(&self, web: &Web, global: Obj, response: Option<&Response>) {}
    /// A global object is not used anymore.
    fn window_gone(&self, web: &Web, global: Obj) {}
    /// A frame left its document.
    fn frame_gone(&self, web: &Web, global: Obj) {}
    /// A new frame shows the empty document it began with, not another one soon.
    /// It has no address if the program it was given as one may not run.
    fn stays_blank(&self, web: &Web, global: Obj, has_address: bool) {}
    /// A window asks for another document.
    fn visit_began(&self, web: &Web, global: Obj, ticket: u32, request: &Request) {}
    /// A window did not get the document it asked for, for a reason if it was a
    /// failure.
    fn visit_ended(&self, web: &Web, global: Obj, ticket: u32, why: Option<&str>) {}
    /// A window shows another part of its document.
    fn moved_inside(&self, web: &Web, global: Obj, by_history: bool) {}
    /// A document got further. Programs were told already.
    fn became(&self, web: &Web, global: Obj, ready: Ready) {}
    /// A window was opened by another one. Returns whether it has to wait
    /// before it shows anything.
    fn opened(&self, web: &Web, global: Obj, from: Obj, url: &str, how: Opening) -> bool {
        false
    }
    /// A new window waits. Returns once it does not have to anymore.
    fn holds(&self, web: &Web, global: Obj) {}
    /// The window an object stands for was closed.
    fn closed(&self, web: &Web, outer: Obj) {}
    /// A program wrote to the console.
    fn logged(&self, web: &Web, level: &str, args: &[Value]) {}
    /// A program threw something nobody handled. The promise that was rejected
    /// is there if that is how.
    fn threw(&self, web: &Web, error: Value, failure: &Failure, promise: Option<Obj>) {}
    /// The browser found something to say in the console of a window.
    fn reported(&self, web: &Web, global: Obj, source: &str, text: &str) {}
    /// A policy of a document forbade something.
    fn violated(&self, web: &Web, global: Obj, violation: &Violation) {}
    /// A window got something to be stored instead of shown.
    fn downloads(
        &self,
        web: &Web,
        global: Obj,
        request: &Request,
        response: &Response,
        name: &str,
    ) {
    }
    /// What a window was to store could not be loaded.
    fn download_failed(&self, web: &Web, global: Obj, url: &str, name: &str) {}
    /// An element wants files. Returns whether somebody takes care of that.
    fn chooses_files(&self, web: &Web, node: NodeRef) -> bool {
        false
    }
    /// An element begins to be dragged. Returns whether somebody takes care of
    /// where it goes.
    fn drags(&self, web: &Web, node: NodeRef, transfer: Obj) -> bool {
        false
    }
    /// A node was added to its parent.
    fn node_added(&self, web: &Web, node: NodeRef) {}
    /// A node was removed from a parent.
    fn node_removed(&self, web: &Web, node: NodeRef, parent: NodeRef) {}
    /// An attribute was changed, or removed if there is no value.
    fn attribute_changed(&self, web: &Web, node: NodeRef, name: &str, value: Option<&str>) {}
    /// Children of a node came or went, or its characters changed.
    fn tree_changed(&self, web: &Web, target: NodeRef, change: &crate::observer::Change) {}
    /// A text was changed.
    fn text_changed(&self, web: &Web, node: NodeRef) {}
    /// A worker was started.
    fn worker_ready(&self, web: &Web) {}
    /// A program called a function a tool gave it.
    fn called(&self, web: &Web, global: Obj, name: &str, payload: &str) {}
    /// A program sent a value over a channel a tool gave it for one of its
    /// sessions.
    fn sent(&self, web: &Web, global: Obj, session: &str, channel: &str, value: Value) {}
    /// The page asked for a picture of itself on paper.
    fn printed(&self, web: &Web, global: Obj) {}
    /// A page asks the user which account of another site to use.
    fn asks_account(&self, web: &Web) {}
    /// A page used a key of an authenticator, or got a new one.
    fn key_used(&self, web: &Web, authenticator: &str, key: &Passkey, is_new: bool) {}
}

/// The data of the global object of a world of its own, which shares the
/// document and all objects of the platform with a window.
pub struct Twin {
    /// The global object of the window.
    pub main: Obj,
    /// The realm of the world.
    pub realm: Cell<Option<Gc<Realm>>>,
    /// The name of the world.
    pub name: String,
}

unsafe impl Trace for Twin {
    fn trace(&self, marker: &mut Marker) {
        self.main.trace(marker);
        self.realm.trace(marker);
    }
}

/// Returns the global object of the window behind that of a world of its own.
#[inline]
pub fn main_of(object: Obj) -> Obj {
    match object.kind() {
        Kind::Host => data::<Twin>(&object).map_or(object, |twin| twin.main),
        _ => object,
    }
}

impl Web {
    /// Tells who follows the page something.
    pub fn tell(&self, what: impl FnOnce(&dyn Watcher)) {
        let watcher = self.watcher.borrow().clone();
        if let Some(watcher) = watcher {
            what(&*watcher);
        }
    }

    /// Asks who follows the page something; nobody says no.
    pub fn ask_watcher(&self, what: impl FnOnce(&dyn Watcher) -> bool) -> bool {
        let watcher = self.watcher.borrow().clone();
        watcher.is_some_and(|watcher| what(&*watcher))
    }

    /// Sets who follows the page.
    pub fn watch(&self, watcher: Option<Rc<dyn Watcher>>) {
        *self.watcher.borrow_mut() = watcher;
    }

    /// Returns the realm of the world with a name in a window, which is made if
    /// it is not there. Its programs see the same document but other global
    /// variables than those of the page.
    pub fn world(&self, main: Obj, name: &str) -> Gc<Realm> {
        let window = self
            .scope_of(main)
            .expect("the object is a window")
            .window();
        let known = window.worlds.borrow().iter().copied().find(|world| {
            let twin = data::<Twin>(world);
            twin.is_some_and(|twin| !name.is_empty() && twin.name == name)
        });
        if let Some(known) = known
            && let Some(realm) = data::<Twin>(&known).and_then(|twin| twin.realm.get())
        {
            return realm;
        }
        let before = self.state.realm.get();
        let realm = self.new_realm_with(|shape| {
            let platform = Platform {
                head: Head::new(WINDOW),
                data: Twin {
                    main,
                    realm: Cell::new(None),
                    name: name.to_owned(),
                },
            };
            Object::with(self, Kind::Host, shape, platform)
        });
        self.state.realm.set(before);
        let global = realm.global;
        if let Some(twin) = data::<Twin>(&global) {
            twin.realm.set(Some(realm));
        }
        if let Some(head) = crate::object::head(&main)
            && let Some(own) = crate::object::head(&global)
        {
            own.rules.set(head.rules.get());
        }
        global.set_proto(self, main.proto());
        for name in ["window", "self", "frames"] {
            self.put(global, self.key(name), global.into(), Attributes::HIDDEN);
        }
        if window.parent.get().is_none() {
            for name in ["top", "parent"] {
                self.put(global, self.key(name), global.into(), Attributes::HIDDEN);
            }
        }
        global.set_lazy(true);
        window.worlds.borrow_mut().push(global);
        realm
    }

    /// Runs a program of a tool in a realm and what is to be done after it.
    ///
    /// # Errors
    ///
    /// Returns what it throws, of which the page is not told.
    pub fn probe<R>(
        &self,
        realm: Gc<Realm>,
        body: impl FnOnce() -> Result<R>,
    ) -> std::result::Result<R, Value> {
        self.inspecting.set(self.inspecting.get() + 1);
        let result = self.nested(|| {
            let result = self.in_realm(realm, body);
            result.map_err(|_| self.take_exception())
        });
        self.checkpoint();
        self.inspecting.set(self.inspecting.get() - 1);
        result
    }

    /// Returns the number of the place a window is shown in, which stays the
    /// same while it shows other documents; for workers and what is gone that
    /// is 0.
    pub fn place_number(&self, global: Obj) -> u32 {
        let scope = self.scope_of(global);
        let window = scope.as_ref().and_then(|scope| scope.window.as_ref());
        window.map_or(0, |own| own.place.id)
    }

    /// Reports whether a window that is not closed has a document.
    pub fn is_in_window(&self, document: NodeRef) -> bool {
        self.global_for(document)
            .and_then(|global| self.scope_of(global))
            .is_some_and(|scope| !scope.window().is_closed.get())
    }

    /// Returns an interface that is there for sure.
    pub fn interface(name: &str) -> Interface {
        Interface::find(name.as_bytes()).expect("the interface is known")
    }
}
