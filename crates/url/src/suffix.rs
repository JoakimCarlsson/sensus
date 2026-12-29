//! Domains under which people register names, for cookies and sites.

/// Rules of the public suffix list, sorted; see `tools/suffixes.py`.
static RULES: &str = include_str!("suffixes.txt");

/// Finds a rule in the list.
fn contains(rule: &str) -> bool {
    let bytes = RULES.as_bytes();
    let (mut low, mut high) = (0, bytes.len());
    while low < high {
        let middle = (low + high) / 2;
        let start = bytes[low..middle]
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(low, |at| low + at + 1);
        let end = bytes[middle..]
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(bytes.len(), |at| middle + at);
        match rule.cmp(&RULES[start..end]) {
            std::cmp::Ordering::Equal => return true,
            std::cmp::Ordering::Less => high = start,
            std::cmp::Ordering::Greater => low = end + 1,
        }
    }
    false
}

/// Returns the part of a domain name under which names are registered, such as
/// `co.uk`.
pub fn public_suffix(domain: &str) -> &str {
    let mut rest = domain;
    loop {
        let parent = rest.split_once('.').map(|(_, parent)| parent);
        if contains(&format!("!{rest}")) {
            return parent.unwrap_or(rest);
        }
        if contains(rest) {
            return rest;
        }
        let Some(parent) = parent else {
            return rest;
        };
        if contains(&format!("*.{parent}")) {
            return rest;
        }
        rest = parent;
    }
}

/// Reports whether the name of a host is an address: only those end with a
/// number or a bracket.
fn is_address(host: &str) -> bool {
    let last = host.rsplit('.').next().unwrap_or(host);
    host.ends_with(']') || !last.is_empty() && last.bytes().all(|byte| byte.is_ascii_digit())
}

/// Returns the part of a domain name that somebody registered, or `None` when
/// the name is itself a public suffix or an address.
pub fn registrable_domain(domain: &str) -> Option<&str> {
    if is_address(domain) {
        return None;
    }
    let suffix = public_suffix(domain);
    let before = domain.len().checked_sub(suffix.len() + 1)?;
    let start = domain[..before].rfind('.').map_or(0, |at| at + 1);
    Some(&domain[start..])
}
