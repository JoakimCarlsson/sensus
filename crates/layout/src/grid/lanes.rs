//! Grids with tracks along one direction only, in which items are stacked along
//! the other one.

use super::{
    Aligned, Given, Item, Lines, MOST, Need, Place, Plan, Rows, Template, Track, Tracks, shim_of,
    size_tracks,
};
use crate::align::{self, Placement, Spread};
use crate::baseline::Offers;
use crate::engine::{Builder, Engine, Range, Space, length};
use crate::fragment::{Extra, Fragment, Rules};
use crate::gaps::{Container, Gaps, Laid, between_lanes, has_rules};
use crate::geometry::{Len, Logical};
use crate::subgrid::Lent;
use crate::tree::BoxId;
use css::{Property, Word};
use std::collections::HashMap;
use std::ops::Range as Span;

/// Finds the tracks of items along the direction of the lanes, of the columns
/// with `is_column`. The places are by row and column, as in `explicit`, which
/// tells how many tracks are asked for. Items that can be in any lane get the
/// first ones. Returns the tracks of all items, how many were added before the
/// first explicit ones, and how many there are.
#[allow(clippy::type_complexity)]
pub(super) fn place_items(
    places: &[(Place, Place)],
    explicit: (i32, i32),
    is_column: bool,
) -> (Vec<(Span<i32>, Span<i32>)>, (i32, i32), (i32, i32)) {
    let turn = |own: (i32, i32)| if is_column { (own.1, own.0) } else { own };
    let own_places = || {
        places
            .iter()
            .map(|own| if is_column { own.1 } else { own.0 })
    };
    let first = own_places().map(|place| match place {
        Place::Fixed(start, _) => start,
        Place::Free(_) => 0,
    });
    let before = -first.min().unwrap_or(0).min(0);
    let spans: Vec<Span<i32>> = own_places()
        .map(|place| match place {
            Place::Fixed(start, end) => {
                (start + before).min(2 * MOST)..(end + before).min(2 * MOST + 1)
            }
            Place::Free(count) => 0..count,
        })
        .collect();
    let asked = if is_column { explicit.1 } else { explicit.0 } + before;
    let count = spans
        .iter()
        .fold(asked.max(1), |most, own| most.max(own.end));
    let made = spans
        .into_iter()
        .map(|own| if is_column { (0..1, own) } else { (own, 0..1) })
        .collect();
    (made, turn((before, 0)), turn((count, 1)))
}

/// Returns the tracks of the lanes an item can be in.
fn spots(plan: &Plan, item: &Item, is_column: bool) -> Vec<Span<usize>> {
    let (own, gone) = if is_column {
        (&item.columns, &plan.gone_columns)
    } else {
        (&item.rows, &plan.gone_rows)
    };
    if !item.is_free {
        return vec![own.clone()];
    }
    let starts = 0..(gone.len() + 1).saturating_sub(own.len());
    let made: Vec<Span<usize>> = starts
        .map(|start| start..start + own.len())
        .filter(|span| !gone[span.clone()].contains(&true))
        .collect();
    if made.is_empty() {
        vec![own.clone()]
    } else {
        made
    }
}

/// What items need by the first and last track they are in, and whether they can
/// be in others.
type Shared = HashMap<(usize, usize, bool), Need>;

/// Adds what an item needs to what is known for the same tracks.
fn join_need(shared: &mut Shared, span: Span<usize>, need: &Need) {
    let place = (span.start, span.end, need.is_free);
    let known = shared.entry(place).or_insert_with(|| Need {
        span,
        ..need.clone()
    });
    known.least = known.least.max(need.least);
    known.min = known.min.max(need.min);
    known.max = known.max.max(need.max);
}

/// Collects what all items need from the columns, with `is_column`, or rows.
/// `find` tells it for one item with its place and what comes with it. Items
/// that can be in any lane are asked for all of them. What is in those that
/// `spreads` tells counts for all tracks, wherever it is.
pub(super) fn gather<'a, T: Copy>(
    plan: &Plan,
    is_column: bool,
    items: impl Iterator<Item = (&'a Item, T)>,
    spreads: impl Fn(&Item) -> bool,
    mut find: impl FnMut(&Item, T) -> Vec<Need>,
) -> Vec<Need> {
    let tracks = if is_column { &plan.columns } else { &plan.rows };
    let mut made = Vec::new();
    let mut shared: Shared = HashMap::new();
    for (item, more) in items {
        if !item.is_free {
            made.extend(find(item, more));
            continue;
        }
        let is_spread = spreads(item);
        let mut longest: Shared = HashMap::new();
        let mut last: Option<(Span<usize>, Vec<Need>)> = None;
        let spots = spots(plan, item, is_column);
        let is_free = spots.len() > 1;
        for spot in spots {
            let same = last
                .take()
                .filter(|(old, _)| tracks[old.clone()] == tracks[spot.clone()]);
            let needs = match same {
                Some((old, mut needs)) => {
                    for need in &mut needs {
                        let start = need.span.start - old.start + spot.start;
                        need.span = start..start + need.span.len();
                    }
                    needs
                }
                None => {
                    let mut own = item.clone();
                    if is_column {
                        own.columns = spot.clone();
                    } else {
                        own.rows = spot.clone();
                    }
                    find(&own, more)
                }
            };
            for need in &needs {
                let free = Need {
                    is_free: is_free || need.is_free,
                    ..need.clone()
                };
                if is_spread {
                    join_need(&mut longest, 0..need.span.len(), &free);
                } else {
                    join_need(&mut shared, need.span.clone(), &free);
                }
            }
            last = Some((spot, needs));
        }
        for need in longest.values() {
            for start in 0..=tracks.len() - need.span.len() {
                join_need(&mut shared, start..start + need.span.len(), need);
            }
        }
    }
    let mut shared: Vec<Need> = shared.into_values().collect();
    shared.sort_by_key(|need| (need.span.start, need.span.end, need.is_free));
    made.append(&mut shared);
    made
}

/// What is taken in one lane so far.
#[derive(Clone, Default)]
struct Lane {
    /// Where the next item can be.
    next: Len,
    /// The parts further up that are empty, by where they start and end.
    holes: Vec<(Len, Len)>,
}

impl Lane {
    /// Reports whether something fits at a place.
    fn has_room(&self, at: Len, end: Len) -> bool {
        at >= self.next
            || self
                .holes
                .iter()
                .any(|(start, stop)| *start <= at && end <= *stop)
    }

    /// Takes the room from a place to an end. `free` is the place without what
    /// is lost because a column or page ends.
    fn take(&mut self, at: Len, end: Len, free: Len) {
        if at >= self.next {
            if free > self.next {
                self.holes.push((self.next, free));
            }
            self.next = end;
            return;
        }
        let hole = self
            .holes
            .iter()
            .position(|(start, stop)| *start <= at && end <= *stop);
        if let Some(hole) = hole {
            let (start, stop) = self.holes.swap_remove(hole);
            let rest = [(start, at), (end, stop)];
            self.holes
                .extend(rest.into_iter().filter(|(from, to)| from < to));
        }
    }
}

/// Where an item is in the lanes.
struct Stacked {
    /// Its tracks.
    span: Span<usize>,
    /// Where it starts in the direction items are stacked in.
    at: Len,
    /// How large it is there with its margins.
    size: Len,
}

/// How items are put into lanes.
struct Stacking {
    /// The space between two items in a lane.
    gap: Len,
    /// By how much lanes can differ and still count as equally full. Nothing
    /// stands for any difference.
    tolerance: Option<Len>,
    /// Whether items may go back into empty parts.
    is_dense: bool,
}

impl Stacking {
    /// Reports whether a place is as good as the best one.
    fn is_tied(&self, at: Len, best: Len) -> bool {
        self.tolerance.is_none_or(|own| at - best <= own)
    }

    /// Puts items into lanes, each where it is as far up as possible.
    /// `measure` returns how much further down an item, given by its number,
    /// goes from some place in some tracks, and how large it is there.
    fn run(
        &self,
        plan: &Plan,
        is_column: bool,
        tracks: &Tracks,
        mut measure: impl FnMut(usize, &Span<usize>, Len) -> (Len, Len),
    ) -> Vec<Stacked> {
        let mut lanes = vec![Lane::default(); tracks.sizes.len()];
        let mut cursor = 0;
        let mut made = Vec::with_capacity(plan.items.len());
        for (number, item) in plan.items.iter().enumerate() {
            let spots = spots(plan, item, is_column);
            let ends = |span: &Span<usize>| {
                let own = lanes[span.clone()].iter().map(|lane| lane.next);
                own.max().unwrap_or_default()
            };
            let best = spots.iter().map(ends).min().unwrap_or_default();
            let mut tied = spots.iter().filter(|span| self.is_tied(ends(span), best));
            let first = tied.clone().next();
            let chosen = tied.find(|span| span.start >= cursor).or(first);
            let span = chosen.expect("every item has a place").clone();
            let at = ends(&span);
            let (down, size) = measure(number, &span, at);
            let (at, size) = (at + down, size.or_zero());
            if down < Len::ZERO {
                for lane in &mut lanes[span.clone()] {
                    lane.next = lane.next.min(at);
                }
            }
            let whole = size + self.gap;
            let hole = if self.is_dense {
                self.find_hole(&lanes, &spots, tracks, (&span, at, whole))
            } else {
                None
            };
            let is_moved = hole.is_some();
            let (span, at) = hole.unwrap_or((span, at));
            let free = if is_moved { at } else { at - down.or_zero() };
            for lane in &mut lanes[span.clone()] {
                lane.take(at, at + whole, free);
            }
            if item.is_free && !is_moved {
                cursor = span.end;
            }
            made.push(Stacked { span, at, size });
        }
        made
    }

    /// Finds an empty part further up than the place an item has, in lanes that
    /// are as large together as its own. `whole` is its size with a gap.
    fn find_hole(
        &self,
        lanes: &[Lane],
        spots: &[Span<usize>],
        tracks: &Tracks,
        (own, at, whole): (&Span<usize>, Len, Len),
    ) -> Option<(Span<usize>, Len)> {
        let room = tracks.area(own).1;
        let found: Vec<(&Span<usize>, Len)> = spots
            .iter()
            .filter(|span| tracks.area(span).1 == room)
            .filter_map(|span| {
                let lanes = &lanes[span.clone()];
                let starts = lanes.iter().flat_map(|lane| {
                    let holes = lane.holes.iter().map(|hole| hole.0);
                    holes.chain([lane.next])
                });
                let fits = starts.filter(|start| {
                    let end = *start + whole;
                    let is_hole = lanes.iter().any(|lane| *start < lane.next);
                    (*start, span.start) < (at, own.start)
                        && is_hole
                        && lanes.iter().all(|lane| lane.has_room(*start, end))
                });
                fits.min().map(|start| (span, start))
            })
            .collect();
        let best = found.iter().map(|(_, start)| *start).min()?;
        let (span, start) = found
            .into_iter()
            .find(|(_, start)| self.is_tied(*start, best))?;
        Some((span.clone(), start))
    }
}

/// Returns where the room for each item ends that it can be aligned in: at the
/// next item in one of its lanes or at `end`.
fn room_ends(stacked: &[Stacked], count: usize, gap: Len, end: Len) -> Vec<Len> {
    let mut order: Vec<usize> = (0..stacked.len()).collect();
    order.sort_by_key(|at| stacked[*at].at);
    let mut made = vec![end; stacked.len()];
    let mut last: Vec<Option<usize>> = vec![None; count];
    for at in order {
        for lane in &mut last[stacked[at].span.clone()] {
            if let Some(before) = lane.replace(at) {
                made[before] = made[before].min(stacked[at].at - gap);
            }
        }
    }
    made
}

/// Returns where the content ends.
fn content_end(stacked: &[Stacked]) -> Len {
    let ends = stacked.iter().map(|own| own.at + own.size);
    ends.max().unwrap_or_default()
}

/// Returns the items that are first and last in any lane.
fn outer_items(stacked: &[Stacked], count: usize) -> [Vec<bool>; 2] {
    let mut firsts: Vec<Option<usize>> = vec![None; count];
    let mut lasts = firsts.clone();
    for (number, own) in stacked.iter().enumerate() {
        for lane in own.span.clone() {
            if firsts[lane].is_none_or(|old| own.at < stacked[old].at) {
                firsts[lane] = Some(number);
            }
            if lasts[lane].is_none_or(|old| own.at >= stacked[old].at) {
                lasts[lane] = Some(number);
            }
        }
    }
    [firsts, lasts].map(|ends| {
        let mut made = vec![false; stacked.len()];
        for end in ends.into_iter().flatten() {
            made[end] = true;
        }
        made
    })
}

/// Marks the repeated tracks without items that are gone. All that items with a
/// place are in count as used, and the first ones, as many as the rest takes.
pub(super) fn find_gone(
    items: &[Item],
    fitting: Span<usize>,
    count: usize,
    is_column: bool,
) -> Vec<bool> {
    let mut gone = vec![false; count];
    if fitting.is_empty() {
        return gone;
    }
    let mut used = vec![false; count];
    let mut left = 0;
    for item in items {
        let span = if is_column { &item.columns } else { &item.rows };
        if item.is_free {
            left += span.len();
        } else {
            used[span.clone()].fill(true);
        }
    }
    for used in used.iter_mut().take(left) {
        *used = true;
    }
    for at in fitting {
        gone[at] = !used[at];
    }
    gone
}

impl Engine<'_> {
    /// Returns the direction of the tracks of grid lanes: whether they are
    /// columns. Nothing is returned for other grids.
    pub fn lanes_axis(&self, id: BoxId) -> Option<bool> {
        let style = self.style(id);
        let display = style.get(Property::DISPLAY).items();
        let is_lanes = display
            .iter()
            .any(|item| item.is(Word::GRID_LANES) || item.is(Word::INLINE_GRID_LANES));
        is_lanes.then(|| {
            !style.get(Property::GRID_TEMPLATE_COLUMNS).is(Word::NONE)
                || style.get(Property::GRID_TEMPLATE_ROWS).is(Word::NONE)
        })
    }

    /// Returns how large tracks are that are repeated to fill a grid of lanes,
    /// if every item can be in any of them. `width` is that of its content.
    pub(super) fn repeated_sizes(
        &self,
        id: BoxId,
        own: &Template,
        (before, after): (&[Track], &[Track]),
        is_column: bool,
        width: Option<Len>,
        gaps: Logical,
    ) -> Vec<Len> {
        let axes = self.axes(id);
        let count = own.tracks.len();
        let lines = Lines {
            names: &own.lines,
            areas: Vec::new(),
            count: count as i32,
        };
        let (start, end) = if is_column {
            (Property::GRID_COLUMN_START, Property::GRID_COLUMN_END)
        } else {
            (Property::GRID_ROW_START, Property::GRID_ROW_END)
        };
        let gap = if is_column { gaps.inline } else { gaps.block };
        let mut longest = 1;
        let items: Vec<Item> = self
            .ordered_items(id)
            .0
            .into_iter()
            .map(|child| {
                let style = self.style(child);
                let span = match lines.place(style.get(start), style.get(end)) {
                    Place::Fixed(start, end) => end - start,
                    Place::Free(1) => self.subgrid_span(child, is_column, axes).unwrap_or(1),
                    Place::Free(count) => count,
                };
                let span = span.clamp(1, MOST) as usize;
                longest = longest.max(span);
                if self.is_subgrid(child, is_column, axes) {
                    let lent = Lent {
                        lines: vec![Vec::new(); span + 1],
                        gap,
                        tracks: Vec::new(),
                        shared: Vec::new(),
                    };
                    self.lend(child, is_column, Some(lent));
                }
                let (rows, columns) = if is_column {
                    (0..1, 0..span)
                } else {
                    (0..span, 0..1)
                };
                Item {
                    id: child,
                    rows,
                    columns,
                    is_free: true,
                }
            })
            .collect();
        let times = ((2 * count + longest).saturating_sub(2) / count.max(1)).max(1);
        let repeated = (0..times).flat_map(|_| own.tracks.iter());
        let tracks: Vec<Track> = before
            .iter()
            .chain(repeated)
            .chain(after)
            .copied()
            .collect();
        let gone = vec![false; tracks.len()];
        let single = vec![Track::AUTO];
        let (columns, rows) = if is_column {
            (tracks, single)
        } else {
            (single, tracks)
        };
        let plan = Plan {
            items,
            outs: Vec::new(),
            gone_columns: if is_column { gone.clone() } else { vec![false] },
            gone_rows: if is_column { vec![false] } else { gone },
            columns,
            rows,
            names: Logical::new(Vec::new(), Vec::new()),
        };
        let needs = if is_column {
            self.column_needs(id, &plan, axes, gaps, None)
        } else {
            let width = width.unwrap_or_else(|| self.widest(id, &plan));
            let columns = Tracks::single(width);
            let aligned = self.row_baselines(id, &plan, &columns, gaps);
            self.row_needs(id, &plan, &columns, gaps, &aligned)
        };
        let tracks = if is_column { &plan.columns } else { &plan.rows };
        let sizes = size_tracks(tracks, &needs, Given::Max, gap, (Len::ZERO, None), false);
        (0..count)
            .map(|at| {
                let same = sizes[before.len()..before.len() + times * count]
                    .iter()
                    .skip(at)
                    .step_by(count);
                same.copied().max().unwrap_or_default()
            })
            .collect()
    }

    /// Returns the width the widest item of a grid asks for.
    fn widest(&self, id: BoxId, plan: &Plan) -> Len {
        let axes = self.axes(id);
        let items = plan.items.iter();
        let widths = items.map(|item| self.outer_range(item.id, axes).max);
        widths.max().unwrap_or_default().or_zero()
    }

    /// Reads how the items of grid lanes are stacked. `room` is the size of the
    /// grid along its tracks, if that is known.
    fn stacking(&self, id: BoxId, gap: Len, room: Option<Len>) -> Stacking {
        let style = self.style(id);
        let tolerance = style.get(Property::FIT_TOLERANCE);
        let flow = style.get(Property::GRID_AUTO_FLOW).items();
        Stacking {
            gap,
            tolerance: match tolerance {
                own if own.is(Word::INFINITE) => None,
                own if own.is(Word::NORMAL) => Some(Len::px(style.font_size())),
                own => Some(length(own, room).unwrap_or_default().or_zero()),
            },
            is_dense: flow.iter().any(|item| item.is(Word::DENSE)),
        }
    }

    /// Returns the widths a grid asks for whose items are stacked along lines.
    /// `height` is that of its content, if it is known.
    pub(super) fn stacked_range(
        &self,
        id: BoxId,
        plan: &Plan,
        gaps: Logical,
        height: Option<Len>,
    ) -> Range {
        let axes = self.axes(id);
        let columns = Tracks::single(self.widest(id, plan));
        let rows = self.lane_rows(id, plan, &columns, gaps, height);
        let whole = rows.starts.iter().zip(&rows.sizes);
        let whole = whole.map(|(start, size)| *start + *size).max();
        let stacking = self.stacking(id, gaps.inline, height.or(whole));
        let range = |item: usize, span: &Span<usize>| {
            let item = &plan.items[item];
            if self.is_subgrid(item.id, false, axes) {
                let own = Item {
                    rows: span.clone(),
                    ..item.clone()
                };
                self.lend_tracks(id, &own, false, &rows, (gaps.block, Len::ZERO), &[]);
                return self.outer_range(item.id, axes);
            }
            if !self.follows_rows(id, item.id, axes) {
                return self.outer_range(item.id, axes);
            }
            let area = Logical::new(None, Some(rows.area(span).1));
            let space = self.area_space(id, item.id, axes, area);
            let wide = self.layout(item.id, &space).logical(axes).inline;
            Range::just(wide + self.plain_margins(item.id, axes, None).inline())
        };
        let made = stacking.run(plan, false, &rows, |item, span, _| {
            (Len::ZERO, range(item, span).max)
        });
        Range::just(content_end(&made))
    }

    /// Sizes the rows of grid lanes whose width is only guessed.
    fn lane_rows(
        &self,
        id: BoxId,
        plan: &Plan,
        columns: &Tracks,
        gaps: Logical,
        height: Option<Len>,
    ) -> Tracks {
        if let Some(lent) = self.borrowed(id).block
            && !lent.tracks.is_empty()
        {
            return Tracks::lent(&lent);
        }
        let aligned = self.row_baselines(id, plan, columns, gaps);
        let needs = self.row_needs(id, plan, columns, gaps, &aligned);
        let align = align::read(self.style(id).get(Property::ALIGN_CONTENT));
        let sizes = size_tracks(
            &plan.rows,
            &needs,
            height.map_or(Given::Max, Given::Size),
            gaps.block,
            (Len::ZERO, None),
            matches!(align.word, Word::NORMAL | Word::STRETCH),
        );
        Tracks::place(sizes, gaps.block, Spread::default(), &plan.gone_rows)
    }

    /// Lays out a grid whose items are stacked in lanes.
    pub(super) fn layout_lanes(&self, id: BoxId, space: &Space) -> Fragment {
        let is_column = self.lanes_axis(id) == Some(true);
        let axes = self.axes(id);
        let frame = self.frame(id, space.base);
        let inline = self.inline_size(id, space, &frame);
        let width = (inline - frame.inline()).or_zero();
        let height = self.inner_height(id, space, &frame);
        let content = Logical::new(Some(width), height);
        let gaps = self.grid_gaps(id, content);
        let (least, most) = self.block_limits(id, space, &frame, Len::ZERO);
        let least = (least - frame.block()).or_zero();
        let most = most.map(|most| (most - frame.block()).max(least));
        let room = Logical::new(
            Some((width, false)),
            height
                .or(most)
                .map(|own| (own, false))
                .or_else(|| (least > Len::ZERO).then_some((least, true))),
        );
        let mut plan = self.grid_plan(id, content, room, gaps);
        let Rows {
            plan: again,
            columns,
            mut rows,
            aligned,
            mut block,
            is_lent,
        } = if is_column {
            Rows {
                plan: None,
                columns: {
                    let known = self.known_rows(id, &plan, gaps.block, height);
                    self.grid_columns(id, &plan, width, gaps, known.as_ref())
                },
                rows: Tracks::single(Len::ZERO),
                aligned: Aligned {
                    own: vec![None; plan.items.len()],
                    shared: Vec::new(),
                },
                block: Len::ZERO,
                is_lent: false,
            }
        } else {
            self.grid_rows(id, space, inline, (content, room), &plan)
        };
        if let Some(again) = again {
            plan = again;
        }
        let (left, start) = (frame.left(), frame.start());
        let area_of = |rows: &Tracks, span: &Span<usize>| {
            if is_column {
                Logical::new(Some(columns.area(span).1), height)
            } else {
                Logical::new(Some(width), Some(rows.area(span).1))
            }
        };
        let lend = |rows: &Tracks, item: &Item, span: &Span<usize>| {
            if !self.is_subgrid(item.id, is_column, axes) {
                return;
            }
            let mut own = item.clone();
            if is_column {
                own.columns = span.clone();
                let base = columns.area(span).1;
                self.lend_tracks(id, &own, true, &columns, (gaps.inline, base), &[]);
            } else {
                own.rows = span.clone();
                self.lend_tracks(id, &own, false, rows, (gaps.block, width), &aligned.shared);
            }
        };
        let inside = space
            .pages
            .as_ref()
            .map(|pages| self.pages_inside(id, &frame, pages).from(start));
        let paged = |item: &Item, room: &mut Space, at: Len, stop: Option<Len>| {
            if let Some(pages) = &inside {
                room.pages = self.pages_of(item.id, axes, &pages.from(at), Len::ZERO);
                if let Some(own) = room.pages.as_mut().filter(|_| stop.is_some()) {
                    own.stop = stop.map(|stop| pages.at + stop);
                }
            }
        };
        let gap = if is_column { gaps.block } else { gaps.inline };
        let along = if is_column {
            width
        } else {
            (block - frame.block()).or_zero()
        };
        let count = if is_column {
            columns.sizes.len()
        } else {
            rows.sizes.len()
        };
        let stacking = self.stacking(id, gap, Some(along));
        let mut early = vec![false; plan.items.len()];
        let mut stops: Vec<Option<Len>> = vec![None; plan.items.len()];
        let mut is_bad;
        let stacked = loop {
            let tracks = if is_column { &columns } else { &rows };
            let mut last: Vec<Option<usize>> = vec![None; count];
            let mut is_first = vec![false; plan.items.len()];
            let mut asked = None;
            is_bad = false;
            let made = stacking.run(&plan, is_column, tracks, |number, span, at| {
                let item = &plan.items[number];
                lend(&rows, item, span);
                let area = area_of(&rows, span);
                let mut room = self.area_space(id, item.id, axes, area);
                let margins = self.plain_margins(item.id, axes, area.inline);
                if !is_column {
                    let size = self.layout(item.id, &room).logical(axes);
                    return (Len::ZERO, size.inline + margins.inline());
                }
                let mut down = Len::ZERO;
                if let Some(pages) = &inside {
                    let before: Vec<usize> = last[span.clone()].iter().flatten().copied().collect();
                    let others: Vec<BoxId> = before.iter().map(|at| plan.items[*at].id).collect();
                    let edges = (gap, margins.start);
                    let around = (&room, axes);
                    let pages = pages.from(at);
                    let is_early = early[number];
                    let (more, is_parted) =
                        self.lane_break(item.id, around, pages, edges, &others, is_early);
                    down = more;
                    is_first[number] = before.is_empty();
                    if is_parted && asked.is_none() {
                        let mut kept = before
                            .into_iter()
                            .filter(|other| self.is_kept(plan.items[*other].id, item.id))
                            .peekable();
                        is_bad |= kept.peek().is_some();
                        asked = kept.find(|other| {
                            !early[*other] && stops[*other].is_none() && !is_first[*other]
                        });
                    }
                    last[span.clone()].fill(Some(number));
                }
                paged(item, &mut room, at + down + margins.start, stops[number]);
                let size = self.layout(item.id, &room).logical(axes);
                (down, size.block + margins.block())
            });
            match asked {
                Some(number) => {
                    let item = &plan.items[number];
                    let area = area_of(&rows, &made[number].span);
                    let mut room = self.area_space(id, item.id, axes, area);
                    let margin = self.plain_margins(item.id, axes, area.inline).start;
                    let top = made[number].at + margin;
                    paged(item, &mut room, top, None);
                    if let Some(pages) = &inside {
                        let fragment = self.layout(item.id, &room);
                        self.last_break(&fragment, top, axes, pages, &mut stops[number]);
                    }
                    early[number] = stops[number].is_none();
                }
                None => break made,
            }
        };
        let end = content_end(&stacked);
        if is_column {
            block = self.block_size(id, space, &frame, inline, end + frame.block());
        }
        for (item, own) in plan.items.iter_mut().zip(&stacked) {
            item.is_free = false;
            if is_column {
                item.columns = own.span.clone();
            } else {
                item.rows = own.span.clone();
            }
        }
        if !is_column && !is_lent {
            let (more, _) = self.page_grid(id, &plan, (&columns, &mut rows), space, &frame);
            if height.is_none() {
                block += more;
            }
        }
        let inner = (block - frame.block()).or_zero();
        if height.is_some() && space.fixed.block.is_none() && !is_lent {
            block = self.paged_block(id, &frame, space.pages.as_ref(), Len::ZERO, block);
        }
        let whole = if is_column { inner } else { width };
        let shift = self.stack_shift(id, is_column, whole - end);
        let content = align::read(self.style(id).get(if is_column {
            Property::ALIGN_CONTENT
        } else {
            Property::JUSTIFY_CONTENT
        }));
        let last = match content.word {
            Word::NORMAL | Word::STRETCH => end.max(whole),
            _ => end,
        };
        let ends = room_ends(&stacked, count, gap, last);
        let outer = outer_items(&stacked, count);
        let shims = if is_column {
            self.column_shims(id, &plan, axes, Some(&columns))
        } else {
            vec![(None, Len::ZERO); plan.items.len()]
        };
        let last_row = plan.items.iter().map(|item| item.rows.end).max();
        let first_row = plan.items.iter().map(|item| item.rows.start).min();
        let mut builder = Builder::new(id, axes, frame);
        builder.is_definite = height.is_some();
        builder.is_bad |= is_bad;
        let mut offers = [Offers::default(); 2];
        let mut lines: [Option<Len>; 2] = [None; 2];
        let mut guessed = lines;
        let has_lines = has_rules(self.style(id));
        let mut places_along: Vec<((Len, Len), (Len, Len))> = Vec::new();
        for (number, item) in plan.items.iter().enumerate() {
            let own = &stacked[number];
            lend(&rows, item, &own.span);
            let area = area_of(&rows, &own.span);
            let free = (ends[number] - own.at).max(own.size);
            let mut room = self.area_space(id, item.id, axes, area);
            let before = self.plain_margins(item.id, axes, area.inline).start;
            let top = if is_column {
                own.at + before
            } else {
                rows.area(&own.span).0
            };
            paged(item, &mut room, top, stops[number]);
            if free > own.size {
                let area = if is_column {
                    Logical::new(area.inline, Some(free))
                } else {
                    Logical::new(Some(free), area.block)
                };
                let both = Logical::new(true, true);
                room.fixed = self.stretched_space(id, item.id, axes, area, both).fixed;
                if let Some(block) = room.fixed.block.filter(|_| is_column) {
                    let own = self.frame(item.id, area.inline);
                    let pages = room.pages.as_ref();
                    let block = self.paged_block(item.id, &own, pages, Len::ZERO, block);
                    room.fixed.block = Some(block);
                }
            }
            let fragment = self.layout(item.id, &room);
            let size = fragment.logical(axes);
            let mut places = self.item_places(id, item.id);
            let line = aligned.own[number];
            if let Some(line) = line {
                places.block.is_last = line.is_end;
            }
            if let Some(is_end) = shims[number].0 {
                places.inline.is_last = is_end;
            }
            let down = line.map(|line| shim_of(&aligned.shared, &item.rows, line));
            let moved = Logical::new(shims[number].1, down.unwrap_or_default());
            let stack = (own.at + shift, free);
            let place = if is_column {
                Logical::new(columns.area(&own.span), stack)
            } else {
                Logical::new(stack, rows.area(&own.span))
            };
            let spot = self.spot_in(id, item.id, size, place, places, moved);
            let across = if axes.is_reversed {
                width - spot.inline - size.inline
            } else {
                spot.inline
            };
            let at = Logical::new(left + across, start + spot.block);
            if has_lines {
                let margins = self.plain_margins(item.id, axes, area.inline);
                places_along.push(if is_column {
                    let from = spot.block - margins.start;
                    let across = (spot.inline, spot.inline + size.inline);
                    ((from, from + size.block + margins.block()), across)
                } else {
                    let from = spot.inline - margins.left;
                    let across = (spot.block, spot.block + size.block);
                    ((from, from + size.inline + margins.inline()), across)
                });
            }
            for is_last in [false, true] {
                let which = usize::from(is_last);
                let edge = [
                    Some(item.rows.start) == first_row,
                    Some(item.rows.end) == last_row,
                ];
                if !(if is_column {
                    outer[which][number]
                } else {
                    edge[which]
                }) {
                    continue;
                }
                let own = self.item_baseline(id, &fragment, true, axes.is_flipped, is_last);
                let place = at.block + own.from_start(size.block);
                offers[which].add(place, line.map(|line| line.is_end), is_last);
                let found = if is_last {
                    fragment.last_baseline
                } else {
                    fragment.baseline
                };
                let is_real = found.is_some() && fragment.axes.is_parallel(axes);
                let known = if is_real { &mut lines } else { &mut guessed };
                let best = known[which].map_or(place, |old| {
                    if is_last {
                        old.max(place)
                    } else {
                        old.min(place)
                    }
                });
                known[which] = Some(best);
            }
            builder.add_in(at, fragment, area);
        }
        let baselines = if is_column {
            [lines[0].or(guessed[0]), lines[1].or(guessed[1])]
        } else {
            offers.map(|own| own.best())
        };
        [builder.baseline, builder.last_baseline] = baselines;
        if is_column {
            rows = Tracks::single(inner);
        }
        self.place_grid_outs(
            &mut builder,
            id,
            &plan,
            (&columns, &rows),
            (&frame, Logical::new(width, inner)),
        );
        let pairs = |tracks: &Tracks| -> Vec<(Len, Len)> {
            let starts = tracks.starts.iter().copied();
            starts.zip(tracks.sizes.iter().copied()).collect()
        };
        let rules = Rules {
            across: if is_column {
                let turn = |at: Len, size: Len| {
                    if axes.is_reversed {
                        width - at - size
                    } else {
                        at
                    }
                };
                pairs(&columns)
                    .into_iter()
                    .map(|(at, size)| (left + turn(at, size), size))
                    .collect()
            } else {
                Vec::new()
            },
            down: if is_column {
                Vec::new()
            } else {
                pairs(&rows)
                    .into_iter()
                    .map(|(at, size)| (start + at, size))
                    .collect()
            },
            names: plan.names,
        };
        let drawn = has_lines.then(|| {
            let gone = if is_column {
                &plan.gone_columns
            } else {
                &plan.gone_rows
            };
            let shown = pairs(if is_column { &columns } else { &rows });
            let shown = shown.into_iter().zip(gone).filter(|own| !*own.1);
            let shown: Vec<_> = shown.map(|own| own.0).collect();
            let before = |end: usize| gone[..end].iter().filter(|gone| !**gone).count();
            let laid = stacked
                .iter()
                .zip(places_along)
                .map(|(own, (place, across))| {
                    let lanes = before(own.span.start)..before(own.span.end);
                    let is_in = |lane: &usize| {
                        let (from, size) = shown[*lane];
                        from < across.1 && from + size > across.0
                    };
                    let first = lanes.clone().find(is_in).unwrap_or(lanes.start);
                    let after = lanes.clone().rfind(is_in).map_or(first, |lane| lane + 1);
                    Laid {
                        lanes,
                        start: own.at + shift,
                        place,
                        reached: first..after,
                    }
                });
            let laid: Vec<Laid> = laid.filter(|own| !own.lanes.is_empty()).collect();
            let ends = (shift.min(Len::ZERO), last + shift);
            let ends = match content.word {
                Word::NORMAL | Word::STRETCH => ends,
                _ => (shift, last + shift),
            };
            let (outer, inner) = between_lanes(&shown, &laid, gap, ends);
            let (columns, rows) = if is_column {
                (outer, inner)
            } else {
                (inner, outer)
            };
            Gaps {
                container: Container::Lanes,
                origin: Logical::new(left, start),
                width,
                columns,
                rows,
                seen: Gaps::WHOLE,
            }
        });
        builder.extra = Some(Box::new(Extra::Grid(rules, drawn)));
        self.finish(builder, Logical::new(inline, block), space)
    }

    /// Returns how far the content of grid lanes is moved in the direction its
    /// items are stacked in, if some room is left.
    fn stack_shift(&self, id: BoxId, is_column: bool, free: Len) -> Len {
        let axes = self.axes(id);
        let (name, is_left) = if is_column {
            (Property::ALIGN_CONTENT, None)
        } else {
            (Property::JUSTIFY_CONTENT, Some(!axes.is_reversed))
        };
        let own: Placement = align::read(self.style(id).get(name));
        if own.word == Word::BASELINE && own.is_last {
            return free.or_zero();
        }
        align::spread(own, free, 1, false, is_left).before
    }
}
