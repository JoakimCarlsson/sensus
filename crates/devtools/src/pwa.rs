//! Web apps that are installed: what the `PWA` domain keeps of them.

use dom::{Tree as _, name};
use gc::Heap;
use json::Json;
use net::{Client, Event, Request};
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};
use url::Url;

/// How long a document or manifest may take to come.
const PATIENCE: Duration = Duration::from_secs(10);

/// An installed app.
pub struct App {
    /// The identifier of its manifest.
    pub id: String,
    /// Where it starts.
    pub start: String,
    /// Whether it gets a window of its own without the parts of a browser.
    pub is_standalone: bool,
}

/// Returns the text at an address, or `None` if it cannot be had.
fn fetch(client: &Client, url: &Url) -> Option<String> {
    let mut request = Request::new("GET", url.clone());
    request.deadline = Some(Instant::now() + PATIENCE);
    let (sender, receiver) = channel();
    let _handle = client.start(request, move |event| {
        let _ = sender.send(event);
    });
    let mut body = Vec::new();
    let mut is_fine = false;
    loop {
        match receiver.recv_timeout(PATIENCE).ok()? {
            Event::Head(head) => is_fine = head.status == 200,
            Event::Data(data) => body.extend(data),
            Event::End(_) => break,
            Event::Failed(_) => return None,
        }
    }
    is_fine.then(|| String::from_utf8_lossy(&body).into_owned())
}

/// Returns the app a document offers: the manifest it links says where it
/// starts and how it is shown.
pub fn install(client: &Client, id: &str, page: &str) -> Option<App> {
    let page = Url::parse(page, None)?;
    let text = fetch(client, &page)?;
    let heap = Heap::new();
    let document = html::parse(&heap, &text, html::Options::default());
    let link = document.descendants().find_map(|node| {
        let element = node.as_element().filter(|_| node.is_html(name::link))?;
        let kind = element.attribute(name::rel)?.to_string();
        let href = element.attribute(name::href)?.to_string();
        kind.eq_ignore_ascii_case("manifest").then_some(href)
    })?;
    let address = Url::parse(&link, Some(&page))?;
    let manifest = Json::parse(&fetch(client, &address)?).ok()?;
    let start = manifest.get("start_url").as_str().unwrap_or("");
    let start = match start.is_empty() {
        true => page,
        false => Url::parse(start, Some(&address))?,
    };
    Some(App {
        id: id.to_owned(),
        start: start.to_string(),
        is_standalone: false,
    })
}
