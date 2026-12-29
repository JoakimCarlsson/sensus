//! The commands of WebDriver BiDi.

use crate::capabilities::proxy_flags;
use crate::config::{Whom, commands};
use crate::failure::{Answer, Failure, fail, invalid};
use crate::network::{show_cookie, to_text};
use crate::schema;
use crate::session::{OWN_WORLD, PATIENCE, Session};
use crate::state::navigation::{Level, Reply};
use crate::state::{DEFAULT_USER, Preload};
use crate::values;
use json::{Json, object};
use std::sync::{Arc, Mutex};
use url::Url;
use web::shared::lock;

/// The longest side of a window.
const MOST_SIDE: f64 = 10_000_000.0;
/// The most levels of nodes that are shown if a client wants all.
const ALL_LEVELS: u32 = 1000;
/// How many centimeters an inch has.
const INCH: f64 = 2.54;

/// The settings clients change for windows: the command, the member of its
/// parameters, the name of the setting and whether it can be for all windows.
const SETTINGS: &[(&str, &str, &str, bool)] = &[
    ("emulation.setLocaleOverride", "locale", "locale", false),
    (
        "emulation.setMediaFeaturesOverride",
        "features",
        "mediaFeatures",
        true,
    ),
    (
        "emulation.setNetworkConditions",
        "networkConditions",
        "networkConditions",
        true,
    ),
    (
        "emulation.setScreenOrientationOverride",
        "screenOrientation",
        "screenOrientation",
        false,
    ),
    (
        "emulation.setScreenSettingsOverride",
        "screenArea",
        "screenArea",
        false,
    ),
    (
        "emulation.setScriptingEnabled",
        "enabled",
        "scriptingEnabled",
        false,
    ),
    (
        "emulation.setScrollbarTypeOverride",
        "scrollbarType",
        "scrollbarType",
        true,
    ),
    (
        "emulation.setTimezoneOverride",
        "timezone",
        "timezone",
        false,
    ),
    (
        "emulation.setTouchOverride",
        "maxTouchPoints",
        "maxTouchPoints",
        true,
    ),
    (
        "emulation.setUserAgentOverride",
        "userAgent",
        "userAgent",
        true,
    ),
    (
        "emulation.setViewportMetaOverride",
        "viewportMeta",
        "viewportMeta",
        true,
    ),
    (
        "userAgentClientHints.setClientHintsOverride",
        "clientHints",
        "clientHints",
        true,
    ),
];

/// The media features that can be pretended.
const FEATURES: &[&str] = &[
    "color-gamut",
    "forced-colors",
    "prefers-color-scheme",
    "prefers-contrast",
    "prefers-reduced-data",
    "prefers-reduced-motion",
    "prefers-reduced-transparency",
];

/// Returns the texts of a list.
fn texts(list: &Json) -> Vec<String> {
    let items = list.items().iter();
    items
        .filter_map(|item| item.as_str().map(str::to_owned))
        .collect()
}

/// Returns how values are copied for a client.
pub fn copy_options(params: &Json) -> Json {
    let given = params.get("serializationOptions");
    let has = |name: &str| given.members().iter().any(|(known, _)| known == name);
    let nodes = match given.get("maxDomDepth").as_f64() {
        Some(depth) => depth,
        None if has("maxDomDepth") => f64::from(ALL_LEVELS),
        None => 0.0,
    };
    object! {
        "serialization": "deep",
        "isReleased": params.get("resultOwnership").as_str() != Some("root"),
        "maxDepth": given.get("maxObjectDepth").clone(),
        "additionalParameters": object! {
            "maxNodeDepth": nodes,
            "includeShadowTree": given.get("includeShadowTree").as_str().unwrap_or("none"),
        },
    }
}

/// Reports whether a text can name a language: that, a script, a region,
/// variants, extensions and private parts.
fn is_locale(text: &str) -> bool {
    let is_word = |part: &str| part.bytes().all(|byte| byte.is_ascii_alphabetic());
    let is_number = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    let mut parts = text.split('-').peekable();
    let is_language = parts
        .next()
        .is_some_and(|part| matches!(part.len(), 2 | 3 | 5..=8) && is_word(part));
    if !is_language
        || !text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        return false;
    }
    parts.next_if(|part| part.len() == 4 && is_word(part));
    parts.next_if(|part| part.len() == 2 && is_word(part) || part.len() == 3 && is_number(part));
    let is_variant =
        |part: &&str| matches!(part.len(), 5..=8) || part.len() == 4 && is_number(&part[..1]);
    let mut known = Vec::new();
    while let Some(part) = parts.next_if(is_variant) {
        let part = part.to_ascii_lowercase();
        if known.contains(&part) {
            return false;
        }
        known.push(part);
    }
    while let Some(start) = parts.next() {
        let is_private = start.eq_ignore_ascii_case("x");
        let least = if is_private { 1 } else { 2 };
        let mut count = 0;
        while parts
            .next_if(|part| (least..=8).contains(&part.len()))
            .is_some()
        {
            count += 1;
        }
        if start.len() != 1 || count == 0 {
            return false;
        }
    }
    true
}
/// Reports whether a text is just a host, with a port or without.
fn is_server(text: &str) -> bool {
    let is_bare = text.starts_with('[') || text.matches(':').count() < 2;
    is_bare
        && !text.contains(['/', '#', '?', '@'])
        && Url::parse(&format!("ws://{text}"), None).is_some()
}

/// Reports whether a text is a difference to world time.
fn is_offset(text: &str) -> bool {
    let Some(rest) = text.strip_prefix(['+', '-']) else {
        return false;
    };
    let (hours, minutes) = rest.split_once(':').unwrap_or((rest, "00"));
    let is_below = |part: &str, end: u32| {
        part.len() == 2 && part.parse::<u32>().is_ok_and(|number| number < end)
    };
    is_below(hours, 24) && is_below(minutes, 60)
}

/// Checks pages to print.
///
/// # Errors
///
/// Fails when they make no sense.
pub fn check_ranges(ranges: &Json) -> Result<String, Failure> {
    let read = |text: &str| match text.trim() {
        text if !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()) => {
            Ok(text.parse::<f64>().unwrap_or(f64::MAX))
        }
        text => invalid(format!("Invalid integer: {text}")),
    };
    let mut shown = Vec::new();
    for range in ranges.items() {
        let text = match range {
            Json::String(text) => text.clone(),
            range => range.to_string(),
        };
        match text.split('-').collect::<Vec<_>>()[..] {
            [page] => {
                read(page)?;
            }
            [from, to] => {
                let from = if from.is_empty() { 1.0 } else { read(from)? };
                let to = if to.is_empty() { f64::MAX } else { read(to)? };
                if from > to {
                    return invalid(format!("Invalid page range: {text}"));
                }
            }
            _ => return invalid(format!("Invalid page range: {text}")),
        }
        shown.push(text);
    }
    Ok(shown.join(","))
}

/// Returns the parameters to print a page, whose sizes are in centimeters.
///
/// # Errors
///
/// Fails when the pages make no sense.
pub fn print_params(params: &Json) -> Result<Json, Failure> {
    let mut sent = object! {};
    for (of, name, own) in [
        ("margin", "bottom", "marginBottom"),
        ("margin", "left", "marginLeft"),
        ("margin", "right", "marginRight"),
        ("margin", "top", "marginTop"),
        ("page", "height", "paperHeight"),
        ("page", "width", "paperWidth"),
    ] {
        if let Some(size) = params.get(of).get(name).as_f64() {
            sent.set(own, size / INCH);
        }
    }
    for (name, own) in [("background", "printBackground"), ("scale", "scale")] {
        if !params.get(name).is_null() {
            sent.set(own, params.get(name).clone());
        }
    }
    if let Some(held) = params.get("orientation").as_str() {
        sent.set("landscape", held == "landscape");
    }
    if let Some(shrinks) = params.get("shrinkToFit").as_bool() {
        sent.set("preferCSSPageSize", !shrinks);
    }
    let ranges = check_ranges(params.get("pageRanges"))?;
    if !ranges.is_empty() {
        sent.set("pageRanges", ranges);
    }
    Ok(sent)
}

/// Returns the part two rectangles share.
fn share(one: &Json, other: &Json) -> (f64, f64, f64, f64) {
    let read = |rect: &Json, start: &str, size: &str| {
        let start = rect.get(start).as_f64().unwrap_or(0.0);
        let end = start + rect.get(size).as_f64().unwrap_or(0.0);
        (start.min(end), start.max(end))
    };
    let along = |start: &str, size: &str| {
        let (one, other) = (read(one, start, size), read(other, start, size));
        let from = one.0.max(other.0);
        (from, (one.1.min(other.1) - from).max(0.0))
    };
    let ((x, width), (y, height)) = (along("x", "width"), along("y", "height"));
    (x, y, width, height)
}

/// Reports whether a cookie is one a filter is about.
fn is_match(cookie: &Json, filter: &Json) -> bool {
    filter
        .members()
        .iter()
        .all(|(name, wanted)| match name.as_str() {
            "value" => to_text(cookie.get("value")) == to_text(wanted),
            "domain" | "name" | "path" | "size" | "httpOnly" | "secure" | "sameSite" | "expiry" => {
                cookie.get(name) == wanted
            }
            _ => true,
        })
}

impl Session {
    /// Runs a command that waits for pages on a thread of its own.
    fn apart(&self, reply: Reply, work: impl FnOnce(&Session) -> Answer + Send + 'static) {
        let Some(own) = self.own() else { return };
        let thread = std::thread::Builder::new().name("command".to_owned());
        let _ = thread.spawn(move || reply(work(&own)));
    }

    /// Sends several commands and replies once all are answered.
    fn tell_all(&self, all: Vec<(String, &'static str, Json)>, reply: Reply) {
        if all.is_empty() {
            return reply(Ok(object! {}));
        }
        let left = Arc::new(Mutex::new((all.len(), None, Some(reply))));
        for (target, method, params) in all {
            let left = Arc::clone(&left);
            self.wire.send(&target, method, params, move |answer| {
                let mut left = lock(&left);
                left.0 -= 1;
                if let Err(failure) = answer {
                    left.1 = Some(failure);
                }
                if left.0 == 0
                    && let Some(reply) = left.2.take()
                {
                    reply(left.1.take().map_or_else(|| Ok(object! {}), Err));
                }
            });
        }
    }

    /// Runs a command of a client.
    pub fn run(&self, outlet: u32, method: &str, params: &Json, channel: &Json, reply: Reply) {
        if !schema::has(method) {
            return reply(fail(
                "unknown command",
                format!("Unknown command '{method}'."),
            ));
        }
        if let Err(failure) = schema::verify(method, params) {
            return reply(Err(failure));
        }
        let (module, _) = method.split_once('.').unwrap_or_default();
        match module {
            "session" => reply(self.run_session(outlet, method, params, channel)),
            "browser" => self.run_browser(method, params, reply),
            "browsingContext" => self.run_context(method, params, reply),
            "script" => self.run_script(method, params, reply),
            "network" => self.run_network(method, params, reply),
            "emulation" | "userAgentClientHints" => self.emulate(method, params, reply),
            "storage" => self.run_storage(method, params, reply),
            "input" => self.run_input(method, params, reply),
            "permissions" => {
                let mut sent = object! {
                    "origin": params.get("origin").clone(),
                    "permission": params.get("descriptor").clone(),
                    "setting": params.get("state").clone(),
                };
                let user = params.get("goog:userContext").as_str();
                let user = user.or(params.get("userContext").as_str());
                if let Some(user) = user.filter(|user| *user != DEFAULT_USER) {
                    sent.set("browserContextId", user);
                }
                if let Some(own) = params.get("embeddedOrigin").as_str() {
                    sent.set("embeddedOrigin", own);
                }
                self.wire
                    .send("", "Browser.setPermission", sent, move |answer| {
                        reply(match answer {
                            Ok(_) => Ok(object! {}),
                            Err(failure) => invalid(failure.message),
                        });
                    });
            }
            "webExtension" => self.run_extension(method, params, reply),
            "bluetooth" => {
                let context = params.get("context").as_str().unwrap_or("");
                let mut state = self.state();
                let Some(at) = state.at(context) else {
                    drop(state);
                    return reply(fail(
                        "no such frame",
                        format!("Context {context} not found"),
                    ));
                };
                let has_adapter = &mut state.contexts[at].has_adapter;
                match method {
                    "bluetooth.simulateAdapter" => *has_adapter = true,
                    "bluetooth.disableSimulation" => *has_adapter = false,
                    _ if !*has_adapter => {
                        drop(state);
                        return reply(fail("unknown error", "Bluetooth is not simulated"));
                    }
                    _ => {}
                }
                drop(state);
                reply(Ok(object! {}));
            }
            _ => self.run_bridge(method, params, reply),
        }
    }

    /// Runs a command that leads to the protocol of the browser.
    fn run_bridge(&self, method: &str, params: &Json, reply: Reply) {
        match method {
            "goog:cdp.getSession" => {
                let state = self.state();
                let context = state.context(params.get("context").as_str().unwrap_or(""));
                reply(context.map(|context| object! { "session": context.target.clone() }));
            }
            "goog:cdp.resolveRealm" => {
                let state = self.state();
                let wanted = params.get("realm").as_str().unwrap_or("");
                reply(match state.realms.iter().find(|realm| realm.id == wanted) {
                    Some(realm) => Ok(object! { "executionContextId": realm.number }),
                    None => fail("no such frame", format!("Realm {wanted} not found")),
                });
            }
            _ => {
                let session = params.get("session").clone();
                let target = session.as_str().unwrap_or("").to_owned();
                let name = params.get("method").as_str().unwrap_or("");
                let sent = match params.get("params") {
                    Json::Null => object! {},
                    sent => sent.clone(),
                };
                self.wire.send(&target, name, sent, move |answer| {
                    reply(answer.map(|result| {
                        let mut shown = object! { "result": result };
                        if !session.is_null() {
                            shown.set("session", session);
                        }
                        shown
                    }));
                });
            }
        }
    }

    /// Runs a command of the `session` module.
    fn run_session(&self, outlet: u32, method: &str, params: &Json, channel: &Json) -> Answer {
        match method {
            "session.status" => Ok(object! { "ready": false, "message": "already connected" }),
            "session.new" => fail("session not created", "Session has been already created."),
            "session.subscribe" => {
                let answer = self.state().subscribe(outlet, params, channel);
                self.update_holds();
                answer
            }
            "session.unsubscribe" => {
                let answer = self.state().unsubscribe(outlet, params);
                self.update_holds();
                answer
            }
            _ => Ok(object! {}),
        }
    }

    /// Lets the browser hold requests as clients want now.
    fn update_holds(&self) {
        self.state().update_holds(&self.wire);
    }

    /// Runs a command of the `browser` module.
    fn run_browser(&self, method: &str, params: &Json, reply: Reply) {
        match method {
            "browser.close" => {
                reply(Ok(object! {}));
                let Some(own) = self.own() else { return };
                std::thread::spawn(move || own.close_browser());
            }
            "browser.createUserContext" => {
                let params = params.clone();
                self.apart(reply, move |own| own.add_user(&params));
            }
            "browser.getUserContexts" => {
                let state = self.state();
                let users = std::iter::once(DEFAULT_USER.to_owned()).chain(state.users.clone());
                let users = users.map(|user| object! { "userContext": user });
                reply(Ok(object! { "userContexts": Json::Array(users.collect()) }));
            }
            "browser.removeUserContext" => {
                let user = params.get("userContext").as_str().unwrap_or("").to_owned();
                if user == DEFAULT_USER {
                    return reply(invalid("`default` user context cannot be removed"));
                }
                self.apart(reply, move |own| {
                    own.state().check_users(std::slice::from_ref(&user))?;
                    let params = object! { "browserContextId": user.clone() };
                    own.wire.call("", "Target.disposeBrowserContext", params)?;
                    own.state().users.retain(|known| *known != user);
                    Ok(object! {})
                });
            }
            "browser.getClientWindows" => self.apart(reply, |own| {
                let windows: Vec<String> = {
                    let state = own.state();
                    state.windows().map(|window| window.id.clone()).collect()
                };
                let mut shown: Vec<Json> = Vec::new();
                for id in windows {
                    let params = object! { "targetId": id };
                    let known = own.wire.call("", "Browser.getWindowForTarget", params)?;
                    let number = known.get("windowId").as_i64().unwrap_or(0);
                    let window = show_window(number, known.get("bounds"));
                    if !shown.contains(&window) {
                        shown.push(window);
                    }
                }
                Ok(object! { "clientWindows": Json::Array(shown) })
            }),
            "browser.setClientWindowState" => {
                let params = params.clone();
                self.apart(reply, move |own| own.set_window(&params));
            }
            _ => {
                let params = params.clone();
                self.apart(reply, move |own| own.set_downloads(&params));
            }
        }
    }

    /// Changes the state and size of a window of the desktop.
    fn set_window(&self, params: &Json) -> Answer {
        let given = params.get("clientWindow").as_str().unwrap_or("");
        let Ok(number) = given.parse::<i64>() else {
            return fail("no such client window", "no such client window");
        };
        let wanted = params.get("state").as_str().unwrap_or("normal");
        let mut bounds = object! {};
        if wanted == "normal" {
            for (name, own) in [
                ("width", "width"),
                ("height", "height"),
                ("x", "left"),
                ("y", "top"),
            ] {
                if !params.get(name).is_null() {
                    bounds.set(own, params.get(name).clone());
                }
            }
        }
        let look = || {
            let params = object! { "windowId": number };
            let known = self.wire.call("", "Browser.getWindowBounds", params);
            known.or_else(|_| fail("no such client window", "no such client window"))
        };
        let send = |bounds: Json| {
            let params = object! { "windowId": number, "bounds": bounds };
            self.wire.call("", "Browser.setWindowBounds", params)
        };
        let known = look()?;
        let known = known.get("bounds").get("windowState");
        if known.as_str() != Some("normal") && known.as_str() != Some(wanted) {
            send(object! { "windowState": "normal" })?;
        }
        send(object! { "windowState": wanted })?;
        if !bounds.members().is_empty() {
            send(bounds)?;
        }
        Ok(show_window(number, look()?.get("bounds")))
    }

    /// Adds a user context.
    fn add_user(&self, params: &Json) -> Answer {
        let is_insecure = params.get("acceptInsecureCerts").as_bool();
        if is_insecure == Some(false) && self.wishes.is_insecure {
            let why = "Cannot set user context's \"acceptInsecureCerts\" to false, when a \
                       capability \"acceptInsecureCerts\" is set to true";
            return fail("unknown error", why);
        }
        let proxy = params.get("proxy");
        let mut sent = object! {};
        match proxy.get("proxyType").as_str() {
            Some("pac") => {
                let why = "PAC proxy configuration is not supported per user context";
                return fail("unsupported operation", why);
            }
            Some("manual") => {
                for name in ["httpProxy", "sslProxy", "socksProxy"] {
                    let server = proxy.get(name).as_str();
                    if server.is_some_and(|server| !is_server(server)) {
                        return invalid(format!("Invalid '{name}'"));
                    }
                }
                let version = proxy.get("socksVersion");
                if version.is_null() != proxy.get("socksProxy").is_null() {
                    return invalid("'socksVersion' and 'socksProxy' belong together");
                }
                for flag in proxy_flags(proxy) {
                    match flag.split_once('=') {
                        Some(("--proxy-server", servers)) => sent.set("proxyServer", servers),
                        Some((_, hosts)) => sent.set("proxyBypassList", hosts),
                        None => {}
                    }
                }
            }
            _ => {
                if let Some(server) = params.get("goog:proxyServer").as_str() {
                    sent.set("proxyServer", server);
                }
                let hosts = texts(params.get("goog:proxyBypassList"));
                if !hosts.is_empty() {
                    sent.set("proxyBypassList", hosts.join(","));
                }
            }
        }
        let made = self.wire.call("", "Target.createBrowserContext", sent)?;
        let user = made
            .get("browserContextId")
            .as_str()
            .unwrap_or("")
            .to_owned();
        let behavior = {
            let mut state = self.state();
            state.users.push(user.clone());
            let whom = Whom::User(&user);
            for (name, given) in [
                ("acceptInsecureCerts", params.get("acceptInsecureCerts")),
                ("userPromptHandler", params.get("unhandledPromptBehavior")),
            ] {
                if !given.is_null() {
                    state.configs.set(whom, name, given.clone());
                }
            }
            state
                .configs
                .active(None, &user)
                .get("downloadBehavior")
                .clone()
        };
        self.apply_downloads(&user, &behavior)?;
        Ok(object! { "userContext": user })
    }

    /// Tells the browser what happens to downloads of a user context.
    fn apply_downloads(&self, user: &str, behavior: &Json) -> Answer {
        let mut sent = object! {
            "behavior": match behavior.get("type").as_str() {
                Some("allowed") => "allow",
                Some(_) => "deny",
                None => "default",
            },
            "eventsEnabled": true,
        };
        if let Some(folder) = behavior.get("destinationFolder").as_str() {
            sent.set("downloadPath", folder);
        }
        if user != DEFAULT_USER {
            sent.set("browserContextId", user);
        }
        self.wire.call("", "Browser.setDownloadBehavior", sent)
    }

    /// Runs `browser.setDownloadBehavior`.
    fn set_downloads(&self, params: &Json) -> Answer {
        let users = texts(params.get("userContexts"));
        let behavior = params.get("downloadBehavior").clone();
        let all: Vec<(String, Json)> = {
            let mut state = self.state();
            state.check_users(&users)?;
            if users.is_empty() {
                state.configs.set(Whom::All, "downloadBehavior", behavior);
            } else {
                for user in &users {
                    let whom = Whom::User(user);
                    state
                        .configs
                        .set(whom, "downloadBehavior", behavior.clone());
                }
            }
            let users = match users.is_empty() {
                true => std::iter::once(DEFAULT_USER.to_owned())
                    .chain(state.users.clone())
                    .collect(),
                false => users,
            };
            let active = |user: String| {
                let config = state.configs.active(None, &user);
                (user, config.get("downloadBehavior").clone())
            };
            users.into_iter().map(active).collect()
        };
        for (user, behavior) in all {
            self.apply_downloads(&user, &behavior)?;
        }
        Ok(object! {})
    }

    /// Runs a command of the `browsingContext` module.
    fn run_context(&self, method: &str, params: &Json, reply: Reply) {
        let id = params.get("context").as_str().unwrap_or("").to_owned();
        let level = Level::named(params.get("wait").as_str());
        match method {
            "browsingContext.getTree" => {
                let state = self.state();
                let depth = params.get("maxDepth").as_f64().map(|depth| depth as u32);
                let roots: Vec<String> = match params.get("root").as_str() {
                    Some(root) => match state.context(root) {
                        Ok(_) => vec![root.to_owned()],
                        Err(failure) => return reply(Err(failure)),
                    },
                    None => state.windows().map(|window| window.id.clone()).collect(),
                };
                let shown = roots.iter().map(|root| state.describe(root, depth, true));
                reply(Ok(object! { "contexts": Json::Array(shown.collect()) }));
            }
            "browsingContext.navigate" => {
                let url = params.get("url").as_str().unwrap_or("");
                if let Err(failure) = self.state().context(&id) {
                    return reply(Err(failure));
                }
                if Url::parse(url, None).is_none() {
                    return reply(invalid(format!("Invalid URL: {url}")));
                }
                self.navigate(&id, url, level, reply);
            }
            "browsingContext.reload" => {
                let is_fresh = params.get("ignoreCache").as_bool() == Some(true);
                self.reload(&id, is_fresh, level, reply);
            }
            "browsingContext.activate" => {
                let target = self.state().window(&id).map(|window| window.target.clone());
                match target {
                    Ok(target) => {
                        self.tell_all(vec![(target, "Page.bringToFront", object! {})], reply)
                    }
                    Err(failure) => reply(Err(failure)),
                }
            }
            "browsingContext.handleUserPrompt" => {
                let accepts = params.get("accept").as_bool().unwrap_or(true);
                self.answer_prompt(&id, accepts, params.get("userText").as_str(), reply);
            }
            "browsingContext.close" => {
                let asks = params.get("promptUnload").as_bool() == Some(true);
                self.apart(reply, move |own| own.close(&id, asks).map(|()| object! {}));
            }
            "browsingContext.create" => {
                let params = params.clone();
                self.apart(reply, move |own| own.create(&params));
            }
            "browsingContext.setViewport" => self.set_viewport(params, reply),
            "browsingContext.traverseHistory" => {
                let delta = params.get("delta").as_i64().unwrap_or(0);
                self.apart(reply, move |own| {
                    own.traverse(&id, delta).map(|_| object! {})
                });
            }
            "browsingContext.captureScreenshot" => {
                let params = params.clone();
                self.apart(reply, move |own| own.capture(&params));
            }
            "browsingContext.print" => {
                let sent = {
                    let state = self.state();
                    state.context(&id).and_then(|context| match context.parent {
                        None => Ok((context.target.clone(), print_params(params)?)),
                        Some(_) => fail(
                            "unsupported operation",
                            "Printing of non-top level contexts is not supported",
                        ),
                    })
                };
                let (target, sent) = match sent {
                    Ok(sent) => sent,
                    Err(failure) => return reply(Err(failure)),
                };
                self.wire
                    .send(&target, "Page.printToPDF", sent, move |answer| {
                        reply(match answer {
                            Ok(answer) => Ok(object! { "data": answer.get("data").clone() }),
                            Err(failure) if failure.message.contains("content area is empty") => {
                                fail("unsupported operation", failure.message)
                            }
                            Err(failure) => Err(failure),
                        });
                    });
            }
            _ => {
                let params = params.clone();
                self.apart(reply, move |own| own.locate(&params));
            }
        }
    }

    /// Runs `browsingContext.create`.
    fn create(&self, params: &Json) -> Answer {
        let mut is_window = params.get("type").as_str() == Some("window");
        let user = {
            let state = self.state();
            let mut user = DEFAULT_USER.to_owned();
            if let Some(near) = params.get("referenceContext").as_str() {
                user.clone_from(&state.window(near)?.user);
            }
            if let Some(given) = params.get("userContext").as_str() {
                given.clone_into(&mut user);
            }
            state.check_users(std::slice::from_ref(&user))?;
            is_window |= state.windows().all(|window| window.user != user);
            user
        };
        let is_behind = params.get("background").as_bool() == Some(true);
        let id = self.open(is_window, &user, is_behind)?;
        Ok(object! { "context": id, "userContext": user })
    }

    /// Goes to something else a window showed. Returns whether there was a way
    /// to go.
    ///
    /// # Errors
    ///
    /// Fails when there is nothing that far.
    pub fn traverse(&self, id: &str, delta: i64) -> Result<bool, Failure> {
        let target = self.state().window(id)?.target.clone();
        if delta == 0 {
            return Ok(false);
        }
        let known = self
            .wire
            .call(&target, "Page.getNavigationHistory", object! {})?;
        let at = known.get("currentIndex").as_i64().unwrap_or(0) + delta;
        let entry = usize::try_from(at)
            .ok()
            .and_then(|at| known.get("entries").items().get(at));
        let Some(entry) = entry else {
            let why = format!("No history entry at delta {delta}");
            return fail("no such history entry", why);
        };
        let params = object! { "entryId": entry.get("id").clone() };
        self.wire
            .call(&target, "Page.navigateToHistoryEntry", params)?;
        Ok(true)
    }

    /// Runs `browsingContext.captureScreenshot`.
    fn capture(&self, params: &Json) -> Answer {
        let id = params.get("context").as_str().unwrap_or("");
        let target = {
            let state = self.state();
            let context = state.context(id)?;
            if context.parent.is_some() {
                let why = format!("Non-top-level 'context' ({id}) is currently not supported");
                return fail("unsupported operation", why);
            }
            context.target.clone()
        };
        let given = params.get("format");
        let kind = given.get("type").as_str().unwrap_or("image/png");
        let Some(format @ ("png" | "jpeg" | "webp")) = kind.strip_prefix("image/") else {
            let why = format!("Image format '{kind}' is not a supported format");
            return invalid(why);
        };
        let is_whole = params.get("origin").as_str() == Some("document");
        let area = self.atom(id, "area", vec![is_whole.into()])?;
        let clip = params.get("clip");
        let clip = match clip.get("type").as_str() {
            None => area.clone(),
            Some("element") => {
                let mut given = clip.get("element").clone();
                given.set("type", "node");
                self.atom(id, "box", vec![given])?
            }
            Some(_) => {
                let mut clip = clip.clone();
                if !is_whole {
                    for name in ["x", "y"] {
                        let start = area.get(name).as_f64().unwrap_or(0.0);
                        clip.set(name, clip.get(name).as_f64().unwrap_or(0.0) + start);
                    }
                }
                clip
            }
        };
        let (x, y, width, height) = share(&clip, &area);
        if width == 0.0 || height == 0.0 {
            let why = "Unable to capture screenshot with zero dimensions";
            return fail("unable to capture screen", why);
        }
        let mut sent = object! {
            "format": format,
            "clip": object! { "x": x, "y": y, "width": width, "height": height, "scale": 1 },
            "captureBeyondViewport": is_whole,
        };
        if let Some(quality) = given.get("quality").as_f64().filter(|_| format != "png") {
            sent.set("quality", (quality * 100.0).round());
        }
        let shown = self.wire.call(&target, "Page.captureScreenshot", sent)?;
        Ok(object! { "data": shown.get("data").clone() })
    }

    /// Runs `browsingContext.locateNodes`.
    fn locate(&self, params: &Json) -> Answer {
        let id = params.get("context").as_str().unwrap_or("");
        let target = self.state().context(id)?.target.clone();
        let locator = params.get("locator");
        let value = locator.get("value");
        let starts = params.get("startNodes").items();
        let mut options = params.clone();
        let mut given = match params.get("serializationOptions") {
            Json::Null => object! {},
            given => given.clone(),
        };
        given.set("maxObjectDepth", 1);
        options.set("serializationOptions", given);
        let mut list = vec![
            object! { "plain": locator.clone() },
            object! { "plain": params.get("maxNodeCount").as_f64().unwrap_or(0.0) },
        ];
        list.extend(starts.iter().map(|node| object! { "local": node.clone() }));
        let mut name = "locate";
        match locator.get("type").as_str() {
            Some("innerText") if value.as_str() == Some("") => {
                return fail("invalid selector", "innerText locator cannot be empty");
            }
            Some("accessibility") => {
                let is_empty = |name: &str| value.get(name).as_str().unwrap_or("").is_empty();
                if is_empty("name") && is_empty("role") {
                    let why = "Either name or role has to be specified";
                    return fail("invalid selector", why);
                }
            }
            Some("context") => {
                if !starts.is_empty() {
                    return invalid("Start nodes are not supported");
                }
                let inner = value.get("context").as_str().unwrap_or("");
                let above = self.state().context(inner)?.parent.clone();
                let Some(above) = above.filter(|above| above == id) else {
                    return invalid("This context has no container");
                };
                let owner = self.owner_of(&above, inner)?;
                list = vec![object! { "local": object! { "sharedId": owner } }];
                name = "all";
            }
            _ => {}
        }
        let sent = object! {
            "functionDeclaration": format!("(...list) => driver.{name}(...list)"),
            "arguments": Json::Array(list),
            "world": own_world(id),
            "serializationOptions": copy_options(&options),
        };
        let answer = self.wire.call(&target, "Runtime.callFunctionOn", sent)?;
        if !answer.get("exceptionDetails").is_null() {
            return match values::read_atom(Ok(answer)) {
                Err(failure) if failure.code == "javascript error" => {
                    fail("unknown error", failure.message)
                }
                other => other,
            };
        }
        let shown = values::copied(answer.get("result"));
        Ok(object! { "nodes": shown.get("value").clone() })
    }

    /// Returns the name of the element a frame is shown in.
    ///
    /// # Errors
    ///
    /// Fails when the frame is gone.
    pub fn owner_of(&self, above: &str, frame: &str) -> Result<String, Failure> {
        let (target, loader) = {
            let state = self.state();
            let above = state.context(above)?;
            (
                above.target.clone(),
                above.loader.clone().unwrap_or_default(),
            )
        };
        let params = object! { "frameId": frame };
        let owner = self.wire.call(&target, "DOM.getFrameOwner", params)?;
        let number = owner.get("backendNodeId").as_i64().unwrap_or(0);
        Ok(format!("f.{above}.d.{loader}.e.{number}"))
    }

    /// Returns the windows a setting is for, after it is checked who that is.
    fn windows_for(
        &self,
        contexts: Option<&[String]>,
        users: Option<&[String]>,
        may_be_all: bool,
    ) -> Result<Vec<String>, Failure> {
        let state = self.state();
        let named = |fits: &dyn Fn(&str) -> bool| {
            let windows = state.windows().filter(|window| fits(&window.user));
            windows.map(|window| window.id.clone()).collect()
        };
        match (contexts, users) {
            (Some(_), Some(_)) => {
                invalid("User contexts and browsing contexts are mutually exclusive")
            }
            (None, None) if may_be_all => Ok(named(&|_| true)),
            (None, None) => invalid("Either user contexts or browsing contexts must be provided"),
            (None, Some(users)) => {
                state.check_users(users)?;
                Ok(named(&|user| users.iter().any(|known| known == user)))
            }
            (Some(contexts), None) => {
                let windows = contexts.iter().map(|context| {
                    let window = state.window(context)?;
                    Ok(window.id.clone())
                });
                windows.collect()
            }
        }
    }

    /// Changes settings of windows, user contexts or all.
    fn configure(
        &self,
        params: &Json,
        settings: &[(&'static str, Json)],
        may_be_all: bool,
        reply: Reply,
    ) {
        let list = |name: &str| match params.get(name) {
            Json::Null => None,
            given => Some(texts(given)),
        };
        let (mut contexts, users) = (list("contexts"), list("userContexts"));
        if let Some(context) = params.get("context").as_str() {
            contexts = Some(vec![context.to_owned()]);
        }
        let windows = self.windows_for(contexts.as_deref(), users.as_deref(), may_be_all);
        let windows = match windows {
            Ok(windows) => windows,
            Err(failure) => return reply(Err(failure)),
        };
        let mut all = Vec::new();
        {
            let mut state = self.state();
            for (name, value) in settings {
                let contexts = contexts.iter().flatten().map(|id| Whom::Context(id));
                let users = users.iter().flatten().map(|user| Whom::User(user));
                let whom: Vec<Whom> = contexts.chain(users).collect();
                for whom in &whom {
                    state.configs.set(*whom, name, value.clone());
                }
                if whom.is_empty() {
                    state.configs.set(Whom::All, name, value.clone());
                }
            }
            let names: Vec<&str> = settings.iter().map(|(name, _)| *name).collect();
            for id in windows {
                let Ok(window) = state.window(&id) else {
                    continue;
                };
                let config = state.configs.active(Some(&id), &window.user);
                for (method, params) in commands(&config, &names) {
                    all.push((window.target.clone(), method, params));
                }
            }
        }
        self.tell_all(all, reply);
    }

    /// Runs `browsingContext.setViewport`.
    fn set_viewport(&self, params: &Json, reply: Reply) {
        let side = |name: &str| params.get("viewport").get(name).as_f64().unwrap_or(0.0);
        if side("width") > MOST_SIDE || side("height") > MOST_SIDE {
            let why = format!("Viewport dimension over {MOST_SIDE} are not supported");
            return reply(fail("unsupported operation", why));
        }
        let given = params.members().iter();
        let settings = given.filter_map(|(name, value)| match name.as_str() {
            "viewport" => Some(("viewport", value.clone())),
            "devicePixelRatio" => Some(("devicePixelRatio", value.clone())),
            _ => None,
        });
        let settings: Vec<_> = settings.collect();
        self.configure(params, &settings, false, reply);
    }

    /// Runs a command of the `emulation` module.
    fn emulate(&self, method: &str, params: &Json, reply: Reply) {
        if method == "emulation.setGeolocationOverride" {
            return match read_place(params) {
                Ok(place) => self.configure(params, &[("geolocation", place)], false, reply),
                Err(failure) => reply(Err(failure)),
            };
        }
        let known = SETTINGS.iter().find(|(command, ..)| *command == method);
        let Some((_, member, name, may_be_all)) = known else {
            return reply(fail(
                "unsupported operation",
                format!("{method} is not supported"),
            ));
        };
        let mut value = params.get(member).clone();
        let checked = match (*name, value.as_str()) {
            ("locale", Some(locale)) if !is_locale(locale) => {
                invalid(format!("Invalid locale \"{locale}\""))
            }
            ("userAgent", Some("")) => fail(
                "unsupported operation",
                "empty user agent string is not supported",
            ),
            ("timezone", Some(zone)) => {
                let zone = zone.to_owned();
                if is_offset(&zone) {
                    value = format!("GMT{zone}").into();
                    Ok(())
                } else if time::Zone::find(&zone).is_some() {
                    Ok(())
                } else {
                    invalid(format!("Invalid timezone \"{zone}\""))
                }
            }
            ("mediaFeatures", _) => {
                let names = value.members().iter().map(|(name, _)| name.as_str());
                let unknown: Vec<&str> = names.filter(|name| !FEATURES.contains(name)).collect();
                match unknown.is_empty() {
                    true => Ok(()),
                    false => {
                        let why = format!("Media feature(s) not supported: {}", unknown.join(", "));
                        fail("unsupported operation", why)
                    }
                }
            }
            _ => Ok(()),
        };
        match checked {
            Ok(()) => self.configure(params, &[(name, value)], *may_be_all, reply),
            Err(failure) => reply(Err(failure)),
        }
    }

    /// Returns the session of the browser and the parameters that lead to where
    /// a program runs.
    fn find_realm(&self, wanted: &Json) -> Result<(String, Json), Failure> {
        let state = self.state();
        if let Some(name) = wanted.get("context").as_str() {
            let context = state.context(name)?;
            let mut world = object! { "frameId": name };
            if let Some(sandbox) = wanted
                .get("sandbox")
                .as_str()
                .filter(|name| !name.is_empty())
            {
                world.set("name", sandbox);
            }
            return Ok((context.target.clone(), object! { "world": world }));
        }
        let name = wanted.get("realm").as_str().unwrap_or("");
        match state.realms.iter().find(|realm| realm.id == name) {
            Some(realm) => Ok((realm.target.clone(), object! { "uniqueContextId": name })),
            None => fail("no such frame", format!("Realm {name} not found")),
        }
    }

    /// Runs a command of the `script` module.
    fn run_script(&self, method: &str, params: &Json, reply: Reply) {
        match method {
            "script.addPreloadScript" => reply(self.add_program(params)),
            "script.removePreloadScript" => {
                let id = params.get("script").as_str().unwrap_or("");
                let mut state = self.state();
                let Some(at) = state.preloads.iter().position(|known| known.id == id) else {
                    let why = format!("No preload script with id '{id}'");
                    return reply(fail("no such script", why));
                };
                let gone = state.preloads.remove(at);
                drop(state);
                let method = "Page.removeScriptToEvaluateOnNewDocument";
                let all = gone
                    .added
                    .into_iter()
                    .map(|(session, name)| (session, method, object! { "identifier": name }));
                self.tell_all(all.collect(), reply);
            }
            "script.getRealms" => {
                let state = self.state();
                let context = params.get("context").as_str();
                if let Some(Err(failure)) = context.map(|context| state.context(context)) {
                    return reply(Err(failure));
                }
                let kind = params.get("type").as_str();
                let realms = state.realms.iter().filter(|realm| {
                    (context.is_none() || realm.context.as_deref() == context)
                        && kind.is_none_or(|kind| realm.kind == kind)
                });
                let shown = realms.map(|realm| state.describe_realm(realm)).collect();
                reply(Ok(object! { "realms": Json::Array(shown) }));
            }
            _ => {
                let (target, mut sent) = match self.find_realm(params.get("target")) {
                    Ok(found) => found,
                    Err(failure) => return reply(Err(failure)),
                };
                if method == "script.disown" {
                    let all = texts(params.get("handles")).into_iter().map(|handle| {
                        let mut sent = sent.clone();
                        sent.set("objectId", handle);
                        (target.clone(), "Runtime.releaseObject", sent)
                    });
                    return self.tell_all(all.collect(), reply);
                }
                sent.set("awaitPromise", params.get("awaitPromise").clone());
                sent.set(
                    "userGesture",
                    params.get("userActivation").as_bool() == Some(true),
                );
                sent.set("serializationOptions", copy_options(params));
                let command = if method == "script.evaluate" {
                    sent.set("expression", params.get("expression").clone());
                    "Runtime.evaluate"
                } else {
                    sent.set(
                        "functionDeclaration",
                        params.get("functionDeclaration").clone(),
                    );
                    let list = params.get("arguments").items().iter();
                    let list = list.map(|given| object! { "local": given.clone() });
                    sent.set("arguments", Json::Array(list.collect()));
                    let this = match params.get("this") {
                        Json::Null => object! { "type": "undefined" },
                        this => this.clone(),
                    };
                    sent.set("this", object! { "local": this });
                    "Runtime.callFunctionOn"
                };
                self.wire.send(&target, command, sent, move |answer| {
                    reply(answer.map(|answer| values::show_result(&answer)));
                });
            }
        }
    }

    /// Runs `script.addPreloadScript`.
    fn add_program(&self, params: &Json) -> Answer {
        let users = texts(params.get("userContexts"));
        let contexts = texts(params.get("contexts"));
        if !users.is_empty() && !contexts.is_empty() {
            return invalid("Both userContexts and contexts cannot be specified.");
        }
        let id = web::random::uuid();
        let mut sent = object! {
            "source": params.get("functionDeclaration").clone(),
            "channels": Json::Array(params.get("arguments").items().to_vec()),
        };
        if let Some(sandbox) = params.get("sandbox").as_str() {
            sent.set("worldName", sandbox);
        }
        let targets: Vec<String> = {
            let mut state = self.state();
            state.check_users(&users)?;
            for context in &contexts {
                state.window(context)?;
            }
            let windows = state.windows().filter(|window| {
                contexts.is_empty() && users.is_empty()
                    || contexts.contains(&window.id)
                    || users.contains(&window.user)
            });
            let targets = windows.map(|window| window.target.clone()).collect();
            state.preloads.push(Preload {
                id: id.clone(),
                contexts,
                users,
                params: sent.clone(),
                added: Vec::new(),
            });
            targets
        };
        for target in targets {
            self.add_preload(&target, &id, &sent);
        }
        Ok(object! { "script": id })
    }

    /// Runs a command of the `network` module.
    fn run_network(&self, method: &str, params: &Json, reply: Reply) {
        match method {
            "network.addIntercept" => reply(self.state().add_intercept(&self.wire, params)),
            "network.removeIntercept" => reply(self.state().remove_intercept(&self.wire, params)),
            "network.addDataCollector" => reply(self.state().add_collector(params)),
            "network.removeDataCollector" => reply(self.state().remove_collector(params)),
            "network.disownData" => reply(self.state().disown_data(params)),
            "network.setCacheBehavior" => {
                let behavior = params.get("cacheBehavior").clone();
                if params.get("contexts").is_null() {
                    self.state().configs.forget_single("cacheBehavior");
                }
                self.configure(params, &[("cacheBehavior", behavior)], true, reply);
            }
            "network.setExtraHeaders" => {
                match crate::network::join_headers(params.get("headers")) {
                    Ok(headers) => {
                        self.configure(params, &[("extraHeaders", headers)], true, reply);
                    }
                    Err(failure) => reply(Err(failure)),
                }
            }
            "network.continueWithAuth" if params.get("action").as_str() == Some("default") => {
                reply(self.state().leave_login(params));
            }
            "network.getData" => {
                let id = params.get("request").as_str().unwrap_or("");
                let is_coming = params.get("dataType").as_str() == Some("response")
                    && self.state().is_coming(id);
                if let (true, Some(own)) = (is_coming, self.own()) {
                    let (id, params) = (id.to_owned(), params.clone());
                    std::thread::spawn(move || {
                        let end = std::time::Instant::now() + PATIENCE;
                        own.wait_for(end, |state| (!state.is_coming(&id)).then_some(()));
                        own.read_body(&params, reply);
                    });
                    return;
                }
                self.read_body(params, reply);
            }
            _ => {
                let released = self.state().release_request(method, params);
                match released {
                    Ok(command) => {
                        self.tell_all(vec![command], reply);
                        self.update_holds();
                    }
                    Err(failure) => reply(Err(failure)),
                }
            }
        }
    }

    /// Sends a client a body that was collected.
    fn read_body(&self, params: &Json, reply: Reply) {
        let found = self.state().collected(params);
        let target = match found {
            Err(failure) => return reply(Err(failure)),
            Ok(Ok(data)) => {
                self.disown_read(params);
                return reply(Ok(data));
            }
            Ok(Err(target)) => target,
        };
        let own = self.own();
        let given = params.clone();
        let sent = object! { "requestId": params.get("request").clone() };
        self.wire
            .send(&target, "Network.getResponseBody", sent, move |answer| {
                let shown = answer.map(|answer| {
                    let is_packed = answer.get("base64Encoded").as_bool() == Some(true);
                    object! { "bytes": object! {
                        "type": if is_packed { "base64" } else { "string" },
                        "value": answer.get("body").clone(),
                    } }
                });
                if let (Some(own), true) = (own, shown.is_ok()) {
                    own.disown_read(&given);
                }
                let lost = |failure: Failure| Failure::new("no such network data", failure.message);
                reply(shown.map_err(lost));
            });
    }

    /// Forgets a body a client has read if it wants that.
    fn disown_read(&self, params: &Json) {
        if params.get("disown").as_bool() == Some(true) {
            let _ = self.state().disown_data(params);
        }
    }

    /// Runs a command of the `storage` module.
    fn run_storage(&self, method: &str, params: &Json, reply: Reply) {
        let key = match self.read_partition(params.get("partition")) {
            Ok(key) => key,
            Err(failure) => return reply(Err(failure)),
        };
        let user = key.get("userContext").as_str().unwrap_or(DEFAULT_USER);
        if let Err(failure) = self.state().check_users(&[user.to_owned()]) {
            return reply(Err(failure));
        }
        let mut scope = object! {};
        if user != DEFAULT_USER {
            scope.set("browserContextId", user);
        }
        if method == "storage.setCookie" {
            let given = params.get("cookie");
            let mut cookie = object! { "value": to_text(given.get("value")), "path": "/" };
            for (name, own) in [
                ("name", "name"),
                ("domain", "domain"),
                ("path", "path"),
                ("secure", "secure"),
                ("httpOnly", "httpOnly"),
                ("expiry", "expires"),
                ("goog:url", "url"),
                ("goog:priority", "priority"),
                ("goog:partitionKey", "partitionKey"),
                ("goog:sourceScheme", "sourceScheme"),
                ("goog:sourcePort", "sourcePort"),
            ] {
                if !given.get(name).is_null() {
                    cookie.set(own, given.get(name).clone());
                }
            }
            match given.get("sameSite").as_str() {
                Some("strict") => cookie.set("sameSite", "Strict"),
                Some("lax" | "default") => cookie.set("sameSite", "Lax"),
                Some("none") => cookie.set("sameSite", "None"),
                _ => {}
            }
            if let Some(site) = key.get("sourceOrigin").as_str() {
                let own = key.get("goog:hasCrossSiteAncestor").as_bool() == Some(true);
                let partition = object! { "topLevelSite": site, "hasCrossSiteAncestor": own };
                cookie.set("partitionKey", partition);
            }
            scope.set("cookies", Json::Array(vec![cookie]));
            return self
                .wire
                .send("", "Storage.setCookies", scope, move |answer| {
                    reply(match answer {
                        Ok(_) => Ok(object! { "partitionKey": key }),
                        Err(failure) => fail("unable to set cookie", failure.message),
                    });
                });
        }
        let (filter, own) = (params.get("filter").clone(), self.own());
        let removes = method == "storage.deleteCookies";
        let sent = scope.clone();
        self.wire
            .send("", "Storage.getCookies", sent, move |answer| {
                let all = match answer {
                    Ok(all) => all,
                    Err(failure) => return reply(Err(failure)),
                };
                let site = key.get("sourceOrigin");
                let own_site = |cookie: &&Json| {
                    site.is_null() || cookie.get("partitionKey").get("topLevelSite") == site
                };
                let found = all.get("cookies").items().iter().filter(own_site);
                let found = found.map(|cookie| (cookie, show_cookie(cookie)));
                let found = found.filter(|(_, shown)| is_match(shown, &filter));
                if !removes {
                    let shown = found.map(|(_, shown)| shown).collect();
                    let shown = object! { "cookies": Json::Array(shown), "partitionKey": key };
                    return reply(Ok(shown));
                }
                let gone = found.map(|(cookie, _)| {
                    let mut cookie = cookie.clone();
                    cookie.set("expires", 1);
                    cookie
                });
                scope.set("cookies", Json::Array(gone.collect()));
                let Some(own) = own else { return };
                own.wire
                    .send("", "Storage.setCookies", scope, move |answer| {
                        reply(answer.map(|_| object! { "partitionKey": key }));
                    });
            });
    }

    /// Reads which cookies a command is about.
    fn read_partition(&self, given: &Json) -> Answer {
        if let Some(context) = given
            .get("context")
            .as_str()
            .filter(|_| given.get("type").as_str() == Some("context"))
        {
            let user = self.state().context(context)?.user.clone();
            return Ok(object! { "userContext": user });
        }
        let user = given.get("userContext").as_str().unwrap_or(DEFAULT_USER);
        let mut key = object! { "userContext": user };
        if let Some(origin) = given.get("sourceOrigin").as_str() {
            let Some(url) = Url::parse(origin, None) else {
                return invalid(format!("Invalid URL '{origin}'"));
            };
            let is_opaque = url.origin() == "null";
            key.set(
                "sourceOrigin",
                match is_opaque {
                    true => "null".to_owned(),
                    false => format!("{}://{}", url.scheme(), url.hostname()),
                },
            );
        }
        let ancestor = given.get("goog:hasCrossSiteAncestor");
        if !ancestor.is_null() {
            if ancestor.as_bool().is_none() {
                return invalid("Expected 'goog:hasCrossSiteAncestor' to be a boolean");
            }
            key.set("goog:hasCrossSiteAncestor", ancestor.clone());
        }
        Ok(key)
    }

    /// Runs a command of the `input` module.
    fn run_input(&self, method: &str, params: &Json, reply: Reply) {
        let params = params.clone();
        let method = method.to_owned();
        self.apart(reply, move |own| {
            let context = params.get("context").as_str().unwrap_or("");
            own.state().context(context)?;
            match method.as_str() {
                "input.performActions" => {
                    crate::input::perform(own, context, params.get("actions"), false)?;
                }
                "input.releaseActions" => crate::input::release(own, context)?,
                _ => {
                    let mut element = params.get("element").clone();
                    element.set("type", "node");
                    let files = params.get("files");
                    let count = files.items().len();
                    own.atom(context, "checkFiles", vec![element.clone(), count.into()])?;
                    if count > 0 {
                        own.give_files(context, element.get("sharedId"), files.clone(), false)?;
                    }
                }
            }
            Ok(object! {})
        });
    }

    /// Gives files to a control, which may keep those it has.
    ///
    /// # Errors
    ///
    /// Fails when one is not there.
    pub fn give_files(&self, context: &str, element: &Json, files: Json, keeps: bool) -> Answer {
        let target = self.state().context(context)?.target.clone();
        let name = element.as_str().unwrap_or("");
        let number = name
            .rsplit('.')
            .next()
            .and_then(|part| part.parse::<u32>().ok());
        let params = object! {
            "backendNodeId": number.unwrap_or(0), "files": files, "append": keeps,
        };
        self.wire.call(&target, "DOM.setFileInputFiles", params)
    }

    /// Runs a command of the `webExtension` module.
    fn run_extension(&self, method: &str, params: &Json, reply: Reply) {
        let data = params.get("extensionData");
        if method == "webExtension.install" && data.get("type").as_str() != Some("path") {
            let why = "Archived and Base64 extensions are not supported";
            return reply(fail("unsupported operation", why));
        }
        let (method, sent) = match method {
            "webExtension.install" => (
                "Extensions.loadUnpacked",
                object! { "path": data.get("path").clone() },
            ),
            _ => (
                "Extensions.uninstall",
                object! { "id": params.get("extension").clone() },
            ),
        };
        self.wire.send("", method, sent, move |answer| {
            reply(match answer {
                Ok(answer) if !answer.get("id").is_null() => {
                    Ok(object! { "extension": answer.get("id").clone() })
                }
                Ok(_) => Ok(object! {}),
                Err(failure) if failure.message.contains("could not find extension") => {
                    fail("no such web extension", "no such web extension")
                }
                Err(failure) => Err(failure),
            });
        });
    }
}

/// Describes a window of the desktop.
fn show_window(number: i64, bounds: &Json) -> Json {
    object! {
        "active": false,
        "clientWindow": number.to_string(),
        "state": bounds.get("windowState").clone(),
        "height": bounds.get("height").clone(),
        "width": bounds.get("width").clone(),
        "x": bounds.get("left").clone(),
        "y": bounds.get("top").clone(),
    }
}

/// Returns where the own programs of the driver run in a frame.
pub fn own_world(frame: &str) -> Json {
    object! { "frameId": frame, "name": OWN_WORLD, "source": include_str!("atoms.js") }
}

/// Reads the place a client pretends to be at.
fn read_place(params: &Json) -> Answer {
    let has = |name: &str| params.members().iter().any(|(known, _)| known == name);
    let place = params.get("coordinates");
    match (has("coordinates"), has("error")) {
        (true, true) => invalid("Coordinates and error cannot be set at the same time"),
        (false, false) => invalid("Coordinates or error should be set"),
        (true, false) => {
            if place.get("altitude").is_null() && !place.get("altitudeAccuracy").is_null() {
                return invalid("Geolocation altitudeAccuracy can be set only with altitude");
            }
            Ok(place.clone())
        }
        (false, true) => Ok(params.get("error").clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::{check_ranges, is_locale, is_offset};
    use json::Json;

    #[test]
    fn places_of_the_world_are_checked() {
        assert!(is_locale("de-DE") && is_locale("en") && !is_locale("de_DE") && !is_locale(""));
        assert!(is_offset("+05:30") && is_offset("-23") && !is_offset("+24:00") && !is_offset("5"));
    }

    #[test]
    fn pages_are_checked() {
        let read = |text: &str| check_ranges(&Json::parse(text).unwrap());
        assert_eq!(read(r#"[1,"3-4","-2"]"#).unwrap(), "1,3-4,-2");
        assert!(read(r#"["4-2"]"#).is_err() && read(r#"["1-2-3"]"#).is_err());
    }
}
