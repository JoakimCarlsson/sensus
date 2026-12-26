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
    Category::ALL[usize::from(lookup(include_bytes!("data/category.bin"), c))]
}

/// Returns the bidirectional class of a character.
pub fn bidi_class(c: char) -> BidiClass {
    BidiClass::ALL[usize::from(lookup(include_bytes!("data/bidi.bin"), c))]
}

/// Returns the joining type of a character.
pub fn joining_type(c: char) -> JoiningType {
    JoiningType::ALL[usize::from(lookup(include_bytes!("data/joining.bin"), c))]
}

/// Returns the canonical combining class of a character, 0 for most.
pub fn combining_class(c: char) -> u8 {
    if c < '\u{300}' {
        return 0;
    }
    lookup(include_bytes!("data/combining.bin"), c)
}
