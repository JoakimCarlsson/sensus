//! Regular expressions with the syntax and meaning ECMAScript gives them.

mod compile;
mod exec;
mod parse;
mod set;

use compile::Program;
use exec::{FUEL, Machine, NONE, Scratch, Units};
use std::cell::RefCell;

/// Letters that change how a pattern matches.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Flags {
    /// `d`: callers want the positions of groups.
    pub indices: bool,
    /// `g`: callers want all matches.
    pub global: bool,
    /// `i`: case is ignored.
    pub ignore_case: bool,
    /// `m`: `^` and `$` match at every line.
    pub multiline: bool,
    /// `s`: `.` matches line ends too.
    pub dot_all: bool,
    /// `u`: the pattern and text are code points.
    pub unicode: bool,
    /// `v`: like `u`, with set operations in classes.
    pub sets: bool,
    /// `y`: callers want matches at one place only.
    pub sticky: bool,
}

impl Flags {
    /// Parses flags. Returns nothing for unknown or repeated letters.
    pub fn parse(text: &str) -> Option<Flags> {
        let mut flags = Flags::default();
        for c in text.chars() {
            let flag = match c {
                'd' => &mut flags.indices,
                'g' => &mut flags.global,
                'i' => &mut flags.ignore_case,
                'm' => &mut flags.multiline,
                's' => &mut flags.dot_all,
                'u' => &mut flags.unicode,
                'v' => &mut flags.sets,
                'y' => &mut flags.sticky,
                _ => return None,
            };
            if std::mem::replace(flag, true) {
                return None;
            }
        }
        (!(flags.unicode && flags.sets)).then_some(flags)
    }

    /// Reports whether text is read as code points.
    pub fn is_unicode(self) -> bool {
        self.unicode || self.sets
    }
}

/// The caller asked to stop a search.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Interrupted;

/// Text to search.
#[derive(Clone, Copy, Debug)]
pub enum Text<'t> {
    /// One character per byte, up to U+00FF.
    Latin1(&'t [u8]),
    /// UTF-16, which may have lone surrogates.
    Wide(&'t [u16]),
}

/// A compiled regular expression.
pub struct Regex {
    /// The instructions.
    program: Program,
    /// The flags.
    flags: Flags,
    /// Number of groups, with the whole match.
    groups: u32,
    /// Names with the groups they belong to.
    names: Vec<(String, u32)>,
    /// Memory for searches.
    scratch: RefCell<Scratch>,
}

/// The start and end of each group that matched, the whole match first.
pub type Captures = Vec<Option<(usize, usize)>>;

/// Checks that a pattern given as UTF-16 is valid without compiling it.
///
/// # Errors
///
/// Returns a message when it is not.
pub fn check(pattern: &[u16], flags: Flags) -> Result<(), String> {
    parse::parse(pattern, flags).map(|_| ())
}

impl Regex {
    /// Compiles a pattern given as UTF-16.
    ///
    /// # Errors
    ///
    /// Returns a message when the pattern is not valid.
    pub fn new(pattern: &[u16], flags: Flags) -> Result<Regex, String> {
        let pattern = parse::parse(pattern, flags)?;
        Ok(Regex {
            program: compile::compile(&pattern)?,
            flags,
            groups: pattern.groups,
            names: pattern.names,
            scratch: RefCell::default(),
        })
    }

    /// Compiles a pattern given as text with its flags.
    ///
    /// # Errors
    ///
    /// Returns a message when the pattern or a flag is not valid.
    pub fn from_text(pattern: &str, flags: &str) -> Result<Regex, String> {
        let flags = Flags::parse(flags).ok_or("Invalid flags")?;
        Regex::new(&pattern.encode_utf16().collect::<Vec<_>>(), flags)
    }

    /// Returns the flags.
    pub fn flags(&self) -> Flags {
        self.flags
    }

    /// Returns the number of groups, with the whole match.
    pub fn group_count(&self) -> usize {
        self.groups as usize
    }

    /// Returns the names with the groups they belong to, in the order of the
    /// groups. A name can appear several times.
    pub fn names(&self) -> &[(String, u32)] {
        &self.names
    }

    /// Finds the first match that starts at or after `start`, or only one at
    /// `start` if `sticky` is set. `interrupt` is asked now and then whether to
    /// give up.
    ///
    /// # Errors
    ///
    /// Fails when `interrupt` said so.
    pub fn find(
        &self,
        text: Text,
        start: usize,
        sticky: bool,
        interrupt: &dyn Fn() -> bool,
    ) -> Result<Option<Captures>, Interrupted> {
        match text {
            Text::Latin1(text) => self.search(text, start, sticky, interrupt),
            Text::Wide(text) => {
                let inside_pair = self.flags.is_unicode()
                    && start > 0
                    && start < text.len()
                    && text[start] & 0xfc00 == 0xdc00
                    && text[start - 1] & 0xfc00 == 0xd800;
                self.search(text, start - usize::from(inside_pair), sticky, interrupt)
            }
        }
    }

    /// Runs a search on one kind of text.
    fn search<U: Units>(
        &self,
        text: U,
        start: usize,
        sticky: bool,
        interrupt: &dyn Fn() -> bool,
    ) -> Result<Option<Captures>, Interrupted> {
        if start > text.len() {
            return Ok(None);
        }
        let mut scratch = self.scratch.take();
        let mut machine = Machine {
            program: &self.program,
            text,
            unicode: self.flags.is_unicode(),
            scratch: &mut scratch,
            interrupt,
            fuel: FUEL,
        };
        let found = machine.search(start, sticky, self.groups);
        let captures = found.map(|found| {
            found.then(|| {
                let (pairs, _) = scratch.slots.as_chunks::<2>();
                pairs
                    .iter()
                    .map(|[start, end]| {
                        let matched = *start != NONE && *end != NONE;
                        matched.then_some((*start as usize, *end as usize))
                    })
                    .collect()
            })
        });
        self.scratch.replace(scratch);
        captures
    }
}

#[cfg(test)]
mod tests;
