//! Cookies in files.

use job::Failure;
use json::{Json, object};
use net::{Cookie, Jar, Partition, SameSite};
use std::fs::OpenOptions;

/// Returns how a file is written that only its owner can read. On Windows the
/// folder of the user sees to that.
pub fn private() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
}

/// Reads the cookies of a file; if it is not there, there are none.
///
/// # Errors
///
/// Fails when the file cannot be read or is no JSON.
pub fn read(path: &str) -> Result<Jar, Failure> {
    let mut jar = Jar::default();
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(jar),
        Err(error) => return Err(Failure::io(&error)),
    };
    let json = Json::parse(&text)
        .map_err(|error| Failure::new("bad_request", format!("{path}: {error}")))?;
    for item in json.items() {
        let read = |name: &str| item.get(name).as_str().unwrap_or("").to_owned();
        let is = |name: &str| item.get(name).as_bool() == Some(true);
        let mut cookie = Cookie::new(
            &read("name"),
            &read("value"),
            &read("domain"),
            &read("path"),
        );
        cookie.host_only = is("hostOnly");
        cookie.secure = is("secure");
        cookie.http_only = is("httpOnly");
        cookie.same_site = SameSite::parse(&read("sameSite"));
        cookie.expires = item.get("expires").as_f64();
        cookie.partition = item.get("partition").as_str().map(|top| Partition {
            top: top.to_owned(),
            is_cross: is("crossSite"),
        });
        jar.store(cookie, false);
    }
    Ok(jar)
}

/// Writes cookies to a file only its owner can read.
///
/// # Errors
///
/// Fails when that does not work.
pub fn write(path: &str, jar: &Jar) -> Result<(), Failure> {
    let all = jar.all().into_iter().map(|cookie| {
        let mut item = object! {
            "name": cookie.name.clone(),
            "value": cookie.value.clone(),
            "domain": cookie.domain.clone(),
            "path": cookie.path.clone(),
            "hostOnly": cookie.host_only,
            "secure": cookie.secure,
            "httpOnly": cookie.http_only,
        };
        match cookie.same_site {
            SameSite::Unset => {}
            SameSite::None => item.set("sameSite", "None"),
            SameSite::Lax => item.set("sameSite", "Lax"),
            SameSite::Strict => item.set("sameSite", "Strict"),
        }
        if let Some(expires) = cookie.expires {
            item.set("expires", expires);
        }
        if let Some(partition) = &cookie.partition {
            item.set("partition", partition.top.as_str());
            item.set("crossSite", partition.is_cross);
        }
        item
    });
    let text = Json::Array(all.collect()).to_string();
    let next = format!("{path}.{}", std::process::id());
    let file = private().open(&next);
    let written = file.and_then(|mut file| std::io::Write::write_all(&mut file, text.as_bytes()));
    written
        .and_then(|()| std::fs::rename(&next, path))
        .map_err(|error| Failure::io(&error))
}
