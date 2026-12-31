//! Cookies, as RFC 6265bis describes them.

use crate::parse_date;
use std::time::{SystemTime, UNIX_EPOCH};
use url::{Host, Url, public_suffix, registrable_domain};

/// The longest life of a cookie in seconds.
const LONGEST_LIFE: i64 = 400 * 86400;
/// The largest name and value together.
const MOST_BYTES: usize = 4096;
/// Cookies kept for one domain.
const PER_DOMAIN: usize = 180;

/// When a cookie is sent with requests from other sites.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum SameSite {
    /// Nothing was said; treated as `Lax`.
    Unset,
    /// Always.
    None,
    /// Only when a page is opened.
    Lax,
    /// Never.
    Strict,
}

impl SameSite {
    /// Parses the value of the attribute.
    pub fn parse(text: &str) -> SameSite {
        match text.to_ascii_lowercase().as_str() {
            "none" => SameSite::None,
            "lax" => SameSite::Lax,
            "strict" => SameSite::Strict,
            _ => SameSite::Unset,
        }
    }
}

/// How a request relates to the site of the page that makes it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SiteContext {
    /// Both are the same site.
    Same,
    /// Another site opens a page with a safe method.
    CrossNavigation,
    /// Another site loads something.
    Cross,
}

/// The pages around a partitioned cookie or around what asks for one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Partition {
    /// The site of the outermost page: its scheme and registrable domain.
    pub top: String,
    /// Whether something of another site stands between that page and here.
    pub is_cross: bool,
}

impl Partition {
    /// Returns the partition of what is at `url`. `around` names the site of
    /// the outermost page and says whether a page of another site is around
    /// what asks; without it `url` is the outermost page itself.
    pub fn new(around: Option<(&str, bool)>, url: &Url) -> Partition {
        let Some((top, is_cross)) = around else {
            return Partition {
                top: site_of(url),
                is_cross: false,
            };
        };
        let is_near = Url::parse(top, None).is_some_and(|top| is_same_site(&top, url));
        Partition {
            top: top.to_owned(),
            is_cross: is_cross || !is_near,
        }
    }
}

/// Returns the site of an address as partitions name it.
fn site_of(url: &Url) -> String {
    let scheme = match url.scheme() {
        "ws" => "http",
        "wss" => "https",
        scheme => scheme,
    };
    let host = url.hostname();
    let domain = registrable_domain(&host).unwrap_or(&host);
    format!("{scheme}://{domain}")
}

/// A cookie.
#[derive(Clone, Debug, PartialEq)]
pub struct Cookie {
    /// The name.
    pub name: String,
    /// The value.
    pub value: String,
    /// The host or domain, without a dot in front.
    pub domain: String,
    /// Whether only that host gets the cookie, not the ones below it.
    pub host_only: bool,
    /// The path the cookie is for.
    pub path: String,
    /// Whether the cookie needs an encrypted connection.
    pub secure: bool,
    /// Whether scripts cannot see the cookie.
    pub http_only: bool,
    /// When it is sent to other sites.
    pub same_site: SameSite,
    /// When it ends in seconds since the epoch; `None` for the session.
    pub expires: Option<f64>,
    /// The pages a partitioned cookie is for; `None` if it is for all.
    pub partition: Option<Partition>,
    /// Whether nobody knows if the connection it came over was encrypted.
    pub is_sourceless: bool,
    /// Counts up with every new cookie.
    created: u64,
}

ipc::pack_enum!(SameSite {
    0 => Unset,
    1 => None,
    2 => Lax,
    3 => Strict,
});
ipc::pack_struct!(Partition { top, is_cross });
ipc::pack_struct!(Cookie {
    name,
    value,
    domain,
    host_only,
    path,
    secure,
    http_only,
    same_site,
    expires,
    partition,
    is_sourceless,
    created,
});
ipc::pack_struct!(Jar {
    cookies,
    count,
    strict
});

/// Returns the current time in seconds since the epoch.
fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |time| time.as_secs_f64())
}

/// Returns the path cookies get when they do not name one.
fn default_path(url: &Url) -> String {
    let path = url.path();
    match path.rfind('/') {
        None | Some(0) => "/".into(),
        Some(end) => path[..end].into(),
    }
}

/// Reports whether `host` is `domain` or below it.
fn domain_matches(host: &str, domain: &str) -> bool {
    host == domain
        || (host.len() > domain.len()
            && host.ends_with(domain)
            && host.as_bytes()[host.len() - domain.len() - 1] == b'.')
}

/// Reports whether a cookie for `cookie` is sent to `path`.
fn path_matches(path: &str, cookie: &str) -> bool {
    path.strip_prefix(cookie)
        .is_some_and(|rest| rest.is_empty() || cookie.ends_with('/') || rest.starts_with('/'))
}

/// Reports whether secure cookies may be used with an address.
fn is_trustworthy(url: &Url) -> bool {
    let host = url.hostname();
    matches!(url.scheme(), "https" | "wss")
        || host == "localhost"
        || host.ends_with(".localhost")
        || host == "127.0.0.1"
        || host == "[::1]"
}

impl Cookie {
    /// Parses the value of a `Set-Cookie` header, or what a script assigned to
    /// `document.cookie`. Returns nothing if the cookie must be ignored.
    pub fn parse(text: &str, url: &Url, from_script: bool, context: SiteContext) -> Option<Cookie> {
        let is_control = |c: char| (c < ' ' && c != '\t') || c == '\x7f';
        if text.contains(is_control) {
            return None;
        }
        let mut parts = text.split(';');
        let pair = parts.next()?;
        let (name, value) = pair.split_once('=').unwrap_or(("", pair));
        let (name, value) = (
            name.trim_matches([' ', '\t']),
            value.trim_matches([' ', '\t']),
        );
        if (name.is_empty() && value.is_empty()) || name.len() + value.len() > MOST_BYTES {
            return None;
        }
        let host = url.hostname();
        let mut cookie = Cookie {
            name: name.into(),
            value: value.into(),
            domain: host.clone(),
            host_only: true,
            path: default_path(url),
            secure: false,
            http_only: false,
            same_site: SameSite::Unset,
            expires: None,
            partition: None,
            is_sourceless: false,
            created: 0,
        };
        let (mut domain, mut max_age, mut partitioned) = (String::new(), None, false);
        let mut has_path = false;
        for part in parts {
            let (key, value) = part.split_once('=').unwrap_or((part, ""));
            let value = value.trim_matches([' ', '\t']);
            if value.len() > 1024 {
                continue;
            }
            match key.trim_matches([' ', '\t']).to_ascii_lowercase().as_str() {
                "expires" => {
                    if let Some(date) = parse_date(value) {
                        cookie.expires = Some((date as f64).min(now() + LONGEST_LIFE as f64));
                    }
                }
                "max-age" => {
                    let digits = value.strip_prefix('-').unwrap_or(value);
                    if !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()) {
                        let large = if value.starts_with('-') {
                            -1
                        } else {
                            LONGEST_LIFE
                        };
                        max_age = Some(value.parse().unwrap_or(large).min(LONGEST_LIFE));
                    }
                }
                "domain" => {
                    domain = value
                        .strip_prefix('.')
                        .unwrap_or(value)
                        .to_ascii_lowercase();
                }
                "path" => {
                    has_path = value.starts_with('/');
                    cookie.path = if has_path {
                        value.into()
                    } else {
                        default_path(url)
                    };
                }
                "secure" => cookie.secure = true,
                "httponly" => cookie.http_only = true,
                "samesite" => cookie.same_site = SameSite::parse(value),
                "partitioned" => partitioned = true,
                _ => {}
            }
        }
        if let Some(age) = max_age {
            cookie.expires = Some(if age <= 0 { 0.0 } else { now() + age as f64 });
        }
        if !domain.is_empty() {
            cookie.set_domain(&domain, url)?;
        }
        if partitioned && cookie.secure {
            cookie.partition = Some(Partition::new(None, url));
        }
        if !has_path && cookie.is_host_prefixed() {
            return None;
        }
        cookie
            .is_acceptable(url, from_script, context)
            .then_some(cookie)
    }

    /// Reports whether the name starts with `__Host-`, which asks for a path of
    /// `/` that was written out.
    fn is_host_prefixed(&self) -> bool {
        self.name
            .get(..7)
            .is_some_and(|start| start.eq_ignore_ascii_case("__Host-"))
    }

    /// Puts a cookie that asked to be partitioned among the pages it was set
    /// among. Others stay as they are.
    pub fn partition_as(&mut self, partition: &Partition) {
        if self.partition.is_some() {
            self.partition = Some(partition.clone());
        }
    }

    /// Lets hosts below a domain have the cookie. Returns nothing if the
    /// address does not belong to it.
    fn set_domain(&mut self, domain: &str, url: &Url) -> Option<()> {
        let domain = match Url::parse(&format!("http://{domain}/"), None)?.host() {
            Some(Host::Domain(domain)) => domain.to_string(),
            _ if domain == self.domain => return Some(()),
            _ => return None,
        };
        let is_name = url.host().and_then(Host::domain).is_some();
        if public_suffix(&domain) == domain && domain != "localhost" {
            return (domain == self.domain).then_some(());
        }
        if !domain_matches(&self.domain, &domain) || (!is_name && domain != self.domain) {
            return None;
        }
        self.domain = domain;
        self.host_only = false;
        Some(())
    }

    /// Checks the rules about prefixes, encryption and sites.
    fn is_acceptable(&self, url: &Url, from_script: bool, context: SiteContext) -> bool {
        let starts = |text: &str, prefix: &str| {
            text.get(..prefix.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
        };
        if self.name.is_empty()
            && ["__Secure-", "__Host-", "__Http-", "__Host-Http-"]
                .iter()
                .any(|prefix| starts(&self.value, prefix))
        {
            return false;
        }
        if self.secure && !is_trustworthy(url) {
            return false;
        }
        if self.http_only && from_script {
            return false;
        }
        let host = starts(&self.name, "__Host-");
        if (starts(&self.name, "__Secure-") || host || starts(&self.name, "__Http-"))
            && !self.secure
        {
            return false;
        }
        if host && (!self.host_only || self.path != "/") {
            return false;
        }
        if (starts(&self.name, "__Http-") || starts(&self.name, "__Host-Http-")) && !self.http_only
        {
            return false;
        }
        if self.same_site == SameSite::None && !self.secure {
            return false;
        }
        context != SiteContext::Cross || self.same_site == SameSite::None
    }

    /// Creates a cookie from parts that were checked elsewhere.
    pub fn new(name: &str, value: &str, domain: &str, path: &str) -> Cookie {
        let domain = domain.to_ascii_lowercase();
        Cookie {
            name: name.into(),
            value: value.into(),
            host_only: !domain.starts_with('.'),
            domain: domain.trim_start_matches('.').into(),
            path: if path.is_empty() { "/" } else { path }.into(),
            secure: false,
            http_only: false,
            same_site: SameSite::Unset,
            expires: None,
            partition: None,
            is_sourceless: false,
            created: 0,
        }
    }

    /// Reports whether the cookie is over.
    fn is_expired(&self, now: f64) -> bool {
        self.expires.is_some_and(|expires| expires <= now)
    }

    /// Reports whether both are the same cookie, perhaps with other values.
    fn replaces(&self, other: &Cookie) -> bool {
        self.name == other.name
            && self.domain == other.domain
            && self.host_only == other.host_only
            && self.path == other.path
            && self.partition == other.partition
    }

    /// Reports whether the cookie belongs to an address, apart from sites.
    pub fn is_for(&self, url: &Url) -> bool {
        let host = url.hostname();
        let host_fits = if self.host_only {
            host == self.domain
        } else {
            domain_matches(&host, &self.domain)
        };
        host_fits && path_matches(&url.path(), &self.path) && (!self.secure || is_trustworthy(url))
    }
}

/// All cookies of a browsing profile, and the hosts that want no other than
/// encrypted connections.
#[derive(Clone, Default, Debug)]
pub struct Jar {
    /// The cookies in no particular order.
    cookies: Vec<Cookie>,
    /// Number of cookies stored so far.
    count: u64,
    /// Those hosts, whether hosts below them want that too, and until when.
    strict: Vec<(String, bool, f64)>,
}

impl Jar {
    /// Stores a cookie, or removes the one it replaces when it is over.
    /// Returns whether anything changed. Scripts cannot replace cookies they
    /// cannot see, and a cookie for all sites must need encryption.
    pub fn store(&mut self, mut cookie: Cookie, from_script: bool) -> bool {
        if cookie.same_site == SameSite::None && !cookie.secure {
            return false;
        }
        let time = now();
        self.count += 1;
        cookie.created = self.count;
        let old = self.cookies.iter().position(|old| cookie.replaces(old));
        if let Some(at) = old {
            if from_script && self.cookies[at].http_only {
                return false;
            }
            cookie.created = self.cookies[at].created;
            self.cookies.swap_remove(at);
        }
        if cookie.is_expired(time) {
            return old.is_some();
        }
        let domain = cookie.domain.clone();
        self.cookies.push(cookie);
        let same = |cookie: &&Cookie| cookie.domain == domain;
        if self.cookies.iter().filter(same).count() > PER_DOMAIN {
            let oldest = self
                .cookies
                .iter()
                .filter(same)
                .map(|cookie| cookie.created)
                .min();
            self.cookies.retain(|cookie| Some(cookie.created) != oldest);
        }
        true
    }

    /// Returns the cookies for a request in the order they are sent.
    /// Partitioned cookies are only among them in their own partition.
    pub fn matching(
        &self,
        url: &Url,
        for_script: bool,
        context: SiteContext,
        partition: &Partition,
    ) -> Vec<&Cookie> {
        let time = now();
        let mut found: Vec<&Cookie> = self
            .cookies
            .iter()
            .filter(|cookie| {
                !cookie.is_expired(time)
                    && !(for_script && cookie.http_only)
                    && cookie.is_for(url)
                    && cookie.partition.as_ref().is_none_or(|own| own == partition)
                    && match context {
                        SiteContext::Same => true,
                        SiteContext::CrossNavigation => cookie.same_site != SameSite::Strict,
                        SiteContext::Cross => cookie.same_site == SameSite::None,
                    }
            })
            .collect();
        found.sort_by_key(|cookie| (std::cmp::Reverse(cookie.path.len()), cookie.created));
        found
    }

    /// Returns the value of the `Cookie` header, empty for no cookies.
    pub fn header(
        &self,
        url: &Url,
        for_script: bool,
        context: SiteContext,
        partition: &Partition,
    ) -> String {
        let mut out = String::new();
        for cookie in self.matching(url, for_script, context, partition) {
            if !out.is_empty() {
                out.push_str("; ");
            }
            if !cookie.name.is_empty() {
                out.push_str(&cookie.name);
                out.push('=');
            }
            out.push_str(&cookie.value);
        }
        out
    }

    /// Returns all cookies that are not over, the oldest first.
    pub fn all(&self) -> Vec<&Cookie> {
        let time = now();
        let mut found: Vec<&Cookie> = self
            .cookies
            .iter()
            .filter(|cookie| !cookie.is_expired(time))
            .collect();
        found.sort_by_key(|cookie| cookie.created);
        found
    }

    /// Removes the cookies for which `remove` holds.
    pub fn remove(&mut self, remove: impl Fn(&Cookie) -> bool) {
        self.cookies.retain(|cookie| !remove(cookie));
    }

    /// Notes what a host says in a `Strict-Transport-Security` header.
    pub fn note_strict(&mut self, host: &str, text: &str) {
        let parts = || text.split(';').map(|part| part.trim().to_ascii_lowercase());
        let age = parts().find_map(|part| {
            let age = part.strip_prefix("max-age=")?.trim_matches('"').parse();
            age.ok()
        });
        let Some(age): Option<f64> = age else { return };
        if host.parse::<std::net::IpAddr>().is_ok() || host.starts_with('[') {
            return;
        }
        self.strict.retain(|(known, ..)| known != host);
        if age > 0.0 {
            let is_wide = parts().any(|part| part == "includesubdomains");
            self.strict.push((host.to_owned(), is_wide, now() + age));
        }
    }

    /// Reports whether a host wants no other than encrypted connections.
    pub fn is_strict(&self, host: &str) -> bool {
        self.strict.iter().any(|(known, is_wide, end)| {
            *end > now() && (known == host || *is_wide && domain_matches(host, known))
        })
    }
}

/// Reports whether two addresses belong to the same site, encryption included.
pub(crate) fn is_same_site(first: &Url, second: &Url) -> bool {
    let secure = |url: &Url| matches!(url.scheme(), "https" | "wss");
    let (one, other) = (first.hostname(), second.hostname());
    secure(first) == secure(second)
        && (one == other
            || registrable_domain(&one)
                .is_some_and(|domain| registrable_domain(&other) == Some(domain)))
}

impl SiteContext {
    /// Works out the context of a request from the page that makes it. A
    /// request without a page counts as made by the user.
    pub fn new(page: Option<&Url>, target: &Url, navigation: bool) -> SiteContext {
        match page {
            Some(page) if !is_same_site(page, target) => {
                if navigation {
                    SiteContext::CrossNavigation
                } else {
                    SiteContext::Cross
                }
            }
            _ => SiteContext::Same,
        }
    }
}
