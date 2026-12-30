//! Loading a page, waiting for it and running programs in it.

use crate::failure::Failure;
use crate::{Job, Kinds, Until};
use dom::{NodeRef, Tree, name};
use ipc::Store;
use js::object::Obj;
use js::value::Value;
use js::{PromiseData, PromiseState};
use json::Json;
use net::{Client, Cookie, Jar};
use page::Page;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use time::clock;
use url::Url;
use web::Web;
use web::fetching::{Request, Response};
use web::shared::lock;
use web::watch::Watcher;

/// How long a page must rest until it is done.
const REST: Duration = Duration::from_millis(200);
/// How long a page that moves without end is followed.
const MOST_MOTION: Duration = Duration::from_secs(2);
/// How long an answer is waited for if the page needs it.
const PATIENCE: Duration = Duration::from_secs(2);
/// How long an answer is waited for if the page has all it needs already.
const HASTE: Duration = Duration::from_millis(150);
/// How long nothing is loaded until the network is quiet.
const QUIET: Duration = Duration::from_millis(500);
/// How often a condition is checked.
const TICK: Duration = Duration::from_millis(20);
/// How many letters a page has that shows something.
const FEW_LETTERS: usize = 40;
/// A picture of one pixel, for those nobody looks at.
const PIXEL: &[u8] = b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\0\0\0!\xf9\x04\x01\0\0\0\0,\0\0\0\0\x01\0\x01\0\0\x02\x02D\x01\0;";

/// Notes what happens to the document of the page.
#[derive(Default)]
struct Follower {
    /// Why it could not be loaded.
    failure: RefCell<Option<String>>,
    /// Whether the document that was asked for is shown.
    is_shown: Cell<bool>,
}

impl Watcher for Follower {
    fn window_shown(&self, web: &Web, global: Obj, response: Option<&Response>) {
        if response.is_some() && web.main_window() == Some(global) {
            self.is_shown.set(true);
            if response.is_some_and(|response| response.status != 0) {
                self.failure.take();
            }
        }
    }

    fn visit_ended(&self, web: &Web, global: Obj, _: u32, why: Option<&str>) {
        if web.main_window() == Some(global)
            && let Some(why) = why
        {
            *self.failure.borrow_mut() = Some(why.to_owned());
        }
    }
}

/// A page that is loaded for a job.
pub struct Visit {
    /// The page.
    pub page: Page,
    /// Notes what happens to it.
    follower: Rc<Follower>,
    /// When the job must be over.
    end: Instant,
    /// How long the page may go on after it was loaded, in its own time.
    settle: Duration,
    /// Whether scripts run.
    has_scripts: bool,
    /// Whether it was given up on before it came to rest.
    pub is_unsettled: Cell<bool>,
}

/// Returns the answer to requests that are not sent at all.
fn answer_for(
    job: &Job,
) -> impl Fn(&Request) -> Option<web::fetching::Outcome> + Send + Sync + use<> {
    let markup = Mutex::new(job.html.clone());
    let has_markup = AtomicBool::new(job.html.is_some() && job.url.scheme() != "about");
    let (blocked, needs_pictures) = (job.blocked, job.needs_pictures());
    move |request| {
        let reply = |kind: &str, body: Vec<u8>| {
            let kind = ("Content-Type".to_owned(), kind.to_owned());
            Some(Ok(Response::new(
                request.url.clone(),
                200,
                vec![kind],
                body,
            )))
        };
        if request.destination == "document" && has_markup.swap(false, Ordering::Relaxed) {
            let markup = lock(&markup).take().unwrap_or_default();
            return reply("text/html;charset=utf-8", markup.into_bytes());
        }
        let kind = match request.destination {
            "image" => Kinds::PICTURES,
            "font" => Kinds::FONTS,
            "style" => Kinds::STYLES,
            "script" => Kinds::SCRIPTS,
            "audio" | "video" | "track" => Kinds::MEDIA,
            _ => return None,
        };
        if blocked & kind != 0 {
            return Some(Err("net::ERR_BLOCKED_BY_CLIENT".to_owned()));
        }
        match kind {
            Kinds::PICTURES if !needs_pictures => reply("image/gif", PIXEL.to_vec()),
            Kinds::FONTS if !needs_pictures => Some(Err("net::ERR_ABORTED".to_owned())),
            _ => None,
        }
    }
}

impl Visit {
    /// Begins to load a page.
    pub fn start(job: &Job, client: Arc<Client>, jar: Arc<Store<Jar>>) -> Visit {
        clock::reset();
        if let Some(date) = job.date {
            clock::set_date(date);
        }
        for (name, value) in &job.cookies {
            let host = job.url.hostname();
            jar.lock()
                .store(Cookie::new(name, value, &host, "/"), false);
        }
        let settings = page::Settings {
            config: net::Config::default(),
            user_agent: job.user_agent.clone(),
            language: job.language.clone(),
            headers: job.headers.clone(),
            proxy: job.proxy.clone(),
            size: job.size,
            insecure: job.insecure,
            private: job.private,
            console: None,
            answer: Some(Arc::new(answer_for(job))),
            origins: None,
        };
        let page = Page::with(settings, client, jar, Arc::default());
        let mut device = page.web.device.get();
        device.ratio = job.scale;
        device.is_dark = job.is_dark;
        device.has_scripts = job.scripts;
        page.web.set_device(device);
        page.web.is_unseen.set(!job.needs_pictures());
        if let Some(seed) = job.seed {
            page.web.seed_random(seed);
        }
        let follower = Rc::<Follower>::default();
        page.web.watch(Some(follower.clone()));
        page.navigate(job.url.clone());
        let visit = Visit {
            page,
            follower,
            end: Instant::now() + job.timeout,
            settle: job.settle,
            has_scripts: job.scripts,
            is_unsettled: Cell::new(false),
        };
        if let Some(html) = job.html.as_ref().filter(|_| job.url.scheme() == "about") {
            visit.until(|| visit.is_there(true));
            visit.write(html);
        }
        visit
    }

    /// Returns the document that is shown.
    pub fn document(&self) -> Option<NodeRef> {
        let web = &self.page.web;
        Some(web.scope_of(web.main_window()?)?.document())
    }

    /// Reports whether the time is over.
    fn is_late(&self) -> bool {
        Instant::now() >= self.end
    }

    /// Runs the page in real time until something holds.
    fn until(&self, is_done: impl Fn() -> bool) -> bool {
        let left = self.end.saturating_duration_since(Instant::now());
        self.page.run(left, |_| is_done()) && is_done()
    }

    /// Reports whether the document was loaded, or at least its markup.
    fn is_there(&self, is_whole: bool) -> bool {
        let info = self.document().and_then(web::document::info);
        self.follower.is_shown.get()
            && info.is_some_and(|info| match is_whole {
                true => info.is_over.get(),
                false => info.is_loaded.get() || info.is_over.get(),
            })
    }

    /// Replaces the document with markup.
    fn write(&self, html: &str) {
        let web = &self.page.web;
        let Some(window) = web.main_window() else {
            return;
        };
        let realm = web.realm_of_window(window);
        let written = web.probe(realm, || {
            let document = web.wrap(web.document());
            let text = web.text(html);
            for (name, list) in [("open", &[][..]), ("write", &[text]), ("close", &[])] {
                web.call_object(document, name, document, list)?;
            }
            Ok(())
        });
        if let Err(error) = written {
            *self.follower.failure.borrow_mut() = Some(self.describe(error).message);
        }
    }

    /// Waits until the document is as far as wanted.
    ///
    /// # Errors
    ///
    /// Fails when it cannot be loaded or takes too long.
    pub fn load(&self, until: Until) -> Result<(), Failure> {
        let is_failed =
            || !self.follower.is_shown.get() && self.follower.failure.borrow().is_some();
        let is_whole = matches!(until, Until::Settled | Until::Load);
        self.until(|| is_failed() || self.is_there(is_whole));
        if let Some(why) = self.follower.failure.borrow().as_deref() {
            let address = self.address();
            return Err(Failure::from_name(why, &address));
        }
        if !self.follower.is_shown.get() {
            return Err(Failure::new("timeout", "the page did not answer in time"));
        }
        if !self.is_there(is_whole) {
            self.is_unsettled.set(true);
            return Ok(());
        }
        match until {
            Until::Settled => self.settle(),
            Until::Quiet(most) => self.wait_for_quiet(most),
            Until::Load | Until::Parsed => {}
        }
        Ok(())
    }

    /// Returns the address of the document.
    pub fn address(&self) -> String {
        let info = self.document().and_then(web::document::info);
        info.map_or_else(String::new, |info| info.url.borrow().to_string())
    }

    /// Returns the title of the document.
    pub fn title(&self) -> String {
        let Some(document) = self.document() else {
            return String::new();
        };
        let title = document
            .descendants()
            .find(|node| node.is_html(name::title));
        let text = title.map(|title| {
            let texts = title
                .children()
                .filter_map(|node| Some(node.as_text()?.clone()));
            texts.collect::<String>()
        });
        let text = text.unwrap_or_default();
        text.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// Waits until at most some requests were under way for a while.
    fn wait_for_quiet(&self, most: usize) {
        let mut since = Instant::now();
        while !self.is_late() && since.elapsed() < QUIET {
            self.page.step(TICK);
            if self.page.web.count_requests() > most {
                since = Instant::now();
            }
        }
        self.is_unsettled.set(self.is_late());
    }

    /// Returns something that changes whenever the page does.
    fn stamp(&self) -> (u64, u32) {
        let version = self
            .document()
            .and_then(|document| Some(document.as_document()?.version.get()));
        (version.unwrap_or(0), self.page.web.next_ticket.get())
    }

    /// Reports whether the page shows that something is still to come.
    fn is_unfinished(&self) -> bool {
        let Some(body) = self.document().and_then(web::document::body_of) else {
            return false;
        };
        let is_sign = |node: NodeRef| {
            let Some(element) = node.as_element() else {
                return false;
            };
            let is_busy = element.attribute(dom::Atom::new("aria-busy"));
            let classes = element.attribute(name::class);
            is_busy.is_some_and(|value| &*value == "true")
                || classes.is_some_and(|classes| {
                    let mut names = classes.split(['-', '_', ' ']);
                    names.any(|part| {
                        ["skeleton", "spinner", "loader", "loading"]
                            .iter()
                            .any(|sign| part.eq_ignore_ascii_case(sign))
                    })
                })
        };
        let mut letters = 0;
        for node in body.descendants() {
            if is_sign(node) {
                return true;
            }
            let parent = node.parent();
            let is_code =
                parent.is_some_and(|it| it.is_html(name::script) || it.is_html(name::style));
            if letters < FEW_LETTERS
                && !is_code
                && let Some(text) = node.as_text()
            {
                letters += text
                    .chars()
                    .filter(|letter| !letter.is_whitespace())
                    .count();
            }
        }
        letters < FEW_LETTERS
    }

    /// Runs the page until it rests. Its clock jumps over the time in which
    /// nothing happens.
    pub fn settle(&self) {
        let start = clock::now();
        let mut changed = start;
        let mut arrived = start;
        let mut stamp = self.stamp();
        let mut waited = Duration::ZERO;
        let mut haste = HASTE;
        let web = &self.page.web;
        loop {
            if self.is_late() || clock::since(start) >= self.settle {
                self.is_unsettled.set(true);
                return;
            }
            let has_news = self.page.loader.deliver(web, Duration::ZERO);
            if has_news || web.run_task() {
                let now = self.stamp();
                if has_news {
                    arrived = clock::now();
                    waited = Duration::ZERO;
                }
                if now != stamp {
                    stamp = now;
                    changed = clock::now();
                    haste = haste.max(clock::since(start) / 2);
                }
                continue;
            }
            let next = web.next_work();
            let is_waiting = web.count_requests() > 0 || web.has_busy_workers();
            if !is_waiting {
                let rested = clock::since(changed);
                match next {
                    Some(wait) if rested + wait <= REST && clock::since(arrived) < MOST_MOTION => {
                        clock::skip(wait);
                    }
                    _ => return,
                }
                continue;
            }
            let patience = match waited < haste || self.is_unfinished() {
                true => PATIENCE,
                false => haste,
            };
            if waited >= patience {
                return;
            }
            let from = Instant::now();
            let most = (patience - waited).min(TICK);
            self.page
                .loader
                .deliver(web, next.map_or(most, |next| next.min(most)));
            waited += from.elapsed();
        }
    }

    /// Lets the page do what an action led to.
    pub fn catch_up(&self) {
        let end = Instant::now() + TICK;
        while Instant::now() < end && !self.is_late() {
            if !self.page.web.run_task()
                && !self.page.loader.deliver(&self.page.web, Duration::ZERO)
            {
                return;
            }
        }
    }

    /// Lets some time pass in the page, for which nobody waits while nothing is
    /// loaded.
    pub fn pass(&self, time: Duration) {
        let end = clock::now() + time;
        let web = &self.page.web;
        while !self.is_late() {
            if self.page.loader.deliver(web, Duration::ZERO) || web.run_task() {
                if clock::now() >= end {
                    return;
                }
                continue;
            }
            let left = end.saturating_duration_since(clock::now());
            if left.is_zero() {
                return;
            }
            let wait = web.next_task().map_or(left, |next| next.min(left));
            if web.is_waiting() {
                self.page.loader.deliver(web, wait);
            } else {
                clock::skip(wait);
            }
        }
    }

    /// Runs a program and returns the promise or value it gives.
    fn run(&self, source: &str) -> Result<Value, Failure> {
        let web = &self.page.web;
        let gone = || Failure::new("script_error", "the page is gone");
        let window = web.main_window().ok_or_else(gone)?;
        let realm = web.realm_of_window(window);
        let result = web.probe(realm, || web.run_script(source.as_bytes(), ""));
        let value = result.map_err(|error| self.describe(error))?;
        let is_promise = |value: &Value| {
            let object = value.as_object();
            object.is_some_and(|object| object.data::<PromiseData>().is_some())
        };
        if !is_promise(&value) {
            return Ok(value);
        }
        let promise = value.as_object().ok_or_else(gone)?;
        let data = promise.data::<PromiseData>().ok_or_else(gone)?;
        data.set_handled();
        web.keep(promise.erase());
        let is_over = self.until(|| data.state() != PromiseState::Pending);
        let result = match data.state() {
            PromiseState::Rejected => Err(self.describe(data.result())),
            _ if !is_over => Err(Failure::new("timeout", "the promise was not settled")),
            _ => Ok(data.result()),
        };
        web.release(promise.erase());
        result
    }

    /// Describes what a program threw.
    fn describe(&self, error: Value) -> Failure {
        let web = &self.page.web;
        let window = web.main_window();
        let text = window.and_then(|window| {
            let realm = web.realm_of_window(window);
            let text = web.probe(realm, || web.to_str(error));
            text.ok().map(|text| text.to_string())
        });
        Failure::new(
            "script_error",
            text.unwrap_or_else(|| "it threw".to_owned()),
        )
    }

    /// Runs a program in the page. Returns its result as JSON; what JSON cannot
    /// say is `null`.
    ///
    /// # Errors
    ///
    /// Fails when the program throws or takes too long, or scripts are off.
    pub fn evaluate(&self, source: &str) -> Result<Json, Failure> {
        if !self.has_scripts {
            return Err(Failure::new("unsupported", "scripts are turned off"));
        }
        self.ask(source)
    }

    /// Runs a program of this crate or a job, even if the page may run none.
    pub fn ask(&self, source: &str) -> Result<Json, Failure> {
        let value = self.run(source)?;
        let web = &self.page.web;
        let Some(window) = web.main_window() else {
            return Ok(Json::Null);
        };
        let realm = web.realm_of_window(window);
        let text = web.probe(realm, || {
            let text = web.stringify(value, Value::UNDEFINED, Value::UNDEFINED)?;
            Ok(web.string(text))
        });
        let text = text.map_err(|error| self.describe(error))?;
        Ok(Json::parse(&text).unwrap_or(Json::Null))
    }

    /// Runs a program again and again until its result fits. Returns nothing if
    /// that takes too long.
    ///
    /// # Errors
    ///
    /// Fails when the program throws.
    pub fn poll(
        &self,
        source: &str,
        fits: impl Fn(&Json) -> bool,
    ) -> Result<Option<Json>, Failure> {
        loop {
            let found = self.ask(source)?;
            if fits(&found) {
                return Ok(Some(found));
            }
            if self.is_late() {
                return Ok(None);
            }
            match self.page.web.is_waiting() {
                true => drop(self.page.step(TICK)),
                false => self.pass(TICK),
            }
            if !self.page.web.is_waiting() && self.page.web.next_task().is_none() {
                return Ok(Some(self.ask(source)?).filter(|found| fits(found)));
            }
        }
    }

    /// Waits for an element.
    ///
    /// # Errors
    ///
    /// Fails when it does not come in time.
    pub fn wait_for(&self, selector: &str) -> Result<(), Failure> {
        let text = Json::from(selector);
        let source = format!("document.querySelector({text}) !== null");
        match self.poll(&source, |found| found.as_bool() == Some(true))? {
            Some(_) => Ok(()),
            None => Err(Failure::new(
                "timeout",
                format!("{selector} did not appear"),
            )),
        }
    }

    /// Waits until an expression is true.
    ///
    /// # Errors
    ///
    /// Fails when it throws or does not become true in time.
    pub fn wait_until(&self, expression: &str) -> Result<(), Failure> {
        let source = format!(
            "(async () => {{ const it = ({expression}\n); return !!(await (typeof it === 'function' ? it() : it)); }})()"
        );
        match self.poll(&source, |found| found.as_bool() == Some(true))? {
            Some(_) => Ok(()),
            None => Err(Failure::new("timeout", "the condition did not come true")),
        }
    }

    /// Returns the address of the document as such.
    pub fn url(&self) -> Option<Url> {
        let info = web::document::info(self.document()?)?;
        Some(info.url.borrow().clone())
    }
}
