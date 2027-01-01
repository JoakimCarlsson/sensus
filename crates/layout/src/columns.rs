//! Content that runs through columns, and cutting it where they end.

use crate::block::{Room as BlockRoom, Strip, Strut};
use crate::engine::{Builder, Engine, Frame, Pages, Range, Space, length};
use crate::flex::gap;
use crate::fragment::{Child, Edge, Extra, Fragment, Shape};
use crate::gaps::{Container, Gaps, Row, RowGap, between_columns, between_rows, has_rules};
use crate::geometry::{Axes, Edges, Len, Logical, Offset, Size};
use crate::paging::Run;
use crate::slice::{Around, Window, seen};
use crate::tree::{BoxId, Kind, flag};
use css::value::Value;
use css::{Property, Word};
use std::rc::Rc;

/// The most columns content that overflows is cut into.
const MOST_COLUMNS: usize = 20_000;

/// The most rows of columns a box has.
const MOST_ROWS: usize = 1000;

/// How often a height for columns is looked for.
const TRIES: usize = 20;

/// How far apart the parts of a strip are that a spanning box parts.
const SEAM: Len = Len(4);

/// Where one column is in a strip and in the box it is part of.
struct Spot {
    /// Which column of its row it is.
    number: usize,
    /// How far down its row is.
    down: Len,
    /// Where it starts in the strip.
    start: Len,
    /// What of the strip it shows.
    window: Window,
}

/// What a column of a strip shows, with where each is in the column and whether
/// its base lines count.
type Column = Vec<(Logical, Rc<Fragment>, bool)>;

/// Some rows of columns with content that runs through them.
struct Filled {
    /// The content as one strip.
    strip: Strip,
    /// The columns.
    spots: Vec<Spot>,
    /// The boxes that span all columns, with where they are.
    spanners: Vec<(Logical, Rc<Fragment>)>,
    /// Its rows.
    rows: Vec<Row>,
    /// Where all of it ends.
    end: Len,
    /// The margins after it.
    strut: Strut,
    /// Whether something in the first row is cut that asks not to be, or does not
    /// fit there.
    is_bad: bool,
}

/// How rows of columns are filled.
struct Way<'a> {
    /// The box with the columns.
    id: BoxId,
    /// Which of its children are in them, if it has no lines.
    part: Option<&'a [BoxId]>,
    /// The columns.
    plan: Plan,
    /// The height of the content box, if it is known.
    inner: Option<Len>,
    /// The same, if percentages may be of it.
    percent: Option<Len>,
    /// The most the content may take.
    limit: Option<Len>,
    /// Whether columns are filled one after the other rather than evened out.
    fills: bool,
    /// Whether no box that spans all columns follows.
    is_last: bool,
    /// Where columns or pages around the box end, from its content box on.
    pages: Option<Pages>,
    /// How high columns are, if that is set and there is one row of them.
    height: Option<Len>,
    /// The rows, if there is a new one after each that is full.
    wrap: Option<Wrap>,
}

/// Rows of columns that follow one another.
struct Wrap {
    /// How high each is, if that is known.
    height: Option<Len>,
    /// The space between two.
    gap: Len,
    /// Where the current one starts.
    from: Len,
    /// Where it ends, or where the column or page around it does.
    end: Len,
    /// How much of it goes on in the next column or page around it.
    rest: Len,
    /// Whether nothing is in it yet.
    is_fresh: bool,
    /// How many gaps between rows there are before it.
    count: usize,
    /// The gap before what comes next, if there is one.
    before: Option<RowGap>,
}

impl Wrap {
    /// Starts a row at a place, or further down if it does not fit into what is
    /// left of the column or page around it.
    fn start(&mut self, at: Len, pages: Option<&Pages>) {
        let height = self.height.unwrap_or(Len::MAX);
        self.from = at;
        self.is_fresh = true;
        let mut own = height;
        if let Some(pages) = pages {
            let moves = self.height.is_some() && at > Len::ZERO;
            if moves && height > pages.left(at) && pages.depth(at) > pages.before {
                self.from += pages.skip(at, Len::ZERO, true);
            }
            own = own.min(pages.left(self.from));
        }
        self.rest = if self.height.is_some() {
            height - own
        } else {
            Len::ZERO
        };
        self.end = Len(self.from.0.saturating_add(own.0));
    }

    /// Goes on to the next row, or to the rest of this one in the next column or
    /// page.
    fn go_on(&mut self, pages: Option<&Pages>) {
        let end = self.end;
        if self.rest > Len::ZERO {
            let left = pages.map_or(self.rest, |pages| pages.left(end));
            let own = self.rest.min(left).max(Len::STEP);
            self.from = end;
            self.end = end + own;
            self.rest = (self.rest - own).or_zero();
            self.is_fresh = true;
            self.before = None;
            return;
        }
        let mut next = end + self.gap;
        if let Some(pages) = pages
            && end > Len::ZERO
        {
            let last = end - Len::STEP;
            next = next.min(last + pages.left(last)).max(end);
        }
        self.start(next, pages);
        self.before = Some(RowGap {
            number: self.count,
            from: end,
            to: end + self.gap,
            is_shown: self.from == end + self.gap,
        });
        self.count += 1;
    }

    /// Returns the place at or after another one where something can be, which is
    /// not in the space between two rows.
    fn enter(&mut self, at: Len, pages: Option<&Pages>) -> Len {
        let mut at = at.max(self.from);
        while at >= self.end && !(self.is_fresh && at == self.from) {
            self.go_on(pages);
            at = at.max(self.from);
            if self.gap <= Len::ZERO && self.end <= self.from {
                break;
            }
        }
        at
    }
}

/// The room for a row of columns.
struct Room {
    /// The highest its columns may be.
    height: Len,
    /// How much something that is not cut may take there.
    reach: Len,
    /// How high those of the next row may be, if there can be one.
    next: Option<Len>,
    /// Whether a new row follows after so many columns.
    wraps: bool,
}

/// How many columns there are and how wide they are.
struct Plan {
    /// How many fit.
    count: usize,
    /// The width of each.
    width: Len,
    /// The space between two.
    gap: Len,
    /// The width of all of them.
    all: Len,
}

impl Plan {
    /// Returns how far a column is from the first one.
    fn step(&self, number: usize) -> Len {
        let count = self.count.max(1) as i64;
        let least = i64::from(self.gap.0) * count;
        let all = (i64::from(self.all.0) + i64::from(self.gap.0)).max(least);
        let step = all * number as i64 / count;
        Len(step.min(i64::from(Len::MAX.0)) as i32)
    }

    /// Returns where the left side of a column is in the content box.
    fn left(&self, number: usize, axes: Axes) -> Len {
        if axes.is_reversed {
            self.all - self.width - self.step(number)
        } else {
            self.step(number)
        }
    }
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
            let own = own.max(Len::px(1.0));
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
            all: width,
        }
    }

    /// Returns how high columns are if that is set.
    fn column_height(&self, id: BoxId) -> Option<Len> {
        length(self.style(id).get(Property::COLUMN_HEIGHT), None).map(Len::or_zero)
    }

    /// Returns the rows of columns of a box whose content box has a height that is
    /// at most `limit`, if there can be several of them.
    fn wrap(&self, id: BoxId, limit: Option<Len>, pages: Option<&Pages>) -> Option<Wrap> {
        let style = self.style(id);
        let height = self.column_height(id);
        let wraps = match style.word(Property::COLUMN_WRAP) {
            Word::WRAP => true,
            Word::NOWRAP => false,
            _ => height.is_some(),
        };
        let gap = match style.get(Property::ROW_GAP) {
            Value::Word(_) => Len::px(style.font_size()),
            value => gap(value, limit),
        };
        wraps.then(|| {
            let mut wrap = Wrap {
                height: height.or(limit),
                gap,
                from: Len::ZERO,
                end: Len::ZERO,
                rest: Len::ZERO,
                is_fresh: true,
                count: 0,
                before: None,
            };
            wrap.start(Len::ZERO, pages);
            wrap
        })
    }

    /// Returns the sizes a box with columns asks for.
    pub fn columns_range(&self, id: BoxId) -> Range {
        let own = self.columns_around(id, self.flow_range(id));
        own.joined(self.spanners_range(id, self.axes(id)))
    }

    /// Reports whether a box that asks to span all columns is in some.
    pub fn is_spanner(&self, id: BoxId) -> bool {
        self.tree.columns_of(id).is_some()
    }

    /// Returns the sizes the boxes ask for that span all columns and are in a box,
    /// however deep.
    fn spanners_range(&self, id: BoxId, axes: Axes) -> Range {
        let mut range = Range::default();
        let mut open = vec![id];
        while let Some(id) = open.pop() {
            for child in &self.tree[id].children {
                let own = &self.tree[*child];
                if own.is(flag::SPANS) {
                    range = range.joined(self.outer_range(*child, axes));
                } else if own.is_in_flow() && !own.is(flag::CONTEXT) {
                    open.push(*child);
                }
            }
        }
        range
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
                let widest = match style.get(Property::COLUMN_COUNT).number() {
                    Some(_) => own.max.max(wanted),
                    None => wanted,
                };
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

    /// Lays out the content of some columns in a strip that is cut as `runs`
    /// say. After each spanning box it goes on where `seams` say.
    fn lay(&self, way: &Way, runs: &[Run], seams: &[Len]) -> Strip {
        let pages = (!runs.is_empty()).then(|| Pages::of(runs));
        let room = Logical::new(Some(way.plan.width), way.percent);
        let mut strip = self.fill_strip(way.id, way.part, room, pages, seams);
        if runs.is_empty() || strip.spanners.len() <= seams.len() {
            let axes = self.axes(way.id);
            strip.height = strip
                .height
                .max(self.reached(&strip, axes, runs.is_empty()));
        }
        strip
    }

    /// Returns how far down what is in a strip can be seen. What is not cut only
    /// counts as a whole if `is_open` says that the strip is not cut.
    fn reached(&self, strip: &Strip, axes: Axes, is_open: bool) -> Len {
        let ends = strip.children.iter();
        let ends = ends.map(|(at, own, _)| self.extent(own, at.block, axes, is_open));
        ends.fold(Len::ZERO, Len::max)
    }

    /// Returns how far down a fragment at a place and what is in it can be seen.
    fn extent(&self, fragment: &Fragment, at: Len, axes: Axes, is_open: bool) -> Len {
        let size = fragment.logical(axes).block;
        let is_block = matches!(fragment.shape, Shape::Block);
        let is_whole = !is_open && (!is_block || self.is_monolithic(fragment.id, axes));
        let end = match size > Len::ZERO {
            true if is_whole => return at + Len::STEP,
            true => at + size,
            false => Len::ZERO,
        };
        if !is_block || self.hides_spill(fragment) {
            return end;
        }
        let shown = fragment.children.iter().filter(|child| !child.is_hidden);
        shown.fold(end, |end, child| {
            let place = axes.logical(child.at, child.fragment.size, fragment.size);
            end.max(self.extent(&child.fragment, at + place.block, axes, is_open))
        })
    }

    /// Returns the height of the highest thing that is not cut and starts between
    /// two places of a strip.
    fn tallest_in(&self, strip: &Strip, from: Len, to: Len, axes: Axes) -> Len {
        let own = strip.children.iter();
        let own = own.map(|(at, fragment, _)| self.tallest(fragment, at.block, (from, to), axes));
        own.fold(Len::ZERO, Len::max)
    }

    /// Returns the height of the highest part of a fragment at a place that is not
    /// cut and starts between two others.
    fn tallest(&self, fragment: &Fragment, at: Len, range: (Len, Len), axes: Axes) -> Len {
        let size = fragment.logical(axes).block;
        let is_whole =
            !matches!(fragment.shape, Shape::Block) || self.is_unbroken(fragment.id, axes);
        if is_whole {
            let is_in = at >= range.0 && at <= range.1;
            let is_float = self.tree[fragment.id].is(flag::FLOATS) && is_in;
            let margins = match is_float {
                true => axes.edges(&fragment.margin),
                false => Edges::default(),
            };
            let start = (at - margins.start.or_zero()).max(range.0.min(at));
            let end = at + size + margins.end.or_zero();
            return if is_in { end - start } else { Len::ZERO };
        }
        let children = fragment.children.iter().map(|child| {
            let place = axes.logical(child.at, child.fragment.size, fragment.size);
            self.tallest(&child.fragment, at + place.block, range, axes)
        });
        children.fold(Len::ZERO, Len::max)
    }

    /// Returns how high a row of columns at a place may be.
    fn row_room(&self, way: &Way, at: Len) -> Room {
        if let Some(wrap) = &way.wrap {
            let next = match wrap.rest > Len::ZERO {
                true => wrap.rest,
                false => wrap.height.unwrap_or(Len::MAX.half().half()),
            };
            let page = way.pages.as_ref().map(|pages| pages.height);
            let pixel = Len::px(1.0);
            return Room {
                height: (wrap.end - at).max(pixel),
                reach: Len::ZERO,
                next: Some(next.min(page.unwrap_or(next)).max(pixel)),
                wraps: true,
            };
        }
        let rest = way
            .limit
            .map_or(Len::MAX, |limit| (limit - at).max(Len::STEP));
        let rest = way.height.map_or(rest, |height| height.max(Len::px(1.0)));
        let mut room = Room {
            height: rest,
            reach: Len::ZERO,
            next: None,
            wraps: false,
        };
        if let Some(pages) = &way.pages {
            let left = pages.left(at).max(Len::STEP);
            if left < rest {
                room.height = left;
                room.next = Some(pages.height_at(at + left).max(Len::STEP));
            }
            room.reach = left;
        }
        room
    }

    /// Lays out the next row of columns for content from a place of the strip on.
    /// Returns the strip and how high the row is.
    fn fill_row(
        &self,
        way: &Way,
        (runs, seams): (&[Run], &[Len]),
        from: Len,
        room: &Room,
        (natural, tallest, is_next): (Len, Len, bool),
    ) -> (Strip, Len) {
        let count = way.plan.count as i32;
        let times = |height: Len| Len(height.0.saturating_mul(count).min(Len::MAX.0 - from.0));
        let lay = |height: Len| {
            let mut runs = runs.to_vec();
            runs.push(Run {
                start: from,
                height,
                reach: room.reach.max(height),
                is_next,
            });
            if let Some(next) = room.next {
                runs.push(Run {
                    start: from + times(height),
                    height: next,
                    reach: next,
                    is_next: true,
                });
            }
            self.lay(way, &runs, seams)
        };
        let end_of = |strip: &Strip| strip.end_of(seams.len());
        let is_last = |strip: &Strip| strip.spanners.len() <= seams.len();
        if way.fills {
            let strip = lay(room.height);
            if is_last(&strip) {
                return (strip, room.height);
            }
        }
        if room.wraps {
            let most = room.height.min(natural.max(Len::px(1.0)));
            let strip = lay(most);
            if end_of(&strip) > from + times(most) {
                return self.fill_open_row(way, lay, from, most);
            }
        } else if room.next.is_some() {
            let strip = lay(room.height);
            if end_of(&strip) > from + times(room.height) {
                return (strip, room.height);
            }
        }
        let least = Len((natural.0 + count - 1) / count);
        let least = least.max(tallest).max(Len::STEP);
        let fits = |height: Len| {
            let strip = lay(height);
            let end = end_of(&strip);
            let count = way.plan.count.max(strip.breaks_in(from, end) + 1);
            let columns = Strip::count(end - from, height);
            (columns <= count && !strip.is_bad).then_some(strip)
        };
        let most = if is_next { room.height } else { natural };
        let (mut low, mut high) = (least, most.max(least));
        if low >= room.height {
            return (lay(room.height), room.height);
        }
        if let Some(strip) = fits(low) {
            return (strip, low);
        }
        high = high.min(room.height);
        let mut best = None;
        for _ in 0..TRIES {
            if high - low <= Len(16) {
                break;
            }
            let middle = Len(low.0 + (high.0 - low.0) / 2);
            match fits(middle) {
                Some(strip) => {
                    best = Some((strip, middle));
                    high = middle;
                }
                None => low = middle,
            }
        }
        let (strip, height) = best.unwrap_or_else(|| (lay(high), high));
        let even = Len(height.0 & !63);
        if even > low
            && even < height
            && let Some(made) = fits(even)
        {
            return (made, even);
        }
        (strip, height)
    }

    /// Finds the lowest height, up to `most`, at which as many columns end where
    /// something asks for that as there are in a row. Returns what `lay` makes of
    /// it.
    fn fill_open_row(
        &self,
        way: &Way,
        lay: impl Fn(Len) -> Strip,
        from: Len,
        most: Len,
    ) -> (Strip, Len) {
        let axes = self.axes(way.id);
        let fits = |height: Len| {
            let strip = lay(height);
            let end = from + Len(height.0.saturating_mul(way.plan.count as i32));
            let breaks = strip.breaks_in(from + Len::STEP, end + Len::STEP);
            let is_good = breaks >= way.plan.count
                && self.tallest_in(&strip, from, end - Len::STEP, axes) <= height;
            is_good.then_some(strip)
        };
        let Some(mut best) = fits(most) else {
            return (lay(most), most);
        };
        let (mut low, mut high) = (0, (most.0 + 63) / 64);
        while low + 1 < high {
            let middle = (low + high) / 2;
            match fits(Len(middle * 64)) {
                Some(strip) => {
                    best = strip;
                    high = middle;
                }
                None => low = middle,
            }
        }
        (best, Len(high * 64).min(most))
    }

    /// Lays out content in rows of columns: a new one after each box that spans
    /// all of them, and in each column or page the box is cut into. `at` is where
    /// the first starts in the content box and `strut` the margins before it.
    fn fill_rows(&self, way: &mut Way, at: Len, strut: Strut) -> Filled {
        let axes = self.axes(way.id);
        let whole = self.lay(way, &[], &[]);
        let mut filled = Filled {
            strip: Strip::default(),
            spots: Vec::new(),
            spanners: Vec::new(),
            rows: Vec::new(),
            end: at,
            strut,
            is_bad: false,
        };
        let is_plain = way.plan.count == 1
            && !way.fills
            && whole.spanners.is_empty()
            && whole.breaks.is_empty()
            && whole.height <= self.row_room(way, at + strut.sum()).height;
        let (mut runs, mut seams): (Vec<Run>, Vec<Len>) = (Vec::new(), Vec::new());
        let mut from = Len::ZERO;
        let mut done = Len::ZERO;
        let mut is_next = false;
        for _ in 0..MOST_ROWS {
            let mut top = filled.end + filled.strut.sum();
            let mut before = None;
            if let Some(wrap) = &mut way.wrap {
                top = wrap.enter(top, way.pages.as_ref());
                before = wrap.before.take();
            }
            let number = seams.len();
            let start = number
                .checked_sub(1)
                .map_or(Len::ZERO, |own| whole.end_of(own));
            let natural = (whole.end_of(number) - start - done).or_zero();
            let tallest = if done > Len::ZERO {
                let end = filled.strip.end_of(number);
                self.tallest_in(&filled.strip, from, end, axes)
            } else {
                self.tallest_in(&whole, start, whole.end_of(number), axes)
            };
            let room = self.row_room(way, top);
            let (strip, height) = if is_plain {
                (whole.clone(), whole.height.max(Len::STEP))
            } else {
                self.fill_row(
                    way,
                    (&runs, &seams),
                    from,
                    &room,
                    (natural, tallest, is_next),
                )
            };
            if runs.is_empty() && way.pages.is_some() {
                let first = self.tallest_in(&whole, start, start + Len::STEP, axes);
                filled.is_bad = strip.is_bad || first > room.height;
            }
            let end = strip.end_of(number);
            let spanner = strip.spanners.get(number).copied();
            let all = Len(height.0.saturating_mul(way.plan.count as i32));
            let goes_on = room.next.is_some() && end > from + all;
            let columns = if goes_on {
                way.plan.count
            } else {
                Strip::count(end - from, height).min(MOST_COLUMNS)
            };
            let is_empty = end <= from && spanner.is_some();
            let used = match way.fills && spanner.is_none() && way.inner.is_some() {
                true => height,
                false => height.min((end - from).or_zero()),
            };
            for column in 0..columns {
                let step = |column: usize| Len(height.0.saturating_mul(column as i32));
                let is_first = filled.spots.is_empty();
                let is_final = column + 1 == columns && !goes_on;
                let last = from + step(column + 1);
                filled.spots.push(Spot {
                    number: column,
                    down: top,
                    start: from + step(column),
                    window: Window {
                        from: if is_first {
                            -Len::MAX
                        } else {
                            from + step(column)
                        },
                        to: match (is_final, spanner) {
                            (true, Some(_)) => end.min(last).max(from),
                            _ => last,
                        },
                        is_closed: is_final,
                    },
                });
            }
            if !is_empty {
                filled.end = top + used;
                filled.strut = Strut::default();
                filled.rows.push(Row {
                    start: top,
                    height: used,
                    columns,
                    before,
                });
                if let Some(wrap) = &mut way.wrap {
                    wrap.is_fresh = false;
                    if wrap.height.is_none() {
                        wrap.end = top + used;
                    } else if goes_on {
                        filled.end = wrap.end;
                    } else if spanner.is_none() && way.is_last {
                        filled.end = wrap.end + wrap.rest;
                    }
                }
            } else if let Some(wrap) = &mut way.wrap {
                wrap.before = before;
            }
            runs.push(Run {
                start: from,
                height,
                reach: room.reach.max(height),
                is_next,
            });
            is_next = goes_on;
            if goes_on {
                done += all;
                from += all;
                filled.strip = strip;
                continue;
            }
            filled.strip = strip;
            let Some((spanner, _)) = spanner else {
                break;
            };
            done = Len::ZERO;
            from += Len(height.0.saturating_mul(columns as i32)) + SEAM;
            seams.push(from);
            self.place_spanner(way, spanner, axes, (true, true), &mut filled);
        }
        filled
    }

    /// Drops what does not fit into the columns of the first row, as
    /// `continue: discard` asks for. Returns whether there was something.
    fn discard_rest(&self, way: &Way, filled: &mut Filled) -> bool {
        let axes = self.axes(way.id);
        let count = way.plan.count;
        let [first, second, ..] = &filled.spots[..] else {
            return false;
        };
        let height = second.start - first.start;
        let spots = filled.spots.iter();
        let own = spots.take_while(|spot| spot.down == first.down).count();
        if way.pages.is_some() || way.wrap.is_some() || own <= count {
            return false;
        }
        let columns = self.cut_columns(&filled.strip, &filled.spots, axes);
        if columns[count..own].iter().all(Vec::is_empty) {
            return false;
        }
        filled.spanners.clear();
        filled.rows.truncate(1);
        filled.strut = Strut::default();
        let limit = Len(height.0.saturating_mul(count as i32));
        let size = Logical::new(Some(way.plan.width), way.percent);
        let pages = Pages::even(height);
        filled.strip = self.fill_strip_until(way.id, way.part, size, pages, limit);
        filled
            .strip
            .outs
            .retain(|(place, _, _)| place.block < limit);
        filled.spots.truncate(count);
        filled.rows[0].columns = count;
        filled.end = filled.rows[0].start + filled.rows[0].height;
        if !way.fills {
            let columns = self.cut_columns(&filled.strip, &filled.spots, axes);
            let ends = columns.iter().flatten();
            let ends = ends.map(|(at, own, _)| at.block + own.logical(axes).block);
            let used = ends.max().unwrap_or_default().min(height);
            filled.rows[0].height = used;
            filled.end = filled.rows[0].start + used;
        }
        true
    }

    /// Lays out a box that spans all columns below what is there. `counts` says
    /// whether its margins at the start and at the end count.
    fn place_spanner(
        &self,
        way: &mut Way,
        spanner: BoxId,
        axes: Axes,
        counts: (bool, bool),
        filled: &mut Filled,
    ) {
        let width = way.plan.all;
        let content = Logical::new(Some(width), way.inner);
        let mut space = self.space_in(spanner, axes, content);
        let margins = self.plain_margins(spanner, axes, space.base);
        if counts.0 {
            filled.strut.add(margins.start);
        }
        let mut top = filled.end + filled.strut.sum();
        let mut fragment = self.layout(spanner, &space);
        if let Some(wrap) = &mut way.wrap {
            let pages = way.pages.as_ref();
            top = wrap.enter(top, pages);
            if wrap.height.is_some()
                && !wrap.is_fresh
                && fragment.logical(axes).block > wrap.end - top
            {
                wrap.rest = Len::ZERO;
                wrap.go_on(pages);
                top = wrap.from;
            }
            wrap.is_fresh = false;
        }
        if let Some(pages) = &way.pages {
            let block = fragment.logical(axes).block;
            if top > Len::ZERO && self.is_edge_forced(spanner, Property::BREAK_BEFORE) {
                top += pages.skip(top, Len::ZERO, true);
            }
            if self.is_unbroken(spanner, axes) {
                top += pages.skip(top, block, false);
            } else {
                space.pages = Some(pages.from(top));
                fragment = self.layout(spanner, &space);
            }
        }
        let size = fragment.logical(axes);
        let left = if axes.is_reversed {
            width - size.inline - margins.right
        } else {
            margins.left
        };
        filled.end = top + size.block;
        filled.strut = Strut::default();
        if counts.1 {
            filled.strut.add(margins.end);
        }
        let place = Logical::new(left, top);
        let shown = self.with_effects(way.id, spanner, fragment);
        filled.spanners.push((place, shown));
    }

    /// Puts a box that spans the columns of `id` into empty pieces of the boxes
    /// between the two that are painted as one with what is in them, so that it is
    /// too.
    fn with_effects(&self, id: BoxId, spanner: BoxId, mut fragment: Rc<Fragment>) -> Rc<Fragment> {
        let mut at = self.tree[spanner].parent;
        while at != id && at != BoxId::VIEW {
            let own = &self.tree[at];
            let has_effect = own.style.number(Property::OPACITY) < 1.0
                || !own.style.get(Property::MIX_BLEND_MODE).is(Word::NORMAL);
            if has_effect && !own.is(flag::ANONYMOUS) {
                let mut piece = Fragment::new(at, Shape::Block, Size::default(), fragment.axes);
                piece.spill = fragment.spill;
                piece.baseline = fragment.baseline;
                piece.last_baseline = fragment.last_baseline;
                piece.children.push(Child {
                    at: Offset::default(),
                    moved: Offset::default(),
                    fragment,
                    is_hidden: false,
                });
                fragment = Rc::new(piece);
            }
            at = own.parent;
        }
        fragment
    }

    /// Cuts what was laid out in a strip into columns. Returns what is in each.
    fn cut_columns(&self, strip: &Strip, spots: &[Spot], axes: Axes) -> Vec<Column> {
        let mut columns: Vec<Column> = Vec::new();
        columns.resize_with(spots.len(), Vec::new);
        let is_whole = spots.len() == 1 && strip.spanners.is_empty();
        for (at, fragment, has_line) in &strip.children {
            if is_whole {
                columns[0].push((*at, fragment.clone(), *has_line));
                continue;
            }
            let (from, to) = seen(fragment, axes);
            let (from, to) = (at.block + from.min(Len::ZERO), at.block + to);
            let first = spots.partition_point(|spot| spot.window.to < from);
            let last = spots.partition_point(|spot| spot.window.from <= to);
            for number in first..last {
                let spot = &spots[number];
                let part = self.slice(fragment, at.block, spot.window, Around::Later, axes);
                if let Some((start, part)) = part {
                    let place = Logical::new(at.inline, start - spot.start);
                    columns[number].push((place, part, *has_line));
                }
            }
        }
        columns
    }

    /// Hands columns over to the builder of their box. Returns how many of the
    /// last ones have nothing in them.
    fn unload_columns(
        &self,
        filled: Filled,
        plan: &Plan,
        frame: &Frame,
        builder: &mut Builder,
    ) -> usize {
        let axes = builder.axes;
        let columns = self.cut_columns(&filled.strip, &filled.spots, axes);
        let empty = columns.iter().rev().take_while(|own| own.is_empty());
        let empty = empty.count();
        let left = |number: usize| frame.left() + plan.left(number, axes);
        let mut spanners = filled.spanners.into_iter().peekable();
        let mut row: Option<(Len, Option<Len>, Option<Len>)> = None;
        let close = |builder: &mut Builder, row: &mut Option<(Len, Option<Len>, Option<Len>)>| {
            if let Some((_, first, last)) = row.take() {
                builder.baseline = builder.baseline.or(first);
                builder.last_baseline = last.or(builder.last_baseline);
            }
        };
        for (spot, column) in filled.spots.iter().zip(columns) {
            if row.is_some_and(|own| own.0 != spot.down) {
                close(builder, &mut row);
            }
            while let Some((at, fragment)) = spanners.next_if(|own| own.0.block < spot.down) {
                let at = Logical::new(at.inline + frame.left(), at.block + frame.start());
                builder.add_with_baseline(at, fragment);
            }
            let known = (builder.baseline.take(), builder.last_baseline.take());
            for (place, fragment, has_line) in column {
                let place = Logical::new(
                    place.inline + left(spot.number),
                    place.block + spot.down + frame.start(),
                );
                if has_line {
                    builder.add_with_baseline(place, fragment);
                } else {
                    builder.add(place, fragment);
                }
            }
            let own = row.get_or_insert((spot.down, None, None));
            let first = builder.baseline.take();
            own.1 = match (own.1, first) {
                (Some(one), Some(other)) => Some(one.min(other)),
                (one, other) => one.or(other),
            };
            own.2 = own.2.max(builder.last_baseline.take());
            (builder.baseline, builder.last_baseline) = known;
        }
        close(builder, &mut row);
        for (at, fragment) in spanners {
            let at = Logical::new(at.inline + frame.left(), at.block + frame.start());
            builder.add_with_baseline(at, fragment);
        }
        for (place, child, edges) in filled.strip.outs {
            let spots = &filled.spots;
            let at = match edges.block {
                Edge::Start => place.block,
                _ => place.block - Len::STEP,
            };
            let spot = spots.iter().rfind(|spot| spot.start <= at);
            let Some(spot) = spot.or(spots.first()) else {
                continue;
            };
            let down = place.block - spot.start + spot.down;
            let place = Logical::new(place.inline + left(spot.number), down + frame.start());
            builder.add_out(child, place, edges);
        }
        empty
    }

    /// Lays out a box with columns.
    pub fn layout_columns(&self, id: BoxId, space: &Space) -> Fragment {
        let axes = self.axes(id);
        let mut frame = self.frame(id, space.base);
        let inline = self.inline_size(id, space, &frame);
        let width = (inline - frame.inline()).or_zero();
        let own = &self.tree[id];
        let legend = own.marker.filter(|_| own.is(flag::FIELDSET));
        let legend = legend.map(|legend| {
            let room = BlockRoom {
                left: frame.left(),
                width,
                height: None,
            };
            self.layout_legend(legend, axes, &room)
        });
        let shift = legend.as_ref().map_or(Len::ZERO, |(_, fragment, margins)| {
            (fragment.logical(axes).block + margins.end - frame.border.start).or_zero()
        });
        frame.padding.start += shift;
        let is_cell = matches!(own.kind, Kind::Cell);
        let known = self.known_block(id, space, &frame).filter(|_| !is_cell);
        let inner = known.map(|known| (known - frame.block()).or_zero());
        let limit = inner.or_else(|| {
            let (_, max) = self.block_limits(id, space, &frame, Len::MAX);
            let max = max.filter(|_| !is_cell);
            max.map(|max| (max - frame.block()).or_zero())
        });
        let discards = self.style(id).word(Property::CONTINUE) == Word::DISCARD;
        let mut builder = Builder::new(id, axes, frame);
        builder.is_definite = inner.is_some();
        let trims = self.trims(id);
        let spans = |child: &BoxId| self.tree[*child].is(flag::SPANS);
        let mut rest: &[BoxId] = &own.children;
        let is_mixed = !own.is(flag::LINES) && rest.iter().any(spans);
        let mut way = Way {
            id,
            part: None,
            plan: self.plan(id, width),
            inner,
            percent: {
                let mut free = space.clone();
                free.fixed.block = None;
                self.inner_height(id, &free, &frame)
            },
            limit,
            fills: false,
            is_last: false,
            pages: space.pages.as_ref().map(|pages| {
                let own = self.pages_until(id, &frame, pages, Len::ZERO, known);
                own.from(frame.start())
            }),
            height: self.column_height(id),
            wrap: None,
        };
        way.wrap = self.wrap(id, limit, way.pages.as_ref());
        let is_limited = limit.is_some()
            || way
                .wrap
                .as_ref()
                .map_or(way.height, |own| own.height)
                .is_some();
        let mut at = Len::ZERO;
        let mut strut = Strut::default();
        let mut parts: Vec<Row> = Vec::new();
        loop {
            let end = rest.iter().position(spans).unwrap_or(rest.len());
            let end = if is_mixed { end } else { rest.len() };
            let is_last = end == rest.len();
            let mut filled = Filled {
                strip: Strip::default(),
                spots: Vec::new(),
                spanners: Vec::new(),
                rows: Vec::new(),
                end: at,
                strut,
                is_bad: false,
            };
            let mut is_ended = false;
            if end > 0 || own.is(flag::LINES) {
                way.part = (!own.is(flag::LINES)).then_some(&rest[..end]);
                way.is_last = is_last;
                way.fills = is_last
                    && is_limited
                    && self.style(id).word(Property::COLUMN_FILL) == Word::AUTO;
                filled = self.fill_rows(&mut way, at, strut);
                is_ended = discards && self.discard_rest(&way, &mut filled);
            }
            if !is_last && !is_ended {
                let is_start = rest.len() == own.children.len() && end == 0;
                let is_end = rest.len() == end + 1;
                let counts = (!(trims.0 && is_start), !(trims.1 && is_end));
                self.place_spanner(&mut way, rest[end], axes, counts, &mut filled);
            }
            (at, strut) = (filled.end, filled.strut);
            builder.is_bad |= filled.is_bad && parts.is_empty();
            parts.append(&mut filled.rows);
            let empty = self.unload_columns(filled, &way.plan, &frame, &mut builder);
            if let Some(row) = parts.last_mut() {
                row.columns = row.columns.saturating_sub(empty).max(1);
            }
            if is_last || is_ended {
                break;
            }
            rest = &rest[end + 1..];
        }
        if let Some(marker) = own.marker
            && !own.is(flag::LINES | flag::FIELDSET)
        {
            self.add_marker(id, marker, width, &frame, &mut builder);
        }
        let ended = at;
        at += strut.sum();
        let content = at + frame.block();
        let block = self.block_size(id, space, &frame, inline, content);
        let block = match known.is_some() && space.fixed.block.is_none() {
            true => self.paged_block(id, &frame, space.pages.as_ref(), Len::ZERO, block),
            false => block,
        };
        let plan = &way.plan;
        let most = parts.iter().map(|part| part.columns).max().unwrap_or(0);
        let count = most.max(plan.count) as u32;
        builder.extra = Some(Box::new(Extra::Columns(count, plan.step(1))));
        let most = match self.style(id).get(Property::COLUMN_COUNT).number() {
            Some(_) => most.max(plan.count),
            None => most,
        };
        if let Some(last) = parts.last_mut()
            && last.start + last.height == ended
        {
            let end = block - frame.block();
            let left = way.pages.as_ref().map(|pages| pages.left(last.start));
            let whole = (end - last.start).min(left.unwrap_or(Len::MAX));
            last.height = last.height.max(whole);
        }
        if (most > 1 || parts.len() > 1) && has_rules(self.style(id)) {
            let columns: Vec<(Len, Len)> = (0..most)
                .map(|number| (plan.step(number), plan.width))
                .collect();
            builder.extra = Some(Box::new(Extra::Gaps(Gaps {
                container: Container::Columns,
                origin: Logical::new(frame.left(), frame.start()),
                width,
                columns: between_columns(&columns, &parts),
                rows: between_rows(&columns, width, &parts),
                seen: Gaps::WHOLE,
            })));
        }
        if space.pages.is_none() {
            let line = builder.baseline.unwrap_or(content - frame.end());
            let shift = self.content_shift(id, space, block - content, line);
            builder.shift(shift);
        }
        if let Some((left, fragment, _)) = legend {
            let height = fragment.logical(axes).block;
            let start = (frame.border.start - height).half().or_zero();
            let place = Logical::new(left, start);
            builder.children.insert(0, (place, fragment));
            builder.frame.padding.start -= shift;
        }
        self.finish(builder, Logical::new(inline, block), space)
    }

    /// Puts the marker of a list item with columns beside its first line, or at
    /// its start if it has none. `width` is that of its content.
    fn add_marker(
        &self,
        id: BoxId,
        marker: BoxId,
        width: Len,
        frame: &Frame,
        builder: &mut Builder,
    ) {
        let axes = builder.axes;
        let space = self.space_in(marker, axes, Logical::new(Some(width), None));
        let fragment = self.layout(marker, &space);
        let size = fragment.logical(axes);
        let line = builder.baseline;
        let line = line.map(|line| line - fragment.baseline.unwrap_or(size.block));
        let gap = self.marker_gap(id, marker);
        let left = if axes.is_reversed {
            frame.left() + width + gap
        } else {
            frame.left() - size.inline - gap
        };
        let place = Logical::new(left, line.unwrap_or(frame.start()));
        builder.add(place, fragment);
    }
}
