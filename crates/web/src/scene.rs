//! What layout asks about a document, and the boxes of documents as they are
//! now.

use crate::document::{DocumentInfo, info};
use crate::form::{attribute, control_type, is_checked, value_of};
use crate::info::info as element_info;
use crate::picture::{Loaded, Progress, with_picture};
use crate::sheets::{Looks, each_rule, is_quirky};
use crate::state::Live;
use crate::web::Web;
use css::cascade::{PseudoKey, Reach};
use css::color::Surroundings;
use css::media::Device;
use css::sheet::{RuleKind, Sheet};
use css::style::Style;
use css::value::Value;
use css::{Property, Word};
use dom::{Atom, FastMap, FastSet, Kind, Namespace, NodeRef, name};
use gc::Gc;
use layout::View;
use layout::counters::CounterStyles;
use layout::tree::{Content, Control, Natural, Page, Picture};
use paint::{Clip, Matrix, Outline, Paint, Rect, Rule, Source, Surface};
use render::Stage;
use render::trace::Traced;
use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

/// The size of frames, videos and drawings that say nothing about it.
const USUAL_SIZE: (f64, f64) = (300.0, 150.0);
/// The size of the controls of sounds.
const SOUND_SIZE: (f64, f64) = (300.0, 54.0);
/// How often controls and cues are fitted to the size of their videos.
const MOST_FITS: usize = 4;

/// The boxes of a document and what they were made for.
pub struct Kept {
    /// The turn of its styles.
    turn: u64,
    /// What it is shown on.
    device: Device,
    /// How often something was scrolled, if the boxes depend on that.
    scrolls: Option<u64>,
    /// The boxes.
    view: Rc<View>,
    /// What was found out about the boxes, for the next ones.
    findings: RefCell<Option<layout::Findings>>,
    /// The shapes of its drawings that were asked for.
    pub traces: RefCell<FastMap<NodeRef, Rc<Vec<Traced>>>>,
}

/// A document as layout sees it.
pub struct Scene<'w> {
    /// The engine.
    pub web: &'w Web,
    /// What is known about the document.
    info: Gc<DocumentInfo>,
    /// The document.
    pub document: NodeRef,
    /// Its styles.
    pub looks: Rc<Looks>,
    /// Its fonts.
    book: Rc<layout::Book>,
    /// What is highlighted in it, once that is needed.
    pub(crate) lit: OnceCell<crate::highlight::Lit>,
    /// Whether something asked how far things are scrolled.
    has_read_scroll: Cell<bool>,
}

impl Scene<'_> {
    /// Returns what is known about the document.
    pub fn info(&self) -> &DocumentInfo {
        &self.info
    }
}

/// Reports whether an element has an attribute.
fn has(node: NodeRef, local: Atom) -> bool {
    attribute(node, local).is_some()
}

/// Reads an attribute that is a size in pixels.
fn size_attribute(node: NodeRef, local: Atom) -> Option<f64> {
    let text = attribute(node, local)?;
    let number = crate::reflect::parse_integer(&text)?;
    (0..=i64::from(i32::MAX))
        .contains(&number)
        .then_some(number as f64)
}

/// Returns the sides of a `canvas`.
fn canvas_size(node: NodeRef) -> Natural {
    Natural::sized(
        size_attribute(node, name::width).unwrap_or(USUAL_SIZE.0),
        size_attribute(node, name::height).unwrap_or(USUAL_SIZE.1),
    )
}

/// Returns the size an `svg` element has by itself.
pub fn drawing_size(node: NodeRef) -> Natural {
    let side = |local: Atom| {
        let text = attribute(node, local)?;
        let number = text.trim().parse::<f64>().ok();
        let side = number.or_else(|| crate::picture::length(&text, &Device::default()));
        side.filter(|side| *side >= 0.0)
    };
    let (width, height) = (side(name::width), side(name::height));
    let view = attribute(node, Atom::new("viewBox")).and_then(|view| {
        let parts = view.split(|c: char| c.is_ascii_whitespace() || c == ',');
        let numbers = parts.filter(|part| !part.is_empty());
        let numbers: Vec<f64> = numbers.filter_map(|part| part.parse().ok()).collect();
        <[f64; 4]>::try_from(numbers).ok()
    });
    let ratio = match (width, height) {
        (Some(width), Some(height)) if width > 0.0 && height > 0.0 => Some(width / height),
        _ => view
            .filter(|view| view[2] > 0.0 && view[3] > 0.0)
            .map(|view| view[2] / view[3]),
    };
    Natural {
        width,
        height,
        ratio,
    }
}

/// Returns the picture of an element as its style wants it, and its size.
fn styled_picture(node: NodeRef, style: &Rc<Style>) -> Option<(Rc<Loaded>, Natural)> {
    let found = with_picture(node, |shown| {
        let loaded = shown.loaded.as_ref()?.styled(|| style.clone());
        let natural = shown.natural_of(&loaded)?;
        Some((loaded, natural))
    });
    found.flatten()
}

/// Returns what an `img` element or a button with a picture shows.
fn image_content(node: NodeRef, style: &Rc<Style>) -> Content {
    let size = styled_picture(node, style).map(|own| own.1);
    let is_open = with_picture(node, |shown| {
        shown.is_pending && shown.progress != Progress::Broken
    })
    .unwrap_or_default();
    if let Some(size) = size {
        return Content::Replaced(size);
    }
    let text = attribute(node, Atom::new("alt")).unwrap_or_default();
    if is_open || text.is_empty() {
        return Content::Replaced(Natural::sized(0.0, 0.0));
    }
    Content::Text(text)
}

/// Returns the text of an option as it is shown.
fn option_label(option: NodeRef) -> String {
    attribute(option, Atom::new("label"))
        .filter(|label| !label.is_empty())
        .unwrap_or_else(|| crate::select::option_text(option))
}

/// Returns what a `select` element shows.
fn select_content(node: NodeRef) -> Control {
    let size = size_attribute(node, name::size).filter(|size| *size >= 1.0);
    let is_multiple = attribute(node, name::multiple).is_some();
    if is_multiple || size.is_some_and(|size| size > 1.0) {
        return Control::List(size.unwrap_or(4.0) as u32);
    }
    let options = crate::select::options_of(node);
    let chosen = crate::select::chosen_of(node);
    Control::Menu(
        chosen.map(option_label).unwrap_or_default(),
        options.into_iter().map(option_label).collect(),
    )
}

/// Returns the text of a line that can be changed, or the hint if it is empty.
fn field_text(node: NodeRef, value: String) -> (String, bool) {
    if value.is_empty()
        && let Some(hint) = attribute(node, name::placeholder)
    {
        return (hint.replace(['\n', '\r'], ""), true);
    }
    (value, false)
}

/// Returns what an `input` element shows.
fn input_content(node: NodeRef, style: &Rc<Style>) -> Content {
    let kind = control_type(node);
    let given = || attribute(node, name::value);
    let control = match kind.as_str() {
        "hidden" => return Content::Nothing,
        "image" => {
            let has_text = attribute(node, Atom::new("alt")).is_some_and(|text| !text.is_empty());
            let is_plain = attribute(node, name::src).is_none();
            return match is_plain && !has_text {
                true => Content::Text("Submit".to_owned()),
                false => image_content(node, style),
            };
        }
        "checkbox" => {
            let is_open = element_info(node).is_some_and(|info| info.indeterminate.get());
            Control::Check((!is_open).then(|| is_checked(node)))
        }
        "radio" => Control::Radio(is_checked(node)),
        "range" => Control::Range(crate::control::share_of(node)),
        "color" => {
            let value = value_of(node);
            let number = value
                .get(1..)
                .and_then(|digits| u32::from_str_radix(digits, 16).ok());
            let [_, red, green, blue] = number.unwrap_or(0).to_be_bytes();
            Control::Color([red, green, blue, 255])
        }
        "submit" => Control::Label(given().unwrap_or_else(|| "Submit".to_owned())),
        "reset" => Control::Label(given().unwrap_or_else(|| "Reset".to_owned())),
        "button" => Control::Label(given().unwrap_or_default()),
        "file" => {
            let files = element_info(node).and_then(|info| info.files.get());
            let files = files.map(|files| crate::files::files_of(&files).to_vec());
            let files = files.unwrap_or_default();
            let is_multiple = attribute(node, name::multiple).is_some();
            let label = if is_multiple {
                "Choose Files"
            } else {
                "Choose File"
            };
            let text = match &files[..] {
                [] => "No file chosen".to_owned(),
                [file] => crate::files::blob_of(file)
                    .map(|file| file.name.to_string())
                    .unwrap_or_default(),
                all => format!("{} files", all.len()),
            };
            Control::File(label.to_owned(), text)
        }
        other => {
            let value = value_of(node);
            let empty = match other {
                "date" => "mm/dd/yyyy",
                "datetime-local" => "mm/dd/yyyy, --:-- --",
                "month" => "--------- ----",
                "week" => "Week --, ----",
                "time" => "--:-- --",
                _ => "",
            };
            let count = size_attribute(node, name::size).filter(|size| *size > 0.0);
            let (text, is_hint) = if value.is_empty() && !empty.is_empty() {
                (empty.to_owned(), false)
            } else if other == "password" && !value.is_empty() {
                ("•".repeat(value.chars().count()), false)
            } else {
                field_text(node, value)
            };
            Control::Field(text, is_hint, count.unwrap_or(20.0) as u32)
        }
    };
    Content::Control(Rc::new(control))
}

impl Page for Scene<'_> {
    fn style(&self, node: NodeRef) -> Rc<Style> {
        self.looks.styles.style(node, &Live::new(self.web, node))
    }

    fn style_in(&self, node: NodeRef, around: &Rc<Style>) -> Rc<Style> {
        let live = Live::new(self.web, node);
        self.looks.styles.style_in(node, around, &live)
    }

    fn pseudo_in(&self, node: NodeRef, key: PseudoKey, around: &Rc<Style>) -> Option<Rc<Style>> {
        let live = Live::new(self.web, node);
        self.looks.styles.pseudo_in(node, key, around, &live)
    }

    fn pseudo(&self, node: NodeRef, key: PseudoKey) -> Option<Rc<Style>> {
        self.looks
            .styles
            .pseudo(node, key, &Live::new(self.web, node))
    }

    fn has_rules_for(&self, test: &dyn Fn(PseudoKey) -> bool) -> bool {
        self.looks.styles.has_rules_for(test)
    }

    fn columns(&self, node: NodeRef) -> u32 {
        self.looks.asks.set(true);
        let known = self.looks.carousel.borrow();
        known.columns.get(&node).copied().unwrap_or(0)
    }

    fn children(&self, node: NodeRef) -> Vec<NodeRef> {
        drawn_children(self.web, node)
    }

    fn front(&self, node: NodeRef, style: &Style) -> Option<u32> {
        if self.web.open_menu() == Some(node) {
            return Some(u32::MAX);
        }
        let is_shown = style.word(Property::OVERLAY) == Word::AUTO;
        let number = element_info(node).map_or(0, |own| own.front.get());
        (is_shown && number > 0).then_some(number)
    }

    fn is_skipping(&self, node: NodeRef, style: &Style) -> bool {
        self.web.is_skipping(node, style)
    }

    fn is_stacking(&self, node: NodeRef, style: &Style) -> bool {
        self.web.is_stacking(node, style)
    }

    fn remembered(&self, node: NodeRef) -> (Option<f64>, Option<f64>) {
        element_info(node).map_or((None, None), |own| own.remembered.get())
    }

    fn has_parts(&self) -> bool {
        self.web.has_transitions(self.document, true)
    }

    fn parts(&self, node: NodeRef) -> Option<Rc<css::stage::Parts>> {
        self.web.parts_of(node)
    }

    fn has_scopes(&self) -> bool {
        self.web.has_transitions(self.document, false)
    }

    fn is_scope(&self, node: NodeRef) -> bool {
        self.web.is_scope(node)
    }

    fn held_size(&self, node: NodeRef) -> Option<(f64, f64)> {
        self.web.held_size(node)
    }

    fn forget(&self, node: NodeRef, is_inline: bool) {
        let Some(own) = element_info(node) else {
            return;
        };
        let (inline, block) = own.remembered.get();
        own.remembered.set(if is_inline {
            (None, block)
        } else {
            (inline, None)
        });
    }

    fn content(&self, node: NodeRef, style: &Rc<Style>) -> Content {
        let Some(element) = node.as_element() else {
            return Content::Children;
        };
        if element.namespace == Namespace::Svg {
            return if element.local.as_str() == "svg" {
                Content::Shapes(drawing_size(node))
            } else {
                Content::Nothing
            };
        }
        if element.namespace != Namespace::Html {
            return Content::Children;
        }
        if let Value::Url(address) = style.get(Property::CONTENT)
            && let Some(loaded) = self.web.style_picture(self.document, &address.full, None)
        {
            return Content::Replaced(loaded.styled(|| style.clone()).natural);
        }
        let framed = Natural {
            width: Some(USUAL_SIZE.0),
            height: Some(USUAL_SIZE.1),
            ratio: None,
        };
        let content = match element.local.as_str() {
            "br" => Content::Break,
            "wbr" => Content::WordBreak,
            "img" => image_content(node, style),
            "canvas" => Content::Replaced(canvas_size(node)),
            "video" => Content::Replaced(self.web.video_natural(node).unwrap_or(framed)),
            "audio" => Content::Replaced(Natural::sized(SOUND_SIZE.0, SOUND_SIZE.1)),
            "object" | "embed" if styled_picture(node, style).is_some() => {
                image_content(node, style)
            }
            "embed" if !has(node, name::src) && !has(node, name::type_) => Content::Nothing,
            "iframe" | "embed" | "frame" => Content::Replaced(framed),
            "object" if element_info(node).is_some_and(|info| info.window.get().is_some()) => {
                Content::Replaced(framed)
            }
            "noscript" => Content::Nothing,
            "input" if node.first().is_some() => match control_type(node).as_str() {
                "button" => Content::Control(Rc::new(Control::Button)),
                _ => Content::Children,
            },
            "input" => input_content(node, style),
            "button" => Content::Control(Rc::new(Control::Button)),
            "select" => Content::Control(Rc::new(select_content(node))),
            "textarea" => {
                let count = |local: Atom, usual: f64| {
                    let own = size_attribute(node, local).filter(|own| *own > 0.0);
                    own.unwrap_or(usual) as u32
                };
                let value = value_of(node);
                let (text, is_hint) = match attribute(node, name::placeholder) {
                    Some(hint) if value.is_empty() => (hint, true),
                    _ => (value, false),
                };
                let columns = count(Atom::new("cols"), 20.0);
                let rows = count(Atom::new("rows"), 2.0);
                Content::Control(Rc::new(Control::Area(text, is_hint, columns, rows)))
            }
            "progress" => {
                let (value, max) = crate::html::progress(node);
                let share = value.map(|value| value / max);
                Content::Control(Rc::new(Control::Progress(share)))
            }
            "meter" => {
                let [min, max, low, high, best, value] = crate::html::meter(node);
                let zone = |number: f64| {
                    if number < low {
                        0
                    } else if number > high {
                        2
                    } else {
                        1
                    }
                };
                let (wanted, own): (i32, i32) = (zone(best), zone(value));
                let share = if max > min {
                    (value - min) / (max - min)
                } else {
                    0.0
                };
                let distance = wanted.abs_diff(own) as u8;
                Content::Control(Rc::new(Control::Meter(share, distance)))
            }
            _ => Content::Children,
        };
        let is_plain = matches!(
            &content,
            Content::Control(control) if matches!(
                **control,
                Control::Check(_)
                    | Control::Radio(_)
                    | Control::Range(_)
            )
        ) && style.word(Property::APPEARANCE) == Word::NONE;
        if is_plain {
            return Content::Children;
        }
        content
    }

    fn picture(&self, address: &str, style: &Rc<Style>) -> Option<Picture> {
        let loaded = self.web.style_picture(self.document, address, None)?;
        let loaded = loaded.styled(|| style.clone());
        Some(Picture {
            natural: loaded.natural,
            vector: loaded.vector,
        })
    }

    fn drawn_picture(
        &self,
        _: Option<NodeRef>,
        value: &Value,
        style: &Style,
        size: (u32, u32),
    ) -> Option<Arc<Surface>> {
        match value {
            Value::Url(address) => {
                let loaded = self.web.style_picture(self.document, &address.full, None)?;
                match loaded.vector {
                    Some(document) => {
                        let drawn = (f64::from(size.0), f64::from(size.1));
                        let is_dark = style.shows_dark(&self.device());
                        Some(Stage::drawn(self, document, drawn, size, is_dark))
                    }
                    None => loaded.surface(),
                }
            }
            Value::Function(function) => {
                let around = Surroundings {
                    basis: None,
                    current: style.color(),
                    is_dark: false,
                };
                let whole = (f64::from(size.0), f64::from(size.1));
                let gradient = render::gradient::read(function, whole, &around)?;
                let mut surface = Surface::new(size.0, size.1);
                let rect = Rect::new(0.0, 0.0, size.0 as f32, size.1 as f32);
                let mut outline = Outline::default();
                paint::add_rect(&mut outline, &rect);
                let paint = Paint::new(Source::Gradient(Arc::new(gradient)));
                let clip = Clip::new(surface.area());
                surface.fill(&outline, &Matrix::IDENTITY, Rule::NonZero, &paint, &clip);
                Some(Arc::new(surface))
            }
            _ => None,
        }
    }

    fn book(&self) -> Rc<layout::Book> {
        self.book.clone()
    }

    fn counter_styles(&self) -> Rc<CounterStyles> {
        self.looks.counters.borrow().clone()
    }

    fn device(&self) -> Device {
        self.looks.styles.device.get()
    }

    fn invoker(&self, node: NodeRef) -> Option<NodeRef> {
        let own = element_info(node).filter(|own| own.is_popover_open.get())?;
        own.opened_by.get()
    }

    fn last_option(&self, node: NodeRef, pseudo: Option<PseudoKey>) -> Option<layout::Choice> {
        self.looks.has_options.set(true);
        self.looks.options.borrow().get(&(node, pseudo)).cloned()
    }

    fn scroll(&self, node: NodeRef) -> (f64, f64) {
        self.has_read_scroll.set(true);
        element_info(node).map_or((0.0, 0.0), |info| info.scroll.get())
    }

    fn window_scroll(&self) -> (f64, f64) {
        self.has_read_scroll.set(true);
        self.info.scroll.get()
    }

    fn is_quirky(&self) -> bool {
        is_quirky(self.document)
    }
}

/// Returns the nodes drawn in an element, also those of the browser.
pub fn drawn_children(web: &Web, node: NodeRef) -> Vec<NodeRef> {
    match node.any_shadow() {
        Some(own) => own.children().collect(),
        None => shown_children(web, node),
    }
}

/// Returns the nodes shown in an element: those of its shadow tree or slot, and
/// only the summary of details that are closed.
pub fn shown_children(web: &Web, node: NodeRef) -> Vec<NodeRef> {
    if let Some(shadow) = node.shadow() {
        return shadow.children().collect();
    }
    if web.has_shadows.get() && node.is_html(name::slot) {
        let assigned = crate::shadow::assigned_nodes(node);
        if !assigned.is_empty() {
            return assigned;
        }
    }
    if node.is_html(name::details) {
        let summary = node.children().find(|child| child.is_html(name::summary));
        if attribute(node, name::open).is_none() {
            return summary.into_iter().collect();
        }
        let others = node.children().filter(|child| Some(*child) != summary);
        return summary.into_iter().chain(others).collect();
    }
    node.children().collect()
}

/// Returns the node around another one in what is shown.
pub fn shown_parent(web: &Web, node: NodeRef) -> Option<NodeRef> {
    if web.has_shadows.get()
        && node.kind() != Kind::Document
        && let Some(slot) = crate::shadow::assigned_slot(node)
    {
        return Some(slot);
    }
    let parent = node.parent()?;
    match parent.as_shadow() {
        Some(shadow) => Some(shadow.host),
        None => Some(parent),
    }
}

/// Collects the ways to write counters that sheets have.
pub fn counter_styles(sheets: &[Rc<Sheet>]) -> CounterStyles {
    let mut rules = FastMap::default();
    for sheet in sheets.iter().filter(|sheet| !sheet.is_disabled.get()) {
        for rule in &*sheet.rules.borrow() {
            each_rule(rule, &mut |rule| {
                if let RuleKind::CounterStyle(name, list) = &rule.kind {
                    rules.insert(*name.borrow(), list.borrow().clone());
                }
            });
        }
    }
    CounterStyles::new(rules)
}

/// Loads the pictures the styles of boxes name.
fn ask_for_pictures(scene: &Scene<'_>, tree: &layout::tree::Tree) {
    const NAMES: [Property; 5] = [
        Property::BACKGROUND_IMAGE,
        Property::BORDER_IMAGE_SOURCE,
        Property::MASK_IMAGE,
        Property::MASK_BORDER_SOURCE,
        Property::SHAPE_OUTSIDE,
    ];
    let mut last = [std::ptr::null(); NAMES.len()];
    for own in &tree.boxes {
        for (last, property) in last.iter_mut().zip(NAMES) {
            let value = own.style.get(property);
            if !std::ptr::eq(*last, value) && !value.is(Word::NONE) {
                *last = value;
                each_address(value, &mut |address| {
                    let _ = scene.web.style_picture(scene.document, address, None);
                });
            }
        }
    }
}

/// Calls a function with the addresses of pictures in a value.
fn each_address(value: &Value, call: &mut dyn FnMut(&str)) {
    match value {
        Value::Url(address) => call(&address.full),
        Value::List(items) => items.iter().for_each(|item| each_address(item, call)),
        Value::Function(function) => {
            for item in &function.items {
                match item {
                    Value::Text(address) => call(address),
                    item => each_address(item, call),
                }
            }
        }
        _ => {}
    }
}

impl Web {
    /// Returns a document that no window shows as layout sees it.
    pub fn bare_scene(&self, document: NodeRef, book: Rc<layout::Book>) -> Scene<'_> {
        Scene {
            web: self,
            info: info(document).expect("the document has data"),
            document,
            looks: self.looks(document),
            book,
            lit: OnceCell::new(),
            has_read_scroll: Cell::new(false),
        }
    }

    /// Returns a document as layout sees it, if a window shows it.
    pub fn scene(&self, document: NodeRef) -> Option<Scene<'_>> {
        let info = info(document)?;
        let scope = self.scope_of(info.global.get()?)?;
        Some(Scene {
            web: self,
            info,
            document,
            looks: self.looks(document),
            book: scope.book.clone(),
            lit: OnceCell::new(),
            has_read_scroll: Cell::new(false),
        })
    }

    /// Returns the boxes of a document as it is now, if a window shows it.
    pub fn view_of(&self, document: NodeRef) -> Option<(Scene<'_>, Rc<View>)> {
        self.fit_containers(document);
        self.flush_motion(document);
        self.fit_containers(document);
        if !self.begin_fitting(document) {
            return self.lay_out(document);
        }
        self.fit_media(document, None);
        let mut found = self.lay_out(document);
        for _ in 0..MOST_FITS {
            let changed = found
                .as_ref()
                .is_some_and(|(_, view)| self.fit_media(document, Some(view)));
            if !changed {
                break;
            }
            found = self.lay_out(document);
        }
        self.end_fitting();
        found
    }

    /// Lays a document out until the styles that depend on the size of
    /// containers do not change anymore.
    fn fit_containers(&self, document: NodeRef) {
        const MOST_ROUNDS: usize = 12;
        let Some(info) = info(document) else { return };
        for _ in 0..MOST_ROUNDS {
            if info.global.get().is_none() || !self.looks(document).asks.get() {
                return;
            }
            let Some((scene, view)) = self.lay_out(document) else {
                return;
            };
            if scene.looks.fitted.replace(Rc::as_ptr(&view)) == Rc::as_ptr(&view) {
                return;
            }
            let seen = self.measure_containers(&scene, &view);
            let carousel = self.measure_carousel(&scene, &view);
            let is_same =
                *scene.looks.seen.borrow() == seen && *scene.looks.carousel.borrow() == carousel;
            if is_same {
                return;
            }
            let has_other_parts = *scene.looks.carousel.borrow() != carousel;
            let before = scene.looks.seen.replace(seen);
            *scene.looks.carousel.borrow_mut() = carousel;
            if has_other_parts {
                crate::info::bump();
                continue;
            }
            let now = scene.looks.seen.borrow();
            let is_other = |node: &&NodeRef| now.get(*node) != before.get(*node);
            let gone = before.keys().filter(|node| !now.contains_key(*node));
            for node in now.keys().filter(is_other).chain(gone) {
                let inside = Reach::OWN.and(Reach::INNER);
                scene.looks.styles.spoil(*node, inside);
                if let Some(shadow) = crate::node::root(*node).as_shadow() {
                    scene.looks.styles.spoil(shadow.host, inside);
                }
            }
        }
    }

    /// Lays a document out if it changed since that was done last.
    fn lay_out(&self, document: NodeRef) -> Option<(Scene<'_>, Rc<View>)> {
        let scene = self.scene(document)?;
        let turn = scene.looks.styles.turn();
        let device = scene.device();
        let scrolls = scene.info.scrolls.get();
        let known = scene.info.view.borrow().as_ref().and_then(|kept| {
            let is_same = kept.turn == turn
                && kept.device == device
                && kept.scrolls.is_none_or(|own| own == scrolls);
            is_same.then(|| kept.view.clone())
        });
        if let Some(view) = known {
            return Some((scene, view));
        }
        let root = crate::document::root_element(document);
        let tree = layout::tree::build(&scene, root);
        ask_for_pictures(&scene, &tree);
        let edited = scene.looks.edited.replace(Some(FastSet::default()));
        let (view, findings) = {
            let kept = scene.info.view.borrow();
            let earlier = kept.as_ref().zip(edited.as_ref());
            let earlier = earlier.and_then(|(kept, edited)| {
                let findings = kept.findings.take()?;
                Some((&kept.view.tree, findings, edited))
            });
            View::of(tree, &scene, None, earlier)
        };
        let view = Rc::new(view);
        let before = scene
            .info
            .view
            .borrow()
            .as_ref()
            .map(|kept| kept.view.clone());
        let had_other = scene.info.view.borrow().as_ref().is_none_or(|kept| {
            (kept.device.width, kept.device.height) != (device.width, device.height)
        });
        if had_other {
            self.choose_all_again(document);
        }
        *scene.info.view.borrow_mut() = Some(Kept {
            turn,
            device,
            view: view.clone(),
            findings: RefCell::new(findings),
            traces: RefCell::default(),
            scrolls: scene.has_read_scroll.get().then_some(scrolls),
        });
        if let Some(before) = before {
            self.anchor_scrolls(&scene, &before, &view);
        }
        self.limit_scrolls(&scene, &view);
        self.snap_again(&scene, &view);
        if let Some(scope) = scene
            .info
            .global
            .get()
            .and_then(|global| self.scope_of(global))
        {
            self.load_wishes(scope);
        }
        Some((scene, view))
    }
}
