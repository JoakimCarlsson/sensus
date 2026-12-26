//! Turning patterns into instructions.

use crate::parse::{Node, Pattern};
use crate::set::CodeSet;

/// An instruction. Those with `back` read towards the start of the text.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Op {
    /// Reads this character.
    Char { c: u32, back: bool },
    /// Reads a character of a set.
    Set { set: u32, back: bool },
    /// Reads characters of a set as often as possible, or as rarely.
    Run {
        set: u32,
        min: u32,
        max: u32,
        greedy: bool,
        back: bool,
    },
    /// Goes on elsewhere.
    Jump(u32),
    /// Goes on at the first place, and at the second if that fails.
    Split(u32, u32),
    /// Remembers the position as the start or end of a group.
    Save(u32),
    /// Forgets the matches of groups, from the first to before the second.
    Clear(u32, u32),
    /// Sets the counter of a loop to zero.
    Begin(u32),
    /// Decides whether a loop goes on after this instruction or at `exit`.
    Loop {
        counter: u32,
        min: u32,
        max: u32,
        greedy: bool,
        exit: u32,
    },
    /// Fails if a round of a loop that was not required read nothing.
    Progress { counter: u32, min: u32 },
    /// Reads what one of the groups in a list matched.
    BackReference {
        list: u32,
        ignore_case: bool,
        back: bool,
    },
    /// Tries what follows up to [`Op::Accept`] without moving, then goes on at
    /// `next`.
    Look { negate: bool, next: u32 },
    /// Tests for the start of the text or a line.
    Start(bool),
    /// Tests for the end of the text or a line.
    End(bool),
    /// Tests for the boundary of a word made of a set.
    Word { set: u32, negate: bool },
    /// The pattern or a look around matched.
    Accept,
}

/// A set prepared for quick tests.
#[derive(Debug)]
pub(crate) struct Table {
    /// The answers for the first 256 code points.
    low: [u64; 4],
    /// The ranges above.
    high: Box<[(u32, u32)]>,
}

impl Table {
    /// Prepares a set.
    fn new(set: &CodeSet) -> Self {
        let mut low = [0u64; 4];
        for (first, last) in set.ranges() {
            for c in *first..=(*last).min(255) {
                low[(c / 64) as usize] |= 1 << (c % 64);
            }
        }
        let high = set.ranges().iter().filter(|(_, last)| *last > 255);
        Table {
            low,
            high: high
                .map(|(first, last)| ((*first).max(256), *last))
                .collect(),
        }
    }

    /// Reports whether the set has a code point.
    #[inline(always)]
    pub(crate) fn has(&self, c: u32) -> bool {
        if c < 256 {
            return self.low[(c / 64) as usize] >> (c % 64) & 1 == 1;
        }
        self.has_high(c)
    }

    /// Reports whether the set has a code point above the first 256.
    fn has_high(&self, c: u32) -> bool {
        match &self.high[..] {
            [] => false,
            [(first, last)] => (*first..=*last).contains(&c),
            ranges => {
                let at = ranges.partition_point(|(first, _)| *first <= c);
                at > 0 && ranges[at - 1].1 >= c
            }
        }
    }
}

/// A compiled pattern.
#[derive(Debug)]
pub(crate) struct Program {
    /// The instructions.
    pub(crate) ops: Vec<Op>,
    /// The sets they use.
    pub(crate) sets: Vec<Table>,
    /// Groups named by back references.
    pub(crate) lists: Vec<Vec<u32>>,
    /// Number of loop counters.
    pub(crate) counters: u32,
    /// The code units a match can start with, if that is known.
    pub(crate) first: Option<Table>,
    /// Whether a match can only start at the beginning of the text.
    pub(crate) anchored: bool,
}

/// Writes instructions.
struct Compiler {
    /// The program so far.
    program: Program,
    /// Source of each set in the program.
    sources: Vec<CodeSet>,
}

/// Compiles a pattern.
///
/// # Errors
///
/// Fails when the program would be too large.
pub(crate) fn compile(pattern: &Pattern) -> Result<Program, String> {
    let (first, empty) = first_characters(&pattern.node);
    let starts = first.filter(|_| !empty).map(|set| {
        let high = set.ranges().iter().any(|(_, last)| *last > 0xffff);
        let mut units = set.intersection(&CodeSet::new(vec![(0, 0xffff)]));
        if high {
            units.add(&CodeSet::new(vec![(0xd800, 0xdbff)]));
        }
        Table::new(&units)
    });
    let mut compiler = Compiler {
        program: Program {
            ops: Vec::new(),
            sets: Vec::new(),
            lists: Vec::new(),
            counters: 0,
            first: starts,
            anchored: is_anchored(&pattern.node),
        },
        sources: Vec::new(),
    };
    compiler.node(&pattern.node, false);
    compiler.push(Op::Accept);
    if compiler.program.ops.len() > 1 << 22 {
        return Err("Regular expression too large".into());
    }
    Ok(compiler.program)
}

/// Reports whether a pattern can only match at the beginning of the text.
fn is_anchored(node: &Node) -> bool {
    match node {
        Node::Start(multiline) => !multiline,
        Node::Cat(parts) => parts.first().is_some_and(is_anchored),
        Node::Alt(parts) => parts.iter().all(is_anchored),
        Node::Group(_, node) => is_anchored(node),
        _ => false,
    }
}

/// Returns the characters a match of a node can start with, or nothing if any,
/// and whether it can match without reading.
fn first_characters(node: &Node) -> (Option<CodeSet>, bool) {
    match node {
        Node::Char(c) => (Some(CodeSet::one(*c)), false),
        Node::Set(set) => (Some(set.clone()), false),
        Node::Group(_, node) => first_characters(node),
        Node::Repeat { node, min, .. } => {
            let (set, empty) = first_characters(node);
            (set, empty || *min == 0)
        }
        Node::Alt(parts) => {
            let mut all = Some(CodeSet::default());
            let mut any_empty = false;
            for part in parts {
                let (set, empty) = first_characters(part);
                any_empty |= empty;
                all = all.zip(set).map(|(mut all, set)| {
                    all.add(&set);
                    all
                });
            }
            (all, any_empty)
        }
        Node::Cat(parts) => {
            let mut all = CodeSet::default();
            for part in parts {
                let (set, empty) = first_characters(part);
                let Some(set) = set else {
                    return (None, true);
                };
                all.add(&set);
                if !empty {
                    return (Some(all), false);
                }
            }
            (Some(all), true)
        }
        Node::BackReference { .. } | Node::NamedReference(..) => (None, true),
        Node::Empty | Node::Look { .. } | Node::Start(_) | Node::End(_) | Node::Word { .. } => {
            (Some(CodeSet::default()), true)
        }
    }
}

/// Reports whether a node can match without reading anything.
fn can_be_empty(node: &Node) -> bool {
    match node {
        Node::Char(_) | Node::Set(_) => false,
        Node::Group(_, node) => can_be_empty(node),
        Node::Repeat { node, min, .. } => *min == 0 || can_be_empty(node),
        Node::Alt(parts) => parts.iter().any(can_be_empty),
        Node::Cat(parts) => parts.iter().all(can_be_empty),
        _ => true,
    }
}

impl Compiler {
    /// Appends an instruction and returns its place.
    fn push(&mut self, op: Op) -> usize {
        self.program.ops.push(op);
        self.program.ops.len() - 1
    }

    /// Returns the place of the next instruction.
    fn here(&self) -> u32 {
        self.program.ops.len() as u32
    }

    /// Returns the number of a set.
    fn set(&mut self, set: &CodeSet) -> u32 {
        if let Some(at) = self.sources.iter().position(|other| other == set) {
            return at as u32;
        }
        self.program.sets.push(Table::new(set));
        self.sources.push(set.clone());
        self.sources.len() as u32 - 1
    }

    /// Returns the number of a new loop counter.
    fn counter(&mut self) -> u32 {
        self.program.counters += 1;
        self.program.counters - 1
    }

    /// Compiles a node.
    fn node(&mut self, node: &Node, back: bool) {
        match node {
            Node::Empty | Node::NamedReference(..) => {}
            Node::Char(c) => {
                self.push(Op::Char { c: *c, back });
            }
            Node::Set(set) => {
                let set = self.set(set);
                self.push(Op::Set { set, back });
            }
            Node::Cat(parts) if back => {
                parts.iter().rev().for_each(|part| self.node(part, back));
            }
            Node::Cat(parts) => parts.iter().for_each(|part| self.node(part, back)),
            Node::Alt(parts) => self.alternatives(parts, back),
            Node::Group(index, node) => {
                self.push(Op::Save(index * 2 + u32::from(back)));
                self.node(node, back);
                self.push(Op::Save(index * 2 + u32::from(!back)));
            }
            Node::Repeat {
                node,
                min,
                max,
                greedy,
                groups,
            } => self.repeat(node, (*min, *max), *greedy, *groups, back),
            Node::BackReference {
                groups,
                ignore_case,
            } => {
                self.program.lists.push(groups.clone());
                self.push(Op::BackReference {
                    list: self.program.lists.len() as u32 - 1,
                    ignore_case: *ignore_case,
                    back,
                });
            }
            Node::Look {
                node,
                negate,
                behind,
            } => {
                let negate = *negate;
                let start = self.push(Op::Accept);
                self.node(node, *behind);
                self.push(Op::Accept);
                let next = self.here();
                self.program.ops[start] = Op::Look { negate, next };
            }
            Node::Start(multiline) => {
                self.push(Op::Start(*multiline));
            }
            Node::End(multiline) => {
                self.push(Op::End(*multiline));
            }
            Node::Word { negate, set } => {
                let set = self.set(set);
                self.push(Op::Word {
                    set,
                    negate: *negate,
                });
            }
        }
    }

    /// Compiles alternatives.
    fn alternatives(&mut self, parts: &[Node], back: bool) {
        let mut ends = Vec::with_capacity(parts.len());
        for (index, part) in parts.iter().enumerate() {
            if index + 1 == parts.len() {
                self.node(part, back);
                break;
            }
            let split = self.push(Op::Accept);
            self.node(part, back);
            ends.push(self.push(Op::Accept));
            self.program.ops[split] = Op::Split(split as u32 + 1, self.here());
        }
        let end = self.here();
        for at in ends {
            self.program.ops[at] = Op::Jump(end);
        }
    }

    /// Compiles a repetition.
    fn repeat(
        &mut self,
        node: &Node,
        (min, max): (u32, u32),
        greedy: bool,
        groups: (u32, u32),
        back: bool,
    ) {
        if max == 0 {
            return;
        }
        let single = match node {
            Node::Char(c) => Some(CodeSet::one(*c)),
            Node::Set(set) => Some(set.clone()),
            _ => None,
        };
        if let Some(set) = single {
            let set = self.set(&set);
            self.push(Op::Run {
                set,
                min,
                max,
                greedy,
                back,
            });
            return;
        }
        if min == 1 && max == 1 {
            self.node(node, back);
            return;
        }
        let clear = groups.0 < groups.1;
        let empty = can_be_empty(node);
        if min == 0 && !empty && (max == 1 || max == u32::MAX) {
            let split = self.push(Op::Accept);
            if clear {
                self.push(Op::Clear(groups.0, groups.1));
            }
            self.node(node, back);
            if max > 1 {
                self.push(Op::Jump(split as u32));
            }
            let (body, end) = (split as u32 + 1, self.here());
            self.program.ops[split] = if greedy {
                Op::Split(body, end)
            } else {
                Op::Split(end, body)
            };
            return;
        }
        let counter = self.counter();
        self.push(Op::Begin(counter));
        let start = self.push(Op::Accept);
        if clear {
            self.push(Op::Clear(groups.0, groups.1));
        }
        self.node(node, back);
        if empty {
            self.push(Op::Progress { counter, min });
        }
        self.push(Op::Jump(start as u32));
        self.program.ops[start] = Op::Loop {
            counter,
            min,
            max,
            greedy,
            exit: self.here(),
        };
    }
}
