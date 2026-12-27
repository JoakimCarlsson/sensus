//! A page: the engine with a network, and the loop that drives both.

mod loader;

pub use loader::{Loader, Settings};

use std::rc::Rc;
use std::time::{Duration, Instant};
use url::Url;
use web::Web;
use web::fetching::{Mode, Request};

/// How long to wait for something that may never come.
const LONGEST: Duration = Duration::from_secs(3600);

/// A page that shows one address after another.
pub struct Page {
    /// The engine.
    pub web: Rc<Web>,
    /// The network.
    pub loader: Rc<Loader>,
}

impl Page {
    /// Makes an empty page.
    pub fn new(settings: Settings) -> Page {
        let loader = Rc::new(Loader::new(settings));
        let web = Web::new(loader.clone());
        web.new_window(None, None);
        Page { web, loader }
    }

    /// Goes to an address.
    pub fn navigate(&self, url: Url) {
        let mut request = Request::get(url, "document");
        request.mode = Mode::Navigate;
        self.load(request);
    }

    /// Shows what a request returns.
    fn load(&self, request: Request) {
        let url = request.url.clone();
        self.web.fetch(request, Vec::new(), move |web, _, outcome| {
            let first = web.roots.globals.borrow()[0];
            let (url, kind, body) = match outcome {
                Ok(mut response) => {
                    if response.url.fragment().is_none() {
                        let fragment = url.fragment().map(str::to_owned);
                        response.url.set_raw_fragment(fragment);
                    }
                    let kind = response.header("content-type").unwrap_or("text/html");
                    let kind = kind.to_owned();
                    (response.url, kind, response.body)
                }
                Err(message) => {
                    let message = format!("Failed to load {url}: {message}");
                    web.client.console("error", &message);
                    (url, "text/html".to_owned(), Vec::new())
                }
            };
            let named = encoding::from_content_type(&kind);
            let encoding = encoding::sniff(
                &body,
                named,
                encoding::Encoding::for_label("windows-1252").expect("the encoding is known"),
            );
            let text = encoding::decode(&body, encoding);
            let (_, document) = web.navigate_window(first, url);
            if let Some(info) = web::document::info(document) {
                info.encoding.set(encoding.name());
            }
            web.load_source(document, &text, &kind);
        });
    }

    /// Does the next thing there is to do, or waits for it. Returns whether
    /// there may be more.
    pub fn step(&self, most: Duration) -> bool {
        let is_new = self.loader.deliver(&self.web, Duration::ZERO);
        if let Some(request) = self.loader.take_navigation() {
            self.load(request);
            return true;
        }
        if self.web.run_task() || is_new {
            return true;
        }
        match self.web.next_task() {
            Some(wait) => {
                self.loader.deliver(&self.web, wait.min(most));
                true
            }
            None if self.web.is_waiting() => {
                self.loader.deliver(&self.web, most);
                true
            }
            None => false,
        }
    }

    /// Runs until nothing is left to do, a condition holds or the time is
    /// over. Returns whether the time was enough.
    pub fn run(&self, most: Duration, is_done: impl Fn(&Page) -> bool) -> bool {
        let end = Instant::now() + most;
        loop {
            if is_done(self) {
                return true;
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            if !self.step(left) {
                return true;
            }
        }
    }
}

/// Runs a worker until it is over.
fn run_worker(loader: Loader, start: web::worker::Start) {
    let loader = Rc::new(loader);
    let web = Web::new_worker(loader.clone(), start);
    while !web.is_over() {
        if loader.deliver(&web, Duration::ZERO) || web.run_task() {
            continue;
        }
        let wait = web.next_task();
        if wait.is_none() && !web.is_waiting() {
            web.rest();
        }
        loader.deliver(&web, wait.unwrap_or(LONGEST));
    }
    web.end_worker();
}
