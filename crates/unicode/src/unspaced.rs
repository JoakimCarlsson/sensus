//! Words of Thai, Lao, Burmese and Khmer, which have no spaces between them. They
//! are found with a dictionary, the way ICU does.

use crate::property::{LineClass, category, line_class, word};

/// The words of all scripts, as `tools/words.py` describes them.
static TABLE: &[u8] = include_bytes!("data/words.bin");

/// Set in the count of a node if a word ends before it, in a branch if the word
/// may go on, and in all but the last part of a number.
const MORE: u8 = 128;
/// The most words that are considered at one place.
const MOST: usize = 20;
/// Shorter texts are one word.
const SHORTEST_TEXT: usize = 4;
/// Shorter words take in what follows if that is no word.
const SHORT: usize = 3;

/// The first characters of the blocks of the scripts, in the order of the table.
const BLOCKS: [u32; 4] = [0xe00, 0xe80, 0x1000, 0x1780];

/// Words that start at the same place.
struct Starts {
    /// Their lengths, the shortest first.
    lengths: [u8; MOST],
    /// How many there are.
    count: usize,
    /// How many letters some word starts with, even if none ends there.
    prefix: usize,
}

impl Starts {
    /// Returns the lengths, the longest first.
    fn longest_first(&self) -> impl Iterator<Item = usize> + '_ {
        let lengths = self.lengths[..self.count].iter().rev();
        lengths.map(|length| usize::from(*length))
    }
}

/// Text in one of the scripts without anything else between.
struct Run<'a> {
    /// The number of the script.
    script: usize,
    /// The places of the characters in the block of the script.
    letters: &'a [u8],
}

/// Returns the number of the script of a character and its place in the block,
/// if it is a letter or mark of one whose words are known.
fn place_of(c: char) -> Option<(usize, u8)> {
    let code = u32::from(c);
    if !(0xe00..0x1800).contains(&code) {
        return None;
    }
    let script = BLOCKS.iter().position(|block| *block == code & !127)?;
    (line_class(c) == LineClass::SA).then_some((script, (code & 127) as u8))
}

/// Reports whether words of the script of a character are known.
pub(crate) fn is_known(c: char) -> bool {
    place_of(c).is_some()
}

/// Reads a number from the table. Returns it with the offset after it.
fn number(mut at: usize) -> (usize, usize) {
    let (mut value, mut shift) = (0, 0);
    loop {
        let part = TABLE[at];
        value |= usize::from(part & !MORE) << shift;
        at += 1;
        shift += 7;
        if part & MORE == 0 {
            return (value, at);
        }
    }
}

/// Finds the branch of a node for a letter. Returns whether there is one, and
/// the node after it if the word may go on.
fn branch(node: usize, letter: u8) -> Option<Option<usize>> {
    let count = TABLE[node] & !MORE;
    let mut at = node + 1;
    for _ in 0..count {
        let own = TABLE[at];
        at += 1;
        let mut next = None;
        if own & MORE != 0 {
            let (distance, after) = number(at);
            next = Some(node - distance);
            at = after;
        }
        if own & !MORE == letter {
            return Some(next);
        }
    }
    None
}

impl Run<'_> {
    /// Returns a character.
    fn at(&self, at: usize) -> char {
        let code = BLOCKS[self.script] + u32::from(self.letters[at]);
        char::from_u32(code).unwrap_or_default()
    }

    /// Finds the words that start at a place.
    fn starts(&self, at: usize) -> Starts {
        let mut found = Starts {
            lengths: [0; MOST],
            count: 0,
            prefix: 0,
        };
        let mut node = word(TABLE, self.script) as usize;
        for letter in self.letters.get(at..).unwrap_or_default() {
            let Some(next) = branch(node, *letter) else {
                break;
            };
            found.prefix += 1;
            let ends = next.is_none_or(|next| TABLE[next] & MORE != 0);
            if ends && found.count < MOST {
                found.lengths[found.count] = found.prefix as u8;
                found.count += 1;
            }
            match next {
                Some(next) => node = next,
                None => break,
            }
        }
        found
    }

    /// Returns the length of the word at a place that two more words can follow,
    /// if possible, or 0 if none starts there.
    fn best_length(&self, at: usize) -> usize {
        let own = self.starts(at);
        let Some(longest) = own.longest_first().next() else {
            return 0;
        };
        if own.count == 1 || at + longest >= self.letters.len() {
            return longest;
        }
        let mut best = longest;
        for length in own.longest_first() {
            let second = self.starts(at + length);
            let Some(reach) = second.longest_first().next() else {
                continue;
            };
            best = length;
            let after = at + length;
            let is_followed = after + reach >= self.letters.len()
                || second
                    .longest_first()
                    .any(|next| self.starts(after + next).count > 0);
            if is_followed {
                break;
            }
        }
        best
    }

    /// Reports whether a word may end with a character: not with a vowel that is
    /// written before its consonant, or a sign that binds the next one.
    fn can_end(&self, at: usize) -> bool {
        !matches!(
            self.at(at),
            '\u{e31}' | '\u{e40}'..='\u{e44}' | '\u{ec0}'..='\u{ec4}' | '\u{17d2}'
        )
    }

    /// Reports whether a word may begin with a character.
    fn can_begin(&self, at: usize) -> bool {
        matches!(
            self.at(at),
            '\u{e01}'..='\u{e2e}'
                | '\u{e40}'..='\u{e44}'
                | '\u{e81}'..='\u{eae}'
                | '\u{ec0}'..='\u{ec4}'
                | '\u{edc}'
                | '\u{edd}'
                | '\u{1000}'..='\u{102a}'
                | '\u{1780}'..='\u{17b3}'
        )
    }

    /// Returns how many characters from a place on are in no word.
    fn unknown_length(&self, start: usize) -> usize {
        let places = start + 1..self.letters.len();
        let is_start =
            |at: &usize| self.can_end(at - 1) && self.can_begin(*at) && self.starts(*at).count > 0;
        let end = places.into_iter().find(is_start);
        end.unwrap_or(self.letters.len()) - start
    }

    /// Returns where the word that starts at a place ends.
    fn end_of_word(&self, start: usize) -> usize {
        let count = self.letters.len();
        let mut end = start + self.best_length(start);
        if end < count && end - start < SHORT {
            let next = self.starts(end);
            if next.count == 0 && (end == start || next.prefix < SHORT) {
                end += self.unknown_length(end);
            }
        }
        while end < count && category(self.at(end)).is_mark() {
            end += 1;
        }
        for sign in ['\u{e2f}', '\u{e46}'] {
            if end < count && self.at(end) == sign && self.at(end - 1) != sign {
                end += 1;
            }
        }
        end
    }
}

/// Returns the offsets where a word ends and another one starts right after it
/// in scripts without spaces between words, sorted.
pub(crate) fn word_ends(text: &str) -> Vec<usize> {
    let mut ends = Vec::new();
    let (mut letters, mut offsets) = (Vec::new(), Vec::new());
    let mut script = 0;
    let last = std::iter::once((text.len(), None));
    for (at, place) in text
        .char_indices()
        .map(|(at, c)| (at, place_of(c)))
        .chain(last)
    {
        if !letters.is_empty() && place.is_none_or(|(own, _)| own != script) {
            let letters = std::mem::take(&mut letters);
            let offsets: Vec<usize> = std::mem::take(&mut offsets);
            let run = Run {
                script,
                letters: &letters,
            };
            let mut end = 0;
            while letters.len() >= SHORTEST_TEXT {
                end = run.end_of_word(end);
                if end >= letters.len() {
                    break;
                }
                ends.push(offsets[end]);
            }
            if place.is_some() {
                ends.push(at);
            }
        }
        if let Some((own, letter)) = place {
            script = own;
            letters.push(letter);
            offsets.push(at);
        }
    }
    ends
}
