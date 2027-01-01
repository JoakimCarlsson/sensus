//! Lines: the text and boxes of a block one after the other, and where lines
//! end.

use crate::autospace;
use crate::block::{Filling, Flow, Room, static_edge};
use crate::ellipsis::Ellipsis;
use crate::engine::{Engine, Range, length};
use crate::fonts::{FontSet, Used};
use crate::fragment::{Edge, Fragment};
use crate::geometry::{Axes, Edges, Len, Logical};
use crate::line::runs_left;
use crate::runs::Wanted;
use crate::shaping::{Direction, Shaped, Spacing};
use crate::tree::{BoxId, Kind, Source, flag};
use css::style::Style;
use css::value::Value;
use css::{Property, Word};
use dom::NodeRef;
use std::rc::Rc;
use unicode::{JoiningType, LineRules, Strictness, WordBreak, bidi, joining_type};

/// Glyphs of a text with where each letter ends.
#[derive(Debug)]
pub struct Run {
    /// The glyphs, whose clusters are bytes of the item.
    pub shaped: Shaped,
    /// The first bytes of clusters with the width before them, in the order of
    /// the text.
    stops: Vec<(u32, f32)>,
    /// How far letters of all fonts go up and down, if there are several.
    others: Option<(Len, Len)>,
    /// Whether no letter moves the next one back.
    is_growing: bool,
}

impl Run {
    /// Collects where letters are.
    pub(crate) fn new(shaped: Shaped, first: &Rc<Used>) -> Run {
        let count = shaped.pieces.iter().map(|piece| piece.glyphs.len()).sum();
        let mut widths: Vec<(u32, f32)> = Vec::with_capacity(count);
        let mut others: Option<(Len, Len)> = None;
        let mut is_sorted = true;
        for piece in &shaped.pieces {
            for glyph in &piece.glyphs {
                if let Some(last) = widths.last_mut() {
                    if last.0 == glyph.cluster {
                        last.1 += glyph.advance;
                        continue;
                    }
                    is_sorted &= last.0 < glyph.cluster;
                }
                widths.push((glyph.cluster, glyph.advance));
            }
            if !Rc::ptr_eq(&piece.used, first) {
                let own = (
                    Len::px(piece.used.ascent.into()),
                    Len::px(piece.used.descent.into()),
                );
                others = Some(others.map_or(own, |known| (known.0.max(own.0), known.1.max(own.1))));
            }
        }
        if !is_sorted {
            widths.sort_by_key(|(cluster, _)| *cluster);
        }
        let mut before = 0.0;
        let mut is_growing = true;
        for (_, width) in &mut widths {
            let own = *width;
            is_growing &= own >= 0.0;
            *width = before;
            before += own;
        }
        Run {
            shaped,
            stops: widths,
            others,
            is_growing,
        }
    }

    /// Returns the width of the text before a byte. Where each byte so far is a
    /// letter of its own, its place is known without a search.
    pub fn before(&self, at: u32) -> f32 {
        let guess = at as usize;
        let place = match self.stops.get(guess) {
            Some(stop) if stop.0 == at && (guess == 0 || self.stops[guess - 1].0 < at) => guess,
            None if self.stops.last().is_none_or(|last| last.0 < at) => self.stops.len(),
            _ => self.stops.partition_point(|(cluster, _)| *cluster < at),
        };
        match self.stops.get(place) {
            Some((_, width)) => *width,
            None => self.shaped.width,
        }
    }

    /// Returns the width of a part of the text.
    #[inline]
    pub fn width(&self, start: u32, end: u32) -> f32 {
        self.before(end) - self.before(start)
    }

    /// Returns the last place up to which the width before every place fits, or
    /// `end`, the length of the text, if all of it does. Nothing is returned if
    /// letters move others back. `fits` says yes for all widths up to one.
    fn reach(&self, end: u32, fits: impl Fn(f32) -> bool) -> Option<u32> {
        if !self.is_growing {
            return None;
        }
        let last = self.stops.last()?;
        if fits(self.shaped.width) && fits(last.1) {
            return Some(end);
        }
        let count = self.stops.partition_point(|(_, width)| fits(*width));
        Some(self.stops[count.checked_sub(1)?].0)
    }
}

/// What a part of a paragraph is.
#[derive(Clone, Debug)]
pub enum ItemKind {
    /// Letters.
    Text(Rc<Run>),
    /// A tab.
    Tab,
    /// The end of a line.
    Newline,
    /// Where an element starts.
    Open,
    /// Where it ends.
    Close,
    /// A box between letters.
    Atom,
    /// A box that floats.
    Float,
    /// A box that is placed further out.
    Out,
    /// A block between lines.
    Block,
}

/// A part of a paragraph.
#[derive(Clone, Debug)]
pub struct Item {
    /// What it is.
    pub kind: ItemKind,
    /// The box: that of the text or element.
    pub id: BoxId,
    /// The first byte.
    pub start: u32,
    /// The byte after the last one.
    pub end: u32,
    /// The level of its direction, odd for those from right to left.
    pub level: u8,
}

/// A part of the text that is the same as in a node.
#[derive(Clone, Copy, Debug)]
pub struct Origin {
    /// The first byte in the paragraph.
    pub start: u32,
    /// The byte after the last one.
    pub end: u32,
    /// The node.
    pub node: NodeRef,
    /// The first byte in the node.
    pub first: u32,
}

/// The lines of a block before they are broken.
#[derive(Debug, Default)]
pub struct Paragraph {
    /// The text.
    pub text: String,
    /// Its parts.
    pub items: Vec<Item>,
    /// Where the text comes from.
    pub origins: Vec<Origin>,
    /// Whether a line can end before each byte.
    breaks: Vec<bool>,
    /// Whether some text runs in another direction than the lines.
    pub has_bidi: bool,
    /// Whether each paragraph finds its direction by itself.
    pub is_plain: bool,
    /// Whether it has the styles of a first line.
    pub is_first: bool,
    /// Whether all of the text is known to be ASCII.
    is_ascii: bool,
    /// Whether there are places where words may be parted with a hyphen.
    has_hyphens: bool,
}

impl Paragraph {
    /// Returns the last place in an item, after byte `start`, where a line can
    /// end and up to which everything fits, if that is easy to tell. `fits`
    /// says whether a width from the start of the item does, and says yes for
    /// all widths up to one.
    fn last_break(
        &self,
        item: &Item,
        run: &Run,
        start: u32,
        fits: impl Fn(f32) -> bool,
    ) -> Option<u32> {
        if self.has_hyphens || start >= item.end {
            return None;
        }
        let reach = item.start + run.reach(item.end - item.start, fits)?;
        let first = start as usize + 1;
        let breaks = self.breaks.get(first..=reach as usize)?;
        let place = breaks.iter().rposition(|can_break| *can_break)?;
        Some((first + place) as u32)
    }
}

/// How spaces of a text are treated.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Spaces {
    /// Whether several become one.
    collapses: bool,
    /// Whether the ends of lines are kept.
    keeps_breaks: bool,
    /// Whether lines end where they are full.
    wraps: bool,
}

/// Reports whether a character keeps a line from ending between it and a box
/// that is laid out as a whole. The no-break space does not.
fn is_glue(c: char) -> bool {
    use unicode::LineClass::{GL, WJ, ZWJ};
    c != '\u{a0}' && matches!(unicode::line_class(c), GL | WJ | ZWJ)
}

/// Sets a text upright across a line that runs down, as one letter as high as
/// the font size, narrower than the font makes it where it would be wider.
/// `shape` shapes a text in a direction, which `is_reversed` turns around.
fn combine(
    text: &str,
    em: f32,
    is_reversed: bool,
    shape: impl Fn(&str, Direction) -> Shaped,
) -> Shaped {
    let text = text.trim();
    let own = if is_reversed {
        Direction::Left
    } else {
        Direction::Right
    };
    let mut shaped = shape(text, own);
    let first = text.chars().next().map(String::from).unwrap_or_default();
    let upright = shape(&first, Direction::DownUpright);
    let height = upright
        .pieces
        .first()
        .and_then(|piece| piece.glyphs.first())
        .map_or(0.0, |glyph| glyph.y);
    let total = shaped.width;
    let squeeze = if total > em { em / total } else { 1.0 };
    let mut pen = -total / 2.0;
    let last = shaped.pieces.len().saturating_sub(1);
    for (number, piece) in shaped.pieces.iter_mut().enumerate() {
        for glyph in &mut piece.glyphs {
            glyph.x += pen;
            glyph.y += height;
            glyph.cluster = 0;
            pen += std::mem::take(&mut glyph.advance);
        }
        piece.is_upright = true;
        piece.squeeze = squeeze;
        piece.width = 0.0;
        if let Some(glyph) = piece.glyphs.last_mut().filter(|_| number == last) {
            glyph.advance = em;
            piece.width = em;
        }
    }
    shaped.width = em;
    shaped
}

/// Shapes a text as if a joiner were before it, after it or both, as `joins`
/// says, so that its letters take the forms they have beside letters of other
/// texts. `shape` shapes a text; the glyphs made for the joiners are dropped
/// and clusters count from the start of `text` again.
fn shape_joined(text: &str, joins: (bool, bool), shape: impl FnOnce(&str) -> Shaped) -> Shaped {
    const JOINER: char = '\u{200d}';
    let mut padded = String::with_capacity(text.len() + 2 * JOINER.len_utf8());
    if joins.0 {
        padded.push(JOINER);
    }
    let lead = padded.len() as u32;
    padded.push_str(text);
    let end = padded.len() as u32;
    if joins.1 {
        padded.push(JOINER);
    }
    let mut shaped = shape(&padded);
    for piece in &mut shaped.pieces {
        piece.glyphs.retain(|glyph| {
            glyph.advance != 0.0 || !(glyph.cluster < lead || glyph.cluster >= end)
        });
        for glyph in &mut piece.glyphs {
            glyph.cluster = glyph.cluster.saturating_sub(lead);
        }
    }
    shaped
}

/// Reports whether a space at the end of a line sticks out of it: the space
/// and the other separators of words that lines can end after.
fn is_hanging_space(c: char) -> bool {
    matches!(
        c,
        ' ' | '\u{1680}'
            | '\u{2000}'..='\u{2006}'
            | '\u{2007}'..='\u{200a}'
            | '\u{202f}'
            | '\u{205f}'
            | '\u{3000}'
    )
}

/// Reports whether lines can end after a preserved space when spaces take up
/// room: the tab and the separators that stick out, but not those that glue.
fn is_breaking_space(c: char) -> bool {
    c == '\t' || is_hanging_space(c) && !matches!(c, '\u{2007}' | '\u{202f}')
}

/// Reports whether a character is a space that an annotation may reach over
/// with all the room it takes: a tab or any space separator.
fn is_overhung_space(c: char) -> bool {
    matches!(
        c,
        '\t' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}'
    )
}

/// Returns the share of an em that is blank at the side of a character an
/// annotation reaches it from: the half of a full width bracket that has no
/// ink and a quarter of a middle dot. `is_before` tells that the character is
/// before the ruby.
fn blank_share(c: char, is_before: bool) -> f64 {
    match c {
        '・' | '：' | '；' => 0.25,
        '）' | '」' | '』' | '】' | '〗' | '〕' | '〉' | '》' | '〙' | '〛' | '〞' | '〟'
        | '］' | '｝' | '｠' | '、' | '。' | '，' | '．'
            if is_before =>
        {
            0.5
        }
        '（' | '「' | '『' | '【' | '〖' | '〔' | '〈' | '《' | '〘' | '〚' | '〝' | '［'
        | '｛' | '｟'
            if !is_before =>
        {
            0.5
        }
        _ => 0.0,
    }
}

/// Returns what `word-space-transform` puts where words may be parted
/// without a space, or nothing if it leaves them as they are.
fn word_space(style: &Style) -> Option<char> {
    let items = style.get(Property::WORD_SPACE_TRANSFORM).items();
    items
        .iter()
        .filter_map(Value::word)
        .find_map(|word| match word {
            Word::SPACE => Some(' '),
            Word::IDEOGRAPHIC_SPACE => Some('\u{3000}'),
            _ => None,
        })
}

/// Reads how spaces of a text are treated.
fn spaces_of(style: &Style) -> Spaces {
    let collapse = style.word(Property::WHITE_SPACE_COLLAPSE);
    Spaces {
        collapses: matches!(collapse, Word::COLLAPSE | Word::PRESERVE_BREAKS),
        keeps_breaks: !matches!(collapse, Word::COLLAPSE | Word::PRESERVE_SPACES),
        wraps: style.word(Property::TEXT_WRAP_MODE) != Word::NOWRAP,
    }
}

/// Turns the letters of a text as `text-transform` asks for.
struct Transform {
    /// Whether to large, small or, at the start of words, large letters.
    case: Word,
    /// Whether to letters as wide as ideographs.
    is_wide: bool,
    /// Whether small kana become usual ones.
    is_large_kana: bool,
    /// The language, if it is named by two letters.
    language: [u8; 2],
}

/// Small kana with the usual ones.
const KANA: [(char, char); 58] = [
    ('ぁ', 'あ'),
    ('ぃ', 'い'),
    ('ぅ', 'う'),
    ('ぇ', 'え'),
    ('ぉ', 'お'),
    ('ゕ', 'か'),
    ('ゖ', 'け'),
    ('っ', 'つ'),
    ('ゃ', 'や'),
    ('ゅ', 'ゆ'),
    ('ょ', 'よ'),
    ('ゎ', 'わ'),
    ('ァ', 'ア'),
    ('ィ', 'イ'),
    ('ゥ', 'ウ'),
    ('ェ', 'エ'),
    ('ォ', 'オ'),
    ('ヵ', 'カ'),
    ('ヶ', 'ケ'),
    ('ッ', 'ツ'),
    ('ャ', 'ヤ'),
    ('ュ', 'ユ'),
    ('ョ', 'ヨ'),
    ('ヮ', 'ワ'),
    ('ㇰ', 'ク'),
    ('ㇱ', 'シ'),
    ('ㇲ', 'ス'),
    ('ㇳ', 'ト'),
    ('ㇴ', 'ヌ'),
    ('ㇵ', 'ハ'),
    ('ㇶ', 'ヒ'),
    ('ㇷ', 'フ'),
    ('ㇸ', 'ヘ'),
    ('ㇹ', 'ホ'),
    ('ㇺ', 'ム'),
    ('ㇻ', 'ラ'),
    ('ㇼ', 'リ'),
    ('ㇽ', 'ル'),
    ('ㇾ', 'レ'),
    ('ㇿ', 'ロ'),
    ('ｧ', 'ｱ'),
    ('ｨ', 'ｲ'),
    ('ｩ', 'ｳ'),
    ('ｪ', 'ｴ'),
    ('ｫ', 'ｵ'),
    ('ｬ', 'ﾔ'),
    ('ｭ', 'ﾕ'),
    ('ｮ', 'ﾖ'),
    ('ｯ', 'ﾂ'),
    ('\u{1b132}', 'こ'),
    ('\u{1b150}', 'ゐ'),
    ('\u{1b151}', 'ゑ'),
    ('\u{1b152}', 'を'),
    ('\u{1b155}', 'コ'),
    ('\u{1b164}', 'ヰ'),
    ('\u{1b165}', 'ヱ'),
    ('\u{1b166}', 'ヲ'),
    ('\u{1b167}', 'ン'),
];

/// Writes a Greek letter as a large one, which has no accent. A diaeresis
/// shows that an `ι` or `υ` after an accented vowel does not join it.
fn greek_capital(c: char, before: Option<char>, out: &mut String) {
    let after_accent = matches!(before, Some('ά' | 'έ' | 'ό' | 'ύ' | 'Ά' | 'Έ' | 'Ό' | 'Ύ'));
    match c {
        'ά' | 'Ά' => out.push('Α'),
        'έ' | 'Έ' => out.push('Ε'),
        'ή' | 'Ή' => out.push('Η'),
        'ί' | 'Ί' => out.push('Ι'),
        'ό' | 'Ό' => out.push('Ο'),
        'ύ' | 'Ύ' => out.push('Υ'),
        'ώ' | 'Ώ' => out.push('Ω'),
        'ΐ' => out.push('Ϊ'),
        'ΰ' => out.push('Ϋ'),
        'ι' if after_accent => out.push('Ϊ'),
        'υ' if after_accent => out.push('Ϋ'),
        '\u{301}' | '\u{300}' | '\u{342}' | '\u{313}' | '\u{314}' => {}
        _ => out.extend(c.to_uppercase()),
    }
}

impl Transform {
    /// Reports whether the text is in one of some languages.
    fn is_in(&self, languages: &[&str]) -> bool {
        languages
            .iter()
            .any(|language| language.as_bytes() == self.language)
    }

    /// Reads what a style asks for.
    fn of(style: &Style, language: &str) -> Option<Transform> {
        let value = style.get(Property::TEXT_TRANSFORM);
        if value.is(Word::NONE) {
            return None;
        }
        let words = value.items().iter().filter_map(Value::word);
        let mut made = Transform {
            case: Word::NONE,
            is_wide: false,
            is_large_kana: false,
            language: match language.as_bytes() {
                [first, second] | [first, second, b'-', ..] => [*first, *second],
                _ => [0; 2],
            },
        };
        for word in words {
            match word {
                Word::FULL_WIDTH => made.is_wide = true,
                Word::FULL_SIZE_KANA => made.is_large_kana = true,
                other => made.case = other,
            }
        }
        Some(made)
    }

    /// Writes a letter. `before` is what was remembered of the one before it in
    /// its word, and what to remember of this one is returned.
    fn write(&self, c: char, before: Option<char>, after: Option<char>, out: &mut String) -> char {
        let start = out.len();
        let mut remembered = c;
        match self.case {
            Word::UPPERCASE => match c {
                'i' if self.is_in(&["tr", "az"]) => out.push('İ'),
                '\u{307}' if self.is_in(&["lt"]) && matches!(before, Some('i' | 'j' | 'į')) => {}
                _ if self.is_in(&["el"]) => {
                    let is_word = |c: Option<char>| c.is_some_and(char::is_alphabetic);
                    if matches!(c, 'ή' | 'Ή') && !is_word(before) && !is_word(after) {
                        out.push('Ή');
                    } else {
                        greek_capital(c, before, out);
                    }
                }
                _ => out.extend(c.to_uppercase()),
            },
            Word::LOWERCASE => match c {
                'I' if self.is_in(&["tr", "az"]) => out.push('ı'),
                'İ' if self.is_in(&["tr", "az"]) => out.push('i'),
                'Ì' | 'Í' | 'Ĩ' if self.is_in(&["lt"]) => {
                    out.push_str("i\u{307}");
                    out.push(match c {
                        'Ì' => '\u{300}',
                        'Í' => '\u{301}',
                        _ => '\u{303}',
                    });
                }
                'I' | 'J' | 'Į'
                    if self.is_in(&["lt"]) && matches!(after, Some('\u{300}'..='\u{315}')) =>
                {
                    out.extend(c.to_lowercase());
                    out.push('\u{307}');
                }
                'Σ' => {
                    let is_letter = |c: Option<char>| c.is_some_and(char::is_alphabetic);
                    out.push(if is_letter(before) && !is_letter(after) {
                        'ς'
                    } else {
                        'σ'
                    });
                }
                _ => out.extend(c.to_lowercase()),
            },
            Word::CAPITALIZE => {
                let is_inside = before.is_some_and(|c| {
                    c.is_alphanumeric()
                        || matches!(c, '\'' | '’' | '·' | '\u{ad}' | 'Ĳ' | '_')
                        || unicode::category(c).is_mark()
                });
                if before == Some('Ĳ') && matches!(c, 'j' | 'J') {
                    out.push('J');
                } else if is_inside || unicode::category(c) == unicode::Category::OtherSymbol {
                    out.push(c);
                } else if c == 'i' && self.is_in(&["tr", "az"]) {
                    out.push('İ');
                } else {
                    if matches!(c, 'i' | 'I') && self.is_in(&["nl"]) {
                        remembered = 'Ĳ';
                    }
                    out.extend(title(c));
                }
            }
            _ => out.push(c),
        }
        if !self.is_wide && !self.is_large_kana {
            return remembered;
        }
        let made: String = out[start..]
            .chars()
            .map(|c| {
                let kana = KANA.iter().find(|(small, _)| *small == c);
                match (kana, c) {
                    (Some((_, usual)), _) if self.is_large_kana => *usual,
                    (_, '!'..='~') if self.is_wide => {
                        char::from_u32(c as u32 + 0xfee0).unwrap_or(c)
                    }
                    (_, ' ') if self.is_wide => '\u{3000}',
                    _ if self.is_wide => widen(c),
                    _ => c,
                }
            })
            .collect();
        out.replace_range(start.., &made);
        remembered
    }
}

/// Returns the wide form of a sign or of a half-width kana.
fn widen(c: char) -> char {
    const KANA_WIDE: &str = "。「」、・ヲァィゥェォャュョッーアイウエオカキクケコサシスセソ\
        タチツテトナニヌネノハヒフヘホマミムメモヤユヨラリルレロワン゛゜";
    let made = match c {
        '\u{2985}' => Some('\u{ff5f}'),
        '\u{2986}' => Some('\u{ff60}'),
        '¢' => Some('￠'),
        '£' => Some('￡'),
        '¬' => Some('￢'),
        '¯' => Some('￣'),
        '¦' => Some('￤'),
        '¥' => Some('￥'),
        '₩' => Some('￦'),
        '\u{ff61}'..='\u{ff9f}' => KANA_WIDE.chars().nth(c as usize - 0xff61),
        _ => None,
    };
    made.unwrap_or(c)
}

/// Returns the italic letter that stands for one alone in a formula.
fn math_italic(c: char) -> char {
    let code = u32::from(c);
    let made = match c {
        'h' => 0x210e,
        'A'..='Z' => 0x1d434 + code - 0x41,
        'a'..='z' => 0x1d44e + code - 0x61,
        'ı' => 0x1d6a4,
        'ȷ' => 0x1d6a5,
        '\u{391}'..='\u{3a1}' | '\u{3a3}'..='\u{3a9}' => 0x1d6e2 + code - 0x391,
        'ϴ' => 0x1d6f3,
        '∇' => 0x1d6fb,
        'α'..='ω' => 0x1d6fc + code - 0x3b1,
        '∂' => 0x1d715,
        'ϵ' => 0x1d716,
        'ϑ' => 0x1d717,
        'ϰ' => 0x1d718,
        'ϕ' => 0x1d719,
        'ϱ' => 0x1d71a,
        'ϖ' => 0x1d71b,
        _ => code,
    };
    char::from_u32(made).unwrap_or(c)
}

/// Returns a text with the letters `text-transform` asks for.
pub fn transformed(style: &Style, language: &str, text: String) -> String {
    let Some(transform) = Transform::of(style, language) else {
        return text;
    };
    let mut out = String::with_capacity(text.len());
    let mut before = None;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let last = transform.write(c, before, chars.peek().copied(), &mut out);
        before = (!c.is_whitespace()).then_some(last);
    }
    out
}

/// Returns a letter as it is at the start of a title.
fn title(c: char) -> impl Iterator<Item = char> {
    let special = match c {
        'ǆ' | 'Ǆ' | 'ǅ' => Some('ǅ'),
        'ǉ' | 'Ǉ' | 'ǈ' => Some('ǈ'),
        'ǌ' | 'Ǌ' | 'ǋ' => Some('ǋ'),
        'ǳ' | 'Ǳ' | 'ǲ' => Some('ǲ'),
        'ა'..='ჿ' => Some(c),
        _ => None,
    };
    let mut upper = c.to_uppercase();
    let first = special.or_else(|| upper.next());
    let rest: String = if special.is_some() {
        String::new()
    } else {
        upper.flat_map(char::to_lowercase).collect()
    };
    let rest: Vec<char> = rest.chars().collect();
    first.into_iter().chain(rest)
}

/// Collects the text and items of a block.
struct Collector<'e, 'a> {
    /// The engine.
    engine: &'e Engine<'a>,
    /// What was collected.
    made: Paragraph,
    /// Whether the last character was a space that takes in others.
    after_space: bool,
    /// The last letter of the word that is open.
    last_letter: Option<char>,
    /// Whether some element changes the direction of text.
    has_marks: bool,
    /// The language of texts in the element that was asked about last.
    language: (Option<NodeRef>, Rc<str>),
    /// What texts are before they are turned into glyphs.
    empty: Rc<Run>,
}

impl Collector<'_, '_> {
    /// Adds an item for the text from a byte on.
    fn item(&mut self, kind: ItemKind, id: BoxId, start: usize) {
        self.made.items.push(Item {
            kind,
            id,
            start: start as u32,
            end: self.made.text.len() as u32,
            level: 0,
        });
    }

    /// Returns the language of a node.
    fn language(&mut self, node: Option<NodeRef>) -> Rc<str> {
        let parent = node.and_then(|node| match node.as_element() {
            Some(_) => Some(node),
            None => node.parent(),
        });
        if self.language.0 != parent || parent.is_none() {
            let found = parent.map(|parent| self.engine.language(parent));
            self.language = (parent, found.unwrap_or_default());
        }
        self.language.1.clone()
    }

    /// Adds the children of a box.
    fn children(&mut self, id: BoxId) {
        let engine = self.engine;
        for child in &engine.tree[id].children {
            self.child(*child);
        }
    }

    /// Adds a box between letters.
    fn atom(&mut self, id: BoxId, kind: ItemKind) {
        let start = self.made.text.len();
        self.made.text.push('\u{fffc}');
        self.after_space = false;
        self.last_letter = None;
        self.item(kind, id, start);
    }

    /// Adds a child.
    fn child(&mut self, id: BoxId) {
        let engine = self.engine;
        let own = &engine.tree[id];
        let start = self.made.text.len();
        if own.is(flag::OUT) {
            self.item(ItemKind::Out, id, start);
            return;
        }
        if own.is(flag::FLOATS) {
            self.item(ItemKind::Float, id, start);
            return;
        }
        match &own.kind {
            Kind::Text(source) => self.text(id, source),
            Kind::Break => {
                self.made.text.push('\n');
                self.item(ItemKind::Newline, id, start);
                self.after_space = true;
                self.last_letter = None;
            }
            Kind::WordBreak => {
                let space = word_space(&own.style);
                let is_dropped = space == Some(' ') && self.after_space;
                self.item(ItemKind::Open, id, start);
                match space {
                    Some(mark) if !is_dropped => {
                        self.made.text.push(mark);
                        self.text_item(id, start);
                    }
                    Some(_) => {}
                    None => self.made.text.push('\u{200b}'),
                }
                self.item(ItemKind::Close, id, self.made.text.len());
                let mark = space.unwrap_or('\u{200b}');
                if space.is_some() {
                    self.after_space = mark == ' ';
                    self.last_letter = None;
                }
            }
            Kind::Inline | Kind::Ruby | Kind::RubyText => {
                let marks = marks_of(&own.style, true);
                self.has_marks |= !marks.0.is_empty();
                self.made.text.push_str(marks.0);
                self.item(ItemKind::Open, id, start);
                self.children(id);
                let start = self.made.text.len();
                self.made.text.push_str(marks.1);
                self.item(ItemKind::Close, id, start);
            }
            _ if !own.is_inline_level() => {
                self.made.text.push('\n');
                self.item(ItemKind::Block, id, start);
                self.after_space = true;
                self.last_letter = None;
            }
            _ => self.atom(id, ItemKind::Atom),
        }
    }

    /// Notes where text comes from.
    fn origin(&mut self, node: Option<NodeRef>, start: usize, first: usize) {
        let Some(node) = node else { return };
        let end = self.made.text.len() as u32;
        let (start, first) = (start as u32, first as u32);
        if let Some(last) = self.made.origins.last_mut()
            && last.node == node
            && last.end == start
            && last.first + (last.end - last.start) == first
        {
            last.end = end;
            return;
        }
        self.made.origins.push(Origin {
            start,
            end,
            node,
            first,
        });
    }

    /// Adds a text.
    fn text(&mut self, id: BoxId, source: &Source) {
        let engine = self.engine;
        let own = &engine.tree[id];
        let style = engine.style(id).clone();
        let node = match source {
            Source::Node(node) | Source::Part(node, ..) => Some(*node),
            Source::Own(_) => None,
        };
        let spaces = spaces_of(&style);
        let transform = if style.get(Property::TEXT_TRANSFORM).is(Word::NONE) {
            None
        } else {
            let language = self.language(node.or(own.node));
            Transform::of(&style, &language)
        };
        source.read(|text, first| {
            self.read_text(id, text, first, node, spaces, transform.as_ref());
        });
    }

    /// Adds the characters of a text.
    fn read_text(
        &mut self,
        id: BoxId,
        text: &str,
        first: usize,
        node: Option<NodeRef>,
        spaces: Spaces,
        transform: Option<&Transform>,
    ) {
        let mut start = self.made.text.len();
        let bytes = text.as_bytes();
        let expanded = word_space(self.engine.style(id));
        let is_plain = transform.is_none() && expanded.is_none();
        let mut next = 0;
        loop {
            if is_plain {
                next += self.copy_plain(text, next, first, node, spaces.collapses);
            }
            let at = next;
            let Some(c) = text[at..].chars().next() else {
                break;
            };
            next += c.len_utf8();
            let c = match expanded {
                Some(space) if c == '\u{200b}' => space,
                _ => c,
            };
            let from = self.made.text.len();
            match c {
                '\n' | ' ' | '\t' | '\r' | '\x0c' if spaces.collapses => {
                    let mut end = at + 1;
                    let mut has_break = matches!(c, '\n');
                    while let Some(byte) = bytes.get(end)
                        && matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0c)
                    {
                        has_break |= *byte == b'\n';
                        end += 1;
                    }
                    next = next.max(end);
                    if has_break && spaces.keeps_breaks {
                        let run = &text[at..end];
                        for (own, c) in run.char_indices() {
                            if c == '\n' {
                                start = self.newline(id, start, node, first + at + own);
                            }
                        }
                        continue;
                    }
                    if self.after_space {
                        continue;
                    }
                    if has_break && self.joins_lines(&text[end..]) {
                        continue;
                    }
                    let is_wide = transform.is_some_and(|transform| transform.is_wide);
                    self.made.text.push(if is_wide { '\u{3000}' } else { ' ' });
                    self.origin(node, from, first + at);
                    self.after_space = true;
                    self.last_letter = None;
                }
                '\n' if spaces.keeps_breaks => {
                    start = self.newline(id, start, node, first + at);
                }
                '\r' if spaces.keeps_breaks => {}
                '\t' if !spaces.collapses && spaces.keeps_breaks => {
                    if from > start {
                        self.text_item(id, start);
                    }
                    self.made.text.push('\t');
                    self.origin(node, from, first + at);
                    self.item(ItemKind::Tab, id, from);
                    start = self.made.text.len();
                    self.after_space = false;
                    self.last_letter = None;
                }
                '\n' | '\t' | '\r' | '\x0c' => {
                    self.made.text.push(' ');
                    self.origin(node, from, first + at);
                    self.after_space = false;
                    self.last_letter = None;
                }
                _ => {
                    match transform {
                        Some(transform) if transform.case == Word::MATH_AUTO => {
                            let is_alone = text.len() == c.len_utf8();
                            self.made
                                .text
                                .push(if is_alone { math_italic(c) } else { c });
                        }
                        Some(transform) => {
                            let after = text[next..].chars().next();
                            let before = self.last_letter;
                            let last = transform.write(c, before, after, &mut self.made.text);
                            self.origin(node, from, first + at);
                            self.after_space = false;
                            self.last_letter = (c != ' ').then_some(last);
                            continue;
                        }
                        None => self.made.text.push(c),
                    }
                    self.origin(node, from, first + at);
                    self.after_space = false;
                    self.last_letter = (c != ' ').then_some(c);
                }
            }
        }
        if self.made.text.len() > start {
            self.text_item(id, start);
        }
    }

    /// Adds the characters of a text from byte `from` on that stay as they are:
    /// letters and, if spaces collapse, single spaces between them. Returns how
    /// many bytes those are.
    fn copy_plain(
        &mut self,
        text: &str,
        from: usize,
        first: usize,
        node: Option<NodeRef>,
        collapses: bool,
    ) -> usize {
        let bytes = &text.as_bytes()[from..];
        let is_blank = |byte: u8| matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0c);
        let mut count = 0;
        while let Some(byte) = bytes.get(count) {
            if *byte > b' ' {
                count += 1;
                continue;
            }
            let is_kept = match byte {
                b' ' if collapses => {
                    (count > 0 || !self.after_space)
                        && bytes.get(count + 1).is_some_and(|next| !is_blank(*next))
                }
                b' ' => true,
                byte => !is_blank(*byte),
            };
            if !is_kept {
                break;
            }
            count += 1;
        }
        if count == 0 {
            return 0;
        }
        let copied = &text[from..from + count];
        let start = self.made.text.len();
        self.made.text.push_str(copied);
        self.origin(node, start, first + from);
        self.after_space = false;
        self.last_letter = copied.chars().next_back().filter(|c| *c != ' ');
        count
    }

    /// Adds the end of a line in a text. Returns where the next text starts.
    fn newline(&mut self, id: BoxId, start: usize, node: Option<NodeRef>, first: usize) -> usize {
        if self.made.text.len() > start {
            self.text_item(id, start);
        }
        let at = self.made.text.len();
        self.made.text.push('\n');
        self.origin(node, at, first);
        self.item(ItemKind::Newline, id, at);
        self.after_space = true;
        self.last_letter = None;
        self.made.text.len()
    }

    /// Reports whether the end of a line between two texts is no space, as in
    /// languages without spaces between words.
    fn joins_lines(&self, after: &str) -> bool {
        let before = self.made.text.chars().next_back();
        let (Some(before), Some(after)) = (before, after.chars().next()) else {
            return false;
        };
        if before == '\u{200b}' || after == '\u{200b}' {
            return true;
        }
        let is_wide = |c: char| {
            c >= '\u{2e80}' && unicode::is_east_asian(c) && unicode::script(c).code() != "Hang"
        };
        is_wide(before) && is_wide(after)
    }

    /// Adds an item for letters, which are turned into glyphs later.
    fn text_item(&mut self, id: BoxId, start: usize) {
        self.item(ItemKind::Text(self.empty.clone()), id, start);
    }
}

/// Returns the marks around the text of an element whose direction is another.
fn marks_of(style: &Style, is_inline: bool) -> (&'static str, &'static str) {
    let is_reversed = style.word(Property::DIRECTION) == Word::RTL;
    match (style.word(Property::UNICODE_BIDI), is_reversed) {
        (Word::EMBED, false) if is_inline => ("\u{202a}", "\u{202c}"),
        (Word::EMBED, true) if is_inline => ("\u{202b}", "\u{202c}"),
        (Word::ISOLATE, false) if is_inline => ("\u{2066}", "\u{2069}"),
        (Word::ISOLATE, true) if is_inline => ("\u{2067}", "\u{2069}"),
        (Word::BIDI_OVERRIDE, false) => ("\u{202d}", "\u{202c}"),
        (Word::BIDI_OVERRIDE, true) => ("\u{202e}", "\u{202c}"),
        (Word::ISOLATE_OVERRIDE, false) if is_inline => ("\u{2068}\u{202d}", "\u{202c}\u{2069}"),
        (Word::ISOLATE_OVERRIDE, true) if is_inline => ("\u{2068}\u{202e}", "\u{202c}\u{2069}"),
        (Word::ISOLATE_OVERRIDE, false) => ("\u{202d}", "\u{202c}"),
        (Word::ISOLATE_OVERRIDE, true) => ("\u{202e}", "\u{202c}"),
        (Word::PLAINTEXT, _) if is_inline => ("\u{2068}", "\u{2069}"),
        _ => ("", ""),
    }
}

/// Returns where lines of a text can end. `is_cjk` is what `is_cjk` says of its
/// language.
fn rules_of(style: &Style, is_cjk: bool) -> LineRules {
    let word_break = style.word(Property::WORD_BREAK);
    LineRules {
        strictness: match style.word(Property::LINE_BREAK) {
            Word::LOOSE => Strictness::Loose,
            Word::STRICT => Strictness::Strict,
            Word::ANYWHERE => Strictness::Anywhere,
            _ => Strictness::Normal,
        },
        word_break: match word_break {
            Word::BREAK_ALL => WordBreak::BreakAll,
            Word::KEEP_ALL => WordBreak::KeepAll,
            _ => WordBreak::Normal,
        },
        is_cjk,
    }
}

/// Reports whether a language is Chinese, Japanese or Korean.
fn is_cjk(language: &str) -> bool {
    matches!(language.split('-').next(), Some("zh" | "ja" | "ko"))
}

/// How words may be broken that do not fit into a line.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Cuts {
    /// Not at all.
    Never,
    /// If nothing else helps, but the block is as wide as they are.
    Late,
    /// If nothing else helps.
    Anywhere,
}

/// Reads how words may be broken that do not fit.
fn cuts_of(style: &Style) -> Cuts {
    if style.word(Property::WORD_BREAK) == Word::BREAK_WORD {
        return Cuts::Anywhere;
    }
    match style.word(Property::OVERFLOW_WRAP) {
        Word::ANYWHERE => Cuts::Anywhere,
        Word::BREAK_WORD => Cuts::Late,
        _ => Cuts::Never,
    }
}

/// Where the next line starts.
#[derive(Clone, Debug, Default)]
pub struct Cursor {
    /// The item.
    item: usize,
    /// The byte in it.
    at: u32,
    /// The elements that are open.
    open: Rc<Vec<BoxId>>,
}

/// A part of a line.
#[derive(Clone, Debug)]
pub struct LineItem {
    /// The number of the item.
    pub item: usize,
    /// The first byte.
    pub start: u32,
    /// The byte after the last one.
    pub end: u32,
    /// How wide it is, with margins.
    pub width: Len,
    /// The box, if it is one.
    pub fragment: Option<Rc<Fragment>>,
    /// Its margins, or the edges of an element with borders and paddings.
    pub margins: Edges,
    /// Whether a mark for a word that goes on follows.
    pub has_hyphen: bool,
}

/// A line that was found.
#[derive(Debug, Default)]
pub struct Line {
    /// What is in it.
    pub items: Vec<LineItem>,
    /// How wide that is, without spaces at the end.
    pub width: Len,
    /// Spaces at the end that stick out.
    pub hanging: Len,
    /// Whether something ends it, rather than the next line being needed.
    pub is_last: bool,
    /// Whether nothing is in it that has a height.
    pub is_empty: bool,
    /// The elements that were open before it.
    pub open: Rc<Vec<BoxId>>,
    /// Whether it does not fit although it is as short as it can be.
    pub is_too_long: bool,
    /// The ellipsis at its end.
    pub ellipsis: Option<Ellipsis>,
    /// Whether only the ellipsis is left of what was in it.
    pub is_bare: bool,
}

impl Line {
    /// Puts an ellipsis at the end. If nothing that is seen is before it, the
    /// line has nothing else in it.
    fn end_with(&mut self, ellipsis: Ellipsis, paragraph: &Paragraph, indent: Len) {
        let is_seen = |part: &LineItem| match paragraph.items[part.item].kind {
            ItemKind::Text(_) => part.end > part.start,
            ItemKind::Tab | ItemKind::Atom => true,
            _ => false,
        };
        if !self.items.iter().any(is_seen) {
            let is_out = |part: &LineItem| matches!(paragraph.items[part.item].kind, ItemKind::Out);
            self.items.retain(is_out);
            self.open = Rc::default();
            self.width = indent;
            self.hanging = Len::ZERO;
            self.is_bare = true;
        }
        self.is_empty = false;
        self.width += ellipsis.width;
        self.ellipsis = Some(ellipsis);
    }
}

/// What a line was like where it could have ended.
struct Candidate {
    /// The number of parts.
    count: usize,
    /// The last part, as it was then.
    last: Option<LineItem>,
    /// Where the next line would start.
    cursor: Cursor,
    /// How wide it was.
    width: Len,
}

/// What a line is given while it is filled.
pub struct Limits<'f> {
    /// How wide it may be.
    pub width: Len,
    /// The content box of the block.
    pub room: Room,
    /// Places a box that floats, if there is room next to a line of some width.
    /// Returns how wide the line may be then.
    pub float: &'f mut dyn FnMut(BoxId, Len, bool) -> Option<Len>,
    /// Whether an ellipsis follows, so that what does not fit goes, even if a
    /// line cannot end there.
    pub is_cut: bool,
}

impl Engine<'_> {
    /// Collects the text of a block and turns it into glyphs.
    pub fn prepare(&self, id: BoxId) -> Paragraph {
        let style = self.style(id).clone();
        let mut collector = Collector {
            engine: self,
            made: Paragraph::default(),
            after_space: true,
            last_letter: None,
            has_marks: false,
            language: (None, "".into()),
            empty: Rc::new(Run {
                shaped: Shaped::default(),
                stops: Vec::new(),
                others: None,
                is_growing: true,
            }),
        };
        let bidi_mode = style.word(Property::UNICODE_BIDI);
        let around = marks_of(&style, false);
        collector.has_marks |= !around.0.is_empty();
        collector.children(id);
        let has_marks = collector.has_marks;
        let mut languages = collector.language.clone();
        let mut made = collector.made;
        made.is_plain = bidi_mode == Word::PLAINTEXT;
        made.is_first = self.is_first.get();
        let is_reversed = style.word(Property::DIRECTION) == Word::RTL;
        made.has_bidi =
            has_marks || is_reversed || made.is_plain || bidi::needs_reordering(&made.text);
        if made.has_bidi {
            self.split_levels(&mut made, is_reversed, around.0);
        }
        made.is_ascii = made.text.is_ascii();
        made.has_hyphens = !made.is_ascii && made.text.contains('\u{ad}');
        let may_space = !made.is_ascii && made.text.chars().any(|c| c >= autospace::FIRST);
        let home = self.tree[id].node;
        let home = (home, self.find_breaks(id, &mut made));
        let axes = self.axes(id);
        let count = if axes.is_vertical {
            made.items.len()
        } else {
            0
        };
        let unspaced: Vec<usize> = (0..count)
            .filter(|at| {
                let style = self.style(made.items[*at].id);
                matches!(made.items[*at].kind, ItemKind::Text(_))
                    && (direction_of(style, axes, 0) == Direction::DownUpright
                        || style.word(Property::TEXT_COMBINE_UPRIGHT) != Word::NONE)
            })
            .collect();
        let is_unspaced = |id: BoxId| {
            let style = self.style(id);
            style.get(Property::LETTER_SPACING).word().is_some()
        };
        let mut has_spacing = false;
        for at in 0..made.items.len() {
            let item = &made.items[at];
            if !matches!(item.kind, ItemKind::Text(_)) {
                continue;
            }
            let style = self.style(item.id);
            let node = self.tree[item.id].node;
            let parent = node.and_then(|node| node.parent()).or(node);
            if languages.0 != parent || parent.is_none() {
                let found = if parent.is_some() && parent == home.0 {
                    Some(home.1.clone())
                } else {
                    parent.map(|parent| self.language(parent))
                };
                languages = (parent, found.unwrap_or_default());
            }
            let text = &made.text[item.start as usize..item.end as usize];
            let direction = direction_of(style, axes, item.level);
            let set = self.book.set(style);
            let spacing = spacing_of(style, &set);
            let mut places = Vec::new();
            if may_space
                && style.word(Property::TEXT_AUTOSPACE) == Word::NORMAL
                && unspaced.binary_search(&at).is_err()
            {
                let (start, end) = (item.start as usize, item.end as usize);
                places = autospace::places(&made.text, start, end, |at| {
                    unspaced.iter().any(|other| {
                        let other = &made.items[*other];
                        (other.start as usize..other.end as usize).contains(&at)
                    })
                });
            }
            let joins = self.joins_across(&made, at);
            let shape = || set.shape(text, &languages.1, direction, spacing);
            let is_combined = style.word(Property::TEXT_COMBINE_UPRIGHT) == Word::ALL
                && matches!(
                    style.word(Property::WRITING_MODE),
                    Word::VERTICAL_RL | Word::VERTICAL_LR
                )
                && !text.trim().is_empty();
            let run = if is_combined {
                let em = style.font_size() as f32;
                let shaped = combine(text, em, item.level % 2 == 1, |part, direction| {
                    set.shape(part, &languages.1, direction, Spacing::default())
                });
                Rc::new(Run::new(shaped, &set.first()))
            } else if places.is_empty() && joins == (false, false) {
                let wanted = Wanted {
                    text,
                    set: &set,
                    language: &languages.1,
                    direction,
                    spacing,
                };
                let make = || Run::new(shape(), &set.first());
                self.book.runs.find(wanted, make)
            } else {
                let mut shaped = if joins == (false, false) {
                    shape()
                } else {
                    shape_joined(text, joins, |padded| {
                        set.shape(padded, &languages.1, direction, spacing)
                    })
                };
                let amount = style.font_size() as f32 / 8.0;
                autospace::apply(&mut shaped, &places, amount, direction == Direction::Left);
                Rc::new(Run::new(shaped, &set.first()))
            };
            has_spacing |= !is_unspaced(item.id) || !is_unspaced(self.tree[item.id].parent);
            made.items[at].kind = ItemKind::Text(run);
        }
        if has_spacing {
            for at in 0..made.items.len() {
                if matches!(made.items[at].kind, ItemKind::Text(_)) {
                    self.space_between(&mut made, at);
                }
            }
        }
        self.kern_across(&mut made);
        made
    }

    /// Reports whether the first and the last letter of the text of an item
    /// join those of the texts around it, as letters of cursive scripts do
    /// across elements that have no margins, borders or padding.
    fn joins_across(&self, made: &Paragraph, at: usize) -> (bool, bool) {
        let text_of = |item: &Item| &made.text[item.start as usize..item.end as usize];
        let own = text_of(&made.items[at]);
        let is_plain = |byte: Option<&u8>| byte.is_none_or(u8::is_ascii);
        if is_plain(own.as_bytes().first()) && is_plain(own.as_bytes().last()) {
            return (false, false);
        }
        let breaks = |item: &Item| match item.kind {
            ItemKind::Text(_) => false,
            ItemKind::Open | ItemKind::Close => {
                let style = self.style(item.id);
                let isolates = matches!(
                    style.word(Property::UNICODE_BIDI),
                    Word::ISOLATE | Word::ISOLATE_OVERRIDE | Word::PLAINTEXT
                );
                let edges = self.inline_edges(item.id, self.axes(item.id), None);
                let is_left =
                    matches!(item.kind, ItemKind::Open) != (made.items[at].level % 2 == 1);
                let side = if is_left { edges.left } else { edges.right };
                isolates || side != Len::ZERO
            }
            _ => true,
        };
        let is_solid = |c: &char| joining_type(*c) != JoiningType::Transparent || *c >= '\u{2000}';
        let joins_next = |c: Option<char>| {
            c.is_some_and(|c| {
                matches!(
                    joining_type(c),
                    JoiningType::Dual | JoiningType::Left | JoiningType::JoinCausing
                )
            })
        };
        let joins_last = |c: Option<char>| {
            c.is_some_and(|c| {
                matches!(
                    joining_type(c),
                    JoiningType::Dual | JoiningType::Right | JoiningType::JoinCausing
                )
            })
        };
        let before = made.items[..at]
            .iter()
            .rev()
            .take_while(|item| !breaks(item))
            .filter(|item| matches!(item.kind, ItemKind::Text(_)))
            .find_map(|item| text_of(item).chars().rev().find(is_solid));
        let after = made.items[at + 1..]
            .iter()
            .take_while(|item| !breaks(item))
            .filter(|item| matches!(item.kind, ItemKind::Text(_)))
            .find_map(|item| text_of(item).chars().find(is_solid));
        (
            joins_next(before) && joins_last(own.chars().find(is_solid)),
            joins_next(own.chars().rev().find(is_solid)) && joins_last(after),
        )
    }

    /// Moves letters of neighbouring texts as close as the font wants them.
    /// Texts of different elements are shaped one by one, so the kerning
    /// between the last letter of one and the first of the next is added here,
    /// unless an element with margins, borders or padding starts or ends
    /// between them.
    fn kern_across(&self, made: &mut Paragraph) {
        let mut before: Option<usize> = None;
        for at in 0..made.items.len() {
            let item = &made.items[at];
            match item.kind {
                ItemKind::Text(_) => {
                    if let Some(first) = before.replace(at) {
                        self.trim_pair(made, first, at);
                        self.kern_pair(made, first, at);
                    }
                }
                ItemKind::Open | ItemKind::Close => {}
                _ => before = None,
            }
        }
    }

    /// Reports whether the element an item starts or ends has margins, borders or
    /// padding along lines.
    fn has_edges(&self, item: &Item) -> bool {
        let style = self.style(item.id);
        let sides = [Property::MARGIN_LEFT, Property::MARGIN_RIGHT];
        sides.iter().any(|side| style.px(*side) != 0.0)
            || self.frame(item.id, None).inline() != Len::ZERO
    }

    /// Trims a pair of fullwidth punctuation marks of which the first ends the
    /// text of one item and the second starts that of another.
    fn trim_pair(&self, made: &mut Paragraph, first: usize, second: usize) {
        let (one, two) = (&made.items[first], &made.items[second]);
        let bytes = made.text.as_bytes();
        let is_plain = |at: u32| bytes.get(at as usize).is_none_or(u8::is_ascii);
        if made.is_ascii || one.end != two.start || is_plain(two.start) {
            return;
        }
        let (ItemKind::Text(run), ItemKind::Text(next)) = (&one.kind, &two.kind) else {
            return;
        };
        if one.level % 2 != 0 || two.level % 2 != 0 {
            return;
        }
        let text = &made.text[one.start as usize..one.end as usize];
        let Some((tail_at, tail)) = text.char_indices().next_back() else {
            return;
        };
        let lead = made.text[two.start as usize..two.end as usize]
            .chars()
            .next();
        let Some(lead) = lead.filter(|lead| !lead.is_ascii() && !tail.is_ascii()) else {
            return;
        };
        let trims = |id: BoxId| self.style(id).word(Property::TEXT_SPACING_TRIM) != Word::SPACE_ALL;
        let mut between = made.items[first + 1..second].iter();
        if !trims(one.id) || !trims(two.id) || between.any(|item| self.has_edges(item)) {
            return;
        }
        let language = self.language_of(two.id);
        let found = crate::punctuation::trim_across(
            (&run.shaped, tail, tail_at),
            (&next.shaped, lead, 0),
            &language,
        );
        if let Some((is_first, shaped)) = found {
            let at = if is_first { first } else { second };
            let set = self.book.set(self.style(made.items[at].id));
            made.items[at].kind = ItemKind::Text(Rc::new(Run::new(shaped, &set.first())));
        }
    }

    /// Returns the language of the text of a box.
    fn language_of(&self, id: BoxId) -> Rc<str> {
        let node = self.tree[id].node;
        let parent = node.and_then(|node| node.parent()).or(node);
        parent.map_or_else(Default::default, |parent| self.language(parent))
    }

    /// Adds the kerning between the texts of two items to the last glyph of the
    /// first one, if they touch, run to the right and have the same font.
    fn kern_pair(&self, made: &mut Paragraph, first: usize, second: usize) {
        let (one, two) = (&made.items[first], &made.items[second]);
        let (ItemKind::Text(run), ItemKind::Text(next)) = (&one.kind, &two.kind) else {
            return;
        };
        let (Some(last), Some(head)) = (run.shaped.pieces.last(), next.shaped.pieces.first())
        else {
            return;
        };
        let is_same_font = Rc::ptr_eq(&last.used, &head.used) && last.size == head.size;
        if one.end != two.start || one.level % 2 != 0 || two.level % 2 != 0 || !is_same_font {
            return;
        }
        let tail = made.text[one.start as usize..one.end as usize]
            .chars()
            .next_back();
        let lead = made.text[two.start as usize..two.end as usize]
            .chars()
            .next();
        let (Some(tail), Some(lead)) = (tail, lead) else {
            return;
        };
        if lead == ' ' {
            let rest = made.text[two.start as usize..].trim_start_matches(' ');
            if rest.is_empty() || rest.starts_with('\n') {
                return;
            }
        }
        let style = self.style(one.id);
        if direction_of(style, self.axes(one.id), one.level) != Direction::Right {
            return;
        }
        let set = self.book.set(style);
        if spacing_of(style, &set).letter != 0.0 {
            return;
        }
        let kern = set.kern((tail, lead));
        let mut between = made.items[first + 1..second].iter();
        if kern == 0.0 || between.any(|item| self.has_edges(item)) {
            return;
        }
        let mut shaped = run.shaped.clone();
        shaped.width += kern;
        if let Some(piece) = shaped.pieces.last_mut() {
            piece.width += kern;
            if let Some(glyph) = piece.glyphs.last_mut() {
                glyph.advance += kern;
            }
        }
        made.items[first].kind = ItemKind::Text(Rc::new(Run::new(shaped, &set.first())));
    }

    /// Returns the space that is taken off the last letter of a line: that
    /// after each letter, except in the base and note of ruby, which are no
    /// lines of their own.
    fn trailing_spacing(&self, id: BoxId) -> Len {
        let spacing = self.letter_spacing(id);
        if spacing == Len::ZERO {
            return spacing;
        }
        let mut block = id;
        while !matches!(self.tree[block].kind, Kind::Block) && self.tree[block].parent != block {
            block = self.tree[block].parent;
        }
        let parent = self.tree[block].parent;
        let is_note = [block, parent]
            .iter()
            .any(|own| self.tree[*own].is(flag::RUBY_COLUMN));
        if is_note { Len::ZERO } else { spacing }
    }

    /// Returns the space after each letter of the text of a box.
    fn letter_spacing(&self, id: BoxId) -> Len {
        let style = self.style(id);
        if style.get(Property::LETTER_SPACING).word().is_some() {
            return Len::ZERO;
        }
        let set = self.book.set(style);
        Len::px(spacing_of(style, &set).letter.into())
    }

    /// Sets the space after the last letter of a text that another one
    /// follows to that of the innermost box that holds both.
    fn space_between(&self, made: &mut Paragraph, at: usize) {
        let item = &made.items[at];
        let next = made.items[at + 1..].iter().find(|next| {
            !matches!(
                next.kind,
                ItemKind::Open | ItemKind::Close | ItemKind::Out | ItemKind::Float
            )
        });
        let Some(next) = next else {
            return;
        };
        if !matches!(next.kind, ItemKind::Text(_)) || item.level % 2 == 1 || next.level % 2 == 1 {
            return;
        }
        let holds = |outer: BoxId, mut inner: BoxId| {
            while inner != outer && self.tree[inner].parent != inner {
                let parent = self.tree[inner].parent;
                if matches!(self.tree[inner].kind, Kind::Block) {
                    return false;
                }
                inner = parent;
            }
            inner == outer
        };
        let is_unspaced = |id: BoxId| {
            let style = self.style(id);
            style.get(Property::LETTER_SPACING).word().is_some()
        };
        if is_unspaced(item.id) && is_unspaced(next.id) && is_unspaced(self.tree[item.id].parent) {
            return;
        }
        let mut common = self.tree[item.id].parent;
        while !holds(common, next.id) && self.tree[common].parent != common {
            common = self.tree[common].parent;
        }
        let between = self.letter_spacing(common) - self.letter_spacing(item.id);
        if between == Len::ZERO {
            return;
        }
        if let ItemKind::Text(run) = &made.items[at].kind {
            let mut shaped = run.shaped.clone();
            let glyphs = shaped
                .pieces
                .iter()
                .enumerate()
                .flat_map(|(number, piece)| {
                    let each = piece.glyphs.iter().enumerate();
                    each.map(move |(at, glyph)| (glyph.cluster, number, at))
                });
            if let Some((_, number, glyph)) = glyphs.max() {
                let piece = &mut shaped.pieces[number];
                piece.glyphs[glyph].advance += between.to_f32();
                piece.width += between.to_f32();
                shaped.width += between.to_f32();
            }
            let first = self.book.set(self.style(item.id)).first().clone();
            made.items[at].kind = ItemKind::Text(Rc::new(Run::new(shaped, &first)));
        }
    }

    /// Gets the text of an ellipsis of a block ready.
    pub fn prepare_ellipsis(&self, id: BoxId, text: String, is_reversed: bool) -> Paragraph {
        let mut made = Paragraph {
            has_bidi: is_reversed || bidi::needs_reordering(&text),
            text,
            ..Paragraph::default()
        };
        let style = self.style(id);
        let set = self.book.set(style);
        let spacing = spacing_of(style, &set);
        let empty = Rc::new(Run::new(
            set.shape("", "", Direction::Right, spacing),
            &set.first(),
        ));
        made.items.push(Item {
            kind: ItemKind::Text(empty),
            id,
            start: 0,
            end: made.text.len() as u32,
            level: 0,
        });
        if made.has_bidi {
            self.split_levels(&mut made, is_reversed, "");
        }
        let node = self.tree[id].node;
        let language = node.map(css::language).unwrap_or_default();
        for item in &mut made.items {
            let text = &made.text[item.start as usize..item.end as usize];
            let direction = direction_of(style, self.axes(id), item.level);
            let shaped = set.shape(text, &language, direction, spacing);
            item.kind = ItemKind::Text(Rc::new(Run::new(shaped, &set.first())));
        }
        made
    }

    /// Returns the lines of a block with the styles of its first line, if that
    /// has some.
    fn first_paragraph(&self, id: BoxId, usual: &Paragraph) -> Option<Rc<Paragraph>> {
        self.tree[id].first_line.as_ref()?;
        self.is_first.set(true);
        let made = self.prepare(id);
        self.is_first.set(false);
        let is_alike = made.text.len() == usual.text.len() && made.items.len() == usual.items.len();
        is_alike.then(|| Rc::new(made))
    }

    /// Finds the levels of directions and splits items where they change.
    fn split_levels(&self, made: &mut Paragraph, is_reversed: bool, mark: &str) {
        let mut levels: Vec<(u32, u8)> = Vec::new();
        let mut start = 0;
        for part in made.text.split_inclusive('\n') {
            let base = if made.is_plain {
                bidi::first_direction(part).unwrap_or(0)
            } else {
                u8::from(is_reversed)
            };
            let mut all = bidi::classify(mark);
            let skipped = all.len();
            all.extend(bidi::classify(part));
            let found = bidi::levels(&all, base);
            for ((at, _), level) in part.char_indices().zip(&found[skipped..]) {
                let at = (start + at) as u32;
                if levels.last().is_none_or(|(_, last)| last != level) {
                    levels.push((at, *level));
                }
            }
            start += part.len();
        }
        let level_at = |at: u32| {
            let place = levels.partition_point(|(start, _)| *start <= at);
            place.checked_sub(1).map_or(0, |place| levels[place].1)
        };
        let items = std::mem::take(&mut made.items);
        for mut item in items {
            item.level = level_at(item.start);
            if !matches!(item.kind, ItemKind::Text(_)) {
                made.items.push(item);
                continue;
            }
            let first = levels.partition_point(|(start, _)| *start <= item.start);
            for (at, level) in &levels[first..] {
                if *at >= item.end {
                    break;
                }
                let mut before = item.clone();
                before.end = *at;
                made.items.push(before);
                item.start = *at;
                item.level = *level;
            }
            made.items.push(item);
        }
    }

    /// Finds where lines can end. Returns the language of the block.
    fn find_breaks(&self, id: BoxId, made: &mut Paragraph) -> Rc<str> {
        let length = made.text.len();
        let mut breaks = vec![false; length + 1];
        let language = self.tree[id].node.map(|node| self.language(node));
        let language = language.unwrap_or_default();
        let is_cjk = is_cjk(&language);
        let usual = rules_of(self.style(id), is_cjk);
        unicode::line_breaks(&made.text, usual, |at, _| breaks[at] = true);
        let mut others: Vec<(LineRules, Vec<bool>)> = Vec::new();
        let mut last_rules: Option<(u32, LineRules)> = None;
        let mut has_unwrapped = false;
        for item in &made.items {
            let (start, end) = (item.start as usize, item.end as usize);
            let style = self.style(item.id);
            match item.kind {
                ItemKind::Text(_) => {
                    let rules = rules_of(style, is_cjk);
                    let is_shared = last_rules == Some((item.start, rules));
                    last_rules = Some((item.end, rules));
                    if rules != usual {
                        let known = others.iter().position(|(own, _)| *own == rules);
                        let known = known.unwrap_or_else(|| {
                            let mut found = vec![false; length + 1];
                            unicode::line_breaks(&made.text, rules, |at, _| found[at] = true);
                            others.push((rules, found));
                            others.len() - 1
                        });
                        let from = if is_shared { start } else { start + 1 };
                        if from < end {
                            breaks[from..end].copy_from_slice(&others[known].1[from..end]);
                        }
                    }
                    let spaces = spaces_of(style);
                    has_unwrapped |= !spaces.wraps;
                    if !spaces.wraps {
                        breaks[start + 1..end].fill(false);
                    }
                    if made.has_hyphens && style.word(Property::HYPHENS) == Word::NONE {
                        for (at, _) in made.text[start..end].match_indices('\u{ad}') {
                            breaks[start + at + 2] = false;
                        }
                    }
                    if style.word(Property::WHITE_SPACE_COLLAPSE) == Word::BREAK_SPACES {
                        for (at, space) in made.text[start..end].match_indices(is_breaking_space) {
                            breaks[start + at + space.len()] = true;
                        }
                    }
                }
                ItemKind::Tab => {
                    let collapse = style.word(Property::WHITE_SPACE_COLLAPSE);
                    let wraps = spaces_of(style).wraps;
                    has_unwrapped |= !wraps;
                    if collapse == Word::BREAK_SPACES && wraps {
                        breaks[end] = true;
                    }
                }
                ItemKind::Atom => {
                    has_unwrapped |= !spaces_of(self.style(self.tree[item.id].parent)).wraps;
                    breaks[start] = !made.text[..start].ends_with(is_glue);
                    breaks[end] = !made.text[end..].starts_with(is_glue);
                }
                _ => {}
            }
        }
        if has_unwrapped {
            self.join_unwrapped(made, &mut breaks);
        }
        breaks[0] = false;
        made.breaks = breaks;
        language
    }

    /// Keeps lines from ending between things next to each other that both do
    /// not wrap.
    fn join_unwrapped(&self, made: &Paragraph, breaks: &mut [bool]) {
        let wraps = |item: &Item| match item.kind {
            ItemKind::Atom => spaces_of(self.style(self.tree[item.id].parent)).wraps,
            _ => spaces_of(self.style(item.id)).wraps,
        };
        let mut before: Option<&Item> = None;
        for item in &made.items {
            if !matches!(
                item.kind,
                ItemKind::Text(_) | ItemKind::Atom | ItemKind::Tab
            ) {
                continue;
            }
            if let Some(before) = before
                && !wraps(before)
                && !wraps(item)
                && !self.may_wrap_beside_atom(&made.text, before, item)
            {
                breaks[before.end as usize..=item.start as usize].fill(false);
            }
            before = Some(item);
        }
    }

    /// Reports whether a line may be broken between two things next to each
    /// other, one of them atomic, because what they are both in wraps.
    fn may_wrap_beside_atom(&self, text: &str, before: &Item, after: &Item) -> bool {
        let has_atom = [before, after]
            .iter()
            .any(|item| matches!(item.kind, ItemKind::Atom));
        if !has_atom || text[..before.end as usize].ends_with(is_breaking_space) {
            return false;
        }
        let mut around = self.tree[before.id].parent;
        while around != BoxId::VIEW && !self.is_inside(after.id, around) {
            around = self.tree[around].parent;
        }
        spaces_of(self.style(around)).wraps
    }

    /// Reports whether a box is inside of another one.
    fn is_inside(&self, mut id: BoxId, around: BoxId) -> bool {
        while id != BoxId::VIEW {
            id = self.tree[id].parent;
            if id == around {
                return true;
            }
        }
        false
    }

    /// Returns the height of a line of a style. Lines of letters with notes
    /// and of the notes are as high as the letters of the first font.
    pub fn line_height(&self, style: &Style, id: BoxId) -> Len {
        match style.line_height() {
            Some(height) => Len::px(height),
            None if style.word(Property::LINE_HEIGHT) == Word::RUBY_TEXT => {
                let set = self.book.set(self.style(id));
                Len::px(f64::from(set.first().ascent) + f64::from(set.first().descent))
            }
            None => Len::px(self.book.set(self.style(id)).sizes().line),
        }
    }

    /// Reports whether a block without text still has a line.
    pub fn has_empty_line(&self, id: BoxId) -> bool {
        let own = &self.tree[id];
        let parent = &self.tree[own.parent];
        let is_edited = |node: dom::NodeRef| {
            let value = node.as_element()?.attribute(dom::name::contenteditable)?;
            Some(!value.eq_ignore_ascii_case("false"))
        };
        parent.control.is_some() && own.is(flag::ANONYMOUS)
            || own.pseudo.is_none() && own.node.and_then(is_edited) == Some(true)
    }

    /// Returns the sizes the lines of a block ask for.
    pub fn lines_range(&self, id: BoxId) -> Range {
        let paragraph = self.paragraph(id);
        let axes = self.axes(id);
        let style = self.style(id);
        let indent = indent_of(style, None).0;
        let mut range = Range::default();
        let (mut word, mut line) = (indent, indent);
        let mut floats = Len::ZERO;
        let mut trailing = (Len::ZERO, Len::ZERO);
        let end_line = |line: &mut Len, trailing: Len, range: &mut Range, floats: &mut Len| {
            range.max = range.max.max(*line - trailing + *floats);
            *line = Len::ZERO;
            *floats = Len::ZERO;
        };
        for item in &paragraph.items {
            let is_break = |at: u32| paragraph.breaks[at as usize];
            match &item.kind {
                ItemKind::Text(run) => {
                    let own = self.style(item.id);
                    let spaces = spaces_of(own);
                    let cuts = cuts_of(own) == Cuts::Anywhere && spaces.wraps;
                    let text = &paragraph.text[item.start as usize..item.end as usize];
                    let mut from = 0;
                    if is_break(item.start) {
                        range.min = range.min.max(word - trailing.0);
                        word = Len::ZERO;
                        trailing.0 = Len::ZERO;
                    }
                    let length = item.end - item.start;
                    let mut before = run.before(0);
                    let spacing = if item.level % 2 == 0 {
                        self.trailing_spacing(item.id)
                    } else {
                        Len::ZERO
                    };
                    while from < length {
                        let mut to = from + 1;
                        while to < length && !is_break(item.start + to) {
                            to += 1;
                        }
                        let part = &text[from as usize..to as usize];
                        let trimmed = if spaces.collapses {
                            part.trim_end_matches(is_hanging_space).len()
                        } else if !spaces.wraps
                            || own.word(Property::WHITE_SPACE_COLLAPSE) == Word::BREAK_SPACES
                        {
                            part.len()
                        } else {
                            part.trim_end_matches(|c| c == '\t' || is_hanging_space(c))
                                .len()
                        } as u32;
                        let place = run.before(to);
                        let width = Len::above(place - before);
                        let is_trimmed = trimmed < to - from;
                        let mut tail = if is_trimmed {
                            width - Len::above(run.before(from + trimmed) - before)
                        } else {
                            Len::ZERO
                        };
                        before = place;
                        let spaced = if trimmed > 0 { spacing } else { Len::ZERO };
                        tail += spaced;
                        if cuts {
                            let mut last = 0;
                            unicode::segment::graphemes(part, |at| {
                                let own = run.width(from + last, from + at as u32);
                                range.min = range.min.max(Len::above(own));
                                last = at as u32;
                            });
                            word = Len::ZERO;
                        } else {
                            word += width;
                        }
                        let is_blank = trimmed == 0;
                        trailing.0 = if is_blank { trailing.0 + tail } else { tail };
                        line += width;
                        let own_tail = if spaces.collapses { tail } else { spaced };
                        trailing.1 = if is_blank {
                            trailing.1 + own_tail
                        } else {
                            own_tail
                        };
                        if is_break(item.start + to) {
                            range.min = range.min.max(word - trailing.0);
                            word = Len::ZERO;
                            trailing.0 = Len::ZERO;
                        }
                        from = to;
                    }
                }
                ItemKind::Tab => {
                    if let Some(next) = self.next_tab(item.id, line) {
                        let advance = next - line;
                        word += advance;
                        line = next;
                        let style = self.style(item.id);
                        if style.word(Property::WHITE_SPACE_COLLAPSE) != Word::BREAK_SPACES {
                            trailing.0 += advance;
                        }
                        if spaces_of(style).wraps && is_break(item.end) {
                            range.min = range.min.max(word - trailing.0);
                            word = Len::ZERO;
                            trailing.0 = Len::ZERO;
                        }
                    }
                }
                ItemKind::Newline => {
                    range.min = range.min.max(word - trailing.0);
                    word = Len::ZERO;
                    end_line(&mut line, trailing.1, &mut range, &mut floats);
                    trailing = (Len::ZERO, Len::ZERO);
                }
                ItemKind::Open | ItemKind::Close => {
                    let edges = self.inline_edges(item.id, axes, None);
                    let is_start = matches!(item.kind, ItemKind::Open);
                    let is_left = is_start != self.axes(item.id).is_reversed;
                    let own = if is_left { edges.left } else { edges.right };
                    word += own;
                    line += own;
                    if own != Len::ZERO {
                        trailing = (Len::ZERO, Len::ZERO);
                    }
                }
                ItemKind::Atom => {
                    if is_break(item.start) {
                        range.min = range.min.max(word - trailing.0);
                        word = Len::ZERO;
                    }
                    let own = self.outer_range(item.id, axes);
                    let (before, after) = self.ruby_overhang(&paragraph, item);
                    word += own.min - before - after;
                    line += own.max - before - after;
                    trailing = (Len::ZERO, Len::ZERO);
                    if is_break(item.end) {
                        range.min = range.min.max(word);
                        word = Len::ZERO;
                    }
                }
                ItemKind::Float => {
                    let own = self.outer_range(item.id, axes);
                    range.min = range.min.max(own.min);
                    floats += own.max;
                }
                ItemKind::Block => {
                    range.min = range.min.max(word - trailing.0);
                    word = Len::ZERO;
                    end_line(&mut line, trailing.1, &mut range, &mut floats);
                    trailing = (Len::ZERO, Len::ZERO);
                    range = range.joined(self.outer_range(item.id, axes));
                }
                ItemKind::Out => {}
            }
        }
        range.min = range.min.max(word - trailing.0);
        end_line(&mut line, trailing.1, &mut range, &mut floats);
        range.max = range.max.max(range.min);
        range
    }

    /// Reports whether a box is among the letters or the annotation of a ruby,
    /// where spaces other than the usual ones keep their room.
    fn is_in_ruby(&self, mut id: BoxId) -> bool {
        while id != BoxId::VIEW {
            if self.tree[id].is(flag::RUBY_COLUMN) {
                return true;
            }
            id = self.tree[id].parent;
        }
        false
    }

    /// Returns how far the annotation of a ruby may reach over what is before
    /// and after it, which the box of the ruby gets narrower by. Only
    /// `ruby-overhang: spaces` lets it, over spaces and the blank sides of
    /// punctuation, and by no more than half of what the annotation is wider
    /// than its letters, or all of it at the end of one that starts with them.
    fn ruby_overhang(&self, paragraph: &Paragraph, item: &Item) -> (Len, Len) {
        let none = (Len::ZERO, Len::ZERO);
        let column = &self.tree[item.id];
        let style = self.style(item.id);
        if !column.is(flag::RUBY_COLUMN) || style.word(Property::RUBY_OVERHANG) != Word::SPACES {
            return none;
        }
        let [first, second] = column.children[..] else {
            return none;
        };
        let (note, base) = if self.tree[first].is(flag::ANONYMOUS) {
            (second, first)
        } else {
            (first, second)
        };
        let axes = self.axes(item.id);
        let excess = self.outer_range(note, axes).max - self.outer_range(base, axes).max;
        if excess <= Len::ZERO {
            return none;
        }
        let room = |at: usize, c: char, is_before: bool| {
            let is_space = is_overhung_space(c);
            let share = blank_share(c, is_before);
            if share == 0.0 && !is_space {
                return None;
            }
            let text = paragraph.items.iter().find(|item| {
                matches!(item.kind, ItemKind::Text(_) | ItemKind::Tab)
                    && (item.start as usize..item.end as usize).contains(&at)
            });
            let size = text.map_or(style.font_size(), |text| self.style(text.id).font_size());
            let advance = text.and_then(|text| match &text.kind {
                ItemKind::Text(run) => {
                    let from = at as u32 - text.start;
                    Some(Len::above(run.width(from, from + c.len_utf8() as u32)))
                }
                _ => None,
            });
            if is_space {
                return Some(advance.unwrap_or(Len::px(size)));
            }
            let is_trimmed =
                !c.is_ascii() && advance.is_some_and(|advance| advance < Len::px(size * 0.75));
            (!is_trimmed).then(|| Len::px(size * share))
        };
        let (start, end) = (item.start as usize, item.end as usize);
        let mut before = Len::ZERO;
        let mut earlier = paragraph.text[..start].char_indices().rev();
        let beyond_before = earlier.find(|(at, c)| match room(*at, *c, true) {
            Some(own) => {
                before += own;
                false
            }
            None => true,
        });
        let mut after = Len::ZERO;
        let mut later = paragraph.text[end..].char_indices();
        let beyond_after = later.find(|(at, c)| match room(end + at, *c, false) {
            Some(own) => {
                after += own;
                false
            }
            None => true,
        });
        let shared = |space: Len, beyond: Option<(usize, char)>| match beyond {
            Some((_, '\u{fffc}')) => space.half(),
            _ => space,
        };
        let (before, after) = (shared(before, beyond_before), shared(after, beyond_after));
        if style.word(Property::RUBY_ALIGN) == Word::START {
            (Len::ZERO, after.min(excess))
        } else {
            (before.min(excess.half()), after.min(excess.half()))
        }
    }

    /// Returns the space around an element in a line: margins, borders and
    /// paddings.
    pub fn inline_edges(&self, id: BoxId, axes: Axes, base: Option<Len>) -> Edges {
        if matches!(self.tree[id].kind, Kind::WordBreak) {
            return Edges::default();
        }
        let frame = self.frame(id, base);
        let margins = self.plain_margins(id, axes, base);
        margins + frame.border + frame.padding
    }

    /// Returns where a tab at a place in a line ends: the next tab stop, or
    /// the one after it when that is less than half a `0` away. Nothing when
    /// tab stops are not apart.
    fn next_tab(&self, id: BoxId, at: Len) -> Option<Len> {
        let stop = self.tab_stop(id);
        (stop > Len::ZERO).then(|| {
            let next = Len((at.0 / stop.0 + 1) * stop.0);
            let set = self.book.set(self.style(id));
            let zero = set.find('0', "", false);
            let width = zero.font.width(zero.font.glyph('0')) * zero.scale();
            let least = Len::px(f64::from(width) / 2.0);
            if next - at < least { next + stop } else { next }
        })
    }

    /// Returns how far tabs are apart. A count of spaces is of those of the
    /// block around the text.
    fn tab_stop(&self, id: BoxId) -> Len {
        let mut block = id;
        while matches!(self.tree[block].kind, Kind::Text(_) | Kind::Inline) {
            block = self.tree[block].parent;
        }
        let style = self.style(block);
        match self.style(id).get(Property::TAB_SIZE) {
            Value::Number(count) => {
                let set = self.book.set(style);
                let spacing = spacing_of(style, &set);
                let space = set.shape(" ", "", Direction::Right, Spacing::default());
                let width = space.width;
                Len::px((f64::from(width + spacing.letter + spacing.word)) * count)
            }
            value => length(value, None).unwrap_or_default(),
        }
    }

    /// Reports whether a forced break comes next, from an item on, after nothing
    /// but spaces that are not seen at the end of a line.
    fn ends_line(&self, paragraph: &Paragraph, from: usize) -> bool {
        let rest = paragraph.items.get(from..).unwrap_or_default();
        let next = rest.iter().find(|item| match item.kind {
            ItemKind::Close => false,
            ItemKind::Text(_) => {
                let text = &paragraph.text[item.start as usize..item.end as usize];
                let is_blank = text.bytes().all(|byte| byte == b' ');
                !(is_blank && spaces_of(self.style(item.id)).collapses)
            }
            _ => true,
        });
        next.is_some_and(|item| matches!(item.kind, ItemKind::Newline))
    }

    /// Returns how much narrower the opening mark at byte `at` is made when a
    /// line starts with it: nothing unless `text-spacing-trim` trims the
    /// starts of lines, which `space-first` does for all but the first line and
    /// those after forced breaks.
    fn start_trim(&self, paragraph: &Paragraph, number: usize, run: &Run, at: u32) -> Len {
        let item = &paragraph.items[number];
        let c = paragraph.text[at as usize..].chars().next();
        let Some(c) = c.filter(|c| !c.is_ascii() && item.level % 2 == 0) else {
            return Len::ZERO;
        };
        let style = self.style(item.id).word(Property::TEXT_SPACING_TRIM);
        let trims = match style {
            Word::TRIM_START | Word::TRIM_BOTH => true,
            Word::SPACE_FIRST => !follows_break(paragraph, number, at),
            _ => false,
        };
        if style == Word::SPACE_ALL {
            return Len::ZERO;
        }
        let language = self.language_of(item.id);
        let in_item = (at - item.start) as usize;
        let found = if trims {
            crate::punctuation::edge_half(&run.shaped, c, in_item, false, &language)
        } else {
            paragraph.text[..at as usize]
                .chars()
                .next_back()
                .and_then(|before| {
                    crate::punctuation::edge_restore(&run.shaped, before, c, in_item, &language)
                })
                .map(|half| -half)
        };
        found.map_or(Len::ZERO, |half| Len::px(half.into()))
    }

    /// Returns how much narrower the closing mark that ends before byte `end`
    /// can be made where a line ends with it.
    fn end_trim(&self, paragraph: &Paragraph, item: &Item, run: &Run, end: u32) -> Len {
        let text = &paragraph.text[item.start as usize..end as usize];
        let last = text.char_indices().next_back();
        let Some((at, c)) = last.filter(|(_, c)| !c.is_ascii() && item.level % 2 == 0) else {
            return Len::ZERO;
        };
        let trim = self.style(item.id).word(Property::TEXT_SPACING_TRIM);
        if !matches!(trim, Word::TRIM_START | Word::TRIM_BOTH | Word::SPACE_FIRST) {
            return Len::ZERO;
        }
        let language = self.language_of(item.id);
        crate::punctuation::edge_half(&run.shaped, c, at, true, &language)
            .map_or(Len::ZERO, |half| Len::px(half.into()))
    }

    /// Makes the closing mark a line ends with half as wide, if the line is
    /// wider than `room` or `text-spacing-trim` always trims the ends of lines.
    fn trim_line_end(&self, paragraph: &Paragraph, line: &mut Line, room: Len) {
        if paragraph.is_ascii {
            return;
        }
        let width = line.width;
        let found = line.items.iter_mut().rev().find_map(|part| {
            let item = &paragraph.items[part.item];
            match &item.kind {
                ItemKind::Text(run) if part.end > part.start => Some(Some((part, item, run))),
                ItemKind::Text(_) | ItemKind::Open | ItemKind::Close | ItemKind::Newline => None,
                _ => Some(None),
            }
        });
        let Some(Some((part, item, run))) = found else {
            return;
        };
        let always = self.style(item.id).word(Property::TEXT_SPACING_TRIM) == Word::TRIM_BOTH;
        if width <= room && !always {
            return;
        }
        let trim = self.end_trim(paragraph, item, run, part.end);
        part.width -= trim;
        line.width -= trim;
    }

    /// Fills a line. Returns it with where the next one starts.
    pub fn fill_line(
        &self,
        paragraph: &Paragraph,
        cursor: &Cursor,
        axes: Axes,
        indent: Len,
        limits: &mut Limits,
    ) -> (Line, Cursor) {
        let base = Some(limits.room.width);
        let mut line = Line {
            open: cursor.open.clone(),
            ..Line::default()
        };
        let mut cursor = cursor.clone();
        let mut width = indent;
        let mut candidate: Option<Candidate> = None;
        let mut has_content = false;
        let mut is_full = false;
        line.is_last = true;
        while let Some(item) = paragraph.items.get(cursor.item) {
            let start = item.start.max(cursor.at);
            let mut part = LineItem {
                item: cursor.item,
                start,
                end: item.end,
                width: Len::ZERO,
                fragment: None,
                margins: Edges::default(),
                has_hyphen: false,
            };
            match &item.kind {
                ItemKind::Text(run) => {
                    let style = self.style(item.id);
                    let spaces = spaces_of(style);
                    let mut start = start;
                    if !has_content && spaces.collapses {
                        let rest = &paragraph.text[start as usize..item.end as usize];
                        start += (rest.len() - rest.trim_start_matches(' ').len()) as u32;
                        part.start = start;
                    }
                    let before = width;
                    let mut at = start;
                    part.end = start;
                    let lead = if has_content {
                        Len::ZERO
                    } else {
                        self.start_trim(paragraph, cursor.item, run, start)
                    };
                    part.margins.left = -lead;
                    line.items.push(part);
                    let from = run.before(start - item.start);
                    let width_to = |at: u32| Len::above(run.before(at - item.start) - from) - lead;
                    let spacing = if item.level % 2 == 0 {
                        self.trailing_spacing(item.id)
                    } else {
                        Len::ZERO
                    };
                    let can_skip = spacing == Len::ZERO && !line.is_too_long;
                    let fits = |own: f32| before + Len::above(own - from) - lead <= limits.width;
                    let skipped = can_skip.then(|| paragraph.last_break(item, run, start, fits));
                    if let Some(place) = skipped.flatten() {
                        let is_end = place == item.end;
                        let passed = &paragraph.text[start as usize..place as usize];
                        has_content |= !spaces.collapses || !passed.chars().all(is_hanging_space);
                        at = place;
                        cursor.at = at;
                        let last = line.items.last_mut().expect("it was added");
                        last.end = at;
                        last.width = width_to(at);
                        width = before + last.width;
                        candidate = Some(Candidate {
                            count: line.items.len(),
                            last: line.items.last().cloned(),
                            cursor: Cursor {
                                item: cursor.item + usize::from(is_end),
                                at: if is_end { 0 } else { at },
                                open: cursor.open.clone(),
                            },
                            width,
                        });
                    }
                    while at < item.end {
                        let mut to = at + 1;
                        while to < item.end && !paragraph.breaks[to as usize] {
                            to += 1;
                        }
                        let text = &paragraph.text[at as usize..to as usize];
                        let hangs = spaces.collapses
                            || spaces.wraps
                                && style.word(Property::WHITE_SPACE_COLLAPSE) != Word::BREAK_SPACES;
                        let shown = if hangs {
                            text.trim_end_matches(is_hanging_space).len()
                        } else {
                            text.len()
                        } as u32;
                        let is_soft = text.ends_with('\u{ad}');
                        let hyphen = if is_soft {
                            self.hyphen_width(item.id)
                        } else {
                            Len::ZERO
                        };
                        let spaced = if shown > 0 { spacing } else { Len::ZERO };
                        let needed = before + width_to(at + shown) + hyphen - spaced;
                        let fits = needed <= limits.width
                            || shown == 0
                            || needed - self.end_trim(paragraph, item, run, at + shown)
                                <= limits.width;
                        let can_wrap = spaces.wraps || candidate.is_some() || limits.is_cut;
                        if !fits && can_wrap {
                            if candidate.is_some() {
                                is_full = true;
                                break;
                            }
                            if limits.is_cut || spaces.wraps && cuts_of(style) != Cuts::Never {
                                let rest = limits.width - before;
                                let cut =
                                    self.cut(run, text, at - item.start, start - item.start, rest);
                                let is_empty = cut == 0 && !has_content && at == start;
                                let cut = if is_empty && !limits.is_cut {
                                    first_letter(text)
                                } else {
                                    cut
                                };
                                if cut > 0 || has_content || at > start || limits.is_cut {
                                    at += cut;
                                    has_content |= cut > 0;
                                    is_full = true;
                                    let last = line.items.last_mut().expect("it was added");
                                    last.end = at;
                                    last.width = width_to(at);
                                    width = before + last.width;
                                    cursor.at = at;
                                    break;
                                }
                            }
                            line.is_too_long = true;
                        }
                        has_content |= shown > 0 || !spaces.collapses;
                        at = to;
                        let last = line.items.last_mut().expect("it was added");
                        last.end = at;
                        last.width = width_to(at);
                        width = before + last.width;
                        cursor.at = at;
                        if paragraph.breaks[at as usize] {
                            if at == item.end {
                                cursor.item += 1;
                                cursor.at = 0;
                            }
                            let mut last = line.items.last().cloned();
                            if let Some(last) = &mut last
                                && is_soft
                            {
                                last.has_hyphen = true;
                                last.width += hyphen;
                            }
                            candidate = Some(Candidate {
                                count: line.items.len(),
                                last,
                                cursor: cursor.clone(),
                                width,
                            });
                            if at == item.end {
                                cursor.item -= 1;
                                cursor.at = at;
                            }
                            let ends = at == item.end && self.ends_line(paragraph, cursor.item + 1);
                            if line.is_too_long && !ends {
                                is_full = true;
                                break;
                            }
                        }
                    }
                    if is_full {
                        break;
                    }
                }
                ItemKind::Tab => {
                    if let Some(next) = self.next_tab(item.id, width) {
                        part.width = next - width;
                    }
                    let style = self.style(item.id);
                    let wraps = spaces_of(style).wraps;
                    let hangs =
                        wraps && style.word(Property::WHITE_SPACE_COLLAPSE) != Word::BREAK_SPACES;
                    let can_end = candidate.is_some() && wraps && !hangs || limits.is_cut;
                    if width + part.width > limits.width && can_end {
                        is_full = true;
                        break;
                    }
                    width += part.width;
                    has_content = true;
                    line.items.push(part);
                    if wraps && paragraph.breaks[item.end as usize] {
                        cursor.item += 1;
                        cursor.at = 0;
                        candidate = Some(Candidate {
                            count: line.items.len(),
                            last: line.items.last().cloned(),
                            cursor: cursor.clone(),
                            width,
                        });
                        cursor.item -= 1;
                    }
                }
                ItemKind::Newline => {
                    if width - self.tail(paragraph, &line) > limits.width && candidate.is_some() {
                        is_full = true;
                        break;
                    }
                    line.items.push(part);
                    cursor.item += 1;
                    cursor.at = 0;
                    self.end_line(paragraph, &mut line, width, false, limits.is_cut);
                    self.trim_line_end(paragraph, &mut line, limits.width);
                    line.is_empty = false;
                    return (line, cursor);
                }
                ItemKind::Open | ItemKind::Close => {
                    let edges = self.inline_edges(item.id, axes, base);
                    let is_open = matches!(item.kind, ItemKind::Open);
                    let is_left = is_open != self.axes(item.id).is_reversed;
                    part.width = if is_left { edges.left } else { edges.right };
                    part.margins = edges;
                    width += part.width;
                    if is_open {
                        Rc::make_mut(&mut cursor.open).push(item.id);
                    } else {
                        Rc::make_mut(&mut cursor.open).pop();
                    }
                    line.items.push(part);
                    if matches!(self.tree[item.id].kind, Kind::WordBreak) && !is_open {
                        cursor.item += 1;
                        candidate = Some(Candidate {
                            count: line.items.len(),
                            last: line.items.last().cloned(),
                            cursor: cursor.clone(),
                            width,
                        });
                        cursor.item -= 1;
                    }
                }
                ItemKind::Atom => {
                    if has_content && paragraph.breaks[item.start as usize] {
                        candidate = Some(Candidate {
                            count: line.items.len(),
                            last: line.items.last().cloned(),
                            cursor: cursor.clone(),
                            width,
                        });
                    }
                    let content = Logical::new(Some(limits.room.width), limits.room.height);
                    let mut space = self.space_in(item.id, axes, content);
                    space.is_tight = true;
                    let fragment = self.layout(item.id, &space);
                    part.margins = self.plain_margins(item.id, axes, space.base);
                    let (before, after) = self.ruby_overhang(paragraph, item);
                    part.margins.left -= before;
                    part.margins.right -= after;
                    part.width = fragment.logical(axes).inline + part.margins.inline();
                    part.fragment = Some(fragment);
                    if width + part.width > limits.width {
                        if candidate.is_some() || limits.is_cut {
                            is_full = true;
                            break;
                        }
                        line.is_too_long = true;
                    }
                    width += part.width;
                    has_content = true;
                    line.items.push(part);
                    let breaks = paragraph.breaks[item.end as usize];
                    if breaks && !self.ends_line(paragraph, cursor.item + 1) {
                        cursor.item += 1;
                        candidate = Some(Candidate {
                            count: line.items.len(),
                            last: line.items.last().cloned(),
                            cursor: cursor.clone(),
                            width,
                        });
                        cursor.item -= 1;
                        if line.is_too_long {
                            is_full = true;
                            break;
                        }
                    }
                }
                ItemKind::Float => {
                    let own = width - self.tail(paragraph, &line);
                    if let Some(left) = (limits.float)(item.id, own, has_content) {
                        limits.width = left;
                    }
                }
                ItemKind::Out => line.items.push(part),
                ItemKind::Block => {
                    if has_content || line.items.iter().any(|item| item.width != Len::ZERO) {
                        self.end_line(paragraph, &mut line, width, false, limits.is_cut);
                        return (line, cursor);
                    }
                    line.items.push(part);
                    cursor.item += 1;
                    cursor.at = 0;
                    line.is_empty = true;
                    return (line, cursor);
                }
            }
            cursor.item += 1;
            cursor.at = 0;
        }
        if is_full {
            line.is_last = false;
            if let Some(candidate) = candidate
                && (is_full || line.items.len() > candidate.count || width != candidate.width)
            {
                line.items.truncate(candidate.count);
                if let (Some(last), Some(own)) = (line.items.last_mut(), candidate.last) {
                    *last = own;
                }
                cursor = candidate.cursor;
                width = candidate.width;
            } else if let Some(item) = paragraph.items.get(cursor.item)
                && cursor.at >= item.end
                && matches!(item.kind, ItemKind::Text(_))
            {
                cursor.item += 1;
                cursor.at = 0;
            } else if line.is_too_long
                && paragraph
                    .items
                    .get(cursor.item)
                    .is_some_and(|item| matches!(item.kind, ItemKind::Atom))
            {
                cursor.item += 1;
            }
            self.take_closes(paragraph, &mut line, &mut cursor, &mut width, axes, base);
            if cursor.item >= paragraph.items.len() {
                line.is_last = true;
            }
        }
        let is_wrapped = is_full && !line.is_last;
        self.end_line(paragraph, &mut line, width, is_wrapped, limits.is_cut);
        self.trim_line_end(paragraph, &mut line, limits.width);
        (line, cursor)
    }

    /// Adds the ends of elements that directly follow a line to it.
    fn take_closes(
        &self,
        paragraph: &Paragraph,
        line: &mut Line,
        cursor: &mut Cursor,
        width: &mut Len,
        axes: Axes,
        base: Option<Len>,
    ) {
        while cursor.at == 0
            && let Some(item) = paragraph.items.get(cursor.item)
            && matches!(item.kind, ItemKind::Close)
        {
            let edges = self.inline_edges(item.id, axes, base);
            let is_left = self.axes(item.id).is_reversed;
            let own = if is_left { edges.left } else { edges.right };
            line.items.push(LineItem {
                item: cursor.item,
                start: item.start,
                end: item.end,
                width: own,
                fragment: None,
                margins: edges,
                has_hyphen: false,
            });
            *width += own;
            Rc::make_mut(&mut cursor.open).pop();
            cursor.item += 1;
        }
    }

    /// Returns the width of the spaces at the end of a line.
    fn tail(&self, paragraph: &Paragraph, line: &Line) -> Len {
        let mut tail = Len::ZERO;
        for part in line.items.iter().rev() {
            let item = &paragraph.items[part.item];
            match &item.kind {
                ItemKind::Tab
                    if self.style(item.id).word(Property::WHITE_SPACE_COLLAPSE)
                        != Word::BREAK_SPACES =>
                {
                    tail += part.width;
                }
                ItemKind::Text(run) => {
                    let text = &paragraph.text[part.start as usize..part.end as usize];
                    let style = self.style(item.id);
                    let shown = if style.word(Property::WHITE_SPACE_COLLAPSE) == Word::BREAK_SPACES
                    {
                        text.trim_end_matches(' ').len()
                    } else {
                        text.trim_end_matches(is_hanging_space).len()
                    } as u32;
                    let from = part.start - item.start;
                    tail += part.width - Len::above(run.width(from, from + shown));
                    if shown > 0 {
                        if item.level % 2 == 0 {
                            tail += self.trailing_spacing(item.id);
                        }
                        break;
                    }
                }
                ItemKind::Open | ItemKind::Close => {}
                _ if part.width == Len::ZERO => {}
                _ => break,
            }
        }
        tail
    }

    /// Removes spaces from the end of a line and works out its width. `is_cut` is
    /// whether an ellipsis follows, before which no spaces hang.
    fn end_line(
        &self,
        paragraph: &Paragraph,
        line: &mut Line,
        width: Len,
        is_wrapped: bool,
        is_cut: bool,
    ) {
        let mut removed = Len::ZERO;
        let mut trailing = Len::ZERO;
        let mut hanging = Len::ZERO;
        for part in line.items.iter_mut().rev() {
            let item = &paragraph.items[part.item];
            match &item.kind {
                ItemKind::Text(run) => {
                    let style = self.style(item.id);
                    let spaces = spaces_of(style);
                    let text = &paragraph.text[part.start as usize..part.end as usize];
                    let shown = if spaces.collapses {
                        text.trim_end_matches([' ', '\u{1680}']).len()
                    } else {
                        text.trim_end_matches(' ').len()
                    } as u32;
                    if shown as usize == text.len()
                        && text.ends_with(|c: char| c.is_ascii_graphic())
                        && part.margins.left == Len::ZERO
                    {
                        if !part.has_hyphen && item.level % 2 == 0 {
                            trailing = self.trailing_spacing(item.id);
                        }
                        break;
                    }
                    let bare = text.trim_end_matches(is_hanging_space).len() as u32;
                    let from = part.start - item.start;
                    let new = Len::above(run.width(from, from + shown));
                    let others = new - Len::above(run.width(from, from + bare));
                    if part.has_hyphen {
                        break;
                    }
                    let hangs = spaces.wraps
                        && style.word(Property::WHITE_SPACE_COLLAPSE) != Word::BREAK_SPACES;
                    if is_cut && (spaces.collapses || hangs) {
                        let new = new - others;
                        removed += part.width - new;
                        part.width = new;
                        part.end = part.start + bare;
                    } else if spaces.collapses {
                        removed += part.width - new;
                        if is_wrapped || !self.is_in_ruby(item.id) {
                            hanging += others;
                        }
                        part.width = new;
                        part.end = part.start + shown;
                    } else if hangs && is_wrapped {
                        hanging += part.width - new + others;
                    }
                    if bare > 0 {
                        if item.level % 2 == 0 {
                            trailing = self.trailing_spacing(item.id);
                        }
                        break;
                    }
                }
                ItemKind::Newline => {}
                ItemKind::Tab => {
                    let style = self.style(item.id);
                    let wraps = spaces_of(style).wraps;
                    let is_kept = style.word(Property::WHITE_SPACE_COLLAPSE) == Word::BREAK_SPACES;
                    if !wraps || is_kept || !is_wrapped && !is_cut {
                        break;
                    }
                    if is_cut {
                        removed += part.width;
                        part.width = Len::ZERO;
                        continue;
                    }
                    hanging += part.width;
                }
                ItemKind::Open | ItemKind::Close => {}
                _ if part.width == Len::ZERO && part.fragment.is_none() => {}
                _ => break,
            }
        }
        line.width = width - removed - hanging - trailing;
        line.hanging = hanging;
        let is_shown = |part: &LineItem| match paragraph.items[part.item].kind {
            ItemKind::Text(_) => part.end > part.start,
            ItemKind::Tab | ItemKind::Atom | ItemKind::Newline => true,
            _ => false,
        };
        let is_bare = !line.items.iter().any(is_shown);
        line.is_empty = is_bare
            && line.items.iter().all(|part| {
                let item = &paragraph.items[part.item];
                match &item.kind {
                    ItemKind::Text(_) => {
                        part.end == part.start && spaces_of(self.style(item.id)).collapses
                    }
                    ItemKind::Open | ItemKind::Close => {
                        let is_bare = || {
                            let frame = self.frame(item.id, None);
                            let sides = [frame.border, frame.padding];
                            sides
                                .iter()
                                .all(|side| side.left == Len::ZERO && side.right == Len::ZERO)
                        };
                        part.margins.left == Len::ZERO
                            && part.margins.right == Len::ZERO
                            && is_bare()
                    }
                    ItemKind::Out | ItemKind::Block | ItemKind::Float => true,
                    _ => false,
                }
            });
    }

    /// Returns how wide the mark for a word that goes on is.
    fn hyphen_width(&self, id: BoxId) -> Len {
        Len::above(self.hyphen(id).width)
    }

    /// Returns the mark for a word that goes on.
    pub fn hyphen(&self, id: BoxId) -> Shaped {
        let style = self.style(id);
        let set = self.book.set(style);
        let text = match style.get(Property::HYPHENATE_CHARACTER) {
            Value::Text(text) => text.to_string(),
            _ if set.first().font.glyph('\u{2010}') != 0 => "\u{2010}".to_owned(),
            _ => "-".to_owned(),
        };
        set.shape(&text, "", Direction::Right, Spacing::default())
    }

    /// Returns how many bytes of a word fit into some room.
    fn cut(&self, run: &Run, text: &str, at: u32, from: u32, room: Len) -> u32 {
        let mut best = 0;
        unicode::segment::graphemes(text, |end| {
            if Len::above(run.width(from, at + end as u32)) <= room {
                best = best.max(end as u32);
            }
        });
        best.min(text.len() as u32)
    }

    /// Returns how much narrower than its block the lines up to the next
    /// forced break are made so that all are about equally long without there
    /// being more of them. Texts of more than six lines stay as they are, as do
    /// those with more lines than are shown and those that would stick out or
    /// break inside words. `from` is where the first of the lines starts. If
    /// `most` is given, only so many lines count, and the last of them ends with
    /// an ellipsis of a width.
    fn balancing_shrink(
        &self,
        paragraph: &Paragraph,
        from: &Cursor,
        axes: Axes,
        room: &Room,
        indent: Len,
        most: Option<usize>,
        ellipsis: Len,
    ) -> Len {
        const MOST: usize = 6;
        if most == Some(0) {
            return Len::ZERO;
        }
        let count = |width: Len| {
            let mut cursor = from.clone();
            let (mut lines, mut is_over) = (0, false);
            while cursor.item < paragraph.items.len() && lines <= MOST {
                let is_first = lines == 0 && from.item == 0 && from.at == 0;
                let own_indent = if is_first { indent } else { Len::ZERO };
                let is_cut = most == Some(lines + 1);
                let width = if is_cut { width - ellipsis } else { width };
                let mut float = |_, _, _| None;
                let mut limits = Limits {
                    width,
                    room: *room,
                    is_cut: is_cut && ellipsis > Len::ZERO,
                    float: &mut float,
                };
                let (line, next) =
                    self.fill_line(paragraph, &cursor, axes, own_indent, &mut limits);
                lines += usize::from(!line.is_empty);
                is_over |= line.width > width || next.at > 0 && !paragraph.breaks[next.at as usize];
                if next.item == cursor.item && next.at == cursor.at {
                    cursor.item += 1;
                    cursor.at = 0;
                } else {
                    cursor = next;
                }
                if line.is_last || most == Some(lines) {
                    break;
                }
            }
            (lines, is_over, (cursor.item, cursor.at))
        };
        let (lines, is_over, end) = count(room.width);
        if !(2..=MOST).contains(&lines) || is_over {
            return Len::ZERO;
        }
        let (mut narrow, mut wide) = (Len::ZERO, room.width);
        while wide - narrow > Len::px(1.0) {
            let middle = narrow + (wide - narrow).half();
            let (made, is_over, own_end) = count(middle);
            if made > lines || is_over || own_end != end {
                narrow = middle;
            } else {
                wide = middle;
            }
        }
        room.width - wide
    }

    /// Returns the ellipsis of the next line if that is the last one that is
    /// shown and not empty.
    fn next_ellipsis(
        &self,
        id: BoxId,
        paragraph: &Paragraph,
        cursor: &Cursor,
        room: &Room,
    ) -> Option<Ellipsis> {
        let axes = self.axes(id);
        let mut float = |_, _, _| None;
        let mut limits = Limits {
            width: room.width,
            room: *room,
            is_cut: false,
            float: &mut float,
        };
        let (line, _) = self.fill_line(paragraph, cursor, axes, Len::ZERO, &mut limits);
        let is_block = line
            .items
            .last()
            .is_some_and(|part| matches!(paragraph.items[part.item].kind, ItemKind::Block));
        if line.is_empty || is_block {
            return None;
        }
        let start = line.items.first().map_or(0, |part| part.start);
        self.block_ellipsis(id, runs_left(paragraph, start, axes))
    }

    /// Lays out the lines of a block. On pages, no fewer lines than the block
    /// asks for stay alone at the end or the start of a page.
    pub fn fill_lines(&self, id: BoxId, room: &Room, flow: &mut Flow, filling: &mut Filling) {
        let Some(pages) = flow.pages.clone() else {
            self.fill_lines_breaking(id, room, flow, filling, None);
            return;
        };
        let before = flow.clone();
        let count = filling.len();
        let tops = self.fill_lines_breaking(id, room, flow, filling, None);
        let page = |top: &Len| pages.top_of(*top);
        let (Some(first), Some(last)) = (tops.first().map(page), tops.last().map(page)) else {
            return;
        };
        if first == last {
            return;
        }
        let style = self.style(id);
        let orphans = style.number(Property::ORPHANS).max(1.0) as usize;
        let widows = style.number(Property::WIDOWS).max(1.0) as usize;
        let early = tops.iter().take_while(|top| page(top) == first).count();
        let late = tops
            .iter()
            .rev()
            .take_while(|top| page(top) == last)
            .count();
        let force = if early < orphans {
            0
        } else if late < widows && !flow.is_searching() {
            let at = tops.len().saturating_sub(widows);
            let room_before = page(&tops[at]) != first || at >= orphans;
            if room_before { at } else { 0 }
        } else {
            return;
        };
        filling.truncate(count);
        *flow = before;
        let tops = self.fill_lines_breaking(id, room, flow, filling, Some(force));
        let on = |edge: Option<&Len>| {
            let edge = edge.map(page);
            tops.iter().filter(|top| Some(page(top)) == edge).count()
        };
        let is_parted = tops.first().map(page) != tops.last().map(page);
        flow.is_bad |= is_parted && (on(tops.first()) < orphans || on(tops.last()) < widows);
    }

    /// Lays out the lines of a block and returns where each starts. A page
    /// ends before the line numbered `force`.
    fn fill_lines_breaking(
        &self,
        id: BoxId,
        room: &Room,
        flow: &mut Flow,
        filling: &mut Filling,
        force: Option<usize>,
    ) -> Vec<Len> {
        let mut tops = Vec::new();
        let usual = self.paragraph(id);
        let first = self.first_paragraph(id, &usual);
        let axes = self.axes(id);
        let style = self.style(id).clone();
        let (indent, hangs, each) = indent_of(&style, Some(room.width));
        let mut cursor = Cursor::default();
        let mut is_first = true;
        let mut after_break = true;
        let mut follows_block = false;
        let mut placed: Vec<BoxId> = Vec::new();
        let is_balanced = style.word(Property::TEXT_WRAP_STYLE) == Word::BALANCE;

        let mut shrink = Len::ZERO;
        while cursor.item < usual.items.len() && !flow.is_over() {
            let mut was_hiding = flow.is_hiding();
            if is_balanced && after_break && !flow.has_floats() {
                let most = flow.balanced_lines();
                let ellipsis = most.and_then(|_| self.block_ellipsis(id, axes.is_reversed));
                let ellipsis = ellipsis.map_or(Len::ZERO, |own| own.width);
                shrink = self.balancing_shrink(&usual, &cursor, axes, room, indent, most, ellipsis);
            }
            let is_clamped = flow.is_at_last_line();
            let ellipsis = is_clamped
                .then(|| self.next_ellipsis(id, &usual, &cursor, room))
                .flatten();
            let cut = ellipsis.as_ref().map_or(Len::ZERO, |own| own.width);
            let styled = first.as_ref().filter(|_| is_first);
            let paragraph = styled.unwrap_or(&usual);
            self.is_first.set(styled.is_some());
            let starts_block = is_first && (indent == Len::ZERO || !self.follows_sibling(id));
            let is_indented = (starts_block || each && after_break) != hangs;
            let own_indent = if is_indented { indent } else { Len::ZERO };
            let mut start = flow.next();
            let mut height = Len::ZERO;
            let mut later: Vec<BoxId> = Vec::new();
            let (left, right) = (room.left, room.left + room.width);
            let mut tries = 0;
            let (line, next, made) = loop {
                tries += 1;
                later.clear();
                let bounds = flow.line_room(start, start + height, left, right);
                let now = std::cell::Cell::new(bounds);
                let mut float = |child: BoxId, width: Len, has_content: bool| {
                    if placed.contains(&child) {
                        return None;
                    }
                    let content = Logical::new(Some(room.width), room.height);
                    let (fragment, margins) = self.float_fragment(child, axes, content);
                    let own = fragment.logical(axes).inline + margins.inline();
                    let (from, to) = now.get();
                    if has_content && width + own > to - from || !later.is_empty() {
                        later.push(child);
                        return None;
                    }
                    placed.push(child);
                    let place = if has_content {
                        start
                    } else {
                        flow.start_of_float(start)
                    };
                    self.fill_float(child, axes, room, place, flow, filling);
                    let bounds = flow.line_room(start, start + height, left, right);
                    now.set(bounds);
                    Some(bounds.1 - bounds.0 - cut)
                };
                let mut limits = Limits {
                    width: bounds.1 - bounds.0 - shrink - cut,
                    room: *room,
                    is_cut: ellipsis.is_some(),
                    float: &mut float,
                };
                let (mut line, next) =
                    self.fill_line(paragraph, &cursor, axes, own_indent, &mut limits);
                if let Some(ellipsis) = &ellipsis {
                    line.end_with(ellipsis.clone(), paragraph, own_indent);
                }
                let bounds = now.get();
                let is_narrow = bounds != (left, right);
                let is_over = is_narrow
                    && line.width > bounds.1 - bounds.0
                    && line.width + line.hanging - self.tail(paragraph, &line)
                        > bounds.1 - bounds.0;
                if is_over
                    && !line.is_empty
                    && let Some(lower) = flow.next_line_room(start)
                {
                    start = lower;
                    height = Len::ZERO;
                    continue;
                }
                let made = self.make_line(id, paragraph, &line, own_indent, bounds, room);
                let own = made.fragment.logical(axes).block;
                let is_other = own > height || own < height && flow.is_beside_shape(start);
                if flow.has_floats() && !line.is_empty && is_other && tries < 50 {
                    let checked = flow.line_room(start, start + own, left, right);
                    if checked != bounds {
                        height = own;
                        continue;
                    }
                }
                break (line, next, made);
            };
            self.is_first.set(false);
            let is_block = line
                .items
                .iter()
                .any(|part| matches!(paragraph.items[part.item].kind, ItemKind::Block));
            if is_block {
                let part = line.items.last().expect("it has a block");
                let block = paragraph.items[part.item].id;
                let depth = line
                    .items
                    .iter()
                    .map(|part| match paragraph.items[part.item].kind {
                        ItemKind::Open => 1,
                        ItemKind::Close => -1,
                        _ => 0,
                    });
                if depth.sum::<i32>() > 0 {
                    let start = flow.start_of_float(flow.next());
                    filling.add(made.left, start, made.fragment, false);
                }
                let above = flow.cursor;
                self.fill_child(id, block, room, flow, filling);
                follows_block |= flow.cursor > above;
            } else if line.is_empty {
                let start = flow.start_of_float(flow.next());
                filling.add_float(Logical::new(made.left, start), made.fragment, was_hiding);
            } else {
                self.arrive(flow);
                was_hiding |= flow.is_hiding();
                if flow.is_over() {
                    break;
                }
                let mut height = made.fragment.logical(axes).block;
                let shift = start - flow.next();
                flow.commit();
                flow.cursor += shift;
                if force == Some(tops.len()) {
                    flow.force_break();
                }
                let is_final = next.item >= usual.items.len()
                    || next.item == cursor.item
                        && next.at == cursor.at
                        && next.item + 1 >= usual.items.len();
                if is_final {
                    flow.make_last_room(height);
                } else {
                    flow.make_room(height);
                }
                tops.push(flow.cursor);
                let baseline = made.fragment.baseline.unwrap_or_default();
                let following =
                    next.item + usize::from(next.item == cursor.item && next.at == cursor.at);
                let mut top = flow.cursor;
                if is_first && !follows_block {
                    let cut = self.text_box_trim(id, baseline, false, styled.is_some());
                    top = top - cut;
                    height = height - cut;
                }
                if following >= usual.items.len() || is_clamped {
                    let below = made.fragment.logical(axes).block - baseline;
                    height = height - self.text_box_trim(id, below, true, styled.is_some());
                }
                filling.add_shown(made.left, top, made.fragment, was_hiding);
                flow.cursor += height;
                is_first = false;
            }
            for (out, at, edges) in made.outs {
                let start = if is_block || line.is_empty {
                    flow.start_of_float(flow.next())
                } else {
                    start
                };
                filling.add_out(at.inline, start + at.block, out, edges);
            }
            for child in later {
                placed.push(child);
                let start = flow.start_of_float(flow.next());
                self.fill_float(child, axes, room, start, flow, filling);
            }
            if !is_block && !line.is_empty {
                flow.depart(true, was_hiding);
            }
            after_break = line.is_last;
            let is_stuck = next.item == cursor.item && next.at == cursor.at;
            if is_stuck && ellipsis.is_none() {
                cursor.item += 1;
                cursor.at = 0;
            } else {
                cursor = next;
                while !usual.text.is_char_boundary(cursor.at as usize) {
                    cursor.at += 1;
                }
            }
        }
        tops
    }

    /// Returns where a box would be in a line if it was not placed.
    pub fn static_place(&self, id: BoxId, child: BoxId, at: Len, room: &Room) -> (Len, Edge) {
        let axes = self.axes(id);
        let is_inline = self.tree[child].is(flag::WAS_INLINE);
        let (start, _) = static_edge(Word::START, axes, room);
        let empty = Room {
            left: if is_inline { at } else { start },
            width: Len::ZERO,
            height: None,
        };
        static_edge(self.static_word(child, Word::START, axes), axes, &empty)
    }
}

/// Returns how many bytes the first letter of a text has.
fn first_letter(text: &str) -> u32 {
    let mut end = text.len();
    unicode::segment::graphemes(text, |at| {
        if at > 0 {
            end = end.min(at);
        }
    });
    end as u32
}

impl Engine<'_> {
    /// Reports whether a box is an anonymous block that something of its block
    /// comes before, so that its first line is not the first of that block.
    fn follows_sibling(&self, id: BoxId) -> bool {
        let own = &self.tree[id];
        own.is(flag::ANONYMOUS)
            && matches!(self.tree[own.parent].kind, Kind::Block)
            && self.tree[own.parent].children.first() != Some(&id)
    }
}

/// Reports whether a line that starts at byte `at` of an item is the first one
/// or comes after a forced break.
fn follows_break(paragraph: &Paragraph, number: usize, at: u32) -> bool {
    let item = &paragraph.items[number];
    let before = &paragraph.text[item.start as usize..at as usize];
    if !before.trim_start_matches(' ').is_empty() {
        return false;
    }
    let earlier = paragraph.items[..number].iter().rev();
    let mut seen = earlier.filter(|other| {
        !matches!(
            other.kind,
            ItemKind::Open | ItemKind::Close | ItemKind::Out | ItemKind::Float
        )
    });
    seen.next()
        .is_none_or(|other| matches!(other.kind, ItemKind::Newline))
}

/// Reads `text-indent`: how far, whether other lines are moved instead and
/// whether that is after each end of a line.
fn indent_of(style: &Style, base: Option<Len>) -> (Len, bool, bool) {
    let value = style.get(Property::TEXT_INDENT);
    if *value == Value::ZERO {
        return (Len::ZERO, false, false);
    }
    let items = value.items();
    let size = items
        .iter()
        .find_map(|item| length(item, Some(base.unwrap_or_default())));
    let has = |word: Word| items.iter().any(|item| item.is(word));
    (
        size.unwrap_or_default(),
        has(Word::HANGING),
        has(Word::EACH_LINE),
    )
}

/// Returns the space a style puts after letters and words.
pub fn spacing_of(style: &Style, set: &FontSet) -> Spacing {
    let read = |property: Property| match style.get(property) {
        Value::Word(_) => 0.0,
        value => value.resolve(f64::from(set.size)).unwrap_or(0.0) as f32,
    };
    Spacing {
        letter: read(Property::LETTER_SPACING),
        word: read(Property::WORD_SPACING),
        trims: style.word(Property::TEXT_SPACING_TRIM) != Word::SPACE_ALL,
    }
}

/// Returns how letters run in a line.
fn direction_of(style: &Style, axes: Axes, level: u8) -> Direction {
    let is_mixed = axes.is_vertical
        && matches!(
            style.word(Property::WRITING_MODE),
            Word::VERTICAL_RL | Word::VERTICAL_LR
        );
    if is_mixed {
        match style.word(Property::TEXT_ORIENTATION) {
            Word::UPRIGHT => return Direction::DownUpright,
            Word::SIDEWAYS => {}
            _ if level % 2 == 0 => return Direction::Down,
            _ => {}
        }
    }
    if level % 2 == 1 {
        Direction::Left
    } else {
        Direction::Right
    }
}

/// Reports whether the base lines of a style go through the middle of letters.
pub fn is_central(style: &Style) -> bool {
    matches!(
        style.word(Property::WRITING_MODE),
        Word::VERTICAL_RL | Word::VERTICAL_LR
    ) && style.word(Property::TEXT_ORIENTATION) != Word::SIDEWAYS
}

/// Returns the letters of all other fonts of a text.
pub fn other_fonts(run: &Run) -> Option<(Len, Len)> {
    run.others
}
