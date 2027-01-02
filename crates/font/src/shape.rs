//! From text to glyphs with their places.

use crate::face::Face;
use crate::layout::{
    Classes, Digest, Lookup, class_of, covered, feature_lookups, feature_tag, features,
};
use crate::read::{from, i16_at, index_at, linked, u16_at, u32_at};
use crate::script::{self, Joiner, Shaper};
use std::sync::Arc;
use std::sync::{Arc as Shared, Mutex, PoisonError};
use unicode::{Category, Form, Script, category, combining_class};

/// A glyph with its place, in units of the font.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Glyph {
    /// Its number.
    pub id: u16,
    /// The offset in the text of the character it is for.
    pub cluster: u32,
    /// How far it moves the pen along the line.
    pub advance: f32,
    /// How far right of the pen it is.
    pub x: f32,
    /// How far above the pen it is.
    pub y: f32,
}

/// A feature that is asked for.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Feature {
    /// Its tag.
    pub tag: [u8; 4],
    /// Its value, 0 for off.
    pub value: u32,
}

/// What text is shaped with.
#[derive(Clone, Copy, Debug)]
pub struct Request<'a> {
    /// The script.
    pub script: Script,
    /// The language, such as `en-US`.
    pub language: &'a str,
    /// Whether it runs from right to left.
    pub is_reversed: bool,
    /// Whether it runs from top to bottom.
    pub is_vertical: bool,
    /// Features that differ from the usual ones.
    pub features: &'a [Feature],
    /// Whether letters before and after the text, which are shaped apart from it,
    /// join its first and last ones.
    pub joins: (bool, bool),
}

/// A font at a place of its axes.
#[derive(Debug)]
pub struct Font {
    /// The font of the file.
    pub face: Arc<Face>,
    /// The places of its axes, empty if they are the usual ones.
    pub places: Vec<f32>,
    /// The colours of glyphs that have colours of their own, if they are
    /// others than those of the first palette of the font.
    pub palette: Option<Arc<Vec<[u8; 4]>>>,
    /// What was found for scripts and features so far.
    plans: Mutex<Vec<(PlanKey, Shared<Plan>)>>,
}

impl Clone for Font {
    /// Returns the same font, without what was found for scripts so far.
    fn clone(&self) -> Font {
        Font {
            face: Arc::clone(&self.face),
            places: self.places.clone(),
            palette: self.palette.clone(),
            plans: Mutex::default(),
        }
    }
}

/// What a plan is for.
#[derive(Clone, PartialEq, Debug)]
struct PlanKey {
    /// The script.
    script: Script,
    /// The language.
    language: String,
    /// Whether text runs from top to bottom.
    is_vertical: bool,
    /// The features.
    features: Vec<Feature>,
}

/// A lookup of a plan.
#[derive(Clone, Copy, Debug)]
struct Step {
    /// Its number.
    lookup: u16,
    /// The glyphs it holds for.
    mask: u32,
    /// The value of the feature, for a choice among several glyphs.
    value: u32,
    /// The glyphs it can start with.
    digest: Digest,
}

/// The lookups for a script, a language and features.
#[derive(Debug, Default)]
struct Plan {
    /// Lookups that replace glyphs, in stages.
    stages: Vec<Stage>,
    /// Lookups that move glyphs.
    moves: Vec<Step>,
    /// Whether marks are placed by lookups.
    places_marks: bool,
    /// Whether the table `kern` is used.
    uses_kern: bool,
    /// How the script is shaped.
    shaper: Shaper,
}

/// Lookups that are applied together.
#[derive(Debug, Default)]
struct Stage {
    /// The feature that has a stage of its own.
    feature: Option<[u8; 4]>,
    /// The lookups.
    steps: Vec<Step>,
}

/// The glyphs all features without a mask of their own hold for.
pub(crate) const ALL: u32 = 1;

/// A glyph while text is shaped.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Item {
    /// The glyph.
    pub id: u16,
    /// The character.
    pub c: char,
    /// The offset of the character in the text.
    pub cluster: u32,
    /// The features that hold for it.
    pub mask: u32,
    /// Its kind: 1 for letters, 2 for several in one, 3 for marks.
    pub kind: u8,
    /// The class of the mark.
    pub mark_class: u8,
    /// Which joined glyph it belongs to, 0 for none.
    pub joined: u16,
    /// Which part of a joined glyph a mark belongs to.
    pub part: u8,
    /// How many parts it has.
    pub parts: u8,
    /// Whether it is a joiner that is not shown.
    pub joiner: Joiner,
    /// Whether it is not shown.
    pub is_hidden: bool,
    /// Whether a lookup changed it.
    pub is_replaced: bool,
    /// The syllable it belongs to.
    pub syllable: u8,
    /// What the shaper of the script knows of it.
    pub role: u8,
    /// Where the shaper of the script puts it.
    pub position: u8,
}

/// Where a glyph goes while text is shaped.
#[derive(Clone, Copy, Debug, Default)]
struct Place {
    /// How far it moves the pen.
    advance: f32,
    /// How far right it is.
    x: f32,
    /// How far up it is.
    y: f32,
    /// How many glyphs back the one it is attached to is.
    back: i32,
    /// Whether it is a mark, which moves with what it is on.
    is_mark: bool,
}

/// Text while it is shaped.
struct Shaping<'a> {
    /// The font.
    font: &'a Font,
    /// The table in use.
    table: &'a [u8],
    /// Classes of glyphs.
    classes: Classes<'a>,
    /// The glyphs.
    items: Vec<Item>,
    /// Their places.
    places: Vec<Place>,
    /// Whether glyphs are moved, not replaced.
    is_moving: bool,
    /// How many glyphs were joined.
    joined: u16,
    /// How the text runs.
    request: &'a Request<'a>,
    /// How many lookups can still be applied.
    budget: usize,
    /// All glyphs there are or were.
    seen: Digest,
}

/// Features that are on without being asked for.
const USUAL: [[u8; 4]; 16] = [
    *b"rvrn", *b"ccmp", *b"locl", *b"rlig", *b"mark", *b"mkmk", *b"abvm", *b"blwm", *b"calt",
    *b"clig", *b"curs", *b"dist", *b"kern", *b"liga", *b"rclt", *b"ltra",
];

impl Font {
    /// Returns a font at places of its axes.
    pub fn new(face: Arc<Face>, places: Vec<f32>) -> Font {
        let is_usual = places.iter().all(|place| *place == 0.0);
        Font {
            face,
            places: if is_usual { Vec::new() } else { places },
            palette: None,
            plans: Mutex::default(),
        }
    }

    /// Returns the plan for what is asked for.
    fn plan(&self, request: &Request) -> Shared<Plan> {
        let mut plans = self.plans.lock().unwrap_or_else(PoisonError::into_inner);
        let found = plans.iter().find(|(key, _)| {
            key.script == request.script
                && key.language == request.language
                && key.is_vertical == request.is_vertical
                && key.features == request.features
        });
        if let Some((_, plan)) = found {
            return plan.clone();
        }
        let plan = Shared::new(self.make_plan(request));
        let key = PlanKey {
            script: request.script,
            language: request.language.to_owned(),
            is_vertical: request.is_vertical,
            features: request.features.to_vec(),
        };
        plans.push((key, plan.clone()));
        plan
    }

    /// Finds the lookups for what is asked for.
    fn make_plan(&self, request: &Request) -> Plan {
        let scripts = script::tags(request.script);
        let languages = script::language_tags(request.language);
        let (gsub, gpos) = (self.face.gsub(), self.face.gpos());
        let (found, tag) = features(gsub, &scripts, &languages);
        let shaper = Shaper::of(request.script, tag);
        let mut plan = Plan {
            shaper,
            ..Plan::default()
        };
        let own_stages = shaper.stages();
        let value_of = |tag: [u8; 4], is_usual: bool| {
            let asked = request.features.iter().rfind(|feature| feature.tag == tag);
            asked.map_or(u32::from(is_usual), |feature| feature.value)
        };
        let is_on = |tag: [u8; 4]| {
            let is_usual = USUAL.contains(&tag)
                && !(tag == *b"liga" && !shaper.joins_letters())
                && !(tag == *b"kern" && request.is_vertical)
                || request.is_vertical && tag == *b"vert"
                || !request.is_vertical && tag == *b"ltrm" && !request.is_reversed
                || !request.is_vertical && matches!(&tag, b"rtlm" | b"rtla") && request.is_reversed
                || shaper.features().contains(&tag)
                || own_stages.contains(&tag);
            value_of(tag, is_usual)
        };
        let has_vertical = request.is_vertical;
        let mut stages: Vec<Stage> = own_stages
            .iter()
            .map(|tag| Stage {
                feature: Some(*tag),
                steps: Vec::new(),
            })
            .collect();
        let mut early = Stage::default();
        let mut late = Stage::default();
        for number in found.required.iter().chain(&found.list) {
            let tag = feature_tag(gsub, *number);
            let value = if Some(*number) == found.required {
                1
            } else {
                is_on(tag)
            };
            if value == 0 {
                continue;
            }
            let own = own_stages.iter().position(|known| *known == tag);
            let mask = own.map_or(ALL, |at| shaper.mask(own_stages[at]));
            let stage = match own {
                Some(at) => &mut stages[at],
                None if matches!(
                    &tag,
                    b"ccmp" | b"locl" | b"rvrn" | b"rtlm" | b"ltrm" | b"rtla"
                ) =>
                {
                    &mut early
                }
                None => &mut late,
            };
            for lookup in feature_lookups(gsub, *number, &self.places) {
                stage.add(gsub, lookup, mask, value, false);
            }
        }
        plan.stages.push(early);
        plan.stages.append(&mut stages);
        plan.stages.push(late);
        for stage in &mut plan.stages {
            stage.steps.sort_by_key(|step| step.lookup);
        }
        let (found, _) = features(gpos, &scripts, &languages);
        let mut moves = Stage::default();
        let mut has_kern = false;
        for number in found.required.iter().chain(&found.list) {
            let tag = feature_tag(gpos, *number);
            has_kern |= tag == *b"kern" && !has_vertical;
            plan.places_marks |= tag == *b"mark" || tag == *b"abvm" || tag == *b"blwm";
            let value = if Some(*number) == found.required {
                1
            } else {
                is_on(tag)
            };
            if value == 0 {
                continue;
            }
            for lookup in feature_lookups(gpos, *number, &self.places) {
                moves.add(gpos, lookup, ALL, value, true);
            }
        }
        moves.steps.sort_by_key(|step| step.lookup);
        plan.moves = moves.steps;
        plan.uses_kern = !has_kern
            && !has_vertical
            && !self.face.kern().is_empty()
            && value_of(*b"kern", true) != 0;
        plan
    }

    /// Returns the glyphs of a text in the order they are shown, from left to
    /// right or from top to bottom.
    pub fn shape(&self, text: &str, request: &Request) -> Vec<Glyph> {
        let plan = self.plan(request);
        let mut shaping = Shaping {
            font: self,
            table: self.face.gsub(),
            classes: Classes(self.face.gdef()),
            items: Vec::with_capacity(text.len()),
            places: Vec::new(),
            is_moving: false,
            joined: 0,
            request,
            budget: text.len() * 64 + 4096,
            seen: Digest::default(),
        };
        shaping.map(text, &plan);
        shaping.replace(&plan);
        shaping.place(&plan);
        shaping.finish()
    }

    /// Reports whether the font has a feature that replaces glyphs, for any
    /// script.
    pub fn has_feature(&self, tag: &[u8; 4]) -> bool {
        let gsub = self.face.gsub();
        let list = linked(gsub, 6).unwrap_or(&[]);
        !gsub.is_empty()
            && (0..index_at(list, 0)).any(|at| u32_at(list, 2 + at * 6).to_be_bytes() == *tag)
    }

    /// Returns the glyph of a character, or 0 if there is none.
    pub fn glyph(&self, c: char) -> u16 {
        self.face.glyph(c)
    }

    /// Returns how wide a glyph is.
    pub fn width(&self, glyph: u16) -> f32 {
        self.face.width(glyph, &self.places)
    }
}

impl Stage {
    /// Adds a lookup, or its mask if it is there already.
    fn add(&mut self, table: &[u8], lookup: u16, mask: u32, value: u32, is_position: bool) {
        if let Some(step) = self.steps.iter_mut().find(|step| step.lookup == lookup) {
            step.mask |= mask;
            step.value = step.value.max(value);
            return;
        }
        if let Some(found) = Lookup::new(table, lookup, is_position) {
            self.steps.push(Step {
                lookup,
                mask,
                value,
                digest: found.digest(is_position),
            });
        }
    }
}

/// Reports whether a character is not shown by itself.
pub fn is_ignorable(c: char) -> bool {
    matches!(
        c,
        '\u{ad}'
            | '\u{34f}'
            | '\u{61c}'
            | '\u{115f}'
            | '\u{1160}'
            | '\u{17b4}'
            | '\u{17b5}'
            | '\u{180b}'..='\u{180f}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{3164}'
            | '\u{fe00}'..='\u{fe0f}'
            | '\u{feff}'
            | '\u{ffa0}'
            | '\u{fff0}'..='\u{fff8}'
            | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0000}'..='\u{e0fff}'
    )
}

/// Returns the character that stands for a letter with a mark.
fn composed(letter: char, mark: char) -> Option<char> {
    let pair: String = [letter, mark].into_iter().collect();
    let made = unicode::normalize(&pair, Form::Nfc);
    let mut made = made.chars();
    made.next().filter(|_| made.next().is_none())
}

/// Reports whether a character chooses between shapes of the one before.
fn is_selector(c: char) -> bool {
    matches!(c, '\u{fe00}'..='\u{fe0f}' | '\u{e0100}'..='\u{e01ef}')
}

impl Shaping<'_> {
    /// Turns characters into glyphs.
    fn map(&mut self, text: &str, plan: &Plan) {
        let face = &self.font.face;
        let is_plain = text.is_ascii();
        let mut chars = text.char_indices().peekable();
        while let Some((at, c)) = chars.next() {
            let cluster = at as u32;
            let mut c = c;
            if self.request.is_reversed
                && !is_plain
                && let Some(other) = unicode::mirrored(c)
                && face.glyph(other) != 0
            {
                c = other;
            } else if self.request.is_reversed && is_plain {
                c = unicode::mirrored(c)
                    .filter(|c| face.glyph(*c) != 0)
                    .unwrap_or(c);
            }
            if is_plain {
                self.push_plain(c, cluster);
                continue;
            }
            if let Some((_, selector)) = chars.peek().copied().filter(|(_, c)| is_selector(*c)) {
                chars.next();
                let glyph = face.variant(c, selector).unwrap_or_else(|| face.glyph(c));
                self.push(glyph, c, cluster);
                continue;
            }
            let mut rest: Vec<(char, u32)> = Vec::new();
            if plan.shaper.composes() {
                while let Some((at, mark)) = chars.next_if(|(_, c)| combining_class(*c) != 0) {
                    rest.push((mark, at as u32));
                }
                rest.sort_by_key(|(mark, _)| combining_class(*mark));
                let mut last = 0;
                rest.retain(|(mark, _)| {
                    let class = combining_class(*mark);
                    if class != last
                        && let Some(whole) = composed(c, *mark)
                        && face.glyph(whole) != 0
                    {
                        c = whole;
                        return false;
                    }
                    last = class;
                    true
                });
                while let Some((_, part)) = chars
                    .peek()
                    .copied()
                    .filter(|(_, c)| matches!(c, '\u{1161}'..='\u{11c2}'))
                    && let Some(whole) = composed(c, part)
                    && face.glyph(whole) != 0
                {
                    c = whole;
                    chars.next();
                }
            }
            self.push_letter(c, cluster, plan);
            for (mark, at) in rest {
                self.push_letter(mark, at, plan);
            }
        }
        if !is_plain {
            self.sort_marks();
        }
    }

    /// Adds the glyphs of a character, which can be split or replaced by one
    /// that looks the same.
    fn push_letter(&mut self, c: char, cluster: u32, plan: &Plan) {
        let face = &self.font.face;
        let mut glyph = face.glyph(c);
        if glyph == 0 || plan.shaper.splits(c) {
            if self.split(c, cluster, plan) {
                return;
            }
            glyph = face.glyph(match c {
                '\u{2011}' => '\u{2010}',
                '\u{a0}' | '\u{2000}'..='\u{200a}' | '\u{202f}' | '\u{205f}' => ' ',
                '\u{2010}' => '-',
                _ => c,
            });
        }
        self.push(glyph, c, cluster);
    }

    /// Splits a character into those it is made of, if the font has them all.
    fn split(&mut self, c: char, cluster: u32, plan: &Plan) -> bool {
        let source = c.to_string();
        let parts = match plan.shaper.parts(c) {
            Some(parts) => parts.to_owned(),
            None => unicode::normalize(&source, Form::Nfd).into_owned(),
        };
        let face = &self.font.face;
        if parts == source || parts.chars().any(|part| face.glyph(part) == 0) {
            return false;
        }
        for part in parts.chars() {
            self.push(face.glyph(part), part, cluster);
        }
        true
    }

    /// Adds the glyph of a character of ASCII.
    fn push_plain(&mut self, c: char, cluster: u32) {
        let (id, kind) = self.font.face.plain()[c as usize & 127];
        if kind == 3 || c.is_ascii_control() {
            self.push(id, c, cluster);
            return;
        }
        self.seen.insert(id);
        self.items.push(Item {
            id,
            c,
            cluster,
            mask: ALL,
            kind,
            mark_class: 0,
            joined: 0,
            part: 0,
            parts: 1,
            joiner: Joiner::None,
            is_hidden: false,
            is_replaced: false,
            syllable: 0,
            role: 0,
            position: 0,
        });
    }

    /// Adds a glyph. Control characters other than tabs and line ends show as
    /// the glyph of a missing character, whatever the font has for them.
    fn push(&mut self, id: u16, c: char, cluster: u32) {
        let is_hidden = !c.is_ascii() && is_ignorable(c);
        let is_shown_control = c.is_control() && !matches!(c, '\t' | '\n' | '\r');
        let mut item = Item {
            id: if is_shown_control { 0 } else { id },
            c,
            cluster,
            mask: ALL,
            kind: 0,
            mark_class: 0,
            joined: 0,
            part: 0,
            parts: 1,
            joiner: match c {
                '\u{200c}' => Joiner::Splits,
                '\u{200d}' => Joiner::Joins,
                _ => Joiner::None,
            },
            is_hidden,
            is_replaced: false,
            syllable: 0,
            role: 0,
            position: 0,
        };
        self.classify(&mut item);
        if !self.classes.has_kinds() {
            let is_mark = !c.is_ascii() && !is_hidden && category(c) == Category::NonspacingMark;
            item.kind = if is_mark { 3 } else { 1 };
        }
        self.seen.insert(item.id);
        self.items.push(item);
    }

    /// Notes the classes of a glyph.
    fn classify(&self, item: &mut Item) {
        if self.classes.has_kinds() {
            item.kind = self.classes.kind(item.id) as u8;
            item.mark_class = if item.kind == 3 {
                self.classes.mark_class(item.id) as u8
            } else {
                0
            };
        }
    }

    /// Puts marks on one letter in the usual order.
    fn sort_marks(&mut self) {
        let mut at = 0;
        while at < self.items.len() {
            if combining_class(self.items[at].c) == 0 {
                at += 1;
                continue;
            }
            let start = at;
            while at < self.items.len() && combining_class(self.items[at].c) != 0 {
                at += 1;
            }
            if at - start > 1 {
                let marks = &mut self.items[start..at];
                marks.sort_by_key(|item| script::mark_order(item.c));
            }
        }
    }

    /// Replaces glyphs.
    fn replace(&mut self, plan: &Plan) {
        plan.shaper.prepare(&mut self.items, self.request.joins);
        let has_syllables = plan.shaper.has_syllables();
        for (number, stage) in plan.stages.iter().enumerate() {
            if number == 1 && has_syllables {
                let mut items = std::mem::take(&mut self.items);
                let would = |tag: [u8; 4], glyphs: &[u16]| self.would_replace(plan, tag, glyphs);
                let context = script::Context {
                    script: self.request.script,
                    would: &would,
                };
                plan.shaper.order_first(&mut items, &context);
                self.items = items;
            }
            for step in &stage.steps {
                self.apply_step(step);
            }
            if stage.feature.is_some() && stage.feature == plan.shaper.last_basic() {
                let mut items = std::mem::take(&mut self.items);
                plan.shaper.order_last(&mut items, self.request.script);
                self.items = items;
            }
        }
    }

    /// Reports whether a feature would replace glyphs that follow each other.
    fn would_replace(&self, plan: &Plan, tag: [u8; 4], glyphs: &[u16]) -> bool {
        let stage = plan.stages.iter().find(|stage| stage.feature == Some(tag));
        let Some(stage) = stage else { return false };
        stage.steps.iter().any(|step| {
            let Some(lookup) = Lookup::new(self.table, step.lookup, false) else {
                return false;
            };
            step.digest.may_have(glyphs[0])
                && lookup
                    .tables()
                    .any(|table| would_apply(lookup.kind, table, glyphs))
        })
    }

    /// Applies a lookup to all glyphs.
    fn apply_step(&mut self, step: &Step) {
        if !step.digest.may_meet(&self.seen) {
            return;
        }
        let Some(lookup) = Lookup::new(self.table, step.lookup, self.is_moving) else {
            return;
        };
        let is_backward = !self.is_moving && lookup.kind == 8;
        if is_backward {
            for at in (0..self.items.len()).rev() {
                let item = self.items[at];
                if item.mask & step.mask != 0
                    && step.digest.may_have(item.id)
                    && !self.is_ignored(&lookup, &item)
                {
                    self.apply(&lookup, at, step.value, 0);
                }
            }
            return;
        }
        let mut at = 0;
        while at < self.items.len() {
            let item = &self.items[at];
            let can_start = item.mask & step.mask != 0
                && step.digest.may_have(item.id)
                && !self.is_ignored(&lookup, item);
            let end = if can_start {
                self.apply(&lookup, at, step.value, 0)
            } else {
                None
            };
            at = end.unwrap_or(at + 1).max(at + 1);
        }
    }

    /// Reports whether a lookup ignores a glyph.
    fn is_ignored(&self, lookup: &Lookup, item: &Item) -> bool {
        let flags = lookup.flags;
        match item.kind {
            1 => flags & 2 != 0,
            2 => flags & 4 != 0,
            3 => {
                if flags & 8 != 0 {
                    return true;
                }
                if flags & 0x10 != 0 {
                    return !self.classes.is_in_set(lookup.set, item.id);
                }
                flags & 0xff00 != 0 && flags >> 8 != u16::from(item.mark_class)
            }
            _ => false,
        }
    }

    /// Reports whether matching goes past a glyph.
    fn is_passed(&self, lookup: &Lookup, item: &Item, is_context: bool) -> bool {
        if self.is_ignored(lookup, item) {
            return true;
        }
        if item.is_replaced {
            return false;
        }
        match item.joiner {
            Joiner::None => {
                item.is_hidden
                    && !matches!(item.c, '\u{34f}' | '\u{180b}'..='\u{180f}' | '\u{e0020}'..='\u{e007f}')
            }
            Joiner::Joins => true,
            Joiner::Splits => is_context || self.is_moving,
        }
    }

    /// Returns the next glyph if it fits. Joiners are only passed if they do
    /// not fit themselves.
    fn next(
        &self,
        lookup: &Lookup,
        at: usize,
        is_context: bool,
        fits: impl Fn(u16) -> bool,
    ) -> Option<usize> {
        for at in at + 1..self.items.len() {
            let item = &self.items[at];
            if self.is_ignored(lookup, item) {
                continue;
            }
            if fits(item.id) {
                return Some(at);
            }
            if !self.is_passed(lookup, item, is_context) {
                return None;
            }
        }
        None
    }

    /// Returns the glyph before that is not passed.
    fn previous(&self, lookup: &Lookup, at: usize) -> Option<usize> {
        (0..at)
            .rev()
            .find(|at| !self.is_passed(lookup, &self.items[*at], true))
    }

    /// Applies a lookup to a glyph. Returns where to go on if it did
    /// something.
    fn apply(&mut self, lookup: &Lookup, at: usize, value: u32, depth: usize) -> Option<usize> {
        self.budget = self.budget.checked_sub(1)?;
        for table in lookup.tables() {
            let found = if self.is_moving {
                self.move_with(lookup, table, at, depth)
            } else {
                self.replace_with(lookup, table, at, value, depth)
            };
            if found.is_some() {
                return found;
            }
        }
        None
    }

    /// Puts a glyph in the place of another one.
    fn set(&mut self, at: usize, id: u16) {
        let mut item = self.items[at];
        item.id = id;
        self.seen.insert(id);
        item.is_replaced = true;
        self.classify(&mut item);
        self.items[at] = item;
    }

    /// Replaces a glyph with a table of a lookup.
    fn replace_with(
        &mut self,
        lookup: &Lookup,
        table: &[u8],
        at: usize,
        value: u32,
        depth: usize,
    ) -> Option<usize> {
        let glyph = self.items[at].id;
        let place = |table: &[u8]| covered(linked(table, 2)?, glyph);
        match lookup.kind {
            1 => {
                let found = place(table)?;
                let id = if u16_at(table, 0) == 1 {
                    glyph.wrapping_add(u16_at(table, 4))
                } else {
                    u16_at(table, 6 + found * 2)
                };
                self.set(at, id);
                Some(at + 1)
            }
            2 => {
                let list = linked(table, 6 + place(table)? * 2)?;
                let count = index_at(list, 0);
                if count == 0 {
                    self.items.remove(at);
                    return Some(at.max(1));
                }
                let original = self.items[at];
                self.set(at, u16_at(list, 2));
                for number in 1..count {
                    self.items.insert(at + number, original);
                    self.set(at + number, u16_at(list, 2 + number * 2));
                    self.items[at + number].is_hidden = false;
                }
                Some(at + count)
            }
            3 => {
                let list = linked(table, 6 + place(table)? * 2)?;
                let count = u32::from(u16_at(list, 0));
                let choice = value.checked_sub(1).filter(|choice| *choice < count)?;
                self.set(at, u16_at(list, 2 + choice as usize * 2));
                Some(at + 1)
            }
            4 => self.join(lookup, linked(table, 6 + place(table)? * 2)?, at),
            5 | 6 => self.apply_context(lookup, table, at, depth, lookup.kind == 6),
            8 => {
                let found = place(table)?;
                let mut offset = 4;
                let mut check = |shaping: &Self, is_back: bool| {
                    let count = index_at(table, offset);
                    let mut place = at;
                    for number in 0..count {
                        let coverage = linked(table, offset + 2 + number * 2)?;
                        place = if is_back {
                            shaping.previous(lookup, place)?
                        } else {
                            shaping
                                .next(lookup, place, true, |id| covered(coverage, id).is_some())?
                        };
                        covered(coverage, shaping.items[place].id)?;
                    }
                    offset += 2 + count * 2;
                    Some(())
                };
                check(self, true)?;
                check(self, false)?;
                self.set(at, u16_at(table, offset + 2 + found * 2));
                Some(at + 1)
            }
            _ => None,
        }
    }

    /// Joins glyphs into one.
    fn join(&mut self, lookup: &Lookup, set: &[u8], at: usize) -> Option<usize> {
        for number in 0..index_at(set, 0) {
            let ligature = linked(set, 2 + number * 2)?;
            let count = index_at(ligature, 2);
            let mut found = vec![at];
            let mut last = at;
            for part in 1..count {
                let wanted = u16_at(ligature, 2 + part * 2);
                let Some(next) = self.next(lookup, last, false, |id| id == wanted) else {
                    break;
                };
                found.push(next);
                last = next;
            }
            if found.len() < count {
                continue;
            }
            let id = u16_at(ligature, 0);
            self.join_found(at, id, &found);
            return Some(at + 1);
        }
        None
    }

    /// Puts one glyph in the place of several.
    fn join_found(&mut self, at: usize, id: u16, found: &[usize]) {
        let are_marks = found.iter().all(|at| self.items[*at].kind == 3);
        self.joined = self.joined.wrapping_add(1).max(1);
        let joined = if are_marks { 0 } else { self.joined };
        let cluster = found.iter().map(|at| self.items[*at].cluster).min();
        let mut part = 0;
        let mut total = 0;
        for place in at..self.items.len() {
            let item = &mut self.items[place];
            if found.contains(&place) {
                part = total;
                total += item.parts;
                continue;
            }
            if item.kind != 3 {
                if place > found[found.len() - 1] {
                    break;
                }
                continue;
            }
            if !are_marks {
                item.part = part + item.part.max(1);
                item.joined = joined;
            }
        }
        for place in found[1..].iter().rev() {
            self.items.remove(*place);
        }
        let own = &mut self.items[at];
        own.cluster = cluster.unwrap_or(own.cluster);
        own.parts = total;
        if !are_marks {
            own.joined = joined;
            own.part = 0;
        }
        own.is_hidden = false;
        self.set(at, id);
        if !are_marks && self.items[at].kind != 3 {
            self.items[at].kind = 2;
        }
    }

    /// Applies lookups where glyphs around fit.
    fn apply_context(
        &mut self,
        lookup: &Lookup,
        table: &[u8],
        at: usize,
        depth: usize,
        is_chained: bool,
    ) -> Option<usize> {
        let glyph = self.items[at].id;
        let format = u16_at(table, 0);
        if format == 3 {
            return self.apply_coverages(lookup, table, at, depth, is_chained);
        }
        let place = covered(linked(table, 2)?, glyph)?;
        let empty: &[u8] = &[];
        let (set, tables) = if format == 1 {
            (linked(table, 6 + place * 2)?, [empty; 3])
        } else if is_chained {
            let tables = [2, 3, 4].map(|at| linked(table, at * 2).unwrap_or(empty));
            let class = usize::from(class_of(tables[1], glyph));
            (linked(table, 12 + class * 2)?, tables)
        } else {
            let own = linked(table, 4)?;
            let class = usize::from(class_of(own, glyph));
            (linked(table, 8 + class * 2)?, [empty, own, empty])
        };
        let fits = |id: u16, wanted: u16, classes: &[u8]| {
            wanted
                == if format == 1 {
                    id
                } else {
                    class_of(classes, id)
                }
        };
        'rules: for number in 0..index_at(set, 0) {
            let Some(rule) = linked(set, 2 + number * 2) else {
                continue;
            };
            let mut offset = 0;
            let mut back = 0;
            if is_chained {
                back = index_at(rule, 0);
                offset = 2 + back * 2;
            }
            let count = index_at(rule, offset);
            let applied = offset + 2;
            let mut found = vec![at];
            let input = if is_chained { applied } else { applied + 2 };
            for part in 1..count {
                let wanted = u16_at(rule, input + (part - 1) * 2);
                match self.next(lookup, found[part - 1], false, |id| {
                    fits(id, wanted, tables[1])
                }) {
                    Some(next) => found.push(next),
                    None => continue 'rules,
                }
            }
            let mut records = input + count.saturating_sub(1) * 2;
            let steps;
            if is_chained {
                let mut place = at;
                for part in 0..back {
                    let wanted = u16_at(rule, 2 + part * 2);
                    match self.previous(lookup, place) {
                        Some(before) if fits(self.items[before].id, wanted, tables[0]) => {
                            place = before;
                        }
                        _ => continue 'rules,
                    }
                }
                let ahead = index_at(rule, records);
                let mut place = found[found.len() - 1];
                for part in 0..ahead {
                    let wanted = u16_at(rule, records + 2 + part * 2);
                    match self.next(lookup, place, true, |id| fits(id, wanted, tables[2])) {
                        Some(next) => place = next,
                        None => continue 'rules,
                    }
                }
                records += 2 + ahead * 2;
                steps = index_at(rule, records);
                records += 2;
            } else {
                steps = index_at(rule, applied);
            }
            return Some(self.apply_records(from(rule, records), steps, found, depth));
        }
        None
    }

    /// Applies lookups where glyphs around are covered by tables.
    fn apply_coverages(
        &mut self,
        lookup: &Lookup,
        table: &[u8],
        at: usize,
        depth: usize,
        is_chained: bool,
    ) -> Option<usize> {
        if !is_chained {
            let count = index_at(table, 2);
            let found = self.match_coverages(lookup, table, 6, count, at)?;
            let records = from(table, 6 + count * 2);
            return Some(self.apply_records(records, index_at(table, 4), found, depth));
        }
        let back = index_at(table, 2);
        let input = 4 + back * 2;
        let count = index_at(table, input);
        let found = self.match_coverages(lookup, table, input + 2, count, at)?;
        let mut place = at;
        for part in 0..back {
            place = self.previous(lookup, place)?;
            covered(linked(table, 4 + part * 2)?, self.items[place].id)?;
        }
        let ahead = input + 2 + count * 2;
        let mut place = *found.last()?;
        for part in 0..index_at(table, ahead) {
            let coverage = linked(table, ahead + 2 + part * 2)?;
            place = self.next(lookup, place, true, |id| covered(coverage, id).is_some())?;
        }
        let records = ahead + 2 + index_at(table, ahead) * 2;
        let steps = index_at(table, records);
        Some(self.apply_records(from(table, records + 2), steps, found, depth))
    }

    /// Returns glyphs that are covered by tables one after the other.
    fn match_coverages(
        &self,
        lookup: &Lookup,
        table: &[u8],
        offset: usize,
        count: usize,
        at: usize,
    ) -> Option<Vec<usize>> {
        let mut found = Vec::with_capacity(count);
        let mut place = at;
        for part in 0..count {
            let coverage = linked(table, offset + part * 2)?;
            if part > 0 {
                place = self.next(lookup, place, false, |id| covered(coverage, id).is_some())?;
            } else {
                covered(coverage, self.items[place].id)?;
            }
            found.push(place);
        }
        (!found.is_empty()).then_some(found)
    }

    /// Applies lookups to glyphs that were found. Returns where to go on.
    fn apply_records(
        &mut self,
        records: &[u8],
        count: usize,
        mut found: Vec<usize>,
        depth: usize,
    ) -> usize {
        let mut end = found[found.len() - 1] + 1;
        if depth > 32 {
            return end;
        }
        for number in 0..count {
            let place = index_at(records, number * 4);
            let Some(at) = found.get(place).copied() else {
                continue;
            };
            let Some(lookup) =
                Lookup::new(self.table, u16_at(records, number * 4 + 2), self.is_moving)
            else {
                continue;
            };
            if at >= self.items.len() {
                break;
            }
            let before = self.items.len();
            if self.is_ignored(&lookup, &self.items[at])
                || self.apply(&lookup, at, 1, depth + 1).is_none()
            {
                continue;
            }
            let change = self.items.len() as isize - before as isize;
            if change == 0 {
                continue;
            }
            end = end.saturating_add_signed(change).max(at);
            if change > 0 {
                let more = change as usize;
                for item in &mut found[place + 1..] {
                    *item += more;
                }
                let added = (1..=more).map(|step| at + step);
                found.splice(place + 1..place + 1, added);
            } else {
                let gone = change.unsigned_abs();
                let last = (place + 1 + gone).min(found.len());
                found.drain(place + 1..last);
                for item in &mut found[place + 1..] {
                    *item = item.saturating_sub(gone);
                }
            }
        }
        end
    }

    /// Gives glyphs their places.
    fn place(&mut self, plan: &Plan) {
        let font = self.font;
        let is_vertical = self.request.is_vertical;
        self.places = self
            .items
            .iter()
            .map(|item| Place {
                advance: if is_vertical {
                    font.face.height(item.id, &font.places)
                } else {
                    font.width(item.id)
                },
                ..Place::default()
            })
            .collect();
        for (item, place) in self.items.iter().zip(&mut self.places) {
            if !item.is_replaced && !item.c.is_ascii() {
                script::fit_space(item.c, font, &mut place.advance);
            }
        }
        if plan.shaper.drops_mark_widths_early(self.request.script) {
            self.drop_mark_widths();
        }
        self.is_moving = true;
        self.table = font.face.gpos();
        for step in &plan.moves {
            self.apply_step(step);
        }
        if plan.uses_kern {
            self.kern();
        }
        if !plan.places_marks && !is_vertical {
            self.place_marks();
        }
        if plan.shaper.drops_mark_widths() {
            self.drop_mark_widths();
        }
        self.attach();
    }

    /// Takes the width from marks, which are shown on other glyphs.
    fn drop_mark_widths(&mut self) {
        for (item, place) in self.items.iter().zip(&mut self.places) {
            if item.kind == 3 {
                place.advance = 0.0;
            }
        }
    }

    /// Moves glyphs with those they are attached to.
    fn attach(&mut self) {
        for at in 0..self.places.len() {
            self.attach_one(at, 0);
        }
    }

    /// Moves a glyph with the one it is attached to.
    fn attach_one(&mut self, at: usize, depth: usize) {
        let place = self.places[at];
        if place.back == 0 || depth > 64 {
            return;
        }
        self.places[at].back = 0;
        let Some(base) = at.checked_add_signed(-place.back as isize) else {
            return;
        };
        if base >= self.places.len() {
            return;
        }
        self.attach_one(base, depth + 1);
        let other = self.places[base];
        self.places[at].y += other.y;
        if !place.is_mark {
            return;
        }
        let mut x = other.x;
        if self.request.is_vertical {
            let gone: f32 = self.places[base..at]
                .iter()
                .map(|place| place.advance)
                .sum();
            self.places[at].x += x;
            self.places[at].y += gone;
            return;
        }
        if self.request.is_reversed {
            let gone = &self.places[base + 1..=at];
            x += gone.iter().map(|place| place.advance).sum::<f32>();
        } else {
            let gone = &self.places[base..at];
            x -= gone.iter().map(|place| place.advance).sum::<f32>();
        }
        self.places[at].x += x;
    }

    /// Reads the point of a table that glyphs meet at.
    fn anchor(&self, table: &[u8]) -> (f32, f32) {
        let mut x = f32::from(i16_at(table, 2));
        let mut y = f32::from(i16_at(table, 4));
        if u16_at(table, 0) == 3 && !self.font.places.is_empty() {
            x += self.delta(table, 6);
            y += self.delta(table, 8);
        }
        (x, y)
    }

    /// Returns how much a number changes with the places of the axes.
    fn delta(&self, table: &[u8], at: usize) -> f32 {
        let Some(device) = linked(table, at) else {
            return 0.0;
        };
        if u16_at(device, 4) != 0x8000 {
            return 0.0;
        }
        let store = self.classes.store();
        store.map_or(0.0, |store| {
            store.delta(index_at(device, 0), index_at(device, 2), &self.font.places)
        })
    }

    /// Adds the numbers of a record to a place. Returns how long it is.
    fn adjust(&mut self, table: &[u8], record: usize, format: u16, at: usize) -> usize {
        let mut offset = record;
        let is_vertical = self.request.is_vertical;
        for bit in 0..8 {
            if format & 1 << bit == 0 {
                continue;
            }
            let value = if bit < 4 {
                f32::from(i16_at(table, offset))
            } else if self.font.places.is_empty() {
                0.0
            } else {
                self.delta(table, offset)
            };
            offset += 2;
            let place = &mut self.places[at];
            match bit & 3 {
                0 => place.x += value,
                1 => place.y += value,
                2 if !is_vertical => place.advance += value,
                3 if is_vertical => place.advance += value,
                _ => {}
            }
        }
        offset - record
    }

    /// Moves a glyph with a table of a lookup.
    fn move_with(
        &mut self,
        lookup: &Lookup,
        table: &[u8],
        at: usize,
        depth: usize,
    ) -> Option<usize> {
        let glyph = self.items[at].id;
        let format = u16_at(table, 0);
        match lookup.kind {
            1 => {
                let place = covered(linked(table, 2)?, glyph)?;
                let kind = u16_at(table, 4);
                let size = kind.count_ones() as usize * 2;
                let record = if format == 1 { 6 } else { 8 + place * size };
                self.adjust(table, record, kind, at);
                Some(at + 1)
            }
            2 => self.move_pair(lookup, table, at),
            3 => self.connect(lookup, table, at),
            4..=6 => self.move_mark(lookup, table, at),
            7 | 8 => self.apply_context(lookup, table, at, depth, lookup.kind == 8),
            _ => None,
        }
    }

    /// Moves two glyphs that follow each other.
    fn move_pair(&mut self, lookup: &Lookup, table: &[u8], at: usize) -> Option<usize> {
        let place = covered(linked(table, 2)?, self.items[at].id)?;
        let next = (at + 1..self.items.len())
            .find(|at| !self.is_passed(lookup, &self.items[*at], true))?;
        let other = self.items[next].id;
        let (first, second) = (u16_at(table, 4), u16_at(table, 6));
        let size = (first.count_ones() + second.count_ones()) as usize * 2;
        let (table, record) = if u16_at(table, 0) == 1 {
            let set = linked(table, 10 + place * 2)?;
            let (mut low, mut high) = (0, index_at(set, 0));
            loop {
                if low >= high {
                    return None;
                }
                let middle = usize::midpoint(low, high);
                let found = u16_at(set, 2 + middle * (size + 2));
                match found.cmp(&other) {
                    std::cmp::Ordering::Equal => break (set, 4 + middle * (size + 2)),
                    std::cmp::Ordering::Less => low = middle + 1,
                    std::cmp::Ordering::Greater => high = middle,
                }
            }
        } else {
            let one = usize::from(class_of(linked(table, 8)?, self.items[at].id));
            let two = usize::from(class_of(linked(table, 10)?, other));
            let count = index_at(table, 14);
            if one >= index_at(table, 12) || two >= count {
                return None;
            }
            (table, 16 + (one * count + two) * size)
        };
        let used = self.adjust(table, record, first, at);
        self.adjust(table, record + used, second, next);
        Some(if second == 0 { next } else { next + 1 })
    }

    /// Connects two letters of a cursive script.
    fn connect(&mut self, lookup: &Lookup, table: &[u8], at: usize) -> Option<usize> {
        let coverage = linked(table, 2)?;
        let own = covered(coverage, self.items[at].id)?;
        let entry = linked(table, 6 + own * 4)?;
        let before = self.previous(lookup, at)?;
        let other = covered(coverage, self.items[before].id)?;
        let exit = linked(table, 8 + other * 4)?;
        let ((exit_x, exit_y), (entry_x, entry_y)) = (self.anchor(exit), self.anchor(entry));
        if self.request.is_vertical {
            return Some(at + 1);
        }
        if self.request.is_reversed {
            let gone = exit_x + self.places[before].x;
            self.places[before].advance -= gone;
            self.places[before].x -= gone;
            self.places[at].advance = entry_x + self.places[at].x;
        } else {
            self.places[before].advance = exit_x + self.places[before].x;
            let gone = entry_x + self.places[at].x;
            self.places[at].advance -= gone;
            self.places[at].x -= gone;
        }
        let distance = (at - before) as i32;
        let is_first_moved = lookup.flags & 1 != 0;
        let (child, back, up) = if is_first_moved {
            (before, -distance, entry_y - exit_y)
        } else {
            (at, distance, exit_y - entry_y)
        };
        let place = &mut self.places[child];
        place.back = back;
        place.is_mark = false;
        place.y = up;
        Some(at + 1)
    }

    /// Puts a mark on a letter, a joined glyph or another mark.
    fn move_mark(&mut self, lookup: &Lookup, table: &[u8], at: usize) -> Option<usize> {
        let mark = covered(linked(table, 2)?, self.items[at].id)?;
        let own = self.items[at];
        let base = if lookup.kind == 6 {
            let base = self.previous(lookup, at)?;
            let other = self.items[base];
            if other.kind != 3 {
                return None;
            }
            let is_same = own.joined == other.joined && own.part == other.part;
            let is_loose = own.part == 0 || other.part == 0;
            if !is_same && !(is_loose && (own.joined == 0 || other.joined == 0)) {
                return None;
            }
            base
        } else {
            (0..at).rev().find(|at| {
                let item = &self.items[*at];
                item.kind != 3 && !(item.is_hidden && !item.is_replaced)
            })?
        };
        let place = covered(linked(table, 4)?, self.items[base].id)?;
        let classes = index_at(table, 6);
        let marks = linked(table, 8)?;
        let bases = linked(table, 10)?;
        let class = index_at(marks, 2 + mark * 4);
        let mark_anchor = linked(marks, 4 + mark * 4)?;
        let base_anchor = if lookup.kind == 5 {
            let parts = linked(bases, 2 + place * 2)?;
            let count = index_at(parts, 0);
            let is_own = own.joined != 0 && own.joined == self.items[base].joined && own.part > 0;
            let part = if is_own {
                usize::from(own.part).min(count)
            } else {
                count
            };
            linked(parts, 2 + (part.checked_sub(1)? * classes + class) * 2)?
        } else {
            linked(bases, 2 + (place * classes + class) * 2)?
        };
        let ((base_x, base_y), (mark_x, mark_y)) =
            (self.anchor(base_anchor), self.anchor(mark_anchor));
        let target = &mut self.places[at];
        target.x = base_x - mark_x;
        target.y = base_y - mark_y;
        target.back = (at - base) as i32;
        target.is_mark = true;
        Some(at + 1)
    }

    /// Moves glyphs with the table `kern`.
    fn kern(&mut self) {
        let table = self.font.face.kern();
        if u16_at(table, 0) != 0 {
            return;
        }
        let mut at = 0;
        while at + 1 < self.items.len() {
            let next = (at + 1..self.items.len()).find(|at| self.items[*at].kind != 3);
            let Some(next) = next else { break };
            if self.items[at].kind != 3 {
                let (one, other) = (self.items[at].id, self.items[next].id);
                self.places[at].advance += kern_pair(table, one, other);
            }
            at = next;
        }
    }

    /// Puts marks above or below letters by the size of both.
    fn place_marks(&mut self) {
        let font = self.font;
        for at in 1..self.items.len() {
            let class = combining_class(self.items[at].c);
            if self.items[at].kind != 3 || class == 0 {
                continue;
            }
            let Some(base) = (0..at).rev().find(|at| self.items[*at].kind != 3) else {
                continue;
            };
            let bounds = |id: u16| font.face.outline(id, &font.places).bounds();
            let own = bounds(self.items[at].id);
            let other = bounds(self.items[base].id);
            let (Some((low, high)), Some((below, above))) = (own, other) else {
                continue;
            };
            let gap = font.face.units / 16.0;
            let x = f32::midpoint(below.x, above.x) - f32::midpoint(low.x, high.x);
            let earlier = self.items[base + 1..at]
                .iter()
                .filter(|item| combining_class(item.c) == class)
                .count() as f32;
            let step = (high.y - low.y + gap) * earlier;
            let y = match class {
                230 | 232 | 228 | 216 | 214 => above.y + gap - low.y + step,
                220 | 222 | 218 | 202 => below.y - gap - high.y - step,
                _ => 0.0,
            };
            let place = &mut self.places[at];
            (place.x, place.y) = (
                x,
                if class >= 230 && low.y > above.y {
                    step
                } else {
                    y
                },
            );
            place.back = (at - base) as i32;
            place.is_mark = true;
        }
    }

    /// Returns the glyphs in the order they are shown.
    fn finish(self) -> Vec<Glyph> {
        let space = self.font.glyph(' ');
        let font = self.font;
        let is_vertical = self.request.is_vertical;
        let glyphs = self.items.iter().zip(&self.places).map(|(item, place)| {
            let is_gone = item.is_hidden && !item.is_replaced;
            let mut place = *place;
            if is_vertical {
                place.x -= font.width(item.id) / 2.0;
                place.y -= font.face.top(item.id, &font.places);
            }
            Glyph {
                id: if is_gone { space } else { item.id },
                cluster: item.cluster,
                advance: if is_gone { 0.0 } else { place.advance },
                x: place.x,
                y: place.y,
            }
        });
        if self.request.is_reversed {
            glyphs.rev().collect()
        } else {
            glyphs.collect()
        }
    }
}

/// Returns how much closer two glyphs are, from the table `kern`.
fn kern_pair(table: &[u8], one: u16, other: u16) -> f32 {
    let mut sum = 0.0;
    let mut start = 4;
    for _ in 0..index_at(table, 2) {
        let part = from(table, start);
        let kind = u16_at(part, 4);
        let length = index_at(part, 2);
        start += length.max(6);
        if kind & 1 == 0 || kind & 6 != 0 {
            continue;
        }
        if kind >> 8 == 0 {
            let wanted = u32::from(one) << 16 | u32::from(other);
            let (mut low, mut high) = (0, index_at(part, 6));
            while low < high {
                let middle = usize::midpoint(low, high);
                let found = u32_at(part, 14 + middle * 6);
                match found.cmp(&wanted) {
                    std::cmp::Ordering::Equal => {
                        sum += f32::from(i16_at(part, 18 + middle * 6));
                        break;
                    }
                    std::cmp::Ordering::Less => low = middle + 1,
                    std::cmp::Ordering::Greater => high = middle,
                }
            }
        } else if kind >> 8 == 2 {
            let class = |at: usize, glyph: u16| {
                let classes = linked(part, at)?;
                let place = glyph.checked_sub(u16_at(classes, 0))?;
                (place < u16_at(classes, 2)).then(|| index_at(classes, 4 + usize::from(place) * 2))
            };
            if let (Some(left), Some(right)) = (class(8, one), class(10, other)) {
                sum += f32::from(i16_at(part, left + right));
            }
        }
    }
    sum
}

/// Reports whether a table of a lookup would replace glyphs, without looking
/// at what is around them.
fn would_apply(kind: u16, table: &[u8], glyphs: &[u16]) -> bool {
    let find = || {
        let place = covered(linked(table, 2)?, glyphs[0])?;
        match kind {
            1..=3 => (glyphs.len() == 1).then_some(()),
            4 => {
                let set = linked(table, 6 + place * 2)?;
                (0..index_at(set, 0))
                    .any(|at| {
                        let Some(ligature) = linked(set, 2 + at * 2) else {
                            return false;
                        };
                        index_at(ligature, 2) == glyphs.len()
                            && (1..glyphs.len())
                                .all(|part| u16_at(ligature, 2 + part * 2) == glyphs[part])
                    })
                    .then_some(())
            }
            5 | 6 => {
                let is_chained = kind == 6;
                let (own, set) = if u16_at(table, 0) == 1 {
                    (None, linked(table, 6 + place * 2)?)
                } else {
                    let own = linked(table, if is_chained { 6 } else { 4 })?;
                    let class = usize::from(class_of(own, glyphs[0]));
                    let start = if is_chained { 12 } else { 8 };
                    (Some(own), linked(table, start + class * 2)?)
                };
                let name = |glyph: u16| own.map_or(glyph, |own| class_of(own, glyph));
                (0..index_at(set, 0))
                    .any(|at| {
                        let Some(rule) = linked(set, 2 + at * 2) else {
                            return false;
                        };
                        let offset = if is_chained {
                            2 + index_at(rule, 0) * 2
                        } else {
                            0
                        };
                        let input = offset + if is_chained { 2 } else { 4 };
                        index_at(rule, offset) == glyphs.len()
                            && (1..glyphs.len()).all(|part| {
                                u16_at(rule, input + (part - 1) * 2) == name(glyphs[part])
                            })
                    })
                    .then_some(())
            }
            _ => None,
        }
    };
    let is_coverage = matches!(kind, 5 | 6) && u16_at(table, 0) == 3;
    if is_coverage {
        let (count, start) = if kind == 6 {
            let input = 4 + index_at(table, 2) * 2;
            (index_at(table, input), input + 2)
        } else {
            (index_at(table, 2), 6)
        };
        return count == glyphs.len()
            && (0..count).all(|part| {
                linked(table, start + part * 2)
                    .is_some_and(|coverage| covered(coverage, glyphs[part]).is_some())
            });
    }
    find().is_some()
}
