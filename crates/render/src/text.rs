//! Text with its shadows, lines and marks.

use crate::decor::shadows;
use crate::painter::Painter;
use css::style::Style;
use css::value::Value;
use css::{Property, Word};
use layout::fragment::{Shape, TextPart};
use layout::inline::ItemKind;
use layout::shaping::{Direction, Shaped, Spacing};
use layout::tree::{BoxId, flag};
use layout::{Fragment, Used};
use paint::{Area, Blend, Filter, Matrix, Outline, Paint, Point, Rect, Rule, Run, Segment};
use paint::{Cap, Stroke};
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
}

/// A text ready to be painted.
struct Ready {
    /// Its glyphs.
    letters: Vec<Letters>,
    /// The middles of letters along the line, for marks.
    middles: Vec<f32>,
    /// How long it is.
    width: f32,
    /// How far letters go up.
    ascent: f32,
    /// How far they go down.
    descent: f32,
    /// The map from the line to the corner of the text.
    line: Matrix,
    /// The dots after text that is cut off, with their color, which are those
    /// of the block that cuts it off.
    dots: Option<(Box<Ready>, [u8; 4])>,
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
/// tells which letters get marks.
fn collect(
    ready: &mut Ready,
    shaped: &Shaped,
    base: Matrix,
    at: &mut f32,
    text: Option<&str>,
    is_wanted: impl Fn(u32) -> bool,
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

impl Painter<'_> {
    /// Gets the glyphs of a text ready.
    fn ready(&self, fragment: &Fragment, part: &TextPart, style: &Rc<Style>) -> Ready {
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
            dots: None,
        };
        let item = &part.paragraph.items[part.item as usize];
        let ItemKind::Text(run) = &item.kind else {
            return ready;
        };
        let (from, to) = (part.start - item.start, part.end - item.start);
        let to = part.cut.map_or(to, |(cut, _)| cut - item.start);
        let text = &part.paragraph.text[item.start as usize..item.end as usize];
        let mut at = 0.0;
        let more = |cluster: u32| {
            let is_space =
                part.stretch != 0.0 && text[cluster as usize..].starts_with([' ', '\u{a0}']);
            if is_space { part.stretch } else { 0.0 }
        };
        let is_wanted = |cluster: u32| cluster >= from && cluster < to;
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
            more,
            is_marked,
        );
        if part.has_hyphen {
            let set = self.book.set(style);
            let has = |c: char| set.first().font.glyph(c) != 0;
            let text = match style.get(Property::HYPHENATE_CHARACTER) {
                Value::Text(text) => text.to_string(),
                _ if has('\u{2010}') => "\u{2010}".to_owned(),
                _ => "-".to_owned(),
            };
            let made = set.shape(&text, "", Direction::Right, Spacing::default());
            if item.level % 2 == 1 {
                at = -made.width;
            }
            let said = self.is_noting().then_some(text.as_str());
            collect(
                &mut ready,
                &made,
                line,
                &mut at,
                said,
                |_| true,
                |_| 0.0,
                |_| false,
            );
        }
        if layout::inline::is_central(style) {
            let first = self.book.set(style).first();
            ready.line.dx -= (first.ascent - first.descent) / 2.0;
        }
        let block = part.cut.and_then(|(_, block)| block);
        if let Some(block) = block.map(|id| &self.view.tree[id].style)
            && block.word(Property::VISIBILITY) == Word::VISIBLE
        {
            let made =
                self.book
                    .set(block)
                    .shape("\u{2026}", "", Direction::Right, Spacing::default());
            if item.level % 2 == 1 {
                at = -made.width;
            }
            let mut dots = Ready {
                letters: Vec::new(),
                middles: Vec::new(),
                dots: None,
                ..ready
            };
            let line = ready.line;
            collect(
                &mut dots,
                &made,
                line,
                &mut at,
                self.is_noting().then_some("\u{2026}"),
                |_| true,
                |_| 0.0,
                |_| false,
            );
            let color = block.rgba(Property::WEBKIT_TEXT_FILL_COLOR).0;
            ready.dots = Some((Box::new(dots), color));
        }
        ready
    }

    /// Returns the lines that go with a text, those of elements further out
    /// first.
    fn lines(&self, id: BoxId, is_first: bool) -> Vec<Lines> {
        let tree = &self.view.tree;
        let mut found = Vec::new();
        let mut at = tree[id].parent;
        while at != BoxId::VIEW {
            let own = &tree[at];
            if let Some(style) = own.first_line.as_ref().filter(|_| is_first)
                && !own.is_inline_box()
            {
                let value = style.get(Property::TEXT_DECORATION_LINE);
                if !value.is(Word::NONE) {
                    found.push(self.lines_of(style, value));
                }
            }
            let value = own.style.get(Property::TEXT_DECORATION_LINE);
            if !value.is(Word::NONE) && !own.is(flag::ANONYMOUS) {
                found.push(self.lines_of(&own.style, value));
            }
            let is_apart =
                own.is(flag::FLOATS | flag::OUT) || own.is_inline_level() && !own.is_inline_box();
            if is_apart {
                break;
            }
            at = own.parent;
        }
        found.reverse();
        found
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
        let width = (width * grows).round().max(1.0) / grows;
        let position = style.get(Property::TEXT_UNDERLINE_POSITION).items();
        let is_at = |word: Word| position.iter().any(|item| item.is(word));
        let offset = style.get(Property::TEXT_UNDERLINE_OFFSET);
        let offset = offset.resolve(f64::from(size)).map(|own| own as f32);
        let below = if is_at(Word::UNDER) {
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
        }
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
            let matrix = if own.is_upright { matrix } else { &line };
            paint::draw_glyphs(&mut layer.surface, &run, matrix, paint, clip);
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
            let matrix = if own.is_upright { matrix } else { &line };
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
        let top = match which {
            0 => own.below,
            1 => -ready.ascent - width,
            _ => -own.middle - width / 2.0,
        };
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
            let rect = Rect::new(0.0, top, ready.width, width);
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
        let set = self.book.set(style);
        let is_upright = layout::inline::is_central(style);
        let direction = if is_upright {
            Direction::DownUpright
        } else {
            Direction::Right
        };
        let shaped = set.shape(&text, "", direction, Spacing::default());
        let position = style.get(Property::TEXT_EMPHASIS_POSITION).items();
        let is_under = position.iter().any(|item| item.is(Word::UNDER))
            || is_vertical && position.iter().any(|item| item.is(Word::LEFT));
        let half = shaped.width / 4.0;
        let mut letters = Vec::new();
        let first = set.first();
        let down = if is_under {
            ready.descent + (first.ascent / 2.0).round()
        } else {
            -ready.ascent - (first.descent / 2.0).round()
        };
        let quarter = style.font_size() as f32 / 4.0;
        let side = if is_under {
            -ready.descent - quarter
        } else {
            ready.ascent + quarter
        };
        let column = ready.line.dx + (first.ascent - first.descent) / 2.0 + side;
        for piece in &shaped.pieces {
            let mut glyphs = Vec::new();
            for middle in &ready.middles {
                let mut at = middle - half;
                for glyph in &piece.glyphs {
                    let place = if piece.is_upright {
                        Point::new(column + glyph.x / 2.0, at - glyph.y / 2.0)
                    } else {
                        Point::new(at + glyph.x / 2.0, down - glyph.y / 2.0)
                    };
                    glyphs.push((glyph.id, place));
                    at += glyph.advance / 2.0;
                }
            }
            letters.push(Letters {
                used: piece.used.clone(),
                size: piece.size / 2.0,
                glyphs,
                texts: Vec::new(),
                is_upright: piece.is_upright,
            });
        }
        let own = Ready {
            letters,
            middles: Vec::new(),
            dots: None,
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
        if let Some((dots, _)) = &ready.dots {
            self.letters(dots, matrix, &Paint::color(color));
        }
        for own in lines {
            self.text_line(ready, own, 2, matrix, Some(color));
        }
    }

    /// Paints a text.
    pub(crate) fn text(&mut self, spot: u32) {
        let Some(matrix) = self.matrix(spot) else {
            return;
        };
        let fragment = &self.spot(spot).fragment;
        let Shape::Text(part) = &fragment.shape else {
            return;
        };
        let (width, height) = (fragment.size.width.to_f32(), fragment.size.height.to_f32());
        let style = self.style(spot);
        let far = style.font_size() as f32;
        let around = Rect::new(0.0, 0.0, width, height).grown(far);
        let value = style.get(Property::TEXT_SHADOW);
        let area = Area::around(&around.mapped(&matrix));
        if value.is(Word::NONE) && area.shared(&self.clip_area()).is_empty() {
            return;
        }
        let ready = self.ready(fragment, part, style);
        let lines = self.lines(fragment.id, part.paragraph.is_first);
        let grows = matrix.xx.hypot(matrix.yx);
        for shadow in shadows(value).rev() {
            let color = css::color::resolve(shadow.color, &self.around(style));
            let color = color.map_or([0; 4], |own| own.to_rgba().0);
            if color[3] == 0 {
                continue;
            }
            let moved = matrix.after(&Matrix {
                dx: shadow.x,
                dy: shadow.y,
                ..Matrix::IDENTITY
            });
            let deviation = shadow.blur * grows / 2.0;
            if deviation < 0.05 {
                self.whole_text(&ready, &lines, &moved, color);
                continue;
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
                painter.whole_text(&ready, &lines, &moved, color);
            });
            if let Some((mut surface, at)) = made {
                paint::apply_filter(&mut surface, &[Filter::Blur(deviation, deviation)]);
                self.draw(surface, at, 1.0, Blend::Over);
            }
        }
        for which in [0, 1] {
            for own in &lines {
                self.text_line(&ready, own, which, &matrix, None);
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
        if color[3] > 0 {
            self.letters(&ready, &matrix, &Paint::color(color));
        }
        if has_edge && !is_edge_first {
            self.edges(&ready, &matrix, edge, &Paint::color(edge_color));
        }
        if let Some((dots, color)) = &ready.dots {
            self.letters(dots, &matrix, &Paint::color(*color));
        }
        self.marks(&ready, style, fragment.axes.is_vertical, &matrix, None);
        for own in &lines {
            self.text_line(&ready, own, 2, &matrix, None);
        }
    }

    /// Paints the glyphs of a spot in black, if it is a text that is seen.
    pub(crate) fn text_mask(&mut self, spot: u32) {
        let style = self.style(spot);
        let fragment = &self.spot(spot).fragment;
        let Shape::Text(part) = &fragment.shape else {
            return;
        };
        if style.word(Property::VISIBILITY) != Word::VISIBLE {
            return;
        }
        let Some(matrix) = self.matrix(spot) else {
            return;
        };
        let ready = self.ready(fragment, part, style);
        let lines = self.lines(fragment.id, part.paragraph.is_first);
        self.whole_text(&ready, &lines, &matrix, [0, 0, 0, 255]);
        let black = Some([0, 0, 0, 255]);
        self.marks(&ready, style, fragment.axes.is_vertical, &matrix, black);
    }
}

/// Returns the parts of a line that do not touch letters.
fn gaps(ready: &Ready, rect: &Rect, width: f32) -> Vec<(f32, f32)> {
    let (low, high) = (rect.y - width / 2.0, rect.bottom() + width / 2.0);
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
