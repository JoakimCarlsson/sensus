//! Requests as WebDriver BiDi shows them, and who holds, changes and collects
//! them.

use crate::failure::{Answer, Failure, fail, invalid};
use crate::state::State;
use crate::wire::Wire;
use json::{Json, object};
use net::websocket::to_base64;
use std::collections::HashMap;
use url::Url;
use web::coding::from_base64;

mod pattern;

use pattern::Pattern;

/// The most a collector may ask to be kept.
const MOST_COLLECTED: f64 = 200_000_000.0;
/// How many requests that are over are remembered.
const MOST_KNOWN: usize = 4096;

/// When a request can be held.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    /// Before it is sent.
    Request,
    /// When a server began to answer.
    Response,
    /// When a server wants a name and password.
    Login,
}

impl Phase {
    /// Returns the name clients use.
    fn name(self) -> &'static str {
        match self {
            Phase::Request => "beforeRequestSent",
            Phase::Response => "responseStarted",
            Phase::Login => "authRequired",
        }
    }

    /// Returns the name of the event that comes with it.
    fn event(self) -> &'static str {
        match self {
            Phase::Request => "network.beforeRequestSent",
            Phase::Response => "network.responseStarted",
            Phase::Login => "network.authRequired",
        }
    }
}

/// Which requests a client holds.
struct Intercept {
    /// Its name.
    id: String,
    /// When they are held.
    phases: Vec<String>,
    /// The windows they are held in; all if there are none.
    contexts: Vec<String>,
    /// The addresses.
    patterns: Vec<Pattern>,
}

/// Who wants bodies to be kept.
struct Collector {
    /// Its name.
    id: String,
    /// What it wants.
    params: Json,
}

/// A request.
#[derive(Default)]
struct Request {
    /// The session of the browser it was seen in.
    target: String,
    /// How often it was led elsewhere before.
    redirects: u32,
    /// What the browser said when it began.
    info: Json,
    /// What was sent to the server.
    extra: Json,
    /// What the browser said when it was held.
    paused: Json,
    /// What the browser said about a server that wants a password.
    login: Json,
    /// The response.
    response: Json,
    /// Whether more is said about the response.
    has_response_extra: bool,
    /// What the server sent.
    response_extra: Json,
    /// What the browser said when the response was held.
    response_paused: Json,
    /// Whether all came.
    is_finished: bool,
    /// Why there is no response.
    error: Option<String>,
    /// Whether it did not go over the network.
    is_cached: bool,
    /// What the browser calls it while it is held.
    hold: String,
    /// Why it is held.
    phase: Option<Phase>,
    /// What the client changed about it.
    changes: Json,
    /// What the client changed about the response.
    response_changes: Json,
    /// The size of its body.
    body_size: f64,
    /// The size of the body of the response on the way.
    encoded: f64,
    /// The size of that body for the page.
    decoded: f64,
    /// The events clients got.
    told: Vec<&'static str>,
}

/// The requests of a session and what happens to them.
#[derive(Default)]
pub struct Network {
    /// The requests by name.
    requests: HashMap<String, Request>,
    /// The names of those that are over, the oldest first.
    over: std::collections::VecDeque<String>,
    /// Which are held.
    intercepts: Vec<Intercept>,
    /// Who wants bodies.
    collectors: Vec<Collector>,
    /// What collectors have: the request, the kind of body and their names.
    collected: Vec<(String, &'static str, Vec<String>)>,
}

/// Returns the first of some values that is there.
fn first<'j>(values: &[&'j Json]) -> &'j Json {
    let mut values = values.iter();
    values
        .find(|value| !value.is_null())
        .copied()
        .unwrap_or(&Json::Null)
}

/// Returns headers for clients.
fn show_headers(headers: &Json) -> Json {
    let shown = headers.members().iter().flat_map(|(name, value)| {
        let value = value.as_str().unwrap_or("");
        let lines: Vec<&str> = match name.eq_ignore_ascii_case("set-cookie") {
            true => value.split('\n').collect(),
            false => vec![value],
        };
        lines
            .into_iter()
            .map(|line| object! { "name": name.clone(), "value": object! { "type": "string", "value": line } })
            .collect::<Vec<_>>()
    });
    Json::Array(shown.collect())
}

/// Adds members of another object to one, without regard to case.
fn merge_headers(headers: &mut Json, other: &Json) {
    for (name, value) in other.members() {
        let known = headers.members().iter();
        let mut known = known.filter(|(known, _)| known.eq_ignore_ascii_case(name));
        let old = known.next().map(|(known, _)| known.clone());
        headers.set(old.as_deref().unwrap_or(name), value.clone());
    }
}

/// Returns how many bytes headers take.
fn size_of_headers(headers: &Json) -> usize {
    let lines = headers.items().iter().map(|header| {
        let name = header.get("name").as_str().map_or(0, str::len);
        let value = header
            .get("value")
            .get("value")
            .as_str()
            .map_or(0, str::len);
        name + value + 4
    });
    lines.sum()
}

/// Returns the bytes a client gave, as text of base64.
fn to_body(bytes: &Json) -> Option<String> {
    let value = bytes.get("value").as_str()?;
    Some(match bytes.get("type").as_str() {
        Some("base64") => value.to_owned(),
        _ => to_base64(value.as_bytes()),
    })
}

/// Returns the text of bytes a client gave.
pub fn to_text(bytes: &Json) -> String {
    let value = bytes.get("value").as_str().unwrap_or("");
    match bytes.get("type").as_str() {
        Some("base64") => {
            let bytes = from_base64(value.as_bytes()).unwrap_or_default();
            String::from_utf8_lossy(&bytes).into_owned()
        }
        _ => value.to_owned(),
    }
}

/// Describes a cookie for clients.
pub fn show_cookie(cookie: &Json) -> Json {
    let same_site = match cookie.get("sameSite").as_str() {
        Some("Strict") => "strict",
        Some("Lax") => "lax",
        Some(_) => "none",
        None => "none",
    };
    let mut shown = object! {
        "name": cookie.get("name").clone(),
        "value": object! { "type": "string", "value": cookie.get("value").clone() },
        "domain": cookie.get("domain").clone(),
        "path": cookie.get("path").clone(),
        "size": cookie.get("size").clone(),
        "httpOnly": cookie.get("httpOnly").clone(),
        "secure": cookie.get("secure").clone(),
        "sameSite": same_site,
    };
    if let Some(expires) = cookie.get("expires").as_f64().filter(|time| *time >= 0.0) {
        shown.set("expiry", expires.round());
    }
    for (name, own) in [
        ("goog:session", "session"),
        ("goog:priority", "priority"),
        ("goog:sourceScheme", "sourceScheme"),
        ("goog:sourcePort", "sourcePort"),
        ("goog:partitionKey", "partitionKey"),
    ] {
        if !cookie.get(own).is_null() {
            shown.set(name, cookie.get(own).clone());
        }
    }
    shown
}

/// Returns a time after the beginning, or zero if it did not happen.
fn after(timing: &Json, name: &str, offset: f64) -> f64 {
    let time = timing.get(name).as_f64().unwrap_or(0.0);
    match time <= 0.0 || time + offset <= 0.0 {
        true => 0.0,
        false => time + offset,
    }
}

impl Request {
    /// Returns the address with its fragment.
    fn url(&self) -> Option<String> {
        let own = self.info.get("request");
        let fragment = first(&[
            own.get("urlFragment"),
            self.paused.get("request").get("urlFragment"),
        ]);
        let url = first(&[
            self.response_paused.get("request").get("url"),
            self.changes.get("url"),
            self.response.get("url"),
            self.login.get("request").get("url"),
            own.get("url"),
            self.paused.get("request").get("url"),
        ]);
        let url = url.as_str()?;
        Some(format!("{url}{}", fragment.as_str().unwrap_or("")))
    }

    /// Returns the frame it belongs to.
    fn context(&self) -> Option<&str> {
        let frame = first(&[
            self.response_paused.get("frameId"),
            self.info.get("frameId"),
            self.paused.get("frameId"),
            self.login.get("frameId"),
        ]);
        frame.as_str()
    }

    /// Returns the status of the response.
    fn status(&self) -> &Json {
        first(&[
            self.response_changes.get("statusCode"),
            self.response_paused.get("responseStatusCode"),
            self.response_extra.get("statusCode"),
            self.response.get("status"),
        ])
    }

    /// Returns the headers for clients.
    fn headers(&self) -> Json {
        let changed = self.changes.get("headers");
        if !changed.is_null() {
            let mut joined: Vec<(String, String)> = Vec::new();
            for header in changed.items() {
                let name = header.get("name").as_str().unwrap_or("");
                let value = to_text(header.get("value"));
                match joined.iter_mut().find(|(known, _)| known == name) {
                    Some((_, text)) => {
                        text.push('\n');
                        text.push_str(&value);
                    }
                    None => joined.push((name.to_owned(), value)),
                }
            }
            let joined = joined.into_iter();
            return show_headers(&Json::Object(
                joined.map(|(name, value)| (name, value.into())).collect(),
            ));
        }
        let mut headers = object! {};
        for part in [
            self.info.get("request").get("headers"),
            self.paused.get("request").get("headers"),
            self.extra.get("headers"),
        ] {
            merge_headers(&mut headers, part);
        }
        show_headers(&headers)
    }

    /// Returns the cookies that are sent.
    fn cookies(&self) -> Json {
        let source = match self.extra.is_null() {
            true => self.paused.get("associatedCookies"),
            false => self.extra.get("associatedCookies"),
        };
        let shown = source.items().iter();
        let shown = shown.filter(|one| one.get("blockedReasons").items().is_empty());
        Json::Array(shown.map(|one| show_cookie(one.get("cookie"))).collect())
    }

    /// Returns when things happened.
    fn timings(&self) -> Json {
        let timing = self.response.get("timing");
        let begin = self.info.get("timestamp").as_f64().unwrap_or(0.0);
        let sent = timing.get("requestTime").as_f64().unwrap_or(0.0);
        let offset = if sent > begin { sent - begin } else { 0.0 };
        let wall = self.info.get("wallTime").as_f64().unwrap_or(0.0);
        let mut shown = object! {
            "timeOrigin": (wall * 1000.0).round(),
            "requestTime": 0, "redirectStart": 0, "redirectEnd": 0,
        };
        for (name, own) in [
            ("fetchStart", "workerFetchStart"),
            ("dnsStart", "dnsStart"),
            ("dnsEnd", "dnsEnd"),
            ("connectStart", "connectStart"),
            ("connectEnd", "connectEnd"),
            ("tlsStart", "sslStart"),
            ("requestStart", "sendStart"),
            ("responseStart", "receiveHeadersStart"),
            ("responseEnd", "receiveHeadersEnd"),
        ] {
            shown.set(name, after(timing, own, offset));
        }
        shown
    }

    /// Describes the request.
    fn show(&self, id: &str) -> Json {
        let own = self.info.get("request");
        let headers = self.headers();
        let kind = self.info.get("type").as_str().unwrap_or("");
        let is_parsed = self.info.get("initiator").get("type").as_str() == Some("parser");
        let destination = match kind {
            "Script" => "script",
            "Stylesheet" => "style",
            "Image" => "image",
            "Document" if is_parsed => "iframe",
            "Document" => "document",
            _ => "",
        };
        let asker = self.info.get("initiator").get("url").as_str();
        let is_styled = asker != self.info.get("documentURL").as_str();
        let initiator = match kind {
            "Document" if is_parsed => Some("iframe"),
            "Font" | "Image" if is_parsed && is_styled => Some("css"),
            "Font" if is_parsed => Some("font"),
            "Image" if is_parsed => Some("img"),
            "Script" if is_parsed => Some("script"),
            "Stylesheet" if is_parsed => Some("link"),
            "Fetch" => Some("fetch"),
            _ => None,
        };
        let method = first(&[
            self.changes.get("method"),
            own.get("method"),
            self.paused.get("request").get("method"),
            self.login.get("request").get("method"),
        ]);
        object! {
            "request": id,
            "url": self.url().unwrap_or_default(),
            "method": method.clone(),
            "headersSize": size_of_headers(&headers),
            "headers": headers,
            "cookies": self.cookies(),
            "bodySize": self.body_size,
            "destination": destination,
            "initiatorType": initiator,
            "timings": self.timings(),
            "goog:postData": own.get("postData").clone(),
            "goog:hasPostData": own.get("hasPostData").as_bool().unwrap_or(false),
            "goog:resourceType": kind,
            "goog:resourceInitiator": self.info.get("initiator").clone(),
        }
    }

    /// Describes the response.
    fn show_response(&self) -> Json {
        let mut raw = self.response.get("headers").clone();
        if raw.is_null() {
            raw = object! {};
        }
        merge_headers(&mut raw, self.response_extra.get("headers"));
        let headers = match self.response_changes.get("headers") {
            Json::Null => show_headers(&raw),
            changed => changed.clone(),
        };
        let phrase = [
            self.response.get("statusText"),
            self.response_paused.get("responseStatusText"),
        ];
        let phrase = phrase.iter().filter_map(|text| text.as_str());
        let phrase = phrase.filter(|text| !text.is_empty()).map(str::to_owned);
        let status = self.status().as_f64().unwrap_or(-1.0);
        let mut shown = object! {
            "url": self.url().unwrap_or_default(),
            "protocol": self.response.get("protocol").as_str().unwrap_or(""),
            "status": status,
            "statusText": phrase.into_iter().next().unwrap_or_default(),
            "fromCache": self.is_cached || self.response.get("fromDiskCache").as_bool() == Some(true),
            "headersSize": size_of_headers(&show_headers(&raw)),
            "headers": headers,
            "mimeType": self.response.get("mimeType").as_str().unwrap_or(""),
            "bytesReceived": self.encoded,
            "bodySize": self.encoded,
            "content": object! { "size": self.decoded },
        };
        if !self.response.is_null() && (status == 401.0 || status == 407.0) {
            let wanted = if status == 401.0 {
                "www-authenticate"
            } else {
                "proxy-authenticate"
            };
            let own = raw.members().iter();
            let own = own.filter(|(name, _)| name.eq_ignore_ascii_case(wanted));
            let challenges = own.map(|(_, value)| {
                let text = value.as_str().unwrap_or("");
                let realm = text.split_once("realm=\"").map_or("", |(_, rest)| rest);
                object! {
                    "scheme": text.split(' ').next().unwrap_or(""),
                    "realm": realm.rsplit_once('"').map_or("", |(realm, _)| realm),
                }
            });
            shown.set("authChallenges", Json::Array(challenges.collect()));
        }
        if !self.response.get("securityDetails").is_null() {
            let details = self.response.get("securityDetails").clone();
            shown.set("goog:securityDetails", details);
        }
        shown
    }

    /// Notes the size of the body.
    fn measure(&mut self) {
        let own = self.info.get("request");
        if !self.changes.get("bodySize").is_null() {
            self.body_size = self.changes.get("bodySize").as_f64().unwrap_or(0.0);
        } else if !own.get("postDataEntries").is_null() {
            let entries = own.get("postDataEntries").items().iter();
            let sizes = entries.filter_map(|entry| {
                let bytes = entry.get("bytes").as_str()?;
                Some(from_base64(bytes.as_bytes())?.len())
            });
            self.body_size = sizes.sum::<usize>() as f64;
        }
    }
}

/// Checks the values of headers a client gave.
fn check_headers(headers: &Json) -> Result<(), Failure> {
    for header in headers.items() {
        let name = header.get("name").as_str().unwrap_or("");
        if name.is_empty() || !name.bytes().all(is_letter) {
            return invalid(format!("Invalid header name: {name}"));
        }
        let value = to_text(header.get("value"));
        if value != value.trim() || value.contains(['\n', '\0']) {
            return invalid(format!("Header value '{value}' is not acceptable value"));
        }
    }
    Ok(())
}

/// Reports whether a byte can be part of the name of a method or header.
fn is_letter(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte)
}

/// Returns headers a client wants with every request as an object.
///
/// # Errors
///
/// Fails when one cannot be sent.
pub fn join_headers(headers: &Json) -> Answer {
    let mut joined = object! {};
    for header in headers.items() {
        let name = header.get("name").as_str().unwrap_or("");
        let value = header.get("value");
        if value.get("type").as_str() != Some("string") {
            return fail(
                "unsupported operation",
                "Only string headers values are supported",
            );
        }
        let text = value.get("value").as_str().unwrap_or("");
        if name.is_empty() || name.contains(|sign: char| " \t\n\"(),/:;<=>?@[\\]{}".contains(sign))
        {
            return invalid(format!("Header name '{name}' is not acceptable"));
        }
        if text.trim() != text || text.contains(['\r', '\n', '\0']) {
            return invalid(format!("Header value '{text}' is not acceptable value"));
        }
        joined.set(name, text);
    }
    Ok(joined)
}

/// Returns headers for the browser.
fn to_headers(headers: &Json) -> Json {
    let headers = headers.items().iter().map(|header| {
        object! { "name": header.get("name").clone(), "value": to_text(header.get("value")) }
    });
    Json::Array(headers.collect())
}

/// Writes a cookie a client gave as a server would.
fn write_cookie(cookie: &Json) -> String {
    let name = cookie.get("name").as_str().unwrap_or("");
    let mut text = format!("{name}={}", to_text(cookie.get("value")));
    for (key, attribute) in [
        ("domain", "Domain"),
        ("expiry", "Expires"),
        ("path", "Path"),
        ("sameSite", "SameSite"),
    ] {
        if let Some(value) = cookie.get(key).as_str() {
            text.push_str(&format!("; {attribute}={value}"));
        }
    }
    if let Some(age) = cookie.get("maxAge").as_i64() {
        text.push_str(&format!("; Max-Age={age}"));
    }
    for (key, attribute) in [("httpOnly", "HttpOnly"), ("secure", "Secure")] {
        if cookie.get(key).as_bool() == Some(true) {
            text.push_str(&format!("; {attribute}"));
        }
    }
    text
}

/// Returns the headers of a response with cookies a client gave.
fn with_cookies(headers: &Json, cookies: &Json) -> Json {
    let mut all: Vec<Json> = headers.items().to_vec();
    for cookie in cookies.items() {
        let value = object! { "type": "string", "value": write_cookie(cookie) };
        all.push(object! { "name": "Set-Cookie", "value": value });
    }
    Json::Array(all)
}

impl State {
    /// Returns the stages requests of a window are held in: before they are
    /// sent, when they are answered and when a password is wanted.
    pub fn stages_for(&self, window: &str) -> [bool; 3] {
        let mut stages = [false; 3];
        for own in &self.network.intercepts {
            if !own.contexts.is_empty() && !own.contexts.iter().any(|known| known == window) {
                continue;
            }
            for (stage, phase) in
                stages
                    .iter_mut()
                    .zip([Phase::Request, Phase::Response, Phase::Login])
            {
                *stage |= own.phases.iter().any(|known| known == phase.name());
            }
        }
        stages
    }

    /// Lets the browser hold requests as clients want now. It goes on holding
    /// them as long as a client has to decide about one, which it would let go
    /// otherwise.
    pub fn update_holds(&mut self, wire: &Wire) {
        let pages = self.targets.iter().filter(|target| target.kind == "page");
        let wanted: Vec<(String, [bool; 3])> = pages
            .map(|target| (target.session.clone(), self.stages_for(&target.id)))
            .collect();
        for (session, stages) in wanted {
            let mut targets = self.targets.iter_mut();
            let target = targets.find(|target| target.session == session);
            let Some(target) = target.filter(|target| target.stages != stages) else {
                continue;
            };
            if stages == [false; 3] {
                let mut requests = self.network.requests.values();
                if !requests.any(|own| own.target == session && own.phase.is_some()) {
                    target.stages = stages;
                    wire.tell(&session, "Fetch.disable", object! {});
                }
                continue;
            }
            target.stages = stages;
            let mut patterns = Vec::new();
            if stages[0] || stages[2] {
                patterns.push(object! { "urlPattern": "*", "requestStage": "Request" });
            }
            if stages[1] {
                patterns.push(object! { "urlPattern": "*", "requestStage": "Response" });
            }
            let params = object! {
                "patterns": Json::Array(patterns), "handleAuthRequests": stages[2],
            };
            wire.tell(&session, "Fetch.enable", params);
        }
    }

    /// Returns the name of the window a request belongs to.
    fn window_of_request(&self, request: &Request) -> Option<String> {
        if let Some(context) = request.context()
            && let Some(top) = self.top_of(context)
        {
            return Some(top.to_owned());
        }
        let mut targets = self.targets.iter();
        let target = targets.find(|target| target.session == request.target)?;
        match &target.frame {
            Some(frame) => self.top_of(frame).map(str::to_owned),
            None => Some(target.id.clone()),
        }
    }

    /// Returns the names of those that hold a request in a phase.
    fn holders(&self, request: &Request, phase: Phase) -> Vec<String> {
        let Some(address) = request.url() else {
            return Vec::new();
        };
        if self.network.intercepts.is_empty() || address.starts_with("data:") || request.is_cached {
            return Vec::new();
        }
        let window = self.window_of_request(request);
        if !self.is_wanted(phase.event(), window.as_deref()) {
            return Vec::new();
        }
        let Some(url) = Url::parse(&address, None) else {
            return Vec::new();
        };
        let fits = |own: &&Intercept| {
            own.phases.iter().any(|known| known == phase.name())
                && (own.contexts.is_empty()
                    || window
                        .as_ref()
                        .is_some_and(|window| own.contexts.contains(window)))
                && (own.patterns.is_empty() || own.patterns.iter().any(|one| one.fits(&url)))
        };
        let own = self.network.intercepts.iter().filter(fits);
        own.map(|own| own.id.clone()).collect()
    }

    /// Changes a request, which is made if it is not known.
    fn with_request(&mut self, id: &str, target: &str, change: impl FnOnce(&mut Request)) {
        let known = self.network.requests.entry(id.to_owned());
        let request = known.or_insert_with(|| Request {
            target: target.to_owned(),
            ..Request::default()
        });
        target.clone_into(&mut request.target);
        change(request);
    }

    /// Takes an event about requests.
    pub fn on_network(&mut self, wire: &Wire, target: &str, method: &str, params: Json) {
        if method == "Fetch.requestPaused" {
            return self.request_paused(wire, target, params);
        }
        if method == "Fetch.authRequired" {
            return self.login_wanted(wire, target, params);
        }
        let Some(id) = params.get("requestId").as_str().map(str::to_owned) else {
            return;
        };
        let is_known = self.network.requests.contains_key(&id);
        match method {
            "Network.requestWillBeSent" => {
                let mut params = params;
                let asker = params.get("initiator").get("requestId").as_str();
                let asker = asker.and_then(|asker| self.network.requests.get(asker));
                let frame = asker.and_then(|asker| asker.context().map(str::to_owned));
                if let Some(frame) = frame.filter(|_| params.get("frameId").is_null()) {
                    params.set("frameId", frame);
                }
                let known = self.network.requests.get(&id);
                let is_redirect = known.is_some_and(|known| !known.info.is_null());
                let mut redirects = known.map_or(0, |known| known.redirects);
                if is_redirect {
                    let response = params.get("redirectResponse").clone();
                    self.with_request(&id, target, |request| {
                        request.has_response_extra = false;
                        request.response = response;
                    });
                    self.tell_request(&id, true);
                    self.network.requests.remove(&id);
                    redirects += 1;
                }
                self.with_request(&id, target, |request| {
                    request.info = params;
                    request.redirects = redirects;
                    request.measure();
                });
                self.collect(&id, "request");
                self.tell_request(&id, false);
            }
            "Network.requestWillBeSentExtraInfo" => {
                self.with_request(&id, target, |request| {
                    request.extra = params;
                    request.measure();
                });
                self.tell_request(&id, false);
            }
            "Network.responseReceivedExtraInfo" => {
                self.with_request(&id, target, |request| request.response_extra = params);
                self.tell_request(&id, false);
            }
            "Network.responseReceived" => {
                self.with_request(&id, target, |request| {
                    request.has_response_extra = params.get("hasExtraInfo").as_bool() == Some(true);
                    let response = params.get("response").clone();
                    request.encoded = response.get("encodedDataLength").as_f64().unwrap_or(0.0);
                    request.response = response;
                });
                self.collect(&id, "response");
                self.tell_request(&id, false);
            }
            "Network.requestServedFromCache" => {
                self.with_request(&id, target, |request| request.is_cached = true);
                self.tell_request(&id, false);
            }
            "Network.dataReceived" if is_known => self.with_request(&id, target, |request| {
                let read = |name: &str| params.get(name).as_f64().unwrap_or(0.0);
                request.decoded += read("dataLength");
                request.encoded += read("encodedDataLength");
            }),
            "Network.loadingFinished" if is_known => {
                self.with_request(&id, target, |request| {
                    request.is_finished = true;
                    let size = params.get("encodedDataLength").as_f64();
                    request.encoded = size.unwrap_or(request.encoded);
                });
                self.tell_request(&id, false);
                self.request_over(&id);
            }
            "Network.loadingFailed" => {
                let why = params.get("errorText").as_str().unwrap_or("").to_owned();
                if self.network.over.contains(&id) {
                    return self.request_failed(&id, &why);
                }
                self.with_request(&id, target, |request| {
                    request.error = Some(why.clone());
                    request.phase = None;
                });
                self.update_holds(wire);
                self.tell_request(&id, false);
                self.tell_failed(&id);
                self.request_failed(&id, &why);
                self.request_over(&id);
            }
            _ => {}
        }
    }

    /// Notes that a request is over and forgets the oldest ones.
    fn request_over(&mut self, id: &str) {
        let network = &mut self.network;
        network.over.push_back(id.to_owned());
        while network.over.len() > MOST_KNOWN {
            if let Some(old) = network.over.pop_front() {
                network.requests.remove(&old);
                network.collected.retain(|(known, ..)| *known != old);
            }
        }
    }

    /// Notes that the browser holds a request or response.
    fn request_paused(&mut self, wire: &Wire, target: &str, params: Json) {
        let hold = params.get("requestId").as_str().unwrap_or("").to_owned();
        let id = params.get("networkId").as_str().unwrap_or(&hold).to_owned();
        let is_response = !params.get("responseStatusCode").is_null();
        self.with_request(&id, target, |request| {
            request.hold.clone_from(&hold);
            match is_response {
                true => request.response_paused = params,
                false => request.paused = params,
            }
        });
        let phase = if is_response {
            Phase::Response
        } else {
            Phase::Request
        };
        let request = &self.network.requests[&id];
        let is_held =
            !request.told.contains(&phase.event()) && !self.holders(request, phase).is_empty();
        if is_held {
            self.with_request(&id, target, |request| request.phase = Some(phase));
        } else {
            let method = match is_response {
                true => "Fetch.continueResponse",
                false => "Fetch.continueRequest",
            };
            wire.tell(target, method, object! { "requestId": hold });
        }
        self.tell_request(&id, false);
    }

    /// Notes that a server wants a name and password.
    fn login_wanted(&mut self, wire: &Wire, target: &str, params: Json) {
        let hold = params.get("requestId").as_str().unwrap_or("").to_owned();
        let id = params.get("networkId").as_str().unwrap_or(&hold).to_owned();
        let response = params.get("response").clone();
        self.with_request(&id, target, |request| {
            request.hold.clone_from(&hold);
            request.login = params;
            if request.response.is_null() {
                request.response = response;
            }
        });
        let is_held = !self
            .holders(&self.network.requests[&id], Phase::Login)
            .is_empty();
        if is_held {
            self.with_request(&id, target, |request| request.phase = Some(Phase::Login));
            self.tell_request(&id, false);
        } else {
            let params = object! {
                "requestId": hold, "authChallengeResponse": object! { "response": "Default" },
            };
            wire.tell(target, "Fetch.continueWithAuth", params);
        }
        let mut shown = self.show_base(&id, Some(Phase::Login));
        shown.set("response", self.network.requests[&id].show_response());
        self.tell_phase(&id, "network.authRequired", shown);
    }

    /// Describes what all events about a request say.
    fn show_base(&self, id: &str, phase: Option<Phase>) -> Json {
        let request = &self.network.requests[id];
        let context = request.context().map(str::to_owned);
        let is_visit = request.info.get("loaderId").as_str() == Some(id);
        let known = context
            .as_deref()
            .and_then(|context| self.context(context).ok());
        let navigation = known
            .filter(|_| is_visit)
            .and_then(|known| known.navigation());
        let wall = request.info.get("wallTime").as_f64().unwrap_or(0.0);
        let mut targets = self.targets.iter();
        let user = targets.find(|target| target.session == request.target);
        let mut shown = object! {
            "context": context,
            "navigation": navigation,
            "redirectCount": request.redirects,
            "request": request.show(id),
            "timestamp": (wall * 1000.0).round(),
            "userContext": user.map(|target| target.user.clone()),
            "isBlocked": false,
        };
        if let Some(phase) = phase {
            let holders = self.holders(request, phase);
            if !holders.is_empty() {
                shown.set("isBlocked", true);
                shown.set("intercepts", holders);
            }
        }
        shown
    }

    /// Tells clients something about a request, once unless it is about a
    /// password.
    fn tell_phase(&mut self, id: &str, event: &'static str, params: Json) {
        let Some(request) = self.network.requests.get_mut(id) else {
            return;
        };
        if request.told.contains(&event) && event != "network.authRequired" {
            return;
        }
        request.told.push(event);
        let is_icon = request
            .info
            .get("request")
            .get("url")
            .as_str()
            .is_some_and(|url| url.ends_with("/favicon.ico"));
        let context = request.context().map(str::to_owned);
        if !is_icon {
            self.emit(event, context.as_deref(), params);
        }
    }

    /// Tells clients that there will be no response.
    fn tell_failed(&mut self, id: &str) {
        let Some(why) = self.network.requests[id].error.clone() else {
            return;
        };
        let mut shown = self.show_base(id, None);
        shown.set("errorText", why);
        self.tell_phase(id, "network.fetchError", shown);
    }

    /// Tells clients what is known about a request and not told yet.
    fn tell_request(&mut self, id: &str, is_redirected: bool) {
        let request = &self.network.requests[id];
        let is_plain =
            request.is_cached || request.url().is_some_and(|url| url.starts_with("data:"));
        let has_response = !request.response.is_null();
        let is_held = |phase: Phase| !self.holders(request, phase).is_empty();
        let has_extra = is_redirected
            || request.error.is_some()
            || is_plain
            || !request.extra.is_null()
            || is_held(Phase::Login)
            || has_response && !request.has_response_extra;
        let is_ready = match is_held(Phase::Request) {
            true => !request.paused.is_null(),
            false => has_extra,
        };
        let waits_for_response = is_held(Phase::Response);
        let has_pause = !request.response_paused.is_null();
        let has_response_extra =
            !request.response_extra.is_null() || request.is_cached || !request.has_response_extra;
        let is_over = request.error.is_some() || request.is_finished || is_redirected;
        let can_begin = !request.info.is_null() && is_ready;
        if can_begin && !request.told.contains(&"network.beforeRequestSent") {
            let mut shown = self.show_base(id, Some(Phase::Request));
            let given = self.network.requests[id].info.get("initiator");
            let kind = match given.get("type").as_str() {
                Some(kind @ ("parser" | "script" | "preflight")) => kind,
                _ => "other",
            };
            let mut initiator = object! { "type": kind };
            for (name, own) in [
                ("columnNumber", "columnNumber"),
                ("lineNumber", "lineNumber"),
                ("stackTrace", "stack"),
                ("request", "requestId"),
            ] {
                if !given.get(own).is_null() {
                    initiator.set(name, given.get(own).clone());
                }
            }
            shown.set("initiator", initiator);
            self.tell_phase(id, "network.beforeRequestSent", shown);
        }
        let begins_response = has_response || waits_for_response && has_pause;
        let is_told = |state: &State, event: &str| {
            state.network.requests[id]
                .told
                .iter()
                .any(|known| *known == event)
        };
        if begins_response && !is_told(self, "network.responseStarted") {
            let mut shown = self.show_base(id, Some(Phase::Response));
            shown.set("response", self.network.requests[id].show_response());
            self.tell_phase(id, "network.responseStarted", shown);
        }
        let is_complete =
            has_response && has_response_extra && (!waits_for_response || has_pause) && is_over;
        if is_complete && !is_told(self, "network.responseCompleted") {
            let mut shown = self.show_base(id, None);
            shown.set("response", self.network.requests[id].show_response());
            self.tell_phase(id, "network.responseCompleted", shown);
        }
    }

    /// Lets collectors have a body.
    fn collect(&mut self, id: &str, kind: &'static str) {
        if self.network.collectors.is_empty() {
            return;
        }
        let request = &self.network.requests[id];
        let window = self.window_of_request(request);
        let mut targets = self.targets.iter();
        let user = targets.find(|target| target.session == request.target);
        let user = user.map(|target| target.user.as_str());
        let size = if kind == "request" {
            request.body_size
        } else {
            request.encoded
        };
        let has = |list: &Json, name: Option<&str>| {
            list.is_null()
                || name
                    .is_some_and(|name| list.items().iter().any(|one| one.as_str() == Some(name)))
        };
        let wants = |own: &&Collector| {
            let params = &own.params;
            has(params.get("userContexts"), user)
                && has(params.get("contexts"), window.as_deref())
                && has(params.get("dataTypes"), Some(kind))
                && params
                    .get("maxEncodedDataSize")
                    .as_f64()
                    .is_some_and(|most| size <= most)
        };
        let own = self.network.collectors.iter().filter(wants);
        let own: Vec<String> = own.map(|own| own.id.clone()).collect();
        self.network
            .collected
            .retain(|(known, of, _)| known != id || *of != kind);
        if !own.is_empty() {
            self.network.collected.push((id.to_owned(), kind, own));
        }
    }

    /// Checks windows a command about requests is for.
    fn check_windows(&self, contexts: &Json) -> Result<Vec<String>, Failure> {
        let mut found = Vec::new();
        for context in contexts.items() {
            let context = self.window(context.as_str().unwrap_or(""))?;
            found.push(context.id.clone());
        }
        Ok(found)
    }

    /// Runs `network.addIntercept`.
    pub fn add_intercept(&mut self, wire: &Wire, params: &Json) -> Answer {
        let contexts = self.check_windows(params.get("contexts"))?;
        let patterns = params.get("urlPatterns").items().iter();
        let patterns: Result<Vec<Pattern>, Failure> = patterns.map(Pattern::read).collect();
        let phases = params.get("phases").items().iter();
        let id = web::random::uuid();
        self.network.intercepts.push(Intercept {
            id: id.clone(),
            phases: phases
                .filter_map(|phase| phase.as_str().map(str::to_owned))
                .collect(),
            contexts,
            patterns: patterns?,
        });
        self.update_holds(wire);
        Ok(object! { "intercept": id })
    }

    /// Runs `network.removeIntercept`.
    pub fn remove_intercept(&mut self, wire: &Wire, params: &Json) -> Answer {
        let id = params.get("intercept").as_str().unwrap_or("");
        let mut intercepts = self.network.intercepts.iter();
        let Some(at) = intercepts.position(|own| own.id == id) else {
            return fail(
                "no such intercept",
                format!("Intercept '{id}' does not exist."),
            );
        };
        self.network.intercepts.remove(at);
        self.update_holds(wire);
        Ok(object! {})
    }

    /// Returns the name of a request that is held in one of some phases.
    fn held(&self, params: &Json, phases: &[Phase]) -> Result<String, Failure> {
        let id = params.get("request").as_str().unwrap_or("");
        let Some(request) = self.network.requests.get(id) else {
            let why = format!("Network request with ID '{id}' doesn't exist");
            return fail("no such request", why);
        };
        match request.phase {
            None => {
                let why = format!("No blocked request found for network id '{id}'");
                fail("no such request", why)
            }
            Some(phase) if !phases.contains(&phase) => {
                let name = phase.name();
                invalid(format!(
                    "Blocked request for network id '{id}' is in '{name}' phase"
                ))
            }
            Some(_) => Ok(id.to_owned()),
        }
    }

    /// Leaves a request alone that waits for a password the user is asked for.
    ///
    /// # Errors
    ///
    /// Fails when it does not wait for one.
    pub fn leave_login(&mut self, params: &Json) -> Answer {
        let id = self.held(params, &[Phase::Login])?;
        self.network
            .requests
            .get_mut(&id)
            .expect("it was found")
            .phase = None;
        Ok(object! {})
    }

    /// Lets a request that is held go on with a command of the browser, whose
    /// session and content are returned.
    fn let_go(
        &mut self,
        id: &str,
        method: &'static str,
        mut params: Json,
    ) -> (String, &'static str, Json) {
        let request = self.network.requests.get_mut(id).expect("it was found");
        params.set("requestId", request.hold.clone());
        request.phase = None;
        (request.target.clone(), method, params)
    }

    /// Returns the command for one of those that let a request go on.
    ///
    /// # Errors
    ///
    /// Fails when it is not held or the changes make no sense.
    pub fn release_request(
        &mut self,
        method: &str,
        params: &Json,
    ) -> Result<(String, &'static str, Json), Failure> {
        let headers = params.get("headers");
        let cookies = params.get("cookies");
        let login = |response: &str, given: &Json| {
            let mut answer = object! { "response": response };
            for name in ["username", "password"] {
                if !given.get(name).is_null() {
                    answer.set(name, given.get(name).clone());
                }
            }
            object! { "authChallengeResponse": answer }
        };
        match method {
            "network.continueRequest" => {
                if let Some(url) = params.get("url").as_str()
                    && Url::parse(url, None).is_none()
                {
                    return invalid(format!("Invalid URL '{url}'"));
                }
                if let Some(name) = params.get("method").as_str()
                    && (name.is_empty() || !name.bytes().all(is_letter))
                {
                    return invalid(format!("Method '{name}' is invalid."));
                }
                check_headers(headers)?;
                let id = self.held(params, &[Phase::Request])?;
                let mut sent = object! {};
                let mut changes = object! {};
                for name in ["url", "method"] {
                    if !params.get(name).is_null() {
                        sent.set(name, params.get(name).clone());
                        changes.set(name, params.get(name).clone());
                    }
                }
                if let Some(body) = to_body(params.get("body")) {
                    let size = from_base64(body.as_bytes()).map_or(0, |bytes| bytes.len());
                    sent.set("postData", body);
                    changes.set("bodySize", size);
                }
                let mut all = match headers {
                    Json::Null if cookies.is_null() => Json::Null,
                    Json::Null => self.network.requests[&id].headers(),
                    headers => headers.clone(),
                };
                if !cookies.is_null() {
                    let pairs = cookies.items().iter().map(|cookie| {
                        let name = cookie.get("name").as_str().unwrap_or("");
                        format!("{name}={}", to_text(cookie.get("value")))
                    });
                    let text = pairs.collect::<Vec<_>>().join(";");
                    if let Json::Array(items) = &mut all {
                        items.retain(|header| {
                            let name = header.get("name").as_str().unwrap_or("");
                            !name.eq_ignore_ascii_case("cookie")
                        });
                        let value = object! { "type": "string", "value": text };
                        items.push(object! { "name": "Cookie", "value": value });
                    }
                }
                if !all.is_null() {
                    sent.set("headers", to_headers(&all));
                    changes.set("headers", all);
                }
                let request = self.network.requests.get_mut(&id).expect("it was found");
                request.changes = changes;
                request.measure();
                Ok(self.let_go(&id, "Fetch.continueRequest", sent))
            }
            "network.continueResponse" => {
                check_headers(headers)?;
                let id = self.held(params, &[Phase::Login, Phase::Response])?;
                if self.network.requests[&id].phase == Some(Phase::Login) {
                    let sent = login("ProvideCredentials", params.get("credentials"));
                    return Ok(self.let_go(&id, "Fetch.continueWithAuth", sent));
                }
                let held = self.network.requests[&id].response_paused.clone();
                let status = first(&[params.get("statusCode"), held.get("responseStatusCode")]);
                let phrase = first(&[params.get("reasonPhrase"), held.get("responseStatusText")]);
                let mut sent =
                    object! { "responseCode": status.clone(), "responsePhrase": phrase.clone() };
                let mut changes = object! {};
                if !params.get("statusCode").is_null() {
                    changes.set("statusCode", status.clone());
                }
                if headers.is_null() && cookies.is_null() {
                    sent.set("responseHeaders", held.get("responseHeaders").clone());
                } else {
                    let own: Vec<Json> = match headers {
                        Json::Null => held
                            .get("responseHeaders")
                            .items()
                            .iter()
                            .map(|header| {
                                let value = header.get("value").clone();
                                let value = object! { "type": "string", "value": value };
                                object! { "name": header.get("name").clone(), "value": value }
                            })
                            .collect(),
                        headers => headers.items().to_vec(),
                    };
                    let all = with_cookies(&Json::Array(own), cookies);
                    sent.set("responseHeaders", to_headers(&all));
                    changes.set("headers", all);
                }
                let request = self.network.requests.get_mut(&id).expect("it was found");
                request.response_changes = changes;
                Ok(self.let_go(&id, "Fetch.continueResponse", sent))
            }
            "network.continueWithAuth" => {
                let id = self.held(params, &[Phase::Login])?;
                let sent = match params.get("action").as_str() {
                    Some("provideCredentials") => {
                        login("ProvideCredentials", params.get("credentials"))
                    }
                    _ => login("CancelAuth", &Json::Null),
                };
                Ok(self.let_go(&id, "Fetch.continueWithAuth", sent))
            }
            "network.failRequest" => {
                let id = self.held(params, &[Phase::Request, Phase::Response])?;
                Ok(self.let_go(
                    &id,
                    "Fetch.failRequest",
                    object! { "errorReason": "Failed" },
                ))
            }
            _ => {
                check_headers(headers)?;
                let phases = [Phase::Request, Phase::Response, Phase::Login];
                let id = self.held(params, &phases)?;
                let phase = self.network.requests[&id].phase;
                if phase == Some(Phase::Login) {
                    let sent = login("ProvideCredentials", &Json::Null);
                    return Ok(self.let_go(&id, "Fetch.continueWithAuth", sent));
                }
                let body = to_body(params.get("body"));
                let is_bare = body.is_none()
                    && headers.is_null()
                    && cookies.is_null()
                    && params.get("statusCode").is_null()
                    && params.get("reasonPhrase").is_null();
                if is_bare {
                    let method = match phase {
                        Some(Phase::Response) => "Fetch.continueResponse",
                        _ => "Fetch.continueRequest",
                    };
                    return Ok(self.let_go(&id, method, object! {}));
                }
                let status = first(&[
                    params.get("statusCode"),
                    self.network.requests[&id].status(),
                ]);
                let all = with_cookies(headers, cookies);
                let mut sent = object! {
                    "responseCode": status.as_f64().unwrap_or(200.0),
                    "responseHeaders": to_headers(&all),
                    "body": body.unwrap_or_default(),
                };
                if !params.get("reasonPhrase").is_null() {
                    sent.set("responsePhrase", params.get("reasonPhrase").clone());
                }
                Ok(self.let_go(&id, "Fetch.fulfillRequest", sent))
            }
        }
    }

    /// Runs `network.addDataCollector`.
    pub fn add_collector(&mut self, params: &Json) -> Answer {
        if !params.get("userContexts").is_null() && !params.get("contexts").is_null() {
            return invalid("'contexts' and 'userContexts' are mutually exclusive");
        }
        let users = params.get("userContexts").items().iter();
        let users: Vec<String> = users
            .filter_map(|user| user.as_str().map(str::to_owned))
            .collect();
        self.check_users(&users)?;
        self.check_windows(params.get("contexts"))?;
        let size = params.get("maxEncodedDataSize").as_f64().unwrap_or(0.0);
        if !(1.0..=MOST_COLLECTED).contains(&size) {
            let why = format!("Max encoded data size should be between 1 and {MOST_COLLECTED}");
            return invalid(why);
        }
        let id = web::random::uuid();
        self.network.collectors.push(Collector {
            id: id.clone(),
            params: params.clone(),
        });
        Ok(object! { "collector": id })
    }

    /// Runs `network.removeDataCollector`.
    pub fn remove_collector(&mut self, params: &Json) -> Answer {
        let id = params.get("collector").as_str().unwrap_or("");
        self.check_collector(id)?;
        self.network.collectors.retain(|own| own.id != id);
        for (_, _, own) in &mut self.network.collected {
            own.retain(|known| known != id);
        }
        self.network.collected.retain(|(_, _, own)| !own.is_empty());
        Ok(object! {})
    }

    /// Checks the name of a collector.
    fn check_collector(&self, id: &str) -> Result<(), Failure> {
        match self.network.collectors.iter().any(|own| own.id == id) {
            true => Ok(()),
            false => fail(
                "no such network collector",
                format!("Collector {id} does not exist"),
            ),
        }
    }

    /// Runs `network.disownData`.
    pub fn disown_data(&mut self, params: &Json) -> Answer {
        let collector = params.get("collector").as_str();
        let id = params.get("request").as_str().unwrap_or("");
        let kind = params.get("dataType").as_str().unwrap_or("");
        self.check_collected(id, kind, collector)?;
        for (known, of, own) in &mut self.network.collected {
            if known == id && *of == kind {
                own.retain(|one| Some(one.as_str()) != collector);
            }
        }
        self.network.collected.retain(|(_, _, own)| !own.is_empty());
        Ok(object! {})
    }

    /// Reports whether a collector gets the body of a response that did not come
    /// to its end.
    pub fn is_coming(&self, id: &str) -> bool {
        let request = self.network.requests.get(id);
        let is_open = request.is_some_and(|request| {
            let has_begun = !request.response.is_null() || request.redirects > 0;
            has_begun && !request.is_finished && request.error.is_none()
        });
        is_open && !self.network.collectors.is_empty()
    }

    /// Checks that a body was collected.
    fn check_collected(
        &self,
        id: &str,
        kind: &str,
        collector: Option<&str>,
    ) -> Result<(), Failure> {
        if let Some(collector) = collector {
            self.check_collector(collector)?;
        }
        let mut all = self.network.collected.iter();
        let found = all.any(|(known, of, own)| {
            known == id
                && *of == kind
                && collector.is_none_or(|collector| own.iter().any(|one| one == collector))
        });
        match found {
            true => Ok(()),
            false => {
                if !self.network.requests.contains_key(id) {
                    let why = format!("Network request with ID '{id}' doesn't exist");
                    return fail("no such network data", why);
                }
                fail("no such network data", format!("No collected {kind} data"))
            }
        }
    }

    /// Returns a body that was collected for `network.getData`, or the session
    /// of the browser that has it.
    ///
    /// # Errors
    ///
    /// Fails when nobody collected it.
    pub fn collected(&self, params: &Json) -> Result<Result<Json, String>, Failure> {
        let collector = params.get("collector").as_str();
        let id = params.get("request").as_str().unwrap_or("");
        let kind = params.get("dataType").as_str().unwrap_or("");
        self.check_collected(id, kind, collector)?;
        if params.get("disown").as_bool() == Some(true) && collector.is_none() {
            return invalid("Cannot disown collected data without collector ID");
        }
        let Some(request) = self.network.requests.get(id) else {
            return fail("no such network data", format!("No data for {id}"));
        };
        if kind != "request" {
            return Ok(Err(request.target.clone()));
        }
        let own = request.info.get("request");
        let entries = own.get("postDataEntries").items().iter();
        let bytes: Vec<u8> = entries
            .filter_map(|entry| from_base64(entry.get("bytes").as_str()?.as_bytes()))
            .flatten()
            .collect();
        let bytes = match String::from_utf8(bytes) {
            Ok(text) => object! { "type": "string", "value": text },
            Err(error) => object! { "type": "base64", "value": to_base64(error.as_bytes()) },
        };
        Ok(Ok(object! { "bytes": bytes }))
    }

    /// Forgets the requests of a target that is gone.
    pub fn drop_requests(&mut self, target: &str) {
        let collected = &self.network.collected;
        self.network.requests.retain(|id, request| {
            request.target != target || collected.iter().any(|(known, ..)| known == id)
        });
    }
}
