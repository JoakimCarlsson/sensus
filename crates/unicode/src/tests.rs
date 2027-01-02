//! Tests of properties, normalization and domain names.

use crate::{
    BidiClass, Category, Form, bidi_class, category, combining_class, domain_to_ascii,
    domain_to_unicode, normalize,
};
use crate::{Hyphens, LineRules, Strictness, bidi, line_breaks, segment};

#[test]
fn properties_are_found() {
    assert_eq!(category('a'), Category::LowercaseLetter);
    assert_eq!(category('\u{10ffff}'), Category::Unassigned);
    assert_eq!(category('漢').short_name(), "Lo");
    assert_eq!(bidi_class('א'), BidiClass::R);
    assert_eq!(bidi_class('1'), BidiClass::EN);
    assert_eq!(combining_class('\u{301}'), 230);
    assert_eq!(combining_class('x'), 0);
}

#[test]
fn text_is_normalized() {
    assert_eq!(normalize("e\u{301}ﬁ", Form::Nfc), "éﬁ");
    assert_eq!(
        normalize("é한", Form::Nfd),
        "e\u{301}\u{1112}\u{1161}\u{11ab}"
    );
    assert_eq!(normalize("\u{1112}\u{1161}\u{11ab}", Form::Nfc), "한");
    assert_eq!(normalize("ﬁ①", Form::Nfkc), "fi1");
    assert_eq!(
        normalize("a\u{315}\u{300}\u{5ae}\u{300}b", Form::Nfc),
        "à\u{5ae}\u{300}\u{315}b"
    );
}

#[test]
fn domains_are_converted() {
    let ascii = |domain: &str| domain_to_ascii(domain);
    assert_eq!(ascii("Bücher.DE").as_deref(), Some("xn--bcher-kva.de"));
    assert_eq!(ascii("faß.de").as_deref(), Some("xn--fa-hia.de"));
    assert_eq!(ascii("日本語。ＪＰ").as_deref(), Some("xn--wgv71a119e.jp"));
    assert_eq!(ascii("XN--A").as_deref(), Some("xn--a"));
    assert_eq!(ascii("ü.xn--a"), None);
    assert_eq!(ascii("a\u{200d}b"), None);
    assert_eq!(ascii("אb.com"), None);
    assert_eq!(domain_to_unicode("xn--bcher-kva.de"), "bücher.de");
}

/// Returns a word with hyphens where the patterns of a language part it.
fn hyphenated(language: &str, word: &str) -> String {
    let hyphens = Hyphens::of(language).expect("the language is known");
    let mut made = word.to_owned();
    for at in hyphens.places(word).into_iter().rev() {
        made.insert(at, '-');
    }
    made
}

#[test]
fn words_are_hyphenated() {
    assert_eq!(hyphenated("en", "implementation"), "im-ple-men-ta-tion");
    assert_eq!(hyphenated("en-US", "Initialization"), "Ini-tial-iza-tion");
    assert_eq!(hyphenated("en", "associate"), "as-so-ciate");
    assert_eq!(hyphenated("de-DE", "Straßenbahnen"), "Stra-ßen-bah-nen");
    assert!(Hyphens::of("xx").is_none());
    assert!(Hyphens::of("").is_none());
    assert!(Hyphens::of("en").is_some_and(|own| own.places("").is_empty()));
}

#[test]
fn phrases_are_found() {
    let parted = |text: &str| {
        let mut made = text.to_owned();
        for at in crate::phrases(text).into_iter().rev() {
            made.insert(at, '|');
        }
        made
    };
    assert_eq!(parted("東京へ行きましょう。"), "東京へ|行きましょう。");
    assert_eq!(parted("楽しいドライブ。"), "楽しい|ドライブ。");
    assert_eq!(
        parted("東京\u{200b}へ行きましょう。"),
        "東京\u{200b}へ|行きましょう。"
    );
    assert_eq!(parted(""), "");
}

#[test]
fn the_normalization_suite_passes() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../build/suites/ucd/NormalizationTest.txt"
    );
    let Ok(text) = std::fs::read_to_string(path) else {
        return;
    };
    let mut count = 0;
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or_default();
        let fields: Vec<String> = line
            .split(';')
            .take(5)
            .filter_map(|field| {
                field
                    .split_whitespace()
                    .map(|code| u32::from_str_radix(code, 16).ok().and_then(char::from_u32))
                    .collect()
            })
            .collect();
        let [source, nfc, nfd, nfkc, nfkd] = fields.as_slice() else {
            continue;
        };
        count += 1;
        assert_eq!(normalize(source, Form::Nfc), *nfc, "{line}");
        assert_eq!(normalize(source, Form::Nfd), *nfd, "{line}");
        assert_eq!(normalize(source, Form::Nfkc), *nfkc, "{line}");
        assert_eq!(normalize(source, Form::Nfkd), *nfkd, "{line}");
    }
    assert!(count > 19_000);
}

/// Returns the lines of a file of tests without comments, or nothing if the
/// file is not there.
fn cases(name: &str) -> Vec<String> {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../build/suites/ucd/");
    let text = std::fs::read_to_string(format!("{root}{name}")).unwrap_or_default();
    let lines = text.lines().map(|line| line.split('#').next());
    let lines = lines.flatten().map(str::trim);
    lines
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Checks a function that finds places in text against a file of tests.
fn check_breaks(name: &str, find: impl Fn(&str) -> Vec<usize>) {
    let mut wrong = Vec::new();
    for line in cases(name) {
        let mut text = String::new();
        let mut wanted = Vec::new();
        for part in line.split_whitespace() {
            match part {
                "÷" => wanted.push(text.len()),
                "×" => {}
                code => {
                    let code = u32::from_str_radix(code, 16).expect("it is a number");
                    text.extend(char::from_u32(code));
                }
            }
        }
        wanted.retain(|at| *at > 0 && *at < text.len());
        let found = find(&text);
        if found != wanted {
            wrong.push(format!("{line}: {found:?} is not {wanted:?}"));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} wrong\n{}",
        wrong.len(),
        wrong[..wrong.len().min(12)].join("\n")
    );
}

#[test]
fn text_is_split() {
    check_breaks("GraphemeBreakTest.txt", |text| {
        let mut found = Vec::new();
        segment::graphemes(text, |at| found.push(at));
        found
    });
}

#[test]
fn lines_are_broken() {
    let rules = LineRules {
        strictness: Strictness::Strict,
        ..LineRules::default()
    };
    check_breaks("LineBreakTest.txt", |text| {
        let mut found = Vec::new();
        line_breaks(text, rules, |at, _| found.push(at));
        found
    });
}

/// Returns a text with a bar at every place where a line can end.
fn parted(text: &str) -> String {
    let rules = LineRules {
        is_practical: true,
        ..LineRules::default()
    };
    let mut ends = Vec::new();
    line_breaks(text, rules, |at, _| ends.push(at));
    let mut made = text.to_owned();
    for at in ends.into_iter().rev() {
        made.insert(at, '|');
    }
    made
}

#[test]
fn words_without_spaces_are_found() {
    assert_eq!(parted("ภาษาไทยภาษาไทย"), "ภาษา|ไทย|ภาษา|ไทย");
    assert_eq!(parted("ภาษาខ្មែរ"), "ภาษา|ខ្មែរ");
    assert_eq!(parted("ភាសាខ្មែរភាសាខ្មែរ"), "ភាសាខ្មែរ|ភាសាខ្មែរ");
    assert_eq!(parted("မြန်မာစာမြန်မာစာ"), "မြန်မာ|စာ|မြန်မာ|စာ");
    assert_eq!(parted("ພາສາລາວພາສາລາວ"), "ພາສາ|ລາວ|ພາສາ|ລາວ");
    let mut found = Vec::new();
    segment::words("ไทย ภาษาไทย", |at| found.push(at));
    assert_eq!(found, [9, 10, 22]);
    for c in ['\u{e40}', '\u{e31}', '\u{17d2}', '\u{1039}', 'ก', 'ໆ'] {
        parted(&c.to_string().repeat(50));
    }
}

#[test]
fn words_are_found() {
    let mut found = Vec::new();
    segment::words("Can't pay 3.50, no?", |at| found.push(at));
    assert_eq!(found, [5, 6, 9, 10, 14, 15, 16, 18]);
    found.clear();
    segment::sentences("Mr. Fox ran. He won! 3.5 is so.", |at| found.push(at));
    assert_eq!(found, [4, 13, 21]);
}

#[test]
fn directions_are_found() {
    let mut wrong = Vec::new();
    for line in cases("BidiCharacterTest.txt") {
        let fields: Vec<&str> = line.split(';').collect();
        let codes = fields[0].split_whitespace();
        let text: String = codes
            .filter_map(|code| u32::from_str_radix(code, 16).ok().and_then(char::from_u32))
            .collect();
        let base: u8 = fields[2].parse().expect("it is a number");
        let found = bidi::levels(&bidi::classify(&text), base);
        let wanted = fields[3].split_whitespace();
        let is_right = found
            .iter()
            .zip(wanted)
            .all(|(level, wanted)| wanted == "x" || wanted == level.to_string());
        if !is_right {
            wrong.push(format!("{line}: {found:?}"));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} wrong\n{}",
        wrong.len(),
        wrong[..wrong.len().min(8)].join("\n")
    );
}
