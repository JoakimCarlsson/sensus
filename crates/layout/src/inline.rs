//! Lines: the text and boxes of a block one after the other, and where lines
//! end.

use crate::autospace;
use crate::block::{Filling, Flow, Room, static_edge};
use crate::ellipsis::Ellipsis;
use crate::engine::{Engine, Range, length};
use crate::fit::Fit;
use crate::fonts::{FontSet, Used};
use crate::fragment::{Edge, Fragment};
use crate::geometry::{Axes, Edges, Len, Logical};
use crate::hanging::Hanging;
use crate::hyphenate::Parting;
use crate::line::runs_left;
use crate::reluctance::Reluctance;
use crate::runs::Wanted;
use crate::shaping::{Direction, Piece, Shaped, Spacing, Trims, is_joined};
use crate::tree::{BoxId, Kind, Source, flag};
use crate::white_space::{Discards, is_white};
use css::style::Style;
use css::value::Value;
use css::{Property, Word};
use dom::NodeRef;
use std::rc::Rc;
use unicode::{JoiningType, LineRules, Strictness, WordBreak, bidi, joining_type};

/// A part of a text with letters of another font than the first.
#[derive(Clone, Copy, Debug)]
struct OtherFont {
    /// The byte of its first letter.
    first: u32,
    /// The byte of its last letter.
    last: u32,
    /// How far its letters go up and down.
    sizes: (Len, Len),
}

impl OtherFont {
    /// Notes where the glyphs of a piece are from.
    fn of(piece: &Piece) -> OtherFont {
        let ends = [piece.glyphs.first(), piece.glyphs.last()];
        let ends = ends.map(|glyph| glyph.map_or(0, |glyph| glyph.cluster));
        OtherFont {
            first: ends[0].min(ends[1]),
            last: ends[0].max(ends[1]),
            sizes: (
                Len::px(piece.used.ascent.into()),
                Len::px(piece.used.descent.into()),
            ),
        }
    }
}

/// Glyphs of a text with where each letter ends.
#[derive(Debug)]
pub struct Run {
    /// The glyphs, whose clusters are bytes of the item.
    pub shaped: Shaped,
    /// The first bytes of clusters with the width before them, in the order of
    /// the text.
    stops: Vec<(u32, f32)>,
    /// The parts that are of other fonts than the first, in the order of the text.
    others: Vec<OtherFont>,
    /// Whether no letter moves the next one back.
    is_growing: bool,
    /// The space after the last letter, if that is not the one after the others.
    tail: Option<Len>,
    /// The bytes before which there is space between an ideograph and another
    /// letter, which a line that ends there goes without, and how wide it is.
    gaps: Option<(Rc<[u32]>, f32)>,
}

impl Run {
    /// Collects where letters are.
    pub(crate) fn new(shaped: Shaped, first: &Rc<Used>) -> Run {
        let count = shaped.pieces.iter().map(|piece| piece.glyphs.len()).sum();
        let mut widths: Vec<(u32, f32)> = Vec::with_capacity(count);
        let mut others = Vec::new();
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
            if !Rc::ptr_eq(&piece.used, first) && !piece.glyphs.is_empty() {
                others.push(OtherFont::of(piece));
            }
        }
        if !is_sorted {
            widths.sort_by_key(|(cluster, _)| *cluster);
            others.sort_by_key(|own| own.first);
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
            tail: None,
            gaps: None,
        }
    }

    /// Returns the glyphs with the space that is before some bytes noted.
    fn with_gaps(mut self, gaps: Option<(Rc<[u32]>, f32)>) -> Run {
        self.gaps = gaps;
        self
    }

    /// Returns the glyphs with what is noted about those of another run of the
    /// same text.
    fn noted_like(self, other: &Run) -> Run {
        Run {
            tail: other.tail,
            gaps: other.gaps.clone(),
            ..self
        }
    }

    /// Returns how much narrower the text before a byte is if a line ends
    /// there.
    fn gap(&self, at: u32) -> Len {
        match &self.gaps {
            Some((places, amount)) if places.binary_search(&at).is_ok() => {
                Len::px(f64::from(*amount))
            }
            _ => Len::ZERO,
        }
    }

    /// Returns the letters that start from one byte on and before another one,
    /// each with the byte the next one starts at, if there is one.
    pub(crate) fn letters(
        &self,
        from: u32,
        to: u32,
    ) -> impl DoubleEndedIterator<Item = (u32, Option<u32>)> {
        let first = self.stops.partition_point(|(at, _)| *at < from);
        let last = self.stops.partition_point(|(at, _)| *at < to).max(first);
        (first..last).map(|number| {
            let next = self.stops.get(number + 1);
            (self.stops[number].0, next.map(|next| next.0))
        })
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
    /// The space between letters of different elements, where it is in neither.
    Gap(Len),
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
    /// Where each of those starts and whether it runs to the left.
    pub bases: Vec<(u32, bool)>,
    /// Whether it has the styles of a first line.
    pub is_first: bool,
    /// Whether all of the text is known to be ASCII.
    pub(crate) is_ascii: bool,
    /// Whether there are places where words may be parted with a hyphen.
    has_hyphens: bool,
    /// The ends of things that do not wrap in a box that does, where a line
    /// may end if nothing else helps, with whether that counts for the least
    /// width.
    seams: Vec<(u32, bool)>,
    /// Where a line may end because a space that wraps was collapsed into one
    /// before it that does not.
    openings: Vec<u32>,
    /// Whether there may be space after letters.
    has_spacing: bool,
    /// How many lines after each other may end with a hyphen, if that is
    /// limited.
    most_hyphens: Option<u32>,
    /// The styles of its boxes, by box, if their letters have another size than
    /// usual.
    pub styles: Vec<(BoxId, Rc<Style>)>,
    /// Where lines only end if they can end nowhere else.
    pub(crate) reluctance: Reluctance,
}

impl Paragraph {
    /// Returns whether the line may end before a byte if nothing else helps, and
    /// if so, whether that counts for the least width.
    fn seam(&self, at: u32) -> Option<bool> {
        if self.seams.is_empty() {
            return None;
        }
        let found = self.seams.binary_search_by_key(&at, |(end, _)| *end);
        found.ok().map(|place| self.seams[place].1)
    }

    /// Returns the style of a box if letters have another size than usual.
    pub fn style_of(&self, id: BoxId) -> Option<&Rc<Style>> {
        if self.styles.is_empty() {
            return None;
        }
        let found = self.styles.binary_search_by_key(&id.0, |(id, _)| id.0);
        found.ok().map(|at| &self.styles[at].1)
    }

    /// Returns a paragraph with a part of the text and the items in it, which
    /// are to be shaped again.
    pub(crate) fn part(&self, text: String, items: Vec<Item>, origins: Vec<Origin>) -> Paragraph {
        Paragraph {
            is_ascii: self.is_ascii || text.is_ascii(),
            text,
            items,
            origins,
            has_bidi: self.has_bidi,
            is_plain: self.is_plain,
            is_first: self.is_first,
            has_hyphens: self.has_hyphens,
            ..Paragraph::default()
        }
    }

    /// Reports whether a line can end before a byte.
    pub(crate) fn can_break(&self, at: usize) -> bool {
        self.breaks.get(at).is_none_or(|can_break| *can_break)
    }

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
        if self.has_hyphens || run.gaps.is_some() || start >= item.end {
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
pub(crate) struct Spaces {
    /// Whether several become one.
    pub(crate) collapses: bool,
    /// Whether the ends of lines are kept.
    keeps_breaks: bool,
    /// Whether lines end where they are full.
    wraps: bool,
}

/// Reports whether a character keeps a line from ending between it and a box
/// that is laid out as a whole. The no-break space does not.
/// A combining grapheme joiner is one too, as it was for Unicode until it
/// became a mark.
fn is_glue(c: char) -> bool {
    use unicode::LineClass::{GL, WJ, ZWJ};
    c == '\u{34f}' || c != '\u{a0}' && matches!(unicode::line_class(c), GL | WJ | ZWJ)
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
pub(crate) fn is_hanging_space(c: char) -> bool {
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
pub(crate) fn word_space(style: &Style) -> Option<char> {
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
pub(crate) fn spaces_of(style: &Style) -> Spaces {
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
            .any(|language| language.as_bytes().eq_ignore_ascii_case(&self.language))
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
                'I' if self.is_in(&["tr", "az"]) && after == Some('\u{307}') => out.push('i'),
                '\u{307}' if self.is_in(&["tr", "az"]) && before == Some('I') => {}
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
        タチツテトナニヌネノハヒフヘホマミムメモヤユヨラリルレロワン\u{3099}\u{309a}";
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
        '\u{ffa0}' => Some('\u{3164}'),
        '\u{ffa1}'..='\u{ffbe}' => char::from_u32(c as u32 - 0xffa1 + 0x3131),
        '\u{ffc2}'..='\u{ffc7}' => char::from_u32(c as u32 - 0xffc2 + 0x314f),
        '\u{ffca}'..='\u{ffcf}' => char::from_u32(c as u32 - 0xffca + 0x3155),
        '\u{ffd2}'..='\u{ffd7}' => char::from_u32(c as u32 - 0xffd2 + 0x315b),
        '\u{ffda}'..='\u{ffdc}' => char::from_u32(c as u32 - 0xffda + 0x3161),
        '\u{ffe8}' => Some('\u{2502}'),
        '\u{ffe9}'..='\u{ffec}' => char::from_u32(c as u32 - 0xffe9 + 0x2190),
        '\u{ffed}' => Some('\u{25a0}'),
        '\u{ffee}' => Some('\u{25cb}'),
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

/// Returns a text with the letters `text-transform` asks for. `before` is the
/// letter of the same word that is before the text, if there is one.
pub fn transformed(
    style: &Style,
    language: &str,
    text: String,
    mut before: Option<char>,
) -> String {
    let Some(transform) = Transform::of(style, language) else {
        return text;
    };
    let mut out = String::with_capacity(text.len());
    if transform.case == Word::MATH_AUTO {
        let mut chars = text.chars();
        return match (chars.next(), chars.next()) {
            (Some(c), None) => math_italic(c).to_string(),
            _ => text,
        };
    }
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
        '\u{1f80}'..='\u{1f87}' | '\u{1f90}'..='\u{1f97}' | '\u{1fa0}'..='\u{1fa7}' => {
            char::from_u32(c as u32 + 8)
        }
        '\u{1fb3}' | '\u{1fc3}' | '\u{1ff3}' => char::from_u32(c as u32 + 9),
        '\u{1f88}'..='\u{1f8f}'
        | '\u{1f98}'..='\u{1f9f}'
        | '\u{1fa8}'..='\u{1faf}'
        | '\u{1fbc}'
        | '\u{1fcc}'
        | '\u{1ffc}' => Some(c),
        _ => None,
    };
    let mut upper = c.to_uppercase();
    let first = special.or_else(|| upper.next());
    let rest: String = if special.is_some() {
        String::new()
    } else {
        upper.flat_map(char::to_lowercase).collect()
    };
    let is_greek = matches!(c, '\u{1f00}'..='\u{1fff}');
    let small = |c: char| {
        if is_greek && c == 'ι' { '\u{345}' } else { c }
    };
    let rest: Vec<char> = rest.chars().map(small).collect();
    first.into_iter().chain(rest)
}

/// What a character is to an end of a line beside it, which goes in text that is
/// written without spaces between words.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    /// A letter as wide as an ideograph or used with them, but not Hangul.
    Wide,
    /// Punctuation or a symbol like that.
    WideMark,
    /// Punctuation that is used with ideographs and with other letters.
    Mark,
    /// Anything else.
    Other,
}

impl Side {
    /// Returns what a character is.
    fn of(c: char) -> Side {
        if c.is_ascii() {
            return Side::Other;
        }
        let category = unicode::category(c);
        let is_mark = category != unicode::Category::CurrencySymbol
            && category.short_name().starts_with(['P', 'S']);
        if c < '\u{2e80}' {
            let is_shared = is_mark && !matches!(c, '\u{ab}' | '\u{bb}' | '\u{2010}'..='\u{2012}');
            return if is_shared { Side::Mark } else { Side::Other };
        }
        if !unicode::is_east_asian(c) || unicode::script(c).code() == "Hang" {
            Side::Other
        } else if c == '\u{3000}' || is_mark && c <= '\u{ffff}' {
            Side::WideMark
        } else {
            Side::Wide
        }
    }
}

/// Reports whether a character only says something of the direction of text, so
/// that spaces at both of its sides are next to each other.
fn is_direction_mark(c: char) -> bool {
    matches!(
        c,
        '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'
            ..='\u{202e}' | '\u{2066}'..='\u{2069}'
    )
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
    /// Whether that last space is in text that does not wrap.
    is_space_bound: bool,
    /// Whether some element changes the direction of text.
    has_marks: bool,
    /// The language of texts in the element that was asked about last.
    language: (Option<NodeRef>, Rc<str>),
    /// Where ideographic spaces stand for places where words may be parted.
    instated: Vec<usize>,
    /// Whether white space is dropped until something else comes.
    skips: bool,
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
                let mark = self.word_mark(id);
                if let Some(mark) = mark {
                    self.made.text.push(mark);
                    self.text_item(id, start);
                }
                let after = self.made.text.len();
                self.item(ItemKind::Open, id, after);
                if word_space(&own.style).is_none() {
                    self.made.text.push('\u{200b}');
                }
                self.item(ItemKind::Close, id, self.made.text.len());
            }
            Kind::Inline | Kind::Ruby | Kind::RubyText => self.inline(id),
            _ if !own.is_inline_level() => {
                self.made.text.push('\n');
                self.item(ItemKind::Block, id, start);
                self.after_space = true;
                self.last_letter = None;
            }
            Kind::Block => {
                let trims = Discards::of(engine.style(id));
                self.trim_before(trims);
                self.atom(id, ItemKind::Atom);
                self.after_space |= trims.after;
            }
            _ => self.atom(id, ItemKind::Atom),
        }
    }

    /// Returns the space that stands for the place of a `wbr` element, if it has
    /// one, and notes that it is there.
    fn word_mark(&mut self, id: BoxId) -> Option<char> {
        let style = self.engine.style(id).clone();
        let space = word_space(&style)?;
        self.last_letter = None;
        if space != ' ' {
            self.instated.push(self.made.text.len());
            self.after_space = false;
            return Some(space);
        }
        let collapses = spaces_of(&style).collapses;
        if collapses && self.after_space {
            return None;
        }
        self.after_space = true;
        let transform = Transform::of(&style, "");
        let is_wide = transform.is_some_and(|transform| transform.is_wide);
        Some(if is_wide { '\u{3000}' } else { ' ' })
    }

    /// Takes the ideographic spaces at the ends of lines that always end there
    /// away again, which stand for places where words may be parted.
    fn drop_outer_spaces(&mut self) {
        let text = &mut self.made.text;
        for at in std::mem::take(&mut self.instated) {
            let after = at + '\u{3000}'.len_utf8();
            let is_first = at == 0 || text[..at].ends_with('\n');
            let is_last = after == text.len() || text[after..].starts_with('\n');
            if is_first || is_last {
                text.replace_range(at..after, "\u{200b}");
            }
        }
    }

    /// Adds an element in a line with what is in it.
    fn inline(&mut self, id: BoxId) {
        let engine = self.engine;
        let style = &engine.tree[id].style;
        let trims = Discards::of(style);
        self.trim_before(trims);
        let start = self.made.text.len();
        let marks = marks_of(style, true);
        self.has_marks |= !marks.0.is_empty();
        self.made.text.push_str(marks.0);
        self.item(ItemKind::Open, id, start);
        let skipped = self.skips;
        self.skips |= trims.inner;
        let inside = self.made.text.len();
        self.children(id);
        self.skips &= skipped;
        if trims.inner && engine.trim_inner_end(&mut self.made, inside) {
            self.after_space = false;
        }
        let start = self.made.text.len();
        self.made.text.push_str(marks.1);
        self.item(ItemKind::Close, id, start);
        self.after_space |= trims.after;
    }

    /// Drops the spaces before an element that asks for it.
    fn trim_before(&mut self, trims: Discards) {
        if trims.before && self.after_space && self.engine.trim_before(&mut self.made) {
            self.after_space = false;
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
        if self.skips {
            next = text.len() - text.trim_start_matches(is_white).len();
            self.skips = next == text.len();
        }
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
                Some(space) if c == '\u{200b}' => {
                    if space != ' ' {
                        self.instated.push(self.made.text.len());
                    }
                    space
                }
                _ => c,
            };
            let from = self.made.text.len();
            match c {
                '\n' | ' ' | '\t' | '\r' if spaces.collapses => {
                    let mut end = at + 1;
                    let mut has_break = matches!(c, '\n');
                    while let Some(byte) = bytes.get(end)
                        && matches!(byte, b' ' | b'\t' | b'\n' | b'\r')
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
                        if self.is_space_bound && spaces.wraps {
                            self.made.openings.push(from as u32);
                        }
                        continue;
                    }
                    if has_break && self.joins_lines(&text[end..], node) {
                        continue;
                    }
                    let is_wide = transform.is_some_and(|transform| transform.is_wide);
                    self.made.text.push(if is_wide { '\u{3000}' } else { ' ' });
                    self.origin(node, from, first + at);
                    self.after_space = true;
                    self.is_space_bound = !spaces.wraps;
                    self.last_letter = None;
                }
                '\n' if spaces.keeps_breaks => {
                    start = self.newline(id, start, node, first + at);
                }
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
                '\n' | '\t' | '\r' => {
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
        let is_blank = |byte: u8| matches!(byte, b' ' | b'\t' | b'\n' | b'\r');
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
        let last = copied.chars().next_back();
        self.after_space = last.is_some_and(is_direction_mark) && {
            let rest = copied.trim_end_matches(is_direction_mark);
            collapses && (rest.ends_with(' ') || rest.is_empty() && self.after_space)
        };
        self.last_letter = last.filter(|c| *c != ' ');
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
    /// languages without spaces between words. `node` is where the text is from.
    fn joins_lines(&mut self, after: &str, node: Option<NodeRef>) -> bool {
        let is_seen = |c: &char| *c == '\u{200b}' || !font::is_ignorable(*c);
        let before = self.made.text.chars().rev().find(is_seen);
        let (Some(before), Some(after)) = (before, after.chars().find(is_seen)) else {
            return false;
        };
        if before.is_ascii() && after.is_ascii() {
            return false;
        }
        if before == '\u{200b}' || after == '\u{200b}' {
            return true;
        }
        let sides = [Side::of(before), Side::of(after)];
        let has = |wanted: Side| sides.contains(&wanted);
        if sides
            .iter()
            .all(|side| matches!(side, Side::Wide | Side::WideMark))
        {
            return true;
        }
        (has(Side::WideMark) || has(Side::Wide) && has(Side::Mark)) && is_cjk(&self.language(node))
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
            Word::MANUAL => WordBreak::Manual,
            Word::KEEP_HANGUL => WordBreak::KeepHangul,
            _ => WordBreak::Normal,
        },
        is_cjk,
        is_practical: true,
    }
}

/// Reports whether a language is written as Chinese or Japanese is. A script
/// that is named counts more than the language.
fn is_cjk(language: &str) -> bool {
    const SCRIPTS: [&str; 8] = [
        "Jpan", "Hrkt", "Hira", "Kana", "Hani", "Hans", "Hant", "Bopo",
    ];
    let mut parts = language.split('-');
    let first = parts.next().unwrap_or_default();
    let is_script = |part: &&str| part.len() == 4 && part.bytes().all(|c| c.is_ascii_alphabetic());
    let is_among = |names: &[&str], own: &str| names.iter().any(|it| it.eq_ignore_ascii_case(own));
    match parts.find(is_script) {
        Some(script) => is_among(&SCRIPTS, script),
        None => is_among(&["zh", "ja", "yue"], first),
    }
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
    pub(crate) item: usize,
    /// The byte in it.
    pub(crate) at: u32,
    /// The elements that are open.
    pub(crate) open: Rc<Vec<BoxId>>,
    /// How many lines right before it end with a hyphen.
    hyphens: u32,
}

impl Cursor {
    /// Returns the byte of the text it is at.
    pub(crate) fn byte(&self, paragraph: &Paragraph) -> u32 {
        let item = paragraph.items.get(self.item);
        let first = item.map_or(paragraph.text.len() as u32, |item| item.start);
        first.max(self.at)
    }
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
    /// Whether it is spaces at the end of the line, which go with the direction
    /// of the paragraph rather than with their own.
    pub is_tail: bool,
}

impl LineItem {
    /// Returns how much wider the margins make a text. Marks that stick out at
    /// its start make it narrower.
    pub(crate) fn lead(&self) -> Len {
        self.margins.left + self.margins.right
    }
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
    /// How wide a mark at the end is that sticks out.
    pub hung: Len,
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
    /// The space between letters after each part and before what is seen at the
    /// right of it, which is not in the width of the part, and whether it is as
    /// wide as that in the part. It is empty if there is none.
    pub gaps: Vec<(Len, bool)>,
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
            self.hung = Len::ZERO;
            self.is_bare = true;
            self.gaps.clear();
        }
        self.is_empty = false;
        self.width += ellipsis.width;
        self.ellipsis = Some(ellipsis);
    }
}

/// The most lines that are made about equally long.
const MOST_BALANCED: usize = 6;

/// Where a text gets space between ideographs and other letters.
#[derive(Default, PartialEq)]
struct Autospaces {
    /// The bytes before which there is some.
    places: Vec<u32>,
    /// Whether there is some to the left of all of it.
    is_before: bool,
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
    /// How much lines avoid to end there.
    depth: u8,
}

/// Keeps a place where a line could end, unless the line avoids to end there
/// more than at the one that is known.
fn offer(known: &mut Option<Candidate>, paragraph: &Paragraph, mut place: Candidate) {
    place.depth = paragraph.reluctance.before(paragraph, &place.cursor);
    if known
        .as_ref()
        .is_none_or(|known| place.depth <= known.depth)
    {
        *known = Some(place);
    }
}

/// What a line is given while it is filled.
pub struct Limits<'f> {
    /// How wide it may be.
    pub width: Len,
    /// How far its start is from the start of the block, which tabs count from.
    pub start: Len,
    /// The content box of the block.
    pub room: Room,
    /// Places a box that floats, if there is room next to a line of some width.
    /// Returns how wide the line may be then and where it starts.
    pub float: &'f mut dyn FnMut(BoxId, Len, bool) -> Option<(Len, Len)>,
    /// Whether an ellipsis follows, so that what does not fit goes, even if a
    /// line cannot end there.
    pub is_cut: bool,
}

/// Lines that are to be about equally long.
struct Balance<'p> {
    /// The text.
    paragraph: &'p Paragraph,
    /// The text with the styles of the first line, if that is among them and
    /// has some.
    styled: Option<&'p Paragraph>,
    /// Where the first of the lines starts.
    from: &'p Cursor,
    /// How the lines run.
    axes: Axes,
    /// The content box of the block.
    room: &'p Room,
    /// How far the first line of the block is moved.
    indent: Len,
    /// How many lines count, if not all do. The last of them ends with an
    /// ellipsis.
    most: Option<usize>,
    /// How wide the ellipsis is.
    ellipsis: Len,
    /// Where the first of the lines is.
    top: Len,
    /// How high a line is taken to be.
    height: Len,
}

/// What lines are like that were made narrower.
struct Balanced {
    /// How many there are.
    lines: usize,
    /// Whether something sticks out or a word is broken.
    is_over: bool,
    /// Where the last one ends: the item and the byte.
    end: (usize, u32),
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
            is_space_bound: false,
            language: (None, "".into()),
            instated: Vec::new(),
            skips: false,
            empty: Rc::new(Run {
                shaped: Shaped::default(),
                stops: Vec::new(),
                others: Vec::new(),
                is_growing: true,
                tail: None,
                gaps: None,
            }),
        };
        let bidi_mode = style.word(Property::UNICODE_BIDI);
        let around = marks_of(&style, false);
        collector.has_marks |= !around.0.is_empty();
        collector.children(id);
        collector.drop_outer_spaces();
        let has_marks = collector.has_marks;
        let languages = collector.language.clone();
        let empty = collector.empty;
        let mut made = collector.made;
        if Discards::of(&style).inner {
            self.trim_block(&mut made);
        }
        self.space_phrases(&mut made, &empty);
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
        made.most_hyphens = match style.get(Property::HYPHENATE_LIMIT_LINES) {
            Value::Number(most) => Some(*most as u32),
            _ => None,
        };
        let home = self.tree[id].node;
        let home = (home, self.find_breaks(id, &mut made));
        self.shape_items(id, &mut made, languages, &home);
        made
    }

    /// Turns the text of a part of a paragraph of a block into glyphs.
    pub(crate) fn shape_part(&self, id: BoxId, made: &mut Paragraph) {
        let node = self.tree[id].node;
        let language = node.map(|node| self.language(node)).unwrap_or_default();
        self.shape_items(id, made, (None, "".into()), &(node, language));
    }

    /// Turns the text of the items of a block into glyphs. `languages` is a node
    /// with the language of text right in it, and `home` the node of the block
    /// with that of the block.
    fn shape_items(
        &self,
        id: BoxId,
        made: &mut Paragraph,
        mut languages: (Option<NodeRef>, Rc<str>),
        home: &(Option<NodeRef>, Rc<str>),
    ) {
        let style = self.style(id).clone();
        let may_space = !made.is_ascii && made.text.chars().any(|c| c >= autospace::FIRST);
        let axes = self.axes(id);
        let count = match style.word(Property::WRITING_MODE) {
            Word::VERTICAL_RL | Word::VERTICAL_LR if may_space => made.items.len(),
            _ => 0,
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
        let mut has_spacing = !is_unspaced(id);
        for at in 0..made.items.len() {
            let item = &made.items[at];
            if matches!(item.kind, ItemKind::Open) {
                has_spacing |= !is_unspaced(item.id);
            }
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
            let gaps = if may_space {
                self.autospaces(made, at, &unspaced, &languages.1)
            } else {
                Autospaces::default()
            };
            let joins = self.joins_across(made, at);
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
            } else if gaps == Autospaces::default() && joins == (false, false) {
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
                let size = style.get(Property::TEXT_AUTOSPACE_SIZE).number();
                let amount = style.font_size() as f32 * size.unwrap_or(0.125) as f32;
                autospace::apply(
                    &mut shaped,
                    &gaps.places,
                    amount,
                    direction == Direction::Left,
                );
                if gaps.is_before {
                    autospace::apply_before(&mut shaped, amount);
                }
                let is_noted = item.level % 2 == 0 && !gaps.places.is_empty();
                let noted = is_noted.then(|| (gaps.places.into(), amount));
                Rc::new(Run::new(shaped, &set.first()).with_gaps(noted))
            };
            has_spacing |= !is_unspaced(item.id) || !is_unspaced(self.tree[item.id].parent);
            made.items[at].kind = ItemKind::Text(run);
        }
        if has_spacing {
            made.has_spacing = true;
            if !made.has_bidi {
                self.space_items(made);
            }
        }
        self.kern_across(made);
    }

    /// Returns where the text of an item gets space between ideographs and other
    /// letters. `unspaced` are the items that get none.
    fn autospaces(
        &self,
        made: &Paragraph,
        at: usize,
        unspaced: &[usize],
        language: &str,
    ) -> Autospaces {
        let places_of = |at: usize| {
            let item = &made.items[at];
            let wanted = autospace::Wanted::of(self.style(item.id), language);
            let Some(wanted) = wanted.filter(|_| unspaced.binary_search(&at).is_err()) else {
                return Vec::new();
            };
            let range = (item.start as usize, item.end as usize);
            autospace::places(&made.text, range, wanted, |at| {
                unspaced.iter().any(|other| {
                    let other = &made.items[*other];
                    (other.start as usize..other.end as usize).contains(&at)
                })
            })
        };
        let mut gaps = Autospaces {
            places: places_of(at),
            is_before: false,
        };
        if !made.has_bidi {
            return gaps;
        }
        let item = &made.items[at];
        let is_text =
            |item: &&Item| matches!(item.kind, ItemKind::Text(_)) && item.end > item.start;
        let length = item.end - item.start;
        let after = made.items[at + 1..].iter().find(is_text);
        if gaps.places.last() == Some(&length)
            && let Some(after) = after.filter(|after| (after.level ^ item.level) & 1 == 1)
            && (item.level % 2 == 1 || item.level > after.level)
        {
            gaps.places.pop();
            gaps.is_before = item.level % 2 == 0;
        }
        let mut earlier = made.items[..at].iter();
        let before = earlier.rposition(|item| is_text(&item));
        if let Some(number) = before.filter(|_| item.level % 2 == 0)
            && let before = &made.items[number]
            && before.level % 2 == 1
            && places_of(number).last() == Some(&(before.end - before.start))
        {
            if before.level > item.level {
                gaps.is_before = true;
            } else if gaps.places.last() != Some(&length) {
                gaps.places.push(length);
            }
        }
        gaps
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
        let is_reversed = made.items[at].level % 2 == 1;
        let breaks = |item: &Item| match item.kind {
            ItemKind::Text(_) => false,
            ItemKind::Open | ItemKind::Close => self.stands_apart(item, is_reversed),
            _ => true,
        };
        let is_solid = |c: &char| joining_type(*c) != JoiningType::Transparent || *c >= '\u{2000}';
        let joins_next = |c: Option<char>| c.is_some_and(|c| joining_type(c).joins_next());
        let joins_last = |c: Option<char>| c.is_some_and(|c| joining_type(c).joins_last());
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

    /// Reports whether the start or end of an element keeps the letters beside
    /// it from being shaped as one text, which runs to the left if
    /// `is_reversed`.
    fn stands_apart(&self, item: &Item, is_reversed: bool) -> bool {
        let style = self.style(item.id);
        let isolates = matches!(
            style.word(Property::UNICODE_BIDI),
            Word::ISOLATE | Word::ISOLATE_OVERRIDE | Word::PLAINTEXT
        );
        let edges = self.inline_edges(item.id, self.axes(item.id), None);
        let is_left = matches!(item.kind, ItemKind::Open) != is_reversed;
        let side = if is_left { edges.left } else { edges.right };
        isolates || side != Len::ZERO || self.is_shifted(item)
    }

    /// Reports whether the element an item starts or ends moves its letters up or
    /// down.
    fn is_shifted(&self, item: &Item) -> bool {
        let align = self.style(item.id).get(Property::VERTICAL_ALIGN);
        !align.is(Word::BASELINE)
    }

    /// Moves letters of neighbouring texts as close as the font wants them.
    /// Texts of different elements are shaped one by one, so the kerning
    /// between the last letter of one and the first of the next is added here,
    /// unless an element with margins, borders or padding starts or ends
    /// between them.
    fn kern_across(&self, made: &mut Paragraph) {
        let mut before: Option<usize> = None;
        let mut joined: Option<(usize, usize)> = None;
        for at in 0..made.items.len() {
            match made.items[at].kind {
                ItemKind::Text(_) => {
                    let Some(first) = before.replace(at) else {
                        continue;
                    };
                    self.trim_pair(made, first, at);
                    let kern = self.kern_between(made, first, at);
                    if kern.is_nan() {
                        joined = Some((joined.map_or(first, |all| all.0), at));
                        continue;
                    }
                    if let Some(all) = joined.take() {
                        self.join_texts(made, all);
                    }
                    if kern != 0.0 {
                        self.kern_pair(made, first, kern);
                    }
                }
                ItemKind::Open | ItemKind::Close | ItemKind::Gap(_) => {}
                _ => {
                    before = None;
                    if let Some(all) = joined.take() {
                        self.join_texts(made, all);
                    }
                }
            }
        }
        if let Some(all) = joined {
            self.join_texts(made, all);
        }
    }

    /// Shapes the texts of a range of items as one, because the font has single
    /// glyphs for letters of more than one of them. Such a glyph belongs to the
    /// item its first letter is in.
    fn join_texts(&self, made: &mut Paragraph, (first, last): (usize, usize)) {
        let one = &made.items[first];
        let style = self.style(one.id);
        let set = self.book.set(style);
        let text = &made.text[one.start as usize..made.items[last].end as usize];
        let language = self.language_of(one.id);
        let direction = direction_of(style, self.axes(one.id), one.level);
        let spacing = spacing_of(style, &set);
        let joins = (
            self.joins_across(made, first).0,
            self.joins_across(made, last).1,
        );
        let whole = shape_joined(text, joins, |text| {
            set.shape(text, &language, direction, spacing)
        });
        let start = one.start;
        for item in &mut made.items[first..=last] {
            if let ItemKind::Text(run) = &mut item.kind {
                let own = whole.part(item.start - start, item.end - start);
                *run = Rc::new(Run::new(own, &set.first()));
            }
        }
    }

    /// Reports whether the element an item starts or ends has a margin, border or
    /// padding along lines there.
    fn has_edges(&self, item: &Item) -> bool {
        if !matches!(item.kind, ItemKind::Open | ItemKind::Close) {
            return false;
        }
        let style = self.style(item.id);
        let frame = self.frame(item.id, None);
        let is_open = matches!(item.kind, ItemKind::Open);
        let (margin, size) = if is_open != self.axes(item.id).is_reversed {
            (
                Property::MARGIN_LEFT,
                frame.border.left + frame.padding.left,
            )
        } else {
            (
                Property::MARGIN_RIGHT,
                frame.border.right + frame.padding.right,
            )
        };
        size != Len::ZERO || style.px(margin) != 0.0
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
            let ItemKind::Text(known) = &mut made.items[at].kind else {
                return;
            };
            *known = Rc::new(Run::new(shaped, &set.first()).noted_like(known));
        }
    }

    /// Returns the language of the text of a box.
    pub(crate) fn language_of(&self, id: BoxId) -> Rc<str> {
        let node = self.tree[id].node;
        let parent = node.and_then(|node| node.parent()).or(node);
        parent.map_or_else(Default::default, |parent| self.language(parent))
    }

    /// Returns the kerning between the texts of two items if they touch and have
    /// the same font, or not a number if letters of both become one glyph.
    fn kern_between(&self, made: &Paragraph, first: usize, second: usize) -> f32 {
        let (one, two) = (&made.items[first], &made.items[second]);
        let (ItemKind::Text(run), ItemKind::Text(next)) = (&one.kind, &two.kind) else {
            return 0.0;
        };
        let is_reversed = one.level % 2 == 1;
        if one.end != two.start
            || is_reversed != (two.level % 2 == 1)
            || is_reversed && (made.is_ascii || one.level != two.level)
        {
            return 0.0;
        }
        let (before, after) = (&run.shaped.pieces, &next.shaped.pieces);
        let ends = if is_reversed {
            (before.first(), after.last())
        } else {
            (before.last(), after.first())
        };
        let (Some(last), Some(head)) = ends else {
            return 0.0;
        };
        if !Rc::ptr_eq(&last.used, &head.used) || last.size != head.size {
            return 0.0;
        }
        let tail = made.text[one.start as usize..one.end as usize]
            .chars()
            .next_back();
        let lead = made.text[two.start as usize..two.end as usize]
            .chars()
            .next();
        let (Some(tail), Some(lead)) = (tail, lead) else {
            return 0.0;
        };
        let is_lam_alef =
            tail == '\u{644}' && matches!(lead, '\u{622}' | '\u{623}' | '\u{625}' | '\u{627}');
        if is_reversed && !is_lam_alef {
            return 0.0;
        }
        if lead == ' ' {
            let rest = made.text[two.start as usize..].trim_start_matches(' ');
            if rest.is_empty() || rest.starts_with('\n') {
                return 0.0;
            }
        }
        let style = self.style(one.id);
        let direction = direction_of(style, self.axes(one.id), one.level);
        if !matches!(direction, Direction::Right | Direction::Left) {
            return 0.0;
        }
        let set = self.book.set(style);
        if spacing_of(style, &set).letter != 0.0 {
            return 0.0;
        }
        let kern = if is_reversed {
            f32::NAN
        } else {
            set.kern((tail, lead))
        };
        let mut between = made.items[first + 1..second].iter();
        if kern == 0.0 || between.any(|item| self.stands_apart(item, is_reversed)) {
            return 0.0;
        }
        let has_same_fonts = || {
            let other = self.style(two.id);
            Rc::ptr_eq(&set, &self.book.set(other)) && spacing_of(other, &set).letter == 0.0
        };
        if kern.is_nan() && !has_same_fonts() {
            return 0.0;
        }
        kern
    }

    /// Adds kerning to the last glyph of an item that runs to the right.
    fn kern_pair(&self, made: &mut Paragraph, first: usize, kern: f32) {
        let set = self.book.set(self.style(made.items[first].id));
        let ItemKind::Text(run) = &mut made.items[first].kind else {
            return;
        };
        let mut shaped = run.shaped.clone();
        shaped.width += kern;
        if let Some(piece) = shaped.pieces.last_mut() {
            piece.width += kern;
            if let Some(glyph) = piece.glyphs.last_mut() {
                glyph.advance += kern;
            }
        }
        *run = Rc::new(Run::new(shaped, &set.first()).noted_like(run));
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

    /// Returns the space that is taken off the last letter of a line if that is
    /// before byte `end` of an item.
    fn trailing_at(&self, paragraph: &Paragraph, item: &Item, run: &Run, end: u32) -> Len {
        if let Some(tail) = run.tail
            && end >= item.end - item.start
        {
            return tail;
        }
        let spacing = self.trailing_spacing(item.id);
        if spacing == Len::ZERO || paragraph.is_ascii {
            return spacing;
        }
        let end = if end == 0 { item.end } else { item.start + end };
        let text = &paragraph.text[item.start as usize..end as usize];
        let is_letter = |c: &char| !is_hanging_space(*c) && !unicode::category(*c).is_mark();
        let last = text.chars().rev().find(is_letter);
        if last.is_some_and(is_joined) {
            Len::ZERO
        } else {
            spacing
        }
    }

    /// Settles the space between letters of a line in which text runs to the left.
    /// Letters of different texts that are seen next to each other get that of
    /// the innermost box that holds both, in neither of them, and the last one
    /// at the right has none. Returns how much shorter all is than it was.
    fn space_visually(&self, paragraph: &Paragraph, line: &mut Line) -> Len {
        let is_blank = |part: &LineItem| {
            let text = &paragraph.text[part.start as usize..part.end as usize];
            match &paragraph.items[part.item].kind {
                ItemKind::Text(_) => text.chars().all(is_hanging_space),
                _ => part.fragment.is_none(),
            }
        };
        let count = line.items.iter().rposition(|part| !is_blank(part));
        let is_letter = |at: &usize| {
            let part = &line.items[*at];
            let is_text = matches!(paragraph.items[part.item].kind, ItemKind::Text(_));
            part.fragment.is_some() || is_text && part.width != Len::ZERO
        };
        let parts: Vec<usize> = (0..count.map_or(0, |last| last + 1))
            .filter(is_letter)
            .collect();
        let item_of = |at: usize| &paragraph.items[line.items[at].item];
        let levels: Vec<u8> = parts.iter().map(|at| item_of(*at).level).collect();
        let order = bidi::visual_order(&levels);
        let mut gaps = vec![(Len::ZERO, false); line.items.len()];
        let mut taken = Vec::with_capacity(order.len());
        let mut shorter = Len::ZERO;
        for (number, place) in order.iter().enumerate() {
            let at = parts[*place];
            let item = item_of(at);
            let own = self.right_space(paragraph, &line.items[at]);
            let is_box = line.items[at].fragment.is_some();
            let next = order.get(number + 1).map(|place| parts[*place]);
            let is_solid = !is_box && own == Len::ZERO && self.letter_spacing(item.id) != Len::ZERO;
            let next =
                next.filter(|next| !is_solid && !(is_box && line.items[*next].fragment.is_some()));
            if let Some(next) = next {
                let around = self.box_around(item.id, item_of(next).id);
                let common = self.trailing_spacing(around);
                gaps[at] = (common, !is_box && common == own);
            }
            shorter += own - gaps[at].0;
            taken.push((at, own));
        }
        for (at, own) in taken {
            line.items[at].width -= own;
        }
        if gaps.iter().any(|(gap, _)| *gap != Len::ZERO) {
            line.gaps = gaps;
        }
        shorter
    }

    /// Returns the space at the right of the letter that is furthest to the right
    /// in a part of a line.
    fn right_space(&self, paragraph: &Paragraph, part: &LineItem) -> Len {
        let item = &paragraph.items[part.item];
        let ItemKind::Text(_) = item.kind else {
            return Len::ZERO;
        };
        let is_reversed = item.level % 2 == 1;
        let spacing = self.trailing_spacing(item.id);
        if spacing == Len::ZERO || part.has_hyphen && !is_reversed {
            return Len::ZERO;
        }
        let text = &paragraph.text[part.start as usize..part.end as usize];
        let is_letter = |c: &char| !unicode::category(*c).is_mark();
        let letter = if is_reversed {
            text.chars().find(is_letter)
        } else {
            text.chars().rev().find(is_letter)
        };
        if letter.is_some_and(is_joined) {
            Len::ZERO
        } else {
            spacing
        }
    }

    /// Makes the space between letters of different elements that of the
    /// innermost box that holds both.
    fn space_items(&self, made: &mut Paragraph) {
        let mut gaps = Vec::new();
        for at in 0..made.items.len() {
            let is_letter = match &made.items[at].kind {
                ItemKind::Text(_) => is_seen(made, at),
                ItemKind::Atom => true,
                _ => false,
            };
            if is_letter {
                gaps.extend(self.space_after(made, at));
            }
        }
        for (at, gap) in gaps.into_iter().rev() {
            made.items.insert(at, gap);
            made.reluctance.follow_item(at);
        }
    }

    /// Takes the space off the last letter of a text if nothing but ends of
    /// elements follows, of which some have a width, so that they are next to the
    /// letter. `end` is the place after them.
    fn drop_last_space(&self, made: &mut Paragraph, at: usize, end: usize) {
        let item = &made.items[at];
        let ItemKind::Text(run) = &item.kind else {
            return;
        };
        let own = self.letter_spacing(item.id);
        let mut edges = made.items[at + 1..end].iter();
        let is_edge = |item: &Item| matches!(item.kind, ItemKind::Open | ItemKind::Close);
        if own == Len::ZERO
            || item.level % 2 == 1
            || !edges.any(|item| is_edge(item) && self.has_edges(item))
        {
            return;
        }
        let run = self.with_tail(made, item, run, Len::ZERO);
        made.items[at].kind = ItemKind::Text(run);
    }

    /// Returns the glyphs of an item with `tail` as the space after the last
    /// letter.
    fn with_tail(&self, made: &Paragraph, item: &Item, run: &Run, tail: Len) -> Rc<Run> {
        let text = &made.text[item.start as usize..item.end as usize];
        let own = self.letter_spacing(item.id);
        let mut shaped = run.shaped.clone();
        shaped.widen_last(text, (tail - own).to_f32());
        let set = self.book.set(self.style(item.id));
        let mut run = Run::new(shaped, &set.first()).noted_like(run);
        run.tail = Some(tail);
        Rc::new(run)
    }

    /// Sets the space after the last letter of an item, which is a text or a box
    /// that counts as a letter, if another one follows. If the space is in
    /// neither element, it is returned as an item with where to put that.
    fn space_after(&self, made: &mut Paragraph, at: usize) -> Option<(usize, Item)> {
        let item = &made.items[at];
        let mut has_close = false;
        let mut place = at + 1;
        let next = loop {
            let Some(next) = made.items.get(place) else {
                self.drop_last_space(made, at, place);
                return None;
            };
            match next.kind {
                ItemKind::Close => has_close = true,
                ItemKind::Open | ItemKind::Out | ItemKind::Float => {}
                ItemKind::Text(_) if !is_seen(made, place) => {}
                ItemKind::Text(_) | ItemKind::Atom => break next,
                _ => return None,
            }
            place += 1;
        };
        let is_box = matches!(item.kind, ItemKind::Atom);
        let is_ruby = |item: &Item| self.tree[item.id].is(flag::RUBY_COLUMN);
        if is_box && matches!(next.kind, ItemKind::Atom)
            || item.level % 2 == 1
            || next.level % 2 == 1
            || is_ruby(item)
            || is_ruby(next)
        {
            return None;
        }
        let own = if is_box {
            Len::ZERO
        } else {
            self.letter_spacing(item.id)
        };
        let around = self.box_around(item.id, next.id);
        let common = self.letter_spacing(around);
        let has_edges = || {
            let mut between = made.items[at + 1..place].iter();
            between.any(|item| {
                matches!(item.kind, ItemKind::Open | ItemKind::Close) && self.has_edges(item)
            })
        };
        if own == common && common == Len::ZERO {
            return None;
        }
        let is_apart = is_box || has_close && (own != common || has_edges());
        if own == common && !is_apart {
            return None;
        }
        let tail = if is_apart { Len::ZERO } else { common };
        let level = item.level;
        if let ItemKind::Text(run) = &item.kind {
            let run = self.with_tail(made, item, run, tail);
            made.items[at].kind = ItemKind::Text(run);
        }
        if !is_apart || common == Len::ZERO {
            return None;
        }
        while matches!(made.items[place - 1].kind, ItemKind::Open) {
            place -= 1;
        }
        let start = made.items[place].start;
        let gap = Item {
            kind: ItemKind::Gap(common),
            id: around,
            start,
            end: start,
            level,
        };
        Some((place, gap))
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

    /// Finds the levels of directions and splits items where they change. Of
    /// paragraphs that find their direction by themselves, those without any
    /// letters run to the right, and empty ones are like the one before.
    fn split_levels(&self, made: &mut Paragraph, is_reversed: bool, mark: &str) {
        let mut levels: Vec<(u32, u8)> = Vec::new();
        let mut start = 0;
        let mut last = u8::from(is_reversed);
        for part in made.text.split_inclusive('\n') {
            let base = if made.is_plain {
                let usual = if part.trim().is_empty() { last } else { 0 };
                bidi::first_direction(part).unwrap_or(usual)
            } else {
                last
            };
            if made.is_plain {
                made.bases.push((start as u32, base == 1));
                last = base;
            }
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
        let mut has_unwrapped = !spaces_of(self.style(id)).wraps;
        let (mut avoids, mut has_phrases) = (false, false);
        for item in &made.items {
            let (start, end) = (item.start as usize, item.end as usize);
            let style = self.style(item.id);
            match item.kind {
                ItemKind::Text(_) => {
                    has_phrases |= style.word(Property::WORD_BREAK) == Word::AUTO_PHRASE;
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
                    if spaces.wraps
                        && style.word(Property::WHITE_SPACE_COLLAPSE) == Word::BREAK_SPACES
                    {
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
                ItemKind::Open => avoids |= style.word(Property::WRAP_INSIDE) == Word::AVOID,
                _ => {}
            }
        }
        if has_unwrapped {
            self.join_unwrapped(made, &mut breaks);
            made.openings
                .iter()
                .for_each(|at| breaks[*at as usize] = true);
        }
        breaks[0] = false;
        made.breaks = breaks;
        if avoids || has_phrases {
            made.reluctance = self.find_reluctance(made, usual, avoids, has_phrases);
        }
        language
    }

    /// Settles whether lines end between things next to each other where some
    /// do not wrap: after a space if that wraps, and else if the innermost box
    /// around both does.
    fn join_unwrapped(&self, made: &mut Paragraph, breaks: &mut [bool]) {
        let mut before: Option<&Item> = None;
        for item in &made.items {
            if !matches!(
                item.kind,
                ItemKind::Text(_) | ItemKind::Atom | ItemKind::Tab
            ) {
                continue;
            }
            let Some(before) = before.replace(item) else {
                continue;
            };
            let after_space = made.text[..before.end as usize].ends_with(is_breaking_space);
            let around = self.style(self.box_around(before.id, item.id));
            let can_wrap = if after_space {
                spaces_of(self.style(before.id)).wraps
            } else {
                spaces_of(around).wraps
            };
            if !can_wrap {
                breaks[before.end as usize..=item.start as usize].fill(false);
            } else if !after_space && !breaks[item.start as usize] {
                let cuts = cuts_of(around);
                if cuts != Cuts::Never {
                    made.seams.push((before.end, cuts == Cuts::Anywhere));
                }
            }
        }
    }

    /// Returns the innermost box around two others.
    fn box_around(&self, one: BoxId, other: BoxId) -> BoxId {
        let mut around = self.tree[one].parent;
        if around == self.tree[other].parent {
            return around;
        }
        while around != BoxId::VIEW && !self.is_inside(other, around) {
            around = self.tree[around].parent;
        }
        around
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
        for (number, item) in paragraph.items.iter().enumerate() {
            let is_break =
                |at: u32| paragraph.breaks[at as usize] && !paragraph.reluctance.keeps(at);
            match &item.kind {
                ItemKind::Text(run) => {
                    let own = self.style(item.id);
                    let spaces = spaces_of(own);
                    let cuts = cuts_of(own) == Cuts::Anywhere && spaces.wraps;
                    let text = &paragraph.text[item.start as usize..item.end as usize];
                    let hanging = Hanging::of(own);
                    if hanging.is_some() {
                        let lead = self.first_hang(&paragraph, number, item.start);
                        word -= lead;
                        line -= lead;
                    }
                    let keeps_words = own.word(Property::WORD_BREAK) == Word::AUTO_PHRASE;
                    let parts = if spaces.wraps && self.parts_words(own) && !keeps_words {
                        self.word_parts(&paragraph, item, (item.start, item.end), false)
                    } else {
                        Vec::new()
                    };
                    let hyphen = if !parts.is_empty() || paragraph.has_hyphens {
                        self.hyphen_width(item)
                    } else {
                        Len::ZERO
                    };
                    let mut parts = parts.into_iter().map(|at| at - item.start).peekable();
                    let mut from = 0;
                    if is_break(item.start) {
                        range.min = range.min.max(word - trailing.0);
                        word = Len::ZERO;
                        trailing.0 = Len::ZERO;
                    }
                    let length = item.end - item.start;
                    let mut before = run.before(0);
                    let spacing = self.trailing_at(&paragraph, item, run, 0);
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
                        let spaced = if trimmed == 0 || part.ends_with('\u{ad}') {
                            Len::ZERO
                        } else if from + trimmed == length {
                            run.tail.unwrap_or(spacing)
                        } else {
                            spacing
                        };
                        let spaced = if is_trimmed {
                            spaced
                        } else {
                            spaced + run.gap(to)
                        };
                        tail += spaced;
                        if cuts {
                            let mut last = 0;
                            unicode::segment::graphemes(&part[..trimmed as usize], |at| {
                                let own = run.width(from + last, from + at as u32);
                                range.min = range.min.max(Len::above(own));
                                last = at as u32;
                            });
                            let own = run.width(from + last, from + trimmed);
                            range.min = range.min.max(Len::above(own) - spaced);
                            word = Len::ZERO;
                        } else {
                            let mut last = from;
                            while let Some(at) = parts.next_if(|at| *at < to) {
                                word += Len::above(run.width(last, at)) + hyphen;
                                range.min = range.min.max(word);
                                word = Len::ZERO;
                                last = at;
                            }
                            word += if last > from {
                                Len::above(run.width(last, to))
                            } else {
                                width
                            };
                            if part.ends_with('\u{ad}') {
                                word += hyphen;
                            }
                        }
                        let is_blank = trimmed == 0;
                        let hung = hanging.and_then(|_| {
                            self.end_hang(&paragraph, number, item.start + from + trimmed)
                        });
                        let hung = hung.filter(|_| trimmed > 0);
                        tail += hung.map_or(Len::ZERO, |own| own.width);
                        trailing.0 = if is_blank { trailing.0 + tail } else { tail };
                        line += width;
                        let fitting = hung.filter(|own| !own.always);
                        let fitting = fitting.map_or(Len::ZERO, |own| own.width);
                        let always = hung.filter(|own| own.always);
                        let always = always.map_or(Len::ZERO, |own| own.width);
                        let own_tail = if spaces.collapses {
                            tail - fitting
                        } else {
                            spaced + always
                        };
                        trailing.1 = if is_blank {
                            trailing.1 + own_tail
                        } else {
                            own_tail
                        };
                        let is_seam = to == length && paragraph.seam(item.end) == Some(true);
                        if is_seam || is_break(item.start + to) {
                            range.min = range.min.max(word - trailing.0);
                            word = Len::ZERO;
                            trailing.0 = Len::ZERO;
                        }
                        from = to;
                    }
                }
                ItemKind::Gap(gap) => {
                    word += *gap;
                    line += *gap;
                    trailing.0 += *gap;
                    trailing.1 += *gap;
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
            let next = Len((at.0.div_euclid(stop.0) + 1) * stop.0);
            let least = self.zero_width(id).half();
            if next - at < least { next + stop } else { next }
        })
    }

    /// Returns how far a `0` goes along lines. If no font that the style names
    /// has one, that is half the font size, or all of it in lines of upright
    /// letters that run down.
    fn zero_width(&self, id: BoxId) -> Len {
        let style = self.style(id);
        let set = self.book.set(style);
        if set.has_named('0') {
            let zero = set.find('0', "", false);
            let width = zero.font.width(zero.font.glyph('0')) * zero.scale();
            return Len::px(width.into());
        }
        let is_upright = direction_of(style, self.axes(id), 0) == Direction::DownUpright;
        let share = if is_upright { 1.0 } else { 0.5 };
        Len::px(style.font_size() * share)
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
        if matches!(trim, Word::SPACE_ALL | Word::TRIM_ALL) {
            return Len::ZERO;
        }
        let language = self.language_of(item.id);
        let own = match trim {
            Word::NORMAL | Word::AUTO => Some(self.book.set(self.style(item.id)).first()),
            _ => None,
        };
        let is_usual = own.is_none_or(|own| {
            let place = crate::punctuation::place_of(&run.shaped, at);
            place.is_some_and(|(piece, _)| Rc::ptr_eq(&run.shaped.pieces[piece].used, &own))
        });
        if !is_usual {
            return Len::ZERO;
        }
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
                ItemKind::Text(_)
                | ItemKind::Open
                | ItemKind::Close
                | ItemKind::Gap(_)
                | ItemKind::Newline => None,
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

    /// Lets a mark at the end of a line stick out or makes it narrower, if it
    /// asks for that.
    fn settle_end(&self, paragraph: &Paragraph, line: &mut Line, room: Len) {
        if !self.hang_end(paragraph, line, room) {
            self.trim_line_end(paragraph, line, room);
        }
    }

    /// Returns how much room the mark before a byte of an item leaves if it
    /// sticks out at the end of a line.
    fn hung_width(&self, paragraph: &Paragraph, number: usize, end: u32) -> Len {
        let hung = self.end_hang(paragraph, number, end);
        hung.map_or(Len::ZERO, |own| own.width)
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
        let mut seam: Option<Candidate> = None;
        let mut has_content = false;
        let mut is_full = false;
        line.is_last = true;
        let hyphens = std::mem::take(&mut cursor.hyphens);
        let can_hyphenate = paragraph.most_hyphens.is_none_or(|most| hyphens < most);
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
                is_tail: false,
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
                    let hung = if has_content {
                        Len::ZERO
                    } else {
                        self.first_hang(paragraph, cursor.item, start)
                    };
                    let lead = if hung > Len::ZERO { hung } else { lead };
                    if item.level % 2 == 1 {
                        part.margins.right = -lead;
                    } else {
                        part.margins.left = -lead;
                    }
                    line.items.push(part);
                    let from = run.before(start - item.start);
                    let width_to = |at: u32| Len::above(run.before(at - item.start) - from) - lead;
                    let spacing = self.trailing_at(paragraph, item, run, 0);
                    let has_spacing = spacing != Len::ZERO || run.tail.is_some();
                    let can_skip =
                        !has_spacing && !line.is_too_long && !paragraph.reluctance.has_phrases();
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
                        offer(
                            &mut candidate,
                            paragraph,
                            Candidate {
                                count: line.items.len(),
                                last: line.items.last().cloned(),
                                cursor: Cursor {
                                    item: cursor.item + usize::from(is_end),
                                    at: if is_end { 0 } else { at },
                                    open: cursor.open.clone(),
                                    hyphens: 0,
                                },
                                width,
                                depth: 0,
                            },
                        );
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
                            self.hyphen_width(item)
                        } else {
                            Len::ZERO
                        };
                        let gap = run.gap(at + shown - item.start);
                        let spaced = if shown == 0 {
                            Len::ZERO
                        } else if is_soft {
                            gap
                        } else if at + shown == item.end {
                            run.tail.unwrap_or(spacing) + gap
                        } else {
                            spacing + gap
                        };
                        let needed = before + width_to(at + shown) + hyphen - spaced;
                        let fits = needed <= limits.width
                            || shown == 0
                            || needed - self.end_trim(paragraph, item, run, at + shown)
                                <= limits.width
                            || needed - self.hung_width(paragraph, cursor.item, at + shown)
                                <= limits.width;
                        if !fits
                            && candidate.is_none()
                            && seam.is_some()
                            && !(spaces.wraps && cuts_of(style) != Cuts::Never)
                        {
                            candidate = seam.take();
                        }
                        let can_wrap = spaces.wraps || candidate.is_some() || limits.is_cut;
                        if !fits && can_wrap {
                            let parting = Parting {
                                from: candidate
                                    .as_ref()
                                    .map_or(0, |own| own.cursor.byte(paragraph)),
                                to,
                                room: limits.width,
                                indent,
                                is_forced: candidate.is_none() && cuts_of(style) == Cuts::Never,
                            };
                            let keeps_words = style.word(Property::WORD_BREAK) == Word::AUTO_PHRASE;
                            let depth = paragraph.reluctance.depth(cursor.item);
                            let can_part = candidate
                                .as_ref()
                                .is_none_or(|own| !keeps_words && depth <= own.depth);
                            if can_hyphenate
                                && can_part
                                && !limits.is_cut
                                && let Some(found) =
                                    self.part_word(paragraph, &mut line, &mut cursor, &parting)
                            {
                                width = found;
                                candidate = None;
                                has_content = true;
                                is_full = true;
                                break;
                            }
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
                        if paragraph.breaks[at as usize] && (!is_soft || can_hyphenate) {
                            if at == item.end {
                                cursor.item += 1;
                                cursor.at = 0;
                            }
                            let mut width = width;
                            let mut last = line.items.last().cloned();
                            if let Some(last) = &mut last {
                                if is_soft {
                                    last.has_hyphen = true;
                                }
                                let gap = run.gap(at - item.start);
                                last.width += hyphen - gap;
                                width += hyphen - gap;
                            }
                            offer(
                                &mut candidate,
                                paragraph,
                                Candidate {
                                    count: line.items.len(),
                                    last,
                                    cursor: cursor.clone(),
                                    width,
                                    depth: 0,
                                },
                            );
                            if at == item.end {
                                cursor.item -= 1;
                                cursor.at = at;
                            }
                            let ends = at == item.end && self.ends_line(paragraph, cursor.item + 1);
                            if line.is_too_long && !ends {
                                is_full = true;
                                break;
                            }
                        } else if at == item.end && paragraph.seam(at).is_some() {
                            seam = Some(Candidate {
                                count: line.items.len(),
                                last: line.items.last().cloned(),
                                cursor: Cursor {
                                    item: cursor.item + 1,
                                    at: 0,
                                    ..cursor.clone()
                                },
                                width,
                                depth: 0,
                            });
                        }
                    }
                    if is_full {
                        break;
                    }
                }
                ItemKind::Gap(gap) => {
                    if has_content {
                        part.width = *gap;
                        width += *gap;
                        line.items.push(part);
                    }
                }
                ItemKind::Tab => {
                    if let Some(next) = self.next_tab(item.id, width + limits.start) {
                        part.width = next - width - limits.start;
                    }
                    let style = self.style(item.id);
                    let wraps = spaces_of(style).wraps;
                    let hangs =
                        wraps && style.word(Property::WHITE_SPACE_COLLAPSE) != Word::BREAK_SPACES;
                    let can_end = candidate.is_some() && !hangs || limits.is_cut;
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
                        offer(
                            &mut candidate,
                            paragraph,
                            Candidate {
                                count: line.items.len(),
                                last: line.items.last().cloned(),
                                cursor: cursor.clone(),
                                width,
                                depth: 0,
                            },
                        );
                        cursor.item -= 1;
                    }
                }
                ItemKind::Newline => {
                    let hung = self.line_hang(paragraph, &line);
                    let hung = hung.map_or(Len::ZERO, |own| own.width);
                    let shown = width - self.tail(paragraph, &line) - hung;
                    if shown > limits.width && candidate.is_some() {
                        is_full = true;
                        break;
                    }
                    line.items.push(part);
                    cursor.item += 1;
                    cursor.at = 0;
                    self.finish_line(paragraph, &mut line, width, false, axes, limits);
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
                    let is_transformed = || word_space(self.style(item.id)).is_some();
                    let may_end = || spaces_of(self.style(item.id)).wraps || !is_transformed();
                    if matches!(self.tree[item.id].kind, Kind::WordBreak) && !is_open && may_end() {
                        cursor.item += 1;
                        offer(
                            &mut candidate,
                            paragraph,
                            Candidate {
                                count: line.items.len(),
                                last: line.items.last().cloned(),
                                cursor: cursor.clone(),
                                width,
                                depth: 0,
                            },
                        );
                        cursor.item -= 1;
                    }
                }
                ItemKind::Atom => {
                    if has_content && paragraph.breaks[item.start as usize] {
                        offer(
                            &mut candidate,
                            paragraph,
                            Candidate {
                                count: line.items.len(),
                                last: line.items.last().cloned(),
                                cursor: cursor.clone(),
                                width,
                                depth: 0,
                            },
                        );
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
                        candidate = candidate.or_else(|| seam.take());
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
                        offer(
                            &mut candidate,
                            paragraph,
                            Candidate {
                                count: line.items.len(),
                                last: line.items.last().cloned(),
                                cursor: cursor.clone(),
                                width,
                                depth: 0,
                            },
                        );
                        cursor.item -= 1;
                        if line.is_too_long {
                            is_full = true;
                            break;
                        }
                    }
                }
                ItemKind::Float => {
                    let own = width - self.tail(paragraph, &line);
                    if let Some((left, start)) = (limits.float)(item.id, own, has_content) {
                        (limits.width, limits.start) = (left, start);
                    }
                }
                ItemKind::Out => line.items.push(part),
                ItemKind::Block => {
                    if has_content || line.items.iter().any(|item| item.width != Len::ZERO) {
                        self.finish_line(paragraph, &mut line, width, false, axes, limits);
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
        self.finish_line(paragraph, &mut line, width, is_wrapped, axes, limits);
        if line.items.iter().rev().any(|part| part.has_hyphen) {
            cursor.hyphens = hyphens + 1;
        }
        (line, cursor)
    }

    /// Works out the width of a line once all is in it: what of its end sticks
    /// out or goes.
    fn finish_line(
        &self,
        paragraph: &Paragraph,
        line: &mut Line,
        width: Len,
        is_wrapped: bool,
        axes: Axes,
        limits: &Limits,
    ) {
        if paragraph.has_bidi && !limits.is_cut {
            let start = line.items.first().map_or(0, |part| part.start);
            self.split_tail(paragraph, line, runs_left(paragraph, start, axes).into());
        }
        self.end_line(paragraph, line, width, is_wrapped, limits.is_cut);
        if !is_wrapped && !limits.is_cut && line.width > limits.width {
            let tail = self.overflowing_spaces(paragraph, line);
            let tail = tail.min(line.width - limits.width);
            line.width -= tail;
            line.hanging += tail;
        }
        self.settle_end(paragraph, line, limits.width);
    }

    /// Parts the spaces at the end of a line from text that runs in another
    /// direction than the paragraph, because they go with that of the paragraph,
    /// whose level is `base`. Spaces that take up room as letters do stay.
    fn split_tail(&self, paragraph: &Paragraph, line: &mut Line, base: u8) {
        for at in (0..line.items.len()).rev() {
            let part = &mut line.items[at];
            let item = &paragraph.items[part.item];
            let is_other = item.level != base;
            match &item.kind {
                ItemKind::Text(run) if !part.has_hyphen => {
                    let style = self.style(item.id);
                    let text = &paragraph.text[part.start as usize..part.end as usize];
                    let shown = text.trim_end_matches(is_hanging_space).len();
                    if style.word(Property::WHITE_SPACE_COLLAPSE) == Word::BREAK_SPACES {
                        return;
                    }
                    if shown == 0 {
                        part.is_tail = is_other;
                        continue;
                    }
                    if shown < text.len() && is_other {
                        let mut tail = part.clone();
                        tail.start += shown as u32;
                        let (from, to) = (tail.start - item.start, tail.end - item.start);
                        tail.width = Len::above(run.width(from, to));
                        tail.margins = Edges::default();
                        tail.is_tail = true;
                        part.end = tail.start;
                        part.width -= tail.width;
                        line.items.insert(at + 1, tail);
                    }
                    return;
                }
                ItemKind::Tab => part.is_tail = is_other,
                ItemKind::Newline
                | ItemKind::Open
                | ItemKind::Close
                | ItemKind::Gap(_)
                | ItemKind::Out => {}
                _ => return,
            }
        }
    }

    /// Returns the width of the preserved spaces before a forced break that
    /// stick out of the line if there is no room for them.
    fn overflowing_spaces(&self, paragraph: &Paragraph, line: &Line) -> Len {
        let mut all = Len::ZERO;
        for part in line.items.iter().rev() {
            let item = &paragraph.items[part.item];
            if !matches!(item.kind, ItemKind::Text(_) | ItemKind::Tab) {
                if part.width == Len::ZERO && part.fragment.is_none() {
                    continue;
                }
                break;
            }
            let style = self.style(item.id);
            let spaces = spaces_of(style);
            let keeps = style.word(Property::WHITE_SPACE_COLLAPSE) == Word::BREAK_SPACES;
            if spaces.collapses || !spaces.wraps || keeps {
                break;
            }
            let ItemKind::Text(run) = &item.kind else {
                all += part.width;
                continue;
            };
            let text = &paragraph.text[part.start as usize..part.end as usize];
            let shown = text.trim_end_matches(is_hanging_space).len() as u32;
            let from = part.start - item.start;
            all += part.width - Len::above(run.width(from, from + shown));
            if shown > 0 {
                break;
            }
        }
        all
    }

    /// Adds the ends of elements that directly follow a line to it, and the empty
    /// elements between and after them.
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
        {
            let end = match item.kind {
                ItemKind::Close => cursor.item + 1,
                _ => match self.end_of_empty(paragraph, cursor.item) {
                    Some(end) => end,
                    None => break,
                },
            };
            for at in cursor.item..end {
                let item = &paragraph.items[at];
                let is_open = matches!(item.kind, ItemKind::Open);
                if !is_open && !matches!(item.kind, ItemKind::Close) {
                    continue;
                }
                let edges = self.inline_edges(item.id, axes, base);
                let is_left = is_open != self.axes(item.id).is_reversed;
                let own = if is_left { edges.left } else { edges.right };
                line.items.push(LineItem {
                    item: at,
                    start: item.start,
                    end: item.end,
                    width: own,
                    fragment: None,
                    margins: edges,
                    has_hyphen: false,
                    is_tail: false,
                });
                *width += own;
                let open = Rc::make_mut(&mut cursor.open);
                if is_open {
                    open.push(item.id);
                } else {
                    open.pop();
                }
            }
            cursor.item = end;
        }
    }

    /// Returns the place after an element that starts at a place if it has
    /// neither content nor margins, borders or padding.
    fn end_of_empty(&self, paragraph: &Paragraph, start: usize) -> Option<usize> {
        let mut depth = 0;
        for (at, item) in paragraph.items.iter().enumerate().skip(start) {
            match item.kind {
                ItemKind::Open | ItemKind::Close
                    if self.has_edges(item) || !matches!(self.tree[item.id].kind, Kind::Inline) =>
                {
                    return None;
                }
                ItemKind::Open => depth += 1,
                ItemKind::Close => depth -= 1,
                ItemKind::Text(_) if depth > 0 && item.start == item.end => {}
                _ => return None,
            }
            if depth == 0 {
                return Some(at + 1);
            }
        }
        None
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
                ItemKind::Text(_) if part.has_hyphen => break,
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
                    let own = Len::above(run.width(from, from + shown)) + part.lead();
                    tail += part.width - own;
                    if shown > 0 {
                        tail += self.trailing_at(paragraph, item, run, from + shown);
                        break;
                    }
                }
                ItemKind::Open | ItemKind::Close => {}
                ItemKind::Gap(_) => tail += part.width,
                _ if part.width == Len::ZERO => {}
                _ => break,
            }
        }
        tail
    }

    /// Returns a line again with the widths its text has in another paragraph,
    /// whose items are the parts of the line in order and whose letters are
    /// `scale` times as large as those the line was made with.
    pub(crate) fn measured(
        &self,
        paragraph: &Paragraph,
        line: &Line,
        scale: f64,
        indent: Len,
        room: Len,
    ) -> Line {
        let mut width = indent;
        let parts = line.items.iter().enumerate().map(|(number, part)| {
            let item = &paragraph.items[number];
            let mut part = LineItem {
                item: number,
                start: item.start,
                end: item.end,
                ..part.clone()
            };
            match &item.kind {
                ItemKind::Text(run) => {
                    part.margins.right = Len::px(part.margins.right.to_f64() * scale);
                    part.margins.left = Len::px(part.margins.left.to_f64() * scale);
                    part.width = Len::above(run.shaped.width) + part.lead();
                    if part.has_hyphen {
                        part.width += self.hyphen_width(item);
                    }
                }
                ItemKind::Tab => {
                    let next = self.next_tab(item.id, width);
                    part.width = next.map_or(part.width, |next| next - width);
                }
                _ => {}
            }
            width += part.width;
            part
        });
        let items = parts.collect();
        let mut made = Line {
            items,
            open: line.open.clone(),
            is_last: line.is_last,
            is_too_long: line.is_too_long,
            ..Line::default()
        };
        self.end_line(paragraph, &mut made, width, !line.is_last, false);
        self.settle_end(paragraph, &mut made, room);
        made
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
                        && part.lead() == Len::ZERO
                    {
                        if !part.has_hyphen {
                            trailing =
                                self.trailing_at(paragraph, item, run, part.end - item.start);
                        }
                        break;
                    }
                    let bare = text.trim_end_matches(is_hanging_space).len() as u32;
                    let from = part.start - item.start;
                    let width_to =
                        |to: u32| Len::above(run.width(from, to)) - run.gap(to) + part.lead();
                    let new = width_to(from + shown);
                    let others = new - width_to(from + bare);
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
                        trailing = self.trailing_at(paragraph, item, run, from + bare);
                        break;
                    }
                }
                ItemKind::Newline => {}
                ItemKind::Gap(_) => {
                    removed += part.width;
                    part.width = Len::ZERO;
                }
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
        if paragraph.has_spacing && paragraph.has_bidi {
            trailing = self.space_visually(paragraph, line);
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

    /// Returns how much narrower than their room the lines up to the next
    /// forced break are made so that all are about equally long without there
    /// being more of them. Texts of more than six lines stay as they are, as do
    /// those with more lines than are shown and those that would stick out or
    /// break inside words. `flow` tells the room beside floating boxes.
    fn balancing_shrink(&self, balance: &Balance, flow: &Flow) -> Len {
        if balance.most == Some(0) {
            return Len::ZERO;
        }
        let usual = self.balanced(balance, flow, Len::ZERO);
        let is_fitting = (2..=MOST_BALANCED).contains(&usual.lines) && !usual.is_over;
        if !is_fitting {
            return Len::ZERO;
        }
        let (mut narrow, mut wide) = (Len::ZERO, balance.room.width);
        while wide - narrow > Len::px(1.0) {
            let middle = narrow + (wide - narrow).half();
            let made = self.balanced(balance, flow, balance.room.width - middle);
            if made.lines > usual.lines || made.is_over || made.end != usual.end {
                narrow = middle;
            } else {
                wide = middle;
            }
        }
        balance.room.width - wide
    }

    /// Finds the lines of a text if each is a bit narrower than its room.
    fn balanced(&self, balance: &Balance, flow: &Flow, shrink: Len) -> Balanced {
        let (room, most) = (balance.room, balance.most);
        let (left, right) = (room.left, room.left + room.width);
        let mut cursor = balance.from.clone();
        let (mut lines, mut is_over) = (0, false);
        let mut top = balance.top;
        while cursor.item < balance.paragraph.items.len() && lines <= MOST_BALANCED {
            let is_first = lines == 0 && balance.from.item == 0 && balance.from.at == 0;
            let indent = if is_first { balance.indent } else { Len::ZERO };
            let is_cut = most == Some(lines + 1);
            let bounds = if flow.has_floats() {
                flow.line_room(top, top + balance.height, left, right)
            } else {
                (left, right)
            };
            let mut width = bounds.1 - bounds.0 - shrink;
            if is_cut {
                width -= balance.ellipsis;
            }
            let mut float = |_, _, _| None;
            let mut limits = Limits {
                width,
                start: Len::ZERO,
                room: *room,
                is_cut: is_cut && balance.ellipsis > Len::ZERO,
                float: &mut float,
            };
            let styled = balance.styled.filter(|_| lines == 0);
            let paragraph = styled.unwrap_or(balance.paragraph);
            self.is_first.set(styled.is_some());
            let (line, next) =
                self.fill_line(paragraph, &cursor, balance.axes, indent, &mut limits);
            self.is_first.set(false);
            if !line.is_empty {
                lines += 1;
                top += balance.height;
            }
            let has_hyphen = line.items.iter().any(|part| part.has_hyphen);
            let is_torn = next.at > 0 && !has_hyphen && !paragraph.breaks[next.at as usize];
            is_over |= line.width > width + shrink || is_torn && !limits.is_cut;
            let is_stuck = next.item == cursor.item && next.at == cursor.at;
            if is_stuck && !limits.is_cut {
                cursor.item += 1;
                cursor.at = 0;
            } else if !is_torn || !limits.is_cut {
                cursor = next;
            }
            if line.is_last || limits.is_cut || most == Some(lines) {
                break;
            }
        }
        Balanced {
            lines,
            is_over,
            end: (cursor.item, cursor.at),
        }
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
            start: Len::ZERO,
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

    /// Places the boxes that float before anything else of a line, so that it is
    /// known how much room there is beside them.
    fn place_leading_floats(
        &self,
        (paragraph, cursor): (&Paragraph, &Cursor),
        axes: Axes,
        room: &Room,
        flow: &mut Flow,
        filling: &mut Filling,
        placed: &mut Vec<BoxId>,
    ) {
        if cursor.at > 0 {
            return;
        }
        for item in &paragraph.items[cursor.item..] {
            match item.kind {
                ItemKind::Float if !placed.contains(&item.id) => {
                    placed.push(item.id);
                    let start = flow.next();
                    let start = flow.start_of_float(start);
                    self.fill_float(item.id, axes, room, start, flow, filling);
                }
                ItemKind::Float | ItemKind::Open | ItemKind::Out => {}
                _ => return,
            }
        }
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
        let fit = Fit::of(&style);
        let together = fit.as_ref().and_then(|fit| {
            self.fit_together(id, fit, (&usual, first.as_deref()), axes, room, indent)
        });
        let group = self.group_of(id, (&usual, first.as_deref()), axes, room, indent);

        let mut shrink = Len::ZERO;
        while cursor.item < usual.items.len() && !flow.is_over() {
            let mut was_hiding = flow.is_hiding();
            if is_balanced && after_break {
                self.place_leading_floats(
                    (&usual, &cursor),
                    axes,
                    room,
                    flow,
                    filling,
                    &mut placed,
                );
                let most = flow.balanced_lines();
                let ellipsis = most.and_then(|_| self.block_ellipsis(id, axes.is_reversed));
                let balance = Balance {
                    paragraph: &usual,
                    styled: first.as_deref().filter(|_| is_first),
                    from: &cursor,
                    axes,
                    room,
                    indent,
                    most,
                    ellipsis: ellipsis.map_or(Len::ZERO, |own| own.width),
                    top: flow.next(),
                    height: self.line_height(&style, id),
                };
                shrink = self.balancing_shrink(&balance, flow);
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
            let offset = |bounds: (Len, Len)| {
                if axes.is_reversed {
                    right - bounds.1
                } else {
                    bounds.0 - left
                }
            };
            let mut tries = 0;
            let (line, next, made, scale) = loop {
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
                    Some((bounds.1 - bounds.0 - shrink - cut, offset(bounds)))
                };
                let mut limits = Limits {
                    width: bounds.1 - bounds.0 - shrink - cut,
                    start: offset(bounds),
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
                    && spaces_of(&style).wraps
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
                let fitted = fit.as_ref().and_then(|fit| {
                    let widths = (own_indent, bounds.1 - bounds.0);
                    self.fit_line(id, fit, together, paragraph, &line, widths)
                });
                let sides = group
                    .filter(|_| !is_narrow)
                    .map_or(bounds, |group| group.bounds(bounds));
                let made = match &fitted {
                    Some(own) => self.scaled(own.scale, || {
                        self.make_line(id, &own.paragraph, &own.line, own_indent, sides, room)
                    }),
                    None => self.make_line(id, paragraph, &line, own_indent, sides, room),
                };
                let own = made.fragment.logical(axes).block;
                let is_other = own > height || own < height && flow.is_beside_shape(start);
                if flow.has_floats() && !line.is_empty && is_other && tries < 50 {
                    let checked = flow.line_room(start, start + own, left, right);
                    if checked != bounds {
                        height = own;
                        continue;
                    }
                }
                break (line, next, made, fitted.map_or(1.0, |own| own.scale));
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
                    let trim = || self.text_box_trim(id, baseline, false, styled.is_some());
                    let cut = self.scaled(scale, trim);
                    top = top - cut;
                    height = height - cut;
                }
                if following >= usual.items.len() || is_clamped {
                    let below = made.fragment.logical(axes).block - baseline;
                    let trim = || self.text_box_trim(id, below, true, styled.is_some());
                    height = height - self.scaled(scale, trim);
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

/// Reports whether an item has letters that can be seen or spaces.
fn is_seen(paragraph: &Paragraph, at: usize) -> bool {
    let item = &paragraph.items[at];
    let text = &paragraph.text[item.start as usize..item.end as usize];
    text.chars().any(|c| !font::is_ignorable(c))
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
pub fn indent_of(style: &Style, base: Option<Len>) -> (Len, bool, bool) {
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
        trims: match style.word(Property::TEXT_SPACING_TRIM) {
            Word::SPACE_ALL => Trims::None,
            Word::TRIM_ALL => Trims::All,
            _ => Trims::Pairs,
        },
    }
}

/// Returns how letters run in a line.
pub(crate) fn direction_of(style: &Style, axes: Axes, level: u8) -> Direction {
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

/// Returns how far letters go up and down that are of other fonts than the first
/// one, from one byte of a text to another.
pub fn other_fonts(run: &Run, from: u32, to: u32) -> Option<(Len, Len)> {
    let start = run.others.partition_point(|own| own.last < from);
    let shown = run.others[start..].iter().take_while(|own| own.first < to);
    let sizes = shown.map(|own| own.sizes);
    sizes.reduce(|one, two| (one.0.max(two.0), one.1.max(two.1)))
}
