//! Which features of fonts a style asks for.

use css::Property;
use css::Word;
use css::style::Style;
use css::value::Value;
use font::Feature;

/// How capitals are shown.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Caps {
    /// As they are.
    #[default]
    Usual,
    /// Small letters as small capitals.
    Small,
    /// All letters as small capitals.
    AllSmall,
    /// Capitals as small capitals.
    Uni,
}

/// Returns a tag of four letters.
pub fn tag(text: &str) -> Option<[u8; 4]> {
    text.as_bytes().try_into().ok()
}

/// Adds features for the keywords of a property.
fn add_words(style: &Style, property: Property, out: &mut Vec<Feature>, table: &[(Word, &str)]) {
    for item in style.get(property).items() {
        let Some(word) = item.word() else { continue };
        for (_, features) in table.iter().filter(|(known, _)| *known == word) {
            for feature in features.split(' ') {
                let (name, value) = match feature.strip_prefix('-') {
                    Some(name) => (name, 0),
                    None => (feature, 1),
                };
                let tag = tag(name).expect("features have four letters");
                out.push(Feature { tag, value });
            }
        }
    }
}

/// Reads settings such as `"liga" 0`.
pub fn settings(value: &Value) -> Vec<([u8; 4], f64)> {
    let mut found = Vec::new();
    for layer in value.layers() {
        let Some(Value::Text(name)) = layer.first() else {
            continue;
        };
        let Some(tag) = tag(name) else { continue };
        let number = match layer.get(1) {
            Some(Value::Word(Word::OFF)) => 0.0,
            Some(other) => other.number().unwrap_or(1.0),
            None => 1.0,
        };
        found.push((tag, number));
    }
    found
}

/// Returns how a style shows capitals.
pub fn caps(style: &Style) -> Caps {
    match style.word(Property::FONT_VARIANT_CAPS) {
        Word::SMALL_CAPS | Word::PETITE_CAPS => Caps::Small,
        Word::ALL_SMALL_CAPS | Word::ALL_PETITE_CAPS => Caps::AllSmall,
        Word::UNICASE => Caps::Uni,
        _ => Caps::Usual,
    }
}

/// Returns the features a style asks for.
pub fn features(style: &Style) -> Vec<Feature> {
    let mut out = Vec::new();
    add_words(
        style,
        Property::FONT_KERNING,
        &mut out,
        &[(Word::NONE, "-kern")],
    );
    if style.word(Property::TEXT_RENDERING) == Word::OPTIMIZESPEED {
        for tag in [*b"kern", *b"liga", *b"clig"] {
            out.push(Feature { tag, value: 0 });
        }
    }
    add_words(
        style,
        Property::FONT_VARIANT_LIGATURES,
        &mut out,
        &[
            (Word::NONE, "-liga -clig -dlig -hlig -calt"),
            (Word::COMMON_LIGATURES, "liga clig"),
            (Word::NO_COMMON_LIGATURES, "-liga -clig"),
            (Word::DISCRETIONARY_LIGATURES, "dlig"),
            (Word::NO_DISCRETIONARY_LIGATURES, "-dlig"),
            (Word::HISTORICAL_LIGATURES, "hlig"),
            (Word::NO_HISTORICAL_LIGATURES, "-hlig"),
            (Word::CONTEXTUAL, "calt"),
            (Word::NO_CONTEXTUAL, "-calt"),
        ],
    );
    add_words(
        style,
        Property::FONT_VARIANT_CAPS,
        &mut out,
        &[
            (Word::SMALL_CAPS, "smcp"),
            (Word::ALL_SMALL_CAPS, "smcp c2sc"),
            (Word::PETITE_CAPS, "pcap"),
            (Word::ALL_PETITE_CAPS, "pcap c2pc"),
            (Word::UNICASE, "unic"),
            (Word::TITLING_CAPS, "titl"),
        ],
    );
    add_words(
        style,
        Property::FONT_VARIANT_NUMERIC,
        &mut out,
        &[
            (Word::LINING_NUMS, "lnum"),
            (Word::OLDSTYLE_NUMS, "onum"),
            (Word::PROPORTIONAL_NUMS, "pnum"),
            (Word::TABULAR_NUMS, "tnum"),
            (Word::DIAGONAL_FRACTIONS, "frac"),
            (Word::STACKED_FRACTIONS, "afrc"),
            (Word::ORDINAL, "ordn"),
            (Word::SLASHED_ZERO, "zero"),
        ],
    );
    add_words(
        style,
        Property::FONT_VARIANT_EAST_ASIAN,
        &mut out,
        &[
            (Word::JIS78, "jp78"),
            (Word::JIS83, "jp83"),
            (Word::JIS90, "jp90"),
            (Word::JIS04, "jp04"),
            (Word::SIMPLIFIED, "smpl"),
            (Word::TRADITIONAL, "trad"),
            (Word::FULL_WIDTH, "fwid"),
            (Word::PROPORTIONAL_WIDTH, "pwid"),
            (Word::RUBY, "ruby"),
        ],
    );
    add_words(
        style,
        Property::FONT_VARIANT_POSITION,
        &mut out,
        &[(Word::SUB, "subs"), (Word::SUPER, "sups")],
    );
    add_words(
        style,
        Property::FONT_VARIANT_ALTERNATES,
        &mut out,
        &[(Word::HISTORICAL_FORMS, "hist")],
    );
    for (tag, value) in settings(style.get(Property::FONT_FEATURE_SETTINGS)) {
        let value = value.max(0.0) as u32;
        out.push(Feature { tag, value });
    }
    out
}
