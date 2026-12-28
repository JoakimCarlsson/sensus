//! Cookies as clients see them.

use crate::message::{Answer, Failure, fail, nothing, text};
use json::{Json, object};
use net::{Cookie, Jar, Partition, SameSite};
use std::sync::Mutex;
use url::Url;
use web::shared::lock;

/// Describes a cookie.
pub fn describe(cookie: &Cookie) -> Json {
    let domain = match cookie.host_only {
        true => cookie.domain.clone(),
        false => format!(".{}", cookie.domain),
    };
    let mut shown = object! {
        "name": cookie.name.clone(),
        "value": cookie.value.clone(),
        "domain": domain,
        "path": cookie.path.clone(),
        "expires": cookie.expires.unwrap_or(-1.0),
        "size": cookie.name.len() + cookie.value.len(),
        "httpOnly": cookie.http_only,
        "secure": cookie.secure,
        "session": cookie.expires.is_none(),
        "priority": "Medium",
        "sourceScheme": match (cookie.is_sourceless, cookie.secure) {
            (true, _) => "Unset",
            (_, true) => "Secure",
            _ => "NonSecure",
        },
        "sourcePort": if cookie.secure { 443 } else { 80 },
    };
    let same_site = match cookie.same_site {
        SameSite::Unset => None,
        SameSite::None => Some("None"),
        SameSite::Lax => Some("Lax"),
        SameSite::Strict => Some("Strict"),
    };
    if let Some(same_site) = same_site {
        shown.set("sameSite", same_site);
    }
    if let Some(partition) = &cookie.partition {
        let key = object! {
            "topLevelSite": partition.top.clone(),
            "hasCrossSiteAncestor": partition.is_cross,
        };
        shown.set("partitionKey", key);
    }
    shown
}

/// Makes a cookie from a description.
///
/// # Errors
///
/// Fails when it says nothing about the site it is for.
pub fn read(given: &Json, other: Option<&Url>) -> Result<Cookie, Failure> {
    let name = text(given, "name")?;
    let value = text(given, "value")?;
    let url = given.get("url").as_str();
    let url = url.and_then(|url| Url::parse(url, None));
    let url = url.as_ref().or(other);
    let domain = given.get("domain").as_str().filter(|text| !text.is_empty());
    let host = match (domain, url) {
        (Some(domain), _) => domain.trim_start_matches('.').to_ascii_lowercase(),
        (None, Some(url)) if !url.hostname().is_empty() => url.hostname(),
        _ => return fail("At least one of the url and domain needs to be specified"),
    };
    let path = given.get("path").as_str().filter(|text| !text.is_empty());
    let mut cookie = Cookie::new(name, value, &host, path.unwrap_or("/"));
    cookie.host_only = !domain.is_some_and(|domain| domain.starts_with('.'));
    cookie.secure = match given.get("secure").as_bool() {
        Some(secure) => secure,
        None => url.is_some_and(|url| url.scheme() == "https"),
    };
    cookie.http_only = given.get("httpOnly").as_bool().unwrap_or(false);
    cookie.same_site = given
        .get("sameSite")
        .as_str()
        .map_or(SameSite::Unset, SameSite::parse);
    let expires = given.get("expires").as_f64();
    cookie.expires = expires.filter(|expires| *expires >= 0.0);
    let partition = given.get("partitionKey");
    let top = partition
        .get("topLevelSite")
        .as_str()
        .or(partition.as_str());
    cookie.partition = top.map(|top| Partition {
        top: Url::parse(top, None)
            .map_or_else(|| top.to_owned(), |top| Partition::new(None, &top).top),
        is_cross: partition.get("hasCrossSiteAncestor").as_bool() == Some(true),
    });
    cookie.is_sourceless = given.get("sourceScheme").as_str() == Some("Unset");
    Ok(cookie)
}

/// Runs a command about all cookies of a group. Returns nothing if it is about
/// something else.
pub fn run(jar: &Mutex<Jar>, name: &str, params: &Json) -> Option<Answer> {
    Some(match name {
        "getCookies" => {
            let jar = lock(jar);
            let shown = jar.all().into_iter().map(describe).collect();
            Ok(object! { "cookies": Json::Array(shown) })
        }
        "setCookies" => {
            let given = params.get("cookies").items();
            let made: Result<Vec<Cookie>, Failure> =
                given.iter().map(|cookie| read(cookie, None)).collect();
            made.map(|made| {
                let mut jar = lock(jar);
                for cookie in made {
                    jar.store(cookie, false);
                }
                nothing()
            })
        }
        "clearCookies" => {
            lock(jar).remove(|_| true);
            Ok(nothing())
        }
        _ => return None,
    })
}
