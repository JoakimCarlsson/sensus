//! Runs the URL data of web-platform-tests from `build/suites`.

use encoding::Encoding;
use json::Json;
use url::{Part, Set, Url, percent_encode, public_suffix, registrable_domain};

/// Loads a data file, or nothing when the suites are not there.
fn load(name: &str) -> Json {
    let root = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../build/suites/wpt/url/resources/"
    );
    match std::fs::read_to_string(format!("{root}{name}")) {
        Ok(text) => Json::parse(&text).unwrap(),
        Err(_) => Json::Null,
    }
}

/// Returns a part of an address the way scripts see it.
fn part(url: &Url, name: &str) -> String {
    let prefixed = |mark: char, value: Option<&str>| match value {
        Some(value) if !value.is_empty() => format!("{mark}{value}"),
        _ => String::new(),
    };
    match name {
        "href" => url.to_string(),
        "origin" => url.origin(),
        "protocol" => format!("{}:", url.scheme()),
        "username" => url.username().into(),
        "password" => url.password().into(),
        "host" => url.host_and_port(),
        "hostname" => url.hostname(),
        "port" => url.port().map(|port| port.to_string()).unwrap_or_default(),
        "pathname" => url.path(),
        "search" => prefixed('?', url.query()),
        _ => prefixed('#', url.fragment()),
    }
}

/// Reports failures, if any.
fn finish(total: usize, failures: &[String]) {
    println!("{} of {total} passed", total - failures.len());
    for failure in failures.iter().take(40) {
        println!("{failure}");
    }
    assert!(failures.is_empty(), "{} failures", failures.len());
}

#[test]
fn addresses_are_parsed() {
    let mut failures = Vec::new();
    let mut total = 0;
    for name in ["urltestdata.json", "urltestdata-javascript-only.json"] {
        for test in load(name).items() {
            let Some(input) = test.get("input").as_str() else {
                continue;
            };
            total += 1;
            let base = test.get("base").as_str();
            let parsed_base = base.and_then(|base| Url::parse(base, None));
            let got = if base.is_some() && parsed_base.is_none() {
                None
            } else {
                Url::parse(input, parsed_base.as_ref())
            };
            if test.get("failure").as_bool() == Some(true) {
                if let Some(got) = got {
                    failures.push(format!("{input:?} on {base:?} gave {got}"));
                }
                continue;
            }
            let Some(got) = got else {
                failures.push(format!("{input:?} on {base:?} failed"));
                continue;
            };
            for (name, wanted) in test.members() {
                let known = [
                    "href", "origin", "protocol", "username", "password", "host", "hostname",
                    "port", "pathname", "search", "hash",
                ];
                if !known.contains(&name.as_str()) {
                    continue;
                }
                let found = part(&got, name);
                if Some(found.as_str()) != wanted.as_str() {
                    failures.push(format!("{input:?} {name}: {found:?}, wanted {wanted}"));
                }
            }
        }
    }
    finish(total, &failures);
}

#[test]
fn parts_are_set() {
    let mut failures = Vec::new();
    let mut total = 0;
    for (name, tests) in load("setters_tests.json").members() {
        let which = match name.as_str() {
            "protocol" => Part::Protocol,
            "username" => Part::Username,
            "password" => Part::Password,
            "host" => Part::Host,
            "hostname" => Part::Hostname,
            "port" => Part::Port,
            "pathname" => Part::Pathname,
            "search" => Part::Search,
            "hash" => Part::Hash,
            _ => continue,
        };
        for test in tests.items() {
            total += 1;
            let href = test.get("href").as_str().unwrap();
            let value = test.get("new_value").as_str().unwrap();
            let mut url = Url::parse(href, None).unwrap();
            url.set(which, value);
            for (key, wanted) in test.get("expected").members() {
                let found = part(&url, key);
                if Some(found.as_str()) != wanted.as_str() {
                    failures.push(format!(
                        "{href} {name}={value:?} {key}: {found:?}, wanted {wanted}"
                    ));
                }
            }
        }
    }
    finish(total, &failures);
}

/// Names in the suite that use code points Unicode 17 leaves unassigned, which
/// its own mapping table disallows.
const UNASSIGNED: [&str; 2] = ["xn--t92s.", "xn--5cb172r175fug38a."];

#[test]
fn domains_become_ascii() {
    let mut failures = Vec::new();
    let mut total = 0;
    for name in ["toascii.json", "IdnaTestV2.json", "IdnaTestV2-removed.json"] {
        for test in load(name).items() {
            let Some(input) = test.get("input").as_str().filter(|text| !text.is_empty()) else {
                continue;
            };
            total += 1;
            let mut encoded = String::new();
            percent_encode(&mut encoded, input, Set::Component);
            let got = Url::parse(&format!("https://{encoded}/x"), None).map(|url| url.hostname());
            let output = test.get("output").as_str();
            if output.is_some_and(|name| UNASSIGNED.iter().any(|stale| name.starts_with(stale))) {
                continue;
            }
            if got.as_deref() != output {
                failures.push(format!("{input:?}: {got:?}, wanted {}", test.get("output")));
            }
        }
    }
    finish(total, &failures);
}

#[test]
fn queries_use_the_encoding_of_the_page() {
    let mut failures = Vec::new();
    let mut total = 0;
    for test in load("percent-encoding.json").items() {
        let Some(input) = test.get("input").as_str() else {
            continue;
        };
        for (label, wanted) in test.get("output").members() {
            total += 1;
            let encoding = Encoding::for_label(label).unwrap();
            let address = format!("https://doesnotmatter.invalid/?{input}#{input}");
            let url = Url::parse_encoded(&address, None, encoding).unwrap();
            if url.query() != wanted.as_str() {
                failures.push(format!(
                    "{input:?} {label}: {:?}, wanted {wanted}",
                    url.query()
                ));
            }
        }
    }
    finish(total, &failures);
}

#[test]
fn suffixes_follow_the_list() {
    assert_eq!(public_suffix("www.example.co.uk"), "co.uk");
    assert_eq!(
        registrable_domain("www.example.co.uk"),
        Some("example.co.uk")
    );
    assert_eq!(registrable_domain("co.uk"), None);
    assert_eq!(registrable_domain("a.b.c.kobe.jp"), Some("b.c.kobe.jp"));
    assert_eq!(registrable_domain("www.city.kobe.jp"), Some("city.kobe.jp"));
    assert_eq!(registrable_domain("a.unlisted"), Some("a.unlisted"));
    assert_eq!(registrable_domain("me.github.io"), Some("me.github.io"));
}
