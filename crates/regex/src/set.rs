//! Sets of code points, and which code points differ only in case.

use std::collections::HashMap;
use std::sync::OnceLock;

/// The last code point.
const LAST: u32 = 0x10ffff;

/// A set of code points as sorted ranges, first and last, with gaps between.
#[derive(Clone, Default, Debug, PartialEq)]
pub(crate) struct CodeSet(Vec<(u32, u32)>);

impl CodeSet {
    /// Creates a set from ranges in any order.
    pub(crate) fn new(mut ranges: Vec<(u32, u32)>) -> Self {
        ranges.sort_unstable();
        let mut out: Vec<(u32, u32)> = Vec::with_capacity(ranges.len());
        for (first, last) in ranges {
            match out.last_mut() {
                Some(previous) if first <= previous.1.saturating_add(1) => {
                    previous.1 = previous.1.max(last);
                }
                _ => out.push((first, last)),
            }
        }
        CodeSet(out)
    }

    /// Creates a set with one code point.
    pub(crate) fn one(c: u32) -> Self {
        CodeSet(vec![(c, c)])
    }

    /// Returns the ranges.
    pub(crate) fn ranges(&self) -> &[(u32, u32)] {
        &self.0
    }

    /// Reports whether the set is empty.
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Reports whether the set has a code point.
    pub(crate) fn has(&self, c: u32) -> bool {
        let at = self.0.partition_point(|(first, _)| *first <= c);
        at > 0 && self.0[at - 1].1 >= c
    }

    /// Adds all code points of another set.
    pub(crate) fn add(&mut self, other: &CodeSet) {
        if !other.is_empty() {
            let mut ranges = std::mem::take(&mut self.0);
            ranges.extend_from_slice(&other.0);
            *self = CodeSet::new(ranges);
        }
    }

    /// Returns the code points that are not in the set.
    pub(crate) fn inverted(&self) -> CodeSet {
        let mut out = Vec::with_capacity(self.0.len() + 1);
        let mut next = 0;
        for (first, last) in &self.0 {
            if *first > next {
                out.push((next, first - 1));
            }
            next = last + 1;
        }
        if next <= LAST {
            out.push((next, LAST));
        }
        CodeSet(out)
    }

    /// Returns the code points that are in both sets.
    pub(crate) fn intersection(&self, other: &CodeSet) -> CodeSet {
        let mut out = Vec::new();
        let (mut one, mut two) = (0, 0);
        while let (Some(a), Some(b)) = (self.0.get(one), other.0.get(two)) {
            let (first, last) = (a.0.max(b.0), a.1.min(b.1));
            if first <= last {
                out.push((first, last));
            }
            if a.1 < b.1 {
                one += 1;
            } else {
                two += 1;
            }
        }
        CodeSet(out)
    }

    /// Returns the code points that are not in another set.
    pub(crate) fn without(&self, other: &CodeSet) -> CodeSet {
        self.intersection(&other.inverted())
    }

    /// Adds everything that differs from the set only in case.
    pub(crate) fn close_over_case(&mut self, unicode: bool) {
        let plain = !unicode && self.0.last().is_none_or(|(_, last)| *last < 128);
        let mut more = Vec::new();
        if plain {
            for c in 65..=90 {
                match (self.has(c), self.has(c + 32)) {
                    (true, false) => more.push((c + 32, c + 32)),
                    (false, true) => more.push((c, c)),
                    _ => {}
                }
            }
        } else {
            for group in &case_groups(unicode).groups {
                if group.iter().any(|c| self.has(*c)) {
                    more.extend(group.iter().map(|c| (*c, *c)));
                }
            }
        }
        self.add(&CodeSet::new(more));
    }
}

/// Code points grouped by what they are compared as when case is ignored.
struct CaseGroups {
    /// Groups of at least two code points.
    groups: Vec<Vec<u32>>,
    /// What each code point is compared as, if not itself.
    canonical: HashMap<u32, u32>,
}

/// Returns what a code unit is compared as without the `u` and `v` flags.
fn upper(c: u32) -> u32 {
    let Some(c) = char::from_u32(c) else {
        return c;
    };
    let code = u32::from(c);
    let mut mapped = c.to_uppercase();
    match (mapped.next(), mapped.next()) {
        (Some(only), None) => {
            let only = u32::from(only);
            if only > 0xffff || (code >= 128 && only < 128) {
                code
            } else {
                only
            }
        }
        _ => code,
    }
}

/// Returns the groups for matching with or without the `u` and `v` flags.
fn case_groups(unicode: bool) -> &'static CaseGroups {
    static GROUPS: [OnceLock<CaseGroups>; 2] = [const { OnceLock::new() }; 2];
    GROUPS[usize::from(unicode)].get_or_init(|| {
        let pairs: Vec<(u32, u32)> = if unicode {
            unicode::folds().collect()
        } else {
            let changing = unicode::code_points("Changes_When_Uppercased", None);
            let points = changing.unwrap_or_default().into_iter();
            points
                .flat_map(|(first, last)| first..=last)
                .take_while(|c| *c <= 0xffff)
                .map(|c| (c, upper(c)))
                .filter(|(c, target)| c != target)
                .collect()
        };
        let mut by_target: HashMap<u32, Vec<u32>> = HashMap::new();
        for (c, target) in &pairs {
            by_target
                .entry(*target)
                .or_insert_with(|| vec![*target])
                .push(*c);
        }
        CaseGroups {
            groups: by_target.into_values().collect(),
            canonical: pairs.into_iter().collect(),
        }
    })
}

/// Returns what a code point is compared as when case is ignored.
pub(crate) fn canonical(c: u32, unicode: bool) -> u32 {
    if c < 128 && !unicode {
        return if (97..=122).contains(&c) { c - 32 } else { c };
    }
    if c < 128 {
        return if (65..=90).contains(&c) { c + 32 } else { c };
    }
    let known = &case_groups(unicode).canonical;
    known.get(&c).copied().unwrap_or(c)
}
