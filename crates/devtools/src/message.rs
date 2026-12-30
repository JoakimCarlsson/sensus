//! Messages of the protocol.

use json::{Json, object};
use std::sync::Arc;

/// Takes messages for a client.
pub type Sink = Arc<dyn Fn(String) + Send + Sync>;

/// Leads to a client.
#[derive(Clone)]
pub struct Line {
    /// The number of its connection.
    pub number: u32,
    /// Where messages go.
    pub send: Sink,
}

impl ipc::Pack for Line {
    fn pack(&self, out: &mut Vec<u8>) {
        self.number.pack(out);
    }

    fn unpack(input: &mut ipc::Input) -> Option<Self> {
        Some(Line {
            number: ipc::Pack::unpack(input)?,
            send: Arc::new(|_| {}),
        })
    }
}

/// Why a command failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    /// The number of the kind of failure.
    pub code: i32,
    /// What is wrong.
    pub message: String,
}

/// What a command returns.
pub type Answer = Result<Json, Failure>;

/// Fails for a reason the client can do something about.
pub fn fail<T>(message: impl Into<String>) -> Result<T, Failure> {
    Err(Failure {
        code: -32000,
        message: message.into(),
    })
}

/// Fails because a parameter is wrong.
pub fn invalid<T>(message: impl Into<String>) -> Result<T, Failure> {
    Err(Failure {
        code: -32602,
        message: message.into(),
    })
}

/// Fails because nobody knows a command.
pub fn unknown<T>(method: &str) -> Result<T, Failure> {
    Err(Failure {
        code: -32601,
        message: format!("'{method}' wasn't found"),
    })
}

/// Returns an object without members.
pub fn nothing() -> Json {
    Json::Object(Vec::new())
}

/// Writes the answer to a command. Commands of the browser itself have no
/// session.
pub fn write_answer(id: i64, answer: Answer, session: &str) -> String {
    let mut message = match answer {
        Ok(result) => object! { "id": id, "result": result },
        Err(failure) => object! {
            "id": id,
            "error": object! { "code": failure.code, "message": failure.message },
        },
    };
    if !session.is_empty() {
        message.set("sessionId", session);
    }
    message.to_string()
}

/// Writes an event.
pub fn write_event(method: &str, params: Json, session: &str) -> String {
    let mut message = object! { "method": method, "params": params };
    if !session.is_empty() {
        message.set("sessionId", session);
    }
    message.to_string()
}

/// Returns a parameter that must be a text.
///
/// # Errors
///
/// Fails when it is not there.
pub fn text<'p>(params: &'p Json, name: &str) -> Result<&'p str, Failure> {
    match params.get(name).as_str() {
        Some(text) => Ok(text),
        None => invalid(format!(
            "Invalid parameters: Failed to deserialize params.{name} - string value expected"
        )),
    }
}

/// Returns a parameter that must be a number.
///
/// # Errors
///
/// Fails when it is not there.
pub fn number(params: &Json, name: &str) -> Result<f64, Failure> {
    match params.get(name).as_f64() {
        Some(number) => Ok(number),
        None => invalid(format!(
            "Invalid parameters: Failed to deserialize params.{name} - double value expected"
        )),
    }
}

/// Reports whether a parameter is set and true.
pub fn is_set(params: &Json, name: &str) -> bool {
    params.get(name).as_bool() == Some(true)
}

/// Returns the name of a frame, which is also that of the target if it is the
/// outermost one.
pub fn frame_name(engine: u32, place: u32) -> String {
    format!("{:08X}{place:08X}5E4505B2A3E95C71", engine ^ 0x8F3A_61D2)
}

/// Returns the number of the place a frame name stands for.
pub fn place_named(engine: u32, name: &str) -> Option<u32> {
    let place = u32::from_str_radix(name.get(8..16)?, 16).ok()?;
    (frame_name(engine, place) == name).then_some(place)
}

/// Returns the name of what a request for a document loads.
pub fn loader_name(engine: u32, ticket: u32) -> String {
    format!("{:08X}{ticket:08X}10AD3E72C4B8D906", engine ^ 0x8F3A_61D2)
}

/// Returns the seconds since a fixed time in the past.
pub fn timestamp() -> f64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let start = START.get_or_init(std::time::Instant::now);
    at_instant(*start) + start.elapsed().as_secs_f64()
}

/// Returns the seconds an instant is after a fixed time in the past.
fn at_instant(_start: std::time::Instant) -> f64 {
    1000.0
}

/// Returns the seconds since 1970.
pub fn wall_time() -> f64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    now.map_or(0.0, |now| now.as_secs_f64())
}
