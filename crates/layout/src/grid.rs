//! Boxes whose items are in rows and columns.

use crate::align::{self, Placement, Spread};
use crate::baseline::{Baseline, Offers};
use crate::engine::{Builder, Engine, Range, Space, length, size_names};
use crate::flex::gap;
use crate::fragment::{Edge, Extra, Fragment, Rules};
use crate::gaps::{Container, Gaps, between_tracks, has_rules};
use crate::geometry::{Axes, Bounds, Len, Logical};
use crate::paging::{Band, Piece};
use crate::subgrid::{Lent, own_names};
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
struct Need {
    /// The tracks.
    span: Span<usize>,
    /// The least it takes.
    least: Len,
    /// The size with lines broken wherever that is possible.
    min: Len,
    /// That without broken lines.
    max: Len,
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
struct Item {
    /// Its box.
    id: BoxId,
    /// Its rows.
    rows: Span<usize>,
    /// Its columns.
    columns: Span<usize>,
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
}

/// Returns what the items of a borrowing grid need from the tracks `span` of
/// the lending grid. `edges` is the room the borrowing grid takes before and
/// after them, and `more` how much wider its own gaps are.
fn borrowed_needs(
    needs: Vec<Need>,
    span: &Span<usize>,
    edges: (Len, Len),
    more: Len,
) -> impl Iterator<Item = Need> {
    let count = span.len();
    let first = span.start;
    let around = if count == 1 {
        [(0, edges.0 + edges.1), (0, Len::ZERO)]
    } else {
        [(0, edges.0), (count - 1, edges.1)]
    };
    let around = around.map(|(at, size)| Need {
        span: first + at..first + at + 1,
        least: size,
        min: size,
        max: size,
    });
    let inner = needs.into_iter().map(move |mut need| {
        let start = if need.span.start == 0 {
            edges.0
        } else {
            more.half()
        };
        let end = if need.span.end == count {
            edges.1
        } else {
            more.half()
        };
        need.least += start + end;
        need.min += start + end;
        need.max += start + end;
        need.span = first + need.span.start..first + need.span.end;
        need
    });
    inner.chain(around.into_iter().filter(|need| need.min > Len::ZERO))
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

    /// Returns where some tracks start and how large they are together.
    fn area(&self, span: &Span<usize>) -> (Len, Len) {
        let start = self.starts[span.start];
        let last = span.end - 1;
        (start, self.starts[last] + self.sizes[last] - start)
    }

    /// Returns the start and size between two lines, or up to an edge of the
    /// box where there is no line.
    fn between(&self, lines: LinePair, box_edges: (Len, Len)) -> (Len, Len) {
        let end_of = |at: usize| Some(*self.starts.get(at)? + *self.sizes.get(at)?);
        let first = |line: i32| {
            let line = line as usize;
            let own = self.starts.get(line).copied();
            own.or_else(|| end_of(line.checked_sub(1)?))
        };
        let last = |line: i32| {
            let line = line as usize;
            let own = line.checked_sub(1).and_then(end_of);
            own.or_else(|| self.starts.get(line).copied())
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

impl Template {
    /// Reads a list of tracks. `room` is the size of the grid, if it is known,
    /// or the smallest it can have with `is_least`.
    fn read(value: &Value, whole: Option<Len>, room: Option<(Len, bool)>, gap: Len) -> Template {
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
            let own_size: Len = own.tracks.iter().map(size).sum();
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
    /// Returns all names of a line, those of areas included.
    fn names_at(&self, line: i32) -> Vec<Atom> {
        let own = usize::try_from(line).ok().and_then(|at| self.names.get(at));
        let mut made = own.cloned().unwrap_or_default();
        for (area, span) in &self.areas {
            for (is_here, suffix) in [(span.start == line, "-start"), (span.end == line, "-end")] {
                if is_here {
                    made.push(Atom::from(format!("{}{suffix}", area.as_str()).as_str()));
                }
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
    let places: Vec<(Place, Place)> = places
        .iter()
        .map(|own| {
            let shift = |place: Place, by: i32| match place {
                Place::Fixed(start, end) => {
                    Place::Fixed((start + by).min(MOST), (end + by).min(MOST + 1))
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
            taken.take(a..b, c..d);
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
            Step::Content => {
                matches!(min, Limit::Min | Limit::Max)
                    || min == Limit::Auto && given != Given::Size(Len::ZERO) && is_open(given)
            }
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
            let wanted = match step {
                Step::Intrinsic if is_open(given) => item.min.max(item.least),
                Step::Intrinsic => item.least,
                Step::Content | Step::Limit => item.min,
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
        let template = |property: Property, lent: &Option<Lent>, whole, room, gap| {
            let value = style.get(property);
            let Some(lent) = lent else {
                return Template::read(value, whole, room, gap);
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
        let row_areas = areas.all.iter().map(|own| (own.0, own.1.clone())).collect();
        let column_areas = areas.all.iter().map(|own| (own.0, own.2.clone())).collect();
        let limit = |lent: &Option<Lent>| lent.as_ref().map(|lent| lent.lines.len() as i32 - 1);
        let limits = (limit(&borrowed.block), limit(&borrowed.inline));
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
        let (mut made, mut before, mut count) =
            place_items(&places, explicit, has(Word::COLUMN), has(Word::DENSE));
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
        let items: Vec<Item> = children
            .iter()
            .zip(made)
            .map(|(id, (rows, columns))| Item {
                id: *id,
                rows: rows.start as usize..rows.end as usize,
                columns: columns.start as usize..columns.end as usize,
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
                let mut names: Vec<Vec<Atom>> = (span.start..=span.end)
                    .map(|line| lines.names_at(line as i32 - before))
                    .collect();
                if is_column && self.axes(item.id).is_reversed != axes.is_reversed {
                    names.reverse();
                }
                let borrowed = self.borrowed(item.id);
                let old = if is_column {
                    borrowed.inline
                } else {
                    borrowed.block
                };
                let tracks = old
                    .filter(|old| old.lines == names && old.gap == gap)
                    .map_or(Vec::new(), |old| old.tracks);
                let lent = Lent {
                    lines: names,
                    gap,
                    tracks,
                };
                self.lend(item.id, is_column, Some(lent));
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
                PlacedOut {
                    id,
                    columns: real(columns, before.1, count.1),
                    rows: real(rows, before.0, count.0),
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
        Plan {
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
    /// grids that borrow columns stand in for those grids.
    fn column_needs(&self, id: BoxId, plan: &Plan, axes: Axes, gap: Len) -> Vec<Need> {
        let shims = self.column_shims(id, plan, axes, None);
        let mut made = Vec::new();
        for (item, (_, shim)) in plan.items.iter().zip(shims) {
            if !self.is_subgrid(item.id, true, axes) {
                let tall = match plan.rows[item.rows.clone()] {
                    [
                        Track {
                            min: Limit::Fixed(min),
                            max: Limit::Fixed(max),
                        },
                    ] if min == max => Some(min),
                    _ => None,
                };
                let mut need = self.column_need(item, axes, &plan.columns, tall);
                need.least += shim;
                need.min += shim;
                need.max += shim;
                made.push(need);
                continue;
            }
            let none = Logical::new(None, None);
            let gaps = self.grid_gaps(item.id, none);
            let mut inner = self.grid_plan(item.id, none, Logical::new(None, None), gaps);
            inner.columns = plan.columns[item.columns.clone()].to_vec();
            let mut needs = self.column_needs(item.id, &inner, self.axes(item.id), gaps.inline);
            if self.axes(item.id).is_reversed != axes.is_reversed {
                let count = item.columns.len();
                for need in &mut needs {
                    need.span = count - need.span.end..count - need.span.start;
                }
            }
            let edges = self.subgrid_edges(item.id, true, axes, None);
            made.extend(borrowed_needs(
                needs,
                &item.columns,
                edges,
                gaps.inline - gap,
            ));
        }
        made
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
            if place.word != Word::BASELINE
                || self.is_subgrid(item.id, true, axes)
                || self.is_cyclic(item.id, axes, true, &plan.columns[item.columns.clone()])
            {
                return None;
            }
            let base = columns.map(|columns| columns.area(&item.columns).1);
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
                let shim = line.map(|line| {
                    shared[line_track(span, line)][usize::from(line.is_end)] - line.line
                });
                (line.map(|line| line.is_end), shim.unwrap_or_default())
            })
            .collect()
    }

    /// Reports whether the size of an item follows that of tracks that follow
    /// the size of their items, so that it cannot be aligned by its base line.
    fn is_cyclic(&self, item: BoxId, axes: Axes, is_column: bool, tracks: &[Track]) -> bool {
        let (along, across) = size_names(axes);
        let (size, least, most) = if is_column { along } else { across };
        let style = self.style(item);
        [size, least, most]
            .into_iter()
            .any(|name| style.get(name).has_percent())
            && tracks
                .iter()
                .any(|track| !matches!((track.min, track.max), (Limit::Fixed(_), Limit::Fixed(_))))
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

    /// Returns the smallest height with margins an item of a height with margins
    /// asks of its rows, which depends on what they are.
    fn smallest_row(&self, id: BoxId, axes: Axes, base: Len, span: &[Track], whole: Len) -> Len {
        let style = self.style(id);
        let (_, (size, least, _)) = size_names(axes);
        if !style.get(size).is(Word::AUTO) && !style.get(size).has_percent() {
            return whole;
        }
        let margins = self.plain_margins(id, axes, Some(base)).block();
        let frame = self.frame_along(id, axes, false, Some(base));
        if !style.get(least).is(Word::AUTO) {
            let given = length(style.get(least), None).unwrap_or_default();
            let given = if style.word(Property::BOX_SIZING) == Word::BORDER_BOX {
                given.max(frame)
            } else {
                given + frame
            };
            return margins + given;
        }
        let is_flexible = span.iter().any(|track| matches!(track.max, Limit::Flex(_)));
        let has_auto = span.iter().any(|track| matches!(track.min, Limit::Auto));
        if self.tree[id].is(flag::CLIPS) || !has_auto || is_flexible && span.len() > 1 {
            return margins + frame;
        }
        let limit = span
            .iter()
            .try_fold(Len::ZERO, |sum, track| match track.max {
                Limit::Fixed(own) => Some(sum + own),
                _ => None,
            });
        limit.map_or(whole, |limit| whole.min(limit.max(margins + frame)))
    }

    /// Returns what the items of a grid need from its rows, with its columns
    /// sized, and the base line of each of its items that is aligned by it.
    fn row_needs(
        &self,
        id: BoxId,
        plan: &Plan,
        columns: &Tracks,
        gaps: Logical,
    ) -> (Vec<Need>, Vec<Option<Baseline>>) {
        let axes = self.axes(id);
        let mut needs = Vec::with_capacity(plan.items.len());
        let mut baselines: Vec<Option<Baseline>> = Vec::with_capacity(plan.items.len());
        let mut borrowed = Vec::new();
        for item in &plan.items {
            let (_, own) = columns.area(&item.columns);
            let area = Logical::new(Some(own), None);
            if self.is_subgrid(item.id, true, axes) {
                self.lend_tracks(id, item, true, columns, gaps.inline, own);
            }
            if self.is_subgrid(item.id, false, axes) {
                baselines.push(None);
                borrowed.push((item, own));
                continue;
            }
            let room = self.area_space(id, item.id, axes, area);
            let fragment = self.layout(item.id, &room);
            let margins = self.plain_margins(item.id, axes, area.inline);
            let size = fragment.logical(axes).block;
            let place = self.item_places(id, item.id).block;
            let auto = self.margins(item.id, axes, area.inline);
            let span = &plan.rows[item.rows.clone()];
            let is_aligned =
                place.word == Word::BASELINE && !self.is_cyclic(item.id, axes, false, span);
            let is_aligned = is_aligned && auto.start.is_some() && auto.end.is_some();
            let line = is_aligned.then(|| {
                let is_far = axes.is_flipped;
                let mut own = self.item_baseline(id, &fragment, true, is_far, place.is_last);
                own.line += if own.is_end {
                    margins.end
                } else {
                    margins.start
                };
                own
            });
            baselines.push(line);
            let whole = size + margins.block();
            needs.push(Need {
                span: item.rows.clone(),
                least: self.smallest_row(item.id, axes, own, span, whole),
                min: whole,
                max: whole,
            });
        }
        let spans = plan.items.iter().map(|item| &item.rows);
        let lines = shared_lines(spans, &baselines, plan.rows.len());
        let aligned = baselines.iter().enumerate();
        let aligned = aligned.filter(|(at, _)| !self.is_subgrid(plan.items[*at].id, false, axes));
        for (need, (_, line)) in needs.iter_mut().zip(aligned) {
            if let Some(line) = line {
                let more =
                    lines[line_track(&need.span, *line)][usize::from(line.is_end)] - line.line;
                need.least += more;
                need.min += more;
                need.max += more;
            }
        }
        for (item, width) in borrowed {
            let edges = self.subgrid_edges(item.id, false, axes, Some(width));
            let across = self.subgrid_edges(item.id, true, axes, Some(width));
            let width = (width - across.0 - across.1).or_zero();
            let content = Logical::new(Some(width), None);
            let inner_gaps = self.grid_gaps(item.id, content);
            let room = Logical::new(Some((width, false)), None);
            let mut inner = self.grid_plan(item.id, content, room, inner_gaps);
            inner.rows = plan.rows[item.rows.clone()].to_vec();
            let inner_columns = self.grid_columns(item.id, &inner, width, inner_gaps.inline);
            let (own, _) = self.row_needs(item.id, &inner, &inner_columns, inner_gaps);
            let more = inner_gaps.block - gaps.block;
            needs.extend(borrowed_needs(own, &item.rows, edges, more));
        }
        (needs, baselines)
    }

    /// Lends the columns, with `is_column`, or rows of a grid to one of its
    /// items.
    fn lend_tracks(
        &self,
        id: BoxId,
        item: &Item,
        is_column: bool,
        tracks: &Tracks,
        gap: Len,
        base: Len,
    ) {
        let axes = self.axes(id);
        let borrowed = self.borrowed(item.id);
        let (lent, span) = if is_column {
            (borrowed.inline, &item.columns)
        } else {
            (borrowed.block, &item.rows)
        };
        let Some(mut lent) = lent else { return };
        let edges = self.subgrid_edges(item.id, is_column, axes, Some(base));
        let (origin, size) = tracks.area(span);
        let origin = origin + edges.0;
        let whole = (size - edges.0 - edges.1).or_zero();
        let content = if is_column {
            Logical::new(Some(whole), None)
        } else {
            Logical::new(Some(base), Some(whole))
        };
        let inner = self.grid_gaps(item.id, content);
        let inner = if is_column { inner.inline } else { inner.block };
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
                (start, (end - start).or_zero())
            })
            .collect();
        if is_column && self.axes(item.id).is_reversed != axes.is_reversed {
            lent.tracks.reverse();
            for track in &mut lent.tracks {
                track.0 = whole - track.0 - track.1;
            }
        }
        self.lend(item.id, is_column, Some(lent));
    }

    /// Sizes and places the columns of a grid whose content has a width.
    fn grid_columns(&self, id: BoxId, plan: &Plan, width: Len, gap: Len) -> Tracks {
        if let Some(lent) = self.borrowed(id).inline
            && !lent.tracks.is_empty()
        {
            return Tracks::lent(&lent);
        }
        let axes = self.axes(id);
        let justify = align::read(self.style(id).get(Property::JUSTIFY_CONTENT));
        let needs = self.column_needs(id, plan, axes, gap);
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

    /// Returns what an item needs from its columns.
    fn column_need(&self, item: &Item, axes: Axes, tracks: &[Track], tall: Option<Len>) -> Need {
        let id = item.id;
        let (_, (height, ..)) = size_names(axes);
        let follows = tall.filter(|_| {
            (self.tree[id].is_replaced() || self.asked_ratio(id).is_some())
                && self.style(id).get(height).has_percent()
                && self.style(id).get(size_names(axes).0.0).is(Word::AUTO)
        });
        let own = match follows {
            Some(tall) => {
                let mut space = self.space_in(id, axes, Logical::new(None, Some(tall)));
                space.is_tight = true;
                let wide = self.layout(id, &space).logical(axes).inline;
                Range::just(wide + self.plain_margins(id, axes, None).inline())
            }
            None => self.outer_range(id, axes),
        };
        let style = self.style(id);
        let ((size, least, _), _) = size_names(axes);
        let span = &tracks[item.columns.clone()];
        let is_flexible = span.iter().any(|track| matches!(track.max, Limit::Flex(_)));
        let has_auto = span.iter().any(|track| matches!(track.min, Limit::Auto));
        let is_open = style.get(size).is(Word::AUTO) || style.get(size).has_percent();
        let margins = self.plain_margins(id, axes, None).inline();
        let smallest = if !is_open {
            own.min
        } else if style.get(least).is(Word::AUTO) {
            let is_free =
                self.tree[id].is(flag::CLIPS) || !has_auto || is_flexible && item.columns.len() > 1;
            if is_free {
                margins + self.frame_along(id, axes, true, None)
            } else {
                let limit = span
                    .iter()
                    .try_fold(Len::ZERO, |sum, track| match track.max {
                        Limit::Fixed(own) => Some(sum + own),
                        _ => None,
                    });
                limit.map_or(own.min, |limit| own.min.min(limit))
            }
        } else {
            let frame = self.frame_along(id, axes, true, None);
            let given = length(style.get(least), None);
            let given = given.unwrap_or_default();
            let given = if style.word(Property::BOX_SIZING) == Word::BORDER_BOX {
                given.max(frame)
            } else {
                given + frame
            };
            (margins + given).min(own.max.max(margins + given))
        };
        Need {
            span: item.columns.clone(),
            least: smallest,
            min: own.min,
            max: own.max,
        }
    }

    /// Returns the sizes a grid asks for.
    pub fn grid_range(&self, id: BoxId) -> Range {
        let axes = self.axes(id);
        let none = Logical::new(None, None);
        let gaps = self.grid_gaps(id, none);
        let plan = self.grid_plan(id, none, Logical::new(None, None), gaps);
        let needs = self.column_needs(id, &plan, axes, gaps.inline);
        let count = plan.gone_columns.iter().filter(|gone| !**gone).count() as i32;
        let all = Len(gaps.inline.0 * (count - 1).max(0));
        let sum = |given: Given| {
            let gap = gaps.inline;
            let sizes = size_tracks(&plan.columns, &needs, given, gap, (Len::ZERO, None), false);
            sizes.into_iter().sum::<Len>() + all
        };
        let (min, max) = (sum(Given::Min), sum(Given::Max));
        Range {
            min,
            max: max.max(min),
        }
    }

    /// Reads how an item is put along and across lines.
    fn item_places(&self, id: BoxId, child: BoxId) -> Logical<Placement> {
        let (own, around) = (self.style(child), self.style(id));
        let justify = (Property::JUSTIFY_SELF, Property::JUSTIFY_ITEMS);
        let align = (Property::ALIGN_SELF, Property::ALIGN_ITEMS);
        let is_natural = self.tree[child].is_replaced();
        let settle = |mut place: Placement| {
            if place.word == Word::NORMAL {
                place.word = if is_natural || self.asked_ratio(child).is_some() {
                    Word::START
                } else {
                    Word::STRETCH
                };
            }
            place
        };
        Logical::new(
            settle(align::of_item(own, around, justify)),
            settle(align::of_item(own, around, align)),
        )
    }

    /// Returns the room for an item in an area whose height may not be known.
    fn area_space(&self, id: BoxId, item: BoxId, axes: Axes, area: Logical<Option<Len>>) -> Space {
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
        let lent = self.borrowed(item);
        let is_borrowing = |is_column: bool| {
            let own = if is_column { &lent.inline } else { &lent.block };
            own.is_some() && self.is_subgrid(item, is_column, axes)
        };
        if places.inline.word == Word::STRETCH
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
        if places.block.word == Word::STRETCH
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

    /// Lays out a grid.
    pub fn layout_grid(&self, id: BoxId, space: &Space) -> Fragment {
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
        let most = most.map(|most| (most - frame.block()).or_zero());
        let room = Logical::new(
            Some((width, false)),
            height
                .or(most)
                .map(|own| (own, false))
                .or_else(|| (least > Len::ZERO).then_some((least, true))),
        );
        let plan = self.grid_plan(id, content, room, gaps);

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
        let columns = self.grid_columns(id, &plan, width, gaps.inline);
        let (needs, baselines) = self.row_needs(id, &plan, &columns, gaps);
        let spans = plan.items.iter().map(|item| &item.rows);
        let lines = shared_lines(spans, &baselines, plan.rows.len());
        let lent_rows = self
            .borrowed(id)
            .block
            .filter(|lent| !lent.tracks.is_empty())
            .map(|lent| Tracks::lent(&lent));
        let given = match height {
            Some(height) => Given::Size(height + hidden_gaps(&plan.gone_rows, gaps.block)),
            None => Given::Max,
        };
        let row_sizes = lent_rows.as_ref().map_or_else(
            || {
                size_tracks(
                    &plan.rows,
                    &needs,
                    given,
                    gaps.block,
                    (least, most),
                    is_stretched(align),
                )
            },
            |lent| lent.sizes.clone(),
        );
        let used = sum(&row_sizes, &plan.gone_rows, gaps.block);
        let block = self.block_size(id, space, &frame, inline, used + frame.block());
        let inner = (block - frame.block()).or_zero();
        let is_percent = style.get(Property::GRID_TEMPLATE_ROWS).has_percent()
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
            let tracks = self.grid_plan(id, content, room, gaps).rows;
            let sizes = size_tracks(
                &tracks,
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
        for item in &plan.items {
            if self.is_subgrid(item.id, false, axes) {
                let width = columns.area(&item.columns).1;
                self.lend_tracks(id, item, false, &rows, gaps.block, width);
            }
        }
        let mut builder = Builder::new(id, axes, frame);
        builder.is_definite = height.is_some();
        let (left, start) = (frame.left(), frame.start());
        let (mut rows, mut block, mut inner) = (rows, block, inner);
        if let Some(pages) = space.pages.filter(|_| !is_lent) {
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
                        grows: plan.rows[item.rows.clone()]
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
                    before: Len::ZERO,
                    after: Len::ZERO,
                    ..Band::default()
                })
                .collect();
            let pages = self.pages_inside(id, &frame, pages).from(start);
            let moved = self.page_rows(pages, axes, &spans, &pieces);
            for (at, down) in moved.rows.iter().enumerate() {
                rows.starts[at] += *down;
                rows.sizes[at] += moved.grown[at];
            }
            if height.is_some() && space.fixed.block.is_none() {
                block = self.paged_block(id, &frame, space.pages, Len::ZERO, block);
            }
            if height.is_none() {
                block += moved.all;
                inner += moved.all;
            }
        }
        let first_row = plan.items.iter().map(|item| item.rows.start).min();
        let last_row = plan.items.iter().map(|item| item.rows.end).max();
        let mut offers = [Offers::default(); 2];
        let shims = self.column_shims(id, &plan, axes, Some(&columns));
        for ((item, line), shim) in plan.items.iter().zip(&baselines).zip(shims) {
            let (from, own_width) = columns.area(&item.columns);
            let (top, own_height) = rows.area(&item.rows);
            let area = Logical::new(Some(own_width), Some(own_height));
            let room = self.area_space(id, item.id, axes, area);
            let mut room = room;
            if let Some(pages) = space.pages {
                let pages = self.pages_inside(id, &frame, pages).from(start + top);
                room.pages = self.pages_of(item.id, axes, pages, Len::ZERO);
            }
            let fragment = self.layout(item.id, &room);
            let size = fragment.logical(axes);
            let margins = self.margins(item.id, axes, area.inline);
            let mut places = self.item_places(id, item.id);
            if let Some(line) = line {
                places.block.is_last = line.is_end;
            }
            if let Some(is_end) = shim.0 {
                places.inline.is_last = is_end;
            }
            let own = self.axes(item.id);
            let (before, after) = if axes.is_reversed {
                (margins.right, margins.left)
            } else {
                (margins.left, margins.right)
            };
            let along = place_in(
                places.inline,
                own_width,
                size.inline,
                (before, after),
                axes.is_against(own, true),
                Some(!axes.is_reversed),
            );
            let along = if places.inline.is_last {
                along - shim.1
            } else {
                along + shim.1
            };
            let mut down = place_in(
                places.block,
                own_height,
                size.block,
                (margins.start, margins.end),
                axes.is_against(own, false),
                None,
            );
            if let Some(line) = line {
                let more =
                    lines[line_track(&item.rows, *line)][usize::from(line.is_end)] - line.line;
                down += if line.is_end { -more } else { more };
            }
            let along = from + along;
            let along = if axes.is_reversed {
                width - along - size.inline
            } else {
                along
            };
            let at = Logical::new(left + along, start + top + down);
            let edges = [
                Some(item.rows.start) == first_row,
                Some(item.rows.end) == last_row,
            ];
            for (is_last, offers) in [false, true].into_iter().zip(&mut offers) {
                if edges[usize::from(is_last)] {
                    let own = self.item_baseline(id, &fragment, true, axes.is_flipped, is_last);
                    let place = at.block + own.from_start(size.block);
                    offers.add(place, line.map(|line| line.is_end), is_last);
                }
            }
            builder.add(at, fragment);
        }
        builder.baseline = offers[0].best();
        builder.last_baseline = offers[1].best();
        let outer = axes.physical(Logical::new(inline, block));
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
                    columns.between(out.columns, (-before, width + after)),
                    rows.between(out.rows, (-padding.start, inner + padding.end)),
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
) -> Vec<[Len; 2]> {
    let mut made = vec![[Len::ZERO; 2]; count];
    for (span, line) in spans.zip(lines) {
        if let Some(line) = line {
            let own = &mut made[line_track(span, *line)][usize::from(line.is_end)];
            *own = (*own).max(line.line);
        }
    }
    made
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
