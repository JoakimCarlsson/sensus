//! What of the code of a page was used: the `Profiler` and `Debugger` domains
//! for scripts and the `CSS` domain for style sheets.

use crate::agent::{Agent, Session};
use crate::message::{Answer, fail, nothing, text, timestamp, unknown};
use css::Matcher;
use css::SelectorList;
use css::media::MediaList;
use css::sheet::Sheet;
use dom::{Kind, NodeRef, Tree, name};
use js::code::Script;
use json::{Json, object};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

/// A style sheet clients were told of.
struct Told {
    /// The sheet.
    sheet: Rc<Sheet>,
    /// The session that was told.
    session: Rc<Session>,
    /// The stretches that were used, by their start, in bytes.
    used: BTreeMap<usize, usize>,
}

/// What is followed for clients that ask what was used.
#[derive(Default)]
pub struct Coverage {
    /// The clients that hear of new scripts.
    debuggers: Rc<RefCell<Vec<Rc<Session>>>>,
    /// The session that enabled `CSS`.
    listener: RefCell<Option<Rc<Session>>>,
    /// The style sheets it was told of; the place of each names it.
    sheets: RefCell<Vec<Told>>,
}

/// A rule that matches an element.
pub struct Match {
    /// The number of the sheet.
    pub sheet: usize,
    /// The selectors as the source has them.
    pub prelude: String,
    /// The selectors.
    pub selectors: Vec<String>,
    /// The places of the selectors that match.
    pub matching: Vec<usize>,
    /// The declarations as the source has them.
    pub body: String,
}

/// Returns the offset in UTF-16 units of an offset in bytes of a text.
fn units(text: &str, offset: usize) -> usize {
    text[..offset].encode_utf16().count()
}

/// Returns the name a source gives itself in a comment.
fn alias_of(text: &str) -> Option<&str> {
    let start = text.rfind("# sourceURL=")? + "# sourceURL=".len();
    let name = text[start..].split_ascii_whitespace().next()?;
    Some(name.trim_end_matches("*/"))
}

/// Returns the offset after the comment or string that starts at an offset, or
/// nothing if none starts there.
fn skip_quoted(bytes: &[u8], at: usize) -> Option<usize> {
    match bytes[at] {
        b'/' if bytes.get(at + 1) == Some(&b'*') => {
            let end = bytes[at + 2..].windows(2).position(|two| two == b"*/");
            Some(end.map_or(bytes.len(), |end| at + end + 4))
        }
        quote @ (b'"' | b'\'') => {
            let mut at = at + 1;
            while at < bytes.len() && bytes[at] != quote {
                at += 1 + usize::from(bytes[at] == b'\\');
            }
            Some((at + 1).min(bytes.len()))
        }
        _ => None,
    }
}

/// Returns the offset of the first of some bytes from an offset on that is not
/// in a comment, a string or brackets, or the end.
fn find(bytes: &[u8], mut at: usize, wanted: &[u8]) -> usize {
    let mut depth = 0_usize;
    while at < bytes.len() {
        if let Some(after) = skip_quoted(bytes, at) {
            at = after;
            continue;
        }
        let byte = bytes[at];
        if depth == 0 && wanted.contains(&byte) {
            return at;
        }
        match byte {
            b'{' | b'(' | b'[' => depth += 1,
            b'}' | b')' | b']' => depth = depth.saturating_sub(1),
            _ => {}
        }
        at += 1;
    }
    bytes.len()
}

/// Returns the offset after the white space and comments from an offset on.
fn skip_blank(bytes: &[u8], mut at: usize) -> usize {
    while at < bytes.len() {
        if bytes[at].is_ascii_whitespace() {
            at += 1;
        } else if bytes[at..].starts_with(b"/*") {
            at = skip_quoted(bytes, at).unwrap_or(bytes.len());
        } else {
            break;
        }
    }
    at
}

/// Tells which rules of a sheet are used by a document.
struct Weigh<'a> {
    /// The text of the sheet.
    text: &'a str,
    /// Matches selectors.
    matcher: Matcher<'a>,
    /// The elements of the document.
    elements: &'a [NodeRef],
    /// What the page is shown on.
    device: css::media::Device,
    /// Where used stretches are noted.
    used: &'a mut BTreeMap<usize, usize>,
}

impl Weigh<'_> {
    /// Weighs the rules between two offsets.
    fn rules(&mut self, mut at: usize, end: usize) {
        let bytes = &self.text.as_bytes()[..end];
        loop {
            at = skip_blank(bytes, at);
            if at >= end {
                return;
            }
            let open = find(bytes, at, b"{;");
            if bytes.get(open) != Some(&b'{') {
                at = open + 1;
                continue;
            }
            let close = find(bytes, open + 1, b"}");
            let prelude = &self.text[at..open];
            if let Some(rest) = prelude.strip_prefix('@') {
                let word = rest
                    .find(|c: char| !c.is_ascii_alphabetic() && c != '-')
                    .unwrap_or(rest.len());
                let condition = rest[word..].trim_start();
                let holds = match &rest[..word] {
                    "media" => Some(MediaList::parse(condition).matches(&self.device)),
                    "supports" | "container" => Some(true),
                    "layer" | "scope" | "starting-style" => {
                        self.rules(open + 1, close);
                        None
                    }
                    _ => None,
                };
                if holds == Some(true) {
                    let before = self.used.len();
                    self.rules(open + 1, close);
                    if self.used.len() > before {
                        self.used.insert(open - condition.len(), open);
                    }
                }
            } else if self.is_matched(prelude) {
                self.used.insert(at, (close + 1).min(end));
            }
            at = close + 1;
        }
    }

    /// Reports whether some element matches one of the selectors of a rule.
    fn is_matched(&self, prelude: &str) -> bool {
        let Some(list) = SelectorList::parse(prelude) else {
            return false;
        };
        list.0.iter().any(|selector| {
            let mut elements = self.elements.iter();
            elements.any(|node| self.matcher.matches_one(selector, *node))
        })
    }
}

impl Agent {
    /// Returns the document a window at a place shows.
    fn document_at(&self, place: u32) -> Option<NodeRef> {
        let window = self.window_at(place)?;
        Some(self.web().scope_of(window)?.document())
    }

    /// Returns the rules that match an element of a window, those that win last.
    pub fn matches_of(&self, place: u32, node: NodeRef) -> Vec<Match> {
        self.follow_sheets(place, false);
        let document = node.owner();
        let environment = web::state::Live::new(self.web(), document);
        let mut found = Vec::new();
        let owners = web::sheets::owners_in(document);
        for (sheet, told) in self.coverage.sheets.borrow().iter().enumerate() {
            let is_own = |owned: &web::sheets::Owned| Rc::ptr_eq(&owned.sheet, &told.sheet);
            let mut own = owners.iter().filter_map(|owner| web::sheets::owned(*owner));
            if !own.any(|owned| is_own(&owned)) {
                continue;
            }
            let source = told.sheet.source.borrow();
            let text: &str = &source.text;
            let mut used = BTreeMap::new();
            let mut weigh = Weigh {
                text,
                matcher: Matcher::new(&environment),
                elements: &[node],
                device: self.web().device_for(self.web().global_for(document)),
                used: &mut used,
            };
            weigh.rules(0, text.len());
            let matcher = Matcher::new(&environment);
            for (start, end) in used {
                let Some(rule) = text[start..end].strip_suffix('}') else {
                    continue;
                };
                let open = find(rule.as_bytes(), 0, b"{");
                let prelude = rule[..open].trim();
                let Some(list) = SelectorList::parse(prelude) else {
                    continue;
                };
                let all = list.0.iter().enumerate();
                let matching = all.filter(|(_, selector)| matcher.matches_one(selector, node));
                let matching: Vec<_> = matching.collect();
                let weight = matching.iter().map(|(_, own)| own.specificity.0).max();
                let own = Match {
                    sheet,
                    prelude: prelude.to_owned(),
                    selectors: list.0.iter().map(ToString::to_string).collect(),
                    matching: matching.iter().map(|(at, _)| *at).collect(),
                    body: rule[(open + 1).min(rule.len())..].to_owned(),
                };
                found.push((weight, own));
            }
        }
        found.sort_by_key(|(weight, _)| *weight);
        found.into_iter().map(|(_, own)| own).collect()
    }

    /// Tells the client that follows `CSS` of the sheets of a window it does not
    /// know yet, and notes which rules of all of them are used now. `is_parsed`
    /// says that a `<style>` element that is new came with the document.
    pub fn follow_sheets(&self, place: u32, is_parsed: bool) {
        let Some(session) = self.coverage.listener.borrow().clone() else {
            return;
        };
        let Some(document) = self.document_at(place) else {
            return;
        };
        let elements: Vec<NodeRef> = document
            .descendants()
            .filter(|node| node.kind() == Kind::Element)
            .collect();
        let address = self.web().base_url(document).to_string();
        let mut sheets = self.coverage.sheets.borrow_mut();
        for owner in web::sheets::owners_in(document) {
            let Some(owned) = web::sheets::owned(owner) else {
                continue;
            };
            let source = owned.sheet.source.borrow();
            let text: &str = &source.text;
            let known = sheets
                .iter()
                .position(|told| Rc::ptr_eq(&told.sheet, &owned.sheet));
            let at = match known {
                Some(at) => at,
                None => {
                    let at = sheets.len();
                    let is_inline = owner.is_html(name::style);
                    let url = alias_of(text)
                        .map(str::to_owned)
                        .or_else(|| owned.href.clone())
                        .or_else(|| (is_parsed && is_inline).then(|| address.clone()))
                        .unwrap_or_default();
                    let header = object! {
                        "styleSheetId": at.to_string(),
                        "frameId": self.frame_id(place),
                        "sourceURL": url,
                        "origin": "regular",
                        "title": owned.title.clone(),
                        "isInline": is_inline,
                        "disabled": false,
                        "length": units(text, text.len()),
                    };
                    session.send("CSS.styleSheetAdded", object! { "header": header });
                    sheets.push(Told {
                        sheet: Rc::clone(&owned.sheet),
                        session: Rc::clone(&session),
                        used: BTreeMap::new(),
                    });
                    at
                }
            };
            let environment = web::state::Live::new(self.web(), document);
            let mut weigh = Weigh {
                text,
                matcher: Matcher::new(&environment),
                elements: &elements,
                device: self.web().device_for(self.web().global_for(document)),
                used: &mut sheets[at].used,
            };
            weigh.rules(0, text.len());
        }
    }
}

/// Runs a command of the `CSS` domain.
pub fn run_css(agent: &Agent, session: &Rc<Session>, command: &str, params: &Json) -> Answer {
    match command {
        "enable" => {
            *agent.coverage.listener.borrow_mut() = Some(Rc::clone(session));
            agent.coverage.sheets.borrow_mut().clear();
            agent.follow_sheets(session.place, true);
            Ok(nothing())
        }
        "disable" => {
            agent.coverage.listener.borrow_mut().take();
            agent.coverage.sheets.borrow_mut().clear();
            Ok(nothing())
        }
        "startRuleUsageTracking" => Ok(nothing()),
        "getStyleSheetText" => {
            let wanted = text(params, "styleSheetId")?;
            let sheets = agent.coverage.sheets.borrow();
            let found = wanted.parse::<usize>().ok().and_then(|at| sheets.get(at));
            let Some(told) = found else {
                return fail("No style sheet with given id found");
            };
            Ok(object! { "text": told.sheet.source.borrow().text.to_string() })
        }
        "stopRuleUsageTracking" | "takeCoverageDelta" => {
            agent.follow_sheets(session.place, false);
            let mut usage = Vec::new();
            for (id, told) in agent.coverage.sheets.borrow().iter().enumerate() {
                if !Rc::ptr_eq(&told.session, session) {
                    continue;
                }
                let source = told.sheet.source.borrow();
                let text: &str = &source.text;
                for (start, end) in &told.used {
                    usage.push(object! {
                        "styleSheetId": id.to_string(),
                        "startOffset": units(text, *start),
                        "endOffset": units(text, *end),
                        "used": true,
                    });
                }
            }
            let usage = Json::Array(usage);
            Ok(match command {
                "takeCoverageDelta" => object! { "coverage": usage, "timestamp": timestamp() },
                _ => object! { "ruleUsage": usage },
            })
        }
        _ => crate::styles::run(agent, session, command, params),
    }
}

/// Returns the address of a script.
fn address_of(script: &Script) -> &str {
    match script.shown_name() {
        "<anonymous>" => "",
        name => name,
    }
}

impl Agent {
    /// Tells a session of no more scripts.
    pub fn stop_debugging(&self, session: u32) {
        let mut debuggers = self.coverage.debuggers.borrow_mut();
        debuggers.retain(|own| own.number != session);
        if debuggers.is_empty() {
            self.web().tell_scripts(None);
        }
    }
}

/// Runs a command of the `Debugger` domain.
pub fn run_debugger(agent: &Agent, session: &Rc<Session>, command: &str, params: &Json) -> Answer {
    match command {
        "enable" => {
            let debuggers = Rc::clone(&agent.coverage.debuggers);
            let is_known = |own: &Rc<Session>| Rc::ptr_eq(own, session);
            if !debuggers.borrow().iter().any(is_known) {
                debuggers.borrow_mut().push(Rc::clone(session));
            }
            agent
                .web()
                .tell_scripts(Some(Rc::new(move |script: &Script| {
                    let parsed = object! {
                        "scriptId": script.id.to_string(),
                        "url": address_of(script),
                        "startLine": script.first_line.saturating_sub(1),
                        "startColumn": 0,
                        "endLine": script.first_line.saturating_sub(1),
                        "endColumn": 0,
                        "executionContextId": 1,
                        "hash": "",
                        "scriptLanguage": "JavaScript",
                    };
                    for session in &*debuggers.borrow() {
                        session.send("Debugger.scriptParsed", parsed.clone());
                    }
                })));
            Ok(object! { "debuggerId": "sensus" })
        }
        "disable" => {
            agent.stop_debugging(session.number);
            Ok(nothing())
        }
        "setSkipAllPauses" => Ok(nothing()),
        "getScriptSource" => {
            let wanted = text(params, "scriptId")?.parse().ok();
            let script = wanted.and_then(|id| agent.web().noted_script(id));
            let Some(script) = script else {
                return fail("No script for id");
            };
            let source = String::from_utf8_lossy(&script.source).into_owned();
            Ok(object! { "scriptSource": source })
        }
        _ => unknown(&format!("Debugger.{command}")),
    }
}

/// Runs a command of the `Profiler` domain.
pub fn run_profiler(agent: &Agent, command: &str) -> Answer {
    match command {
        "enable" | "disable" => Ok(nothing()),
        "startPreciseCoverage" => {
            agent.web().watch_scripts();
            Ok(object! { "timestamp": timestamp() })
        }
        "stopPreciseCoverage" => {
            agent.web().forget_scripts();
            Ok(nothing())
        }
        "takePreciseCoverage" | "getBestEffortCoverage" => {
            let scripts = agent.web().coverage().into_iter().map(|(script, ran)| {
                let functions = ran.into_iter().map(|function| {
                    let range = object! {
                        "startOffset": function.start,
                        "endOffset": function.end,
                        "count": u32::from(function.was_called),
                    };
                    object! {
                        "functionName": function.name,
                        "ranges": Json::Array(vec![range]),
                        "isBlockCoverage": false,
                    }
                });
                object! {
                    "scriptId": script.id.to_string(),
                    "url": address_of(&script),
                    "functions": Json::Array(functions.collect()),
                }
            });
            let result = Json::Array(scripts.collect());
            Ok(object! { "result": result, "timestamp": timestamp() })
        }
        _ => unknown(&format!("Profiler.{command}")),
    }
}
