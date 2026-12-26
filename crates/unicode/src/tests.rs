//! Tests of properties, normalization and domain names.

use crate::{
    BidiClass, Category, Form, bidi_class, category, combining_class, domain_to_ascii,
    domain_to_unicode, normalize,
};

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
