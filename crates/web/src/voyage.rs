//! The Navigation API: what the page of a window learns of where it goes, and
//! how it takes that over.

use crate::abort;
use crate::bind::{Class, call};
use crate::clone::{Message, Reach};
use crate::document::info;
use crate::event::{self, flag};
use crate::idl::Interface;
use crate::navigation::{Entry, How, Stride, may_become};
use crate::object::{data, head};
use crate::web::Web;
use dom::NodeRef;
use gc::{Gc, List, Marker, Trace};
use js::PromiseData;
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::{Args, NativeFn, Vm};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use url::Url;

/// What tells the page that it is about to go somewhere.
const NAVIGATE: Interface = Interface::named("NavigateEvent");

/// What came of telling a page where it is about to go.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Verdict {
    /// It goes there.
    Goes,
    /// It does not.
    Stays,
    /// The page shows it by itself, so there is nothing left to do.
    Taken,
}

/// What a way elsewhere brings along besides the address.
#[derive(Clone, Default)]
pub struct Errand {
    /// Whether the user wanted it.
    pub is_users: bool,
    /// The element that led there.
    pub source: Option<NodeRef>,
    /// What a form sends.
    pub form: Option<Obj>,
    /// What the page keeps with the entry.
    pub state: Option<Rc<Message>>,
    /// The call of a program that asked for it.
    pub tracker: Option<Gc<Tracker>>,
    /// Whether a program insists on an entry of its own, even for the same
    /// address.
    pub is_pushed: bool,
}

/// A way the page is asked about.
pub struct Voyage {
    /// The way in the words of `NavigationType`.
    pub kind: &'static str,
    /// Where it leads.
    pub url: Url,
    /// The entry of the history it leads back or forward to.
    pub entry: Option<Rc<Entry>>,
    /// Whether it stays in the document.
    pub is_same: bool,
    /// Whether the page can stop it.
    pub is_free: bool,
    /// What `history.pushState` or `history.replaceState` was given.
    pub classic: Option<Rc<Message>>,
    /// The name of the file, if it is a download.
    pub download: Option<String>,
    /// What all frames show then, if this is asked before any of them moves.
    pub step: Option<Stride>,
    /// What else it brings along.
    pub errand: Errand,
}

impl Voyage {
    /// Returns a way to an address that the page can stop.
    pub fn new(kind: &'static str, url: Url, is_same: bool, errand: Errand) -> Voyage {
        Voyage {
            kind,
            url,
            entry: None,
            is_same,
            is_free: true,
            classic: None,
            download: None,
            step: None,
            errand,
        }
    }
}

/// The call of a method such as `navigate`, which two promises tell about.
pub struct Tracker {
    /// What tells the entry it leads to from others, if it is in the history.
    key: Option<Rc<str>>,
    /// What the program passes on to what listens.
    info: Value,
    /// Settled once the entry is the current one.
    committed: Obj,
    /// Settled once the page is done with it.
    finished: Obj,
    /// The `NavigationHistoryEntry` it led to.
    entry: Cell<Option<Value>>,
    /// Whether it got as far as asking the page.
    is_used: Cell<bool>,
}

unsafe impl Trace for Tracker {
    fn trace(&self, marker: &mut Marker) {
        self.info.trace(marker);
        self.committed.trace(marker);
        self.finished.trace(marker);
        self.entry.trace(marker);
    }
}

/// How far a page is with a way it was asked about.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Stage {
    /// It did not take it over.
    Free,
    /// It did.
    Taken,
    /// The entry is the current one.
    Committed,
    /// The place to scroll to was reached besides.
    Scrolled,
    /// It is done.
    Finished,
}

/// A way a page was asked about and that is not over.
pub struct Turn {
    /// The `NavigateEvent`.
    event: Obj,
    /// The signal that tells when it is given up.
    signal: Obj,
    /// The `NavigationDestination`.
    destination: Obj,
    /// The way in the words of `NavigationType`.
    kind: Cell<&'static str>,
    /// The call that asked for it.
    tracker: Cell<Option<Gc<Tracker>>>,
    /// What `history.pushState` or `history.replaceState` was given.
    classic: Option<Rc<Message>>,
    /// What all frames show then, if none of them moved so far.
    step: RefCell<Option<Stride>>,
    /// How far it is.
    stage: Cell<Stage>,
    /// What the page does before the entry is the current one.
    before: RefCell<Vec<Value>>,
    /// What it does then.
    after: RefCell<Vec<Value>>,
    /// Whether the page moves the focus by itself.
    keeps_focus: Cell<bool>,
    /// Whether it scrolls by itself.
    keeps_scroll: Cell<bool>,
    /// How many promises it waits for.
    waits: Cell<usize>,
    /// How far the document was scrolled when the entry became the current one.
    scrolled: Cell<(f64, f64)>,
    /// The `NavigationTransition`.
    transition: Cell<Option<Obj>>,
}

unsafe impl Trace for Turn {
    fn trace(&self, marker: &mut Marker) {
        self.event.trace(marker);
        self.signal.trace(marker);
        self.destination.trace(marker);
        self.tracker.trace(marker);
        self.before.borrow().trace(marker);
        self.after.borrow().trace(marker);
        self.transition.trace(marker);
    }
}

/// The data of a `Navigation`.
struct NavigationData {
    /// The window.
    global: Obj,
    /// The objects made for entries of the history so far.
    known: RefCell<Vec<(Rc<Entry>, Obj)>>,
    /// The way the page was asked about last, until it is over.
    ongoing: Cell<Option<Gc<Turn>>>,
    /// The `NavigationTransition` of a way the page took over.
    transition: Cell<Option<Obj>>,
    /// The call behind a way to another document that is on its way.
    heading: Cell<Option<Gc<Tracker>>>,
    /// Calls that lead through the history and did not get there so far.
    upcoming: RefCell<Vec<Gc<Tracker>>>,
    /// Whether the focus moved since the page was asked last.
    is_refocused: Cell<bool>,
}

unsafe impl Trace for NavigationData {
    fn trace(&self, marker: &mut Marker) {
        self.global.trace(marker);
        for (_, object) in &*self.known.borrow() {
            object.trace(marker);
        }
        self.ongoing.trace(marker);
        self.transition.trace(marker);
        self.upcoming.borrow().trace(marker);
        self.heading.trace(marker);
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

/// The data of a `NavigationDestination`.
struct DestinationData {
    /// The window that goes there.
    global: Obj,
    /// The address.
    url: RefCell<Url>,
    /// The entry of the history, if it has one.
    entry: Option<Rc<Entry>>,
    /// What the page keeps with it.
    state: RefCell<Option<Rc<Message>>>,
    /// Whether that is in the document that is shown.
    is_same: bool,
}

unsafe impl Trace for DestinationData {
    fn trace(&self, marker: &mut Marker) {
        self.global.trace(marker);
    }
}

/// The data of a `NavigationTransition`.
struct TransitionData {
    /// The way in the words of `NavigationType`.
    kind: &'static str,
    /// What was shown before, as a `NavigationHistoryEntry`.
    from: Value,
    /// The `NavigationDestination`.
    to: Obj,
    /// Settled once the entry is the current one.
    committed: Obj,
    /// Settled once the page is done with it.
    finished: Obj,
}

unsafe impl Trace for TransitionData {
    fn trace(&self, marker: &mut Marker) {
        self.from.trace(marker);
        self.to.trace(marker);
        self.committed.trace(marker);
        self.finished.trace(marker);
    }
}

/// The data of a `NavigationPrecommitController`.
struct ControllerData {
    /// The window.
    global: Obj,
    /// The `NavigateEvent`.
    event: Obj,
}

unsafe impl Trace for ControllerData {
    fn trace(&self, marker: &mut Marker) {
        self.global.trace(marker);
        self.event.trace(marker);
    }
}

/// Returns the data of an object whose interface was checked.
///
/// # Panics
///
/// Panics if the object has other data.
fn checked<T: Trace>(object: &Obj) -> &T {
    data::<T>(object).expect("the interface was checked")
}

/// Returns the data of a `Navigation`.
fn navigation_of(object: &Obj) -> &NavigationData {
    checked(object)
}

/// Returns the data of a `NavigationHistoryEntry`.
fn entry_of(object: &Obj) -> &EntryData {
    checked(object)
}

/// Returns a way to go to a document in the words of `NavigationType`.
pub fn kind_of(how: &How) -> &'static str {
    match how {
        How::Push => "push",
        How::Replace => "replace",
        How::Reload => "reload",
        How::Traverse(_) => "traverse",
    }
}

/// Returns the `navigation` object of a window if a program asked for it, as
/// nobody else can listen to it.
fn known_navigation(global: Obj) -> Option<Obj> {
    head(&global)?.kept("navigation")?.as_object()
}

/// Returns the way a page was asked about with an event, unless it is over.
fn turn_for(global: Obj, event: Obj) -> Option<Gc<Turn>> {
    let object = known_navigation(global)?;
    let ongoing = navigation_of(&object).ongoing.get();
    ongoing.filter(|turn| turn.event == event)
}

/// Goes on with a way the page took over once all it waits for is done.
fn step_done(vm: &Vm, args: &Args) -> Result {
    let web = Web::of(vm);
    let objects = (args.capture(0).as_object(), args.capture(1).as_object());
    let (Some(global), Some(event)) = objects else {
        return Ok(Value::UNDEFINED);
    };
    if let Some(turn) = turn_for(global, event).filter(|_| !web.is_gone(global)) {
        turn.waits.set(turn.waits.get().saturating_sub(1));
        if turn.waits.get() == 0 {
            match turn.stage.get() {
                Stage::Taken => web.commit_turn(global, turn),
                _ => web.finish_turn(global, turn),
            }
        }
    }
    Ok(Value::UNDEFINED)
}

/// Gives up a way the page took over because something it waits for failed.
fn step_failed(vm: &Vm, args: &Args) -> Result {
    let web = Web::of(vm);
    let objects = (args.capture(0).as_object(), args.capture(1).as_object());
    let (Some(global), Some(event)) = objects else {
        return Ok(Value::UNDEFINED);
    };
    if let Some(turn) = turn_for(global, event).filter(|_| !web.is_gone(global)) {
        web.release_turn(global);
        web.leave_turn(global, turn, false);
        web.fail_turn(global, turn, args.get(0));
    }
    Ok(Value::UNDEFINED)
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
                    ongoing: Cell::new(None),
                    transition: Cell::new(None),
                    heading: Cell::new(None),
                    upcoming: RefCell::default(),
                    is_refocused: Cell::new(false),
                };
                Ok(self.new_platform(Interface::named("Navigation"), made))
            })
        })
    }

    /// Returns the `NavigationHistoryEntry` of a window for an entry, always the
    /// same one.
    ///
    /// # Errors
    ///
    /// Fails if the object is no window.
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
    ///
    /// # Errors
    ///
    /// Fails if the object is no window.
    fn current_entry(&self, global: Obj) -> Result {
        match self.shown_entry(global) {
            Some(entry) => Ok(self.entry_object(global, &entry)?.into()),
            None => Ok(Value::NULL),
        }
    }

    /// Makes the `NavigationActivation` for a window.
    ///
    /// # Errors
    ///
    /// Fails if the object is no window.
    pub fn new_activation(
        &self,
        global: Obj,
        from: Option<&Rc<Entry>>,
        entry: &Rc<Entry>,
        kind: &'static str,
    ) -> Result<Obj> {
        let is_listed = |entry: &&Rc<Entry>| {
            let near = self.near_entries(global);
            kind != "traverse" || near.iter().any(|known| known.is_same(entry))
        };
        let from = from.filter(is_listed);
        let from = match from {
            Some(from) => self.entry_object(global, from)?.into(),
            None => Value::NULL,
        };
        let entry = self.entry_object(global, entry)?;
        let made = ActivationData { from, entry, kind };
        Ok(self.new_platform(Interface::named("NavigationActivation"), made))
    }

    /// Asks the page of a window about a way it is about to go. Gives up the one
    /// before. A page that takes it over has it from there on.
    pub fn offer(&self, global: Obj, voyage: Voyage) -> Verdict {
        if let Some(tracker) = voyage.errand.tracker {
            tracker.is_used.set(true);
        }
        let Some(object) = known_navigation(global) else {
            return Verdict::Goes;
        };
        let own = navigation_of(&object);
        let asked = voyage.entry.as_ref().and_then(|entry| {
            let mut upcoming = own.upcoming.borrow_mut();
            let key = entry.key();
            let at = upcoming
                .iter()
                .position(|known| known.key.as_ref() == Some(&key))?;
            Some(upcoming.remove(at))
        });
        if self.shown_entry(global).is_none() {
            return Verdict::Goes;
        }
        let tracker = voyage.errand.tracker.or(asked);
        let realm = self.realm_of_window(global);
        let verdict = self.enter(realm, || {
            self.give_up_turn(global);
            if self.is_gone(global) {
                return Ok(Verdict::Stays);
            }
            let heading = own.heading.take();
            let turn = self.new_turn(global, voyage, tracker);
            own.ongoing.set(Some(turn));
            own.is_refocused.set(false);
            let is_free = event::dispatch(self, object, turn.event);
            if abort::is_aborted(turn.signal) || self.is_gone(global) {
                return Ok(Verdict::Stays);
            }
            if !is_free {
                self.give_up_turn(global);
                return Ok(Verdict::Stays);
            }
            if turn.stage.get() == Stage::Taken {
                if self.is_heading(global) {
                    self.stop_visit(global);
                    if let Some(tracker) = heading {
                        let message = "Another navigation took its place";
                        let error = crate::error::new_exception(self, "AbortError", message);
                        self.fail_tracker(tracker, error.into());
                    }
                }
                self.begin_transition(global, turn)?;
                return Ok(Verdict::Taken);
            }
            if !checked::<DestinationData>(&turn.destination).is_same {
                own.heading.set(turn.tracker.take());
            }
            Ok(Verdict::Goes)
        });
        verdict.unwrap_or(Verdict::Stays)
    }

    /// Makes what is known about a way the page of a window is asked about, with
    /// its event.
    fn new_turn(&self, global: Obj, voyage: Voyage, tracker: Option<Gc<Tracker>>) -> Gc<Turn> {
        let scope = self.scope_of(global).expect("the object is a window");
        let document = scope.document();
        let shown = info(document).map(|own| own.url.borrow().clone());
        let old = shown.unwrap_or_else(|| voyage.url.clone());
        let Errand {
            is_users,
            source,
            form,
            state,
            ..
        } = voyage.errand;
        let is_near = voyage.is_same || voyage.kind != "traverse";
        let may_take = is_near && may_become(&old, &voyage.url);
        let is_part = voyage.is_same
            && voyage.classic.is_none()
            && old.fragment() != voyage.url.fragment()
            && old.without_fragment() == voyage.url.without_fragment();
        let state = match &voyage.entry {
            Some(entry) => entry.notes.state.borrow().clone(),
            None => state,
        };
        let destination = DestinationData {
            global,
            url: RefCell::new(voyage.url),
            entry: voyage.entry,
            state: RefCell::new(state),
            is_same: voyage.is_same,
        };
        let destination = self.new_platform(Interface::named("NavigationDestination"), destination);
        let signal = abort::new_signal(self);
        let source = source.filter(|node| {
            let from = self.global_for(node.owner());
            from.is_some_and(|from| self.is_near(from, global))
        });
        let source = source.map_or(Value::NULL, |node| {
            let seen_from = event::Target::Node(node.owner());
            event::retarget(self, event::Target::Node(node), seen_from).value(self)
        });
        let info = tracker.map_or(Value::UNDEFINED, |tracker| tracker.info);
        let fields = [
            ("navigationType", self.text(voyage.kind)),
            ("destination", destination.into()),
            ("canIntercept", may_take.into()),
            ("userInitiated", is_users.into()),
            ("hashChange", is_part.into()),
            ("signal", signal.into()),
            ("formData", form.map_or(Value::NULL, Into::into)),
            ("downloadRequest", self.optional(voyage.download.as_deref())),
            ("info", info),
            ("sourceElement", source),
        ];
        let flags = if voyage.is_free { flag::CANCELABLE } else { 0 };
        let event = event::new_event(self, NAVIGATE, "navigate", flags, &fields);
        self.heap.alloc(Turn {
            event,
            signal,
            destination,
            kind: Cell::new(voyage.kind),
            tracker: Cell::new(tracker),
            classic: voyage.classic,
            step: RefCell::new(voyage.step),
            stage: Cell::new(Stage::Free),
            before: RefCell::default(),
            after: RefCell::default(),
            keeps_focus: Cell::new(false),
            keeps_scroll: Cell::new(false),
            waits: Cell::new(0),
            scrolled: Cell::default(),
            transition: Cell::new(None),
        })
    }

    /// Starts what a page does with a way it took over.
    ///
    /// # Errors
    ///
    /// Fails if the object is no window.
    fn begin_transition(&self, global: Obj, turn: Gc<Turn>) -> Result<()> {
        let object = self.navigation(global)?.as_object();
        let object = object.expect("it is an object");
        let (committed, finished) = (self.new_promise(), self.new_promise());
        for promise in [committed, finished] {
            mark_handled(promise);
        }
        let made = TransitionData {
            kind: turn.kind.get(),
            from: self.current_entry(global)?,
            to: turn.destination,
            committed,
            finished,
        };
        let made = self.new_platform(Interface::named("NavigationTransition"), made);
        turn.transition.set(Some(made));
        navigation_of(&object).transition.set(Some(made));
        let before = List::from_vec(&self.heap, turn.before.take());
        if before.is_empty() {
            self.commit_turn(global, turn);
            return Ok(());
        }
        let controller = ControllerData {
            global,
            event: turn.event,
        };
        let interface = Interface::named("NavigationPrecommitController");
        let controller = self.new_platform(interface, controller);
        self.await_all(global, turn, &before, &[controller.into()]);
        Ok(())
    }

    /// Calls functions of a page and goes on with its way once the promises they
    /// return are settled.
    fn await_all(&self, global: Obj, turn: Gc<Turn>, functions: &[Value], args: &[Value]) {
        let mut promises = List::new(&self.heap);
        for function in functions {
            promises.push(self.promise_of(self.call(*function, Value::UNDEFINED, args)));
        }
        if promises.is_empty() {
            promises.push(self.promise_of(Ok(Value::UNDEFINED)));
        }
        turn.waits.set(promises.len());
        let native = |function: NativeFn| {
            let held = vec![global.into(), turn.event.into()];
            Value::from(self.new_native(self.key(""), 1, function, held))
        };
        let (done, failed) = (native(step_done), native(step_failed));
        for promise in promises.iter() {
            self.then(*promise, done, failed);
        }
    }

    /// Returns a promise for what a function returned or threw.
    fn promise_of(&self, result: Result) -> Obj {
        let known = result.as_ref().ok().and_then(|value| value.as_object());
        if let Some(known) = known.filter(|object| object.data::<PromiseData>().is_some()) {
            return known;
        }
        let promise = self.new_promise();
        match result {
            Ok(value) => self.resolve_promise(promise, value),
            Err(_) => self.reject_promise(promise, self.take_exception()),
        }
        promise
    }

    /// Makes where a page goes by itself what its window shows, and lets it do
    /// what it does then.
    fn commit_turn(&self, global: Obj, turn: Gc<Turn>) {
        turn.stage.set(Stage::Committed);
        let to = checked::<DestinationData>(&turn.destination);
        let state = to.state.borrow().clone();
        match turn.kind.get() {
            "traverse" => {
                let entry = to.entry.clone().expect("it leads to one");
                match turn.step.take() {
                    Some(step) => self.take_stride(step, true),
                    None => self.show_entry(global, &entry),
                }
            }
            "reload" => {
                if let Some(entry) = self.shown_entry(global) {
                    *entry.notes.state.borrow_mut() = state;
                    self.announce(global, &entry, Some("reload"), &[]);
                }
            }
            kind => {
                let url = to.url.borrow().clone();
                let how = if kind == "push" {
                    How::Push
                } else {
                    How::Replace
                };
                self.change_address(global, url, turn.classic.clone(), state, how);
            }
        }
        let scope = self.scope_of(global).expect("the object is a window");
        if let Some(own) = info(scope.document()) {
            turn.scrolled.set(own.scroll.get());
        }
        if turn_for(global, turn.event).is_some() && !self.is_gone(global) {
            self.run_turn(global, turn);
        }
    }

    /// Lets a page do what it does once the entry it goes to is the current one.
    fn run_turn(&self, global: Obj, turn: Gc<Turn>) {
        let after = List::from_vec(&self.heap, turn.after.take());
        self.await_all(global, turn, &after, &[]);
    }

    /// Goes on with a way within the document of a window after it got there
    /// without the page taking it over.
    pub fn settle_turn(&self, global: Obj) {
        let Some(object) = known_navigation(global).filter(|_| !self.is_gone(global)) else {
            return;
        };
        let turn = navigation_of(&object).ongoing.get();
        let turn = turn.filter(|turn| {
            let to = checked::<DestinationData>(&turn.destination);
            to.is_same && turn.stage.get() == Stage::Free && turn.waits.get() == 0
        });
        if let Some(turn) = turn {
            self.in_realm(self.realm_of_window(global), || self.run_turn(global, turn));
        }
    }

    /// Ends a way the page is done with.
    fn finish_turn(&self, global: Obj, turn: Gc<Turn>) {
        let Some(object) = known_navigation(global) else {
            return;
        };
        let own = navigation_of(&object);
        own.ongoing.set(None);
        self.leave_turn(global, turn, true);
        event::fire(self, object, "navigatesuccess", 0);
        if let Some(tracker) = turn.tracker.get() {
            let entry = tracker.entry.get().unwrap_or(Value::UNDEFINED);
            self.resolve_promise(tracker.finished, entry);
        }
        if let Some(transition) = turn.transition.get() {
            let finished = checked::<TransitionData>(&transition).finished;
            self.resolve_promise(finished, Value::UNDEFINED);
            if own.transition.get() == Some(transition) {
                own.transition.set(None);
            }
        }
    }

    /// Moves the focus and scrolls at the end of a way the page took over, as far
    /// as it left that to the browser.
    fn leave_turn(&self, global: Obj, turn: Gc<Turn>, is_fine: bool) {
        let is_there = matches!(turn.stage.get(), Stage::Committed | Stage::Scrolled);
        let object = known_navigation(global).filter(|_| is_there);
        let Some(object) = object else {
            return;
        };
        let is_moved = navigation_of(&object).is_refocused.get();
        let scope = self.scope_of(global).expect("the object is a window");
        let document = scope.document();
        if !turn.keeps_focus.get() && !is_moved {
            let wanted = crate::front::autofocus_in(self, document);
            self.move_focus(document, wanted);
            if let Some(own) = info(document) {
                own.is_focus_chosen.set(true);
            }
        }
        let is_still = turn.kind.get() != "traverse"
            || info(document).is_some_and(|own| own.scroll.get() == turn.scrolled.get());
        let is_due = is_fine && is_still && !turn.keeps_scroll.get();
        if is_due && turn.stage.get() == Stage::Committed {
            self.scroll_for(global, turn);
        }
        turn.stage.set(Stage::Finished);
    }

    /// Scrolls to where a way the page took over leads.
    fn scroll_for(&self, global: Obj, turn: Gc<Turn>) {
        turn.stage.set(Stage::Scrolled);
        if turn.kind.get() == "traverse" {
            self.restore_scroll(global);
            return;
        }
        let scope = self.scope_of(global).expect("the object is a window");
        let document = scope.document();
        let Some(own) = info(document) else {
            return;
        };
        let url = own.url.borrow().clone();
        self.find_target(document, &url);
        if own.target.get().is_some() {
            self.scroll_to_fragment(document);
        } else {
            self.scroll_document(document, (0.0, 0.0));
        }
    }

    /// Reports whether the page of a window took over the way it was asked about
    /// last and is not done with it.
    pub fn is_taken_over(&self, global: Obj) -> bool {
        let object = known_navigation(global);
        let turn = object.and_then(|own| navigation_of(&own).ongoing.get());
        turn.is_some_and(|turn| turn.stage.get() != Stage::Free)
    }

    /// Gives up the way the page of a window was asked about last, if it is not
    /// over, and those it starts when it hears of that.
    pub fn give_up_turn(&self, global: Obj) {
        let Some(object) = known_navigation(global) else {
            return;
        };
        self.in_realm(self.realm_of_window(global), || {
            while let Some(turn) = navigation_of(&object).ongoing.get() {
                let message = "Navigation was aborted";
                let error = crate::error::new_exception(self, "AbortError", message);
                self.fail_turn(global, turn, error.into());
                if self.is_interrupted() {
                    break;
                }
            }
        });
    }

    /// Forgets the way the page of a window was asked about last, as it is over.
    fn release_turn(&self, global: Obj) {
        if let Some(object) = known_navigation(global) {
            navigation_of(&object).ongoing.set(None);
        }
    }

    /// Returns the script, line and column where a program is now, or the address
    /// of the document of a window if none runs.
    fn place_now(&self, global: Obj) -> (String, u32, u32) {
        if let Some(place) = self.places().first() {
            let (_, script, line, column) = place.describe();
            return (script.shown_name().to_string(), line, column);
        }
        let scope = self.scope_of(global).expect("the object is a window");
        let url = info(scope.document()).map(|own| own.url.borrow().to_string());
        (url.unwrap_or_default(), 0, 0)
    }

    /// Ends a way the page of a window was asked about with an error.
    fn fail_turn(&self, global: Obj, turn: Gc<Turn>, error: Value) {
        let Some(object) = known_navigation(global) else {
            return;
        };
        let own = navigation_of(&object);
        own.ongoing.set(None);
        let asked = event::event(&turn.event);
        if asked.has(flag::DISPATCHING) {
            asked.put(flag::CANCELED, true);
        }
        abort::abort(self, turn.signal, error);
        let (message, mut file, mut line, mut column) = crate::error::describe(self, error);
        if file.is_empty() {
            (file, line, column) = self.place_now(global);
        }
        let fields = [
            ("message", self.text(&message)),
            ("filename", self.text(&file)),
            ("lineno", line.into()),
            ("colno", column.into()),
            ("error", error),
        ];
        let made = event::new_event(
            self,
            Interface::named("ErrorEvent"),
            "navigateerror",
            0,
            &fields,
        );
        event::dispatch(self, object, made);
        if let Some(tracker) = turn.tracker.get() {
            self.fail_tracker(tracker, error);
        }
        if let Some(transition) = turn.transition.get() {
            let data = checked::<TransitionData>(&transition);
            self.reject_promise(data.committed, error);
            self.reject_promise(data.finished, error);
            if own.transition.get() == Some(transition) {
                own.transition.set(None);
            }
        }
    }

    /// Tells the program behind a call that it came to nothing.
    fn fail_tracker(&self, tracker: Gc<Tracker>, error: Value) {
        self.reject_promise(tracker.committed, error);
        self.reject_promise(tracker.finished, error);
    }

    /// Gives up a call that leads through the history to an entry with a key,
    /// if it did not get anywhere so far.
    pub fn refuse_traversal(&self, global: Obj, key: &str, name: &str, message: &str) {
        let Some(object) = known_navigation(global) else {
            return;
        };
        let mut upcoming = navigation_of(&object).upcoming.borrow_mut();
        let is_it = |known: &Gc<Tracker>| known.key.as_deref() == Some(key);
        let Some(at) = upcoming.iter().position(is_it) else {
            return;
        };
        let tracker = upcoming.remove(at);
        drop(upcoming);
        self.in_realm(self.realm_of_window(global), || {
            let error = crate::error::new_exception(self, name, message);
            self.fail_tracker(tracker, error.into());
        });
    }

    /// Gives up everything the page of a window waits for, as the window goes
    /// away.
    pub fn end_navigation(&self, global: Obj) {
        let Some(object) = known_navigation(global) else {
            return;
        };
        self.give_up_turn(global);
        let upcoming = navigation_of(&object).upcoming.take();
        let upcoming = List::from_vec(&self.heap, upcoming);
        self.in_realm(self.realm_of_window(global), || {
            for tracker in upcoming.iter() {
                let message = "The window was closed";
                let error = crate::error::new_exception(self, "AbortError", message);
                self.fail_tracker(*tracker, error.into());
            }
        });
    }

    /// Notes that the focus moves in a document.
    pub fn note_refocus(&self, document: NodeRef) {
        let object = self.global_for(document).and_then(known_navigation);
        if let Some(object) = object {
            navigation_of(&object).is_refocused.set(true);
        }
    }

    /// Returns the objects programs have of entries in a history as all windows
    /// in it see it.
    pub fn listed_entries(&self, windows: &[Obj]) -> List<'_, Obj> {
        let mut found = List::new(&self.heap);
        for global in windows {
            let Some(object) = known_navigation(*global) else {
                continue;
            };
            let near = self.near_entries(*global);
            for (entry, made) in &*navigation_of(&object).known.borrow() {
                if near.iter().any(|known| known.is_same(entry)) {
                    found.push(*made);
                }
            }
        }
        found
    }

    /// Returns those of some objects of entries that no history has anymore, and
    /// forgets them.
    pub fn dropped_entries(&self, listed: &[Obj]) -> List<'_, Obj> {
        let mut gone = List::new(&self.heap);
        for made in listed {
            let own = entry_of(made);
            let near = self.near_entries(own.global);
            if near.iter().any(|known| known.is_same(&own.entry)) {
                continue;
            }
            if let Some(object) = known_navigation(own.global) {
                let mut known = navigation_of(&object).known.borrow_mut();
                known.retain(|(_, known)| known != made);
            }
            gone.push(*made);
        }
        gone
    }

    /// Tells objects of entries that the history does not have them anymore.
    pub fn dispose_entries(&self, gone: &[Obj]) {
        for made in gone {
            let global = entry_of(made).global;
            self.in_realm(self.realm_of_window(global), || {
                event::fire(self, *made, "dispose", 0);
            });
            let ongoing =
                known_navigation(global).and_then(|own| navigation_of(&own).ongoing.get());
            let is_lost = ongoing.is_some_and(|turn| {
                let to = checked::<DestinationData>(&turn.destination);
                let entry = to.entry.as_ref();
                turn.stage.get() == Stage::Taken
                    && entry.is_some_and(|entry| entry.is_same(&entry_of(made).entry))
            });
            if is_lost {
                self.give_up_turn(global);
            }
        }
    }

    /// Tells the page of a window that it shows another entry than `from` or
    /// that this one changed, and then those of entries that are gone.
    pub fn announce(
        &self,
        global: Obj,
        from: &Rc<Entry>,
        kind: Option<&'static str>,
        gone: &[Obj],
    ) {
        let object = known_navigation(global);
        let object = object.filter(|_| self.shown_entry(global).is_some());
        let Some(object) = object else {
            return self.dispose_entries(gone);
        };
        let own = navigation_of(&object);
        self.enter(self.realm_of_window(global), || {
            let before = gone.iter().find(|made| entry_of(made).entry.is_same(from));
            let before = match before {
                Some(known) => *known,
                None => self.entry_object(global, from)?,
            };
            let now = self.current_entry(global)?;
            if let Some(turn) = own.ongoing.get().filter(|_| kind.is_some()) {
                if let Some(tracker) = turn.tracker.get()
                    && tracker.entry.get().is_none()
                {
                    tracker.entry.set(Some(now));
                    self.resolve_promise(tracker.committed, now);
                }
                if let Some(transition) = turn.transition.get() {
                    let committed = checked::<TransitionData>(&transition).committed;
                    self.resolve_promise(committed, Value::UNDEFINED);
                }
            }
            let fields = [
                ("navigationType", self.optional(kind)),
                ("from", before.into()),
            ];
            let interface = Interface::named("NavigationCurrentEntryChangeEvent");
            let made = event::new_event(self, interface, "currententrychange", 0, &fields);
            event::dispatch(self, object, made);
            self.dispose_entries(gone);
            Ok(())
        });
    }

    /// Makes what a method of `navigation` returns from its two promises.
    fn result_of(&self, tracker: &Tracker) -> Value {
        let fields = [
            ("committed", tracker.committed.into()),
            ("finished", tracker.finished.into()),
        ];
        self.object_with(&fields).into()
    }

    /// Makes what a call of a method of `navigation` is followed by.
    fn new_tracker(&self, key: Option<Rc<str>>, info: Value) -> Gc<Tracker> {
        let (committed, finished) = (self.new_promise(), self.new_promise());
        mark_handled(finished);
        self.heap.alloc(Tracker {
            key,
            info,
            committed,
            finished,
            entry: Cell::new(None),
            is_used: Cell::new(false),
        })
    }

    /// Returns what a method of `navigation` does if it fails at once.
    fn refusal(&self, error: Value) -> Value {
        let tracker = self.new_tracker(None, Value::UNDEFINED);
        self.fail_tracker(tracker, error);
        self.result_of(&tracker)
    }

    /// Returns what a method of `navigation` does if it fails at once with an
    /// exception of the platform.
    fn refuse(&self, name: &str, message: &str) -> Value {
        self.refusal(crate::error::new_exception(self, name, message).into())
    }

    /// Reports whether the document of a window is being left or gone.
    fn is_ending(&self, global: Obj) -> bool {
        self.is_gone(global) || self.place(global).is_being_left()
    }
}

/// Notes that nobody has to be told if a promise is rejected.
fn mark_handled(promise: Obj) {
    if let Some(data) = promise.data::<PromiseData>() {
        data.set_handled();
    }
}

/// Packs what a program keeps with an entry, unless it gives nothing.
///
/// # Errors
///
/// Fails if it cannot be stored.
fn pack(web: &Web, options: Value) -> Result<Option<Rc<Message>>> {
    let state = web.field(options, "state");
    if state.is_undefined() {
        return Ok(None);
    }
    let packed = Message::pack_for(web, state, &[], Reach::Storage)?;
    Ok(Some(Rc::new(packed)))
}

/// Returns a copy of what a program keeps with an entry.
///
/// # Errors
///
/// Fails when there is not enough memory.
fn unpack(web: &Web, global: Obj, state: Option<&Rc<Message>>) -> Result {
    let Some(state) = state else {
        return Ok(Value::UNDEFINED);
    };
    web.in_realm(web.realm_of_window(global), || {
        state.unpack(web).map(|(value, _)| value)
    })
}

/// Goes to an address for a program.
fn navigate(web: &Web, this: Obj, args: &[Value]) -> Result {
    let global = navigation_of(&this).global;
    let options = args[1];
    web.in_realm(web.realm_of_window(global), || {
        let text = web.string(args[0]);
        let scope = web.scope_of(global).expect("the object is a window");
        let document = scope.document();
        let Some(url) = web.resolve_plain_url(document, &text) else {
            let message = format!("'{text}' is not a valid URL.");
            return Ok(web.refuse("SyntaxError", &message));
        };
        let history = web.string(web.field(options, "history"));
        let is_script = url.scheme() == "javascript";
        if is_script || history == "push" && web.place(global).is_first() {
            let message = "The address cannot be given an entry of its own.";
            return Ok(web.refuse("NotSupportedError", message));
        }
        let state = match pack(web, options) {
            Ok(state) => state,
            Err(_) => return Ok(web.refusal(web.take_exception())),
        };
        if web.is_ending(global) {
            let message = "The document is not fully active.";
            return Ok(web.refuse("InvalidStateError", message));
        }
        let is_over = info(document).is_some_and(|own| own.is_over.get());
        let how = match history.as_str() {
            "push" => How::Push,
            "replace" => How::Replace,
            _ if is_over => How::Push,
            _ => How::Replace,
        };
        let here = web.base_url(document);
        if url.scheme() == "file" && here.scheme() != "file" {
            return Ok(web.refuse("AbortError", "The page may not go to a file."));
        }
        let tracker = web.new_tracker(None, web.field(options, "info"));
        let errand = Errand {
            state,
            tracker: Some(tracker),
            is_pushed: history == "push",
            ..Errand::default()
        };
        let request = web.request_for(global, url, false);
        web.send(global, global, request, how, errand);
        give_back(web, tracker)
    })
}

/// Returns what a method of `navigation` does, which fails if the page was not
/// even asked.
fn give_back(web: &Web, tracker: Gc<Tracker>) -> Result {
    if !tracker.is_used.get() {
        let message = "The navigation was not allowed.";
        let error = crate::error::new_exception(web, "AbortError", message);
        web.fail_tracker(tracker, error.into());
    }
    Ok(web.result_of(&tracker))
}

/// Loads the document again for a program.
fn reload(web: &Web, this: Obj, args: &[Value]) -> Result {
    let global = navigation_of(&this).global;
    web.in_realm(web.realm_of_window(global), || {
        let state = match pack(web, args[0]) {
            Ok(state) => state,
            Err(_) => return Ok(web.refusal(web.take_exception())),
        };
        if web.is_ending(global) {
            let message = "The document is not fully active.";
            return Ok(web.refuse("InvalidStateError", message));
        }
        let tracker = web.new_tracker(None, web.field(args[0], "info"));
        let errand = Errand {
            state,
            tracker: Some(tracker),
            ..Errand::default()
        };
        web.reload_as(global, false, errand);
        give_back(web, tracker)
    })
}

/// Goes to the entry with a key for a program.
fn traverse_to(web: &Web, global: Obj, key: &str, options: Value) -> Result {
    let object = web.navigation(global)?.as_object();
    let object = object.expect("it is an object");
    web.in_realm(web.realm_of_window(global), || {
        let near = web.near_entries(global);
        let Some(entry) = near.iter().find(|entry| *entry.key() == *key) else {
            return Ok(web.refuse("InvalidStateError", "There is no such entry."));
        };
        if web.is_ending(global) {
            let message = "The document is being left.";
            return Ok(web.refuse("InvalidStateError", message));
        }
        let own = navigation_of(&object);
        let is_it = |known: &&Gc<Tracker>| known.key.as_deref() == Some(key);
        let known = own.upcoming.borrow().iter().find(is_it).copied();
        if let Some(known) = known {
            return Ok(web.result_of(&known));
        }
        let tracker = web.new_tracker(Some(key.into()), web.field(options, "info"));
        let is_shown = web
            .shown_entry(global)
            .is_some_and(|shown| *shown.key() == *key);
        if is_shown {
            let made = web.entry_object(global, entry)?;
            web.resolve_promise(tracker.committed, made.into());
            web.resolve_promise(tracker.finished, made.into());
            return Ok(web.result_of(&tracker));
        }
        own.upcoming.borrow_mut().push(tracker);
        web.traverse_to_key(global, key.into());
        Ok(web.result_of(&tracker))
    })
}

/// Goes to an entry beside the current one for a program.
fn traverse_by(web: &Web, this: Obj, delta: isize, options: Value) -> Result {
    let global = navigation_of(&this).global;
    match beside(web, global, delta) {
        Some(entry) => traverse_to(web, global, &entry.key(), options),
        None => web.in_realm(web.realm_of_window(global), || {
            Ok(web.refuse("InvalidStateError", "There is no such entry."))
        }),
    }
}

/// Returns the entry some places away from the current one.
fn beside(web: &Web, global: Obj, delta: isize) -> Option<Rc<Entry>> {
    let shown = web.shown_entry(global)?;
    let near = web.near_entries(global);
    let at = near.iter().position(|entry| entry.is_same(&shown))?;
    near.get(at.checked_add_signed(delta)?).cloned()
}

/// Returns the place of an entry among those of a window, or -1.
fn index_of(web: &Web, global: Obj, entry: &Entry) -> Value {
    let all = web.near_entries(global);
    let at = all.iter().position(|known| known.is_same(entry));
    at.map_or(-1.0, |at| at as f64).into()
}

/// Changes what a program keeps with the current entry.
fn update_current(web: &Web, this: Obj, args: &[Value]) -> Result {
    let global = navigation_of(&this).global;
    web.in_realm(web.realm_of_window(global), || {
        let missing = || {
            let message = "There is no current entry.";
            web.fail_dom("InvalidStateError", message)
        };
        let entry = web.shown_entry(global).ok_or_else(missing)?;
        let state = pack(web, args[0])?;
        *entry.notes.state.borrow_mut() = state;
        web.announce(global, &entry, None, &[]);
        Ok(Value::UNDEFINED)
    })
}

/// Returns the window an event of a page is about and the way it tells of, if
/// the page may still change something about that.
///
/// # Errors
///
/// Fails if it may not.
fn open_turn(web: &Web, event: Obj) -> Result<(Obj, Gc<Turn>)> {
    let asked = event::event(&event);
    if !asked.has(flag::TRUSTED) {
        let message = "The event was not made by the browser.";
        return Err(web.fail_dom("SecurityError", message));
    }
    let destination = web.field(asked.fields.get(), "destination").as_object();
    let destination = destination.expect("the browser made it");
    let global = checked::<DestinationData>(&destination).global;
    if web.is_gone(global) {
        let message = "The document is not fully active.";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    if asked.has(flag::CANCELED) {
        let message = "The event was canceled.";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    let turn = turn_for(global, event).ok_or_else(|| {
        let message = "The navigation is over.";
        web.fail_dom("InvalidStateError", message)
    })?;
    Ok((global, turn))
}

/// Takes a way over for the page.
fn intercept(web: &Web, this: Obj, args: &[Value]) -> Result {
    let asked = event::event(&this);
    let is_offered = web.flag(asked.fields.get(), "canIntercept");
    let turn = open_turn(web, this);
    if asked.has(flag::TRUSTED) && !is_offered && !asked.has(flag::CANCELED) {
        let message = "The navigation cannot be intercepted.";
        return Err(web.fail_dom("SecurityError", message));
    }
    let (_, turn) = turn?;
    if !asked.has(flag::DISPATCHING) {
        let message = "The event is not being dispatched.";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    let options = args[0];
    let before = web.field(options, "precommitHandler");
    if !before.is_undefined() {
        if !asked.has(flag::CANCELABLE) {
            let message = "The navigation cannot be held up.";
            return Err(web.fail_dom("InvalidStateError", message));
        }
        turn.before.borrow_mut().push(before);
    }
    turn.stage.set(Stage::Taken);
    let handler = web.field(options, "handler");
    if !handler.is_undefined() {
        turn.after.borrow_mut().push(handler);
    }
    for (name, keeps) in [
        ("focusReset", &turn.keeps_focus),
        ("scroll", &turn.keeps_scroll),
    ] {
        let wish = web.field(options, name);
        if !wish.is_undefined() {
            keeps.set(web.string(wish) == "manual");
        }
    }
    Ok(Value::UNDEFINED)
}

/// Scrolls to where a way leads that the page took over.
fn scroll(web: &Web, this: Obj, _: &[Value]) -> Result {
    let (global, turn) = open_turn(web, this)?;
    if turn.stage.get() != Stage::Committed {
        let message = "The navigation cannot be scrolled for now.";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    web.scroll_for(global, turn);
    Ok(Value::UNDEFINED)
}

/// Returns the way a controller is for, while its entry is not the current one.
///
/// # Errors
///
/// Fails if that is over.
fn held_turn(web: &Web, controller: Obj) -> Result<(Obj, Gc<Turn>)> {
    let own = checked::<ControllerData>(&controller);
    web.in_realm(web.realm_of_window(own.global), || {
        let found = open_turn(web, own.event)?;
        if found.1.stage.get() != Stage::Taken {
            let message = "The navigation is committed already.";
            return Err(web.fail_dom("InvalidStateError", message));
        }
        Ok(found)
    })
}

/// Takes a way elsewhere before its entry is the current one.
fn redirect(web: &Web, this: Obj, args: &[Value]) -> Result {
    let (global, turn) = held_turn(web, this)?;
    web.in_realm(web.realm_of_window(global), || {
        if !["push", "replace"].contains(&turn.kind.get()) {
            let message = "Only a navigation to a new entry can be redirected.";
            return Err(web.fail_dom("InvalidStateError", message));
        }
        let scope = web.scope_of(global).expect("the object is a window");
        let document = scope.document();
        let text = web.string(args[0]);
        let Some(url) = web.resolve_plain_url(document, &text) else {
            let message = format!("'{text}' is not a valid URL.");
            return Err(web.fail_dom("SyntaxError", &message));
        };
        let old = info(document).map(|own| own.url.borrow().clone());
        if old.is_none_or(|old| !may_become(&old, &url)) {
            let message = format!("The navigation cannot be redirected to '{url}'.");
            return Err(web.fail_dom("SecurityError", &message));
        }
        let options = args[1];
        let kind = match web.string(web.field(options, "history")).as_str() {
            "push" => Some("push"),
            "replace" => Some("replace"),
            _ => None,
        };
        let head = head(&turn.event).expect("events are objects of the platform");
        if let Some(kind) = kind {
            turn.kind.set(kind);
            head.keep("navigationType", web.text(kind));
        }
        let to = checked::<DestinationData>(&turn.destination);
        if let Some(state) = pack(web, options)?.filter(|_| turn.tracker.get().is_some()) {
            *to.state.borrow_mut() = Some(state);
        }
        *to.url.borrow_mut() = url;
        let info = web.field(options, "info");
        if !info.is_undefined() {
            head.keep("info", info);
        }
        Ok(Value::UNDEFINED)
    })
}

/// Returns a member of a `NavigateEvent`, which a redirect may have changed.
fn changeable(web: &Web, this: Obj, name: &str) -> Result {
    let kept = head(&this).and_then(|head| head.kept(name));
    Ok(kept.unwrap_or_else(|| web.field(event::event(&this).fields.get(), name)))
}

/// Returns the entry behind a `NavigationHistoryEntry`, unless its window shows
/// something else by now.
fn live_entry<'a>(web: &Web, this: &'a Obj) -> Option<&'a EntryData> {
    let own = entry_of(this);
    (!web.is_gone(own.global)).then_some(own)
}

/// Returns the entry a `NavigationDestination` is for, unless its window shows
/// something else by now.
fn live_target<'a>(web: &Web, this: &'a Obj) -> Option<&'a Rc<Entry>> {
    let own = checked::<DestinationData>(this);
    own.entry.as_ref().filter(|_| !web.is_gone(own.global))
}

/// Reports whether an entry is for the document its window shows.
fn is_here(web: &Web, own: &EntryData) -> bool {
    let shown = web.shown_entry(own.global);
    shown.is_some_and(|shown| shown.shares_document(&own.entry))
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
            call("transition", |_, this, _| {
                let transition = navigation_of(&this).transition.get();
                Ok(transition.map_or(Value::NULL, Into::into))
            }),
            call("canGoBack", |web, this, _| {
                Ok(beside(web, navigation_of(&this).global, -1)
                    .is_some()
                    .into())
            }),
            call("canGoForward", |web, this, _| {
                Ok(beside(web, navigation_of(&this).global, 1).is_some().into())
            }),
            call("updateCurrentEntry", update_current),
            call("navigate", navigate),
            call("reload", reload),
            call("traverseTo", |web, this, args| {
                let key = web.string(args[0]);
                traverse_to(web, navigation_of(&this).global, &key, args[1])
            }),
            call("back", |web, this, args| {
                traverse_by(web, this, -1, args[0])
            }),
            call("forward", |web, this, args| {
                traverse_by(web, this, 1, args[0])
            }),
        ],
    ),
    (
        "NavigationActivation",
        &[
            call("from", |_, this, _| {
                Ok(checked::<ActivationData>(&this).from)
            }),
            call("entry", |_, this, _| {
                Ok(checked::<ActivationData>(&this).entry.into())
            }),
            call("navigationType", |web, this, _| {
                Ok(web.text(checked::<ActivationData>(&this).kind))
            }),
        ],
    ),
    (
        "NavigationHistoryEntry",
        &[
            call("url", |web, this, _| {
                let Some(own) = live_entry(web, &this) else {
                    return Ok(web.text(""));
                };
                let is_hidden = own.entry.notes.is_censored.get() && !is_here(web, own);
                Ok(match is_hidden {
                    true => Value::NULL,
                    false => web.text(&own.entry.address()),
                })
            }),
            call("key", |web, this, _| {
                let own = live_entry(web, &this);
                Ok(web.text(&own.map_or_else(|| "".into(), |own| own.entry.key())))
            }),
            call("id", |web, this, _| {
                let own = live_entry(web, &this);
                Ok(web.text(&own.map_or_else(|| "".into(), |own| own.entry.id())))
            }),
            call("index", |web, this, _| {
                let own = entry_of(&this);
                Ok(index_of(web, own.global, &own.entry))
            }),
            call("sameDocument", |web, this, _| {
                let own = live_entry(web, &this);
                Ok(own.is_some_and(|own| is_here(web, own)).into())
            }),
            call("getState", |web, this, _| {
                let Some(own) = live_entry(web, &this) else {
                    return Ok(Value::UNDEFINED);
                };
                let state = own.entry.notes.state.borrow().clone();
                unpack(web, own.global, state.as_ref())
            }),
        ],
    ),
    (
        "NavigationDestination",
        &[
            call("url", |web, this, _| {
                let url = checked::<DestinationData>(&this).url.borrow().to_string();
                Ok(web.text(&url))
            }),
            call("key", |web, this, _| {
                let entry = live_target(web, &this);
                Ok(web.text(&entry.map_or_else(|| "".into(), |entry| entry.key())))
            }),
            call("id", |web, this, _| {
                let entry = live_target(web, &this);
                Ok(web.text(&entry.map_or_else(|| "".into(), |entry| entry.id())))
            }),
            call("index", |web, this, _| {
                let own = checked::<DestinationData>(&this);
                let entry = own.entry.as_ref();
                Ok(entry.map_or(Value::from(-1.0), |entry| index_of(web, own.global, entry)))
            }),
            call("sameDocument", |_, this, _| {
                Ok(checked::<DestinationData>(&this).is_same.into())
            }),
            call("getState", |web, this, _| {
                let own = checked::<DestinationData>(&this);
                let state = own.state.borrow().clone();
                unpack(web, own.global, state.as_ref())
            }),
        ],
    ),
    (
        "NavigationTransition",
        &[
            call("navigationType", |web, this, _| {
                Ok(web.text(checked::<TransitionData>(&this).kind))
            }),
            call("from", |_, this, _| {
                Ok(checked::<TransitionData>(&this).from)
            }),
            call("to", |_, this, _| {
                Ok(checked::<TransitionData>(&this).to.into())
            }),
            call("committed", |_, this, _| {
                Ok(checked::<TransitionData>(&this).committed.into())
            }),
            call("finished", |_, this, _| {
                Ok(checked::<TransitionData>(&this).finished.into())
            }),
        ],
    ),
    (
        "NavigationPrecommitController",
        &[
            call("redirect", redirect),
            call("addHandler", |web, this, args| {
                let (_, turn) = held_turn(web, this)?;
                turn.after.borrow_mut().push(args[0]);
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
    (
        "NavigateEvent",
        &[
            call("navigationType", |web, this, _| {
                changeable(web, this, "navigationType")
            }),
            call("info", |web, this, _| changeable(web, this, "info")),
            call("intercept", intercept),
            call("scroll", scroll),
        ],
    ),
];
