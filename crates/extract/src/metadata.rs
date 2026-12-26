//! What a document says about itself.

use crate::look::{Defaults, attribute};
use crate::markdown::title;
use crate::{Options, Resolver};
use dom::{Atom, Kind, NodeRef, Tree, name};
use json::Json;

/// How deep items may be nested.
const MOST_DEPTH: usize = 16;

/// Adds a value to the list under a name.
fn add(target: &mut Vec<(String, Vec<Json>)>, key: &str, value: Json) {
    match target.iter_mut().find(|(other, _)| other == key) {
        Some((_, values)) => values.push(value),
        None => target.push((key.to_owned(), vec![value])),
    }
}

/// Turns lists by name into an object.
fn object(lists: Vec<(String, Vec<Json>)>) -> Json {
    let mut out = json::object! {};
    for (key, values) in lists {
        out.set(&key, values);
    }
    out
}

/// Returns what a document says about itself as JSON.
pub fn metadata(document: NodeRef, options: &Options) -> Json {
    let resolver = Resolver::new(document, options.url.as_ref());
    let mut named: Vec<(String, String)> = Vec::new();
    let (mut graph, mut twitter) = (Vec::new(), Vec::new());
    let (mut icons, mut feeds, mut alternates) = (Vec::new(), Vec::new(), Vec::new());
    let mut canonical = String::new();
    let mut language = String::new();
    let mut linked = Vec::new();
    let mut items = Vec::new();
    for node in document.descendants() {
        if node.kind() != Kind::Element {
            continue;
        }
        if node.is_html(name::html) && language.is_empty() {
            language = attribute(node, name::lang);
        } else if node.is_html(name::meta) {
            let content = attribute(node, name::content);
            for key in [Atom::new("property"), name::name, name::http_equiv] {
                let key = attribute(node, key).trim().to_ascii_lowercase();
                if key.is_empty() {
                    continue;
                }
                if let Some(rest) = key.strip_prefix("og:") {
                    add(&mut graph, rest, content.as_str().into());
                } else if let Some(rest) = key.strip_prefix("twitter:") {
                    add(&mut twitter, rest, content.as_str().into());
                }
                named.push((key, content.clone()));
                break;
            }
        } else if node.is_html(name::link) {
            let rel = attribute(node, name::rel).to_ascii_lowercase();
            let has = |word: &str| rel.split_ascii_whitespace().any(|other| other == word);
            let mime = attribute(node, name::type_);
            let url = resolver.resolve(&attribute(node, name::href));
            let record = json::object! {
                "url": url.as_str(),
                "rel": rel.as_str(),
                "mime": mime.as_str(),
                "lang": attribute(node, name::hreflang),
                "title": attribute(node, name::title),
                "sizes": attribute(node, name::sizes),
            };
            if has("canonical") && canonical.is_empty() {
                canonical = url;
            } else if has("icon") || has("apple-touch-icon") || has("mask-icon") {
                icons.push(record);
            } else if has("alternate") {
                if mime.contains("rss") || mime.contains("atom") || mime.contains("feed+json") {
                    feeds.push(record);
                } else {
                    alternates.push(record);
                }
            }
        } else if node.is_html(name::script) {
            let kind = attribute(node, name::type_);
            if kind.trim().eq_ignore_ascii_case("application/ld+json")
                && let Ok(value) = Json::parse(node.text_content().trim())
            {
                linked.push(value);
            }
        }
        let is_item = node
            .as_element()
            .is_some_and(|element| element.has_attribute(name::itemscope));
        if is_item && attribute(node, name::itemprop).is_empty() {
            items.push(item(node, &resolver, 0));
        }
    }
    let first = |keys: &[&str]| {
        keys.iter()
            .find_map(|key| {
                let found = named.iter().find(|(other, _)| other == key);
                found.map(|(_, value)| value.trim().to_owned())
            })
            .unwrap_or_default()
    };
    json::object! {
        "title": title(document, &Defaults),
        "description": first(&["description", "og:description", "twitter:description"]),
        "canonical": canonical,
        "language": language,
        "author": first(&["author", "article:author", "dc.creator"]),
        "published": first(&["article:published_time", "date", "dc.date", "pubdate"]),
        "modified": first(&["article:modified_time", "og:updated_time", "last-modified"]),
        "robots": first(&["robots"]),
        "open_graph": object(graph),
        "twitter": object(twitter),
        "icons": icons,
        "feeds": feeds,
        "alternates": alternates,
        "json_ld": linked,
        "microdata": items,
    }
}

/// Reads a microdata item with its properties.
fn item(node: NodeRef, resolver: &Resolver, depth: usize) -> Json {
    let mut properties = Vec::new();
    let mut tops: Vec<NodeRef> = node.children().collect();
    let references = attribute(node, name::itemref);
    for id in references.split_ascii_whitespace() {
        let wanted = Atom::new(id);
        tops.extend(node.owner().descendants().find(|other| {
            *other != node
                && other
                    .as_element()
                    .is_some_and(|element| element.id() == wanted)
        }));
    }
    for top in tops {
        collect(top, resolver, depth, &mut properties);
    }
    let types = attribute(node, name::itemtype);
    let types: Vec<Json> = types.split_ascii_whitespace().map(Json::from).collect();
    json::object! {
        "types": types,
        "id": attribute(node, name::itemid),
        "properties": object(properties),
    }
}

/// Adds the properties at and below a node to an item.
fn collect(
    node: NodeRef,
    resolver: &Resolver,
    depth: usize,
    properties: &mut Vec<(String, Vec<Json>)>,
) {
    let Some(element) = node.as_element() else {
        return;
    };
    let is_item = element.has_attribute(name::itemscope);
    let names = attribute(node, name::itemprop);
    if !names.trim().is_empty() {
        let value = if is_item && depth < MOST_DEPTH {
            item(node, resolver, depth + 1)
        } else {
            property(node, resolver).into()
        };
        for key in names.split_ascii_whitespace() {
            add(properties, key, value.clone());
        }
    }
    if !is_item {
        for child in node.children() {
            collect(child, resolver, depth, properties);
        }
    }
}

/// Returns the value of a microdata property that is no item.
fn property(node: NodeRef, resolver: &Resolver) -> String {
    let local = node
        .as_element()
        .map_or(Atom::EMPTY, |element| element.local);
    let address = match local {
        name::meta => return attribute(node, name::content),
        name::data | name::meter => return attribute(node, name::value),
        name::time => {
            let value = attribute(node, name::datetime);
            return if value.is_empty() {
                node.text_content().trim().to_owned()
            } else {
                value
            };
        }
        name::a | name::area | name::link => name::href,
        name::audio
        | name::embed
        | name::iframe
        | name::img
        | name::source
        | name::track
        | name::video => name::src,
        name::object => name::data,
        _ => {
            let mut out = String::new();
            crate::push_collapsed(&mut out, &node.text_content());
            return out.trim_end().to_owned();
        }
    };
    resolver.resolve(&attribute(node, address))
}
