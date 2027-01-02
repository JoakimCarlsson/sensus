//! Characters as readers see them, words and sentences, after annex 29 of the
//! Unicode standard.

use crate::property::{
    Conjunct, GraphemeClass, SentenceClass, WordClass, conjunct, grapheme_class, is_pictographic,
    sentence_class, word_class,
};
use crate::unspaced::{is_known, word_ends};

/// Calls `found` with every offset between two characters as readers see them.
pub fn graphemes(text: &str, mut found: impl FnMut(usize)) {
    use GraphemeClass::{
        CR, Control, Extend, L, LF, LV, LVT, Prepend, RegionalIndicator, SpacingMark, T, V, ZWJ,
    };
    let mut before = None;
    let mut flags = 0;
    let mut is_picture = false;
    let mut is_joined_picture = false;
    let (mut has_consonant, mut has_linker) = (false, false);
    for (at, c) in text.char_indices() {
        if at > 0 && c.is_ascii() && text.as_bytes()[at - 1].is_ascii() {
            let last = text.as_bytes()[at - 1];
            if !(last == b'\r' && c == '\n') {
                found(at);
            }
            let is_control = c.is_ascii_control();
            before = Some(match c {
                '\r' => CR,
                '\n' => LF,
                _ if is_control => Control,
                _ => GraphemeClass::Other,
            });
            (flags, is_picture, is_joined_picture) = (0, false, false);
            (has_consonant, has_linker) = (false, false);
            continue;
        }
        let class = grapheme_class(c);
        let kind = conjunct(c);
        if let Some(before) = before {
            let is_kept = match (before, class) {
                (CR, LF) => true,
                (CR | LF | Control, _) | (_, CR | LF | Control) => false,
                (L, L | V | LV | LVT) | (LV | V, V | T) | (LVT | T, T) => true,
                (_, Extend | ZWJ | SpacingMark) | (Prepend, _) => true,
                (ZWJ, _) if is_joined_picture && is_pictographic(c) => true,
                (RegionalIndicator, RegionalIndicator) => flags % 2 == 1,
                _ => has_consonant && has_linker && kind == Conjunct::Consonant,
            };
            if !is_kept {
                found(at);
            }
        }
        flags = if class == RegionalIndicator {
            flags + 1
        } else {
            0
        };
        is_joined_picture = is_picture && class == ZWJ;
        is_picture = is_pictographic(c) || is_picture && class == Extend;
        match kind {
            Conjunct::Consonant => (has_consonant, has_linker) = (true, false),
            Conjunct::Linker => has_linker = true,
            Conjunct::Extend => {}
            Conjunct::None => has_consonant = false,
        }
        before = Some(class);
    }
}

/// Calls `found` with every offset between two words, where spaces and marks
/// are words too.
pub fn words(text: &str, mut found: impl FnMut(usize)) {
    use WordClass::{
        ALetter, CR, DoubleQuote, Extend, ExtendNumLet, Format, HebrewLetter, Katakana, LF,
        MidLetter, MidNum, MidNumLet, Newline, Numeric, RegionalIndicator, SingleQuote, WSegSpace,
        ZWJ,
    };
    let class_of = |c: char| match word_class(c) {
        WordClass::Other if is_known(c) => ALetter,
        class => class,
    };
    let all: Vec<(usize, char, WordClass)> = text
        .char_indices()
        .map(|(at, c)| (at, c, class_of(c)))
        .collect();
    let is_loose = |class: WordClass| matches!(class, Extend | Format | ZWJ);
    let is_letter = |class: Option<WordClass>| matches!(class, Some(ALetter | HebrewLetter));
    let unspaced = std::cell::OnceCell::new();
    let ends_unspaced = |at: usize| {
        let ends = unspaced.get_or_init(|| word_ends(text));
        ends.binary_search(&at).is_ok()
    };
    let mut before: [Option<WordClass>; 2] = [None, None];
    let mut flags = 0;
    for (index, &(at, c, class)) in all.iter().enumerate() {
        let direct = index.checked_sub(1).map(|index| all[index].2);
        let next = all[index + 1..]
            .iter()
            .map(|item| item.2)
            .find(|class| !is_loose(*class));
        let [last, earlier] = before;
        let is_kept = match (direct, class) {
            (None, _) => true,
            (Some(CR), LF) => true,
            (Some(CR | LF | Newline), _) | (_, CR | LF | Newline) => false,
            (Some(ZWJ), _) if is_pictographic(c) => true,
            (Some(WSegSpace), WSegSpace) => true,
            _ if is_known(c) && is_known(all[index - 1].1) => !ends_unspaced(at),
            (_, Extend | Format | ZWJ) => true,
            _ => {
                let own = Some(class);
                let is_middle = matches!(class, MidLetter | MidNumLet | SingleQuote);
                let was_middle = matches!(last, Some(MidLetter | MidNumLet | SingleQuote));
                let is_point = matches!(class, MidNum | MidNumLet | SingleQuote);
                let was_point = matches!(last, Some(MidNum | MidNumLet | SingleQuote));
                let is_wordy = |class: Option<WordClass>| {
                    is_letter(class) || matches!(class, Some(Numeric | Katakana | ExtendNumLet))
                };
                is_letter(last) && is_letter(own)
                    || is_letter(last) && is_middle && is_letter(next)
                    || is_letter(earlier) && was_middle && is_letter(own)
                    || last == Some(HebrewLetter) && class == SingleQuote
                    || last == Some(HebrewLetter)
                        && class == DoubleQuote
                        && next == Some(HebrewLetter)
                    || earlier == Some(HebrewLetter)
                        && last == Some(DoubleQuote)
                        && class == HebrewLetter
                    || last == Some(Numeric) && class == Numeric
                    || is_letter(last) && class == Numeric
                    || last == Some(Numeric) && is_letter(own)
                    || earlier == Some(Numeric) && was_point && class == Numeric
                    || last == Some(Numeric) && is_point && next == Some(Numeric)
                    || last == Some(Katakana) && class == Katakana
                    || is_wordy(last) && class == ExtendNumLet
                    || last == Some(ExtendNumLet) && is_wordy(own) && class != ExtendNumLet
                    || last == Some(RegionalIndicator)
                        && class == RegionalIndicator
                        && flags % 2 == 1
            }
        };
        if !is_kept {
            found(at);
        }
        let is_start = matches!(direct, None | Some(CR | LF | Newline));
        if !is_loose(class) || is_start {
            before = [Some(class), last];
            flags = if class == RegionalIndicator {
                flags + 1
            } else {
                0
            };
        }
    }
}

/// Calls `found` with every offset between two sentences.
pub fn sentences(text: &str, mut found: impl FnMut(usize)) {
    use SentenceClass::{
        ATerm, CR, Close, Extend, Format, LF, Lower, Numeric, OLetter, SContinue, STerm, Sep, Sp,
        Upper,
    };
    let all: Vec<(usize, SentenceClass)> = text
        .char_indices()
        .map(|(at, c)| (at, sentence_class(c)))
        .collect();
    let is_end = |class: SentenceClass| matches!(class, Sep | CR | LF);
    let mut kept: Vec<SentenceClass> = Vec::new();
    for (index, &(at, class)) in all.iter().enumerate() {
        if index == 0 {
            kept.push(class);
            continue;
        }
        let direct = all[index - 1].1;
        if direct == CR && class == LF {
            kept.push(class);
            continue;
        }
        if is_end(direct) {
            found(at);
            kept.clear();
            kept.push(class);
            continue;
        }
        if matches!(class, Extend | Format) {
            continue;
        }
        let mut back = kept.len();
        while back > 0 && kept[back - 1] == Sp {
            back -= 1;
        }
        let has_space = back < kept.len();
        let after_close = back;
        while back > 0 && kept[back - 1] == Close {
            back -= 1;
        }
        let term = back.checked_sub(1).map(|at| kept[at]);
        let is_term = matches!(term, Some(STerm | ATerm));
        if is_term {
            let is_direct = back == kept.len();
            let earlier = back.checked_sub(2).map(|at| kept[at]);
            let is_followed_by_lower = || {
                all[index..].iter().map(|item| item.1).find(|class| {
                    matches!(
                        class,
                        OLetter | Upper | Lower | Sep | CR | LF | STerm | ATerm
                    )
                }) == Some(Lower)
            };
            let is_kept = term == Some(ATerm) && is_direct && class == Numeric
                || term == Some(ATerm)
                    && is_direct
                    && matches!(earlier, Some(Upper | Lower))
                    && class == Upper
                || term == Some(ATerm) && is_followed_by_lower()
                || matches!(class, SContinue | STerm | ATerm)
                || !has_space && after_close == kept.len() && matches!(class, Close | Sp)
                || class == Sp
                || is_end(class);
            if !is_kept {
                found(at);
                kept.clear();
            }
        }
        kept.push(class);
    }
}
