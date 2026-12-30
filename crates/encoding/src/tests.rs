//! Tests of labels, decoding, encoding and detection.

use crate::{Decoder, Encoding, decode, encode, sniff};

/// Returns the encoding with a label that exists.
fn named(label: &str) -> Encoding {
    Encoding::for_label(label).unwrap()
}

/// Encodes with numeric references for missing characters.
fn write(text: &str, label: &str) -> Vec<u8> {
    encode(text, named(label), &mut |c, out| {
        out.extend(format!("&#{};", u32::from(c)).bytes());
    })
}

#[test]
fn labels_ignore_case_and_space() {
    assert_eq!(named(" LATIN1\n").name(), "windows-1252");
    assert_eq!(named("utf8"), Encoding::UTF_8);
    assert_eq!(named("iso-8859-8-i").name(), "ISO-8859-8-I");
    assert_eq!(Encoding::for_label("utf-7"), None);
}

#[test]
fn text_survives_a_round_trip() {
    for (label, text) in [
        ("windows-1252", "naïve €5 “x”"),
        ("koi8-r", "Привет, мир"),
        ("gbk", "汉字 abc €"),
        ("gb18030", "汉字 😀 ﷽ \u{e7c7}"),
        ("big5", "漢字測試"),
        ("euc-jp", "日本語 ｶﾅ"),
        ("shift_jis", "日本語 ｶﾅ 表"),
        ("iso-2022-jp", "日本語 mixed 表 ¥"),
        ("euc-kr", "한국어 뷁"),
        ("x-user-defined", "a\u{f7ff}"),
    ] {
        let bytes = write(text, label);
        assert_eq!(decode(&bytes, named(label)), text, "{label}");
        let mut decoder = Decoder::new(named(label));
        let mut out = String::new();
        for byte in &bytes {
            assert!(decoder.decode(&[*byte], false, &mut out), "{label}");
        }
        assert!(decoder.decode(&[], true, &mut out));
        assert_eq!(out, text, "{label} in pieces");
    }
}

#[test]
fn errors_become_replacement_characters() {
    assert_eq!(
        decode(b"a\xffb\xe2\x82", Encoding::UTF_8),
        "a\u{fffd}b\u{fffd}"
    );
    assert_eq!(decode(b"\x81\x20", named("shift_jis")), "\u{fffd} ");
    assert_eq!(decode(b"abc", named("iso-2022-kr")), "\u{fffd}");
    assert_eq!(decode(&[0, 0xd8, b'a', 0], Encoding::UTF_16LE), "\u{fffd}a");
    assert_eq!(write("é☃", "windows-1252"), b"\xe9&#9731;");
}

#[test]
fn pages_declare_their_encoding() {
    let fallback = named("windows-1252");
    let found = |text: &str| sniff(text.as_bytes(), None, fallback).name();
    assert_eq!(found("<meta charset=koi8-r>"), "KOI8-R");
    assert_eq!(
        found(
            "<!-- <meta charset=big5> --><p x='<meta charset=gbk>'><meta http-equiv=Content-Type content='text/html; charset=\"Shift_JIS\"'>"
        ),
        "Shift_JIS"
    );
    assert_eq!(
        found("<meta content='text/html; charset=gbk'>"),
        "windows-1252"
    );
    assert_eq!(found("<meta charset=utf-16>"), "UTF-8");
    assert_eq!(
        sniff(b"\xfe\xff", Some(Encoding::UTF_8), fallback),
        Encoding::UTF_16BE
    );
}

/// Checks that a declaration after the first kilobyte of a head counts.
#[test]
fn heads_declare_late() {
    let fallback = named("windows-1252");
    let pad = "\n".repeat(1100);
    let head = format!(
        "<!DOCTYPE html>\n<head>\n<title>x</title><script></script>\n<link rel=match href=x>{pad}<meta charset=\"windows-1251\">\n</head>"
    );
    assert_eq!(
        sniff(head.as_bytes(), None, fallback).name(),
        "windows-1251"
    );
    let after = format!("<head>{pad}</head><meta charset=\"windows-1251\">");
    assert_eq!(
        sniff(after.as_bytes(), None, fallback).name(),
        "windows-1252"
    );
}
