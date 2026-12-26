//! Reading documents: Markdown, text, links, metadata and tables.

mod article;
mod look;
mod markdown;
mod metadata;
mod select;
mod table;
mod text;

pub use article::main_content;
pub use look::{Defaults, Display, Look, Styles};
pub use markdown::markdown;
pub use metadata::metadata;
pub use select::select;
pub use table::{tables_csv, tables_json};
pub use text::text;

use dom::{NodeRef, Tree, name};
use json::Json;
use std::collections::HashSet;
use url::Url;

/// What to read and how.
#[derive(Clone, Debug)]
pub struct Options {
    /// The address of the document.
    pub url: Option<Url>,
    /// Whether Markdown names where links go.
    pub links: bool,
    /// Whether Markdown has images.
    pub images: bool,
    /// Whether to read only the main content.
    pub main_only: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            url: None,
            links: true,
            images: true,
            main_only: false,
        }
    }
}

/// Resolves addresses in a document.
struct Resolver(Option<Url>);

impl Resolver {
    /// Finds the base address of the document around `node`.
    fn new(node: NodeRef, url: Option<&Url>) -> Self {
        let base = node
            .owner()
            .descendants()
            .filter(|node| node.is_html(name::base))
            .find_map(|node| {
                let href = node.as_element()?.attribute(name::href)?;
                Url::parse(&href, url)
            });
        Resolver(base.or_else(|| url.cloned()))
    }

    /// Resolves an address, or returns it as it is.
    fn resolve(&self, address: &str) -> String {
        let address = address.trim();
        Url::parse(address, self.0.as_ref())
            .map_or_else(|| address.to_owned(), |url| url.to_string())
    }
}

/// Appends text with runs of white space replaced by one space.
fn push_collapsed(out: &mut String, text: &str) {
    for c in text.chars() {
        if !c.is_ascii_whitespace() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with(' ') {
            out.push(' ');
        }
    }
}

/// Returns the visible text below a node on one line.
fn line_of(node: NodeRef, styles: &dyn Styles) -> String {
    let mut out = String::new();
    push_collapsed(&mut out, &text(node, styles));
    out.truncate(out.trim_end().len());
    out
}

/// Returns the links below `root` as JSON, each address once.
pub fn links(root: NodeRef, styles: &dyn Styles, options: &Options) -> Json {
    let resolver = Resolver::new(root, options.url.as_ref());
    let site = |url: &Url| (url.scheme().to_owned(), url.host_and_port());
    let here = options.url.as_ref().map(site);
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    look::visit(root, &mut |node| {
        if !styles.look(node).is_shown() {
            return false;
        }
        let Some(element) = node.as_element() else {
            return true;
        };
        let is_link = node.is_html(name::a) || node.is_html(name::area);
        let Some(href) = element.attribute(name::href).filter(|_| is_link) else {
            return true;
        };
        let Some(url) = Url::parse(href.trim(), resolver.0.as_ref()) else {
            return true;
        };
        let address = url.to_string();
        if url.scheme() == "javascript" || !seen.insert(address.clone()) {
            return true;
        }
        let rel = element.attribute(name::rel);
        found.push(json::object! {
            "url": address,
            "text": line_of(node, styles),
            "rel": rel.as_deref().unwrap_or_default(),
            "internal": here == Some(site(&url)),
        });
        true
    });
    found.into()
}

#[cfg(test)]
mod tests;
