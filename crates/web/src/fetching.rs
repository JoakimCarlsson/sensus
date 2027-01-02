//! Getting things from elsewhere. The program around the page moves the bytes;
//! what may be asked for and seen is decided here.

use crate::isolation::{self, Embedding};
use crate::mime::{Mime, is_token_text, split_list};
use crate::origin::Origin;
use crate::resource::{Ending, Record, Trip};
use crate::service::registry::{Answer, Asked, News, Version, open, tell};
use crate::web::Web;
use dom::{FastMap, NodeRef};
use gc::{AnyGc, List};
use ipc::{Input, Pack};
use js::object::Obj;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use url::Url;

/// How often a request follows the server to another address.
const MOST_REDIRECTS: u32 = 20;

/// Who may see the response.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Only the browser itself: it shows the response.
    Navigate,
    /// Only pages of the same origin.
    SameOrigin,
    /// Anybody may use it, but nobody of another origin may look inside.
    NoCors,
    /// Those the server allows.
    Cors,
}

impl Mode {
    /// Returns the name.
    pub fn name(self) -> &'static str {
        match self {
            Mode::Navigate => "navigate",
            Mode::SameOrigin => "same-origin",
            Mode::NoCors => "no-cors",
            Mode::Cors => "cors",
        }
    }

    /// Returns the mode with a name.
    pub fn named(name: &str) -> Mode {
        match name {
            "navigate" => Mode::Navigate,
            "same-origin" => Mode::SameOrigin,
            "no-cors" => Mode::NoCors,
            _ => Mode::Cors,
        }
    }
}

/// When cookies are sent and kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Credentials {
    /// Never.
    Omit,
    /// Only within the origin.
    SameOrigin,
    /// Always.
    Include,
}

impl Credentials {
    /// Returns the name.
    pub fn name(self) -> &'static str {
        match self {
            Credentials::Omit => "omit",
            Credentials::SameOrigin => "same-origin",
            Credentials::Include => "include",
        }
    }

    /// Returns the choice with a name.
    pub fn named(name: &str) -> Credentials {
        match name {
            "omit" => Credentials::Omit,
            "include" => Credentials::Include,
            _ => Credentials::SameOrigin,
        }
    }
}

/// What to do when the server names another address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Redirect {
    /// Go there.
    Follow,
    /// Fail.
    Error,
    /// Return that response.
    Manual,
}

impl Redirect {
    /// Returns the name.
    pub fn name(self) -> &'static str {
        match self {
            Redirect::Follow => "follow",
            Redirect::Error => "error",
            Redirect::Manual => "manual",
        }
    }

    /// Returns the choice with a name.
    pub fn named(name: &str) -> Redirect {
        match name {
            "error" => Redirect::Error,
            "manual" => Redirect::Manual,
            _ => Redirect::Follow,
        }
    }
}

/// The pages around a window, as far as cookies care.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Site {
    /// The scheme and registrable domain of the outermost page.
    pub top: String,
    /// Whether a page of another site is among them.
    pub is_cross: bool,
}

/// What a page asks for.
#[derive(Clone, Debug)]
pub struct Request {
    /// The address.
    pub url: Url,
    /// The method.
    pub method: String,
    /// The headers.
    pub headers: Vec<(String, String)>,
    /// Headers of the browser itself, which need nobody's permission.
    pub own_headers: Vec<(String, String)>,
    /// Whether the response is handed over in pieces.
    pub in_pieces: bool,
    /// Whether pieces come only as fast as [`crate::web::Client::took`] is told
    /// that they were of use.
    pub is_paced: bool,
    /// The body.
    pub body: Option<Vec<u8>>,
    /// Whether a program gave the body as a `Blob`, which tools do not show.
    pub is_blob_body: bool,
    /// What it is for, as `Sec-Fetch-Dest` names it.
    pub destination: &'static str,
    /// What tools call the kind of request if it is not for an element.
    pub api: &'static str,
    /// Who may see the response.
    pub mode: Mode,
    /// When cookies are sent.
    pub credentials: Credentials,
    /// What to do about redirects.
    pub redirect: Redirect,
    /// The origin that asks.
    pub origin: String,
    /// The address of the page that asks, unless it is to be hidden.
    pub referrer: Option<Url>,
    /// How much of that address the server is told.
    pub policy: String,
    /// How caches are used.
    pub cache: String,
    /// Whether the client sends and keeps cookies.
    pub sends_cookies: bool,
    /// Whether the server is always asked for permission first.
    pub is_careful: bool,
    /// The number of the place whose document asks, or 0.
    pub place: u32,
    /// The request it asks a server for permission for, if it does only that.
    pub asker: Option<Box<Request>>,
    /// The address of the style sheet that asks, if one does.
    pub sheet: Option<String>,
    /// The number service workers know the window or worker by that asks, or
    /// 0 if none is to answer.
    pub client: u32,
    /// Why it must not be sent, if the page may not ask for it.
    pub refusal: Option<&'static str>,
    /// Whether it is for a document that is loaded again or that the history
    /// leads to.
    pub visit: Visit,
    /// Whether it goes on without the window that asks.
    pub is_lasting: bool,
    /// Whether cookies for its own site only stay behind: it is asked for
    /// from, or came by way of, another site.
    pub is_foreign: bool,
    /// Whether it is for the document of a window that is inside no other.
    pub is_top: bool,
    /// What the document that asks demands of what it embeds.
    pub embedding: Embedding,
    /// The site of the pages around the request, if it is made in a page.
    pub site: Option<Site>,
    /// What programs are told made it, or nothing if they are not told of it.
    pub initiator: &'static str,
    /// Whether the page is not drawn before the response is there.
    pub is_blocking: bool,
    /// Whether it asks for a module, which a page loads only once no matter how
    /// it is asked for.
    pub is_module: bool,
    /// What was behind a `blob:` address when the request was made, which it
    /// keeps after the address is revoked.
    pub blob: Option<crate::files::Blob>,
    /// Its origin before redirects between other origins hid it, which is
    /// still the one that the policy of a resource is held against.
    pub untainted_origin: Option<String>,
}

/// The numbers of the place and of the window or worker that ask for something.
pub type Asker = (u32, u32);

/// Why a document is asked for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Visit {
    /// It is new.
    #[default]
    New,
    /// It is loaded again.
    Reload,
    /// It was shown before.
    History,
}

impl Request {
    /// Asks for an address on behalf of nobody.
    pub fn get(url: Url, destination: &'static str) -> Request {
        Request {
            url,
            method: "GET".to_owned(),
            headers: Vec::new(),
            own_headers: Vec::new(),
            in_pieces: false,
            is_paced: false,
            body: None,
            is_blob_body: false,
            destination,
            api: "Fetch",
            mode: Mode::NoCors,
            credentials: Credentials::Include,
            redirect: Redirect::Follow,
            origin: "null".to_owned(),
            referrer: None,
            policy: String::new(),
            cache: "default".to_owned(),
            sends_cookies: true,
            is_careful: false,
            place: 0,
            asker: None,
            sheet: None,
            refusal: None,
            client: 0,
            visit: Visit::New,
            is_lasting: false,
            is_foreign: false,
            is_top: false,
            embedding: Embedding::Open,
            site: None,
            initiator: "",
            is_blocking: false,
            is_module: false,
            blob: None,
            untainted_origin: None,
        }
    }

    /// Returns the request as one that programs are told of as made by
    /// something.
    #[must_use]
    pub fn made_by(mut self, initiator: &'static str) -> Request {
        self.initiator = initiator;
        self
    }

    /// Reports whether another request of the same global object is for the same
    /// thing, so that one answer does for both.
    pub fn is_same(&self, other: &Request) -> bool {
        self.api == other.api
            && self.client == other.client
            && self.place == other.place
            && self.url == other.url
            && self.destination == other.destination
            && self.is_module == other.is_module
            && (self.is_module
                || self.mode == other.mode
                    && self.credentials == other.credentials
                    && self.policy == other.policy)
    }

    /// Returns what tells the global object that asks from others.
    fn asker_key(&self) -> Asker {
        (self.place, self.client)
    }

    /// Reports whether what is told about it is left to those who get the
    /// response: it is for a document or a worker.
    fn is_handed_on(&self) -> bool {
        self.mode == Mode::Navigate && self.place != 0 || self.destination == "worker"
    }

    /// Returns the request for what an element with a `crossorigin` attribute
    /// loads.
    #[must_use]
    pub fn shared_with(mut self, cross_origin: Option<&str>) -> Request {
        if let Some(value) = cross_origin {
            self.mode = Mode::Cors;
            self.credentials = if value.eq_ignore_ascii_case("use-credentials") {
                Credentials::Include
            } else {
                Credentials::SameOrigin
            };
        }
        self
    }

    /// Returns the request for an address in a style that asks for something.
    #[must_use]
    pub fn asking(self, asks: &css::asks::Asks) -> Request {
        let mut made = match asks.cross_origin {
            Some(own) => self.shared_with(Some(own)),
            None => self,
        };
        if let Some(policy) = asks.policy {
            made.policy = policy.to_owned();
        }
        made
    }
}

/// How much of a response a page may see.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tainting {
    /// All.
    #[default]
    Basic,
    /// The headers the server allows.
    Cors,
    /// Nothing.
    Opaque,
    /// Nothing but that the server named another address.
    Redirect,
}

/// How the address of something relates to who asks for it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Relation {
    /// Both have one origin.
    #[default]
    SameOrigin,
    /// Both have one owner and one scheme.
    SameSite,
    /// Neither is so.
    CrossSite,
}

impl Relation {
    /// Relates an address to the origin that asks for it.
    fn of(url: &Url, origin: &str) -> Relation {
        if url.origin() == origin {
            return Relation::SameOrigin;
        }
        let asker = Url::parse(origin, None).and_then(|url| Origin::of(&url));
        let target = Origin::of(url);
        match asker.zip(target) {
            Some((asker, target)) if asker.is_same_site(&target) => Relation::SameSite,
            _ => Relation::CrossSite,
        }
    }

    /// Returns what `Sec-Fetch-Site` calls it.
    fn name(self) -> &'static str {
        match self {
            Relation::SameOrigin => "same-origin",
            Relation::SameSite => "same-site",
            Relation::CrossSite => "cross-site",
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
    /// How much of it the page may see.
    pub tainting: Tainting,
    /// Whether the server named another address on the way.
    pub is_redirected: bool,
    /// Whether an address on the way had another origin than who asked.
    pub is_crossed: bool,
    /// Whether the body comes later, in pieces.
    pub is_partial: bool,
    /// Whether a service worker returned it.
    pub is_served: bool,
    /// When its parts happened, if it came over the network.
    pub trip: Option<Box<Trip>>,
    /// What is to be told about a request for a document or worker.
    pub record: Option<Box<Record>>,
}

/// Adds an address to bytes for another process.
pub fn pack_url(url: &Url, out: &mut Vec<u8>) {
    url.to_string().pack(out);
}

/// Reads an address of another process.
pub fn unpack_url(input: &mut Input) -> Option<Url> {
    Url::parse(&String::unpack(input)?, None)
}

ipc::pack_enum!(Tainting {
    0 => Basic,
    1 => Cors,
    2 => Opaque,
    3 => Redirect,
});

impl Pack for Response {
    fn pack(&self, out: &mut Vec<u8>) {
        pack_url(&self.url, out);
        self.status.pack(out);
        self.status_text.pack(out);
        self.headers.pack(out);
        self.body.pack(out);
        self.tainting.pack(out);
        self.is_redirected.pack(out);
    }

    fn unpack(input: &mut Input) -> Option<Self> {
        let url = unpack_url(input)?;
        let status = u16::unpack(input)?;
        let status_text = String::unpack(input)?;
        let headers = Pack::unpack(input)?;
        let body = Pack::unpack(input)?;
        Some(Response {
            status_text,
            tainting: Pack::unpack(input)?,
            is_redirected: Pack::unpack(input)?,
            ..Response::new(url, status, headers, body)
        })
    }
}

/// A part of a response.
#[derive(Clone, Debug)]
pub enum Piece {
    /// All but the body.
    Start(Response),
    /// A part of the body.
    Data(Vec<u8>),
    /// The body is complete.
    End(Ending),
    /// There is no response, or it broke off.
    Failed(String),
}

/// Follows a response that comes in pieces.
pub struct Flow {
    /// Cells that must stay alive.
    pub held: Vec<AnyGc>,
    /// What to do with a piece.
    work: std::rc::Rc<dyn Fn(&Web, &[AnyGc], Piece)>,
    /// The service worker the response comes from.
    server: Option<Arc<Version>>,
    /// The number of the window or worker that follows it, or 0 if it goes on
    /// without that.
    client: u32,
    /// What programs will be told about it, with who asked.
    record: Option<(Asker, Box<Record>)>,
}

/// Reports whether an address has a port no page may use.
pub fn is_blocked_port(url: &Url) -> bool {
    const PORTS: [u16; 83] = [
        0, 1, 7, 9, 11, 13, 15, 17, 19, 20, 21, 22, 23, 25, 37, 42, 43, 53, 69, 77, 79, 87, 95,
        101, 102, 103, 104, 109, 110, 111, 113, 115, 117, 119, 123, 135, 137, 139, 143, 161, 179,
        389, 427, 465, 512, 513, 514, 515, 526, 530, 531, 532, 540, 548, 554, 556, 563, 587, 601,
        636, 989, 990, 993, 995, 1719, 1720, 1723, 2049, 3659, 4045, 4190, 5060, 5061, 6000, 6566,
        6665, 6666, 6667, 6668, 6669, 6679, 6697, 10080,
    ];
    url.port()
        .is_some_and(|port| PORTS.binary_search(&port).is_ok())
}

impl Response {
    /// Makes the response of a server.
    pub fn new(url: Url, status: u16, headers: Vec<(String, String)>, body: Vec<u8>) -> Response {
        Response {
            url,
            status,
            status_text: String::new(),
            headers,
            body,
            tainting: Tainting::Basic,
            is_redirected: false,
            is_crossed: false,
            is_partial: false,
            is_served: false,
            trip: None,
            record: None,
        }
    }

    /// Returns the first header with a name.
    pub fn header(&self, name: &str) -> Option<&str> {
        let mut headers = self.headers.iter();
        let found = headers.find(|(known, _)| known.eq_ignore_ascii_case(name));
        found.map(|(_, value)| value.as_str())
    }

    /// Returns all headers with a name.
    pub fn all<'r>(&'r self, name: &'r str) -> impl Iterator<Item = &'r str> {
        let headers = self.headers.iter();
        let named = headers.filter(move |(known, _)| known.eq_ignore_ascii_case(name));
        named.map(|(_, value)| value.as_str())
    }

    /// Reports whether the status is one of success.
    pub fn is_ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// Returns the type of the content.
    pub fn mime(&self) -> Option<Mime> {
        Mime::from_headers(self.all("content-type"))
    }
}

/// A response, or why there is none.
pub type Outcome = Result<Response, String>;

/// What to do with a response.
pub type Work = Box<dyn FnOnce(&Web, &[AnyGc], Outcome)>;

/// Something that was asked for.
pub struct Waiting {
    /// Cells that must stay alive.
    pub held: Vec<AnyGc>,
    /// What to do with the response.
    work: Work,
    /// What else is done with it, with cells that must stay alive.
    pub others: Vec<(Vec<AnyGc>, Work)>,
    /// The request as it was made, if no element asks for it yet.
    early: Option<Box<Request>>,
    /// The request as it is now.
    request: Request,
    /// How often the server named another address.
    hops: u32,
    /// The origin that asked first.
    asker: String,
    /// The most distant relation of an address left behind to that origin.
    left: Relation,
    /// How much of the response the page may see.
    tainting: Tainting,
    /// Whether the permission of the server is being asked for.
    is_asking: bool,
    /// Whether the server gave its permission.
    is_allowed: bool,
    /// Whether the page waits and nothing else happens meanwhile.
    is_blocking: bool,
    /// Whether no service worker is asked anymore.
    is_passed: bool,
    /// The service worker that is being asked.
    server: Option<Arc<Version>>,
    /// What that returned until now if all of it is wanted at once.
    coming: Option<Box<Response>>,
    /// What programs will be told about it.
    record: Option<Box<Record>>,
    /// The permission the server just gave, to be kept for later requests.
    grant: Option<Grant>,
}

/// Makes one line of the headers that share a name, however it is written,
/// under the name that came first.
fn fold_repeats(headers: &mut Vec<(String, String)>) {
    let mut places = FastMap::default();
    let mut folded: Vec<(String, String)> = Vec::with_capacity(headers.len());
    for (name, value) in headers.drain(..) {
        let place = *places
            .entry(name.to_ascii_lowercase())
            .or_insert(folded.len());
        match folded.get_mut(place) {
            Some((_, all)) => {
                all.push_str(", ");
                all.push_str(&value);
            }
            None => folded.push((name, value)),
        }
    }
    *headers = folded;
}

/// The most permissions of servers that are kept.
const MOST_GRANTS: usize = 256;

/// What a server allowed when it was asked before a request.
pub struct Grant {
    /// The origin it allowed it to.
    origin: String,
    /// The address it was asked about.
    url: String,
    /// Whether the request sends what tells who asks.
    with_cookies: bool,
    /// The methods it named.
    methods: Vec<String>,
    /// The headers it named.
    headers: Vec<String>,
    /// Until when it holds.
    ends: Instant,
}

impl Grant {
    /// Reports whether a method and headers of these names are among what was
    /// allowed.
    fn covers(&self, method: &str, names: &[String]) -> bool {
        let any = |list: &[String]| !self.with_cookies && list.iter().any(|item| item == "*");
        let is_known = ["GET", "HEAD", "POST"].contains(&method)
            || self.methods.iter().any(|known| known == method);
        (is_known || any(&self.methods))
            && names.iter().all(|name| {
                let mut known = self.headers.iter();
                known.any(|known| known.eq_ignore_ascii_case(name))
                    || (any(&self.headers) && name != "authorization")
            })
    }
}

/// Reports whether a header can be sent to anybody.
pub fn is_safe_header(name: &str, value: &str) -> bool {
    if value.len() > 128 {
        return false;
    }
    let is_strange = |c: char| (c < ' ' && c != '\t') || "\"():<>?@[\\]{}\x7f".contains(c);
    match name.to_ascii_lowercase().as_str() {
        "accept" => !value.contains(is_strange),
        "accept-language" | "content-language" => value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || " *,-.;=".contains(c)),
        "content-type" => {
            const KNOWN: [&str; 3] = [
                "application/x-www-form-urlencoded",
                "multipart/form-data",
                "text/plain",
            ];
            let kind = Mime::parse(value);
            !value.contains(is_strange) && kind.is_some_and(|kind| KNOWN.contains(&&*kind.essence))
        }
        "range" => {
            let range = value
                .strip_prefix("bytes=")
                .and_then(|range| range.split_once('-'));
            range.is_some_and(|(start, end)| {
                let is_number = |text: &str| text.bytes().all(|byte| byte.is_ascii_digit());
                !start.is_empty()
                    && is_number(start)
                    && is_number(end)
                    && single_range(value).is_some()
            })
        }
        _ => false,
    }
}

/// Reports whether an address cannot be read or changed on the way.
pub fn is_trustworthy(url: &Url) -> bool {
    let host = url.hostname();
    ["https", "wss", "file"].contains(&url.scheme())
        || host == "localhost"
        || host.ends_with(".localhost")
        || host.starts_with("127.")
        || host == "[::1]"
}

/// Returns the client hints of a browser that was not told to pretend
/// otherwise, for one that calls itself `agent`.
pub fn default_hints(agent: &str) -> Vec<(&'static str, String)> {
    let version = agent.split_once("Chrome/").map_or("", |(_, rest)| rest);
    let major = version.split('.').next().unwrap_or_default();
    vec![
        (
            "Sec-CH-UA",
            format!("\"Chromium\";v=\"{major}\", \"Not.A/Brand\";v=\"99\""),
        ),
        ("Sec-CH-UA-Mobile", "?0".to_owned()),
        ("Sec-CH-UA-Platform", "\"Linux\"".to_owned()),
    ]
}

/// Returns what the server is told about the page that asks.
pub fn referrer_for(request: &Request) -> Option<String> {
    let from = request.referrer.as_ref()?;
    if !["http", "https"].contains(&from.scheme()) {
        return None;
    }
    let is_same = from.origin() == request.url.origin();
    let is_downgrade = is_trustworthy(from) && !is_trustworthy(&request.url);
    let full = || {
        let mut url = from.without_fragment();
        url.clear_credentials();
        let text = url.to_string();
        if text.len() > 4096 {
            format!("{}/", from.origin())
        } else {
            text
        }
    };
    let origin = || format!("{}/", from.origin());
    match request.policy.as_str() {
        "no-referrer" => None,
        "unsafe-url" => Some(full()),
        "origin" => Some(origin()),
        "same-origin" => is_same.then(full),
        "strict-origin" => (!is_downgrade).then(origin),
        "no-referrer-when-downgrade" => (!is_downgrade).then(full),
        "origin-when-cross-origin" => Some(if is_same { full() } else { origin() }),
        _ if is_same => Some(full()),
        _ => (!is_downgrade).then(origin),
    }
}

impl Response {
    /// Returns what its server says about how much others are told of it, or
    /// nothing if it says nothing that browsers know.
    pub fn referrer_policy(&self) -> Option<String> {
        let given = self.all("referrer-policy").flat_map(split_list);
        let last = given.filter(|policy| is_policy(policy)).last();
        last.map(str::to_owned)
    }
}

/// Reports whether a text is a policy about referrers.
pub fn is_policy(text: &str) -> bool {
    [
        "no-referrer",
        "no-referrer-when-downgrade",
        "same-origin",
        "origin",
        "strict-origin",
        "origin-when-cross-origin",
        "strict-origin-when-cross-origin",
        "unsafe-url",
    ]
    .contains(&text)
}

/// Reads an address that has all in it. Returns its type and content.
pub fn read_data_url(url: &Url) -> Option<(Mime, Vec<u8>)> {
    let text = url.without_fragment().to_string();
    let (kind, data) = text.strip_prefix("data:")?.split_once(',')?;
    let mut body = url::percent_decode(data.as_bytes());
    let mut kind = kind
        .trim_matches([' ', '\t', '\n', '\x0c', '\r'])
        .to_owned();
    let marked = kind.rfind(';').filter(|at| {
        kind[at + 1..]
            .trim_start_matches(' ')
            .eq_ignore_ascii_case("base64")
    });
    if let Some(at) = marked {
        body = crate::coding::from_base64(&body)?;
        kind.truncate(at);
    }
    if kind.starts_with(';') {
        kind.insert_str(0, "text/plain");
    }
    let plain = || Mime {
        essence: "text/plain".to_owned(),
        parameters: vec![("charset".to_owned(), "US-ASCII".to_owned())],
    };
    Some((Mime::parse(&kind).unwrap_or_else(plain), body))
}

impl Waiting {
    /// Reports whether the address is of another origin than the page.
    fn is_cross(&self) -> bool {
        self.request.url.origin() != self.request.origin
    }

    /// Reports whether the server must be asked for permission first.
    fn needs_permission(&self) -> bool {
        let is_simple = ["GET", "HEAD", "POST"].contains(&&*self.request.method);
        !is_simple || !self.unsafe_names().is_empty() || self.request.is_careful
    }

    /// Returns the names of headers the server must allow. Those that could
    /// be sent to anybody are among them when their values are too long
    /// together.
    fn unsafe_names(&self) -> Vec<String> {
        let headers = self.request.headers.iter();
        let safe = headers
            .clone()
            .filter(|(name, value)| is_safe_header(name, value));
        let is_long = safe.map(|(_, value)| value.len()).sum::<usize>() > 1024;
        let mut names: Vec<String> = headers
            .filter(|(name, value)| is_long || !is_safe_header(name, value))
            .map(|(name, _)| name.to_ascii_lowercase())
            .collect();
        names.sort();
        names.dedup();
        names
    }

    /// Checks that the server lets the page see a response.
    fn is_shared(&self, response: &Response) -> bool {
        let allowed: Vec<&str> = response.all("access-control-allow-origin").collect();
        let with_cookies = self.request.credentials == Credentials::Include;
        match allowed[..] {
            ["*"] if !with_cookies => true,
            [origin] if origin == self.request.origin => {
                let allows = response.header("access-control-allow-credentials");
                !with_cookies || allows == Some("true")
            }
            _ => false,
        }
    }

    /// Returns what a server allows with its answer to the question for
    /// permission, if it gives any.
    fn grant_of(&self, response: &Response) -> Option<Grant> {
        if !response.is_ok() || !self.is_shared(response) {
            return None;
        }
        let list = |name: &str| -> Option<Vec<String>> {
            let values = response.all(name).flat_map(split_list);
            values
                .filter(|item| !item.is_empty())
                .map(|item| is_token_text(item).then(|| item.to_owned()))
                .collect()
        };
        let given = response.header("access-control-max-age");
        let seconds = given.and_then(|text| text.trim().parse::<i64>().ok());
        let seconds = seconds.unwrap_or(5).clamp(0, 7200);
        Some(Grant {
            origin: self.request.origin.clone(),
            url: self.request.url.to_string(),
            with_cookies: self.request.credentials == Credentials::Include,
            methods: list("access-control-allow-methods")?,
            headers: list("access-control-allow-headers")?,
            ends: Instant::now() + Duration::from_secs(seconds.unsigned_abs()),
        })
    }

    /// Returns the most distant relation of any address on the way to the
    /// origin that asked. Nothing relates to what a user asked for.
    fn relation(&self) -> Relation {
        if self.asker == "null" && self.request.referrer.is_none() {
            return Relation::SameOrigin;
        }
        self.left.max(Relation::of(&self.request.url, &self.asker))
    }

    /// Returns the request as it is sent, or the one that asks for permission.
    fn packed(&self, is_asking: bool) -> Request {
        let mut request = self.request.clone();
        let relation = self.relation();
        request.is_foreign |= relation == Relation::CrossSite;
        let is_cross = self.is_cross();
        request.sends_cookies = match request.credentials {
            Credentials::Omit => false,
            Credentials::Include => {
                request.mode != Mode::NoCors
                    || request.embedding != Embedding::Credentialless
                    || !is_cross
            }
            Credentials::SameOrigin => !is_cross && self.tainting == Tainting::Basic,
        };
        let is_cors = self.tainting == Tainting::Cors;
        if is_asking {
            let names = self.unsafe_names();
            request.headers = vec![
                ("Accept".to_owned(), "*/*".to_owned()),
                ("Access-Control-Request-Method".to_owned(), request.method),
            ];
            if !names.is_empty() {
                let name = "Access-Control-Request-Headers".to_owned();
                request.headers.push((name, names.join(",")));
            }
            request.asker = Some(Box::new(self.packed(false)));
            request.method = "OPTIONS".to_owned();
            request.body = None;
            request.sends_cookies = false;
        }
        let mut add = |name: &str, value: &str| {
            let has = |(known, _): &(String, String)| known.eq_ignore_ascii_case(name);
            if !request.headers.iter().any(has) {
                request.headers.push((name.to_owned(), value.to_owned()));
            }
        };
        let is_quiet = ["GET", "HEAD"].contains(&&*self.request.method);
        if !is_asking {
            for (name, value) in &self.request.own_headers {
                add(name, value);
            }
        }
        add("Accept", accept_of(request.destination));
        if is_cors || !is_quiet {
            let is_hidden = !is_cors
                && match self.request.policy.as_str() {
                    "no-referrer" => true,
                    "same-origin" => is_cross,
                    _ => false,
                };
            let origin = if is_hidden {
                "null"
            } else {
                &self.request.origin
            };
            add("Origin", origin);
        }
        if let Some(referrer) = referrer_for(&self.request) {
            add("Referer", &referrer);
        }
        if is_trustworthy(&self.request.url) {
            let destination = match request.destination {
                "" => "empty",
                other => other,
            };
            add("Sec-Fetch-Dest", destination);
            add("Sec-Fetch-Mode", self.request.mode.name());
            let is_typed = self.request.referrer.is_none() && self.request.mode == Mode::Navigate;
            let site = if is_typed { "none" } else { relation.name() };
            add("Sec-Fetch-Site", site);
            let is_crossing = matches!(relation, Relation::CrossSite);
            if is_crossing && self.request.credentials == Credentials::Include {
                add("Sec-Fetch-Storage-Access", "none");
            }
        }
        fold_repeats(&mut request.headers);
        request
    }

    /// Makes the referrer of the request what the server now asked was told, so
    /// that the next one is told no more than that. A referrer that was kept
    /// back stays so.
    fn settle_referrer(&mut self) {
        if self.request.referrer.is_some() {
            let told = referrer_for(&self.request);
            let told = told.and_then(|text| Url::parse(&text, None));
            self.request.referrer = Some(told.unwrap_or_else(crate::document::blank));
        }
    }

    /// Goes to the address a server named. Returns why that is not possible.
    fn follow(&mut self, response: &Response, location: &str) -> Result<(), &'static str> {
        self.hops += 1;
        if self.hops > MOST_REDIRECTS {
            return Err("net::ERR_TOO_MANY_REDIRECTS");
        }
        self.left = self.relation();
        let from = self.request.url.clone();
        self.settle_referrer();
        let request = &mut self.request;
        let mut url = Url::parse(location, Some(&request.url)).ok_or("a broken redirect")?;
        if url.fragment().is_none() {
            url.set_raw_fragment(request.url.fragment().map(str::to_owned));
        }
        if !["http", "https"].contains(&url.scheme()) {
            return Err("a redirect to somewhere else");
        }
        let is_leaving = url.origin() != request.url.origin();
        let is_cross = request.url.origin() != request.origin;
        if request.mode == Mode::Cors && url.has_credentials() && (is_leaving || is_cross) {
            return Err("a redirect with a password");
        }
        if is_leaving && is_cross && self.tainting != Tainting::Basic {
            let before = std::mem::replace(&mut request.origin, "null".to_owned());
            request.untainted_origin.get_or_insert(before);
        }
        let turns = match response.status {
            303 => !["GET", "HEAD"].contains(&&*request.method),
            301 | 302 => request.method == "POST",
            _ => false,
        };
        if turns {
            request.method = "GET".to_owned();
            request.body = None;
            request.headers.retain(|(name, _)| {
                let name = name.to_ascii_lowercase();
                !name.starts_with("content-")
            });
        }
        if is_leaving {
            let is_secret = |name: &str| name.eq_ignore_ascii_case("authorization");
            request.headers.retain(|(name, _)| !is_secret(name));
        }
        for policy in response.all("referrer-policy").flat_map(split_list) {
            if is_policy(policy) {
                request.policy = policy.to_owned();
            }
        }
        request.url = url;
        self.is_allowed = false;
        if let Some(record) = &mut self.record {
            record.turn(&self.request, &from, response);
        }
        Ok(())
    }
}

/// What to do next for a request.
#[expect(clippy::large_enum_variant, reason = "it never leaves the stack")]
enum Next {
    /// Send this.
    Send(Request),
    /// It is over.
    Done(Outcome),
    /// Ask a service worker.
    Serve(Arc<Version>, Box<Asked>),
}

impl Web {
    /// Returns a request of a document.
    pub fn request(&self, document: NodeRef, url: Url, destination: &'static str) -> Request {
        let mut request = Request::get(url, destination);
        request.blob = self.blob_behind(&request.url);
        if let Some(global) = self.global_for(document) {
            request.origin = self.origin_of(global);
            let scope = self.scope_of(global);
            request.site = Some(self.site_around(global));
            if let Some(scope) = scope {
                request.embedding = self.embedding_of(global);
                request.client = scope.visitor.get();
            }
            if let Some(window) = scope.and_then(|scope| scope.window.as_ref()) {
                request.place = window.place.id;
            }
        }
        if let Some(global) = self.global_for(document) {
            let parent = self.parent_of(global);
            request.is_top = parent.is_none();
            let own = Url::parse(&request.origin, None);
            let target = own.as_ref().unwrap_or(&request.url);
            request.is_foreign = self.is_under_strangers(parent, target);
        }
        if let Some(info) = crate::document::info(document) {
            request.referrer = Some(self.referrer_url(document));
            request.policy = info.policy.borrow().clone();
        }
        request
    }

    /// Returns the address a document tells others about.
    pub fn referrer_url(&self, document: NodeRef) -> Url {
        let mut document = document;
        loop {
            let info = crate::document::info(document);
            let Some(info) = info else {
                return crate::document::blank();
            };
            let url = info.url.borrow().clone();
            let outer = (url.scheme() == "about")
                .then(|| info.global.get())
                .flatten()
                .and_then(|global| self.scope_of(global)?.window.as_ref()?.parent.get())
                .and_then(|parent| Some(self.scope_of(parent)?.window.as_ref()?.document()));
            match outer {
                Some(outer) => document = outer,
                None => return url,
            }
        }
    }

    /// Asks for something and does something with it once it is there. Returns
    /// the number of the request.
    pub fn fetch(
        &self,
        request: Request,
        held: Vec<AnyGc>,
        work: impl FnOnce(&Web, &[AnyGc], Outcome) + 'static,
    ) -> u32 {
        self.fetch_as(self.take_ticket(), request, held, work)
    }

    /// Does what [`Web::fetch`] does, but shares the answer with requests of the
    /// same document for the same thing that are under way.
    pub fn fetch_shared(
        &self,
        request: Request,
        held: Vec<AnyGc>,
        work: impl FnOnce(&Web, &[AnyGc], Outcome) + 'static,
    ) {
        let is_same =
            |waiting: &&mut Waiting| waiting.hops == 0 && waiting.request.is_same(&request);
        let mut fetches = self.roots.fetches.borrow_mut();
        if let Some(same) = fetches.values_mut().find(is_same) {
            same.others.push((held, Box::new(work)));
            if let Some(record) = same.record.as_mut().filter(|_| request.is_blocking) {
                record.is_blocking = true;
            }
            return;
        }
        drop(fetches);
        self.fetch(request, held, work);
    }

    /// Does what [`Web::fetch`] does for something that an element is going to
    /// ask for, which then takes the request over.
    pub fn fetch_early(
        &self,
        request: Request,
        held: Vec<AnyGc>,
        work: impl FnOnce(&Web, &[AnyGc], Outcome) + 'static,
    ) {
        let asked = Box::new(request.clone());
        let ticket = self.fetch(request, held, work);
        if let Some(waiting) = self.roots.fetches.borrow_mut().get_mut(&ticket) {
            waiting.early = Some(asked);
        }
    }

    /// Takes over a request that [`Web::fetch_early`] made and that is under way.
    /// Returns what is to be done with the answer if there is none.
    pub fn join_early(
        &self,
        request: &Request,
        held: Vec<AnyGc>,
        work: Work,
    ) -> Option<(Vec<AnyGc>, Work)> {
        let mut fetches = self.roots.fetches.borrow_mut();
        let is_same = |waiting: &&mut Waiting| {
            let early = waiting.early.as_ref();
            early.is_some_and(|early| early.is_same(request))
        };
        let Some(waiting) = fetches.values_mut().find(is_same) else {
            return Some((held, work));
        };
        waiting.early = None;
        waiting.held = held;
        waiting.work = work;
        if let Some(record) = waiting.record.as_mut().filter(|_| request.is_blocking) {
            record.is_blocking = true;
        }
        None
    }

    /// Does what [`Web::fetch`] does with a number that was taken before.
    pub fn fetch_as(
        &self,
        ticket: u32,
        request: Request,
        held: Vec<AnyGc>,
        work: impl FnOnce(&Web, &[AnyGc], Outcome) + 'static,
    ) -> u32 {
        self.start(ticket, request, held, Box::new(work), false);
        self.advance(ticket);
        ticket
    }

    /// Asks for something and does something with each part of the response.
    /// Returns the number of the request.
    pub fn fetch_pieces(
        &self,
        mut request: Request,
        held: Vec<AnyGc>,
        work: impl Fn(&Web, &[AnyGc], Piece) + 'static,
    ) -> u32 {
        request.in_pieces = true;
        let client = match request.is_lasting {
            true => 0,
            false => request.client,
        };
        let number = std::rc::Rc::new(std::cell::Cell::new(0));
        let inner = number.clone();
        let begin = move |web: &Web, _: &[AnyGc], outcome: Outcome| {
            let ticket = inner.get();
            let mut response = match outcome {
                Ok(response) => response,
                Err(why) => {
                    web.client.stop(ticket);
                    return web.piece(ticket, Piece::Failed(why));
                }
            };
            let is_partial = response.is_partial;
            let body = std::mem::take(&mut response.body);
            web.piece(ticket, Piece::Start(response));
            if !is_partial {
                if !body.is_empty() {
                    web.piece(ticket, Piece::Data(body));
                }
                web.piece(ticket, Piece::End(Ending::default()));
            }
        };
        let flow = Flow {
            held: held.clone(),
            work: std::rc::Rc::new(work),
            server: None,
            client,
            record: None,
        };
        let ticket = self.take_ticket();
        self.start(ticket, request, held, Box::new(begin), false);
        number.set(ticket);
        self.roots.flows.borrow_mut().insert(ticket, flow);
        self.advance(ticket);
        ticket
    }

    /// Hands over a part of a response.
    pub fn piece(&self, ticket: u32, piece: Piece) {
        let is_last = matches!(piece, Piece::End(_) | Piece::Failed(_));
        let found = {
            let mut flows = self.roots.flows.borrow_mut();
            let found = flows
                .get(&ticket)
                .map(|flow| (flow.held.clone(), flow.work.clone()));
            let record = is_last.then(|| flows.remove(&ticket)?.record).flatten();
            drop(flows);
            if let Some((asker, mut record)) = record {
                match &piece {
                    Piece::End(ending) => record.end(*ending, ending.encoded),
                    _ => record.fail(true),
                }
                self.note_request(asker, record);
            }
            found
        };
        if let Some((held, work)) = found {
            let held = List::from_vec(&self.heap, held);
            work(self, &held, piece);
            self.checkpoint();
        }
    }

    /// Hands over an answer that is there already as if it was fetched.
    pub fn answer(
        &self,
        ticket: u32,
        held: Vec<AnyGc>,
        outcome: Outcome,
        work: impl FnOnce(&Web, &[AnyGc], Outcome) + 'static,
    ) -> u32 {
        let request = Request::get(crate::document::blank(), "document");
        self.start(ticket, request, held, Box::new(work), false);
        self.queue_task(Vec::new(), move |web, _| web.finish(ticket, outcome));
        ticket
    }

    /// Asks for something and waits for it.
    pub fn fetch_now(&self, request: Request) -> Outcome {
        let result = std::rc::Rc::new(std::cell::RefCell::new(None));
        let inner = result.clone();
        let work = Box::new(move |_: &Web, _: &[AnyGc], outcome| {
            *inner.borrow_mut() = Some(outcome);
        });
        let ticket = self.take_ticket();
        self.start(ticket, request, Vec::new(), work, true);
        self.advance(ticket);
        while result.borrow().is_none() {
            if let Some(news) = self.mailbox.take_answer(ticket) {
                match news {
                    News::Piece(ticket, piece) => self.served_piece(ticket, piece),
                    News::Answer(ticket, answer) => self.answered(ticket, answer),
                    _ => {}
                }
                continue;
            }
            match self.client.wait(ticket) {
                Some(outcome) => self.handle(ticket, outcome),
                None if self.mailbox.is_stopped() => {
                    self.stop_fetch(ticket);
                    return Err("the worker ends".to_owned());
                }
                None => {}
            }
        }
        let outcome = result.borrow_mut().take();
        outcome.expect("the loop ended")
    }

    /// Returns a number for a new request.
    pub fn take_ticket(&self) -> u32 {
        let ticket = self.next_ticket.get();
        self.next_ticket.set(ticket + 1);
        ticket
    }

    /// Notes a new request.
    fn start(
        &self,
        ticket: u32,
        request: Request,
        held: Vec<AnyGc>,
        work: Work,
        is_blocking: bool,
    ) {
        let waiting = Waiting {
            record: Record::begin(&request),
            asker: request.origin.clone(),
            left: Relation::SameOrigin,
            held,
            work,
            others: Vec::new(),
            early: None,
            request,
            hops: 0,
            tainting: Tainting::Basic,
            is_asking: false,
            is_allowed: false,
            is_blocking,
            is_passed: false,
            server: None,
            coming: None,
            grant: None,
        };
        self.roots.fetches.borrow_mut().insert(ticket, waiting);
    }

    /// Forgets a request. Programs are told that it ended.
    pub fn stop_fetch(&self, ticket: u32) {
        self.drop_fetch(ticket, true);
    }

    /// Forgets a request. The flag tells whether programs hear that it ended.
    fn drop_fetch(&self, ticket: u32, tells: bool) {
        let mut asked = self.roots.fetches.borrow_mut().remove(&ticket);
        let mut coming = self.roots.flows.borrow_mut().remove(&ticket);
        let begun = coming.as_mut().and_then(|own| own.record.take());
        let has_begun = begun.is_some();
        let record = begun.or_else(|| {
            let own = asked.as_mut()?;
            let is_ours = !own.request.is_handed_on();
            let record = own.record.take().filter(|_| is_ours);
            Some((own.request.asker_key(), record?))
        });
        if let Some((asker, mut record)) = record.filter(|_| tells) {
            record.fail(has_begun);
            self.note_request(asker, record);
        }
        let server = asked.as_ref().and_then(|asked| asked.server.as_ref());
        let server = server.or_else(|| coming.as_ref()?.server.as_ref());
        if let Some(server) = server {
            let reply = (Arc::clone(&self.mailbox), ticket);
            tell(&server.mailbox, News::GiveUp(reply));
        }
        if asked.is_some() || coming.is_some() {
            self.client.stop(ticket);
        }
    }

    /// Forgets all requests of a window but those that go on without it.
    pub fn stop_fetches(&self, global: Obj) {
        let client = self.scope_of(global).map_or(0, |scope| scope.visitor.get());
        if client == 0 {
            return;
        }
        let mut tickets: Vec<u32> = Vec::new();
        for (ticket, asked) in self.roots.fetches.borrow().iter() {
            if asked.request.client == client && !asked.request.is_lasting {
                tickets.push(*ticket);
            }
        }
        for (ticket, flow) in self.roots.flows.borrow().iter() {
            if flow.client == client && !tickets.contains(ticket) {
                tickets.push(*ticket);
            }
        }
        tickets.sort_unstable();
        for ticket in tickets {
            self.drop_fetch(ticket, false);
        }
    }

    /// Sends a request or answers it without a server.
    fn advance(&self, ticket: u32) {
        let next = {
            let mut fetches = self.roots.fetches.borrow_mut();
            let Some(waiting) = fetches.get_mut(&ticket) else {
                return;
            };
            self.next_step(ticket, waiting)
        };
        match next {
            Next::Send(request) => self.client.fetch(ticket, request),
            Next::Serve(version, asked) => {
                self.client.passes(ticket, &asked.request);
                if version.give(News::Ask(asked)).is_err() {
                    let why = "the service worker ended".to_owned();
                    let news = News::Answer(ticket, Answer::Fail(why));
                    tell(&self.mailbox, news);
                }
            }
            Next::Done(outcome) => {
                let is_blocking = {
                    let fetches = self.roots.fetches.borrow();
                    fetches.get(&ticket).is_some_and(|it| it.is_blocking)
                };
                if is_blocking {
                    self.finish(ticket, outcome);
                } else {
                    self.queue_task(Vec::new(), move |web, _| web.finish(ticket, outcome));
                }
            }
        }
    }

    /// Finds out what to do for a request.
    fn next_step(&self, ticket: u32, waiting: &mut Waiting) -> Next {
        let url = waiting.request.url.clone();
        let request = &waiting.request;
        let fail = |message: &str| Next::Done(Err(message.to_owned()));
        let local = |kind: String, body: Vec<u8>| {
            let headers = vec![("Content-Type".to_owned(), kind)];
            let mut response = Response::new(url.clone(), 200, headers, body);
            response.status_text = "OK".to_owned();
            Next::Done(Ok(response))
        };
        match url.scheme() {
            "http" | "https" => {}
            "file" | "chrome-extension" | "devtools" => return Next::Send(request.clone()),
            "about" if url.path() == "blank" && request.mode == Mode::Navigate => {
                return local("text/html;charset=utf-8".to_owned(), Vec::new());
            }
            "data" => {
                return match read_data_url(&url) {
                    Some((kind, body)) => {
                        let body = if request.method == "HEAD" {
                            Vec::new()
                        } else {
                            body
                        };
                        let next = local(kind.to_string(), body);
                        if let Next::Done(Ok(response)) = &next {
                            self.client.made(ticket, request, response);
                        }
                        next
                    }
                    None => fail("the address is broken"),
                };
            }
            "blob" => return self.read_blob_url(request, local),
            _ => return fail("net::ERR_ABORTED"),
        }
        if let Some((version, asked)) = self.serve(ticket, waiting) {
            waiting.server = Some(Arc::clone(&version));
            if let Some(record) = &mut waiting.record {
                record.serve();
            }
            return Next::Serve(version, asked);
        }
        let request = &waiting.request;
        if is_blocked_port(&url) {
            return fail("net::ERR_UNSAFE_PORT");
        }
        let is_free = request.mode == Mode::Navigate;
        if is_free || (!waiting.is_cross() && waiting.tainting == Tainting::Basic) {
            return Next::Send(waiting.packed(false));
        }
        match request.mode {
            Mode::SameOrigin => return fail("the address is of another origin"),
            Mode::NoCors => {
                if request.redirect != Redirect::Follow {
                    return fail("redirects cannot be watched");
                }
                waiting.tainting = Tainting::Opaque;
            }
            _ => {
                waiting.tainting = Tainting::Cors;
                waiting.is_asking =
                    !waiting.is_allowed && waiting.needs_permission() && !self.is_granted(waiting);
            }
        }
        Next::Send(waiting.packed(waiting.is_asking))
    }

    /// Reports whether a server said before that it allows a request, so that
    /// it need not be asked again.
    fn is_granted(&self, waiting: &Waiting) -> bool {
        let request = &waiting.request;
        let url = request.url.to_string();
        let with_cookies = request.credentials == Credentials::Include;
        let names = waiting.unsafe_names();
        let now = Instant::now();
        self.roots.grants.borrow().iter().any(|grant| {
            grant.ends > now
                && grant.with_cookies == with_cookies
                && grant.origin == request.origin
                && grant.url == url
                && grant.covers(&request.method, &names)
        })
    }

    /// Keeps what a server allowed for as long as it said.
    fn keep_grant(&self, grant: Grant) {
        let now = Instant::now();
        let mut grants = self.roots.grants.borrow_mut();
        grants.retain(|kept| {
            kept.ends > now && (kept.url != grant.url || kept.origin != grant.origin)
        });
        if grants.len() >= MOST_GRANTS {
            grants.remove(0);
        }
        if grant.ends > now {
            grants.push(grant);
        }
    }

    /// Returns the service worker that is to answer a request, with what it is
    /// asked, if there is one.
    fn serve(&self, ticket: u32, waiting: &Waiting) -> Option<(Arc<Version>, Box<Asked>)> {
        if !self.shared.has_services()
            || self.bypasses_workers.get()
            || waiting.is_passed
            || waiting.is_asking
        {
            return None;
        }
        let request = &waiting.request;
        let is_document = request.mode == Mode::Navigate;
        let is_worker = ["worker", "sharedworker"].contains(&request.destination);
        let mut resulting = String::new();
        let mut preload = None;
        let document = match is_document {
            true => Some(self.window_at(request.place)?),
            false => None,
        };
        let key = match document {
            Some(global) => self.storage_key_of(&Origin::of(&request.url)?, self.parent_of(global)),
            None => self.storage_key(self.realm().global),
        };
        if is_document || is_worker {
            crate::service::container::adopt(self, &key);
        }
        let mut registry = open(&self.shared.services);
        let version = if is_document || is_worker {
            let global = document.unwrap_or_else(|| self.realm().global);
            let is_apart = is_document && self.is_apart(global);
            let found = registry.find(&key, &request.url).filter(|_| !is_apart);
            let found = found.filter(|own| own.active().is_some());
            let id = found.map(|own| own.id);
            if is_document {
                resulting = self.reserve_visitor(global, id);
            } else {
                let number = self.scope().visitor.get();
                resulting = registry.seen(number).map(|own| own.id.clone())?;
                registry.control(number, id);
            }
            let own = registry.registration(id?)?;
            if is_document && own.preload.0 {
                preload = Some(own.preload.1.clone());
            }
            own.active()?.clone()
        } else {
            registry.controller(request.client)?.clone()
        };
        if !version.handles_fetch.load(Ordering::Acquire) {
            return None;
        }
        let mut request = request.clone();
        let has = |(name, _): &(String, String)| name.eq_ignore_ascii_case("accept");
        if !request.headers.iter().any(has) {
            let accept = accept_of(request.destination).to_owned();
            request.headers.push(("Accept".to_owned(), accept));
        }
        if is_document {
            request.redirect = Redirect::Manual;
        }
        let client = registry.seen(request.client);
        let client = client.map(|own| own.id.clone()).unwrap_or_default();
        let asked = Asked {
            reply: (Arc::clone(&self.mailbox), ticket),
            request,
            client,
            resulting,
            preload,
        };
        drop(registry);
        crate::service::container::awake(self, &version);
        Some((version, Box::new(asked)))
    }

    /// Goes on with a request a service worker answered or let pass.
    pub fn answered(&self, ticket: u32, answer: Answer) {
        let (outcome, request) = {
            let mut fetches = self.roots.fetches.borrow_mut();
            let Some(waiting) = fetches.get_mut(&ticket) else {
                return;
            };
            let server = waiting.server.take();
            let outcome = match answer {
                Answer::Pass => {
                    waiting.is_passed = true;
                    None
                }
                Answer::Give(response) if response.is_partial && !waiting.request.in_pieces => {
                    waiting.coming = Some(response);
                    waiting.server = server;
                    return;
                }
                Answer::Give(response) => {
                    if response.is_partial
                        && let Some(flow) = self.roots.flows.borrow_mut().get_mut(&ticket)
                    {
                        flow.server = server;
                    }
                    judge_served(waiting, *response)
                }
                Answer::Fail(why) => Some(Err(why)),
            };
            (outcome, waiting.request.clone())
        };
        match outcome {
            Some(outcome) => {
                self.client.served(ticket, &request, &outcome);
                self.finish(ticket, outcome);
            }
            None => self.advance(ticket),
        }
        self.checkpoint();
    }

    /// Takes a part of what a service worker returns.
    pub fn served_piece(&self, ticket: u32, piece: Piece) {
        let whole = {
            let mut fetches = self.roots.fetches.borrow_mut();
            let coming = fetches
                .get_mut(&ticket)
                .and_then(|waiting| waiting.coming.as_mut());
            match (coming, piece) {
                (None, piece) => {
                    drop(fetches);
                    return self.piece(ticket, piece);
                }
                (Some(own), Piece::Data(bytes)) => {
                    own.body.extend_from_slice(&bytes);
                    return;
                }
                (Some(_), Piece::Failed(why)) => Answer::Fail(why),
                (Some(_), _) => {
                    let own = fetches.get_mut(&ticket).and_then(|own| own.coming.take());
                    let Some(mut own) = own else { return };
                    own.is_partial = false;
                    Answer::Give(own)
                }
            }
        };
        self.answered(ticket, whole);
    }

    /// Returns what a `blob:` address stands for now, if it is one that was
    /// given out and not revoked.
    pub(crate) fn blob_behind(&self, url: &Url) -> Option<crate::files::Blob> {
        if url.scheme() != "blob" {
            return None;
        }
        let name = url.without_fragment().to_string();
        crate::shared::lock(&self.shared.blobs).get(&name).cloned()
    }

    /// Returns what is behind the address of a `Blob`.
    fn read_blob_url(
        &self,
        request: &Request,
        local: impl FnOnce(String, Vec<u8>) -> Next,
    ) -> Next {
        let fail = |message: &str| Next::Done(Err(message.to_owned()));
        let blob = request.blob.clone();
        let blob = blob.or_else(|| self.blob_behind(&request.url));
        let Some(blob) = blob.filter(|_| request.method == "GET") else {
            return fail("there is no such blob");
        };
        let bytes = blob.bytes();
        let ranges = request.headers.iter();
        let mut ranges = ranges.filter(|(name, _)| name.eq_ignore_ascii_case("range"));
        let length = ("Content-Length".to_owned(), bytes.len().to_string());
        let Some((_, range)) = ranges.next() else {
            let kind = Some(blob.kind.clone()).filter(|kind| Mime::parse(kind).is_some());
            let mut done = local(kind.unwrap_or_default(), bytes.to_vec());
            if let Next::Done(Ok(response)) = &mut done {
                response.headers.insert(0, length);
            }
            return done;
        };
        let Some((start, end)) = single_range(range) else {
            return fail("the range is broken");
        };
        let last = bytes.len().saturating_sub(1);
        let (start, end) = match (start, end) {
            (Some(start), end) => (start, end.map_or(last, |end| end.min(last))),
            (None, Some(count)) => (bytes.len().saturating_sub(count), last),
            (None, None) => return fail("the range is broken"),
        };
        let part = bytes.get(start..=end).filter(|_| start < bytes.len());
        let Some(part) = part else {
            return fail("the range is outside of the blob");
        };
        let mut done = local(blob.kind.clone(), part.to_vec());
        if let Next::Done(Ok(response)) = &mut done {
            let range = format!("bytes {start}-{end}/{}", bytes.len());
            response.status = 206;
            response.status_text = "Partial Content".to_owned();
            let length = ("Content-Length".to_owned(), part.len().to_string());
            response.headers.insert(0, length);
            response.headers.push(("Content-Range".to_owned(), range));
        }
        done
    }

    /// Hands over what was asked for.
    pub fn fetched(&self, ticket: u32, outcome: Outcome) {
        self.handle(ticket, outcome);
        self.checkpoint();
    }

    /// Looks at what a server returned.
    fn handle(&self, ticket: u32, outcome: Outcome) {
        let (result, refused) = {
            let mut fetches = self.roots.fetches.borrow_mut();
            let Some(waiting) = fetches.get_mut(&ticket) else {
                return;
            };
            match outcome {
                Ok(response) => {
                    let result = judge(waiting, response);
                    if let Some(grant) = waiting.grant.take() {
                        self.keep_grant(grant);
                    }
                    let is_refused = matches!(result, Some(Err(_)));
                    (result, is_refused.then(|| waiting.request.clone()))
                }
                Err(message) => (Some(Err(message)), None),
            }
        };
        self.report_refusal(ticket, result.as_ref());
        if let Some((request, outcome)) = refused.as_ref().zip(result.as_ref()) {
            self.client.served(ticket, request, outcome);
        }
        match result {
            Some(outcome) => self.finish(ticket, outcome),
            None => self.advance(ticket),
        }
    }

    /// Tells the console of the window that asked if a server did not let
    /// its page read a response.
    fn report_refusal(&self, ticket: u32, result: Option<&Outcome>) {
        let Some(Err(why)) = result else {
            return;
        };
        let reason = match why.as_str() {
            "the server does not share the response" => {
                "No 'Access-Control-Allow-Origin' header is present on the requested resource."
            }
            "the server gave no permission" => {
                "Response to preflight request doesn't pass access control check."
            }
            _ => return,
        };
        let asked = {
            let fetches = self.roots.fetches.borrow();
            fetches.get(&ticket).map(|waiting| {
                let request = &waiting.request;
                let text = format!(
                    "Access to fetch at '{}' from origin '{}' has been blocked by CORS policy: {reason}",
                    request.url, request.origin
                );
                (request.place, text)
            })
        };
        let Some((place, text)) = asked else {
            return;
        };
        let window = self.window_at(place);
        if let Some(scope) = window.and_then(|window| self.scope_of(window)) {
            self.report_to_console(scope.document(), "javascript", &text);
        }
    }

    /// Ends a request.
    fn finish(&self, ticket: u32, mut outcome: Outcome) {
        let waiting = self.roots.fetches.borrow_mut().remove(&ticket);
        if let Some(mut waiting) = waiting {
            if waiting.is_asking {
                self.client.served(ticket, &waiting.request, &outcome);
            }
            if let Some(record) = waiting.record.take() {
                self.record_outcome(ticket, &waiting.request, record, &mut outcome);
            }
            if let Ok(response) = &mut outcome {
                response.trip = None;
            }
            let shared = waiting.others.into_iter();
            let all: Vec<_> = shared
                .map(|(held, work)| (List::from_vec(&self.heap, held), work, outcome.clone()))
                .collect();
            let held = List::from_vec(&self.heap, waiting.held);
            (waiting.work)(self, &held, outcome);
            for (held, work, outcome) in all {
                work(self, &held, outcome);
            }
        }
    }

    /// Completes what programs are told about a request. For one whose body is
    /// still to come that waits until it is there, and what led to a document or
    /// worker is left to those who show or run it.
    fn record_outcome(
        &self,
        ticket: u32,
        request: &Request,
        mut record: Box<Record>,
        outcome: &mut Outcome,
    ) {
        let asker = request.asker_key();
        let seen = outcome.as_mut().ok();
        let Some(response) = seen.filter(|own| own.tainting != Tainting::Redirect) else {
            record.fail(false);
            if !request.is_handed_on() {
                self.note_request(asker, record);
            }
            return;
        };
        record.answer(response);
        if response.is_partial
            && let Some(flow) = self.roots.flows.borrow_mut().get_mut(&ticket)
        {
            flow.record = Some((asker, record));
            return;
        }
        let size = response.body.len() as u64;
        let ending = response.trip.as_ref().map(|trip| trip.ending);
        let ending = ending.unwrap_or(Ending {
            encoded: size,
            at: None,
        });
        let is_unread =
            response.status >= 400 && ["script", "style"].contains(&request.destination);
        match is_unread {
            true => record.end(
                Ending {
                    encoded: 0,
                    ..ending
                },
                0,
            ),
            false => record.end(ending, size),
        }
        match request.is_handed_on() {
            true => response.record = Some(record),
            false => self.note_request(asker, record),
        }
    }

    /// Returns how many requests are under way whose answer the page can see.
    pub fn count_requests(&self) -> usize {
        let fetches = self.roots.fetches.borrow();
        let matters = |waiting: &&Waiting| {
            !["Ping", "EventSource"].contains(&waiting.request.api)
                && waiting.request.destination != "report"
        };
        fetches.values().filter(matters).count()
    }

    /// Reports whether something may come without a task for it.
    pub fn is_waiting(&self) -> bool {
        self.is_fetching()
            || self.has_busy_workers()
            || self.has_busy_sounds()
            || self.has_busy_codecs()
            || self.has_busy_recorders()
    }

    /// Reports whether anything is still to come.
    pub fn is_fetching(&self) -> bool {
        !self.roots.fetches.borrow().is_empty()
            || !self.roots.flows.borrow().is_empty()
            || !self.roots.sockets.borrow().is_empty()
    }
}

/// Decides about what a service worker returned. Returns nothing if another
/// request is needed.
fn judge_served(waiting: &mut Waiting, mut response: Response) -> Option<Outcome> {
    let fail = |message: &str| Some(Err(message.to_owned()));
    let request = &waiting.request;
    let is_document = request.mode == Mode::Navigate;
    let follows = request.redirect == Redirect::Follow && !is_document;
    response.is_served = true;
    if let Some(record) = &mut waiting.record {
        record.judge(request, response.tainting, &response);
    }
    match response.tainting {
        Tainting::Opaque if request.mode != Mode::NoCors => {
            return fail("the service worker returned a response nobody may look into");
        }
        Tainting::Cors if request.mode == Mode::SameOrigin => {
            return fail("the service worker returned a response of another origin");
        }
        Tainting::Redirect if !is_document && request.redirect != Redirect::Manual => {
            return fail("the service worker returned a redirect that was not followed");
        }
        Tainting::Redirect if !is_document => return Some(Ok(response)),
        _ if response.is_redirected && !follows => {
            return fail("the service worker returned a response that was redirected");
        }
        _ => {}
    }
    let is_redirect = [301, 302, 303, 307, 308].contains(&response.status);
    if is_redirect && response.tainting != Tainting::Opaque {
        match waiting.request.redirect {
            Redirect::Error => return fail("there is a redirect"),
            Redirect::Manual => {
                response.tainting = Tainting::Redirect;
                return Some(Ok(response));
            }
            Redirect::Follow => {}
        }
        if let Some(location) = response.header("location").map(str::to_owned) {
            return match waiting.follow(&response, &location) {
                Ok(()) => None,
                Err(message) => fail(message),
            };
        }
    }
    if response.tainting == Tainting::Redirect {
        response.tainting = Tainting::Basic;
    }
    if is_document {
        response.url = waiting.request.url.clone();
    }
    if !isolation::lets_in(&response, &waiting.packed(false)) {
        return fail("the server does not let the response be embedded");
    }
    Some(Ok(response))
}

/// Returns text without the spaces and tabs it starts with.
fn past_blank(text: &str) -> &str {
    text.trim_start_matches([' ', '\t'])
}

/// Returns the number text starts with, if it starts with digits, and what
/// follows it.
fn leading_number(text: &str) -> (Option<usize>, &str) {
    let count = text.bytes().take_while(u8::is_ascii_digit).count();
    let (digits, rest) = text.split_at(count);
    let value = (count > 0).then(|| digits.parse().unwrap_or(usize::MAX));
    (value, rest)
}

/// Reads a `Range` header that names one range of bytes, with spaces and tabs
/// between its parts. Returns where it starts and ends, as far as it says.
fn single_range(value: &str) -> Option<(Option<usize>, Option<usize>)> {
    let rest = past_blank(value.strip_prefix("bytes")?);
    let (start, rest) = leading_number(past_blank(rest.strip_prefix('=')?));
    let rest = past_blank(past_blank(rest).strip_prefix('-')?);
    let (end, rest) = leading_number(rest);
    let is_backwards = start.zip(end).is_some_and(|(start, end)| start > end);
    (rest.is_empty() && !is_backwards && (start.is_some() || end.is_some())).then_some((start, end))
}

/// Returns the types of content that are wanted for something.
fn accept_of(destination: &str) -> &'static str {
    match destination {
        "document" | "iframe" | "frame" => {
            "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,image/apng,*/*;q=0.8"
        }
        "image" => "image/avif,image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8",
        "style" => "text/css,*/*;q=0.1",
        "json" => "application/json,*/*;q=0.5",
        "text" => "text/plain,*/*;q=0.5",
        _ => "*/*",
    }
}

/// Decides about a response. Returns nothing if another request is needed.
fn judge(waiting: &mut Waiting, mut response: Response) -> Option<Outcome> {
    let fail = |message: &str| Some(Err(message.to_owned()));
    if waiting.is_asking {
        let names = waiting.unsafe_names();
        let grant = waiting.grant_of(&response);
        let grant = grant.filter(|grant| grant.covers(&waiting.request.method, &names));
        if grant.is_none() {
            return fail("the server gave no permission");
        }
        waiting.grant = grant;
        waiting.is_asking = false;
        waiting.is_allowed = true;
        return None;
    }
    if let Some(record) = &mut waiting.record {
        record.judge(&waiting.request, waiting.tainting, &response);
    }
    if waiting.tainting == Tainting::Cors && !waiting.is_shared(&response) {
        return fail("the server does not share the response");
    }
    let is_quiet = waiting.request.mode == Mode::NoCors;
    if is_quiet && !isolation::lets_in(&response, &waiting.packed(false)) {
        return fail("the server does not let the response be embedded");
    }
    let is_redirect = [301, 302, 303, 307, 308].contains(&response.status);
    if is_redirect {
        match waiting.request.redirect {
            Redirect::Error => return fail("there is a redirect"),
            Redirect::Manual => {
                response.tainting = Tainting::Redirect;
                response.url = waiting.request.url.clone();
                return Some(Ok(response));
            }
            Redirect::Follow => {}
        }
        if let Some(location) = response.header("location").map(str::to_owned) {
            return match waiting.follow(&response, &location) {
                Ok(()) => None,
                Err(message) => fail(message),
            };
        }
    }
    if !isolation::lets_in(&response, &waiting.packed(false)) {
        return fail("the server does not let the response be embedded");
    }
    response.tainting = waiting.tainting;
    response.url = waiting.request.url.clone();
    response.is_redirected = waiting.hops > 0;
    response.is_crossed = waiting.hops > 0 && waiting.left != Relation::SameOrigin;
    Some(Ok(response))
}
