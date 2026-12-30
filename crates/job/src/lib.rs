//! Jobs: a page is loaded, used and read once.

mod act;
mod failure;
mod look;
mod request;
mod visit;

pub use act::Action;
pub use failure::Failure;
pub use look::Live;
pub use request::{Wrap, parse_address, user_agent};
pub use visit::Visit;

use css::SelectorList;
use dom::NodeRef;
use extract::Options;
use ipc::Store;
use json::{Json, object};
use net::{Client, Jar, Proxy};
use std::sync::Arc;
use std::time::{Duration, Instant};
use url::Url;
use web::print::Printing;
use web::shot::Shot;

/// The largest side of a picture in pixels.
const MOST_PIXELS: f64 = 16_384.0;
/// Brings animations that end to their end.
const FINISH: &str = "document.getAnimations().forEach((own) => {
    const end = own.effect?.getComputedTiming().endTime;
    if (Number.isFinite(end)) try { own.finish(); } catch {}
})";
/// Asks for pictures that would only be loaded once they are near.
const HURRY: &str = "document.querySelectorAll('[loading=lazy]')
    .forEach((own) => { own.loading = 'eager'; })";

/// How long to wait before a page is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Until {
    /// Until it was loaded and rests.
    Settled,
    /// Until all it needs was loaded.
    Load,
    /// Until its markup was read.
    Parsed,
    /// Until at most that many requests were under way for half a second.
    Quiet(usize),
}

impl Until {
    /// Returns the condition with a name.
    pub fn named(name: &str) -> Option<Until> {
        Some(match name {
            "settled" | "settled-virtual" => Until::Settled,
            "load" => Until::Load,
            "domcontentloaded" => Until::Parsed,
            "networkidle" | "networkidle0" => Until::Quiet(0),
            "networkidle2" => Until::Quiet(2),
            _ => return None,
        })
    }
}

/// Kinds of files, as bits.
pub struct Kinds;

impl Kinds {
    /// Pictures.
    pub const PICTURES: u8 = 1;
    /// Fonts.
    pub const FONTS: u8 = 2;
    /// Style sheets.
    pub const STYLES: u8 = 4;
    /// Scripts.
    pub const SCRIPTS: u8 = 8;
    /// Sound and video.
    pub const MEDIA: u8 = 16;

    /// Returns the kind with a name.
    pub fn named(name: &str) -> Option<u8> {
        Some(match name {
            "image" => Kinds::PICTURES,
            "font" => Kinds::FONTS,
            "style" | "stylesheet" => Kinds::STYLES,
            "script" => Kinds::SCRIPTS,
            "media" => Kinds::MEDIA,
            _ => return None,
        })
    }
}

/// What is read from a page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Output {
    /// The markup.
    Html,
    /// Markdown.
    Markdown,
    /// Plain text.
    Text,
    /// Links.
    Links,
    /// What the document says about itself.
    Metadata,
    /// Tables.
    Tables,
    /// The fields of a specification.
    Fields,
    /// What a program returns.
    Data,
    /// A picture.
    Screenshot,
    /// A PDF file.
    Pdf,
}

impl Output {
    /// Returns the output with a name.
    pub fn named(name: &str) -> Option<Output> {
        Some(match name {
            "html" => Output::Html,
            "markdown" => Output::Markdown,
            "text" => Output::Text,
            "links" => Output::Links,
            "metadata" => Output::Metadata,
            "tables" => Output::Tables,
            "extract" => Output::Fields,
            "eval" | "evaluate" | "data" => Output::Data,
            "screenshot" => Output::Screenshot,
            "pdf" => Output::Pdf,
            _ => return None,
        })
    }

    /// Returns the name.
    pub fn name(self) -> &'static str {
        match self {
            Output::Html => "html",
            Output::Markdown => "markdown",
            Output::Text => "text",
            Output::Links => "links",
            Output::Metadata => "metadata",
            Output::Tables => "tables",
            Output::Fields => "extract",
            Output::Data => "data",
            Output::Screenshot => "screenshot",
            Output::Pdf => "pdf",
        }
    }
}

/// What was read.
#[derive(Clone, Debug, PartialEq)]
pub enum Content {
    /// Text and its type.
    Text(&'static str, String),
    /// Values.
    Json(Json),
    /// A picture: its type, bytes, width and height.
    Picture(&'static str, Vec<u8>, u32, u32),
    /// A file: its type and bytes.
    File(&'static str, Vec<u8>),
}

/// A page to load, what to do with it and what to read.
#[derive(Clone, Debug)]
pub struct Job {
    /// The address.
    pub url: Url,
    /// Markup that is shown instead of what is there.
    pub html: Option<String>,
    /// What to read.
    pub outputs: Vec<Output>,
    /// The size of the window.
    pub size: (f64, f64),
    /// How many dots a pixel has.
    pub scale: f64,
    /// Whether dark pages are preferred.
    pub is_dark: bool,
    /// Whether scripts run.
    pub scripts: bool,
    /// The kinds of files that are not loaded.
    pub blocked: u8,
    /// How long to wait.
    pub until: Until,
    /// An element to wait for.
    pub wait_for: Option<String>,
    /// An expression to wait for.
    pub wait_function: Option<String>,
    /// How much more time to let pass.
    pub delay: Duration,
    /// How long the page may go on after it was loaded.
    pub settle: Duration,
    /// When to give up.
    pub timeout: Duration,
    /// What to do before it is read.
    pub actions: Vec<Action>,
    /// The element to read.
    pub selector: Option<String>,
    /// Whether to read only the main content.
    pub main_only: bool,
    /// Whether Markdown names where links go.
    pub links: bool,
    /// Whether Markdown has images.
    pub images: bool,
    /// Whether tables are written as CSV.
    pub csv: bool,
    /// The fields to read.
    pub spec: Json,
    /// The program whose result is read.
    pub script: Option<String>,
    /// Whether a picture shows all of the page.
    pub is_full: bool,
    /// The quality of a JPEG; a picture is a PNG without it.
    pub quality: Option<u8>,
    /// Whether what is behind the page stays transparent.
    pub is_transparent: bool,
    /// Whether animations go on instead of being brought to their end.
    pub keeps_motion: bool,
    /// Headers of every request.
    pub headers: Vec<(String, String)>,
    /// Cookies for the host.
    pub cookies: Vec<(String, String)>,
    /// What the browser calls itself.
    pub user_agent: String,
    /// The languages for servers.
    pub language: String,
    /// The proxy.
    pub proxy: Option<Arc<Proxy>>,
    /// Whether any certificate is accepted.
    pub insecure: bool,
    /// Whether hosts in private networks may be asked.
    pub private: bool,
    /// Whether the program ends after it, so that nothing is cleaned up.
    pub is_last: bool,
    /// The date the page sees, as the time since 1970.
    pub date: Option<Duration>,
    /// What random numbers follow from.
    pub seed: Option<u64>,
    /// How a PDF file of the page is printed.
    pub printing: Printing,
}

/// What a job gave.
#[derive(Clone, Debug)]
pub struct Done {
    /// The address after redirects.
    pub url: String,
    /// The title.
    pub title: String,
    /// The status the server answered with.
    pub status: u16,
    /// What was read.
    pub contents: Vec<(Output, Content)>,
    /// What went differently than planned.
    pub notes: Vec<&'static str>,
    /// How long parts of it took, by name.
    pub timings: Vec<(&'static str, Duration)>,
}

impl Job {
    /// Makes a job for a page that reads nothing yet.
    pub fn new(url: Url, user_agent: &str) -> Job {
        Job {
            url,
            html: None,
            outputs: Vec::new(),
            size: (1280.0, 720.0),
            scale: 1.0,
            is_dark: false,
            scripts: true,
            blocked: 0,
            until: Until::Settled,
            wait_for: None,
            wait_function: None,
            delay: Duration::ZERO,
            settle: Duration::from_secs(5),
            timeout: Duration::from_secs(30),
            actions: Vec::new(),
            selector: None,
            main_only: false,
            links: true,
            images: true,
            csv: false,
            spec: Json::Null,
            script: None,
            is_full: false,
            quality: None,
            is_transparent: false,
            keeps_motion: false,
            headers: Vec::new(),
            cookies: Vec::new(),
            user_agent: user_agent.to_owned(),
            language: "en-US,en;q=0.9".to_owned(),
            proxy: None,
            insecure: false,
            private: true,
            is_last: false,
            date: None,
            seed: None,
            printing: request::default_printing(),
        }
    }

    /// Reports whether pictures and fonts matter.
    fn needs_pictures(&self) -> bool {
        [Output::Screenshot, Output::Data, Output::Pdf]
            .iter()
            .any(|output| self.outputs.contains(output))
    }

    /// Runs the job.
    ///
    /// # Errors
    ///
    /// Fails when the page cannot be loaded in time or something is not there.
    pub fn run(&self, client: &Arc<Client>, jar: &Arc<Store<Jar>>) -> Result<Done, Failure> {
        let start = Instant::now();
        let visit = Visit::start(self, Arc::clone(client), Arc::clone(jar));
        visit.load(self.until)?;
        let loaded = start.elapsed();
        if let Some(selector) = &self.wait_for {
            visit.wait_for(selector)?;
        }
        if let Some(expression) = &self.wait_function {
            visit.wait_until(expression)?;
        }
        if !self.delay.is_zero() {
            visit.pass(self.delay);
        }
        for action in &self.actions {
            visit.act(action)?;
        }
        if !self.actions.is_empty() && self.until == Until::Settled {
            visit.settle();
        }
        let acted = start.elapsed();
        let mut contents = Vec::with_capacity(self.outputs.len());
        for output in &self.outputs {
            contents.push((*output, self.read(&visit, *output)?));
        }
        let status = visit.document().and_then(web::document::info);
        let mut notes = Vec::new();
        if visit.is_unsettled.get() {
            notes.push("page did not settle");
        }
        let done = Done {
            url: visit.address(),
            title: visit.title(),
            status: status.map_or(0, |info| info.status.get()),
            contents,
            notes,
            timings: vec![
                ("load", loaded),
                ("actions", acted.saturating_sub(loaded)),
                ("output", start.elapsed().saturating_sub(acted)),
                ("total", start.elapsed()),
            ],
        };
        if self.is_last {
            std::mem::forget(visit);
        }
        Ok(done)
    }

    /// Returns what of a document is read.
    fn root(&self, document: NodeRef) -> Result<NodeRef, Failure> {
        let Some(selector) = &self.selector else {
            return Ok(document);
        };
        let list = SelectorList::parse(selector)
            .ok_or_else(|| Failure::new("bad_request", format!("bad selector {selector}")))?;
        css::query(document, &list)
            .ok_or_else(|| Failure::new("no_such_element", selector.as_str()))
    }

    /// Reads something from a page.
    fn read(&self, visit: &Visit, output: Output) -> Result<Content, Failure> {
        let gone = || Failure::new("internal", "the page is gone");
        let document = visit.document().ok_or_else(gone)?;
        let root = self.root(document)?;
        let look = Live(&visit.page.web);
        let options = Options {
            url: visit.url(),
            links: self.links,
            images: self.images,
            main_only: self.main_only,
        };
        let plain = "text/plain; charset=utf-8";
        Ok(match output {
            Output::Html => {
                let text = match root == document {
                    true => html::inner_html(root, self.scripts),
                    false => html::outer_html(root, self.scripts),
                };
                Content::Text("text/html; charset=utf-8", text)
            }
            Output::Markdown => {
                let text = extract::markdown(root, &look, &options);
                Content::Text("text/markdown; charset=utf-8", text)
            }
            Output::Text => Content::Text(plain, extract::text(root, &look)),
            Output::Links => Content::Json(extract::links(root, &look, &options)),
            Output::Metadata => Content::Json(extract::metadata(document, &options)),
            Output::Tables if self.csv => {
                Content::Text("text/csv; charset=utf-8", extract::tables_csv(root, &look))
            }
            Output::Tables => Content::Json(extract::tables_json(root, &look)),
            Output::Fields => Content::Json(extract::select(root, &self.spec, &look, &options)),
            Output::Data => {
                let script = self.script.as_deref().unwrap_or("null");
                Content::Json(visit.evaluate(script)?)
            }
            Output::Screenshot => self.shoot(visit, document, root)?,
            Output::Pdf => self.print(visit, document)?,
        })
    }

    /// Prints a page as a PDF file.
    fn print(&self, visit: &Visit, document: NodeRef) -> Result<Content, Failure> {
        let web = &visit.page.web;
        if !self.keeps_motion {
            visit.ask(FINISH)?;
        }
        web.run_frame();
        if web.view_of(document).is_some()
            && web.count_requests() > 0
            && self.until == Until::Settled
        {
            visit.settle();
        }
        let bytes = web
            .print(document, &self.printing)
            .map_err(|message| Failure::new("bad_request", message))?;
        Ok(Content::File("application/pdf", bytes))
    }

    /// Takes a picture of a page or an element of it.
    fn shoot(&self, visit: &Visit, document: NodeRef, root: NodeRef) -> Result<Content, Failure> {
        let web = &visit.page.web;
        web.shows_all.set(self.is_full || root != document);
        if !self.keeps_motion {
            visit.ask(FINISH)?;
        }
        if self.is_full && visit.ask(HURRY).is_ok() && web.count_requests() > 0 {
            visit.settle();
        }
        web.run_frame();
        if web.view_of(document).is_some()
            && web.count_requests() > 0
            && self.until == Until::Settled
        {
            visit.settle();
        }
        let scroll = web.scrolled(document);
        let area = if root != document {
            let corners: Vec<(f64, f64)> = web.quads_of(root).into_iter().flatten().collect();
            let edge = |start: f64, pick: fn(f64, f64) -> f64, read: fn(&(f64, f64)) -> f64| {
                corners.iter().map(read).fold(start, pick)
            };
            let (left, top) = (
                edge(f64::INFINITY, f64::min, |own| own.0),
                edge(f64::INFINITY, f64::min, |own| own.1),
            );
            let (right, bottom) = (
                edge(f64::NEG_INFINITY, f64::max, |own| own.0),
                edge(f64::NEG_INFINITY, f64::max, |own| own.1),
            );
            let own = [left, top, right - left, bottom - top];
            if corners.is_empty() || own[2] <= 0.0 || own[3] <= 0.0 {
                return Err(Failure::new(
                    "no_such_element",
                    "the element is not visible",
                ));
            }
            own
        } else if self.is_full {
            let (width, height) = web.content_size(document);
            [-scroll.0, -scroll.1, width, height]
        } else {
            [0.0, 0.0, self.size.0, self.size.1]
        };
        let shot = Shot {
            area,
            scale: self.scale.min(MOST_PIXELS / area[2].max(area[3])),
            base: if self.is_transparent {
                [0; 4]
            } else {
                [255; 4]
            },
        };
        let surface = web
            .shoot(document, &shot)
            .ok_or_else(|| Failure::new("internal", "there is nothing to paint"))?;
        let bitmap = surface.into_bitmap();
        let (kind, bytes) = match self.quality {
            Some(quality) => ("image/jpeg", image::write_jpeg(&bitmap, quality, false)),
            None => ("image/png", image::write_png(&bitmap)),
        };
        Ok(Content::Picture(kind, bytes, bitmap.width, bitmap.height))
    }
}

impl Content {
    /// Returns the type.
    pub fn kind(&self) -> &'static str {
        match self {
            Content::Text(kind, _) | Content::Picture(kind, ..) | Content::File(kind, _) => kind,
            Content::Json(_) => "application/json",
        }
    }

    /// Returns the bytes as they are.
    pub fn into_bytes(self) -> Vec<u8> {
        match self {
            Content::Text(_, text) => text.into_bytes(),
            Content::Json(json) => json.to_string().into_bytes(),
            Content::Picture(_, bytes, ..) | Content::File(_, bytes) => bytes,
        }
    }

    /// Returns it as JSON.
    pub fn into_json(self) -> Json {
        match self {
            Content::Text(_, text) => text.into(),
            Content::Json(json) => json,
            Content::File(kind, bytes) => object! {
                "content_type": kind,
                "base64": net::websocket::to_base64(&bytes),
            },
            Content::Picture(kind, bytes, width, height) => object! {
                "width": width,
                "height": height,
                "content_type": kind,
                "base64": net::websocket::to_base64(&bytes),
            },
        }
    }
}
