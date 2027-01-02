//! Going from one document to another: addresses, forms, frames, new windows
//! and the history.

use crate::bind::{Class, both, call};
use crate::clone::{Message, Reach};
use crate::confines::Confines;
use crate::csp::Policy;
use crate::document::{self, DocumentInfo, Moment, Ready, blank, info};
use crate::event;
use crate::fetching::{Mode, Outcome, Request, Response, Visit};
use crate::idl::Interface;
use crate::isolation::{Embedding, OpenerPolicy, demands_consent};
use crate::mime::Mime;
use crate::origin::Origin;
use crate::resource::{Departure, Record};
use crate::service::registry::{News, Reply, Seen, tell};
use crate::voyage::{Errand, Verdict, Voyage, kind_of};
use crate::web::Web;
use dom::{NodeRef, Tree, name};
use encoding::Encoding;
use gc::{AnyGc, Gc, List};
use js::object::Obj;
use js::value::{Result, Value};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};
use time::clock;
use url::Url;

/// How many steps a history keeps.
const MOST_STEPS: usize = 50;

/// How often a program may move through the history in [`WALK_SPAN`].
const MOST_WALKS: u32 = 200;

/// How often a program may change the entry of the history that is shown in
/// [`WALK_SPAN`].
const MOST_CHANGES: u32 = 200;

/// The time in which [`MOST_WALKS`] and [`MOST_CHANGES`] count.
const WALK_SPAN: Duration = Duration::from_secs(10);

/// Since when something was done and how often.
type Count = Cell<(Option<Instant>, u32)>;

/// The number of the document a frame is in and the number of the frame there,
/// or zeros for a window of its own.
pub type PlaceKey = (u32, u32);

/// The key of a window of its own.
const TOP: PlaceKey = (0, 0);

/// Where a document without an address of its own gets it from.
#[derive(Clone, Debug)]
pub struct Source {
    /// The origin.
    pub origin: Origin,
    /// Whether the address is safe from others.
    pub is_secure: bool,
    /// What addresses are relative to.
    pub base: Url,
    /// Which ties an empty document from there keeps to other windows.
    pub policy: OpenerPolicy,
    /// What its server keeps an empty document from there from.
    pub declared: Confines,
    /// The content security policies an empty document from there is under.
    pub csp: Vec<Rc<crate::csp::Policy>>,
}

/// What is noted about an entry of the history besides what it shows.
#[derive(Clone, Default)]
pub struct Notes {
    /// What a program keeps with it by the Navigation API.
    pub state: RefCell<Option<Rc<Message>>>,
    /// How far its document was scrolled when it was left.
    scroll: Cell<Option<(f64, f64)>>,
    /// Whether its address is kept from other documents, as the one it had
    /// wanted for its referrer.
    pub is_censored: Cell<bool>,
}

/// A document in the history.
pub struct Entry {
    /// What it was asked for with.
    request: Request,
    /// Its text, if it was given with the frame.
    text: Option<Rc<str>>,
    /// The address, which programs can change.
    url: Url,
    /// What a program keeps with it.
    state: Option<Rc<Message>>,
    /// The number of the document.
    document: u32,
    /// Where the document came from if its address does not tell.
    source: RefCell<Option<Source>>,
    /// Whether programs scroll themselves.
    is_manual: Cell<bool>,
    /// Tells its place in the history from others, whatever is shown there.
    key: RefCell<Rc<str>>,
    /// Tells it from all others.
    id: RefCell<Rc<str>>,
    /// What its window was called when it was last left for a document of
    /// another origin, which going back to it brings back.
    name: RefCell<String>,
    /// What the Navigation API and scrolling add to it.
    pub notes: Notes,
}

impl Entry {
    /// Returns a name for an entry or its place.
    fn new_name() -> RefCell<Rc<str>> {
        RefCell::new(crate::random::uuid().into())
    }

    /// Returns the address as text.
    pub fn address(&self) -> String {
        self.url.to_string()
    }

    /// Returns what tells its place in the history from others.
    pub fn key(&self) -> Rc<str> {
        Rc::clone(&self.key.borrow())
    }

    /// Returns what tells it from all others.
    pub fn id(&self) -> Rc<str> {
        Rc::clone(&self.id.borrow())
    }

    /// Reports whether two are the same for programs.
    pub fn is_same(&self, other: &Entry) -> bool {
        *self.id.borrow() == *other.id.borrow()
    }

    /// Returns the origin of its document, which one without an address of its own
    /// has from elsewhere.
    fn origin(&self) -> String {
        let source = self.source.borrow();
        match (self.url.scheme(), &*source) {
            ("about", Some(source)) => source.origin.text().to_owned(),
            _ => self.url.origin(),
        }
    }

    /// Reports whether two show the same document.
    pub fn shares_document(&self, other: &Entry) -> bool {
        self.document == other.document
    }

    /// Returns an entry for the same document with something else about it.
    fn with(&self, url: Url, state: Option<Rc<Message>>) -> Rc<Entry> {
        Rc::new(Entry {
            request: self.request.clone(),
            text: self.text.clone(),
            url,
            state,
            document: self.document,
            source: self.source.clone(),
            is_manual: self.is_manual.clone(),
            key: Entry::new_name(),
            id: Entry::new_name(),
            name: self.name.clone(),
            notes: Notes::default(),
        })
    }

    /// Takes over what programs tell another one by.
    fn take_names(&self, other: &Entry) {
        self.key.replace(other.key());
        self.id.replace(other.id());
    }
}

/// What all frames of a window show at one time.
type Step = Vec<(PlaceKey, Rc<Entry>)>;

/// The history of a window with its frames.
#[derive(Default)]
pub struct Session {
    /// The steps.
    steps: RefCell<Vec<Step>>,
    /// The number of the step that is shown.
    at: Cell<usize>,
    /// Tells apart windows that know nothing of each other.
    group: Cell<u32>,
    /// Whether a program opened it.
    is_opened: bool,
    /// Whether it was opened as a small window.
    is_popup: bool,
    /// The width, height and place on the screen of a small window, zero
    /// where it has none of its own.
    pub bounds: [u32; 4],
    /// What pages stored for as long as it is open.
    pub areas: RefCell<crate::storage::Areas>,
}

impl Session {
    /// Goes to a new step where a place shows something else.
    fn push(&self, key: PlaceKey, entry: Rc<Entry>) {
        let mut steps = self.steps.borrow_mut();
        steps.truncate(self.at.get() + 1);
        let mut next = steps.last().cloned().unwrap_or_default();
        put(&mut next, key, entry);
        steps.push(next);
        if steps.len() > MOST_STEPS {
            steps.remove(0);
        }
        self.at.set(steps.len() - 1);
    }

    /// Changes what a place shows in all steps that show the same.
    fn replace(&self, key: PlaceKey, old: Option<&Rc<Entry>>, entry: &Rc<Entry>) {
        let mut steps = self.steps.borrow_mut();
        if steps.is_empty() {
            steps.push(Step::new());
        }
        for (_, shown) in steps
            .iter_mut()
            .flatten()
            .filter(|(known, _)| *known == key)
        {
            if old.is_some_and(|old| Rc::ptr_eq(old, shown)) {
                *shown = Rc::clone(entry);
            }
        }
        put(&mut steps[self.at.get()], key, Rc::clone(entry));
    }

    /// Returns what a place showed in the current step.
    fn find(&self, key: PlaceKey) -> Option<Rc<Entry>> {
        let steps = self.steps.borrow();
        let step = steps.get(self.at.get())?;
        let found = step.iter().find(|(known, _)| *known == key);
        found.map(|(_, entry)| Rc::clone(entry))
    }

    /// Forgets what the frames of a document showed in the current step.
    fn forget_inside(&self, document: u32) {
        if let Some(step) = self.steps.borrow_mut().get_mut(self.at.get()) {
            step.retain(|((known, _), _)| *known != document);
        }
    }

    /// Returns what a place shows in the steps, each once.
    fn entries(&self, key: PlaceKey) -> Vec<Rc<Entry>> {
        let steps = self.steps.borrow();
        let mut all: Vec<Rc<Entry>> = Vec::new();
        for (_, entry) in steps.iter().flatten().filter(|(known, _)| *known == key) {
            if all.last().is_none_or(|last| !last.is_same(entry)) {
                all.push(Rc::clone(entry));
            }
        }
        all
    }

    /// Returns the step a way leads to, with its number, for what is in a place.
    fn step_for(&self, key: PlaceKey, aim: &Aim) -> Option<(usize, Step)> {
        let steps = self.steps.borrow();
        let now = self.at.get();
        let at = match aim {
            Aim::By(delta) => now.checked_add_signed(*delta as isize)?,
            Aim::At(wanted) => {
                let has = |step: &Step| {
                    let found = step.iter().find(|(known, _)| *known == key);
                    found.is_some_and(|(_, entry)| entry.key() == *wanted)
                };
                let all = steps.iter().enumerate().filter(|(_, step)| has(step));
                all.map(|(at, _)| at).min_by_key(|at| at.abs_diff(now))?
            }
        };
        Some((at, steps.get(at)?.clone()))
    }

    /// Returns how many steps there are.
    fn len(&self) -> usize {
        self.steps.borrow().len()
    }

    /// Makes its windows a group of their own.
    pub fn part(&self, group: u32) {
        self.group.set(group);
    }
}

/// Sets what a place shows in a step.
fn put(step: &mut Step, key: PlaceKey, entry: Rc<Entry>) {
    match step.iter_mut().find(|(known, _)| *known == key) {
        Some((_, shown)) => *shown = entry,
        None => step.push((key, entry)),
    }
}

impl Place {
    /// Returns the history it belongs to.
    pub fn session(&self) -> &Session {
        &self.session
    }

    /// Reports whether its document is being left right now.
    pub fn is_being_left(&self) -> bool {
        self.is_leaving.get()
    }

    /// Reports whether it still shows the empty document it began with.
    pub fn is_first(&self) -> bool {
        self.is_fresh.get()
    }

    /// Notes whether it is being left. Returns whether it was.
    pub fn set_leaving(&self, is_leaving: bool) -> bool {
        self.is_leaving.replace(is_leaving)
    }

    /// Notes that what a request returned is shown a little later.
    pub fn await_landing(&self, ticket: u32) {
        self.ticket.set(ticket);
    }
}

/// Where one document is shown after another: a window or a frame.
#[derive(Default)]
pub struct Place {
    /// Tells it from others for as long as the page runs.
    pub id: u32,
    /// The number of the last request for a document.
    pub visit: Cell<u32>,
    /// How often what it was about to show was given up.
    stops: Cell<u32>,
    /// Whether the document it waits for was asked for by the browser itself,
    /// which pages cannot replace on their own.
    is_typed: Cell<bool>,
    /// What it shows once it does not have to wait anymore.
    held: RefCell<Option<Held>>,
    /// Whether it has to wait.
    is_held: Cell<bool>,
    /// Tells it from others in the history.
    key: PlaceKey,
    /// The history.
    session: Rc<Session>,
    /// What it shows.
    entry: RefCell<Option<Rc<Entry>>>,
    /// The request for what comes next.
    ticket: Cell<u32>,
    /// Whether the document around it waits for what comes next.
    is_holding: Cell<bool>,
    /// Whether it still shows the empty document it began with.
    is_fresh: Cell<bool>,
    /// Whether it is being left.
    is_leaving: Cell<bool>,
    /// Whether it is about to be closed.
    is_closing: Cell<bool>,
    /// Whether another tab is in front of it.
    pub(crate) is_behind: Cell<bool>,
    /// Whether another window is used.
    pub(crate) is_left: Cell<bool>,
    /// What service workers know the next document by, with the registration
    /// that is for it.
    reserved: RefCell<Option<(String, Option<u32>)>>,
    /// The service worker that waits until the next document is there.
    follower: RefCell<Option<Reply>>,
    /// The ties the document it shows keeps to other windows, and the origin
    /// that goes with them.
    opener_policy: RefCell<(OpenerPolicy, String)>,
    /// Whether the next document is made by a program of the one that is
    /// shown, whose ties it keeps.
    keeps_policy: Cell<bool>,
    /// What whoever opened the window keeps all its documents from.
    pub inherited: Cell<Confines>,
    /// What the server of the next document keeps that from.
    pub declared: Cell<Confines>,
    /// The place of the window that opened it and may take it elsewhere from
    /// inside a sandbox, or zero.
    pub opened_by: Cell<u32>,
    /// Since when programs moved through the history and how often.
    walks: Count,
    /// Since when programs changed the entry that is shown and how often.
    changes: Count,
}

/// What is about to be shown in a window.
pub struct Landing {
    /// The number of the request it came with.
    ticket: u32,
    /// What the server returned.
    response: Response,
    /// The address, with the part of the document it points at.
    url: Url,
    /// What was asked for.
    asked: Rc<Entry>,
    /// What becomes of the document that is shown.
    how: How,
    /// How it began.
    departure: Departure,
    /// What the document around the window has to be told.
    owed: Option<Box<Record>>,
    /// Why there is nothing to show.
    failure: Option<String>,
}

impl Landing {
    /// Returns the number of the request it came with.
    pub fn ticket(&self) -> u32 {
        self.ticket
    }

    /// Returns what becomes of the document that is shown.
    pub fn how(&self) -> &How {
        &self.how
    }

    /// Returns the entry of the history it is going to have.
    pub fn entry(&self) -> Rc<Entry> {
        let made = self.asked.with(self.url.clone(), self.asked.state.clone());
        made.take_names(&self.asked);
        *made.notes.state.borrow_mut() = self.asked.notes.state.borrow().clone();
        made
    }

    /// Reports whether it is from an origin and came there on a way that did not
    /// leave it.
    pub fn stays_in(&self, origin: &str) -> bool {
        origin != "null"
            && self.failure.is_none()
            && !self.response.is_crossed
            && self.url.origin() == origin
    }

    /// Reports whether a view transition can lead there: not for the same
    /// document again, or when the user typed an address.
    pub fn may_be_shown(&self) -> bool {
        match self.how {
            How::Reload => false,
            How::Traverse(_) => true,
            _ => !self.departure.is_typed,
        }
    }
}

/// What a window that waits shows first: a request and the window it is from.
type Held = Option<(Request, Obj)>;

/// Where a way through the history leads.
enum Aim {
    /// Some steps further, or back.
    By(i32),
    /// To the nearest step with the entry that has a key.
    At(Rc<str>),
}

/// A step of a history that is about to be shown.
#[derive(Clone)]
pub struct Stride {
    /// The history.
    session: Rc<Session>,
    /// The number of the step.
    at: usize,
    /// What all frames show then.
    step: Step,
}

/// What becomes of the document that is shown.
#[derive(Clone)]
pub enum How {
    /// One can go back to it.
    Push,
    /// The new one takes its place.
    Replace,
    /// It is loaded again.
    Reload,
    /// It is left for one that was shown before or later.
    Traverse(Rc<Entry>),
}

/// How a window is opened.
#[derive(Clone, Copy, Default)]
pub struct Opening {
    /// Whether it learns nothing of the window that opens it.
    pub is_apart: bool,
    /// Whether the server is not told where it was opened.
    pub is_quiet: bool,
    /// Whether it is a small one.
    pub is_popup: bool,
    /// Whether the user wants it and not the page.
    pub is_users: bool,
    /// The width, height and place on the screen it asks for, zero where it
    /// asks for none.
    pub bounds: [u32; 4],
}

/// Returns the window or worker of a held cell.
fn object_of(cell: AnyGc) -> Obj {
    unsafe { Gc::from_ptr(cell.as_ptr().cast()) }
}

/// Reports whether a response is to be stored instead of shown.
fn is_download(response: &Response) -> bool {
    is_stored(response.header("content-disposition"), response.mime())
}

/// Reports whether a document that is served this way and has this type is to
/// be stored instead of shown.
pub fn is_stored(way: Option<&str>, mime: Option<Mime>) -> bool {
    let way = way.unwrap_or("").split(';').next().unwrap_or("").trim();
    if way.eq_ignore_ascii_case("attachment") {
        return true;
    }
    let Some(mime) = mime else {
        return false;
    };
    let is_shown = ["text", "image", "audio", "video"]
        .iter()
        .any(|kind| mime.essence.starts_with(&format!("{kind}/")));
    let is_known = mime.is_script()
        || [
            "application/json",
            "application/xml",
            "application/xhtml+xml",
        ]
        .contains(&mime.essence.as_str())
        || mime.essence.ends_with("+xml")
        || mime.essence.ends_with("+json");
    !is_shown && !is_known && mime.essence.contains('/')
}

/// Returns the last policy about referrers a server names.
fn policy_of(response: &Response) -> Option<String> {
    let given = response
        .all("referrer-policy")
        .flat_map(|text| text.split(','));
    let known = given
        .map(str::trim)
        .filter(|text| crate::fetching::is_policy(text));
    known.last().map(str::to_owned)
}

/// Returns the text of a response, in an encoding if nothing says otherwise.
fn read_text(response: &Response, kind: &str, fallback: Encoding) -> (String, &'static str) {
    let mime = response.mime();
    let is_plain = mime.is_some_and(|mime| {
        let name = mime.essence.as_str();
        name.ends_with("xml") || name.ends_with("json")
    });
    let fallback = if is_plain { Encoding::UTF_8 } else { fallback };
    let named = encoding::from_content_type(kind);
    let found = encoding::sniff(&response.body, named, fallback);
    (encoding::decode(&response.body, found), found.name())
}

/// Returns when a document changed, the way programs see it.
fn modified_of(response: &Response) -> String {
    let given = response.header("last-modified");
    given.map(str::to_owned).unwrap_or_default()
}

impl Web {
    /// Returns the global object behind the object that stands for a window.
    pub fn inner_of(&self, outer: Obj) -> Obj {
        outer
            .data::<js::vm::OuterData>()
            .map_or(outer, |data| data.global.get())
    }

    /// Returns the width, height and place on the screen of the window a
    /// global object belongs to, zero where it has none of its own.
    pub fn bounds_of(&self, global: Obj) -> [u32; 4] {
        let window = self.scope_of(global).and_then(|scope| {
            let window = scope.window.as_ref()?;
            window
                .frame
                .get()
                .is_none()
                .then(|| window.place.session().bounds)
        });
        window.unwrap_or_default()
    }

    /// Returns where a window is.
    pub(crate) fn place(&self, global: Obj) -> Rc<Place> {
        let scope = self.scope_of(global).expect("the object is a window");
        Rc::clone(&scope.window().place)
    }

    /// Returns what documents without an address get from a window.
    fn source_of(&self, global: Obj) -> Source {
        let scope = self.scope_of(global).expect("the object is a global");
        Source {
            origin: scope.origin.borrow().clone(),
            is_secure: scope.is_secure.get(),
            base: self.base_url(scope.document()),
            policy: self.policy_from(global),
            declared: self
                .scope_of(global)
                .expect("the object is a window")
                .window()
                .declared
                .get(),
            csp: self.policies(scope.document()),
        }
    }

    /// Returns the window the page began with, unless it was closed.
    pub fn main_window(&self) -> Option<Obj> {
        let first = self.roots.tops.borrow().first().copied()?;
        Some(self.inner_of(first))
    }

    /// Makes the place of a new frame or window.
    fn new_place(&self, key: PlaceKey, session: Rc<Session>) -> Rc<Place> {
        Rc::new(Place {
            id: self.next_number(),
            key,
            session,
            is_fresh: Cell::new(true),
            ..Place::default()
        })
    }

    /// Makes a window of its own, which others belong to only if there is
    /// one that opens it.
    pub fn new_top(&self, opener: Option<Obj>, how: Opening) -> Obj {
        let group = match opener.filter(|_| !how.is_apart) {
            Some(opener) => self.place(opener).session.group.get(),
            None => self.next_number(),
        };
        let areas = opener.filter(|_| !how.is_apart).map(|opener| {
            let place = self.place(opener);
            crate::storage::copy_areas(&place.session.areas.borrow())
        });
        let session = Session {
            areas: RefCell::new(areas.unwrap_or_default()),
            group: Cell::new(group),
            is_opened: opener.is_some(),
            is_popup: how.is_popup && !how.is_apart,
            bounds: if how.is_popup { how.bounds } else { [0; 4] },
            ..Session::default()
        };
        let place = self.new_place((0, 0), Rc::new(session));
        if let Some(opener) = opener {
            let ties = (self.policy_from(opener), self.origin_of(opener));
            *place.opener_policy.borrow_mut() = ties;
            let confines = self.confines_of(opener);
            if confines.has(Confines::ESCAPE) {
                place.inherited.set(confines);
            }
            place.opened_by.set(self.place(opener).id);
        }
        let source = opener
            .filter(|_| !how.is_apart)
            .map(|opener| self.source_of(opener));
        let global = self.new_window(None, None, source.as_ref(), place);
        if let Some(opener) = opener.filter(|_| !how.is_apart) {
            let outer = self.outer_of(opener).as_object();
            self.scope_of(global)
                .expect("just made")
                .window()
                .opener
                .set(outer);
        }
        let outer = self.outer_of(global).as_object().expect("windows have one");
        self.roots.tops.borrow_mut().push(outer);
        self.begin(global);
        global
    }

    /// Fills a new window with an empty document and notes it in the history.
    fn begin(&self, global: Obj) {
        self.fill_blank(global);
        let around = self.parent_of(global).or_else(|| {
            let opener = self.scope_of(global)?.window().opener.get()?;
            Some(self.inner_of(opener))
        });
        if let Some(around) = around {
            let mut url = self.shown_in(around).url.borrow().clone();
            url.set_raw_fragment(None);
            *self.shown_in(global).referrer.borrow_mut() = url.to_string();
        }
        let place = self.place(global);
        let mut request = Request::get(blank(), "document");
        request.mode = Mode::Navigate;
        let entry = Rc::new(Entry {
            url: request.url.clone(),
            request,
            text: None,
            state: None,
            document: self.number_of(global),
            source: RefCell::new(Some(self.source_of(global))),
            is_manual: Cell::new(false),
            key: Entry::new_name(),
            id: Entry::new_name(),
            name: RefCell::default(),
            notes: Notes::default(),
        });
        *place.entry.borrow_mut() = Some(Rc::clone(&entry));
        if place.session.find(place.key).is_none() {
            place.session.replace(place.key, None, &entry);
        }
        self.tell(|watcher| watcher.window_shown(self, global, None));
    }

    /// Returns what is known about the document of a window.
    fn shown_in(&self, global: Obj) -> Gc<DocumentInfo> {
        let scope = self.scope_of(global).expect("the object is a window");
        info(scope.document()).expect("documents of windows have data")
    }

    /// Returns the number of the document of a window.
    fn number_of(&self, global: Obj) -> u32 {
        self.shown_in(global).number.get()
    }

    /// Loads the content of a frame, or lets it wait for the view if it is
    /// lazy.
    pub fn load_frame(&self, node: NodeRef) {
        self.forget_lazy(node);
        self.load_frame_when(node, false);
    }

    /// Loads the content of a frame that waited for the view, which the
    /// document around it does not wait for.
    pub fn resume_frame(&self, node: NodeRef) {
        self.load_frame_when(node, true);
        if let Some(global) = self.info(node).window.get() {
            self.let_go(&self.place(global), Some(node));
        }
    }

    /// Loads the content of a frame, unless it is lazy and not ready.
    fn load_frame_when(&self, node: NodeRef, is_ready: bool) {
        let Some(parent) = self.global_for(node.owner()) else {
            return;
        };
        let is_gone = self
            .scope_of(parent)
            .is_none_or(|scope| scope.window().is_closed.get());
        if is_gone {
            return;
        }
        let own = self.info(node);
        let is_new = own.window.get().is_none();
        let mut before = None;
        let global = own.window.get().unwrap_or_else(|| {
            let around = self.shown_in(parent);
            let count = around.children.get() + 1;
            around.children.set(count);
            let session = Rc::clone(&self.place(parent).session);
            let key = (around.number.get(), count);
            before = session.find(key);
            let place = self.new_place(key, session);
            let source = self.source_of(parent);
            let made = self.new_window(Some(parent), Some(node), Some(&source), place);
            own.window.set(Some(made));
            if let Some(name) = crate::form::attribute(node, name::name) {
                let scope = self.scope_of(made).expect("just made");
                *scope.window().name.borrow_mut() = name;
            }
            self.begin(made);
            made
        });
        let element = node.as_element().expect("frames are elements");
        let maker = match element.local {
            name::frame => "frame",
            name::object => "object",
            name::embed => "embed",
            _ => "iframe",
        };
        let read = |local| element.attribute(local).map(|value| value.to_string());
        if !is_ready {
            let policy = read(name::referrerpolicy).unwrap_or_default();
            *own.frame_policy.borrow_mut() = policy.to_ascii_lowercase();
        }
        if let Some(entry) = before {
            let request = entry.request.clone();
            self.visit(
                global,
                parent,
                request,
                entry.text.clone(),
                How::Traverse(entry),
            );
            return;
        }
        let srcdoc = read(name::srcdoc);
        let from = match node.is_html(name::object) {
            true => name::data,
            false => name::src,
        };
        let src = read(from).filter(|src| !src.is_empty());
        let kept = own.frame_url.take().filter(|_| is_ready);
        let url = kept.or_else(|| self.resolve_url(node.owner(), &src?));
        let is_blank = |url: &Url| url.scheme() == "about" && url.path() == "blank";
        let is_lazy = !is_ready && node.is_html(name::iframe) && self.is_lazy(node);
        if is_lazy && (srcdoc.is_some() || url.as_ref().is_some_and(|url| !is_blank(url))) {
            *own.frame_url.borrow_mut() = url.filter(|_| srcdoc.is_none());
            self.defer_lazy(node);
            return;
        }
        if let Some(text) = srcdoc {
            let url = Url::parse("about:srcdoc", None).expect("the address is valid");
            let request = self.request_for(parent, url, false);
            self.visit(global, parent, request, Some(text.into()), How::Push);
            return;
        }
        let step = if !is_new && !self.shown_in(global).is_over.get() {
            How::Replace
        } else {
            How::Push
        };
        match url {
            Some(url) if !is_blank(&url) => {
                let is_script = url.scheme() == "javascript";
                let is_shown_blank = is_script && {
                    let wanted = crate::csp::Use::Inline {
                        kind: crate::csp::Inline::ScriptUrl,
                        nonce: "",
                        text: &url.to_string(),
                    };
                    self.permits_quietly(node.owner(), wanted)
                };
                if is_new && is_script {
                    self.tell(|watcher| watcher.stays_blank(self, global, is_shown_blank));
                }
                let mut request = self.request_for(parent, url, false);
                let policy = own.frame_policy.borrow().clone();
                if crate::fetching::is_policy(&policy) {
                    request.policy = policy;
                }
                self.guard(&mut request, node.owner(), Some(node));
                request.initiator = maker;
                self.visit(global, parent, request, None, step);
            }
            Some(url) if !is_new => {
                let request = self.request_for(parent, url, false);
                self.visit(global, parent, request, None, step);
            }
            None if !is_new => {
                let request = self.request_for(parent, blank(), false);
                self.visit(global, parent, request, None, step);
            }
            other => {
                if let Some(url) = other {
                    *self.shown_in(global).url.borrow_mut() = url;
                }
                if is_new {
                    self.tell(|watcher| watcher.stays_blank(self, global, true));
                    self.shown_in(global).is_over.set(true);
                    event::fire_at(self, node, "load", 0);
                }
            }
        }
    }

    /// Reports whether a window or one around it shows a document of another
    /// site than an address.
    pub fn is_under_strangers(&self, window: Option<Obj>, url: &Url) -> bool {
        let Some(own) = Origin::of(url) else {
            return false;
        };
        let up = |at: &Obj| self.parent_of(*at);
        std::iter::successors(window, up).any(|at| {
            let scope = self.scope_of(at);
            scope.is_some_and(|scope| !scope.origin.borrow().is_same_site(&own))
        })
    }

    /// Returns the request for a document another one leads to.
    pub fn request_for(&self, from: Obj, url: Url, is_quiet: bool) -> Request {
        let scope = self.scope_of(from).expect("the object is a window");
        let mut request = self.request(scope.document(), url, "document");
        request.mode = Mode::Navigate;
        request.is_lasting = true;
        if is_quiet {
            request.policy = "no-referrer".to_owned();
        }
        request
    }

    /// Takes a window to an address on behalf of another one, the way a
    /// program wants it.
    pub fn go(&self, global: Obj, from: Obj, url: Url, how: How) {
        let request = self.request_for(from, url, false);
        self.send(global, from, request, how, Errand::default());
    }

    /// Takes a window to what a request returns, or within its document if
    /// only the end of the address differs, with what the page brings along.
    /// Returns whether the document that is there lets it.
    pub fn send(&self, global: Obj, from: Obj, request: Request, how: How, errand: Errand) -> bool {
        let scope = self.scope_of(global).expect("the object is a window");
        if scope.window().is_closed.get() {
            return true;
        }
        let old = self.shown_in(global).url.borrow().clone();
        let url = &request.url;
        let is_inside = url.fragment().is_some()
            && url.without_fragment() == old.without_fragment()
            && request.body.is_none()
            && !matches!(how, How::Reload);
        if is_inside {
            self.go_inside(global, request.url, how, errand);
            return true;
        }
        let is_again = old == *url && !errand.is_pushed;
        let how = match how {
            How::Push if is_again && self.is_near(global, from) => How::Replace,
            how => how,
        };
        self.visit_as(global, from, request, None, how, errand)
    }

    /// Notes that the document a window waits for was asked for by the
    /// browser itself, as when a tool names an address. The empty page of a
    /// new tab stays in its history then.
    pub fn note_address_given(&self, window: Obj, is_given: bool) {
        let place = self.place(window);
        place.is_typed.set(is_given);
        if is_given && self.parent_of(window).is_none() {
            place.is_fresh.set(false);
        }
    }

    /// Goes to another part of a document, unless the page is against it.
    fn go_inside(&self, global: Obj, url: Url, how: How, errand: Errand) {
        let place = self.place(global);
        if place.is_leaving.get() {
            return;
        }
        let old = self.shown_in(global).url.borrow().clone();
        let Some(entry) = place.entry.borrow().clone() else {
            return;
        };
        let is_kept =
            matches!(how, How::Replace) || old == url && !errand.is_pushed || place.is_fresh.get();
        let how = if is_kept { How::Replace } else { How::Push };
        let state = errand.state.clone();
        let state = state.or_else(|| entry.notes.state.borrow().clone());
        let errand = Errand {
            state: state.clone(),
            ..errand
        };
        let voyage = Voyage::new(kind_of(&how), url.clone(), true, errand);
        if self.offer(global, voyage) != Verdict::Goes || self.is_gone(global) {
            return;
        }
        let Some(entry) = place.entry.borrow().clone() else {
            return;
        };
        let made = entry.with(url, None);
        *made.notes.state.borrow_mut() = state;
        let kind = kind_of(&how);
        let gone = self.note(global, &made, how);
        self.show_inside(global, &made, &entry, kind, &gone);
        if self.is_gone(global) {
            return;
        }
        if let Some(scope) = self.scope_of(global) {
            self.scroll_to_fragment(scope.document());
        }
        self.settle_turn(global);
    }

    /// Changes the address of a document and what a program keeps with its entry:
    /// `state` for the history and `own` for the Navigation API.
    pub fn change_address(
        &self,
        global: Obj,
        url: Url,
        state: Option<Rc<Message>>,
        own: Option<Rc<Message>>,
        how: How,
    ) {
        let place = self.place(global);
        let Some(entry) = place.entry.borrow().clone() else {
            return;
        };
        let made = entry.with(url.clone(), state);
        *made.notes.state.borrow_mut() = own;
        let how = if place.is_fresh.get() {
            How::Replace
        } else {
            how
        };
        let kind = kind_of(&how);
        let gone = self.note(global, &made, how);
        *self.shown_in(global).url.borrow_mut() = url;
        self.tell(|watcher| watcher.moved_inside(self, global, true));
        let realm = self.realm_of_window(global);
        self.in_realm(realm, || self.load_state(global, &made));
        self.announce(global, &entry, Some(kind), &gone);
    }

    /// Notes what a place shows now. Returns the objects programs have of entries
    /// that are gone by that.
    fn note(&self, global: Obj, entry: &Rc<Entry>, how: How) -> List<'_, Obj> {
        let place = self.place(global);
        let listed = self.listed_entries(&self.windows_of(&place.session));
        self.keep_scroll(global);
        let old = place.entry.replace(Some(Rc::clone(entry)));
        match how {
            How::Push => place.session.push(place.key, Rc::clone(entry)),
            How::Traverse(_) => {}
            _ => {
                if let Some(old) = old.as_ref().filter(|old| old.origin() == entry.origin()) {
                    entry.key.replace(old.key());
                    if matches!(how, How::Reload) {
                        entry.take_names(old);
                    }
                }
                place.session.replace(place.key, old.as_ref(), entry);
            }
        }
        self.dropped_entries(&listed)
    }

    /// Tells the page of a window that it shows another entry of its document.
    fn tell_state(&self, global: Obj) {
        let Some(scope) = self.scope_of(global).filter(|_| !self.is_gone(global)) else {
            return;
        };
        self.in_realm(scope.realm(), || {
            let fields = [
                ("state", scope.window().state.get()),
                ("hasUAVisualTransition", Value::FALSE),
            ];
            let interface = Interface::named("PopStateEvent");
            let made = event::new_event(self, interface, "popstate", 0, &fields);
            event::dispatch(self, global, made);
        });
    }

    /// Shows another entry of the same document than `from`, and tells the page
    /// about that and about objects of entries that are gone.
    fn show_inside(
        &self,
        global: Obj,
        entry: &Rc<Entry>,
        from: &Rc<Entry>,
        kind: &'static str,
        gone: &[Obj],
    ) {
        let scope = self.scope_of(global).expect("the object is a window");
        let own = self.shown_in(global);
        let old = from.url.clone();
        let url = entry.url.clone();
        (*own.url.borrow_mut()).clone_from(&url);
        self.find_target(scope.document(), &url);
        self.tell(|watcher| watcher.moved_inside(self, global, false));
        self.in_realm(scope.realm(), || {
            self.load_state(global, entry);
            self.announce(global, from, Some(kind), gone);
            if self.is_gone(global) {
                return;
            }
            if self.is_taken_over(global) {
                let held = vec![global.erase()];
                self.queue_task(held, |web, held| web.tell_state(object_of(held[0])));
                return;
            }
            self.tell_state(global);
            let is_manual = entry.is_manual.get();
            if kind == "traverse" && !is_manual && !self.is_gone(global) {
                self.restore_scroll(global);
            }
        });
        if old.fragment() == url.fragment() {
            return;
        }
        let (old, new) = (old.to_string(), url.to_string());
        self.queue_task(vec![global.erase()], move |web, held| {
            let global = object_of(held[0]);
            web.in_realm(web.realm_of_window(global), || {
                let fields = [("oldURL", web.text(&old)), ("newURL", web.text(&new))];
                let interface = Interface::named("HashChangeEvent");
                let made = event::new_event(web, interface, "hashchange", 0, &fields);
                event::dispatch(web, global, made);
            });
        });
    }

    /// Notes the element the address of a document points at.
    pub fn find_target(&self, document: NodeRef, url: &Url) {
        let Some(own) = info(document) else { return };
        let (target, directives) = crate::directive::split(url.fragment().unwrap_or_default());
        *own.directives.borrow_mut() = directives;
        let target = url.fragment().map(|_| target);
        own.target
            .set(target.and_then(|name| self.part_named(document, name)));
    }

    /// Returns the element of a document that the fragment of an address
    /// names.
    pub fn part_named(&self, document: NodeRef, name: &str) -> Option<NodeRef> {
        let decoded = url::percent_decode(name.as_bytes());
        let decoded = String::from_utf8_lossy(&decoded);
        let is_anchor = |node: &NodeRef| {
            node.is_html(dom::name::a)
                && crate::form::attribute(*node, dom::name::name)
                    .is_some_and(|value| *value == *decoded)
        };
        crate::text::by_id(document, name)
            .or_else(|| crate::text::by_id(document, &decoded))
            .or_else(|| dom::Tree::descendants(document).find(is_anchor))
    }

    /// Makes what a program kept with an entry available to it.
    fn load_state(&self, global: Obj, entry: &Entry) {
        let state = entry.state.as_ref().and_then(|state| {
            let made = state.unpack(self);
            made.ok().map(|(value, _)| value)
        });
        let scope = self.scope_of(global).expect("the object is a window");
        scope.window().state.set(state.unwrap_or(Value::NULL));
    }

    /// Lets go of the document around a frame, which waits for it.
    fn let_go(&self, place: &Place, frame: Option<NodeRef>) {
        if place.is_holding.replace(false)
            && let Some(frame) = frame
        {
            self.release_load(frame.owner());
        }
    }

    /// Reports whether a window is about to show another document.
    pub fn is_heading(&self, global: Obj) -> bool {
        self.place(global).ticket.get() != 0
    }

    /// Gives up what a window is about to show.
    pub fn stop_visit(&self, global: Obj) {
        let place = self.place(global);
        let ticket = place.ticket.take();
        self.stop_fetch(ticket);
        if ticket != 0 {
            self.tell(|watcher| {
                watcher.visit_ended(self, global, ticket, Some("net::ERR_ABORTED"))
            });
        }
        let scope = self.scope_of(global).expect("the object is a window");
        place.stops.set(place.stops.get() + 1);
        self.let_go(&place, scope.window().frame.get());
    }

    /// Gives up what a window is about to show and what its document still
    /// needs. Such a document is never told that it was loaded.
    fn stop_loading(&self, global: Obj) {
        let place = self.place(global);
        let is_holding = place.is_holding.replace(false);
        self.give_up_turn(global);
        self.stop_visit(global);
        let own = self.shown_in(global);
        if own.ready.get() != Ready::Complete {
            own.parser.borrow_mut().take();
            own.xml.borrow_mut().take();
            own.blocking.borrow_mut().take();
            own.soon.borrow_mut().clear();
            own.deferred.borrow_mut().clear();
            own.ordered.borrow_mut().clear();
            own.is_loaded.set(true);
            own.ready.set(Ready::Complete);
        }
        let scope = self.scope_of(global).expect("the object is a window");
        if let Some(frame) = scope.window().frame.get().filter(|_| is_holding)
            && let Some(around) = info(frame.owner())
        {
            around.blockers.set(around.blockers.get().saturating_sub(1));
            if around.ready.get() == Ready::Interactive
                && around.blockers.get() == 0
                && let Some(global) = around.global.get()
            {
                self.tell_loaded(global);
            }
        }
    }

    /// Takes a window to another document: what a request returns, or a text.
    /// Returns whether the document that is there lets it.
    pub fn visit(
        &self,
        global: Obj,
        from: Obj,
        request: Request,
        text: Option<Rc<str>>,
        how: How,
    ) -> bool {
        self.visit_as(global, from, request, text, how, Errand::default())
    }

    /// Does the same as [`Web::visit`] with what the page brings along.
    fn visit_as(
        &self,
        global: Obj,
        from: Obj,
        request: Request,
        text: Option<Rc<str>>,
        how: How,
        errand: Errand,
    ) -> bool {
        let scope = self.scope_of(global).expect("the object is a window");
        let place = self.place(global);
        if scope.window().is_closed.get() || place.is_leaving.get() {
            return true;
        }
        let frame = scope.window().frame.get();
        if request.url.scheme() == "javascript" {
            if self.is_near(global, from) {
                self.give_up_turn(global);
            }
            self.visit_script(global, from, &request.url);
            return true;
        }
        let shown = place.entry.borrow().clone();
        let state = match (&errand.state, &how) {
            (None, How::Reload) => shown.and_then(|shown| shown.notes.state.borrow().clone()),
            (state, _) => state.clone(),
        };
        if !matches!(how, How::Traverse(_)) && self.is_near(global, from) {
            let errand = Errand {
                state: state.clone(),
                ..errand
            };
            let voyage = Voyage::new(kind_of(&how), request.url.clone(), false, errand);
            if self.offer(global, voyage) != Verdict::Goes {
                return true;
            }
        }
        let mut request = request;
        let owner = match request.initiator {
            "navigation" => "",
            owner => owner,
        };
        if request.body.is_none() && self.nests_itself(global, &request.url) {
            request.url = blank();
        }
        request.initiator = "navigation";
        request.place = place.id;
        request.visit = match &how {
            How::Reload => Visit::Reload,
            How::Traverse(_) => Visit::History,
            _ => Visit::New,
        };
        let ticket = self.take_ticket();
        self.tell(|watcher| watcher.visit_began(self, global, ticket, &request));
        let may_leave = matches!(how, How::Traverse(_)) || self.may_be_left(global);
        if let Some(frame) = frame {
            self.forget_lazy(frame);
        }
        if scope.window().is_closed.get() || !may_leave {
            self.tell(|watcher| {
                watcher.visit_ended(self, global, ticket, Some("net::ERR_ABORTED"))
            });
            return may_leave;
        }
        if place.ticket.get() != 0 && place.is_typed.get() && !self.is_activated() {
            self.tell(|watcher| {
                watcher.visit_ended(self, global, ticket, Some("net::ERR_ABORTED"))
            });
            return true;
        }
        let departure = Departure {
            owner,
            is_typed: place.is_typed.get(),
            ..Departure::now()
        };
        place.is_typed.set(false);
        let old = place.ticket.take();
        self.stop_fetch(old);
        if old != 0 {
            self.tell(|watcher| watcher.visit_ended(self, global, old, Some("net::ERR_ABORTED")));
        }
        if let Some(frame) = frame
            && !place.is_holding.replace(true)
        {
            self.hold_load(frame.owner());
        }
        let outer = self.outer_of(global).as_object().expect("windows have one");
        let held = vec![outer.erase(), from.erase()];
        let parent = scope.window().parent.get();
        request.site = parent.map(|parent| self.site_around(parent));
        let asked = request.clone();
        let mut source = self.source_of(from);
        if request.client == 0 && from == global && matches!(how, How::Push) {
            source.origin = Origin::opaque();
        }
        let given = text.clone();
        let work = move |web: &Web, held: &[AnyGc], outcome: Outcome| {
            let global = web.inner_of(object_of(held[0]));
            let entry = match &how {
                How::Traverse(entry) => Rc::clone(entry),
                _ => Rc::new(Entry {
                    url: asked.url.clone(),
                    request: asked,
                    text,
                    state: kept_state(web, global, &how),
                    document: 0,
                    source: RefCell::new(Some(source)),
                    is_manual: Cell::new(false),
                    key: Entry::new_name(),
                    id: Entry::new_name(),
                    name: RefCell::default(),
                    notes: Notes {
                        state: RefCell::new(state),
                        ..Notes::default()
                    },
                }),
            };
            if entry.text.is_some() {
                web.place(global).keeps_policy.set(true);
            }
            web.show(global, outcome, &entry, how, departure);
        };
        let parent = self.parent_of(global);
        request.is_top = parent.is_none();
        request.is_foreign = self.is_under_strangers(parent, &request.url);
        request.embedding = parent.map_or_else(Embedding::default, |it| self.embedding_of(it));
        place.ticket.set(ticket);
        place.visit.set(ticket);
        match given {
            Some(text) => {
                let kind = "text/html;charset=utf-8".to_owned();
                let headers = vec![("Content-Type".to_owned(), kind)];
                let body = text.as_bytes().to_vec();
                let response = Response::new(request.url, 200, headers, body);
                self.answer(ticket, held, Ok(response), work)
            }
            None => self.fetch_as(ticket, request, held, work),
        };
        true
    }

    /// Reports whether two windows around a frame show an address already, so that
    /// it would go on to hold itself without an end.
    fn nests_itself(&self, global: Obj, url: &Url) -> bool {
        let wanted = url.without_fragment();
        let up = |at: &Obj| self.parent_of(*at);
        let around = std::iter::successors(self.parent_of(global), up);
        let is_it = |at: &Obj| self.shown_in(*at).url.borrow().without_fragment() == wanted;
        url.scheme() != "about" && around.filter(is_it).nth(1).is_some()
    }

    /// Runs an address that is a program and shows the text it returns.
    fn visit_script(&self, global: Obj, from: Obj, url: &Url) {
        if !self.is_near(global, from) {
            return;
        }
        let text = url.to_string();
        let wanted = self.scope_of(global).map(|scope| scope.document());
        let is_allowed = wanted.is_none_or(|document| {
            let wanted = crate::csp::Use::Inline {
                kind: crate::csp::Inline::ScriptUrl,
                nonce: "",
                text: &text,
            };
            self.may_script(document) && self.allows(document, None, wanted)
        });
        let stops = self.place(global).stops.get();
        let held = vec![global.erase(), from.erase()];
        let place = self.place(global);
        let scope = self.scope_of(global).expect("the object is a window");
        if let Some(frame) = scope.window().frame.get()
            && !place.is_holding.replace(true)
        {
            self.hold_load(frame.owner());
        }
        self.queue_task(held, move |web, held| {
            let (global, from) = (object_of(held[0]), object_of(held[1]));
            let scope = web.scope_of(global).expect("the object is a window");
            let place = web.place(global);
            let frame = scope.window().frame.get();
            let name = web.shown_in(global).url.borrow().to_string();
            let asker = web.scope_of(from).expect("the object is a window").realm();
            let may_run = is_allowed && place.stops.get() == stops;
            let source = may_run.then(|| {
                web.in_realm(asker, || {
                    let code = url::percent_decode(&text.as_bytes()["javascript:".len()..]);
                    let code = String::from_utf8_lossy(&code).into_owned();
                    web.compliant_program(&code)
                })
            });
            let value = source.flatten().and_then(|source| {
                web.enter(scope.realm(), || web.run_script(source.as_bytes(), &name))
            });
            let text = value.and_then(|value| value.as_string());
            let is_gone = scope.window().is_closed.get();
            if let Some(text) = text.filter(|_| !is_gone) {
                let kind = "text/html;charset=utf-8".to_owned();
                let headers = vec![("Content-Type".to_owned(), kind)];
                let url = web.shown_in(global).url.borrow().clone();
                place.keeps_policy.set(true);
                let body = text.to_string().into_bytes();
                let mut request = web.request_for(from, url.clone(), false);
                request.url = url.clone();
                let entry = Rc::new(Entry {
                    url: url.clone(),
                    request,
                    text: None,
                    state: None,
                    document: 0,
                    source: RefCell::new(Some(web.source_of(from))),
                    is_manual: Cell::new(false),
                    key: Entry::new_name(),
                    id: Entry::new_name(),
                    name: RefCell::default(),
                    notes: Notes::default(),
                });
                let response = Response::new(url, 200, headers, body);
                web.show(global, Ok(response), &entry, How::Replace, Departure::now());
            } else {
                if place.is_fresh.get()
                    && let Some(frame) = frame.filter(|_| !is_gone)
                {
                    web.shown_in(global).is_over.set(true);
                    event::fire_at(web, frame, "load", 0);
                }
                web.let_go(&place, frame);
            }
        });
    }

    /// Returns the window at a place.
    pub fn window_at(&self, place: u32) -> Option<Obj> {
        let globals = self.roots.globals.borrow();
        let mut globals = globals.iter().copied();
        globals.find(|global| {
            let window = self
                .scope_of(*global)
                .and_then(|scope| scope.window.as_ref());
            window.is_some_and(|window| window.place.id == place)
        })
    }

    /// Reports whether a frame keeps its documents apart from their origin.
    pub fn is_apart(&self, global: Obj) -> bool {
        self.confines_around(global).has(Confines::ORIGIN)
    }

    /// Returns the window around another one.
    pub fn parent_of(&self, global: Obj) -> Option<Obj> {
        self.scope_of(global)?.window.as_ref()?.parent.get()
    }

    /// Chooses what service workers know the next document of a window by,
    /// which a registration may be for.
    pub fn reserve_visitor(&self, global: Obj, registration: Option<u32>) -> String {
        let id = crate::random::uuid();
        let place = self.place(global);
        *place.reserved.borrow_mut() = Some((id.clone(), registration));
        id
    }

    /// Lets service workers know a new window.
    pub fn enter_window(&self, global: Obj) {
        let scope = self.scope_of(global).expect("the object is a window");
        let window = scope.window();
        let url = self.shown_in(global).url.borrow().clone();
        let is_remote = ["http", "https"].contains(&url.scheme());
        let above = window.parent.get().or_else(|| {
            let opener = window.opener.get()?;
            Some(self.inner_of(opener))
        });
        let above = above.and_then(|above| self.scope_of(above));
        let reserved = match is_remote {
            true => window.place.reserved.take(),
            false => None,
        };
        let (id, registration) = reserved.unwrap_or_else(|| {
            let registry = crate::service::registry::open(&self.shared.services);
            let known = above.filter(|_| !is_remote);
            let known = known.and_then(|above| registry.controller(above.visitor.get()));
            (crate::random::uuid(), known.map(|own| own.registration))
        });
        let parent = |global: &Obj| self.parent_of(*global);
        let around = std::iter::successors(window.parent.get(), parent);
        let seen = Seen {
            number: 0,
            id,
            url,
            kind: "window",
            frame: match (window.parent.get(), window.opener.get()) {
                (Some(_), _) => "nested",
                (_, Some(_)) => "auxiliary",
                _ => "top-level",
            },
            is_focused: window.parent.get().is_none(),
            focused_at: 0,
            around: around.map(|own| self.origin_of(own)).collect(),
        };
        self.enter_visitor(global, seen, registration);
    }

    /// Takes a window to an address on behalf of a service worker.
    pub fn go_for(&self, global: Obj, url: Url, reply: Reply) {
        *self.place(global).follower.borrow_mut() = Some(reply);
        self.queue_task(vec![global.erase()], move |web, held| {
            let global = object_of(held[0]);
            web.go(global, global, url, How::Push);
            if web.place(global).ticket.get() == 0 {
                web.tell_follower(global, true);
            }
        });
    }

    /// Tells the service worker that took a window elsewhere that it is there.
    fn tell_follower(&self, global: Obj, is_fine: bool) {
        let Some((mailbox, ticket)) = self.place(global).follower.take() else {
            return;
        };
        let scope = self.scope_of(global).expect("the object is a window");
        let seen = crate::service::registry::open(&self.shared.services)
            .seen(scope.visitor.get())
            .cloned();
        let result = match is_fine {
            true => Ok(seen),
            false => Err("Cannot navigate to the URL.".to_owned()),
        };
        tell(&mailbox, News::Went(ticket, result));
    }

    /// Shows what came back in a window.
    fn show(
        &self,
        global: Obj,
        outcome: Outcome,
        asked: &Rc<Entry>,
        how: How,
        departure: Departure,
    ) {
        let scope = self.scope_of(global).expect("the object is a window");
        let place = self.place(global);
        let frame = scope.window().frame.get();
        let ticket = place.ticket.take();
        if scope.window().is_closed.get() {
            self.let_go(&place, frame);
            return;
        }
        let outcome = match outcome {
            Ok(response) if frame.is_some() && !self.may_be_framed(global, &response) => {
                Err("net::ERR_BLOCKED_BY_RESPONSE".to_owned())
            }
            other => other,
        };
        let is_nothing =
            |response: &Response| [204, 205].contains(&response.status) || is_download(response);
        let around = self.parent_of(global).filter(|_| {
            let is_download = outcome.as_ref().is_ok_and(is_download);
            !departure.owner.is_empty() && !is_download
        });
        let owed = around.and_then(|around| {
            let response = outcome.as_ref().ok();
            self.note_frame(around, departure, &asked.request.url, response)
        });
        if let Ok(response) = outcome.as_ref()
            && is_nothing(response)
        {
            if let Some((around, record)) = around.zip(owed) {
                self.note_late(around, record);
            }
            if is_download(response) {
                let request = &asked.request;
                self.tell(|watcher| watcher.downloads(self, global, request, response, ""));
            }
            let why = Some("net::ERR_ABORTED");
            self.tell(|watcher| watcher.visit_ended(self, global, ticket, why));
            self.let_go(&place, frame);
            if place.is_fresh.get() && frame.is_none() && scope.window().opener.get().is_some() {
                self.close_top(self.outer_of(global).as_object().expect("windows have one"));
            }
            return;
        }
        let failure = outcome.as_ref().err().cloned();
        if let Some(message) = &failure
            && frame.is_none()
        {
            let message = format!("Failed to load {}: {message}", asked.url);
            self.client.console("error", &message);
        }
        if let Some(message) = &failure {
            self.tell(|watcher| watcher.visit_ended(self, global, ticket, Some(message)));
        }
        let response =
            outcome.unwrap_or_else(|_| Response::new(asked.url.clone(), 0, Vec::new(), Vec::new()));
        let mut url = response.url.clone();
        if url.fragment().is_none() {
            url.set_raw_fragment(asked.url.fragment().map(str::to_owned));
        }
        if matches!(&how, How::Traverse(_)) && response.url == asked.request.url {
            url.clone_from(&asked.url);
        }
        let landing = Landing {
            ticket,
            response,
            url,
            asked: Rc::clone(asked),
            how,
            departure,
            owed,
            failure,
        };
        if let Some(landing) = self.swap(global, landing) {
            self.take_place(global, landing, None);
        }
    }

    /// Shows something in a window whose view transition looked at what is there.
    /// Does nothing if the window is to show something else by now.
    pub fn arrive_late(&self, global: Obj, landing: Landing, crossing: Obj) {
        let place = self.place(global);
        if place.ticket.get() != landing.ticket {
            return self.give_up_crossing(crossing);
        }
        place.ticket.take();
        self.take_place(global, landing, Some(crossing));
    }

    /// Replaces the document of a window, given the `ViewTransition` of that if
    /// there is one.
    fn take_place(&self, global: Obj, landing: Landing, crossing: Option<Obj>) {
        let scope = self.scope_of(global).expect("the object is a window");
        let place = self.place(global);
        let frame = scope.window().frame.get();
        if scope.window().is_closed.get() {
            self.let_go(&place, frame);
            return;
        }
        let Landing {
            ticket: _,
            mut response,
            url,
            asked,
            how,
            departure,
            owed,
            failure,
        } = landing;
        let from = self.shown_entry(global);
        let old_number = self.number_of(global);
        let old_origin = self.origin_of(global);
        let is_new = place.is_fresh.get();
        let left = self.leave(global).filter(|_| !is_new);
        if scope.window().is_closed.get() {
            self.let_go(&place, frame);
            return;
        }
        if let Some(crossing) = crossing {
            self.leave_crossing(crossing);
        }
        let mut source = asked.source.borrow().clone();
        if failure.is_some() {
            source = source.map(|source| Source {
                origin: Origin::opaque(),
                ..source
            });
        }
        let is_gone = failure.is_some();
        let is_first = place.is_fresh.get();
        let severs = frame.is_none()
            && !place.keeps_policy.take()
            && self.takes_ties(&place, &url, source.as_ref(), &response, is_first);
        let stays = is_first && !severs && !self.shown_in(global).is_open.get();
        let policies = policies_of(&response);
        place.declared.set(Confines::declared(&policies));
        let (global, document) = self.navigate_window(
            global,
            url.clone(),
            source.as_ref(),
            is_gone,
            (severs, stays),
        );
        let is_elsewhere = !is_new && old_origin != self.origin_of(global);
        if is_elsewhere {
            self.swap_name(global, &place, &how);
        }
        let own = info(document).expect("just made");
        let is_near = old_origin != "null" && old_origin == self.origin_of(global);
        let keeps = match &how {
            How::Traverse(entry) => entry.origin() == self.origin_of(global),
            _ => is_near,
        };
        let kind = match &how {
            How::Push if is_first => "replace",
            how => kind_of(how),
        };
        self.note_way(document, from.filter(|_| is_near), kind);
        if let Some(crossing) = crossing.filter(|_| is_near) {
            self.hand_over(crossing, document);
        }
        let visit = match &how {
            How::Reload => "reload",
            How::Traverse(_) => "back_forward",
            _ => "navigate",
        };
        match &how {
            How::Traverse(entry) => own.number.set(entry.document),
            How::Reload => {
                own.number.set(old_number);
                place.session.forget_inside(old_number);
            }
            _ => {}
        }
        let entry = Rc::new(Entry {
            request: asked.request.clone(),
            text: asked.text.clone(),
            url,
            state: match how {
                _ if !keeps => None,
                How::Reload => {
                    let left = place.entry.borrow();
                    left.as_ref().and_then(|left| left.state.clone())
                }
                _ => asked.state.clone(),
            },
            document: own.number.get(),
            source: RefCell::new(source),
            is_manual: asked.is_manual.clone(),
            key: if keeps {
                asked.key.clone()
            } else {
                Entry::new_name()
            },
            id: if keeps {
                asked.id.clone()
            } else {
                Entry::new_name()
            },
            name: match &how {
                How::Traverse(entry) => entry.name.clone(),
                _ => RefCell::default(),
            },
            notes: match keeps {
                true => asked.notes.clone(),
                false => Notes::default(),
            },
        });
        let is_kept = place.is_fresh.replace(false) && !matches!(how, How::Traverse(_));
        let gone = match how {
            How::Traverse(old) => {
                *place.entry.borrow_mut() = Some(Rc::clone(&old));
                self.note(global, &entry, How::Replace)
            }
            How::Push if !is_kept => self.note(global, &entry, How::Push),
            How::Reload => self.note(global, &entry, How::Reload),
            _ => self.note(global, &entry, How::Replace),
        };
        self.dispose_entries(&gone);
        self.describe(global, &response, &asked.request);
        self.inherit_policies(global, &entry);
        self.note_ancestor_origins(global);
        let left = left.filter(|_| is_near);
        self.note_arrival(global, departure, &mut response, visit, left);
        self.owe_record(global, owed);
        let scope = self.scope_of(global).expect("just made");
        self.in_realm(scope.realm(), || self.load_state(global, &entry));
        self.tell(|watcher| watcher.window_shown(self, global, Some(&response)));
        self.tell_follower(global, failure.is_none());
        let kind = response.mime();
        let kind = kind.map_or_else(|| "text/html".to_owned(), |kind| kind.to_string());
        let kind = kind.as_str();
        let around = self.parent_of(global);
        let around = around.filter(|around| self.origin_of(*around) == self.origin_of(global));
        let fallback = match around.and_then(|around| info(self.scope_of(around)?.document())) {
            Some(around) => Encoding::for_label(around.encoding.get()).map(Encoding::output),
            None => Encoding::for_label("windows-1252"),
        };
        let fallback = fallback.unwrap_or(Encoding::UTF_8);
        let (text, encoding) = match kind.split(';').next() {
            Some(name) if name.starts_with("image/") && !name.ends_with("+xml") => {
                let is_framed = self.parent_of(global).is_some();
                let body = response.body.clone();
                (self.picture_page(document, body, is_framed), "UTF-8")
            }
            _ => read_text(&response, kind, fallback),
        };
        own.encoding.set(encoding);
        self.note_moment(document, Moment::Loading);
        if let Some(refresh) = response.header("refresh") {
            self.declare_refresh(document, refresh);
        }
        self.load_source(document, &text, kind);
    }

    /// Puts away what a window is called, as it goes to a document of another
    /// origin. Going back in the history brings the name of that entry back; a
    /// window that is not framed and that nobody opened is otherwise called
    /// nothing.
    fn swap_name(&self, global: Obj, place: &Place, how: &How) {
        let scope = self.scope_of(global).expect("just made");
        let window = scope.window();
        if let Some(left) = place.entry.borrow().as_ref() {
            left.name.borrow_mut().clone_from(&window.name.borrow());
        }
        match how {
            How::Traverse(entry) => window.name.borrow_mut().clone_from(&entry.name.borrow()),
            _ if window.parent.get().is_none() && window.opener.get().is_none() => {
                window.name.borrow_mut().clear();
            }
            _ => {}
        }
    }

    /// Puts a new document without content of its own from a server under the
    /// policies of the one that had it loaded. A frame's `srcdoc` takes those
    /// of the document around it instead.
    fn inherit_policies(&self, global: Obj, entry: &Entry) {
        let own = self.shown_in(global);
        let url = own.url.borrow().to_string();
        let is_local = url.starts_with("data:") || url.starts_with("about:blank");
        if let Some(source) = entry.source.borrow().as_ref().filter(|_| is_local) {
            own.csp.borrow_mut().extend(source.csp.iter().cloned());
            own.has_inherited_csp.set(true);
        }
    }

    /// Tells a new document what the server said about it.
    fn describe(&self, global: Obj, response: &Response, asked: &Request) {
        let scope = self.scope_of(global).expect("just made");
        let own = self.shown_in(global);
        let mut request = asked.clone();
        request.url = response.url.clone();
        *own.referrer.borrow_mut() = crate::fetching::referrer_for(&request).unwrap_or_default();
        *own.modified.borrow_mut() = modified_of(response);
        if let Some(document) = scope.document().as_document() {
            let language = response.header("content-language").unwrap_or_default();
            *document.language.borrow_mut() = language.to_owned();
        }
        *own.csp.borrow_mut() = policies_of(response);
        own.status.set(response.status);
        let around = scope.window().parent.get();
        let around = around.and_then(|parent| self.scope_of(parent));
        if let Some(policy) = policy_of(response) {
            *own.policy.borrow_mut() = policy;
        } else if own.url.borrow().scheme() == "about"
            && let Some(outer) = around.and_then(|around| info(around.document()))
        {
            let policy = outer.policy.borrow().clone();
            *own.policy.borrow_mut() = policy;
        }
        let is_local = ["about", "blob", "data"].contains(&own.url.borrow().scheme());
        let mut policies = crate::trusted::from_headers(response);
        if is_local && let Some(around) = around {
            policies.extend(around.trusted.policies.borrow().iter().cloned());
        }
        *scope.trusted.policies.borrow_mut() = policies;
        scope
            .embedding
            .set((!is_local).then(|| match scope.is_secure.get() {
                true => Embedding::of(response),
                false => Embedding::Open,
            }));
        let is_isolated = scope.is_secure.get()
            && match around {
                Some(around) => around.is_isolated.get() && (is_local || demands_consent(response)),
                None => {
                    let place = self.place(global);
                    let ties = place.opener_policy.borrow().0;
                    ties == OpenerPolicy::SameOriginIsolated
                }
            };
        scope.is_isolated.set(is_isolated);
        self.hide_shared_memory(global, is_isolated);
        let wish = response.header("origin-agent-cluster").map(str::trim);
        let origin = self.origin_of(global);
        let is_keyed = match (is_local, around) {
            _ if origin == "null" => true,
            (true, Some(around)) => around.window().is_keyed.get(),
            _ => *self
                .roots
                .clusters
                .borrow_mut()
                .entry(origin)
                .or_insert(wish == Some("?1")),
        };
        scope
            .window()
            .is_keyed
            .set(is_isolated || is_keyed && scope.is_secure.get());
    }

    /// Asks the documents of a window whether they can be left. The user is
    /// asked if a program wants that and the user did something there.
    pub fn ask_to_leave(&self, global: Obj) -> bool {
        let scope = self.scope_of(global).expect("the object is a window");
        let may_leave = self.in_realm(scope.realm(), || {
            let interface = Interface::named("BeforeUnloadEvent");
            let flags = event::flag::CANCELABLE;
            let made = event::new_event(self, interface, "beforeunload", flags, &[]);
            let is_free = event::dispatch(self, global, made);
            let text = crate::object::head(&made).and_then(|head| head.kept("returnValue"));
            let is_wanted = !is_free || text.is_some_and(|text| !self.string(text).is_empty());
            let question = crate::dialog::Question::Leave;
            !is_wanted || !self.was_active() || self.client.ask(question, "", "").is_some()
        });
        may_leave
            && self
                .frames(scope.document())
                .into_iter()
                .all(|frame| self.ask_to_leave(frame))
    }

    /// Tells the documents of a window that they are left.
    fn leave(&self, global: Obj) -> Option<(Instant, Instant)> {
        let scope = self.scope_of(global).expect("the object is a window");
        let place = self.place(global);
        if place.is_leaving.replace(true) {
            return None;
        }
        let document = scope.document();
        let own = self.shown_in(global);
        own.no_write.set(own.no_write.get() + 1);
        let is_censored = ["no-referrer", "origin"].contains(&own.policy.borrow().as_str());
        let number = own.number.get();
        for entry in place.session.entries(place.key) {
            if entry.document == number {
                entry.notes.is_censored.set(is_censored);
            }
        }
        let told = own.is_over.get().then(|| {
            self.in_realm(scope.realm(), || {
                let named = Some(event::Target::Node(document));
                let target = event::Target::Object(global);
                let interface = Interface::named("PageTransitionEvent");
                let fields = [("persisted", Value::FALSE)];
                let flags = event::flag::BUBBLES | event::flag::CANCELABLE;
                let made = event::new_event(self, interface, "pagehide", flags, &fields);
                event::dispatch_to(self, target, made, named);
                own.is_hidden.set(true);
                event::fire_at(self, document, "visibilitychange", event::flag::BUBBLES);
                let made = event::new_event(self, event::EVENT, "unload", 0, &[]);
                let start = Instant::now();
                event::dispatch_to(self, target, made, named);
                (start, Instant::now())
            })
        });
        for frame in self.frames(document) {
            self.leave(frame);
        }
        self.send_deferred(global);
        own.no_write.set(own.no_write.get() - 1);
        place.is_leaving.set(false);
        told
    }

    /// Forgets the window of a frame that was removed.
    pub fn unload_frame(&self, node: NodeRef) {
        let own = self.info(node);
        if let Some(global) = own.window.get() {
            let place = self.place(global);
            let ticket = place.ticket.take();
            self.leave(global);
            self.end_navigation(global);

            own.window.set(None);
            let inner = self.windows_in(global);
            self.destroy_window(global);
            for inner in inner {
                let scope = self.scope_of(inner).expect("the object is a window");
                if let Some(frame) = scope.window().frame.get() {
                    self.info(frame).window.set(None);
                }
            }
            self.tell(|watcher| watcher.frame_gone(self, global));
            self.stop_fetch(ticket);
            self.let_go(&place, Some(node));
        }
    }

    /// Moves along the history of a window, on behalf of another one if one is
    /// given.
    pub fn traverse(&self, global: Obj, delta: i32, asker: Option<Obj>) {
        self.queue_walk(global, Aim::By(delta), asker);
    }

    /// Moves through the history of a window to the nearest step in which it
    /// shows the entry with a key.
    pub fn traverse_to_key(&self, global: Obj, key: Rc<str>) {
        self.queue_walk(global, Aim::At(key), Some(global));
    }

    /// Counts something a program does with its history. Returns whether it did
    /// that at most `most` times lately.
    fn may_again(count: &Count, most: u32) -> bool {
        let (since, number) = match count.get() {
            (Some(since), number) if clock::since(since) < WALK_SPAN => (since, number + 1),
            _ => (clock::now(), 1),
        };
        count.set((Some(since), number));
        number <= most
    }

    /// Moves through the history of a window in a task.
    fn queue_walk(&self, global: Obj, aim: Aim, asker: Option<Obj>) {
        let outer = self.outer_of(global).as_object().expect("windows have one");
        let is_asked = asker.is_some();
        let held = [Some(outer), asker].into_iter().flatten();
        let held = held.map(|own| own.erase()).collect();
        self.queue_task(held, move |web, held| {
            let asker = is_asked.then(|| object_of(held[1]));
            let global = web.inner_of(object_of(held[0]));
            if !web.is_gone(global) {
                web.nested(|| web.walk_to(global, &aim, asker));
            }
        });
    }

    /// Moves through the history of a window, unless the page or a sandbox is
    /// against it.
    fn walk_to(&self, global: Obj, aim: &Aim, asker: Option<Obj>) {
        let place = self.place(global);
        let session = Rc::clone(&place.session);
        let refuse = |name: &str, message: &str| {
            if let Aim::At(key) = aim {
                self.refuse_traversal(global, key, name, message);
            }
        };
        let Some((at, step)) = session.step_for(place.key, aim) else {
            return refuse("AbortError", "There is no such entry anymore.");
        };
        let is_free = |(key, entry): &(PlaceKey, Rc<Entry>)| {
            let Some(asker) = asker else { return true };
            let there = self.holder_of(&session, *key);
            there.is_none_or(|there| {
                let shown = self.place(there).entry.borrow().clone();
                let is_same = shown.is_some_and(|shown| Rc::ptr_eq(&shown, entry));
                is_same || self.may_steer(asker, there)
            })
        };
        if !step.iter().all(is_free) {
            return refuse("SecurityError", "The window may not go there.");
        }
        for (key, entry) in &step {
            let there = self.holder_of(&session, *key);
            let there = there.filter(|there| self.crosses(*there, entry));
            if there.is_some_and(|there| !self.may_be_left(there)) {
                return refuse("AbortError", "The page wants to stay.");
            }
        }
        let own = step.iter().find(|(key, _)| *key == TOP).cloned();
        let stride = Stride { session, at, step };
        let top = self.holder_of(&stride.session, TOP);
        if let Some((top, (_, entry))) = top.zip(own)
            && self.is_step_away(top, &entry)
        {
            let again = stride.clone();
            match self.offer_entry(top, &entry, true, Some(again)) {
                Verdict::Goes => {}
                Verdict::Stays => return refuse("AbortError", "The navigation was canceled."),
                Verdict::Taken => return,
            }
        }
        self.take_stride(stride, false);
    }

    /// Reports whether a window shows another document than that of an entry.
    fn crosses(&self, global: Obj, entry: &Entry) -> bool {
        let place = self.place(global);
        let shown = place.entry.borrow();
        shown
            .as_ref()
            .is_some_and(|shown| !shown.shares_document(entry))
    }

    /// Asks the documents of a window whether they can be left, during which
    /// they cannot go elsewhere.
    fn may_be_left(&self, global: Obj) -> bool {
        let place = self.place(global);
        place.is_leaving.set(true);
        let may_leave = self.ask_to_leave(global);
        place.is_leaving.set(false);
        may_leave && !self.is_gone(global)
    }

    /// Reports whether a window shows another entry than one.
    fn is_step_away(&self, global: Obj, entry: &Rc<Entry>) -> bool {
        let place = self.place(global);
        let shown = place.entry.borrow();
        shown
            .as_ref()
            .is_some_and(|shown| !Rc::ptr_eq(shown, entry))
    }

    /// Asks the page of a window about an entry of the history it is about to
    /// show, unless that is from elsewhere.
    fn offer_entry(
        &self,
        global: Obj,
        entry: &Rc<Entry>,
        is_top: bool,
        step: Option<Stride>,
    ) -> Verdict {
        let Some(shown) = self.shown_entry(global) else {
            return Verdict::Goes;
        };
        if shown.origin() != entry.origin() {
            return Verdict::Goes;
        }
        let is_same = shown.shares_document(entry);
        let voyage = Voyage {
            entry: Some(Rc::clone(entry)),
            is_free: is_top && is_same,
            step,
            ..Voyage::new("traverse", entry.url.clone(), is_same, Errand::default())
        };
        self.offer(global, voyage)
    }

    /// Shows a step of the history in all its frames, whose pages are asked
    /// first. The one of the whole window was asked already; `is_taken` tells
    /// whether it goes on by itself.
    pub fn take_stride(&self, stride: Stride, is_taken: bool) {
        let Stride { session, at, step } = stride;
        session.at.set(at);
        for (key, entry) in step {
            let there = self.holder_of(&session, key);
            let Some(there) = there.filter(|there| self.is_step_away(*there, &entry)) else {
                continue;
            };
            let verdict = match key {
                TOP => Verdict::Goes,
                _ => self.offer_entry(there, &entry, false, None),
            };
            if verdict != Verdict::Goes {
                continue;
            }
            self.show_entry(there, &entry);
            if key != TOP || !is_taken {
                self.settle_turn(there);
            }
        }
    }

    /// Returns the window in a place of the history, if that is there.
    fn holder_of(&self, session: &Rc<Session>, key: PlaceKey) -> Option<Obj> {
        let globals = self.roots.globals.borrow();
        globals.iter().copied().find(|global| {
            let window = self
                .scope_of(*global)
                .and_then(|scope| scope.window.as_ref());
            window.is_some_and(|window| {
                window.place.key == key && Rc::ptr_eq(&window.place.session, session)
            })
        })
    }

    /// Returns the windows that share the history of a place.
    fn windows_of(&self, session: &Rc<Session>) -> Vec<Obj> {
        let globals = self.roots.globals.borrow();
        let is_in = |global: &Obj| {
            let window = self
                .scope_of(*global)
                .and_then(|scope| scope.window.as_ref());
            window.is_some_and(|window| Rc::ptr_eq(&window.place.session, session))
        };
        globals.iter().copied().filter(is_in).collect()
    }

    /// Shows an entry of the history in a window that shows another one.
    pub fn show_entry(&self, global: Obj, entry: &Rc<Entry>) {
        let place = self.place(global);
        let shown = place.entry.borrow().clone();
        let Some(shown) = shown else {
            return;
        };
        if shown.document == entry.document {
            self.keep_scroll(global);
            *place.entry.borrow_mut() = Some(Rc::clone(entry));
            self.show_inside(global, entry, &shown, "traverse", &[]);
            return;
        }
        let mut request = entry.request.clone();
        if request.body.is_none() {
            request.url.clone_from(&entry.url);
        }
        let how = How::Traverse(Rc::clone(entry));
        self.visit(global, global, request, entry.text.clone(), how);
    }

    /// Notes with the entry a window shows how far its document is scrolled.
    fn keep_scroll(&self, global: Obj) {
        let place = self.place(global);
        let scroll = self.shown_in(global).scroll.get();
        if let Some(entry) = &*place.entry.borrow() {
            entry.notes.scroll.set(Some(scroll));
        }
    }

    /// Scrolls the document of a window to where it was when the entry it shows
    /// was left.
    pub fn restore_scroll(&self, global: Obj) {
        let place = self.place(global);
        let entry = place.entry.borrow();
        let entry = entry.as_ref();
        let to = entry.and_then(|entry| entry.notes.scroll.get());
        if let Some(to) = to {
            self.scroll_document(self.shown_document(global), to);
        }
    }

    /// Loads the document of a window again, past responses that were kept if
    /// the flag is set.
    pub fn reload(&self, global: Obj, is_fresh: bool) {
        self.reload_as(global, is_fresh, Errand::default());
    }

    /// Does the same as [`Web::reload`] with what the page brings along.
    pub fn reload_as(&self, global: Obj, is_fresh: bool, errand: Errand) {
        let place = self.place(global);
        let Some(entry) = place.entry.borrow().clone() else {
            return;
        };
        let mut request = entry.request.clone();
        if request.body.is_none() {
            request.url.clone_from(&entry.url);
        }
        let cache = if is_fresh { "no-store" } else { "reload" };
        cache.clone_into(&mut request.cache);
        let text = entry.text.clone();
        self.visit_as(global, global, request, text, How::Reload, errand);
    }

    /// Returns the windows in the frames of a window and those in them.
    pub fn windows_in(&self, global: Obj) -> Vec<Obj> {
        let mut found = vec![global];
        let scope = self.scope_of(global).expect("the object is a window");
        for frame in self.frames(scope.document()) {
            found.extend(self.windows_in(frame));
        }
        found
    }

    /// Returns the window a name stands for in another one, or nothing if a
    /// new one is wanted.
    pub fn find_window(&self, from: Obj, name: &str) -> Option<Obj> {
        let parent = |global: Obj| self.scope_of(global)?.window().parent.get();
        let ancestors = std::iter::successors(Some(from), |global| parent(*global));
        match name.to_ascii_lowercase().as_str() {
            "" | "_self" => return Some(from),
            "_blank" => return None,
            "_parent" => return Some(parent(from).unwrap_or(from)),
            "_top" => return ancestors.last(),
            _ => {}
        }
        let is_named = |global: &Obj| {
            let scope = self.scope_of(*global).expect("the object is a window");
            *scope.window().name.borrow() == name && !self.place(*global).is_closing.get()
        };
        for outer in ancestors {
            let found = self.windows_in(outer).into_iter().find(is_named);
            if found.is_some() {
                return found;
            }
        }
        let group = self.place(from).session.group.get();
        let tops = self.roots.tops.borrow().clone();
        let tops = tops.into_iter().map(|top| self.inner_of(top));
        let mut near = tops.filter(|top| self.place(*top).session.group.get() == group);
        near.find_map(|top| self.windows_in(top).into_iter().find(is_named))
    }

    /// Returns the ties an empty document made by a window keeps to other
    /// windows: those of the window around all of it if that is of its origin.
    fn policy_from(&self, global: Obj) -> OpenerPolicy {
        let up = |at: &Obj| self.parent_of(*at);
        let top = std::iter::successors(Some(global), up)
            .last()
            .unwrap_or(global);
        if self.origin_of(top) != self.origin_of(global) {
            return OpenerPolicy::UnsafeNone;
        }
        self.place(top).opener_policy.borrow().0
    }

    /// Reports whether the windows a window opens learn nothing of it, being
    /// inside a document that keeps to its own origin and not of that.
    fn cuts_openers(&self, from: Obj) -> bool {
        let up = |at: &Obj| self.parent_of(*at);
        let top = std::iter::successors(Some(from), up).last().unwrap_or(from);
        self.origin_of(top) != self.origin_of(from)
            && self.place(top).opener_policy.borrow().0.cuts_strangers()
    }

    /// Notes which ties the next document of a window of its own keeps, which
    /// came from `url` with a response. Returns whether the window leaves its
    /// group for it. An empty document and one from a blob take the ties of
    /// whoever asked for them, and only secure servers can name some.
    fn takes_ties(
        &self,
        place: &Place,
        url: &Url,
        source: Option<&Source>,
        response: &Response,
        is_first: bool,
    ) -> bool {
        let is_secure = url.scheme() == "https"
            || ["localhost", "127.0.0.1", "[::1]"].contains(&url.hostname().as_str());
        let policy = match url.scheme() {
            "about" | "blob" => source.map(|source| source.policy).unwrap_or_default(),
            "http" | "https" if is_secure => OpenerPolicy::of(response),
            _ => OpenerPolicy::UnsafeNone,
        };
        let own = Origin::of(url).or_else(|| source.map(|source| source.origin.clone()));
        let origin = own.map_or_else(|| "null".to_owned(), |own| own.text().to_owned());
        let active = place.opener_policy.replace((policy, origin.clone()));
        OpenerPolicy::parts((active.0, &active.1), (policy, &origin), is_first)
    }

    /// Reports whether the document of a window may take another one elsewhere,
    /// and tells the console if not.
    fn may_go(&self, from: Obj, to: Obj) -> bool {
        let is_free = self.may_steer(from, to);
        if !is_free {
            let message = "Unsafe attempt to initiate navigation: the frame attempting it is \
                           sandboxed, and is therefore disallowed from navigating its ancestors.";
            self.report_to_console(self.shown_document(from), "security", message);
        }
        is_free
    }

    /// Returns the document a window shows.
    fn shown_document(&self, global: Obj) -> NodeRef {
        let scope = self.scope_of(global).expect("the object is a window");
        scope.document()
    }

    /// Goes to an address in the window with a name or a new one. Returns the
    /// window and whether it is new.
    pub fn open_window(
        &self,
        from: Obj,
        name: &str,
        request: Option<Request>,
        how: Opening,
        step: How,
        errand: Errand,
    ) -> Option<(Obj, bool)> {
        if let Some(found) = self.find_window(from, name) {
            if let Some(request) = request
                && self.may_go(from, found)
            {
                self.send(found, from, request, step, errand);
            }
            return Some((found, false));
        }
        if self.shown_in(from).no_write.get() > 0 && self.place(from).is_leaving.get() {
            return None;
        }
        let document = self.shown_document(from);
        if !how.is_users && !self.is_free(document, Confines::POPUPS, "opening a window") {
            return None;
        }
        let how = Opening {
            is_apart: how.is_apart || self.cuts_openers(from),
            ..how
        };
        if !how.is_users {
            self.use_activation();
        }
        let made = self.new_top(Some(from), how);
        let scope = self.scope_of(made).expect("just made");
        if !name.eq_ignore_ascii_case("_blank") && !self.cuts_openers(from) {
            name.clone_into(&mut scope.window().name.borrow_mut());
        }
        let is_blank =
            |request: &Request| request.url.scheme() == "about" && request.url.path() == "blank";
        if let Some(request) = request.as_ref().filter(|own| is_blank(own)) {
            self.shown_in(made)
                .url
                .borrow_mut()
                .clone_from(&request.url);
        }
        let first = request.filter(|request| !is_blank(request));
        let url = first.as_ref().map(|request| request.url.to_string());
        let url = url.unwrap_or_default();
        let first = first.map(|request| (request, from));
        if self.ask_watcher(|watcher| watcher.opened(self, made, from, &url, how)) {
            let place = self.place(made);
            place.is_held.set(true);
            *place.held.borrow_mut() = Some(first);
            self.tell(|watcher| watcher.holds(self, made));
        } else {
            self.show_first(made, first);
        }
        Some((made, true))
    }

    /// Shows what a new window is for.
    fn show_first(&self, global: Obj, first: Held) {
        match first {
            Some((request, from)) => {
                let is_script = request.url.scheme() == "javascript";
                self.visit(global, from, request, None, How::Replace);
                if is_script {
                    self.queue_task(vec![global.erase()], |web, held| {
                        let global = object_of(held[0]);
                        web.tell(|watcher| watcher.stays_blank(web, global, true));
                        web.tell_loaded(global);
                    });
                }
            }
            None => {
                self.tell(|watcher| watcher.stays_blank(self, global, true));
                self.queue_task(vec![global.erase()], |web, held| {
                    let global = object_of(held[0]);
                    let scope = web.scope_of(global).expect("the object is a window");
                    if !scope.window().is_closed.get() {
                        web.shown_in(global).is_over.set(true);
                        web.tell(|watcher| watcher.became(web, global, Ready::Complete));
                    }
                });
            }
        }
    }

    /// Lets a new window that waits show what it is for.
    pub fn release_window(&self, global: Obj) {
        let place = self.place(global);
        if place.is_held.replace(false) {
            let first = place.held.borrow_mut().take();
            self.show_first(global, first.flatten());
        }
    }

    /// Reports whether a window waits before it shows anything.
    pub fn is_held(&self, global: Obj) -> bool {
        self.place(global).is_held.get()
    }

    /// Returns the addresses in the history of a window, with the number of the
    /// one that is shown.
    pub fn history(&self, global: Obj) -> (usize, Vec<(u32, String)>) {
        let place = self.place(global);
        let steps = place.session.steps.borrow();
        let shown = steps.iter().map(|step| {
            let entry = step.iter().find(|(key, _)| *key == place.key);
            entry.map_or((0, String::new()), |(_, entry)| {
                (entry.document, entry.url.to_string())
            })
        });
        (place.session.at.get(), shown.collect())
    }

    /// Stores what a link leads to. The name is what the page suggests.
    pub fn save_link(&self, from: Obj, request: Request, name: String) {
        let document = self.shown_document(from);
        if !self.is_free(document, Confines::DOWNLOADS, "a download") {
            return;
        }
        let asked = request.clone();
        self.fetch(request, vec![from.erase()], move |web, held, outcome| {
            let from = object_of(held[0]);
            match &outcome {
                Ok(response) => {
                    web.tell(|watcher| watcher.downloads(web, from, &asked, response, &name));
                }
                Err(_) => {
                    let url = asked.url.to_string();
                    web.tell(|watcher| watcher.download_failed(web, from, &url, &name));
                }
            }
        });
    }

    /// Goes where a link leads, or stores that if the user wants it or the page
    /// does and may. `is_users` tells whether the user followed it and no
    /// program.
    pub fn follow_link(&self, node: NodeRef, is_apart: bool, is_saved: bool, is_users: bool) {
        let Some(link) = node.as_element() else {
            return;
        };
        let read = |local| link.attribute(local).map(|value| value.to_string());
        let address = crate::activation::address_of(node);
        let (Some(from), Some(href)) = (self.global_for(node.owner()), address) else {
            return;
        };
        let Some(url) = self.resolve_url(node.owner(), &href) else {
            return;
        };
        let target = if is_apart {
            "_blank".to_owned()
        } else {
            let target = read(name::target);
            clean_target(target.unwrap_or_else(|| self.base_target(node.owner())))
        };
        let rel = read(name::rel).unwrap_or_default().to_ascii_lowercase();
        let has = |word| rel.split_ascii_whitespace().any(|known| known == word);
        let is_quiet = has("noreferrer");
        let is_new = target.eq_ignore_ascii_case("_blank");
        let how = Opening {
            is_apart: is_quiet || has("noopener") || is_new && !has("opener"),
            is_quiet,
            is_popup: false,
            bounds: [0; 4],
            is_users: is_apart,
        };
        self.send_pings(node, &url);
        let mut request = self.request_for(from, url, is_quiet);
        if let Some(policy) = read(name::referrerpolicy).filter(|_| !is_quiet) {
            let policy = policy.to_ascii_lowercase();
            if crate::fetching::is_policy(&policy) {
                request.policy = policy;
            }
        }
        let errand = Errand {
            is_users,
            source: Some(node),
            ..Errand::default()
        };
        let origin = self.origin_of(from);
        let is_ours =
            ["blob", "data"].contains(&request.url.scheme()) || request.url.origin() == origin;
        let is_kept = is_ours && link.has_attribute(name::download);
        if is_saved || is_kept {
            let name = read(name::download).unwrap_or_default();
            let voyage = Voyage {
                download: Some(name.clone()),
                ..Voyage::new("push", request.url.clone(), false, errand)
            };
            if !is_kept || self.offer(from, voyage) == Verdict::Goes {
                if is_kept {
                    self.give_up_turn(from);
                }
                self.save_link(from, request, name);
            }
            return;
        }
        let is_near = request.url.fragment().is_some()
            && self.find_window(from, &target).is_some_and(|there| {
                let shown = self.shown_in(there).url.borrow().without_fragment();
                shown == request.url.without_fragment()
            });
        if is_near && !is_apart {
            self.open_window(from, &target, Some(request), how, How::Push, errand);
            return;
        }
        let held = vec![from.erase(), node.erase()];
        self.queue_task(held, move |web, held| {
            let from = object_of(held[0]);
            web.open_window(from, &target, Some(request), how, How::Push, errand);
        });
    }

    /// Returns the target links and forms of a document have by default.
    pub fn base_target(&self, document: NodeRef) -> String {
        let mut nodes = document.descendants();
        let target = nodes.find_map(|node| {
            let base = node.as_element().filter(|_| node.is_html(name::base))?;
            base.attribute(name::target).map(|value| value.to_string())
        });
        target.unwrap_or_default()
    }

    /// Closes a window a program opened.
    fn close_window(&self, global: Obj) {
        let place = self.place(global);
        let scope = self.scope_of(global).expect("the object is a window");
        let may = place.session.is_opened || place.session.len() < 2;
        if scope.window().frame.get().is_some() || !may || place.is_closing.replace(true) {
            return;
        }
        let outer = self.outer_of(global).as_object().expect("windows have one");
        self.queue_task(vec![outer.erase()], |web, held| {
            let outer = object_of(held[0]);
            if web.ask_to_leave(web.inner_of(outer)) {
                web.close_top(outer);
            } else {
                web.place(web.inner_of(outer)).is_closing.set(false);
            }
        });
    }

    /// Closes the window an object stands for without asking it.
    pub fn close_top(&self, outer: Obj) {
        let global = self.inner_of(outer);
        self.place(global).is_closing.set(true);
        self.leave(global);
        self.stop_visit(global);
        self.destroy_window(global);
        self.roots.tops.borrow_mut().retain(|top| *top != outer);
        self.tell(|watcher| watcher.closed(self, outer));
    }

    /// Reports whether the window of a global object is being closed, or one
    /// around it.
    pub fn is_closing(&self, global: Obj) -> bool {
        let scope = self.scope_of(global);
        let around = scope.and_then(|scope| scope.window.as_ref()?.parent.get());
        self.place(global).is_closing.get() || around.is_some_and(|around| self.is_closing(around))
    }
}

/// Returns the number a window feature asks for: the one its text begins with,
/// at least `least`, which a negative one gives. Text that begins with no
/// number, or with zero, asks for nothing and gives zero.
fn asked_number(text: &str, least: u32) -> u32 {
    let text = text.trim_start();
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    let end = digits.find(|c: char| !c.is_ascii_digit());
    let number: u32 = digits[..end.unwrap_or(digits.len())].parse().unwrap_or(0);
    match number {
        0 => 0,
        _ if text.starts_with('-') => least,
        _ => number.max(least),
    }
}

/// Reads what a program wants of a new window.
fn read_features(text: &str) -> Opening {
    let mut how = Opening::default();
    let is_space = |c: char| c.is_ascii_whitespace() || c == '=' || c == ',';
    let mut rest = text.trim_start_matches(is_space);
    let mut found: Vec<(String, String)> = Vec::new();
    while !rest.is_empty() {
        let end = rest.find(is_space).unwrap_or(rest.len());
        let name = rest[..end].to_ascii_lowercase();
        rest = &rest[end..];
        let next = rest
            .find(|c: char| c == ',' || !is_space(c))
            .unwrap_or(rest.len());
        let between = &rest[..next];
        let mut value = "";
        if between.contains('=') {
            rest = rest[next..].trim_start_matches(|c| is_space(c) && c != ',');
            let end = rest.find(is_space).unwrap_or(rest.len());
            value = &rest[..end];
            rest = &rest[end..];
        }
        found.push((name, value.to_ascii_lowercase()));
        rest = rest.trim_start_matches(is_space);
    }
    let is_on = |value: &str| {
        let digits = value.trim_start_matches(['-', '+']);
        let digits = digits
            .split(|c: char| !c.is_ascii_digit())
            .next()
            .unwrap_or("");
        value.is_empty()
            || value == "yes"
            || value == "true"
            || !digits.trim_start_matches('0').is_empty()
    };
    let get = |wanted: &str| found.iter().find(|(name, _)| name == wanted);
    let asks = |wanted: &str| get(wanted).is_some_and(|(_, value)| is_on(value));
    how.is_quiet = asks("noreferrer");
    how.is_apart = how.is_quiet || asks("noopener");
    let quiet = ["noopener", "noreferrer"];
    let others = found
        .iter()
        .any(|(name, _)| !quiet.contains(&name.as_str()));
    let has = |wanted: &str, default: bool| match get(wanted) {
        Some((_, value)) => is_on(value),
        None => default,
    };
    how.is_popup = match get("popup") {
        Some((_, value)) => is_on(value),
        None if !others => false,
        None => {
            !(has("location", false) || has("toolbar", false))
                || !has("menubar", false)
                || !has("resizable", true)
                || !has("scrollbars", false)
                || !has("status", false)
        }
    };
    let number = |names: [&str; 2], least: u32| {
        let value = get(names[0]).or_else(|| get(names[1]));
        value.map_or(0, |(_, value)| asked_number(value, least))
    };
    how.bounds = [
        number(["width", "innerwidth"], 100),
        number(["height", "innerheight"], 100),
        number(["left", "screenx"], 0),
        number(["top", "screeny"], 0),
    ];
    how
}

/// Returns the target of a link or form. One that swallowed markup, as when a
/// quote is missing, stands for a new window.
pub fn clean_target(target: String) -> String {
    match target.contains(['\t', '\n', '\r']) && target.contains('<') {
        true => "_blank".to_owned(),
        false => target,
    }
}

/// Opens a window for a program.
///
/// # Errors
///
/// Fails if the address is not valid.
pub fn open(web: &Web, this: Obj, args: &[Value]) -> Result {
    let given = |value: Value| (value != Value::UNDEFINED).then(|| web.string(value));
    let text = given(args[0]).unwrap_or_default();
    let target = given(args[1]).filter(|target| !target.is_empty());
    let target = target.unwrap_or_else(|| "_blank".to_owned());
    let mut how = read_features(&given(args[2]).unwrap_or_default());
    let from = web.entry_realm().unwrap_or_else(|| web.realm()).global;
    how.is_apart |= web.cuts_openers(this);
    let request = if text.is_empty() {
        None
    } else {
        let url = web.resolve_url(
            web.scope_of(from)
                .map_or_else(|| web.document(), |scope| scope.document()),
            &text,
        );
        let Some(url) = url else {
            let message = format!("Unable to open a window with invalid URL '{text}'.");
            return Err(web.fail_dom("SyntaxError", &message));
        };
        Some(web.request_for(from, url, how.is_quiet))
    };
    let errand = Errand::default();
    let found = web.open_window(this, &target, request, how, How::Push, errand);
    let Some((global, is_new)) = found else {
        return Ok(Value::NULL);
    };
    if how.is_apart && is_new {
        return Ok(Value::NULL);
    }
    if !is_new && global != this && !how.is_apart {
        let scope = web.scope_of(global).expect("the object is a window");
        if scope.window().opener.get().is_none() {
            scope.window().opener.set(web.outer_of(this).as_object());
        }
    }
    let is_special = ["_self", "_parent", "_top"]
        .iter()
        .any(|special| target.eq_ignore_ascii_case(special));
    if how.is_apart && !is_special {
        return Ok(Value::NULL);
    }
    Ok(web.outer_of(global))
}

/// The data of the history object: its window.
struct HistoryData(Obj);

unsafe impl gc::Trace for HistoryData {
    fn trace(&self, marker: &mut gc::Marker) {
        self.0.trace(marker);
    }
}

/// Makes the history object of a window.
fn new_history(web: &Web, this: Obj) -> Result {
    web.kept(this, "history", || {
        web.in_realm(web.realm_of_window(this), || {
            Ok(web.new_platform(Interface::named("History"), HistoryData(this)))
        })
    })
}

/// Returns the window a history belongs to.
///
/// # Errors
///
/// Fails if the window shows something else.
fn active(web: &Web, this: Obj) -> Result<Obj> {
    let data = crate::object::data::<HistoryData>(&this);
    let global = data.expect("the interface was checked").0;
    let scope = web.scope_of(global).expect("the object is a window");
    if scope.window().is_closed.get() {
        let message = "The document is not fully active.";
        return Err(web.fail_dom("SecurityError", message));
    }
    Ok(global)
}

/// Reports whether the address of a document may be changed to another.
pub fn may_become(old: &Url, new: &Url) -> bool {
    let is_like = |old: &Url| {
        old.scheme() == new.scheme()
            && old.host_and_port() == new.host_and_port()
            && old.username() == new.username()
            && old.password() == new.password()
    };
    match new.scheme() {
        _ if old == new => true,
        "http" | "https" => is_like(old),
        "file" => is_like(old) && old.path() == new.path(),
        _ => old.without_fragment() == new.without_fragment(),
    }
}

/// Adds an entry to the history or changes the current one.
fn set_state(web: &Web, this: Obj, args: &[Value], how: How) -> Result {
    let global = active(web, this)?;
    let state = Rc::new(Message::pack_for(web, args[0], &[], Reach::Storage)?);
    let own = web.shown_in(global);
    let old = own.url.borrow().clone();
    let mut url = old.clone();
    if let Some(text) = args[2]
        .as_string()
        .filter(|text| !text.to_string().is_empty())
    {
        let text = text.to_string();
        let scope = web.scope_of(global).expect("the object is a window");
        let read = web.resolve_url(scope.document(), &text);
        let read = read.filter(|read| may_become(&old, read));
        url = read.ok_or_else(|| {
            let message = format!("The history cannot hold '{text}' for a document at '{old}'.");
            web.fail_dom("SecurityError", &message)
        })?;
    }
    if !Web::may_again(&web.place(global).changes, MOST_CHANGES) {
        let message = "The history was changed too often in a short time.";
        return Err(web.fail_dom("SecurityError", message));
    }
    let kind = match how {
        How::Push if !web.place(global).is_fresh.get() => "push",
        _ => "replace",
    };
    let voyage = Voyage {
        classic: Some(Rc::clone(&state)),
        ..Voyage::new(kind, url.clone(), true, Errand::default())
    };
    if web.offer(global, voyage) == Verdict::Goes && !web.is_gone(global) {
        web.change_address(global, url, Some(state), None, how);
        web.settle_turn(global);
    }
    Ok(Value::UNDEFINED)
}

/// Returns the policies a server puts its document under.
fn policies_of(response: &Response) -> Vec<Rc<Policy>> {
    let enforced = response.all("content-security-policy");
    let enforced = enforced.flat_map(|text| Policy::parse(text, false));
    let reported = response.all("content-security-policy-report-only");
    let reported = reported.flat_map(|text| Policy::parse(text, true));
    enforced.chain(reported).collect()
}

/// Moves along the history for a program.
fn walk(web: &Web, this: Obj, delta: i32) -> Result {
    let global = active(web, this)?;
    if !Web::may_again(&web.place(global).walks, MOST_WALKS) {
        return Ok(Value::UNDEFINED);
    }
    if delta == 0 {
        web.reload(global, false);
    } else {
        web.traverse(global, delta, Some(global));
    }
    Ok(Value::UNDEFINED)
}

/// Returns what a program keeps with the entry a window shows, if that is loaded
/// again.
fn kept_state(web: &Web, global: Obj, how: &How) -> Option<Rc<Message>> {
    let place = web.place(global);
    let entry = place.entry.borrow();
    let entry = entry.as_ref().filter(|_| matches!(how, How::Reload));
    entry.and_then(|entry| entry.state.clone())
}

/// The data of an object that tells about a part of the window: that window.
struct Bar(Obj);

unsafe impl gc::Trace for Bar {
    fn trace(&self, marker: &mut gc::Marker) {
        self.0.trace(marker);
    }
}

/// Returns the object that tells about a part of the window.
fn bar(web: &Web, this: Obj, name: &'static str) -> Result {
    web.kept(this, name, || {
        web.in_realm(web.realm_of_window(this), || {
            Ok(web.new_platform(Interface::named("BarProp"), Bar(this)))
        })
    })
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "Window",
        &[
            call("open", open),
            call("history", |web, this, _| new_history(web, this)),
            call("navigation", |web, this, _| web.navigation(this)),
            call("close", |web, this, _| {
                web.close_window(this);
                Ok(Value::UNDEFINED)
            }),
            call("closed", |web, this, _| {
                let scope = web.scope_of(this).expect("the interface was checked");
                let is_closed = scope.window().is_closed.get();
                Ok((is_closed || web.place(this).is_closing.get()).into())
            }),
            call("stop", |web, this, _| {
                let mut windows = web.windows_in(this);
                windows.reverse();
                for global in windows {
                    web.stop_loading(global);
                    web.drop_sources(global, true);
                }
                Ok(Value::UNDEFINED)
            }),
            call("originAgentCluster", |web, this, _| {
                let scope = web.scope_of(this).expect("the interface was checked");
                Ok(scope.window().is_keyed.get().into())
            }),
            call("locationbar", |web, this, _| bar(web, this, "locationbar")),
            call("menubar", |web, this, _| bar(web, this, "menubar")),
            call("personalbar", |web, this, _| bar(web, this, "personalbar")),
            call("scrollbars", |web, this, _| bar(web, this, "scrollbars")),
            call("statusbar", |web, this, _| bar(web, this, "statusbar")),
            call("toolbar", |web, this, _| bar(web, this, "toolbar")),
        ],
    ),
    (
        "BarProp",
        &[call("visible", |web, this, _| {
            let bar = crate::object::data::<Bar>(&this);
            let global = bar.expect("the interface was checked").0;
            let scope = web.scope_of(global).expect("the object is a window");
            let is_popup = web.place(global).session.is_popup;
            Ok((!is_popup && !scope.window().is_closed.get()).into())
        })],
    ),
    (
        "History",
        &[
            call("length", |web, this, _| {
                let global = active(web, this)?;
                Ok((web.place(global).session.len().max(1) as u32).into())
            }),
            call("state", |web, this, _| {
                let global = active(web, this)?;
                let scope = web.scope_of(global).expect("the object is a window");
                Ok(scope.window().state.get())
            }),
            both(
                "scrollRestoration",
                |web, this, _| {
                    let global = active(web, this)?;
                    let place = web.place(global);
                    let entry = place.entry.borrow();
                    let is_manual = entry.as_ref().is_some_and(|entry| entry.is_manual.get());
                    Ok(web.text(if is_manual { "manual" } else { "auto" }))
                },
                |web, this, args| {
                    let global = active(web, this)?;
                    let place = web.place(global);
                    if let Some(entry) = &*place.entry.borrow() {
                        entry.is_manual.set(web.string(args[0]) == "manual");
                    }
                    Ok(Value::UNDEFINED)
                },
            ),
            call("go", |web, this, args| {
                walk(web, this, args[0].as_number().unwrap_or(0.0) as i32)
            }),
            call("back", |web, this, _| walk(web, this, -1)),
            call("forward", |web, this, _| walk(web, this, 1)),
            call("pushState", |web, this, args| {
                set_state(web, this, args, How::Push)
            }),
            call("replaceState", |web, this, args| {
                set_state(web, this, args, How::Replace)
            }),
        ],
    ),
];

impl Web {
    /// Returns what a window shows, unless nothing was loaded there so far or its
    /// origin is its own.
    pub fn shown_entry(&self, global: Obj) -> Option<Rc<Entry>> {
        if self.is_gone(global) {
            return None;
        }
        let place = self.place(global);
        if place.is_first() || self.origin_of(global) == "null" {
            return None;
        }
        let entry = place.entry.borrow();
        entry.clone()
    }

    /// Returns what the history of a window has around what it shows, as far as
    /// it is from the same origin.
    pub fn near_entries(&self, global: Obj) -> Vec<Rc<Entry>> {
        let Some(shown) = self.shown_entry(global) else {
            return Vec::new();
        };
        let place = self.place(global);
        let mut all = place.session.entries(place.key);
        let origin = shown.origin();
        let is_strange = |entry: &Rc<Entry>| entry.origin() != origin;
        let Some(at) = all.iter().position(|entry| entry.is_same(&shown)) else {
            return vec![shown];
        };
        if let Some(end) = all[at..].iter().position(is_strange) {
            all.truncate(at + end);
        }
        let start = all[..at].iter().rposition(is_strange);
        all.split_off(start.map_or(0, |start| start + 1))
    }

    /// Tells a window that its document is complete.
    pub fn tell_loaded(&self, global: Obj) {
        let Some(scope) = self.scope_of(global) else {
            return;
        };
        if scope.window().is_closed.get() {
            return;
        }
        let document = scope.document();
        let own = self.shown_in(global);
        let is_leaving = self.place(global).ticket.get() != 0;
        self.set_ready(document, Ready::Complete);
        self.flush_motion(document);
        self.note_moment(document, Moment::LoadStart);
        self.in_realm(scope.realm(), || {
            let target = event::Target::Object(global);
            let named = Some(event::Target::Node(document));
            let made = event::new_event(self, event::EVENT, "load", 0, &[]);
            event::dispatch_to(self, target, made, named);
            self.note_moment(document, Moment::LoadEnd);
            crate::timing::note_arrived(self);
            own.is_over.set(true);
            if let Some(frame) = scope.window().frame.get() {
                self.pay_record(global);
                if !is_leaving {
                    event::fire_at(self, frame, "load", 0);
                }
            }
            if self.is_gone(global) {
                return;
            }
            own.is_over.set(false);
            let interface = Interface::named("PageTransitionEvent");
            let fields = [("persisted", Value::FALSE)];
            let flags = event::flag::BUBBLES | event::flag::CANCELABLE;
            let shown = event::new_event(self, interface, "pageshow", flags, &fields);
            event::dispatch_to(self, target, shown, named);
            own.is_over.set(true);
        });
        self.want_frame();
        self.tell(|watcher| watcher.became(self, global, Ready::Complete));
        if let Some(frame) = scope.window().frame.get() {
            self.let_go(&self.place(global), Some(frame));
        }
    }

    /// Completes a document if nothing is missing.
    pub fn finish_load(&self, document: NodeRef) {
        let Some(own) = info(document) else { return };
        let is_read = own.is_loaded.get() && own.ready.get() == Ready::Interactive;
        if !is_read || own.blockers.get() > 0 {
            return;
        }
        own.blockers.set(1);
        self.queue_task(vec![document.erase()], |web, held| {
            let document: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            web.seek_fonts(document);
            let own = document::info(document).expect("the document has data");
            own.blockers.set(own.blockers.get() - 1);
            if own.blockers.get() > 0 {
                return;
            }
            if let Some(global) = own.global.get() {
                web.tell_loaded(global);
            }
        });
    }
}
