//! The HTTP service: several jobs at a time for programs that ask.

use crate::worker::{self, Worker};
use crate::wrap;
use ipc::Store;
use job::{Done, Failure, Job, Output, Wrap};
use json::{Json, object};
use net::{Client, Config, Jar};
use std::borrow::Cow;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use web::shared::lock;

/// What `serve --help` prints.
const HELP: &str = "\
sensus serve [OPTIONS]

  --host IP                   the address to listen at (127.0.0.1); others need
                              a token
  --port N                    the port (9222)
  -j, --workers N             pages at the same time (all processors, up to 16)
  --connections N             clients at the same time (512)
  --timeout MS                the longest a job may take (30000)
  --token TEXT                what clients must send as a bearer token; better
                              set SENSUS_TOKEN or use --token-file
  --token-file FILE           read it from a file
  --allow-private-networks    let jobs ask hosts in private networks even if
                              there is a token
  --single-process            run pages in this process instead of sandboxed ones

POST or GET /v1/{markdown,html,text,links,metadata,tables,extract,evaluate,
screenshot,pdf,render} with a job as JSON; /health, /openapi.json
";
/// The size of the stack of a page.
const STACK_SIZE: usize = 16 * 1024 * 1024;
/// The longest head of a request.
const MOST_HEAD: usize = 64 * 1024;
/// The largest job.
const MOST_BODY: usize = 1024 * 1024;
/// How long clients may take to send something.
const IDLE: Duration = Duration::from_secs(10);
/// How long cookies of a session are kept.
const SESSION_LIFE: Duration = Duration::from_secs(15 * 60);
/// How many sessions there are.
const MOST_SESSIONS: usize = 64;

/// The outputs of the service, by path.
const PATHS: [(&str, Option<Output>); 12] = [
    ("render", None),
    ("markdown", Some(Output::Markdown)),
    ("html", Some(Output::Html)),
    ("text", Some(Output::Text)),
    ("links", Some(Output::Links)),
    ("metadata", Some(Output::Metadata)),
    ("tables", Some(Output::Tables)),
    ("extract", Some(Output::Fields)),
    ("evaluate", Some(Output::Data)),
    ("eval", Some(Output::Data)),
    ("screenshot", Some(Output::Screenshot)),
    ("pdf", Some(Output::Pdf)),
];

/// Cookies that are kept between jobs.
struct Session {
    /// The cookies.
    jar: Arc<Store<Jar>>,
    /// Whether a job uses them.
    is_busy: bool,
    /// When they were used last.
    used: Instant,
}

/// A connection to a client.
struct Peer {
    /// The connection.
    stream: TcpStream,
    /// What was read and not used yet.
    pending: Vec<u8>,
}

/// A request of a client.
struct Asked {
    /// The method.
    method: String,
    /// The path.
    path: String,
    /// What follows it.
    query: String,
    /// The headers.
    headers: Vec<(String, String)>,
    /// The body.
    body: Vec<u8>,
}

/// An answer to a client.
struct Reply {
    /// The status.
    status: u16,
    /// The type of the body.
    kind: Cow<'static, str>,
    /// The body.
    body: Vec<u8>,
    /// What people are told.
    notes: Vec<Cow<'static, str>>,
}

/// The service.
struct Service {
    /// The processes that wait for jobs, or nothing if jobs run in this one.
    workers: Option<Mutex<Vec<Worker>>>,
    /// The connections of all pages.
    client: Arc<Client>,
    /// What clients must know.
    token: Option<String>,
    /// Whether jobs may ask hosts in private networks and read files.
    is_open: bool,
    /// The longest a job may take.
    timeout: Duration,
    /// Cookies by name.
    sessions: Mutex<HashMap<String, Session>>,
    /// The number of the last request.
    last: AtomicU64,
    /// How many more jobs may run now.
    free: Mutex<usize>,
    /// Told when one of them is over.
    freed: Condvar,
}

/// The right to run a job.
struct Permit<'s>(&'s Service);

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        *lock(&self.0.free) += 1;
        self.0.freed.notify_one();
    }
}

impl Asked {
    /// Returns a header.
    fn header(&self, name: &str) -> Option<&str> {
        let mut headers = self.headers.iter();
        let found = headers.find(|(known, _)| known.eq_ignore_ascii_case(name));
        found.map(|(_, value)| value.as_str())
    }
}

/// Returns the text of a status.
fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Content Too Large",
        422 => "Unprocessable Content",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Internal Server Error",
    }
}

/// Returns the status for a failure.
fn status_of(failure: &Failure) -> u16 {
    match failure.code {
        "bad_request" | "bad_url" => 400,
        "blocked" => 403,
        "not_found" => 404,
        "busy" => 409,
        "no_such_element" | "script_error" => 422,
        "unsupported" => 501,
        "internal" | "io" => 500,
        "timeout" => 504,
        _ => 502,
    }
}

impl Peer {
    /// Reads more. Returns whether there was something.
    fn fill(&mut self) -> bool {
        let mut buffer = [0; 16 * 1024];
        match self.stream.read(&mut buffer) {
            Ok(count) if count > 0 => {
                self.pending.extend_from_slice(&buffer[..count]);
                true
            }
            _ => false,
        }
    }

    /// Reads the next request. Returns the status to refuse it with if it is
    /// broken, and nothing if there is none.
    fn read(&mut self) -> Option<Result<Asked, u16>> {
        let end = loop {
            let end = self.pending.windows(4).position(|part| part == b"\r\n\r\n");
            if let Some(end) = end {
                break end;
            }
            if self.pending.len() > MOST_HEAD {
                return Some(Err(413));
            }
            if !self.fill() {
                return None;
            }
        };
        let head = String::from_utf8_lossy(&self.pending[..end]).into_owned();
        self.pending.drain(..end + 4);
        let mut lines = head.split("\r\n");
        let mut first = lines.next()?.split(' ');
        let (method, target) = (first.next()?.to_owned(), first.next().unwrap_or("/"));
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let headers = lines.filter_map(|line| {
            let (name, value) = line.split_once(':')?;
            Some((name.to_owned(), value.trim().to_owned()))
        });
        let mut asked = Asked {
            method,
            path: path.to_owned(),
            query: query.to_owned(),
            headers: headers.collect(),
            body: Vec::new(),
        };
        if asked.header("transfer-encoding").is_some() {
            return Some(Err(501));
        }
        let length = asked
            .header("content-length")
            .map_or(Ok(0), str::parse::<usize>);
        let Ok(length) = length else {
            return Some(Err(400));
        };
        if length > MOST_BODY {
            return Some(Err(413));
        }
        if asked.header("expect").is_some() && length > self.pending.len() {
            self.stream
                .write_all(b"HTTP/1.1 100 Continue\r\n\r\n")
                .ok()?;
        }
        while self.pending.len() < length {
            if !self.fill() {
                return None;
            }
        }
        let rest = self.pending.split_off(length);
        asked.body = std::mem::replace(&mut self.pending, rest);
        Some(Ok(asked))
    }

    /// Writes an answer. Returns whether that worked.
    fn write(&mut self, reply: &Reply, number: u64, is_last: bool) -> bool {
        let notes = match reply.notes.is_empty() {
            true => String::new(),
            false => format!("X-Sensus-Note: {}\r\n", reply.notes.join(", ")),
        };
        let head = format!(
            "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\n\
             X-Content-Type-Options: nosniff\r\nCache-Control: no-store\r\n\
             X-Request-Id: {number}\r\nContent-Security-Policy: sandbox; default-src 'none'\r\n\
             {notes}Connection: {}\r\n\r\n",
            reply.status,
            reason(reply.status),
            reply.kind,
            reply.body.len(),
            if is_last { "close" } else { "keep-alive" },
        );
        let mut all = head.into_bytes();
        all.extend_from_slice(&reply.body);
        self.stream.write_all(&all).is_ok()
    }
}

impl Reply {
    /// Makes an answer of JSON.
    fn json(status: u16, json: &Json) -> Reply {
        Reply {
            status,
            kind: "application/json".into(),
            body: json.to_string().into_bytes(),
            notes: Vec::new(),
        }
    }

    /// Makes an answer about a failure.
    fn failure(failure: &Failure, number: u64) -> Reply {
        Reply::json(status_of(failure), &wrap::failure(failure, number))
    }
}

/// Reads a job from the query of an address: numbers, `true`, `false` and lists
/// as JSON, anything else as text.
fn read_query(query: &str) -> Json {
    let mut job = Json::Object(Vec::new());
    for (name, value) in url::parse_form(query.as_bytes()) {
        let texts = [
            "url",
            "html",
            "script",
            "seed",
            "selector",
            "paper",
            "margin",
            "page_ranges",
        ];
        let is_text = texts.contains(&name.as_str());
        let read = Json::parse(&value).ok().filter(|_| !is_text);
        job.set(&name, read.unwrap_or_else(|| value.into()));
    }
    job
}

/// Compares texts in a time that does not tell where they differ.
fn is_same(one: &str, other: &str) -> bool {
    let pairs = one.bytes().zip(other.bytes());
    one.len() == other.len() && pairs.fold(0, |sum, (a, b)| sum | (a ^ b)) == 0
}

/// Describes the service for programs.
fn describe() -> Json {
    let mut paths = Json::Object(Vec::new());
    for (name, _) in PATHS {
        let schema = object! { "schema": object! { "type": "object" } };
        let body = object! { "content": object! { "application/json": schema } };
        let answers = object! { "200": object! { "description": "The result." } };
        let post = object! { "requestBody": body, "responses": answers.clone() };
        let path = object! { "post": post, "get": object! { "responses": answers } };
        paths.set(&format!("/v1/{name}"), path);
    }
    object! {
        "openapi": "3.1.0",
        "info": object! { "title": "sensus", "version": env!("CARGO_PKG_VERSION") },
        "paths": paths,
    }
}

impl Service {
    /// Waits until another job may run.
    fn admit(&self) -> Result<Permit<'_>, Failure> {
        let wait = self
            .freed
            .wait_timeout_while(lock(&self.free), self.timeout, |free| *free == 0);
        let (mut free, _) = wait.unwrap_or_else(std::sync::PoisonError::into_inner);
        if *free == 0 {
            return Err(Failure::new("timeout", "too many other jobs run"));
        }
        *free -= 1;
        Ok(Permit(self))
    }

    /// Returns the cookies of a session and marks it as used.
    fn enter(&self, name: &str) -> Result<Arc<Store<Jar>>, Failure> {
        let mut sessions = lock(&self.sessions);
        sessions.retain(|_, own| own.is_busy || own.used.elapsed() < SESSION_LIFE);
        if !sessions.contains_key(name) && sessions.len() >= MOST_SESSIONS {
            let idle = sessions.iter().filter(|(_, own)| !own.is_busy);
            let oldest = idle
                .min_by_key(|(_, own)| own.used)
                .map(|(name, _)| name.clone());
            if let Some(oldest) = oldest {
                sessions.remove(&oldest);
            }
        }
        let own = sessions.entry(name.to_owned()).or_insert_with(|| Session {
            jar: Arc::default(),
            is_busy: false,
            used: Instant::now(),
        });
        if std::mem::replace(&mut own.is_busy, true) {
            return Err(Failure::new("busy", "another job uses the session"));
        }
        Ok(Arc::clone(&own.jar))
    }

    /// Lets others use a session.
    fn leave(&self, name: &str) {
        if let Some(own) = lock(&self.sessions).get_mut(name) {
            own.is_busy = false;
            own.used = Instant::now();
        }
    }

    /// Runs a job.
    fn work(&self, output: Option<Output>, asked: &Asked, number: u64) -> Result<Reply, Failure> {
        let json = match asked.method.as_str() {
            "GET" => read_query(&asked.query),
            _ => {
                let text = std::str::from_utf8(&asked.body).unwrap_or("");
                Json::parse(text)
                    .map_err(|error| Failure::new("bad_request", format!("no JSON: {error}")))?
            }
        };
        let (mut job, mut how) = Job::parse(output, &json)?;
        job.timeout = job.timeout.min(self.timeout);
        job.private = self.is_open;
        if !matches!(job.url.scheme(), "http" | "https" | "about" | "data") {
            return Err(Failure::new("blocked", "the service opens no files"));
        }
        let accepts = asked.header("accept").unwrap_or("");
        how.is_wrapped |= how.has_timings || accepts.trim() == "application/json";
        let jar = match &how.session {
            Some(name) => self.enter(name)?,
            None => Arc::default(),
        };
        let done = match &self.workers {
            Some(workers) => self.admit().and_then(|_permit| {
                let request = worker::Request {
                    output: output.map(|output| output.name().to_owned()),
                    job: json,
                    timeout: job.timeout,
                    is_private: job.private,
                    is_wrapped: how.is_wrapped,
                    number,
                    jar: std::mem::take(&mut *jar.lock()),
                };
                Service::delegate(workers, &request, &jar)
            }),
            None => self
                .admit()
                .and_then(|_permit| job.run(&self.client, &jar))
                .map(|done| Service::present(output, done, &how, number)),
        };
        if let Some(name) = &how.session {
            self.leave(name);
        }
        done
    }

    /// Lets another process run a job.
    fn delegate(
        workers: &Mutex<Vec<Worker>>,
        request: &worker::Request,
        jar: &Store<Jar>,
    ) -> Result<Reply, Failure> {
        let idle = lock(workers).pop();
        let mut worker = idle.map_or_else(|| Worker::start(false), Ok)?;
        let (after, done) = worker.run(request);
        *jar.lock() = after.unwrap_or_else(|| request.jar.clone());
        if worker.is_good() {
            lock(workers).push(worker);
        }
        let answer = done?;
        Ok(Reply {
            status: 200,
            kind: answer.kind.into(),
            body: answer.body.0,
            notes: answer.notes.into_iter().map(Cow::Owned).collect(),
        })
    }

    /// Makes an answer of what a job gave.
    fn present(output: Option<Output>, done: Done, how: &Wrap, number: u64) -> Reply {
        let notes = done.notes.iter().map(|note| Cow::Borrowed(*note)).collect();
        let (kind, body) = match how.is_wrapped {
            true => {
                let made = wrap::envelope(output, done, how, number);
                ("application/json", made.to_string().into_bytes())
            }
            false => wrap::plain(output, done),
        };
        Reply {
            status: 200,
            kind: kind.into(),
            body,
            notes,
        }
    }

    /// Answers a request.
    fn answer(&self, asked: &Asked, number: u64) -> Reply {
        let fail = |status: u16, code: &'static str, message: &str| Reply {
            status,
            ..Reply::failure(&Failure::new(code, message), number)
        };
        if asked.path == "/health" || asked.path == "/ready" {
            return Reply::json(200, &object! { "ok": true });
        }
        if let Some(token) = &self.token {
            let given = asked.header("authorization").unwrap_or("");
            let given = given.strip_prefix("Bearer ").unwrap_or("");
            if !is_same(given, token) {
                return fail(401, "unauthorized", "a bearer token is needed");
            }
        }
        match asked.path.as_str() {
            "/" => Reply::json(200, &object! { "name": "sensus", "docs": "/openapi.json" }),
            "/openapi.json" => Reply::json(200, &describe()),
            path => {
                let name = path.strip_prefix("/v1/").unwrap_or("");
                let Some((_, output)) = PATHS.iter().find(|(known, _)| *known == name) else {
                    return fail(404, "not_found", "there is no such path");
                };
                if !["GET", "POST"].contains(&asked.method.as_str()) {
                    return fail(405, "bad_request", "use GET or POST");
                }
                let done = self.work(*output, asked, number);
                done.unwrap_or_else(|failure| Reply::failure(&failure, number))
            }
        }
    }

    /// Answers all requests of a client.
    fn talk(&self, stream: TcpStream) {
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(IDLE));
        let _ = stream.set_write_timeout(Some(IDLE));
        let mut peer = Peer {
            stream,
            pending: Vec::new(),
        };
        while let Some(asked) = peer.read() {
            let number = self.last.fetch_add(1, Ordering::Relaxed) + 1;
            let asked = match asked {
                Ok(asked) => asked,
                Err(status) => {
                    let failure = Failure::new("bad_request", reason(status));
                    let reply = Reply {
                        status,
                        ..Reply::failure(&failure, number)
                    };
                    peer.write(&reply, number, true);
                    return;
                }
            };
            let wish = asked.header("connection").unwrap_or("");
            let is_last = wish.eq_ignore_ascii_case("close");
            let reply = self.answer(&asked, number);
            if !peer.write(&reply, number, is_last) || is_last {
                return;
            }
        }
    }
}

/// How the service is started.
struct Options {
    /// The address.
    at: SocketAddr,
    /// How many clients there may be.
    connections: usize,
    /// The service.
    service: Service,
}

/// Reads the options. Returns nothing if they were explained instead.
fn parse(words: &[String]) -> Result<Option<Options>, Failure> {
    let bad = |message: String| Failure::new("bad_request", message);
    let processors = std::thread::available_parallelism().map_or(4, usize::from);
    let (mut host, mut port) = (IpAddr::V4(Ipv4Addr::LOCALHOST), 9222);
    let (mut workers, mut connections) = (processors.min(16), 512);
    let mut timeout = Duration::from_secs(30);
    let mut token = std::env::var("SENSUS_TOKEN").ok();
    let mut allows_private = false;
    let mut is_apart = true;
    let mut words = words.iter();
    while let Some(word) = words.next() {
        let (name, given) = match word.split_once('=') {
            Some((name, value)) => (name, Some(value.to_owned())),
            None => (word.as_str(), None),
        };
        let mut value = || {
            let value = given.clone().or_else(|| words.next().cloned());
            value.ok_or_else(|| bad(format!("{name} needs a value")))
        };
        let number = |text: String| {
            let number = text.parse::<u64>();
            number.map_err(|_| bad(format!("{name} needs a number")))
        };
        match name {
            "-h" | "--help" => {
                print!("{HELP}");
                return Ok(None);
            }
            "--host" => {
                let text = value()?;
                host = text
                    .parse()
                    .map_err(|_| bad(format!("{text} is no address")))?;
            }
            "--port" => {
                let number = u16::try_from(number(value()?)?);
                port = number.map_err(|_| bad("there is no such port".to_owned()))?;
            }
            "-j" | "--workers" => workers = (number(value()?)? as usize).clamp(1, 256),
            "--connections" => connections = number(value()?)? as usize,
            "--timeout" | "--timeout-ms" => timeout = Duration::from_millis(number(value()?)?),
            "--token" => token = Some(value()?),
            "--token-file" => {
                let text = std::fs::read_to_string(value()?);
                token = Some(text.map_err(|error| Failure::io(&error))?.trim().to_owned());
            }
            "--allow-private-networks" => allows_private = true,
            "--single-process" => is_apart = false,
            _ => return Err(bad(format!("unknown option {name}"))),
        }
    }
    let token = token.filter(|token| !token.is_empty());
    if !host.is_loopback() && token.is_none() {
        return Err(bad(format!("listening at {host} needs a token")));
    }
    Ok(Some(Options {
        at: SocketAddr::new(host, port),
        connections,
        service: Service {
            workers: is_apart.then(Mutex::default),
            client: Arc::new(Client::new(Config::default())),
            is_open: token.is_none() || allows_private,
            token,
            timeout,
            sessions: Mutex::default(),
            last: AtomicU64::new(0),
            free: Mutex::new(workers),
            freed: Condvar::new(),
        },
    }))
}

/// Runs the service.
pub fn run(words: &[String]) -> ExitCode {
    let options = match parse(words) {
        Ok(Some(options)) => options,
        Ok(None) => return ExitCode::SUCCESS,
        Err(failure) => return crate::read::report(&failure),
    };
    let listener = match TcpListener::bind(options.at) {
        Ok(listener) => listener,
        Err(error) => return crate::read::report(&Failure::io(&error)),
    };
    let at = listener.local_addr().unwrap_or(options.at);
    eprintln!("sensus: listening at http://{at}");
    let service = Arc::new(options.service);
    if let Some(workers) = &service.workers {
        font::System::prepare();
        lock(workers).extend(Worker::start(false));
    }
    let count = Arc::new(AtomicUsize::new(0));
    for mut stream in listener.incoming().flatten() {
        if count.fetch_add(1, Ordering::Relaxed) >= options.connections {
            count.fetch_sub(1, Ordering::Relaxed);
            let head = "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\
                        Retry-After: 1\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(head.as_bytes());
            continue;
        }
        let (service, own) = (Arc::clone(&service), Arc::clone(&count));
        let thread = std::thread::Builder::new().stack_size(STACK_SIZE);
        let started = thread.spawn(move || {
            service.talk(stream);
            own.fetch_sub(1, Ordering::Relaxed);
        });
        if let Err(error) = started {
            count.fetch_sub(1, Ordering::Relaxed);
            eprintln!("sensus: {error}");
        }
    }
    ExitCode::SUCCESS
}
