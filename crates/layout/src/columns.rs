//! Content that runs through columns, and cutting it where they end.

use crate::block::Strip;
use crate::engine::{Builder, Engine, Range, Space, length};
use crate::flex::gap;
use crate::fragment::{Child, Extra, Fragment, Rules, Shape};
use crate::geometry::{Axes, Bounds, Len, Logical, Offset};
use crate::tree::{BoxId, flag};
use css::value::Value;
use css::{Property, Word};
use std::rc::Rc;

/// How often a height for columns is looked for.
const TRIES: usize = 12;

/// Returns the part of a fragment between two places across lines, with where
/// it starts. `is_whole` things are never cut, and are in the part where they
/// start.
fn slice(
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
    if at < from {
        (border.start, padding.start) = Default::default();
        made.baseline = None;
    }
    if end > to {
        (border.end, padding.end) = Default::default();
        made.last_baseline = None;
    }
    made.border = axes.from_edges(&border);
    made.padding = axes.from_edges(&padding);
    for own in &child.children {
        let place = axes.logical(own.at, own.fragment.size, child.size);
        let Some((start_of, part)) = slice(&own.fragment, at + place.block, from, to, axes) else {
            continue;
        };
        let place = Logical::new(place.inline, start_of - start);
        made.children.push(Child {
            at: axes.offset(place, part.size, made.size),
            moved: own.moved,
            fragment: part,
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
    for own in &made.children {
        spill = spill.joined(&own.fragment.spill.moved(own.place()));
    }
    made.spill = spill;
    Some((start, Rc::new(made)))
}

/// Reports whether something in a fragment starts after a place.
fn reaches(fragment: &Fragment, at: Len, limit: Len, axes: Axes) -> bool {
    if !matches!(fragment.shape, Shape::Block) {
        return false;
    }
    fragment.children.iter().any(|child| {
        let place = axes.logical(child.at, child.fragment.size, fragment.size);
        let at = at + place.block;
        at >= limit || reaches(&child.fragment, at, limit, axes)
    })
}

/// Cuts what was laid out in a strip into columns of a height. Returns what is
/// in each.
pub fn cut(strip: &Strip, height: Len, axes: Axes) -> Vec<Vec<(Logical, Rc<Fragment>, bool)>> {
    let mut columns = Vec::new();
    let count = strip.columns(height);
    for number in 0..count {
        let from = Len(height.0.saturating_mul(number as i32));
        let to = from + height;
        let mut column = Vec::new();
        for (at, fragment, has_line) in &strip.children {
            let part = if count == 1 {
                Some((at.block, fragment.clone()))
            } else {
                slice(fragment, at.block, from, to, axes)
            };
            if let Some((start, part)) = part {
                column.push((Logical::new(at.inline, start - from), part, *has_line));
            }
        }
        columns.push(column);
    }
    columns
}

/// How many columns there are and how wide they are.
struct Plan {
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
            count: count as usize,
            width: Len((width - gaps).or_zero().0 / count),
            gap,
        }
    }

    /// Returns the sizes a box with columns asks for.
    pub fn columns_range(&self, id: BoxId) -> Range {
        let style = self.style(id);
        let own = self.flow_range(id);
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
        let lay = |height: Option<Len>| self.fill_strip(id, part, plan.width, height);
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
        let (height, strip) = best.unwrap_or_else(|| (high, lay(Some(high))));
        if height > most {
            return (most, lay(Some(most)));
        }
        (height, strip)
    }

    /// Lays out a box with columns.
    pub fn layout_columns(&self, id: BoxId, space: &Space) -> Fragment {
        let axes = self.axes(id);
        let frame = self.frame(id, space.base);
        let inline = self.inline_size(id, space, &frame);
        let width = (inline - frame.inline()).or_zero();
        let plan = self.plan(id, width);
        let known = self.known_block(id, space, &frame);
        let inner = known.map(|known| (known - frame.block()).or_zero());
        let limit = inner.or_else(|| {
            let (_, max) = self.block_limits(id, space, &frame, Len::MAX);
            max.map(|max| (max - frame.block()).or_zero())
        });
        let fills = self.style(id).word(Property::COLUMN_FILL) == Word::AUTO && inner.is_some();
        let own = &self.tree[id];
        let mut builder = Builder::new(id, axes, frame);
        builder.is_definite = inner.is_some();
        let mut rules = Rules::default();
        let mut at = Len::ZERO;
        let spans = |child: &BoxId| self.tree[*child].is(flag::SPANS);
        let mut rest: &[BoxId] = &own.children;
        let is_mixed = !own.is(flag::LINES) && rest.iter().any(spans);
        loop {
            let end = rest.iter().position(spans).unwrap_or(rest.len());
            let end = if is_mixed { end } else { rest.len() };
            let is_last = end == rest.len();
            if end > 0 || own.is(flag::LINES) {
                let part = (!own.is(flag::LINES)).then_some(&rest[..end]);
                let room = limit.map_or(Len::MAX, |limit| (limit - at).max(Len::STEP));
                let (height, strip) = if fills && is_last {
                    (room, self.fill_strip(id, part, plan.width, Some(room)))
                } else {
                    self.balance(id, part, &plan, room)
                };
                let columns = cut(&strip, height, axes);
                let count = columns.len();
                let left = |number: usize| {
                    let step = Len((plan.width + plan.gap).0.saturating_mul(number as i32));
                    let left = if axes.is_reversed {
                        width - plan.width - step
                    } else {
                        step
                    };
                    left + frame.left()
                };
                for (number, column) in columns.into_iter().enumerate() {
                    if rules.across.len() <= number {
                        rules.across.push((left(number), plan.width));
                    }
                    for (place, fragment, has_line) in column {
                        let place = Logical::new(
                            place.inline + left(number),
                            place.block + at + frame.start(),
                        );
                        if has_line {
                            builder.add_with_baseline(place, fragment);
                        } else {
                            builder.add(place, fragment);
                        }
                    }
                }
                for (place, child, edges) in strip.outs {
                    let number = (place.block.0 / height.0.max(1)).max(0) as usize;
                    let number = number.min(count.max(1) - 1);
                    let down = place.block - Len(height.0.saturating_mul(number as i32));
                    let place =
                        Logical::new(place.inline + left(number), down + at + frame.start());
                    builder.add_out(child, place, edges);
                }
                let used = if fills && is_last {
                    room
                } else {
                    height.min(strip.height)
                };
                rules.down.push((at + frame.start(), used));
                at += used;
            }
            if is_last {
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
            at += margins.start;
            let place = Logical::new(frame.left() + left, frame.start() + at);
            builder.add_with_baseline(place, fragment);
            at += size.block + margins.end;
            rest = &rest[end + 1..];
        }
        let block = self.block_size(id, space, &frame, inline, at + frame.block());
        if rules.across.len() > 1 {
            builder.extra = Some(Box::new(Extra::Columns(rules)));
        }
        self.finish(builder, Logical::new(inline, block), space)
    }
}
