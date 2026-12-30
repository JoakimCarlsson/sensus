//! The command line.

use job::{Failure, Output};
use json::Json;

/// What `help` prints.
pub const HELP: &str = "\
sensus COMMAND [OPTIONS] URL ...

Commands:
  markdown    readable Markdown
  html        page markup
  text        plain text
  links       links as JSON
  metadata    what the document says about itself as JSON
  tables      tables as JSON or CSV
  extract     the fields that --spec names as JSON
  eval        what --script returns as JSON
  screenshot  a PNG or JPEG picture
  pdf         the page printed as a PDF file
  render      several of these at once as JSON
  serve       an HTTP service (serve --help)
  mcp         the browser tools for models over MCP (mcp --help)
  agent       a prompt with the browser tools and a model (agent --help)
  run         a saved page script without a model (run --help)
  version     print the version
  help        show this help

URLs default to https:// (http:// for localhost).

Options:
  -o, --output FILE        write to a file; {n} is the number of the page
  -j, --concurrency N      pages at the same time, 1 to 64 (4)
      --html HTML          show this markup; the URL sets its address
      --json               wrap results in JSON that tells more about the page
      --timings            tell how long parts took, in microseconds
      --isolate            run each page in a sandboxed process of its own

Reading:
      --selector CSS       only the first element that matches
      --main-only          only the main content
      --no-links           leave out where links go in Markdown
      --no-images          leave out images in Markdown
      --spec JSON          extract: selectors by field name
      --script JS          eval: the program
      --format FORMAT      png or jpeg, json or csv
      --outputs LIST       render: screenshot,markdown,html,text,data

Pictures:
      --viewport WxH       the size of the window (1280x720)
      --width, --height N  one side of it
      --scale N            dots for each pixel (1)
      --full-page          all of the page
      --quality N          of a JPEG, 1 to 100 (80)
      --transparent        keep what is behind the page transparent
      --animations HOW     finish (default) or run
      --dark               prefer dark pages

PDF:
      --paper PAPER        letter (default), legal, A4, A3 or two CSS lengths
      --margin LENGTHS     1 to 4 CSS lengths (28pt)
      --page-ranges LIST   pages from 1, such as 1,3-5,8-
      --landscape          turn the paper sideways
      --print-background   include backgrounds
      --header-footer      title and page numbers in the margins

Waiting:
      --wait-until WHEN    settled (default), load, domcontentloaded,
                           networkidle0 or networkidle2
      --wait-for CSS       an element
      --wait-function JS   an expression that becomes true
      --delay-ms MS        let more time pass
      --settle-ms MS       how long a loaded page may go on (5000)
      --timeout MS         give up after this time (30000)
      --actions JSON       what to do before the page is read

Network:
  -H, --header 'N: V'      send a header (repeatable)
  -b, --cookie N=V         send a cookie (repeatable)
      --cookie-jar FILE    keep cookies in a file
  -A, --user-agent TEXT    the User-Agent header
      --language LIST      the Accept-Language header
      --proxy URL          HTTP, HTTPS or SOCKS5 proxy
      --no-proxy HOSTS     hosts that skip the proxy, separated by commas
      --insecure           accept any certificate
      --no-javascript      do not run scripts
      --block KIND         image, font, style, script or media (repeatable)
      --clock-ms MS        the date pages see, since 1970
      --seed TEXT          what random numbers follow from
";

/// What to do.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Command {
    /// Explain the program.
    Help,
    /// Print the version.
    Version,
    /// Read something from pages, or all that the options name.
    Read(Option<Output>),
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
    /// Whether each page runs in a process of its own, which can do little
    /// else.
    pub is_apart: bool,
    /// The file for cookies.
    pub jar: Option<String>,
    /// The rest, as a job for the HTTP service.
    pub job: Json,
}

/// How the value of an option is read.
enum Takes {
    /// There is none; it is this one.
    Fixed(bool),
    /// Text.
    Text,
    /// A number.
    Number,
    /// JSON.
    Json,
    /// One of several.
    List,
    /// A name and a value with this between them.
    Pair(char),
}

/// The options that are fields of a job.
const FIELDS: &[(&str, &str, Takes)] = &[
    ("--html", "html", Takes::Text),
    ("--json", "json", Takes::Fixed(true)),
    ("--timings", "timings", Takes::Fixed(true)),
    ("--selector", "selector", Takes::Text),
    ("--main-only", "main_only", Takes::Fixed(true)),
    ("--no-links", "links", Takes::Fixed(false)),
    ("--no-images", "images", Takes::Fixed(false)),
    ("--spec", "spec", Takes::Json),
    ("--script", "script", Takes::Text),
    ("--format", "format", Takes::Text),
    ("--outputs", "outputs", Takes::Text),
    ("--width", "width", Takes::Number),
    ("--height", "height", Takes::Number),
    ("--scale", "scale", Takes::Number),
    ("--full-page", "full_page", Takes::Fixed(true)),
    ("--quality", "quality", Takes::Number),
    ("--transparent", "transparent", Takes::Fixed(true)),
    ("--animations", "animations", Takes::Text),
    ("--dark", "dark", Takes::Fixed(true)),
    ("--wait-until", "wait_until", Takes::Text),
    ("--wait-for", "wait_for", Takes::Text),
    ("--wait-selector", "wait_for", Takes::Text),
    ("--wait-function", "wait_function", Takes::Text),
    ("--delay-ms", "delay_ms", Takes::Number),
    ("--advance-ms", "advance_ms", Takes::Number),
    ("--settle-ms", "settle_ms", Takes::Number),
    ("--timeout", "timeout_ms", Takes::Number),
    ("--timeout-ms", "timeout_ms", Takes::Number),
    ("--actions", "actions", Takes::Json),
    ("-H", "headers", Takes::Pair(':')),
    ("--header", "headers", Takes::Pair(':')),
    ("-b", "cookies", Takes::Pair('=')),
    ("--cookie", "cookies", Takes::Pair('=')),
    ("-A", "user_agent", Takes::Text),
    ("--user-agent", "user_agent", Takes::Text),
    ("--language", "language", Takes::Text),
    ("--proxy", "proxy", Takes::Text),
    ("--no-proxy", "no_proxy", Takes::Text),
    ("--insecure", "insecure", Takes::Fixed(true)),
    ("--no-javascript", "javascript", Takes::Fixed(false)),
    ("--no-js", "javascript", Takes::Fixed(false)),
    ("--block", "block", Takes::List),
    ("--clock-ms", "clock_ms", Takes::Number),
    ("--paper", "paper", Takes::Text),
    ("--margin", "margin", Takes::Text),
    ("--page-ranges", "page_ranges", Takes::Text),
    ("--landscape", "landscape", Takes::Fixed(true)),
    ("--print-background", "print_background", Takes::Fixed(true)),
    ("--header-footer", "header_footer", Takes::Fixed(true)),
    ("--seed", "seed", Takes::Text),
];

/// Creates a failure about the command line.
fn usage(message: impl Into<String>) -> Failure {
    Failure::new("bad_request", message)
}

/// Adds a name and value to a text of the form that takes.
fn add_pair(job: &mut Json, field: &str, text: &str, separator: char) -> Option<()> {
    let (name, value) = text.split_once(separator)?;
    let (name, value) = (name.trim(), value.trim());
    let mut all = match job.get(field) {
        Json::Null => Json::Array(Vec::new()),
        known => known.clone(),
    };
    if let Json::Array(items) = &mut all {
        items.push(json::object! { "name": name, "value": value });
    }
    job.set(field, all);
    (!name.is_empty()).then_some(())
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
            "render" => Command::Read(None),
            other => match Output::named(other) {
                Some(output) => Command::Read(Some(output)),
                None => return Err(usage(format!("unknown command {other}"))),
            },
        };
        let mut arguments = Arguments {
            command,
            pages: Vec::new(),
            output: None,
            concurrency: 4,
            is_apart: false,
            jar: None,
            job: Json::Object(Vec::new()),
        };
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
            let field = FIELDS.iter().find(|(name, ..)| *name == option);
            if let Some((_, field, takes)) = field {
                let made = match takes {
                    Takes::Fixed(flag) => Json::from(*flag),
                    Takes::Text => value()?.into(),
                    Takes::Number => {
                        let number: Option<f64> = value()?.parse().ok();
                        number.ok_or_else(|| bad("needs a number"))?.into()
                    }
                    Takes::Json => {
                        Json::parse(&value()?).map_err(|error| bad(&error.to_string()))?
                    }
                    Takes::List => {
                        let mut items = arguments.job.get(field).items().to_vec();
                        items.extend(value()?.split(',').map(Json::from));
                        Json::Array(items)
                    }
                    Takes::Pair(separator) => {
                        let text = value()?;
                        add_pair(&mut arguments.job, field, &text, *separator)
                            .ok_or_else(|| bad(&format!("needs name{separator}value")))?;
                        continue;
                    }
                };
                arguments.job.set(field, made);
            } else {
                match option.as_str() {
                    "-h" | "--help" => arguments.command = Command::Help,
                    "-o" | "--output" => {
                        let path = value()?;
                        let end = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
                        if ["jpg", "jpeg"].contains(&end.as_str())
                            && arguments.job.get("format").is_null()
                        {
                            arguments.job.set("format", "jpeg");
                        }
                        arguments.output = Some(path).filter(|path| path != "-");
                    }
                    "-j" | "--concurrency" => {
                        let count = value()?.parse().ok();
                        let count = count.filter(|count| (1..=64).contains(count));
                        arguments.concurrency = count.ok_or_else(|| bad("needs 1 to 64"))?;
                    }
                    "--isolate" => arguments.is_apart = true,
                    "--viewport" => {
                        let text = value()?;
                        let sides = text.split_once('x').and_then(|(wide, high)| {
                            Some((wide.parse::<f64>().ok()?, high.parse::<f64>().ok()?))
                        });
                        let (wide, high) = sides.ok_or_else(|| bad("needs WIDTHxHEIGHT"))?;
                        arguments.job.set("width", wide);
                        arguments.job.set("height", high);
                    }
                    "--cookie-jar" => arguments.jar = Some(value()?),
                    _ => return Err(usage(format!("unknown option {option}"))),
                }
            }
            if given.is_some() {
                return Err(bad("takes no value"));
            }
        }
        if arguments.pages.is_empty() && matches!(arguments.command, Command::Read(_)) {
            if arguments.job.get("html").is_null() {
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
        let arguments =
            parse("markdown a -j 2 --selector=h1 --no-links b -H a:b --cookie c=d").unwrap();
        assert_eq!(arguments.command, Command::Read(Some(Output::Markdown)));
        assert_eq!(arguments.pages, ["a", "b"]);
        assert_eq!(arguments.concurrency, 2);
        let wanted = r#"{"selector":"h1","links":false,"headers":[{"name":"a","value":"b"}],"cookies":[{"name":"c","value":"d"}]}"#;
        assert_eq!(arguments.job.to_string(), wanted);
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
