//! What a page gets from the network, with its cookies.

use net::websocket::{Frame, Reader, check_answer, opening_headers, to_base64};
use net::{
    ACCEPT_ENCODING, Client, Config, Cookie, Event, Handle, Head, Headers, Jar, Proxy, SiteContext,
    decode_body,
};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use url::Url;
use web::Web;
use web::fetching::{Mode, Outcome, Piece, Request, Response};
use web::random;
use web::shared::lock;
use web::websocket::{Message, Opening, SocketEvent};

/// The largest response.
const MOST_BYTES: usize = 512 * 1024 * 1024;
/// The size of the stack of a worker.
const STACK_SIZE: usize = 8 * 1024 * 1024;
/// What is written to the console, by level.
type Console = Arc<dyn Fn(&str, &str) + Send + Sync>;
/// Answers requests before the network is asked.
type Answer = Arc<dyn Fn(&Request) -> Option<Response> + Send + Sync>;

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
    /// Tells it from others with the same number.
    turn: u32,
    /// The request, to give it up.
    handle: Handle,
    /// What was asked for.
    request: Request,
    /// The start of the response.
    head: Option<Head>,
    /// What came of the body.
    body: Vec<u8>,
}

/// A web socket.
struct Socket {
    /// The connection.
    handle: Handle,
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
    pub jar: Arc<Mutex<Jar>>,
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
}

impl Loader {
    /// Makes a loader.
    pub fn new(settings: Settings) -> Loader {
        let client = Arc::new(Client::new(settings.config.clone()));
        Loader::with(settings, client, Arc::default())
    }

    /// Makes a loader that shares connections and cookies with others.
    fn with(settings: Settings, client: Arc<Client>, jar: Arc<Mutex<Jar>>) -> Loader {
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
        }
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
                    if let Some(cookie) = Cookie::parse(text, &socket.opening.url, false, context) {
                        lock(&self.jar).store(cookie, false);
                    }
                }
                match check_answer(&head, &socket.key, &socket.opening.protocols) {
                    Ok(protocol) => {
                        socket.is_open = true;
                        (vec![SocketEvent::Open(protocol)], false)
                    }
                    Err(why) => (fail(why), true),
                }
            }
            Event::Data(bytes) if socket.is_open => socket.read(&bytes),
            Event::Data(_) => (Vec::new(), false),
            Event::End => (fail("the server went away"), true),
            Event::Failed(error) => (fail(error.name()), true),
        };
        if is_over && let Some(socket) = sockets.remove(&ticket) {
            socket.handle.cancel();
        }
        events
    }

    /// Returns a request with what the browser adds to all of them.
    fn dress(&self, method: &str, url: Url, mut headers: Headers) -> net::Request {
        for (name, value) in &self.settings.headers {
            headers.set(name, value.as_str());
        }
        headers.set_default("User-Agent", self.settings.user_agent.as_str());
        headers.set_default("Accept-Language", self.settings.language.as_str());
        if url.has_credentials() {
            let part = |text: &str| url::percent_decode(text.as_bytes());
            let pair = [part(url.username()), part(url.password())].join(&b':');
            headers.set_default("Authorization", format!("Basic {}", to_base64(&pair)));
        }
        let mut sent = net::Request::new(method, url);
        sent.headers = headers;
        sent.proxy.clone_from(&self.settings.proxy);
        sent.insecure = self.settings.insecure;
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
        if transfer.request.in_pieces {
            let has_begun = transfer.head.is_some();
            let delivery = match event {
                Event::Head(head) => {
                    if transfer.request.sends_cookies {
                        self.keep_cookies(&transfer.request, &head);
                    }
                    let mut response = start_of(&transfer.request, &head, Vec::new());
                    response.is_partial = true;
                    transfer.head = Some(*head);
                    return Some(Delivery::Outcome(Ok(response)));
                }
                Event::Data(data) => return Some(Delivery::Piece(Piece::Data(data))),
                Event::Failed(error) if has_begun => {
                    Delivery::Piece(Piece::Failed(error.name().to_owned()))
                }
                Event::Failed(error) => Delivery::Outcome(Err(error.name().to_owned())),
                Event::End => Delivery::Piece(Piece::End),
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
                    transfer.body = data;
                } else {
                    transfer.body.extend_from_slice(&data);
                }
                if transfer.body.len() > MOST_BYTES {
                    transfer.handle.cancel();
                    transfers.remove(&ticket);
                    return fail("the response is too large");
                }
                None
            }
            Event::Failed(error) => {
                transfers.remove(&ticket);
                fail(error.name())
            }
            Event::End => {
                let transfer = transfers.remove(&ticket)?;
                let head = transfer.head?;
                let body = match decode_body(&head.headers, transfer.body, MOST_BYTES) {
                    Ok(body) => body,
                    Err(error) => return fail(error.name()),
                };
                let response = start_of(&transfer.request, &head, body);
                Some(Delivery::Outcome(Ok(response)))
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
                lock(&self.jar).store(cookie, false);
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

/// Returns the response to a request.
fn start_of(request: &Request, head: &Head, body: Vec<u8>) -> Response {
    let headers = head.headers.iter();
    let headers = headers.map(|(name, value)| (name.to_owned(), value.to_owned()));
    let url = request.url.clone();
    let mut response = Response::new(url, head.status, headers.collect(), body);
    response.status_text.clone_from(&head.reason);
    response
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
            let delivery = Delivery::Outcome(Ok(response));
            self.ready.borrow_mut().push_back((ticket, delivery));
            return;
        }
        if request.url.scheme() == "file" {
            let delivery = Delivery::Outcome(Loader::read_file(&request));
            self.ready.borrow_mut().push_back((ticket, delivery));
            return;
        }
        let mut headers = Headers::default();
        for (name, value) in &request.headers {
            headers.push(name.as_str(), value.as_str());
        }
        if !request.in_pieces {
            headers.set_default("Accept-Encoding", ACCEPT_ENCODING);
        }
        if request.sends_cookies {
            let context = Loader::context(&request);
            let cookies = lock(&self.jar).header(&request.url, false, context);
            if !cookies.is_empty() {
                headers.push("Cookie", cookies);
            }
        }
        let mut sent = self.dress(&request.method, request.url.clone(), headers);
        if let Some(body) = &request.body {
            sent.body = body.as_slice().into();
        }
        let turn = self.turns.get() + 1;
        self.turns.set(turn);
        let sender = self.sender.clone();
        let handle = self.client.start(sent, move |event| {
            let _ = sender.send(News::Net(ticket, turn, event));
        });
        let transfer = Transfer {
            turn,
            handle,
            request,
            head: None,
            body: Vec::new(),
        };
        let old = self.transfers.borrow_mut().insert(ticket, transfer);
        if let Some(old) = old {
            old.handle.cancel();
        }
    }

    fn open_socket(&self, ticket: u32, opening: Opening) {
        let mut key = [0; 16];
        random::fill(&mut key);
        let key = to_base64(&key);
        let mut headers = opening_headers(&key, &opening.origin, &opening.protocols);
        let page = Url::parse(&opening.origin, None);
        let context = SiteContext::new(page.as_ref(), &opening.url, false);
        let cookies = lock(&self.jar).header(&opening.url, false, context);
        if !cookies.is_empty() {
            headers.push("Cookie", cookies);
        }
        let mut sent = self.dress("GET", opening.url.clone(), headers);
        sent.upgrade = true;
        let sender = self.sender.clone();
        let handle = self.client.start(sent, move |event| {
            let _ = sender.send(News::Socket(ticket, event));
        });
        let socket = Socket {
            handle,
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
        if let Some(transfer) = self.transfers.borrow_mut().remove(&ticket) {
            transfer.handle.cancel();
        }
        self.ready
            .borrow_mut()
            .retain(|(known, _)| *known != ticket);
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
                Ok(News::Wake) => return None,
                Ok(news) => self.take(news),
                Err(_) => return Some(Err("the network is gone".to_owned())),
            }
        }
    }

    fn cookies(&self, url: &Url) -> String {
        lock(&self.jar).header(url, true, SiteContext::Same)
    }

    fn set_cookie(&self, url: &Url, text: &str) {
        if let Some(cookie) = Cookie::parse(text, url, true, SiteContext::Same) {
            lock(&self.jar).store(cookie, true);
        }
    }

    fn ask(&self, _: web::dialog::Question, _: &str, _: &str) -> Option<String> {
        None
    }

    fn user_agent(&self) -> String {
        self.settings.user_agent.clone()
    }

    fn spawn(&self, start: web::worker::Start) {
        let settings = self.settings.clone();
        let (client, jar) = (Arc::clone(&self.client), Arc::clone(&self.jar));
        let made = std::thread::Builder::new()
            .name("worker".to_owned())
            .stack_size(STACK_SIZE)
            .spawn(move || crate::run_worker(Loader::with(settings, client, jar), start));
        if let Err(error) = made {
            self.console("error", &format!("Failed to start a worker: {error}"));
        }
    }

    fn waker(&self) -> web::shared::Waker {
        let sender = self.sender.clone();
        Box::new(move || {
            let _ = sender.send(News::Wake);
        })
    }
}
