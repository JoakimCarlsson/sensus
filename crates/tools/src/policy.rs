//! What the tools may do, and the browser they do it with.

use crate::catalog::Tool;
use devtools::browser::{Browser, VERSION};
use page::Settings;
use std::path::PathBuf;
use std::sync::Arc;
use url::Url;

/// What the operator allows.
#[derive(Clone, Debug)]
pub struct Policy {
    /// The only origins pages may ask; empty for all.
    pub origins: Vec<String>,
    /// Whether pages may ask hosts in private networks.
    pub is_private: bool,
    /// Where downloads go, if they are kept.
    pub downloads: Option<PathBuf>,
    /// The start of the address of a search.
    pub search: String,
    /// The size of windows.
    pub size: (f64, f64),
    /// Environment variables that may be filled in, each on one origin.
    pub grants: Vec<(String, String)>,
    /// The tools that may be used; empty for all.
    pub allow: Vec<String>,
}

impl Default for Policy {
    fn default() -> Self {
        Policy {
            origins: Vec::new(),
            is_private: false,
            downloads: None,
            search: "https://duckduckgo.com/?q=".to_owned(),
            size: (800.0, 600.0),
            grants: Vec::new(),
            allow: Vec::new(),
        }
    }
}

/// Returns the origin of an address, or nothing if it is none.
pub fn origin_of(address: &str) -> String {
    Url::parse(address, None).map_or_else(String::new, |url| url.origin())
}

/// Reads an origin such as `https://shop.example`, with nothing after it.
///
/// # Errors
///
/// Fails when it is more or less than an origin.
fn parse_origin(text: &str) -> Result<String, String> {
    let fail = || {
        format!(
            "{text} is no exact origin: use one such as https://shop.example, without credentials, path, query or fragment"
        )
    };
    let url = Url::parse(text, None).ok_or_else(fail)?;
    let is_web = matches!(url.scheme(), "http" | "https" | "ws" | "wss");
    let is_bare = !url.has_credentials()
        && url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none();
    match is_web && is_bare {
        true => Ok(url.origin()),
        false => Err(fail()),
    }
}

/// Reports whether a host is this machine.
pub fn is_loopback(url: &Url) -> bool {
    let host = url.hostname();
    let host = host.trim_matches(['[', ']']);
    host == "localhost"
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback())
}

impl Policy {
    /// Takes an option of the command line that says what is allowed. `value`
    /// gives the value of an option that has one. Returns whether the option is
    /// one of these.
    ///
    /// # Errors
    ///
    /// Fails when the value is missing or wrong.
    pub fn option(
        &mut self,
        name: &str,
        value: &mut dyn FnMut() -> Result<String, String>,
    ) -> Result<bool, String> {
        match name {
            "--allow-private-networks" => self.is_private = true,
            "--allow-origin" => {
                if self.origins.len() >= 128 {
                    return Err("at most 128 allowed origins".to_owned());
                }
                self.origins.push(parse_origin(&value()?)?);
            }
            "--download-dir" => self.downloads = Some(value()?.into()),
            "--search-url" => {
                let prefix = value()?;
                if Url::parse(&prefix, None).is_none() {
                    return Err("--search-url needs an address".to_owned());
                }
                self.search = prefix;
            }
            "--window-size" => {
                let text = value()?;
                let sides = text.split_once(['x', ',']);
                let sides = sides.map(|(wide, high)| (wide.parse(), high.parse()));
                match sides {
                    Some((Ok(wide), Ok(high))) if wide >= 1.0 && high >= 1.0 => {
                        self.size = (wide, high);
                    }
                    _ => return Err("--window-size needs WIDTHxHEIGHT".to_owned()),
                }
            }
            "--tools" => {
                for name in value()?.split(',').map(str::trim) {
                    if Tool::named(name).is_none() {
                        return Err(format!("unknown tool: {name}"));
                    }
                    self.allow.push(name.to_owned());
                }
            }
            "--secret" => self.grant(&value()?)?,
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Grants a secret given as `NAME=https://site`.
    ///
    /// # Errors
    ///
    /// Fails when the form is wrong, the site is not safe or the variable is too
    /// short to be masked.
    fn grant(&mut self, text: &str) -> Result<(), String> {
        let (name, site) = text
            .split_once('=')
            .ok_or("use --secret NAME=https://site")?;
        let origin = parse_origin(site)?;
        let url = Url::parse(&origin, None).expect("it was parsed");
        if url.scheme() != "https" && !(url.scheme() == "http" && is_loopback(&url)) {
            return Err("a secret needs an HTTPS origin, or HTTP on loopback".to_owned());
        }
        let is_name = !name.is_empty()
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
        if !is_name {
            return Err("a secret is named like an environment variable".to_owned());
        }
        if std::env::var(name).is_ok_and(|value| !value.is_empty() && value.len() < 6) {
            return Err(format!("{name} is too short to be kept out of output"));
        }
        self.grants.push((name.to_owned(), origin));
        Ok(())
    }

    /// Reports whether a tool may be used.
    pub fn allows(&self, tool: &str) -> bool {
        self.allow.is_empty() || self.allow.iter().any(|known| known == tool)
    }

    /// Reports whether pages may ask an address.
    pub fn reaches(&self, address: &str) -> bool {
        self.origins.is_empty() || self.origins.contains(&origin_of(address))
    }
}

/// A browser and what may be done with it.
pub struct Engine {
    /// The browser.
    pub browser: Arc<Browser>,
    /// What is allowed.
    pub policy: Policy,
}

impl Engine {
    /// Starts a browser that keeps to a policy.
    pub fn new(policy: Policy) -> Arc<Engine> {
        let major = VERSION.split('.').next().unwrap_or_default();
        let origins = policy.origins.clone();
        let settings = Settings {
            config: net::Config::default(),
            user_agent: format!(
                "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) \
                 HeadlessChrome/{major}.0.0.0 Safari/537.36"
            ),
            language: "en-US,en;q=0.9".to_owned(),
            headers: Vec::new(),
            proxy: None,
            size: policy.size,
            insecure: false,
            private: policy.is_private,
            console: Arc::new(|_, _| {}),
            answer: Some(Arc::new(move |request: &web::fetching::Request| {
                let is_refused = match request.url.scheme() {
                    "http" | "https" | "ws" | "wss" => {
                        !origins.is_empty() && !origins.contains(&request.url.origin())
                    }
                    "file" => true,
                    _ => false,
                };
                is_refused.then(|| Err("net::ERR_BLOCKED_BY_CLIENT".to_owned()))
            })),
        };
        Arc::new(Engine {
            browser: Browser::new(settings, None),
            policy,
        })
    }
}
