//! Plays sound through the server of PulseAudio, or PipeWire in its place, which
//! is spoken to over its socket.

use crate::sink::{Silent, Sink};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

/// The version of the protocol that is spoken.
const VERSION: u32 = 13;
/// The highest rate servers take.
const HIGHEST_RATE: u32 = 384_000;
/// The most channels servers take.
const MOST_CHANNELS: usize = 32;
/// How long an answer to a command may take.
const PATIENCE: Duration = Duration::from_secs(2);
/// The channel that stands for commands, and what stands for no number.
const NONE: u32 = u32::MAX;
/// The bytes before each message: length, channel, offset and flags.
const HEAD: usize = 20;
/// The longest command that is read.
const LONGEST: usize = 1 << 20;
/// The most bytes of samples in a message.
const PIECE: usize = 1 << 15;
/// Bytes of a sample.
const WIDTH: usize = 4;
/// How many parts of a second the server is to keep waiting, and how many it is
/// to ask for at once.
const PARTS: (usize, usize) = (12, 200);

/// The commands that are used.
mod command {
    /// A command failed.
    pub const ERROR: u32 = 0;
    /// A command did what it should.
    pub const REPLY: u32 = 2;
    /// Makes a stream.
    pub const CREATE_STREAM: u32 = 3;
    /// Tells who the client is.
    pub const AUTH: u32 = 8;
    /// Tells what the client is called.
    pub const SET_NAME: u32 = 9;
    /// The server wants more samples.
    pub const REQUEST: u32 = 61;
    /// The server ended a stream.
    pub const KILLED: u32 = 64;
}

/// Writes the values of a command, each after a letter for its type.
struct Writer(Vec<u8>);

impl Writer {
    /// Starts a command with its number.
    fn new(command: u32, tag: u32) -> Writer {
        Writer(Vec::new()).number(command).number(tag)
    }

    /// Adds a number.
    fn number(mut self, value: u32) -> Writer {
        self.0.push(b'L');
        self.0.extend(value.to_be_bytes());
        self
    }

    /// Adds a text without zeros.
    fn text(mut self, text: &str) -> Writer {
        self.0.push(b't');
        self.0.extend(text.bytes());
        self.0.push(0);
        self
    }

    /// Adds the end of a list or a text that is not there.
    fn nothing(mut self) -> Writer {
        self.0.push(b'N');
        self
    }

    /// Adds truth values.
    fn truths(mut self, values: &[bool]) -> Writer {
        let letters = values.iter().map(|own| if *own { b'1' } else { b'0' });
        self.0.extend(letters);
        self
    }

    /// Adds bytes.
    fn bytes(mut self, bytes: &[u8]) -> Writer {
        self.0.push(b'x');
        self.0.extend((bytes.len() as u32).to_be_bytes());
        self.0.extend(bytes);
        self
    }

    /// Adds a list of what is known about something.
    fn facts(mut self, facts: &[(&str, &str)]) -> Writer {
        self.0.push(b'P');
        let all = facts.iter().fold(self, |own, (name, value)| {
            let bytes = [value.as_bytes(), &[0]].concat();
            own.text(name).number(bytes.len() as u32).bytes(&bytes)
        });
        all.nothing()
    }

    /// Adds the shape of samples, the place of each channel and its volume.
    fn shape(mut self, rate: u32, channels: usize) -> Writer {
        const FLOATS: u8 = 5;
        self.0.extend([b'a', FLOATS, channels as u8]);
        self.0.extend(rate.to_be_bytes());
        self.0.extend([b'm', channels as u8]);
        self.0.extend((0..channels).map(|at| place(at, channels)));
        self
    }

    /// Adds the full volume for each channel.
    fn volume(mut self, channels: usize) -> Writer {
        const FULL: u32 = 0x10000;
        self.0.extend([b'v', channels as u8]);
        for _ in 0..channels {
            self.0.extend(FULL.to_be_bytes());
        }
        self
    }
}

/// Returns the number of the place of a channel among all.
fn place(channel: usize, count: usize) -> u8 {
    const FIRST_EXTRA: u8 = 12;
    match (count, channel) {
        (1, _) => 0,
        (2, own) => own as u8 + 1,
        (_, own) => FIRST_EXTRA + own as u8,
    }
}

/// Reads the next number of a command, and leaves what comes after it.
fn read_number(bytes: &mut &[u8]) -> io::Result<u32> {
    let broken = || io::Error::from(ErrorKind::InvalidData);
    let (own, rest) = bytes.split_at_checked(5).ok_or_else(broken)?;
    let [b'L', number @ ..] = own else {
        return Err(broken());
    };
    *bytes = rest;
    Ok(u32::from_be_bytes(number.try_into().map_err(|_| broken())?))
}

/// Returns where the server may listen.
fn places() -> Vec<PathBuf> {
    let read = |name: &str| std::env::var(name).ok().filter(|own| !own.is_empty());
    if let Some(server) = read("PULSE_SERVER") {
        let path = server.strip_prefix("unix:").unwrap_or(&server);
        return vec![path.into()];
    }
    let of_server = read("PULSE_RUNTIME_PATH").map(|own| PathBuf::from(own).join("native"));
    let of_user = read("XDG_RUNTIME_DIR").map(|own| PathBuf::from(own).join("pulse/native"));
    of_server.into_iter().chain(of_user).collect()
}

/// Returns the secret that shows the server that the user is who they are.
fn secret() -> Vec<u8> {
    const LENGTH: usize = 256;
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let own = std::env::var_os("PULSE_COOKIE").map(PathBuf::from);
    let usual = home.iter().flat_map(|home| {
        let names = [".config/pulse/cookie", ".pulse-cookie"];
        names.map(|name| home.join(name))
    });
    let mut all = own.into_iter().chain(usual);
    let found = all.find_map(|path| std::fs::read(path).ok().filter(|own| own.len() == LENGTH));
    found.unwrap_or_else(|| vec![0; LENGTH])
}

/// A connection to the server.
struct Link {
    /// The socket.
    socket: UnixStream,
    /// What came and was not read yet.
    came: Vec<u8>,
    /// What the socket did not take yet.
    left: Vec<u8>,
}

impl Link {
    /// Connects to the server.
    fn open() -> io::Result<Link> {
        let mut result = Err(ErrorKind::NotFound.into());
        for place in places() {
            result = UnixStream::connect(place);
            if result.is_ok() {
                break;
            }
        }
        let socket = result?;
        socket.set_read_timeout(Some(PATIENCE))?;
        socket.set_write_timeout(Some(PATIENCE))?;
        let (came, left) = (Vec::new(), Vec::new());
        Ok(Link { socket, came, left })
    }

    /// Queues a message.
    fn put(&mut self, channel: u32, bytes: &[u8]) {
        self.left.extend((bytes.len() as u32).to_be_bytes());
        self.left.extend(channel.to_be_bytes());
        self.left.extend([0; HEAD - 8]);
        self.left.extend(bytes);
    }

    /// Sends what the socket takes now.
    fn flush(&mut self) -> io::Result<()> {
        let mut sent = 0;
        while sent < self.left.len() {
            match self.socket.write(&self.left[sent..]) {
                Ok(0) => return Err(ErrorKind::WriteZero.into()),
                Ok(count) => sent += count,
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                Err(error) => return Err(error),
            }
        }
        self.left.drain(..sent);
        Ok(())
    }

    /// Reads once from the socket. Returns whether something came.
    fn fill(&mut self) -> io::Result<bool> {
        let mut bytes = [0; 4096];
        match self.socket.read(&mut bytes) {
            Ok(0) => Err(ErrorKind::UnexpectedEof.into()),
            Ok(count) => {
                self.came.extend(&bytes[..count]);
                Ok(true)
            }
            Err(error)
                if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) =>
            {
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    /// Takes a command that came as a whole: its number and what follows.
    fn take(&mut self) -> io::Result<Option<(u32, Vec<u8>)>> {
        while let Some(head) = self.came.first_chunk::<HEAD>() {
            let [a, b, c, d, channel @ ..] = *head;
            let length = u32::from_be_bytes([a, b, c, d]) as usize;
            if length > LONGEST {
                return Err(ErrorKind::InvalidData.into());
            }
            if self.came.len() < HEAD + length {
                break;
            }
            let is_command = channel[..4] == NONE.to_be_bytes();
            let bytes: Vec<u8> = self.came.drain(..HEAD + length).skip(HEAD).collect();
            if is_command {
                let mut rest = &bytes[..];
                let command = read_number(&mut rest)?;
                return Ok(Some((command, rest.to_vec())));
            }
        }
        Ok(None)
    }

    /// Sends a command and waits for the answer to it. Returns what it says.
    fn ask(&mut self, tag: u32, command: Writer) -> io::Result<Vec<u8>> {
        self.put(NONE, &command.0);
        self.flush()?;
        loop {
            while let Some((command, bytes)) = self.take()? {
                let mut rest = &bytes[..];
                match command {
                    command::REPLY if read_number(&mut rest)? == tag => return Ok(rest.to_vec()),
                    command::ERROR => return Err(ErrorKind::ConnectionRefused.into()),
                    _ => {}
                }
            }
            if !self.fill()? {
                return Err(ErrorKind::TimedOut.into());
            }
        }
    }
}

/// A stream of sound at the server.
struct Stream {
    /// The connection.
    link: Link,
    /// The number of the stream in messages with samples.
    channel: u32,
    /// How many bytes the server keeps waiting at most.
    room: usize,
    /// How many bytes the server wants now.
    wanted: usize,
    /// Bytes the server did not want yet.
    waiting: Vec<u8>,
}

impl Stream {
    /// Makes a stream.
    fn open(rate: u32, channels: usize) -> io::Result<Stream> {
        let mut link = Link::open()?;
        let hello = Writer::new(command::AUTH, 0).number(VERSION);
        let answer = link.ask(0, hello.bytes(&secret()))?;
        if read_number(&mut &answer[..])? & 0xFFFF < VERSION {
            return Err(ErrorKind::Unsupported.into());
        }
        let name = [("application.name", "sensus")];
        link.ask(1, Writer::new(command::SET_NAME, 1).facts(&name))?;
        let frame = WIDTH * channels;
        let part = |of: usize| (rate as usize / of).max(1) * frame;
        let (room, piece) = (part(PARTS.0), part(PARTS.1));
        let wish = Writer::new(command::CREATE_STREAM, 2)
            .shape(rate, channels)
            .number(NONE)
            .nothing()
            .number(NONE)
            .truths(&[false])
            .number(room as u32)
            .number(frame as u32)
            .number(piece as u32)
            .number(0)
            .volume(channels)
            .truths(&[false; 7])
            .truths(&[false, true])
            .facts(&[("media.name", "Page")]);
        let answer = link.ask(2, wish)?;
        let mut rest = &answer[..];
        let channel = read_number(&mut rest)?;
        read_number(&mut rest)?;
        let wanted = read_number(&mut rest)? as usize;
        read_number(&mut rest)?;
        let room = read_number(&mut rest)? as usize;
        link.socket.set_nonblocking(true)?;
        Ok(Stream {
            link,
            channel,
            room: room.max(wanted),
            wanted,
            waiting: Vec::new(),
        })
    }

    /// Reads what the server wants and sends it.
    fn follow(&mut self) -> io::Result<()> {
        while self.link.fill()? {}
        while let Some((command, bytes)) = self.link.take()? {
            let mut rest = &bytes[..];
            read_number(&mut rest)?;
            match command {
                command::REQUEST => {
                    read_number(&mut rest)?;
                    self.wanted += read_number(&mut rest)? as usize;
                }
                command::KILLED => return Err(ErrorKind::ConnectionAborted.into()),
                _ => {}
            }
        }
        let ready = self.wanted.min(self.waiting.len());
        for piece in self.waiting[..ready].chunks(PIECE) {
            self.link.put(self.channel, piece);
        }
        self.waiting.drain(..ready);
        self.wanted -= ready;
        self.link.flush()
    }

    /// Returns how many bytes were not played yet.
    fn left(&self) -> usize {
        self.waiting.len() + self.room.saturating_sub(self.wanted)
    }
}

/// Plays sound through the server. Once that is gone it goes on without being
/// heard.
struct Speaker {
    /// Samples in a second.
    rate: u32,
    /// The number of channels.
    channels: usize,
    /// The stream, while the server is there.
    stream: io::Result<Stream>,
    /// The clock that is followed without it.
    silent: Silent,
}

impl Speaker {
    /// Does something with the stream, which is given up when that fails.
    fn with<T>(&mut self, work: impl FnOnce(&mut Stream) -> io::Result<T>) -> Option<T> {
        let stream = self.stream.as_mut().ok()?;
        match work(stream) {
            Ok(value) => Some(value),
            Err(error) => {
                self.stream = Err(error);
                None
            }
        }
    }
}

impl Sink for Speaker {
    fn rate(&self) -> u32 {
        self.rate
    }

    fn channels(&self) -> usize {
        self.channels
    }

    fn write(&mut self, channels: &[&[f32]]) {
        let count = self.channels;
        let done = self.with(|stream| {
            let length = channels.first().map_or(0, |own| own.len());
            stream.waiting.reserve(length * count * WIDTH);
            for at in 0..length {
                for channel in 0..count {
                    let sample = channels.get(channel).and_then(|own| own.get(at));
                    let sample = sample.copied().unwrap_or(0.0);
                    stream.waiting.extend(sample.to_le_bytes());
                }
            }
            stream.follow()
        });
        if done.is_none() {
            self.silent.write(channels);
        }
    }

    fn buffered(&mut self) -> usize {
        let frame = WIDTH * self.channels;
        let left = self.with(|stream| {
            stream.follow()?;
            Ok(stream.left() / frame)
        });
        left.unwrap_or_else(|| self.silent.buffered())
    }
}

/// Reports whether a server is there.
pub fn is_there() -> bool {
    Link::open().is_ok()
}

/// Makes a sink that plays through the server, or nothing when there is none
/// or it cannot play this.
pub fn open(rate: u32, channels: usize) -> Box<dyn Sink> {
    let silent = Silent::new(rate, channels);
    if !(1..=HIGHEST_RATE).contains(&rate) || !(1..=MOST_CHANNELS).contains(&channels) {
        return Box::new(silent);
    }
    match Stream::open(rate, channels) {
        Ok(stream) => Box::new(Speaker {
            rate,
            channels,
            stream: Ok(stream),
            silent,
        }),
        Err(_) => Box::new(silent),
    }
}
