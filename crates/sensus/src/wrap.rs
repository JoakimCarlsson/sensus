//! How results are handed over.

use job::{Content, Done, Failure, Output, Wrap};
use json::{Json, object};
use net::websocket::to_base64;

/// Returns the results of several outputs by name.
fn all(done: Vec<(Output, Content)>) -> Json {
    let members = done.into_iter();
    let members = members.map(|(output, content)| (output.name().to_owned(), content.into_json()));
    Json::Object(members.collect())
}

/// Returns the type and the bytes of a result as it is.
pub fn plain(output: Option<Output>, done: Done) -> (&'static str, Vec<u8>) {
    let mut contents = done.contents;
    match output.and_then(|_| contents.pop()) {
        Some((_, content)) => (content.kind(), content.into_bytes()),
        None => ("application/json", all(contents).to_string().into_bytes()),
    }
}

/// Returns a result with what is known about the page.
pub fn envelope(output: Option<Output>, done: Done, how: &Wrap, number: u64) -> Json {
    let mut made = object! {
        "url": done.url.clone(),
        "status": done.status,
        "title": done.title.clone(),
    };
    let notes: Vec<Json> = done.notes.iter().map(|note| Json::from(*note)).collect();
    let timings = done.timings.clone();
    let mut contents = done.contents;
    match output.and_then(|_| contents.pop()) {
        Some((_, content)) => {
            made.set("content_type", content.kind());
            match content {
                Content::Text(_, text) => made.set("content", text),
                Content::Json(json) => made.set("data", json),
                Content::File(_, bytes) => made.set("base64", to_base64(&bytes)),
                Content::Picture(_, bytes, width, height) => {
                    made.set("width", width);
                    made.set("height", height);
                    made.set("base64", to_base64(&bytes));
                }
            }
        }
        None => {
            made.set("content_type", "application/json");
            made.set("data", all(contents));
        }
    }
    made.set("notes", Json::Array(notes));
    if how.has_timings {
        let timings = timings.into_iter();
        let timings =
            timings.map(|(name, time)| (name.to_owned(), (time.as_micros() as f64).into()));
        made.set("timings", Json::Object(timings.collect()));
    }
    made.set("request_id", number.to_string());
    made
}

/// Describes a failure.
pub fn failure(failure: &Failure, number: u64) -> Json {
    object! {
        "error": object! { "code": failure.code, "message": failure.message.clone() },
        "request_id": number.to_string(),
    }
}
