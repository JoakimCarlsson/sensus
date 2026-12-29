//! What programs learn about the browser and its network:
//! `navigator.userAgentData` and `navigator.connection`.

use crate::bind::{Class, call};
use crate::idl::Interface;
use crate::web::Web;
use js::value::{Result, Value};
use json::{Json, object};

/// What the browser says of the system in its name, as Chrome does, which does
/// not tell what the processor is.
pub const SYSTEM: &str = if cfg!(windows) {
    "Windows NT 10.0; Win64; x64"
} else if cfg!(target_os = "macos") {
    "Macintosh; Intel Mac OS X 10_15_7"
} else {
    "X11; Linux x86_64"
};

/// What `navigator.platform` tells.
pub const PLATFORM: &str = if cfg!(windows) {
    "Win32"
} else if cfg!(target_os = "macos") {
    "MacIntel"
} else {
    "Linux x86_64"
};

/// What the system is called.
const NAME: &str = if cfg!(windows) {
    "Windows"
} else if cfg!(target_os = "macos") {
    "macOS"
} else {
    "Linux"
};

/// Returns what a browser with a major version calls itself.
pub fn user_agent(major: &str) -> String {
    format!(
        "Mozilla/5.0 ({SYSTEM}) AppleWebKit/537.36 (KHTML, like Gecko) \
         HeadlessChrome/{major}.0.0.0 Safari/537.36"
    )
}

/// What the browser says about itself besides its name.
#[derive(Clone, Default)]
pub struct Hints {
    /// The names of the browser with their major versions.
    pub brands: Vec<(String, String)>,
    /// The names of the browser with their full versions.
    pub versions: Vec<(String, String)>,
    /// Whether it is for phones.
    pub is_mobile: bool,
    /// The system.
    pub platform: String,
    /// The version of the system.
    pub platform_version: String,
    /// The kind of processor.
    pub architecture: String,
    /// How many bits addresses have.
    pub bitness: String,
    /// The name of the phone.
    pub model: String,
    /// Whether it runs on a system with longer addresses than its own.
    pub is_inner: bool,
    /// The kinds of devices.
    pub forms: Vec<String>,
}

/// Writes names with versions.
fn list(brands: &[(String, String)]) -> Json {
    let shown = brands.iter().map(|(brand, version)| {
        object! { "brand": brand.clone(), "version": version.clone() }
    });
    Json::Array(shown.collect())
}

impl Hints {
    /// Returns the hints of a browser with a version.
    pub fn new(version: &str) -> Hints {
        let names = |chrome: &str, other: &str| {
            let all = [
                ("Chromium", chrome),
                ("HeadlessChrome", chrome),
                ("Not.A/Brand", other),
            ];
            all.map(|(name, version)| (name.to_owned(), version.to_owned()))
                .to_vec()
        };
        Hints {
            brands: names(version.split('.').next().unwrap_or(""), "99"),
            versions: names(version, "99.0.0.0"),
            platform: NAME.to_owned(),
            architecture: if cfg!(target_arch = "aarch64") {
                "arm"
            } else {
                "x86"
            }
            .to_owned(),
            bitness: "64".to_owned(),
            forms: vec!["Desktop".to_owned()],
            ..Hints::default()
        }
    }

    /// Returns what programs learn without asking for more.
    fn short(&self) -> Json {
        object! {
            "brands": list(&self.brands),
            "mobile": self.is_mobile,
            "platform": self.platform.clone(),
        }
    }

    /// Returns something programs have to ask for.
    fn find(&self, name: &str) -> Option<Json> {
        let latest = || self.versions.first().map_or("", |(_, version)| version);
        Some(match name {
            "architecture" => self.architecture.clone().into(),
            "bitness" => self.bitness.clone().into(),
            "formFactors" => {
                Json::Array(self.forms.iter().map(|form| form.clone().into()).collect())
            }
            "fullVersionList" => list(&self.versions),
            "model" => self.model.clone().into(),
            "platformVersion" => self.platform_version.clone().into(),
            "uaFullVersion" => latest().into(),
            "wow64" => self.is_inner.into(),
            _ => return None,
        })
    }
}

/// How fast a network is.
#[derive(Clone, Copy, Default)]
pub struct Speed {
    /// How long a server takes to answer, in milliseconds.
    pub wait: f64,
    /// How many bytes come in a second, if that is limited.
    pub bytes: Option<f64>,
}

impl Speed {
    /// Returns the kind of network that is as fast.
    fn kind(self) -> &'static str {
        match self.wait {
            wait if wait >= 2010.0 => "slow-2g",
            wait if wait >= 1420.0 => "2g",
            wait if wait >= 272.0 => "3g",
            _ => "4g",
        }
    }
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "Navigator WorkerNavigator",
        &[
            call("userAgentData", |web, this, _| {
                let interface = Interface::named("NavigatorUAData");
                web.kept(
                    this,
                    "userAgentData",
                    || Ok(web.new_platform(interface, ())),
                )
            }),
            call("connection", |web, this, _| {
                let interface = Interface::named("NetworkInformation");
                web.kept(this, "connection", || Ok(web.new_platform(interface, ())))
            }),
        ],
    ),
    (
        "NavigatorUAData",
        &[
            call("brands", |web, this, _| {
                web.kept(this, "brands", || {
                    let shown = web.parse_json(&list(&web.client.hints().brands).to_string())?;
                    let shown = shown.as_object().expect("it is a list");
                    for brand in shown.dense() {
                        web.freeze(brand.as_object().expect("it is a brand"));
                    }
                    web.freeze(shown);
                    Ok(shown)
                })
            }),
            call("mobile", |web, _, _| {
                Ok(web.client.hints().is_mobile.into())
            }),
            call("platform", |web, _, _| {
                Ok(web.text(&web.client.hints().platform))
            }),
            call("getHighEntropyValues", |web, _, args| {
                let hints = web.client.hints();
                let mut shown = hints.short();
                let names = args[0].as_object().expect("it is a list");
                for name in names.dense() {
                    let name = web.string(*name).to_string();
                    if let Some(value) = hints.find(&name) {
                        shown.set(&name, value);
                    }
                }
                let shown = web.parse_json(&shown.to_string());
                Ok(web.settled(shown).into())
            }),
            call("toJSON", |web, _, _| {
                web.parse_json(&web.client.hints().short().to_string())
            }),
        ],
    ),
    (
        "NetworkInformation",
        &[
            call("effectiveType", |web, _, _| {
                Ok(web.text(web.speed.get().kind()))
            }),
            call("rtt", |web, _, _| {
                let wait = (web.speed.get().wait / 50.0).round() * 50.0;
                Ok(Value::from(wait.min(3000.0)))
            }),
            call("downlink", downlink),
            call("saveData", |_, _, _| Ok(Value::FALSE)),
        ],
    ),
];

/// Returns how many millions of bits come in a second.
fn downlink(web: &Web, _: js::object::Obj, _: &[Value]) -> Result {
    let bytes = web.speed.get().bytes;
    let millions = bytes.map_or(10.0, |bytes| bytes * 8.0 / 1_000_000.0);
    Ok(Value::from(((millions * 20.0).round() / 20.0).min(10.0)))
}
