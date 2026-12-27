//! Which parts of a date a pattern shows, and finding the pattern of a language
//! for the parts a program wants.

/// The number of kinds of fields.
pub(super) const KINDS: usize = 11;

/// The kinds of fields, by which patterns are found in this order.
pub(super) const ERA: usize = 0;
pub(super) const YEAR: usize = 1;
pub(super) const MONTH: usize = 2;
pub(super) const WEEKDAY: usize = 3;
pub(super) const DAY: usize = 4;
pub(super) const PERIOD: usize = 5;
pub(super) const HOUR: usize = 6;
const MINUTE: usize = 7;
const SECOND: usize = 8;
pub(super) const FRACTION: usize = 9;
pub(super) const ZONE: usize = 10;

/// The kinds that make a date, as bits.
pub(super) const DATE_KINDS: u32 = (1 << PERIOD) - 1;

/// The kinds that make a time, as bits.
pub(super) const TIME_KINDS: u32 = !DATE_KINDS & ((1 << KINDS) - 1);

/// The distance of a field that a pattern has but nobody wants.
const EXTRA: i32 = 0x1_0000;

/// The distance of a field that a pattern lacks.
const MISSING: i32 = 0x1000;

/// A piece of a pattern.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Piece {
    /// A letter that stands for a part of a date, and how often it is repeated.
    Field(char, usize),
    /// Other text.
    Text(String),
}

/// Takes a pattern apart.
pub(super) fn pieces(pattern: &str) -> Vec<Piece> {
    let mut found = Vec::new();
    let mut text = String::new();
    let mut is_quoted = false;
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\'' {
            if chars.next_if_eq(&'\'').is_some() {
                text.push('\'');
            } else {
                is_quoted = !is_quoted;
            }
        } else if is_quoted || !c.is_ascii_alphabetic() {
            text.push(c);
        } else {
            if !text.is_empty() {
                found.push(Piece::Text(std::mem::take(&mut text)));
            }
            let mut count = 1;
            while chars.next_if_eq(&c).is_some() {
                count += 1;
            }
            found.push(Piece::Field(c, count));
        }
    }
    if !text.is_empty() {
        found.push(Piece::Text(text));
    }
    found
}

/// Writes text so that a pattern shows it as it is.
fn quote(text: &str) -> String {
    let doubled = text.replace('\'', "''");
    if text.contains(|c: char| c.is_ascii_alphabetic()) {
        format!("'{doubled}'")
    } else {
        doubled
    }
}

/// Puts a pattern together.
pub(super) fn unite(pieces: &[Piece]) -> String {
    let mut pattern = String::new();
    for piece in pieces {
        match piece {
            Piece::Field(letter, count) => pattern.extend(std::iter::repeat_n(*letter, *count)),
            Piece::Text(text) => pattern.push_str(&quote(text)),
        }
    }
    pattern
}

/// Returns the kind of field a letter stands for.
pub(super) fn kind_of(letter: char) -> Option<usize> {
    Some(match letter {
        'G' => ERA,
        'y' | 'Y' | 'u' | 'U' | 'r' => YEAR,
        'M' | 'L' => MONTH,
        'E' | 'c' | 'e' => WEEKDAY,
        'd' => DAY,
        'a' | 'b' | 'B' => PERIOD,
        'h' | 'H' | 'k' | 'K' => HOUR,
        'm' => MINUTE,
        's' => SECOND,
        'S' => FRACTION,
        'z' | 'v' | 'O' | 'V' | 'Z' | 'x' | 'X' => ZONE,
        _ => return None,
    })
}

/// Returns a number for how a field is written: positive for digits, negative
/// for names. The closer two numbers are, the more alike the fields look.
fn look_of(letter: char, count: usize) -> i32 {
    let width = count as i32;
    let name = match count {
        5 => -0x101,
        6 => -0x102,
        4 => -0x104,
        _ => -0x103,
    };
    match letter {
        'M' | 'y' | 'd' | 'h' | 'm' | 's' if letter != 'M' || count < 3 => 0x100 + width,
        'Y' | 'K' => 0x110 + width,
        'u' => 0x120 + width,
        'r' => 0x130 + width,
        'L' if count < 3 => 0x110 + width,
        'H' => 0x1a0 + width,
        'k' => 0x1b0 + width,
        'S' => 0x100 + width,
        'c' if count < 3 => 0x120 + width,
        'e' if count < 3 => 0x110 + width,
        'L' | 'e' | 'b' | 'O' => name - 0x10,
        'c' | 'v' => name - 0x20,
        'B' => name - 0x30,
        _ => name,
    }
}

/// The fields a pattern has.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Skeleton {
    /// The letter of each kind and how often it is repeated.
    fields: [Option<(char, usize)>; KINDS],
}

impl Skeleton {
    /// Returns the fields of a pattern.
    pub fn of(pattern: &str) -> Skeleton {
        let mut found = Skeleton::default();
        for piece in pieces(pattern) {
            if let Piece::Field(letter, count) = piece {
                found.set(letter, count);
            }
        }
        found
    }

    /// Adds a field.
    pub fn set(&mut self, letter: char, count: usize) {
        if let Some(kind) = kind_of(letter) {
            self.fields[kind] = Some((letter, count));
        }
    }

    /// Returns the field of the kind a letter belongs to, with its width.
    pub fn get(&self, letter: char) -> Option<(char, usize)> {
        self.fields[kind_of(letter)?]
    }

    /// Reports whether there are no fields.
    pub fn is_empty(&self) -> bool {
        self.fields.iter().all(Option::is_none)
    }

    /// Returns only the fields of the kinds that some letters belong to.
    #[must_use]
    pub fn only(&self, letters: &str) -> Skeleton {
        let kinds = letters.chars().filter_map(kind_of);
        self.masked(kinds.fold(0, |mask, kind| mask | 1 << kind))
    }

    /// Returns only the fields whose bits are set.
    pub(super) fn masked(&self, mask: u32) -> Skeleton {
        let mut found = self.clone();
        for (kind, field) in found.fields.iter_mut().enumerate() {
            if mask & 1 << kind == 0 {
                *field = None;
            }
        }
        found
    }

    /// Returns the fields as ranges use them: numbers have no width, and offsets
    /// are left out.
    pub(super) fn plain(&self) -> Skeleton {
        let mut found = self.clone();
        for (letter, count) in found.fields.iter_mut().flatten() {
            if matches!(letter, 'M' | 'L') && *count < 3 || matches!(letter, 'd' | 'm' | 's') {
                *count = 1;
            }
            if matches!(letter, 'h' | 'H' | 'k' | 'K' | 'B' | 'z') {
                *count = 1;
            }
        }
        if matches!(found.fields[ZONE], Some(('O', _))) {
            found.fields[ZONE] = None;
        }
        found
    }

    /// Returns the bits of the kinds there are.
    pub(super) fn mask(&self) -> u32 {
        let kinds = self.fields.iter().enumerate();
        kinds.fold(0, |mask, (kind, field)| {
            mask | u32::from(field.is_some()) << kind
        })
    }

    /// Adds what a clock of 12 hours needs and drops what one of 24 hours does
    /// not.
    fn settled(mut self) -> Skeleton {
        match self.fields[HOUR] {
            Some(('h' | 'K', _)) if self.fields[PERIOD].is_none() => {
                self.fields[PERIOD] = Some(('a', 1));
            }
            Some(('H' | 'k', _)) => self.fields[PERIOD] = None,
            _ => {}
        }
        if self.fields[MINUTE].is_some() && self.fields[FRACTION].is_some() {
            self.fields[SECOND].get_or_insert(('s', 1));
        }
        self
    }

    /// Returns how the fields look, 0 for those that are missing.
    fn looks(&self) -> [i32; KINDS] {
        self.fields
            .map(|field| field.map_or(0, |(letter, count)| look_of(letter, count)))
    }

    /// Returns the first letter.
    fn first(&self) -> char {
        let first = self.fields.iter().flatten().next();
        first.map_or('z', |(letter, _)| *letter)
    }

    /// Returns the length of the month and whether there is a weekday, which
    /// choose what goes between a date and a time.
    fn length(&self) -> &'static str {
        match (self.fields[MONTH], self.fields[WEEKDAY]) {
            (Some((_, 4)), Some(_)) => "full",
            (Some((_, 4)), None) => "long",
            (Some((_, 3)), _) => "medium",
            _ => "short",
        }
    }
}

/// A pattern for some fields.
struct Entry {
    /// The fields.
    skeleton: Skeleton,
    /// How they look.
    looks: [i32; KINDS],
    /// Whether the data names the fields apart from the pattern.
    is_named: bool,
    /// The pattern.
    pattern: String,
}

/// Finds patterns for fields.
pub(super) struct Generator {
    /// The patterns, those tried first first.
    entries: Vec<Entry>,
    /// The patterns that add a field of a kind to others: `{0}` is what there
    /// is, `{1}` the field and `{2}` its name.
    appends: Vec<String>,
    /// What separates seconds from their fractions.
    decimal: String,
}

/// The entries of the kinds in the data for adding fields and for their names.
const APPENDS: [(&str, &str); KINDS] = [
    ("Era", "era"),
    ("Year", "year"),
    ("Month", "month"),
    ("Day-Of-Week", "weekday"),
    ("Day", "day"),
    ("", "dayperiod"),
    ("Hour", "hour"),
    ("Minute", "minute"),
    ("Second", "second"),
    ("", "second"),
    ("Timezone", "zone"),
];

impl Generator {
    /// Takes over the patterns of a language: those without names, then those
    /// whose fields are named. `append` returns the pattern to add a field with
    /// and `name` the name of a field.
    pub(super) fn new<'t>(
        plain: impl Iterator<Item = &'t str>,
        named: impl Iterator<Item = (&'t str, &'t str)>,
        append: impl Fn(&str) -> Option<String>,
        name: impl Fn(&str) -> Option<String>,
        decimal: &str,
    ) -> Generator {
        let appends = APPENDS.iter().map(|(key, field)| {
            let pattern = append(key).unwrap_or_else(|| "{0} ├{2}: {1}┤".into());
            pattern.replace("{2}", &quote(&name(field).unwrap_or_default()))
        });
        let mut found = Generator {
            entries: Vec::new(),
            appends: appends.collect(),
            decimal: decimal.to_owned(),
        };
        for item in ["G", "y", "M", "E", "d", "a", "H", "m", "s", "S", "v"] {
            found.add(Skeleton::of(item), item, false);
        }
        for pattern in plain {
            found.add(Skeleton::of(pattern), pattern, false);
        }
        for (name, pattern) in named {
            found.add(Skeleton::of(name), pattern, true);
        }
        found.entries.sort_by_key(|entry| entry.skeleton.first());
        found
    }

    /// Adds a pattern. Named ones replace others for the same fields.
    fn add(&mut self, skeleton: Skeleton, pattern: &str, is_named: bool) {
        let skeleton = skeleton.settled();
        let looks = skeleton.looks();
        let entry = Entry {
            skeleton,
            looks,
            is_named,
            pattern: pattern.to_owned(),
        };
        match self.entries.iter_mut().find(|known| known.looks == looks) {
            Some(known) if is_named => *known = entry,
            Some(_) => {}
            None => self.entries.push(entry),
        }
    }

    /// Finds the pattern closest to the fields whose bits are set. Returns the
    /// bits of those it lacks too, and whether it has fields nobody wants.
    fn closest(&self, looks: &[i32; KINDS], mask: u32) -> Option<(&Entry, u32, bool)> {
        let mut best: Option<(&Entry, u32, bool)> = None;
        let mut least = i32::MAX;
        for entry in &self.entries {
            let (mut distance, mut missing, mut has_extra) = (0, 0, false);
            for kind in 0..KINDS {
                let wanted = if mask & 1 << kind == 0 {
                    0
                } else {
                    looks[kind]
                };
                match (wanted, entry.looks[kind]) {
                    (wanted, own) if wanted == own => {}
                    (0, _) => {
                        distance += EXTRA;
                        has_extra = true;
                    }
                    (_, 0) => {
                        distance += MISSING;
                        missing |= 1 << kind;
                    }
                    (wanted, own) => distance += (wanted - own).abs(),
                }
            }
            if distance <= least {
                least = distance;
                best = Some((entry, missing, has_extra));
            }
        }
        best
    }

    /// Gives the fields of a pattern the widths that are wanted. `named` holds
    /// the fields the data named for it.
    fn adjust(&self, pattern: &str, named: Option<&Skeleton>, wanted: &Skeleton) -> String {
        let mut found = pieces(pattern);
        for piece in &mut found {
            let Piece::Field(letter, count) = piece else {
                continue;
            };
            let Some(kind) = kind_of(*letter) else {
                continue;
            };
            let Some((own, width)) = wanted.fields[kind] else {
                continue;
            };
            let mut width = if own == 'E' { width.max(3) } else { width };
            if matches!(kind, MINUTE | SECOND) {
                width = *count;
            } else if let Some(named) = named {
                let known =
                    named.fields[kind].map_or(
                        0,
                        |(letter, count)| {
                            if letter == 'E' { count.max(3) } else { count }
                        },
                    );
                let is_number = look_of(*letter, *count) > 0;
                if known == width || is_number != (look_of(own, width) > 0) {
                    width = *count;
                }
            }
            if !matches!(kind, HOUR | MONTH | WEEKDAY | YEAR) {
                *letter = own;
            }
            *count = width;
        }
        unite(&found)
    }

    /// Adds the fraction to the seconds of a pattern.
    fn add_fraction(&self, pattern: &str, count: usize) -> String {
        let mut found = Vec::new();
        for piece in pieces(pattern) {
            let is_second = matches!(piece, Piece::Field('s', _));
            found.push(piece);
            if is_second {
                found.push(Piece::Text(self.decimal.clone()));
                found.push(Piece::Field('S', count));
            }
        }
        unite(&found)
    }

    /// Returns a pattern for the fields whose bits are set, putting together
    /// several if the language has none.
    fn compose(&self, wanted: &Skeleton, mask: u32) -> Option<String> {
        if mask == 0 {
            return None;
        }
        let looks = wanted.looks();
        let write = |entry: &Entry| {
            let named = entry.is_named.then_some(&entry.skeleton);
            self.adjust(&entry.pattern, named, wanted)
        };
        let (entry, mut missing, _) = self.closest(&looks, mask)?;
        let mut pattern = write(entry);
        while missing != 0 {
            let has_second = mask & 1 << SECOND != 0 && missing & 1 << SECOND == 0;
            if let Some((_, count)) = wanted.fields[FRACTION]
                && missing & 1 << FRACTION != 0
                && has_second
            {
                pattern = self.add_fraction(&pattern, count);
                missing &= !(1 << FRACTION);
                continue;
            }
            let (entry, still, _) = self.closest(&looks, missing)?;
            let found = missing & !still;
            if found == 0 {
                break;
            }
            let kind = found.ilog2() as usize;
            let append = &self.appends[kind];
            pattern = append
                .replace("{1}", &write(entry))
                .replace("{0}", &pattern);
            missing = still;
        }
        Some(pattern)
    }

    /// Returns the pattern for fields. `glue` returns the pattern that joins a
    /// date `{1}` and a time `{0}` of a length.
    pub(super) fn best(&self, wanted: &Skeleton, glue: impl Fn(&str) -> String) -> String {
        let wanted = wanted.clone().settled();
        let mask = wanted.mask();
        if let Some((entry, 0, false)) = self.closest(&wanted.looks(), mask) {
            let named = entry.is_named.then_some(&entry.skeleton);
            return self.adjust(&entry.pattern, named, &wanted);
        }
        let date = self.compose(&wanted, mask & DATE_KINDS);
        let time = self.compose(&wanted, mask & TIME_KINDS);
        match (date, time) {
            (Some(date), Some(time)) => glue(wanted.length())
                .replace("{1}", &date)
                .replace("{0}", &time),
            (date, time) => date.or(time).unwrap_or_default(),
        }
    }
}

/// Returns how far the fields of an interval are from those wanted, or nothing
/// if they are not the same.
pub(super) fn interval_distance(wanted: &Skeleton, own: &Skeleton) -> Option<usize> {
    let mut distance = 0;
    for kind in 0..KINDS {
        match (wanted.fields[kind], own.fields[kind]) {
            (None, None) => {}
            (Some((one, width)), Some((two, own))) => {
                if kind == HOUR && one != two || kind == MONTH && width == 5 && own != 5 {
                    return None;
                }
                let is_same = kind != MONTH || (width < 3) == (own < 3);
                distance += width.abs_diff(own) + if is_same { 0 } else { 0x100 };
            }
            _ => return None,
        }
    }
    Some(distance)
}

/// Gives the fields of an interval the widths that are wanted if they are
/// larger. `own` holds the fields the data has it for.
pub(super) fn widen(pattern: &str, wanted: &Skeleton, own: &Skeleton) -> Vec<Piece> {
    let mut found = pieces(pattern);
    for piece in &mut found {
        if let Piece::Field(letter, count) = piece
            && let Some(kind) = kind_of(*letter)
            && let (Some((name, wide)), Some((_, usual))) = (wanted.fields[kind], own.fields[kind])
        {
            let (wide, usual) = if kind == WEEKDAY {
                (wide.max(3), usual.max(3))
            } else {
                (wide, usual)
            };
            if kind != ZONE && *count == usual && wide > usual
                || kind == WEEKDAY && *count < 4 && wide > 3
            {
                *count = wide;
            }
            if matches!(kind, ZONE | PERIOD) || name == 'r' {
                *letter = name;
            }
        }
    }
    found
}
