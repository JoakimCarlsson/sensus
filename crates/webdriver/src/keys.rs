//! The keys of WebDriver and where they are on a keyboard.

/// Keys without a character: the number WebDriver gives them, their name, their
/// code, where they are and their number for old programs.
const SPECIAL: &[(u32, &str, &str, u8, u32)] = &[
    (0xE000, "Unidentified", "", 0, 0),
    (0xE001, "Cancel", "", 0, 3),
    (0xE002, "Help", "Help", 0, 47),
    (0xE003, "Backspace", "Backspace", 0, 8),
    (0xE004, "Tab", "Tab", 0, 9),
    (0xE005, "Clear", "", 0, 12),
    (0xE006, "Enter", "Enter", 0, 13),
    (0xE007, "Enter", "NumpadEnter", 1, 13),
    (0xE008, "Shift", "ShiftLeft", 1, 16),
    (0xE009, "Control", "ControlLeft", 1, 17),
    (0xE00A, "Alt", "AltLeft", 1, 18),
    (0xE00B, "Pause", "Pause", 0, 19),
    (0xE00C, "Escape", "Escape", 0, 27),
    (0xE00D, " ", "Space", 0, 32),
    (0xE00E, "PageUp", "PageUp", 0, 33),
    (0xE00F, "PageDown", "PageDown", 0, 34),
    (0xE010, "End", "End", 0, 35),
    (0xE011, "Home", "Home", 0, 36),
    (0xE012, "ArrowLeft", "ArrowLeft", 0, 37),
    (0xE013, "ArrowUp", "ArrowUp", 0, 38),
    (0xE014, "ArrowRight", "ArrowRight", 0, 39),
    (0xE015, "ArrowDown", "ArrowDown", 0, 40),
    (0xE016, "Insert", "Insert", 0, 45),
    (0xE017, "Delete", "Delete", 0, 46),
    (0xE018, ";", "", 0, 186),
    (0xE019, "=", "NumpadEqual", 3, 187),
    (0xE01A, "0", "Numpad0", 3, 96),
    (0xE01B, "1", "Numpad1", 3, 97),
    (0xE01C, "2", "Numpad2", 3, 98),
    (0xE01D, "3", "Numpad3", 3, 99),
    (0xE01E, "4", "Numpad4", 3, 100),
    (0xE01F, "5", "Numpad5", 3, 101),
    (0xE020, "6", "Numpad6", 3, 102),
    (0xE021, "7", "Numpad7", 3, 103),
    (0xE022, "8", "Numpad8", 3, 104),
    (0xE023, "9", "Numpad9", 3, 105),
    (0xE024, "*", "NumpadMultiply", 3, 106),
    (0xE025, "+", "NumpadAdd", 3, 107),
    (0xE026, ",", "NumpadComma", 3, 108),
    (0xE027, "-", "NumpadSubtract", 3, 109),
    (0xE028, ".", "NumpadDecimal", 3, 110),
    (0xE029, "/", "NumpadDivide", 3, 111),
    (0xE031, "F1", "F1", 0, 112),
    (0xE032, "F2", "F2", 0, 113),
    (0xE033, "F3", "F3", 0, 114),
    (0xE034, "F4", "F4", 0, 115),
    (0xE035, "F5", "F5", 0, 116),
    (0xE036, "F6", "F6", 0, 117),
    (0xE037, "F7", "F7", 0, 118),
    (0xE038, "F8", "F8", 0, 119),
    (0xE039, "F9", "F9", 0, 120),
    (0xE03A, "F10", "F10", 0, 121),
    (0xE03B, "F11", "F11", 0, 122),
    (0xE03C, "F12", "F12", 0, 123),
    (0xE03D, "Meta", "MetaLeft", 1, 91),
    (0xE040, "ZenkakuHankaku", "", 0, 244),
    (0xE050, "Shift", "ShiftRight", 2, 16),
    (0xE051, "Control", "ControlRight", 2, 17),
    (0xE052, "Alt", "AltRight", 2, 18),
    (0xE053, "Meta", "MetaRight", 2, 92),
    (0xE054, "PageUp", "Numpad9", 3, 33),
    (0xE055, "PageDown", "Numpad3", 3, 34),
    (0xE056, "End", "Numpad1", 3, 35),
    (0xE057, "Home", "Numpad7", 3, 36),
    (0xE058, "ArrowLeft", "Numpad4", 3, 37),
    (0xE059, "ArrowUp", "Numpad8", 3, 38),
    (0xE05A, "ArrowRight", "Numpad6", 3, 39),
    (0xE05B, "ArrowDown", "Numpad2", 3, 40),
    (0xE05C, "Insert", "Numpad0", 3, 45),
    (0xE05D, "Delete", "NumpadDecimal", 3, 46),
];

/// Keys with characters on a keyboard of the United States: the character, that
/// with shift, the code and the number for old programs.
const SIGNS: &[(char, char, &str, u32)] = &[
    ('`', '~', "Backquote", 192),
    ('\\', '|', "Backslash", 220),
    ('[', '{', "BracketLeft", 219),
    (']', '}', "BracketRight", 221),
    (',', '<', "Comma", 188),
    ('0', ')', "Digit0", 48),
    ('1', '!', "Digit1", 49),
    ('2', '@', "Digit2", 50),
    ('3', '#', "Digit3", 51),
    ('4', '$', "Digit4", 52),
    ('5', '%', "Digit5", 53),
    ('6', '^', "Digit6", 54),
    ('7', '&', "Digit7", 55),
    ('8', '*', "Digit8", 56),
    ('9', '(', "Digit9", 57),
    ('=', '+', "Equal", 187),
    ('-', '_', "Minus", 189),
    ('.', '>', "Period", 190),
    ('\'', '"', "Quote", 222),
    (';', ':', "Semicolon", 186),
    ('/', '?', "Slash", 191),
    (' ', ' ', "Space", 32),
];

/// The bit of the Alt key among those that are held.
pub const ALT: u8 = 1;
/// The bit of the Control key.
pub const CONTROL: u8 = 2;
/// The bit of the Meta key.
pub const META: u8 = 4;
/// The bit of the Shift key.
pub const SHIFT: u8 = 8;

/// A key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    /// What it means.
    pub name: String,
    /// What it is called by its place.
    pub code: String,
    /// Which one of several it is.
    pub location: u8,
    /// Its number for old programs.
    pub number: u32,
}

impl Key {
    /// Returns the key for a value of WebDriver.
    pub fn of(value: &str) -> Key {
        let mut letters = value.chars();
        let first = match (letters.next(), letters.next()) {
            (Some(first), None) => first,
            _ => {
                return Key {
                    name: value.to_owned(),
                    code: String::new(),
                    location: 0,
                    number: 0,
                };
            }
        };
        let special = SPECIAL.iter();
        let mut special = special.filter(|(number, ..)| *number == u32::from(first));
        if let Some((_, name, code, location, number)) = special.next() {
            return Key {
                name: (*name).to_owned(),
                code: (*code).to_owned(),
                location: *location,
                number: *number,
            };
        }
        let (name, code, number) = match first {
            '\n' | '\r' => ("Enter".to_owned(), "Enter".to_owned(), 13),
            '\t' => ("Tab".to_owned(), "Tab".to_owned(), 9),
            letter if letter.is_ascii_alphabetic() => {
                let upper = letter.to_ascii_uppercase();
                (letter.to_string(), format!("Key{upper}"), u32::from(upper))
            }
            letter => {
                let mut signs = SIGNS.iter();
                let sign = signs.find(|(plain, other, ..)| *plain == letter || *other == letter);
                let (code, number) = sign.map_or(("", 0), |(_, _, code, number)| (code, *number));
                (letter.to_string(), code.to_owned(), number)
            }
        };
        Key {
            name,
            code,
            location: 0,
            number,
        }
    }

    /// Returns the bit it has while it is held.
    pub fn bit(&self) -> u8 {
        match self.name.as_str() {
            "Alt" => ALT,
            "Control" => CONTROL,
            "Meta" => META,
            "Shift" => SHIFT,
            _ => 0,
        }
    }

    /// Returns the text it writes while others are held.
    pub fn text(&self, held: u8) -> Option<String> {
        if held & (CONTROL | ALT | META) != 0 {
            return None;
        }
        if self.name == "Enter" {
            return Some("\r".to_owned());
        }
        let is_named = self.name.is_ascii() && self.name.len() > 1;
        (!is_named).then(|| self.name.clone())
    }

    /// Returns the key with what it means while Shift is held.
    pub fn shifted(mut self, held: u8) -> Key {
        if held & SHIFT == 0 {
            return self;
        }
        let mut letters = self.name.chars();
        if let (Some(letter), None) = (letters.next(), letters.next()) {
            if letter.is_alphabetic() {
                self.name = letter.to_uppercase().to_string();
            } else if self.location == 0
                && let Some((_, other, ..)) = SIGNS.iter().find(|(plain, ..)| *plain == letter)
            {
                self.name = other.to_string();
            }
        }
        self
    }
}

/// Reports whether a character is only written while Shift is held.
pub fn needs_shift(letter: char) -> bool {
    letter.is_ascii_uppercase()
        || SIGNS
            .iter()
            .any(|(plain, other, ..)| *other == letter && plain != other)
}

/// Splits a text into what people see as characters.
pub fn split(text: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut cut = |end: usize| {
        if end > start {
            parts.push(text[start..end].to_owned());
            start = end;
        }
    };
    unicode::segment::graphemes(text, &mut cut);
    cut(text.len());
    parts
}

#[cfg(test)]
mod tests {
    use super::{Key, SHIFT, split};

    #[test]
    fn keys_have_places() {
        assert_eq!(Key::of("a").code, "KeyA");
        assert_eq!(Key::of("a").shifted(SHIFT).name, "A");
        assert_eq!(Key::of("\u{E026}").name, ",");
        assert_eq!(Key::of("\u{E008}").bit(), SHIFT);
        assert_eq!(Key::of("$").code, "Digit4");
    }

    #[test]
    fn letters_stay_together() {
        assert_eq!(split("a\u{301}b"), ["a\u{301}", "b"]);
        assert_eq!(split("🏳️‍🌈x"), ["🏳️‍🌈", "x"]);
        assert_eq!(split("🇫🇷🇩🇪").len(), 2);
    }
}
