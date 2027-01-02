//! Text with its shadows, lines and marks.

use crate::decor::{Shadow, shadows};
use crate::painter::Painter;
use css::style::Style;
use css::value::Value;
use css::{Property, Word};
use layout::fragment::{Shape, TextPart};
use layout::hyphenate::hyphen_of;
use layout::inline::ItemKind;
use layout::justify::{self, Gaps};
use layout::shaping::{Direction, Shaped, Spacing};
use layout::tree::{BoxId, LayoutBox, flag};
use layout::{Fragment, Used};
use paint::{Area, Blend, Filter, Matrix, Outline, Paint, Point, Rect, Rule, Run, Segment};
use paint::{Cap, Stroke};
use std::borrow::Cow;
use std::rc::Rc;

/// Glyphs of one font with their places.
struct Letters {
    /// The font.
    used: Rc<Used>,
    /// The size of letters.
    size: f32,
    /// The glyphs: along the line and down from the base line, or from the
    /// corner of the text if they stand in a line that runs down.
    glyphs: Vec<(u16, Point)>,
    /// What each glyph stands for, if drawing is noted.
    texts: Vec<Box<str>>,
    /// Whether they stand in a line that runs down.
    is_upright: bool,
    /// How much narrower they are drawn, and the place that stays where it
    /// is.
    squeeze: (f32, f32),
}

impl Letters {
    /// Returns what draws them with a map for upright or sideways letters.
    fn map(&self, upright: &Matrix, sideways: &Matrix) -> Matrix {
        if !self.is_upright {
            return *sideways;
        }
        let (scale, middle) = self.squeeze;
        upright.after(&Matrix {
            xx: scale,
            dx: middle * (1.0 - scale),
            ..Matrix::IDENTITY
        })
    }
}

/// A text ready to be painted.
struct Ready {
    /// Its glyphs.
    letters: Vec<Letters>,
    /// The middles of letters along the line, for marks.
    middles: Vec<f32>,
    /// Where it starts along the line.
    from: f32,
    /// How long it is.
    width: f32,
    /// How far letters go up.
    ascent: f32,
    /// How far they go down.
    descent: f32,
    /// The map from the line to the corner of the text.
    line: Matrix,
}

/// Lines that go with a text, from the element that asks for them.
struct Lines {
    /// Whether there is one under, over and through the text.
    has: [bool; 3],
    /// How they look.
    look: Word,
    /// Their color.
    color: [u8; 4],
    /// How thick they are.
    width: f32,
    /// How far below the base line the one under the text starts.
    below: f32,
    /// How far above the base line the middle of the one through it is.
    middle: f32,
    /// Whether they leave room for letters.
    skips: bool,
    /// How far below the base line of the text that of their element is.
    down: f32,
    /// How far letters of their element go up.
    ascent: f32,
    /// Where they start and end along the text, if not with it.
    span: Option<(f32, f32)>,
    /// How much of the start and end of the text they leave out.
    trim: (f32, f32),
    /// Whether base lines go through the middle of letters.
    is_central: bool,
    /// Whether the one under the text is on the other side.
    is_over: bool,
}

/// A part of a text all of which is highlighted the same way.
struct Lit {
    /// The room it takes in the text.
    rect: Rect,
    /// Its glyphs.
    ready: Ready,
    /// The color of letters, if a highlight asks for one.
    color: Option<[u8; 4]>,
    /// The lines highlights ask for.
    lines_through: Vec<Lines>,
    /// The styles of highlights, those further down first.
    styles: Vec<Rc<Style>>,
}

/// Returns where the first text or box of a line starts and the last one
/// ends, along the line.
fn reach_of(around: &Fragment) -> (f32, f32) {
    let axes = around.axes;
    let (mut low, mut high) = (f32::MAX, f32::MIN);
    for child in &around.children {
        let (at, size) = (child.at, child.fragment.size);
        let (from, length) = match (axes.is_vertical, axes.is_rising) {
            (false, _) => (at.x, size.width),
            (true, false) => (at.y, size.height),
            (true, true) => (around.size.height - at.y - size.height, size.height),
        };
        if length > layout::Len::ZERO {
            low = low.min(from.to_f32());
            high = high.max((from + length).to_f32());
        }
    }
    (low, high.max(low))
}

/// Reports whether a character gets a mark beside it: spaces, controls and
/// most punctuation get none.
fn takes_mark(c: char) -> bool {
    use unicode::Category::{
        ClosePunctuation, ConnectorPunctuation, Control, DashPunctuation, FinalPunctuation, Format,
        InitialPunctuation, LineSeparator, OpenPunctuation, OtherPunctuation, ParagraphSeparator,
        SpaceSeparator, Unassigned,
    };
    match unicode::category(c) {
        SpaceSeparator | LineSeparator | ParagraphSeparator | Control | Format | Unassigned => {
            false
        }
        ConnectorPunctuation | DashPunctuation | OpenPunctuation | ClosePunctuation
        | InitialPunctuation | FinalPunctuation | OtherPunctuation => matches!(
            c,
            '#' | '%'
                | '&'
                | '@'
                | '\u{a7}'
                | '\u{b6}'
                | '\u{609}'
                | '\u{60a}'
                | '\u{66a}'
                | '\u{2030}'
                | '\u{2031}'
                | '\u{204a}'
                | '\u{204b}'
                | '\u{2053}'
                | '\u{303d}'
                | '\u{fe5f}'
                | '\u{fe60}'
                | '\u{fe6a}'
                | '\u{fe6b}'
                | '\u{ff03}'
                | '\u{ff05}'
                | '\u{ff06}'
                | '\u{ff20}'
        ),
        _ => true,
    }
}

/// Adds the glyphs of a shaped text whose bytes are wanted. `text` is what was
/// shaped, if it is to be known what each glyph stands for. The last function
/// says which of them are kept, though the others take their room, and which
/// letters get marks.
fn collect(
    ready: &mut Ready,
    shaped: &Shaped,
    base: Matrix,
    at: &mut f32,
    text: Option<&str>,
    is_wanted: impl Fn(u32) -> bool,
    is_kept: impl Fn(u32) -> bool,
    more: impl Fn(u32) -> f32,
    is_marked: impl Fn(u32) -> bool,
) {
    let starts = text.map(|_| cluster_starts(shaped));
    let mut said = None;
    for piece in &shaped.pieces {
        let mut glyphs = Vec::with_capacity(piece.glyphs.len());
        let mut texts = Vec::new();
        for (number, glyph) in piece.glyphs.iter().enumerate() {
            if !is_wanted(glyph.cluster) {
                continue;
            }
            if !is_kept(glyph.cluster) {
                let next = piece.glyphs.get(number + 1);
                let is_end = next.is_none_or(|next| next.cluster != glyph.cluster);
                *at += glyph.advance + if is_end { more(glyph.cluster) } else { 0.0 };
                continue;
            }
            if let (Some(text), Some(starts)) = (text, &starts) {
                let is_said = said.replace(glyph.cluster) == Some(glyph.cluster);
                let next = starts.partition_point(|start| *start <= glyph.cluster);
                let end = starts.get(next).map_or(text.len(), |end| *end as usize);
                let own = text.get(glyph.cluster as usize..end);
                texts.push(own.filter(|_| !is_said).unwrap_or_default().into());
            }
            let point = if piece.is_upright {
                Point::new(base.dx + glyph.x, *at - glyph.y)
            } else {
                Point::new(*at + glyph.x, -glyph.y)
            };
            glyphs.push((glyph.id, point));
            let next = piece.glyphs.get(number + 1);
            let is_end = next.is_none_or(|next| next.cluster != glyph.cluster);
            let advance = glyph.advance + if is_end { more(glyph.cluster) } else { 0.0 };
            if glyph.advance > 0.0 && is_marked(glyph.cluster) {
                ready.middles.push(*at + glyph.advance / 2.0);
            }
            *at += advance;
        }
        if !glyphs.is_empty() {
            ready.letters.push(Letters {
                used: piece.used.clone(),
                size: piece.size,
                glyphs,
                texts,
                is_upright: piece.is_upright,
                squeeze: (piece.squeeze, base.dx),
            });
        }
    }
}

/// Returns where the clusters of a shaped text start, in order.
fn cluster_starts(shaped: &Shaped) -> Vec<u32> {
    let glyphs = shaped.pieces.iter().flat_map(|piece| &piece.glyphs);
    let mut starts: Vec<u32> = glyphs.map(|glyph| glyph.cluster).collect();
    starts.sort_unstable();
    starts.dedup();
    starts
}

/// Returns the character of marks beside letters.
fn mark(value: &Value, is_vertical: bool) -> Option<String> {
    if let Value::Text(text) = value {
        return Some(text.to_string());
    }
    let words = || value.items().iter().filter_map(Value::word);
    if words().any(|word| word == Word::NONE) {
        return None;
    }
    let is_open = words().any(|word| word == Word::OPEN);
    let shape = words().find(|word| !matches!(*word, Word::OPEN | Word::FILLED));
    let usual = if is_vertical {
        Word::SESAME
    } else {
        Word::CIRCLE
    };
    let mark = match (shape.unwrap_or(usual), is_open) {
        (Word::DOT, false) => '•',
        (Word::DOT, true) => '◦',
        (Word::DOUBLE_CIRCLE, false) => '◉',
        (Word::DOUBLE_CIRCLE, true) => '◎',
        (Word::TRIANGLE, false) => '▲',
        (Word::TRIANGLE, true) => '△',
        (Word::SESAME, false) => '﹅',
        (Word::SESAME, true) => '﹆',
        (_, false) => '●',
        (_, true) => '○',
    };
    Some(mark.to_string())
}

/// Returns where outlines cross a band, from left to right.
fn crossings(outline: &Outline, at: Point, low: f32, high: f32) -> Option<(f32, f32)> {
    let mut found: Option<(f32, f32)> = None;
    let mut add = |x: f32| {
        found = Some(found.map_or((x, x), |(left, right)| (left.min(x), right.max(x))));
    };
    let mut last = Point::new(0.0, 0.0);
    let mut start = last;
    let mut edge = |from: Point, to: Point| {
        let (one, other) = (from.y + at.y, to.y + at.y);
        if one.min(other) > high || one.max(other) < low {
            return;
        }
        let place = |y: f32| {
            if one == other {
                return from.x;
            }
            let share = ((y - one) / (other - one)).clamp(0.0, 1.0);
            from.x + (to.x - from.x) * share
        };
        add(place(low) + at.x);
        add(place(high) + at.x);
    };
    for segment in &outline.segments {
        match *segment {
            Segment::Move(to) => {
                start = to;
                last = to;
            }
            Segment::Line(to) => {
                edge(last, to);
                last = to;
            }
            Segment::Quad(one, to) => {
                let middle = Point::new(
                    (last.x + 2.0 * one.x + to.x) / 4.0,
                    (last.y + 2.0 * one.y + to.y) / 4.0,
                );
                edge(last, middle);
                edge(middle, to);
                last = to;
            }
            Segment::Cubic(one, two, to) => {
                let middle = Point::new(
                    (last.x + 3.0 * one.x + 3.0 * two.x + to.x) / 8.0,
                    (last.y + 3.0 * one.y + 3.0 * two.y + to.y) / 8.0,
                );
                edge(last, middle);
                edge(middle, to);
                last = to;
            }
            Segment::Close => {
                edge(last, start);
                last = start;
            }
        }
    }
    found
}

/// Reports whether lines of boxes around one do not go with the text in it.
fn ends_lines(own: &LayoutBox) -> bool {
    own.is(flag::FLOATS | flag::OUT) || own.is_inline_level() && !own.is_inline_box()
}

impl<'a> Painter<'a> {
    /// Gets the glyphs of a text ready, or those of the bytes in `within`.
    fn ready(
        &self,
        fragment: &Fragment,
        part: &TextPart,
        style: &Rc<Style>,
        within: Option<(u32, u32)>,
    ) -> Ready {
        let axes = fragment.axes;
        let (width, height) = (fragment.size.width.to_f32(), fragment.size.height.to_f32());
        let baseline = part.baseline.to_f32();
        let line = if !axes.is_vertical {
            Matrix {
                dy: height - baseline,
                ..Matrix::IDENTITY
            }
        } else if axes.is_rising {
            Matrix {
                xx: 0.0,
                yx: -1.0,
                xy: 1.0,
                yy: 0.0,
                dx: baseline,
                dy: height,
            }
        } else {
            Matrix {
                xx: 0.0,
                yx: 1.0,
                xy: -1.0,
                yy: 0.0,
                dx: baseline,
                dy: 0.0,
            }
        };
        let across = if axes.is_vertical { width } else { height };
        let mut ready = Ready {
            letters: Vec::new(),
            middles: Vec::new(),
            from: 0.0,
            width: if axes.is_vertical { height } else { width },
            ascent: if axes.is_rising {
                baseline
            } else {
                across - baseline
            },
            descent: if axes.is_rising {
                across - baseline
            } else {
                baseline
            },
            line,
        };
        let item = &part.paragraph.items[part.item as usize];
        let ItemKind::Text(run) = &item.kind else {
            return ready;
        };
        let (from, to) = (part.start - item.start, part.end - item.start);

        let text = &part.paragraph.text[item.start as usize..item.end as usize];
        let hyphen = part.has_hyphen.then(|| {
            let set = self.book.set(style);
            let spaced = Spacing {
                letter: layout::inline::spacing_of(style, &set).letter,
                ..Spacing::default()
            };
            hyphen_of(style, &set, axes, item.level, spaced)
        });
        let mut at = match &hyphen {
            Some((made, _)) if item.level % 2 == 1 => made.width,
            _ => 0.0,
        };
        let is_last = within.is_none_or(|(_, end)| end == part.end);
        let hyphen = hyphen.filter(|_| is_last);
        let is_wider = |at: u32| part.stretch != 0.0 && justify::is_wider(part, item, run, at);
        if item.level % 2 == 1 && part.gaps != Gaps::Words && is_wider(to) {
            at += part.stretch;
        }
        let more = |cluster: u32| if is_wider(cluster) { part.stretch } else { 0.0 };
        let is_wanted = |cluster: u32| cluster >= from && cluster < to;
        let is_kept = |cluster: u32| {
            within.is_none_or(|(start, end)| (start..end).contains(&(cluster + item.start)))
        };
        let said = self.is_noting().then_some(text);
        let is_marked =
            |cluster: u32| text[cluster as usize..].starts_with(|c: char| takes_mark(c));
        collect(
            &mut ready,
            &run.shaped,
            line,
            &mut at,
            said,
            is_wanted,
            is_kept,
            more,
            is_marked,
        );
        if !ready.middles.is_empty() {
            let set = self.book.set(style);
            let half = layout::inline::spacing_of(style, &set).letter / 2.0;
            ready.middles.iter_mut().for_each(|middle| *middle -= half);
        }
        if let Some((made, text)) = hyphen {
            if item.level % 2 == 1 {
                at = 0.0;
            }
            let said = self.is_noting().then_some(text.as_str());
            collect(
                &mut ready,
                &made,
                line,
                &mut at,
                said,
                |_| true,
                |_| true,
                |_| 0.0,
                |_| false,
            );
        }
        if layout::inline::is_central(style) {
            let first = self.book.set(style).first();
            ready.line.dx -= (first.ascent - first.descent) / 2.0;
        }

        ready
    }

    /// Reports whether lines may go with the text in a box, its own or those of
    /// one around it. That is found out once for each box.
    fn has_lines(&self, id: BoxId) -> bool {
        let tree = &self.view.tree;
        let mut lined = self.lined.borrow_mut();
        let asks = |style: &Rc<Style>| !style.get(Property::TEXT_DECORATION_LINE).is(Word::NONE);
        let mut passed = Vec::new();
        let mut found = false;
        let mut at = id;
        while at != BoxId::VIEW {
            if let Some(known) = lined[at.0 as usize] {
                found = known;
                break;
            }
            passed.push(at);
            let own = &tree[at];
            found = !own.is(flag::ANONYMOUS) && asks(&own.style)
                || own.first_line.as_ref().is_some_and(asks);
            if found || ends_lines(own) {
                break;
            }
            at = own.parent;
        }
        for own in passed {
            lined[own.0 as usize] = Some(found);
        }
        found
    }

    /// Returns the lines that go with the text of a spot, those of elements
    /// further out first.
    fn lines(&self, spot: u32, is_first: bool) -> Vec<Lines> {
        let tree = &self.view.tree;
        let mut found = Vec::new();
        let mut holder = spot;
        let own = self.spot(spot).fragment.id;
        let mut at = if self.view.is_ellipsis(spot) {
            own
        } else {
            tree[own].parent
        };
        if !self.has_lines(at) {
            return found;
        }
        while at != BoxId::VIEW {
            let own = &tree[at];
            let is_inline = own.is_inline_box();
            if is_inline {
                let mut near = self.spot(holder).parent;
                while self.spot(near).fragment.id != at
                    && !matches!(self.spot(near).fragment.shape, Shape::Line(_))
                    && near > 0
                {
                    near = self.spot(near).parent;
                }
                holder = near;
            }
            let mut add = |style: &Rc<Style>| {
                let value = style.get(Property::TEXT_DECORATION_LINE);
                if !value.is(Word::NONE) {
                    let mut made = self.lines_of(style, value);
                    if made.is_central
                        && let Some(node) = own.node
                    {
                        let position = style.get(Property::TEXT_UNDERLINE_POSITION);
                        let is_left = position.items().iter().any(|item| item.is(Word::LEFT));
                        let language = css::language(node);
                        let is_eastern = ["ja", "ko"].iter().any(|own| language.starts_with(own));
                        made.is_over |= is_eastern && !is_left;
                    }
                    self.fit_lines(&mut made, spot, holder, is_inline, style);
                    if let Shape::Text(part) = &self.spot(spot).fragment.shape {
                        let skipped = style.get(Property::TEXT_DECORATION_SKIP_SPACES).items();
                        let has = |word: Word| {
                            skipped
                                .iter()
                                .any(|item| item.is(word) || item.is(Word::ALL))
                        };
                        if has(Word::START) {
                            made.trim.0 = part.spacers.0;
                        }
                        if has(Word::END) {
                            made.trim.1 = part.spacers.1;
                        }
                    }
                    found.push(made);
                }
            };
            let fitted = match &self.spot(spot).fragment.shape {
                Shape::Text(part) => part.paragraph.style_of(at),
                _ => None,
            };
            if let Some(style) = own.first_line.as_ref().filter(|_| is_first)
                && !is_inline
            {
                add(fitted.unwrap_or(style));
            }
            if !own.is(flag::ANONYMOUS) {
                add(fitted
                    .filter(|_| !is_first || is_inline)
                    .unwrap_or(&own.style));
            }
            if ends_lines(own) {
                break;
            }
            at = own.parent;
        }
        found.reverse();
        found
    }

    /// Puts lines where the element that asks for them has them: at its base
    /// line, and between its ends if they are moved. `holder` is its part of the
    /// line, or something in the line if it is a block.
    fn fit_lines(
        &self,
        lines: &mut Lines,
        spot: u32,
        holder: u32,
        is_inline: bool,
        style: &Rc<Style>,
    ) {
        let mut whole = holder;
        if !is_inline {
            while !matches!(self.spot(whole).fragment.shape, Shape::Line(_)) {
                if whole == 0 {
                    return;
                }
                whole = self.spot(whole).parent;
            }
        }
        let (mut x, mut y) = (0.0, 0.0);
        let mut at = spot;
        while at != whole {
            let own = self.spot(at);
            (x, y) = (x + own.at.x.to_f32(), y + own.at.y.to_f32());
            if at == 0 {
                return;
            }
            at = own.parent;
        }
        let text = &self.spot(spot).fragment;
        let around = &self.spot(whole).fragment;
        let (Shape::Text(part), axes) = (&text.shape, text.axes) else {
            return;
        };
        let (starts, ends, base) = match around.shape {
            Shape::Inline(starts, ends, base) => (starts, ends, base.to_f32()),
            Shape::Line(base) => (true, true, base.to_f32()),
            _ => return,
        };
        let own = part.baseline.to_f32();
        lines.down = if !axes.is_vertical {
            base - (y + text.size.height.to_f32() - own)
        } else {
            let there = if axes.is_flipped {
                around.size.width.to_f32() - base
            } else {
                base
            };
            if axes.is_rising {
                there - (x + own)
            } else {
                x + own - there
            }
        };
        if lines.down.abs() < 0.02 {
            lines.down = 0.0;
        }
        let inset = style.get(Property::TEXT_DECORATION_INSET);
        if *inset == Property::TEXT_DECORATION_INSET.initial() {
            return;
        }
        let (length, before) = match (axes.is_vertical, axes.is_rising) {
            (false, _) => (text.size.width.to_f32(), x),
            (true, false) => (text.size.height.to_f32(), y),
            (true, true) => {
                let height = text.size.height.to_f32();
                (height, around.size.height.to_f32() - y - height)
            }
        };
        let (padding, border) = (&around.padding, &around.border);
        let edge = |side: usize| (padding[side] + border[side]).to_f32();
        let is_cloned = style.word(Property::BOX_DECORATION_BREAK) == Word::CLONE;
        let (left, right) = if is_inline {
            let (whole, first, last) = match (axes.is_vertical, axes.is_rising) {
                (false, _) => (around.size.width, 3, 1),
                (true, false) => (around.size.height, 0, 2),
                (true, true) => (around.size.height, 2, 0),
            };
            (edge(first), whole.to_f32() - edge(last))
        } else {
            reach_of(around)
        };
        let (all, starts, ends) = match (is_inline, is_cloned) {
            (true, true) => (self.outer_length(whole), true, true),
            (true, false) => {
                let parts = self.view.spots_of(around.id);
                let all = parts.map(|part| self.outer_length(part)).sum();
                (all, starts, ends)
            }
            (false, true) => (right - left, true, true),
            (false, false) => self.lines_around(whole),
        };
        let share = |at: usize| {
            let items = inset.items();
            let own = items.get(at).or(items.first());
            let own = own.and_then(|own| own.resolve(f64::from(all)));
            own.map_or(lines.width, |own| own as f32)
        };
        let (mut first, mut last) = (share(0), share(1));
        let (mut starts, mut ends) = (starts, ends);
        let is_backwards = self.view.tree[around.id].style.word(Property::DIRECTION) == Word::RTL;
        if is_backwards {
            (first, last) = (last, first);
            if !is_inline {
                (starts, ends) = (ends, starts);
            }
        }
        let first = if starts { first } else { 0.0 };
        let last = if ends { last } else { 0.0 };
        let from = if before <= left + 0.05 {
            left + first
        } else {
            before.max(left + first)
        };
        let to = if before + length >= right - 0.05 {
            right - last
        } else {
            (before + length).min(right - last)
        };
        lines.span = Some((from - before, to - before));
    }

    /// Returns how long a part of an inline box is along its line, its padding
    /// and borders with it.
    fn outer_length(&self, part: u32) -> f32 {
        let own = &self.spot(part).fragment;
        if own.axes.is_vertical {
            own.size.height.to_f32()
        } else {
            own.size.width.to_f32()
        }
    }

    /// Returns how long the lines of the block of a line are together, and
    /// whether that line is the first and the last of them.
    fn lines_around(&self, line: u32) -> (f32, bool, bool) {
        let block = &self.spot(self.spot(line).parent).fragment;
        let this = &self.spot(line).fragment;
        let mut all = 0.0;
        let (mut first, mut last) = (None, None);
        for child in &block.children {
            if matches!(child.fragment.shape, Shape::Line(_)) {
                let (low, high) = reach_of(&child.fragment);
                all += high - low;
                first = first.or(Some(&child.fragment));
                last = Some(&child.fragment);
            }
        }
        let is_this = |own: Option<&Rc<Fragment>>| own.is_some_and(|own| Rc::ptr_eq(own, this));
        (all, is_this(first), is_this(last))
    }

    /// Reads the lines a style asks for.
    fn lines_of(&self, style: &Rc<Style>, value: &Value) -> Lines {
        let has = |word: Word| value.items().iter().any(|item| item.is(word));
        let used = self.book.set(style).first();
        let (size, scale) = (style.font_size() as f32, used.scale());
        let width = match style.get(Property::TEXT_DECORATION_THICKNESS) {
            Value::Word(Word::FROM_FONT) if used.metrics.underline_thickness > 0.0 => {
                used.metrics.underline_thickness * scale
            }
            Value::Word(_) => size / 10.0,
            other => other.resolve(f64::from(size)).unwrap_or(1.0) as f32,
        };
        let grows = self.scale as f32;
        let width = (width * grows).floor().max(1.0) / grows;
        let position = style.get(Property::TEXT_UNDERLINE_POSITION).items();
        let is_at = |word: Word| position.iter().any(|item| item.is(word));
        let offset = style.get(Property::TEXT_UNDERLINE_OFFSET);
        let offset = offset.resolve(f64::from(size)).map(|own| own as f32);
        let is_central = layout::inline::is_central(style);
        let below = if is_at(Word::UNDER) || is_central {
            used.descent + offset.unwrap_or(0.0)
        } else if is_at(Word::FROM_FONT) {
            -used.metrics.underline_position * scale - width / 2.0 + offset.unwrap_or(0.0)
        } else {
            offset.unwrap_or_else(|| (width / 2.0).ceil().max(1.0))
        };
        Lines {
            has: [
                has(Word::UNDERLINE),
                has(Word::OVERLINE),
                has(Word::LINE_THROUGH),
            ],
            look: style.word(Property::TEXT_DECORATION_STYLE),
            color: style.rgba(Property::TEXT_DECORATION_COLOR).0,
            width,
            below,
            middle: used.ascent / 3.0,
            skips: style.word(Property::TEXT_DECORATION_SKIP_INK) != Word::NONE,
            down: 0.0,
            ascent: used.ascent.round(),
            span: None,
            trim: (0.0, 0.0),
            is_central,
            is_over: is_central && is_at(Word::RIGHT),
        }
    }

    /// Returns how far the lines of a text go beyond it, if a spot is one.
    pub(crate) fn text_reach(&self, spot: u32) -> f32 {
        match &self.spot(spot).fragment.shape {
            Shape::Text(part) => self.lines_reach(&self.lines(spot, part.paragraph.is_first)),
            _ => 0.0,
        }
    }

    /// Returns how far lines go beyond a text.
    fn lines_reach(&self, lines: &[Lines]) -> f32 {
        let far = lines.iter().map(|own| {
            let (from, to) = own.span.unwrap_or_default();
            let away = own.down.abs() + own.width * 4.0 + own.below.abs() + own.ascent;
            away.max(-from).max(to.abs())
        });
        far.fold(0.0, f32::max)
    }

    /// Paints glyphs.
    fn letters(&mut self, ready: &Ready, matrix: &Matrix, paint: &Paint) {
        let line = matrix.after(&ready.line);
        let layer = self.layer();
        let clip = layer.clips.last().expect("there is always one");
        for own in &ready.letters {
            let run = Run {
                font: &own.used.font,
                size: own.size,
                lean: own.used.lean,
                bold: own.used.bold,
                glyphs: &own.glyphs,
                text: &own.texts,
            };
            let matrix = own.map(matrix, &line);
            paint::draw_glyphs(&mut layer.surface, &run, &matrix, paint, clip);
        }
    }

    /// Paints the edges of glyphs.
    fn edges(&mut self, ready: &Ready, matrix: &Matrix, width: f32, paint: &Paint) {
        let line = matrix.after(&ready.line);
        let pen = Stroke {
            width,
            ..Stroke::default()
        };
        for own in &ready.letters {
            let run = Run {
                font: &own.used.font,
                size: own.size,
                lean: own.used.lean,
                bold: own.used.bold,
                glyphs: &own.glyphs,
                text: &[],
            };
            let matrix = own.map(matrix, &line);
            let scale = matrix.xx.hypot(matrix.yx);
            for (glyph, point) in &own.glyphs {
                let outline = paint::glyph_outline(&run, *glyph);
                let made = paint::stroke(&outline, &pen, scale);
                let moved = matrix.after(&Matrix {
                    dx: point.x,
                    dy: point.y,
                    ..Matrix::IDENTITY
                });
                self.fill(&made, &moved, Rule::NonZero, paint);
            }
        }
    }

    /// Paints one of the lines that go with a text. `which` is its place in
    /// `has`, and `color` replaces its color.
    fn text_line(
        &mut self,
        ready: &Ready,
        own: &Lines,
        which: usize,
        matrix: &Matrix,
        color: Option<[u8; 4]>,
    ) {
        if !own.has[which] {
            return;
        }
        let paint = Paint::color(color.unwrap_or(own.color));
        let line = matrix.after(&ready.line);
        let width = own.width;
        let ascent = if own.down == 0.0 && !own.is_central {
            ready.ascent
        } else {
            own.ascent
        };
        let top = match which {
            0 if own.is_over => own.down - ascent - width,
            0 => own.down + own.below,
            1 => own.down - ascent - width,
            _ => -own.middle - width / 2.0,
        };
        let whole = (ready.from, ready.from + ready.width);
        let (mut from, mut to) = own.span.unwrap_or(whole);
        let (lead, trail) = own.trim;
        if own.span.is_none() && (lead > 0.0 || trail > 0.0) {
            (from, to) = (from + lead, to - trail);
            if to <= from {
                return;
            }
        }
        let rows: &[f32] = if own.look == Word::DOUBLE {
            match which {
                1 => &[0.0, -2.0],
                _ => &[0.0, 2.0],
            }
        } else {
            &[0.0]
        };
        for row in rows {
            let top = top + row * width;
            let rect = Rect::new(from, top, (to - from).max(0.0), width);
            let rect = self.snap(&rect, &line);
            match own.look {
                Word::DOTTED | Word::DASHED | Word::WAVY => {
                    self.special_line(&rect, own.look, width, &line, &paint);
                }
                _ if own.skips && which < 2 => {
                    for (from, to) in gaps(ready, &rect, width) {
                        let part = Rect::new(from, rect.y, to - from, rect.height);
                        self.fill_rect(&part, &line, &paint);
                    }
                }
                _ => self.fill_rect(&rect, &line, &paint),
            }
        }
    }

    /// Paints a line of dots, dashes or waves.
    fn special_line(&mut self, rect: &Rect, look: Word, width: f32, line: &Matrix, paint: &Paint) {
        let middle = rect.y + rect.height / 2.0;
        let mut outline = Outline::default();
        let mut pen = Stroke {
            width,
            ..Stroke::default()
        };
        outline
            .segments
            .push(Segment::Move(Point::new(rect.x, middle)));
        if look == Word::WAVY {
            let step = width * 2.0 + 1.0;
            let high = width * 1.5 + 1.0;
            let mut at = rect.x;
            let mut is_up = true;
            while at < rect.right() {
                let bend = if is_up { middle - high } else { middle + high };
                let one = Point::new(at + step / 2.0, bend);
                at += step;
                outline
                    .segments
                    .push(Segment::Quad(one, Point::new(at, middle)));
                is_up = !is_up;
            }
        } else {
            let is_round = look == Word::DOTTED && width > 1.5;
            pen.dashes = match look {
                Word::DOTTED if is_round => vec![0.0, width * 2.0],
                Word::DOTTED => vec![width, width],
                _ => vec![width * 3.0, width * 2.0],
            };
            if is_round {
                pen.cap = Cap::Round;
                pen.has_dots = true;
                pen.offset = -width / 2.0;
            }
            let end = Point::new(rect.right(), middle);
            outline.segments.push(Segment::Line(end));
        }
        let scale = line.xx.hypot(line.yx);
        let made = paint::stroke(&outline, &pen, scale);
        let mut around = Outline::default();
        let far = width * 4.0 + 4.0;
        let cut = Rect::new(rect.x, rect.y - far, rect.width, rect.height + far * 2.0);
        paint::add_rect(&mut around, &cut);
        self.within(&around, line, Rule::NonZero, |painter| {
            painter.fill(&made, line, Rule::NonZero, paint);
        });
    }

    /// Paints marks beside letters.
    fn marks(
        &mut self,
        ready: &Ready,
        style: &Rc<Style>,
        is_vertical: bool,
        matrix: &Matrix,
        tint: Option<[u8; 4]>,
    ) {
        let value = style.get(Property::TEXT_EMPHASIS_STYLE);
        let Some(text) = mark(value, is_vertical) else {
            return;
        };
        let color = tint.unwrap_or_else(|| style.rgba(Property::TEXT_EMPHASIS_COLOR).0);
        let mut small = (**style).clone();
        let size = Value::Size(style.font_size() / 2.0, css::Unit::Px);
        small.set(Property::FONT_SIZE, size);
        let small = self.book.set(&Rc::new(small));
        let is_upright = layout::inline::is_central(style);
        let direction = if is_upright {
            Direction::DownUpright
        } else {
            Direction::Right
        };
        let shaped = small.shape(&text, "", direction, Spacing::default());
        let position = style.get(Property::TEXT_EMPHASIS_POSITION).items();
        let is_under = layout::is_marked_under(position, is_vertical);
        let half = shaped.width / 2.0;
        let mut letters = Vec::new();

        let near = small.first();
        let down = if is_under {
            ready.descent + near.ascent.round()
        } else {
            -ready.ascent - near.descent.round()
        };
        let beside = (near.ascent + near.descent) / 2.0;
        let side = if is_under {
            -ready.descent - beside
        } else {
            ready.ascent + beside
        };
        let first = self.book.set(style).first().clone();
        let column = ready.line.dx + (first.ascent - first.descent) / 2.0 + side;
        for piece in &shaped.pieces {
            let mut glyphs = Vec::new();
            for middle in &ready.middles {
                let mut at = middle - half;
                for glyph in &piece.glyphs {
                    let place = if piece.is_upright {
                        Point::new(column + glyph.x, at - glyph.y)
                    } else {
                        Point::new(at + glyph.x, down - glyph.y)
                    };
                    glyphs.push((glyph.id, place));
                    at += glyph.advance;
                }
            }
            letters.push(Letters {
                used: piece.used.clone(),
                size: piece.size,
                glyphs,
                texts: Vec::new(),
                is_upright: piece.is_upright,
                squeeze: (1.0, 0.0),
            });
        }
        let own = Ready {
            letters,
            middles: Vec::new(),
            ..*ready
        };
        self.letters(&own, matrix, &Paint::color(color));
    }

    /// Paints a text in one color, with its lines.
    fn whole_text(&mut self, ready: &Ready, lines: &[Lines], matrix: &Matrix, color: [u8; 4]) {
        for which in [0, 1] {
            for own in lines {
                self.text_line(ready, own, which, matrix, Some(color));
            }
        }
        self.letters(ready, matrix, &Paint::color(color));
        for own in lines {
            self.text_line(ready, own, 2, matrix, Some(color));
        }
    }

    /// Paints one shadow of a text with its lines. `around` is the room the text
    /// takes.
    fn shadow(
        &mut self,
        ready: &Ready,
        lines: &[Lines],
        style: &Rc<Style>,
        shadow: &Shadow,
        around: &Rect,
        matrix: &Matrix,
    ) {
        let color = css::color::resolve(shadow.color, &self.around(style));
        let color = color.map_or([0; 4], |own| own.to_rgba().0);
        if color[3] == 0 {
            return;
        }
        let moved = matrix.after(&Matrix {
            dx: shadow.x,
            dy: shadow.y,
            ..Matrix::IDENTITY
        });
        let deviation = shadow.blur * matrix.xx.hypot(matrix.yx) / 2.0;
        if deviation < 0.05 {
            self.whole_text(ready, lines, &moved, color);
            return;
        }
        let reach = deviation * 3.0;
        let own = Area::around(&around.mapped(&moved).grown(reach));
        let clip = self.clip_area();
        let far = reach.ceil() as i32;
        let clip = Area::new(
            clip.left - far,
            clip.top - far,
            clip.right + far,
            clip.bottom + far,
        );
        let own = own.shared(&clip);
        let made = self.apart(own, |painter| {
            let moved = Matrix {
                dx: moved.dx - own.left as f32,
                dy: moved.dy - own.top as f32,
                ..moved
            };
            painter.whole_text(ready, lines, &moved, color);
        });
        if let Some((mut surface, at)) = made {
            paint::apply_filter(&mut surface, &[Filter::Blur(deviation, deviation)]);
            self.draw(surface, at, 1.0, Blend::Over);
        }
    }

    /// Splits a text where highlights start and end. Returns nothing if none is
    /// on it.
    fn lit(&self, fragment: &Fragment, part: &TextPart, style: &Rc<Style>) -> Vec<Lit> {
        let mut parts = Vec::new();
        for origin in &part.paragraph.origins {
            if origin.end <= part.start || origin.start >= part.end {
                continue;
            }
            let length = origin.end - origin.start;
            for own in self.stage.highlights(origin.node) {
                let place = |byte: u32| {
                    let byte = byte.saturating_sub(origin.first).min(length);
                    (origin.start + byte).clamp(part.start, part.end)
                };
                let (from, to) = (place(own.from), place(own.to));
                if from < to {
                    parts.push((from, to, own.overlay));
                }
            }
        }
        if parts.is_empty() {
            return Vec::new();
        }
        let mut edges = vec![part.start, part.end];
        edges.extend(parts.iter().flat_map(|(from, to, _)| [*from, *to]));
        edges.sort_unstable();
        edges.dedup();
        let (width, height) = (fragment.size.width.to_f32(), fragment.size.height.to_f32());
        let axes = fragment.axes;
        let whole = if axes.is_vertical { height } else { width };
        let is_reversed = part.paragraph.items[part.item as usize].level % 2 == 1;
        let pieces = edges.windows(2).map(|edge| {
            let (from, to) = (edge[0], edge[1]);
            let end = if to == part.end {
                whole
            } else {
                part.reach(to)
            };
            let (mut first, mut last) = (part.reach(from), end);
            if is_reversed {
                (first, last) = (whole - last, whole - first);
            }
            let rect = match (axes.is_vertical, axes.is_rising) {
                (false, _) => Rect::new(first, 0.0, last - first, height),
                (true, false) => Rect::new(0.0, first, width, last - first),
                (true, true) => Rect::new(0.0, height - last, width, last - first),
            };
            let mut ready = self.ready(fragment, part, style, Some((from, to)));
            (ready.from, ready.width) = (first, last - first);
            let on = parts.iter().filter(|own| own.0 <= from && to <= own.1);
            let styles: Vec<Rc<Style>> = on.clone().map(|own| own.2.style.clone()).collect();
            let lines = styles.iter().filter_map(|style| {
                let value = style.get(Property::TEXT_DECORATION_LINE);
                (!value.is(Word::NONE)).then(|| self.lines_of(style, value))
            });
            Lit {
                rect,
                ready,
                color: on.filter_map(|own| own.2.letters()).last(),
                lines_through: lines.collect(),
                styles,
            }
        });
        pieces.collect()
    }

    /// Returns a text as it is shown, with the map from it to the pixels. It is
    /// less than its spot has if its line is too long.
    fn shown_text(&self, spot: u32) -> Option<(Cow<'a, Fragment>, Matrix)> {
        let matrix = self.matrix(spot)?;
        Some(match self.elision.changed.get(&spot) {
            Some((fragment, by)) => {
                let moved = Matrix {
                    dx: by.x.to_f32(),
                    dy: by.y.to_f32(),
                    ..Matrix::IDENTITY
                };
                let fragment = Fragment::clone(fragment);
                (Cow::Owned(fragment), matrix.after(&moved))
            }
            None => (Cow::Borrowed(&self.spot(spot).fragment), matrix),
        })
    }

    /// Paints a text.
    pub(crate) fn text(&mut self, spot: u32) {
        let Some((fragment, matrix)) = self.shown_text(spot) else {
            return;
        };
        let Shape::Text(part) = &fragment.shape else {
            return;
        };
        let (width, height) = (fragment.size.width.to_f32(), fragment.size.height.to_f32());
        let style = self.style(spot);
        let lines = self.lines(spot, part.paragraph.is_first);
        let far = (style.font_size() as f32).max(self.lines_reach(&lines));
        let around = Rect::new(0.0, 0.0, width, height).grown(far);
        let value = style.get(Property::TEXT_SHADOW);
        let area = Area::around(&around.mapped(&matrix));
        if value.is(Word::NONE) && area.shared(&self.clip_area()).is_empty() {
            return;
        }
        let ready = self.ready(&fragment, part, style, None);
        let lit = self.lit(&fragment, part, style);
        for own in &lit {
            for style in &own.styles {
                let paint = Paint::color(style.rgba(Property::BACKGROUND_COLOR).0);
                let rect = self.snap(&own.rect, &matrix);
                self.fill_rect(&rect, &matrix, &paint);
            }
        }
        for shadow in shadows(value).rev() {
            self.shadow(&ready, &lines, style, &shadow, &around, &matrix);
        }
        for own in &lit {
            for (style, shadow) in own.styles.iter().flat_map(|style| {
                let all = shadows(style.get(Property::TEXT_SHADOW)).rev();
                all.map(move |shadow| (style, shadow))
            }) {
                self.shadow(&own.ready, &[], style, &shadow, &around, &matrix);
            }
        }
        for which in [0, 1] {
            for own in &lines {
                self.text_line(&ready, own, which, &matrix, None);
            }
        }
        for own in &lit {
            for which in [0, 1] {
                let over = own.lines_through.iter();
                over.for_each(|line| self.text_line(&own.ready, line, which, &matrix, None));
            }
        }
        let color = style.rgba(Property::WEBKIT_TEXT_FILL_COLOR).0;
        let edge = style.px(Property::WEBKIT_TEXT_STROKE_WIDTH) as f32;
        let edge_color = style.rgba(Property::WEBKIT_TEXT_STROKE_COLOR).0;
        let order = style.get(Property::PAINT_ORDER).items();
        let find = |word: Word| order.iter().position(|item| item.is(word)).unwrap_or(9);
        let is_edge_first = find(Word::STROKE) < find(Word::FILL);
        let has_edge = edge > 0.0 && edge_color[3] > 0;
        if has_edge && is_edge_first {
            self.edges(&ready, &matrix, edge, &Paint::color(edge_color));
        }
        if lit.is_empty() && color[3] > 0 {
            self.letters(&ready, &matrix, &Paint::color(color));
        }
        for own in &lit {
            let color = own.color.unwrap_or(color);
            if color[3] > 0 {
                self.letters(&own.ready, &matrix, &Paint::color(color));
            }
        }
        if has_edge && !is_edge_first {
            self.edges(&ready, &matrix, edge, &Paint::color(edge_color));
        }
        if !self.view.is_ellipsis(spot) {
            self.marks(&ready, style, fragment.axes.is_vertical, &matrix, None);
        }
        for own in &lines {
            self.text_line(&ready, own, 2, &matrix, None);
        }
        for own in &lit {
            let over = own.lines_through.iter();
            over.for_each(|line| self.text_line(&own.ready, line, 2, &matrix, None));
        }
    }

    /// Paints the glyphs of a spot in black, if it is a text that is seen.
    pub(crate) fn text_mask(&mut self, spot: u32) {
        let style = self.style(spot);
        if style.word(Property::VISIBILITY) != Word::VISIBLE || self.elision.hides(spot) {
            return;
        }
        let Some((fragment, matrix)) = self.shown_text(spot) else {
            return;
        };
        let Shape::Text(part) = &fragment.shape else {
            return;
        };
        let ready = self.ready(&fragment, part, style, None);
        let lines = self.lines(spot, part.paragraph.is_first);
        self.whole_text(&ready, &lines, &matrix, [0, 0, 0, 255]);
        let black = Some([0, 0, 0, 255]);
        self.marks(&ready, style, fragment.axes.is_vertical, &matrix, black);
    }
}

/// Returns the parts of a line that do not touch letters.
fn gaps(ready: &Ready, rect: &Rect, width: f32) -> Vec<(f32, f32)> {
    let (low, high) = (rect.y, rect.bottom());
    let mut holes: Vec<(f32, f32)> = Vec::new();
    for own in ready.letters.iter().filter(|own| !own.is_upright) {
        if own.used.font.face.has_colors() {
            continue;
        }
        let run = Run {
            font: &own.used.font,
            size: own.size,
            lean: own.used.lean,
            bold: 0.0,
            glyphs: &[],
            text: &[],
        };
        for (glyph, point) in &own.glyphs {
            let outline = paint::glyph_outline(&run, *glyph);
            if let Some((left, right)) = crossings(&outline, *point, low, high) {
                holes.push((left - width, right + width));
            }
        }
    }
    holes.sort_by(|one, other| one.0.total_cmp(&other.0));
    let mut parts = Vec::with_capacity(holes.len() + 1);
    let mut at = rect.x;
    for (left, right) in holes {
        if left > at {
            parts.push((at, left.min(rect.right())));
        }
        at = at.max(right);
    }
    if at < rect.right() {
        parts.push((at, rect.right()));
    }
    parts
}
