//! Running as a browser other programs drive, started with the flags of Chrome.

use devtools::browser::{Browser, VERSION, split_hosts};
use devtools::profile::Profile;
use devtools::server;
use page::Settings;
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, TcpListener};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use webdriver::server::{Rules, Server};

/// What the flags say.
#[derive(Default)]
struct Flags {
    /// The port to listen at.
    port: Option<u16>,
    /// The address to listen at, as it was written.
    address: Option<String>,
    /// Whether what pages write to their consoles is shown.
    shows_console: bool,
    /// Whether the program that started this one talks over pipes.
    has_pipe: bool,
    /// What the browser calls itself.
    user_agent: Option<String>,
    /// The language.
    language: Option<String>,
    /// The proxy.
    proxy: Option<String>,
    /// The hosts that skip it.
    bypass: String,
    /// Whether any certificate is accepted.
    is_insecure: bool,
    /// Hashes of public keys whose certificates are accepted.
    keys: Arc<[net::KeyHash]>,
    /// Where files of the user are.
    folder: Option<PathBuf>,
    /// Whether to begin without a page.
    is_empty: bool,
    /// The first page.
    page: Option<String>,
    /// The size of windows.
    size: Option<(f64, f64)>,
    /// Addresses for names of hosts.
    hosts: Vec<(String, IpAddr)>,
    /// The folders of extensions.
    extensions: Vec<String>,
    /// Whether pages get developer tools.
    opens_tools: bool,
    /// Whether all pages run in this process.
    is_single: bool,
}

/// Reads rules like `MAP *.example.com 127.0.0.1` that give hosts an address.
fn read_rules(text: &str) -> Vec<(String, IpAddr)> {
    let rules = text.split(',').filter_map(|rule| {
        let mut words = rule.split_ascii_whitespace();
        let (word, name, address) = (words.next()?, words.next()?, words.next()?);
        let address = address.parse().ok().filter(|_| word == "MAP")?;
        Some((name.trim_start_matches('*').to_owned(), address))
    });
    rules.collect()
}

/// Reads hashes of keys in Base64.
fn read_keys(text: &str) -> Vec<net::KeyHash> {
    let keys = text.split(',').filter_map(|key| {
        let bytes = web::coding::from_base64(key.as_bytes())?;
        bytes.try_into().ok()
    });
    keys.collect()
}

/// Reports whether words are flags of a browser to be driven.
pub fn is_wanted(words: &[String]) -> bool {
    words
        .iter()
        .any(|word| word.starts_with("--remote-debugging-"))
}

impl Flags {
    /// Reads flags. Those of Chrome that mean nothing here are skipped.
    fn parse(words: &[String]) -> Flags {
        let mut flags = Flags::default();
        for word in words {
            let (name, value) = word.split_once('=').unwrap_or((word, ""));
            match name {
                "--remote-debugging-port" => flags.port = value.parse().ok(),
                "--remote-debugging-address" => flags.address = Some(value.to_owned()),
                "--enable-logging" => flags.shows_console = true,
                "--remote-debugging-pipe" => flags.has_pipe = true,
                "--user-agent" => flags.user_agent = Some(value.to_owned()),
                "--lang" | "--accept-lang" => flags.language = Some(value.to_owned()),
                "--proxy-server" => flags.proxy = Some(value.to_owned()),
                "--proxy-bypass-list" => value.clone_into(&mut flags.bypass),
                "--host-resolver-rules" => flags.hosts = read_rules(value),
                "--ignore-certificate-errors" => flags.is_insecure = true,
                "--ignore-certificate-errors-spki-list" => flags.keys = read_keys(value).into(),
                "--user-data-dir" => flags.folder = Some(value.into()),
                "--disable-http2" => {
                    net::HTTP1_ONLY.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                "--disable-features"
                    if value
                        .split(',')
                        .any(|name| name == "ThirdPartyStoragePartitioning") =>
                {
                    web::storage::PARTITIONS.store(false, std::sync::atomic::Ordering::Relaxed);
                }
                "--enable-features" if value.split(',').any(|name| name == "WebBluetooth") => {
                    web::devices::BLUETOOTH.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                "--enable-features" if value.split(',').any(|name| name == "WebMCP") => {
                    web::model_context::ENABLED.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                "--app" => flags.page = Some(value.to_owned()),
                "--window-size" => {
                    let sides = value.split_once(',');
                    let sides = sides.map(|(wide, high)| (wide.parse(), high.parse()));
                    if let Some((Ok(wide), Ok(high))) = sides {
                        flags.size = Some((wide, high));
                    }
                }
                "--no-startup-window" => flags.is_empty = true,
                "--load-extension" => {
                    flags.extensions = value.split(',').map(str::to_owned).collect();
                }
                "--auto-open-devtools-for-tabs" => flags.opens_tools = true,
                "--single-process" => flags.is_single = true,
                "--autoplay-policy" if value == "no-user-gesture-required" => {
                    web::audio::IS_FREE.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                "--play-sound" => {
                    if !web::audio::let_hear() {
                        eprintln!("sensus: there is nothing to play sound with");
                    }
                }
                _ if !name.starts_with('-') => flags.page = Some(word.clone()),
                _ => {}
            }
        }
        flags
    }

    /// Returns how pages are made.
    fn settings(&self) -> Settings {
        let major = VERSION.split('.').next().unwrap_or_default();
        let agent = web::hints::user_agent(major);
        let proxy = self.proxy.as_deref().and_then(net::Proxy::parse_rules);
        let language = match self.language.as_deref() {
            None | Some("" | "en-US") => "en-US,en;q=0.9".to_owned(),
            Some(language) => language.to_owned(),
        };
        Settings {
            config: net::Config {
                hosts: self.hosts.clone(),
                keys: self.keys.clone().into(),
            },
            user_agent: self.user_agent.clone().unwrap_or(agent),
            language,
            headers: Vec::new(),
            proxy: proxy.map(|mut proxy| {
                proxy.bypass = split_hosts(&self.bypass);
                Arc::new(proxy)
            }),
            size: self.size.unwrap_or((1280.0, 720.0)),
            insecure: self.is_insecure,
            private: true,
            console: self
                .shows_console
                .then(|| Arc::new(show_message) as page::Console),
            answer: None,
            origins: None,
        }
    }
}

/// Writes what a page wrote to its console the way Chrome logs it.
fn show_message(level: &str, text: &str) {
    let level = match level {
        "error" | "assert" => "ERROR",
        "warning" => "WARNING",
        _ => "INFO",
    };
    let line = format!("[{}:{level}:CONSOLE] \"{text}\"\n", std::process::id());
    let _ = std::io::stderr().write_all(line.as_bytes());
}

/// Makes a browser without pages from flags.
///
/// # Errors
///
/// Fails when the folder for the user's data cannot be made.
pub fn make(words: &[String]) -> Result<Arc<Browser>, String> {
    let flags = Flags::parse(words);
    let profile = flags.folder.as_deref().map(Profile::open).transpose();
    let profile = profile.map_err(|error| format!("cannot create user data directory: {error}"))?;
    Ok(Browser::new(flags.settings(), profile, !flags.is_single))
}

/// Runs the browser until its clients close it.
pub fn run(words: &[String]) -> ExitCode {
    let flags = Flags::parse(words);
    let address = flags.address.as_deref().filter(|own| !own.is_empty());
    let address = address.map_or(Ok(Ipv4Addr::LOCALHOST.into()), str::parse::<IpAddr>);
    let Ok(address) = address else {
        eprintln!("Invalid devtools server address");
        return ExitCode::FAILURE;
    };
    let profile = match flags.folder.as_deref().map(Profile::open).transpose() {
        Ok(profile) => profile,
        Err(error) => {
            let _ = writeln!(
                std::io::stderr(),
                "Failed to create a ProcessSingleton for your profile directory: {error}. \
                 Aborting now to avoid profile corruption."
            );
            return ExitCode::from(21);
        }
    };
    let browser = Browser::new(flags.settings(), profile, !flags.is_single);
    if flags.opens_tools {
        browser.open_tools_for_tabs();
    }
    for folder in &flags.extensions {
        if let Err(failure) = browser.load_extension(folder) {
            let _ = writeln!(std::io::stderr(), "sensus: {}", failure.message);
        }
    }
    if !flags.is_empty {
        let page = flags.page.as_deref().unwrap_or("about:blank");
        if let Err(failure) = browser.open(page, None, true, false) {
            let _ = writeln!(std::io::stderr(), "sensus: {}", failure.message);
        }
    }
    let Some(port) = flags.port else {
        server::pipe(&browser);
        browser.end();
        return ExitCode::SUCCESS;
    };
    let listener = match TcpListener::bind((address, port)) {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("Cannot start http server for devtools: {error}");
            return ExitCode::FAILURE;
        }
    };
    let port = listener.local_addr().map_or(port, |local| local.port());
    let path = format!("/devtools/browser/{}", browser.id);
    if let Some(folder) = &flags.folder {
        let text = format!("{port}\n{path}");
        let written = std::fs::write(folder.join("DevToolsActivePort"), text);
        if let Err(error) = written {
            let _ = writeln!(std::io::stderr(), "sensus: {}: {error}", folder.display());
        }
    }
    let news = format!(
        "\nDevTools listening on ws://{address}:{port}{path}\n\
         WebDriver BiDi listening on ws://{address}:{port}\n"
    );
    let _ = std::io::stderr().write_all(news.as_bytes());
    if flags.has_pipe {
        let own = Arc::clone(&browser);
        std::thread::spawn(move || {
            server::pipe(&own);
            own.end();
            std::process::exit(0);
        });
    }
    let rules = Rules {
        shared: Some(browser),
        is_browser: true,
        ..Rules::new(Box::new(make))
    };
    Server::new(rules).listen(&listener);
    ExitCode::SUCCESS
}
