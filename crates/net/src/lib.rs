//! The network client: connections, HTTP/1.1, HTTP/2, TLS, proxies and
//! cookies. All traffic runs on one thread that waits for sockets.

mod client;
mod coding;
mod connection;
mod cookie;
mod date;
mod headers;
mod hpack;
mod hsts;
mod http1;
mod http2;
mod proxy;
mod sys;
mod tls;
pub mod websocket;

pub use client::HTTP1_ONLY;
pub use client::{Client, Config, Handle};
pub use coding::{ACCEPT_ENCODING, decode_body};
pub use cookie::{Cookie, Jar, Partition, SameSite, SiteContext};
pub use date::{format_date, parse_date};
pub use headers::Headers;
pub use proxy::{Proxy, ProxyKind};
pub use sys::{Interest, Poller, Readiness, Waker};
pub use tls::{KeyHash, TlsInfo};

use std::fmt;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;
use url::Url;

/// A request as it goes on the wire.
#[derive(Clone, Debug)]
pub struct Request {
    /// The method, in the case it is sent.
    pub method: String,
    /// The address.
    pub url: Url,
    /// Headers besides `Host` and `Content-Length`.
    pub headers: Headers,
    /// The body.
    pub body: Arc<[u8]>,
    /// The proxy to go through.
    pub proxy: Option<Arc<Proxy>>,
    /// Whether certificates are accepted without a check.
    pub insecure: bool,
    /// Whether addresses of private networks may be used.
    pub private: bool,
    /// Whether the connection should switch to another protocol, as for web
    /// sockets.
    pub upgrade: bool,
    /// Requests with different partitions never share a connection.
    pub partition: u64,
    /// Requests with higher urgency go first.
    pub urgency: u8,
    /// When to give up.
    pub deadline: Option<Instant>,
    /// How many bytes of the body may come before [`Handle::took`] tells that
    /// they were of use, or nothing if there is no such limit.
    pub most_ahead: Option<usize>,
}

impl Request {
    /// Creates a request without headers or body.
    pub fn new(method: &str, url: Url) -> Self {
        Request {
            method: method.to_owned(),
            url,
            headers: Headers::default(),
            body: Arc::from([]),
            proxy: None,
            insecure: false,
            private: true,
            upgrade: false,
            partition: 0,
            urgency: 0,
            deadline: None,
            most_ahead: None,
        }
    }
}

/// The version of HTTP a response came with.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Version {
    /// HTTP/1.0
    Http10,
    /// HTTP/1.1
    Http11,
    /// HTTP/2
    Http2,
}

/// When the phases of a request happened.
#[derive(Clone, Copy, Debug)]
pub struct Timing {
    /// The request was handed over.
    pub queued: Instant,
    /// The name lookup began and ended, for a new connection.
    pub lookup: Option<(Instant, Instant)>,
    /// Connecting began and ended, for a new connection.
    pub connect: Option<(Instant, Instant)>,
    /// The TLS handshake began.
    pub secure: Option<Instant>,
    /// The request was written.
    pub sent: Instant,
    /// The first response came that was not the last, such as early hints.
    pub interim: Option<Instant>,
    /// The first byte of the response came.
    pub answered: Instant,
}

/// The end of a response.
#[derive(Clone, Copy, Debug)]
pub struct Ending {
    /// How many bytes came besides the content and the headers.
    pub framing: usize,
    /// When it came.
    pub at: Instant,
}

impl Ending {
    /// Makes one that comes now.
    pub fn now(framing: usize) -> Ending {
        Ending {
            framing,
            at: Instant::now(),
        }
    }
}

/// The start of a response.
#[derive(Clone, Debug)]
pub struct Head {
    /// The status code.
    pub status: u16,
    /// The text after the status code.
    pub reason: String,
    /// The headers.
    pub headers: Headers,
    /// The version of HTTP.
    pub version: Version,
    /// The address of the server or proxy.
    pub remote: Option<SocketAddr>,
    /// Number of the connection, and whether it was used before.
    pub connection: (u64, bool),
    /// Details of an encrypted connection.
    pub tls: Option<Arc<TlsInfo>>,
    /// When things happened.
    pub timing: Option<Timing>,
    /// Bytes the status line and headers took.
    pub size: usize,
}

/// What happens to a request.
#[derive(Debug)]
pub enum Event {
    /// The response began.
    Head(Box<Head>),
    /// A part of the body came, as it was sent.
    Data(Vec<u8>),
    /// The response is complete.
    End(Ending),
    /// The request failed; nothing follows.
    Failed(Error),
}

/// Why a request failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The host name has no address.
    Lookup,
    /// Nobody accepts connections there.
    Refused,
    /// The host cannot be reached.
    Unreachable,
    /// It took too long.
    TimedOut,
    /// The certificate or handshake is bad.
    Tls(String),
    /// The certificate is not trusted.
    Certificate(String),
    /// The proxy refused or failed.
    Proxy(String),
    /// The server broke the protocol.
    Protocol(&'static str),
    /// The connection ended without a response.
    Empty,
    /// The connection ended early.
    Reset,
    /// The response ended before all of its body came.
    Incomplete,
    /// The address may not be used.
    Blocked,
    /// The request was cancelled.
    Aborted,
}

impl Error {
    /// Returns the name Chrome gives this error.
    pub fn name(&self) -> &'static str {
        match self {
            Error::Lookup => "net::ERR_NAME_NOT_RESOLVED",
            Error::Refused => "net::ERR_CONNECTION_REFUSED",
            Error::Unreachable => "net::ERR_ADDRESS_UNREACHABLE",
            Error::TimedOut => "net::ERR_TIMED_OUT",
            Error::Tls(_) => "net::ERR_SSL_PROTOCOL_ERROR",
            Error::Certificate(text) if text.contains("Expired") => "net::ERR_CERT_DATE_INVALID",
            Error::Certificate(text) if text.contains("NotValidForName") => {
                "net::ERR_CERT_COMMON_NAME_INVALID"
            }
            Error::Certificate(_) => "net::ERR_CERT_AUTHORITY_INVALID",
            Error::Proxy(text) if text.starts_with("SOCKS5 error") => {
                "net::ERR_SOCKS_CONNECTION_FAILED"
            }
            Error::Proxy(_) => "net::ERR_TUNNEL_CONNECTION_FAILED",
            Error::Protocol(_) => "net::ERR_INVALID_HTTP_RESPONSE",
            Error::Empty => "net::ERR_EMPTY_RESPONSE",
            Error::Reset => "net::ERR_CONNECTION_RESET",
            Error::Incomplete => "net::ERR_INCOMPLETE_CHUNKED_ENCODING",
            Error::Blocked => "net::ERR_ADDRESS_UNREACHABLE",
            Error::Aborted => "net::ERR_ABORTED",
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Tls(text) | Error::Certificate(text) | Error::Proxy(text) => {
                write!(f, "{} ({text})", self.name())
            }
            Error::Protocol(text) => write!(f, "{} ({text})", self.name()),
            _ => f.write_str(self.name()),
        }
    }
}

impl std::error::Error for Error {}

#[cfg(test)]
mod tests;
