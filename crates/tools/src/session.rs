//! A browser of one consumer and what the tools do in it.

use crate::catalog::{Tool, validate};
use crate::link::{Fault, Limit, Link, TICK};
use crate::policy::{Engine, origin_of};
use json::{Json, object};
use net::websocket::to_base64;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use url::Url;

/// What runs next to a page.
const HELPER: &str = include_str!("page.js");
/// The largest picture, as base64.
const MOST_PICTURE: usize = 8 * 1024 * 1024;
/// How many tabs there may be.
const MOST_TABS: usize = 16;
/// The longest a page is waited for after something was done with it.
const SETTLE: Duration = Duration::from_secs(10);
/// How long an action has to start loading something.
const REACTION: Duration = Duration::from_millis(30);

/// What a tool gave.
#[derive(Clone, Debug, Default)]
pub struct Reply {
    /// What it found or did, or why it failed. It may come from a page.
    pub text: String,
    /// A PNG picture as base64.
    pub png: Option<String>,
    /// Whether it failed.
    pub is_failed: bool,
}

/// A tab that is followed.
#[derive(Clone)]
struct Tab {
    /// The name of its target.
    target: String,
    /// The name of the session.
    session: String,
}

/// An element a locator picked.
struct Found {
    /// The number of its frame.
    frame: usize,
    /// The name of its frame.
    frame_id: String,
    /// Its ref.
    id: String,
    /// How it is shown.
    line: String,
}

/// A browser of one consumer, with its tabs, cookies and refs.
pub struct Session {
    /// The browser and what is allowed.
    engine: Arc<Engine>,
    /// The connection.
    link: Link,
    /// The name of its browser context.
    context: String,
    /// The tabs that are followed, by target.
    followed: HashMap<String, String>,
    /// The target of the current tab.
    current: String,
    /// The number of the next ref.
    next_ref: f64,
    /// The names of the frames of refs.
    refs: HashMap<String, String>,
    /// The values of secrets that were filled in; output never shows them.
    masks: Vec<String>,
    /// What a saved script says instead of the ref or tab of the last call.
    replay: Option<Json>,
    /// The target of the tab that last did not answer a cancelled call.
    stuck: String,
    /// The targets of closed tabs that may not be gone yet.
    dead: Vec<String>,
    /// How many bytes of text a call returns unless it says otherwise.
    pub page_limit: usize,
}

/// Makes a failure with a message.
fn fail<T>(message: impl Into<String>) -> Result<T, Fault> {
    Err(Fault::Failed(message.into()))
}

/// Removes characters that could steer a terminal.
pub fn plain(text: &str) -> String {
    let is_kept = |c: &char| matches!(c, '\n' | '\t') || !c.is_control();
    text.chars().filter(is_kept).collect()
}

/// Returns the part of a text from a byte offset with a byte budget, cut
/// between characters, after a `nextOffset=N` line if there is more.
pub fn clip(text: &str, offset: usize, limit: usize) -> String {
    let start = text.floor_char_boundary(offset.min(text.len()));
    let end = start.saturating_add(limit.max(4)).min(text.len());
    let end = text.floor_char_boundary(end);
    match end < text.len() {
        true => format!("nextOffset={end}\n{}", &text[start..end]),
        false => text[start..end].to_owned(),
    }
}

/// Encodes a text for the query of an address.
fn encode_query(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Replaces secrets by `[redacted]`, also as JSON, addresses, markup and base64
/// write them.
pub fn redact(text: &str, secrets: &[String]) -> String {
    let mut safe = text.to_owned();
    for secret in secrets.iter().filter(|secret| !secret.is_empty()) {
        let json = Json::from(secret.as_str()).to_string();
        let markup = secret
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;");
        let coded = to_base64(secret.as_bytes());
        for form in [
            secret.as_str(),
            &json[1..json.len() - 1],
            &encode_query(secret),
            &markup,
            &coded,
        ] {
            safe = safe.replace(form, "[redacted]");
        }
    }
    safe
}

/// Returns the number of an argument.
fn number(arguments: &Json, name: &str) -> Option<usize> {
    arguments.get(name).as_f64().map(|number| number as usize)
}

/// Returns the locator among arguments.
fn pick_of(arguments: &Json) -> Json {
    let members = arguments.members().iter();
    let is_pick = |name: &str| ["ref", "selector", "role", "name", "text"].contains(&name);
    Json::Object(members.filter(|(name, _)| is_pick(name)).cloned().collect())
}

/// Returns the key, code, number and text of a named key.
fn key_of(name: &str) -> (String, String, u32, String) {
    let known = [
        ("Enter", 13, "\r"),
        ("Tab", 9, ""),
        ("Escape", 27, ""),
        ("Backspace", 8, ""),
        ("Delete", 46, ""),
        ("Insert", 45, ""),
        ("ArrowLeft", 37, ""),
        ("ArrowUp", 38, ""),
        ("ArrowRight", 39, ""),
        ("ArrowDown", 40, ""),
        ("Home", 36, ""),
        ("End", 35, ""),
        ("PageUp", 33, ""),
        ("PageDown", 34, ""),
    ];
    if let Some((key, code, text)) = known.iter().find(|(key, ..)| *key == name) {
        return (
            (*key).to_owned(),
            (*key).to_owned(),
            *code,
            (*text).to_owned(),
        );
    }
    if name == "Space" || name == " " {
        return (" ".to_owned(), "Space".to_owned(), 32, " ".to_owned());
    }
    let mut chars = name.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => {
            let upper = c.to_ascii_uppercase();
            let code = match c {
                c if c.is_ascii_alphabetic() => format!("Key{upper}"),
                c if c.is_ascii_digit() => format!("Digit{c}"),
                _ => String::new(),
            };
            let number = if upper.is_ascii_alphanumeric() {
                u32::from(upper)
            } else {
                0
            };
            (name.to_owned(), code, number, name.to_owned())
        }
        _ => (name.to_owned(), name.to_owned(), 0, String::new()),
    }
}

impl Session {
    /// Opens a browser of its own. `folder` names a folder for its downloads
    /// inside that of the policy.
    ///
    /// # Errors
    ///
    /// Fails when the browser cannot make a context.
    pub fn new(engine: Arc<Engine>, folder: Option<&str>) -> Result<Session, String> {
        let link = Link::new(Arc::clone(&engine.browser));
        let mut session = Session {
            engine,
            link,
            context: String::new(),
            followed: HashMap::new(),
            current: String::new(),
            next_ref: 1.0,
            refs: HashMap::new(),
            masks: Vec::new(),
            replay: None,
            stuck: String::new(),
            dead: Vec::new(),
            page_limit: 8000,
        };
        let limit = Limit {
            until: Instant::now() + SETTLE,
            is_cancelled: &|| false,
        };
        let why = |_| "the browser did not start".to_owned();
        let made = session.browser("Target.createBrowserContext", object! {}, limit);
        let made = made.map_err(why)?;
        session.context = made
            .get("browserContextId")
            .as_str()
            .unwrap_or("")
            .to_owned();
        let downloads = session.engine.policy.downloads.as_ref();
        let folder = downloads
            .map(|downloads| folder.map_or_else(|| downloads.clone(), |name| downloads.join(name)));
        let mut params = object! {
            "browserContextId": session.context.clone(),
            "behavior": "deny",
            "eventsEnabled": true,
        };
        if let Some(folder) = folder {
            params.set("behavior", "allow");
            params.set("downloadPath", folder.to_string_lossy().into_owned());
        }
        let done = session.browser("Browser.setDownloadBehavior", params, limit);
        done.map_err(why)?;
        Ok(session)
    }

    /// Returns what is allowed.
    pub fn engine(&self) -> &Arc<Engine> {
        &self.engine
    }

    /// Returns the values of secrets that were filled in.
    pub fn masks(&self) -> &[String] {
        &self.masks
    }

    /// Returns what a saved script says instead of the ref or tab of the last
    /// call, if that used one.
    pub fn take_replay(&mut self) -> Option<Json> {
        self.replay.take()
    }

    /// Runs a command of the browser itself.
    fn browser(&mut self, method: &str, params: Json, limit: Limit) -> Result<Json, Fault> {
        self.link.call("", method, params, limit)
    }

    /// Returns the pages, the oldest first.
    fn pages(&mut self, limit: Limit) -> Result<Vec<Json>, Fault> {
        let all = self.browser("Target.getTargets", object! {}, limit)?;
        let own = all.get("targetInfos").items().iter().filter(|target| {
            let id = target.get("targetId").as_str().unwrap_or("");
            target.get("type").as_str() == Some("page")
                && target.get("browserContextId").as_str() == Some(&self.context)
                && !self.dead.iter().any(|dead| dead == id)
        });
        Ok(own.cloned().collect())
    }

    /// Opens a tab and makes it the current one.
    fn open_tab(&mut self, limit: Limit) -> Result<(), Fault> {
        let params = object! { "url": "about:blank", "browserContextId": self.context.clone() };
        let made = self.browser("Target.createTarget", params, limit)?;
        self.current = made.get("targetId").as_str().unwrap_or("").to_owned();
        Ok(())
    }

    /// Returns the current tab, which is made or followed if need be.
    fn tab(&mut self, limit: Limit) -> Result<Tab, Fault> {
        let pages = self.pages(limit)?;
        let id = |page: &Json| page.get("targetId").as_str().unwrap_or("").to_owned();
        if !pages.iter().any(|page| id(page) == self.current) {
            match pages.first() {
                Some(first) => self.current = id(first),
                None => self.open_tab(limit)?,
            }
        }
        let target = self.current.clone();
        if let Some(session) = self.followed.get(&target) {
            let session = session.clone();
            return Ok(Tab { target, session });
        }
        let params = object! { "targetId": target.clone(), "flatten": true };
        let made = self.browser("Target.attachToTarget", params, limit)?;
        let session = made.get("sessionId").as_str().unwrap_or("").to_owned();
        for method in ["Runtime.enable", "Network.enable"] {
            self.link.call(&session, method, object! {}, limit)?;
        }
        self.followed.insert(target.clone(), session.clone());
        Ok(Tab { target, session })
    }

    /// Returns the names and origins of the frames of a tab, the main one first.
    fn frames(&mut self, tab: &Tab, limit: Limit) -> Result<Vec<(String, String)>, Fault> {
        fn add(tree: &Json, found: &mut Vec<(String, String)>) {
            let frame = tree.get("frame");
            let read = |name: &str| frame.get(name).as_str().unwrap_or("").to_owned();
            found.push((read("id"), read("securityOrigin")));
            for child in tree.get("childFrames").items() {
                add(child, found);
            }
        }
        let tree = self
            .link
            .call(&tab.session, "Page.getFrameTree", object! {}, limit)?;
        let mut found = Vec::new();
        add(tree.get("frameTree"), &mut found);
        Ok(found)
    }

    /// Returns a name that changes when the current tab shows another document.
    pub fn document(&mut self) -> String {
        let limit = Limit {
            until: Instant::now() + SETTLE,
            is_cancelled: &|| false,
        };
        let read = |session: &mut Session| -> Result<Json, Fault> {
            let tab = session.tab(limit)?;
            session
                .link
                .call(&tab.session, "Page.getFrameTree", object! {}, limit)
        };
        let tree = read(self).unwrap_or_default();
        let frame = tree.get("frameTree").get("frame");
        frame.get("loaderId").as_str().unwrap_or("").to_owned()
    }

    /// Returns the address and title of a tab.
    fn info(&mut self, tab: &Tab, limit: Limit) -> Result<(String, String), Fault> {
        let params = object! { "targetId": tab.target.clone() };
        let info = self.browser("Target.getTargetInfo", params, limit)?;
        let read = |name: &str| {
            info.get("targetInfo")
                .get(name)
                .as_str()
                .unwrap_or("")
                .to_owned()
        };
        Ok((read("url"), read("title")))
    }

    /// Returns the address of the current tab, or nothing if there is none.
    pub fn address(&mut self) -> String {
        let limit = Limit {
            until: Instant::now() + SETTLE,
            is_cancelled: &|| false,
        };
        let read = |session: &mut Session| -> Result<String, Fault> {
            let tab = session.tab(limit)?;
            Ok(session.info(&tab, limit)?.0)
        };
        read(self).unwrap_or_default()
    }

    /// Runs a program and returns what `Runtime.evaluate` says.
    fn run_program(&mut self, tab: &Tab, params: Json, limit: Limit) -> Result<Json, Fault> {
        let answer = self
            .link
            .call(&tab.session, "Runtime.evaluate", params, limit)?;
        let details = answer.get("exceptionDetails");
        if details.is_null() {
            return Ok(answer.get("result").clone());
        }
        let exception = details.get("exception");
        let why = exception
            .get("description")
            .as_str()
            .or_else(|| exception.get("value").as_str())
            .unwrap_or("Uncaught exception");
        fail(why.lines().next().unwrap_or(why))
    }

    /// Runs a command of the helper in a frame. A `node` command returns the
    /// name of the element as a text.
    fn helper(
        &mut self,
        tab: &Tab,
        frame: &str,
        mut command: Json,
        limit: Limit,
    ) -> Result<Json, Fault> {
        let params = object! { "frameId": frame, "worldName": "sensus" };
        let made = self
            .link
            .call(&tab.session, "Page.createIsolatedWorld", params, limit)?;
        let context = made.get("executionContextId").clone();
        let is_node = command.get("op").as_str() == Some("node");
        command.set("next", self.next_ref);
        let source = format!("globalThis.sensus ? sensus({command}) : 'absent'");
        let params = object! {
            "expression": source,
            "contextId": context.clone(),
            "returnByValue": !is_node,
        };
        let mut result = self.run_program(tab, params.clone(), limit)?;
        if result.get("value").as_str() == Some("absent") {
            let install = object! { "expression": HELPER, "contextId": context };
            self.run_program(tab, install, limit)?;
            result = self.run_program(tab, params, limit)?;
        }
        if is_node {
            return Ok(result.get("objectId").clone());
        }
        let answer = result.get("value");
        self.next_ref = answer.get("next").as_f64().unwrap_or(self.next_ref);
        match answer.get("error").as_str() {
            Some(why) => fail(why),
            None => Ok(answer.get("value").clone()),
        }
    }

    /// Returns the elements the locator of a call picks, in all frames unless
    /// it names one.
    fn locate(&mut self, tab: &Tab, arguments: &Json, limit: Limit) -> Result<Vec<Found>, Fault> {
        let pick = pick_of(arguments);
        if pick.members().is_empty() {
            return fail("Pick an element with ref, selector, role, name or text.");
        }
        let frames = self.frames(tab, limit)?;
        let wanted = number(arguments, "frame");
        let of_ref = pick
            .get("ref")
            .as_str()
            .map(|id| (id, self.refs.get(id).cloned()));
        if let Some((id, None)) = of_ref {
            return fail(format!(
                "Stale or unknown ref {id}. Call tree or elements again."
            ));
        }
        let of_ref = of_ref.and_then(|(_, frame)| frame);
        let mut found = Vec::new();
        for (at, (frame, _)) in frames.iter().enumerate() {
            let is_out = wanted.is_some_and(|wanted| wanted != at);
            if is_out || of_ref.as_ref().is_some_and(|own| own != frame) {
                continue;
            }
            let command = object! { "op": "find", "pick": pick.clone() };
            for element in self.helper(tab, frame, command, limit)?.items() {
                let read = |name: &str| element.get(name).as_str().unwrap_or("").to_owned();
                let (id, line) = (read("id"), read("line"));
                self.refs.insert(id.clone(), frame.clone());
                found.push(Found {
                    frame: at,
                    frame_id: frame.clone(),
                    id,
                    line,
                });
            }
        }
        if found.is_empty()
            && let Some(id) = pick.get("ref").as_str()
        {
            return fail(format!(
                "Stale or unknown ref {id}. Call tree or elements again."
            ));
        }
        Ok(found)
    }

    /// Returns the only element the locator of a call picks, and notes how a
    /// script finds it again if it was given by ref.
    fn only(&mut self, tab: &Tab, arguments: &Json, limit: Limit) -> Result<Found, Fault> {
        let mut found = self.locate(tab, arguments, limit)?;
        if found.len() > 1 {
            let lines: Vec<&str> = found.iter().take(5).map(|own| &*own.line).collect();
            return fail(format!(
                "{} elements match; narrow it with a ref, role and name, or frame:\n{}",
                found.len(),
                lines.join("\n")
            ));
        }
        let Some(found) = found.pop() else {
            return fail("No match for the locator. Use tree or find to look again.");
        };
        if !arguments.get("ref").is_null() {
            let command = object! { "op": "path", "id": found.id.clone() };
            let mut locator = self.helper(tab, &found.frame_id, command, limit)?;
            if found.frame > 0 {
                locator.set("frame", found.frame as f64);
            }
            self.replay = Some(locator);
        }
        Ok(found)
    }

    /// Returns the point of the window to click an element at, after bringing
    /// it into view.
    fn aim(&mut self, tab: &Tab, found: &Found, limit: Limit) -> Result<(f64, f64), Fault> {
        let command = object! { "op": "aim", "id": found.id.clone() };
        let state = self.helper(tab, &found.frame_id, command, limit)?;
        match state.as_str() {
            Some("ok") => {}
            Some("disabled") => return fail("The element is disabled."),
            Some("covered") => return fail("Another element covers it. Close that first."),
            _ => return fail("The element is not visible."),
        }
        let command = object! { "op": "node", "id": found.id.clone() };
        let object = self.helper(tab, &found.frame_id, command, limit)?;
        let params = object! { "objectId": object };
        let quads = self
            .link
            .call(&tab.session, "DOM.getContentQuads", params, limit)?;
        let quad = quads.get("quads").items().first();
        let numbers: Vec<f64> = quad
            .map(|quad| quad.items().iter().filter_map(Json::as_f64).collect())
            .unwrap_or_default();
        if numbers.len() != 8 {
            return fail("The element is not visible.");
        }
        let middle = |from: usize| numbers.iter().skip(from).step_by(2).sum::<f64>() / 4.0;
        Ok((middle(0), middle(1)))
    }

    /// Sends a mouse event to a point.
    fn mouse(
        &mut self,
        tab: &Tab,
        kind: &str,
        (x, y): (f64, f64),
        limit: Limit,
    ) -> Result<(), Fault> {
        let is_move = kind == "mouseMoved";
        let params = object! {
            "type": kind,
            "x": x,
            "y": y,
            "button": if is_move { "none" } else { "left" },
            "clickCount": if is_move { 0.0 } else { 1.0 },
        };
        self.link
            .call(&tab.session, "Input.dispatchMouseEvent", params, limit)?;
        Ok(())
    }

    /// Clicks an element. The pointer moves there first, and follows the
    /// element if pointing at it moves it.
    fn click(&mut self, tab: &Tab, found: &Found, limit: Limit) -> Result<(), Fault> {
        let mut point = self.aim(tab, found, limit)?;
        self.mouse(tab, "mouseMoved", point, limit)?;
        let again = self.aim(tab, found, limit)?;
        if again != point {
            point = again;
            self.mouse(tab, "mouseMoved", point, limit)?;
        }
        for kind in ["mousePressed", "mouseReleased"] {
            self.mouse(tab, kind, point, limit)?;
        }
        Ok(())
    }

    /// Waits until the document of the main frame is complete, at most a while.
    fn wait_loaded(&mut self, tab: &Tab, limit: Limit) -> Result<(), Fault> {
        let end = Instant::now() + SETTLE;
        loop {
            limit.check()?;
            let frames = self.frames(tab, limit)?;
            let Some((main, _)) = frames.first() else {
                return Ok(());
            };
            match self.helper(tab, main, object! { "op": "ready" }, limit) {
                Ok(state) if state.as_str() == Some("complete") => return Ok(()),
                Ok(_) | Err(Fault::Failed(_)) => {}
                Err(fault) => return Err(fault),
            }
            if Instant::now() > end {
                return Ok(());
            }
            self.link.listen(TICK);
        }
    }

    /// Waits until what an action set off has loaded.
    fn settle(&mut self, tab: &Tab, limit: Limit) -> Result<(), Fault> {
        let end = Instant::now() + SETTLE;
        self.link.listen(REACTION);
        self.link.listen(Duration::ZERO);
        while Instant::now() < end
            && self
                .link
                .loading
                .iter()
                .any(|(session, _)| *session == tab.session)
        {
            limit.check()?;
            self.link.listen(TICK);
        }
        if !self
            .pages(limit)?
            .iter()
            .any(|page| page.get("targetId").as_str() == Some(&tab.target))
        {
            return Ok(());
        }
        self.wait_loaded(tab, limit)
    }

    /// Goes to an address and waits until it is loaded.
    fn goto(&mut self, address: &str, limit: Limit) -> Result<String, Fault> {
        let url = Url::parse(address, None);
        let is_web = url.as_ref().is_some_and(|url| {
            matches!(url.scheme(), "http" | "https") || url.to_string() == "about:blank"
        });
        if !is_web {
            return fail("Use an absolute HTTP or HTTPS address.");
        }
        if address != "about:blank" && !self.engine.policy.reaches(address) {
            return fail("Blocked by --allow-origin. Choose an allowed site.");
        }
        let tab = self.tab(limit)?;
        let params = object! { "url": address };
        let answer = self
            .link
            .call(&tab.session, "Page.navigate", params, limit)?;
        if let Some(why) = answer.get("errorText").as_str() {
            return fail(match why {
                "net::ERR_BLOCKED_BY_CLIENT" => {
                    "Blocked by --allow-origin. Choose an allowed site.".to_owned()
                }
                "net::ERR_ADDRESS_UNREACHABLE" if !self.engine.policy.is_private => format!(
                    "Could not load it: {why}. Private networks need --allow-private-networks."
                ),
                _ => format!("Could not load it: {why}"),
            });
        }
        self.wait_loaded(&tab, limit)?;
        let (url, title) = self.info(&tab, limit)?;
        Ok(format!("Loaded {url}\nTitle: {title}"))
    }

    /// Reads something of a document with the helper of the browser.
    fn read(&mut self, kind: &str, arguments: &Json, limit: Limit) -> Result<Json, Fault> {
        let tab = self.tab(limit)?;
        let mut params = object! { "kind": kind };
        if let Some(wanted) = number(arguments, "frame") {
            let frames = self.frames(&tab, limit)?;
            let Some((frame, _)) = frames.get(wanted) else {
                return fail("No such frame. See tree.");
            };
            params.set("frameId", frame.as_str());
        }
        if let Some(selector) = arguments.get("selector").as_str() {
            params.set("selector", selector);
        }
        if !arguments.get("schema").is_null() {
            params.set("spec", arguments.get("schema").clone());
        }
        let answer = self.link.call(&tab.session, "Sensus.read", params, limit)?;
        Ok(answer.get("value").clone())
    }

    /// Returns the lines of the tree, the controls or the forms of all frames.
    fn lines(&mut self, kind: &str, arguments: &Json, limit: Limit) -> Result<String, Fault> {
        let tab = self.tab(limit)?;
        let frames = self.frames(&tab, limit)?;
        let wanted = number(arguments, "frame");
        let mut text = String::new();
        for (at, (frame, _)) in frames.iter().enumerate() {
            if wanted.is_some_and(|wanted| wanted != at) {
                continue;
            }
            let command = object! { "op": "lines", "kind": kind };
            let lines = self.helper(&tab, frame, command, limit)?;
            if at > 0 && !lines.items().is_empty() {
                text.push_str(&format!("frame {at}:\n"));
            }
            for line in lines.items().iter().filter_map(Json::as_str) {
                if let Some(id) = line.split_ascii_whitespace().next()
                    && id.starts_with('e')
                    && id[1..].bytes().all(|byte| byte.is_ascii_digit())
                {
                    self.refs.insert(id.to_owned(), frame.clone());
                }
                text.push_str(line);
                text.push('\n');
            }
        }
        if text.is_empty() {
            text.push_str("Nothing to show.");
        }
        Ok(text)
    }

    /// Waits for an element or a text, or some time.
    fn wait(&mut self, arguments: &Json, limit: Limit) -> Result<String, Fault> {
        let pick = pick_of(arguments);
        if let Some(time) = number(arguments, "ms") {
            let end = Instant::now() + Duration::from_millis(time as u64);
            while Instant::now() < end {
                limit.check()?;
                self.link.listen(TICK.min(end - Instant::now()));
            }
            if pick.members().is_empty() {
                return Ok(format!("Waited {time} ms."));
            }
        }
        if pick.members().is_empty() {
            return fail("Wait for a selector, role, text or ref, or give ms.");
        }
        let is_text = pick.members().len() == 1 && !pick.get("text").is_null();
        loop {
            let tab = self.tab(limit)?;
            if is_text {
                for (frame, _) in self.frames(&tab, limit)? {
                    let command = object! { "op": "holds", "text": pick.get("text").clone() };
                    let holds = self.helper(&tab, &frame, command, limit);
                    if holds.is_ok_and(|holds| holds.as_bool() == Some(true)) {
                        return Ok("Found the text.".to_owned());
                    }
                }
            } else {
                match self.locate(&tab, arguments, limit) {
                    Ok(found) if !found.is_empty() => {
                        return Ok(format!("Found {}", found[0].line));
                    }
                    Ok(_) => {}
                    Err(Fault::Failed(why)) if why.starts_with("Stale") => {
                        return Err(Fault::Failed(why));
                    }
                    Err(Fault::Failed(_)) => {}
                    Err(fault) => return Err(fault),
                }
            }
            limit.check()?;
            self.link.listen(TICK * 3);
        }
    }

    /// Returns the value of a granted secret for the frame of an element.
    fn secret(
        &mut self,
        tab: &Tab,
        name: &str,
        frame: usize,
        limit: Limit,
    ) -> Result<String, Fault> {
        let frames = self.frames(tab, limit)?;
        let mut origins = vec![origin_of(&self.info(tab, limit)?.0)];
        origins.extend(frames.get(frame).map(|(_, origin)| origin.clone()));
        let is_granted = self
            .engine
            .policy
            .grants
            .iter()
            .any(|(known, site)| known == name && origins.iter().all(|origin| origin == site));
        if !is_granted {
            return fail(
                "Grant that environment name for this exact origin with --secret. Do not send a literal password.",
            );
        }
        let value = std::env::var(name).unwrap_or_default();
        if value.len() < 6 || value.len() > 4096 {
            return fail("The granted variable must be set, with 6 to 4096 bytes.");
        }
        if !self.masks.contains(&value) {
            self.masks.push(value.clone());
        }
        Ok(value)
    }

    /// Changes a field, a list or a box.
    fn change(&mut self, tool: &str, arguments: &Json, limit: Limit) -> Result<String, Fault> {
        let tab = self.tab(limit)?;
        let found = self.only(&tab, arguments, limit)?;
        let done = match tool {
            "fill" => {
                let secret = arguments.get("secret").as_str();
                let value = arguments.get("value").as_str();
                let value = match (secret, value) {
                    (Some(name), None) => self.secret(&tab, name, found.frame, limit)?,
                    (None, Some(value)) => {
                        let command = object! { "op": "state", "id": found.id.clone() };
                        let state = self.helper(&tab, &found.frame_id, command, limit)?;
                        if state.get("type").as_str() == Some("password") {
                            return fail(
                                "Literal password fills are refused. Grant an environment variable with --secret and pass its NAME as secret.",
                            );
                        }
                        value.to_owned()
                    }
                    _ => return fail("Give either value or secret."),
                };
                let command = object! { "op": "fill", "id": found.id.clone(), "value": value };
                self.helper(&tab, &found.frame_id, command, limit)?;
                "Filled"
            }
            "select" => {
                let value = arguments.get("value").clone();
                let command = object! { "op": "choose", "id": found.id.clone(), "value": value };
                self.helper(&tab, &found.frame_id, command, limit)?;
                "Selected in"
            }
            "upload" => {
                let command = object! {
                    "op": "upload",
                    "id": found.id.clone(),
                    "filename": arguments.get("filename").clone(),
                    "data": arguments.get("data").clone(),
                };
                self.helper(&tab, &found.frame_id, command, limit)?;
                "Uploaded to"
            }
            _ => {
                let wanted = arguments.get("checked").as_bool().unwrap_or(true);
                let command = object! { "op": "state", "id": found.id.clone() };
                let state = self.helper(&tab, &found.frame_id, command.clone(), limit)?;
                if state.get("checked").as_bool() != Some(wanted) {
                    self.click(&tab, &found, limit)?;
                    let state = self.helper(&tab, &found.frame_id, command, limit)?;
                    if state.get("checked").as_bool() != Some(wanted) {
                        return fail("The box did not change.");
                    }
                }
                if wanted { "Checked" } else { "Unchecked" }
            }
        };
        self.settle(&tab, limit)?;
        Ok(format!("{done} {}", found.line))
    }

    /// Presses a key, such as `Enter` or `Control+a`.
    fn press(&mut self, arguments: &Json, limit: Limit) -> Result<String, Fault> {
        let tab = self.tab(limit)?;
        if !pick_of(arguments).members().is_empty() {
            let found = self.only(&tab, arguments, limit)?;
            let command = object! { "op": "focus", "id": found.id };
            self.helper(&tab, &found.frame_id, command, limit)?;
        }
        let name = arguments.get("key").as_str().unwrap_or("");
        let mut parts: Vec<&str> = name.split('+').collect();
        let last = match parts.pop() {
            Some("") => "+",
            last => last.unwrap_or(""),
        };
        let mut held = 0;
        for part in parts.iter().filter(|part| !part.is_empty()) {
            held |= match *part {
                "Alt" => 1,
                "Control" | "Ctrl" => 2,
                "Meta" => 4,
                "Shift" => 8,
                _ => return fail(format!("Unknown modifier {part}.")),
            };
        }
        let (key, code, number, text) = key_of(last);
        let text = if held & 7 == 0 { text } else { String::new() };
        for kind in ["keyDown", "keyUp"] {
            let params = object! {
                "type": kind,
                "key": key.clone(),
                "code": code.clone(),
                "windowsVirtualKeyCode": f64::from(number),
                "modifiers": f64::from(held),
                "text": if kind == "keyDown" { text.clone() } else { String::new() },
            };
            self.link
                .call(&tab.session, "Input.dispatchKeyEvent", params, limit)?;
        }
        self.settle(&tab, limit)?;
        Ok(format!("Pressed {name}."))
    }

    /// Runs the program of the caller in the page.
    fn evaluate(&mut self, arguments: &Json, limit: Limit) -> Result<String, Fault> {
        let tab = self.tab(limit)?;
        let mut params = object! {
            "expression": arguments.get("expression").clone(),
            "returnByValue": true,
            "awaitPromise": true,
        };
        if let Some(wanted) = number(arguments, "frame").filter(|wanted| *wanted > 0) {
            let frames = self.frames(&tab, limit)?;
            self.link.listen(Duration::ZERO);
            let context = frames.get(wanted).and_then(|(frame, _)| {
                let key = (tab.session.clone(), frame.clone());
                self.link.contexts.get(&key)
            });
            let Some(context) = context else {
                return fail("No such frame. See tree.");
            };
            params.set("contextId", *context as f64);
        }
        let result = self.run_program(&tab, params, limit)?;
        let value = match result.get("type").as_str() {
            Some("undefined") => "undefined".to_owned(),
            _ => match result.get("unserializableValue").as_str() {
                Some(text) => text.to_owned(),
                None => result.get("value").to_string(),
            },
        };
        self.settle(&tab, limit)?;
        Ok(value)
    }

    /// Lists or clears cookies.
    fn cookies(&mut self, arguments: &Json, limit: Limit) -> Result<String, Fault> {
        let params = object! { "browserContextId": self.context.clone() };
        if arguments.get("action").as_str() == Some("clear") {
            self.browser("Storage.clearCookies", params, limit)?;
            return Ok("Cookies cleared.".to_owned());
        }
        let cookies = self.browser("Storage.getCookies", params, limit)?;
        let mut text = String::new();
        for cookie in cookies.get("cookies").items() {
            let read = |name: &str| cookie.get(name).as_str().unwrap_or("").to_owned();
            text.push_str(&format!(
                "{} {}{}\n",
                read("name"),
                read("domain"),
                read("path")
            ));
        }
        if text.is_empty() {
            text.push_str("No cookies.");
        }
        Ok(text)
    }

    /// Lists, opens, switches or closes tabs.
    fn tabs(&mut self, arguments: &Json, limit: Limit) -> Result<String, Fault> {
        let action = arguments.get("action").as_str().unwrap_or("list");
        let id = |page: &Json| page.get("targetId").as_str().unwrap_or("").to_owned();
        if action == "switch" || action == "close" {
            let pages = self.pages(limit)?;
            let given = arguments.get("tab").as_str().unwrap_or(&self.current);
            let place = match given.strip_prefix('@') {
                Some(place) => place.parse::<usize>().ok().and_then(|at| at.checked_sub(1)),
                None => pages.iter().position(|page| id(page) == given),
            };
            let found = place.and_then(|at| Some((at, pages.get(at)?)));
            let Some((at, page)) = found else {
                return fail("No such tab. Call tabs with action list.");
            };
            let target = id(page);
            if !arguments.get("tab").is_null() {
                self.replay = Some(object! { "tab": format!("@{}", at + 1) });
            }
            if action == "switch" {
                self.current = target;
            } else {
                let params = object! { "targetId": target.clone() };
                self.browser("Target.closeTarget", params, limit)?;
                self.followed.remove(&target);
                while self.pages(limit)?.iter().any(|page| id(page) == target) {
                    limit.check()?;
                    self.link.listen(TICK);
                }
            }
        }
        if action == "open" {
            if self.pages(limit)?.len() >= MOST_TABS {
                return fail("Close a tab first.");
            }
            self.open_tab(limit)?;
        }
        let pages = self.pages(limit)?;
        if !pages.iter().any(|page| id(page) == self.current) {
            self.current = pages.first().map(id).unwrap_or_default();
        }
        let mut text = String::new();
        for page in &pages {
            let read = |name: &str| page.get(name).as_str().unwrap_or("").to_owned();
            let mark = if id(page) == self.current { '*' } else { '-' };
            text.push_str(&format!(
                "{mark} {} {} {}\n",
                id(page),
                read("url"),
                read("title")
            ));
        }
        if text.is_empty() {
            text.push_str("No tabs. Use goto or tabs open.");
        }
        Ok(text)
    }

    /// Does what a tool does. Returns its text and picture.
    fn run(
        &mut self,
        name: &str,
        arguments: &Json,
        limit: Limit,
    ) -> Result<(String, Option<String>), Fault> {
        if !self.masks.is_empty() && matches!(name, "screenshot" | "evaluate") {
            return fail(
                "Pictures and scripts are off in a browser that used a secret. Start a clean one.",
            );
        }
        let text_of = |value: Json| match value {
            Json::String(text) => text,
            value => value.to_string(),
        };
        let argument = |key: &str| arguments.get(key).as_str().unwrap_or("");
        let text = match name {
            "goto" => return Ok((self.goto(argument("url"), limit)?, None)),
            "search" => {
                let prefix = &self.engine.policy.search;
                let address = format!("{prefix}{}", encode_query(argument("query")));
                return Ok((self.goto(&address, limit)?, None));
            }
            "screenshot" => {
                let tab = self.tab(limit)?;
                let answer =
                    self.link
                        .call(&tab.session, "Page.captureScreenshot", object! {}, limit)?;
                let data = answer.get("data").as_str().unwrap_or("").to_owned();
                if data.len() > MOST_PICTURE {
                    return fail("The picture is too large.");
                }
                let (url, _) = self.info(&tab, limit)?;
                return Ok((format!("Screenshot of {url}"), Some(data)));
            }
            "markdown" | "html" | "links" | "extract" => {
                text_of(self.read(name, arguments, limit)?)
            }
            "structured_data" => text_of(self.read("metadata", arguments, limit)?),
            "tree" | "elements" | "forms" => self.lines(name, arguments, limit)?,
            "find" => {
                let tab = self.tab(limit)?;
                let found = self.locate(&tab, arguments, limit)?;
                let lines: Vec<String> = found
                    .iter()
                    .map(|own| match own.frame {
                        0 => own.line.clone(),
                        frame => format!("{} frame={frame}", own.line),
                    })
                    .collect();
                match lines.is_empty() {
                    true => "No match.".to_owned(),
                    false => lines.join("\n"),
                }
            }
            "click" | "hover" => {
                let tab = self.tab(limit)?;
                let found = self.only(&tab, arguments, limit)?;
                if name == "click" {
                    self.click(&tab, &found, limit)?;
                    self.settle(&tab, limit)?;
                    return Ok((format!("Clicked {}", found.line), None));
                }
                let point = self.aim(&tab, &found, limit)?;
                self.mouse(&tab, "mouseMoved", point, limit)?;
                return Ok((format!("Hovering over {}", found.line), None));
            }
            "fill" | "select" | "check" | "upload" => {
                return Ok((self.change(name, arguments, limit)?, None));
            }
            "press" => return Ok((self.press(arguments, limit)?, None)),
            "scroll" => {
                let tab = self.tab(limit)?;
                let frames = self.frames(&tab, limit)?;
                let mut command = object! { "op": "scroll" };
                for key in ["x", "y"] {
                    command.set(key, arguments.get(key).clone());
                }
                let main = frames.first().map(|(frame, _)| frame.clone());
                self.helper(&tab, &main.unwrap_or_default(), command, limit)?;
                return Ok(("Scrolled.".to_owned(), None));
            }
            "wait" => return Ok((self.wait(arguments, limit)?, None)),
            "evaluate" => self.evaluate(arguments, limit)?,
            "cookies" => self.cookies(arguments, limit)?,
            "tabs" => self.tabs(arguments, limit)?,
            _ => return fail("Unknown tool."),
        };
        let offset = number(arguments, "offset").unwrap_or(0);
        let size = number(arguments, "limit").unwrap_or(self.page_limit);
        Ok((clip(&redact(&text, &self.masks), offset, size), None))
    }

    /// Closes the current tab if its page does not answer anymore.
    fn drop_stuck(&mut self, is_late: bool) -> &'static str {
        let limit = Limit {
            until: Instant::now() + Duration::from_secs(1),
            is_cancelled: &|| false,
        };
        let Some(session) = self.followed.get(&self.current).cloned() else {
            return "";
        };
        let params = object! { "expression": "1" };
        let answer = self.link.call(&session, "Runtime.evaluate", params, limit);
        if !matches!(answer, Err(Fault::TimedOut)) {
            self.stuck.clear();
            return "";
        }
        if !is_late && self.stuck != self.current {
            self.stuck.clone_from(&self.current);
            return "";
        }
        let params = object! { "targetId": self.current.clone() };
        let _ = self.browser("Target.closeTarget", params, limit);
        self.followed.remove(&self.current);
        self.dead.push(self.current.clone());
        self.current.clear();
        " The tab did not answer; the tab was closed."
    }

    /// Goes to an address the user named, even if `goto` is not a tool a model
    /// or script may use.
    pub fn open(&mut self, url: &str, is_cancelled: &dyn Fn() -> bool) -> Reply {
        self.work("goto", &object! { "url": url }, is_cancelled)
    }

    /// Runs a tool. `is_cancelled` reports whether the caller stopped waiting.
    pub fn call(&mut self, name: &str, arguments: &Json, is_cancelled: &dyn Fn() -> bool) -> Reply {
        if Tool::named(name).is_some() && !self.engine.policy.allows(name) {
            return Reply {
                text: "Tool not exposed.".to_owned(),
                png: None,
                is_failed: true,
            };
        }
        self.work(name, arguments, is_cancelled)
    }

    /// Checks the arguments of a tool and runs it.
    fn work(&mut self, name: &str, arguments: &Json, is_cancelled: &dyn Fn() -> bool) -> Reply {
        self.replay = None;
        let failed = |why: String| Reply {
            text: why,
            png: None,
            is_failed: true,
        };
        let Some(tool) = Tool::named(name) else {
            return failed("Unknown tool. Request the tool list.".to_owned());
        };
        if let Err(why) = validate(tool, arguments) {
            return failed(why);
        }
        let time = number(arguments, "timeoutMs").unwrap_or(30_000);
        let limit = Limit {
            until: Instant::now() + Duration::from_millis(time as u64),
            is_cancelled,
        };
        let reply = match self.run(name, arguments, limit) {
            Ok((text, png)) => Reply {
                text,
                png,
                is_failed: false,
            },
            Err(Fault::Failed(why)) => failed(why),
            Err(Fault::TimedOut) => {
                let note = self.drop_stuck(true);
                failed(format!("Timed out after {time} ms.{note}"))
            }
            Err(Fault::Cancelled) => {
                let note = self.drop_stuck(false);
                failed(format!("Cancelled{note}"))
            }
        };
        Reply {
            text: plain(&redact(&reply.text, &self.masks)),
            ..reply
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let limit = Limit {
            until: Instant::now() + Duration::from_secs(1),
            is_cancelled: &|| false,
        };
        let params = object! { "browserContextId": self.context.clone() };
        let _ = self.browser("Target.disposeBrowserContext", params, limit);
    }
}
