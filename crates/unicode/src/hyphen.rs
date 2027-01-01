//! Where words can be parted with a hyphen, by the patterns of their language
//! after Liang's algorithm.

use crate::property::word;

/// The patterns of all languages, as `tools/hyphens.py` describes them.
static TABLE: &[u8] = include_bytes!("data/hyphens.bin");

/// How many bytes the head of a language has.
const HEAD: usize = 14;

/// Set in a branch if a pattern ends there.
const ENDS: u8 = 64;

/// Set in a branch if more letters follow.
const GOES_ON: u8 = 128;

/// The patterns of a language.
#[derive(Clone, Copy, Debug)]
pub struct Hyphens {
    /// The part of the table for the language.
    part: &'static [u8],
    /// How many letters are at least before a hyphen.
    pub before: usize,
    /// How many letters are at least after one.
    pub after: usize,
}

/// Reads the 16-bit number at an offset.
fn short(table: &[u8], at: usize) -> usize {
    usize::from(u16::from_le_bytes([table[at], table[at + 1]]))
}

/// Returns the tag patterns are kept by for a language tag in small letters.
fn known_tag(language: &str) -> &str {
    let main = language.split('-').next().unwrap_or("");
    match main {
        "en" if matches!(language, "en" | "en-us") => "en-us",
        "en" => "en-gb",
        "nb" | "nn" => "no",
        main => main,
    }
}

impl Hyphens {
    /// Returns the patterns of a language by its tag, if they are known.
    pub fn of(language: &str) -> Option<Hyphens> {
        let language = language.to_ascii_lowercase();
        let wanted = known_tag(&language).as_bytes();
        let (heads, _) = TABLE[2..].as_chunks::<HEAD>();
        let heads = &heads[..short(TABLE, 0)];
        let is_wanted = |head: &[u8; HEAD]| {
            let tag = head[..8].split(|byte| *byte == 0).next();
            tag == Some(wanted)
        };
        let head = heads.iter().find(|head| is_wanted(head))?;
        let start = u32::from_le_bytes([head[8], head[9], head[10], head[11]]);
        Some(Hyphens {
            part: &TABLE[start as usize..],
            before: head[12].into(),
            after: head[13].into(),
        })
    }

    /// Returns the number of a letter, or nothing if no pattern has it.
    fn number(&self, letter: char) -> Option<u8> {
        let wanted = u16::try_from(u32::from(letter)).ok()?;
        let (mut low, mut high) = (0, short(self.part, 8));
        while low < high {
            let middle = (low + high) / 2;
            match short(self.part, 10 + 2 * middle).cmp(&usize::from(wanted)) {
                std::cmp::Ordering::Equal => return Some(middle as u8),
                std::cmp::Ordering::Less => low = middle + 1,
                std::cmp::Ordering::Greater => high = middle,
            }
        }
        None
    }

    /// Finds the branch of a node for a letter. Returns where the levels of the
    /// pattern that ends there and the next node are, if there are any.
    fn branch(&self, node: usize, letter: u8) -> Option<(Option<usize>, Option<usize>)> {
        let nodes = 10 + 2 * short(self.part, 8);
        let mut at = nodes + node;
        let count = self.part[at];
        at += 1;
        for _ in 0..count {
            let mark = self.part[at];
            at += 1;
            let levels = (mark & ENDS != 0).then(|| {
                at += 2;
                short(self.part, at - 2)
            });
            let next = (mark & GOES_ON != 0).then(|| {
                at += 3;
                short(self.part, at - 3) | usize::from(self.part[at - 1]) << 16
            });
            if mark & (ENDS - 1) == letter {
                return Some((levels, next));
            }
        }
        None
    }

    /// Returns the offsets in a word where it can be parted. How many letters
    /// have to be before and after them is not looked at.
    pub fn places(&self, text: &str) -> Vec<usize> {
        let small = |c: char| {
            let mut all = c.to_lowercase();
            let first = all.next().filter(|_| all.next().is_none());
            self.number(first.unwrap_or(c))
        };
        let edge = || std::iter::once(self.number('.'));
        let letters: Vec<Option<u8>> = edge()
            .chain(text.chars().map(small))
            .chain(edge())
            .collect();
        let mut levels = vec![0; letters.len() + 1];
        let pool = word(self.part, 0) as usize;
        for start in 0..letters.len() {
            let mut node = Some(word(self.part, 1) as usize);
            for letter in &letters[start..] {
                let (Some(at), Some(letter)) = (node, letter) else {
                    break;
                };
                let Some((found, next)) = self.branch(at, *letter) else {
                    break;
                };
                if let Some(found) = found {
                    let own = &self.part[pool + found..];
                    let first = start + usize::from(own[0]);
                    let own = &own[2..2 + usize::from(own[1])];
                    for (level, own) in levels[first..].iter_mut().zip(own) {
                        *level = (*level).max(*own);
                    }
                }
                node = next;
            }
        }
        let offsets = text.char_indices().enumerate().skip(1);
        offsets
            .filter(|(number, _)| levels[number + 1] % 2 == 1)
            .map(|(_, (at, _))| at)
            .collect()
    }
}
