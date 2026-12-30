//! Running compiled patterns by backtracking.

use crate::Interrupted;
use crate::compile::{Op, Program, Table};
use crate::set::canonical;

/// Says that a group did not match.
pub(crate) const NONE: u32 = u32::MAX;

/// Text as code units.
pub(crate) trait Units: Copy {
    /// Returns the number of units.
    fn len(self) -> usize;
    /// Returns the unit at an offset.
    fn at(self, at: usize) -> u16;
    /// Returns the first place from `start` whose unit is in the table.
    fn find(self, start: usize, table: &Table) -> Option<usize>;
}

impl Units for &[u8] {
    #[inline(always)]
    fn len(self) -> usize {
        <[u8]>::len(self)
    }

    #[inline(always)]
    fn at(self, at: usize) -> u16 {
        self[at].into()
    }

    fn find(self, start: usize, table: &Table) -> Option<usize> {
        let rest = self.get(start..)?;
        let found = rest.iter().position(|unit| table.has((*unit).into()));
        found.map(|at| start + at)
    }
}

impl Units for &[u16] {
    #[inline(always)]
    fn len(self) -> usize {
        <[u16]>::len(self)
    }

    #[inline(always)]
    fn at(self, at: usize) -> u16 {
        self[at]
    }

    fn find(self, start: usize, table: &Table) -> Option<usize> {
        let rest = self.get(start..)?;
        let found = rest.iter().position(|unit| table.has((*unit).into()));
        found.map(|at| start + at)
    }
}

/// Something to undo or to try next when the current way fails.
#[derive(Clone, Copy)]
enum Entry {
    /// Goes on at an instruction and position.
    Branch { pc: u32, at: u32 },
    /// Goes on after a run that read less.
    Shorter { pc: u32, low: u32, high: u32 },
    /// Goes on after a run that read more, with this many still allowed.
    Longer { pc: u32, at: u32, left: u32 },
    /// Restores a position of a group.
    Slot { slot: u32, old: u32 },
    /// Restores a loop counter and where its round began.
    Counter { counter: u32, count: u32, mark: u32 },
}

/// Memory that is kept from one search to the next.
#[derive(Default)]
pub(crate) struct Scratch {
    /// What to do when the current way fails.
    stack: Vec<Entry>,
    /// Starts and ends of the groups.
    pub(crate) slots: Vec<u32>,
    /// Rounds of each loop and where the current one began.
    counters: Vec<(u32, u32)>,
}

/// One search.
pub(crate) struct Machine<'r, U> {
    /// The instructions.
    pub(crate) program: &'r Program,
    /// The text.
    pub(crate) text: U,
    /// Whether surrogates are read in pairs.
    pub(crate) unicode: bool,
    /// Memory.
    pub(crate) scratch: &'r mut Scratch,
    /// Asked now and then whether to give up.
    pub(crate) interrupt: &'r dyn Fn() -> bool,
    /// Failures until the next question.
    pub(crate) fuel: u32,
}

/// Failures between two questions whether to give up.
pub(crate) const FUEL: u32 = 1 << 16;

/// Reports whether a unit is the first of a surrogate pair.
#[inline(always)]
fn is_high(unit: u16) -> bool {
    unit & 0xfc00 == 0xd800
}

/// Reports whether a unit is the second of a surrogate pair.
#[inline(always)]
fn is_low(unit: u16) -> bool {
    unit & 0xfc00 == 0xdc00
}

/// Reports whether a unit ends a line.
#[inline]
fn ends_line(unit: u16) -> bool {
    matches!(unit, 10 | 13 | 0x2028 | 0x2029)
}

impl<U: Units> Machine<'_, U> {
    /// Reads the character after `at`. Returns it and where it ends.
    #[inline(always)]
    fn read(&self, at: usize) -> Option<(u32, usize)> {
        if at >= self.text.len() {
            return None;
        }
        let unit = self.text.at(at);
        if self.unicode && is_high(unit) && at + 1 < self.text.len() {
            let low = self.text.at(at + 1);
            if is_low(low) {
                return Some((join(unit, low), at + 2));
            }
        }
        Some((unit.into(), at + 1))
    }

    /// Reads the character before `at`. Returns it and where it begins.
    #[inline(always)]
    fn read_back(&self, at: usize) -> Option<(u32, usize)> {
        let start = at.checked_sub(1)?;
        let unit = self.text.at(start);
        if self.unicode && is_low(unit) && start > 0 {
            let high = self.text.at(start - 1);
            if is_high(high) {
                return Some((join(high, unit), start - 1));
            }
        }
        Some((unit.into(), start))
    }

    /// Reads a character in either direction.
    #[inline(always)]
    fn step(&self, at: usize, back: bool) -> Option<(u32, usize)> {
        if back {
            self.read_back(at)
        } else {
            self.read(at)
        }
    }

    /// Reports whether a position is between the halves of a surrogate pair that
    /// are read together.
    fn is_inside_pair(&self, at: usize) -> bool {
        self.unicode
            && at > 0
            && at < self.text.len()
            && is_low(self.text.at(at))
            && is_high(self.text.at(at - 1))
    }

    /// Searches from `start`, or only there if `sticky` is set. The groups are
    /// in the scratch memory afterwards.
    ///
    /// # Errors
    ///
    /// Fails when the search was interrupted.
    pub(crate) fn search(
        &mut self,
        start: usize,
        sticky: bool,
        groups: u32,
    ) -> Result<bool, Interrupted> {
        let mut at = start;
        let program = self.program;
        self.scratch.counters.clear();
        self.scratch
            .counters
            .resize(program.counters as usize, (0, 0));
        loop {
            if !sticky && let Some(first) = &program.first {
                match self.text.find(at, first) {
                    Some(found) => at = found,
                    None => return Ok(false),
                }
                if self.is_inside_pair(at) && at > start {
                    at += 1;
                    continue;
                }
            }
            self.scratch.slots.clear();
            self.scratch.slots.resize(groups as usize * 2, NONE);
            self.scratch.stack.clear();
            if let Some(end) = self.run(0, at)? {
                self.scratch.slots[0] = at as u32;
                self.scratch.slots[1] = end as u32;
                return Ok(true);
            }
            if sticky || program.anchored || at >= self.text.len() {
                return Ok(false);
            }
            at = self.read(at).map_or(at + 1, |(_, next)| next);
        }
    }

    /// Runs from an instruction until something matches or everything fails.
    /// Returns where the match ends.
    fn run(&mut self, pc: usize, at: usize) -> Result<Option<usize>, Interrupted> {
        let base = self.scratch.stack.len();
        let program = self.program;
        let (mut pc, mut at) = (pc, at);
        loop {
            let good = match program.ops[pc] {
                Op::Char { c, back } => match self.step(at, back) {
                    Some((found, next)) if found == c => {
                        at = next;
                        true
                    }
                    _ => false,
                },
                Op::Set { set, back } => match self.step(at, back) {
                    Some((found, next)) if program.sets[set as usize].has(found) => {
                        at = next;
                        true
                    }
                    _ => false,
                },
                Op::Run {
                    set,
                    min,
                    max,
                    greedy,
                    back,
                } => self.run_set(
                    pc,
                    &mut at,
                    &program.sets[set as usize],
                    (min, max),
                    greedy,
                    back,
                ),
                Op::Jump(target) => {
                    pc = target as usize;
                    continue;
                }
                Op::Split(first, second) => {
                    self.scratch.stack.push(Entry::Branch {
                        pc: second,
                        at: at as u32,
                    });
                    pc = first as usize;
                    continue;
                }
                Op::Save(slot) => {
                    self.set_slot(slot, at as u32);
                    true
                }
                Op::Clear(first, end) => {
                    for slot in first * 2..end * 2 {
                        self.set_slot(slot, NONE);
                    }
                    true
                }
                Op::Begin(counter) => {
                    self.set_counter(counter, 0, at as u32);
                    true
                }
                Op::Loop {
                    counter,
                    min,
                    max,
                    greedy,
                    exit,
                } => {
                    let (count, _) = self.scratch.counters[counter as usize];
                    if count >= max {
                        pc = exit as usize;
                        continue;
                    }
                    if count >= min {
                        if greedy {
                            self.scratch.stack.push(Entry::Branch {
                                pc: exit,
                                at: at as u32,
                            });
                        } else {
                            self.scratch.stack.push(Entry::Longer {
                                pc: pc as u32,
                                at: at as u32,
                                left: 0,
                            });
                            pc = exit as usize;
                            continue;
                        }
                    }
                    self.set_counter(counter, count.saturating_add(1), at as u32);
                    true
                }
                Op::Progress { counter, min } => {
                    let (count, mark) = self.scratch.counters[counter as usize];
                    count <= min || mark != at as u32
                }
                Op::BackReference {
                    list,
                    ignore_case,
                    back,
                } => {
                    match self.repeat_group(&program.lists[list as usize], ignore_case, back, at) {
                        Some(next) => {
                            at = next;
                            true
                        }
                        None => false,
                    }
                }
                Op::Look { negate, next } => {
                    let height = self.scratch.stack.len();
                    let found = self.run(pc + 1, at)?.is_some();
                    if found && negate {
                        self.unwind(height);
                    } else if found {
                        self.keep_undo(height);
                    }
                    if found != negate {
                        pc = next as usize;
                        continue;
                    }
                    false
                }
                Op::Start(multiline) => at == 0 || (multiline && ends_line(self.text.at(at - 1))),
                Op::End(multiline) => {
                    at == self.text.len() || (multiline && ends_line(self.text.at(at)))
                }
                Op::Word { set, negate } => {
                    let set = &program.sets[set as usize];
                    let before = self.read_back(at).is_some_and(|(c, _)| set.has(c));
                    let after = self.read(at).is_some_and(|(c, _)| set.has(c));
                    (before != after) != negate
                }
                Op::Accept => return Ok(Some(at)),
            };
            if good {
                pc += 1;
                continue;
            }
            match self.retry(base)? {
                Some((next, place)) => (pc, at) = (next, place),
                None => return Ok(None),
            }
        }
    }

    /// Reads a run of characters of a set. Returns whether there were enough.
    #[inline(always)]
    fn run_set(
        &mut self,
        pc: usize,
        at: &mut usize,
        set: &Table,
        (min, max): (u32, u32),
        greedy: bool,
        back: bool,
    ) -> bool {
        let wanted = if greedy { max } else { min };
        let mut count = 0;
        let mut low = *at;
        while count < wanted {
            match self.step(*at, back) {
                Some((c, next)) if set.has(c) => *at = next,
                _ => break,
            }
            count += 1;
            if count == min {
                low = *at;
            }
        }
        if count < min {
            return false;
        }
        if greedy {
            if *at != low {
                self.scratch.stack.push(Entry::Shorter {
                    pc: pc as u32 + 1,
                    low: low as u32,
                    high: *at as u32,
                });
            }
        } else if max > min {
            self.scratch.stack.push(Entry::Longer {
                pc: pc as u32,
                at: *at as u32,
                left: max - min,
            });
        }
        true
    }

    /// Goes back to the last choice above `base` and takes the next way.
    /// Returns where to go on.
    #[inline]
    fn retry(&mut self, base: usize) -> Result<Option<(usize, usize)>, Interrupted> {
        self.fuel -= 1;
        if self.fuel == 0 {
            self.fuel = FUEL;
            if (self.interrupt)() {
                return Err(Interrupted);
            }
        }
        while self.scratch.stack.len() > base {
            let Some(entry) = self.scratch.stack.pop() else {
                break;
            };
            match entry {
                Entry::Branch { pc, at } => return Ok(Some((pc as usize, at as usize))),
                Entry::Shorter { pc, low, high } => {
                    let back = low > high;
                    let step = self.step(high as usize, !back);
                    let next = step.map_or(low, |(_, next)| next as u32);
                    if next != low {
                        self.scratch.stack.push(Entry::Shorter {
                            pc,
                            low,
                            high: next,
                        });
                    }
                    return Ok(Some((pc as usize, next as usize)));
                }
                Entry::Longer { pc, at, left } => {
                    if let Some(found) = self.longer(pc as usize, at as usize, left) {
                        return Ok(Some(found));
                    }
                }
                Entry::Slot { slot, old } => self.scratch.slots[slot as usize] = old,
                Entry::Counter {
                    counter,
                    count,
                    mark,
                } => self.scratch.counters[counter as usize] = (count, mark),
            }
        }
        Ok(None)
    }

    /// Goes on with one more round of a loop or run that wants few.
    fn longer(&mut self, pc: usize, at: usize, left: u32) -> Option<(usize, usize)> {
        match self.program.ops[pc] {
            Op::Loop { counter, .. } => {
                let (count, _) = self.scratch.counters[counter as usize];
                self.set_counter(counter, count.saturating_add(1), at as u32);
                Some((pc + 1, at))
            }
            Op::Run { set, back, .. } => {
                let (c, next) = self.step(at, back)?;
                if !self.program.sets[set as usize].has(c) {
                    return None;
                }
                if left > 1 {
                    self.scratch.stack.push(Entry::Longer {
                        pc: pc as u32,
                        at: next as u32,
                        left: if left == u32::MAX { left } else { left - 1 },
                    });
                }
                Some((pc + 1, next))
            }
            _ => None,
        }
    }

    /// Changes a position of a group so that it can be undone.
    #[inline(always)]
    fn set_slot(&mut self, slot: u32, value: u32) {
        let old = std::mem::replace(&mut self.scratch.slots[slot as usize], value);
        if old != value {
            self.scratch.stack.push(Entry::Slot { slot, old });
        }
    }

    /// Changes a loop counter so that it can be undone.
    fn set_counter(&mut self, counter: u32, count: u32, mark: u32) {
        let place = &mut self.scratch.counters[counter as usize];
        let (old_count, old_mark) = std::mem::replace(place, (count, mark));
        self.scratch.stack.push(Entry::Counter {
            counter,
            count: old_count,
            mark: old_mark,
        });
    }

    /// Undoes all changes above a height of the stack.
    fn unwind(&mut self, height: usize) {
        while self.scratch.stack.len() > height {
            match self.scratch.stack.pop() {
                Some(Entry::Slot { slot, old }) => self.scratch.slots[slot as usize] = old,
                Some(Entry::Counter {
                    counter,
                    count,
                    mark,
                }) => self.scratch.counters[counter as usize] = (count, mark),
                _ => {}
            }
        }
    }

    /// Drops the choices above a height of the stack, but keeps what is needed
    /// to undo changes.
    fn keep_undo(&mut self, height: usize) {
        let mut kept = height;
        for at in height..self.scratch.stack.len() {
            let entry = self.scratch.stack[at];
            if matches!(entry, Entry::Slot { .. } | Entry::Counter { .. }) {
                self.scratch.stack[kept] = entry;
                kept += 1;
            }
        }
        self.scratch.stack.truncate(kept);
    }

    /// Reads what one of the groups matched. Returns where that ends.
    fn repeat_group(
        &self,
        groups: &[u32],
        ignore_case: bool,
        back: bool,
        at: usize,
    ) -> Option<usize> {
        let slots = &self.scratch.slots;
        let found = groups.iter().find_map(|group| {
            let (start, end) = (slots[*group as usize * 2], slots[*group as usize * 2 + 1]);
            (start != NONE && end != NONE).then_some((start as usize, end as usize))
        });
        let Some((start, end)) = found else {
            return Some(at);
        };
        let length = end - start;
        let from = if back { at.checked_sub(length)? } else { at };
        if from + length > self.text.len()
            || self.is_inside_pair(from)
            || self.is_inside_pair(from + length)
        {
            return None;
        }
        if !ignore_case {
            let same = (0..length).all(|i| self.text.at(start + i) == self.text.at(from + i));
            return same.then_some(if back { from } else { from + length });
        }
        let (mut one, mut two) = (start, from);
        while one < end {
            let ((a, next_one), (b, next_two)) = (self.read(one)?, self.read(two)?);
            if a != b && canonical(a, self.unicode) != canonical(b, self.unicode) {
                return None;
            }
            (one, two) = (next_one, next_two);
        }
        Some(if back { from } else { from + length })
    }
}

/// Joins a surrogate pair.
#[inline(always)]
fn join(high: u16, low: u16) -> u32 {
    0x10000 + ((u32::from(high) - 0xd800) << 10) + (u32::from(low) - 0xdc00)
}
