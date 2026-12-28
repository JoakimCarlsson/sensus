//! Pictures of elements: which one is shown, loading it and what programs see
//! of it.

use crate::bind::{Class, call};
use crate::event;
use crate::fetching::{Outcome, Tainting, is_policy};
use crate::form::attribute;
use crate::reflect::parse_integer;
use crate::scene::drawing_size;
use crate::web::Web;
use css::media::{Device, MediaList};
use css::style::{Basis, FontSizes};
use css::{Property, Value as CssValue};
use dom::{Atom, NodeRef, Tree, name};
use gc::{AnyGc, Gc, Marker, Trace};
use image::{Deep, Space};
use js::object::Obj;
use js::value::{Result, Value};
use layout::tree::Natural;
use paint::Surface;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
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
    bytes: Vec<u8>,
    /// Its first frame, once somebody needed it, maybe smaller than it is.
    surface: RefCell<Option<Arc<Surface>>>,
    /// Whether its pixels cannot be read.
    is_broken: Cell<bool>,
}

/// What a document made of shapes looked like last.
pub struct Drawing {
    /// The version of the document.
    version: u64,
    /// Its size in pixels of the page, as bits.
    size: (u64, u64),
    /// How many pixels it was drawn onto.
    pixels: (u32, u32),
    /// The pixels.
    surface: Arc<Surface>,
}

/// Returns a drawing that was made before, or makes it. A document keeps as
/// many as a page usually shows of it at once.
pub fn drawn(
    document: NodeRef,
    size: (f64, f64),
    pixels: (u32, u32),
    make: impl FnOnce() -> Surface,
) -> Arc<Surface> {
    let Some(info) = crate::document::info(document) else {
        return Arc::new(make());
    };
    let version = crate::document::document_of(document).version.get();
    let size = (size.0.to_bits(), size.1.to_bits());
    let is_known = |own: &&Drawing| (own.version, own.size, own.pixels) == (version, size, pixels);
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
        let (width, height) = image::measure(&bytes).ok()?;
        Some(Loaded {
            width,
            height,
            natural: Natural::sized(width.into(), height.into()),
            is_clean,
            vector: None,
            bytes,
            surface: RefCell::default(),
            is_broken: Cell::new(false),
        })
    }

    /// Reads the pixels as they are in the file, without alpha in the colors.
    pub fn bitmap(&self) -> Option<image::Bitmap> {
        let mut picture = image::read_small(&self.bytes, 0).ok()?;
        picture.turn();
        Some(picture.into_first())
    }

    /// Reads the pixels with all their bits, if there are more than 8 and Chrome
    /// keeps them too. They are not kept here.
    pub fn deep(&self, space: Space) -> Option<Deep> {
        image::read_deep(&self.bytes, space)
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
        picture.turn();
        let made = Arc::new(Surface::from_bitmap(picture.into_first()));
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
    /// Whether another one is being chosen or loaded.
    pub is_pending: bool,
    /// Whether the document waits for it.
    holds: bool,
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
    }
}

impl Shown {
    /// Returns the size it has by itself in pixels of the page.
    pub fn natural(&self) -> Option<Natural> {
        let own = self.loaded.as_ref()?.natural;
        let density = if self.density > 0.0 {
            self.density
        } else {
            1.0
        };
        Some(Natural {
            width: own.width.map(|width| width / density),
            height: own.height.map(|height| height / density),
            ratio: own.ratio,
            instead: None,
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

    /// Adds a picture.
    fn add(&self, key: String, loaded: Rc<Loaded>) {
        let mut list = self.loaded.borrow_mut();
        list.retain(|(known, _)| *known != key);
        list.push((key, loaded));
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

/// Splits text at commas that are not inside of brackets.
fn split_commas(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut depth, mut start) = (0i32, 0);
    for (at, c) in text.char_indices() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(&text[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    parts.push(&text[start..]);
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
    for part in split_commas(text) {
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
        if condition.is_empty() || MediaList::parse(condition).matches(device) {
            return size;
        }
    }
    device.width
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

/// Reports whether an element is a picture inside of a drawing.
pub fn is_svg_image(node: NodeRef) -> bool {
    node.as_element()
        .is_some_and(|own| own.namespace == dom::Namespace::Svg && own.local == name::image)
}

/// Reports whether an element shows a picture that programs hear of.
pub fn is_picture(node: NodeRef) -> bool {
    node.is_html(name::img) || is_svg_image(node)
}

/// Returns the address an element names for its picture, as it was written.
fn source_of(node: NodeRef) -> Option<String> {
    if !is_svg_image(node) {
        return attribute(node, name::src);
    }
    attribute(node, name::href).or_else(|| {
        let linked = node.as_element()?;
        let linked = linked.attribute_ns(dom::Namespace::XLink, name::href);
        linked.map(|own| own.to_string())
    })
}

/// Returns the `picture` around an element.
fn picture_around(node: NodeRef) -> Option<NodeRef> {
    node.parent()
        .filter(|parent| parent.is_html(Atom::new("picture")))
}

impl Web {
    /// Returns the address of the picture an element shows and its density.
    fn choose_picture(&self, node: NodeRef) -> Option<(String, f64)> {
        let device = self.device_for(self.global_for(node.owner()));
        let read = |from: NodeRef, src: Option<String>| {
            let offers = read_offers(&attribute(from, name::srcset).unwrap_or_default());
            let sizes = attribute(from, name::sizes).unwrap_or_default();
            pick(offers, src, read_sizes(&sizes, &device), device.ratio)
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

    /// Changes what is known about the picture of an element.
    fn with_shown<R>(&self, node: NodeRef, change: impl FnOnce(&mut Shown) -> R) -> R {
        let own = self.info(node);
        let mut shown = own.picture.borrow_mut();
        change(shown.get_or_insert_default())
    }

    /// Lets the document go on that waits for the picture of an element.
    fn release_picture(&self, node: NodeRef, document: NodeRef) {
        if self.with_shown(node, |shown| std::mem::take(&mut shown.holds)) {
            self.release_load(document);
        }
    }

    /// Chooses the picture of an element anew and loads it.
    pub fn update_picture(&self, node: NodeRef) {
        let document = node.owner();
        let Some(global) = self.global_for(document) else {
            return;
        };
        let own = self.info(node);
        let ticket = own.ticket.get() + 1;
        own.ticket.set(ticket);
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
                    shown.is_pending = false;
                });
                self.picture_changed(node);
                self.settle_waits(node, true);
                self.tell_picture(node, document, "load");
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
        let is_new = self.with_shown(node, |shown| {
            shown.is_pending = true;
            !std::mem::replace(&mut shown.holds, !is_lazy) && !is_lazy
        });
        if is_new {
            self.hold_load(document);
        }
        if is_lazy {
            let base = self.base_url(document);
            self.with_shown(node, |shown| shown.base = Some(base));
            self.defer_lazy(node);
            return;
        }
        self.forget_lazy(node);
        self.with_shown(node, |shown| shown.base = None);
        let realm = self.realm_of_window(global);
        self.in_realm(realm, || {
            self.queue_microtask(
                |vm, args| {
                    let web = Web::of(vm);
                    let node = web.as_node(args.capture(0)).expect("it is an element");
                    let ticket = args.capture(1).as_number().unwrap_or(0.0) as u32;
                    if web.info(node).ticket.get() == ticket {
                        web.load_picture(node, ticket);
                    }
                    Ok(Value::UNDEFINED)
                },
                vec![self.wrap(node), ticket.into()],
            );
        });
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
        self.settle_waits(node, false);
        if tells {
            self.tell_picture(node, node.owner(), "error");
        } else {
            self.release_picture(node, node.owner());
        }
    }

    /// Fires an event at an element in a task and lets its document go on.
    fn tell_picture(&self, node: NodeRef, document: NodeRef, kind: &'static str) {
        let held: Vec<AnyGc> = vec![node.erase(), document.erase()];
        self.queue_task(held, move |web, held| {
            let node: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            let document: NodeRef = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
            event::fire_at(web, node, kind, 0);
            web.release_picture(node, document);
        });
    }

    /// Loads the picture of an element.
    fn load_picture(&self, node: NodeRef, ticket: u32) {
        let document = node.owner();
        let Some((text, density)) = self.choose_picture(node) else {
            let has_any = source_of(node).is_some()
                || attribute(node, name::srcset).is_some()
                || picture_around(node).is_some();
            return self.fail_picture(node, Progress::Missing, String::new(), has_any);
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
        let shared = attribute(node, name::crossorigin);
        let mut request = self
            .request(document, url.clone(), "image")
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
        let held = vec![node.erase(), document.erase()];
        self.fetch(request, held, move |web, held, outcome| {
            let node: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            let document: NodeRef = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
            let loaded = web.read_picture(outcome).map(Rc::new);
            if let (Some(loaded), Some(info)) = (&loaded, crate::document::info(document)) {
                info.album.add(key, loaded.clone());
            }
            if web.info(node).ticket.get() != ticket {
                return;
            }
            let Some(loaded) = loaded else {
                return web.fail_picture(node, Progress::Broken, url.to_string(), true);
            };
            web.with_shown(node, |shown| {
                shown.loaded = Some(loaded);
                shown.progress = Progress::Complete;
                shown.url = url.to_string();
                shown.density = density;
                shown.is_pending = false;
            });
            web.picture_changed(node);
            web.settle_waits(node, true);
            event::fire_at(web, node, "load", 0);
            web.release_picture(node, document);
        });
    }

    /// Returns the picture at an address a style names. It is asked for if that
    /// did not happen yet, and the document is shown anew once it is there.
    pub fn style_picture(&self, document: NodeRef, address: &str) -> Option<Rc<Loaded>> {
        let info = crate::document::info(document)?;
        if let Some(found) = info.album.find(address) {
            return Some(found);
        }
        if !info.album.wants(address) {
            return None;
        }
        let url = Url::parse(address, None)?;
        self.hold_load(document);
        info.album.waiting.set(info.album.waiting.get() + 1);
        let key = address.to_owned();
        let mut request = self.request(document, url, "image");
        request.sheet = self.sheet_naming(document, address);
        self.guard(&mut request, document, None);
        self.fetch(
            request,
            vec![document.erase()],
            move |web, held, outcome| {
                let document: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
                let loaded = web.read_picture(outcome).map(Rc::new);
                if let Some(info) = crate::document::info(document) {
                    info.album.waiting.set(info.album.waiting.get() - 1);
                    if let Some(loaded) = loaded {
                        info.album.add(key, loaded);
                        document.touch();
                    }
                }
                web.release_load(document);
            },
        );
        None
    }

    /// Notes that an element has to be drawn anew.
    fn picture_changed(&self, node: NodeRef) {
        node.touch();
    }

    /// Reads a picture that was loaded.
    pub fn read_picture(&self, outcome: Outcome) -> Option<Loaded> {
        let response = outcome.ok()?;
        let is_clean = response.tainting != Tainting::Opaque;
        let kind = response.mime().map(|mime| mime.essence);
        if kind.as_deref() == Some("image/svg+xml") {
            return self.read_vector(&response.body, is_clean);
        }
        self.heap.add_external(response.body.len());
        Loaded::new(response.body, is_clean)
    }

    /// Reads a picture made of shapes.
    fn read_vector(&self, source: &[u8], is_clean: bool) -> Option<Loaded> {
        let text = String::from_utf8_lossy(source);
        let document = crate::xml::parse_quietly(self, &text)?;
        let mut elements = document.children();
        let root = elements.find(|node| node.as_element().is_some())?;
        let element = root.as_element()?;
        if element.namespace != dom::Namespace::Svg || element.local.as_str() != "svg" {
            return None;
        }
        let natural = drawing_size(root);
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
            bytes: Vec::new(),
            surface: RefCell::default(),
            is_broken: Cell::new(false),
        })
    }

    /// Answers the promises that wait for the picture of an element.
    fn settle_waits(&self, node: NodeRef, is_there: bool) {
        let waits = self.with_shown(node, |shown| std::mem::take(&mut shown.waits));
        if waits.is_empty() {
            return;
        }
        let waits = gc::List::from_vec(&self.heap, waits);
        self.in_realm(self.realm_for(node), || {
            for promise in waits.iter() {
                if is_there {
                    self.resolve_promise(*promise, Value::UNDEFINED);
                } else {
                    let error = self.broken_picture();
                    self.reject_promise(*promise, error);
                }
            }
        });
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
            let images = parent.children().filter(|child| child.is_html(name::img));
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
    let (is_pending, is_there) = with_picture(node, |shown| {
        (shown.is_pending, shown.progress == Progress::Complete)
    })
    .unwrap_or_default();
    if is_pending {
        web.with_shown(node, |shown| shown.waits.push(promise));
    } else if is_there {
        web.resolve_promise(promise, Value::UNDEFINED);
    } else {
        web.reject_promise(promise, web.broken_picture());
    }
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
