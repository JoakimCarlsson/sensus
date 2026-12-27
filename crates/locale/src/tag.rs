//! Tags for languages, such as `zh-Hant-TW-u-ca-roc`.

use crate::data::{find, likely, shared};
use std::fmt;

/// A tag for a language as people of a region write it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tag {
    /// The language in lower case, `und` if it is not known.
    pub language: String,
    /// The script such as `Latn`.
    pub script: Option<String>,
    /// The region such as `SE` or `419`.
    pub region: Option<String>,
    /// Variants in lower case, sorted once the tag is canonical.
    pub variants: Vec<String>,
    /// Words of the extension `u` that belong to no key.
    pub attributes: Vec<String>,
    /// Keys of the extension `u` with their types, sorted.
    pub keywords: Vec<(String, String)>,
    /// The extension `t`: a tag and fields with their values.
    transform: Option<Box<Transform>>,
    /// Other extensions, sorted.
    others: Vec<(char, String)>,
    /// What comes after `x`.
    private: Option<String>,
}

/// The extension that tells how a text was changed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Transform {
    /// The language it was changed from.
    source: Option<Tag>,
    /// Fields with their values, sorted.
    fields: Vec<(String, String)>,
}

/// Reports whether a part has a length in a range and only letters.
fn is_alpha(part: &str, least: usize, most: usize) -> bool {
    (least..=most).contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_alphabetic())
}

/// Reports whether a part has a length in a range and only letters and digits.
fn is_word(part: &str, least: usize, most: usize) -> bool {
    (least..=most).contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

/// Reports whether a part is a language.
pub fn is_language(part: &str) -> bool {
    is_alpha(part, 2, 3) || is_alpha(part, 5, 8)
}

/// Reports whether a part is a script.
pub fn is_script(part: &str) -> bool {
    is_alpha(part, 4, 4)
}

/// Reports whether a part is a region.
pub fn is_region(part: &str) -> bool {
    is_alpha(part, 2, 2) || part.len() == 3 && part.bytes().all(|byte| byte.is_ascii_digit())
}

/// Reports whether a part is a variant.
pub fn is_variant(part: &str) -> bool {
    is_word(part, 5, 8) || is_word(part, 4, 4) && part.as_bytes()[0].is_ascii_digit()
}

/// Reports whether a text is a type of a key: words of three to eight letters
/// or digits.
pub fn is_type(text: &str) -> bool {
    text.split('-').all(|part| is_word(part, 3, 8))
}

/// Reports whether a part is a field of the extension `t`.
fn is_field(part: &str) -> bool {
    let bytes = part.as_bytes();
    bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1].is_ascii_digit()
}

/// Reports whether a part is a key of the extension `u`.
pub fn is_key(part: &str) -> bool {
    let bytes = part.as_bytes();
    bytes.len() == 2 && bytes[0].is_ascii_alphanumeric() && bytes[1].is_ascii_alphabetic()
}

/// Returns a text with its first letter in upper case.
fn titled(text: &str) -> String {
    let mut text = text.to_ascii_lowercase();
    if let Some(first) = text.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    text
}

/// Takes parts while they fit and joins them.
fn take_while(parts: &mut &[&str], fits: impl Fn(&str) -> bool) -> String {
    let count = parts.iter().take_while(|part| fits(part)).count();
    let (taken, rest) = parts.split_at(count);
    *parts = rest;
    taken.join("-")
}

impl Tag {
    /// Reads a tag. Returns nothing if it is not well-formed or says something
    /// twice.
    pub fn parse(text: &str) -> Option<Tag> {
        let lower = text.to_ascii_lowercase();
        let parts: Vec<&str> = lower.split('-').collect();
        let mut rest = &parts[..];
        let mut tag = Tag::parse_name(&mut rest)?;
        while let [first, after @ ..] = rest {
            let [singleton] = first.as_bytes() else {
                return None;
            };
            rest = after;
            match singleton {
                b'x' => {
                    let private = take_while(&mut rest, |part| is_word(part, 1, 8));
                    if private.is_empty() || !rest.is_empty() {
                        return None;
                    }
                    tag.private = Some(private);
                }
                b'u' if tag.attributes.is_empty() && tag.keywords.is_empty() => {
                    tag.parse_unicode(&mut rest)?;
                }
                b't' if tag.transform.is_none() => {
                    tag.transform = Some(Box::new(Transform::parse(&mut rest)?));
                }
                b'u' | b't' => return None,
                other if other.is_ascii_alphanumeric() => {
                    let own = take_while(&mut rest, |part| is_word(part, 2, 8));
                    let singleton = char::from(*other);
                    if own.is_empty() || tag.others.iter().any(|(known, _)| *known == singleton) {
                        return None;
                    }
                    tag.others.push((singleton, own));
                }
                _ => return None,
            }
        }
        tag.others.sort();
        Some(tag)
    }

    /// Reads language, script, region and variants.
    fn parse_name(rest: &mut &[&str]) -> Option<Tag> {
        let mut take = |fits: fn(&str) -> bool| {
            let first = *rest.first()?;
            fits(first).then(|| {
                *rest = &rest[1..];
                first.to_owned()
            })
        };
        let mut tag = Tag {
            language: take(is_language)?,
            script: take(is_script).map(|script| titled(&script)),
            region: take(is_region).map(|region| region.to_ascii_uppercase()),
            ..Tag::default()
        };
        while let Some(variant) = take(is_variant) {
            if tag.variants.contains(&variant) {
                return None;
            }
            tag.variants.push(variant);
        }
        Some(tag)
    }

    /// Reads the extension `u`.
    fn parse_unicode(&mut self, rest: &mut &[&str]) -> Option<()> {
        let before = rest.len();
        while let Some(part) = rest.first().filter(|part| is_word(part, 3, 8)) {
            if !self.attributes.iter().any(|known| known == part) {
                self.attributes.push((*part).to_owned());
            }
            *rest = &rest[1..];
        }
        while let Some(key) = rest.first().filter(|part| is_key(part)) {
            *rest = &rest[1..];
            let value = take_while(rest, |part| is_word(part, 3, 8));
            if self.keyword(key).is_none() {
                self.keywords.push(((*key).to_owned(), value));
            }
        }
        self.attributes.sort();
        self.keywords.sort();
        (rest.len() < before).then_some(())
    }

    /// Returns the type of a key of the extension `u`.
    pub fn keyword(&self, key: &str) -> Option<&str> {
        let mut all = self.keywords.iter();
        all.find(|(known, _)| known == key)
            .map(|(_, value)| value.as_str())
    }

    /// Sets the type of a key of the extension `u`.
    pub fn set_keyword(&mut self, key: &str, value: &str) {
        self.keywords.retain(|(known, _)| known != key);
        let value = if value == "true" { "" } else { value };
        self.keywords.push((key.to_owned(), value.to_owned()));
        self.keywords.sort();
    }

    /// Returns the tag without extensions.
    #[must_use]
    pub fn base(&self) -> Tag {
        Tag {
            language: self.language.clone(),
            script: self.script.clone(),
            region: self.region.clone(),
            variants: self.variants.clone(),
            ..Tag::default()
        }
    }

    /// Returns the region, or the likely one.
    pub fn likely_region(&self) -> String {
        let region = self.region.clone();
        region
            .or_else(|| self.maximized().region)
            .unwrap_or_else(|| "001".into())
    }

    /// Returns the region whose habits count, which a key can name.
    pub fn habit_region(&self) -> String {
        let subdivision = |key| {
            let region = self.keyword(key)?;
            let length = if region.as_bytes().first()?.is_ascii_digit() {
                3
            } else {
                2
            };
            let region = region.get(..length)?.to_ascii_uppercase();
            is_region(&region).then_some(region)
        };
        subdivision("rg")
            .or_else(|| self.region.clone())
            .or_else(|| subdivision("sd"))
            .unwrap_or_else(|| self.likely_region())
    }

    /// Returns the tag with the most likely script and region.
    #[must_use]
    pub fn maximized(&self) -> Tag {
        let (language, mut full) = (self.language.as_str(), self.clone());
        let known = match (&self.script, &self.region) {
            (Some(_), Some(_)) if language != "und" => return full,
            (Some(script), Some(region)) => likely(&format!("{language}-{script}-{region}")),
            _ => None,
        };
        let by_region = || likely(&format!("{language}-{}", self.region.as_ref()?));
        let by_script = || likely(&format!("{language}-{}", self.script.as_ref()?));
        let und_script = || likely(&format!("und-{}", self.script.as_ref()?));
        let und_region =
            || likely(&format!("und-{}", self.region.as_ref()?)).filter(|_| language == "und");
        let found = known
            .or_else(by_region)
            .or_else(by_script)
            .or_else(und_region)
            .or_else(|| likely(language))
            .or_else(|| und_script().filter(|_| language == "und"));
        if let Some(found) = found {
            if language == "und" {
                full.language = found.language;
            }
            full.script = self.script.clone().or(found.script);
            full.region = self.region.clone().or(found.region);
        }
        full
    }

    /// Returns the shortest tag with the same likely script and region.
    #[must_use]
    pub fn minimized(&self) -> Tag {
        let full = self.maximized();
        let trials = [
            (None, None),
            (None, full.region.clone()),
            (full.script.clone(), None),
        ];
        for (script, region) in trials {
            let trial = Tag {
                script,
                region,
                ..full.clone()
            };
            if trial.maximized() == full {
                return trial;
            }
        }
        full
    }

    /// Returns the tag that all programs should use for the same.
    #[must_use]
    pub fn canonical(mut self) -> Tag {
        self.replace_language();
        if let Some(to) = self
            .script
            .as_ref()
            .and_then(|script| find("alias/script", script))
        {
            self.script = Some(to.to_owned());
        }
        self.replace_region();
        for variant in &mut self.variants {
            if let Some(to) = find("alias/variant", variant) {
                *variant = to.to_owned();
            }
        }
        self.variants.sort();
        self.variants.dedup();
        for (key, value) in &mut self.keywords {
            if key == "rg" || key == "sd" {
                if let Some(to) = find("alias/subdivision", value) {
                    let first = to
                        .split(' ')
                        .next()
                        .unwrap_or_default()
                        .to_ascii_lowercase();
                    let is_region = first.len() == 2;
                    *value = if is_region {
                        format!("{first}zzzz")
                    } else {
                        first
                    };
                }
            }
            if let Some(to) = canonical_type(key, value) {
                *value = to.to_owned();
            }
            if value == "true" {
                value.clear();
            }
        }
        if let Some(transform) = &mut self.transform {
            transform.source = transform.source.take().map(Tag::canonical);
            for (key, value) in &mut transform.fields {
                if let Some(to) = canonical_type(key, value) {
                    *value = to.to_owned();
                }
            }
        }
        self
    }

    /// Replaces an old name of a language, which can depend on other parts.
    fn replace_language(&mut self) {
        for _ in 0..4 {
            let Some((from, to)) = self.language_alias() else {
                return;
            };
            if from.script.is_some() {
                self.script = None;
            }
            if from.region.is_some() {
                self.region = None;
            }
            self.variants.retain(|own| !from.variants.contains(own));
            if to.language != "und" {
                self.language = to.language;
            }
            self.script = self.script.take().or(to.script);
            self.region = self.region.take().or(to.region);
            self.variants.extend(to.variants);
        }
    }

    /// Finds the most specific replacement for the language of the tag.
    fn language_alias(&self) -> Option<(Tag, Tag)> {
        let fits = |from: &Tag| {
            (from.language == self.language || from.language == "und")
                && (from.script.is_none() || from.script == self.script)
                && (from.region.is_none() || from.region == self.region)
                && from.variants.iter().all(|own| self.variants.contains(own))
        };
        let weight = |tag: &Tag| {
            let parts = [tag.script.is_some(), tag.region.is_some()];
            let count = parts.iter().filter(|part| **part).count();
            (
                usize::from(tag.language != "und") + count + tag.variants.len(),
                tag.variants.len(),
            )
        };
        let mut best: Option<(Tag, Tag)> = None;
        for line in shared("alias/language").lines() {
            let Some((from, to)) = line.split_once('\t') else {
                continue;
            };
            let first = from.split('-').next().unwrap_or_default();
            if first != self.language && (first != "und" || self.variants.is_empty()) {
                continue;
            }
            let (Some(from), Some(to)) = (Tag::parse(from), Tag::parse(to)) else {
                continue;
            };
            if fits(&from)
                && best
                    .as_ref()
                    .is_none_or(|(known, _)| weight(&from) > weight(known))
            {
                best = Some((from, to));
            }
        }
        best.filter(|(from, to)| from != to)
    }

    /// Replaces an old region by the one that is likely for the language.
    fn replace_region(&mut self) {
        let Some(region) = &self.region else {
            return;
        };
        let Some(to) = find("alias/region", region) else {
            return;
        };
        let guess = Tag {
            language: self.language.clone(),
            script: self.script.clone(),
            ..Tag::default()
        };
        let guess = guess.maximized().region.unwrap_or_default();
        let mut all = to.split(' ');
        let first = all.clone().next().unwrap_or(to);
        self.region = Some(all.find(|own| *own == guess).unwrap_or(first).to_owned());
    }
}

/// Returns the name to use for the type of a key.
pub fn canonical_type(key: &str, value: &str) -> Option<&'static str> {
    if value == "yes" && matches!(key, "kb" | "kc" | "kh" | "kk" | "kn") {
        return Some("true");
    }
    find("alias/type", &format!("{key}\t{value}"))
}

impl Transform {
    /// Reads the extension `t`.
    fn parse(rest: &mut &[&str]) -> Option<Transform> {
        let mut transform = Transform::default();
        if rest.first().is_some_and(|part| is_language(part)) {
            transform.source = Some(Tag::parse_name(rest)?);
        }
        while let Some(field) = rest.first().filter(|part| is_field(part)) {
            *rest = &rest[1..];
            let value = take_while(rest, |part| is_word(part, 3, 8));
            if value.is_empty() || transform.fields.iter().any(|(known, _)| known == field) {
                return None;
            }
            transform.fields.push(((*field).to_owned(), value));
        }
        transform.fields.sort();
        let is_empty = transform.source.is_none() && transform.fields.is_empty();
        (!is_empty).then_some(transform)
    }
}

impl fmt::Display for Transform {
    fn fmt(&self, to: &mut fmt::Formatter) -> fmt::Result {
        to.write_str("-t")?;
        if let Some(source) = &self.source {
            write!(to, "-{}", source.to_string().to_ascii_lowercase())?;
        }
        for (field, value) in &self.fields {
            write!(to, "-{field}-{value}")?;
        }
        Ok(())
    }
}

impl Tag {
    /// Writes the extension `u`.
    fn write_unicode(&self, to: &mut fmt::Formatter) -> fmt::Result {
        if self.attributes.is_empty() && self.keywords.is_empty() {
            return Ok(());
        }
        to.write_str("-u")?;
        for attribute in &self.attributes {
            write!(to, "-{attribute}")?;
        }
        for (key, value) in &self.keywords {
            write!(to, "-{key}")?;
            if !value.is_empty() {
                write!(to, "-{value}")?;
            }
        }
        Ok(())
    }
}

impl fmt::Display for Tag {
    fn fmt(&self, to: &mut fmt::Formatter) -> fmt::Result {
        to.write_str(&self.language)?;
        for part in self.script.iter().chain(&self.region).chain(&self.variants) {
            write!(to, "-{part}")?;
        }
        let split = self
            .others
            .partition_point(|(singleton, _)| *singleton < 't');
        for (singleton, own) in &self.others[..split] {
            write!(to, "-{singleton}-{own}")?;
        }
        if let Some(transform) = &self.transform {
            write!(to, "{transform}")?;
        }
        self.write_unicode(to)?;
        for (singleton, own) in &self.others[split..] {
            write!(to, "-{singleton}-{own}")?;
        }
        match &self.private {
            Some(private) => write!(to, "-x-{private}"),
            None => Ok(()),
        }
    }
}
