//! Reading one page.

use crate::arguments::{Arguments, Command, Output};
use crate::failure::Failure;
use crate::fetch::{Document, Fetcher};
use css::SelectorList;
use dom::NodeRef;
use encoding::Encoding;
use extract::{Defaults, Options};
use gc::Heap;
use json::Json;
use url::Url;

/// Completes an address as people type it.
fn parse_address(text: &str) -> Result<Url, Failure> {
    let bad = || Failure::new("bad_url", text);
    let known = ["http:", "https:", "file:", "about:", "data:"];
    let has_scheme = known.iter().any(|scheme| {
        text.get(..scheme.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
    });
    if has_scheme {
        return Url::parse(text, None).ok_or_else(bad);
    }
    if text.contains("://") {
        return Err(bad());
    }
    let url = Url::parse(&format!("https://{text}"), None).ok_or_else(bad)?;
    let host = url.hostname();
    if host == "localhost" || host.ends_with(".localhost") || host == "127.0.0.1" || host == "[::1]"
    {
        return Url::parse(&format!("http://{text}"), None).ok_or_else(bad);
    }
    Ok(url)
}

/// Gets a document from the network or a file.
fn load(url: &Url, fetcher: Option<&Fetcher>) -> Result<Document, Failure> {
    match url.scheme() {
        "file" => {
            let path = url::percent_decode(url.path().as_bytes());
            let path = String::from_utf8_lossy(&path).into_owned();
            let body = std::fs::read(&path).map_err(|error| match error.kind() {
                std::io::ErrorKind::NotFound => Failure::new("not_found", path),
                _ => Failure::io(&error),
            })?;
            Ok(Document {
                url: url.clone(),
                content_type: String::new(),
                body,
            })
        }
        "about" => Ok(Document {
            url: url.clone(),
            content_type: "text/html;charset=utf-8".into(),
            body: Vec::new(),
        }),
        "http" | "https" => match fetcher {
            Some(fetcher) => fetcher.fetch(url),
            None => Err(Failure::new("internal", "no network")),
        },
        other => Err(Failure::new(
            "bad_url",
            format!("cannot open {other}: addresses"),
        )),
    }
}

/// Reports whether a document is shown as plain text instead of as markup.
fn is_plain_text(content_type: &str) -> bool {
    let kind = content_type.split(';').next().unwrap_or_default().trim();
    let kind = kind.to_ascii_lowercase();
    (kind.starts_with("text/") && !matches!(kind.as_str(), "text/html" | "text/xml"))
        || matches!(kind.as_str(), "application/json" | "application/javascript")
        || kind.ends_with("+json")
}

/// Reads one page as the command line asks for.
///
/// # Errors
///
/// Fails when the address is bad, the page cannot be loaded or the wanted
/// element is not there.
pub fn read(
    address: &str,
    arguments: &Arguments,
    fetcher: Option<&Fetcher>,
) -> Result<Vec<u8>, Failure> {
    let url = parse_address(address)?;
    let (url, text) = match &arguments.html {
        Some(html) => (url, html.clone()),
        None => {
            let document = load(&url, fetcher)?;
            let transport = encoding::from_content_type(&document.content_type);
            let fallback = Encoding::for_label("windows-1252").unwrap_or(Encoding::UTF_8);
            let used = encoding::sniff(&document.body, transport, fallback);
            let mut text = encoding::decode(&document.body, used);
            if is_plain_text(&document.content_type) {
                let mut markup = "<pre>".to_owned();
                html::escape_text(&mut markup, &text);
                text = markup;
            }
            (document.url, text)
        }
    };
    let heap = Heap::new();
    heap.pause(|| {
        let document = html::parse(&heap, &text, html::Options::default());
        drop(text);
        let root = select(document, arguments.selector.as_deref())?;
        write(document, root, url, arguments)
    })
}

/// Returns the first element that matches, or the document without a selector.
fn select(document: NodeRef, selector: Option<&str>) -> Result<NodeRef, Failure> {
    let Some(selector) = selector else {
        return Ok(document);
    };
    let list = SelectorList::parse(selector)
        .ok_or_else(|| Failure::new("bad_request", format!("bad selector {selector}")))?;
    css::query(document, &list).ok_or_else(|| Failure::new("no_such_element", selector))
}

/// Writes what was asked for.
fn write(
    document: NodeRef,
    root: NodeRef,
    url: Url,
    arguments: &Arguments,
) -> Result<Vec<u8>, Failure> {
    let options = Options {
        url: Some(url),
        links: arguments.links,
        images: arguments.images,
        main_only: arguments.main_only,
    };
    let Command::Read(output) = arguments.command else {
        return Err(Failure::new("internal", "nothing to read"));
    };
    let text = match output {
        Output::Html if root == document => html::inner_html(root, false),
        Output::Html => html::outer_html(root, false),
        Output::Markdown => extract::markdown(root, &Defaults, &options),
        Output::Text => extract::text(root, &Defaults),
        Output::Links => extract::links(root, &Defaults, &options).to_string(),
        Output::Metadata => extract::metadata(document, &options).to_string(),
        Output::Fields => {
            let spec = arguments.spec.as_ref().unwrap_or(&Json::Null);
            extract::select(root, spec, &Defaults, &options).to_string()
        }
        Output::Tables if arguments.csv => extract::tables_csv(root, &Defaults),
        Output::Tables => extract::tables_json(root, &Defaults).to_string(),
    };
    Ok(text.into_bytes())
}
