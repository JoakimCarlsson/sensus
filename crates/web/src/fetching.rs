//! Getting things from elsewhere. The program around the page does the work.

use crate::web::Web;
use gc::{AnyGc, List};
use url::Url;

/// What a page asks for.
#[derive(Clone, Debug)]
pub struct Request {
    /// The address.
    pub url: Url,
    /// The method.
    pub method: String,
    /// The headers.
    pub headers: Vec<(String, String)>,
    /// The body.
    pub body: Option<Vec<u8>>,
    /// What it is for, as `Sec-Fetch-Dest` names it.
    pub destination: &'static str,
}

impl Request {
    /// Asks for an address.
    pub fn get(url: Url, destination: &'static str) -> Request {
        Request {
            url,
            method: "GET".to_owned(),
            headers: Vec::new(),
            body: None,
            destination,
        }
    }
}

/// What came back.
#[derive(Clone, Debug)]
pub struct Response {
    /// The address after redirects.
    pub url: Url,
    /// The status.
    pub status: u16,
    /// The text of the status.
    pub status_text: String,
    /// The headers.
    pub headers: Vec<(String, String)>,
    /// The body.
    pub body: Vec<u8>,
}

impl Response {
    /// Returns the first header with a name.
    pub fn header(&self, name: &str) -> Option<&str> {
        let mut headers = self.headers.iter();
        headers
            .find(|(known, _)| known.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// Reports whether the status is one of success.
    pub fn is_ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

/// A response, or why there is none.
pub type Outcome = Result<Response, String>;

/// What to do with a response.
type Work = Box<dyn FnOnce(&Web, &[AnyGc], Outcome)>;

/// Something that was asked for.
pub struct Waiting {
    /// Cells that must stay alive.
    pub held: Vec<AnyGc>,
    /// What to do with the response.
    work: Work,
}

impl Web {
    /// Asks for something and does something with it once it is there. Returns
    /// the number of the request.
    pub fn fetch(
        &self,
        request: Request,
        held: Vec<AnyGc>,
        work: impl FnOnce(&Web, &[AnyGc], Outcome) + 'static,
    ) -> u32 {
        let ticket = self.next_ticket.get();
        self.next_ticket.set(ticket + 1);
        let waiting = Waiting {
            held,
            work: Box::new(work),
        };
        self.roots.fetches.borrow_mut().insert(ticket, waiting);
        self.client.fetch(ticket, request);
        ticket
    }

    /// Forgets a request.
    pub fn stop_fetch(&self, ticket: u32) {
        if self.roots.fetches.borrow_mut().remove(&ticket).is_some() {
            self.client.stop(ticket);
        }
    }

    /// Hands over what was asked for.
    pub fn fetched(&self, ticket: u32, outcome: Outcome) {
        let Some(waiting) = self.roots.fetches.borrow_mut().remove(&ticket) else {
            return;
        };
        let held = List::from_vec(&self.heap, waiting.held);
        (waiting.work)(self, &held, outcome);
        self.checkpoint();
    }

    /// Reports whether anything is still to come.
    pub fn is_fetching(&self) -> bool {
        !self.roots.fetches.borrow().is_empty()
    }
}
