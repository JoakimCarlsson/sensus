//! Proxies.

use std::sync::Arc;
use url::Url;

/// How to talk to a proxy.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ProxyKind {
    /// Plain HTTP.
    Http,
    /// HTTP inside TLS.
    Https,
    /// SOCKS5; the proxy looks names up.
    Socks5,
}

/// A server that connects on our behalf.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Proxy {
    /// How to talk to it.
    pub kind: ProxyKind,
    /// Its host.
    pub host: String,
    /// Its port.
    pub port: u16,
    /// Name and password to sign in with.
    pub credentials: Option<(String, String)>,
    /// Hosts that are reached directly: names, suffixes that start with a dot
    /// or `*`, or `<local>` for names without dots.
    pub bypass: Vec<String>,
    /// The scheme of the addresses it is for, if not for all.
    pub only: Option<String>,
    /// The one to look at if it is not for an address.
    pub next: Option<Arc<Proxy>>,
}

ipc::pack_enum!(ProxyKind {
    0 => Http,
    1 => Https,
    2 => Socks5,
});
ipc::pack_struct!(Proxy {
    kind,
    host,
    port,
    credentials,
    bypass,
    only,
    next,
});

impl Proxy {
    /// Parses an address such as `socks5://name:password@host:1080`. The
    /// scheme defaults to `http`.
    pub fn parse(text: &str) -> Option<Proxy> {
        let text = text.trim();
        let (scheme, rest) = text.split_once("://").unwrap_or(("http", text));
        let (kind, port) = match scheme.to_ascii_lowercase().as_str() {
            "http" => (ProxyKind::Http, 80),
            "https" => (ProxyKind::Https, 443),
            "socks5" | "socks5h" | "socks" => (ProxyKind::Socks5, 1080),
            _ => return None,
        };
        let url = Url::parse(&format!("ws://{rest}"), None)?;
        let decode = |text: &str| {
            String::from_utf8_lossy(&url::percent_decode(text.as_bytes())).into_owned()
        };
        let explicit = rest
            .rsplit('@')
            .next()?
            .trim_end_matches('/')
            .ends_with(":80");
        Some(Proxy {
            kind,
            host: url.hostname(),
            port: url.port().unwrap_or(if explicit { 80 } else { port }),
            credentials: url
                .has_credentials()
                .then(|| (decode(url.username()), decode(url.password()))),
            bypass: Vec::new(),
            only: None,
            next: None,
        })
    }

    /// Parses rules as Chrome takes them, such as `http=host:80;socks=host:1`,
    /// or one address for all. Leaves out what makes no sense.
    pub fn parse_rules(text: &str) -> Option<Proxy> {
        let mut first = None;
        for rule in text.split(';').rev() {
            let (scheme, address) = match rule.split_once('=') {
                Some((scheme, address)) => (Some(scheme.trim()), address),
                None => (None, rule),
            };
            if let Some(proxy) = Proxy::parse(address) {
                first = Some(Proxy {
                    only: scheme
                        .filter(|scheme| *scheme != "socks")
                        .map(str::to_owned),
                    next: first.map(Arc::new),
                    ..proxy
                });
            }
        }
        first
    }

    /// Returns the one that takes requests to a port of a host, if one does.
    pub(crate) fn choose(
        self: &Arc<Self>,
        scheme: &str,
        host: &str,
        port: u16,
    ) -> Option<Arc<Proxy>> {
        let scheme = match scheme {
            "ws" => "http",
            "wss" => "https",
            scheme => scheme,
        };
        let mut all = std::iter::successors(Some(self), |proxy| proxy.next.as_ref());
        all.find(|proxy| proxy.only.as_deref().is_none_or(|only| only == scheme))
            .filter(|_| !self.bypasses(host, port))
            .cloned()
    }

    /// Reports whether a port of a host is reached directly.
    pub fn bypasses(&self, host: &str, port: u16) -> bool {
        self.bypass.iter().any(|rule| {
            let rule = rule.trim();
            let named = rule.rsplit_once(':').and_then(|(name, number)| {
                let is_whole = !name.contains(':') || name.ends_with(']');
                Some((name, number.parse::<u16>().ok().filter(|_| is_whole)?))
            });
            let (rule, wanted) = named.map_or((rule, port), |(name, number)| (name, number));
            wanted == port && fits_host(rule.trim_matches(['[', ']']), host)
        })
    }

    /// Returns the value of the `Proxy-Authorization` header.
    pub(crate) fn authorization(&self) -> Option<String> {
        let (name, password) = self.credentials.as_ref()?;
        Some(format!(
            "Basic {}",
            base64(format!("{name}:{password}").as_bytes())
        ))
    }
}

/// Reports whether a host is one a rule of a bypass list names.
fn fits_host(rule: &str, host: &str) -> bool {
    match rule {
        "" => false,
        "*" => true,
        "<local>" => !host.contains('.') && !host.contains(':'),
        rule => {
            let rule = rule.trim_start_matches('*');
            match rule.strip_prefix('.') {
                Some(domain) => {
                    host.eq_ignore_ascii_case(domain)
                        || (host.len() > rule.len()
                            && host[host.len() - rule.len()..].eq_ignore_ascii_case(rule))
                }
                None => host.eq_ignore_ascii_case(rule),
            }
        }
    }
}

/// Encodes bytes in Base64.
fn base64(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let mut group = [0; 4];
        group[1..=chunk.len()].copy_from_slice(chunk);
        let word = u32::from_be_bytes(group);
        for at in 0..4 {
            out.push(if at <= chunk.len() {
                char::from(DIGITS[(word >> (18 - 6 * at) & 63) as usize])
            } else {
                '='
            });
        }
    }
    out
}
