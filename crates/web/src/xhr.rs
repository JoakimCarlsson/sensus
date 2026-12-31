//! `XMLHttpRequest`.

use crate::bind::{Class, NEW, both, call};
use crate::document::info;
use crate::event;
use crate::fetching::{Credentials, Mode, Outcome, Request, Response};
use crate::files::{Blob, fire_progress};
use crate::http::{
    clean_method, extract, is_forbidden, is_value, sorted, trim_value, visible_headers,
};
use crate::idl::Interface;
use crate::mime::{Mime, is_token_text};
use crate::object::data;
use crate::web::Web;
use dom::{Mode as Language, NodeRef};
use encoding::Encoding;
use gc::{Gc, Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::Realm;
use std::cell::{Cell, RefCell};
use std::time::Duration;

/// How far a request is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum State {
    /// Nothing was asked.
    Unsent,
    /// The address is known.
    Opened,
    /// The headers of the response are there.
    Headers,
    /// The body is coming.
    Loading,
    /// It is over.
    Done,
}

/// The data of an `XMLHttpRequest`.
struct XhrData {
    /// How far it is.
    state: Cell<State>,
    /// What is asked for.
    request: RefCell<Option<Request>>,
    /// Whether `send` was called.
    is_sent: Cell<bool>,
    /// Whether the page waits for the response.
    is_blocking: Cell<bool>,
    /// Whether cookies go to other origins.
    with_cookies: Cell<bool>,
    /// The milliseconds it may take, or 0.
    timeout: Cell<u32>,
    /// The timer for that.
    timer: Cell<u32>,
    /// The number of the request.
    ticket: Cell<u32>,
    /// Changes with each call of `open` and `abort`.
    turn: Cell<u32>,
    /// What came back.
    response: RefCell<Option<Response>>,
    /// The type programs say the response has.
    kind: RefCell<Option<String>>,
    /// What the response is turned into.
    wanted: RefCell<String>,
    /// The response as an object.
    object: Cell<Option<Value>>,
    /// The number of bytes that are sent.
    size: Cell<usize>,
    /// Whether somebody listened for how the sending goes.
    is_watched: Cell<bool>,
    /// The object that tells about it.
    upload: Obj,
}

unsafe impl Trace for XhrData {
    fn trace(&self, marker: &mut Marker) {
        self.object.trace(marker);
        self.upload.trace(marker);
    }
}

/// Returns the data of an `XMLHttpRequest`.
fn xhr(object: &Obj) -> &XhrData {
    data::<XhrData>(object).expect("the interface was checked")
}

impl XhrData {
    /// Returns the type of the response.
    fn mime(&self) -> Mime {
        let given = self.kind.borrow();
        let given = given.as_deref().and_then(Mime::parse);
        let response = self.response.borrow();
        let own = response.as_ref().and_then(Response::mime);
        given.or(own).unwrap_or_else(|| Mime {
            essence: "text/xml".to_owned(),
            parameters: Vec::new(),
        })
    }

    /// Returns the encoding of the response, if it says so.
    fn encoding(&self) -> Option<Encoding> {
        let own = self.response.borrow().as_ref().and_then(Response::mime);
        let given = self.kind.borrow();
        let given = given.as_deref().and_then(Mime::parse);
        let named = [given, own].into_iter().flatten();
        let mut named = named.filter_map(|kind| Some(kind.parameter("charset")?.to_owned()));
        named.next().and_then(|label| Encoding::for_label(&label))
    }

    /// Returns the response as text.
    fn text(&self) -> String {
        let response = self.response.borrow();
        let Some(response) = &*response else {
            return String::new();
        };
        let mut encoding = self.encoding();
        if encoding.is_none() && self.wanted.borrow().is_empty() && self.mime().is_xml() {
            encoding = declared_encoding(&response.body);
        }
        encoding::decode(&response.body, encoding.unwrap_or(Encoding::UTF_8))
    }

    /// Forgets the response.
    fn clear(&self) {
        self.response.borrow_mut().take();
        self.object.set(None);
    }
}

/// Returns the encoding an XML declaration names.
fn declared_encoding(bytes: &[u8]) -> Option<Encoding> {
    let start = String::from_utf8_lossy(&bytes[..bytes.len().min(200)]);
    let start = start.strip_prefix("<?xml")?;
    let start = &start[..start.find("?>")?];
    let value = start.split_once("encoding")?.1.trim_start();
    let value = value.strip_prefix('=')?.trim_start();
    let quote = value.chars().next().filter(|c| "\"'".contains(*c))?;
    Encoding::for_label(value[1..].split(quote).next()?)
}

/// Moves on and says so.
fn move_to(web: &Web, this: Obj, state: State) {
    xhr(&this).state.set(state);
    event::fire(web, this, "readystatechange", 0);
}

/// Tells about the end of a request that failed.
fn fail(web: &Web, this: Obj, kind: &str) {
    let own = xhr(&this);
    let turn = own.turn.get();
    own.is_sent.set(false);
    own.clear();
    move_to(web, this, State::Done);
    if own.turn.get() != turn {
        return;
    }
    if own.is_watched.get() {
        fire_progress(web, own.upload, kind, 0, None);
        fire_progress(web, own.upload, "loadend", 0, None);
        own.is_watched.set(false);
    }
    fire_progress(web, this, kind, 0, None);
    fire_progress(web, this, "loadend", 0, None);
}

/// Notes what is to be asked for.
fn open(web: &Web, this: Obj, args: &[Value]) -> Result {
    let method = web.string(args[0]);
    if !is_token_text(&method) {
        let message = format!("'{method}' is not a valid HTTP method.");
        return Err(web.fail_dom("SyntaxError", &message));
    }
    let Some(method) = clean_method(&method) else {
        let message = format!("'{method}' HTTP method is unsupported.");
        return Err(web.fail_dom("SecurityError", &message));
    };
    let text = web.string(args[1]);
    let document = web.document();
    let Some(mut url) = web.resolve_url(document, &text) else {
        return Err(web.fail_dom("SyntaxError", "Invalid URL"));
    };
    let is_blocking = args.len() > 2 && args[2] != Value::TRUE;
    for (at, part) in [(3, url::Part::Username), (4, url::Part::Password)] {
        if let Some(value) = args.get(at).and_then(|value| value.as_string()) {
            url.set(part, &value.to_string());
        }
    }
    let own = xhr(&this);
    if is_blocking && (own.timeout.get() != 0 || !own.wanted.borrow().is_empty()) {
        let message = "Synchronous requests must not set a timeout or response type.";
        return Err(web.fail_dom("InvalidAccessError", message));
    }
    web.stop_fetch(own.ticket.get());
    web.stop_timer(own.timer.get());
    own.turn.set(own.turn.get() + 1);
    let mut request = web.request(document, url, "");
    web.guard(&mut request, document, None);
    request.api = "XHR";
    request.initiator = "xmlhttprequest";
    request.method = method;
    request.mode = Mode::Cors;
    *own.request.borrow_mut() = Some(request);
    own.is_sent.set(false);
    own.is_blocking.set(is_blocking);
    own.clear();
    if own.state.get() != State::Opened {
        move_to(web, this, State::Opened);
    }
    Ok(Value::UNDEFINED)
}

/// Fails unless a request was opened and not sent.
fn check_open(web: &Web, own: &XhrData) -> Result<()> {
    if own.state.get() != State::Opened || own.is_sent.get() {
        let message = "The object's state must be OPENED.";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    Ok(())
}

/// Adds a header.
fn set_header(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = xhr(&this);
    check_open(web, own)?;
    let (name, value) = (web.string(args[0]), web.string(args[1]));
    let value = trim_value(&value);
    if !is_token_text(&name) || !is_value(value) {
        let message = "The name or value of the header is not valid.";
        return Err(web.fail_dom("SyntaxError", message));
    }
    if is_forbidden(&name, value) {
        return Ok(Value::UNDEFINED);
    }
    if let Some(request) = &mut *own.request.borrow_mut() {
        let mut known = request.headers.iter_mut();
        match known.find(|(known, _)| known.eq_ignore_ascii_case(&name)) {
            Some((_, old)) => {
                old.push_str(", ");
                old.push_str(value);
            }
            None => request.headers.push((name, value.to_owned())),
        }
    }
    Ok(Value::UNDEFINED)
}

/// Adds the body and its type to a request.
fn add_body(web: &Web, request: &mut Request, value: Value) -> Result<()> {
    if value.is_nullish() || ["GET", "HEAD"].contains(&&*request.method) {
        return Ok(());
    }
    let is_own = |(name, _): &&mut (String, String)| name.eq_ignore_ascii_case("content-type");
    let (body, kind, is_text) = match web.as_node(value) {
        Some(document) => {
            let is_xml = info(document).is_some_and(|info| info.is_xml.get());
            let text = if is_xml {
                crate::xml::write(web, document, true, false)?
            } else {
                html::inner_html(document, true)
            };
            let kind = if is_xml {
                "application/xml"
            } else {
                "text/html"
            };
            (
                text.into_bytes(),
                Some(format!("{kind};charset=UTF-8")),
                true,
            )
        }
        None => {
            let (body, kind) = extract(web, value);
            let is_form =
                kind.as_deref() == Some("application/x-www-form-urlencoded;charset=UTF-8");
            (body, kind, value.as_string().is_some() || is_form)
        }
    };
    request.body = Some(body);
    let given = request.headers.iter_mut().find(is_own);
    match (given, kind) {
        (Some((_, given)), _) if is_text => {
            if let Some(mut mime) = Mime::parse(given) {
                let mut parameters = mime.parameters.iter_mut();
                let charset = parameters.find(|(name, _)| name == "charset");
                if let Some((_, charset)) = charset
                    && !charset.eq_ignore_ascii_case("utf-8")
                {
                    "UTF-8".clone_into(charset);
                    *given = mime.to_string();
                }
            }
        }
        (None, Some(kind)) => request.headers.push(("Content-Type".to_owned(), kind)),
        _ => {}
    }
    Ok(())
}

/// Sends a request.
fn send(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = xhr(&this);
    check_open(web, own)?;
    let given = own.request.borrow().clone();
    let mut request = given.expect("the request was opened");
    let shared = web.bytes_of(args[0]).is_some_and(|(buffer, ..)| {
        buffer
            .data::<js::buffer::BufferData>()
            .is_some_and(|buffer| buffer.is_shared)
    });
    if shared {
        let message = "The body cannot be shared memory.";
        return Err(web.fail(js::vm::ErrorKind::Type, message));
    }
    add_body(web, &mut request, args[0])?;
    request.credentials = if own.with_cookies.get() {
        Credentials::Include
    } else {
        Credentials::SameOrigin
    };
    let size = request.body.as_ref().map_or(0, Vec::len);
    own.size.set(size);
    let has_listeners = crate::object::head(&own.upload)
        .and_then(|head| Some(!head.listeners()?.is_empty()))
        .unwrap_or(false);
    request.is_careful = has_listeners;
    own.is_watched.set(request.body.is_some() && has_listeners);
    own.is_sent.set(true);
    if own.is_blocking.get() {
        let outcome = web.fetch_now(request);
        return finish_blocking(web, this, outcome);
    }
    let turn = own.turn.get();
    fire_progress(web, this, "loadstart", 0, None);
    if own.is_watched.get() {
        fire_progress(web, own.upload, "loadstart", 0, Some(size));
    }
    if own.turn.get() != turn || !own.is_sent.get() {
        return Ok(Value::UNDEFINED);
    }
    let held = vec![this.erase(), web.realm().erase()];
    let ticket = web.fetch(request, held, move |web, held, outcome| {
        let this: Obj = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
        let realm: Gc<Realm> = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
        if xhr(&this).turn.get() == turn {
            web.in_realm(realm, || arrived(web, this, outcome));
        }
    });
    own.ticket.set(ticket);
    start_timer(web, this);
    Ok(Value::UNDEFINED)
}

/// Starts the timer for the longest time a request may take.
fn start_timer(web: &Web, this: Obj) {
    let own = xhr(&this);
    web.stop_timer(own.timer.replace(0));
    if own.timeout.get() == 0 || !own.is_sent.get() || own.state.get() == State::Done {
        return;
    }
    let turn = own.turn.get();
    let delay = Duration::from_millis(own.timeout.get().into());
    let held = vec![this.erase(), web.realm().erase()];
    let timer = web.queue_timer(delay, 0, held, move |web, held| {
        let this: Obj = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
        let realm: Gc<Realm> = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
        let own = xhr(&this);
        if own.turn.get() == turn && own.is_sent.get() && own.state.get() != State::Done {
            web.stop_fetch(own.ticket.get());
            web.in_realm(realm, || fail(web, this, "timeout"));
        }
    });
    own.timer.set(timer);
}

/// Keeps what a server returned.
fn keep(own: &XhrData, mut found: Response) {
    found.headers = visible_headers(&found, own.with_cookies.get());
    *own.response.borrow_mut() = Some(found);
}

/// Ends a request the page waited for.
fn finish_blocking(web: &Web, this: Obj, outcome: Outcome) -> Result {
    let own = xhr(&this);
    own.is_sent.set(false);
    match outcome {
        Ok(found) => {
            keep(own, found);
            let size = own.response.borrow().as_ref().map_or(0, |it| it.body.len());
            move_to(web, this, State::Done);
            fire_progress(web, this, "load", size, Some(size));
            fire_progress(web, this, "loadend", size, Some(size));
            Ok(Value::UNDEFINED)
        }
        Err(message) => {
            own.state.set(State::Done);
            let message = format!("Failed to load: {message}");
            Err(web.fail_dom("NetworkError", &message))
        }
    }
}

/// Tells about a response.
fn arrived(web: &Web, this: Obj, outcome: Outcome) {
    let own = xhr(&this);
    web.stop_timer(own.timer.replace(0));
    let turn = own.turn.get();
    let is_current = || own.turn.get() == turn;
    let Ok(found) = outcome else {
        return fail(web, this, "error");
    };
    if own.is_watched.replace(false) {
        let size = own.size.get();
        for kind in ["progress", "load", "loadend"] {
            fire_progress(web, own.upload, kind, size, Some(size));
        }
    }
    let size = found.body.len();
    let is_known =
        found.header("content-length").is_some() && found.header("content-encoding").is_none();
    let total = is_known.then_some(size);
    keep(own, found);
    move_to(web, this, State::Headers);
    if is_current() && size > 0 {
        move_to(web, this, State::Loading);
        if is_current() {
            fire_progress(web, this, "progress", size, total);
        }
    }
    if !is_current() {
        return;
    }
    own.is_sent.set(false);
    move_to(web, this, State::Done);
    if is_current() {
        fire_progress(web, this, "load", size, total);
    }
    if is_current() {
        fire_progress(web, this, "loadend", size, total);
    }
}

/// Stops a request.
fn abort(web: &Web, this: Obj, _: &[Value]) -> Result {
    let own = xhr(&this);
    web.stop_fetch(own.ticket.get());
    web.stop_timer(own.timer.replace(0));
    own.turn.set(own.turn.get() + 1);
    let turn = own.turn.get();
    let state = own.state.get();
    let is_running = own.is_sent.get() && state != State::Done;
    if is_running {
        fail(web, this, "abort");
    }
    if own.turn.get() == turn && own.state.get() == State::Done {
        own.state.set(State::Unsent);
        own.clear();
    }
    Ok(Value::UNDEFINED)
}

/// Makes the document of a response, if it is one.
fn read_document(web: &Web, own: &XhrData) -> Option<NodeRef> {
    let kind = own.mime();
    let is_html = kind.essence == "text/html";
    if (is_html && own.wanted.borrow().is_empty()) || !(is_html || kind.is_xml()) {
        return None;
    }
    let (url, body) = {
        let response = own.response.borrow();
        let response = response.as_ref()?;
        if response.body.is_empty() {
            return None;
        }
        (response.url.clone(), response.body.clone())
    };
    let encoding = own.encoding();
    if is_html {
        let encoding = encoding::sniff(&body, encoding, Encoding::UTF_8);
        let text = encoding::decode(&body, encoding);
        let document = web.new_document(Language::Html, url, &kind.essence);
        info(document)?.encoding.set(encoding.name());
        let mut parser = html::Parser::new(document, html::Options::default());
        parser.feed(&text);
        parser.finish();
        web.heap
            .pause(|| while !matches!(parser.run(&web.heap), html::Step::Done) {});
        web.silence_scripts(document);
        return Some(document);
    }
    let encoding = encoding.or_else(|| declared_encoding(&body));
    let encoding = encoding.unwrap_or(Encoding::UTF_8);
    let text = encoding::decode(&body, encoding);
    let document = web.new_document(Language::Xml, url, &kind.essence);
    let own = info(document)?;
    own.is_xml.set(true);
    own.encoding.set(encoding.name());
    let is_read = crate::xml::parse_document(web, document, &text);
    web.silence_scripts(document);
    is_read.then_some(document)
}

/// Returns the response as what was asked for.
fn get_response(web: &Web, this: Obj, _: &[Value]) -> Result {
    let own = xhr(&this);
    let wanted = own.wanted.borrow().clone();
    if ["", "text"].contains(&&*wanted) {
        let is_there = own.state.get() >= State::Loading;
        return Ok(web.text(&if is_there { own.text() } else { String::new() }));
    }
    if own.state.get() != State::Done {
        return Ok(Value::NULL);
    }
    if let Some(known) = own.object.get() {
        return Ok(known);
    }
    if own.response.borrow().is_none() {
        return Ok(Value::NULL);
    }
    let bytes = || {
        let response = own.response.borrow();
        response
            .as_ref()
            .map(|it| it.body.clone())
            .unwrap_or_default()
    };
    let made = match wanted.as_str() {
        "arraybuffer" => web.new_bytes(&bytes())?,
        "blob" => {
            let kind = own.mime().to_string();
            web.new_blob(Blob::new(bytes(), &kind)).into()
        }
        "document" => web.wrap_or_null(read_document(web, own)),
        _ => {
            let text = crate::coding::from_utf8(&bytes());
            web.parse_json(&text).unwrap_or_else(|_| {
                web.take_exception();
                Value::NULL
            })
        }
    };
    own.object.set(Some(made));
    Ok(made)
}

/// Fails because the response is not of the type a getter returns.
fn fail_kind(web: &Web, name: &str, wanted: &str) -> js::value::Thrown {
    let message = format!(
        "The value is only accessible if the object's 'responseType' is '' or '{name}' (was '{wanted}')."
    );
    web.fail_dom("InvalidStateError", &message)
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "XMLHttpRequest",
        &[
            call(NEW, |web, proto, _| {
                let upload = web.new_platform(Interface::named("XMLHttpRequestUpload"), ());
                let made = XhrData {
                    state: Cell::new(State::Unsent),
                    request: RefCell::default(),
                    is_sent: Cell::new(false),
                    is_blocking: Cell::new(false),
                    with_cookies: Cell::new(false),
                    timeout: Cell::new(0),
                    timer: Cell::new(0),
                    ticket: Cell::new(0),
                    turn: Cell::new(0),
                    response: RefCell::default(),
                    kind: RefCell::default(),
                    wanted: RefCell::default(),
                    object: Cell::new(None),
                    size: Cell::new(0),
                    is_watched: Cell::new(false),
                    upload,
                };
                let interface = Interface::named("XMLHttpRequest");
                Ok(web.new_platform_with(proto, interface, made).into())
            }),
            call("open", open),
            call("setRequestHeader", set_header),
            call("send", send),
            call("abort", abort),
            call("readyState", |_, this, _| {
                Ok((xhr(&this).state.get() as u32).into())
            }),
            call("upload", |_, this, _| Ok(xhr(&this).upload.into())),
            both(
                "timeout",
                |_, this, _| Ok(xhr(&this).timeout.get().into()),
                |web, this, args| {
                    let own = xhr(&this);
                    let in_window = web.scope().window.is_some();
                    if in_window && own.is_blocking.get() && own.state.get() != State::Unsent {
                        let message = "Timeouts cannot be set for synchronous requests.";
                        return Err(web.fail_dom("InvalidAccessError", message));
                    }
                    own.timeout.set(args[0].as_number().unwrap_or(0.0) as u32);
                    start_timer(web, this);
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "withCredentials",
                |_, this, _| Ok(xhr(&this).with_cookies.get().into()),
                |web, this, args| {
                    let own = xhr(&this);
                    if own.is_sent.get() || own.state.get() > State::Opened {
                        let message =
                            "The value may only be set if the object's state is UNSENT or OPENED.";
                        return Err(web.fail_dom("InvalidStateError", message));
                    }
                    own.with_cookies.set(args[0] == Value::TRUE);
                    Ok(Value::UNDEFINED)
                },
            ),
            call("responseURL", |web, this, _| {
                let response = xhr(&this).response.borrow();
                let url = response
                    .as_ref()
                    .map(|it| it.url.without_fragment().to_string());
                Ok(web.text(&url.unwrap_or_default()))
            }),
            call("status", |_, this, _| {
                let response = xhr(&this).response.borrow();
                Ok(response
                    .as_ref()
                    .map_or(0, |it| u32::from(it.status))
                    .into())
            }),
            call("statusText", |web, this, _| {
                let response = xhr(&this).response.borrow();
                Ok(web.text(response.as_ref().map_or("", |it| &it.status_text)))
            }),
            call("getResponseHeader", |web, this, args| {
                let name = web.string(args[0]);
                let response = xhr(&this).response.borrow();
                let found = response
                    .as_ref()
                    .and_then(|it| crate::http::joined(&it.headers, &name));
                Ok(web.optional(found.as_deref()))
            }),
            call("getAllResponseHeaders", |web, this, _| {
                let response = xhr(&this).response.borrow();
                let mut list = response
                    .as_ref()
                    .map(|it| sorted(&it.headers))
                    .unwrap_or_default();
                list.sort_by_key(|(name, _)| name.to_ascii_uppercase());
                let lines = list
                    .iter()
                    .map(|(name, value)| format!("{name}: {value}\r\n"));
                Ok(web.text(&lines.collect::<String>()))
            }),
            call("overrideMimeType", |web, this, args| {
                let own = xhr(&this);
                if own.state.get() >= State::Loading {
                    let message =
                        "MimeType cannot be overridden when the state is LOADING or DONE.";
                    return Err(web.fail_dom("InvalidStateError", message));
                }
                let kind = Mime::parse(&web.string(args[0])).map(|kind| kind.to_string());
                let kind = kind.unwrap_or_else(|| "application/octet-stream".to_owned());
                *own.kind.borrow_mut() = Some(kind);
                Ok(Value::UNDEFINED)
            }),
            both(
                "responseType",
                |web, this, _| Ok(web.text(&xhr(&this).wanted.borrow())),
                |web, this, args| {
                    let own = xhr(&this);
                    let in_window = web.scope().window.is_some();
                    let kind = web.string(args[0]);
                    if !in_window && kind == "document" {
                        return Ok(Value::UNDEFINED);
                    }
                    if own.state.get() >= State::Loading {
                        let message = "The response type cannot be set if the object's state is LOADING or DONE.";
                        return Err(web.fail_dom("InvalidStateError", message));
                    }
                    if in_window && own.is_blocking.get() && own.state.get() != State::Unsent {
                        let message =
                            "The response type cannot be changed for synchronous requests.";
                        return Err(web.fail_dom("InvalidAccessError", message));
                    }
                    *own.wanted.borrow_mut() = kind;
                    Ok(Value::UNDEFINED)
                },
            ),
            call("response", get_response),
            call("responseText", |web, this, _| {
                let own = xhr(&this);
                let wanted = own.wanted.borrow().clone();
                if !["", "text"].contains(&&*wanted) {
                    return Err(fail_kind(web, "text", &wanted));
                }
                let is_there = own.state.get() >= State::Loading;
                Ok(web.text(&if is_there { own.text() } else { String::new() }))
            }),
            call("responseXML", |web, this, _| {
                let own = xhr(&this);
                let wanted = own.wanted.borrow().clone();
                if !["", "document"].contains(&&*wanted) {
                    return Err(fail_kind(web, "document", &wanted));
                }
                if own.state.get() != State::Done {
                    return Ok(Value::NULL);
                }
                if let Some(known) = own.object.get() {
                    return Ok(known);
                }
                let made = web.wrap_or_null(read_document(web, own));
                own.object.set(Some(made));
                Ok(made)
            }),
        ],
    ),
    ("XMLHttpRequestEventTarget XMLHttpRequestUpload", &[]),
];
