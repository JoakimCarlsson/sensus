//! Addresses as the URL standard defines them.

mod form;
mod host;
mod parse;
mod percent;
mod set;
mod suffix;

pub use form::{parse_form, serialize_form};
pub use host::Host;
pub use percent::{Set, decode as percent_decode, encode as percent_encode};
pub use set::Part;
pub use suffix::{public_suffix, registrable_domain};

use encoding::Encoding;
use std::fmt::{self, Write};
use std::path::PathBuf;

/// The path of an address.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Path {
    /// A text without structure, as in `mailto:a@b`.
    Opaque(String),
    /// Segments, each written after a slash.
    List(Vec<String>),
}

/// A parsed address.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Url {
    /// The scheme without its colon.
    scheme: String,
    /// The user name, percent-encoded.
    username: String,
    /// The password, percent-encoded.
    password: String,
    /// The host.
    host: Option<Host>,
    /// The port, unless it is the usual one of the scheme.
    port: Option<u16>,
    /// The path.
    path: Path,
    /// The query without its question mark.
    query: Option<String>,
    /// The fragment without its number sign.
    fragment: Option<String>,
}

/// Turns the decoded path of an address into a place in the file system. On
/// Windows the slash before the letter of a drive is left out.
fn to_file_path(path: &str) -> PathBuf {
    if cfg!(windows) {
        let bytes = path.as_bytes();
        let has_drive = bytes.len() > 2 && bytes[1].is_ascii_alphabetic() && bytes[2] == b':';
        return path[usize::from(has_drive)..].replace('/', "\\").into();
    }
    path.into()
}

/// Returns the usual port of a special scheme, with `None` inside for `file`.
fn special(scheme: &str) -> Option<Option<u16>> {
    match scheme {
        "http" | "ws" => Some(Some(80)),
        "https" | "wss" => Some(Some(443)),
        "ftp" => Some(Some(21)),
        "file" => Some(None),
        _ => None,
    }
}

impl Url {
    /// Parses an address, relative to `base` if there is one. Returns `None`
    /// when it is not valid.
    pub fn parse(input: &str, base: Option<&Url>) -> Option<Url> {
        Url::parse_encoded(input, base, Encoding::UTF_8)
    }

    /// Parses an address found in a page with the given encoding.
    pub fn parse_encoded(input: &str, base: Option<&Url>, encoding: Encoding) -> Option<Url> {
        parse::parse(input, base, encoding)
    }

    /// Returns the scheme without its colon.
    pub fn scheme(&self) -> &str {
        &self.scheme
    }

    /// Returns the percent-encoded user name.
    pub fn username(&self) -> &str {
        &self.username
    }

    /// Returns the percent-encoded password.
    pub fn password(&self) -> &str {
        &self.password
    }

    /// Returns the host.
    pub fn host(&self) -> Option<&Host> {
        self.host.as_ref()
    }

    /// Returns the host as text, empty when there is none.
    pub fn hostname(&self) -> String {
        self.host.as_ref().map(Host::to_string).unwrap_or_default()
    }

    /// Returns the port if it is not the usual one.
    pub fn port(&self) -> Option<u16> {
        self.port
    }

    /// Returns the port to connect to, if the scheme has one.
    pub fn effective_port(&self) -> Option<u16> {
        self.port.or_else(|| special(&self.scheme).flatten())
    }

    /// Returns the host with the port, if that is not the usual one.
    pub fn host_and_port(&self) -> String {
        match self.port {
            Some(port) => format!("{}:{port}", self.hostname()),
            None => self.hostname(),
        }
    }

    /// Returns the path.
    pub fn path(&self) -> String {
        let mut out = String::new();
        self.write_path(&mut out);
        out
    }

    /// Returns the place in the file system the path stands for.
    pub fn file_path(&self) -> PathBuf {
        let bytes = percent_decode(self.path().as_bytes());
        to_file_path(&String::from_utf8_lossy(&bytes))
    }

    /// Returns the query without its question mark.
    pub fn query(&self) -> Option<&str> {
        self.query.as_deref()
    }

    /// Returns the fragment without its number sign.
    pub fn fragment(&self) -> Option<&str> {
        self.fragment.as_deref()
    }

    /// Reports whether the scheme is one of the web's own.
    pub fn is_special(&self) -> bool {
        special(&self.scheme).is_some()
    }

    /// Reports whether the path has no structure.
    pub fn has_opaque_path(&self) -> bool {
        matches!(self.path, Path::Opaque(_))
    }

    /// Reports whether the address names a user or password.
    pub fn has_credentials(&self) -> bool {
        !self.username.is_empty() || !self.password.is_empty()
    }

    /// Returns the path and query, as an HTTP request names them.
    pub fn request_target(&self) -> String {
        let mut out = self.path();
        if let Some(query) = &self.query {
            out.push('?');
            out.push_str(query);
        }
        out
    }

    /// Returns the origin as text, `null` when it is opaque.
    pub fn origin(&self) -> String {
        match self.scheme.as_str() {
            "chrome-extension" if self.port.is_some() => "null".into(),
            "http" | "https" | "ws" | "wss" | "ftp" | "chrome-extension" => {
                format!("{}://{}", self.scheme, self.host_and_port())
            }
            "blob" => Url::parse(&self.path(), None)
                .filter(|inner| matches!(inner.scheme(), "http" | "https"))
                .map_or_else(|| "null".into(), |inner| inner.origin()),
            _ => "null".into(),
        }
    }

    /// Returns the address without its fragment.
    pub fn without_fragment(&self) -> Url {
        Url {
            fragment: None,
            ..self.clone()
        }
    }

    /// Removes the user name and password.
    pub fn clear_credentials(&mut self) {
        self.username.clear();
        self.password.clear();
    }

    /// Replaces the fragment as it is.
    pub fn set_raw_fragment(&mut self, fragment: Option<String>) {
        self.fragment = fragment;
    }

    /// Replaces the query as it is.
    pub fn set_raw_query(&mut self, query: Option<String>) {
        self.query = query;
    }

    /// Writes the path.
    fn write_path(&self, out: &mut impl Write) -> bool {
        match &self.path {
            Path::Opaque(path) => out.write_str(path).is_ok(),
            Path::List(segments) => segments
                .iter()
                .all(|segment| out.write_char('/').is_ok() && out.write_str(segment).is_ok()),
        }
    }
}

impl fmt::Display for Url {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:", self.scheme)?;
        if let Some(host) = &self.host {
            f.write_str("//")?;
            if self.has_credentials() {
                f.write_str(&self.username)?;
                if !self.password.is_empty() {
                    write!(f, ":{}", self.password)?;
                }
                f.write_char('@')?;
            }
            write!(f, "{host}")?;
            if let Some(port) = self.port {
                write!(f, ":{port}")?;
            }
        } else if let Path::List(segments) = &self.path
            && segments.len() > 1
            && segments[0].is_empty()
        {
            f.write_str("/.")?;
        }
        if !self.write_path(f) {
            return Err(fmt::Error);
        }
        if let Some(query) = &self.query {
            write!(f, "?{query}")?;
        }
        if let Some(fragment) = &self.fragment {
            write!(f, "#{fragment}")?;
        }
        Ok(())
    }
}
