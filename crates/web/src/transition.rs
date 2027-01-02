//! View transitions: a change of a page that is made between two looks at it.
//! What takes part in it is shown as pictures that go from the old look to the
//! new one.

use crate::bind::{Class, call};
use crate::capture::{Taken, look_again, parts_of};
use crate::document::{info, root_element};
use crate::idl::Interface;
use crate::iterate::STORE;
use crate::navigation::Landing;
use crate::object::data;
use crate::scene::Scene;
use crate::web::Web;
use css::stage::{Part, Parts};
use dom::{Atom, FastMap, Kind, NodeRef};
use gc::{Gc, List, Marker, Trace};
use js::PromiseData;
use js::object::Obj;
use js::value::{Result, Value};
use layout::View;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// How long a page may take to change before the transition is given up.
const PATIENCE: Duration = Duration::from_secs(4);

/// How far a transition is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// The page was not looked at yet.
    Pending,
    /// The old look is known and the change is to be made.
    Captured,
    /// The change is made and the page is about to be looked at again.
    Changed,
    /// The transition is shown.
    Animating,
    /// It is over or was skipped.
    Done,
}

/// The data of a `ViewTransition`.
struct TransitionData {
    /// The document, or the element of a transition of a part of it.
    scope: NodeRef,
    /// The document it was started in.
    document: NodeRef,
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
    /// Whether it will be over with the next task.
    is_ending: Cell<bool>,
    /// The timer that gives it up, or 0.
    timer: Cell<u32>,
    /// The size of the window when the page was looked at first.
    window: Cell<(f64, f64)>,
    /// The size the content of the element it is for had then.
    held: Cell<Option<(f64, f64)>>,
    /// What took part in it as it was.
    old: RefCell<Vec<Taken>>,
    /// What takes part in it as it is.
    new: RefCell<Vec<Taken>>,
    /// The pictures of what took part as it was.
    pictures: RefCell<FastMap<Atom, render::Picture>>,
    /// The picture of the element it is for while the page is changed.
    frozen: RefCell<Option<render::Picture>>,
    /// The page as it is shown while it is changed.
    frame: RefCell<Option<Rc<View>>>,
    /// The pseudo-elements while it is shown.
    parts: RefCell<Option<Rc<Parts>>>,
    /// The versions of the page when it was looked at last.
    seen: Cell<Option<[u64; 3]>>,
    /// What is to be shown in place of the document once it was looked at.
    landing: RefCell<Option<Landing>>,
    /// What the next document gets.
    crossing: RefCell<Option<Crossing>>,
    /// When it was started, there or in the document before.
    began: Cell<Instant>,
}

unsafe impl Trace for TransitionData {
    fn trace(&self, marker: &mut Marker) {
        self.document.trace(marker);
        self.scope.trace(marker);
        self.callback.trace(marker);
        self.types.trace(marker);
        self.updated.trace(marker);
        self.ready.trace(marker);
        self.finished.trace(marker);
        if let Some(Err(error)) = self.outcome.get() {
            error.trace(marker);
        }
        for own in self.old.borrow().iter().chain(&*self.new.borrow()) {
            own.node.trace(marker);
        }
        if let Some(crossing) = &*self.crossing.borrow() {
            crossing.trace(marker);
        }
        if let Some(view) = &*self.frame.borrow() {
            view.tree
                .boxes
                .iter()
                .for_each(|own| own.node.trace(marker));
        }
    }
}

/// What a document leaves for a view transition to the one after it.
pub struct Crossing {
    /// What took part in it.
    old: Vec<Taken>,
    /// The pictures of that.
    pictures: FastMap<Atom, render::Picture>,
    /// The size of the window.
    window: (f64, f64),
    /// When it was started.
    began: Instant,
}

unsafe impl Trace for Crossing {
    fn trace(&self, marker: &mut Marker) {
        for own in &self.old {
            own.node.trace(marker);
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

/// Returns the versions of what the look of a document depends on.
fn versions(document: NodeRef) -> [u64; 3] {
    [
        crate::document::document_of(document).version.get(),
        crate::info::version(),
        crate::motion::version(),
    ]
}

/// Returns the place of a pseudo-element of a view transition in the order of
/// their tree.
pub fn rank(node: NodeRef, part: Part, name: Option<Atom>) -> usize {
    let Some(info) = info(node.owner()) else {
        return 0;
    };
    let list = info.transitions.borrow();
    let mut own = list
        .iter()
        .map(transition)
        .filter(|own| is_scope_of(own.scope, node));
    own.find_map(|own| Some(own.parts.borrow().as_ref()?.rank(part, name)))
        .unwrap_or(0)
}

impl TransitionData {
    /// Returns the element it is for, unless that is the root.
    fn element(&self) -> Option<NodeRef> {
        (self.scope.kind() != Kind::Document).then_some(self.scope)
    }

    /// Forgets what is only needed until it is over.
    fn clear(&self) {
        self.old.take();
        self.new.take();
        self.pictures.take();
        self.frozen.take();
        self.frame.take();
        self.parts.take();
        self.held.set(None);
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
            let is_usable = |name: &str| {
                !name.eq_ignore_ascii_case("none") && !name.to_ascii_lowercase().starts_with("-ua-")
            };
            let set = data::<TypesData>(&own.types).expect("it was made with it");
            let entries = self.collection_entries(set.store);
            entries.is_some_and(|(_, entries)| {
                entries.iter().any(|(key, _)| {
                    let name = self.string(*key);
                    types
                        .iter()
                        .any(|wanted| wanted.as_str() == name && is_usable(&name))
                })
            })
        })
    }

    /// Reports whether an element has a transition that is not over and not
    /// the given one.
    pub fn has_other_transition(&self, node: NodeRef, own: Obj) -> bool {
        info(node.owner()).is_some_and(|info| {
            let list = info.transitions.borrow();
            list.iter()
                .any(|object| *object != own && transition(object).scope == node)
        })
    }

    /// Reports whether an element is shown by a transition that is not the
    /// given one.
    pub fn is_captured(&self, node: NodeRef, own: Obj) -> bool {
        info(node.owner()).is_some_and(|info| {
            let list = info.transitions.borrow();
            list.len() > 1
                && list.iter().any(|object| {
                    let other = transition(object);
                    let new = other.new.borrow();
                    *object != own
                        && other.phase.get() == Phase::Animating
                        && new.iter().any(|taken| taken.node == node)
                })
        })
    }

    /// Reports whether transitions of a document are not over: any, or with
    /// `is_shown` those that are shown, or else those of elements.
    pub fn has_transitions(&self, document: NodeRef, is_shown: bool) -> bool {
        info(document).is_some_and(|info| {
            let list = info.transitions.borrow();
            list.iter().any(|object| {
                let own = transition(object);
                match is_shown {
                    true => own.phase.get() == Phase::Animating,
                    false => own.element().is_some(),
                }
            })
        })
    }

    /// Reports whether an element that is not the root has a transition of its
    /// own that is not over.
    pub fn is_scope(&self, node: NodeRef) -> bool {
        info(node.owner()).is_some_and(|info| {
            let list = info.transitions.borrow();
            !list.is_empty() && list.iter().any(|object| transition(object).scope == node)
        })
    }

    /// Returns the size the content of an element keeps while the page is
    /// changed for its transition.
    pub fn held_size(&self, node: NodeRef) -> Option<(f64, f64)> {
        let info = info(node.owner())?;
        let list = info.transitions.borrow();
        let mut own = list.iter().map(transition).filter(|own| own.scope == node);
        own.find_map(|own| own.held.get())
    }

    /// Returns the pseudo-elements of the transition of an element while it is
    /// shown.
    pub fn parts_of(&self, node: NodeRef) -> Option<Rc<Parts>> {
        let info = info(node.owner())?;
        let list = info.transitions.borrow();
        let mut own = list
            .iter()
            .map(transition)
            .filter(|own| is_scope_of(own.scope, node));
        own.find_map(|own| own.parts.borrow().clone())
    }

    /// Returns the picture the transition of an element has of something with a
    /// name, as that was before.
    pub fn old_picture(&self, node: NodeRef, name: Atom) -> Option<render::Picture> {
        let info = info(node.owner())?;
        let list = info.transitions.borrow();
        let mut own = list
            .iter()
            .map(transition)
            .filter(|own| is_scope_of(own.scope, node));
        own.find_map(|own| own.pictures.borrow().get(&name).cloned())
    }

    /// Returns how many pixels the pictures of all transitions of a document have.
    pub fn pictured_pixels(&self, document: NodeRef) -> f64 {
        let count = |picture: &render::Picture| {
            f64::from(picture.surface.width) * f64::from(picture.surface.height)
        };
        info(document).map_or(0.0, |info| {
            let list = info.transitions.borrow();
            let all = list.iter().map(transition).map(|own| {
                let pictures: f64 = own.pictures.borrow().values().map(count).sum();
                pictures + own.frozen.borrow().as_ref().map_or(0.0, count)
            });
            all.sum()
        })
    }

    /// Returns the picture of an element as it was before the page is changed for
    /// its transition.
    pub fn frozen_picture(&self, node: NodeRef) -> Option<render::Picture> {
        let info = info(node.owner())?;
        let list = info.transitions.borrow();
        let mut own = list.iter().map(transition).filter(|own| own.scope == node);
        own.find_map(|own| own.frozen.borrow().clone())
    }

    /// Reports whether a document must not be drawn or moved on because it is
    /// changed for a transition.
    pub fn is_paused(&self, document: NodeRef) -> bool {
        info(document).is_some_and(|info| {
            let list = info.transitions.borrow();
            list.iter().any(|object| {
                let own = transition(object);
                own.phase.get() == Phase::Captured && own.element().is_none()
            })
        })
    }

    /// Returns the boxes of a document that are shown while it is changed for a
    /// transition.
    pub fn paused_view(&self, document: NodeRef) -> Option<Rc<View>> {
        let info = info(document)?;
        let list = info.transitions.borrow();
        list.iter()
            .find_map(|object| transition(object).frame.borrow().clone())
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
        let list = types.as_object();
        let kinds = list.map_or_else(Vec::new, |list| list.dense().to_vec());
        let scope = scope_for(node);
        let document = node.owner();
        let made = self.new_transition(scope, callback, &kinds);
        let own = info(document);
        let global = own.and_then(|info| info.global.get());
        let refusal = if global.is_none_or(|global| self.is_gone(global)) {
            Some(("AbortError", "The document is not shown any more"))
        } else if own.is_none_or(|info| info.is_hidden.get()) {
            Some(("InvalidStateError", "The document is hidden"))
        } else if scope.kind() != Kind::Document
            && !(crate::node::is_connected(scope) && self.is_rendered(scope))
        {
            Some(("InvalidStateError", "The element is not rendered"))
        } else {
            None
        };
        if let Some((name, message)) = refusal {
            self.refuse_transition(made, name, message);
            return Ok(made.into());
        }
        self.enter_transition(made);
        Ok(made.into())
    }

    /// Makes a `ViewTransition` in the current realm for a document or element,
    /// with the function that changes the page and the types.
    fn new_transition(&self, scope: NodeRef, callback: Value, kinds: &[Value]) -> Obj {
        let store = self.new_collection(false);
        for kind in kinds {
            self.add_entry(store, *kind, *kind);
        }
        let types = self.new_platform(
            Interface::named("ViewTransitionTypeSet"),
            TypesData { store },
        );
        let document = match scope.kind() {
            Kind::Document => scope,
            _ => scope.owner(),
        };
        let made = TransitionData {
            scope,
            document,
            callback,
            types,
            updated: self.new_promise(),
            ready: self.new_promise(),
            finished: self.new_promise(),
            phase: Cell::new(Phase::Pending),
            is_called: Cell::new(false),
            outcome: Cell::new(None),
            waits: Cell::new(0),
            is_ending: Cell::new(false),
            timer: Cell::new(0),
            window: Cell::default(),
            held: Cell::new(None),
            old: RefCell::default(),
            new: RefCell::default(),
            pictures: RefCell::default(),
            frozen: RefCell::default(),
            frame: RefCell::default(),
            parts: RefCell::default(),
            seen: Cell::new(None),
            landing: RefCell::default(),
            crossing: RefCell::default(),
            began: Cell::new(Instant::now()),
        };
        self.new_platform(Interface::named("ViewTransition"), made)
    }

    /// Adds a transition to those that are not over, in place of another one of
    /// the same document or element.
    fn enter_transition(&self, object: Obj) {
        let own = transition(&object);
        while let Some(old) = self.active_transition(own.scope) {
            self.refuse_transition(old, "AbortError", "Another transition started");
        }
        if let Some(info) = info(own.document) {
            info.transitions.borrow_mut().push(object);
            self.hears_motion.set(true);
            crate::info::bump();
            self.want_frame();
        }
    }

    /// Makes a transition between documents, with its types, in the current
    /// realm.
    fn new_crossing(&self, document: NodeRef, types: &[String]) -> Obj {
        let mut kinds = self.hold(Vec::new());
        for kind in types {
            kinds.push(self.text(kind));
        }
        let made = self.new_transition(document, Value::UNDEFINED, &kinds);
        if let Some(data) = transition(&made).ready.data::<PromiseData>() {
            data.set_handled();
        }
        self.enter_transition(made);
        made
    }

    /// Starts a transition in a document that is about to be replaced. Returns
    /// the `ViewTransition`.
    pub fn start_crossing(&self, document: NodeRef, types: &[String]) -> Obj {
        let made = self.new_crossing(document, types);
        self.start_patience(made);
        made
    }

    /// Keeps what is to be shown until a transition looked at the document that
    /// is there. Gives it back if the transition was skipped.
    pub fn hold_landing(&self, object: Obj, landing: Landing) -> Option<Landing> {
        let own = transition(&object);
        if own.phase.get() == Phase::Done {
            return Some(landing);
        }
        *own.landing.borrow_mut() = Some(landing);
        None
    }

    /// Goes on with what is to be shown in place of the document of a
    /// transition, in a task of its own.
    fn land(&self, object: Obj) {
        let own = transition(&object);
        let global = info(own.document).and_then(|info| info.global.get());
        let Some((landing, global)) = own.landing.take().zip(global) else {
            return;
        };
        self.queue_task(vec![global.erase(), object.erase()], move |web, held| {
            let global: Obj = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            let object: Obj = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
            web.arrive_late(global, landing, object);
        });
    }

    /// Skips a transition to a document that is not shown after all.
    pub fn give_up_crossing(&self, object: Obj) {
        self.enter(self.realm_for(transition(&object).document), || {
            let message = "Something else is shown";
            self.refuse_transition(object, "AbortError", message);
            Ok(())
        });
    }

    /// Ends a transition in a document that is left and puts aside what the next
    /// document gets.
    pub fn leave_crossing(&self, object: Obj) {
        let own = transition(&object);
        if own.phase.get() == Phase::Captured {
            *own.crossing.borrow_mut() = Some(Crossing {
                old: own.old.take(),
                pictures: own.pictures.take(),
                window: own.window.get(),
                began: own.began.get(),
            });
        }
        self.give_up_crossing(object);
    }

    /// Gives a new document what a transition in the one before left for it.
    pub fn hand_over(&self, object: Obj, document: NodeRef) {
        let crossing = transition(&object).crossing.take();
        if let Some(info) = info(document).filter(|_| crossing.is_some()) {
            *info.crossing.borrow_mut() = crossing;
            self.want_frame();
        }
    }

    /// Makes the transition that leads to a document from what the one before
    /// left, unless that is too long ago.
    pub fn receive_crossing(&self, document: NodeRef, types: &[String]) -> Option<Obj> {
        let info = info(document)?;
        let began = info.crossing.borrow().as_ref()?.began;
        if began.elapsed() > PATIENCE {
            info.crossing.take();
            return None;
        }
        let made = self.new_crossing(document, types);
        let own = transition(&made);
        let crossing = info.crossing.take()?;
        *own.old.borrow_mut() = crossing.old;
        *own.pictures.borrow_mut() = crossing.pictures;
        own.window.set(crossing.window);
        own.phase.set(Phase::Captured);
        Some(made)
    }

    /// Shows a transition that leads to a document, unless it was skipped.
    pub fn activate_crossing(&self, object: Obj) {
        let own = transition(&object);
        if own.phase.get() != Phase::Captured || own.is_called.replace(true) {
            return;
        }
        self.enter(self.realm_for(own.document), || {
            self.page_updated(object, Ok(()));
            Ok(())
        });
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
        self.stop_patience(own);
        own.clear();
        if let Some(info) = info(own.document) {
            info.transitions.borrow_mut().retain(|one| *one != object);
            crate::info::bump();
            self.want_frame();
        }
        self.land(object);
    }

    /// Stops the timer that gives a transition up.
    fn stop_patience(&self, own: &TransitionData) {
        let timer = own.timer.replace(0);
        if timer != 0 {
            self.stop_timer(timer);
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

    /// Reports whether the window that a function was made in is gone.
    fn is_abandoned(&self, function: Obj) -> bool {
        let realm = self.realm_of(function);
        realm.is_ok_and(|realm| self.is_gone(realm.global))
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
                Some(function) if self.is_abandoned(function) => {
                    Err(self.fail_dom("AbortError", "The document of the function is gone"))
                }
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
        own.phase.set(Phase::Changed);
        self.show_transition(object);
    }

    /// Looks at the changed page and starts to show a transition.
    fn show_transition(&self, object: Obj) {
        let own = transition(&object);
        self.stop_patience(own);
        own.held.set(None);
        own.frozen.take();
        own.frame.take();
        crate::info::bump();
        let taken = self.look_at(object, |scene, view| {
            if own.window.get() != window_of(view) && own.element().is_none() {
                return Err("The size of the window changed");
            }
            self.take_named(scene, view, own.element(), object)
        });
        let taken = match taken {
            Ok(taken) => taken,
            Err(message) => return self.refuse_transition(object, "InvalidStateError", message),
        };
        *own.new.borrow_mut() = taken;
        self.make_parts(own);
        own.phase.set(Phase::Animating);
        if let Some(info) = info(own.document) {
            info.motion.is_used.set(true);
        }
        crate::info::bump();
        self.resolve_promise(own.ready, Value::UNDEFINED);
        self.want_frame();
    }

    /// Makes the pseudo-elements of a transition for what is known about it.
    fn make_parts(&self, own: &TransitionData) {
        let parts = parts_of(&own.old.borrow(), &own.new.borrow(), own.element());
        *own.parts.borrow_mut() = Some(Rc::new(parts));
        crate::info::bump();
    }

    /// Lays out the document of a transition and looks at it, unless what the
    /// transition is for cannot have one any more.
    fn look_at<R>(
        &self,
        object: Obj,
        look: impl FnOnce(&Scene<'_>, &View) -> std::result::Result<R, &'static str>,
    ) -> std::result::Result<R, &'static str> {
        const GONE: &str = "The element is not rendered";
        let own = transition(&object);
        let is_moved = own.element().is_some_and(|element| {
            element.owner() != own.document
                || !crate::node::is_connected(element)
                || root_element(own.document) == Some(element)
        });
        if is_moved {
            return Err(GONE);
        }
        let (scene, view) = self.view_of(own.document).ok_or(GONE)?;
        if let Some(element) = own.element() {
            let id = view.box_of(element).ok_or(GONE)?;
            let shown = &view.tree[id];
            if shown.is_inline_box() || is_inside_table(&shown.kind) {
                return Err("The element cannot hold its layout");
            }
        }
        look(&scene, &view)
    }

    /// Takes the old look of what takes part in a transition.
    fn capture(&self, object: Obj) {
        let own = transition(&object);
        let taken = self.look_at(object, |scene, view| {
            let taken = self.take_named(scene, view, own.element(), object)?;
            own.window.set(window_of(view));
            if !self.is_unseen.get() {
                let is_framed = self.frame_around(own.document).is_some();
                let base = if is_framed { [0; 4] } else { [255; 4] };
                *own.pictures.borrow_mut() = self.picture_taken(scene, view, base, &taken);
                if let Some(element) = own.element() {
                    *own.frozen.borrow_mut() = self.picture_scope(scene, view, element);
                }
            }
            let spot = own.element().and_then(|element| view.first_spot(element));
            own.held.set(spot.map(|spot| {
                let size = view.spot(spot).fragment.content_box().size;
                (size.width.to_f64(), size.height.to_f64())
            }));
            Ok(taken)
        });
        let taken = match taken {
            Ok(taken) => taken,
            Err(message) => return self.refuse_transition(object, "InvalidStateError", message),
        };
        *own.old.borrow_mut() = taken;
        if !self.is_unseen.get() && own.element().is_none() {
            *own.frame.borrow_mut() = self.view_of(own.document).map(|(_, view)| view);
        }
        own.phase.set(Phase::Captured);
        crate::info::bump();
        if own.landing.borrow().is_some() {
            return self.land(object);
        }
        self.queue_update(object);
        self.start_patience(object);
    }

    /// Starts the timer that gives a transition up.
    fn start_patience(&self, object: Obj) {
        let timer = self.queue_timer(PATIENCE, 0, vec![object.erase()], |web, held| {
            let object: Obj = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            let own = transition(&object);
            own.timer.set(0);
            web.enter(web.realm_for(own.document), || -> Result<()> {
                let message = "The page took too long to change";
                web.refuse_transition(object, "TimeoutError", message);
                Ok(())
            });
        });
        transition(&object).timer.set(timer);
    }

    /// Follows what a transition shows and ends it once nothing in it moves.
    fn step_transition(&self, object: Obj) {
        let own = transition(&object);
        let looks = self.look_at(object, |scene, view| {
            if own.window.get() != window_of(view) && own.element().is_none() {
                return Err("The size of the window changed");
            }
            let known = own.new.borrow();
            look_again(scene, view, own.element(), &known).ok_or("An element is not rendered")
        });
        let looks = match looks {
            Ok(looks) => looks,
            Err(message) => return self.refuse_transition(object, "InvalidStateError", message),
        };
        let is_same = {
            let known = own.new.borrow();
            let mut pairs = known.iter().zip(&looks);
            pairs.all(|(one, other)| one.look == other.look)
        };
        if !is_same {
            *own.new.borrow_mut() = looks;
            self.make_parts(own);
        }
        self.flush_motion(own.document);
        let element = own.element().or_else(|| root_element(own.document));
        let is_moving = element.is_some_and(|element| self.has_moving_parts(element));
        if !is_moving && own.waits.get() == 0 && !own.is_ending.replace(true) {
            self.queue_task(vec![object.erase()], |web, held| {
                let object: Obj = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
                web.finish_transition(object);
            });
        }
        own.seen.set(Some(versions(own.document)));
    }

    /// Ends a transition in which nothing moves any more.
    fn finish_transition(&self, object: Obj) {
        let own = transition(&object);
        own.is_ending.set(false);
        if own.phase.get() != Phase::Animating {
            return;
        }
        if own.waits.get() > 0 {
            return;
        }
        self.enter(self.realm_for(own.document), || -> Result<()> {
            self.end_transition(object);
            self.resolve_promise(own.finished, Value::UNDEFINED);
            Ok(())
        });
    }

    /// Reports whether a transition of a document that is shown has to look at
    /// it again.
    pub fn wants_step(&self, document: NodeRef) -> bool {
        info(document).is_some_and(|info| {
            let list = info.transitions.borrow();
            list.iter().any(|object| {
                let own = transition(object);
                own.phase.get() == Phase::Animating && own.seen.get() != Some(versions(document))
            })
        })
    }

    /// Goes on with the transitions of a document before it is drawn.
    pub fn run_transitions(&self, document: NodeRef) {
        let Some(info) = info(document) else {
            return;
        };
        if info.transitions.borrow().is_empty() {
            return;
        }
        let waiting = List::from_vec(&self.heap, info.transitions.borrow().clone());
        for object in waiting.iter() {
            match transition(object).phase.get() {
                Phase::Pending => self.capture(*object),
                Phase::Animating => self.step_transition(*object),
                _ => {}
            }
        }
    }
}

/// Returns the size of the window boxes were made for.
fn window_of(view: &View) -> (f64, f64) {
    (view.size.width.to_f64(), view.size.height.to_f64())
}

/// Reports whether a box is a part of a table that cannot stand by itself.
fn is_inside_table(kind: &layout::tree::Kind) -> bool {
    use layout::tree::Kind as Box;
    matches!(
        kind,
        Box::Rows(_) | Box::Row | Box::ColumnGroup | Box::Column
    )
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
                    if own.waits.get() == 0 {
                        own.seen.set(None);
                        web.want_frame();
                    }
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
