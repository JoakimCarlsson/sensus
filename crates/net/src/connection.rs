//! One connection: the socket, the layers of encryption and the talk with
//! proxies before HTTP begins.

use crate::http1::parse_head;
use crate::tls::Session;
use crate::{Error, Head, KeyHash, Proxy, TlsInfo};
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::sync::Arc;

/// Something to do before requests can be sent.
pub(crate) enum Step {
    /// Encrypt what follows.
    Secure {
        /// The name the certificate must have.
        host: String,
        /// Whether to offer HTTP/2.
        http2: bool,
        /// Whether to accept any certificate.
        insecure: bool,
        /// The hashes of public keys whose certificates are accepted.
        keys: Arc<[KeyHash]>,
    },
    /// Ask an HTTP proxy for a tunnel to `host:port`.
    Tunnel(String, Arc<Proxy>, Option<String>),
    /// Offer a SOCKS5 proxy ways to sign in.
    SocksHello(Arc<Proxy>),
    /// Sign in at a SOCKS5 proxy.
    SocksLogin(Arc<Proxy>),
    /// Ask a SOCKS5 proxy for a connection.
    SocksConnect(String, u16),
}

/// The bytes of a connection.
pub(crate) struct Wire {
    /// The socket.
    pub(crate) socket: TcpStream,
    /// Layers of encryption, the outermost first.
    sessions: Vec<Session>,
    /// Bytes to put on the socket, and how many are written.
    outgoing: (Vec<u8>, usize),
    /// Decrypted bytes that were not used yet.
    pub(crate) input: Vec<u8>,
    /// What is left to do before HTTP begins.
    steps: VecDeque<Step>,
    /// Whether the first step was begun.
    begun: bool,
    /// Whether the other side will send nothing more.
    pub(crate) ended: bool,
    /// The answer of a proxy that wants to know who asks for a tunnel.
    pub(crate) challenge: Option<Box<Head>>,
}

impl Wire {
    /// Wraps a connected socket.
    pub(crate) fn new(socket: TcpStream, steps: Vec<Step>) -> Self {
        Wire {
            socket,
            sessions: Vec::new(),
            outgoing: (Vec::new(), 0),
            input: Vec::new(),
            steps: steps.into(),
            begun: false,
            ended: false,
            challenge: None,
        }
    }

    /// Encrypts bytes and queues them.
    pub(crate) fn send(&mut self, bytes: &[u8]) {
        self.push(self.sessions.len(), bytes);
    }

    /// Queues bytes below the given number of layers.
    fn push(&mut self, layers: usize, bytes: &[u8]) {
        let Some(top) = layers.checked_sub(1) else {
            self.outgoing.0.extend_from_slice(bytes);
            return;
        };
        let mut bytes = std::borrow::Cow::Borrowed(bytes);
        for layer in (0..=top).rev() {
            let mut out = Vec::new();
            self.sessions[layer].send(&bytes, &mut out);
            bytes = out.into();
        }
        self.outgoing.0.extend_from_slice(&bytes);
    }

    /// Writes queued bytes as far as the socket takes them.
    ///
    /// # Errors
    ///
    /// Fails when the connection is lost.
    pub(crate) fn flush(&mut self) -> io::Result<()> {
        while self.outgoing.1 < self.outgoing.0.len() {
            match self.socket.write(&self.outgoing.0[self.outgoing.1..]) {
                Ok(count) => self.outgoing.1 += count,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        self.outgoing.0.clear();
        self.outgoing.1 = 0;
        Ok(())
    }

    /// Reports whether bytes wait for room.
    pub(crate) fn is_blocked(&self) -> bool {
        !self.outgoing.0.is_empty()
    }

    /// Reads once from the socket and decrypts what came into `input`. Returns
    /// whether anything came or the end was reached.
    ///
    /// # Errors
    ///
    /// Fails when the connection is lost or its encryption broken.
    pub(crate) fn fill(&mut self, buffer: &mut [u8]) -> Result<bool, Error> {
        let count = match self.socket.read(buffer) {
            Ok(0) => {
                self.ended = true;
                return Ok(true);
            }
            Ok(count) => count,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                return Ok(false);
            }
            Err(_) => return Err(Error::Reset),
        };
        if self.sessions.is_empty() {
            self.input.extend_from_slice(&buffer[..count]);
            return Ok(true);
        }
        let mut plain = Vec::new();
        let last = self.sessions.len() - 1;
        for layer in 0..=last {
            let input = if layer == 0 {
                &buffer[..count]
            } else {
                &std::mem::take(&mut plain)
            };
            let out = if layer == last {
                &mut self.input
            } else {
                &mut plain
            };
            let result = self.sessions[layer].receive(input, out);
            self.push(layer + 1, &[]);
            self.ended |= result?;
        }
        Ok(true)
    }

    /// Goes on with the steps before HTTP. Returns whether all are done.
    ///
    /// # Errors
    ///
    /// Fails when a proxy refuses or a handshake fails.
    pub(crate) fn prepare(&mut self) -> Result<bool, Error> {
        while !self.steps.is_empty() {
            if !self.begun {
                self.begun = true;
                self.begin()?;
            }
            if !self.is_step_done()? {
                return if self.ended {
                    Err(Error::Reset)
                } else {
                    Ok(false)
                };
            }
            self.steps.pop_front();
            self.begun = false;
        }
        Ok(true)
    }

    /// Sends the first bytes of the current step.
    fn begin(&mut self) -> Result<(), Error> {
        let mut bytes = Vec::new();
        match &self.steps[0] {
            Step::Secure {
                host,
                http2,
                insecure,
                keys,
            } => {
                let session = Session::new(host, *insecure, *http2, keys)?;
                self.sessions.push(session);
            }
            Step::Tunnel(target, proxy, login) => {
                bytes.extend_from_slice(
                    format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n").as_bytes(),
                );
                if let Some(value) = login.clone().or_else(|| proxy.authorization()) {
                    bytes.extend_from_slice(format!("Proxy-Authorization: {value}\r\n").as_bytes());
                }
                bytes.extend_from_slice(b"\r\n");
            }
            Step::SocksHello(proxy) if proxy.credentials.is_some() => {
                bytes.extend_from_slice(&[5, 2, 0, 2]);
            }
            Step::SocksHello(_) => bytes.extend_from_slice(&[5, 1, 0]),
            Step::SocksLogin(proxy) => {
                let (name, password) = proxy.credentials.clone().unwrap_or_default();
                bytes.push(1);
                for text in [name, password] {
                    let text = &text.as_bytes()[..text.len().min(255)];
                    bytes.push(text.len() as u8);
                    bytes.extend_from_slice(text);
                }
            }
            Step::SocksConnect(host, port) => {
                bytes.extend_from_slice(&[5, 1, 0]);
                match host.trim_matches(['[', ']']).parse() {
                    Ok(std::net::IpAddr::V4(address)) => {
                        bytes.push(1);
                        bytes.extend_from_slice(&address.octets());
                    }
                    Ok(std::net::IpAddr::V6(address)) => {
                        bytes.push(4);
                        bytes.extend_from_slice(&address.octets());
                    }
                    Err(_) => {
                        let host = &host.as_bytes()[..host.len().min(255)];
                        bytes.extend_from_slice(&[3, host.len() as u8]);
                        bytes.extend_from_slice(host);
                    }
                }
                bytes.extend_from_slice(&port.to_be_bytes());
            }
        }
        self.send(&bytes);
        Ok(())
    }

    /// Looks at the answer to the current step and removes it from the input.
    fn is_step_done(&mut self) -> Result<bool, Error> {
        let refused = |text: &str| Err(Error::Proxy(text.to_owned()));
        match &self.steps[0] {
            Step::Secure { .. } => Ok(self
                .sessions
                .last()
                .is_some_and(|session| !session.is_handshaking())),
            Step::Tunnel(..) => {
                let end = self.input.windows(4).position(|end| end == b"\r\n\r\n");
                let Some(end) = end else {
                    return Ok(false);
                };
                let head = parse_head(&self.input[..end + 4])?;
                if head.status == 407 {
                    self.challenge = Some(Box::new(head));
                    return refused("status 407");
                }
                if !(200..300).contains(&head.status) {
                    return refused(&format!("status {}", head.status));
                }
                self.input.drain(..end + 4);
                Ok(true)
            }
            Step::SocksHello(proxy) => {
                let [version, method, ..] = self.input[..] else {
                    return Ok(false);
                };
                if version != 5 || !matches!(method, 0 | 2) {
                    return refused("SOCKS5 sign-in was refused");
                }
                let login = (method == 2).then(|| Step::SocksLogin(proxy.clone()));
                self.input.drain(..2);
                if let Some(login) = login {
                    self.steps.insert(1, login);
                }
                Ok(true)
            }
            Step::SocksLogin(_) => {
                let [_, status, ..] = self.input[..] else {
                    return Ok(false);
                };
                if status != 0 {
                    return refused("SOCKS5 password was refused");
                }
                self.input.drain(..2);
                Ok(true)
            }
            Step::SocksConnect(..) => {
                let [_, status, _, kind, first, ..] = self.input[..] else {
                    return Ok(false);
                };
                if status != 0 {
                    return refused(&format!("SOCKS5 error {status}"));
                }
                let length = 6 + match kind {
                    1 => 4,
                    4 => 16,
                    _ => 1 + usize::from(first),
                };
                if self.input.len() < length {
                    return Ok(false);
                }
                self.input.drain(..length);
                Ok(true)
            }
        }
    }

    /// Reports whether the server chose HTTP/2.
    pub(crate) fn is_http2(&self) -> bool {
        self.sessions.last().is_some_and(Session::is_http2)
    }

    /// Returns the details of the innermost encryption.
    pub(crate) fn tls(&self) -> Option<TlsInfo> {
        self.sessions.last().map(Session::info)
    }
}
