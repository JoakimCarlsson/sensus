//! Comparing text the way people of a language sort it.
//!
//! Text is turned into elements with three weights each: which letter it is,
//! which accents it has, and its case and form. The weights of all characters
//! come from the table of CLDR; rules of languages add weights between them.

mod root;
mod rules;

use crate::data::{find, shared};
use crate::negotiate::DEFAULT;
use crate::tag::Tag;
use root::Root;
use rules::Tailoring;
use std::cell::RefCell;
use std::cmp::Ordering;
use std::rc::Rc;
use unicode::Form;

/// The weights of a part of a text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Element {
    /// The letter: the weight of the table in the upper half, and the place
    /// among weights that rules add after it in the lower one.
    first: u64,
    /// The accent, divided the same way.
    second: u32,
    /// The case and form, divided the same way.
    third: u32,
    /// 0 for lower case, 1 for mixed and 2 for upper case.
    case: u8,
    /// Whether it is a space or punctuation.
    is_variable: bool,
}

/// The differences that count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum Sensitivity {
    Base,
    Accent,
    Case,
    Variant,
}

/// Which case comes first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum CaseFirst {
    Upper,
    Lower,
    Off,
}

/// How text is compared.
#[derive(Clone, Copy, Debug)]
pub struct Settings {
    /// The differences that count.
    pub sensitivity: Sensitivity,
    /// Whether digits are compared as numbers.
    pub is_numeric: bool,
    /// Which case comes first, or what is usual for the language.
    pub case_first: Option<CaseFirst>,
    /// Whether punctuation is ignored, or what is usual for the language.
    pub ignores_marks: Option<bool>,
}

/// Compares text.
pub struct Collator {
    /// How text is compared.
    settings: Settings,
    /// The weights of all characters.
    root: &'static Root,
    /// What the language changes.
    tailoring: Rc<Tailoring>,
    /// The elements of ASCII characters, if each has one of its own.
    ascii: Option<Box<[Element; 128]>>,
}

/// Returns the line of the index of rules for a tag: the tag, the usual kind
/// and all kinds.
fn entry(tag: &Tag) -> Vec<&'static str> {
    let mut names = Vec::new();
    let full = tag.maximized();
    if let Some(region) = &tag.region {
        names.push(format!("{}-{region}", tag.language));
    }
    if let Some(script) = &full.script {
        names.push(format!("{}-{script}", tag.language));
    }
    names.push(tag.language.clone());
    if matches!(tag.language.as_str(), "nb" | "nn") {
        names.push("no".to_owned());
    }
    let found = names.iter().find_map(|name| {
        let lines = shared("sort").lines();
        let mut lines = lines.map(|line| line.split('\t').collect::<Vec<_>>());
        lines.find(|line| line[0] == name)
    });
    found.unwrap_or_else(|| vec!["und", "standard"])
}

/// Reports whether there are rules to search text of a language.
pub fn has_search(tag: &Tag) -> bool {
    entry(tag).iter().skip(2).any(|kind| *kind == "search")
}

/// Returns the names of the ways to sort a language, without the usual one.
pub fn kinds(tag: &Tag) -> Vec<&'static str> {
    let mut found = vec!["emoji", "eor"];
    let is_own =
        |kind: &&str| !matches!(*kind, "standard" | "search") && !kind.starts_with("private");
    let base = Tag::parse(&tag.language).unwrap_or_default();
    for tag in [tag, &base] {
        found.extend(entry(tag).into_iter().skip(2).filter(is_own));
    }
    found.sort_unstable();
    found.dedup();
    found
}

thread_local! {
    /// The changes of the languages used last.
    static KNOWN: RefCell<Vec<(String, Rc<Tailoring>)>> = const { RefCell::new(Vec::new()) };
}

/// Returns the changes for a kind of rules of a language.
fn tailoring(tag: &Tag, kind: Option<&str>) -> Rc<Tailoring> {
    let own = entry(tag);
    let kind = kind.unwrap_or(own[1]);
    let base = [own[0], tag.language.as_str(), "und"];
    let has = |name: &&&str| {
        find("sort", name).is_some_and(|line| line.split('\t').any(|own| own == kind))
    };
    let owner = base.iter().find(has).unwrap_or(&"und");
    let name = format!("{owner}-u-co-{kind}");
    let known = KNOWN.with_borrow(|known| {
        let found = known.iter().find(|(own, _)| *own == name);
        found.map(|(_, tailoring)| tailoring.clone())
    });
    known.unwrap_or_else(|| {
        let made = Rc::new(Tailoring::new(Root::get(), &name));
        KNOWN.with_borrow_mut(|known| known.push((name, made.clone())));
        made
    })
}

impl Collator {
    /// Prepares to compare text in a language, sorted in one of its
    /// [`kinds`] or the usual one.
    pub fn new(tag: &Tag, kind: Option<&str>, settings: Settings) -> Collator {
        let mut collator = Collator {
            settings,
            root: Root::get(),
            tailoring: tailoring(tag, kind),
            ascii: None,
        };
        collator.ascii = collator.ascii_table();
        collator
    }

    /// Returns the elements of ASCII characters unless some have several or are
    /// part of a sequence.
    fn ascii_table(&self) -> Option<Box<[Element; 128]>> {
        let has_sequences = |c: char| {
            let own = self.tailoring.sequences.get(&c);
            own.is_some_and(|own| own.iter().any(|(rest, _)| rest.iter().all(char::is_ascii)))
                || self.tailoring.contexts.contains_key(&c)
        };
        if self.settings.is_numeric {
            return None;
        }
        let mut table = Box::new([Element::default(); 128]);
        let mut found = Vec::new();
        for (at, place) in table.iter_mut().enumerate() {
            let c = at as u8 as char;
            if has_sequences(c) {
                return None;
            }
            found.clear();
            self.add_single(c, &mut found);
            match found.as_slice() {
                [] => {}
                [one] => *place = *one,
                _ => return None,
            }
        }
        Some(table)
    }

    /// Returns which case comes first.
    pub fn case_first(&self) -> CaseFirst {
        let usual = self.tailoring.case_first;
        self.settings.case_first.or(usual).unwrap_or(CaseFirst::Off)
    }

    /// Reports whether punctuation is ignored.
    pub fn ignores_marks(&self) -> bool {
        self.settings
            .ignores_marks
            .unwrap_or(self.tailoring.is_shifted)
    }

    /// Adds the elements of a character that stands alone.
    fn add_single(&self, c: char, found: &mut Vec<Element>) {
        match self.tailoring.single(c) {
            Some(own) => found.extend(own),
            None => self.root.add_single(c, found),
        }
    }

    /// Adds the elements of the characters from a place on, and marks further
    /// characters that were used. Returns the next place.
    fn add_at(
        &self,
        chars: &[char],
        at: usize,
        used: &mut [bool],
        found: &mut Vec<Element>,
    ) -> usize {
        let c = chars[at];
        if let Some(own) = self.tailoring.contexts.get(&c)
            && let Some(before) = at.checked_sub(1).map(|before| chars[before])
            && let Some((_, elements)) = own.iter().find(|(prefix, _)| *prefix == before)
        {
            found.extend(elements);
            return at + 1;
        }
        let own = self.tailoring.sequences.get(&c);
        let is_suppressed = self.tailoring.suppressed.contains(&c);
        let common = self.root.sequences.get(&c).filter(|_| !is_suppressed);
        if own.is_none() && common.is_none() {
            self.add_single(c, found);
            return at + 1;
        }
        let look_up = |wanted: &[char]| {
            let get = |all: &'_ rules::Sequences| {
                let found = all.iter().find(|(rest, _)| rest == wanted);
                found.map(|(_, elements)| elements.clone())
            };
            own.and_then(get).or_else(|| common.and_then(get))
        };
        let starts = own.into_iter().chain(common).flatten();
        let mut length = 0;
        for (rest, _) in starts {
            if rest.len() > length && chars[at + 1..].starts_with(rest) {
                length = rest.len();
            }
        }
        let next = at + 1 + length;
        let mut wanted = chars[at + 1..next].to_vec();
        let mut elements = (length > 0).then(|| look_up(&wanted)).flatten();
        let mut last = 0;
        for place in next..chars.len() {
            let class = unicode::combining_class(chars[place]);
            if class == 0 {
                break;
            }
            if used[place] || class == last {
                continue;
            }
            wanted.push(chars[place]);
            if let Some(longer) = look_up(&wanted) {
                elements = Some(longer);
                used[place] = true;
            } else {
                wanted.pop();
                last = class;
            }
        }
        match elements {
            Some(elements) => found.extend(elements),
            None => self.add_single(c, found),
        }
        next
    }

    /// Adds the elements of the digits of a number from a place on. Returns the
    /// next place.
    fn add_number(&self, chars: &[char], at: usize, found: &mut Vec<Element>) -> usize {
        let end = chars[at..].iter().position(|c| !is_digit(*c));
        let end = end.map_or(chars.len(), |end| at + end);
        let start = found.len();
        chars[at..end]
            .iter()
            .for_each(|c| self.add_single(*c, found));
        let mut zero = Vec::new();
        self.add_single('0', &mut zero);
        let zero = zero.first().copied().unwrap_or_default();
        let digits = &found[start..];
        let zeros = digits
            .iter()
            .take_while(|one| one.first == zero.first)
            .count();
        found.drain(start..start + zeros);
        let count = (found.len() - start) as u64;
        let mark = Element {
            first: zero.first + 1 + count,
            ..zero
        };
        found.insert(start, mark);
        end
    }

    /// Returns the elements of a text.
    fn elements(&self, text: &str) -> Vec<Element> {
        let chars: Vec<char> = unicode::normalize(text, Form::Nfd).chars().collect();
        let mut used = vec![false; chars.len()];
        let mut found = Vec::with_capacity(chars.len());
        let mut at = 0;
        while at < chars.len() {
            if used[at] {
                at += 1;
            } else if self.settings.is_numeric && is_digit(chars[at]) {
                at = self.add_number(&chars, at, &mut found);
            } else {
                at = self.add_at(&chars, at, &mut used, &mut found);
            }
        }
        if self.ignores_marks() {
            drop_marks(&mut found);
        }
        for element in &mut found {
            element.first = self.tailoring.reorder(element.first);
        }
        found
    }

    /// Compares two texts.
    pub fn compare(&self, one: &str, two: &str) -> Ordering {
        if let Some(table) = &self.ascii
            && one.is_ascii()
            && two.is_ascii()
            && !self.ignores_marks()
        {
            let elements = |text: &str| {
                let bytes = text.as_bytes().to_owned();
                bytes.into_iter().map(|byte| {
                    let element = table[usize::from(byte)];
                    let first = self.tailoring.reorder(element.first);
                    Element { first, ..element }
                })
            };
            return self.compare_elements(elements(one), elements(two), false);
        }
        let (one, two) = (self.elements(one), self.elements(two));
        let (one, two) = (one.iter().copied(), two.iter().copied());
        self.compare_elements(one, two, self.tailoring.is_backwards)
    }

    /// Compares the elements of two texts, one kind of weight after the other.
    fn compare_elements<I>(&self, one: I, two: I, is_backwards: bool) -> Ordering
    where
        I: DoubleEndedIterator<Item = Element> + Clone,
    {
        let first = |all: &I| all.clone().map(|own| own.first).filter(|own| *own != 0);
        let second = |all: &I| all.clone().map(|own| own.second).filter(|own| *own != 0);
        let order = first(&one).cmp(first(&two));
        let sensitivity = self.settings.sensitivity;
        if order.is_ne() || sensitivity == Sensitivity::Base {
            return order;
        }
        if sensitivity != Sensitivity::Case {
            let order = if is_backwards {
                second(&one).rev().cmp(second(&two).rev())
            } else {
                second(&one).cmp(second(&two))
            };
            if order.is_ne() || sensitivity == Sensitivity::Accent {
                return order;
            }
        }
        let case_first = self.case_first();
        let case = |own: Element| match case_first {
            CaseFirst::Upper => 2 - own.case,
            _ => own.case,
        };
        if sensitivity == Sensitivity::Case {
            let cases = |all: &I| all.clone().filter(|own| own.first != 0).map(case);
            return cases(&one).cmp(cases(&two));
        }
        let third = |all: &I| {
            let all = all.clone().filter(|own| own.third != 0);
            all.map(|own| match case_first {
                CaseFirst::Off => (0, own.third),
                _ => (case(own), own.third),
            })
        };
        third(&one).cmp(third(&two))
    }
}

/// Calls a function with what compares text in the usual language and way.
pub fn usual<T>(call: impl FnOnce(&Collator) -> T) -> T {
    thread_local! {
        /// What compares text.
        static USUAL: Collator = {
            let settings = Settings {
                sensitivity: Sensitivity::Variant,
                is_numeric: false,
                case_first: None,
                ignores_marks: None,
            };
            Collator::new(&Tag::parse(DEFAULT).unwrap_or_default(), None, settings)
        };
    }
    USUAL.with(call)
}

/// Reports whether a character is a decimal digit.
fn is_digit(c: char) -> bool {
    c.is_ascii_digit() || !c.is_ascii() && unicode::category(c).short_name() == "Nd"
}

/// Clears spaces and punctuation, and the accents that follow them.
fn drop_marks(elements: &mut Vec<Element>) {
    let mut is_after = false;
    elements.retain(|element| {
        if element.first != 0 {
            is_after = element.is_variable;
        }
        !is_after
    });
}
