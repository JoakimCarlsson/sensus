//! Boxes whose items grow and shrink to fill lines.

use crate::align::{self, Placement, Spread};
use crate::engine::{Builder, Engine, Frame, Range, Space, length, size_names};
use crate::fragment::{Edge, Extra, Fragment};
use crate::gaps::{Container, FlexLine, Gap, Gaps, between_items, has_rules};
use crate::geometry::{Axes, Edges, Len, Logical};
use crate::tree::{BoxId, flag};
use css::value::Value;
use css::{Property, Word};
use std::rc::Rc;

/// An item.
struct Item {
    /// Its box.
    id: BoxId,
    /// Its margins, by how lines of the box around it run. Nothing for `auto`.
    margins: Edges<Option<Len>>,
    /// Whether its own lines run along the items.
    is_along: bool,
    /// The borders and paddings, by how its own lines run.
    frame: Frame,
    /// The size along the items it starts with, with borders.
    base: Len,
    /// The smallest one.
    min: Len,
    /// The largest one.
    max: Len,
    /// The size with borders it gets.
    main: Len,
    /// The size with borders across the items.
    cross: Len,
    /// Whether it does not change any more.
    is_frozen: bool,
    /// How much it grows.
    grow: f64,
    /// How much it shrinks.
    shrink: f64,
    /// Where it is put across the items.
    align: Placement,
    /// How it was laid out.
    fragment: Option<Rc<Fragment>>,
    /// Where its base line is, from the first edge of its margins.
    baseline: Len,
}

/// A line of items.
struct Row {
    /// The items.
    items: std::ops::Range<usize>,
    /// Its size across the items.
    cross: Len,
    /// Where its base line is.
    baseline: Len,
    /// Where it starts.
    start: Len,
}

/// How the items of a box follow each other.
struct Way {
    /// How lines of the box run.
    axes: Axes,
    /// Whether items follow each other along lines.
    is_row: bool,
    /// Whether they start at the right or bottom.
    is_turned: bool,
    /// Whether that is against the writing direction.
    is_reversed: bool,
    /// Whether there may be several lines.
    wraps: bool,
    /// Whether lines of items start at the end.
    is_cross_turned: bool,
    /// Whether that is against the writing direction.
    is_wrap_reversed: bool,
    /// The space between items.
    gap: Len,
    /// The space between lines of items.
    cross_gap: Len,
}

impl Way {
    /// Returns the margins of an item before, after, above and below it.
    fn margins(&self, item: &Item) -> [Option<Len>; 4] {
        let own = &item.margins;
        let (mut main, mut cross) = if self.is_row {
            ([own.left, own.right], [own.start, own.end])
        } else {
            ([own.start, own.end], [own.left, own.right])
        };
        if self.is_turned {
            main.reverse();
        }
        if self.is_cross_turned {
            cross.reverse();
        }
        [main[0], main[1], cross[0], cross[1]]
    }

    /// Returns the space margins take along the items.
    fn main_margins(&self, item: &Item) -> Len {
        let own = self.margins(item);
        own[0].unwrap_or_default() + own[1].unwrap_or_default()
    }

    /// Returns the space margins take across the items.
    fn cross_margins(&self, item: &Item) -> Len {
        let own = self.margins(item);
        own[2].unwrap_or_default() + own[3].unwrap_or_default()
    }

    /// Returns the size along the items and that across them.
    fn sizes(&self, size: Logical) -> (Len, Len) {
        if self.is_row {
            (size.inline, size.block)
        } else {
            (size.block, size.inline)
        }
    }
}

/// Returns the space between rows or columns.
pub fn gap(value: &Value, whole: Option<Len>) -> Len {
    length(value, Some(whole.unwrap_or_default()))
        .unwrap_or_default()
        .or_zero()
}

impl Engine<'_> {
    /// Returns the items of a box in the order they are shown, and what is
    /// placed further out.
    pub fn ordered_items(&self, id: BoxId) -> (Vec<BoxId>, Vec<BoxId>) {
        let children = &self.tree[id].children;
        let (outs, mut items): (Vec<BoxId>, Vec<BoxId>) = children
            .iter()
            .partition(|child| self.tree[**child].is(flag::OUT));
        let order = |child: &BoxId| self.style(*child).number(Property::ORDER) as i64;
        if items.iter().any(|child| order(child) != 0) {
            items.sort_by_key(order);
        }
        (items, outs)
    }

    /// Reads how the items of a box follow each other.
    fn way(&self, id: BoxId, content: Logical<Option<Len>>) -> Way {
        let axes = self.axes(id);
        let style = self.style(id);
        let direction = style.word(Property::FLEX_DIRECTION);
        let wrap = style.word(Property::FLEX_WRAP);
        let is_row = matches!(direction, Word::ROW | Word::ROW_REVERSE);
        let is_reversed = matches!(direction, Word::ROW_REVERSE | Word::COLUMN_REVERSE);
        let is_wrap_reversed = wrap == Word::WRAP_REVERSE;
        let gaps = (
            gap(style.get(Property::COLUMN_GAP), content.inline),
            gap(style.get(Property::ROW_GAP), content.block),
        );
        Way {
            axes,
            is_row,
            is_turned: is_reversed != (is_row && axes.is_reversed),
            is_reversed,
            wraps: wrap != Word::NOWRAP,
            is_cross_turned: is_wrap_reversed != (!is_row && axes.is_reversed),
            is_wrap_reversed,
            gap: if is_row { gaps.0 } else { gaps.1 },
            cross_gap: if is_row { gaps.1 } else { gaps.0 },
        }
    }

    /// Returns the sizes a box with flexible items asks for.
    pub fn flex_range(&self, id: BoxId) -> Range {
        let way = self.way(id, Logical::new(None, None));
        let (items, _) = self.ordered_items(id);
        let mut range = Range::default();
        let count = items.len() as i32;
        for child in items {
            let own = self.outer_range(child, way.axes);
            if way.is_row {
                range.max += own.max;
                range.min = if way.wraps {
                    range.min.max(own.min)
                } else {
                    range.min + own.min
                };
            } else {
                range = range.joined(own);
            }
        }
        if way.is_row && count > 1 {
            let gaps = Len(way.gap.0 * (count - 1));
            range.max += gaps;
            if !way.wraps {
                range.min += gaps;
            }
        }
        range.max = range.max.max(range.min);
        range
    }

    /// Returns the room for an item whose sizes along and across the items may
    /// be known.
    fn item_space(
        &self,
        way: &Way,
        item: &Item,
        content: Logical<Option<Len>>,
        main: Option<Len>,
        cross: Option<Len>,
    ) -> Space {
        let mut space = self.space_in(item.id, way.axes, content);
        space.is_tight = true;
        space.fixed = if item.is_along {
            Logical::new(main, cross)
        } else {
            Logical::new(cross, main)
        };
        space
    }

    /// Reads an item and finds the size it starts with. `cross` is the size of
    /// the only line, if that is known.
    fn flex_item(
        &self,
        id: BoxId,
        child: BoxId,
        way: &Way,
        content: Logical<Option<Len>>,
        cross: Option<Len>,
    ) -> Item {
        let axes = self.axes(child);
        let style = self.style(child);
        let base_of = content.inline;
        let names = (Property::ALIGN_SELF, Property::ALIGN_ITEMS);
        let mut item = Item {
            id: child,
            margins: self.margins(child, way.axes, base_of),
            is_along: way.is_row == axes.is_parallel(way.axes),
            frame: self.frame(child, base_of),
            base: Len::ZERO,
            min: Len::ZERO,
            max: Len::MAX,
            main: Len::ZERO,
            cross: Len::ZERO,
            is_frozen: false,
            grow: style.number(Property::FLEX_GROW),
            shrink: style.number(Property::FLEX_SHRINK),
            align: align::of_item(style, self.style(id), names),
            fragment: None,
            baseline: Len::ZERO,
        };
        if item.align.word == Word::NORMAL {
            item.align.word = Word::STRETCH;
        }
        let mut space = self.item_space(way, &item, content, None, None);
        if let Some(cross) = cross
            && self.stretches(way, &item)
        {
            let own = self.stretched(way, &item, cross, &space);
            if item.is_along {
                space.fixed.block = Some(own);
            } else {
                space.fixed.inline = Some(own);
            }
            space.is_definite = true;
        }
        let main = if way.is_row {
            content.inline
        } else {
            content.block
        };
        self.find_base(&mut item, &space, main);
        item
    }

    /// Reports whether an item is as high as its line.
    fn stretches(&self, way: &Way, item: &Item) -> bool {
        if item.align.word != Word::STRETCH {
            return false;
        }
        let margins = way.margins(item);
        let (along, across) = size_names(self.axes(item.id));
        let name = if item.is_along { across.0 } else { along.0 };
        margins[2].is_some() && margins[3].is_some() && self.style(item.id).get(name).is(Word::AUTO)
    }

    /// Returns the size with borders of an item that fills a line.
    fn stretched(&self, way: &Way, item: &Item, line: Len, space: &Space) -> Len {
        let size = (line - way.cross_margins(item)).or_zero();
        let (min, max) = if item.is_along {
            self.block_limits(item.id, space, &item.frame, size)
        } else {
            self.inline_limits(item.id, space, &item.frame, size)
        };
        max.map_or(size, |max| size.min(max)).max(min)
    }

    /// Finds the size along the items one starts with, and its limits.
    fn find_base(&self, item: &mut Item, space: &Space, room: Option<Len>) {
        let id = item.id;
        let own = &self.tree[id];
        let style = &own.style;
        let frame = item.frame;
        let (along, across) = size_names(self.axes(id));
        let (size, least, most) = if item.is_along { along } else { across };
        let read = |value: &Value| {
            if item.is_along {
                self.inline_of(id, value, space, &frame, room.unwrap_or(Len::MAX))
            } else {
                self.block_of(id, value, space, &frame)
            }
        };
        let known_cross = if item.is_along {
            self.known_block(id, space, &frame)
        } else {
            let fixed = space.fixed.inline;
            fixed.or_else(|| self.inline_of(id, style.get(along.0), space, &frame, Len::MAX))
        };
        let from_ratio = |cross: Len| {
            if item.is_along {
                self.from_block(id, &frame, cross)
            } else {
                self.from_inline(id, &frame, cross)
            }
        };
        let content = |is_least: bool| {
            if own.is_replaced() {
                let mut free = *space;
                if item.is_along {
                    free.fixed.inline = None;
                } else {
                    free.fixed.block = None;
                }
                let natural = self.natural_of(id, &free, &frame, known_cross, item.is_along);
                return natural;
            }
            if item.is_along {
                let range = self.range(id).plus(frame.inline());
                if is_least { range.min } else { range.max }
            } else {
                let mut free = *space;
                free.is_item = true;
                self.layout(id, &free).logical(self.axes(id)).block
            }
        };
        let basis = style.get(Property::FLEX_BASIS);
        let wanted = if basis.is(Word::AUTO) {
            style.get(size)
        } else {
            basis
        };
        let is_open = wanted.is(Word::AUTO) || wanted.is(Word::CONTENT);
        let base = if is_open { None } else { read(wanted) };
        item.base = base.unwrap_or_else(|| {
            let shared = known_cross.filter(|_| self.asked_ratio(id).is_some());
            shared
                .and_then(from_ratio)
                .unwrap_or_else(|| content(false))
        });
        item.max = read(style.get(most)).unwrap_or(Len::MAX);
        let value = style.get(least);
        item.min = if !value.is(Word::AUTO) {
            read(value).unwrap_or_default()
        } else if own.is(flag::CLIPS) {
            Len::ZERO
        } else {
            let specified = Some(style.get(size))
                .filter(|value| !value.is(Word::AUTO))
                .and_then(read);
            let mut least = content(true);
            let shared = known_cross.and_then(from_ratio);
            if own.is_replaced() {
                if let Some(shared) = shared
                    && specified.is_none()
                {
                    least = least.min(shared);
                }
            } else if let Some(shared) = shared {
                least = least.max(shared.min(item.base));
            }
            specified.map_or(least, |own| own.min(least)).min(item.max)
        };
        let border = if item.is_along {
            frame.inline()
        } else {
            frame.block()
        };
        item.base = item.base.max(border);
        item.min = item.min.max(border);
        item.max = item.max.max(item.min);
        item.main = item.base.max(item.min).min(item.max);
    }

    /// Returns the size with borders a picture has by itself, or because of its
    /// size across the items.
    fn natural_of(
        &self,
        id: BoxId,
        space: &Space,
        frame: &Frame,
        cross: Option<Len>,
        is_inline: bool,
    ) -> Len {
        let shared = cross.and_then(|cross| {
            if is_inline {
                self.from_block(id, frame, cross)
            } else {
                self.from_inline(id, frame, cross)
            }
        });
        if let Some(shared) = shared {
            return shared;
        }
        let natural = self.tree[id].natural().unwrap_or_default();
        let size = self.axes(id).size(self.natural_size(&natural));
        if is_inline {
            if self.tree[id].is(flag::SIZED_INLINE) {
                return self.contained_size(id, true) + frame.inline();
            }
            let block = size.block + frame.block();
            let (min, max) = self.block_limits(id, space, frame, block);
            let limited = max.map_or(block, |max| block.min(max)).max(min);
            if limited != block
                && let Some(inline) = self.from_block(id, frame, limited)
            {
                return inline;
            }
            size.inline + frame.inline()
        } else {
            let mut free = *space;
            free.is_item = true;
            self.replaced_size(id, &free, frame).block
        }
    }

    /// Lets the items of a line grow or shrink until they fill it.
    fn flex_line(&self, way: &Way, items: &mut [Item], room: Len) {
        let gaps = Len(way.gap.0 * (items.len() as i32 - 1).max(0));
        let used: Len = items
            .iter()
            .map(|item| item.main + way.main_margins(item))
            .sum();
        let grows = used + gaps < room;
        let factor = |item: &Item| if grows { item.grow } else { item.shrink };
        for item in items.iter_mut() {
            item.is_frozen = factor(item) == 0.0
                || grows && item.base > item.main
                || !grows && item.base < item.main;
        }
        let left = |items: &[Item]| {
            let used: Len = items
                .iter()
                .map(|item| {
                    let own = if item.is_frozen { item.main } else { item.base };
                    own + way.main_margins(item)
                })
                .sum();
            (room - gaps - used).to_f64()
        };
        let first = left(items);
        loop {
            let open = items.iter().filter(|item| !item.is_frozen);
            let sum: f64 = open.map(&factor).sum();
            if items.iter().all(|item| item.is_frozen) {
                return;
            }
            let mut free = left(items);
            if sum < 1.0 && (first * sum).abs() < free.abs() {
                free = first * sum;
            }
            let inner = |item: &Item| {
                let frame = if item.is_along {
                    item.frame.inline()
                } else {
                    item.frame.block()
                };
                (item.base - frame).to_f64()
            };
            let weights: f64 = items
                .iter()
                .filter(|item| !item.is_frozen)
                .map(|item| item.shrink * inner(item))
                .sum();
            let mut violation = Len::ZERO;
            let mut wanted = Vec::with_capacity(items.len());
            let mut given = 0.0;
            let mut given_steps = Len::ZERO;
            for item in items.iter() {
                if item.is_frozen {
                    wanted.push((item.main, Len::ZERO));
                    continue;
                }
                let share = if grows {
                    if sum > 0.0 {
                        free * item.grow / sum
                    } else {
                        0.0
                    }
                } else if weights > 0.0 {
                    free * item.shrink * inner(item) / weights
                } else {
                    0.0
                };
                given += share;
                let more = Len::px((given * 64.0).round() / 64.0) - given_steps;
                given_steps += more;
                let size = item.base + more;
                let limited = size.min(item.max).max(item.min);
                violation += limited - size;
                wanted.push((limited, limited - size));
            }
            for (item, (size, change)) in items.iter_mut().zip(wanted) {
                if item.is_frozen {
                    continue;
                }
                item.main = size;
                item.is_frozen = match violation.cmp(&Len::ZERO) {
                    std::cmp::Ordering::Equal => true,
                    std::cmp::Ordering::Greater => change > Len::ZERO,
                    std::cmp::Ordering::Less => change < Len::ZERO,
                };
            }
        }
    }

    /// Lays out a box with flexible items.
    pub fn layout_flex(&self, id: BoxId, space: &Space) -> Fragment {
        let axes = self.axes(id);
        let frame = self.frame(id, space.base);
        let inline = self.inline_size(id, space, &frame);
        let width = (inline - frame.inline()).or_zero();
        let height = self.inner_height(id, space, &frame);
        let content = Logical::new(Some(width), height);
        let way = self.way(id, content);
        let (children, outs) = self.ordered_items(id);
        let known_cross = if way.is_row { height } else { Some(width) };
        let line_cross = known_cross.filter(|_| !way.wraps);
        let mut items: Vec<Item> = children
            .iter()
            .map(|child| self.flex_item(id, *child, &way, content, line_cross))
            .collect();
        let limit = if way.is_row {
            width
        } else {
            let known = self.known_block(id, space, &frame);
            let known = known.or_else(|| self.block_limits(id, space, &frame, Len::MAX).1);
            known.map_or(Len::MAX, |known| (known - frame.block()).or_zero())
        };
        let mut rows = split(&way, &items, limit);
        let main = if way.is_row {
            width
        } else {
            let longest = rows
                .iter()
                .map(|row| main_sum(&way, &items[row.items.clone()]));
            let content = longest.max().unwrap_or_default() + frame.block();
            let size = self.block_size(id, space, &frame, inline, content);
            (size - frame.block()).or_zero()
        };
        for row in &rows {
            self.flex_line(&way, &mut items[row.items.clone()], main);
        }
        let is_definite = way.is_row || height.is_some();
        for item in &mut items {
            let mut own = self.item_space(&way, item, content, Some(item.main), None);
            own.is_definite = is_definite;
            if let Some(cross) = line_cross
                && self.stretches(&way, item)
            {
                let size = self.stretched(&way, item, cross, &own);
                if item.is_along {
                    own.fixed.block = Some(size);
                } else {
                    own.fixed.inline = Some(size);
                }
                own.is_definite = true;
            }
            let fragment = self.layout(item.id, &own);
            item.cross = way.sizes(fragment.logical(axes)).1;
            item.fragment = Some(fragment);
        }
        for row in &mut rows {
            self.find_cross(&way, row, &mut items);
        }
        let count = rows.len();
        let gaps = Len(way.cross_gap.0 * (count as i32 - 1).max(0));
        let used: Len = rows.iter().map(|row| row.cross).sum::<Len>() + gaps;
        let (inner_cross, block) = if way.is_row {
            let block = self.block_size(id, space, &frame, inline, used + frame.block());
            ((block - frame.block()).or_zero(), block)
        } else {
            (width, main + frame.block())
        };
        let align = align::read(self.style(id).get(Property::ALIGN_CONTENT));
        self.place_rows(&way, &mut rows, align, inner_cross, used);
        let mut builder = Builder::new(id, axes, frame);
        builder.is_definite = height.is_some();
        for row in &rows {
            self.stretch_row(&way, row, &mut items, content, is_definite);
        }
        let mut made: Vec<(usize, Logical)> = Vec::with_capacity(items.len());
        for (number, row) in rows.iter().enumerate() {
            self.place_row(id, &way, row, &items, main, inner_cross, &mut made);
            if number == 0 {
                builder.baseline = self.flex_baseline(&way, row, &items, &made, false);
            }
            if number + 1 == count {
                let first = made.len() - row.items.len();
                builder.last_baseline = self.flex_baseline(&way, row, &items, &made[first..], true);
            }
        }
        let (left, start) = (frame.left(), frame.start());
        builder.baseline = builder.baseline.map(|line| line + start);
        builder.last_baseline = builder.last_baseline.map(|line| line + start);
        if has_rules(self.style(id)) {
            let size = (main, inner_cross);
            let gaps = self.flex_gaps(&way, &rows, &items, &made, size);
            builder.extra = Some(Box::new(Extra::Gaps(Gaps {
                container: Container::Flex,
                origin: Logical::new(left, start),
                width,
                columns: if way.is_row {
                    gaps.0.clone()
                } else {
                    gaps.1.clone()
                },
                rows: if way.is_row { gaps.1 } else { gaps.0 },
            })));
        }
        for (number, at) in made {
            let fragment = items[number].fragment.take().expect("it was laid out");
            builder.add(Logical::new(at.inline + left, at.block + start), fragment);
        }
        for child in outs {
            let (at, edges) = self.flex_static(id, child, &way, main, inner_cross);
            let at = Logical::new(at.inline + left, at.block + start);
            builder.add_out(child, at, edges);
        }
        self.finish(builder, Logical::new(inline, block), space)
    }

    /// Returns the gaps between the placed items and those between their
    /// lines. `size` is that of the content box along and across the items.
    fn flex_gaps(
        &self,
        way: &Way,
        rows: &[Row],
        items: &[Item],
        made: &[(usize, Logical)],
        size: (Len, Len),
    ) -> (Vec<Gap>, Vec<Gap>) {
        let mut made = made.iter();
        let lines: Vec<FlexLine> = rows
            .iter()
            .map(|row| {
                let across = if way.is_wrap_reversed {
                    size.1 - row.start - row.cross
                } else {
                    row.start
                };
                let items = made.by_ref().take(row.items.len()).map(|(number, at)| {
                    let item = &items[*number];
                    let at = if way.is_row { at.inline } else { at.block };
                    let at = if way.is_row && way.axes.is_reversed {
                        size.0 - at - item.main
                    } else {
                        at
                    };
                    let margins = way.margins(item);
                    let (mut before, mut after) = (margins[0], margins[1]);
                    if way.is_reversed {
                        std::mem::swap(&mut before, &mut after);
                    }
                    (
                        at - before.unwrap_or_default(),
                        at + item.main + after.unwrap_or_default(),
                    )
                });
                FlexLine {
                    cross: (across, row.cross),
                    items: items.collect(),
                }
            })
            .collect();
        between_items(&lines, size, way.is_reversed)
    }

    /// Finds the size of a line across its items, and its base line.
    fn find_cross(&self, way: &Way, row: &mut Row, items: &mut [Item]) {
        let (mut above, mut below, mut whole) = (Len::ZERO, Len::ZERO, Len::ZERO);
        let mut has_line = false;
        for item in &mut items[row.items.clone()] {
            let margins = way.margins(item);
            let outer = item.cross + way.cross_margins(item);
            let is_auto = margins[2].is_none() || margins[3].is_none();
            if item.align.word == Word::BASELINE && !is_auto {
                let line = self.item_baseline(way, item);
                item.baseline = line;
                if has_line {
                    above = above.max(line);
                    below = below.max(outer - line);
                } else {
                    (above, below) = (line, outer - line);
                    has_line = true;
                }
            } else {
                whole = whole.max(outer);
            }
        }
        row.cross = whole.max(above + below).or_zero();
        row.baseline = above;
    }

    /// Returns where the base line of an item is, from the first edge of its
    /// margins across the items.
    fn item_baseline(&self, way: &Way, item: &Item) -> Len {
        let fragment = item.fragment.as_ref().expect("it was laid out");
        let margins = way.margins(item);
        let before = margins[2].unwrap_or_default();
        let own = if item.align.is_last {
            fragment.last_baseline
        } else {
            fragment.baseline
        };
        let usable = way.is_row && fragment.axes.is_parallel(way.axes);
        let line = own.filter(|_| usable).unwrap_or(item.cross);
        if way.is_cross_turned {
            before + item.cross - line
        } else {
            before + line
        }
    }

    /// Puts lines of items across the box.
    fn place_rows(&self, way: &Way, rows: &mut [Row], align: Placement, cross: Len, used: Len) {
        if !way.wraps {
            if let Some(row) = rows.first_mut() {
                row.cross = cross;
            }
            return;
        }
        let mut free = cross - used;
        let is_stretched = matches!(align.word, Word::NORMAL | Word::STRETCH);
        if is_stretched && free > Len::ZERO && !rows.is_empty() {
            let count = rows.len() as i32;
            let (share, mut rest) = (free.0 / count, free.0 % count);
            for row in rows.iter_mut() {
                row.cross += Len(share + i32::from(rest > 0));
                rest -= 1;
            }
            free = Len::ZERO;
        }
        let is_left = (!way.is_row).then_some(!way.is_cross_turned);
        let spread = align::spread(align, free, rows.len(), way.is_wrap_reversed, is_left);
        let mut at = spread.before;
        for (number, row) in rows.iter_mut().enumerate() {
            row.start = at;
            at += row.cross + way.cross_gap + spread.after(number);
        }
    }

    /// Lays out the items again that are as high as their line.
    fn stretch_row(
        &self,
        way: &Way,
        row: &Row,
        items: &mut [Item],
        content: Logical<Option<Len>>,
        is_definite: bool,
    ) {
        for item in &mut items[row.items.clone()] {
            if !self.stretches(way, item) {
                continue;
            }
            let mut own = self.item_space(way, item, content, Some(item.main), None);
            own.is_definite = is_definite;
            let size = self.stretched(way, item, row.cross, &own);
            if size == item.cross {
                continue;
            }
            if item.is_along {
                own.fixed.block = Some(size);
            } else {
                own.fixed.inline = Some(size);
            }
            own.is_definite = true;
            let fragment = self.layout(item.id, &own);
            item.cross = way.sizes(fragment.logical(way.axes)).1;
            item.fragment = Some(fragment);
        }
    }

    /// Puts the items of a line at their places in the content box.
    #[allow(clippy::too_many_arguments)]
    fn place_row(
        &self,
        id: BoxId,
        way: &Way,
        row: &Row,
        items: &[Item],
        main: Len,
        cross: Len,
        made: &mut Vec<(usize, Logical)>,
    ) {
        let own = &items[row.items.clone()];
        let free = main - main_sum(way, own);
        let autos = own.iter().map(|item| {
            let margins = way.margins(item);
            i32::from(margins[0].is_none()) + i32::from(margins[1].is_none())
        });
        let autos: i32 = autos.sum();
        let is_shared = autos > 0 && free > Len::ZERO;
        let share = if is_shared {
            Len(free.0 / autos)
        } else {
            Len::ZERO
        };
        let spread = if is_shared {
            Spread::default()
        } else {
            let justify = align::read(self.style(id).get(Property::JUSTIFY_CONTENT));
            let is_left = way.is_row.then_some(!way.is_turned);
            align::spread(justify, free, own.len(), way.is_reversed, is_left)
        };
        let mut at = spread.before;
        for (number, item) in own.iter().enumerate() {
            let margins = way.margins(item);
            at += margins[0].unwrap_or(share);
            let across = row.start + self.cross_place(way, row, item);
            let along = if way.is_turned {
                main - at - item.main
            } else {
                at
            };
            let across = if way.is_cross_turned {
                cross - across - item.cross
            } else {
                across
            };
            let place = if way.is_row {
                Logical::new(along, across)
            } else {
                Logical::new(across, along)
            };
            made.push((row.items.start + number, place));
            at += item.main + margins[1].unwrap_or(share) + way.gap + spread.after(number);
        }
    }

    /// Returns where an item is across its line, without its margins.
    fn cross_place(&self, way: &Way, row: &Row, item: &Item) -> Len {
        let margins = way.margins(item);
        let free = row.cross - item.cross - way.cross_margins(item);
        let before = margins[2].unwrap_or_default();
        match (margins[2], margins[3]) {
            (None, None) => return free.or_zero().half(),
            (None, Some(_)) => return free.or_zero(),
            (Some(before), None) => return before,
            _ => {}
        }
        let shift = match item.align.word {
            Word::BASELINE => {
                if item.align.is_last {
                    free.min(row.baseline - item.baseline).max(Len::ZERO)
                } else {
                    row.baseline - item.baseline
                }
            }
            word => {
                let own = self.axes(item.id);
                self.item_shift(word, free, way, own)
            }
        };
        if item.align.is_safe == Some(true) && free < Len::ZERO {
            return before;
        }
        before + shift
    }

    /// Returns how far an item is moved across its line by a keyword.
    fn item_shift(&self, word: Word, free: Len, way: &Way, own: Axes) -> Len {
        let is_turned = way.is_wrap_reversed;
        let is_own_turned = if way.is_row {
            way.is_cross_turned
        } else {
            way.is_cross_turned != own.is_reversed
        };
        let at_end = match word {
            Word::CENTER => return free.half(),
            Word::FLEX_END => true,
            Word::START => is_turned,
            Word::END => !is_turned,
            Word::SELF_START => is_own_turned,
            Word::SELF_END => !is_own_turned,
            Word::LEFT => way.is_cross_turned,
            Word::RIGHT => !way.is_cross_turned,
            _ => false,
        };
        if at_end { free } else { Len::ZERO }
    }

    /// Returns the base line of a box with flexible items, from its content.
    fn flex_baseline(
        &self,
        way: &Way,
        row: &Row,
        items: &[Item],
        made: &[(usize, Logical)],
        is_last: bool,
    ) -> Option<Len> {
        let own = made.iter().filter(|(number, _)| row.items.contains(number));
        let aligned = own
            .clone()
            .find(|(number, _)| way.is_row && items[*number].align.word == Word::BASELINE);
        let mut own = own;
        let (number, at) = aligned.or_else(|| if is_last { own.last() } else { own.next() })?;
        let fragment = items[*number].fragment.as_ref()?;
        let line = if is_last {
            fragment.last_baseline
        } else {
            fragment.baseline
        };
        let line = line.filter(|_| fragment.axes.is_parallel(way.axes));
        Some(at.block + line.unwrap_or(fragment.logical(way.axes).block))
    }

    /// Returns where something would be that is placed, if it was the only
    /// item.
    fn flex_static(
        &self,
        id: BoxId,
        child: BoxId,
        way: &Way,
        main: Len,
        cross: Len,
    ) -> (Logical, Logical<Edge>) {
        let style = self.style(id);
        let justify = align::read(style.get(Property::JUSTIFY_CONTENT));
        let names = (Property::ALIGN_SELF, Property::ALIGN_ITEMS);
        let align = align::of_item(self.style(child), style, names);
        let two = Len(2);
        let is_left = way.is_row.then_some(!way.is_turned);
        let justify = match justify.word {
            Word::SPACE_BETWEEN => Word::FLEX_START,
            Word::SPACE_AROUND | Word::SPACE_EVENLY => Word::CENTER,
            other => other,
        };
        let justify = Placement {
            word: justify,
            is_safe: None,
            is_last: false,
        };
        let along = align::spread(justify, two, 1, way.is_reversed, is_left).before;
        let across = self.item_shift(align.word, two, way, self.axes(child));
        let edge = |shift: Len, is_turned: bool, whole: Len| match (shift.0, is_turned) {
            (1, _) => (whole.half(), Edge::Center),
            (0, false) | (2, true) => (Len::ZERO, Edge::Start),
            _ => (whole, Edge::End),
        };
        let along = edge(along, way.is_turned, main);
        let across = edge(across, way.is_cross_turned, cross);
        if way.is_row {
            (
                Logical::new(along.0, across.0),
                Logical::new(along.1, across.1),
            )
        } else {
            (
                Logical::new(across.0, along.0),
                Logical::new(across.1, along.1),
            )
        }
    }
}

/// Returns the room items take with margins and the space between them.
fn main_sum(way: &Way, items: &[Item]) -> Len {
    let gaps = Len(way.gap.0 * (items.len() as i32 - 1).max(0));
    let used: Len = items
        .iter()
        .map(|item| item.main + way.main_margins(item))
        .sum();
    used + gaps
}

/// Splits items into lines that fit into some room.
fn split(way: &Way, items: &[Item], room: Len) -> Vec<Row> {
    let row = |items: std::ops::Range<usize>| Row {
        items,
        cross: Len::ZERO,
        baseline: Len::ZERO,
        start: Len::ZERO,
    };
    if !way.wraps || items.is_empty() {
        return vec![row(0..items.len())];
    }
    let mut rows = Vec::new();
    let (mut start, mut used) = (0, Len::ZERO);
    for (at, item) in items.iter().enumerate() {
        let own = item.main + way.main_margins(item);
        if at > start && used + way.gap + own > room {
            rows.push(row(start..at));
            (start, used) = (at, own);
        } else {
            used += own + if at > start { way.gap } else { Len::ZERO };
        }
    }
    rows.push(row(start..items.len()));
    rows
}
