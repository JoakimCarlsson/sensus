//! `text-fit`: letters larger or smaller than usual so that lines are as wide
//! as their block.

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;

use css::style::Style;
use css::value::{Unit, Value};
use css::{Property, Word};
use dom::FastMap;

use crate::block::Room;
use crate::engine::Engine;
use crate::geometry::{Axes, Len};
use crate::inline::{Item, ItemKind, Line, Origin, Paragraph};
use crate::tree::BoxId;

/// How many times as large as usual letters get at most, and how many times
/// smaller.
const MOST_SCALE: f64 = 1000.0;

/// How many styles are made with other sizes of letters at most. Lines after
/// that stay as they are.
const MOST_STYLES: u32 = 20_000;

/// Values that are only ever added, so that those there can be lent for as long
/// as the list is.
struct Added<T> {
    /// Parts of the list, each twice as long as the one before.
    parts: [OnceCell<Box<[OnceCell<T>]>>; 24],
    /// How many values there are.
    count: Cell<u32>,
}

impl<T> Default for Added<T> {
    /// Makes an empty list.
    fn default() -> Self {
        Added {
            parts: std::array::from_fn(|_| OnceCell::new()),
            count: Cell::new(0),
        }
    }
}

impl<T> Added<T> {
    /// Returns where a value is.
    fn slot(&self, at: u32) -> &OnceCell<T> {
        let part = (at + 1).ilog2();
        let size = 1 << part;
        let own =
            self.parts[part as usize].get_or_init(|| (0..size).map(|_| OnceCell::new()).collect());
        &own[(at + 1 - size) as usize]
    }

    /// Adds a value and returns its number.
    fn push(&self, value: T) -> u32 {
        let at = self.count.get();
        self.count.set(at + 1);
        self.slot(at).get_or_init(|| value);
        at
    }
}

/// The styles of boxes in lines whose letters have another size than usual.
pub struct Fits {
    /// How many times as large as usual letters are in the line that is laid
    /// out.
    scale: Cell<f64>,
    /// The styles that were made.
    styles: Added<Rc<Style>>,
    /// Their numbers by box, whether it has the style of a first line, and how
    /// many times as large letters are.
    numbers: RefCell<FastMap<(u32, bool, u64), u32>>,
}

impl Default for Fits {
    /// Starts with letters as large as usual.
    fn default() -> Self {
        Fits {
            scale: Cell::new(1.0),
            styles: Added::default(),
            numbers: RefCell::default(),
        }
    }
}

impl Fits {
    /// Reports whether letters have another size than usual now.
    #[inline]
    pub fn is_on(&self) -> bool {
        self.scale.get() != 1.0
    }

    /// Sets how many times as large as usual letters are and returns what it
    /// was before.
    pub fn replace(&self, scale: f64) -> f64 {
        self.scale.replace(scale)
    }

    /// Returns the style of a box with letters of the size they have now. Their
    /// widths are not rounded, so that lines get as wide as they should.
    pub fn style<'s>(&'s self, id: BoxId, is_first: bool, usual: &'s Rc<Style>) -> &'s Rc<Style> {
        let scale = self.scale.get();
        let key = (id.0, is_first, scale.to_bits());
        let known = self.numbers.borrow().get(&key).copied();
        let number = known.unwrap_or_else(|| {
            let mut made = Style::clone(usual);
            let size = Value::Size(usual.font_size() * scale, Unit::Px);
            made.set(Property::FONT_SIZE, size);
            made.set(Property::TEXT_RENDERING, Word::GEOMETRICPRECISION.into());
            let number = self.styles.push(Rc::new(made));
            self.numbers.borrow_mut().insert(key, number);
            number
        });
        self.styles.slot(number).get().unwrap_or(usual)
    }

    /// Reports whether so many styles were made that there are to be no more.
    fn is_full(&self) -> bool {
        self.styles.count.get() > MOST_STYLES
    }
}

/// Which lines of a block have letters of one size.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reach {
    /// All of them together.
    Together,
    /// Each line alone, but not those that a break or the end of the text ends.
    Wrapped,
    /// Each line alone.
    Each,
}

/// What `text-fit` asks for.
#[derive(Clone, Copy)]
pub struct Fit {
    /// Whether letters get larger, not smaller.
    grows: bool,
    /// Which lines are as one.
    reach: Reach,
    /// How many times as large as usual letters are at most or at least.
    limit: Option<f64>,
}

impl Fit {
    /// Reads the property.
    pub fn of(style: &Style) -> Option<Fit> {
        let value = style.get(Property::TEXT_FIT);
        if value.is(Word::NONE) {
            return None;
        }
        let items = value.items();
        let has = |word: Word| items.iter().any(|item| item.is(word));
        Some(Fit {
            grows: has(Word::GROW),
            reach: if has(Word::PER_LINE) {
                Reach::Wrapped
            } else if has(Word::PER_LINE_ALL) {
                Reach::Each
            } else {
                Reach::Together
            },
            limit: items.iter().find_map(|item| match item {
                Value::Percent(share) => Some(share / 100.0),
                _ => None,
            }),
        })
    }

    /// Returns how many times as large letters get, for what would make a line
    /// fit.
    fn limited(&self, scale: f64) -> f64 {
        let made = if self.grows {
            scale.min(self.limit.unwrap_or(MOST_SCALE)).max(1.0)
        } else {
            scale.max(self.limit.unwrap_or(0.0)).min(1.0)
        };
        made.clamp(1.0 / MOST_SCALE, MOST_SCALE)
    }
}

/// A line whose letters have another size than usual, with a text of its own.
pub struct Fitted {
    /// The text of the line.
    pub paragraph: Rc<Paragraph>,
    /// The line.
    pub line: Line,
    /// How many times as large as usual its letters are.
    pub scale: f64,
}

/// Returns the parts of a text that come from nodes between two of its bytes,
/// counted from the first of them.
fn origins_between(origins: &[Origin], first: u32, last: u32) -> Vec<Origin> {
    let from = origins.partition_point(|own| own.end <= first);
    let inside = origins[from..].iter().take_while(|own| own.start < last);
    let cut = inside.map(|own| {
        let start = own.start.max(first);
        Origin {
            start: start - first,
            end: own.end.min(last) - first,
            node: own.node,
            first: own.first + start - own.start,
        }
    });
    cut.collect()
}

impl Engine<'_> {
    /// Does something while letters are a number of times as large as usual.
    pub(crate) fn scaled<T>(&self, scale: f64, work: impl FnOnce() -> T) -> T {
        let before = self.fits.replace(scale);
        let made = work();
        self.fits.replace(before);
        made
    }

    /// Makes the letters of a line of a block a number of times as large as
    /// usual. What is in the line stays the same.
    fn with_scale(
        &self,
        id: BoxId,
        paragraph: &Paragraph,
        line: &Line,
        (indent, room): (Len, Len),
        scale: f64,
    ) -> Fitted {
        let starts = line.items.iter().map(|part| part.start);
        let first = starts.min().unwrap_or(0);
        let ends = line.items.iter().map(|part| part.end);
        let last = ends.max().unwrap_or(0).max(first);
        let (from, to) = (first as usize, last as usize);
        let items = line.items.iter().map(|part| {
            let item = &paragraph.items[part.item];
            Item {
                kind: item.kind.clone(),
                id: item.id,
                start: part.start - first,
                end: part.end.max(part.start) - first,
                level: item.level,
            }
        });
        let origins = origins_between(&paragraph.origins, first, last);
        let text = paragraph.text[from..to].to_owned();
        let mut own = paragraph.part(text, items.collect(), origins);
        let line = self.scaled(scale, || {
            self.shape_part(id, &mut own);
            let shown = own
                .items
                .iter()
                .filter(|item| matches!(item.kind, ItemKind::Text(_) | ItemKind::Open))
                .map(|item| item.id);
            let shown = shown.chain(line.open.iter().copied()).chain([id]);
            let mut styles: Vec<_> = shown.map(|id| (id, self.style(id).clone())).collect();
            styles.sort_by_key(|(id, _)| id.0);
            styles.dedup_by_key(|(id, _)| id.0);
            own.styles = styles;
            self.measured(&own, line, scale, indent, room)
        });
        Fitted {
            paragraph: Rc::new(own),
            line,
            scale,
        }
    }

    /// Returns a line with letters that are a number of times as large as usual
    /// and make each line of a block as wide as its room, if they do. `together`
    /// is the number for a block whose lines are as one.
    pub(crate) fn fit_line(
        &self,
        id: BoxId,
        fit: &Fit,
        together: Option<f64>,
        paragraph: &Paragraph,
        line: &Line,
        (indent, room): (Len, Len),
    ) -> Option<Fitted> {
        let is_block = |kind: &ItemKind| matches!(kind, ItemKind::Block);
        let mut parts = line.items.iter();
        if line.is_empty
            || line.ellipsis.is_some()
            || self.fits.is_full()
            || parts.any(|part| is_block(&paragraph.items[part.item].kind))
        {
            return None;
        }
        match (together, fit.reach) {
            (Some(scale), _) => {
                (scale != 1.0).then(|| self.with_scale(id, paragraph, line, (indent, room), scale))
            }
            (None, Reach::Wrapped) if line.is_last => None,
            _ => self.fitting(id, fit, paragraph, line, (indent, room)),
        }
    }

    /// Finds the size of letters that makes a line as wide as its room. Returns
    /// the line with them, unless they stay as they are.
    fn fitting(
        &self,
        id: BoxId,
        fit: &Fit,
        paragraph: &Paragraph,
        line: &Line,
        (indent, room): (Len, Len),
    ) -> Option<Fitted> {
        const PROBE: f64 = 2.0;
        const TRIES: usize = 10;
        let make = |scale: f64| self.with_scale(id, paragraph, line, (indent, room), scale);
        let usual = line.width.to_f64();
        let growing = (make(PROBE).line.width.to_f64() - usual) / (PROBE - 1.0);
        if growing < 0.01 {
            return None;
        }
        let fixed = usual - growing;
        let wanted = (room.to_f64() - fixed).max(0.0);
        let mut scale = fit.limited(wanted / growing);
        let mut best: Option<Fitted> = None;
        let mut too_large = f64::INFINITY;
        for _ in 0..TRIES {
            if scale == 1.0 {
                break;
            }
            let made = make(scale);
            let over = made.line.width.to_f64() - room.to_f64();
            let letters = (made.line.width.to_f64() - fixed).max(0.01);
            let mut next = fit.limited(scale * wanted / letters);
            if over > 0.05 {
                too_large = too_large.min(scale);
            } else if best.as_ref().is_none_or(|best| best.scale < scale) {
                best = Some(made);
            }
            if (-0.5..=0.05).contains(&over) || next == scale {
                break;
            }
            let fitting = best.as_ref().map_or(0.0, |best| best.scale);
            if next <= fitting || next >= too_large {
                next = (fitting + too_large.min(2.0 * scale)) / 2.0;
            }
            scale = next;
        }
        best.or_else(|| (scale != 1.0).then(|| make(scale)))
    }

    /// Returns how many times as large the letters of a block get so that its
    /// longest line fits, if all lines are as one. `first` is the text with the
    /// styles of the first line, if that has some.
    pub(crate) fn fit_together(
        &self,
        id: BoxId,
        fit: &Fit,
        paragraphs: (&Paragraph, Option<&Paragraph>),
        axes: Axes,
        room: &Room,
        indent: Len,
    ) -> Option<f64> {
        if fit.reach != Reach::Together {
            return None;
        }
        let mut least: Option<f64> = None;
        let wide = Fit {
            reach: Reach::Each,
            ..*fit
        };
        self.each_line(paragraphs, axes, room, indent, |paragraph, line, indent| {
            let is_short = least.is_some_and(|least| {
                let width = line.width.to_f64() * least;
                fit.grows && width < room.width.to_f64() * 0.5
            });
            if is_short {
                return;
            }
            let made = self.fit_line(id, &wide, None, paragraph, line, (indent, room.width));
            let has_text = line.items.iter().any(|part| {
                let is_text = matches!(paragraph.items[part.item].kind, ItemKind::Text(_));
                is_text && part.end > part.start
            });
            let scale = made.map(|made| made.scale).or(has_text.then_some(1.0));
            if let Some(scale) = scale {
                least = Some(least.map_or(scale, |least| least.min(scale)));
            }
        });
        Some(least.unwrap_or(1.0))
    }
}
