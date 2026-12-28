//! Which addresses a client means.

use crate::failure::{Failure, invalid};
use json::Json;
use url::Url;

/// Parts of an address, those that matter.
#[derive(Debug, Default, PartialEq)]
pub struct Pattern {
    /// The scheme.
    scheme: Option<String>,
    /// The host.
    host: Option<String>,
    /// The port, which is empty for the usual one.
    port: Option<String>,
    /// The path.
    path: Option<String>,
    /// The query with its question mark.
    query: Option<String>,
}

/// Takes backslashes out of a pattern.
fn unescape(text: &str) -> Result<String, Failure> {
    let mut plain = String::new();
    let mut is_escaped = false;
    for letter in text.chars() {
        if !is_escaped {
            if "()*{}".contains(letter) {
                return invalid("Forbidden characters");
            }
            if letter == '\\' {
                is_escaped = true;
                continue;
            }
        }
        plain.push(letter);
        is_escaped = false;
    }
    Ok(plain)
}

/// Reports whether addresses of a scheme have a host.
fn is_special(scheme: &str) -> bool {
    ["ftp", "file", "http", "https", "ws", "wss"].contains(&scheme)
}

/// Returns the query of an address with its question mark, or nothing.
fn query_of(url: &Url) -> String {
    let query = url.query().unwrap_or("");
    match query.is_empty() {
        true => String::new(),
        false => format!("?{query}"),
    }
}

/// Returns the port of an address, which is empty for the usual one.
fn port_of(url: &Url) -> String {
    url.port().map_or_else(String::new, |port| port.to_string())
}

/// Checks a host.
fn check_host(host: &str) -> Result<(), Failure> {
    let mut is_inside = false;
    for letter in host.chars() {
        match letter {
            '/' | '?' | '#' => return invalid("'/', '?', '#' are forbidden in hostname"),
            ':' if !is_inside => {
                return invalid("':' is only allowed inside brackets in hostname");
            }
            '[' => is_inside = true,
            ']' => is_inside = false,
            _ => {}
        }
    }
    Ok(())
}

impl Pattern {
    /// Reads what a client gave.
    ///
    /// # Errors
    ///
    /// Fails when it is no address.
    pub fn read(given: &Json) -> Result<Pattern, Failure> {
        let parse = |text: &str| match Url::parse(text, None) {
            Some(url) => Ok(url),
            None => invalid(format!("Invalid URL '{text}'")),
        };
        if given.get("type").as_str() == Some("string") {
            let url = parse(&unescape(given.get("pattern").as_str().unwrap_or(""))?)?;
            return Ok(Pattern {
                scheme: Some(url.scheme().to_owned()),
                host: Some(url.hostname()),
                port: Some(port_of(&url)),
                path: Some(url.path()),
                query: Some(query_of(&url)),
            });
        }
        let part = |name: &str| given.get(name).as_str().map(unescape).transpose();
        let scheme = part("protocol")?;
        let mut address = match &scheme {
            Some(scheme) if scheme.is_empty() => {
                return invalid("URL pattern must specify a protocol");
            }
            Some(scheme) => {
                let is_fine =
                    |byte: u8| byte.is_ascii_alphabetic() || (b'+'..=b'.').contains(&byte);
                if !scheme.bytes().all(is_fine) {
                    return invalid("Forbidden characters");
                }
                scheme.clone()
            }
            None => "http".to_owned(),
        };
        let own = address.to_ascii_lowercase();
        address.push(':');
        if is_special(&own) {
            address.push_str("//");
        }
        let host = part("hostname")?;
        match &host {
            None if own != "file" => address.push_str("placeholder"),
            None => {}
            Some(host) if host.is_empty() => {
                return invalid("URL pattern must specify a hostname");
            }
            Some(_) if own == "file" => {
                return invalid("URL pattern protocol cannot be 'file'");
            }
            Some(host) => {
                check_host(host)?;
                address.push_str(host);
            }
        }
        let port = part("port")?;
        if let Some(port) = &port {
            if port.is_empty() || !port.bytes().all(|byte| byte.is_ascii_digit()) {
                return invalid("URL pattern must specify a port");
            }
            address.push(':');
            address.push_str(port);
        }
        let path = part("pathname")?;
        if let Some(path) = &path {
            if path.contains(['#', '?']) {
                return invalid("Forbidden characters");
            }
            if !path.starts_with('/') {
                address.push('/');
            }
            address.push_str(path);
        }
        let query = part("search")?;
        if let Some(query) = &query {
            if query.contains('#') {
                return invalid("Forbidden characters");
            }
            if !query.starts_with('?') {
                address.push('?');
            }
            address.push_str(query);
        }
        let url = parse(&address)?;
        Ok(Pattern {
            scheme: scheme.map(|_| url.scheme().to_owned()),
            host: host.map(|_| url.hostname()),
            port: port.map(|_| port_of(&url)),
            path: path.map(|_| url.path()).filter(|path| !path.is_empty()),
            query: query.map(|_| query_of(&url)),
        })
    }

    /// Reports whether an address is meant.
    pub fn fits(&self, url: &Url) -> bool {
        let is_same = |wanted: &Option<String>, own: String| {
            wanted.as_ref().is_none_or(|wanted| *wanted == own)
        };
        is_same(&self.scheme, url.scheme().to_owned())
            && is_same(&self.host, url.hostname())
            && is_same(&self.port, port_of(url))
            && is_same(&self.path, url.path())
            && is_same(&self.query, query_of(url))
    }
}

#[cfg(test)]
mod tests {
    use super::Pattern;
    use json::Json;
    use url::Url;

    /// Reports whether a pattern given as JSON fits an address.
    fn fits(pattern: &str, address: &str) -> bool {
        let pattern = Pattern::read(&Json::parse(pattern).unwrap()).unwrap();
        pattern.fits(&Url::parse(address, None).unwrap())
    }

    #[test]
    fn only_given_parts_matter() {
        let pattern = r#"{"type":"pattern","hostname":"a.test"}"#;
        assert!(fits(pattern, "https://a.test:8000/x?y"));
        assert!(!fits(pattern, "https://b.test/"));
        assert!(fits(
            r#"{"type":"string","pattern":"http://a.test/x"}"#,
            "http://a.test:80/x#part"
        ));
    }

    #[test]
    fn mistakes_are_refused() {
        for given in [
            r#"{"type":"string","pattern":"*"}"#,
            r#"{"type":"pattern","protocol":""}"#,
            r#"{"type":"pattern","hostname":"a:b"}"#,
            r#"{"type":"pattern","port":"x"}"#,
        ] {
            assert!(
                Pattern::read(&Json::parse(given).unwrap()).is_err(),
                "{given}"
            );
        }
    }
}
