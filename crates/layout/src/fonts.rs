//! The fonts a style asks for, among those of the page and the system.

use crate::features::{self, Caps};
use crate::font_values::{Colors, FontValues, family_name, palette_of};
use css::Property;
use css::Word;
use css::style::{FontSizes, Style};
use css::value::Value;
use dom::FastMap;
use font::{Face, Feature, Font, Slant, System, Traits, Wish, normalize};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

/// How far letters lean that are made to.
const LEAN: f32 = 0.25;
/// How much bolder letters get that are made to, as a share of their size.
const BOLD: f32 = 1.0 / 24.0;
/// How large small capitals are that are made from large ones.
pub const SMALL: f32 = 0.7;

/// The names of generic families, which in quotes name a font of that name.
const GENERIC: [&str; 7] = [
    "serif",
    "sans-serif",
    "system-ui",
    "cursive",
    "fantasy",
    "math",
    "monospace",
];

/// What a font of the page is made of.
#[derive(Clone, Debug, Default)]
pub enum Source {
    /// Nothing was asked for so far.
    #[default]
    Idle,
    /// It is being loaded.
    Loading,
    /// It is there.
    Loaded(Arc<Face>),
    /// It could not be loaded.
    Failed,
}

/// Sizes of a font that the page says are others, as shares of its size.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Overrides {
    /// How far letters go up.
    pub ascent: Option<f32>,
    /// How far they go down.
    pub descent: Option<f32>,
    /// The space between lines.
    pub line_gap: Option<f32>,
    /// How much larger all of it is.
    pub size: f32,
}

impl Default for Overrides {
    fn default() -> Overrides {
        Overrides {
            ascent: None,
            descent: None,
            line_gap: None,
            size: 1.0,
        }
    }
}

/// A font of the page.
#[derive(Debug, Default)]
pub struct PageFace {
    /// The name of its family in small letters.
    pub family: String,
    /// What it offers.
    pub traits: Traits,
    /// The characters it is for, all if empty.
    pub ranges: Vec<(u32, u32)>,
    /// Features it always has.
    pub features: Vec<Feature>,
    /// Places of its axes.
    pub variations: Vec<([u8; 4], f64)>,
    /// Sizes that are others than those of the font.
    pub overrides: Overrides,
    /// The font itself.
    pub source: RefCell<Source>,
    /// Whether text goes on with other fonts soon if it takes long to load.
    pub gives_way: bool,
    /// Whether text needed it before it was there.
    pub is_wanted: Cell<bool>,
}

impl PageFace {
    /// Reports whether it is for a character.
    fn is_for(&self, c: char) -> bool {
        let c = c as u32;
        self.ranges.is_empty()
            || self
                .ranges
                .iter()
                .any(|(first, last)| (*first..=*last).contains(&c))
    }
}

/// A font as text uses it.
#[derive(Debug)]
pub struct Used {
    /// The font.
    pub font: Font,
    /// The size of letters.
    pub size: f32,
    /// How far they are made to lean, as a share of their height.
    pub lean: f32,
    /// How much bolder they are made, as a share of the size.
    pub bold: f32,
    /// How far lines go up, in pixels.
    pub ascent: f32,
    /// How far lines go down.
    pub descent: f32,
    /// The space between lines.
    pub line_gap: f32,
    /// The sizes of the font itself, in its units.
    pub metrics: font::Metrics,
    /// Features the page gave to it.
    pub features: Vec<Feature>,
}

impl Used {
    /// Returns pixels for units of the font.
    #[inline]
    pub fn scale(&self) -> f32 {
        self.size / self.font.face.units
    }
}

/// How many styles with different fonts are compared with a new one.
const MOST_RECENT: usize = 16;

/// The fonts of a page.
#[derive(Default)]
pub struct Book {
    /// Those it brought itself.
    faces: RefCell<Vec<Rc<PageFace>>>,
    /// The names it gave to palettes and values of features.
    values: RefCell<Rc<FontValues>>,
    /// Sets by the address of the values they were made for, which are kept,
    /// and the way of writing.
    near: RefCell<FastMap<(usize, u64), (Rc<Style>, Rc<FontSet>)>>,
    /// Sets by the text of all values that matter.
    sets: RefCell<FastMap<String, Rc<FontSet>>>,
    /// The last styles whose values were looked at, with their sets.
    recent: RefCell<Vec<(Rc<Style>, Rc<FontSet>)>>,
    /// Whether some font of the page is wanted that is not there.
    has_wishes: Rc<Cell<bool>>,
    /// How often the fonts changed.
    version: Cell<u64>,
    /// Texts that were turned into glyphs.
    pub(crate) runs: crate::runs::Runs,
}

/// A family that is tried.
#[derive(Clone, Debug)]
enum Family {
    /// Fonts of the page, the last best.
    Page(Vec<Rc<PageFace>>),
    /// A font of the system.
    System(u32),
}

/// The fonts of a style.
pub struct FontSet {
    /// The size that is asked for.
    pub size: f32,
    /// How letters should look.
    wish: Wish,
    /// The families in the order they are tried.
    families: Vec<Family>,
    /// The features that are asked for.
    pub features: Vec<Feature>,
    /// How capitals are shown.
    pub caps: Caps,
    /// Places of axes that are asked for.
    variations: Vec<([u8; 4], f64)>,
    /// Whether axes for the size follow the size.
    follows_size: bool,
    /// Whether letters are made bold and made to lean.
    synthesis: (bool, bool),
    /// The size of small letters as a share of the size, if one is asked for.
    adjust: Option<(Word, Option<f32>)>,
    /// Whether letters may start between pixels.
    pub is_exact: bool,
    /// Whether lines go down the page with letters upright, so that letters
    /// take up their height along them.
    is_upright: bool,
    /// Whether pictures are preferred, or text, or neither.
    pub emoji: Option<bool>,
    /// The fonts by their face.
    used: RefCell<FastMap<usize, Rc<Used>>>,
    /// The fonts of characters.
    found: RefCell<FastMap<(char, bool), Rc<Used>>>,
    /// Whether the characters of ASCII are certain to be of the first font.
    plain: [Cell<bool>; 128],
    /// How much closer pairs of letters of different texts are.
    pub(crate) kerns: RefCell<FastMap<(char, char), f32>>,
    /// How wide letters are on their own.
    pub(crate) letters: RefCell<FastMap<char, f32>>,
    /// The sizes units stand for, once the first font is certain.
    sizes: Cell<Option<FontSizes>>,
    /// The first font, which gives lines their height.
    first: RefCell<Option<Rc<Used>>>,
    /// Where to note that a font of the page is wanted.
    has_wishes: Rc<Cell<bool>>,
    /// The colours asked of fonts with colours of their own.
    colors: Colors,
    /// The names the page gave to values of features.
    values: Rc<FontValues>,
    /// What `font-variant-alternates` says.
    alternates: Value,
}

/// The properties fonts depend on.
const PROPERTIES: [Property; 24] = [
    Property::FONT_FAMILY,
    Property::FONT_FEATURE_SETTINGS,
    Property::FONT_KERNING,
    Property::FONT_OPTICAL_SIZING,
    Property::FONT_PALETTE,
    Property::FONT_SIZE,
    Property::FONT_SIZE_ADJUST,
    Property::FONT_STYLE,
    Property::FONT_SYNTHESIS_SMALL_CAPS,
    Property::FONT_SYNTHESIS_STYLE,
    Property::FONT_SYNTHESIS_WEIGHT,
    Property::FONT_VARIANT_ALTERNATES,
    Property::FONT_VARIANT_CAPS,
    Property::FONT_VARIANT_EAST_ASIAN,
    Property::FONT_VARIANT_EMOJI,
    Property::FONT_VARIANT_LIGATURES,
    Property::FONT_VARIANT_NUMERIC,
    Property::FONT_VARIANT_POSITION,
    Property::FONT_VARIATION_SETTINGS,
    Property::FONT_WEIGHT,
    Property::FONT_WIDTH,
    Property::TEXT_RENDERING,
    Property::TEXT_ORIENTATION,
    Property::WRITING_MODE,
];

impl Book {
    /// Replaces the fonts the page brought.
    pub fn set_faces(&self, faces: Vec<Rc<PageFace>>) {
        *self.faces.borrow_mut() = faces;
        self.forget();
    }

    /// Returns the fonts the page brought.
    pub fn faces(&self) -> Vec<Rc<PageFace>> {
        self.faces.borrow().clone()
    }

    /// Replaces the names the page gave to palettes and values of features.
    pub fn set_values(&self, values: FontValues) {
        if **self.values.borrow() != values {
            *self.values.borrow_mut() = Rc::new(values);
            self.forget();
        }
    }

    /// Forgets what was chosen, because a font came or left.
    pub fn forget(&self) {
        self.version.set(self.version.get() + 1);
        self.near.borrow_mut().clear();
        self.recent.borrow_mut().clear();
        self.sets.borrow_mut().clear();
        self.runs.clear();
    }

    /// Returns a number that grows whenever fonts come or leave.
    pub fn version(&self) -> u64 {
        self.version.get()
    }

    /// Reports whether text needed fonts that are not there, once.
    pub fn take_wishes(&self) -> bool {
        self.has_wishes.replace(false)
    }

    /// Returns the fonts of a style.
    pub fn set(&self, style: &Rc<Style>) -> Rc<FontSet> {
        let way = match style.word(Property::WRITING_MODE) {
            Word::HORIZONTAL_TB => 0,
            way => u64::from(way.0) << 32 | u64::from(style.word(Property::TEXT_ORIENTATION).0),
        };
        let near = (style.address(Property::FONT_FAMILY), way);
        if let Some((_, set)) = self.near.borrow().get(&near) {
            return set.clone();
        }
        let known = self.recall(style);
        let set = known.unwrap_or_else(|| self.look_up(style));
        let mut nearest = self.near.borrow_mut();
        if nearest.len() > 512 {
            nearest.clear();
        }
        nearest.insert(near, (style.clone(), set.clone()));
        set
    }

    /// Returns the fonts of another style with the same values, if it is one
    /// of the last ones.
    fn recall(&self, style: &Style) -> Option<Rc<FontSet>> {
        let recent = self.recent.borrow();
        let quick = [Property::FONT_SIZE, Property::FONT_WEIGHT];
        let is_alike = |other: &Style| {
            let mut properties = quick.iter().chain(&PROPERTIES);
            properties.all(|property| style.get(*property) == other.get(*property))
        };
        let found = recent.iter().rev().find(|(other, _)| is_alike(other));
        found.map(|(_, set)| set.clone())
    }

    /// Returns the fonts of a style, found by the text of its values.
    fn look_up(&self, style: &Rc<Style>) -> Rc<FontSet> {
        let mut key = String::new();
        for property in PROPERTIES {
            style.get(property).write(&mut key);
            key.push(';');
        }
        let known = self.sets.borrow().get(&key).cloned();
        let set = known.unwrap_or_else(|| {
            let set = Rc::new(self.make(style));
            self.sets.borrow_mut().insert(key, set.clone());
            set
        });
        let mut recent = self.recent.borrow_mut();
        if recent.len() >= MOST_RECENT {
            recent.remove(0);
        }
        recent.push((style.clone(), set.clone()));
        set
    }

    /// Returns the fonts of the page in a family.
    fn page_family(&self, name: &str) -> Vec<Rc<PageFace>> {
        let faces = self.faces.borrow();
        let own = faces.iter().filter(|face| face.family == name);
        own.cloned().collect()
    }

    /// Returns the fonts of the page in a family that fit best and are for some
    /// character of a text.
    pub fn matching(&self, family: &str, wish: &Wish, text: &str) -> Vec<Rc<PageFace>> {
        let mut faces = best_faces(self.page_family(family), wish);
        faces.retain(|face| text.chars().any(|c| face.is_for(c)));
        faces
    }

    /// Finds the fonts of a style.
    fn make(&self, style: &Style) -> FontSet {
        let wish = Wish {
            weight: style.number(Property::FONT_WEIGHT) as f32,
            width: match style.get(Property::FONT_WIDTH) {
                Value::Percent(percent) => *percent as f32,
                _ => 100.0,
            },
            slant: slant(style.get(Property::FONT_STYLE)),
        };
        let system = System::get();
        let mut families = Vec::new();
        for item in style.get(Property::FONT_FAMILY).items() {
            let Some(name) = family_name(item) else {
                continue;
            };
            let own = self.page_family(&name);
            if !own.is_empty() && item.word().is_none() {
                families.push(Family::Page(best_faces(own, &wish)));
            } else if matches!(item, Value::Text(_)) && GENERIC.contains(&name.as_str()) {
                continue;
            } else if let Some(number) = system.choose(&name, &wish) {
                families.push(Family::System(number));
            }
        }
        if families.is_empty() {
            families.extend(system.choose("serif", &wish).map(Family::System));
        }
        let adjust = style.get(Property::FONT_SIZE_ADJUST).items();
        let adjust = (!adjust[0].is(Word::NONE)).then(|| {
            let measure = adjust[0].word().filter(|word| *word != Word::FROM_FONT);
            let share = adjust.last().and_then(Value::number);
            (
                measure.unwrap_or(Word::EX_HEIGHT),
                share.map(|share| share as f32),
            )
        });
        FontSet {
            size: style.font_size() as f32,
            wish,
            families,
            features: features::features(style),
            caps: features::caps(style),
            variations: features::settings(style.get(Property::FONT_VARIATION_SETTINGS)),
            follows_size: style.word(Property::FONT_OPTICAL_SIZING) != Word::NONE,
            synthesis: (
                style.word(Property::FONT_SYNTHESIS_WEIGHT) != Word::NONE,
                style.word(Property::FONT_SYNTHESIS_STYLE) != Word::NONE,
            ),
            adjust,
            is_exact: style.word(Property::TEXT_RENDERING) == Word::GEOMETRICPRECISION,
            is_upright: style.word(Property::TEXT_ORIENTATION) == Word::UPRIGHT
                && style
                    .word(Property::WRITING_MODE)
                    .name()
                    .starts_with("vertical"),
            emoji: match style.word(Property::FONT_VARIANT_EMOJI) {
                Word::EMOJI => Some(true),
                Word::TEXT => Some(false),
                _ => None,
            },
            colors: self.values.borrow().colors(style),
            values: self.values.borrow().clone(),
            alternates: style.get(Property::FONT_VARIANT_ALTERNATES).clone(),
            used: RefCell::default(),
            found: RefCell::default(),
            plain: std::array::from_fn(|_| Cell::new(false)),
            kerns: RefCell::default(),
            letters: RefCell::default(),
            sizes: Cell::default(),
            first: RefCell::default(),
            has_wishes: self.has_wishes.clone(),
        }
    }
}

/// Reads how letters should lean.
pub fn slant(value: &Value) -> Slant {
    match value {
        Value::Word(Word::ITALIC) => Slant::Italic,
        Value::Word(Word::OBLIQUE) => Slant::Oblique(14.0),
        Value::List(items) => {
            let angle = items.last().and_then(Value::canonical);
            Slant::Oblique(angle.unwrap_or(14.0) as f32)
        }
        _ => Slant::Upright,
    }
}

/// Returns the fonts of a family that fit best, all with the same traits, the
/// last of the page first.
fn best_faces(faces: Vec<Rc<PageFace>>, wish: &Wish) -> Vec<Rc<PageFace>> {
    let best = font::choose(faces.iter().map(|face| face.traits), wish);
    let Some(best) = best.map(|at| faces[at].traits) else {
        return Vec::new();
    };
    let fitting = faces.into_iter().rev().filter(|face| face.traits == best);
    fitting.collect()
}

impl FontSet {
    /// Returns the font that gives lines their height: a font the page named
    /// first whose range has the space, with a glyph for it or without, and
    /// else the first one that has a space.
    pub fn first(&self) -> Rc<Used> {
        if let Some(first) = &*self.first.borrow() {
            return first.clone();
        }
        let named = match self.families.first() {
            Some(Family::Page(faces)) => {
                faces.iter().filter(|own| own.is_for(' ')).find_map(|own| {
                    match &*own.source.borrow() {
                        Source::Loaded(face) => Some(self.use_face(face, Some(own))),
                        _ => None,
                    }
                })
            }
            _ => None,
        };
        let first = named.unwrap_or_else(|| self.find(' ', "", false));
        *self.first.borrow_mut() = Some(first.clone());
        first
    }

    /// Returns the sizes units such as `ex` stand for.
    pub fn sizes(&self) -> FontSizes {
        if let Some(known) = self.sizes.get() {
            return known;
        }
        let sizes = self.measure();
        if self.first.borrow().is_some() {
            self.sizes.set(Some(sizes));
        }
        sizes
    }

    /// Works out the sizes units such as `ex` stand for.
    fn measure(&self) -> FontSizes {
        let first = self.first();
        let scale = first.scale();
        let width = |used: &Used, c: char| {
            let glyph = used.font.glyph(c);
            let advance = if self.is_upright {
                used.font.face.height(glyph, &used.font.places)
            } else {
                used.font.width(glyph)
            };
            let width = f64::from(advance * used.scale());
            (glyph != 0).then(|| if self.is_exact { width } else { width.round() })
        };
        let size = f64::from(self.size);
        let line = first.ascent + first.descent + first.line_gap;
        FontSizes {
            ex: f64::from(first.metrics.x_height * scale),
            ch: width(&first, '0').unwrap_or(size * 0.5),
            cap: f64::from(first.metrics.cap_height * scale),
            ic: width(&first, '水').unwrap_or(size),
            line: f64::from(line),
        }
    }

    /// Returns the font for a character. `is_picture` asks for one with
    /// colours.
    pub fn find(&self, c: char, language: &str, is_picture: bool) -> Rc<Used> {
        let known = self.found.borrow().get(&(c, is_picture)).cloned();
        let is_known = known.is_some();
        let (used, is_final) = match known {
            Some(used) => (used, true),
            None => self.look_for(c, language, is_picture),
        };
        if is_final
            && !is_picture
            && let Some(is_plain) = self.plain.get(c as usize)
        {
            let first = self.first.borrow();
            is_plain.set(first.as_ref().is_some_and(|first| Rc::ptr_eq(first, &used)));
        }
        if is_final && !is_known {
            let mut found = self.found.borrow_mut();
            found.insert((c, is_picture), used.clone());
        }
        used
    }

    /// Returns the first font if a text has only characters of ASCII that are
    /// certain to be of it.
    pub(crate) fn only_first(&self, text: &str) -> Option<Rc<Used>> {
        let is_plain = |byte: u8| self.plain.get(usize::from(byte)).is_some_and(Cell::get);
        if !text.bytes().all(is_plain) {
            return None;
        }
        self.first.borrow().clone()
    }

    /// Returns the font whose glyph for a missing character shows control
    /// characters: the first one, or one of the usual generic ones when that
    /// glyph of the first is blank.
    fn find_missing(&self) -> Rc<Used> {
        let is_shown = |face: &Face| !face.outline(0, &[]).segments.is_empty();
        let first = self.first();
        if is_shown(&first.font.face) {
            return first;
        }
        let system = System::get();
        let mut others = [
            "serif",
            "sans-serif",
            "monospace",
            "DejaVu Sans",
            "Noto Serif",
        ]
        .iter()
        .filter_map(|family| system.face(system.choose(family, &self.wish)?));
        let found = others.find(|face| is_shown(face));
        found.map_or(first, |face| self.use_face(&face, None))
    }

    /// Reports whether one of the fonts that the style names has a character.
    pub fn has_named(&self, c: char) -> bool {
        self.families.iter().any(|family| match family {
            Family::Page(faces) => faces.iter().filter(|own| own.is_for(c)).any(
                |own| matches!(&*own.source.borrow(), Source::Loaded(face) if face.glyph(c) != 0),
            ),
            Family::System(number) => {
                let face = System::get().face(*number);
                face.is_some_and(|face| face.glyph(c) != 0)
            }
        })
    }

    /// Looks for the font of a character. Returns it and whether it stays the
    /// best one. Of the fonts that are not there only the first one is asked for, as
    /// it may have the character, and those after fonts that give way.
    fn look_for(&self, c: char, language: &str, is_picture: bool) -> (Rc<Used>, bool) {
        if c.is_control() && !matches!(c, '\t' | '\n' | '\r') {
            return (self.find_missing(), false);
        }
        let system = System::get();
        let mut is_final = true;
        let mut may_ask = true;
        let mut any = None;
        for family in &self.families {
            match family {
                Family::Page(faces) => {
                    for own in faces.iter().filter(|own| own.is_for(c)) {
                        let source = own.source.borrow().clone();
                        match source {
                            Source::Loaded(face) => {
                                if face.glyph(c) != 0 && (!is_picture || face.has_colors()) {
                                    return (self.use_face(&face, Some(own)), true);
                                }
                            }
                            Source::Idle | Source::Loading => {
                                if may_ask && matches!(source, Source::Idle) {
                                    own.is_wanted.set(true);
                                    self.has_wishes.set(true);
                                }
                                is_final = false;
                                may_ask &= own.gives_way;
                            }
                            Source::Failed => {}
                        }
                    }
                }
                Family::System(number) => {
                    let Some(face) = system.face(*number) else {
                        continue;
                    };
                    if face.glyph(c) != 0 && (!is_picture || face.has_colors()) {
                        return (self.use_face(&face, None), is_final);
                    }
                    any.get_or_insert(face);
                }
            }
        }
        let number = system.fallback(c, language, &self.wish, is_picture);
        if let Some(face) = number.and_then(|number| system.face(number)) {
            let is_final = is_final && !matches!(unicode::script(c).code(), "Hani" | "Bopo");
            return (self.use_face(&face, None), is_final);
        }
        let face = any
            .or_else(|| system.face(system.choose("serif", &self.wish)?))
            .or_else(|| (0..system.entries.len() as u32).find_map(|at| system.face(at)))
            .unwrap_or_else(|| Arc::new(Face::nothing()));
        (self.use_face(&face, None), is_final)
    }

    /// Returns a face the way the style wants it.
    fn use_face(&self, face: &Arc<Face>, own: Option<&Rc<PageFace>>) -> Rc<Used> {
        let address = own.map_or(Arc::as_ptr(face) as usize, |own| Rc::as_ptr(own) as usize);
        if let Some(used) = self.used.borrow().get(&address) {
            return used.clone();
        }
        let used = Rc::new(self.make_used(face, own));
        self.used.borrow_mut().insert(address, used.clone());
        used
    }

    /// Works out how a face is used.
    fn make_used(&self, face: &Arc<Face>, own: Option<&Rc<PageFace>>) -> Used {
        let traits = own.map_or_else(|| face.offers(), |own| own.traits);
        let axis = |tag: &[u8; 4]| face.axes.iter().any(|axis| axis.tag == *tag);
        let mut values: Vec<([u8; 4], f32)> = Vec::new();
        let within = |range: (f32, f32), value: f32| value.clamp(range.0, range.1.max(range.0));
        values.push((*b"wght", within(traits.weight, self.wish.weight)));
        values.push((*b"wdth", within(traits.width, self.wish.width)));
        let angle = match self.wish.slant {
            Slant::Upright => 0.0,
            Slant::Italic => 14.0,
            Slant::Oblique(angle) => angle,
        };
        if axis(b"slnt") {
            values.push((*b"slnt", -angle));
        } else if axis(b"ital") {
            values.push((*b"ital", if angle == 0.0 { 0.0 } else { 1.0 }));
        }
        if self.follows_size {
            values.push((*b"opsz", self.size));
        }
        let given = own.iter().flat_map(|own| &own.variations);
        let given = given.chain(&self.variations);
        values.extend(given.map(|(tag, value)| (*tag, *value as f32)));
        let places = if face.axes.is_empty() {
            Vec::new()
        } else {
            normalize(&face.axes, face.avar(), &values)
        };
        let metrics = face.metrics(&places);
        let overrides = own.map_or_else(Overrides::default, |own| own.overrides);
        let mut size = self.size * overrides.size;
        if let Some((measure, share)) = self.adjust {
            let font = Font::new(face.clone(), places.clone());
            if let Some(own) = aspect(&font, &metrics, measure).filter(|own| *own > 0.0) {
                let share = share.or_else(|| {
                    let first = self.first.borrow().clone();
                    first.and_then(|first| aspect(&first.font, &first.metrics, measure))
                });
                size = self.size * share.map_or(1.0, |share| share / own);
            }
        }
        let scale = size / face.units;
        let part = |own: Option<f32>, usual: f32| own.map_or(usual * scale, |own| own * size);
        let is_upright = matches!(traits.slant, Slant::Upright) && !axis(b"ital");
        let leans = self.synthesis.1 && angle != 0.0 && is_upright;
        let is_bolder = self.wish.weight >= 600.0 && traits.weight.1 < 600.0;
        Used {
            lean: if leans {
                if angle == 14.0 {
                    LEAN
                } else {
                    angle.to_radians().tan()
                }
            } else {
                0.0
            },
            bold: if is_bolder && self.synthesis.0 {
                BOLD
            } else {
                0.0
            },
            font: {
                let mut font = Font::new(face.clone(), places);
                let family = own.map_or("", |own| &own.family);
                font.palette = palette_of(&self.colors, face, family);
                font
            },
            size,
            ascent: part(overrides.ascent, metrics.ascent).round(),
            descent: part(overrides.descent, metrics.descent).round(),
            line_gap: part(overrides.line_gap, metrics.line_gap).round(),
            metrics,
            features: own.map_or_else(Vec::new, |own| {
                let mut features = own.features.clone();
                features.extend(self.values.features(&self.alternates, &own.family));
                features
            }),
        }
    }
}

/// Returns a size of a font that `font-size-adjust` can hold on to, as a share
/// of its size.
fn aspect(font: &Font, metrics: &font::Metrics, measure: Word) -> Option<f32> {
    let width = |c: char| {
        let glyph = font.glyph(c);
        (glyph != 0).then(|| font.width(glyph))
    };
    let own = match measure {
        Word::CAP_HEIGHT => metrics.cap_height,
        Word::CH_WIDTH => width('0')?,
        Word::IC_WIDTH => width('水')?,
        Word::IC_HEIGHT => {
            let glyph = font.glyph('水');
            (glyph != 0).then(|| font.face.height(glyph, &font.places))?
        }
        _ => metrics.x_height,
    };
    Some(own / font.face.units)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Looks for a character in the fonts of a page while none is there, and
    /// after the first one failed.
    #[test]
    fn one_font_is_asked_for_at_a_time() {
        let face = |family: &str| {
            Rc::new(PageFace {
                family: family.to_owned(),
                ..PageFace::default()
            })
        };
        let faces = [face("a"), face("b"), face("c")];
        let wanted = || faces.each_ref().map(|own| own.is_wanted.get());
        let book = Book::default();
        let mut found = Vec::new();
        let context = css::parse::Context::default();
        assert!(css::parse::parse(
            Property::FONT_FAMILY,
            "a, b, c",
            context,
            &mut found
        ));
        let mut style = Style::child_of(&Style::initial());
        for (property, value) in found {
            style.set(property, value);
        }
        let style = Rc::new(style);
        book.set_faces(faces.to_vec());
        book.set(&style).find('x', "", false);
        assert_eq!(wanted(), [true, false, false]);
        *faces[0].source.borrow_mut() = Source::Loading;
        book.forget();
        book.set(&style).find('x', "", false);
        assert_eq!(wanted(), [true, false, false]);
        *faces[0].source.borrow_mut() = Source::Failed;
        book.forget();
        book.set(&style).find('x', "", false);
        assert_eq!(wanted(), [true, true, false]);
    }
}
