//! Flexible boxes and grids in columns or pages: their rows start further down
//! where they would be cut, and grow where what is in them does.

use crate::block::{first_content, is_forced};
use crate::engine::{Engine, Frame, Pages, Space};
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
}

impl Pages {
    /// Returns columns or pages that are all as high.
    pub fn even(height: Len) -> Pages {
        Pages {
            height,
            first: (height, Len::ZERO),
            last: (Len::MAX, height),
            at: Len::ZERO,
            before: Len::ZERO,
            after: Len::ZERO,
        }
    }

    /// Returns the pages for something that starts further down.
    pub fn from(self, down: Len) -> Pages {
        Pages {
            at: self.at + down,
            ..self
        }
    }

    /// Reports whether frames that are not cut take room in each.
    pub fn is_inset(self) -> bool {
        self.before + self.after > Len::ZERO
    }

    /// Returns how much content fits into one.
    pub fn room(self) -> Len {
        self.height - self.before - self.after
    }

    /// Returns how much content still fits from a place on.
    pub fn left(self, down: Len) -> Len {
        self.height_at(down) - self.after - self.into(down)
    }

    /// Returns how far something of a height at a place moves to be in the next
    /// one if it does not fit, or if it must go there. It moves on to where they
    /// are higher if it does not fit into the first ones.
    pub fn skip(self, down: Len, height: Len, is_forced: bool) -> Len {
        let into = self.into(down);
        let moved = if into < self.before {
            self.before - into
        } else if into > self.before && (is_forced || height > self.left(down)) {
            self.height_at(down) - into + self.before
        } else {
            Len::ZERO
        };
        let at = self.at + down + moved;
        let is_low = at < self.first.1 && self.first.0 < self.height;
        if is_low && height > self.first.0 - self.before - self.after {
            self.first.1 + self.before - self.at - down
        } else {
            moved
        }
    }

    /// Returns the height of a box at a place that is cut and grows by what the
    /// frames around it take wherever one ends.
    pub fn stretch(self, down: Len, height: Len) -> Len {
        let (left, room) = (self.left(down).or_zero(), self.room());
        if !self.is_inset() || height <= left || room <= Len::ZERO {
            return height;
        }
        let ends = (height - left).0.saturating_add(room.0 - 1) / room.0;
        height + Len((self.before + self.after).0.saturating_mul(ends))
    }

    /// Returns how far down in its column or page a place is.
    pub fn into(self, down: Len) -> Len {
        self.at + down - self.top_of(down)
    }

    /// Returns how far down in all of them the column or page of a place starts.
    pub fn top_of(self, down: Len) -> Len {
        let at = self.at + down;
        let start = match () {
            () if at < self.first.1 => Len::ZERO,
            () if at >= self.last.0 => self.last.0,
            () => self.first.1,
        };
        let height = self.height_at(down).0.max(1);
        start + Len((at - start).0.div_euclid(height).saturating_mul(height))
    }

    /// Returns how high the column or page of a place is.
    pub fn height_at(self, down: Len) -> Len {
        let at = self.at + down;
        match () {
            () if at < self.first.1 => self.first.0,
            () if at >= self.last.0 => self.last.1,
            () => self.height,
        }
    }
}

impl Engine<'_> {
    /// Returns the pages for the content of a box, whose own frame may be
    /// repeated in each.
    pub fn pages_inside(&self, id: BoxId, frame: &Frame, pages: Pages) -> Pages {
        if self.style(id).word(Property::BOX_DECORATION_BREAK) != Word::CLONE {
            return pages;
        }
        let inner = Pages {
            before: pages.before + frame.start(),
            after: pages.after + frame.end(),
            ..pages
        };
        if inner.room() > Len::ZERO {
            inner
        } else {
            pages
        }
    }

    /// Returns the pages for the content of a box at a place, whose frame is not
    /// repeated if its height is known and it fits into the first of them.
    pub fn pages_until(
        &self,
        id: BoxId,
        frame: &Frame,
        pages: Pages,
        top: Len,
        known: Option<Len>,
    ) -> Pages {
        if known.is_some_and(|known| known <= pages.left(top)) {
            return pages;
        }
        self.pages_inside(id, frame, pages)
    }

    /// Returns the height with borders of a box at a place whose height is known,
    /// with the frames that are repeated where it is cut.
    /// A height that counts the frame counts all of them.
    pub fn paged_block(
        &self,
        id: BoxId,
        frame: &Frame,
        outer: Option<Pages>,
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

    /// Reports whether a box cannot be cut, however high it is.
    pub fn is_monolithic(&self, id: BoxId, axes: Axes) -> bool {
        let own = &self.tree[id];
        matches!(own.kind, Kind::Replaced(_) | Kind::Shapes(_))
            || own.control.is_some()
            || own.is(flag::SIZED_BLOCK)
            || !self.axes(id).is_parallel(axes)
    }

    /// Reports whether a box is never cut if it can be helped.
    pub fn is_unbroken(&self, id: BoxId, axes: Axes) -> bool {
        self.avoids_break(id) || self.is_monolithic(id, axes)
    }

    /// Returns the pages an item is laid out in, if it can be cut.
    pub fn pages_of(&self, id: BoxId, axes: Axes, pages: Pages, down: Len) -> Option<Pages> {
        (!self.is_unbroken(id, axes)).then(|| pages.from(down))
    }

    /// Returns how much higher an item becomes because parts of its content move
    /// to the next column or page.
    fn growth(&self, piece: &Piece, pages: Pages, axes: Axes) -> Len {
        let own = &self.tree[piece.id];
        let name = if axes.is_vertical {
            Property::WIDTH
        } else {
            Property::HEIGHT
        };
        let is_open =
            piece.grows && (matches!(own.kind, Kind::Cell) || own.style.get(name).is(Word::AUTO));
        if piece.is_whole || self.is_unbroken(piece.id, axes) {
            return Len::ZERO;
        }
        let frame = self.frame(piece.id, piece.space.base);
        let paged = self.paged_block(piece.id, &frame, Some(pages), Len::ZERO, piece.height);
        let repeated = paged - piece.height;
        if !is_open {
            return repeated;
        }
        let mut free = piece.space;
        free.fixed.block = None;
        free.pages = None;
        let block = |space: &Space| self.layout(piece.id, space).logical(axes).block;
        let plain = block(&free);
        free.pages = Some(pages);
        (block(&free) - piece.height.max(plain)).max(repeated)
    }

    /// Returns how much further down a box at a place starts if nothing in it
    /// fits into what is left there. This is only so if there is no space before
    /// its content that could be parted from it.
    pub fn lateness(&self, pages: Pages, down: Len, fragment: &Fragment, axes: Axes) -> Len {
        let left = pages.left(down);
        let first = first_content(fragment);
        let is_late = first > Len::ZERO
            && first >= left
            && fragment.logical(axes).block > left
            && self.is_tight(fragment, axes);
        if is_late { first } else { Len::ZERO }
    }

    /// Reports whether nothing is between the start of a box and that of the
    /// first content in it.
    fn is_tight(&self, fragment: &Fragment, axes: Axes) -> bool {
        if !matches!(fragment.shape, crate::fragment::Shape::Block) {
            return true;
        }
        let own = &self.tree[fragment.id];
        let edges = axes.edges(&fragment.border).start + axes.edges(&fragment.padding).start;
        matches!(own.kind, Kind::Block)
            && !own.is(flag::OUT | flag::FLOATS | flag::SIZED_BLOCK)
            && edges == Len::ZERO
            && fragment
                .children
                .first()
                .is_none_or(|child| self.is_tight(&child.fragment, axes))
    }

    /// Reports whether nothing in an item fits into what is left of its column
    /// or page.
    fn is_pushed(&self, piece: &Piece, pages: Pages, axes: Axes) -> bool {
        let left = pages.left(Len::ZERO);
        let is_first = left >= pages.height_at(Len::ZERO) - pages.before - pages.after;
        if is_first || piece.height <= left || self.is_unbroken(piece.id, axes) {
            return false;
        }
        let mut space = piece.space;
        space.pages = Some(pages);
        first_content(&self.layout(piece.id, &space)) >= left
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
        let into = pages.into(Len::ZERO);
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
        let mut whole = *space;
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
            grows: true,
            is_whole: false,
            space: whole,
        };
        let moves = is_early
            || is_solid && height > pages.left(before)
            || self.is_pushed(&piece, pages.from(before), axes);
        if !moves {
            return (Len::ZERO, false);
        }
        let least = if is_solid { height } else { Len::ZERO };
        let down = pages.skip(before, least, true);
        (down, down > Len::ZERO)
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
            Kind::Flex | Kind::Grid => edge(&self.ordered_items(id).0),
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
    /// not to be parted go down together if there are others before them.
    pub fn page_rows(&self, pages: Pages, axes: Axes, rows: &[Band], pieces: &[Piece]) -> Moved {
        let mut firsts = vec![Vec::new(); rows.len()];
        let mut lasts = vec![Vec::new(); rows.len()];
        for (at, piece) in pieces.iter().enumerate() {
            firsts[piece.first].push(at);
            lasts[piece.last].push(at);
        }
        let mut early = vec![false; rows.len()];
        for _ in 0..TRIES {
            match self.try_rows(pages, axes, rows, pieces, (&firsts, &lasts), &early) {
                Ok(made) => return made,
                Err(row) => early[row] = true,
            }
        }
        let every = vec![true; rows.len()];
        self.try_rows(pages, axes, rows, pieces, (&firsts, &lasts), &every)
            .unwrap_or_default()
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
        pages: Pages,
        axes: Axes,
        rows: &[Band],
        pieces: &[Piece],
        (firsts, lasts): (&[Vec<usize>], &[Vec<usize>]),
        early: &[bool],
    ) -> Result<Moved, usize> {
        let mut made = Moved {
            rows: Vec::with_capacity(rows.len()),
            grown: vec![Len::ZERO; rows.len()],
            pieces: vec![Len::ZERO; pieces.len()],
            all: Len::ZERO,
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
                && (forces || *start - row.before > end + after - made.all)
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
            let is_cut = |piece: &Piece| {
                let is_solid = self.is_monolithic(piece.id, axes);
                let is_whole = piece.is_whole || self.avoids_break(piece.id);
                (is_solid || is_whole && piece.height <= pages.room())
                    && piece.height > pages.left(piece.top + made.all)
            };
            let moves = forces
                || early[number]
                || own().any(|piece| {
                    is_cut(piece) || self.is_pushed(piece, pages.from(piece.top + made.all), axes)
                });
            if moves {
                let down = pages.skip(*start + made.all, Len::ZERO, true);
                is_parted |= down > Len::ZERO;
                made.all += down;
            }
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
            }
            if is_parted {
                top = number;
            }
            made.rows.push(made.all);
            let mut more = Len::ZERO;
            for at in lasts[number].iter().copied() {
                let piece = &pieces[at];
                let down = piece.top + made.rows[piece.first];
                let grown = self.growth(piece, pages.from(down), axes);
                made.pieces[at] = grown;
                if grown > Len::ZERO {
                    let end = down + piece.height + grown;
                    more = more.max(end - (*start + made.all + *size));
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
        let mut own = *space;
        own.pages = pages;
        if self.axes(id).is_parallel(axes)
            && let Some(block) = &mut own.fixed.block
        {
            *block += grown;
        }
        self.layout(id, &own)
    }
}
