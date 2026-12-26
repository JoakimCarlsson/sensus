//! Hosts: names and numeric addresses.

use crate::percent::{self, Set};
use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};

/// The host of an address.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Host {
    /// A domain name in ASCII.
    Domain(String),
    /// An IPv4 address.
    V4(Ipv4Addr),
    /// An IPv6 address.
    V6(Ipv6Addr),
    /// The host of a scheme the web does not know, percent-encoded.
    Opaque(String),
}

/// Reports whether a character may not stand in any host.
fn is_forbidden(c: char) -> bool {
    matches!(
        c,
        '\0' | '\t'
            | '\n'
            | '\r'
            | ' '
            | '#'
            | '/'
            | ':'
            | '<'
            | '>'
            | '?'
            | '@'
            | '['
            | '\\'
            | ']'
            | '^'
            | '|'
    )
}

impl Host {
    /// Parses a host. `special` says whether the scheme is the web's own.
    pub(crate) fn parse(text: &str, special: bool) -> Option<Host> {
        if let Some(rest) = text.strip_prefix('[') {
            return parse_v6(rest.strip_suffix(']')?).map(Host::V6);
        }
        if !special {
            if text.chars().any(is_forbidden) {
                return None;
            }
            let mut out = String::new();
            percent::encode(&mut out, text, Set::Control);
            return Some(Host::Opaque(out));
        }
        let decoded = percent::decode(text.as_bytes());
        let domain = unicode::domain_to_ascii(&String::from_utf8_lossy(&decoded))?;
        let bad = |c: char| is_forbidden(c) || c <= '\x1f' || c == '%' || c == '\x7f';
        if domain.is_empty() || domain.chars().any(bad) {
            return None;
        }
        if ends_in_number(&domain) {
            return parse_v4(&domain).map(Host::V4);
        }
        Some(Host::Domain(domain))
    }

    /// Reports whether this is the empty host.
    pub fn is_empty(&self) -> bool {
        matches!(self, Host::Domain(name) | Host::Opaque(name) if name.is_empty())
    }

    /// Returns the domain name, if the host is one.
    pub fn domain(&self) -> Option<&str> {
        match self {
            Host::Domain(name) => Some(name),
            _ => None,
        }
    }
}

/// Reports whether the last label looks like a number.
fn ends_in_number(domain: &str) -> bool {
    let trimmed = domain.strip_suffix('.').unwrap_or(domain);
    let last = trimmed.rsplit('.').next().unwrap_or_default();
    !last.is_empty() && (last.bytes().all(|byte| byte.is_ascii_digit()) || number(last).is_some())
}

/// Reads a decimal, octal or hexadecimal number.
fn number(text: &str) -> Option<u64> {
    let (digits, radix) =
        if let Some(rest) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
            (rest, 16)
        } else if text.len() > 1 && text.starts_with('0') {
            (&text[1..], 8)
        } else {
            (text, 10)
        };
    if text.is_empty() {
        return None;
    }
    digits.chars().try_fold(0u64, |value, c| {
        let digit = c.to_digit(radix)?;
        Some(
            value
                .saturating_mul(radix.into())
                .saturating_add(digit.into()),
        )
    })
}

/// Reads an IPv4 address of one to four numbers.
fn parse_v4(text: &str) -> Option<Ipv4Addr> {
    let text = text.strip_suffix('.').unwrap_or(text);
    let parts: Vec<u64> = text.split('.').map(number).collect::<Option<_>>()?;
    let (last, first) = parts.split_last()?;
    if parts.len() > 4 || first.iter().any(|part| *part > 255) {
        return None;
    }
    if *last >= 256u64.pow(5 - parts.len() as u32) {
        return None;
    }
    let address = first
        .iter()
        .enumerate()
        .fold(*last, |sum, (at, part)| sum + (part << (8 * (3 - at))));
    Some(Ipv4Addr::from(address as u32))
}

/// Reads an IPv6 address without its brackets.
fn parse_v6(text: &str) -> Option<Ipv6Addr> {
    let bytes = text.as_bytes();
    let mut pieces = [0u16; 8];
    let mut count = 0;
    let mut gap = None;
    let mut at = 0;
    if bytes.first() == Some(&b':') {
        if bytes.get(1) != Some(&b':') {
            return None;
        }
        at = 2;
        gap = Some(0);
    }
    while at < bytes.len() {
        if count == 8 {
            return None;
        }
        if bytes[at] == b':' {
            if gap.is_some() {
                return None;
            }
            at += 1;
            gap = Some(count);
            continue;
        }
        let start = at;
        let mut value = 0u16;
        while at - start < 4
            && let Some(digit) = bytes.get(at).and_then(|byte| (*byte as char).to_digit(16))
        {
            value = value * 16 + digit as u16;
            at += 1;
        }
        match bytes.get(at) {
            Some(b'.') => {
                if at == start || count > 6 {
                    return None;
                }
                let [a, b, c, d] = dotted(&text[start..])?;
                pieces[count] = u16::from_be_bytes([a, b]);
                pieces[count + 1] = u16::from_be_bytes([c, d]);
                count += 2;
                break;
            }
            Some(b':') => {
                at += 1;
                if at == bytes.len() {
                    return None;
                }
            }
            Some(_) => return None,
            None => {}
        }
        pieces[count] = value;
        count += 1;
    }
    match gap {
        Some(_) if count == 8 => return None,
        Some(gap) => {
            pieces.copy_within(gap..count, 8 - (count - gap));
            pieces[gap..8 - (count - gap)].fill(0);
        }
        None if count != 8 => return None,
        None => {}
    }
    Some(Ipv6Addr::from(pieces))
}

/// Reads the IPv4 address at the end of an IPv6 address.
fn dotted(text: &str) -> Option<[u8; 4]> {
    let mut out = [0; 4];
    let mut parts = text.split('.');
    for slot in &mut out {
        let part = parts.next()?;
        let plain = part.bytes().all(|byte| byte.is_ascii_digit());
        if !plain || (part.len() > 1 && part.starts_with('0')) {
            return None;
        }
        *slot = part.parse().ok()?;
    }
    parts.next().is_none().then_some(out)
}

impl fmt::Display for Host {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Host::Domain(name) | Host::Opaque(name) => f.write_str(name),
            Host::V4(address) => write!(f, "{address}"),
            Host::V6(address) => {
                f.write_str("[")?;
                write_v6(f, address.segments())?;
                f.write_str("]")
            }
        }
    }
}

/// Writes an IPv6 address with its longest run of zeros left out.
fn write_v6(f: &mut fmt::Formatter<'_>, pieces: [u16; 8]) -> fmt::Result {
    let (mut start, mut length) = (8, 1);
    let mut at = 0;
    while at < 8 {
        let run = pieces[at..].iter().take_while(|piece| **piece == 0).count();
        if run > length {
            (start, length) = (at, run);
        }
        at += run.max(1);
    }
    let mut at = 0;
    while at < 8 {
        if at == start {
            f.write_str(if at == 0 { "::" } else { ":" })?;
            at += length;
            continue;
        }
        write!(f, "{:x}", pieces[at])?;
        at += 1;
        if at < 8 {
            f.write_str(":")?;
        }
    }
    Ok(())
}
