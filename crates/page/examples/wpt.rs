//! Runs tests of the web platform against the server of the suite, which must
//! run already: `wpt serve --config <file>`.
//!
//! Usage: `wpt <suite> [filter]...`. A filter is a folder, a test or a file
//! `x.list` with a test to a line, as `tools/wpt.mjs` writes them. Results go to
//! `build/wpt.txt`, one test to a line. With `--one <path>` a single test runs in
//! this process and prints what it reports. With `PICTURES` in the environment
//! pages are compared with those they should look like instead; one that names
//! none has only to be shown.

use dom::{NodeRef, Tree};
use page::{Page, Settings};
use paint::Surface;
use render::Shot;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use url::Url;
use web::fetching::Response;

/// How long a test may take.
const LIMIT: Duration = Duration::from_secs(5);
/// The address tests are at.
const HOST: &str = "http://web-platform.test:8000";
/// The address of tests that need a safe one.
const SECURE_HOST: &str = "https://web-platform.test:8443";
/// The address of tests that need HTTP/2.
const HTTP2_HOST: &str = "https://web-platform.test:9000";
/// Replaces the script that shows results.
const REPORT: &str = "
setup({ output: false });
add_result_callback(function (test) { console.log('TRACE ' + test.status + ' ' + test.name); });
add_completion_callback(function (tests, status) {
    var bad = tests.filter(function (test) { return test.status !== 0; });
    console.log('WPT ' + status.status + ' ' + (tests.length - bad.length) + ' ' + tests.length
        + (status.message ? ' ' + status.message : ''));
    bad.forEach(function (test) {
        console.log(('BAD ' + test.name + ' :: ' + test.message).replace(/\\s+/g, ' '));
    });
    console.log('END');
});";

/// Returns the settings of a page that runs a test.
fn settings(is_done: Arc<AtomicBool>) -> Settings {
    let local = "127.0.0.1".parse().expect("the address is valid");
    let names = [
        "web-platform.test",
        ".web-platform.test",
        "not-web-platform.test",
        ".not-web-platform.test",
    ];
    let hosts = names.map(|name| (name.to_owned(), local)).to_vec();
    Settings {
        config: net::Config {
            hosts,
            ..net::Config::default()
        },
        user_agent: "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/151.0.0.0 Safari/537.36".to_owned(),
        language: "en-US,en;q=0.9".to_owned(),
        headers: Vec::new(),
        proxy: None,
        insecure: true,
        size: (800.0, 600.0),
        private: true,
        console: Some(Arc::new(move |_, text| {
            if text == "END" {
                is_done.store(true, Ordering::Relaxed);
            } else if !text.starts_with("TRACE ") || std::env::var_os("WPT_TRACE").is_some() {
                println!("{text}");
            }
        })),
        origins: None,
        answer: Some(Arc::new(|request| {
            let is_report = request.url.path() == "/resources/testharnessreport.js";
            is_report.then(|| {
                let kind = ("Content-Type".to_owned(), "text/javascript".to_owned());
                let body = REPORT.as_bytes().to_vec();
                Ok(Response::new(request.url.clone(), 200, vec![kind], body))
            })
        })),
    }
}

/// Returns how long a test may take: the suite marks those that need much
/// longer than others.
fn limit() -> Duration {
    if std::env::var_os("WPT_LONG").is_some() {
        LIMIT * 6
    } else {
        LIMIT
    }
}

/// Reports whether a test below a folder says that it takes long.
fn is_long(root: &Path, test: &str) -> bool {
    let file = test
        .split('?')
        .next()
        .unwrap_or(test)
        .trim_start_matches('/');
    let made = [".any.", ".window."]
        .iter()
        .filter(|_| file.ends_with(".html"))
        .find_map(|kind| Some(&file[..file.rfind(kind)? + kind.len()]));
    let file = made.map_or_else(|| file.to_owned(), |start| format!("{start}js"));
    let source = std::fs::read(root.join(file)).unwrap_or_default();
    let source = String::from_utf8_lossy(&source);
    [
        "name=\"timeout\" content=\"long\"",
        "name=timeout content=long",
        "META: timeout=long",
    ]
    .iter()
    .any(|mark| source.contains(mark))
}

/// Runs one test in this process.
fn run_one(path: &str) {
    let is_done = Arc::new(AtomicBool::new(false));
    let page = Page::new(settings(is_done.clone()));
    web::audio::IS_FREE.store(true, Ordering::Relaxed);
    page.navigate(address(path));
    page.run(limit(), |_| is_done.load(Ordering::Relaxed));
    let _ = std::io::stdout().flush();
    std::process::exit(0);
}

/// Returns the address of a test.
fn address(path: &str) -> Url {
    let is_safe = [
        ".https.",
        ".serviceworker.",
        ".serviceworker-module.",
        "wpt_flags=https",
    ];
    let host = if path.contains(".h2.") || path.contains("wpt_flags=h2") {
        HTTP2_HOST
    } else if is_safe.iter().any(|mark| path.contains(mark)) {
        SECURE_HOST
    } else {
        HOST
    };
    let text = match std::fs::canonicalize(path) {
        Ok(file) => format!("file://{}", file.display()),
        Err(_) => format!("{host}{path}"),
    };
    Url::parse(&text, None).expect("the address is valid")
}

/// Reports whether an element has a class.
fn has_class(node: NodeRef, wanted: &str) -> bool {
    let element = node.as_element();
    let classes = element.and_then(|own| own.attribute(dom::name::class));
    classes.is_some_and(|own| own.split_ascii_whitespace().any(|own| own == wanted))
}

/// Reports whether a test only asks that nothing breaks, which its name says.
fn is_crash_test(path: &str) -> bool {
    path.contains("-crash.") || path.contains("/crashtests/")
}

/// Shows a page and takes a picture of it once it says it is ready. Returns
/// also the pages it should look like or not, with how far it may be off.
fn picture(url: Url) -> Option<(Surface, Vec<Reference>)> {
    let page = Page::new(settings(Arc::new(AtomicBool::new(false))));
    let mut device = page.web.device.get();
    (device.width, device.height) = (800.0, 600.0);
    page.web.device.set(device);
    page.navigate(url.clone());
    let document = || {
        let window = page.web.main_window()?;
        Some(page.web.scope_of(window)?.document())
    };
    let is_there = || {
        document().filter(|document| {
            web::document::info(*document).is_some_and(|info| {
                info.is_over.get() && info.url.borrow().to_string() != "about:blank"
            })
        })
    };
    let settle = || {
        for _ in 0..3 {
            let _ = page.web.view_of(document()?);
            let seen = AtomicUsize::new(0);
            page.run(Duration::from_millis(400), |_| {
                let is_loading = document()
                    .and_then(web::document::info)
                    .is_some_and(|info| info.blockers.get() > 0);
                !is_loading && seen.fetch_add(1, Ordering::Relaxed) > 30
            });
        }
        Some(())
    };
    page.run(LIMIT, |_| is_there().is_some());
    let shown = if is_crash_test(&url.path()) {
        is_there().or_else(document)
    } else {
        is_there()
    };
    let root = web::document::root_element(shown?);
    let is_waiting = || {
        document()
            .and_then(web::document::root_element)
            .is_some_and(|root| has_class(root, "reftest-wait"))
    };
    settle();
    if is_waiting() {
        let window = page.web.main_window()?;
        let scope = page.web.scope_of(window)?;
        page.web.enter(scope.realm(), || {
            if let Some(root) = root {
                web::event::fire_at(&page.web, root, "TestRendered", web::event::flag::BUBBLES);
            }
            Ok(())
        });
        page.run(LIMIT, |_| !is_waiting());
        settle();
    }
    page.web.run_frame();
    let shot = Shot {
        area: [0.0, 0.0, 800.0, 600.0],
        scale: 1.0,
        base: [255; 4],
    };
    let made = page.web.shoot(document()?, &shot)?;
    let mut references = Vec::new();
    let mut fuzzy: Vec<(Option<String>, (u8, usize))> = Vec::new();
    for node in Tree::descendants(document()?) {
        let read = |name: &str| {
            let element = node.as_element()?;
            let own = element.attribute(dom::Atom::new(name));
            own.map(|own| own.to_string())
        };
        if read("name").as_deref() == Some("fuzzy") {
            fuzzy.extend(read("content").as_deref().map(read_fuzzy));
        }
        let is_match = match read("rel").as_deref() {
            Some("match") => true,
            Some("mismatch") => false,
            _ => continue,
        };
        if let Some(url) = read("href").and_then(|href| Url::parse(&href, Some(&url))) {
            references.push(Reference {
                url,
                is_match,
                most: (0, 0),
            });
        }
    }
    for reference in &mut references {
        for (name, most) in &fuzzy {
            let fits = name
                .as_ref()
                .is_none_or(|name| reference.url.to_string().ends_with(name.as_str()));
            if fits {
                reference.most = *most;
            }
        }
        let own = url.to_string();
        let shown = reference.url.to_string();
        if let Some(at) = own.find('?')
            && !shown.contains('?')
            && let Some(url) = Url::parse(&format!("{shown}{}", &own[at..]), None)
        {
            reference.url = url;
        }
    }
    Some((made, references))
}

/// A page another one should look like or not.
struct Reference {
    /// Its address.
    url: Url,
    /// Whether it should.
    is_match: bool,
    /// How much a pixel and how many pixels may differ.
    most: (u8, usize),
}

/// Reads how far a page may be off, and from which one.
fn read_fuzzy(text: &str) -> (Option<String>, (u8, usize)) {
    let (name, rest) = match text.rsplit_once(':') {
        Some((name, rest)) => (Some(name.trim().to_owned()), rest),
        None => (None, text),
    };
    let mut parts = rest.split(';').map(|part| {
        let own = part.rsplit(['=', '-']).next().unwrap_or("0");
        own.trim().parse::<usize>().unwrap_or(0)
    });
    let most = parts.next().unwrap_or(0).min(255) as u8;
    (name, (most, parts.next().unwrap_or(0)))
}

/// Writes a picture for somebody to look at.
fn keep(surface: &Surface, name: &str) {
    if let Ok(folder) = std::env::var("SHOTS") {
        let bytes = image::write_png(&surface.to_bitmap());
        let _ = std::fs::write(Path::new(&folder).join(name), bytes);
    }
}

/// Compares a page with those it should look like, in this process.
fn run_picture(path: &str) {
    let finish = |line: String| {
        println!("{line}");
        let _ = std::io::stdout().flush();
        std::process::exit(0);
    };
    let Some((own, references)) = picture(address(path)) else {
        return finish("WPT 1 0 1 no picture".to_owned());
    };
    keep(&own, "own.png");
    let is_known = !references.is_empty() || is_crash_test(path);
    if !is_known {
        return finish("WPT 1 0 1 no references".to_owned());
    }
    let mut is_good = !references.iter().any(|reference| reference.is_match);
    let mut why = String::new();
    for (number, reference) in references.iter().enumerate() {
        let Some((other, _)) = picture(reference.url.clone()) else {
            return finish("WPT 1 0 1 no reference".to_owned());
        };
        keep(&other, &format!("other{number}.png"));
        let far = |(one, other): (&[u8; 4], &[u8; 4])| {
            let parts = one.iter().zip(other);
            parts
                .map(|(one, other)| one.abs_diff(*other))
                .max()
                .unwrap_or(0)
        };
        let all = own.pixels.iter().zip(&other.pixels).map(far);
        let (count, most) = all.fold((0, 0), |(count, most), far| {
            (count + usize::from(far > 0), most.max(far))
        });
        let is_same = count == 0 || most <= reference.most.0 && count <= reference.most.1;
        if reference.is_match && is_same {
            is_good = true;
        }
        if is_same != reference.is_match {
            why = format!("{count} pixels are off by up to {most}");
            if !reference.is_match {
                is_good = false;
                break;
            }
        }
    }
    finish(if is_good {
        "WPT 0 1 1".to_owned()
    } else {
        format!("WPT 0 0 1\nBAD {} :: {why}", references[0].url.path())
    });
}

/// Reports whether tests are pictures.
fn has_pictures() -> bool {
    std::env::var_os("PICTURES").is_some()
}

/// Reports whether the source of a page names one it should look like.
fn is_picture(source: &str) -> bool {
    source.match_indices("match").any(|(at, _)| {
        let before = source[..at].trim_end_matches("mis");
        let before = before.trim_end_matches(['"', '\'', ' ']);
        before.ends_with("rel=")
    }) && !source.contains("/resources/testharness.js")
}

/// Returns a variant as one word, since a test's name ends at the first space
/// of its line of the result. The address of the test means the same.
fn one_word(variant: &str) -> String {
    variant.trim_end().replace(' ', "%20")
}

/// Returns the variants that the `meta` elements of a test page name, whether
/// or not the name of the element is quoted.
fn variants(source: &str) -> Vec<String> {
    ["name=\"variant\" content=\"", "name=variant content=\""]
        .iter()
        .flat_map(|mark| {
            source
                .match_indices(mark)
                .filter_map(|(at, found)| source[at + found.len()..].split('"').next())
        })
        .map(one_word)
        .collect()
}

/// Adds the tests below a folder.
fn collect(root: &Path, folder: &Path, tests: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            if !["support", "resources", "tools", "crashtests"].contains(&name.as_str()) {
                collect(root, &path, tests);
            }
            continue;
        }
        let shown = format!("/{}", path.strip_prefix(root).unwrap_or(&path).display());
        if name.contains(".tentative.") {
            continue;
        }
        let source = || {
            let bytes = std::fs::read(&path).unwrap_or_default();
            String::from_utf8_lossy(&bytes).into_owned()
        };
        if has_pictures() {
            let is_page = [".html", ".htm", ".xhtml", ".xht", ".svg"]
                .iter()
                .any(|end| name.ends_with(end));
            if is_page && is_picture(&source()) {
                tests.push(shown);
            }
            continue;
        }
        if let Some(start) = shown.strip_suffix(".js") {
            let is_test = start.ends_with(".window") || start.ends_with(".any");
            if is_test {
                let source = source();
                let globals = source
                    .lines()
                    .find_map(|line| line.strip_prefix("// META: global="));
                let in_window = globals.is_none_or(|globals| {
                    globals.split(',').any(|global| global.trim() == "window")
                });
                if in_window && !source.contains("testdriver.js") {
                    let variants: Vec<String> = source
                        .lines()
                        .filter_map(|line| line.strip_prefix("// META: variant="))
                        .map(one_word)
                        .collect();
                    if variants.is_empty() {
                        tests.push(format!("{start}.html"));
                    }
                    for variant in variants {
                        tests.push(format!("{start}.html{variant}"));
                    }
                }
            }
            continue;
        }
        if [".html", ".htm", ".xhtml", ".xht", ".svg"]
            .iter()
            .any(|end| name.ends_with(end))
        {
            let source = source();
            if !source.contains("/resources/testharness.js") || source.contains("testdriver.js") {
                continue;
            }
            let variants = variants(&source);
            if variants.is_empty() {
                tests.push(shown.clone());
            }
            for variant in variants {
                tests.push(format!("{shown}{variant}"));
            }
        }
    }
}

/// Runs a test in a process of its own, which has more time if it is long.
/// Returns its line of the result.
fn run_apart(test: &str, is_long: bool) -> (bool, String) {
    let program = std::env::current_exe().expect("the program has a path");
    let mut command = Command::new(program);
    command
        .args([if has_pictures() { "--picture" } else { "--one" }, test])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if is_long {
        command.env("WPT_LONG", "1");
    }
    let child = command.spawn();
    let Ok(mut child) = child else {
        return (false, format!("ERROR {test}"));
    };
    let mut pipe = child.stdout.take().expect("it was asked for");
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = pipe.read_to_end(&mut out);
        String::from_utf8_lossy(&out).into_owned()
    });
    let mut errors = child.stderr.take().expect("it was asked for");
    let failed = std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = errors.read_to_end(&mut out);
        String::from_utf8_lossy(&out).into_owned()
    });
    let start = Instant::now();
    let status = loop {
        if let Ok(Some(status)) = child.try_wait() {
            break Some(status);
        }
        let longest = match (has_pictures(), is_long) {
            (true, _) => LIMIT * 5,
            (false, true) => LIMIT * 7,
            (false, false) => LIMIT * 2,
        };
        if start.elapsed() > longest {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    let out = reader.join().unwrap_or_default();
    let errors = failed.join().unwrap_or_default();
    let line = out.lines().rfind(|line| line.starts_with("WPT "));
    let Some(line) = line else {
        let what = match status {
            None => "HANG",
            Some(status) if !status.success() => "CRASH",
            Some(_) => "NONE",
        };
        let why = out
            .lines()
            .chain(errors.lines())
            .take(3)
            .collect::<Vec<&str>>()
            .join(" | ");
        return (false, format!("{what} {test} {why}"));
    };
    let mut parts = line.split(' ').skip(1);
    let mut number = || {
        parts
            .next()
            .and_then(|part| part.parse::<u32>().ok())
            .unwrap_or(9)
    };
    let (state, good, all) = (number(), number(), number());
    if state == 0 && good == all && all > 0 {
        return (true, format!("PASS {test} {all}"));
    }
    let bad: Vec<&str> = out
        .lines()
        .filter(|line| line.starts_with("BAD "))
        .take(3)
        .collect();
    let bad: Vec<String> = bad
        .iter()
        .map(|bad| bad.chars().take(300).collect())
        .collect();
    (
        false,
        format!(
            "FAIL {test} {good}/{all} state {state} {} {}",
            line,
            bad.join(" | ")
        ),
    )
}

/// Runs the tests.
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args[0] == "--one" {
        return run_one(&args[1]);
    }
    if args[0] == "--picture" {
        return run_picture(&args[1]);
    }
    let root = std::fs::canonicalize(&args[0]).expect("the suite is there");
    let mut tests = Vec::new();
    for filter in &args[1..] {
        let path = root.join(filter);
        if filter.ends_with(".list") {
            let list = std::fs::read_to_string(filter).expect("the list is there");
            tests.extend(list.lines().map(str::to_owned));
        } else if path.is_dir() {
            collect(&root, &path, &mut tests);
        } else {
            tests.push(format!("/{filter}"));
        }
    }
    tests.sort();
    let (next, passed) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let lines = Mutex::new(vec![String::new(); tests.len()]);
    let count = std::thread::available_parallelism().map_or(4, |count| count.get() * 2 / 3);
    std::thread::scope(|scope| {
        for _ in 0..count {
            scope.spawn(|| {
                loop {
                    let at = next.fetch_add(1, Ordering::Relaxed);
                    let Some(test) = tests.get(at) else { break };
                    let (is_good, line) = run_apart(test, is_long(&root, test));
                    passed.fetch_add(usize::from(is_good), Ordering::Relaxed);
                    lines.lock().expect("nobody panics")[at] = line;
                }
            });
        }
    });
    let lines = lines.into_inner().expect("nobody panics");
    let out = if has_pictures() {
        "build/pictures.txt"
    } else {
        "build/wpt.txt"
    };
    std::fs::write(out, lines.join("\n")).expect("the folder is there");
    println!("{} of {} pass", passed.into_inner(), tests.len());
}
