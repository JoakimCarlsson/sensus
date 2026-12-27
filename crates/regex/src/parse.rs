//! Parsing patterns.

use crate::Flags;
use crate::set::{CodeSet, canonical};

/// A part of a pattern.
#[derive(Clone, Debug)]
pub(crate) enum Node {
    /// Matches nothing, always.
    Empty,
    /// One code point.
    Char(u32),
    /// One code point of a set.
    Set(CodeSet),
    /// All parts in order.
    Cat(Vec<Node>),
    /// The first part that fits.
    Alt(Vec<Node>),
    /// A part several times.
    Repeat {
        /// The part.
        node: Box<Node>,
        /// The least number of times.
        min: u32,
        /// The most, `u32::MAX` for no limit.
        max: u32,
        /// Whether more is better.
        greedy: bool,
        /// The groups inside, first and after the last.
        groups: (u32, u32),
    },
    /// A group whose match is remembered.
    Group(u32, Box<Node>),
    /// The match of a group again.
    BackReference {
        /// The groups that may have matched.
        groups: Vec<u32>,
        /// Whether case is ignored.
        ignore_case: bool,
    },
    /// The match of a group with this name again; replaced after parsing.
    NamedReference(String, bool),
    /// Something that must or must not be ahead or behind.
    Look {
        /// What to look for.
        node: Box<Node>,
        /// Whether it must not be there.
        negate: bool,
        /// Whether to look back.
        behind: bool,
    },
    /// `^`, and whether it matches at every line.
    Start(bool),
    /// `$`, and whether it matches at every line.
    End(bool),
    /// `\b` or `\B`.
    Word {
        /// Whether there must be no boundary.
        negate: bool,
        /// Which characters belong to words.
        set: CodeSet,
    },
}

/// The result of parsing.
pub(crate) struct Pattern {
    /// The whole pattern.
    pub(crate) node: Node,
    /// Number of groups, with the whole match as the first.
    pub(crate) groups: u32,
    /// Names with the groups they belong to.
    pub(crate) names: Vec<(String, u32)>,
}

/// An error message.
type Result<T> = std::result::Result<T, String>;

/// A name of a group and where it stands: for each enclosing disjunction its
/// number and the number of the alternative.
struct NamedGroup {
    /// The name.
    name: String,
    /// The group.
    index: u32,
    /// The alternatives around it.
    path: Vec<(u32, u32)>,
}

/// Reads a pattern.
struct Parser {
    /// The pattern, as code points with the `u` or `v` flag and as code units
    /// without.
    input: Vec<u32>,
    /// Offset of the next character.
    at: usize,
    /// The flags that apply here.
    flags: Flags,
    /// Whether `\k` always starts a reference.
    has_names: bool,
    /// Number of groups in the whole pattern, with the whole match.
    total: u32,
    /// Number of groups so far.
    groups: u32,
    /// The named groups so far.
    names: Vec<NamedGroup>,
    /// The alternatives around this place.
    path: Vec<(u32, u32)>,
    /// Number of disjunctions so far.
    disjunctions: u32,
    /// Depth of nesting, which is limited.
    depth: u32,
}

/// What a class can match.
#[derive(Clone, Default)]
struct Contents {
    /// Single code points.
    set: CodeSet,
    /// Strings of any other length, in the form used for comparing.
    strings: Vec<Vec<u32>>,
    /// Whether the syntax allows strings, even if there are none.
    may_have_strings: bool,
}

/// Returns the digits.
fn digits() -> CodeSet {
    CodeSet::new(vec![(48, 57)])
}

/// Returns the characters of `\s`.
fn spaces() -> CodeSet {
    CodeSet::new(vec![
        (9, 13),
        (32, 32),
        (0xa0, 0xa0),
        (0x1680, 0x1680),
        (0x2000, 0x200a),
        (0x2028, 0x2029),
        (0x202f, 0x202f),
        (0x205f, 0x205f),
        (0x3000, 0x3000),
        (0xfeff, 0xfeff),
    ])
}

/// Returns the characters that `.` leaves out.
fn line_ends() -> CodeSet {
    CodeSet::new(vec![(10, 10), (13, 13), (0x2028, 0x2029)])
}

/// Reports whether a code point is an ASCII character of a kind.
fn is(c: Option<u32>, kind: fn(&char) -> bool) -> bool {
    c.and_then(char::from_u32).is_some_and(|c| kind(&c))
}

/// Reports whether a character has a meaning in patterns.
fn is_syntax(c: u32) -> bool {
    char::from_u32(c).is_some_and(|c| "^$\\.*+?()[]{}|/".contains(c))
}

/// Parses a pattern given as UTF-16.
pub(crate) fn parse(pattern: &[u16], flags: Flags) -> Result<Pattern> {
    let input: Vec<u32> = if flags.is_unicode() {
        char::decode_utf16(pattern.iter().copied())
            .map(|c| c.map_or_else(|error| error.unpaired_surrogate().into(), u32::from))
            .collect()
    } else {
        pattern.iter().map(|unit| u32::from(*unit)).collect()
    };
    let (total, has_names) = count_groups(&input, flags.sets);
    let mut parser = Parser {
        input,
        at: 0,
        flags,
        has_names,
        total,
        groups: 1,
        names: Vec::new(),
        path: Vec::new(),
        disjunctions: 0,
        depth: 0,
    };
    let mut node = parser.disjunction()?;
    if parser.at < parser.input.len() {
        return Err("Unmatched ')'".into());
    }
    parser.resolve(&mut node)?;
    Ok(Pattern {
        node,
        groups: parser.groups,
        names: parser
            .names
            .into_iter()
            .map(|group| (group.name, group.index))
            .collect(),
    })
}

/// Counts the groups of a pattern, with the whole match, and reports whether
/// any has a name.
fn count_groups(input: &[u32], nested: bool) -> (u32, bool) {
    let (mut count, mut named, mut depth, mut at) = (1, false, 0, 0);
    let is = |at: usize, c: char| input.get(at) == Some(&u32::from(c));
    while at < input.len() {
        if is(at, '\\') {
            at += 1;
        } else if is(at, '[') && (depth == 0 || nested) {
            depth += 1;
        } else if is(at, ']') && depth > 0 {
            depth -= 1;
        } else if is(at, '(') && depth == 0 {
            if !is(at + 1, '?') {
                count += 1;
            } else if is(at + 2, '<') && !is(at + 3, '=') && !is(at + 3, '!') {
                count += 1;
                named = true;
            }
        }
        at += 1;
    }
    (count, named)
}

impl Parser {
    /// Returns the next character.
    fn peek(&self) -> Option<u32> {
        self.input.get(self.at).copied()
    }

    /// Returns the character `ahead` of the next one.
    fn peek_at(&self, ahead: usize) -> Option<u32> {
        self.input.get(self.at + ahead).copied()
    }

    /// Takes the next character if it is the given one.
    fn eat(&mut self, c: char) -> bool {
        let found = self.peek() == Some(c.into());
        self.at += usize::from(found);
        found
    }

    /// Takes the given characters if all of them follow.
    fn eat_all(&mut self, text: &str) -> bool {
        let found = text
            .chars()
            .enumerate()
            .all(|(ahead, c)| self.peek_at(ahead) == Some(c.into()));
        if found {
            self.at += text.len();
        }
        found
    }

    /// Reports whether code points are used instead of code units.
    fn is_unicode(&self) -> bool {
        self.flags.is_unicode()
    }

    /// Reads alternatives.
    fn disjunction(&mut self) -> Result<Node> {
        self.depth += 1;
        if self.depth > 1000 {
            return Err("Regular expression too large".into());
        }
        let number = self.disjunctions;
        self.disjunctions += 1;
        let mut parts = Vec::new();
        loop {
            self.path.push((number, parts.len() as u32));
            let part = self.alternative();
            self.path.pop();
            parts.push(part?);
            if !self.eat('|') {
                break;
            }
        }
        self.depth -= 1;
        Ok(if parts.len() == 1 {
            parts.remove(0)
        } else {
            Node::Alt(parts)
        })
    }

    /// Reads terms up to the end of the alternative.
    fn alternative(&mut self) -> Result<Node> {
        let mut parts = Vec::new();
        while let Some(c) = self.peek() {
            if c == u32::from('|') || c == u32::from(')') {
                break;
            }
            let first = self.groups;
            let (node, repeatable) = self.term()?;
            parts.push(self.quantifier(node, repeatable, first)?);
        }
        Ok(match parts.len() {
            0 => Node::Empty,
            1 => parts.remove(0),
            _ => Node::Cat(parts),
        })
    }

    /// Reads one term without its quantifier. Also returns whether it can have
    /// one.
    fn term(&mut self) -> Result<(Node, bool)> {
        let Some(c) = self.peek().and_then(char::from_u32) else {
            let c = self.peek().unwrap_or_default();
            self.at += 1;
            return Ok((self.char(c), true));
        };
        self.at += 1;
        Ok(match c {
            '^' => (Node::Start(self.flags.multiline), false),
            '$' => (Node::End(self.flags.multiline), false),
            '.' => {
                let set = if self.flags.dot_all {
                    CodeSet::default()
                } else {
                    line_ends()
                };
                (Node::Set(set.inverted()), true)
            }
            '(' => self.group()?,
            '[' => (self.class()?, true),
            '\\' => self.escape()?,
            '*' | '+' | '?' => return Err("Nothing to repeat".into()),
            '{' => {
                self.at -= 1;
                if self.is_unicode() || self.braces().is_some() {
                    return Err("Nothing to repeat".into());
                }
                self.at += 1;
                (self.char(c.into()), true)
            }
            '}' | ']' if self.is_unicode() => return Err("Lone quantifier brackets".into()),
            _ => (self.char(c.into()), true),
        })
    }

    /// Returns the node for a character.
    fn char(&self, c: u32) -> Node {
        if !self.flags.ignore_case {
            return Node::Char(c);
        }
        let mut set = CodeSet::one(c);
        set.close_over_case(self.is_unicode());
        if set.ranges() == [(c, c)] {
            Node::Char(c)
        } else {
            Node::Set(set)
        }
    }

    /// Reads `{n}`, `{n,}` or `{n,m}`. Takes nothing if there is none.
    fn braces(&mut self) -> Option<(u32, u32)> {
        let start = self.at;
        let found = self.eat('{').then(|| {
            let min = self.number()?;
            let max = if self.eat(',') {
                if self.peek() == Some('}'.into()) {
                    u32::MAX
                } else {
                    self.number()?
                }
            } else {
                min
            };
            self.eat('}').then_some((min, max))
        });
        if found.flatten().is_none() {
            self.at = start;
        }
        found.flatten()
    }

    /// Reads a decimal number; large ones become the largest.
    fn number(&mut self) -> Option<u32> {
        let start = self.at;
        let mut value = 0u32;
        while let Some(c @ 48..=57) = self.peek() {
            value = value.saturating_mul(10).saturating_add(c - 48);
            self.at += 1;
        }
        (self.at > start).then_some(value)
    }

    /// Reads the quantifier after a term, if there is one.
    fn quantifier(&mut self, node: Node, repeatable: bool, first: u32) -> Result<Node> {
        let (min, max) = if self.eat('*') {
            (0, u32::MAX)
        } else if self.eat('+') {
            (1, u32::MAX)
        } else if self.eat('?') {
            (0, 1)
        } else if let Some(range) = self.braces() {
            range
        } else {
            return Ok(node);
        };
        if min > max {
            return Err("numbers out of order in {} quantifier".into());
        }
        if !repeatable {
            return Err("Nothing to repeat".into());
        }
        let greedy = !self.eat('?');
        Ok(Node::Repeat {
            node: Box::new(node),
            min,
            max,
            greedy,
            groups: (first, self.groups),
        })
    }

    /// Reads what follows an opening parenthesis.
    fn group(&mut self) -> Result<(Node, bool)> {
        if !self.eat('?') {
            let index = self.groups;
            self.groups += 1;
            let node = self.close()?;
            return Ok((Node::Group(index, Box::new(node)), true));
        }
        if self.eat(':') {
            return Ok((self.close()?, true));
        }
        for (start, negate, behind) in [
            ("=", false, false),
            ("!", true, false),
            ("<=", false, true),
            ("<!", true, true),
        ] {
            if self.eat_all(start) {
                let node = Box::new(self.close()?);
                let repeatable = !behind && !self.is_unicode();
                let look = Node::Look {
                    node,
                    negate,
                    behind,
                };
                return Ok((look, repeatable));
            }
        }
        if self.eat('<') {
            let name = self.group_name()?;
            let index = self.groups;
            self.groups += 1;
            let excludes = |other: &NamedGroup| {
                other.path.iter().any(|(number, alternative)| {
                    self.path
                        .iter()
                        .any(|(here, this)| here == number && this != alternative)
                })
            };
            if self
                .names
                .iter()
                .any(|other| other.name == name && !excludes(other))
            {
                return Err("Duplicate capture group name".into());
            }
            self.names.push(NamedGroup {
                name,
                index,
                path: self.path.clone(),
            });
            let node = self.close()?;
            return Ok((Node::Group(index, Box::new(node)), true));
        }
        let before = self.flags;
        self.modifiers()?;
        let node = self.close();
        self.flags = before;
        Ok((node?, true))
    }

    /// Reads flags that are switched on and off up to the colon.
    fn modifiers(&mut self) -> Result<()> {
        let mut seen = Vec::new();
        let mut on = true;
        loop {
            let Some(c) = self.peek() else {
                return Err("Invalid group".into());
            };
            self.at += 1;
            let flag = match char::from_u32(c) {
                Some('i') => &mut self.flags.ignore_case,
                Some('m') => &mut self.flags.multiline,
                Some('s') => &mut self.flags.dot_all,
                Some('-') if on => {
                    on = false;
                    continue;
                }
                Some(':') if !seen.is_empty() => return Ok(()),
                _ => return Err("Invalid group".into()),
            };
            if seen.contains(&c) {
                return Err("Repeated flag in modifiers".into());
            }
            seen.push(c);
            *flag = on;
        }
    }

    /// Reads the inside of a group and its closing parenthesis.
    fn close(&mut self) -> Result<Node> {
        let node = self.disjunction()?;
        if self.eat(')') {
            Ok(node)
        } else {
            Err("Unterminated group".into())
        }
    }

    /// Reads the name of a group after its opening bracket.
    fn group_name(&mut self) -> Result<String> {
        let bad = || String::from("Invalid capture group name");
        let mut name = String::new();
        while !self.eat('>') {
            let mut c = self.peek().ok_or_else(bad)?;
            self.at += 1;
            if c == u32::from('\\') {
                if !self.eat('u') {
                    return Err(bad());
                }
                c = self.unicode_escape(true).ok_or_else(bad)?;
            } else if let (0xd800..=0xdbff, Some(low @ 0xdc00..=0xdfff)) = (c, self.peek()) {
                self.at += 1;
                c = 0x10000 + ((c - 0xd800) << 10) + (low - 0xdc00);
            }
            let c = char::from_u32(c).ok_or_else(bad)?;
            let fits = c == '$'
                || c == '_'
                || if name.is_empty() {
                    unicode::is_id_start(c)
                } else {
                    unicode::is_id_continue(c) || matches!(c, '\u{200c}' | '\u{200d}')
                };
            if !fits {
                return Err(bad());
            }
            name.push(c);
        }
        if name.is_empty() {
            return Err(bad());
        }
        Ok(name)
    }

    /// Reads exactly `count` hexadecimal digits, or nothing.
    fn hex(&mut self, count: usize) -> Option<u32> {
        let mut value = 0;
        for ahead in 0..count {
            let digit = char::from_u32(self.peek_at(ahead)?)?.to_digit(16)?;
            value = value * 16 + digit;
        }
        self.at += count;
        Some(value)
    }

    /// Reads what follows `\u`. `full` allows braces and joins surrogates.
    fn unicode_escape(&mut self, full: bool) -> Option<u32> {
        let start = self.at;
        if full && self.eat('{') {
            let mut value = 0u32;
            let digits = self.at;
            while let Some(digit) = self
                .peek()
                .and_then(char::from_u32)
                .and_then(|c| c.to_digit(16))
            {
                value = value.saturating_mul(16).saturating_add(digit);
                self.at += 1;
            }
            if self.at > digits && value <= 0x10ffff && self.eat('}') {
                return Some(value);
            }
            self.at = start;
            return None;
        }
        let first = self.hex(4)?;
        if full && (0xd800..=0xdbff).contains(&first) {
            let before = self.at;
            if self.eat_all("\\u")
                && let Some(low @ 0xdc00..=0xdfff) = self.hex(4)
            {
                return Some(0x10000 + ((first - 0xd800) << 10) + (low - 0xdc00));
            }
            self.at = before;
        }
        Some(first)
    }

    /// Reads what follows a backslash outside of classes.
    fn escape(&mut self) -> Result<(Node, bool)> {
        let Some(c) = self.peek() else {
            return Err("\\ at end of pattern".into());
        };
        let ignore_case = self.flags.ignore_case;
        match char::from_u32(c) {
            Some('b' | 'B') => {
                self.at += 1;
                let negate = c == u32::from('B');
                let set = self.word_characters();
                return Ok((Node::Word { negate, set }, false));
            }
            Some('A') if self.is_unicode() => {
                self.at += 1;
                return Ok((Node::Start(false), false));
            }
            Some('z') if self.is_unicode() => {
                self.at += 1;
                return Ok((Node::End(false), false));
            }
            Some('Z') if self.is_unicode() => {
                self.at += 1;
                let ending = ["\r\n", "[\\n\\r\\u2028\\u2029]", ""].join("|");
                let units: Vec<u16> = format!("(?:{ending})$").encode_utf16().collect();
                let node = parse(&units, Flags::default())?.node;
                let look = Node::Look {
                    node: Box::new(node),
                    negate: false,
                    behind: false,
                };
                return Ok((look, false));
            }
            Some('k') if self.is_unicode() || self.has_names => {
                self.at += 1;
                if !self.eat('<') {
                    return Err("Invalid named reference".into());
                }
                let name = self.group_name()?;
                return Ok((Node::NamedReference(name, ignore_case), true));
            }
            Some('1'..='9') => {
                let start = self.at;
                let group = self.number().unwrap_or(u32::MAX);
                if group < self.total {
                    let node = Node::BackReference {
                        groups: vec![group],
                        ignore_case,
                    };
                    return Ok((node, true));
                }
                if self.is_unicode() {
                    return Err("Invalid escape".into());
                }
                self.at = start;
            }
            _ => {}
        }
        if let Some(mut contents) = self.class_escape()? {
            if ignore_case && self.is_unicode() && !self.flags.sets {
                contents.set.close_over_case(true);
            }
            return Ok((self.contents_node(contents), true));
        }
        let c = self.character_escape(false)?;
        Ok((self.char(c), true))
    }

    /// Returns the characters of `\w`.
    fn word_characters(&self) -> CodeSet {
        let mut set = CodeSet::new(vec![(48, 57), (65, 90), (95, 95), (97, 122)]);
        if self.flags.ignore_case && self.is_unicode() {
            set.close_over_case(true);
        }
        set
    }

    /// Reads the rest of an escape that stands for a set, if it is one.
    fn class_escape(&mut self) -> Result<Option<Contents>> {
        let Some(c) = self.peek().and_then(char::from_u32) else {
            return Ok(None);
        };
        let set = match c {
            'd' | 'D' => digits(),
            's' | 'S' => spaces(),
            'w' | 'W' => self.word_characters(),
            'p' | 'P' if self.is_unicode() => {
                self.at += 1;
                return self.property(c == 'P').map(Some);
            }
            _ => return Ok(None),
        };
        self.at += 1;
        Ok(Some(Contents {
            set: if c.is_ascii_uppercase() {
                set.inverted()
            } else {
                set
            },
            ..Contents::default()
        }))
    }

    /// Reads a property in braces.
    fn property(&mut self, negate: bool) -> Result<Contents> {
        let bad = || String::from("Invalid property name");
        if !self.eat('{') {
            return Err(bad());
        }
        let mut text = String::new();
        while !self.eat('}') {
            let c = self.peek().and_then(char::from_u32).ok_or_else(bad)?;
            if !c.is_ascii_alphanumeric() && c != '_' && c != '=' {
                return Err(bad());
            }
            text.push(c);
            self.at += 1;
        }
        let ranges = match text.split_once('=') {
            Some((name, value)) => {
                let name = match name {
                    "General_Category" | "gc" => "gc",
                    "Script" | "sc" => "sc",
                    "Script_Extensions" | "scx" => "scx",
                    _ => return Err(bad()),
                };
                if name != "gc" && matches!(value, "Unknown" | "Zzzz") {
                    let parts =
                        ["Cn", "Co", "Cs"].map(|part| unicode::code_points("gc", Some(part)));
                    Some(parts.into_iter().flatten().flatten().collect())
                } else {
                    unicode::code_points(name, Some(value))
                }
            }
            None => match text.as_str() {
                "Any" => Some(vec![(0, 0x10ffff)]),
                "ASCII" => Some(vec![(0, 127)]),
                "Assigned" => unicode::code_points("gc", Some("Cn"))
                    .map(|ranges| CodeSet::new(ranges).inverted().ranges().to_vec()),
                name => unicode::code_points("gc", Some(name))
                    .or_else(|| unicode::code_points(name, None)),
            },
        };
        if let Some(ranges) = ranges {
            let mut set = CodeSet::new(ranges);
            if self.flags.sets && self.flags.ignore_case {
                set.close_over_case(true);
            }
            return Ok(Contents {
                set: if negate { set.inverted() } else { set },
                ..Contents::default()
            });
        }
        let sequences = unicode::emoji_sequences(&text)
            .filter(|_| self.flags.sets && !negate)
            .ok_or_else(bad)?;
        let mut contents = Contents {
            may_have_strings: true,
            ..Contents::default()
        };
        let mut single = Vec::new();
        for sequence in sequences {
            let points: Vec<u32> = sequence.chars().map(u32::from).collect();
            match points[..] {
                [only] => single.push((only, only)),
                _ => self.add_string(&mut contents, &points),
            }
        }
        contents.set.add(&CodeSet::new(single));
        Ok(contents)
    }

    /// Adds a string that is not one character long, in the form used for
    /// comparing.
    fn add_string(&self, contents: &mut Contents, points: &[u32]) {
        let string: Vec<u32> = if self.flags.ignore_case {
            points.iter().map(|c| canonical(*c, true)).collect()
        } else {
            points.to_vec()
        };
        if !contents.strings.contains(&string) {
            contents.strings.push(string);
        }
    }

    /// Reads the rest of an escape that stands for one character.
    fn character_escape(&mut self, in_class: bool) -> Result<u32> {
        let bad = || Err(String::from("Invalid escape"));
        let unicode = self.is_unicode();
        let Some(code) = self.peek() else {
            return Err("\\ at end of pattern".into());
        };
        self.at += 1;
        let Some(c) = char::from_u32(code) else {
            return if unicode { bad() } else { Ok(code) };
        };
        Ok(match c {
            't' => 9,
            'n' => 10,
            'v' => 11,
            'f' => 12,
            'r' => 13,
            'b' if in_class => 8,
            '-' if in_class && unicode => code,
            'c' => {
                let next = self.peek();
                let extra = in_class
                    && !unicode
                    && (is(next, char::is_ascii_digit) || next == Some('_'.into()));
                if is(next, char::is_ascii_alphabetic) || extra {
                    self.at += 1;
                    return Ok(next.unwrap_or_default() % 32);
                }
                if unicode {
                    return Err("Invalid unicode escape".into());
                }
                self.at -= 1;
                u32::from('\\')
            }
            '0' if !is(self.peek(), char::is_ascii_digit) => 0,
            '0'..='7' if !unicode => {
                let mut value = code - 48;
                let end = self.at + 2;
                while let Some(digit @ 48..=55) = self.peek()
                    && self.at < end
                    && value * 8 + digit - 48 <= 255
                {
                    value = value * 8 + digit - 48;
                    self.at += 1;
                }
                value
            }
            'x' => match self.hex(2) {
                Some(value) => value,
                None if unicode => return bad(),
                None => code,
            },
            'u' => match self.unicode_escape(unicode) {
                Some(value) => value,
                None if unicode => return Err("Invalid Unicode escape".into()),
                None => code,
            },
            _ if unicode => {
                if !is_syntax(code) {
                    return bad();
                }
                code
            }
            'k' if self.has_names => return Err("Invalid named reference".into()),
            _ => code,
        })
    }

    /// Reads a class after its opening bracket.
    fn class(&mut self) -> Result<Node> {
        if self.flags.sets {
            let contents = self.set_class()?;
            return Ok(self.contents_node(contents));
        }
        let negate = self.eat('^');
        let mut ranges = Vec::new();
        let mut set = CodeSet::default();
        loop {
            if self.eat(']') {
                break;
            }
            let first = self.class_atom()?;
            if self.peek() != Some('-'.into()) || self.peek_at(1) == Some(']'.into()) {
                match first {
                    Ok(c) => ranges.push((c, c)),
                    Err(other) => set.add(&other),
                }
                continue;
            }
            self.at += 1;
            let last = self.class_atom()?;
            match (first, last) {
                (Ok(first), Ok(last)) if first <= last => ranges.push((first, last)),
                (Ok(_), Ok(_)) => return Err("Range out of order in character class".into()),
                _ if self.is_unicode() => return Err("Invalid character class".into()),
                (first, last) => {
                    ranges.push(('-'.into(), '-'.into()));
                    for part in [first, last] {
                        match part {
                            Ok(c) => ranges.push((c, c)),
                            Err(other) => set.add(&other),
                        }
                    }
                }
            }
        }
        set.add(&CodeSet::new(ranges));
        if self.flags.ignore_case {
            set.close_over_case(self.is_unicode());
        }
        Ok(Node::Set(if negate { set.inverted() } else { set }))
    }

    /// Reads one character or escaped set of a class.
    fn class_atom(&mut self) -> Result<std::result::Result<u32, CodeSet>> {
        let Some(c) = self.peek() else {
            return Err("Unterminated character class".into());
        };
        self.at += 1;
        if c != u32::from('\\') {
            return Ok(Ok(c));
        }
        if let Some(contents) = self.class_escape()? {
            return Ok(Err(contents.set));
        }
        self.character_escape(true).map(Ok)
    }

    /// Reads a class of the `v` flag after its opening bracket.
    fn set_class(&mut self) -> Result<Contents> {
        self.depth += 1;
        if self.depth > 1000 {
            return Err("Regular expression too large".into());
        }
        let negate = self.eat('^');
        let mut contents = Contents::default();
        let mut first = true;
        let mut operator = None;
        while !self.eat(']') {
            if self.peek().is_none() {
                return Err("Unterminated character class".into());
            }
            let found = ["--", "&&"].into_iter().find(|text| self.eat_all(text));
            if found.is_some() {
                let fits = !first && (operator == found || operator.is_none());
                if !fits {
                    return Err("Invalid set operation in character class".into());
                }
                operator = found;
            } else if operator.is_some() {
                return Err("Invalid set operation in character class".into());
            }
            if found == Some("&&") && self.peek() == Some('&'.into()) {
                return Err("Invalid character in character class".into());
            }
            let (mut operand, single) = self.set_operand()?;
            if let Some(start) = single {
                let is_range =
                    self.peek() == Some('-'.into()) && self.peek_at(1) != Some('-'.into());
                if is_range && operator.is_none() {
                    self.at += 1;
                    let (_, Some(end)) = self.set_operand()? else {
                        return Err("Invalid character class".into());
                    };
                    if start > end {
                        return Err("Range out of order in character class".into());
                    }
                    operand.set = CodeSet::new(vec![(start, end)]);
                    if ["--", "&&"].iter().any(|text| {
                        let mut ahead = text.chars().map(u32::from).enumerate();
                        ahead.all(|(at, c)| self.peek_at(at) == Some(c))
                    }) {
                        return Err("Invalid set operation in character class".into());
                    }
                }
                if self.flags.ignore_case {
                    operand.set.close_over_case(true);
                }
            }
            match found {
                None => {
                    contents.set.add(&operand.set);
                    for string in operand.strings {
                        if !contents.strings.contains(&string) {
                            contents.strings.push(string);
                        }
                    }
                    contents.may_have_strings |= operand.may_have_strings;
                }
                Some("--") => {
                    contents.set = contents.set.without(&operand.set);
                    contents
                        .strings
                        .retain(|string| !operand.strings.contains(string));
                }
                Some(_) => {
                    contents.set = contents.set.intersection(&operand.set);
                    contents
                        .strings
                        .retain(|string| operand.strings.contains(string));
                    contents.may_have_strings &= operand.may_have_strings;
                }
            }
            let unions = !first && found.is_none();
            first = false;
            if unions && self.next_is_operator() {
                return Err("Invalid set operation in character class".into());
            }
        }
        self.depth -= 1;
        if negate {
            if contents.may_have_strings {
                return Err("Negated character class may contain strings".into());
            }
            contents.set = contents.set.inverted();
        }
        Ok(contents)
    }

    /// Reports whether a set operator follows.
    fn next_is_operator(&self) -> bool {
        let (first, second) = (self.peek(), self.peek_at(1));
        first == second && (first == Some('-'.into()) || first == Some('&'.into()))
    }

    /// Reads one operand of a class of the `v` flag. For a single character,
    /// returns it too.
    fn set_operand(&mut self) -> Result<(Contents, Option<u32>)> {
        let Some(c) = self.peek() else {
            return Err("Unterminated character class".into());
        };
        self.at += 1;
        let single = |c: u32| {
            let contents = Contents {
                set: CodeSet::one(c),
                ..Contents::default()
            };
            (contents, Some(c))
        };
        match char::from_u32(c) {
            Some('[') => return Ok((self.set_class()?, None)),
            Some('\\') => {}
            Some('(' | ')' | ']' | '{' | '}' | '/' | '-' | '|') => {
                return Err("Invalid character in character class".into());
            }
            Some(first) => {
                if self.peek() == Some(c) && "&!#$%*+,.:;<=>?@^`~".contains(first) {
                    return Err("Invalid set operation in character class".into());
                }
                return Ok(single(c));
            }
            None => return Ok(single(c)),
        }
        if self.eat_all("q{") {
            return Ok((self.quoted_strings()?, None));
        }
        if let Some(contents) = self.class_escape()? {
            return Ok((contents, None));
        }
        if let Some(next) = self.peek().and_then(char::from_u32)
            && "&-!#%,:;<=>@`~".contains(next)
        {
            self.at += 1;
            return Ok(single(next.into()));
        }
        self.character_escape(true).map(single)
    }

    /// Reads strings after `\q{`.
    fn quoted_strings(&mut self) -> Result<Contents> {
        let mut contents = Contents::default();
        let mut string = Vec::new();
        loop {
            let ends = self.eat('}');
            if ends || self.eat('|') {
                if let [only] = string[..] {
                    let mut set = CodeSet::one(only);
                    if self.flags.ignore_case {
                        set.close_over_case(true);
                    }
                    contents.set.add(&set);
                } else {
                    self.add_string(&mut contents, &string);
                    contents.may_have_strings = true;
                }
                string.clear();
                if ends {
                    return Ok(contents);
                }
                continue;
            }
            let (_, Some(c)) = self.set_operand()? else {
                return Err("Invalid escape".into());
            };
            string.push(c);
        }
    }

    /// Returns the node for the contents of a class: longer strings first.
    fn contents_node(&self, contents: Contents) -> Node {
        let Contents {
            set, mut strings, ..
        } = contents;
        if strings.is_empty() {
            return Node::Set(set);
        }
        strings.sort_by_key(|string| std::cmp::Reverse(string.len()));
        let mut parts: Vec<Node> = Vec::with_capacity(strings.len() + 1);
        let mut set = Some(set).filter(|set| !set.is_empty());
        for string in strings {
            if string.is_empty() {
                parts.extend(set.take().map(Node::Set));
                parts.push(Node::Empty);
            } else {
                parts.push(Node::Cat(string.iter().map(|c| self.char(*c)).collect()));
            }
        }
        parts.extend(set.map(Node::Set));
        Node::Alt(parts)
    }

    /// Replaces references by name with the groups that have it.
    fn resolve(&self, node: &mut Node) -> Result<()> {
        match node {
            Node::NamedReference(name, ignore_case) => {
                let found = self.names.iter().filter(|group| group.name == *name);
                let groups: Vec<u32> = found.map(|group| group.index).collect();
                if groups.is_empty() {
                    return Err("Invalid named capture referenced".into());
                }
                *node = Node::BackReference {
                    groups,
                    ignore_case: *ignore_case,
                };
                Ok(())
            }
            Node::Cat(parts) | Node::Alt(parts) => {
                parts.iter_mut().try_for_each(|part| self.resolve(part))
            }
            Node::Repeat { node, .. } | Node::Group(_, node) | Node::Look { node, .. } => {
                self.resolve(node)
            }
            _ => Ok(()),
        }
    }
}
