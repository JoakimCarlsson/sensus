//! What a page gets from the network, with its cookies.

use crate::cache::{Cache, Entry, Found};
use crate::tap::{Login, Tap};
use ipc::Store;
use net::websocket::{Frame, Reader, check_answer, opening_headers, to_base64};
use net::{
    ACCEPT_ENCODING, Client, Config, Cookie, Event, Handle, Head, Headers, Jar, Partition, Proxy,
    SiteContext, Version, decode_body,
};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use url::Url;
use web::Web;
use web::fetching::{Mode, Outcome, Piece, Request, Response, Site, Visit, is_trustworthy};
use web::hints::Hints;
use web::random;
use web::resource::{Ending, Source, Trip};
use web::shared::lock;
use web::websocket::{Message, Opening, SocketEvent};

/// The largest response.
const MOST_BYTES: usize = 512 * 1024 * 1024;
/// How much of a response may wait for the page.
const MOST_AHEAD: usize = 8 * 1024 * 1024;
/// How much room is made for a response before it comes.
const MOST_RESERVED: usize = 8 * 1024 * 1024;
/// The size of the stack of a worker.
const STACK_SIZE: usize = 8 * 1024 * 1024;
/// What is written to the console, by level.
pub type Console = Arc<dyn Fn(&str, &str) + Send + Sync>;
/// Answers requests before the network is asked.
type Answer = Arc<dyn Fn(&Request) -> Option<Outcome> + Send + Sync>;
/// The names and folders of the extensions whose files have addresses.
static PACKAGES: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

/// Gives the files in a folder the addresses of the extension with a name.
pub fn add_package(name: &str, folder: &str) {
    remove_package(name);
    lock(&PACKAGES).push((name.to_owned(), folder.to_owned()));
}

/// Returns the names and folders of the extensions whose files have addresses.
pub fn packages() -> Vec<(String, String)> {
    lock(&PACKAGES).clone()
}

/// Takes the addresses of the files of an extension away.
pub fn remove_package(name: &str) {
    lock(&PACKAGES).retain(|(known, _)| known != name);
}

/// What a page is made with.
#[derive(Clone)]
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
    /// The size of windows.
    pub size: (f64, f64),
    /// Whether any certificate is accepted.
    pub insecure: bool,
    /// Whether pages may ask hosts in private networks.
    pub private: bool,
    /// What is told what a page writes to the console.
    pub console: Option<Console>,
    /// Answers requests before the network is asked.
    pub answer: Option<Answer>,
    /// The only origins pages may ask, which may not read files either; an
    /// empty list stands for all.
    pub origins: Option<Arc<Vec<String>>>,
}

/// What a tool changes about the network of a page.
#[derive(Clone, Default)]
pub struct Overrides {
    /// Headers of every request.
    pub headers: Vec<(String, String)>,
    /// What the browser calls itself.
    pub user_agent: Option<String>,
    /// The system pages are told the browser runs on.
    pub platform: Option<String>,
    /// The languages for servers.
    pub language: Option<String>,
    /// Whether there is no network.
    pub is_offline: bool,
    /// Patterns of addresses with whether there is no network for them; the
    /// first one that fits an address decides, an empty one fits all.
    pub rules: Vec<(String, bool)>,
    /// Responses that are kept, if some are.
    pub cache: Option<Arc<Mutex<Cache>>>,
    /// Whether none are kept or used again for now.
    pub skips_cache: bool,
    /// Parts of addresses that are not asked for.
    pub blocked: Vec<String>,
    /// Whether any certificate is accepted.
    pub is_insecure: bool,
    /// What servers are told about the browser besides its name.
    pub hints: Option<Hints>,
    /// The time zone, or nothing for that of the machine.
    pub zone: String,
    /// The language of texts for people, or nothing for the usual one.
    pub locale: String,
}

/// A request that is under way.
struct Transfer {
    /// Tells it from others with the same number.
    turn: u32,
    /// The request, to give it up, unless the response was kept.
    handle: Option<Handle>,
    /// What was asked for.
    request: Request,
    /// The start of the response.
    head: Option<Head>,
    /// What came of the body.
    body: Vec<u8>,
    /// How much of it came.
    size: usize,
    /// How much of it there is.
    encoded: u64,
    /// What came while it has to wait.
    /// How much of it the page did not say anything about yet.
    ahead: usize,
    parked: Option<Vec<Event>>,
    /// Whether a name and password were tried.
    has_login: bool,
    /// The headers it was sent with.
    sent: Headers,
    /// The response that was kept, if the server is asked whether it changed.
    stale: Option<Entry>,
    /// The start of the response as the server sent it.
    came: Option<Head>,
}

impl Transfer {
    /// Gives it up.
    fn cancel(&self) {
        if let Some(handle) = &self.handle {
            handle.cancel();
        }
    }

    /// Lets all of the response come, however long the page does nothing with
    /// it.
    fn let_come(&self) {
        if let Some(handle) = self.handle.as_ref().filter(|_| self.request.is_paced) {
            handle.took(None);
        }
    }

    /// Keeps what came of a body that is handed over in pieces, unless it is too
    /// large for that.
    fn copy(&mut self, data: &[u8]) {
        let is_whole = (self.body.len() + data.len()) as u64 == self.encoded;
        if is_whole && self.encoded <= MOST_BYTES as u64 {
            self.body.extend_from_slice(data);
        } else {
            self.body = Vec::new();
        }
    }
}

/// A web socket.
struct Socket {
    /// The connection.
    handle: Handle,
    /// The headers it was opened with.
    sent: Headers,
    /// What the page asked for.
    opening: Opening,
    /// The key the server must answer.
    key: String,
    /// Reads what comes.
    reader: Reader,
    /// Whether the server agreed.
    is_open: bool,
    /// Whether the page ended it.
    is_closing: bool,
}

impl Socket {
    /// Sends something to the server.
    fn write(&self, frame: &Frame) {
        let mut mask = [0; 4];
        random::fill(&mut mask);
        self.handle.write(frame.write(Some(mask)));
    }

    /// Takes what came from the server. Returns what the page is told, and
    /// whether the socket is over.
    fn read(&mut self, bytes: &[u8]) -> (Vec<SocketEvent>, bool) {
        let (mut frames, mut out) = (Vec::new(), Vec::new());
        let result = self.reader.feed(bytes, &mut frames);
        for frame in frames {
            match frame {
                Frame::Text(text) => out.push(SocketEvent::Message(Message::Text(text))),
                Frame::Binary(bytes) => out.push(SocketEvent::Message(Message::Binary(bytes))),
                Frame::Ping(bytes) => self.write(&Frame::Pong(bytes)),
                Frame::Pong(_) => {}
                Frame::Close(end) => {
                    if !self.is_closing {
                        self.write(&Frame::Close(end.clone()));
                        out.push(SocketEvent::Closing);
                    }
                    let (code, reason) = end.unwrap_or((1005, String::new()));
                    out.push(SocketEvent::Closed(code, reason));
                    return (out, true);
                }
            }
        }
        if let Err(code) = result {
            self.write(&Frame::Close(Some((code, String::new()))));
            out.push(SocketEvent::Failed("the server broke the rules".to_owned()));
        }
        (out, result.is_err())
    }
}

/// Something for the page.
enum Delivery {
    /// A response.
    Outcome(Outcome),
    /// A part of one.
    Piece(Piece),
    /// News of a web socket.
    Socket(SocketEvent),
}

/// What a page waits for.
enum News {
    /// Something happened to a request, in its turn.
    Net(u32, u32, Event),
    /// Something happened to a web socket.
    Socket(u32, Event),
    /// Another thread left a note.
    Wake,
}

/// The network as a page sees it.
pub struct Loader {
    /// The settings.
    settings: Settings,
    /// Runs the connections.
    client: Arc<Client>,
    /// The cookies.
    pub jar: Arc<Store<Jar>>,
    /// Where the network thread puts what happens.
    sender: Sender<News>,
    /// The other end.
    receiver: Receiver<News>,
    /// What is under way.
    transfers: RefCell<HashMap<u32, Transfer>>,
    /// What is there but was not handed over.
    ready: RefCell<VecDeque<(u32, Delivery)>>,
    /// The web sockets.
    sockets: RefCell<HashMap<u32, Socket>>,
    /// The number of the next turn.
    turns: Cell<u32>,
    /// Whether the next request for a document passes by the cache.
    asks_anew: Cell<bool>,
    /// The documents that came with something to ask by whether they changed,
    /// with their headers and bodies as they came, by their addresses.
    documents: RefCell<HashMap<String, (Head, Vec<u8>)>>,
    /// Requests that wait for a tool.
    held: RefCell<HashMap<u32, Request>>,
    /// Is told what happens.
    pub tap: RefCell<Option<Rc<dyn Tap>>>,
    /// What a tool changed.
    pub overrides: RefCell<Overrides>,
}

impl Loader {
    /// Makes a loader.
    pub fn new(settings: Settings) -> Loader {
        let client = Arc::new(Client::new(settings.config.clone()));
        Loader::with(settings, client, Arc::default())
    }

    /// Makes a loader that shares connections and cookies with others.
    pub fn with(settings: Settings, client: Arc<Client>, jar: Arc<Store<Jar>>) -> Loader {
        let (sender, receiver) = channel();
        Loader {
            client,
            settings,
            jar,
            sender,
            receiver,
            transfers: RefCell::default(),
            ready: RefCell::default(),
            sockets: RefCell::default(),
            turns: Cell::new(0),
            asks_anew: Cell::new(false),
            held: RefCell::default(),
            documents: RefCell::default(),
            tap: RefCell::default(),
            overrides: RefCell::new(Overrides {
                cache: Some(Arc::default()),
                ..Overrides::default()
            }),
        }
    }

    /// Returns what makes a loader in another thread that shares connections,
    /// cookies and what tools changed with this one.
    pub fn twin(&self) -> impl FnOnce() -> Loader + Send + use<> {
        let settings = self.settings.clone();
        let (client, jar) = (Arc::clone(&self.client), Arc::clone(&self.jar));
        let overrides = self.overrides.borrow().clone();
        move || {
            let loader = Loader::with(settings, client, jar);
            *loader.overrides.borrow_mut() = overrides;
            loader
        }
    }

    /// Returns what is told what happens.
    fn tap(&self) -> Option<Rc<dyn Tap>> {
        self.tap.borrow().clone()
    }

    /// Returns what connections are made with, to share it.
    pub fn client(&self) -> Arc<Client> {
        Arc::clone(&self.client)
    }

    /// Returns the settings.
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Returns a request that waits for a tool.
    pub fn held(&self, ticket: u32) -> Option<Request> {
        self.held.borrow().get(&ticket).cloned()
    }

    /// Sends a request that waited, perhaps with changes.
    pub fn send_held(&self, ticket: u32, change: impl FnOnce(&mut Request)) -> bool {
        let Some(mut request) = self.held.borrow_mut().remove(&ticket) else {
            return false;
        };
        change(&mut request);
        self.start(ticket, request);
        true
    }

    /// Replaces a request that goes on waiting.
    pub fn change_held(&self, ticket: u32, request: Request) {
        if let Some(held) = self.held.borrow_mut().get_mut(&ticket) {
            *held = request;
        }
    }

    /// Returns the request and the start of a response that waits.
    pub fn parked_head(&self, ticket: u32) -> Option<(Request, Head)> {
        let transfers = self.transfers.borrow();
        let transfer = transfers.get(&ticket)?;
        transfer.parked.as_ref()?;
        Some((transfer.request.clone(), transfer.head.clone()?))
    }

    /// Changes the start of a response that waits.
    pub fn change_parked(&self, ticket: u32, change: impl FnOnce(&mut Head)) {
        let mut transfers = self.transfers.borrow_mut();
        let Some(transfer) = transfers.get_mut(&ticket) else {
            return;
        };
        let parked = transfer
            .parked
            .as_mut()
            .and_then(|parked| parked.first_mut());
        if let Some(Event::Head(head)) = parked {
            change(head);
            transfer.head = Some((**head).clone());
        }
    }

    /// Answers a request that waited, or whose response did.
    pub fn answer_held(&self, ticket: u32, outcome: Outcome) -> bool {
        let held = self.held.borrow_mut().remove(&ticket);
        let request = held.or_else(|| {
            let transfer = self.transfers.borrow_mut().remove(&ticket)?;
            transfer.cancel();
            Some(transfer.request)
        });
        let Some(request) = request else { return false };
        if let Ok(response) = &outcome
            && request.sends_cookies
        {
            for text in response.all("set-cookie") {
                self.keep_cookie(&request, text);
            }
        }
        if let Some(tap) = self.tap() {
            match &outcome {
                Ok(response) => {
                    tap.finished(ticket, &request, &response.body, response.body.len());
                }
                Err(why) => tap.failed(ticket, &request, why),
            }
        }
        let delivery = Delivery::Outcome(outcome);
        self.ready.borrow_mut().push_back((ticket, delivery));
        true
    }

    /// Lets a response that waited go on.
    pub fn resume(&self, ticket: u32) -> bool {
        let parked = {
            let mut transfers = self.transfers.borrow_mut();
            let Some(transfer) = transfers.get_mut(&ticket) else {
                return false;
            };
            let turn = transfer.turn;
            transfer.parked.take().map(|parked| (turn, parked))
        };
        let Some((turn, parked)) = parked else {
            return false;
        };
        for event in parked {
            if let Some(delivery) = self.note(ticket, turn, event) {
                self.ready.borrow_mut().push_back((ticket, delivery));
            }
        }
        true
    }

    /// Returns the body of a response that waits, once it is complete.
    pub fn parked_body(&self, ticket: u32) -> Option<Result<Vec<u8>, String>> {
        let transfers = self.transfers.borrow();
        let transfer = transfers.get(&ticket)?;
        let parked = transfer.parked.as_ref()?;
        let head = transfer.head.as_ref()?;
        let mut body = Vec::new();
        for event in parked {
            match event {
                Event::Data(data) => body.extend_from_slice(data),
                Event::End(_) => {
                    let made = decode_body(&head.headers, body, MOST_BYTES);
                    return Some(made.map_err(|error| error.name().to_owned()));
                }
                Event::Failed(error) => return Some(Err(error.name().to_owned())),
                Event::Head(_) => {}
            }
        }
        None
    }

    /// Returns the start of a response as the server sent it, which may say only
    /// that what is kept is still right.
    pub fn came(&self, ticket: u32) -> Option<Head> {
        self.transfers.borrow().get(&ticket)?.came.clone()
    }

    /// Sends a request again with a name and password.
    pub fn log_in(&self, ticket: u32, user: &str, password: &str) -> bool {
        let Some(transfer) = self.transfers.borrow_mut().remove(&ticket) else {
            return false;
        };
        transfer.cancel();
        let is_proxy = transfer.head.is_some_and(|head| head.status == 407);
        let name = match is_proxy {
            true => "Proxy-Authorization",
            false => "Authorization",
        };
        let mut request = transfer.request;
        request
            .headers
            .retain(|(known, _)| !known.eq_ignore_ascii_case(name));
        let pair = to_base64(format!("{user}:{password}").as_bytes());
        request
            .headers
            .push((name.to_owned(), format!("Basic {pair}")));
        self.start(ticket, request);
        if let Some(transfer) = self.transfers.borrow_mut().get_mut(&ticket) {
            transfer.has_login = true;
        }
        true
    }

    /// Hands responses to the page. Waits for the first one if none is there.
    /// Returns whether there was one.
    pub fn deliver(&self, web: &Web, most: Duration) -> bool {
        let mut wait = most;
        let mut is_new = false;
        loop {
            let ready = self.ready.borrow_mut().pop_front();
            if let Some((ticket, delivery)) = ready {
                match delivery {
                    Delivery::Outcome(outcome) => web.fetched(ticket, outcome),
                    Delivery::Piece(piece) => web.piece(ticket, piece),
                    Delivery::Socket(event) => web.socket_event(ticket, event),
                }
                return true;
            }
            let event = if wait.is_zero() {
                self.receiver.try_recv().ok()
            } else {
                self.receiver.recv_timeout(wait).ok()
            };
            match event {
                None => return is_new,
                Some(News::Wake) => return true,
                Some(news) => self.take(news),
            }
            is_new = true;
            wait = Duration::ZERO;
        }
    }

    /// Notes what happened and puts what the page must know with the rest.
    fn take(&self, news: News) {
        match news {
            News::Net(ticket, turn, event) => {
                if let Some(delivery) = self.note(ticket, turn, event) {
                    self.ready.borrow_mut().push_back((ticket, delivery));
                }
            }
            News::Socket(ticket, event) => {
                for event in self.note_socket(ticket, event) {
                    let delivery = Delivery::Socket(event);
                    self.ready.borrow_mut().push_back((ticket, delivery));
                }
            }
            News::Wake => {}
        }
    }

    /// Notes what happened to a web socket. Returns what the page is told.
    fn note_socket(&self, ticket: u32, event: Event) -> Vec<SocketEvent> {
        let mut sockets = self.sockets.borrow_mut();
        let Some(socket) = sockets.get_mut(&ticket) else {
            return Vec::new();
        };
        let fail = |why: &str| vec![SocketEvent::Failed(why.to_owned())];
        let (events, is_over) = match event {
            Event::Head(head) => {
                for text in head.headers.all("set-cookie") {
                    let page = Url::parse(&socket.opening.origin, None);
                    let context = SiteContext::new(page.as_ref(), &socket.opening.url, false);
                    if let Some(mut cookie) =
                        Cookie::parse(text, &socket.opening.url, false, context)
                    {
                        cookie.partition_as(&socket_partition(&socket.opening));
                        self.jar.lock().store(cookie, false);
                    }
                }
                if let Some(tap) = self.tap() {
                    tap.socket_answered(ticket, &head, &socket.sent);
                }
                match check_answer(&head, &socket.key, &socket.opening.protocols) {
                    Ok(protocol) => {
                        socket.is_open = true;
                        (vec![SocketEvent::Open(protocol)], false)
                    }
                    Err(why) => (fail(why), true),
                }
            }
            Event::Data(bytes) if socket.is_open => {
                let (events, is_over) = socket.read(&bytes);
                if let Some(tap) = self.tap() {
                    for event in &events {
                        match event {
                            SocketEvent::Message(Message::Text(text)) => {
                                tap.socket_message(ticket, true, text.as_bytes(), false);
                            }
                            SocketEvent::Message(Message::Binary(bytes)) => {
                                tap.socket_message(ticket, false, bytes, false);
                            }
                            _ => {}
                        }
                    }
                }
                (events, is_over)
            }
            Event::Data(_) => (Vec::new(), false),
            Event::End(_) => (fail("the server went away"), true),
            Event::Failed(error) => (fail(error.name()), true),
        };
        if is_over && let Some(socket) = sockets.remove(&ticket) {
            socket.handle.cancel();
            if let Some(tap) = self.tap() {
                let why = events.iter().find_map(|event| match event {
                    SocketEvent::Failed(why) => Some(why.as_str()),
                    _ => None,
                });
                tap.socket_closed(ticket, why);
            }
        }
        events
    }

    /// Returns a request with what the browser adds to all of them.
    fn dress(&self, method: &str, url: Url, mut headers: Headers) -> net::Request {
        let overrides = self.overrides.borrow();
        for (name, value) in self.settings.headers.iter().chain(&overrides.headers) {
            match headers.get(name) {
                Some(own) if name.eq_ignore_ascii_case("referer") && !own.ends_with(value) => {
                    let both = format!("{own}, {value}");
                    headers.set(name, both.as_str());
                }
                _ => headers.set(name, value.as_str()),
            }
        }
        let agent = overrides.user_agent.as_ref();
        let agent = agent.unwrap_or(&self.settings.user_agent);
        headers.set_default("User-Agent", agent.as_str());
        let language = overrides.language.as_ref();
        let language = language.unwrap_or(&self.settings.language);
        headers.set_default("Accept-Language", language.as_str());
        let hints = web::Client::hints(self);
        if !hints.brands.is_empty() && is_trustworthy(&url) {
            let brands = hints.brands.iter();
            let brands = brands.map(|(brand, version)| format!("\"{brand}\";v=\"{version}\""));
            let is_mobile = u8::from(hints.is_mobile);
            headers.set_default("Sec-CH-UA", brands.collect::<Vec<_>>().join(", "));
            headers.set_default("Sec-CH-UA-Mobile", format!("?{is_mobile}"));
            headers.set_default("Sec-CH-UA-Platform", format!("\"{}\"", hints.platform));
        }
        if url.has_credentials() {
            let part = |text: &str| url::percent_decode(text.as_bytes());
            let pair = [part(url.username()), part(url.password())].join(&b':');
            headers.set_default("Authorization", format!("Basic {}", to_base64(&pair)));
        }
        let mut sent = net::Request::new(method, url);
        sent.headers = headers;
        sent.proxy.clone_from(&self.settings.proxy);
        sent.insecure = self.settings.insecure || overrides.is_insecure;
        sent.private = self.settings.private;
        sent
    }

    /// Notes what happened to a request. Returns the response once it is
    /// complete, or its parts if they are asked for.
    fn note(&self, ticket: u32, turn: u32, event: Event) -> Option<Delivery> {
        let mut transfers = self.transfers.borrow_mut();
        let transfer = transfers
            .get_mut(&ticket)
            .filter(|transfer| transfer.turn == turn)?;
        let tap = self.tap();
        if let Event::Head(head) = &event
            && transfer.came.is_none()
        {
            transfer.came = Some((**head).clone());
            let has_checked = !self.settings.insecure && !self.overrides.borrow().is_insecure;
            if let Some(text) = head.headers.get("strict-transport-security")
                && transfer.request.url.scheme() == "https"
                && has_checked
            {
                self.jar
                    .lock()
                    .note_strict(&transfer.request.url.hostname(), text);
            }
        }
        if let Some(parked) = &mut transfer.parked {
            let is_over = matches!(event, Event::End(_) | Event::Failed(_));
            parked.push(event);
            drop(transfers);
            if is_over && let Some(tap) = tap {
                tap.parked(ticket);
            }
            return None;
        }
        let is_document = transfer.request.destination == "document";
        let is_asked = transfer.stale.is_some();
        let event = match event {
            Event::Head(head) if head.status == 304 && is_document && !is_asked => {
                let documents = self.documents.borrow();
                let kept = documents.get(&transfer.request.url.to_string());
                match kept.filter(|_| transfer.request.visit == Visit::Reload) {
                    Some((head, body)) => {
                        transfer.body.clone_from(body);
                        Event::Head(Box::new(head.clone()))
                    }
                    None => Event::Head(head),
                }
            }
            Event::Head(head)
                if head.status == 304 && is_document && transfer.request.visit == Visit::Reload =>
            {
                match transfer.stale.take() {
                    Some(mut entry) => {
                        entry.renew(&head);
                        transfer.body = entry.body.to_vec();
                        let kept = entry.head.clone();
                        if let Some(cache) = self.cache() {
                            lock(&cache).put(entry);
                        }
                        Event::Head(Box::new(kept))
                    }
                    None => Event::Head(head),
                }
            }
            other => other,
        };
        if let Some(tap) = &tap {
            match &event {
                Event::Head(head) if transfer.head.is_none() => {
                    let wants_login = matches!(head.status, 401 | 407);
                    let is_basic = |name: &str| {
                        let mut all = head.headers.all(name);
                        all.any(|text| text.trim_start().to_ascii_lowercase().starts_with("basic"))
                    };
                    let wants_login = wants_login
                        && (is_basic("www-authenticate") || is_basic("proxy-authenticate"));
                    let login = match wants_login {
                        true => tap.asks_login(ticket, &transfer.request, head),
                        false => Login::Decline,
                    };
                    if let Login::Give(user, password) = &login
                        && !transfer.has_login
                    {
                        transfer.head = Some((**head).clone());
                        drop(transfers);
                        self.log_in(ticket, user, password);
                        return None;
                    }
                    let waits = login == Login::Wait || {
                        let request = transfer.request.clone();
                        drop(transfers);
                        let waits = tap.answered(ticket, &request, head);
                        transfers = self.transfers.borrow_mut();
                        waits
                    };
                    if waits {
                        let transfer = transfers.get_mut(&ticket)?;
                        transfer.head = Some((**head).clone());
                        transfer.parked = Some(vec![event]);
                        transfer.let_come();
                        return None;
                    }
                }
                Event::Data(data) => tap.received(ticket, data),
                _ => {}
            }
        }
        let transfer = transfers.get_mut(&ticket)?;
        let is_tunnelled = transfer.request.url.scheme() == "https";
        let event = match event {
            Event::Head(head) if head.status == 407 && is_tunnelled => {
                Event::Failed(net::Error::Proxy("status 407".to_owned()))
            }
            other => other,
        };
        if let Event::Data(data) = &event
            && transfer.handle.is_some()
        {
            transfer.size += data.len();
        }
        if let Event::Data(data) = &event {
            transfer.encoded += data.len() as u64;
        }
        if let Event::End(ending) = &event {
            transfer.size += ending.framing;
        }
        let known = match &event {
            Event::Head(head) => Some(&**head),
            _ => transfer.head.as_ref(),
        };
        if let (Event::Head(head), true) = (&event, transfer.request.in_pieces)
            && needs_all(transfer, head)
        {
            transfer.let_come();
        }
        if transfer.request.in_pieces && known.is_none_or(|head| !needs_all(transfer, head)) {
            let has_begun = transfer.head.is_some();
            let delivery = match event {
                Event::Head(head) => {
                    if transfer.request.sends_cookies {
                        self.keep_cookies(&transfer.request, &head);
                    }
                    let mut response = start_of(&transfer.request, &head, Vec::new());
                    response.is_partial = true;
                    response.trip = trip_of(transfer, &head, Ending::default());
                    transfer.head = Some(*head);
                    return Some(Delivery::Outcome(Ok(response)));
                }
                Event::Data(data) => {
                    if tap.is_some() || self.cache().is_some() {
                        transfer.copy(&data);
                    }
                    transfer.ahead += data.len();
                    return Some(Delivery::Piece(Piece::Data(data)));
                }
                Event::Failed(error) if has_begun => {
                    if let Some(tap) = &tap {
                        tap.failed(ticket, &transfer.request, error.name());
                    }
                    Delivery::Piece(Piece::Failed(error.name().to_owned()))
                }
                Event::Failed(error) => {
                    if let Some(tap) = &tap {
                        tap.failed(ticket, &transfer.request, error.name());
                    }
                    Delivery::Outcome(Err(error.name().to_owned()))
                }
                Event::End(ending) => {
                    if transfer.body.len() as u64 == transfer.encoded {
                        self.keep(transfer);
                    }
                    if let Some(tap) = &tap {
                        tap.finished(ticket, &transfer.request, &transfer.body, transfer.size);
                    }
                    Delivery::Piece(Piece::End(Ending {
                        encoded: transfer.encoded,
                        at: Some(ending.at),
                    }))
                }
            };
            transfers.remove(&ticket);
            return Some(delivery);
        }
        let fail = |why: &str| Some(Delivery::Outcome(Err(why.to_owned())));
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
                    let length = transfer.head.as_ref().map_or(0, length_of);
                    transfer.body = data;
                    let left = length.saturating_sub(transfer.body.len());
                    transfer.body.reserve_exact(left);
                } else {
                    transfer.body.extend_from_slice(&data);
                }
                if transfer.body.len() > MOST_BYTES {
                    transfer.cancel();
                    transfers.remove(&ticket);
                    return fail("the response is too large");
                }
                None
            }
            Event::Failed(error) => {
                let transfer = transfers.remove(&ticket)?;
                if let Some(tap) = &tap {
                    tap.failed(ticket, &transfer.request, error.name());
                }
                fail(error.name())
            }
            Event::End(ending) => {
                let mut transfer = transfers.remove(&ticket)?;
                let mut head = transfer.head.take()?;
                let is_validated = ["last-modified", "etag"]
                    .iter()
                    .any(|name| head.headers.get(name).is_some());
                if is_document && head.status == 200 && is_validated {
                    let mut documents = self.documents.borrow_mut();
                    let kept = (head.clone(), transfer.body.clone());
                    documents.insert(transfer.request.url.to_string(), kept);
                }
                match transfer.stale.take().filter(|_| head.status == 304) {
                    Some(mut entry) => {
                        entry.renew(&head);
                        transfer.body = entry.body.to_vec();
                        head = entry.head.clone();
                        if let Some(cache) = self.cache() {
                            lock(&cache).put(entry);
                        }
                    }
                    None => self.keep(&transfer),
                }
                let ending = Ending {
                    encoded: transfer.body.len() as u64,
                    at: Some(ending.at),
                };
                let trip = trip_of(&transfer, &head, ending);
                let body = match decode_body(&head.headers, transfer.body, MOST_BYTES) {
                    Ok(body) => body,
                    Err(error) => {
                        if let Some(tap) = &tap {
                            tap.failed(ticket, &transfer.request, error.name());
                        }
                        if !transfer.request.in_pieces {
                            return fail(error.name());
                        }
                        let mut response = start_of(&transfer.request, &head, Vec::new());
                        response.is_partial = true;
                        response.trip = trip;
                        let start = Delivery::Outcome(Ok(response));
                        self.ready.borrow_mut().push_back((ticket, start));
                        let failed = Piece::Failed(error.name().to_owned());
                        return Some(Delivery::Piece(failed));
                    }
                };
                if let Some(tap) = &tap {
                    tap.finished(ticket, &transfer.request, &body, transfer.size);
                }
                let mut response = start_of(&transfer.request, &head, body);
                response.trip = trip;
                Some(Delivery::Outcome(Ok(response)))
            }
        }
    }

    /// Keeps a response that came from a server.
    fn keep(&self, transfer: &Transfer) {
        if let (Some(cache), Some(head), Some(_)) = (self.cache(), &transfer.came, &transfer.handle)
        {
            lock(&cache).keep(&transfer.request, &transfer.sent, head, &transfer.body);
        }
    }

    /// Returns the cookies a request is sent with.
    pub fn cookies_to(&self, request: &Request) -> Vec<Cookie> {
        if !request.sends_cookies {
            return Vec::new();
        }
        let (context, partition) = Self::context(request);
        let jar = self.jar.lock();
        let found = jar.matching(&request.url, false, context, &partition);
        found.into_iter().cloned().collect()
    }

    /// Returns how a request relates to the pages around what makes it.
    fn context(request: &Request) -> (SiteContext, Partition) {
        let around = request.site.as_ref().filter(|_| !request.is_top);
        let partition = partition_of(around, &request.url);
        if around.is_some() && partition.is_cross {
            return (SiteContext::Cross, partition);
        }
        let page = Url::parse(&request.origin, None);
        let is_safe = ["GET", "HEAD"].contains(&&*request.method);
        let is_opening = request.mode == Mode::Navigate && request.is_top && is_safe;
        let context = SiteContext::new(page.as_ref(), &request.url, is_opening);
        let context = match context {
            SiteContext::Same if request.is_foreign && is_opening => SiteContext::CrossNavigation,
            SiteContext::Same if request.is_foreign => SiteContext::Cross,
            context => context,
        };
        (context, partition)
    }

    /// Stores the cookies of a response.
    fn keep_cookies(&self, request: &Request, head: &Head) {
        for text in head.headers.all("set-cookie") {
            self.keep_cookie(request, text);
        }
    }

    /// Stores a cookie of a response.
    fn keep_cookie(&self, request: &Request, text: &str) {
        let (context, partition) = Self::context(request);
        let context = match request.mode == Mode::Navigate && request.is_top {
            true => SiteContext::CrossNavigation,
            false => context,
        };
        if let Some(mut cookie) = Cookie::parse(text, &request.url, false, context) {
            cookie.partition_as(&partition);
            self.jar.lock().store(cookie, false);
        }
    }

    /// Returns the cookies a request is sent with.
    pub fn cookies_for(&self, request: &Request) -> String {
        if !request.sends_cookies {
            return String::new();
        }
        let (context, partition) = Loader::context(request);
        self.jar
            .lock()
            .header(&request.url, false, context, &partition)
    }

    /// Asks the server for a newer form of a response that was just used past
    /// its lifetime. Nothing waits for the answer but the cache.
    fn refresh_kept(&self, request: &Request, mut sent: net::Request, entry: Entry) {
        let Some(cache) = self.cache() else {
            return;
        };
        for (name, value) in entry.conditions() {
            sent.headers.set_default(name, value);
        }
        let request = request.clone();
        let headers = sent.headers.clone();
        let mut entry = Some(entry);
        let (mut head, mut body) = (None, Vec::new());
        self.client.start(sent, move |event| match event {
            Event::Head(came) => head = Some(*came),
            Event::Data(data) if body.len() <= MOST_BYTES => body.extend_from_slice(&data),
            Event::End(_) if body.len() <= MOST_BYTES => {
                if let (Some(head), Some(entry)) = (&head, entry.take()) {
                    lock(&cache).revalidate(&request, &headers, entry, head, &body);
                }
            }
            _ => {}
        });
    }

    /// Returns where responses are kept, if some are.
    fn cache(&self) -> Option<Arc<Mutex<Cache>>> {
        let overrides = self.overrides.borrow();
        overrides.cache.clone().filter(|_| !overrides.skips_cache)
    }

    /// Returns why a tool keeps an address from being asked for, if it does.
    fn kept_off(&self, url: &Url) -> Option<&'static str> {
        let overrides = self.overrides.borrow();
        let address = url.to_string();
        let mut rules = overrides.rules.iter();
        let rule = rules.find(|(pattern, _)| pattern.is_empty() || fits(pattern, &address));
        if rule.map_or(overrides.is_offline, |(_, is_offline)| *is_offline) {
            return Some("net::ERR_INTERNET_DISCONNECTED");
        }
        let mut blocked = overrides.blocked.iter();
        blocked
            .any(|pattern| fits(pattern, &address))
            .then_some("net::ERR_BLOCKED_BY_CLIENT")
    }

    /// Returns what came of the body of a request that is under way.
    pub fn body_so_far(&self, ticket: u32) -> Vec<u8> {
        let transfers = self.transfers.borrow();
        let transfer = transfers.get(&ticket);
        transfer.map_or_else(Vec::new, |transfer| transfer.body.clone())
    }

    /// Lets the next request for a document pass by the responses that are
    /// kept.
    pub fn reload_anew(&self) {
        self.asks_anew.set(true);
    }

    /// Returns what the settings answer a request with, if they do.
    fn given(&self, request: &Request) -> Option<Outcome> {
        if let Some(origins) = &self.settings.origins {
            let is_refused = match request.url.scheme() {
                "http" | "https" | "ws" | "wss" => {
                    !origins.is_empty() && !origins.contains(&request.url.origin())
                }
                "file" => true,
                _ => false,
            };
            if is_refused {
                return Some(Err("net::ERR_BLOCKED_BY_CLIENT".to_owned()));
            }
        }
        self.settings.answer.as_ref()?(request)
    }

    /// Returns why the settings refuse a web socket, if they do.
    fn refusal(&self, url: &Url) -> Option<String> {
        let asked = Request::get(url.clone(), "websocket");
        self.given(&asked)?.err()
    }

    /// Asks for something, whatever tools think of it.
    fn start(&self, ticket: u32, request: Request) {
        if let Some(outcome) = self.given(&request) {
            if let (Some(tap), Err(why)) = (self.tap(), &outcome) {
                tap.failed(ticket, &request, why);
            }
            let delivery = Delivery::Outcome(outcome);
            self.ready.borrow_mut().push_back((ticket, delivery));
            return;
        }
        let tap = self.tap();
        let refuse = |why: &str| {
            if let Some(tap) = &tap {
                tap.failed(ticket, &request, why);
            }
            let delivery = Delivery::Outcome(Err(why.to_owned()));
            self.ready.borrow_mut().push_back((ticket, delivery));
        };
        if let "file" | "chrome-extension" | "devtools" = request.url.scheme() {
            let outcome = match request.url.scheme() {
                "file" => Loader::read_file(&request),
                "devtools" => Ok(Loader::show_nothing(&request)),
                _ => Loader::read_package(&request),
            };
            if let (Some(tap), Ok(response)) = (&tap, &outcome) {
                tap.finished(ticket, &request, &response.body, response.body.len());
            }
            let delivery = Delivery::Outcome(outcome);
            self.ready.borrow_mut().push_back((ticket, delivery));
            return;
        }
        if let Some(why) = request.refusal.or_else(|| self.kept_off(&request.url)) {
            return refuse(why);
        }
        let mut headers = Headers::default();
        for (name, value) in &request.headers {
            headers.push(name.as_str(), value.as_str());
        }
        if request.api != "EventSource" {
            let coding = match headers.contains("range") {
                true => "identity",
                false => ACCEPT_ENCODING,
            };
            headers.set_default("Accept-Encoding", coding);
        }
        say_cache_mode(&request, &mut headers);
        let cookies = self.cookies_for(&request);
        if !cookies.is_empty() {
            headers.push("Cookie", cookies);
        }
        let mut sent = self.dress(&request.method, request.url.clone(), headers);
        sent.most_ahead = request.is_paced.then_some(MOST_AHEAD);
        if let Some(body) = &request.body {
            sent.body = body.as_slice().into();
        }
        let cache = self.cache();
        let is_anew = request.destination == "document" && self.asks_anew.take();
        let found = match &cache {
            Some(cache) if !is_anew => lock(cache).find(&request, &sent.headers),
            _ => Found::Nothing,
        };
        if request.cache == "only-if-cached" && !matches!(found, Found::Fresh(_)) {
            return refuse("net::ERR_CACHE_MISS");
        }
        let is_strict =
            request.url.scheme() == "http" && self.jar.lock().is_strict(&request.url.hostname());
        let (stale, fresh) = match found {
            _ if is_strict => (None, Some((upgrade(&request.url), Vec::new()))),
            Found::Fresh(entry) => (None, Some((entry.head, entry.body.to_vec()))),
            Found::Aging(entry) => {
                let kept = (entry.head.clone(), entry.body.to_vec());
                self.refresh_kept(&request, sent.clone(), entry);
                (None, Some(kept))
            }
            Found::Stale(entry) => (Some(entry), None),
            Found::Nothing => (None, None),
        };
        for (name, value) in stale.iter().flat_map(Entry::conditions) {
            sent.headers.set_default(name, value);
        }
        if let Some(tap) = &tap {
            match fresh.is_some() && !is_strict {
                true => tap.reused(ticket),
                false => tap.sent(ticket, &request, &sent.headers),
            }
        }
        let headers = sent.headers.clone();
        let turn = self.turns.get() + 1;
        self.turns.set(turn);
        let sender = self.sender.clone();
        let tell = move |event| {
            let _ = sender.send(News::Net(ticket, turn, event));
        };
        let handle = match fresh {
            Some((head, body)) => {
                tell(Event::Head(Box::new(head)));
                tell(Event::Data(body));
                tell(Event::End(net::Ending::now(0)));
                None
            }
            None => Some(self.client.start(sent, tell)),
        };
        let transfer = Transfer {
            turn,
            handle,
            request,
            head: None,
            body: Vec::new(),
            size: 0,
            encoded: 0,
            ahead: 0,
            parked: None,
            has_login: false,
            sent: headers,
            stale,
            came: None,
        };
        let old = self.transfers.borrow_mut().insert(ticket, transfer);
        if let Some(old) = old {
            old.cancel();
        }
    }

    /// Returns the empty document of developer tools, which have no interface.
    fn show_nothing(request: &Request) -> Response {
        let kind = vec![("Content-Type".to_owned(), "text/html".to_owned())];
        Response::new(request.url.clone(), 200, kind, Vec::new())
    }

    /// Reads a file of an extension, which only navigations and the extension
    /// itself may.
    ///
    /// # Errors
    ///
    /// Fails as Chrome does when there is no such file or others ask for it.
    fn read_package(request: &Request) -> Outcome {
        let lost = || "net::ERR_FILE_NOT_FOUND".to_owned();
        let name = request.url.hostname();
        let own = format!("chrome-extension://{name}");
        if request.mode != Mode::Navigate && request.origin != own && request.origin != "null" {
            return Err("net::ERR_BLOCKED_BY_CLIENT".to_owned());
        }
        let path = url::percent_decode(request.url.path().as_bytes());
        let path = String::from_utf8_lossy(&path).into_owned();
        if path.split('/').any(|part| part == "..") {
            return Err(lost());
        }
        let folder = lock(&PACKAGES)
            .iter()
            .find(|(known, _)| *known == name)
            .map(|(_, folder)| folder.clone())
            .ok_or_else(lost)?;
        let place = std::path::Path::new(&folder).join(path.trim_start_matches('/'));
        let body = std::fs::read(place).map_err(|_| lost())?;
        let kind = vec![("Content-Type".to_owned(), kind_of(&path).to_owned())];
        Ok(Response::new(request.url.clone(), 200, kind, body))
    }

    /// Reads a file.
    fn read_file(request: &Request) -> Outcome {
        let is_free = request.origin == "file://" || request.origin == "null";
        if !is_free && request.mode != Mode::Navigate {
            return Err("a page may not read files".to_owned());
        }
        let place = request.url.file_path();
        let path = request.url.path();
        if place.is_dir() {
            let kind = vec![("Content-Type".to_owned(), "text/html".to_owned())];
            let body = list_folder(&place, &path).map_err(|error| error.to_string())?;
            return Ok(Response::new(
                request.url.clone(),
                200,
                kind,
                body.into_bytes(),
            ));
        }
        let body = std::fs::read(&place).map_err(|error| error.to_string())?;
        let kind = vec![("Content-Type".to_owned(), kind_of(&path).to_owned())];
        Ok(Response::new(request.url.clone(), 200, kind, body))
    }
}

/// Returns how long the body of a response will be, as far as that is known and
/// worth making room for at once.
fn length_of(head: &Head) -> usize {
    let length = head.headers.get("content-length");
    let length = length.and_then(|text| text.trim().parse::<usize>().ok());
    length.unwrap_or(0).min(MOST_RESERVED)
}

/// Adds the headers that say how a request that is not a visit wants caches on
/// the way to treat it. A request with conditions of its own goes past them.
fn say_cache_mode(request: &Request, headers: &mut Headers) {
    if request.mode == Mode::Navigate || !matches!(request.url.scheme(), "http" | "https") {
        return;
    }
    let is_conditional = [
        "if-modified-since",
        "if-none-match",
        "if-unmodified-since",
        "if-match",
        "if-range",
    ]
    .iter()
    .any(|name| headers.contains(name));
    match request.cache.as_str() {
        "no-cache" if !is_conditional => headers.set_default("Cache-Control", "max-age=0"),
        "no-store" | "reload" => {
            headers.set_default("Pragma", "no-cache");
            headers.set_default("Cache-Control", "no-cache");
        }
        "default" if is_conditional => {
            headers.set_default("Pragma", "no-cache");
            headers.set_default("Cache-Control", "no-cache");
        }
        _ => {}
    }
}

/// Returns the answer the browser itself gives to a request without encryption
/// for a host that wants it.
fn upgrade(url: &Url) -> Head {
    let mut headers = Headers::default();
    let address = url.to_string();
    headers.push("Location", format!("https{}", &address["http".len()..]));
    headers.push("Non-Authoritative-Reason", "HSTS");
    Head {
        status: 307,
        reason: "Internal Redirect".to_owned(),
        headers,
        version: net::Version::Http11,
        remote: None,
        connection: (0, false),
        tls: None,
        timing: None,
        size: 0,
    }
}

/// Returns the version of Chrome in what a browser calls itself.
fn version_in(name: &str) -> &str {
    let rest = name.split_once("Chrome/").map_or("", |(_, rest)| rest);
    rest.split(' ').next().unwrap_or("")
}

/// Writes a page that lists what is in a folder, given the path of its address.
fn list_folder(folder: &std::path::Path, path: &str) -> std::io::Result<String> {
    let escape = |text: &str| {
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('"', "&quot;")
    };
    let mut names = Vec::new();
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        let end = if entry.path().is_dir() { "/" } else { "" };
        names.push(format!("{}{end}", entry.file_name().to_string_lossy()));
    }
    names.sort();
    let shown = url::percent_decode(path.trim_end_matches('/').as_bytes());
    let title = format!("Index of {}/", escape(&String::from_utf8_lossy(&shown)));
    let mut page = format!("<!DOCTYPE html><title>{title}</title><h1>{title}</h1><ul>");
    for name in names {
        let address = url::serialize_form([("", name.as_str())], encoding::Encoding::UTF_8);
        let address = address
            .trim_start_matches('=')
            .replace('+', "%20")
            .replace("%2F", "/");
        let folder = path.trim_end_matches('/');
        page.push_str(&format!(
            "<li><a href=\"file://{}/{address}\">{}</a>",
            escape(folder),
            escape(&name)
        ));
    }
    Ok(page + "</ul>")
}

/// Returns the partition of what is at an address among the pages `site` names.
fn partition_of(site: Option<&Site>, url: &Url) -> Partition {
    Partition::new(site.map(|site| (site.top.as_str(), site.is_cross)), url)
}

/// Returns the partition of a web socket, which counts its own page as the
/// outermost one.
fn socket_partition(opening: &Opening) -> Partition {
    let page = Url::parse(&opening.origin, None);
    let around = page.is_some().then_some((opening.origin.as_str(), false));
    Partition::new(around, &opening.url)
}

/// Returns how a script relates to the pages around it.
fn script_context(partition: &Partition) -> SiteContext {
    match partition.is_cross {
        true => SiteContext::Cross,
        false => SiteContext::Same,
    }
}

/// Reports whether a response is of use to the page only once all of it came: it
/// is packed, leads elsewhere or gives permission.
fn needs_all(transfer: &Transfer, head: &Head) -> bool {
    transfer.request.asker.is_some()
        || matches!(head.status, 204 | 205)
        || head.status == 304 && transfer.stale.is_some()
        || head.headers.contains("content-encoding")
        || (300..400).contains(&head.status) && head.headers.contains("location")
}

/// Returns when the parts of a request happened whose response begins with
/// `head` as the page sees it, and how it ended.
fn trip_of(transfer: &Transfer, head: &Head, ending: Ending) -> Option<Box<Trip>> {
    let came = transfer.came.as_ref()?;
    let now = Instant::now();
    let kept = Trip {
        source: Source::Kept,
        protocol: "",
        is_encrypted: came.tls.is_some(),
        lookup: None,
        connect: None,
        secure: None,
        sent: now,
        interim: None,
        answered: now,
        ending,
    };
    if transfer.handle.is_none() {
        return Some(Box::new(kept));
    }
    let timing = came.timing?;
    Some(Box::new(Trip {
        source: match came.status == 304 && head.status != 304 {
            true => Source::Checked,
            false => Source::Server,
        },
        protocol: match came.version {
            Version::Http10 => "http/1.0",
            Version::Http11 => "http/1.1",
            Version::Http2 => "h2",
        },
        lookup: timing.lookup,
        connect: timing.connect,
        secure: timing.secure,
        sent: timing.sent,
        interim: timing.interim,
        answered: timing.answered,
        ..kept
    }))
}

/// Returns the response to a request.
fn start_of(request: &Request, head: &Head, body: Vec<u8>) -> Response {
    let headers = head.headers.iter();
    let headers = headers.map(|(name, value)| (name.to_owned(), value.to_owned()));
    let url = request.url.clone();
    let mut response = Response::new(url, head.status, headers.collect(), body);
    response.status_text.clone_from(&head.reason);
    response
}

/// Reports whether an address fits a pattern where `*` stands for anything.
pub fn fits(pattern: &str, address: &str) -> bool {
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or("");
    let Some(mut rest) = address.strip_prefix(first) else {
        return false;
    };
    let mut parts = parts.peekable();
    if parts.peek().is_none() {
        return rest.is_empty();
    }
    while let Some(part) = parts.next() {
        if parts.peek().is_none() {
            return rest.ends_with(part);
        }
        match rest.find(part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    true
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
        if let Some(console) = &self.settings.console {
            console(level, text);
        }
    }

    fn fetch(&self, ticket: u32, request: Request) {
        if let Some(tap) = self.tap()
            && tap.asks(ticket, &request)
        {
            self.held.borrow_mut().insert(ticket, request);
            return;
        }
        self.start(ticket, request);
    }

    fn open_socket(&self, ticket: u32, opening: Opening) {
        let kept_off = self.kept_off(&opening.url).map(str::to_owned);
        if let Some(why) = kept_off.or_else(|| self.refusal(&opening.url)) {
            let delivery = Delivery::Socket(SocketEvent::Failed(why));
            self.ready.borrow_mut().push_back((ticket, delivery));
            return;
        }
        let mut key = [0; 16];
        random::fill(&mut key);
        let key = to_base64(&key);
        let mut headers = opening_headers(&key, &opening.origin, &opening.protocols);
        let page = Url::parse(&opening.origin, None);
        let context = SiteContext::new(page.as_ref(), &opening.url, false);
        let partition = socket_partition(&opening);
        let cookies = self
            .jar
            .lock()
            .header(&opening.url, false, context, &partition);
        if !cookies.is_empty() {
            headers.push("Cookie", cookies);
        }
        let mut sent = self.dress("GET", opening.url.clone(), headers);
        sent.upgrade = true;
        if let Some(tap) = self.tap() {
            tap.socket_opened(ticket, &opening, &sent.headers);
        }
        let headers = sent.headers.clone();
        let sender = self.sender.clone();
        let handle = self.client.start(sent, move |event| {
            let _ = sender.send(News::Socket(ticket, event));
        });
        let socket = Socket {
            handle,
            sent: headers,
            opening,
            key,
            reader: Reader::default(),
            is_open: false,
            is_closing: false,
        };
        self.sockets.borrow_mut().insert(ticket, socket);
    }

    fn send(&self, ticket: u32, message: Message) {
        if let Some(socket) = self.sockets.borrow().get(&ticket) {
            if let Some(tap) = self.tap() {
                match &message {
                    Message::Text(text) => {
                        tap.socket_message(ticket, true, text.as_bytes(), true);
                    }
                    Message::Binary(bytes) => tap.socket_message(ticket, false, bytes, true),
                }
            }
            socket.write(&match message {
                Message::Text(text) => Frame::Text(text),
                Message::Binary(bytes) => Frame::Binary(bytes),
            });
        }
    }

    fn close_socket(&self, ticket: u32, end: Option<(u16, String)>) {
        if let Some(socket) = self.sockets.borrow_mut().get_mut(&ticket) {
            socket.is_closing = true;
            socket.write(&Frame::Close(end));
        }
    }

    fn drop_socket(&self, ticket: u32) {
        if let Some(socket) = self.sockets.borrow_mut().remove(&ticket) {
            socket.handle.cancel();
        }
    }

    fn stop(&self, ticket: u32) {
        let transfer = self.transfers.borrow_mut().remove(&ticket);
        let held = self.held.borrow_mut().remove(&ticket);
        let request = held.or_else(|| {
            let transfer = transfer?;
            transfer.cancel();
            Some(transfer.request)
        });
        if let (Some(tap), Some(request)) = (self.tap(), request) {
            tap.stopped(ticket, &request);
        }
        self.ready
            .borrow_mut()
            .retain(|(known, _)| *known != ticket);
    }

    fn took(&self, ticket: u32) {
        if let Some(transfer) = self.transfers.borrow_mut().get_mut(&ticket)
            && transfer.ahead >= MOST_AHEAD / 2
            && let Some(handle) = &transfer.handle
        {
            handle.took(Some(std::mem::take(&mut transfer.ahead)));
        }
    }

    fn wait(&self, ticket: u32) -> Option<Outcome> {
        loop {
            let found = {
                let mut ready = self.ready.borrow_mut();
                let place = ready.iter().position(|(known, _)| *known == ticket);
                place.and_then(|at| ready.remove(at))
            };
            if let Some((_, Delivery::Outcome(outcome))) = found {
                return Some(outcome);
            }
            match self.receiver.recv() {
                Ok(News::Wake) => {
                    if let Some(tap) = self.tap() {
                        tap.woken();
                    }
                    return None;
                }
                Ok(news) => self.take(news),
                Err(_) => return Some(Err("the network is gone".to_owned())),
            }
        }
    }

    fn cookies(&self, url: &Url, site: Option<&Site>) -> String {
        let partition = partition_of(site, url);
        let context = script_context(&partition);
        self.jar.lock().header(url, true, context, &partition)
    }

    fn set_cookie(&self, url: &Url, text: &str, site: Option<&Site>) {
        let partition = partition_of(site, url);
        let context = script_context(&partition);
        if let Some(mut cookie) = Cookie::parse(text, url, true, context) {
            cookie.partition_as(&partition);
            self.jar.lock().store(cookie, true);
        }
    }

    fn ask(&self, kind: web::dialog::Question, text: &str, given: &str) -> Option<String> {
        match self.tap() {
            Some(tap) => tap.asks_user(kind, text, given),
            None if kind == web::dialog::Question::Leave => Some(String::new()),
            None => None,
        }
    }

    fn user_agent(&self) -> String {
        let own = self.overrides.borrow().user_agent.clone();
        own.unwrap_or_else(|| self.settings.user_agent.clone())
    }

    fn platform(&self) -> String {
        let own = self.overrides.borrow().platform.clone();
        own.unwrap_or_else(|| web::hints::PLATFORM.to_owned())
    }

    fn hints(&self) -> Hints {
        let overrides = self.overrides.borrow();
        let is_named = overrides.user_agent.is_some();
        let own = overrides.hints.clone();
        own.unwrap_or_else(|| match is_named {
            true => Hints::default(),
            false => Hints::new(version_in(&self.settings.user_agent)),
        })
    }

    fn language(&self) -> String {
        let own = self.overrides.borrow().language.clone();
        own.unwrap_or_else(|| self.settings.language.clone())
    }

    fn spawn(&self, start: web::worker::Start) {
        let tap = self.tap().filter(|_| !start.is_worklet());
        let start = match tap {
            Some(tap) => tap.spawns(start),
            None => Some(start),
        };
        let Some(start) = start else { return };
        let twin = self.twin();
        let made = std::thread::Builder::new()
            .name("worker".to_owned())
            .stack_size(STACK_SIZE)
            .spawn(move || crate::run_worker(twin(), start));
        if let Err(error) = made {
            self.console("error", &format!("Failed to start a worker: {error}"));
        }
    }

    fn passes(&self, ticket: u32, request: &Request) {
        if let Some(tap) = self.tap() {
            tap.passes(ticket, request);
        }
    }

    fn made(&self, ticket: u32, request: &Request, response: &Response) {
        if let Some(tap) = self.tap() {
            tap.made(ticket, request, response);
        }
    }

    fn served(&self, ticket: u32, request: &Request, outcome: &Outcome) {
        if let Some(tap) = self.tap() {
            tap.served(ticket, request, outcome);
        }
    }

    fn waker(&self) -> web::shared::Waker {
        let sender = self.sender.clone();
        Box::new(move || {
            let _ = sender.send(News::Wake);
        })
    }
}
