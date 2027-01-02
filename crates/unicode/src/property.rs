//! Properties looked up by code point.

/// Reads the 32-bit word at an index.
#[inline]
pub(crate) fn word(table: &[u8], at: usize) -> u32 {
    let bytes = &table[at * 4..at * 4 + 4];
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

/// Finds the last of `count` sorted keys that is not above `wanted`.
#[inline]
pub(crate) fn last_not_above(count: usize, wanted: u32, key: impl Fn(usize) -> u32) -> usize {
    let (mut low, mut high) = (0, count);
    while high - low > 1 {
        let middle = (low + high) / 2;
        if key(middle) <= wanted {
            low = middle;
        } else {
            high = middle;
        }
    }
    low
}

/// Looks up the value of a character in a table of ranges.
fn lookup(table: &[u8], c: char) -> u8 {
    let at = last_not_above(table.len() / 4, c.into(), |at| word(table, at) >> 8);
    word(table, at) as u8
}

/// Returns the values a table of ranges has for the characters of ASCII.
const fn ascii_of(table: &[u8]) -> [u8; 128] {
    let mut values = [0; 128];
    let (mut c, mut at) = (0, 0);
    while c < values.len() {
        while at * 4 + 7 < table.len()
            && u32::from_le_bytes([table[at * 4 + 5], table[at * 4 + 6], table[at * 4 + 7], 0])
                <= c as u32
        {
            at += 1;
        }
        values[c] = table[at * 4];
        c += 1;
    }
    values
}

/// Looks up the value of a character in the table of a file, for ASCII without
/// a search.
macro_rules! lookup {
    ($file:literal, $c:expr) => {{
        static ASCII: [u8; 128] = ascii_of(include_bytes!($file));
        let c: char = $c;
        match ASCII.get(c as usize) {
            Some(value) => *value,
            None => lookup(include_bytes!($file), c),
        }
    }};
}

/// Declares an enumeration whose variants are numbered as in the tables.
macro_rules! values {
    ($(#[$doc:meta])* $name:ident { $($variant:ident $text:literal),* $(,)? }) => {
        $(#[$doc])*
        #[allow(missing_docs)]
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
        #[repr(u8)]
        pub enum $name { $($variant),* }

        impl $name {
            /// All values in the order of the tables.
            pub const ALL: &'static [$name] = &[$($name::$variant),*];

            /// Returns the short name the Unicode standard uses.
            pub fn short_name(self) -> &'static str {
                match self { $($name::$variant => $text),* }
            }
        }
    };
}

values! {
    /// The general category of a character.
    Category {
        Unassigned "Cn", UppercaseLetter "Lu", LowercaseLetter "Ll", TitlecaseLetter "Lt",
        ModifierLetter "Lm", OtherLetter "Lo", NonspacingMark "Mn", SpacingMark "Mc",
        EnclosingMark "Me", DecimalNumber "Nd", LetterNumber "Nl", OtherNumber "No",
        ConnectorPunctuation "Pc", DashPunctuation "Pd", OpenPunctuation "Ps",
        ClosePunctuation "Pe", InitialPunctuation "Pi", FinalPunctuation "Pf",
        OtherPunctuation "Po", MathSymbol "Sm", CurrencySymbol "Sc", ModifierSymbol "Sk",
        OtherSymbol "So", SpaceSeparator "Zs", LineSeparator "Zl", ParagraphSeparator "Zp",
        Control "Cc", Format "Cf", Surrogate "Cs", PrivateUse "Co",
    }
}

values! {
    /// The bidirectional class of a character.
    BidiClass {
        L "L", R "R", AL "AL", EN "EN", ES "ES", ET "ET", AN "AN", CS "CS", NSM "NSM",
        BN "BN", B "B", S "S", WS "WS", ON "ON", LRE "LRE", LRO "LRO", RLE "RLE", RLO "RLO",
        PDF "PDF", LRI "LRI", RLI "RLI", FSI "FSI", PDI "PDI",
    }
}

values! {
    /// How a character joins its neighbours in cursive scripts.
    JoiningType {
        NonJoining "U", JoinCausing "C", Dual "D", Left "L", Right "R", Transparent "T",
    }
}

values! {
    /// How lines can be broken at a character.
    LineClass {
        XX "XX", AI "AI", AK "AK", AL "AL", AP "AP", AS "AS", B2 "B2", BA "BA", BB "BB",
        BK "BK", CB "CB", CJ "CJ", CL "CL", CM "CM", CP "CP", CR "CR", EB "EB", EM "EM",
        EX "EX", GL "GL", H2 "H2", H3 "H3", HH "HH", HL "HL", HY "HY", ID "ID", IN "IN",
        IS "IS", JL "JL", JT "JT", JV "JV", LF "LF", NL "NL", NS "NS", NU "NU", OP "OP",
        PO "PO", PR "PR", QU "QU", RI "RI", SA "SA", SG "SG", SP "SP", SY "SY", VF "VF",
        VI "VI", WJ "WJ", ZW "ZW", ZWJ "ZWJ",
    }
}

values! {
    /// How a character stands in vertical text.
    Orientation {
        Rotated "R", Upright "U", TransformedUpright "Tu", TransformedRotated "Tr",
    }
}

values! {
    /// How a character takes part in what readers see as one.
    GraphemeClass {
        Other "XX", CR "CR", LF "LF", Control "CN", Extend "EX", ZWJ "ZWJ", RegionalIndicator "RI",
        Prepend "PP", SpacingMark "SM", L "L", V "V", T "T", LV "LV", LVT "LVT",
    }
}

values! {
    /// How a character takes part in words.
    WordClass {
        Other "XX", CR "CR", LF "LF", Newline "NL", Extend "Extend", ZWJ "ZWJ", Format "FO",
        Katakana "KA", HebrewLetter "HL", ALetter "LE", SingleQuote "SQ", DoubleQuote "DQ",
        MidNumLet "MB", MidLetter "ML", MidNum "MN", Numeric "NU", ExtendNumLet "EX",
        WSegSpace "WSegSpace", RegionalIndicator "RI",
    }
}

values! {
    /// How a character takes part in sentences.
    SentenceClass {
        Other "XX", CR "CR", LF "LF", Extend "EX", Sep "SE", Format "FO", Sp "SP", Lower "LO",
        Upper "UP", OLetter "LE", Numeric "NU", ATerm "AT", SContinue "SC", STerm "ST", Close "CL",
    }
}

values! {
    /// How a character takes part in conjuncts of Indic scripts.
    Conjunct {
        None "None", Linker "Linker", Consonant "Consonant", Extend "Extend",
    }
}

/// The script a character belongs to.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Script(u8);

impl Script {
    /// Of unassigned characters.
    pub const UNKNOWN: Script = Script(0);
    /// Of characters used with several scripts.
    pub const COMMON: Script = Script(1);
    /// Of marks, which take the script of what they are on.
    pub const INHERITED: Script = Script(2);

    /// Returns the four letters of the script, such as `Latn`.
    pub fn code(self) -> &'static str {
        let at = usize::from(self.0) * 5;
        &include_str!("data/scripts.txt")[at..at + 4]
    }

    /// Reports whether text around it tells the script.
    pub fn is_open(self) -> bool {
        self.0 < 3
    }
}

impl Category {
    /// Reports whether this is one of the categories of marks.
    pub fn is_mark(self) -> bool {
        matches!(
            self,
            Category::NonspacingMark | Category::SpacingMark | Category::EnclosingMark
        )
    }
}

/// Returns the general category of a character.
pub fn category(c: char) -> Category {
    Category::ALL[usize::from(lookup!("data/category.bin", c))]
}

/// Returns the bidirectional class of a character.
pub fn bidi_class(c: char) -> BidiClass {
    BidiClass::ALL[usize::from(lookup!("data/bidi.bin", c))]
}

/// Returns the joining type of a character.
pub fn joining_type(c: char) -> JoiningType {
    JoiningType::ALL[usize::from(lookup!("data/joining.bin", c))]
}

/// Returns how lines can be broken at a character.
pub fn line_class(c: char) -> LineClass {
    LineClass::ALL[usize::from(lookup!("data/line.bin", c))]
}

/// Returns how a character stands in vertical text.
pub fn orientation(c: char) -> Orientation {
    Orientation::ALL[usize::from(lookup!("data/vertical.bin", c))]
}

/// Returns how a character takes part in what readers see as one.
pub fn grapheme_class(c: char) -> GraphemeClass {
    GraphemeClass::ALL[usize::from(lookup!("data/grapheme.bin", c))]
}

impl JoiningType {
    /// Reports whether a letter joins the one that follows it.
    pub fn joins_next(self) -> bool {
        matches!(
            self,
            JoiningType::Dual | JoiningType::Left | JoiningType::JoinCausing
        )
    }

    /// Reports whether a letter joins the one before it.
    pub fn joins_last(self) -> bool {
        matches!(
            self,
            JoiningType::Dual | JoiningType::Right | JoiningType::JoinCausing
        )
    }
}

/// Returns how a character takes part in words.
pub fn word_class(c: char) -> WordClass {
    WordClass::ALL[usize::from(lookup!("data/word.bin", c))]
}

/// Returns how a character takes part in sentences.
pub fn sentence_class(c: char) -> SentenceClass {
    SentenceClass::ALL[usize::from(lookup!("data/sentence.bin", c))]
}

/// Returns how a character takes part in conjuncts.
pub fn conjunct(c: char) -> Conjunct {
    Conjunct::ALL[usize::from(lookup!("data/conjunct.bin", c))]
}

/// Returns the script of a character.
pub fn script(c: char) -> Script {
    if c.is_ascii() {
        let is_letter = c.is_ascii_alphabetic();
        return if is_letter {
            Script(lookup!("data/script.bin", 'a'))
        } else {
            Script::COMMON
        };
    }
    Script(lookup!("data/script.bin", c))
}

/// Reports whether a character is as wide as an ideograph, or half as wide
/// but used with them.
pub fn is_east_asian(c: char) -> bool {
    c >= '\u{1100}' && lookup!("data/wide.bin", c) != 0
}

/// Reports whether a character is a picture or is kept for one.
pub fn is_pictographic(c: char) -> bool {
    c >= '\u{a9}' && lookup!("data/pictures.bin", c) & 1 != 0
}

/// Reports whether a character is shown as a coloured picture by default.
pub fn is_emoji_presentation(c: char) -> bool {
    c >= '\u{231a}' && lookup!("data/pictures.bin", c) & 2 != 0
}

/// Finds a character in a table of pairs.
fn partner(table: &[u8], c: char) -> Option<u32> {
    let wanted = u32::from(c);
    let at = last_not_above(table.len() / 8, wanted, |at| word(table, at * 2));
    (word(table, at * 2) == wanted).then(|| word(table, at * 2 + 1))
}

/// Returns the mirror image of a character, if there is one.
pub fn mirrored(c: char) -> Option<char> {
    partner(include_bytes!("data/mirror.bin"), c).and_then(char::from_u32)
}

/// Returns the partner of a bracket and whether the bracket closes.
pub fn bracket(c: char) -> Option<(char, bool)> {
    let found = partner(include_bytes!("data/brackets.bin"), c)?;
    Some((char::from_u32(found & 0x7fff_ffff)?, found >> 31 != 0))
}

/// Returns the canonical combining class of a character, 0 for most.
pub fn combining_class(c: char) -> u8 {
    if c < '\u{300}' {
        return 0;
    }
    lookup!("data/combining.bin", c)
}
