//! Where the parts of values lie: densely packed, or in blocks of uniforms as
//! `std140` has it. All numbers are words.

use super::tree::{Base, Structure, Type};

/// How the parts of a value lie.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Layout {
    /// Whether it is in a block.
    pub is_block: bool,
    /// Whether matrices lie row by row, in a block.
    pub is_row_major: bool,
}

/// A part of a value that is a single word.
#[derive(Clone, Copy, Debug)]
pub(super) struct Leaf<'a> {
    /// What it is.
    pub base: &'a Base,
    /// Where it lies.
    pub at: u32,
    /// How many textures come before it.
    pub unit: u32,
}

impl Layout {
    /// Words without gaps.
    pub const DENSE: Self = Self {
        is_block: false,
        is_row_major: false,
    };

    /// Returns the distances between the columns of a matrix and between the
    /// components of a column.
    pub fn strides(self, kind: &Type) -> (u32, u32) {
        match (self.is_block, self.is_row_major && kind.columns > 1) {
            (false, _) => (u32::from(kind.rows), 1),
            (true, false) => (4, 1),
            (true, true) => (1, 4),
        }
    }

    /// Returns the distance between the elements of a list.
    pub fn list_stride(self, element: &Type) -> u32 {
        if self.is_block {
            self.size(element).next_multiple_of(4)
        } else {
            element.words()
        }
    }

    /// Returns where a type may start in a block.
    fn alignment(kind: &Type) -> u32 {
        let is_small = kind.is_basic() && kind.columns == 1;
        match kind.rows {
            1 if is_small => 1,
            2 if is_small => 2,
            _ => 4,
        }
    }

    /// Returns how many words a type takes.
    pub fn size(self, kind: &Type) -> u32 {
        if !self.is_block {
            return kind.words();
        }
        if let Some(count) = kind.list {
            return self.list_stride(&kind.element()).saturating_mul(count);
        }
        match &kind.base {
            Base::Struct(structure) => {
                let mut end = 0;
                for member in &structure.members {
                    end = self.place(end, &member.kind).1;
                }
                end.checked_next_multiple_of(4).unwrap_or(u32::MAX - 3)
            }
            _ if kind.columns > 1 && self.is_row_major => u32::from(kind.rows) * 4,
            _ if kind.columns > 1 => u32::from(kind.columns) * 4,
            _ => u32::from(kind.rows),
        }
    }

    /// Returns where a type lies after `end` words and where it ends.
    fn place(self, end: u32, kind: &Type) -> (u32, u32) {
        if !self.is_block {
            return (end, end.saturating_add(kind.words()));
        }
        let start = end
            .checked_next_multiple_of(Self::alignment(kind))
            .unwrap_or(u32::MAX - 3);
        (start, start.saturating_add(self.size(kind)))
    }

    /// Returns where the members of a structure lie, with the layout of each.
    /// Only the members of the block itself have their own.
    pub fn members(self, structure: &Structure, is_whole: bool) -> Vec<(u32, Self)> {
        let mut end = 0;
        let place = |member: &super::tree::Member| {
            let layout = if is_whole && self.is_block {
                Self {
                    is_block: true,
                    is_row_major: member.is_row_major,
                }
            } else {
                self
            };
            let (start, after) = layout.place(end, &member.kind);
            end = after;
            (start, layout)
        };
        structure.members.iter().map(place).collect()
    }

    /// Calls `f` with all words of a value that starts at `at` after `unit`
    /// textures.
    pub fn leaves<'a>(
        self,
        kind: &'a Type,
        is_whole: bool,
        at: u32,
        unit: u32,
        f: &mut dyn FnMut(Leaf<'a>),
    ) {
        if let Some(count) = kind.list {
            let element = kind.element();
            let (stride, samplers) = (self.list_stride(&element), element.samplers());
            for number in 0..count {
                let (at, unit) = (at + number * stride, unit + number * samplers);
                self.element_leaves(kind, is_whole, at, unit, f);
            }
        } else {
            self.element_leaves(kind, is_whole, at, unit, f);
        }
    }

    /// Does the same for a value or an element of a list.
    fn element_leaves<'a>(
        self,
        kind: &'a Type,
        is_whole: bool,
        at: u32,
        unit: u32,
        f: &mut dyn FnMut(Leaf<'a>),
    ) {
        if let Base::Struct(structure) = &kind.base {
            let mut unit = unit;
            for (member, (start, layout)) in structure
                .members
                .iter()
                .zip(self.members(structure, is_whole))
            {
                layout.leaves(&member.kind, false, at + start, unit, f);
                unit += member.kind.samplers();
            }
            return;
        }
        let base = &kind.base;
        let (column, row) = self.strides(kind);
        for number in 0..kind.element().words() {
            let (c, r) = (number / u32::from(kind.rows), number % u32::from(kind.rows));
            f(Leaf {
                base,
                at: at + c * column + r * row,
                unit,
            });
        }
    }
}
