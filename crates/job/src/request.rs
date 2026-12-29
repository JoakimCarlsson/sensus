//! Reading jobs from JSON, as the HTTP service and the command line give them.

use crate::{Action, Failure, Job, Kinds, Output, Until};
use json::Json;
use net::Proxy;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;
use std::time::Duration;
use url::Url;
use web::print::{Printing, inches, paper};

/// Returns what jobs call the browser unless they say otherwise.
pub fn user_agent() -> String {
    let (system, version) = (web::hints::SYSTEM, env!("CARGO_PKG_VERSION"));
    format!("Mozilla/5.0 ({system}) sensus/{version}")
}

/// Creates a failure about a job.
fn bad(message: impl Into<String>) -> Failure {
    Failure::new("bad_request", message)
}

/// Completes an address as people type it.
///
/// # Errors
///
/// Fails when it is none.
pub fn parse_address(text: &str) -> Result<Url, Failure> {
    let fail = || Failure::new("bad_url", text);
    let known = ["http:", "https:", "file:", "about:", "data:"];
    let has_scheme = known.iter().any(|scheme| {
        text.get(..scheme.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
    });
    if has_scheme {
        return Url::parse(text, None).ok_or_else(fail);
    }
    if text.contains("://") {
        return Err(fail());
    }
    let url = Url::parse(&format!("https://{text}"), None).ok_or_else(fail)?;
    let host = url.hostname();
    let is_here = ["localhost", "127.0.0.1", "[::1]"].contains(&host.as_str());
    if is_here || host.ends_with(".localhost") {
        return Url::parse(&format!("http://{text}"), None).ok_or_else(fail);
    }
    Ok(url)
}

/// Returns how a job prints unless it says otherwise: on letter paper with
/// margins of 28 points.
pub(crate) fn default_printing() -> Printing {
    Printing {
        margins: [28.0 / 72.0; 4],
        ..Printing::default()
    }
}

/// Returns the width and height in inches of a named paper or of two CSS
/// lengths, such as `A4`, `210mm 297mm` or `8inx10in`.
fn paper_size(text: &str) -> Option<(f64, f64)> {
    if let Some(size) = paper(text.trim()) {
        return Some(size);
    }
    let parts = text.split([' ', ',']).filter(|part| !part.is_empty());
    let mut parts: Vec<&str> = parts.collect();
    if let [only] = parts[..] {
        let between = only.char_indices().find(|(at, one)| {
            *one == 'x' && only[at + 1..].starts_with(|next: char| next.is_ascii_digit())
        });
        let (at, _) = between?;
        parts = vec![&only[..at], &only[at + 1..]];
    }
    let [wide, high] = parts[..] else {
        return None;
    };
    let size = (inches(wide)?, inches(high)?);
    (size.0 > 0.0 && size.1 > 0.0).then_some(size)
}

/// Returns the top, right, bottom and left margins in inches of one to four
/// CSS lengths, in the order CSS gives them.
fn margins(text: &str) -> Option<[f64; 4]> {
    let parts = text.split([' ', ',']).filter(|part| !part.is_empty());
    let sides: Option<Vec<f64>> = parts.map(inches).collect();
    let sides = sides?;
    if sides.iter().any(|side| *side < 0.0) {
        return None;
    }
    match sides[..] {
        [all] => Some([all; 4]),
        [upright, across] => Some([upright, across, upright, across]),
        [top, across, bottom] => Some([top, across, bottom, across]),
        [top, right, bottom, left] => Some([top, right, bottom, left]),
        _ => None,
    }
}

/// A value of a job with the name of its field.
struct Field<'j>(&'j str, &'j Json);

impl Field<'_> {
    /// Fails because the value does not fit.
    fn fail<T>(&self, wants: &str) -> Result<T, Failure> {
        Err(bad(format!("\"{}\" must be {wants}", self.0)))
    }

    /// Returns the text.
    fn text(&self) -> Result<String, Failure> {
        match self.1.as_str() {
            Some(text) => Ok(text.to_owned()),
            None => self.fail("a string"),
        }
    }

    /// Returns whether it is true.
    fn flag(&self) -> Result<bool, Failure> {
        match self.1.as_bool() {
            Some(flag) => Ok(flag),
            None => self.fail("true or false"),
        }
    }

    /// Returns the number if it is in a range.
    fn number(&self, least: f64, most: f64) -> Result<f64, Failure> {
        let number = self.1.as_f64();
        match number.filter(|number| (least..=most).contains(number)) {
            Some(number) => Ok(number),
            None => self.fail(&format!("a number from {least} to {most}")),
        }
    }

    /// Returns the time of that many milliseconds.
    fn time(&self, least: f64) -> Result<Duration, Failure> {
        Ok(Duration::from_secs_f64(self.number(least, 3.6e6)? / 1000.0))
    }

    /// Returns the texts of a list, or the only one.
    fn texts(&self) -> Result<Vec<String>, Failure> {
        if let Some(text) = self.1.as_str() {
            return Ok(text.split(',').map(|part| part.trim().to_owned()).collect());
        }
        let items = self.1.items().iter();
        let texts: Option<Vec<String>> =
            items.map(|item| item.as_str().map(str::to_owned)).collect();
        match texts.filter(|_| matches!(self.1, Json::Array(_))) {
            Some(texts) => Ok(texts),
            None => self.fail("a list of strings"),
        }
    }

    /// Returns names with values, from an object or a list of objects.
    fn pairs(&self) -> Result<Vec<(String, String)>, Failure> {
        let read = |value: &Json| value.as_str().map(str::to_owned);
        let found: Option<Vec<(String, String)>> = match self.1 {
            Json::Object(members) => {
                let members = members.iter();
                members
                    .map(|(name, value)| Some((name.clone(), read(value)?)))
                    .collect()
            }
            Json::Array(items) => {
                let items = items.iter();
                items
                    .map(|item| Some((read(item.get("name"))?, read(item.get("value"))?)))
                    .collect()
            }
            _ => None,
        };
        match found {
            Some(found) => Ok(found),
            None => self.fail("an object of strings"),
        }
    }
}

/// How the result of a job is handed over.
#[derive(Clone, Debug, Default)]
pub struct Wrap {
    /// Whether it is wrapped in JSON that tells more about the page.
    pub is_wrapped: bool,
    /// Whether that says how long parts took.
    pub has_timings: bool,
    /// The name of the cookies that are kept between jobs.
    pub session: Option<String>,
}

impl Job {
    /// Reads a job. Without an output it names those it wants itself.
    ///
    /// # Errors
    ///
    /// Fails when a field is not known or its value does not fit.
    pub fn parse(output: Option<Output>, json: &Json) -> Result<(Job, Wrap), Failure> {
        let Json::Object(members) = json else {
            return Err(bad("a JSON object is needed"));
        };
        let (url, html) = (json.get("url"), json.get("html"));
        if url.is_null() && html.is_null() && json.get("source").is_null() {
            return Err(bad("\"url\" or \"html\" is needed"));
        }
        let url = match url.is_null() {
            true => web::document::blank(),
            false => parse_address(&Field("url", url).text()?)?,
        };
        let mut job = Job::new(url, &user_agent());
        let mut wrap = Wrap::default();
        let mut is_jpeg = false;
        let mut quality = 80;
        let mut bypass = Vec::new();
        for (name, value) in members {
            let field = Field(name, value);
            if value.is_null() {
                continue;
            }
            match name.as_str() {
                "url" => {}
                "html" | "source" => job.html = Some(field.text()?),
                "json" => wrap.is_wrapped = field.flag()?,
                "timings" => wrap.has_timings = field.flag()?,
                "session" => wrap.session = Some(field.text()?),
                "timeout_ms" => job.timeout = field.time(1.0)?,
                "settle_ms" => job.settle = field.time(1.0)?,
                "delay_ms" | "advance_ms" => job.delay += field.time(0.0)?,
                "wait_until" => {
                    let until = Until::named(&field.text()?);
                    let names = "settled, load, domcontentloaded, networkidle0 or networkidle2";
                    match until {
                        Some(until) => job.until = until,
                        None => return field.fail(names),
                    }
                }
                "wait_for" | "wait_selector" => job.wait_for = Some(field.text()?),
                "wait_function" => job.wait_function = Some(field.text()?),
                "actions" => {
                    let actions = value.items().iter().map(Action::parse);
                    job.actions = actions.collect::<Result<_, _>>()?;
                }
                "outputs" => {
                    for name in field.texts()? {
                        match Output::named(&name) {
                            Some(output) => job.outputs.push(output),
                            None => return Err(bad(format!("unknown output {name}"))),
                        }
                    }
                }
                "width" => job.size.0 = field.number(1.0, 16384.0)?,
                "height" => job.size.1 = field.number(1.0, 16384.0)?,
                "viewport" => {
                    for (name, value) in value.members() {
                        let field = Field(name, value);
                        match name.as_str() {
                            "width" => job.size.0 = field.number(1.0, 16384.0)?,
                            "height" => job.size.1 = field.number(1.0, 16384.0)?,
                            "scale" => job.scale = field.number(0.1, 8.0)?,
                            _ => return Err(bad(format!("unknown field \"viewport.{name}\""))),
                        }
                    }
                }
                "scale" => job.scale = field.number(0.1, 8.0)?,
                "dark" => job.is_dark = field.flag()?,
                "javascript" => job.scripts = field.flag()?,
                "format" => match field.text()?.as_str() {
                    "png" | "json" => {}
                    "jpeg" | "jpg" => is_jpeg = true,
                    "csv" => job.csv = true,
                    _ => return field.fail("png, jpeg, json or csv"),
                },
                "quality" => quality = field.number(1.0, 100.0)? as u8,
                "full_page" => job.is_full = field.flag()?,
                "selector" => job.selector = Some(field.text()?),
                "transparent" => job.is_transparent = field.flag()?,
                "animations" => match field.text()?.as_str() {
                    "run" => job.keeps_motion = true,
                    "finish" | "freeze" => job.keeps_motion = false,
                    _ => return field.fail("run, finish or freeze"),
                },
                "main_only" => job.main_only = field.flag()?,
                "links" => job.links = field.flag()?,
                "images" => job.images = field.flag()?,
                "script" => job.script = Some(field.text()?),
                "spec" => job.spec = value.clone(),
                "user_agent" => job.user_agent = field.text()?,
                "language" => job.language = field.text()?,
                "headers" => job.headers = field.pairs()?,
                "cookies" => job.cookies = field.pairs()?,
                "proxy" => {
                    let proxy = Proxy::parse(&field.text()?);
                    match proxy {
                        Some(proxy) => job.proxy = Some(Arc::new(proxy)),
                        None => return field.fail("the address of a proxy"),
                    }
                }
                "no_proxy" => bypass = field.texts()?,
                "insecure" => job.insecure = field.flag()?,
                "block" => {
                    for name in field.texts()? {
                        match Kinds::named(&name) {
                            Some(kind) => job.blocked |= kind,
                            None => return field.fail("image, font, style, script or media"),
                        }
                    }
                }
                "clock_ms" => {
                    let date = field.number(0.0, 8e15)?;
                    job.date = Some(Duration::from_secs_f64(date / 1000.0));
                }
                "seed" => {
                    let mut hasher = DefaultHasher::new();
                    field.text()?.hash(&mut hasher);
                    job.seed = Some(hasher.finish());
                }
                "paper" => match paper_size(&field.text()?) {
                    Some((wide, high)) => {
                        job.printing.paper_width = wide;
                        job.printing.paper_height = high;
                    }
                    None => return field.fail("letter, legal, A4, A3 or two CSS lengths"),
                },
                "margin" => {
                    let text = match value.as_f64() {
                        Some(pixels) => pixels.to_string(),
                        None => field.text()?,
                    };
                    match margins(&text) {
                        Some(sides) => job.printing.margins = sides,
                        None => return field.fail("one to four CSS lengths"),
                    }
                }
                "landscape" => job.printing.landscape = field.flag()?,
                "print_background" => job.printing.backgrounds = field.flag()?,
                "header_footer" => job.printing.header_footer = field.flag()?,
                "page_ranges" => job.printing.page_ranges = field.text()?,
                _ => return Err(bad(format!("unknown field \"{name}\""))),
            }
        }
        if let Some(proxy) = &mut job.proxy {
            Arc::make_mut(proxy).bypass = bypass;
        }
        job.quality = is_jpeg.then_some(quality);
        if let Some(output) = output {
            job.outputs = vec![output];
        } else if job.outputs.is_empty() {
            job.outputs = vec![Output::Screenshot, Output::Markdown, Output::Html];
        }
        if job.outputs.contains(&Output::Data) && job.script.is_none() {
            return Err(bad("\"script\" is needed"));
        }
        if job.outputs.contains(&Output::Fields) && job.spec.is_null() {
            return Err(bad("\"spec\" is needed"));
        }
        Ok((job, wrap))
    }
}

#[cfg(test)]
mod tests {
    use crate::{Action, Job, Output};
    use json::Json;

    /// Reads a job for Markdown.
    fn parse(text: &str) -> Result<Job, String> {
        let json = Json::parse(text).expect("the test is valid JSON");
        let made = Job::parse(Some(Output::Markdown), &json);
        made.map(|(job, _)| job).map_err(|failure| failure.message)
    }

    #[test]
    fn fields_are_read() {
        let job = parse(
            r##"{"url":"example.org","viewport":{"width":300},"block":["image"],
                "actions":[{"text":"a","type":"#q"},{"click":"b"}]}"##,
        )
        .expect("the job is valid");
        assert_eq!(job.url.to_string(), "https://example.org/");
        assert_eq!(job.size, (300.0, 720.0));
        let typed = Action::Type("#q".into(), "a".into());
        assert_eq!(job.actions, [typed, Action::Click("b".into())]);
    }

    #[test]
    fn mistakes_are_named() {
        let failure = parse(r#"{"html":"","foo":1}"#).expect_err("foo is unknown");
        assert_eq!(failure, "unknown field \"foo\"");
        let failure = parse(r#"{"html":"","width":0}"#).expect_err("nothing is that thin");
        assert_eq!(failure, "\"width\" must be a number from 1 to 16384");
        assert_eq!(
            parse("{}").expect_err("empty"),
            "\"url\" or \"html\" is needed"
        );
    }
}
