//! How clients reach the browser: web sockets, some HTTP and pipes.

use crate::browser::{Browser, VERSION};
use crate::message::Sink;
use json::{Json, object};
use net::websocket::{Frame, Reader, accept_key};
use std::fs::File;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use web::shared::lock;

/// The longest head of a request.
const MOST_HEAD: usize = 64 * 1024;

/// Takes clients until the browser ends.
pub fn listen(browser: &Arc<Browser>, listener: &TcpListener) {
    for stream in listener.incoming().flatten() {
        if browser.is_over() {
            return;
        }
        let browser = Arc::clone(browser);
        let thread = std::thread::Builder::new().name("client".to_owned());
        let _ = thread.spawn(move || serve(&browser, stream));
    }
}

/// Reads the head of a request. Returns it and what came after it.
pub fn read_head(stream: &mut TcpStream, mut bytes: Vec<u8>) -> Option<(String, Vec<u8>)> {
    let mut part = [0; 4096];
    loop {
        let end = bytes.windows(4).position(|four| four == b"\r\n\r\n");
        if let Some(end) = end {
            let rest = bytes.split_off(end + 4);
            return Some((String::from_utf8(bytes).ok()?, rest));
        }
        if bytes.len() > MOST_HEAD {
            return None;
        }
        let count = stream.read(&mut part).ok().filter(|count| *count > 0)?;
        bytes.extend_from_slice(&part[..count]);
    }
}

/// Returns the value of a header.
pub fn header<'h>(head: &'h str, name: &str) -> Option<&'h str> {
    let mut lines = head.lines().skip(1);
    lines.find_map(|line| {
        let (known, value) = line.split_once(':')?;
        known.eq_ignore_ascii_case(name).then(|| value.trim())
    })
}

/// Reports whether a request names this machine, not a name that leads here.
pub fn is_local(host: &str) -> bool {
    let name = match host.rsplit_once(':') {
        Some((name, port)) if port.bytes().all(|byte| byte.is_ascii_digit()) => name,
        _ => host,
    };
    let name = name.trim_matches(['[', ']']);
    name == "localhost" || name.parse::<std::net::IpAddr>().is_ok()
}

/// Answers one client.
fn serve(browser: &Arc<Browser>, mut stream: TcpStream) {
    let _ = stream.set_nodelay(true);
    let mut pending = Vec::new();
    while let Some((head, rest)) = read_head(&mut stream, pending) {
        pending = match serve_request(browser, stream, &head, rest) {
            Some((same, rest)) => {
                stream = same;
                rest
            }
            None => return,
        };
    }
}

/// Answers one request, whose head was read. Returns the connection and what
/// came after the request if it goes on.
pub fn serve_request(
    browser: &Arc<Browser>,
    mut stream: TcpStream,
    head: &str,
    rest: Vec<u8>,
) -> Option<(TcpStream, Vec<u8>)> {
    let path = head.split_ascii_whitespace().nth(1).unwrap_or("/");
    let host = header(head, "host").unwrap_or("");
    if !is_local(host) {
        let why = "Host header is not allowed";
        respond(&mut stream, "500 Internal Server Error", JSON, why);
        return None;
    }
    if header(head, "sec-websocket-key").is_some() {
        if header(head, "origin").is_some() {
            respond(
                &mut stream,
                "403 Forbidden",
                JSON,
                "Origins are not allowed",
            );
            return None;
        }
        if !["/devtools/browser", "/devtools/page/"]
            .iter()
            .any(|start| path.starts_with(start))
        {
            respond(&mut stream, "404 Not Found", JSON, "");
            return None;
        }
        talk(browser, Socket::accept(stream, head)?, path, &rest);
        return None;
    }
    let (status, body) = answer(browser, path, host);
    respond(&mut stream, status, JSON, &body);
    let connection = header(head, "connection").unwrap_or("");
    (!connection.eq_ignore_ascii_case("close")).then_some((stream, rest))
}

/// The type of JSON as Chrome names it.
const JSON: &str = "application/json; charset=UTF-8";

/// Writes a response with content of a type.
pub fn respond(stream: &mut TcpStream, status: &str, kind: &str, body: &str) {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\n\
         Cache-Control: no-cache\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
}

/// Returns what a path stands for.
fn answer(browser: &Browser, path: &str, host: &str) -> (&'static str, String) {
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    let describe = |target: &Json| {
        let id = target.get("targetId").as_str().unwrap_or("").to_owned();
        object! {
            "description": "",
            "devtoolsFrontendUrl": "",
            "id": id.clone(),
            "title": target.get("title").clone(),
            "type": "page",
            "url": target.get("url").clone(),
            "webSocketDebuggerUrl": format!("ws://{host}/devtools/page/{id}"),
        }
    };
    let body = match path.trim_end_matches('/') {
        "/json/version" => object! {
            "Browser": format!("HeadlessChrome/{VERSION}"),
            "Protocol-Version": "1.3",
            "User-Agent": browser.user_agent(),
            "V8-Version": "15.1",
            "WebKit-Version": "537.36",
            "webSocketDebuggerUrl": format!("ws://{host}/devtools/browser/{}", browser.id),
        },
        "/json" | "/json/list" => Json::Array(browser.list().iter().map(describe).collect()),
        "/json/new" => {
            let address = url::percent_decode(query.as_bytes());
            let address = String::from_utf8_lossy(&address).into_owned();
            let made = browser
                .open(&address, None, false, false)
                .unwrap_or_default();
            let targets = browser.list();
            let found = targets
                .iter()
                .find(|target| target.get("targetId").as_str() == Some(&made));
            found.map_or(Json::Null, describe)
        }
        _ => return ("404 Not Found", String::new()),
    };
    ("200 OK", body.to_string())
}

/// Ends a connection of a client.
pub type Closer = Arc<dyn Fn() + Send + Sync>;

/// A web socket of a client.
pub struct Socket {
    /// The connection.
    stream: TcpStream,
    /// The connection to write to.
    writer: Arc<Mutex<TcpStream>>,
}

impl Socket {
    /// Accepts a client that asks for a web socket.
    pub fn accept(mut stream: TcpStream, head: &str) -> Option<Socket> {
        let answer = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Accept: {}\r\n\r\n",
            accept_key(header(head, "sec-websocket-key")?)
        );
        stream.write_all(answer.as_bytes()).ok()?;
        let writer = Arc::new(Mutex::new(stream.try_clone().ok()?));
        Some(Socket { stream, writer })
    }

    /// Returns where messages for the client go.
    pub fn sink(&self) -> Sink {
        let writer = Arc::clone(&self.writer);
        Arc::new(move |text| {
            let _ = lock(&writer).write_all(&Frame::Text(text).write(None));
        })
    }

    /// Returns what ends the connection.
    pub fn closer(&self) -> Closer {
        let writer = Arc::clone(&self.writer);
        Arc::new(move || {
            let mut writer = lock(&writer);
            let _ = writer.write_all(&Frame::Close(None).write(None));
            let _ = writer.shutdown(Shutdown::Both);
        })
    }

    /// Ends the connection.
    pub fn close(&self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }

    /// Takes messages of the client until it leaves. `pending` came with the
    /// request.
    pub fn read(&mut self, pending: &[u8], take: impl Fn(&str)) {
        let reply = |frame: &Frame| {
            let _ = lock(&self.writer).write_all(&frame.write(None));
        };
        let mut reader = Reader::for_server();
        let mut part = vec![0; 256 * 1024];
        let mut frames = Vec::new();
        let mut is_open = reader.feed(pending, &mut frames).is_ok();
        while is_open {
            for frame in frames.drain(..) {
                match frame {
                    Frame::Text(text) => take(&text),
                    Frame::Ping(data) => reply(&Frame::Pong(data)),
                    Frame::Close(end) => {
                        reply(&Frame::Close(end));
                        is_open = false;
                    }
                    _ => {}
                }
            }
            if !is_open {
                break;
            }
            is_open = match self.stream.read(&mut part) {
                Ok(0) | Err(_) => false,
                Ok(count) => reader.feed(&part[..count], &mut frames).is_ok(),
            };
        }
    }
}

/// Talks to a client over a web socket.
fn talk(browser: &Browser, mut socket: Socket, path: &str, pending: &[u8]) {
    let connection = browser.connect(socket.sink());
    let target = path.strip_prefix("/devtools/page/");
    if target.is_none_or(|target| browser.follow(connection, target)) {
        socket.read(pending, |text| browser.receive(connection, text));
    }
    browser.disconnect(connection);
    socket.close();
}

/// Returns a file this program was started with, given its number.
#[cfg(unix)]
fn given(number: i32) -> File {
    unsafe { std::os::fd::FromRawFd::from_raw_fd(number) }
}

/// Returns a file this program was started with, given its number. The library
/// of C keeps those numbers on Windows, where the system does not know them.
#[cfg(windows)]
fn given(number: i32) -> File {
    unsafe extern "C" {
        fn _get_osfhandle(number: i32) -> isize;
    }
    unsafe { std::os::windows::io::FromRawHandle::from_raw_handle(_get_osfhandle(number) as _) }
}

/// Talks to the program that started this one over its files 3 and 4 until it
/// closes them.
pub fn pipe(browser: &Browser) {
    let (mut input, output) = (given(3), given(4));
    let output = Mutex::new(output);
    let connection = browser.connect(Arc::new(move |text: String| {
        let mut bytes = text.into_bytes();
        bytes.push(0);
        let _ = lock(&output).write_all(&bytes);
    }));
    let mut part = vec![0; 256 * 1024];
    let mut pending: Vec<u8> = Vec::new();
    while let Ok(count) = input.read(&mut part) {
        if count == 0 {
            break;
        }
        let mut rest = &part[..count];
        while let Some(end) = rest.iter().position(|byte| *byte == 0) {
            pending.extend_from_slice(&rest[..end]);
            browser.receive(connection, &String::from_utf8_lossy(&pending));
            pending.clear();
            rest = &rest[end + 1..];
        }
        pending.extend_from_slice(rest);
    }
    browser.disconnect(connection);
}
