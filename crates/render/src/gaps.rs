//! Paints the lines in the gaps of grids, flexible boxes and columns.

use crate::painter::Painter;
use css::style::Style;
use css::value::Value;
use css::{Property, Word};
use layout::fragment::Fragment;
use layout::gaps::{Container, Gap, Gaps, Joint, Stretch};
use layout::geometry::{Len, Logical, Size};
use paint::{Matrix, Point};

/// The properties of the lines in the gaps of one direction.
struct Names {
    /// Their widths.
    width: Property,
    /// How they look.
    style: Property,
    /// Their colours.
    color: Property,
    /// Where they are broken.
    breaks: Property,
    /// Next to what they are drawn.
    visibility: Property,
    /// How far they are kept from their ends where nothing joins them: at the
    /// start and at the end.
    cap: [Property; 2],
    /// The same where lines join them.
    junction: [Property; 2],
}

/// The properties of the lines between columns.
const COLUMNS: Names = Names {
    width: Property::COLUMN_RULE_WIDTH,
    style: Property::COLUMN_RULE_STYLE,
    color: Property::COLUMN_RULE_COLOR,
    breaks: Property::COLUMN_RULE_BREAK,
    visibility: Property::COLUMN_RULE_VISIBILITY_ITEMS,
    cap: [
        Property::COLUMN_RULE_INSET_CAP_START,
        Property::COLUMN_RULE_INSET_CAP_END,
    ],
    junction: [
        Property::COLUMN_RULE_INSET_JUNCTION_START,
        Property::COLUMN_RULE_INSET_JUNCTION_END,
    ],
};

/// The properties of the lines between rows.
const ROWS: Names = Names {
    width: Property::ROW_RULE_WIDTH,
    style: Property::ROW_RULE_STYLE,
    color: Property::ROW_RULE_COLOR,
    breaks: Property::ROW_RULE_BREAK,
    visibility: Property::ROW_RULE_VISIBILITY_ITEMS,
    cap: [
        Property::ROW_RULE_INSET_CAP_START,
        Property::ROW_RULE_INSET_CAP_END,
    ],
    junction: [
        Property::ROW_RULE_INSET_JUNCTION_START,
        Property::ROW_RULE_INSET_JUNCTION_END,
    ],
};

/// Returns the value of a list that a gap gets. Values are used again from the
/// start when there are more gaps. With a repeater of `auto`, what is before
/// it goes to the first gaps, what is after it to the last ones, and it fills
/// those between.
fn assigned(list: &Value, number: usize, count: usize) -> &Value {
    if !matches!(list, Value::List(_) | Value::Function(_)) {
        return list;
    }
    let mut first: Vec<&Value> = Vec::new();
    let mut filling: Vec<&Value> = Vec::new();
    let mut last: Vec<&Value> = Vec::new();
    for value in list.layers().filter_map(<[Value]>::first) {
        match value.as_function().filter(|own| own.name == Word::REPEAT) {
            Some(repeat) => {
                let items = repeat.items.iter().skip(1);
                let values = items.filter(|item| **item != Value::Mark(','));
                match repeat.items.first().and_then(Value::number) {
                    Some(times) => {
                        let into = if filling.is_empty() {
                            &mut first
                        } else {
                            &mut last
                        };
                        for _ in 0..(times as usize).min(count) {
                            into.extend(values.clone());
                        }
                    }
                    None => filling = values.collect(),
                }
            }
            None if filling.is_empty() => first.push(value),
            None => last.push(value),
        }
    }
    let found = if filling.is_empty() {
        first.get(number % first.len().max(1))
    } else if number < first.len() {
        first.get(number)
    } else if number + last.len() >= count {
        last.get((number + last.len()).saturating_sub(count.max(first.len() + last.len())))
    } else {
        filling.get((number - first.len()) % filling.len())
    };
    found.copied().unwrap_or(list)
}

/// Returns the width of the line in a gap, 0 if none is drawn.
fn width_of(style: &Style, names: &Names, number: usize, count: usize) -> Len {
    let look = assigned(style.get(names.style), number, count);
    if look.is(Word::NONE) || look.is(Word::HIDDEN) {
        return Len::ZERO;
    }
    let width = assigned(style.get(names.width), number, count);
    Len::px(width.resolve(0.0).unwrap_or(0.0))
}

/// Returns which of how many gaps one at a place in a list is when values are
/// given out.
fn turn(gaps: &[Gap], number: usize) -> (usize, usize) {
    gaps[number].turn.unwrap_or((number, gaps.len()))
}

/// Reports whether a line is drawn along a stretch.
fn is_shown(stretch: &Stretch, visibility: Word) -> bool {
    match visibility {
        Word::AROUND => stretch.before || stretch.after || stretch.is_near,
        Word::BETWEEN => stretch.before && stretch.after,
        _ => true,
    }
}

/// What the lines of one direction are drawn by.
struct Direction<'a> {
    /// Their properties.
    names: &'static Names,
    /// The style of the box.
    style: &'a Style,
    /// The kind of box.
    container: Container,
    /// The gaps that cross them.
    crossing: &'a [Gap],
    /// The properties of the lines that cross them.
    crossing_names: &'static Names,
    /// Where they are broken.
    breaks: Word,
    /// Next to what they are drawn.
    visibility: Word,
    /// Next to what those that cross are drawn.
    crossing_visibility: Word,
    /// The part of the box that is seen along them.
    seen: (Len, Len),
}

impl<'a> Direction<'a> {
    /// Reads how the lines between columns or between rows are drawn.
    fn new(style: &'a Style, gaps: &'a Gaps, is_column: bool) -> Self {
        let (names, crossing_names, crossing) = if is_column {
            (&COLUMNS, &ROWS, &gaps.rows)
        } else {
            (&ROWS, &COLUMNS, &gaps.columns)
        };
        let visibility = |names: &Names, is_column: bool| match style.word(names.visibility) {
            Word::NORMAL if gaps.container == Container::Columns && is_column => Word::BETWEEN,
            other => other,
        };
        let breaks = match style.word(names.breaks) {
            Word::NORMAL if gaps.container == Container::Columns => match is_column {
                true => Word::INTERSECTION,
                false => Word::NONE,
            },
            other => other,
        };
        Direction {
            names,
            style,
            container: gaps.container,
            crossing,
            crossing_names,
            breaks,
            visibility: visibility(names, is_column),
            crossing_visibility: visibility(crossing_names, !is_column),
            seen: if is_column { gaps.seen } else { Gaps::WHOLE },
        }
    }

    /// Reports whether a line can start with a stretch of a gap.
    fn can_start(&self, gap: &Gap, at: usize) -> bool {
        let stretch = &gap.stretches[at];
        is_shown(stretch, self.visibility) && (self.breaks == Word::NONE || !stretch.is_blocked)
    }

    /// Reports whether a line of the gap with a number goes on past a joint.
    fn goes_on(&self, gap: &Gap, number: usize, at: usize) -> bool {
        let stretch = &gap.stretches[at];
        if !is_shown(stretch, self.visibility) {
            return false;
        }
        match self.breaks {
            Word::NONE => true,
            Word::INTERSECTION if self.container == Container::Lanes => {
                !stretch.is_blocked && gap.joints[at].cross.is_none()
            }
            Word::INTERSECTION => {
                self.container == Container::Grid
                    && !stretch.is_blocked
                    && gap.joints[at].cross.is_some_and(|cross| {
                        let mut beside = self.beside(cross, number);
                        beside.all(|stretch| stretch.is_none_or(|own| own.is_blocked))
                    })
            }
            _ => !stretch.is_blocked,
        }
    }

    /// Returns the stretches of the gap `cross` on both sides of the place where
    /// it meets the gap with a number, as far as there are any.
    fn beside(&self, cross: usize, number: usize) -> impl Iterator<Item = Option<&Stretch>> {
        let crossing = &self.crossing[cross];
        let mut joints = crossing.joints.iter();
        let at = joints.position(|joint| joint.cross == Some(number));
        let before = at.and_then(|at| crossing.stretches.get(at.checked_sub(1)?));
        let after = at.and_then(|at| crossing.stretches.get(at));
        [before, after].into_iter()
    }

    /// Reports whether no line joins the one of a gap at a joint.
    fn is_cap(&self, gap: &Gap, number: usize, at: usize) -> bool {
        match (self.container, gap.joints[at].cross) {
            (Container::Grid | Container::Columns, Some(cross)) => !self
                .beside(cross, number)
                .flatten()
                .any(|stretch| !stretch.is_blocked && is_shown(stretch, self.crossing_visibility)),
            (_, cross) => cross.is_none(),
        }
    }

    /// Returns how far the line of a gap is kept from the middle of a joint's
    /// side, at its start or end. `overlap-join` reaches the far side of the
    /// line that crosses.
    fn inset(&self, gap: &Gap, number: usize, at: usize, side: usize) -> Len {
        let joint: &Joint = &gap.joints[at];
        let is_cap = self.is_cap(gap, number, at);
        let names = if is_cap {
            self.names.cap
        } else {
            self.names.junction
        };
        let value = self.style.get(names[side]);
        let space = match (self.container, joint.cross) {
            (Container::Lanes, None) => Len::ZERO,
            _ => joint.far - joint.near,
        };
        if value.is(Word::OVERLAP_JOIN) {
            let widths = [joint.cross, joint.other].into_iter().flatten();
            let widths = widths.map(|cross| {
                let (number, count) = turn(self.crossing, cross);
                width_of(self.style, self.crossing_names, number, count)
            });
            let width = widths.max().filter(|_| !is_cap);
            return width.map_or(Len::ZERO, |width| Len::ZERO - space.half() - width.half());
        }
        Len::px(value.resolve(f64::from(space.to_f32())).unwrap_or(0.0))
    }

    /// Reports whether a line that starts or ends at a joint is cut there with
    /// its box, or before it gets there. In a grid that is so for all of a gap
    /// that meets the cut.
    fn is_cut(&self, joint: &Joint, side: usize) -> bool {
        let is_grid = self.container == Container::Grid;
        match (side, is_grid) {
            (0, true) => joint.near <= self.seen.0,
            (0, false) => joint.far < self.seen.0,
            (_, true) => joint.far >= self.seen.1,
            (_, false) => joint.near > self.seen.1,
        }
    }

    /// Returns how far lines are kept from where the box is cut, at their start
    /// or end.
    fn cap(&self, side: usize) -> Len {
        let value = self.style.get(self.names.cap[side]);
        Len::px(value.resolve(0.0).unwrap_or(0.0))
    }

    /// Returns where the lines of the gap with a number start and end.
    fn segments(&self, gap: &Gap, number: usize) -> Vec<(Len, Len)> {
        let count = gap.stretches.len();
        let mut found = Vec::new();
        let mut start = 0;
        while start < count {
            if !self.can_start(gap, start) {
                start += 1;
                continue;
            }
            let mut end = start + 1;
            while end < count && self.goes_on(gap, number, end) {
                end += 1;
            }
            let (first, last) = (&gap.joints[start], &gap.joints[end]);
            if first.far >= self.seen.1 || last.near <= self.seen.0 {
                start = end;
                continue;
            }
            let is_open = matches!(self.container, Container::Lanes | Container::Flex);
            let mut from = first.far + self.inset(gap, number, start, 0);
            let mut to = last.near - self.inset(gap, number, end, 1);
            if is_open && first.near <= self.seen.0 {
                from = first.far + self.cap(0);
            }
            if is_open && last.far >= self.seen.1 {
                to = last.near - self.cap(1);
            }
            if self.is_cut(first, 0) {
                from = self.seen.0 + self.cap(0);
            }
            if self.is_cut(last, 1) {
                to = self.seen.1 - self.cap(1);
            }
            let is_one = self.container == Container::Flex;
            match found.last_mut() {
                Some((first, last)) if is_one && from < *last => {
                    *first = from.min(*first);
                    *last = to.max(*last);
                }
                _ if to > from => found.push((from, to)),
                _ => {}
            }
            start = end;
        }
        found
    }
}

impl Painter<'_> {
    /// Paints the lines in the gaps of a box.
    pub(crate) fn gap_rules(
        &mut self,
        style: &Style,
        gaps: &Gaps,
        fragment: &Fragment,
        matrix: &Matrix,
    ) {
        let is_column_on_top = style.word(Property::RULE_OVERLAP) == Word::COLUMN_OVER_ROW;
        for is_column in [!is_column_on_top, is_column_on_top] {
            self.rules_of(style, gaps, is_column, fragment, matrix);
        }
    }

    /// Paints the lines between columns or between rows.
    fn rules_of(
        &mut self,
        style: &Style,
        gaps: &Gaps,
        is_column: bool,
        fragment: &Fragment,
        matrix: &Matrix,
    ) {
        let own = if is_column { &gaps.columns } else { &gaps.rows };
        let direction = Direction::new(style, gaps, is_column);
        let axes = fragment.axes;
        let place = |across: Len, along: Len| {
            let (inline, block) = if is_column {
                (across, along)
            } else {
                (along, across)
            };
            let inline = if axes.is_reversed {
                gaps.width - inline
            } else {
                inline
            };
            let at = Logical::new(gaps.origin.inline + inline, gaps.origin.block + block);
            let at = axes.offset(at, Size::default(), fragment.size);
            Point::new(at.x.to_f32(), at.y.to_f32())
        };
        for (number, gap) in own.iter().enumerate() {
            let (place_in, count) = turn(own, number);
            let width = width_of(style, direction.names, place_in, count);
            if width <= Len::ZERO {
                continue;
            }
            let look = assigned(style.get(direction.names.style), place_in, count);
            let look = look.word().unwrap_or(Word::NONE);
            let color = assigned(style.get(direction.names.color), place_in, count);
            let color = style.rgba_of(color).0;
            if !is_column && !gaps.shows_row(gap) {
                continue;
            }
            for (from, to) in direction.segments(gap, number) {
                let (from, to) = (place(gap.at, from), place(gap.at, to));
                let (from, to) = if from.x > to.x || from.y > to.y {
                    (to, from)
                } else {
                    (from, to)
                };
                self.line((from, to), width.to_f32(), look, color, matrix);
            }
        }
    }
}
