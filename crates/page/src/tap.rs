//! Watching and changing what a page gets from the network.

use net::{Head, Headers};
use web::dialog::Question;
use web::fetching::{Outcome, Request, Response};
use web::websocket::Opening;
use web::worker::Start;

/// What to do about a server that wants a name and password.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Login {
    /// Show what it returned.
    Decline,
    /// Try these.
    Give(String, String),
    /// Wait until [`crate::Loader::log_in`] or [`crate::Loader::resume`].
    Wait,
}

/// Is told what a page does with the network. Nothing happens by default.
#[allow(unused_variables)]
pub trait Tap {
    /// The page asks for something. Returns whether to wait until
    /// [`crate::Loader::send`] or another answer.
    fn asks(&self, ticket: u32, request: &Request) -> bool {
        false
    }
    /// A service worker is asked for something instead of the network.
    fn passes(&self, ticket: u32, request: &Request) {}
    /// The browser itself answered a request.
    fn made(&self, ticket: u32, request: &Request, response: &Response) {}
    /// A response that was kept answers a request.
    fn reused(&self, ticket: u32) {}
    /// A service worker answered, or failed to.
    fn served(&self, ticket: u32, request: &Request, outcome: &Outcome) {}
    /// A request goes to a server with these headers.
    fn sent(&self, ticket: u32, request: &Request, headers: &Headers) {}
    /// A server began to answer. Returns whether to wait with the response until
    /// [`crate::Loader::resume`].
    fn answered(&self, ticket: u32, request: &Request, head: &Head) -> bool {
        false
    }
    /// A part of a body came.
    fn received(&self, ticket: u32, count: usize) {}
    /// All of a response came. The body is as the page sees it; its size is
    /// that on the way.
    fn finished(&self, ticket: u32, request: &Request, body: &[u8], size: usize) {}
    /// There will be no response or it broke off.
    fn failed(&self, ticket: u32, request: &Request, why: &str) {}
    /// The page gave up on something.
    fn stopped(&self, ticket: u32, request: &Request) {}
    /// A response that has to wait is complete.
    fn parked(&self, ticket: u32) {}
    /// Another thread left a note while the page waits for a response.
    fn woken(&self) {}
    /// A server or proxy wants a name and password.
    fn asks_login(&self, ticket: u32, request: &Request, head: &Head) -> Login {
        Login::Decline
    }
    /// The page opens a web socket with these headers.
    fn socket_opened(&self, ticket: u32, opening: &Opening, headers: &Headers) {}
    /// The server agreed to a web socket or not.
    fn socket_answered(&self, ticket: u32, head: &Head, headers: &Headers) {}
    /// A message went over a web socket: its kind, content and whether the page
    /// sent it.
    fn socket_message(&self, ticket: u32, is_text: bool, data: &[u8], is_sent: bool) {}
    /// A web socket ended, with a reason if it broke.
    fn socket_closed(&self, ticket: u32, why: Option<&str>) {}
    /// The page asks the user something.
    fn asks_user(&self, kind: Question, text: &str, given: &str) -> Option<String> {
        None
    }
    /// The page starts a worker. Returns what is needed to start it unless
    /// that was done.
    fn spawns(&self, start: Start) -> Option<Start> {
        Some(start)
    }
}
