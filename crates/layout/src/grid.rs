//! Boxes whose items are in rows and columns.

mod lanes;

use self::lanes::gather;
use crate::align::{self, Placement, Spread};
use crate::baseline::{Baseline, Offers};
use crate::engine::{Builder, Engine, Frame, Range, Space, length, size_names};
use crate::flex::gap;
use crate::fragment::{Edge, Extra, Fragment, Rules};
use crate::gaps::{Container, Gaps, between_tracks, has_rules};
use crate::geometry::{Axes, Bounds, Len, Logical};
use crate::paging::{Band, Piece};
use crate::subgrid::{Lent, SharedLines, join_lines, lines_inside, own_names};
use crate::tree::{BoxId, flag};
use css::style::Style;
use css::value::Value;
use css::{Property, Unit, Word};
use dom::Atom;
use std::ops::Range as Span;

/// The largest number of rows or columns.
const MOST: i32 = 10_000;

/// The smallest or largest size of a track.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Limit {
    /// A length.
    Fixed(Len),
    /// A share of what is left.
    Flex(f64),
    /// That of content whose lines are broken wherever that is possible.
    Min,
    /// That of content whose lines are not broken.
    Max,
    /// What the content needs.
    Auto,
    /// What the content needs up to a length.
    Fit(Len),
}

/// How large a row or column may be.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Track {
    /// At least.
    min: Limit,
    /// At most.
    max: Limit,
}

impl Track {
    /// One that is as large as its content.
    const AUTO: Track = Track {
        min: Limit::Auto,
        max: Limit::Auto,
    };

    /// Reports whether it has a size that does not depend on content.
    fn is_definite(&self) -> bool {
        matches!(self.min, Limit::Fixed(_)) || matches!(self.max, Limit::Fixed(_))
    }
}

/// The rows or columns a style asks for.
#[derive(Default, Debug)]
struct Template {
    /// The tracks.
    tracks: Vec<Track>,
    /// The names of the lines before, between and after them.
    lines: Vec<Vec<Atom>>,
    /// The tracks that go if nothing is in them.
    fitting: Span<usize>,
}

/// The named areas of a grid.
#[derive(Default)]
struct Areas {
    /// The areas with their rows and columns.
    all: Vec<(Atom, Span<i32>, Span<i32>)>,
    /// How many rows there are.
    rows: usize,
    /// How many columns.
    columns: usize,
}

/// Where an item is along one direction.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Place {
    /// Between two lines.
    Fixed(i32, i32),
    /// Anywhere, over a number of tracks.
    Free(i32),
}

/// What an item needs from the tracks it is in.
#[derive(Clone)]
struct Need {
    /// The tracks.
    span: Span<usize>,
    /// The least it takes.
    least: Len,
    /// The size with lines broken wherever that is possible.
    min: Len,
    /// That without broken lines.
    max: Len,
    /// Whether it can be in any of the grid lanes around it.
    is_free: bool,
}

/// The room tracks are given.
#[derive(Clone, Copy, PartialEq)]
enum Given {
    /// A size.
    Size(Len),
    /// As little as possible.
    Min,
    /// As much as the content likes.
    Max,
}

/// A track while its size is looked for.
#[derive(Clone, Copy)]
struct Sized {
    /// What is asked for.
    track: Track,
    /// Its size so far.
    base: Len,
    /// How large it can get, if there is a limit.
    limit: Option<Len>,
    /// Whether that limit can still be raised.
    is_growing: bool,
    /// What is added at the end of a step.
    planned: Len,
}

/// An item with its place.
#[derive(Clone)]
struct Item {
    /// Its box.
    id: BoxId,
    /// Its rows.
    rows: Span<usize>,
    /// Its columns.
    columns: Span<usize>,
    /// Whether the tracks are only as many as it takes, since it can be in any
    /// of the grid lanes around it.
    is_free: bool,
}

/// Rows or columns with sizes and places.
struct Tracks {
    /// The sizes.
    sizes: Vec<Len>,
    /// Where they start.
    starts: Vec<Len>,
}

impl Tracks {
    /// Returns the tracks another grid lends.
    fn lent(lent: &Lent) -> Tracks {
        let (starts, sizes) = lent.tracks.iter().copied().unzip();
        Tracks { sizes, starts }
    }

    /// Returns one that takes a whole size.
    fn single(size: Len) -> Tracks {
        Tracks {
            sizes: vec![size],
            starts: vec![Len::ZERO],
        }
    }
}

/// Turns the tracks of what is needed around, of `count` ones.
fn turn_needs(needs: &mut [Need], count: usize) {
    for need in needs {
        need.span = count - need.span.end..count - need.span.start;
    }
}

/// Returns what the items of a borrowing grid need from the tracks `span` of
/// the lending grid. `edges` is the room the borrowing grid takes before and
/// after them, and `more` how much wider its own gaps are. Items that can be in
/// several places need as much in each as where they need most, and so does the
/// borrowing grid itself if `is_even`.
fn borrowed_needs(
    needs: Vec<Need>,
    span: &Span<usize>,
    edges: (Len, Len),
    more: Len,
    is_even: bool,
) -> impl Iterator<Item = Need> {
    let count = span.len();
    let first = span.start;
    let half = more.half();
    let room_at = move |span: &Span<usize>| {
        let start = if span.start == 0 { edges.0 } else { half };
        start + if span.end == count { edges.1 } else { half }
    };
    let around: Vec<(usize, Len)> = if is_even {
        let most = (0..count).map(|at| room_at(&(at..at + 1))).max();
        (0..count)
            .map(|at| (at, most.unwrap_or_default()))
            .collect()
    } else if count == 1 {
        vec![(0, edges.0 + edges.1)]
    } else {
        vec![(0, edges.0), (count - 1, edges.1)]
    };
    let around = around.into_iter().map(move |(at, size)| Need {
        span: first + at..first + at + 1,
        least: size,
        min: size,
        max: size,
        is_free: is_even,
    });
    let mut widest = vec![None; count + 1];
    for need in needs.iter().filter(|need| need.is_free) {
        let own = &mut widest[need.span.len()];
        *own = (*own).max(Some(room_at(&need.span)));
    }
    let inner = needs.into_iter().map(move |mut need| {
        let shared = widest[need.span.len()].filter(|_| need.is_free);
        let room = shared.unwrap_or(room_at(&need.span));
        need.least += room;
        need.min += room;
        need.max += room;
        need.span = first + need.span.start..first + need.span.end;
        need.is_free = false;
        need
    });
    inner.chain(around.filter(move |need| is_even || need.min > Len::ZERO))
}

impl Tracks {
    /// Puts tracks one after the other.
    fn place(sizes: Vec<Len>, gap: Len, spread: Spread, gone: &[bool]) -> Tracks {
        let mut at = spread.before;
        let mut starts = Vec::with_capacity(sizes.len());
        let mut count = 0;
        for (number, size) in sizes.iter().enumerate() {
            starts.push(at);
            if gone.get(number).copied().unwrap_or(false) {
                continue;
            }
            at += *size + gap + spread.after(count);
            count += 1;
        }
        Tracks { sizes, starts }
    }

    /// Returns where some tracks start and how large they are together. A single
    /// one that wider gaps of a borrowing grid leave no room for is empty.
    fn area(&self, span: &Span<usize>) -> (Len, Len) {
        let start = self.starts[span.start];
        let last = span.end - 1;
        let end = self.starts[last] + self.sizes[last];
        (start, (end - start).or_zero())
    }

    /// Returns the start and size between two lines, or up to an edge of the
    /// box where there is no line. The tracks that are `gone` have no gaps
    /// around them.
    fn between(&self, lines: LinePair, box_edges: (Len, Len), gone: &[bool]) -> (Len, Len) {
        let is_shown = |at: &usize| !gone.get(*at).copied().unwrap_or(false);
        let start_from = |at: usize| (at..self.starts.len()).find(is_shown);
        let end_until = |at: usize| (0..at.min(self.starts.len())).rev().find(is_shown);
        let start_of = |at: usize| self.starts[at];
        let end_of = |at: usize| self.starts[at] + self.sizes[at];
        let first = |line: i32| {
            let line = line as usize;
            let own = start_from(line).map(start_of);
            own.or_else(|| end_until(line).map(end_of))
        };
        let last = |line: i32| {
            let line = line as usize;
            let own = end_until(line).map(end_of);
            own.or_else(|| start_from(line).map(start_of))
        };
        let from = lines
            .0
            .map_or(box_edges.0, |at| first(at).unwrap_or_default());
        let to = lines
            .1
            .map_or(box_edges.1, |at| last(at).unwrap_or_default());
        (from, (to - from).or_zero())
    }
}

/// Reads one limit of a track.
fn read_limit(value: &Value, whole: Option<Len>) -> Limit {
    match value {
        Value::Size(share, Unit::Fr) => Limit::Flex(share.max(0.0)),
        Value::Word(Word::MIN_CONTENT) => Limit::Min,
        Value::Word(Word::MAX_CONTENT) => Limit::Max,
        Value::Word(_) => Limit::Auto,
        other => length(other, whole).map_or(Limit::Auto, |own| Limit::Fixed(own.or_zero())),
    }
}

/// Reads the size of a track.
fn read_track(value: &Value, whole: Option<Len>) -> Track {
    if let Some(function) = value.as_function() {
        if function.name == Word::MINMAX {
            let mut parts = function
                .items
                .iter()
                .filter(|item| **item != Value::Mark(','));
            let min = parts
                .next()
                .map_or(Limit::Auto, |own| read_limit(own, whole));
            let max = parts
                .next()
                .map_or(Limit::Auto, |own| read_limit(own, whole));
            let min = if matches!(min, Limit::Flex(_)) {
                Limit::Auto
            } else {
                min
            };
            return Track { min, max };
        }
        if function.name == Word::FIT_CONTENT {
            let own = function.items.first().and_then(|own| length(own, whole));
            return Track {
                min: Limit::Auto,
                max: own.map_or(Limit::Auto, Limit::Fit),
            };
        }
    }
    let own = read_limit(value, whole);
    let min = if matches!(own, Limit::Flex(_)) {
        Limit::Auto
    } else {
        own
    };
    Track { min, max: own }
}

/// Returns how large tracks are that are repeated between some before and after
/// them, if content can tell.
type Guess<'a> = dyn Fn(&Template, (&[Track], &[Track])) -> Option<Vec<Len>> + 'a;

impl Template {
    /// Reads a list of tracks. `room` is the size of the grid, if it is known,
    /// or the smallest it can have with `is_least`. `guess` returns how large
    /// tracks that are repeated to fill it are where only content tells.
    fn read(
        value: &Value,
        whole: Option<Len>,
        room: Option<(Len, bool)>,
        gap: Len,
        guess: &Guess,
    ) -> Template {
        let mut made = Template {
            lines: vec![Vec::new()],
            ..Template::default()
        };
        if value.is(Word::NONE) {
            return made;
        }
        let items = value.items();
        if items.first().is_some_and(|item| item.is(Word::SUBGRID)) {
            return made;
        }
        let is_automatic = |item: &Value| {
            item.as_function().is_some_and(|function| {
                function.name == Word::REPEAT
                    && function
                        .items
                        .first()
                        .is_some_and(|own| own.is(Word::AUTO_FILL) || own.is(Word::AUTO_FIT))
            })
        };
        let mut fixed = Template {
            lines: vec![Vec::new()],
            ..Template::default()
        };
        for item in items.iter().filter(|item| !is_automatic(item)) {
            fixed.add(item, whole);
        }
        let mut is_named = false;
        for item in items {
            if !is_automatic(item) {
                match item {
                    Value::Mark('[') => is_named = true,
                    Value::Mark(']') => is_named = false,
                    Value::Name(name) if is_named => {
                        made.lines.last_mut().expect("there is one").push(*name);
                    }
                    other => made.add(other, whole),
                }
                continue;
            }
            let function = item.as_function().expect("it is a function");
            let mut own = Template {
                lines: vec![Vec::new()],
                ..Template::default()
            };
            own.add_list(&function.items[1..], whole);
            let size = |track: &Track| match (track.min, track.max) {
                (Limit::Fixed(min), Limit::Fixed(max)) => max.max(min),
                (_, Limit::Fixed(max)) => max,
                (Limit::Fixed(min), _) => min,
                _ => Len::ZERO,
            };
            let is_fixed = own.tracks.iter().all(Track::is_definite);
            let around = fixed.tracks.split_at(made.tracks.len());
            let is_unknown = whole.is_none() && function.items[1..].iter().any(Value::has_percent);
            let sizes = if is_fixed || is_unknown {
                None
            } else {
                guess(&own, around)
            };
            let room = room.filter(|_| is_fixed || sizes.is_some());
            let own_size: Len = match sizes {
                Some(sizes) => sizes.into_iter().sum(),
                None => own.tracks.iter().map(size).sum(),
            };
            let others: Len = fixed.tracks.iter().map(size).sum();
            let count = (own.tracks.len() as i32).max(1);
            let step = (own_size + Len(gap.0 * count)).max(Len::px(1.0));
            let used = others + Len(gap.0 * (fixed.tracks.len() as i32));
            let count = match room {
                Some((room, is_least)) => {
                    let left = room + gap - used;
                    let count = if is_least {
                        (left.0 + step.0 - 1) / step.0
                    } else {
                        left.0 / step.0
                    };
                    count.clamp(1, MOST)
                }
                None => 1,
            };
            let first = made.tracks.len();
            for _ in 0..count {
                made.append(&own);
            }
            if function.items[0].is(Word::AUTO_FIT) {
                made.fitting = first..made.tracks.len();
            }
        }
        made
    }

    /// Adds the tracks and names of a list.
    fn add_list(&mut self, items: &[Value], whole: Option<Len>) {
        let mut is_named = false;
        for item in items {
            match item {
                Value::Mark('[') => is_named = true,
                Value::Mark(']') => is_named = false,
                Value::Name(name) if is_named => {
                    self.lines.last_mut().expect("there is one").push(*name);
                }
                other => self.add(other, whole),
            }
        }
    }

    /// Adds a track, or several that repeat.
    fn add(&mut self, item: &Value, whole: Option<Len>) {
        match item {
            Value::Mark(_) | Value::Name(_) => {}
            Value::Function(function) if function.name == Word::REPEAT => {
                let count = function.items[0].number().unwrap_or(1.0);
                let count = (count as i32).clamp(1, MOST);
                let mut own = Template {
                    lines: vec![Vec::new()],
                    ..Template::default()
                };
                own.add_list(&function.items[1..], whole);
                for _ in 0..count {
                    if self.tracks.len() >= MOST as usize {
                        break;
                    }
                    self.append(&own);
                }
            }
            other => {
                self.tracks.push(read_track(other, whole));
                self.lines.push(Vec::new());
            }
        }
    }

    /// Adds all tracks of another list.
    fn append(&mut self, other: &Template) {
        let last = self.lines.last_mut().expect("there is one");
        last.extend(&other.lines[0]);
        self.tracks.extend(&other.tracks);
        self.lines.extend(other.lines[1..].iter().cloned());
    }
}

impl Areas {
    /// Reads `grid-template-areas`.
    fn read(value: &Value) -> Areas {
        let mut made = Areas::default();
        for (row, line) in value.items().iter().enumerate() {
            let Value::Text(line) = line else { continue };
            made.rows = row + 1;
            for (column, name) in line.split_whitespace().enumerate() {
                made.columns = made.columns.max(column + 1);
                if name.starts_with('.') {
                    continue;
                }
                let name = Atom::from(name);
                let (row, column) = (row as i32, column as i32);
                match made.all.iter_mut().find(|own| own.0 == name) {
                    Some((_, rows, columns)) => {
                        rows.end = rows.end.max(row + 1);
                        columns.end = columns.end.max(column + 1);
                    }
                    None => made.all.push((name, row..row + 1, column..column + 1)),
                }
            }
        }
        made
    }
}

/// The lines of a grid along one direction, to find those with a name.
struct Lines<'a> {
    /// The names of explicit lines.
    names: &'a [Vec<Atom>],
    /// The areas, with where they start and end.
    areas: Vec<(Atom, Span<i32>)>,
    /// How many explicit tracks there are.
    count: i32,
}

/// The first and last line around something, where there are any.
type LinePair = (Option<i32>, Option<i32>);

/// A line an item asks for.
#[derive(Clone, Copy, PartialEq)]
enum Asked {
    /// None.
    Auto,
    /// A line.
    Line(i32),
    /// A number of tracks.
    Span(i32),
    /// Up to the line with a name and number.
    Named(i32, Atom),
}

impl Lines<'_> {
    /// Returns all names of the lines from one to another, those of areas
    /// included. Areas that reach beyond them end there.
    fn names_between(&self, first: i32, last: i32) -> Vec<Vec<Atom>> {
        let mut made: Vec<Vec<Atom>> = (first..=last)
            .map(|line| {
                let own = usize::try_from(line).ok().and_then(|at| self.names.get(at));
                own.cloned().unwrap_or_default()
            })
            .collect();
        for (area, span) in &self.areas {
            if span.start >= last || span.end <= first {
                continue;
            }
            for (line, suffix) in [(span.start, "-start"), (span.end, "-end")] {
                let at = (line.clamp(first, last) - first) as usize;
                made[at].push(Atom::from(format!("{}{suffix}", area.as_str()).as_str()));
            }
        }
        made
    }
}

impl Lines<'_> {
    /// Reports whether a line has a name.
    fn has(&self, line: i32, name: Atom) -> bool {
        let own = usize::try_from(line).ok().and_then(|at| self.names.get(at));
        if own.is_some_and(|names| names.contains(&name)) {
            return true;
        }
        let text = name.as_str();
        self.areas.iter().any(|(area, span)| {
            let suffix = text.strip_prefix(area.as_str());
            suffix == Some("-start") && span.start == line
                || suffix == Some("-end") && span.end == line
        })
    }

    /// Returns the line with a name and number, counted from the end if the
    /// number is negative. All lines outside have every name.
    fn nth(&self, number: i32, name: Atom) -> i32 {
        let mut left = number.abs();
        if number > 0 {
            for line in 0..=self.count {
                if self.has(line, name) {
                    left -= 1;
                    if left == 0 {
                        return line;
                    }
                }
            }
            self.count + left
        } else {
            for line in (0..=self.count).rev() {
                if self.has(line, name) {
                    left -= 1;
                    if left == 0 {
                        return line;
                    }
                }
            }
            -left
        }
    }

    /// Reads what an item asks for at one side.
    fn read(&self, value: &Value, is_start: bool) -> Asked {
        if value.is(Word::AUTO) {
            return Asked::Auto;
        }
        let items = value.items();
        let name = items.iter().find_map(|item| match item {
            Value::Name(name) => Some(*name),
            _ => None,
        });
        let number = items.iter().find_map(Value::number);
        let number = number.map(|own| own.clamp(-f64::from(MOST), f64::from(MOST)) as i32);
        if items.iter().any(|item| item.is(Word::SPAN)) {
            let count = number.unwrap_or(1).max(1);
            return match name {
                Some(name) => Asked::Named(count, name),
                None => Asked::Span(count),
            };
        }
        match (number, name) {
            (Some(number), None) if number > 0 => Asked::Line(number - 1),
            (Some(number), None) => Asked::Line(self.count + 1 + number),
            (Some(number), Some(name)) => Asked::Line(self.nth(number, name)),
            (None, Some(name)) => {
                let suffix = if is_start { "-start" } else { "-end" };
                let whole = Atom::from(format!("{}{suffix}", name.as_str()).as_str());
                let found = (0..=self.count).find(|line| self.has(*line, whole));
                Asked::Line(found.unwrap_or_else(|| self.nth(1, name)))
            }
            (None, None) => Asked::Auto,
        }
    }

    /// Finds the place of an item from what it asks for.
    fn place(&self, start: &Value, end: &Value) -> Place {
        let (start, end) = (self.read(start, true), self.read(end, false));
        let forward = |from: i32, count: i32, name: Atom| {
            let mut left = count;
            let mut line = from;
            while left > 0 {
                line += 1;
                if line > self.count || self.has(line, name) {
                    left -= 1;
                }
            }
            line
        };
        let backward = |from: i32, count: i32, name: Atom| {
            let mut left = count;
            let mut line = from;
            while left > 0 {
                line -= 1;
                if line < 0 || self.has(line, name) {
                    left -= 1;
                }
            }
            line
        };
        match (start, end) {
            (Asked::Line(start), Asked::Line(end)) => match start.cmp(&end) {
                std::cmp::Ordering::Less => Place::Fixed(start, end),
                std::cmp::Ordering::Equal => Place::Fixed(start, start + 1),
                std::cmp::Ordering::Greater => Place::Fixed(end, start),
            },
            (Asked::Line(start), Asked::Auto) => Place::Fixed(start, start + 1),
            (Asked::Line(start), Asked::Span(count)) => Place::Fixed(start, start + count),
            (Asked::Line(start), Asked::Named(count, name)) => {
                Place::Fixed(start, forward(start, count, name))
            }
            (Asked::Auto, Asked::Line(end)) => Place::Fixed(end - 1, end),
            (Asked::Span(count), Asked::Line(end)) => Place::Fixed(end - count, end),
            (Asked::Named(count, name), Asked::Line(end)) => {
                Place::Fixed(backward(end, count, name), end)
            }
            (Asked::Span(count), _) | (Asked::Auto, Asked::Span(count)) => Place::Free(count),
            _ => Place::Free(1),
        }
    }

    /// Finds the lines something that is placed is between. Nothing stands for
    /// the edge of the box.
    fn edges(&self, start: &Value, end: &Value) -> LinePair {
        let asked = (self.read(start, true), self.read(end, false));
        match (asked, self.place(start, end)) {
            ((Asked::Line(start), Asked::Line(end)), _) if start == end => (Some(start), None),
            ((Asked::Line(start), Asked::Auto), _) => (Some(start), None),
            ((Asked::Auto, Asked::Line(end)), _) => (None, Some(end)),
            (_, Place::Fixed(start, end)) => (Some(start), Some(end)),
            (_, Place::Free(_)) => (None, None),
        }
    }
}

/// Which cells are taken while items are placed.
#[derive(Default)]
struct Taken {
    /// The cells by the direction items follow each other last, and first.
    rows: Vec<Vec<bool>>,
}

impl Taken {
    /// Reports whether nothing is in some cells.
    fn is_free(&self, major: Span<i32>, minor: Span<i32>) -> bool {
        major.into_iter().all(|row| {
            self.rows.get(row as usize).is_none_or(|row| {
                minor
                    .clone()
                    .all(|column| !row.get(column as usize).copied().unwrap_or(false))
            })
        })
    }

    /// Takes some cells.
    fn take(&mut self, major: Span<i32>, minor: Span<i32>) {
        if self.rows.len() < major.end as usize {
            self.rows.resize_with(major.end as usize, Vec::new);
        }
        for row in major {
            let row = &mut self.rows[row as usize];
            if row.len() < minor.end as usize {
                row.resize(minor.end as usize, false);
            }
            row[minor.start as usize..minor.end as usize].fill(true);
        }
    }
}

/// Finds places for items. Returns them by row and column, with how many tracks
/// were added before the first explicit ones, and how many there are in all.
fn place_items(
    places: &[(Place, Place)],
    explicit: (i32, i32),
    is_column: bool,
    is_dense: bool,
) -> (Vec<(Span<i32>, Span<i32>)>, (i32, i32), (i32, i32)) {
    let turn = |own: (Place, Place)| if is_column { (own.1, own.0) } else { own };
    let explicit = if is_column {
        (explicit.1, explicit.0)
    } else {
        explicit
    };
    let least = |pick: &dyn Fn(&(Place, Place)) -> Place| {
        let starts = places.iter().map(|own| match pick(&turn(*own)) {
            Place::Fixed(start, _) => start,
            Place::Free(_) => 0,
        });
        starts.min().unwrap_or(0).min(0)
    };
    let (before_major, before_minor) = (-least(&|own| own.0), -least(&|own| own.1));
    let is_free = |place: Place| matches!(place, Place::Free(_));
    let has_free = places.iter().any(|own| is_free(own.0) || is_free(own.1));
    let most = if has_free { MOST } else { 2 * MOST };
    let places: Vec<(Place, Place)> = places
        .iter()
        .map(|own| {
            let shift = |place: Place, by: i32| match place {
                Place::Fixed(start, end) => {
                    Place::Fixed((start + by).min(most), (end + by).min(most + 1))
                }
                free => free,
            };
            let own = turn(*own);
            (shift(own.0, before_major), shift(own.1, before_minor))
        })
        .collect();
    let mut minor_count = explicit.1 + before_minor;
    let mut major_count = explicit.0 + before_major;
    for (major, minor) in &places {
        match minor {
            Place::Fixed(_, end) => minor_count = minor_count.max(*end),
            Place::Free(count) => minor_count = minor_count.max(*count),
        }
        if let Place::Fixed(_, end) = major {
            major_count = major_count.max(*end);
        }
    }
    let minor_count = minor_count.max(1);
    let mut taken = Taken::default();
    let mut made: Vec<Option<(Span<i32>, Span<i32>)>> = vec![None; places.len()];
    for (at, own) in places.iter().enumerate() {
        if let (Place::Fixed(a, b), Place::Fixed(c, d)) = *own {
            if has_free {
                taken.take(a..b, c..d);
            }
            made[at] = Some((a..b, c..d));
        }
    }
    let mut cursors: Vec<(i32, i32)> = Vec::new();
    let mut extra = minor_count;
    for (at, own) in places.iter().enumerate() {
        let (Place::Fixed(a, b), Place::Free(count)) = *own else {
            continue;
        };
        let from = cursors.iter().find(|cursor| cursor.0 == a);
        let mut start = if is_dense {
            0
        } else {
            from.map_or(0, |cursor| cursor.1)
        };
        while !taken.is_free(a..b, start..start + count) {
            start += 1;
        }
        extra = extra.max(start + count);
        cursors.retain(|cursor| cursor.0 != a);
        cursors.push((a, start + count));
        taken.take(a..b, start..start + count);
        made[at] = Some((a..b, start..start + count));
    }
    let minor_count = extra;
    let (mut row, mut column) = (0, 0);
    for (at, own) in places.iter().enumerate() {
        let Place::Free(rows) = own.0 else { continue };
        if is_dense {
            (row, column) = (0, 0);
        }
        match own.1 {
            Place::Fixed(start, end) => {
                if !is_dense && start < column {
                    row += 1;
                }
                column = start;
                while !taken.is_free(row..row + rows, start..end) {
                    row += 1;
                }
                taken.take(row..row + rows, start..end);
                made[at] = Some((row..row + rows, start..end));
            }
            Place::Free(count) => {
                loop {
                    if column + count > minor_count {
                        row += 1;
                        column = 0;
                        continue;
                    }
                    if taken.is_free(row..row + rows, column..column + count) {
                        break;
                    }
                    column += 1;
                }
                taken.take(row..row + rows, column..column + count);
                made[at] = Some((row..row + rows, column..column + count));
            }
        }
    }
    let made: Vec<(Span<i32>, Span<i32>)> = made
        .into_iter()
        .map(|own| {
            let (major, minor) = own.expect("every item has a place");
            if is_column {
                (minor, major)
            } else {
                (major, minor)
            }
        })
        .collect();
    let major_count = made.iter().fold(major_count, |count, own| {
        count.max(if is_column { own.1.end } else { own.0.end })
    });
    let (before, count) = (
        (before_major, before_minor),
        (major_count, extra.max(explicit.1 + before_minor)),
    );
    let used_minor = made.iter().fold(explicit.1 + before_minor, |count, own| {
        count.max(if is_column { own.0.end } else { own.1.end })
    });
    let count = (count.0, used_minor);
    if is_column {
        (made, (before.1, before.0), (count.1, count.0))
    } else {
        (made, before, count)
    }
}

/// Which part of the size of tracks is made larger for items.
#[derive(Clone, Copy, PartialEq)]
enum Step {
    /// The size of those that are as large as their content.
    Intrinsic,
    /// The size of those that ask for the size of content.
    Content,
    /// The size of those that ask for that without broken lines.
    MaxContent,
    /// The limit of those that depend on content.
    Limit,
    /// The limit of those that depend on that without broken lines.
    MaxLimit,
}

impl Sized {
    /// Reports whether its share grows with the room.
    fn is_flex(&self) -> bool {
        matches!(self.track.max, Limit::Flex(_))
    }

    /// Reports whether a step is about it.
    fn is_in(&self, step: Step, given: Given) -> bool {
        let (min, max) = (self.track.min, self.track.max);
        match step {
            Step::Intrinsic => matches!(min, Limit::Min | Limit::Max | Limit::Auto),
            Step::Content => matches!(min, Limit::Min | Limit::Max),
            Step::MaxContent => {
                min == Limit::Max || min == Limit::Auto && matches!(given, Given::Max)
            }
            Step::Limit => {
                matches!(max, Limit::Min | Limit::Max | Limit::Auto | Limit::Fit(_))
            }
            Step::MaxLimit => matches!(max, Limit::Max | Limit::Auto | Limit::Fit(_)),
        }
    }
}

/// Reports whether the room is not a size.
fn is_open(given: Given) -> bool {
    !matches!(given, Given::Size(_))
}

/// Makes the tracks of an item larger by some room, for one step.
fn hand_out(tracks: &mut [Sized], step: Step, given: Given, room: Len, is_flex: bool) {
    if room <= Len::ZERO {
        return;
    }
    let chosen: Vec<usize> = (0..tracks.len())
        .filter(|at| tracks[*at].is_in(step, given) && (!is_flex || tracks[*at].is_flex()))
        .collect();
    if chosen.is_empty() {
        return;
    }
    let is_base = matches!(step, Step::Intrinsic | Step::Content | Step::MaxContent);
    let mut more = vec![Len::ZERO; tracks.len()];
    let mut left = room.0;
    if is_flex {
        let sum: f64 = chosen.iter().map(|at| share_of(&tracks[*at])).sum();
        let mut given = 0.0;
        let mut used = 0;
        for at in &chosen {
            given += if sum > 0.0 {
                share_of(&tracks[*at]) / sum
            } else {
                1.0 / chosen.len() as f64
            };
            let end = (f64::from(room.0) * given).round() as i32;
            more[*at] = Len(end - used);
            used = end;
        }
        left = 0;
    }
    let top = |own: &Sized| {
        let limit = if is_base || !own.is_growing {
            own.limit
        } else {
            None
        };
        match own.track.max {
            Limit::Fit(most) => Some(limit.unwrap_or(most.max(own.base)).min(most.max(own.base))),
            _ => limit,
        }
    };
    let start = |own: &Sized| {
        if is_base {
            own.base
        } else {
            own.limit.unwrap_or(own.base)
        }
    };
    let mut open = chosen.clone();
    while left > 0 && !open.is_empty() {
        let part = left / open.len() as i32;
        let mut rest = left % open.len() as i32;
        let mut next = Vec::with_capacity(open.len());
        for at in &open {
            let own = part + i32::from(rest > 0);
            rest -= 1;
            let room =
                top(&tracks[*at]).map(|top| (top - start(&tracks[*at]) - more[*at]).0.max(0));
            let taken = room.map_or(own, |room| own.min(room));
            more[*at] += Len(taken);
            left -= taken;
            if taken == own && own > 0 {
                next.push(*at);
            }
        }
        if next.is_empty() {
            break;
        }
        open = next;
    }
    if left > 0 {
        let beyond: Vec<usize> = chosen
            .iter()
            .copied()
            .filter(|at| {
                let max = tracks[*at].track.max;
                match step {
                    Step::Intrinsic | Step::Content => !matches!(max, Limit::Fixed(_)),
                    Step::MaxContent => matches!(max, Limit::Max | Limit::Auto | Limit::Fit(_)),
                    _ => true,
                }
            })
            .collect();
        let beyond = if beyond.is_empty() { chosen } else { beyond };
        let part = left / beyond.len() as i32;
        let mut rest = left % beyond.len() as i32;
        for at in beyond {
            more[at] += Len(part + i32::from(rest > 0));
            rest -= 1;
        }
    }
    for (track, more) in tracks.iter_mut().zip(more) {
        track.planned = track.planned.max(more);
    }
}

/// Returns the share of the room a track asks for.
fn share_of(track: &Sized) -> f64 {
    match track.track.max {
        Limit::Flex(share) => share,
        _ => 0.0,
    }
}

/// Returns the size of some tracks together with the gaps between them if it
/// does not depend on anything else.
fn fixed_size(tracks: &[Track], gap: Len) -> Option<Len> {
    let is_fixed = |track: &Track| matches!((track.min, track.max), (Limit::Fixed(min), Limit::Fixed(max)) if min >= max);
    let all = tracks.iter().all(is_fixed);
    all.then(|| most_of(tracks.iter(), gap, false)).flatten()
}

/// Returns the largest size of some tracks together with the gaps between them,
/// if all are limited by a length. Whether `fit-content()` is such a limit is
/// told by `counts_fit`.
fn most_of<'a>(tracks: impl Iterator<Item = &'a Track>, gap: Len, counts_fit: bool) -> Option<Len> {
    let all = tracks.enumerate().try_fold(Len::ZERO, |sum, (at, track)| {
        let own = match track.max {
            Limit::Fixed(own) => own,
            Limit::Fit(own) if counts_fit => own,
            _ => return None,
        };
        Some(sum + own + if at > 0 { gap } else { Len::ZERO })
    });
    all.map(Len::or_zero)
}

/// Makes tracks larger for all items over the same number of tracks.
fn fit_items(tracks: &mut [Sized], items: &[&Need], given: Given, gap: Len, is_flex: bool) {
    let steps = [
        Step::Intrinsic,
        Step::Content,
        Step::MaxContent,
        Step::Limit,
        Step::MaxLimit,
    ];
    for step in steps {
        if is_flex && matches!(step, Step::Limit | Step::MaxLimit) {
            continue;
        }
        for item in items {
            let own = &mut tracks[item.span.clone()];
            if !own
                .iter()
                .any(|track| track.is_in(step, given) && (!is_flex || track.is_flex()))
            {
                continue;
            }
            let is_base = matches!(step, Step::Intrinsic | Step::Content | Step::MaxContent);
            let used: Len = own
                .iter()
                .map(|track| {
                    if is_base {
                        track.base
                    } else {
                        track.limit.unwrap_or(track.base)
                    }
                })
                .sum();
            let gaps = Len(gap.0 * (own.len() as i32 - 1));
            let limit = most_of(own.iter().map(|track| &track.track), gap, true);
            let limited = |size: Len| limit.map_or(size, |limit| size.min(limit)).max(item.least);
            let has_max = own.iter().any(|track| track.track.min == Limit::Max);
            let wanted = match step {
                Step::Intrinsic if is_open(given) => limited(item.min),
                Step::Intrinsic => item.least,
                Step::Content | Step::Limit => item.min,
                Step::MaxContent if !has_max => limited(item.max),
                Step::MaxContent | Step::MaxLimit => item.max,
            };
            hand_out(own, step, given, wanted - gaps - used, is_flex);
        }
        for track in tracks.iter_mut() {
            let more = std::mem::take(&mut track.planned);
            match step {
                Step::Intrinsic | Step::Content | Step::MaxContent => {
                    track.base += more;
                    track.limit = track.limit.map(|limit| limit.max(track.base));
                    track.is_growing = false;
                }
                Step::Limit | Step::MaxLimit => {
                    if more > Len::ZERO {
                        if track.limit.is_none() && step == Step::Limit {
                            track.is_growing = true;
                        }
                        track.limit = Some(track.limit.unwrap_or(track.base) + more);
                    } else if track.limit.is_none()
                        && items.iter().any(|item| {
                            let at = item.span.clone();
                            at.into_iter().any(|own| own == usize::MAX)
                        })
                    {
                        track.limit = Some(track.base);
                    }
                }
            }
        }
        if step == Step::Limit {
            for item in items {
                for track in &mut tracks[item.span.clone()] {
                    if track.limit.is_none() && track.is_in(Step::Limit, given) {
                        track.limit = Some(track.base);
                        track.is_growing = true;
                    }
                }
            }
        }
    }
    for track in tracks {
        track.is_growing = false;
    }
}

/// Finds the size of a share of the room so that some tracks fill it.
fn find_share(tracks: &[Sized], room: Len) -> f64 {
    let mut fixed: Vec<bool> = tracks.iter().map(|track| !track.is_flex()).collect();
    loop {
        let used: Len = tracks
            .iter()
            .zip(&fixed)
            .filter(|(_, fixed)| **fixed)
            .map(|(track, _)| track.base)
            .sum();
        let sum: f64 = tracks
            .iter()
            .zip(&fixed)
            .filter(|(_, fixed)| !**fixed)
            .map(|(track, _)| share_of(track))
            .sum();
        let own = (room - used).to_f64() / sum.max(1.0);
        let mut has_changed = false;
        for (track, fixed) in tracks.iter().zip(&mut fixed) {
            if !*fixed && own * share_of(track) < track.base.to_f64() {
                *fixed = true;
                has_changed = true;
            }
        }
        if !has_changed {
            return own.max(0.0);
        }
    }
}

/// Finds the sizes of tracks. `least` and `most` limit their sum.
fn size_tracks(
    tracks: &[Track],
    items: &[Need],
    given: Given,
    gap: Len,
    limits: (Len, Option<Len>),
    stretches: bool,
) -> Vec<Len> {
    let mut sized: Vec<Sized> = tracks
        .iter()
        .map(|track| {
            let base = match track.min {
                Limit::Fixed(own) => own,
                _ => Len::ZERO,
            };
            let limit = match track.max {
                Limit::Fixed(own) => Some(own.max(base)),
                Limit::Flex(_) => Some(base),
                _ => None,
            };
            Sized {
                track: *track,
                base,
                limit,
                is_growing: false,
                planned: Len::ZERO,
            }
        })
        .collect();
    let crosses_flex = |need: &Need| sized[need.span.clone()].iter().any(Sized::is_flex);
    let (flexible, mut plain): (Vec<&Need>, Vec<&Need>) =
        items.iter().partition(|need| crosses_flex(need));
    plain.sort_by_key(|need| need.span.len());
    for group in plain.chunk_by(|one, other| one.span.len() == other.span.len()) {
        fit_items(&mut sized, group, given, gap, false);
    }
    if !flexible.is_empty() {
        fit_items(&mut sized, &flexible, given, gap, true);
    }
    for track in &mut sized {
        if track.limit.is_none() {
            track.limit = Some(track.base);
        }
        if let Limit::Fit(most) = track.track.max {
            let limit = track.limit.expect("it was set").min(most);
            track.limit = Some(limit.max(track.base));
        }
    }
    let gaps = Len(gap.0 * (tracks.len() as i32 - 1).max(0));
    let sum = |sized: &[Sized]| sized.iter().map(|track| track.base).sum::<Len>() + gaps;
    let grow = |sized: &mut [Sized], room: Len| {
        let mut left = room.0;
        while left > 0 {
            let open: Vec<usize> = (0..sized.len())
                .filter(|at| {
                    sized[*at]
                        .limit
                        .is_some_and(|limit| limit > sized[*at].base)
                })
                .collect();
            if open.is_empty() {
                break;
            }
            let part = left / open.len() as i32;
            let mut rest = left % open.len() as i32;
            for at in open {
                let own = part + i32::from(rest > 0);
                rest -= 1;
                let limit = sized[at].limit.expect("it has one");
                let taken = own.min((limit - sized[at].base).0);
                sized[at].base += Len(taken);
                left -= taken;
            }
        }
    };
    match given {
        Given::Size(room) => {
            let left = room - sum(&sized);
            grow(&mut sized, left);
        }
        Given::Max => {
            for track in &mut sized {
                track.base = track.base.max(track.limit.expect("it was set"));
            }
        }
        Given::Min => {}
    }
    if let (true, Some(most)) = (is_open(given), limits.1)
        && sum(&sized) > most
        && given == Given::Max
        && tracks
            .iter()
            .any(|track| matches!(track.max, Limit::Flex(_)))
    {
        for (track, own) in sized.iter_mut().zip(size_tracks(
            tracks,
            items,
            Given::Size(most),
            gap,
            (Len::ZERO, None),
            false,
        )) {
            track.base = own;
        }
    }
    if sized.iter().any(Sized::is_flex) {
        let share = match given {
            Given::Size(room) => find_share(&sized, room - gaps),
            Given::Min => 0.0,
            Given::Max => {
                let own = sized.iter().filter(|track| track.is_flex()).map(|track| {
                    let base = track.base.to_f64();
                    let share = share_of(track);
                    if share > 1.0 { base / share } else { base }
                });
                let own = own.fold(0.0, f64::max);
                let from_items = flexible.iter().map(|need| {
                    let gaps = Len(gap.0 * (need.span.len() as i32 - 1));
                    find_share(&sized[need.span.clone()], need.max - gaps)
                });
                from_items.fold(own, f64::max)
            }
        };
        let apply = |sized: &[Sized], share: f64| -> Vec<Len> {
            let mut given = 0.0;
            let mut used = Len::ZERO;
            sized
                .iter()
                .map(|track| {
                    if !track.is_flex() {
                        return track.base;
                    }
                    let own = share * share_of(track);
                    if own < track.base.to_f64() {
                        return track.base;
                    }
                    given += own;
                    let size = Len::px((given * 64.0).round() / 64.0) - used;
                    used += size;
                    size
                })
                .collect()
        };
        let mut sizes = apply(&sized, share);
        let whole = sizes.iter().copied().sum::<Len>() + gaps;
        if is_open(given) {
            let target = if whole < limits.0 {
                Some(limits.0)
            } else {
                limits.1.filter(|most| whole > *most)
            };
            if let Some(target) = target {
                sizes = apply(&sized, find_share(&sized, target - gaps));
            }
        }
        for (track, size) in sized.iter_mut().zip(sizes) {
            track.base = size;
        }
    }
    if stretches {
        let room = match given {
            Given::Size(room) => room,
            _ => limits.0,
        };
        let left = room - sum(&sized);
        let open: Vec<usize> = (0..sized.len())
            .filter(|at| matches!(sized[*at].track.max, Limit::Auto))
            .collect();
        if left > Len::ZERO && !open.is_empty() {
            let count = open.len() as i32;
            let mut rest = left.0 % count;
            for at in open {
                sized[at].base += Len(left.0 / count + i32::from(rest > 0));
                rest -= 1;
            }
        }
    }
    sized.into_iter().map(|track| track.base).collect()
}

/// Something placed that is in a grid, with the lines it is between.
struct PlacedOut {
    /// Its box.
    id: BoxId,
    /// The lines between columns.
    columns: LinePair,
    /// The lines between rows.
    rows: LinePair,
}

/// The rows and columns of a grid with its items.
struct Plan {
    /// The items.
    items: Vec<Item>,
    /// What is placed further out.
    outs: Vec<PlacedOut>,
    /// The columns.
    columns: Vec<Track>,
    /// The rows.
    rows: Vec<Track>,
    /// The columns without items that are gone.
    gone_columns: Vec<bool>,
    /// The rows.
    gone_rows: Vec<bool>,
    /// The names of the lines of columns and rows, if any has one.
    names: Logical<Vec<Vec<Atom>>>,
}

/// The base lines the items of a grid are aligned by in its rows.
struct Aligned {
    /// That of each item, if it is aligned by it.
    own: Vec<Option<Baseline>>,
    /// Those that are shared in each row, also with grids that borrow it.
    shared: SharedLines,
}

/// An item that borrows rows, as a grid of its own.
struct Inside {
    /// Its items and tracks, with the rows it borrows.
    plan: Plan,
    /// Its columns.
    columns: Tracks,
    /// The space between its columns and rows.
    gaps: Logical,
    /// The room it takes before and after its rows.
    edges: (Len, Len),
}

/// The rows of a grid once they have sizes.
struct Rows {
    /// The grid with other rows than were asked for, if their number changed
    /// once the height was known.
    plan: Option<Plan>,
    /// The columns.
    columns: Tracks,
    /// The rows.
    rows: Tracks,
    /// The base lines items are aligned by in the rows.
    aligned: Aligned,
    /// How high the grid is with its borders.
    block: Len,
    /// Whether the rows are those of the grid around it.
    is_lent: bool,
}

/// Returns the size of a track that no list asks for.
fn implicit(style: &Style, property: Property, at: i32, count: i32, whole: Option<Len>) -> Track {
    let items = style.get(property).items();
    if items.is_empty() {
        return Track::AUTO;
    }
    let length = items.len() as i32;
    let number = if at < 0 {
        at.rem_euclid(length)
    } else {
        (at - count).rem_euclid(length)
    };
    read_track(&items[number as usize], whole)
}

impl Engine<'_> {
    /// Finds the rows, columns and places of the items of a grid. `room` is the
    /// size of its content where that is known, or the smallest it can be.
    fn grid_plan(
        &self,
        id: BoxId,
        content: Logical<Option<Len>>,
        room: Logical<Option<(Len, bool)>>,
        gaps: Logical,
    ) -> Plan {
        let style = self.style(id);
        let axes = self.axes(id);
        let borrowed = self.borrowed(id);
        let lanes = self.lanes_axis(id);
        let template = |property: Property, lent: &Option<Lent>, whole, room, gap| {
            let value = style.get(property);
            let is_column = property == Property::GRID_TEMPLATE_COLUMNS;
            if lanes == Some(!is_column) {
                return Template::read(&Word::NONE.into(), None, None, gap, &|_, _| None);
            }
            let Some(lent) = lent else {
                let guess = |own: &Template, around: (&[Track], &[Track])| {
                    lanes?;
                    let sizes =
                        self.repeated_sizes(id, own, around, is_column, content.inline, gaps);
                    Some(sizes)
                };
                return Template::read(value, whole, room, gap, &guess);
            };
            let own = own_names(value, Some(lent.lines.len()));
            let lines = lent.lines.iter().zip(own).map(|(lent, own)| {
                let mut names = lent.clone();
                names.extend(own);
                names
            });
            Template {
                tracks: vec![Track::AUTO; lent.lines.len() - 1],
                lines: lines.collect(),
                fitting: 0..0,
            }
        };
        let columns = template(
            Property::GRID_TEMPLATE_COLUMNS,
            &borrowed.inline,
            content.inline,
            room.inline,
            gaps.inline,
        );
        let rows = template(
            Property::GRID_TEMPLATE_ROWS,
            &borrowed.block,
            content.block,
            room.block,
            gaps.block,
        );
        let areas = Areas::read(style.get(Property::GRID_TEMPLATE_AREAS));
        let limit = |lent: &Option<Lent>| lent.as_ref().map(|lent| lent.lines.len() as i32 - 1);
        let limits = (limit(&borrowed.block), limit(&borrowed.inline));
        let clip = |own: &Span<i32>, limit: Option<i32>| {
            let limit = limit.unwrap_or(i32::MAX);
            own.start.min(limit)..own.end.min(limit)
        };
        let row_areas = areas.all.iter();
        let row_areas = row_areas.map(|own| (own.0, clip(&own.1, limits.0)));
        let row_areas = row_areas.filter(|own| !own.1.is_empty()).collect();
        let column_areas = areas.all.iter();
        let column_areas = column_areas.map(|own| (own.0, clip(&own.2, limits.1)));
        let column_areas = column_areas.filter(|own| !own.1.is_empty()).collect();
        let row_lines = Lines {
            names: &rows.lines,
            areas: row_areas,
            count: limits.0.unwrap_or(rows.tracks.len().max(areas.rows) as i32),
        };
        let column_lines = Lines {
            names: &columns.lines,
            areas: column_areas,
            count: limits
                .1
                .unwrap_or(columns.tracks.len().max(areas.columns) as i32),
        };
        let (children, mut outs) = self.ordered_items(id);
        if self.tree[id].is(flag::HOLDS_OUT | flag::HOLDS_FIXED) {
            self.held_below(id, id, &mut outs);
        }
        let clamp = |start: i32, end: i32, limit: Option<i32>| match limit {
            Some(limit) => {
                let start = start.clamp(0, limit - 1);
                (start, end.clamp(start + 1, limit))
            }
            None => (start, end),
        };
        let places: Vec<(Place, Place)> = children
            .iter()
            .map(|child| {
                let own = self.style(*child);
                let settle = |place: Place, limit: Option<i32>, is_column: bool| {
                    let place = match place {
                        Place::Free(1) => {
                            Place::Free(self.subgrid_span(*child, is_column, axes).unwrap_or(1))
                        }
                        other => other,
                    };
                    match place {
                        Place::Fixed(start, end) => {
                            let (start, end) = clamp(start, end, limit);
                            Place::Fixed(start, end)
                        }
                        Place::Free(count) => {
                            Place::Free(limit.map_or(count, |limit| count.min(limit)))
                        }
                    }
                };
                let row = row_lines.place(
                    own.get(Property::GRID_ROW_START),
                    own.get(Property::GRID_ROW_END),
                );
                let column = column_lines.place(
                    own.get(Property::GRID_COLUMN_START),
                    own.get(Property::GRID_COLUMN_END),
                );
                (settle(row, limits.0, false), settle(column, limits.1, true))
            })
            .collect();
        let flow = style.get(Property::GRID_AUTO_FLOW).items();
        let has = |word: Word| flow.iter().any(|item| item.is(word));
        let explicit = (row_lines.count, column_lines.count);
        let (mut made, mut before, mut count) = match lanes {
            Some(is_column) => lanes::place_items(&places, explicit, is_column),
            None => place_items(&places, explicit, has(Word::COLUMN), has(Word::DENSE)),
        };
        for (rows, columns) in &mut made {
            let (start, end) = clamp(rows.start, rows.end, limits.0);
            *rows = start..end;
            let (start, end) = clamp(columns.start, columns.end, limits.1);
            *columns = start..end;
        }
        if let Some(limit) = limits.0 {
            (before.0, count.0) = (0, limit);
        }
        if let Some(limit) = limits.1 {
            (before.1, count.1) = (0, limit);
        }
        let is_free = |own: &(Place, Place)| {
            let place = if lanes == Some(true) { own.1 } else { own.0 };
            lanes.is_some() && matches!(place, Place::Free(_))
        };
        let items: Vec<Item> = children
            .iter()
            .zip(made.into_iter().zip(&places))
            .map(|(id, ((rows, columns), place))| Item {
                id: *id,
                rows: rows.start as usize..rows.end as usize,
                columns: columns.start as usize..columns.end as usize,
                is_free: is_free(place),
            })
            .collect();
        for item in &items {
            let sides = [
                (true, &item.columns, &column_lines, before.1, gaps.inline),
                (false, &item.rows, &row_lines, before.0, gaps.block),
            ];
            for (is_column, span, lines, before, gap) in sides {
                if !self.is_subgrid(item.id, is_column, axes) {
                    continue;
                }
                let mut names = if item.is_free {
                    vec![Vec::new(); span.len() + 1]
                } else {
                    lines.names_between(span.start as i32 - before, span.end as i32 - before)
                };
                let own = self.axes(item.id);
                if axes.is_against(own, is_column) {
                    names.reverse();
                }
                let tracks = self
                    .lent_to(item.id, is_column, axes)
                    .filter(|old| old.lines == names && old.gap == gap)
                    .map_or((Vec::new(), Vec::new()), |old| (old.tracks, old.shared));
                let (tracks, shared) = tracks;
                let lent = Lent {
                    lines: names,
                    gap,
                    tracks,
                    shared,
                };
                self.lend(item.id, is_column == own.is_parallel(axes), Some(lent));
            }
        }
        let real = |(start, end): LinePair, before: i32, count: i32| {
            let real = |line: Option<i32>| {
                line.map(|line| line + before)
                    .filter(|line| (0..=count).contains(line))
            };
            (real(start), real(end))
        };
        let outs = outs
            .into_iter()
            .map(|id| {
                let own = self.style(id);
                let rows = row_lines.edges(
                    own.get(Property::GRID_ROW_START),
                    own.get(Property::GRID_ROW_END),
                );
                let columns = column_lines.edges(
                    own.get(Property::GRID_COLUMN_START),
                    own.get(Property::GRID_COLUMN_END),
                );
                let none = (None, None);
                PlacedOut {
                    id,
                    columns: if lanes == Some(false) {
                        none
                    } else {
                        real(columns, before.1, count.1)
                    },
                    rows: if lanes == Some(true) {
                        none
                    } else {
                        real(rows, before.0, count.0)
                    },
                }
            })
            .collect();
        let fill = |template: &Template,
                    property: Property,
                    explicit: i32,
                    before: i32,
                    count: i32,
                    whole: Option<Len>| {
            (0..count)
                .map(|at| {
                    let at = at - before;
                    let own = usize::try_from(at)
                        .ok()
                        .and_then(|at| template.tracks.get(at));
                    own.copied().unwrap_or_else(|| {
                        let count = if at < 0 {
                            explicit
                        } else {
                            template.tracks.len() as i32
                        };
                        implicit(style, property, at, count, whole)
                    })
                })
                .collect::<Vec<Track>>()
        };
        let column_tracks = fill(
            &columns,
            Property::GRID_AUTO_COLUMNS,
            explicit.1,
            before.1,
            count.1,
            content.inline,
        );
        let row_tracks = fill(
            &rows,
            Property::GRID_AUTO_ROWS,
            explicit.0,
            before.0,
            count.0,
            content.block,
        );
        let gone =
            |template: &Template, before: i32, spans: &dyn Fn(&Item) -> Span<usize>, count| {
                let fitting = template.fitting.clone();
                if let Some(is_column) = lanes {
                    let before = before as usize;
                    let fitting = fitting.start + before..fitting.end + before;
                    return lanes::find_gone(&items, fitting, count, is_column);
                }
                let mut gone = vec![false; count];
                for at in template.fitting.clone() {
                    let at = at + before as usize;
                    gone[at] = !items.iter().any(|item| spans(item).contains(&at));
                }
                gone
            };
        let gone_columns = gone(
            &columns,
            before.1,
            &|item| item.columns.clone(),
            column_tracks.len(),
        );
        let gone_rows = gone(&rows, before.0, &|item| item.rows.clone(), row_tracks.len());
        let clear = |tracks: Vec<Track>, gone: &[bool]| {
            tracks
                .into_iter()
                .zip(gone)
                .map(|(track, gone)| {
                    if *gone {
                        Track {
                            min: Limit::Fixed(Len::ZERO),
                            max: Limit::Fixed(Len::ZERO),
                        }
                    } else {
                        track
                    }
                })
                .collect()
        };
        let names = |template: &Template, before: i32, count: i32| {
            if template.lines.iter().all(Vec::is_empty) {
                return Vec::new();
            }
            let mut names = vec![Vec::new(); before as usize];
            names.extend(template.lines.iter().cloned());
            names.resize(count as usize + 1, Vec::new());
            names
        };
        Plan {
            names: Logical::new(
                names(&columns, before.1, count.1),
                names(&rows, before.0, count.0),
            ),
            columns: clear(column_tracks, &gone_columns),
            rows: clear(row_tracks, &gone_rows),
            items,
            outs,
            gone_columns,
            gone_rows,
        }
    }

    /// Adds the placed boxes further down than the children of `from` that the
    /// grid `id` holds.
    fn held_below(&self, id: BoxId, from: BoxId, out: &mut Vec<BoxId>) {
        for child in &self.tree[from].children {
            let is_out = self.tree[*child].is(flag::OUT);
            if is_out && from != id && self.tree.holder(*child) == id {
                out.push(*child);
            }
            self.held_below(id, *child, out);
        }
    }

    /// Returns the space between columns and between rows.
    fn grid_gaps(&self, id: BoxId, content: Logical<Option<Len>>) -> Logical {
        let style = self.style(id);
        let borrowed = self.borrowed(id);
        let pick = |property: Property, lent: Option<Lent>, whole: Option<Len>| {
            let value = style.get(property);
            match lent {
                Some(lent) if value.is(Word::NORMAL) => lent.gap,
                _ => gap(value, whole),
            }
        };
        Logical::new(
            pick(Property::COLUMN_GAP, borrowed.inline, content.inline),
            pick(Property::ROW_GAP, borrowed.block, content.block),
        )
    }

    /// Returns what the items of a grid need from its columns. The items of
    /// grids that borrow columns stand in for those grids. The rows are given
    /// if they are known.
    fn column_needs(
        &self,
        id: BoxId,
        plan: &Plan,
        axes: Axes,
        around: Logical,
        rows: Option<&Tracks>,
    ) -> Vec<Need> {
        let shims = self.column_shims(id, plan, axes, None);
        let shims = shims.into_iter().map(|(_, shim)| shim);
        let items = plan.items.iter().zip(shims);
        let spreads = |item: &Item| self.spreads(id, item.id, true);
        gather(plan, true, items, spreads, |item, shim| {
            self.column_needs_of(id, item, plan, (around, shim), rows)
        })
    }

    /// Reports whether what is in an item that borrows the columns, with
    /// `is_column`, or rows of a grid counts for all of those. That is so unless
    /// the grid itself borrows them.
    fn spreads(&self, id: BoxId, item: BoxId, is_column: bool) -> bool {
        let around = self.axes(self.tree[id].parent);
        self.is_subgrid(item, is_column, self.axes(id)) && !self.is_subgrid(id, is_column, around)
    }

    /// Returns what an item of a grid needs from its columns. `gaps` is the
    /// space between those and the rows, and `shim` how far the item is moved
    /// to align it by its base line.
    fn column_needs_of(
        &self,
        id: BoxId,
        item: &Item,
        plan: &Plan,
        (around, shim): (Logical, Len),
        rows: Option<&Tracks>,
    ) -> Vec<Need> {
        let axes = self.axes(id);
        let gap = around.inline;
        if let Some(rows) = rows
            && self.is_subgrid(item.id, false, axes)
        {
            self.lend_tracks(id, item, false, rows, (around.block, Len::ZERO), &[]);
        }
        if !self.is_subgrid(item.id, true, axes) {
            let tall = match rows {
                Some(rows) => Some(rows.area(&item.rows).1),
                None => most_of(plan.rows[item.rows.clone()].iter(), around.block, false),
            };
            let span = (&plan.columns[..], gap);
            return vec![self.column_need(id, item, axes, span, (tall, shim))];
        }
        let own_axes = self.axes(item.id);
        let tall = rows.map(|rows| rows.area(&item.rows).1);
        let area = Logical::new(None, tall);
        if !own_axes.is_parallel(axes) {
            return self.turned_needs(id, item, plan, true, area, gap);
        }
        let none = Logical::new(None, None);
        let gaps = self.grid_gaps(item.id, none);
        let space = self.area_space(id, item.id, axes, area);
        let frame = self.frame(item.id, None);
        let height = self.known_block(item.id, &space, &frame);
        let height = height.map(|height| (height - frame.block()).or_zero());
        let content = Logical::new(None, height);
        let room = Logical::new(None, height.map(|height| (height, false)));
        let mut inner = self.grid_plan(item.id, content, room, gaps);
        inner.columns = plan.columns[item.columns.clone()].to_vec();
        let is_turned = axes.is_against(own_axes, true);
        if is_turned {
            inner.columns.reverse();
        }
        if self.is_subgrid(item.id, false, axes) {
            inner.rows = plan.rows[item.rows.clone()].to_vec();
        }
        let rows = self.known_rows(item.id, &inner, gaps.block, height);
        let mut needs = self.column_needs(item.id, &inner, own_axes, gaps, rows.as_ref());
        if rows.is_none() && self.is_row_led(item.id, &inner) {
            let rows = self.guessed_rows(item.id, &inner, gaps, height, &needs);
            needs = self.column_needs(item.id, &inner, own_axes, gaps, Some(&rows));
        }
        if is_turned {
            turn_needs(&mut needs, item.columns.len());
        }
        let edges = self.subgrid_edges(item.id, true, axes, None);
        borrowed_needs(needs, &item.columns, edges, gaps.inline - gap, item.is_free).collect()
    }

    /// Returns what an item that borrows columns, with `is_column`, or rows, and
    /// whose lines run the other way needs from them. `area` is the size of its
    /// place as far as it is known, and `gap` the space between the tracks.
    fn turned_needs(
        &self,
        id: BoxId,
        item: &Item,
        plan: &Plan,
        is_column: bool,
        area: Logical<Option<Len>>,
        gap: Len,
    ) -> Vec<Need> {
        let axes = self.axes(id);
        let own_axes = self.axes(item.id);
        let (tracks, span) = if is_column {
            (&plan.columns, &item.columns)
        } else {
            (&plan.rows, &item.rows)
        };
        let mut lent = tracks[span.clone()].to_vec();
        let is_against = axes.is_against(own_axes, is_column);
        if is_against {
            lent.reverse();
        }
        let space = self.area_space(id, item.id, axes, area);
        let frame = self.frame(item.id, area.inline);
        let edges = self.subgrid_edges(item.id, is_column, axes, area.inline);
        let (mut needs, own_gap) = if is_column {
            let width = self.inline_size(item.id, &space, &frame) - frame.inline();
            let width = width.or_zero();
            let content = Logical::new(Some(width), None);
            let gaps = self.grid_gaps(item.id, content);
            let room = Logical::new(Some((width, false)), None);
            let mut inner = self.grid_plan(item.id, content, room, gaps);
            inner.rows = lent;
            let columns = self.grid_columns(item.id, &inner, width, gaps, None);
            let aligned = self.row_baselines(item.id, &inner, &columns, gaps);
            let needs = self.row_needs(item.id, &inner, &columns, gaps, &aligned);
            (needs, gaps.block)
        } else {
            let height = self.known_block(item.id, &space, &frame);
            let height = height.map(|height| (height - frame.block()).or_zero());
            let content = Logical::new(None, height);
            let gaps = self.grid_gaps(item.id, content);
            let room = Logical::new(None, height.map(|height| (height, false)));
            let mut inner = self.grid_plan(item.id, content, room, gaps);
            inner.columns = lent;
            let rows = self.known_rows(item.id, &inner, gaps.block, height);
            let mut needs = self.column_needs(item.id, &inner, own_axes, gaps, rows.as_ref());
            if rows.is_none() && self.is_row_led(item.id, &inner) {
                let rows = self.guessed_rows(item.id, &inner, gaps, height, &needs);
                needs = self.column_needs(item.id, &inner, own_axes, gaps, Some(&rows));
            }
            (needs, gaps.inline)
        };
        if is_against {
            turn_needs(&mut needs, span.len());
        }
        borrowed_needs(needs, span, edges, own_gap - gap, item.is_free).collect()
    }

    /// Returns the side each item is aligned at by its base line along columns,
    /// and how far it is moved from there. The columns may not be sized yet.
    fn column_shims(
        &self,
        id: BoxId,
        plan: &Plan,
        axes: Axes,
        columns: Option<&Tracks>,
    ) -> Vec<(Option<bool>, Len)> {
        let line = |item: &Item| {
            let place = self.item_places(id, item.id).inline;
            let tracks = &plan.columns[item.columns.clone()];
            if place.word != Word::BASELINE
                || self.is_subgrid(item.id, true, axes)
                || self.is_cyclic(item.id, axes, true, tracks)
            {
                return None;
            }
            let gap = self.grid_gaps(id, Logical::new(None, None)).inline;
            let base = columns.map(|columns| columns.area(&item.columns).1);
            let base = base.or_else(|| fixed_size(tracks, gap));
            let margins = self.margins(item.id, axes, base);
            let (before, after) = if axes.is_reversed {
                (margins.right?, margins.left?)
            } else {
                (margins.left?, margins.right?)
            };
            let room = self.area_space(id, item.id, axes, Logical::new(base, None));
            let fragment = self.layout(item.id, &room);
            let is_far = axes.is_rising != axes.is_reversed;
            let mut own = self.item_baseline(id, &fragment, false, is_far, place.is_last);
            own.line += if own.is_end { after } else { before };
            Some(own)
        };
        let lines: Vec<Option<Baseline>> = plan.items.iter().map(line).collect();
        if lines.iter().all(Option::is_none) {
            return vec![(None, Len::ZERO); lines.len()];
        }
        let spans = || plan.items.iter().map(|item| &item.columns);
        let shared = shared_lines(spans(), &lines, plan.columns.len());
        spans()
            .zip(&lines)
            .map(|(span, line)| {
                let shim = line.map(|line| shim_of(&shared, span, line));
                (line.map(|line| line.is_end), shim.unwrap_or_default())
            })
            .collect()
    }

    /// Returns the borders and paddings of an item along or across the lines of
    /// the box around it.
    fn frame_along(&self, item: BoxId, axes: Axes, is_inline: bool, base: Option<Len>) -> Len {
        let frame = self.frame(item, base);
        if self.axes(item).is_parallel(axes) == is_inline {
            frame.inline()
        } else {
            frame.block()
        }
    }

    /// Returns the smallest size with margins an item asks of its columns, with
    /// `is_column`, or rows, which depends on what they are. `span` has them
    /// with the gap between them, and `whole` is the size with margins the
    /// item has if its content decides. That has `shim`, by which the item is
    /// moved to align it by its base line.
    fn smallest(
        &self,
        id: BoxId,
        axes: Axes,
        is_column: bool,
        base: Option<Len>,
        (span, gap): (&[Track], Len),
        (whole, shim): (Len, Len),
    ) -> Len {
        let style = self.style(id);
        let (along, across) = size_names(axes);
        let (size, least, _) = if is_column { along } else { across };
        let is_filling = |value: &Value| {
            matches!(
                value,
                Value::Word(Word::AUTO | Word::STRETCH | Word::WEBKIT_FILL_AVAILABLE)
            )
        };
        if !is_filling(style.get(size)) && !style.get(size).has_percent() {
            return whole;
        }
        let margins = self.plain_margins(id, axes, base);
        let margins = if is_column {
            margins.inline() + shim
        } else {
            margins.block() + shim
        };
        let frame = self.frame_along(id, axes, is_column, base);
        let least = style.get(least);
        if !least.is(Word::AUTO) {
            return match least {
                Value::Word(Word::MIN_CONTENT | Word::MAX_CONTENT | Word::FIT_CONTENT) => whole,
                _ => {
                    let given = length(least, None).unwrap_or_default();
                    margins + self.with_frame(id, given, frame)
                }
            };
        }
        let is_flexible = span.iter().any(|track| matches!(track.max, Limit::Flex(_)));
        let has_auto = span.iter().any(|track| matches!(track.min, Limit::Auto));
        if self.scrolls_along(id, size) || !has_auto || is_flexible && span.len() > 1 {
            return margins + frame;
        }
        let limit = most_of(span.iter(), gap, false);
        limit.map_or(whole, |limit| whole.min(limit.max(margins + frame)))
    }

    /// Returns an item that borrows rows as a grid of its own, for columns of a
    /// width.
    fn inside_rows(&self, item: &Item, axes: Axes, plan: &Plan, width: Len) -> Inside {
        let edges = self.subgrid_edges(item.id, false, axes, Some(width));
        let across = self.subgrid_edges(item.id, true, axes, Some(width));
        let width = (width - across.0 - across.1).or_zero();
        let content = Logical::new(Some(width), None);
        let gaps = self.grid_gaps(item.id, content);
        let room = Logical::new(Some((width, false)), None);
        let mut inner = self.grid_plan(item.id, content, room, gaps);
        inner.rows = plan.rows[item.rows.clone()].to_vec();
        let columns = self.grid_columns(item.id, &inner, width, gaps, None);
        Inside {
            plan: inner,
            columns,
            gaps,
            edges,
        }
    }

    /// Returns the base lines the items of a grid are aligned by in its rows,
    /// with its columns sized. Grids that borrow columns are lent them.
    fn row_baselines(&self, id: BoxId, plan: &Plan, columns: &Tracks, gaps: Logical) -> Aligned {
        let axes = self.axes(id);
        let mut made = Vec::with_capacity(plan.items.len());
        let mut inner = Vec::new();
        for item in &plan.items {
            let (_, own) = columns.area(&item.columns);
            if self.is_subgrid(item.id, true, axes) {
                self.lend_tracks(id, item, true, columns, (gaps.inline, own), &[]);
            }
            let is_turned = !self.axes(item.id).is_parallel(axes);
            if is_turned && self.is_subgrid(item.id, false, axes) {
                made.push(None);
                continue;
            }
            if self.is_subgrid(item.id, false, axes) {
                made.push(None);
                let inside = self.inside_rows(item, axes, plan, own);
                let lines = self.row_baselines(item.id, &inside.plan, &inside.columns, inside.gaps);
                inner.push((item, inside.edges, inside.gaps.block, lines.shared));
                continue;
            }
            let is_cyclic = self.is_cyclic(item.id, axes, false, &plan.rows[item.rows.clone()]);
            made.push(if is_cyclic {
                None
            } else {
                let height = fixed_size(&plan.rows[item.rows.clone()], gaps.block);
                self.row_baseline(id, item, axes, (own, height))
            });
        }
        let spans = plan.items.iter().map(|item| &item.rows);
        let mut shared = shared_lines(spans, &made, plan.rows.len());
        for (item, edges, gap, lines) in inner {
            let half = (gap - gaps.block).half();
            join_lines(&mut shared[item.rows.clone()], &lines, edges, half);
        }
        Aligned { own: made, shared }
    }

    /// Reports whether an item is as wide, with `is_column`, or as high as a
    /// part of its tracks while those follow their content. Such an item is not
    /// aligned by its base line.
    fn is_cyclic(&self, item: BoxId, axes: Axes, is_column: bool, tracks: &[Track]) -> bool {
        let (along, across) = size_names(axes);
        let (size, least, most) = if is_column { along } else { across };
        let style = self.style(item);
        let is_fixed = |track: &Track| {
            matches!(track.min, Limit::Fixed(_)) && matches!(track.max, Limit::Fixed(_))
        };
        let mut names = [size, least, most].into_iter();
        names.any(|name| style.get(name).has_percent()) && !tracks.iter().all(is_fixed)
    }

    /// Returns the base line an item is aligned by in its rows, if it is, for
    /// columns of a width and rows of a height, if that is known.
    fn row_baseline(
        &self,
        id: BoxId,
        item: &Item,
        axes: Axes,
        (width, height): (Len, Option<Len>),
    ) -> Option<Baseline> {
        let place = self.item_places(id, item.id).block;
        if place.word != Word::BASELINE {
            return None;
        }
        let margins = self.margins(item.id, axes, Some(width));
        let (before, after) = (margins.start?, margins.end?);
        let room = self.area_space(id, item.id, axes, Logical::new(Some(width), height));
        let fragment = self.layout(item.id, &room);
        let is_far = axes.is_flipped;
        let mut own = self.item_baseline(id, &fragment, true, is_far, place.is_last);
        own.line += if own.is_end { after } else { before };
        Some(own)
    }

    /// Returns what the items of a grid need from its rows, with its columns
    /// sized and the base lines of its items known.
    fn row_needs(
        &self,
        id: BoxId,
        plan: &Plan,
        columns: &Tracks,
        gaps: Logical,
        aligned: &Aligned,
    ) -> Vec<Need> {
        let lines = plan.items.iter().zip(&aligned.own);
        let spreads = |item: &Item| self.spreads(id, item.id, false);
        gather(plan, false, lines, spreads, |item, line| {
            self.row_needs_of(id, item, plan, columns, gaps, (line.as_ref(), aligned))
        })
    }

    /// Returns what an item of a grid needs from its rows. Its own base line
    /// and those of the whole grid are given.
    fn row_needs_of(
        &self,
        id: BoxId,
        item: &Item,
        plan: &Plan,
        columns: &Tracks,
        gaps: Logical,
        (line, aligned): (Option<&Baseline>, &Aligned),
    ) -> Vec<Need> {
        let axes = self.axes(id);
        let (_, own) = columns.area(&item.columns);
        if self.is_subgrid(item.id, false, axes) && !self.axes(item.id).is_parallel(axes) {
            let area = Logical::new(Some(own), None);
            return self.turned_needs(id, item, plan, false, area, gaps.block);
        }
        if self.is_subgrid(item.id, false, axes) {
            let inside = self.inside_rows(item, axes, plan, own);
            let more = inside.gaps.block - gaps.block;
            let mut lines = self.row_baselines(item.id, &inside.plan, &inside.columns, inside.gaps);
            let around = &aligned.shared[item.rows.clone()];
            lines.shared = lines_inside(around, inside.edges, more.half());
            let inner = self.row_needs(item.id, &inside.plan, &inside.columns, inside.gaps, &lines);
            return borrowed_needs(inner, &item.rows, inside.edges, more, item.is_free).collect();
        }
        let area = Logical::new(Some(own), None);
        let room = self.area_space(id, item.id, axes, area);
        let fragment = self.layout(item.id, &room);
        let own_axes = self.axes(item.id);
        let range = if own_axes.is_parallel(axes) {
            Range::just(fragment.logical(axes).block)
        } else {
            self.border_range(item.id, own_axes)
        };
        let shim = line.map_or(Len::ZERO, |line| {
            let count = item.rows.len();
            let span = if item.is_free {
                0..count
            } else {
                item.rows.clone()
            };
            shim_of(&aligned.shared, &span, *line)
        });
        let margins = self.plain_margins(item.id, axes, area.inline);
        let range = range.plus(margins.block() + shim);
        let span = (&plan.rows[item.rows.clone()], gaps.block);
        let whole = (range.min, shim);
        vec![Need {
            span: item.rows.clone(),
            least: self.smallest(item.id, axes, false, area.inline, span, whole),
            min: range.min,
            max: range.max,
            is_free: item.is_free,
        }]
    }

    /// Lends the columns, with `is_column`, or rows of a grid to one of its
    /// items, with the base lines that are `shared` in them. `gap` is the space
    /// between them, and `base` how wide the columns of the item are.
    fn lend_tracks(
        &self,
        id: BoxId,
        item: &Item,
        is_column: bool,
        tracks: &Tracks,
        (gap, base): (Len, Len),
        shared: &[[Option<Len>; 2]],
    ) {
        let axes = self.axes(id);
        let lent = self.lent_to(item.id, is_column, axes);
        let span = if is_column { &item.columns } else { &item.rows };
        let Some(mut lent) = lent else { return };
        let edges = self.subgrid_edges(item.id, is_column, axes, Some(base));
        let (origin, size) = tracks.area(span);
        let origin = origin + edges.0;
        let whole = (size - edges.0 - edges.1).or_zero();
        let is_own_column = is_column == self.axes(item.id).is_parallel(axes);
        let content = if is_own_column {
            Logical::new(Some(whole), None)
        } else {
            Logical::new(Some(base), Some(whole))
        };
        let inner = self.grid_gaps(item.id, content);
        let inner = if is_own_column {
            inner.inline
        } else {
            inner.block
        };
        let half = (inner - gap).half();
        lent.tracks = span
            .clone()
            .map(|at| {
                let start = if at == span.start {
                    Len::ZERO
                } else {
                    tracks.starts[at] + half - origin
                };
                let end = if at + 1 == span.end {
                    whole
                } else {
                    tracks.starts[at] + tracks.sizes[at] - half - origin
                };
                (start, end - start)
            })
            .collect();
        let is_shown = |line: &[Option<Len>; 2]| line.iter().any(Option::is_some);
        lent.shared = if shared.iter().any(is_shown) {
            lines_inside(&shared[span.clone()], edges, half)
        } else {
            Vec::new()
        };
        let own = self.axes(item.id);
        if axes.is_against(own, is_column) {
            lent.tracks.reverse();
            for track in &mut lent.tracks {
                track.0 = whole - track.0 - track.1;
            }
            lent.shared.reverse();
            for line in &mut lent.shared {
                line.reverse();
            }
        }
        self.lend(item.id, is_column == own.is_parallel(axes), Some(lent));
    }

    /// Sizes and places the columns of a grid whose content has a width.
    /// The rows are given if they are known.
    fn grid_columns(
        &self,
        id: BoxId,
        plan: &Plan,
        width: Len,
        gaps: Logical,
        rows: Option<&Tracks>,
    ) -> Tracks {
        if let Some(lent) = self.borrowed(id).inline
            && !lent.tracks.is_empty()
        {
            return Tracks::lent(&lent);
        }
        if self.lanes_axis(id) == Some(false) {
            return Tracks::single(width);
        }
        let axes = self.axes(id);
        let gap = gaps.inline;
        let justify = align::read(self.style(id).get(Property::JUSTIFY_CONTENT));
        let needs = self.column_needs(id, plan, axes, gaps, rows);
        let shown = plan.gone_columns.iter().filter(|gone| !**gone).count();
        let hidden = Len(gap.0 * (plan.gone_columns.len() - shown) as i32);
        let sizes = size_tracks(
            &plan.columns,
            &needs,
            Given::Size(width + hidden),
            gap,
            (Len::ZERO, None),
            matches!(justify.word, Word::NORMAL | Word::STRETCH),
        );
        let gaps = Len(gap.0 * (shown as i32 - 1).max(0));
        let free = width - sizes.iter().copied().sum::<Len>() - gaps;
        let spread = align::spread(justify, free, shown, false, Some(!axes.is_reversed));
        Tracks::place(sizes, gap, spread, &plan.gone_columns)
    }

    /// Returns what an item of the grid `id` needs from its columns. `tall` is
    /// how high its rows are, if that is known, and `shim` how far it is moved
    /// to align it by its base line.
    fn column_need(
        &self,
        id: BoxId,
        item: &Item,
        axes: Axes,
        (tracks, gap): (&[Track], Len),
        (tall, shim): (Option<Len>, Len),
    ) -> Need {
        let own = match tall.filter(|_| self.follows_rows(id, item.id, axes)) {
            Some(tall) => {
                let area = Logical::new(None, Some(tall));
                let space = self.area_space(id, item.id, axes, area);
                let wide = self.layout(item.id, &space).logical(axes).inline;
                Range::just(wide + self.plain_margins(item.id, axes, None).inline())
            }
            None => self.with_whole(axes, tall, || self.outer_range(item.id, axes)),
        };
        let own = own.plus(shim);
        let span = (&tracks[item.columns.clone()], gap);
        Need {
            span: item.columns.clone(),
            least: self.smallest(item.id, axes, true, None, span, (own.min, shim)),
            min: own.min,
            max: own.max,
            is_free: item.is_free,
        }
    }

    /// Reports whether the width of an item, along the lines of the grid, is
    /// decided by how high its rows are.
    fn follows_rows(&self, id: BoxId, item: BoxId, axes: Axes) -> bool {
        if !self.axes(item).is_parallel(axes) {
            return true;
        }
        if self.is_subgrid(item, false, axes) {
            let mut inner = self.tree[item].children.iter();
            return inner.any(|child| self.follows_rows(item, *child, axes));
        }
        let has_ratio = self.asked_ratio(item).is_some();
        if !has_ratio && !self.tree[item].is_replaced() {
            return false;
        }
        let style = self.style(item);
        let ((width, ..), (height, ..)) = size_names(axes);
        let height = style.get(height);
        let is_filling = height.is(Word::AUTO)
            && (self.item_places(id, item).block.word == Word::STRETCH || self.leans(id, item));
        let width = style.get(width);
        let keeps_ratio = has_ratio && !self.tree[item].is_replaced();
        let is_open = width.is(Word::AUTO) || keeps_ratio && width.has_percent();
        is_open && (height.has_percent() || has_ratio && is_filling)
    }

    /// Reports whether an item that keeps a ratio is as high as its rows while
    /// the columns are sized, though it does not ask for that.
    fn leans(&self, id: BoxId, item: BoxId) -> bool {
        let align = (Property::ALIGN_SELF, Property::ALIGN_ITEMS);
        let place = align::of_item(self.style(item), self.style(id), align);
        place.word == Word::NORMAL
            && !self.tree[item].is_replaced()
            && self.asked_ratio(item).is_some()
            && self.axes(item).is_parallel(self.axes(id))
    }

    /// Reports whether the width of any item is decided by how high its rows
    /// are.
    fn has_row_followers(&self, id: BoxId, plan: &Plan) -> bool {
        let axes = self.axes(id);
        let mut items = plan.items.iter();
        items.any(|item| {
            let is_led = self.axes(item.id).is_parallel(axes)
                && self.style(item.id).get(size_names(axes).1.0).has_percent()
                && self.is_height_led(item.id);
            is_led || self.follows_rows(id, item.id, axes)
        })
    }

    /// Reports whether a grid has rows of its own that decide how wide some of
    /// its items are.
    fn is_row_led(&self, id: BoxId, plan: &Plan) -> bool {
        self.lanes_axis(id).is_none()
            && self.borrowed(id).block.is_none()
            && self.has_row_followers(id, plan)
    }

    /// Returns the rows of a grid for columns as wide as `needs` ask for at
    /// most. `height` is that of its content, if it is known.
    fn guessed_rows(
        &self,
        id: BoxId,
        plan: &Plan,
        gaps: Logical,
        height: Option<Len>,
        needs: &[Need],
    ) -> Tracks {
        let limits = (Len::ZERO, None);
        let columns = size_tracks(&plan.columns, needs, Given::Max, gaps.inline, limits, false);
        let columns = Tracks::place(columns, gaps.inline, Spread::default(), &plan.gone_columns);
        let aligned = self.row_baselines(id, plan, &columns, gaps);
        let row_needs = self.row_needs(id, plan, &columns, gaps, &aligned);
        let align = align::read(self.style(id).get(Property::ALIGN_CONTENT));
        let rows = size_tracks(
            &plan.rows,
            &row_needs,
            height.map_or(Given::Max, Given::Size),
            gaps.block,
            limits,
            matches!(align.word, Word::NORMAL | Word::STRETCH),
        );
        let count = plan.gone_rows.iter().filter(|gone| !**gone).count();
        let used = rows.iter().copied().sum::<Len>();
        let used = used + Len(gaps.block.0 * (count as i32 - 1).max(0));
        let free = height.map_or(Len::ZERO, |height| height - used);
        let spread = align::spread(align, free, count, false, None);
        Tracks::place(rows, gaps.block, spread, &plan.gone_rows)
    }

    /// Returns the rows of a grid whose content is as high as given, if none of
    /// them depends on what is in them. Borrowed rows are known once they are
    /// sized, and lanes that are columns have one row as high as the content.
    fn known_rows(&self, id: BoxId, plan: &Plan, gap: Len, height: Option<Len>) -> Option<Tracks> {
        let is_known = |track: &Track| matches!(track.max, Limit::Fixed(_) | Limit::Flex(_));
        if self.lanes_axis(id) == Some(true) {
            return height.map(Tracks::single);
        }
        if let Some(lent) = self.borrowed(id).block {
            let is_sized = lent.tracks.len() == plan.rows.len();
            return is_sized.then(|| Tracks::lent(&lent));
        }
        if self.lanes_axis(id).is_some() || !plan.rows.iter().all(is_known) {
            return None;
        }
        let limits = (Len::ZERO, None);
        let sizes = size_tracks(&plan.rows, &[], Given::Size(height?), gap, limits, false);
        let spread = Spread::default();
        Some(Tracks::place(sizes, gap, spread, &plan.gone_rows))
    }

    /// Returns the room for the columns or rows of a grid whose size follows its
    /// content, as far as its smallest and largest size tell: a size, and
    /// whether that is the smallest one. `frame` is what borders and paddings
    /// take, and `whole` what percentages are of.
    fn limited_room(
        &self,
        id: BoxId,
        (least, most): (Property, Property),
        frame: Len,
        whole: Option<Len>,
    ) -> Option<(Len, bool)> {
        let read = |name: Property| {
            let size = length(self.style(id).get(name), whole)?;
            Some(self.with_frame(id, size, frame) - frame)
        };
        let least = read(least).unwrap_or_default();
        match read(most) {
            Some(most) => Some((most.max(least), false)),
            None => (least > Len::ZERO).then_some((least, true)),
        }
    }

    /// Reports whether a grid repeats columns to fill a width whose limits are
    /// percentages.
    pub fn has_open_columns(&self, id: BoxId) -> bool {
        let own = &self.tree[id];
        if !matches!(own.kind, crate::tree::Kind::Grid) || own.is(flag::SIZED_INLINE) {
            return false;
        }
        let ((_, least, most), _) = size_names(self.axes(id));
        let style = self.style(id);
        let has_limits = [least, most]
            .iter()
            .any(|name| style.get(*name).has_percent());
        let columns = style.get(Property::GRID_TEMPLATE_COLUMNS).items();
        let is_open = |item: &Value| {
            let first = item.as_function().and_then(|own| own.items.first());
            first.is_some_and(|own| own.is(Word::AUTO_FILL) || own.is(Word::AUTO_FIT))
        };
        has_limits && columns.iter().any(is_open)
    }

    /// Returns the sizes a grid asks for if it holds nothing, as one whose
    /// content must not matter does: what its tracks come to along lines, or
    /// across them if not `is_inline`.
    pub fn empty_grid_range(&self, id: BoxId, is_inline: bool) -> Range {
        let none = Logical::new(None, None);
        let gaps = self.grid_gaps(id, none);
        let plan = self.grid_plan(id, none, Logical::new(None, None), gaps);
        let (tracks, gone, gap) = if is_inline {
            (&plan.columns, &plan.gone_columns, gaps.inline)
        } else {
            (&plan.rows, &plan.gone_rows, gaps.block)
        };
        let count = gone.iter().filter(|gone| !**gone).count() as i32;
        let all = Len(gap.0 * (count - 1).max(0));
        let sum = |given: Given| {
            let limits = (Len::ZERO, None);
            let sizes = size_tracks(tracks, &[], given, gap, limits, false);
            sizes.into_iter().sum::<Len>() + all
        };
        let (min, max) = (sum(Given::Min), sum(Given::Max));
        Range {
            min,
            max: max.max(min),
        }
    }

    /// Returns the sizes a grid asks for if the percentages of its limits along
    /// lines are of `base`. `height` is that of its content, if it is known.
    pub fn grid_range(&self, id: BoxId, base: Option<Len>, height: Option<Len>) -> Range {
        let axes = self.axes(id);
        let none = Logical::new(None, None);
        let frame = self.frame(id, None);
        let gaps = self.grid_gaps(id, none);
        let ((_, least, most), (_, lowest, highest)) = size_names(axes);
        let shared = |room: Option<(Len, bool)>, is_inline: bool| {
            let room = room.filter(|room| room.1)?.0;
            let size = if is_inline {
                self.from_inline(id, &frame, room + frame.inline())? - frame.block()
            } else {
                self.from_block(id, &frame, room + frame.block())? - frame.inline()
            };
            (size > Len::ZERO).then_some((size, true))
        };
        let across = self.limited_room(id, (least, most), frame.inline(), base);
        let whole = self.styled_base(id);
        let down = self.limited_room(id, (lowest, highest), frame.block(), whole);
        let room = Logical::new(
            across.or_else(|| shared(down, false)),
            height
                .map(|height| (height, false))
                .or(down)
                .or_else(|| shared(across, true)),
        );
        let plan = self.grid_plan(id, Logical::new(None, height), room, gaps);
        let is_plain = self.lanes_axis(id).is_none() && self.borrowed(id).block.is_none();
        let known = match is_plain {
            true => None,
            false => self.known_rows(id, &plan, gaps.block, height),
        };
        let mut needs = self.column_needs(id, &plan, axes, gaps, known.as_ref());
        let count = plan.gone_columns.iter().filter(|gone| !**gone).count() as i32;
        let all = Len(gaps.inline.0 * (count - 1).max(0));
        let sizes = |needs: &[Need], given: Given| {
            let limits = (Len::ZERO, None);
            size_tracks(&plan.columns, needs, given, gaps.inline, limits, false)
        };
        if self.lanes_axis(id) == Some(false) {
            return self.stacked_range(id, &plan, gaps, height);
        }
        if self.is_row_led(id, &plan) {
            let rows = self.guessed_rows(id, &plan, gaps, height, &needs);
            needs = self.column_needs(id, &plan, axes, gaps, Some(&rows));
        }
        let sum = |given: Given| sizes(&needs, given).into_iter().sum::<Len>() + all;
        let (min, max) = (sum(Given::Min), sum(Given::Max));
        Range {
            min,
            max: max.max(min),
        }
    }

    /// Reads how an item is put along and across lines. An item that keeps a
    /// ratio fills its area along its own lines, unless its other size is known
    /// and decides that one.
    fn item_places(&self, id: BoxId, child: BoxId) -> Logical<Placement> {
        let (own, around) = (self.style(child), self.style(id));
        let justify = (Property::JUSTIFY_SELF, Property::JUSTIFY_ITEMS);
        let align = (Property::ALIGN_SELF, Property::ALIGN_ITEMS);
        let is_natural = self.tree[child].is_replaced();
        let has_ratio = self.asked_ratio(child).is_some();
        let lanes = self.lanes_axis(id);
        let axes = self.axes(child);
        let across = own.get(size_names(axes).1.0);
        let is_parallel = axes.is_parallel(self.axes(id));
        let along = align::of_item(own, around, justify);
        let down = align::of_item(own, around, align);
        let other = if is_parallel { down.word } else { along.word };
        let fills = across.is(Word::AUTO) && other != Word::STRETCH;
        let settle = |mut place: Placement, is_own_line: bool, is_stacked: bool| {
            if place.word == Word::NORMAL {
                let is_kept = has_ratio && !(is_own_line && fills);
                let is_start = is_stacked || is_natural || is_kept;
                place.word = if is_start { Word::START } else { Word::STRETCH };
            }
            place
        };
        Logical::new(
            settle(along, is_parallel, lanes == Some(false)),
            settle(down, !is_parallel, lanes == Some(true)),
        )
    }

    /// Returns the room for an item in an area whose height may not be known.
    /// Items of grid lanes do not fill the direction they are stacked in.
    fn area_space(&self, id: BoxId, item: BoxId, axes: Axes, area: Logical<Option<Len>>) -> Space {
        let lanes = self.lanes_axis(id);
        let stretches = Logical::new(lanes != Some(false), lanes != Some(true));
        self.stretched_space(id, item, axes, area, stretches)
    }

    /// Returns the room for an item in an area. `stretches` tells in which
    /// directions the item may fill it.
    fn stretched_space(
        &self,
        id: BoxId,
        item: BoxId,
        axes: Axes,
        area: Logical<Option<Len>>,
        stretches: Logical<bool>,
    ) -> Space {
        let own = self.axes(item);
        let mut space = self.space_in(item, axes, area);
        let places = self.item_places(id, item);
        let margins = self.margins(item, axes, area.inline);
        let plain = self.plain_margins(item, axes, area.inline);
        let ((width, ..), (height, ..)) = size_names(axes);
        let style = self.style(item);
        let frame = self.frame(item, area.inline);
        space.is_tight = true;
        space.is_definite = true;
        let is_parallel = own.is_parallel(axes);
        let mut fixed = Logical::new(None, None);
        let is_open = area.inline.is_none() || self.lanes_axis(id) == Some(false);
        let is_cyclic = is_parallel
            && area.block.is_none()
            && style.get(height).has_percent()
            && self.asked_ratio(item).is_some()
            && !self.tree[item].is_replaced()
            && {
                let names = (Property::JUSTIFY_SELF, Property::JUSTIFY_ITEMS);
                align::of_item(style, self.style(id), names).word == Word::NORMAL
            };
        let is_borrowing = |is_column: bool| {
            self.is_subgrid(item, is_column, axes) && self.lent_to(item, is_column, axes).is_some()
        };
        if stretches.inline
            && (places.inline.word == Word::STRETCH || is_cyclic)
            && style.get(width).is(Word::AUTO)
            && margins.left.is_some()
            && margins.right.is_some()
            && let Some(room) = area.inline
        {
            let size = (room - plain.inline()).or_zero();
            let (min, max) = if is_parallel {
                self.inline_limits(item, &space, &frame, size)
            } else {
                self.block_limits(item, &space, &frame, size)
            };
            fixed.inline = Some(max.map_or(size, |max| size.min(max)).max(min));
        }
        if stretches.block
            && (places.block.word == Word::STRETCH || is_open && self.leans(id, item))
            && style.get(height).is(Word::AUTO)
            && margins.start.is_some()
            && margins.end.is_some()
            && let Some(room) = area.block
        {
            let size = (room - plain.block()).or_zero();
            let (min, max) = if is_parallel {
                self.block_limits(item, &space, &frame, size)
            } else {
                self.inline_limits(item, &space, &frame, size)
            };
            fixed.block = Some(max.map_or(size, |max| size.min(max)).max(min));
        }
        if is_borrowing(true)
            && let Some(room) = area.inline
        {
            fixed.inline = Some((room - plain.inline()).or_zero());
        }
        if is_borrowing(false)
            && let Some(room) = area.block
        {
            fixed.block = Some((room - plain.block()).or_zero());
        }
        space.fixed = if is_parallel {
            fixed
        } else {
            Logical::new(fixed.block, fixed.inline)
        };
        space
    }

    /// Sizes and places the rows of a grid, and with them its columns. `inline`
    /// is its width with borders. `content` is the size of its content, and
    /// `room` that for its tracks, as far as they are known.
    fn grid_rows(
        &self,
        id: BoxId,
        space: &Space,
        inline: Len,
        (content, room): (Logical<Option<Len>>, Logical<Option<(Len, bool)>>),
        plan: &Plan,
    ) -> Rows {
        let style = self.style(id);
        let frame = self.frame(id, space.base);
        let width = (inline - frame.inline()).or_zero();
        let height = content.block;
        let gaps = self.grid_gaps(id, content);
        let (least, most) = self.block_limits(id, space, &frame, Len::ZERO);
        let least = (least - frame.block()).or_zero();
        let most = most.map(|most| (most - frame.block()).max(least));
        let align = align::read(style.get(Property::ALIGN_CONTENT));
        let is_stretched = |own: Placement| matches!(own.word, Word::NORMAL | Word::STRETCH);
        let shown = |gone: &[bool]| gone.iter().filter(|gone| !**gone).count();
        let hidden_gaps = |gone: &[bool], gap: Len| {
            let hidden = gone.len() - shown(gone);
            Len(gap.0 * hidden as i32)
        };
        let sum = |sizes: &[Len], gone: &[bool], gap: Len| {
            let gaps = Len(gap.0 * (shown(gone) as i32 - 1).max(0));
            sizes.iter().copied().sum::<Len>() + gaps
        };
        let lent_rows = self
            .borrowed(id)
            .block
            .filter(|lent| !lent.tracks.is_empty())
            .map(|lent| Tracks::lent(&lent));
        let given = match height {
            Some(height) => Given::Size(height + hidden_gaps(&plan.gone_rows, gaps.block)),
            None => Given::Max,
        };
        let size_rows = |needs: &[Need]| match &lent_rows {
            Some(lent) => lent.sizes.clone(),
            None => size_tracks(
                &plan.rows,
                needs,
                given,
                gaps.block,
                (least, most),
                is_stretched(align),
            ),
        };
        let mut columns = self.grid_columns(id, plan, width, gaps, None);
        let align_rows = |columns: &Tracks| {
            let mut aligned = self.row_baselines(id, plan, columns, gaps);
            let lent = self.borrowed(id).block;
            if let Some(lent) = lent.filter(|lent| lent.shared.len() == plan.rows.len()) {
                aligned.shared = lent.shared;
            }
            aligned
        };
        let mut aligned = align_rows(&columns);
        let mut needs = self.row_needs(id, plan, &columns, gaps, &aligned);
        let mut row_sizes = size_rows(&needs);
        if self.lanes_axis(id).is_none() && self.has_row_followers(id, plan) {
            let used = sum(&row_sizes, &plan.gone_rows, gaps.block);
            let free = height.unwrap_or(least).max(used) - used;
            let spread = align::spread(align, free, shown(&plan.gone_rows), false, None);
            let rows = Tracks::place(row_sizes.clone(), gaps.block, spread, &plan.gone_rows);
            let again = self.grid_columns(id, plan, width, gaps, Some(&rows));
            if again.sizes != columns.sizes || again.starts != columns.starts {
                columns = again;
                aligned = align_rows(&columns);
                needs = self.row_needs(id, plan, &columns, gaps, &aligned);
                row_sizes = size_rows(&needs);
            }
        }
        let used = sum(&row_sizes, &plan.gone_rows, gaps.block);
        let block = self.block_size(id, space, &frame, inline, used + frame.block());
        let inner = (block - frame.block()).or_zero();
        let is_percent = style.get(Property::GRID_TEMPLATE_ROWS).has_percent()
            || style.get(Property::GRID_AUTO_ROWS).has_percent()
            || style.get(Property::ROW_GAP).has_percent();
        let shares: f64 = plan
            .rows
            .iter()
            .map(|track| match track.max {
                Limit::Flex(share) => share,
                _ => 0.0,
            })
            .sum();
        let is_again = height.is_none() && lent_rows.is_none();
        let is_again = is_again && (is_percent || shares > 0.0 && shares < 1.0);
        let (row_sizes, row_gap) = if is_again {
            let content = Logical::new(Some(width), Some(inner));
            let gaps = self.grid_gaps(id, content);
            let again = self.grid_plan(id, content, room, gaps);
            if again.rows.len() != plan.rows.len() {
                let made = self.grid_rows(id, space, inline, (content, room), &again);
                return Rows {
                    plan: Some(again),
                    block,
                    ..made
                };
            }
            let sizes = size_tracks(
                &again.rows,
                &needs,
                Given::Size(inner + hidden_gaps(&plan.gone_rows, gaps.block)),
                gaps.block,
                (inner, Some(inner)),
                is_stretched(align),
            );
            (sizes, gaps.block)
        } else {
            (row_sizes, gaps.block)
        };
        let used = sum(&row_sizes, &plan.gone_rows, row_gap);
        let spread = align::spread(align, inner - used, shown(&plan.gone_rows), false, None);
        let is_lent = lent_rows.is_some();
        let rows =
            lent_rows.unwrap_or_else(|| Tracks::place(row_sizes, row_gap, spread, &plan.gone_rows));
        Rows {
            plan: None,
            columns,
            rows,
            aligned,
            block,
            is_lent,
        }
    }

    /// Returns where an item of a size is in the content of a grid, from the
    /// side its columns start at. `area` has the start and size of its columns
    /// and rows, `places` how it is put there, and `shims` how far it is moved
    /// to align it by its base lines.
    fn spot_in(
        &self,
        id: BoxId,
        item: BoxId,
        size: Logical,
        area: Logical<(Len, Len)>,
        places: Logical<Placement>,
        shims: Logical,
    ) -> Logical {
        let axes = self.axes(id);
        let own = self.axes(item);
        let margins = self.margins(item, axes, Some(area.inline.1));
        let (before, after) = if axes.is_reversed {
            (margins.right, margins.left)
        } else {
            (margins.left, margins.right)
        };
        let along = place_in(
            places.inline,
            area.inline.1,
            size.inline,
            (before, after),
            axes.is_against(own, true),
            Some(!axes.is_reversed),
        );
        let down = place_in(
            places.block,
            area.block.1,
            size.block,
            (margins.start, margins.end),
            axes.is_against(own, false),
            None,
        );
        let turn = |place: Placement, shim: Len| if place.is_last { -shim } else { shim };
        Logical::new(
            area.inline.0 + along + turn(places.inline, shims.inline),
            area.block.0 + down + turn(places.block, shims.block),
        )
    }

    /// Notes what is placed in a grid or further out, with the area of the grid
    /// it is in. `content` is the size of the content of the grid.
    fn place_grid_outs(
        &self,
        builder: &mut Builder,
        id: BoxId,
        plan: &Plan,
        (columns, rows): (&Tracks, &Tracks),
        (frame, content): (&Frame, Logical),
    ) {
        let axes = self.axes(id);
        let (left, start) = (frame.left(), frame.start());
        let (width, inner) = (content.inline, content.block);
        let outer = axes.physical(Logical::new(width + frame.inline(), inner + frame.block()));
        let padding = frame.padding;
        let (before, after) = if axes.is_reversed {
            (padding.right, padding.left)
        } else {
            (padding.left, padding.right)
        };
        for out in &plan.outs {
            let is_holder = self.tree.holder(out.id) == id;
            let ((from, own_width), (top, own_height)) = if is_holder {
                (
                    columns.between(out.columns, (-before, width + after), &plan.gone_columns),
                    rows.between(
                        out.rows,
                        (-padding.start, inner + padding.end),
                        &plan.gone_rows,
                    ),
                )
            } else {
                ((Len::ZERO, width), (Len::ZERO, inner))
            };
            let from = if axes.is_reversed {
                width - from - own_width
            } else {
                from
            };
            let places = self.item_places(id, out.id);
            let own = self.axes(out.id);
            let is_turned = axes.is_against(own, true);
            let two = Len(2);
            let none = (Some(Len::ZERO), Some(Len::ZERO));
            let is_left = Some(!axes.is_reversed);
            let along = place_in(places.inline, two, Len::ZERO, none, is_turned, is_left);
            let is_turned = axes.is_against(own, false);
            let down = place_in(places.block, two, Len::ZERO, none, is_turned, None);
            let pick = |own: Len, whole: Len, is_turned: bool| match (own.0, is_turned) {
                (1, _) => (whole.half(), Edge::Center),
                (0, false) | (2, true) => (Len::ZERO, Edge::Start),
                _ => (whole, Edge::End),
            };
            let along = pick(along, own_width, axes.is_reversed);
            let down = pick(down, own_height, false);
            let corner = Logical::new(left + from, start + top);
            let at = Logical::new(corner.inline + along.0, corner.block + down.0);
            let edges = Logical::new(along.1, down.1);
            if is_holder {
                let size = axes.physical(Logical::new(own_width, own_height));
                let area = Bounds::new(axes.offset(corner, size, outer), size);
                if self.tree[out.id].parent == id {
                    builder.add_out_in(out.id, at, edges, area);
                } else {
                    self.areas.borrow_mut().insert(out.id.0, area);
                }
            } else {
                builder.add_out(out.id, at, edges);
            }
        }
    }

    /// Returns the items in the first or the last row of a grid.
    pub fn grid_edge_items(&self, id: BoxId, is_start: bool) -> Vec<BoxId> {
        let (items, _) = self.ordered_items(id);
        if items.len() < 2 || self.lanes_axis(id).is_some() {
            let only = if is_start {
                items.first()
            } else {
                items.last()
            };
            return only.copied().into_iter().collect();
        }
        let content = Logical::new(None, None);
        let plan = self.grid_plan(id, content, Logical::new(None, None), Logical::default());
        let edge = |item: &Item| match is_start {
            true => item.rows.start,
            false => usize::MAX - item.rows.end,
        };
        let first = plan.items.iter().map(edge).min();
        let found = plan.items.iter().filter(|item| Some(edge(item)) == first);
        found.map(|item| item.id).collect()
    }

    /// Moves the rows of a grid down that would be cut by the end of a column or
    /// page. Returns how much higher they are together, and whether some are parted
    /// that ask to stay together.
    fn page_grid(
        &self,
        id: BoxId,
        plan: &Plan,
        (columns, rows): (&Tracks, &mut Tracks),
        space: &Space,
        frame: &Frame,
    ) -> (Len, bool) {
        let Some(pages) = &space.pages else {
            return (Len::ZERO, false);
        };
        let axes = self.axes(id);
        let pieces: Vec<Piece> = plan
            .items
            .iter()
            .map(|item| {
                let (top, height) = rows.area(&item.rows);
                let width = columns.area(&item.columns).1;
                let area = Logical::new(Some(width), Some(height));
                let space = self.area_space(id, item.id, axes, area);
                Piece {
                    id: item.id,
                    first: item.rows.start,
                    last: item.rows.end.max(item.rows.start + 1) - 1,
                    top,
                    height: self.layout(item.id, &space).logical(axes).block,
                    after: self.plain_margins(item.id, axes, Some(width)).end.or_zero(),
                    grows: self.style(item.id).get(size_names(axes).1.0).is(Word::AUTO)
                        && plan.rows[item.rows.clone()]
                            .iter()
                            .any(|track| !matches!(track.min, Limit::Fixed(_))),
                    is_whole: false,
                    space,
                }
            })
            .collect();
        let spans = rows.starts.iter().zip(&rows.sizes);
        let spans: Vec<Band> = spans
            .map(|(start, size)| Band {
                start: *start,
                size: *size,
                ..Band::default()
            })
            .collect();
        let pages = self.pages_inside(id, frame, pages).from(frame.start());
        let moved = self.page_rows(&pages, axes, (&spans, frame.end()), &pieces);
        for (at, down) in moved.rows.iter().enumerate() {
            rows.starts[at] += *down;
            rows.sizes[at] += moved.grown[at];
        }
        (moved.all, moved.is_bad)
    }

    /// Lays out a grid.
    pub fn layout_grid(&self, id: BoxId, space: &Space) -> Fragment {
        if self.lanes_axis(id).is_some() {
            return self.layout_lanes(id, space);
        }
        let axes = self.axes(id);
        let style = self.style(id).clone();
        let frame = self.frame(id, space.base);
        let inline = self.inline_size(id, space, &frame);
        let width = (inline - frame.inline()).or_zero();
        let height = self.inner_height(id, space, &frame);
        let content = Logical::new(Some(width), height);
        let gaps = self.grid_gaps(id, content);
        let (least, most) = self.block_limits(id, space, &frame, Len::ZERO);
        let least = (least - frame.block()).or_zero();
        let most = most.map(|most| (most - frame.block()).max(least));
        let room = Logical::new(
            Some((width, false)),
            height
                .or(most)
                .map(|own| (own, false))
                .or_else(|| (least > Len::ZERO).then_some((least, true))),
        );
        let mut plan = self.grid_plan(id, content, room, gaps);
        let Rows {
            plan: again,
            columns,
            mut rows,
            aligned,
            mut block,
            is_lent,
        } = self.grid_rows(id, space, inline, (content, room), &plan);
        if let Some(again) = again {
            plan = again;
        }
        let Aligned {
            own: baselines,
            shared: lines,
        } = aligned;
        for item in &plan.items {
            if self.is_subgrid(item.id, false, axes) {
                let width = columns.area(&item.columns).1;
                self.lend_tracks(id, item, false, &rows, (gaps.block, width), &lines);
            }
        }
        let mut builder = Builder::new(id, axes, frame);
        builder.is_definite = height.is_some();
        let (left, start) = (frame.left(), frame.start());
        let mut inner = (block - frame.block()).or_zero();
        let tracks = (&columns, &mut rows);
        let (more, is_bad) = self.page_grid(id, &plan, tracks, space, &frame);
        builder.is_bad = is_bad;
        if is_lent {
            block = (block + more).max(frame.block());
            inner = (inner + more).or_zero();
        } else {
            if height.is_some() && space.fixed.block.is_none() {
                block = self.paged_block(id, &frame, space.pages.as_ref(), Len::ZERO, block);
            }
            if height.is_none() {
                block += more;
                inner += more;
            }
        }
        let first_row = plan.items.iter().map(|item| item.rows.start).min();
        let last_row = plan.items.iter().map(|item| item.rows.end).max();
        let mut offers = [Offers::default(); 2];
        let mut ranked: [Option<((bool, usize), Len)>; 2] = [None; 2];
        let shims = self.column_shims(id, &plan, axes, Some(&columns));
        for ((item, line), shim) in plan.items.iter().zip(&baselines).zip(shims) {
            let (from, own_width) = columns.area(&item.columns);
            let (top, own_height) = rows.area(&item.rows);
            let area = Logical::new(Some(own_width), Some(own_height));
            let room = self.area_space(id, item.id, axes, area);
            let mut room = room;
            if let Some(pages) = &space.pages {
                let pages = self.pages_inside(id, &frame, pages).from(start + top);
                room.pages = self.pages_of(item.id, axes, &pages, Len::ZERO);
            }
            let fragment = self.layout(item.id, &room);
            let size = fragment.logical(axes);
            let mut places = self.item_places(id, item.id);
            if let Some(line) = line {
                places.block.is_last = line.is_end;
            }
            if let Some(is_end) = shim.0 {
                places.inline.is_last = is_end;
            }
            let down = line.map(|line| shim_of(&lines, &item.rows, line));
            let shims = Logical::new(shim.1, down.unwrap_or_default());
            let area = Logical::new((from, own_width), (top, own_height));
            let own = self.spot_in(id, item.id, size, area, places, shims);
            let along = if axes.is_reversed {
                width - own.inline - size.inline
            } else {
                own.inline
            };
            let area = Logical::new(Some(own_width), Some(own_height));
            let at = Logical::new(left + along, start + own.block);
            let edges = [
                Some(item.rows.start) == first_row,
                Some(item.rows.end) == last_row,
            ];
            for (is_last, offers) in [false, true].into_iter().zip(&mut offers) {
                if edges[usize::from(is_last)] {
                    let own = self.item_baseline(id, &fragment, true, axes.is_flipped, is_last);
                    let place = at.block + own.from_start(size.block);
                    offers.add(place, line.map(|line| line.is_end), is_last);
                    let found = if is_last {
                        fragment.last_baseline
                    } else {
                        fragment.baseline
                    };
                    let is_made = found.is_none() || !fragment.axes.is_parallel(axes);
                    let column = if is_last {
                        plan.columns.len() - item.columns.end
                    } else {
                        item.columns.start
                    };
                    let rank = (is_made, column);
                    let best = &mut ranked[usize::from(is_last)];
                    if best.is_none_or(|(old, _)| rank < old) {
                        *best = Some((rank, place));
                    }
                }
            }
            builder.add_in(at, fragment, area);
        }
        let line = |at: usize| offers[at].aligned().or(ranked[at].map(|own| own.1));
        (builder.baseline, builder.last_baseline) = (line(0), line(1));

        self.place_grid_outs(
            &mut builder,
            id,
            &plan,
            (&columns, &rows),
            (&frame, Logical::new(width, inner)),
        );
        let turn = |at: Len, size: Len| {
            if axes.is_reversed {
                width - at - size
            } else {
                at
            }
        };
        let pairs = |tracks: &Tracks| -> Vec<(Len, Len)> {
            let starts = tracks.starts.iter().copied();
            starts.zip(tracks.sizes.iter().copied()).collect()
        };
        let rules = Rules {
            across: pairs(&columns)
                .into_iter()
                .map(|(at, size)| (left + turn(at, size), size))
                .collect(),
            down: pairs(&rows)
                .into_iter()
                .map(|(at, size)| (start + at, size))
                .collect(),
            names: plan.names,
        };
        let gaps = has_rules(&style).then(|| {
            let shown = |tracks: &Tracks, gone: &[bool]| {
                let pairs = pairs(tracks).into_iter().zip(gone);
                let kept = pairs.filter(|(_, gone)| !**gone);
                kept.map(|(pair, _)| pair).collect::<Vec<_>>()
            };
            let among = |span: &Span<usize>, gone: &[bool]| {
                let before = |end: usize| gone[..end].iter().filter(|gone| !**gone).count();
                before(span.start)..before(span.end)
            };
            let areas: Vec<_> = plan
                .items
                .iter()
                .map(|item| {
                    (
                        among(&item.columns, &plan.gone_columns),
                        among(&item.rows, &plan.gone_rows),
                    )
                })
                .collect();
            let turned: Vec<_> = areas
                .iter()
                .map(|(columns, rows)| (rows.clone(), columns.clone()))
                .collect();
            let across = shown(&columns, &plan.gone_columns);
            let down = shown(&rows, &plan.gone_rows);
            Gaps {
                container: Container::Grid,
                origin: Logical::new(left, start),
                width,
                columns: between_tracks(&across, &down, &areas),
                rows: between_tracks(&down, &across, &turned),
                seen: Gaps::WHOLE,
            }
        });
        builder.extra = Some(Box::new(Extra::Grid(rules, gaps)));
        self.finish(builder, Logical::new(inline, block), space)
    }
}

/// Returns the row whose items an item with a base line is aligned with.
fn line_track(rows: &Span<usize>, line: Baseline) -> usize {
    if line.is_end {
        rows.end - 1
    } else {
        rows.start
    }
}

/// Returns how far the shared base lines of each row are from its start and its
/// end.
fn shared_lines<'a>(
    spans: impl Iterator<Item = &'a Span<usize>>,
    lines: &[Option<Baseline>],
    count: usize,
) -> SharedLines {
    let mut made = vec![[None; 2]; count];
    for (span, line) in spans.zip(lines) {
        if let Some(line) = line {
            let own = &mut made[line_track(span, *line)][usize::from(line.is_end)];
            *own = (*own).max(Some(line.line));
        }
    }
    made
}

/// Returns how far an item in some tracks is moved so that its base line is
/// where the one is that it shares.
fn shim_of(shared: &[[Option<Len>; 2]], span: &Span<usize>, line: Baseline) -> Len {
    let own = shared[line_track(span, line)][usize::from(line.is_end)];
    own.map_or(Len::ZERO, |own| own - line.line)
}

/// Returns where something of a size is in an area, from the start of it.
fn place_in(
    place: Placement,
    room: Len,
    size: Len,
    margins: (Option<Len>, Option<Len>),
    is_turned: bool,
    is_left: Option<bool>,
) -> Len {
    let (before, after) = (margins.0.unwrap_or_default(), margins.1.unwrap_or_default());
    let free = room - size - before - after;
    match margins {
        (None, None) => return free.or_zero().half(),
        (None, Some(_)) => return free.or_zero(),
        (Some(before), None) => return before,
        _ => {}
    }
    if place.is_safe == Some(true) && free < Len::ZERO {
        return before;
    }
    let shift = match place.word {
        Word::CENTER => free.half(),
        Word::END | Word::FLEX_END => free,
        Word::SELF_START if is_turned => free,
        Word::SELF_END if !is_turned => free,
        Word::RIGHT if is_left == Some(true) => free,
        Word::LEFT if is_left == Some(false) => free,
        Word::BASELINE if place.is_last => free,
        _ => Len::ZERO,
    };
    before + shift
}
