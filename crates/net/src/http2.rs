//! The framing of HTTP/2, RFC 9113.

use crate::hpack::{Decoder, Encoder};
use crate::http1::needs_length;
use crate::{Error, Head, Request, Version};
use std::collections::HashMap;
use std::sync::Arc;

/// What a client sends first.
const PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";
/// Bytes a server may send ahead on a stream.
const STREAM_WINDOW: u32 = 6 * 1024 * 1024;
/// Bytes a server may send ahead on a connection.
const CONNECTION_WINDOW: u32 = 15 * 1024 * 1024;
/// The largest frame accepted.
const MOST_FRAME: usize = 16384;

const DATA: u8 = 0;
const HEADERS: u8 = 1;
const RESET: u8 = 3;
const SETTINGS: u8 = 4;
const PUSH: u8 = 5;
const PING: u8 = 6;
const GO_AWAY: u8 = 7;
const WINDOW: u8 = 8;
const CONTINUATION: u8 = 9;

const END_STREAM: u8 = 1;
const ACK: u8 = 1;
const END_HEADERS: u8 = 4;
const PADDED: u8 = 8;
const PRIORITY: u8 = 32;

/// What happened on a stream.
pub(crate) enum StreamEvent {
    /// A response came that is not the last.
    Interim,
    /// The response began.
    Head(Box<Head>),
    /// A part of the body came.
    Data(Vec<u8>),
    /// The response is complete.
    End,
    /// The request failed. `true` means that the server never handled it.
    Failed(Error, bool),
}

/// A request in progress.
struct Stream {
    /// Bytes the server lets us send.
    window: i64,
    /// Bytes received since the last window update.
    received: u32,
    /// Whether the server is not told that there is room for more.
    is_held: bool,
    /// Body that is not sent yet, and where it continues.
    body: Option<(Arc<[u8]>, usize)>,
    /// Whether the headers of the response came.
    answered: bool,
    /// What is to be sent on a stream that stays open for another protocol.
    tail: Option<Vec<u8>>,
}

impl Stream {
    /// Tells the server that there is room for more once much of it was used,
    /// unless it is to wait.
    fn make_room(&mut self, out: &mut Vec<u8>, id: u32) {
        if self.received > STREAM_WINDOW / 2 && !self.is_held {
            write_window(out, id, self.received);
            self.received = 0;
        }
    }
}

/// One side of a connection.
pub(crate) struct Http2 {
    /// Requests in progress.
    streams: HashMap<u32, Stream>,
    /// Number of the next stream.
    next: u32,
    /// Reads headers.
    decoder: Decoder,
    /// Writes headers.
    encoder: Encoder,
    /// The table size to announce with the next headers.
    table_size: usize,
    /// Bytes the server lets us send on all streams.
    window: i64,
    /// Bytes received since the last window update.
    received: u32,
    /// Bytes the server lets us send on a new stream.
    first_window: i64,
    /// The largest frame the server accepts.
    most_frame: usize,
    /// How many streams the server allows.
    most_streams: usize,
    /// Headers that go on in the next frame: stream, flags and bytes.
    partial: Option<(u32, u8, Vec<u8>)>,
    /// Whether the server takes no more requests.
    pub(crate) leaving: bool,
    /// Whether streams can switch to another protocol.
    pub(crate) connects: bool,
}

/// Appends a frame header.
fn write_frame(out: &mut Vec<u8>, length: usize, kind: u8, flags: u8, stream: u32) {
    out.extend_from_slice(&(length as u32).to_be_bytes()[1..]);
    out.push(kind);
    out.push(flags);
    out.extend_from_slice(&stream.to_be_bytes());
}

/// Appends a window update.
fn write_window(out: &mut Vec<u8>, stream: u32, increment: u32) {
    write_frame(out, 4, WINDOW, 0, stream);
    out.extend_from_slice(&increment.to_be_bytes());
}

/// Reads a big-endian number of four bytes at the start.
fn number(bytes: &[u8]) -> Result<u32, Error> {
    match bytes {
        [a, b, c, d, ..] => Ok(u32::from_be_bytes([*a, *b, *c, *d])),
        _ => Err(Error::Protocol("frame too short")),
    }
}

impl Http2 {
    /// Starts a connection.
    pub(crate) fn new(out: &mut Vec<u8>) -> Self {
        out.extend_from_slice(PREFACE);
        let settings = [(1u16, 4096u32), (2, 0), (4, STREAM_WINDOW), (6, 262_144)];
        write_frame(out, settings.len() * 6, SETTINGS, 0, 0);
        for (name, value) in settings {
            out.extend_from_slice(&name.to_be_bytes());
            out.extend_from_slice(&value.to_be_bytes());
        }
        write_window(out, 0, CONNECTION_WINDOW - 65535);
        Http2 {
            streams: HashMap::new(),
            next: 1,
            decoder: Decoder::new(),
            encoder: Encoder::new(),
            table_size: 4096,
            window: 65535,
            received: 0,
            first_window: 65535,
            most_frame: MOST_FRAME,
            most_streams: 100,
            partial: None,
            leaving: false,
            connects: false,
        }
    }

    /// Reports whether another request can start.
    pub(crate) fn has_room(&self) -> bool {
        !self.leaving && self.streams.len() < self.most_streams && self.next < 1 << 30
    }

    /// Sends a request. Returns the number of its stream.
    pub(crate) fn start(&mut self, out: &mut Vec<u8>, request: &Request) -> u32 {
        let id = self.next;
        self.next += 2;
        let mut block = Vec::with_capacity(512);
        self.encoder.set_limit(&mut block, self.table_size);
        let target = request.url.request_target();
        let host = request.url.host_and_port();
        let host = request.headers.get("host").unwrap_or(&host);
        let method = if request.upgrade {
            "CONNECT"
        } else {
            request.method.as_str()
        };
        for (name, value) in [
            (":method", method),
            (":authority", host),
            (":scheme", request.url.scheme()),
            (":path", &target),
        ] {
            self.encoder.encode(&mut block, name, value);
        }
        if request.upgrade {
            let protocol = request.headers.get("upgrade").unwrap_or_default();
            self.encoder.encode(&mut block, ":protocol", protocol);
        }
        if needs_length(request) {
            let length = request.body.len().to_string();
            self.encoder.encode(&mut block, "content-length", &length);
        }
        for (name, value) in request.headers.iter() {
            let name = name.to_ascii_lowercase();
            if matches!(
                name.as_str(),
                "host" | "connection" | "keep-alive" | "transfer-encoding" | "upgrade"
            ) || (request.upgrade && name == "sec-websocket-key")
            {
                continue;
            }
            if name == "cookie" {
                for part in value.split("; ") {
                    self.encoder.encode(&mut block, &name, part);
                }
            } else {
                self.encoder.encode(&mut block, &name, value);
            }
        }
        let ends = if request.body.is_empty() && !request.upgrade {
            END_STREAM
        } else {
            0
        };
        let mut kind = HEADERS;
        let mut parts = block.chunks(self.most_frame).peekable();
        while let Some(part) = parts.next() {
            let mut flags = if kind == HEADERS { ends } else { 0 };
            if parts.peek().is_none() {
                flags |= END_HEADERS;
            }
            write_frame(out, part.len(), kind, flags, id);
            out.extend_from_slice(part);
            kind = CONTINUATION;
        }
        let body = (!request.body.is_empty()).then(|| (request.body.clone(), 0));
        self.streams.insert(
            id,
            Stream {
                window: self.first_window,
                received: 0,
                is_held: false,
                body,
                answered: false,
                tail: request.upgrade.then(Vec::new),
            },
        );
        self.send_bodies(out);
        id
    }

    /// Sends bytes on a stream that switched to another protocol.
    pub(crate) fn write(&mut self, out: &mut Vec<u8>, id: u32, bytes: &[u8]) {
        let stream = self.streams.get_mut(&id);
        if let Some(tail) = stream.and_then(|stream| stream.tail.as_mut()) {
            tail.extend_from_slice(bytes);
        }
        self.send_bodies(out);
    }

    /// Gives up a request.
    pub(crate) fn cancel(&mut self, out: &mut Vec<u8>, id: u32) {
        if self.streams.remove(&id).is_some() {
            write_frame(out, 4, RESET, 0, id);
            out.extend_from_slice(&8u32.to_be_bytes());
        }
    }

    /// Keeps the server from sending more of a body than there is room for by
    /// now, or lets it go on.
    pub(crate) fn hold(&mut self, out: &mut Vec<u8>, id: u32, is_held: bool) {
        if let Some(stream) = self.streams.get_mut(&id) {
            stream.is_held = is_held;
            stream.make_room(out, id);
        }
    }

    /// Sends as much of the bodies as the server allows.
    fn send_bodies(&mut self, out: &mut Vec<u8>) {
        for (id, stream) in &mut self.streams {
            while let Some((body, at)) = &mut stream.body {
                let left = body.len() - *at;
                let room = self.window.min(stream.window).max(0) as usize;
                let size = left.min(room).min(self.most_frame);
                if size == 0 {
                    break;
                }
                let flags = if size == left { END_STREAM } else { 0 };
                write_frame(out, size, DATA, flags, *id);
                out.extend_from_slice(&body[*at..*at + size]);
                *at += size;
                self.window -= size as i64;
                stream.window -= size as i64;
                if size == left {
                    stream.body = None;
                }
            }
            while let Some(tail) = stream.tail.as_mut().filter(|tail| !tail.is_empty()) {
                let room = self.window.min(stream.window).max(0) as usize;
                let size = tail.len().min(room).min(self.most_frame);
                if size == 0 {
                    break;
                }
                write_frame(out, size, DATA, 0, *id);
                out.extend(tail.drain(..size));
                self.window -= size as i64;
                stream.window -= size as i64;
            }
        }
    }

    /// Handles the frames in `input`. Returns how many bytes were used.
    ///
    /// # Errors
    ///
    /// Fails when the connection cannot be used any more.
    pub(crate) fn receive(
        &mut self,
        input: &[u8],
        out: &mut Vec<u8>,
        events: &mut Vec<(u32, StreamEvent)>,
    ) -> Result<usize, Error> {
        let mut used = 0;
        while let Some(header) = input.get(used..used + 9) {
            let length = number(&[0, header[0], header[1], header[2]])? as usize;
            if length > MOST_FRAME {
                return Err(Error::Protocol("frame too large"));
            }
            let Some(payload) = input.get(used + 9..used + 9 + length) else {
                break;
            };
            let stream = number(&header[5..])? & 0x7fff_ffff;
            self.frame(header[3], header[4], stream, payload, out, events)?;
            used += 9 + length;
        }
        Ok(used)
    }

    /// Handles one frame.
    fn frame(
        &mut self,
        kind: u8,
        flags: u8,
        id: u32,
        payload: &[u8],
        out: &mut Vec<u8>,
        events: &mut Vec<(u32, StreamEvent)>,
    ) -> Result<(), Error> {
        if self.partial.is_some() && kind != CONTINUATION {
            return Err(Error::Protocol("headers were interrupted"));
        }
        match kind {
            DATA => self.data(flags, id, payload, out, events)?,
            HEADERS => {
                let mut block = unpad(flags, payload)?;
                if flags & PRIORITY != 0 {
                    block = block.get(5..).ok_or(Error::Protocol("frame too short"))?;
                }
                if flags & END_HEADERS != 0 {
                    self.headers(id, flags, block, out, events)?;
                } else {
                    self.partial = Some((id, flags, block.to_vec()));
                }
            }
            CONTINUATION => {
                let (first, first_flags, mut block) = self
                    .partial
                    .take()
                    .filter(|(first, _, _)| *first == id)
                    .ok_or(Error::Protocol("unexpected headers"))?;
                block.extend_from_slice(payload);
                if block.len() > 1 << 20 {
                    return Err(Error::Protocol("headers too large"));
                }
                if flags & END_HEADERS != 0 {
                    self.headers(first, first_flags, &block, out, events)?;
                } else {
                    self.partial = Some((first, first_flags, block));
                }
            }
            RESET => {
                let code = number(payload)?;
                if let Some(stream) = self.streams.remove(&id) {
                    let error = if stream.answered && code == 0 {
                        StreamEvent::End
                    } else {
                        let unhandled = matches!(code, 7 | 13);
                        StreamEvent::Failed(Error::Protocol("stream was reset"), unhandled)
                    };
                    events.push((id, error));
                }
            }
            SETTINGS if flags & ACK == 0 => {
                self.settings(payload)?;
                write_frame(out, 0, SETTINGS, ACK, 0);
                self.send_bodies(out);
            }
            PUSH => return Err(Error::Protocol("unexpected push")),
            PING if flags & ACK == 0 => {
                write_frame(out, payload.len(), PING, ACK, 0);
                out.extend_from_slice(payload);
            }
            GO_AWAY => {
                self.leaving = true;
                let last = number(payload)? & 0x7fff_ffff;
                let lost: Vec<u32> = self
                    .streams
                    .keys()
                    .copied()
                    .filter(|id| *id > last)
                    .collect();
                for id in lost {
                    self.streams.remove(&id);
                    events.push((id, StreamEvent::Failed(Error::Reset, true)));
                }
            }
            WINDOW => {
                let increment = i64::from(number(payload)? & 0x7fff_ffff);
                if id == 0 {
                    self.window += increment;
                } else if let Some(stream) = self.streams.get_mut(&id) {
                    stream.window += increment;
                }
                self.send_bodies(out);
            }
            _ => {}
        }
        Ok(())
    }

    /// Handles a part of a body.
    fn data(
        &mut self,
        flags: u8,
        id: u32,
        payload: &[u8],
        out: &mut Vec<u8>,
        events: &mut Vec<(u32, StreamEvent)>,
    ) -> Result<(), Error> {
        self.received += payload.len() as u32;
        if self.received > CONNECTION_WINDOW / 2 {
            write_window(out, 0, self.received);
            self.received = 0;
        }
        let bytes = unpad(flags, payload)?;
        let Some(stream) = self.streams.get_mut(&id) else {
            return Ok(());
        };
        if !bytes.is_empty() {
            events.push((id, StreamEvent::Data(bytes.to_vec())));
        }
        if flags & END_STREAM != 0 {
            self.end(id, out, events);
            return Ok(());
        }
        stream.received += payload.len() as u32;
        stream.make_room(out, id);
        Ok(())
    }

    /// Completes a response.
    fn end(&mut self, id: u32, out: &mut Vec<u8>, events: &mut Vec<(u32, StreamEvent)>) {
        if self
            .streams
            .get(&id)
            .is_some_and(|stream| stream.body.is_some())
        {
            self.cancel(out, id);
        }
        self.streams.remove(&id);
        events.push((id, StreamEvent::End));
    }

    /// Handles the headers of a response or the fields after its body.
    fn headers(
        &mut self,
        id: u32,
        flags: u8,
        block: &[u8],
        out: &mut Vec<u8>,
        events: &mut Vec<(u32, StreamEvent)>,
    ) -> Result<(), Error> {
        let fields = self.decoder.decode(block)?;
        let Some(stream) = self.streams.get_mut(&id) else {
            return Ok(());
        };
        if !stream.answered {
            let status: u16 = fields
                .iter()
                .find(|(name, _)| name == ":status")
                .and_then(|(_, value)| value.parse().ok())
                .ok_or(Error::Protocol("no status"))?;
            if (100..200).contains(&status) {
                events.push((id, StreamEvent::Interim));
                return Ok(());
            }
            stream.answered = true;
            let head = Head {
                status,
                reason: String::new(),
                headers: fields
                    .into_iter()
                    .filter(|(name, _)| !name.starts_with(':'))
                    .collect(),
                version: Version::Http2,
                remote: None,
                connection: (0, false),
                tls: None,
                timing: None,
                size: block.len() + 9,
            };
            events.push((id, StreamEvent::Head(Box::new(head))));
        }
        if flags & END_STREAM != 0 {
            self.end(id, out, events);
        }
        Ok(())
    }

    /// Follows the settings of the server.
    fn settings(&mut self, payload: &[u8]) -> Result<(), Error> {
        let (settings, rest) = payload.as_chunks::<6>();
        if !rest.is_empty() {
            return Err(Error::Protocol("bad settings"));
        }
        for setting in settings {
            let value = number(&setting[2..])?;
            match u16::from_be_bytes([setting[0], setting[1]]) {
                1 => self.table_size = value as usize,
                3 => self.most_streams = value as usize,
                4 => {
                    let change = i64::from(value) - self.first_window;
                    self.first_window = i64::from(value);
                    for stream in self.streams.values_mut() {
                        stream.window += change;
                    }
                }
                5 => self.most_frame = (value as usize).clamp(MOST_FRAME, 1 << 20),
                8 => self.connects = value == 1,
                _ => {}
            }
        }
        Ok(())
    }
}

/// Removes the padding of a frame.
fn unpad(flags: u8, payload: &[u8]) -> Result<&[u8], Error> {
    if flags & PADDED == 0 {
        return Ok(payload);
    }
    let (padding, rest) = payload
        .split_first()
        .ok_or(Error::Protocol("frame too short"))?;
    rest.len()
        .checked_sub(usize::from(*padding))
        .map(|end| &rest[..end])
        .ok_or(Error::Protocol("too much padding"))
}
