//! What a page does with the network: the `Network` and `Fetch` domains.

use crate::agent::{Agent, Command, Session, Topic};
use crate::message::{
    Answer, Failure, fail, invalid, is_set, nothing, text, timestamp, unknown, wall_time,
};
use json::{Json, object};
use net::websocket::to_base64;
use net::{Head, Headers, Timing, Version};
use page::fits;
use page::tap::Login;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::time::Instant;
use url::Url;
use web::fetching::{Mode, Outcome, Redirect, Request, Response, referrer_for};

/// How much memory bodies may take.
const MOST_KEPT: usize = 100 * 1024 * 1024;
/// The longest body of a request that events carry; clients cannot take in
/// what a large upload would make of them.
const MOST_SHOWN_BODY: usize = 16 * 1024 * 1024;

/// A request as clients know it.
struct Call {
    /// Its name.
    id: String,
    /// The place of the frame.
    place: u32,
    /// The kind of thing it asks for.
    kind: &'static str,
    /// The response to the last hop, if that leads elsewhere.
    redirect: Option<Json>,
    /// Whether clients know the response.
    is_answered: bool,
    /// Whether the response shows no document although one was asked for.
    is_empty: bool,
    /// How many bytes came.
    size: usize,
    /// How many of them the start of the response took.
    head_size: usize,
    /// Whether it is counted among those of its frame.
    is_counted: bool,
    /// Whether a service worker is asked first.
    is_passed: bool,
    /// Whether a response that was kept answers it.
    is_cached: bool,
    /// Whether the body is packed on the way.
    is_packed: bool,
    /// Whether events carry the parts of the body.
    is_streamed: bool,
    /// The address it asks for.
    url: String,
}

/// What a client wants to hold.
struct Pattern {
    /// The address, where `*` and `?` stand for anything.
    address: String,
    /// The kind of thing, if it matters.
    kind: Option<String>,
    /// Whether the response is held instead of the request.
    is_response: bool,
}

/// What a client holds.
struct Paused {
    /// The number of the request.
    ticket: u32,
    /// The client.
    session: Rc<Session>,
    /// Others that want to hold it.
    others: Vec<Rc<Session>>,
    /// Whether it is the response.
    is_response: bool,
    /// Whether the client is asked for a name and password.
    is_login: bool,
    /// The status of the response.
    status: u16,
    /// Its headers.
    headers: Vec<(String, String)>,
}

/// What is known about requests.
#[derive(Default)]
pub struct Traffic {
    /// The requests under way.
    calls: RefCell<HashMap<u32, Call>>,
    /// Requests that wait until a server gives permission.
    askers: RefCell<HashMap<u32, Call>>,
    /// Bodies by the name of the request, the oldest first.
    bodies: RefCell<VecDeque<(String, Vec<u8>)>>,
    /// The size of them all.
    kept: Cell<usize>,
    /// What sessions hold, by their number, and whether they know passwords.
    patterns: RefCell<HashMap<u32, (Vec<Pattern>, bool)>>,
    /// What is held.
    paused: RefCell<HashMap<String, Paused>>,
    /// The number of the last one of those.
    last: Cell<u32>,
    /// Clients to ask once a response that is held is complete.
    parked: RefCell<Vec<(u32, i64, Rc<Session>)>>,
    /// The addresses of web sockets.
    sockets: RefCell<HashMap<u32, u32>>,
    /// The last document that came whole, which its window can still refuse.
    document: RefCell<Option<(u32, Call)>>,
}

/// Returns headers as an object, those with the same name in one text with
/// something between them.
fn join_headers<'h>(headers: impl Iterator<Item = (&'h str, &'h str)>, between: &str) -> Json {
    let mut shown: Vec<(String, String)> = Vec::new();
    for (name, value) in headers {
        let known = shown
            .iter_mut()
            .find(|(known, _)| known.eq_ignore_ascii_case(name));
        match known {
            Some((_, text)) => {
                let is_cookie = name.eq_ignore_ascii_case("set-cookie");
                text.push_str(if is_cookie { "\n" } else { between });
                text.push_str(value);
            }
            None => shown.push((name.to_owned(), value.to_owned())),
        }
    }
    let shown = shown.into_iter();
    Json::Object(shown.map(|(name, value)| (name, value.into())).collect())
}

/// Returns headers as an object, those with the same name on lines of one text.
fn show_headers<'h>(headers: impl Iterator<Item = (&'h str, &'h str)>) -> Json {
    join_headers(headers, "\n")
}

/// Returns the start of a response as a server wrote it, if it did.
fn head_text(head: &Head) -> Option<String> {
    let version = match head.version {
        Version::Http10 => "HTTP/1.0",
        Version::Http11 => "HTTP/1.1",
        Version::Http2 => return None,
    };
    let mut text = format!("{version} {} {}\r\n", head.status, head.reason);
    for (name, value) in head.headers.iter() {
        text.push_str(name);
        text.push_str(": ");
        text.push_str(value);
        text.push_str("\r\n");
    }
    text.push_str("\r\n");
    Some(text)
}

/// Returns headers as a list.
fn list_headers(headers: &[(String, String)]) -> Json {
    let headers = headers.iter().map(|(name, value)| {
        object! { "name": name.clone(), "value": value.clone() }
    });
    Json::Array(headers.collect())
}

/// Reads headers from a list.
fn read_headers(given: &Json) -> Vec<(String, String)> {
    let read = |header: &Json| {
        let name = header.get("name").as_str()?;
        let value = header.get("value").as_str()?;
        Some((name.to_owned(), value.to_owned()))
    };
    given.items().iter().filter_map(read).collect()
}

/// Returns what clients call the kind of thing a request asks for.
fn kind_of(request: &Request) -> &'static str {
    if request.asker.is_some() {
        return "Preflight";
    }
    match request.destination {
        "document" | "iframe" | "frame" => "Document",
        "style" => "Stylesheet",
        "image" => "Image",
        "font" => "Font",
        "script" | "worker" | "sharedworker" => "Script",
        "audio" | "video" => "Media",
        "track" => "TextTrack",
        "manifest" => "Manifest",
        "" => request.api,
        _ => "Other",
    }
}

/// Describes a request, with what only servers are told if asked to.
fn show_request(agent: &Agent, request: &Request, is_whole: bool) -> Json {
    let agent_name = web::Client::user_agent(agent.loader());
    let referrer = referrer_for(request);
    let overrides = agent.loader().overrides.borrow();
    let mut headers: Vec<(&str, &str)> = request
        .headers
        .iter()
        .filter(|(name, _)| {
            is_whole || !name.eq_ignore_ascii_case("accept") || request.api != "Fetch"
        })
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    let own_referrer = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("referer"))
        .map(|(_, value)| *value)
        .or(referrer.as_deref());
    for (name, value) in &overrides.headers {
        headers.retain(|(known, _)| !known.eq_ignore_ascii_case(name));
        headers.push((name, value));
    }
    let second_referrer = own_referrer.filter(|_| {
        overrides
            .headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("referer") && name != "Referer")
    });
    let has = |headers: &[(&str, &str)], name: &str| {
        headers
            .iter()
            .any(|(known, _)| known.eq_ignore_ascii_case(name))
    };
    if !has(&headers, "user-agent") {
        headers.push(("User-Agent", &agent_name));
    }
    if let Some(referrer) = &referrer
        && !has(&headers, "referer")
    {
        headers.push(("Referer", referrer));
    }
    let cookies = match is_whole {
        true => agent.loader().cookies_for(request),
        false => String::new(),
    };
    if !cookies.is_empty() {
        headers.push(("Cookie", &cookies));
    }
    let mut sent = show_headers(headers.into_iter());
    if let Some(own) = second_referrer {
        sent.set("Referer", own);
    }
    let mut url = request.url.clone();
    let fragment = url.fragment().map(|text| format!("#{text}"));
    url.set_raw_fragment(None);
    let mut shown = object! {
        "url": url.to_string(),
        "method": request.method.clone(),
        "headers": sent,
        "mixedContentType": "none",
        "initialPriority": if request.mode == Mode::Navigate { "VeryHigh" } else { "High" },
        "referrerPolicy": match request.policy.as_str() {
            "" => "strict-origin-when-cross-origin",
            policy => policy,
        },
        "isSameSite": true,
    };
    if let Some(fragment) = fragment {
        shown.set("urlFragment", fragment);
    }
    if let Some(body) = &request.body {
        shown.set("hasPostData", true);
        if body.len() <= MOST_SHOWN_BODY && !request.is_blob_body {
            shown.set("postData", String::from_utf8_lossy(body).into_owned());
            let entry = object! { "bytes": to_base64(body) };
            shown.set("postDataEntries", Json::Array(vec![entry]));
        }
    }
    shown
}

/// Returns the type a response has without parameters, and its encoding.
fn mime_of(headers: &Headers) -> (String, String) {
    let given = headers.get("content-type").unwrap_or("").to_owned();
    let mut parts = given.split(';');
    let mime = parts.next().unwrap_or("").trim().to_ascii_lowercase();
    let charset = parts.find_map(|part| {
        let (name, value) = part.split_once('=')?;
        let is_charset = name.trim().eq_ignore_ascii_case("charset");
        is_charset.then(|| value.trim().trim_matches('"').to_owned())
    });
    (mime, charset.unwrap_or_default())
}

/// Describes when things happened.
fn show_timing(timing: &Timing) -> Json {
    let begin = timing.queued;
    let now = timestamp()
        - Instant::now()
            .saturating_duration_since(begin)
            .as_secs_f64();
    let since = |at: Instant| at.saturating_duration_since(begin).as_secs_f64() * 1000.0;
    let both = |pair: Option<(Instant, Instant)>| {
        pair.map_or((-1.0, -1.0), |(from, to)| (since(from), since(to)))
    };
    let (dns, connect) = (both(timing.lookup), both(timing.connect));
    let secure = timing.secure.map_or(-1.0, since);
    let secure_end = if timing.secure.is_some() {
        connect.1
    } else {
        -1.0
    };
    object! {
        "requestTime": now,
        "proxyStart": -1, "proxyEnd": -1,
        "dnsStart": dns.0, "dnsEnd": dns.1,
        "connectStart": connect.0, "connectEnd": connect.1,
        "sslStart": secure, "sslEnd": secure_end,
        "workerStart": -1, "workerReady": -1,
        "workerFetchStart": -1, "workerRespondWithSettled": -1,
        "sendStart": since(timing.sent), "sendEnd": since(timing.sent),
        "pushStart": 0, "pushEnd": 0,
        "receiveHeadersStart": since(timing.answered),
        "receiveHeadersEnd": since(timing.answered),
    }
}

/// Where a response comes from.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    /// A server.
    Server,
    /// A service worker.
    Worker,
    /// The responses that are kept.
    Cache,
    /// The browser itself.
    Browser,
}

/// Returns the start of a response that did not come from a server.
fn head_of(response: &Response) -> Head {
    let mut headers = Headers::default();
    for (name, value) in &response.headers {
        headers.push(name.as_str(), value.as_str());
    }
    Head {
        status: response.status,
        reason: response.status_text.clone(),
        headers,
        version: Version::Http11,
        remote: None,
        connection: (0, false),
        tls: None,
        timing: None,
        size: 0,
    }
}

/// Describes a response.
fn show_response(url: &Url, head: &Head) -> Json {
    let (mime, charset) = mime_of(&head.headers);
    let mut url = url.clone();
    url.set_raw_fragment(None);
    let is_safe = head.tls.is_some();
    let mut shown = object! {
        "url": url.to_string(),
        "status": u32::from(head.status),
        "statusText": head.reason.clone(),
        "headers": join_headers(head.headers.iter(), ", "),
        "mimeType": mime,
        "charset": charset,
        "connectionReused": head.connection.1,
        "connectionId": head.connection.0 as f64,
        "fromDiskCache": false,
        "fromServiceWorker": false,
        "fromPrefetchCache": false,
        "encodedDataLength": head.size,
        "responseTime": wall_time() * 1000.0,
        "protocol": match head.version {
            _ if url.scheme() == "data" => "data",
            Version::Http10 => "http/1.0",
            Version::Http11 => "http/1.1",
            Version::Http2 => "h2",
        },
        "alternateProtocolUsage": "unspecifiedReason",
        "securityState": if is_safe { "secure" } else { "neutral" },
    };
    if let Some(remote) = head.remote {
        let ip = remote.ip().to_string();
        let ip = if remote.is_ipv6() {
            format!("[{ip}]")
        } else {
            ip
        };
        shown.set("remoteIPAddress", ip);
        shown.set("remotePort", u32::from(remote.port()));
    }
    if let Some(timing) = &head.timing {
        shown.set("timing", show_timing(timing));
    }
    if let Some(tls) = &head.tls {
        let own = tls.certificates.first();
        let own = own.and_then(|bytes| crate::certificate::read(bytes));
        let own = own.unwrap_or_default();
        let (names, from, to) = (own.names, own.from, own.to);
        let details = object! {
            "protocol": tls.protocol.clone(),
            "keyExchange": "",
            "keyExchangeGroup": tls.group.clone(),
            "cipher": tls.cipher.clone(),
            "certificateId": 0,
            "subjectName": own.subject,
            "sanList": Json::Array(names.into_iter().map(Json::from).collect()),
            "issuer": own.issuer,
            "validFrom": from,
            "validTo": to,
            "signedCertificateTimestampList": Json::Array(Vec::new()),
            "certificateTransparencyCompliance": "unknown",
            "encryptedClientHello": false,
        };
        shown.set("securityDetails", details);
    }
    shown
}

impl Agent {
    /// Returns the name of a request.
    fn call_id(&self, ticket: u32, request: &Request) -> String {
        let is_asking = request.asker.is_some();
        match request.mode == Mode::Navigate {
            true => self.loader_id(ticket),
            false if is_asking => format!("{}.{ticket}.0", self.engine),
            false => format!("{}.{ticket}", self.engine),
        }
    }

    /// Notes a request. Returns whether a client holds it.
    pub fn asks(&self, ticket: u32, request: &Request) -> bool {
        let is_known = {
            let mut calls = self.traffic.calls.borrow_mut();
            let call = calls.get_mut(&ticket);
            call.is_some_and(|call| std::mem::replace(&mut call.is_passed, false))
        };
        let traffic = &self.traffic;
        let waiting = traffic.askers.borrow_mut().remove(&ticket);
        if let Some(asker) = &request.asker {
            self.announce(ticket, asker);
            let call = traffic.calls.borrow_mut().remove(&ticket);
            if let Some(call) = call {
                traffic.askers.borrow_mut().insert(ticket, call);
            }
            self.announce(ticket, request);
        } else if let Some(call) = waiting {
            traffic.calls.borrow_mut().insert(ticket, call);
        } else if !is_known {
            self.announce(ticket, request);
        }
        request.refusal.is_none()
            && self.pause(ticket, request, request.place, kind_of(request), None)
    }

    /// Notes a request a service worker is asked for.
    pub fn passes(&self, ticket: u32, request: &Request) {
        self.announce(ticket, request);
        if let Some(call) = self.traffic.calls.borrow_mut().get_mut(&ticket) {
            call.is_passed = true;
        }
    }

    /// Notes what a service worker answered, or that a request ended for a reason
    /// its page found.
    pub fn served(&self, ticket: u32, request: &Request, outcome: &Outcome) {
        let response = match outcome {
            Ok(response) => response,
            Err(why) if why.starts_with("net::") => return self.failed(ticket, why),
            Err(_) => return self.failed(ticket, "net::ERR_FAILED"),
        };
        self.tell_answer(ticket, request, &head_of(response), Source::Worker);
        self.finished(ticket, request, &response.body, 0);
    }

    /// Notes that a response that was kept answers a request.
    pub fn reused(&self, ticket: u32) {
        let known = {
            let mut calls = self.traffic.calls.borrow_mut();
            calls.get_mut(&ticket).map(|call| {
                call.is_cached = true;
                (call.id.clone(), call.place)
            })
        };
        if let Some((id, place)) = known {
            self.emit(
                place,
                Topic::Network,
                "Network.requestServedFromCache",
                || {
                    object! { "requestId": id.clone() }
                },
            );
        }
    }

    /// Notes what the browser itself answered.
    pub fn made(&self, ticket: u32, request: &Request, response: &Response) {
        self.announce(ticket, request);
        self.tell_answer(ticket, request, &head_of(response), Source::Browser);
        self.finished(ticket, request, &response.body, response.body.len());
    }

    /// Tells clients about a request.
    fn announce(&self, ticket: u32, request: &Request) {
        let place = request.place;
        let id = self.call_id(ticket, request);
        let kind = kind_of(request);
        let before = {
            let mut calls = self.traffic.calls.borrow_mut();
            let before = calls.remove(&ticket);
            let redirect = before.and_then(|call| {
                if call.is_counted {
                    self.count(call.place, false);
                }
                call.redirect
            });
            let is_counted = request.mode != Mode::Navigate;
            let call = Call {
                id: id.clone(),
                place,
                kind,
                redirect: None,
                is_answered: false,
                is_empty: false,
                size: 0,
                head_size: 0,
                is_counted,
                is_passed: false,
                is_cached: false,
                is_packed: false,
                is_streamed: false,
                url: request.url.to_string(),
            };
            calls.insert(ticket, call);
            redirect
        };
        if let Some(body) = &request.body {
            self.keep_body(&format!("post {id}"), body);
        }
        if request.mode != Mode::Navigate {
            self.count(place, true);
        }
        let listeners = self.listeners(place, Topic::Network);
        if !listeners.is_empty() {
            let loader = match request.mode == Mode::Navigate {
                true => ticket,
                false => self.frame(place, |frame| frame.ticket).unwrap_or(0),
            };
            let page = match request.mode == Mode::Navigate {
                true => request.url.to_string(),
                false => self.address_at(place),
            };
            let is_top = self.top_of(place) == place;
            let spots = match kind {
                "Document" | "Preflight" => Vec::new(),
                _ => self.web().spots(),
            };
            let kind_of_start = match kind {
                "Document" if !is_top => "parser",
                "Document" if request.referrer.is_none() => "other",
                "Document" | "Fetch" | "XHR" | "EventSource" => "script",
                "Preflight" => "preflight",
                _ if !spots.is_empty() => "script",
                _ => "parser",
            };
            let mut initiator = object! { "type": kind_of_start };
            if !spots.is_empty() {
                initiator.set("stack", crate::runtime::stack(&spots));
            }
            if kind_of_start == "parser" {
                let parent = self.frame(place, |frame| frame.parent).flatten();
                let around = parent.filter(|_| kind == "Document").unwrap_or(place);
                let sheet = request.sheet.clone();
                initiator.set("url", sheet.unwrap_or_else(|| self.address_at(around)));
            }
            if let Some(asker) = &request.asker {
                initiator.set("requestId", self.call_id(ticket, asker));
            }
            for session in listeners {
                let mut params = object! {
                    "requestId": id.clone(),
                    "loaderId": self.loader_id(loader),
                    "documentURL": page.clone(),
                    "request": show_request(self, request, false),
                    "timestamp": timestamp(),
                    "wallTime": wall_time(),
                    "initiator": initiator.clone(),
                    "redirectHasExtraInfo": before.is_some(),
                    "type": kind,
                    "hasUserGesture": false,
                };
                if request.asker.is_none() && self.owner.is_none() {
                    params.set("frameId", self.frame_id(place));
                }
                if let Some(before) = &before {
                    params.set("redirectResponse", before.clone());
                }
                session.send("Network.requestWillBeSent", params);
            }
        }
    }

    /// Returns the address of the document at a place.
    pub fn address_at(&self, place: u32) -> String {
        let window = self.window_at(place);
        let scope = window.and_then(|window| self.web().scope_of(window));
        let own = scope.and_then(|scope| web::document::info(scope.document()));
        own.map(|own| own.url.borrow().to_string())
            .unwrap_or_default()
    }

    /// Counts a request of a frame that begins or ends.
    fn count(&self, place: u32, begins: bool) {
        self.frame(place, |frame| {
            if begins {
                frame.loads += 1;
            } else {
                frame.loads = frame.loads.saturating_sub(1);
                frame.quiet_since = Instant::now();
            }
        });
    }

    /// Lets clients hold a request or a response. Returns whether one does.
    fn pause(
        &self,
        ticket: u32,
        request: &Request,
        place: u32,
        kind: &'static str,
        head: Option<&Head>,
    ) -> bool {
        let root = self.root_of(place);
        let address = request.url.to_string();
        let mut wanting: Vec<Rc<Session>> = {
            let patterns = self.traffic.patterns.borrow();
            if patterns.is_empty() {
                return false;
            }
            let wants = |session: &&Rc<Session>| {
                let own = patterns.get(&session.number);
                session.place == root
                    && own.is_some_and(|(own, _)| {
                        own.iter().any(|pattern| {
                            pattern.is_response == head.is_some()
                                && pattern.kind.as_deref().is_none_or(|known| known == kind)
                                && matches(&pattern.address, &address)
                        })
                    })
            };
            let sessions = self.sessions.borrow();
            sessions.iter().filter(wants).cloned().collect()
        };
        if wanting.is_empty() {
            return false;
        }
        let first = wanting.remove(0);
        let headers = head.map(|head| {
            let headers = head.headers.iter();
            headers
                .map(|(name, value)| (name.to_owned(), value.to_owned()))
                .collect()
        });
        self.hold(
            request,
            Paused {
                ticket,
                session: first,
                others: wanting,
                is_response: head.is_some(),
                is_login: false,
                status: head.map_or(0, |head| head.status),
                headers: headers.unwrap_or_default(),
            },
            head.map(|head| head.reason.as_str()),
        );
        true
    }

    /// Tells a client that it holds something.
    fn hold(&self, request: &Request, paused: Paused, reason: Option<&str>) {
        let number = self.traffic.last.get() + 1;
        self.traffic.last.set(number);
        let name = match paused.is_login {
            true => format!("interception-job-login-{}.{}", paused.ticket, self.engine),
            false => format!("interception-job-{number}.{}", self.engine),
        };
        let kind = kind_of(request);
        let mut params = object! {
            "requestId": name.clone(),
            "request": show_request(self, request, true),
            "frameId": self.frame_id(request.place),
            "resourceType": kind,
            "networkId": self.call_id(paused.ticket, request),
            "associatedCookies": self.cookies_to(request),
        };
        let method = match paused.is_login {
            true => "Fetch.authRequired",
            false => "Fetch.requestPaused",
        };
        if paused.is_login {
            let is_proxy = paused.status == 407;
            let given = paused.headers.iter().find(|(name, _)| {
                name.eq_ignore_ascii_case(match is_proxy {
                    true => "proxy-authenticate",
                    false => "www-authenticate",
                })
            });
            let given = given.map_or("", |(_, value)| value.as_str());
            let realm = given.split("realm=\"").nth(1);
            let realm = realm.and_then(|rest| rest.split('"').next()).unwrap_or("");
            let challenge = object! {
                "source": if is_proxy { "Proxy" } else { "Server" },
                "origin": web::origin::Origin::of(&request.url)
                    .map_or_else(String::new, |origin| origin.text().to_owned()),
                "scheme": "basic",
                "realm": realm,
            };
            params.set("authChallenge", challenge);
        } else if paused.is_response {
            params.set("responseStatusCode", u32::from(paused.status));
            params.set("responseStatusText", reason.unwrap_or(""));
            params.set("responseHeaders", list_headers(&paused.headers));
        }
        let session = Rc::clone(&paused.session);
        self.traffic.paused.borrow_mut().insert(name, paused);
        session.send(method, params);
    }

    /// Notes what a server is sent.
    pub fn sent(&self, ticket: u32, request: &Request, headers: &Headers) {
        let host = match (request.url.hostname(), request.url.port()) {
            (host, Some(port)) => format!("{host}:{port}"),
            (host, None) => host,
        };
        self.emit(
            request.place,
            Topic::Network,
            "Network.requestWillBeSentExtraInfo",
            || {
                let is_plain = request.url.scheme() == "http";
                let own = [("Host", host.as_str()), ("Connection", "keep-alive")];
                let own = own.into_iter().take(if is_plain { 2 } else { 1 });
                let all = own.chain(headers.iter());
                object! {
                    "requestId": self.call_id(ticket, request),
                    "associatedCookies": self.cookies_to(request),
                    "headers": show_headers(all),
                    "connectTiming": object! { "requestTime": timestamp() },
                }
            },
        );
    }

    /// Describes the cookies a request is sent with.
    fn cookies_to(&self, request: &Request) -> Json {
        let shown = self.loader().cookies_to(request).into_iter().map(|cookie| {
            object! {
                "cookie": crate::cookies::describe(&cookie),
                "blockedReasons": Json::Array(Vec::new()),
            }
        });
        Json::Array(shown.collect())
    }

    /// Notes the start of a response. Returns whether a client holds it.
    pub fn answered(&self, ticket: u32, request: &Request, head: &Head) -> bool {
        let kind = kind_of(request);
        if self.pause(ticket, request, request.place, kind, Some(head)) {
            return true;
        }
        let is_cached = {
            let mut calls = self.traffic.calls.borrow_mut();
            let call = calls.get_mut(&ticket);
            call.is_some_and(|call| std::mem::replace(&mut call.is_cached, false))
        };
        let source = if is_cached {
            Source::Cache
        } else {
            Source::Server
        };
        self.tell_answer(ticket, request, head, source);
        self.announce_download(ticket, request, head);
        false
    }

    /// Tells the browser about a download when its response begins, which may
    /// be long before it is complete. Only a response that names its file is
    /// announced early, as else the page may have a name for it. For clients
    /// the request ends here, so that they stop waiting for a document.
    fn announce_download(&self, ticket: u32, request: &Request, head: &Head) {
        let disposition = head.headers.all("content-disposition").next();
        let is_named = disposition.is_some_and(|value| {
            let value = value.trim_start().to_ascii_lowercase();
            value.starts_with("attachment") && value.contains("filename")
        });
        if !is_named || request.destination != "document" || head.status != 200 {
            return;
        }
        let headers = head.headers.iter();
        let headers = headers.map(|(name, value)| (name.to_owned(), value.to_owned()));
        let url = request.url.clone();
        let response =
            web::fetching::Response::new(url, head.status, headers.collect(), Vec::new());
        let name = web::mime::download_name(&response, "");
        let url = request.url.to_string();
        self.host
            .download_begins(self.engine, request.place, &url, &name);
        self.failed(ticket, "net::ERR_ABORTED");
    }

    /// Tells clients about the start of a response.
    fn tell_answer(&self, ticket: u32, request: &Request, head: &Head, source: Source) {
        let is_served = source != Source::Server;
        let is_followed = matches!(head.status, 301 | 302 | 303 | 307 | 308)
            && head.headers.contains("location")
            && request.redirect == Redirect::Follow;
        let place = request.place;
        let listeners = self.listeners(place, Topic::Network);
        let shown = (!listeners.is_empty()).then(|| {
            let mut shown = show_response(&request.url, head);
            shown.set("fromServiceWorker", source == Source::Worker);
            shown.set("fromDiskCache", source == Source::Cache);
            if source == Source::Cache {
                shown.set("encodedDataLength", 0);
            }
            shown
        });
        let came = (!listeners.is_empty() && !is_served).then(|| self.loader().came(ticket));
        let came = came.flatten();
        let came = came.as_ref().unwrap_or(head);
        let text = (!listeners.is_empty() && !is_served).then(|| head_text(came));
        let text = text.flatten();
        let known = {
            let mut calls = self.traffic.calls.borrow_mut();
            let Some(call) = calls.get_mut(&ticket) else {
                return;
            };
            if call.is_answered {
                return;
            }
            call.is_answered = true;
            call.is_packed = head.headers.contains("content-encoding");
            call.head_size = match source {
                Source::Cache => 0,
                _ => text.as_ref().map_or(head.size, String::len),
            };
            let mime = head.headers.get("content-type");
            let mime = mime.and_then(web::mime::Mime::parse);
            let way = head.headers.get("content-disposition");
            let is_stored = web::navigation::is_stored(way, mime);
            call.is_empty =
                request.mode == Mode::Navigate && (is_stored || matches!(head.status, 204 | 205));
            if is_followed {
                call.redirect = Some(shown.clone().unwrap_or(Json::Null));
            }
            (call.id.clone(), call.kind)
        };
        let Some(shown) = shown else { return };
        let (id, kind) = known;
        let loader = match request.mode == Mode::Navigate {
            true => ticket,
            false => self.frame(place, |frame| frame.ticket).unwrap_or(0),
        };
        for session in listeners {
            let mut extra = object! {
                "requestId": id.clone(),
                "blockedCookies": Json::Array(Vec::new()),
                "headers": show_headers(came.headers.iter()),
                "resourceIPAddressSpace": "Loopback",
                "statusCode": u32::from(came.status),
            };
            if let Some(text) = &text {
                extra.set("headersText", text.clone());
            }
            if !is_served {
                session.send("Network.responseReceivedExtraInfo", extra);
            }
            if is_followed {
                continue;
            }
            let params = object! {
                "requestId": id.clone(),
                "loaderId": self.loader_id(loader),
                "timestamp": timestamp(),
                "type": kind,
                "response": shown.clone(),
                "hasExtraInfo": !is_served,
                "frameId": self.frame_id(place),
            };
            session.send("Network.responseReceived", params);
        }
    }

    /// Notes that a request for a document led to none.
    pub fn came_to_nothing(&self, ticket: u32) {
        self.failed(ticket, "net::ERR_ABORTED");
    }

    /// Notes that a window refused a document of which all came.
    pub fn refused(&self, ticket: u32, why: &str) {
        let last = self.traffic.document.take();
        if let Some((_, call)) = last.filter(|(known, _)| *known == ticket) {
            self.tell_failed(&call, why);
        }
    }

    /// Reports whether a client could notice which requests a page makes.
    pub fn shows_requests(&self, place: u32) -> bool {
        !self.host.splits_frames()
            || !self.traffic.patterns.borrow().is_empty()
            || !self.listeners(place, Topic::Network).is_empty()
    }

    /// Notes a part of a body.
    pub fn received(&self, ticket: u32, data: &[u8]) {
        let count = data.len();
        let known = {
            let mut calls = self.traffic.calls.borrow_mut();
            let Some(call) = calls.get_mut(&ticket) else {
                return;
            };
            call.size += count;
            let is_shown = call.is_streamed && !call.is_packed;
            (
                call.id.clone(),
                call.place,
                call.redirect.is_some(),
                is_shown,
            )
        };
        let (id, place, is_followed, is_shown) = known;
        if !is_followed {
            self.tell_data(place, &id, count, count, is_shown.then_some(data));
        }
    }

    /// Tells clients that a part of a body came, with the part if they asked
    /// for it.
    fn tell_data(&self, place: u32, id: &str, length: usize, size: usize, data: Option<&[u8]>) {
        self.emit(place, Topic::Network, "Network.dataReceived", || {
            let mut params = object! {
                "requestId": id,
                "timestamp": timestamp(),
                "dataLength": length,
                "encodedDataLength": size,
            };
            if let Some(data) = data {
                params.set("data", to_base64(data));
            }
            params
        });
    }

    /// Lets the parts of a body that is under way be sent to clients and
    /// returns what came of it.
    ///
    /// # Errors
    ///
    /// Fails when the request is not under way.
    fn stream_content(&self, id: &str) -> Answer {
        let found = {
            let mut calls = self.traffic.calls.borrow_mut();
            let found = calls.iter_mut().find(|(_, call)| call.id == id);
            found.map(|(ticket, call)| {
                call.is_streamed = true;
                (*ticket, call.is_packed)
            })
        };
        let Some((ticket, is_packed)) = found else {
            return fail("Request with the provided ID has already finished loading");
        };
        let buffered = match is_packed {
            true => Vec::new(),
            false => self.loader().body_so_far(ticket),
        };
        Ok(object! { "bufferedData": to_base64(&buffered) })
    }

    /// Notes that all of a response came.
    pub fn finished(&self, ticket: u32, request: &Request, body: &[u8], size: usize) {
        let is_kept = {
            let calls = self.traffic.calls.borrow();
            let call = calls.get(&ticket);
            call.is_some_and(|call| call.redirect.is_some() || call.is_empty)
        };
        if is_kept {
            return;
        }
        let call = self.traffic.calls.borrow_mut().remove(&ticket);
        let Some(mut call) = call else { return };
        if std::mem::take(&mut call.is_counted) {
            self.count(call.place, false);
        }
        if self.listeners(call.place, Topic::Network).is_empty() {
            return;
        }
        if !call.is_answered {
            let head = Head {
                status: 200,
                reason: "OK".to_owned(),
                headers: Headers::default(),
                version: Version::Http11,
                remote: None,
                connection: (0, false),
                tls: None,
                timing: None,
                size: 0,
            };
            let id = call.id.clone();
            self.emit(
                call.place,
                Topic::Network,
                "Network.responseReceived",
                || {
                    object! {
                        "requestId": id.clone(),
                        "loaderId": self.loader_id(ticket),
                        "timestamp": timestamp(),
                        "type": call.kind,
                        "response": show_response(&request.url, &head),
                        "hasExtraInfo": false,
                        "frameId": self.frame_id(call.place),
                    }
                },
            );
        }

        if call.is_streamed && call.is_packed {
            self.tell_data(call.place, &call.id, body.len(), 0, Some(body));
        }
        if request.asker.is_none() {
            self.keep_body(&call.id, body);
        }
        self.emit(
            call.place,
            Topic::Network,
            "Network.loadingFinished",
            || {
                object! {
                    "requestId": call.id.clone(),
                    "timestamp": timestamp(),
                    "encodedDataLength": call.head_size + size,
                }
            },
        );
        if call.kind == "Document" {
            self.traffic.document.replace(Some((ticket, call)));
        }
    }

    /// Drops the bodies of documents that are gone, as Chrome does when a
    /// window shows another one, except that of the new document.
    pub fn forget_bodies(&self, keep: &str) {
        let mut bodies = self.traffic.bodies.borrow_mut();
        let post = format!("post {keep}");
        bodies.retain(|(id, _)| id == keep || *id == post);
        let kept = bodies.iter().map(|(_, body)| body.len()).sum();
        self.traffic.kept.set(kept);
    }

    /// Keeps a body for clients that ask for it.
    fn keep_body(&self, id: &str, body: &[u8]) {
        let traffic = &self.traffic;
        let mut bodies = traffic.bodies.borrow_mut();
        let mut kept = traffic.kept.get() + body.len();
        bodies.push_back((id.to_owned(), body.to_vec()));
        while kept > MOST_KEPT && bodies.len() > 1 {
            kept -= bodies.pop_front().map_or(0, |(_, body)| body.len());
        }
        traffic.kept.set(kept);
    }

    /// Tells clients about a request for a document whose scheme nothing loads,
    /// which is made and given up at once.
    pub fn turned_down(&self, place: u32, ticket: u32, url: &str) {
        let id = self.loader_id(ticket);
        self.emit(place, Topic::Network, "Network.requestWillBeSent", || {
            object! {
                "requestId": id.clone(),
                "loaderId": id.clone(),
                "frameId": self.frame_id(place),
                "documentURL": url,
                "type": "Document",
                "timestamp": timestamp(),
                "wallTime": crate::message::wall_time(),
                "initiator": object! { "type": "other" },
                "request": object! {
                    "url": url,
                    "method": "GET",
                    "headers": object! {},
                },
            }
        });
        self.emit(place, Topic::Network, "Network.loadingFailed", || {
            object! {
                "requestId": id.clone(),
                "timestamp": timestamp(),
                "type": "Document",
                "errorText": "net::ERR_ABORTED",
                "canceled": true,
            }
        });
    }

    /// Notes that there will be no response.
    pub fn failed(&self, ticket: u32, why: &str) {
        let traffic = &self.traffic;
        let call = traffic.calls.borrow_mut().remove(&ticket);
        let asker = traffic.askers.borrow_mut().remove(&ticket);
        let mut paused = traffic.paused.borrow_mut();
        paused.retain(|_, paused| paused.ticket != ticket);
        drop(paused);
        for call in call.into_iter().chain(asker) {
            self.tell_failed(&call, why);
        }
    }

    /// Tells clients that there will be no response.
    fn tell_failed(&self, call: &Call, why: &str) {
        if call.is_counted {
            self.count(call.place, false);
        }
        let blocked = match why {
            "net::ERR_BLOCKED_BY_CLIENT" => Some("inspector"),
            "net::ERR_BLOCKED_BY_RESPONSE" => Some("other"),
            _ => None,
        };
        self.emit(call.place, Topic::Network, "Network.loadingFailed", || {
            let mut params = object! {
                "requestId": call.id.clone(),
                "timestamp": timestamp(),
                "type": call.kind,
                "errorText": why,
                "canceled": why == "net::ERR_ABORTED",
            };
            if let Some(blocked) = blocked {
                params.set("blockedReason", blocked);
            }
            params
        });
        if call.kind != "Document" && why.starts_with("net::") && why != "net::ERR_ABORTED" {
            self.emit(call.place, Topic::Log, "Log.entryAdded", || {
                object! {
                    "entry": object! {
                        "source": "network",
                        "level": "error",
                        "text": format!("Failed to load resource: {why}"),
                        "url": call.url.clone(),
                        "networkRequestId": call.id.clone(),
                        "timestamp": crate::message::wall_time() * 1000.0,
                    },
                }
            });
        }
    }

    /// Returns what to do about a server that wants a name and password.
    pub fn asks_login(&self, ticket: u32, request: &Request, head: &Head) -> Login {
        let root = self.root_of(request.place);
        let sessions = self.sessions.borrow().clone();
        let session = sessions.iter().find(|session| {
            let patterns = self.traffic.patterns.borrow();
            let own = patterns.get(&session.number);
            session.place == root && own.is_some_and(|(_, knows)| *knows)
        });
        let Some(session) = session else {
            return Login::Decline;
        };
        let headers = head.headers.iter();
        let headers = headers.map(|(name, value)| (name.to_owned(), value.to_owned()));
        let paused = Paused {
            ticket,
            session: Rc::clone(session),
            others: Vec::new(),
            is_response: true,
            is_login: true,
            status: head.status,
            headers: headers.collect(),
        };
        self.hold(request, paused, None);
        Login::Wait
    }

    /// Answers those who asked for the body of a response that is held.
    pub fn parked(&self, ticket: u32) {
        let waiting: Vec<_> = {
            let mut parked = self.traffic.parked.borrow_mut();
            parked
                .extract_if(.., |(known, ..)| *known == ticket)
                .collect()
        };
        for (_, id, session) in waiting {
            let answer = self.loader().parked_body(ticket);
            self.answer(&session, id, show_parked(answer));
        }
    }

    /// Tells clients that a web socket is opened.
    pub fn socket_opened(&self, ticket: u32, place: u32, url: &str, headers: &Headers) {
        self.traffic.sockets.borrow_mut().insert(ticket, place);
        self.emit(place, Topic::Network, "Network.webSocketCreated", || {
            object! { "requestId": self.socket_id(ticket), "url": url }
        });
        let begin = "Network.webSocketWillSendHandshakeRequest";
        self.emit(place, Topic::Network, begin, || {
            object! {
                "requestId": self.socket_id(ticket),
                "timestamp": timestamp(),
                "wallTime": wall_time(),
                "request": object! { "headers": show_headers(headers.iter()) },
            }
        });
    }

    /// Returns the name of a web socket.
    fn socket_id(&self, ticket: u32) -> String {
        format!("{}.s{ticket}", self.engine)
    }

    /// Returns the place of the frame with a web socket.
    fn socket_place(&self, ticket: u32) -> u32 {
        let sockets = self.traffic.sockets.borrow();
        sockets.get(&ticket).copied().unwrap_or(0)
    }

    /// Tells clients what a server answered to a web socket.
    pub fn socket_answered(&self, ticket: u32, head: &Head, headers: &Headers) {
        let place = self.socket_place(ticket);
        let id = self.socket_id(ticket);
        let end = "Network.webSocketHandshakeResponseReceived";
        self.emit(place, Topic::Network, end, || {
            object! {
                "requestId": id.clone(),
                "timestamp": timestamp(),
                "response": object! {
                    "status": u32::from(head.status),
                    "statusText": head.reason.clone(),
                    "headers": show_headers(head.headers.iter()),
                    "requestHeaders": show_headers(headers.iter()),
                },
            }
        });
    }

    /// Tells clients about a message over a web socket.
    pub fn socket_message(&self, ticket: u32, is_text: bool, data: &[u8], is_sent: bool) {
        let place = self.socket_place(ticket);
        let method = match is_sent {
            true => "Network.webSocketFrameSent",
            false => "Network.webSocketFrameReceived",
        };
        self.emit(place, Topic::Network, method, || {
            let shown = match is_text {
                true => String::from_utf8_lossy(data).into_owned(),
                false => to_base64(data),
            };
            object! {
                "requestId": self.socket_id(ticket),
                "timestamp": timestamp(),
                "response": object! {
                    "opcode": if is_text { 1 } else { 2 },
                    "mask": is_sent,
                    "payloadData": shown,
                },
            }
        });
    }

    /// Tells clients that a web socket ended.
    pub fn socket_closed(&self, ticket: u32, why: Option<&str>) {
        let place = self.socket_place(ticket);
        let id = self.socket_id(ticket);
        if let Some(why) = why {
            self.emit(place, Topic::Network, "Network.webSocketFrameError", || {
                object! {
                    "requestId": id.clone(), "timestamp": timestamp(), "errorMessage": why,
                }
            });
        }
        self.emit(place, Topic::Network, "Network.webSocketClosed", || {
            object! { "requestId": id.clone(), "timestamp": timestamp() }
        });
        self.traffic.sockets.borrow_mut().remove(&ticket);
    }

    /// Lets go of everything a session holds.
    pub fn let_go(&self, session: &Session) {
        self.traffic.patterns.borrow_mut().remove(&session.number);
        self.stop_debugging(session.number);
        let held: Vec<String> = {
            let paused = self.traffic.paused.borrow();
            let own = paused
                .iter()
                .filter(|(_, paused)| paused.session.number == session.number);
            own.map(|(name, _)| name.clone()).collect()
        };
        for name in held {
            let paused = self.traffic.paused.borrow_mut().remove(&name);
            if let Some(paused) = paused {
                self.go_on(paused, |_| {});
            }
        }
    }

    /// Lets something that was held go on, to others who want to hold it
    /// first.
    fn go_on(&self, mut paused: Paused, change: impl FnOnce(&mut Request)) {
        let ticket = paused.ticket;
        if paused.is_response {
            self.resume(ticket);
            return;
        }
        if paused.others.is_empty() {
            self.loader().send_held(ticket, change);
            return;
        }
        if let Some(mut request) = self.loader().held(ticket) {
            change(&mut request);
            let next = paused.others.remove(0);
            self.hold(
                &request,
                Paused {
                    session: next,
                    ..paused
                },
                None,
            );
            self.loader().change_held(ticket, request);
        }
    }

    /// Lets a response that was held go on.
    fn resume(&self, ticket: u32) {
        if let Some((request, head)) = self.loader().parked_head(ticket) {
            self.tell_answer(ticket, &request, &head, Source::Server);
        }
        self.loader().resume(ticket);
    }
}

/// Reports whether an address fits a pattern where `*` stands for anything and
/// `?` for one character.
fn matches(pattern: &str, address: &str) -> bool {
    if !pattern.contains(['?', '\\']) {
        return fits(pattern, address);
    }
    let (pattern, address) = (pattern.as_bytes(), address.as_bytes());
    let (mut p, mut a) = (0, 0);
    let mut star = None;
    while a < address.len() {
        let is_escaped = pattern.get(p) == Some(&b'\\') && p + 1 < pattern.len();
        let here = pattern.get(p + usize::from(is_escaped));
        if !is_escaped && here == Some(&b'*') {
            star = Some((p, a));
            p += 1;
        } else if here == Some(&address[a]) || !is_escaped && here == Some(&b'?') {
            p += 1 + usize::from(is_escaped);
            a += 1;
        } else if let Some((at, from)) = star {
            p = at + 1;
            a = from + 1;
            star = Some((at, from + 1));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|byte| *byte == b'*')
}

/// Returns bytes from the text that stands for them.
///
/// # Errors
///
/// Fails when the text is something else.
pub fn from_base64(text: &str) -> Result<Vec<u8>, Failure> {
    match web::coding::from_base64(text.as_bytes()) {
        Some(bytes) => Ok(bytes),
        None => invalid("Invalid parameters: Failed to deserialize base64"),
    }
}

/// Describes a body, as text if it is one.
fn show_body(body: &[u8]) -> Json {
    match std::str::from_utf8(body) {
        Ok(text) if !body.contains(&0) => object! { "body": text, "base64Encoded": false },
        _ => object! { "body": to_base64(body), "base64Encoded": true },
    }
}

/// Describes the body of a request.
fn show_post(body: &[u8]) -> Json {
    match std::str::from_utf8(body) {
        Ok(text) => object! { "postData": text, "base64Encoded": false },
        Err(_) => object! { "postData": to_base64(body), "base64Encoded": true },
    }
}

/// Describes the body of a response that is held.
fn show_parked(body: Option<Result<Vec<u8>, String>>) -> Answer {
    match body {
        Some(Ok(body)) => Ok(object! { "body": to_base64(&body), "base64Encoded": true }),
        Some(Err(why)) => fail(why),
        None => fail("Can only get response body on requests captured after headers received."),
    }
}

/// Reads how fast a client pretends the network is.
fn read_speed(params: &Json) -> web::hints::Speed {
    let bytes = params.get("downloadThroughput").as_f64();
    web::hints::Speed {
        wait: params.get("latency").as_f64().unwrap_or(0.0),
        bytes: bytes.filter(|bytes| *bytes >= 0.0),
    }
}

/// Runs a command of the `Network` domain.
pub fn run(agent: &Agent, session: &Rc<Session>, name: &str, params: &Json) -> Answer {
    match name {
        "enable" | "disable" => {
            session.follow(Topic::Network, name == "enable");
            Ok(nothing())
        }
        "getResponseBody" => {
            let id = text(params, "requestId")?;
            let bodies = agent.traffic.bodies.borrow();
            match bodies.iter().rev().find(|(known, _)| known == id) {
                Some((_, body)) => Ok(show_body(body)),
                None => fail("No resource with given identifier found"),
            }
        }
        "setExtraHTTPHeaders" => {
            let given = params.get("headers").members().iter();
            let read = |(name, value): &(String, Json)| {
                let value = value.as_str()?.bytes().map(char::from).collect();
                Some((name.clone(), value))
            };
            agent.loader().overrides.borrow_mut().headers = given.filter_map(read).collect();
            Ok(nothing())
        }
        "setUserAgentOverride" => crate::emulation::set_agent(agent, params),
        "emulateNetworkConditions" | "overrideNetworkState" => {
            let read = |name: &str| params.get(name).as_f64().unwrap_or(0.0);
            web::devices::set_network(read("latency"), read("downloadThroughput"));
            agent.set_offline(is_set(params, "offline"));
            agent.web().speed.set(read_speed(params));
            Ok(nothing())
        }
        "emulateNetworkConditionsByRule" => {
            let rules = params.get("matchedNetworkConditions").items().iter();
            let read = |rule: &Json| {
                let pattern = rule.get("urlPattern").as_str().unwrap_or("");
                (pattern.to_owned(), is_set(rule, "offline"))
            };
            let rules: Vec<(String, bool)> = rules.map(read).collect();
            let everywhere = rules.iter().find(|(pattern, _)| pattern.is_empty());
            agent
                .web()
                .tell_online(!everywhere.is_some_and(|(_, is_offline)| *is_offline));
            let ids = rules.iter().map(|_| Json::from(String::new())).collect();
            agent.loader().overrides.borrow_mut().rules = rules;
            Ok(object! { "ruleIds": Json::Array(ids) })
        }
        "setBlockedURLs" => {
            let given = params.get("urls").items().iter();
            let given = given.filter_map(|url| url.as_str().map(str::to_owned));
            agent.loader().overrides.borrow_mut().blocked = given.collect();
            Ok(nothing())
        }
        "getCookies" => {
            let given = params.get("urls").items().iter();
            let mut urls: Vec<Url> = given
                .filter_map(|url| Url::parse(url.as_str()?, None))
                .collect();
            if urls.is_empty() {
                let places: Vec<u32> = {
                    let frames = agent.kept.frames.borrow();
                    frames.iter().map(|frame| frame.place).collect()
                };
                let own = places
                    .into_iter()
                    .filter(|place| agent.top_of(*place) == session.place);
                urls = own
                    .filter_map(|place| Url::parse(&agent.address_at(place), None))
                    .collect();
            }
            let jar = agent.loader().jar.lock();
            let known = jar.all().into_iter();
            let fits = known.filter(|cookie| urls.iter().any(|url| cookie.is_for(url)));
            let shown = fits.map(crate::cookies::describe).collect();
            Ok(object! { "cookies": Json::Array(shown) })
        }
        "getAllCookies" => crate::cookies::run(&agent.loader().jar, "getCookies", params)
            .unwrap_or_else(|| unknown("Network.getAllCookies")),
        "setCookie" => {
            let page = Url::parse(&agent.address_at(session.place), None);
            let cookie = crate::cookies::read(params, page.as_ref())?;
            agent.loader().jar.lock().store(cookie, false);
            Ok(object! { "success": true })
        }
        "setCookies" => {
            let page = Url::parse(&agent.address_at(session.place), None);
            let given = params.get("cookies").items().iter();
            let made: Result<Vec<_>, _> = given
                .map(|cookie| crate::cookies::read(cookie, page.as_ref()))
                .collect();
            let mut jar = agent.loader().jar.lock();
            for cookie in made? {
                jar.store(cookie, false);
            }
            Ok(nothing())
        }
        "deleteCookies" => {
            let wanted = text(params, "name")?;
            let url = params.get("url").as_str();
            let url = url.and_then(|url| Url::parse(url, None));
            let page = Url::parse(&agent.address_at(session.place), None);
            let domain = params.get("domain").as_str();
            let host = match domain {
                Some(domain) => Some(domain.trim_start_matches('.').to_owned()),
                None => url.or(page).map(|url| url.hostname()),
            };
            let path = params.get("path").as_str();
            agent.loader().jar.lock().remove(|cookie| {
                cookie.name == wanted
                    && host.as_ref().is_none_or(|host| cookie.domain == *host)
                    && path.is_none_or(|path| cookie.path == path)
            });
            Ok(nothing())
        }
        "clearBrowserCookies" => {
            agent.loader().jar.lock().remove(|_| true);
            Ok(nothing())
        }
        "getRequestPostData" => {
            let id = format!("post {}", text(params, "requestId")?);
            let bodies = agent.traffic.bodies.borrow();
            match bodies.iter().rev().find(|(known, _)| *known == id) {
                Some((_, body)) => Ok(show_post(body)),
                None => fail("No resource with given id was found"),
            }
        }
        "canClearBrowserCache" | "canClearBrowserCookies" | "canEmulateNetworkConditions" => {
            Ok(object! { "result": true })
        }
        "setBypassServiceWorker" => {
            let bypasses = is_set(params, "bypass");
            agent.web().bypasses_workers.set(bypasses);
            Ok(nothing())
        }
        "streamResourceContent" => agent.stream_content(text(params, "requestId")?),
        "setCacheDisabled" => {
            agent.loader().overrides.borrow_mut().skips_cache = is_set(params, "cacheDisabled");
            Ok(nothing())
        }
        "clearBrowserCache" => {
            if let Some(cache) = &agent.loader().overrides.borrow().cache {
                web::shared::lock(cache).clear();
            }
            Ok(nothing())
        }
        "setAttachDebugStack"
        | "setAcceptedEncodings"
        | "clearAcceptedEncodingsOverride"
        | "enableReportingApi"
        | "configureDurableMessages" => Ok(nothing()),
        _ => unknown(&format!("Network.{name}")),
    }
}

/// Runs a command of the `Fetch` domain. Returns nothing if the answer comes
/// later.
pub fn run_fetch(
    agent: &Agent,
    session: &Rc<Session>,
    name: &str,
    command: &Command,
) -> Option<Answer> {
    let params = &command.params;
    let answer = match name {
        "enable" => {
            let given = params.get("patterns").items();
            let read = |given: &Json| Pattern {
                address: given.get("urlPattern").as_str().unwrap_or("*").to_owned(),
                kind: given.get("resourceType").as_str().map(str::to_owned),
                is_response: given.get("requestStage").as_str() == Some("Response"),
            };
            let mut patterns: Vec<Pattern> = given.iter().map(read).collect();
            if patterns.is_empty() {
                patterns.push(read(&nothing()));
            }
            let knows = is_set(params, "handleAuthRequests");
            let mut all = agent.traffic.patterns.borrow_mut();
            all.insert(session.number, (patterns, knows));
            Ok(nothing())
        }
        "disable" => {
            agent.let_go(session);
            Ok(nothing())
        }
        "getResponseBody" => {
            let ticket = match find_paused(agent, params, |paused| paused.ticket) {
                Ok(ticket) => ticket,
                Err(failure) => return Some(Err(failure)),
            };
            match agent.loader().parked_body(ticket) {
                None if agent.loader().parked_head(ticket).is_some() => {
                    let waiting = (ticket, command.id, Rc::clone(session));
                    agent.traffic.parked.borrow_mut().push(waiting);
                    return None;
                }
                body => show_parked(body),
            }
        }
        "continueRequest" => go_on(agent, params),
        "continueResponse" => change_response(agent, params),
        "continueWithAuth" => log_in(agent, params),
        "fulfillRequest" => fulfill(agent, params),
        "failRequest" => refuse(agent, params),
        _ => unknown(&command.method),
    };
    Some(answer)
}

/// Looks at something that is held.
fn find_paused<R>(
    agent: &Agent,
    params: &Json,
    look: impl FnOnce(&Paused) -> R,
) -> Result<R, Failure> {
    let name = text(params, "requestId")?;
    match agent.traffic.paused.borrow().get(name) {
        Some(paused) => Ok(look(paused)),
        None => invalid("Invalid InterceptionId."),
    }
}

/// Takes something that is held.
fn take_paused(agent: &Agent, params: &Json) -> Result<Paused, Failure> {
    let name = text(params, "requestId")?;
    match agent.traffic.paused.borrow_mut().remove(name) {
        Some(paused) => Ok(paused),
        None => invalid("Invalid InterceptionId."),
    }
}

/// Lets something go on, perhaps with changes.
fn go_on(agent: &Agent, params: &Json) -> Answer {
    let url = match params.get("url").as_str() {
        Some(url) => match Url::parse(url, None) {
            Some(url) => Some(url),
            None => return invalid("Invalid URL"),
        },
        None => None,
    };
    let method = params.get("method").as_str();
    let body = params
        .get("postData")
        .as_str()
        .map(from_base64)
        .transpose()?;
    let headers = params.get("headers");
    let headers = (!headers.is_null()).then(|| read_headers(headers));
    check_headers(headers.as_deref().unwrap_or_default())?;
    let paused = take_paused(agent, params)?;
    agent.go_on(paused, |request| {
        if let Some(url) = url {
            request.url = url;
        }
        if let Some(method) = method {
            method.clone_into(&mut request.method);
        }
        if let Some(body) = body {
            request.body = Some(body);
        }
        if let Some(mut headers) = headers {
            let has = |list: &[(String, String)], name: &str| {
                list.iter()
                    .any(|(known, _)| known.eq_ignore_ascii_case(name))
            };
            let old = &request.headers;
            headers.retain(|(name, _)| {
                let is_known = request.body.is_some() || has(old, name);
                is_known || !name.to_ascii_lowercase().starts_with("content-")
            });
            headers.retain(|(name, _)| !name.eq_ignore_ascii_case("cookie"));
            request.headers = headers;
        }
    });
    Ok(nothing())
}

/// Checks that headers can be sent.
///
/// # Errors
///
/// Fails when one of them holds the end of a line or a zero.
fn check_headers(headers: &[(String, String)]) -> Result<(), Failure> {
    let is_broken = |text: &str| text.contains(['\r', '\n', '\0']);
    let mut all = headers.iter();
    match all.any(|(name, value)| is_broken(name) || is_broken(value)) {
        true => invalid("Invalid header"),
        false => Ok(()),
    }
}

/// Lets a response go on with another status or headers.
fn change_response(agent: &Agent, params: &Json) -> Answer {
    let paused = take_paused(agent, params)?;
    let status = params.get("responseCode").as_i64();
    let headers = params.get("responseHeaders");
    let phrase = params.get("responsePhrase").as_str();
    agent.loader().change_parked(paused.ticket, |head| {
        if let Some(status) = status.and_then(|status| u16::try_from(status).ok()) {
            head.status = status;
        }
        if let Some(phrase) = phrase {
            phrase.clone_into(&mut head.reason);
        }
        if !headers.is_null() {
            let mut made = Headers::default();
            for (name, value) in read_headers(headers) {
                made.push(name, value);
            }
            head.headers = made;
        }
    });
    agent.resume(paused.ticket);
    Ok(nothing())
}

/// Answers a server that wants a name and password.
fn log_in(agent: &Agent, params: &Json) -> Answer {
    let paused = take_paused(agent, params)?;
    let given = params.get("authChallengeResponse");
    match given.get("response").as_str() {
        Some("ProvideCredentials") => {
            let user = given.get("username").as_str().unwrap_or("");
            let password = given.get("password").as_str().unwrap_or("");
            agent.loader().log_in(paused.ticket, user, password);
        }
        Some("CancelAuth" | "Default") => agent.resume(paused.ticket),
        _ => return invalid("Unrecognized authChallengeResponse"),
    }
    Ok(nothing())
}

/// Returns the usual text for a status.
fn phrase_for(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        206 => "Partial Content",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        304 => "Not Modified",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        410 => "Gone",
        418 => "I'm a teapot",
        422 => "Unprocessable Entity",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "",
    }
}

/// Answers a request without a server.
fn fulfill(agent: &Agent, params: &Json) -> Answer {
    let status = crate::message::number(params, "responseCode")? as u16;
    let body = params.get("body").as_str().map(from_base64).transpose()?;
    let body = body.unwrap_or_default();
    let mut headers = read_headers(params.get("responseHeaders"));
    if headers.is_empty()
        && let Some(packed) = params.get("binaryResponseHeaders").as_str()
    {
        let packed = String::from_utf8_lossy(&from_base64(packed)?).into_owned();
        let split = packed.split('\0').filter_map(|line| line.split_once(':'));
        headers = split
            .map(|(name, value)| (name.trim().to_owned(), value.trim().to_owned()))
            .collect();
    }
    check_headers(&headers)?;
    let phrase = params.get("responsePhrase").as_str();
    let phrase = phrase.unwrap_or_else(|| phrase_for(status)).to_owned();
    let paused = take_paused(agent, params)?;
    let ticket = paused.ticket;
    let request = agent.loader().held(ticket);
    let request = request.or_else(|| Some(agent.loader().parked_head(ticket)?.0));
    let Some(request) = request else {
        return Ok(nothing());
    };
    let mut made = Headers::default();
    for (name, value) in &headers {
        made.push(name.as_str(), value.as_str());
    }
    let head = Head {
        status,
        reason: phrase.clone(),
        headers: made,
        version: Version::Http11,
        remote: None,
        connection: (0, false),
        tls: None,
        timing: None,
        size: 0,
    };
    agent.tell_answer(ticket, &request, &head, Source::Server);
    let mut response = Response::new(request.url, status, headers, body);
    response.status_text = phrase;
    agent.loader().answer_held(ticket, Ok(response));
    Ok(nothing())
}

/// Lets a request fail.
fn refuse(agent: &Agent, params: &Json) -> Answer {
    let why = match text(params, "errorReason")? {
        "Aborted" => "net::ERR_ABORTED",
        "TimedOut" => "net::ERR_TIMED_OUT",
        "AccessDenied" => "net::ERR_ACCESS_DENIED",
        "ConnectionClosed" => "net::ERR_CONNECTION_CLOSED",
        "ConnectionReset" => "net::ERR_CONNECTION_RESET",
        "ConnectionRefused" => "net::ERR_CONNECTION_REFUSED",
        "ConnectionAborted" => "net::ERR_CONNECTION_ABORTED",
        "ConnectionFailed" => "net::ERR_CONNECTION_FAILED",
        "NameNotResolved" => "net::ERR_NAME_NOT_RESOLVED",
        "InternetDisconnected" => "net::ERR_INTERNET_DISCONNECTED",
        "AddressUnreachable" => "net::ERR_ADDRESS_UNREACHABLE",
        "BlockedByClient" => "net::ERR_BLOCKED_BY_CLIENT",
        "BlockedByResponse" => "net::ERR_BLOCKED_BY_RESPONSE",
        "Failed" => "net::ERR_FAILED",
        _ => return invalid("Unknown errorReason"),
    };
    let paused = take_paused(agent, params)?;
    agent
        .loader()
        .answer_held(paused.ticket, Err(why.to_owned()));
    Ok(nothing())
}
