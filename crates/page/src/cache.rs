//! Responses that are kept to answer later requests.

use net::{Head, Headers, parse_date};
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use url::Url;
use web::fetching::{Mode, Request, Visit};

/// How many bytes are kept at most.
const MOST_BYTES: usize = 128 * 1024 * 1024;

/// The headers that make a request conditional.
const CONDITIONS: [&str; 5] = [
    "if-modified-since",
    "if-none-match",
    "if-unmodified-since",
    "if-match",
    "if-range",
];

/// A response that is kept.
#[derive(Clone)]
pub struct Entry {
    /// The address it is for.
    url: String,
    /// The start of the response.
    pub head: Head,
    /// Its body as it came.
    pub body: Arc<Vec<u8>>,
    /// When it came, or was last found to be right.
    time: Duration,
    /// The headers of the request it is only for.
    varies: Vec<(String, Option<String>)>,
    /// Whether it was asked for with cookies; it only answers a request that
    /// sends them or keeps them back in the same way.
    with_cookies: bool,
}

impl Entry {
    /// Makes what is kept of a response to a request, which was sent with
    /// some headers.
    fn new(request: &Request, sent: &Headers, head: &Head, body: &[u8]) -> Entry {
        let vary = head.headers.joined("vary").unwrap_or_default();
        let names = vary
            .split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty());
        let varies = names.map(|name| (name.to_owned(), sent.get(name).map(str::to_owned)));
        Entry {
            url: key_of(request),
            head: head.clone(),
            body: Arc::new(body.to_vec()),
            time: now(),
            varies: varies.collect(),
            with_cookies: request.sends_cookies,
        }
    }

    /// Reports whether it is for the address `url` and the headers and cookies
    /// of a request.
    fn answers(&self, url: &str, request: &Request, sent: &Headers) -> bool {
        let fits = |(name, value): &(String, Option<String>)| sent.get(name) == value.as_deref();
        self.url == url
            && self.with_cookies == request.sends_cookies
            && self.varies.iter().all(fits)
    }

    /// Returns how old it is in seconds.
    fn age(&self) -> f64 {
        let given = self.head.headers.get("age");
        let given = given.and_then(|text| text.trim().parse().ok());
        let since = now().saturating_sub(self.time).as_secs_f64();
        since + given.unwrap_or(0.0)
    }

    /// Returns how many seconds it can be used without asking the server.
    fn lifetime(&self) -> f64 {
        let headers = &self.head.headers;
        if has_word(headers, "no-cache") || headers.get("pragma") == Some("no-cache") {
            return 0.0;
        }
        if let Some(most) = seconds(headers, "max-age") {
            return most;
        }
        let read = |name: &str| {
            headers
                .get(name)
                .and_then(parse_date)
                .map(|date| date as f64)
        };
        let made = read("date").unwrap_or(self.time.as_secs_f64());
        if headers.contains("expires") {
            return read("expires").map_or(0.0, |end| end - made);
        }
        let may_guess = is_guessable(self.head.status) || has_word(headers, "public");
        if has_word(headers, "must-revalidate") || !may_guess {
            return 0.0;
        }
        match self.head.status {
            301 | 308 => f64::INFINITY,
            _ => read("last-modified").map_or(0.0, |changed| (made - changed) / 10.0),
        }
    }

    /// Reports whether it can be used without asking the server for a request
    /// with some headers, whose `Cache-Control` may want it fresher than it
    /// has to be, or take it staler.
    fn suits(&self, sent: &Headers) -> bool {
        let wanted = seconds(sent, "min-fresh").unwrap_or(0.0);
        let is_firm = ["no-cache", "must-revalidate"]
            .iter()
            .any(|word| has_word(&self.head.headers, word));
        let taken = match seconds(sent, "max-stale") {
            Some(most) => most,
            None if has_word(sent, "max-stale") => f64::INFINITY,
            None => 0.0,
        };
        let taken = if is_firm { 0.0 } else { taken };
        self.age() + wanted < self.lifetime() + taken
    }

    /// Returns how many seconds past its lifetime it may still be used while
    /// the server is asked for a newer one.
    fn grace(&self) -> f64 {
        let headers = &self.head.headers;
        if has_word(headers, "no-cache") || has_word(headers, "must-revalidate") {
            return 0.0;
        }
        seconds(headers, "stale-while-revalidate").unwrap_or(0.0)
    }

    /// Returns the headers that ask a server whether it is still right.
    pub fn conditions(&self) -> Vec<(&'static str, String)> {
        let pairs = [
            ("etag", "If-None-Match"),
            ("last-modified", "If-Modified-Since"),
        ];
        let found = pairs.into_iter().filter_map(|(own, name)| {
            let value = self.head.headers.get(own)?;
            Some((name, value.to_owned()))
        });
        found.collect()
    }

    /// Takes over what a server says about it now.
    pub fn renew(&mut self, head: &Head) {
        for (name, value) in head.headers.iter() {
            if !name.eq_ignore_ascii_case("content-length") {
                self.head.headers.set(name, value);
            }
        }
        self.time = now();
    }
}

/// What is known about a request before the network is asked.
pub enum Found {
    /// Nothing that helps.
    Nothing,
    /// The answer.
    Fresh(Entry),
    /// An answer that will do while the server is asked for a newer one.
    Aging(Entry),
    /// An answer the server has to agree to.
    Stale(Entry),
}

/// Keeps responses.
#[derive(Default)]
pub struct Cache {
    /// The responses, the oldest first.
    entries: VecDeque<Entry>,
    /// How many bytes their bodies have.
    size: usize,
}

impl Cache {
    /// Finds the answer to a request that is sent with some headers.
    pub fn find(&self, request: &Request, sent: &Headers) -> Found {
        let is_free = request.cache == "no-store"
            || request.cache == "reload" && !is_visit(request)
            || has_word(sent, "no-store") && request.cache == "default";
        if is_free {
            return Found::Nothing;
        }
        if !is_usual(request) {
            return self
                .find_part(request, sent)
                .map_or(Found::Nothing, Found::Fresh);
        }
        let url = key_of(request);
        let found = self
            .entries
            .iter()
            .find(|entry| entry.head.status != 206 && entry.answers(&url, request, sent));
        let Some(entry) = found.cloned() else {
            return Found::Nothing;
        };
        let is_free = request.visit == Visit::History
            || ["force-cache", "only-if-cached"].contains(&&*request.cache);
        let is_checked = ["no-cache", "reload"].contains(&&*request.cache)
            || has_word(sent, "no-cache")
            || seconds(sent, "max-age").is_some_and(|most| entry.age() >= most);
        if is_free || !is_checked && entry.suits(sent) {
            return Found::Fresh(entry);
        }
        let is_past = entry.age() >= entry.lifetime();
        if !is_checked
            && !is_visit(request)
            && is_past
            && entry.age() < entry.lifetime() + entry.grace()
        {
            return Found::Aging(entry);
        }
        match entry.conditions().is_empty() {
            true => Found::Nothing,
            false => Found::Stale(entry),
        }
    }

    /// Keeps a response if that is allowed and of use. A request that may
    /// change what a server has makes what was kept for it and for what the
    /// answer points to be forgotten.
    pub fn keep(&mut self, request: &Request, sent: &Headers, head: &Head, body: &[u8]) {
        if !["GET", "HEAD", "OPTIONS", "TRACE"].contains(&&*request.method) {
            if head.status < 400 {
                self.forget_changed(request, head);
            }
            return;
        }
        if head.status == 206 {
            self.keep_part(request, sent, head, body);
            return;
        }
        let vary = head.headers.joined("vary").unwrap_or_default();
        let is_explicit = seconds(&head.headers, "max-age").is_some()
            || head.headers.contains("expires")
            || has_word(&head.headers, "public");
        let is_kept = is_usual(request)
            && request.cache != "no-store"
            && !matches!(head.status, 0..200 | 206 | 304 | 401 | 407)
            && (is_explicit || is_guessable(head.status))
            && !has_word(&head.headers, "no-store")
            && !vary.contains('*');
        if !is_kept {
            return;
        }
        let entry = Entry::new(request, sent, head, body);
        if entry.lifetime() + entry.grace() > 0.0 || !entry.conditions().is_empty() {
            self.put(entry);
        }
    }

    /// Takes the answer a server gave when it was asked whether an entry it
    /// was used from is still right.
    pub fn revalidate(
        &mut self,
        request: &Request,
        sent: &Headers,
        mut entry: Entry,
        head: &Head,
        body: &[u8],
    ) {
        if head.status == 304 {
            entry.renew(head);
            self.put(entry);
        } else if head.status < 500 {
            self.forget(&entry.url);
            self.keep(request, sent, head, body);
        }
    }

    /// Keeps an entry in place of another one for its address.
    pub fn put(&mut self, entry: Entry) {
        self.forget(&entry.url);
        self.size += entry.body.len();
        self.entries.push_back(entry);
        while self.size > MOST_BYTES {
            let Some(old) = self.entries.pop_front() else {
                break;
            };
            self.size -= old.body.len();
        }
    }

    /// Keeps a part of a resource that a server sent, unless all of it is
    /// kept already.
    fn keep_part(&mut self, request: &Request, sent: &Headers, head: &Head, body: &[u8]) {
        let span = head.headers.get("content-range").and_then(content_range);
        let vary = head.headers.joined("vary").unwrap_or_default();
        let is_explicit =
            seconds(&head.headers, "max-age").is_some() || head.headers.contains("expires");
        let url = key_of(request);
        let has_whole = self
            .entries
            .iter()
            .any(|entry| entry.url == url && entry.head.status == 200);
        let is_kept = span.is_some_and(|(first, last, _)| body.len() as u64 <= last - first + 1)
            && single_range(request, sent).is_some()
            && request.cache != "no-store"
            && is_explicit
            && !has_whole
            && !has_word(&head.headers, "no-store")
            && !head.headers.contains("content-encoding")
            && !vary.contains('*');
        if is_kept {
            self.put(Entry::new(request, sent, head, body));
        }
    }

    /// Answers a request for a range of bytes from what is kept of its
    /// resource, if that has them and may be used without asking.
    fn find_part(&self, request: &Request, sent: &Headers) -> Option<Entry> {
        let range = single_range(request, sent)?;
        let url = key_of(request);
        let entry = self
            .entries
            .iter()
            .find(|entry| entry.answers(&url, request, sent))?;
        let is_free = ["force-cache", "only-if-cached"].contains(&&*request.cache);
        let is_checked = ["no-cache", "reload"].contains(&&*request.cache)
            || has_word(sent, "no-cache")
            || seconds(sent, "max-age").is_some_and(|most| entry.age() >= most);
        if !is_free && (is_checked || !entry.suits(sent)) {
            return None;
        }
        if entry.head.headers.contains("content-encoding") {
            return None;
        }
        let held = entry.body.len() as u64;
        let span = match entry.head.status {
            200 => (0, held.checked_sub(1)?, held),
            206 => entry
                .head
                .headers
                .get("content-range")
                .and_then(content_range)?,
            _ => return None,
        };
        let (at, from, to) = cut(range, held, span)?;
        let bytes = &entry.body[at as usize..(at + to - from + 1).min(held) as usize];
        let mut head = entry.head.clone();
        head.status = 206;
        head.reason = "Partial Content".to_owned();
        head.headers
            .set("content-range", &format!("bytes {from}-{to}/{}", span.2));
        head.headers.set("content-length", &bytes.len().to_string());
        Some(Entry {
            head,
            body: Arc::new(bytes.to_vec()),
            ..entry.clone()
        })
    }

    /// Forgets what a request that succeeded may have changed: its own address
    /// and those of the same origin that `Location` and `Content-Location`
    /// name.
    fn forget_changed(&mut self, request: &Request, head: &Head) {
        self.forget(&key_of(request));
        for name in ["location", "content-location"] {
            let named = head.headers.get(name);
            let named = named.and_then(|text| Url::parse(text, Some(&request.url)));
            if let Some(mut url) = named
                && url.origin() == request.url.origin()
            {
                url.set_raw_fragment(None);
                self.forget(&url.to_string());
            }
        }
    }

    /// Forgets what is kept for an address.
    fn forget(&mut self, url: &str) {
        self.entries.retain(|entry| entry.url != url);
        self.size = self.entries.iter().map(|entry| entry.body.len()).sum();
    }

    /// Forgets everything.
    pub fn clear(&mut self) {
        *self = Cache::default();
    }
}

/// Returns the time since 1970.
fn now() -> Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
}

/// Reports whether a document is asked for.
fn is_visit(request: &Request) -> bool {
    request.mode == Mode::Navigate
}

/// Returns the address responses to a request are kept for.
fn key_of(request: &Request) -> String {
    let mut url = request.url.clone();
    url.set_raw_fragment(None);
    url.to_string()
}

/// Returns the header that asks for one range of bytes, if a request asks for
/// that with no conditions of its own.
fn single_range<'a>(request: &Request, sent: &'a Headers) -> Option<&'a str> {
    let has_condition = request
        .headers
        .iter()
        .any(|(name, _)| CONDITIONS.iter().any(|own| own.eq_ignore_ascii_case(name)));
    let range = sent.get("range")?.trim();
    (request.method == "GET" && !has_condition).then_some(range)
}

/// Reads `Content-Range` as the first and last byte of a part and the length of
/// the whole.
fn content_range(text: &str) -> Option<(u64, u64, u64)> {
    let (span, total) = text.trim().strip_prefix("bytes ")?.split_once('/')?;
    let (first, last) = span.split_once('-')?;
    let (first, last, total) = (first.parse().ok()?, last.parse().ok()?, total.parse().ok()?);
    (first <= last && last < total).then_some((first, last, total))
}

/// Finds the bytes a `Range` header asks for among those that are kept: `held`
/// bytes from `first` of a resource of `total` bytes, the part the server
/// named ending at `last`. Returns where they lie in what is kept and which
/// bytes of the resource they are.
fn cut(range: &str, held: u64, (first, last, total): (u64, u64, u64)) -> Option<(u64, u64, u64)> {
    let (from, to) = range.strip_prefix("bytes=")?.split_once('-')?;
    let is_to_end = last + 1 == total;
    if from.is_empty() {
        let wanted: u64 = to.parse().ok()?;
        let taken = wanted.min(held);
        let is_there = is_to_end && taken > 0 && (wanted <= held || first == 0);
        return is_there.then(|| (held - taken, total - taken, total - 1));
    }
    let from: u64 = from.parse().ok()?;
    let at = from.checked_sub(first)?;
    let to = match to.is_empty() {
        true if is_to_end && at < held => return Some((at, from, total - 1)),
        true => return None,
        false => to.parse::<u64>().ok()?.min(total - 1),
    };
    (from <= to && to - first < held).then_some((at, from, to))
}

/// Reports whether a request asks for all of something, with no conditions of
/// its own.
fn is_usual(request: &Request) -> bool {
    let is_own = |name: &str| {
        let mut own = CONDITIONS.iter().chain(&["range"]);
        own.any(|own| own.eq_ignore_ascii_case(name))
    };
    request.method == "GET" && !request.headers.iter().any(|(name, _)| is_own(name))
}

/// Reports whether responses with a status may be kept and given a lifetime
/// that the server did not state.
fn is_guessable(status: u16) -> bool {
    matches!(
        status,
        200 | 203 | 204 | 300 | 301 | 308 | 404 | 405 | 410 | 414 | 501
    )
}

/// Returns what `Cache-Control` says, in parts.
fn words(headers: &Headers) -> Vec<String> {
    let all = headers.joined("cache-control").unwrap_or_default();
    let words = all.split(',').map(|word| word.trim().to_ascii_lowercase());
    words.collect()
}

/// Reports whether `Cache-Control` has a word.
fn has_word(headers: &Headers, wanted: &str) -> bool {
    words(headers).iter().any(|word| word == wanted)
}

/// Returns a time `Cache-Control` gives.
fn seconds(headers: &Headers, name: &str) -> Option<f64> {
    let words = words(headers);
    let mut found = words.iter().filter_map(|word| word.split_once('='));
    let (_, value) = found.find(|(own, _)| *own == name)?;
    value.trim_matches('"').parse().ok()
}

#[cfg(test)]
mod tests {
    use super::{Cache, Found};
    use net::{Head, Headers, Version};
    use url::Url;
    use web::fetching::Request;

    /// Returns what a cache finds after it saw a response with some headers.
    fn after(headers: &[(&str, &str)]) -> Found {
        let url = Url::parse("http://a.test/", None).expect("it is an address");
        let request = Request::get(url, "");
        let head = Head {
            status: 200,
            reason: String::new(),
            headers: headers.iter().copied().collect(),
            version: Version::Http11,
            remote: None,
            connection: (0, false),
            tls: None,
            timing: None,
            size: 0,
        };
        let mut cache = Cache::default();
        cache.keep(&request, &Headers::default(), &head, b"x");
        cache.find(&request, &Headers::default())
    }

    #[test]
    fn responses_are_kept_as_servers_want() {
        assert!(matches!(
            after(&[("Cache-Control", "max-age=60")]),
            Found::Fresh(_)
        ));
        assert!(matches!(after(&[("ETag", "\"a\"")]), Found::Stale(_)));
        assert!(matches!(after(&[]), Found::Nothing));
        let never = [("Cache-Control", "no-store"), ("ETag", "\"a\"")];
        assert!(matches!(after(&never), Found::Nothing));
    }
}
