//! Trusted Types: values only a policy of the page can make, the places that
//! take no other text, and the two directives of the content security policy
//! that ask for that, with the events and reports of their violations.

use crate::bind::{Class, call};
use crate::event::{self, Target, flag};
use crate::fetching::{Credentials, Response};
use crate::idl::Interface;
use crate::object::data;
use crate::sanitizer::{Asked, Wish};
use crate::web::Web;
use dom::{Atom, Mode, NodeRef, name};
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use std::cell::{Cell, RefCell};

/// The namespace of HTML.
const HTML: &str = "http://www.w3.org/1999/xhtml";
/// The namespace of SVG.
const SVG: &str = "http://www.w3.org/2000/svg";
/// The namespace of MathML.
const MATHML: &str = "http://www.w3.org/1998/Math/MathML";
/// The namespace of XLink.
const XLINK: &str = "http://www.w3.org/1999/xlink";
/// The most characters of a sample that a violation shows.
const SAMPLE: usize = 40;

/// Which of the trusted types a value is.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Trust {
    /// Markup.
    Html,
    /// The text of a program.
    Script,
    /// The address of a program.
    ScriptUrl,
}

impl Trust {
    /// Returns the name of the interface of such values.
    fn name(self) -> &'static str {
        match self {
            Trust::Html => "TrustedHTML",
            Trust::Script => "TrustedScript",
            Trust::ScriptUrl => "TrustedScriptURL",
        }
    }

    /// Returns the name of the method of a policy that makes such values.
    fn method(self) -> &'static str {
        match self {
            Trust::Html => "createHTML",
            Trust::Script => "createScript",
            Trust::ScriptUrl => "createScriptURL",
        }
    }
}

/// What one content security policy says about trusted types.
#[derive(Clone, Debug)]
pub struct Policy {
    /// The whole policy as it was written.
    text: String,
    /// Whether violations are prevented rather than only reported.
    is_enforced: bool,
    /// Whether it has `require-trusted-types-for 'script'`.
    requires: bool,
    /// The values of `trusted-types`, if it has that directive.
    names: Option<Vec<String>>,
    /// Where reports are sent, as written in `report-uri`.
    reports: Vec<String>,
}

/// Reads the policies of one header or `meta` element. Those that say nothing
/// about trusted types are left out.
fn parse(value: &str, is_enforced: bool) -> Vec<Policy> {
    let read = |text: &str| {
        let mut policy = Policy {
            text: text.trim().to_owned(),
            is_enforced,
            requires: false,
            names: None,
            reports: Vec::new(),
        };
        let mut seen: Vec<String> = Vec::new();
        for directive in text.split(';') {
            let mut words = directive.split_ascii_whitespace();
            let Some(name) = words.next().map(str::to_ascii_lowercase) else {
                continue;
            };
            if seen.contains(&name) {
                continue;
            }
            match name.as_str() {
                "require-trusted-types-for" => {
                    policy.requires = words.any(|word| word == "'script'");
                }
                "trusted-types" => policy.names = Some(words.map(str::to_owned).collect()),
                "report-uri" => policy.reports = words.map(str::to_owned).collect(),
                _ => {}
            }
            seen.push(name);
        }
        (policy.requires || policy.names.is_some()).then_some(policy)
    };
    value.split(',').filter_map(read).collect()
}

/// Returns the policies the headers of a response declare.
pub fn from_headers(response: &Response) -> Vec<Policy> {
    let enforced = response.all("content-security-policy");
    let reported = response.all("content-security-policy-report-only");
    enforced
        .flat_map(|value| parse(value, true))
        .chain(reported.flat_map(|value| parse(value, false)))
        .collect()
}

/// What a window or worker knows about trusted types.
#[derive(Default)]
pub struct State {
    /// The policies of its content security policy.
    pub policies: RefCell<Vec<Policy>>,
    /// The policy named `default`.
    default: Cell<Option<Obj>>,
    /// The names of the policies that were made.
    names: RefCell<Vec<String>>,
}

unsafe impl Trace for State {
    fn trace(&self, marker: &mut Marker) {
        self.default.trace(marker);
    }
}

/// The data of a `TrustedHTML`, `TrustedScript` or `TrustedScriptURL`.
struct TrustedData {
    /// Which of those it is.
    trust: Trust,
    /// The text it vouches for.
    text: Value,
}

unsafe impl Trace for TrustedData {
    fn trace(&self, marker: &mut Marker) {
        self.text.trace(marker);
    }
}

/// The data of a `TrustedTypePolicy`.
struct PolicyData {
    /// Its name.
    name: String,
    /// The dictionary with its functions.
    options: Value,
}

unsafe impl Trace for PolicyData {
    fn trace(&self, marker: &mut Marker) {
        self.options.trace(marker);
    }
}

/// The name of the method of a policy that makes options for the parser, and of
/// its function for that.
const PARSER_OPTIONS: &str = "createParserOptions";

/// The data of `TrustedHTMLParserOptions`.
struct WishData(Wish);

unsafe impl Trace for WishData {
    fn trace(&self, _: &mut Marker) {}
}

/// Returns the text of a value that is a `TrustedScript`.
pub(crate) fn script_of(value: Value) -> Option<Value> {
    let (trust, text) = trusted(value)?;
    (trust == Trust::Script).then_some(text)
}

/// Returns the text of a value that is a `TrustedHTML`.
pub(crate) fn html_of(value: Value) -> Option<Value> {
    let (trust, text) = trusted(value)?;
    (trust == Trust::Html).then_some(text)
}

/// Returns the type and text of a trusted value, if the value is one.
fn trusted(value: Value) -> Option<(Trust, Value)> {
    let object = value.as_object()?;
    data::<TrustedData>(&object).map(|data| (data.trust, data.text))
}

/// Cuts a text to the length of a sample.
fn clip(text: &str) -> String {
    text.chars().take(SAMPLE).collect()
}

/// Returns a text as a string of JSON.
fn quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            c if c < ' ' => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Returns which trusted type an attribute of an element takes and the name of
/// that sink. Namespaces are addresses, empty for none; the names are spelled
/// as the attribute and element are.
fn attribute_sink(
    element_ns: &str,
    element: &str,
    attribute: &str,
    attribute_ns: &str,
) -> Option<(Trust, String)> {
    if attribute_ns.is_empty() && [HTML, SVG, MATHML].contains(&element_ns) && is_handler(attribute)
    {
        return Some((Trust::Script, format!("Element {attribute}")));
    }
    let (trust, sink) = match (element_ns, element, attribute) {
        (HTML, "iframe", "srcdoc") if attribute_ns.is_empty() => {
            (Trust::Html, "HTMLIFrameElement srcdoc")
        }
        (HTML, "script", "src") if attribute_ns.is_empty() => {
            (Trust::ScriptUrl, "HTMLScriptElement src")
        }
        (SVG, "script", "href") if attribute_ns.is_empty() || attribute_ns == XLINK => {
            (Trust::ScriptUrl, "SVGScriptElement href")
        }
        _ => return None,
    };
    Some((trust, sink.to_owned()))
}

/// The interfaces of elements with attributes for event handlers.
const OWNERS: [&str; 6] = [
    "HTMLElement",
    "HTMLBodyElement",
    "HTMLMediaElement",
    "SVGElement",
    "SVGAnimationElement",
    "MathMLElement",
];

/// Reports whether an attribute holds the program of an event handler on some
/// element.
fn is_handler(name: &str) -> bool {
    name.starts_with("on")
        && OWNERS.iter().any(|owner| {
            let mut next = Interface::find(owner.as_bytes());
            while let Some(interface) = next {
                if interface.members_named(name.as_bytes()).next().is_some() {
                    return true;
                }
                next = interface.parent();
            }
            false
        })
}

/// Returns the names of all attributes that hold programs of event handlers.
pub(crate) fn handlers() -> Vec<Atom> {
    let mut found: Vec<Atom> = Vec::new();
    for owner in OWNERS {
        let mut next = Interface::find(owner.as_bytes());
        while let Some(interface) = next {
            let names = interface.members().map(|member| member.name());
            found.extend(names.filter(|name| name.starts_with("on")).map(Atom::new));
            next = interface.parent();
        }
    }
    found.sort_by_key(|name| name.as_str());
    found.dedup();
    found
}

impl Web {
    /// Reports whether some policy of the current global asks for trusted
    /// values at the sinks.
    fn requires_trust(&self) -> bool {
        let policies = self.scope().trusted.policies.borrow();
        policies.iter().any(|policy| policy.requires)
    }

    /// Returns a new trusted value of the current realm.
    fn new_trusted(&self, trust: Trust, text: Value) -> Obj {
        let interface = Interface::named(trust.name());
        self.new_platform(interface, TrustedData { trust, text })
    }

    /// Turns what a function of a policy returned into the text of a value.
    ///
    /// # Errors
    ///
    /// Fails when it cannot be turned into text.
    fn policy_text(&self, trust: Trust, value: Value) -> Result<Value> {
        match trust {
            Trust::ScriptUrl => self.to_scalars(value).map(Value::from),
            _ => self.to_str(value).map(Value::from),
        }
    }

    /// Asks the default policy for the text to use instead of one that is not
    /// trusted. Returns nothing if there is no such function or it refuses.
    ///
    /// # Errors
    ///
    /// Fails when the function does.
    fn by_default(&self, trust: Trust, text: Value, sink: &str) -> Result<Option<Value>> {
        let Some(policy) = self.scope().trusted.default.get() else {
            return Ok(None);
        };
        let Some(own) = data::<PolicyData>(&policy) else {
            return Ok(None);
        };
        let function = self.field(own.options, trust.method());
        if function.is_undefined() {
            return Ok(None);
        }
        let list = [text, self.text(trust.name()), self.text(sink)];
        let made = self.call(function, Value::UNDEFINED, &list)?;
        if made.is_nullish() {
            return Ok(None);
        }
        self.policy_text(trust, made).map(Some)
    }

    /// Returns the text a sink of the current global may use for a value, which
    /// is a trusted value or a string. The name of the sink is that reports
    /// show.
    ///
    /// # Errors
    ///
    /// Fails when a trusted value is required and there is none, or the default
    /// policy throws.
    pub fn compliant(&self, value: Value, trust: Trust, sink: &str) -> Result<Value> {
        let text = match trusted(value) {
            Some((own, text)) if own == trust => return Ok(text),
            Some((_, text)) => text,
            None => self.to_str(value)?.into(),
        };
        if !self.requires_trust() {
            return Ok(text);
        }
        if let Some(made) = self.by_default(trust, text, sink)? {
            return Ok(made);
        }
        let shown = self.to_str(text)?.to_string();
        if self.sink_violated(sink, &shown) {
            let message = format!("This document requires '{}' assignment.", trust.name());
            return Err(self.fail(ErrorKind::Type, &message));
        }
        Ok(text)
    }

    /// Returns what the options of a method ask of the parser that puts
    /// something into a page without cleaning it, and whether a policy agreed
    /// to that, so that nothing else has to be trusted. `runs` says whether
    /// scripts run anyway, and `is_stream` whether the markup comes later, so
    /// that a policy always has to agree.
    ///
    /// # Errors
    ///
    /// Fails when a policy has to agree and does not.
    pub fn compliant_wish(
        &self,
        options: Value,
        sink: &str,
        (runs, is_stream): (bool, bool),
    ) -> Result<(Asked, bool)> {
        let given = options.as_object();
        if let Some(wish) = given.as_ref().and_then(data::<WishData>) {
            return Ok((Asked::Wish(wish.0.clone()), true));
        }
        let asked = Asked::Options(options, Some(runs));
        if !self.requires_trust() {
            return Ok((asked, false));
        }
        let policy = self.scope().trusted.default.get();
        let own = policy.as_ref().and_then(data::<PolicyData>);
        let function = own.map(|own| self.field(own.options, PARSER_OPTIONS));
        let function = function.filter(|function| !function.is_undefined());
        if let Some(function) = function {
            let copy = self.copy_wish(options, runs)?;
            let kind = self.text("TrustedHTMLParserOptions");
            let list = [copy, kind, self.text(sink)];
            if let Some(wish) = self.ask_for_wish(function, &list)? {
                return Ok((Asked::Wish(wish), true));
            }
        } else if !is_stream && !self.needs_vetting(options) {
            return Ok((asked, false));
        }
        if self.sink_violated(sink, "") {
            let message = "This document requires 'TrustedHTMLParserOptions'.";
            return Err(self.fail(ErrorKind::Type, message));
        }
        Ok((asked, false))
    }

    /// Calls the function of a policy that decides what the parser is asked.
    /// Returns nothing if the function does not.
    ///
    /// # Errors
    ///
    /// Fails when the function does or returns something else than options.
    fn ask_for_wish(&self, function: Value, args: &[Value]) -> Result<Option<Wish>> {
        let made = self.call(function, Value::UNDEFINED, args)?;
        if made.is_nullish() {
            return Ok(None);
        }
        let interface = Interface::named("TrustedTypePolicy");
        let options = self.options_of(interface, PARSER_OPTIONS, made)?;
        self.read_wish(options, false).map(Some)
    }

    /// Returns the markup that may go into a node and what is asked of its
    /// parser, given the options of the method. `runs` says whether scripts run
    /// anyway.
    ///
    /// # Errors
    ///
    /// Fails when a trusted value is required and there is none.
    pub fn compliant_markup(
        &self,
        node: NodeRef,
        markup: Value,
        options: Value,
        sink: &str,
        runs: bool,
    ) -> Result<(String, Asked)> {
        self.in_realm(self.realm_for(node), || {
            let (asked, is_vetted) = self.compliant_wish(options, sink, (runs, false))?;
            let text = match (is_vetted, trusted(markup)) {
                (false, _) => self.compliant(markup, Trust::Html, sink)?,
                (true, Some((_, text))) => text,
                (true, None) => markup,
            };
            Ok((self.to_str(text)?.to_string(), asked))
        })
    }

    /// Does what [`Web::compliant_markup`] does for the old ways to put markup
    /// into a page, which have no options and read XML in XML documents.
    ///
    /// # Errors
    ///
    /// Fails when [`Web::compliant_markup`] does.
    pub fn compliant_old_markup(
        &self,
        node: NodeRef,
        markup: Value,
        sink: &str,
        runs: bool,
    ) -> Result<(String, Wish)> {
        let owner = node.owner();
        let is_xml = owner
            .as_document()
            .is_some_and(|document| document.mode.get() == Mode::Xml);
        if is_xml {
            let text = self.compliant_for(node, markup, Trust::Html, sink)?;
            return Ok((text, Wish { runs, filter: None }));
        }
        let (text, asked) = self.compliant_markup(node, markup, Value::UNDEFINED, sink, runs)?;
        Ok((text, asked.settle(self)?))
    }

    /// Returns the program a `javascript:` address of a navigation may run,
    /// or nothing if a policy forbids it. A default policy that throws or makes
    /// an address no navigation can use counts as a violation.
    pub(crate) fn compliant_program(&self, code: &str) -> Option<String> {
        if !self.requires_trust() {
            return Some(code.to_owned());
        }
        let sink = "Location href";
        match self.by_default(Trust::Script, self.text(code), sink) {
            Ok(Some(made)) => {
                let made = self.string(made);
                let is_valid =
                    made == code || url::Url::parse(&format!("javascript:{made}"), None).is_some();
                if is_valid {
                    return Some(made);
                }
            }
            Ok(None) => {}
            Err(_) => {
                self.take_exception();
            }
        }
        (!self.sink_violated(sink, code)).then(|| code.to_owned())
    }

    /// Does what [`Web::compliant`] does for the global a node belongs to.
    ///
    /// # Errors
    ///
    /// Fails when [`Web::compliant`] does.
    pub fn compliant_for(
        &self,
        node: NodeRef,
        value: Value,
        trust: Trust,
        sink: &str,
    ) -> Result<String> {
        let realm = self.realm_for(node);
        let text = self.in_realm(realm, || self.compliant(value, trust, sink))?;
        Ok(self.to_str(text)?.to_string())
    }

    /// Returns the value an attribute of an element may be given. The namespace
    /// of the attribute is an address, empty for none.
    ///
    /// # Errors
    ///
    /// Fails when a trusted value is required and there is none.
    pub fn compliant_attribute(
        &self,
        node: NodeRef,
        local: &str,
        namespace: &str,
        value: Value,
    ) -> Result<String> {
        let sink = node.as_element().and_then(|element| {
            let url = element.namespace.url();
            attribute_sink(url, element.local.as_str(), local, namespace)
        });
        if let Some((trust, sink)) = sink {
            return self.compliant_for(node, value, trust, &sink);
        }
        let text = trusted(value).map_or(value, |(_, text)| text);
        Ok(self.to_str(text)?.to_string())
    }

    /// Changes the value of an attribute through its node, which its element may
    /// refuse if the value is not trusted.
    ///
    /// # Errors
    ///
    /// Fails when a trusted value is required and there is none.
    pub fn set_attr_checked(&self, node: NodeRef, value: Value) -> Result<()> {
        let owner = node.as_attr().and_then(|attr| {
            let own = attr.attribute.borrow();
            let namespace = own.namespace.url();
            Some((attr.element.get()?, own.local, namespace))
        });
        let text = match owner {
            Some((element, local, namespace)) => {
                self.compliant_attribute(element, local.as_str(), namespace, value)?
            }
            None => self.to_str(value)?.to_string(),
        };
        self.set_attr_value(node, &text);
        Ok(())
    }

    /// Decides whether text given to `eval` or a constructor of functions may
    /// become a program.
    ///
    /// # Errors
    ///
    /// Fails with an `EvalError` when it may not.
    pub fn vet_code(&self, text: Value, is_trusted: bool, sink: &str) -> Result<()> {
        if is_trusted || !self.requires_trust() {
            return Ok(());
        }
        let source = self.to_str(text)?.to_string();
        let may = match self.by_default(Trust::Script, text, sink) {
            Ok(Some(made)) => self.to_str(made)?.to_string() == source,
            Ok(None) => !self.sink_violated(sink, &source),
            Err(_) => {
                self.take_exception();
                false
            }
        };
        if may {
            return Ok(());
        }
        let message = "Refused to make a program of a string that is not a TrustedScript.";
        Err(self.fail(ErrorKind::Eval, message))
    }

    /// Returns the text of a script element that may run, given what it holds.
    /// Returns nothing if the text was changed other than through a trusted
    /// sink and may not run.
    pub(crate) fn script_text_to_run(&self, node: NodeRef, text: String) -> Option<String> {
        let own = self.info(node);
        if own.script_text.borrow().as_deref() == Some(text.as_str()) {
            return Some(text);
        }
        let sink = if node.is_html(name::script) {
            "HTMLScriptElement text"
        } else {
            "SVGScriptElement text"
        };
        let value = self.text(&text);
        match self.compliant_for(node, value, Trust::Script, sink) {
            Ok(made) => Some(made),
            Err(_) => {
                self.take_exception();
                None
            }
        }
    }

    /// Notes the text of a script element the parser read, which is trusted
    /// unless a program changed it meanwhile.
    pub(crate) fn trust_parsed_script(&self, node: NodeRef) {
        let own = self.info(node);
        if !own.is_tampered.get() {
            *own.script_text.borrow_mut() = Some(crate::form::own_text(node));
        }
    }

    /// Adds the policy a `meta` element in the head of a document declares.
    pub(crate) fn meta_policy(&self, node: NodeRef) {
        let read = |local: &str| crate::form::attribute(node, Atom::new(local));
        let is_policy = read("http-equiv")
            .is_some_and(|kind| kind.eq_ignore_ascii_case("content-security-policy"));
        if !is_policy || !node.ancestors().any(|above| above.is_html(name::head)) {
            return;
        }
        let Some(global) = self.global_for(node.owner()) else {
            return;
        };
        let Some(scope) = self.scope_of(global) else {
            return;
        };
        let mut made = parse(&read("content").unwrap_or_default(), true);
        for policy in &mut made {
            policy.reports.clear();
        }
        scope.trusted.policies.borrow_mut().append(&mut made);
    }

    /// Tells about a string that reached a sink which wants a trusted value.
    /// Returns whether it is to be refused.
    fn sink_violated(&self, sink: &str, source: &str) -> bool {
        let mut source = source;
        if sink == "Function" {
            let prefixes = [
                "function anonymous",
                "async function anonymous",
                "function* anonymous",
                "async function* anonymous",
            ];
            if let Some(rest) = prefixes.iter().find_map(|start| source.strip_prefix(start)) {
                source = rest;
            }
        }
        let sample = format!("{sink}|{}", clip(source));
        let policies = self.scope().trusted.policies.borrow().clone();
        let mut is_blocked = false;
        for policy in policies.iter().filter(|policy| policy.requires) {
            self.violated(
                policy,
                "require-trusted-types-for",
                "trusted-types-sink",
                &sample,
            );
            is_blocked |= policy.is_enforced;
        }
        is_blocked
    }

    /// Tells about a policy that may not be made under a name. Returns whether
    /// it is to be refused.
    fn creation_violated(&self, wanted: &str) -> bool {
        let policies = self.scope().trusted.policies.borrow().clone();
        let is_taken = self
            .scope()
            .trusted
            .names
            .borrow()
            .iter()
            .any(|known| known == wanted);
        let mut is_blocked = false;
        for policy in &policies {
            let Some(values) = &policy.names else {
                continue;
            };
            let has = |keyword: &str| {
                values
                    .iter()
                    .any(|value| value.eq_ignore_ascii_case(keyword))
            };
            let is_none = values.is_empty() || values.len() == 1 && has("'none'");
            let is_listed = values.iter().any(|value| value == wanted || value == "*");
            if is_none || is_taken && !has("'allow-duplicates'") || !is_listed {
                let sample = clip(wanted);
                self.violated(policy, "trusted-types", "trusted-types-policy", &sample);
                is_blocked |= policy.is_enforced;
            }
        }
        is_blocked
    }

    /// Queues the `securitypolicyviolation` event of a violation and sends its
    /// reports.
    fn violated(&self, policy: &Policy, directive: &str, blocked: &str, sample: &str) {
        let scope = self.scope();
        let global = scope.global();
        let document = scope.document();
        let own = crate::document::info(document);
        let address = own
            .as_ref()
            .map_or_else(String::new, |info| info.url.borrow().to_string());
        let referrer = own
            .as_ref()
            .map_or_else(String::new, |info| info.referrer.borrow().clone());
        let status = own.as_ref().map_or(0, |info| info.status.get());
        let marker = self.new_error(ErrorKind::Type, "");
        let (_, file, line, column) = crate::error::describe(self, marker.into());
        let disposition = if policy.is_enforced {
            "enforce"
        } else {
            "report"
        };
        let fields = [
            ("documentURI", self.text(&address)),
            ("referrer", self.text(&referrer)),
            ("blockedURI", self.text(blocked)),
            ("violatedDirective", self.text(directive)),
            ("effectiveDirective", self.text(directive)),
            ("originalPolicy", self.text(&policy.text)),
            ("sourceFile", self.text(&file)),
            ("sample", self.text(sample)),
            ("disposition", self.text(disposition)),
            ("statusCode", u32::from(status).into()),
            ("lineNumber", line.into()),
            ("columnNumber", column.into()),
        ];
        let interface = Interface::named("SecurityPolicyViolationEvent");
        let flags = flag::BUBBLES | flag::COMPOSED;
        let made = event::new_event(self, interface, "securitypolicyviolation", flags, &fields);
        self.queue_task(vec![global.erase(), made.erase()], |web, held| {
            let global: Obj = unsafe { gc::Gc::from_ptr(held[0].as_ptr().cast()) };
            let made: Obj = unsafe { gc::Gc::from_ptr(held[1].as_ptr().cast()) };
            let Some(scope) = web.scope_of(global) else {
                return;
            };
            web.in_realm(scope.realm(), || {
                if scope.window.is_some() {
                    let target = Target::Node(scope.document());
                    event::dispatch_to(web, target, made, None);
                } else {
                    event::dispatch(web, global, made);
                }
            });
        });
        if policy.reports.is_empty() {
            return;
        }
        let body = format!(
            "{{\"csp-report\":{{\"document-uri\":{},\"referrer\":{},\"violated-directive\":{},\
             \"effective-directive\":{},\"original-policy\":{},\"disposition\":{},\
             \"blocked-uri\":{},\"status-code\":{status},\"script-sample\":{},\
             \"source-file\":{},\"line-number\":{line},\"column-number\":{column}}}}}",
            quoted(&address),
            quoted(&referrer),
            quoted(directive),
            quoted(directive),
            quoted(&policy.text),
            quoted(disposition),
            quoted(blocked),
            quoted(sample),
            quoted(&file),
        );
        let base = self.base_url(document);
        for target in &policy.reports {
            let Some(url) = url::Url::parse(target, Some(&base)) else {
                continue;
            };
            let mut request = self.request(document, url, "report");
            request.method = "POST".to_owned();
            request.credentials = Credentials::SameOrigin;
            let kind = "application/csp-report".to_owned();
            request.own_headers.push(("Content-Type".to_owned(), kind));
            request.body = Some(body.clone().into_bytes());
            self.fetch(request, Vec::new(), |_, _, _| {});
        }
    }
}

/// `TrustedTypePolicyFactory.createPolicy`
fn create_policy(web: &Web, _: Obj, args: &[Value]) -> Result {
    let wanted = web.string(args[0]);
    if web.creation_violated(&wanted) {
        let message = format!("Policy '{wanted}' is disallowed by the content security policy.");
        return Err(web.fail(ErrorKind::Type, &message));
    }
    let state = &web.scope().trusted;
    let is_default = wanted == "default";
    if is_default && state.default.get().is_some() {
        let message = "Policy with name 'default' already exists.";
        return Err(web.fail(ErrorKind::Type, message));
    }
    let own = PolicyData {
        name: wanted.clone(),
        options: args[1],
    };
    let policy = web.new_platform(Interface::named("TrustedTypePolicy"), own);
    state.names.borrow_mut().push(wanted);
    if is_default {
        state.default.set(Some(policy));
    }
    Ok(policy.into())
}

/// Makes a trusted value with a function of a policy.
fn create(web: &Web, this: Obj, args: &[Value], trust: Trust) -> Result {
    let own = data::<PolicyData>(&this).expect("the interface was checked");
    let function = web.field(own.options, trust.method());
    if function.is_undefined() {
        let message = format!(
            "Policy {}'s TrustedTypePolicyOptions did not specify a '{}' member.",
            own.name,
            trust.method()
        );
        return Err(web.fail(ErrorKind::Type, &message));
    }
    let made = web.call(function, Value::UNDEFINED, args)?;
    let text = if made.is_nullish() {
        web.text("")
    } else {
        web.policy_text(trust, made)?
    };
    Ok(web.new_trusted(trust, text).into())
}

/// Reports whether a value is trusted as a type.
fn is_of(value: Value, trust: Trust) -> Result {
    Ok(trusted(value).is_some_and(|(own, _)| own == trust).into())
}

/// Returns the empty value of a type, which stays the same.
fn empty(web: &Web, this: Obj, trust: Trust) -> Result {
    web.kept(this, trust.name(), || {
        Ok(web.new_trusted(trust, web.text("")))
    })
}

/// `TrustedTypePolicyFactory.getAttributeType`
fn attribute_type(web: &Web, _: Obj, args: &[Value]) -> Result {
    let element = web.string(args[0]).to_ascii_lowercase();
    let attribute = web.string(args[1]).to_ascii_lowercase();
    let mut element_ns = web.string(args[2]);
    if element_ns.is_empty() {
        element_ns = HTML.to_owned();
    }
    let found = attribute_sink(&element_ns, &element, &attribute, &web.string(args[3]));
    Ok(web.optional(found.map(|(trust, _)| trust.name())))
}

/// `TrustedTypePolicyFactory.getPropertyType`
fn property_type(web: &Web, _: Obj, args: &[Value]) -> Result {
    let element = web.string(args[0]).to_ascii_lowercase();
    let property = web.string(args[1]);
    let namespace = web.string(args[2]);
    let is_html = namespace.is_empty() || namespace == HTML;
    let found = match (element.as_str(), property.as_str()) {
        (_, "innerHTML" | "outerHTML") => Some(Trust::Html),
        ("iframe", "srcdoc") if is_html => Some(Trust::Html),
        ("script", "innerText" | "textContent" | "text") if is_html => Some(Trust::Script),
        ("script", "src") if is_html => Some(Trust::ScriptUrl),
        _ => None,
    };
    Ok(web.optional(found.map(Trust::name)))
}

/// Returns the text of a trusted value.
fn show(web: &Web, this: Obj, _: &[Value]) -> Result {
    let own = data::<TrustedData>(&this)
        .ok_or_else(|| web.fail(ErrorKind::Type, "Illegal invocation"))?;
    Ok(own.text)
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "Window WorkerGlobalScope",
        &[call("trustedTypes", |web, this, _| {
            let scope = web.scope_of(this).expect("the interface was checked");
            web.kept(this, "trustedTypes", || {
                web.in_realm(scope.realm(), || {
                    let interface = Interface::named("TrustedTypePolicyFactory");
                    Ok(web.new_platform(interface, ()))
                })
            })
        })],
    ),
    ("SVGScriptElement", &[]),
    ("TrustedHTMLParserOptions", &[]),
    (
        "TrustedTypePolicyFactory",
        &[
            call("createPolicy", create_policy),
            call("isHTML", |_, _, args| is_of(args[0], Trust::Html)),
            call("isScript", |_, _, args| is_of(args[0], Trust::Script)),
            call("isScriptURL", |_, _, args| is_of(args[0], Trust::ScriptUrl)),
            call("emptyHTML", |web, this, _| empty(web, this, Trust::Html)),
            call("emptyScript", |web, this, _| {
                empty(web, this, Trust::Script)
            }),
            call("getAttributeType", attribute_type),
            call("getPropertyType", property_type),
            call("defaultPolicy", |web, _, _| {
                let found = web.scope().trusted.default.get();
                Ok(found.map_or(Value::NULL, Value::from))
            }),
        ],
    ),
    (
        "TrustedTypePolicy",
        &[
            call("name", |web, this, _| {
                let own = data::<PolicyData>(&this).expect("the interface was checked");
                Ok(web.text(&own.name))
            }),
            call("createHTML", |web, this, args| {
                create(web, this, args, Trust::Html)
            }),
            call("createScript", |web, this, args| {
                create(web, this, args, Trust::Script)
            }),
            call("createScriptURL", |web, this, args| {
                create(web, this, args, Trust::ScriptUrl)
            }),
            call(PARSER_OPTIONS, |web, this, args| {
                let own = data::<PolicyData>(&this).expect("the interface was checked");
                let function = web.field(own.options, PARSER_OPTIONS);
                if function.is_undefined() {
                    let message = format!("Policy {} makes no options for the parser.", own.name);
                    return Err(web.fail(ErrorKind::Type, &message));
                }
                let mut list = args.to_vec();
                list[0] = web.copy_wish(args[0], false)?;
                let Some(wish) = web.ask_for_wish(function, &list)? else {
                    let message = "The policy did not return options for the parser.";
                    return Err(web.fail(ErrorKind::Type, message));
                };
                let interface = Interface::named("TrustedHTMLParserOptions");
                Ok(web.new_platform(interface, WishData(wish)).into())
            }),
        ],
    ),
    (
        "TrustedHTML TrustedScript TrustedScriptURL",
        &[call("toString", show), call("toJSON", show)],
    ),
];
