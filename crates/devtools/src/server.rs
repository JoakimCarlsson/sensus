//! How clients reach the browser: web sockets, some HTTP and pipes.

use crate::browser::{Browser, VERSION};
use json::{Json, object};
use net::websocket::{Frame, Reader, accept_key};
use std::fs::File;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::fd::FromRawFd;
use std::sync::{Arc, Mutex};
use web::shared::lock;

/// The longest head of a request.
const MOST_HEAD: usize = 64 * 1024;

/// Takes clients until the program ends.
pub fn listen(browser: &Arc<Browser>, listener: &TcpListener) {
    for stream in listener.incoming().flatten() {
        let browser = Arc::clone(browser);
        let thread = std::thread::Builder::new().name("client".to_owned());
        let _ = thread.spawn(move || serve(&browser, stream));
    }
}

/// Reads the head of a request. Returns it and what came after it.
fn read_head(stream: &mut TcpStream) -> Option<(String, Vec<u8>)> {
    let mut bytes = Vec::new();
    let mut part = [0; 4096];
    loop {
        let count = stream.read(&mut part).ok().filter(|count| *count > 0)?;
        bytes.extend_from_slice(&part[..count]);
        let end = bytes.windows(4).position(|four| four == b"\r\n\r\n");
        if let Some(end) = end {
            let rest = bytes.split_off(end + 4);
            return Some((String::from_utf8(bytes).ok()?, rest));
        }
        if bytes.len() > MOST_HEAD {
            return None;
        }
    }
}

/// Returns the value of a header.
fn header<'h>(head: &'h str, name: &str) -> Option<&'h str> {
    let mut lines = head.lines().skip(1);
    lines.find_map(|line| {
        let (known, value) = line.split_once(':')?;
        known.eq_ignore_ascii_case(name).then(|| value.trim())
    })
}

/// Reports whether a request names this machine, not a name that leads here.
fn is_local(host: &str) -> bool {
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
    loop {
        let Some((head, rest)) = read_head(&mut stream) else {
            return;
        };
        pending.extend(rest);
        let mut words = head.split_ascii_whitespace();
        let (_, path) = (words.next(), words.next().unwrap_or("/").to_owned());
        let host = header(&head, "host").unwrap_or("").to_owned();
        if !is_local(&host) {
            respond(
                &mut stream,
                "500 Internal Server Error",
                "Host header is not allowed",
            );
            return;
        }
        if let Some(key) = header(&head, "sec-websocket-key") {
            if header(&head, "origin").is_some() {
                respond(&mut stream, "403 Forbidden", "Origins are not allowed");
                return;
            }
            let answer = format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
                 Sec-WebSocket-Accept: {}\r\n\r\n",
                accept_key(key)
            );
            if stream.write_all(answer.as_bytes()).is_ok() {
                talk(browser, stream, &path, &pending);
            }
            return;
        }
        let (status, body) = answer(browser, &path, &host);
        respond(&mut stream, status, &body);
        if header(&head, "connection").is_some_and(|value| value.eq_ignore_ascii_case("close")) {
            return;
        }
    }
}

/// Writes a response.
fn respond(stream: &mut TcpStream, status: &str, body: &str) {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json; charset=UTF-8\r\n\
         Content-Length: {}\r\n\r\n{body}",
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
            let made = browser.open(&address, None).unwrap_or_default();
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

/// Talks to a client over a web socket.
fn talk(browser: &Browser, mut stream: TcpStream, path: &str, pending: &[u8]) {
    let Ok(writer) = stream.try_clone() else {
        return;
    };
    let writer = Arc::new(Mutex::new(writer));
    let own = Arc::clone(&writer);
    let write = move |frame: &Frame| {
        let _ = lock(&own).write_all(&frame.write(None));
    };
    let reply = write.clone();
    let connection = browser.connect(Arc::new(move |text| write(&Frame::Text(text))));
    if let Some(target) = path.strip_prefix("/devtools/page/")
        && !browser.follow(connection, target)
    {
        browser.disconnect(connection);
        let _ = stream.shutdown(Shutdown::Both);
        return;
    }
    let mut reader = Reader::for_server();
    let mut part = vec![0; 256 * 1024];
    let mut frames = Vec::new();
    let mut is_open = reader.feed(pending, &mut frames).is_ok();
    while is_open {
        for frame in frames.drain(..) {
            match frame {
                Frame::Text(text) => browser.receive(connection, &text),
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
        is_open = match stream.read(&mut part) {
            Ok(0) | Err(_) => false,
            Ok(count) => reader.feed(&part[..count], &mut frames).is_ok(),
        };
    }
    browser.disconnect(connection);
    let _ = stream.shutdown(Shutdown::Both);
}

/// Talks to the program that started this one over its files 3 and 4 until it
/// closes them.
pub fn pipe(browser: &Browser) {
    let (mut input, output) = unsafe { (File::from_raw_fd(3), File::from_raw_fd(4)) };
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
