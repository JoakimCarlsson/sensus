//! What clients are told about how a page does and what is wrong with it: the
//! `Performance` domain and the issues of the `Audits` domain.

use crate::agent::{Agent, Session, Topic};
use crate::message::{Answer, nothing, timestamp, unknown};
use dom::NodeRef;
use json::{Json, object};
use std::rc::Rc;
use web::watch::Violation;

/// Runs a command of the `Performance` domain.
pub fn run(agent: &Agent, session: &Rc<Session>, name: &str) -> Answer {
    match name {
        "enable" | "disable" => {
            session.follow(Topic::Performance, name == "enable");
            Ok(nothing())
        }
        "setTimeDomain" => Ok(nothing()),
        "getMetrics" => Ok(object! { "metrics": metrics(agent) }),
        _ => unknown(&format!("Performance.{name}")),
    }
}

/// Returns how many nodes a node and all below it are.
fn count(node: NodeRef) -> usize {
    1 + node.children().map(count).sum::<usize>()
}

/// Lists the measurements of a page. Those that are not taken are zero.
pub fn metrics(agent: &Agent) -> Json {
    let web = agent.web();
    let nodes = web
        .main_window()
        .and_then(|window| web.scope_of(window))
        .map_or(0, |scope| count(scope.document()));
    let frames = agent.kept.frames.borrow().len();
    let heap = web.heap.stats().bytes as f64;
    let now = timestamp();
    let values = [
        ("Timestamp", now),
        ("Documents", frames as f64),
        ("Frames", frames as f64),
        ("JSEventListeners", 0.0),
        ("Nodes", nodes as f64),
        ("LayoutCount", 0.0),
        ("RecalcStyleCount", 0.0),
        ("LayoutDuration", 0.0),
        ("RecalcStyleDuration", 0.0),
        ("ScriptDuration", 0.0),
        ("TaskDuration", 0.0),
        ("JSHeapUsedSize", heap),
        ("JSHeapTotalSize", heap),
        ("DomContentLoaded", 0.0),
        ("NavigationStart", 0.0),
    ];
    let shown = values.into_iter();
    let shown = shown.map(|(name, value)| object! { "name": name, "value": value });
    Json::Array(shown.collect())
}

/// Describes the issue of something a policy forbade.
pub fn show_violation(violation: &Violation) -> Json {
    let kind = match violation.blocked.as_str() {
        "inline" => "kInlineViolation",
        "eval" => "kEvalViolation",
        _ => "kURLViolation",
    };
    let mut details = object! {
        "violatedDirective": violation.directive.clone(),
        "isReportOnly": violation.is_reported_only,
        "contentSecurityPolicyViolationType": kind,
    };
    if kind == "kURLViolation" {
        details.set("blockedURL", violation.blocked.clone());
    }
    object! {
        "issue": object! {
            "code": "ContentSecurityPolicyIssue",
            "details": object! { "contentSecurityPolicyIssueDetails": details },
        },
    }
}
