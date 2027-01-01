//! What scripts and pictures of other sites must not get at: documents, data and
//! anything else that is neither, which the page that asked may not look into.

use crate::fetching::{Response, Tainting};
use crate::mime::Mime;
use crate::web::Web;

/// Types nobody asks for with a script or picture, whatever is inside.
const NEVER: [&str; 15] = [
    "application/dash+xml",
    "application/gzip",
    "application/msexcel",
    "application/mspowerpoint",
    "application/pdf",
    "application/vnd.apple.mpegurl",
    "application/x-gzip",
    "application/x-protobuf",
    "application/x-protobuffer",
    "application/zip",
    "audio/mpegurl",
    "text/csv",
    "text/event-stream",
    "text/vtt",
    "application/vnd.msword",
];
/// How the other types start that nobody asks for that way.
const NEVER_STARTS: [&str; 8] = [
    "application/msword",
    "application/vnd.ces-quick",
    "application/vnd.ms-",
    "application/vnd.openxmlformats-officedocument.",
    "application/vnd.presentation-openxml",
    "application/vnd.spreadsheet-openxml",
    "application/vnd.wordprocessing-openxml",
    "multipart/",
];

/// Reports whether a type always gets through.
fn is_safe(mime: &Mime) -> bool {
    mime.is_script() || ["text/css", "image/svg+xml"].contains(&&*mime.essence)
}

/// Reports whether a type never gets through.
fn is_never(mime: &Mime) -> bool {
    NEVER.contains(&&*mime.essence)
        || NEVER_STARTS
            .iter()
            .any(|start| mime.essence.starts_with(start))
}

/// Reports whether a type is one of documents or data.
fn is_private(mime: &Mime) -> bool {
    mime.essence == "text/html" || mime.is_xml() || mime.is_json()
}

impl Web {
    /// Reports whether a response must not reach the script or picture it is
    /// for, as the Fetch standard says of responses a page may not look into.
    /// `text` is what it says if it is for a script, which gets what is one
    /// whatever the server calls it.
    pub fn holds_back(&self, response: &Response, text: Option<&str>) -> bool {
        if response.tainting != Tainting::Opaque {
            return false;
        }
        let mime = response.mime();
        let is_strict = crate::script::forbids_sniffing(response);
        if let Some(mime) = &mime {
            if is_safe(mime) {
                return false;
            }
            let is_kept = is_private(mime) && (response.status == 206 || is_strict);
            if is_never(mime) || is_kept || is_strict && mime.essence == "text/plain" {
                return true;
            }
        }
        if image::Kind::of(&response.body).is_some() {
            return false;
        }
        if is_strict || !response.is_ok() {
            return true;
        }
        if mime.is_none() {
            return false;
        }
        text.is_none_or(|text| {
            let given = self.text(text).as_string();
            let reads = |given| js::vm::Vm::parse_json(self, given).is_ok();
            let is_data = given.is_some_and(reads);
            is_data || !self.is_script(text.as_bytes())
        })
    }
}
