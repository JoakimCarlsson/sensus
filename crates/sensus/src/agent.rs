//! The agent: a prompt with a slash command for every browser tool, a model
//! that may use them, and recording what was done as a script.

mod line;
mod model;
mod parse;
mod talk;

use crate::run::{execute, perform, read_source, save_new};
use crate::signals;
use json::{Json, object};
use net::{Client, Config, Request};
use parse::Line;
use std::io::{BufRead, IsTerminal, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};
use talk::{Entry, Guard};
use tools::{Engine, Policy, Reply, Session, TOOLS, Tool, clip, plain, redact};
use url::Url;

/// What `agent --help` prints.
const HELP: &str = "\
sensus agent [--no-llm] [--url URL] [--task TEXT] [--save [FILE.js]]
  --provider NAME   anthropic, openai, gemini, openrouter, compatible, ollama or llama.cpp
  --model NAME   Model ID for the selected provider
  --base-url URL   Trusted API prefix, HTTPS or loopback HTTP
  --list-models   List model IDs from the selected provider
  --effort LEVEL   none, minimal, low, medium, high, xhigh or max, if supported
  --verbosity LEVEL   quiet, normal or verbose
  --stream   Display text deltas while the model responds
  --no-stream   Request one JSON response
  --attach FILE   Explicit UTF-8 or image attachment (repeatable)
  --system-prompt TEXT   Additional model instructions
  --max-steps N   Limit model rounds and tool calls (25 each)
  --context-bytes N   Summarize older messages when the conversation passes N bytes
  --max-tokens N   Per-task token budget (200000, estimated if missing)
  --timeout MS   Deadline per model request (180000)
  --allow-actions   Permit model-selected writes and JavaScript
  --search-engine NAME   web, context.dev, tavily or brave
  --search-base-url URL   Override the chosen search API endpoint
  --search-url URL   Prefix for browser-based search
  --window-size WxH   Tab viewport in CSS pixels
  --download-dir DIR   permit leaf files here for /load, /save and screenshots
  --allow-origin URL   Restrict browser requests to this exact origin (repeatable)
  --allow-private-networks   allow trusted sites on the private network
  --secret NAME=https://site   grant an environment variable for fill
  --tools LIST   comma-separated tool allowlist
  --trace   write argument-free step JSON to stderr

One slash command per browser tool. Use /help NAME for a schema.
At a terminal the model asks before it changes anything or opens an address
you didn't name. Without one, such calls are refused unless --allow-actions.
  /goto https://example.org        /tree        /elements
  /click #send                     /fill #q mint tea
  /click the sign in button        /fill selector=#q value=\"mint tea\"
  /click {\"role\":\"button\",\"name\":\"Go\"}          /wait 100
  /extract {\"title\":\"h1\"}          !document.title
Session: /provider /model /effort /verbosity /stream /search-engine /usage
         /save /load /clear /reset /quit    Helpers: /login /logout /accept-cookies
";
/// The commands of the prompt that are no tools.
const COMMANDS: [&str; 16] = [
    "help",
    "provider",
    "model",
    "effort",
    "verbosity",
    "stream",
    "search-engine",
    "usage",
    "save",
    "load",
    "clear",
    "reset",
    "quit",
    "login",
    "logout",
    "accept-cookies",
];
/// The levels of effort.
const EFFORTS: [&str; 8] = [
    "default", "none", "minimal", "low", "medium", "high", "xhigh", "max",
];
/// The settings that are remembered for a folder.
const REMEMBERED: [&str; 6] = [
    "provider",
    "model",
    "effort",
    "verbosity",
    "stream",
    "search",
];
/// How many lines of history are kept.
const MOST_HISTORY: usize = 200;
/// How many bytes a call of the user may show when nobody scrolls by.
const MOST_PIPED: usize = 2_000_000;

/// What the agent was told.
#[derive(Clone, Default)]
struct Options {
    /// Whether there is no model.
    no_llm: bool,
    /// The first address.
    url: Option<String>,
    /// The one thing to do.
    task: Option<String>,
    /// Whether to write a script, and where to.
    save: Option<Option<String>>,
    /// The provider.
    provider: String,
    /// The model.
    model: String,
    /// The start of the addresses of the provider.
    endpoint: String,
    /// Whether to list models.
    lists_models: bool,
    /// How hard the model thinks.
    effort: String,
    /// How much is told.
    verbosity: String,
    /// `on` or `off`, or nothing.
    stream: String,
    /// Files for the model.
    attachments: Vec<PathBuf>,
    /// More instructions.
    system_prompt: String,
    /// The most rounds and calls.
    max_steps: u32,
    /// When to summarize.
    context_bytes: Option<usize>,
    /// The token budget.
    max_tokens: u64,
    /// The milliseconds a model has to answer.
    timeout: u64,
    /// Whether models may change things.
    allows_actions: bool,
    /// The search engine.
    search: String,
    /// The address of its API.
    search_endpoint: String,
    /// Whether to write what happens.
    is_traced: bool,
}

/// A call that was made, for a script.
struct Step {
    /// The tool.
    name: &'static str,
    /// Its arguments as a script writes them; none if it cannot.
    arguments: Option<String>,
    /// Whether it changes nothing.
    is_read: bool,
}

/// The agent.
pub struct Agent {
    /// What it was told.
    options: Options,
    /// The browser.
    session: Session,
    /// What is allowed, for a new browser.
    engine: Arc<Engine>,
    /// The connections to models.
    client: Client,
    /// Values of granted variables; neither output nor models see them.
    hidden: Vec<String>,
    /// The conversation.
    log: Vec<Entry>,
    /// What the user allowed and said in it.
    guard: Guard,
    /// Tokens read and written.
    usage: (u64, u64),
    /// How many tools were called.
    calls: u32,
    /// What was done, for a script.
    steps: Vec<Step>,
    /// The number of the last picture.
    pictures: u32,
    /// Whether the user wants to leave.
    is_over: bool,
}

/// Returns the folder the agent keeps things in and a name for the current one.
fn kept_at(end: &str) -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    let here = std::env::current_dir().ok()?;
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in here.as_os_str().as_encoded_bytes() {
        hash = (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3);
    }
    Some(
        PathBuf::from(home)
            .join(".sensus-agent")
            .join(format!("{hash:016x}.{end}")),
    )
}

/// Writes a file only its owner can read.
fn keep(path: &PathBuf, text: &str) {
    if let Some(folder) = path.parent() {
        let _ = std::fs::create_dir_all(folder);
    }
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path);
    if let Ok(mut file) = file {
        let _ = file.write_all(text.as_bytes());
    }
}

impl Options {
    /// Returns the setting of a name that is remembered.
    fn setting(&mut self, name: &str) -> &mut String {
        match name {
            "provider" => &mut self.provider,
            "model" => &mut self.model,
            "effort" => &mut self.effort,
            "verbosity" => &mut self.verbosity,
            "stream" => &mut self.stream,
            _ => &mut self.search,
        }
    }

    /// Takes the settings remembered for this folder that were not given.
    fn recall(&mut self) {
        let text = kept_at("json").and_then(|path| std::fs::read_to_string(path).ok());
        let Some(kept) = text.and_then(|text| Json::parse(&text).ok()) else {
            return;
        };
        let has_provider = !self.provider.is_empty() || !self.endpoint.is_empty();
        for name in REMEMBERED {
            let is_of_provider = matches!(name, "provider" | "model");
            if let Some(value) = kept.get(name).as_str()
                && self.setting(name).is_empty()
                && !(has_provider && is_of_provider)
            {
                value.clone_into(self.setting(name));
            }
        }
    }

    /// Remembers the settings for this folder.
    fn remember(&mut self) {
        let mut kept = object! {};
        for name in REMEMBERED {
            let value = self.setting(name).clone();
            if !value.is_empty() {
                kept.set(name, value);
            }
        }
        if let Some(path) = kept_at("json") {
            keep(&path, &kept.to_string());
        }
    }
}

/// Reads the options. Returns nothing if they were explained instead.
fn parse_options(words: &[String]) -> Result<Option<(Options, Policy)>, String> {
    let mut options = Options {
        max_steps: 25,
        max_tokens: 200_000,
        timeout: 180_000,
        ..Options::default()
    };
    let mut policy = Policy::default();
    let mut words = words.iter().peekable();
    while let Some(word) = words.next() {
        let (name, given) = match word.split_once('=') {
            Some((name, value)) => (name, Some(value.to_owned())),
            None => (word.as_str(), None),
        };
        if name == "--save" {
            let file = given.or_else(|| words.next_if(|next| next.ends_with(".js")).cloned());
            options.save = Some(file);
            continue;
        }
        let mut value = || {
            let value = given.clone().or_else(|| words.next().cloned());
            value
                .filter(|value| !value.is_empty())
                .ok_or_else(|| format!("{name} needs a value"))
        };
        let number = |text: String| {
            let number = text.parse::<u64>().ok().filter(|number| *number > 0);
            number.ok_or_else(|| format!("{name} needs a positive number"))
        };
        match name {
            "-h" | "--help" => {
                print!("{HELP}");
                return Ok(None);
            }
            "--no-llm" => options.no_llm = true,
            "--url" => options.url = Some(parse::address(&value()?)),
            "--task" => options.task = Some(value()?),
            "--provider" => options.provider = value()?,
            "--model" => options.model = value()?,
            "--base-url" => options.endpoint = value()?,
            "--list-models" => options.lists_models = true,
            "--effort" => {
                options.effort = value()?;
                if !EFFORTS.contains(&&*options.effort) {
                    return Err(format!("--effort is one of {}", EFFORTS.join(", ")));
                }
            }
            "--verbosity" => options.verbosity = value()?,
            "--stream" => options.stream = "on".to_owned(),
            "--no-stream" => options.stream = "off".to_owned(),
            "--attach" => options.attachments.push(value()?.into()),
            "--system-prompt" => options.system_prompt = value()?,
            "--max-steps" => options.max_steps = number(value()?)?.min(1000) as u32,
            "--context-bytes" => {
                options.context_bytes = Some(number(value()?)?.clamp(4096, 8_388_608) as usize);
            }
            "--max-tokens" => options.max_tokens = number(value()?)?,
            "--timeout" => options.timeout = number(value()?)?,
            "--allow-actions" => options.allows_actions = true,
            "--search-engine" => options.search = value()?,
            "--search-base-url" => options.search_endpoint = value()?,
            "--trace" => options.is_traced = true,
            _ if policy.option(name, &mut value)? => {}
            _ => return Err(format!("unknown option {name}; see agent --help")),
        }
    }
    Ok(Some((options, policy)))
}

/// Writes the source of a script of what was done.
fn script_of(steps: &[Step]) -> Result<String, String> {
    if steps.is_empty() || steps.len() > 1000 {
        return Err("Record between one and 1000 browser calls before saving.".to_owned());
    }
    let mut source = "// A sensus page program. Run it with: sensus run FILE.js\n".to_owned();
    if steps.iter().any(|step| step.name == "upload") {
        source.push_str("// Supply named uploads with --attach PATH.\n");
    }
    for (index, step) in steps.iter().enumerate() {
        let arguments = step.arguments.as_deref().ok_or(
            "Could not resolve a tab or ref. Use an explicit selector and a fresh list of tabs.",
        )?;
        let last = if index + 1 == steps.len() {
            "return "
        } else {
            ""
        };
        source.push_str(&format!("{last}await page.{}({arguments});\n", step.name));
    }
    Ok(source)
}

/// Returns a reply that failed.
fn failed(text: impl Into<String>) -> Reply {
    Reply {
        text: text.into(),
        png: None,
        is_failed: true,
    }
}

impl Agent {
    /// Returns what neither output nor models may show.
    fn secrets(&self) -> Vec<String> {
        let mut secrets = self.hidden.clone();
        secrets.extend_from_slice(self.session.masks());
        secrets
    }

    /// Returns the provider to ask.
    fn provider(&self) -> Result<model::Provider, String> {
        if self.options.no_llm {
            return Err("Model disabled. Use explicit /commands.".to_owned());
        }
        model::provider(
            &self.options.provider,
            &self.options.model,
            &self.options.endpoint,
        )
    }

    /// Returns how many bytes a conversation may have before it is summarized.
    fn context_limit(&self, provider: &model::Provider) -> usize {
        let usual = match &*provider.name {
            "llama.cpp" | "ollama" => 12_000,
            _ => 196_608,
        };
        self.options.context_bytes.unwrap_or(usual)
    }

    /// Asks a search service instead of showing a page of one.
    fn search(&self, query: &str) -> Reply {
        let engine = &*self.options.search;
        let (variable, usual) = match engine {
            "context" | "context.dev" => {
                ("CONTEXT_DEV_API_KEY", "https://api.context.dev/v1/search")
            }
            "tavily" => ("TAVILY_API_KEY", "https://api.tavily.com/search"),
            "brave" => (
                "BRAVE_SEARCH_API_KEY",
                "https://api.search.brave.com/res/v1/web/search",
            ),
            _ => return failed("Use /search-engine web, context.dev, tavily or brave."),
        };
        let key = std::env::var(variable).unwrap_or_default();
        if key.is_empty() && matches!(engine, "brave" | "tavily") {
            return failed(format!("Set {variable} in the environment."));
        }
        let mut address = match self.options.search_endpoint.is_empty() {
            true => usual.to_owned(),
            false => self.options.search_endpoint.clone(),
        };
        if !self.session.engine().policy.reaches(&address) {
            return failed(format!(
                "Blocked by --allow-origin. Add the origin of {address} to search with {engine}."
            ));
        }
        let is_brave = engine == "brave";
        if is_brave {
            let encoded: String = query
                .bytes()
                .map(
                    |byte| match byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
                        true => char::from(byte).to_string(),
                        false => format!("%{byte:02X}"),
                    },
                )
                .collect();
            address.push_str(&format!("?q={encoded}&count=5"));
        }
        let Some(url) = Url::parse(&address, None) else {
            return failed("Invalid search address.");
        };
        let mut request = Request::new(if is_brave { "GET" } else { "POST" }, url);
        if is_brave {
            request.headers.set("x-subscription-token", key.clone());
        } else {
            request.headers.set("content-type", "application/json");
            if !key.is_empty() {
                request
                    .headers
                    .set("authorization", format!("Bearer {key}"));
            }
            let mut body = object! { "query": query };
            body.set(
                if engine == "tavily" {
                    "max_results"
                } else {
                    "limit"
                },
                5.0,
            );
            request.body = body.to_string().into_bytes().into();
        }
        let time = Duration::from_millis(self.options.timeout);
        let mut body = Vec::new();
        let done = model::exchange(&self.client, request, time, "", &mut |data| {
            body.extend_from_slice(data)
        });
        match done {
            Err(trouble) => return failed(trouble.message),
            Ok((401 | 403, ..)) => {
                return failed(format!("{engine} refused the key in {variable}."));
            }
            Ok((429, ..)) => {
                return failed(format!(
                    "{engine} says its limit is used up. Try /search-engine web."
                ));
            }
            Ok((status, ..)) if !(200..300).contains(&status) => {
                return failed(format!("{engine} answered HTTP {status}."));
            }
            Ok(_) => {}
        }
        let found = Json::parse(&String::from_utf8_lossy(&body)).unwrap_or_default();
        let hits = if is_brave {
            found.get("web").get("results")
        } else {
            found.get("results")
        };
        let mut text = String::new();
        for hit in hits.items().iter().take(10) {
            let read = |name: &str| hit.get(name).as_str().unwrap_or("");
            if !read("url").starts_with("http") {
                continue;
            }
            text.push_str(&format!(
                "{}\n{}\n",
                clip(read("title"), 0, 256),
                clip(read("url"), 0, 800)
            ));
            let summary = ["snippet", "description", "content", "text"].map(read);
            if let Some(summary) = summary.into_iter().find(|summary| !summary.is_empty()) {
                text.push_str(&format!("{}\n", clip(summary, 0, 600)));
            }
        }
        if text.is_empty() {
            text.push_str("No results");
        }
        Reply {
            text: plain(&redact(&clip(&text, 0, 8000), &[key])),
            png: None,
            is_failed: false,
        }
    }

    /// Notes a call for a script.
    fn record(&mut self, tool: &'static Tool, arguments: &Json, replay: Option<Json>) {
        if self.steps.len() > 1000 {
            return;
        }
        let name = tool.name;
        let is_listing = matches!(name, "tabs" | "cookies")
            && matches!(arguments.get("action").as_str(), None | Some("list"));
        let is_service = name == "search" && !matches!(&*self.options.search, "" | "web");
        let is_read =
            !is_service && (tool.is_read || matches!(name, "goto" | "search") || is_listing);
        let mut members = arguments.members().to_vec();
        let has = |key: &str| !arguments.get(key).is_null();
        let mut is_known = true;
        if has("ref") || has("tab") {
            let replaced = if has("ref") { "ref" } else { "tab" };
            members.retain(|(key, _)| key != replaced);
            match replay {
                Some(replay) => members.extend_from_slice(replay.members()),
                None => is_known = false,
            }
        }
        if name == "upload" {
            members.retain(|(key, _)| key != "data");
            members.push(("attachment".to_owned(), arguments.get("filename").clone()));
        }
        let text = Json::Object(members).to_string();
        self.steps.push(Step {
            name,
            arguments: is_known.then(|| redact(&text, &self.hidden)),
            is_read,
        });
    }

    /// Calls a tool in the browser.
    fn call(&mut self, name: &'static str, arguments: &Json) -> Reply {
        let Some(tool) = Tool::named(name) else {
            return failed("Unknown tool.");
        };
        self.calls += 1;
        let start = Instant::now();
        let is_service = name == "search" && !matches!(&*self.options.search, "" | "web");
        let done = match is_service {
            true if !self.session.engine().policy.allows(name) => failed("Tool not exposed."),
            true => self.search(arguments.get("query").as_str().unwrap_or("")),
            false => {
                let waiting = line::Waiting::new(name);
                self.session
                    .call(name, arguments, &|| waiting.is_interrupted())
            }
        };
        let replay = self.session.take_replay();
        if !done.is_failed {
            self.record(tool, arguments, replay);
        }
        if self.options.is_traced {
            let line = object! {
                "event": "tool",
                "tool": name,
                "ms": start.elapsed().as_millis() as f64,
                "failed": done.is_failed,
            };
            eprintln!("{line}");
        }
        done
    }

    /// Calls a tool for the user and returns what is printed.
    fn command_call(&mut self, name: &'static str, arguments: &Json) -> Result<String, String> {
        self.session.page_limit = match std::io::stdout().is_terminal() {
            true => 8000,
            false => MOST_PIPED,
        };
        let done = self.call(name, arguments);
        if done.is_failed {
            return Err(done.text);
        }
        let Some(png) = done.png else {
            let text = redact(&done.text, &self.hidden);
            let more = text
                .strip_prefix("nextOffset=")
                .and_then(|rest| rest.split_once('\n'));
            return Ok(match more.filter(|_| std::io::stdout().is_terminal()) {
                Some((next, body)) => format!("{body}\n(more: offset={next} for the rest)"),
                None => text,
            });
        };
        let Some(folder) = self.session.engine().policy.downloads.clone() else {
            return Ok(format!(
                "{}. Start with --download-dir DIR to keep pictures.",
                done.text
            ));
        };
        loop {
            self.pictures += 1;
            let file = format!("screenshot-{}.png", self.pictures);
            if !folder.join(&file).exists() {
                let saved = perform_picture(&folder, &file, &png)?;
                return Ok(saved);
            }
        }
    }

    /// Writes a script of what was done, after running it once if it changes
    /// nothing. Returns the source if it has no file.
    fn save(&mut self, file: Option<&str>, is_of_line: bool) -> Result<Option<String>, String> {
        let source = script_of(&self.steps)?;
        let is_read = self.steps.iter().all(|step| step.is_read);
        let mut replays = 0;
        if is_read {
            let mut session = Session::new(Arc::clone(&self.engine), None)?;
            session.page_limit = MOST_PIPED;
            let attachments = &self.options.attachments;
            execute(&source, &mut |name, arguments, image| {
                perform(
                    &mut session,
                    attachments,
                    name,
                    arguments,
                    image,
                    &signals::is_interrupted,
                )
            })
            .map_err(|why| format!("The script did not run again: {why}"))?;
            replays = 1;
        }
        let shown = match file {
            None => Some(source.trim_end().to_owned()),
            Some(name) => {
                if is_of_line {
                    if !name.ends_with(".js") {
                        return Err("Use a plain .js filename, not a path.".to_owned());
                    }
                    let made = std::fs::File::create_new(name);
                    made.and_then(|mut made| made.write_all(source.as_bytes()))
                        .map_err(|error| format!("{name}: {error}"))?;
                } else {
                    let folder = self.session.engine().policy.downloads.as_ref();
                    save_new(folder, name, ".js", source.as_bytes())?;
                }
                None
            }
        };
        if self.options.is_traced {
            let line = object! { "event": "save", "replays": f64::from(replays) };
            eprintln!("{line}");
        } else if !is_read {
            eprintln!("Not replayed: the script changes things. Review it before running it.");
        }
        Ok(shown)
    }

    /// Runs a saved script in the browser of the prompt.
    fn load(&mut self, name: &str) -> Result<String, String> {
        let folder = self.session.engine().policy.downloads.clone();
        let folder = folder.ok_or("Choose --download-dir DIR for /load or /save FILE.js")?;
        if !crate::run::is_leaf(name, ".js") {
            return Err("Use a plain .js filename, not a path.".to_owned());
        }
        let source = read_source(&folder.join(name))?;
        let attachments = self.options.attachments.clone();
        self.session.page_limit = MOST_PIPED;
        let ending = execute(&source, &mut |name, arguments, image| {
            perform(
                &mut self.session,
                &attachments,
                name,
                arguments,
                image,
                &signals::is_interrupted,
            )
        })?;
        for line in &ending.logs {
            eprintln!("{}", plain(&redact(line, &self.secrets())));
        }
        Ok(plain(&redact(&ending.text, &self.secrets())))
    }

    /// Runs a command of the prompt that is no tool.
    fn command(&mut self, name: &str, value: &str) -> Result<Option<String>, String> {
        let shown = match name {
            "help" if value.is_empty() => HELP.trim_end().to_owned(),
            "help" => {
                let tool = Tool::named(value.trim_start_matches('/')).ok_or("No such tool.")?;
                format!(
                    "/{}: {}\n{}",
                    tool.name,
                    tool.description,
                    tool.schema(false)
                )
            }
            "quit" => {
                self.is_over = true;
                return Ok(None);
            }
            "usage" => format!(
                "tokens: {} in, {} out; tool calls: {}",
                self.usage.0, self.usage.1, self.calls
            ),
            "clear" => {
                self.log.clear();
                self.guard = Guard::default();
                self.guard.actions = self.options.allows_actions;
                "Conversation cleared.".to_owned()
            }
            "reset" => {
                self.command("clear", "")?;
                self.session = Session::new(Arc::clone(&self.engine), None)?;
                self.steps.clear();
                "Conversation, browser and recording discarded.".to_owned()
            }
            "save" => {
                let file = Some(value).filter(|value| !value.is_empty());
                match self.save(file, false)? {
                    Some(source) => source,
                    None => format!("Saved {value}."),
                }
            }
            "load" => self.load(value)?,
            "login" | "logout" | "accept-cookies" => {
                let helper = COMMANDS.into_iter().find(|known| *known == name);
                let mut guard = Guard::of_job(None, helper);
                return self.talk(value, &mut Vec::new(), &mut guard).map(Some);
            }
            "provider" | "model" | "effort" | "verbosity" | "stream" | "search-engine" => {
                let key = if name == "search-engine" {
                    "search"
                } else {
                    name
                };
                if !value.is_empty() {
                    let allowed: &[&str] = match name {
                        "effort" => &EFFORTS,
                        "verbosity" => &["quiet", "normal", "verbose"],
                        "stream" => &["on", "off"],
                        "search-engine" => &["web", "context.dev", "tavily", "brave"],
                        "provider" => &[
                            "anthropic",
                            "openai",
                            "gemini",
                            "openrouter",
                            "compatible",
                            "ollama",
                            "llama.cpp",
                        ],
                        _ => &[],
                    };
                    if !allowed.is_empty() && !allowed.contains(&value) {
                        return Err(format!("/{name} takes one of {}", allowed.join(", ")));
                    }
                    value.clone_into(self.options.setting(key));
                    if name == "provider" {
                        self.options.model.clear();
                    }
                    if self.options.task.is_none() {
                        self.options.remember();
                    }
                }
                let set = self.options.setting(key).clone();
                let shown = match (name, set.is_empty()) {
                    ("provider", _) => match self.provider() {
                        Ok(provider) => {
                            let key = if provider.has_key() { "" } else { ", no key" };
                            format!("{} ({}{key})", provider.name, provider.why)
                        }
                        Err(why) if set.is_empty() => why,
                        Err(why) => format!("{set}. {why}"),
                    },
                    ("model", true) => match self.provider() {
                        Ok(provider) => {
                            format!("{} (the default of {})", provider.model, provider.name)
                        }
                        Err(why) => why,
                    },
                    ("effort", true) => "default".to_owned(),
                    ("verbosity", true) => "normal".to_owned(),
                    ("stream", true) => "on".to_owned(),
                    ("search-engine", true) => "web".to_owned(),
                    _ => set,
                };
                format!("{name}: {shown}")
            }
            _ => return Err(format!("Unknown command /{name}. See /help.")),
        };
        Ok(Some(shown))
    }

    /// Does what a line asks. Returns what is printed.
    fn handle(&mut self, text: &str) -> Result<Option<String>, String> {
        match parse::line(text) {
            Line::Empty => Ok(None),
            Line::Call(name, arguments) => self.command_call(name, &arguments).map(Some),
            Line::Command(name, value) => self.command(&name, &value),
            Line::Described(tool, description) if self.options.no_llm => {
                let arguments = parse::by_text(tool, &description)
                    .ok_or("Without a model, give a selector, a ref or code.")?;
                self.command_call(tool, &arguments).map(Some)
            }
            Line::Described(tool, description) => {
                let mut guard = Guard::of_job(Some(tool), None);
                self.talk(&description, &mut Vec::new(), &mut guard)
                    .map(Some)
            }
            Line::Said(words) => {
                if self.options.no_llm {
                    return Err(
                        "There is no model with --no-llm. Use /commands; see /help.".to_owned()
                    );
                }
                let mut log = self.log.clone();
                let mut guard = self.guard.clone();
                let said = self.talk(&words, &mut log, &mut guard);
                self.guard.actions = guard.actions;
                let said = said?;
                (self.log, self.guard) = (log, guard);
                self.options.attachments.clear();
                Ok(Some(said))
            }
        }
    }

    /// Writes a failure.
    fn report(&self, why: &str) {
        let why = plain(&redact(why, &self.secrets()));
        match self.options.is_traced {
            true => eprintln!("{}", object! { "event": "error", "message": why }),
            false => {
                let is_prompt = self.options.task.is_none() && std::io::stderr().is_terminal();
                let start = if is_prompt { "Error" } else { "sensus" };
                eprintln!("{start}: {why}");
            }
        }
    }

    /// Does what a line asks and prints the result. Returns whether it worked.
    fn answer(&mut self, text: &str) -> bool {
        signals::take_interrupt();
        match self.handle(text) {
            Ok(shown) => {
                if let Some(shown) = shown.filter(|shown| !shown.is_empty()) {
                    let mut out = std::io::stdout().lock();
                    let _ = writeln!(out, "{}", shown.strip_suffix('\n').unwrap_or(&shown));
                    let _ = out.flush();
                }
                true
            }
            Err(why) => {
                self.report(&why);
                false
            }
        }
    }

    /// Reads lines until there are none.
    fn converse(&mut self) {
        let is_terminal = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
        let history_at = kept_at("history").filter(|_| is_terminal);
        let mut history: Vec<String> = history_at
            .as_ref()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .map(|text| text.lines().map(str::to_owned).collect())
            .unwrap_or_default();
        let mut words: Vec<String> = COMMANDS.iter().map(|name| format!("/{name}")).collect();
        for tool in &TOOLS {
            words.push(format!("/{}", tool.name));
            words.extend(tool.fields().map(|(field, _)| format!("{field}=")));
        }
        words.sort_unstable();
        words.dedup();
        if is_terminal {
            let model = match !self.options.no_llm && self.provider().is_err() {
                true => "; no model yet",
                false => "",
            };
            eprintln!("sensus agent{model}. /help lists commands, Tab completes, Ctrl+D leaves.");
        }
        while !self.is_over {
            let text = match is_terminal {
                true => match line::read("> ", &history, &words) {
                    line::Typed::Line(text) => text,
                    line::Typed::Dropped(was_empty) => {
                        if was_empty {
                            eprintln!("Ctrl+D or /quit leaves.");
                        }
                        continue;
                    }
                    line::Typed::End => break,
                },
                false => {
                    let mut text = String::new();
                    match std::io::stdin().lock().read_line(&mut text) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => text.trim_end_matches(['\r', '\n']).to_owned(),
                    }
                }
            };
            let lower = text.to_ascii_lowercase();
            let is_private = text.starts_with([' ', '!'])
                || text.contains('\n')
                || [
                    "/fill", "/upload", "password", "token", "secret", "session", "key", "cookie",
                ]
                .iter()
                .any(|word| lower.contains(word));
            if let Some(path) = &history_at
                && !is_private
                && !text.is_empty()
            {
                history.push(text.clone());
                history.drain(..history.len().saturating_sub(MOST_HISTORY));
                keep(path, &(history.join("\n") + "\n"));
            }
            let is_list = text.contains('\n')
                && text
                    .lines()
                    .all(|line| line.is_empty() || line.starts_with(['/', '!']));
            if is_list {
                for line in text.lines() {
                    self.answer(line);
                }
            } else {
                self.answer(&text);
            }
        }
    }

    /// Does what the agent was started for. Returns whether it worked.
    fn work(&mut self) -> bool {
        if let Some(url) = self.options.url.clone() {
            let done = self.session.open(&url, &signals::is_interrupted);
            if let Some(tool) = Tool::named("goto").filter(|_| !done.is_failed) {
                self.record(tool, &object! { "url": url }, None);
            }
            if self.options.is_traced {
                let line = object! { "event": "tool", "tool": "goto", "failed": done.is_failed };
                eprintln!("{line}");
            }
            if done.is_failed {
                self.report(&done.text);
                return false;
            }
            if self.options.task.is_none() && std::io::stderr().is_terminal() {
                eprintln!("{}", plain(&redact(&done.text, &self.secrets())));
            }
        }
        let Some(task) = self.options.task.clone() else {
            self.converse();
            return true;
        };
        let Some(save) = self.options.save.clone() else {
            return self.answer(&task);
        };
        let done = self
            .handle(&task)
            .and_then(|_| self.save(save.as_deref(), true));
        match done {
            Ok(source) => {
                if let Some(source) = source {
                    println!("{source}");
                }
                true
            }
            Err(why) => {
                self.report(&why);
                false
            }
        }
    }
}

/// Saves a picture given as base64. Returns its path.
fn perform_picture(folder: &std::path::Path, file: &str, png: &str) -> Result<String, String> {
    let path = save_new(
        Some(&folder.to_path_buf()),
        file,
        ".png",
        &crate::run::from_base64(png),
    )?;
    Ok(path.to_string_lossy().into_owned())
}

/// Starts the agent the words describe. Returns whether it did what it was to.
fn start(words: &[String]) -> Result<bool, String> {
    let Some((mut options, policy)) = parse_options(words)? else {
        return Ok(true);
    };
    signals::end_on_terminate();
    signals::catch_interrupts();
    options.recall();
    let client = Client::new(Config::default());
    if options.lists_models {
        if options.no_llm {
            println!("Available providers: {}", model::PROVIDERS);
            return Ok(true);
        }
        let provider = model::provider(&options.provider, &options.model, &options.endpoint)?;
        let time = Duration::from_millis(options.timeout);
        let models = provider
            .models(&client, time)
            .map_err(|trouble| trouble.message)?;
        println!("{}", models.join("\n"));
        return Ok(true);
    }
    let hidden = policy
        .grants
        .iter()
        .filter_map(|(name, _)| std::env::var(name).ok())
        .filter(|value| !value.is_empty())
        .collect();
    let engine = Engine::new(policy);
    let mut guard = Guard::default();
    guard.actions = options.allows_actions;
    let mut agent = Agent {
        session: Session::new(Arc::clone(&engine), None)?,
        engine,
        client,
        hidden,
        log: Vec::new(),
        guard,
        usage: (0, 0),
        calls: 0,
        steps: Vec::new(),
        pictures: 0,
        is_over: false,
        options,
    };
    Ok(agent.work())
}

/// Runs the `agent` command.
pub fn run(words: &[String]) -> ExitCode {
    let code = match start(words) {
        Ok(true) => 0,
        Ok(false) => 1,
        Err(why) => {
            eprintln!("sensus: {why}");
            2
        }
    };
    let _ = std::io::stdout().flush();
    std::process::exit(code)
}
