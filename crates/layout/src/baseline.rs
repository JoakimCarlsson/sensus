//! Base lines that items beside each other are aligned by.

use crate::engine::Engine;
use crate::fragment::Fragment;
use crate::geometry::Len;
use crate::inline::is_central;
use crate::tree::BoxId;

/// Where the base line of an item is.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Baseline {
    /// How far it is from the side the item shares with those it is aligned
    /// with.
    pub line: Len,
    /// Whether that is the side at the end.
    pub is_end: bool,
}

impl Baseline {
    /// Returns how far the line is from the start of something of a size.
    pub fn from_start(self, size: Len) -> Len {
        if self.is_end {
            size - self.line
        } else {
            self.line
        }
    }
}

/// The base lines a box may get from its items, the best first.
#[derive(Clone, Copy, Default, Debug)]
pub struct Offers([Option<Len>; 3]);

impl Offers {
    /// Notes the line of an item, which is aligned by a side if `is_end` is
    /// known. `is_last` tells whether the last line of the box is looked for.
    pub fn add(&mut self, line: Len, is_end: Option<bool>, is_last: bool) {
        if let Some(is_end) = is_end {
            self.0[usize::from(is_end != is_last)].get_or_insert(line);
        }
        if is_last {
            self.0[2] = Some(line);
        } else {
            self.0[2].get_or_insert(line);
        }
    }

    /// Returns the best one of the items that are aligned by theirs.
    pub fn aligned(&self) -> Option<Len> {
        self.0[0].or(self.0[1])
    }

    /// Returns the best one.
    pub fn best(&self) -> Option<Len> {
        self.0.iter().flatten().next().copied()
    }
}

impl Engine<'_> {
    /// Returns where the base line of an item of the box `id` is, without
    /// margins. `is_across` tells whether items are aligned from line to line
    /// of the box and not along lines, `is_far` whether they start at the right
    /// or bottom, and `is_last` whether the last line is meant.
    pub fn item_baseline(
        &self,
        id: BoxId,
        fragment: &Fragment,
        is_across: bool,
        is_far: bool,
        is_last: bool,
    ) -> Baseline {
        let axes = self.axes(id);
        let own = fragment.axes;
        let is_own = own.is_parallel(axes) == is_across;
        let is_beside = axes.is_vertical == is_across;
        let (is_flipped, is_under_first) = if is_own {
            (
                own.is_flipped,
                own.is_vertical && !own.is_flipped && !own.is_rising,
            )
        } else if !is_beside {
            (false, false)
        } else if is_across {
            (axes.is_flipped, !axes.is_flipped && !axes.is_rising)
        } else {
            (axes.is_reversed, !axes.is_reversed)
        };
        let size = if is_beside {
            fragment.size.width
        } else {
            fragment.size.height
        };
        let found = if is_last {
            fragment.last_baseline
        } else {
            fragment.baseline
        };
        let line = found.filter(|_| is_own).unwrap_or_else(|| {
            if is_central(self.style(id)) {
                size.half()
            } else if is_under_first {
                Len::ZERO
            } else {
                size
            }
        });
        let is_turned = is_far != is_flipped;
        let is_end = is_turned != is_last;
        Baseline {
            line: if is_last { size - line } else { line },
            is_end,
        }
    }
}
