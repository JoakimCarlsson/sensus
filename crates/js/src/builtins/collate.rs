//! Comparing text the way people sort it.

use std::cmp::Ordering;
use unicode::Form;

/// Returns the group a character sorts in: spaces, punctuation, symbols, digits
/// and letters.
fn group(c: char) -> u8 {
    if c.is_whitespace() {
        return 0;
    }
    if c.is_numeric() {
        return 3;
    }
    if c.is_alphabetic() {
        return 4;
    }
    match unicode::category(c).short_name().as_bytes().first() {
        Some(b'P') => 1,
        _ => 2,
    }
}

/// The order of ASCII punctuation and symbols.
const MARKS: &str = "_-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";

/// Returns what decides first: the character without accents and case.
fn primary(c: char) -> (u8, u32) {
    let place = MARKS.chars().position(|mark| mark == c);
    let lower = c.to_lowercase().next().unwrap_or(c);
    match place {
        Some(place) => (1, place as u32),
        None => (group(c), lower.into()),
    }
}

/// Splits text into characters without accents and the accents.
fn split(text: &str) -> (Vec<char>, Vec<char>) {
    let decomposed = unicode::normalize(text, Form::Nfd);
    let is_ignored = |c: &char| c.is_control() && !c.is_whitespace();
    decomposed
        .chars()
        .filter(|c| !is_ignored(c))
        .partition(|c| !unicode::category(*c).is_mark())
}

/// Compares text by letters, then accents, then case with lower case first.
pub(super) fn compare(a: &str, b: &str) -> Ordering {
    let ((a_base, a_marks), (b_base, b_marks)) = (split(a), split(b));
    let letters = a_base
        .iter()
        .map(|c| primary(*c))
        .cmp(b_base.iter().map(|c| primary(*c)));
    let is_upper = |c: &char| c.is_uppercase();
    letters
        .then_with(|| a_marks.cmp(&b_marks))
        .then_with(|| a_base.iter().map(is_upper).cmp(b_base.iter().map(is_upper)))
}
