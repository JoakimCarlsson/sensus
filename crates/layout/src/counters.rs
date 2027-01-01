//! Counters of a page and the ways they are written.

use css::value::Value;
use css::{Token, Tokenizer, Word};
use dom::{Atom, FastMap};
use std::cell::RefCell;
use std::rc::Rc;

/// How a counter turns numbers into text.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum System {
    /// The symbols again and again.
    Cyclic,
    /// Each symbol once, from a first number.
    Fixed(i64),
    /// One symbol, more often each time around.
    Symbolic,
    /// The symbols as letters.
    Alphabetic,
    /// The symbols as digits.
    Numeric,
    /// Weights with symbols that add up.
    Additive,
    /// Chinese numbers: whether they are formal and whether they are
    /// traditional.
    Chinese(bool, bool),
    /// Ethiopic numbers.
    Ethiopic,
}

/// A way to write counters.
#[derive(Clone, Debug)]
pub struct CounterStyle {
    /// How numbers become text.
    system: System,
    /// The symbols.
    symbols: Vec<String>,
    /// Weights with their symbols, the largest first.
    weights: Vec<(i64, String)>,
    /// What goes around negative numbers.
    negative: (String, String),
    /// What markers have before.
    prefix: String,
    /// What markers have after.
    suffix: String,
    /// The numbers it is for, all that make sense if there are none.
    range: Option<Vec<(i64, i64)>>,
    /// The least number of symbols and what fills them up.
    pad: (usize, String),
    /// The style for other numbers.
    fallback: Atom,
}

/// The texts of a rule by name.
pub type Descriptors = [(Box<str>, Box<str>)];

/// The styles every page has.
const KNOWN: &str = include_str!("counters.txt");

/// Returns the text of a symbol, which is a string or a name.
fn symbols(text: &str) -> Vec<String> {
    let tokens = Tokenizer::new(text).filter_map(|token| match token {
        Token::String(text) => Some(text.to_string()),
        Token::Ident(name) => Some(name.to_string()),
        _ => None,
    });
    tokens.collect()
}

/// Reads pairs of a number and a symbol in any order.
fn weights(text: &str) -> Vec<(i64, String)> {
    let mut found = Vec::new();
    for part in split_commas(text) {
        let number = part
            .split_whitespace()
            .find_map(|word| word.parse::<i64>().ok());
        let symbol = Tokenizer::new(part).find_map(|token| match token {
            Token::String(text) => Some(text.to_string()),
            Token::Ident(name) => Some(name.to_string()),
            _ => None,
        });
        if let (Some(number), Some(symbol)) = (number, symbol) {
            found.push((number, symbol));
        }
    }
    found
}

/// Returns how many characters a text has as readers see them.
fn seen(text: &str) -> usize {
    if text.is_ascii() {
        return text.len();
    }
    let mut between = 0;
    unicode::segment::graphemes(text, |_| between += 1);
    between + usize::from(!text.is_empty())
}

/// Splits a text at commas that are not in quotes.
fn split_commas(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut start, mut quote) = (0, None);
    for (at, c) in text.char_indices() {
        match (quote, c) {
            (Some(open), _) if open == c => quote = None,
            (None, '"' | '\'') => quote = Some(c),
            (None, ',') => {
                parts.push(&text[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    parts.push(&text[start..]);
    parts
}

impl CounterStyle {
    /// Returns decimal numbers.
    fn decimal() -> CounterStyle {
        CounterStyle {
            system: System::Numeric,
            symbols: (0..10).map(|digit: u8| digit.to_string()).collect(),
            weights: Vec::new(),
            negative: ("-".into(), String::new()),
            prefix: String::new(),
            suffix: ". ".into(),
            range: None,
            pad: (0, String::new()),
            fallback: Atom::new("decimal"),
        }
    }

    /// Makes a style from the texts of a rule. `extend` finds the style it
    /// extends. Returns nothing if the rule makes no sense.
    fn read(list: &Descriptors, extend: impl Fn(&str) -> Rc<CounterStyle>) -> Option<Self> {
        let get = |name: &str| {
            let found = list
                .iter()
                .rev()
                .find(|(known, _)| known.eq_ignore_ascii_case(name));
            found.map(|(_, value)| value.trim())
        };
        let mut style = CounterStyle {
            system: System::Symbolic,
            ..CounterStyle::decimal()
        };
        let system = get("system").unwrap_or("symbolic");
        let mut words = system.split_whitespace();
        let first = words.next().unwrap_or("symbolic").to_ascii_lowercase();
        style.system = match first.as_str() {
            "cyclic" => System::Cyclic,
            "numeric" => System::Numeric,
            "alphabetic" => System::Alphabetic,
            "additive" => System::Additive,
            "fixed" => System::Fixed(words.next().and_then(|n| n.parse().ok()).unwrap_or(1)),
            "extends" if get("symbols").or(get("additive-symbols")).is_some() => return None,
            "extends" => {
                style = (*extend(words.next().unwrap_or("decimal"))).clone();
                style.system
            }
            _ => System::Symbolic,
        };
        if first != "extends" {
            style.symbols = get("symbols").map(symbols).unwrap_or_default();
            style.weights = get("additive-symbols").map(weights).unwrap_or_default();
            let least = match style.system {
                System::Numeric | System::Alphabetic => 2,
                System::Additive => 0,
                _ => 1,
            };
            if style.symbols.len() < least
                || style.system == System::Additive && style.weights.is_empty()
            {
                return None;
            }
        }
        if let Some(negative) = get("negative").map(symbols)
            && !negative.is_empty()
        {
            let after = negative.get(1).cloned().unwrap_or_default();
            style.negative = (negative[0].clone(), after);
        }
        if let Some(prefix) = get("prefix").map(symbols) {
            style.prefix = prefix.concat();
        }
        if let Some(suffix) = get("suffix").map(symbols) {
            style.suffix = suffix.concat();
        }
        if let Some(range) = get("range") {
            style.range = (!range.eq_ignore_ascii_case("auto")).then(|| {
                let read = |word: Option<&str>, endless: i64| {
                    let word = word.unwrap_or("infinite");
                    word.parse().unwrap_or(endless)
                };
                let parts = range.split(',').map(|part| {
                    let mut words = part.split_whitespace();
                    let first = read(words.next(), i64::MIN);
                    (first, read(words.next(), i64::MAX))
                });
                parts.collect()
            });
        } else if first != "extends" {
            style.range = None;
        }
        if let Some(pad) = get("pad") {
            let count = pad.split_whitespace().find_map(|word| word.parse().ok());
            style.pad = (count.unwrap_or(0), symbols(pad).concat());
        }
        if let Some(fallback) = get("fallback") {
            style.fallback = Atom::new(fallback);
        }
        Some(style)
    }

    /// Reports whether it is for a number.
    fn is_for(&self, number: i64) -> bool {
        match (&self.range, self.system) {
            (Some(range), _) => range
                .iter()
                .any(|(low, high)| (*low..=*high).contains(&number)),
            (None, System::Alphabetic | System::Symbolic | System::Ethiopic) => number >= 1,
            (None, System::Additive) => number >= 0,
            (None, System::Chinese(..)) => number.unsigned_abs() < 10_000_000_000_000_000,
            _ => true,
        }
    }

    /// Returns the symbols for a number that is not negative.
    fn digits(&self, number: i64) -> Option<String> {
        let count = self.symbols.len() as i64;
        Some(match self.system {
            System::Cyclic => self.symbols[(number - 1).rem_euclid(count) as usize].clone(),
            System::Fixed(first) => {
                let at = usize::try_from(number - first).ok()?;
                self.symbols.get(at)?.clone()
            }
            System::Symbolic => {
                let times = (number + count - 1) / count;
                if times > 200 {
                    return None;
                }
                self.symbols[((number - 1) % count) as usize].repeat(times as usize)
            }
            System::Alphabetic | System::Numeric => {
                let from = i64::from(self.system == System::Alphabetic);
                let mut rest = number;
                let mut parts = Vec::new();
                while rest > 0 || parts.is_empty() {
                    rest -= from;
                    parts.push(self.symbols[(rest % count) as usize].as_str());
                    rest /= count;
                }
                parts.reverse();
                parts.concat()
            }
            System::Additive => {
                if number == 0 {
                    let zero = self.weights.iter().find(|(weight, _)| *weight == 0)?;
                    return Some(zero.1.clone());
                }
                let mut rest = number;
                let mut out = String::new();
                for (weight, symbol) in &self.weights {
                    if *weight == 0 || *weight > rest {
                        continue;
                    }
                    let times = rest / weight;
                    if times > 200 {
                        return None;
                    }
                    out.push_str(&symbol.repeat(times as usize));
                    rest -= weight * times;
                }
                if rest > 0 {
                    return None;
                }
                out
            }
            System::Chinese(is_formal, is_traditional) => {
                chinese(number, is_formal, is_traditional)
            }
            System::Ethiopic => ethiopic(number),
        })
    }

    /// Writes a number, or returns nothing if it is for others.
    fn write(&self, number: i64) -> Option<String> {
        if !self.is_for(number) {
            return None;
        }
        let has_sign = !matches!(self.system, System::Cyclic | System::Fixed(_));
        let is_negative = has_sign && number < 0;
        let size = if is_negative { -number } else { number };
        let mut text = self.digits(size)?;
        let (before, after) = &self.negative;
        let signs = if is_negative {
            seen(before) + seen(after)
        } else {
            0
        };
        let missing = self.pad.0.saturating_sub(seen(&text) + signs);
        if missing > 0 && missing < 1000 {
            text.insert_str(0, &self.pad.1.repeat(missing));
        }
        Some(if is_negative {
            format!("{before}{text}{after}")
        } else {
            text
        })
    }
}

/// Writes a number below ten thousand trillion the Chinese way: in groups of
/// four digits, each followed by what it counts.
fn chinese(number: i64, is_formal: bool, is_traditional: bool) -> String {
    let digits: Vec<char> = match (is_formal, is_traditional) {
        (false, _) => "零一二三四五六七八九",
        (true, false) => "零壹贰叁肆伍陆柒捌玖",
        (true, true) => "零壹貳參肆伍陸柒捌玖",
    }
    .chars()
    .collect();
    if number == 0 {
        return digits[0].to_string();
    }
    let markers = if is_traditional {
        ["", "萬", "億", "兆"]
    } else {
        ["", "万", "亿", "万亿"]
    };
    let mut out = String::new();
    let mut has_skipped = false;
    for (at, marker) in markers.iter().enumerate().rev() {
        let group = number / 10_000i64.pow(at as u32) % 10_000;
        if group == 0 {
            has_skipped = !out.is_empty();
            continue;
        }
        if !out.is_empty() && (has_skipped || group < 1000) {
            out.push(digits[0]);
        }
        has_skipped = false;
        chinese_group(group, &digits, is_formal, &mut out);
        out.push_str(marker);
    }
    out
}

/// Writes a group of up to four digits of a Chinese number after `out`.
/// `digits` are the signs from zero to nine. An informal number leaves out the
/// one before a ten that the group starts with.
fn chinese_group(number: i64, digits: &[char], is_formal: bool, out: &mut String) {
    let units: Vec<char> = if is_formal { "拾佰仟" } else { "十百千" }
        .chars()
        .collect();
    let mut has_digit = false;
    let mut has_gap = false;
    for place in (0..4).rev() {
        let digit = number / 10i64.pow(place) % 10;
        if digit == 0 {
            has_gap = has_digit;
            continue;
        }
        if has_gap {
            out.push(digits[0]);
            has_gap = false;
        }
        let is_plain_ten = place == 1 && digit == 1 && !has_digit && !is_formal;
        has_digit = true;
        if !is_plain_ten {
            out.push(digits[digit as usize]);
        }
        if place > 0 {
            out.push(units[place as usize - 1]);
        }
    }
}

/// Writes a number the Ethiopic way.
fn ethiopic(number: i64) -> String {
    if number == 1 {
        return "፩".to_owned();
    }
    let mut groups = Vec::new();
    let mut rest = number;
    while rest > 0 {
        groups.push(rest % 100);
        rest /= 100;
    }
    let mut out = String::new();
    let last = groups.len() - 1;
    for (at, group) in groups.iter().enumerate().rev() {
        let is_odd = at % 2 == 1;
        let is_silent = *group == 0 || *group == 1 && (at == last || is_odd);
        if !is_silent {
            let (tens, ones) = (*group / 10, *group % 10);
            if tens > 0 {
                out.extend(char::from_u32(0x1371 + tens as u32));
            }
            if ones > 0 {
                out.extend(char::from_u32(0x1368 + ones as u32));
            }
        }
        if is_odd && *group != 0 {
            out.push('፻');
        } else if at > 0 && !is_odd {
            out.push('፼');
        }
    }
    out
}

/// Returns a style that no list of symbols describes: the Chinese numbers and
/// the Ethiopic ones.
fn special(name: Atom) -> Option<CounterStyle> {
    let chinese = match name.as_str() {
        "simp-chinese" | "simp-chinese-informal" => Some((false, false)),
        "simp-chinese-formal" => Some((true, false)),
        "trad-chinese" | "trad-chinese-informal" | "cjk-ideographic" => Some((false, true)),
        "trad-chinese-formal" => Some((true, true)),
        _ => None,
    };
    let found = chinese.map(|(is_formal, is_traditional)| CounterStyle {
        system: System::Chinese(is_formal, is_traditional),
        suffix: "、".into(),
        negative: (
            if is_traditional { "負" } else { "负" }.into(),
            String::new(),
        ),
        fallback: Atom::new("cjk-decimal"),
        ..CounterStyle::decimal()
    });
    found.or_else(|| {
        (name.as_str() == "ethiopic-numeric").then(|| CounterStyle {
            system: System::Ethiopic,
            suffix: "/ ".into(),
            ..CounterStyle::decimal()
        })
    })
}

/// The counter styles of a tree.
#[derive(Default)]
pub struct CounterStyles {
    /// The rules of the page.
    rules: FastMap<Atom, Vec<(Box<str>, Box<str>)>>,
    /// Those that were read.
    made: RefCell<FastMap<Atom, Option<Rc<CounterStyle>>>>,
}

thread_local! {
    static KNOWN_RULES: FastMap<Atom, Vec<(Box<str>, Box<str>)>> = known_rules();
}

/// Reads the styles every page has. Each line has a name, a system and symbols
/// or weights, with other parts after a bar.
fn known_rules() -> FastMap<Atom, Vec<(Box<str>, Box<str>)>> {
    let mut rules = FastMap::default();
    for line in KNOWN.lines().filter(|line| !line.is_empty()) {
        let mut parts = line.split('|').map(str::trim);
        let name = parts.next().unwrap_or_default();
        let list = parts.filter_map(|part| {
            let (name, value) = part.split_once(':')?;
            Some((Box::from(name.trim()), Box::from(value.trim())))
        });
        rules.insert(Atom::new(name), list.collect());
    }
    rules
}

impl CounterStyles {
    /// Collects the rules of a page.
    pub fn new(rules: FastMap<Atom, Vec<(Box<str>, Box<str>)>>) -> CounterStyles {
        CounterStyles {
            rules,
            made: RefCell::default(),
        }
    }

    /// Returns a style, or nothing if it is not known.
    pub fn find(&self, name: Atom) -> Option<Rc<CounterStyle>> {
        if let Some(made) = self.made.borrow().get(&name) {
            return made.clone();
        }
        self.made.borrow_mut().insert(name, None);
        let special = special(name);
        let lower = Atom::new(&name.as_str().to_ascii_lowercase());
        let is_built_in = || {
            self::special(lower).is_some() || KNOWN_RULES.with(|rules| rules.contains_key(&lower))
        };
        if lower != name && is_built_in() {
            let made = self.find(lower);
            self.made.borrow_mut().insert(name, made.clone());
            return made;
        }
        let extend = |base: &str| {
            let base = if self.is_in_cycle(name) {
                "decimal"
            } else {
                base
            };
            let found = self.find(Atom::new(base));
            found.unwrap_or_else(|| Rc::new(CounterStyle::decimal()))
        };
        let own = self
            .rules
            .get(&name)
            .and_then(|list| CounterStyle::read(list, extend));
        let made = own.or(special).or_else(|| {
            let known = KNOWN_RULES.with(|rules| rules.get(&name).cloned());
            known.and_then(|list| CounterStyle::read(&list, extend))
        });
        let made = made.map(Rc::new);
        self.made.borrow_mut().insert(name, made.clone());
        made
    }

    /// Reports whether the rules a style extends lead back to it.
    fn is_in_cycle(&self, name: Atom) -> bool {
        let base = |name: Atom| {
            let system = self
                .rules
                .get(&name)?
                .iter()
                .find(|(known, _)| **known == *"system");
            let mut words = system?.1.split_whitespace();
            words
                .next()?
                .eq_ignore_ascii_case("extends")
                .then_some(())?;
            words.next().map(Atom::new)
        };
        let mut chain = std::iter::successors(base(name), |next| base(*next));
        chain
            .by_ref()
            .take(self.rules.len())
            .any(|next| next == name)
    }

    /// Writes a number.
    pub fn write(&self, name: Atom, number: i64) -> String {
        let mut name = name;
        for _ in 0..16 {
            let Some(style) = self.find(name) else {
                break;
            };
            if let Some(text) = style.write(number) {
                return text;
            }
            name = style.fallback;
        }
        number.to_string()
    }

    /// Writes a number the way a value asks for, which is a name or
    /// `symbols()`.
    pub fn write_as(&self, style: &Value, number: i64) -> String {
        match style {
            Value::Word(Word::NONE) => String::new(),
            Value::Word(word) => self.write(Atom::new(word.name()), number),
            Value::Name(name) => self.write(*name, number),
            Value::Function(function) => {
                let made = anonymous(function);
                let text = made.and_then(|made| made.write(number));
                text.unwrap_or_else(|| number.to_string())
            }
            Value::Text(text) => text.to_string(),
            _ => number.to_string(),
        }
    }

    /// Returns the text of the marker of a list item.
    pub fn marker(&self, style: &Value, number: i64) -> String {
        let name = match style {
            Value::Word(word) => Atom::new(word.name()),
            Value::Name(name) => *name,
            Value::Function(_) => return format!("{} ", self.write_as(style, number)),
            Value::Text(text) => return text.to_string(),
            _ => return String::new(),
        };
        let found = self.find(name);
        let text = self.write(name, number);
        match found {
            Some(found) => format!("{}{text}{}", found.prefix, found.suffix),
            None => format!("{text}. "),
        }
    }
}

/// Reads the arguments of `symbols()`.
fn anonymous(function: &css::value::Function) -> Option<CounterStyle> {
    let system = function.items.first().and_then(Value::word);
    let symbols = function.items.iter().filter_map(|item| match item {
        Value::Text(text) => Some(text.to_string()),
        _ => None,
    });
    let symbols: Vec<String> = symbols.collect();
    let system = match system {
        Some(Word::CYCLIC) => System::Cyclic,
        Some(Word::NUMERIC) => System::Numeric,
        Some(Word::ALPHABETIC) => System::Alphabetic,
        Some(Word::FIXED) => System::Fixed(1),
        _ => System::Symbolic,
    };
    let is_enough =
        symbols.len() > usize::from(matches!(system, System::Numeric | System::Alphabetic));
    is_enough.then(|| CounterStyle {
        system,
        symbols,
        suffix: " ".into(),
        ..CounterStyle::decimal()
    })
}

/// A counter that an element started.
#[derive(Clone, Copy, Debug)]
struct Counter {
    /// Its name.
    name: Atom,
    /// How deep the element is.
    depth: u32,
    /// The number.
    number: i64,
    /// Whether it counts down.
    is_reversed: bool,
}

/// The counters while a page is walked through.
pub struct Counters {
    /// Those that can be seen, the innermost last.
    open: Vec<Counter>,
    /// How deep the walk is.
    depth: u32,
    /// How many of the open counters were there when the walk went into an
    /// element that contains its style. Those are read but not changed.
    floor: usize,
    /// The name of the counter of lists.
    list_item: Atom,
}

impl Default for Counters {
    fn default() -> Self {
        Counters {
            open: Vec::new(),
            depth: 0,
            floor: 0,
            list_item: Atom::new("list-item"),
        }
    }
}

/// What the elements in the scope of a counter that counts down do to it,
/// from which its first number follows.
#[derive(Default)]
pub(crate) struct Tally {
    /// What they take from it together.
    pub sum: i64,
    /// The last amount they took that was not zero.
    pub last: i64,
    /// Whether one of them sets it, after which nothing counts.
    pub is_over: bool,
}

impl Tally {
    /// Counts an element with this style. `own_value` is the number its own
    /// attribute sets a counter of items to.
    pub fn add(
        &mut self,
        style: &css::style::Style,
        name: Atom,
        is_item: bool,
        own_value: Option<i64>,
    ) {
        use css::Property;
        if self.is_over {
            return;
        }
        let is_list = name.as_str() == "list-item";
        let amount = |property: Property, usual: i64| {
            let value = style.get(property);
            let found = pairs(value, usual)
                .into_iter()
                .filter(|pair| pair.0 == name);
            found.fold(None, |sum: Option<i64>, pair| {
                Some(sum.unwrap_or(0).saturating_add(pair.1.unwrap_or(pair.3)))
            })
        };
        let own_value = own_value.filter(|_| is_list);
        let set = own_value.or_else(|| amount(Property::COUNTER_SET, 0));
        let usual = (is_item && is_list).then_some(-1);
        let taken = amount(Property::COUNTER_INCREMENT, 1)
            .or(usual)
            .unwrap_or(0)
            .saturating_neg();
        self.sum = self.sum.saturating_add(taken);
        if let Some(set) = set {
            let last = if taken == 0 { self.last } else { 0 };
            self.sum = self.sum.saturating_add(set).saturating_add(last);
            self.is_over = true;
        } else if taken != 0 {
            self.last = taken;
        }
    }

    /// Returns the first number of the counter: what was taken and, unless
    /// an element set it, the last amount once more. The element that sets it
    /// has seen to that itself.
    pub fn total(&self) -> i64 {
        let once_more = if self.is_over { 0 } else { self.last };
        self.sum.saturating_add(once_more)
    }
}

/// Returns the names and numbers of a value such as `a 1 b`, each with whether
/// it is reversed and whether a number was given.
pub(crate) fn pairs(value: &Value, usual: i64) -> Vec<(Atom, Option<i64>, bool, i64)> {
    let mut found: Vec<(Atom, Option<i64>, bool, i64)> = Vec::new();
    for item in value.items() {
        match item {
            Value::Name(name) => found.push((*name, None, false, usual)),
            Value::Word(word) if *word != Word::NONE => {
                found.push((Atom::new(word.name()), None, false, usual));
            }
            Value::Function(function) => {
                let name = function.items.iter().find_map(|item| match item {
                    Value::Name(name) => Some(*name),
                    Value::Word(word) => Some(Atom::new(word.name())),
                    _ => None,
                });
                found.extend(name.map(|name| (name, None, true, usual)));
            }
            other => {
                if let (Some(number), Some(last)) = (other.number(), found.last_mut()) {
                    last.1 = Some(number as i64);
                }
            }
        }
    }
    found
}

impl Counters {
    /// Goes into the children of an element.
    pub fn enter(&mut self) {
        self.depth += 1;
    }

    /// Leaves the children of an element, which ends their counters.
    pub fn leave(&mut self) {
        let depth = self.depth;
        self.open.retain(|counter| counter.depth < depth);
        self.depth -= 1;
    }

    /// Starts a counter.
    fn start(&mut self, name: Atom, number: i64, is_reversed: bool) {
        let depth = self.depth;
        self.open
            .retain(|counter| counter.name != name || counter.depth < depth);
        self.open.push(Counter {
            name,
            depth,
            number,
            is_reversed,
        });
    }

    /// Keeps the counters open so far from being changed, as going into an
    /// element that contains its style does. Returns what [`Counters::release`]
    /// wants on the way out.
    pub fn contain(&mut self) -> usize {
        std::mem::replace(&mut self.floor, self.open.len())
    }

    /// Ends what [`Counters::contain`] began.
    pub fn release(&mut self, floor: usize) {
        self.floor = floor;
    }

    /// Returns the innermost counter with a name that may be changed, which is
    /// started if there is none.
    fn innermost(&mut self, name: Atom) -> &mut Counter {
        let floor = self.floor.min(self.open.len());
        if !self.open[floor..]
            .iter()
            .any(|counter| counter.name == name)
        {
            self.start(name, 0, false);
        }
        let found = self.open.iter_mut().rev();
        let mut found = found.filter(|counter| counter.name == name);
        found.next().expect("it was started")
    }

    /// Changes the counters as the style of an element asks for. `count`
    /// returns the first number of a counter that counts down.
    pub fn apply(
        &mut self,
        style: &css::style::Style,
        is_item: bool,
        own_start: Option<(i64, bool)>,
        own_value: Option<i64>,
        count: impl Fn(Atom) -> i64,
    ) {
        use css::Property;
        let list_item = self.list_item;
        let reset = style.get(Property::COUNTER_RESET);
        if !reset.is(Word::NONE) {
            for (name, number, is_reversed, usual) in pairs(reset, 0) {
                let own = own_start
                    .filter(|own| name == list_item && number.is_none() && own.1 == is_reversed);
                match own {
                    Some((number, is_reversed)) => self.start(name, number, is_reversed),
                    None if is_reversed && number.is_none() => {
                        self.start(name, count(name), true);
                    }
                    None => self.start(name, number.unwrap_or(usual), is_reversed),
                }
            }
        }
        let increment = style.get(Property::COUNTER_INCREMENT);
        let mut has_item = false;
        if !increment.is(Word::NONE) {
            for (name, number, _, usual) in pairs(increment, 1) {
                has_item |= name == list_item;
                let counter = self.innermost(name);
                let step = number.unwrap_or(usual);
                counter.number = counter
                    .number
                    .checked_add(step)
                    .filter(|sum| i32::try_from(*sum).is_ok())
                    .unwrap_or(counter.number);
            }
        }
        if is_item && !has_item {
            let counter = self.innermost(list_item);
            counter.number += if counter.is_reversed { -1 } else { 1 };
        }
        if let Some(number) = own_value {
            self.innermost(list_item).number = number;
        }
        let set = style.get(Property::COUNTER_SET);
        if !set.is(Word::NONE) {
            for (name, number, _, usual) in pairs(set, 0) {
                self.innermost(name).number = number.unwrap_or(usual);
            }
        }
    }

    /// Returns the number of the innermost counter with a name.
    pub fn number(&mut self, name: Atom) -> i64 {
        let found = self.open.iter().rev().find(|counter| counter.name == name);
        found.map_or(0, |counter| counter.number)
    }

    /// Returns the number of the innermost counter of lists.
    pub fn item(&mut self) -> i64 {
        self.number(self.list_item)
    }

    /// Returns the numbers of all counters with a name, the outermost first.
    pub fn numbers(&mut self, name: Atom) -> Vec<i64> {
        let found = self.open.iter().filter(|counter| counter.name == name);
        let numbers: Vec<i64> = found.map(|counter| counter.number).collect();
        if numbers.is_empty() { vec![0] } else { numbers }
    }
}
