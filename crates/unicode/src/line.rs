//! Where lines can be broken, after annex 14 of the Unicode standard.

use crate::property::{Category, LineClass, category, is_east_asian, is_pictographic, line_class};
use crate::unspaced::{is_known, word_ends};
use LineClass::{
    AI, AK, AL, AP, AS, B2, BA, BB, BK, CB, CJ, CL, CM, CP, CR, EB, EM, EX, GL, H2, H3, HH, HL, HY,
    ID, IN, IS, JL, JT, JV, LF, NL, NS, NU, OP, PO, PR, QU, RI, SA, SG, SP, SY, VF, VI, WJ, XX, ZW,
    ZWJ,
};

/// How strict breaks are, as `line-break` tells.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Strictness {
    /// Few breaks are kept from happening.
    Loose,
    /// The usual ones.
    #[default]
    Normal,
    /// Most of them, such as those before small kana.
    Strict,
    /// None: lines break everywhere.
    Anywhere,
}

/// Where words can be broken, as `word-break` tells.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum WordBreak {
    /// At the usual places.
    #[default]
    Normal,
    /// Between any two letters.
    BreakAll,
    /// Not even between ideographs.
    KeepAll,
    /// Between ideographs, but not within words of Hangul.
    KeepHangul,
    /// Only where the page says so in scripts without spaces between words.
    Manual,
}

/// What the page asks for.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct LineRules {
    /// How strict breaks are.
    pub strictness: Strictness,
    /// Where words can be broken.
    pub word_break: WordBreak,
    /// Whether the text is Chinese or Japanese.
    pub is_cjk: bool,
    /// Whether to do as browsers do where annex 14 alone is of little use:
    /// lines end at fewer places between characters of ASCII, such as not after
    /// a slash, and at more between letters of scripts without spaces.
    pub is_practical: bool,
}

/// A character as the rules see it.
#[derive(Clone, Copy)]
struct Item {
    /// Its class, with those that need context settled.
    class: LineClass,
    /// The character.
    c: char,
    /// The offset after it and the marks that belong to it.
    end: u32,
    /// Whether the last character that belongs to it is a zero width joiner.
    is_joined: bool,
    /// Whether it is a letter of a script without spaces between words, such as
    /// Thai or Khmer.
    is_unspaced: bool,
    /// What marks on such a letter say about breaks beside it.
    bond: Bond,
}

/// Settles classes that depend on what the page asks for.
fn settle(c: char, rules: LineRules) -> LineClass {
    if c.is_ascii() {
        let class = line_class(c);
        let is_parted = rules.word_break == WordBreak::BreakAll && matches!(class, AL | HL | NU);
        return if is_parted { ID } else { class };
    }
    let class = match line_class(c) {
        CM if c == '\u{34f}' && rules.is_practical => GL,
        AI | SG | XX => AL,
        SA if category(c).is_mark() => CM,
        SA if rules.word_break == WordBreak::BreakAll => ID,
        CJ if rules.strictness == Strictness::Strict => NS,
        CJ => ID,
        class => class,
    };
    if rules.strictness == Strictness::Loose {
        let is_iteration = matches!(
            c,
            '\u{3005}' | '\u{303b}' | '\u{309d}' | '\u{309e}' | '\u{30fd}' | '\u{30fe}'
        );
        let is_hyphen = rules.is_cjk && matches!(c, '\u{2010}' | '\u{2013}');
        let is_wide = matches!(
            c,
            '\u{301c}'
                | '\u{30a0}'
                | '\u{30fb}'
                | '\u{ff1a}'
                | '\u{ff1b}'
                | '\u{ff65}'
                | '\u{203c}'
                | '\u{2047}'..='\u{2049}' | '\u{ff01}' | '\u{ff1f}'
        );
        let is_unit = matches!(class, PO | PR) && is_east_asian(c)
            || matches!(
                c,
                '\u{a4}'
                    | '\u{b0}'
                    | '\u{b1}'
                    | '\u{2030}'
                    | '\u{2032}'
                    | '\u{2033}'
                    | '\u{2035}'
                    | '\u{20ac}'
                    | '\u{2103}'
                    | '\u{2109}'
                    | '\u{2116}'
            );
        if is_iteration || class == IN || is_hyphen || rules.is_cjk && (is_wide || is_unit) {
            return ID;
        }
    }
    if rules.strictness == Strictness::Normal && rules.is_cjk {
        let is_dash = matches!(c, '\u{2010}' | '\u{2013}' | '\u{301c}' | '\u{30a0}');
        if is_dash {
            return ID;
        }
    }
    if rules.word_break == WordBreak::BreakAll && matches!(class, AL | HL | NU) {
        return ID;
    }
    class
}

/// Returns whether a class ends a line.
fn is_end(class: LineClass) -> bool {
    matches!(class, BK | CR | LF | NL)
}

/// What a mark says about breaks beside the letter of a script without spaces
/// between words that it is on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Bond {
    /// Nothing.
    Free,
    /// The letter has no vowel, so it belongs to the syllable before it.
    Before,
    /// The next letter is stacked under it.
    After,
}

/// Returns what a mark of Thai, Lao, Khmer, Burmese or a script like those says
/// about breaks beside its letter.
fn bond_of(mark: char) -> Bond {
    match mark {
        '\u{e4c}' | '\u{ecc}' | '\u{103a}' | '\u{17cd}' | '\u{1a7a}' => Bond::Before,
        '\u{17d2}' | '\u{1039}' | '\u{1a60}' => Bond::After,
        _ => Bond::Free,
    }
}

/// Reports whether a line can end between two letters of scripts without spaces
/// between words if their words are not known: vowels that are written before or
/// after their consonant stay with it.
fn can_part(one: Item, next: Item) -> bool {
    let leads = matches!(one.c, '\u{e40}'..='\u{e44}' | '\u{ec0}'..='\u{ec4}');
    let follows = matches!(
        next.c,
        '\u{e2f}'
            | '\u{e30}'
            | '\u{e32}'
            | '\u{e33}'
            | '\u{e45}'
            | '\u{e46}'
            | '\u{eaf}'
            | '\u{eb0}'
            | '\u{eb2}'
            | '\u{eb3}'
            | '\u{ebd}'
            | '\u{ec6}'
    );
    !leads && !follows && one.bond != Bond::After && next.bond != Bond::Before
}

/// Reports whether browsers end a line between two visible characters of ASCII,
/// of which `before` is before the first one: after hyphens and question marks,
/// and before opening brackets that do not follow letters.
fn breaks_in_ascii(before: Option<char>, one: char, next: char) -> bool {
    let is_closing = matches!(
        next,
        '!' | ')' | ',' | '.' | '/' | ':' | ';' | '?' | ']' | '}'
    );
    match one {
        '-' if next.is_ascii_digit() => before.is_some_and(|c| c.is_ascii_alphanumeric()),
        '-' => !is_closing && next != '$',
        '?' => !is_closing && !matches!(next, '"' | '\''),
        '$' | '\'' | '(' | '/' | '<' | '@' | '[' | '^' | '_' | '`' | '{' => false,
        _ => !one.is_ascii_alphanumeric() && matches!(next, '(' | '<' | '[' | '{'),
    }
}

/// Splits text into characters with the marks that belong to them.
fn items(text: &str, rules: LineRules) -> Vec<Item> {
    let mut items: Vec<Item> = Vec::with_capacity(text.len());
    let is_loose = rules.strictness == Strictness::Loose;
    for (start, c) in text.char_indices() {
        let mut class = settle(c, rules);
        let is_unspaced = class == SA && rules.is_practical;
        if class == SA {
            class = AL;
        } else if is_loose
            && matches!(c, '\u{2010}' | '\u{2013}')
            && items.last().is_some_and(|last| last.class == ID)
        {
            class = ID;
        }
        let end = (start + c.len_utf8()) as u32;
        if matches!(class, CM | ZWJ) {
            if let Some(last) = items.last_mut()
                && !is_end(last.class)
                && !matches!(last.class, SP | ZW)
            {
                last.end = end;
                last.is_joined = class == ZWJ;
                let bond = bond_of(c);
                if bond != Bond::Free {
                    last.bond = bond;
                }
                continue;
            }
        }
        let is_mark = matches!(class, CM | ZWJ);
        items.push(Item {
            class: if is_mark { AL } else { class },
            c,
            end,
            is_joined: class == ZWJ,
            is_unspaced,
            bond: Bond::Free,
        });
    }
    if rules.is_cjk {
        part_quotes(&mut items);
    }
    items
}

/// Makes quotation marks that open after an East Asian character open as
/// brackets do, as is usual for text in Chinese and Japanese, so that a line
/// can end before them.
fn part_quotes(items: &mut [Item]) {
    for at in 1..items.len() {
        let item = items[at];
        let opens = item.class == QU && category(item.c) == Category::InitialPunctuation;
        if opens && is_east_asian(items[at - 1].c) {
            items[at].class = OP;
        }
    }
}

/// Reports whether a character is a quotation mark that opens or closes.
fn is_quote(item: Item, side: Category) -> bool {
    item.class == QU && category(item.c) == side
}

/// Reports whether a class is one of a consonant of the Brahmic scripts.
fn is_aksara(item: Item) -> bool {
    matches!(item.class, AK | AS) || item.c == '\u{25cc}'
}

/// Reports whether a line can be broken between two characters.
fn can_break(items: &[Item], at: usize) -> bool {
    let (one, next) = (items[at - 1], items[at]);
    let before = |back: usize| at.checked_sub(back + 1).map(|at| items[at]);
    let after = |ahead: usize| items.get(at + ahead).copied();
    let (a, b) = (one.class, next.class);
    if is_end(b) || matches!(b, SP | ZW) {
        return false;
    }
    let mut start = at;
    while start > 0 && items[start - 1].class == SP {
        start -= 1;
    }
    let solid = start.checked_sub(1).map(|at| items[at]);
    let solid_class = solid.map(|item| item.class);
    if solid_class == Some(ZW) {
        return true;
    }
    if one.is_joined || a == WJ || b == WJ || a == GL {
        return false;
    }
    if b == GL && !matches!(a, SP | BA | HY | HH) {
        return false;
    }
    if matches!(b, CL | CP | EX | SY) || solid_class == Some(OP) {
        return false;
    }
    if let Some(quote) = solid
        && is_quote(quote, Category::InitialPunctuation)
    {
        let earlier = start.checked_sub(2).map(|at| items[at].class);
        if earlier.is_none_or(|class| is_end(class) || matches!(class, OP | QU | GL | SP | ZW)) {
            return false;
        }
    }
    if is_quote(next, Category::FinalPunctuation)
        && after(1).is_none_or(|item| {
            is_end(item.class)
                || matches!(item.class, SP | GL | WJ | CL | QU | CP | EX | IS | SY | ZW)
        })
    {
        return false;
    }
    if b == IS {
        return a == SP && after(1).is_some_and(|item| item.class == NU);
    }
    if b == NS && matches!(solid_class, Some(CL | CP)) || b == B2 && solid_class == Some(B2) {
        return false;
    }
    if a == SP {
        return true;
    }
    if b == QU {
        let is_open = is_quote(next, Category::InitialPunctuation);
        let is_followed = after(1).is_none_or(|item| !is_east_asian(item.c));
        if !is_open || !is_east_asian(one.c) || is_followed {
            return false;
        }
    }
    if a == QU {
        let is_close = is_quote(one, Category::FinalPunctuation);
        let is_led = before(1).is_none_or(|item| !is_east_asian(item.c));
        if !is_close || !is_east_asian(next.c) || is_led {
            return false;
        }
    }
    if a == CB || b == CB {
        return true;
    }
    if matches!(a, HY | HH) && matches!(b, AL | HL) {
        let is_first = before(1)
            .is_none_or(|item| is_end(item.class) || matches!(item.class, SP | ZW | CB | GL));
        if is_first {
            return false;
        }
    }
    if matches!(b, BA | HH | HY | NS) || a == BB {
        return false;
    }
    if matches!(a, HY | HH) && b != HL && before(1).is_some_and(|item| item.class == HL) {
        return false;
    }
    if a == SY && b == HL || b == IN {
        return false;
    }
    let is_letter = |class: LineClass| matches!(class, AL | HL);
    let is_ideograph = |class: LineClass| matches!(class, ID | EB | EM);
    if is_letter(a) && b == NU || a == NU && is_letter(b) {
        return false;
    }
    if a == PR && is_ideograph(b) || is_ideograph(a) && b == PO {
        return false;
    }
    if matches!(a, PR | PO) && is_letter(b) || is_letter(a) && matches!(b, PR | PO) {
        return false;
    }
    if is_number(items, at) {
        return false;
    }
    let is_syllable = |class: LineClass| matches!(class, JL | JV | JT | H2 | H3);
    let is_hangul = match a {
        JL => matches!(b, JL | JV | H2 | H3),
        JV | H2 => matches!(b, JV | JT),
        JT | H3 => b == JT,
        _ => false,
    };
    if is_hangul || is_syllable(a) && b == PO || a == PR && is_syllable(b) {
        return false;
    }
    if is_letter(a) && is_letter(b) {
        return false;
    }
    let is_conjunct = a == AP && is_aksara(next)
        || is_aksara(one) && matches!(b, VF | VI)
        || a == VI && before(1).is_some_and(is_aksara) && (b == AK || next.c == '\u{25cc}')
        || is_aksara(one) && is_aksara(next) && after(1).is_some_and(|item| item.class == VF);
    if is_conjunct || a == IS && is_letter(b) {
        return false;
    }
    let is_word = |class: LineClass| is_letter(class) || class == NU;
    if is_word(a) && b == OP && !is_east_asian(next.c)
        || a == CP && !is_east_asian(one.c) && is_word(b)
    {
        return false;
    }
    if a == RI && b == RI {
        let count = items[..at]
            .iter()
            .rev()
            .take_while(|item| item.class == RI)
            .count();
        return count % 2 == 0;
    }
    if b == EM && (a == EB || is_pictographic(one.c) && category(one.c) == Category::Unassigned) {
        return false;
    }
    true
}

/// Reports whether two characters are part of one number.
fn is_number(items: &[Item], at: usize) -> bool {
    let (a, b) = (items[at - 1].class, items[at].class);
    let ends_number = |mut at: usize| {
        while at > 0 && matches!(items[at - 1].class, SY | IS) {
            at -= 1;
        }
        at > 0 && items[at - 1].class == NU
    };
    let next = |ahead: usize| items.get(at + ahead).map(|item| item.class);
    match (a, b) {
        (CL | CP, PO | PR) => ends_number(at - 1),
        (_, PO | PR | NU) if ends_number(at) => true,
        (PO | PR, OP) => next(1) == Some(NU) || next(1) == Some(IS) && next(2) == Some(NU),
        (PO | PR | HY | IS, NU) => true,
        _ => false,
    }
}

/// Reports whether a line can end between two characters that are not both of
/// words.
fn can_end(text: &str, items: &[Item], at: usize, rules: LineRules) -> bool {
    let (one, next) = (items[at - 1], items[at]);
    let is_plain = rules.is_practical
        && one.c.is_ascii_graphic()
        && next.c.is_ascii_graphic()
        && one.c != '|'
        && one.class != ID
        && next.class != ID
        && text.as_bytes().get(one.end as usize - 1) == Some(&(one.c as u8));
    if !is_plain {
        return can_break(items, at);
    }
    let before = at.checked_sub(2).map(|at| items[at].c);
    breaks_in_ascii(before, one.c, next.c)
}

/// Calls `found` with the offset of every place where a line can be broken and
/// whether it must be. The end of the text is not one of them.
pub fn line_breaks(text: &str, rules: LineRules, mut found: impl FnMut(usize, bool)) {
    if rules.strictness == Strictness::Anywhere {
        let mut last = '\0';
        crate::segment::graphemes(text, |at| {
            let must = matches!(text[..at].chars().next_back(), Some('\n' | '\r'));
            last = if must { '\n' } else { last };
            found(at, must);
        });
        return;
    }
    let items = items(text, rules);
    let is_word = |class: LineClass| matches!(class, AL | HL | NU);
    let words = std::cell::OnceCell::new();
    let can_part = |one: Item, next: Item| {
        if !is_known(one.c) || !is_known(next.c) {
            return can_part(one, next);
        }
        let ends = words.get_or_init(|| word_ends(text));
        ends.binary_search(&(one.end as usize)).is_ok()
    };
    for at in 1..items.len() {
        let (one, next) = (items[at - 1], items[at]);
        let must = match one.class {
            BK | LF | NL => true,
            CR => next.class != LF,
            _ => false,
        };
        if must {
            found(one.end as usize, true);
            continue;
        }
        let is_bound = matches!(next.class, SP | ZW | WJ | GL) || is_end(next.class);
        if one.class == SP && rules.is_practical && !is_bound {
            found(one.end as usize, false);
            continue;
        }
        if one.is_unspaced && next.is_unspaced && !one.is_joined {
            if rules.word_break == WordBreak::Normal && can_part(one, next) {
                found(one.end as usize, false);
            }
            continue;
        }
        let is_solid = next.class == SP || is_word(one.class) && is_word(next.class);
        if is_solid || one.class == CR || !can_end(text, &items, at, rules) {
            continue;
        }
        let is_hangul = |item: Item| matches!(item.class, H2 | H3 | JL | JV | JT);
        let is_letter = |item: Item| {
            matches!(item.class, ID | AL | HL | NU | H2 | H3 | JL | JV | JT | CJ)
                || item.class == NS && item.c != '\u{3000}'
        };
        let is_kept = match rules.word_break {
            WordBreak::KeepAll => {
                let opens = next.class == OP;
                let closes =
                    matches!(one.class, CL | CP) && category(one.c) == Category::ClosePunctuation;
                (is_letter(one) || closes) && (is_letter(next) || opens) && !(closes && opens)
            }
            WordBreak::KeepHangul => is_hangul(one) && is_hangul(next),
            _ => false,
        };
        if is_kept {
            continue;
        }
        found(one.end as usize, false);
    }
}
