//! A page: the engine with a network, and the loop that drives both.

pub mod cache;
mod loader;
pub mod tap;

pub use loader::{
    Console, Loader, Overrides, Settings, add_package, fits, packages, remove_package,
};
pub use tap::Tap;

use ipc::Store;
use net::{Client, Jar};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use url::Url;
use web::Web;
use web::fetching::{Mode, Request};
use web::navigation::{How, Opening};
use web::shared::{Mailbox, Shared};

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
        web.new_top(None, Opening::default());
        Page { web, loader }
    }

    /// Makes an empty page that shares connections, cookies and storage with
    /// others.
    pub fn with(
        settings: Settings,
        client: Arc<Client>,
        jar: Arc<Store<Jar>>,
        shared: Arc<Shared>,
    ) -> Page {
        let loader = Rc::new(Loader::with(settings, client, jar));
        let mailbox = Arc::<Mailbox>::default();
        mailbox.set_waker(web::Client::waker(&*loader));
        let web = Web::with(loader.clone(), mailbox, shared);
        let mut device = web.device.get();
        (device.width, device.height) = loader.settings().size;
        (device.screen_width, device.screen_height) = loader.settings().size;
        web.set_device(device);
        web.new_top(None, Opening::default());
        Page { web, loader }
    }

    /// Makes the engine of a worker, which waits for
    /// [`Web::begin_worker`].
    pub fn worker(loader: Loader, start: web::worker::Start) -> Page {
        let loader = Rc::new(loader);
        let web = Web::new_worker(loader.clone(), start);
        let page = Page { web, loader };
        page.settle();
        page
    }

    /// Lets programs see the time zone and language tools ask for. Returns
    /// whether there is such a time zone.
    pub fn settle(&self) -> bool {
        let overrides = self.loader.overrides.borrow();
        let locale = Some(overrides.locale.as_str()).filter(|locale| !locale.is_empty());
        locale
            .unwrap_or("en-US")
            .clone_into(&mut self.web.language.borrow_mut());
        self.web.set_zone(&overrides.zone)
    }

    /// Goes to an address.
    pub fn navigate(&self, url: Url) {
        let mut request = Request::get(url, "document");
        request.mode = Mode::Navigate;
        if let Some(main) = self.web.main_window() {
            self.web.visit(main, main, request, None, How::Replace);
        }
    }

    /// Does the next thing there is to do, or waits for it. Returns whether
    /// there may be more.
    pub fn step(&self, most: Duration) -> bool {
        let is_new = self.loader.deliver(&self.web, Duration::ZERO);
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
    let Page { web, loader } = Page::worker(loader, start);
    web.begin_worker();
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
