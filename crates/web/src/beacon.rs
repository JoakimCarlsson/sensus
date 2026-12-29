//! Requests whose answers nobody reads: `sendBeacon` and those of links with a
//! `ping` attribute.

use crate::bind::{Class, call};
use crate::fetching::{Mode, Request, is_safe_header};
use crate::http::extract;
use crate::web::Web;
use dom::{Atom, NodeRef};
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use url::Url;

/// The most bytes a program can send without waiting for an answer.
const MOST_BYTES: usize = 64 << 10;

/// Sends a request that goes on without the window that asks.
fn send(web: &Web, mut request: Request, initiator: &'static str) {
    request.api = "Ping";
    request.method = "POST".to_owned();
    request.is_lasting = true;
    web.guard(&mut request, web.document(), None);
    web.fetch(request.made_by(initiator), Vec::new(), |_, _, _| {});
}

/// `Navigator.sendBeacon`
fn send_beacon(web: &Web, _: Obj, args: &[Value]) -> Result {
    let text = web.string(args[0]);
    let url = web.resolve_plain_url(web.document(), &text);
    let Some(url) = url.filter(|url| ["http", "https"].contains(&url.scheme())) else {
        let message = "Beacons are only supported over HTTP(S).";
        return Err(web.fail(ErrorKind::Type, message));
    };
    let mut request = web.request(web.document(), url, "");
    if !args[1].is_nullish() {
        let (body, kind) = extract(web, args[1]);
        if body.len() > MOST_BYTES {
            return Ok(Value::FALSE);
        }
        request.body = Some(body);
        if let Some(kind) = kind {
            if !is_safe_header("content-type", &kind) {
                request.mode = Mode::Cors;
            }
            request.headers.push(("Content-Type".to_owned(), kind));
        }
    }
    send(web, request, "beacon");
    Ok(Value::TRUE)
}

impl Web {
    /// Tells the servers a link names that it is followed to `target`.
    pub fn send_pings(&self, link: NodeRef, target: &Url) {
        let Some(named) = crate::form::attribute(link, Atom::new("ping")) else {
            return;
        };
        let document = link.owner();
        let from = self.referrer_url(document);
        for text in named.split_ascii_whitespace() {
            let url = self.resolve_url(document, text);
            let Some(url) = url.filter(|url| ["http", "https"].contains(&url.scheme())) else {
                continue;
            };
            let mut request = self.request(document, url, "");
            let mut add = |name: &str, value: String| {
                request.own_headers.push((name.to_owned(), value));
            };
            add("Content-Type", "text/ping".to_owned());
            add("Ping-To", target.to_string());
            let is_near = from.origin() == request.url.origin();
            if is_near || from.scheme() != "https" {
                let shown = from.without_fragment().to_string();
                request.own_headers.push(("Ping-From".to_owned(), shown));
            }
            request.referrer = None;
            request.body = Some(b"PING".to_vec());
            send(self, request, "ping");
        }
    }
}

/// The members.
pub const CLASSES: &[Class] = &[("Navigator", &[call("sendBeacon", send_beacon)])];
