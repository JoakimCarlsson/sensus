//! Flexible boxes and grids in columns or pages: their rows start further down
//! where they would be cut, and grow where what is in them does.

use crate::block::{first_content, is_forced};
use crate::engine::{Ending, Engine, Frame, Pages, Space};
use crate::fragment::Fragment;
use crate::geometry::{Axes, Len};
use crate::tree::{BoxId, Kind, flag};
use css::{Property, Word};
use std::rc::Rc;

/// How many boxes in each other are asked whether a page may end beside them.
pub const DEEPEST: usize = 32;

/// How often rows that stay together are moved.
const TRIES: usize = 64;

/// An item in some rows.
pub struct Piece {
    /// Its box.
    pub id: BoxId,
    /// The first row it is in.
    pub first: usize,
    /// The last one.
    pub last: usize,
    /// Where it starts.
    pub top: Len,
    /// Its size with borders across lines.
    pub height: Len,
    /// The margin after it, which its rows count.
    pub after: Len,
    /// Whether its rows become higher with it.
    pub grows: bool,
    /// Whether it is not cut because of something around it.
    pub is_whole: bool,
    /// The room it was laid out in.
    pub space: Space,
}

/// Where a row is.
#[derive(Default)]
pub struct Band {
    /// Where it starts.
    pub start: Len,
    /// How high it is.
    pub size: Len,
    /// The margin before it, which its start does not count.
    pub before: Len,
    /// The margin after it, which its size does not count.
    pub after: Len,
    /// The boxes that are asked whether a break is to be before and after it, if
    /// those are not its items.
    pub asks: Option<(BoxId, BoxId)>,
    /// Whether it stays with the one before it.
    pub is_joined: bool,
    /// Whether it is only as high as its items with their margins.
    pub is_open: bool,
}

/// How rows were moved.
#[derive(Default)]
pub struct Moved {
    /// How far down each row went.
    pub rows: Vec<Len>,
    /// How much higher each row became.
    pub grown: Vec<Len>,
    /// How much higher each item became because of what is in it.
    pub pieces: Vec<Len>,
    /// How much higher all is together.
    pub all: Len,
    /// Whether rows that ask to stay together are parted.
    pub is_bad: bool,
}

/// Columns or pages one after the other that are all as high.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Run {
    /// Where the first of them starts.
    pub start: Len,
    /// How high each is.
    pub height: Len,
    /// How much something that is not cut may take in each, which is more if only
    /// the box with the columns ends before.
    pub reach: Len,
    /// Whether what does not fit into those before it may go on to it.
    pub is_next: bool,
}

impl Pages {
    /// Returns columns or pages that are all as high.
    pub fn even(height: Len) -> Pages {
        Pages::of(&[Run {
            start: Len::ZERO,
            height,
            reach: height,
            is_next: true,
        }])
    }

    /// Returns the columns or pages of some runs, of which there is one at least.
    pub fn of(runs: &[Run]) -> Pages {
        Pages {
            height: runs.iter().map(|run| run.reach).max().unwrap_or_default(),
            runs: runs.into(),
            at: Len::ZERO,
            before: Len::ZERO,
            after: Len::ZERO,
            ending: None,
            stop: None,
        }
    }

    /// Returns the pages for something that starts further down.
    pub fn from(&self, down: Len) -> Pages {
        Pages {
            at: self.at + down,
            ..self.clone()
        }
    }

    /// Reports whether frames that are not cut take room in each.
    pub fn is_inset(&self) -> bool {
        self.before + self.after > Len::ZERO
    }

    /// Returns how much content fits into the highest one.
    pub fn room(&self) -> Len {
        self.height - self.before - self.after
    }

    /// Returns how much the frames take at the start of the one of a place.
    pub fn before_at(&self, down: Len) -> Len {
        match self.ending {
            Some(ending) if self.top_of(down) > ending.top => ending.before,
            _ => self.before,
        }
    }

    /// Returns how much the frames take at the end of the one of a place.
    fn after_at(&self, down: Len) -> Len {
        match self.ending {
            Some(ending) if self.top_of(down) >= ending.top => ending.after,
            _ => self.after,
        }
    }

    /// Returns how much content still fits from a place on.
    pub fn left(&self, down: Len) -> Len {
        let left = self.height_at(down) - self.after_at(down) - self.depth(down);
        match self.stop.map(|stop| stop - self.at - down) {
            Some(until) if until >= Len::ZERO => left.min(until),
            _ => left,
        }
    }

    /// Reports whether a column or page ends early at a place.
    pub fn stops_at(&self, down: Len) -> bool {
        self.stop == Some(self.at + down)
    }

    /// Returns how far something of a height at a place moves to be in the next
    /// one if it does not fit, or if it must go there. It moves on to where they
    /// are higher if it does not fit into the first ones.
    pub fn skip(&self, down: Len, height: Len, is_forced: bool) -> Len {
        let into = self.depth(down);
        let before = self.before_at(down);
        let moved = if into < before {
            before - into
        } else if into > before && (is_forced || height > self.left(down)) {
            let rest = self.height_at(down) - into;
            rest + self.before_at(down + rest)
        } else {
            Len::ZERO
        };
        let frames = self.before + self.after;
        let number = self.number_at(down + moved);
        let own = self.runs[number].reach;
        if height <= own - frames {
            return moved;
        }
        let later = || self.runs[number + 1..].iter().take_while(|run| run.is_next);
        let higher = later()
            .find(|run| height <= run.reach - frames)
            .or_else(|| later().find(|run| run.reach > own));
        higher.map_or(moved, |run| run.start + self.before - self.at - down)
    }

    /// Returns the height of a box at a place that is cut and grows by what the
    /// frames around it take wherever one ends.
    pub fn stretch(&self, down: Len, height: Len) -> Len {
        let (left, room) = (self.left(down).or_zero(), self.room());
        if !self.is_inset() || height <= left || room <= Len::ZERO {
            return height;
        }
        let ends = (height - left).0.saturating_add(room.0 - 1) / room.0;
        if let Some(ending) = self.ending {
            let most = (ending.top - self.top_of(down)).0 / self.height.0.max(1);
            if ends >= most {
                return self.stretch_past(ending, down, height, most);
            }
        }
        height + Len((self.before + self.after).0.saturating_mul(ends))
    }

    /// Returns the same for a box that goes on in the last one of the box whose
    /// frame is repeated, which is `most` further down than its first one.
    fn stretch_past(&self, ending: Ending, down: Len, height: Len, most: i32) -> Len {
        let last = Pages {
            before: ending.before,
            after: ending.after,
            ending: None,
            ..self.clone()
        };
        if most <= 0 {
            return last.stretch(down, height);
        }
        let filled = self.left(down).or_zero() + Len(self.room().0.saturating_mul(most - 1));
        let start = ending.top - self.at + self.before;
        let rest = (height - filled).or_zero();
        start - down + last.stretch(start, rest)
    }

    /// Returns how far down in its column or page a place is.
    pub fn depth(&self, down: Len) -> Len {
        self.at + down - self.top_of(down)
    }

    /// Returns the number of the run a place is in.
    fn number_at(&self, down: Len) -> usize {
        let at = self.at + down;
        let after = self.runs.iter().rposition(|run| run.start <= at);
        after.unwrap_or(0)
    }

    /// Returns how far down in all of them the column or page of a place starts.
    pub fn top_of(&self, down: Len) -> Len {
        let at = self.at + down;
        let run = self.runs[self.number_at(down)];
        let height = run.height.0.max(1);
        let into = (at - run.start).0.max(0);
        run.start + Len((into / height).saturating_mul(height))
    }

    /// Returns how high the column or page of a place is.
    pub fn height_at(&self, down: Len) -> Len {
        self.runs[self.number_at(down)].height
    }
}

impl Engine<'_> {
    /// Returns the pages for the content of a box, whose own frame may be
    /// repeated in each.
    pub fn pages_inside(&self, id: BoxId, frame: &Frame, pages: &Pages) -> Pages {
        if self.style(id).word(Property::BOX_DECORATION_BREAK) != Word::CLONE {
            return pages.clone();
        }
        let inner = Pages {
            before: pages.before + frame.start(),
            after: pages.after + frame.end(),
            ..pages.clone()
        };
        if inner.room() > Len::ZERO {
            inner
        } else {
            pages.clone()
        }
    }

    /// Returns the pages for the content of a box at a place, whose frame is not
    /// repeated if its height is known and it fits into the first of them.
    pub fn pages_until(
        &self,
        id: BoxId,
        frame: &Frame,
        pages: &Pages,
        top: Len,
        known: Option<Len>,
    ) -> Pages {
        if known.is_some_and(|known| known <= pages.left(top)) {
            return pages.clone();
        }
        let mut inner = self.pages_inside(id, frame, pages);
        if inner.is_inset()
            && let Some(known) = known
        {
            let end = top + self.paged_block(id, frame, Some(pages), top, known);
            inner.ending = Some(Ending {
                top: pages.top_of(end - Len::STEP),
                before: pages.before,
                after: pages.after,
            });
        }
        inner
    }

    /// Returns the height with borders of a box at a place whose height is known,
    /// with the frames that are repeated where it is cut.
    /// A height that counts the frame counts all of them.
    pub fn paged_block(
        &self,
        id: BoxId,
        frame: &Frame,
        outer: Option<&Pages>,
        top: Len,
        block: Len,
    ) -> Len {
        let Some(pages) = outer.map(|pages| self.pages_inside(id, frame, pages)) else {
            return block;
        };
        let inner = (block - frame.block()).or_zero();
        if self
            .style(id)
            .get(Property::BOX_SIZING)
            .is(Word::BORDER_BOX)
        {
            return outer.map_or(block, |pages| pages.stretch(top, block));
        }
        block - inner + pages.stretch(top + frame.start(), inner)
    }

    /// Reports whether a box asks not to be cut.
    pub fn avoids_break(&self, id: BoxId) -> bool {
        matches!(
            self.style(id).word(Property::BREAK_INSIDE),
            Word::AVOID | Word::AVOID_COLUMN | Word::AVOID_PAGE
        )
    }

    /// Reports whether a box can be scrolled across the lines of `axes`.
    fn scrolls_down(&self, id: BoxId, axes: Axes) -> bool {
        let own = &self.tree[id];
        let name = if axes.is_vertical {
            Property::OVERFLOW_X
        } else {
            Property::OVERFLOW_Y
        };
        own.is(flag::CLIPS)
            && matches!(own.style.word(name), Word::AUTO | Word::SCROLL)
            && !self.device.is_print
    }

    /// Reports whether a box cannot be cut, however high it is.
    pub fn is_monolithic(&self, id: BoxId, axes: Axes) -> bool {
        let own = &self.tree[id];
        matches!(own.kind, Kind::Replaced(_) | Kind::Shapes(_))
            || own.control.is_some()
            || own.is(flag::SIZED_BLOCK)
            || self.scrolls_down(id, axes)
            || !self.axes(id).is_parallel(axes)
    }

    /// Reports whether a box is never cut if it can be helped.
    pub fn is_unbroken(&self, id: BoxId, axes: Axes) -> bool {
        self.avoids_break(id) || self.is_monolithic(id, axes)
    }

    /// Returns the pages an item is laid out in, if it can be cut.
    pub fn pages_of(&self, id: BoxId, axes: Axes, pages: &Pages, down: Len) -> Option<Pages> {
        (!self.is_unbroken(id, axes)).then(|| pages.from(down))
    }

    /// Returns how much higher an item becomes because parts of its content move
    /// to the next column or page.
    fn growth(&self, piece: &Piece, pages: Pages, axes: Axes) -> Len {
        if piece.is_whole || self.is_unbroken(piece.id, axes) {
            return Len::ZERO;
        }
        let frame = self.frame(piece.id, piece.space.base);
        let paged = self.paged_block(piece.id, &frame, Some(&pages), Len::ZERO, piece.height);
        let repeated = paged - piece.height;
        if !piece.grows {
            return repeated;
        }
        let mut free = piece.space.clone();
        free.fixed.block = None;
        free.pages = None;
        let block = |space: &Space| self.layout(piece.id, space).logical(axes).block;
        let plain = block(&free);
        free.pages = Some(pages);
        (block(&free) - piece.height.max(plain)).max(repeated)
    }

    /// Returns how much further down a box at a place starts if nothing in it
    /// fits into what is left there. The space before its content is not parted
    /// from it.
    pub fn lateness(&self, pages: &Pages, down: Len, fragment: &Fragment, axes: Axes) -> Len {
        let left = pages.left(down);
        if fragment.logical(axes).block <= left {
            return Len::ZERO;
        }
        let frame = axes.edges(&fragment.border).start;
        let first = first_content(fragment, axes);
        let is_late = frame > left
            || first > Len::ZERO && first >= left && self.is_tight(fragment, true, axes);
        if is_late {
            pages.skip(down, left + Len::STEP, true)
        } else {
            Len::ZERO
        }
    }

    /// Finds the last place in a fragment that starts at `at` where a column or
    /// page may end, and keeps it in `best` if that is not further down.
    pub fn last_break(
        &self,
        fragment: &Fragment,
        at: Len,
        axes: Axes,
        pages: &Pages,
        best: &mut Option<Len>,
    ) {
        let own = &self.tree[fragment.id];
        if !matches!(fragment.shape, crate::fragment::Shape::Block)
            || self.is_unbroken(fragment.id, axes)
        {
            return;
        }
        let children = fragment.children.iter().filter(|child| {
            !self.tree[child.fragment.id].is(flag::OUT | flag::FLOATS | flag::OUTSIDE)
        });
        let mut inner: Vec<(Len, Len, &Fragment)> = children
            .map(|child| {
                let place = axes.logical(child.at, child.fragment.size, fragment.size);
                let top = at + place.block;
                let end = top + child.fragment.logical(axes).block;
                (top, end, &*child.fragment)
            })
            .collect();
        inner.sort_by_key(|own| own.0);
        let has_lines = own.is(flag::LINES);
        let count = |name: Property| own.style.number(name).max(1.0) as usize;
        let (orphans, widows) = (count(Property::ORPHANS), count(Property::WIDOWS));
        let mut first = 0;
        while first < inner.len() {
            let mut end = inner[first].1;
            let mut next = first + 1;
            while next < inner.len() && inner[next].0 < end {
                end = end.max(inner[next].1);
                next += 1;
            }
            if next == first + 1 {
                self.last_break(inner[first].2, inner[first].0, axes, pages, best);
            }
            let Some((top, ..)) = inner.get(next) else {
                break;
            };
            let is_kept = match has_lines {
                true => next < orphans || inner.len() - next < widows,
                false => self.is_kept(inner[next - 1].2.id, inner[next].2.id),
            };
            if !is_kept && pages.depth(*top) > pages.before_at(*top) {
                *best = (*best).max(Some(*top));
            }
            first = next;
        }
    }

    /// Reports whether nothing but frames is between the start of a box and that
    /// of the first content in it. `is_outer` says that this is about the box
    /// itself and not about one in it.
    fn is_tight(&self, fragment: &Fragment, is_outer: bool, axes: Axes) -> bool {
        if !matches!(fragment.shape, crate::fragment::Shape::Block) {
            return true;
        }
        let own = &self.tree[fragment.id];
        matches!(own.kind, Kind::Block)
            && (is_outer || !own.is(flag::OUT | flag::FLOATS))
            && !own.is(flag::SIZED_BLOCK)
            && fragment
                .children
                .first()
                .is_none_or(|child| self.is_tight(&child.fragment, false, axes))
    }

    /// Reports whether nothing in an item fits into what is left of its column
    /// or page.
    fn is_pushed(&self, piece: &Piece, pages: Pages, axes: Axes) -> bool {
        let left = pages.left(Len::ZERO);
        let is_first = left >= pages.height_at(Len::ZERO) - pages.before - pages.after;
        if is_first || piece.height <= left || self.is_unbroken(piece.id, axes) {
            return false;
        }
        let mut space = piece.space.clone();
        space.pages = Some(pages);
        first_content(&self.layout(piece.id, &space), axes) >= left
    }

    /// Returns how far down an item of grid lanes goes that would be cut by the
    /// end of a column or page, and whether it went to the next one without being
    /// asked to. `pages` tells where it starts with its margin, `before` is that
    /// margin and `gap` the space before it. The items right before it in its
    /// lanes are `others`, and `is_early` says that it starts a new column or page
    /// so that others stay together.
    pub fn lane_break(
        &self,
        id: BoxId,
        (space, axes): (&Space, Axes),
        pages: Pages,
        (gap, before): (Len, Len),
        others: &[BoxId],
        is_early: bool,
    ) -> (Len, bool) {
        let is_forced = self.is_edge_forced(id, Property::BREAK_BEFORE)
            || others
                .iter()
                .any(|other| self.is_edge_forced(*other, Property::BREAK_AFTER));
        let into = pages.depth(Len::ZERO);
        let is_past = !others.is_empty() && into > Len::ZERO && into < gap;
        if is_past {
            let top = pages.before - into;
            return if is_forced {
                (top, false)
            } else {
                (top - before, true)
            };
        }
        if is_forced && !others.is_empty() {
            return (pages.skip(Len::ZERO, Len::ZERO, true), false);
        }
        let top = pages.top_of(before) - pages.at;
        if !others.is_empty() && top > Len::ZERO {
            return (top + pages.before - before, true);
        }
        let mut whole = space.clone();
        whole.pages = None;
        let height = self.layout(id, &whole).logical(axes).block;
        let is_solid =
            self.is_monolithic(id, axes) || self.avoids_break(id) && height <= pages.room();
        let piece = Piece {
            id,
            first: 0,
            last: 0,
            top: Len::ZERO,
            height,
            after: Len::ZERO,
            grows: true,
            is_whole: false,
            space: whole,
        };
        let moves = is_early
            || is_solid && height > pages.left(before)
            || self.is_pushed(&piece, pages.from(before), axes);
        let is_top = !others.is_empty() && into == Len::ZERO && pages.at > Len::ZERO;
        if !moves {
            return (Len::ZERO, is_top);
        }
        let least = if is_solid { height } else { Len::ZERO };
        let down = pages.skip(before, least, true);
        (down, is_top || down > Len::ZERO)
    }

    /// Returns what a box and those at one of its edges ask for with
    /// `break-before` or `break-after`, which counts for the box. `depth` is how
    /// many boxes in each other are still asked.
    pub fn edge_words(&self, id: BoxId, property: Property, depth: usize, words: &mut Vec<Word>) {
        let own = &self.tree[id];
        words.push(own.style.word(property));
        if depth == 0 || own.is(flag::LINES) {
            return;
        }
        let is_before = property == Property::BREAK_BEFORE;
        let is_flow = |id: &BoxId| {
            !self.tree[*id].is(flag::OUT | flag::FLOATS)
                && !matches!(
                    self.tree[*id].kind,
                    Kind::Caption | Kind::Column | Kind::ColumnGroup
                )
        };
        let edge = |inner: &[BoxId]| {
            let mut inner = inner.iter().copied();
            if is_before {
                inner.find(is_flow)
            } else {
                inner.rfind(is_flow)
            }
        };
        let is_line = own.style.word(Property::FLEX_WRAP) == Word::NOWRAP
            && !matches!(
                own.style.word(Property::FLEX_DIRECTION),
                Word::COLUMN | Word::COLUMN_REVERSE
            );
        let next = match own.kind {
            Kind::Row => {
                for cell in &own.children {
                    self.edge_words(*cell, property, depth - 1, words);
                }
                None
            }
            Kind::Flex if is_line => {
                for item in self.ordered_items(id).0 {
                    self.edge_words(item, property, depth - 1, words);
                }
                None
            }
            Kind::Flex => {
                for item in self.flex_edge_items(id, is_before) {
                    self.edge_words(item, property, depth - 1, words);
                }
                None
            }
            Kind::Grid => {
                for item in self.grid_edge_items(id, is_before) {
                    self.edge_words(item, property, depth - 1, words);
                }
                None
            }
            Kind::Block | Kind::Cell | Kind::Table | Kind::Rows(_) => edge(&own.children),
            _ => None,
        };
        if let Some(next) = next {
            self.edge_words(next, property, depth - 1, words);
        }
    }

    /// Reports whether a column or page must end before or after a box, because
    /// it or something at that edge of it says so.
    pub fn is_edge_forced(&self, id: BoxId, property: Property) -> bool {
        let mut words = Vec::new();
        self.edge_words(id, property, DEEPEST, &mut words);
        words.into_iter().any(is_forced)
    }

    /// Finds how far down rows go that would be cut by the end of a column or
    /// page. `rows` are the starts and sizes of the rows, those further up
    /// first, and `pages` tells where the box they are in starts. Rows that are
    /// not to be parted go down together if there are others before them. The last
    /// one stays with the frame of the box, which takes `end`.
    pub fn page_rows(
        &self,
        pages: &Pages,
        axes: Axes,
        (rows, end): (&[Band], Len),
        pieces: &[Piece],
    ) -> Moved {
        let mut firsts = vec![Vec::new(); rows.len()];
        let mut lasts = vec![Vec::new(); rows.len()];
        for (at, piece) in pieces.iter().enumerate() {
            firsts[piece.first].push(at);
            lasts[piece.last].push(at);
        }
        let mut early = vec![false; rows.len()];
        for _ in 0..TRIES {
            match self.try_rows(pages, axes, (rows, end), pieces, (&firsts, &lasts), &early) {
                Ok(made) => return made,
                Err(row) => early[row] = true,
            }
        }
        let every = vec![true; rows.len()];
        let made = self.try_rows(pages, axes, (rows, end), pieces, (&firsts, &lasts), &every);
        let mut made = made.unwrap_or_default();
        made.is_bad = true;
        made
    }

    /// Moves rows for [`Engine::page_rows`]. The numbers of the items that start
    /// and end in each row are in `edges`, and `early` says which rows start a
    /// new column or page so that others stay together.
    ///
    /// # Errors
    ///
    /// Fails with a row that has to do that too.
    fn try_rows(
        &self,
        pages: &Pages,
        axes: Axes,
        (rows, end): (&[Band], Len),
        pieces: &[Piece],
        (firsts, lasts): (&[Vec<usize>], &[Vec<usize>]),
        early: &[bool],
    ) -> Result<Moved, usize> {
        let mut made = Moved {
            rows: Vec::with_capacity(rows.len()),
            grown: vec![Len::ZERO; rows.len()],
            pieces: vec![Len::ZERO; pieces.len()],
            all: Len::ZERO,
            is_bad: false,
        };
        let starts = |row: usize| {
            let own = rows[row].asks.map(|asks| asks.0);
            let inner = firsts[row].iter().filter(move |_| own.is_none());
            own.into_iter().chain(inner.map(|at| pieces[*at].id))
        };
        let ends = |row: usize| {
            let own = rows[row].asks.map(|asks| asks.1);
            let inner = lasts[row].iter().filter(move |_| own.is_none());
            own.into_iter().chain(inner.map(|at| pieces[*at].id))
        };
        let is_kept = |row: usize| {
            rows[row].is_joined
                || ends(row - 1).any(|one| starts(row).any(|other| self.is_kept(one, other)))
        };
        let is_crossed = |row: usize| {
            let mut crossing = pieces.iter();
            crossing.any(|piece| piece.first < row && row <= piece.last)
        };
        let mut before: Option<(Len, Len, Len)> = None;
        let mut top = 0;
        for (number, row) in rows.iter().enumerate() {
            let (start, size) = (&row.start, &row.size);
            let own = || firsts[number].iter().map(|at| &pieces[*at]);
            let forces = number > 0
                && (starts(number).any(|id| self.is_edge_forced(id, Property::BREAK_BEFORE))
                    || ends(number - 1).any(|id| self.is_edge_forced(id, Property::BREAK_AFTER)));
            let mut is_parted = false;
            if let Some((from, end, after)) = before
                && end > from
                && (forces || *start - row.before > end + after - made.all && !is_crossed(number))
            {
                let gap = end + after;
                let spills = lasts[number - 1].iter().any(|at| {
                    let piece = &pieces[*at];
                    let top = piece.top + made.rows[piece.first];
                    piece.height > pages.left(top) && self.is_monolithic(piece.id, axes)
                });
                let next = if spills {
                    gap
                } else {
                    gap + pages.skip(gap, Len::ZERO, true)
                };
                if *start + made.all - row.before >= next {
                    made.all = next - *start;
                    if !forces {
                        made.all += row.before;
                    }
                    is_parted = true;
                }
            }
            let frame = if number + 1 == rows.len() {
                end
            } else {
                Len::ZERO
            };
            let is_cut = |piece: &Piece| {
                let is_solid = self.is_monolithic(piece.id, axes);
                let is_whole = piece.is_whole || self.avoids_break(piece.id);
                (is_solid || is_whole && piece.height <= pages.room())
                    && piece.height + frame > pages.left(piece.top + made.all)
            };
            let moves = forces
                || pages.stops_at(*start + made.all)
                || early[number]
                || own().any(|piece| {
                    is_cut(piece) || self.is_pushed(piece, pages.from(piece.top + made.all), axes)
                });
            if moves {
                let down = pages.skip(*start + made.all, Len::ZERO, true);
                is_parted |= down > Len::ZERO;
                made.all += down;
            }
            let place = |at: Len| pages.top_of(at);
            is_parted |= before.is_some_and(|(from, ..)| {
                *size > Len::ZERO && place(*start + made.all) > place(from)
            });
            if forces {
                made.all += row.before;
            } else if is_parted && number > 0 && is_kept(number) {
                let mut first = number - 1;
                while first > top && is_kept(first) {
                    first -= 1;
                }
                if first > top && !early[first] {
                    return Err(first);
                }
                made.is_bad = true;
            }
            if is_parted {
                top = number;
            }
            made.rows.push(made.all);
            let mut more = Len::ZERO;
            let mut open_end = Len::ZERO;
            for at in lasts[number].iter().copied() {
                let piece = &pieces[at];
                let down = piece.top + made.rows[piece.first];
                let grown = self.growth(piece, pages.from(down), axes);
                made.pieces[at] = grown;
                let end = down + piece.height + grown;
                open_end = open_end.max(end + piece.after.min(pages.left(end)).or_zero());
                if grown > Len::ZERO {
                    let end = down + piece.height + grown;
                    let end = end + piece.after.min(pages.left(end)).or_zero();
                    more = more.max(end - (*start + made.all + *size));
                }
            }
            if row.is_open && open_end > Len::ZERO {
                more = more.max(open_end - (*start + made.all + *size));
                let has_all = lasts[number].len() == firsts[number].len();
                if has_all && more == Len::ZERO {
                    more = open_end - (*start + made.all + *size);
                }
            }
            before = Some((
                *start + made.all,
                *start + made.all + *size + more,
                row.after,
            ));
            made.grown[number] = more;
            made.all += more;
        }
        Ok(made)
    }

    /// Lays out an item again, higher and cut where columns or pages end.
    pub fn repaged(
        &self,
        id: BoxId,
        space: &Space,
        axes: Axes,
        pages: Option<Pages>,
        grown: Len,
    ) -> Rc<crate::Fragment> {
        let mut own = space.clone();
        own.pages = pages;
        if self.axes(id).is_parallel(axes)
            && let Some(block) = &mut own.fixed.block
        {
            *block += grown;
        }
        self.layout(id, &own)
    }
}
