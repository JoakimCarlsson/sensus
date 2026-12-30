//! Hashes that say what content must be.

use ring::digest;

/// Reports whether a response has what an address in a style asks for. What a
/// page may not see cannot be checked.
pub fn fits(asks: &css::asks::Asks, response: &crate::fetching::Response) -> bool {
    asks.integrity.as_ref().is_none_or(|expected| {
        expected.is_empty()
            || response.tainting != crate::fetching::Tainting::Opaque
                && is_intact(expected, &response.body)
    })
}

/// Reports whether content has one of the hashes a text names. A text without
/// any known hash fits everything.
pub fn is_intact(expected: &str, content: &[u8]) -> bool {
    let known = [
        ("sha512", &digest::SHA512),
        ("sha384", &digest::SHA384),
        ("sha256", &digest::SHA256),
    ];
    for (name, algorithm) in known {
        let mut hashes = expected
            .split_ascii_whitespace()
            .filter_map(|item| {
                let (kind, hash) = item.split_once('-')?;
                kind.eq_ignore_ascii_case(name).then_some(hash)
            })
            .map(|hash| hash.split('?').next().unwrap_or(hash))
            .peekable();
        if hashes.peek().is_none() {
            continue;
        }
        let actual = digest::digest(algorithm, content);
        return hashes.any(|hash| {
            let hash = hash.replace('-', "+").replace('_', "/");
            let bytes = crate::coding::from_base64(hash.as_bytes());
            bytes.is_some_and(|bytes| bytes == actual.as_ref())
        });
    }
    true
}
