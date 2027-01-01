//! Boxes with their sizes and places.

use crate::gaps::Gaps;
use crate::geometry::{Axes, Bounds, Offset, Sides, Size};
use crate::geometry::{Len, Logical};
use crate::inline::{ItemKind, Paragraph};
use crate::tree::BoxId;
use dom::Atom;
use std::rc::Rc;

/// A part of a text in a line.
#[derive(Clone, Debug)]
pub struct TextPart {
    /// The text it is from.
    pub paragraph: Rc<Paragraph>,
    /// The number of the item.
    pub item: u32,
    /// The first byte.
    pub start: u32,
    /// The byte after the last one.
    pub end: u32,
    /// How much space is added in each gap.
    pub stretch: f32,
    /// Where the gaps are that get wider.
    pub gaps: crate::justify::Gaps,
    /// The byte from which on there are none.
    pub gaps_end: u32,
    /// How much of its start and of its end is spaces at an end of the line,
    /// which decorations may leave out.
    pub spacers: (f32, f32),
    /// How far up from the bottom, or right from the left, its base line is.
    pub baseline: Len,
    /// Whether a mark for a word that goes on is shown after it.
    pub has_hyphen: bool,
}

impl TextPart {
    /// Returns how far a byte of the text is from its start, along the line.
    pub fn reach(&self, at: u32) -> f32 {
        let at = at.clamp(self.start, self.end);
        let item = &self.paragraph.items[self.item as usize];
        let ItemKind::Text(run) = &item.kind else {
            return 0.0;
        };
        let width = run.width(self.start - item.start, at - item.start);
        if self.stretch == 0.0 {
            return width;
        }
        let end = at.min(self.gaps_end);
        let text = &self.paragraph.text;
        let count = crate::justify::count(self.gaps, text, item, run, self.start, end);
        width + self.stretch * count as f32
    }
}

/// Lines between columns or cells.
#[derive(Clone, Debug, Default)]
pub struct Rules {
    /// Where the columns or rows are, along lines, with their sizes.
    pub across: Vec<(Len, Len)>,
    /// Where they are from line to line.
    pub down: Vec<(Len, Len)>,
    /// The names of the lines of columns and of rows, the first of each before
    /// the first track. Empty if no line has one.
    pub names: Logical<Vec<Vec<Atom>>>,
}

/// A line around cells that is shared by them.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Stroke {
    /// Its width.
    pub width: Len,
    /// How it looks.
    pub style: css::Word,
    /// Its colour.
    pub color: css::color::Rgba,
}

/// The lines of a table whose cells share them.
#[derive(Clone, Debug, Default)]
pub struct Lattice {
    /// Where columns start, and the last ends.
    pub columns: Vec<Len>,
    /// Where rows start, and the last ends.
    pub rows: Vec<Len>,
    /// The lines along rows, by row and column.
    pub across: Vec<Vec<Option<Stroke>>>,
    /// The lines along columns, by row and column.
    pub down: Vec<Vec<Option<Stroke>>>,
}

/// More about a fragment that few have.
#[derive(Clone, Debug)]
pub enum Extra {
    /// The rows and columns of a grid, with its gaps if they have lines.
    Grid(Rules, Option<Gaps>),
    /// Where the rows and columns of a table with captions are, and the lines
    /// its cells share.
    Table(Bounds, Option<Lattice>),
    /// The gaps of a flexible box or of columns, which have lines.
    Gaps(Gaps),
    /// How many columns there are, and how far one is from the next.
    Columns(u32, Len),
    /// The place of a picture in its box.
    Picture(Bounds),
    /// What may be shown at the left and right side of a line in place of what
    /// does not fit: how many of the last fragments in it are of the first, and
    /// how many of the second.
    Ellipses([usize; 2]),
}

/// What a fragment is.
#[derive(Clone, Debug)]
pub enum Shape {
    /// A block.
    Block,
    /// A line, with where its base line is.
    Line(Len),
    /// The part of an element in a line, with whether it starts and ends there
    /// and where its base line is.
    Inline(bool, bool, Len),
    /// A text.
    Text(TextPart),
}

/// A fragment in another one.
#[derive(Clone, Debug)]
pub struct Child {
    /// Where it is, from the top left corner of the other one.
    pub at: Offset,
    /// How far it is moved from there, which nothing else follows.
    pub moved: Offset,
    /// The fragment.
    pub fragment: Rc<Fragment>,
    /// Whether it is not seen, because the box around it ended before it.
    pub is_hidden: bool,
}

impl Child {
    /// Returns where it is shown.
    pub fn place(&self) -> Offset {
        self.at + self.moved
    }
}

/// Something that is placed by a box further out.
#[derive(Clone, Debug)]
pub struct Out {
    /// Its box.
    pub id: BoxId,
    /// Where it would be if it was not placed, from the top left corner.
    pub at: Offset,
    /// Which edge would be there, along lines and across them.
    pub edges: Logical<Edge>,
    /// How the lines around it run.
    pub axes: Axes,
    /// The part of the box it is in that it is placed in, if that is not all of
    /// it. Only the box that notes it may use this.
    pub area: Option<Bounds>,
}

/// An edge of a box.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Edge {
    /// The first one: left, or the start.
    #[default]
    Start,
    /// The middle.
    Center,
    /// The last one.
    End,
}

/// What a piece of a box that was cut knows about the whole box.
#[derive(Clone, Copy, Debug)]
pub struct Part {
    /// Where the piece starts in the whole box.
    pub at: Offset,
    /// The size of the whole with borders.
    pub size: Size,
    /// The widths of all its borders.
    pub border: Sides,
    /// All its paddings.
    pub padding: Sides,
}

/// A box, or a part of one, that has its size.
#[derive(Clone, Debug)]
pub struct Fragment {
    /// The box.
    pub id: BoxId,
    /// What it is.
    pub shape: Shape,
    /// The size with borders.
    pub size: Size,
    /// The widths of the borders.
    pub border: Sides,
    /// The space between borders and content.
    pub padding: Sides,
    /// The space around it that was used.
    pub margin: Sides,
    /// What is in it.
    pub children: Vec<Child>,
    /// The base line of its first line, from the first edge across lines.
    pub baseline: Option<Len>,
    /// The base line of its last line.
    pub last_baseline: Option<Len>,
    /// What boxes further out place.
    pub outs: Vec<Out>,
    /// The rectangle around all that can be scrolled to, from its corner.
    pub spill: Bounds,
    /// More about it.
    pub extra: Option<Box<Extra>>,
    /// The whole box, if this is only a piece of it whose decorations go on in
    /// others.
    pub part: Option<Box<Part>>,
    /// Whether a column or page ends in it where something asks that none does.
    pub is_bad: bool,
    /// How its lines run.
    pub axes: Axes,
    /// Whether neither it nor anything in it is seen or hit, as
    /// `position-visibility` asks for.
    pub is_hidden: bool,
    /// Whether something in it is turned, moved or made larger by a transform, so
    /// that it was elsewhere when it was laid out.
    pub is_turned: bool,
}

impl Fragment {
    /// Makes a fragment of a size without anything in it.
    pub fn new(id: BoxId, shape: Shape, size: Size, axes: Axes) -> Fragment {
        Fragment {
            id,
            shape,
            size,
            border: Sides::default(),
            padding: Sides::default(),
            margin: Sides::default(),
            children: Vec::new(),
            baseline: None,
            last_baseline: None,
            outs: Vec::new(),
            spill: Bounds::new(Offset::default(), size),
            extra: None,
            part: None,
            is_bad: false,
            axes,
            is_hidden: false,
            is_turned: false,
        }
    }

    /// Returns the rectangle around it and all that can be scrolled to in it,
    /// from its corner.
    #[inline]
    pub fn whole(&self) -> Bounds {
        let own = Bounds::new(Offset::default(), self.size);
        if self.spill == own {
            own
        } else {
            own.joined(&self.spill)
        }
    }

    /// Returns the size along lines of a kind.
    #[inline]
    pub fn logical(&self, axes: Axes) -> Logical {
        axes.size(self.size)
    }

    /// Returns the rectangle inside the borders.
    pub fn padding_box(&self) -> Bounds {
        Bounds::new(Offset::default(), self.size).inside(&self.border)
    }

    /// Returns the rectangle of the content.
    pub fn content_box(&self) -> Bounds {
        self.padding_box().inside(&self.padding)
    }
}
