//! Runs tests of the web platform from disk.
//!
//! Usage: `wpt <suite> [filter]...`. Results go to `build/wpt.txt`, one test
//! to a line. With `--one <suite> <path>` a single test runs in this process
//! and prints what it reports.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use url::Url;
use web::fetching::{Request, Response};
use web::{Client, Web};

/// How long a test may take.
const LIMIT: Duration = Duration::from_secs(10);
/// The address tests are at.
const HOST: &str = "http://web-platform.test:8000";
/// Replaces the script that shows results.
const REPORT: &str = "
add_completion_callback(function (tests, status) {
    var bad = tests.filter(function (test) { return test.status !== 0; });
    console.log('WPT ' + status.status + ' ' + (tests.length - bad.length) + ' ' + tests.length
        + (status.message ? ' ' + status.message : ''));
    bad.forEach(function (test) {
        console.log('BAD ' + test.name + ' :: ' + test.message);
    });
    console.log('END');
});";

/// Gives a page files from disk.
struct Disk {
    /// The suite.
    root: PathBuf,
    /// What was asked for.
    asked: RefCell<VecDeque<(u32, Request)>>,
    /// Whether the test is over.
    is_done: Cell<bool>,
}

impl Client for &'static Disk {
    fn console(&self, _level: &str, text: &str) {
        if text == "END" {
            self.is_done.set(true);
        } else {
            println!("{text}");
        }
    }

    fn fetch(&self, ticket: u32, request: Request) {
        self.asked.borrow_mut().push_back((ticket, request));
    }

    fn stop(&self, _ticket: u32) {}

    fn navigate(&self, _url: Url) {}

    fn submit(&self, _url: Url, _body: Vec<u8>) {}

    fn user_agent(&self) -> String {
        "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/151.0.0.0 Safari/537.36".to_owned()
    }
}

/// Returns the kind of a file by its name.
fn kind_of(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "html" | "htm" => "text/html",
        "xhtml" | "xht" => "application/xhtml+xml",
        "xml" => "text/xml",
        "svg" => "image/svg+xml",
        "js" | "mjs" => "text/javascript",
        "json" => "application/json",
        "css" => "text/css",
        "png" => "image/png",
        _ => "text/plain",
    }
}

/// Returns the page around a test that is only a script.
fn wrap(source: &str, path: &str, query: Option<&str>) -> String {
    let mut head = String::new();
    for line in source
        .lines()
        .take_while(|line| line.starts_with("//") || line.is_empty())
    {
        if let Some(script) = line.strip_prefix("// META: script=") {
            head.push_str(&format!("<script src=\"{script}\"></script>\n"));
        } else if let Some(title) = line.strip_prefix("// META: title=") {
            head.push_str(&format!("<title>{title}</title>\n"));
        }
    }
    let query = query.map(|query| format!("?{query}")).unwrap_or_default();
    format!(
        "<!doctype html>\n<meta charset=utf-8>\n<script src=\"/resources/testharness.js\"></script>\n\
         <script src=\"/resources/testharnessreport.js\"></script>\n{head}<div id=log></div>\n\
         <script src=\"{path}{query}\"></script>\n"
    )
}

impl Disk {
    /// Returns what the server would send for an address.
    fn read(&self, url: &Url) -> Response {
        let path =
            String::from_utf8_lossy(&url::percent_decode(url.path().as_bytes())).into_owned();
        let mut kind = kind_of(&path).to_owned();
        let file = self.root.join(path.trim_start_matches('/'));
        let mut status = 200;
        let body = if path == "/resources/testharnessreport.js" {
            REPORT.as_bytes().to_vec()
        } else if let Ok(body) = std::fs::read(&file) {
            body
        } else {
            let made = [".any.html", ".window.html"].iter().find_map(|end| {
                let script = format!("{}{}", path.strip_suffix(end)?, end.replace("html", "js"));
                let source = std::fs::read_to_string(self.root.join(&script[1..])).ok()?;
                Some(wrap(&source, &script, url.query()).into_bytes())
            });
            if made.is_none() {
                status = 404;
            }
            made.unwrap_or_default()
        };
        let body = if path.contains(".sub.") {
            substitute(&String::from_utf8_lossy(&body)).into_bytes()
        } else {
            body
        };
        let mut headers = Vec::new();
        if let Ok(own) = std::fs::read_to_string(format!("{}.headers", file.display())) {
            for line in own.lines() {
                if let Some((name, value)) = line.split_once(':') {
                    if name.eq_ignore_ascii_case("content-type") {
                        kind = value.trim().to_owned();
                    } else {
                        headers.push((name.trim().to_owned(), value.trim().to_owned()));
                    }
                }
            }
        }
        headers.push(("Content-Type".to_owned(), kind));
        Response {
            url: url.clone(),
            status,
            status_text: String::new(),
            headers,
            body,
        }
    }
}

/// Fills in what the server of the suite would.
fn substitute(text: &str) -> String {
    text.replace("{{host}}", "web-platform.test")
        .replace("{{ports[http][0]}}", "8000")
        .replace("{{ports[http][1]}}", "8001")
        .replace("{{ports[https][0]}}", "8443")
        .replace("{{domains[www]}}", "www.web-platform.test")
        .replace("{{domains[www1]}}", "www1.web-platform.test")
        .replace("{{hosts[alt][]}}", "not-web-platform.test")
        .replace("{{hosts[][]}}", "web-platform.test")
        .replace("{{location[scheme]}}", "http")
        .replace("{{location[host]}}", "web-platform.test:8000")
        .replace("{{location[server]}}", HOST)
}

/// Runs one test in this process.
fn run_one(root: &str, path: &str) {
    let disk: &'static Disk = Box::leak(Box::new(Disk {
        root: PathBuf::from(root),
        asked: RefCell::default(),
        is_done: Cell::new(false),
    }));
    let web = Web::new(Box::new(disk));
    let url = Url::parse(&format!("{HOST}{path}"), None).expect("the address is valid");
    let first = web.new_window(None, None);
    let (_, document) = web.navigate_window(first, url.clone());
    let response = disk.read(&url);
    let kind = response
        .header("content-type")
        .unwrap_or("text/html")
        .to_owned();
    let text = web::script::decode(&response.body, &kind, encoding::Encoding::UTF_8);
    web.load_source(document, &text, &kind);
    let start = Instant::now();
    while !disk.is_done.get() && start.elapsed() < LIMIT {
        let next = disk.asked.borrow_mut().pop_front();
        if let Some((ticket, request)) = next {
            web.fetched(ticket, Ok(disk.read(&request.url)));
            continue;
        }
        if web.run_task() {
            continue;
        }
        match web.next_task() {
            Some(wait) => std::thread::sleep(wait.min(LIMIT)),
            None => break,
        }
    }
    use std::io::Write;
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
fn run_apart(root: &str, test: &str) -> (bool, String) {
    let program = std::env::current_exe().expect("the program has a path");
    let child = Command::new(program)
        .args(["--one", root, test])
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
        return run_one(&args[1], &args[2]);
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
    let root = root.display().to_string();
    let count = std::thread::available_parallelism().map_or(4, |count| count.get() / 2 + 1);
    std::thread::scope(|scope| {
        for _ in 0..count {
            scope.spawn(|| {
                loop {
                    let at = next.fetch_add(1, Ordering::Relaxed);
                    let Some(test) = tests.get(at) else { break };
                    let (is_good, line) = run_apart(&root, test);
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
