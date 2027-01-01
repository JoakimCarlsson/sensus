//! What servers say about which windows a document shares a world with:
//! `Cross-Origin-Opener-Policy` and `Cross-Origin-Embedder-Policy`.

use crate::fetching::{Mode, Request, Response};
use url::Url;

/// Returns the token a structured header of one item starts with, or nothing
/// if the response does not have exactly one such item.
fn token_of(response: &Response, name: &str) -> Option<String> {
    let value = response.all(name).collect::<Vec<_>>().join(", ");
    let mut parts = value.trim_matches([' ', '\t']).split(';');
    let token = parts.next().unwrap_or("");
    let is_token = !token.is_empty()
        && !token.contains(|c: char| !c.is_ascii_graphic() || c == ',' || c == '"');
    let are_parameters = parts.all(is_parameter);
    (is_token && are_parameters).then(|| token.to_owned())
}

/// Reports whether text is a parameter of a structured header: a key with an
/// optional value, after any number of spaces.
fn is_parameter(text: &str) -> bool {
    let text = text.trim_start_matches(' ');
    let (key, value) = text.split_once('=').unwrap_or((text, "?1"));
    let is_key = key.starts_with(|c: char| c.is_ascii_lowercase() || c == '*')
        && key
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_-.*".contains(c));
    let is_string = value.len() > 1 && value.starts_with('"') && value.ends_with('"');
    let is_bare = !value.is_empty() && value.chars().all(|c| c.is_ascii_graphic());
    is_key && (is_string || is_bare)
}

/// What a document demands of what it embeds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Embedding {
    /// Nothing.
    #[default]
    Open,
    /// That servers agree, unless no cookies are sent.
    Credentialless,
    /// That servers agree.
    RequireCorp,
}

impl Embedding {
    /// Reads the demand a server names.
    pub fn of(response: &Response) -> Embedding {
        match token_of(response, "cross-origin-embedder-policy").as_deref() {
            Some("require-corp") => Embedding::RequireCorp,
            Some("credentialless") => Embedding::Credentialless,
            _ => Embedding::Open,
        }
    }
}

/// Reports whether a server demands that others agree to be embedded.
pub fn demands_consent(response: &Response) -> bool {
    Embedding::of(response) != Embedding::Open
}

/// Reports whether a response can reach who asked for it: a server can keep
/// it to its origin or site with `Cross-Origin-Resource-Policy`, and documents
/// that demand consent take nothing of another origin without it. A frame
/// inside such a document has to demand the same.
pub fn lets_in(response: &Response, request: &Request) -> bool {
    let is_frame = request.mode == Mode::Navigate && !request.is_top;
    let is_guarded = is_frame && request.embedding != Embedding::Open;
    let url = &request.url;
    if !matches!(url.scheme(), "http" | "https") {
        return true;
    }
    if is_guarded && Embedding::of(response) == Embedding::Open {
        return false;
    }
    if request.mode != Mode::NoCors && !is_guarded {
        return true;
    }
    let value = response.all("cross-origin-resource-policy");
    let value = value.collect::<Vec<_>>().join(", ");
    let origin = request.untainted_origin.as_ref().unwrap_or(&request.origin);
    let is_own = url.origin() == *origin;
    match value.trim_matches([' ', '\t']) {
        "cross-origin" => true,
        "same-origin" => is_own,
        "same-site" => is_own || is_same_site(url, origin),
        _ => {
            let is_demanded = match request.embedding {
                Embedding::Open => false,
                Embedding::Credentialless => request.sends_cookies || is_frame,
                Embedding::RequireCorp => true,
            };
            is_own || !is_demanded
        }
    }
}

/// Reports whether an origin may see what only its site may: it has the owner
/// of the address, and is not less safe than it.
fn is_same_site(url: &Url, origin: &str) -> bool {
    let asker = Url::parse(origin, None);
    let Some(asker) = asker else {
        return false;
    };
    let is_safe_enough = asker.scheme() == "https" || url.scheme() == "http";
    let owner = |url: &Url| {
        let host = url.hostname();
        url::registrable_domain(&host).unwrap_or(&host).to_owned()
    };
    is_safe_enough && owner(&asker) == owner(url)
}

/// Which ties a document keeps to the windows that opened it or that it opened.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OpenerPolicy {
    /// All of them.
    #[default]
    UnsafeNone,
    /// Those to documents like it, and to the windows it opens that ask for
    /// nothing.
    SameOriginAllowPopups,
    /// Those to documents of its origin with this policy.
    SameOrigin,
    /// The same, for documents that also demand consent to be embedded.
    SameOriginIsolated,
    /// None to what opened it.
    NoopenerAllowPopups,
}

impl OpenerPolicy {
    /// Reads the policy a server names.
    pub fn of(response: &Response) -> OpenerPolicy {
        match token_of(response, "cross-origin-opener-policy").as_deref() {
            Some("same-origin") if demands_consent(response) => OpenerPolicy::SameOriginIsolated,
            Some("same-origin") => OpenerPolicy::SameOrigin,
            Some("same-origin-allow-popups") => OpenerPolicy::SameOriginAllowPopups,
            Some("noopener-allow-popups") => OpenerPolicy::NoopenerAllowPopups,
            _ => OpenerPolicy::UnsafeNone,
        }
    }

    /// Reports whether a window that shows a document of one policy and origin
    /// has to leave its group to show a document of another. `is_first` tells
    /// whether it still shows the empty document it began with.
    pub fn parts(active: (OpenerPolicy, &str), next: (OpenerPolicy, &str), is_first: bool) -> bool {
        use OpenerPolicy::{NoopenerAllowPopups, SameOriginAllowPopups, UnsafeNone};
        if next.0 == NoopenerAllowPopups {
            return true;
        }
        let is_alike = match (active.0, next.0) {
            (UnsafeNone, UnsafeNone) => true,
            (one, other) => one == other && active.1 == next.1 && active.1 != "null",
        };
        let is_allowed = is_first
            && next.0 == UnsafeNone
            && [SameOriginAllowPopups, NoopenerAllowPopups].contains(&active.0);
        !is_alike && !is_allowed
    }

    /// Reports whether documents of other origins inside one with this policy
    /// open windows that know nothing of them.
    pub fn cuts_strangers(self) -> bool {
        matches!(
            self,
            OpenerPolicy::SameOrigin | OpenerPolicy::SameOriginIsolated
        )
    }
}
