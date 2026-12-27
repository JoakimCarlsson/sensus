//! A connection to the browser within the process: commands go out, answers and
//! events come back.

use devtools::browser::Browser;
use json::{Json, object};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

/// How often a wait looks whether it was cancelled.
pub const TICK: Duration = Duration::from_millis(10);

/// Why a command gave nothing.
#[derive(Debug)]
pub enum Fault {
    /// The browser said no.
    Failed(String),
    /// It took too long.
    TimedOut,
    /// Nobody wants the answer anymore.
    Cancelled,
}

/// Until when something may take, and whether it is still wanted.
#[derive(Clone, Copy)]
pub struct Limit<'c> {
    /// The end.
    pub until: Instant,
    /// Reports whether to give up now.
    pub is_cancelled: &'c dyn Fn() -> bool,
}

impl Limit<'_> {
    /// Fails if the time is over or nobody waits.
    ///
    /// # Errors
    ///
    /// Fails in those cases.
    pub fn check(&self) -> Result<(), Fault> {
        if (self.is_cancelled)() {
            return Err(Fault::Cancelled);
        }
        match Instant::now() < self.until {
            true => Ok(()),
            false => Err(Fault::TimedOut),
        }
    }
}

/// A connection to the browser.
pub struct Link {
    /// The browser.
    browser: Arc<Browser>,
    /// The number of the connection.
    number: u32,
    /// What the browser sends.
    inbox: Receiver<String>,
    /// The number of the last command.
    last: i64,
    /// The contexts of the programs of pages, by session and frame.
    pub contexts: HashMap<(String, String), i64>,
    /// The requests for documents that are under way, by session and name.
    pub loading: HashSet<(String, String)>,
}

impl Link {
    /// Connects to a browser.
    pub fn new(browser: Arc<Browser>) -> Link {
        let (sender, inbox) = channel();
        let number = browser.connect(Arc::new(move |message| {
            let _ = sender.send(message);
        }));
        Link {
            browser,
            number,
            inbox,
            last: 0,
            contexts: HashMap::new(),
            loading: HashSet::new(),
        }
    }

    /// Takes note of an event.
    fn note(&mut self, message: &Json) {
        let session = message.get("sessionId").as_str().unwrap_or("");
        let params = message.get("params");
        match message.get("method").as_str().unwrap_or("") {
            "Runtime.executionContextCreated" => {
                let context = params.get("context");
                let data = context.get("auxData");
                if data.get("isDefault").as_bool() == Some(true)
                    && let Some(frame) = data.get("frameId").as_str()
                    && let Some(id) = context.get("id").as_i64()
                {
                    let key = (session.to_owned(), frame.to_owned());
                    self.contexts.insert(key, id);
                }
            }
            "Network.requestWillBeSent" if params.get("type").as_str() == Some("Document") => {
                if let Some(id) = params.get("requestId").as_str() {
                    self.loading.insert((session.to_owned(), id.to_owned()));
                }
            }
            "Browser.downloadProgress" if params.get("state").as_str() != Some("inProgress") => {
                self.loading.clear();
            }
            "Network.loadingFinished" | "Network.loadingFailed" => {
                if let Some(id) = params.get("requestId").as_str() {
                    self.loading.remove(&(session.to_owned(), id.to_owned()));
                }
            }
            _ => {}
        }
    }

    /// Takes in events that are there, waiting at most some time for the first.
    pub fn listen(&mut self, wait: Duration) {
        let mut message = self.inbox.recv_timeout(wait).ok();
        while let Some(text) = message {
            if let Ok(message) = Json::parse(&text) {
                self.note(&message);
            }
            message = self.inbox.try_recv().ok();
        }
    }

    /// Runs a command and returns its result.
    ///
    /// # Errors
    ///
    /// Fails when the browser refuses it, or the limit is reached first.
    pub fn call(
        &mut self,
        session: &str,
        method: &str,
        params: Json,
        limit: Limit,
    ) -> Result<Json, Fault> {
        self.last += 1;
        let id = self.last;
        let mut message = object! { "id": id as f64, "method": method, "params": params };
        if !session.is_empty() {
            message.set("sessionId", session);
        }
        self.browser.receive(self.number, &message.to_string());
        loop {
            match self.inbox.recv_timeout(TICK) {
                Ok(text) => {
                    let Ok(message) = Json::parse(&text) else {
                        continue;
                    };
                    if message.get("id").as_i64() != Some(id) {
                        self.note(&message);
                        continue;
                    }
                    let error = message.get("error");
                    return match error.is_null() {
                        true => Ok(message.get("result").clone()),
                        false => {
                            let why = error.get("message").as_str().unwrap_or("failed");
                            Err(Fault::Failed(why.to_owned()))
                        }
                    };
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(Fault::Failed("the browser is gone".to_owned()));
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
            limit.check()?;
        }
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.browser.disconnect(self.number);
    }
}
