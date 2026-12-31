//! `Headers`, `Request`, `Response` and `fetch`.

use crate::abort;
use crate::bind::{Class, NEW, call};
use crate::coding::from_utf8;
use crate::fetching::{self, Credentials, Mode, Piece, Redirect, Tainting, Visit, is_safe_header};
use crate::files::{Blob, blob_of};
use crate::formdata::{Entry, entries_of};
use crate::idl::Interface;
use crate::iterate::PAIR;
use crate::mime::{Mime, is_token_text, split_list};
use crate::object::data;
use crate::resource::Ending;
use crate::shared::lock;
use crate::streams;
use crate::streams::readable::{self, Source};
use crate::web::Web;
use encoding::Encoding;
use gc::{AnyGc, Gc, Marker, Trace};
use ipc::{Input, Pack};
use js::buffer::{Element, ViewData};
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use std::cell::{Cell, RefCell};
use std::sync::{Arc, Mutex};
use url::Url;

/// What made a request for a document that goes ahead of its service worker.
pub const AHEAD: &str = "ahead";

/// Which changes of headers are possible.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Guard {
    /// All.
    None,
    /// None.
    Immutable,
    /// Those of a request.
    Request,
    /// Those of a request nobody asks the server about.
    NoCors,
    /// Those of a response.
    Response,
}

/// The data of a `Headers`.
struct HeadersData {
    /// The names and values.
    list: RefCell<Vec<(String, String)>>,
    /// Which changes are possible.
    guard: Cell<Guard>,
}

unsafe impl Trace for HeadersData {
    fn trace(&self, _: &mut Marker) {}
}

/// Returns the data of a `Headers`.
fn headers(object: &Obj) -> &HeadersData {
    data::<HeadersData>(object).expect("the object is a list of headers")
}

/// Returns a value without blanks around it.
pub fn trim_value(value: &str) -> &str {
    value.trim_matches(['\t', '\n', '\r', ' '])
}

/// Reports whether a text can be the value of a header.
pub fn is_value(value: &str) -> bool {
    !value.contains(['\0', '\r', '\n'])
}

/// Reports whether only the browser itself may send a header.
pub fn is_forbidden(name: &str, value: &str) -> bool {
    const NAMES: [&str; 21] = [
        "accept-charset",
        "accept-encoding",
        "access-control-request-headers",
        "access-control-request-method",
        "connection",
        "content-length",
        "cookie",
        "cookie2",
        "date",
        "dnt",
        "expect",
        "host",
        "keep-alive",
        "origin",
        "referer",
        "set-cookie",
        "te",
        "trailer",
        "transfer-encoding",
        "upgrade",
        "via",
    ];
    let name = name.to_ascii_lowercase();
    if NAMES.contains(&&*name) || name.starts_with("proxy-") || name.starts_with("sec-") {
        return true;
    }
    let is_method = [
        "x-http-method",
        "x-http-method-override",
        "x-method-override",
    ];
    is_method.contains(&&*name)
        && split_list(value)
            .iter()
            .any(|method| ["connect", "trace", "track"].contains(&&*method.to_ascii_lowercase()))
}

/// Returns all values of a header as one.
pub fn joined(list: &[(String, String)], name: &str) -> Option<String> {
    let values: Vec<&str> = list
        .iter()
        .filter(|(known, _)| known.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
        .collect();
    (!values.is_empty()).then(|| values.join(", "))
}

/// Returns headers sorted, with one entry for each name except `set-cookie`.
pub fn sorted(list: &[(String, String)]) -> Vec<(String, String)> {
    let mut names: Vec<String> = list
        .iter()
        .map(|(name, _)| name.to_ascii_lowercase())
        .collect();
    names.sort();
    names.dedup();
    let mut out = Vec::with_capacity(names.len());
    for name in names {
        if name == "set-cookie" {
            let cookies = list
                .iter()
                .filter(|(known, _)| known.eq_ignore_ascii_case(&name));
            out.extend(cookies.map(|(_, value)| (name.clone(), value.clone())));
        } else if let Some(value) = joined(list, &name) {
            out.push((name, value));
        }
    }
    out
}

impl HeadersData {
    /// Checks a change. Returns whether to make it.
    fn check(&self, web: &Web, name: &str, value: &str) -> Result<bool> {
        if !is_token_text(name) || !is_value(value) {
            return Err(web.fail(ErrorKind::Type, "Invalid header name or value"));
        }
        match self.guard.get() {
            Guard::None => Ok(true),
            Guard::Immutable => Err(web.fail(ErrorKind::Type, "Headers are immutable")),
            Guard::Request => Ok(!is_forbidden(name, value)),
            Guard::NoCors => Ok(!is_forbidden(name, value)),
            Guard::Response => Ok(!["set-cookie", "set-cookie2"]
                .iter()
                .any(|known| name.eq_ignore_ascii_case(known))),
        }
    }

    /// Adds a header.
    fn append(&self, web: &Web, name: &str, value: &str) -> Result<()> {
        let value = trim_value(value);
        if !self.check(web, name, value)? {
            return Ok(());
        }
        if self.guard.get() == Guard::NoCors {
            let all = joined(&self.list.borrow(), name);
            let all = all.map_or(value.to_owned(), |all| format!("{all}, {value}"));
            if name.eq_ignore_ascii_case("range") || !is_safe_header(name, &all) {
                return Ok(());
            }
        }
        let mut list = self.list.borrow_mut();
        list.push((name.to_owned(), value.to_owned()));
        self.drop_range(&mut list);
        Ok(())
    }

    /// Forgets the header for ranges where programs may not change it.
    fn drop_range(&self, list: &mut Vec<(String, String)>) {
        if self.guard.get() == Guard::NoCors {
            list.retain(|(name, _)| !name.eq_ignore_ascii_case("range"));
        }
    }

    /// Adds all a program gave.
    fn fill(&self, web: &Web, given: Value) -> Result<()> {
        let Some(given) = given.as_object() else {
            return Ok(());
        };
        let given = given.dense();
        if given.first().is_some_and(|first| first.is_object()) {
            for pair in given {
                let pair = pair.as_object().expect("the argument was converted");
                let [name, value] = pair.dense() else {
                    let message = "Each header must have a name and a value";
                    return Err(web.fail(ErrorKind::Type, message));
                };
                self.append(web, &web.string(*name), &web.string(*value))?;
            }
            return Ok(());
        }
        for pair in given.as_chunks::<2>().0 {
            self.append(web, &web.string(pair[0]), &web.string(pair[1]))?;
        }
        Ok(())
    }
}

/// Makes a `Headers`.
fn new_headers(web: &Web, list: Vec<(String, String)>, guard: Guard) -> Obj {
    let made = HeadersData {
        list: RefCell::new(list),
        guard: Cell::new(guard),
    };
    web.new_platform(Interface::named("Headers"), made)
}

/// The body of a request or response. It has bytes, a stream or both.
#[derive(Default)]
struct Body {
    /// The bytes, if they are known.
    bytes: RefCell<Option<Arc<Vec<u8>>>>,
    /// Whether a program gave the bytes as a `Blob`.
    is_blob: bool,
    /// The stream, once somebody asked for it or if a program gave one.
    stream: Cell<Option<Obj>>,
    /// Whether somebody read it without a stream.
    is_used: Cell<bool>,
}

unsafe impl Trace for Body {
    fn trace(&self, marker: &mut Marker) {
        self.stream.trace(marker);
    }
}

impl Body {
    /// Makes a body with bytes.
    fn new(bytes: Vec<u8>) -> Body {
        Body {
            bytes: RefCell::new(Some(Arc::new(bytes))),
            ..Body::default()
        }
    }

    /// Reports whether there is one.
    fn is_some(&self) -> bool {
        self.bytes.borrow().is_some() || self.stream.get().is_some()
    }

    /// Reports whether somebody read it.
    fn is_used(&self) -> bool {
        match self.stream.get() {
            Some(object) => readable::stream(&object).is_disturbed.get(),
            None => self.is_used.get(),
        }
    }

    /// Fails if it was read or somebody is about to.
    fn check(&self, web: &Web) -> Result<()> {
        let stream = self.stream.get();
        let is_locked =
            stream.is_some_and(|object| readable::stream(&object).reader.get().is_some());
        if is_locked || self.is_used() {
            return Err(web.fail(ErrorKind::Type, "body stream already read"));
        }
        Ok(())
    }

    /// Notes that all bytes were read.
    fn mark_used(&self, web: &Web) {
        self.is_used.set(self.is_some());
        if let Some(stream) = self.stream.get() {
            spend(web, stream);
        }
    }
}

/// Makes the body for what a program gives. Returns it with its type.
fn new_body(web: &Web, value: Value) -> Result<(Body, Option<String>)> {
    if let Some(object) = value.as_object()
        && readable::is_stream(object)
    {
        let body = Body {
            stream: Cell::new(Some(object)),
            ..Body::default()
        };
        body.check(web)?;
        return Ok((body, None));
    }
    let (bytes, kind) = extract(web, value);
    let body = Body {
        is_blob: value.as_object().as_ref().and_then(blob_of).is_some(),
        ..Body::new(bytes)
    };
    Ok((body, kind))
}

/// Ends the stream of a body that was read, and keeps it locked so that nobody
/// reads from it again.
fn spend(web: &Web, stream: Obj) {
    readable::cancel(web, stream, Value::UNDEFINED);
    if readable::stream(&stream).reader.get().is_none() {
        let _ = readable::acquire(web, None, stream, false);
    }
}

/// Returns the stream of a body, or `null`.
fn stream_of(web: &Web, this: Obj) -> Value {
    let (body, _) = body_of(&this);
    if let Some(stream) = body.stream.get() {
        return stream.into();
    }
    if !body.is_some() {
        return Value::NULL;
    }
    let source = Source::Native {
        pull: |web, held, target| {
            let this = streams::object(held[0]);
            let bytes = body_of(&this).0.bytes.borrow().clone();
            streams::bytes::give_all(web, target, &bytes.unwrap_or_default())
        },
        cancel: |web, _, _| web.resolved(Value::UNDEFINED),
        held: streams::held([this.into()]),
    };
    let (stream, _) = streams::bytes::new_native(web, source);
    if body.is_used.get() {
        spend(web, stream);
    }
    body.stream.set(Some(stream));
    stream.into()
}

/// Turns the bytes of a request or response into what a program wants.
type Finish = fn(&Web, Obj, &[u8]) -> Result;

/// What collects the bytes of a stream.
struct Collector {
    /// The request or response.
    owner: Obj,
    /// The stream.
    stream: Obj,
    /// The promise for the end.
    promise: Obj,
    /// What came until now.
    bytes: RefCell<Vec<u8>>,
    /// What is done at the end.
    finish: Finish,
}

unsafe impl Trace for Collector {
    fn trace(&self, marker: &mut Marker) {
        self.owner.trace(marker);
        self.stream.trace(marker);
        self.promise.trace(marker);
    }
}

/// Reads the next chunk for a collector.
fn collect(web: &Web, object: Obj) {
    let own = object.data::<Collector>().expect("it is a collector");
    let request = readable::Request::Native(on_chunk, streams::held([object.into()]));
    readable::read(web, own.stream, request);
}

/// Takes a chunk for a collector.
fn on_chunk(web: &Web, outcome: readable::Outcome, held: &streams::Held) {
    let object = streams::object(held[0]);
    let own = object.data::<Collector>().expect("it is a collector");
    match outcome {
        readable::Outcome::Chunk(chunk) => {
            let view = chunk.as_object();
            let view = view.and_then(|view| Some(view.data::<ViewData>()?.element));
            if view != Some(Element::Uint8) {
                let error = web.type_error("The stream has a chunk that is no Uint8Array");
                return web.reject_promise(own.promise, error);
            }
            let bytes = web.copy_bytes(chunk).unwrap_or_default();
            own.bytes.borrow_mut().extend_from_slice(&bytes);
            web.when_settled(web.resolved(Value::UNDEFINED), *held, |vm, _, held| {
                collect(Web::of(vm), streams::object(held[0]));
            });
        }
        readable::Outcome::Close(_) => {
            let result = (own.finish)(web, own.owner, &own.bytes.take());
            let result = web.settled(result);
            web.resolve_promise(own.promise, result.into());
        }
        readable::Outcome::Error(error) => web.reject_promise(own.promise, error),
    }
}

/// Reads the whole body of a request or response, which can be done once.
fn consume(web: &Web, owner: Obj, finish: Finish) -> Result {
    let (body, _) = body_of(&owner);
    body.check(web)?;
    let bytes = body.bytes.borrow().clone();
    let stream = body.stream.get().filter(|_| bytes.is_none());
    let Some(stream) = stream else {
        body.mark_used(web);
        return finish(web, owner, bytes.as_deref().map_or(&[], Vec::as_slice));
    };
    readable::acquire(web, None, stream, false)?;
    let promise = web.new_promise();
    let made = Collector {
        owner,
        stream,
        promise,
        bytes: RefCell::default(),
        finish,
    };
    let shape = web.bare_shape;
    let object = js::object::Object::with(web, js::value::Kind::Object, shape, made);
    collect(web, object);
    Ok(promise.into())
}

/// The data of a `Request`.
struct RequestData {
    /// The request without its headers and body.
    inner: fetching::Request,
    /// The headers.
    headers: Obj,
    /// The body.
    body: Body,
    /// What stops it.
    signal: Obj,
    /// What programs see as the referrer.
    referrer: String,
    /// The hash the content must have.
    integrity: String,
    /// Whether it goes on when the page is gone.
    keepalive: bool,
}

unsafe impl Trace for RequestData {
    fn trace(&self, marker: &mut Marker) {
        self.headers.trace(marker);
        self.body.trace(marker);
        self.signal.trace(marker);
    }
}

/// The data of a `Response`.
struct ResponseData {
    /// The type as programs see it.
    kind: &'static str,
    /// The address, unless it is unknown.
    url: Option<Url>,
    /// Whether the server named another address on the way.
    is_redirected: bool,
    /// The status.
    status: u16,
    /// The text of the status.
    status_text: String,
    /// The headers.
    headers: Obj,
    /// The body.
    body: Body,
    /// The response behind it if programs may not look inside.
    hidden: Option<Arc<Mutex<fetching::Response>>>,
}

unsafe impl Trace for ResponseData {
    fn trace(&self, marker: &mut Marker) {
        self.headers.trace(marker);
        self.body.trace(marker);
    }
}

/// Returns the data of a `Request`.
fn request(object: &Obj) -> &RequestData {
    data::<RequestData>(object).expect("the interface was checked")
}

/// Returns the data of a `Response`.
fn response(object: &Obj) -> &ResponseData {
    data::<ResponseData>(object).expect("the interface was checked")
}

/// Returns the body and headers of a request or response.
fn body_of(object: &Obj) -> (&Body, Obj) {
    match data::<RequestData>(object) {
        Some(request) => (&request.body, request.headers),
        None => {
            let response = response(object);
            (&response.body, response.headers)
        }
    }
}

/// Turns what a program gives as a body into bytes and their type.
pub fn extract(web: &Web, value: Value) -> (Vec<u8>, Option<String>) {
    let object = value.as_object();
    if let Some(blob) = object.as_ref().and_then(blob_of) {
        let kind = Some(blob.blob.kind.clone()).filter(|kind| !kind.is_empty());
        return (blob.blob.bytes().to_vec(), kind);
    }
    if let Some(entries) = object.as_ref().and_then(entries_of) {
        let boundary = crate::formdata::new_boundary();
        let bytes = crate::formdata::write_multipart(&entries.borrow(), &boundary, Encoding::UTF_8);
        return (
            bytes,
            Some(format!("multipart/form-data; boundary={boundary}")),
        );
    }
    if let Some(text) = object.and_then(crate::address::params_text) {
        let kind = "application/x-www-form-urlencoded;charset=UTF-8";
        return (text.into_bytes(), Some(kind.to_owned()));
    }
    if let Some(bytes) = web.copy_bytes(value) {
        return (bytes, None);
    }
    let kind = "text/plain;charset=UTF-8".to_owned();
    (web.string(value).into_bytes(), Some(kind))
}

/// Returns a method as it is sent, or nothing if it cannot be.
pub fn clean_method(method: &str) -> Option<String> {
    let upper = method.to_ascii_uppercase();
    if !is_token_text(method) || ["CONNECT", "TRACE", "TRACK"].contains(&&*upper) {
        return None;
    }
    let is_usual = ["DELETE", "GET", "HEAD", "OPTIONS", "POST", "PUT"].contains(&&*upper);
    Some(if is_usual { upper } else { method.to_owned() })
}

/// Makes a `Request`.
fn new_request(web: &Web, proto: Obj, args: &[Value]) -> Result<Obj> {
    let fail = |message: &str| Err(web.fail(ErrorKind::Type, message));
    let init = args[1];
    let source = args[0].as_object();
    let source = source.filter(|object| data::<RequestData>(object).is_some());
    let old = source.as_ref().map(request);
    let mut keepalive = false;
    let (mut inner, mut shown, mut integrity) = match old {
        Some(old) => {
            keepalive = old.keepalive;
            let integrity = old.integrity.clone();
            (old.inner.clone(), old.referrer.clone(), integrity)
        }
        None => {
            let text = web.string(args[0]);
            let Some(url) = web.resolve_plain_url(web.document(), &text) else {
                return fail(&format!("Failed to parse URL from {text}"));
            };
            if url.has_credentials() {
                return fail("Request cannot be constructed from a URL that includes credentials");
            }
            let mut inner = web.request(web.document(), url, "");
            inner.mode = Mode::Cors;
            inner.credentials = Credentials::SameOrigin;
            (inner, "about:client".to_owned(), String::new())
        }
    };
    let text = |name: &str| web.string_field(init, name);
    let is_changed = init
        .as_object()
        .is_some_and(|init| web.own_keys(init).is_ok_and(|keys| !keys.is_empty()));
    if is_changed {
        inner.visit = Visit::New;
    }
    inner.client = web.scope().visitor.get();
    if is_changed && inner.mode == Mode::Navigate {
        inner.mode = Mode::SameOrigin;
    }
    if let Some(referrer) = text("referrer") {
        let base = web.base_url(web.document());
        if referrer.is_empty() {
            inner.referrer = None;
            shown = String::new();
        } else {
            let Some(url) = Url::parse(&referrer, Some(&base)) else {
                return fail("The referrer is not a valid URL");
            };
            let is_client = url.scheme() == "about" && url.path() == "client";
            if is_client || url.origin() != inner.origin {
                inner.referrer = Some(web.referrer_url(web.document()));
                shown = "about:client".to_owned();
            } else {
                shown = url.to_string();
                inner.referrer = Some(url);
            }
        }
    }
    if let Some(policy) = text("referrerPolicy") {
        inner.policy = policy;
    }
    if let Some(mode) = text("mode") {
        if mode == "navigate" {
            return fail("Cannot construct a Request with a mode of 'navigate'");
        }
        inner.mode = Mode::named(&mode);
    }
    if let Some(credentials) = text("credentials") {
        inner.credentials = Credentials::named(&credentials);
    }
    if let Some(cache) = text("cache") {
        inner.cache = cache;
    }
    if inner.cache == "only-if-cached" && inner.mode != Mode::SameOrigin {
        return fail("'only-if-cached' can be set only with 'same-origin' mode");
    }
    if let Some(redirect) = text("redirect") {
        inner.redirect = Redirect::named(&redirect);
    }
    if let Some(given) = text("integrity") {
        integrity = given;
    }
    if !web.field(init, "window").is_nullish() {
        return fail("The `window` member can only be null");
    }
    if web.field(init, "keepalive").is_bool() {
        keepalive = web.flag(init, "keepalive");
    }
    if let Some(method) = text("method") {
        let Some(method) = clean_method(&method) else {
            return fail(&format!("'{method}' is not a valid HTTP method"));
        };
        inner.method = method;
    }
    let given = web.field(init, "signal");
    let signal = if given.is_undefined() {
        old.map(|old| old.signal)
    } else {
        given.as_object()
    };
    let sources: Vec<Value> = signal.iter().map(|signal| (*signal).into()).collect();
    let sources = web.new_array(&sources);
    let signal = web.to_object(abort::any(web, sources, &[sources.into()])?)?;
    let mut guard = Guard::Request;
    if inner.mode == Mode::NoCors {
        if !["GET", "HEAD", "POST"].contains(&&*inner.method) {
            return fail(&format!(
                "'{}' is unsupported in no-cors mode",
                inner.method
            ));
        }
        guard = Guard::NoCors;
    }
    let list = new_headers(web, Vec::new(), guard);
    let given = web.field(init, "headers");
    if given.is_undefined() {
        if let Some(old) = old {
            let known = headers(&old.headers).list.borrow().clone();
            for (name, value) in &known {
                headers(&list).append(web, name, value)?;
            }
        }
    } else {
        headers(&list).fill(web, given)?;
    }
    let given = web.field(init, "body");
    let old_body = old.map(|old| &old.body).filter(|body| body.is_some());
    let has_body = !given.is_nullish() || old_body.is_some();
    if has_body && ["GET", "HEAD"].contains(&&*inner.method) {
        return fail("Request with GET/HEAD method cannot have body.");
    }
    let mut body = Body::default();
    if !given.is_nullish() {
        let (made, kind) = new_body(web, given)?;
        body = made;
        if body.bytes.borrow().is_none() && text("duplex").is_none() {
            return fail("The `duplex` member must be specified for a request with a stream");
        }
        if let Some(kind) = kind
            && joined(&headers(&list).list.borrow(), "content-type").is_none()
        {
            headers(&list).append(web, "Content-Type", &kind)?;
        }
    } else if let Some(old) = old_body {
        old.check(web)?;
        body.is_blob = old.is_blob;
        if let Some(bytes) = &*old.bytes.borrow() {
            *body.bytes.borrow_mut() = Some(bytes.clone());
            old.mark_used(web);
        } else {
            body.stream.set(old.stream.take());
            old.is_used.set(true);
            *old.bytes.borrow_mut() = Some(Arc::default());
        }
    }
    let made = RequestData {
        inner,
        headers: list,
        body,
        signal,
        referrer: shown,
        integrity,
        keepalive,
    };
    Ok(web.new_platform_with(proto, Interface::named("Request"), made))
}

/// A request that is to be sent later.
pub(crate) struct Later {
    /// What is to be sent.
    pub request: fetching::Request,
    /// What stops it.
    pub signal: Obj,
    /// How many bytes it takes of the quota.
    pub size: usize,
}

/// Reads the arguments of `fetch` as a request that is sent later.
///
/// # Errors
///
/// Fails as `new Request` does, with the reason of a signal that is aborted
/// already, and with a `TypeError` for a body that is not there yet.
pub(crate) fn later_request(web: &Web, args: &[Value]) -> Result<Later> {
    let proto = web.proto_of_interface(Interface::named("Request"));
    let object = new_request(web, proto, args)?;
    let given = request(&object);
    if let Some(reason) = abort::reason(given.signal) {
        return Err(web.throw(reason));
    }
    let body = given.body.bytes.borrow().clone();
    if given.body.is_some() && body.is_none() {
        let message = "A deferred request cannot have a stream as its body.";
        return Err(web.fail(ErrorKind::Type, message));
    }
    let mut asked = given.inner.clone();
    asked.headers = headers(&given.headers).list.borrow().clone();
    asked.body = body.map(|bytes| bytes.to_vec());
    let referrer = match given.referrer.as_str() {
        "about:client" => web.referrer_url(web.document()).to_string().len(),
        shown => shown.len(),
    };
    let named = asked.headers.iter();
    let named: usize = named.map(|(name, value)| name.len() + value.len()).sum();
    let sent = asked.body.as_ref().map_or(0, Vec::len);
    let size = asked.url.to_string().len() + referrer + named + sent;
    Ok(Later {
        request: asked,
        signal: given.signal,
        size,
    })
}

/// Reports whether responses with a status have no body.
fn is_bodiless(status: u16) -> bool {
    [101, 103, 204, 205, 304].contains(&status)
}

/// Makes a `Response` with a body and what a program wants to be different.
fn new_response(
    web: &Web,
    proto: Obj,
    body: Option<(Body, Option<String>)>,
    init: Value,
) -> Result {
    let status = web.field(init, "status").as_number().unwrap_or(200.0);
    if !(200.0..=599.0).contains(&status) {
        let message = "The status provided is outside the range [200, 599].";
        return Err(web.fail(ErrorKind::Range, message));
    }
    let status = status as u16;
    let status_text = web.string_field(init, "statusText").unwrap_or_default();
    let is_plain = |c: char| c == '\t' || c >= ' ' && c != '\x7f';
    if !status_text.chars().all(is_plain) {
        return Err(web.fail(ErrorKind::Type, "Invalid statusText"));
    }
    let list = new_headers(web, Vec::new(), Guard::Response);
    headers(&list).fill(web, web.field(init, "headers"))?;
    let mut made = Body::default();
    if let Some((body, kind)) = body {
        if is_bodiless(status) {
            let message = "Response with null body status cannot have body";
            return Err(web.fail(ErrorKind::Type, message));
        }
        made = body;
        if let Some(kind) = kind
            && joined(&headers(&list).list.borrow(), "content-type").is_none()
        {
            headers(&list).append(web, "Content-Type", &kind)?;
        }
    }
    let made = ResponseData {
        kind: "default",
        url: None,
        is_redirected: false,
        status,
        status_text,
        headers: list,
        body: made,
        hidden: None,
    };
    let interface = Interface::named("Response");
    Ok(web.new_platform_with(proto, interface, made).into())
}

/// Returns the headers of a response a page may see.
pub fn visible_headers(response: &fetching::Response, with_cookies: bool) -> Vec<(String, String)> {
    const SAFE: [&str; 7] = [
        "cache-control",
        "content-language",
        "content-length",
        "content-type",
        "expires",
        "last-modified",
        "pragma",
    ];
    let exposed = response.all("access-control-expose-headers");
    let exposed: Vec<&str> = exposed.flat_map(split_list).collect();
    let is_visible = |name: &str| {
        let name = name.to_ascii_lowercase();
        if ["set-cookie", "set-cookie2"].contains(&&*name) {
            return false;
        }
        response.tainting != Tainting::Cors
            || SAFE.contains(&&*name)
            || exposed
                .iter()
                .any(|known| known.eq_ignore_ascii_case(&name))
            || (!with_cookies && exposed.contains(&"*"))
    };
    let mut headers = response.headers.clone();
    headers.retain(|(name, _)| is_visible(name));
    headers
}

/// Makes the `Response` for what a server returned.
/// The body is empty if it comes later, for the request whose number `ticket`
/// begins with.
fn show_response(
    web: &Web,
    mut found: fetching::Response,
    with_cookies: bool,
    is_head: bool,
    ticket: Option<Obj>,
) -> (Obj, Option<Obj>) {
    let is_hidden = matches!(found.tainting, Tainting::Opaque | Tainting::Redirect);
    let list = if is_hidden {
        Vec::new()
    } else {
        visible_headers(&found, with_cookies)
    };
    let hidden = is_hidden.then(|| Arc::new(Mutex::new(found.clone())));
    let mut controller = None;
    let body = if is_hidden || is_bodiless(found.status) || is_head {
        Body::default()
    } else if found.is_partial {
        let source = Source::Native {
            pull: |web, held, _| {
                web.client.took(number_in(held[0].as_object()));
                web.resolved(Value::UNDEFINED)
            },
            cancel: |web, held, _| {
                web.stop_fetch(number_in(held[0].as_object()));
                web.resolved(Value::UNDEFINED)
            },
            held: streams::held([ticket.map_or(Value::UNDEFINED, Obj::into)]),
        };
        let (stream, own) = streams::bytes::new_native(web, source);
        controller = Some(own);
        Body {
            stream: Cell::new(Some(stream)),
            ..Body::default()
        }
    } else {
        Body::new(std::mem::take(&mut found.body))
    };
    let made = ResponseData {
        kind: match found.tainting {
            Tainting::Basic => "basic",
            Tainting::Cors => "cors",
            Tainting::Opaque => "opaque",
            Tainting::Redirect => "opaqueredirect",
        },
        url: (found.tainting != Tainting::Opaque).then_some(found.url),
        is_redirected: found.is_redirected && !is_hidden,
        status: if is_hidden { 0 } else { found.status },
        status_text: if is_hidden {
            String::new()
        } else {
            found.status_text
        },
        headers: new_headers(web, list, Guard::Immutable),
        body,
        hidden,
    };
    let shown = web.new_platform(Interface::named("Response"), made);
    (shown, controller)
}

/// Returns the number of the request an array begins with, or 0.
fn number_in(ticket: Option<Obj>) -> u32 {
    let number = ticket.and_then(|holder| holder.dense().first()?.as_number());
    number.unwrap_or(0.0) as u32
}

/// Stops a `fetch` whose signal was aborted.
fn stop(vm: &js::vm::Vm, args: &js::vm::Args) -> Result {
    let web = Web::of(vm);
    let ticket = args.capture(0).as_object();
    web.stop_fetch(number_in(ticket));
    let coming = ticket.and_then(|holder| holder.dense().get(1)?.as_object());
    if let Some(controller) = coming {
        streams::bytes::fail_from_source(web, controller, args.get(0));
    }
    if let Some(promise) = args.capture(1).as_object() {
        web.reject_promise(promise, args.get(0));
    }
    Ok(Value::UNDEFINED)
}

/// `fetch`
fn fetch(web: &Web, _: Obj, args: &[Value]) -> Result {
    let proto = web.proto_of_interface(Interface::named("Request"));
    let object = new_request(web, proto, args)?;
    let given = request(&object);
    if let Some(reason) = abort::reason(given.signal) {
        return Err(web.throw(reason));
    }
    if given.body.is_some() && given.body.bytes.borrow().is_none() {
        return consume(web, object, |web, object, bytes| {
            let body = &request(&object).body;
            *body.bytes.borrow_mut() = Some(Arc::new(bytes.to_vec()));
            send(web, object)
        });
    }
    send(web, object)
}

/// Lets the promise of a `fetch` fail. Programs are not told why, as in
/// other browsers, so what went wrong is passed by.
fn fail_fetch(web: &Web, promise: Obj, _: &str) {
    let error = web.new_error(ErrorKind::Type, "Failed to fetch");
    web.reject_promise(promise, error.into());
}

/// Takes a part of the response to a `fetch`. Held are its promise, realm,
/// signal, what stops it and an array for its number and the controller of the
/// body. The slot keeps the response programs may not look inside, so that the
/// rest of its body can be added.
fn take_piece(
    web: &Web,
    held: &[AnyGc],
    piece: Piece,
    (with_cookies, is_head): (bool, bool),
    slot: &RefCell<Option<Arc<Mutex<fetching::Response>>>>,
) {
    let object = |at: usize| -> Obj { unsafe { Gc::from_ptr(held[at].as_ptr().cast()) } };
    let realm = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
    let ticket = object(4);
    let coming = ticket.dense().get(1).and_then(|own| own.as_object());
    if matches!(piece, Piece::End(_) | Piece::Failed(_)) {
        abort::remove_algorithm(object(2), object(3).into());
    }
    web.in_realm(realm, || match (piece, coming) {
        (Piece::Start(mut found), _) => {
            found.is_partial = true;
            let (shown, controller) =
                show_response(web, found, with_cookies, is_head, Some(ticket));
            if let Some(controller) = controller {
                web.push(ticket, controller.into());
            }
            *slot.borrow_mut() = response(&shown).hidden.clone();
            web.resolve_promise(object(0), shown.into());
        }
        (Piece::Data(bytes), Some(controller)) => {
            let chunk = web.new_byte_array(&bytes);
            let given = chunk.and_then(|chunk| streams::bytes::enqueue(web, controller, chunk));
            if given.is_err() {
                let error = web.take_exception();
                streams::bytes::fail_from_source(web, controller, error);
            }
        }
        (Piece::End(_), Some(controller)) => {
            if streams::bytes::end(web, controller).is_err() {
                web.take_exception();
            }
        }
        (Piece::Failed(_), Some(controller)) => {
            let error = web.new_error(ErrorKind::Type, "network error");
            streams::bytes::fail_from_source(web, controller, error.into());
        }
        (Piece::Failed(message), None) => fail_fetch(web, object(0), &message),
        (Piece::Data(bytes), None) => {
            web.client.took(number_in(Some(ticket)));
            if let Some(hidden) = &*slot.borrow() {
                lock(hidden).body.extend_from_slice(&bytes);
            }
        }
        (Piece::End(_), None) => {
            if let Some(hidden) = &*slot.borrow() {
                lock(hidden).is_partial = false;
            }
        }
    });
}

/// Sends a request whose body is known. Returns the promise for its response.
///
/// # Errors
///
/// Never fails, but has the form of other functions programs call.
pub fn send(web: &Web, object: Obj) -> Result {
    let given = request(&object);
    let mut asked = given.inner.clone();
    asked.headers = headers(&given.headers).list.borrow().clone();
    asked.is_blob_body = given.body.is_blob;
    asked.body = given
        .body
        .bytes
        .borrow()
        .as_ref()
        .map(|bytes| bytes.to_vec());
    asked.is_lasting = given.keepalive;
    asked.initiator = match asked.initiator {
        AHEAD => "navigation",
        _ => "fetch",
    };
    asked.is_blocking = false;
    asked.is_paced = true;
    let with_cookies = asked.credentials == Credentials::Include;
    let is_head = asked.method == "HEAD";
    let integrity = given.integrity.clone();
    let promise = web.new_promise();
    let ticket = web.new_array(&[]);
    let stopper = web.new_native(web.key(""), 1, stop, vec![ticket.into(), promise.into()]);
    abort::add_algorithm(given.signal, stopper.into());
    let held = vec![
        promise.erase(),
        web.realm().erase(),
        given.signal.erase(),
        stopper.erase(),
        ticket.erase(),
    ];
    let is_hidden = asked.mode == Mode::NoCors && asked.url.origin() != asked.origin;
    let mut asked = asked;
    web.guard(&mut asked, web.document(), None);
    if integrity.is_empty() && !(is_hidden && web.shared.has_services()) {
        let slot = RefCell::default();
        let number = web.fetch_pieces(asked, held, move |web, held, piece| {
            take_piece(web, held, piece, (with_cookies, is_head), &slot);
        });
        web.push(ticket, number.into());
        return Ok(promise.into());
    }
    let number = web.fetch(asked, held, move |web, held, outcome| {
        let object = |at: usize| -> Obj { unsafe { Gc::from_ptr(held[at].as_ptr().cast()) } };
        let realm = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
        abort::remove_algorithm(object(2), object(3).into());
        web.in_realm(realm, || {
            let outcome = outcome.and_then(|found| {
                if integrity.is_empty() {
                    return Ok(found);
                }
                let is_right = crate::integrity::is_intact(&integrity, &found.body);
                if is_right && !matches!(found.tainting, Tainting::Opaque) {
                    Ok(found)
                } else {
                    Err("the content is not what was expected".to_owned())
                }
            });
            match outcome {
                Ok(found) => {
                    let (shown, _) = show_response(web, found, with_cookies, is_head, None);
                    web.resolve_promise(object(0), shown.into());
                }
                Err(message) => fail_fetch(web, object(0), &message),
            }
        });
    });
    web.push(ticket, number.into());
    Ok(promise.into())
}

/// Returns the type of a body.
fn mime_of(this: Obj) -> Option<Mime> {
    let (_, list) = body_of(&this);
    let list = headers(&list).list.borrow();
    let kinds = list
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("content-type"));
    Mime::from_headers(kinds.map(|(_, value)| value.as_str()))
}

/// Reads a body as a form.
fn read_form(web: &Web, this: Obj, bytes: &[u8]) -> Result {
    let kind = mime_of(this);
    let entries = match kind.as_ref().map(|kind| kind.essence.as_str()) {
        Some("multipart/form-data") => {
            let boundary = kind.as_ref().and_then(|kind| kind.parameter("boundary"));
            boundary.and_then(|boundary| web.read_multipart(bytes, boundary))
        }
        Some("application/x-www-form-urlencoded") => {
            let pairs = url::parse_form(bytes).into_iter();
            Some(
                pairs
                    .map(|(name, value)| (name, Entry::Text(value)))
                    .collect(),
            )
        }
        _ => None,
    };
    match entries {
        Some(entries) => Ok(web.new_form_data(entries).into()),
        None => Err(web.fail(ErrorKind::Type, "Failed to fetch: the body is no form")),
    }
}

/// Copies a request or response.
fn clone_body(web: &Web, body: &Body) -> Result<Body> {
    body.check(web)?;
    let bytes = body.bytes.borrow().clone();
    let mut copy = None;
    if let (None, Some(stream)) = (&bytes, body.stream.get()) {
        let [first, second] = streams::tee::tee(web, stream, true)?;
        body.stream.set(Some(first));
        copy = Some(second);
    }
    Ok(Body {
        bytes: RefCell::new(bytes),
        stream: Cell::new(copy),
        is_used: Cell::new(false),
        is_blob: body.is_blob,
    })
}

/// Copies headers.
fn clone_headers(web: &Web, object: Obj) -> Obj {
    let old = headers(&object);
    new_headers(web, old.list.borrow().clone(), old.guard.get())
}

/// A response without its objects. It can go to other threads.
#[derive(Clone, Debug)]
pub struct Packed {
    /// The type as programs see it.
    kind: &'static str,
    /// The address, unless it is unknown.
    url: Option<Url>,
    /// Whether the server named another address on the way.
    is_redirected: bool,
    /// The status.
    pub status: u16,
    /// The text of the status.
    status_text: String,
    /// The headers.
    pub headers: Vec<(String, String)>,
    /// The body, if there is one.
    body: Option<Arc<Vec<u8>>>,
    /// The response behind it if programs may not look inside.
    hidden: Option<Arc<Mutex<fetching::Response>>>,
}

/// The types of responses that can be packed.
const KINDS: [&str; 6] = [
    "default",
    "basic",
    "cors",
    "opaque",
    "opaqueredirect",
    "error",
];

impl Pack for Packed {
    fn pack(&self, out: &mut Vec<u8>) {
        self.kind.to_owned().pack(out);
        self.url.as_ref().map(Url::to_string).pack(out);
        self.is_redirected.pack(out);
        self.status.pack(out);
        self.status_text.pack(out);
        self.headers.pack(out);
        self.body.pack(out);
        let hidden = self.hidden.as_ref();
        hidden.map(|own| lock(own).clone()).pack(out);
    }

    fn unpack(input: &mut Input) -> Option<Self> {
        let kind = String::unpack(input)?;
        let url = Option::<String>::unpack(input)?;
        Some(Packed {
            kind: KINDS.into_iter().find(|known| *known == kind)?,
            url: url.and_then(|url| Url::parse(&url, None)),
            is_redirected: Pack::unpack(input)?,
            status: Pack::unpack(input)?,
            status_text: Pack::unpack(input)?,
            headers: Pack::unpack(input)?,
            body: Pack::unpack(input)?,
            hidden: Option::unpack(input)?.map(|own| Arc::new(Mutex::new(own))),
        })
    }
}

impl Packed {
    /// Returns the response as if a server had answered a request with it, or
    /// nothing for one that stands for a failure.
    pub fn into_response(self, url: &Url) -> Option<fetching::Response> {
        let tainting = match self.kind {
            "error" => return None,
            "cors" => Tainting::Cors,
            "opaque" => Tainting::Opaque,
            "opaqueredirect" => Tainting::Redirect,
            _ => Tainting::Basic,
        };
        if let Some(hidden) = self.hidden {
            let mut response = lock(&hidden).clone();
            response.is_partial = false;
            response.tainting = tainting;
            return Some(response);
        }
        let body = self.body.map(Arc::unwrap_or_clone).unwrap_or_default();
        let url = self.url.unwrap_or_else(|| url.clone());
        let mut response = fetching::Response::new(url, self.status, self.headers, body);
        response.status_text = self.status_text;
        response.is_redirected = self.is_redirected;
        response.tainting = tainting;
        Some(response)
    }
}

/// Reports whether a value is a `Response`.
pub fn is_response(value: Value) -> bool {
    let object = value.as_object();
    object.is_some_and(|object| data::<ResponseData>(&object).is_some())
}

/// Returns the status and headers of a `Response` as they came, even if
/// programs may not look inside.
pub fn head_of(object: Obj) -> (u16, Vec<(String, String)>) {
    let own = response(&object);
    (own.status, headers(&own.headers).list.borrow().clone())
}

/// Fails if the body of a `Response` was read or somebody is about to.
///
/// # Errors
///
/// Fails with a `TypeError`.
pub fn check_unused(web: &Web, object: Obj) -> Result<()> {
    response(&object).body.check(web)
}

/// Takes a part of a body, with what was kept.
type Take = fn(&Web, &streams::Held, Piece);

/// What hands over a stream part by part.
struct Pump {
    /// The stream.
    stream: Obj,
    /// What gets the parts.
    take: Take,
    /// How many bytes it had until now.
    size: Cell<u64>,
    /// What is kept for that.
    held: streams::Held,
}

unsafe impl Trace for Pump {
    fn trace(&self, marker: &mut Marker) {
        self.stream.trace(marker);
        self.held.iter().for_each(|value| value.trace(marker));
    }
}

/// Reads the next part of a stream.
fn pump(web: &Web, object: Obj) {
    let own = object.data::<Pump>().expect("it is a pump");
    let work = |web: &Web, outcome: readable::Outcome, held: &streams::Held| {
        let object = streams::object(held[0]);
        let own = object.data::<Pump>().expect("it is a pump");
        let piece = match outcome {
            readable::Outcome::Chunk(chunk) => {
                let view = chunk.as_object();
                let view = view.and_then(|view| Some(view.data::<ViewData>()?.element));
                match web
                    .copy_bytes(chunk)
                    .filter(|_| view == Some(Element::Uint8))
                {
                    Some(bytes) => {
                        own.size.set(own.size.get() + bytes.len() as u64);
                        Piece::Data(bytes)
                    }
                    None => Piece::Failed("a part of the body is no Uint8Array".to_owned()),
                }
            }
            readable::Outcome::Close(_) => Piece::End(Ending {
                encoded: own.size.get(),
                at: None,
            }),
            readable::Outcome::Error(_) => Piece::Failed("the body broke off".to_owned()),
        };
        let goes_on = matches!(piece, Piece::Data(_));
        (own.take)(web, &own.held, piece);
        if goes_on {
            web.when_settled(web.resolved(Value::UNDEFINED), *held, |vm, _, held| {
                pump(Web::of(vm), streams::object(held[0]));
            });
        }
    };
    let request = readable::Request::Native(work, streams::held([object.into()]));
    readable::read(web, own.stream, request);
}

/// Reports whether the body of a `Response` is a stream that is free to read.
pub fn is_streamed(object: Obj) -> bool {
    let body = &response(&object).body;
    let stream = body.stream.get().filter(|_| body.bytes.borrow().is_none());
    stream.is_some_and(|stream| readable::stream(&stream).reader.get().is_none())
}

/// Hands over the body of a `Response` part by part if it is a stream. Returns
/// that stream.
pub fn stream_body(web: &Web, object: Obj, held: streams::Held, take: Take) -> Option<Obj> {
    let body = &response(&object).body;
    let stream = body
        .stream
        .get()
        .filter(|_| body.bytes.borrow().is_none())?;
    if readable::acquire(web, None, stream, false).is_err() {
        web.take_exception();
        return None;
    }
    let made = Pump {
        stream,
        take,
        size: Cell::new(0),
        held,
    };
    let shape = web.bare_shape;
    let object = js::object::Object::with(web, js::value::Kind::Object, shape, made);
    pump(web, object);
    Some(stream)
}

/// Reads the body of a `Response`. Returns the promise for its bytes as an
/// `ArrayBuffer`, or for `null` if there is no body.
pub fn read_body(web: &Web, object: Obj) -> Obj {
    if !response(&object).body.is_some() {
        return web.resolved(Value::NULL);
    }
    web.settled(consume(web, object, |web, _, bytes| web.new_bytes(bytes)))
}

/// Reads the body of a `Response` with a module of WebAssembly. Returns the
/// promise for its bytes as an `ArrayBuffer`.
///
/// # Errors
///
/// Fails if it is no such response or was read before.
pub fn read_module(web: &Web, value: Value) -> Result<Obj> {
    let object = value.as_object();
    let object = object.filter(|object| data::<ResponseData>(object).is_some());
    let Some(object) = object else {
        let message =
            "An argument must be provided, which must be a Response or Promise<Response> object";
        return Err(web.fail(ErrorKind::Type, message));
    };
    let own = response(&object);
    let list = headers(&own.headers).list.borrow();
    let is_module = {
        let mut kinds = list
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("content-type"));
        let kind = kinds.next().filter(|_| kinds.next().is_none());
        kind.is_some_and(|(_, value)| value.trim().eq_ignore_ascii_case("application/wasm"))
    };
    drop(list);
    if !(200..300).contains(&own.status) {
        return Err(web.fail(ErrorKind::Type, "HTTP status code is not ok"));
    }
    if !is_module {
        let message = "Incorrect response MIME type. Expected 'application/wasm'.";
        return Err(web.fail(ErrorKind::Type, message));
    }
    let bytes = consume(web, object, |web, _, bytes| web.new_bytes(bytes))?;
    Ok(web.resolved(bytes))
}

/// Returns a `Response` without its objects, with what [`read_body`] returned.
pub fn pack(web: &Web, object: Obj, body: Value) -> Packed {
    let own = response(&object);
    Packed {
        kind: own.kind,
        url: own.url.clone(),
        is_redirected: own.is_redirected,
        status: own.status,
        status_text: own.status_text.clone(),
        headers: headers(&own.headers).list.borrow().clone(),
        body: web.copy_bytes(body).map(Arc::new),
        hidden: own.hidden.clone(),
    }
}

/// Makes a `Response` for one that was packed.
pub fn unpack(web: &Web, packed: &Packed) -> Obj {
    let made = ResponseData {
        kind: packed.kind,
        url: packed.url.clone(),
        is_redirected: packed.is_redirected,
        status: packed.status,
        status_text: packed.status_text.clone(),
        headers: new_headers(web, packed.headers.clone(), Guard::Immutable),
        body: Body {
            bytes: RefCell::new(packed.body.clone()),
            ..Body::default()
        },
        hidden: packed.hidden.clone(),
    };
    web.new_platform(Interface::named("Response"), made)
}

/// Returns the request a program means by a `Request` or an address, with its
/// headers.
///
/// # Errors
///
/// Fails if the address is broken.
pub fn request_for(web: &Web, value: Value) -> Result<fetching::Request> {
    let object = new_request_object(web, value)?;
    let own = request(&object);
    let mut inner = own.inner.clone();
    inner.headers = headers(&own.headers).list.borrow().clone();
    Ok(inner)
}

/// Returns the `Request` a program means by one or an address.
///
/// # Errors
///
/// Fails if the address is broken.
pub fn new_request_object(web: &Web, value: Value) -> Result<Obj> {
    let object = value.as_object();
    if let Some(object) = object.filter(|object| data::<RequestData>(object).is_some()) {
        return Ok(object);
    }
    let proto = web.proto_of_interface(Interface::named("Request"));
    new_request(web, proto, &[value, Value::UNDEFINED])
}

/// Makes a `Request` for one of the engine, whose headers are changed the way a
/// guard says.
///
/// # Errors
///
/// Fails if no signal can be made.
pub fn show_request(web: &Web, mut inner: fetching::Request, guard: Guard) -> Result<Obj> {
    let sources = web.new_array(&[]);
    let signal = web.to_object(abort::any(web, sources, &[sources.into()])?)?;
    let list = std::mem::take(&mut inner.headers);
    let body = inner.body.take().map(Body::new).unwrap_or_default();
    let referrer = fetching::referrer_for(&inner).unwrap_or_default();
    let made = RequestData {
        inner,
        headers: new_headers(web, list, guard),
        body,
        signal,
        referrer,
        integrity: String::new(),
        keepalive: false,
    };
    Ok(web.new_platform(Interface::named("Request"), made))
}

/// Returns what stops a `Request`.
pub fn signal_of(object: Obj) -> Obj {
    request(&object).signal
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "Headers",
        &[
            call(NEW, |web, proto, args| {
                let made = HeadersData {
                    list: RefCell::default(),
                    guard: Cell::new(Guard::None),
                };
                made.fill(web, args[0])?;
                let interface = Interface::named("Headers");
                Ok(web.new_platform_with(proto, interface, made).into())
            }),
            call(PAIR, |web, this, args| {
                let index = args[0].as_number().unwrap_or(0.0) as usize;
                let list = sorted(&headers(&this).list.borrow());
                Ok(list.get(index).map_or(Value::UNDEFINED, |(name, value)| {
                    let name = web.text(name);
                    web.new_array(&[name, web.text(value)]).into()
                }))
            }),
            call("append", |web, this, args| {
                headers(&this).append(web, &web.string(args[0]), &web.string(args[1]))?;
                Ok(Value::UNDEFINED)
            }),
            call("delete", |web, this, args| {
                let (name, own) = (web.string(args[0]), headers(&this));
                if own.check(web, &name, "")?
                    && (own.guard.get() != Guard::NoCors
                        || [
                            "accept",
                            "accept-language",
                            "content-language",
                            "content-type",
                        ]
                        .iter()
                        .any(|known| known.eq_ignore_ascii_case(&name)))
                {
                    let mut list = own.list.borrow_mut();
                    list.retain(|(known, _)| !known.eq_ignore_ascii_case(&name));
                    own.drop_range(&mut list);
                }
                Ok(Value::UNDEFINED)
            }),
            call("get", |web, this, args| {
                let name = web.string(args[0]);
                if !is_token_text(&name) {
                    return Err(web.fail(ErrorKind::Type, "Invalid header name"));
                }
                let found = joined(&headers(&this).list.borrow(), &name);
                Ok(web.optional(found.as_deref()))
            }),
            call("getSetCookie", |web, this, _| {
                let found = web.new_array(&[]);
                for (name, value) in &*headers(&this).list.borrow() {
                    if name.eq_ignore_ascii_case("set-cookie") {
                        web.push(found, web.text(value));
                    }
                }
                Ok(found.into())
            }),
            call("has", |web, this, args| {
                let name = web.string(args[0]);
                if !is_token_text(&name) {
                    return Err(web.fail(ErrorKind::Type, "Invalid header name"));
                }
                Ok(joined(&headers(&this).list.borrow(), &name)
                    .is_some()
                    .into())
            }),
            call("set", |web, this, args| {
                let (name, value) = (web.string(args[0]), web.string(args[1]));
                let (value, own) = (trim_value(&value), headers(&this));
                if own.check(web, &name, value)?
                    && (own.guard.get() != Guard::NoCors
                        || !name.eq_ignore_ascii_case("range") && is_safe_header(&name, value))
                {
                    let mut list = own.list.borrow_mut();
                    let is_same = |(known, _): &(String, String)| known.eq_ignore_ascii_case(&name);
                    let place = list.iter().position(is_same).unwrap_or(list.len());
                    list.retain(|entry| !is_same(entry));
                    list.insert(place, (name.clone(), value.to_owned()));
                    own.drop_range(&mut list);
                }
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
    (
        "Request Response",
        &[
            call("headers", |_, this, _| Ok(body_of(&this).1.into())),
            call("bodyUsed", |_, this, _| {
                Ok(body_of(&this).0.is_used().into())
            }),
            call("body", |web, this, _| Ok(stream_of(web, this))),
            call("textStream", |web, this, _| {
                body_of(&this).0.check(web)?;
                let stream = match stream_of(web, this).as_object() {
                    Some(stream) => stream,
                    None => streams::bytes::of_bytes(web, &[]),
                };
                streams::transform::decoded(web, stream)
            }),
            call("text", |web, this, _| {
                consume(web, this, |web, _, bytes| Ok(web.text(&from_utf8(bytes))))
            }),
            call("json", |web, this, _| {
                consume(web, this, |web, _, bytes| {
                    let text = web.to_str(web.text(&from_utf8(bytes)))?;
                    js::vm::Vm::parse_json(web, text)
                })
            }),
            call("arrayBuffer", |web, this, _| {
                consume(web, this, |web, _, bytes| web.new_bytes(bytes))
            }),
            call("bytes", |web, this, _| {
                consume(web, this, |web, _, bytes| web.new_byte_array(bytes))
            }),
            call("blob", |web, this, _| {
                consume(web, this, |web, this, bytes| {
                    let kind = mime_of(this).map(|kind| kind.to_string());
                    let blob = Blob::new(bytes.to_vec(), &kind.unwrap_or_default());
                    Ok(web.new_blob(blob).into())
                })
            }),
            call("formData", |web, this, _| consume(web, this, read_form)),
        ],
    ),
    (
        "Request",
        &[
            call(NEW, |web, proto, args| {
                new_request(web, proto, args).map(Value::from)
            }),
            call("method", |web, this, _| {
                Ok(web.text(&request(&this).inner.method))
            }),
            call("url", |web, this, _| {
                Ok(web.text(&request(&this).inner.url.to_string()))
            }),
            call("destination", |web, this, _| {
                Ok(web.text(request(&this).inner.destination))
            }),
            call("referrer", |web, this, _| {
                Ok(web.text(&request(&this).referrer))
            }),
            call("referrerPolicy", |web, this, _| {
                Ok(web.text(&request(&this).inner.policy))
            }),
            call("mode", |web, this, _| {
                Ok(web.text(request(&this).inner.mode.name()))
            }),
            call("credentials", |web, this, _| {
                Ok(web.text(request(&this).inner.credentials.name()))
            }),
            call("cache", |web, this, _| {
                Ok(web.text(&request(&this).inner.cache))
            }),
            call("redirect", |web, this, _| {
                Ok(web.text(request(&this).inner.redirect.name()))
            }),
            call("integrity", |web, this, _| {
                Ok(web.text(&request(&this).integrity))
            }),
            call("keepalive", |_, this, _| {
                Ok(request(&this).keepalive.into())
            }),
            call("isReloadNavigation", |_, this, _| {
                Ok((request(&this).inner.visit == Visit::Reload).into())
            }),
            call("isHistoryNavigation", |_, this, _| {
                Ok((request(&this).inner.visit == Visit::History).into())
            }),
            call("duplex", |web, _, _| Ok(web.text("half"))),
            call("signal", |_, this, _| Ok(request(&this).signal.into())),
            call("clone", |web, this, _| {
                let old = request(&this);
                let body = clone_body(web, &old.body)?;
                let sources = web.new_array(&[old.signal.into()]);
                let signal = abort::any(web, sources, &[sources.into()])?;
                let made = RequestData {
                    inner: old.inner.clone(),
                    headers: clone_headers(web, old.headers),
                    body,
                    signal: web.to_object(signal)?,
                    referrer: old.referrer.clone(),
                    integrity: old.integrity.clone(),
                    keepalive: old.keepalive,
                };
                Ok(web.new_platform(Interface::named("Request"), made).into())
            }),
        ],
    ),
    (
        "Response",
        &[
            call(NEW, |web, proto, args| {
                let body = match args[0].is_nullish() {
                    true => None,
                    false => Some(new_body(web, args[0])?),
                };
                new_response(web, proto, body, args[1])
            }),
            call("error", |web, _, _| {
                let made = ResponseData {
                    kind: "error",
                    url: None,
                    is_redirected: false,
                    status: 0,
                    status_text: String::new(),
                    headers: new_headers(web, Vec::new(), Guard::Immutable),
                    body: Body::default(),
                    hidden: None,
                };
                Ok(web.new_platform(Interface::named("Response"), made).into())
            }),
            call("redirect", |web, _, args| {
                let text = web.string(args[0]);
                let Some(url) = web.resolve_plain_url(web.document(), &text) else {
                    let message = format!("Failed to parse URL from {text}");
                    return Err(web.fail(ErrorKind::Type, &message));
                };
                let status = args[1].as_number().unwrap_or(302.0) as u16;
                if ![301, 302, 303, 307, 308].contains(&status) {
                    return Err(web.fail(ErrorKind::Range, "Invalid status code"));
                }
                let location = vec![("Location".to_owned(), url.to_string())];
                let made = ResponseData {
                    kind: "default",
                    url: None,
                    is_redirected: false,
                    status,
                    status_text: String::new(),
                    headers: new_headers(web, location, Guard::Immutable),
                    body: Body::default(),
                    hidden: None,
                };
                Ok(web.new_platform(Interface::named("Response"), made).into())
            }),
            call("static json", |web, _, args| {
                let text = web.stringify(args[0], Value::UNDEFINED, Value::UNDEFINED)?;
                if text.is_undefined() {
                    let message = "The data is not JSON serializable";
                    return Err(web.fail(ErrorKind::Type, message));
                }
                let kind = Some("application/json".to_owned());
                let proto = web.proto_of_interface(Interface::named("Response"));
                let body = (Body::new(web.string(text).into_bytes()), kind);
                new_response(web, proto, Some(body), args[1])
            }),
            call("type", |web, this, _| Ok(web.text(response(&this).kind))),
            call("url", |web, this, _| {
                let url = response(&this).url.as_ref();
                let url = url.map(|url| url.without_fragment().to_string());
                Ok(web.text(&url.unwrap_or_default()))
            }),
            call("redirected", |_, this, _| {
                Ok(response(&this).is_redirected.into())
            }),
            call("status", |_, this, _| {
                Ok(u32::from(response(&this).status).into())
            }),
            call("ok", |_, this, _| {
                Ok((200..300).contains(&response(&this).status).into())
            }),
            call("statusText", |web, this, _| {
                Ok(web.text(&response(&this).status_text))
            }),
            call("clone", |web, this, _| {
                let old = response(&this);
                let made = ResponseData {
                    kind: old.kind,
                    url: old.url.clone(),
                    is_redirected: old.is_redirected,
                    status: old.status,
                    status_text: old.status_text.clone(),
                    headers: clone_headers(web, old.headers),
                    body: clone_body(web, &old.body)?,
                    hidden: old.hidden.clone(),
                };
                Ok(web.new_platform(Interface::named("Response"), made).into())
            }),
        ],
    ),
    ("Window WorkerGlobalScope", &[call("fetch", fetch)]),
];
