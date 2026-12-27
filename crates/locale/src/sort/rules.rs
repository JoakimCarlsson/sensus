//! What languages change in the order of characters, written in the syntax of
//! CLDR.

use super::root::{IMPLICIT, LAST, Root};
use super::{CaseFirst, Element};
use crate::data::text;
use std::collections::{HashMap, HashSet};
use unicode::Form;

/// The characters after the first of sequences that sort as one, with their
/// elements.
pub(super) type Sequences = Vec<(Vec<char>, Vec<Element>)>;

/// The usual weight of accents: none.
const NO_ACCENT: u32 = 32 << 16;

/// The usual weight of case and form: lower case.
const NO_CASE: u32 = 2 << 16;

/// What rules call the place where currency signs start.
const FIRST_CURRENCY: &str = "\u{fdd1}€";

/// Weights that rules add to one kind of weights. While rules are read, the
/// lower half of a weight is the number of the rule that added it.
#[derive(Default)]
struct Level {
    /// The added weights after each weight of the table, in order.
    lists: HashMap<u32, Vec<u32>>,
    /// The number of added weights.
    count: u32,
}

impl Level {
    /// Adds a weight directly after another one.
    fn insert_after(&mut self, (anchor, own): (u32, u32)) -> (u32, u32) {
        self.count += 1;
        let list = self.lists.entry(anchor).or_default();
        let at = list.iter().rposition(|other| *other == own);
        list.insert(at.map_or(0, |at| at + 1), self.count);
        (anchor, self.count)
    }

    /// Returns the weight before another one, given the one of the table before
    /// its anchor.
    fn before(&self, (anchor, own): (u32, u32), previous: u32) -> (u32, u32) {
        let list = self.lists.get(&anchor);
        let at = list.and_then(|list| list.iter().position(|other| *other == own));
        match (at, list) {
            (Some(0), _) => (anchor, 0),
            (Some(at), Some(list)) => (anchor, list[at - 1]),
            _ => {
                let last = self.lists.get(&previous).and_then(|list| list.last());
                (previous, last.copied().unwrap_or(0))
            }
        }
    }

    /// Returns the place of every added weight among those with its anchor.
    fn places(&self) -> Vec<u32> {
        let mut places = vec![0; self.count as usize + 1];
        for list in self.lists.values() {
            for (at, own) in list.iter().enumerate() {
                places[*own as usize] = at as u32 + 1;
            }
        }
        places
    }
}

/// Splits a weight of letters.
fn split(weight: u64) -> (u32, u32) {
    ((weight >> 32) as u32, weight as u32)
}

/// Joins what [`split`] returns.
fn join((anchor, own): (u32, u32)) -> u64 {
    u64::from(anchor) << 32 | u64::from(own)
}

/// Splits a weight of accents or case.
fn split_small(weight: u32) -> (u32, u32) {
    (weight >> 16, weight & 0xffff)
}

/// Joins what [`split_small`] returns.
fn join_small((anchor, own): (u32, u32)) -> u32 {
    anchor << 16 | own
}

/// What a language changes.
#[derive(Default)]
pub(super) struct Tailoring {
    /// Where the elements of characters start, and how many there are.
    singles: HashMap<char, (u32, u32)>,
    /// Those elements.
    elements: Vec<Element>,
    /// The sequences that start with a character.
    pub(super) sequences: HashMap<char, Sequences>,
    /// The elements of characters after certain other ones.
    pub(super) contexts: HashMap<char, Vec<(char, Vec<Element>)>>,
    /// The characters that start no sequences of the table.
    pub(super) suppressed: HashSet<char>,
    /// Which case comes first.
    pub(super) case_first: Option<CaseFirst>,
    /// Whether punctuation is ignored.
    pub(super) is_shifted: bool,
    /// Whether accents are compared from the end.
    pub(super) is_backwards: bool,
    /// The first and last weights of scripts with their places.
    ranges: Vec<(u32, u32, u8)>,
    /// The place of letters of other scripts.
    others: u8,
}

/// What reads rules.
struct Reader<'r> {
    /// The weights that languages share.
    root: &'r Root,
    /// What was read.
    found: Tailoring,
    /// The added weights of letters.
    letters: Level,
    /// The added weights of accents.
    accents: Level,
    /// The added weights of case and form.
    cases: Level,
    /// The elements the next rule goes after.
    current: Vec<Element>,
}

/// Reports whether a character between rules means nothing.
fn is_space(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{200e}' | '\u{200f}')
}

/// Reads text up to the next sign that is not quoted.
fn read_text(chars: &[char], at: &mut usize) -> String {
    let mut result = String::new();
    let mut is_quoted = false;
    while let Some(c) = chars.get(*at).copied() {
        *at += 1;
        match c {
            '\'' if chars.get(*at) == Some(&'\'') => {
                *at += 1;
                result.push('\'');
            }
            '\'' => is_quoted = !is_quoted,
            '\\' => {
                let length = match chars.get(*at) {
                    Some('u') => 4,
                    Some('U') => 8,
                    _ => 0,
                };
                let end = (*at + 1 + length).min(chars.len());
                let digits: String = chars[(*at + 1).min(end)..end].iter().collect();
                let code = u32::from_str_radix(&digits, 16).ok();
                match code.and_then(char::from_u32) {
                    Some(c) if length > 0 => result.push(c),
                    _ => result.extend(chars.get(*at)),
                }
                *at = end;
            }
            _ if is_quoted => result.push(c),
            '&' | '<' | '=' | '/' | '|' | '[' => {
                *at -= 1;
                break;
            }
            c if is_space(c) => {}
            c => result.push(c),
        }
    }
    unicode::normalize(&result, Form::Nfd).into_owned()
}

/// Reads what is in brackets, with brackets inside.
fn read_option(chars: &[char], at: &mut usize) -> String {
    let start = *at + 1;
    let mut depth = 0;
    while let Some(c) = chars.get(*at) {
        *at += 1;
        match c {
            '[' => depth += 1,
            ']' => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            break;
        }
    }
    chars[start..at.saturating_sub(1).max(start)]
        .iter()
        .collect()
}

/// Returns the characters of a list, in which `-` makes ranges.
fn expand(list: &str) -> Vec<char> {
    let mut result: Vec<char> = Vec::new();
    let mut chars = list.chars();
    while let Some(c) = chars.next() {
        match (c, result.last().copied(), chars.clone().next()) {
            ('-', Some(first), Some(last)) => {
                chars.next();
                result.extend((first..=last).skip(1));
            }
            _ => result.push(c),
        }
    }
    result
}

/// Returns 0 for text in lower case, 2 for upper case and 1 for both, as the
/// weights of its letters tell.
fn case_of(root: &Root, text: &str) -> u8 {
    let mut elements = Vec::new();
    for c in unicode::normalize(text, Form::Nfd).chars() {
        root.add_single(c, &mut elements);
    }
    let mut letters = elements.iter().filter(|own| own.first != 0);
    let Some(first) = letters.next() else {
        return 0;
    };
    if letters.all(|own| own.case == first.case) {
        first.case
    } else {
        1
    }
}

impl Reader<'_> {
    /// Returns the elements of a text with the rules read so far.
    fn look_up(&self, text: &str) -> Vec<Element> {
        let chars: Vec<char> = text.chars().collect();
        let mut found = Vec::new();
        let mut at = 0;
        while at < chars.len() {
            let own = self.found.sequences.get(&chars[at]);
            let common = self.root.sequences.get(&chars[at]);
            let all = own.into_iter().chain(common).flatten();
            let fitting = all.filter(|(rest, _)| chars[at + 1..].starts_with(rest));
            let longest = fitting.reduce(|best, next| {
                if next.0.len() > best.0.len() {
                    next
                } else {
                    best
                }
            });
            if let Some((rest, elements)) = longest {
                found.extend(elements);
                at += 1 + rest.len();
                continue;
            }
            match self.found.single(chars[at]) {
                Some(own) => found.extend(own),
                None => self.root.add_single(chars[at], &mut found),
            }
            at += 1;
        }
        found
    }

    /// Goes to a place that has a name.
    fn go_to(&mut self, name: &str) {
        let element = match name {
            "last regular" => Element {
                first: u64::from(LAST) << 32,
                second: NO_ACCENT,
                third: NO_CASE,
                ..Element::default()
            },
            "last primary ignorable" => Element {
                second: 0x3fe << 16,
                third: NO_CASE,
                ..Element::default()
            },
            "last secondary ignorable" => Element {
                third: 0x1f << 16,
                ..Element::default()
            },
            _ => Element::default(),
        };
        self.current = vec![element];
    }

    /// Goes to the place before the current one.
    fn go_before(&mut self, strength: u8) {
        self.cut(strength);
        let Some(last) = self.current.last_mut() else {
            return;
        };
        match strength {
            1 => {
                let place = split(last.first);
                let letters = &self.root.letters;
                let at = letters.partition_point(|letter| *letter < place.0);
                let previous = at.checked_sub(1).map_or(0, |at| letters[at]);
                last.first = join(self.letters.before(place, previous));
            }
            2 => {
                let place = split_small(last.second);
                let previous = place.0.saturating_sub(1);
                last.second = join_small(self.accents.before(place, previous));
            }
            _ => {
                let place = split_small(last.third);
                let previous = place.0.saturating_sub(1);
                last.third = join_small(self.cases.before(place, previous));
            }
        }
    }

    /// Drops the elements at the end that a difference of a strength does not
    /// go after.
    fn cut(&mut self, strength: u8) {
        while self.current.len() > 1
            && let Some(last) = self.current.last()
            && (strength == 1 && last.first == 0
                || strength == 2 && last.first == 0 && last.second == 0)
        {
            self.current.pop();
        }
    }

    /// Goes on to a new place after the current one.
    fn step(&mut self, strength: u8) {
        self.cut(strength);
        let Some(last) = self.current.last_mut() else {
            return;
        };
        match strength {
            1 => {
                last.first = join(self.letters.insert_after(split(last.first)));
                (last.second, last.third) = (NO_ACCENT, NO_CASE);
            }
            2 => {
                last.second = join_small(self.accents.insert_after(split_small(last.second)));
                last.third = NO_CASE;
            }
            3 => last.third = join_small(self.cases.insert_after(split_small(last.third))),
            _ => {}
        }
    }

    /// Gives a text the current elements and those of what it stands for more.
    fn assign(&mut self, before: Option<&str>, text: &str, more: &str) {
        let case = case_of(self.root, text);
        for element in &mut self.current {
            element.case = if element.first == 0 { 0 } else { case };
        }
        let mut elements = self.current.clone();
        elements.extend(self.look_up(more));
        let mut chars = text.chars();
        let Some(first) = chars.next() else {
            return;
        };
        let rest: Vec<char> = chars.collect();
        if let Some(prefix) = before.and_then(|before| before.chars().last()) {
            let all = self.found.contexts.entry(first).or_default();
            all.push((prefix, elements));
        } else if rest.is_empty() {
            let start = self.found.elements.len() as u32;
            let place = (start, elements.len() as u32);
            self.found.elements.extend(elements);
            self.found.singles.insert(first, place);
        } else {
            let all = self.found.sequences.entry(first).or_default();
            all.retain(|(own, _)| *own != rest);
            all.push((rest, elements));
        }
    }

    /// Takes over an option.
    fn set(&mut self, option: &str) {
        let (name, value) = option.split_once(' ').unwrap_or((option, ""));
        match (name, value.trim()) {
            ("import", name) => self.read(name),
            ("caseFirst", "upper") => self.found.case_first = Some(CaseFirst::Upper),
            ("caseFirst", "lower") => self.found.case_first = Some(CaseFirst::Lower),
            ("alternate", value) => self.found.is_shifted = value == "shifted",
            ("backwards", _) => self.found.is_backwards = true,
            ("reorder", scripts) => self.found.set_order(self.root, scripts),
            ("suppressContractions", set) => {
                let set = set.trim_matches(['[', ']']);
                let set = unicode::normalize(set, Form::Nfd);
                self.found.suppressed.extend(expand(&set));
            }
            _ => {}
        }
    }

    /// Reads a place to go to.
    fn read_place(&mut self, chars: &[char], at: &mut usize) {
        let mut before = None;
        loop {
            while chars.get(*at).copied().is_some_and(is_space) {
                *at += 1;
            }
            if chars.get(*at) != Some(&'[') {
                let text = read_text(chars, at);
                let text = if text == FIRST_CURRENCY { "¤" } else { &text };
                self.current = self.look_up(text);
                break;
            }
            let option = read_option(chars, at);
            match option.strip_prefix("before ") {
                Some(strength) => before = strength.trim().parse().ok(),
                None => {
                    self.go_to(&option);
                    break;
                }
            }
        }
        if self.current.is_empty() {
            self.current.push(Element::default());
        }
        if let Some(strength) = before {
            self.go_before(strength);
        }
    }

    /// Reads the rules with a name such as `de-u-co-phonebk`.
    fn read(&mut self, name: &str) {
        let (tag, kind) = name.split_once("-u-co-").unwrap_or((name, "standard"));
        let all = text(&format!("sort/{tag}"));
        let mut lines = all.lines().filter_map(|line| line.split_once('\t'));
        let Some((_, rules)) = lines.find(|(own, _)| *own == kind) else {
            return;
        };
        let chars: Vec<char> = rules.chars().collect();
        let mut at = 0;
        while let Some(c) = chars.get(at).copied() {
            match c {
                '[' => {
                    let option = read_option(&chars, &mut at);
                    self.set(&option);
                }
                '&' => {
                    at += 1;
                    self.read_place(&chars, &mut at);
                }
                '<' | '=' => {
                    let signs = chars[at..].iter().take_while(|sign| **sign == c).count();
                    at += signs;
                    let strength = if c == '=' { 5 } else { signs as u8 };
                    self.read_rule(&chars, &mut at, strength);
                }
                _ => at += 1,
            }
        }
    }

    /// Reads what comes after the current place.
    fn read_rule(&mut self, chars: &[char], at: &mut usize, strength: u8) {
        if chars.get(*at) == Some(&'*') {
            *at += 1;
            for c in expand(&read_text(chars, at)) {
                self.step(strength);
                self.assign(None, c.encode_utf8(&mut [0; 4]), "");
            }
            return;
        }
        let mut text = read_text(chars, at);
        let mut before = None;
        if chars.get(*at) == Some(&'|') {
            *at += 1;
            before = Some(std::mem::replace(&mut text, read_text(chars, at)));
        }
        let mut more = String::new();
        if chars.get(*at) == Some(&'/') {
            *at += 1;
            more = read_text(chars, at);
        }
        self.step(strength);
        self.assign(before.as_deref(), &text, &more);
    }

    /// Puts places in order instead of the numbers of rules.
    fn finish(mut self) -> Tailoring {
        let (letters, accents, cases) = (
            self.letters.places(),
            self.accents.places(),
            self.cases.places(),
        );
        let fix = |element: &mut Element| {
            let (anchor, own) = split(element.first);
            element.first = join((anchor, letters[own as usize]));
            let (anchor, own) = split_small(element.second);
            element.second = join_small((anchor, accents[own as usize]));
            let (anchor, own) = split_small(element.third);
            element.third = join_small((anchor, cases[own as usize]));
        };
        self.found.elements.iter_mut().for_each(fix);
        let sequences = self.found.sequences.values_mut().flatten();
        sequences.flat_map(|(_, own)| own).for_each(fix);
        let contexts = self.found.contexts.values_mut().flatten();
        contexts.flat_map(|(_, own)| own).for_each(fix);
        self.found
    }
}

impl Tailoring {
    /// Reads the rules with a name such as `de-u-co-phonebk`.
    pub(super) fn new(root: &Root, name: &str) -> Tailoring {
        let mut reader = Reader {
            root,
            found: Tailoring::default(),
            letters: Level::default(),
            accents: Level::default(),
            cases: Level::default(),
            current: vec![Element::default()],
        };
        reader.read(name);
        reader.finish()
    }

    /// Returns the elements of a character that stands alone.
    pub(super) fn single(&self, c: char) -> Option<&[Element]> {
        let (start, count) = self.singles.get(&c)?;
        self.elements.get(*start as usize..)?.get(..*count as usize)
    }

    /// Takes over the order of scripts.
    fn set_order(&mut self, root: &Root, names: &str) {
        let names: Vec<&str> = names.split_whitespace().collect();
        let mut first = Vec::new();
        root.add_single('a', &mut first);
        let start = first.first().map_or(0, |own| split(own.first).0);
        let mut ranges = vec![(u32::MAX, 0, 0); names.len()];
        let mut widen = |name: &str, letter: u32| {
            if let Some(at) = names.iter().position(|own| *own == name) {
                let (first, last, _) = ranges[at];
                ranges[at] = (letter.min(first), letter.max(last), at as u8 + 1);
            }
        };
        root.each(|c, letter| {
            if letter == 0 {
                return;
            }
            if unicode::category(c).short_name() == "Nd" {
                widen("digit", letter);
            } else if letter >= start && c.is_alphabetic() {
                let script = unicode::script(c).code();
                widen(if script == "Hira" { "Kana" } else { script }, letter);
            }
        });
        widen("Hani", LAST);
        widen("Hani", IMPLICIT + (2 << 21) - 1);
        let others = names
            .iter()
            .position(|name| matches!(*name, "others" | "Zzzz"));
        self.others = others.unwrap_or(names.len()) as u8 + 1;
        self.ranges = ranges
            .into_iter()
            .filter(|(first, ..)| *first != u32::MAX)
            .collect();
        self.ranges.push((0, start - 1, 0));
    }

    /// Returns the weight of a letter with the place of its script before it.
    pub(super) fn reorder(&self, first: u64) -> u64 {
        if self.ranges.is_empty() || first == 0 {
            return first;
        }
        let letter = split(first).0;
        let mut ranges = self.ranges.iter();
        let own = ranges.find(|(first, last, _)| (*first..=*last).contains(&letter));
        u64::from(own.map_or(self.others, |(_, _, place)| *place)) << 56 | first
    }
}
