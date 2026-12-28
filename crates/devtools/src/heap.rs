//! Snapshots of the objects programs made: `HeapProfiler.takeHeapSnapshot`.

use crate::agent::{Agent, Session};
use crate::message::{Answer, nothing};
use js::object::Obj;
use js::vm::Vm;
use json::{Json, object};
use std::collections::HashMap;
use std::rc::Rc;

/// How many bytes of a snapshot one event carries at most.
const CHUNK: usize = 100 * 1024;

/// The node type of the root, as an index into the types a snapshot names.
const SYNTHETIC: usize = 9;
/// The node type of functions.
const CLOSURE: usize = 5;
/// The node type of other objects.
const OBJECT: usize = 3;
/// The edge type of an entry of the root.
const ELEMENT: usize = 1;
/// The edge type of a property.
const PROPERTY: usize = 2;
/// How many numbers describe a node.
const NODE_FIELDS: usize = 7;

/// The names a snapshot refers to by number.
#[derive(Default)]
struct Strings {
    /// The names in the order they came.
    all: Vec<String>,
    /// Their numbers.
    numbers: HashMap<String, usize>,
}

impl Strings {
    /// Returns the number of a name.
    fn number(&mut self, text: String) -> usize {
        if let Some(known) = self.numbers.get(&text) {
            return *known;
        }
        let number = self.all.len();
        self.all.push(text.clone());
        self.numbers.insert(text, number);
        number
    }
}

/// Returns a snapshot of the live objects and their properties, under a root
/// that holds them all, in the format of Chrome's tools.
fn snapshot(agent: &Agent) -> Json {
    let web = agent.web();
    web.heap.collect();
    let objects = web.live_objects();
    let places: HashMap<Obj, usize> = objects
        .iter()
        .enumerate()
        .map(|(at, object)| (*object, at + 1))
        .collect();
    let mut strings = Strings::default();
    let mut nodes = vec![
        SYNTHETIC,
        strings.number(String::new()),
        1,
        0,
        objects.len(),
        0,
        0,
    ];
    let mut edges = Vec::new();
    for at in 1..=objects.len() {
        edges.extend([ELEMENT, at, at * NODE_FIELDS]);
    }
    for (at, object) in objects.iter().enumerate() {
        let before = edges.len();
        let is_proxy = Vm::proxy_parts(*object).is_some();
        let keys = match is_proxy {
            true => None,
            false => web.own_keys(*object).ok(),
        };
        let mut held_count = 0;
        for key in keys.iter().flat_map(|keys| keys.iter()) {
            held_count += 1;
            let own = web.own_property(*object, *key).ok().flatten();
            let value = own.and_then(|own| own.data_value());
            let held = value.and_then(|value| value.as_object());
            if let Some(to) = held.and_then(|held| places.get(&held)) {
                edges.extend([PROPERTY, strings.number(key.display()), to * NODE_FIELDS]);
            }
        }
        let kind = match object.is_callable() {
            true => CLOSURE,
            false => OBJECT,
        };
        let name = strings.number(web.class_name(*object));
        let size = Vm::size_of(*object).unwrap_or(32 + 8 * held_count);
        let count = (edges.len() - before) / 3;
        nodes.extend([kind, name, 2 * at + 3, size, count, 0, 0]);
    }
    let names = |all: &[&str]| Json::Array(all.iter().map(|name| Json::from(*name)).collect());
    let numbers = |all: &[usize]| {
        Json::Array(
            all.iter()
                .map(|number| Json::from(*number as f64))
                .collect(),
        )
    };
    let node_types = Json::Array(vec![
        names(&[
            "hidden",
            "array",
            "string",
            "object",
            "code",
            "closure",
            "regexp",
            "number",
            "native",
            "synthetic",
            "concatenated string",
            "sliced string",
            "symbol",
            "bigint",
        ]),
        "string".into(),
        "number".into(),
        "number".into(),
        "number".into(),
        "number".into(),
        "number".into(),
    ]);
    let edge_types = Json::Array(vec![
        names(&[
            "context", "element", "property", "internal", "hidden", "shortcut", "weak",
        ]),
        "string_or_number".into(),
        "node".into(),
    ]);
    let meta = object! {
        "node_fields": names(&[
            "type", "name", "id", "self_size", "edge_count", "trace_node_id", "detachedness",
        ]),
        "node_types": node_types,
        "edge_fields": names(&["type", "name_or_index", "to_node"]),
        "edge_types": edge_types,
    };
    let strings = strings.all.into_iter().map(Json::from).collect();
    object! {
        "snapshot": object! {
            "meta": meta,
            "node_count": (objects.len() + 1) as f64,
            "edge_count": (edges.len() / 3) as f64,
        },
        "nodes": numbers(&nodes),
        "edges": numbers(&edges),
        "strings": Json::Array(strings),
    }
}

/// Sends a snapshot to a client in parts.
pub fn take(agent: &Agent, session: &Rc<Session>) -> Answer {
    let text = snapshot(agent).to_string();
    let mut rest = text.as_str();
    while !rest.is_empty() {
        let mut end = CHUNK.min(rest.len());
        while !rest.is_char_boundary(end) {
            end += 1;
        }
        let (chunk, left) = rest.split_at(end);
        session.send(
            "HeapProfiler.addHeapSnapshotChunk",
            object! { "chunk": chunk },
        );
        rest = left;
    }
    Ok(nothing())
}
