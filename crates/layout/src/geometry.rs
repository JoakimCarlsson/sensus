//! Lengths, sizes and places, along the page and along lines.

use css::Property;
use css::Word;
use css::style::Style;
use std::fmt;
use std::iter::Sum;
use std::ops::{Add, AddAssign, Index, Neg, Sub, SubAssign};

/// A length in steps of 1/64 of a pixel, which adds up without errors.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Hash)]
pub struct Len(pub i32);

/// How many steps a pixel has.
const STEPS: f64 = 64.0;

impl Len {
    /// No length.
    pub const ZERO: Len = Len(0);
    /// More than any page is long.
    pub const MAX: Len = Len(i32::MAX / 2);
    /// The smallest length.
    pub const STEP: Len = Len(1);

    /// Returns a length of some pixels, cut off to a step.
    #[inline]
    pub fn px(pixels: f64) -> Len {
        let most = f64::from(Len::MAX.0);
        Len((pixels * STEPS).clamp(-most, most) as i32)
    }

    /// Returns the smallest length that is not less than some pixels.
    #[inline]
    pub fn above(pixels: f32) -> Len {
        Len::px((f64::from(pixels) * STEPS).ceil() / STEPS)
    }

    /// Returns the pixels.
    #[inline]
    pub fn to_f64(self) -> f64 {
        f64::from(self.0) / STEPS
    }

    /// Returns the pixels.
    #[inline]
    pub fn to_f32(self) -> f32 {
        self.0 as f32 / 64.0
    }

    /// Returns the nearest whole number of pixels.
    #[inline]
    pub fn round(self) -> i32 {
        (self.0.saturating_add(32)) >> 6
    }

    /// Returns the length without parts of pixels.
    #[inline]
    pub fn floor(self) -> Len {
        Len(self.0 & !63)
    }

    /// Returns the length, or none if it is less than that.
    #[inline]
    pub fn or_zero(self) -> Len {
        self.max(Len::ZERO)
    }

    /// Returns a multiple.
    #[inline]
    pub fn times(self, factor: f64) -> Len {
        Len::px(self.to_f64() * factor)
    }

    /// Returns a half.
    #[inline]
    pub fn half(self) -> Len {
        Len(self.0 / 2)
    }

    /// Reports whether it stands for no limit.
    #[inline]
    pub fn is_endless(self) -> bool {
        self.0 >= Len::MAX.0 / 2
    }
}

impl fmt::Debug for Len {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.to_f64())
    }
}

impl Add for Len {
    type Output = Len;

    #[inline]
    fn add(self, other: Len) -> Len {
        Len(self.0.saturating_add(other.0))
    }
}

impl Sub for Len {
    type Output = Len;

    #[inline]
    fn sub(self, other: Len) -> Len {
        Len(self.0.saturating_sub(other.0))
    }
}

impl Neg for Len {
    type Output = Len;

    #[inline]
    fn neg(self) -> Len {
        Len(self.0.saturating_neg())
    }
}

impl AddAssign for Len {
    #[inline]
    fn add_assign(&mut self, other: Len) {
        *self = *self + other;
    }
}

impl SubAssign for Len {
    #[inline]
    fn sub_assign(&mut self, other: Len) {
        *self = *self - other;
    }
}

impl Sum for Len {
    fn sum<I: Iterator<Item = Len>>(items: I) -> Len {
        items.fold(Len::ZERO, Add::add)
    }
}

/// A width and height on the page.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug, Hash)]
pub struct Size {
    /// From left to right.
    pub width: Len,
    /// From top to bottom.
    pub height: Len,
}

impl Size {
    /// Makes a size.
    pub fn new(width: Len, height: Len) -> Size {
        Size { width, height }
    }
}

/// How far right and down something is from something else.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug, Hash)]
pub struct Offset {
    /// To the right.
    pub x: Len,
    /// Down.
    pub y: Len,
}

impl Offset {
    /// Makes an offset.
    pub fn new(x: Len, y: Len) -> Offset {
        Offset { x, y }
    }
}

impl Add for Offset {
    type Output = Offset;

    fn add(self, other: Offset) -> Offset {
        Offset::new(self.x + other.x, self.y + other.y)
    }
}

impl Sub for Offset {
    type Output = Offset;

    fn sub(self, other: Offset) -> Offset {
        Offset::new(self.x - other.x, self.y - other.y)
    }
}

impl AddAssign for Offset {
    fn add_assign(&mut self, other: Offset) {
        *self = *self + other;
    }
}

/// A rectangle on the page.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Bounds {
    /// Its top left corner.
    pub at: Offset,
    /// Its size.
    pub size: Size,
}

impl Bounds {
    /// Makes a rectangle.
    pub fn new(at: Offset, size: Size) -> Bounds {
        Bounds { at, size }
    }

    /// Returns the right side.
    pub fn right(&self) -> Len {
        self.at.x + self.size.width
    }

    /// Returns the bottom.
    pub fn bottom(&self) -> Len {
        self.at.y + self.size.height
    }

    /// Returns the rectangle moved.
    #[must_use]
    #[inline]
    pub fn moved(&self, by: Offset) -> Bounds {
        Bounds::new(self.at + by, self.size)
    }

    /// Returns the smallest rectangle around both, even if one is empty.
    #[must_use]
    #[inline]
    pub fn joined(&self, other: &Bounds) -> Bounds {
        let x = self.at.x.min(other.at.x);
        let y = self.at.y.min(other.at.y);
        let right = self.right().max(other.right());
        let bottom = self.bottom().max(other.bottom());
        Bounds::new(Offset::new(x, y), Size::new(right - x, bottom - y))
    }

    /// Reports whether another rectangle does not stick out of this one.
    #[inline]
    pub fn holds(&self, other: &Bounds) -> bool {
        self.at.x <= other.at.x
            && self.at.y <= other.at.y
            && other.right() <= self.right()
            && other.bottom() <= self.bottom()
    }

    /// Returns what both share, which may be empty.
    #[must_use]
    pub fn shared(&self, other: &Bounds) -> Bounds {
        let x = self.at.x.max(other.at.x);
        let y = self.at.y.max(other.at.y);
        let width = (self.right().min(other.right()) - x).or_zero();
        let height = (self.bottom().min(other.bottom()) - y).or_zero();
        Bounds::new(Offset::new(x, y), Size::new(width, height))
    }

    /// Returns the rectangle with its sides moved in.
    #[must_use]
    #[inline]
    pub fn inside(&self, sides: &Sides) -> Bounds {
        Bounds::new(
            self.at + Offset::new(sides.left, sides.top),
            Size::new(
                (self.size.width - sides.left - sides.right).or_zero(),
                (self.size.height - sides.top - sides.bottom).or_zero(),
            ),
        )
    }

    /// Returns the rectangle with its sides moved out.
    #[must_use]
    pub fn outside(&self, sides: &Sides) -> Bounds {
        Bounds::new(
            self.at - Offset::new(sides.left, sides.top),
            Size::new(
                self.size.width + sides.left + sides.right,
                self.size.height + sides.top + sides.bottom,
            ),
        )
    }

    /// Returns it in pixels.
    pub fn to_rect(&self) -> paint::Rect {
        paint::Rect::new(
            self.at.x.to_f32(),
            self.at.y.to_f32(),
            self.size.width.to_f32(),
            self.size.height.to_f32(),
        )
    }

    /// Reports whether nothing is inside.
    pub fn is_empty(&self) -> bool {
        self.size.width <= Len::ZERO || self.size.height <= Len::ZERO
    }
}

/// Something for each side.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug, Hash)]
pub struct Sides<T = Len> {
    /// At the top.
    pub top: T,
    /// At the right.
    pub right: T,
    /// At the bottom.
    pub bottom: T,
    /// At the left.
    pub left: T,
}

impl<T: Copy> Sides<T> {
    /// Makes one from a function of the number of the side, clockwise from the
    /// top.
    pub fn from_fn(mut make: impl FnMut(usize) -> T) -> Sides<T> {
        Sides {
            top: make(0),
            right: make(1),
            bottom: make(2),
            left: make(3),
        }
    }
}

impl<T> Index<usize> for Sides<T> {
    type Output = T;

    fn index(&self, side: usize) -> &T {
        match side {
            0 => &self.top,
            1 => &self.right,
            2 => &self.bottom,
            _ => &self.left,
        }
    }
}

impl Add for Sides {
    type Output = Sides;

    fn add(self, other: Sides) -> Sides {
        Sides::from_fn(|side| self[side] + other[side])
    }
}

/// Something for each side of a box, by how lines run: `left` is where a line
/// of letters from left to right starts and `start` where the first line is.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Edges<T = Len> {
    /// Left on the line.
    pub left: T,
    /// Right on the line.
    pub right: T,
    /// Before the first line.
    pub start: T,
    /// After the last line.
    pub end: T,
}

impl Edges {
    /// Returns both along the line.
    #[inline]
    pub fn inline(&self) -> Len {
        self.left + self.right
    }

    /// Returns both across lines.
    #[inline]
    pub fn block(&self) -> Len {
        self.start + self.end
    }
}

impl Add for Edges {
    type Output = Edges;

    fn add(self, other: Edges) -> Edges {
        Edges {
            left: self.left + other.left,
            right: self.right + other.right,
            start: self.start + other.start,
            end: self.end + other.end,
        }
    }
}

/// A size or place along lines and across them. Places along lines are from
/// where letters from left to right start.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug, Hash)]
pub struct Logical<T = Len> {
    /// Along a line.
    pub inline: T,
    /// From line to line.
    pub block: T,
}

impl<T> Logical<T> {
    /// Makes one.
    pub fn new(inline: T, block: T) -> Logical<T> {
        Logical { inline, block }
    }
}

/// How the lines of a box run.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug, Hash)]
pub struct Axes {
    /// Whether lines run down or up.
    pub is_vertical: bool,
    /// Whether they follow each other from right to left.
    pub is_flipped: bool,
    /// Whether they run up.
    pub is_rising: bool,
    /// Whether text starts at the right of a line.
    pub is_reversed: bool,
}

impl Axes {
    /// Returns how the lines of a style run.
    pub fn of(style: &Style) -> Axes {
        let mode = style.word(Property::WRITING_MODE);
        Axes {
            is_vertical: mode != Word::HORIZONTAL_TB,
            is_flipped: matches!(mode, Word::VERTICAL_RL | Word::SIDEWAYS_RL),
            is_rising: mode == Word::SIDEWAYS_LR,
            is_reversed: style.word(Property::DIRECTION) == Word::RTL,
        }
    }

    /// Returns a size along lines.
    #[inline]
    pub fn size(self, size: Size) -> Logical {
        if self.is_vertical {
            Logical::new(size.height, size.width)
        } else {
            Logical::new(size.width, size.height)
        }
    }

    /// Returns a size on the page as if nothing of it was along lines.
    pub fn across(self, size: Size) -> Size {
        self.physical(Logical::new(Len::ZERO, self.size(size).block))
    }

    /// Returns a size on the page.
    #[inline]
    pub fn physical(self, size: Logical) -> Size {
        if self.is_vertical {
            Size::new(size.block, size.inline)
        } else {
            Size::new(size.inline, size.block)
        }
    }

    /// Reports whether text or lines start at the right, or at the bottom for
    /// what runs down the page.
    pub fn is_reversed_on(self, is_x: bool) -> bool {
        match (self.is_vertical, is_x) {
            (true, true) => self.is_flipped,
            (false, true) => self.is_reversed,
            (true, false) => self.is_reversed != self.is_rising,
            (false, false) => false,
        }
    }

    /// Reports whether something with axes of its own starts at the side where
    /// this ends, along lines if `is_inline` is set and else across them.
    pub fn is_against(self, own: Axes, is_inline: bool) -> bool {
        let is_x = self.is_vertical != is_inline;
        self.is_reversed_on(is_x) != own.is_reversed_on(is_x)
    }

    /// Returns which sides of the page are left, right, start and end.
    pub fn sides(self) -> Edges<usize> {
        let (left, right, start, end) = match self {
            Axes {
                is_vertical: false, ..
            } => (3, 1, 0, 2),
            Axes {
                is_rising: true, ..
            } => (2, 0, 3, 1),
            Axes {
                is_flipped: true, ..
            } => (0, 2, 1, 3),
            _ => (0, 2, 3, 1),
        };
        Edges {
            left,
            right,
            start,
            end,
        }
    }

    /// Returns what the sides of the page have, by how lines run.
    #[inline]
    pub fn edges<T: Copy>(self, sides: &Sides<T>) -> Edges<T> {
        if !self.is_vertical {
            return Edges {
                left: sides.left,
                right: sides.right,
                start: sides.top,
                end: sides.bottom,
            };
        }
        let own = self.sides();
        Edges {
            left: sides[own.left],
            right: sides[own.right],
            start: sides[own.start],
            end: sides[own.end],
        }
    }

    /// Returns what the edges have, by side of the page.
    pub fn from_edges<T: Copy>(self, edges: &Edges<T>) -> Sides<T> {
        let own = self.sides();
        Sides::from_fn(|side| {
            if side == own.left {
                edges.left
            } else if side == own.right {
                edges.right
            } else if side == own.start {
                edges.start
            } else {
                edges.end
            }
        })
    }

    /// Returns where something of a size is on the page, from the top left
    /// corner of a box of the size `outer`.
    #[inline]
    pub fn offset(self, at: Logical, size: Size, outer: Size) -> Offset {
        if !self.is_vertical {
            return Offset::new(at.inline, at.block);
        }
        Offset {
            x: if self.is_flipped {
                outer.width - at.block - size.width
            } else {
                at.block
            },
            y: if self.is_rising {
                outer.height - at.inline - size.height
            } else {
                at.inline
            },
        }
    }

    /// Returns where something on the page is by how lines run, which undoes
    /// `offset`.
    pub fn logical(self, at: Offset, size: Size, outer: Size) -> Logical {
        if !self.is_vertical {
            return Logical::new(at.x, at.y);
        }
        Logical {
            inline: if self.is_rising {
                outer.height - at.y - size.height
            } else {
                at.y
            },
            block: if self.is_flipped {
                outer.width - at.x - size.width
            } else {
                at.x
            },
        }
    }

    /// Reports whether lines of both run along the same axis.
    pub fn is_parallel(self, other: Axes) -> bool {
        self.is_vertical == other.is_vertical
    }
}
