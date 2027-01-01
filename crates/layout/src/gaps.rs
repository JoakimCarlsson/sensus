//! Where the gaps of a grid, a flexible box and columns are, and what meets
//! each of them, for the lines that are drawn in them.
//!
//! Places are measured from the start of the content box, along and across
//! lines, whichever way they run.

use crate::geometry::{Len, Logical};
use css::style::Style;
use css::{Property, Word};
use std::ops::Range;

/// The kind of box gaps are in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Container {
    /// A grid.
    Grid,
    /// Lanes items are stacked in.
    Lanes,
    /// A box with flexible items.
    Flex,
    /// A box with columns.
    Columns,
}

/// A place along a gap where it ends or another gap meets it.
#[derive(Clone, Copy, Debug)]
pub struct Joint {
    /// Where the meeting starts along the gap.
    pub near: Len,
    /// Where it ends.
    pub far: Len,
    /// The number of the gap that crosses here.
    pub cross: Option<usize>,
    /// The number of another one that does, from the other side.
    pub other: Option<usize>,
}

/// A gap between two joints.
#[derive(Clone, Copy, Debug)]
pub struct Stretch {
    /// Whether something spans across the gap here.
    pub is_blocked: bool,
    /// Whether there is something on the side before the gap.
    pub before: bool,
    /// Whether there is something on the side after it.
    pub after: bool,
    /// Whether there is something in the lanes on its sides, here or elsewhere.
    pub is_near: bool,
}

/// A stretch with something on both sides.
const OPEN: Stretch = Stretch {
    is_blocked: false,
    before: true,
    after: true,
    is_near: true,
};

/// One gap.
#[derive(Clone, Debug)]
pub struct Gap {
    /// Where its middle is, across the way it runs.
    pub at: Len,
    /// How wide it is.
    pub space: Len,
    /// Its joints, from start to end.
    pub joints: Vec<Joint>,
    /// What is between each joint and the next.
    pub stretches: Vec<Stretch>,
    /// Which of how many gaps it is when values are given out, if that does not
    /// follow from its place in the list.
    pub turn: Option<(usize, usize)>,
}

/// The gaps of a box.
#[derive(Clone, Debug)]
pub struct Gaps {
    /// The kind of box.
    pub container: Container,
    /// Where the content box starts in the box, from its left.
    pub origin: Logical,
    /// The width of the content box along lines.
    pub width: Len,
    /// The gaps between columns, in the order their values are given out.
    pub columns: Vec<Gap>,
    /// The gaps between rows, in the same way.
    pub rows: Vec<Gap>,
    /// The part of the content box that is seen across lines, where nothing is
    /// cut off at its ends.
    pub seen: (Len, Len),
}

impl Gaps {
    /// The part of the content box that is seen if a box is not cut.
    pub const WHOLE: (Len, Len) = (Len(i32::MIN), Len(i32::MAX));

    /// Keeps the gaps of a part of a cut box, which starts `down` in the box.
    /// `from` and `to` are where in the box its content is cut, if it is.
    pub fn cut(&mut self, down: Len, from: Option<Len>, to: Option<Len>) {
        let origin = self.origin.block;
        if let Some(from) = from {
            self.seen.0 = self.seen.0.max(from - origin);
        }
        if let Some(to) = to {
            self.seen.1 = self.seen.1.min(to - origin);
        }
        self.origin.block = origin - down;
    }

    /// Reports whether a gap between rows is in the part of the box that is
    /// seen. One that meets the end of a column or page is not.
    pub fn shows_row(&self, gap: &Gap) -> bool {
        let start = gap.at - gap.space.half();
        start > self.seen.0 && start + gap.space < self.seen.1
    }
}

/// Reports whether a box asks for lines in its gaps.
pub fn has_rules(style: &Style) -> bool {
    !style.get(Property::COLUMN_RULE_STYLE).is(Word::NONE)
        || !style.get(Property::ROW_RULE_STYLE).is(Word::NONE)
}

/// Returns a joint where nothing crosses.
fn end(at: Len) -> Joint {
    Joint {
        near: at,
        far: at,
        cross: None,
        other: None,
    }
}

/// Returns the gaps between tracks `across`, which run over tracks `along`.
/// Tracks are given by where they start and their sizes. `areas` are the
/// tracks each item covers, `across` first.
pub fn between_tracks(
    across: &[(Len, Len)],
    along: &[(Len, Len)],
    areas: &[(Range<usize>, Range<usize>)],
) -> Vec<Gap> {
    let (Some(first), Some(last)) = (along.first(), along.last()) else {
        return Vec::new();
    };
    let mut taken = vec![false; across.len() * along.len()];
    for (own, run) in areas {
        for column in own.clone() {
            for row in run.clone() {
                taken[column * along.len() + row] = true;
            }
        }
    }
    let mut joints = Vec::with_capacity(along.len() + 1);
    joints.push(end(first.0));
    for (number, pair) in along.windows(2).enumerate() {
        joints.push(Joint {
            near: pair[0].0 + pair[0].1,
            far: pair[1].0,
            cross: Some(number),
            other: None,
        });
    }
    joints.push(end(last.0 + last.1));
    across
        .windows(2)
        .enumerate()
        .map(|(number, pair)| {
            let stretches = (0..along.len())
                .map(|row| Stretch {
                    is_blocked: areas.iter().any(|(own, run)| {
                        own.start <= number && own.end >= number + 2 && run.contains(&row)
                    }),
                    before: taken[number * along.len() + row],
                    after: taken[(number + 1) * along.len() + row],
                    is_near: false,
                })
                .collect();
            Gap {
                turn: None,
                at: (pair[0].0 + pair[0].1 + pair[1].0).half(),
                space: pair[1].0 - pair[0].0 - pair[0].1,
                joints: joints.clone(),
                stretches,
            }
        })
        .collect()
}

/// An item in grid lanes.
pub struct Laid {
    /// The lanes it is in.
    pub lanes: Range<usize>,
    /// Where it was put in the direction items are stacked in.
    pub start: Len,
    /// Where it starts and ends there with its margins once it is aligned.
    pub place: (Len, Len),
    /// The lanes some part of it is in.
    pub reached: Range<usize>,
}

/// The items in one of some grid lanes.
struct Lane<'a> {
    /// The items, from start to end.
    items: Vec<&'a Laid>,
    /// Those with a gap before them, which are numbered from `first` on.
    followers: Vec<&'a Laid>,
    /// The number of its first gap among those of all lanes.
    first: usize,
}

/// Returns places without those that overlap others, which are joined to them.
fn joined(places: impl Iterator<Item = (Len, Len)>) -> Vec<(Len, Len)> {
    let mut all: Vec<(Len, Len)> = places.filter(|own| own.1 > own.0).collect();
    all.sort_unstable();
    let mut found: Vec<(Len, Len)> = Vec::with_capacity(all.len());
    for own in all {
        match found.last_mut() {
            Some(last) if own.0 <= last.1 => last.1 = last.1.max(own.1),
            _ => found.push(own),
        }
    }
    found
}

/// Reports whether one of some places, which are in order and do not overlap,
/// has a part between two others.
fn has_part(places: &[(Len, Len)], from: Len, to: Len) -> bool {
    let next = places.partition_point(|own| own.1 <= from);
    places.get(next).is_some_and(|own| own.0 < to)
}

/// Puts the joints of a gap that runs from `from` to `to` in order. Those that
/// overlap become one.
fn in_order(mut all: Vec<Joint>, (from, to): (Len, Len)) -> Vec<Joint> {
    all.sort_unstable_by_key(|joint| (joint.near, std::cmp::Reverse(joint.far)));
    let mut joints = vec![end(from)];
    for mut joint in all {
        if joint.far <= from || joint.near >= to {
            continue;
        }
        joint.near = joint.near.max(from);
        joint.far = joint.far.min(to);
        let is_edge = joint.near == joint.far && joint.cross.is_none();
        let is_only = joints.len() == 1;
        match joints.last_mut() {
            Some(last) if is_edge && joint.near <= last.far => {}
            Some(last) if !is_only && (joint.near < last.far || joint.near == last.near) => {
                last.far = last.far.max(joint.far);
                if last.cross.is_none() {
                    last.cross = joint.cross;
                } else {
                    last.other = joint.cross.or(last.other);
                }
            }
            _ => joints.push(joint),
        }
    }
    joints.push(end(to));
    joints
}

/// Returns the gap between two lanes next to each other, which are `number` and
/// the one after it. `gap` is the space between two items in a lane.
fn beside_lanes(
    pair: &[(Len, Len)],
    sides: &[Lane],
    number: usize,
    gap: Len,
    ends: (Len, Len),
) -> Gap {
    let spans = |item: &&&Laid| item.lanes.contains(&number) && item.lanes.contains(&(number + 1));
    let mut all = Vec::new();
    for side in sides {
        for (at, item) in side.followers.iter().enumerate() {
            all.push(Joint {
                near: item.start - gap,
                far: item.start,
                cross: Some(side.first + at),
                other: None,
            });
        }
        let places = side.items.iter().map(|item| item.place);
        let edges = places.filter(|own| own.1 > own.0);
        all.extend(edges.flat_map(|own| [end(own.0), end(own.1)]));
    }
    let spanning = joined(sides[0].items.iter().filter(spans).map(|item| item.place));
    for own in &spanning {
        for near in [own.0 - gap, own.1] {
            all.push(Joint {
                near,
                far: near + gap,
                cross: None,
                other: None,
            });
        }
    }
    let joints = in_order(all, ends);
    let taken = [0, 1].map(|side: usize| {
        let mut own = sides[side].items.clone();
        own.retain(|item| item.reached.contains(&(number + side)));
        joined(own.iter().map(|item| item.place))
    });
    let is_near = sides.iter().any(|side| !side.items.is_empty());
    let stretches = joints.windows(2).map(|own| {
        let (from, to) = (own[0].far, own[1].near);
        Stretch {
            is_blocked: has_part(&spanning, from, to),
            before: has_part(&taken[0], from, to),
            after: has_part(&taken[1], from, to),
            is_near,
        }
    });
    Gap {
        at: (pair[0].0 + pair[0].1 + pair[1].0).half(),
        space: pair[1].0 - pair[0].0 - pair[0].1,
        stretches: stretches.collect(),
        joints,
        turn: None,
    }
}

/// Returns the gaps between grid lanes, and those between the items in them, of
/// which each lane has its own. `lanes` are where each lane starts with its size,
/// `gap` the space between two items in a lane and `ends` where the lanes start
/// and end. A gap between lanes ends where an item spans it.
pub fn between_lanes(
    lanes: &[(Len, Len)],
    items: &[Laid],
    gap: Len,
    ends: (Len, Len),
) -> (Vec<Gap>, Vec<Gap>) {
    let mut sorted: Vec<&Laid> = items.iter().collect();
    sorted.sort_by_key(|item| item.start);
    let new_lane = || Lane {
        items: Vec::new(),
        followers: Vec::new(),
        first: 0,
    };
    let mut sides: Vec<Lane> = lanes.iter().map(|_| new_lane()).collect();
    for item in sorted {
        let own = &mut sides[item.lanes.clone()];
        let is_after = own.iter().any(|lane| {
            lane.items
                .first()
                .is_some_and(|other| other.start < item.start)
        });
        for lane in own {
            lane.items.push(item);
            if is_after {
                lane.followers.push(item);
            }
        }
    }
    let mut inner = Vec::new();
    for (number, lane) in sides.iter_mut().enumerate() {
        lane.first = inner.len();
        let (from, to) = (lanes[number].0, lanes[number].0 + lanes[number].1);
        let before = number.checked_sub(1).map(|other| Joint {
            near: lanes[other].0 + lanes[other].1,
            far: from,
            cross: Some(other),
            other: None,
        });
        let after = lanes.get(number + 1).map(|next| Joint {
            near: to,
            far: next.0,
            cross: Some(number),
            other: None,
        });
        let joints = [before.unwrap_or(end(from)), after.unwrap_or(end(to))];
        let count = lane.followers.len();
        let first = lane.items.first().map_or(Len::ZERO, |item| item.start);
        inner.extend(lane.followers.iter().enumerate().map(|(at, item)| Gap {
            at: item.start - gap.half(),
            space: gap,
            joints: joints.to_vec(),
            stretches: vec![Stretch {
                is_blocked: false,
                before: first < item.start,
                after: true,
                is_near: true,
            }],
            turn: Some((at, count)),
        }));
    }
    let outer = lanes
        .windows(2)
        .enumerate()
        .map(|(number, pair)| beside_lanes(pair, &sides[number..number + 2], number, gap, ends));
    (outer.collect(), inner)
}

/// A line of flexible items.
pub struct FlexLine {
    /// Where the line starts across the items, with its size.
    pub cross: (Len, Len),
    /// Where each item starts and ends with its margins, in the order the
    /// items are placed.
    pub items: Vec<(Len, Len)>,
}

/// Returns the gaps between the items of lines, and those between the lines.
/// `size` is that of the content box along and across the items. With
/// `is_reversed` each item of a line comes before the one in front of it in the
/// list. Where a gap crosses another, it takes the whole space between what is
/// on its two sides.
pub fn between_items(
    lines: &[FlexLine],
    size: (Len, Len),
    is_reversed: bool,
) -> (Vec<Gap>, Vec<Gap>) {
    let between: Vec<(Len, Len)> = lines
        .windows(2)
        .map(|pair| {
            let (one, other) = (pair[0].cross, pair[1].cross);
            let (low, high) = if one.0 <= other.0 {
                (one, other)
            } else {
                (other, one)
            };
            (low.0 + low.1, high.0)
        })
        .collect();
    let meet = |(near, far): (Len, Len), cross: usize| Joint {
        near: near.min(far),
        far: near.max(far),
        cross: Some(cross),
        other: None,
    };
    let mut inner = Vec::new();
    let mut spaces = Vec::new();
    let mut of_line = Vec::with_capacity(lines.len());
    for (number, line) in lines.iter().enumerate() {
        let mut low = end(line.cross.0);
        let mut high = end(line.cross.0 + line.cross.1);
        let above = number.checked_sub(1);
        let below = (number < between.len()).then_some(number);
        for other in above.into_iter().chain(below) {
            let joint = meet(between[other], other);
            if joint.near < line.cross.0 + line.cross.1.half() {
                low = joint;
            } else {
                high = joint;
            }
        }
        let first = inner.len();
        for pair in line.items.windows(2) {
            let (before, after) = if is_reversed {
                (pair[1], pair[0])
            } else {
                (pair[0], pair[1])
            };
            spaces.push((before.1, after.0));
            inner.push(Gap {
                turn: None,
                at: (before.1 + after.0).half(),
                space: after.0 - before.1,
                joints: vec![low, high],
                stretches: vec![OPEN],
            });
        }
        of_line.push(first..inner.len());
    }
    let outer = between
        .iter()
        .enumerate()
        .map(|(number, (near, far))| {
            let mut crossing: Vec<Joint> = of_line[number]
                .clone()
                .chain(of_line[number + 1].clone())
                .map(|cross| meet(spaces[cross], cross))
                .collect();
            crossing.sort_unstable_by_key(|joint| (joint.near, joint.far));
            let mut joints = vec![end(Len::ZERO)];
            for joint in crossing {
                match joints.last_mut() {
                    Some(last)
                        if last.cross.is_some()
                            && (joint.near < last.far || joint.near == last.near) =>
                    {
                        last.far = last.far.max(joint.far);
                    }
                    _ => joints.push(joint),
                }
            }
            joints.push(end(size.0));
            Gap {
                turn: None,
                at: (*near + *far).half(),
                space: *far - *near,
                stretches: vec![OPEN; joints.len() - 1],
                joints,
            }
        })
        .collect();
    (inner, outer)
}

/// The space between two rows of columns.
#[derive(Clone, Copy, Debug)]
pub struct RowGap {
    /// Its number.
    pub number: usize,
    /// Where it starts.
    pub from: Len,
    /// Where it ends.
    pub to: Len,
    /// Whether it is seen, and not where a column or page around it ends.
    pub is_shown: bool,
}

/// A row of columns.
#[derive(Clone, Copy, Debug)]
pub struct Row {
    /// Where it starts.
    pub start: Len,
    /// How high it is.
    pub height: Len,
    /// How many of its columns have content.
    pub columns: usize,
    /// The gap before it, if it does not follow a spanning box.
    pub before: Option<RowGap>,
}

/// Returns the gaps between columns. `columns` are where each starts with its
/// width, `rows` the rows of them.
pub fn between_columns(columns: &[(Len, Len)], rows: &[Row]) -> Vec<Gap> {
    let mut joints: Vec<Joint> = Vec::new();
    let mut parts: Vec<Option<usize>> = Vec::new();
    for row in rows {
        if let Some(last) = joints.pop() {
            match row.before.filter(|gap| gap.from <= last.near) {
                Some(gap) => joints.push(Joint {
                    near: last.near,
                    far: row.start,
                    cross: gap.is_shown.then_some(gap.number),
                    other: None,
                }),
                None => {
                    joints.push(last);
                    joints.push(end(row.start));
                    parts.push(None);
                }
            }
        } else {
            joints.push(end(row.start));
        }
        joints.push(end(row.start + row.height));
        parts.push(Some(row.columns));
    }
    columns
        .windows(2)
        .enumerate()
        .map(|(number, pair)| {
            let stretches = parts.iter().map(|used| match used {
                Some(used) => Stretch {
                    is_blocked: false,
                    before: number < *used,
                    after: number + 1 < *used,
                    is_near: false,
                },
                None => Stretch {
                    is_blocked: true,
                    ..OPEN
                },
            });
            Gap {
                turn: None,
                at: (pair[0].0 + pair[0].1 + pair[1].0).half(),
                space: pair[1].0 - pair[0].0 - pair[0].1,
                joints: joints.clone(),
                stretches: stretches.collect(),
            }
        })
        .collect()
}

/// Returns the gaps between rows of columns in a content box of a width.
/// `columns` are where each starts with its width.
pub fn between_rows(columns: &[(Len, Len)], width: Len, rows: &[Row]) -> Vec<Gap> {
    let mut joints = vec![end(Len::ZERO)];
    for (number, pair) in columns.windows(2).enumerate() {
        joints.push(Joint {
            near: pair[0].0 + pair[0].1,
            far: pair[1].0,
            cross: Some(number),
            other: None,
        });
    }
    joints.push(end(width));
    let mut gaps: Vec<Gap> = Vec::new();
    let mut above = 0;
    for row in rows {
        if let Some(gap) = row.before {
            gaps.resize_with(gap.number, || Gap {
                turn: None,
                at: Len::ZERO,
                space: Len::ZERO,
                joints: Vec::new(),
                stretches: Vec::new(),
            });
            let stretches = (0..columns.len()).map(|column| Stretch {
                is_blocked: false,
                before: column < above,
                after: column < row.columns,
                is_near: false,
            });
            let is_shown = gap.is_shown;
            gaps.push(Gap {
                turn: None,
                at: (gap.from + gap.to).half(),
                space: gap.to - gap.from,
                joints: if is_shown { joints.clone() } else { Vec::new() },
                stretches: if is_shown {
                    stretches.collect()
                } else {
                    Vec::new()
                },
            });
        }
        above = row.columns;
    }
    gaps
}
