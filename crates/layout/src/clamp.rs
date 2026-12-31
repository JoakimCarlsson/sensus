//! `line-clamp`: a box that ends after some of its content.
//!
//! What such a box shows ends between two lines or blocks that follow each
//! other. Where that is, is found by laying its content out up to there. Then
//! all is laid out again, with the ellipsis in the last line that is shown and
//! with what follows hidden.

use crate::block::Strip;
use crate::block::{Flow, Strut};
use crate::engine::{Engine, Frame, Pages, Space};
use crate::geometry::{Len, Logical};
use crate::tree::{BoxId, Control, Kind, LayoutBox, flag};
use css::style::Style;
use css::{Property, Word};

/// How often lines are balanced anew because the box became too high.
const MOST_ROUNDS: usize = 4;

/// The height of a box that is limited by nothing.
const ENDLESS: f64 = 8_000_000.0;

/// What a box that ends after some of its content asks for.
#[derive(Clone, Copy, Debug)]
pub struct Rule {
    /// After how many lines it ends.
    lines: Option<u32>,
    /// Whether it ends where its height does.
    is_auto: bool,
    /// Whether what follows is dropped, not only hidden.
    discards: bool,
    /// Whether blocks that follow are shown all the same if nothing mixes with
    /// their content, as `-webkit-line-clamp` always did.
    is_open: bool,
}

/// A place between two lines or blocks.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Point {
    /// How many lines and blocks end before it.
    at: usize,
    /// The number of the line right before it, if only ends of blocks are
    /// between them.
    line: Option<usize>,
}

/// A block that is open while the place is looked for.
#[derive(Clone, Debug)]
pub struct Open {
    /// The block.
    pub id: BoxId,
    /// The room it was given.
    pub space: Space,
    /// Its borders and paddings.
    pub frame: Frame,
    /// Its size along lines.
    pub inline: Len,
    /// The margin after it.
    pub margin: Len,
    /// How many boxes that span all columns were met before it.
    pub parts: usize,
    /// Whether it is never cut by the end of a column or page.
    pub is_solid: bool,
}

/// How a flow was where the shown content ends.
#[derive(Clone, Debug)]
struct Mark {
    /// Where the next thing would go, without margins.
    cursor: Len,
    /// The margins before it.
    strut: Strut,
    /// Where the open blocks start.
    tops: Vec<Option<Len>>,
    /// Whether the margins follow a box that moved down below floats.
    cleared: bool,
}

/// How far a box that ends after some of its content is laid out.
#[derive(Clone, Debug)]
pub struct Clamp {
    /// What it asks for.
    rule: Rule,
    /// How high it may be.
    limit: Option<Len>,
    /// Its padding and border after the content.
    end: Len,
    /// Whether the place is still looked for, rather than known.
    is_search: bool,
    /// Whether lines are made about equally long up to a place, and which.
    balanced: Option<Point>,
    /// The place, once it is known.
    point: Option<Point>,
    /// The last place that fits.
    fit: Point,
    /// How many lines and blocks ended.
    count: usize,
    /// How many of those are lines.
    lines: u32,
    /// The number of the last line, if only ends of blocks follow it.
    last: Option<usize>,
    /// Whether something in the flow is before the next thing in each open
    /// block, the innermost last.
    kin: Vec<bool>,
    /// The open blocks, the innermost last.
    open: Vec<Open>,
    /// Whether there are lines that are to be about equally long.
    has_balance: bool,
    /// How the flow was at the place, once that was passed.
    mark: Option<Mark>,
}

impl Clamp {
    /// Gets ready to look for the place where a box ends. `balanced` is up to
    /// where lines are made equally long meanwhile.
    fn search(rule: Rule, limit: Option<Len>, end: Len, balanced: Option<Point>) -> Clamp {
        Clamp {
            rule,
            limit,
            end,
            is_search: true,
            balanced,
            point: None,
            fit: Point::default(),
            count: 0,
            lines: 0,
            last: None,
            kin: vec![false],
            open: Vec::new(),
            has_balance: false,
            mark: None,
        }
    }

    /// Gets ready to lay a box out that ends at a place.
    fn at(rule: Rule, end: Len, point: Point) -> Clamp {
        Clamp {
            is_search: false,
            point: Some(point),
            ..Clamp::search(rule, None, end, Some(point))
        }
    }
}

/// Returns what a box asks for if it is one that ends after some of its
/// content. `-webkit-legacy` works only where `display` was `-webkit-box`, which
/// the cascade has turned into a block.
pub fn rule_of(own: &LayoutBox) -> Option<Rule> {
    if !own.is(flag::CLAMPS) {
        return None;
    }
    let style = &own.style;
    let lines = style.get(Property::MAX_LINES).items();
    let count = lines.iter().find_map(|item| item.number());
    Some(Rule {
        lines: count.map(|count| count.max(1.0) as u32),
        is_auto: lines.iter().any(|item| item.is(Word::AUTO)),
        discards: style.word(Property::CONTINUE) == Word::DISCARD,
        is_open: style.word(Property::CONTINUE) == Word::WEBKIT_LEGACY,
    })
}

/// Reports whether a box of a kind with this style ends after some of its
/// content.
pub fn is_clamped(kind: &Kind, control: Option<&Control>, style: &Style) -> bool {
    let is_wanted = match style.word(Property::CONTINUE) {
        Word::COLLAPSE | Word::DISCARD => true,
        Word::WEBKIT_LEGACY => {
            matches!(
                style.original_display,
                Word::WEBKIT_BOX | Word::WEBKIT_INLINE_BOX
            ) && style.word(Property::WEBKIT_BOX_ORIENT) == Word::VERTICAL
        }
        _ => false,
    };
    is_wanted
        && matches!(kind, Kind::Block | Kind::Cell | Kind::Caption)
        && matches!(control, None | Some(Control::Button | Control::Label(_)))
}

impl Flow {
    /// Reports whether what comes next is hidden because the box ended.
    pub fn is_hiding(&self) -> bool {
        self.clamp
            .as_ref()
            .is_some_and(|clamp| clamp.mark.is_some())
    }

    /// Reports whether a block that comes next, whose content nothing mixes with,
    /// is not seen because the box ended.
    pub fn conceals_apart(&self) -> bool {
        let clamp = self.clamp.as_ref();
        self.is_hiding() && clamp.is_some_and(|clamp| !clamp.rule.is_open)
    }

    /// Reports whether the place where the box ends is still looked for.
    pub fn is_searching(&self) -> bool {
        self.clamp.as_ref().is_some_and(|clamp| clamp.is_search)
    }

    /// Reports whether nothing that comes next matters any more.
    pub fn is_over(&self) -> bool {
        self.clamp.as_ref().is_some_and(|clamp| {
            if clamp.is_search {
                clamp.point.is_some()
            } else {
                clamp.rule.discards && clamp.mark.is_some()
            }
        })
    }

    /// Reports whether the next line is the last one that is shown and may have
    /// an ellipsis.
    pub fn is_at_last_line(&self) -> bool {
        self.clamp.as_ref().is_some_and(|clamp| {
            let point = if clamp.is_search {
                clamp.balanced
            } else {
                clamp.point
            };
            point.is_some_and(|own| own.line == Some(clamp.count + 1))
        })
    }

    /// Returns how many of the lines that come next are made about equally long,
    /// if that is not up to where they end.
    pub fn balanced_lines(&mut self) -> Option<usize> {
        let clamp = self.clamp.as_mut()?;
        clamp.has_balance = true;
        let Some(point) = clamp.balanced else {
            return Some(0);
        };
        if clamp.count >= point.at {
            return Some(0);
        }
        let last = point.line.filter(|line| *line > clamp.count);
        Some(last.unwrap_or(point.at) - clamp.count)
    }

    /// Notes that a block was opened.
    pub fn open_block(&mut self, open: &Open) {
        if let Some(clamp) = &mut self.clamp {
            clamp.kin.push(false);
            clamp.last = None;
            if clamp.is_search && clamp.limit.is_some() {
                clamp.open.push(open.clone());
            }
        }
    }

    /// Notes that all of a block was laid out, and goes back to where the shown
    /// content ends if that is in the block. `was_hiding` is whether it ended
    /// before.
    pub fn end_block(&mut self, was_hiding: bool) {
        let depth = self.tops.len();
        let Some(clamp) = &mut self.clamp else { return };
        clamp.kin.pop();
        clamp.open.pop();
        if !was_hiding && let Some(mark) = &clamp.mark {
            self.cursor = mark.cursor;
            self.strut = mark.strut;
            self.cleared = mark.cleared;
            self.tops.clone_from(&mark.tops);
            debug_assert_eq!(depth, self.tops.len());
        }
    }

    /// Notes that a line or block ended. `was_hiding` is whether the shown
    /// content ended before it.
    pub fn depart(&mut self, is_line: bool, was_hiding: bool) {
        let Some(clamp) = &mut self.clamp else { return };
        clamp.count += 1;
        if is_line {
            clamp.lines += 1;
            clamp.last = Some(clamp.count);
        }
        if let Some(kin) = clamp.kin.last_mut() {
            *kin = true;
        }
        if clamp.is_search {
            return;
        }
        let is_here = clamp.point.is_some_and(|point| point.at == clamp.count);
        if !was_hiding && (is_here || clamp.mark.is_some()) {
            self.end_here();
        }
    }

    /// Notes that something that does not mix with the box comes next, so that
    /// the line before is not the last thing.
    pub fn enter_apart(&mut self) {
        if let Some(clamp) = &mut self.clamp {
            clamp.last = None;
        }
    }

    /// Ends the shown content where the flow is.
    fn end_here(&mut self) {
        let mark = Mark {
            cursor: self.cursor,
            strut: self.strut,
            tops: self.tops.clone(),
            cleared: self.cleared,
        };
        if let Some(clamp) = &mut self.clamp {
            clamp.mark = Some(mark);
        }
    }

    /// Starts laying out a box that ends after some of its content.
    fn begin(&mut self, clamp: Clamp) {
        let is_empty = clamp.point.is_some_and(|point| point.at == 0);
        self.clamp = Some(Box::new(clamp));
        if is_empty {
            self.end_here();
        }
    }
}

impl Engine<'_> {
    /// Notes that a line or block that is in the flow comes next. If something
    /// is before it in the same block, the box may end between them.
    pub fn arrive(&self, flow: &mut Flow) {
        let Some(clamp) = &flow.clamp else { return };
        if !clamp.is_search {
            let is_past = clamp
                .point
                .is_some_and(|point| point.line == Some(clamp.count));
            if is_past && clamp.mark.is_none() {
                flow.end_here();
            }
            return;
        }
        let is_between = clamp.kin.last().copied().unwrap_or(false);
        if clamp.point.is_some() || !is_between {
            return;
        }
        let here = Point {
            at: clamp.count,
            line: clamp.last,
        };
        let is_too_high = clamp
            .limit
            .is_some_and(|limit| self.height_here(flow, clamp) > limit);
        let is_enough = clamp.rule.lines.is_some_and(|lines| clamp.lines >= lines);
        if let Some(clamp) = &mut flow.clamp {
            if is_too_high {
                clamp.point = Some(clamp.fit);
            } else if is_enough {
                clamp.point = Some(here);
            }
            clamp.fit = here;
        }
    }

    /// Returns how high the box would be if it ended where the flow is.
    fn height_here(&self, flow: &Flow, clamp: &Clamp) -> Len {
        let mut own = flow.sketch();
        for open in clamp.open.iter().rev() {
            self.close_block(open, &mut own);
            own.strut.add(open.margin);
        }
        own.next() + clamp.end
    }

    /// Lays out a strip for columns that ends where the last of them does. What
    /// does not fit before `limit` is dropped.
    pub fn fill_strip_until(
        &self,
        id: BoxId,
        children: Option<&[BoxId]>,
        size: Logical<Option<Len>>,
        pages: Pages,
        limit: Len,
    ) -> Strip {
        let rule = Rule {
            lines: None,
            is_auto: true,
            discards: true,
            is_open: false,
        };
        let fill = |begin: &dyn Fn(&mut Flow)| {
            self.fill_strip_with(id, children, size, (Some(pages.clone()), &[]), begin)
        };
        let (strip, flow) =
            fill(&|flow| flow.begin(Clamp::search(rule, Some(limit), Len::ZERO, None)));
        let is_too_high = flow.next() > limit;
        let point = flow
            .clamp
            .and_then(|clamp| clamp.point.or(is_too_high.then_some(clamp.fit)));
        match point {
            Some(point) => fill(&|flow| flow.begin(Clamp::at(rule, Len::ZERO, point))).0,
            None => strip,
        }
    }

    /// Lays out the content of a box that ends after some of it, by means of a
    /// function that lays all of it out with a flow. `most` returns how high the
    /// box is with content of some height.
    pub fn fill_clamped<T>(
        &self,
        rule: Rule,
        end: Len,
        most: impl Fn(Len) -> Len,
        fill: impl Fn(&dyn Fn(&mut Flow)) -> (T, Flow),
    ) -> (T, Flow) {
        let limit = Some(most(Len::px(ENDLESS)));
        let limit = limit.filter(|limit| rule.is_auto && *limit < Len::px(ENDLESS));
        let find = |balanced: Option<Point>| {
            let begin = |flow: &mut Flow| {
                flow.begin(Clamp::search(rule, limit, end, balanced));
            };
            let (_, flow) = fill(&begin);
            let height = flow.next() + end;
            let Some(clamp) = flow.clamp else {
                return (None, false);
            };
            let is_too_high = limit.is_some_and(|limit| height > limit);
            let found = clamp.point.or(is_too_high.then_some(clamp.fit));
            (found, clamp.has_balance)
        };
        if rule.lines.is_none() && limit.is_none() {
            return fill(&|_| {});
        }
        let all = Point {
            at: usize::MAX,
            line: None,
        };
        let (mut point, has_balance) = find(None);
        for _ in 0..MOST_ROUNDS {
            if limit.is_none() || !has_balance {
                break;
            }
            let (again, _) = find(Some(point.unwrap_or(all)));
            let is_earlier = again.is_some_and(|again| point.is_none_or(|own| again.at < own.at));
            if !is_earlier {
                break;
            }
            point = again;
        }
        match point {
            Some(point) => fill(&|flow| flow.begin(Clamp::at(rule, end, point))),
            None => fill(&|_| {}),
        }
    }
}
