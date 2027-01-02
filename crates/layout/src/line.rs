//! Putting what is in a line at its place: in the order it is read, on its base
//! lines and aligned to a side.

use crate::block::Room;
use crate::engine::{Engine, LetterSizes, length};
use crate::fragment::{Child, Edge, Fragment, Out, Shape, TextPart};
use crate::geometry::{Axes, Edges, Len, Logical};
use crate::inline::{ItemKind, Line, LineItem, Paragraph, is_central, other_fonts};
use crate::justify::{self, Gaps};
use crate::tree::{BoxId, Kind, flag};
use css::value::Value;
use css::{Property, Word};
use std::rc::Rc;
use unicode::bidi;

/// A line with everything at its place.
pub struct MadeLine {
    /// Its left side.
    pub left: Len,
    /// The line.
    pub fragment: Rc<Fragment>,
    /// What is placed further out: where it would be from the start of the
    /// line, and which edges would be there.
    pub outs: Vec<(BoxId, Logical, Logical<Edge>)>,
}

/// An element that is open in a line. The first one stands for the block.
struct Span {
    /// Its box.
    id: BoxId,
    /// The one around it.
    parent: usize,
    /// Whether it starts in the line.
    has_start: bool,
    /// Whether it ends in the line.
    has_end: bool,
    /// Its margins.
    margin: Edges,
    /// Its borders.
    border: Edges,
    /// Its paddings.
    padding: Edges,
    /// How far its letters go up from the base line.
    ascent: Len,
    /// How far they go down.
    descent: Len,
    /// How far up the line has to go for it.
    over: Len,
    /// How far down.
    under: Len,
    /// Where its base line is, down from that of its group.
    shift: Len,
    /// The group it is in.
    group: usize,
    /// Whether it makes the line higher.
    counts: bool,
    /// How many parts it still gets, from left to right.
    parts: usize,
    /// How many it gets in all.
    all: usize,
    /// Whether something of the line is in it.
    is_used: bool,
    /// Whether something that makes the line higher is in it, or it starts there.
    holds: bool,
    /// The level around it, if its direction is apart from that of the text
    /// around it and it starts in the line.
    apart: Option<u8>,
    /// Whether its text starts at the right.
    is_reversed: bool,
}

/// Elements that are put on a line together: those on its base line, or one
/// that is at its top or bottom.
struct Group {
    /// Where it is put.
    align: Word,
    /// How far up from its base line it goes.
    top: Len,
    /// How far down.
    bottom: Len,
    /// Whether something is in it.
    is_used: bool,
    /// Where its base line is, down from that of the line.
    shift: Len,
}

impl Group {
    /// Starts an empty one.
    fn new(align: Word) -> Group {
        Group {
            align,
            top: Len::ZERO,
            bottom: Len::ZERO,
            is_used: false,
            shift: Len::ZERO,
        }
    }

    /// Makes room between two places.
    fn add(&mut self, top: Len, bottom: Len) {
        if self.is_used {
            self.top = self.top.min(top);
            self.bottom = self.bottom.max(bottom);
        } else {
            (self.top, self.bottom) = (top, bottom);
            self.is_used = true;
        }
    }
}

/// Something in a line without anything in it.
struct Leaf {
    /// The element it is in.
    span: usize,
    /// The part of the line, or nothing for an element that is empty.
    part: Option<usize>,
    /// The level of its direction.
    level: u8,
    /// Where its base line is, down from that of its group.
    shift: Len,
    /// The group it is in.
    group: usize,
}

/// What is in a line, in the order it is seen.
enum Node {
    /// Something without anything in it.
    Leaf(usize),
    /// Space between letters that is in no element but the one around both.
    Gap(Len),
    /// A part of an element.
    Span(usize, Vec<Node>),
}

/// Where a part of a line gets wider.
#[derive(Clone, Copy, Default)]
struct PartGaps {
    /// After which letters.
    gaps: Gaps,
    /// The byte from which on it does not.
    end: u32,
    /// How many gaps it has.
    count: usize,
}

/// How a line is filled from left to right.
struct Placing<'p> {
    /// The text.
    paragraph: &'p Rc<Paragraph>,
    /// The line.
    line: &'p Line,
    /// The elements in it.
    spans: Vec<Span>,
    /// The groups.
    groups: Vec<Group>,
    /// Everything that is not an element.
    leaves: Vec<Leaf>,
    /// The levels around elements whose direction is apart from that of the text
    /// around them, with how many leaves are before.
    gaps: Vec<(usize, u8)>,
    /// How much wider spaces are made.
    stretch: f32,
    /// Where the parts of the line get wider, if it is justified.
    wider: Vec<PartGaps>,
    /// The first and the last part that is more than spaces.
    shown: Option<(usize, usize)>,
    /// Where its base line is, down from its top.
    baseline: Len,
    /// Its height.
    height: Len,
    /// How the lines run.
    axes: Axes,
    /// The size percentages of places are of.
    content: Logical<Option<Len>>,
    /// The level of the direction of the paragraph.
    base: u8,
}

/// A fragment with its place on a line, from its left and top.
type Seen = (Logical, Rc<Fragment>);

/// Reports whether marks of `text-emphasis-position` go below the letters,
/// which in lines that run down is at their left.
pub fn is_marked_under(position: &[Value], is_vertical: bool) -> bool {
    let below = if is_vertical { Word::LEFT } else { Word::UNDER };
    position.iter().any(|item| item.is(below))
}

/// Reports whether the first line is at the side letters go down to.
pub fn is_under_first(axes: Axes) -> bool {
    axes.is_vertical && !axes.is_flipped && !axes.is_rising
}

/// Returns the sides above and below letters.
fn over_under(axes: Axes, edges: &Edges) -> (Len, Len) {
    if is_under_first(axes) {
        (edges.end, edges.start)
    } else {
        (edges.start, edges.end)
    }
}

/// Returns how far letters go up and down, both the same if the base line goes
/// through their middle.
fn balance(ascent: Len, descent: Len, is_central: bool) -> (Len, Len) {
    if !is_central {
        return (ascent, descent);
    }
    let all = ascent + descent;
    (all - all.half(), all.half())
}

/// Puts the space between lines around letters.
fn lead(ascent: Len, descent: Len, height: Len) -> (Len, Len) {
    let free = height - ascent - descent;
    let over = Len(free.0.div_euclid(2)).floor();
    (ascent + over, height - ascent - over)
}

impl Engine<'_> {
    /// Finds out how far the letters of a box go up and down, and how far a line
    /// goes for it.
    pub fn find_letter_sizes(&self, id: BoxId) -> LetterSizes {
        let style = self.style(id);
        let set = self.book.set(style);
        let first = set.first();
        let ascent = Len::px(first.ascent.into());
        let descent = Len::px(first.descent.into());
        let (ascent, descent) = balance(ascent, descent, is_central(style));
        let (over, under) = lead(ascent, descent, self.line_height(style, id));
        (ascent, descent, over, under)
    }

    /// Makes a line go far enough for the marks beside the letters of a text,
    /// which take half as much as the letters do.
    fn make_room_for_marks(&self, text: BoxId, span: &mut Span) {
        let style = self.style(text);
        if matches!(
            style.get(Property::TEXT_EMPHASIS_STYLE),
            Value::Word(Word::NONE)
        ) {
            return;
        }
        let (ascent, descent, ..) = self.letter_sizes(text);
        let mark = Len(ascent.0 + descent.0).half();
        let position = style.get(Property::TEXT_EMPHASIS_POSITION).items();
        let is_vertical = style.word(Property::WRITING_MODE) != Word::HORIZONTAL_TB;
        let is_under = is_marked_under(position, is_vertical);
        if is_under {
            span.under = span.under.max(descent + mark);
        } else {
            span.over = span.over.max(ascent + mark);
        }
    }

    /// Returns where the base line of a box between letters is, down from the
    /// top of its margins.
    fn atom_baseline(&self, id: BoxId, part: &LineItem, axes: Axes) -> Len {
        let fragment = part.fragment.as_ref().expect("it is a box");
        let size = fragment.logical(axes).block;
        let (over, under) = over_under(axes, &part.margins);
        let whole = over + size + under;
        let own = &self.tree[id];
        let around = self.style(own.parent);
        let synthesized = if is_central(around) {
            whole.half()
        } else {
            whole
        };
        if own.is_replaced() || !fragment.axes.is_parallel(axes) {
            return synthesized;
        }
        let is_block = matches!(own.kind, Kind::Block);
        let is_cut = is_block && own.is(flag::CLIPS) && own.control.is_none();
        let is_column = own.is(flag::RUBY_COLUMN);
        let is_noted_below = is_column
            && own
                .children
                .last()
                .is_some_and(|last| !self.tree[*last].is(flag::ANONYMOUS));
        let found = if !is_block || is_noted_below {
            fragment.baseline
        } else {
            fragment.last_baseline
        };
        match found {
            Some(line) if !is_cut => {
                if is_under_first(axes) {
                    over + size - line
                } else {
                    over + line
                }
            }
            _ => synthesized,
        }
    }

    /// Returns how far down something is moved by `vertical-align`, its parts
    /// `alignment-baseline` and `baseline-shift` among them, or the side of the
    /// line it is at. `top` and `bottom` are how far it goes from its base
    /// line.
    fn vertical_shift(&self, id: BoxId, parent: &Span, top: Len, bottom: Len) -> Result<Len, Word> {
        let style = self.style(id);
        let value = style.get(Property::VERTICAL_ALIGN);
        let around = self.style(parent.id);
        let size = Len::px(around.font_size());
        let aligned = match value {
            Value::Word(Word::BASELINE) => self.baseline_shift_to(id, parent, (top, bottom)),
            Value::Word(word @ (Word::TOP | Word::BOTTOM)) => return Err(*word),
            Value::Word(Word::SUB) => Len((size.0 / 5 + 64) & !63),
            Value::Word(Word::SUPER) => -Len((size.0 / 3 + 64) & !63),
            Value::Word(Word::TEXT_TOP) => top - parent.ascent,
            Value::Word(Word::TEXT_BOTTOM) => parent.descent - bottom,
            Value::Word(Word::MIDDLE) => {
                let middle = Len((top.0 - bottom.0) / 2);
                if is_central(around) {
                    middle
                } else {
                    let set = self.book.set(around);
                    middle - Len::px(set.sizes().ex / 2.0)
                }
            }
            value => {
                let whole = self.line_height(style, id);
                -length(value, Some(whole)).unwrap_or_default()
            }
        };
        let moved = match style.get(Property::BASELINE_SHIFT) {
            Value::Word(word @ (Word::TOP | Word::BOTTOM)) => return Err(*word),
            Value::Word(Word::SUB) => Len((size.0 / 5 + 64) & !63),
            Value::Word(Word::SUPER) => -Len((size.0 / 3 + 64) & !63),
            Value::Word(_) => Len::ZERO,
            Value::Size(0.0, _) => Len::ZERO,
            value => -length(value, Some(self.line_height(style, id))).unwrap_or_default(),
        };
        Ok(aligned + moved)
    }

    /// Returns how far down something is moved so that the base line
    /// `alignment-baseline` names is at the same height in it as in what is
    /// around it. `edges` are how far it goes up and down from its own base
    /// line, which give the base lines of what has no letters.
    fn baseline_shift_to(&self, id: BoxId, parent: &Span, edges: (Len, Len)) -> Len {
        let named = self.style(id).word(Property::ALIGNMENT_BASELINE);
        let around = self.style(parent.id);
        let dominant = around.word(Property::DOMINANT_BASELINE);
        let is_usual = named == Word::BASELINE && dominant == Word::AUTO;
        if is_usual && !is_central(around) {
            return Len::ZERO;
        }
        let wanted = match named {
            Word::BASELINE if dominant != Word::AUTO => dominant,
            Word::BASELINE if is_central(around) => Word::CENTRAL,
            Word::BASELINE => Word::ALPHABETIC,
            named => named,
        };
        let in_parent = self.baseline_from_origin(around, wanted, is_central(around));
        let own = if matches!(self.tree[id].kind, Kind::Inline) {
            self.baseline_from_origin(self.style(id), wanted, is_central(around))
        } else if is_usual {
            Len::ZERO
        } else {
            let (over, under) = edges;
            match wanted {
                Word::TEXT_TOP | Word::TEXT_BEFORE_EDGE | Word::BEFORE_EDGE | Word::HANGING => over,
                Word::MIDDLE | Word::CENTRAL | Word::MATHEMATICAL => (over - under).half(),
                _ => -under,
            }
        };
        own - in_parent
    }

    /// Returns how far a base line of a style is above where letters are put:
    /// half way between their ascent and descent where lines are central, and
    /// on their own zero else.
    fn baseline_from_origin(
        &self,
        style: &Rc<css::style::Style>,
        name: Word,
        is_middle: bool,
    ) -> Len {
        let height = self.baseline_height(style, name);
        if !is_middle {
            return height;
        }
        let set = self.book.set(style);
        let used = set.first();
        height - Len::px(((used.ascent - used.descent) / 2.0).into())
    }

    /// Returns how far above the base line of letters a base line of the first
    /// font of a style is.
    fn baseline_height(&self, style: &Rc<css::style::Style>, name: Word) -> Len {
        let set = self.book.set(style);
        let used = set.first();
        let mark = |tag: &[u8; 4]| {
            let found = used.font.face.baseline_mark(tag);
            found.map(|at| at * used.scale())
        };
        let height = match name {
            Word::TEXT_TOP | Word::TEXT_BEFORE_EDGE | Word::BEFORE_EDGE => used.ascent,
            Word::TEXT_BOTTOM | Word::TEXT_AFTER_EDGE | Word::AFTER_EDGE => -used.descent,
            Word::MIDDLE => {
                let roman = mark(b"romn").unwrap_or(0.0);
                (roman + used.metrics.x_height * used.scale()) / 2.0
            }
            Word::CENTRAL => match (mark(b"idtp"), mark(b"ideo")) {
                (Some(over), Some(under)) => (over + under) / 2.0,
                _ => (used.ascent - used.descent) / 2.0,
            },
            Word::IDEOGRAPHIC => mark(b"ideo").unwrap_or(-used.descent),
            Word::MATHEMATICAL => mark(b"math").unwrap_or(used.ascent * 0.5),
            Word::HANGING => mark(b"hang").unwrap_or(used.ascent * 0.8),
            _ => mark(b"romn").unwrap_or(0.0),
        };
        Len::px(height.into())
    }

    /// Puts something on a line that goes up and down from its base line. Tells
    /// where that is, and in which group.
    fn put(
        &self,
        id: BoxId,
        parent: &Span,
        sizes: (Len, Len),
        groups: &mut Vec<Group>,
    ) -> (Len, usize) {
        match self.vertical_shift(id, parent, sizes.0, sizes.1) {
            Ok(shift) => (parent.shift + shift, parent.group),
            Err(side) => {
                groups.push(Group::new(side));
                (Len::ZERO, groups.len() - 1)
            }
        }
    }

    /// Opens an element in a line.
    fn open_span(
        &self,
        id: BoxId,
        parent: usize,
        has_start: bool,
        placing: &mut Placing,
        base: Option<Len>,
    ) -> usize {
        let axes = placing.axes;
        let is_plain = matches!(self.tree[id].kind, Kind::WordBreak);
        let frame = if is_plain {
            Default::default()
        } else {
            self.frame(id, base)
        };
        let margin = if is_plain {
            Edges::default()
        } else {
            self.plain_margins(id, axes, base)
        };
        let (ascent, descent, over, under) = self.letter_sizes(id);
        let around = &placing.spans[parent];
        let (shift, group) = self.put(id, around, (over, under), &mut placing.groups);
        placing.spans.push(Span {
            id,
            parent,
            has_start,
            has_end: false,
            margin,
            border: frame.border,
            padding: frame.padding,
            ascent,
            descent,
            over,
            under,
            shift,
            group,
            counts: !self.tree.is_quirky || frame.inline() + margin.inline() != Len::ZERO,
            parts: 0,
            all: 0,
            is_used: false,
            holds: has_start,
            apart: None,
            is_reversed: self.axes(id).is_reversed,
        });
        placing.spans.len() - 1
    }

    /// Puts what is in a line at its place. `bounds` are the sides of the room
    /// for it.
    pub fn make_line(
        &self,
        id: BoxId,
        paragraph: &Rc<Paragraph>,
        line: &Line,
        indent: Len,
        bounds: (Len, Len),
        room: &Room,
    ) -> MadeLine {
        let axes = self.axes(id);
        let base = Some(room.width);
        let (ascent, descent, over, under) = self.letter_sizes(id);
        let mut placing = Placing {
            gaps: Vec::new(),
            paragraph,
            line,
            spans: vec![Span {
                id,
                parent: 0,
                has_start: false,
                has_end: false,
                margin: Edges::default(),
                border: Edges::default(),
                padding: Edges::default(),
                ascent,
                descent,
                over,
                under,
                shift: Len::ZERO,
                group: 0,
                counts: !self.tree.is_quirky || self.tree[id].is(flag::MARKER) || line.is_bare,
                parts: 0,
                all: 0,
                is_used: false,
                holds: true,
                apart: None,
                is_reversed: axes.is_reversed,
            }],
            groups: vec![Group::new(Word::BASELINE)],
            leaves: Vec::with_capacity(line.items.len()),
            stretch: 0.0,
            wider: Vec::new(),
            shown: None,
            baseline: Len::ZERO,
            height: Len::ZERO,
            axes,
            content: Logical::new(Some(room.width), room.height),
            base: 0,
        };
        let first = line.items.first().map_or(0, |part| part.start);
        let is_reversed = match &line.ellipsis {
            Some(own) => own.is_reversed,
            None => runs_left(paragraph, first, axes),
        };
        placing.base = is_reversed.into();
        self.collect(&mut placing, base);
        self.find_height(&mut placing);
        let mut outs = Vec::new();
        let free = bounds.1 - bounds.0 - line.width;
        let shift = self.align(id, &mut placing, is_reversed, free);
        let start = if is_reversed { shift } else { shift + indent };
        placing.shown = placing.shown_ends();
        let is_flat = placing.spans.len() == 1 && line.gaps.is_empty() && !placing.has_levels();
        let mut at = start;
        let mut seen = Vec::with_capacity(placing.leaves.len());
        let has_outs = line
            .items
            .iter()
            .any(|part| matches!(paragraph.items[part.item].kind, ItemKind::Out));
        let mut places = if has_outs {
            vec![Len::ZERO; line.items.len()]
        } else {
            Vec::new()
        };
        let ellipsis = line.ellipsis.as_ref();
        let baseline = placing.baseline;
        if let Some(own) = ellipsis.filter(|_| is_reversed) {
            seen.extend(self.place_ellipsis(own, axes, at, baseline));
            at += own.width;
        }
        if is_flat {
            for leaf in 0..placing.leaves.len() {
                self.place_leaf(leaf, &mut placing, &mut at, &mut seen, &mut places);
            }
        } else {
            for node in placing.nodes() {
                self.place(node, &mut placing, &mut at, &mut seen, &mut places);
            }
        }
        if let Some(own) = ellipsis.filter(|_| !is_reversed) {
            seen.extend(self.place_ellipsis(own, axes, at, baseline));
        }
        let mut counts = [0, 0];
        if shift < Len::ZERO || shift + line.width > bounds.1 - bounds.0 {
            let ellipses = self.line_ellipses(id, is_reversed);
            for (count, own) in counts.iter_mut().zip(&ellipses) {
                let Some(own) = own else { continue };
                let parts = self.place_ellipsis(own, axes, Len::ZERO, baseline);
                *count = parts.len();
                seen.extend(parts);
            }
        }
        let mut before = if is_reversed {
            shift + line.hanging + line.width - indent
        } else {
            start
        };
        let mut has_content = false;
        let parts = if has_outs { &line.items[..] } else { &[] };
        for (part, place) in parts.iter().zip(&places) {
            let item = &paragraph.items[part.item];
            if !matches!(item.kind, ItemKind::Out) {
                match item.kind {
                    ItemKind::Text(_) | ItemKind::Atom => {
                        before = if is_reversed {
                            *place
                        } else {
                            *place + part.width
                        };
                        has_content |= part.width != Len::ZERO;
                    }
                    ItemKind::Open | ItemKind::Close | ItemKind::Gap(_) if is_reversed => {
                        before -= part.width;
                    }
                    ItemKind::Open | ItemKind::Close | ItemKind::Gap(_) => before += part.width,
                    _ => {}
                }
                continue;
            }
            let (left, edge) = self.static_place(id, item.id, bounds.0 + before, room);
            let is_below = has_content && !self.tree[item.id].is(flag::WAS_INLINE);
            let down = if is_below { placing.height } else { Len::ZERO };
            let side = self.static_side(id, item.id);
            let down = down
                + match side {
                    Edge::Start => Len::ZERO,
                    Edge::Center => placing.height.half(),
                    Edge::End => placing.height,
                };
            let edges = Logical::new(edge, side);
            outs.push((item.id, Logical::new(left, down), edges));
        }
        let size = Logical::new(bounds.1 - bounds.0, placing.height);
        let baseline = if is_under_first(axes) {
            placing.height - placing.baseline
        } else {
            placing.baseline
        };
        let size = axes.physical(size);
        let mut fragment = Fragment::new(id, Shape::Line(baseline), size, axes);
        fragment.baseline = Some(baseline);
        fragment.last_baseline = Some(baseline);
        self.hold(&mut fragment, seen, &placing);
        if line.hanging > Len::ZERO && !axes.is_vertical {
            let content = (shift, shift + line.width + line.hanging);
            drop_hanging(&mut fragment, content, line.hanging, is_reversed);
        }
        if counts != [0, 0] {
            self.hide_ellipses(&mut fragment, counts);
        }
        MadeLine {
            left: bounds.0,
            fragment: Rc::new(fragment),
            outs,
        }
    }

    /// Finds the elements of a line and puts everything on base lines.
    fn collect(&self, placing: &mut Placing, base: Option<Len>) {
        let (line, paragraph) = (placing.line, placing.paragraph);
        let axes = placing.axes;
        let mut open = 0;
        for id in line.open.iter() {
            open = self.open_span(*id, open, false, placing, base);
        }
        for (at, part) in line.items.iter().enumerate() {
            let item = &paragraph.items[part.item];
            let level = if part.is_tail {
                placing.base
            } else {
                item.level
            };
            match &item.kind {
                ItemKind::Open => {
                    let text = &paragraph.text[item.start as usize..item.end as usize];
                    let is_apart =
                        !text.is_empty() && text.starts_with(['\u{2066}', '\u{2067}', '\u{2068}']);
                    if is_apart {
                        placing.gaps.push((placing.leaves.len(), item.level));
                    }
                    open = self.open_span(item.id, open, true, placing, base);
                    placing.spans[open].apart = is_apart.then_some(item.level);
                }
                ItemKind::Close => {
                    if !placing.spans[open].is_used {
                        let own = &placing.spans[open];
                        placing.leaves.push(Leaf {
                            span: open,
                            part: None,
                            level: item.level,
                            shift: own.shift,
                            group: own.group,
                        });
                    }
                    if let Some(level) = placing.spans[open].apart {
                        placing.gaps.push((placing.leaves.len(), level));
                    }
                    let span = &mut placing.spans[open];
                    span.has_end = true;
                    let edges = [&span.margin, &span.border, &span.padding];
                    span.holds |= edges
                        .iter()
                        .any(|own| own.left != Len::ZERO || own.right != Len::ZERO);
                    span.counts &= span.holds;
                    let holds = span.holds;
                    open = span.parent;
                    placing.spans[open].is_used = true;
                    placing.spans[open].holds |= holds;
                }
                ItemKind::Text(run) => {
                    let span = &mut placing.spans[open];
                    span.is_used = true;
                    span.counts |= part.width != Len::ZERO;
                    span.holds |= part.end > part.start;
                    let (from, to) = (part.start - item.start, part.end - item.start);
                    if let Some((up, down)) = other_fonts(run, from, to)
                        && self.style(span.id).word(Property::LINE_HEIGHT) == Word::NORMAL
                    {
                        let (up, down) = balance(up, down, is_central(self.style(span.id)));
                        span.over = span.over.max(up);
                        span.under = span.under.max(down);
                    }
                    self.make_room_for_marks(item.id, span);
                    let leaf = Leaf {
                        span: open,
                        part: Some(at),
                        level,
                        shift: span.shift,
                        group: span.group,
                    };
                    placing.leaves.push(leaf);
                }
                ItemKind::Gap(_) => {
                    let span = &placing.spans[open];
                    let leaf = Leaf {
                        span: open,
                        part: Some(at),
                        level,
                        shift: span.shift,
                        group: span.group,
                    };
                    placing.leaves.push(leaf);
                }
                ItemKind::Tab | ItemKind::Newline => {
                    let span = &mut placing.spans[open];
                    span.is_used = true;
                    span.counts = true;
                    span.holds = true;
                    let leaf = Leaf {
                        span: open,
                        part: Some(at),
                        level,
                        shift: span.shift,
                        group: span.group,
                    };
                    placing.leaves.push(leaf);
                }
                ItemKind::Atom => {
                    placing.spans[open].holds = true;
                    placing.spans[open].is_used = true;
                    let fragment = part.fragment.as_ref().expect("it was laid out");
                    let (over, under) = over_under(axes, &part.margins);
                    let whole = over + fragment.logical(axes).block + under;
                    let line = self.atom_baseline(item.id, part, axes);
                    let sizes = (line, whole - line);
                    let around = &placing.spans[open];
                    let (shift, group) = self.put(item.id, around, sizes, &mut placing.groups);
                    placing.groups[group].add(shift - sizes.0, shift + sizes.1);
                    placing.leaves.push(Leaf {
                        span: open,
                        part: Some(at),
                        level,
                        shift,
                        group,
                    });
                }
                ItemKind::Out | ItemKind::Float | ItemKind::Block => {}
            }
        }
        while open != 0 {
            if !placing.spans[open].is_used {
                let own = &placing.spans[open];
                placing.leaves.push(Leaf {
                    span: open,
                    part: None,
                    level: 0,
                    shift: own.shift,
                    group: own.group,
                });
            }
            open = placing.spans[open].parent;
            placing.spans[open].is_used = true;
        }
    }

    /// Finds how high a line is and where its base line is.
    fn find_height(&self, placing: &mut Placing) {
        for span in &placing.spans {
            if span.counts {
                let group = &mut placing.groups[span.group];
                group.add(span.shift - span.over, span.shift + span.under);
            }
        }
        let (mut top, mut bottom) = (placing.groups[0].top, placing.groups[0].bottom);
        for group in &placing.groups[1..] {
            let height = group.bottom - group.top;
            if group.align == Word::TOP {
                bottom = bottom.max(top + height);
            }
        }
        for group in &placing.groups[1..] {
            let height = group.bottom - group.top;
            if group.align == Word::BOTTOM {
                top = top.min(bottom - height);
            }
        }
        for group in &mut placing.groups[1..] {
            group.shift = if group.align == Word::TOP {
                top - group.top
            } else {
                bottom - group.bottom
            };
        }
        placing.baseline = -top;
        placing.height = if placing.line.is_empty {
            Len::ZERO
        } else {
            (bottom - top).or_zero()
        };
    }

    /// Finds where the parts of a line can get wider: not before its last tab, nor
    /// at its end, nor in text with `text-justify: none`.
    fn find_gaps(&self, placing: &Placing) -> Vec<PartGaps> {
        let paragraph = placing.paragraph;
        let parts = &placing.line.items;
        let kind_of = |part: &LineItem| &paragraph.items[part.item].kind;
        let text_of = |part: &LineItem| {
            paragraph.text[part.start as usize..part.end as usize].trim_end_matches(' ')
        };
        let after_tab = parts
            .iter()
            .rposition(|part| matches!(kind_of(part), ItemKind::Tab))
            .unwrap_or(0);
        let last = parts.iter().rposition(|part| match kind_of(part) {
            ItemKind::Text(_) => !text_of(part).is_empty(),
            ItemKind::Atom | ItemKind::Tab => true,
            _ => false,
        });
        let last = last.unwrap_or(0);
        let find = |(number, part): (usize, &LineItem)| {
            let item = &paragraph.items[part.item];
            let is_atom = matches!(item.kind, ItemKind::Atom);
            let id = if is_atom {
                self.tree[item.id].parent
            } else {
                item.id
            };
            let in_range = (after_tab..=last).contains(&number);
            let gaps = Gaps::of(self.style(id), paragraph.is_ascii).filter(|_| in_range)?;
            if is_atom {
                let next = parts[number + 1..].iter().find(|part| {
                    !matches!(
                        kind_of(part),
                        ItemKind::Open | ItemKind::Close | ItemKind::Out | ItemKind::Float
                    )
                });
                let is_before_text = next.is_some_and(|next| {
                    matches!(kind_of(next), ItemKind::Text(_)) && next.end > next.start
                });
                let count = gaps == Gaps::Letters && number < last && is_before_text;
                return Some(PartGaps {
                    count: count.into(),
                    ..PartGaps::default()
                });
            }
            let ItemKind::Text(run) = &item.kind else {
                return None;
            };
            let mut end = part.end;
            if number == last {
                let mut start = 0;
                let shown = text_of(part);
                if gaps == Gaps::Words {
                    start = shown.len();
                } else {
                    unicode::segment::graphemes(shown, |at| start = at);
                }
                end = part.start + start as u32;
            }
            let count = justify::count(gaps, &paragraph.text, item, run, part.start, end);
            Some(PartGaps { gaps, end, count })
        };
        let each = parts.iter().enumerate();
        each.map(|own| find(own).unwrap_or_default()).collect()
    }

    /// Returns how last lines are aligned in a block that leaves that to its
    /// parent.
    fn last_of_parent(&self, id: BoxId) -> Word {
        let around = self.style(self.tree[id].parent);
        let align = match around.word(Property::TEXT_ALIGN_LAST) {
            Word::AUTO | Word::MATCH_PARENT => around.word(Property::TEXT_ALIGN),
            own => own,
        };
        match align {
            Word::JUSTIFY => css::cascade::side_of(around, Word::START),
            own => css::cascade::side_of(around, own),
        }
    }

    /// Returns how far right a line starts, and makes its spaces wider if both
    /// sides are to be straight.
    fn align(&self, id: BoxId, placing: &mut Placing, is_reversed: bool, free: Len) -> Len {
        let style = self.style(id);
        let align = style.word(Property::TEXT_ALIGN);
        let last = match style.word(Property::TEXT_ALIGN_LAST) {
            Word::MATCH_PARENT => self.last_of_parent(id),
            last => last,
        };
        let align = match (placing.line.is_last, last) {
            (true, Word::AUTO) if align == Word::JUSTIFY => Word::START,
            (true, other) if other != Word::AUTO => other,
            _ => align,
        };
        let align = if align == Word::JUSTIFY_ALL {
            Word::JUSTIFY
        } else {
            align
        };
        let hanging = placing.line.hanging;
        let left = match align {
            Word::CENTER | Word::WEBKIT_CENTER => {
                if free > Len::ZERO {
                    free.half()
                } else if is_reversed {
                    free
                } else {
                    Len::ZERO
                }
            }
            Word::RIGHT | Word::WEBKIT_RIGHT => {
                if is_reversed {
                    free
                } else {
                    free.or_zero()
                }
            }
            Word::LEFT | Word::WEBKIT_LEFT => {
                if is_reversed {
                    free.min(Len::ZERO)
                } else {
                    Len::ZERO
                }
            }
            Word::END => {
                if is_reversed {
                    free.min(Len::ZERO)
                } else {
                    free.or_zero()
                }
            }
            Word::JUSTIFY
                if free > Len::ZERO && style.word(Property::TEXT_JUSTIFY) != Word::NONE =>
            {
                placing.wider = self.find_gaps(placing);
                let count: usize = placing.wider.iter().map(|own| own.count).sum();
                if count > 0 {
                    placing.stretch = free.to_f32() / count as f32;
                    Len::ZERO
                } else if is_reversed {
                    free
                } else {
                    Len::ZERO
                }
            }
            _ if is_reversed => free,
            _ => Len::ZERO,
        };
        if is_reversed {
            left - hanging - placing.line.hung
        } else {
            left
        }
    }

    /// Puts a part of a line at its place and moves on to the right.
    fn place(
        &self,
        node: Node,
        placing: &mut Placing,
        at: &mut Len,
        seen: &mut Vec<Seen>,
        places: &mut [Len],
    ) {
        match node {
            Node::Gap(gap) => *at += gap,
            Node::Leaf(leaf) => self.place_leaf(leaf, placing, at, seen, places),
            Node::Span(number, nodes) => {
                let span = &mut placing.spans[number];
                let is_first = span.parts == span.all;
                span.parts -= 1;
                let is_last = span.parts == 0;
                let (has_left, has_right) = if span.is_reversed {
                    (is_first && span.has_end, is_last && span.has_start)
                } else {
                    (is_first && span.has_start, is_last && span.has_end)
                };
                let (mut margin, mut border, mut padding) =
                    (span.margin, span.border, span.padding);
                if !has_left {
                    (margin.left, border.left, padding.left) = Default::default();
                }
                if !has_right {
                    (margin.right, border.right, padding.right) = Default::default();
                }
                let id = span.id;
                let (ascent, descent) = self.trimmed_edges(id, (span.ascent, span.descent));
                let line = span.shift + placing.groups[span.group].shift + placing.baseline;
                *at += margin.left;
                let left = *at;
                *at += border.left + padding.left;
                let mut inner = Vec::with_capacity(nodes.len());
                for node in nodes {
                    self.place(node, placing, at, &mut inner, places);
                }
                *at += padding.right + border.right;
                let axes = placing.axes;
                let (border_over, border_under) = over_under(axes, &border);
                let (padding_over, padding_under) = over_under(axes, &padding);
                let top = line - ascent - border_over - padding_over;
                let bottom = line + descent + border_under + padding_under;
                let size = axes.physical(Logical::new(*at - left, bottom - top));
                *at += margin.right;
                if matches!(self.tree[id].kind, Kind::WordBreak) {
                    return;
                }
                let baseline = if is_under_first(axes) {
                    bottom - line
                } else {
                    line - top
                };
                let shape = Shape::Inline(has_left, has_right, baseline);
                let mut fragment = Fragment::new(id, shape, size, axes);
                fragment.border = axes.from_edges(&border);
                fragment.padding = axes.from_edges(&padding);
                fragment.margin = axes.from_edges(&margin);
                for (place, _) in &mut inner {
                    place.inline -= left;
                    place.block -= top;
                }
                self.hold(&mut fragment, inner, placing);
                seen.push((Logical::new(left, top), Rc::new(fragment)));
            }
        }
    }

    /// Puts a text or box at its place.
    fn place_leaf(
        &self,
        leaf: usize,
        placing: &mut Placing,
        at: &mut Len,
        seen: &mut Vec<Seen>,
        places: &mut [Len],
    ) {
        let leaf = &placing.leaves[leaf];
        let Some(number) = leaf.part else { return };
        let part = &placing.line.items[number];
        let item = &placing.paragraph.items[part.item];
        let axes = placing.axes;
        let line = leaf.shift + placing.groups[leaf.group].shift + placing.baseline;
        if let Some(place) = places.get_mut(number) {
            *place = *at;
        }
        if let Some(fragment) = &part.fragment {
            let whole = self.atom_baseline(item.id, part, axes);
            let (over, _) = over_under(axes, &part.margins);
            let place = Logical::new(*at + part.margins.left, line - whole + over);
            let own = placing.wider.get(number).copied().unwrap_or_default();
            let more = Len::px(f64::from(placing.stretch) * own.count as f64);
            *at += part.width + more;
            seen.push((place, fragment.clone()));
            return;
        }
        if let ItemKind::Gap(_) = item.kind {
            *at += part.width;
            return;
        }
        let span = &placing.spans[leaf.span];
        let (ascent, descent) = (span.ascent, span.descent);
        let lead = match item.kind {
            ItemKind::Text(_) => part.margins.left,
            _ => Len::ZERO,
        };
        let mut width = part.width - lead;
        let own = placing.wider.get(number).copied().unwrap_or_default();
        let stretch = if own.count == 0 { 0.0 } else { placing.stretch };
        if stretch != 0.0 {
            width += Len::px(f64::from(stretch) * own.count as f64);
        }

        let size = axes.physical(Logical::new(width, ascent + descent));
        let text = TextPart {
            paragraph: placing.paragraph.clone(),
            item: part.item as u32,
            start: part.start,
            end: part.end,
            stretch,
            gaps: own.gaps,
            gaps_end: own.end,
            spacers: self.spacers(placing, number),
            baseline: if axes.is_rising { ascent } else { descent },
            has_hyphen: part.has_hyphen,
        };
        let place = Logical::new(*at + lead, line - ascent);
        *at += lead + width;
        let fragment = Rc::new(Fragment::new(item.id, Shape::Text(text), size, axes));
        seen.push((place, fragment));
    }

    /// Returns how wide the spaces are that a text of a line starts and ends
    /// with where nothing else of the line is before or after them.
    fn spacers(&self, placing: &Placing, number: usize) -> (f32, f32) {
        let part = &placing.line.items[number];
        let item = &placing.paragraph.items[part.item];
        let ItemKind::Text(run) = &item.kind else {
            return (0.0, 0.0);
        };
        if item.level % 2 == 1 {
            return (0.0, 0.0);
        }
        let (first, last) = placing.shown.unwrap_or((number, number));
        let text = &placing.paragraph.text[part.start as usize..part.end as usize];
        let (from, to) = (part.start - item.start, part.end - item.start);
        let lead = if first < number {
            0.0
        } else {
            let lead = text.len() - text.trim_start().len();
            run.width(from, from + lead as u32)
        };
        let trail = if last > number {
            0.0
        } else {
            run.width(from + text.trim_end().len() as u32, to)
        };
        (lead, trail)
    }

    /// Puts fragments into another one, by their places on the line.
    fn hold(&self, fragment: &mut Fragment, seen: Vec<Seen>, placing: &Placing) {
        let axes = placing.axes;
        let outer = fragment.size;
        let height = axes.size(outer).block;
        fragment.children.reserve_exact(seen.len());
        for (mut place, child) in seen {
            if is_under_first(axes) {
                place.block = height - place.block - child.logical(axes).block;
            }
            let at = axes.offset(place, child.size, outer);
            let moved = self.moved(&child, axes, placing.content);
            for out in &child.outs {
                let mut out: Out = out.clone();
                out.at += at + moved;
                fragment.outs.push(out);
            }
            fragment.children.push(Child {
                at,
                moved,
                is_hidden: false,
                fragment: child,
            });
        }
        self.find_spill(fragment);
    }
}

impl Placing<'_> {
    /// Returns the numbers of the first and the last part of the line that is
    /// more than spaces.
    fn shown_ends(&self) -> Option<(usize, usize)> {
        let is_shown = |part: &LineItem| match self.paragraph.items[part.item].kind {
            ItemKind::Text(_) => {
                let text = &self.paragraph.text[part.start as usize..part.end as usize];
                !text.chars().all(char::is_whitespace)
            }
            ItemKind::Atom => true,
            _ => false,
        };
        let first = self.line.items.iter().position(is_shown)?;
        let last = self.line.items.iter().rposition(is_shown)?;
        Some((first, last))
    }

    /// Returns the numbers of the leaves from left to right.
    fn visual_order(&self) -> Vec<usize> {
        if self.gaps.is_empty() {
            let levels: Vec<u8> = self.leaves.iter().map(|leaf| leaf.level).collect();
            return bidi::visual_order(&levels);
        }
        let mut gaps = self.gaps.iter().peekable();
        let mut all = Vec::with_capacity(self.leaves.len() + self.gaps.len());
        for (number, leaf) in self.leaves.iter().enumerate() {
            while let Some((_, level)) = gaps.next_if(|(at, _)| *at <= number) {
                all.push((None, *level));
            }
            all.push((Some(number), leaf.level));
        }
        let levels: Vec<u8> = all.iter().map(|(_, level)| *level).collect();
        let order = bidi::visual_order(&levels).into_iter();
        order.filter_map(|at| all[at].0).collect()
    }

    /// Reports whether something in the line runs in another direction.
    fn has_levels(&self) -> bool {
        self.paragraph.has_bidi && self.leaves.iter().any(|leaf| leaf.level > 0)
    }

    /// Brings what is in the line into the order it is seen, from left to
    /// right, in the elements it is in.
    fn nodes(&mut self) -> Vec<Node> {
        let order = if self.has_levels() {
            self.visual_order()
        } else {
            (0..self.leaves.len()).collect()
        };
        let mut open: Vec<(usize, Vec<Node>)> = vec![(0, Vec::new())];
        let mut chain = Vec::new();
        let mut before: Option<(usize, Len, bool)> = None;
        for (number, leaf) in order.iter().copied().enumerate() {
            let span = self.leaves[leaf].span;
            if let Some((place, gap, is_own)) = before
                && self.is_letter(leaf)
            {
                let other = self.leaves[order[place]].span;
                let around = self.span_around(other, span);
                let is_inside = is_own && !self.has_edge(&order, (place, number), around);
                let holder = if is_inside { other } else { around };
                self.put_node(&mut open, &mut chain, holder, Node::Gap(gap));
                before = None;
            }
            self.put_node(&mut open, &mut chain, span, Node::Leaf(leaf));
            let part = self.leaves[leaf].part;
            let gap = part.and_then(|part| self.line.gaps.get(part));
            if let Some((gap, is_own)) = gap.filter(|(gap, _)| *gap != Len::ZERO) {
                before = Some((number, *gap, *is_own));
            }
        }
        while open.len() > 1 {
            close(&mut open);
        }
        open.pop().expect("the block is open").1
    }

    /// Reports whether an element in `around` has a margin, border or padding
    /// between two places of `order`, the leaves from left to right.
    fn has_edge(&self, order: &[usize], places: (usize, usize), around: usize) -> bool {
        let (left, right) = (&order[..places.1], &order[places.0 + 1..]);
        let mut at = self.leaves[order[places.0]].span;
        while at != around {
            let span = &self.spans[at];
            let ends = if span.is_reversed {
                span.has_start
            } else {
                span.has_end
            };
            let size = span.margin.right + span.border.right + span.padding.right;
            if ends && size != Len::ZERO && !self.is_any_in(right, at) {
                return true;
            }
            at = span.parent;
        }
        let mut at = self.leaves[order[places.1]].span;
        while at != around {
            let span = &self.spans[at];
            let starts = if span.is_reversed {
                span.has_end
            } else {
                span.has_start
            };
            let size = span.margin.left + span.border.left + span.padding.left;
            if starts && size != Len::ZERO && !self.is_any_in(left, at) {
                return true;
            }
            at = span.parent;
        }
        false
    }

    /// Reports whether one of some leaves is in an element.
    fn is_any_in(&self, leaves: &[usize], span: usize) -> bool {
        leaves
            .iter()
            .any(|leaf| self.span_around(span, self.leaves[*leaf].span) == span)
    }

    /// Reports whether a leaf is letters or a box.
    fn is_letter(&self, leaf: usize) -> bool {
        self.leaves[leaf].part.is_some_and(|part| {
            let part = &self.line.items[part];
            let is_text = matches!(self.paragraph.items[part.item].kind, ItemKind::Text(_));
            part.fragment.is_some() || is_text && part.end > part.start
        })
    }

    /// Returns the innermost element around two others, or one of those if it is
    /// around the other.
    fn span_around(&self, one: usize, other: usize) -> usize {
        let mut around = one;
        loop {
            let mut at = other;
            while at != around && at != 0 {
                at = self.spans[at].parent;
            }
            if at == around {
                return around;
            }
            around = self.spans[around].parent;
        }
    }

    /// Adds something in an element after all that is in `open`, the elements
    /// around what was added last. `chain` is room to work in.
    fn put_node(
        &mut self,
        open: &mut Vec<(usize, Vec<Node>)>,
        chain: &mut Vec<usize>,
        span: usize,
        node: Node,
    ) {
        if let Some((last, nodes)) = open.last_mut()
            && *last == span
        {
            nodes.push(node);
            return;
        }
        chain.clear();
        let mut at = span;
        while at != 0 {
            chain.push(at);
            at = self.spans[at].parent;
        }
        chain.reverse();
        let shared = open[1..]
            .iter()
            .zip(&*chain)
            .take_while(|((own, _), wanted)| own == *wanted)
            .count();
        while open.len() > shared + 1 {
            close(open);
        }
        for span in &chain[shared..] {
            open.push((*span, Vec::new()));
            self.spans[*span].parts += 1;
            self.spans[*span].all += 1;
        }
        let (_, nodes) = open.last_mut().expect("the block is open");
        nodes.push(node);
    }
}

/// Leaves spaces that stick out of a line out of what can be scrolled to, if
/// nothing else goes as far. `content` is where the line starts and ends with
/// them.
fn drop_hanging(fragment: &mut Fragment, content: (Len, Len), hanging: Len, is_reversed: bool) {
    let (left, right) = (fragment.spill.at.x, fragment.spill.right());
    if is_reversed && left == content.0 {
        let moved = hanging.min(-left).or_zero();
        fragment.spill.at.x += moved;
        fragment.spill.size.width -= moved;
    } else if !is_reversed && right == content.1 {
        let rest = (right - fragment.size.width).or_zero();
        fragment.spill.size.width -= hanging.min(rest);
    }
}

/// Reports whether the line with a byte of a text starts at the right.
pub fn runs_left(paragraph: &Paragraph, at: u32, axes: Axes) -> bool {
    if !paragraph.is_plain {
        return axes.is_reversed;
    }
    let found = paragraph.bases.partition_point(|(start, _)| *start <= at);
    found
        .checked_sub(1)
        .map_or(axes.is_reversed, |place| paragraph.bases[place].1)
}

/// Puts the innermost open element into the one around it.
fn close(open: &mut Vec<(usize, Vec<Node>)>) {
    let (span, nodes) = open.pop().expect("one is open");
    let (_, around) = open.last_mut().expect("the block is open");
    around.push(Node::Span(span, nodes));
}
