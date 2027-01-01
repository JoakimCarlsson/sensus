//! The boxes elements make.

use crate::anchor::Choice;
use crate::counters::{CounterStyles, Counters, Tally, pairs};
use crate::fonts::Book;
use css::cascade::{PseudoKey, as_block};
use css::media::Device;
use css::stage::{Named, Part, Parts};
use css::style::Style;
use css::value::{Unit, Value};
use css::{Property, Word};
use dom::{Atom, FastMap, Kind as NodeKind, Namespace, NodeRef, name};
use paint::{Rect, Surface};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

/// The number of a box.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct BoxId(pub u32);

impl BoxId {
    /// The box of what the page is shown in.
    pub const VIEW: BoxId = BoxId(0);
}

/// The size a picture or something like it has by itself.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Natural {
    /// Its width.
    pub width: Option<f64>,
    /// Its height.
    pub height: Option<f64>,
    /// Its width for a height of 1.
    pub ratio: Option<f64>,
}

impl Natural {
    /// Returns the size of something with a width and height.
    pub fn sized(width: f64, height: f64) -> Natural {
        Natural {
            width: Some(width),
            height: Some(height),
            ratio: (width > 0.0 && height > 0.0).then(|| width / height),
        }
    }

    /// Returns the size made `by` times as large, as `zoom` does.
    pub fn times(self, by: f64) -> Natural {
        Natural {
            width: self.width.map(|width| width * by),
            height: self.height.map(|height| height * by),
            ratio: self.ratio,
        }
    }
}

/// What a control shows.
#[derive(Clone, PartialEq, Debug)]
pub enum Control {
    /// A line of text that can be changed: the text, whether it is only a hint,
    /// and how many letters fit.
    Field(String, bool, u32),
    /// Several lines: also how many there are.
    Area(String, bool, u32, u32),
    /// A button with a text.
    Label(String),
    /// A button with elements.
    Button,
    /// A box to tick: whether it is ticked, or neither.
    Check(Option<bool>),
    /// One of several choices.
    Radio(bool),
    /// A slider, by how far it is.
    Range(f64),
    /// A colour.
    Color([u8; 4]),
    /// How much is done, if that is known.
    Progress(Option<f64>),
    /// A measure: how full it is and whether that is good, fair or bad.
    Meter(f64, u8),
    /// A button for files with its text and what was chosen.
    File(String, String),
    /// One of several texts, with all that are offered.
    Menu(String, Vec<String>),
    /// A list with a number of rows.
    List(u32),
}

/// What is in an element instead of its children.
#[derive(Clone, Debug)]
pub enum Content {
    /// Its children.
    Children,
    /// Nothing.
    Nothing,
    /// A picture or something like it.
    Replaced(Natural),
    /// A control.
    Control(Rc<Control>),
    /// The end of a line.
    Break,
    /// A place where a line may end.
    WordBreak,
    /// A text instead of a picture.
    Text(String),
    /// Shapes of SVG.
    Shapes(Natural),
}

/// A picture for a style.
#[derive(Clone, Debug)]
pub struct Picture {
    /// Its size.
    pub natural: Natural,
    /// The document of one that is made of shapes and not of pixels.
    pub vector: Option<NodeRef>,
}

/// What layout asks about a page.
pub trait Page {
    /// Returns the style of an element.
    fn style(&self, node: NodeRef) -> Rc<Style>;

    /// Returns the style an element has in something that is not its parent.
    fn style_in(&self, node: NodeRef, around: &Rc<Style>) -> Rc<Style>;

    /// Returns the style of a pseudo-element of an element as it would be
    /// inside of something with the style `around`, if rules are for it.
    fn pseudo_in(&self, node: NodeRef, key: PseudoKey, around: &Rc<Style>) -> Option<Rc<Style>>;

    /// Returns the style of a pseudo-element, if rules are for it.
    fn pseudo(&self, node: NodeRef, key: PseudoKey) -> Option<Rc<Style>>;

    /// Returns the nodes shown in an element: those of its shadow tree or slot.
    fn children(&self, node: NodeRef) -> Vec<NodeRef>;

    /// Returns what is in an element instead of its children.
    /// `style` is the one the element has.
    fn content(&self, node: NodeRef, style: &Rc<Style>) -> Content;

    /// Returns the picture at an address as a style wants it.
    fn picture(&self, address: &str, style: &Rc<Style>) -> Option<Picture>;

    /// Returns the pixels of the picture or gradient a value of a style stands
    /// for, drawn for a box of a size if it has no pixels of its own.
    fn drawn_picture(
        &self,
        node: Option<NodeRef>,
        value: &Value,
        style: &Style,
        size: (u32, u32),
    ) -> Option<Arc<Surface>>;

    /// Returns the fonts.
    fn book(&self) -> Rc<Book>;

    /// Returns the ways counters are written.
    fn counter_styles(&self) -> Rc<CounterStyles>;

    /// Reports whether rules of the page are for a pseudo-element that a test holds
    /// for.
    fn has_rules_for(&self, test: &dyn Fn(PseudoKey) -> bool) -> bool;

    /// Returns how many columns the content of an element had when it was laid
    /// out last.
    fn columns(&self, node: NodeRef) -> u32;

    /// Returns what the page is shown on.
    fn device(&self) -> Device;

    /// Returns how far the content of an element is scrolled.
    fn scroll(&self, node: NodeRef) -> (f64, f64);

    /// Returns how far the window is scrolled.
    fn window_scroll(&self) -> (f64, f64);

    /// Reports whether the page is shown as old browsers did.
    fn is_quirky(&self) -> bool;

    /// Returns where an element that is shown in front of the whole page stands
    /// among those that are, or nothing if it is not. Dialogs, popovers and
    /// what fills the screen are.
    fn front(&self, node: NodeRef, style: &Style) -> Option<u32>;

    /// Reports whether what is in an element is laid out but not seen, because
    /// of the `content-visibility` of its style.
    fn is_skipping(&self, node: NodeRef, style: &Style) -> bool;

    /// Reports whether an element is painted as a whole because of what its
    /// animations change.
    fn is_stacking(&self, node: NodeRef, style: &Style) -> bool;

    /// Returns the sizes along and across lines the content of an element had
    /// when it was seen last, as far as they are remembered.
    fn remembered(&self, node: NodeRef) -> (Option<f64>, Option<f64>);

    /// Reports whether a view transition of the page or an element is shown.
    fn has_parts(&self) -> bool {
        false
    }

    /// Returns the view transition of an element while it is shown.
    fn parts(&self, _node: NodeRef) -> Option<Rc<Parts>> {
        None
    }
    /// Reports whether elements that are not the root have view transitions of
    /// their own.
    fn has_scopes(&self) -> bool {
        false
    }

    /// Reports whether an element that is not the root has a view transition
    /// of its own.
    fn is_scope(&self, _node: NodeRef) -> bool {
        false
    }

    /// Returns the size of the content of an element that keeps it while its
    /// view transition waits for a change of the page.
    fn held_size(&self, _node: NodeRef) -> Option<(f64, f64)> {
        None
    }

    /// Forgets the size along lines, with `is_inline`, or across them that the
    /// content of an element had when it was seen last.
    fn forget(&self, node: NodeRef, is_inline: bool);

    /// Returns the element that opened a popover, if it is shown.
    fn invoker(&self, node: NodeRef) -> Option<NodeRef>;

    /// Returns the fallback a box placed by an anchor was given when the page
    /// was last shown.
    fn last_option(&self, _node: NodeRef, _pseudo: Option<PseudoKey>) -> Option<Choice> {
        None
    }
}

/// Where the text of a box comes from.
#[derive(Clone, Debug)]
pub enum Source {
    /// A node.
    Node(NodeRef),
    /// The browser.
    Own(Rc<str>),
    /// A part of a node, from a byte to a byte.
    Part(NodeRef, usize, usize),
}

impl Source {
    /// Calls a function with the text and where in the node it starts.
    pub fn read<R>(&self, visit: impl FnOnce(&str, usize) -> R) -> R {
        match self {
            Source::Node(node) => match node.as_text() {
                Some(text) => visit(&text, 0),
                None => visit("", 0),
            },
            Source::Own(text) => visit(text, 0),
            Source::Part(node, start, end) => match node.as_text() {
                Some(text) => visit(text.get(*start..*end).unwrap_or(""), *start),
                None => visit("", 0),
            },
        }
    }
}

/// What a box is.
#[derive(Clone, Debug)]
pub enum Kind {
    /// One with blocks or lines in it.
    Block,
    /// A part of lines.
    Inline,
    /// Text.
    Text(Source),
    /// The end of a line.
    Break,
    /// A place where a line may end.
    WordBreak,
    /// One with items along lines.
    Flex,
    /// One with items in rows and columns.
    Grid,
    /// A table with its captions.
    Table,
    /// Some rows of a table: those of the head, body or foot.
    Rows(Section),
    /// A row.
    Row,
    /// A cell.
    Cell,
    /// A caption.
    Caption,
    /// Some columns.
    ColumnGroup,
    /// A column.
    Column,
    /// A picture or something like it.
    Replaced(Natural),
    /// Shapes of SVG.
    Shapes(Natural),
    /// Letters with notes.
    Ruby,
    /// The notes.
    RubyText,
}

/// A part of a table.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Section {
    /// The head.
    Head,
    /// The body.
    Body,
    /// The foot.
    Foot,
}

/// Whether something is true about a box, as bits.
pub mod flag {
    /// It is a part of a line.
    pub const INLINE: u32 = 1;
    /// It floats at a side.
    pub const FLOATS: u32 = 1 << 1;
    /// It is placed on its own.
    pub const OUT: u32 = 1 << 2;
    /// No element made it.
    pub const ANONYMOUS: u32 = 1 << 3;
    /// Its children are parts of lines.
    pub const LINES: u32 = 1 << 4;
    /// It holds `position: absolute`.
    pub const HOLDS_OUT: u32 = 1 << 5;
    /// It holds `position: fixed`.
    pub const HOLDS_FIXED: u32 = 1 << 6;
    /// Nothing in it mixes with what is around.
    pub const CONTEXT: u32 = 1 << 7;
    /// It is a marker beside its item.
    pub const OUTSIDE: u32 = 1 << 8;
    /// It is the legend of a group.
    pub const LEGEND: u32 = 1 << 9;
    /// It is a group with a legend.
    pub const FIELDSET: u32 = 1 << 10;
    /// Its size does not depend on what is in it, along lines.
    pub const SIZED_INLINE: u32 = 1 << 11;
    /// Nor across lines.
    pub const SIZED_BLOCK: u32 = 1 << 12;
    /// It is the root element.
    pub const ROOT: u32 = 1 << 13;
    /// It is the `body` of the page.
    pub const BODY: u32 = 1 << 14;
    /// It is a marker.
    pub const MARKER: u32 = 1 << 15;
    /// It has columns.
    pub const COLUMNS: u32 = 1 << 16;
    /// It spans all columns.
    pub const SPANS: u32 = 1 << 17;
    /// It scrolls or cuts off what does not fit.
    pub const CLIPS: u32 = 1 << 18;
    /// It is moved from where it is.
    pub const MOVED: u32 = 1 << 19;
    /// It is an item of a flexible box or grid.
    pub const ITEM: u32 = 1 << 20;
    /// It is placed along lines before it is taken out.
    pub const WAS_INLINE: u32 = 1 << 21;
    /// Its content is not shown.
    pub const SKIPS: u32 = 1 << 22;
    /// What sticks out of it is not seen.
    pub const HIDES: u32 = 1 << 23;
    /// It is painted as a whole because that may change soon.
    pub const WILL_STACK: u32 = 1 << 24;
    /// It is letters with their note between letters.
    pub const RUBY_COLUMN: u32 = 1 << 25;
    /// It is shown in front of the whole page.
    pub const TOP: u32 = 1 << 26;
    /// It runs into the block that follows it.
    pub const RUN_IN: u32 = 1 << 27;
    /// It ends after some of its content.
    pub const CLAMPS: u32 = 1 << 28;
    /// It holds the pictures of a view transition.
    pub const OVER: u32 = 1 << 29;
    /// It keeps its size while the page is changed for a view transition.
    pub const HELD: u32 = 1 << 30;
    /// Nothing in its style gives it a turn of its own when the page is painted,
    /// or turns or moves it or what is in it. Boxes without it may still be so.
    pub const PLAIN: u32 = 1 << 31;
}

/// A box.
#[derive(Debug)]
pub struct LayoutBox {
    /// What it is.
    pub kind: Kind,
    /// Its style.
    pub style: Rc<Style>,
    /// The style of its first line.
    pub first_line: Option<Rc<Style>>,
    /// The element or text it is made for.
    pub node: Option<NodeRef>,
    /// The pseudo-element it is made for.
    pub pseudo: Option<PseudoKey>,
    /// The box around it.
    pub parent: BoxId,
    /// The boxes in it.
    pub children: Vec<BoxId>,
    /// What is true about it.
    pub flags: u32,
    /// The control it is.
    pub control: Option<Rc<Control>>,
    /// The marker beside it.
    pub marker: Option<BoxId>,
}

impl LayoutBox {
    /// Reports whether something is true.
    #[inline]
    pub fn is(&self, flag: u32) -> bool {
        self.flags & flag != 0
    }

    /// Reports whether it is where its parent puts it: not floating or placed.
    #[inline]
    pub fn is_in_flow(&self) -> bool {
        self.flags & (flag::FLOATS | flag::OUT) == 0
    }

    /// Reports whether it is a part of lines.
    #[inline]
    pub fn is_inline_level(&self) -> bool {
        self.is(flag::INLINE)
    }

    /// Reports whether it is an element with letters around and in it.
    #[inline]
    pub fn is_inline_box(&self) -> bool {
        matches!(self.kind, Kind::Inline | Kind::Ruby | Kind::RubyText)
    }

    /// Reports whether its style asks for a kind of containment that applies to
    /// a box of this kind: none but that of style applies to letters in lines or
    /// to rows and columns, and that of size to no table or cell either.
    pub fn is_contained(&self, wanted: Word) -> bool {
        let is_exempt = match wanted {
            Word::STYLE => false,
            Word::SIZE | Word::INLINE_SIZE => {
                self.is_inline_box()
                    || self.is_table_part()
                    || matches!(self.kind, Kind::Table | Kind::Cell)
            }
            _ => self.is_inline_box() || self.is_table_part(),
        };
        !is_exempt && contains(&self.style, wanted)
    }

    /// Reports whether it is a row or column of a table, or several.
    pub fn is_table_part(&self) -> bool {
        matches!(
            self.kind,
            Kind::Rows(_) | Kind::Row | Kind::Column | Kind::ColumnGroup
        )
    }

    /// Reports whether it is a picture or something like it.
    pub fn is_replaced(&self) -> bool {
        matches!(self.kind, Kind::Replaced(_) | Kind::Shapes(_))
    }

    /// Returns the size it has by itself, for pictures: that of the part shown.
    pub fn natural(&self) -> Option<Natural> {
        let (Kind::Replaced(natural) | Kind::Shapes(natural)) = &self.kind else {
            return None;
        };
        let (Some(part), Some(width), Some(height)) =
            (self.view_part(), natural.width, natural.height)
        else {
            return Some(*natural);
        };
        Some(Natural::sized(
            width * f64::from(part.width),
            height * f64::from(part.height),
        ))
    }

    /// Returns the part of a picture `object-view-box` asks for, in shares of
    /// the whole picture.
    pub fn view_part(&self) -> Option<Rect> {
        let shape = self.style.get(Property::OBJECT_VIEW_BOX).as_function()?;
        let Kind::Replaced(natural) = &self.kind else {
            return None;
        };
        natural.ratio?;
        let (width, height) = (natural.width?, natural.height?);
        let part = crate::shape::rectangle(shape, (width, height))?;
        let (width, height) = (width as f32, height as f32);
        (part.width.min(part.height) > 0.001).then(|| {
            Rect::new(
                part.x / width,
                part.y / height,
                part.width / width,
                part.height / height,
            )
        })
    }
}

/// What a picture of a view transition shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Shown {
    /// The whole page.
    Page,
    /// The box of an element.
    Box(BoxId),
}

/// The boxes that are shown as pictures and not where they are.
#[derive(Clone, Debug, Default)]
pub struct Captured {
    /// The boxes of elements.
    pub boxes: FastMap<BoxId, ()>,
    /// Whether the page itself is.
    pub has_page: bool,
}

impl Captured {
    /// Adds an element with its box. `is_root` is whether it is the root
    /// element, which stands for the page.
    pub fn add(&mut self, id: BoxId, is_root: bool) -> Shown {
        if is_root {
            self.has_page = true;
            return Shown::Page;
        }
        self.boxes.insert(id, ());
        Shown::Box(id)
    }

    /// Reports whether nothing is.
    pub fn is_empty(&self) -> bool {
        !self.has_page && self.boxes.is_empty()
    }
}

/// The boxes of a page.
#[derive(Debug, Default)]
pub struct Tree {
    /// The boxes. The first one is the view.
    pub boxes: Vec<LayoutBox>,
    /// The boxes of nodes.
    pub by_node: FastMap<NodeRef, BoxId>,
    /// Where the boxes in front of the page stand among each other.
    pub fronts: FastMap<BoxId, u32>,
    /// The boxes of pseudo-elements.
    pub by_pseudo: FastMap<(NodeRef, PseudoKey), BoxId>,
    /// Whether the page is shown as old browsers did.
    pub is_quirky: bool,
    /// Whether there is a box whose content is not seen because of
    /// `content-visibility`.
    pub has_skipped: bool,
    /// Whether there is a box that ends after some of its content.
    pub has_clamps: bool,
    /// What takes part in view transitions and is not painted where it is.
    pub captured: Captured,
    /// What the pictures of view transitions show as it is now.
    pub shows: FastMap<BoxId, Shown>,
}

impl std::ops::Index<BoxId> for Tree {
    type Output = LayoutBox;

    #[inline]
    fn index(&self, id: BoxId) -> &LayoutBox {
        &self.boxes[id.0 as usize]
    }
}

impl std::ops::IndexMut<BoxId> for Tree {
    #[inline]
    fn index_mut(&mut self, id: BoxId) -> &mut LayoutBox {
        &mut self.boxes[id.0 as usize]
    }
}

impl Tree {
    /// Returns the box that ends after some of its content that a box is in, if
    /// both mix with each other.
    pub fn clamp_around(&self, own: &LayoutBox) -> Option<BoxId> {
        let mut at = own.parent;
        while !self[at].is(flag::CLAMPS) {
            if self[at].is(flag::CONTEXT) || at == BoxId::VIEW {
                return None;
            }
            at = self[at].parent;
        }
        Some(at)
    }

    /// Returns the box that places another one that is out of the flow.
    pub fn holder(&self, id: BoxId) -> BoxId {
        if self[id].is(flag::TOP) {
            return BoxId::VIEW;
        }
        let is_fixed = self[id].style.word(Property::POSITION) == Word::FIXED;
        let wanted = if is_fixed {
            flag::HOLDS_FIXED
        } else {
            flag::HOLDS_OUT | flag::HOLDS_FIXED
        };
        let mut at = self[id].parent;
        while at != BoxId::VIEW && !self[at].is(wanted) {
            let spanned = Some(at).filter(|at| self[*at].is(flag::SPANS));
            let columns = spanned.and_then(|at| self.columns_of(at));
            at = columns.unwrap_or(self[at].parent);
        }
        at
    }

    /// Returns the box with the columns that a box asking to span all of them is
    /// in, if there is one.
    pub fn columns_of(&self, spanner: BoxId) -> Option<BoxId> {
        let mut at = self[spanner].parent;
        loop {
            let own = &self[at];
            if own.is(flag::COLUMNS) {
                return Some(at);
            }
            if at == BoxId::VIEW || !own.is_in_flow() || own.is(flag::CONTEXT) {
                return None;
            }
            at = own.parent;
        }
    }

    /// Reports whether a box is another one or in it.
    pub fn is_inside(&self, inner: BoxId, outer: BoxId) -> bool {
        let mut at = inner;
        loop {
            if at == outer {
                return true;
            }
            if at == BoxId::VIEW {
                return false;
            }
            at = self[at].parent;
        }
    }
}

/// How an element is shown.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Display {
    /// How it goes with what is around it.
    outer: Outer,
    /// How what is in it is shown.
    inner: Word,
    /// Whether it has a marker.
    is_item: bool,
    /// Whether it runs into the block that follows it.
    is_run_in: bool,
}

/// How an element goes with what is around it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Outer {
    /// Not at all.
    Nothing,
    /// Only its children do.
    Contents,
    /// As a block.
    Block,
    /// As a part of lines.
    Inline,
    /// As a part of a table.
    Table,
}

/// Reads `display`.
fn read_display(value: &Value) -> Display {
    let mut display = Display {
        outer: Outer::Block,
        inner: Word::FLOW,
        is_item: false,
        is_run_in: false,
    };
    let mut has_outer = false;
    for word in value.items().iter().filter_map(Value::word) {
        let (outer, inner) = match word {
            Word::NONE => (Outer::Nothing, Word::FLOW),
            Word::CONTENTS => (Outer::Contents, Word::FLOW),
            Word::BLOCK => (Outer::Block, display.inner),
            Word::INLINE => (Outer::Inline, display.inner),
            Word::INLINE_BLOCK => (Outer::Inline, Word::FLOW_ROOT),
            Word::INLINE_FLEX | Word::WEBKIT_INLINE_BOX => (Outer::Inline, Word::FLEX),
            Word::INLINE_GRID => (Outer::Inline, Word::GRID),
            Word::INLINE_GRID_LANES => (Outer::Inline, Word::GRID_LANES),
            Word::INLINE_TABLE => (Outer::Inline, Word::TABLE),
            Word::RUN_IN => {
                display.is_run_in = true;
                continue;
            }
            Word::LIST_ITEM => {
                display.is_item = true;
                continue;
            }
            Word::RUBY if !has_outer => (Outer::Inline, Word::RUBY),
            Word::RUBY_TEXT | Word::RUBY_BASE => (Outer::Inline, word),
            Word::RUBY_BASE_CONTAINER | Word::RUBY_TEXT_CONTAINER => (Outer::Inline, Word::FLOW),
            Word::MATH if !has_outer => (Outer::Inline, Word::FLOW_ROOT),
            Word::MATH => (display.outer, Word::FLOW_ROOT),
            Word::WEBKIT_BOX => (Outer::Block, Word::FLEX),
            Word::TABLE_ROW_GROUP
            | Word::TABLE_HEADER_GROUP
            | Word::TABLE_FOOTER_GROUP
            | Word::TABLE_ROW
            | Word::TABLE_CELL
            | Word::TABLE_COLUMN_GROUP
            | Word::TABLE_COLUMN
            | Word::TABLE_CAPTION => (Outer::Table, word),
            other => (display.outer, other),
        };
        has_outer |= outer != display.outer || word == Word::BLOCK;
        display.outer = outer;
        display.inner = inner;
    }
    display
}

/// Reports whether a style has a property of one of some groups changed.
fn has(style: &Style, property: Property, usual: Word) -> bool {
    !style.get(property).is(usual)
}

/// Reports whether an element is drawn as a whole and moved, which makes it
/// hold what is fixed.
pub fn is_transformed(style: &Style) -> bool {
    [
        Property::TRANSFORM,
        Property::TRANSLATE,
        Property::ROTATE,
        Property::SCALE,
        Property::PERSPECTIVE,
    ]
    .into_iter()
    .any(|property| has(style, property, Word::NONE))
        || crate::motion::is_moved(style)
}

/// Reports whether a box with a style and flags is painted in its turn and
/// stays where it is, without looking at everything that could change that.
fn is_plain(style: &Style, flags: u32) -> bool {
    const OTHER: u32 =
        flag::HOLDS_OUT | flag::HOLDS_FIXED | flag::WILL_STACK | flag::ITEM | flag::ROOT;
    flags & OTHER == 0
        && style.shares_group(&Style::initial(), Property::TRANSFORM)
        && style.number(Property::OPACITY) >= 1.0
        && style.get(Property::CONTAIN).is(Word::NONE)
        && style.get(Property::CONTENT_VISIBILITY).is(Word::VISIBLE)
}

/// Reports whether a kind of containment is asked for.
pub fn contains(style: &Style, wanted: Word) -> bool {
    let is_apart = matches!(
        style.word(Property::CONTENT_VISIBILITY),
        Word::AUTO | Word::HIDDEN
    );
    if is_apart && matches!(wanted, Word::LAYOUT | Word::STYLE | Word::PAINT) {
        return true;
    }
    let items = style.get(Property::CONTAIN).items();
    if items[0].is(Word::NONE) {
        return false;
    }
    items.iter().any(|item| match item.word() {
        Some(Word::STRICT) => wanted != Word::INLINE_SIZE,
        Some(Word::CONTENT) => {
            matches!(wanted, Word::LAYOUT | Word::STYLE | Word::PAINT)
        }
        Some(word) => word == wanted,
        None => false,
    })
}

/// Returns how many bytes of a text `::first-letter` takes: the first letter
/// with the punctuation before and after it, and the spaces between them.
/// `is_dutch` text takes both letters of the digraph `ij`.
fn first_letter_length(text: &str, is_dutch: bool) -> usize {
    use unicode::Category::{
        ClosePunctuation, ConnectorPunctuation, DashPunctuation, FinalPunctuation,
        InitialPunctuation, OpenPunctuation, OtherPunctuation, SpaceSeparator,
    };
    let is_mark = |c: char| {
        matches!(
            unicode::category(c),
            ClosePunctuation
                | ConnectorPunctuation
                | DashPunctuation
                | FinalPunctuation
                | InitialPunctuation
                | OpenPunctuation
                | OtherPunctuation
        )
    };
    let is_space = |c: char| unicode::category(c) == SpaceSeparator && c != '\u{3000}';
    let mut before = 0;
    for (at, c) in text.char_indices() {
        if is_mark(c) {
            before = at + c.len_utf8();
        } else if before == 0 || !is_space(c) {
            break;
        }
    }
    let spaced = text[before..].trim_start_matches(is_space);
    let before = text.len() - spaced.len();
    let mut end = text.len();
    unicode::segment::graphemes(spaced, |at| {
        if at > 0 && end == text.len() {
            end = before + at;
        }
    });
    if is_dutch && (spaced.starts_with("IJ") || spaced.starts_with("ij")) {
        end = before + 2;
    }
    let mut length = end;
    for (at, c) in text[end..].char_indices() {
        let follows =
            is_mark(c) && !matches!(unicode::category(c), OpenPunctuation | DashPunctuation);
        if follows {
            length = end + at + c.len_utf8();
        } else if !is_space(c) || matches!(c, ' ' | '\u{a0}') {
            break;
        }
    }
    length
}

/// Reports whether only `white-space` characters that can go are in a text.
fn is_blank(text: &str) -> bool {
    text.bytes()
        .all(|byte| matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0c))
}

/// The properties whose change, if `will-change` names it, makes a box hold what
/// is fixed.
const HOLDING: [&str; 10] = [
    "transform",
    "-webkit-transform",
    "translate",
    "rotate",
    "scale",
    "perspective",
    "-webkit-perspective",
    "transform-style",
    "offset-path",
    "contain",
];

/// The properties whose change, if `will-change` names it, makes a box be
/// painted as a whole.
const STACKING: [&str; 20] = [
    "opacity",
    "transform",
    "-webkit-transform",
    "translate",
    "rotate",
    "scale",
    "perspective",
    "-webkit-perspective",
    "transform-style",
    "offset-path",
    "view-transition-name",
    "filter",
    "backdrop-filter",
    "position",
    "clip-path",
    "mask",
    "mask-image",
    "mix-blend-mode",
    "isolation",
    "contain",
];

/// Which pseudo-elements that have to do with scrolling rules are for.
#[derive(Clone, Copy, Debug)]
struct Wants {
    /// Buttons that scroll.
    buttons: bool,
    /// Marks of elements.
    markers: bool,
    /// Marks of columns.
    columns: bool,
}

/// Builds the boxes of a page.
struct Builder<'p> {
    /// The page.
    page: &'p dyn Page,
    /// What was built.
    tree: Tree,
    /// The values without any declaration.
    initial: Rc<Style>,
    /// The counters.
    counters: Counters,
    /// How many quotes are open.
    quotes: usize,
    /// The ways counters are written.
    styles: Rc<CounterStyles>,
    /// The styles of blocks no element made, by that around them.
    plain: RefCell<FastMap<usize, (Rc<Style>, Rc<Style>)>>,
    /// The element whose `overflow` is that of the window.
    passes: Option<NodeRef>,
    /// The blocks whose first line has a style.
    firsts: Vec<BoxId>,
    /// How many boxes around the current one have content that is not seen.
    skipped: u32,
    /// The style texts take from an element without a box of its own.
    inherited: Option<Rc<Style>>,
    /// Which pseudo-elements that have to do with scrolling rules are for.
    wants: Wants,
    /// The scroll containers around the current box that have scroll markers,
    /// with the boxes those go to.
    groups: Vec<(BoxId, BoxId)>,
    /// Whether a view transition is shown.
    has_parts: bool,
    /// Whether elements have view transitions of their own.
    has_scopes: bool,
    /// The elements that view transitions show, with the boxes of the pictures
    /// of them as they are now.
    pictures: Vec<(Option<BoxId>, Named)>,
}

/// Builds the boxes of a page.
pub fn build(page: &dyn Page, root: Option<NodeRef>) -> Tree {
    let mut style = Style::child_of(&Style::initial());
    style.set(Property::DISPLAY, Word::BLOCK.into());
    let root_style = root.map(|root| page.style(root));
    let root_node = root;
    let mut passes = root;
    if let Some(root) = &root_style {
        let body = root_body(page, root_node.expect("it has a style"), root);
        passes = body.as_ref().map_or(root_node, |own| Some(own.0));
        let source = body.as_ref().map_or(root, |own| &own.1);
        for property in [Property::WRITING_MODE, Property::DIRECTION] {
            style.set(property, source.get(property).clone());
        }
        let scroller = match &body {
            Some((_, body)) if is_overflow_visible(root) => body,
            _ => {
                passes = root_node;
                root
            }
        };
        for property in [Property::OVERFLOW_X, Property::OVERFLOW_Y] {
            let value = scroller.get(property).clone();
            style.set(property, value);
        }
    }
    let mut builder = Builder {
        page,
        tree: Tree {
            is_quirky: page.is_quirky(),
            ..Tree::default()
        },
        initial: Style::initial(),
        counters: Counters::default(),
        quotes: 0,
        styles: page.counter_styles(),
        plain: RefCell::default(),
        passes,
        firsts: Vec::new(),
        skipped: 0,
        inherited: None,
        wants: Wants {
            buttons: page.has_rules_for(&PseudoKey::is_scroll_button),
            markers: page.has_rules_for(&|key| key == PseudoKey::scroll_marker()),
            columns: page
                .has_rules_for(&|key| key.is_scroll_marker() && key != PseudoKey::scroll_marker()),
        },
        groups: Vec::new(),
        has_parts: page.has_parts(),
        has_scopes: page.has_scopes(),
        pictures: Vec::new(),
    };
    builder.tree.boxes.push(LayoutBox {
        kind: Kind::Block,
        style: Rc::new(style),
        first_line: None,
        node: None,
        pseudo: None,
        parent: BoxId::VIEW,
        children: Vec::new(),
        flags: flag::HOLDS_OUT
            | flag::HOLDS_FIXED
            | flag::CONTEXT
            | flag::ANONYMOUS
            | flag::CLIPS
            | flag::HIDES,
        control: None,
        marker: None,
    });
    if let Some(root) = root {
        builder.element(BoxId::VIEW, root);
        if builder.has_parts {
            builder.transition(BoxId::VIEW, root);
        }
        builder.settle_block(BoxId::VIEW);
        builder.note_captured();
        for id in std::mem::take(&mut builder.firsts).into_iter().rev() {
            builder.spread_first(id);
        }
    }
    builder.tree
}

/// Returns the `body` of a page with its style, if that decides how the view
/// runs.
fn root_body(page: &dyn Page, node: NodeRef, root: &Style) -> Option<(NodeRef, Rc<Style>)> {
    let is_open = |style: &Style| {
        let kinds = style.get(Property::CONTAINER_TYPE).items();
        let is_sized = |item: &Value| item.is(Word::SIZE) || item.is(Word::INLINE_SIZE);
        style.get(Property::CONTAIN).is(Word::NONE) && !kinds.iter().any(is_sized)
    };
    if !node.is_html(name::html) || !is_open(root) {
        return None;
    }
    let body = node.children().find(|child| child.is_html(name::body))?;
    let style = page.style(body);
    let is_shown = !style.get(Property::DISPLAY).is(Word::NONE);
    (is_shown && is_open(&style)).then_some((body, style))
}

/// Reports whether what sticks out of a box is seen.
fn is_overflow_visible(style: &Style) -> bool {
    style.word(Property::OVERFLOW_X) == Word::VISIBLE
        && style.word(Property::OVERFLOW_Y) == Word::VISIBLE
}

impl Builder<'_> {
    /// Adds a box to another one.
    fn add(&mut self, parent: BoxId, kind: Kind, style: Rc<Style>, flags: u32) -> BoxId {
        let id = BoxId(self.tree.boxes.len() as u32);
        self.tree.boxes.push(LayoutBox {
            kind,
            style,
            first_line: None,
            node: None,
            pseudo: None,
            parent,
            children: Vec::new(),
            flags,
            control: None,
            marker: None,
        });
        self.tree[parent].children.push(id);
        id
    }

    /// Returns the style of a box without an element in another one.
    fn plain_style(&self, around: &Rc<Style>) -> Rc<Style> {
        let key = Rc::as_ptr(around) as usize;
        if let Some((_, style)) = self.plain.borrow().get(&key) {
            return style.clone();
        }
        let mut style = Style::child_of(around);
        style.set(Property::DISPLAY, Word::BLOCK.into());
        style.set(
            Property::UNICODE_BIDI,
            around.get(Property::UNICODE_BIDI).clone(),
        );
        let style = Rc::new(style);
        let mut plain = self.plain.borrow_mut();
        plain.insert(key, (around.clone(), style.clone()));
        style
    }

    /// Returns the style of a text in a box: that of the box, unless an
    /// element without a box of its own is between them.
    fn text_style(&self, parent: BoxId) -> Rc<Style> {
        let inherited = self.inherited.clone();
        inherited.unwrap_or_else(|| self.tree[parent].style.clone())
    }

    /// Adds a text of the browser.
    fn add_text(&mut self, parent: BoxId, text: &str) {
        if text.is_empty() {
            return;
        }
        let style = self.text_style(parent);
        self.add(
            parent,
            Kind::Text(Source::Own(text.into())),
            style,
            flag::INLINE,
        );
    }

    /// Adds the box of a node.
    fn node(&mut self, parent: BoxId, node: NodeRef) {
        match node.kind() {
            NodeKind::Element => {
                let around = self.inherited.take();
                self.element(parent, node);
                self.inherited = around;
            }
            NodeKind::Text | NodeKind::CData => {
                if node.as_text().is_none_or(|text| text.is_empty()) {
                    return;
                }
                let style = self.text_style(parent);
                let id = self.add(parent, Kind::Text(Source::Node(node)), style, flag::INLINE);
                self.tree[id].node = Some(node);
                self.tree.by_node.insert(node, id);
            }
            _ => {}
        }
    }

    /// Returns the style the box of the root element has. It runs the way the
    /// view does, which may be as `body` says, though the style of the element
    /// itself and what inherits from it stay as they are.
    fn runs_as_view(&self, style: Rc<Style>) -> Rc<Style> {
        let view = &self.tree[BoxId::VIEW].style;
        let ways = [Property::WRITING_MODE, Property::DIRECTION];
        if ways.iter().all(|way| style.get(*way) == view.get(*way)) {
            return style;
        }
        let mut own = (*style).clone();
        for way in ways {
            own.set(way, view.get(way).clone());
        }
        Rc::new(own)
    }

    /// Adds the boxes of an element.
    fn element(&mut self, parent: BoxId, node: NodeRef) {
        let mut style = self.page.style(node);
        if parent == BoxId::VIEW {
            style = self.runs_as_view(style);
        }
        style = crate::motion_url::resolved(node, style);
        let mut display = read_display(style.get(Property::DISPLAY));
        if display.outer == Outer::Table && node.is_html(name::fieldset) {
            display.outer = Outer::Block;
            display.inner = Word::FLOW;
        }
        if display.outer == Outer::Nothing {
            return;
        }
        let front = self.page.front(node, &style);
        if self.skipped > 0 && front.is_some() {
            return;
        }
        let content = self.page.content(node, &style);
        if matches!(content, Content::Nothing) {
            return;
        }
        self.count(node, &style, display.is_item);
        if display.outer == Outer::Contents {
            let is_button =
                matches!(&content, Content::Control(own) if matches!(**own, Control::Button));
            if is_button || matches!(content, Content::Children) {
                self.counters.enter();
                self.scroll_marker(parent, node);
                let buttons = self.scroll_buttons(parent, node);
                self.inherited = Some(self.plain_style(&style));
                self.contents(parent, node, &style);
                self.tree[parent].children.extend(buttons);
                self.counters.leave();
            }
            return;
        }
        if let Some(front) = front {
            self.backdrop(parent, node, front);
        }
        let id = self.make(parent, &style, display, &content);
        if let Some(front) = front.filter(|_| self.tree[id].is(flag::OUT)) {
            self.tree[id].flags |= flag::TOP;
            self.tree.fronts.insert(id, front);
        }
        self.tree[id].node = Some(node);
        self.tree.by_node.insert(node, id);
        if let Content::Control(control) = &content {
            self.tree[id].control = Some(control.clone());
        }
        self.set_flags(id, Some(node));
        let is_skipping = self.tree[id].is(flag::SKIPS);
        self.skipped += u32::from(is_skipping);
        self.counters.enter();
        let is_scoped = contains(&style, Word::STYLE);
        let outer_scope = is_scoped.then(|| (self.counters.contain(), self.quotes));
        let outer = self.tree[id].parent;
        self.scroll_marker(self.scroll_parent(id), node);
        let holder = if outer == BoxId::VIEW { id } else { outer };
        let buttons = self.scroll_buttons(holder, node);
        let group = self.scroll_marker_group(id, holder, node, &style);
        let marks = group.map_or(Vec::new(), |group| self.column_markers(group, node));
        match &content {
            Content::Children => {
                if display.is_item {
                    self.marker(id, node, &style, true);
                }
                self.contents(id, node, &style);
            }
            Content::Control(control) => self.control(id, node, &style, control),
            Content::Text(text) => self.add_text(id, text),
            Content::Replaced(_) if node.any_shadow().is_some() => {
                for child in self.page.children(node) {
                    self.node(id, child);
                }
            }
            _ => {}
        }
        if let Some(group) = group {
            self.tree[group].children.extend(marks);
            self.groups.pop();
        }
        if self.has_parts && !self.tree[id].is(flag::ROOT) {
            self.transition(id, node);
        }
        if let Some((floor, quotes)) = outer_scope {
            self.counters.release(floor);
            self.quotes = quotes;
        }
        self.counters.leave();
        self.skipped -= u32::from(is_skipping);
        self.tree[holder].children.extend(buttons);
        if let Some(group) = group {
            self.settle(group);
            if style
                .get(Property::SCROLL_MARKER_GROUP)
                .items()
                .iter()
                .any(|item| item.is(Word::AFTER))
            {
                self.tree[holder].children.push(group);
            }
        }
        self.settle(id);
        if matches!(self.tree[id].kind, Kind::Block | Kind::Cell | Kind::Caption) {
            self.tree[id].first_line = self.page.pseudo(node, PseudoKey::FirstLine);
            if self.tree[id].first_line.is_some() {
                self.firsts.push(id);
            }
            if let Some(letter) = self.page.pseudo(node, PseudoKey::FirstLetter) {
                self.first_letter(id, node, &letter);
            }
        }
    }

    /// Returns the box that is next on the way out from a box to what scrolls it.
    fn scroll_parent(&self, id: BoxId) -> BoxId {
        if self.tree[id].is(flag::OUT) {
            self.tree.holder(id)
        } else {
            self.tree[id].parent
        }
    }

    /// Reports whether the content of a box can be scrolled.
    fn is_scroller(&self, id: BoxId) -> bool {
        let own = &self.tree[id];
        let is_cut = |property: Property| own.style.word(property) == Word::CLIP;
        own.is(flag::CLIPS)
            && !(is_cut(Property::OVERFLOW_X) || is_cut(Property::OVERFLOW_Y))
            && !matches!(own.kind, Kind::Inline)
    }

    /// Adds the box for the scroll markers of an element with the box `id`, if it
    /// scrolls and has one. The box goes in `holder`, before the element unless
    /// it has to be put there later.
    fn scroll_marker_group(
        &mut self,
        id: BoxId,
        holder: BoxId,
        node: NodeRef,
        style: &Style,
    ) -> Option<BoxId> {
        let place = style.get(Property::SCROLL_MARKER_GROUP);
        let is_root = holder == id;
        if place.is(Word::NONE) || !(is_root || self.is_scroller(id)) {
            return None;
        }
        let key = PseudoKey::scroll_marker_group();
        let own = self.page.pseudo(node, key)?;
        let display = read_display(own.get(Property::DISPLAY));
        if matches!(display.outer, Outer::Nothing | Outer::Contents) {
            return None;
        }
        let group = self.make(holder, &own, display, &Content::Children);
        self.tree[group].node = Some(node);
        self.tree[group].pseudo = Some(key);
        self.tree.by_pseudo.insert((node, key), group);
        self.set_flags(group, None);
        self.tree[holder].children.pop();
        if !place.items().iter().any(|item| item.is(Word::AFTER)) {
            let children = &mut self.tree[holder].children;
            let at = children.iter().rposition(|own| *own == id);
            children.insert(at.unwrap_or(0), group);
        }
        let scroller = if is_root { BoxId::VIEW } else { id };
        self.groups.push((scroller, group));
        Some(group)
    }

    /// Adds the scroll marker of an element to those of what scrolls it. `from`
    /// is the box to look for that from.
    fn scroll_marker(&mut self, from: BoxId, node: NodeRef) {
        if !self.wants.markers || self.groups.is_empty() {
            return;
        }
        let mut at = from;
        while at != BoxId::VIEW && !self.is_scroller(at) {
            at = self.scroll_parent(at);
        }
        let group = self.groups.iter().rev().find(|own| own.0 == at);
        if let Some((_, group)) = group.copied() {
            self.pseudo(group, node, PseudoKey::scroll_marker());
        }
    }

    /// Makes the scroll markers of the columns of an element. They still have to
    /// be put in `group`, after those of what is in the element.
    fn column_markers(&mut self, group: BoxId, node: NodeRef) -> Vec<BoxId> {
        let first = self.tree[group].children.len();
        let has_columns = |own: &BoxId| {
            let own = &self.tree[*own];
            own.is(flag::COLUMNS)
        };
        let is_wanted = self.wants.columns && self.tree.by_node.get(&node).is_some_and(has_columns);
        if is_wanted {
            for number in 0..self.page.columns(node) {
                self.pseudo(group, node, PseudoKey::ColumnMarker(number));
            }
        }
        self.tree[group].children.split_off(first)
    }

    /// Makes the buttons that scroll an element. They still have to be put in
    /// `holder`.
    fn scroll_buttons(&mut self, holder: BoxId, node: NodeRef) -> Vec<BoxId> {
        if !self.wants.buttons {
            return Vec::new();
        }
        let first = self.tree[holder].children.len();
        let flow = self.page.style(node).flow();
        for part in [0, 2, 3, 1] {
            self.scroll_button(holder, node, PseudoKey::scroll_button(flow.side(part)));
        }
        self.tree[holder].children.split_off(first)
    }

    /// Adds a button that scrolls an element.
    fn scroll_button(&mut self, holder: BoxId, node: NodeRef, key: PseudoKey) {
        let Some(style) = self.page.pseudo(node, key) else {
            return;
        };
        let content = style.get(Property::CONTENT);
        let display = read_display(style.get(Property::DISPLAY));
        if matches!(content.word(), Some(Word::NONE | Word::NORMAL))
            || matches!(display.outer, Outer::Nothing | Outer::Contents)
        {
            return;
        }
        self.count(node, &style, display.is_item);
        let control = Rc::new(Control::Button);
        let id = self.make(holder, &style, display, &Content::Control(control.clone()));
        let own = &mut self.tree[id];
        own.node = Some(node);
        own.pseudo = Some(key);
        own.control = Some(control);
        self.tree.by_pseudo.insert((node, key), id);
        self.set_flags(id, None);
        self.counters.enter();
        self.generated(id, node, &style, content);
        self.counters.leave();
        self.settle(id);
    }

    /// Adds the view transition of an element to a box.
    fn transition(&mut self, parent: BoxId, node: NodeRef) {
        let Some(parts) = self.page.parts(node) else {
            return;
        };
        let key = |part: Part, name: Option<Atom>| PseudoKey::Transition(part, name);
        let first = self.pictures.len();
        let nodes = parts.groups.iter().filter_map(|group| group.node);
        self.pictures.extend(nodes.map(|node| (None, node)));
        let Some(whole) = self.part(parent, node, key(Part::Whole, None), None) else {
            return;
        };
        self.tree[whole].flags |= flag::OVER;
        let mut next = first;
        let mut inside: Vec<Option<BoxId>> = Vec::with_capacity(parts.groups.len());
        for group in &parts.groups {
            let name = Some(group.name);
            let around = match group.around {
                Some(around) => inside[around],
                None => Some(whole),
            };
            let own =
                around.and_then(|around| self.part(around, node, key(Part::Group, name), None));
            let pair = own.and_then(|own| self.part(own, node, key(Part::Pair, name), None));
            let picture = pair.and_then(|pair| self.pictures_of(pair, node, group));
            if group.node.is_some() {
                self.pictures[next].0 = picture;
                next += 1;
            }
            inside.push(match own.filter(|_| group.has_inner) {
                Some(own) => self.part(own, node, key(Part::Children, name), None),
                None => None,
            });
        }
        for id in (whole.0..self.tree.boxes.len() as u32).rev() {
            self.settle(BoxId(id));
        }
    }

    /// Adds the pictures of something in a view transition as it was and as it
    /// is. Returns the box of the latter.
    fn pictures_of(
        &mut self,
        pair: BoxId,
        node: NodeRef,
        group: &css::stage::Group,
    ) -> Option<BoxId> {
        let mut made = [(Part::Old, group.old), (Part::New, group.new)].map(|(part, size)| {
            let (width, height) = size?;
            let natural = Natural::sized(width, height);
            let key = PseudoKey::Transition(part, Some(group.name));
            self.part(pair, node, key, Some(natural))
        });
        made[1].take()
    }

    /// Adds a pseudo-element of a view transition, which is a picture if it has
    /// a size of its own.
    fn part(
        &mut self,
        parent: BoxId,
        node: NodeRef,
        key: PseudoKey,
        natural: Option<Natural>,
    ) -> Option<BoxId> {
        let mut style = self.page.pseudo(node, key)?;
        let is_placed = matches!(style.word(Property::POSITION), Word::ABSOLUTE | Word::FIXED);
        if !is_placed && matches!(key, PseudoKey::Transition(Part::Whole, _)) {
            let mut own = (*style).clone();
            own.set(Property::POSITION, Word::ABSOLUTE.into());
            style = Rc::new(own);
        }
        let display = read_display(style.get(Property::DISPLAY));
        if matches!(display.outer, Outer::Nothing | Outer::Contents) {
            return None;
        }
        let content = natural.map_or(Content::Children, Content::Replaced);
        let id = self.make(parent, &style, display, &content);
        self.tree[id].node = Some(node);
        self.tree[id].pseudo = Some(key);
        self.tree.by_pseudo.insert((node, key), id);
        self.set_flags(id, None);
        Some(id)
    }

    /// Notes which boxes view transitions show as pictures.
    fn note_captured(&mut self) {
        for (picture, (node, key)) in std::mem::take(&mut self.pictures) {
            let id = match key {
                Some(key) => self.tree.by_pseudo.get(&(node, key)),
                None => self.tree.by_node.get(&node),
            };
            if let Some(id) = id.copied() {
                let is_root = self.tree[id].is(flag::ROOT);
                let shown = self.tree.captured.add(id, is_root);
                if let Some(picture) = picture {
                    self.tree.shows.insert(picture, shown);
                }
            }
        }
    }

    /// Adds what is between the page and an element that is in front of it, at
    /// a place among those that are.
    fn backdrop(&mut self, parent: BoxId, node: NodeRef, front: u32) {
        let Some(style) = self.page.pseudo(node, PseudoKey::Backdrop) else {
            return;
        };
        let display = read_display(style.get(Property::DISPLAY));
        let is_placed = matches!(style.word(Property::POSITION), Word::ABSOLUTE | Word::FIXED);
        if display.outer != Outer::Block || !is_placed {
            return;
        }
        let id = self.make(parent, &style, display, &Content::Children);
        self.tree[id].node = Some(node);
        self.tree[id].pseudo = Some(PseudoKey::Backdrop);
        self.tree.by_pseudo.insert((node, PseudoKey::Backdrop), id);
        self.set_flags(id, None);
        self.tree[id].flags |= flag::TOP;
        self.tree.fronts.insert(id, front);
    }

    /// Gives what can be in the first line of a block a style for that.
    fn spread_first(&mut self, id: BoxId) {
        let owner = self.tree[id].node;
        let Some(style) = self.tree[id].first_line.clone() else {
            return;
        };
        if let Some(owner) = owner {
            self.spread_first_of(id, owner, style);
        }
    }

    /// Spreads the style of the `::first-line` of `owner`, which `style` is in
    /// the box `id`, to what is in that box.
    fn spread_first_of(&mut self, id: BoxId, owner: NodeRef, style: Rc<Style>) {
        let children = self.tree[id].children.clone();
        if self.tree[id].is(flag::LINES) {
            for child in children {
                self.first_in_line(child, owner, &style);
            }
            return;
        }
        let first = children.into_iter().find(|child| {
            let own = &self.tree[*child];
            let is_hollow = own.is(flag::ANONYMOUS)
                && matches!(own.kind, Kind::Block)
                && own
                    .children
                    .iter()
                    .all(|inner| !self.tree[*inner].is_in_flow());
            own.is_in_flow() && !own.is(flag::OUTSIDE) && !is_hollow
        });
        let Some(first) = first else { return };
        let own = &self.tree[first];
        if !matches!(own.kind, Kind::Block) || own.first_line.is_some() || own.control.is_some() {
            return;
        }
        let made = match own.node {
            Some(_) if own.pseudo.is_none() && !own.is(flag::ANONYMOUS) => {
                self.page.pseudo_in(owner, PseudoKey::FirstLine, &own.style)
            }
            _ => None,
        };
        let made = made.unwrap_or(style);
        self.tree[first].first_line = Some(made.clone());
        self.spread_first_of(first, owner, made);
    }

    /// Gives something in a line a style for when that is the first one.
    /// `around` is that of what it is in, and `owner` the element whose first
    /// line it is.
    fn first_in_line(&mut self, id: BoxId, owner: NodeRef, around: &Rc<Style>) {
        let own = &self.tree[id];
        let made = match (&own.kind, own.node) {
            (Kind::Text(_) | Kind::Break, _) => around.clone(),
            (Kind::Inline, Some(node)) => match own.pseudo {
                None => self.page.style_in(node, around),
                Some(key @ (PseudoKey::Before | PseudoKey::After)) => {
                    let Some(made) = self.page.pseudo_in(node, key, around) else {
                        return;
                    };
                    made
                }
                Some(_) => return,
            },
            _ => return,
        };
        self.tree[id].first_line = Some(made.clone());
        for child in self.tree[id].children.clone() {
            self.first_in_line(child, owner, &made);
        }
    }

    /// Changes the counters for an element.
    fn count(&mut self, node: NodeRef, style: &Rc<Style>, is_item: bool) {
        let initial = &self.initial;
        let is_touched = is_item
            || !style.shares_group(initial, Property::COUNTER_RESET)
            || !style.shares_group(initial, Property::COUNTER_INCREMENT)
            || !style.shares_group(initial, Property::COUNTER_SET);
        if !is_touched {
            return;
        }
        let mut own_start = None;
        let own_value = item_value(node);
        if node.is_html(name::ol) {
            let element = node.as_element().expect("it is an element");
            let is_reversed = element.has_attribute(name::reversed);
            own_start = match (number_of(node, name::start), is_reversed) {
                (Some(start), false) => Some((start.saturating_sub(1), false)),
                (Some(start), true) => Some((start.saturating_add(1), true)),
                (None, _) => None,
            };
        }
        let counts = match style.get(Property::COUNTER_RESET) {
            Value::Word(Word::NONE) => Vec::new(),
            resets => self.reversed_starts(node, style, resets, own_start, is_item),
        };
        self.counters
            .apply(style, is_item, own_start, own_value, |name| {
                let known = counts.iter().find(|(known, _)| *known == name);
                known.map_or(0, |(_, count)| *count)
            });
    }

    /// Returns the first numbers of the counters in `resets` that count down
    /// and were given none. `own_start` is what attributes say about the one of
    /// lists.
    fn reversed_starts(
        &self,
        node: NodeRef,
        style: &Rc<Style>,
        resets: &Value,
        own_start: Option<(i64, bool)>,
        is_item: bool,
    ) -> Vec<(Atom, i64)> {
        pairs(resets, 0)
            .into_iter()
            .filter(|reset| {
                let is_list = reset.0.as_str() == "list-item";
                let is_given = is_list && own_start.is_some_and(|own| own.1);
                reset.2 && reset.1.is_none() && !is_given
            })
            .map(|reset| (reset.0, self.reversed_start(node, style, reset.0, is_item)))
            .collect()
    }

    /// Reports whether what follows a list inside a list belongs to the list
    /// around it, as an item of that one does.
    fn is_of_outer_list(node: NodeRef, sibling: NodeRef) -> bool {
        let is_list = |own: NodeRef| own.is_html(name::ol) || own.is_html(name::ul);
        sibling.is_html(name::li) && is_list(node) && node.parent().is_some_and(is_list)
    }

    /// Returns the first number of a counter of `name` that counts down and
    /// was given none, from what counts in its scope: the element that starts
    /// it, what is in that and what follows it, up to an element that starts
    /// a counter of the same name.
    fn reversed_start(&self, node: NodeRef, style: &Rc<Style>, name: Atom, is_item: bool) -> i64 {
        let mut tally = Tally::default();
        tally.add(style, name, is_item, item_value(node));
        self.tally_inside(node, name, &mut tally);
        if let Some(parent) = node.parent() {
            let siblings = self.page.children(parent);
            let after = siblings.iter().skip_while(|sibling| **sibling != node);
            for sibling in after.skip(1) {
                if name.as_str() == "list-item" && Self::is_of_outer_list(node, *sibling)
                    || self.starts(*sibling, name)
                    || !self.tally_node(*sibling, name, &mut tally)
                {
                    break;
                }
            }
        }
        tally.total()
    }

    /// Reports whether an element starts a counter of a name.
    fn starts(&self, node: NodeRef, name: Atom) -> bool {
        node.kind() == NodeKind::Element && {
            let style = self.page.style(node);
            let resets = pairs(style.get(Property::COUNTER_RESET), 0);
            resets.iter().any(|reset| reset.0 == name)
        }
    }

    /// Counts what a node and what is in it do to a counter. Returns whether
    /// what follows the node still belongs to the same counter. Items of
    /// lists go on after a list in a list.
    fn tally_node(&self, node: NodeRef, name: Atom, tally: &mut Tally) -> bool {
        if tally.is_over || node.kind() != NodeKind::Element {
            return !tally.is_over;
        }
        let style = self.page.style(node);
        let display = read_display(style.get(Property::DISPLAY));
        if display.outer == Outer::Nothing {
            return true;
        }
        if self.starts(node, name) {
            return name.as_str() == "list-item";
        }
        tally.add(&style, name, display.is_item, item_value(node));
        self.tally_inside(node, name, tally);
        !tally.is_over
    }

    /// Counts what the children of an element and its `::before` and
    /// `::after` do to a counter.
    fn tally_inside(&self, node: NodeRef, name: Atom, tally: &mut Tally) {
        self.tally_pseudo(node, PseudoKey::Before, name, tally);
        for child in self.page.children(node) {
            if !self.tally_node(child, name, tally) {
                break;
            }
        }
        self.tally_pseudo(node, PseudoKey::After, name, tally);
    }

    /// Counts what a pseudo-element that is shown does to a counter.
    fn tally_pseudo(&self, node: NodeRef, key: PseudoKey, name: Atom, tally: &mut Tally) {
        let Some(style) = self.page.pseudo(node, key) else {
            return;
        };
        let display = read_display(style.get(Property::DISPLAY));
        let content = style.get(Property::CONTENT).word();
        if display.outer != Outer::Nothing && !matches!(content, Some(Word::NONE | Word::NORMAL)) {
            tally.add(&style, name, display.is_item, None);
        }
    }

    /// Makes the box for a way to be shown.
    fn make(
        &mut self,
        parent: BoxId,
        style: &Rc<Style>,
        display: Display,
        content: &Content,
    ) -> BoxId {
        let is_inline = display.outer == Outer::Inline;
        let is_out = matches!(style.word(Property::POSITION), Word::ABSOLUTE | Word::FIXED);
        let floats = has(style, Property::FLOAT, Word::NONE);
        let is_block_ruby = read_display(self.tree[parent].style.get(Property::DISPLAY)).inner
            == Word::RUBY
            && matches!(self.tree[parent].kind, Kind::Block);
        let around = if is_block_ruby {
            &Kind::Ruby
        } else {
            &self.tree[parent].kind
        };
        let is_item = matches!(around, Kind::Flex | Kind::Grid);
        let mut display = display;
        let mut style = style.clone();
        let is_inlinized = matches!(around, Kind::Ruby | Kind::RubyText)
            && display.outer == Outer::Block
            && !is_out
            && !floats;
        if is_inlinized {
            let mut own = (*style).clone();
            own.set(Property::DISPLAY, Word::INLINE_BLOCK.into());
            display = read_display(own.get(Property::DISPLAY));
            style = Rc::new(own);
        } else if display.outer == Outer::Inline
            && display.inner == Word::FLOW
            && style.get(Property::WRITING_MODE)
                != self.tree[parent].style.get(Property::WRITING_MODE)
        {
            let mut own = (*style).clone();
            own.set(Property::DISPLAY, Word::INLINE_BLOCK.into());
            display = read_display(own.get(Property::DISPLAY));
            style = Rc::new(own);
        } else if (is_item || is_out || floats) && display.outer != Outer::Block {
            let mut own = (*style).clone();
            own.set(Property::DISPLAY, as_block(own.get(Property::DISPLAY)));
            display = read_display(own.get(Property::DISPLAY));
            style = Rc::new(own);
        }
        let mut flags = if display.outer == Outer::Inline {
            flag::INLINE
        } else {
            0
        };
        if display.is_run_in && !is_out && !floats {
            flags |= flag::RUN_IN;
        }
        let was_inline = matches!(
            style.original_display,
            Word::INLINE
                | Word::INLINE_BLOCK
                | Word::INLINE_TABLE
                | Word::INLINE_FLEX
                | Word::INLINE_GRID
        );
        if is_inline || is_out && was_inline {
            flags |= flag::WAS_INLINE;
        }
        if is_item {
            flags |= flag::ITEM;
        }
        let kind = match content {
            Content::Replaced(natural) => Kind::Replaced(natural.times(style.zoom)),
            Content::Shapes(natural) => Kind::Shapes(natural.times(style.zoom)),
            Content::Break => Kind::Break,
            Content::WordBreak => Kind::WordBreak,
            Content::Control(control) if !matches!(**control, Control::Button) => {
                if display.outer == Outer::Table {
                    flags |= flag::INLINE;
                }
                Kind::Block
            }
            _ => match (display.outer, display.inner) {
                (Outer::Table, Word::TABLE_ROW_GROUP) => Kind::Rows(Section::Body),
                (Outer::Table, Word::TABLE_HEADER_GROUP) => Kind::Rows(Section::Head),
                (Outer::Table, Word::TABLE_FOOTER_GROUP) => Kind::Rows(Section::Foot),
                (Outer::Table, Word::TABLE_ROW) => Kind::Row,
                (Outer::Table, Word::TABLE_CELL) => Kind::Cell,
                (Outer::Table, Word::TABLE_CAPTION) => Kind::Caption,
                (Outer::Table, Word::TABLE_COLUMN_GROUP) => Kind::ColumnGroup,
                (Outer::Table, Word::TABLE_COLUMN) => Kind::Column,
                (_, Word::FLEX) => Kind::Flex,
                (_, Word::GRID | Word::GRID_LANES) => Kind::Grid,
                (_, Word::TABLE) => Kind::Table,
                (Outer::Inline, Word::RUBY) => Kind::Ruby,
                (Outer::Inline, Word::RUBY_TEXT) if matches!(around, Kind::Ruby) => Kind::RubyText,
                (Outer::Inline, Word::FLOW | Word::RUBY_BASE | Word::RUBY_TEXT)
                    if !matches!(content, Content::Control(_)) =>
                {
                    Kind::Inline
                }
                _ => Kind::Block,
            },
        };
        if is_out {
            flags |= flag::OUT;
        } else if floats && !is_item {
            flags |= flag::FLOATS;
        }
        if display.inner == Word::FLOW_ROOT || matches!(content, Content::Control(_)) {
            flags |= flag::CONTEXT;
        }
        self.add(parent, kind, style, flags)
    }

    /// Reports whether a box is in one with a filter before columns come, or is
    /// one. What spans all columns would leave that.
    fn is_in_filter(&self, mut at: BoxId) -> bool {
        while at != BoxId::VIEW {
            let own = &self.tree[at];
            if own.is(flag::COLUMNS) {
                return false;
            }
            if has(&own.style, Property::FILTER, Word::NONE) {
                return true;
            }
            at = own.parent;
        }
        false
    }

    /// Notes what is true about a box because of its style.
    fn set_flags(&mut self, id: BoxId, node: Option<NodeRef>) {
        let own = &self.tree[id];
        let style = own.style.clone();
        let mut flags = own.flags;
        let is_line_part = own.is_inline_box();
        let is_positioned = has(&style, Property::POSITION, Word::STATIC);
        if is_positioned {
            flags |= flag::HOLDS_OUT;
            if style.word(Property::POSITION) == Word::RELATIVE {
                flags |= flag::MOVED;
            }
        }
        let wanted = style.get(Property::WILL_CHANGE);
        let has_wishes = !wanted.is(Word::AUTO);
        let will = |word: &str| {
            has_wishes
                && wanted.items().iter().any(|item| match item {
                    Value::Name(name) => name.as_str() == word,
                    Value::Word(own) => own.name() == word,
                    _ => false,
                })
        };
        let has_filter = has(&style, Property::FILTER, Word::NONE)
            || has(&style, Property::BACKDROP_FILTER, Word::NONE);
        let is_root = node.is_some_and(|node| {
            node.parent()
                .is_some_and(|parent| parent.kind() == NodeKind::Document)
        });
        if will("position") {
            flags |= flag::HOLDS_OUT;
        }
        if !is_line_part {
            let may_contain = !style.get(Property::CONTAIN).is(Word::NONE)
                || !style.get(Property::CONTENT_VISIBILITY).is(Word::VISIBLE);
            let holds_apart = |wanted: Word| may_contain && own.is_contained(wanted);
            let is_contained = holds_apart(Word::LAYOUT) || holds_apart(Word::PAINT);
            if is_transformed(&style)
                || is_contained
                || has(&style, Property::TRANSFORM_STYLE, Word::FLAT)
                || has_wishes && HOLDING.into_iter().any(will)
            {
                flags |= flag::HOLDS_FIXED;
            }
            if is_contained {
                flags |= flag::CONTEXT;
            }
            if holds_apart(Word::SIZE) {
                flags |= flag::SIZED_INLINE | flag::SIZED_BLOCK;
            }
            if holds_apart(Word::INLINE_SIZE) {
                flags |= flag::SIZED_INLINE;
            }
            let is_open =
                |property: Property| matches!(style.word(property), Word::VISIBLE | Word::CLIP);
            let is_track = matches!(
                own.kind,
                Kind::Rows(_) | Kind::Row | Kind::Column | Kind::ColumnGroup
            );

            if matches!(own.control.as_deref(), Some(Control::Field(..))) {
                flags |= flag::CLIPS | flag::HIDES | flag::CONTEXT;
            }
            if !is_track && (node.is_none() || node != self.passes) {
                if !is_open(Property::OVERFLOW_X) || !is_open(Property::OVERFLOW_Y) {
                    flags |= flag::CLIPS | flag::CONTEXT;
                }
                if !is_overflow_visible(&style) {
                    flags |= flag::HIDES;
                }
            }
            if holds_apart(Word::PAINT) {
                flags |= flag::HIDES;
            }
            let has_columns = has(&style, Property::COLUMN_COUNT, Word::AUTO)
                || has(&style, Property::COLUMN_WIDTH, Word::AUTO)
                || has(&style, Property::COLUMN_HEIGHT, Word::AUTO);
            if has_columns && matches!(own.kind, Kind::Block | Kind::Cell | Kind::Caption) {
                flags |= flag::COLUMNS | flag::CONTEXT;
            }
            if style.word(Property::COLUMN_SPAN) == Word::ALL
                && own.is_in_flow()
                && !self.is_in_filter(own.parent)
            {
                flags |= flag::SPANS | flag::CONTEXT;
            }
            if flags & flag::COLUMNS == 0
                && crate::clamp::is_clamped(&own.kind, own.control.as_deref(), &style)
            {
                flags |= flag::CLAMPS | flag::CONTEXT;
            }
            let is_kind = |word: Word| {
                let items = style.get(Property::CONTAINER_TYPE).items();
                items.iter().any(|item| item.is(word))
            };
            if is_kind(Word::SIZE) || is_kind(Word::INLINE_SIZE) {
                flags |= flag::SIZED_INLINE | flag::CONTEXT;
                if is_kind(Word::SIZE) {
                    flags |= flag::SIZED_BLOCK;
                }
            }
            if node.is_some_and(|node| self.page.is_skipping(node, &style)) {
                flags |= flag::SKIPS
                    | flag::HIDES
                    | flag::SIZED_INLINE
                    | flag::SIZED_BLOCK
                    | flag::CONTEXT
                    | flag::HOLDS_FIXED;
            }
            if has(&style, Property::ALIGN_CONTENT, Word::NORMAL) && matches!(own.kind, Kind::Block)
            {
                flags |= flag::CONTEXT;
            }
            if self.tree[own.parent].style.get(Property::WRITING_MODE)
                != style.get(Property::WRITING_MODE)
            {
                flags |= flag::CONTEXT;
            }
        }
        let is_named = has(&style, Property::VIEW_TRANSITION_NAME, Word::NONE);
        let takes_index = is_positioned || own.flags & flag::ITEM != 0;
        if is_named
            || has_wishes && STACKING.into_iter().any(will)
            || takes_index && will("z-index")
            || node.is_some_and(|node| self.page.is_stacking(node, &style))
        {
            flags |= flag::WILL_STACK;
        }
        if (has_filter || will("filter") || will("backdrop-filter")) && !is_root {
            flags |= flag::HOLDS_FIXED;
        }
        if flags & (flag::FLOATS | flag::OUT | flag::ITEM) != 0
            || flags & flag::INLINE != 0 && !is_line_part
            || matches!(own.kind, Kind::Cell | Kind::Caption)
        {
            flags |= flag::CONTEXT;
        }
        if self.has_scopes
            && let Some(node) = node.filter(|node| !is_line_part && self.page.is_scope(*node))
        {
            flags |= flag::HOLDS_OUT | flag::HOLDS_FIXED | flag::CONTEXT | flag::WILL_STACK;
            if self.page.held_size(node).is_some() {
                flags |= flag::HELD | flag::SIZED_INLINE | flag::SIZED_BLOCK;
            }
        }
        if is_root {
            flags |= flag::ROOT | flag::CONTEXT;
        }
        if let Some(node) = node {
            let is_child_of_root =
                own.parent != BoxId::VIEW && self.tree[own.parent].is(flag::ROOT);
            if node.is_html(name::body) && is_child_of_root {
                flags |= flag::BODY;
            }
            if node.is_html(name::fieldset) {
                flags |= flag::FIELDSET | flag::CONTEXT;
            }
        }
        if is_plain(&style, flags) {
            flags |= flag::PLAIN;
        }
        self.tree.has_skipped |= flags & flag::SKIPS != 0;
        self.tree.has_clamps |= flags & flag::CLAMPS != 0;
        self.tree[id].flags = flags;
    }

    /// Adds a pseudo-element.
    fn pseudo(&mut self, parent: BoxId, node: NodeRef, key: PseudoKey) {
        let Some(style) = self.page.pseudo(node, key) else {
            return;
        };
        let content = style.get(Property::CONTENT);
        if matches!(content.word(), Some(Word::NONE | Word::NORMAL)) {
            return;
        }
        let display = read_display(style.get(Property::DISPLAY));
        if display.outer == Outer::Nothing {
            return;
        }
        self.count(node, &style, display.is_item);
        if display.outer == Outer::Contents {
            let inherited = self.plain_style(&style);
            let around = self.inherited.replace(inherited);
            self.generated(parent, node, &style, content);
            self.inherited = around;
            return;
        }
        let id = self.make(parent, &style, display, &Content::Children);
        self.tree[id].node = Some(node);
        self.tree[id].pseudo = Some(key);
        self.tree.by_pseudo.insert((node, key), id);
        self.set_flags(id, None);
        self.counters.enter();
        let around = self.inherited.take();
        if display.is_item {
            self.marker(id, node, &style, false);
        }
        self.generated(id, node, &style, content);
        self.inherited = around;
        self.counters.leave();
        self.settle(id);
    }

    /// Adds what `content` asks for.
    fn generated(&mut self, parent: BoxId, node: NodeRef, style: &Rc<Style>, content: &Value) {
        let items = content.items();
        let end = items.iter().position(|item| *item == Value::Mark('/'));
        let mut text = String::new();
        for item in &items[..end.unwrap_or(items.len())] {
            match item {
                Value::Text(own) => text.push_str(own),
                Value::Word(
                    word @ (Word::OPEN_QUOTE
                    | Word::CLOSE_QUOTE
                    | Word::NO_OPEN_QUOTE
                    | Word::NO_CLOSE_QUOTE),
                ) => self.quote(*word, style, node, &mut text),
                Value::Function(function)
                    if matches!(function.name, Word::COUNTER | Word::COUNTERS) =>
                {
                    self.counter_text(function, &mut text);
                }
                Value::Url(_) | Value::Function(_) => {
                    self.add_text(parent, &std::mem::take(&mut text));
                    self.add_picture(parent, style, item);
                }
                _ => {}
            }
        }
        self.add_text(parent, &text);
    }

    /// Adds a picture that has no element.
    fn add_picture(&mut self, parent: BoxId, style: &Rc<Style>, image: &Value) {
        let natural = match image {
            Value::Url(address) => self
                .page
                .picture(&address.full, style)
                .map(|picture| picture.natural),
            _ => Some(Natural::default()),
        };
        let Some(natural) = natural else { return };
        let mut own = Style::child_of(style);
        own.set(Property::CONTENT, image.clone());
        self.add(
            parent,
            Kind::Replaced(natural.times(own.zoom)),
            Rc::new(own),
            flag::INLINE | flag::ANONYMOUS,
        );
    }

    /// Writes a counter.
    fn counter_text(&mut self, function: &css::value::Function, out: &mut String) {
        let mut items = function
            .items
            .iter()
            .filter(|item| **item != Value::Mark(','));
        let name = match items.next() {
            Some(Value::Name(name)) => *name,
            Some(Value::Word(word)) => Atom::new(word.name()),
            _ => return,
        };
        let separator = if function.name == Word::COUNTERS {
            match items.next() {
                Some(Value::Text(text)) => Some(text.to_string()),
                _ => return,
            }
        } else {
            None
        };
        let usual = Value::Name(Atom::new("decimal"));
        let style = items.next().unwrap_or(&usual);
        let numbers = match separator {
            Some(_) => self.counters.numbers(name),
            None => vec![self.counters.number(name)],
        };
        let texts: Vec<String> = numbers
            .into_iter()
            .map(|number| self.styles.write_as(style, number))
            .collect();
        out.push_str(&texts.join(separator.as_deref().unwrap_or("")));
    }

    /// Opens or closes a quote.
    fn quote(&mut self, word: Word, style: &Style, node: NodeRef, out: &mut String) {
        let is_open = matches!(word, Word::OPEN_QUOTE | Word::NO_OPEN_QUOTE);
        if !is_open {
            if self.quotes == 0 {
                return;
            }
            self.quotes -= 1;
        }
        let level = self.quotes;
        if is_open {
            self.quotes += 1;
        }
        if matches!(word, Word::NO_OPEN_QUOTE | Word::NO_CLOSE_QUOTE) {
            return;
        }
        let value = style.get(Property::QUOTES);
        let list: Vec<&str> = value
            .items()
            .iter()
            .filter_map(|item| match item {
                Value::Text(text) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        let side = usize::from(!is_open);
        if !list.is_empty() {
            let pair = level.min(list.len() / 2 - 1);
            out.push_str(list[pair * 2 + side]);
        } else if !value.is(Word::NONE) {
            let parent = node.parent().unwrap_or(node);
            let marks = quotes_of(&css::language(parent));
            out.push_str(marks[level.min(1) * 2 + side]);
        }
    }

    /// Adds the marker of a list item. `is_element` tells that the item is the
    /// element itself, which `::marker` styles; a pseudo-element that is a list
    /// item has a marker no rule styles and no script finds.
    fn marker(&mut self, item: BoxId, node: NodeRef, style: &Rc<Style>, is_element: bool) {
        let own = is_element
            .then(|| self.page.pseudo(node, PseudoKey::Marker))
            .flatten();
        let marker_style = own.unwrap_or_else(|| {
            let mut own = Style::child_of(style);
            own.set(Property::UNICODE_BIDI, Word::ISOLATE.into());
            own.set(Property::TEXT_TRANSFORM, Word::NONE.into());
            own.set(Property::FONT_VARIANT_NUMERIC, Word::TABULAR_NUMS.into());
            Rc::new(own)
        });
        let content = marker_style.get(Property::CONTENT).clone();
        if content.is(Word::NONE)
            || read_display(marker_style.get(Property::DISPLAY)).outer == Outer::Nothing
        {
            return;
        }
        let kind = style.get(Property::LIST_STYLE_TYPE).clone();
        let image = style.get(Property::LIST_STYLE_IMAGE).clone();
        let has_image = match &image {
            Value::Url(address) => self
                .page
                .picture(&address.full, style)
                .is_some_and(|picture| picture.vector.is_none()),
            Value::Word(_) => false,
            _ => true,
        };
        if content.is(Word::NORMAL) && kind.is(Word::NONE) && !has_image {
            return;
        }
        let is_inside = style.word(Property::LIST_STYLE_POSITION) == Word::INSIDE
            || !matches!(self.tree[item].kind, Kind::Block);
        let (kind_of_box, flags) = if is_inside {
            (Kind::Inline, flag::INLINE)
        } else {
            (Kind::Block, flag::OUTSIDE | flag::CONTEXT)
        };
        let mut marker_style = (*marker_style).clone();
        if !is_inside {
            marker_style.set(Property::TEXT_INDENT, Value::Size(0.0, css::Unit::Px));
        }
        let white = matches!(
            marker_style.word(Property::WHITE_SPACE_COLLAPSE),
            Word::COLLAPSE
        );
        if white {
            marker_style.set(Property::WHITE_SPACE_COLLAPSE, Word::PRESERVE.into());
            marker_style.set(Property::TEXT_WRAP_MODE, Word::NOWRAP.into());
        }
        let symbol = match &kind {
            Value::Word(word) => word.name(),
            Value::Name(name) => name.as_str(),
            _ => "",
        };
        let is_symbol = content.is(Word::NORMAL)
            && !has_image
            && matches!(symbol, "disc" | "circle" | "square");
        if is_symbol {
            marker_style.set(Property::LETTER_SPACING, Word::NORMAL.into());
            marker_style.set(Property::WORD_SPACING, Word::NORMAL.into());
        }
        let marker_style = Rc::new(marker_style);
        let id = self.add(
            item,
            kind_of_box,
            marker_style.clone(),
            flags | flag::MARKER,
        );
        if is_element {
            self.tree[id].node = Some(node);
            self.tree[id].pseudo = Some(PseudoKey::Marker);
            self.tree.by_pseudo.insert((node, PseudoKey::Marker), id);
        }
        if !content.is(Word::NORMAL) {
            self.generated(id, node, &marker_style, &content);
        } else if has_image {
            self.add_picture(id, &marker_style, &image);
        } else {
            let number = self.counters.item();
            let text = self.styles.marker(&kind, number);
            self.add_text(id, &text);
        }
        if !is_inside {
            self.settle(id);
            self.tree[item].children.pop();
            self.tree[item].marker = Some(id);
        }
    }

    /// Adds what is in an element.
    fn contents(&mut self, id: BoxId, node: NodeRef, style: &Rc<Style>) {
        self.pseudo(id, node, PseudoKey::Before);
        let children = self.page.children(node);
        if node.is_html(name::details) && node.shadow().is_none() {
            let summary = children
                .iter()
                .find(|child| child.is_html(name::summary))
                .copied();
            if let Some(summary) = summary {
                self.element(id, summary);
            } else {
                let plain = self.plain_style(style);
                let own = self.add(id, Kind::Block, plain, flag::ANONYMOUS);
                self.add_text(own, "▸ Details");
                self.settle(own);
            }
            let element = node.as_element().expect("it is an element");
            if element.has_attribute(name::open) {
                let own = self.page.pseudo(node, PseudoKey::DetailsContent);
                let own = own.unwrap_or_else(|| self.plain_style(style));
                let inner = self.add(id, Kind::Block, own, 0);
                self.tree[inner].node = Some(node);
                self.tree[inner].pseudo = Some(PseudoKey::DetailsContent);
                self.set_flags(inner, None);
                self.counters.enter();
                for child in children {
                    if Some(child) != summary {
                        self.node(inner, child);
                    }
                }
                self.counters.leave();
                self.settle(inner);
            }
        } else {
            for child in children {
                self.node(id, child);
            }
        }
        self.pseudo(id, node, PseudoKey::After);
    }

    /// Adds what a control shows.
    fn control(&mut self, id: BoxId, node: NodeRef, style: &Rc<Style>, control: &Control) {
        match control {
            Control::Button => self.contents(id, node, style),
            Control::Field(text, is_hint, _) | Control::Area(text, is_hint, ..) => {
                let hint = is_hint
                    .then(|| self.page.pseudo(node, PseudoKey::Placeholder))
                    .flatten();
                let mut own = match &hint {
                    Some(hint) => (**hint).clone(),
                    None => (*self.plain_style(style)).clone(),
                };
                if matches!(control, Control::Field(..)) {
                    own.set(Property::WHITE_SPACE_COLLAPSE, Word::PRESERVE.into());
                    own.set(Property::TEXT_WRAP_MODE, Word::NOWRAP.into());
                }
                own.set(Property::DISPLAY, Word::BLOCK.into());
                let inner = self.add(id, Kind::Block, Rc::new(own), flag::ANONYMOUS);
                if hint.is_some() {
                    self.tree[inner].node = Some(node);
                    self.tree[inner].pseudo = Some(PseudoKey::Placeholder);
                }
                self.add_text(inner, text);
                self.settle(inner);
                self.tree[inner].flags |= flag::LINES;
            }
            Control::Label(text) | Control::Menu(text, _) => {
                let mut plain = self.plain_style(style);
                let is_drawn = !matches!(
                    style.word(Property::APPEARANCE),
                    Word::NONE | Word::BASE_SELECT
                );
                if matches!(control, Control::Menu(..)) && is_drawn {
                    let inside = Rc::make_mut(&mut plain);
                    inside.set(Property::PADDING_TOP, Value::px(1.0));
                    inside.set(Property::PADDING_BOTTOM, Value::px(1.0));
                }
                let inner = self.add(id, Kind::Block, plain, flag::ANONYMOUS);
                self.add_text(inner, text);
                self.settle(inner);
                self.tree[inner].flags |= flag::LINES;
            }
            Control::File(label, name) => {
                let button = self.page.pseudo(node, PseudoKey::FileSelectorButton);
                let button = button.unwrap_or_else(|| self.plain_style(style));
                let own = self.add(id, Kind::Block, button, flag::INLINE | flag::CONTEXT);
                self.tree[own].node = Some(node);
                self.tree[own].pseudo = Some(PseudoKey::FileSelectorButton);
                self.add_text(own, label);
                self.settle(own);
                self.add_text(id, &format!(" {name}"));
            }
            Control::List(_) => {
                for child in self.page.children(node) {
                    if child.kind() == NodeKind::Element {
                        self.option(id, child);
                    }
                }
            }
            _ => {}
        }
    }

    /// Adds an option of a list, or a group of them.
    fn option(&mut self, parent: BoxId, node: NodeRef) {
        let is_group = node.is_html(name::optgroup);
        if !is_group && !node.is_html(name::option) {
            return;
        }
        let style = self.page.style(node);
        if style.word(Property::DISPLAY) == Word::NONE {
            return;
        }
        let id = self.add(parent, Kind::Block, style, 0);
        self.tree[id].node = Some(node);
        self.tree.by_node.insert(node, id);
        self.set_flags(id, Some(node));
        let label = node.as_element().and_then(|element| {
            element
                .attribute(Atom::new("label"))
                .map(|own| own.to_string())
        });
        if is_group {
            let plain = self.plain_style(&self.tree[id].style.clone());
            let inner = self.add(id, Kind::Block, plain, flag::ANONYMOUS);
            self.add_text(inner, &label.unwrap_or_default());
            self.settle(inner);
            for child in node.children() {
                self.option(id, child);
            }
        } else {
            let text = label.filter(|label| !label.is_empty());
            let text = text.unwrap_or_else(|| node.text_content());
            let words: Vec<&str> = text.split_ascii_whitespace().collect();
            self.add_text(id, &words.join(" "));
        }
        self.settle(id);
    }

    /// Returns the style of the box of a first letter. One with
    /// `initial-letter` floats, as large as its capitals have to be to span
    /// that many lines of the block, with its base line on that of the line it
    /// sinks to. A letter that sinks fewer lines than it spans makes room
    /// above the lines of the block.
    fn initial_letter(&mut self, block: BoxId, style: &Rc<Style>) -> Rc<Style> {
        let items = style.get(Property::INITIAL_LETTER).items();
        let around = self.tree[block].style.clone();
        let Some(size) = items.first().and_then(Value::number) else {
            return style.clone();
        };
        let sink = match items.get(1) {
            Some(value) if value.is(Word::RAISE) => 1.0,
            Some(value) => value.number().unwrap_or(size.floor()),
            None => size.floor(),
        }
        .max(1.0);
        let book = self.page.book();
        let body = book.set(&around).first();
        let height = around
            .line_height()
            .unwrap_or_else(|| book.set(&around).sizes().line);
        let (ascent, descent) = (f64::from(body.ascent), f64::from(body.descent));
        let base = ((height - ascent - descent) / 2.0).floor() + ascent;
        let cap = f64::from(body.metrics.cap_height * body.scale());
        let letter = book.set(style).first();
        let share = f64::from(letter.metrics.cap_height / letter.font.face.units);
        if share <= 0.0 {
            return style.clone();
        }
        let font_size = ((size - 1.0) * height + cap) / share;
        let mut own = (**style).clone();
        own.set(Property::FONT_SIZE, Value::Size(font_size, Unit::Px));
        own.set(Property::LINE_HEIGHT, Word::NORMAL.into());
        let own = Rc::new(own);
        let large = f64::from(book.set(&own).first().ascent);
        let mut own = (*own).clone();
        let float = match around.word(Property::DIRECTION) {
            Word::RTL => Word::RIGHT,
            _ => Word::LEFT,
        };
        own.set(Property::FLOAT, float.into());
        let is_trimmed = matches!(
            around.word(Property::TEXT_BOX_TRIM),
            Word::TRIM_START | Word::TRIM_BOTH
        );
        let above = (size - sink).max(0.0) * height;
        let mode = around.word(Property::WRITING_MODE);
        let (margin, padding) = match mode {
            Word::VERTICAL_RL | Word::SIDEWAYS_RL => {
                (Property::MARGIN_RIGHT, Property::PADDING_RIGHT)
            }
            Word::VERTICAL_LR | Word::SIDEWAYS_LR => {
                (Property::MARGIN_LEFT, Property::PADDING_LEFT)
            }
            _ => (Property::MARGIN_TOP, Property::PADDING_TOP),
        };
        let px = |style: &Style, property: Property| match style.get(property) {
            Value::Size(number, Unit::Px) => *number,
            _ => 0.0,
        };
        let start = match mode {
            Word::VERTICAL_RL | Word::VERTICAL_LR => {
                (sink.min(size) - size / 2.0) * height - font_size / 2.0
            }
            _ => base + (sink.min(size) - 1.0) * height - large,
        };
        let start = start + px(style, margin);
        own.set(margin, Value::Size(start, Unit::Px));
        if sink > size {
            let after = match mode {
                Word::VERTICAL_RL | Word::SIDEWAYS_RL => Property::MARGIN_LEFT,
                Word::VERTICAL_LR | Word::SIDEWAYS_LR => Property::MARGIN_RIGHT,
                _ => Property::MARGIN_BOTTOM,
            };
            let rest = sink * height - start - font_size + px(style, after);
            own.set(after, Value::Size(rest, Unit::Px));
        }
        if above > 0.0 && !is_trimmed {
            let mut room = (*around).clone();
            let added = px(&around, padding) + above;
            room.set(padding, Value::Size(added, Unit::Px));
            self.tree[block].style = Rc::new(room);
        }
        Rc::new(own)
    }

    /// Splits off the first letter of a block.
    fn first_letter(&mut self, block: BoxId, node: NodeRef, style: &Rc<Style>) {
        let Some(text) = self.first_text(block) else {
            return;
        };
        let Kind::Text(source) = self.tree[text].kind.clone() else {
            return;
        };
        let is_dutch = css::language(node)
            .split('-')
            .next()
            .is_some_and(|first| first.eq_ignore_ascii_case("nl"));
        let (start, end, length) = source.read(|text, _| {
            let start = text.len() - text.trim_start_matches([' ', '\t', '\n', '\r']).len();
            (
                start,
                start + first_letter_length(&text[start..], is_dutch),
                text.len(),
            )
        });
        if start >= length {
            return;
        }
        let part = |from: usize, to: usize| match &source {
            Source::Node(node) => Source::Part(*node, from, to),
            Source::Own(text) => Source::Own(text[from..to].into()),
            Source::Part(node, first, _) => Source::Part(*node, first + from, first + to),
        };
        let parent = self.tree[text].parent;
        let place = self.tree[parent]
            .children
            .iter()
            .position(|child| *child == text)
            .expect("it is a child");
        let style = &self.initial_letter(block, style);
        let floats = has(style, Property::FLOAT, Word::NONE);
        let own_flags = if floats {
            flag::FLOATS | flag::CONTEXT
        } else {
            flag::INLINE
        };
        let kind = if floats { Kind::Block } else { Kind::Inline };
        let letter = self.add(parent, kind, style.clone(), own_flags);
        self.tree[letter].node = Some(node);
        self.tree[letter].pseudo = Some(PseudoKey::FirstLetter);
        self.tree
            .by_pseudo
            .insert((node, PseudoKey::FirstLetter), letter);
        if floats {
            self.tree[letter].flags |= flag::LINES;
        }
        self.tree[parent].children.pop();
        let inner = self.add(
            letter,
            Kind::Text(part(start, end)),
            style.clone(),
            flag::INLINE,
        );
        self.tree[inner].node = self.tree[text].node;
        self.tree[parent].children.insert(place, letter);
        if end < length {
            self.tree[text].kind = Kind::Text(part(end, length));
        } else {
            self.tree[parent].children.remove(place + 1);
        }
    }

    /// Returns the first text of a block that shows something.
    fn first_text(&self, id: BoxId) -> Option<BoxId> {
        for child in &self.tree[id].children {
            let own = &self.tree[*child];
            match &own.kind {
                Kind::Text(source) => {
                    if !source.read(|text, _| is_blank(text)) {
                        return Some(*child);
                    }
                }
                Kind::Inline if own.is(flag::MARKER) => {}
                Kind::Inline => {
                    if let Some(found) = self.first_text(*child) {
                        return Some(found);
                    }
                }
                Kind::Block if own.is_in_flow() && !own.is_inline_level() => {
                    return self.first_text(*child);
                }
                _ if !own.is_in_flow() => {}
                _ => return None,
            }
        }
        None
    }

    /// Brings the children of a box into the shape its kind needs.
    fn settle(&mut self, id: BoxId) {
        match self.tree[id].kind {
            Kind::Flex | Kind::Grid => self.settle_items(id),
            Kind::Table => self.settle_table(id),
            Kind::Rows(_) => self.settle_rows(id),
            Kind::Row => self.settle_row(id),
            Kind::ColumnGroup => {
                let children = std::mem::take(&mut self.tree[id].children);
                let is_column = |child: &BoxId| matches!(self.tree[*child].kind, Kind::Column);
                let columns = children.into_iter().filter(is_column).collect();
                self.tree[id].children = columns;
            }
            Kind::Column => self.tree[id].children.clear(),
            Kind::Inline | Kind::RubyText => self.wrap_table_parts(id, true),
            Kind::Ruby => {
                self.wrap_table_parts(id, true);
                self.settle_ruby(id);
            }
            Kind::Block | Kind::Cell | Kind::Caption => {
                self.wrap_table_parts(id, self.tree[id].is(flag::RUN_IN));
                if read_display(self.tree[id].style.get(Property::DISPLAY)).inner == Word::RUBY {
                    self.settle_ruby(id);
                }
                self.settle_block(id);
            }
            _ => {}
        }
    }

    /// Reports whether a box is a text without anything to show between
    /// blocks.
    fn is_gap(&self, id: BoxId) -> bool {
        let own = &self.tree[id];
        let Kind::Text(source) = &own.kind else {
            return false;
        };
        let keeps = !matches!(
            own.style.word(Property::WHITE_SPACE_COLLAPSE),
            Word::COLLAPSE | Word::PRESERVE_BREAKS
        );
        let keeps_breaks = own.style.word(Property::WHITE_SPACE_COLLAPSE) == Word::PRESERVE_BREAKS;
        source.read(|text, _| is_blank(text) && !keeps && !(keeps_breaks && text.contains('\n')))
    }

    /// Puts boxes into a new one that takes their place. `range` tells where
    /// they are among the children.
    fn wrap(
        &mut self,
        parent: BoxId,
        range: std::ops::Range<usize>,
        kind: Kind,
        display: Word,
        flags: u32,
    ) -> BoxId {
        let around = self.tree[parent].style.clone();
        let mut style = self.plain_style(&around);
        if display != Word::BLOCK {
            let mut own = (*style).clone();
            own.set(Property::DISPLAY, display.into());
            style = Rc::new(own);
        }
        let id = self.add(parent, kind, style, flags | flag::ANONYMOUS);
        self.tree[parent].children.pop();
        let at = range.start;
        let moved: Vec<BoxId> = self.tree[parent].children.splice(range, [id]).collect();
        debug_assert_eq!(self.tree[parent].children[at], id);
        for child in &moved {
            self.tree[*child].parent = id;
        }
        self.tree[id].children = moved;
        id
    }

    /// Puts each run of letters in a ruby and the note that follows it into a
    /// box of their own between letters, the note above or below them. What
    /// floats among them floats before that box instead.
    fn settle_ruby(&mut self, id: BoxId) {
        let mut start = 0;
        let mut at = 0;
        while at < self.tree[id].children.len() {
            let note = self.tree[id].children[at];
            if matches!(self.tree[note].kind, Kind::RubyText) {
                let mut floats = Vec::new();
                for child in self.tree[id].children[start..=at].to_vec() {
                    self.take_floats(child, &mut floats);
                }
                for float in &floats {
                    self.tree[*float].parent = id;
                }
                let count = floats.len();
                self.tree[id].children.splice(start..start, floats);
                start += count;
                at += count;
                self.ruby_column(id, start..at + 1);
                at = start;
                start += 1;
            }
            at += 1;
        }
    }

    /// Removes the boxes that float from a box and the inline boxes in it, and
    /// adds them to a list.
    fn take_floats(&mut self, id: BoxId, floats: &mut Vec<BoxId>) {
        for child in self.tree[id].children.clone() {
            if self.tree[child].is(flag::FLOATS) {
                self.tree[id].children.retain(|other| *other != child);
                floats.push(child);
            } else if matches!(self.tree[child].kind, Kind::Inline) {
                self.take_floats(child, floats);
            }
        }
    }
    /// ruby. The letters have lines of the usual height, so that the note sits
    /// on them.
    fn ruby_column(&mut self, ruby: BoxId, range: std::ops::Range<usize>) {
        let letters = range.len() - 1;
        let flags = flag::INLINE | flag::CONTEXT | flag::RUBY_COLUMN;
        let column = self.wrap(ruby, range, Kind::Block, Word::INLINE_BLOCK, flags);
        let mut style = (*self.tree[column].style).clone();
        let side = if style.word(Property::RUBY_ALIGN) == Word::START {
            Word::START
        } else {
            Word::CENTER
        };
        style.set(Property::TEXT_ALIGN, side.into());
        style.set(Property::TEXT_INDENT, css::Value::Size(0.0, css::Unit::Px));
        self.tree[column].style = Rc::new(style);
        let note = self.tree[column].children[letters];
        let mut style = (*self.tree[note].style).clone();
        style.set(Property::DISPLAY, Word::BLOCK.into());
        style.set(Property::TEXT_ALIGN, side.into());
        style.set(Property::CONTAIN, Word::NONE.into());
        self.tree[note].style = Rc::new(style);
        self.tree[note].kind = Kind::Block;
        self.tree[note].flags &= !flag::INLINE;
        self.tree[note].flags |= flag::CONTEXT;
        self.hug_letters(note, false);
        self.settle(note);
        let around = self.tree[column].style.clone();
        let is_under = around
            .get(Property::RUBY_POSITION)
            .items()
            .iter()
            .any(|item| item.is(Word::UNDER));
        let note_first = is_under == (around.word(Property::WRITING_MODE) == Word::VERTICAL_LR);
        if letters > 0 {
            let base = self.wrap(column, 0..letters, Kind::Block, Word::BLOCK, 0);
            self.hug_letters(base, true);
            self.settle(base);
            if note_first {
                self.tree[column].children.swap(0, 1);
            }
        }
        self.settle(column);
    }

    /// Makes the lines of a box in a ruby and of what is in it as high as their
    /// letters. A height a note was given itself is kept unless `always`.
    fn hug_letters(&mut self, id: BoxId, always: bool) {
        let own = &self.tree[id].style;
        if always || own.word(Property::LINE_HEIGHT) == Word::NORMAL {
            let mut style = (**own).clone();
            style.set(Property::LINE_HEIGHT, Word::RUBY_TEXT.into());
            self.tree[id].style = Rc::new(style);
        }
        for child in self.tree[id].children.clone() {
            if matches!(
                self.tree[child].kind,
                Kind::Text(_) | Kind::Inline | Kind::Ruby
            ) {
                self.hug_letters(child, always);
            }
        }
    }

    /// Moves each sequence of run-in boxes among the children of a box to the
    /// start of the block that follows it. One that holds a block stays a
    /// block, as do those that no block follows.
    fn run_in(&mut self, id: BoxId) {
        let mut at = 0;
        while at < self.tree[id].children.len() {
            let Some((runs, target)) = self.run_in_sequence(id, at) else {
                at += 1;
                continue;
            };
            self.tree[id].children.retain(|child| !runs.contains(child));
            for run in &runs {
                let own = &mut self.tree[*run];
                own.kind = Kind::Inline;
                own.parent = target;
                own.flags |= flag::INLINE;
                own.flags &= !(flag::LINES | flag::RUN_IN);
                let mut style = (*own.style).clone();
                style.set(Property::DISPLAY, Word::INLINE.into());
                own.style = Rc::new(style);
            }
            self.put_first(target, runs);
        }
    }

    /// Returns the run-in boxes from a child of a box on and the block they run
    /// into, if there is one. Boxes out of flow and gaps may be between them.
    fn run_in_sequence(&self, id: BoxId, start: usize) -> Option<(Vec<BoxId>, BoxId)> {
        let mut runs = Vec::new();
        for &child in self.tree[id].children.get(start..)? {
            let own = &self.tree[child];
            if own.is(flag::RUN_IN) && !self.holds_block(child) {
                runs.push(child);
            } else if runs.is_empty() {
                return None;
            } else if own.is_in_flow() && !self.is_gap(child) {
                let is_open = matches!(own.kind, Kind::Block)
                    && !own.is(flag::INLINE)
                    && !own.is(flag::CONTEXT)
                    && !own.is(flag::RUN_IN);
                return is_open.then_some((runs, child));
            }
        }
        None
    }

    /// Reports whether a block is among the children of a box or of the inline
    /// boxes in it.
    fn holds_block(&self, id: BoxId) -> bool {
        self.tree[id].children.iter().any(|child| {
            let own = &self.tree[*child];
            let is_block = own.is_in_flow() && !own.is_inline_level();
            is_block && !matches!(own.kind, Kind::Text(_))
                || matches!(own.kind, Kind::Inline) && self.holds_block(*child)
        })
    }

    /// Puts inline boxes before everything else a block holds, into a block of
    /// lines of their own if it holds blocks.
    fn put_first(&mut self, id: BoxId, boxes: Vec<BoxId>) {
        let count = boxes.len();
        let has_blocks = !self.tree[id].is(flag::LINES) && !self.tree[id].children.is_empty();
        self.tree[id].children.splice(0..0, boxes);
        if has_blocks {
            self.wrap(id, 0..count, Kind::Block, Word::BLOCK, flag::LINES);
        } else {
            self.tree[id].flags |= flag::LINES;
        }
    }

    /// Decides whether a block has lines or blocks, and puts lines between
    /// blocks into blocks of their own.
    fn settle_block(&mut self, id: BoxId) {
        if self.tree[id].is(flag::FIELDSET) {
            self.settle_fieldset(id);
        }
        if self.tree[id]
            .children
            .iter()
            .any(|child| self.tree[*child].is(flag::RUN_IN))
        {
            self.run_in(id);
        }
        let children = &self.tree[id].children;
        let is_block = |child: &BoxId| {
            let own = &self.tree[*child];
            own.is_in_flow() && !own.is_inline_level()
        };
        let has_blocks = children.iter().any(is_block);
        let has_lines = children
            .iter()
            .any(|child| self.tree[*child].is_inline_level() && !self.is_gap(*child));
        if !has_blocks {
            if has_lines {
                self.tree[id].flags |= flag::LINES;
            } else {
                let mut children = std::mem::take(&mut self.tree[id].children);
                children.retain(|child| !self.is_gap(*child));
                self.tree[id].children = children;
            }
            return;
        }
        let mut at = 0;
        while at < self.tree[id].children.len() {
            let start = at;
            let mut end = at;
            let mut shows = false;
            while at < self.tree[id].children.len() {
                let child = self.tree[id].children[at];
                let own = &self.tree[child];
                if own.is_inline_level() {
                    if !self.is_gap(child) {
                        shows = true;
                    }
                    end = at + 1;
                } else if own.is_in_flow() || !shows {
                    break;
                }
                at += 1;
            }
            if end == start {
                at = start + 1;
                continue;
            }
            if shows {
                let made = self.wrap(id, start..end, Kind::Block, Word::BLOCK, flag::LINES);
                debug_assert!(self.tree[made].is(flag::LINES));
                at = start + 1;
            } else {
                self.tree[id].children.drain(start..end);
                at = start;
            }
        }
    }

    /// Finds the legend of a group and puts everything else into a box.
    fn settle_fieldset(&mut self, id: BoxId) {
        let is_open = !self.tree[id].is(flag::SKIPS);
        let legend = self.tree[id].children.iter().position(|child| {
            let own = &self.tree[*child];
            let is_legend = own.node.is_some_and(|node| node.is_html(name::legend));
            is_open && own.is_in_flow() && is_legend
        });
        if let Some(at) = legend {
            let child = self.tree[id].children.remove(at);
            self.tree[child].flags |= flag::LEGEND | flag::CONTEXT;
            self.tree[child].flags &= !flag::INLINE;
            self.tree[id].marker = Some(child);
        }
    }

    /// Makes every child of a flexible box or grid a block.
    fn settle_items(&mut self, id: BoxId) {
        let mut at = 0;
        while at < self.tree[id].children.len() {
            let child = self.tree[id].children[at];
            let is_text = |tree: &Tree, child: BoxId| {
                let own = &tree[child];
                matches!(own.kind, Kind::Text(_) | Kind::Break | Kind::WordBreak)
                    || own.is(flag::ANONYMOUS) && own.is_inline_level()
            };
            if !is_text(&self.tree, child) {
                at += 1;
                continue;
            }
            let mut end = at + 1;
            while end < self.tree[id].children.len()
                && is_text(&self.tree, self.tree[id].children[end])
            {
                end += 1;
            }
            let is_gap = (at..end).all(|at| {
                let child = self.tree[id].children[at];
                let Kind::Text(source) = &self.tree[child].kind else {
                    return false;
                };
                source.read(|text, _| is_blank(text))
            });
            if is_gap {
                self.tree[id].children.drain(at..end);
                continue;
            }
            self.wrap(
                id,
                at..end,
                Kind::Block,
                Word::BLOCK,
                flag::LINES | flag::ITEM | flag::CONTEXT,
            );
            at += 1;
        }
    }

    /// Reports whether a box is a part of a table that needs a table around.
    fn is_table_part(&self, id: BoxId) -> bool {
        matches!(
            self.tree[id].kind,
            Kind::Rows(_)
                | Kind::Row
                | Kind::Cell
                | Kind::Caption
                | Kind::Column
                | Kind::ColumnGroup
        ) && self.tree[id].is_in_flow()
    }

    /// Puts parts of tables that are in no table into one.
    fn wrap_table_parts(&mut self, id: BoxId, is_inline: bool) {
        let mut at = 0;
        while at < self.tree[id].children.len() {
            if !self.is_table_part(self.tree[id].children[at]) {
                at += 1;
                continue;
            }
            let end = self.run_end(id, at, Self::is_table_part);
            let (display, flags) = if is_inline {
                (Word::INLINE_TABLE, flag::INLINE | flag::CONTEXT)
            } else {
                (Word::TABLE, flag::CONTEXT)
            };
            let table = self.wrap(id, at..end, Kind::Table, display, flags);
            self.settle_table(table);
            at += 1;
        }
    }

    /// Returns where a run of children ends that all are of a kind, with gaps
    /// between them.
    fn run_end(&self, id: BoxId, start: usize, is: fn(&Self, BoxId) -> bool) -> usize {
        let children = &self.tree[id].children;
        let mut end = start + 1;
        let mut at = end;
        while at < children.len() {
            if is(self, children[at]) {
                end = at + 1;
            } else if !self.is_gap(children[at]) {
                break;
            }
            at += 1;
        }
        end
    }

    /// Removes texts of nothing but white space from a part of a table. Where
    /// white space is kept, it stays if something that is no part of a table
    /// is beside it.
    fn drop_gaps(&mut self, id: BoxId) {
        let mut children = std::mem::take(&mut self.tree[id].children);
        let count = children.len();
        let gaps: Vec<bool> = children
            .iter()
            .map(|child| match &self.tree[*child].kind {
                Kind::Text(source) => source.read(|text, _| is_blank(text)),
                _ => false,
            })
            .collect();
        let is_part = |at: usize| {
            let own = &self.tree[children[at]];
            !own.is_in_flow() || self.is_table_part(children[at])
        };
        let keep: Vec<bool> = (0..count)
            .map(|at| {
                if !gaps[at] {
                    return true;
                }
                let before = (0..at).rev().find(|at| !gaps[*at]);
                let after = (at + 1..count).find(|at| !gaps[*at]);
                let is_other = |at: Option<usize>| at.is_some_and(|at| !is_part(at));
                if self.is_gap(children[at]) {
                    is_other(before) && is_other(after)
                } else {
                    is_other(before) || is_other(after)
                }
            })
            .collect();
        let mut at = 0;
        children.retain(|_| {
            at += 1;
            keep[at - 1]
        });
        self.tree[id].children = children;
    }

    /// Puts runs of children that do not belong into a table into boxes that
    /// do.
    fn wrap_others(
        &mut self,
        id: BoxId,
        fits: fn(&Self, BoxId) -> bool,
        kind: Kind,
        display: Word,
        settle: fn(&mut Self, BoxId),
    ) {
        self.drop_gaps(id);
        let mut at = 0;
        while at < self.tree[id].children.len() {
            let child = self.tree[id].children[at];
            if fits(self, child) || self.tree[child].is(flag::OUT) {
                at += 1;
                continue;
            }
            let mut end = at + 1;
            while end < self.tree[id].children.len() && !fits(self, self.tree[id].children[end]) {
                end += 1;
            }
            let flags = if matches!(kind, Kind::Cell) {
                flag::CONTEXT
            } else {
                0
            };
            let made = self.wrap(id, at..end, kind.clone(), display, flags);
            settle(self, made);
            at += 1;
        }
    }

    /// Brings the children of a table into rows.
    fn settle_table(&mut self, id: BoxId) {
        self.wrap_others(
            id,
            |own, child| !matches!(own.tree[child].kind, Kind::Cell) && own.is_table_part(child),
            Kind::Row,
            Word::TABLE_ROW,
            Self::settle_row,
        );
        let mut at = 0;
        while at < self.tree[id].children.len() {
            let is_row = |own: &Self, child: BoxId| matches!(own.tree[child].kind, Kind::Row);
            if !is_row(self, self.tree[id].children[at]) {
                at += 1;
                continue;
            }
            let end = self.run_end(id, at, is_row);
            self.wrap(
                id,
                at..end,
                Kind::Rows(Section::Body),
                Word::TABLE_ROW_GROUP,
                0,
            );
            at += 1;
        }
    }

    /// Brings the children of a group of rows into rows.
    fn settle_rows(&mut self, id: BoxId) {
        self.wrap_others(
            id,
            |own, child| matches!(own.tree[child].kind, Kind::Row),
            Kind::Row,
            Word::TABLE_ROW,
            Self::settle_row,
        );
    }

    /// Brings the children of a row into cells.
    fn settle_row(&mut self, id: BoxId) {
        self.wrap_others(
            id,
            |own, child| matches!(own.tree[child].kind, Kind::Cell),
            Kind::Cell,
            Word::TABLE_CELL,
            Self::settle,
        );
    }
}

/// Returns the number an attribute of an element starts with, if it does.
fn number_of(node: NodeRef, local: Atom) -> Option<i64> {
    let element = node.as_element()?;
    let value = element.attribute(local)?;
    let text = value.trim_start();
    let end = text
        .char_indices()
        .find(|(at, c)| !c.is_ascii_digit() && !(*at == 0 && matches!(c, '-' | '+')))
        .map_or(text.len(), |(at, _)| at);
    text[..end].parse().ok()
}

/// Returns the number a list item sets its counter to with an attribute.
fn item_value(node: NodeRef) -> Option<i64> {
    let number = || number_of(node, name::value);
    node.is_html(name::li).then(number).flatten()
}

/// Returns the quotes of a language: the outer and the inner pair.
fn quotes_of(language: &str) -> [&'static str; 4] {
    let language = language.to_ascii_lowercase();
    let mut parts = language.split('-');
    let first = parts.next().unwrap_or("");
    let region = parts.next().unwrap_or("");
    match (first, region) {
        ("de", "ch") | ("it", "ch") | ("fr", "ch") => ["«", "»", "‹", "›"],
        ("de" | "cs" | "sk" | "sl" | "bg" | "is" | "sq" | "lt" | "et" | "lb" | "ka", _) => {
            ["„", "“", "‚", "‘"]
        }
        ("fr", "ca") => ["«", "»", "”", "“"],
        ("fr", _) => ["«", "»", "«", "»"],
        ("es" | "it" | "pt" | "ca" | "gl" | "eu" | "el" | "ast", region) if region != "br" => {
            ["«", "»", "“", "”"]
        }
        ("no" | "nb" | "nn" | "da", _) if first != "da" => ["«", "»", "‘", "’"],
        ("ru" | "be", _) => ["«", "»", "„", "“"],
        ("uk", _) => ["«", "»", "„", "“"],
        ("pl" | "hu" | "ro" | "hr", _) => ["„", "”", "«", "»"],
        ("nl", _) => ["‘", "’", "‘", "’"],
        ("sv" | "fi", _) => ["”", "”", "’", "’"],
        ("he", _) => ["”", "”", "’", "’"],
        ("ja", _) | ("zh", "tw" | "hant" | "hk") => ["「", "」", "『", "』"],
        ("fa", _) => ["«", "»", "‹", "›"],
        ("ar", _) => ["”", "“", "’", "‘"],
        ("tr", _) => ["“", "”", "‘", "’"],
        ("af", _) => ["“", "”", "‘", "’"],
        _ => ["“", "”", "‘", "’"],
    }
}

/// Reports whether an element is one of HTML.
pub fn is_html(node: NodeRef) -> bool {
    node.as_element()
        .is_some_and(|element| element.namespace == Namespace::Html)
}
