//! View transitions: a change of a page that is made between two looks at it.
//! The looks themselves are not drawn; programs see the order in which things
//! happen.

use crate::bind::{Class, call};
use crate::document::{info, root_element};
use crate::idl::Interface;
use crate::iterate::STORE;
use crate::object::data;
use crate::web::Web;
use css::{Property, Word};
use dom::{Kind, NodeRef};
use gc::{Gc, Marker, Trace};
use js::PromiseData;
use js::object::Obj;
use js::value::{Result, Value};
use std::cell::Cell;
use std::collections::HashSet;
use std::time::Duration;

/// How long the change from one look to the other takes.
const DURATION: Duration = Duration::from_millis(250);

/// How far a transition is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// The page was not looked at yet.
    Pending,
    /// The old look is known and the change is to be made.
    Captured,
    /// The change is made and the transition is shown.
    Animating,
    /// It is over or was skipped.
    Done,
}

/// The data of a `ViewTransition`.
struct TransitionData {
    /// The document, or the element of a transition of a part of it.
    scope: NodeRef,
    /// The function that changes the page, or `undefined`.
    callback: Value,
    /// The `ViewTransitionTypeSet`.
    types: Obj,
    /// The promise that the change is made.
    updated: Obj,
    /// The promise that the transition is ready to be shown.
    ready: Obj,
    /// The promise that it is over.
    finished: Obj,
    /// How far it is.
    phase: Cell<Phase>,
    /// Whether the function that changes the page was called.
    is_called: Cell<bool>,
    /// Whether the change was made, and if it failed with what.
    outcome: Cell<Option<std::result::Result<(), Value>>>,
    /// How many promises of the page it still waits for.
    waits: Cell<u32>,
    /// Whether the time it is shown for has passed.
    is_shown: Cell<bool>,
}

unsafe impl Trace for TransitionData {
    fn trace(&self, marker: &mut Marker) {
        self.scope.trace(marker);
        self.callback.trace(marker);
        self.types.trace(marker);
        self.updated.trace(marker);
        self.ready.trace(marker);
        self.finished.trace(marker);
        if let Some(Err(error)) = self.outcome.get() {
            error.trace(marker);
        }
    }
}

/// The data of a `ViewTransitionTypeSet`.
struct TypesData {
    /// The `Set` with the types.
    store: Obj,
}

unsafe impl Trace for TypesData {
    fn trace(&self, marker: &mut Marker) {
        self.store.trace(marker);
    }
}

/// Returns the data of a `ViewTransition`.
///
/// # Panics
///
/// Panics if the object is none.
fn transition(object: &Obj) -> &TransitionData {
    data::<TransitionData>(object).expect("the interface was checked")
}

/// Reports whether an element is what a scope stands for.
fn is_scope_of(scope: NodeRef, node: NodeRef) -> bool {
    scope == node || scope.kind() == Kind::Document && root_element(scope) == Some(node)
}

/// Returns the scope of transitions that a document or element starts.
fn scope_for(node: NodeRef) -> NodeRef {
    let document = node.owner();
    match root_element(document) == Some(node) {
        true => document,
        false => node,
    }
}

impl Web {
    /// Returns the transition of a document or element that is not over.
    fn active_transition(&self, scope: NodeRef) -> Option<Obj> {
        let info = info(scope.owner())?;
        let list = info.transitions.borrow();
        list.iter()
            .copied()
            .find(|object| transition(object).scope == scope)
    }

    /// Reports whether an element has a transition that is not over, and if
    /// types are given, one with any of them.
    pub fn has_transition(&self, node: NodeRef, types: Option<&[dom::Atom]>) -> bool {
        let Some(info) = info(node.owner()) else {
            return false;
        };
        let list = info.transitions.borrow();
        list.iter().any(|object| {
            let own = transition(object);
            if !is_scope_of(own.scope, node) {
                return false;
            }
            let Some(types) = types else { return true };
            let set = data::<TypesData>(&own.types).expect("it was made with it");
            let entries = self.collection_entries(set.store);
            entries.is_some_and(|(_, entries)| {
                entries.iter().any(|(key, _)| {
                    let name = self.string(*key);
                    types.iter().any(|wanted| wanted.as_str() == name)
                })
            })
        })
    }

    /// Reports whether two shown elements of a scope have the same
    /// `view-transition-name`.
    fn has_double_names(&self, scope: NodeRef) -> bool {
        let start = match scope.kind() {
            Kind::Document => root_element(scope),
            _ => Some(scope),
        };
        let mut names = HashSet::new();
        let mut waiting: Vec<NodeRef> = start.into_iter().collect();
        while let Some(node) = waiting.pop() {
            if node.kind() != Kind::Element {
                continue;
            }
            let style = self.style_of(node);
            if style.get(Property::DISPLAY).is(Word::NONE) {
                continue;
            }
            let name = style.get(Property::VIEW_TRANSITION_NAME).to_string();
            if !["none", "auto", "match-element"].contains(&name.as_str()) && !names.insert(name) {
                return true;
            }
            waiting.extend(node.children());
        }
        false
    }

    /// Starts a transition of a document or element, given what
    /// `startViewTransition` was called with. Returns the `ViewTransition`.
    ///
    /// # Errors
    ///
    /// Fails when reading the options does.
    fn start_view_transition(&self, node: NodeRef, options: Value) -> Result {
        let is_function = options.as_object().is_some_and(|own| own.is_callable());
        let (callback, types) = match options.as_object() {
            Some(_) if is_function => (options, Value::UNDEFINED),
            Some(_) => (self.field(options, "update"), self.field(options, "types")),
            None => (Value::UNDEFINED, Value::UNDEFINED),
        };
        let store = self.new_collection(false);
        if let Some(list) = types.as_object() {
            for kind in list.dense().iter() {
                self.add_entry(store, *kind, *kind);
            }
        }
        let set = self.new_platform(
            Interface::named("ViewTransitionTypeSet"),
            TypesData { store },
        );
        let scope = scope_for(node);
        let made = self.new_platform(
            Interface::named("ViewTransition"),
            TransitionData {
                scope,
                callback,
                types: set,
                updated: self.new_promise(),
                ready: self.new_promise(),
                finished: self.new_promise(),
                phase: Cell::new(Phase::Pending),
                is_called: Cell::new(false),
                outcome: Cell::new(None),
                waits: Cell::new(0),
                is_shown: Cell::new(false),
            },
        );
        let document = node.owner();
        let is_hidden =
            info(document).is_none_or(|info| info.is_hidden.get() || info.global.get().is_none());
        let refusal = if is_hidden {
            Some("The document is hidden")
        } else if scope.kind() != Kind::Document
            && !(crate::node::is_connected(scope) && self.is_rendered(scope))
        {
            Some("The element is not rendered")
        } else {
            None
        };
        if let Some(message) = refusal {
            self.refuse_transition(made, "InvalidStateError", message);
            return Ok(made.into());
        }
        while let Some(old) = self.active_transition(scope) {
            self.refuse_transition(old, "AbortError", "Another transition started");
        }
        if let Some(info) = info(document) {
            info.transitions.borrow_mut().push(made);
            crate::info::bump();
            self.want_frame();
        }
        Ok(made.into())
    }

    /// Skips a transition with a `DOMException`.
    fn refuse_transition(&self, object: Obj, name: &str, message: &str) {
        let error = crate::error::new_exception(self, name, message);
        self.skip_transition(object, error.into());
    }

    /// Takes a transition out of those that are not over.
    fn end_transition(&self, object: Obj) {
        let own = transition(&object);
        own.phase.set(Phase::Done);
        if let Some(info) = info(own.scope.owner()) {
            info.transitions.borrow_mut().retain(|one| *one != object);
            crate::info::bump();
        }
    }

    /// Ends a transition early, for a reason it is not ready.
    fn skip_transition(&self, object: Obj, reason: Value) {
        let own = transition(&object);
        if own.phase.get() == Phase::Done {
            return;
        }
        self.end_transition(object);
        self.reject_promise(own.ready, reason);
        if !own.is_called.get() {
            self.queue_update(object);
        } else {
            self.finish_skipped(object);
        }
    }

    /// Keeps the promise that a skipped transition is over, once the change of
    /// the page is made.
    fn finish_skipped(&self, object: Obj) {
        let own = transition(&object);
        match own.outcome.get() {
            Some(Ok(())) => self.resolve_promise(own.finished, Value::UNDEFINED),
            Some(Err(error)) => self.reject_promise(own.finished, error),
            None => {}
        }
    }

    /// Calls the function that changes the page in a task of its own.
    fn queue_update(&self, object: Obj) {
        self.queue_task(vec![object.erase()], |web, held| {
            let object: Obj = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            web.update_page(object);
        });
    }

    /// Calls the function that changes the page, once.
    fn update_page(&self, object: Obj) {
        let own = transition(&object);
        if own.is_called.replace(true) {
            return;
        }
        let realm = self.realm_for(own.scope);
        self.enter(realm, || -> Result<()> {
            let result = match own.callback.as_object() {
                Some(function) if function.is_callable() => {
                    self.call(own.callback, Value::UNDEFINED, &[])
                }
                _ => Ok(Value::UNDEFINED),
            };
            let promise = match result.and_then(|value| self.promise_of(value)) {
                Ok(promise) => promise,
                Err(_) => {
                    let error = self.take_exception();
                    let promise = self.new_promise();
                    if let Some(data) = promise.data::<PromiseData>() {
                        data.set_handled();
                    }
                    self.reject_promise(promise, error);
                    promise
                }
            };
            let held = crate::streams::held([object.into()]);
            self.when_settled(promise, held, |vm, result, held| {
                let web = Web::of(vm);
                let object = held[0].as_object().expect("it was kept");
                web.page_updated(object, result.map(drop));
            });
            Ok(())
        });
    }

    /// Goes on after the page was changed or changing it failed.
    fn page_updated(&self, object: Obj, outcome: std::result::Result<(), Value>) {
        let own = transition(&object);
        own.outcome.set(Some(outcome));
        match outcome {
            Ok(()) => self.resolve_promise(own.updated, Value::UNDEFINED),
            Err(error) => self.reject_promise(own.updated, error),
        }
        if own.phase.get() == Phase::Done {
            return self.finish_skipped(object);
        }
        if let Err(error) = outcome {
            return self.skip_transition(object, error);
        }
        if self.has_double_names(own.scope) {
            let message = "Two elements have the same view-transition-name";
            return self.refuse_transition(object, "InvalidStateError", message);
        }
        own.phase.set(Phase::Animating);
        self.resolve_promise(own.ready, Value::UNDEFINED);
        self.queue_timer(DURATION, 0, vec![object.erase()], |web, held| {
            let object: Obj = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            let own = transition(&object);
            own.is_shown.set(true);
            web.enter(web.realm_for(own.scope), || -> Result<()> {
                web.finish_transition(object);
                Ok(())
            });
        });
    }

    /// Ends a transition that was shown long enough and waits for nothing.
    fn finish_transition(&self, object: Obj) {
        let own = transition(&object);
        if own.phase.get() == Phase::Animating && own.is_shown.get() && own.waits.get() == 0 {
            self.end_transition(object);
            self.resolve_promise(own.finished, Value::UNDEFINED);
        }
    }

    /// Looks at the pages whose transitions wait for that.
    pub fn run_transitions(&self, document: NodeRef) {
        let Some(info) = info(document) else {
            return;
        };
        let waiting = info.transitions.borrow().clone();
        for object in waiting {
            let own = transition(&object);
            if own.phase.get() != Phase::Pending {
                continue;
            }
            if self.has_double_names(own.scope) {
                let message = "Two elements have the same view-transition-name";
                self.refuse_transition(object, "InvalidStateError", message);
            } else {
                own.phase.set(Phase::Captured);
                self.queue_update(object);
            }
        }
    }
}

/// Returns the `ViewTransition` of a document or element that is not over, or
/// `null`.
fn active(web: &Web, this: Obj, _: &[Value]) -> Result {
    let scope = scope_for(web.node(this));
    Ok(web.active_transition(scope).map_or(Value::NULL, Into::into))
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "Document Element",
        &[
            call("startViewTransition", |web, this, args| {
                web.start_view_transition(web.node(this), args[0])
            }),
            call("activeViewTransition", active),
        ],
    ),
    (
        "ViewTransition",
        &[
            call("updateCallbackDone", |_, this, _| {
                Ok(transition(&this).updated.into())
            }),
            call("ready", |_, this, _| Ok(transition(&this).ready.into())),
            call("finished", |_, this, _| {
                Ok(transition(&this).finished.into())
            }),
            call("types", |_, this, _| Ok(transition(&this).types.into())),
            call("transitionRoot", |web, this, _| {
                let scope = transition(&this).scope;
                let element = match scope.kind() {
                    Kind::Document => root_element(scope),
                    _ => Some(scope),
                };
                Ok(web.wrap_or_null(element))
            }),
            call("skipTransition", |web, this, _| {
                if let Some(data) = transition(&this).ready.data::<PromiseData>()
                    && transition(&this).phase.get() != Phase::Done
                {
                    data.set_handled();
                }
                web.refuse_transition(this, "AbortError", "The transition was skipped");
                Ok(Value::UNDEFINED)
            }),
            call("waitUntil", |web, this, args| {
                let own = transition(&this);
                if own.phase.get() == Phase::Done {
                    return Ok(Value::UNDEFINED);
                }
                let promise = web.promise_of(args[0])?;
                own.waits.set(own.waits.get() + 1);
                let held = crate::streams::held([this.into()]);
                web.when_settled(promise, held, |vm, _, held| {
                    let web = Web::of(vm);
                    let object = held[0].as_object().expect("it was kept");
                    let own = transition(&object);
                    own.waits.set(own.waits.get() - 1);
                    web.finish_transition(object);
                });
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
    (
        "ViewTransitionTypeSet",
        &[call(STORE, |_, this, _| {
            let own = data::<TypesData>(&this).expect("the interface was checked");
            Ok(own.store.into())
        })],
    ),
];
