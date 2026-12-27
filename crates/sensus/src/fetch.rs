//! Fetching documents: redirects, cookies and compression.

use crate::arguments::Arguments;
use crate::failure::Failure;
use net::{
    ACCEPT_ENCODING, Client, Config, Cookie, Event, Head, Headers, Jar, Proxy, Request,
    SiteContext, decode_body,
};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant};
use url::Url;

/// The largest document.
const MOST_BYTES: usize = 256 * 1024 * 1024;
/// How many redirects are followed.
const MOST_REDIRECTS: usize = 20;

/// A document as it was received.
pub struct Document {
    /// Its address after redirects.
    pub url: Url,
    /// The value of `Content-Type`.
    pub content_type: String,
    /// Its bytes without compression.
    pub body: Vec<u8>,
}

/// Fetches documents.
pub struct Fetcher {
    /// Runs the connections.
    client: Client,
    /// Cookies of all requests.
    jar: Mutex<Jar>,
    /// Headers of every request.
    headers: Headers,
    /// Cookies given on the command line.
    cookies: Vec<(String, String)>,
    /// The proxy.
    proxy: Option<Arc<Proxy>>,
    /// Whether any certificate is accepted.
    insecure: bool,
    /// How long one document may take.
    timeout: Duration,
}

impl Fetcher {
    /// Creates a fetcher with the settings of the command line.
    pub fn new(arguments: &Arguments) -> Self {
        let mut headers = Headers::default();
        headers.push("User-Agent", arguments.user_agent.as_str());
        headers.push(
            "Accept",
            "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
        );
        headers.push("Accept-Language", arguments.language.as_str());
        headers.push("Accept-Encoding", ACCEPT_ENCODING);
        for (name, value) in &arguments.headers {
            headers.set(name, value.as_str());
        }
        Fetcher {
            client: Client::new(Config::default()),
            jar: Mutex::default(),
            headers,
            cookies: arguments.cookies.clone(),
            proxy: arguments.proxy.clone(),
            insecure: arguments.insecure,
            timeout: arguments.timeout,
        }
    }

    /// Fetches a document, following redirects.
    ///
    /// # Errors
    ///
    /// Fails when the server cannot be reached or breaks the protocol, and
    /// when it takes too long.
    pub fn fetch(&self, url: &Url) -> Result<Document, Failure> {
        let deadline = Instant::now() + self.timeout;
        for (name, value) in &self.cookies {
            self.jar()
                .store(Cookie::new(name, value, &url.hostname(), "/"), false);
        }
        let mut url = url.clone();
        for _ in 0..=MOST_REDIRECTS {
            let (head, body) = self.request(&url, deadline)?;
            self.keep_cookies(&url, &head);
            let target = head
                .headers
                .get("location")
                .filter(|_| matches!(head.status, 301 | 302 | 303 | 307 | 308))
                .and_then(|location| Url::parse(location, Some(&url)));
            if let Some(mut target) = target {
                if !matches!(target.scheme(), "http" | "https") {
                    return Err(Failure::new("blocked", format!("redirect to {target}")));
                }
                if target.fragment().is_none() {
                    target.set_raw_fragment(url.fragment().map(str::to_owned));
                }
                url = target;
                continue;
            }
            let content_type = head.headers.get("content-type").unwrap_or_default();
            return Ok(Document {
                content_type: content_type.to_owned(),
                body: decode_body(&head.headers, body, MOST_BYTES)?,
                url,
            });
        }
        Err(Failure::new("too_many_redirects", url.to_string()))
    }

    /// Returns the cookies.
    fn jar(&self) -> std::sync::MutexGuard<'_, Jar> {
        self.jar.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Stores the cookies of a response.
    fn keep_cookies(&self, url: &Url, head: &Head) {
        for text in head.headers.all("set-cookie") {
            if let Some(cookie) = Cookie::parse(text, url, false, SiteContext::Same) {
                self.jar().store(cookie, false);
            }
        }
    }

    /// Sends one request and waits for its response.
    fn request(&self, url: &Url, deadline: Instant) -> Result<(Head, Vec<u8>), Failure> {
        let mut request = Request::new("GET", url.clone());
        request.headers = self.headers.clone();
        request.proxy.clone_from(&self.proxy);
        request.insecure = self.insecure;
        request.deadline = Some(deadline);
        let cookies = self.jar().header(url, false, SiteContext::Same);
        if !cookies.is_empty() {
            request.headers.set_default("Cookie", cookies);
        }
        let (sender, receiver) = mpsc::channel();
        let handle = self.client.start(request, move |event| {
            let _ = sender.send(event);
        });
        let (mut head, mut body) = (None, Vec::new());
        for event in receiver {
            match event {
                Event::Head(found) => head = Some(*found),
                Event::Data(data) if body.is_empty() => body = data,
                Event::Data(data) => body.extend_from_slice(&data),
                Event::End(_) => break,
                Event::Failed(error) => return Err(error.into()),
            }
            if body.len() > MOST_BYTES {
                handle.cancel();
                return Err(Failure::new("too_large", url.to_string()));
            }
        }
        let head = head.ok_or(net::Error::Empty)?;
        Ok((head, body))
    }
}
