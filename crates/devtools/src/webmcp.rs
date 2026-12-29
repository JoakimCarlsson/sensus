//! The tools documents offer to agents: the `WebMCP` domain.

use crate::agent::{Agent, Session, Topic};
use crate::message::{Answer, fail, nothing, text, unknown};
use crate::remote::{self, Look};
use dom::NodeRef;
use gc::Gc;
use js::value::Value;
use js::vm::Realm;
use json::{Json, object};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};
use web::model_context::{
    Listed, Progress, cancel, invoke, is_enabled, listed, progress, undescribed,
};

/// How long a change waits before clients are told, so that the answer to the
/// command that made it reaches them first.
const PAUSE: Duration = Duration::from_millis(20);

/// What clients know about the tools of a frame.
struct Known {
    /// The place of the frame.
    place: u32,
    /// Where its document is, to notice another one.
    document: usize,
    /// The identifiers of the tools.
    names: Vec<String>,
    /// What the tools are called, in the same order.
    titles: Vec<String>,
    /// The forms that were found to lack a description.
    forms: Vec<u32>,
}

/// What clients know about tools.
#[derive(Default)]
pub struct Tools {
    /// The frames.
    known: RefCell<Vec<Known>>,
    /// Since when something waits to be told.
    since: Cell<Option<Instant>>,
}

/// Describes a tool.
fn show_tool(agent: &Agent, place: u32, tool: &Listed) -> Json {
    let mut shown = object! {
        "name": tool.name.clone(),
        "description": tool.description.clone(),
        "frameId": agent.frame_id(place),
        "toolId": tool.id.clone(),
    };
    let schemas = [
        ("inputSchema", &tool.schema),
        ("outputSchema", &tool.output),
    ];
    for (member, schema) in schemas {
        let schema = schema.as_deref().and_then(|text| Json::parse(text).ok());
        if let Some(schema) = schema {
            shown.set(member, schema);
        }
    }
    if let Some((read_only, untrusted, automatic)) = tool.hints {
        let hints = object! {
            "readOnly": read_only,
            "untrustedContent": untrusted,
            "autosubmit": automatic,
        };
        shown.set("annotations", hints);
    }
    if let Some(form) = tool.form {
        shown.set("backendNodeId", agent.number_of(form));
    }
    if !tool.spots.is_empty() {
        shown.set("stackTrace", crate::runtime::stack(&tool.spots));
    }
    shown
}

impl Agent {
    /// Tells clients which tools came or went, and about forms that name a tool
    /// but do not say what it does. Returns how long to wait until the next
    /// look, at most `wait`.
    pub fn settle_tools(&self, wait: Duration) -> Duration {
        if !is_enabled() {
            return wait;
        }
        let places: Vec<u32> = {
            let frames = self.kept.frames.borrow();
            frames.iter().map(|frame| frame.place).collect()
        };
        let mut is_waiting = false;
        for place in places {
            let followed = !self.listeners(place, Topic::WebMcp).is_empty()
                || !self.listeners(place, Topic::Audits).is_empty();
            let context = self.context_of(place, None).filter(|_| followed);
            let Some(Ok((window, realm))) = context.map(|id| self.context(id)) else {
                continue;
            };
            let Some(scope) = self.web().scope_of(window) else {
                continue;
            };
            let document = scope.document();
            let web = self.web();
            let Ok((tools, forms)) = web.probe(realm, || {
                Ok((listed(&web, document), undescribed(document)))
            }) else {
                continue;
            };
            let forms: Vec<u32> = forms.into_iter().map(|form| self.number_of(form)).collect();
            is_waiting |= self.tell_tools(place, document.as_ptr() as usize, &tools, forms);
            is_waiting |= self.tell_calls(place, document, realm);
        }
        if !is_waiting {
            self.tools.since.set(None);
            return wait;
        }
        wait.min(PAUSE)
    }

    /// Tells at once what waits to be told: a client that sends a new command
    /// has had the answer to the one that made the change.
    pub fn flush_tools(&self) {
        if let Some(since) = self.tools.since.get() {
            self.tools.since.set(since.checked_sub(PAUSE));
            self.settle_tools(PAUSE);
        }
    }

    /// Compares the tools of a frame with those clients know and tells them the
    /// difference. Returns whether that has to wait.
    fn tell_tools(&self, place: u32, document: usize, tools: &[Listed], forms: Vec<u32>) -> bool {
        let mut all = self.tools.known.borrow_mut();
        let at = all.iter().position(|known| known.place == place);
        let at = at.unwrap_or_else(|| {
            all.push(Known {
                place,
                document,
                names: Vec::new(),
                titles: Vec::new(),
                forms: Vec::new(),
            });
            all.len() - 1
        });
        let known = &mut all[at];
        if known.document != document {
            known.document = document;
            known.names.clear();
            known.forms.clear();
        }
        let added: Vec<&Listed> = tools
            .iter()
            .filter(|tool| !known.names.contains(&tool.id))
            .collect();
        let removed: Vec<String> = known
            .names
            .iter()
            .filter(|name| !tools.iter().any(|tool| tool.id == **name))
            .cloned()
            .collect();
        let lacking: Vec<u32> = forms
            .iter()
            .filter(|form| !known.forms.contains(form))
            .copied()
            .collect();
        if added.is_empty() && removed.is_empty() && lacking.is_empty() {
            return false;
        }
        let since = self.tools.since.get().unwrap_or_else(Instant::now);
        self.tools.since.set(Some(since));
        if since.elapsed() < PAUSE {
            return true;
        }
        for tool in &added {
            self.emit(place, Topic::WebMcp, "WebMCP.toolsAdded", || {
                object! { "tools": Json::Array(vec![show_tool(self, place, tool)]) }
            });
        }
        if !removed.is_empty() {
            self.emit(place, Topic::WebMcp, "WebMCP.toolsRemoved", || {
                let shown = removed.iter().map(|name| {
                    object! {
                        "name": name.clone(),
                        "frameId": self.frame_id(place),
                        "toolId": name.clone(),
                    }
                });
                object! { "tools": Json::Array(shown.collect()) }
            });
        }
        for form in &lacking {
            self.emit(place, Topic::Audits, "Audits.issueAdded", || {
                let details = object! {
                    "errorType": "FormModelContextMissingToolDescription",
                    "violatingNodeId": *form,
                };
                object! {
                    "issue": object! {
                        "code": "GenericIssue",
                        "details": object! { "genericIssueDetails": details },
                    },
                }
            });
        }
        known.names = tools.iter().map(|tool| tool.id.clone()).collect();
        known.titles = tools.iter().map(|tool| tool.name.clone()).collect();
        known.forms = forms;
        false
    }

    /// Tells clients how runs of the tools of a document began and ended.
    /// Returns whether that has to wait.
    fn tell_calls(&self, place: u32, document: NodeRef, realm: Gc<Realm>) -> bool {
        let listeners = self.listeners(place, Topic::WebMcp);
        let (Some(session), Some(context)) = (listeners.first(), self.context_of(place, None))
        else {
            return false;
        };
        let web = self.web();
        let is_pending = web
            .probe(realm, || Ok(!progress(&web, document, false).is_empty()))
            .unwrap_or(false);
        if !is_pending {
            return false;
        }
        let since = self.tools.since.get().unwrap_or_else(Instant::now);
        self.tools.since.set(Some(since));
        if since.elapsed() < PAUSE {
            return true;
        }
        let Ok(found) = web.probe(realm, || Ok(progress(&web, document, true))) else {
            return false;
        };
        for step in found {
            match step {
                Progress::Invoked {
                    number,
                    tool,
                    input,
                } => {
                    let name = self.tool_name(place, &tool);
                    self.emit(place, Topic::WebMcp, "WebMCP.toolInvoked", || {
                        object! {
                            "toolName": name.clone(),
                            "frameId": self.frame_id(place),
                            "invocationId": number.to_string(),
                            "input": input.clone(),
                            "toolId": tool.clone(),
                        }
                    });
                }
                Progress::Responded { number, ended } => {
                    let exception = (ended.exception != Value::UNDEFINED).then(|| {
                        let look = Look {
                            by_value: false,
                            has_preview: false,
                            group: "webmcp",
                            context,
                            session: session.number,
                            copied: None,
                        };
                        web.nested(|| {
                            web.in_realm(realm, || {
                                remote::show(&web, &self.handles, ended.exception, look)
                            })
                        })
                    });
                    let exception = exception.and_then(Result::ok);
                    self.emit(place, Topic::WebMcp, "WebMCP.toolResponded", || {
                        let mut params = object! {
                            "invocationId": number.to_string(),
                            "status": ended.status,
                        };
                        let output = ended.output.as_deref();
                        if let Some(output) = output.and_then(|text| Json::parse(text).ok()) {
                            params.set("output", output);
                        }
                        if let Some(error) = &ended.error {
                            params.set("errorText", error.clone());
                        }
                        if let Some(exception) = &exception {
                            params.set("exception", exception.clone());
                        }
                        params
                    });
                }
            }
        }
        false
    }

    /// Returns what the tool of an identifier that clients know is called.
    fn tool_name(&self, place: u32, id: &str) -> String {
        let all = self.tools.known.borrow();
        let known = all.iter().find(|known| known.place == place);
        let found = known.and_then(|known| {
            let mut pairs = known.names.iter().zip(&known.titles);
            pairs.find(|(known, _)| *known == id)
        });
        found.map_or_else(|| id.to_owned(), |(_, title)| title.clone())
    }

    /// Returns the document of a frame and the realm of its window.
    fn tool_frame(&self, place: u32) -> Option<(NodeRef, Gc<Realm>)> {
        let (window, realm) = self.context(self.context_of(place, None)?).ok()?;
        Some((self.web().scope_of(window)?.document(), realm))
    }
}

/// Runs a command of the `WebMCP` domain.
pub fn run(agent: &Agent, session: &Rc<Session>, name: &str, params: &Json) -> Answer {
    match name {
        "enable" | "disable" => {
            session.follow(Topic::WebMcp, name == "enable");
            agent.tools.known.borrow_mut().clear();
            Ok(nothing())
        }
        "invokeTool" => {
            let frame = text(params, "frameId")?;
            let tool = text(params, "toolId")?;
            let place = {
                let frames = agent.kept.frames.borrow();
                let mut places = frames.iter().map(|frame| frame.place);
                places.find(|place| agent.frame_id(*place) == frame)
            };
            let Some((document, realm)) = place.and_then(|place| agent.tool_frame(place)) else {
                return fail("Frame not found");
            };
            let web = agent.web();
            let input = params.get("input").to_string();
            let number = web.nested(|| {
                web.in_realm(realm, || {
                    let input = web.parse_json(&input).unwrap_or(Value::UNDEFINED);
                    invoke(&web, document, tool, input)
                })
            });
            match number {
                Some(number) => Ok(object! { "invocationId": number.to_string() }),
                None => fail("Tool not found"),
            }
        }
        "cancelInvocation" => {
            let number = text(params, "invocationId")?.parse().unwrap_or(0);
            let places: Vec<u32> = {
                let frames = agent.kept.frames.borrow();
                frames.iter().map(|frame| frame.place).collect()
            };
            let web = agent.web();
            let is_canceled = places.into_iter().any(|place| {
                agent.tool_frame(place).is_some_and(|(document, realm)| {
                    web.nested(|| web.in_realm(realm, || cancel(&web, document, number)))
                })
            });
            match is_canceled {
                true => Ok(nothing()),
                false => fail("Invocation not found"),
            }
        }
        _ => unknown(&format!("WebMCP.{name}")),
    }
}
