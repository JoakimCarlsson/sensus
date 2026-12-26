//! The state machine of the URL standard.

use crate::percent::{self, Set};
use crate::{Host, Path, Url, special};
use encoding::Encoding;

/// The states of the parser.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum State {
    SchemeStart,
    Scheme,
    NoScheme,
    SpecialRelativeOrAuthority,
    PathOrAuthority,
    Relative,
    RelativeSlash,
    SpecialAuthoritySlashes,
    SpecialAuthorityIgnoreSlashes,
    Authority,
    Host,
    Hostname,
    Port,
    File,
    FileSlash,
    FileHost,
    PathStart,
    Path,
    OpaquePath,
    Query,
    Fragment,
}

/// Why parsing stopped early.
pub(crate) enum Stop {
    /// The address is not valid.
    Failure,
    /// A setter has nothing more to do.
    Done,
}

/// Reports whether a segment is a drive letter with a colon or bar.
fn is_drive(text: &str) -> bool {
    matches!(text.as_bytes(), [letter, b':' | b'|'] if letter.is_ascii_alphabetic())
}

/// Reports whether a segment is a drive letter with a colon.
fn is_normal_drive(text: &str) -> bool {
    is_drive(text) && text.ends_with(':')
}

/// Reports whether text starts with a drive letter that ends there.
fn starts_with_drive(text: &[char]) -> bool {
    matches!(text, [letter, ':' | '|', rest @ ..]
        if letter.is_ascii_alphabetic()
            && matches!(rest.first(), None | Some('/' | '\\' | '?' | '#')))
}

/// Reports whether a segment stands for the current folder.
fn is_single_dot(text: &str) -> bool {
    text == "." || text.eq_ignore_ascii_case("%2e")
}

/// Reports whether a segment stands for the folder above.
fn is_double_dot(text: &str) -> bool {
    text == ".."
        || text.eq_ignore_ascii_case(".%2e")
        || text.eq_ignore_ascii_case("%2e.")
        || text.eq_ignore_ascii_case("%2e%2e")
}

/// Parses an address.
pub(crate) fn parse(input: &str, base: Option<&Url>, encoding: Encoding) -> Option<Url> {
    let trimmed = input.trim_matches(|c: char| c <= ' ');
    let mut url = Url {
        scheme: String::new(),
        username: String::new(),
        password: String::new(),
        host: None,
        port: None,
        path: Path::List(Vec::new()),
        query: None,
        fragment: None,
    };
    match run(&mut url, trimmed, base, encoding, None) {
        Ok(()) | Err(Stop::Done) => Some(url),
        Err(Stop::Failure) => None,
    }
}

impl Url {
    /// Removes the last path segment, except the drive of a file.
    fn shorten(&mut self) {
        let file = self.scheme == "file";
        if let Path::List(segments) = &mut self.path {
            if file && segments.len() == 1 && is_normal_drive(&segments[0]) {
                return;
            }
            segments.pop();
        }
    }

    /// Appends a path segment.
    fn push(&mut self, segment: String) {
        if let Path::List(segments) = &mut self.path {
            segments.push(segment);
        }
    }

    /// Reports whether the path has no segments.
    fn is_path_empty(&self) -> bool {
        matches!(&self.path, Path::List(segments) if segments.is_empty())
    }

    /// Copies everything up to the path, and the path.
    fn copy_until_path(&mut self, base: &Url) {
        self.username.clone_from(&base.username);
        self.password.clone_from(&base.password);
        self.host.clone_from(&base.host);
        self.port = base.port;
        self.path = base.path.clone();
    }
}

/// Runs the parser on `url`. With `over` it changes a part of an existing
/// address, starting in that state.
///
/// # Errors
///
/// Stops with [`Stop::Failure`] when the input is not valid, and with
/// [`Stop::Done`] when a setter is finished before the input is.
pub(crate) fn run(
    url: &mut Url,
    input: &str,
    base: Option<&Url>,
    encoding: Encoding,
    over: Option<State>,
) -> Result<(), Stop> {
    let input: Vec<char> = input
        .chars()
        .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
        .collect();
    let mut state = over.unwrap_or(State::SchemeStart);
    let mut buffer = String::new();
    let mut at_seen = false;
    let mut password_seen = false;
    let mut in_brackets = false;
    let mut at = 0;
    loop {
        let c = input.get(at).copied();
        let rest = input.get(at + 1..).unwrap_or_default();
        let web = url.is_special();
        let ends_part = matches!(c, None | Some('/' | '?' | '#')) || (web && c == Some('\\'));
        match state {
            State::SchemeStart => match c {
                Some(c) if c.is_ascii_alphabetic() => {
                    buffer.push(c.to_ascii_lowercase());
                    state = State::Scheme;
                }
                _ if over.is_none() => {
                    state = State::NoScheme;
                    continue;
                }
                _ => return Err(Stop::Failure),
            },
            State::Scheme => match c {
                Some(c) if c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.') => {
                    buffer.push(c.to_ascii_lowercase());
                }
                Some(':') => {
                    if over.is_some() {
                        let file_host =
                            url.scheme == "file" && url.host.as_ref().is_none_or(Host::is_empty);
                        if web != special(&buffer).is_some()
                            || (buffer == "file" && (url.has_credentials() || url.port.is_some()))
                            || file_host
                        {
                            return Err(Stop::Done);
                        }
                        url.scheme = std::mem::take(&mut buffer);
                        if special(&url.scheme).flatten() == url.port {
                            url.port = None;
                        }
                        return Err(Stop::Done);
                    }
                    url.scheme = std::mem::take(&mut buffer);
                    if url.scheme == "file" {
                        state = State::File;
                    } else if url.is_special() {
                        state = match base {
                            Some(base) if base.scheme == url.scheme => {
                                State::SpecialRelativeOrAuthority
                            }
                            _ => State::SpecialAuthoritySlashes,
                        };
                    } else if rest.first() == Some(&'/') {
                        state = State::PathOrAuthority;
                        at += 1;
                    } else {
                        url.path = Path::Opaque(String::new());
                        state = State::OpaquePath;
                    }
                }
                _ if over.is_none() => {
                    buffer.clear();
                    state = State::NoScheme;
                    at = 0;
                    continue;
                }
                _ => return Err(Stop::Failure),
            },
            State::NoScheme => {
                let base = base.ok_or(Stop::Failure)?;
                if base.has_opaque_path() {
                    if c != Some('#') {
                        return Err(Stop::Failure);
                    }
                    url.scheme.clone_from(&base.scheme);
                    url.path = base.path.clone();
                    url.query.clone_from(&base.query);
                    url.fragment = Some(String::new());
                    state = State::Fragment;
                } else {
                    state = if base.scheme == "file" {
                        State::File
                    } else {
                        State::Relative
                    };
                    continue;
                }
            }
            State::SpecialRelativeOrAuthority => {
                if c == Some('/') && rest.first() == Some(&'/') {
                    state = State::SpecialAuthorityIgnoreSlashes;
                    at += 1;
                } else {
                    state = State::Relative;
                    continue;
                }
            }
            State::PathOrAuthority => {
                if c == Some('/') {
                    state = State::Authority;
                } else {
                    state = State::Path;
                    continue;
                }
            }
            State::Relative => {
                let base = base.ok_or(Stop::Failure)?;
                url.scheme.clone_from(&base.scheme);
                if c == Some('/') || (url.is_special() && c == Some('\\')) {
                    state = State::RelativeSlash;
                } else {
                    url.copy_until_path(base);
                    url.query.clone_from(&base.query);
                    match c {
                        Some('?') => {
                            url.query = Some(String::new());
                            state = State::Query;
                        }
                        Some('#') => {
                            url.fragment = Some(String::new());
                            state = State::Fragment;
                        }
                        Some(_) => {
                            url.query = None;
                            url.shorten();
                            state = State::Path;
                            continue;
                        }
                        None => {}
                    }
                }
            }
            State::RelativeSlash => {
                if web && matches!(c, Some('/' | '\\')) {
                    state = State::SpecialAuthorityIgnoreSlashes;
                } else if c == Some('/') {
                    state = State::Authority;
                } else {
                    let base = base.ok_or(Stop::Failure)?;
                    url.copy_until_path(base);
                    url.path = Path::List(Vec::new());
                    state = State::Path;
                    continue;
                }
            }
            State::SpecialAuthoritySlashes => {
                state = State::SpecialAuthorityIgnoreSlashes;
                if c == Some('/') && rest.first() == Some(&'/') {
                    at += 1;
                } else {
                    continue;
                }
            }
            State::SpecialAuthorityIgnoreSlashes => {
                if !matches!(c, Some('/' | '\\')) {
                    state = State::Authority;
                    continue;
                }
            }
            State::Authority => {
                if c == Some('@') {
                    if at_seen {
                        buffer.insert_str(0, "%40");
                    }
                    at_seen = true;
                    for c in std::mem::take(&mut buffer).chars() {
                        if c == ':' && !password_seen {
                            password_seen = true;
                            continue;
                        }
                        let target = if password_seen {
                            &mut url.password
                        } else {
                            &mut url.username
                        };
                        percent::encode(target, c.encode_utf8(&mut [0; 4]), Set::Userinfo);
                    }
                } else if ends_part {
                    if at_seen && buffer.is_empty() {
                        return Err(Stop::Failure);
                    }
                    at -= buffer.chars().count();
                    buffer.clear();
                    state = State::Host;
                    continue;
                } else {
                    buffer.extend(c);
                }
            }
            State::Host | State::Hostname => {
                if over.is_some() && url.scheme == "file" {
                    state = State::FileHost;
                    continue;
                }
                if c == Some(':') && !in_brackets {
                    if buffer.is_empty() || over == Some(State::Hostname) {
                        return Err(Stop::Failure);
                    }
                    url.host = Some(Host::parse(&buffer, web).ok_or(Stop::Failure)?);
                    buffer.clear();
                    state = State::Port;
                } else if ends_part {
                    if web && buffer.is_empty() {
                        return Err(Stop::Failure);
                    }
                    if over.is_some()
                        && buffer.is_empty()
                        && (url.has_credentials() || url.port.is_some())
                    {
                        return Err(Stop::Failure);
                    }
                    url.host = Some(Host::parse(&buffer, web).ok_or(Stop::Failure)?);
                    buffer.clear();
                    state = State::PathStart;
                    if over.is_some() {
                        return Err(Stop::Done);
                    }
                    continue;
                } else {
                    match c {
                        Some('[') => in_brackets = true,
                        Some(']') => in_brackets = false,
                        _ => {}
                    }
                    buffer.extend(c);
                }
            }
            State::Port => match c {
                Some(c) if c.is_ascii_digit() => buffer.push(c),
                _ if ends_part || over.is_some() => {
                    if !buffer.is_empty() {
                        let port: u32 = buffer
                            .trim_start_matches('0')
                            .parse()
                            .or_else(|error| {
                                if buffer.contains(|c| c != '0') {
                                    Err(error)
                                } else {
                                    Ok(0)
                                }
                            })
                            .map_err(|_| Stop::Failure)?;
                        let port = u16::try_from(port).map_err(|_| Stop::Failure)?;
                        let usual = special(&url.scheme).flatten() == Some(port);
                        url.port = (!usual).then_some(port);
                        buffer.clear();
                        if over.is_some() {
                            return Err(Stop::Done);
                        }
                    }
                    if over.is_some() {
                        return Err(Stop::Failure);
                    }
                    state = State::PathStart;
                    continue;
                }
                _ => return Err(Stop::Failure),
            },
            State::File => {
                url.scheme = "file".into();
                url.host = Some(Host::Domain(String::new()));
                let base = base.filter(|base| base.scheme == "file");
                if matches!(c, Some('/' | '\\')) {
                    state = State::FileSlash;
                } else if let Some(base) = base {
                    url.host.clone_from(&base.host);
                    url.path = base.path.clone();
                    url.query.clone_from(&base.query);
                    match c {
                        Some('?') => {
                            url.query = Some(String::new());
                            state = State::Query;
                        }
                        Some('#') => {
                            url.fragment = Some(String::new());
                            state = State::Fragment;
                        }
                        Some(_) => {
                            url.query = None;
                            if starts_with_drive(&input[at..]) {
                                url.path = Path::List(Vec::new());
                            } else {
                                url.shorten();
                            }
                            state = State::Path;
                            continue;
                        }
                        None => {}
                    }
                } else {
                    state = State::Path;
                    continue;
                }
            }
            State::FileSlash => {
                if matches!(c, Some('/' | '\\')) {
                    state = State::FileHost;
                } else {
                    if let Some(base) = base.filter(|base| base.scheme == "file") {
                        url.host.clone_from(&base.host);
                        if !starts_with_drive(&input[at.min(input.len())..])
                            && let Path::List(segments) = &base.path
                            && let Some(first) = segments.first()
                            && is_normal_drive(first)
                        {
                            url.push(first.clone());
                        }
                    }
                    state = State::Path;
                    continue;
                }
            }
            State::FileHost => {
                if matches!(c, None | Some('/' | '\\' | '?' | '#')) {
                    if over.is_none() && is_drive(&buffer) {
                        state = State::Path;
                    } else if buffer.is_empty() {
                        url.host = Some(Host::Domain(String::new()));
                        if over.is_some() {
                            return Err(Stop::Done);
                        }
                        state = State::PathStart;
                    } else {
                        let mut host = Host::parse(&buffer, true).ok_or(Stop::Failure)?;
                        if host.domain() == Some("localhost") {
                            host = Host::Domain(String::new());
                        }
                        url.host = Some(host);
                        if over.is_some() {
                            return Err(Stop::Done);
                        }
                        buffer.clear();
                        state = State::PathStart;
                    }
                    continue;
                }
                buffer.extend(c);
            }
            State::PathStart => {
                if web {
                    state = State::Path;
                    if !matches!(c, Some('/' | '\\')) {
                        continue;
                    }
                } else if over.is_none() && c == Some('?') {
                    url.query = Some(String::new());
                    state = State::Query;
                } else if over.is_none() && c == Some('#') {
                    url.fragment = Some(String::new());
                    state = State::Fragment;
                } else if c.is_some() {
                    state = State::Path;
                    if c != Some('/') {
                        continue;
                    }
                } else if over.is_some() && url.host.is_none() {
                    url.push(String::new());
                }
            }
            State::Path => {
                let slash = c == Some('/') || (web && c == Some('\\'));
                if c.is_none() || slash || (over.is_none() && matches!(c, Some('?' | '#'))) {
                    if is_double_dot(&buffer) {
                        url.shorten();
                        if !slash {
                            url.push(String::new());
                        }
                    } else if is_single_dot(&buffer) {
                        if !slash {
                            url.push(String::new());
                        }
                    } else {
                        if url.scheme == "file" && url.is_path_empty() && is_drive(&buffer) {
                            buffer.replace_range(1..2, ":");
                        }
                        url.push(std::mem::take(&mut buffer));
                    }
                    buffer.clear();
                    match c {
                        Some('?') => {
                            url.query = Some(String::new());
                            state = State::Query;
                        }
                        Some('#') => {
                            url.fragment = Some(String::new());
                            state = State::Fragment;
                        }
                        _ => {}
                    }
                } else if let Some(c) = c {
                    percent::encode(&mut buffer, c.encode_utf8(&mut [0; 4]), Set::Path);
                }
            }
            State::OpaquePath => {
                let Path::Opaque(path) = &mut url.path else {
                    return Err(Stop::Failure);
                };
                match c {
                    Some('?') => {
                        url.query = Some(String::new());
                        state = State::Query;
                    }
                    Some('#') => {
                        url.fragment = Some(String::new());
                        state = State::Fragment;
                    }
                    Some(' ') if matches!(rest.first(), Some('?' | '#')) => {
                        path.push_str("%20");
                    }
                    Some(c) => percent::encode(path, c.encode_utf8(&mut [0; 4]), Set::Control),
                    None => {}
                }
            }
            State::Query => {
                let end = input[at.min(input.len())..]
                    .iter()
                    .position(|c| over.is_none() && *c == '#')
                    .map_or(input.len(), |length| at + length);
                let text: String = input[at.min(end)..end].iter().collect();
                let set = if web { Set::SpecialQuery } else { Set::Query };
                let encoding = if web && !matches!(url.scheme.as_str(), "ws" | "wss") {
                    encoding.output()
                } else {
                    Encoding::UTF_8
                };
                let query = url.query.get_or_insert_default();
                percent::encode_as(query, &text, encoding, set, false);
                at = end;
                if at < input.len() {
                    url.fragment = Some(String::new());
                    state = State::Fragment;
                }
            }
            State::Fragment => {
                let text: String = input[at.min(input.len())..].iter().collect();
                let fragment = url.fragment.get_or_insert_default();
                percent::encode(fragment, &text, Set::Fragment);
                return Ok(());
            }
        }
        if at >= input.len() {
            return Ok(());
        }
        at += 1;
    }
}
