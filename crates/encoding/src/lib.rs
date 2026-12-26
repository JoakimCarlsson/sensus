//! Text encodings as the web uses them.

mod decode;
mod encode;
mod sniff;
mod tables;

pub use decode::Decoder;
pub use encode::encode;
pub use sniff::{from_content_type, sniff};

/// The way an encoding is decoded.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Scheme {
    Utf8,
    Utf16Le,
    Utf16Be,
    /// One byte to a character, with the number of its table.
    Single(u8),
    /// GBK and gb18030; the flag says that four-byte sequences are written.
    Gb(bool),
    Big5,
    EucJp,
    Iso2022Jp,
    ShiftJis,
    EucKr,
    /// Everything is one error, because the encoding is unsafe.
    Replacement,
    UserDefined,
}

/// A text encoding.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Encoding {
    /// The name with its usual capitals.
    name: &'static str,
    /// The way it is decoded.
    scheme: Scheme,
}

impl Encoding {
    /// UTF-8.
    pub const UTF_8: Encoding = Encoding {
        name: "UTF-8",
        scheme: Scheme::Utf8,
    };
    /// UTF-16 with the low byte first.
    pub const UTF_16LE: Encoding = Encoding {
        name: "UTF-16LE",
        scheme: Scheme::Utf16Le,
    };
    /// UTF-16 with the high byte first.
    pub const UTF_16BE: Encoding = Encoding {
        name: "UTF-16BE",
        scheme: Scheme::Utf16Be,
    };

    /// Finds the encoding a label stands for.
    pub fn for_label(label: &str) -> Option<Encoding> {
        let label = label.trim_matches(['\t', '\n', '\x0c', '\r', ' ']);
        let name = tables::LABELS.lines().find_map(|line| {
            let (known, name) = line.split_once(' ')?;
            known.eq_ignore_ascii_case(label).then_some(name)
        })?;
        let scheme = match name {
            "UTF-8" => Scheme::Utf8,
            "UTF-16LE" => Scheme::Utf16Le,
            "UTF-16BE" => Scheme::Utf16Be,
            "GBK" => Scheme::Gb(false),
            "gb18030" => Scheme::Gb(true),
            "Big5" => Scheme::Big5,
            "EUC-JP" => Scheme::EucJp,
            "ISO-2022-JP" => Scheme::Iso2022Jp,
            "Shift_JIS" => Scheme::ShiftJis,
            "EUC-KR" => Scheme::EucKr,
            "replacement" => Scheme::Replacement,
            "x-user-defined" => Scheme::UserDefined,
            single => {
                let number = tables::SINGLE_NAMES
                    .lines()
                    .position(|name| name == single)?;
                Scheme::Single(number as u8)
            }
        };
        Some(Encoding { name, scheme })
    }

    /// Returns the name with its usual capitals.
    pub fn name(self) -> &'static str {
        self.name
    }

    /// Returns the encoding used to write form data and queries, which is
    /// UTF-8 for encodings that cannot be written.
    pub fn output(self) -> Encoding {
        match self.scheme {
            Scheme::Utf16Le | Scheme::Utf16Be | Scheme::Replacement => Encoding::UTF_8,
            _ => self,
        }
    }
}

/// Finds a byte order mark. Returns its encoding and length.
pub fn byte_order_mark(bytes: &[u8]) -> Option<(Encoding, usize)> {
    match bytes {
        [0xef, 0xbb, 0xbf, ..] => Some((Encoding::UTF_8, 3)),
        [0xff, 0xfe, ..] => Some((Encoding::UTF_16LE, 2)),
        [0xfe, 0xff, ..] => Some((Encoding::UTF_16BE, 2)),
        _ => None,
    }
}

/// Decodes complete bytes. A byte order mark wins over `encoding`, and errors
/// become U+FFFD.
pub fn decode(bytes: &[u8], encoding: Encoding) -> String {
    let (encoding, skip) = byte_order_mark(bytes).unwrap_or((encoding, 0));
    let mut out = String::with_capacity(bytes.len());
    Decoder::new(encoding).decode(&bytes[skip..], true, &mut out);
    out
}

#[cfg(test)]
mod tests;
