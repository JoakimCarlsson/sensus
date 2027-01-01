//! Pictures of elements: which one is shown, loading it and what programs see
//! of it.

use crate::bind::{Class, call};
use crate::event;
use crate::fetching::{Outcome, Tainting, is_policy};
use crate::form::attribute;
use crate::play::Play;
use crate::reflect::parse_integer;
use crate::scene::drawing_size;
use crate::web::Web;
use css::media::{Device, MediaList};
use css::style::{Basis, FontSizes, Style};
use css::{Property, Value as CssValue, Word};
use dom::{Atom, NodeRef, Tree, name};
use gc::{AnyGc, Gc, Marker, Trace};
use image::{Deep, Space};
use js::object::Obj;
use js::value::{Result, Value};
use layout::tree::Natural;
use paint::Surface;
use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;
use url::Url;

/// A picture that was loaded.
pub struct Loaded {
    /// How wide it is in its own pixels.
    pub width: u32,
    /// How high it is.
    pub height: u32,
    /// The size it has by itself.
    pub natural: Natural,
    /// Whether programs may look at its pixels.
    pub is_clean: bool,
    /// The document of one that is made of shapes.
    pub vector: Option<NodeRef>,
    /// Its source.
    pub(crate) bytes: Rc<Vec<u8>>,
    /// How it is turned, as EXIF numbers it.
    turn: u8,
    /// Whether it is shown without being turned.
    is_plain: bool,
    /// The same picture without being turned, once somebody needed it.
    plain: OnceCell<Rc<Loaded>>,
    /// Its first frame, once somebody needed it, maybe smaller than it is.
    surface: RefCell<Option<Arc<Surface>>>,
    /// Whether its pixels cannot be read.
    is_broken: Cell<bool>,
    /// Its frames, if it moves.
    pub(crate) play: Option<Play>,
    /// When it was seen first.
    pub(crate) begun: Cell<Option<Instant>>,
}

/// What a document made of shapes looked like last.
pub struct Drawing {
    /// The version of the document.
    version: u64,
    /// Its size in pixels of the page, as bits.
    size: (u64, u64),
    /// How many pixels it was drawn onto.
    pixels: (u32, u32),
    /// Which frames the pictures in it showed.
    /// Which frames the pictures in it showed, and whether it was dark.
    moment: (u64, bool),
    surface: Arc<Surface>,
}

/// Returns a drawing that was made before, or makes it. A document keeps as
/// many as a page usually shows of it at once.
pub fn drawn(
    document: NodeRef,
    size: (f64, f64),
    pixels: (u32, u32),
    moment: (u64, bool),
    make: impl FnOnce() -> Surface,
) -> Arc<Surface> {
    let Some(info) = crate::document::info(document) else {
        return Arc::new(make());
    };
    let version = crate::document::document_of(document).version.get();
    let size = (size.0.to_bits(), size.1.to_bits());
    let is_known = |own: &&Drawing| {
        (own.version, own.size, own.pixels, own.moment) == (version, size, pixels, moment)
    };
    if let Some(known) = info.drawings.borrow().iter().find(is_known) {
        return known.surface.clone();
    }
    let surface = Arc::new(make());
    let mut drawings = info.drawings.borrow_mut();
    drawings.retain(|own| own.version == version);
    if drawings.len() >= 8 {
        drawings.remove(0);
    }
    drawings.push(Drawing {
        version,
        size,
        pixels,
        moment,
        surface: surface.clone(),
    });
    surface
}

unsafe impl Trace for Loaded {
    fn trace(&self, marker: &mut Marker) {
        self.vector.trace(marker);
    }
}

impl Loaded {
    /// Reads a picture, but not its pixels yet. Returns nothing if it is none.
    pub fn new(bytes: Vec<u8>, is_clean: bool) -> Option<Loaded> {
        Loaded::read(Rc::new(bytes), is_clean, false)
    }

    /// Reads a picture that is turned as its file says, unless it `is_plain`.
    fn read(bytes: Rc<Vec<u8>>, is_clean: bool, is_plain: bool) -> Option<Loaded> {
        let ((width, height), turn) = image::measure(&bytes).ok()?;
        let (width, height) = match turn {
            5.. if !is_plain => (height, width),
            _ => (width, height),
        };
        Some(Loaded {
            width,
            height,
            natural: Natural::sized(width.into(), height.into()),
            is_clean,
            vector: None,
            play: Play::new(&bytes, is_plain),
            begun: Cell::new(None),
            bytes,
            turn,
            is_plain,
            plain: OnceCell::new(),
            surface: RefCell::default(),
            is_broken: Cell::new(false),
        })
    }

    /// Returns the picture as a style wants it: maybe not turned as its file
    /// says. That is only honored where programs may know what is in it.
    pub fn styled(self: &Rc<Loaded>, style: impl FnOnce() -> Rc<Style>) -> Rc<Loaded> {
        let is_plain = self.turn != 1
            && self.is_clean
            && style().get(Property::IMAGE_ORIENTATION).is(Word::NONE);
        if !is_plain {
            return self.clone();
        }
        let read = || Loaded::read(self.bytes.clone(), true, true).map(Rc::new);
        match self.plain.get() {
            Some(known) => known.clone(),
            None => {
                let made = read().unwrap_or_else(|| self.clone());
                self.plain.get_or_init(|| made).clone()
            }
        }
    }

    /// Reports whether it moves, or may have something in it that does.
    pub fn moves(&self) -> bool {
        self.play.is_some()
            || self.vector.is_some_and(|document| {
                let is_image = |node: NodeRef| is_svg_image(node);
                document.descendants().any(is_image)
            })
    }

    /// Reads the pixels as they are in the file, without alpha in the colors.
    pub fn bitmap(&self) -> Option<image::Bitmap> {
        let mut picture = image::read_small(&self.bytes, 0).ok()?;
        if !self.is_plain {
            picture.turn();
        }
        Some(picture.bitmap)
    }

    /// Reads the pixels with all their bits, if there are more than 8 and Chrome
    /// keeps them too. They are not kept here.
    pub fn deep(&self, space: Space) -> Option<Deep> {
        image::read_deep(&self.bytes, space)
    }

    /// Reads the pixels as they are in the file, if it says something about their
    /// colours. They are not kept here.
    pub fn plain(&self) -> Option<image::Bitmap> {
        let mut picture = image::read_plain(&self.bytes)?;
        if !self.is_plain {
            picture.turn();
        }
        Some(picture.bitmap)
    }

    /// Returns the pixels.
    pub fn surface(&self) -> Option<Arc<Surface>> {
        self.surface_for((self.width, self.height))
    }

    /// Returns the pixels to show it with a size, maybe fewer than it has but
    /// not fewer than that.
    pub fn surface_for(&self, size: (u32, u32)) -> Option<Arc<Surface>> {
        if self.is_broken.get() {
            return None;
        }
        let least = (self.width / size.0.max(1)).min(self.height / size.1.max(1));
        let shift = least.checked_ilog2().unwrap_or(0);
        let mut known = self.surface.borrow_mut();
        let is_enough = |known: &&Arc<Surface>| known.width >= self.width >> shift;
        if let Some(known) = known.as_ref().filter(is_enough) {
            return Some(known.clone());
        }
        let Ok(mut picture) = image::read_small(&self.bytes, shift) else {
            self.is_broken.set(true);
            return None;
        };
        if !self.is_plain {
            picture.turn();
        }
        let made = Arc::new(Surface::from_bitmap(picture.bitmap));
        *known = Some(made.clone());
        Some(made)
    }
}

/// How far the picture of an element is.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Progress {
    /// There is none.
    #[default]
    Missing,
    /// It is there.
    Complete,
    /// It cannot be shown.
    Broken,
}

/// The picture of an element.
#[derive(Default)]
pub struct Shown {
    /// The picture.
    pub loaded: Option<Rc<Loaded>>,
    /// How far it is.
    pub progress: Progress,
    /// Its address.
    pub url: String,
    /// How many of its pixels are as wide as one of the page.
    pub density: f64,
    /// The `source` element it was taken from.
    pub source: Option<NodeRef>,
    /// Whether another one is being chosen or loaded.
    pub is_pending: bool,
    /// The document that waits for it.
    holds: Option<NodeRef>,
    /// The base address of the document where it began to wait for the view.
    base: Option<url::Url>,
    /// Promises that wait for it.
    waits: Vec<Obj>,
}

unsafe impl Trace for Shown {
    fn trace(&self, marker: &mut Marker) {
        if let Some(loaded) = &self.loaded {
            loaded.trace(marker);
        }
        self.waits.trace(marker);
        self.source.trace(marker);
        self.holds.trace(marker);
    }
}

impl Shown {
    /// Returns the size it has by itself in pixels of the page.
    pub fn natural(&self) -> Option<Natural> {
        self.natural_of(self.loaded.as_ref()?)
    }

    /// Returns the size its picture, maybe not turned, has by itself in pixels of
    /// the page.
    pub fn natural_of(&self, loaded: &Loaded) -> Option<Natural> {
        let own = loaded.natural;
        let density = if self.density > 0.0 {
            self.density
        } else {
            1.0
        };
        Some(Natural {
            width: own.width.map(|width| width / density),
            height: own.height.map(|height| height / density),
            ratio: own.ratio,
        })
    }

    /// Returns the size of what is made of shapes as textures get it, for an
    /// element with a width and height. Nothing stands for a side that is
    /// open.
    pub fn vector_size(&self, given: (Option<f64>, Option<f64>)) -> Option<(f64, f64)> {
        let own = self.natural()?;
        let (width, height) = (given.0.or(own.width), given.1.or(own.height));
        let ratio = own.ratio.filter(|ratio| *ratio > 0.0);
        match (width, height, ratio) {
            (Some(width), Some(height), _) => Some((width, height)),
            (Some(width), None, Some(ratio)) => Some((width, width / ratio)),
            (None, Some(height), Some(ratio)) => Some((height * ratio, height)),
            _ => None,
        }
    }

    /// Returns the size in pixels of the page.
    pub fn size(&self) -> Option<(f64, f64)> {
        let loaded = self.loaded.as_ref()?;
        let density = if self.density > 0.0 {
            self.density
        } else {
            1.0
        };
        Some((
            f64::from(loaded.width) / density,
            f64::from(loaded.height) / density,
        ))
    }
}

/// Pictures of a document by their address and how they were asked for.
#[derive(Default)]
pub struct Album {
    /// Those that are there.
    loaded: RefCell<Vec<(String, Rc<Loaded>)>>,
    /// The addresses styles asked for.
    asked: RefCell<Vec<String>>,
    /// How many of those are not there yet.
    waiting: Cell<u32>,
}

unsafe impl Trace for Album {
    fn trace(&self, marker: &mut Marker) {
        for (_, loaded) in &*self.loaded.borrow() {
            loaded.trace(marker);
        }
    }
}

impl Album {
    /// Reports whether pictures that styles asked for are not there yet.
    pub fn is_waiting(&self) -> bool {
        self.waiting.get() > 0
    }

    /// Returns a picture.
    fn find(&self, key: &str) -> Option<Rc<Loaded>> {
        let list = self.loaded.borrow();
        let found = list.iter().find(|(known, _)| known == key);
        found.map(|(_, loaded)| loaded.clone())
    }

    /// Notes that a style asks for a picture. Returns whether none did before.
    fn wants(&self, key: &str) -> bool {
        let mut asked = self.asked.borrow_mut();
        let is_new = !asked.iter().any(|known| known == key);
        if is_new {
            asked.push(key.to_owned());
        }
        is_new
    }

    /// Calls a function with all pictures that are there.
    pub fn all<R>(&self, call: impl FnOnce(&mut dyn Iterator<Item = &Loaded>) -> R) -> R {
        let list = self.loaded.borrow();
        call(&mut list.iter().map(|(_, loaded)| &**loaded))
    }

    /// Adds a picture and returns it, or the one that was there if that has the
    /// same source.
    fn add(&self, key: String, loaded: Loaded) -> Rc<Loaded> {
        let known = self.find(&key).filter(|known| {
            let is_same = known.is_clean == loaded.is_clean && known.bytes == loaded.bytes;
            is_same && loaded.vector.is_none()
        });
        let loaded = known.unwrap_or_else(|| Rc::new(loaded));
        let mut list = self.loaded.borrow_mut();
        list.retain(|(known, _)| *known != key);
        list.push((key, loaded.clone()));
        loaded
    }
}

/// A picture that is offered.
#[derive(Clone, PartialEq, Debug)]
struct Offer {
    /// Its address as it was written.
    url: String,
    /// How wide it is.
    width: Option<f64>,
    /// How many of its pixels are as wide as one of the page.
    density: Option<f64>,
}

/// Reports whether a character is a space of HTML.
fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\x0c' | '\r')
}

/// Reads what is said about a picture after its address. Returns nothing if it
/// is wrong.
fn read_descriptors(url: String, words: &[String]) -> Option<Offer> {
    let mut offer = Offer {
        url,
        width: None,
        density: None,
    };
    let mut height = None;
    for word in words {
        let last = word.chars().next_back()?;
        let number = &word[..word.len() - last.len_utf8()];
        let whole = || {
            let is_plain = !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit());
            is_plain.then(|| number.parse::<f64>().ok()).flatten()
        };
        match last {
            'w' if offer.width.is_none() && offer.density.is_none() => {
                offer.width = Some(whole().filter(|width| *width > 0.0)?);
            }
            'h' if height.is_none() && offer.density.is_none() => {
                height = Some(whole().filter(|height| *height > 0.0)?);
            }
            'x' if offer.width.is_none() && offer.density.is_none() && height.is_none() => {
                let is_plain = number
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || b"+-.eE".contains(&byte));
                let is_odd = number.starts_with('+') || number.ends_with('.');
                let value = number.parse::<f64>().ok().filter(|_| is_plain && !is_odd)?;
                offer.density = Some(value).filter(|value| *value >= 0.0 && value.is_finite());
                offer.density?;
            }
            _ => return None,
        }
    }
    (height.is_none() || offer.width.is_some()).then_some(offer)
}

/// Reads the attribute `srcset`.
fn read_offers(text: &str) -> Vec<Offer> {
    let mut offers = Vec::new();
    let mut rest = text;
    loop {
        rest = rest.trim_start_matches(|c| is_space(c) || c == ',');
        if rest.is_empty() {
            return offers;
        }
        let end = rest.find(is_space).unwrap_or(rest.len());
        let (url, after) = rest.split_at(end);
        rest = after;
        let trimmed = url.trim_end_matches(',');
        let mut words: Vec<String> = Vec::new();
        if trimmed.len() == url.len() {
            let mut word = String::new();
            let mut depth = 0;
            let mut end = rest.len();
            for (at, c) in rest.char_indices() {
                match c {
                    '(' => depth = 1,
                    ')' => depth = 0,
                    ',' if depth == 0 => {
                        end = at;
                        break;
                    }
                    _ if is_space(c) && depth == 0 => {
                        if !word.is_empty() {
                            words.push(std::mem::take(&mut word));
                        }
                        continue;
                    }
                    _ => {}
                }
                word.push(c);
            }
            if !word.is_empty() {
                words.push(word);
            }
            rest = &rest[end..];
        }
        offers.extend(read_descriptors(trimmed.to_owned(), &words));
    }
}

/// Splits the attribute `sizes` at the commas that are outside of brackets,
/// strings and escapes, as CSS reads it: comments become spaces and what is
/// still open at the end is closed.
fn split_sizes(text: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut part = String::new();
    let mut open = Vec::new();
    let mut quote = None;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            part.push(c);
            part.extend(chars.next());
            continue;
        }
        if let Some(end) = quote {
            quote = quote.filter(|_| c != end);
            part.push(c);
            continue;
        }
        match c {
            '/' if chars.next_if_eq(&'*').is_some() => {
                let mut is_starred = false;
                chars.find(|&next| std::mem::replace(&mut is_starred, next == '*') && next == '/');
                part.push(' ');
                continue;
            }
            '"' | '\'' => quote = Some(c),
            '(' => open.push(')'),
            '[' => open.push(']'),
            '{' => open.push('}'),
            ')' | ']' | '}' if open.last() == Some(&c) => {
                open.pop();
            }
            ',' if open.is_empty() => {
                parts.push(std::mem::take(&mut part));
                continue;
            }
            _ => {}
        }
        part.push(c);
    }
    part.extend(quote);
    part.extend(open.into_iter().rev());
    parts.push(part);
    parts
}

/// Works out a length that depends on nothing but the device.
pub fn length(text: &str, device: &Device) -> Option<f64> {
    let value = css::parse::parse_longhand(Property::WIDTH, text)?;
    if value.word().is_some() || value.has_percent() || value.as_function().is_some() {
        return None;
    }
    let fonts = FontSizes::guess(16.0);
    let basis = Basis {
        font_size: 16.0,
        font: fonts,
        line_height: fonts.line,
        root_size: 16.0,
        root_font: fonts,
        root_line: fonts.line,
        container: (device.width, device.height),
        device,
        is_dark: false,
        is_vertical: false,
        zoom: 1.0,
    };
    let value: CssValue = css::style::compute(Property::WIDTH, &value, &basis);
    value.resolve(0.0).filter(|size| *size >= 0.0)
}

/// Reads the attribute `sizes`: how wide the picture will be.
fn read_sizes(text: &str, device: &Device) -> f64 {
    for part in split_sizes(text) {
        let part = part.trim_matches(is_space);
        if part.is_empty() {
            continue;
        }
        let mut depth = 0i32;
        let mut start = 0;
        for (at, c) in part.char_indices().rev() {
            match c {
                ')' => depth += 1,
                '(' => depth -= 1,
                _ if is_space(c) && depth == 0 => {
                    start = at + 1;
                    break;
                }
                _ => {}
            }
        }
        let (condition, size) = part.split_at(start);
        let Some(size) = length(size, device) else {
            continue;
        };
        let condition = condition.trim_matches(is_space);
        if condition.is_empty()
            || is_condition(condition) && MediaList::parse(condition).matches(device)
        {
            return size;
        }
    }
    device.width
}

/// Reports whether text has the form of a media condition: a media query that
/// names a type of media is none.
fn is_condition(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    let rest = text.strip_prefix("not ").unwrap_or(&text);
    let first = rest.trim_start_matches(is_space).split(is_space).next();
    first.is_some_and(|first| first.contains('('))
}

/// Returns whether pictures of a type can be shown.
fn is_shown_type(kind: &str) -> bool {
    let kind = kind.split(';').next().unwrap_or("").trim();
    const KNOWN: [&str; 10] = [
        "image/png",
        "image/apng",
        "image/jpeg",
        "image/gif",
        "image/webp",
        "image/avif",
        "image/bmp",
        "image/x-icon",
        "image/vnd.microsoft.icon",
        "image/svg+xml",
    ];
    KNOWN.iter().any(|known| kind.eq_ignore_ascii_case(known))
}

/// Returns the best of several pictures with its density.
fn pick(
    mut offers: Vec<Offer>,
    src: Option<String>,
    size: f64,
    ratio: f64,
) -> Option<(String, f64)> {
    let has_widths = offers.iter().any(|offer| offer.width.is_some());
    let has_one = offers
        .iter()
        .any(|offer| offer.width.is_none() && offer.density.is_none_or(|density| density == 1.0));
    if let Some(url) = src.filter(|src| !src.is_empty())
        && !has_widths
        && !has_one
    {
        offers.push(Offer {
            url,
            width: None,
            density: None,
        });
    }
    let density = |offer: &Offer| match (offer.density, offer.width) {
        (Some(density), _) => density,
        (None, Some(width)) if size > 0.0 => width / size,
        (None, Some(_)) => f64::INFINITY,
        (None, None) => 1.0,
    };
    let mut best: Option<(&Offer, f64)> = None;
    for offer in &offers {
        let own = density(offer);
        let is_better = best.is_none_or(|(_, known)| {
            if known >= ratio {
                own >= ratio && own < known
            } else {
                own > known
            }
        });
        if is_better {
            best = Some((offer, own));
        }
    }
    best.map(|(offer, density)| (offer.url.clone(), density))
}

/// A picture that was chosen for an element.
struct Choice {
    /// Its address as it was written.
    url: String,
    /// How many of its pixels are as wide as one of the page.
    density: f64,
    /// The `source` element that offered it.
    source: Option<NodeRef>,
}

/// Returns the rest of the attribute `sizes` if it begins with `auto`.
fn after_auto(sizes: &str) -> Option<&str> {
    let (first, rest) = sizes.split_once(',').unwrap_or((sizes, ""));
    let is_auto = first.trim_matches(is_space).eq_ignore_ascii_case("auto");
    is_auto.then_some(rest)
}

/// Reports whether an element is a picture inside of a drawing.
pub fn is_svg_image(node: NodeRef) -> bool {
    node.as_element()
        .is_some_and(|own| own.namespace == dom::Namespace::Svg && own.local == name::image)
}

/// Reports whether an element shows something from elsewhere that may be a
/// picture.
pub fn is_holder(node: NodeRef) -> bool {
    node.is_html(name::object) || node.is_html(name::embed)
}

/// Reports whether an address leads to a document that needs no server.
fn is_document_at_hand(url: &Url) -> bool {
    let path = url.path();
    let kind = path.split([',', ';']).next().unwrap_or_default();
    url.scheme() == "about" || url.scheme() == "data" && is_document_type(kind.trim())
}

/// Reports whether an element is in a video or a sound, which show nothing
/// that is written in them.
fn is_in_media(node: NodeRef) -> bool {
    let around = std::iter::successors(node.parent(), |at| at.parent());
    let mut media = around.filter(|at| at.is_html(name::video) || at.is_html(name::audio));
    media.next().is_some()
}

/// Reports whether an element is in an object that shows something else than
/// what is in it, or may do so once it is loaded.
fn is_in_object(node: NodeRef) -> bool {
    let shows = |own: NodeRef| {
        let has_window = crate::info::info(own).is_some_and(|info| info.window.get().is_some());
        has_window
            || with_picture(own, |shown| shown.is_pending || shown.loaded.is_some())
                .unwrap_or_default()
    };
    let around = std::iter::successors(node.parent(), |at| at.parent());
    around.filter(|at| at.is_html(name::object)).any(shows)
}

/// Returns the document of the drawing an object shows, if it does.
pub fn drawing_of(node: NodeRef) -> Option<NodeRef> {
    if !is_holder(node) {
        return None;
    }
    with_picture(node, |shown| shown.loaded.as_ref()?.vector).flatten()
}

/// Reports whether something of a type is shown as a document of its own.
fn is_document_type(kind: &str) -> bool {
    matches!(
        kind,
        "text/html" | "text/plain" | "text/xml" | "application/xml" | "application/xhtml+xml"
    )
}

/// Reports whether an element is a button with a picture.
fn is_image_button(node: NodeRef) -> bool {
    node.is_html(name::input) && crate::form::control_type(node) == "image"
}

/// Reports whether an element shows a picture that programs hear of.
pub fn is_picture(node: NodeRef) -> bool {
    node.is_html(name::img) || is_svg_image(node) || is_holder(node) || is_image_button(node)
}

/// Returns what an element of a drawing links to.
fn linked_from(node: NodeRef) -> Option<String> {
    attribute(node, name::href).or_else(|| {
        let linked = node.as_element()?;
        let linked = linked.attribute_ns(dom::Namespace::XLink, name::href);
        linked.map(|own| own.to_string())
    })
}

/// Reports whether an element is the picture of a filter.
pub fn is_filter_image(node: NodeRef) -> bool {
    node.as_element()
        .is_some_and(|own| own.namespace == dom::Namespace::Svg && own.local.as_str() == "feImage")
}

/// Returns the address an element names for its picture, as it was written.
fn source_of(node: NodeRef) -> Option<String> {
    if !is_svg_image(node) {
        return match node.is_html(name::object) {
            true => attribute(node, Atom::new("data")),
            false => attribute(node, name::src),
        };
    }
    linked_from(node)
}

/// Has a drawing that says how large it is but not what of it is shown grow and
/// shrink with the place it is shown in.
fn view_whole(root: NodeRef, natural: &Natural) {
    let [view, fit] = ["viewBox", "preserveAspectRatio"].map(Atom::new);
    let Some(element) = root.as_element().filter(|own| !own.has_attribute(view)) else {
        return;
    };
    if let (Some(width), Some(height)) = (natural.width, natural.height)
        && width > 0.0
        && height > 0.0
    {
        element.set_attribute(view, format!("0 0 {width} {height}"));
        element.set_attribute(fit, "none");
    }
}

/// Has a drawing show the part that the end of its address names: the `viewBox`
/// in `svgView(...)`, or that of a `view` element.
fn show_view(document: NodeRef, root: NodeRef, view: &str) {
    let names = ["viewBox", "preserveAspectRatio"].map(Atom::new);
    let found = url::percent_decode(view.as_bytes());
    let found = String::from_utf8_lossy(&found);
    if let Some(inner) = found.strip_prefix("svgView(") {
        for name in names {
            let start = inner.find(&format!("{name}("));
            let rest = start.map(|start| &inner[start + name.as_str().len() + 1..]);
            if let Some((value, _)) = rest.and_then(|rest| rest.split_once(')')) {
                root.as_element()
                    .inspect(|own| own.set_attribute(name, value));
            }
        }
        return;
    }
    let is_named = |node: &NodeRef| {
        let is_view = node
            .as_element()
            .is_some_and(|own| own.local.as_str() == "view");
        is_view && attribute(*node, name::id).is_some_and(|id| id == found)
    };
    if let Some(node) = document.descendants().find(is_named) {
        for name in names {
            if let Some(value) = attribute(node, name) {
                root.as_element()
                    .inspect(|own| own.set_attribute(name, value.as_str()));
            }
        }
    }
}

/// Returns the `picture` around an element.
fn picture_around(node: NodeRef) -> Option<NodeRef> {
    node.parent()
        .filter(|parent| parent.is_html(Atom::new("picture")))
}

impl Web {
    /// Returns the picture an element shows.
    fn choose_picture(&self, node: NodeRef) -> Option<Choice> {
        let device = self.device_for(self.global_for(node.owner()));
        let read = |from: NodeRef, src: Option<String>| {
            let is_set = from.is_html(name::img) || from != node;
            let offers = attribute(from, name::srcset).filter(|_| is_set);
            let offers = read_offers(&offers.unwrap_or_default());
            let sizes = attribute(from, name::sizes).unwrap_or_default();
            let size = after_auto(&sizes).and_then(|_| self.fitted_width(node));
            let size =
                size.unwrap_or_else(|| read_sizes(after_auto(&sizes).unwrap_or(&sizes), &device));
            let (url, density) = pick(offers, src, size, device.ratio)?;
            Some(Choice {
                url,
                density,
                source: (from != node).then_some(from),
            })
        };
        if let Some(parent) = picture_around(node) {
            let before = parent.children().take_while(|child| *child != node);
            for source in before.filter(|child| child.is_html(name::source)) {
                if attribute(source, name::srcset).is_none() {
                    continue;
                }
                let media = attribute(source, name::media).unwrap_or_default();
                if !MediaList::parse(&media).matches(&device) {
                    continue;
                }
                let kind = attribute(source, name::type_).unwrap_or_default();
                if !kind.is_empty() && !is_shown_type(&kind) {
                    continue;
                }
                if let Some(found) = read(source, None) {
                    return Some(found);
                }
            }
        }
        read(node, source_of(node))
    }

    /// Returns how wide a lazy image is laid out, and has it chosen anew once
    /// that changes.
    fn fitted_width(&self, node: NodeRef) -> Option<f64> {
        if !node.is_html(name::img) || !self.is_lazy(node) {
            return None;
        }
        self.follow_fit(node);
        let (_, view) = self.view_of(node.owner())?;
        let spot = view.spot(view.first_spot(node)?);
        Some(spot.fragment.content_box().size.width.to_f64()).filter(|width| *width > 0.0)
    }

    /// Chooses the picture of an element anew, as what it is shown on or its size
    /// changed. What it shows stays until another one is there.
    pub fn choose_again(&self, node: NodeRef) {
        let known = with_picture(node, |shown| {
            let is_idle = !shown.is_pending && shown.loaded.is_some();
            is_idle.then(|| (shown.url.clone(), shown.density))
        });
        let Some((url, density)) = known.flatten() else {
            return;
        };
        let Some(choice) = self.choose_picture(node) else {
            return;
        };
        let found = self.resolve_url(node.owner(), &choice.url);
        if found.is_none_or(|found| found.to_string() != url) {
            let own = self.info(node);
            own.ticket.set(own.ticket.get() + 1);
            self.load_picture(node, own.ticket.get());
        } else if choice.density != density {
            self.with_shown(node, |shown| shown.density = choice.density);
            self.picture_changed(node);
        }
    }

    /// Loads the picture of an element that was not displayed, or chooses that of
    /// an image anew.
    pub fn look_again(&self, node: NodeRef) {
        if !is_holder(node) {
            self.choose_again(node);
        } else if with_picture(node, |shown| shown.url.is_empty()).unwrap_or(true) {
            self.update_picture(node);
        }
    }

    /// Chooses the pictures of a document anew that depend on what it is shown
    /// on, in a task.
    pub fn choose_all_again(&self, document: NodeRef) {
        self.queue_task(vec![document.erase()], |web, held| {
            let document: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            let nodes = crate::node::with_shadows(document).filter(|node| {
                let has_offers = attribute(*node, name::srcset).is_some();
                let has_choice =
                    node.is_html(name::img) && (has_offers || picture_around(*node).is_some());
                has_choice || is_holder(*node)
            });
            for node in web.hold(nodes.collect()).iter() {
                web.look_again(*node);
            }
        });
    }

    /// Changes what is known about the picture of an element.
    fn with_shown<R>(&self, node: NodeRef, change: impl FnOnce(&mut Shown) -> R) -> R {
        let own = self.info(node);
        let mut shown = own.picture.borrow_mut();
        change(shown.get_or_insert_default())
    }

    /// Lets the document go on that waits for the picture of an element, which can
    /// be another one than the element is in by now.
    fn release_picture(&self, node: NodeRef) {
        if let Some(document) = self.with_shown(node, |shown| shown.holds.take()) {
            self.release_load(document);
        }
    }

    /// Makes the document of an element wait for its picture, and no other one.
    fn hold_picture(&self, node: NodeRef) {
        let document = node.owner();
        if self.with_shown(node, |shown| shown.holds == Some(document)) {
            return;
        }
        self.hold_load(document);
        self.release_picture(node);
        self.with_shown(node, |shown| shown.holds = Some(document));
    }

    /// Chooses the picture of an element anew and loads it.
    pub fn update_picture(&self, node: NodeRef) {
        let document = node.owner();
        let Some(global) = self.global_for(document) else {
            return;
        };
        let kind = attribute(node, name::type_).unwrap_or_default();
        let essence = kind.split(';').next().unwrap_or_default().trim();
        let is_other = !kind.is_empty()
            && !is_shown_type(&kind)
            && !is_document_type(&essence.to_ascii_lowercase());
        if is_holder(node) && (is_other || !crate::node::is_connected(node) || is_in_media(node)) {
            return;
        }
        if is_holder(node) && is_in_object(node) {
            return;
        }
        if is_holder(node) && !self.is_rendered(node) {
            return self.follow_look(node);
        }
        let own = self.info(node);
        let ticket = own.ticket.get() + 1;
        own.ticket.set(ticket);
        self.settle_waits(node, false);
        let src = source_of(node).unwrap_or_default();
        let has_offers = attribute(node, name::srcset).is_some() || picture_around(node).is_some();
        if !src.is_empty()
            && !has_offers
            && let Some(url) = self.resolve_url(document, &src)
        {
            let info = crate::document::info(document).expect("it has a window");
            let found = info.album.find(&self.picture_key(node, &url.to_string()));
            if let Some(loaded) = found {
                self.with_shown(node, |shown| {
                    shown.loaded = Some(loaded);
                    shown.progress = Progress::Complete;
                    shown.url = url.to_string();
                    shown.density = 1.0;
                    shown.source = None;
                    shown.is_pending = false;
                });
                self.picture_changed(node);
                self.move_again(node);
                self.settle_waits(node, true);
                self.tell_picture(node, "load");
                return;
            }
        }
        if src.is_empty() && !has_offers {
            self.with_shown(node, |shown| {
                shown.loaded = None;
                shown.progress = Progress::Missing;
                shown.url.clear();
            });
        }
        let is_lazy = self.is_lazy(node);
        self.with_shown(node, |shown| shown.is_pending = true);
        if is_lazy {
            self.release_picture(node);
            let base = self.base_url(document);
            self.with_shown(node, |shown| shown.base = Some(base));
            self.defer_lazy(node);
            return;
        }
        self.hold_picture(node);
        self.forget_lazy(node);
        self.with_shown(node, |shown| shown.base = None);
        let realm = self.realm_of_window(global);
        self.in_realm(realm, || {
            self.queue_microtask(
                |vm, args| {
                    let web = Web::of(vm);
                    let node = web.as_node(args.capture(0)).expect("it is an element");
                    let ticket = args.capture(1).as_number().unwrap_or(0.0) as u32;
                    if web.info(node).ticket.get() != ticket {
                        return Ok(Value::UNDEFINED);
                    }
                    if web.is_lazy(node) {
                        web.defer_picture(node);
                    } else {
                        web.load_picture(node, ticket);
                    }
                    Ok(Value::UNDEFINED)
                },
                vec![self.wrap(node), ticket.into()],
            );
        });
    }

    /// Makes a picture wait for the view whose element was made lazy before
    /// its load started, so that its document no longer waits for it.
    fn defer_picture(&self, node: NodeRef) {
        let base = self.base_url(node.owner());
        self.with_shown(node, |shown| shown.base = Some(base));
        self.release_picture(node);
        self.defer_lazy(node);
    }

    /// Loads the picture of an element that waited for the view.
    pub fn resume_picture(&self, node: NodeRef) {
        let ticket = self.info(node).ticket.get();
        self.load_picture(node, ticket);
    }

    /// Returns what pictures an element asks for are kept under.
    fn picture_key(&self, node: NodeRef, url: &str) -> String {
        match attribute(node, name::crossorigin) {
            None => url.to_owned(),
            Some(mode) if mode.eq_ignore_ascii_case("use-credentials") => format!("2 {url}"),
            Some(_) => format!("1 {url}"),
        }
    }

    /// Notes that an element shows no picture and says so.
    fn fail_picture(&self, node: NodeRef, progress: Progress, url: String, tells: bool) {
        self.with_shown(node, |shown| {
            shown.loaded = None;
            shown.progress = progress;
            shown.url = url;
            shown.is_pending = false;
        });
        self.picture_changed(node);
        if is_holder(node) {
            let inner: Vec<NodeRef> = node.descendants().filter(|it| is_holder(*it)).collect();
            inner.into_iter().for_each(|it| self.update_picture(it));
        }
        self.settle_waits(node, false);
        if tells {
            self.tell_picture(node, "error");
        } else {
            self.release_picture(node);
        }
    }

    /// Fires an event at an element in a task and lets its document go on.
    fn tell_picture(&self, node: NodeRef, kind: &'static str) {
        let held: Vec<AnyGc> = vec![node.erase()];
        self.queue_task(held, move |web, held| {
            let node: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            event::fire_at(web, node, kind, 0);
            web.release_picture(node);
        });
    }

    /// Loads the picture of an element.
    fn load_picture(&self, node: NodeRef, ticket: u32) {
        let document = node.owner();
        let Some(Choice {
            url: text,
            density,
            source,
        }) = self.choose_picture(node)
        else {
            let has_any = source_of(node).is_some()
                || attribute(node, name::srcset).is_some()
                || picture_around(node).is_some();
            let tells = has_any && !is_holder(node);
            return self.fail_picture(node, Progress::Missing, String::new(), tells);
        };
        let base = self.with_shown(node, |shown| shown.base.take());
        let found = match base {
            Some(base) => {
                let encoding = self.encoding_in(document);
                url::Url::parse_encoded(&text, Some(&base), encoding)
            }
            None => self.resolve_url(document, &text),
        };
        let Some(url) = found else {
            return self.fail_picture(node, Progress::Broken, text, true);
        };
        if is_holder(node) && url.scheme() == "javascript" {
            let tells = node.is_html(name::object);
            return self.fail_picture(node, Progress::Broken, text, tells);
        }
        if is_holder(node) && is_document_at_hand(&url) {
            self.with_shown(node, |shown| {
                shown.loaded = None;
                shown.is_pending = false;
            });
            self.release_picture(node);
            return self.load_frame(node);
        }
        let (destination, maker) = match () {
            () if node.is_html(name::object) => ("object", "object"),
            () if node.is_html(name::embed) => ("embed", "embed"),
            () if is_svg_image(node) => ("image", "image"),
            () => ("image", "img"),
        };
        let shared = attribute(node, name::crossorigin);
        let mut request = self
            .request(document, url.clone(), destination)
            .made_by(maker)
            .shared_with(shared.as_deref());
        let policy = attribute(node, name::referrerpolicy).unwrap_or_default();
        let policy = policy.to_ascii_lowercase();
        if is_policy(&policy) {
            request.policy = policy;
        }
        self.guard(&mut request, document, Some(node));
        let key = self.picture_key(node, &url.to_string());
        self.with_shown(node, |shown| {
            if shown.progress != Progress::Complete {
                shown.url = url.to_string();
            }
        });
        let held = vec![
            node.erase(),
            document.erase(),
            source.unwrap_or(node).erase(),
        ];
        let has_source = source.is_some();
        self.fetch(request, held, move |web, held, outcome| {
            let node: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            let document: NodeRef = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
            let source: NodeRef = unsafe { Gc::from_ptr(held[2].as_ptr().cast()) };
            let is_there = outcome.as_ref().is_ok_and(|response| response.is_ok());
            let is_document = is_holder(node)
                && outcome.as_ref().is_ok_and(|response| {
                    let kind = response.mime().map(|mime| mime.essence);
                    response.is_ok() && kind.is_some_and(|kind| is_document_type(&kind))
                });
            let loaded = web.read_picture(outcome);
            let loaded = loaded.filter(|_| is_there || !is_holder(node));
            if let Some(vector) = loaded.as_ref().and_then(|own| own.vector)
                && is_holder(node)
                && let Some(info) = crate::document::info(vector)
            {
                *info.url.borrow_mut() = url.clone();
            }
            let loaded = loaded.map(|own| match crate::document::info(document) {
                Some(info) => info.album.add(key, own),
                None => Rc::new(own),
            });
            if web.info(node).ticket.get() != ticket {
                return;
            }
            if is_document {
                web.with_shown(node, |shown| {
                    shown.loaded = None;
                    shown.is_pending = false;
                });
                web.picture_changed(node);
                web.release_picture(node);
                return web.load_frame(node);
            }
            if is_holder(node) {
                web.unload_frame(node);
            }
            let Some(loaded) = loaded else {
                let tells = !is_holder(node) || node.is_html(name::object) && !is_there;
                return web.fail_picture(node, Progress::Broken, url.to_string(), tells);
            };
            web.with_shown(node, |shown| {
                shown.loaded = Some(loaded);
                shown.progress = Progress::Complete;
                shown.url = url.to_string();
                shown.density = density;
                shown.source = has_source.then_some(source);
                shown.is_pending = false;
            });
            web.picture_changed(node);
            web.move_again(node);
            web.settle_waits(node, true);
            event::fire_at(web, node, "load", 0);
            web.release_picture(node);
        });
    }

    /// Starts to load the picture an `feImage` element shows, so that it is
    /// there when the filter is painted and the document's load waits for it.
    /// Other elements and links to elements of the page are left alone.
    pub fn load_filter_picture(&self, node: NodeRef) {
        if !is_filter_image(node) {
            return;
        }
        let Some(link) = linked_from(node).filter(|link| !link.trim().starts_with('#')) else {
            return;
        };
        let document = node.owner();
        if let Some(url) = self.resolve_url(document, link.trim()) {
            self.style_picture(document, &url.to_string(), None);
        }
    }

    /// Returns the picture at an address a style names, or an element of a kind.
    /// It is asked for if that did not happen yet, and the document is shown
    /// anew once it is there.
    pub fn style_picture(
        &self,
        document: NodeRef,
        address: &str,
        maker: Option<&'static str>,
    ) -> Option<Rc<Loaded>> {
        let info = crate::document::info(document)?;
        if let Some(found) = info.album.find(address) {
            return Some(found);
        }
        if !info.album.wants(address) {
            return None;
        }
        let (name, asks) = css::asks::Asks::of(address);
        let url = Url::parse(name, None)?;
        let is_picture = info.global.get().is_none() && info.url.borrow().scheme() == "about";
        if is_picture && url.scheme() != "data" {
            return None;
        }
        self.hold_load(document);
        info.album.waiting.set(info.album.waiting.get() + 1);
        let key = address.to_owned();
        let sheet = self.sheet_naming(document, name);
        let mut request = self.request(document, url, "image").asking(&asks);
        request.initiator = maker.unwrap_or_else(|| match &sheet {
            Some(sheet) => sheet.maker(),
            None if self.is_behind_body(document, name) => "body",
            None => "css",
        });
        request.sheet = sheet.map(|sheet| sheet.source.borrow().base.clone());
        self.refer_to_sheet(&mut request, document);
        self.guard(&mut request, document, None);
        self.fetch(
            request,
            vec![document.erase()],
            move |web, held, outcome| {
                let document: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
                let is_intact = outcome
                    .as_ref()
                    .is_ok_and(|response| crate::integrity::fits(&asks, response));
                let loaded = if is_intact {
                    web.read_picture(outcome)
                } else {
                    None
                };
                if let Some(info) = crate::document::info(document) {
                    info.album.waiting.set(info.album.waiting.get() - 1);
                    if let Some(loaded) = loaded {
                        let loaded = info.album.add(key, loaded);
                        web.let_move(&loaded);
                        document.touch_shown();
                    }
                }
                web.release_load(document);
            },
        );
        None
    }

    /// Reports whether the `background` attribute of the body names a picture.
    fn is_behind_body(&self, document: NodeRef, address: &str) -> bool {
        let body = crate::document::body_of(document);
        let named = body.and_then(|body| attribute(body, name::background));
        let url = named.and_then(|named| self.resolve_url(document, &named));
        url.is_some_and(|url| url.to_string() == address)
    }

    /// Notes that an element has to be drawn anew.
    fn picture_changed(&self, node: NodeRef) {
        node.touch_shown();
    }

    /// Lets the picture an element got begin anew, together with all others
    /// that show the same, unless the element is not in a page.
    fn move_again(&self, node: NodeRef) {
        self.queue_task(vec![node.erase()], |web, held| {
            let node: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            let loaded = with_picture(node, |shown| shown.loaded.clone()).flatten();
            if let Some(loaded) = loaded
                && (loaded.begun.get().is_none() || crate::node::is_connected(node))
            {
                web.let_move(&loaded);
            }
        });
    }

    /// Reads a picture that was loaded.
    pub fn read_picture(&self, outcome: Outcome) -> Option<Loaded> {
        let response = outcome.ok()?;
        if self.holds_back(&response, None) {
            return None;
        }
        let is_clean = response.tainting != Tainting::Opaque;
        let kind = response.mime().map(|mime| mime.essence);
        if kind.as_deref() == Some("image/svg+xml") {
            return self.read_vector(&response.body, &response.url, is_clean);
        }
        self.heap.add_external(response.body.len());
        Loaded::new(response.body, is_clean)
    }

    /// Reads a picture made of shapes. The end of its address may say
    /// what of it is shown.
    fn read_vector(&self, source: &[u8], url: &Url, is_clean: bool) -> Option<Loaded> {
        let text = String::from_utf8_lossy(source);
        let document = crate::xml::parse_quietly(self, &text)?;
        let mut elements = document.children();
        let root = elements.find(|node| node.as_element().is_some())?;
        let element = root.as_element()?;
        if element.namespace != dom::Namespace::Svg || element.local.as_str() != "svg" {
            return None;
        }
        self.style_quietly(document);
        self.find_target(document, url);
        if let Some(view) = url.fragment() {
            show_view(document, root, view);
        }
        let natural = drawing_size(root);
        view_whole(root, &natural);
        let (width, height) = match (natural.width, natural.height, natural.ratio) {
            (Some(width), Some(height), _) => (width, height),
            (Some(width), None, Some(ratio)) => (width, width / ratio),
            (None, Some(height), Some(ratio)) => (height * ratio, height),
            (None, None, Some(ratio)) if ratio < 2.0 => (150.0 * ratio, 150.0),
            (None, None, Some(ratio)) => (300.0, 300.0 / ratio),
            (width, height, None) => (width.unwrap_or(300.0), height.unwrap_or(150.0)),
        };
        Some(Loaded {
            width: width.round() as u32,
            height: height.round() as u32,
            natural,
            is_clean,
            vector: Some(document),
            bytes: Rc::default(),
            turn: 1,
            is_plain: false,
            plain: OnceCell::new(),
            surface: RefCell::default(),
            is_broken: Cell::new(false),
            play: None,
            begun: Cell::new(None),
        })
    }

    /// Writes the markup of the document that shows only a picture, which was
    /// served, and keeps the picture for it.
    pub fn picture_page(&self, document: NodeRef, body: Vec<u8>, is_framed: bool) -> String {
        let info = crate::document::info(document).expect("the document has data");
        let url = info.url.borrow().clone();
        let name = url.path().rsplit('/').next().unwrap_or("").to_owned();
        let title = url::percent_decode(name.as_bytes());
        let mut title = String::from_utf8_lossy(&title).into_owned();
        let mut image = "display: block;-webkit-user-select: none;".to_owned();
        let mut page = "margin: 0px; height: 100%;".to_owned();
        let mut sides = String::new();
        if !is_framed {
            image.push_str("margin: auto;background-color: hsl(0, 0%, 90%);");
            page.push_str(" background-color: rgb(14, 14, 14);");
        }
        if let Some(loaded) = Loaded::new(body, true) {
            let (width, height) = (f64::from(loaded.width), f64::from(loaded.height));
            title = format!("{title} ({width}×{height})");
            let device = self.device_for(info.global.get());
            let scale = (device.width / width).min(device.height / height);
            if scale < 1.0 && !is_framed {
                let (width, height) = ((width * scale).floor(), (height * scale).floor());
                sides = format!(" width=\"{width}\" height=\"{height}\"");
                image.push_str("cursor: zoom-in;");
            }
            info.album.add(url.to_string(), loaded);
        }
        let mut shown = String::new();
        html::escape_text(&mut shown, &title);
        let mut address = String::new();
        html::escape_attribute(&mut address, &url.to_string());
        format!(
            "<html style=\"height: 100%;\"><head><meta name=\"viewport\" \
             content=\"width=device-width, minimum-scale=0.1\"><title>{shown}</title></head>\
             <body style=\"{page}\"><img style=\"{image}\" src=\"{address}\"{sides}></body></html>"
        )
    }

    /// Answers the promises that wait for the picture of an element.
    fn settle_waits(&self, node: NodeRef, is_there: bool) {
        let waits = self.with_shown(node, |shown| std::mem::take(&mut shown.waits));
        for promise in waits {
            self.settle_wait(node, promise, is_there);
        }
    }

    /// Keeps or refuses, in a task, a promise that waited for the picture of
    /// an element. It is refused too if the document is not shown anymore.
    fn settle_wait(&self, node: NodeRef, promise: Obj, is_there: bool) {
        let held: Vec<AnyGc> = vec![node.erase(), promise.erase()];
        self.queue_task(held, move |web, held| {
            let node: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            let promise: Obj = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
            web.in_realm(web.realm_for(node), || {
                if is_there && web.is_shown_document(node.owner()) {
                    web.resolve_promise(promise, Value::UNDEFINED);
                } else {
                    web.reject_promise(promise, web.broken_picture());
                }
            });
        });
    }

    /// Reports whether a document is the one its window shows.
    fn is_shown_document(&self, document: NodeRef) -> bool {
        self.global_for(document)
            .is_some_and(|global| !self.is_gone(global))
    }

    /// Does what `decode()` does once the program that called it is over. A
    /// promise is refused at once if nothing can come anymore, and waits for
    /// the picture otherwise. The `ticket` is that of the picture at the call:
    /// another one asked for since then refuses the promise.
    fn await_picture(&self, node: NodeRef, promise: Obj, ticket: u32) {
        let (is_pending, is_there, is_broken) = with_picture(node, |shown| {
            (
                shown.is_pending,
                shown.progress == Progress::Complete,
                shown.progress == Progress::Broken,
            )
        })
        .unwrap_or_default();
        let is_changed = self.info(node).ticket.get() != ticket;
        if !self.is_shown_document(node.owner()) || is_broken && !is_pending && !is_changed {
            self.reject_promise(promise, self.broken_picture());
        } else if is_changed && (is_pending || !is_there) {
            self.settle_wait(node, promise, false);
        } else if is_pending {
            self.with_shown(node, |shown| shown.waits.push(promise));
        } else {
            self.settle_wait(node, promise, is_there);
        }
    }

    /// Returns the error about a picture that cannot be shown.
    fn broken_picture(&self) -> Value {
        let _ = self.fail_dom("EncodingError", "The source image cannot be decoded.");
        self.take_exception()
    }

    /// Follows markup that was turned into nodes: loads its pictures.
    pub fn load_pictures_in(&self, top: NodeRef) {
        if self.global_for(top.owner()).is_none() {
            return;
        }
        let pictures = top.descendants().filter(|node| is_picture(*node));
        for node in self.hold(pictures.collect()).iter() {
            self.update_picture(*node);
        }
    }

    /// Follows an element that came into or left a `picture`, or changed there.
    pub fn picture_moved(&self, node: NodeRef, parent: Option<NodeRef>) {
        if is_picture(node) {
            self.update_picture(node);
        } else if node.is_html(name::source)
            && let Some(parent) = parent.filter(|parent| parent.is_html(Atom::new("picture")))
        {
            let is_inside = node.parent() == Some(parent);
            let after = parent
                .children()
                .skip_while(|child| is_inside && *child != node);
            let images = after.filter(|child| child.is_html(name::img));
            for image in self.hold(images.collect()).iter() {
                self.update_picture(*image);
            }
        }
    }
}

/// Calls a function with the picture of an element, if one was asked for.
pub fn with_picture<R>(node: NodeRef, read: impl FnOnce(&Shown) -> R) -> Option<R> {
    let info = crate::info::info(node)?;
    let shown = info.picture.borrow();
    shown.as_deref().map(read)
}

/// Returns a side of an element as programs see it.
fn side(web: &Web, this: Obj, local: Atom, pick: fn((f64, f64)) -> f64) -> Result {
    let node = web.node(this);
    let own = attribute(node, local).and_then(|value| parse_integer(&value));
    if let Some(own) = own.filter(|own| (0..=i64::from(i32::MAX)).contains(own)) {
        return Ok((own as u32).into());
    }
    natural(web, this, pick)
}

/// Returns a side of a button with a picture: as it is drawn, or for one that
/// is not drawn from its attribute or the picture. The position says which of
/// the sides of a client rectangle it is.
pub(crate) fn button_side(web: &Web, this: Obj, local: Atom, position: usize) -> Result {
    let node = web.node(this);
    let view = web.view_of(node.owner());
    if view.is_some_and(|(_, view)| view.first_spot(node).is_some()) {
        return Ok((crate::boxes::client_rect(web, this)[position] as u32).into());
    }
    let pick: fn((f64, f64)) -> f64 = match position {
        2 => |size| size.0,
        _ => |size| size.1,
    };
    side(web, this, local, pick)
}

/// Returns a side of the picture itself.
fn natural(web: &Web, this: Obj, pick: fn((f64, f64)) -> f64) -> Result {
    let size = with_picture(web.node(this), Shown::size).flatten();
    Ok((size.map_or(0.0, pick).round() as u32).into())
}

/// Reports whether nothing about the picture of an element is open.
pub fn is_complete(node: NodeRef) -> bool {
    let src = attribute(node, name::src);
    let has_offers = attribute(node, name::srcset).is_some();
    if !has_offers && src.is_none_or(|src| src.is_empty()) {
        return true;
    }
    with_picture(node, |shown| {
        !shown.is_pending && shown.progress != Progress::Missing
    })
    .unwrap_or(false)
}

/// Returns a promise that waits for the picture.
fn decode(web: &Web, this: Obj, _: &[Value]) -> Result {
    let node = web.node(this);
    let promise = web.new_promise();
    let ticket = web.info(node).ticket.get();
    web.queue_microtask(
        |vm, args| {
            let web = Web::of(vm);
            let node = web.as_node(args.capture(0)).expect("it is an element");
            let promise = args.capture(1).as_object().expect("it is a promise");
            web.await_picture(
                node,
                promise,
                args.capture(2).as_number().unwrap_or(0.0) as u32,
            );
            Ok(Value::UNDEFINED)
        },
        vec![this.into(), promise.into(), ticket.into()],
    );
    Ok(promise.into())
}

/// The members.
pub const CLASSES: &[Class] = &[(
    "HTMLImageElement",
    &[
        call("width", |web, this, _| {
            side(web, this, name::width, |size| size.0)
        }),
        call("height", |web, this, _| {
            side(web, this, name::height, |size| size.1)
        }),
        call("naturalWidth", |web, this, _| {
            natural(web, this, |size| size.0)
        }),
        call("naturalHeight", |web, this, _| {
            natural(web, this, |size| size.1)
        }),
        call("complete", |web, this, _| {
            Ok(is_complete(web.node(this)).into())
        }),
        call("currentSrc", |web, this, _| {
            let url = with_picture(web.node(this), |shown| shown.url.clone());
            Ok(web.text(&url.unwrap_or_default()))
        }),
        call("decode", decode),
    ],
)];
