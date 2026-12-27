//! The objects of a file and how they are written.

use std::fmt::Write as _;

/// The objects of a file, numbered from 1.
#[derive(Default)]
pub(crate) struct File {
    /// What each object holds.
    objects: Vec<Vec<u8>>,
}

impl File {
    /// Takes a number for an object that is written later.
    pub(crate) fn reserve(&mut self) -> usize {
        self.objects.push(Vec::new());
        self.objects.len()
    }

    /// Writes what a reserved object holds.
    pub(crate) fn set(&mut self, id: usize, body: impl Into<Vec<u8>>) {
        self.objects[id - 1] = body.into();
    }

    /// Adds an object and returns its number.
    pub(crate) fn add(&mut self, body: impl Into<Vec<u8>>) -> usize {
        let id = self.reserve();
        self.set(id, body);
        id
    }

    /// Writes a stream that is stored as it is. `entries` are those of its
    /// dictionary besides its length.
    pub(crate) fn set_stream(&mut self, id: usize, entries: &str, data: &[u8]) {
        let mut body = format!("<< {entries} /Length {} >>\nstream\n", data.len()).into_bytes();
        body.extend_from_slice(data);
        body.extend_from_slice(b"\nendstream");
        self.set(id, body);
    }

    /// Writes a stream that is compressed.
    pub(crate) fn set_packed(&mut self, id: usize, entries: &str, data: &[u8]) {
        let entries = format!("{entries} /Filter /FlateDecode");
        self.set_stream(id, &entries, &compress::zlib(data));
    }

    /// Adds a compressed stream and returns its number.
    pub(crate) fn add_packed(&mut self, entries: &str, data: &[u8]) -> usize {
        let id = self.reserve();
        self.set_packed(id, entries, data);
        id
    }

    /// Returns the bytes of the file, with the catalog and the description of
    /// the document by their numbers.
    pub(crate) fn finish(self, root: usize, info: usize) -> Vec<u8> {
        let size = self.objects.iter().map(|own| own.len() + 32).sum::<usize>();
        let mut out = Vec::with_capacity(size + self.objects.len() * 20 + 256);
        out.extend_from_slice(b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n");
        let mut places = Vec::with_capacity(self.objects.len());
        for (number, body) in self.objects.iter().enumerate() {
            places.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n", number + 1).as_bytes());
            out.extend_from_slice(body);
            out.extend_from_slice(b"\nendobj\n");
        }
        let start = out.len();
        let count = self.objects.len() + 1;
        let mut tail = format!("xref\n0 {count}\n0000000000 65535 f \n");
        for place in places {
            let _ = writeln!(tail, "{place:010} 00000 n ");
        }
        let _ = write!(
            tail,
            "trailer\n<< /Size {count} /Root {root} 0 R /Info {info} 0 R >>\nstartxref\n{start}\n%%EOF\n"
        );
        out.extend_from_slice(tail.as_bytes());
        out
    }
}

/// Writes a number with no more digits than matter.
pub(crate) fn number(out: &mut String, value: f32) {
    let value = if value.is_finite() { value } else { 0.0 };
    let whole = value.round();
    if (value - whole).abs() < 5e-4 {
        let _ = write!(out, "{} ", whole as i64);
        return;
    }
    let _ = write!(out, "{value:.3}");
    while out.ends_with('0') {
        out.pop();
    }
    out.push(' ');
}

/// Writes numbers, each with a space after it.
pub(crate) fn numbers(out: &mut String, values: &[f32]) {
    for value in values {
        number(out, *value);
    }
}

/// Returns a text as a string of a document.
pub(crate) fn text(value: &str) -> String {
    let mut out = String::from("<FEFF");
    for unit in value.encode_utf16() {
        let _ = write!(out, "{unit:04X}");
    }
    out.push('>');
    out
}

/// Returns an address as a string of bytes.
pub(crate) fn address(value: &str) -> String {
    let mut out = String::from("(");
    for byte in value.bytes() {
        match byte {
            b'(' | b')' | b'\\' => {
                out.push('\\');
                out.push(char::from(byte));
            }
            0x21..=0x7e => out.push(char::from(byte)),
            other => {
                let _ = write!(out, "\\{other:03o}");
            }
        }
    }
    out.push(')');
    out
}
