//! Why commands fail, in the words of WebDriver.

use json::Json;

/// The codes of failures with their status over HTTP.
const CODES: &[(&str, u16)] = &[
    ("detached shadow root", 404),
    ("element click intercepted", 400),
    ("element not interactable", 400),
    ("insecure certificate", 400),
    ("invalid argument", 400),
    ("invalid cookie domain", 400),
    ("invalid element state", 400),
    ("invalid selector", 400),
    ("invalid session id", 404),
    ("invalid web extension", 400),
    ("javascript error", 500),
    ("move target out of bounds", 500),
    ("no such alert", 404),
    ("no such client window", 404),
    ("no such cookie", 404),
    ("no such element", 404),
    ("no such frame", 404),
    ("no such handle", 404),
    ("no such history entry", 404),
    ("no such intercept", 404),
    ("no such network collector", 404),
    ("no such network data", 404),
    ("no such node", 404),
    ("no such request", 404),
    ("no such script", 404),
    ("no such shadow root", 404),
    ("no such user context", 404),
    ("no such web extension", 404),
    ("no such window", 404),
    ("script timeout", 500),
    ("session not created", 500),
    ("stale element reference", 404),
    ("timeout", 500),
    ("unable to capture screen", 500),
    ("unable to close browser", 500),
    ("unable to set cookie", 500),
    ("unable to set file input", 500),
    ("underspecified storage partition", 500),
    ("unexpected alert open", 500),
    ("unknown command", 404),
    ("unknown error", 500),
    ("unknown method", 405),
    ("unsupported operation", 500),
];

/// Why a command failed.
#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    /// The code.
    pub code: &'static str,
    /// What is wrong.
    pub message: String,
    /// More about it.
    pub data: Json,
}

/// What a command returns.
pub type Answer = Result<Json, Failure>;

impl Failure {
    /// Makes a failure with a code.
    pub fn new(code: &'static str, message: impl Into<String>) -> Failure {
        Failure {
            code,
            message: message.into(),
            data: Json::Null,
        }
    }

    /// Returns the status over HTTP.
    pub fn status(&self) -> u16 {
        let known = CODES.iter().find(|(code, _)| *code == self.code);
        known.map_or(500, |(_, status)| *status)
    }
}

/// Fails with a code.
pub fn fail<T>(code: &'static str, message: impl Into<String>) -> Result<T, Failure> {
    Err(Failure::new(code, message))
}

/// Fails because an argument makes no sense.
pub fn invalid<T>(message: impl Into<String>) -> Result<T, Failure> {
    fail("invalid argument", message)
}

/// What the browser says, with the code that stands for it.
const KNOWN: &[(&str, &str)] = &[
    ("Could not find object with given id", "no such handle"),
    ("No dialog is showing", "no such alert"),
    ("Failed to find browser context", "no such user context"),
    ("Failed to find context with id", "no such user context"),
    ("Browser context not found", "no such user context"),
    ("No frame for given id found", "no such frame"),
];

impl From<devtools::message::Failure> for Failure {
    fn from(failure: devtools::message::Failure) -> Failure {
        let message = failure.message;
        if let Some((start, rest)) = message.split_once(": ")
            && let Some((code, _)) = CODES.iter().find(|(code, _)| *code == start)
        {
            return Failure::new(code, rest);
        }
        let known = KNOWN.iter().find(|(text, _)| message.starts_with(text));
        Failure::new(known.map_or("unknown error", |(_, code)| code), message)
    }
}
