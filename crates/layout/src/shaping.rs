//! Text as glyphs of the fonts of a style.

use crate::features::Caps;
use crate::fonts::{FontSet, SMALL, Used};
use font::{Feature, Glyph, Request};
use std::borrow::Cow;
use std::rc::Rc;
use unicode::{Category, JoiningType, Orientation, Script, category, joining_type, script};

/// How a text runs.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Direction {
    /// From left to right.
    #[default]
    Right,
    /// From right to left.
    Left,
    /// From top to bottom, with letters standing as they do in the script.
    Down,
    /// From top to bottom, with all letters standing.
    DownUpright,
}

/// Which fullwidth punctuation takes half its width.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Trims {
    /// None.
    #[default]
    None,
    /// That beside other punctuation.
    Pairs,
    /// All of it.
    All,
}

/// Space that is added or taken away.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Spacing {
    /// After each letter.
    pub letter: f32,
    /// After each space between words.
    pub word: f32,
    /// Which fullwidth punctuation is trimmed.
    pub trims: Trims,
}

/// Glyphs of one font.
#[derive(Clone, Debug)]
pub struct Piece {
    /// The font.
    pub used: Rc<Used>,
    /// The size of letters, which is smaller for some capitals.
    pub size: f32,
    /// The glyphs from left to right or from top to bottom, in pixels. Their
    /// places are up from the base line.
    pub glyphs: Vec<Glyph>,
    /// Whether they stand in a line that runs down.
    pub is_upright: bool,
    /// How long they are along the line.
    pub width: f32,
    /// How much narrower than the font makes them upright letters are drawn,
    /// 1 for those that are not.
    pub squeeze: f32,
}

/// A text as glyphs.
#[derive(Clone, Debug, Default)]
pub struct Shaped {
    /// The parts in the order they are shown.
    pub pieces: Vec<Piece>,
    /// How long all are.
    pub width: f32,
}

impl Shaped {
    /// Returns the glyphs of the letters from byte `start` to byte `end`, as if
    /// the text started there.
    pub fn part(&self, start: u32, end: u32) -> Shaped {
        let mut made = Shaped::default();
        for piece in &self.pieces {
            let own = piece.glyphs.iter();
            let own = own.filter(|glyph| (start..end).contains(&glyph.cluster));
            let glyphs: Vec<Glyph> = own
                .map(|glyph| {
                    let mut glyph = glyph.clone();
                    glyph.cluster -= start;
                    glyph
                })
                .collect();
            if glyphs.is_empty() {
                continue;
            }
            let width = glyphs.iter().map(|glyph| glyph.advance).sum();
            made.width += width;
            made.pieces.push(Piece {
                glyphs,
                width,
                ..piece.clone()
            });
        }
        made
    }

    /// Adds space after the last letter of a text that can be seen. `text` is
    /// what the glyphs are of.
    pub fn widen_last(&mut self, text: &str, amount: f32) {
        let mut last: Option<(u32, usize, usize)> = None;
        for (number, piece) in self.pieces.iter().enumerate() {
            for (at, glyph) in piece.glyphs.iter().enumerate() {
                let c = text[glyph.cluster as usize..].chars().next();
                if !c.is_some_and(font::is_ignorable) {
                    last = last.max(Some((glyph.cluster, number, at)));
                }
            }
        }
        if let Some((_, number, at)) = last {
            let piece = &mut self.pieces[number];
            piece.glyphs[at].advance += amount;
            piece.width += amount;
            self.width += amount;
        }
    }
}

/// A part of a text that is shaped at once.
struct Part {
    /// Its first byte.
    start: usize,
    /// The byte after it.
    end: usize,
    /// The font.
    used: Rc<Used>,
    /// The script.
    script: Script,
    /// Whether letters stand in a line that runs down.
    is_upright: bool,
    /// Whether letters are shown as small capitals.
    is_small: bool,
}

/// Reports whether a character has no width and belongs to the one before.
fn is_attached(c: char) -> bool {
    matches!(
        category(c),
        Category::NonspacingMark | Category::EnclosingMark | Category::SpacingMark
    ) || matches!(c, '\u{200c}' | '\u{200d}' | '\u{fe00}'..='\u{fe0f}' | '\u{1f3fb}'..='\u{1f3ff}')
        || ('\u{e0020}'..='\u{e01ef}').contains(&c)
}

/// Reports whether spaces between words are after a character.
pub fn is_word_space(c: char) -> bool {
    matches!(
        c,
        ' ' | '\u{a0}' | '\u{1361}' | '\u{10100}' | '\u{10101}' | '\u{1039f}' | '\u{1091f}'
    )
}

/// Rounds a number, halves away from zero, without a call for the usual ones.
#[inline]
fn rounded(number: f32) -> f32 {
    if number.abs() >= 4_194_304.0 || number.is_nan() {
        return number.round();
    }
    let whole = number as i32 as f32;
    let rest = number - whole;
    whole + f32::from(i8::from(rest >= 0.5)) - f32::from(i8::from(rest <= -0.5))
}

/// How many pairs of letters the kerning is remembered of.
const MOST_KERNS: usize = 4096;

impl FontSet {
    /// Reports whether a character is shown as a picture.
    fn is_picture(&self, c: char, next: Option<char>) -> bool {
        match next {
            Some('\u{fe0f}') => true,
            Some('\u{fe0e}') => false,
            _ if c < '\u{a9}' => false,
            _ => match self.emoji {
                Some(wanted) => wanted && unicode::is_pictographic(c),
                None => unicode::is_emoji_presentation(c),
            },
        }
    }

    /// Returns the only part of a text in a line that runs across, if it is
    /// plain to see that the text has no more.
    fn only_part(&self, text: &str, direction: Direction) -> Option<Part> {
        let is_across = matches!(direction, Direction::Right | Direction::Left);
        if !is_across || self.caps != Caps::Usual || text.is_empty() {
            return None;
        }
        let used = self.only_first(text)?;
        let letter = text.bytes().find(u8::is_ascii_alphabetic);
        Some(Part {
            start: 0,
            end: text.len(),
            used,
            script: script(letter.map_or(' ', char::from)),
            is_upright: false,
            is_small: false,
        })
    }

    /// Splits a text where the font, script or way letters stand changes.
    fn parts(&self, text: &str, language: &str, direction: Direction) -> Vec<Part> {
        if let Some(part) = self.only_part(text, direction) {
            return vec![part];
        }
        let mut parts: Vec<Part> = Vec::new();
        let mut chars = text.char_indices().peekable();
        while let Some((start, c)) = chars.next() {
            let end = start + c.len_utf8();
            if let Some(last) = parts.last_mut()
                && (is_attached(c) || font::is_ignorable(c))
                && !c.is_control()
                && (last.used.font.glyph(c) != 0
                    || font::is_ignorable(c)
                    || !is_letter_before(text, start))
            {
                last.end = end;
                continue;
            }
            let next = chars.peek().map(|(_, c)| *c);
            let (shown, is_small) = self.capital(c);
            let wanted = match next {
                Some(letter) if c == '\u{200d}' && parts.is_empty() => letter,
                _ => shown,
            };
            let used = self.find(wanted, language, self.is_picture(c, next));
            let own = script(c);
            let is_upright = match direction {
                Direction::Right | Direction::Left => false,
                Direction::DownUpright => true,
                Direction::Down => matches!(
                    unicode::orientation(c),
                    Orientation::Upright
                        | Orientation::TransformedUpright
                        | Orientation::TransformedRotated
                ),
            };
            if let Some(last) = parts.last_mut() {
                let is_same_script = own == last.script || own.is_open() || last.script.is_open();
                if Rc::ptr_eq(&last.used, &used)
                    && is_same_script
                    && last.is_upright == is_upright
                    && last.is_small == is_small
                {
                    if last.script.is_open() {
                        last.script = own;
                    }
                    last.end = end;
                    continue;
                }
            }
            parts.push(Part {
                start,
                end,
                used,
                script: own,
                is_upright,
                is_small,
            });
        }
        let mut around = parts.iter().map(|part| part.script);
        let mut around = around.find(|script| !script.is_open()).or_else(|| {
            let is_cjk = ["zh", "ja"].iter().any(|own| language.starts_with(own));
            (is_cjk && crate::punctuation::may_trim(text)).then(|| script('\u{56fd}'))
        });
        for part in &mut parts {
            if part.script.is_open() {
                part.script = around.unwrap_or(part.script);
            } else {
                around = Some(part.script);
            }
        }
        parts
    }

    /// Returns the letter a character is shown as and whether it is made
    /// smaller, for fonts without small capitals of their own.
    fn capital(&self, c: char) -> (char, bool) {
        if self.caps == Caps::Usual {
            return (c, false);
        }
        let is_letter = c.is_alphabetic();
        let changes = match self.caps {
            Caps::Usual => false,
            Caps::Small => c.is_lowercase(),
            Caps::AllSmall => is_letter,
            Caps::Uni => c.is_uppercase(),
        };
        if !changes || self.first().font.has_feature(b"smcp") {
            return (c, false);
        }
        let mut upper = c.to_uppercase();
        let first = upper.next().unwrap_or(c);
        (first, true)
    }

    /// Shapes a line of text whose parts may run in different directions.
    /// `direction` is that of the line.
    pub fn shape_line(
        &self,
        text: &str,
        language: &str,
        direction: Direction,
        spacing: Spacing,
    ) -> Shaped {
        let is_reversed = direction == Direction::Left;
        if !is_reversed && !unicode::bidi::needs_reordering(text) {
            return self.shape(text, language, direction, spacing);
        }
        let levels = unicode::bidi::levels(&unicode::bidi::classify(text), is_reversed.into());
        let mut runs: Vec<(usize, usize, u8)> = Vec::new();
        for ((at, c), level) in text.char_indices().zip(levels) {
            let end = at + c.len_utf8();
            match runs.last_mut() {
                Some(run) if run.2 == level => run.1 = end,
                _ => runs.push((at, end, level)),
            }
        }
        let levels: Vec<u8> = runs.iter().map(|run| run.2).collect();
        let mut shaped = Shaped::default();
        for at in unicode::bidi::visual_order(&levels) {
            let (start, end, level) = runs[at];
            let own = if level % 2 == 1 {
                Direction::Left
            } else {
                Direction::Right
            };
            let mut part = self.shape(&text[start..end], language, own, spacing);
            for glyph in part.pieces.iter_mut().flat_map(|piece| &mut piece.glyphs) {
                glyph.cluster += start as u32;
            }
            shaped.width += part.width;
            shaped.pieces.append(&mut part.pieces);
        }
        shaped
    }

    /// Returns how much further the second letter of a pair is than its size
    /// says, or not a number if the font has a single glyph for both.
    pub fn kern(&self, (tail, lead): (char, char)) -> f32 {
        if let Some(known) = self.kerns.borrow().get(&(tail, lead)) {
            return *known;
        }
        let pair = String::from_iter([tail, lead]);
        let pair = self.shape(&pair, "", Direction::Right, Spacing::default());
        let count: usize = pair.pieces.iter().map(|piece| piece.glyphs.len()).sum();
        let kern = match count {
            1 => f32::NAN,
            2 => pair.width - self.letter_width(tail) - self.letter_width(lead),
            _ => 0.0,
        };
        let mut kerns = self.kerns.borrow_mut();
        if kerns.len() >= MOST_KERNS {
            kerns.clear();
        }
        kerns.insert((tail, lead), kern);
        kern
    }

    /// Returns how wide a letter is on its own in a text that runs to the right.
    fn letter_width(&self, letter: char) -> f32 {
        if let Some(known) = self.letters.borrow().get(&letter) {
            return *known;
        }
        let mut text = [0; 4];
        let text = letter.encode_utf8(&mut text);
        let shaped = self.shape(text, "", Direction::Right, Spacing::default());
        let mut letters = self.letters.borrow_mut();
        if letters.len() >= MOST_KERNS {
            letters.clear();
        }
        letters.insert(letter, shaped.width);
        shaped.width
    }

    /// Shapes a text that runs in one direction.
    pub fn shape(
        &self,
        text: &str,
        language: &str,
        direction: Direction,
        spacing: Spacing,
    ) -> Shaped {
        let mut features = Cow::Borrowed(&self.features);
        if spacing.letter != 0.0 {
            for tag in [*b"liga", *b"clig"] {
                features.to_mut().insert(0, Feature { tag, value: 0 });
            }
        }
        let mut shaped = Shaped::default();
        let parts = self.parts(text, language, direction);
        let trims = spacing.trims != Trims::None
            && direction != Direction::Left
            && crate::punctuation::may_trim(text);
        let script = parts
            .iter()
            .map(|part| part.script)
            .find(|own| !own.is_open())
            .or_else(|| parts.first().map(|part| part.script));
        for part in parts {
            let piece = part.shape(text, language, direction, spacing, &features, self.is_exact);
            shaped.width += piece.width;
            shaped.pieces.push(piece);
        }
        if let Some(script) = script.filter(|_| trims) {
            let is_sized = features.iter().any(|feature| {
                feature.value != 0 && matches!(&feature.tag, b"pwid" | b"palt" | b"vpal")
            });
            if !is_sized {
                let trim = match spacing.trims {
                    Trims::All => crate::punctuation::trim_all,
                    _ => crate::punctuation::trim_pairs,
                };
                trim(&mut shaped, text, language, script);
            }
        }
        if direction == Direction::Left {
            shaped.pieces.reverse();
        }
        shaped
    }
}

/// Reports whether something a mark can be on is before a place.
fn is_letter_before(text: &str, at: usize) -> bool {
    let before = text[..at].chars().next_back();
    before.is_some_and(|c| !c.is_whitespace())
}

/// Reports whether letters beside a part of a text join its first and last ones.
fn joins_beside(text: &str, start: usize, end: usize) -> (bool, bool) {
    let kind = |c: char| Some(joining_type(c)).filter(|kind| *kind != JoiningType::Transparent);
    let before = text[..start].chars().rev().find_map(kind);
    let after = text[end..].chars().find_map(kind);
    (
        before.is_some_and(JoiningType::joins_next),
        after.is_some_and(JoiningType::joins_last),
    )
}

impl Part {
    /// Shapes the part.
    fn shape(
        &self,
        text: &str,
        language: &str,
        direction: Direction,
        spacing: Spacing,
        features: &[Feature],
        is_exact: bool,
    ) -> Piece {
        let own = &text[self.start..self.end];
        let mut all = Cow::Borrowed(features);
        if !self.used.features.is_empty() {
            all = Cow::Owned([&self.used.features, features].concat());
        }
        let request = Request {
            joins: joins_beside(text, self.start, self.end),
            script: self.script,
            language,
            is_reversed: direction == Direction::Left,
            is_vertical: self.is_upright,
            features: &all,
        };
        let place = |own: f32| if is_exact { own } else { rounded(own) };
        let size = self.used.size * if self.is_small { SMALL } else { 1.0 };
        let scale = size / self.used.font.face.units;
        let mut glyphs = if self.is_small {
            self.shape_small(own, &request)
        } else {
            self.used.font.shape(own, &request)
        };
        for glyph in &mut glyphs {
            glyph.advance = place(glyph.advance * scale);
            glyph.x = place(glyph.x * scale);
            glyph.y *= scale;
            glyph.cluster += self.start as u32;
        }
        self.space(text, &mut glyphs, spacing);
        Piece {
            used: self.used.clone(),
            size,
            width: glyphs.iter().map(|glyph| glyph.advance).sum(),
            glyphs,
            is_upright: self.is_upright,
            squeeze: 1.0,
        }
    }

    /// Shapes letters as capitals. The offsets are those of the letters.
    fn shape_small(&self, own: &str, request: &Request) -> Vec<Glyph> {
        let mut upper = String::with_capacity(own.len());
        let mut places = Vec::with_capacity(own.len());
        for (at, c) in own.char_indices() {
            upper.extend(c.to_uppercase());
            places.resize(upper.len(), at as u32);
        }
        let mut glyphs = self.used.font.shape(&upper, request);
        for glyph in &mut glyphs {
            glyph.cluster = places[glyph.cluster as usize];
        }
        glyphs
    }

    /// Adds space at the right of letters with their marks, and of spaces
    /// between words.
    fn space(&self, text: &str, glyphs: &mut [Glyph], spacing: Spacing) {
        if spacing.letter == 0.0 && spacing.word == 0.0 {
            return;
        }
        let mut units = Vec::new();
        if !text.is_ascii() {
            unicode::segment::graphemes(text, |at| units.push(at as u32));
        }
        let unit_of = |glyph: &Glyph| {
            if text.is_ascii() {
                return glyph.cluster;
            }
            let count = units.partition_point(|start| *start <= glyph.cluster);
            count.checked_sub(1).map_or(0, |place| units[place])
        };
        for at in 0..glyphs.len() {
            let unit = unit_of(&glyphs[at]);
            let next = glyphs.get(at + 1);
            let c = text[unit as usize..].chars().next().unwrap_or(' ');
            if next.is_some_and(|next| unit_of(next) == unit) || font::is_ignorable(c) {
                continue;
            }
            let mut added = 0.0;
            if !is_joined(c) {
                added += spacing.letter;
            }
            if is_word_space(c) {
                added += spacing.word;
            }
            glyphs[at].advance += added;
        }
    }
}

/// Reports whether letters of the script of a character join, so that no space
/// may be put between them.
pub fn is_joined(c: char) -> bool {
    matches!(
        script(c).code(),
        "Arab" | "Syrc" | "Mong" | "Nkoo" | "Phag" | "Mand" | "Mani" | "Rohg" | "Adlm"
    )
}
