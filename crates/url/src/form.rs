//! The `application/x-www-form-urlencoded` format.

use crate::percent::{self, Set};
use encoding::Encoding;

/// Reads names and values.
pub fn parse_form(text: &[u8]) -> Vec<(String, String)> {
    let decode = |part: &[u8]| {
        let spaced: Vec<u8> = part
            .iter()
            .map(|byte| if *byte == b'+' { b' ' } else { *byte })
            .collect();
        String::from_utf8_lossy(&percent::decode(&spaced)).into_owned()
    };
    text.split(|byte| *byte == b'&')
        .filter(|part| !part.is_empty())
        .map(|part| match part.iter().position(|byte| *byte == b'=') {
            Some(at) => (decode(&part[..at]), decode(&part[at + 1..])),
            None => (decode(part), String::new()),
        })
        .collect()
}

/// Writes names and values in an encoding.
pub fn serialize_form<'a>(
    pairs: impl IntoIterator<Item = (&'a str, &'a str)>,
    encoding: Encoding,
) -> String {
    let mut out = String::new();
    for (name, value) in pairs {
        if !out.is_empty() {
            out.push('&');
        }
        percent::encode_as(&mut out, name, encoding, Set::Form, true);
        out.push('=');
        percent::encode_as(&mut out, value, encoding, Set::Form, true);
    }
    out
}
