//! Writing requests and reading responses of HTTP/1.1.

use crate::headers::{narrow, widen};
use crate::{Error, Head, Headers, Request, Version};

/// The largest status line and headers accepted.
const MOST_HEAD: usize = 256 * 1024;
/// The most stray bytes skipped before a status line, as many as browsers do.
const MOST_STRAY: usize = 4;

/// Writes a request. `absolute` puts the whole address in the first line, as
/// proxies want it.
pub(crate) fn write_request(out: &mut Vec<u8>, request: &Request, absolute: bool) {
    out.extend_from_slice(request.method.as_bytes());
    out.push(b' ');
    if absolute {
        let mut url = request.url.without_fragment();
        url.clear_credentials();
        out.extend_from_slice(url.to_string().as_bytes());
    } else {
        out.extend_from_slice(request.url.request_target().as_bytes());
    }
    out.extend_from_slice(b" HTTP/1.1\r\n");
    let mut field = |name: &str, value: &str| {
        narrow(out, name);
        out.extend_from_slice(b": ");
        narrow(out, value);
        out.extend_from_slice(b"\r\n");
    };
    if !request.headers.contains("host") {
        field("Host", &request.url.host_and_port());
    }
    if !request.upgrade && !request.headers.contains("connection") {
        field("Connection", "keep-alive");
    }
    if needs_length(request) {
        field("Content-Length", &request.body.len().to_string());
    }
    for (name, value) in request.headers.iter() {
        field(name, value);
    }
    if absolute
        && let Some(value) = request
            .proxy
            .as_ref()
            .and_then(|proxy| proxy.authorization())
    {
        field("Proxy-Authorization", &value);
    }
    out.extend_from_slice(b"\r\n");
    out.extend_from_slice(&request.body);
}

/// Reports whether a request says how long its body is.
pub(crate) fn needs_length(request: &Request) -> bool {
    !request.body.is_empty() || matches!(request.method.as_str(), "POST" | "PUT" | "PATCH")
}

/// Where a reader is in a response.
#[derive(Clone, Copy, PartialEq, Debug)]
enum State {
    /// Before or in the headers.
    Head,
    /// In a body of known length, with this many bytes left.
    Length(u64),
    /// Before the size of a chunk.
    ChunkSize,
    /// In a chunk, with this many bytes left.
    Chunk(u64),
    /// After the bytes of a chunk.
    ChunkEnd,
    /// In the fields after the last chunk.
    Trailers,
    /// In a body that ends with the connection.
    Rest,
    /// After the response.
    Done,
}

/// What a reader found.
pub(crate) enum Item<'a> {
    /// A response came that is not the last.
    Interim,
    /// The headers.
    Head(Box<Head>),
    /// Bytes of the body.
    Data(&'a [u8]),
    /// The end of the response.
    End,
}

/// Reads a response as its bytes come in.
pub(crate) struct Reader {
    /// Where the reader is.
    state: State,
    /// Whether the response never has a body.
    bodiless: bool,
    /// Whether the connection can be used again.
    pub(crate) reusable: bool,
    /// How many bytes stood between those of the body.
    pub(crate) framing: usize,
}

/// Returns the first line of `input` without its end, and its whole length.
fn line(input: &[u8]) -> Option<(&[u8], usize)> {
    let end = input.iter().position(|byte| *byte == b'\n')?;
    let text = &input[..end];
    Some((text.strip_suffix(b"\r").unwrap_or(text), end + 1))
}

/// Removes spaces and tabs from both ends.
fn trim(mut text: &[u8]) -> &[u8] {
    while let [b' ' | b'\t' | b'\r', rest @ ..] = text {
        text = rest;
    }
    while let [rest @ .., b' ' | b'\t' | b'\r'] = text {
        text = rest;
    }
    text
}

/// Removes the spaces and tabs around a header value. A carriage return that
/// ends no line stays, so that what reads the value can refuse it.
fn unpadded(mut text: &[u8]) -> &[u8] {
    while let [b' ' | b'\t', rest @ ..] = text {
        text = rest;
    }
    while let [rest @ .., b' ' | b'\t'] = text {
        text = rest;
    }
    text
}

impl Reader {
    /// Creates a reader for the response to a request with this method.
    pub(crate) fn new(method: &str) -> Self {
        Reader {
            state: State::Head,
            bodiless: method == "HEAD",
            reusable: true,
            framing: 0,
        }
    }

    /// Reads the next item. Returns how many bytes were used, and the item if
    /// there were enough.
    ///
    /// # Errors
    ///
    /// Fails when the bytes are not HTTP.
    pub(crate) fn next<'a>(&mut self, input: &'a [u8]) -> Result<(usize, Option<Item<'a>>), Error> {
        let mut used = 0;
        loop {
            let rest = &input[used..];
            match self.state {
                State::Head => {
                    let Some((start, end)) = find_head(rest)? else {
                        return Ok((used, None));
                    };
                    used += end;
                    let head = parse_head(&rest[start..end])?;
                    if (100..200).contains(&head.status) && head.status != 101 {
                        return Ok((used, Some(Item::Interim)));
                    }
                    self.start_body(&head)?;
                    return Ok((used, Some(Item::Head(Box::new(head)))));
                }
                State::Length(0) => self.state = State::Done,
                State::Length(left) | State::Chunk(left) if !rest.is_empty() => {
                    let taken = rest.len().min(usize::try_from(left).unwrap_or(usize::MAX));
                    let left = left - taken as u64;
                    self.state = match self.state {
                        State::Length(_) => State::Length(left),
                        _ if left == 0 => State::ChunkEnd,
                        _ => State::Chunk(left),
                    };
                    return Ok((used + taken, Some(Item::Data(&rest[..taken]))));
                }
                State::Rest if !rest.is_empty() => {
                    return Ok((input.len(), Some(Item::Data(rest))));
                }
                State::ChunkSize => {
                    let Some((text, length)) = line(rest) else {
                        if rest.len() > 4096 {
                            return Err(Error::Protocol("bad chunk"));
                        }
                        return Ok((used, None));
                    };
                    used += length;
                    self.framing += length;
                    self.state = match chunk_size(text)? {
                        0 => State::Trailers,
                        size => State::Chunk(size),
                    };
                }
                State::ChunkEnd => {
                    let Some((text, length)) = line(rest) else {
                        if rest.len() > 1 {
                            return Err(Error::Protocol("bad chunk"));
                        }
                        return Ok((used, None));
                    };
                    if !text.is_empty() {
                        return Err(Error::Protocol("bad chunk"));
                    }
                    used += length;
                    self.framing += length;
                    self.state = State::ChunkSize;
                }
                State::Trailers => {
                    let Some((text, length)) = line(rest) else {
                        return Ok((used, None));
                    };
                    used += length;
                    self.framing += length;
                    if text.is_empty() {
                        self.state = State::Done;
                    }
                }
                State::Done => return Ok((used, Some(Item::End))),
                _ => return Ok((used, None)),
            }
        }
    }

    /// Works out how the body ends.
    fn start_body(&mut self, head: &Head) -> Result<(), Error> {
        let connection = head.headers.joined("connection").unwrap_or_default();
        let connection = connection.to_ascii_lowercase();
        self.reusable = if head.version == Version::Http10 {
            connection.contains("keep-alive")
        } else {
            !connection.contains("close")
        };
        let coding = head.headers.joined("transfer-encoding");
        let chunked =
            coding.is_some_and(|coding| coding.to_ascii_lowercase().trim().ends_with("chunked"));
        self.state = if self.bodiless || matches!(head.status, 101 | 204 | 304) {
            State::Done
        } else if chunked && head.version != Version::Http10 {
            State::ChunkSize
        } else if let Some(length) = content_length(&head.headers)? {
            State::Length(length)
        } else {
            self.reusable = false;
            State::Rest
        };
        Ok(())
    }

    /// Reports whether the headers have not ended yet.
    pub(crate) fn awaits_head(&self) -> bool {
        matches!(self.state, State::Head)
    }

    /// Reports whether the end of the connection ends the response properly.
    ///
    /// # Errors
    ///
    /// Tells what is missing otherwise.
    pub(crate) fn finish(&self) -> Result<(), Error> {
        match self.state {
            State::Rest | State::Done | State::Length(0) => Ok(()),
            State::Head => Err(Error::Empty),
            _ => Err(Error::Incomplete),
        }
    }
}

/// Returns the length given by `Content-Length`, which may be repeated. A
/// value that is no number gives no length.
///
/// # Errors
///
/// Fails when the header gives values that differ.
fn content_length(headers: &Headers) -> Result<Option<u64>, Error> {
    let mut values = headers
        .all("content-length")
        .flat_map(|all| all.split(','))
        .map(str::trim);
    let Some(first) = values.next() else {
        return Ok(None);
    };
    if values.any(|value| value != first) {
        return Err(Error::Protocol("different content lengths"));
    }
    let is_number = !first.is_empty() && first.bytes().all(|byte| byte.is_ascii_digit());
    Ok(is_number.then(|| first.parse().unwrap_or(u64::MAX)))
}

/// Parses the line before a chunk.
fn chunk_size(text: &[u8]) -> Result<u64, Error> {
    let end = text.iter().position(|byte| *byte == b';');
    let digits = trim(&text[..end.unwrap_or(text.len())]);
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_hexdigit) {
        return Err(Error::Protocol("bad chunk"));
    }
    std::str::from_utf8(digits)
        .ok()
        .and_then(|digits| u64::from_str_radix(digits, 16).ok())
        .ok_or(Error::Protocol("bad chunk"))
}

/// Returns where a status line starts and the headers with the empty line end,
/// if they are complete. As browsers do, it skips a few stray bytes, which
/// servers send as the body of an earlier response that has none.
///
/// # Errors
///
/// Fails when the bytes are not HTTP.
fn find_head(input: &[u8]) -> Result<Option<(usize, usize)>, Error> {
    let most = input.len().min(MOST_STRAY);
    let start = (0..=most).find(|start| head_length(&input[*start..]).is_ok());
    let start = start.unwrap_or(0);
    let length = head_length(&input[start..])?;
    Ok(length.map(|length| (start, start + length)))
}

/// Returns the length of the status line and headers with the empty line, if
/// they are complete.
fn head_length(input: &[u8]) -> Result<Option<usize>, Error> {
    let start = input.len().min(5);
    if !input[..start].eq_ignore_ascii_case(&b"HTTP/"[..start]) {
        return Err(Error::Protocol("not HTTP"));
    }
    let mut at = 0;
    while let Some(end) = input[at..].iter().position(|byte| *byte == b'\n') {
        let next = at + end + 1;
        match &input[next..] {
            [b'\n', ..] => return Ok(Some(next + 1)),
            [b'\r', b'\n', ..] => return Ok(Some(next + 2)),
            _ => at = next,
        }
    }
    if input.len() > MOST_HEAD {
        return Err(Error::Protocol("headers too large"));
    }
    Ok(None)
}

/// Reports whether a header line has a carriage return in its name or amid its
/// value. Those around a value are dropped with its space, as browsers do.
fn has_lone_return(line: &[u8]) -> bool {
    let is_around = |byte: &u8| matches!(byte, b'\r' | b' ' | b'\t');
    let colon = line.iter().position(|byte| *byte == b':');
    let (name, value) = line.split_at(colon.map_or(line.len(), |colon| colon + 1));
    let start = value.iter().position(|byte| !is_around(byte));
    let end = value.iter().rposition(|byte| !is_around(byte));
    let inner = start.zip(end).map(|(start, end)| &value[start..=end]);
    name.contains(&b'\r') || inner.is_some_and(|inner| inner.contains(&b'\r'))
}

/// Parses a status line and headers.
pub(crate) fn parse_head(input: &[u8]) -> Result<Head, Error> {
    let (status_line, mut at) = line(input).ok_or(Error::Protocol("no status line"))?;
    if status_line.contains(&b'\r') {
        return Err(Error::Protocol("bad status"));
    }
    let mut parts = status_line.splitn(3, |byte| *byte == b' ');
    let version = match parts.next() {
        Some(version) if version.ends_with(b"1.0") => Version::Http10,
        _ => Version::Http11,
    };
    let status = parts
        .next()
        .and_then(|status| std::str::from_utf8(status).ok())
        .map(str::trim)
        .filter(|status| (1..=3).contains(&status.len()))
        .filter(|status| status.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|status| status.parse().ok())
        .ok_or(Error::Protocol("bad status"))?;
    let reason = widen(trim(parts.next().unwrap_or_default()));
    let mut fields: Vec<(String, String)> = Vec::with_capacity(16);
    while let Some((text, length)) = line(&input[at..]) {
        at += length;
        if text.is_empty() {
            break;
        }
        if has_lone_return(text) {
            return Err(Error::Protocol("bad header"));
        }
        if matches!(text[0], b' ' | b'\t') {
            if let Some((_, value)) = fields.last_mut() {
                value.push(' ');
                value.push_str(&widen(trim(text)));
            }
            continue;
        }
        if text.contains(&0) {
            return Err(Error::Protocol("bad header"));
        }
        let Some(colon) = text.iter().position(|byte| *byte == b':') else {
            continue;
        };
        let name = trim(&text[..colon]);
        if !name.is_empty() {
            fields.push((widen(name), widen(unpadded(&text[colon + 1..]))));
        }
    }
    Ok(Head {
        status,
        reason,
        headers: fields.into_iter().collect(),
        version,
        remote: None,
        connection: (0, false),
        tls: None,
        timing: None,
        size: input.len(),
    })
}
