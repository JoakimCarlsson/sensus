//! The ways contexts take from one document to another.

use super::{Context, Prompt, State, now};
use crate::failure::{Answer, Failure};
use json::{Json, object};

/// Takes the answer to a command of a client.
pub type Reply = Box<dyn FnOnce(Answer) + Send>;

/// How many past ways are remembered.
const MOST_KNOWN: usize = 32;

/// How far a document must be.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Debug)]
pub enum Level {
    /// It is there.
    None,
    /// It was read.
    Interactive,
    /// All of it was loaded.
    Complete,
}

impl Level {
    /// Returns the level with a name.
    pub fn named(name: Option<&str>) -> Level {
        match name {
            Some("interactive" | "eager") => Level::Interactive,
            Some("complete" | "normal") => Level::Complete,
            _ => Level::None,
        }
    }
}

/// How a way ended.
#[derive(Clone, Debug, PartialEq)]
pub enum End {
    /// The document was loaded.
    Loaded,
    /// Another part of the same document is shown.
    Fragment,
    /// It led nowhere, for a reason.
    Failed(String),
}

/// A way to a document.
pub struct Navigation {
    /// Its number.
    pub number: u32,
    /// Its name.
    pub id: String,
    /// Where it leads.
    pub url: String,
    /// The name of the document.
    pub loader: Option<String>,
    /// Whether it is that to the empty document a window begins with.
    pub is_initial: bool,
    /// Whether clients know that it began.
    pub is_started: bool,
    /// Whether the document is there.
    pub is_committed: bool,
    /// Whether it stays in the document, once that is known.
    pub is_fragment: Option<bool>,
    /// How it ended.
    pub end: Option<End>,
}

/// A command that waits for a way to end.
pub struct Wait {
    /// The context.
    pub context: String,
    /// The number of the way.
    pub navigation: u32,
    /// How far the document must be.
    pub level: Level,
    /// Whether the browser answered what began it.
    pub is_answered: bool,
    /// Who waits.
    pub reply: Reply,
}

/// Reports whether an address is that of the empty document.
pub fn is_blank(url: &str) -> bool {
    url.is_empty()
        || url == "about:blank"
        || url.starts_with("about:blank#")
        || url.starts_with("about:blank?")
}

impl Context {
    /// Returns what the page asks and nobody answered yet.
    pub fn question(&self) -> Option<&Prompt> {
        self.prompt.as_ref().filter(|prompt| !prompt.is_answered)
    }

    /// Returns a way.
    pub fn way(&self, number: u32) -> Option<&Navigation> {
        self.navigations.iter().find(|way| way.number == number)
    }

    /// Returns a way to change it.
    fn way_mut(&mut self, number: u32) -> Option<&mut Navigation> {
        self.navigations.iter_mut().find(|way| way.number == number)
    }

    /// Returns the address it shows.
    pub fn url(&self) -> &str {
        self.way(self.last).map_or("about:blank", |way| &way.url)
    }

    /// Returns the name of the way that goes on, or of the last one.
    pub fn navigation(&self) -> Option<&str> {
        let pending = self.pending.and_then(|number| self.way(number));
        let pending = pending.filter(|way| way.is_fragment == Some(false));
        let way = pending.or_else(|| self.way(self.last));
        way.map(|way| way.id.as_str())
    }

    /// Returns the number of the way to a document.
    fn way_to(&self, loader: &str) -> Option<u32> {
        let mut ways = self.navigations.iter().rev();
        let way = ways.find(|way| way.loader.as_deref() == Some(loader));
        way.map(|way| way.number)
    }
}

impl State {
    /// Adds a way. Returns its number.
    pub fn add_way(&mut self, at: usize, url: &str, is_initial: bool) -> u32 {
        self.last += 1;
        let number = self.last;
        let context = &mut self.contexts[at];
        if context.navigations.len() >= MOST_KNOWN {
            let (last, pending) = (context.last, context.pending);
            let first = context.navigations.iter();
            let mut first = first.map(|way| way.number);
            let old = first.find(|number| *number != last && Some(*number) != pending);
            context.navigations.retain(|way| Some(way.number) != old);
        }
        context.navigations.push(Navigation {
            number,
            id: web::random::uuid(),
            url: url.to_owned(),
            loader: None,
            is_initial,
            is_started: false,
            is_committed: false,
            is_fragment: None,
            end: None,
        });
        number
    }

    /// Begins a way, which ends the one that goes on.
    pub fn begin_way(&mut self, at: usize, url: &str, may_be_initial: bool) -> u32 {
        let is_initial = may_be_initial && self.contexts[at].is_initial && is_blank(url);
        self.contexts[at].is_initial = is_initial;
        if let Some(pending) = self.contexts[at].pending {
            self.fail_way(at, pending, "navigation canceled by concurrent navigation");
        }
        let number = self.add_way(at, url, is_initial);
        self.contexts[at].pending = Some(number);
        number
    }

    /// Tells clients something about a way.
    fn tell_way(&mut self, at: usize, number: u32, method: &str) {
        let context = &self.contexts[at];
        let Some(way) = context.way(number).filter(|way| !way.is_initial) else {
            return;
        };
        let shown = object! {
            "context": context.id.clone(),
            "navigation": way.id.clone(),
            "timestamp": now(),
            "url": way.url.clone(),
            "userContext": context.user.clone(),
        };
        let id = context.id.clone();
        self.emit(method, Some(&id), shown);
    }

    /// Notes that a way began.
    fn start_way(&mut self, at: usize, number: u32) {
        let Some(way) = self.contexts[at].way_mut(number) else {
            return;
        };
        let is_new = !std::mem::replace(&mut way.is_started, true);
        if is_new && way.is_fragment != Some(true) {
            self.tell_way(at, number, "browsingContext.navigationStarted");
        }
    }

    /// Ends a way.
    fn end_way(&mut self, at: usize, number: u32, end: End) {
        let Some(way) = self.contexts[at].way_mut(number) else {
            return;
        };
        way.is_started = true;
        if way.end.is_some() {
            return;
        }
        let method = match (&end, way.is_committed) {
            (End::Loaded, _) => None,
            (End::Fragment, _) => Some("browsingContext.fragmentNavigated"),
            (End::Failed(_), true) => Some("browsingContext.navigationAborted"),
            (End::Failed(_), false) => Some("browsingContext.navigationFailed"),
        };
        way.end = Some(end);
        if let Some(method) = method {
            self.tell_way(at, number, method);
        }
        self.settle_waits();
    }

    /// Ends a way for a reason.
    pub fn fail_way(&mut self, at: usize, number: u32, why: &str) {
        self.end_way(at, number, End::Failed(why.to_owned()));
    }

    /// Ends all ways of a context that is gone.
    pub fn dispose_navigations(&mut self, id: &str) {
        let Some(at) = self.at(id) else { return };
        let why = "navigation canceled by context disposal";
        if let Some(pending) = self.contexts[at].pending {
            self.fail_way(at, pending, why);
        }
        self.fail_way(at, self.contexts[at].last, why);
    }

    /// Notes that a frame goes to an address.
    pub fn frame_goes(&mut self, at: usize, url: &str, loader: &str, is_fragment: bool) {
        self.contexts[at].moves += 1;
        if let Some(pending) = self.contexts[at].pending {
            let way = self.contexts[at].way(pending);
            let other = way.and_then(|way| way.loader.as_deref());
            if other.is_some_and(|other| other != loader) {
                self.fail_way(at, pending, "navigation canceled by concurrent navigation");
                self.contexts[at].pending = None;
            }
        }
        if let Some(known) = self.contexts[at].way_to(loader) {
            if let Some(way) = self.contexts[at].way_mut(known) {
                way.is_fragment = Some(is_fragment);
            }
            self.contexts[at].pending = Some(known);
            return;
        }
        let number = match self.contexts[at].pending {
            Some(pending) => pending,
            None => self.begin_way(at, url, true),
        };
        if let Some(way) = self.contexts[at].way_mut(number) {
            way.is_fragment = Some(is_fragment);
            url.clone_into(&mut way.url);
            way.loader = Some(loader.to_owned());
        }
        self.start_way(at, number);
    }

    /// Notes that a frame shows a document.
    pub fn frame_went(&mut self, at: usize, url: &str, loader: &str) {
        self.contexts[at].moves += 1;
        let known = self.contexts[at].way_to(loader);
        let number = known.or_else(|| {
            let pending = self.contexts[at].pending?;
            let way = self.contexts[at].way(pending)?;
            way.loader.is_none().then_some(pending)
        });
        let number = number.unwrap_or_else(|| self.begin_way(at, url, true));
        let last = self.contexts[at].last;
        if last != number {
            self.fail_way(at, last, "navigation canceled by concurrent navigation");
        }
        if let Some(way) = self.contexts[at].way_mut(number) {
            url.clone_into(&mut way.url);
            way.loader = Some(loader.to_owned());
        }
        self.start_way(at, number);
        if let Some(way) = self.contexts[at].way_mut(number) {
            way.is_committed = true;
        }
        self.contexts[at].last = number;
        if self.contexts[at].pending == Some(number) {
            self.contexts[at].pending = None;
        }
        self.tell_way(at, number, "browsingContext.navigationCommitted");
        self.settle_waits();
    }

    /// Notes that a frame shows another part of its document.
    pub fn frame_moved(&mut self, at: usize, url: &str, is_fragment: bool) {
        self.contexts[at].moves += 1;
        let context = &mut self.contexts[at];
        let last = context.last;
        if let Some(way) = context.way_mut(last) {
            url.clone_into(&mut way.url);
        }
        if !is_fragment {
            let shown = object! {
                "context": context.id.clone(),
                "timestamp": now(),
                "url": url,
                "userContext": context.user.clone(),
            };
            let id = context.id.clone();
            return self.emit("browsingContext.historyUpdated", Some(&id), shown);
        }
        let pending = context.pending.filter(|number| {
            let way = context.way(*number);
            way.is_some_and(|way| way.is_fragment != Some(false) && way.loader.is_none())
        });
        let number = pending.unwrap_or_else(|| self.add_way(at, url, false));
        if let Some(way) = self.contexts[at].way_mut(number) {
            way.is_committed = true;
            way.is_fragment = Some(true);
            url.clone_into(&mut way.url);
        }
        if pending.is_some() {
            self.contexts[at].pending = None;
        }
        self.end_way(at, number, End::Fragment);
    }

    /// Notes the document a new page shows, which can have come after the page
    /// was announced and before its events were asked for.
    pub fn catch_up(&mut self, id: &str, url: &str, loader: &str) {
        let Some(at) = self.at(id) else { return };
        let context = &self.contexts[at];
        let is_known = context.way_to(loader).is_some() || context.url() == url;
        if is_known || is_blank(url) {
            return;
        }
        let is_current = context.loader.as_deref() == Some(loader);
        let (is_read, is_loaded) = (context.is_read, context.is_loaded);
        self.frame_went(at, url, loader);
        if is_current && is_read {
            self.document_reached(at, false);
        }
        if is_current && is_loaded {
            self.document_reached(at, true);
        }
    }

    /// Notes the document of a context, before anything of it was read.
    pub fn document_changed(&mut self, at: usize, loader: &str) {
        if self.contexts[at].loader.as_deref() == Some(loader) {
            return;
        }
        let context = &mut self.contexts[at];
        (context.is_read, context.is_loaded) = (false, false);
        context.loader = Some(loader.to_owned());
        let id = context.id.clone();
        let inner = self.contexts.iter();
        let inner = inner.filter(|context| context.parent.as_ref() == Some(&id));
        let inner: Vec<String> = inner.map(|context| context.id.clone()).collect();
        for inner in inner {
            self.drop_context(&inner);
        }
    }

    /// Notes how far a document is.
    pub fn document_reached(&mut self, at: usize, is_loaded: bool) {
        let context = &mut self.contexts[at];
        let method = if is_loaded {
            context.is_loaded = true;
            "browsingContext.load"
        } else {
            context.is_read = true;
            "browsingContext.domContentLoaded"
        };
        if !context.is_initial {
            let shown = object! {
                "context": context.id.clone(),
                "navigation": context.navigation(),
                "timestamp": now(),
                "url": context.url(),
                "userContext": context.user.clone(),
            };
            let id = context.id.clone();
            self.emit(method, Some(&id), shown);
        }
        if is_loaded {
            let context = &mut self.contexts[at];
            context.is_initial = false;
            let last = context.last;
            self.end_way(at, last, End::Loaded);
        }
        self.settle_waits();
    }

    /// Notes that a request failed that may be one for a document.
    pub fn request_failed(&mut self, loader: &str, why: &str) {
        for at in 0..self.contexts.len() {
            if let Some(number) = self.contexts[at].way_to(loader) {
                self.fail_way(at, number, why);
            }
        }
    }

    /// Notes what the browser answered to a command to go somewhere.
    pub fn way_answered(&mut self, id: &str, number: u32, answer: Answer) {
        let Some(at) = self.at(id) else { return };
        match answer {
            Err(failure) => self.fail_way(at, number, &failure.message),
            Ok(answer) => {
                if let Some(why) = answer.get("errorText").as_str() {
                    self.fail_way(at, number, why);
                } else if let Some(way) = self.contexts[at].way_mut(number) {
                    if let Some(loader) = answer.get("loaderId").as_str() {
                        way.loader = Some(loader.to_owned());
                        way.is_fragment = Some(false);
                    } else if !answer.get("frameId").is_null() {
                        way.is_fragment = Some(true);
                    }
                }
            }
        }
        for wait in &mut self.waits {
            wait.is_answered |= wait.navigation == number;
        }
        self.settle_waits();
    }

    /// Returns what a command gets that waits, if it is over.
    fn result_of(&self, wait: &Wait) -> Option<Answer> {
        let gone = || Some(Err(Failure::new("no such frame", "the context is gone")));
        let Some(at) = self.at(&wait.context) else {
            return gone();
        };
        let context = &self.contexts[at];
        let Some(way) = context.way(wait.navigation) else {
            return gone();
        };
        let done = object! { "navigation": way.id.clone(), "url": way.url.clone() };
        match &way.end {
            Some(End::Failed(why)) => {
                return Some(Err(Failure::new("unknown error", why.clone())));
            }
            Some(End::Fragment) => return wait.is_answered.then_some(Ok(done)),
            _ => {}
        }
        let is_known = way.is_fragment == Some(false) && way.loader.is_some();
        if wait.level == Level::None && wait.is_answered && is_known {
            return Some(Ok(done));
        }
        let is_there = way.is_committed && wait.is_answered && context.last == wait.navigation;
        let is_far = match wait.level {
            Level::None => true,
            Level::Interactive => context.is_read,
            Level::Complete => context.is_loaded,
        };
        (is_there && is_far).then_some(Ok(done))
    }

    /// Answers commands that waited long enough.
    pub fn settle_waits(&mut self) {
        let mut at = 0;
        while at < self.waits.len() {
            match self.result_of(&self.waits[at]) {
                Some(answer) => (self.waits.remove(at).reply)(answer),
                None => at += 1,
            }
        }
    }

    /// Returns the name of the way a download came from, and ends that.
    pub fn take_download(&mut self, at: usize) -> Json {
        let context = &mut self.contexts[at];
        let Some(way) = context.pending.and_then(|number| context.way(number)) else {
            return Json::Null;
        };
        let is_aborted = match &way.end {
            Some(End::Failed(why)) => why == "net::ERR_ABORTED",
            Some(_) => false,
            None => true,
        };
        if way.is_initial || way.is_fragment != Some(false) || !is_aborted {
            return Json::Null;
        }
        let id = way.id.clone();
        context.pending = None;
        id.into()
    }
}
