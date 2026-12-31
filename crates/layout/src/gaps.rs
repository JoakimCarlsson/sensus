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
}

/// A stretch with something on both sides.
const OPEN: Stretch = Stretch {
    is_blocked: false,
    before: true,
    after: true,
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
        start >= self.seen.0 && start + gap.space < self.seen.1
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
                })
                .collect();
            Gap {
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
    /// Where it starts in the direction items are stacked in.
    pub start: Len,
    /// Where it ends there.
    pub end: Len,
}

/// Returns the gaps between grid lanes, and those between the items in them.
/// `lanes` are where each lane starts with its size, `gap` the space between two
/// items in a lane and `size` how far the lanes go. A gap between lanes ends
/// where an item spans it.
pub fn between_lanes(
    lanes: &[(Len, Len)],
    items: &[Laid],
    gap: Len,
    size: Len,
) -> (Vec<Gap>, Vec<Gap>) {
    let is_after = |item: &Laid| {
        let mut others = items.iter();
        others.any(|other| {
            other.start < item.start
                && other.lanes.start < item.lanes.end
                && item.lanes.start < other.lanes.end
        })
    };
    let followers: Vec<&Laid> = items.iter().filter(|item| is_after(item)).collect();
    let inner = followers.iter().map(|item| {
        let own = &lanes[item.lanes.clone()];
        let (first, last) = (own[0], own[own.len() - 1]);
        let crossing = own.windows(2).enumerate().map(|(at, pair)| Joint {
            near: pair[0].0 + pair[0].1,
            far: pair[1].0,
            cross: Some(item.lanes.start + at),
        });
        let before = item.lanes.start.checked_sub(1).map(|lane| Joint {
            near: lanes[lane].0 + lanes[lane].1,
            far: first.0,
            cross: Some(lane),
        });
        let after = lanes.get(item.lanes.end).map(|lane| Joint {
            near: last.0 + last.1,
            far: lane.0,
            cross: Some(item.lanes.end - 1),
        });
        let mut joints = vec![before.unwrap_or(end(first.0))];
        joints.extend(crossing);
        joints.push(after.unwrap_or(end(last.0 + last.1)));
        Gap {
            at: item.start - gap.half(),
            space: gap,
            stretches: vec![OPEN; joints.len() - 1],
            joints,
        }
    });
    let outer = lanes.windows(2).enumerate().map(|(number, pair)| {
        let touches =
            |item: &Laid| item.lanes.contains(&number) || item.lanes.contains(&(number + 1));
        let spans =
            |item: &Laid| item.lanes.contains(&number) && item.lanes.contains(&(number + 1));
        let mut crossing: Vec<Joint> = Vec::new();
        for (cross, item) in followers.iter().enumerate().filter(|own| touches(own.1)) {
            crossing.push(Joint {
                near: item.start - gap,
                far: item.start,
                cross: Some(cross),
            });
        }
        for item in items.iter().filter(|item| spans(item) && item.end < size) {
            let has_next = crossing.iter().any(|joint| joint.near == item.end);
            if !has_next {
                crossing.push(Joint {
                    near: item.end,
                    far: (item.end + gap).min(size),
                    cross: None,
                });
            }
        }
        crossing.sort_unstable_by_key(|joint| (joint.near, joint.far));
        let mut joints = vec![end(Len::ZERO)];
        for joint in crossing {
            match joints.last_mut() {
                Some(last) if last.far > Len::ZERO && joint.near < last.far => {
                    last.far = last.far.max(joint.far);
                }
                _ => joints.push(joint),
            }
        }
        joints.push(end(size));
        let stretches = joints.windows(2).map(|own| {
            let (from, to) = (own[0].far, own[1].near);
            let seen = |item: &&Laid| item.start < to && item.end > from;
            let has = |lane: usize| {
                items
                    .iter()
                    .filter(seen)
                    .any(|item| item.lanes.contains(&lane))
            };
            Stretch {
                is_blocked: items.iter().filter(seen).any(spans),
                before: has(number),
                after: has(number + 1),
            }
        });
        Gap {
            at: (pair[0].0 + pair[0].1 + pair[1].0).half(),
            space: pair[1].0 - pair[0].0 - pair[0].1,
            stretches: stretches.collect(),
            joints,
        }
    });
    (outer.collect(), inner.collect())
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
                at: (*near + *far).half(),
                space: *far - *near,
                stretches: vec![OPEN; joints.len() - 1],
                joints,
            }
        })
        .collect();
    (inner, outer)
}

/// Returns the gaps between columns. `columns` are where each starts with its
/// width, `parts` the stretches of columns between spanning boxes: where each
/// starts, its height and how many columns have content.
pub fn between_columns(columns: &[(Len, Len)], parts: &[(Len, Len, usize)]) -> Vec<Gap> {
    let joints: Vec<Joint> = parts
        .iter()
        .flat_map(|(top, height, _)| [end(*top), end(*top + *height)])
        .collect();
    columns
        .windows(2)
        .enumerate()
        .map(|(number, pair)| {
            let mut stretches = Vec::with_capacity(joints.len());
            for (_, _, used) in parts {
                if !stretches.is_empty() {
                    stretches.push(Stretch {
                        is_blocked: true,
                        ..OPEN
                    });
                }
                stretches.push(Stretch {
                    is_blocked: false,
                    before: number < *used,
                    after: number + 1 < *used,
                });
            }
            Gap {
                at: (pair[0].0 + pair[0].1 + pair[1].0).half(),
                space: pair[1].0 - pair[0].0 - pair[0].1,
                joints: joints.clone(),
                stretches,
            }
        })
        .collect()
}
