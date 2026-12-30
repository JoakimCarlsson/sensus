//! Saved scripts: JavaScript with a frozen `page` object whose methods are the
//! browser tools, run without a model and without anything of the host.

use js::value::Value;
use js::vm::Vm;
use json::{Json, object};
use net::websocket::to_base64;
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};
use tools::{Engine, Policy, Reply, Session, TOOLS, plain, redact};

/// What `run --help` prints.
const HELP: &str = "\
sensus run FILE.js [--allow-origin URL] [--allow-private-networks] [--download-dir DIR] [--isolate]
  An async JavaScript body with page methods, not Node or a shell.
  Example: await page.goto(\"https://example.org\"); return await page.markdown();
  Methods are the browser tools and take an arguments object, a selector or a
  single value: page.click(\"button\"), page.extract({title:\"h1\"}),
  page.evaluate(() => document.title), page.screenshot(\"name.png\").
  --tools LIST limits calls. --secret NAME=https://site grants a named
  credential to page.fill({selector:\"#password\",secret:\"NAME\"}).
  --attach PATH binds a named upload for replay. Tabs accept @1, @2 in list order.
  --trace writes step metadata (not arguments) as JSON lines on stderr.
";
/// The largest script.
const MOST_SOURCE: usize = 1024 * 1024;
/// The largest upload a script can bind.
const MOST_ATTACHED: u64 = 1024 * 1024;
/// The largest request of a script.
const MOST_MESSAGE: usize = 2 * 1024 * 1024;
/// How many calls a script may make.
const MOST_STEPS: usize = 1000;
/// How long a script may compute between calls.
const MOST_TIME: Duration = Duration::from_secs(3);

/// Wraps the script. It returns a function that takes the reply to the last
/// request and gives the next request, or how the script ended.
const PRELUDE: &str = r"(function (names, main) {
    'use strict';
    const parse = JSON.parse, stringify = JSON.stringify, queue = [], logs = [];
    const page = Object.create(null);
    let done = false, error = '', result, last, pending;
    const argumentsOf = (name, x, y) => {
        if (name === 'evaluate' && typeof x === 'function') x = `(${String(x)})()`;
        if (name === 'extract' && x && !x.schema) return { schema: x };
        if (name === 'wait' && typeof x === 'number') return { ms: x };
        if (name === 'scroll' && typeof x === 'number') return { y: x };
        if (typeof x !== 'string') return x === undefined ? {} : x;
        const only = { goto: 'url', search: 'query', evaluate: 'expression', press: 'key', tabs: 'action', cookies: 'action' };
        if (only[name]) return { [only[name]]: x };
        const args = { selector: x };
        if (name === 'fill' || name === 'select') args.value = y;
        if (name === 'check') args.checked = y;
        return args;
    };
    for (const name of names) {
        page[name] = (x, y) => new Promise((resolve, reject) => {
            const image = name === 'screenshot' && typeof x === 'string' ? x : null;
            const args = image === null ? argumentsOf(name, x, y) : {};
            queue.push({ message: stringify({ name, args, image }), name, resolve, reject });
        });
    }
    Object.freeze(page);
    const console = Object.freeze({
        log: (...values) => { if (logs.length < 100) logs.push(values.map(String).join(' ')); },
    });
    main(page, console).then(
        (value) => { done = true; result = value; },
        (why) => { done = true; error = String(why?.stack ?? why) || 'Error'; },
    );
    return (reply) => {
        if (reply !== undefined) {
            const answer = parse(reply), step = pending;
            pending = undefined;
            if (answer.failed) {
                step.reject(new Error(`${step.name}: ${answer.text}`));
            } else {
                last = answer.text;
                if (['extract', 'links', 'structured_data', 'evaluate'].includes(step.name)) {
                    try { last = parse(last); } catch {}
                }
                step.resolve(last);
            }
            return '';
        }
        if (error) return stringify({ error });
        if (queue.length) {
            pending = queue.shift();
            return pending.message;
        }
        if (!done) return stringify({ error: 'A promise is pending with no page work. Await a page operation.' });
        const value = result === undefined ? last : result;
        return stringify({ done: true, text: typeof value === 'string' ? value : stringify(value) ?? '', logs });
    };
})";

/// How a script ended well.
pub struct Ending {
    /// What it returned, or the result of its last call.
    pub text: String,
    /// What it wrote with `console.log`.
    pub logs: Vec<String>,
}

/// Stops scripts that compute for too long.
struct Watchdog(Sender<bool>);

impl Watchdog {
    /// Starts watching the engine that owns a flag.
    fn new(flag: Arc<AtomicBool>) -> Watchdog {
        let (sender, receiver) = channel();
        std::thread::spawn(move || {
            while let Ok(is_running) = receiver.recv() {
                if is_running && receiver.recv_timeout(MOST_TIME).is_err() {
                    flag.store(true, Ordering::Relaxed);
                }
            }
        });
        Watchdog(sender)
    }

    /// Runs a step of a script under watch.
    fn guard<T>(&self, step: impl FnOnce() -> T) -> T {
        let _ = self.0.send(true);
        let result = step();
        let _ = self.0.send(false);
        result
    }
}

/// Describes what an engine threw.
fn thrown(vm: &Vm) -> String {
    if vm.is_interrupted() {
        return "The script computed for too long.".to_owned();
    }
    let error = vm.state.exception.get();
    let part = |name: &str| {
        let object = error.as_object()?;
        let value = vm.get(object, vm.key(name)).ok()?;
        Some(value.as_string()?.to_string())
    };
    match (part("name"), part("message")) {
        (Some(name), Some(message)) => format!("{name}: {message}"),
        _ => vm
            .to_str(error)
            .map_or_else(|_| "Error".to_owned(), |text| text.to_string()),
    }
}

/// Runs a script. `perform` does one tool call: it gets the name of the tool,
/// its arguments and the name a picture is to be saved under.
///
/// # Errors
///
/// Fails with why the script did not end well.
pub fn execute(
    source: &str,
    perform: &mut dyn FnMut(&str, &Json, Option<&str>) -> Reply,
) -> Result<Ending, String> {
    if source.len() > MOST_SOURCE {
        return Err("Scripts are limited to 1 MiB.".to_owned());
    }
    let vm = Vm::new();
    let watchdog = Watchdog::new(Arc::clone(&vm.interrupt));
    let names = TOOLS.iter().map(|tool| Json::from(tool.name)).collect();
    let body = format!(
        "{PRELUDE}({}, async function (page, console) {{ 'use strict';\n{source}\n}})",
        Json::Array(names)
    );
    let controller = watchdog
        .guard(|| {
            let controller = vm.run_script(body.as_bytes(), "saved-script.js")?;
            vm.run_jobs();
            Ok::<Value, js::value::Thrown>(controller)
        })
        .map_err(|_| format!("Script: {}", thrown(&vm)))?;
    let mut reply: Option<String> = None;
    for step in 0..=MOST_STEPS {
        let failed = |why: String| format!("Script step {step}: {why}");
        let message = watchdog
            .guard(|| {
                if let Some(reply) = &reply {
                    let text = vm.text(reply);
                    vm.call(controller, Value::UNDEFINED, &[text])?;
                }
                vm.run_jobs();
                vm.call(controller, Value::UNDEFINED, &[])
            })
            .map_err(|_: js::value::Thrown| failed(thrown(&vm)))?;
        let message = message
            .as_string()
            .map(|text| text.to_string())
            .filter(|text| text.len() <= MOST_MESSAGE)
            .ok_or_else(|| failed("A request must be under 2 MiB.".to_owned()))?;
        let message =
            Json::parse(&message).map_err(|_| failed("The page request is invalid.".to_owned()))?;
        if let Some(why) = message.get("error").as_str() {
            return Err(failed(why.to_owned()));
        }
        if message.get("done").as_bool() == Some(true) {
            let logs = message.get("logs").items().iter();
            return Ok(Ending {
                text: message.get("text").as_str().unwrap_or("").to_owned(),
                logs: logs.filter_map(Json::as_str).map(str::to_owned).collect(),
            });
        }
        if step == MOST_STEPS {
            break;
        }
        let name = message.get("name").as_str().unwrap_or("");
        let done = perform(name, message.get("args"), message.get("image").as_str());
        reply = Some(object! { "failed": done.is_failed, "text": done.text }.to_string());
    }
    Err("The script exceeded 1000 steps.".to_owned())
}

/// Returns a failure.
fn failure(text: impl Into<String>) -> Reply {
    Reply {
        text: text.into(),
        png: None,
        is_failed: true,
    }
}

/// Reports whether a name is that of a file in the chosen folder itself.
pub fn is_leaf(name: &str, end: &str) -> bool {
    name.ends_with(end)
        && !name.starts_with('.')
        && !name.contains(['/', '\\', ':'])
        && !name.chars().any(char::is_control)
}

/// Writes bytes to a new file in the download folder. Returns its path.
///
/// # Errors
///
/// Fails when there is no folder, the name is not plain or the file is there.
pub fn save_new(
    folder: Option<&PathBuf>,
    name: &str,
    end: &str,
    bytes: &[u8],
) -> Result<PathBuf, String> {
    let folder = folder.ok_or("Choose --download-dir DIR to save or load files.")?;
    if !is_leaf(name, end) {
        return Err(format!("Use a plain {end} filename, not a path."));
    }
    let path = folder.join(name);
    std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
    let file = std::fs::File::create_new(&path);
    file.and_then(|mut file| file.write_all(bytes))
        .map_err(|error| format!("{name}: {error}"))?;
    Ok(path)
}

/// Decodes the standard base64 of a picture.
pub fn from_base64(text: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(text.len() / 4 * 3);
    let (mut bits, mut count) = (0u32, 0);
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => continue,
        };
        bits = bits << 6 | u32::from(value);
        count += 6;
        if count >= 8 {
            count -= 8;
            bytes.push((bits >> count) as u8);
        }
    }
    bytes
}

/// Puts the bytes of an attached file into the arguments of a recorded upload.
fn attached(attachments: &[PathBuf], arguments: &Json) -> Result<Json, String> {
    let name = arguments.get("attachment").as_str().unwrap_or("");
    let is_bound =
        arguments.get("filename").as_str() == Some(name) && arguments.get("data").is_null();
    if !is_bound {
        return Err("Expected the upload filename as the attachment name.".to_owned());
    }
    let mut found = attachments
        .iter()
        .filter(|path| path.file_name().is_some_and(|own| own == name));
    let (Some(path), None) = (found.next(), found.next()) else {
        return Err(format!(
            "Supply one --attach PATH with the file name {name}."
        ));
    };
    let data = std::fs::metadata(path).ok();
    if !data.is_some_and(|data| data.is_file() && data.len() <= MOST_ATTACHED) {
        return Err(format!("--attach needs a regular file up to 1 MiB: {name}"));
    }
    let bytes = std::fs::read(path).map_err(|error| format!("{name}: {error}"))?;
    let members = arguments.members().iter();
    let mut filled = Json::Object(
        members
            .filter(|(key, _)| key != "attachment")
            .cloned()
            .collect(),
    );
    filled.set("data", to_base64(&bytes));
    Ok(filled)
}

/// Does a call of a script in a browser: it binds attachments and saves
/// pictures.
pub fn perform(
    session: &mut Session,
    attachments: &[PathBuf],
    name: &str,
    arguments: &Json,
    image: Option<&str>,
    is_cancelled: &dyn Fn() -> bool,
) -> Reply {
    let bound;
    let arguments = match name == "upload" && !arguments.get("attachment").is_null() {
        true => match attached(attachments, arguments) {
            Ok(filled) => {
                bound = filled;
                &bound
            }
            Err(why) => return failure(why),
        },
        false => arguments,
    };
    let mut done = session.call(name, arguments, is_cancelled);
    if let Some(png) = done.png.take() {
        done.text = match image {
            None => png,
            Some(file) => {
                let folder = session.engine().policy.downloads.clone();
                match save_new(folder.as_ref(), file, ".png", &from_base64(&png)) {
                    Ok(path) => path.to_string_lossy().into_owned(),
                    Err(why) => return failure(why),
                }
            }
        };
    }
    done
}

/// What `run` was told.
#[derive(Default)]
struct Options {
    /// The script.
    file: Option<PathBuf>,
    /// What is allowed.
    policy: Policy,
    /// Files uploads may be bound to.
    attachments: Vec<PathBuf>,
    /// Whether to write what steps do.
    is_traced: bool,
}

/// Reads the options. Returns nothing if they were explained instead.
fn parse(words: &[String]) -> Result<Option<Options>, String> {
    let mut options = Options::default();
    let mut words = words.iter();
    while let Some(word) = words.next() {
        let (name, given) = match word.split_once('=') {
            Some((name, value)) if name.starts_with('-') => (name, Some(value.to_owned())),
            _ => (word.as_str(), None),
        };
        let mut value = || {
            let value = given.clone().or_else(|| words.next().cloned());
            value
                .filter(|value| !value.is_empty())
                .ok_or_else(|| format!("{name} needs a value"))
        };
        match name {
            "-h" | "--help" => {
                print!("{HELP}");
                return Ok(None);
            }
            "--attach" => options.attachments.push(value()?.into()),
            "--trace" => options.is_traced = true,
            _ if options.policy.option(name, &mut value)? => {}
            _ if !name.starts_with('-') && options.file.is_none() => {
                options.file = Some(name.into());
            }
            _ => return Err(format!("unknown option {name}; see run --help")),
        }
    }
    Ok(Some(options))
}

/// Reads a script file.
///
/// # Errors
///
/// Fails when it is no regular file of text up to 1 MiB.
pub fn read_source(path: &std::path::Path) -> Result<String, String> {
    let data = std::fs::symlink_metadata(path).ok();
    if !data.is_some_and(|data| data.is_file() && data.len() <= MOST_SOURCE as u64) {
        return Err("Expected a regular script file under 1 MiB, not a link.".to_owned());
    }
    std::fs::read_to_string(path).map_err(|error| error.to_string())
}

/// Runs the script the words name and prints what it returns.
fn start(words: &[String]) -> Result<(), String> {
    let Some(options) = parse(words)? else {
        return Ok(());
    };
    let file = options
        .file
        .ok_or("run needs a script file; see run --help")?;
    let source = read_source(&file)?;
    let mut session = Session::new(Engine::new(options.policy), None)?;
    session.page_limit = MOST_MESSAGE - 100_000;
    let mut step = 0;
    let ending = execute(&source, &mut |name, arguments, image| {
        step += 1;
        let start = Instant::now();
        let done = perform(
            &mut session,
            &options.attachments,
            name,
            arguments,
            image,
            &|| false,
        );
        if options.is_traced {
            let line = object! {
                "event": "tool",
                "step": f64::from(step),
                "tool": name,
                "ms": start.elapsed().as_millis() as f64,
                "failed": done.is_failed,
            };
            eprintln!("{line}");
        }
        done
    })
    .map_err(|why| plain(&redact(&why, session.masks())))?;
    for line in &ending.logs {
        eprintln!("{}", plain(&redact(line, session.masks())));
    }
    let text = plain(&redact(&ending.text, session.masks()));
    let _ = writeln!(std::io::stdout(), "{text}");
    Ok(())
}

/// Runs the `run` command.
pub fn run(words: &[String]) -> ExitCode {
    let code = match start(words) {
        Ok(()) => 0,
        Err(why) => {
            eprintln!("sensus: {why}");
            1
        }
    };
    let _ = std::io::stdout().flush();
    std::process::exit(code)
}
