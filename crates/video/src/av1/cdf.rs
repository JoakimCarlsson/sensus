//! The chances of all symbols, which adapt to those that were read.

use super::tables;

/// The chances of a symbol with `L - 1` values: for each value, how likely a
/// larger one is, as a part of 32768. The last number counts how often it was
/// read.
#[derive(Clone, Copy, Debug)]
pub(super) struct Cdf<const L: usize>(pub [u16; L]);

/// Tables of chances.
trait Table {
    /// Fills the table with numbers of the specification, which say how
    /// likely values up to one are.
    fn fill(&mut self, words: &mut dyn Iterator<Item = u16>);

    /// Forgets how often symbols were read.
    fn settle(&mut self);
}

impl<const L: usize> Table for Cdf<L> {
    fn fill(&mut self, words: &mut dyn Iterator<Item = u16>) {
        for own in &mut self.0 {
            *own = 32768 - words.next().unwrap_or_default();
        }
        self.0[L - 1] = 0;
        assert!(
            self.0[L - 2] == 0 && self.0[..L - 1].is_sorted_by(|a, b| a >= b),
            "{:?}",
            self.0
        );
    }

    fn settle(&mut self) {
        self.0[L - 1] = 0;
    }
}

impl<T: Table, const N: usize> Table for [T; N] {
    fn fill(&mut self, words: &mut dyn Iterator<Item = u16>) {
        self.iter_mut().for_each(|own| own.fill(words));
    }

    fn settle(&mut self) {
        self.iter_mut().for_each(Table::settle);
    }
}

/// An empty table of some shape.
trait Empty {
    /// The empty table.
    const EMPTY: Self;
}

impl<const L: usize> Empty for Cdf<L> {
    const EMPTY: Cdf<L> = Cdf([0; L]);
}

impl<T: Empty, const N: usize> Empty for [T; N] {
    const EMPTY: [T; N] = [const { T::EMPTY }; N];
}

/// Declares a struct whose fields are tables, in the order in which the file
/// of tables has them.
macro_rules! tables {
    ($(#[$about:meta])* $name:ident { $($(#[$field_about:meta])* $field:ident: $shape:ty,)* }) => {
        $(#[$about])*
        #[derive(Clone, Debug)]
        pub(super) struct $name {
            $($(#[$field_about])* pub $field: $shape,)*
        }

        impl Table for $name {
            fn fill(&mut self, words: &mut dyn Iterator<Item = u16>) {
                $(self.$field.fill(words);)*
            }

            fn settle(&mut self) {
                $(self.$field.settle();)*
            }
        }

        impl Empty for $name {
            const EMPTY: $name = $name { $($field: Empty::EMPTY,)* };
        }
    };
}

tables! {
    /// The chances of symbols for motion in one direction.
    MotionPart {
        /// How large it is, by powers of two.
        class: Cdf<12>,
        /// The quarters of a pixel of larger motion.
        fraction: Cdf<5>,
        /// The quarters of a pixel of the smallest motion, by whole pixels.
        small_fraction: [Cdf<5>; 2],
        /// The whole pixels of the smallest motion.
        small_whole: Cdf<3>,
        /// The eighths of a pixel of the smallest motion.
        small_fine: Cdf<3>,
        /// The sign.
        sign: Cdf<3>,
        /// The bits of the whole pixels of larger motion.
        bits: [Cdf<3>; 10],
        /// The eighths of a pixel of larger motion.
        fine: Cdf<3>,
    }
}

tables! {
    /// The chances of symbols for motion.
    MotionChances {
        /// Which directions are not zero.
        joint: Cdf<5>,
        /// Those down and to the right.
        parts: [MotionPart; 2],
    }
}

tables! {
    /// The chances of all symbols but those of coefficients.
    Modes {
        /// The way brightness is predicted in frames with motion, by size.
        light_mode: [Cdf<14>; 4],
        /// The way colours are predicted without brightness, by the way
        /// brightness is.
        colour_mode: [Cdf<14>; 13],
        /// The same where brightness may be used.
        colour_mode_any: [Cdf<15>; 13],
        /// The change of the angle, by the way of prediction.
        angle: [Cdf<8>; 8],
        /// Whether a block is copied from the same frame.
        copy: Cdf<3>,
        /// How blocks of 8 pixels are split.
        split_8: [Cdf<5>; 4],
        /// How blocks of 16 pixels are split.
        split_16: [Cdf<11>; 4],
        /// How blocks of 32 pixels are split.
        split_32: [Cdf<11>; 4],
        /// How blocks of 64 pixels are split.
        split_64: [Cdf<11>; 4],
        /// How blocks of 128 pixels are split.
        split_128: [Cdf<9>; 4],
        /// The segment.
        segment: [Cdf<9>; 3],
        /// Whether the segment is that of the frame before.
        segment_kept: [Cdf<3>; 3],
        /// How often transforms are split in blocks of 8 pixels.
        depth_8: [Cdf<3>; 3],
        /// The same for 16 pixels.
        depth_16: [Cdf<4>; 3],
        /// The same for 32 pixels.
        depth_32: [Cdf<4>; 3],
        /// The same for 64 pixels.
        depth_64: [Cdf<4>; 3],
        /// Whether a transform is split in frames with motion.
        transform_split: [Cdf<3>; 21],
        /// How a block is filtered while it is predicted.
        filter_intra: Cdf<6>,
        /// Whether it is, by size.
        has_filter_intra: [Cdf<3>; 22],
        /// The filter for parts of pixels.
        filter: [Cdf<4>; 16],
        /// Whether a block overlaps others or is warped, by size.
        motion_mode: [Cdf<4>; 22],
        /// Whether motion is not new.
        not_new: [Cdf<3>; 6],
        /// Whether motion is not that of the frame.
        not_global: [Cdf<3>; 2],
        /// Whether motion is not the nearest one.
        not_nearest: [Cdf<3>; 6],
        /// How two motions are found.
        pair_mode: [Cdf<9>; 8],
        /// Whether another motion is looked for.
        next_motion: [Cdf<3>; 3],
        /// Whether a block is predicted from other frames.
        is_inter: [Cdf<3>; 4],
        /// Whether it is so from two.
        is_pair: [Cdf<3>; 5],
        /// Whether a block skips everything.
        skip_all: [Cdf<3>; 3],
        /// Whether a block has no coefficients.
        skip: [Cdf<3>; 3],
        /// The first of two references, by context and question.
        pair_first: [[Cdf<3>; 3]; 3],
        /// The second of two references, by context and question.
        pair_second: [[Cdf<3>; 2]; 3],
        /// The only reference, by context and question.
        single: [[Cdf<3>; 6]; 3],
        /// Whether brightness has a palette, by size and context.
        has_palette: [[Cdf<3>; 3]; 7],
        /// Whether colours have one.
        has_colour_palette: [Cdf<3>; 2],
        /// The size of the palette of brightness, by that of the block.
        palette_size: [Cdf<8>; 7],
        /// The size of the palette of colours, by that of the block.
        colour_palette_size: [Cdf<8>; 7],
        /// The places in palettes of two, for brightness and colours.
        palette_2: [[Cdf<3>; 5]; 2],
        /// The same for three.
        palette_3: [[Cdf<4>; 5]; 2],
        /// The same for four.
        palette_4: [[Cdf<5>; 5]; 2],
        /// The same for five.
        palette_5: [[Cdf<6>; 5]; 2],
        /// The same for six.
        palette_6: [[Cdf<7>; 5]; 2],
        /// The same for seven.
        palette_7: [[Cdf<8>; 5]; 2],
        /// The same for eight.
        palette_8: [[Cdf<9>; 5]; 2],
        /// The change of the quantizer.
        quantizer: Cdf<5>,
        /// The change of the loop filter.
        loop_filter: Cdf<5>,
        /// The transform out of seven for blocks predicted from the frame, by
        /// size and way.
        transform_7: [[Cdf<8>; 13]; 2],
        /// The same out of five.
        transform_5: [[Cdf<6>; 13]; 3],
        /// The transform out of sixteen for other blocks, by size.
        transform_16: [Cdf<17>; 2],
        /// The same out of twelve.
        transform_12: Cdf<13>,
        /// The same out of two.
        transform_2: [Cdf<3>; 4],
        /// Whether a block overlaps others, by size.
        overlaps: [Cdf<3>; 22],
        /// Whether a block is also predicted from its edges, by size.
        inter_intra: [Cdf<3>; 3],
        /// Whether two references lead to both sides in time.
        both_sides: [Cdf<3>; 5],
        /// The signs of how colours follow brightness.
        follow_signs: Cdf<9>,
        /// Two references on the same side, by context and question.
        same_side: [[Cdf<3>; 3]; 3],
        /// Whether a wedge mixes prediction from edges and frames, by size.
        inter_intra_wedge: [Cdf<3>; 22],
        /// Whether two predictions are mixed by a mask.
        has_mask: [Cdf<3>; 6],
        /// Whether two predictions count the same.
        is_even: [Cdf<3>; 6],
        /// Whether the mask is one of differences, by size.
        mask: [Cdf<3>; 22],
        /// The way a block is also predicted from its edges, by size.
        inter_intra_mode: [Cdf<5>; 3],
        /// The wedge, by size.
        wedge: [Cdf<17>; 22],
        /// How much colours follow brightness.
        follow: [Cdf<17>; 6],
        /// Whether a unit has a Wiener filter.
        wiener: Cdf<3>,
        /// Whether a unit has a guided filter.
        guided: Cdf<3>,
        /// Which filter a unit has.
        restoration: Cdf<4>,
        /// The way brightness is predicted in frames without motion, by that
        /// of the blocks above and to the left.
        key_light_mode: [[Cdf<14>; 5]; 5],
        /// The change of the loop filter for each plane and direction.
        loop_filters: [Cdf<5>; 4],
        /// Motion between frames and within a frame.
        motion: [MotionChances; 2],
    }
}

tables! {
    /// The chances of the symbols of coefficients. Where not said otherwise
    /// the first place is that of the size and the second that of colours.
    Coefficients {
        /// Whether there are none.
        is_empty: [[Cdf<3>; 13]; 5],
        /// The range of their count for up to 16, by plane and direction.
        end_16: [[Cdf<6>; 2]; 2],
        /// The same for up to 32.
        end_32: [[Cdf<7>; 2]; 2],
        /// The same for up to 64.
        end_64: [[Cdf<8>; 2]; 2],
        /// The same for up to 128.
        end_128: [[Cdf<9>; 2]; 2],
        /// The same for up to 256.
        end_256: [[Cdf<10>; 2]; 2],
        /// The same for up to 512, by plane.
        end_512: [Cdf<11>; 2],
        /// The same for up to 1024.
        end_1024: [Cdf<12>; 2],
        /// Whether the count is in the upper half of its range.
        end_high: [[[Cdf<3>; 9]; 2]; 5],
        /// The sign of the first, by plane.
        sign: [[Cdf<3>; 3]; 2],
        /// The level of the last.
        last_level: [[[Cdf<4>; 4]; 2]; 5],
        /// The level of others.
        level: [[[Cdf<5>; 42]; 2]; 5],
        /// What is added to larger levels.
        more: [[[Cdf<5>; 21]; 2]; 5],
    }
}

/// The chances of all symbols.
#[derive(Clone, Debug)]
pub(super) struct Chances {
    /// Those of all symbols but coefficients.
    pub modes: Modes,
    /// Those of coefficients.
    pub coefficients: Coefficients,
}

/// How many numbers the chances of all symbols but coefficients have in the
/// file of tables.
const MODES_WORDS: usize = 3886;
/// How many numbers the chances of coefficients have.
const COEFFICIENTS_WORDS: usize = 3999;

impl Chances {
    /// Returns the chances frames start with that do not depend on others,
    /// given their quantizer.
    pub fn first(quantizer: i32) -> Box<Chances> {
        let mut own = Box::new(Chances {
            modes: Empty::EMPTY,
            coefficients: Empty::EMPTY,
        });
        own.modes.fill(&mut tables::words(0, MODES_WORDS));
        let range = match quantizer {
            ..=20 => 0,
            21..=60 => 1,
            61..=120 => 2,
            _ => 3,
        };
        let start = MODES_WORDS + range * COEFFICIENTS_WORDS;
        let words = &mut tables::words(start, COEFFICIENTS_WORDS);
        own.coefficients.fill(words);
        own
    }

    /// Forgets how often symbols were read, as at the start of a frame.
    pub fn settle(&mut self) {
        self.modes.settle();
        self.coefficients.settle();
    }
}
