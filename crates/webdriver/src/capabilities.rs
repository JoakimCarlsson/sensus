//! What clients ask of a new session.

use crate::failure::{Failure, fail, invalid};
use devtools::browser::VERSION;
use json::{Json, object};

/// The largest whole number programs can hold exactly.
const MOST: f64 = 9_007_199_254_740_991.0;
/// The kinds of questions a page can ask, with the name for all others.
const QUESTIONS: &[&str] = &[
    "alert",
    "beforeUnload",
    "confirm",
    "default",
    "file",
    "prompt",
];
/// What can be done with a question.
const HANDLERS: &[&str] = &[
    "accept",
    "accept and notify",
    "dismiss",
    "dismiss and notify",
    "ignore",
];
/// Capabilities of Chrome and of extensions of the protocol, which are taken as
/// they are.
const PLAIN: &[&str] = &[
    "webSocketUrl",
    "networkConnectionEnabled",
    "goog:loggingPrefs",
    "goog:perfLoggingPrefs",
];

/// How long things may take, in milliseconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Timeouts {
    /// For programs, if they must end at all.
    pub script: Option<f64>,
    /// For pages.
    pub load: Option<f64>,
    /// For elements to be found.
    pub implicit: Option<f64>,
}

impl Default for Timeouts {
    fn default() -> Timeouts {
        Timeouts {
            script: Some(30_000.0),
            load: Some(300_000.0),
            implicit: Some(0.0),
        }
    }
}

impl Timeouts {
    /// Changes those that are given.
    ///
    /// # Errors
    ///
    /// Fails when one makes no sense; nothing is changed then.
    pub fn update(&mut self, given: &Json) -> Result<(), Failure> {
        let Json::Object(members) = given else {
            return invalid("'timeouts' must be a JSON object");
        };
        let mut changed = *self;
        for (name, value) in members {
            if !matches!(name.as_str(), "script" | "pageLoad" | "implicit") {
                continue;
            }
            let time = match value {
                Json::Null if name == "script" => None,
                value => match value.as_f64() {
                    Some(time) if time.fract() == 0.0 && (0.0..=MOST).contains(&time) => Some(time),
                    _ => {
                        return invalid(format!(
                            "value of '{name}' must be a non-negative integer"
                        ));
                    }
                },
            };
            match name.as_str() {
                "script" => changed.script = time,
                "pageLoad" => changed.load = time,
                "implicit" => changed.implicit = time,
                _ => {}
            }
        }
        *self = changed;
        Ok(())
    }

    /// Describes them.
    pub fn show(self) -> Json {
        object! { "implicit": self.implicit, "pageLoad": self.load, "script": self.script }
    }
}

/// What is done with questions of pages.
#[derive(Clone, Debug, Default)]
pub struct Prompts {
    /// What the client said: a word for all or an object with words for some.
    given: Json,
}

impl Prompts {
    /// Returns what is done with a kind of question: whether it is accepted,
    /// unless it stays, and whether the client is told with a failure.
    pub fn handler(&self, kind: &str) -> (Option<bool>, bool) {
        let word = match &self.given {
            Json::String(word) => word.as_str(),
            given => {
                let own = given.get(kind).as_str();
                own.or(given.get("default").as_str())
                    .unwrap_or("dismiss and notify")
            }
        };
        let accepts = match word {
            "ignore" => None,
            word => Some(word.starts_with("accept")),
        };
        (accepts, accepts.is_none() || word.ends_with("notify"))
    }

    /// Returns the words for WebDriver BiDi, which knows no failures.
    pub fn for_bidi(&self) -> Json {
        let short = |word: &str| word.split(' ').next().unwrap_or("").to_owned();
        match &self.given {
            Json::String(word) => object! { "default": short(word), "beforeUnload": "accept" },
            Json::Object(members) => {
                let members = members.iter().map(|(name, word)| {
                    let word = short(word.as_str().unwrap_or(""));
                    (name.clone(), Json::from(word))
                });
                Json::Object(members.collect())
            }
            _ => Json::Null,
        }
    }

    /// Describes them.
    fn show(&self) -> Json {
        match &self.given {
            Json::Null => "dismiss and notify".into(),
            given => given.clone(),
        }
    }
}

/// What a client asked for.
#[derive(Clone, Debug, Default)]
pub struct Wishes {
    /// Whether any certificate is fine.
    pub is_insecure: bool,
    /// How far pages must be: `none`, `eager` or `normal`.
    pub strategy: Option<String>,
    /// How long things may take.
    pub timeouts: Timeouts,
    /// What is done with questions of pages.
    pub prompts: Prompts,
    /// Whether elements for files must be seen.
    pub is_strict: bool,
    /// Whether WebDriver BiDi is spoken too.
    pub wants_socket: bool,
    /// The folder downloads go to.
    pub downloads: Option<String>,
    /// The proxy as it was given.
    pub proxy: Json,
    /// The flags for the browser.
    pub flags: Vec<String>,
    /// The device to pretend.
    pub device: Json,
    /// The size of the screen Chrome is asked to pretend.
    pub extensions: Vec<String>,
}

/// Checks a proxy.
fn check_proxy(proxy: &Json) -> Result<(), Failure> {
    let Json::Object(members) = proxy else {
        return invalid("'proxy' must be a JSON object");
    };
    if members.is_empty() {
        return Ok(());
    }
    let is_text = |name: &str| match proxy.get(name) {
        Json::Null | Json::String(_) => Ok(()),
        _ => invalid(format!("'{name}' must be a string")),
    };
    match proxy.get("proxyType").as_str() {
        Some("direct" | "autodetect" | "system") => Ok(()),
        Some("pac") => match proxy.get("proxyAutoconfigUrl").as_str() {
            Some(_) => Ok(()),
            None => invalid("'proxyAutoconfigUrl' must be a string"),
        },
        Some("manual") => {
            for name in ["ftpProxy", "httpProxy", "sslProxy", "socksProxy"] {
                is_text(name)?;
            }
            let version = proxy.get("socksVersion");
            let is_byte = version
                .as_f64()
                .is_some_and(|number| number.fract() == 0.0 && (0.0..=255.0).contains(&number));
            if !version.is_null() && !is_byte {
                return invalid("'socksVersion' must be an integer between 0 and 255");
            }
            if !proxy.get("socksProxy").is_null() && version.is_null() {
                return invalid("'socksVersion' must be given with 'socksProxy'");
            }
            match proxy.get("noProxy") {
                Json::Null => Ok(()),
                Json::Array(items) if items.iter().all(|item| item.as_str().is_some()) => Ok(()),
                _ => invalid("'noProxy' must be a list of strings"),
            }
        }
        _ => invalid("unrecognized 'proxyType'"),
    }
}

/// Checks a capability.
fn check(name: &str, value: &Json) -> Result<(), Failure> {
    let bad = |wanted: &str| invalid(format!("cannot parse capability: {name} must be {wanted}"));
    match name {
        "acceptInsecureCerts" | "strictFileInteractability" => match value.as_bool() {
            Some(_) => Ok(()),
            None => bad("a boolean"),
        },
        "browserName" | "browserVersion" | "platformName" => match value.as_str() {
            Some(_) => Ok(()),
            None => bad("a string"),
        },
        "pageLoadStrategy" => match value.as_str() {
            Some("none" | "eager" | "normal") => Ok(()),
            _ => bad("'none', 'eager' or 'normal'"),
        },
        "proxy" => check_proxy(value),
        "timeouts" => {
            let known = ["script", "pageLoad", "implicit"];
            match value
                .members()
                .iter()
                .find(|(name, _)| !known.contains(&name.as_str()))
            {
                Some((name, _)) => invalid(format!("unrecognized timeout: {name}")),
                None => Timeouts::default().update(value),
            }
        }
        "unhandledPromptBehavior" => {
            let is_word = |word: &Json| word.as_str().is_some_and(|word| HANDLERS.contains(&word));
            let is_fine = match value {
                Json::Object(members) => members
                    .iter()
                    .all(|(name, word)| QUESTIONS.contains(&name.as_str()) && is_word(word)),
                value => is_word(value),
            };
            if is_fine {
                Ok(())
            } else {
                bad("known behaviors")
            }
        }
        "goog:chromeOptions" | "se:options" => match value {
            Json::Object(_) => check_options(value),
            _ => bad("a dictionary"),
        },
        "webSocketUrl" => match value.as_bool() {
            Some(_) => Ok(()),
            None => bad("a boolean"),
        },
        name if name.contains(':') || PLAIN.contains(&name) => Ok(()),
        name => invalid(format!("unrecognized capability: {name}")),
    }
}

/// Checks the options of Chrome.
fn check_options(options: &Json) -> Result<(), Failure> {
    for (name, value) in options.members() {
        let fits = match name.as_str() {
            "args" | "extensions" | "excludeSwitches" | "windowTypes" => match value {
                Json::Array(items) => items.iter().all(|item| item.as_str().is_some()),
                _ => false,
            },
            "prefs" | "localState" | "mobileEmulation" | "perfLoggingPrefs" => {
                matches!(value, Json::Object(_))
            }
            "detach" | "useAutomationExtension" | "enableExtensionTargets" => {
                value.as_bool().is_some()
            }
            "binary"
            | "debuggerAddress"
            | "minidumpPath"
            | "androidPackage"
            | "browserStartupTimeout" => true,
            _ => {
                return invalid(format!(
                    "cannot parse capability: goog:chromeOptions: unrecognized chrome option: {name}"
                ));
            }
        };
        if !fits {
            return invalid(format!(
                "cannot parse capability: goog:chromeOptions: cannot parse {name}"
            ));
        }
    }
    Ok(())
}

/// Checks a set of capabilities. Returns it without those that are `null`.
fn check_all(given: &Json) -> Result<Vec<(String, Json)>, Failure> {
    let Json::Object(members) = given else {
        return invalid("capabilities must be a JSON object");
    };
    let members = members.iter().filter(|(_, value)| !value.is_null());
    let members: Vec<(String, Json)> = members.cloned().collect();
    members
        .iter()
        .try_for_each(|(name, value)| check(name, value))?;
    Ok(members)
}

/// Reports whether a wanted version fits: `>=`, `<` and the like before it, or
/// just its beginning.
fn fits_version(wanted: &str) -> bool {
    let start = wanted.trim_start_matches(['<', '>', '=', '!', ' ']);
    let numbers = |text: &str| -> Vec<u32> {
        let parts = text.split('.');
        parts.map(|part| part.parse().unwrap_or(0)).collect()
    };
    let (own, other) = (numbers(VERSION), numbers(start));
    let order = own[..own.len().min(other.len())].cmp(&other[..]);
    let sign = wanted[..wanted.len() - start.len()].trim();
    match sign {
        "" | "=" | "==" => order.is_eq(),
        "!=" => order.is_ne(),
        ">" => order.is_gt(),
        ">=" => order.is_ge(),
        "<" => order.is_lt(),
        "<=" => order.is_le(),
        _ => false,
    }
}

/// Reports whether a set of capabilities can be had.
fn fits(members: &[(String, Json)]) -> bool {
    members.iter().all(|(name, value)| {
        let text = value.as_str().unwrap_or("");
        match name.as_str() {
            "browserName" => matches!(
                text,
                "chrome" | "chrome-headless-shell" | "chromium" | "sensus"
            ),
            "browserVersion" => text.is_empty() || text == "stable" || fits_version(text),
            "platformName" => {
                text.is_empty() || text == std::env::consts::OS || text.eq_ignore_ascii_case("any")
            }
            "webauthn:virtualAuthenticators" => value.as_bool() == Some(true),
            _ => true,
        }
    })
}

/// Chooses the capabilities of a new session.
///
/// # Errors
///
/// Fails when some make no sense or none can be had.
pub fn choose(params: &Json) -> Result<Vec<(String, Json)>, Failure> {
    let given = params.get("capabilities");
    if !matches!(given, Json::Object(_)) {
        return invalid("'capabilities' must be a JSON object");
    }
    let always = match given.get("alwaysMatch") {
        Json::Null
            if given
                .members()
                .iter()
                .all(|(name, _)| name != "alwaysMatch") =>
        {
            Vec::new()
        }
        always => check_all(always)?,
    };
    let first = match given
        .members()
        .iter()
        .find(|(name, _)| name == "firstMatch")
    {
        None => vec![Vec::new()],
        Some((_, Json::Array(items))) if !items.is_empty() => {
            let items: Result<Vec<_>, Failure> = items.iter().map(check_all).collect();
            items?
        }
        Some(_) => return invalid("'firstMatch' must be a list that is not empty"),
    };
    let mut all = Vec::new();
    for own in first {
        let twice = own
            .iter()
            .find(|(name, _)| always.iter().any(|(known, _)| known == name));
        if let Some((name, _)) = twice {
            return invalid(format!("unexpected capability merge conflict: {name}"));
        }
        let mut merged = always.clone();
        merged.extend(own);
        all.push(merged);
    }
    match all.into_iter().find(|members| fits(members)) {
        Some(members) => Ok(members),
        None => fail("session not created", "No matching capabilities found"),
    }
}

/// Returns the flags of Chrome for a proxy.
pub fn proxy_flags(proxy: &Json) -> Vec<String> {
    let servers = [
        ("http", "httpProxy"),
        ("https", "sslProxy"),
        ("ftp", "ftpProxy"),
    ];
    let servers = servers.iter().filter_map(|(scheme, name)| {
        let server = proxy.get(name).as_str().filter(|text| !text.is_empty())?;
        Some(format!("{scheme}={server}"))
    });
    let mut servers: Vec<String> = servers.collect();
    if let Some(server) = proxy.get("socksProxy").as_str() {
        let version = proxy.get("socksVersion").as_i64().unwrap_or(5);
        servers.push(format!("socks=socks{version}://{server}"));
    }
    if servers.is_empty() {
        return Vec::new();
    }
    let mut flags = vec![format!("--proxy-server={}", servers.join(";"))];
    let hosts = proxy.get("noProxy").items().iter();
    let hosts: Vec<&str> = hosts.filter_map(Json::as_str).collect();
    if !hosts.is_empty() {
        flags.push(format!("--proxy-bypass-list={}", hosts.join(",")));
    }
    flags
}

impl Wishes {
    /// Reads chosen capabilities.
    pub fn read(members: &[(String, Json)]) -> Wishes {
        let mut wishes = Wishes::default();
        for (name, value) in members {
            match name.as_str() {
                "acceptInsecureCerts" => wishes.is_insecure = value.as_bool() == Some(true),
                "strictFileInteractability" => wishes.is_strict = value.as_bool() == Some(true),
                "webSocketUrl" => wishes.wants_socket = value.as_bool() == Some(true),
                "pageLoadStrategy" => wishes.strategy = value.as_str().map(str::to_owned),
                "timeouts" => {
                    let _ = wishes.timeouts.update(value);
                }
                "unhandledPromptBehavior" => wishes.prompts.given = value.clone(),
                "proxy" => {
                    wishes.flags.extend(proxy_flags(value));
                    wishes.proxy = value.clone();
                }
                "goog:chromeOptions" => wishes.read_options(value),
                _ => {}
            }
        }
        wishes
    }

    /// Reads the options of Chrome.
    fn read_options(&mut self, options: &Json) {
        let texts = |name: &str| {
            let items = options.get(name).items().iter();
            items.filter_map(|item| item.as_str().map(str::to_owned))
        };
        let flags = texts("args").map(|flag| match flag.starts_with("--") {
            true => flag,
            false => format!("--{}", flag.trim_start_matches('-')),
        });
        self.flags.extend(flags);
        self.extensions = texts("extensions").collect();
        self.device = options.get("mobileEmulation").clone();
        let folder = options.get("prefs").get("download.default_directory");
        let nested = options
            .get("prefs")
            .get("download")
            .get("default_directory");
        self.downloads = folder.as_str().or(nested.as_str()).map(str::to_owned);
    }

    /// Describes the capabilities of the session.
    pub fn show(&self, user_agent: &str) -> Json {
        object! {
            "acceptInsecureCerts": self.is_insecure,
            "browserName": "chrome",
            "browserVersion": VERSION,
            "chrome": object! { "chromedriverVersion": VERSION, "userDataDir": "" },
            "fedcm:accounts": true,
            "goog:processID": std::process::id(),
            "networkConnectionEnabled": false,
            "pageLoadStrategy": self.strategy.as_deref().unwrap_or("normal"),
            "platformName": std::env::consts::OS,
            "proxy": match &self.proxy {
                Json::Null => object! {},
                proxy => proxy.clone(),
            },
            "setWindowRect": true,
            "strictFileInteractability": self.is_strict,
            "timeouts": self.timeouts.show(),
            "unhandledPromptBehavior": self.prompts.show(),
            "userAgent": user_agent,
            "webauthn:extension:credBlob": true,
            "webauthn:extension:largeBlob": true,
            "webauthn:extension:minPinLength": true,
            "webauthn:extension:prf": true,
            "webauthn:virtualAuthenticators": true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{choose, fits_version};
    use json::Json;

    /// Chooses capabilities given as text. Returns the code of the failure.
    fn code(text: &str) -> Option<&'static str> {
        let params = Json::parse(&format!("{{\"capabilities\":{text}}}")).unwrap();
        choose(&params).err().map(|failure| failure.code)
    }

    #[test]
    fn capabilities_are_checked() {
        assert_eq!(code("{}"), None);
        assert_eq!(code(r#"{"firstMatch":[]}"#), Some("invalid argument"));
        let twice =
            r#"{"alwaysMatch":{"browserName":"chrome"},"firstMatch":[{"browserName":"chrome"}]}"#;
        assert_eq!(code(twice), Some("invalid argument"));
        let other = r#"{"alwaysMatch":{"browserName":"firefox"}}"#;
        assert_eq!(code(other), Some("session not created"));
        assert_eq!(
            code(r#"{"alwaysMatch":{"timeouts":{"script":2.5}}}"#),
            Some("invalid argument")
        );
    }

    #[test]
    fn versions_are_compared() {
        assert!(fits_version("151"));
        assert!(fits_version(">=100.2"));
        assert!(!fits_version("<151"));
    }
}
