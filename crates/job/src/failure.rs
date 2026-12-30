//! Why a command fails.

use std::fmt;

/// A failure with a code for programs and a message for people.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    /// The code, such as `bad_url`.
    pub code: &'static str,
    /// What went wrong.
    pub message: String,
}

/// The codes there are.
const CODES: &[&str] = &[
    "bad_request",
    "bad_url",
    "blocked",
    "busy",
    "connect_failed",
    "dns_failed",
    "io",
    "load_failed",
    "no_such_element",
    "protocol_error",
    "proxy_failed",
    "script_error",
    "timeout",
    "tls_failed",
    "too_large",
    "unsupported",
];

impl Failure {
    /// Creates a failure.
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Failure {
            code,
            message: message.into(),
        }
    }

    /// Creates a failure from what another process says about it.
    pub fn named(code: &str, message: String) -> Self {
        let known = CODES.iter().find(|known| **known == code);
        Failure::new(known.copied().unwrap_or("internal"), message)
    }

    /// Creates a failure for a file that cannot be read or written.
    pub fn io(error: &std::io::Error) -> Self {
        Failure::new("io", error.to_string())
    }

    /// Returns the exit code of the program.
    pub fn exit_code(&self) -> u8 {
        match self.code {
            "bad_request" | "bad_url" => 2,
            "io" => 3,
            "timeout" => 5,
            "no_such_element" | "script_error" | "unsupported" | "internal" => 6,
            _ => 4,
        }
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl From<net::Error> for Failure {
    fn from(error: net::Error) -> Self {
        let code = match &error {
            net::Error::Lookup => "dns_failed",
            net::Error::Refused | net::Error::Unreachable | net::Error::Reset => "connect_failed",
            net::Error::TimedOut => "timeout",
            net::Error::Tls(_) | net::Error::Certificate(_) => "tls_failed",
            net::Error::Proxy(_) => "proxy_failed",
            net::Error::Blocked => "blocked",
            net::Error::Protocol("body too large") => "too_large",
            net::Error::Protocol(_)
            | net::Error::Empty
            | net::Error::Incomplete
            | net::Error::Aborted => "protocol_error",
        };
        Failure::new(code, error.to_string())
    }
}

impl Failure {
    /// Creates a failure from the name Chrome gives an error of the network.
    pub fn from_name(name: &str, address: &str) -> Self {
        let has = |parts: &[&str]| parts.iter().any(|part| name.contains(part));
        let code = if has(&["NAME_NOT_RESOLVED"]) {
            "dns_failed"
        } else if has(&["TIMED_OUT"]) {
            "timeout"
        } else if has(&["CERT", "SSL"]) {
            "tls_failed"
        } else if has(&["PROXY", "TUNNEL"]) {
            "proxy_failed"
        } else if has(&["CONNECTION", "ADDRESS"]) {
            "connect_failed"
        } else {
            "load_failed"
        };
        Failure::new(code, format!("{address}: {name}"))
    }
}
