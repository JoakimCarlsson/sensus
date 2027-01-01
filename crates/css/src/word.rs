//! Keywords by number.

use crate::generated::WORDS;
use std::fmt;
use std::sync::OnceLock;

/// A keyword the standards define, in small letters.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Word(pub u16);

/// The size of the table of words by hash, a power of two.
const SLOTS: usize = 4096;

/// Returns a number that differs for most texts.
fn hash(text: &[u8]) -> usize {
    let mut hash = 0xcbf2_9ce4_u32;
    for byte in text {
        hash = (hash ^ u32::from(byte.to_ascii_lowercase())).wrapping_mul(0x0100_0193);
    }
    (hash ^ (hash >> 15)) as usize & (SLOTS - 1)
}

/// Returns the words by hash, each as its number plus 1.
fn slots() -> &'static [u16; SLOTS] {
    static TABLE: OnceLock<Box<[u16; SLOTS]>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table = Box::new([0; SLOTS]);
        for (number, word) in WORDS.iter().enumerate() {
            let mut at = hash(word.as_bytes());
            while table[at] != 0 {
                at = (at + 1) & (SLOTS - 1);
            }
            table[at] = number as u16 + 1;
        }
        table
    })
}

impl Word {
    /// Returns the word with a name in letters of any size.
    pub fn find(text: &str) -> Option<Word> {
        if text.starts_with("--") {
            return None;
        }
        let table = slots();
        let mut at = hash(text.as_bytes());
        while table[at] != 0 {
            let number = table[at] - 1;
            if WORDS[number as usize].eq_ignore_ascii_case(text) {
                return Some(Word(number));
            }
            at = (at + 1) & (SLOTS - 1);
        }
        None
    }

    /// Returns the name.
    pub fn name(self) -> &'static str {
        WORDS[self.0 as usize]
    }

    /// Reports whether it stands for a value of any property.
    pub fn is_global(self) -> bool {
        matches!(
            self,
            Word::INITIAL
                | Word::INHERIT
                | Word::UNSET
                | Word::REVERT
                | Word::REVERT_LAYER
                | Word::REVERT_RULE
        )
    }
}

impl fmt::Debug for Word {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}
