//! Fonts a page brings: `FontFace`, the set of a document and loading them.

use crate::bind::{Class, NEW, both, call};
use crate::document::Ready;
use crate::event;
use crate::fetching::Tainting;
use crate::idl::Interface;
use crate::iterate::STORE;
use crate::object::data;
use crate::sheets::Looks;
use crate::streams::mark_handled;
use crate::web::{Scope, Web};
use css::sheet::{Rule, RuleKind};
use css::{Property, Token, Tokenizer, Word};
use dom::NodeRef;
use font::{Data, Face, Slant, System, Traits, Wish};
use gc::{Gc, Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use layout::font_values::FontValues;
use layout::fonts::{Overrides, PageFace, Source};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

/// Something that describes a font: its name for programs, its name in rules
/// and its first value.
type Described = (&'static str, &'static str, &'static str);

/// What describes a font besides its family.
const DESCRIPTORS: [Described; 11] = [
    ("style", "font-style", "normal"),
    ("weight", "font-weight", "normal"),
    ("width", "font-width", "normal"),
    ("unicodeRange", "unicode-range", "U+0-10FFFF"),
    ("featureSettings", "font-feature-settings", "normal"),
    ("variationSettings", "font-variation-settings", "normal"),
    ("display", "font-display", "auto"),
    ("ascentOverride", "ascent-override", "normal"),
    ("descentOverride", "descent-override", "normal"),
    ("lineGapOverride", "line-gap-override", "normal"),
    ("sizeAdjust", "size-adjust", "100%"),
];

/// The place of the width among the descriptors.
const WIDTH: usize = 2;

/// How far a font is loaded.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Status {
    /// Nobody asked for it.
    Unloaded,
    /// It is on its way.
    Loading,
    /// It is there.
    Loaded,
    /// There is none.
    Failed,
}

impl Status {
    /// Returns the name programs see.
    fn name(self) -> &'static str {
        match self {
            Status::Unloaded => "unloaded",
            Status::Loading => "loading",
            Status::Loaded => "loaded",
            Status::Failed => "error",
        }
    }
}

/// Where a font can come from.
#[derive(Clone, PartialEq, Debug)]
enum Place {
    /// An address.
    Address(String),
    /// A font of the system.
    Local(String),
}

/// The data of a `FontFace`.
struct FaceData {
    /// The family as it was given.
    family: RefCell<String>,
    /// The values of the descriptors.
    values: RefCell<[String; DESCRIPTORS.len()]>,
    /// Where it can come from.
    places: Vec<Place>,
    /// What addresses are relative to.
    base: String,
    /// The rule it stands for.
    rule: Option<Rc<Rule>>,
    /// The font as text finds it.
    face: RefCell<Rc<PageFace>>,
    /// How far it is.
    status: Cell<Status>,
    /// The promise for it.
    loaded: Obj,
    /// The global object it belongs to.
    global: Obj,
}

unsafe impl Trace for FaceData {
    fn trace(&self, marker: &mut Marker) {
        self.loaded.trace(marker);
        self.global.trace(marker);
    }
}

/// The data of a `FontFaceSet`.
struct SetData {
    /// The global object it belongs to.
    global: Obj,
    /// The fonts as a `Set`, those of rules first.
    store: Obj,
    /// The fonts of rules.
    ruled: RefCell<Vec<Obj>>,
    /// The fonts programs added.
    added: RefCell<Vec<Obj>>,
    /// Those that are being loaded.
    loading: RefCell<Vec<Obj>>,
    /// Those that were loaded since programs were told last.
    done: RefCell<Vec<Obj>>,
    /// Those that could not be.
    failed: RefCell<Vec<Obj>>,
    /// The promise that everything is there.
    ready: Cell<Obj>,
    /// Whether that promise is kept.
    is_settled: Cell<bool>,
    /// Whether a look at how things are is due.
    is_due: Cell<bool>,
    /// Promises for some fonts.
    waits: RefCell<Vec<(Obj, Vec<Obj>)>>,
}

unsafe impl Trace for SetData {
    fn trace(&self, marker: &mut Marker) {
        self.global.trace(marker);
        self.store.trace(marker);
        self.ready.trace(marker);
        for list in [
            &self.ruled,
            &self.added,
            &self.loading,
            &self.done,
            &self.failed,
        ] {
            list.borrow().trace(marker);
        }
        for (promise, faces) in &*self.waits.borrow() {
            promise.trace(marker);
            faces.trace(marker);
        }
    }
}

/// Returns the data of a font.
fn face(object: &Obj) -> &FaceData {
    data::<FaceData>(object).expect("the interface was checked")
}

/// Returns the data of a set of fonts.
fn set(object: &Obj) -> &SetData {
    data::<SetData>(object).expect("the interface was checked")
}

/// Reads ranges of characters such as `U+4??, U+20-7F`.
fn read_ranges(text: &str) -> Option<Vec<(u32, u32)>> {
    let mut ranges = Vec::new();
    for part in text.split(',') {
        let part = part.trim();
        let rest = part
            .strip_prefix("U+")
            .or_else(|| part.strip_prefix("u+"))?;
        let number = |digits: &str| {
            let is_fine = (1..=6).contains(&digits.len())
                && digits.bytes().all(|byte| byte.is_ascii_hexdigit());
            is_fine.then(|| u32::from_str_radix(digits, 16).ok())?
        };
        let range = match rest.split_once('-') {
            Some((first, last)) => (number(first)?, number(last)?),
            None if rest.contains('?') => {
                let digits = rest.trim_end_matches('?');
                if digits.contains('?') {
                    return None;
                }
                (
                    number(&rest.replace('?', "0"))?,
                    number(&rest.replace('?', "F"))?,
                )
            }
            None => (number(rest)?, number(rest)?),
        };
        if range.0 > range.1 || range.1 > 0x10_ffff {
            return None;
        }
        ranges.push(range);
    }
    Some(ranges)
}

/// Writes ranges of characters.
fn write_ranges(ranges: &[(u32, u32)]) -> String {
    let parts = ranges.iter().map(|(first, last)| {
        if first == last {
            format!("U+{first:X}")
        } else {
            format!("U+{first:X}-{last:X}")
        }
    });
    parts.collect::<Vec<String>>().join(", ")
}

/// Reads a share such as `50%` that is not negative.
fn read_share(text: &str) -> Option<f32> {
    let value = css::parse::parse_longhand(Property::WIDTH, text)?;
    match value {
        css::Value::Percent(share) if share >= 0.0 => Some((share / 100.0) as f32),
        _ => None,
    }
}

/// Reads one or two values of a property.
fn read_pair(property: Property, text: &str) -> Option<(css::Value, css::Value)> {
    let read = |text: &str| {
        let value = css::parse::parse_longhand(property, text)?;
        let is_fine = !value
            .word()
            .is_some_and(|word| word.is_global() || matches!(word, Word::BOLDER | Word::LIGHTER));
        is_fine.then_some(value)
    };
    if let Some(value) = read(text) {
        return Some((value.clone(), value));
    }
    let (first, second) = text.trim().split_once(char::is_whitespace)?;
    Some((read(first)?, read(second)?))
}

/// Returns how a value of a descriptor is written, or nothing if it is wrong.
fn check(at: usize, text: &str) -> Option<String> {
    let text = text.trim();
    let lower = text.to_ascii_lowercase();
    let pair = |property: Property| {
        if lower == "auto" {
            return Some(lower.clone());
        }
        let (first, second) = read_pair(property, text)?;
        Some(if first == second && !text.contains(char::is_whitespace) {
            first.to_string()
        } else {
            format!("{first} {second}")
        })
    };
    match DESCRIPTORS[at].0 {
        "style" => {
            if lower == "auto" {
                return Some(lower);
            }
            if let Some(value) = css::parse::parse_longhand(Property::FONT_STYLE, text) {
                let is_global = value.word().is_some_and(Word::is_global);
                return (!is_global).then(|| value.to_string());
            }
            let mut angles = lower.strip_prefix("oblique")?.split_whitespace();
            let mut next = || {
                let text = format!("oblique {}", angles.next()?);
                let value = css::parse::parse_longhand(Property::FONT_STYLE, &text)?;
                Some(value.to_string().replace("oblique", "").trim().to_owned())
            };
            Some(format!("oblique {} {}", next()?, next()?))
        }
        "weight" => pair(Property::FONT_WEIGHT),
        "width" => pair(Property::FONT_WIDTH),
        "unicodeRange" => read_ranges(text).map(|ranges| write_ranges(&ranges)),
        "featureSettings" | "variationSettings" => {
            let property = if at == 4 {
                Property::FONT_FEATURE_SETTINGS
            } else {
                Property::FONT_VARIATION_SETTINGS
            };
            let value = css::parse::parse_longhand(property, text)?;
            let is_global = value.word().is_some_and(Word::is_global);
            (!is_global).then(|| value.to_string())
        }
        "display" => {
            let known = ["auto", "block", "swap", "fallback", "optional"];
            known.contains(&lower.as_str()).then_some(lower)
        }
        "sizeAdjust" => read_share(text).map(|_| lower),
        _ if lower == "normal" => Some(lower),
        _ => read_share(text).map(|_| lower),
    }
}

/// Returns how programs see the name of a family: in quotes if it could not be
/// written without.
fn shown_family(name: &str) -> String {
    let mut quoted = String::new();
    css::value::write_text(&mut quoted, name);
    let is_plain = css::parse::parse_longhand(Property::FONT_FAMILY, name).is_some_and(|value| {
        value.word().is_none()
            && value.items().len() == 1
            && !value.items()[0].is(Word::SERIF)
            && value.to_string() == name
    });
    if is_plain || name.starts_with(['"', '\'']) && name.len() > 1 {
        name.to_owned()
    } else {
        quoted
    }
}

/// Reports whether a font of a format can be read.
fn is_known_format(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "woff"
            | "woff2"
            | "truetype"
            | "opentype"
            | "collection"
            | "woff-variations"
            | "woff2-variations"
            | "truetype-variations"
            | "opentype-variations"
    )
}

/// Reports whether a font with a technique can be used.
fn is_known_technique(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "features-opentype" | "color-colrv0" | "color-cbdt" | "variations" | "palettes"
    )
}

/// Reads the sources of a font. Returns nothing if they are wrong.
fn read_places(text: &str) -> Option<Vec<Place>> {
    let mut tokens = Tokenizer::new(text)
        .filter(|token| !matches!(token, Token::Whitespace))
        .peekable();
    let mut places = Vec::new();
    loop {
        let mut place = match tokens.next()? {
            Token::Url(address) => Some(Place::Address(address.into_owned())),
            Token::Function(name) if name.eq_ignore_ascii_case("url") => {
                let Token::String(address) = tokens.next()? else {
                    return None;
                };
                let asks = css::asks::Asks::read(|| tokens.next());
                asks.map(|asks| Place::Address(asks.join(&address)))
            }
            Token::Function(name) if name.eq_ignore_ascii_case("local") => {
                let mut words = Vec::new();
                loop {
                    match tokens.next()? {
                        Token::ParenClose => break,
                        Token::String(name) if words.is_empty() => words.push(name.into_owned()),
                        Token::Ident(name) => words.push(name.into_owned()),
                        _ => return None,
                    }
                }
                Some(Place::Local(words.join(" ")))
            }
            _ => return None,
        };
        while let Some(token) = tokens.next() {
            let known: fn(&str) -> bool = match token {
                Token::Comma => break,
                Token::Function(name) if name.eq_ignore_ascii_case("format") => is_known_format,
                Token::Function(name) if name.eq_ignore_ascii_case("tech") => is_known_technique,
                _ => return None,
            };
            loop {
                match tokens.next()? {
                    Token::ParenClose => break,
                    Token::Comma => {}
                    Token::String(name) | Token::Ident(name) => {
                        if !known(&name) {
                            place = None;
                        }
                    }
                    _ => return None,
                }
            }
        }
        places.extend(place);
        if tokens.peek().is_none() {
            break;
        }
    }
    Some(places)
}

/// Returns the number or share a weight or width stands for.
fn plain_value(property: Property, value: &css::Value) -> css::Value {
    let share = |share: f64| css::Value::Percent(share);
    match value.word() {
        Some(Word::NORMAL) if property == Property::FONT_WIDTH => share(100.0),
        Some(Word::NORMAL) => css::Value::Number(400.0),
        Some(Word::BOLD | Word::BOLDER) => css::Value::Number(700.0),
        Some(Word::LIGHTER) => css::Value::Number(100.0),
        Some(Word::ULTRA_CONDENSED) => share(50.0),
        Some(Word::EXTRA_CONDENSED) => share(62.5),
        Some(Word::CONDENSED) => share(75.0),
        Some(Word::SEMI_CONDENSED) => share(87.5),
        Some(Word::SEMI_EXPANDED) => share(112.5),
        Some(Word::EXPANDED) => share(125.0),
        Some(Word::EXTRA_EXPANDED) => share(150.0),
        Some(Word::ULTRA_EXPANDED) => share(200.0),
        _ => value.clone(),
    }
}

/// Returns what a font offers by its descriptors. Those that are `auto` are as
/// the font itself has them, once it is there.
fn read_traits(values: &[String; DESCRIPTORS.len()], own: Option<&Face>) -> Traits {
    let own = own.map(Face::offers);
    let mut traits = Traits::default();
    if values[0] == "auto" {
        if let Some(own) = &own {
            (traits.slant, traits.most_slant) = (own.slant, own.most_slant);
        }
    } else if let Some(value) = css::parse::parse_longhand(Property::FONT_STYLE, &values[0]) {
        traits.slant = layout::fonts::slant(&value);
        if let Slant::Oblique(angle) = traits.slant {
            traits.most_slant = angle;
        }
    } else if let Some(angles) = values[0].strip_prefix("oblique ") {
        let mut angles = angles.split(' ').filter_map(|angle| {
            let text = format!("oblique {angle}");
            let value = css::parse::parse_longhand(Property::FONT_STYLE, &text)?;
            match layout::fonts::slant(&value) {
                Slant::Oblique(angle) => Some(angle),
                _ => Some(0.0),
            }
        });
        let (first, last) = (angles.next(), angles.next());
        traits.slant = Slant::Oblique(first.unwrap_or(0.0));
        traits.most_slant = last.or(first).unwrap_or(0.0);
    }
    let read = |property: Property, text: &str, usual: (f32, f32), own: Option<(f32, f32)>| {
        if text == "auto" {
            return own.unwrap_or(usual);
        }
        let number = |value: &css::Value| {
            let value = plain_value(property, value);
            match value {
                css::Value::Percent(share) => share as f32,
                other => other.number().unwrap_or(f64::from(usual.0)) as f32,
            }
        };
        let pair = read_pair(property, text);
        let pair = pair.map_or(usual, |(first, last)| (number(&first), number(&last)));
        (pair.0.min(pair.1), pair.0.max(pair.1))
    };
    let own_weight = own.map(|own| own.weight);
    traits.weight = read(Property::FONT_WEIGHT, &values[1], traits.weight, own_weight);
    let own_width = own.map(|own| own.width);
    traits.width = read(
        Property::FONT_WIDTH,
        &values[WIDTH],
        traits.width,
        own_width,
    );
    traits
}

/// Makes a font as text finds it.
fn make_face(family: &str, values: &[String; DESCRIPTORS.len()], source: Source) -> Rc<PageFace> {
    let settings = |property: Property, text: &str| {
        let value = css::parse::parse_longhand(property, text);
        value.map_or_else(Vec::new, |value| layout::features::settings(&value))
    };
    let own = match &source {
        Source::Loaded(own) => Some(&**own),
        _ => None,
    };
    let ranges = read_ranges(&values[3]).unwrap_or_default();
    let is_everything = ranges == [(0, 0x10_ffff)];
    let features = settings(Property::FONT_FEATURE_SETTINGS, &values[4]);
    let features = features.into_iter().map(|(tag, value)| font::Feature {
        tag,
        value: value.max(0.0) as u32,
    });
    let name = css::cascade::unquote(family).unwrap_or_else(|| family.to_owned());
    Rc::new(PageFace {
        family: name.to_lowercase(),
        traits: read_traits(values, own),
        ranges: if is_everything { Vec::new() } else { ranges },
        features: features.collect(),
        variations: settings(Property::FONT_VARIATION_SETTINGS, &values[5]),
        overrides: Overrides {
            ascent: read_share(&values[7]),
            descent: read_share(&values[8]),
            line_gap: read_share(&values[9]),
            size: read_share(&values[10]).unwrap_or(1.0),
        },
        source: RefCell::new(source),
        gives_way: matches!(&*values[6], "fallback" | "optional"),
        is_wanted: Cell::new(false),
    })
}

/// Returns the values of descriptors of a rule.
fn rule_values(list: &[(Box<str>, Box<str>)]) -> [String; DESCRIPTORS.len()] {
    std::array::from_fn(|at| {
        let (_, name, usual) = DESCRIPTORS[at];
        let find = |name: &str| {
            let found = list.iter().rfind(|(known, _)| **known == *name);
            found.and_then(|(_, value)| check(at, value))
        };
        let own = find(name).or_else(|| (at == WIDTH).then(|| find("font-stretch"))?);
        own.unwrap_or_else(|| {
            let is_open = at <= WIDTH;
            if is_open { "auto" } else { usual }.to_owned()
        })
    })
}

/// Returns the family a rule names, without quotes.
fn rule_family(list: &[(Box<str>, Box<str>)]) -> Option<String> {
    let (_, text) = list.iter().rfind(|(name, _)| **name == *"font-family")?;
    let value = css::parse::parse_longhand(Property::FONT_FAMILY, text)?;
    match value.items() {
        [css::Value::Text(name)] => Some(name.to_string()),
        [css::Value::Name(name) | css::Value::Phrase(name)] => Some(name.as_str().to_owned()),
        _ => None,
    }
}

/// Makes a `FontFace`.
fn new_face(web: &Web, proto: Obj, args: &[Value]) -> Result {
    let family = web.string(args[0]);
    let given = args.get(2).copied().unwrap_or(Value::UNDEFINED);
    let mut is_wrong = false;
    let values: [String; DESCRIPTORS.len()] = std::array::from_fn(|at| {
        let (name, _, usual) = DESCRIPTORS[at];
        let own = web.string_field(given, name);
        let own = own.or_else(|| (at == WIDTH).then(|| web.string_field(given, "stretch"))?);
        let Some(own) = own else {
            return usual.to_owned();
        };
        check(at, &own).unwrap_or_else(|| {
            is_wrong = true;
            usual.to_owned()
        })
    });
    let bytes = web.copy_bytes(args[1]);
    let places = match &bytes {
        Some(_) => Some(Vec::new()),
        None => read_places(&web.string(args[1])),
    };
    is_wrong |= places.is_none();
    let scope = web.scope();
    let loaded = web.new_promise();
    mark_handled(loaded);
    let family = shown_family(&family);
    let made = FaceData {
        face: RefCell::new(make_face(&family, &values, Source::Idle)),
        family: RefCell::new(family),
        values: RefCell::new(values),
        places: places.unwrap_or_default(),
        base: web.base_url(web.document()).to_string(),
        rule: None,
        status: Cell::new(Status::Unloaded),
        loaded,
        global: scope.global(),
    };
    let object = web.new_platform_with(proto, Interface::named("FontFace"), made);
    if is_wrong {
        finish(web, object, None, "SyntaxError");
    } else if let Some(bytes) = bytes {
        face(&object).status.set(Status::Loading);
        finish(web, object, read_font(web, bytes), "SyntaxError");
    }
    Ok(object.into())
}

/// Reads a font, or returns the one in use that was read from the same file.
fn read_font(web: &Web, file: Vec<u8>) -> Option<Arc<Face>> {
    let hash = ring::digest::digest(&ring::digest::SHA256, &file);
    let known = web.read_fonts.borrow().get(hash.as_ref()).cloned();
    if let Some(known) = known.and_then(|known| known.upgrade()) {
        return Some(known);
    }
    let bytes = font::unpack(file).filter(|bytes| font::is_font(bytes))?;
    let made = Face::new(Arc::new(Data::Owned(bytes)), 0).ok()?;
    let made = Arc::new(made);
    let mut all = web.read_fonts.borrow_mut();
    all.retain(|_, own| own.strong_count() > 0);
    all.insert(hash.as_ref().to_vec(), Arc::downgrade(&made));
    Some(made)
}

/// Notes that a font is there, or that there is none.
fn finish(web: &Web, object: Obj, found: Option<Arc<Face>>, error: &str) {
    let own = face(&object);
    let is_there = found.is_some();
    let source = found.map_or(Source::Failed, Source::Loaded);
    let made = make_face(&own.family.borrow(), &own.values.borrow(), source);
    *own.face.borrow_mut() = made;
    own.status.set(if is_there {
        Status::Loaded
    } else {
        Status::Failed
    });
    if is_there {
        web.resolve_promise(own.loaded, object.into());
    } else {
        let message = if error == "SyntaxError" {
            "The font could not be read."
        } else {
            "A network error occurred."
        };
        let _ = web.fail_dom(error, message);
        let error = web.take_exception();
        web.reject_promise(own.loaded, error);
    }
    let Some(holder) = web.known_font_set(own.global) else {
        return;
    };
    let fonts = set(&holder);
    let before = fonts.loading.borrow().len();
    fonts.loading.borrow_mut().retain(|known| *known != object);
    if fonts.loading.borrow().len() != before {
        let list = if is_there { &fonts.done } else { &fonts.failed };
        list.borrow_mut().push(object);
    }
    fill_book(web, fonts);
    settle_waits(web, fonts);
    look_later(web, holder);
}

/// Hands the fonts of a set to where text looks for them.
fn fill_book(web: &Web, fonts: &SetData) {
    let Some(scope) = web.scope_of(fonts.global) else {
        return;
    };
    let (ruled, added) = (fonts.ruled.borrow(), fonts.added.borrow());
    let all = ruled.iter().chain(&*added);
    let faces = all.map(|object| face(object).face.borrow().clone());
    scope.book.set_faces(faces.collect());
    scope.document().touch();
}

/// Answers promises whose fonts are all there.
fn settle_waits(web: &Web, fonts: &SetData) {
    let waits = std::mem::take(&mut *fonts.waits.borrow_mut());
    for (promise, faces) in waits {
        let failed = faces
            .iter()
            .find(|own| face(own).status.get() == Status::Failed);
        if let Some(failed) = failed {
            let result = face(failed).loaded;
            let error = result.data::<js::PromiseData>().map(|data| data.result());
            web.reject_promise(promise, error.unwrap_or(Value::UNDEFINED));
        } else if faces
            .iter()
            .all(|own| face(own).status.get() == Status::Loaded)
        {
            let values: Vec<Value> = faces.iter().map(|own| (*own).into()).collect();
            web.resolve_promise(promise, web.new_array(&values).into());
        } else {
            fonts.waits.borrow_mut().push((promise, faces));
        }
    }
}

/// Loads a font unless that happened before.
fn load(web: &Web, object: Obj) {
    let own = face(&object);
    if own.status.get() != Status::Unloaded {
        return;
    }
    own.status.set(Status::Loading);
    *own.face.borrow().source.borrow_mut() = Source::Loading;
    if let Some(holder) = web.known_font_set(own.global) {
        let fonts = set(&holder);
        let is_member =
            fonts.ruled.borrow().contains(&object) || fonts.added.borrow().contains(&object);
        if is_member {
            note_loading(web, holder, object);
        }
    }
    try_place(web, object, 0);
}

/// Notes that a set has a font that is being loaded.
fn note_loading(web: &Web, holder: Obj, object: Obj) {
    let fonts = set(&holder);
    let is_first = fonts.loading.borrow().is_empty();
    fonts.loading.borrow_mut().push(object);
    if !is_first {
        return;
    }
    if fonts.is_settled.replace(false) {
        fonts.ready.set(web.new_promise());
    }
    web.queue_task(vec![holder.erase()], |web, held| {
        let holder: Obj = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
        tell(web, holder, "loading", &[]);
    });
}

/// Tells programs about fonts of a set.
fn tell(web: &Web, holder: Obj, kind: &str, faces: &[Obj]) {
    let Some(scope) = web.scope_of(set(&holder).global) else {
        return;
    };
    web.in_realm(scope.realm(), || {
        let values: Vec<Value> = faces.iter().map(|own| (*own).into()).collect();
        let fields = [("fontfaces", web.new_array(&values).into())];
        let interface = Interface::named("FontFaceSetLoadEvent");
        let made = event::new_event(web, interface, kind, 0, &fields);
        event::dispatch(web, holder, made);
    });
}

/// Loads a font from one of its places, or the next one if that fails.
fn try_place(web: &Web, object: Obj, at: usize) {
    let own = face(&object);
    let Some(place) = own.places.get(at) else {
        web.queue_task(vec![object.erase()], |web, held| {
            let object: Obj = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            finish_in_realm(web, object, None);
        });
        return;
    };
    let address = match place {
        Place::Local(name) => {
            let system = System::get();
            let number = system.named(&name.to_lowercase());
            let Some(found) = number.and_then(|number| system.face(number)) else {
                return try_place(web, object, at + 1);
            };
            web.queue_task(vec![object.erase()], |web, held| {
                let object: Obj = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
                finish_in_realm(web, object, Some(found));
            });
            return;
        }
        Place::Address(address) => address,
    };
    let base = url::Url::parse(&own.base, None);
    let (address, asks) = css::asks::Asks::of(address);
    let Some(url) = url::Url::parse(address, base.as_ref()) else {
        return try_place(web, object, at + 1);
    };
    let document = web
        .scope_of(own.global)
        .expect("fonts belong to globals")
        .document();
    web.hold_load(document);
    let mut request = web
        .request(document, url, "font")
        .shared_with(Some(""))
        .asking(&asks);
    let sheet = web.find_sheet(document, &|sheet| sheet.source.borrow().base == own.base);
    request.initiator = sheet.map_or("css", |sheet| sheet.maker());
    request.sheet = Some(own.base.clone());
    web.refer_to_sheet(&mut request, document);
    web.guard(&mut request, document, None);
    let held = vec![object.erase(), document.erase()];
    web.fetch(request, held, move |web, held, outcome| {
        let object: Obj = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
        let document: NodeRef = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
        let response = outcome.ok().filter(|response| {
            let is_checked = asks.integrity.as_ref().is_some_and(|own| !own.is_empty());
            let is_hidden = asks.cross_origin.is_none() && response.tainting != Tainting::Basic;
            crate::integrity::fits(&asks, response)
                && !(is_checked && is_hidden)
                && response.tainting != Tainting::Opaque
                && (response.status == 0 || (200..300).contains(&response.status))
        });
        match response.and_then(|response| read_font(web, response.body)) {
            Some(found) => finish_in_realm(web, object, Some(found)),
            None => try_place(web, object, at + 1),
        }
        web.release_load(document);
    });
}

/// Notes how loading a font ended, in the realm of the font.
fn finish_in_realm(web: &Web, object: Obj, found: Option<Arc<Face>>) {
    let Some(scope) = web.scope_of(face(&object).global) else {
        return;
    };
    web.enter(scope.realm(), || {
        finish(web, object, found, "NetworkError");
        Ok(())
    });
}

/// Looks in a task whether everything of a set is there.
fn look_later(web: &Web, holder: Obj) {
    if set(&holder).is_due.replace(true) {
        return;
    }
    web.queue_task(vec![holder.erase()], |web, held| {
        let holder: Obj = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
        set(&holder).is_due.set(false);
        look(web, holder);
    });
}

/// Reports whether a set has fonts nobody asked for so far, which text may need.
fn has_unloaded(fonts: &SetData) -> bool {
    let (ruled, added) = (fonts.ruled.borrow(), fonts.added.borrow());
    let mut all = ruled.iter().chain(&*added);
    all.any(|own| face(own).status.get() == Status::Unloaded)
}

/// Tells programs if everything of a set is there.
fn look(web: &Web, holder: Obj) {
    let fonts = set(&holder);
    let Some(scope) = web.scope_of(fonts.global) else {
        return;
    };
    if scope.window.is_some() {
        let document = scope.document();
        let is_open = crate::document::info(document)
            .is_none_or(|info| info.ready.get() == Ready::Loading || info.sheets_waiting.get() > 0);
        if is_open {
            return;
        }
        if !web.is_unseen.get() && has_unloaded(fonts) {
            let _ = web.view_of(document);
        }
    }
    if !fonts.loading.borrow().is_empty() {
        return;
    }
    let done = web_list(web, &fonts.done);
    let failed = web_list(web, &fonts.failed);
    if !fonts.is_settled.replace(true) {
        web.enter(scope.realm(), || {
            web.resolve_promise(fonts.ready.get(), holder.into());
            Ok(())
        });
    }
    if !done.is_empty() || !failed.is_empty() {
        tell(web, holder, "loadingdone", &done);
        if !failed.is_empty() {
            tell(web, holder, "loadingerror", &failed);
        }
    }
}

/// Takes the fonts of a list and keeps them alive.
fn web_list<'w>(web: &'w Web, list: &RefCell<Vec<Obj>>) -> gc::List<'w, Obj> {
    gc::List::from_vec(&web.heap, std::mem::take(&mut *list.borrow_mut()))
}

/// Returns the fonts a text in some font needs.
///
/// # Errors
///
/// Fails when the font is not written as it should be.
fn wanted(web: &Web, fonts: &SetData, font: &str, text: &str) -> Result<Vec<Obj>> {
    let mut found = Vec::new();
    let context = css::parse::Context::default();
    let is_font = css::parse::parse(Property::FONT, font, context, &mut found);
    let is_open = |value: &css::Value| {
        matches!(value, css::Value::Raw(_) | css::Value::Part(..))
            || value.word().is_some_and(Word::is_global)
    };
    if !is_font || found.iter().any(|(_, value)| is_open(value)) {
        let message = format!("Could not resolve '{font}' as a font.");
        return Err(web.fail_dom("SyntaxError", &message));
    }
    let get = |property: Property| {
        let value = found.iter().find(|(own, _)| *own == property);
        value.map_or_else(|| property.initial(), |(_, value)| value.clone())
    };
    let number = |property: Property| match plain_value(property, &get(property)) {
        css::Value::Percent(share) => share as f32,
        other => other.number().unwrap_or(400.0) as f32,
    };
    let wish = Wish {
        weight: number(Property::FONT_WEIGHT),
        width: number(Property::FONT_WIDTH),
        slant: layout::fonts::slant(&get(Property::FONT_STYLE)),
    };
    let Some(scope) = web.scope_of(fonts.global) else {
        return Ok(Vec::new());
    };
    let mut faces = Vec::new();
    for item in get(Property::FONT_FAMILY).items() {
        let name = match item {
            css::Value::Name(name) | css::Value::Phrase(name) => name.as_str().to_lowercase(),
            css::Value::Text(name) => name.to_lowercase(),
            _ => continue,
        };
        faces.extend(scope.book.matching(&name, &wish, text));
    }
    let (ruled, added) = (fonts.ruled.borrow(), fonts.added.borrow());
    let all = ruled.iter().chain(&*added);
    let fitting = all.filter(|object| {
        let own = face(object).face.borrow();
        faces.iter().any(|face| Rc::ptr_eq(face, &own))
    });
    Ok(fitting.copied().collect())
}

/// Loads the fonts a text needs.
fn load_for(web: &Web, this: Obj, args: &[Value]) -> Result {
    web.sync_fonts(set(&this).global);
    let fonts = set(&this);
    let faces = wanted(web, fonts, &web.string(args[0]), &web.string(args[1]))?;
    let promise = web.new_promise();
    fonts.waits.borrow_mut().push((promise, faces.clone()));
    for own in faces {
        load(web, own);
    }
    settle_waits(web, fonts);
    Ok(promise.into())
}

/// Adds a font to a set.
fn add(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = web.to_object(args[0])?;
    let fonts = set(&this);
    if face(&own).rule.is_some() {
        let message = "Cannot add a CSS-connected FontFace.";
        return Err(web.fail_dom("InvalidModificationError", message));
    }
    if fonts.added.borrow().contains(&own) {
        return Ok(this.into());
    }
    fonts.added.borrow_mut().push(own);
    web.add_entry(fonts.store, own.into(), own.into());
    if face(&own).status.get() == Status::Loading {
        note_loading(web, this, own);
    }
    fill_book(web, fonts);
    Ok(this.into())
}

/// Removes a font from a set.
fn delete(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = web.to_object(args[0])?;
    let fonts = set(&this);
    let before = fonts.added.borrow().len();
    fonts.added.borrow_mut().retain(|known| *known != own);
    if fonts.added.borrow().len() == before {
        return Ok(Value::FALSE);
    }
    web.remove_entry(fonts.store, own.into());
    fonts.loading.borrow_mut().retain(|known| *known != own);
    fill_book(web, fonts);
    look_later(web, this);
    Ok(Value::TRUE)
}

/// Removes all fonts programs added.
fn clear(web: &Web, this: Obj, _: &[Value]) -> Result {
    let fonts = set(&this);
    let all = web_list(web, &fonts.added);
    for own in all.iter() {
        web.remove_entry(fonts.store, (*own).into());
    }
    fonts
        .loading
        .borrow_mut()
        .retain(|known| !all.contains(known));
    fill_book(web, fonts);
    look_later(web, this);
    Ok(Value::UNDEFINED)
}

/// Changes a descriptor of a font.
fn change(web: &Web, this: Obj, at: usize, value: Value) -> Result {
    let text = web.string(value);
    let Some(text) = check(at, &text) else {
        let message = format!(
            "Failed to set '{}' as a property value.",
            text.escape_debug()
        );
        return Err(web.fail_dom("SyntaxError", &message));
    };
    let own = face(&this);
    if let Some(rule) = &own.rule
        && let RuleKind::FontFace(list, _) = &rule.kind
    {
        let name = DESCRIPTORS[at].1;
        let mut list = list.borrow_mut();
        list.retain(|(known, _)| **known != *name);
        list.push((name.into(), text.as_str().into()));
    }
    own.values.borrow_mut()[at] = text;
    refresh(web, this);
    Ok(Value::UNDEFINED)
}

/// Makes a font anew as text finds it after it was changed.
fn refresh(web: &Web, object: Obj) {
    let own = face(&object);
    let source = own.face.borrow().source.borrow().clone();
    let made = make_face(&own.family.borrow(), &own.values.borrow(), source);
    *own.face.borrow_mut() = made;
    if let Some(holder) = web.known_font_set(own.global) {
        fill_book(web, set(&holder));
    }
}

impl Web {
    /// Returns the set of fonts of a global object, if somebody needed it.
    fn known_font_set(&self, global: Obj) -> Option<Obj> {
        crate::object::head(&global)?.kept("fonts")?.as_object()
    }

    /// Returns the set of fonts of a global object.
    fn font_set(&self, scope: &Scope) -> Obj {
        let global = scope.global();
        if let Some(known) = self.known_font_set(global) {
            return known;
        }
        self.in_realm(scope.realm(), || {
            let made = SetData {
                global,
                store: self.new_collection(false),
                ruled: RefCell::default(),
                added: RefCell::default(),
                loading: RefCell::default(),
                done: RefCell::default(),
                failed: RefCell::default(),
                ready: Cell::new(self.new_promise()),
                is_settled: Cell::new(false),
                is_due: Cell::new(false),
                waits: RefCell::default(),
            };
            let made = self.new_platform(Interface::named("FontFaceSet"), made);
            if let Some(head) = crate::object::head(&global) {
                head.keep("fonts", made.into());
            }
            made
        })
    }

    /// Brings the fonts of rules up to date.
    fn sync_fonts(&self, global: Obj) {
        if let Some(scope) = self.scope_of(global)
            && scope.window.is_some()
        {
            self.looks(scope.document());
        }
    }

    /// Takes over the fonts the rules of a document describe.
    pub fn take_fonts(&self, document: NodeRef, looks: &Looks) {
        let Some(scope) = self
            .global_for(document)
            .and_then(|global| self.scope_of(global))
        else {
            return;
        };
        let rules = looks.styles.rules(document);
        let rules = rules.map_or_else(Vec::new, |rules| rules.fonts.clone());
        let known = self.known_font_set(scope.global());
        if rules.is_empty() && known.is_none_or(|known| set(&known).ruled.borrow().is_empty()) {
            return;
        }
        scope.book.set_values(FontValues::read(&rules));
        let holder = self.font_set(scope);
        let fonts = set(&holder);
        let before = web_list(self, &fonts.ruled);
        let mut made = gc::List::new(&self.heap);
        self.in_realm(scope.realm(), || {
            for rule in rules {
                let RuleKind::FontFace(list, source) = &rule.kind else {
                    continue;
                };
                let list = list.borrow();
                let known = before.iter().find(|own| {
                    let other = face(own).rule.as_ref();
                    other.is_some_and(|other| Rc::ptr_eq(other, &rule))
                });
                if let Some(known) = known {
                    let own = face(known);
                    let values = rule_values(&list);
                    let is_changed = *own.values.borrow() != values;
                    if is_changed {
                        *own.values.borrow_mut() = values;
                        let source = own.face.borrow().source.borrow().clone();
                        let made = make_face(&own.family.borrow(), &own.values.borrow(), source);
                        *own.face.borrow_mut() = made;
                    }
                    made.push(*known);
                    continue;
                }
                let places = list.iter().rfind(|(name, _)| **name == *"src");
                let places = places.and_then(|(_, text)| read_places(text));
                let (Some(family), Some(places)) = (rule_family(&list), places) else {
                    continue;
                };
                let values = rule_values(&list);
                let family = shown_family(&family);
                let loaded = self.new_promise();
                mark_handled(loaded);
                let data = FaceData {
                    face: RefCell::new(make_face(&family, &values, Source::Idle)),
                    family: RefCell::new(family),
                    values: RefCell::new(values),
                    places,
                    base: source.base.clone(),
                    rule: Some(rule.clone()),
                    status: Cell::new(Status::Unloaded),
                    loaded,
                    global: scope.global(),
                };
                made.push(self.new_platform(Interface::named("FontFace"), data));
            }
        });
        self.clear_entries(fonts.store);
        for own in made.iter().chain(&*fonts.added.borrow()) {
            self.add_entry(fonts.store, (*own).into(), (*own).into());
        }
        *fonts.ruled.borrow_mut() = made.iter().copied().collect();
        fonts
            .loading
            .borrow_mut()
            .retain(|own| made.contains(own) || fonts.added.borrow().contains(own));
        let (ruled, added) = (fonts.ruled.borrow(), fonts.added.borrow());
        let all = ruled.iter().chain(&*added);
        let faces = all.map(|object| face(object).face.borrow().clone());
        scope.book.set_faces(faces.collect());
    }

    /// Loads the fonts text needed that are not there.
    pub fn load_wishes(&self, scope: &Scope) {
        if !scope.book.take_wishes() {
            return;
        }
        let Some(holder) = self.known_font_set(scope.global()) else {
            return;
        };
        let fonts = set(&holder);
        let all: Vec<Obj> = {
            let (ruled, added) = (fonts.ruled.borrow(), fonts.added.borrow());
            let all = ruled.iter().chain(&*added);
            all.filter(|own| face(own).face.borrow().is_wanted.get())
                .copied()
                .collect()
        };
        self.in_realm(scope.realm(), || {
            for own in all {
                load(self, own);
            }
        });
    }

    /// Asks for the fonts that the text of a document needs before the document
    /// is complete, which keeps it from being complete until they are there. A
    /// document whose rules describe no fonts is not laid out for it.
    pub fn seek_fonts(&self, document: NodeRef) {
        let Some(global) = self.global_for(document) else {
            return;
        };
        if self.is_unseen.get() {
            return;
        }
        self.sync_fonts(global);
        let holder = self.known_font_set(global);
        if holder.is_some_and(|holder| has_unloaded(set(&holder))) {
            let _ = self.view_of(document);
        }
    }

    /// Looks whether all fonts of a document are there now that it is further.
    pub fn check_fonts(&self, document: NodeRef) {
        if let Some(global) = self.global_for(document)
            && let Some(holder) = self.known_font_set(global)
        {
            look_later(self, holder);
        }
    }
}

/// Returns the fonts of a document or worker.
fn fonts_of(web: &Web, global: Option<Obj>) -> Result {
    let scope = global.and_then(|global| web.scope_of(global));
    let scope = scope.unwrap_or_else(|| web.scope());
    Ok(web.font_set(scope).into())
}

/// Returns a descriptor of a font.
fn value(web: &Web, this: Obj, at: usize) -> Result {
    Ok(web.text(&face(&this).values.borrow()[at]))
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "Document",
        &[call("fonts", |web, this, _| {
            fonts_of(web, web.global_for(web.node(this)))
        })],
    ),
    (
        "WorkerGlobalScope",
        &[call("fonts", |web, this, _| fonts_of(web, Some(this)))],
    ),
    (
        "FontFace",
        &[
            call(NEW, new_face),
            both(
                "family",
                |web, this, _| Ok(web.text(&face(&this).family.borrow())),
                |web, this, args| {
                    let name = shown_family(&web.string(args[0]));
                    *face(&this).family.borrow_mut() = name;
                    refresh(web, this);
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "style",
                |web, this, _| value(web, this, 0),
                |web, this, args| change(web, this, 0, args[0]),
            ),
            both(
                "weight",
                |web, this, _| value(web, this, 1),
                |web, this, args| change(web, this, 1, args[0]),
            ),
            both(
                "width",
                |web, this, _| value(web, this, WIDTH),
                |web, this, args| change(web, this, WIDTH, args[0]),
            ),
            both(
                "stretch",
                |web, this, _| value(web, this, WIDTH),
                |web, this, args| change(web, this, WIDTH, args[0]),
            ),
            both(
                "unicodeRange",
                |web, this, _| value(web, this, 3),
                |web, this, args| change(web, this, 3, args[0]),
            ),
            both(
                "featureSettings",
                |web, this, _| value(web, this, 4),
                |web, this, args| change(web, this, 4, args[0]),
            ),
            both(
                "variationSettings",
                |web, this, _| value(web, this, 5),
                |web, this, args| change(web, this, 5, args[0]),
            ),
            both(
                "display",
                |web, this, _| value(web, this, 6),
                |web, this, args| change(web, this, 6, args[0]),
            ),
            both(
                "ascentOverride",
                |web, this, _| value(web, this, 7),
                |web, this, args| change(web, this, 7, args[0]),
            ),
            both(
                "descentOverride",
                |web, this, _| value(web, this, 8),
                |web, this, args| change(web, this, 8, args[0]),
            ),
            both(
                "lineGapOverride",
                |web, this, _| value(web, this, 9),
                |web, this, args| change(web, this, 9, args[0]),
            ),
            both(
                "sizeAdjust",
                |web, this, _| value(web, this, 10),
                |web, this, args| change(web, this, 10, args[0]),
            ),
            call("status", |web, this, _| {
                Ok(web.text(face(&this).status.get().name()))
            }),
            call("loaded", |_, this, _| Ok(face(&this).loaded.into())),
            call("load", |web, this, _| {
                load(web, this);
                Ok(face(&this).loaded.into())
            }),
        ],
    ),
    (
        "FontFaceSet",
        &[
            call(STORE, |web, this, _| {
                web.sync_fonts(set(&this).global);
                Ok(set(&this).store.into())
            }),
            call("add", add),
            call("delete", delete),
            call("clear", clear),
            call("load", load_for),
            call("check", |web, this, args| {
                web.sync_fonts(set(&this).global);
                let (font, text) = (web.string(args[0]), web.string(args[1]));
                let faces = wanted(web, set(&this), &font, &text)?;
                let mut states = faces.iter().map(|own| face(own).status.get());
                Ok(states.all(|status| status == Status::Loaded).into())
            }),
            call("ready", |web, this, _| {
                look_later(web, this);
                let global = set(&this).global;
                if let Some(scope) = web.scope_of(global)
                    && scope.window.is_some()
                {
                    let _ = web.view_of(scope.document());
                }
                Ok(set(&this).ready.get().into())
            }),
            call("status", |web, this, _| {
                let is_done = set(&this).loading.borrow().is_empty();
                Ok(web.text(if is_done { "loaded" } else { "loading" }))
            }),
        ],
    ),
];
