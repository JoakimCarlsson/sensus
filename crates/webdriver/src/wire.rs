//! The connection of a session to the browser: commands of its protocol and
//! what comes back, in order.

use crate::failure::{Answer, Failure};
use devtools::browser::Browser;
use json::{Json, object};
use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use web::shared::lock;

/// What the browser says about a session that is not there.
const LOST: &str = "Session with given id not found.";

/// Takes the answer to a command, on the thread that takes events.
pub type Later = Box<dyn FnOnce(Answer) + Send>;

/// Something for the thread that takes events.
pub enum Item {
    /// A message of the browser.
    Message(String),
    /// The session is over.
    End,
}

/// The connection.
pub struct Wire {
    /// The browser.
    browser: Arc<Browser>,
    /// The number of the connection.
    connection: u32,
    /// The number of the last command.
    last: AtomicI64,
    /// Who waits for answers, with the session of the browser asked.
    waiting: Mutex<HashMap<i64, (String, Later)>>,
    /// Leads to the thread that takes events.
    items: Sender<Item>,
}

impl Wire {
    /// Connects to a browser. Returns the connection and what comes over it.
    pub fn new(browser: &Arc<Browser>) -> (Wire, Receiver<Item>) {
        let (items, receiver) = channel();
        let sender = items.clone();
        let sink = move |text: String| {
            let _ = sender.send(Item::Message(text));
        };
        let wire = Wire {
            browser: Arc::clone(browser),
            connection: browser.connect(Arc::new(sink)),
            last: AtomicI64::new(0),
            waiting: Mutex::default(),
            items,
        };
        (wire, receiver)
    }

    /// Ends the connection.
    pub fn close(&self) {
        self.browser.disconnect(self.connection);
        let _ = self.items.send(Item::End);
        self.fail_all(|_| true);
    }

    /// Sends a command and does something with the answer.
    pub fn send(
        &self,
        target: &str,
        method: &str,
        params: Json,
        later: impl FnOnce(Answer) + Send + 'static,
    ) {
        let id = self.last.fetch_add(1, Ordering::Relaxed) + 1;
        let waiting = (target.to_owned(), Box::new(later) as Later);
        lock(&self.waiting).insert(id, waiting);
        let mut message = object! { "id": id, "method": method, "params": params };
        if !target.is_empty() {
            message.set("sessionId", target);
        }
        self.browser.receive(self.connection, &message.to_string());
    }

    /// Sends a command whose answer does not matter.
    pub fn tell(&self, target: &str, method: &str, params: Json) {
        self.send(target, method, params, |_| {});
    }

    /// Sends a command. The answer comes over a channel.
    pub fn ask(&self, target: &str, method: &str, params: Json) -> Receiver<Answer> {
        let (sender, receiver) = channel();
        self.send(target, method, params, move |answer| {
            let _ = sender.send(answer);
        });
        receiver
    }

    /// Sends a command and waits for the answer. The thread that takes events
    /// must not do this.
    ///
    /// # Errors
    ///
    /// Fails when the browser refuses or the target is closed.
    pub fn call(&self, target: &str, method: &str, params: Json) -> Answer {
        wait(&self.ask(target, method, params), None)
    }

    /// Reads a message. Runs what waits for it if it is an answer, and returns
    /// the target, method and content of an event.
    pub fn read(&self, text: &str) -> Option<(String, String, Json)> {
        let Ok(Json::Object(members)) = Json::parse(text) else {
            return None;
        };
        let (mut id, mut target, mut method) = (None, String::new(), String::new());
        let (mut content, mut error) = (Json::Null, None);
        for (name, value) in members {
            match (name.as_str(), value) {
                ("id", value) => id = value.as_i64(),
                ("sessionId", Json::String(text)) => target = text,
                ("method", Json::String(text)) => method = text,
                ("params" | "result", value) => content = value,
                ("error", value) => error = Some(value),
                _ => {}
            }
        }
        let Some(id) = id else {
            return Some((target, method, content));
        };
        let waiting = lock(&self.waiting).remove(&id);
        if let Some((_, later)) = waiting {
            later(match error {
                Some(error) if error.get("message").as_str() == Some(LOST) => {
                    Err(Failure::new("no such window", "the target is closed"))
                }
                Some(error) => Err(devtools::message::Failure {
                    code: error.get("code").as_i64().unwrap_or(0) as i32,
                    message: error.get("message").as_str().unwrap_or("").to_owned(),
                }
                .into()),
                None => Ok(content),
            });
        }
        None
    }

    /// Lets all commands to a target fail, which is gone.
    pub fn lose(&self, target: &str) {
        self.fail_all(|known| known == target);
    }

    /// Lets commands fail whose targets fit.
    fn fail_all(&self, fits: impl Fn(&str) -> bool) {
        let gone: Vec<(String, Later)> = {
            let mut waiting = lock(&self.waiting);
            let gone = waiting.extract_if(|_, (target, _)| fits(target));
            gone.map(|(_, waiting)| waiting).collect()
        };
        for (_, later) in gone {
            later(Err(Failure::new("no such window", "the target is closed")));
        }
    }
}

/// Waits for an answer until a time.
///
/// # Errors
///
/// Fails with a timeout when it does not come and with the failure that came
/// otherwise.
pub fn wait(receiver: &Receiver<Answer>, end: Option<Instant>) -> Answer {
    let gone = || Err(Failure::new("no such window", "the target is closed"));
    let Some(end) = end else {
        return receiver.recv().unwrap_or_else(|_| gone());
    };
    let left = end.saturating_duration_since(Instant::now());
    match receiver.recv_timeout(left.max(Duration::from_millis(1))) {
        Ok(answer) => answer,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            Err(Failure::new("timeout", "it took too long"))
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => gone(),
    }
}
