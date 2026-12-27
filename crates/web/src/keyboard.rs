//! The keys of a keyboard as people in the United States use it, by name.

use crate::keys::Stroke;

/// The keys with names: what they stand for, where they are, their number and
/// the text they type.
const NAMED: [(&str, &str, u32, &str); 53] = [
    ("Enter", "Enter", 13, "\r"),
    ("Tab", "Tab", 9, ""),
    ("Backspace", "Backspace", 8, ""),
    ("Delete", "Delete", 46, ""),
    ("Insert", "Insert", 45, ""),
    ("Escape", "Escape", 27, ""),
    ("ArrowLeft", "ArrowLeft", 37, ""),
    ("ArrowUp", "ArrowUp", 38, ""),
    ("ArrowRight", "ArrowRight", 39, ""),
    ("ArrowDown", "ArrowDown", 40, ""),
    ("Home", "Home", 36, ""),
    ("End", "End", 35, ""),
    ("PageUp", "PageUp", 33, ""),
    ("PageDown", "PageDown", 34, ""),
    ("Shift", "ShiftLeft", 16, ""),
    ("Control", "ControlLeft", 17, ""),
    ("Alt", "AltLeft", 18, ""),
    ("Meta", "MetaLeft", 91, ""),
    ("CapsLock", "CapsLock", 20, ""),
    ("ContextMenu", "ContextMenu", 93, ""),
    ("Pause", "Pause", 19, ""),
    ("PrintScreen", "PrintScreen", 44, ""),
    ("ScrollLock", "ScrollLock", 145, ""),
    ("NumLock", "NumLock", 144, ""),
    ("F1", "F1", 112, ""),
    ("F2", "F2", 113, ""),
    ("F3", "F3", 114, ""),
    ("F4", "F4", 115, ""),
    ("F5", "F5", 116, ""),
    ("F6", "F6", 117, ""),
    ("F7", "F7", 118, ""),
    ("F8", "F8", 119, ""),
    ("F9", "F9", 120, ""),
    ("F10", "F10", 121, ""),
    ("F11", "F11", 122, ""),
    ("F12", "F12", 123, ""),
    (" ", "Space", 32, " "),
    ("-", "Minus", 189, "-"),
    ("=", "Equal", 187, "="),
    ("[", "BracketLeft", 219, "["),
    ("]", "BracketRight", 221, "]"),
    ("\\", "Backslash", 220, "\\"),
    (";", "Semicolon", 186, ";"),
    ("'", "Quote", 222, "'"),
    ("`", "Backquote", 192, "`"),
    (",", "Comma", 188, ","),
    (".", "Period", 190, "."),
    ("/", "Slash", 191, "/"),
    ("Clear", "NumLock", 12, ""),
    ("Help", "Help", 47, ""),
    ("AltGraph", "AltRight", 225, ""),
    ("Cancel", "Abort", 3, ""),
    ("Unidentified", "", 0, ""),
];

/// The letters that are typed with the shift key, and those without it.
const SHIFTED: (&str, &str) = ("~!@#$%^&*()_+{}|:\"<>?", "`1234567890-=[]\\;',./");

impl Stroke {
    /// Returns the key with a name, such as `Enter`, or that types a letter.
    /// Returns nothing if there is none.
    pub fn named(name: &str) -> Option<Stroke> {
        let name = match name {
            "Space" => " ",
            "Return" | "\n" | "\r" => "Enter",
            "Esc" => "Escape",
            "Left" | "Up" | "Right" | "Down" => return Stroke::named(&format!("Arrow{name}")),
            name => name,
        };
        if let Some(key) = NAMED.iter().find(|key| key.0 == name) {
            return Some(Stroke {
                key: key.0.to_owned(),
                code: key.1.to_owned(),
                number: key.2,
                location: u32::from(key.1.ends_with("Left") && key.2 < 100 && key.2 != 37),
                text: key.3.to_owned(),
                ..Stroke::default()
            });
        }
        let mut letters = name.chars();
        let letter = letters.next().filter(|_| letters.next().is_none())?;
        if let Some(at) = SHIFTED.0.chars().position(|known| known == letter) {
            let plain = Stroke::named(&SHIFTED.1[at..=at])?;
            return Some(Stroke {
                key: name.to_owned(),
                text: name.to_owned(),
                ..plain
            });
        }
        let code = match letter {
            'a'..='z' | 'A'..='Z' => format!("Key{}", letter.to_ascii_uppercase()),
            '0'..='9' => format!("Digit{letter}"),
            _ => return None,
        };
        Some(Stroke {
            key: name.to_owned(),
            code,
            number: letter.to_ascii_uppercase() as u32,
            text: name.to_owned(),
            ..Stroke::default()
        })
    }
}
