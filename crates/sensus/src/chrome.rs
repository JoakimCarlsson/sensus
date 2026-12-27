//! Running as a browser other programs drive, started with the flags of Chrome.

use devtools::browser::{Browser, VERSION, split_hosts};
use devtools::server;
use page::Settings;
use std::net::{IpAddr, Ipv4Addr, TcpListener};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

/// What the flags say.
#[derive(Default)]
struct Flags {
    /// The port to listen at.
    port: Option<u16>,
    /// The address to listen at.
    address: Option<IpAddr>,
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
    /// Where files of the user are.
    folder: Option<PathBuf>,
    /// Whether to begin without a page.
    is_empty: bool,
    /// The first page.
    page: Option<String>,
    /// The size of windows.
    size: Option<(f64, f64)>,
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
                "--remote-debugging-address" => flags.address = value.parse().ok(),
                "--remote-debugging-pipe" => flags.has_pipe = true,
                "--user-agent" => flags.user_agent = Some(value.to_owned()),
                "--lang" | "--accept-lang" => flags.language = Some(value.to_owned()),
                "--proxy-server" => flags.proxy = Some(value.to_owned()),
                "--proxy-bypass-list" => value.clone_into(&mut flags.bypass),
                "--ignore-certificate-errors" => flags.is_insecure = true,
                "--user-data-dir" => flags.folder = Some(value.into()),
                "--app" => flags.page = Some(value.to_owned()),
                "--window-size" => {
                    let sides = value.split_once(',');
                    let sides = sides.map(|(wide, high)| (wide.parse(), high.parse()));
                    if let Some((Ok(wide), Ok(high))) = sides {
                        flags.size = Some((wide, high));
                    }
                }
                "--no-startup-window" => flags.is_empty = true,
                _ if !name.starts_with('-') => flags.page = Some(word.clone()),
                _ => {}
            }
        }
        flags
    }

    /// Returns how pages are made.
    fn settings(&self) -> Settings {
        let major = VERSION.split('.').next().unwrap_or_default();
        let agent = format!(
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) \
             HeadlessChrome/{major}.0.0.0 Safari/537.36"
        );
        let proxy = self.proxy.as_deref().and_then(net::Proxy::parse);
        let language = match self.language.as_deref() {
            None | Some("" | "en-US") => "en-US,en;q=0.9".to_owned(),
            Some(language) => language.to_owned(),
        };
        Settings {
            config: net::Config::default(),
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
            console: Arc::new(|_, _| {}),
            answer: None,
        }
    }
}

/// Runs the browser until its clients close it.
pub fn run(words: &[String]) -> ExitCode {
    let flags = Flags::parse(words);
    let browser = Browser::new(flags.settings());
    if !flags.is_empty {
        let page = flags.page.as_deref().unwrap_or("about:blank");
        if let Err(failure) = browser.open(page, None) {
            eprintln!("sensus: {}", failure.message);
        }
    }
    let Some(port) = flags.port else {
        server::pipe(&browser);
        return ExitCode::SUCCESS;
    };
    let address = flags.address.unwrap_or(Ipv4Addr::LOCALHOST.into());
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
        let made = std::fs::create_dir_all(folder);
        let text = format!("{port}\n{path}");
        let written = made.and_then(|()| std::fs::write(folder.join("DevToolsActivePort"), text));
        if let Err(error) = written {
            eprintln!("sensus: {}: {error}", folder.display());
        }
    }
    eprintln!("\nDevTools listening on ws://{address}:{port}{path}");
    if flags.has_pipe {
        let own = Arc::clone(&browser);
        std::thread::spawn(move || {
            server::pipe(&own);
            std::process::exit(0);
        });
    }
    server::listen(&browser, &listener);
    ExitCode::SUCCESS
}
