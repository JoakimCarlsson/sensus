//! Content that runs through columns, and cutting it where they end.

use crate::block::{Strip, Strut};
use crate::engine::{Builder, Engine, Pages, Range, Space, length};
use crate::flex::gap;
use crate::fragment::{Child, Extra, Fragment, Shape};
use crate::gaps::{Container, Gaps, between_columns, has_rules};
use crate::geometry::{Axes, Bounds, Len, Logical, Offset};
use crate::tree::{BoxId, Kind, Tree, flag};
use css::value::Value;
use css::{Property, Word};
use std::rc::Rc;

/// The most columns content that overflows is cut into.
const MOST_COLUMNS: usize = 1000;

/// How often a height for columns is looked for.
const TRIES: usize = 12;

/// Returns the part of a fragment between two places across lines, with where
/// it starts. `is_whole` things are never cut, and are in the part where they
/// start; so is a box whose size does not depend on what is in it.
fn slice(
    tree: &Tree,
    child: &Rc<Fragment>,
    at: Len,
    from: Len,
    to: Len,
    axes: Axes,
) -> Option<(Len, Rc<Fragment>)> {
    let size = child.logical(axes);
    let end = at + size.block;
    let starts_here = at >= from && at < to;
    let is_whole = !matches!(child.shape, Shape::Block)
        || tree[child.id].is(flag::SIZED_BLOCK)
        || child.children.is_empty() && child.padding_box().is_empty();
    if starts_here && end <= to && !reaches(child, at, to, axes) {
        return Some((at, child.clone()));
    }
    if is_whole {
        return starts_here.then(|| (at, child.clone()));
    }
    if !starts_here && (end <= from && !reaches(child, at, from, axes) || at >= to) {
        return None;
    }
    let (start, stop) = (at.max(from), end.min(to).max(at.max(from)));
    let mut made = Fragment::clone(child);
    made.children = Vec::new();
    made.outs = Vec::new();
    made.size = axes.physical(Logical::new(size.inline, stop - start));
    let mut border = axes.edges(&child.border);
    let mut padding = axes.edges(&child.padding);
    let is_cloned = tree[child.id].style.word(Property::BOX_DECORATION_BREAK) == Word::CLONE;
    let (mut inner_from, mut inner_to) = (from, to);
    if at < from {
        if is_cloned && end > from {
            inner_from += border.start + padding.start;
        } else {
            (border.start, padding.start) = Default::default();
        }
        made.baseline = None;
    }
    if end > to {
        if is_cloned {
            inner_to -= border.end + padding.end;
        } else {
            (border.end, padding.end) = Default::default();
        }
        made.last_baseline = None;
    }
    made.border = axes.from_edges(&border);
    made.padding = axes.from_edges(&padding);
    if let Some(Extra::Gaps(gaps) | Extra::Grid(_, Some(gaps))) = made.extra.as_deref_mut() {
        gaps.cut(
            start - at,
            (at < from).then(|| inner_from - at),
            (end > to).then(|| inner_to - at),
        );
    }
    for own in &child.children {
        let place = axes.logical(own.at, own.fragment.size, child.size);
        let Some((start_of, part)) = slice(
            tree,
            &own.fragment,
            at + place.block,
            inner_from,
            inner_to,
            axes,
        ) else {
            continue;
        };
        let place = Logical::new(place.inline, start_of - start);
        made.children.push(Child {
            at: axes.offset(place, part.size, made.size),
            moved: own.moved,
            fragment: part,
            is_hidden: own.is_hidden,
        });
    }
    for out in &child.outs {
        let place = axes.logical(out.at, Default::default(), child.size);
        let down = at + place.block;
        if down >= from && down < to {
            let mut out = out.clone();
            let place = Logical::new(place.inline, down - start);
            out.at = axes.offset(place, Default::default(), made.size);
            made.outs.push(out);
        }
    }
    let mut spill = Bounds::new(Offset::default(), made.size);
    for own in made.children.iter().filter(|own| !own.is_hidden) {
        spill = spill.joined(&own.fragment.spill.moved(own.place()));
    }
    made.spill = spill;
    Some((start, Rc::new(made)))
}

/// Reports whether something in a fragment starts or ends after a place, even
/// outside of the fragment.
fn reaches(fragment: &Fragment, at: Len, limit: Len, axes: Axes) -> bool {
    if !matches!(fragment.shape, Shape::Block) {
        return false;
    }
    fragment.children.iter().any(|child| {
        let place = axes.logical(child.at, child.fragment.size, fragment.size);
        let at = at + place.block;
        at >= limit
            || at + child.fragment.logical(axes).block > limit
            || reaches(&child.fragment, at, limit, axes)
    })
}

/// Returns how far down a fragment at a place and what is in it can be seen.
/// `hides` says whether what sticks out of a fragment is cut off.
fn extent(fragment: &Fragment, at: Len, axes: Axes, hides: &dyn Fn(&Fragment) -> bool) -> Len {
    let size = fragment.logical(axes).block;
    let end = if size > Len::ZERO {
        at + size
    } else {
        Len::ZERO
    };
    if !matches!(fragment.shape, Shape::Block) || hides(fragment) {
        return end;
    }
    let shown = fragment.children.iter().filter(|child| !child.is_hidden);
    shown.fold(end, |end, child| {
        let place = axes.logical(child.at, child.fragment.size, fragment.size);
        end.max(extent(&child.fragment, at + place.block, axes, hides))
    })
}

/// Returns how far down what is in a strip can be seen.
fn reached(strip: &Strip, axes: Axes, hides: &dyn Fn(&Fragment) -> bool) -> Len {
    let ends = strip.children.iter();
    let ends = ends.map(|(at, fragment, _)| extent(fragment, at.block, axes, hides));
    ends.fold(Len::ZERO, Len::max)
}

/// Where one column is in a strip and in the box it is part of.
struct Spot {
    /// Which column of its row it is.
    number: usize,
    /// How far down its row is.
    down: Len,
    /// Where it starts in the strip.
    from: Len,
    /// Where it ends there.
    to: Len,
}

/// Returns the columns of a height a strip is cut into, side by side.
fn one_row(strip: &Strip, height: Len, axes: Axes, hides: &dyn Fn(&Fragment) -> bool) -> Vec<Spot> {
    let reached = reached(strip, axes, hides);
    let count = strip
        .columns(height)
        .max(Strip::count(reached, height).min(MOST_COLUMNS));
    (0..count)
        .map(|number| {
            let from = Len(height.0.saturating_mul(number as i32));
            Spot {
                number,
                down: Len::ZERO,
                from,
                to: from + height,
            }
        })
        .collect()
}

/// Returns the columns of a box that is itself cut into columns or pages: a row
/// of them in each. Also returns how high the rows are together. `count` is how
/// many are in a row, and `room` the most the rows may take.
fn rows(strip: &Strip, pages: Pages, room: Len, count: usize) -> (Vec<Spot>, Len) {
    let mut spots = Vec::new();
    let (mut from, mut down) = (Len::ZERO, Len::ZERO);
    loop {
        let height = pages.height_at(from).max(Len::STEP);
        let rest = (strip.height - from).or_zero();
        let is_last = down + height >= room || rest.0 <= height.0.saturating_mul(count as i32);
        let mut number = 0;
        while number < count || is_last && from < strip.height && spots.len() < MOST_COLUMNS {
            spots.push(Spot {
                number,
                down,
                from,
                to: from + height,
            });
            from += height;
            number += 1;
        }
        down += height;
        if is_last || spots.len() >= MOST_COLUMNS {
            return (spots, down);
        }
    }
}

/// Cuts what was laid out in a strip into columns. Returns what is in each.
fn cut(
    tree: &Tree,
    strip: &Strip,
    spots: &[Spot],
    axes: Axes,
) -> Vec<Vec<(Logical, Rc<Fragment>, bool)>> {
    let mut columns = Vec::new();
    for spot in spots {
        let mut column = Vec::new();
        for (at, fragment, has_line) in &strip.children {
            let part = if spots.len() == 1 {
                Some((at.block, fragment.clone()))
            } else {
                slice(tree, fragment, at.block, spot.from, spot.to, axes)
            };
            if let Some((start, part)) = part {
                column.push((Logical::new(at.inline, start - spot.from), part, *has_line));
            }
        }
        columns.push(column);
    }
    columns
}

/// How many columns there are and how wide they are.
struct Plan {
    /// The height of the box they are in, if it is known.
    height: Option<Len>,
    /// How many fit.
    count: usize,
    /// The width of each.
    width: Len,
    /// The space between two.
    gap: Len,
}

impl Engine<'_> {
    /// Returns the space between columns.
    fn column_gap(&self, id: BoxId, width: Option<Len>) -> Len {
        let style = self.style(id);
        match style.get(Property::COLUMN_GAP) {
            Value::Word(_) => Len::px(style.font_size()),
            value => gap(value, width),
        }
    }

    /// Works out how many columns fit into a width.
    fn plan(&self, id: BoxId, width: Len) -> Plan {
        let style = self.style(id);
        let gap = self.column_gap(id, Some(width));
        let count = style.get(Property::COLUMN_COUNT).number();
        let count = count.map(|count| (count as i32).max(1));
        let wanted = length(style.get(Property::COLUMN_WIDTH), None);
        let fit = |own: Len| {
            let own = own.max(Len::STEP);
            ((width + gap).0 / (own + gap).0.max(1)).max(1)
        };
        let count = match (count, wanted) {
            (Some(count), Some(own)) => count.min(fit(own)),
            (Some(count), None) => count,
            (None, Some(own)) => fit(own),
            (None, None) => 1,
        };
        let gaps = Len(gap.0.saturating_mul(count - 1));
        Plan {
            height: None,
            count: count as usize,
            width: Len((width - gaps).or_zero().0 / count),
            gap,
        }
    }

    /// Returns the sizes a box with columns asks for.
    pub fn columns_range(&self, id: BoxId) -> Range {
        self.columns_around(id, self.flow_range(id))
    }

    /// Returns the sizes a box with columns asks for if what is in one of them
    /// asks for `own`.
    pub fn columns_around(&self, id: BoxId, own: Range) -> Range {
        let style = self.style(id);
        let gap = self.column_gap(id, None);
        let count = style.get(Property::COLUMN_COUNT).number();
        let count = count.map_or(1, |count| (count as i32).max(1));
        let wanted = length(style.get(Property::COLUMN_WIDTH), None);
        let gaps = Len(gap.0.saturating_mul(count - 1));
        let times = |size: Len| Len(size.0.saturating_mul(count).min(Len::MAX.0));
        match wanted {
            Some(wanted) => {
                let widest = own.max.max(wanted);
                Range {
                    min: own.min.min(wanted).max(own.min.min(wanted)),
                    max: (times(widest) + gaps).max(wanted),
                }
            }
            None => Range {
                min: times(own.min) + gaps,
                max: times(own.max) + gaps,
            },
        }
    }

    /// Finds the smallest height at which content fits into some columns.
    fn balance(&self, id: BoxId, part: Option<&[BoxId]>, plan: &Plan, most: Len) -> (Len, Strip) {
        let axes = self.axes(id);
        let hides = |fragment: &Fragment| self.hides_spill(fragment);
        let lay = |height: Option<Len>| {
            let mut strip =
                self.fill_strip(id, part, (plan.width, plan.height), height.map(Pages::even));
            strip.height = strip.height.max(reached(&strip, axes, &hides));
            strip
        };
        let whole = lay(None);
        let count = plan.count as i32;
        if count == 1 && whole.height <= most && !whole.has_breaks {
            return (whole.height.max(Len::STEP), whole);
        }
        let mut low = Len((whole.height.0 + count - 1) / count).max(whole.tallest);
        let mut high = whole.height.max(low).max(Len::STEP);
        low = low.max(Len::STEP);
        let fits = |height: Len| {
            let strip = lay(Some(height));
            (strip.columns(height) <= plan.count).then_some(strip)
        };
        if low >= most {
            return (most, lay(Some(most)));
        }
        if let Some(strip) = fits(low) {
            return (low, strip);
        }
        let mut best = None;
        for _ in 0..TRIES {
            if high - low <= Len(16) {
                break;
            }
            let middle = Len(low.0 + (high.0 - low.0) / 2);
            match fits(middle) {
                Some(strip) => {
                    best = Some((middle, strip));
                    high = middle;
                }
                None => low = middle,
            }
        }
        let (mut height, mut strip) = best.unwrap_or_else(|| (high, lay(Some(high))));
        let even = Len(height.0 & !63);
        if even > low
            && even < height
            && let Some(made) = fits(even)
        {
            (height, strip) = (even, made);
        }
        if height > most {
            return (most, lay(Some(most)));
        }
        (height, strip)
    }

    /// Lays out content in the columns of a box that is itself cut into columns
    /// or pages: a row of them in each. The first row has the height that is left
    /// of the first of those, and the others have that of a whole one. Also
    /// returns where each column is, and how high the rows are together. `room`
    /// is the most the rows may take, and `is_filled` says whether columns are
    /// filled one after the other rather than evened out.
    fn fill_rows(
        &self,
        (id, part): (BoxId, Option<&[BoxId]>),
        plan: &Plan,
        (first, full): (Len, Len),
        room: Len,
        is_filled: bool,
    ) -> (Strip, Vec<Spot>, Len) {
        let axes = self.axes(id);
        let hides = |fragment: &Fragment| self.hides_spill(fragment);
        let lay = |pages: Pages| {
            let mut strip = self.fill_strip(id, part, (plan.width, plan.height), Some(pages));
            strip.height = strip.height.max(reached(&strip, axes, &hides));
            strip
        };
        let row = |height: Len| Len(height.0.saturating_mul(plan.count as i32).min(Len::MAX.0));
        let mut pages = Pages {
            first: (first, row(first)),
            ..Pages::even(full)
        };
        let after_first = (room - first).or_zero();
        let left = Len(after_first.0 % full.0);
        if room < Len::MAX && left > Len::ZERO {
            let before = i64::from(row(full).0) * i64::from(after_first.0 / full.0);
            let start = i64::from(row(first).0) + before;
            pages.last = (Len(start.min(i64::from(Len::MAX.0)) as i32), left);
        }
        let mut strip = lay(pages);
        let (tail, height) = pages.last;
        if !is_filled && (strip.height <= tail || strip.height - tail <= row(height)) {
            let over = strip.height - pages.first.1;
            let start = if strip.height > tail {
                tail
            } else if over > Len::ZERO {
                pages.first.1 + Len((over.0 - 1) / row(full).0 * row(full).0)
            } else {
                Len::ZERO
            };
            let high = pages.height_at(start);
            let count = plan.count as i32;
            let even = Len(((strip.height - start).0 + count - 1) / count);
            let mut low = even.max(strip.tallest.min(high)).max(Len::STEP);
            let mut best = high;
            let mut middle = low;
            for _ in 0..2 * TRIES {
                if middle >= best {
                    break;
                }
                let tried = Pages {
                    last: (start, middle),
                    ..pages
                };
                let made = lay(tried);
                if made.height <= start + row(middle) {
                    (strip, best) = (made, middle);
                } else {
                    low = middle;
                }
                middle = Len(low.0 + (best.0 - low.0) / 2);
                if best - low <= Len::STEP {
                    break;
                }
            }
            pages.last = (start, best);
        }
        let (spots, used) = rows(&strip, pages, room, plan.count);
        (strip, spots, used)
    }

    /// Lays out a box with columns.
    pub fn layout_columns(&self, id: BoxId, space: &Space) -> Fragment {
        let axes = self.axes(id);
        let frame = self.frame(id, space.base);
        let inline = self.inline_size(id, space, &frame);
        let width = (inline - frame.inline()).or_zero();
        let mut plan = self.plan(id, width);
        let known = self.known_block(id, space, &frame);
        let inner = known.map(|known| (known - frame.block()).or_zero());
        let mut outer = *space;
        if matches!(self.tree[self.tree[id].parent].kind, Kind::Flex) {
            outer.fixed.block = None;
        }
        plan.height = self.inner_height(id, &outer, &frame);
        let limit = inner.or_else(|| {
            let (_, max) = self.block_limits(id, space, &frame, Len::MAX);
            max.map(|max| (max - frame.block()).or_zero())
        });
        let fills = self.style(id).word(Property::COLUMN_FILL) == Word::AUTO && inner.is_some();
        let discards = self.style(id).word(Property::CONTINUE) == Word::DISCARD;
        let most_columns = plan.count as usize;
        let own = &self.tree[id];
        let mut builder = Builder::new(id, axes, frame);
        builder.is_definite = inner.is_some();
        let mut parts: Vec<(Len, Len, usize)> = Vec::new();
        let mut at = Len::ZERO;
        let mut strut = Strut::default();
        let trims = self.trims(id);
        let spans = |child: &BoxId| self.tree[*child].is(flag::SPANS);
        let mut rest: &[BoxId] = &own.children;
        let is_mixed = !own.is(flag::LINES) && rest.iter().any(spans);
        loop {
            let end = rest.iter().position(spans).unwrap_or(rest.len());
            let end = if is_mixed { end } else { rest.len() };
            let is_last = end == rest.len();
            let mut is_ended = false;
            if end > 0 || own.is(flag::LINES) {
                at += std::mem::take(&mut strut).sum();
                let part = (!own.is(flag::LINES)).then_some(&rest[..end]);
                let room = limit.map_or(Len::MAX, |limit| (limit - at).max(Len::STEP));
                let (height, strip) = if fills && is_last {
                    let pages = Some(Pages::even(room));
                    (
                        room,
                        self.fill_strip(id, part, (plan.width, plan.height), pages),
                    )
                } else {
                    self.balance(id, part, &plan, room)
                };
                let split = space.pages.and_then(|pages| {
                    let down = frame.start() + at;
                    let first = pages.height_at(down) - pages.into(down);
                    let first = first.max(Len::STEP);
                    (height > first).then_some((first, pages.height.max(Len::STEP)))
                });
                let (mut strip, mut spots, mut used) = match split {
                    Some(heights) => {
                        self.fill_rows((id, part), &plan, heights, room, fills && is_last)
                    }
                    None => {
                        let hides = |fragment: &Fragment| self.hides_spill(fragment);
                        let spots = one_row(&strip, height, axes, &hides);
                        let used = if fills && is_last {
                            room
                        } else {
                            height.min(strip.height)
                        };
                        (strip, spots, used)
                    }
                };
                let mut columns = cut(&self.tree, &strip, &spots, axes);
                let is_over =
                    |(spot, own): (&Spot, &Vec<_>)| spot.number >= most_columns && !own.is_empty();
                is_ended = discards && split.is_none() && spots.iter().zip(&columns).any(is_over);
                if is_ended {
                    let limit = Len(height.0.saturating_mul(plan.count as i32));
                    let sizes = (plan.width, plan.height);
                    strip = self.fill_strip_until(id, part, sizes, Pages::even(height), limit);
                    let hides = |fragment: &Fragment| self.hides_spill(fragment);
                    spots = one_row(&strip, height, axes, &hides);
                    columns = cut(&self.tree, &strip, &spots, axes);
                    spots.retain(|spot| spot.number < most_columns);
                    columns.truncate(spots.len());
                    strip.outs.retain(|(place, _, _)| place.block < limit);
                    if !fills {
                        let ends = columns.iter().flatten();
                        let ends = ends.map(|(at, own, _)| at.block + own.logical(axes).block);
                        used = ends.max().unwrap_or_default().min(height);
                    }
                }
                let filled = spots
                    .iter()
                    .zip(&columns)
                    .filter(|(_, own)| !own.is_empty());
                let count = filled.map(|(spot, _)| spot.number + 1).max().unwrap_or(0);
                let left = |number: usize| {
                    let step = Len((plan.width + plan.gap).0.saturating_mul(number as i32));
                    let left = if axes.is_reversed {
                        width - plan.width - step
                    } else {
                        step
                    };
                    left + frame.left()
                };
                let before = (builder.baseline.take(), builder.last_baseline.take());
                let (mut highest, mut lowest) = (None::<Len>, None::<Len>);
                for (spot, column) in spots.iter().zip(columns) {
                    for (place, fragment, has_line) in column {
                        let place = Logical::new(
                            place.inline + left(spot.number),
                            place.block + spot.down + at + frame.start(),
                        );
                        if has_line {
                            builder.add_with_baseline(place, fragment);
                        } else {
                            builder.add(place, fragment);
                        }
                    }
                    if let Some(own) = builder.baseline.take() {
                        highest = Some(highest.map_or(own, |line| line.min(own)));
                    }
                    lowest = lowest.max(builder.last_baseline.take());
                }
                builder.baseline = before.0.or(highest);
                builder.last_baseline = lowest.or(before.1);
                for (place, child, edges) in strip.outs {
                    let spot = spots.iter().find(|spot| place.block < spot.to);
                    let Some(spot) = spot.or(spots.last()) else {
                        continue;
                    };
                    let down = place.block - spot.from + spot.down;
                    let place =
                        Logical::new(place.inline + left(spot.number), down + at + frame.start());
                    builder.add_out(child, place, edges);
                }
                parts.push((at, used, count));
                at += used;
            }
            if is_last || is_ended {
                break;
            }
            let spanner = rest[end];
            let content = Logical::new(Some(width), inner);
            let mut own_space = self.space_in(spanner, axes, content);
            own_space.pages = None;
            let margins = self.plain_margins(spanner, axes, own_space.base);
            let fragment = self.layout(spanner, &own_space);
            let size = fragment.logical(axes);
            let left = if axes.is_reversed {
                width - size.inline - margins.right
            } else {
                margins.left
            };
            let is_start = rest.len() == own.children.len() && end == 0;
            if !(trims.0 && is_start) {
                strut.add(margins.start);
            }
            at += strut.sum();
            let place = Logical::new(frame.left() + left, frame.start() + at);
            builder.add_with_baseline(place, fragment);
            at += size.block;
            strut = Strut::default();
            let is_end = rest.len() == end + 1;
            if !(trims.1 && is_end) {
                strut.add(margins.end);
            }
            rest = &rest[end + 1..];
        }
        at += strut.sum();
        let block = self.block_size(id, space, &frame, inline, at + frame.block());
        let most = parts
            .iter()
            .map(|part| part.2)
            .fold(plan.count as usize, usize::max);
        let step = plan.width + plan.gap;
        builder.extra = Some(Box::new(Extra::Columns(most as u32, step)));
        if most > 1 && has_rules(self.style(id)) {
            let columns: Vec<(Len, Len)> = (0..most)
                .map(|number| {
                    let step = (plan.width + plan.gap).0.saturating_mul(number as i32);
                    (Len(step), plan.width)
                })
                .collect();
            builder.extra = Some(Box::new(Extra::Gaps(Gaps {
                container: Container::Columns,
                origin: Logical::new(frame.left(), frame.start()),
                width,
                columns: between_columns(&columns, &parts),
                rows: Vec::new(),
                seen: Gaps::WHOLE,
            })));
        }
        self.finish(builder, Logical::new(inline, block), space)
    }
}
