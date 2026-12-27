//! Names of languages, regions, scripts, currencies, calendars and fields of
//! dates.

use crate::data::Table;
use crate::negotiate::folder;
use crate::number::Width;
use crate::tag::Tag;
use std::rc::Rc;

/// What names are for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum Subject {
    Language,
    Region,
    Script,
    Currency,
    Calendar,
    DateTimeField,
}

/// Tells names in a language.
pub struct Names {
    /// The names.
    table: Rc<Table>,
    /// How long names are.
    width: Width,
    /// Whether dialects such as American English have names of their own.
    has_dialects: bool,
}

impl Names {
    /// Prepares to tell names of a subject.
    pub fn new(tag: &Tag, subject: Subject, width: Width, has_dialects: bool) -> Names {
        let section = match subject {
            Subject::Currency => "currencies",
            Subject::DateTimeField => "words",
            _ => "names",
        };
        Names {
            table: Table::load(section, &folder(tag)),
            width,
            has_dialects,
        }
    }

    /// Returns a name, the short one if short names are wanted.
    fn get(&self, key: &str) -> Option<&str> {
        let short = || self.table.get(&format!("{key}/short"));
        let short = (self.width != Width::Long).then(short).flatten();
        short.or_else(|| self.table.get(key))
    }

    /// Returns the name of a region.
    pub fn region(&self, code: &str) -> Option<String> {
        self.get(&format!("region/{code}")).map(str::to_owned)
    }

    /// Returns the name of a script.
    pub fn script(&self, code: &str) -> Option<String> {
        self.get(&format!("script/{code}")).map(str::to_owned)
    }

    /// Returns the name of a calendar.
    pub fn calendar(&self, code: &str) -> Option<String> {
        let code = match code {
            "gregory" => "gregorian",
            "ethioaa" => "ethiopic-amete-alem",
            other => other,
        };
        self.get(&format!("calendar/{code}")).map(str::to_owned)
    }

    /// Returns the name of a field of dates.
    pub fn field(&self, name: &str) -> Option<String> {
        let name = match name {
            "weekOfYear" => "week",
            "dayPeriod" => "dayperiod",
            "timeZoneName" => "zone",
            other => other,
        };
        let get = |width: &str| self.table.get(&format!("field/{name}/{width}"));
        let name = get(self.width.name()).or_else(|| get("long"));
        name.map(str::to_owned)
    }

    /// Returns the name of a currency.
    pub fn currency(&self, code: &str) -> Option<String> {
        self.table.get(&format!("{code}/name")).map(str::to_owned)
    }

    /// Returns the name of a language. The tag must be canonical.
    pub fn language(&self, tag: &Tag) -> Option<String> {
        let mut rest = tag.base();
        let mut name = None;
        if self.has_dialects {
            let (script, region) = (rest.script.take(), rest.region.take());
            let tries = [(true, true), (true, false), (false, true)];
            let has_both = script.is_some() && region.is_some();
            for (has_script, has_region) in tries {
                let is_missing = has_script && script.is_none() || has_region && region.is_none();
                if is_missing || has_both && !(has_script && has_region) {
                    continue;
                }
                let mut key = tag.language.clone();
                for part in [&script, &region].iter().zip([has_script, has_region]) {
                    if let (Some(part), true) = part {
                        key = format!("{key}-{part}");
                    }
                }
                name = self.get(&format!("language/{key}"));
                if name.is_some() {
                    rest.script = script.clone().filter(|_| !has_script);
                    rest.region = region.clone().filter(|_| !has_region);
                    break;
                }
            }
            if name.is_none() {
                (rest.script, rest.region) = (script, region);
            }
        }
        let is_base = rest.script.is_none() && rest.region.is_none() && rest.variants.is_empty();
        let own = name.or_else(|| self.get(&format!("language/{}", tag.language)));
        if own.is_none() && is_base {
            return None;
        }
        let own = own.unwrap_or(&tag.language).to_owned();
        let named = |kind: &str, code: &str| {
            let name = self.get(&format!("{kind}/{code}"));
            let name = name.unwrap_or(code).replace('(', "[").replace(')', "]");
            name.replace('（', "［").replace('）', "］")
        };
        let mut details = Vec::new();
        details.extend(rest.script.iter().map(|code| named("script", code)));
        details.extend(rest.region.iter().map(|code| named("region", code)));
        let variants = rest.variants.iter();
        details.extend(variants.map(|code| named("variant", &code.to_uppercase())));
        let two = |key: &str, usual: &str, one: &str, other: &str| {
            let pattern = self.table.get(key).unwrap_or(usual);
            let text = pattern.replacen("{0}", one, 1);
            text.replacen("{1}", other, 1)
        };
        let details = details
            .into_iter()
            .reduce(|all, next| two("separator", "{0}, {1}", &all, &next));
        Some(match details {
            Some(details) => two("pattern", "{0} ({1})", &own, &details),
            None => own,
        })
    }
}
