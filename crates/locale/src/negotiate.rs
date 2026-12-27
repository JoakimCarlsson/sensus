//! Finding the languages there is data for.

use crate::data::shared;
use crate::tag::Tag;
use std::collections::HashSet;
use std::sync::OnceLock;

/// The language of programs that ask for none.
pub const DEFAULT: &str = "en-US";

/// Reports whether there is data for exactly this tag.
fn is_known(tag: &str) -> bool {
    static KNOWN: OnceLock<HashSet<&'static str>> = OnceLock::new();
    KNOWN
        .get_or_init(|| shared("tags").lines().collect())
        .contains(tag)
}

/// Returns the longest start of a tag that there is data for.
fn longest(tag: &str) -> Option<&str> {
    let mut at = tag;
    loop {
        if is_known(at) {
            return Some(at);
        }
        at = &at[..at.rfind('-')?];
    }
}

/// Returns the longest start of a tag that is a language of its own, also if it
/// only names the usual script or region.
pub fn available(tag: &Tag) -> Option<String> {
    if tag.language == "und" {
        return None;
    }
    let mut base = tag.base();
    loop {
        let name = base.to_string();
        if is_known(&name) {
            return Some(name);
        }
        if base.variants.pop().is_some() {
            continue;
        }
        if base.region.is_some() {
            let full = base.maximized();
            let mut plain = full.clone();
            plain.region = None;
            let usual = plain.maximized().region == full.region;
            if usual && longest(&plain.to_string()).is_some() {
                return Some(name);
            }
            base.region = None;
        } else if base.script.is_some() {
            base.script = None;
        } else {
            return None;
        }
    }
}

/// Reports whether there is data for a language, whatever the region.
pub fn is_supported(tag: &Tag) -> bool {
    longest(&tag.base().to_string()).is_some()
}

/// Returns the tag whose data to use for a language. A region can imply a
/// script: `zh-TW` is written like `zh-Hant`.
pub fn folder(tag: &Tag) -> String {
    let base = tag.base();
    let name = base.to_string();
    if is_known(&name) {
        return name;
    }
    if base.script.is_none() && base.region.is_some() {
        let full = base.maximized();
        let mut usual = base.clone();
        usual.region = None;
        if full.script != usual.maximized().script
            && let Some(found) = longest(&full.base().to_string())
        {
            return found.to_owned();
        }
    }
    longest(&name).unwrap_or("en").to_owned()
}
