//! How clients reach the driver: HTTP for classic WebDriver, web sockets for
//! WebDriver BiDi, and what the browser itself answers.

use crate::capabilities::{Wishes, choose};
use crate::classic;
use crate::failure::{Answer, Failure, fail, invalid};
use crate::schema;
use crate::session::{Session, Start};
use crate::state::DEFAULT_USER;
use devtools::browser::Browser;
use devtools::message::Sink;
use devtools::server::{Closer, Socket, header, is_local, read_head, respond, serve_request};
use json::{Json, object};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use web::shared::lock;

/// The longest body of a request.
const MOST_BODY: usize = 256 * 1024 * 1024;
/// The type of JSON as ChromeDriver names it.
const JSON: &str = "application/json; charset=utf-8";

/// Makes a browser from flags of Chrome.
pub type Maker = Box<dyn Fn(&[String]) -> Result<Arc<Browser>, String> + Send + Sync>;

/// What a driver allows.
pub struct Rules {
    /// The browser all clients share, which also speaks its own protocol. Without
    /// one every session has its own.
    pub shared: Option<Arc<Browser>>,
    /// Whether clients of the shared browser only speak WebDriver BiDi to it, not
    /// to browsers of their own.
    pub is_browser: bool,
    /// Makes the browsers of sessions.
    pub make: Maker,
    /// Whether clients may end the program.
    pub can_end: bool,
    /// What paths begin with.
    pub base: String,
    /// The addresses clients may come from besides this machine.
    pub addresses: Vec<IpAddr>,
    /// Whether clients may come from anywhere.
    pub is_open: bool,
    /// What clients must send as a bearer token.
    pub token: Option<String>,
    /// How many sessions there may be.
    pub most_sessions: usize,
}

impl Rules {
    /// Returns the rules for a driver only this machine can reach.
    pub fn new(make: Maker) -> Rules {
        Rules {
            shared: None,
            is_browser: false,
            make,
            can_end: false,
            base: String::new(),
            addresses: Vec::new(),
            is_open: false,
            token: None,
            most_sessions: 128,
        }
    }
}

/// A driver.
pub struct Server {
    /// What it allows.
    rules: Rules,
    /// The sessions.
    sessions: Mutex<Vec<Arc<Session>>>,
    /// The number of the last connection for WebDriver BiDi.
    last: AtomicU32,
}

/// Returns the content of a request, the rest of which is read.
fn read_body(stream: &mut TcpStream, head: &str, rest: &mut Vec<u8>) -> Option<Vec<u8>> {
    if header(head, "expect").is_some_and(|value| value.eq_ignore_ascii_case("100-continue")) {
        stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").ok()?;
    }
    let mut part = [0; 64 * 1024];
    let mut more = |rest: &mut Vec<u8>| {
        let count = stream.read(&mut part).ok().filter(|count| *count > 0)?;
        rest.extend_from_slice(&part[..count]);
        (rest.len() <= MOST_BODY).then_some(())
    };
    let is_chunked = header(head, "transfer-encoding")
        .is_some_and(|value| value.eq_ignore_ascii_case("chunked"));
    if !is_chunked {
        let length = header(head, "content-length").and_then(|text| text.parse().ok());
        let length: usize = length.unwrap_or(0);
        while rest.len() < length {
            more(rest)?;
        }
        let after = rest.split_off(length);
        return Some(std::mem::replace(rest, after));
    }
    let mut body = Vec::new();
    loop {
        let Some(end) = rest.windows(2).position(|two| two == b"\r\n") else {
            more(rest)?;
            continue;
        };
        let size = std::str::from_utf8(&rest[..end]).ok()?;
        let size = usize::from_str_radix(size.split(';').next()?.trim(), 16).ok()?;
        if size > MOST_BODY {
            return None;
        }
        while rest.len() < end + 2 + size + 2 {
            more(rest)?;
        }
        body.extend_from_slice(&rest[end + 2..end + 2 + size]);
        rest.drain(..end + 2 + size + 2);
        if size == 0 {
            return Some(body);
        }
    }
}

/// Writes the answer to a command of classic WebDriver.
fn write_answer(stream: &mut TcpStream, answer: Answer) {
    let (status, value) = match answer {
        Ok(value) => (200, value),
        Err(failure) => {
            let mut value = object! {
                "error": failure.code, "message": failure.message.clone(), "stacktrace": "",
            };
            if !failure.data.is_null() {
                value.set("data", failure.data.clone());
            }
            (failure.status(), value)
        }
    };
    let word = match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        _ => "Internal Server Error",
    };
    let body = object! { "value": value }.to_string();
    respond(stream, &format!("{status} {word}"), JSON, &body);
}

/// Writes the answer to a command of WebDriver BiDi.
fn show_answer(id: &Json, channel: &Json, answer: Answer) -> String {
    let mut message = match answer {
        Ok(result) => object! { "type": "success", "id": id.clone(), "result": result },
        Err(failure) => object! {
            "type": "error",
            "id": id.clone(),
            "error": failure.code,
            "message": failure.message,
            "stacktrace": "",
        },
    };
    if !channel.is_null() {
        message.set("goog:channel", channel.clone());
    }
    message.to_string()
}

/// A connection for WebDriver BiDi.
struct Talk {
    /// Its number.
    number: u32,
    /// Where messages for the client go.
    sink: Sink,
    /// Ends the connection.
    close: Closer,
    /// The session, once there is one.
    session: Mutex<Option<Arc<Session>>>,
}

impl Server {
    /// Makes a driver.
    pub fn new(rules: Rules) -> Arc<Server> {
        Arc::new(Server {
            rules,
            sessions: Mutex::default(),
            last: AtomicU32::new(0),
        })
    }

    /// Takes clients until the program ends.
    pub fn listen(self: &Arc<Self>, listener: &TcpListener) {
        for stream in listener.incoming().flatten() {
            let own = Arc::clone(self);
            let thread = std::thread::Builder::new().name("client".to_owned());
            let _ = thread.spawn(move || own.serve(stream));
        }
    }

    /// Reports whether a client may ask.
    fn is_allowed(&self, stream: &TcpStream, head: &str) -> bool {
        let address = stream.peer_addr().map(|address| address.ip());
        let Ok(address) = address.map(|address| address.to_canonical()) else {
            return false;
        };
        if let Some(token) = &self.rules.token {
            let given = header(head, "authorization").and_then(|text| text.strip_prefix("Bearer "));
            let path = head.split_ascii_whitespace().nth(1).unwrap_or("");
            let query = path.split_once("token=").map(|(_, rest)| rest);
            let query = query.map(|rest| rest.split('&').next().unwrap_or(""));
            let is_same = |given: &str| {
                let pairs = given.bytes().zip(token.bytes());
                given.len() == token.len()
                    && pairs.fold(0, |sum, (one, two)| sum | (one ^ two)) == 0
            };
            return given.or(query).is_some_and(is_same);
        }
        let is_near =
            address.is_loopback() && is_local(header(head, "host").unwrap_or("localhost"));
        self.rules.is_open || is_near || self.rules.addresses.contains(&address)
    }

    /// Answers one client.
    fn serve(self: &Arc<Self>, mut stream: TcpStream) {
        let _ = stream.set_nodelay(true);
        let mut pending = Vec::new();
        while let Some((head, mut rest)) = read_head(&mut stream, pending) {
            if !self.is_allowed(&stream, &head) {
                return respond(&mut stream, "403 Forbidden", JSON, "");
            }
            let mut words = head.split_ascii_whitespace();
            let (method, path) = (words.next().unwrap_or(""), words.next().unwrap_or("/"));
            let path = path.split('?').next().unwrap_or("/");
            let own = path.strip_prefix(self.rules.base.trim_end_matches('/'));
            let parts: Vec<&str> = own
                .unwrap_or("")
                .split('/')
                .filter(|part| !part.is_empty())
                .collect();
            let is_socket = header(&head, "sec-websocket-key").is_some();
            let is_ours = matches!(
                parts.first(),
                Some(&("session" | "sessions" | "status" | "shutdown"))
            );
            if let Some(shared) = self.rules.shared.as_ref().filter(|_| !is_ours) {
                pending = match serve_request(shared, stream, &head, rest) {
                    Some((same, rest)) => {
                        stream = same;
                        rest
                    }
                    None => return,
                };
                continue;
            }
            if is_socket {
                return self.serve_socket(stream, &head, &parts, &rest);
            }
            let Some(body) = read_body(&mut stream, &head, &mut rest) else {
                return;
            };
            pending = rest;
            let host = header(&head, "host").unwrap_or("127.0.0.1");
            let names: Vec<String> = parts.iter().map(|part| decode(part)).collect();
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            let answer = self.answer(method, &names, &body, host);
            write_answer(&mut stream, answer);
            if self.rules.can_end && names == ["shutdown"] {
                self.end_all();
                std::process::exit(0);
            }
            let connection = header(&head, "connection").unwrap_or("");
            if connection.eq_ignore_ascii_case("close") {
                return;
            }
        }
    }

    /// Ends all sessions.
    pub fn end_all(&self) {
        let all = std::mem::take(&mut *lock(&self.sessions));
        all.iter().for_each(|session| session.end());
    }

    /// Returns the session with a name.
    fn session(&self, id: &str) -> Result<Arc<Session>, Failure> {
        let sessions = lock(&self.sessions);
        let found = sessions.iter().find(|session| session.id == id);
        match found.filter(|session| !session.is_over()) {
            Some(session) => Ok(Arc::clone(session)),
            None => fail("invalid session id", format!("session {id} is not there")),
        }
    }

    /// Forgets sessions that are over.
    fn sweep(&self) {
        lock(&self.sessions).retain(|session| !session.is_over());
    }

    /// Runs a command of classic WebDriver.
    fn answer(&self, method: &str, path: &[&str], body: &[u8], host: &str) -> Answer {
        let read = || {
            let text = String::from_utf8_lossy(body);
            match Json::parse(&text) {
                Ok(params @ Json::Object(_)) => Ok(params),
                _ => invalid("missing command parameters"),
            }
        };
        match (method, path) {
            ("GET", ["status"]) => Ok(object! {
                "ready": true,
                "message": "sensus ready for new sessions.",
                "build": object! { "version": devtools::browser::VERSION },
                "os": object! { "arch": std::env::consts::ARCH, "name": std::env::consts::OS },
            }),
            ("GET", ["sessions"]) => {
                let sessions = lock(&self.sessions);
                let shown = sessions.iter().map(|session| {
                    let agent = session.browser.user_agent();
                    object! { "id": session.id.clone(), "capabilities": session.wishes.show(&agent) }
                });
                Ok(Json::Array(shown.collect()))
            }
            ("GET" | "POST", ["shutdown"]) if self.rules.can_end => Ok(Json::Null),
            ("POST", ["session"]) => {
                let params = read()?;
                let members = choose(&params)?;
                let wishes = Wishes::read(&members);
                let has_socket = wishes.wants_socket;
                let session = self.begin(wishes, has_socket)?;
                let agent = session.browser.user_agent();
                let mut shown = session.wishes.show(&agent);
                for (name, value) in members {
                    if name.contains(':') && shown.get(&name).is_null() {
                        shown.set(&name, value);
                    }
                }
                if let Some(port) = expose(&session) {
                    let address = format!("localhost:{port}");
                    shown.set("goog:chromeOptions", object! { "debuggerAddress": address });
                }
                if has_socket {
                    let base = self.rules.base.trim_end_matches('/');
                    let address = format!("ws://{host}{base}/session/{}", session.id);
                    shown.set("webSocketUrl", address);
                }
                Ok(object! { "sessionId": session.id.clone(), "capabilities": shown })
            }
            (_, ["session"]) => fail("unknown method", format!("unknown method: {method}")),
            (_, ["session", id, rest @ ..]) => {
                let (name, names) = classic::find_command(method, rest)?;
                let session = self.session(id)?;
                let params = if method == "POST" {
                    read()?
                } else {
                    object! {}
                };
                let answer = classic::run(&session, name, names, &params);
                if session.is_over() {
                    self.sweep();
                }
                answer
            }
            _ => fail(
                "unknown command",
                format!("unknown command: {}", path.join("/")),
            ),
        }
    }

    /// Begins a session with a window.
    fn begin(&self, wishes: Wishes, speaks_bidi: bool) -> Result<Arc<Session>, Failure> {
        self.sweep();
        if lock(&self.sessions).len() >= self.rules.most_sessions {
            return fail("session not created", "there are too many sessions");
        }
        let shared = self.rules.shared.as_ref().filter(|_| self.rules.is_browser);
        let browser = match shared {
            Some(shared) => Arc::clone(shared),
            None => {
                (self.rules.make)(&wishes.flags).or_else(|why| fail("session not created", why))?
            }
        };
        let session = Session::start(Start {
            browser,
            owns_browser: shared.is_none(),
            wishes,
            speaks_bidi,
        });
        if shared.is_none() {
            let window = session.open(true, DEFAULT_USER, false);
            let window = window.or_else(|failure| {
                session.end();
                fail("session not created", failure.message)
            })?;
            let mut place = lock(&session.place);
            place.frame.clone_from(&window);
            place.window = window;
            place.timeouts = session.wishes.timeouts;
        }
        lock(&self.sessions).push(Arc::clone(&session));
        Ok(session)
    }

    /// Talks WebDriver BiDi with a client.
    fn serve_socket(
        self: &Arc<Self>,
        mut stream: TcpStream,
        head: &str,
        path: &[&str],
        rest: &[u8],
    ) {
        let session = match path {
            ["session"] => None,
            ["session", id] => match self.session(id) {
                Ok(session) if session.speaks_bidi => Some(session),
                _ => return respond(&mut stream, "404 Not Found", JSON, ""),
            },
            _ => return respond(&mut stream, "404 Not Found", JSON, ""),
        };
        let is_direct = session.is_none();
        let Some(mut socket) = Socket::accept(stream, head) else {
            return;
        };
        let talk = Talk {
            number: self.last.fetch_add(1, Ordering::Relaxed) + 1,
            sink: socket.sink(),
            close: socket.closer(),
            session: Mutex::default(),
        };
        if let Some(session) = session {
            talk.join(session);
        }
        socket.read(rest, |text| self.take(&talk, text));
        let session = lock(&talk.session).take();
        if let Some(session) = session {
            session.state().drop_outlet(talk.number);
            if is_direct {
                session.end();
                self.sweep();
            }
        }
        socket.close();
    }

    /// Takes a message of a client that speaks WebDriver BiDi.
    fn take(&self, talk: &Talk, text: &str) {
        let refuse = |id: &Json, why: &str| {
            (talk.sink)(show_answer(id, &Json::Null, invalid(why)));
        };
        let Ok(message @ Json::Object(_)) = Json::parse(text) else {
            return refuse(&Json::Null, "Cannot parse data as JSON object");
        };
        let id = message.get("id").clone();
        let is_number = |number: f64| number.fract() == 0.0 && number >= 0.0;
        if !id.as_f64().is_some_and(is_number) {
            return refuse(
                &Json::Null,
                "Expected unsigned integer but got something else",
            );
        }
        let Some(method) = message.get("method").as_str() else {
            return refuse(&id, "Expected string method");
        };
        let params = message.get("params");
        if !matches!(params, Json::Object(_)) {
            return refuse(&id, "Expected object params");
        }
        let channel = match message.get("goog:channel") {
            Json::String(text) if text.is_empty() => Json::Null,
            channel => channel.clone(),
        };
        let session = lock(&talk.session).clone();
        let session = session.filter(|session| !session.is_over());
        let reply = {
            let (sink, channel) = (Arc::clone(&talk.sink), channel.clone());
            Box::new(move |answer| sink(show_answer(&id, &channel, answer)))
        };
        let Some(session) = session else {
            return reply(self.answer_alone(talk, method, params));
        };
        session.run(talk.number, method, params, &channel, reply);
        if method == "session.end" {
            session.end();
            self.sweep();
        }
    }

    /// Runs a command of a client that has no session yet.
    fn answer_alone(&self, talk: &Talk, method: &str, params: &Json) -> Answer {
        match method {
            "session.status" => Ok(object! { "ready": true, "message": "" }),
            "session.new" => {
                schema::verify(method, params)?;
                let wishes = Wishes::read(&choose(params)?);
                let session = self.begin(wishes, true)?;
                let agent = session.browser.user_agent();
                let mut shown = session.wishes.show(&agent);
                shown.set("webSocketUrl", "");
                let id = session.id.clone();
                talk.join(session);
                Ok(object! { "sessionId": id, "capabilities": shown })
            }
            _ if schema::has(method) => fail("invalid session id", "there is no session"),
            _ => fail("unknown command", format!("Unknown command '{method}'.")),
        }
    }
}

impl Talk {
    /// Lets the connection belong to a session.
    fn join(&self, session: Arc<Session>) {
        let mut state = session.state();
        state.closers.push((self.number, Arc::clone(&self.close)));
        state.outlets.push((self.number, Arc::clone(&self.sink)));
        drop(state);
        *lock(&self.session) = Some(session);
    }
}

/// Returns a part of a path without its escapes.
fn decode(part: &str) -> String {
    String::from_utf8_lossy(&url::percent_decode(part.as_bytes())).into_owned()
}

/// Lets clients reach the browser of a session with its own protocol. Returns
/// the port.
fn expose(session: &Session) -> Option<u16> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).ok()?;
    let port = listener.local_addr().ok()?.port();
    let browser = Arc::clone(&session.browser);
    let thread = std::thread::Builder::new().name("devtools".to_owned());
    thread
        .spawn(move || devtools::server::listen(&browser, &listener))
        .ok()?;
    lock(&session.place).port = Some(port);
    Some(port)
}
