//! What clients pretend for the whole browser, for user contexts and for
//! windows. The closest one counts.

use json::{Json, object};
use std::collections::HashMap;

/// What is pretended for whom, by name.
pub struct Configs {
    /// For everybody.
    global: Json,
    /// For user contexts.
    users: HashMap<String, Json>,
    /// For windows.
    contexts: HashMap<String, Json>,
}

impl Default for Configs {
    fn default() -> Configs {
        Configs {
            global: object! {},
            users: HashMap::new(),
            contexts: HashMap::new(),
        }
    }
}

/// For whom something is pretended.
#[derive(Clone, Copy)]
pub enum Whom<'n> {
    /// Everybody.
    All,
    /// A user context.
    User(&'n str),
    /// A window.
    Context(&'n str),
}

/// Changes a member of an object, which is removed if there is no value.
fn change(config: &mut Json, name: &str, value: Json) {
    match (config, value) {
        (Json::Object(members), Json::Null) => members.retain(|(known, _)| known != name),
        (config, value) => config.set(name, value),
    }
}

impl Configs {
    /// Changes what is pretended. Nothing means that it is not anymore.
    pub fn set(&mut self, whom: Whom, name: &str, value: Json) {
        let config = match whom {
            Whom::All => &mut self.global,
            Whom::User(user) => {
                let entry = self.users.entry(user.to_owned());
                entry.or_insert_with(|| object! {})
            }
            Whom::Context(context) => {
                let entry = self.contexts.entry(context.to_owned());
                entry.or_insert_with(|| object! {})
            }
        };
        change(config, name, value);
    }

    /// Forgets what is pretended for single windows about something.
    pub fn forget_single(&mut self, name: &str) {
        for config in self.contexts.values_mut() {
            change(config, name, Json::Null);
        }
    }

    /// Forgets a window.
    pub fn forget(&mut self, context: &str) {
        self.contexts.remove(context);
    }

    /// Returns what counts for a window in a user context.
    pub fn active(&self, context: Option<&str>, user: &str) -> Json {
        let mut active = self.global.clone();
        let own = context.and_then(|context| self.contexts.get(context));
        for config in [self.users.get(user), own].into_iter().flatten() {
            for (name, value) in config.members() {
                if name != "extraHeaders" || active.get(name).is_null() {
                    active.set(name, value.clone());
                    continue;
                }
                let mut headers = active.get(name).clone();
                for (header, value) in value.members() {
                    headers.set(header, value.clone());
                }
                active.set(name, headers);
            }
        }
        active
    }
}

/// Returns how the screen is held in the words of the browser.
fn show_orientation(given: &Json) -> Json {
    let kind = given.get("type").as_str().unwrap_or("");
    let is_tall = given.get("natural").as_str() == Some("portrait");
    let (name, tall, wide) = match kind {
        "portrait-primary" => ("portraitPrimary", 0, 90),
        "landscape-primary" => ("landscapePrimary", 90, 0),
        "portrait-secondary" => ("portraitSecondary", 180, 270),
        _ => ("landscapeSecondary", 270, 180),
    };
    object! { "type": name, "angle": if is_tall { tall } else { wide } }
}

/// The settings that are told to the browser with one command.
const METRICS: &[&str] = &[
    "viewport",
    "devicePixelRatio",
    "screenOrientation",
    "screenArea",
    "scrollbarType",
    "viewportMeta",
];
/// The settings that change what the browser calls itself.
const AGENT: &[&str] = &["userAgent", "locale", "clientHints"];

/// Returns the commands that make the browser pretend what a configuration
/// says about some settings.
pub fn commands(config: &Json, names: &[&str]) -> Vec<(&'static str, Json)> {
    let mut commands = Vec::new();
    let has = |all: &[&str]| names.iter().any(|name| all.contains(name));
    if has(METRICS) {
        if METRICS.iter().all(|name| config.get(name).is_null()) {
            commands.push(("Emulation.clearDeviceMetricsOverride", object! {}));
        } else {
            let read = |of: &str, name: &str| config.get(of).get(name).as_f64().unwrap_or(0.0);
            let mut params = object! {
                "width": read("viewport", "width"),
                "height": read("viewport", "height"),
                "deviceScaleFactor": config.get("devicePixelRatio").as_f64().unwrap_or(0.0),
                "mobile": false,
                "scrollbarType": config.get("scrollbarType").as_str().unwrap_or("default"),
                "viewportMeta": match config.get("viewportMeta").as_bool() {
                    Some(true) => "enable",
                    _ => "default",
                },
            };
            if !config.get("screenOrientation").is_null() {
                let shown = show_orientation(config.get("screenOrientation"));
                params.set("screenOrientation", shown);
            }
            if !config.get("screenArea").is_null() {
                params.set("screenWidth", read("screenArea", "width"));
                params.set("screenHeight", read("screenArea", "height"));
            }
            commands.push(("Emulation.setDeviceMetricsOverride", params));
        }
    }
    if has(AGENT) {
        let hints = config.get("clientHints");
        let mut params = object! {
            "userAgent": config.get("userAgent").as_str().unwrap_or(""),
            "acceptLanguage": config.get("locale").as_str().unwrap_or(""),
        };
        if !hints.is_null() {
            params.set("userAgentMetadata", hints.clone());
            params.set("platform", hints.get("platform").as_str().unwrap_or(""));
        }
        commands.push(("Emulation.setUserAgentOverride", params));
    }
    for name in names {
        let value = config.get(name);
        let command = match *name {
            "locale" => {
                let locale = value.as_str().unwrap_or("");
                ("Emulation.setLocaleOverride", object! { "locale": locale })
            }
            "timezone" => {
                let zone = value.as_str().unwrap_or("");
                (
                    "Emulation.setTimezoneOverride",
                    object! { "timezoneId": zone },
                )
            }
            "geolocation" => match value {
                Json::Null => ("Emulation.clearGeolocationOverride", object! {}),
                value if value.get("type").as_str().is_some() => {
                    ("Emulation.setGeolocationOverride", object! {})
                }
                value => {
                    let mut params = value.clone();
                    if params.get("accuracy").is_null() {
                        params.set("accuracy", 1.0);
                    }
                    ("Emulation.setGeolocationOverride", params)
                }
            },
            "maxTouchPoints" => {
                let mut params = object! { "enabled": !value.is_null() };
                if !value.is_null() {
                    params.set("maxTouchPoints", value.clone());
                }
                ("Emulation.setTouchEmulationEnabled", params)
            }
            "mediaFeatures" => {
                let features = value.members().iter();
                let features = features.filter(|(_, value)| !value.is_null());
                let features = features.map(|(name, value)| {
                    let value = match value.as_str() {
                        Some(text) => text.to_owned(),
                        None => value.to_string(),
                    };
                    object! { "name": name.clone(), "value": value }
                });
                let params = object! { "features": Json::Array(features.collect()) };
                ("Emulation.setEmulatedMedia", params)
            }
            "networkConditions" => {
                let params = object! { "offline": !value.is_null() };
                ("Network.emulateNetworkConditions", params)
            }
            "scriptingEnabled" => {
                let is_off = value.as_bool() == Some(false);
                let params = object! { "value": is_off };
                ("Emulation.setScriptExecutionDisabled", params)
            }
            "extraHeaders" => {
                let headers = match value {
                    Json::Null => object! {},
                    headers => headers.clone(),
                };
                let params = object! { "headers": headers };
                ("Network.setExtraHTTPHeaders", params)
            }
            "acceptInsecureCerts" => {
                let params = object! { "ignore": value.as_bool() == Some(true) };
                ("Security.setIgnoreCertificateErrors", params)
            }
            "cacheBehavior" => {
                let params = object! { "cacheDisabled": value.as_str() == Some("bypass") };
                ("Network.setCacheDisabled", params)
            }
            _ => continue,
        };
        commands.push(command);
    }
    commands
}
