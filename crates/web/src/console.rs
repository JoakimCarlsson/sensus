//! The console.

use crate::bind::{Class, call};
use crate::web::Web;
use js::value::{Result, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Instant;
use time::clock;

/// What a page counts and measures with the console, by label.
#[derive(Default)]
pub struct Counters {
    /// How often something happened.
    counts: RefCell<HashMap<String, u32>>,
    /// When something started.
    timers: RefCell<HashMap<String, Instant>>,
}

/// Writes to the console.
fn log(web: &Web, level: &str, args: &[Value]) -> Result {
    let parts: Vec<String> = args
        .iter()
        .map(|value| match value.as_string() {
            Some(text) => text.to_string(),
            None => web.show(*value),
        })
        .collect();
    web.client.console(level, &parts.join(" "));
    web.tell(|watcher| watcher.logged(web, level, args));
    Ok(Value::UNDEFINED)
}

/// Returns the label a program gave.
fn label(web: &Web, args: &[Value]) -> String {
    match args.first() {
        Some(own) if !own.is_undefined() => web.string(*own),
        _ => "default".to_owned(),
    }
}

/// Writes a warning.
pub fn warn(web: &Web, text: &str) -> Result {
    log(web, "warning", &[web.text(text)])
}

/// Writes how long ago something started.
fn show_timer(web: &Web, args: &[Value], is_over: bool) -> Result {
    let label = label(web, args);
    let timers = &web.scope().counters.timers;
    let started = match is_over {
        true => timers.borrow_mut().remove(&label),
        false => timers.borrow().get(&label).copied(),
    };
    let Some(started) = started else {
        return warn(web, &format!("Timer '{label}' does not exist"));
    };
    let time = clock::since(started).as_secs_f64() * 1000.0;
    let mut list = vec![web.text(&format!("{label}: {time} ms"))];
    list.extend(args.iter().skip(1).copied());
    log(web, if is_over { "timeEnd" } else { "log" }, &list)
}

/// The members.
pub const CLASSES: &[Class] = &[(
    "console",
    &[
        call("log", |web, _, args| log(web, "log", args)),
        call("info", |web, _, args| log(web, "info", args)),
        call("debug", |web, _, args| log(web, "debug", args)),
        call("warn", |web, _, args| log(web, "warning", args)),
        call("error", |web, _, args| log(web, "error", args)),
        call("trace", |web, _, args| log(web, "trace", args)),
        call("dir", |web, _, args| {
            let args = match args {
                [first, last] if last.is_undefined() => std::slice::from_ref(first),
                args => args,
            };
            log(web, "dir", args)
        }),
        call("dirxml", |web, _, args| log(web, "dirxml", args)),
        call("table", |web, _, args| {
            let has_columns = args
                .get(1)
                .is_some_and(|columns| *columns != Value::UNDEFINED);
            log(
                web,
                "table",
                &args[..args.len().min(1 + usize::from(has_columns))],
            )
        }),
        call("group", |web, _, args| log(web, "startGroup", args)),
        call("groupCollapsed", |web, _, args| {
            log(web, "startGroupCollapsed", args)
        }),
        call("groupEnd", |web, _, _| log(web, "endGroup", &[])),
        call("clear", |web, _, _| log(web, "clear", &[])),
        call("assert", |web, _, args| {
            if args[0] == Value::TRUE {
                return Ok(Value::UNDEFINED);
            }
            match args.len() {
                0 | 1 => log(web, "assert", &[web.text("console.assert")]),
                _ => log(web, "assert", &args[1..]),
            }
        }),
        call("count", |web, _, args| {
            let label = label(web, args);
            let count = {
                let mut counts = web.scope().counters.counts.borrow_mut();
                let count = counts.entry(label.clone()).or_default();
                *count += 1;
                *count
            };
            log(web, "count", &[web.text(&format!("{label}: {count}"))])
        }),
        call("countReset", |web, _, args| {
            let label = label(web, args);
            let mut counts = web.scope().counters.counts.borrow_mut();
            let known = counts.remove(&label);
            drop(counts);
            match known {
                Some(_) => Ok(Value::UNDEFINED),
                None => warn(web, &format!("Count for '{label}' does not exist")),
            }
        }),
        call("time", |web, _, args| {
            let label = label(web, args);
            let mut timers = web.scope().counters.timers.borrow_mut();
            let is_new = !timers.contains_key(&label);
            timers.entry(label.clone()).or_insert_with(clock::now);
            drop(timers);
            match is_new {
                true => Ok(Value::UNDEFINED),
                false => warn(web, &format!("Timer '{label}' already exists")),
            }
        }),
        call("timeStamp", |web, _, args| {
            let label = label(web, args);
            web.tell(|watcher| watcher.logged(web, "timeStamp", &[web.text(&label)]));
            Ok(Value::UNDEFINED)
        }),
        call("timeLog", |web, _, args| show_timer(web, args, false)),
        call("timeEnd", |web, _, args| show_timer(web, args, true)),
    ],
)];
