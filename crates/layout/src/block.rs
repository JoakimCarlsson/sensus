//! Blocks below each other, with margins that share their space and boxes that
//! float beside them.

use crate::align::{self, Placement};
use crate::anchor::{Choice, Context, Placing, Resolved};
use crate::clamp::{self, Clamp, Open};
use crate::engine::{Builder, Engine, Frame, INSETS, Pages, Space, length, size_names};
use crate::exclusion::Area;
use crate::fragment::{Child, Edge, Fragment};
use crate::geometry::{Axes, Bounds, Len, Logical, Offset, Sides, Size};
use crate::paging::DEEPEST;
use crate::tree::{BoxId, Control, Kind, flag};
use css::value::Value;
use css::{Property, Word};
use std::rc::Rc;

/// How often blocks are laid out anew because a start was guessed wrong.
const TRIES: usize = 64;

/// Margins that share their space.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Strut {
    /// The largest.
    most: Len,
    /// The smallest, if one is less than nothing.
    least: Len,
}

impl Strut {
    /// Adds a margin.
    pub fn add(&mut self, margin: Len) {
        self.most = self.most.max(margin);
        self.least = self.least.min(margin);
    }

    /// Returns the space all need together.
    pub fn sum(self) -> Len {
        self.most + self.least
    }
}

/// A box that floats, with its margins.
#[derive(Clone, Debug)]
struct Floating {
    /// Its left side on the line.
    left: Len,
    /// Its right side.
    right: Len,
    /// Where it starts.
    start: Len,
    /// Where it ends.
    end: Len,
    /// Whether it is at the left.
    is_left: bool,
    /// What lines go around, if that is not the box.
    area: Option<Rc<Area>>,
}

/// The most boxes in blocks in columns that span all of these.
const MOST_SPANNERS: usize = 100;

/// How many boxes in each other that trim margins at their end are looked at.
const DEEPEST_TRIM: usize = 4;

/// Which margins `margin-trim` takes away, told by how often margins ended
/// before them.
#[derive(Clone, Copy, Debug, Default)]
struct Trim {
    /// Those at the start of a box: the ones before margins end once more.
    until: Option<usize>,
    /// Those at the end of a box: the ones from there on.
    from: Option<usize>,
    /// How many boxes around trim margins at their end.
    depth: usize,
}

/// How far the blocks of a box are laid out. Places are from the corner of the
/// box that holds all of them.
#[derive(Clone, Debug, Default)]
pub struct Flow {
    /// The boxes that span all columns, with where they are met, if this is what
    /// is in columns.
    spanners: Option<Vec<(BoxId, Len)>>,
    /// Where the content goes on after each of them, as far as that is known.
    seams: Rc<[Len]>,
    /// Where columns end because something asks for that.
    breaks: Vec<Len>,
    /// Whether a column ends where something asks that none does.
    pub is_bad: bool,
    /// Whether no column or page may end before what comes next.
    is_held: bool,
    /// The boxes that float.
    floats: Vec<Floating>,
    /// Where the next thing goes, without margins.
    pub cursor: Len,
    /// The margins before it.
    pub strut: Strut,
    /// Where the open blocks start, as far as that is known.
    pub tops: Vec<Option<Len>>,
    /// Where blocks turned out to start that were guessed wrong before.
    hints: Vec<Option<Len>>,
    /// How many starts became known.
    count: usize,
    /// Where the open blocks were guessed to start.
    guess: Option<Len>,
    /// Whether a guess was wrong.
    is_wrong: bool,
    /// Where columns or pages end.
    pub pages: Option<Pages>,
    /// Whether the next thing starts a new column or page.
    must_break: bool,
    /// Whether a block asks for a new column or page after it.
    is_parting: bool,
    /// Whether the next block follows another one.
    is_next: bool,
    /// How much room frames need after the last thing, which it stays with.
    reserve: Len,
    /// Where margins count even though a column or page starts there: at the
    /// start of all, and where something asked for a new one.
    fresh: Option<Len>,
    /// Whether something floats at the left or right that moves with the
    /// margins still to come.
    adjoining: [bool; 2],
    /// Whether the margins still to come follow a box that moved down below
    /// floats, so they are not the bottom margin of the block around it.
    pub cleared: bool,
    /// How often margins ended.
    commits: usize,
    /// Which margins are trimmed.
    trim: Trim,
    /// How far the box is laid out if it ends after some of its content.
    pub clamp: Option<Box<Clamp>>,
}

impl Flow {
    /// Returns a flow that is as far, but knows of no floats or pages.
    pub fn sketch(&self) -> Flow {
        Flow {
            cursor: self.cursor,
            strut: self.strut,
            tops: self.tops.clone(),
            cleared: self.cleared,
            ..Flow::default()
        }
    }

    /// Returns where the next thing starts if it has no margin. Margins end
    /// where the column or page does.
    pub fn next(&self) -> Len {
        let at = self.cursor + self.strut.sum();
        let Some(pages) = self.pages.as_ref().filter(|_| at > self.cursor) else {
            return at;
        };
        let top = pages.top_of(at) - pages.at;
        let is_parted = pages.depth(self.cursor) == Len::ZERO && self.fresh != Some(self.cursor);
        if is_parted {
            self.cursor
        } else if top > self.cursor {
            top
        } else {
            at
        }
    }

    /// Settles where the open blocks start, and that margins from here on are
    /// others.
    pub fn commit(&mut self) {
        let at = self.next();
        let is_open = self.tops.last().is_some_and(Option::is_none);
        let guess = self.guess.take();
        if guess.is_some_and(|guess| guess != at) {
            self.hints.resize(self.count + 1, None);
            self.hints[self.count] = Some(at);
            self.is_wrong = true;
        }
        if guess.is_some() || is_open {
            self.count += 1;
        }
        if is_open {
            for top in self.tops.iter_mut().rev() {
                if top.is_some() {
                    break;
                }
                *top = Some(at);
            }
        }
        self.cursor = at;
        self.strut = Strut::default();
        self.adjoining = [false; 2];
        self.commits += 1;
        self.cleared = false;
    }

    /// Adds a margin to those before the next thing, unless it is trimmed.
    fn add_margin(&mut self, margin: Len) {
        let is_first = self.trim.until == Some(self.commits);
        let is_last = self.trim.from.is_some_and(|from| self.commits >= from);
        if !is_first && !is_last {
            self.strut.add(margin);
        }
    }

    /// Returns where something starts that floats or is placed. Guesses that
    /// if it is not known.
    fn place_now(&mut self) -> Len {
        if self.tops.last().is_some_and(Option::is_some) {
            return self.next();
        }
        let hint = self.hints.get(self.count).copied().flatten();
        let at = hint.unwrap_or(self.next());
        self.guess = Some(at);
        at
    }

    /// Returns where a box floats that is met at a place.
    pub fn start_of_float(&mut self, at: Len) -> Len {
        if self.tops.last().is_some_and(Option::is_some) {
            at
        } else {
            self.place_now()
        }
    }

    /// Returns how far down the boxes go that float on some sides.
    fn clear_line(&self, left: bool, right: bool) -> Option<Len> {
        let floats = self.floats.iter();
        let own = floats.filter(|own| if own.is_left { left } else { right });
        own.map(|own| own.end).max()
    }

    /// Returns the left and right side of the room between floating boxes.
    pub fn room(&self, start: Len, end: Len, left: Len, right: Len) -> (Len, Len) {
        self.room_between(start, end, left, right, false)
    }

    /// Returns the room lines have between floating boxes, which may be
    /// shaped.
    pub fn line_room(&self, start: Len, end: Len, left: Len, right: Len) -> (Len, Len) {
        self.room_between(start, end, left, right, true)
    }

    /// Returns the room between floating boxes, around their shapes if
    /// `is_shaped` says so.
    fn room_between(
        &self,
        start: Len,
        end: Len,
        left: Len,
        right: Len,
        is_shaped: bool,
    ) -> (Len, Len) {
        let (mut from, mut to) = (left, right);
        let end = end.max(start + Len::STEP);
        for own in &self.floats {
            if own.start < end && own.end > start && own.end > own.start {
                let (first, last) = match own.area.as_deref().filter(|_| is_shaped) {
                    Some(area) => {
                        let Some((first, last)) = area.extent(start - own.start, end - own.start)
                        else {
                            continue;
                        };
                        (own.left + first, own.left + last)
                    }
                    None => (own.left, own.right),
                };
                if own.is_left {
                    from = from.max(last);
                } else {
                    to = to.min(first);
                }
            }
        }
        (from, to)
    }

    /// Returns the next place further down where there is more room.
    pub fn next_room(&self, start: Len) -> Option<Len> {
        let ends = self.floats.iter().map(|own| own.end);
        ends.filter(|end| *end > start).min()
    }

    /// Reports whether something lines go around by its shape is beside a
    /// place.
    pub fn is_beside_shape(&self, place: Len) -> bool {
        self.floats
            .iter()
            .any(|own| own.area.is_some() && own.start <= place && own.end > place)
    }

    /// Returns the next place further down where a line may have more room,
    /// which is the next pixel beside a shape.
    pub fn next_line_room(&self, start: Len) -> Option<Len> {
        if self.is_beside_shape(start) {
            Some(start + Len::px(1.0))
        } else {
            self.next_room(start)
        }
    }

    /// Reports whether something floats.
    pub fn has_floats(&self) -> bool {
        !self.floats.is_empty()
    }

    /// Ends the page before the next thing that asks for room.
    pub fn force_break(&mut self) {
        self.must_break = true;
    }

    /// Starts a new column or page, even if all that is in this one is a block
    /// without a height, which `has_before` tells.
    fn part_page(&mut self, has_before: bool) {
        self.commit();
        self.must_break = true;
        let is_fresh = self.fresh == Some(self.cursor);
        if let Some(pages) = self.pages.as_ref().filter(|_| has_before && is_fresh) {
            let step = pages.height_at(self.cursor);
            self.breaks.push(self.cursor);
            self.cursor += step;
            self.fresh = Some(self.cursor);
            self.must_break = false;
            return;
        }
        self.make_room(Len::ZERO);
    }

    /// Moves on to the next column or page if this one ends early before a block
    /// with a margin.
    fn heed_stop(&mut self, margin: Len) {
        let Some(pages) = self.pages.as_ref().filter(|pages| pages.stop.is_some()) else {
            return;
        };
        let mut strut = self.strut;
        strut.add(margin);
        if !pages.stops_at(self.cursor + strut.sum()) {
            return;
        }
        self.commit();
        if let Some(pages) = &self.pages {
            self.cursor += pages.skip(self.cursor, Len::ZERO, true);
        }
    }

    /// Moves down to the next column or page if something of a height does not
    /// fit into this one with the frames that end after it.
    pub fn make_last_room(&mut self, height: Len) {
        let whole = height + self.reserve;
        let fits = self
            .pages
            .as_ref()
            .is_some_and(|pages| whole <= pages.room());
        self.make_room(if fits { whole } else { height });
    }

    /// Moves down to the next column or page if something of a height does not
    /// fit into this one.
    pub fn make_room(&mut self, height: Len) {
        let Some(pages) = &self.pages else { return };
        let is_forced = std::mem::take(&mut self.must_break);
        let down = pages.skip(self.cursor, height, is_forced);
        let is_at_edge = self.fresh != Some(self.cursor) && self.cursor > Len::ZERO;
        if is_forced && (down > Len::ZERO || is_at_edge) && self.spanners.is_some() {
            self.breaks.push(self.cursor);
        }
        self.cursor += down;
        if is_forced {
            self.fresh = Some(self.cursor);
        }
    }

    /// Goes on below something of a height that is not cut. If it is higher than
    /// what is left of its column, that is at the start of the next one.
    fn pass(&mut self, height: Len) {
        let left = self.pages.as_ref().map(|pages| pages.left(self.cursor));
        let is_over = left.is_some_and(|left| left > Len::ZERO && left < height);
        self.cursor += if is_over {
            left.unwrap_or(height)
        } else {
            height
        };
    }

    /// Notes a box that spans all columns and goes on after it. Returns whether
    /// there are columns it can span.
    fn part(&mut self, spanner: BoxId) -> bool {
        let count = self.spanners.as_ref().map(Vec::len);
        let Some(count) = count.filter(|count| *count < MOST_SPANNERS) else {
            return false;
        };
        self.commit();
        self.must_break = false;
        let at = self.cursor;
        self.spanners
            .iter_mut()
            .for_each(|all| all.push((spanner, at)));
        if let Some(seam) = self.seams.get(count) {
            self.cursor = *seam;
            self.fresh = Some(*seam);
        }
        true
    }

    /// Returns the height of a block that starts at a place, with what the
    /// spanning boxes in it part from one another. `before` is how many there were
    /// before the block.
    fn parted(&self, top: Len, height: Len, before: usize) -> Len {
        let all = self.spanners.as_deref().unwrap_or_default();
        let own = all.iter().zip(self.seams.iter()).skip(before);
        own.fold(height, |height, ((_, at), seam)| {
            if top + height > *at {
                height + (*seam - *at)
            } else {
                height
            }
        })
    }

    /// Returns where the content goes on after the last box that spans all
    /// columns.
    fn last_seam(&self) -> Len {
        let count = self.spanners.as_ref().map_or(0, Vec::len);
        let last = count.checked_sub(1).and_then(|last| self.seams.get(last));
        last.copied().unwrap_or(Len(i32::MIN))
    }

    /// Returns the pages for a box that starts at a place.
    pub fn pages_at(&self, at: Len) -> Option<Pages> {
        Some(self.pages.as_ref()?.from(at))
    }
}

/// Something in a block: where it is, or was guessed to be.
struct Placed {
    /// Its left side.
    left: Len,
    /// Where it starts.
    start: Len,
    /// What it is.
    what: What,
}

/// What is in a block.
enum What {
    /// A fragment, with whether its base lines are those of the block and
    /// whether it is hidden because the block ended before it.
    Fragment(Rc<Fragment>, bool, bool),
    /// Something placed further out.
    Out(BoxId, Logical<Edge>),
}

/// The content of a block while it is filled.
pub struct Filling {
    /// What is in it.
    placed: Vec<Placed>,
}

impl Filling {
    /// Returns how much was placed.
    pub fn len(&self) -> usize {
        self.placed.len()
    }

    /// Takes away what was placed after some of it.
    pub fn truncate(&mut self, count: usize) {
        self.placed.truncate(count);
    }

    /// Adds a fragment.
    pub fn add(&mut self, left: Len, start: Len, fragment: Rc<Fragment>, has_baseline: bool) {
        self.placed.push(Placed {
            left,
            start,
            what: What::Fragment(fragment, has_baseline, false),
        });
    }

    /// Adds a fragment that is hidden if `is_hidden` says so, and else has the
    /// base lines of the block.
    pub fn add_shown(&mut self, left: Len, start: Len, fragment: Rc<Fragment>, is_hidden: bool) {
        self.placed.push(Placed {
            left,
            start,
            what: What::Fragment(fragment, !is_hidden, is_hidden),
        });
    }

    /// Adds a box that floats, which is hidden if `is_hidden` says so.
    pub fn add_float(&mut self, at: Logical, fragment: Rc<Fragment>, is_hidden: bool) {
        self.placed.push(Placed {
            left: at.inline,
            start: at.block,
            what: What::Fragment(fragment, false, is_hidden),
        });
    }

    /// Moves everything down.
    fn move_down(&mut self, by: Len) {
        self.placed.iter_mut().for_each(|placed| placed.start += by);
    }

    /// Adds something placed further out.
    pub fn add_out(&mut self, left: Len, start: Len, id: BoxId, edges: Logical<Edge>) {
        self.placed.push(Placed {
            left,
            start,
            what: What::Out(id, edges),
        });
    }
}

/// Content that was laid out for columns, one below the other.
#[derive(Clone, Default)]
pub struct Strip {
    /// What is in it, with whether its base lines count.
    pub children: Vec<(Logical, Rc<Fragment>, bool)>,
    /// What is placed further out.
    pub outs: Vec<(Logical, BoxId, Logical<Edge>)>,
    /// How high it is.
    pub height: Len,
    /// The boxes that span all columns, with where they are met.
    pub spanners: Vec<(BoxId, Len)>,
    /// Where columns end because something asks for that.
    pub breaks: Vec<Len>,
    /// Whether a column ends where something asks that none does.
    pub is_bad: bool,
}

impl Strip {
    /// Returns where the content before a spanning box ends, or all of it if there
    /// are not as many.
    pub fn end_of(&self, spanner: usize) -> Len {
        let own = self.spanners.get(spanner);
        own.map_or(self.height, |own| own.1)
    }

    /// Returns how many breaks between two places something asks for.
    pub fn breaks_in(&self, from: Len, to: Len) -> usize {
        let own = self.breaks.iter();
        own.filter(|at| **at >= from && **at < to).count()
    }

    /// Returns how many columns of a height some content of another height
    /// takes.
    pub fn count(content: Len, height: Len) -> usize {
        let height = height.0.max(1);
        (content.0.saturating_add(height - 1) / height).max(1) as usize
    }
}

/// Returns how far down across the lines of `axes` in a fragment its first line
/// or picture starts.
pub fn first_content(fragment: &Fragment, axes: Axes) -> Len {
    if !matches!(fragment.shape, crate::fragment::Shape::Block) {
        return Len::ZERO;
    }
    let children = fragment.children.iter();
    let found = children.map(|child| {
        let place = axes.logical(child.at, child.fragment.size, fragment.size);
        place.block + first_content(&child.fragment, axes)
    });
    found.min().unwrap_or_default()
}

/// The content box of a block.
#[derive(Clone, Copy, Debug)]
pub struct Room {
    /// Its left side.
    pub left: Len,
    /// Its width.
    pub width: Len,
    /// What percentages of the height are of.
    pub height: Option<Len>,
}

/// A side for `float` and `clear`.
fn is_left(word: Word, axes: Axes) -> bool {
    match word {
        Word::LEFT => true,
        Word::RIGHT => false,
        Word::INLINE_END => axes.is_reversed,
        _ => !axes.is_reversed,
    }
}

impl Engine<'_> {
    /// Returns the size percentages of heights in a box are of.
    pub fn inner_height(&self, id: BoxId, space: &Space, frame: &Frame) -> Option<Len> {
        if let Some(height) = self.height_inside(id, space, frame) {
            return Some(height);
        }
        let has_ratio = self.asked_ratio(id).is_some() && !space.is_item;
        if !has_ratio || self.tree[id].is_replaced() {
            return None;
        }
        if let Some(fixed) = space.fixed.block {
            return Some((fixed - frame.block()).or_zero());
        }
        let inline = self.inline_size(id, space, frame);
        let block = self.from_inline(id, frame, inline)?;
        let (min, max) = self.block_limits(id, space, frame, block);
        let block = max.map_or(block, |max| block.min(max)).max(min);
        Some((block - frame.block()).or_zero())
    }

    /// Lays out children of a box, or its lines, in a strip of a width that is
    /// cut into columns. `seams` are where it goes on after each box that spans
    /// all of them.
    pub fn fill_strip(
        &self,
        id: BoxId,
        children: Option<&[BoxId]>,
        size: Logical<Option<Len>>,
        pages: Option<Pages>,
        seams: &[Len],
    ) -> Strip {
        self.fill_strip_with(id, children, size, (pages, seams), &|_| {})
            .0
    }

    /// Lays out a strip like `fill_strip` with flows that `begin` got ready, and
    /// also returns the last of those. `cuts` are the columns and the seams.
    pub fn fill_strip_with(
        &self,
        id: BoxId,
        children: Option<&[BoxId]>,
        size: Logical<Option<Len>>,
        (pages, seams): (Option<Pages>, &[Len]),
        begin: &dyn Fn(&mut Flow),
    ) -> (Strip, Flow) {
        let room = Room {
            left: Len::ZERO,
            width: size.inline.unwrap_or_default(),
            height: size.block,
        };
        let mut hints = Vec::new();
        let mut tries = 0;
        let (filling, mut flow) = loop {
            let mut flow = Flow {
                tops: vec![Some(Len::ZERO)],
                fresh: Some(Len::ZERO),
                hints: std::mem::take(&mut hints),
                pages: pages.clone(),
                spanners: Some(Vec::new()),
                seams: seams.into(),
                ..Flow::default()
            };
            begin(&mut flow);
            let mut filling = Filling { placed: Vec::new() };
            self.fill_trimmed(id, children, &room, &mut flow, &mut filling);
            tries += 1;
            if !flow.is_wrong || tries > TRIES {
                break (filling, flow);
            }
            hints = flow.hints;
        };
        flow.end_block(false);
        let floats = flow.clear_line(true, true).unwrap_or_default();
        let placed = filling.placed.iter();
        let is_bad = placed.filter_map(|placed| match &placed.what {
            What::Fragment(fragment, ..) => Some(fragment.is_bad),
            What::Out(..) => None,
        });
        let is_bad = flow.is_bad || is_bad.fold(false, |all, own| all | own);
        let mut strip = Strip {
            children: Vec::with_capacity(filling.placed.len()),
            outs: Vec::new(),
            height: flow.next().max(floats).or_zero(),
            spanners: flow.spanners.take().unwrap_or_default(),
            breaks: std::mem::take(&mut flow.breaks),
            is_bad,
        };
        for placed in filling.placed {
            let at = Logical::new(placed.left, placed.start);
            match placed.what {
                What::Fragment(fragment, has_line, _) => {
                    strip.children.push((at, fragment, has_line));
                }
                What::Out(child, edges) => strip.outs.push((at, child, edges)),
            }
        }
        (strip, flow)
    }

    /// Lays out a block whose content does not mix with what is around it.
    pub fn layout_block(&self, id: BoxId, space: &Space) -> Fragment {
        let axes = self.axes(id);
        let own = &self.tree[id];
        let mut frame = self.frame(id, space.base);
        let inline = self.inline_size(id, space, &frame);
        let room = Room {
            left: frame.left(),
            width: (inline - frame.inline()).or_zero(),
            height: self.inner_height(id, space, &frame),
        };
        let legend = own.marker.filter(|_| own.is(flag::FIELDSET));
        let legend = legend.map(|legend| self.layout_legend(legend, axes, &room));
        let mut shift = Len::ZERO;
        if let Some((_, fragment, margins)) = &legend {
            let height = fragment.logical(axes).block + margins.end;
            if height > frame.border.start {
                shift = height - frame.border.start;
                frame.padding.start += shift;
            }
        }
        let known = self.known_block(id, space, &frame);
        let rule = clamp::rule_of(own);
        let fill = |begin: &dyn Fn(&mut Flow)| {
            let mut hints = Vec::new();
            let mut tries = 0;
            loop {
                let mut flow = Flow {
                    cursor: frame.start(),
                    fresh: Some(frame.start()),
                    tops: vec![Some(Len::ZERO)],
                    hints: std::mem::take(&mut hints),
                    pages: space
                        .pages
                        .as_ref()
                        .map(|pages| self.pages_until(id, &frame, pages, Len::ZERO, known)),
                    reserve: known.map_or(frame.end(), |_| Len::ZERO),
                    ..Flow::default()
                };
                begin(&mut flow);
                let mut filling = Filling { placed: Vec::new() };
                self.fill(id, &room, &mut flow, &mut filling);
                tries += 1;
                if !flow.is_wrong || tries > TRIES {
                    flow.end_block(false);
                    return (filling, flow);
                }
                hints = flow.hints;
            }
        };
        let (mut filling, mut flow) = match rule {
            Some(rule) => {
                let most = |content: Len| self.block_size(id, space, &frame, inline, content);
                self.fill_clamped(rule, frame.end(), most, fill)
            }
            None => fill(&|_| {}),
        };
        if (own.is(flag::LINES) || own.children.is_empty())
            && flow.cursor == frame.start()
            && self.has_empty_line(id)
        {
            flow.cursor += self.line_height(own.style.clone().as_ref(), id);
        }
        let floats = match rule {
            Some(_) => Len::ZERO,
            None => flow.clear_line(true, true).unwrap_or_default(),
        };
        let end = flow.next().max(floats).max(frame.start());
        let content = match self.rows_size(id) {
            Some(rows) => frame.start() + rows + frame.end(),
            None => end + frame.end(),
        };
        let size = self.block_size(id, space, &frame, inline, content);
        let free = size - content;
        let size = match self.known_block(id, space, &frame) {
            Some(_) if space.fixed.block.is_none() => {
                self.paged_block(id, &frame, space.pages.as_ref(), Len::ZERO, size)
            }
            _ => size,
        };
        let line = filling.placed.iter().find_map(|placed| match &placed.what {
            What::Fragment(own, true, _) => own.baseline.map(|own| placed.start + own),
            _ => None,
        });
        let line = line.unwrap_or(end);
        let shifted = self.content_shift(id, space, free, line);
        if shifted != Len::ZERO {
            for placed in &mut filling.placed {
                placed.start += shifted;
            }
        }
        let mut builder = Builder::new(id, axes, frame);
        builder.is_definite = room.height.is_some();
        builder.reach = Some(end + shifted);
        builder.is_bad = flow.is_bad;
        self.unload(filling, Len::ZERO, Len::ZERO, &mut builder);
        if let Some((left, fragment, _)) = legend {
            let own = fragment.logical(axes).block;
            let start = ((frame.border.start - own).half()).or_zero();
            builder
                .children
                .insert(0, (Logical::new(left, start), fragment));
            builder.frame.padding.start -= shift;
        }
        self.finish(builder, Logical::new(inline, size), space)
    }

    /// Returns how far the content of a box or cell moves down when `free` is left
    /// below it. `line` is where its first base line is.
    pub fn content_shift(&self, id: BoxId, space: &Space, free: Len, line: Len) -> Len {
        let own = &self.tree[id];
        let is_cell = matches!(own.kind, Kind::Cell);
        if !is_cell || !own.style.get(Property::ALIGN_CONTENT).is(Word::NORMAL) {
            return self.block_shift(id, free);
        }
        match own.style.get(Property::VERTICAL_ALIGN) {
            Value::Word(Word::MIDDLE) => free.half(),
            Value::Word(Word::BOTTOM) => free,
            Value::Word(Word::TOP) => Len::ZERO,
            _ => space.baseline.map_or(Len::ZERO, |wanted| wanted - line),
        }
    }

    /// Returns the size across lines of a control that has a number of rows.
    fn rows_size(&self, id: BoxId) -> Option<Len> {
        let own = &self.tree[id];
        let (rows, more) = match own.control.as_deref()? {
            Control::Area(_, _, _, rows) => (*rows, Len::ZERO),
            Control::List(rows) => (*rows, Len::px(1.0)),
            _ => return None,
        };
        let line = self.line_height(&own.style, id) + more;
        Some(line.times(rows.into()))
    }

    /// Returns how far the content of a block moves because of the room that
    /// is left across lines.
    fn block_shift(&self, id: BoxId, free: Len) -> Len {
        let own = &self.tree[id];
        let value = own.style.get(Property::ALIGN_CONTENT);
        let mut words = value.items().iter().filter_map(Value::word);
        let is_unsafe = value.items().iter().any(|item| item.is(Word::UNSAFE));
        let place = words.find(|word| !matches!(*word, Word::SAFE | Word::UNSAFE | Word::LAST));
        let place = place.unwrap_or(Word::NORMAL);
        if place == Word::NORMAL {
            let is_centered = matches!(
                own.control.as_deref(),
                Some(
                    Control::Button
                        | Control::Field(..)
                        | Control::Label(_)
                        | Control::Menu(..)
                        | Control::File(..)
                )
            );
            if is_centered {
                return free.half();
            }
            return Len::ZERO;
        }
        let shift = match place {
            Word::CENTER | Word::SPACE_AROUND | Word::SPACE_EVENLY => free.half(),
            Word::END | Word::FLEX_END => free,
            _ => Len::ZERO,
        };
        if is_unsafe { shift } else { shift.or_zero() }
    }

    /// Lays out the legend of a group. Returns it with its left side and its
    /// margins.
    pub fn layout_legend(
        &self,
        legend: BoxId,
        axes: Axes,
        room: &Room,
    ) -> (Len, Rc<Fragment>, crate::geometry::Edges) {
        let space = self.space_in(legend, axes, Logical::new(Some(room.width), room.height));
        let fragment = self.layout(legend, &space);
        let given = self.margins(legend, axes, space.base);
        let margins = self.plain_margins(legend, axes, space.base);
        let width = fragment.logical(axes).inline;
        let free = room.width - width - margins.inline();
        let style = self.style(legend);
        let align = match style.word(Property::JUSTIFY_SELF) {
            Word::AUTO | Word::NONE | Word::NORMAL => style.word(Property::TEXT_ALIGN),
            other => other,
        };
        let align = if given.left.is_none() && given.right.is_none() {
            Word::CENTER
        } else {
            align
        };
        let left = match align {
            Word::CENTER | Word::WEBKIT_CENTER => free.half(),
            Word::RIGHT | Word::WEBKIT_RIGHT => free,
            Word::END if !axes.is_reversed => Len::ZERO,
            Word::LEFT | Word::WEBKIT_LEFT => Len::ZERO,
            _ if axes.is_reversed => free,
            _ => Len::ZERO,
        };
        (room.left + margins.left + left, fragment, margins)
    }

    /// Hands what is in a block over to its builder. `left` and `top` are where
    /// the block is.
    fn unload(&self, filling: Filling, left: Len, top: Len, builder: &mut Builder) {
        for placed in filling.placed {
            let at = Logical::new(placed.left - left, placed.start - top);
            match placed.what {
                What::Fragment(fragment, _, true) => builder.add_hidden(at, fragment),
                What::Fragment(fragment, true, _) => builder.add_with_baseline(at, fragment),
                What::Fragment(fragment, false, _) => builder.add(at, fragment),
                What::Out(id, edges) => builder.add_out(id, at, edges),
            }
        }
    }

    /// Returns where something that was placed along lines before it was
    /// taken out would be in an empty line at `start`: the point between
    /// floating boxes that `align` puts nothing at, and the edge it starts at.
    fn static_in_line(
        &self,
        align: Word,
        axes: Axes,
        room: &Room,
        start: Len,
        flow: &Flow,
    ) -> (Len, Edge) {
        let (from, to) = flow.room(start, start, room.left, room.left + room.width);
        let (point, _) = static_edge(align, axes, room);
        let point = if point == room.left {
            from
        } else if point == room.left + room.width {
            to
        } else {
            from + (to - from).half()
        };
        (point, static_edge(Word::START, axes, room).1)
    }

    /// Returns how far `text-indent` moves the first line of a block, if a
    /// child that is placed further out would be in that.
    fn indent_before(&self, id: BoxId, child: BoxId, room: &Room) -> Len {
        let (indent, hangs, _) = crate::inline::indent_of(self.style(id), Some(room.width));
        let mut before = self.tree[id]
            .children
            .iter()
            .take_while(|own| **own != child);
        if hangs || indent == Len::ZERO || before.any(|own| !self.tree[*own].is(flag::OUT)) {
            return Len::ZERO;
        }
        indent
    }

    /// Lays out what is in a block.
    pub fn fill(&self, id: BoxId, room: &Room, flow: &mut Flow, filling: &mut Filling) {
        self.fill_trimmed(id, None, room, flow, filling);
    }

    /// Returns whether a box trims the margins at its start and at its end.
    pub fn trims(&self, id: BoxId) -> (bool, bool) {
        let given = self.style(id).get(Property::MARGIN_TRIM);
        (
            given.is(Word::BLOCK) || given.is(Word::BLOCK_START),
            given.is(Word::BLOCK) || given.is(Word::BLOCK_END),
        )
    }

    /// Lays out what is in a block, or only some of its children, without the
    /// margins that `margin-trim` takes away. Where those at the end begin is
    /// only known once all is laid out, so that is done again without them.
    fn fill_trimmed(
        &self,
        id: BoxId,
        part: Option<&[BoxId]>,
        room: &Room,
        flow: &mut Flow,
        filling: &mut Filling,
    ) {
        let all = &self.tree[id].children;
        let (trims_start, trims_end) = self.trims(id);
        let is_first = part.is_none_or(|part| part.first() == all.first());
        let is_last = part.is_none_or(|part| part.last() == all.last());
        let kept = flow.trim;
        if trims_start && is_first {
            flow.trim.until = Some(flow.commits);
        }
        if !trims_end || !is_last || kept.depth >= DEEPEST_TRIM {
            self.fill_content(id, part, room, flow, filling);
            flow.trim = kept;
            return;
        }
        flow.trim.depth += 1;
        let before = flow.clone();
        let count = filling.placed.len();
        self.fill_content(id, part, room, flow, filling);
        let is_free = flow.commits == before.commits;
        let strut = if is_free {
            before.strut
        } else {
            Strut::default()
        };
        let is_trimmed = kept.from.is_some_and(|from| from <= flow.commits);
        if flow.strut != strut && !is_trimmed {
            let from = flow.commits;
            filling.placed.truncate(count);
            *flow = before;
            flow.trim.from = Some(from);
            self.fill_content(id, part, room, flow, filling);
        }
        flow.trim = kept;
    }

    /// Lays out what is in a block, or only some of its children.
    fn fill_content(
        &self,
        id: BoxId,
        part: Option<&[BoxId]>,
        room: &Room,
        flow: &mut Flow,
        filling: &mut Filling,
    ) {
        let own = &self.tree[id];
        let before = flow.floats.len();
        if let Some(part) = part {
            self.fill_children(id, part, room, flow, filling);
            return;
        }
        if own.is(flag::LINES) {
            self.fill_lines(id, room, flow, filling);
        } else {
            self.fill_children(id, &own.children, room, flow, filling);
        }
        if let Some(marker) = own.marker
            && !own.is(flag::FIELDSET)
        {
            self.fill_marker(id, marker, room, before, flow, filling);
        }
    }

    /// Lays out the blocks of a box. On pages, those that are not to be parted
    /// start on the same one, if the first of them can be moved down.
    fn fill_children(
        &self,
        id: BoxId,
        children: &[BoxId],
        room: &Room,
        flow: &mut Flow,
        filling: &mut Filling,
    ) {
        let axes = self.axes(id);
        let mut open: Option<(Flow, usize, usize)> = None;
        let mut last: Option<(BoxId, usize)> = None;
        let reserve = std::mem::take(&mut flow.reserve);
        let is_flow = |child: &BoxId| !self.tree[*child].is(flag::OUT | flag::FLOATS);
        let final_child = match flow.pages.is_some() && reserve > Len::ZERO {
            true => children.iter().rposition(is_flow),
            false => None,
        };
        for (number, child) in children.iter().enumerate() {
            if flow.is_over() {
                break;
            }
            if final_child == Some(number) {
                flow.reserve = reserve;
            }
            let middle = filling.placed.len();
            let is_loose = self.tree[*child].is(flag::OUT | flag::FLOATS);
            let is_kept = !is_loose
                && flow.pages.is_some()
                && last.is_some_and(|(last, _)| self.is_kept(last, *child));
            if !is_loose && !is_kept {
                open = flow.pages.is_some().then(|| (flow.clone(), middle, number));
            }
            flow.is_next = last.is_some();
            flow.is_held = is_kept;
            self.fill_child(id, *child, room, flow, filling);
            if is_kept
                && let Some((_, from)) = last
                && self.is_parted((from, middle), flow, filling, axes)
                && let Some((again, from, first)) = open.take()
                && !self.stop_early(
                    id,
                    &children[first..=number],
                    room,
                    &again,
                    (from, middle),
                    flow,
                    filling,
                )
            {
                let mut retry = again.clone();
                retry.commit();
                retry.must_break = true;
                retry.make_room(Len::ZERO);
                if retry.cursor <= again.next() {
                    flow.is_bad = true;
                } else {
                    filling.truncate(from);
                    *flow = retry;
                    for child in &children[first..=number] {
                        self.fill_child(id, *child, room, flow, filling);
                    }
                }
            }
            if !is_loose {
                last = Some((*child, middle));
            }
        }
        flow.reserve = reserve;
    }

    /// Reports whether two blocks, one after the other, ask to stay together.
    /// What the first block in a box asks for before it counts for the box, as
    /// does what the last one asks for after it.
    pub fn is_kept(&self, first: BoxId, second: BoxId) -> bool {
        let mut words = Vec::new();
        self.edge_words(first, Property::BREAK_AFTER, DEEPEST, &mut words);
        self.edge_words(second, Property::BREAK_BEFORE, DEEPEST, &mut words);
        let mut is_kept = false;
        for word in words {
            if is_forced(word) {
                return false;
            }
            is_kept |= matches!(word, Word::AVOID | Word::AVOID_PAGE | Word::AVOID_COLUMN);
        }
        is_kept
    }

    /// Lays out blocks that ask to stay together again, so that a column or page
    /// ends at the last place in them where it may. `again` is how things were
    /// before them, and `from` and `middle` are the numbers of the first and the
    /// last of them. Returns whether they stay together then.
    #[allow(clippy::too_many_arguments)]
    fn stop_early(
        &self,
        id: BoxId,
        blocks: &[BoxId],
        room: &Room,
        again: &Flow,
        (from, middle): (usize, usize),
        flow: &mut Flow,
        filling: &mut Filling,
    ) -> bool {
        let axes = self.axes(id);
        let mut best = None;
        if let Some(pages) = &flow.pages {
            for placed in &filling.placed[from..middle] {
                if let What::Fragment(fragment, ..) = &placed.what
                    && !self.tree[fragment.id].is(flag::FLOATS)
                {
                    self.last_break(fragment, placed.start, axes, pages, &mut best);
                }
            }
        }
        let Some(stop) = best else {
            return false;
        };
        let mut retry = again.clone();
        if let Some(pages) = &mut retry.pages {
            pages.stop = Some(pages.at + stop);
        }
        let mut made = Filling { placed: Vec::new() };
        let mut ends = Vec::with_capacity(blocks.len());
        for child in blocks {
            ends.push(made.len());
            self.fill_child(id, *child, room, &mut retry, &mut made);
        }
        if let Some(pages) = &mut retry.pages {
            pages.stop = None;
        }
        let last = ends.len() - 1;
        if self.is_parted((ends[last - 1], ends[last]), &retry, &made, axes) {
            return false;
        }
        filling.truncate(from);
        filling.placed.append(&mut made.placed);
        *flow = retry;
        true
    }

    /// Reports whether a page ends between two blocks. `from` is where the
    /// first is in what was placed, and `middle` where the second is.
    fn is_parted(
        &self,
        (from, middle): (usize, usize),
        flow: &Flow,
        filling: &Filling,
        axes: Axes,
    ) -> bool {
        let Some(pages) = &flow.pages else {
            return false;
        };
        let page = |at: Len| pages.top_of(at);
        let start = |placed: &Placed| match &placed.what {
            What::Fragment(fragment, ..) => Some(placed.start + first_content(fragment, axes)),
            What::Out(..) => None,
        };
        let end = |placed: &Placed| match &placed.what {
            What::Fragment(fragment, ..) => {
                let size = fragment.logical(axes).block;
                Some(placed.start + (size - Len::STEP).or_zero())
            }
            What::Out(..) => None,
        };
        let earlier = filling.placed[from..middle].iter().find_map(end);
        let later = filling.placed[middle..].iter().find_map(start);
        earlier
            .zip(later)
            .is_some_and(|(earlier, later)| page(later) > page(earlier))
    }

    /// Puts a marker beside the first line of an item, and beside what floated
    /// `before` its content.
    fn fill_marker(
        &self,
        id: BoxId,
        marker: BoxId,
        room: &Room,
        before: usize,
        flow: &mut Flow,
        filling: &mut Filling,
    ) {
        let axes = self.axes(id);
        let space = self.space_in(marker, axes, Logical::new(Some(room.width), None));
        let fragment = self.layout(marker, &space);
        let size = fragment.logical(axes);
        let first = filling.placed.iter().find_map(|placed| match &placed.what {
            What::Fragment(own, true, _) => own.baseline.map(|own| placed.start + own),
            _ => None,
        });
        let own = fragment.baseline.unwrap_or(size.block);
        let start = match first {
            Some(line) => line - own,
            None => {
                flow.commit();
                let start = flow.cursor;
                flow.cursor += size.block;
                start
            }
        };
        let top = filling.placed.first().map_or(start, |placed| placed.start);
        let start = if start < top && self.shows_picture(marker) {
            filling.move_down(top - start);
            flow.cursor += top - start;
            top
        } else {
            start
        };
        let gap = self.marker_gap(id, marker);
        let frame = self.frame(id, Some(room.width));
        let far = room.left + room.width;
        let inner = flow.floats.split_off(before);
        let (from, to) = flow.room(start, start + size.block, room.left, far);
        flow.floats.extend(inner);
        let left = if axes.is_reversed {
            to + frame.right() + gap
        } else {
            from - frame.left() - size.inline - gap
        };
        filling.add(left, start, fragment, first.is_none());
    }

    /// Reports whether a marker is a picture.
    fn shows_picture(&self, marker: BoxId) -> bool {
        let mut children = self.tree[marker].children.iter();
        children.any(|child| self.tree[*child].is_replaced())
    }

    /// Returns the space between a marker and its item.
    pub fn marker_gap(&self, id: BoxId, marker: BoxId) -> Len {
        let is_picture = self.shows_picture(marker);
        let kind = self.style(id).get(Property::LIST_STYLE_TYPE);
        let is_symbol = matches!(
            kind,
            Value::Name(name) if matches!(name.as_str(), "disc" | "circle" | "square")
        );
        let is_usual = self.style(marker).get(Property::CONTENT).is(Word::NORMAL);
        if is_picture || is_symbol && is_usual {
            Len::px(7.0)
        } else {
            Len::ZERO
        }
    }

    /// Returns where the next column or page starts if a box with columns that was
    /// laid out at `start` is cut there where something asks that it is not, and
    /// there is more room in that one.
    fn better_place(
        &self,
        child: BoxId,
        start: Len,
        fragment: &Fragment,
        flow: &Flow,
    ) -> Option<Len> {
        let pages = flow.pages.as_ref()?;
        if !fragment.is_bad
            || !self.tree[child].is(flag::COLUMNS)
            || flow.fresh == Some(start)
            || flow.is_held
        {
            return None;
        }
        let left = pages.left(start);
        let next = start + pages.skip(start, left + Len::STEP, true);
        (next > start && pages.left(next) > left).then_some(next)
    }

    /// Lays out something in a block.
    pub fn fill_child(
        &self,
        id: BoxId,
        child: BoxId,
        room: &Room,
        flow: &mut Flow,
        filling: &mut Filling,
    ) {
        let axes = self.axes(id);
        let own = &self.tree[child];
        if own.is(flag::SPANS) && flow.part(child) {
            return;
        }
        if own.is(flag::OUT) {
            let start = flow.place_now();
            let (left, edge) = if own.is(flag::WAS_INLINE) {
                let text = self.style(id).word(Property::TEXT_ALIGN);
                match self.static_word(child, Word::AUTO, axes) {
                    Word::AUTO => {
                        let (at, edge) = self.static_in_line(text, axes, room, start, flow);
                        let indent = self.indent_before(id, child, room);
                        (
                            if axes.is_reversed {
                                at - indent
                            } else {
                                at + indent
                            },
                            edge,
                        )
                    }
                    align => static_edge(align, axes, room),
                }
            } else {
                let align = self.static_word(child, Word::START, axes);
                static_edge(align, axes, room)
            };
            let edges = Logical::new(edge, self.static_side(id, child));
            filling.add_out(left, start, child, edges);
            return;
        }
        let content = Logical::new(Some(room.width), room.height);
        if own.is(flag::FLOATS) {
            let start = flow.place_now();
            self.fill_float(child, axes, room, start, flow, filling);
            return;
        }
        self.arrive(flow);
        let was_hiding = flow.is_hiding();
        if flow.is_over() {
            return;
        }
        let mut space = self.space_in(child, axes, content);
        self.stretch_across(child, axes, content, &mut space);
        let margins = self.plain_margins(child, axes, space.base);
        let style = &own.style;
        let asks = |property: Property| match own.kind {
            Kind::Flex | Kind::Grid | Kind::Table => self.is_edge_forced(child, property),
            Kind::Block if own.is(flag::CONTEXT) => self.is_edge_forced(child, property),
            _ => is_forced(style.word(property)),
        };
        let is_next = std::mem::take(&mut flow.is_next);
        if flow.pages.is_some() {
            if std::mem::take(&mut flow.is_parting) {
                flow.part_page(true);
            } else if asks(Property::BREAK_BEFORE) {
                flow.part_page(is_next);
            }
            flow.heed_stop(margins.start);
        }
        let clear = style.word(Property::CLEAR);
        if clear != Word::NONE {
            let mut collapsed = Strut::default();
            self.start_margins(child, axes, space.base, &mut collapsed);
            self.clear(clear, collapsed, axes, flow);
        }
        let is_apart = own.is(flag::CONTEXT) || !matches!(own.kind, Kind::Block);
        if is_apart {
            flow.enter_apart();
            let is_adjoining = flow.adjoining[0] || flow.adjoining[1];
            if is_adjoining && !self.fits_beside(child, &space, room, flow) {
                flow.commit();
            } else {
                flow.add_margin(margins.start);
            }
            flow.commit();
            self.fill_apart(id, child, &space, room, flow, filling);
            flow.add_margin(margins.end);
        } else {
            let is_whole = flow.pages.is_some() && self.is_unbroken(child, axes);
            let count = filling.placed.len();
            let mut before = flow.pages.clone().map(|pages| (pages, flow.clone()));
            flow.add_margin(margins.start);
            self.fill_block(id, child, &space, room, flow, filling);
            for _ in 0..TRIES {
                let Some((pages, before)) = &mut before else {
                    break;
                };
                let placed = &filling.placed[count];
                let What::Fragment(fragment, ..) = &placed.what else {
                    break;
                };
                let height = fragment.logical(axes).block;
                let whole = height + flow.reserve;
                let whole = if whole <= pages.room() { whole } else { height };
                let is_cut = is_whole
                    && pages.skip(placed.start, whole, false) > Len::ZERO
                    && (height <= pages.room() || self.is_monolithic(child, axes));
                let late = self.lateness(pages, placed.start, fragment, axes);
                if !is_cut && late == Len::ZERO {
                    break;
                }
                let start = placed.start + late;
                filling.placed.truncate(count);
                let mut again = before.clone();
                again.add_margin(margins.start);
                again.commit();
                again.cursor = again.cursor.max(start);
                if late == Len::ZERO {
                    again.make_last_room(height);
                }
                *flow = again;
                self.fill_block(id, child, &space, room, flow, filling);
                if is_cut {
                    break;
                }
            }
            flow.add_margin(margins.end);
        }
        flow.depart(false, was_hiding);
        flow.is_parting |= flow.pages.is_some() && asks(Property::BREAK_AFTER);
    }

    /// Adds to `strut` the margins that collapse with the one at the start of
    /// a box: its own, those of the first blocks in it and those of the empty
    /// ones before them. A block that clears a float beside it gets clearance
    /// of its own, so its margins stay apart. Returns whether the margins go
    /// through the box, which the caller adds its end margin for.
    fn start_margins(&self, id: BoxId, axes: Axes, base: Option<Len>, strut: &mut Strut) -> bool {
        strut.add(self.plain_margins(id, axes, base).start);
        let own = &self.tree[id];
        let frame = self.frame(id, base);
        if !matches!(own.kind, Kind::Block)
            || own.is(flag::CONTEXT)
            || own.is(flag::LINES)
            || frame.start() != Len::ZERO
        {
            return false;
        }
        let mut has_float = false;
        for &child in &own.children {
            let inner = &self.tree[child];
            if inner.is(flag::FLOATS) {
                has_float = true;
                continue;
            }
            if inner.is(flag::OUT) {
                continue;
            }
            if has_float && inner.style.word(Property::CLEAR) != Word::NONE {
                return false;
            }
            if !self.start_margins(child, axes, base, strut) {
                return false;
            }
            strut.add(self.plain_margins(child, axes, base).end);
        }
        frame.end() == Len::ZERO && own.style.get(Property::HEIGHT).word() == Some(Word::AUTO)
    }

    /// Moves down below boxes that float. `margins` are those that collapse at
    /// the start of the box that clears them.
    fn clear(&self, clear: Word, margins: Strut, axes: Axes, flow: &mut Flow) {
        let (left, right) = match clear {
            Word::BOTH => (true, true),
            other => {
                let left = is_left(other, axes);
                (left, !left)
            }
        };
        let Some(line) = flow.clear_line(left, right) else {
            return;
        };
        let adjoins = left && flow.adjoining[0] || right && flow.adjoining[1];
        let mut strut = flow.strut;
        strut.add(margins.most);
        strut.add(margins.least);
        if !adjoins && flow.cursor + strut.sum() >= line {
            return;
        }
        flow.commit();
        flow.cursor = line - margins.sum();
        flow.cleared = true;
    }

    /// Makes a block whose lines run across those around it as wide as the
    /// room, where `justify-self` asks it to stretch.
    fn stretch_across(
        &self,
        child: BoxId,
        axes: Axes,
        content: Logical<Option<Len>>,
        space: &mut Space,
    ) {
        let own = &self.tree[child];
        let around = &self.tree[own.parent];
        let child_axes = self.axes(child);
        let is_block = matches!(own.kind, Kind::Block) && matches!(around.kind, Kind::Block);
        if !is_block || child_axes.is_parallel(axes) || own.is(flag::ANONYMOUS | flag::OUT) {
            return;
        }
        let names = (Property::JUSTIFY_SELF, Property::JUSTIFY_ITEMS);
        let asked = align::of_item(&own.style, &around.style, names).word;
        let size = if axes.is_vertical {
            Property::HEIGHT
        } else {
            Property::WIDTH
        };
        if asked != Word::STRETCH || !own.style.get(size).is(Word::AUTO) {
            return;
        }
        if let Some(room) = content.inline {
            let margins = self.plain_margins(child, axes, space.base);
            space.fixed.block = Some((room - margins.inline()).or_zero());
        }
    }

    /// Returns where a block says it is along the lines of the block around it,
    /// if it does not fill them.
    pub fn self_justify(&self, id: BoxId) -> Option<Placement> {
        let own = &self.tree[id];
        let around = &self.tree[own.parent];
        if own.is(flag::ANONYMOUS | flag::OUT) || !matches!(around.kind, Kind::Block) {
            return None;
        }
        let names = (Property::JUSTIFY_SELF, Property::JUSTIFY_ITEMS);
        let place = align::of_item(&own.style, &around.style, names);
        let is_plain = matches!(place.word, Word::AUTO | Word::NORMAL | Word::STRETCH);
        (!is_plain).then_some(place)
    }

    /// Returns how far a block is moved along the lines around it because of
    /// where it says it is.
    fn justified(&self, child: BoxId, axes: Axes, place: Placement, free: Len) -> Len {
        if place.is_safe == Some(true) && free < Len::ZERO {
            return if axes.is_reversed { free } else { Len::ZERO };
        }
        let own = self.axes(child);
        let is_own_reversed = if own.is_parallel(axes) {
            own.is_reversed
        } else {
            own.is_reversed_on(!axes.is_vertical) != axes.is_rising
        };
        let at_right = match place.word {
            Word::CENTER => return free.half(),
            Word::END | Word::FLEX_END => !axes.is_reversed,
            Word::SELF_START => is_own_reversed,
            Word::SELF_END => !is_own_reversed,
            Word::LEFT => false,
            Word::RIGHT => true,
            Word::BASELINE => place.is_last != axes.is_reversed,
            _ => axes.is_reversed,
        };
        if at_right { free } else { Len::ZERO }
    }

    /// Returns the left side of a box in a room, and the room that is left.
    fn left_in(&self, id: BoxId, child: BoxId, width: Len, from: Len, to: Len, base: Len) -> Len {
        let axes = self.axes(id);
        let margins = self.margins(child, axes, Some(base));
        let (left, right) = (margins.left, margins.right);
        let free = to - from - width - left.unwrap_or_default() - right.unwrap_or_default();
        match (left, right) {
            (None, None) => {
                let half = free.or_zero().half();
                if free < Len::ZERO && axes.is_reversed {
                    from + free
                } else {
                    from + half
                }
            }
            (None, Some(_)) => {
                from + if axes.is_reversed {
                    free
                } else {
                    free.or_zero()
                }
            }
            (Some(left), None) => {
                from + left
                    + if axes.is_reversed && free < Len::ZERO {
                        free
                    } else {
                        Len::ZERO
                    }
            }
            (Some(left), Some(_)) => {
                if let Some(place) = self.self_justify(child) {
                    return from + left + self.justified(child, axes, place, free);
                }
                let shift = match self.style(id).word(Property::TEXT_ALIGN) {
                    Word::WEBKIT_CENTER => free.or_zero().half(),
                    Word::WEBKIT_RIGHT => free.or_zero(),
                    Word::WEBKIT_LEFT => Len::ZERO,
                    _ if axes.is_reversed => free,
                    _ => Len::ZERO,
                };
                from + left + shift
            }
        }
    }

    /// Lays out a block whose content mixes with what is around it.
    fn fill_block(
        &self,
        id: BoxId,
        child: BoxId,
        space: &Space,
        around: &Room,
        flow: &mut Flow,
        filling: &mut Filling,
    ) {
        let axes = self.axes(child);
        let frame = self.frame(child, space.base);
        let inline = self.inline_size(child, space, &frame);
        let left = self.left_in(
            id,
            child,
            inline,
            around.left,
            around.left + around.width,
            around.width,
        );
        let height = self.inner_height(child, space, &frame);
        let room = Room {
            left: left + frame.left(),
            width: (inline - frame.inline()).or_zero(),
            height,
        };
        let was_hiding = flow.is_hiding();
        let margin = match flow.clamp {
            Some(_) => self.plain_margins(child, self.axes(id), space.base).end,
            None => Len::ZERO,
        };
        let outer = flow.pages.clone();
        let spanners = match self.tree[child].is(flag::HOLDS_FIXED) {
            true => flow.spanners.take(),
            false => None,
        };
        let is_solid = outer.is_some() && self.is_monolithic(child, axes);
        let open = Open {
            id: child,
            space: space.clone(),
            frame,
            inline,
            margin,
            parts: flow.spanners.as_ref().map_or(0, Vec::len),
            is_solid,
        };
        flow.open_block(&open);
        flow.tops.push(None);
        if frame.start() > Len::ZERO {
            flow.commit();
            flow.cursor += frame.start();
        }
        let known = self.known_block(child, space, &frame);
        let top = flow.next() - frame.start();
        flow.pages = outer
            .as_ref()
            .filter(|_| !is_solid)
            .map(|pages| self.pages_until(child, &frame, pages, top, known));
        let mut inner = Filling { placed: Vec::new() };
        let reserve = flow.reserve;
        flow.reserve = known.map_or(reserve + frame.end(), |_| Len::ZERO);
        self.fill(child, &room, flow, &mut inner);
        flow.reserve = reserve;
        let own = &self.tree[child];
        if (own.is(flag::LINES) || own.children.is_empty())
            && inner
                .placed
                .iter()
                .all(|own| matches!(own.what, What::Out(..)))
            && self.has_empty_line(child)
        {
            flow.commit();
            flow.cursor += self.line_height(&own.style.clone(), child);
        }
        flow.pages = outer;
        flow.end_block(was_hiding);
        let (block, start) = self.close_block(&open, flow);
        if spanners.is_some() {
            flow.spanners = spanners;
        }
        let mut builder = Builder::new(child, axes, frame);
        builder.is_definite = height.is_some();
        self.unload(inner, left, start, &mut builder);
        let mut space = space.clone();
        space.pages = flow.pages_at(start);
        let fragment = self.finish(builder, Logical::new(inline, block), &space);
        filling.add_shown(left, start, Rc::new(fragment), was_hiding);
    }

    /// Ends a block whose content is laid out. Returns its size across lines and
    /// where it starts.
    pub fn close_block(&self, open: &Open, flow: &mut Flow) -> (Len, Len) {
        let (child, space, frame, inline) = (open.id, &open.space, open.frame, open.inline);
        let (parts, is_solid) = (open.parts, open.is_solid);
        let is_known = self.known_block(child, space, &frame);
        let top = *flow.tops.last().expect("it was opened");
        let mut block;
        match top {
            Some(top) => {
                let has_ratio = self.asked_ratio(child).is_some();
                let keeps_margins = frame.end() == Len::ZERO && is_known.is_none() && !flow.cleared;
                let end = if keeps_margins {
                    flow.cursor
                } else {
                    flow.next()
                };
                let content = end - top + frame.end();
                block = self.block_size(child, space, &frame, inline, content);
                if is_known.is_some() {
                    block = self.paged_block(child, &frame, flow.pages.as_ref(), top, block);
                    block = flow.parted(top, block, parts);
                }
                if !keeps_margins || has_ratio || block != content {
                    flow.strut = Strut::default();
                    flow.commits += 1;
                }
                if flow.pages.is_some() && is_solid {
                    flow.cursor = top;
                    flow.pass(block);
                } else {
                    flow.cursor = (top + block).max(flow.last_seam());
                }
            }
            None => {
                block = self.block_size(child, space, &frame, inline, frame.block());
                if block > Len::ZERO {
                    flow.commit();
                    let pages = flow.pages.as_ref();
                    block = self.paged_block(child, &frame, pages, flow.cursor, block);
                    if is_solid {
                        flow.pass(block);
                    } else {
                        flow.cursor += block;
                    }
                }
            }
        }
        let top = flow.tops.pop().expect("it was opened");
        (block, top.unwrap_or(flow.next()))
    }

    /// Reports whether a box whose content does not mix with what is around it
    /// has room beside the floating boxes where the next thing goes.
    fn fits_beside(&self, child: BoxId, space: &Space, room: &Room, flow: &Flow) -> bool {
        let (left, right) = (room.left, room.left + room.width);
        let (from, to) = flow.room(flow.next(), flow.next(), left, right);
        let fragment = self.layout(child, space);
        fragment.logical(self.axes(child)).inline <= to - from
    }

    /// Lays out a box whose content does not mix with what is around it, beside
    /// boxes that float.
    fn fill_apart(
        &self,
        id: BoxId,
        child: BoxId,
        space: &Space,
        room: &Room,
        flow: &mut Flow,
        filling: &mut Filling,
    ) {
        let axes = self.axes(id);
        let own = &self.tree[child];
        let margins = self.plain_margins(child, axes, space.base);
        let is_whole = !matches!(own.kind, Kind::Block | Kind::Flex | Kind::Grid)
            || self.is_unbroken(child, axes);
        let (left, right) = (room.left, room.left + room.width);
        let mut start = flow.cursor;
        let mut height = Len::ZERO;
        let mut tries = 0;
        loop {
            let (from, to) = flow.room(start, start + height, left, right);
            let is_narrow = from > left || to < right;
            let mut own_space = space.clone();
            if is_narrow && space.fixed.inline.is_none() && self.axes(child).is_parallel(axes) {
                let from = from.max(left + margins.left);
                let to = to.min(right - margins.right);
                own_space.available = (to - from).or_zero() + margins.inline();
            }
            if matches!(
                own.kind,
                Kind::Block | Kind::Table | Kind::Flex | Kind::Grid
            ) && !own.is(flag::SIZED_BLOCK)
            {
                own_space.pages = flow.pages_at(start);
            }
            let fragment = self.layout(child, &own_space);
            let size = fragment.logical(axes);
            let bounds = if is_narrow {
                (
                    from.max(left + margins.left) - margins.left,
                    to.min(right - margins.right) + margins.right,
                )
            } else {
                (left, right)
            };
            let border_from = from.max(left + margins.left);
            let is_fixed = own.style.get(Property::WIDTH).word() != Some(Word::AUTO);
            let has_room = size.inline <= bounds.1 - bounds.0 - margins.inline()
                || is_narrow && is_fixed && to >= right && size.inline <= to - border_from;
            if is_narrow
                && !has_room
                && let Some(next) = flow.next_room(start)
            {
                start = next;
                height = Len::ZERO;
                continue;
            }
            if flow.has_floats() && height < size.block {
                let checked = flow.room(start, start + size.block, left, right);
                height = size.block;
                if checked != (from, to) {
                    continue;
                }
            }
            let late = flow.pages.as_ref().map_or(Len::ZERO, |pages| {
                self.lateness(pages, start, &fragment, axes)
            });
            if late > Len::ZERO && tries < TRIES {
                (start, height) = (start + late, Len::ZERO);
                tries += 1;
                continue;
            }
            let next = self.better_place(child, start, &fragment, flow);
            if let Some(next) = next.filter(|_| tries < TRIES) {
                (start, height) = (next, Len::ZERO);
                tries += TRIES;
                continue;
            }
            if is_whole
                && let Some(pages) = &flow.pages
                && !matches!(own.kind, Kind::Table)
                && (size.block <= pages.room() || self.is_monolithic(child, axes))
            {
                flow.cursor = start;
                flow.make_last_room(size.block);
                start = flow.cursor;
            }
            let left = self.left_in(id, child, size.inline, bounds.0, bounds.1, room.width);
            flow.cursor = start;
            if self.is_monolithic(child, axes) {
                flow.pass(size.block);
            } else {
                flow.cursor += size.block;
            }
            filling.add_shown(left, start, fragment, flow.conceals_apart());
            return;
        }
    }

    /// Lays out a box that floats, from a place on.
    pub fn fill_float(
        &self,
        child: BoxId,
        axes: Axes,
        room: &Room,
        start: Len,
        flow: &mut Flow,
        filling: &mut Filling,
    ) {
        let content = Logical::new(Some(room.width), room.height);
        let (mut fragment, margins) = self.float_fragment(child, axes, content);
        let own = &self.tree[child];
        let mut start = start;
        let clear = own.style.word(Property::CLEAR);
        if clear != Word::NONE {
            let left = clear == Word::BOTH || is_left(clear, axes);
            let right = clear == Word::BOTH || !is_left(clear, axes);
            start = start.max(flow.clear_line(left, right).unwrap_or(start));
        }
        if let Some(last) = flow.floats.last() {
            start = start.max(last.start);
        }
        let goes_left = is_left(own.style.word(Property::FLOAT), axes);
        let mut tries = 0;
        let at = loop {
            let size = fragment.logical(axes);
            let place = self.float_place(goes_left, (start, size), &margins, room, flow);
            start = place.1;
            let Some(pages) = flow.pages.as_ref().filter(|_| tries < TRIES) else {
                break place.0;
            };
            let top = (start + margins.start).max(-pages.at);
            let pages = pages.from(top);
            let down = self.float_break(child, axes, content, &pages, &mut fragment);
            if down == Len::ZERO {
                break place.0;
            }
            start = top + down - margins.start;
            fragment = self.float_fragment(child, axes, content).0;
            tries += 1;
        };
        let size = fragment.logical(axes);
        let width = size.inline + margins.inline();
        let height = size.block + margins.block();
        if flow.tops.last().is_some_and(Option::is_none) {
            flow.adjoining[usize::from(!goes_left)] = true;
        }
        let area = self
            .float_area(child, &fragment, axes, room.width)
            .map(Rc::new);
        flow.floats.push(Floating {
            left: at,
            right: at + width.or_zero(),
            start,
            end: start + height.or_zero(),
            is_left: goes_left,
            area,
        });
        let at = Logical::new(at + margins.left, start + margins.start);
        filling.add_float(at, fragment, flow.is_hiding());
    }

    /// Lays out a box that floats again where it is cut by the ends of columns or
    /// pages, which `pages` has from its start on. Returns how much further down it
    /// has to start instead, if nothing of it fits there.
    fn float_break(
        &self,
        child: BoxId,
        axes: Axes,
        content: Logical<Option<Len>>,
        pages: &Pages,
        fragment: &mut Rc<Fragment>,
    ) -> Len {
        let size = fragment.logical(axes).block;
        let base = content.inline;
        let block = size + self.plain_margins(child, axes, base).end.or_zero();
        if block <= pages.left(Len::ZERO) && pages.depth(Len::ZERO) >= pages.before {
            return Len::ZERO;
        }
        let is_solid = self.is_monolithic(child, axes);
        if is_solid || self.avoids_break(child) && block <= pages.room() {
            return pages.skip(Len::ZERO, block, false);
        }
        let mut space = self.space_in(child, axes, content);
        space.is_tight = true;
        space.pages = Some(pages.clone());
        *fragment = self.layout(child, &space);
        self.lateness(pages, Len::ZERO, fragment, axes)
    }

    /// Finds where a box that floats has room, from a place on. Returns its left
    /// side and where it starts, both with its margins. Its size
    /// comes with the place.
    fn float_place(
        &self,
        goes_left: bool,
        (start, size): (Len, Logical),
        margins: &crate::geometry::Edges,
        room: &Room,
        flow: &Flow,
    ) -> (Len, Len) {
        let width = size.inline + margins.inline();
        let height = size.block + margins.block();
        let (left, right) = (room.left, room.left + room.width);
        let mut start = start;
        let at = loop {
            let (from, to) = flow.room(start, start + height, left, right);
            let is_free = from == left && to == right && {
                let (from, to) = if goes_left {
                    (left, right.max(left + width))
                } else {
                    (left.min(right - width), right)
                };
                flow.room(start, start + height, from, to) == (from, to)
                    || flow.next_room(start).is_none()
            };
            if width <= to - from || is_free {
                break if goes_left { from } else { to - width };
            }
            match flow.next_room(start) {
                Some(next) => start = next,
                None => break if goes_left { left } else { right - width },
            }
        };
        (at, start)
    }

    /// Lays out a box that floats and returns it with its margins.
    pub fn float_fragment(
        &self,
        child: BoxId,
        axes: Axes,
        content: Logical<Option<Len>>,
    ) -> (Rc<Fragment>, crate::geometry::Edges) {
        let mut space = self.space_in(child, axes, content);
        space.is_tight = true;
        let fragment = self.layout(child, &space);
        (fragment, self.plain_margins(child, axes, space.base))
    }

    /// Places what a box holds that is out of the flow.
    pub fn place_outs(&self, fragment: &mut Fragment, space: &Space) {
        if fragment.outs.is_empty() {
            return;
        }
        let id = fragment.id;
        let holds = self.tree[id].is(flag::HOLDS_OUT | flag::HOLDS_FIXED);
        let has_lines = self.tree[id].is(flag::LINES);
        if !holds && !has_lines {
            return;
        }
        let mut open = std::mem::take(&mut fragment.outs);
        open.sort_by_key(|out| std::cmp::Reverse(out.id.0));
        let mut kept = Vec::new();
        while let Some(mut out) = open.pop() {
            if self.tree[out.id].is(flag::TOP) && id == BoxId::VIEW {
                let mut roots = self.tree[id].children.iter();
                let root = roots.find(|child| self.tree[**child].is(flag::ROOT));
                let axes = root.map_or(fragment.axes, |root| self.axes(*root));
                let is_reversed = root
                    .is_some_and(|root| self.style(*root).word(Property::DIRECTION) == Word::RTL);
                let mut start = Logical::default();
                out.edges = Logical::default();
                if is_reversed {
                    start.inline = axes.size(fragment.size).inline;
                    out.edges.inline = Edge::End;
                }
                out.at = axes.offset(start, Size::default(), fragment.size);
                out.axes = axes;
            }
            let holder = self.tree.holder(out.id);
            let mut is_hidden = false;
            let area = if holder == id {
                let area = out
                    .area
                    .or_else(|| self.areas.borrow().get(&out.id.0).copied());
                area.unwrap_or_else(|| fragment.padding_box())
            } else if has_lines && self.tree[holder].is_inline_box() {
                let mut found = InlineParts::default();
                let holds = |own: &Fragment| self.is_block_in(own, holder);
                let mut find = |finds_hidden: bool| {
                    let at = Offset::default();
                    find_inline(fragment, (holder, &holds), at, finds_hidden, &mut found);
                    found.all.is_none()
                };
                if find(false) {
                    is_hidden = true;
                    find(true);
                }
                match found.ends() {
                    Some(ends) => {
                        let flow = self.style(holder).flow();
                        let is_vertical = self.axes(holder).is_vertical;
                        between_parts(ends, [flow.side(2), flow.side(0)], is_vertical)
                    }
                    None => {
                        kept.push(out);
                        continue;
                    }
                }
            } else {
                kept.push(out);
                continue;
            };
            let is_anchored = crate::anchor::is_used(self.style(out.id));
            self.is_fleeting.set(self.is_fleeting.get() || is_anchored);
            let mut child = if is_anchored {
                self.place_anchored(&out, area, fragment, holder)
            } else {
                let pages = space.pages.as_ref();
                let pages = pages.map(|pages| (pages, fragment.size));
                self.place_out(&out, area, fragment.axes, holder, None, pages)
            };
            child.is_hidden = is_hidden;
            let inner = Rc::make_mut(&mut child.fragment);
            for mut own in std::mem::take(&mut inner.outs) {
                own.at += child.at;
                open.push(own);
            }
            fragment.children.push(child);
        }
        fragment.outs = kept;
    }

    /// Reports whether a fragment is one of a block that parts an element in
    /// lines in two.
    fn is_block_in(&self, fragment: &Fragment, element: BoxId) -> bool {
        let own = &self.tree[fragment.id];
        if !matches!(fragment.shape, crate::fragment::Shape::Block)
            || own.is_inline_level()
            || !own.is_in_flow()
        {
            return false;
        }
        let mut holder = own.parent;
        while self.tree[holder].is_inline_box() {
            if holder == element {
                return true;
            }
            holder = self.tree[holder].parent;
        }
        false
    }

    /// Places a box by means of its anchor: where its own values put it, or
    /// else where the first of its fallbacks does in which it does not
    /// overflow.
    fn place_anchored(
        &self,
        out: &crate::fragment::Out,
        area: Bounds,
        holder_fragment: &Fragment,
        holder: BoxId,
    ) -> Child {
        let style = self.style(out.id);
        let axes = holder_fragment.axes;
        let context = Context {
            tree: self.tree,
            page: self.page,
            holder: holder_fragment,
            id: out.id,
            area,
            axes,
            position_anchor: None,
        };
        let placings = Placing::of(style, axes).with_fallbacks(style, axes);
        let mut tried: Vec<_> = placings
            .iter()
            .map(|(entry, placing)| (*entry, placing.resolve(&context, style)))
            .collect();
        let is_width = match style.word(Property::POSITION_TRY_ORDER) {
            Word::MOST_WIDTH => Some(true),
            Word::MOST_HEIGHT => Some(false),
            Word::MOST_BLOCK_SIZE => Some(Axes::of(style).is_vertical),
            Word::MOST_INLINE_SIZE => Some(!Axes::of(style).is_vertical),
            _ => None,
        };
        if let Some(is_width) = is_width {
            tried.sort_by_key(|(_, own)| {
                let (size, one, other) = if is_width {
                    (own.area.size.width, own.inset.left, own.inset.right)
                } else {
                    (own.area.size.height, own.inset.top, own.inset.bottom)
                };
                std::cmp::Reverse(size - one.unwrap_or_default() - other.unwrap_or_default())
            });
        }
        let has_fallbacks = !style.get(Property::POSITION_TRY_FALLBACKS).is(Word::NONE);
        let own_node = &self.tree[out.id];
        let last = own_node
            .node
            .filter(|_| has_fallbacks)
            .and_then(|node| self.page.last_option(node, own_node.pseudo))
            .filter(|last| last.counts(style, axes))
            .map_or(0, |last| last.entry);
        let kept = tried.iter().find(|(entry, _)| *entry == last);
        let kept = kept.map_or(0, |(entry, _)| *entry);
        if is_width.is_none()
            && let Some(at) = tried.iter().position(|(entry, _)| *entry == kept)
        {
            tried[..=at].rotate_right(1);
        }
        let mut fallen = None;
        let mut chosen = None;
        for (entry, own) in &tried {
            let mut child = self.place_out(out, own.area, axes, holder, Some(own), None);
            let (at, size) = (child.at - own.area.at, child.fragment.size);
            let margin = child.fragment.margin;
            let inset = |side: Option<Len>| side.unwrap_or_default();
            let fits = at.x - margin.left >= inset(own.inset.left)
                && at.y - margin.top >= inset(own.inset.top)
                && at.x + size.width + margin.right <= own.area.size.width - inset(own.inset.right)
                && at.y + size.height + margin.bottom
                    <= own.area.size.height - inset(own.inset.bottom);
            if fits || tried.len() == 1 {
                if context.hides(style, fits) {
                    Rc::make_mut(&mut child.fragment).is_hidden = true;
                }
                chosen = Some((*entry, child));
                break;
            }
            if *entry == kept {
                fallen = Some((*entry, child));
            }
        }
        let (entry, child) = chosen.unwrap_or_else(|| {
            let (entry, mut child) = fallen.expect("the kept option is tried");
            if context.hides(style, false) {
                Rc::make_mut(&mut child.fragment).is_hidden = true;
            }
            (entry, child)
        });
        if has_fallbacks || style.get(Property::CONTAINER_TYPE).word() != Some(Word::NORMAL) {
            let choice = Choice::new(entry, style, axes);
            self.chosen.borrow_mut().insert(out.id.0, choice);
        }
        child
    }

    /// Returns which place along the lines of the box around it something has that
    /// is not placed along them. `usual` is where it is if it does not say.
    pub fn static_word(&self, child: BoxId, usual: Word, around: Axes) -> Word {
        let place = align::read(self.style(child).get(Property::JUSTIFY_SELF));
        match place.word {
            Word::AUTO | Word::NORMAL | Word::STRETCH => usual,
            Word::ANCHOR_CENTER => Word::CENTER,
            Word::FLEX_END => Word::END,
            Word::BASELINE if place.is_last => Word::END,
            Word::SELF_START | Word::SELF_END => {
                let is_against = around.is_against(self.axes(child), true);
                if is_against == (place.word == Word::SELF_START) {
                    Word::END
                } else {
                    Word::START
                }
            }
            Word::CENTER | Word::END | Word::LEFT | Word::RIGHT => place.word,
            _ => Word::START,
        }
    }

    /// Returns which edge across the lines of the box around it is where
    /// something would be that is not placed across them.
    pub fn static_side(&self, id: BoxId, child: BoxId) -> Edge {
        let place = align::read(self.style(child).get(Property::ALIGN_SELF));
        let is_against = self.axes(id).is_against(self.axes(child), false);
        match place.word {
            Word::CENTER | Word::ANCHOR_CENTER => Edge::Center,
            Word::END | Word::FLEX_END => Edge::End,
            Word::BASELINE if place.is_last => Edge::End,
            Word::SELF_START if is_against => Edge::End,
            Word::SELF_END if !is_against => Edge::End,
            _ => Edge::Start,
        }
    }

    /// Lays out something that is placed in a rectangle. `anchored` has what
    /// its values come to if it is placed by means of an anchor. `pages` tells
    /// where columns or pages end in the box that holds it, and how large that
    /// is.
    fn place_out(
        &self,
        out: &crate::fragment::Out,
        area: Bounds,
        around: Axes,
        holder: BoxId,
        anchored: Option<&Resolved>,
        pages: Option<(&Pages, Size)>,
    ) -> Child {
        let id = out.id;
        let axes = self.axes(id);
        let style = self.style(id);
        let own = &self.tree[id];
        let whole = |side: usize| {
            if side % 2 == 1 {
                area.size.width
            } else {
                area.size.height
            }
        };
        let inset = anchored.map_or_else(
            || Sides::from_fn(|side| length(style.get(INSETS[side]), Some(whole(side)))),
            |own| own.inset,
        );
        let around_axes = Axes::of(self.style(holder));
        let inset = Sides::from_fn(|side| {
            let across = if side % 2 == 1 { 3 } else { 0 };
            let is_weaker = (side == across) == around_axes.is_reversed_on(across == 3);
            match (inset[side], inset[(side + 2) % 4]) {
                (Some(_), Some(other)) if is_weaker => {
                    inset[side].map(|own| own.min(whole(side) - other))
                }
                _ => inset[side],
            }
        });
        let base = around.size(area.size).inline;
        let page = Axes::default();
        let given = anchored.map_or_else(
            || page.from_edges(&self.margins(id, page, Some(base))),
            |own| own.margin,
        );
        let margin = Sides::from_fn(|side| given[side].unwrap_or_default());
        let spot = out.at - area.at;
        let edges = physical_edges(out.edges, out.axes);
        let room = |first: usize, last: usize, spot: Len, edge: Edge| {
            let size = whole(first);
            match (inset[first], inset[last]) {
                (None, None) => match edge {
                    Edge::Start => size - spot,
                    Edge::End => spot,
                    Edge::Center => spot.min(size - spot) + spot.min(size - spot),
                },
                (one, other) => size - one.unwrap_or_default() - other.unwrap_or_default(),
            }
        };
        let room = Size::new(
            room(3, 1, spot.x, edges.inline),
            room(0, 2, spot.y, edges.block),
        );
        let has_both = |first: usize, last: usize| inset[first].is_some() && inset[last].is_some();
        let (across, down) = (has_both(3, 1), has_both(0, 2));
        let logical_room = axes.size(room);
        let whole_size = axes.size(area.size);
        let (stretches_inline, stretches_block) = if axes.is_vertical {
            (down, across)
        } else {
            (across, down)
        };
        let align = |is_x: bool| {
            let property = if is_x == around.is_vertical {
                Property::ALIGN_SELF
            } else {
                Property::JUSTIFY_SELF
            };
            align::read(style.get(property))
        };
        let (align_x, align_y) = anchored.map_or_else(
            || (align(true), align(false)),
            |own| (own.align[0], own.align[1]),
        );
        let (align_inline, align_block) = if axes.is_vertical {
            (align_y.word, align_x.word)
        } else {
            (align_x.word, align_y.word)
        };
        let is_apart = own.is_replaced() || own.control.is_some();
        let fills = |word: Word| {
            word == Word::STRETCH || matches!(word, Word::AUTO | Word::NORMAL) && !is_apart
        };
        let stretches_inline = stretches_inline && fills(align_inline);
        let mut space = Space::of(logical_room.inline, Some(logical_room.block));
        space.percent = Logical::new(Some(whole_size.inline), Some(whole_size.block));
        space.base = Some(base);
        space.is_tight = !stretches_inline;
        space.is_definite = true;
        let ((inline_name, ..), (block_name, ..)) = size_names(axes);
        let frame = self.frame(id, space.base);
        let margins = axes.edges(&margin);
        if stretches_inline
            && align_inline == Word::STRETCH
            && style.get(inline_name).is(Word::AUTO)
        {
            let inline = (logical_room.inline - margins.inline()).max(frame.inline());
            let (min, max) = self.inline_limits(id, &space, &frame, inline);
            space.fixed.inline = Some(max.map_or(inline, |max| inline.min(max)).max(min));
        }
        let is_table = matches!(own.kind, Kind::Table);
        let is_inline_led = self.asked_ratio(id).is_some()
            && (stretches_inline || !style.get(inline_name).is(Word::AUTO));
        if stretches_block
            && style.get(block_name).is(Word::AUTO)
            && fills(align_block)
            && (align_block == Word::STRETCH || !is_inline_led && !is_table)
        {
            let block = (logical_room.block - margins.block()).max(frame.block());
            let (min, max) = self.block_limits(id, &space, &frame, block);
            space.fixed.block = Some(max.map_or(block, |max| block.min(max)).max(min));
        }
        if let Some(own) = anchored {
            let [width, height] = own.size;
            let edges = |size: Option<Len>, frame: Len| {
                size.map(|size| {
                    if style.get(Property::BOX_SIZING).is(Word::BORDER_BOX) {
                        size.max(frame)
                    } else {
                        size + frame
                    }
                })
            };
            let (across_frame, down_frame) = if axes.is_vertical {
                (frame.block(), frame.inline())
            } else {
                (frame.inline(), frame.block())
            };
            let width = edges(width, across_frame);
            let height = edges(height, down_frame);
            let (inline, block) = if axes.is_vertical {
                (height, width)
            } else {
                (width, height)
            };
            space.fixed.inline = inline.or(space.fixed.inline);
            space.fixed.block = block.or(space.fixed.block);
        }
        let mut fragment = self.layout(id, &space);
        if let Some(own) = anchored {
            let [width, height] = own.limits;
            let extra = |frame: Len| {
                if style.get(Property::BOX_SIZING).is(Word::BORDER_BOX) {
                    Len::ZERO
                } else {
                    frame
                }
            };
            let frames = if axes.is_vertical {
                (frame.block(), frame.inline())
            } else {
                (frame.inline(), frame.block())
            };
            let held = |size: Len, [min, max]: [Option<Len>; 2], frame: Len| {
                let most = max.map_or(size, |max| size.min(max + extra(frame)));
                let least = min.map_or(most, |min| most.max(min + extra(frame)));
                (least != size).then_some(least)
            };
            let width = held(fragment.size.width, width, frames.0);
            let height = held(fragment.size.height, height, frames.1);
            let (inline, block) = if axes.is_vertical {
                (height, width)
            } else {
                (width, height)
            };
            if inline.is_some() || block.is_some() {
                space.fixed.inline = inline.or(space.fixed.inline);
                space.fixed.block = block.or(space.fixed.block);
                fragment = self.layout(id, &space);
            }
        }
        let size = fragment.size;
        let holder_axes = Axes::of(self.style(holder));
        let solve = |is_x: bool, size: Len, spot: Len, edge: Edge, align: Placement| {
            let (first, last) = if is_x { (3, 1) } else { (0, 2) };
            let is_reversed = holder_axes.is_reversed_on(is_x);
            let all = whole(first);
            let center = anchored
                .and_then(|own| own.center)
                .filter(|_| align.word == Word::ANCHOR_CENTER);
            if let (Some(center), (Some(one), Some(other))) = (center, (inset[first], inset[last]))
            {
                let outer = size + margin[first] + margin[last];
                let middle = if is_x {
                    center.x - area.at.x
                } else {
                    center.y - area.at.y
                };
                let most = all - other - outer;
                let mut at = middle - outer.half();
                if most >= one {
                    at = at.max(one).min(most);
                } else if outer <= all {
                    at = at.max(Len::ZERO).min(all - outer);
                } else {
                    at = if is_reversed { all - outer } else { Len::ZERO };
                }
                return at + margin[first];
            }
            let (one, other) = match (inset[first], inset[last]) {
                (None, None) => {
                    return match edge {
                        Edge::Start => spot + margin[first],
                        Edge::End => spot - size - margin[last],
                        Edge::Center => {
                            spot - (size + margin[first] + margin[last]).half() + margin[first]
                        }
                    };
                }
                (Some(one), None) => return one + margin[first],
                (None, Some(other)) => return all - other - margin[last] - size,
                (Some(one), Some(other)) => (one, other),
            };
            let outer = size + margin[first] + margin[last];
            let free = all - one - other - outer;
            let start = one + margin[first];
            let spill = |side: usize| {
                anchored.map_or(Len::ZERO, |own| {
                    let size_along = if is_x {
                        Property::WIDTH
                    } else {
                        Property::HEIGHT
                    };
                    let is_scrolled_to = own.is_area
                        && (side == first) == is_reversed
                        && (holder == BoxId::VIEW || self.scrolls_along(holder, size_along));
                    if is_scrolled_to {
                        whole(first) + size
                    } else {
                        own.spill[side]
                    }
                })
            };
            let insets = (one + spill(first), other + spill(last));
            match (given[first], given[last]) {
                (None, None) if free >= Len::ZERO || is_x == around_axes.is_vertical => {
                    return start + free.half();
                }
                (None, None) if is_reversed => return start + free,
                (None, None) | (Some(_), None) => return start,
                (None, Some(_)) => return start + free,
                _ => {}
            }
            let is_own_reversed = axes.is_reversed_on(is_x);
            let is_forced = align.is_safe == Some(true) && free < Len::ZERO;
            let at_end = match align.word {
                _ if is_forced => is_reversed,
                Word::CENTER | Word::ANCHOR_CENTER => {
                    return start + kept(free.half(), free, insets, align, is_reversed);
                }
                Word::END | Word::FLEX_END => !is_reversed,
                Word::SELF_START => is_own_reversed,
                Word::SELF_END => !is_own_reversed,
                Word::BASELINE => align.is_last != is_reversed,
                Word::LEFT | Word::RIGHT if is_x != around.is_vertical => {
                    (align.word == Word::RIGHT) != (!is_x && around.is_rising)
                }
                _ => is_reversed,
            };
            let shift = if at_end { free } else { Len::ZERO };
            if matches!(align.word, Word::AUTO | Word::NORMAL | Word::STRETCH) && !is_forced {
                return start + shift;
            }
            start + kept(shift, free, insets, align, is_reversed)
        };
        let x = solve(true, size.width, spot.x, edges.inline, align_x);
        let y = solve(false, size.height, spot.y, edges.block, align_y);
        let mut child = Child {
            at: area.at + Offset::new(x, y),
            moved: Offset::default(),
            is_hidden: false,
            fragment,
        };
        if let Some((pages, outer)) = pages {
            let place = around.logical(child.at, size, outer);
            space.pages = self.pages_of(id, around, pages, place.block);
            if space.pages.is_some() {
                child.fragment = self.layout(id, &space);
                let place = around.offset(place, child.fragment.size, outer);
                child.at = place;
            }
        }
        child
    }
}

/// Returns how far something that is aligned is moved so that it does not stick
/// out of the box around it more than it must. `free` is the room that is left
/// between `insets`.
fn kept(shift: Len, free: Len, insets: (Len, Len), align: Placement, is_reversed: bool) -> Len {
    if align.is_safe == Some(false) || free >= Len::ZERO {
        return shift;
    }
    let least = Len::ZERO.min(-insets.0);
    let most = free + insets.1.max(Len::ZERO);
    if is_reversed {
        shift.max(least).min(most)
    } else {
        shift.min(most).max(least)
    }
}

/// Reports whether a new column or page is asked for.
pub fn is_forced(word: Word) -> bool {
    matches!(
        word,
        Word::ALWAYS | Word::ALL | Word::PAGE | Word::COLUMN | Word::LEFT | Word::RIGHT
    )
}

/// Returns where something would be in a line that is empty otherwise, and
/// which of its edges is there.
pub fn static_edge(align: Word, axes: Axes, room: &Room) -> (Len, Edge) {
    let at_end = match align {
        Word::CENTER | Word::WEBKIT_CENTER => {
            return (room.left + room.width.half(), Edge::Center);
        }
        Word::RIGHT | Word::WEBKIT_RIGHT => true,
        Word::LEFT | Word::WEBKIT_LEFT => false,
        Word::END => !axes.is_reversed,
        _ => axes.is_reversed,
    };
    if at_end {
        (room.left + room.width, Edge::End)
    } else {
        (room.left, Edge::Start)
    }
}

/// Returns the edges across and down the page for those along lines.
fn physical_edges(edges: Logical<Edge>, axes: Axes) -> Logical<Edge> {
    let turn = |edge: Edge, is_turned: bool| match edge {
        Edge::Start if is_turned => Edge::End,
        Edge::End if is_turned => Edge::Start,
        other => other,
    };
    if !axes.is_vertical {
        return edges;
    }
    Logical {
        inline: turn(edges.block, axes.is_flipped),
        block: turn(edges.inline, axes.is_rising),
    }
}

/// The parts found of an element in lines, and of blocks that part it.
#[derive(Default)]
struct InlineParts {
    /// How many lines and parting blocks came before the one looked at.
    line: usize,
    /// The rectangle around the parts in the first line with any, by its
    /// number.
    first: Option<(usize, Bounds)>,
    /// The same for the last line with any.
    last: Option<(usize, Bounds)>,
    /// The rectangle around all of them and the parting blocks.
    all: Option<Bounds>,
}

impl InlineParts {
    /// Adds the rectangle of a part of the element, or of a block that parts
    /// it.
    fn add(&mut self, own: Bounds, is_part: bool) {
        self.all = Some(self.all.map_or(own, |all| all.joined(&own)));
        if !is_part {
            self.line += 1;
            return;
        }
        let line = self.line;
        let joined = |known: Option<(usize, Bounds)>| match known {
            Some((number, all)) if number == line => (number, all.joined(&own)),
            _ => (line, own),
        };
        if self.first.is_none_or(|(number, _)| number == line) {
            self.first = Some(joined(self.first));
        }
        let is_empty = own.size.width == Len::ZERO || own.size.height == Len::ZERO;
        if !is_empty || self.last.is_none_or(|(number, _)| number == line) {
            self.last = Some(joined(self.last));
        }
    }

    /// Returns the rectangles of the first and last lines and the one around
    /// all, if anything was found. Where only blocks were, they stand for the
    /// lines.
    fn ends(&self) -> Option<[Bounds; 3]> {
        let all = self.all?;
        let first = self.first.map_or(all, |(_, own)| own);
        let last = self.last.map_or(all, |(_, own)| own);
        Some([first, last, all])
    }
}

/// Returns the rectangle from where the parts of an element in the first line
/// start to where those in the last one end, and as far across lines as all of
/// them go. `starts` are the sides, clockwise from the top, that lines and
/// that blocks start at.
fn between_parts([first, last, all]: [Bounds; 3], starts: [usize; 2], is_vertical: bool) -> Bounds {
    let [across, down] = match is_vertical {
        true => [all, last],
        false => [last, all],
    };
    let (left, right) = if starts.contains(&1) {
        (across.at.x, first.right())
    } else {
        (first.at.x, across.right())
    };
    let (top, bottom) = if starts.contains(&2) {
        (down.at.y, first.bottom())
    } else {
        (first.at.y, down.bottom())
    };
    let size = Size::new((right - left).or_zero(), (bottom - top).or_zero());
    Bounds::new(Offset::new(left, top), size)
}

/// Finds the parts of an element in lines, inside their borders. Blocks that
/// the function beside the element finds to part it only count across lines.
fn find_inline(
    fragment: &Fragment,
    (wanted, holds): (BoxId, &dyn Fn(&Fragment) -> bool),
    at: Offset,
    finds_hidden: bool,
    found: &mut InlineParts,
) {
    for child in &fragment.children {
        if child.is_hidden && !finds_hidden {
            continue;
        }
        let place = at + child.place();
        let is_part = child.fragment.id == wanted
            && matches!(child.fragment.shape, crate::fragment::Shape::Inline(..));
        if is_part || holds(&child.fragment) {
            let mut own = child.fragment.padding_box().moved(place);
            if !is_part {
                own = Bounds::new(place, fragment.axes.across(child.fragment.size));
            }
            found.add(own, is_part);
            continue;
        }
        if matches!(child.fragment.shape, crate::fragment::Shape::Line(_)) {
            found.line += 1;
        }
        if !matches!(child.fragment.shape, crate::fragment::Shape::Text(_)) {
            find_inline(&child.fragment, (wanted, holds), place, finds_hidden, found);
        }
    }
}
