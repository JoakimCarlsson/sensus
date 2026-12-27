//! What a page gets from the network, with its cookies.

use net::{
    ACCEPT_ENCODING, Client, Config, Cookie, Event, Handle, Head, Headers, Jar, Proxy, SiteContext,
    decode_body,
};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;
use url::Url;
use web::Web;
use web::fetching::{Mode, Outcome, Request, Response};

/// The largest response.
const MOST_BYTES: usize = 512 * 1024 * 1024;
/// What is written to the console, by level.
type Console = Box<dyn Fn(&str, &str)>;
/// Answers requests before the network is asked.
type Answer = Box<dyn Fn(&Request) -> Option<Response>>;

/// What a page is made with.
pub struct Settings {
    /// Addresses of hosts.
    pub config: Config,
    /// What the browser calls itself.
    pub user_agent: String,
    /// The languages for servers.
    pub language: String,
    /// Headers of every request.
    pub headers: Vec<(String, String)>,
    /// The proxy.
    pub proxy: Option<Arc<Proxy>>,
    /// Whether any certificate is accepted.
    pub insecure: bool,
    /// Whether pages may ask hosts in private networks.
    pub private: bool,
    /// What is told what a page writes to the console.
    pub console: Console,
    /// Answers requests before the network is asked.
    pub answer: Option<Answer>,
}

/// A request that is under way.
struct Transfer {
    /// The request, to give it up.
    handle: Handle,
    /// What was asked for.
    request: Request,
    /// The start of the response.
    head: Option<Head>,
    /// What came of the body.
    body: Vec<u8>,
}

/// The network as a page sees it.
pub struct Loader {
    /// The settings.
    settings: Settings,
    /// Runs the connections.
    client: Client,
    /// The cookies.
    pub jar: RefCell<Jar>,
    /// Where the network thread puts what happens.
    sender: Sender<(u32, Event)>,
    /// The other end.
    receiver: Receiver<(u32, Event)>,
    /// What is under way.
    transfers: RefCell<HashMap<u32, Transfer>>,
    /// What is there but was not handed over.
    ready: RefCell<VecDeque<(u32, Outcome)>>,
    /// Where the page wants to go.
    navigation: Cell<Option<Request>>,
}

impl Loader {
    /// Makes a loader.
    pub fn new(settings: Settings) -> Loader {
        let (sender, receiver) = channel();
        Loader {
            client: Client::new(settings.config.clone()),
            settings,
            jar: RefCell::default(),
            sender,
            receiver,
            transfers: RefCell::default(),
            ready: RefCell::default(),
            navigation: Cell::new(None),
        }
    }

    /// Returns where the page wants to go and forgets it.
    pub fn take_navigation(&self) -> Option<Request> {
        self.navigation.take()
    }

    /// Hands responses to the page. Waits for the first one if none is there.
    /// Returns whether there was one.
    pub fn deliver(&self, web: &Web, most: Duration) -> bool {
        let mut wait = most;
        let mut is_new = false;
        loop {
            let ready = self.ready.borrow_mut().pop_front();
            if let Some((ticket, outcome)) = ready {
                web.fetched(ticket, outcome);
                return true;
            }
            let event = if wait.is_zero() {
                self.receiver.try_recv().ok()
            } else {
                self.receiver.recv_timeout(wait).ok()
            };
            let Some((ticket, event)) = event else {
                return is_new;
            };
            is_new = true;
            wait = Duration::ZERO;
            if let Some(outcome) = self.note(ticket, event) {
                self.ready.borrow_mut().push_back((ticket, outcome));
            }
        }
    }

    /// Notes what happened to a request. Returns the response once it is
    /// complete.
    fn note(&self, ticket: u32, event: Event) -> Option<Outcome> {
        let mut transfers = self.transfers.borrow_mut();
        let transfer = transfers.get_mut(&ticket)?;
        match event {
            Event::Head(head) => {
                if transfer.request.sends_cookies {
                    self.keep_cookies(&transfer.request, &head);
                }
                transfer.head = Some(*head);
                None
            }
            Event::Data(data) => {
                if transfer.body.is_empty() {
                    transfer.body = data;
                } else {
                    transfer.body.extend_from_slice(&data);
                }
                if transfer.body.len() > MOST_BYTES {
                    transfer.handle.cancel();
                    transfers.remove(&ticket);
                    return Some(Err("the response is too large".to_owned()));
                }
                None
            }
            Event::Failed(error) => {
                transfers.remove(&ticket);
                Some(Err(error.name().to_owned()))
            }
            Event::End => {
                let transfer = transfers.remove(&ticket)?;
                let head = transfer.head?;
                let body = match decode_body(&head.headers, transfer.body, MOST_BYTES) {
                    Ok(body) => body,
                    Err(error) => return Some(Err(error.name().to_owned())),
                };
                let headers = head.headers.iter();
                let headers = headers.map(|(name, value)| (name.to_owned(), value.to_owned()));
                let headers = headers.collect();
                let mut response = Response::new(transfer.request.url, head.status, headers, body);
                response.status_text = head.reason;
                Some(Ok(response))
            }
        }
    }

    /// Returns how a request relates to the page that makes it.
    fn context(request: &Request) -> SiteContext {
        let page = Url::parse(&request.origin, None);
        let is_safe = ["GET", "HEAD"].contains(&&*request.method);
        let is_opening = request.mode == Mode::Navigate && is_safe;
        SiteContext::new(page.as_ref(), &request.url, is_opening)
    }

    /// Stores the cookies of a response.
    fn keep_cookies(&self, request: &Request, head: &Head) {
        for text in head.headers.all("set-cookie") {
            let context = Self::context(request);
            if let Some(cookie) = Cookie::parse(text, &request.url, false, context) {
                self.jar.borrow_mut().store(cookie, false);
            }
        }
    }

    /// Reads a file.
    fn read_file(request: &Request) -> Outcome {
        let is_free = request.origin == "file://" || request.origin == "null";
        if !is_free && request.mode != Mode::Navigate {
            return Err("a page may not read files".to_owned());
        }
        let path = url::percent_decode(request.url.path().as_bytes());
        let path = String::from_utf8_lossy(&path).into_owned();
        let body = std::fs::read(&path).map_err(|error| error.to_string())?;
        let kind = vec![("Content-Type".to_owned(), kind_of(&path).to_owned())];
        Ok(Response::new(request.url.clone(), 200, kind, body))
    }
}

/// Returns the type of a file by its name.
fn kind_of(path: &str) -> &'static str {
    let end = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match end.as_str() {
        "html" | "htm" | "" => "text/html",
        "xhtml" | "xht" => "application/xhtml+xml",
        "xml" => "text/xml",
        "svg" => "image/svg+xml",
        "js" | "mjs" => "text/javascript",
        "json" => "application/json",
        "css" => "text/css",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        _ => "text/plain",
    }
}

impl web::Client for Loader {
    fn console(&self, level: &str, text: &str) {
        (self.settings.console)(level, text);
    }

    fn fetch(&self, ticket: u32, request: Request) {
        let given = self.settings.answer.as_ref();
        if let Some(response) = given.and_then(|answer| answer(&request)) {
            self.ready.borrow_mut().push_back((ticket, Ok(response)));
            return;
        }
        if request.url.scheme() == "file" {
            let outcome = Loader::read_file(&request);
            self.ready.borrow_mut().push_back((ticket, outcome));
            return;
        }
        let mut sent = net::Request::new(&request.method, request.url.clone());
        let mut headers = Headers::default();
        for (name, value) in &request.headers {
            headers.push(name.as_str(), value.as_str());
        }
        for (name, value) in &self.settings.headers {
            headers.set(name, value.as_str());
        }
        headers.set_default("User-Agent", self.settings.user_agent.as_str());
        headers.set_default("Accept-Language", self.settings.language.as_str());
        headers.set_default("Accept-Encoding", ACCEPT_ENCODING);
        if request.sends_cookies {
            let context = Loader::context(&request);
            let cookies = self.jar.borrow().header(&request.url, false, context);
            if !cookies.is_empty() {
                headers.push("Cookie", cookies);
            }
        }
        sent.headers = headers;
        if let Some(body) = &request.body {
            sent.body = body.as_slice().into();
        }
        sent.proxy.clone_from(&self.settings.proxy);
        sent.insecure = self.settings.insecure;
        sent.private = self.settings.private;
        let sender = self.sender.clone();
        let handle = self.client.start(sent, move |event| {
            let _ = sender.send((ticket, event));
        });
        let transfer = Transfer {
            handle,
            request,
            head: None,
            body: Vec::new(),
        };
        self.transfers.borrow_mut().insert(ticket, transfer);
    }

    fn stop(&self, ticket: u32) {
        if let Some(transfer) = self.transfers.borrow_mut().remove(&ticket) {
            transfer.handle.cancel();
        }
        self.ready
            .borrow_mut()
            .retain(|(known, _)| *known != ticket);
    }

    fn wait(&self, ticket: u32) -> Outcome {
        loop {
            let found = {
                let mut ready = self.ready.borrow_mut();
                let place = ready.iter().position(|(known, _)| *known == ticket);
                place.and_then(|at| ready.remove(at))
            };
            if let Some((_, outcome)) = found {
                return outcome;
            }
            let Ok((number, event)) = self.receiver.recv() else {
                return Err("the network is gone".to_owned());
            };
            if let Some(outcome) = self.note(number, event) {
                self.ready.borrow_mut().push_back((number, outcome));
            }
        }
    }

    fn navigate(&self, url: Url) {
        let mut request = Request::get(url, "document");
        request.mode = Mode::Navigate;
        self.navigation.set(Some(request));
    }

    fn submit(&self, request: Request) {
        self.navigation.set(Some(request));
    }

    fn cookies(&self, url: &Url) -> String {
        self.jar.borrow().header(url, true, SiteContext::Same)
    }

    fn set_cookie(&self, url: &Url, text: &str) {
        if let Some(cookie) = Cookie::parse(text, url, true, SiteContext::Same) {
            self.jar.borrow_mut().store(cookie, true);
        }
    }

    fn user_agent(&self) -> String {
        self.settings.user_agent.clone()
    }
}
