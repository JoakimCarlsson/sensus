//! Ellipses: what stands at the end of a line for content that is left out,
//! because a box ends there or because the line is too long.

use crate::engine::Engine;
use crate::fragment::{Child, Extra, Fragment, Shape, TextPart};
use crate::geometry::{Axes, Len, Logical, Offset};
use crate::inline::{ItemKind, Paragraph};
use crate::tree::{BoxId, Control, Kind, Page, flag};
use crate::view::View;
use css::value::Value;
use css::{Property, Word};
use dom::{FastMap, NodeRef};
use std::ops::Range;
use std::rc::Rc;
use unicode::bidi;

/// An ellipsis that is ready to be put into a line.
#[derive(Clone, Debug)]
pub struct Ellipsis {
    /// The block it has the style of.
    pub id: BoxId,
    /// Its letters.
    pub paragraph: Rc<Paragraph>,
    /// Its parts from left to right, with their widths.
    pub parts: Vec<(usize, Len)>,
    /// How wide it is.
    pub width: Len,
    /// Whether the line it is in starts at the right.
    pub is_reversed: bool,
}

/// Returns the text of an ellipsis with each run of ends of lines in it turned
/// into a space.
fn joined(text: &str) -> String {
    let is_end = |c: char| {
        matches!(
            c,
            '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{85}' | '\u{2028}' | '\u{2029}'
        )
    };
    let mut made = String::with_capacity(text.len());
    let mut was_end = false;
    for c in text.chars() {
        match is_end(c) {
            true if was_end => {}
            true => made.push(' '),
            false => made.push(c),
        }
        was_end = is_end(c);
    }
    made
}

/// Returns the text a value stands for, if it stands for one that is not empty.
fn text_of(value: &Value) -> Option<String> {
    let text = match value {
        Value::Word(Word::ELLIPSIS) => "\u{2026}".to_owned(),
        Value::Text(text) => joined(text),
        _ => return None,
    };
    (!text.is_empty()).then_some(text)
}

impl Engine<'_> {
    /// Returns the ellipsis for the last line of a block that is shown, if the
    /// block has one.
    pub fn block_ellipsis(&self, id: BoxId, is_reversed: bool) -> Option<Ellipsis> {
        let text = text_of(self.tree[id].style.get(Property::BLOCK_ELLIPSIS))?;
        Some(self.ellipsis(id, text, is_reversed))
    }

    /// Returns what is shown at the left and right side of the lines of a block
    /// in place of what does not fit.
    pub fn line_ellipses(&self, id: BoxId, is_reversed: bool) -> [Option<Ellipsis>; 2] {
        let mut id = id;
        while self.tree[id].is(flag::ANONYMOUS) && id != BoxId::VIEW {
            id = self.tree[id].parent;
        }
        let own = &self.tree[id];
        let along = if Axes::of(&own.style).is_vertical {
            Property::OVERFLOW_Y
        } else {
            Property::OVERFLOW_X
        };
        if !own.is(flag::HIDES) || own.style.word(along) == Word::VISIBLE {
            return [None, None];
        }
        let value = own.style.get(Property::TEXT_OVERFLOW);
        let values = match value.items() {
            [left, right] => [Some(left), Some(right)],
            _ if is_reversed => [Some(value), None],
            _ => [None, Some(value)],
        };
        values.map(|value| Some(self.ellipsis(id, text_of(value?)?, is_reversed)))
    }

    /// Makes an ellipsis with the style of a block.
    fn ellipsis(&self, id: BoxId, text: String, is_reversed: bool) -> Ellipsis {
        let was_first = self.is_first.replace(false);
        let paragraph = self.prepare_ellipsis(id, text, is_reversed);
        self.is_first.set(was_first);
        let levels: Vec<u8> = paragraph.items.iter().map(|item| item.level).collect();
        let parts: Vec<(usize, Len)> = bidi::visual_order(&levels)
            .into_iter()
            .map(|number| {
                let item = &paragraph.items[number];
                let width = match &item.kind {
                    ItemKind::Text(run) => Len::above(run.width(0, item.end - item.start)),
                    _ => Len::ZERO,
                };
                (number, width)
            })
            .collect();
        Ellipsis {
            id,
            paragraph: Rc::new(paragraph),
            width: parts.iter().fold(Len::ZERO, |all, own| all + own.1),
            parts,
            is_reversed,
        }
    }

    /// Returns the fragments of an ellipsis in a line, with their places from
    /// `at` on. `baseline` is where the base line of the block is.
    pub fn place_ellipsis(
        &self,
        ellipsis: &Ellipsis,
        axes: Axes,
        mut at: Len,
        baseline: Len,
    ) -> Vec<(Logical, Rc<Fragment>)> {
        let was_first = self.is_first.replace(false);
        let (ascent, descent, ..) = self.letter_sizes(ellipsis.id);
        self.is_first.set(was_first);
        let parts = ellipsis.parts.iter().map(|(number, width)| {
            let item = &ellipsis.paragraph.items[*number];
            let part = TextPart {
                spacers: (0.0, 0.0),
                paragraph: ellipsis.paragraph.clone(),
                item: *number as u32,
                start: item.start,
                end: item.end,
                stretch: 0.0,
                gaps: Default::default(),
                gaps_end: 0,
                baseline: if axes.is_rising { ascent } else { descent },
                has_hyphen: false,
            };
            let size = axes.physical(Logical::new(*width, ascent + descent));
            let fragment = Fragment::new(ellipsis.id, Shape::Text(part), size, axes);
            let place = Logical::new(at, baseline - ascent);
            at += *width;
            (place, Rc::new(fragment))
        });
        parts.collect()
    }

    /// Hides the last fragments of a line, which are ellipses that are shown only
    /// where the line is seen to be too long.
    pub fn hide_ellipses(&self, line: &mut Fragment, counts: [usize; 2]) {
        let first = line.children.len().saturating_sub(counts[0] + counts[1]);
        for child in &mut line.children[first..] {
            child.is_hidden = true;
        }
        line.extra = Some(Box::new(Extra::Ellipses(counts)));
        self.find_spill(line);
    }
}

/// Returns how many ellipses a line has at its left and right side.
pub fn counts_of(line: &Fragment) -> Option<[usize; 2]> {
    match line.extra.as_deref() {
        Some(Extra::Ellipses(counts)) => Some(*counts),
        _ => None,
    }
}

/// What is shown otherwise because lines are too long.
#[derive(Debug, Default)]
pub struct Elision {
    /// The numbers of the spots that are not shown, in order.
    hidden: Vec<Range<u32>>,
    /// Texts that are cut off or moved: what they are then, and by how much
    /// they are moved.
    pub changed: FastMap<u32, (Rc<Fragment>, Offset)>,
}

impl Elision {
    /// Reports whether a spot is not shown.
    #[inline]
    pub fn hides(&self, spot: u32) -> bool {
        !self.hidden.is_empty() && self.has_hidden(spot)
    }

    /// Looks for a spot among those that are not shown.
    fn has_hidden(&self, spot: u32) -> bool {
        let next = self.hidden.partition_point(|own| own.start <= spot);
        next > 0 && self.hidden[next - 1].contains(&spot)
    }
}

/// A text or box in a line, with places along the line from its left.
struct Leaf {
    /// Its spot.
    spot: u32,
    /// Where it starts.
    start: Len,
    /// Where it ends.
    end: Len,
    /// What is left of it if it is a text that is cut off.
    text: Option<(u32, u32)>,
    /// Whether nothing of it is shown.
    is_hidden: bool,
}

/// One side of a line where something is left out. Places are measured toward
/// it.
struct Side {
    /// Whether it is the left one.
    is_left: bool,
    /// How far what is shown may go.
    limit: Len,
    /// Whether the first letter or box stays even if it goes further.
    keeps_first: bool,
}

impl Side {
    /// Returns a place measured toward the side.
    fn toward(&self, at: Len) -> Len {
        if self.is_left { -at } else { at }
    }

    /// Leaves out what goes too far, and returns where what is shown ends.
    fn cut(&self, view: &View, leaves: &mut [Leaf]) -> Option<Len> {
        let mut edge = None;
        let mut is_over = false;
        let mut each = |leaf: &mut Leaf| {
            if leaf.is_hidden || leaf.start == leaf.end {
                leaf.is_hidden |= is_over;
                return;
            }
            let (near, far) = if self.is_left {
                (leaf.end, leaf.start)
            } else {
                (leaf.start, leaf.end)
            };
            if is_over {
                leaf.is_hidden = true;
                return;
            }
            let is_first = edge.is_none() && self.keeps_first;
            if self.toward(far) <= self.limit {
                edge = Some(far);
                return;
            }
            is_over = true;
            edge = match leaf.text {
                None if is_first => Some(far),
                None => {
                    leaf.is_hidden = true;
                    edge.or(Some(near))
                }
                Some(_) => Some(self.cut_text(view, leaf, is_first)),
            };
        };
        if self.is_left {
            leaves.iter_mut().rev().for_each(&mut each);
        } else {
            leaves.iter_mut().for_each(&mut each);
        }
        edge
    }

    /// Cuts a text off where it goes too far, and returns where it ends then.
    /// The first letter always stays if `is_first` is set.
    fn cut_text(&self, view: &View, leaf: &mut Leaf, is_first: bool) -> Len {
        let near = if self.is_left { leaf.end } else { leaf.start };
        let Shape::Text(part) = &view.spot(leaf.spot).fragment.shape else {
            return near;
        };
        let (start, end) = leaf.text.unwrap_or((part.start, part.end));
        let is_backward = part.paragraph.items[part.item as usize].level % 2 == 1;
        let keeps_start = is_backward == self.is_left;
        let whole = Len::above(part.reach(end)) - Len::above(part.reach(start));
        let kept = |at: u32| {
            let before = Len::above(part.reach(at)) - Len::above(part.reach(start));
            if keeps_start { before } else { whole - before }
        };
        let text = &part.paragraph.text[start as usize..end as usize];
        let mut edges = Vec::new();
        unicode::segment::graphemes(text, |at| edges.push(start + at as u32));
        edges.push(start);
        edges.push(end);
        edges.sort_unstable();
        edges.dedup();
        if !keeps_start {
            edges.reverse();
        }
        let room = self.limit - self.toward(near);
        let fitting = edges.iter().take_while(|at| kept(**at) <= room).count();
        let least = if is_first { 2 } else { 1 };
        let last = fitting.max(least).min(edges.len());
        let at = edges[last - 1];
        leaf.text = Some(if keeps_start { (start, at) } else { (at, end) });
        leaf.is_hidden = last == 1;
        let far = self.toward(near) + kept(at);
        let far = self.toward(far);
        if self.is_left {
            leaf.start = far;
        } else {
            leaf.end = far;
        }
        far
    }
}

impl View {
    /// Finds what is left out of lines that are too long for their blocks, the
    /// way those are scrolled now. `is_edited` says whether the text in an element
    /// is being changed, so that all of it is shown.
    pub fn elided(&self, page: &dyn Page, is_edited: impl Fn(NodeRef) -> bool) -> Elision {
        let mut made = Elision::default();
        for line in &self.long_lines {
            let Some(counts) = counts_of(&self.spot(*line).fragment) else {
                continue;
            };
            let block = self.block_around(*line);
            let from = self.scrolled_along(page, block, *line);
            let own = &self.tree[self.spot(block).fragment.id];
            let is_field =
                self.is_field(block) || matches!(own.control.as_deref(), Some(Control::Area(..)));
            if is_field && from != Len::ZERO || own.node.is_some_and(&is_edited) {
                let ellipses = self.ellipses_of(*line, counts);
                let all = ellipses.iter().flatten();
                made.hidden.extend(all.map(|spot| *spot..*spot + 1));
            } else {
                self.elide(*line, from, counts, &mut made);
            }
        }
        made.hidden.sort_unstable_by_key(|own| own.start);
        made
    }

    /// Reports whether a spot is an ellipsis.
    pub fn is_ellipsis(&self, number: u32) -> bool {
        let fragment = &self.spot(number).fragment;
        matches!(fragment.shape, Shape::Text(_))
            && !matches!(self.tree[fragment.id].kind, Kind::Text(_))
    }

    /// Returns the spot of the block of an element around a line.
    fn block_around(&self, line: u32) -> u32 {
        let mut block = self.spot(line).parent;
        while block != 0 && self.tree[self.spot(block).fragment.id].is(flag::ANONYMOUS) {
            block = self.spot(block).parent;
        }
        block
    }

    /// Returns how far the block around a line is scrolled along the line.
    fn scrolled_along(&self, page: &dyn Page, block: u32, line: u32) -> Len {
        let (x, y) = self.scroll(page, block);
        let axes = self.spot(line).fragment.axes;
        Len::px(match (axes.is_vertical, axes.is_rising) {
            (false, _) => x,
            (true, false) => y,
            (true, true) => -y,
        })
    }

    /// Collects the texts and boxes in a part of a line, and the parts of
    /// elements with the numbers of what is in them. `at` is where the part is.
    fn leaves(
        &self,
        around: u32,
        at: Offset,
        line: &Fragment,
        leaves: &mut Vec<Leaf>,
        spans: &mut Vec<(u32, Range<usize>)>,
    ) {
        let mut next = around + 1;
        while next < self.spot(around).end {
            let spot = self.spot(next);
            let place = at + spot.at;
            let own = next;
            next = spot.end;
            if spot.is_hidden {
                continue;
            }
            let fragment = &spot.fragment;
            if matches!(fragment.shape, Shape::Inline(..)) {
                let first = leaves.len();
                self.leaves(own, place, line, leaves, spans);
                spans.push((own, first..leaves.len()));
                continue;
            }
            let start = line.axes.logical(place, fragment.size, line.size).inline;
            leaves.push(Leaf {
                spot: own,
                start,
                end: start + fragment.logical(line.axes).inline,
                text: match &fragment.shape {
                    Shape::Text(part) => Some((part.start, part.end)),
                    _ => None,
                },
                is_hidden: false,
            });
        }
    }

    /// Finds what is left out of a line that has ellipses. `from` is how far its
    /// block is scrolled.
    fn elide(&self, number: u32, from: Len, counts: [usize; 2], made: &mut Elision) {
        let line = &self.spot(number).fragment;
        let (mut leaves, mut spans) = (Vec::new(), Vec::new());
        self.leaves(number, Offset::default(), line, &mut leaves, &mut spans);
        let mut order: Vec<usize> = (0..leaves.len()).collect();
        order.sort_by_key(|own| (leaves[*own].start, leaves[*own].end));
        let mut places = vec![0; leaves.len()];
        for (place, own) in order.iter().enumerate() {
            places[*own] = place;
        }
        leaves.sort_by_key(|leaf| (leaf.start, leaf.end));
        let ellipses = self.ellipses_of(number, counts);
        let width = |own: &[u32]| {
            own.iter().fold(Len::ZERO, |all, spot| {
                all + self.spot(*spot).fragment.logical(line.axes).inline
            })
        };
        let widths = [width(&ellipses[0]), width(&ellipses[1])];
        let to = from + line.logical(line.axes).inline;
        let shown = leaves.iter().filter(|leaf| leaf.start != leaf.end);
        let first = shown.clone().map(|leaf| leaf.start).min().unwrap_or(from);
        let last = shown.map(|leaf| leaf.end).max().unwrap_or(to);
        let mut is_long = [counts[0] > 0 && first < from, counts[1] > 0 && last > to];
        if is_long == [true, true] && widths[0] + widths[1] > to - from {
            is_long = [line.axes.is_reversed, !line.axes.is_reversed];
        }
        let is_one = is_long[0] != is_long[1];
        for (which, own) in ellipses.iter().enumerate().rev() {
            if !is_long[which] {
                made.hidden.extend(own.iter().map(|spot| *spot..*spot + 1));
                continue;
            }
            let is_left = which == 0;
            let side = Side {
                is_left,
                limit: if is_left {
                    -(from + widths[0])
                } else {
                    to - widths[1]
                },
                keeps_first: is_one,
            };
            let edge = side.cut(self, &mut leaves);
            let edge = edge.unwrap_or(if is_left { to } else { from });
            let shift = if is_left { edge - widths[0] } else { edge };
            for spot in own {
                let fragment = self.spot(*spot).fragment.clone();
                let by = moved_along(line.axes, shift);
                made.changed.insert(*spot, (fragment, by));
            }
        }
        for (span, own) in spans {
            let is_gone =
                !own.is_empty() && own.into_iter().all(|leaf| leaves[places[leaf]].is_hidden);
            if is_gone {
                made.hidden.push(span..span + 1);
            }
        }
        for leaf in &leaves {
            self.note(leaf, line, made);
        }
    }

    /// Returns the spots of the ellipses at the left and right side of a line.
    fn ellipses_of(&self, line: u32, counts: [usize; 2]) -> [Vec<u32>; 2] {
        let mut children = Vec::new();
        let mut next = line + 1;
        while next < self.spot(line).end {
            children.push(next);
            next = self.spot(next).end;
        }
        let right = children.split_off(children.len().saturating_sub(counts[1]));
        let left = children.split_off(children.len().saturating_sub(counts[0]));
        [left, right]
    }

    /// Notes how something in a line is shown otherwise.
    fn note(&self, leaf: &Leaf, line: &Fragment, made: &mut Elision) {
        let spot = self.spot(leaf.spot);
        if leaf.is_hidden {
            made.hidden.push(leaf.spot..spot.end);
            return;
        }
        let Shape::Text(part) = &spot.fragment.shape else {
            return;
        };
        let Some((start, end)) = leaf.text.filter(|own| *own != (part.start, part.end)) else {
            return;
        };
        let axes = line.axes;
        let mut fragment = Fragment::clone(&spot.fragment);
        let across = fragment.logical(axes).block;
        let whole = fragment.logical(axes).inline;
        fragment.size = axes.physical(Logical::new(leaf.end - leaf.start, across));
        let is_backward = part.paragraph.items[part.item as usize].level % 2 == 1;
        let before = Len::above(part.reach(start));
        let first = if is_backward {
            whole - before - (leaf.end - leaf.start)
        } else {
            before
        };
        fragment.shape = Shape::Text(TextPart {
            start,
            end,
            has_hyphen: part.has_hyphen && end == part.end,
            ..part.clone()
        });
        let by = if axes.is_rising {
            whole - first - (leaf.end - leaf.start)
        } else {
            first
        };
        let by = if axes.is_vertical {
            Offset::new(Len::ZERO, by)
        } else {
            Offset::new(by, Len::ZERO)
        };
        made.changed.insert(leaf.spot, (Rc::new(fragment), by));
    }
}

/// Returns an offset along lines, from their left on.
fn moved_along(axes: Axes, by: Len) -> Offset {
    match (axes.is_vertical, axes.is_rising) {
        (false, _) => Offset::new(by, Len::ZERO),
        (true, false) => Offset::new(Len::ZERO, by),
        (true, true) => Offset::new(Len::ZERO, -by),
    }
}

/// Returns the last fragments of a line that are ellipses.
pub fn ellipses_in(line: &Fragment) -> &[Child] {
    let count = counts_of(line).map_or(0, |counts| counts[0] + counts[1]);
    &line.children[line.children.len().saturating_sub(count)..]
}
