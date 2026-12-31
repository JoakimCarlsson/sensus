//! Cutting what was laid out in one strip where its columns end.

use crate::engine::Engine;
use crate::fragment::{Child, Edge, Extra, Fragment, Part, Shape};
use crate::geometry::{Axes, Bounds, Edges, Len, Logical, Offset, Size};
use crate::tree::{Kind, flag};
use css::{Property, Word};
use std::rc::Rc;

/// The part of a strip a column shows.
#[derive(Clone, Copy)]
pub struct Window {
    /// Where it starts.
    pub from: Len,
    /// Where it ends.
    pub to: Len,
    /// Whether what starts right where it ends is in it.
    pub is_closed: bool,
}

/// Which part of the box around something is cut out.
#[derive(Clone, Copy, PartialEq)]
pub enum Around {
    /// The one it starts in. What sticks out above it is in this one, too.
    First,
    /// One further down.
    Later,
    /// One before it starts, which only shows what is placed out of the flow.
    Earlier,
}

/// Returns the size and the place across lines of all that can be seen of a
/// fragment: where that starts and ends, from the start of the fragment. If
/// something in it is turned, all places count.
pub fn seen(fragment: &Fragment, axes: Axes) -> (Len, Len) {
    if fragment.is_turned {
        return (-Len::MAX, Len::MAX);
    }
    let place = axes.logical(fragment.spill.at, fragment.spill.size, fragment.size);
    let size = axes.size(fragment.spill.size);
    (place.block, place.block + size.block)
}

/// Returns the part of the rows of a table that is between two places of the
/// table, whose size is `whole`, seen from the first of them.
fn cut_grid(grid: &Bounds, whole: Size, (from, to): (Len, Len), axes: Axes) -> Bounds {
    let place = axes.logical(grid.at, grid.size, whole);
    let size = axes.size(grid.size);
    let first = place.block.max(from).min(to);
    let last = (place.block + size.block).min(to).max(first);
    let part = axes.physical(Logical::new(axes.size(whole).inline, to - from));
    let made = axes.physical(Logical::new(size.inline, last - first));
    let at = Logical::new(place.inline, first - from);
    Bounds::new(axes.offset(at, made, part), made)
}

impl Engine<'_> {
    /// Returns the part of a fragment in a window, with where it starts in the
    /// strip. `at` is where the fragment starts. What must not be cut is in the
    /// part where it starts.
    pub fn slice(
        &self,
        child: &Rc<Fragment>,
        at: Len,
        window: Window,
        around: Around,
        axes: Axes,
    ) -> Option<(Len, Rc<Fragment>)> {
        let Window {
            from,
            to,
            is_closed,
        } = window;
        let is_before = |at: Len| at < to || is_closed && at == to;
        let own = &self.tree[child.id];
        let is_block = matches!(child.shape, Shape::Block);
        let around = if is_block && own.is(flag::OUT) {
            Around::Later
        } else {
            around
        };
        let size = child.logical(axes);
        let end = at + size.block;
        let is_raised = size.block == Len::ZERO && self.is_raised(child, axes);
        let starts = match around {
            Around::First => is_before(at),
            Around::Later if is_raised => at > from && at <= to,
            Around::Later => at >= from && is_before(at),
            Around::Earlier => false,
        };
        let is_whole = !is_block
            || self.is_monolithic(child.id, axes)
            || child.children.is_empty() && axes.size(child.padding_box().size).block == Len::ZERO;
        if starts {
            let fits = end <= to && !self.reaches(child, at, to, axes);
            if is_whole || fits && !self.rises(child, at, from, axes) {
                return Some((at, child.clone()));
            }
        } else if is_whole && !(is_block && self.rises(child, at, to, axes)) {
            return None;
        }
        let inner = if starts {
            Around::First
        } else if around == Around::Earlier || at >= to {
            Around::Earlier
        } else {
            Around::Later
        };
        let is_gone = match inner {
            Around::First => false,
            Around::Later => end <= from && !self.reaches(child, at, from, axes),
            Around::Earlier => !self.rises(child, at, to, axes),
        };
        if is_gone {
            return None;
        }
        let start = match inner {
            Around::First => at,
            Around::Later => from,
            Around::Earlier => to,
        };
        let stop = end.min(to).max(start);
        Some((
            start,
            self.cut_out(child, (at, start, stop), window, inner, axes),
        ))
    }

    /// Makes the part of a fragment at a place in a strip from `start` to `stop`.
    fn cut_out(
        &self,
        child: &Rc<Fragment>,
        (at, start, stop): (Len, Len, Len),
        window: Window,
        inner: Around,
        axes: Axes,
    ) -> Rc<Fragment> {
        let Window {
            from,
            to,
            is_closed,
        } = window;
        let size = child.logical(axes);
        let end = at + size.block;
        let has_more = end > to && inner != Around::Earlier;
        let is_past = inner == Around::Earlier || inner == Around::Later && end <= from;
        let mut border = axes.edges(&child.border);
        let mut padding = axes.edges(&child.padding);
        let is_cloned = !is_past
            && self.tree[child.id]
                .style
                .word(Property::BOX_DECORATION_BREAK)
                == Word::CLONE;
        let (mut inner_from, mut inner_to) = (from, to);
        let place = |start: Len, stop: Len| {
            let whole = axes.physical(size);
            let part = axes.physical(Logical::new(size.inline, stop - start));
            axes.offset(Logical::new(Len::ZERO, start - at), part, whole)
        };
        let mut made = child.empty_copy();
        made.size = axes.physical(Logical::new(size.inline, stop - start));
        if is_past {
            let none = Edges::default();
            (border.start, border.end) = (none.start, none.end);
            (padding.start, padding.end) = (none.start, none.end);
        } else if !is_cloned && (inner == Around::Later || has_more) {
            made.part = Some(Box::new(child.part_at(place(start, stop))));
        }
        if inner != Around::First {
            if is_cloned {
                inner_from += border.start + padding.start;
            } else {
                (border.start, padding.start) = Default::default();
            }
            made.baseline = None;
        }
        if has_more {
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
                (inner != Around::First).then(|| inner_from - at),
                (inner != Around::Earlier).then(|| inner_to - at),
            );
        }
        if let Some(Extra::Table(grid, _)) = made.extra.as_deref_mut() {
            *grid = cut_grid(grid, child.size, (start - at, stop - at), axes);
        }
        let shown = Window {
            from: inner_from,
            to: inner_to,
            is_closed,
        };
        for own in &child.children {
            let place = axes.logical(own.at, own.fragment.size, child.size);
            let top = at + place.block;
            let Some((from, part)) = self.slice(&own.fragment, top, shown, inner, axes) else {
                continue;
            };
            let place = Logical::new(place.inline, from - start);
            made.children.push(Child {
                at: axes.offset(place, part.size, made.size),
                moved: own.moved,
                fragment: part,
                is_hidden: own.is_hidden,
            });
        }
        let is_before = |spot: Len| spot < to || is_closed && spot == to;
        for out in &child.outs {
            let place = axes.logical(out.at, Default::default(), child.size);
            let down = at + place.block;
            let is_start = out.edges.block == Edge::Start;
            let spot = if is_start { down } else { down - Len::STEP };
            let is_here = match inner {
                Around::First => is_before(spot),
                Around::Later => spot >= from && is_before(spot),
                Around::Earlier => false,
            };
            if is_here {
                let mut out = out.clone();
                let place = Logical::new(place.inline, down - start);
                out.at = axes.offset(place, Default::default(), made.size);
                made.outs.push(out);
            }
        }
        let mut spill = Bounds::new(Offset::default(), made.size);
        for own in made.children.iter().filter(|own| !own.is_hidden) {
            if !self.hides_spill(&own.fragment) {
                spill = spill.joined(&own.fragment.spill.moved(own.place()));
            }
        }
        made.spill = spill;
        if inner != Around::First || has_more {
            self.find_baselines(&mut made, axes);
        }
        Rc::new(made)
    }

    /// Finds the first and last base lines of a part of a block whose own ones are
    /// in other parts.
    fn find_baselines(&self, made: &mut Fragment, axes: Axes) {
        if !matches!(self.tree[made.id].kind, Kind::Block) {
            return;
        }
        let line = |child: &Child, own: Option<Len>| {
            let is_out = self.tree[child.fragment.id].is(flag::OUT | flag::FLOATS);
            let place = axes.logical(child.at, child.fragment.size, made.size);
            own.filter(|_| !is_out).map(|own| place.block + own)
        };
        let mut children = made.children.iter();
        let first = children.find_map(|child| line(child, child.fragment.baseline));
        let mut children = made.children.iter().rev();
        let last = children.find_map(|child| {
            let own = child.fragment.last_baseline;
            line(child, own.or(child.fragment.baseline))
        });
        made.baseline = made.baseline.or(first);
        made.last_baseline = made.last_baseline.or(last);
    }

    /// Reports whether something in a fragment that starts at a place starts or
    /// ends after another place, even outside of the fragment, and can be seen
    /// there.
    fn reaches(&self, fragment: &Fragment, at: Len, limit: Len, axes: Axes) -> bool {
        if !matches!(fragment.shape, Shape::Block)
            || self.hides_spill(fragment)
            || at + seen(fragment, axes).1 <= limit
        {
            return false;
        }
        fragment.children.iter().any(|child| {
            let place = axes.logical(child.at, child.fragment.size, fragment.size);
            let at = at + place.block;
            let size = child.fragment.logical(axes).block;
            size > Len::ZERO && (at >= limit || at + size > limit)
                || self.reaches(&child.fragment, at, limit, axes)
        })
    }

    /// Reports whether something in a fragment that is placed out of the flow
    /// starts before a place.
    fn rises(&self, fragment: &Fragment, at: Len, limit: Len, axes: Axes) -> bool {
        if !matches!(fragment.shape, Shape::Block)
            || self.hides_spill(fragment)
            || at + seen(fragment, axes).0 >= limit
        {
            return false;
        }
        fragment.children.iter().any(|child| {
            let place = axes.logical(child.at, child.fragment.size, fragment.size);
            let at = at + place.block;
            at < limit && self.tree[child.fragment.id].is(flag::OUT)
                || self.rises(&child.fragment, at, limit, axes)
        })
    }

    /// Reports whether all that can be seen of a fragment without a height is
    /// above it.
    fn is_raised(&self, fragment: &Fragment, axes: Axes) -> bool {
        let (start, end) = seen(fragment, axes);
        start < Len::ZERO && end <= Len::ZERO
    }
}

impl Fragment {
    /// Returns a copy without what is in it.
    fn empty_copy(&self) -> Fragment {
        Fragment {
            children: Vec::new(),
            outs: Vec::new(),
            part: None,
            is_hidden: self.is_hidden,
            is_turned: self.is_turned,
            extra: self.extra.clone(),
            ..Fragment::new(self.id, self.shape.clone(), self.size, self.axes)
        }
        .with_edges(self)
    }

    /// Returns it with the margin and the base lines of another one.
    fn with_edges(mut self, other: &Fragment) -> Fragment {
        self.margin = other.margin;
        self.baseline = other.baseline;
        self.last_baseline = other.last_baseline;
        self
    }

    /// Returns what a part of it at a place has to know about the whole, which
    /// of a table is what is not a caption.
    fn part_at(&self, at: Offset) -> Part {
        match &self.part {
            Some(own) => Part {
                at: own.at + at,
                ..**own
            },
            None => {
                let own = crate::shape::border_box(self);
                Part {
                    at: at - own.at,
                    size: own.size,
                    border: self.border,
                    padding: self.padding,
                }
            }
        }
    }
}
