//! Boxes whose items grow and shrink to fill lines.

use crate::align::{self, Placement, Spread};
use crate::baseline::{Baseline, Offers};
use crate::engine::{
    Builder, Engine, Frame, Pages, Range, Space, as_calc_size, is_content_size, is_sized_auto,
    length, size_names,
};
use crate::fragment::{Edge, Extra, Fragment};
use crate::gaps::{Container, FlexLine, Gap, Gaps, between_items, has_rules};
use crate::geometry::{Axes, Edges, Len, Logical};
use crate::paging::{Band, DEEPEST, Piece};
use crate::tree::{BoxId, Kind, flag};
use css::value::Value;
use css::{Property, Word};
use std::rc::Rc;

/// How many steps finding out where balanced lines end may take.
const MOST_BALANCING: usize = 50_000_000;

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
    /// Where its base line is, from the edge of its margins, if it is aligned
    /// by that.
    baseline: Option<Baseline>,
}

/// A line of items.
struct Row {
    /// The items.
    items: std::ops::Range<usize>,
    /// Its size across the items.
    cross: Len,
    /// Where the base lines of its items are, from its start and its end.
    baselines: [Len; 2],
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
    /// How many lines there are at least, if items are spread evenly over them.
    balance: Option<usize>,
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

/// What the lines of a flexible box are made for: the room of the box, its
/// frame, its size along lines and that of its content.
type Around<'a> = (&'a Space, &'a Frame, Len, Logical<Option<Len>>);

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

    /// Returns the items at the start or the end of a box that wraps or has its
    /// items below each other: with columns of a known height one of each.
    pub fn flex_edge_items(&self, id: BoxId, is_start: bool) -> Vec<BoxId> {
        let (mut items, _) = self.ordered_items(id);
        let content = Logical::new(None, self.styled_height(id));
        let way = self.way(id, content);
        if way.is_reversed && !way.is_row {
            items.reverse();
        }
        let only = if is_start {
            items.first()
        } else {
            items.last()
        };
        let only = only.copied().into_iter().collect();
        let Some(limit) = content.block.filter(|_| !way.is_row && way.wraps) else {
            return only;
        };
        let (ordered, _) = self.ordered_items(id);
        let made: Vec<Item> = ordered
            .iter()
            .map(|child| self.flex_item(id, *child, &way, content, None))
            .collect();
        let at_start = is_start != way.is_reversed;
        let edge = |row: Row| {
            let own = &ordered[row.items];
            let found = if at_start { own.first() } else { own.last() };
            found.copied()
        };
        split(&way, &made, limit)
            .into_iter()
            .filter_map(edge)
            .collect()
    }

    /// Reads how the items of a box follow each other.
    fn way(&self, id: BoxId, content: Logical<Option<Len>>) -> Way {
        let axes = self.axes(id);
        let style = self.style(id);
        let direction = style.word(Property::FLEX_DIRECTION);
        let given = style.get(Property::FLEX_WRAP);
        let wrap = |word: Word| given.is(word) || given.items().iter().any(|own| own.is(word));
        let is_row = matches!(direction, Word::ROW | Word::ROW_REVERSE);
        let is_reversed = matches!(direction, Word::ROW_REVERSE | Word::COLUMN_REVERSE);
        let is_wrap_reversed = wrap(Word::WRAP_REVERSE);
        let gaps = (
            gap(style.get(Property::COLUMN_GAP), content.inline),
            gap(style.get(Property::ROW_GAP), content.block),
        );
        Way {
            axes,
            is_row,
            is_turned: is_reversed != (is_row && axes.is_reversed),
            is_reversed,
            wraps: !wrap(Word::NOWRAP),
            balance: wrap(Word::BALANCE)
                .then(|| (style.number(Property::FLEX_LINE_COUNT) as usize).max(1)),
            is_cross_turned: is_wrap_reversed != (!is_row && axes.is_reversed),
            is_wrap_reversed,
            gap: if is_row { gaps.0 } else { gaps.1 },
            cross_gap: if is_row { gaps.1 } else { gaps.0 },
        }
    }

    /// Reports whether something in a box takes percentages of how high the box
    /// is. `depth` is how many boxes in each other are asked.
    pub fn has_height_parts(&self, id: BoxId, depth: usize) -> bool {
        self.tree[id].children.iter().any(|child| {
            let style = self.style(*child);
            let (_, (size, min, max)) = size_names(self.axes(*child));
            let is_shifted = style.word(Property::POSITION) == Word::RELATIVE
                && (style.get(Property::TOP).has_percent()
                    || style.get(Property::BOTTOM).has_percent());
            is_shifted
                || [size, min, max, Property::FLEX_BASIS]
                    .iter()
                    .any(|name| style.get(*name).has_percent())
                || depth > 0
                    && self.passes_height(*child)
                    && self.has_height_parts(*child, depth - 1)
        })
    }

    /// Returns the sizes a box with flexible items asks for.
    pub fn flex_range(&self, id: BoxId) -> Range {
        let way = self.way(id, Logical::new(None, None));
        let (children, _) = self.ordered_items(id);
        if !way.is_row {
            let own = children
                .iter()
                .map(|child| self.outer_range(*child, way.axes));
            let mut range = own.fold(Range::default(), Range::joined);
            if way.wraps
                && let Some(wrapped) = self.wrapped_size(id, &way, &children)
            {
                range.max = wrapped;
            }
            range.max = range.max.max(range.min);
            return range;
        }
        let mut range = Range::default();
        let mut sizes = Vec::with_capacity(children.len());
        for child in children {
            if self.is_collapsed(child) {
                continue;
            }
            let own = self.item_range(id, child, &way);
            sizes.push(own.max.or_zero());
            range.max += own.max;
            range.min = if way.wraps {
                range.min.max(own.min)
            } else {
                range.min + own.min
            };
        }
        if sizes.len() > 1 {
            let gaps = Len(way.gap.0.saturating_mul(sizes.len() as i32 - 1));
            range.max += gaps;
            if !way.wraps {
                range.min += gaps;
            }
        }
        if let Some(lines) = way.balance.filter(|lines| *lines > 1)
            && !sizes.is_empty()
        {
            range.max = least_room(&sizes, way.gap, lines);
        }
        range.max = range.max.max(range.min);
        range
    }

    /// Returns the sizes with margins an item asks for along the line it is in.
    /// One that starts with a size of its own that it cannot leave asks for that.
    fn item_range(&self, id: BoxId, child: BoxId, way: &Way) -> Range {
        let mut range = self.outer_range(child, way.axes);
        let basis = self.style(child).get(Property::FLEX_BASIS);
        if basis.is(Word::AUTO) {
            return range;
        }
        let item = self.flex_item(id, child, way, Logical::new(None, None), None);
        let margins = way.main_margins(&item);
        let is_stuck = |size: Len| {
            size - margins > item.base && item.grow == 0.0
                || size - margins < item.base && item.shrink == 0.0
        };
        if is_stuck(range.max) {
            range.max = item.main + margins;
        }
        if !way.wraps && length(basis, None).is_some() && is_stuck(range.min) {
            range.min = item.main + margins;
        }
        range
    }

    /// Returns the height with borders of an item that is as high as the only line
    /// of the box it is in, as far as styles alone tell it.
    pub fn line_height_of(&self, id: BoxId) -> Option<Len> {
        let parent = self.tree[id].parent;
        let is_item = matches!(self.tree[parent].kind, Kind::Flex) && self.tree[id].is_in_flow();
        let (_, (size, least, most)) = size_names(self.axes(id));
        let style = self.style(id);
        if !is_item || !style.get(size).is(Word::AUTO) || self.axes(id).is_vertical {
            return None;
        }
        let height = self.styled_height(parent)?;
        let way = self.way(parent, Logical::new(None, Some(height)));
        let names = (Property::ALIGN_SELF, Property::ALIGN_ITEMS);
        let place = align::of_item(style, self.style(parent), names);
        let margins = self.margins(id, way.axes, None);
        let fills = matches!(place.word, Word::STRETCH | Word::NORMAL)
            && margins.start.is_some()
            && margins.end.is_some();
        if !way.is_row || way.wraps || !fills {
            return None;
        }
        let frame = self.frame(id, None).block();
        let own = height - margins.start.unwrap_or_default() - margins.end.unwrap_or_default();
        let read = |name: Property| {
            let size = length(style.get(name), Some(height))?;
            Some(self.with_frame(id, size, frame))
        };
        let own = read(most).map_or(own, |most| own.min(most));
        Some(read(least).map_or(own, |least| own.max(least)).max(frame))
    }

    /// Returns the size along its lines a box with columns of items asks for, if
    /// that is not the one of the widest item.
    fn wrapped_size(&self, id: BoxId, way: &Way, children: &[BoxId]) -> Option<Len> {
        let frame = self.frame(id, None);
        let mut space = Space::of(Len::MAX, None);
        space.percent.inline = None;
        space.base = None;
        let known = self.known_block(id, &space, &frame);
        let known = known.or_else(|| self.block_limits(id, &space, &frame, Len::MAX).1);
        let names = (Property::ALIGN_SELF, Property::ALIGN_ITEMS);
        let is_simple = known.is_none()
            && way.balance.is_none()
            && children.iter().all(|child| {
                let place = align::of_item(self.style(*child), self.style(id), names);
                place.word != Word::BASELINE
            });
        if is_simple || children.is_empty() {
            return None;
        }
        let limit = known.map_or(Len::MAX, |known| (known - frame.block()).or_zero());
        let mut items: Vec<Item> = children
            .iter()
            .map(|child| {
                let outer = self.outer_range(*child, way.axes).max;
                let content = Logical::new(Some(outer), None);
                let mut item = self.flex_item(id, *child, way, content, None);
                item.cross = outer - way.cross_margins(&item);
                if item.align.word == Word::BASELINE {
                    let own = self.item_space(way, &item, content, None, Some(item.cross));
                    item.fragment = Some(self.layout(item.id, &own));
                }
                item
            })
            .collect();
        let mut rows = split(way, &items, limit);
        for row in &mut rows {
            self.find_cross(id, way, row, &mut items);
        }
        let gaps = Len(way.cross_gap.0.saturating_mul(rows.len() as i32 - 1));
        Some(rows.iter().map(|row| row.cross).sum::<Len>() + gaps)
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
        if let Some(lines) = way.balance.filter(|lines| *lines > 1)
            && !item.is_along
            && let Some(cross) = if way.is_row {
                content.block
            } else {
                content.inline
            }
        {
            let lines = i32::try_from(lines).unwrap_or(i32::MAX);
            let gaps = Len(way.cross_gap.0.saturating_mul(lines - 1));
            space.available = Len((cross - gaps).or_zero().0 / lines);
        }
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
            baseline: None,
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
        let (along, across) = size_names(self.axes(item.id));
        let name = if item.is_along { across.0 } else { along.0 };
        let size = self.style(item.id).get(name);
        if size.is(Word::STRETCH) || size.is(Word::WEBKIT_FILL_AVAILABLE) {
            return true;
        }
        let margins = way.margins(item);
        let has_margins = margins[2].is_some() && margins[3].is_some();
        item.align.word == Word::STRETCH && has_margins && size.is(Word::AUTO)
    }

    /// Reports whether the smallest or largest size of an item across the
    /// lines of the flex box is that of its line, which is only known once the
    /// lines are made.
    fn is_limited_by_line(&self, item: &Item) -> bool {
        let (along, across) = size_names(self.axes(item.id));
        let (_, least, most) = if item.is_along { across } else { along };
        [least, most].into_iter().any(|name| {
            let size = self.style(item.id).get(name);
            size.is(Word::STRETCH) || size.is(Word::WEBKIT_FILL_AVAILABLE)
        })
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
        let along_room = room.map_or(Len::MAX, |room| {
            let margins = self.plain_margins(id, self.axes(id), space.base);
            (room - margins.inline()).or_zero()
        });
        let read = |value: &Value| {
            if item.is_along {
                self.inline_of(id, value, space, &frame, along_room)
            } else {
                self.block_of(id, value, space, &frame)
            }
        };
        let known_cross = if item.is_along {
            self.known_block(id, space, &frame)
        } else {
            let fixed = space.fixed.inline;
            let room = space.available - self.plain_margins(id, self.axes(id), space.base).inline();
            let read = |name: Property| self.inline_of(id, style.get(name), space, &frame, room);
            let is_led = self.asked_ratio(id).is_some() && !own.is_replaced();
            let content = || {
                let range = self.sized_range(id, space, &frame).plus(frame.inline());
                is_led.then(|| range.fit(room))
            };
            let limited = |size: Len| {
                let size = read(along.2).map_or(size, |most| size.min(most));
                read(along.1).map_or(size, |least| size.max(least))
            };
            fixed.or_else(|| {
                let size = read(along.0).or_else(content)?;
                Some(if is_led { limited(size) } else { size })
            })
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
                let mut free = space.clone();
                if item.is_along {
                    free.fixed.inline = None;
                } else {
                    free.fixed.block = None;
                }
                let natural = self.natural_of(id, &free, &frame, known_cross, item.is_along);
                return natural;
            }
            if item.is_along {
                let height = self.height_inside(id, space, &frame);
                let range = self.range(id, height).plus(frame.inline());
                let size = if is_least { range.min } else { range.max };
                let (least, most) = self.shared_limits(id, space, &frame);
                let size = most.map_or(size, |most| size.min(most));
                least.map_or(size, |least| size.max(least))
            } else {
                let mut free = space.clone();
                free.is_item = true;
                if style.get(size).has_percent() {
                    free.percent.block = None;
                }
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
        let percent = if item.is_along {
            space.percent.inline
        } else {
            space.percent.block
        };
        let edges = if item.is_along {
            frame.inline()
        } else {
            frame.block()
        };
        let calculated = |value: &Value, based: &dyn Fn(&Value) -> Option<Len>| {
            let function = as_calc_size(value)?;
            self.calc_size(id, function, percent, edges, based)
        };
        let based_on_wanted = |keyword: &Value| {
            let found = match keyword {
                Value::Word(Word::CONTENT) => None,
                Value::Word(Word::AUTO) => Some(style.get(size))
                    .filter(|_| !basis.is(Word::AUTO))
                    .and_then(read),
                keyword => read(keyword),
            };
            Some(found.unwrap_or_else(|| content(false)))
        };
        let base = match as_calc_size(wanted) {
            _ if is_open => None,
            Some(_) => calculated(wanted, &based_on_wanted),
            None => read(wanted),
        };
        item.base = base.unwrap_or_else(|| {
            let shared = known_cross.filter(|_| self.asked_ratio(id).is_some());
            shared
                .and_then(from_ratio)
                .unwrap_or_else(|| content(false))
        });
        let read_limit = |value: &Value| {
            read(value)
                .or_else(|| calculated(value, &|_| (!item.is_along).then(|| content(true))))
                .or_else(|| {
                    let is_content = !item.is_along && is_content_size(value);
                    is_content.then(|| content(true))
                })
        };
        item.max = read_limit(style.get(most)).unwrap_or(Len::MAX);
        let value = style.get(least);
        let is_automatic = value.is(Word::AUTO) || is_sized_auto(value);
        item.min = if !is_automatic {
            read_limit(value).unwrap_or_default()
        } else if self.scrolls_along(id, size) {
            calculated(value, &|_| Some(Len::ZERO)).unwrap_or_default()
        } else {
            let specified = Some(style.get(size))
                .filter(|value| !value.is(Word::AUTO) && !is_sized_auto(value))
                .and_then(read);
            let mut least = content(true);
            if !item.is_along && !own.is_replaced() && self.asked_ratio(id).is_some() {
                let limit = |name: Property| {
                    let value = Some(style.get(name)).filter(|own| length(own, None).is_some());
                    let size = self.inline_of(id, value?, space, &frame, Len::MAX)?;
                    self.from_inline(id, &frame, size)
                };
                least = limit(along.2).map_or(least, |most| least.min(most));
                least = limit(along.1).map_or(least, |own| least.max(own));
            }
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
            let least = specified.map_or(least, |own| own.min(least)).min(item.max);
            calculated(value, &|_| Some(least)).unwrap_or(least)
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
            let mut free = space.clone();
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

    /// Moves lines of items, or items in a column, that would be cut by the end
    /// of a column or page of what is around the box. `space_of` returns the
    /// room an item was laid out in, `main` is the size of the box along the items,
    /// `end` that of its frame after them and `is_open` tells whether it is as high
    /// as they are. Returns how much higher all became, and whether something is
    /// parted that asks not to be.
    fn page_flex(
        &self,
        way: &Way,
        (rows, items, made): (&mut [Row], &mut [Item], &mut [(usize, Logical)]),
        pages: Pages,
        (main, end, is_open): (Len, Len, bool),
        space_of: impl Fn(&Item) -> Space,
    ) -> (Len, bool) {
        let mut is_bad = false;
        let axes = way.axes;
        let mut all = None;
        let height = |item: &Item| if way.is_row { item.cross } else { item.main };
        let mut groups: Vec<Vec<usize>> = Vec::new();
        let mut first = 0;
        for row in rows.iter() {
            groups.push((first..first + row.items.len()).collect());
            first += row.items.len();
        }
        if way.is_row {
            groups = vec![groups.concat()];
        }
        for mut group in groups {
            let extent = if way.is_row {
                Len::ZERO
            } else {
                let own = group.first().zip(group.last());
                own.map_or(Len::ZERO, |(first, last)| {
                    main_sum(way, &items[*first..=*last])
                }) - main
            };
            group.sort_by_key(|at| made[*at].1.block);
            let mut spans: Vec<Band> = Vec::new();
            let mut places = Vec::with_capacity(group.len());
            let mut order: Vec<usize> = (0..rows.len()).collect();
            if way.is_row {
                order.sort_by_key(|at| rows[*at].start);
                if way.is_cross_turned {
                    order.reverse();
                }
                for at in &order {
                    let tops = made.iter().filter(|own| rows[*at].items.contains(&own.0));
                    let top = tops.map(|own| own.1.block).min().unwrap_or_default();
                    let top = if way.is_cross_turned {
                        top.or_zero()
                    } else {
                        rows[*at].start
                    };
                    spans.push(Band {
                        start: top,
                        size: rows[*at].cross,
                        is_open,
                        before: Len::ZERO,
                        after: Len::ZERO,
                        ..Band::default()
                    });
                }
            }
            for at in &group {
                let (number, place) = made[*at];
                let item = &items[number];
                let row = if way.is_row {
                    let row = order
                        .iter()
                        .position(|row| rows[*row].items.contains(&number));
                    row.unwrap_or(0)
                } else {
                    let margins = self.plain_margins(item.id, axes, space_of(item).base);
                    spans.push(Band {
                        start: place.block,
                        size: item.main,
                        before: margins.start,
                        after: margins.end,
                        ..Band::default()
                    });
                    spans.len() - 1
                };
                places.push(Piece {
                    id: item.id,
                    first: row,
                    last: row,
                    top: place.block,
                    height: height(item),
                    after: match way.is_row {
                        true => way.margins(item)[3].unwrap_or_default().or_zero(),
                        false => Len::ZERO,
                    },
                    grows: self.follows_content(way, item, is_open),
                    is_whole: false,
                    space: space_of(item),
                });
            }
            let moved = self.page_rows(&pages, axes, (&spans, end), &places);
            is_bad |= moved.is_bad;
            for ((at, piece), grown) in group.iter().zip(&places).zip(&moved.pieces) {
                let mut grown = *grown;
                let item = &items[made[*at].0];
                if way.is_row && self.stretches(way, item) {
                    let (top, row) = (made[*at].1.block, &spans[piece.first]);
                    let end = row.start + row.size + moved.grown[piece.first] - piece.after;
                    grown = grown.max(end - top - item.cross);
                }
                let down = piece.top + moved.rows[piece.first];
                made[*at].1.block = down;
                let own = self.pages_of(piece.id, axes, &pages, down);
                let item = &mut items[made[*at].0];
                item.fragment = Some(self.repaged(piece.id, &piece.space, axes, own, grown));
                if way.is_row {
                    item.cross += grown;
                } else {
                    item.main += grown;
                }
            }
            if way.is_row {
                for (place, at) in order.iter().enumerate() {
                    rows[*at].start += moved.rows[place];
                    rows[*at].cross += moved.grown[place];
                }
            }
            let end = extent + moved.all;
            all = Some(all.map_or(end, |all: Len| all.max(end)));
        }
        (all.unwrap_or_default(), is_bad)
    }

    /// Reports whether an item is as high as its content, so that it becomes higher
    /// where that is cut. `is_open` says whether the box around it is, too.
    fn follows_content(&self, way: &Way, item: &Item, is_open: bool) -> bool {
        let style = self.style(item.id);
        let name = size_names(way.axes).1.0;
        let is_auto = style.get(name).is(Word::AUTO);
        if way.is_row {
            return is_auto;
        }
        match style.get(Property::FLEX_BASIS) {
            Value::Word(Word::CONTENT) => true,
            basis => is_auto && (is_open || basis.is(Word::AUTO)),
        }
    }

    /// Reads the items of a box, puts them into lines and finds their sizes and
    /// those of the lines. Returns the size of the box along them, too. `around` is
    /// the room of the box, its frame, its size along lines and that of its
    /// content.
    fn flex_lines(
        &self,
        id: BoxId,
        way: &Way,
        children: &[BoxId],
        (space, frame, inline, content): Around,
    ) -> (Vec<Item>, Vec<Row>, Len) {
        let width = content.inline.unwrap_or_default();
        let height = content.block;
        let known_cross = if way.is_row { height } else { Some(width) };
        let line_cross = known_cross.filter(|_| !way.wraps);
        let mut items: Vec<Item> = children
            .iter()
            .map(|child| self.flex_item(id, *child, way, content, line_cross))
            .collect();
        let limit = if way.is_row {
            width
        } else {
            let most = || {
                let most = self.block_limits(id, space, &frame, Len::MAX).1?;
                Some((most - frame.block()).or_zero())
            };
            let fixed = space.fixed.block;
            let fixed = fixed.map(|fixed| (fixed - frame.block()).or_zero());
            fixed.or(height).or_else(most).unwrap_or(Len::MAX)
        };
        let mut rows = split(way, &items, limit);
        let main = if way.is_row {
            width
        } else {
            let longest = rows
                .iter()
                .map(|row| main_sum(way, &items[row.items.clone()]));
            let content = longest.max().unwrap_or_default() + frame.block();
            let size = self.block_size(id, space, &frame, inline, content);
            (size - frame.block()).or_zero()
        };
        for row in &rows {
            self.flex_line(way, &mut items[row.items.clone()], main);
        }
        let is_definite = way.is_row || height.is_some();
        for item in &mut items {
            let mut own = self.item_space(way, item, content, Some(item.main), None);
            own.is_definite = is_definite;
            if let Some(cross) = line_cross
                && self.stretches(way, item)
            {
                let size = self.stretched(way, item, cross, &own);
                if item.is_along {
                    own.fixed.block = Some(size);
                } else {
                    own.fixed.inline = Some(size);
                }
                own.is_definite = true;
            }
            let fragment = self.layout(item.id, &own);
            item.cross = way.sizes(fragment.logical(way.axes)).1;
            item.fragment = Some(fragment);
        }
        for row in &mut rows {
            self.find_cross(id, way, row, &mut items);
        }
        (items, rows, main)
    }

    /// Returns the items of a box that are not collapsed. With each other one
    /// comes how many of those are up to it, but itself, and the size of its
    /// line, which stays as large.
    fn without_collapsed(
        &self,
        id: BoxId,
        way: &Way,
        children: Vec<BoxId>,
        around: Around,
    ) -> (Vec<BoxId>, Vec<(usize, Len)>) {
        if !children.iter().any(|child| self.is_collapsed(*child)) {
            return (children, Vec::new());
        }
        let (_, rows, _) = self.flex_lines(id, way, &children, around);
        let mut kept = Vec::with_capacity(children.len());
        let mut struts = Vec::new();
        for row in &rows {
            for child in &children[row.items.clone()] {
                if self.is_collapsed(*child) {
                    struts.push((kept.len().saturating_sub(1), row.cross));
                } else {
                    kept.push(*child);
                }
            }
        }
        (kept, struts)
    }

    /// Reports whether an item takes no room along its line.
    fn is_collapsed(&self, id: BoxId) -> bool {
        self.style(id).word(Property::VISIBILITY) == Word::COLLAPSE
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
        let around = (space, &frame, inline, content);
        let (children, struts) = self.without_collapsed(id, &way, children, around);
        let (mut items, mut rows, main) = self.flex_lines(id, &way, &children, around);
        for (at, strut) in struts {
            let row = rows.iter_mut().find(|row| at < row.items.end || at == 0);
            if let Some(row) = row {
                row.cross = row.cross.max(strut);
            }
        }
        let is_definite = way.is_row || height.is_some();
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
            let (is_first, is_final) = (number == 0, number + 1 == count);
            let edges = if way.is_wrap_reversed {
                (is_final, is_first)
            } else {
                (is_first, is_final)
            };
            if edges.0 {
                builder.baseline = self.flex_baseline(id, &way, row, &items, &made, false);
            }
            if edges.1 {
                let first = made.len() - row.items.len();
                builder.last_baseline =
                    self.flex_baseline(id, &way, row, &items, &made[first..], true);
            }
        }
        let (left, start) = (frame.left(), frame.start());
        builder.baseline = builder.baseline.map(|line| line + start);
        builder.last_baseline = builder.last_baseline.map(|line| line + start);
        let mut block = block;
        if let Some(pages) = &space.pages {
            let pages = self.pages_inside(id, &frame, pages).from(start);
            let (more, is_bad) = self.page_flex(
                &way,
                (&mut rows, &mut items, &mut made),
                pages,
                (main, frame.end(), height.is_none()),
                |item| {
                    let mut own = self.item_space(&way, item, content, Some(item.main), None);
                    own.is_definite = true;
                    let cross = Some(item.cross).filter(|_| self.stretches(&way, item));
                    if item.is_along {
                        own.fixed.block = cross;
                    } else {
                        own.fixed.inline = cross.or(own.fixed.inline);
                    }
                    own
                },
            );
            builder.is_bad = is_bad;
            block = if height.is_none() {
                block + more
            } else if space.fixed.block.is_some() {
                block
            } else {
                self.paged_block(id, &frame, space.pages.as_ref(), Len::ZERO, block)
            };
        }
        if has_rules(self.style(id)) {
            let down = (block - frame.block()).or_zero();
            let size = if way.is_row {
                (main, down)
            } else {
                (down, inner_cross)
            };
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
                seen: Gaps::WHOLE,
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

    /// Finds the size of a line across its items, and its base lines.
    fn find_cross(&self, id: BoxId, way: &Way, row: &mut Row, items: &mut [Item]) {
        let mut whole = Len::ZERO;
        let mut sides: [Option<(Len, Len)>; 2] = [None; 2];
        for item in &mut items[row.items.clone()] {
            let outer = item.cross + way.cross_margins(item);
            item.baseline = self.flex_item_baseline(id, way, item);
            let Some(Baseline { line, is_end }) = item.baseline else {
                whole = whole.max(outer);
                continue;
            };
            let side = sides[usize::from(is_end)].get_or_insert((line, outer - line));
            *side = (side.0.max(line), side.1.max(outer - line));
        }
        for (at, side) in sides.into_iter().enumerate() {
            let (near, far) = side.unwrap_or_default();
            whole = whole.max(near + far);
            row.baselines[at] = near;
        }
        row.cross = whole.or_zero();
    }

    /// Returns where the base line of an item is, from the edge of its margins
    /// across the items, if it is aligned by that.
    fn flex_item_baseline(&self, id: BoxId, way: &Way, item: &Item) -> Option<Baseline> {
        let [_, _, Some(before), Some(after)] = way.margins(item) else {
            return None;
        };
        if item.align.word != Word::BASELINE {
            return None;
        }
        let fragment = item.fragment.as_ref()?;
        let is_far = if way.is_row {
            way.axes.is_flipped
        } else {
            way.axes.is_rising != way.axes.is_reversed
        };
        let mut made = self.item_baseline(id, fragment, way.is_row, is_far, item.align.is_last);
        if way.is_wrap_reversed {
            made.line = item.cross - made.line;
        }
        made.line += if made.is_end { after } else { before };
        Some(made)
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
                if self.is_limited_by_line(item) {
                    let mut own = self.item_space(way, item, content, Some(item.main), None);
                    own.is_definite = is_definite;
                    if item.is_along {
                        own.height = Some(row.cross);
                    } else {
                        own.available = row.cross;
                    }
                    let fragment = self.layout(item.id, &own);
                    item.cross = way.sizes(fragment.logical(way.axes)).1;
                    item.fragment = Some(fragment);
                }
                continue;
            }
            let mut own = self.item_space(way, item, content, Some(item.main), None);
            own.is_definite = is_definite;
            let size = self.stretched(way, item, row.cross, &own);
            let is_done = size == item.cross;
            if is_done && !(item.is_along && self.has_height_parts(item.id, DEEPEST)) {
                continue;
            }
            if item.is_along {
                own.fixed.block = Some(size);
            } else {
                own.fixed.inline = Some(size);
            }
            own.is_definite |= item.is_along;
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
                let own = item.baseline.unwrap_or_default();
                let more = row.baselines[usize::from(own.is_end)] - own.line;
                if own.is_end { free - more } else { more }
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
        id: BoxId,
        way: &Way,
        row: &Row,
        items: &[Item],
        made: &[(usize, Logical)],
        is_last: bool,
    ) -> Option<Len> {
        let mut offers = Offers::default();
        let mut made: Vec<&(usize, Logical)> = made.iter().collect();
        if way.is_reversed {
            made.reverse();
        }
        for (number, at) in made {
            if !row.items.contains(number) {
                continue;
            }
            let item = &items[*number];
            let fragment = item.fragment.as_ref()?;
            let size = fragment.logical(way.axes).block;
            let own = self.item_baseline(id, fragment, true, way.axes.is_flipped, is_last);
            let side = item.baseline.filter(|_| way.is_row).map(|own| own.is_end);
            offers.add(at.block + own.from_start(size), side, is_last);
        }
        offers.best()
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
        let word = match align.word {
            Word::BASELINE if align.is_last => Word::END,
            Word::BASELINE => Word::START,
            other => other,
        };
        let across = self.item_shift(word, two, way, self.axes(child));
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

/// Returns the room each item takes along its line, for finding where lines
/// end. Those of balanced lines take no less than nothing.
fn extents(way: &Way, items: &[Item]) -> Vec<Len> {
    let own = items
        .iter()
        .map(|item| item.main + way.main_margins(item))
        .map(|own| {
            if way.balance.is_some() {
                own.or_zero()
            } else {
                own
            }
        });
    own.collect()
}

/// Returns where lines start that take as much as fits into some room.
fn greedy(sizes: &[Len], gap: Len, room: Len) -> Vec<usize> {
    let mut starts = vec![0];
    let mut used = Len::ZERO;
    for (at, own) in sizes.iter().copied().enumerate() {
        let start = starts[starts.len() - 1];
        if at > start && used + gap + own > room {
            starts.push(at);
            used = own;
        } else {
            used += own + if at > start { gap } else { Len::ZERO };
        }
    }
    starts
}

/// Returns the least room in which items fit into a number of lines.
fn least_room(sizes: &[Len], gap: Len, lines: usize) -> Len {
    let mut low = sizes.iter().copied().max().unwrap_or_default().0;
    let all: i64 = sizes.iter().map(|own| i64::from((*own + gap).0)).sum();
    let mut high = (all - i64::from(gap.0)).clamp(low.into(), Len::MAX.0.into()) as i32;
    while low < high {
        let middle = low + (high - low) / 2;
        if greedy(sizes, gap, Len(middle)).len() <= lines {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    Len(high)
}

/// Returns where a number of lines start that leave as evenly much room as can
/// be: the sum of the squares of what they leave is the least there is. If
/// several ways are as good, the first lines get the most items.
fn balanced(sizes: &[Len], gap: Len, room: Len, lines: usize) -> Option<Vec<usize>> {
    let count = sizes.len();
    if count.saturating_mul(count).saturating_mul(lines) > MOST_BALANCING {
        return None;
    }
    let mut costs = vec![f64::INFINITY; count + 1];
    costs[count] = 0.0;
    let mut ends = vec![0; lines * (count + 1)];
    for line in (0..lines).rev() {
        let mut own = vec![f64::INFINITY; count + 1];
        for start in 0..count {
            let mut used = Len::ZERO;
            for end in start + 1..=count {
                used += sizes[end - 1] + if end > start + 1 { gap } else { Len::ZERO };
                if used > room && end > start + 1 {
                    break;
                }
                let left = f64::from((room - used).or_zero().0);
                let cost = left * left + costs[end];
                if cost < f64::INFINITY && cost <= own[start] {
                    own[start] = cost;
                    ends[line * (count + 1) + start] = end;
                }
            }
        }
        costs = own;
    }
    if costs[0] == f64::INFINITY {
        return None;
    }
    let mut starts = Vec::with_capacity(lines);
    let mut at = 0;
    for line in 0..lines {
        starts.push(at);
        at = ends[line * (count + 1) + at];
    }
    Some(starts)
}

/// Splits items into lines that fit into some room.
fn split(way: &Way, items: &[Item], room: Len) -> Vec<Row> {
    let row = |items: std::ops::Range<usize>| Row {
        items,
        cross: Len::ZERO,
        baselines: [Len::ZERO; 2],
        start: Len::ZERO,
    };
    if !way.wraps || items.is_empty() {
        return vec![row(0..items.len())];
    }
    let sizes = extents(way, items);
    let starts = match way.balance {
        Some(least) => {
            let least = least.min(items.len());
            let room = if room == Len::MAX {
                least_room(&sizes, way.gap, least)
            } else {
                room
            };
            let starts = greedy(&sizes, way.gap, room);
            let lines = starts.len().max(least);
            balanced(&sizes, way.gap, room, lines).unwrap_or(starts)
        }
        None => greedy(&sizes, way.gap, room),
    };
    let ends = starts.iter().skip(1).copied().chain([items.len()]);
    starts
        .iter()
        .zip(ends)
        .map(|(start, end)| row(*start..end))
        .collect()
}
