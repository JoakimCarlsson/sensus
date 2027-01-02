//! Asking for the scripts and style sheets further down in a document while its
//! parser waits for a script.

use crate::csp::Use;
use crate::document::{Ready, info};
use crate::fetching::{Outcome, Request, Work, is_policy, is_trustworthy};
use crate::web::Web;
use css::media::MediaList;
use dom::{Atom, NodeRef, name};
use gc::{AnyGc, Gc};
use html::{State, Tag, Token, Tokenizer};
use url::Url;

/// The most requests that are made ahead for one document.
const MOST: usize = 256;

/// What was found out about a document ahead of its parser.
#[derive(Default)]
pub struct Ahead {
    /// Whether the rest of the source was looked through.
    is_done: bool,
    /// Answers that no element asked for yet.
    arrived: Vec<(Request, Outcome)>,
}

/// Something that will be needed.
struct Found {
    /// The address as it was written.
    address: String,
    /// What it is for, as `Sec-Fetch-Dest` names it.
    destination: &'static str,
    /// The attribute `crossorigin`.
    shared: Option<String>,
    /// The attribute `referrerpolicy` in lower case.
    policy: String,
    /// The attribute `nonce`.
    nonce: String,
}

/// Returns an attribute of a tag, or an empty text.
fn read(tag: &Tag, local: Atom) -> &str {
    tag.attribute(local).unwrap_or_default()
}

/// Reports whether a tag starts a plain script with an address that will run.
fn is_plain_script(tag: &Tag) -> bool {
    let kind = read(tag, name::type_).trim();
    let is_plain = ["", "text/javascript", "application/javascript"]
        .iter()
        .any(|own| kind.eq_ignore_ascii_case(own));
    let is_odd = [name::nomodule, name::language, name::for_]
        .iter()
        .any(|local| tag.attribute(*local).is_some());
    is_plain && !is_odd && !read(tag, name::src).is_empty()
}

/// Reports whether a tag asks for a style sheet that a device uses.
fn is_used_sheet(tag: &Tag, device: &css::media::Device) -> bool {
    let rel = read(tag, name::rel).to_ascii_lowercase();
    let has = |wanted: &str| rel.split_ascii_whitespace().any(|word| word == wanted);
    let kind = read(tag, name::type_).trim();
    has("stylesheet")
        && !has("alternate")
        && (kind.is_empty() || kind.eq_ignore_ascii_case("text/css"))
        && tag.attribute(name::disabled).is_none()
        && !read(tag, name::href).is_empty()
        && MediaList::parse(read(tag, name::media)).matches(device)
}

/// Reports whether a tag may change which requests are allowed or what they
/// say, so that nothing after it can be told ahead.
fn changes_requests(tag: &Tag) -> bool {
    let equivalent = read(tag, name::http_equiv);
    tag.name == name::meta
        && (equivalent.eq_ignore_ascii_case("content-security-policy")
            || read(tag, name::name).eq_ignore_ascii_case("referrer"))
}

/// Returns how the text after a start tag is read where scripts run.
fn state_after(tag: &Tag) -> State {
    match tag.name.as_str() {
        "script" => State::Script,
        "style" | "xmp" | "iframe" | "noembed" | "noframes" | "noscript" => State::Rawtext,
        "title" | "textarea" => State::Rcdata,
        "plaintext" => State::Plaintext,
        _ => State::Data,
    }
}

/// Returns what the scripts and style sheets in a source ask for, and the
/// address the first `base` element in it states.
fn look_through(source: &str, device: &css::media::Device) -> (Vec<Found>, Option<String>) {
    let mut tokenizer = Tokenizer::new();
    tokenizer.feed(source);
    let (mut found, mut base, mut templates) = (Vec::new(), None, 0usize);
    while found.len() < MOST
        && let Some(token) = tokenizer.next(false)
    {
        let tag = match token {
            Token::Start(tag) => tag,
            Token::End(tag) => {
                if tag.name == name::template {
                    templates = templates.saturating_sub(1);
                }
                continue;
            }
            Token::End0fInput => break,
            _ => continue,
        };
        tokenizer.set_state(state_after(&tag));
        if tag.name == name::template {
            templates += 1;
        }
        if templates > 0 {
            continue;
        }
        if changes_requests(&tag) {
            break;
        }
        if tag.name == name::base && base.is_none() {
            base = tag.attribute(name::href).map(str::to_owned);
        }
        let (local, destination) = match tag.name {
            name::script if is_plain_script(&tag) => (name::src, "script"),
            name::link if is_used_sheet(&tag, device) => (name::href, "style"),
            _ => continue,
        };
        found.push(Found {
            address: read(&tag, local).to_owned(),
            destination,
            shared: tag.attribute(name::crossorigin).map(str::to_owned),
            policy: read(&tag, name::referrerpolicy).to_ascii_lowercase(),
            nonce: read(&tag, name::nonce).to_owned(),
        });
    }
    (found, base)
}

impl Web {
    /// Asks for what the rest of a document needs while its parser waits. This
    /// happens once for each document.
    pub fn ask_ahead(&self, document: NodeRef) {
        let Some(own) = info(document) else { return };
        let global = own.global.get();
        if own.ahead.borrow().is_done || global.is_none() || own.ready.get() != Ready::Loading {
            return;
        }
        own.ahead.borrow_mut().is_done = true;
        if !self.device.get().has_scripts || self.is_without_scripts(document) {
            return;
        }
        let device = self.device_for(global);
        let (found, base) = {
            let mut parser = own.parser.borrow_mut();
            let Some(parser) = &mut *parser else { return };
            look_through(parser.tokenizer().rest(), &device)
        };
        let has_base = dom::Tree::descendants(document).any(|node| {
            node.is_html(name::base) && crate::form::attribute(node, name::href).is_some()
        });
        let own_base = self.base_url(document);
        let base = base
            .filter(|_| !has_base)
            .and_then(|base| Url::parse(&base, Some(&own_base)))
            .unwrap_or(own_base);
        let mut asked: Vec<Request> = Vec::new();
        for one in found {
            let Some(request) = self.request_ahead(document, &base, &one) else {
                continue;
            };
            if !asked.iter().any(|known| known.is_same(&request)) {
                asked.push(request.clone());
                self.send_ahead(document, request);
            }
        }
    }

    /// Returns the request the element of something found will make, if nothing
    /// forbids it.
    fn request_ahead(&self, document: NodeRef, base: &Url, one: &Found) -> Option<Request> {
        let url = Url::parse_encoded(&one.address, Some(base), self.encoding_in(document))?;
        if !["http", "https"].contains(&url.scheme()) {
            return None;
        }
        let is_mixed = base.scheme() == "https" && url.scheme() == "http" && !is_trustworthy(&url);
        let wanted = Use::Load {
            destination: one.destination,
            url: &url,
            nonce: &one.nonce,
            is_parsed: true,
        };
        if is_mixed || !self.would_allow(document, wanted) {
            return None;
        }
        let initiator = match one.destination {
            "script" => "script",
            _ => "link",
        };
        let request = self.request(document, url, one.destination);
        let request = request.made_by(initiator);
        let mut request = request.shared_with(one.shared.as_deref());
        if is_policy(&one.policy) {
            request.policy.clone_from(&one.policy);
        }
        Some(request)
    }

    /// Sends a request no element made yet and keeps the answer for one.
    fn send_ahead(&self, document: NodeRef, request: Request) {
        let asked = request.clone();
        self.fetch_early(request, vec![document.erase()], move |_, held, outcome| {
            let document: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            if let Some(own) = info(document).filter(|own| own.parser.borrow().is_some()) {
                own.ahead.borrow_mut().arrived.push((asked, outcome));
            }
        });
    }

    /// Hands a request of an element over to one that was made ahead. Returns
    /// what is to be done with the answer if there is none.
    pub fn take_ahead(
        &self,
        document: NodeRef,
        request: &Request,
        held: Vec<AnyGc>,
        work: Work,
    ) -> Option<(Vec<AnyGc>, Work)> {
        let arrived = info(document).and_then(|own| {
            let arrived = &mut own.ahead.borrow_mut().arrived;
            let at = arrived.iter().position(|(own, _)| own.is_same(request))?;
            Some(arrived.swap_remove(at).1)
        });
        match arrived {
            Some(outcome) => {
                self.queue_task(held, move |web, held| work(web, held, outcome));
                None
            }
            None => self.join_early(request, held, work),
        }
    }

    /// Forgets the answers no element of a document asked for.
    pub fn forget_ahead(&self, document: NodeRef) {
        if let Some(own) = info(document) {
            own.ahead.borrow_mut().arrived = Vec::new();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns the addresses a source asks for.
    fn addresses(source: &str) -> Vec<String> {
        let (found, _) = look_through(source, &css::media::Device::default());
        found.into_iter().map(|one| one.address).collect()
    }

    /// Scripts and sheets are found, but not those in scripts, comments and
    /// templates.
    #[test]
    fn finds_what_will_be_needed() {
        let source = "<script>'<script src=no.js>'</script><!-- <script src=no.js></script> -->\
            <script src=a.js></script><link rel=stylesheet href=b.css><template>\
            <script src=no.js></script></template><noscript><link rel=stylesheet href=no.css>\
            </noscript><script type=module src=no.js></script><script async src=c.js></script>";
        assert_eq!(addresses(source), ["a.js", "b.css", "c.js"]);
    }

    /// Nothing is asked for that a policy further up may forbid.
    #[test]
    fn stops_at_policies() {
        let source = "<script src=a.js></script><meta http-equiv=Content-Security-Policy \
            content=\"script-src 'none'\"><script src=b.js></script>";
        assert_eq!(addresses(source), ["a.js"]);
    }
}
