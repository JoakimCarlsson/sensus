//! Finding out how large boxes are, whatever is in them.

use crate::anchor::Choice;
use crate::fonts::Book;
use crate::fragment::{Child, Edge, Extra, Fragment, Out, Shape};
use crate::geometry::{Axes, Bounds, Edges, Len, Logical, Offset, Sides, Size};
use crate::inline::Paragraph;
use crate::paging::Run;
use crate::subgrid::Lent;
use crate::table::Plan;
use crate::tree::{BoxId, Control, Kind, Natural, Page, Tree, flag};
use css::media::Device;
use css::style::Style;
use css::value::{Function, Value};
use css::{Property, Word};
use dom::{FastMap, NodeRef};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

/// The last column or page of a box whose frame is repeated in each. What goes
/// on after its end is not kept off that frame.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Ending {
    /// How far down in all of them that one starts.
    pub top: Len,
    /// How much the frames around the box take at the start of those after it.
    pub before: Len,
    /// How much they take at the end of it and of those after it.
    pub after: Len,
}

/// Where columns or pages end, for what is laid out in them.
#[derive(Clone, PartialEq, Debug)]
pub struct Pages {
    /// How high the highest one is.
    pub height: Len,
    /// All of them. The last run has no end.
    pub runs: Rc<[Run]>,
    /// How far down in all of them the box starts.
    pub at: Len,
    /// How much at the start of each the frames of boxes take that are not cut.
    pub before: Len,
    /// How much they take at the end of each.
    pub after: Len,
    /// Where the box whose frame is taken off ends, if that is known.
    pub ending: Option<Ending>,
    /// Where one ends early so that what follows stays together.
    pub stop: Option<Len>,
}

/// The room a box is given, by how its own lines run.
#[derive(Clone, PartialEq, Debug)]
pub struct Space {
    /// The room along lines.
    pub available: Len,
    /// The room across lines, if it is known.
    pub height: Option<Len>,
    /// What percentages are of.
    pub percent: Logical<Option<Len>>,
    /// What percentages of margins and paddings are of.
    pub base: Option<Len>,
    /// The size with borders it must have.
    pub fixed: Logical<Option<Len>>,
    /// Whether what is in it may take percentages of a height it must have.
    pub is_definite: bool,
    /// Whether it is only as wide as it has to be.
    pub is_tight: bool,
    /// Whether only the content decides about the size across lines.
    pub is_item: bool,
    /// Where columns or pages end.
    pub pages: Option<Pages>,
    /// Where the first base line of a cell is to be.
    pub baseline: Option<Len>,
}

impl Space {
    /// Returns the room in a box of a size.
    pub fn of(inline: Len, block: Option<Len>) -> Space {
        Space {
            available: inline,
            height: block,
            percent: Logical::new(Some(inline), block),
            base: Some(inline),
            fixed: Logical::new(None, None),
            is_definite: false,
            is_tight: false,
            is_item: false,
            pages: None,
            baseline: None,
        }
    }
}

/// The borders and paddings of a box.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Frame {
    /// The borders.
    pub border: Edges,
    /// The paddings.
    pub padding: Edges,
}

impl Frame {
    /// Returns both along lines.
    pub fn inline(&self) -> Len {
        self.border.inline() + self.padding.inline()
    }

    /// Returns both across lines.
    pub fn block(&self) -> Len {
        self.border.block() + self.padding.block()
    }

    /// Returns both before the first line.
    pub fn start(&self) -> Len {
        self.border.start + self.padding.start
    }

    /// Returns both after the last line.
    pub fn end(&self) -> Len {
        self.border.end + self.padding.end
    }

    /// Returns both at the left of lines.
    pub fn left(&self) -> Len {
        self.border.left + self.padding.left
    }

    /// Returns both at the right of lines.
    pub fn right(&self) -> Len {
        self.border.right + self.padding.right
    }
}

/// The smallest and largest size content asks for.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Range {
    /// Without anything sticking out.
    pub min: Len,
    /// Without breaking lines.
    pub max: Len,
}

impl Range {
    /// Makes one that is always the same.
    pub fn just(size: Len) -> Range {
        Range {
            min: size,
            max: size,
        }
    }

    /// Returns it with something added.
    #[must_use]
    pub fn plus(self, more: Len) -> Range {
        Range {
            min: self.min + more,
            max: self.max + more,
        }
    }

    /// Returns the largest of two.
    #[must_use]
    pub fn joined(self, other: Range) -> Range {
        Range {
            min: self.min.max(other.min),
            max: self.max.max(other.max),
        }
    }

    /// Returns the size that fits into some room.
    pub fn fit(self, room: Len) -> Len {
        self.max.min(self.min.max(room))
    }
}

/// How far the letters of a box go up and down, and how far a line goes for it.
pub type LetterSizes = (Len, Len, Len, Len);

/// What was found out about a box.
#[derive(Default)]
pub struct Known {
    /// Its lines.
    paragraph: Option<Rc<Paragraph>>,
    /// Its cells.
    plan: Option<Rc<Plan>>,
    /// The sizes its content asks for.
    range: Option<Range>,
    /// Those that depend on how high its content is, by that height.
    ranges: Vec<(Option<Len>, Range)>,
    /// How far its letters go up and down, and how far lines go for it, unless
    /// the style is that of a first line.
    letters: Option<LetterSizes>,
    /// How it was laid out for some rooms.
    layouts: Vec<(Space, Rc<Fragment>)>,
}

/// What percentages of sizes across the lines of a box are of.
#[derive(Clone, Copy)]
struct Whole {
    /// The size, if it is known.
    size: Option<Len>,
    /// Whether the lines of the box run down.
    is_vertical: bool,
}

/// Lays out the boxes of a page.
pub struct Engine<'a> {
    /// The boxes.
    pub tree: &'a Tree,
    /// How the lines of each box run.
    axes: Vec<Axes>,
    /// The style without any declaration.
    usual: Rc<Style>,
    /// Whether any box asks for its first or last lines to be trimmed.
    pub trims_text: bool,
    /// The page.
    pub page: &'a dyn Page,
    /// The fonts.
    pub book: Rc<Book>,
    /// What the page is shown on.
    pub device: Device,
    /// Whether the first line of a block is laid out, for which boxes have
    /// styles of their own.
    pub is_first: Cell<bool>,
    /// The styles of lines whose letters have another size than usual.
    pub fits: crate::fit::Fits,
    /// What is known about boxes.
    pub(crate) known: RefCell<Vec<Known>>,
    /// Whether something was asked that can have another answer although no box
    /// changed.
    pub(crate) is_fleeting: Cell<bool>,
    /// The rows and columns lent to grids, by box.
    pub lent: RefCell<HashMap<u32, Logical<Option<Lent>>>>,
    /// The parts of grids that boxes further in are placed in, by box.
    pub areas: RefCell<HashMap<u32, Bounds>>,
    /// The fallbacks boxes placed by anchors were given, by box.
    pub chosen: RefCell<FastMap<u32, Choice>>,
    /// What percentages of heights are of in the box that is asked for its
    /// sizes, if one is. That may not be known.
    whole: Cell<Option<Whole>>,
    /// Whether something asked for that.
    asked: Cell<bool>,
    /// The languages of nodes.
    languages: RefCell<FastMap<NodeRef, Rc<str>>>,
}

/// Reports whether a value asks for the size of the content.
pub fn is_content_size(value: &Value) -> bool {
    matches!(
        value,
        Value::Word(Word::MIN_CONTENT | Word::MAX_CONTENT | Word::FIT_CONTENT)
    )
}

/// Returns the `calc-size()` a value is, if it is one.
pub fn as_calc_size(value: &Value) -> Option<&Function> {
    value
        .as_function()
        .filter(|function| function.name == Word::CALC_SIZE)
}

/// Returns what a `calc-size()` is based on in the end, behind all others it
/// is wrapped around.
pub fn size_basis(function: &Function) -> &Value {
    let mut basis = &function.items[0];
    while let Some(inner) = as_calc_size(basis) {
        basis = &inner.items[0];
    }
    basis
}

/// Reports whether a value is a `calc-size()` based on `auto`.
pub fn is_sized_auto(value: &Value) -> bool {
    as_calc_size(value).is_some_and(|function| size_basis(function).is(Word::AUTO))
}

/// Works out the second part of a `calc-size()`, where `size` is what it is
/// based on and 100% are `whole`.
fn sized_by(value: &Value, size: f64, whole: f64) -> Option<f64> {
    match value {
        Value::Word(Word::SIZE) => Some(size),
        Value::Calc(calc) => {
            let known = calc.map(&|leaf| match leaf {
                Value::Word(Word::SIZE) => Value::px(size),
                other => other.clone(),
            });
            Value::Calc(Rc::new(known)).resolve(whole)
        }
        other => other.resolve(whole),
    }
}

/// Returns the length of a value, where 100% are `whole`. Nothing is returned
/// for keywords and for percentages of something unknown.
#[inline]
pub fn length(value: &Value, whole: Option<Len>) -> Option<Len> {
    match value {
        Value::Size(pixels, css::Unit::Px) => Some(Len::px(*pixels)),
        Value::Word(_) => None,
        Value::Percent(percent) => {
            let whole = whole?.to_f64();
            Some(Len::px(percent * whole / 100.0))
        }
        _ => match whole {
            Some(whole) => value.resolve(whole.to_f64()).map(Len::px),
            None if value.has_percent() => None,
            None => value.resolve(0.0).map(Len::px),
        },
    }
}

/// The properties for a size along the page: the size, the smallest and the
/// largest.
type SizeNames = (Property, Property, Property);

/// Those for the width.
const WIDTHS: SizeNames = (Property::WIDTH, Property::MIN_WIDTH, Property::MAX_WIDTH);
/// Those for the height.
const HEIGHTS: SizeNames = (Property::HEIGHT, Property::MIN_HEIGHT, Property::MAX_HEIGHT);

/// The margins by side.
pub const MARGINS: [Property; 4] = [
    Property::MARGIN_TOP,
    Property::MARGIN_RIGHT,
    Property::MARGIN_BOTTOM,
    Property::MARGIN_LEFT,
];
/// The paddings by side.
pub const PADDINGS: [Property; 4] = [
    Property::PADDING_TOP,
    Property::PADDING_RIGHT,
    Property::PADDING_BOTTOM,
    Property::PADDING_LEFT,
];
/// The widths of borders by side.
const BORDERS: [Property; 4] = [
    Property::BORDER_TOP_WIDTH,
    Property::BORDER_RIGHT_WIDTH,
    Property::BORDER_BOTTOM_WIDTH,
    Property::BORDER_LEFT_WIDTH,
];
/// The places of moved boxes by side.
pub const INSETS: [Property; 4] = [
    Property::TOP,
    Property::RIGHT,
    Property::BOTTOM,
    Property::LEFT,
];

/// Returns the names of the size along lines and that across them.
pub fn size_names(axes: Axes) -> (SizeNames, SizeNames) {
    if axes.is_vertical {
        (HEIGHTS, WIDTHS)
    } else {
        (WIDTHS, HEIGHTS)
    }
}

/// Collects what is in a box until its size is known.
pub struct Builder {
    /// The box.
    pub id: BoxId,
    /// How its lines run.
    pub axes: Axes,
    /// What is in it, with places along lines.
    pub children: Vec<(Logical, Rc<Fragment>)>,
    /// The numbers of children that are hidden.
    pub hidden: Vec<usize>,
    /// The sizes that percentages of how far children are moved are of, by
    /// number, where those are not that of the content.
    pub areas: Vec<Logical<Option<Len>>>,
    /// What is placed further out, with places along lines.
    pub outs: Vec<(Logical, Out)>,
    /// The base line of the first line.
    pub baseline: Option<Len>,
    /// That of the last line.
    pub last_baseline: Option<Len>,
    /// Borders and paddings.
    pub frame: Frame,
    /// Whether percentages of the height mean something.
    pub is_definite: bool,
    /// Where its content ends across lines, with the margins there.
    pub reach: Option<Len>,
    /// More about it.
    pub extra: Option<Box<Extra>>,
    /// Whether a column or page ends in it where something asks that none does.
    pub is_bad: bool,
}

impl Builder {
    /// Moves everything that was put into the box down.
    pub fn shift(&mut self, down: Len) {
        for (at, _) in &mut self.children {
            at.block += down;
        }
        for (at, _) in &mut self.outs {
            at.block += down;
        }
        self.baseline = self.baseline.map(|line| line + down);
        self.last_baseline = self.last_baseline.map(|line| line + down);
        if let Some(Extra::Gaps(gaps)) = self.extra.as_deref_mut() {
            gaps.origin.block += down;
        }
    }

    /// Starts a box.
    pub fn new(id: BoxId, axes: Axes, frame: Frame) -> Builder {
        Builder {
            id,
            axes,
            children: Vec::new(),
            hidden: Vec::new(),
            areas: Vec::new(),
            outs: Vec::new(),
            baseline: None,
            last_baseline: None,
            frame,
            is_definite: false,
            reach: None,
            extra: None,
            is_bad: false,
        }
    }

    /// Adds a fragment.
    pub fn add(&mut self, at: Logical, fragment: Rc<Fragment>) {
        self.children.push((at, fragment));
    }

    /// Adds a fragment that is not seen.
    pub fn add_hidden(&mut self, at: Logical, fragment: Rc<Fragment>) {
        self.hidden.push(self.children.len());
        self.children.push((at, fragment));
    }

    /// Adds a fragment that is in a part of the box of a size.
    pub fn add_in(&mut self, at: Logical, fragment: Rc<Fragment>, area: Logical<Option<Len>>) {
        self.areas.push(area);
        self.add(at, fragment);
    }

    /// Adds a fragment whose base lines are those of the box.
    pub fn add_with_baseline(&mut self, at: Logical, fragment: Rc<Fragment>) {
        if fragment.axes.is_parallel(self.axes) {
            if self.baseline.is_none() {
                self.baseline = fragment.baseline.map(|own| own + at.block);
            }
            if let Some(own) = fragment.last_baseline {
                self.last_baseline = Some(own + at.block);
            }
        }
        self.add(at, fragment);
    }

    /// Notes something that is placed further out.
    pub fn add_out(&mut self, id: BoxId, at: Logical, edges: Logical<Edge>) {
        let axes = self.axes;
        let out = Out {
            id,
            at: Offset::default(),
            edges,
            axes,
            area: None,
        };
        self.outs.push((at, out));
    }

    /// Notes something that is placed in a part of this box.
    pub fn add_out_in(&mut self, id: BoxId, at: Logical, edges: Logical<Edge>, area: Bounds) {
        self.add_out(id, at, edges);
        if let Some((_, out)) = self.outs.last_mut() {
            out.area = Some(area);
        }
    }
}

impl<'a> Engine<'a> {
    /// Gets ready to lay out boxes.
    pub fn new(tree: &'a Tree, page: &'a dyn Page) -> Engine<'a> {
        let mut known = Vec::new();
        known.resize_with(tree.boxes.len(), Known::default);
        let mut last: Option<(&Style, Axes)> = None;
        let ways = tree.boxes.iter().map(|own| match last {
            Some((style, axes)) if style.shares_group(&own.style, Property::DIRECTION) => axes,
            _ => {
                let axes = Axes::of(&own.style);
                last = Some((&own.style, axes));
                axes
            }
        });
        let axes = ways.collect();
        let book = page.book();
        book.runs.turn();
        Engine {
            tree,
            axes,
            usual: Style::initial(),
            trims_text: crate::trim::has_trims(tree),
            page,
            book,
            device: page.device(),
            is_first: Cell::new(false),
            fits: Default::default(),
            known: RefCell::new(known),
            is_fleeting: Cell::new(false),
            lent: RefCell::default(),
            areas: RefCell::default(),
            chosen: RefCell::default(),
            languages: RefCell::default(),
            whole: Cell::new(None),
            asked: Cell::new(false),
        }
    }

    /// Returns the style of a box.
    #[inline(always)]
    pub fn style(&self, id: BoxId) -> &Rc<Style> {
        if self.is_first.get() || self.fits.is_on() {
            return self.special_style(id);
        }
        &self.tree[id].style
    }

    /// Returns the style of a box in a line whose letters differ from those of
    /// others: the first one, or one that is made to fit.
    #[cold]
    #[inline(never)]
    fn special_style(&self, id: BoxId) -> &Rc<Style> {
        let own = &self.tree[id];
        let (usual, is_first) = match &own.first_line {
            Some(style) if self.is_first.get() => (style, true),
            _ => (&own.style, false),
        };
        if self.fits.is_on() {
            return self.fits.style(id, is_first, usual);
        }
        usual
    }

    /// Returns how the lines of a box run.
    pub fn axes(&self, id: BoxId) -> Axes {
        self.axes[id.0 as usize]
    }

    /// Returns the language of a node, empty if it is unknown. It is remembered
    /// for the nodes that say it and for those around the one asked for.
    pub fn language(&self, node: NodeRef) -> Rc<str> {
        let mut known = self.languages.borrow_mut();
        let mut open = Vec::new();
        let mut next = Some(node);
        let mut found = None;
        while let Some(at) = next.filter(|_| found.is_none()) {
            found = known.get(&at).cloned();
            if found.is_none() {
                found = css::own_language(at).map(Rc::from);
                if at != node || found.is_some() {
                    open.push(at);
                }
            }
            next = css::language_parent(at);
        }
        let found = found.unwrap_or_else(|| css::pragma_language(node).into());
        for at in open {
            known.insert(at, found.clone());
        }
        found
    }

    /// Returns the lines of a box, which are prepared once.
    pub fn paragraph(&self, id: BoxId) -> Rc<Paragraph> {
        if let Some(known) = &self.known.borrow()[id.0 as usize].paragraph {
            return known.clone();
        }
        let made = Rc::new(self.prepare(id));
        self.known.borrow_mut()[id.0 as usize].paragraph = Some(made.clone());
        made
    }

    /// Returns how far the letters of a box go, which is worked out once for its
    /// usual style.
    pub fn letter_sizes(&self, id: BoxId) -> LetterSizes {
        if self.is_first.get() || self.fits.is_on() {
            return self.find_letter_sizes(id);
        }
        if let Some(known) = self.known.borrow()[id.0 as usize].letters {
            return known;
        }
        let made = self.find_letter_sizes(id);
        self.known.borrow_mut()[id.0 as usize].letters = Some(made);
        made
    }

    /// Returns the cells of a table, which are found once.
    pub fn plan_of(&self, id: BoxId) -> Rc<Plan> {
        if let Some(known) = &self.known.borrow()[id.0 as usize].plan {
            return known.clone();
        }
        let made = Rc::new(self.make_plan(id));
        self.known.borrow_mut()[id.0 as usize].plan = Some(made.clone());
        made
    }

    /// Returns the borders and paddings of a box, where percentages are of
    /// `base`.
    pub fn frame(&self, id: BoxId, base: Option<Len>) -> Frame {
        let style = self.style(id);
        let axes = self.axes(id);
        if let Some(border) = self.shared_border(id) {
            let is_table = matches!(self.tree[id].kind, Kind::Table);
            let padding = if is_table {
                Edges::default()
            } else {
                self.padding(id, base)
            };
            return Frame { border, padding };
        }
        if style.shares_group(&self.usual, Property::PADDING_TOP)
            && style.shares_group(&self.usual, Property::BORDER_TOP_WIDTH)
        {
            return Frame::default();
        }
        if self.tree[id].is_table_part() {
            return Frame::default();
        }
        let padding = self.padding(id, base);
        let border = Sides::from_fn(|side| Len::px(style.px(BORDERS[side])));
        Frame {
            border: axes.edges(&border),
            padding,
        }
    }

    /// Returns the paddings of a box.
    fn padding(&self, id: BoxId, base: Option<Len>) -> Edges {
        let style = self.style(id);
        let base = base.unwrap_or(Len::ZERO);
        let padding = Sides::from_fn(|side| {
            length(style.get(PADDINGS[side]), Some(base))
                .unwrap_or_default()
                .or_zero()
        });
        self.axes(id).edges(&padding)
    }

    /// Returns the margins of a box, nothing for `auto`, by how the lines of
    /// `axes` run.
    pub fn margins(&self, id: BoxId, axes: Axes, base: Option<Len>) -> Edges<Option<Len>> {
        let style = self.style(id);
        let own = &self.tree[id];
        if style.shares_group(&self.usual, Property::MARGIN_TOP)
            || own.is_table_part()
            || matches!(own.kind, Kind::Cell)
        {
            return Edges {
                left: Some(Len::ZERO),
                right: Some(Len::ZERO),
                start: Some(Len::ZERO),
                end: Some(Len::ZERO),
            };
        }
        let base = base.unwrap_or(Len::ZERO);
        let sides = Sides::from_fn(|side| length(style.get(MARGINS[side]), Some(base)));
        axes.edges(&sides)
    }

    /// Returns the margins of a box, where `auto` is nothing.
    pub fn plain_margins(&self, id: BoxId, axes: Axes, base: Option<Len>) -> Edges {
        let own = self.margins(id, axes, base);
        Edges {
            left: own.left.unwrap_or_default(),
            right: own.right.unwrap_or_default(),
            start: own.start.unwrap_or_default(),
            end: own.end.unwrap_or_default(),
        }
    }

    /// Returns the margins that count when a box is as large as the one around
    /// it. Those of a block that may stick out at the start or end of a block
    /// around it do not.
    fn filled_margins(&self, id: BoxId, base: Option<Len>) -> Edges {
        let axes = self.axes(id);
        let margins = self.plain_margins(id, axes, base);
        let own = &self.tree[id];
        if !own.is_in_flow() || own.is_inline_level() {
            return margins;
        }
        let is_passed = |id: BoxId| {
            let own = &self.tree[id];
            let is_wrapper = own.is(flag::ANONYMOUS) && matches!(own.kind, Kind::Block);
            id != BoxId::VIEW && (is_wrapper || own.is_inline_box())
        };
        let mut holder = own.parent;
        while is_passed(holder) {
            holder = self.tree[holder].parent;
        }
        let is_apart = holder == BoxId::VIEW || self.tree[holder].is(flag::CONTEXT);
        if is_apart || !matches!(self.tree[holder].kind, Kind::Block) {
            return margins;
        }
        let around = self.axes(holder);
        let frame = self.frame(holder, base);
        let mut edges = around.edges(&axes.from_edges(&margins));
        if frame.start() == Len::ZERO {
            edges.start = Len::ZERO;
        }
        if frame.end() == Len::ZERO {
            edges.end = Len::ZERO;
        }
        axes.edges(&around.from_edges(&edges))
    }

    /// Reports whether a box scrolls along the side `size` is the property of,
    /// so that its content does not decide about its smallest size there.
    pub fn scrolls_along(&self, id: BoxId, size: Property) -> bool {
        let overflow = if size == Property::WIDTH {
            Property::OVERFLOW_X
        } else {
            Property::OVERFLOW_Y
        };
        self.tree[id].is(flag::CLIPS) && self.style(id).word(overflow) != Word::CLIP
    }

    /// Reports whether sizes of a box are those with borders.
    fn counts_borders(&self, id: BoxId) -> bool {
        self.style(id).word(Property::BOX_SIZING) == Word::BORDER_BOX
    }

    /// Returns the size with borders for a size that was asked for.
    pub fn with_frame(&self, id: BoxId, size: Len, frame: Len) -> Len {
        if self.counts_borders(id) {
            size.max(frame)
        } else {
            size.or_zero() + frame
        }
    }

    /// Returns the width for a height of 1 that a style asks for, and whether
    /// that of a picture is preferred.
    pub fn asked_ratio(&self, id: BoxId) -> Option<(f64, bool)> {
        let value = self.style(id).get(Property::ASPECT_RATIO);
        let own = &self.tree[id];
        let is_cell = matches!(own.kind, Kind::Cell) && own.control.is_none();
        if value.is(Word::AUTO) || own.is_table_part() || is_cell {
            return None;
        }
        let numbers: Vec<f64> = value.items().iter().filter_map(Value::number).collect();
        let ratio = numbers.first()? / numbers.get(1).copied().unwrap_or(1.0);
        let is_auto = value.items().iter().any(|item| item.is(Word::AUTO));
        (ratio.is_finite() && ratio > 0.0).then_some((ratio, is_auto))
    }

    /// Returns the size along lines for a size across them of 1 a box keeps,
    /// and whether that is about the size with borders.
    pub fn ratio(&self, id: BoxId) -> Option<(f64, bool)> {
        let axes = self.axes(id);
        let natural = self.tree[id].natural().and_then(|own| own.ratio);
        let (ratio, with_borders) = match (self.asked_ratio(id), natural) {
            (Some((_, true)), Some(natural)) => (natural, false),
            (Some((asked, is_auto)), _) => (asked, !is_auto && self.counts_borders(id)),
            (None, Some(natural)) => (natural, false),
            (None, None) => return None,
        };
        let ratio = if axes.is_vertical { 1.0 / ratio } else { ratio };
        Some((ratio, with_borders))
    }

    /// Returns the size with borders along lines that goes with one across
    /// them.
    pub fn from_block(&self, id: BoxId, frame: &Frame, block: Len) -> Option<Len> {
        let (ratio, with_borders) = self.ratio(id)?;
        Some(if with_borders {
            block.times(ratio).max(frame.inline())
        } else {
            (block - frame.block()).or_zero().times(ratio) + frame.inline()
        })
    }

    /// Returns the size with borders across lines that goes with one along
    /// them.
    pub fn from_inline(&self, id: BoxId, frame: &Frame, inline: Len) -> Option<Len> {
        let (ratio, with_borders) = self.ratio(id)?;
        Some(if with_borders {
            inline.times(1.0 / ratio).max(frame.block())
        } else {
            (inline - frame.inline()).or_zero().times(1.0 / ratio) + frame.block()
        })
    }

    /// Returns the size with borders that a `calc-size()` stands for, where
    /// percentages are of `percent` and the frame is `frame` thick on this
    /// side. `basis` returns the size with borders that a keyword stands for,
    /// or `auto` for a percentage of something unknown. Nothing is returned if
    /// what it is based on cannot be known.
    pub fn calc_size(
        &self,
        id: BoxId,
        function: &Function,
        percent: Option<Len>,
        frame: Len,
        basis: &dyn Fn(&Value) -> Option<Len>,
    ) -> Option<Len> {
        let [first, .., sum] = function.items.as_slice() else {
            return None;
        };
        let based = match first {
            Value::Word(Word::ANY) => Some(frame),
            Value::Word(_) => basis(first),
            _ => match as_calc_size(first) {
                Some(inner) => self.calc_size(id, inner, percent, frame, basis),
                None => match length(first, percent) {
                    Some(size) => Some(self.with_frame(id, size, frame)),
                    None => basis(&Value::Word(Word::AUTO)),
                },
            },
        }?;
        let inner = if self.counts_borders(id) {
            based
        } else {
            (based - frame).or_zero()
        };
        let whole = percent.unwrap_or(Len::ZERO).to_f64();
        let size = sized_by(sum, inner.to_f64(), whole)?;
        Some(self.with_frame(id, Len::px(size.max(0.0)), frame))
    }

    /// Returns the size with borders along lines that a value stands for, or
    /// nothing for `auto`, `none` and what cannot be known.
    pub fn inline_of(
        &self,
        id: BoxId,
        value: &Value,
        space: &Space,
        frame: &Frame,
        room: Len,
    ) -> Option<Len> {
        if let Some(size) = length(value, space.percent.inline) {
            return Some(self.with_frame(id, size, frame.inline()));
        }
        let content = || {
            let own = self.sized_range(id, space, frame);
            own.plus(frame.inline())
        };
        if let Some(function) = as_calc_size(value) {
            let percent = space.percent.inline;
            if percent.is_none() && value.has_percent() {
                return None;
            }
            let keyword = |basis: &Value| match basis {
                Value::Word(Word::AUTO) => Some(self.auto_inline(id, space, frame, room)),
                Value::Word(Word::CONTENT) => {
                    self.inline_of(id, &Value::Word(Word::MAX_CONTENT), space, frame, room)
                }
                basis => self.inline_of(id, basis, space, frame, room),
            };
            return self.calc_size(id, function, percent, frame.inline(), &keyword);
        }
        match value {
            Value::Word(Word::MIN_CONTENT) => Some(content().min),
            Value::Word(Word::MAX_CONTENT) => Some(content().max),
            Value::Word(Word::FIT_CONTENT) => Some(content().fit(room)),
            Value::Word(Word::STRETCH | Word::WEBKIT_FILL_AVAILABLE) => {
                let margins = self.plain_margins(id, self.axes(id), space.base);
                let more = margins.inline() - self.filled_margins(id, space.base).inline();
                (!room.is_endless()).then(|| (room + more).max(frame.inline()))
            }
            Value::Function(function) if function.name == Word::FIT_CONTENT => {
                let limit = length(function.items.first()?, space.percent.inline)?;
                let margins = self.plain_margins(id, self.axes(id), space.base);
                Some(content().fit((limit - margins.inline()).max(frame.inline())))
            }
            Value::Function(function) if function.name == Word::STRETCH => {
                let size = length(function.items.first()?, space.percent.inline)?;
                let margins = self.plain_margins(id, self.axes(id), space.base);
                Some((size - margins.inline()).max(frame.inline()))
            }
            _ => None,
        }
    }

    /// Returns the sizes the content of a box asks for, where a height that is
    /// known decides if the box keeps a ratio.
    pub fn sized_range(&self, id: BoxId, space: &Space, frame: &Frame) -> Range {
        if self.ratio(id).is_some()
            && let Some(block) = self.known_block(id, space, frame)
            && let Some(inline) = self.from_block(id, frame, block)
        {
            return Range::just(inline - frame.inline());
        }
        let base = space.percent.inline;
        let height = self.height_inside(id, space, frame);
        if base.is_some() && self.has_open_columns(id) {
            return self.grid_range(id, base, height);
        }
        let was_asked = self.asked.replace(false);
        let range = self.range(id, height);
        let passes = self.asked.get() && self.passes_height(id);
        self.asked.set(was_asked || passes);
        range
    }

    /// Reports whether percentages of heights in a box are of what those of the
    /// box itself are of.
    pub fn passes_height(&self, id: BoxId) -> bool {
        let own = &self.tree[id];
        if !matches!(own.kind, Kind::Block) || own.control.is_some() {
            return false;
        }
        let (_, (size, ..)) = size_names(self.axes(id));
        own.is(flag::ANONYMOUS)
            || self.tree.is_quirky
                && !own.is(flag::OUT)
                && own.style.get(size).is(Word::AUTO)
                && self.asked_ratio(id).is_none()
    }

    /// Returns the height of the content of a box, as far as it is known without
    /// looking at the content.
    pub fn height_inside(&self, id: BoxId, space: &Space, frame: &Frame) -> Option<Len> {
        if self.tree[id].is(flag::ANONYMOUS) && self.passes_height(id) {
            return space.percent.block;
        }
        let own = &self.tree[id];
        let is_cell = matches!(own.kind, Kind::Cell) && own.control.is_none();
        if is_cell && space.is_item && space.fixed.block.is_none() {
            return None;
        }
        let known = if space.fixed.block.is_some() && !space.is_definite {
            let mut free = space.clone();
            free.fixed.block = None;
            self.known_block(id, &free, frame).and(space.fixed.block)
        } else {
            self.known_block(id, space, frame)
        };
        match known {
            Some(known) => Some((known - frame.block()).or_zero()),
            None if space.fixed.block.is_none() && self.passes_height(id) => space.percent.block,
            None => None,
        }
    }

    /// Runs something while percentages of sizes across the lines of a box, that
    /// run as `axes`, are of `size`.
    pub fn with_whole<T>(&self, axes: Axes, size: Option<Len>, run: impl FnOnce() -> T) -> T {
        let is_vertical = axes.is_vertical;
        let before = self.whole.replace(Some(Whole { size, is_vertical }));
        let was_asked = self.asked.get();
        let made = run();
        self.whole.set(before);
        self.asked.set(was_asked);
        made
    }

    /// Reports whether the sizes a box asks for, as far as they are known, depend
    /// on how high it is.
    pub fn is_height_led(&self, id: BoxId) -> bool {
        !self.known.borrow()[id.0 as usize].ranges.is_empty()
    }

    /// Returns what percentages of the size of a box across its lines are of
    /// while the sizes it asks for are found. Nothing is returned for boxes whose
    /// lines do not run as those of the box around it.
    fn whole_of(&self, id: BoxId) -> Option<Len> {
        match self.whole.get() {
            Some(whole) if whole.is_vertical != self.axes(id).is_vertical => None,
            Some(whole) => {
                self.asked.set(true);
                whole.size
            }
            None => self.styled_base(id),
        }
    }

    /// Returns the smallest size with borders along lines of a box that does not
    /// ask for one: that of its content if its height decides how wide it is.
    fn automatic_least(&self, id: BoxId, space: &Space, frame: &Frame) -> Len {
        let size = size_names(self.axes(id)).0.0;
        let is_flexible = self.asked_ratio(id).is_some()
            && !self.tree[id].is_replaced()
            && !self.scrolls_along(id, size)
            && !space.is_item
            && (self.style(id).get(size).is(Word::AUTO)
                || is_content_size(self.style(id).get(size)))
            && self.known_block(id, space, frame).is_some();
        if !is_flexible {
            return frame.inline();
        }
        self.range(id, self.height_inside(id, space, frame)).min + frame.inline()
    }

    /// Returns the table a cell is in, whose lines decide how its rows run.
    fn table_of(&self, cell: BoxId) -> BoxId {
        let mut at = self.tree[cell].parent;
        while at != BoxId::VIEW && self.tree[at].is_table_part() {
            at = self.tree[at].parent;
        }
        at
    }

    /// Returns the smallest and largest size with borders along lines that a box
    /// that keeps a ratio has because of its limits across them.
    pub fn shared_limits(
        &self,
        id: BoxId,
        space: &Space,
        frame: &Frame,
    ) -> (Option<Len>, Option<Len>) {
        if self.asked_ratio(id).is_none() || self.tree[id].is_replaced() {
            return (None, None);
        }
        let ((size, ..), (_, least, most)) = size_names(self.axes(id));
        let style = self.style(id);
        let is_sized = length(style.get(size), space.percent.inline).is_some();
        if is_sized || self.known_block(id, space, frame).is_some() {
            return (None, None);
        }
        let read = |name: Property| {
            let block = self.block_of(id, style.get(name), space, frame)?;
            self.from_block(id, frame, block)
        };
        (read(least), read(most))
    }

    /// Returns the smallest and largest size with borders along lines.
    pub fn inline_limits(
        &self,
        id: BoxId,
        space: &Space,
        frame: &Frame,
        room: Len,
    ) -> (Len, Option<Len>) {
        let style = self.style(id);
        let ((_, least, most), _) = size_names(self.axes(id));
        let max = self.inline_of(id, style.get(most), space, frame, room);
        let value = style.get(least);
        let automatic = || {
            let least = self.automatic_least(id, space, frame);
            max.map_or(least, |max| least.min(max))
        };
        let min = if value.is(Word::AUTO) {
            automatic()
        } else if let Some(function) = as_calc_size(value).filter(|_| is_sized_auto(value)) {
            let percent = space.percent.inline;
            self.calc_size(
                id,
                function,
                percent,
                frame.inline(),
                &|_| Some(automatic()),
            )
            .unwrap_or(frame.inline())
        } else {
            self.inline_of(id, value, space, frame, room)
                .unwrap_or(frame.inline())
        };
        let min = min.max(frame.inline());
        let (shared_min, shared_max) = self.shared_limits(id, space, frame);
        let max = match (max, shared_max.map(|shared| shared.max(min))) {
            (Some(max), Some(shared)) => Some(max.min(shared)),
            (max, shared) => max.or(shared),
        };
        let min = shared_min.map_or(min, |shared| {
            min.max(max.map_or(shared, |max| shared.min(max)))
        });
        (min, max)
    }

    /// Returns the size with borders across lines that is known without looking
    /// at the content.
    pub fn known_block(&self, id: BoxId, space: &Space, frame: &Frame) -> Option<Len> {
        if let Some(fixed) = space.fixed.block {
            return Some(fixed);
        }
        let (_, (size, least, most)) = size_names(self.axes(id));
        let style = self.style(id);
        let known = self.block_of(id, style.get(size), space, frame)?;
        let max = self.block_of(id, style.get(most), space, frame);
        let min = self.block_of(id, style.get(least), space, frame);
        let known = max.map_or(known, |max| known.min(max));
        Some(min.map_or(known, |min| known.max(min)))
    }

    /// Returns the size with borders across lines that a value stands for, or
    /// nothing if that depends on the content.
    pub fn block_of(&self, id: BoxId, value: &Value, space: &Space, frame: &Frame) -> Option<Len> {
        if let Some(size) = length(value, space.percent.block) {
            return Some(self.with_frame(id, size, frame.block()));
        }
        let is_stretch = matches!(
            value,
            Value::Word(Word::STRETCH | Word::WEBKIT_FILL_AVAILABLE)
        );
        if is_stretch && let Some(height) = space.height {
            let margins = self.filled_margins(id, space.base);
            return Some((height - margins.block()).max(frame.block()));
        }
        if let Some(function) = as_calc_size(value) {
            let percent = space.percent.block;
            let keyword = |basis: &Value| match basis {
                Value::Word(Word::STRETCH | Word::WEBKIT_FILL_AVAILABLE) => {
                    self.block_of(id, basis, space, frame)
                }
                _ => None,
            };
            return self.calc_size(id, function, percent, frame.block(), &keyword);
        }
        if let Value::Function(function) = value
            && function.name == Word::STRETCH
        {
            let size = length(function.items.first()?, space.percent.block)?;
            let margins = self.plain_margins(id, self.axes(id), space.base);
            return Some((size - margins.block()).max(frame.block()));
        }
        None
    }

    /// Returns the smallest and largest size with borders across lines, where
    /// that of the content may matter.
    pub fn block_limits(
        &self,
        id: BoxId,
        space: &Space,
        frame: &Frame,
        content: Len,
    ) -> (Len, Option<Len>) {
        let style = self.style(id);
        let (_, (_, least, most)) = size_names(self.axes(id));
        let read = |value: &Value, is_least: bool| {
            self.block_of(id, value, space, frame).or_else(|| {
                if let Some(function) = as_calc_size(value) {
                    let percent = space.percent.block;
                    let based = |basis: &Value| match basis {
                        Value::Word(Word::AUTO) if is_least => Some(frame.block()),
                        _ => Some(content),
                    };
                    return self.calc_size(id, function, percent, frame.block(), &based);
                }
                is_content_size(value).then_some(content)
            })
        };
        let max = read(style.get(most), false);
        let cyclic = || {
            let least = length(style.get(least), Some(Len::ZERO))?;
            Some(self.with_frame(id, least, frame.block()))
        };
        let min = read(style.get(least), true).or_else(cyclic);
        let min = min.unwrap_or(frame.block());
        (min.max(frame.block()), max)
    }

    /// Returns the size with borders across lines. `content` is what the
    /// content needs, with borders, and `inline` the size along lines.
    pub fn block_size(
        &self,
        id: BoxId,
        space: &Space,
        frame: &Frame,
        inline: Len,
        content: Len,
    ) -> Len {
        if let Some(fixed) = space.fixed.block {
            return fixed.max(frame.block());
        }
        if space.is_item {
            return content.max(frame.block());
        }
        let (_, (size, least, _)) = size_names(self.axes(id));
        let value = self.style(id).get(size);
        let known = self.block_of(id, value, space, frame);
        let content = match self.quirky_height(id, space) {
            Some(least) if value.is(Word::AUTO) => content.max(least),
            _ => content,
        };
        let content = if self.tree[id].is(flag::SIZED_BLOCK) {
            self.contained_size(id, false) + frame.block()
        } else {
            content
        };
        let known = known.or_else(|| {
            let is_open = matches!(value, Value::Word(_) | Value::Percent(_) | Value::Calc(_));
            if !is_open {
                return None;
            }
            let own = self.from_inline(id, frame, inline)?;
            let holds = self.style(id).get(least).is(Word::AUTO)
                && !self.scrolls_along(id, size)
                && !self.tree[id].is_replaced();
            Some(if holds { own.max(content) } else { own })
        });
        let known = known.or_else(|| {
            let function = as_calc_size(value)?;
            let based = |_: &Value| {
                let shaped = (self.asked_ratio(id).is_some() && !self.tree[id].is_replaced())
                    .then(|| self.from_inline(id, frame, inline))
                    .flatten();
                Some(shaped.unwrap_or(content))
            };
            let percent = space.percent.block;
            self.calc_size(id, function, percent, frame.block(), &based)
        });
        let cell = &self.tree[id];
        if matches!(cell.kind, Kind::Cell)
            && cell.control.is_none()
            && self.axes(id).is_parallel(self.axes(self.table_of(id)))
        {
            return content.max(frame.block());
        }
        let own = Some(id).filter(|id| {
            let is_open = is_content_size(value) || value.is(Word::AUTO);
            is_open && self.asked_ratio(*id).is_some() && !self.tree[*id].is_replaced()
        });
        let shared = own.and_then(|id| self.from_inline(id, frame, inline));
        let (min, max) = self.block_limits(id, space, frame, shared.unwrap_or(content));
        let size = known.unwrap_or(content);
        max.map_or(size, |max| size.min(max)).max(min)
    }

    /// Returns the least size of the outermost boxes of a page made for old
    /// browsers, which fill the window.
    fn quirky_height(&self, id: BoxId, space: &Space) -> Option<Len> {
        let own = &self.tree[id];
        let is_filling = self.tree.is_quirky
            && own.is(flag::ROOT | flag::BODY)
            && !own.is(flag::OUT | flag::FLOATS);
        if !is_filling {
            return None;
        }
        let margins = self.plain_margins(id, self.axes(id), space.base);
        Some(space.height.or(space.percent.block)? - margins.block())
    }

    /// Returns the size of the content of a box whose content must not matter.
    pub fn contained_size(&self, id: BoxId, is_inline: bool) -> Len {
        let axes = self.axes(id);
        let is_across = is_inline != axes.is_vertical;
        let property = match is_across {
            true => Property::CONTAIN_INTRINSIC_WIDTH,
            false => Property::CONTAIN_INTRINSIC_HEIGHT,
        };
        let asks_page = self.tree[id].is(flag::HELD | flag::SKIPS);
        self.is_fleeting.set(self.is_fleeting.get() || asks_page);
        let value = self.style(id).get(property);
        let own = &self.tree[id];
        if own.is(flag::HELD)
            && let Some(node) = own.node
            && let Some((width, height)) = self.page.held_size(node)
        {
            return Len::px(if is_across { width } else { height });
        }
        if own.is(flag::SKIPS)
            && let Some(node) = own.node
        {
            if value.items().iter().any(|item| item.is(Word::AUTO)) {
                let (inline, block) = self.page.remembered(node);
                if let Some(size) = if is_inline { inline } else { block } {
                    return Len::px(size);
                }
            } else {
                self.page.forget(node, is_inline);
            }
        }
        let size = value.items().iter().find_map(|item| length(item, None));
        size.unwrap_or_else(|| {
            if is_inline && own.is(flag::COLUMNS) {
                self.columns_around(id, Range::default()).max
            } else if matches!(own.kind, Kind::Grid) {
                self.empty_grid_range(id, is_inline).max
            } else {
                Len::ZERO
            }
        })
    }

    /// Returns the sizes a box whose content must not matter asks for along
    /// lines. A grid without a size of its own for this asks for what its
    /// tracks do.
    fn contained_range(&self, id: BoxId) -> Range {
        let property = match self.axes(id).is_vertical {
            false => Property::CONTAIN_INTRINSIC_WIDTH,
            true => Property::CONTAIN_INTRINSIC_HEIGHT,
        };
        let value = self.style(id).get(property);
        let is_given = value
            .items()
            .iter()
            .any(|item| length(item, None).is_some());
        if matches!(self.tree[id].kind, Kind::Grid) && !is_given {
            return self.empty_grid_range(id, true);
        }
        Range::just(self.contained_size(id, true))
    }

    /// Returns the size with borders along lines of a box that asks for none,
    /// where `room` is what there is for it: what its content asks for, or all
    /// of the room.
    fn auto_inline(&self, id: BoxId, space: &Space, frame: &Frame, room: Len) -> Len {
        let own = &self.tree[id];
        let is_tight = space.is_tight
            || self.self_justify(id).is_some()
            || own.is(flag::OUTSIDE)
            || matches!(own.kind, Kind::Table)
            || own.control.is_some()
            || own.is(flag::LEGEND);
        if is_tight || room.is_endless() {
            let range = self.sized_range(id, space, frame);
            return range.plus(frame.inline()).fit(room);
        }
        room
    }

    /// Returns the size with borders along lines.
    pub fn inline_size(&self, id: BoxId, space: &Space, frame: &Frame) -> Len {
        if let Some(fixed) = space.fixed.inline {
            return fixed.max(frame.inline());
        }
        let axes = self.axes(id);
        let margins = self.plain_margins(id, axes, space.base);
        let room = if space.available.is_endless() {
            space.available
        } else {
            (space.available - margins.inline()).or_zero()
        };
        let ((size, ..), _) = size_names(axes);
        let value = self.style(id).get(size);
        let size = self.inline_of(id, value, space, frame, room);
        let size = size.unwrap_or_else(|| {
            let shaped = self
                .asked_ratio(id)
                .and_then(|_| self.known_block(id, space, frame))
                .and_then(|block| self.from_block(id, frame, block));
            shaped.unwrap_or_else(|| self.auto_inline(id, space, frame, room))
        });
        let (min, max) = self.inline_limits(id, space, frame, room);
        max.map_or(size, |max| size.min(max)).max(min)
    }

    /// Returns the sizes the content of a box asks for along lines. `height` is
    /// that of the content, if it is known.
    pub fn range(&self, id: BoxId, height: Option<Len>) -> Range {
        let place = id.0 as usize;
        {
            let known = &self.known.borrow()[place];
            if let Some(range) = known.range {
                return range;
            }
            if let Some((_, range)) = known.ranges.iter().find(|own| own.0 == height) {
                self.asked.set(true);
                return *range;
            }
        }
        let own = &self.tree[id];
        let is_grid = matches!(own.kind, Kind::Grid);
        let whole = self.whole.replace(Some(Whole {
            size: height.filter(|_| !is_grid),
            is_vertical: self.axes(id).is_vertical,
        }));
        let was_asked = self.asked.replace(is_grid);
        let range = if own.is(flag::SIZED_INLINE) {
            self.asked.set(false);
            self.contained_range(id)
        } else {
            self.find_range(id, height)
        };
        self.whole.set(whole);
        let is_asked = self.asked.get();
        self.asked.set(was_asked || is_asked);
        let known = &mut self.known.borrow_mut()[place];
        if is_asked {
            if known.ranges.len() >= 4 {
                known.ranges.remove(0);
            }
            known.ranges.push((height, range));
        } else {
            known.range = Some(range);
        }
        range
    }

    /// Works out the sizes the content of a box asks for.
    fn find_range(&self, id: BoxId, height: Option<Len>) -> Range {
        let own = &self.tree[id];
        if let Some(control) = &own.control
            && let Some(range) = self.control_range(id, control)
        {
            return range;
        }
        match &own.kind {
            Kind::Replaced(_) | Kind::Shapes(_) => {
                let natural = own.natural().unwrap_or_default();
                Range::just(self.axes(id).size(self.natural_size(&natural)).inline)
            }
            Kind::Flex => self.flex_range(id),
            Kind::Grid => self.grid_range(id, None, height),
            Kind::Table => self.table_range(id),
            _ if own.is(flag::COLUMNS) => self.columns_range(id),
            _ => self.flow_range(id),
        }
    }

    /// Returns the sizes lines or blocks in a box ask for.
    pub fn flow_range(&self, id: BoxId) -> Range {
        if self.tree[id].is(flag::LINES) {
            self.lines_range(id)
        } else {
            self.blocks_range(id)
        }
    }

    /// Returns the sizes the content of a control asks for, unless its children
    /// decide.
    fn control_range(&self, id: BoxId, control: &Control) -> Option<Range> {
        let set = || self.book.set(self.style(id));
        let letters = |count: u32| {
            let first = set().first();
            let width = first.font.face.average_width() * first.scale();
            Len::above(width.max(0.0) * count as f32)
        };
        Some(match control {
            Control::Field(_, _, count) | Control::Area(_, _, count, _) => {
                Range::just(letters(*count))
            }
            Control::Menu(_, all) => {
                let set = set();
                let widths = all.iter().map(|text| {
                    let shaped = set.shape_line(text, "", Default::default(), Default::default());
                    Len::above(shaped.width)
                });
                Range::just(widths.max().unwrap_or_default() + Len::px(20.0))
            }
            _ => return None,
        })
    }

    /// Returns the size of a picture that nothing else decides about.
    pub fn natural_size(&self, natural: &Natural) -> Size {
        let (width, height) = match (natural.width, natural.height, natural.ratio) {
            (Some(width), Some(height), _) => (width, height),
            (Some(width), None, Some(ratio)) => (width, width / ratio),
            (None, Some(height), Some(ratio)) => (height * ratio, height),
            (Some(width), None, None) => (width, 150.0),
            (None, Some(height), None) => (300.0, height),
            (None, None, Some(ratio)) => (300.0, 300.0 / ratio),
            (None, None, None) => (300.0, 150.0),
        };
        Size::new(Len::px(width), Len::px(height))
    }

    /// Returns the sizes blocks ask for that are in another one.
    fn blocks_range(&self, id: BoxId) -> Range {
        let axes = self.axes(id);
        let mut range = Range::default();
        let (mut left, mut right) = (Len::ZERO, Len::ZERO);
        let own = &self.tree[id];
        let legend = own.marker.filter(|_| own.is(flag::FIELDSET));
        for child in own.children.iter().copied().chain(legend) {
            let inner = &self.tree[child];
            if inner.is(flag::OUT) || inner.is(flag::SPANS) && self.is_spanner(child) {
                continue;
            }
            let size = self.outer_range(child, axes);
            let clear = inner.style.word(Property::CLEAR);
            if matches!(clear, Word::LEFT | Word::BOTH | Word::INLINE_START) {
                left = Len::ZERO;
            }
            if matches!(clear, Word::RIGHT | Word::BOTH | Word::INLINE_END) {
                right = Len::ZERO;
            }
            range.min = range.min.max(size.min);
            if inner.is(flag::FLOATS) {
                if inner.style.word(Property::FLOAT) == Word::RIGHT {
                    right += size.max;
                } else {
                    left += size.max;
                }
                range.max = range.max.max(left + right);
            } else {
                let beside = if inner.is(flag::CONTEXT) || inner.is_replaced() {
                    left + right
                } else {
                    Len::ZERO
                };
                range.max = range.max.max(size.max + beside);
                if !inner.is(flag::CONTEXT) {
                    continue;
                }
                (left, right) = (Len::ZERO, Len::ZERO);
            }
        }
        range.max = range.max.max(range.min);
        range
    }

    /// Returns what the percentages of heights of a box are of, as far as styles
    /// alone tell it. Nothing is returned for boxes whose lines run down.
    pub fn styled_base(&self, id: BoxId) -> Option<Len> {
        let own = &self.tree[id];
        let is_plain = !own.is(flag::OUT) && !self.axes(id).is_vertical;
        is_plain.then(|| self.styled_height(own.parent)).flatten()
    }

    /// Returns what a height that is a percentage is of, as far as styles alone
    /// tell it. Nothing is returned for other heights and for boxes whose lines
    /// run down.
    fn styled_whole(&self, id: BoxId) -> Option<Len> {
        let is_percent = self.style(id).get(HEIGHTS.0).has_percent();
        is_percent.then(|| self.styled_base(id)).flatten()
    }

    /// Returns the height of the content of a box as far as styles alone tell
    /// it, for percentages of what is in it.
    pub fn styled_height(&self, id: BoxId) -> Option<Len> {
        if id == BoxId::VIEW {
            return Some(Len::px(self.device.height));
        }
        let own = &self.tree[id];
        let is_wrapper = own.is(flag::ANONYMOUS) && matches!(own.kind, Kind::Block);
        if is_wrapper || own.is_inline_box() {
            return self.styled_height(own.parent);
        }
        if self.axes(id).is_vertical || matches!(own.kind, Kind::Grid) {
            return None;
        }
        let style = self.style(id);
        let (size, least, most) = HEIGHTS;
        let whole = self.styled_whole(id);
        let frame = self.frame(id, None).block();
        let read = |name: Property| {
            let size = length(style.get(name), whole)?;
            Some(self.with_frame(id, size, frame))
        };
        let Some(height) = read(size) else {
            return self.line_height_of(id).map(|own| (own - frame).or_zero());
        };
        let height = read(most).map_or(height, |most| height.min(most));
        let height = read(least).map_or(height, |least| height.max(least));
        Some((height - frame).or_zero())
    }

    /// Returns the sizes a box asks for with its margins, along the lines of
    /// the box around it.
    pub fn outer_range(&self, id: BoxId, around: Axes) -> Range {
        let margins = self.plain_margins(id, around, None);
        self.border_range(id, around).plus(margins.inline())
    }

    /// Returns the sizes a box asks for with its borders, along the lines of
    /// the box around it.
    pub fn border_range(&self, id: BoxId, around: Axes) -> Range {
        let axes = self.axes(id);
        let mut space = Space::of(Len::MAX, None);
        space.percent.inline = None;
        space.base = None;
        space.is_tight = true;
        if !axes.is_parallel(around) {
            let view = Size::new(Len::px(self.device.width), Len::px(self.device.height));
            let limit = self.orthogonal_limit(id, axes);
            space.available = limit.unwrap_or(axes.size(view).inline);
            let fragment = self.layout(id, &space);
            return Range::just(fragment.logical(around).inline);
        }
        let frame = self.frame(id, None);
        let style = self.style(id);
        let ((size, least, most), across) = size_names(axes);
        let own = &self.tree[id];
        let mut heights = [across.0, across.1, across.2].into_iter();
        if heights.any(|name| style.get(name).has_percent()) || self.passes_height(id) {
            space.percent.block = self.whole_of(id);
        }
        if self.asked_ratio(id).is_some() || own.is_replaced() {
            space.fixed.block = self.line_height_of(id);
            space.is_definite |= own.is_replaced() && space.fixed.block.is_some();
        } else if self.has_height_parts(id, 0)
            && let Some(height) = self.line_height_of(id)
        {
            space.fixed.block = Some(height);
            space.is_definite = true;
        }
        let value = style.get(size);
        let is_replaced = own.is_replaced();
        let mut range = match self.inline_of(id, value, &space, &frame, Len::MAX) {
            Some(_) if let Some(function) = as_calc_size(value) => {
                let own = self.sized_range(id, &space, &frame).plus(frame.inline());
                let extreme = |end: Len| {
                    let based = |basis: &Value| {
                        Some(match basis {
                            Value::Word(Word::MIN_CONTENT) => own.min,
                            Value::Word(Word::MAX_CONTENT | Word::CONTENT) => own.max,
                            _ => end,
                        })
                    };
                    let size = self.calc_size(id, function, None, frame.inline(), &based);
                    size.unwrap_or(end)
                };
                Range {
                    min: extreme(own.min),
                    max: extreme(own.max),
                }
            }
            Some(_) if value.is(Word::FIT_CONTENT) => {
                self.sized_range(id, &space, &frame).plus(frame.inline())
            }
            Some(size) if is_replaced && style.get(most).has_percent() => Range {
                min: frame.inline(),
                max: size,
            },
            Some(size) if !is_replaced || !is_content_size(value) => Range::just(size),
            _ if is_replaced => {
                let size = self.replaced_size(id, &space, &frame);
                let mut range = Range::just(size.inline);
                if value.has_percent() || style.get(most).has_percent() {
                    range.min = frame.inline();
                }
                range
            }
            _ => self.sized_range(id, &space, &frame).plus(frame.inline()),
        };
        if matches!(own.kind, Kind::Table) {
            let content = self.range(id, None).min + frame.inline();
            range = range.joined(Range::just(content));
        }
        let limit = |value: &Value| {
            if value.is(Word::FIT_CONTENT) {
                return Some(self.sized_range(id, &space, &frame).plus(frame.inline()));
            }
            let size = self.inline_of(id, value, &space, &frame, Len::MAX);
            size.map(Range::just)
        };
        let is_open = |value: &Value| {
            value
                .as_function()
                .is_some_and(|own| own.name == Word::FIT_CONTENT)
        };
        let wide = |value: &Value| {
            let size = limit(value);
            size.or_else(|| {
                let range = || self.sized_range(id, &space, &frame).plus(frame.inline());
                is_open(value).then(|| Range::just(range().max))
            })
        };
        if let Some(most) = wide(style.get(most)) {
            range.min = range.min.min(most.min);
            range.max = range.max.min(most.max);
        }
        let (shared_min, shared_max) = self.shared_limits(id, &space, &frame);
        if let Some(shared) = shared_max {
            range.min = range.min.min(shared);
            range.max = range.max.min(shared);
        }
        if let Some(shared) = shared_min {
            let most = Some(style.get(most)).filter(|value| length(value, None).is_some());
            let most = most.and_then(limit);
            let shared = most.map_or(shared, |most| shared.min(most.max));
            range = range.joined(Range::just(shared));
        }
        let value = style.get(least);
        if value.is(Word::AUTO) {
            let least = self.automatic_least(id, &space, &frame);
            let most = limit(style.get(most)).map_or(least, |most| least.min(most.max));
            range = range.joined(Range::just(most));
        } else if let Some(least) = limit(value) {
            range = range.joined(least);
        } else if is_open(value) {
            let own = self.sized_range(id, &space, &frame).plus(frame.inline());
            range = range.joined(Range::just(own.min));
        } else if let Some(least) = length(value, Some(Len::ZERO)) {
            range = range.joined(Range::just(self.with_frame(id, least, frame.inline())));
        }
        range
    }

    /// Returns the size with borders of a picture or something like it.
    pub fn replaced_size(&self, id: BoxId, space: &Space, frame: &Frame) -> Logical {
        let axes = self.axes(id);
        let own = &self.tree[id];
        let style = &own.style;
        let natural = own.natural().unwrap_or_default();
        let (inline_names, block_names) = size_names(axes);
        let margins = self.plain_margins(id, axes, space.base);
        let room = (space.available - margins.inline()).or_zero();
        let inline = space.fixed.inline.or_else(|| {
            let value = Some(style.get(inline_names.0)).filter(|own| !is_content_size(own));
            self.inline_of(id, value?, space, frame, room)
        });
        let block = space
            .fixed
            .block
            .or_else(|| self.block_of(id, style.get(block_names.0), space, frame));
        let is_free = inline.is_none() && block.is_none();
        let read_inline = |name: Property| {
            let value = Some(style.get(name)).filter(|own| !is_free || !is_content_size(own));
            self.inline_of(id, value?, space, frame, room)
        };
        let (least, most) = (read_inline(inline_names.1), read_inline(inline_names.2));
        let read_limit = |value: &Value| {
            self.block_of(id, value, space, frame).or_else(|| {
                let is_content = is_content_size(value) && !own.is(flag::SIZED_INLINE) && !is_free;
                is_content.then(|| {
                    let shared = inline.and_then(|inline| self.from_inline(id, frame, inline));
                    let natural = axes.size(self.natural_size(&natural)).block;
                    shared.unwrap_or(natural + frame.block())
                })
            })
        };
        let lowest = read_limit(style.get(block_names.1));
        let highest = read_limit(style.get(block_names.2));
        let limit = |size: Len, min: Option<Len>, max: Option<Len>, frame: Len| {
            let size = max.map_or(size, |max| size.min(max));
            min.map_or(size, |min| size.max(min)).max(frame)
        };
        let limit_inline = |size: Len| {
            if space.fixed.inline.is_some() {
                size
            } else {
                limit(size, least, most, frame.inline())
            }
        };
        let limit_block = |size: Len| {
            if space.fixed.block.is_some() {
                size
            } else {
                limit(size, lowest, highest, frame.block())
            }
        };
        let is_contained = own.is(flag::SIZED_INLINE);
        let (usual, has_natural) = if is_contained {
            let block = if own.is(flag::SIZED_BLOCK) {
                self.contained_size(id, false)
            } else {
                axes.size(self.natural_size(&natural)).block
            };
            let size = Logical::new(self.contained_size(id, true), block);
            (size, (true, true))
        } else {
            let (width, height) = (natural.width.is_some(), natural.height.is_some());
            let has = if axes.is_vertical {
                (height, width)
            } else {
                (width, height)
            };
            (axes.size(self.natural_size(&natural)), has)
        };
        let has_ratio = !is_contained && self.ratio(id).is_some() || self.asked_ratio(id).is_some();
        match (inline, block) {
            (Some(inline), Some(block)) => {
                return Logical::new(limit_inline(inline), limit_block(block));
            }
            (Some(inline), None) => {
                let inline = limit_inline(inline);
                let block = self.from_inline(id, frame, inline).filter(|_| has_ratio);
                let block = block.unwrap_or(usual.block + frame.block());
                return Logical::new(inline, limit_block(block));
            }
            (None, Some(block)) => {
                let block = limit_block(block);
                let inline = self.from_block(id, frame, block).filter(|_| has_ratio);
                let inline = inline.unwrap_or(usual.inline + frame.inline());
                return Logical::new(limit_inline(inline), block);
            }
            (None, None) => {}
        }
        let mut size = Logical::new(usual.inline + frame.inline(), usual.block + frame.block());
        if !has_ratio {
            return Logical::new(limit_inline(size.inline), limit_block(size.block));
        }
        if !has_natural.0 && !has_natural.1 {
            size.inline = if room.is_endless() {
                frame.inline()
            } else {
                room
            };
            size.block = self
                .from_inline(id, frame, size.inline)
                .unwrap_or(size.block);
        } else if !has_natural.0 {
            size.inline = self
                .from_block(id, frame, size.block)
                .unwrap_or(size.inline);
        } else {
            size.block = self
                .from_inline(id, frame, size.inline)
                .unwrap_or(size.block);
        }
        let (least, lowest) = (
            least.unwrap_or(frame.inline()),
            lowest.unwrap_or(frame.block()),
        );
        let most = most.unwrap_or(Len::MAX).max(least);
        let highest = highest.unwrap_or(Len::MAX).max(lowest);
        let to_block = |inline: Len| self.from_inline(id, frame, inline).unwrap_or_default();
        let to_inline = |block: Len| self.from_block(id, frame, block).unwrap_or_default();
        let share = |own: Len, limit: Len| limit.to_f64() / own.to_f64().max(1e-6);
        let Logical { inline, block } = size;
        let made = match (
            inline > most,
            inline < least,
            block > highest,
            block < lowest,
        ) {
            (false, false, false, false) => (inline, block),
            (true, _, true, _) => {
                if share(inline, most) <= share(block, highest) {
                    (most, to_block(most).max(lowest))
                } else {
                    (to_inline(highest).max(least), highest)
                }
            }
            (_, true, _, true) => {
                if share(inline, least) <= share(block, lowest) {
                    (to_inline(lowest).min(most), lowest)
                } else {
                    (least, to_block(least).min(highest))
                }
            }
            (_, true, true, _) => (least, highest),
            (true, _, _, true) => (most, lowest),
            (true, ..) => (most, to_block(most).max(lowest)),
            (_, true, ..) => (least, to_block(least).min(highest)),
            (_, _, true, _) => (to_inline(highest).max(least), highest),
            (_, _, _, true) => (to_inline(lowest).min(most), lowest),
        };
        Logical::new(made.0, made.1)
    }

    /// Returns the most room that lines of a box have across those of the box
    /// around it, where that one has no size in their direction: what its
    /// `max-height` or `max-width` allows, if that is a length smaller than
    /// the window.
    fn orthogonal_limit(&self, child: BoxId, axes: Axes) -> Option<Len> {
        let parent = self.tree[child].parent;
        let style = self.style(parent);
        let (name, least_name) = if axes.is_vertical {
            (Property::MAX_HEIGHT, Property::MIN_HEIGHT)
        } else {
            (Property::MAX_WIDTH, Property::MIN_WIDTH)
        };
        let most = length(style.get(name), None)?;
        let most = length(style.get(least_name), None).map_or(most, |least| most.max(least));
        let view = Size::new(Len::px(self.device.width), Len::px(self.device.height));
        let taken = if style.word(Property::BOX_SIZING) == Word::BORDER_BOX {
            let frame = self.frame(parent, None);
            if axes.is_vertical == self.axes(parent).is_vertical {
                frame.inline()
            } else {
                frame.block()
            }
        } else {
            Len::ZERO
        };
        Some((most - taken).or_zero().min(axes.size(view).inline))
    }

    /// Returns the room for a box in the content of another one.
    pub fn space_in(&self, child: BoxId, around: Axes, content: Logical<Option<Len>>) -> Space {
        let axes = self.axes(child);
        if axes.is_parallel(around) {
            let inline = content.inline.unwrap_or(Len::MAX);
            let mut space = Space::of(inline, content.block);
            space.percent.inline = content.inline;
            space.base = content.inline;
            return space;
        }
        let view = Size::new(Len::px(self.device.width), Len::px(self.device.height));
        let fallback = axes.size(view).inline;
        let along = content
            .block
            .unwrap_or_else(|| self.orthogonal_limit(child, axes).unwrap_or(fallback));
        Space {
            available: along,
            height: content.inline,
            percent: Logical::new(Some(along), content.inline),
            base: content.inline,
            is_tight: true,
            ..Space::of(Len::ZERO, None)
        }
    }

    /// Returns the rows and columns lent to a box.
    pub fn borrowed(&self, id: BoxId) -> Logical<Option<Lent>> {
        let lent = self.lent.borrow();
        lent.get(&id.0).cloned().unwrap_or(Logical::new(None, None))
    }

    /// Lends columns, with `is_column`, or rows to a box, and forgets how it
    /// was laid out if they are not the ones it had.
    pub fn lend(&self, id: BoxId, is_column: bool, lent: Option<Lent>) {
        let mut own = self.borrowed(id);
        let slot = if is_column {
            &mut own.inline
        } else {
            &mut own.block
        };
        if *slot == lent {
            return;
        }
        *slot = lent;
        self.lent.borrow_mut().insert(id.0, own);
        let known = &mut self.known.borrow_mut()[id.0 as usize];
        known.layouts.clear();
        if !is_column {
            known.range = None;
            known.ranges.clear();
        }
    }

    /// Lays out a box that does not mix with what is around it.
    pub fn layout(&self, id: BoxId, space: &Space) -> Rc<Fragment> {
        let place = id.0 as usize;
        {
            let known = self.known.borrow();
            let layouts = &known[place].layouts;
            if let Some((_, fragment)) = layouts.iter().find(|(known, _)| known == space) {
                return fragment.clone();
            }
        }
        let was_first = self.is_first.replace(false);
        let scale = self.fits.replace(1.0);
        let whole = self.whole.replace(None);
        let fragment = Rc::new(self.make_layout(id, space));
        self.whole.set(whole);
        self.fits.replace(scale);
        self.is_first.set(was_first);
        let mut known = self.known.borrow_mut();
        let layouts = &mut known[place].layouts;
        if layouts.len() >= 4 {
            layouts.remove(0);
        }
        layouts.push((space.clone(), fragment.clone()));
        fragment
    }

    /// Lays out a box in the way its kind asks for.
    fn make_layout(&self, id: BoxId, space: &Space) -> Fragment {
        let own = &self.tree[id];
        match own.kind {
            Kind::Replaced(_) | Kind::Shapes(_) => self.layout_replaced(id, space),
            Kind::Flex => self.layout_flex(id, space),
            Kind::Grid => self.layout_grid(id, space),
            Kind::Table => self.layout_table(id, space),
            _ if own.is(flag::COLUMNS) => self.layout_columns(id, space),
            _ => self.layout_block(id, space),
        }
    }

    /// Lays out a picture or something like it.
    fn layout_replaced(&self, id: BoxId, space: &Space) -> Fragment {
        let axes = self.axes(id);
        let frame = self.frame(id, space.base);
        let size = self.replaced_size(id, space, &frame);
        let mut builder = Builder::new(id, axes, frame);
        let content = size.inline - frame.inline();
        let content = Logical::new(content.or_zero(), (size.block - frame.block()).or_zero());
        for child in &self.tree[id].children {
            if self.tree[*child].is(flag::OUT) {
                let at = Logical::new(frame.left(), frame.start());
                let edges = Logical::new(Edge::Start, Edge::Start);
                builder.add_out(*child, at, edges);
                continue;
            }
            let around = Logical::new(Some(content.inline), Some(content.block));
            let mut space = self.space_in(*child, axes, around);
            space.is_definite = true;
            let fragment = self.layout(*child, &space);
            let at = Logical::new(frame.left(), frame.start());
            builder.add(at, fragment);
        }
        let mut fragment = self.finish(builder, size, space);
        let picture = self.picture_place(id, &fragment);
        if picture != fragment.content_box() {
            fragment.extra = Some(Box::new(Extra::Picture(picture)));
        }
        fragment
    }

    /// Returns where a picture is in its box.
    fn picture_place(&self, id: BoxId, fragment: &Fragment) -> Bounds {
        let content = fragment.content_box();
        let style = self.style(id);
        let natural = self.tree[id].natural().unwrap_or_default();
        let fit = style.word(Property::OBJECT_FIT);
        let ratio = natural.ratio;
        let (width, height) = (content.size.width.to_f64(), content.size.height.to_f64());
        let scaled = |ratio: f64, covers: bool| {
            if (width / height.max(1e-9) > ratio) == covers {
                (width, width / ratio)
            } else {
                (height * ratio, height)
            }
        };
        let own = match (natural.width, natural.height, ratio) {
            (Some(width), None, Some(ratio)) => (width, width / ratio),
            (None, Some(height), Some(ratio)) => (height * ratio, height),
            (None, None, Some(ratio)) => scaled(ratio, false),
            (own_width, own_height, _) => {
                (own_width.unwrap_or(width), own_height.unwrap_or(height))
            }
        };
        let size = match (fit, ratio) {
            (Word::CONTAIN, Some(ratio)) => scaled(ratio, false),
            (Word::COVER, Some(ratio)) => scaled(ratio, true),
            (Word::NONE, _) => own,
            (Word::SCALE_DOWN, Some(ratio)) => {
                let made = scaled(ratio, false);
                if made.0 < own.0 { made } else { own }
            }
            _ => (width, height),
        };
        let position = style.get(Property::OBJECT_POSITION).items();
        let place = |at: usize, room: f64| {
            let value = position.get(at).and_then(|value| value.resolve(room));
            Len::px(value.unwrap_or(room / 2.0))
        };
        let at = Offset::new(place(0, width - size.0), place(1, height - size.1));
        Bounds::new(content.at + at, Size::new(Len::px(size.0), Len::px(size.1)))
    }

    /// Ends a box: puts everything on the page and places what it holds.
    pub fn finish(&self, builder: Builder, size: Logical, space: &Space) -> Fragment {
        let Builder {
            id,
            axes,
            children,
            hidden,
            areas,
            outs,
            baseline,
            last_baseline,
            frame,
            is_definite,
            reach,
            extra,
            is_bad,
        } = builder;
        let outer = axes.physical(size);
        let mut fragment = Fragment::new(id, Shape::Block, outer, axes);
        fragment.border = axes.from_edges(&frame.border);
        fragment.padding = axes.from_edges(&frame.padding);
        let margins = self.plain_margins(id, axes, space.base);
        fragment.margin = axes.from_edges(&margins);
        let is_scroller = self.scrolls_along(id, size_names(axes).1.0);
        let seen = |line: Len| match is_scroller {
            true => line.max(Len::ZERO).min(size.block),
            false => line,
        };
        let own = &self.tree[id];
        if !(own.is(flag::HOLDS_FIXED) && own.is_contained(Word::LAYOUT)) {
            fragment.baseline = baseline.map(seen);
            fragment.last_baseline = last_baseline.map(seen);
        }
        fragment.extra = extra;
        fragment.is_bad = is_bad;
        let content = Logical::new(
            Some((size.inline - frame.inline()).or_zero()),
            is_definite.then(|| (size.block - frame.block()).or_zero()),
        );
        fragment.children.reserve_exact(children.len());
        let mut hidden = hidden.into_iter().peekable();
        for (number, (at, child)) in children.into_iter().enumerate() {
            let at = axes.offset(at, child.size, outer);
            let area = areas.get(number).copied().unwrap_or(content);
            let moved = self.moved(&child, axes, area) + self.moved_in_line(&child, axes, area);
            fragment.is_bad |= child.is_bad;
            for out in &child.outs {
                let mut out = out.clone();
                out.at += at + moved;
                fragment.outs.push(out);
            }
            fragment.children.push(Child {
                at,
                moved,
                fragment: child,
                is_hidden: hidden.next_if_eq(&number).is_some(),
            });
        }
        for (at, mut out) in outs {
            out.at = axes.offset(at, Size::default(), outer);
            fragment.outs.push(out);
        }
        self.place_outs(&mut fragment, space);
        self.find_spill_to(&mut fragment, reach);
        fragment
    }

    /// Returns how far a fragment is moved because of `position: relative`.
    /// The content of the box around it has the size `content`.
    pub fn moved(&self, child: &Fragment, around: Axes, content: Logical<Option<Len>>) -> Offset {
        let own = &self.tree[child.id];
        if !own.is(flag::MOVED) || matches!(child.shape, Shape::Text(_) | Shape::Line(_)) {
            return Offset::default();
        }
        self.moved_box(child.id, around, content)
    }

    /// Returns how far a block or something that floats is moved because of
    /// `position: relative` of the elements in lines it is in.
    fn moved_in_line(
        &self,
        child: &Fragment,
        around: Axes,
        content: Logical<Option<Len>>,
    ) -> Offset {
        let mut all = Offset::default();
        let own = &self.tree[child.id];
        if !matches!(child.shape, Shape::Block) || own.is(flag::OUT) || own.is_inline_level() {
            return all;
        }
        let mut holder = own.parent;
        while self.tree[holder].is_inline_box() {
            if self.tree[holder].is(flag::MOVED) {
                all += self.moved_box(holder, around, content);
            }
            holder = self.tree[holder].parent;
        }
        all
    }

    /// Returns how far a box is moved because of `position: relative`, if it is.
    fn moved_box(&self, id: BoxId, around: Axes, content: Logical<Option<Len>>) -> Offset {
        let own = &self.tree[id];
        let (width, height) = if around.is_vertical {
            (content.block, content.inline)
        } else {
            (content.inline, content.block)
        };
        let inset = |side: usize| {
            let whole = if side % 2 == 1 { width } else { height };
            length(own.style.get(INSETS[side]), whole)
        };
        let along = |first: Option<Len>, last: Option<Len>, prefers_last: bool| match (first, last)
        {
            (Some(_), Some(last)) if prefers_last => -last,
            (Some(first), _) => first,
            (None, Some(last)) => -last,
            (None, None) => Len::ZERO,
        };
        let reversed_x = if around.is_vertical {
            around.is_flipped
        } else {
            around.is_reversed
        };
        let reversed_y = around.is_vertical && (around.is_reversed != around.is_rising);
        Offset::new(
            along(inset(3), inset(1), reversed_x),
            along(inset(0), inset(2), reversed_y),
        )
    }

    /// Returns where a rectangle in a child of a fragment is once the child is
    /// turned or made larger, both from the corner of the child, or nothing if it
    /// is not.
    fn turned(&self, own: Bounds, child: &Child, around: &Fragment) -> Option<Bounds> {
        let inner = &self.tree[child.fragment.id];
        if !inner.is(flag::HOLDS_FIXED) {
            return None;
        }
        let around = crate::motion::Around {
            fragment: around,
            style: &self.tree[around.id].style,
            at: child.place(),
        };
        let map = crate::view::map_of(inner, &child.fragment, &around)?;
        let place = crate::view::Place {
            x: 0.0,
            y: 0.0,
            map: Some(map),
        };
        let [x, y, width, height] = place.bounds(crate::view::pixels(&own));
        Some(Bounds::new(
            Offset::new(Len::px(x), Len::px(y)),
            Size::new(Len::px(width), Len::px(height)),
        ))
    }

    /// Finds the rectangle around everything in a fragment.
    pub fn find_spill(&self, fragment: &mut Fragment) {
        self.find_spill_to(fragment, None);
    }

    /// Returns the rectangle around what is in the flow of a line, with margins.
    fn line_flow(&self, line: &Fragment) -> Option<Bounds> {
        let rects = line.children.iter().filter_map(|child| {
            let own = &child.fragment;
            let inner = &self.tree[own.id];
            let is_hanging = matches!(own.shape, Shape::Text(_))
                && inner.style.word(Property::WHITE_SPACE_COLLAPSE) != Word::COLLAPSE
                && inner.style.word(Property::TEXT_WRAP_MODE) == Word::WRAP;
            if child.is_hidden || is_hanging || inner.is(flag::OUT) {
                return None;
            }
            if matches!(own.shape, Shape::Inline(..) | Shape::Line(_)) {
                return self.line_flow(own).map(|flow| flow.moved(child.at));
            }
            let sides = match own.shape {
                Shape::Block => Sides::from_fn(|side| own.margin[side].or_zero()),
                _ => Sides::from_fn(|_| Len::ZERO),
            };
            let around = Bounds::new(Offset::default(), own.size).outside(&sides);
            Some(around.moved(child.at))
        });
        rects.reduce(|all, own| all.joined(&own))
    }

    /// Returns the rectangle around a child in the flow of a scroll container,
    /// with margins, but without those across lines if `is_ended`.
    fn flow_around(&self, child: &Child, axes: Axes, is_ended: bool) -> Bounds {
        let own = &child.fragment;
        let around = Bounds::new(Offset::default(), own.size);
        if matches!(own.shape, Shape::Line(_)) {
            let mut inner = self.line_flow(own).unwrap_or(around);
            if axes.is_vertical {
                (inner.at.x, inner.size.width) = (Len::ZERO, own.size.width);
            } else {
                (inner.at.y, inner.size.height) = (Len::ZERO, own.size.height);
            }
            return around.joined(&inner).moved(child.at);
        }
        let sides = Sides::from_fn(|side| {
            let is_across = (side % 2 == 0) != axes.is_vertical;
            if is_ended && is_across {
                Len::ZERO
            } else {
                own.margin[side].or_zero()
            }
        });
        around.outside(&sides).moved(child.at)
    }

    /// Returns from where a box can be scrolled: whether that is its right side,
    /// and whether it is its bottom.
    fn starts(&self, id: BoxId, axes: Axes) -> (bool, bool) {
        let own = &self.tree[id];
        let mut across = axes.is_vertical && axes.is_flipped;
        let mut along = match axes.is_vertical {
            true => axes.is_reversed != axes.is_rising,
            false => axes.is_reversed,
        };
        if matches!(own.kind, Kind::Flex) {
            let direction = own.style.word(Property::FLEX_DIRECTION);
            let is_row = matches!(direction, Word::ROW | Word::ROW_REVERSE);
            let is_turned = matches!(direction, Word::ROW_REVERSE | Word::COLUMN_REVERSE);
            let wrap = own.style.get(Property::FLEX_WRAP);
            let is_wrap_turned = wrap.items().iter().any(|item| item.is(Word::WRAP_REVERSE));
            along ^= if is_row { is_turned } else { is_wrap_turned };
            across ^= if is_row { is_wrap_turned } else { is_turned };
        }
        if axes.is_vertical {
            (across, along)
        } else {
            (along, across)
        }
    }

    /// Returns the rectangle a child of a fragment takes there with all that can
    /// be scrolled to in it, and whether it is turned or has something in it that
    /// is. Returns nothing for one that takes no room.
    fn child_spill(&self, child: &Child, around: &Fragment) -> Option<(Bounds, bool)> {
        let inner = &self.tree[child.fragment.id];
        let place = child.place();
        let is_block = matches!(child.fragment.shape, Shape::Block);
        let mut own = match is_block && inner.is(flag::HIDES) {
            true => Bounds::new(Offset::default(), child.fragment.size),
            false => child.fragment.whole(),
        };
        if self.tree.has_clamps && inner.is(flag::FLOATS) && self.tree.clamp_around(inner).is_some()
        {
            own = cut_below(own.moved(place), around.size, around.axes)
                .moved(Offset::new(-place.x, -place.y));
        }
        if own.is_empty() && child.fragment.children.is_empty() {
            return None;
        }
        let turned = self.turned(own, child, around);
        let is_turned = turned.is_some() || child.fragment.is_turned;
        Some((turned.unwrap_or(own).moved(place), is_turned))
    }

    /// Finds the rectangle around everything in a fragment. `reach` is where its
    /// content ends across lines with the margins there, if that is known.
    fn find_spill_to(&self, fragment: &mut Fragment, reach: Option<Len>) {
        let is_scroller =
            matches!(fragment.shape, Shape::Block) && self.tree[fragment.id].is(flag::CLIPS);
        if is_scroller {
            self.find_scrolled_spill(fragment, reach);
            return;
        }
        let mut spill = Bounds::new(Offset::default(), fragment.size);
        let mut is_turned = false;
        for child in fragment.children.iter().filter(|child| !child.is_hidden) {
            let own = if matches!(child.fragment.shape, Shape::Text(_)) {
                let own = child.fragment.whole();
                if own.is_empty() {
                    continue;
                }
                own.moved(child.place())
            } else {
                let Some((own, turned)) = self.child_spill(child, fragment) else {
                    continue;
                };
                is_turned |= turned;
                own
            };
            if !spill.holds(&own) {
                spill = spill.joined(&own);
            }
        }
        fragment.spill = spill;
        fragment.is_turned = is_turned;
    }

    /// Finds the rectangle around everything that can be scrolled to in a scroll
    /// container, for `find_spill_to`.
    fn find_scrolled_spill(&self, fragment: &mut Fragment, reach: Option<Len>) {
        let id = fragment.id;
        let axes = fragment.axes;
        let view = fragment.padding_box();
        let starts = self.starts(id, axes);
        let mut spill = view;
        let mut flow: Option<Bounds> = None;
        let mut is_turned = false;
        for child in fragment.children.iter().filter(|child| !child.is_hidden) {
            let inner = &self.tree[child.fragment.id];
            let is_fixed =
                || inner.is(flag::OUT) && inner.style.word(Property::POSITION) == Word::FIXED;
            if id == BoxId::VIEW && is_fixed() {
                continue;
            }
            if !inner.is(flag::OUT) {
                let around = self.flow_around(child, axes, reach.is_some());
                flow = Some(flow.map_or(around, |known| known.joined(&around)));
            }
            let Some((own, turned)) = self.child_spill(child, fragment) else {
                continue;
            };
            is_turned |= turned;
            if !is_unreachable(own, view, starts) {
                spill = spill.joined(&own);
            }
        }
        if let Some(flow) = flow {
            spill = spill.joined(&flow.outside(&fragment.padding));
        }
        if let Some(reach) = reach {
            let content = fragment.logical(axes);
            let padding = axes.edges(&fragment.padding).end;
            let size = axes.physical(Logical::new(content.inline, reach + padding));
            let at = axes.offset(Logical::default(), size, fragment.size);
            let mut ended = Bounds::new(at, size);
            let is_long = if axes.is_vertical {
                size.width > fragment.size.width - fragment.border[1]
            } else {
                size.height > fragment.size.height - fragment.border[2]
            };
            if is_long {
                if axes.is_vertical {
                    (ended.at.y, ended.size.height) = (view.at.y, view.size.height);
                } else {
                    (ended.at.x, ended.size.width) = (view.at.x, view.size.width);
                }
                spill = spill.joined(&ended);
            }
        }
        fragment.spill = clip_unreachable(spill, view, starts);
        fragment.is_turned = is_turned;
    }

    /// Reports whether what sticks out of a fragment cannot be seen.
    pub fn hides_spill(&self, fragment: &Fragment) -> bool {
        matches!(fragment.shape, Shape::Block) && self.tree[fragment.id].is(flag::HIDES)
    }
}

/// Cuts off what of a rectangle is after the end of a box of a size.
fn cut_below(own: Bounds, size: Size, axes: Axes) -> Bounds {
    let (mut left, mut right) = (own.at.x, own.right());
    let mut bottom = own.bottom();
    match (axes.is_vertical, axes.is_flipped) {
        (false, _) => bottom = bottom.min(size.height).max(own.at.y),
        (true, false) => right = right.min(size.width).max(left),
        (true, true) => left = left.max(Len::ZERO).min(right),
    }
    Bounds::new(
        Offset::new(left, own.at.y),
        Size::new(right - left, bottom - own.at.y),
    )
}

/// Reports whether a rectangle is wholly before the start of a box, where nobody
/// can scroll to.
fn is_unreachable(own: Bounds, view: Bounds, (from_right, from_bottom): (bool, bool)) -> bool {
    let is_aside = if from_right {
        own.at.x >= view.right()
    } else {
        own.right() <= view.at.x
    };
    let is_above = if from_bottom {
        own.at.y >= view.bottom()
    } else {
        own.bottom() <= view.at.y
    };
    is_aside || is_above
}

/// Cuts off what nobody can scroll to: what is before the start of a box.
fn clip_unreachable(
    spill: Bounds,
    view: Bounds,
    (from_right, from_bottom): (bool, bool),
) -> Bounds {
    let (left, right) = if from_right {
        (spill.at.x, view.right())
    } else {
        (view.at.x, spill.right())
    };
    let (top, bottom) = if from_bottom {
        (spill.at.y, view.bottom())
    } else {
        (view.at.y, spill.bottom())
    };
    Bounds::new(
        Offset::new(left, top),
        Size::new((right - left).or_zero(), (bottom - top).or_zero()),
    )
}
