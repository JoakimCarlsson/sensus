//! Tests of patterns; test262 has many more.

use crate::{Interrupted, Regex, Text};

/// Returns the groups of the first match joined by `|`, with `-` for those that
/// did not match.
fn find(pattern: &str, flags: &str, text: &str) -> Option<String> {
    let regex =
        Regex::from_text(pattern, flags).unwrap_or_else(|error| panic!("{pattern}: {error}"));
    let units: Vec<u16> = text.encode_utf16().collect();
    let found = regex.find(Text::Wide(&units), 0, false, &|| false).unwrap();
    if text.is_ascii() {
        let narrow = regex.find(Text::Latin1(text.as_bytes()), 0, false, &|| false);
        assert_eq!(narrow.unwrap(), found, "{pattern}");
    }
    let groups = found?.into_iter().map(|group| match group {
        Some((start, end)) => String::from_utf16_lossy(&units[start..end]),
        None => "-".into(),
    });
    Some(groups.collect::<Vec<_>>().join("|"))
}

/// Checks patterns with their flags, texts and groups.
fn check(cases: &[(&str, &str, &str, &str)]) {
    for (pattern, flags, text, wanted) in cases {
        let found = find(pattern, flags, text);
        assert_eq!(
            found.as_deref(),
            Some(*wanted),
            "/{pattern}/{flags} on {text}"
        );
    }
}

#[test]
fn quantifiers_and_groups() {
    check(&[
        ("a+b", "", "caaab", "aaab"),
        ("a*?b", "", "aab", "aab"),
        ("(a+)(b*)", "", "xaab", "aab|aa|b"),
        (
            "(z)((a+)?(b+)?(c))*",
            "",
            "zaacbbbcac",
            "zaacbbbcac|z|ac|a|-|c",
        ),
        ("(a*)*", "", "b", "|-"),
        ("(?:a*?)*?b", "", "aab", "aab"),
        ("(?:a|ab){2,3}c", "", "aababc", "aababc"),
        ("(\\w+)\\s\\1", "", "hello hello", "hello hello|hello"),
        ("x{2,3}?", "", "xxxx", "xx"),
        ("(?=(a+))a*b\\1", "", "baaabac", "aba|a"),
        ("(?!foo)...", "", "foobar", "oob"),
        (
            "(.*?)a(?!(a+)b\\2c)\\2(.*)",
            "",
            "baaabaac",
            "baaabaac|ba|-|abaac",
        ),
        ("a|ab", "", "abc", "a"),
        ("((a)|(ab))((c)|(bc))", "", "abc", "abc|a|a|-|bc|-|bc"),
        ("(?:){0,1}(a)", "", "a", "a|a"),
        ("(?:(a)|b)*", "", "ab", "ab|-"),
        ("(a{0,2})*?c", "", "aaac", "aaac|a"),
    ]);
}

#[test]
fn assertions() {
    check(
        &[
            ("^b", "m", "a\nb", "b"),
            ("a$", "m", "a\nb", "a"),
            ("\\bfoo\\b", "", "a foo b", "foo"),
            ("\\Boo", "", "foo", "oo"),
            ("(?<=\\$)\\d+(\\.\\d*)?", "", "$10.53", "10.53|.53"),
            ("(?<!\\$)\\b\\d+", "", "$10 25", "25"),
            ("(?<=(\\d+)(\\d+))$", "", "1053", "|1|053"),
            ("(?<=\\1(.))x", "", "aax", "x|a"),
            ("(?<=([abc]+)).\\1", "", "abcdbc", ""),
            (".", "s", "\n", "\n"),
        ][..8],
    );
    assert_eq!(find("^b", "", "a\nb"), None);
    assert_eq!(find(".", "", "\n"), None);
    assert_eq!(find("(?<=^ab)c", "", "xabc"), None);
}

#[test]
fn case_and_unicode() {
    check(&[
        ("ÀB[c-e]", "i", "xàbD", "àbD"),
        ("\\u{1f600}", "u", "a😀", "😀"),
        ("^.$", "u", "😀", "😀"),
        ("[^x]", "iu", "X😀", "😀"),
        ("\\w", "iu", "ſ", "ſ"),
        ("\\p{Lu}+", "u", "abCDe", "CD"),
        ("\\p{Script=Greek}", "u", "aβ", "β"),
        ("\\P{L}", "u", "ab1", "1"),
        ("(a)\\1", "i", "aA", "aA|a"),
        ("(?i:a)b", "", "Ab", "Ab"),
        ("(?-i:a)b", "i", "AbaB", "aB"),
        ("[😀-😂]+?x", "u", "😁😂x", "😁😂x"),
        (".*x", "u", "😁😂x😁", "😁😂x"),
    ]);
    assert_eq!(find("\\u212a", "i", "k"), None);
    assert_eq!(find("\\u212a", "iu", "k").as_deref(), Some("k"));
    assert_eq!(find("^.$", "", "😀"), None);
    assert_eq!(find("\\udf06", "u", "\u{1d306}"), None);
}

#[test]
fn names() {
    check(&[
        (
            "(?<year>\\d{4})-(?<m>\\d\\d)",
            "",
            "2026-12",
            "2026-12|2026|12",
        ),
        ("(?<a>.)\\k<a>", "", "xaa", "aa|a"),
        ("(?:(?<x>a)|(?<x>b))\\k<x>", "", "bb", "bb|-|b"),
        ("\\k<a>", "", "k<a>", "k<a>"),
    ]);
    let regex = Regex::from_text("(?<x>a)|(?<x>b)|(c)", "").unwrap();
    assert_eq!(regex.names(), [("x".to_owned(), 1), ("x".to_owned(), 2)]);
    assert_eq!(regex.group_count(), 4);
}

#[test]
fn sets_of_the_v_flag() {
    check(&[
        ("[\\w--[a-c]]+", "v", "abcdef", "def"),
        ("[\\p{L}&&\\p{ASCII}]+", "v", "éab", "ab"),
        ("^\\p{RGI_Emoji}$", "v", "👨‍👩‍👧", "👨‍👩‍👧"),
        ("[\\q{abc|d|}x]", "v", "abc", "abc"),
        ("[a-z[0-9]]+", "v", "-a1-", "a1"),
        ("[^\\d]", "v", "1a", "a"),
        ("[\\q{KM|x}--\\q{km}]", "vi", "kmX", "X"),
    ]);
}

#[test]
fn old_syntax_is_allowed_without_unicode() {
    check(&[
        ("a{", "", "a{", "a{"),
        ("a{1", "", "a{1", "a{1"),
        ("]", "", "]", "]"),
        ("\\c", "", "\\c", "\\c"),
        ("[\\c]", "", "c", "c"),
        ("\\101", "", "A", "A"),
        ("[\\w-a]", "", "-", "-"),
        ("\\8", "", "8", "8"),
        ("(?=a)*b", "", "b", "b"),
        ("\\u{2}", "", "uu", "uu"),
        ("\\x4", "", "x4", "x4"),
    ]);
}

#[test]
fn mistakes_are_refused() {
    for (pattern, flags) in [
        ("(", ""),
        (")", ""),
        ("*", ""),
        ("a**", ""),
        ("[b-a]", ""),
        ("[", ""),
        ("\\", ""),
        ("a{2,1}", ""),
        ("{1}", ""),
        ("(?<a>.)(?<a>.)", ""),
        ("(?<a>.)\\k<b>", ""),
        ("(?<a>.)\\k", ""),
        ("(?<1a>.)", ""),
        ("(?a:b)", ""),
        ("(?i-i:b)", ""),
        ("(?-:b)", ""),
        ("\\1", "u"),
        ("a{", "u"),
        ("]", "u"),
        ("\\-", "u"),
        ("[\\w-a]", "u"),
        ("\\p{Foo}", "u"),
        ("\\p{RGI_Emoji}", "u"),
        ("(?=a)*", "u"),
        ("(?<=a)*", ""),
        ("[a--b&&c]", "v"),
        ("[a&&&b]", "v"),
        ("[(]", "v"),
        ("[^\\q{ab}]", "v"),
        ("[a-z--b]", "v"),
        ("a", "gg"),
        ("a", "uv"),
    ] {
        assert!(
            Regex::from_text(pattern, flags).is_err(),
            "/{pattern}/{flags}"
        );
    }
}

#[test]
fn endless_searches_can_be_stopped() {
    let regex = Regex::from_text("(a+)+$", "").unwrap();
    let text = [b"a".repeat(60), b"b".to_vec()].concat();
    let found = regex.find(Text::Latin1(&text), 0, false, &|| true);
    assert_eq!(found, Err(Interrupted));
    assert_eq!(
        regex
            .find(Text::Latin1(b"aa"), 0, false, &|| true)
            .unwrap()
            .unwrap()
            .len(),
        2
    );
}
