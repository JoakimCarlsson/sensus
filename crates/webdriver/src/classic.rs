//! The commands of classic WebDriver.

use crate::bidi::{own_world, print_params};
use crate::capabilities::Timeouts;
use crate::failure::{Answer, Failure, fail, invalid};
use crate::schema;
use crate::session::Session;
use crate::state::State;
use crate::state::navigation::{Level, Reply};
use crate::values;
use crate::wire::wait;
use json::{Json, object};
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};
use url::Url;
use web::shared::lock;

/// The name of the member that stands for an element.
pub const ELEMENT: &str = "element-6066-11e4-a52e-4f735466cecf";
/// The name of the member that stands for a shadow root.
const SHADOW: &str = "shadow-6066-11e4-a52e-4f735466cecf";
/// The time between two looks for an element.
const PAUSE: Duration = Duration::from_millis(10);
/// The most a program may take that has no limit.
const FOREVER: f64 = 86_400_000.0;
/// The largest whole number programs can hold exactly.
const MOST: f64 = 9_007_199_254_740_991.0;

/// The commands by method and path, in which `*` stands for any name.
const ROUTES: &[(&str, &str, &str)] = &[
    ("DELETE", "", "quit"),
    ("GET", "", "getCapabilities"),
    ("GET", "timeouts", "getTimeouts"),
    ("POST", "timeouts", "setTimeouts"),
    ("POST", "url", "go"),
    ("GET", "url", "getUrl"),
    ("POST", "back", "back"),
    ("POST", "forward", "forward"),
    ("POST", "refresh", "refresh"),
    ("GET", "title", "getTitle"),
    ("GET", "window", "getWindow"),
    ("DELETE", "window", "closeWindow"),
    ("POST", "window", "switchWindow"),
    ("GET", "window/handles", "getWindows"),
    ("POST", "window/new", "newWindow"),
    ("POST", "frame", "switchFrame"),
    ("POST", "frame/parent", "leaveFrame"),
    ("GET", "window/rect", "getRect"),
    ("POST", "window/rect", "setRect"),
    ("POST", "window/maximize", "maximized"),
    ("POST", "window/minimize", "minimized"),
    ("POST", "window/fullscreen", "fullscreen"),
    ("GET", "element/active", "getActive"),
    ("POST", "element", "find"),
    ("POST", "elements", "findAll"),
    ("POST", "element/*/element", "findIn"),
    ("POST", "element/*/elements", "findAllIn"),
    ("POST", "shadow/*/element", "findInShadow"),
    ("POST", "shadow/*/elements", "findAllInShadow"),
    ("GET", "element/*/shadow", "getShadow"),
    ("GET", "element/*/selected", "isSelected"),
    ("GET", "element/*/displayed", "isDisplayed"),
    ("GET", "element/*/enabled", "isEnabled"),
    ("GET", "element/*/attribute/*", "attribute"),
    ("GET", "element/*/property/*", "property"),
    ("GET", "element/*/css/*", "css"),
    ("GET", "element/*/text", "text"),
    ("GET", "element/*/name", "tag"),
    ("GET", "element/*/rect", "rect"),
    ("GET", "element/*/computedrole", "role"),
    ("GET", "element/*/computedlabel", "label"),
    ("POST", "element/*/click", "click"),
    ("POST", "element/*/clear", "clear"),
    ("POST", "element/*/value", "sendKeys"),
    ("GET", "element/*/screenshot", "shootElement"),
    ("GET", "source", "getSource"),
    ("POST", "execute/sync", "execute"),
    ("POST", "execute/async", "executeAsync"),
    ("GET", "cookie", "getCookies"),
    ("POST", "cookie", "addCookie"),
    ("DELETE", "cookie", "deleteCookies"),
    ("GET", "cookie/*", "getCookie"),
    ("DELETE", "cookie/*", "deleteCookie"),
    ("POST", "actions", "act"),
    ("DELETE", "actions", "release"),
    ("POST", "alert/dismiss", "dismiss"),
    ("POST", "alert/accept", "accept"),
    ("GET", "alert/text", "getAlert"),
    ("POST", "alert/text", "setAlert"),
    ("GET", "screenshot", "shoot"),
    ("POST", "print", "print"),
    ("POST", "permissions", "setPermission"),
    ("POST", "goog/cdp/execute", "sendCommand"),
    ("POST", "chromium/send_command", "sendCommand"),
    (
        "POST",
        "chromium/send_command_and_get_result",
        "sendCommand",
    ),
    ("GET", "chromium/network_conditions", "getNetwork"),
    ("POST", "chromium/network_conditions", "setNetwork"),
    ("DELETE", "chromium/network_conditions", "deleteNetwork"),
    ("GET", "se/log/types", "getLogTypes"),
    ("POST", "se/log", "getLog"),
    ("POST", "goog/page/freeze", "nothing"),
    ("POST", "goog/page/resume", "nothing"),
    ("POST", "webauthn/authenticator", "addAuthenticator"),
    ("DELETE", "webauthn/authenticator/*", "removeAuthenticator"),
    (
        "POST",
        "webauthn/authenticator/*/credential",
        "addCredential",
    ),
    (
        "GET",
        "webauthn/authenticator/*/credentials",
        "getCredentials",
    ),
    (
        "DELETE",
        "webauthn/authenticator/*/credentials",
        "removeCredentials",
    ),
    (
        "DELETE",
        "webauthn/authenticator/*/credentials/*",
        "removeCredential",
    ),
    (
        "POST",
        "webauthn/authenticator/*/credentials/*/props",
        "setCredential",
    ),
    ("POST", "webauthn/authenticator/*/uv", "setVerified"),
    ("GET", "fedcm/gettitle", "getFedCmTitle"),
    ("GET", "fedcm/getdialogtype", "getFedCmType"),
    ("GET", "fedcm/accountlist", "getFedCmAccounts"),
    ("POST", "fedcm/selectaccount", "chooseFedCmAccount"),
    ("POST", "fedcm/clickdialogbutton", "pressFedCmButton"),
    ("POST", "fedcm/canceldialog", "dismissFedCm"),
    ("POST", "fedcm/setdelayenabled", "setFedCmDelay"),
    ("POST", "fedcm/resetcooldown", "resetFedCmCooldown"),
];

/// Where commands go.
#[derive(Default)]
pub struct Place {
    /// The window.
    pub window: String,
    /// The window or frame.
    pub frame: String,
    /// The windows and frames around it, the outermost first.
    pub above: Vec<String>,
    /// How long things may take.
    pub timeouts: Timeouts,
    /// The port the browser answers its own protocol at.
    pub port: Option<u16>,
    /// The network clients pretend.
    network: Json,
}

/// Returns the name of a command and the names in its path.
///
/// # Errors
///
/// Fails when there is no such command.
pub fn find_command<'p>(
    method: &str,
    path: &'p [&'p str],
) -> Result<(&'static str, Vec<&'p str>), Failure> {
    let mut is_known = false;
    for (known, pattern, name) in ROUTES {
        let parts: Vec<&str> = pattern.split('/').filter(|part| !part.is_empty()).collect();
        let fits = parts.len() == path.len()
            && parts
                .iter()
                .zip(path)
                .all(|(part, given)| *part == "*" || part == given);
        if !fits {
            continue;
        }
        if *known == method {
            let names = parts.iter().zip(path).filter(|(part, _)| **part == "*");
            return Ok((name, names.map(|(_, given)| *given).collect()));
        }
        is_known = true;
    }
    match is_known {
        true => fail("unknown method", format!("unknown method: {method}")),
        false => fail(
            "unknown command",
            format!("unknown command: {}", path.join("/")),
        ),
    }
}

/// Makes the reference to an element.
fn element(id: &str) -> Json {
    Json::Object(vec![(ELEMENT.to_owned(), id.into())])
}

/// Turns what is missing because something else came up into nothing.
fn or_nothing(answer: Answer) -> Answer {
    match answer {
        Err(failure) if failure.code == "unexpected alert open" => Ok(Json::Null),
        answer => answer,
    }
}

/// A command.
struct Call<'c> {
    /// The session.
    session: &'c Session,
    /// The names in the path.
    names: Vec<&'c str>,
    /// The parameters.
    params: &'c Json,
}

/// Runs a command.
///
/// # Errors
///
/// Fails as the command does.
pub fn run(session: &Session, name: &str, names: Vec<&str>, params: &Json) -> Answer {
    let call = Call {
        session,
        names,
        params,
    };
    call.run(name)
}

impl Call<'_> {
    /// Returns when something that began now takes too long.
    fn end(&self, limit: impl Fn(&Timeouts) -> Option<f64>) -> Instant {
        let time = limit(&lock(&self.session.place).timeouts);
        let time = time.unwrap_or(FOREVER).min(FOREVER);
        Instant::now() + Duration::from_millis(time as u64)
    }

    /// Returns a parameter that must be a text.
    fn text(&self, name: &str) -> Result<&str, Failure> {
        match self.params.get(name).as_str() {
            Some(text) => Ok(text),
            None => invalid(format!("'{name}' must be a string")),
        }
    }

    /// Returns the window commands go to.
    fn window(&self) -> Result<String, Failure> {
        let window = lock(&self.session.place).window.clone();
        match self.session.state().at(&window) {
            Some(_) => Ok(window),
            None => fail("no such window", "target window already closed"),
        }
    }

    /// Returns the question the page in a window asks: the frame, kind and
    /// text.
    fn question(&self, window: &str) -> Option<(String, String)> {
        find_question(&self.session.state(), window)
    }

    /// Returns the window commands go to after what it asked was answered.
    fn free_window(&self) -> Result<String, Failure> {
        let window = self.window()?;
        while let Some((kind, message)) = self.question(&window) {
            let (accepts, is_told) = self.session.wishes.prompts.handler(&kind);
            if let Some(accepts) = accepts {
                self.answer_question(accepts, None)?;
            }
            if is_told {
                let mut failure = Failure::new(
                    "unexpected alert open",
                    format!("unexpected alert open: {{Alert text : {message}}}"),
                );
                failure.data = object! { "text": message };
                return Err(failure);
            }
        }
        Ok(window)
    }

    /// Lets commands go to the window, not to a frame in it.
    fn leave_frames(&self, window: &str) {
        let mut place = lock(&self.session.place);
        window.clone_into(&mut place.frame);
        place.above.clear();
    }

    /// Returns the frame commands go to once its page is there.
    fn frame(&self) -> Result<String, Failure> {
        let window = self.free_window()?;
        self.wait_loaded(&window)?;
        self.free_window()?;
        let frame = lock(&self.session.place).frame.clone();
        match self.session.state().at(&frame) {
            Some(_) => Ok(frame),
            None => fail("no such window", "the frame is gone"),
        }
    }

    /// Returns how far pages must be.
    fn level(&self) -> Level {
        let strategy = self.session.wishes.strategy.as_deref();
        Level::named(Some(strategy.unwrap_or("normal")))
    }

    /// Waits until a window is where it goes.
    fn wait_loaded(&self, window: &str) -> Result<(), Failure> {
        let level = self.level();
        if level == Level::None {
            return Ok(());
        }
        let frame = lock(&self.session.place).frame.clone();
        let end = self.end(|timeouts| timeouts.load);
        let found = self.session.wait_for(end, |state| {
            let is_there = |id: &str| {
                state.at(id).is_none_or(|at| {
                    let context = &state.contexts[at];
                    let way = context.pending.and_then(|number| context.way(number));
                    let is_far = match level {
                        Level::Complete => context.is_loaded,
                        _ => context.is_read,
                    };
                    way.is_none_or(|way| way.end.is_some()) && is_far
                })
            };
            let is_over = find_question(state, window).is_some();
            (is_over || is_there(window) && is_there(&frame)).then_some(())
        });
        match found {
            Some(()) => Ok(()),
            None => fail("timeout", "Timed out receiving message from renderer"),
        }
    }

    /// Waits for pages after something that may lead elsewhere.
    fn settle(&self) -> Answer {
        let Ok(window) = self.window() else {
            return Ok(Json::Null);
        };
        if self.question(&window).is_none() {
            or_nothing(self.session.atom(&window, "same", Vec::new())).ok();
            self.wait_loaded(&window)?;
        }
        Ok(Json::Null)
    }

    /// Does something that leads to a document and waits for it.
    fn visit(&self, begin: impl FnOnce(&str, Reply)) -> Answer {
        let window = self.window()?;
        let end = self.end(|timeouts| timeouts.load);
        let (sender, receiver) = channel();
        let later = sender.clone();
        let sender = std::sync::Arc::new(sender);
        self.session.interrupt_with(&window, &sender);
        begin(
            &window,
            Box::new(move |answer| {
                let _ = later.send(answer);
            }),
        );
        let answer = wait(&receiver, Some(end));
        self.leave_frames(&window);
        match or_nothing(answer) {
            Ok(_) => Ok(Json::Null),
            Err(failure) if failure.code == "timeout" => {
                let target = self.session.state().window(&window)?.target.clone();
                self.session
                    .wire
                    .tell(&target, "Page.stopLoading", object! {});
                fail("timeout", "Timed out receiving message from renderer")
            }
            Err(failure) if failure.message.starts_with("net::ERR_CERT") => {
                fail("insecure certificate", failure.message)
            }
            Err(failure) if failure.code == "no such frame" => {
                fail("no such window", failure.message)
            }
            Err(failure) => Err(failure),
        }
    }

    /// Goes back or forward.
    fn travel(&self, delta: i64) -> Answer {
        let window = self.free_window()?;
        self.wait_loaded(&window)?;
        let count = |state: &State| state.context(&window).map_or(0, |context| context.moves);
        let before = count(&self.session.state());
        match self.session.traverse(&window, delta) {
            Ok(_) => {}
            Err(failure) if failure.code == "no such history entry" => return Ok(Json::Null),
            Err(failure) => return Err(failure),
        }
        let end = Instant::now() + Duration::from_secs(1);
        self.session.wait_for(end, |state| {
            let is_going = count(state) != before || find_question(state, &window).is_some();
            is_going.then_some(())
        });
        self.leave_frames(&window);
        self.settle()
    }

    /// Answers what the page asks.
    fn answer_question(&self, accepts: bool, text: Option<&str>) -> Answer {
        let window = self.window()?;
        let (sender, receiver) = channel();
        let reply = Box::new(move |answer| {
            let _ = sender.send(answer);
        });
        self.session.answer_prompt(&window, accepts, text, reply);
        wait(&receiver, None)?;
        let end = Instant::now() + Duration::from_secs(1);
        self.session.wait_for(end, |state| {
            find_question(state, &window).is_none().then_some(())
        });
        Ok(Json::Null)
    }

    /// Calls a function of the driver with an element of the path first.
    fn with_element(&self, name: &str, mut more: Vec<Json>) -> Answer {
        let frame = self.frame()?;
        let mut list = vec![element(self.names[0])];
        list.append(&mut more);
        self.session.atom(&frame, name, list)
    }

    /// Finds elements, waiting for them for some time.
    fn find(&self, root: Json, is_many: bool) -> Answer {
        let using = self.text("using")?;
        let value = self.text("value")?;
        let known = [
            "css selector",
            "link text",
            "partial link text",
            "tag name",
            "xpath",
        ];
        if !known.contains(&using) {
            return invalid(format!("invalid locator: {using}"));
        }
        let end = self.end(|timeouts| timeouts.implicit);
        loop {
            let frame = self.frame()?;
            let list = vec![root.clone(), using.into(), value.into(), is_many.into()];
            let found = self.session.atom(&frame, "find", list)?;
            if let Some(first) = found.items().first() {
                return Ok(if is_many { found } else { first.clone() });
            }
            if Instant::now() >= end {
                break;
            }
            std::thread::sleep(PAUSE);
        }
        if is_many {
            return Ok(Json::Array(Vec::new()));
        }
        let kind = if using == "css selector" {
            "css selector"
        } else {
            using
        };
        let shown = object! { "method": kind, "selector": value };
        fail(
            "no such element",
            format!("Unable to locate element: {shown}"),
        )
    }

    /// Runs a program of the client.
    fn execute(&self, is_async: bool) -> Answer {
        let source = self.text("script")?;
        let Json::Array(list) = self.params.get("args") else {
            return invalid("'args' must be a list");
        };
        let frame = self.frame()?;
        let source = match is_async {
            false => format!("async function() {{{source}\n}}"),
            true => {
                let kind = if source.contains("await") {
                    "async "
                } else {
                    ""
                };
                format!(
                    "function(...args) {{ const Own = (async () => {{}})().constructor; \
                     return new Own((resolve, reject) => {{ \
                     const done = ({kind}function() {{{source}\n}})(...args, resolve); \
                     if (typeof done?.then !== 'function') return; \
                     const isKept = value => {is_await} && value === undefined; \
                     done.then(value => isKept(value) || resolve(value), reject); }}); }}",
                    is_await = !kind.is_empty()
                )
            }
        };
        let list = list.iter().map(|item| object! { "plain": item.clone() });
        let sent = object! {
            "functionDeclaration": source,
            "arguments": Json::Array(list.collect()),
            "world": object! { "frameId": frame.clone() },
            "serializationOptions": object! { "serialization": "plain" },
            "awaitPromise": true,
            "userGesture": true,
        };
        let (window, target) = {
            let state = self.session.state();
            let window = state.top_of(&frame).unwrap_or(&frame).to_owned();
            (window, state.context(&frame)?.target.clone())
        };
        let end = self.end(|timeouts| timeouts.script);
        let answer = self
            .session
            .ask_page(&window, &target, "Runtime.callFunctionOn", sent);
        let answer = match or_nothing(wait(&answer, Some(end))) {
            Err(failure) if failure.code == "timeout" => {
                return fail("script timeout", "script timeout");
            }
            Err(failure) if failure.message.contains("context was destroyed") => {
                self.settle()?;
                let why = "aborted by navigation";
                return fail("javascript error", format!("javascript error: {why}"));
            }
            Err(failure) => return Err(failure),
            Ok(answer) => answer,
        };
        let details = answer.get("exceptionDetails");
        if !details.is_null() {
            let message = details.get("message").as_str().unwrap_or("");
            return fail("javascript error", format!("javascript error: {message}"));
        }
        self.settle()?;
        Ok(answer.get("result").get("value").clone())
    }

    /// Clicks on an element.
    fn click(&self) -> Answer {
        let frame = self.frame()?;
        let list = vec![element(self.names[0])];
        let place = or_nothing(self.session.atom(&frame, "clickPoint", list))?;
        if let [x, y] = place.items() {
            let place = (x.as_f64().unwrap_or(0.0), y.as_f64().unwrap_or(0.0));
            self.session.reveal_spot(&frame, place)?;
            crate::input::click(self.session, &frame, place)?;
        }
        self.settle()
    }

    /// Types into an element or gives it files.
    fn send_keys(&self) -> Answer {
        let text = match self.params.get("text") {
            Json::String(text) => text.clone(),
            Json::Null if !self.params.get("value").is_null() => {
                let parts = self.params.get("value").items().iter();
                parts.filter_map(Json::as_str).collect()
            }
            _ => return invalid("'text' must be a string"),
        };
        let frame = self.frame()?;
        let list = vec![
            element(self.names[0]),
            text.clone().into(),
            self.session.wishes.is_strict.into(),
        ];
        let kind = or_nothing(self.session.atom(&frame, "type", list))?;
        match kind.as_str() {
            Some("files") => {
                let files: Vec<&str> = text.split('\n').filter(|path| !path.is_empty()).collect();
                if files.is_empty() {
                    return invalid("no files are given");
                }
                if let Some(lost) = files
                    .iter()
                    .find(|path| !std::path::Path::new(path).exists())
                {
                    return invalid(format!("File not found : {lost}"));
                }
                let files = Json::Array(files.into_iter().map(Json::from).collect());
                let name = Json::from(self.names[0]);
                self.session.give_files(&frame, &name, files, true)?;
            }
            Some("keys") => crate::input::type_text(self.session, &frame, &text)?,
            _ => {}
        }
        self.settle()
    }

    /// Returns the number of the window on the desktop and its size.
    fn bounds(&self, window: &str) -> Result<(Json, Json), Failure> {
        let params = object! { "targetId": window };
        let known = self
            .session
            .wire
            .call("", "Browser.getWindowForTarget", params)?;
        Ok((known.get("windowId").clone(), known.get("bounds").clone()))
    }

    /// Describes the size of the window.
    fn show_rect(&self, window: &str) -> Answer {
        let (_, bounds) = self.bounds(window)?;
        Ok(object! {
            "x": bounds.get("left").clone(),
            "y": bounds.get("top").clone(),
            "width": bounds.get("width").clone(),
            "height": bounds.get("height").clone(),
        })
    }

    /// Changes the size or state of the window.
    fn resize(&self, wanted: Json) -> Answer {
        let window = self.free_window()?;
        let (number, known) = self.bounds(&window)?;
        let send = |bounds: Json| {
            let params = object! { "windowId": number.clone(), "bounds": bounds };
            self.session
                .wire
                .call("", "Browser.setWindowBounds", params)
        };
        if known.get("windowState").as_str() != Some("normal") {
            send(object! { "windowState": "normal" })?;
        }
        if !wanted.members().is_empty() {
            send(wanted)?;
        }
        self.show_rect(&window)
    }

    /// Reads the size and place a client wants for the window.
    fn read_rect(&self) -> Answer {
        let mut bounds = object! {};
        if !matches!(self.params, Json::Object(_)) {
            return invalid("the parameters must be an object");
        }
        for (name, own, least) in [
            ("width", "width", 0.0),
            ("height", "height", 0.0),
            ("x", "left", f64::from(i32::MIN)),
            ("y", "top", f64::from(i32::MIN)),
        ] {
            let value = self.params.get(name);
            if value.is_null() {
                continue;
            }
            match value.as_f64() {
                Some(size) if (least..=f64::from(i32::MAX)).contains(&size) => {
                    bounds.set(own, size.trunc());
                }
                _ => return invalid(format!("'{name}' must be a number in range")),
            }
        }
        Ok(bounds)
    }
    /// Changes an area of what the frame shows to one of the whole page.
    fn place_in_page(&self, mut area: Json) -> Answer {
        let window = self.window()?;
        let target = self.session.state().window(&window)?.target.clone();
        let (left, top) = self.session.frame_offset(&self.frame()?)?;
        let wire = &self.session.wire;
        let sizes = wire.call(&target, "Page.getLayoutMetrics", object! {})?;
        let shown = sizes.get("cssLayoutViewport");
        for (name, start, scrolled) in [("x", left, "pageX"), ("y", top, "pageY")] {
            let place = |from: &Json, name| from.get(name).as_f64().unwrap_or(0.0);
            area.set(name, place(&area, name) + start + place(shown, scrolled));
        }
        Ok(area)
    }

    /// Takes a picture of the page or a part of it.
    fn shoot(&self, clip: Option<Json>) -> Answer {
        let window = self.window()?;
        let target = self.session.state().window(&window)?.target.clone();
        let mut params = object! { "format": "png" };
        if let Some(mut clip) = clip {
            clip.set("scale", 1);
            params.set("clip", clip);
        }
        let shown = self
            .session
            .wire
            .call(&target, "Page.captureScreenshot", params)?;
        Ok(shown.get("data").clone())
    }

    /// Returns the cookies of the page as clients see them.
    fn cookies(&self, frame: &str) -> Result<Vec<Json>, Failure> {
        let target = self.session.state().context(frame)?.target.clone();
        let url = self.session.atom(frame, "url", Vec::new())?;
        let params = object! { "urls": Json::Array(vec![url]) };
        let known = self
            .session
            .wire
            .call(&target, "Network.getCookies", params)?;
        let shown = known.get("cookies").items().iter().map(|cookie| {
            let mut shown = object! {
                "domain": cookie.get("domain").clone(),
                "httpOnly": cookie.get("httpOnly").clone(),
                "name": cookie.get("name").clone(),
                "path": cookie.get("path").clone(),
                "sameSite": cookie.get("sameSite").as_str().unwrap_or("Lax"),
                "secure": cookie.get("secure").clone(),
                "value": cookie.get("value").clone(),
            };
            if let Some(end) = cookie.get("expires").as_f64().filter(|end| *end >= 0.0) {
                shown.set("expiry", end.floor());
            }
            shown
        });
        Ok(shown.collect())
    }

    /// Adds a cookie.
    fn add_cookie(&self) -> Answer {
        let given = self.params.get("cookie");
        if !matches!(given, Json::Object(_)) {
            return invalid("missing 'cookie'");
        }
        let has = |name: &str| given.members().iter().any(|(known, _)| known == name);
        for name in ["name", "value"] {
            if given.get(name).as_str().is_none() {
                return invalid(format!("missing '{name}'"));
            }
        }
        for name in ["domain", "path"] {
            if has(name) && given.get(name).as_str().is_none() {
                return invalid(format!("invalid '{name}'"));
            }
        }
        for name in ["secure", "httpOnly"] {
            if has(name) && given.get(name).as_bool().is_none() {
                return invalid(format!("invalid '{name}'"));
            }
        }
        let same_site = given.get("sameSite").as_str();
        if has("sameSite") && !matches!(same_site, Some("Strict" | "Lax" | "None")) {
            return invalid("invalid 'sameSite'");
        }
        let expiry = given.get("expiry").as_f64();
        let is_time = |time: f64| time.fract() == 0.0 && (0.0..=MOST).contains(&time);
        if has("expiry") && !expiry.is_some_and(is_time) {
            return invalid("invalid 'expiry'");
        }
        let frame = self.frame()?;
        let url = self.session.atom(&frame, "url", Vec::new())?;
        let address = url.as_str().and_then(|url| Url::parse(url, None));
        let Some(address) = address.filter(|url| matches!(url.scheme(), "http" | "https" | "ftp"))
        else {
            return fail("invalid cookie domain", "the page cannot have cookies");
        };
        let mut sent = object! { "url": url };
        for name in [
            "name", "value", "domain", "path", "secure", "httpOnly", "sameSite",
        ] {
            if has(name) {
                sent.set(name, given.get(name).clone());
            }
        }
        if let Some(domain) = given.get("domain").as_str().filter(|text| !text.is_empty()) {
            let domain = domain.trim_start_matches('.');
            let host = address.hostname();
            if host != domain && !host.ends_with(&format!(".{domain}")) {
                return fail("invalid cookie domain", "invalid cookie domain");
            }
            if host.parse::<std::net::Ipv4Addr>().is_err() {
                sent.set("domain", format!(".{domain}"));
            }
        }
        if let Some(expiry) = expiry {
            sent.set("expires", expiry);
        }
        let target = self.session.state().context(&frame)?.target.clone();
        let done = self.session.wire.call(&target, "Network.setCookie", sent);
        match done {
            Ok(answer) if answer.get("success").as_bool() != Some(false) => Ok(Json::Null),
            Ok(_) => fail("unable to set cookie", "unable to set cookie"),
            Err(failure) => fail("unable to set cookie", failure.message),
        }
    }

    /// Deletes one or all cookies of the page.
    fn delete_cookies(&self, name: Option<&str>) -> Answer {
        let frame = self.frame()?;
        let target = self.session.state().context(&frame)?.target.clone();
        for cookie in self.cookies(&frame)? {
            if name.is_some_and(|name| cookie.get("name").as_str() != Some(name)) {
                continue;
            }
            let mut params = object! {};
            for part in ["name", "domain", "path"] {
                params.set(part, cookie.get(part).clone());
            }
            self.session
                .wire
                .call(&target, "Network.deleteCookies", params)?;
        }
        Ok(Json::Null)
    }

    /// Changes what the page may do.
    fn set_permission(&self) -> Answer {
        if schema::verify("classic.setPermission", self.params).is_err() {
            return invalid("invalid permission parameters");
        }
        let frame = self.frame()?;
        let origin = self.session.atom(&frame, "url", Vec::new())?;
        let params = object! {
            "origin": origin,
            "permission": self.params.get("descriptor").clone(),
            "setting": self.params.get("state").clone(),
        };
        match self.session.wire.call("", "Browser.setPermission", params) {
            Ok(_) => Ok(Json::Null),
            Err(failure) => invalid(failure.message),
        }
    }

    /// Goes to another window or frame.
    fn switch_frame(&self) -> Answer {
        let id = self.params.get("id");
        let has = |name: &str| self.params.members().iter().any(|(known, _)| known == name);
        if !has("id") {
            return invalid("missing 'id'");
        }
        match id {
            Json::Null => {
                let window = self.free_window()?;
                self.leave_frames(&window);
                return Ok(Json::Null);
            }
            Json::Object(_) if id.get(ELEMENT).as_str().is_some() => {}
            id => {
                let is_number = |number: f64| {
                    number.fract() == 0.0 && (0.0..f64::from(u16::MAX) + 1.0).contains(&number)
                };
                if !id.as_f64().is_some_and(is_number) {
                    return invalid("'id' must be a number or an element");
                }
            }
        }
        let frame = self.frame()?;
        let found = self.session.atom(&frame, "frame", vec![id.clone()])?;
        let inner = found.members().first().and_then(|(_, name)| name.as_str());
        let Some(inner) = inner.filter(|inner| self.session.state().at(inner).is_some()) else {
            return fail("no such frame", "no such frame");
        };
        let mut place = lock(&self.session.place);
        place.above.push(frame);
        inner.clone_into(&mut place.frame);
        Ok(Json::Null)
    }

    /// Returns the shadow root of an element, open or not.
    fn shadow(&self) -> Answer {
        let frame = self.frame()?;
        let name = self.names[0];
        self.session.atom(&frame, "tag", vec![element(name)])?;
        let target = self.session.state().context(&frame)?.target.clone();
        let (start, number) = name.rsplit_once('.').unwrap_or((name, "0"));
        let params = object! { "backendNodeId": number.parse::<u32>().unwrap_or(0) };
        let shown = self
            .session
            .wire
            .call(&target, "DOM.describeNode", params)?;
        let mut roots = shown.get("node").get("shadowRoots").items().iter();
        let root = roots.find(|root| root.get("shadowRootType").as_str() != Some("user-agent"));
        match root.and_then(|root| root.get("backendNodeId").as_i64()) {
            Some(number) => Ok(Json::Object(vec![(
                SHADOW.to_owned(),
                format!("{start}.{number}").into(),
            )])),
            None => fail("no such shadow root", "no such shadow root"),
        }
    }

    /// Closes the window. Returns the names of those that are left.
    fn close_window(&self) -> Answer {
        let window = self.free_window()?;
        self.session.close(&window, false)?;
        let state = self.session.state();
        let left = state.windows().map(|window| Json::from(window.id.clone()));
        let left: Vec<Json> = left.collect();
        drop(state);
        if left.is_empty() {
            self.session.end();
        }
        Ok(Json::Array(left))
    }

    /// Prints the page.
    fn print(&self) -> Answer {
        schema::verify("classic.print", self.params)?;
        let window = self.free_window()?;
        self.wait_loaded(&window)?;
        let sent = print_params(self.params)?;
        let target = self.session.state().window(&window)?.target.clone();
        let shown = self.session.wire.call(&target, "Page.printToPDF", sent);
        match shown {
            Ok(shown) => Ok(shown.get("data").clone()),
            Err(failure) if failure.message.contains("invalid print parameters") => {
                invalid(failure.message)
            }
            Err(failure) => Err(failure),
        }
    }

    /// Pretends another network, or the real one.
    fn set_network(&self, given: Json) -> Answer {
        let window = self.window()?;
        let target = self.session.state().window(&window)?.target.clone();
        let read = |name: &str, missing: f64| given.get(name).as_f64().unwrap_or(missing);
        let sent = object! {
            "offline": given.get("offline").as_bool() == Some(true),
            "latency": read("latency", 0.0),
            "downloadThroughput": read("download_throughput", -1.0),
            "uploadThroughput": read("upload_throughput", -1.0),
        };
        self.session
            .wire
            .call(&target, "Network.emulateNetworkConditions", sent)?;
        lock(&self.session.place).network = given;
        Ok(Json::Null)
    }

    /// Runs the command.
    fn run(&self, name: &str) -> Answer {
        let session = self.session;
        match name {
            "quit" => {
                session.end();
                Ok(Json::Null)
            }
            "nothing" => Ok(Json::Null),
            "getCapabilities" => Ok(session.wishes.show(&session.browser.user_agent())),
            "getTimeouts" => Ok(lock(&session.place).timeouts.show()),
            "setTimeouts" => {
                lock(&session.place).timeouts.update(self.params)?;
                Ok(Json::Null)
            }
            "go" => {
                let url = self.text("url")?.to_owned();
                self.free_window()?;
                if Url::parse(&url, None).is_none() {
                    return invalid(format!("invalid URL: {url}"));
                }
                let level = self.level();
                self.visit(|window, reply| session.navigate(window, &url, level, reply))
            }
            "refresh" => {
                self.free_window()?;
                let level = self.level();
                self.visit(|window, reply| session.reload(window, false, level, reply))
            }
            "back" => self.travel(-1),
            "forward" => self.travel(1),
            "getUrl" | "getTitle" => {
                let window = self.free_window()?;
                self.wait_loaded(&window)?;
                let name = if name == "getUrl" { "url" } else { "title" };
                session.atom(&window, name, Vec::new())
            }
            "getWindow" => self.window().map(Json::from),
            "closeWindow" => self.close_window(),
            "switchWindow" => {
                let wanted = self.text("handle")?;
                if session.state().window(wanted).is_err() {
                    return fail("no such window", "no such window");
                }
                let mut place = lock(&session.place);
                wanted.clone_into(&mut place.window);
                wanted.clone_into(&mut place.frame);
                place.above.clear();
                Ok(Json::Null)
            }
            "getWindows" => {
                let state = session.state();
                let windows = state.windows().map(|window| Json::from(window.id.clone()));
                Ok(Json::Array(windows.collect()))
            }
            "newWindow" => {
                let hint = self.params.get("type");
                if !hint.is_null() && hint.as_str().is_none() {
                    return invalid("'type' must be a string");
                }
                self.free_window()?;
                let is_window = hint.as_str() == Some("window");
                let id = session.open(is_window, crate::state::DEFAULT_USER, false)?;
                let kind = if is_window { "window" } else { "tab" };
                Ok(object! { "handle": id, "type": kind })
            }
            "switchFrame" => self.switch_frame(),
            "leaveFrame" => {
                self.free_window()?;
                let mut place = lock(&session.place);
                if let Some(parent) = place.above.pop() {
                    place.frame = parent;
                }
                Ok(Json::Null)
            }
            "getRect" => self.show_rect(&self.free_window()?),
            "setRect" => {
                let bounds = self.read_rect()?;
                self.resize(bounds)
            }
            "maximized" | "minimized" | "fullscreen" => {
                let shown = self.resize(object! { "windowState": name })?;
                if name == "fullscreen" {
                    let window = self.window()?;
                    let target = self.session.state().window(&window)?.target.clone();
                    let source = "document.documentElement.requestFullscreen?.()";
                    let params = object! { "expression": source, "userGesture": true };
                    self.session
                        .wire
                        .call(&target, "Runtime.evaluate", params)?;
                }
                Ok(shown)
            }
            "getActive" => session.atom(&self.frame()?, "active", Vec::new()),
            "find" => self.find(Json::Null, false),
            "findAll" => self.find(Json::Null, true),
            "findIn" => self.find(element(self.names[0]), false),
            "findAllIn" => self.find(element(self.names[0]), true),
            "findInShadow" | "findAllInShadow" => {
                let root = Json::Object(vec![(SHADOW.to_owned(), self.names[0].into())]);
                self.find(root, name == "findAllInShadow")
            }
            "getShadow" => self.shadow(),
            "isSelected" | "isDisplayed" | "isEnabled" | "text" | "tag" | "rect" | "role"
            | "label" => self.with_element(name, Vec::new()),
            "attribute" | "property" | "css" => self.with_element(name, vec![self.names[1].into()]),
            "click" => self.click(),
            "clear" => {
                let frame = self.frame()?;
                let list = vec![element(self.names[0])];
                or_nothing(session.atom(&frame, "clear", list))
            }
            "sendKeys" => self.send_keys(),
            "shootElement" => {
                let clip = self.with_element("picture", Vec::new())?;
                self.shoot(Some(self.place_in_page(clip)?))
            }
            "shoot" => {
                let window = self.free_window()?;
                self.wait_loaded(&window)?;
                self.shoot(None)
            }
            "getSource" => session.atom(&self.frame()?, "source", Vec::new()),
            "execute" => self.execute(false),
            "executeAsync" => self.execute(true),
            "getCookies" => Ok(Json::Array(self.cookies(&self.frame()?)?)),
            "getCookie" => {
                let all = self.cookies(&self.frame()?)?;
                let mut all = all.into_iter();
                let found = all.find(|cookie| cookie.get("name").as_str() == Some(self.names[0]));
                found.map_or_else(|| fail("no such cookie", "no such cookie"), Ok)
            }
            "addCookie" => self.add_cookie(),
            "deleteCookies" => self.delete_cookies(None),
            "deleteCookie" => self.delete_cookies(Some(self.names[0])),
            "act" => {
                schema::verify("classic.performActions", self.params)?;
                let frame = self.frame()?;
                crate::input::perform(session, &frame, self.params.get("actions"), true)?;
                self.settle()
            }
            "release" => {
                let frame = self.frame()?;
                crate::input::release(session, &frame)?;
                Ok(Json::Null)
            }
            "accept" | "dismiss" => {
                let window = self.window()?;
                let text = {
                    let state = session.state();
                    let inside = state.inside(&window).into_iter();
                    let mut asked =
                        inside.filter_map(|id| state.context(&id).ok()?.question().cloned());
                    asked.next().and_then(|prompt| prompt.answer)
                };
                self.answer_question(name == "accept", text.as_deref())?;
                self.settle()
            }
            "getAlert" => match self.question(&self.window()?) {
                Some((_, message)) => Ok(message.into()),
                None => fail("no such alert", "no such alert"),
            },
            "setAlert" => {
                let text = self.text("text")?.to_owned();
                let window = self.window()?;
                let mut state = session.state();
                for id in state.inside(&window) {
                    let Some(at) = state.at(&id) else { continue };
                    let Some(prompt) = &mut state.contexts[at].prompt else {
                        continue;
                    };
                    return match prompt.kind.as_str() {
                        "prompt" => {
                            prompt.answer = Some(text);
                            Ok(Json::Null)
                        }
                        "alert" | "confirm" => fail(
                            "element not interactable",
                            "User dialog does not have a text box input field.",
                        ),
                        _ => fail("unsupported operation", "the dialog takes no text"),
                    };
                }
                fail("no such alert", "no such alert")
            }
            "print" => self.print(),
            "setPermission" => self.set_permission(),
            "sendCommand" => {
                let method = self.text("cmd")?;
                let window = self.window()?;
                let target = session.state().window(&window)?.target.clone();
                let sent = match self.params.get("params") {
                    Json::Object(_) => self.params.get("params").clone(),
                    _ => return invalid("params not passed"),
                };
                session.wire.call(&target, method, sent)
            }
            "getNetwork" => match lock(&session.place).network.clone() {
                Json::Null => fail(
                    "unknown error",
                    "network conditions must be set before it can be retrieved",
                ),
                given => Ok(given),
            },
            "setNetwork" => {
                let mut given = self.params.get("network_conditions").clone();
                if !matches!(given, Json::Object(_)) {
                    return invalid("invalid 'network_conditions'");
                }
                let both = given.get("throughput").clone();
                for name in ["download_throughput", "upload_throughput"] {
                    if given.get(name).is_null() && !both.is_null() {
                        given.set(name, both.clone());
                    }
                }
                if given.get("offline").is_null() {
                    given.set("offline", false);
                }
                self.set_network(given)
            }
            "deleteNetwork" => self.set_network(Json::Null),
            "getLogTypes" => Ok(Json::Array(vec!["browser".into(), "driver".into()])),
            "getLog" => {
                self.text("type")?;
                Ok(Json::Array(Vec::new()))
            }
            name if name.contains("FedCm") => {
                let window = self.window()?;
                crate::authenticators::run_accounts(session, &window, name, self.params)
            }
            name => {
                let window = self.window()?;
                let target = session.state().context(&window)?.target.clone();
                crate::authenticators::run(session, &target, name, &self.names, self.params)
            }
        }
    }
}

/// Returns the kind and text of the question a page in a window asks.
fn find_question(state: &State, window: &str) -> Option<(String, String)> {
    let inside = state.inside(window).into_iter();
    let mut asked = inside.filter_map(|id| state.context(&id).ok()?.question());
    asked
        .next()
        .map(|prompt| (prompt.kind.clone(), prompt.message.clone()))
}

impl Session {
    /// Calls a function of the driver's own programs in a frame and returns
    /// what it returns. A question of the page ends that with a failure.
    ///
    /// # Errors
    ///
    /// Fails as the function does.
    pub fn atom(&self, frame: &str, name: &str, list: Vec<Json>) -> Answer {
        let (window, target) = {
            let state = self.state();
            let window = state.top_of(frame).unwrap_or(frame).to_owned();
            (window, state.context(frame)?.target.clone())
        };
        let list = list
            .into_iter()
            .map(|item| match item.get("type").as_str() {
                Some(_) if !item.get("sharedId").is_null() => object! { "local": item },
                _ => object! { "plain": item },
            });
        let params = object! {
            "functionDeclaration": format!("(...list) => driver.{name}(...list)"),
            "arguments": Json::Array(list.collect()),
            "world": own_world(frame),
            "serializationOptions": object! { "serialization": "plain" },
        };
        let answer = self.ask_page(&window, &target, "Runtime.callFunctionOn", params);
        values::read_atom(wait(&answer, None))
    }
}
