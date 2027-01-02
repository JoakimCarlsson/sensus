//! What the scripts of the world ask for.

use crate::shape::{ALL, Font, Item};
use unicode::{Category, JoiningType, Script, category, combining_class, joining_type};

/// What a character without a shape says about its neighbours.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Joiner {
    /// Nothing.
    None,
    /// They are to be kept apart.
    Splits,
    /// They are to be joined.
    Joins,
}

/// How a script is shaped.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Shaper {
    /// Glyph after glyph.
    #[default]
    Plain,
    /// Letters have a shape for each place in a word.
    Cursive,
    /// Syllables are made of up to three letters.
    Hangul,
    /// Syllables are put in another order, with the main consonant found by
    /// the shapes the font has.
    Indic,
    /// Some parts of syllables go to their front.
    Reordered,
}

/// What shapers can ask of a font.
pub struct Context<'a> {
    /// The script.
    pub script: Script,
    /// Reports whether a feature would replace glyphs.
    pub would: &'a dyn Fn([u8; 4], &[u16]) -> bool,
}

/// Glyphs that follow others in cursive scripts and end there.
const LAST: u32 = 2;
/// Glyphs between others.
const MIDDLE: u32 = 4;
/// Glyphs at the start of a word.
const FIRST: u32 = 8;
/// Glyphs that stand alone.
const ALONE: u32 = 16;
/// A leading `r` that goes above the syllable.
const REPH: u32 = 32;
/// Consonants in front of the main one.
const HALF: u32 = 64;
/// Consonants behind the main one.
const AFTER: u32 = 128;
/// Consonants that go in front of the main one.
const BEFORE: u32 = 256;

/// The features of cursive scripts.
const CURSIVE: &[[u8; 4]] = &[*b"isol", *b"fina", *b"medi", *b"init"];
/// The features of Hangul.
const HANGUL: &[[u8; 4]] = &[*b"ljmo", *b"vjmo", *b"tjmo"];
/// The features of syllables, in the order they apply.
const INDIC: &[[u8; 4]] = &[
    *b"nukt", *b"akhn", *b"rphf", *b"rkrf", *b"pref", *b"blwf", *b"abvf", *b"half", *b"pstf",
    *b"vatu", *b"cjct", *b"init",
];
/// The features of syllables with parts that go to the front.
const REORDERED: &[[u8; 4]] = &[
    *b"nukt", *b"akhn", *b"rphf", *b"pref", *b"rkrf", *b"abvf", *b"blwf", *b"half", *b"pstf",
    *b"vatu", *b"cjct",
];
/// The features that are applied to whole syllables.
const LATE: &[[u8; 4]] = &[*b"pres", *b"abvs", *b"blws", *b"psts", *b"haln"];

/// No part of a syllable.
const OTHER: u8 = 0;
/// A consonant.
const CONSONANT: u8 = 1;
/// The consonant `r`.
const RA: u8 = 2;
/// A vowel that stands alone.
const VOWEL: u8 = 3;
/// A dot that changes a consonant.
const NUKTA: u8 = 4;
/// The sign that takes the vowel from a consonant.
const HALANT: u8 = 5;
/// A vowel on a consonant.
const MATRA: u8 = 6;
/// A sign on the whole syllable.
const SIGN: u8 = 7;
/// Asks for the parts to be joined.
const JOINS: u8 = 8;
/// Asks for the parts to be kept apart.
const SPLITS: u8 = 9;

/// The place of a leading `r` before it goes above.
const AT_REPH: u8 = 1;
/// The place of vowels in front.
const AT_LEFT: u8 = 2;
/// The place of consonants in front.
const AT_HALF: u8 = 3;
/// The place of the main consonant.
const AT_BASE: u8 = 4;
/// The place of vowels before consonants below.
const AT_BEFORE_BELOW: u8 = 7;
/// The place of consonants below.
const AT_BELOW: u8 = 8;
/// The place after consonants below.
const AT_AFTER_BELOW: u8 = 9;
/// The place of consonants behind.
const AT_POST: u8 = 11;
/// The place after consonants behind.
const AT_AFTER_POST: u8 = 12;
/// The place of signs.
const AT_SIGN: u8 = 13;

/// Reports whether a vowel goes in front of the letters it follows.
fn is_left(c: char) -> bool {
    matches!(
        u32::from(c),
        0x93f | 0x94e
            | 0x9bf
            | 0x9c7
            | 0x9c8
            | 0xa3f
            | 0xabf
            | 0xb47
            | 0xbc6..=0xbc8
            | 0xd46..=0xd48
            | 0xdd9
            | 0xddb
            | 0x1031
            | 0x1084
            | 0x17c1..=0x17c3
            | 0x1a19
            | 0x1a6e..=0x1a72
            | 0x1b3e
            | 0x1b3f
            | 0x1ba6
            | 0x1c27..=0x1c29
            | 0xa9ba
            | 0xa9bb
            | 0xaa2f
            | 0xaa30
            | 0x110b1
            | 0x1112c
            | 0x111b4
            | 0x11347
            | 0x11348
            | 0x114b1
            | 0x114b9
            | 0x115b0
            | 0x115b8
    )
}

/// Returns the part of a syllable a character is.
fn role(c: char) -> u8 {
    let code = u32::from(c);
    match code {
        0x200c => return SPLITS,
        0x200d => return JOINS,
        0xa0 | 0x25cc => return CONSONANT,
        0x964 | 0x965 => return OTHER,
        0xd80..=0xdff => {
            return match code {
                0xdbb => RA,
                0xd81..=0xd83 => SIGN,
                0xd85..=0xd96 => VOWEL,
                0xd9a..=0xdc6 => CONSONANT,
                0xdca => HALANT,
                0xdcf..=0xddf | 0xdf2 | 0xdf3 => MATRA,
                _ => OTHER,
            };
        }
        0x900..=0xd7f => {}
        _ => return if category(c).is_mark() { SIGN } else { OTHER },
    }
    match (code & 0x7f, code) {
        (_, 0x930 | 0x9b0 | 0x9f0 | 0xa30 | 0xab0 | 0xb30 | 0xbb0 | 0xc30 | 0xcb0 | 0xd30) => RA,
        (_, 0x9ce) => CONSONANT,
        (_, 0xa70 | 0xa71) => SIGN,
        (0..=3, _) => SIGN,
        (4..=0x14 | 0x60 | 0x61, _) => VOWEL,
        (0x15..=0x39 | 0x58..=0x5f, _) => CONSONANT,
        (0x3c, _) => NUKTA,
        (0x4d, _) => HALANT,
        (0x3a..=0x4c | 0x4e | 0x4f | 0x55..=0x57 | 0x62 | 0x63, _) => {
            if category(c).is_mark() {
                MATRA
            } else {
                OTHER
            }
        }
        (0x51..=0x54, _) => SIGN,
        (0x72..=0x7f, 0x972..=0x97f) => VOWEL,
        _ => {
            if category(c).is_mark() {
                SIGN
            } else {
                OTHER
            }
        }
    }
}

impl Shaper {
    /// Returns how a script is shaped with a font that has a tag for it.
    pub fn of(script: Script, tag: [u8; 4]) -> Shaper {
        let is_known = !matches!(&tag, b"DFLT" | b"dflt" | b"latn");
        match script.code() {
            "Arab" | "Syrc" | "Mong" | "Mand" | "Nkoo" | "Phag" | "Adlm" | "Rohg" | "Mani"
            | "Sogd" | "Phlp" | "Chrs" | "Ougr" => Shaper::Cursive,
            "Hang" => Shaper::Hangul,
            "Deva" | "Beng" | "Guru" | "Gujr" | "Orya" | "Taml" | "Telu" | "Knda" | "Mlym"
            | "Sinh"
                if is_known =>
            {
                Shaper::Indic
            }
            "Khmr" | "Mymr" | "Bali" | "Java" | "Cakm" | "Lana" | "Cham" | "Sund" | "Lepc"
            | "Limb" | "Bugi" | "Mtei" | "Tibt" | "Brah" | "Kthi" | "Shrd" | "Gran" | "Tirh"
            | "Sidd" | "Modi" | "Takr" | "Newa" | "Tglg" | "Hano" | "Buhd" | "Tagb" | "Rjng"
            | "Batk" | "Saur" | "Kawi"
                if is_known =>
            {
                Shaper::Reordered
            }
            _ => Shaper::Plain,
        }
    }

    /// Returns the features that have a stage of their own.
    pub fn stages(self) -> &'static [[u8; 4]] {
        match self {
            Shaper::Plain => &[],
            Shaper::Cursive => CURSIVE,
            Shaper::Hangul => HANGUL,
            Shaper::Indic => INDIC,
            Shaper::Reordered => REORDERED,
        }
    }

    /// Returns the features that are on for all glyphs in the last stage.
    pub fn features(self) -> &'static [[u8; 4]] {
        if self.has_syllables() { LATE } else { &[] }
    }

    /// Returns which glyphs a feature holds for.
    pub fn mask(self, tag: [u8; 4]) -> u32 {
        match (self, &tag) {
            (Shaper::Cursive, b"isol") => ALONE,
            (Shaper::Cursive | Shaper::Indic, b"init") | (Shaper::Hangul, b"ljmo") => FIRST,
            (Shaper::Cursive, b"medi") | (Shaper::Hangul, b"vjmo") => MIDDLE,
            (Shaper::Cursive, b"fina") | (Shaper::Hangul, b"tjmo") => LAST,
            (Shaper::Indic, b"rphf") => REPH,
            (Shaper::Indic, b"half") => HALF,
            (Shaper::Indic, b"blwf" | b"abvf" | b"pstf") => AFTER,
            (Shaper::Indic, b"pref") => BEFORE,
            _ => ALL,
        }
    }

    /// Returns the feature after which syllables get their last order.
    pub fn last_basic(self) -> Option<[u8; 4]> {
        (self == Shaper::Indic).then_some(*b"cjct")
    }

    /// Reports whether glyphs are looked at in syllables.
    pub fn has_syllables(self) -> bool {
        matches!(self, Shaper::Indic | Shaper::Reordered)
    }

    /// Reports whether joined letters are used without being asked for.
    pub fn joins_letters(self) -> bool {
        self != Shaper::Indic
    }

    /// Reports whether a letter and its mark can become one character.
    pub fn composes(self) -> bool {
        !self.has_syllables()
    }

    /// Reports whether marks lose their width before lookups move glyphs.
    pub fn drops_mark_widths_early(self, script: Script) -> bool {
        self == Shaper::Reordered || script.code() == "Sinh"
    }

    /// Reports whether marks lose their width after lookups moved glyphs.
    pub fn drops_mark_widths(self) -> bool {
        matches!(self, Shaper::Plain | Shaper::Cursive)
    }

    /// Reports whether a character is always split into its parts.
    pub fn splits(self, c: char) -> bool {
        match u32::from(c) {
            0xe33 | 0xeb3 => true,
            0xc48
            | 0xcc0
            | 0xcc7
            | 0xcc8
            | 0xcca
            | 0xccb
            | 0x9cb
            | 0x9cc
            | 0xb48
            | 0xb4b
            | 0xb4c
            | 0xbca..=0xbcc
            | 0xd4a..=0xd4c
            | 0xdda
            | 0xddc..=0xdde
            | 0x1b40
            | 0x1b41
            | 0x1134b
            | 0x1134c
            | 0x114bb
            | 0x114bc
            | 0x114be
            | 0x115ba
            | 0x115bb
            | 0x17be..=0x17c0
            | 0x17c4
            | 0x17c5 => self.has_syllables(),
            _ => false,
        }
    }

    /// Returns the parts of a character that Unicode does not split.
    pub fn parts(self, c: char) -> Option<&'static str> {
        Some(match u32::from(c) {
            0xe33 => "\u{e4d}\u{e32}",
            0xeb3 => "\u{ecd}\u{eb2}",
            0x17be => "\u{17c1}\u{17be}",
            0x17bf => "\u{17c1}\u{17bf}",
            0x17c0 => "\u{17c1}\u{17c0}",
            0x17c4 => "\u{17c1}\u{17c4}",
            0x17c5 => "\u{17c1}\u{17c5}",
            _ => return None,
        })
    }

    /// Notes what is known from characters alone. `joins` tells whether letters
    /// before and after them join the first and the last one.
    pub fn prepare(self, items: &mut [Item], joins: (bool, bool)) {
        match self {
            Shaper::Plain => lower_dots(items),
            Shaper::Cursive => join_cursive(items, joins),
            Shaper::Hangul => {
                for item in items {
                    item.mask |= match u32::from(item.c) {
                        0x1100..=0x115f | 0xa960..=0xa97f => FIRST,
                        0x1160..=0x11a7 | 0xd7b0..=0xd7c6 => MIDDLE,
                        0x11a8..=0x11ff | 0xd7cb..=0xd7ff => LAST,
                        _ => 0,
                    };
                }
            }
            Shaper::Indic => find_syllables(items, syllable_end),
            Shaper::Reordered => find_syllables(items, cluster_end),
        }
    }

    /// Puts the parts of syllables in the order the features of a font expect.
    pub fn order_first(self, items: &mut [Item], context: &Context) {
        each_syllable(items, |items, _| {
            if self == Shaper::Indic {
                order_indic(items, context);
            } else {
                order_front(items);
            }
        });
    }

    /// Puts the parts of syllables in the order they are shown.
    pub fn order_last(self, items: &mut [Item], script: Script) {
        each_syllable(items, |items, is_word_start| {
            order_shown(items, script, is_word_start);
        });
    }
}

/// Puts the ring of a split vowel below the tone it follows.
fn lower_dots(items: &mut [Item]) {
    for at in 1..items.len() {
        if matches!(items[at].c, '\u{e4d}' | '\u{ecd}') {
            let mut place = at;
            while place > 0
                && matches!(items[place - 1].c, '\u{e48}'..='\u{e4b}' | '\u{ec8}'..='\u{ecb}')
            {
                items.swap(place, place - 1);
                place -= 1;
            }
            if place < at {
                let cluster = items[place..=at].iter().map(|item| item.cluster).min();
                for item in &mut items[place..=at] {
                    item.cluster = cluster.unwrap_or(item.cluster);
                }
            }
        }
    }
}

/// Finds the shape of each letter of a cursive script, where others before and
/// after them may join the first and the last one.
fn join_cursive(items: &mut [Item], joins: (bool, bool)) {
    let mut before: Option<(usize, JoiningType)> = None;
    for at in 0..items.len() {
        let kind = joining_type(items[at].c);
        if kind == JoiningType::Transparent {
            continue;
        }
        items[at].mask |= ALONE;
        let is_joined = before.map_or(joins.0, |(_, joining)| joining.joins_next());
        if is_joined && kind.joins_last() {
            if let Some((other, _)) = before {
                join_next(&mut items[other].mask);
            }
            items[at].mask = items[at].mask & !ALONE | LAST;
        }
        before = Some((at, kind));
    }
    if let Some((last, _)) = before.filter(|(_, kind)| joins.1 && kind.joins_next()) {
        join_next(&mut items[last].mask);
    }
}

/// Changes the shape of a letter to one that joins the next one.
fn join_next(mask: &mut u32) {
    *mask = if *mask & LAST != 0 {
        *mask & !LAST | MIDDLE
    } else {
        *mask & !ALONE | FIRST
    };
}

/// Numbers syllables, whose ends a function finds.
fn find_syllables(items: &mut [Item], end_of: fn(&[Item], usize) -> usize) {
    for item in &mut *items {
        item.role = role(item.c);
    }
    let mut start = 0;
    let mut number = 0_u8;
    while start < items.len() {
        let end = end_of(items, start).max(start + 1);
        number = number.wrapping_add(1);
        let cluster = items[start].cluster;
        for item in &mut items[start..end] {
            item.syllable = number;
            item.cluster = cluster;
        }
        start = end;
    }
}

/// Returns where a syllable ends that starts at a place.
fn syllable_end(items: &[Item], start: usize) -> usize {
    let role = |at: usize| items.get(at).map_or(OTHER, |item| item.role);
    let is_joiner = |at: usize| matches!(role(at), JOINS | SPLITS);
    let mut at = start;
    if !matches!(role(at), CONSONANT | RA | VOWEL) {
        if role(at) == OTHER || is_joiner(at) {
            return at + 1;
        }
    } else {
        at += 1;
        loop {
            while role(at) == NUKTA {
                at += 1;
            }
            let mut next = at;
            if is_joiner(next) && role(next + 1) == HALANT {
                next += 1;
            }
            if role(next) != HALANT {
                break;
            }
            next += 1;
            while is_joiner(next) {
                next += 1;
            }
            if !matches!(role(next), CONSONANT | RA | VOWEL) {
                at = next;
                break;
            }
            at = next + 1;
        }
    }
    loop {
        let next = if is_joiner(at) { at + 1 } else { at };
        if !matches!(role(next), MATRA | NUKTA | HALANT) {
            break;
        }
        at = next + 1;
    }
    while role(at) == SIGN || is_joiner(at) && role(at + 1) == SIGN {
        at += 1;
    }
    at
}

/// Reports whether a character puts the consonant after it below.
fn stacks(c: char) -> bool {
    matches!(
        u32::from(c),
        0x1039
            | 0x17d2
            | 0x1a60
            | 0x1b44
            | 0xa9c0
            | 0x11046
            | 0x110b9
            | 0x11133
            | 0x111c0
            | 0x1134d
            | 0x114c2
            | 0x115bf
            | 0x1163f
            | 0x116b6
            | 0x11442
            | 0x1bab
            | 0xaaf6
            | 0x11f42
    )
}

/// Returns where a letter with its marks and what is stacked ends.
fn cluster_end(items: &[Item], start: usize) -> usize {
    let mut at = start + 1;
    while let Some(item) = items.get(at) {
        let is_part = category(item.c).is_mark() || matches!(item.role, JOINS | SPLITS);
        let is_stacked = stacks(items[at - 1].c)
            && matches!(
                category(item.c),
                Category::OtherLetter | Category::OtherNumber
            );
        if !is_part && !is_stacked {
            break;
        }
        at += 1;
    }
    at
}

/// Calls `order` for every syllable with whether a word starts there.
fn each_syllable(items: &mut [Item], mut order: impl FnMut(&mut [Item], bool)) {
    let mut start = 0;
    while start < items.len() {
        let number = items[start].syllable;
        let length = items[start..]
            .iter()
            .take_while(|item| item.syllable == number)
            .count();
        let is_word_start = start == 0
            || !(items[start - 1].c.is_alphanumeric() || category(items[start - 1].c).is_mark());
        order(&mut items[start..start + length], is_word_start);
        start += length;
    }
}

/// Moves what is shown in front of the main letter there.
fn order_front(items: &mut [Item]) {
    if items.len() < 2 || category(items[0].c).is_mark() {
        return;
    }
    let mut start = 0;
    let is_kinzi = items.len() > 3
        && matches!(items[0].c, '\u{1004}' | '\u{101b}' | '\u{105a}')
        && items[1].c == '\u{103a}'
        && items[2].c == '\u{1039}';
    if is_kinzi {
        items[..4].rotate_left(3);
        for item in &mut items[1..4] {
            item.position = AT_BEFORE_BELOW;
        }
    }
    for at in 1..items.len() {
        let c = items[at].c;
        if is_left(c) {
            items[start..=at].rotate_right(1);
            start += 1;
        } else if c == '\u{103c}' {
            items[start..=at].rotate_right(1);
        } else if c == '\u{179a}' && items[at - 1].c == '\u{17d2}' {
            items[start..=at].rotate_right(2);
        }
    }
}

/// Finds the main consonant of a syllable and puts all parts around it.
fn order_indic(items: &mut [Item], context: &Context) {
    let count = items.len();
    let is_letter = |item: &Item| matches!(item.role, CONSONANT | RA | VOWEL);
    if !is_letter(&items[0]) {
        return;
    }
    let would = context.would;
    let code = context.script.code();
    let has_reph = count > 2
        && items[0].role == RA
        && items[1].role == HALANT
        && items[2..].iter().any(is_letter)
        && if items[2].role == JOINS {
            matches!(code, "Sinh" | "Telu")
                && would(*b"rphf", &[items[0].id, items[1].id, items[2].id])
        } else {
            items[2].role != SPLITS && would(*b"rphf", &[items[0].id, items[1].id])
        };
    let limit = if has_reph { 2 } else { 0 };
    let mut base = limit;
    for at in (limit..count).rev() {
        if !is_letter(&items[at]) || code == "Sinh" {
            continue;
        }
        base = at;
        if at == limit || items[at - 1].role != HALANT {
            break;
        }
        let pair = [items[at - 1].id, items[at].id];
        let turned = [items[at].id, items[at - 1].id];
        let has = |tag: [u8; 4]| would(tag, &pair) || would(tag, &turned);
        items[at].position = if has(*b"blwf") || has(*b"vatu") {
            AT_BELOW
        } else if has(*b"pstf") {
            AT_POST
        } else if has(*b"pref") {
            items[at].mask |= BEFORE;
            items[at - 1].mask |= BEFORE;
            AT_POST
        } else {
            break;
        };
    }
    let is_first_main = items[limit..count].iter().position(is_letter);
    if let Some(first) = is_first_main {
        base = base.max(limit + first);
    }
    if code == "Sinh" {
        for at in limit..count {
            if is_letter(&items[at]) {
                if at > limit && items[at - 1].role == JOINS {
                    items[at].position = AT_BELOW;
                } else {
                    base = at;
                }
            }
        }
    }
    let vowels = match code {
        "Deva" => AT_AFTER_BELOW,
        "Telu" | "Knda" => AT_BEFORE_BELOW,
        _ => AT_AFTER_POST,
    };
    items[base].position = AT_BASE;
    let mut last = AT_HALF;
    for (at, item) in items.iter_mut().enumerate() {
        item.position = match item.role {
            _ if at < limit => AT_REPH,
            _ if at < base => AT_HALF,
            CONSONANT | RA | VOWEL => item.position.max(AT_BASE),
            MATRA if is_left(item.c) => AT_LEFT,
            MATRA
                if matches!(
                    u32::from(item.c),
                    0xc43..=0xc7f | 0xcc3 | 0xcc4 | 0xcd5 | 0xcd6
                ) =>
            {
                AT_AFTER_BELOW
            }
            MATRA => vowels,
            SIGN => AT_SIGN,
            _ => last,
        };
        if item.position != AT_LEFT {
            last = item.position;
        }
        item.mask |= match item.position {
            AT_REPH => REPH,
            AT_HALF => HALF,
            AT_BELOW..=AT_AFTER_POST => AFTER,
            _ => 0,
        };
    }
    for at in base + 1..count {
        if items[at].role == HALANT && items.get(at + 1).is_some_and(is_letter) {
            items[at].position = items[at + 1].position;
            items[at].mask |= AFTER;
        }
    }
    for at in 1..count {
        let is_kept_apart = items[at].role == SPLITS && items[at - 1].role == HALANT;
        if is_kept_apart {
            let start = (0..at).rev().find(|at| is_letter(&items[*at])).unwrap_or(0);
            for item in &mut items[start..at] {
                item.mask &= !HALF;
            }
        }
        if items[at].role == JOINS && items[at - 1].role == HALANT {
            for item in &mut items[base.min(at)..at] {
                item.mask |= HALF;
            }
        }
    }
    items.sort_by_key(|item| item.position);
}

/// Moves vowels next to the main consonant and a leading `r` above it.
fn order_shown(items: &mut [Item], script: Script, is_word_start: bool) {
    let count = items.len();
    let is_halant = |item: &Item| item.role == HALANT && !item.is_replaced;
    let base = items.iter().position(|item| item.position >= AT_BASE);
    let base = base.unwrap_or(count);
    let first_letter = items.iter().position(|item| item.position > AT_REPH);
    let moved = items.iter().rposition(|item| {
        item.mask & BEFORE != 0 && item.is_replaced && item.parts > 1 && item.position == AT_POST
    });
    if let Some(moved) = moved.filter(|moved| *moved > base) {
        let halves = items[first_letter.unwrap_or(0)..base].iter();
        let start = halves
            .rev()
            .take_while(|item| !is_halant(item) && item.position != AT_LEFT)
            .count();
        let start = if start == base { base } else { base - start };
        items[start..=moved].rotate_right(1);
    }
    let vowels = items.iter().position(|item| item.position == AT_LEFT);
    if let Some(first) = vowels {
        let halves = items[first..base].iter().rposition(is_halant);
        if let Some(halant) = halves {
            let number = items[first..base]
                .iter()
                .take_while(|item| item.position == AT_LEFT)
                .count();
            let mut target = first + halant + 1;
            if target < base && matches!(items[target].role, JOINS | SPLITS) {
                target += 1;
            }
            items[first..target].rotate_left(number);
        } else if is_word_start && first == 0 {
            items[0].mask |= FIRST;
        }
    }
    let has_reph = count > 1 && items[0].position == AT_REPH && items[0].parts > 1;
    if !has_reph {
        return;
    }
    let explicit = items[1..base.max(1)].iter().position(is_halant);
    let target = if let Some(halant) = explicit {
        let after = halant + 1;
        after
            + usize::from(
                items
                    .get(after + 1)
                    .is_some_and(|item| matches!(item.role, JOINS | SPLITS)),
            )
    } else {
        let limit = match script.code() {
            "Orya" | "Mlym" => AT_BASE + 1,
            "Guru" => AT_BEFORE_BELOW - 1,
            "Beng" => AT_POST - 1,
            _ => AT_SIGN - 1,
        };
        let last = items.iter().rposition(|item| item.position <= limit);
        let mut last = last.unwrap_or(0);
        if limit == AT_SIGN - 1 && is_halant(&items[last]) && last > base {
            last -= 1;
        }
        last
    };
    items[..=target].rotate_left(1);
}

/// Returns the order of a mark among those on the same letter.
pub fn mark_order(c: char) -> u8 {
    match combining_class(c) {
        10 => 22,
        11 => 15,
        12 => 16,
        13 => 17,
        14 => 23,
        15 => 18,
        16 => 19,
        17 => 20,
        18 => 21,
        19 => 14,
        20 => 24,
        21 => 12,
        22 => 25,
        23 => 13,
        24 => 10,
        25 => 11,
        class @ 27..=32 => class + 1,
        33 => 27,
        class => class,
    }
}

/// Gives a space the font does not have its width.
pub fn fit_space(c: char, font: &Font, advance: &mut f32) {
    let units = font.face.units;
    let share = match c {
        '\u{2000}' | '\u{2002}' => 2.0,
        '\u{2001}' | '\u{2003}' | '\u{3000}' => 1.0,
        '\u{2004}' => 3.0,
        '\u{2005}' => 4.0,
        '\u{2006}' => 6.0,
        '\u{2009}' => 5.0,
        '\u{200a}' => 10.0,
        '\u{202f}' | '\u{205f}' | '\u{2007}' | '\u{2008}' => 0.0,
        _ => return,
    };
    if font.glyph(c) != 0 {
        return;
    }
    *advance = match c {
        '\u{2007}' => font.width(font.glyph('0')),
        '\u{2008}' => font.width(font.glyph('.')),
        '\u{202f}' => *advance / 2.0,
        '\u{205f}' => units * 4.0 / 18.0,
        _ => units / share,
    };
}

/// Returns the tags of a script, the newest first.
pub fn tags(script: Script) -> Vec<[u8; 4]> {
    let code = script.code();
    let newer = match code {
        "Beng" => Some(*b"bng2"),
        "Deva" => Some(*b"dev2"),
        "Gujr" => Some(*b"gjr2"),
        "Guru" => Some(*b"gur2"),
        "Knda" => Some(*b"knd2"),
        "Mlym" => Some(*b"mlm2"),
        "Orya" => Some(*b"ory2"),
        "Taml" => Some(*b"tml2"),
        "Telu" => Some(*b"tel2"),
        "Mymr" => Some(*b"mym2"),
        _ => None,
    };
    let own = match code {
        "Laoo" => *b"lao ",
        "Yiii" => *b"yi  ",
        "Nkoo" => *b"nko ",
        "Vaii" => *b"vai ",
        "Hira" => *b"kana",
        "Zyyy" | "Zinh" | "Zzzz" => *b"DFLT",
        _ => {
            let mut tag = *b"DFLT";
            tag.copy_from_slice(code.as_bytes());
            tag[0] = tag[0].to_ascii_lowercase();
            tag
        }
    };
    newer.into_iter().chain([own]).collect()
}

/// Languages with the tags fonts use for them.
const LANGUAGES: &[(&str, &[u8; 4])] = &[
    ("ar", b"ARA "),
    ("az", b"AZE "),
    ("bg", b"BGR "),
    ("bn", b"BEN "),
    ("ca", b"CAT "),
    ("crh", b"CRT "),
    ("cs", b"CSY "),
    ("cy", b"WEL "),
    ("da", b"DAN "),
    ("de", b"DEU "),
    ("el", b"ELL "),
    ("en", b"ENG "),
    ("es", b"ESP "),
    ("et", b"ETI "),
    ("eu", b"EUQ "),
    ("fa", b"FAR "),
    ("fi", b"FIN "),
    ("fr", b"FRA "),
    ("ga", b"IRI "),
    ("gd", b"GAE "),
    ("gl", b"GAL "),
    ("gsw", b"ALS "),
    ("he", b"IWR "),
    ("hi", b"HIN "),
    ("hr", b"HRV "),
    ("hu", b"HUN "),
    ("is", b"ISL "),
    ("it", b"ITA "),
    ("ja", b"JAN "),
    ("kk", b"KAZ "),
    ("ko", b"KOR "),
    ("ks", b"KSH "),
    ("ku", b"KUR "),
    ("lt", b"LTH "),
    ("lv", b"LVI "),
    ("mk", b"MKD "),
    ("mo", b"MOL "),
    ("mr", b"MAR "),
    ("mt", b"MTS "),
    ("nb", b"NOR "),
    ("ne", b"NEP "),
    ("nl", b"NLD "),
    ("nn", b"NYN "),
    ("no", b"NOR "),
    ("nv", b"NAV "),
    ("pl", b"PLK "),
    ("pt", b"PTG "),
    ("ro", b"ROM "),
    ("ru", b"RUS "),
    ("sa", b"SAN "),
    ("sd", b"SND "),
    ("se", b"NSM "),
    ("sk", b"SKY "),
    ("sl", b"SLV "),
    ("sr", b"SRB "),
    ("sv", b"SVE "),
    ("th", b"THA "),
    ("tr", b"TRK "),
    ("tt", b"TAT "),
    ("uk", b"UKR "),
    ("ur", b"URD "),
    ("vi", b"VIT "),
];

/// Returns the tags fonts use for a language.
pub fn language_tags(language: &str) -> Vec<[u8; 4]> {
    let lower = language.to_ascii_lowercase();
    let mut parts = lower.split('-');
    let first = parts.next().unwrap_or_default();
    if first == "zh" {
        let rest: Vec<&str> = parts.collect();
        let has = |wanted: &str| rest.contains(&wanted);
        return if has("hk") || has("mo") {
            vec![*b"ZHH ", *b"ZHT "]
        } else if has("hant") || has("tw") {
            vec![*b"ZHT "]
        } else {
            vec![*b"ZHS "]
        };
    }
    if let Some((_, tag)) = LANGUAGES.iter().find(|(known, _)| *known == first) {
        return vec![**tag];
    }
    let bytes = first.as_bytes();
    if bytes.len() != 3 {
        return Vec::new();
    }
    let upper = |at: usize| bytes[at].to_ascii_uppercase();
    vec![[upper(0), upper(1), upper(2), b' ']]
}
