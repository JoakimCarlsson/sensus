//! Values of pages on their way from the browser to clients.

use crate::failure::{Answer, Failure, fail};
use json::{Json, object};

/// Turns a copy of the browser into the form of WebDriver BiDi: nodes get names
/// that hold in all sessions, and objects names that hold in this copy.
pub fn tidy(value: &mut Json) {
    name_nodes(value);
    let mut names = Vec::new();
    name_objects(value, &mut names);
}

/// Gives nodes names.
fn name_nodes(value: &mut Json) {
    match value {
        Json::Array(items) => items.iter_mut().for_each(name_nodes),
        Json::Object(members) => {
            let find = |name: &str| members.iter().position(|(known, _)| known == name);
            let (kind, content) = (find("type"), find("value"));
            if let (Some(kind), Some(at)) = (kind, content)
                && members[kind].1.as_str() == Some("node")
                && let (_, Json::Object(own)) = &mut members[at]
            {
                let mut take = |name: &str| {
                    let at = own.iter().position(|(known, _)| known == name)?;
                    Some(own.remove(at).1)
                };
                let number = take("backendNodeId").and_then(|number| number.as_i64());
                let (frame, loader) = (take("frameId"), take("loaderId"));
                for (name, value) in own.iter_mut() {
                    if name == "namespaceURI" && value.as_str() == Some("") {
                        *value = Json::Null;
                    }
                }
                let text = |part: &Option<Json>| {
                    let text = part.as_ref().and_then(Json::as_str);
                    text.unwrap_or("UNKNOWN").to_owned()
                };
                let name = format!(
                    "f.{}.d.{}.e.{}",
                    text(&frame),
                    text(&loader),
                    number.unwrap_or(0)
                );
                members.push(("sharedId".to_owned(), name.into()));
            } else if let Some(kind) = kind
                && members[kind].1.as_str() == Some("platformobject")
            {
                members[kind].1 = "object".into();
            }
            for (_, value) in members {
                name_nodes(value);
            }
        }
        _ => {}
    }
}

/// Gives objects that are there more than once names.
fn name_objects(value: &mut Json, names: &mut Vec<(i64, String)>) {
    match value {
        Json::Array(items) => {
            for item in items {
                name_objects(item, names);
            }
        }
        Json::Object(members) => {
            for (name, value) in members {
                if name == "weakLocalObjectReference" {
                    let number = value.as_i64().unwrap_or(0);
                    let known = names.iter().find(|(known, _)| *known == number);
                    let known = known.map(|(_, name)| name.clone());
                    let known = known.unwrap_or_else(|| {
                        let made = web::random::uuid();
                        names.push((number, made.clone()));
                        made
                    });
                    *value = known.into();
                    "internalId".clone_into(name);
                } else {
                    name_objects(value, names);
                }
            }
        }
        _ => {}
    }
}

/// Returns the copy in what the browser says about a value.
pub fn copied(shown: &Json) -> Json {
    let mut value = shown.get("deepSerializedValue").clone();
    tidy(&mut value);
    if let Some(handle) = shown.get("objectId").as_str() {
        value.set("handle", handle);
    }
    value
}

/// Describes an error of a program.
pub fn show_exception(details: &Json) -> Json {
    let frames = details.get("stackTrace").get("callFrames").items().iter();
    let frames = frames.map(show_call);
    let message = details.get("message").as_str();
    let text = message.filter(|text| !text.is_empty());
    let text = text.or(details.get("text").as_str()).unwrap_or("");
    object! {
        "columnNumber": details.get("columnNumber").clone(),
        "exception": copied(details.get("exception")),
        "lineNumber": details.get("lineNumber").clone(),
        "stackTrace": object! { "callFrames": Json::Array(frames.collect()) },
        "text": text,
    }
}

/// Describes where a function was called.
pub fn show_call(frame: &Json) -> Json {
    object! {
        "columnNumber": frame.get("columnNumber").clone(),
        "functionName": frame.get("functionName").clone(),
        "lineNumber": frame.get("lineNumber").clone(),
        "url": frame.get("url").clone(),
    }
}

/// Returns the answer to a command that ran a program of a client.
pub fn show_result(answer: &Json) -> Json {
    let realm = answer.get("uniqueContextId").clone();
    let details = answer.get("exceptionDetails");
    match details {
        Json::Null => object! {
            "type": "success", "realm": realm, "result": copied(answer.get("result")),
        },
        details => object! {
            "type": "exception", "realm": realm, "exceptionDetails": show_exception(details),
        },
    }
}

/// Returns what a function of the driver returned, or the failure it threw,
/// whose message begins with a code.
pub fn read_atom(answer: Answer) -> Answer {
    let answer = answer?;
    let details = answer.get("exceptionDetails");
    if details.is_null() {
        return Ok(answer.get("result").get("value").clone());
    }
    let message = details.get("message").as_str().unwrap_or("");
    let message = message.strip_prefix("Error: ").unwrap_or(message);
    let failure = Failure::from(devtools::message::Failure {
        code: 0,
        message: message.to_owned(),
    });
    match failure.code {
        "unknown error" => fail("javascript error", failure.message),
        _ => Err(failure),
    }
}
