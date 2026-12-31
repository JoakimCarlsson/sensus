//! What `@font-palette-values` and `@font-feature-values` name.

use css::color::{Exact, HueWay, Space, mix};
use css::descriptor::split_index;
use css::media::{Device, number_of};
use css::parse::parse_longhand;
use css::sheet::{Rule, RuleKind};
use css::style::Style;
use css::value::Value;
use css::{Property, Word};
use font::{Face, Feature};
use std::rc::Rc;
use std::sync::Arc;

/// A palette the page described.
#[derive(Debug, PartialEq)]
struct Palette {
    /// Its name.
    name: String,
    /// The family it is for, in small letters.
    family: String,
    /// The palette of the font it starts from.
    base: String,
    /// The colours it replaces, each as its number and the colour as written.
    colors: Vec<(u16, String)>,
}

/// A name for values of a feature.
#[derive(Debug, PartialEq)]
struct Alias {
    /// The family it is for, in small letters.
    family: String,
    /// The function that takes it, such as `swash`.
    kind: String,
    /// The name.
    name: String,
    /// The numbers it stands for.
    values: Vec<u32>,
}

/// All names a page gave to palettes and values of features.
#[derive(Debug, Default, PartialEq)]
pub struct FontValues {
    /// Those of palettes, later ones last.
    palettes: Vec<Palette>,
    /// Those of values of features, later ones last.
    aliases: Vec<Alias>,
}

/// Which colours a palette of a font has in one family.
#[derive(Debug)]
pub struct Override {
    /// The family, in small letters, or nothing if for all.
    family: Option<String>,
    /// The palette of the font to start from: `light`, `dark` or a number.
    base: String,
    /// The colours that replace those of it.
    replaced: Vec<(u16, [u8; 4])>,
}

/// The palette `font-palette` of a style asks for.
#[derive(Debug)]
pub enum Colors {
    /// One of the font, changed as the first entry for the family says, or
    /// the first one of the font if none is for it.
    Named(Vec<Override>),
    /// Palettes mixed in a space, each with its share in percent if one is
    /// given.
    Mix(Space, HueWay, Vec<(Colors, Option<f64>)>),
}

/// Returns the number of a colour, which may be written with `calc()`.
fn index_of(text: &str) -> Option<u16> {
    let number = text.parse().ok().or_else(|| {
        let value = parse_longhand(Property::Z_INDEX, text)?;
        number_of(&value, &Device::default())
    })?;
    (0.0..=f64::from(u16::MAX))
        .contains(&number)
        .then(|| number.round() as u16)
}

/// Returns the parts of a list between commas that are in no parentheses.
fn split_list(text: &str) -> impl Iterator<Item = &str> {
    let mut depth = 0_u32;
    text.split(move |c| {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ => {}
        }
        c == ',' && depth == 0
    })
}

/// Returns the name of a family in small letters.
pub(crate) fn family_name(item: &Value) -> Option<String> {
    match item {
        Value::Word(word) => Some(word.name().to_owned()),
        Value::Name(name) | Value::Phrase(name) => Some(name.as_str().to_lowercase()),
        Value::Text(name) => Some(name.to_lowercase()),
        _ => None,
    }
}

/// Returns the families of a comma separated list, in small letters.
fn families(text: &str) -> Vec<String> {
    let value = parse_longhand(Property::FONT_FAMILY, text);
    value.map_or_else(Vec::new, |value| {
        value.items().iter().filter_map(family_name).collect()
    })
}

/// Returns a text without its CSS comments.
fn without_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("/*") {
        out.push_str(&rest[..at]);
        out.push(' ');
        rest = rest[at + 2..]
            .find("*/")
            .map_or("", |end| &rest[at + 2 + end + 2..]);
    }
    out.push_str(rest);
    out
}

impl FontValues {
    /// Reads the names the rules of a page give. Rules of other kinds are
    /// skipped.
    pub fn read(rules: &[Rc<Rule>]) -> FontValues {
        let mut values = FontValues::default();
        for rule in rules {
            match &rule.kind {
                RuleKind::FontPalette(name, list) => {
                    let list = list.borrow();
                    let get = |wanted: &str| {
                        let found = list.iter().rfind(|(name, _)| **name == *wanted);
                        found.map(|(_, value)| &**value)
                    };
                    let colors = get("override-colors").unwrap_or_default();
                    let colors: Vec<(u16, String)> = split_list(colors)
                        .filter_map(|pair| {
                            let (number, color) = split_index(pair.trim())?;
                            Some((index_of(number)?, color.trim().to_owned()))
                        })
                        .collect();
                    for family in families(get("font-family").unwrap_or_default()) {
                        values.palettes.push(Palette {
                            name: name.as_str().to_owned(),
                            family,
                            base: get("base-palette").unwrap_or("0").to_owned(),
                            colors: colors.clone(),
                        });
                    }
                }
                RuleKind::FontFeatures(prelude, text) => {
                    values.read_aliases(&families(prelude), &without_comments(text));
                }
                _ => {}
            }
        }
        values
    }

    /// Reads the blocks such as `@swash { name: 1; }` of a rule for some
    /// families.
    fn read_aliases(&mut self, families: &[String], text: &str) {
        for block in text.split('}') {
            let Some((head, body)) = block.split_once('{') else {
                continue;
            };
            let Some(kind) = head.rsplit('@').next().map(str::trim) else {
                continue;
            };
            let kind = kind.to_ascii_lowercase();
            let most = match kind.as_str() {
                "styleset" => usize::MAX,
                "character-variant" => 2,
                _ => 1,
            };
            for declaration in body.split(';') {
                let Some((name, numbers)) = declaration.split_once(':') else {
                    continue;
                };
                let values: Option<Vec<u32>> = numbers
                    .split_whitespace()
                    .map(|number| number.parse().ok())
                    .collect();
                let Some(values) = values.filter(|own| !own.is_empty() && own.len() <= most) else {
                    continue;
                };
                for family in families {
                    self.aliases.push(Alias {
                        family: family.clone(),
                        kind: kind.clone(),
                        name: name.trim().to_owned(),
                        values: values.clone(),
                    });
                }
            }
        }
    }

    /// Returns the palette `font-palette` of a style asks for.
    pub fn colors(&self, style: &Style) -> Colors {
        self.colors_of(style.get(Property::FONT_PALETTE), style)
    }

    /// Returns the palette a value of `font-palette` stands for.
    fn colors_of(&self, value: &Value, style: &Style) -> Colors {
        if let Value::Function(function) = value
            && function.name == Word::PALETTE_MIX
        {
            return self.mixed(&function.items, style);
        }
        let wanted = value.to_string();
        if wanted == "light" || wanted == "dark" {
            return Colors::Named(vec![Override {
                family: None,
                base: wanted,
                replaced: Vec::new(),
            }]);
        }
        let own = self.palettes.iter().rev().filter(|own| own.name == wanted);
        let found = own.map(|own| Override {
            family: Some(own.family.clone()),
            base: own.base.clone(),
            replaced: own
                .colors
                .iter()
                .filter_map(|(number, color)| {
                    let color = parse_longhand(Property::COLOR, color)?;
                    Some((*number, style.rgba_of(&color).0))
                })
                .collect(),
        });
        Colors::Named(found.collect())
    }

    /// Returns the mix the arguments of `palette-mix()` describe.
    fn mixed(&self, items: &[Value], style: &Style) -> Colors {
        let mut groups = items.split(|item| *item == Value::Mark(','));
        let mut space = Space::Oklab;
        let mut way = HueWay::Shorter;
        let mut parts = Vec::new();
        for group in &mut groups {
            if group.first().is_some_and(|item| item.is(Word::IN)) {
                let word = |at: usize| group.get(at).and_then(Value::word);
                space = word(1).and_then(Space::named).unwrap_or(space);
                way = match word(2) {
                    Some(Word::LONGER) => HueWay::Longer,
                    Some(Word::INCREASING) => HueWay::Increasing,
                    Some(Word::DECREASING) => HueWay::Decreasing,
                    _ => way,
                };
            } else if let Some(palette) = group.first() {
                let share = match group.get(1) {
                    Some(Value::Percent(share)) => Some(*share),
                    _ => None,
                };
                parts.push((self.colors_of(palette, style), share));
            }
        }
        Colors::Mix(space, way, parts)
    }

    /// Returns the features that `font-variant-alternates` of a style asks of
    /// the fonts of a family.
    pub fn features(&self, alternates: &Value, family: &str) -> Vec<Feature> {
        let mut out = Vec::new();
        for item in alternates.items() {
            let Value::Function(function) = item else {
                continue;
            };
            let kind = function.name.name();
            for argument in function.items.iter() {
                let Some(name) = (match argument {
                    Value::Name(name) | Value::Phrase(name) => Some(name.as_str()),
                    Value::Word(word) => Some(word.name()),
                    _ => None,
                }) else {
                    continue;
                };
                let found = self
                    .aliases
                    .iter()
                    .rfind(|own| own.family == family && own.kind == kind && own.name == name);
                if let Some(alias) = found {
                    add_features(kind, &alias.values, &mut out);
                }
            }
        }
        out
    }
}

/// Adds the features some numbers of a function of `font-variant-alternates`
/// stand for.
fn add_features(kind: &str, values: &[u32], out: &mut Vec<Feature>) {
    let numbered = |letters: &[u8; 2], number: u32| {
        let digit = |value: u32| b'0' + (value % 10) as u8;
        [letters[0], letters[1], digit(number / 10), digit(number)]
    };
    let mut add = |tag: [u8; 4], value: u32| out.push(Feature { tag, value });
    let Some(&first) = values.first() else {
        return;
    };
    match kind {
        "stylistic" => add(*b"salt", first),
        "swash" => {
            add(*b"swsh", first);
            add(*b"cswh", first);
        }
        "ornaments" => add(*b"ornm", first),
        "annotation" => add(*b"nalt", first),
        "styleset" => {
            for &number in values.iter().filter(|number| (1..=99).contains(*number)) {
                add(numbered(b"ss", number), 1);
            }
        }
        "character-variant" if (1..=99).contains(&first) => {
            add(numbered(b"cv", first), values.get(1).copied().unwrap_or(1));
        }
        _ => {}
    }
}

/// Returns the colours a face is drawn with in a family, if they are others
/// than those of its first palette.
pub(crate) fn palette_of(colors: &Colors, face: &Face, family: &str) -> Option<Arc<Vec<[u8; 4]>>> {
    match colors {
        Colors::Named(overrides) => {
            let own = overrides
                .iter()
                .find(|own| own.family.as_deref().is_none_or(|wanted| wanted == family))?;
            let number = match own.base.as_str() {
                "light" => face.palette_for(false),
                "dark" => face.palette_for(true),
                other => other.parse().ok(),
            };
            let mut palette = face.palette(number.unwrap_or(0));
            for (number, color) in &own.replaced {
                if let Some(place) = palette.get_mut(usize::from(*number)) {
                    *place = *color;
                }
            }
            Some(Arc::new(palette))
        }
        Colors::Mix(space, way, parts) => {
            let given: f64 = parts.iter().filter_map(|(_, share)| *share).sum();
            let missing = parts.iter().filter(|(_, share)| share.is_none()).count();
            let rest = (100.0 - given).max(0.0) / missing.max(1) as f64;
            let mut mixed: Option<(Vec<[u8; 4]>, f64)> = None;
            for (own, share) in parts {
                let share = share.unwrap_or(rest);
                let palette = palette_of(own, face, family)
                    .map_or_else(|| face.palette(0), |own| own.to_vec());
                mixed = Some(match mixed {
                    None => (palette, share),
                    Some((before, weight)) => {
                        let total = weight + share;
                        let part = if total > 0.0 { share / total } else { 0.0 };
                        let pairs = before.into_iter().zip(palette);
                        let made = pairs.map(|(one, other)| {
                            mix(exact(one), exact(other), part, *space, *way)
                                .to_rgba()
                                .0
                        });
                        (made.collect(), total)
                    }
                });
            }
            mixed.map(|(palette, _)| Arc::new(palette))
        }
    }
}

/// Returns a colour of a palette as one that can be mixed.
fn exact(color: [u8; 4]) -> Exact {
    let [red, green, blue, alpha] = color.map(|part| f64::from(part) / 255.0);
    Exact {
        space: Space::Srgb,
        parts: [red, green, blue],
        alpha,
    }
}
