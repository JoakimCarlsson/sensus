//! Running in place of ChromeDriver, or as a service for WebDriver.

use crate::chrome;
use devtools::browser::VERSION;
use std::fs::OpenOptions;
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, TcpListener};
use std::process::ExitCode;
use webdriver::server::{Rules, Server};

/// Reports whether words are flags of a driver.
pub fn is_wanted(words: &[String]) -> bool {
    let has = |name: &str| {
        words
            .iter()
            .any(|word| word.split('=').next() == Some(name))
    };
    match words.first().map(String::as_str) {
        Some("serve") => has("--webdriver"),
        Some(first) => first.starts_with("--") && has("--port"),
        None => false,
    }
}

/// What the flags say.
struct Flags {
    /// The address to listen at.
    host: IpAddr,
    /// The port.
    port: u16,
    /// Whether the protocol of Chrome is spoken too.
    has_devtools: bool,
    /// Where to write what happens.
    log: Option<String>,
    /// Whether that is added to what is there.
    appends: bool,
    /// Whether nothing is printed.
    is_silent: bool,
    /// What clients may do.
    rules: Rules,
}

impl Flags {
    /// Reads flags. Those that mean nothing here are skipped.
    ///
    /// # Errors
    ///
    /// Fails when a value cannot be read.
    fn parse(words: &[String]) -> Result<Flags, String> {
        let is_service = words.first().is_some_and(|word| word == "serve");
        let mut flags = Flags {
            host: Ipv4Addr::LOCALHOST.into(),
            port: if is_service { 9222 } else { 9515 },
            has_devtools: false,
            log: None,
            appends: false,
            is_silent: false,
            rules: Rules::new(Box::new(chrome::make)),
        };
        flags.rules.can_end = !is_service;
        flags.rules.token = std::env::var("SENSUS_TOKEN").ok().filter(|_| is_service);
        let mut words = words.iter().peekable();
        while let Some(word) = words.next() {
            let (name, given) = match word.split_once('=') {
                Some((name, value)) => (name, Some(value.to_owned())),
                None => (word.as_str(), None),
            };
            let mut value = || match &given {
                Some(value) => value.clone(),
                None => {
                    let next = words.next_if(|word| !word.starts_with("--"));
                    next.cloned().unwrap_or_default()
                }
            };
            let bad = |value: &str| format!("{name}: {value} cannot be read");
            match name {
                "--port" => {
                    let value = value();
                    flags.port = value.parse().map_err(|_| bad(&value))?;
                }
                "--host" => {
                    let value = value();
                    flags.host = value.parse().map_err(|_| bad(&value))?;
                }
                "--max-sessions" | "--max-clients" => {
                    let value = value();
                    let most: usize = value.parse().map_err(|_| bad(&value))?;
                    flags.rules.most_sessions = flags.rules.most_sessions.min(most);
                }
                "--token" => flags.rules.token = Some(value()),
                "--url-base" => flags.rules.base = format!("/{}", value().trim_matches('/')),
                "--allowed-ips" | "--whitelisted-ips" => {
                    let value = value();
                    let addresses = value.split(',').filter(|part| !part.is_empty());
                    let addresses = addresses.map(|part| part.trim().parse());
                    let addresses: Result<Vec<IpAddr>, _> = addresses.collect();
                    flags.rules.addresses = addresses.map_err(|_| bad(&value))?;
                    flags.rules.is_open = flags.rules.addresses.is_empty();
                    flags.host = Ipv4Addr::UNSPECIFIED.into();
                }
                "--cdp" => flags.has_devtools = true,
                "--log-path" => flags.log = Some(value()),
                "--append-log" => flags.appends = true,
                "--silent" => flags.is_silent = true,
                _ => {}
            }
        }
        flags.rules.token = flags.rules.token.filter(|token| !token.is_empty());
        if is_service && !flags.host.is_loopback() && flags.rules.token.is_none() {
            return Err(format!("listening at {} needs a token", flags.host));
        }
        Ok(flags)
    }

    /// Prints a line and writes it to the log.
    fn tell(&self, line: &str) {
        if !self.is_silent {
            println!("{line}");
        }
        if let Some(path) = &self.log {
            let mut options = OpenOptions::new();
            options.create(true).write(true);
            options.append(self.appends).truncate(!self.appends);
            let written = options
                .open(path)
                .and_then(|mut file| writeln!(file, "{line}"));
            if let Err(error) = written {
                eprintln!("sensus: {path}: {error}");
            }
        }
    }
}

/// Runs the driver until a client ends it.
pub fn run(words: &[String]) -> ExitCode {
    let mut flags = match Flags::parse(words) {
        Ok(flags) => flags,
        Err(why) => {
            eprintln!("sensus: {why}");
            return ExitCode::FAILURE;
        }
    };
    let listener = match TcpListener::bind((flags.host, flags.port)) {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("sensus: port {}: {error}", flags.port);
            return ExitCode::FAILURE;
        }
    };
    let port = listener
        .local_addr()
        .map_or(flags.port, |local| local.port());
    flags.tell(&format!(
        "Starting ChromeDriver {VERSION} (sensus) on port {port}\n\
         ChromeDriver was started successfully on port {port}."
    ));
    if flags.has_devtools {
        let browser = match chrome::make(&[]) {
            Ok(browser) => browser,
            Err(why) => {
                eprintln!("sensus: {why}");
                return ExitCode::FAILURE;
            }
        };
        if let Err(failure) = browser.open("about:blank", None, true, false) {
            eprintln!("sensus: {}", failure.message);
        }
        flags.rules.shared = Some(browser);
    }
    Server::new(flags.rules).listen(&listener);
    ExitCode::SUCCESS
}
