//! The command line.

use crate::failure::Failure;
use json::Json;
use net::Proxy;
use std::sync::Arc;
use std::time::Duration;

/// What `help` prints.
pub const HELP: &str = "\
sensus COMMAND [OPTIONS] URL ...

Commands:
  html        page markup
  markdown    readable Markdown
  text        plain text
  links       links as JSON
  metadata    what the document says about itself as JSON
  tables      tables as JSON or CSV
  extract     the fields that --spec names as JSON
  version     print the version
  help        show this help

URLs default to https:// (http:// for localhost).

Options:
  -o, --output FILE       write to a file instead of standard output
  -j, --concurrency N     pages at the same time, 1 to 64 (4)
      --html HTML         read this markup; the URL sets its address
      --selector CSS      read only the first element that matches
      --spec JSON         extract: selectors by field name
      --format FORMAT     tables: json (default) or csv
      --main-only         read only the main content
      --no-links          leave out where links go in Markdown
      --no-images         leave out images in Markdown
      --timeout MS        give up after this time (30000)
  -H, --header 'N: V'     send a header (repeatable)
      --cookie N=V        send a cookie (repeatable)
  -A, --user-agent TEXT   the User-Agent header
      --language LIST     the Accept-Language header
      --proxy URL         HTTP, HTTPS or SOCKS5 proxy
      --no-proxy HOSTS    hosts that skip the proxy, separated by commas
      --insecure          accept any certificate
";

/// What to read from a page.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Output {
    /// The markup.
    Html,
    /// Markdown.
    Markdown,
    /// Plain text.
    Text,
    /// Links as JSON.
    Links,
    /// Metadata as JSON.
    Metadata,
    /// Tables.
    Tables,
    /// The fields of a specification.
    Fields,
}

/// What to do.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Command {
    /// Explain the program.
    Help,
    /// Print the version.
    Version,
    /// Read pages.
    Read(Output),
}

/// The parsed command line.
#[derive(Clone, Debug)]
pub struct Arguments {
    /// What to do.
    pub command: Command,
    /// The addresses of the pages.
    pub pages: Vec<String>,
    /// Where to write, if not to standard output.
    pub output: Option<String>,
    /// How many pages to read at the same time.
    pub concurrency: usize,
    /// Markup to read instead of fetching.
    pub html: Option<String>,
    /// The element to read.
    pub selector: Option<String>,
    /// The fields to extract.
    pub spec: Option<Json>,
    /// Whether tables are written as CSV.
    pub csv: bool,
    /// Whether to read only the main content.
    pub main_only: bool,
    /// Whether Markdown has link addresses.
    pub links: bool,
    /// Whether Markdown has images.
    pub images: bool,
    /// When to give up on a page.
    pub timeout: Duration,
    /// Headers to send.
    pub headers: Vec<(String, String)>,
    /// Cookies to send.
    pub cookies: Vec<(String, String)>,
    /// The `User-Agent` header.
    pub user_agent: String,
    /// The `Accept-Language` header.
    pub language: String,
    /// The proxy.
    pub proxy: Option<Arc<Proxy>>,
    /// Whether any certificate is accepted.
    pub insecure: bool,
}

/// The `User-Agent` header unless another is given.
const USER_AGENT: &str = concat!(
    "Mozilla/5.0 (X11; Linux x86_64) sensus/",
    env!("CARGO_PKG_VERSION")
);

/// Creates a failure about the command line.
fn usage(message: impl Into<String>) -> Failure {
    Failure::new("bad_request", message)
}

/// Splits a text in two at a separator and trims both parts.
fn pair(text: &str, separator: char) -> Option<(String, String)> {
    let (name, value) = text.split_once(separator)?;
    let name = name.trim();
    (!name.is_empty()).then(|| (name.to_owned(), value.trim().to_owned()))
}

impl Arguments {
    /// Parses the words after the program name.
    ///
    /// # Errors
    ///
    /// Fails for unknown commands and options and for bad values.
    pub fn parse(words: impl Iterator<Item = String>) -> Result<Arguments, Failure> {
        let mut words = words;
        let command = words.next().unwrap_or_else(|| "help".into());
        let command = match command.as_str() {
            "help" | "--help" | "-h" => Command::Help,
            "version" | "--version" | "-V" => Command::Version,
            "html" => Command::Read(Output::Html),
            "markdown" => Command::Read(Output::Markdown),
            "text" => Command::Read(Output::Text),
            "links" => Command::Read(Output::Links),
            "metadata" => Command::Read(Output::Metadata),
            "tables" => Command::Read(Output::Tables),
            "extract" => Command::Read(Output::Fields),
            other => return Err(usage(format!("unknown command {other}"))),
        };
        let mut arguments = Arguments {
            command,
            pages: Vec::new(),
            output: None,
            concurrency: 4,
            html: None,
            selector: None,
            spec: None,
            csv: false,
            main_only: false,
            links: true,
            images: true,
            timeout: Duration::from_secs(30),
            headers: Vec::new(),
            cookies: Vec::new(),
            user_agent: USER_AGENT.into(),
            language: "en-US,en;q=0.9".into(),
            proxy: None,
            insecure: false,
        };
        let mut bypass = Vec::new();
        let mut only_pages = false;
        while let Some(word) = words.next() {
            if only_pages || !word.starts_with('-') || word == "-" {
                arguments.pages.push(word);
                continue;
            }
            if word == "--" {
                only_pages = true;
                continue;
            }
            let (option, mut given) = match word.split_once('=') {
                Some((option, value)) if option.starts_with("--") => {
                    (option.to_owned(), Some(value.to_owned()))
                }
                _ => (word, None),
            };
            let mut value = || {
                given
                    .take()
                    .or_else(|| words.next())
                    .ok_or_else(|| usage(format!("{option} needs a value")))
            };
            let bad = |what: &str| usage(format!("{option}: {what}"));
            match option.as_str() {
                "-h" | "--help" => arguments.command = Command::Help,
                "-o" | "--output" => arguments.output = Some(value()?).filter(|path| path != "-"),
                "-j" | "--concurrency" => {
                    let count = value()?
                        .parse()
                        .ok()
                        .filter(|count| (1..=64).contains(count));
                    arguments.concurrency = count.ok_or_else(|| bad("needs 1 to 64"))?;
                }
                "--html" => arguments.html = Some(value()?),
                "--selector" => arguments.selector = Some(value()?),
                "--spec" => {
                    let spec = Json::parse(&value()?).map_err(|error| bad(&error.to_string()))?;
                    arguments.spec = Some(spec);
                }
                "--format" => {
                    arguments.csv = match value()?.as_str() {
                        "csv" => true,
                        "json" => false,
                        _ => return Err(bad("needs json or csv")),
                    };
                }
                "--main-only" => arguments.main_only = true,
                "--no-links" => arguments.links = false,
                "--no-images" => arguments.images = false,
                "--timeout" | "--timeout-ms" => {
                    let time = value()?.parse().ok().filter(|time| *time > 0);
                    let time = time.ok_or_else(|| bad("needs milliseconds"))?;
                    arguments.timeout = Duration::from_millis(time);
                }
                "-H" | "--header" => {
                    let header = pair(&value()?, ':').ok_or_else(|| bad("needs 'name: value'"))?;
                    arguments.headers.push(header);
                }
                "--cookie" => {
                    let cookie = pair(&value()?, '=').ok_or_else(|| bad("needs name=value"))?;
                    arguments.cookies.push(cookie);
                }
                "-A" | "--user-agent" => arguments.user_agent = value()?,
                "--language" => arguments.language = value()?,
                "--proxy" => {
                    let proxy = Proxy::parse(&value()?).ok_or_else(|| bad("needs a proxy URL"))?;
                    arguments.proxy = Some(Arc::new(proxy));
                }
                "--no-proxy" => bypass = value()?.split(',').map(str::to_owned).collect(),
                "--insecure" => arguments.insecure = true,
                _ => return Err(usage(format!("unknown option {option}"))),
            }
            if given.is_some() {
                return Err(bad("takes no value"));
            }
        }
        if let Some(proxy) = &mut arguments.proxy {
            Arc::make_mut(proxy).bypass = bypass;
        }
        if arguments.command == Command::Read(Output::Fields) && arguments.spec.is_none() {
            return Err(usage("extract needs --spec"));
        }
        if arguments.pages.is_empty() && matches!(arguments.command, Command::Read(_)) {
            if arguments.html.is_none() {
                return Err(usage("needs a URL or --html"));
            }
            arguments.pages.push("about:blank".into());
        }
        Ok(arguments)
    }
}

#[cfg(test)]
mod tests {
    use super::{Arguments, Command, Output};

    /// Parses words separated by spaces.
    fn parse(line: &str) -> Result<Arguments, String> {
        let words = line.split_ascii_whitespace().map(str::to_owned);
        Arguments::parse(words).map_err(|failure| failure.message)
    }

    #[test]
    fn options_take_values_in_both_forms() {
        let arguments = parse("markdown a -j 2 --selector=h1 --no-links b").unwrap();
        assert_eq!(arguments.command, Command::Read(Output::Markdown));
        assert_eq!(arguments.pages, ["a", "b"]);
        assert_eq!(arguments.concurrency, 2);
        assert_eq!(arguments.selector.as_deref(), Some("h1"));
        assert!(!arguments.links && arguments.images);
    }

    #[test]
    fn mistakes_are_named() {
        assert_eq!(parse("fly").unwrap_err(), "unknown command fly");
        assert_eq!(parse("text").unwrap_err(), "needs a URL or --html");
        assert_eq!(parse("text a -j 0").unwrap_err(), "-j: needs 1 to 64");
        assert_eq!(
            parse("text a --selector").unwrap_err(),
            "--selector needs a value"
        );
        assert_eq!(
            parse("text a --no-links=1").unwrap_err(),
            "--no-links: takes no value"
        );
    }
}
