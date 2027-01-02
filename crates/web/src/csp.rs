//! Content Security Policy: reading policies and enforcing them.

use crate::confines::Confines;
use crate::document::info;
use crate::event;
use crate::fetching::{Request, Response};
use crate::object::data;
use crate::watch::Twin;
use crate::web::Web;
use dom::{NodeRef, name};
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use ring::digest;
use std::rc::Rc;
use url::Url;

/// One policy a document was given.
#[derive(Debug)]
pub struct Policy {
    /// The text it was read from.
    pub text: String,
    /// The directives by their names in lower case, each with its sources.
    directives: Vec<(String, Vec<String>)>,
    /// Whether violations are only reported.
    pub reports_only: bool,
}

/// What a page is about to do that a policy may forbid.
#[derive(Clone, Copy)]
pub enum Use<'a> {
    /// Loading something from an address.
    Load {
        /// What it is for, as `Sec-Fetch-Dest` names it.
        destination: &'a str,
        /// The address.
        url: &'a Url,
        /// The `nonce` of the element that asks.
        nonce: &'a str,
        /// Whether the parser put that element there.
        is_parsed: bool,
    },
    /// Running or applying something written into the document.
    Inline {
        /// What it is.
        kind: Inline,
        /// The `nonce` of the element that has it.
        nonce: &'a str,
        /// The text.
        text: &'a str,
    },
    /// Running a text as a program.
    Eval,
}

/// The kinds of things written into a document.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Inline {
    /// The text of a `script` element.
    Script,
    /// An attribute such as `onclick`.
    Handler,
    /// The text of a `style` element.
    Style,
    /// A `style` attribute.
    StyleAttribute,
    /// An address that is a program.
    ScriptUrl,
}

impl Use<'_> {
    /// Returns the directives that decide about this, the first one a policy
    /// has being the one that counts.
    fn directives(&self) -> &'static [&'static str] {
        const SCRIPT: &[&str] = &["script-src-elem", "script-src", "default-src"];
        const WORKER: &[&str] = &["worker-src", "child-src", "script-src", "default-src"];
        match *self {
            Use::Load { destination, .. } => match destination {
                "script" => SCRIPT,
                "style" => &["style-src-elem", "style-src", "default-src"],
                "image" => &["img-src", "default-src"],
                "font" => &["font-src", "default-src"],
                "" | "json" => &["connect-src", "default-src"],
                "worker" | "sharedworker" | "serviceworker" => WORKER,
                "iframe" | "frame" => &["frame-src", "child-src", "default-src"],
                "audio" | "video" | "track" => &["media-src", "default-src"],
                "object" | "embed" => &["object-src", "default-src"],
                "manifest" => &["manifest-src", "default-src"],
                "form" => &["form-action"],
                _ => &[],
            },
            Use::Inline { kind, .. } => match kind {
                Inline::Script | Inline::ScriptUrl => SCRIPT,
                Inline::Handler => &["script-src-attr", "script-src", "default-src"],
                Inline::Style => &["style-src-elem", "style-src", "default-src"],
                Inline::StyleAttribute => &["style-src-attr", "style-src", "default-src"],
            },
            Use::Eval => &["script-src", "default-src"],
        }
    }
}

impl Policy {
    /// Reads the policies of a header or `meta` element, which commas separate.
    pub fn parse(text: &str, reports_only: bool) -> impl Iterator<Item = Rc<Policy>> + '_ {
        text.split(',').filter_map(move |text| {
            let text = text.trim();
            let mut directives: Vec<(String, Vec<String>)> = Vec::new();
            for part in text.split(';') {
                let mut words = part.split_ascii_whitespace();
                let Some(name) = words.next().map(str::to_ascii_lowercase) else {
                    continue;
                };
                if directives.iter().all(|(known, _)| *known != name) {
                    directives.push((name, words.map(str::to_owned).collect()));
                }
            }
            (!directives.is_empty()).then(|| {
                Rc::new(Policy {
                    text: text.to_owned(),
                    directives,
                    reports_only,
                })
            })
        })
    }

    /// Reads the policies of a `meta` element, which may not sandbox nor say
    /// who may embed the document.
    pub fn parse_meta(text: &str) -> impl Iterator<Item = Rc<Policy>> + '_ {
        Policy::parse(text, false).filter_map(|policy| {
            let mut policy = Rc::into_inner(policy)?;
            policy.directives.retain(|(name, _)| {
                !["sandbox", "frame-ancestors", "report-uri"].contains(&name.as_str())
            });
            Some(Rc::new(policy))
        })
    }

    /// Returns the sources of a directive.
    pub fn get(&self, name: &str) -> Option<&[String]> {
        let found = self.directives.iter().find(|(own, _)| own == name);
        found.map(|(_, sources)| sources.as_slice())
    }

    /// Returns the directive that forbids something, if one does, for a
    /// document whose own address is given.
    fn forbids(&self, wanted: Use, own: Option<&Url>) -> Option<(&'static str, &[String])> {
        let (name, sources) = wanted
            .directives()
            .iter()
            .find_map(|name| Some((*name, self.get(name)?)))?;
        (!permits(sources, wanted, own)).then_some((name, sources))
    }
}

/// Reports whether a list of sources allows something.
fn permits(sources: &[String], wanted: Use, own: Option<&Url>) -> bool {
    let has = |word: &str| {
        sources
            .iter()
            .any(|source| source.eq_ignore_ascii_case(word))
    };
    let is_keyed = sources.iter().any(|source| {
        let source = source.to_ascii_lowercase();
        source.starts_with("'nonce-") || source.starts_with("'sha")
    });
    let has_nonce = |nonce: &str| {
        !nonce.is_empty()
            && sources.iter().any(|source| {
                let inner = source.strip_prefix("'nonce-");
                inner.and_then(|inner| inner.strip_suffix('\'')) == Some(nonce)
            })
    };
    match wanted {
        Use::Eval => has("'unsafe-eval'"),
        Use::Inline { kind, nonce, text } => {
            let is_element = matches!(kind, Inline::Script | Inline::Style);
            let is_hashed = (is_element || has("'unsafe-hashes'")) && has_hash(sources, text);
            let is_dynamic =
                has("'strict-dynamic'") && !matches!(kind, Inline::Style | Inline::StyleAttribute);
            is_element && has_nonce(nonce)
                || is_hashed
                || has("'unsafe-inline'") && !is_keyed && !is_dynamic
        }
        Use::Load {
            destination,
            url,
            nonce,
            is_parsed,
        } => {
            let is_script = ["script", "worker", "sharedworker", "serviceworker"];
            if ["script", "style"].contains(&destination) && has_nonce(nonce) {
                return true;
            }
            if is_script.contains(&destination) && has("'strict-dynamic'") {
                return !is_parsed;
            }
            sources.iter().any(|source| matches_url(source, url, own))
        }
    }
}

/// Reports whether a source names the hash of a text.
fn has_hash(sources: &[String], text: &str) -> bool {
    let known = [
        ("'sha256-", &digest::SHA256),
        ("'sha384-", &digest::SHA384),
        ("'sha512-", &digest::SHA512),
    ];
    known.iter().any(|(prefix, algorithm)| {
        let mut wanted = sources
            .iter()
            .filter_map(|source| source.strip_prefix(prefix)?.strip_suffix('\''))
            .peekable();
        if wanted.peek().is_none() {
            return false;
        }
        let actual = digest::digest(algorithm, text.as_bytes());
        wanted.any(|hash| {
            let hash = hash.replace('-', "+").replace('_', "/");
            let bytes = crate::coding::from_base64(hash.as_bytes());
            bytes.is_some_and(|bytes| bytes == actual.as_ref())
        })
    })
}

/// Reports whether a scheme of a source covers a scheme of an address, which
/// it does for the safer form of itself too.
fn covers(source: &str, url: &str) -> bool {
    source.eq_ignore_ascii_case(url)
        || matches!(
            (source, url),
            ("http", "https") | ("ws", "wss" | "http" | "https") | ("wss", "https")
        )
}

/// Reports whether a source expression covers an address.
pub fn matches_url(source: &str, url: &Url, own: Option<&Url>) -> bool {
    let scheme = url.scheme();
    let is_network = ["http", "https", "ws", "wss"].contains(&scheme);
    if source == "*" {
        return is_network || own.is_some_and(|own| own.scheme() == scheme);
    }
    if source.eq_ignore_ascii_case("'self'") {
        return own.is_some_and(|own| {
            let is_same_port = own.effective_port() == url.effective_port()
                || own.port().is_none() && url.port().is_none();
            own.hostname() == url.hostname() && is_same_port && covers(own.scheme(), scheme)
        });
    }
    if source.starts_with('\'') {
        return false;
    }
    if let Some(wanted) = source.strip_suffix(':')
        && !wanted.contains('/')
    {
        return covers(&wanted.to_ascii_lowercase(), scheme);
    }
    let (wanted, rest) = match source.split_once("://") {
        Some((wanted, rest)) => (Some(wanted.to_ascii_lowercase()), rest),
        None => (None, source),
    };
    let fits = match &wanted {
        Some(wanted) => covers(wanted, scheme),
        None => own.is_some_and(|own| covers(own.scheme(), scheme)) || is_network,
    };
    if !fits {
        return false;
    }
    let (authority, path) = match rest.find('/') {
        Some(at) => rest.split_at(at),
        None => (rest, ""),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) if !port.contains(']') => (host, Some(port)),
        _ => (authority, None),
    };
    let actual = url.hostname().to_ascii_lowercase();
    let host = host.to_ascii_lowercase();
    let is_host = match host.strip_prefix('*') {
        Some("") => true,
        Some(tail) => actual.ends_with(tail),
        None => actual == host,
    };
    let is_port = match port {
        Some("*") => true,
        Some(port) => port.parse().ok() == url.effective_port(),
        None => url.port().is_none(),
    };
    let actual = url.path();
    let is_path = match path {
        "" => true,
        path if path.ends_with('/') => actual.starts_with(path),
        path => actual == path,
    };
    is_host && is_port && is_path
}

/// Returns the message of a violation, worded as Chrome words it.
fn describe(wanted: Use, used: &str, sources: &[String]) -> String {
    let directive = format!("{used} {}", sources.join(" "));
    let directive = directive.trim_end();
    let asked = wanted.directives().first().copied().unwrap_or(used);
    let fallback = match asked != used {
        true => format!(
            " Note that '{asked}' was not explicitly set, so '{used}' is used as a fallback."
        ),
        false => String::new(),
    };
    let what = match wanted {
        Use::Eval => {
            return format!(
                "Evaluating a string as JavaScript violates the following Content Security Policy \
                 directive because 'unsafe-eval' is not an allowed source of script: \
                 \"{directive}\"."
            );
        }
        Use::Load {
            destination, url, ..
        } => match destination {
            "" | "json" => format!("Connecting to '{url}'"),
            "iframe" | "frame" => format!("Framing '{url}'"),
            "form" => format!("Sending form data to '{url}'"),
            "worker" | "sharedworker" | "serviceworker" => {
                format!("Creating a worker from '{url}'")
            }
            "style" => format!("Loading the stylesheet '{url}'"),
            other => format!("Loading the {other} '{url}'"),
        },
        Use::Inline { kind, .. } => match kind {
            Inline::Script => "Executing inline script".to_owned(),
            Inline::Handler => "Executing inline event handler".to_owned(),
            Inline::Style | Inline::StyleAttribute => "Applying inline style".to_owned(),
            Inline::ScriptUrl => "Running the JavaScript URL".to_owned(),
        },
    };
    format!(
        "{what} violates the following Content Security Policy directive: \"{directive}\".\
         {fallback} The action has been blocked."
    )
}

/// Returns the secret of an element for policies: the one a program gave it, or
/// else the one of its attribute.
pub fn nonce_of(node: NodeRef) -> String {
    let given = crate::info::info(node).and_then(|info| info.nonce.borrow().clone());
    given
        .or_else(|| crate::form::attribute(node, name::nonce))
        .unwrap_or_default()
}

impl Web {
    /// Returns the policies a document is under. Documents without an address
    /// of their own are under those of the document around them too. There are
    /// none for worlds of tools and when policies are bypassed.
    pub fn policies(&self, document: NodeRef) -> Vec<Rc<Policy>> {
        let mut found = Vec::new();
        if self.bypasses_csp.get() || data::<Twin>(&self.realm().global).is_some() {
            return found;
        }
        let mut next = Some(document);
        while let Some(document) = next.take() {
            let Some(own) = info(document) else { break };
            found.extend(own.csp.borrow().iter().cloned());
            let is_local = ["about", "blob", "data"].contains(&own.url.borrow().scheme());
            if is_local && !own.has_inherited_csp.get() {
                let around = own.global.get().and_then(|global| self.parent_of(global));
                next = around.and_then(|around| Some(self.scope_of(around)?.document()));
            }
        }
        found
    }

    /// Returns the address `'self'` stands for in a document.
    fn own_address(&self, document: NodeRef) -> Option<Url> {
        let global = info(document).and_then(|own| own.global.get());
        match global {
            Some(global) => Url::parse(&self.origin_of(global), None),
            None => info(document).map(|own| own.url.borrow().clone()),
        }
    }

    /// Puts a document under the policy a `meta` element in its head states.
    pub fn follow_policy(&self, node: NodeRef) {
        let is_policy = crate::form::attribute(node, name::http_equiv)
            .is_some_and(|name| name.eq_ignore_ascii_case("content-security-policy"));
        let is_in_head = node
            .parent()
            .is_some_and(|parent| parent.is_html(name::head));
        if !is_policy || !is_in_head {
            return;
        }
        let content = crate::form::attribute(node, name::content).unwrap_or_default();
        if let Some(info) = info(node.owner()) {
            info.csp.borrow_mut().extend(Policy::parse_meta(&content));
        }
    }

    /// Notes how much a `meta` element says others are told about its
    /// document.
    pub fn follow_referrer(&self, node: NodeRef) {
        let is_named = crate::form::attribute(node, name::name)
            .is_some_and(|name| name.eq_ignore_ascii_case("referrer"));
        let content = crate::form::attribute(node, name::content).filter(|_| is_named);
        let content = content.unwrap_or_default().to_ascii_lowercase();
        let policy = match content.as_str() {
            "never" => "no-referrer",
            "default" => "strict-origin-when-cross-origin",
            "always" => "unsafe-url",
            "origin-when-crossorigin" => "origin-when-cross-origin",
            other => other,
        };
        if crate::fetching::is_policy(policy)
            && let Some(info) = info(node.owner())
        {
            policy.clone_into(&mut info.policy.borrow_mut());
        }
    }

    /// Notes why a request of a document must not be sent, if it asks for
    /// something in the clear for a page that came safely, or if the policies
    /// of the document forbid it.
    pub fn guard(&self, request: &mut Request, document: NodeRef, element: Option<NodeRef>) {
        let nonce = element.map(nonce_of);
        self.guard_as(request, document, element, &nonce.unwrap_or_default());
    }

    /// Does what [`Web::guard`] does for a request with a nonce.
    pub fn guard_as(
        &self,
        request: &mut Request,
        document: NodeRef,
        element: Option<NodeRef>,
        nonce: &str,
    ) {
        let is_frame =
            element.is_some_and(|node| node.is_html(name::iframe) || node.is_html(name::frame));
        let destination = if is_frame {
            "iframe"
        } else {
            request.destination
        };
        if self.is_mixed(document, destination, &request.url) {
            request.refusal = Some("mixed-content");
            return;
        }
        let is_parsed = element.is_some_and(|node| self.info(node).is_parsed.get());
        let wanted = Use::Load {
            destination,
            url: &request.url,
            nonce,
            is_parsed,
        };
        if !self.allows(document, element, wanted) {
            request.refusal = Some("csp");
        }
    }

    /// Reports whether a page that came safely asks for something in the clear
    /// that could change it, and tells its console if so.
    pub fn is_mixed(&self, document: NodeRef, destination: &str, url: &Url) -> bool {
        if url.scheme() != "http"
            || crate::fetching::is_trustworthy(url)
            || ["image", "audio", "video"].contains(&destination)
        {
            return false;
        }
        let Some(own) = self
            .own_address(document)
            .filter(|own| own.scheme() == "https")
        else {
            return false;
        };
        let message = format!(
            "Mixed Content: The page at '{own}' was loaded over HTTPS, but requested an insecure \
             resource '{url}'. This request has been blocked; the content must be served over \
             HTTPS."
        );
        self.report_to_console(document, "security", &message);
        true
    }

    /// Reports whether the policies of a document allow something, without
    /// telling anyone if they do not.
    pub fn permits_quietly(&self, document: NodeRef, wanted: Use) -> bool {
        let policies = self.policies(document);
        if policies.is_empty() {
            return true;
        }
        let own = self.own_address(document);
        policies
            .iter()
            .filter(|policy| !policy.reports_only)
            .all(|policy| policy.forbids(wanted, own.as_ref()).is_none())
    }

    /// Reports whether a response lets the documents around a frame embed it,
    /// by `frame-ancestors` or else `X-Frame-Options`, and tells the console
    /// if not.
    pub fn may_be_framed(&self, global: Obj, response: &Response) -> bool {
        if self.bypasses_csp.get() {
            return true;
        }
        let mut around = Vec::new();
        let mut next = self.parent_of(global);
        while let Some(global) = next {
            around.push(self.origin_of(global));
            next = self.parent_of(global);
        }
        let policies: Vec<Rc<Policy>> = response
            .all("content-security-policy")
            .flat_map(|text| Policy::parse(text, false))
            .collect();
        let own = &response.url;
        let mut ancestors = policies
            .iter()
            .filter_map(|policy| policy.get("frame-ancestors"))
            .peekable();
        let message = if ancestors.peek().is_some() {
            let is_allowed = ancestors.all(|sources| {
                around.iter().all(|origin| {
                    Url::parse(origin, None).is_some_and(|url| {
                        sources
                            .iter()
                            .any(|source| matches_url(source, &url, Some(own)))
                    })
                })
            });
            (!is_allowed).then(|| {
                format!(
                    "Framing '{own}' violates the following Content Security Policy \
                     directive: \"frame-ancestors\". The request has been blocked."
                )
            })
        } else {
            let mut values: Vec<String> = response
                .all("x-frame-options")
                .flat_map(|text| text.split(','))
                .map(|value| value.trim().to_ascii_lowercase())
                .collect();
            values.sort();
            values.dedup();
            let is_known =
                |value: &String| ["deny", "allowall", "sameorigin"].contains(&value.as_str());
            let is_allowed = match values.as_slice() {
                [only] if only == "deny" => false,
                [only] if only == "sameorigin" => {
                    around.iter().all(|origin| *origin == own.origin())
                }
                [_] => true,
                several => !several.iter().any(is_known),
            };
            let value = values.join(", ");
            (!is_allowed).then(|| {
                format!(
                    "Refused to display '{own}' in a frame because it set \
                     'X-Frame-Options' to '{value}'."
                )
            })
        };
        let Some(message) = message else {
            return true;
        };
        if let Some(parent) = self.parent_of(global)
            && let Some(scope) = self.scope_of(parent)
        {
            self.report_to_console(scope.document(), "security", &message);
        }
        false
    }

    /// Reports whether the policies of a document allow something. Each one
    /// that does not is told about in the console and to the page.
    pub fn allows(&self, document: NodeRef, element: Option<NodeRef>, wanted: Use) -> bool {
        let policies = self.policies(document);
        if policies.is_empty() {
            return true;
        }
        let own = self.own_address(document);
        let mut is_allowed = true;
        for policy in policies {
            let Some((used, sources)) = policy.forbids(wanted, own.as_ref()) else {
                continue;
            };
            let mut message = describe(wanted, used, sources);
            if policy.reports_only {
                message.insert_str(0, "[Report Only] ");
            } else {
                is_allowed = false;
            }
            self.report_to_console(document, "security", &message);
            self.report_violation(document, element, wanted, &policy, used);
        }
        is_allowed
    }

    /// Reports whether the policies of a document allow something, without
    /// telling anybody if they do not.
    pub fn would_allow(&self, document: NodeRef, wanted: Use) -> bool {
        let own = self.own_address(document);
        let policies = self.policies(document);
        policies
            .iter()
            .all(|policy| policy.reports_only || policy.forbids(wanted, own.as_ref()).is_none())
    }

    /// Checks that the current realm may run a text as a program. Tools and
    /// their worlds always may.
    ///
    /// # Errors
    ///
    /// Fails with an `EvalError` when a policy of the document forbids it.
    pub fn check_evaluation(&self) -> Result<()> {
        if self.inspecting.get() > 0 {
            return Ok(());
        }
        let global = self.realm().global;
        let Some(document) = self.scope_of(global).map(|scope| scope.document()) else {
            return Ok(());
        };
        if self.allows(document, None, Use::Eval) {
            return Ok(());
        }
        let policies = self.policies(document);
        let message = policies
            .iter()
            .filter(|policy| !policy.reports_only)
            .find_map(|policy| policy.forbids(Use::Eval, None))
            .map_or_else(String::new, |(used, sources)| {
                describe(Use::Eval, used, sources)
            });
        Err(self.fail(ErrorKind::Eval, &message).into())
    }

    /// Reports whether scripts may run in a document: it is in no sandbox that
    /// forbids them.
    pub fn may_script(&self, document: NodeRef) -> bool {
        if self.bypasses_csp.get() || data::<Twin>(&self.realm().global).is_some() {
            return true;
        }
        let is_forbidden = self.is_without_scripts(document);
        if is_forbidden {
            let url = info(document).map(|own| own.url.borrow().to_string());
            let message = format!(
                "Blocked script execution in '{}' because the document's frame is sandboxed and \
                 the 'allow-scripts' permission is not set.",
                url.unwrap_or_default()
            );
            self.report_to_console(document, "security", &message);
        }
        !is_forbidden
    }

    /// Reports whether a document is in a sandbox without scripts, where nothing
    /// happens by itself.
    pub fn is_without_scripts(&self, document: NodeRef) -> bool {
        let window = self
            .global_for(document)
            .and_then(|global| self.scope_of(global)?.window.as_ref());
        let confines = match window.filter(|window| window.document() == document) {
            Some(window) => window.confines.get(),
            None => Confines::declared(&self.policies(document)),
        };
        confines.has(Confines::SCRIPTS)
    }

    /// Tells the console of a document something the browser found.
    pub fn report_to_console(&self, document: NodeRef, source: &str, message: &str) {
        self.client.console("error", message);
        if let Some(global) = self.global_for(document) {
            self.tell(|watcher| watcher.reported(self, global, source, message));
        }
    }

    /// Fires `securitypolicyviolation` once the current program is done.
    fn report_violation(
        &self,
        document: NodeRef,
        element: Option<NodeRef>,
        wanted: Use,
        policy: &Policy,
        used: &str,
    ) {
        let blocked = match wanted {
            Use::Load { url, .. } => url.to_string(),
            Use::Inline { .. } => "inline".to_owned(),
            Use::Eval => "eval".to_owned(),
        };
        let directive = match wanted {
            Use::Eval => "script-src",
            _ => wanted.directives().first().copied().unwrap_or(used),
        };
        let sample = match (wanted, policy.get(used)) {
            (Use::Inline { text, .. }, Some(sources))
                if sources.iter().any(|source| source == "'report-sample'") =>
            {
                text.chars().take(40).collect()
            }
            _ => String::new(),
        };
        if let Some(global) = self.global_for(document) {
            let violation = crate::watch::Violation {
                blocked: blocked.clone(),
                directive: directive.to_owned(),
                is_reported_only: policy.reports_only,
            };
            self.tell(|watcher| watcher.violated(self, global, &violation));
        }
        let told = [
            blocked,
            directive.to_owned(),
            policy.text.clone(),
            if policy.reports_only {
                "report"
            } else {
                "enforce"
            }
            .to_owned(),
            sample,
        ];
        let target = element.filter(|node| crate::node::is_connected(*node));
        let target = target.unwrap_or(document);
        self.queue_task(vec![target.erase()], move |web, held| {
            let target: NodeRef = unsafe { gc::Gc::from_ptr(held[0].as_ptr().cast()) };
            let Some(own) = info(target.owner()).or_else(|| info(target)) else {
                return;
            };
            let url = own.url.borrow().to_string();
            let referrer = own.referrer.borrow().clone();
            let status = u32::from(own.status.get());
            let realm = web.realm_for(target);
            web.in_realm(realm, || {
                let [blocked, directive, original, disposition, sample] =
                    told.map(|text| web.text(&text));
                let fields = [
                    ("documentURI", web.text(&url)),
                    ("referrer", web.text(&referrer)),
                    ("blockedURI", blocked),
                    ("violatedDirective", directive),
                    ("effectiveDirective", directive),
                    ("originalPolicy", original),
                    ("disposition", disposition),
                    ("sample", sample),
                    ("statusCode", Value::from(status)),
                ];
                let interface = crate::idl::Interface::named("SecurityPolicyViolationEvent");
                let flags = event::flag::BUBBLES | event::flag::COMPOSED;
                let made =
                    event::new_event(web, interface, "securitypolicyviolation", flags, &fields);
                event::dispatch_to(web, event::Target::Node(target), made, None);
            });
        });
    }
}
