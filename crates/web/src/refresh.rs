//! Documents that ask to be replaced after a while, with
//! `<meta http-equiv="refresh">`.

use crate::document::{Ready, info};
use crate::form::attribute;
use crate::navigation::How;
use crate::web::Web;
use dom::{NodeRef, name};
use js::value::Value;
use url::Url;

/// What the spec counts as space.
const SPACE: [char; 5] = [' ', '\t', '\n', '\x0c', '\r'];

/// Reads the value of a refresh: after how many seconds, and the address as it
/// is written, which is empty for the same document. Returns nothing if the
/// value asks for nothing.
fn parse(input: &str) -> Option<(u32, &str)> {
    let input = input.trim_start_matches(SPACE);
    let digits = input.len()
        - input
            .trim_start_matches(|at: char| at.is_ascii_digit())
            .len();
    if digits == 0 && !input.starts_with('.') {
        return None;
    }
    let time = match &input[..digits] {
        "" => 0,
        number => number.parse().unwrap_or(u32::MAX),
    };
    let rest = input[digits..].trim_start_matches(|at: char| at.is_ascii_digit() || at == '.');
    if rest.is_empty() {
        return Some((time, ""));
    }
    if !rest.starts_with(SPACE) && !rest.starts_with([';', ',']) {
        return None;
    }
    let rest = rest.trim_start_matches(SPACE);
    let rest = rest.strip_prefix([';', ',']).unwrap_or(rest);
    Some((time, address(rest.trim_start_matches(SPACE))))
}

/// Takes the address out of what follows the time of a refresh, which may
/// begin with `url=` and may be quoted.
fn address(text: &str) -> &str {
    let named = text
        .get(..3)
        .filter(|start| start.eq_ignore_ascii_case("url"))
        .and_then(|_| text[3..].trim_start_matches(SPACE).strip_prefix('='))
        .map(|rest| rest.trim_start_matches(SPACE));
    let starts_url = text.starts_with(['u', 'U']);
    let rest = match named {
        Some(rest) => rest,
        None if starts_url => return text,
        None => text,
    };
    match rest.chars().next() {
        Some(quote @ ('"' | '\'')) => rest[1..].split(quote).next().unwrap_or(""),
        _ => rest,
    }
}

impl Web {
    /// Follows a `meta` element that entered a document and asks for another
    /// one. Only the first that does counts.
    pub fn note_refresh(&self, node: NodeRef) {
        let is_refresh = attribute(node, name::http_equiv)
            .is_some_and(|value| value.eq_ignore_ascii_case("refresh"));
        if !is_refresh || crate::node::root(node).as_shadow().is_some() {
            return;
        }
        let content = attribute(node, name::content).unwrap_or_default();
        self.declare_refresh(node.owner(), &content);
    }

    /// Notes what a document asked to be replaced by and when, unless it did
    /// so before or the value asks for nothing.
    pub fn declare_refresh(&self, document: NodeRef, content: &str) {
        let Some(own) = info(document) else { return };
        if own.global.get().is_none() || own.is_refreshing.get() {
            return;
        }
        let Some((time, text)) = parse(content) else {
            return;
        };
        let url = match text {
            "" => Some(own.url.borrow().clone()),
            text => self.resolve_url(document, text),
        };
        if self.is_without_scripts(document) {
            let message = format!(
                "Refused to execute the redirect specified via '<meta http-equiv='refresh' \
                 content='{content}'>'. The document is sandboxed, and the 'allow-scripts' \
                 keyword is not set."
            );
            self.report_to_console(document, "security", &message);
            return;
        }
        let Some(url) = url.filter(|url| url.scheme() != "javascript") else {
            return;
        };
        own.is_refreshing.set(true);
        *own.refresh.borrow_mut() = Some((time, url));
        if own.ready.get() == Ready::Complete {
            self.start_refresh(document);
        }
    }

    /// Starts to count the time of the refresh a loaded document asked for.
    pub fn start_refresh(&self, document: NodeRef) {
        let Some(own) = info(document) else { return };
        let Some(global) = own.global.get() else {
            return;
        };
        let Some((time, url)) = own.refresh.borrow_mut().take() else {
            return;
        };
        let realm = self.realm_of_window(global);
        self.in_realm(realm, || {
            let held = vec![self.text(&url.to_string()), Value::from(time <= 1)];
            let run = self.new_native(self.key("refresh"), 0, refresh, held);
            crate::window::after(self, run.into(), f64::from(time) * 1000.0);
        });
    }
}

/// Replaces the document whose window the running timer belongs to.
fn refresh(vm: &js::vm::Vm, args: &js::vm::Args) -> js::value::Result {
    let web = Web::of(vm);
    let global = web.realm().global;
    let text = web.string(args.capture(0));
    if let Some(url) = Url::parse(&text, None) {
        let document = web.scope_of(global).map(|scope| scope.document());
        let own = document.and_then(info);
        let how = if own.is_some_and(|own| *own.url.borrow() == url) {
            How::Reload
        } else if args.capture(1) == Value::TRUE {
            How::Replace
        } else {
            How::Push
        };
        let request = web.request_for(global, url, false);
        web.visit(global, global, request, None, how);
    }
    Ok(Value::UNDEFINED)
}
