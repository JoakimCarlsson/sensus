//! The sizes of blocks and transforms.

/// The size of a block or transform. Both sides are powers of two times 4
/// pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Shape {
    /// Which power the width is.
    pub across: u8,
    /// Which power the height is.
    pub down: u8,
}

impl Shape {
    /// The size of 4 by 4 pixels.
    pub const SMALLEST: Shape = Shape::square(0);

    /// Makes a size from the powers of both sides.
    pub const fn new(across: u8, down: u8) -> Shape {
        Shape { across, down }
    }

    /// Makes a size with two sides that are the same.
    pub const fn square(power: u8) -> Shape {
        Shape::new(power, power)
    }

    /// Returns the width in blocks of 4 pixels.
    #[inline(always)]
    pub fn columns(self) -> usize {
        1 << self.across
    }

    /// Returns the height in blocks of 4 pixels.
    #[inline(always)]
    pub fn rows(self) -> usize {
        1 << self.down
    }

    /// Returns the width in pixels.
    #[inline(always)]
    pub fn width(self) -> usize {
        4 << self.across
    }

    /// Returns the height in pixels.
    #[inline(always)]
    pub fn height(self) -> usize {
        4 << self.down
    }

    /// Returns the power of the shorter side.
    #[inline(always)]
    pub fn least(self) -> u8 {
        self.across.min(self.down)
    }

    /// Returns the power of the longer side.
    #[inline(always)]
    pub fn most(self) -> u8 {
        self.across.max(self.down)
    }

    /// Returns the number of a size of blocks in the specification.
    #[inline]
    pub fn index(self) -> usize {
        let least = usize::from(self.least());
        let is_wide = self.across > self.down;
        match self.most() - self.least() {
            0 => 3 * least,
            1 => 3 * least + 1 + usize::from(is_wide),
            _ => 16 + 2 * least + usize::from(is_wide),
        }
    }

    /// Returns the size in a colour plane, given by how many powers of two
    /// that is smaller. It has at least 4 pixels.
    #[inline]
    pub fn halved(self, (right, down): (u32, u32)) -> Shape {
        Shape {
            across: self.across.saturating_sub(right as u8),
            down: self.down.saturating_sub(down as u8),
        }
    }

    /// Returns the size with both sides cut to a power.
    #[inline(always)]
    pub fn capped(self, power: u8) -> Shape {
        Shape::new(self.across.min(power), self.down.min(power))
    }

    /// Returns the size of the transforms one is split into: the longer side
    /// is halved, or both if they are the same.
    #[inline]
    pub fn split(self) -> Shape {
        let is_square = self.across == self.down;
        Shape {
            across: self
                .across
                .saturating_sub(u8::from(is_square || self.across > self.down)),
            down: self
                .down
                .saturating_sub(u8::from(is_square || self.down > self.across)),
        }
    }
}
