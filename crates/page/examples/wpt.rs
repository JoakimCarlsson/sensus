//! Runs tests of the web platform against the server of the suite, which must
//! run already: `wpt serve --config <file>`.
//!
//! Usage: `wpt <suite> [filter]...`. Results go to `build/wpt.txt`, one test
//! to a line. With `--one <path>` a single test runs in this process and prints
//! what it reports.

use page::{Page, Settings};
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
        config: net::Config { hosts },
        user_agent: "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/151.0.0.0 Safari/537.36".to_owned(),
        language: "en-US,en;q=0.9".to_owned(),
        headers: Vec::new(),
        proxy: None,
        insecure: true,
        private: true,
        console: Arc::new(move |_, text| {
            if text == "END" {
                is_done.store(true, Ordering::Relaxed);
            } else {
                println!("{text}");
            }
        }),
        answer: Some(Arc::new(|request| {
            let is_report = request.url.path() == "/resources/testharnessreport.js";
            is_report.then(|| {
                let kind = ("Content-Type".to_owned(), "text/javascript".to_owned());
                let body = REPORT.as_bytes().to_vec();
                Response::new(request.url.clone(), 200, vec![kind], body)
            })
        })),
    }
}

/// Runs one test in this process.
fn run_one(path: &str) {
    let is_safe = [".https.", ".serviceworker.", "wpt_flags=https"];
    let host = if path.contains(".h2.") || path.contains("wpt_flags=h2") {
        HTTP2_HOST
    } else if is_safe.iter().any(|mark| path.contains(mark)) {
        SECURE_HOST
    } else {
        HOST
    };
    let is_done = Arc::new(AtomicBool::new(false));
    let page = Page::new(settings(is_done.clone()));
    let text = match std::fs::canonicalize(path) {
        Ok(file) => format!("file://{}", file.display()),
        Err(_) => format!("{host}{path}"),
    };
    let url = Url::parse(&text, None).expect("the address is valid");
    page.navigate(url);
    page.run(LIMIT, |_| is_done.load(Ordering::Relaxed));
    let _ = std::io::stdout().flush();
    std::process::exit(0);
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
        let source = || std::fs::read_to_string(&path).unwrap_or_default();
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
                    let variants: Vec<&str> = source
                        .lines()
                        .filter_map(|line| line.strip_prefix("// META: variant="))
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
            let variants: Vec<&str> = source
                .match_indices("name=\"variant\" content=\"")
                .filter_map(|(at, found)| source[at + found.len()..].split('"').next())
                .collect();
            if variants.is_empty() {
                tests.push(shown.clone());
            }
            for variant in variants {
                tests.push(format!("{shown}{variant}"));
            }
        }
    }
}

/// Runs a test in a process of its own. Returns its line of the result.
fn run_apart(test: &str) -> (bool, String) {
    let program = std::env::current_exe().expect("the program has a path");
    let child = Command::new(program)
        .args(["--one", test])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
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
        if start.elapsed() > LIMIT + Duration::from_secs(5) {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    let out = reader.join().unwrap_or_default();
    let errors = failed.join().unwrap_or_default();
    let line = out.lines().find(|line| line.starts_with("WPT "));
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
    let root = std::fs::canonicalize(&args[0]).expect("the suite is there");
    let mut tests = Vec::new();
    for filter in &args[1..] {
        let path = root.join(filter);
        if path.is_dir() {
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
                    let (is_good, line) = run_apart(test);
                    passed.fetch_add(usize::from(is_good), Ordering::Relaxed);
                    lines.lock().expect("nobody panics")[at] = line;
                }
            });
        }
    });
    let lines = lines.into_inner().expect("nobody panics");
    std::fs::write("build/wpt.txt", lines.join("\n")).expect("the folder is there");
    println!("{} of {} pass", passed.into_inner(), tests.len());
}
