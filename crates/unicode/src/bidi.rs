//! The order of text that runs in both directions, after annex 9 of the Unicode
//! standard.

use crate::property::{BidiClass, bidi_class, bracket};
use BidiClass::{
    AL, AN, B, BN, CS, EN, ES, ET, FSI, L, LRE, LRI, LRO, NSM, ON, PDF, PDI, R, RLE, RLI, RLO, S,
    WS,
};

/// How deep embeddings can be.
const MOST_DEPTH: u8 = 125;

/// Reports whether text may have parts that run from right to left.
pub fn needs_reordering(text: &str) -> bool {
    !text.is_ascii()
        && text.bytes().any(|byte| byte >= 0xd6)
        && text
            .chars()
            .any(|c| c >= '\u{590}' && matches!(bidi_class(c), R | AL | AN | RLE | RLO | RLI))
}

/// Returns 1 if the first letter runs from right to left, 0 if it runs from
/// left to right and nothing if there is none.
pub fn first_direction(text: &str) -> Option<u8> {
    let mut depth = 0;
    for c in text.chars() {
        match bidi_class(c) {
            LRI | RLI | FSI => depth += 1,
            PDI if depth > 0 => depth -= 1,
            L if depth == 0 => return Some(0),
            R | AL if depth == 0 => return Some(1),
            B => return None,
            _ => {}
        }
    }
    None
}

/// The state of an embedding.
#[derive(Clone, Copy)]
struct Entry {
    /// Its level.
    level: u8,
    /// What overrides the classes.
    force: Option<BidiClass>,
    /// Whether it is an isolate.
    is_isolate: bool,
}

/// Returns the direction of a level.
fn direction(level: u8) -> BidiClass {
    if level % 2 == 0 { L } else { R }
}

/// Reports whether a character is removed for the rules.
fn is_removed(class: BidiClass) -> bool {
    matches!(class, RLE | LRE | RLO | LRO | PDF | BN)
}

/// Returns the level of each character of a paragraph, given with their
/// classes. `base` is the level of the paragraph.
pub fn levels(text: &[(char, BidiClass)], base: u8) -> Vec<u8> {
    let count = text.len();
    let mut classes: Vec<BidiClass> = text.iter().map(|item| item.1).collect();
    let mut levels = vec![base; count];
    let mut partners: Vec<Option<usize>> = vec![None; count];
    let mut open = Vec::new();
    for (at, class) in classes.iter().enumerate() {
        match class {
            LRI | RLI | FSI => open.push(at),
            PDI => {
                if let Some(start) = open.pop() {
                    partners[start] = Some(at);
                    partners[at] = Some(start);
                }
            }
            _ => {}
        }
    }
    explicit(text, base, &partners, &mut classes, &mut levels);
    let kept: Vec<usize> = (0..count).filter(|at| !is_removed(text[*at].1)).collect();
    for sequence in sequences(&kept, text, base, &partners, &levels) {
        resolve(&sequence, text, &mut classes, &mut levels);
    }
    let mut last = base;
    for at in 0..count {
        if is_removed(text[at].1) {
            levels[at] = last;
        }
        last = levels[at];
    }
    reset_ends(text, base, &mut levels);
    levels
}

/// Gives spaces before the end and before tabs the level of the paragraph.
fn reset_ends(text: &[(char, BidiClass)], base: u8, levels: &mut [u8]) {
    let mut is_trailing = true;
    for at in (0..text.len()).rev() {
        match text[at].1 {
            S | B => {
                levels[at] = base;
                is_trailing = true;
            }
            WS | FSI | LRI | RLI | PDI => {
                if is_trailing {
                    levels[at] = base;
                }
            }
            class if is_removed(class) => {
                if is_trailing {
                    levels[at] = base;
                }
            }
            _ => is_trailing = false,
        }
    }
}

/// Gives every character the level its embeddings and isolates ask for.
fn explicit(
    text: &[(char, BidiClass)],
    base: u8,
    partners: &[Option<usize>],
    classes: &mut [BidiClass],
    levels: &mut [u8],
) {
    let mut stack = vec![Entry {
        level: base,
        force: None,
        is_isolate: false,
    }];
    let (mut lost_isolates, mut lost_embeddings, mut isolates) = (0, 0, 0);
    for at in 0..text.len() {
        let top = *stack.last().expect("the paragraph stays");
        let class = text[at].1;
        match class {
            RLE | LRE | RLO | LRO => {
                levels[at] = top.level;
                let is_right = matches!(class, RLE | RLO);
                let level = next_level(top.level, is_right);
                if level <= MOST_DEPTH && lost_isolates == 0 && lost_embeddings == 0 {
                    stack.push(Entry {
                        level,
                        force: match class {
                            RLO => Some(R),
                            LRO => Some(L),
                            _ => None,
                        },
                        is_isolate: false,
                    });
                } else if lost_isolates == 0 {
                    lost_embeddings += 1;
                }
            }
            RLI | LRI | FSI => {
                levels[at] = top.level;
                if let Some(force) = top.force {
                    classes[at] = force;
                }
                let is_right = match class {
                    RLI => true,
                    LRI => false,
                    _ => is_right_inside(text, at, partners),
                };
                let level = next_level(top.level, is_right);
                if level <= MOST_DEPTH && lost_isolates == 0 && lost_embeddings == 0 {
                    isolates += 1;
                    stack.push(Entry {
                        level,
                        force: None,
                        is_isolate: true,
                    });
                } else {
                    lost_isolates += 1;
                }
            }
            PDI => {
                if lost_isolates > 0 {
                    lost_isolates -= 1;
                } else if isolates > 0 {
                    lost_embeddings = 0;
                    while !stack.last().is_some_and(|entry| entry.is_isolate) {
                        stack.pop();
                    }
                    stack.pop();
                    isolates -= 1;
                }
                let top = *stack.last().expect("the paragraph stays");
                levels[at] = top.level;
                if let Some(force) = top.force {
                    classes[at] = force;
                }
            }
            PDF => {
                levels[at] = top.level;
                if lost_isolates == 0 {
                    if lost_embeddings > 0 {
                        lost_embeddings -= 1;
                    } else if !top.is_isolate && stack.len() >= 2 {
                        stack.pop();
                    }
                }
            }
            B => levels[at] = base,
            BN => levels[at] = top.level,
            _ => {
                levels[at] = top.level;
                if let Some(force) = top.force {
                    classes[at] = force;
                }
            }
        }
    }
}

/// Returns the next higher level of a direction.
fn next_level(level: u8, is_right: bool) -> u8 {
    if is_right {
        (level + 1) | 1
    } else {
        (level + 2) & !1
    }
}

/// Reports whether an isolate starts with text from right to left.
fn is_right_inside(text: &[(char, BidiClass)], start: usize, partners: &[Option<usize>]) -> bool {
    let end = partners[start].unwrap_or(text.len());
    let mut at = start + 1;
    while at < end {
        match text[at].1 {
            L => return false,
            R | AL => return true,
            LRI | RLI | FSI => at = partners[at].unwrap_or(end),
            _ => {}
        }
        at += 1;
    }
    false
}

/// A sequence of runs that isolates connect.
struct Sequence {
    /// The numbers of the characters.
    items: Vec<usize>,
    /// The direction before it.
    start: BidiClass,
    /// The direction after it.
    end: BidiClass,
}

/// Splits characters into sequences of runs.
fn sequences(
    kept: &[usize],
    text: &[(char, BidiClass)],
    paragraph: u8,
    partners: &[Option<usize>],
    levels: &[u8],
) -> Vec<Sequence> {
    let mut runs: Vec<&[usize]> = Vec::new();
    let mut start = 0;
    for at in 1..=kept.len() {
        if at == kept.len() || levels[kept[at]] != levels[kept[at - 1]] {
            runs.push(&kept[start..at]);
            start = at;
        }
    }
    let is_start = |at: usize| matches!(text[at].1, LRI | RLI | FSI);
    let mut place = vec![usize::MAX; text.len()];
    for (number, run) in runs.iter().enumerate() {
        place[run[0]] = number;
    }
    let base = |at: Option<&usize>, fallback: u8| at.map_or(fallback, |at| levels[*at]);
    let mut found = Vec::new();
    for run in &runs {
        if text[run[0]].1 == PDI && partners[run[0]].is_some() {
            continue;
        }
        let mut items = run.to_vec();
        loop {
            let last = items[items.len() - 1];
            if !is_start(last) {
                break;
            }
            let Some(end) = partners[last] else { break };
            let number = place[end];
            if number == usize::MAX {
                break;
            }
            items.extend_from_slice(runs[number]);
        }
        let level = levels[items[0]];
        let first = kept.partition_point(|at| *at < items[0]);
        let before = base(first.checked_sub(1).map(|at| &kept[at]), paragraph);
        let last = items[items.len() - 1];
        let after = if is_start(last) {
            paragraph
        } else {
            let next = kept.partition_point(|at| *at <= last);
            base(kept.get(next), paragraph)
        };
        found.push(Sequence {
            items,
            start: direction(level.max(before)),
            end: direction(level.max(after)),
        });
    }
    found
}

/// Works out the levels of the characters of a sequence.
fn resolve(
    sequence: &Sequence,
    text: &[(char, BidiClass)],
    classes: &mut [BidiClass],
    levels: &mut [u8],
) {
    let items = &sequence.items;
    weak(sequence, classes);
    let level = levels[items[0]];
    let own = direction(level);
    brackets(sequence, text, own, classes);
    let mut at = 0;
    while at < items.len() {
        if !is_neutral(classes[items[at]]) {
            at += 1;
            continue;
        }
        let start = at;
        while at < items.len() && is_neutral(classes[items[at]]) {
            at += 1;
        }
        let strong = |class: BidiClass| if matches!(class, EN | AN) { R } else { class };
        let before = match start {
            0 => sequence.start,
            _ => strong(classes[items[start - 1]]),
        };
        let after = match items.get(at) {
            None => sequence.end,
            Some(next) => strong(classes[*next]),
        };
        let class = if before == after { before } else { own };
        for item in &items[start..at] {
            classes[*item] = class;
        }
    }
    for item in items {
        levels[*item] = match (level % 2, classes[*item]) {
            (0, R) | (1, L | EN | AN) => level + 1,
            (0, EN | AN) => level + 2,
            _ => level,
        };
    }
}

/// Reports whether a class takes the direction of what is around it.
fn is_neutral(class: BidiClass) -> bool {
    matches!(class, B | S | WS | ON | FSI | LRI | RLI | PDI)
}

/// Settles numbers and what belongs to them.
fn weak(sequence: &Sequence, classes: &mut [BidiClass]) {
    let items = &sequence.items;
    let mut before = sequence.start;
    for item in items {
        if classes[*item] == NSM {
            classes[*item] = if matches!(before, LRI | RLI | FSI | PDI) {
                ON
            } else {
                before
            };
        }
        before = classes[*item];
    }
    let mut strong = sequence.start;
    for item in items {
        match classes[*item] {
            class @ (L | R | AL) => strong = class,
            EN if strong == AL => classes[*item] = AN,
            _ => {}
        }
    }
    for item in items {
        if classes[*item] == AL {
            classes[*item] = R;
        }
    }
    for at in 1..items.len().saturating_sub(1) {
        let (one, own, other) = (
            classes[items[at - 1]],
            classes[items[at]],
            classes[items[at + 1]],
        );
        if one == other && (own == ES && one == EN || own == CS && matches!(one, EN | AN)) {
            classes[items[at]] = one;
        }
    }
    let mut at = 0;
    while at < items.len() {
        if classes[items[at]] != ET {
            at += 1;
            continue;
        }
        let start = at;
        while at < items.len() && classes[items[at]] == ET {
            at += 1;
        }
        let is_next = |place: Option<usize>| {
            place
                .and_then(|place| items.get(place))
                .is_some_and(|item| classes[*item] == EN)
        };
        if is_next(start.checked_sub(1)) || is_next(Some(at)) {
            for item in &items[start..at] {
                classes[*item] = EN;
            }
        }
    }
    let mut strong = sequence.start;
    for item in items {
        match classes[*item] {
            ES | ET | CS => classes[*item] = ON,
            class @ (L | R) => strong = class,
            EN if strong == L => classes[*item] = L,
            _ => {}
        }
    }
}

/// Returns one character for brackets that are the same.
fn canonical(c: char) -> char {
    match c {
        '\u{2329}' => '\u{3008}',
        '\u{232a}' => '\u{3009}',
        c => c,
    }
}

/// Settles brackets, so that both of a pair have the same direction.
fn brackets(
    sequence: &Sequence,
    text: &[(char, BidiClass)],
    own: BidiClass,
    classes: &mut [BidiClass],
) {
    let items = &sequence.items;
    let mut open: Vec<(char, usize)> = Vec::new();
    let mut pairs = Vec::new();
    for (place, item) in items.iter().enumerate() {
        if classes[*item] != ON {
            continue;
        }
        let c = text[*item].0;
        let Some((other, is_closing)) = bracket(c) else {
            continue;
        };
        if !is_closing {
            if open.len() == 63 {
                break;
            }
            open.push((canonical(other), place));
            continue;
        }
        let found = open.iter().rposition(|(wanted, _)| *wanted == canonical(c));
        if let Some(found) = found {
            pairs.push((open[found].1, place));
            open.truncate(found);
        }
    }
    pairs.sort_unstable();
    let strong = |class: BidiClass| match class {
        EN | AN | R => Some(R),
        L => Some(L),
        _ => None,
    };
    for (start, end) in pairs {
        let mut has_other = false;
        let mut has_own = false;
        for item in &items[start + 1..end] {
            match strong(classes[*item]) {
                Some(class) if class == own => has_own = true,
                Some(_) => has_other = true,
                None => {}
            }
        }
        let class = if has_own {
            own
        } else if has_other {
            let before = items[..start]
                .iter()
                .rev()
                .find_map(|item| strong(classes[*item]));
            if before.unwrap_or(sequence.start) == own {
                own
            } else {
                direction(1 - u8::from(own == R))
            }
        } else {
            continue;
        };
        for place in [start, end] {
            classes[items[place]] = class;
            for item in &items[place + 1..] {
                if text[*item].1 != NSM {
                    break;
                }
                classes[*item] = class;
            }
        }
    }
}

/// Returns the order runs with levels are shown in, from left to right.
pub fn visual_order(levels: &[u8]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..levels.len()).collect();
    let most = levels.iter().copied().max().unwrap_or(0);
    let least = levels.iter().copied().filter(|level| level % 2 == 1).min();
    let Some(least) = least else { return order };
    for level in (least..=most).rev() {
        let mut at = 0;
        while at < order.len() {
            if levels[order[at]] < level {
                at += 1;
                continue;
            }
            let start = at;
            while at < order.len() && levels[order[at]] >= level {
                at += 1;
            }
            order[start..at].reverse();
        }
    }
    order
}

/// Returns the classes of the characters of a text.
pub fn classify(text: &str) -> Vec<(char, BidiClass)> {
    text.chars().map(|c| (c, bidi_class(c))).collect()
}
