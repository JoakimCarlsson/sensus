//! Web sockets as RFC 6455 describes them: how they open and what goes over
//! them. Serves both sides.

use crate::{Head, Headers, Version};
use ring::digest;

/// The largest message.
const MOST_BYTES: usize = 512 * 1024 * 1024;
/// What is hashed with the key of a client.
const SEAL: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// Something that goes over a web socket.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Frame {
    /// A message of text.
    Text(String),
    /// A message of bytes.
    Binary(Vec<u8>),
    /// A question whether the other side is still there.
    Ping(Vec<u8>),
    /// The answer to it.
    Pong(Vec<u8>),
    /// The end, with a code and a reason if there are any.
    Close(Option<(u16, String)>),
}

/// Reads what comes over a web socket.
#[derive(Default)]
pub struct Reader {
    /// Whether the other side must hide its frames, as clients do.
    is_server: bool,
    /// Bytes that were not read yet.
    input: Vec<u8>,
    /// The start of a message, and whether it is text.
    message: Option<(bool, Vec<u8>)>,
}

/// The start of a frame.
struct Start {
    /// Whether the message ends with it.
    is_last: bool,
    /// What it is.
    kind: u8,
    /// What hides its content.
    mask: Option<[u8; 4]>,
    /// Where the content begins.
    from: usize,
    /// How long it is.
    length: usize,
}

/// Reads the start of a frame. Returns nothing if more is needed.
///
/// # Errors
///
/// Returns the code the socket is closed with when the frame is broken.
fn read_start(input: &[u8]) -> Result<Option<Start>, u16> {
    let [first, second, ..] = *input else {
        return Ok(None);
    };
    if first & 0x70 != 0 {
        return Err(1002);
    }
    let short = usize::from(second & 0x7f);
    let extra = match short {
        126 => 2,
        127 => 8,
        _ => 0,
    };
    let is_masked = second & 0x80 != 0;
    let from = 2 + extra + if is_masked { 4 } else { 0 };
    if input.len() < from {
        return Ok(None);
    }
    let length = if extra == 0 {
        short
    } else {
        let bytes = input[2..2 + extra].iter();
        let long = bytes.fold(0u64, |sum, byte| sum << 8 | u64::from(*byte));
        usize::try_from(long).map_err(|_| 1009u16)?
    };
    if length > MOST_BYTES {
        return Err(1009);
    }
    let mask = is_masked.then(|| [0, 1, 2, 3].map(|at| input[2 + extra + at]));
    Ok(Some(Start {
        is_last: first & 0x80 != 0,
        kind: first & 0xf,
        mask,
        from,
        length,
    }))
}

impl Reader {
    /// Makes a reader for a server, which insists on hidden frames.
    pub fn for_server() -> Reader {
        Reader {
            is_server: true,
            ..Reader::default()
        }
    }

    /// Takes bytes and adds what they complete to `out`.
    ///
    /// # Errors
    ///
    /// Returns the code the socket is closed with when the other side breaks
    /// the rules.
    pub fn feed(&mut self, bytes: &[u8], out: &mut Vec<Frame>) -> Result<(), u16> {
        self.input.extend_from_slice(bytes);
        let mut input = std::mem::take(&mut self.input);
        let mut at = 0;
        while let Some(start) = read_start(&input[at..])? {
            let from = at + start.from;
            if input.len() < from + start.length {
                break;
            }
            let content = &mut input[from..from + start.length];
            if start.mask.is_some() != self.is_server {
                return Err(1002);
            }
            if let Some(mask) = start.mask {
                hide(content, mask);
            }
            self.take(&start, content, out)?;
            at = from + start.length;
        }
        input.drain(..at);
        self.input = input;
        Ok(())
    }

    /// Takes a whole frame.
    fn take(&mut self, start: &Start, content: &[u8], out: &mut Vec<Frame>) -> Result<(), u16> {
        if start.kind >= 8 {
            if !start.is_last || content.len() > 125 {
                return Err(1002);
            }
            out.push(match start.kind {
                8 => Frame::Close(read_close(content)?),
                9 => Frame::Ping(content.to_vec()),
                10 => Frame::Pong(content.to_vec()),
                _ => return Err(1002),
            });
            return Ok(());
        }
        match (start.kind, &mut self.message) {
            (0, Some((_, message))) => {
                if message.len() + content.len() > MOST_BYTES {
                    return Err(1009);
                }
                message.extend_from_slice(content);
            }
            (1 | 2, None) => self.message = Some((start.kind == 1, content.to_vec())),
            _ => return Err(1002),
        }
        if start.is_last
            && let Some((is_text, message)) = self.message.take()
        {
            out.push(if is_text {
                Frame::Text(String::from_utf8(message).map_err(|_| 1007u16)?)
            } else {
                Frame::Binary(message)
            });
        }
        Ok(())
    }
}

/// Reads the content of a frame that ends the socket.
fn read_close(content: &[u8]) -> Result<Option<(u16, String)>, u16> {
    let [high, low, reason @ ..] = content else {
        return if content.is_empty() {
            Ok(None)
        } else {
            Err(1002)
        };
    };
    let code = u16::from_be_bytes([*high, *low]);
    if !matches!(code, 1000..=1003 | 1007..=1014 | 3000..=4999) {
        return Err(1002);
    }
    let reason = std::str::from_utf8(reason).map_err(|_| 1007u16)?;
    Ok(Some((code, reason.to_owned())))
}

/// Hides content, or shows what was hidden.
fn hide(content: &mut [u8], mask: [u8; 4]) {
    for (at, byte) in content.iter_mut().enumerate() {
        *byte ^= mask[at % 4];
    }
}

impl Frame {
    /// Returns the bytes of the frame. Clients give what hides the content.
    pub fn write(&self, mask: Option<[u8; 4]>) -> Vec<u8> {
        let close;
        let (kind, content): (u8, &[u8]) = match self {
            Frame::Text(text) => (1, text.as_bytes()),
            Frame::Binary(bytes) => (2, bytes),
            Frame::Close(None) => (8, &[]),
            Frame::Close(Some((code, reason))) => {
                close = [&code.to_be_bytes(), reason.as_bytes()].concat();
                (8, &close)
            }
            Frame::Ping(bytes) => (9, bytes),
            Frame::Pong(bytes) => (10, bytes),
        };
        let mut out = Vec::with_capacity(content.len() + 14);
        out.push(0x80 | kind);
        let hidden = if mask.is_some() { 0x80 } else { 0 };
        match content.len() {
            length @ 0..=125 => out.push(hidden | length as u8),
            length @ 126..=0xffff => {
                out.push(hidden | 126);
                out.extend_from_slice(&(length as u16).to_be_bytes());
            }
            length => {
                out.push(hidden | 127);
                out.extend_from_slice(&(length as u64).to_be_bytes());
            }
        }
        if let Some(mask) = mask {
            out.extend_from_slice(&mask);
        }
        let from = out.len();
        out.extend_from_slice(content);
        if let Some(mask) = mask {
            hide(&mut out[from..], mask);
        }
        out
    }
}

/// Returns bytes as base64.
pub fn to_base64(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let byte = |at: usize| u32::from(chunk.get(at).copied().unwrap_or(0));
        let bits = byte(0) << 16 | byte(1) << 8 | byte(2);
        for at in 0..4 {
            let digit = DIGITS[(bits >> (18 - 6 * at) & 63) as usize];
            out.push(if at <= chunk.len() {
                char::from(digit)
            } else {
                '='
            });
        }
    }
    out
}

/// Returns what a server answers to the key of a client.
pub fn accept_key(key: &str) -> String {
    let text = format!("{key}{SEAL}");
    let hash = digest::digest(&digest::SHA1_FOR_LEGACY_USE_ONLY, text.as_bytes());
    to_base64(hash.as_ref())
}

/// Returns the headers a client opens a web socket with.
pub fn opening_headers(key: &str, origin: &str, protocols: &[String]) -> Headers {
    let mut headers = Headers::default();
    headers.push("Connection", "Upgrade");
    headers.push("Pragma", "no-cache");
    headers.push("Cache-Control", "no-cache");
    headers.push("Upgrade", "websocket");
    headers.push("Origin", origin);
    headers.push("Sec-WebSocket-Version", "13");
    headers.push("Sec-WebSocket-Key", key);
    if !protocols.is_empty() {
        headers.push("Sec-WebSocket-Protocol", protocols.join(", "));
    }
    headers
}

/// Checks the answer of a server to a client. Returns the protocol the server
/// chose.
///
/// # Errors
///
/// Returns what is wrong with the answer.
pub fn check_answer(head: &Head, key: &str, protocols: &[String]) -> Result<String, &'static str> {
    let has = |name: &str, wanted: &str| {
        let values = head.headers.joined(name).unwrap_or_default();
        let mut values = values.split(',');
        values.any(|value| value.trim().eq_ignore_ascii_case(wanted))
    };
    let is_stream = head.version == Version::Http2;
    if head.status != if is_stream { 200 } else { 101 } {
        return Err("the server did not switch to web sockets");
    }
    if !is_stream {
        if !has("upgrade", "websocket") || !has("connection", "upgrade") {
            return Err("the server switched to something else");
        }
        if head.headers.get("sec-websocket-accept").map(str::trim) != Some(&accept_key(key)) {
            return Err("the server answered with a wrong key");
        }
    }
    if head.headers.contains("sec-websocket-extensions") {
        return Err("the server uses an extension nobody asked for");
    }
    let mut chosen = head.headers.all("sec-websocket-protocol");
    match (chosen.next(), chosen.next()) {
        (None, _) if protocols.is_empty() => Ok(String::new()),
        (Some(name), None) if protocols.iter().any(|known| known == name.trim()) => {
            Ok(name.trim().to_owned())
        }
        _ => Err("the server chose another protocol"),
    }
}

#[cfg(test)]
mod tests {
    use super::{Frame, Reader, accept_key};

    #[test]
    fn answers_the_key_of_the_standard() {
        let key = accept_key("dGhlIHNhbXBsZSBub25jZQ==");
        assert_eq!(key, "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
    }

    #[test]
    fn reads_what_was_written() {
        let frames = [
            Frame::Text("ü".repeat(40_000)),
            Frame::Binary(vec![7; 300]),
            Frame::Ping(Vec::new()),
            Frame::Close(Some((1000, "bye".to_owned()))),
        ];
        let mut bytes = Vec::new();
        for frame in &frames {
            bytes.extend(frame.write(Some([1, 2, 3, 4])));
        }
        let (mut reader, mut out) = (Reader::for_server(), Vec::new());
        for chunk in bytes.chunks(1000) {
            reader.feed(chunk, &mut out).expect("the frames are valid");
        }
        assert_eq!(out, frames);
    }

    #[test]
    fn refuses_broken_text() {
        let mut bytes = Frame::Binary(vec![0xff]).write(None);
        bytes[0] = 0x81;
        let mut out = Vec::new();
        assert_eq!(Reader::default().feed(&bytes, &mut out), Err(1007));
    }
}
