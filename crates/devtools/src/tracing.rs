//! The `Tracing` domain: what went on in a stretch of time, as trace events.

use crate::agent::{Agent, Session};
use crate::capture;
use crate::message::{Answer, fail, nothing, timestamp, unknown};
use json::{Json, object};
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};

/// The category of pictures of the page.
const SCREENSHOTS: &str = "disabled-by-default-devtools.screenshot";

/// Whether some page records a trace; a browser records one at a time.
static IS_RECORDING: AtomicBool = AtomicBool::new(false);

/// What a trace that records asks for.
struct Recording {
    /// When it started, in seconds.
    since: f64,
    /// The categories that are asked for.
    included: Vec<String>,
    /// Those that are not.
    excluded: Vec<String>,
}

impl Recording {
    /// Reports whether events of a category are asked for.
    fn wants(&self, category: &str) -> bool {
        let names = |list: &[String]| list.iter().any(|one| one == category);
        if names(&self.included) {
            return true;
        }
        !names(&self.excluded)
            && !self.excluded.iter().any(|one| one == "*")
            && !category.starts_with("disabled-by-default-")
    }
}

/// The trace of a page.
#[derive(Default)]
pub struct Tracing {
    /// What records, if anything does.
    recording: RefCell<Option<Recording>>,
}

impl Drop for Tracing {
    /// Lets others record once a page that did is gone.
    fn drop(&mut self) {
        if self.recording.get_mut().is_some() {
            IS_RECORDING.store(false, Ordering::Release);
        }
    }
}

/// Returns the categories of a list of a configuration.
fn categories(list: &Json) -> Vec<String> {
    let names = list.items().iter().filter_map(Json::as_str);
    names.map(str::to_owned).collect()
}

/// Returns the events of a stretch of time that ends now.
fn events(agent: &Agent, recording: &Recording) -> Vec<Json> {
    let process = std::process::id();
    let thread = agent.engine + 1;
    let start = (recording.since * 1e6) as u64;
    let length = ((timestamp() - recording.since).max(0.0) * 1e6) as u64;
    let event = |category: &str, name: &str, phase: &str, args: Json| {
        object! {
            "pid": process,
            "tid": thread,
            "ts": start,
            "ph": phase,
            "cat": category,
            "name": name,
            "args": args,
        }
    };
    let mut events = vec![
        event(
            "__metadata",
            "process_name",
            "M",
            object! { "name": "Renderer" },
        ),
        event(
            "__metadata",
            "thread_name",
            "M",
            object! { "name": "CrRendererMain" },
        ),
    ];
    if recording.wants("toplevel") {
        let mut task = event("toplevel", "RunTask", "X", object! {});
        task.set("dur", length);
        events.push(task);
    }
    let category = "disabled-by-default-devtools.timeline";
    if recording.wants(category) {
        let data = object! { "frameTreeNodeId": thread, "persistentIds": true };
        let args = object! { "data": data };
        events.push(event(category, "TracingStartedInBrowser", "I", args));
    }
    events
}

/// Returns the event with a picture of the page as it is when the trace ends.
fn screenshot(agent: &Agent, session: &Session) -> Option<Json> {
    let params = object! { "format": "jpeg", "quality": 50 };
    let taken = capture::screenshot(agent, session, &params).ok()?;
    let data = taken.get("data").as_str()?.to_owned();
    Some(object! {
        "pid": std::process::id(),
        "tid": agent.engine + 1,
        "ts": (timestamp() * 1e6) as u64,
        "ph": "O",
        "cat": SCREENSHOTS,
        "name": "Screenshot",
        "args": object! { "snapshot": data },
    })
}

/// Runs a command of the `Tracing` domain.
pub fn run(agent: &Agent, session: &Session, name: &str, params: &Json) -> Answer {
    match name {
        "start" => {
            if IS_RECORDING.swap(true, Ordering::AcqRel) {
                return fail("Tracing has already been started (possibly in another tab).");
            }
            let config = params.get("traceConfig");
            let mut included = categories(config.get("includedCategories"));
            let mut excluded = categories(config.get("excludedCategories"));
            for one in params.get("categories").as_str().unwrap_or("").split(',') {
                match one.strip_prefix('-') {
                    Some(left_out) => excluded.push(left_out.to_owned()),
                    None if !one.is_empty() => included.push(one.to_owned()),
                    None => {}
                }
            }
            *agent.tracing.recording.borrow_mut() = Some(Recording {
                since: timestamp(),
                included,
                excluded,
            });
            Ok(nothing())
        }
        "end" => {
            let Some(recording) = agent.tracing.recording.borrow_mut().take() else {
                return fail("Tracing is not started");
            };
            IS_RECORDING.store(false, Ordering::Release);
            let mut events = events(agent, &recording);
            if recording.wants(SCREENSHOTS) {
                events.extend(screenshot(agent, session));
            }
            let metadata = object! { "trace-config": recording.included.join(",") };
            let trace = object! {
                "traceEvents": Json::Array(events),
                "metadata": metadata,
            };
            let handle = agent.open_stream(trace.to_string().into_bytes());
            let done = object! { "dataLossOccurred": false, "stream": handle };
            session.send("Tracing.tracingComplete", done);
            Ok(nothing())
        }
        "getCategories" => {
            let known = [
                "toplevel",
                "devtools.timeline",
                "disabled-by-default-devtools.timeline",
            ];
            let known = known.into_iter().map(Json::from).collect();
            Ok(object! { "categories": Json::Array(known) })
        }
        _ => unknown(&format!("Tracing.{name}")),
    }
}
