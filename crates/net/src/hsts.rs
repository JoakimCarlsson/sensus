//! Hosts that asked to be reached only over encrypted connections.

use crate::{Head, Version};
use std::collections::HashMap;
use std::net::IpAddr;
use std::time::{Duration, Instant};
use url::Url;

/// The hosts that asked for it.
#[derive(Default)]
pub(crate) struct Hosts(HashMap<String, (Instant, bool)>);

impl Hosts {
    /// Notes what the answer to an encrypted request says in its
    /// `Strict-Transport-Security` header.
    pub(crate) fn note(&mut self, url: &Url, head: &Head) {
        let Some(value) = head.headers.get("strict-transport-security") else {
            return;
        };
        let host = url.hostname();
        if host.is_empty() || host.trim_matches(['[', ']']).parse::<IpAddr>().is_ok() {
            return;
        }
        let mut age = None;
        let mut with_subdomains = false;
        for part in value.split(';') {
            let (name, value) = part.split_once('=').unwrap_or((part, ""));
            match name.trim().to_ascii_lowercase().as_str() {
                "max-age" => age = value.trim().trim_matches('"').parse::<u64>().ok(),
                "includesubdomains" => with_subdomains = true,
                _ => {}
            }
        }
        let Some(age) = age else {
            return;
        };
        let until = Instant::now().checked_add(Duration::from_secs(age));
        match until.filter(|_| age > 0) {
            Some(until) => self.0.insert(host, (until, with_subdomains)),
            None => self.0.remove(&host),
        };
    }

    /// Reports whether a host, or a domain above it that speaks for it, asked
    /// for encryption.
    fn covers(&self, host: &str) -> bool {
        let mut rest = Some(host);
        let mut is_own = true;
        while let Some(name) = rest {
            let found = self.0.get(name);
            if found.is_some_and(|(until, below)| *until > Instant::now() && (is_own || *below)) {
                return true;
            }
            rest = name.split_once('.').map(|(_, above)| above);
            is_own = false;
        }
        false
    }

    /// Returns the redirect that stands in for a request over plain HTTP to a
    /// host that asked for encryption.
    pub(crate) fn upgrade(&self, url: &Url) -> Option<Head> {
        if url.scheme() != "http" || !self.covers(&url.hostname()) {
            return None;
        }
        let address = url.to_string();
        let location = format!("https{}", address.strip_prefix("http")?);
        let headers = [
            ("Location".to_owned(), location),
            ("Non-Authoritative-Reason".to_owned(), "HSTS".to_owned()),
        ];
        Some(Head {
            status: 307,
            reason: "Internal Redirect".to_owned(),
            headers: headers.into_iter().collect(),
            version: Version::Http11,
            remote: None,
            connection: (0, false),
            tls: None,
            timing: None,
            size: 0,
        })
    }
}
