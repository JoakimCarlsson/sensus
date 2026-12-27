//! Printing pages and the streams that hand large answers over in pieces: the
//! `IO` domain.

use crate::agent::{Agent, Session};
use crate::message::{Answer, fail, is_set, nothing, text, unknown};
use json::{Json, object};
use net::websocket::to_base64;
use std::cell::RefCell;
use std::collections::HashMap;
use web::print::Printing;

/// How many bytes of a stream are read at once if no size is given.
const PIECE: usize = 1 << 20;

/// What clients have not read yet.
#[derive(Default)]
pub struct Streams {
    /// The bytes and how many of them were read, by name.
    open: RefCell<HashMap<String, (Vec<u8>, usize)>>,
}

impl Agent {
    /// Keeps bytes for a client to read and returns the name of the stream.
    pub fn open_stream(&self, bytes: Vec<u8>) -> String {
        let name = self.next().to_string();
        self.streams
            .open
            .borrow_mut()
            .insert(name.clone(), (bytes, 0));
        name
    }
}

/// Runs a command of the `IO` domain.
pub fn run(agent: &Agent, name: &str, params: &Json) -> Answer {
    match name {
        "read" => {
            let handle = text(params, "handle")?;
            let mut open = agent.streams.open.borrow_mut();
            let Some((bytes, read)) = open.get_mut(handle) else {
                return fail("Invalid stream handle");
            };
            if let Some(offset) = params.get("offset").as_i64() {
                *read = usize::try_from(offset).unwrap_or(0).min(bytes.len());
            }
            let size = params.get("size").as_i64();
            let size = size.map_or(PIECE, |size| usize::try_from(size).unwrap_or(PIECE));
            let end = read.saturating_add(size).min(bytes.len());
            let piece = to_base64(&bytes[*read..end]);
            *read = end;
            Ok(object! { "data": piece, "base64Encoded": true, "eof": end == bytes.len() })
        }
        "close" => {
            agent
                .streams
                .open
                .borrow_mut()
                .remove(text(params, "handle")?);
            Ok(nothing())
        }
        _ => unknown(&format!("IO.{name}")),
    }
}

/// Writes a page as a PDF file.
pub fn to_pdf(agent: &Agent, session: &Session, params: &Json) -> Answer {
    let document = agent.document_of(session)?;
    let web = agent.web();
    web.run_frame();
    let usual = Printing::default();
    let read = |name: &str, missing: f64| params.get(name).as_f64().unwrap_or(missing);
    let template = |name: &str| params.get(name).as_str().map(str::to_owned);
    let wanted = Printing {
        paper_width: read("paperWidth", usual.paper_width),
        paper_height: read("paperHeight", usual.paper_height),
        landscape: is_set(params, "landscape"),
        margins: [
            read("marginTop", usual.margins[0]),
            read("marginRight", usual.margins[1]),
            read("marginBottom", usual.margins[2]),
            read("marginLeft", usual.margins[3]),
        ],
        scale: read("scale", usual.scale),
        backgrounds: is_set(params, "printBackground"),
        header_footer: is_set(params, "displayHeaderFooter"),
        header: template("headerTemplate"),
        footer: template("footerTemplate"),
        page_ranges: template("pageRanges").unwrap_or_default(),
        prefer_css_size: is_set(params, "preferCSSPageSize"),
        outline: is_set(params, "generateDocumentOutline"),
        tagged: is_set(params, "generateTaggedPDF"),
    };
    let bytes = match web.print(document, &wanted) {
        Ok(bytes) => bytes,
        Err(message) => return fail(message),
    };
    if params.get("transferMode").as_str() == Some("ReturnAsStream") {
        let handle = agent.open_stream(bytes);
        return Ok(object! { "data": "", "stream": handle });
    }
    Ok(object! { "data": to_base64(&bytes) })
}
