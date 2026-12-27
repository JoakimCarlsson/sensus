//! Tests.

use crate::data::Table;
use crate::decimal::Decimal;
use crate::negotiate::folder;
use crate::number::{self, CurrencyDisplay, Digits, Grouping, Kind, Notation, SignDisplay};
use crate::part::join;
use crate::plural::{Plural, Rules};
use crate::tag::Tag;
use time::round::Mode;

/// Returns the canonical form of a tag.
fn canonical(text: &str) -> String {
    Tag::parse(text).map_or("invalid".into(), |tag| tag.canonical().to_string())
}

#[test]
fn tags_become_canonical() {
    for (from, to) in [
        ("CMN-hANS", "zh-Hans"),
        ("sgn-GR", "gss"),
        ("de-DD", "de-DE"),
        ("cmn-hans-cn-u-ca-t-ca-x-t-u", "zh-Hans-CN-t-ca-u-ca-x-t-u"),
        ("sl-rozaj-biske-1994", "sl-1994-biske-rozaj"),
        ("und-u-ca-islamicc", "und-u-ca-islamic-civil"),
        ("und-u-rg-no23", "und-u-rg-no50"),
        ("und-u-kn-yes", "und-u-kn"),
        ("und-u-tz-eire", "und-u-tz-iedub"),
        ("en-a", "invalid"),
        ("de-1996-1996", "invalid"),
    ] {
        assert_eq!(canonical(from), to, "{from}");
    }
}

#[test]
fn scripts_and_regions_are_guessed() {
    let tag = |text| Tag::parse(text).unwrap();
    assert_eq!(tag("en").maximized().to_string(), "en-Latn-US");
    assert_eq!(tag("zh-TW").maximized().to_string(), "zh-Hant-TW");
    assert_eq!(tag("zh-Hant-TW").minimized().to_string(), "zh-TW");
    assert_eq!(folder(&tag("zh-TW")), "zh-Hant");
    assert_eq!(folder(&tag("sv-SE")), "sv");
}

#[test]
fn tables_layer_regions_over_languages() {
    let get = |folder, key: &str| Table::load("numbers", folder).get(key).map(str::to_owned);
    assert_eq!(get("en", "latn/decimal").as_deref(), Some("."));
    assert_eq!(get("de", "latn/decimal").as_deref(), Some(","));
    assert_eq!(get("de", "latn/group").as_deref(), Some("."));
    assert_eq!(get("de-CH", "latn/group").as_deref(), Some("'"));
}

/// Returns a rounded number as text.
fn rounded(text: &str, exponent: i32, step: u32, mode: Mode) -> String {
    let mut number = Decimal::parse(text).unwrap();
    number.round(exponent, step, mode);
    let digits: String = number.digits.iter().map(ToString::to_string).collect();
    format!("{digits}e{}", number.point)
}

#[test]
fn decimals_are_rounded() {
    assert_eq!(rounded("1.25", -1, 1, Mode::HalfEven), "12e1");
    assert_eq!(rounded("1.25", -1, 1, Mode::HalfExpand), "13e1");
    assert_eq!(rounded("999.5", 0, 1, Mode::HalfExpand), "1e4");
    assert_eq!(rounded("0.04", -1, 1, Mode::HalfExpand), "e0");
    assert_eq!(rounded("0.04", -1, 1, Mode::Ceil), "1e0");
    assert_eq!(rounded("0.004", -1, 1, Mode::HalfExpand), "e0");
    assert_eq!(rounded("1.125", -2, 5, Mode::HalfExpand), "115e1");
    assert_eq!(rounded("1.124", -2, 5, Mode::HalfExpand), "11e1");
    assert_eq!(rounded("1.175", -2, 25, Mode::HalfExpand), "125e1");
}

#[test]
fn plurals_follow_the_rules() {
    let select = |language, text: &str, length| {
        Rules::new(&Tag::parse(language).unwrap(), false).select(
            &Decimal::parse(text).unwrap(),
            length,
            0,
        )
    };
    assert_eq!(select("en", "1", 0), Plural::One);
    assert_eq!(select("en", "1", 1), Plural::Other);
    assert_eq!(select("pl", "3", 0), Plural::Few);
    assert_eq!(select("pl", "12", 0), Plural::Many);
    assert_eq!(select("pl", "1.5", 1), Plural::Other);
    assert_eq!(select("ar", "103", 0), Plural::Few);
    let ordinal = Rules::new(&Tag::parse("en").unwrap(), true);
    assert_eq!(ordinal.select(&Decimal::from_f64(22.0), 0, 0), Plural::Two);
    assert_eq!(
        ordinal.select(&Decimal::from_f64(11.0), 0, 0),
        Plural::Other
    );
}

/// Returns options that write numbers with some digits after the point.
fn options(kind: Kind, notation: Notation, fraction: (usize, usize)) -> number::Options {
    let is_compact = matches!(notation, Notation::Compact { .. });
    number::Options {
        kind,
        notation,
        digits: Digits {
            whole: 1,
            fraction: Some(fraction),
            significant: is_compact.then_some((1, 2)),
            priority: if is_compact {
                number::Priority::MorePrecision
            } else {
                number::Priority::Auto
            },
            step: 1,
            mode: Mode::HalfExpand,
            strips_zeros: false,
        },
        grouping: if is_compact {
            Grouping::Min2
        } else {
            Grouping::Auto
        },
        sign: SignDisplay::Auto,
    }
}

/// Returns a formatter for a language with its usual digits.
fn formatter(tag: &str, options: number::Options) -> number::Formatter {
    let tag = Tag::parse(tag).unwrap();
    number::Formatter::new(&tag, &number::usual_system(&tag), options)
}

#[test]
fn numbers_are_written() {
    let plain = |tag, value: f64| {
        join(
            &formatter(tag, options(Kind::Plain, Notation::Standard, (0, 3))).format(&value.into()),
        )
    };
    assert_eq!(plain("en", 1_234_567.891), "1,234,567.891");
    assert_eq!(plain("en-IN", 1_234_567.0), "12,34,567");
    assert_eq!(plain("es", 1234.0), "1234");
    assert_eq!(plain("ar-EG", -12.0), "\u{61c}-١٢");
    assert_eq!(plain("en", f64::NEG_INFINITY), "-∞");
    let money = |tag, code: &str, display, accounting, value: f64| {
        let kind = Kind::Currency(code.into(), display, accounting);
        let digits = number::currency_digits(code);
        join(
            &formatter(tag, options(kind, Notation::Standard, (digits, digits)))
                .format(&value.into()),
        )
    };
    let symbol = CurrencyDisplay::Symbol;
    assert_eq!(
        money("sv", "SEK", symbol, false, 1234.5),
        "1\u{a0}234,50\u{a0}kr"
    );
    assert_eq!(money("en", "USD", symbol, true, -5.0), "($5.00)");
    assert_eq!(money("en", "CHF", symbol, false, 5.0), "CHF\u{a0}5.00");
    assert_eq!(money("ja", "JPY", symbol, false, 5.0), "￥5");
    assert_eq!(
        money("en", "USD", CurrencyDisplay::Name, false, 1.0),
        "1.00 US dollars"
    );
    let compact = |tag, is_long, value: f64| {
        join(
            &formatter(
                tag,
                options(Kind::Plain, Notation::Compact { is_long }, (0, 0)),
            )
            .format(&value.into()),
        )
    };
    assert_eq!(compact("en", false, 999_999.0), "1M");
    assert_eq!(compact("en", false, 1500.0), "1.5K");
    assert_eq!(compact("de", true, 987_654_321.0), "988 Millionen");
    assert_eq!(compact("de", false, 98_765.0), "98.765");
}

#[test]
fn units_and_ranges_are_written() {
    let unit = |tag, unit: &str, width, value: f64| {
        let kind = Kind::Unit(unit.into(), width);
        join(&formatter(tag, options(kind, Notation::Standard, (0, 3))).format(&value.into()))
    };
    assert_eq!(
        unit("en", "kilometer-per-hour", number::Width::Long, 1.0),
        "1 kilometer per hour"
    );
    assert_eq!(
        unit("en", "liter-per-kilometer", number::Width::Short, 2.0),
        "2 L/km"
    );
    assert_eq!(unit("pl", "day", number::Width::Long, 5.0), "5 dni");
    let range = |tag, code: &str, sign, one: f64, two: f64| {
        let kind = Kind::Currency(code.into(), CurrencyDisplay::Symbol, false);
        let digits = if sign == SignDisplay::Always { 2 } else { 0 };
        let options = number::Options {
            sign,
            ..options(kind, Notation::Standard, (digits, digits))
        };
        join(&formatter(tag, options).format_range(&one.into(), &two.into()))
    };
    assert_eq!(
        range("en-US", "USD", SignDisplay::Auto, 3.0, 5.0),
        "$3 – $5"
    );
    assert_eq!(range("en-US", "USD", SignDisplay::Auto, 2.9, 3.1), "~$3");
    assert_eq!(
        range("en-US", "USD", SignDisplay::Always, 2.9, 3.1),
        "+$2.90–3.10"
    );
    assert_eq!(
        range("pt-PT", "EUR", SignDisplay::Auto, 3.0, 5.0),
        "3 - 5\u{a0}€"
    );
}
