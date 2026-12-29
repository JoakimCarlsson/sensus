//! Nodes of documents as clients see them: the `DOM` domain.

use crate::agent::{Agent, Session, Topic};
use crate::message::{Answer, Failure, fail, invalid, is_set, nothing, text, unknown};
use crate::remote::Look;
use dom::{Atom, Kind, NodeRef, Quirks, Tree as _};
use json::{Json, object};
use std::path::{Path, PathBuf};
use web::boxes::Quad;
use web::files::Blob;
use web::observer::Change;

/// Returns the name of a node as the DOM writes it.
pub fn node_name(node: NodeRef) -> String {
    match node.kind() {
        Kind::Element => {
            let element = node.as_element().expect("it is an element");
            element.local.as_str().to_owned()
        }
        Kind::Text => "#text".to_owned(),
        Kind::Comment => "#comment".to_owned(),
        Kind::Document => "#document".to_owned(),
        _ => "#document-fragment".to_owned(),
    }
}

/// Returns the number programs know a kind of node by.
pub fn node_type(node: NodeRef) -> u32 {
    match node.kind() {
        Kind::Element => 1,
        Kind::Attr => 2,
        Kind::Text => 3,
        Kind::CData => 4,
        Kind::Instruction => 7,
        Kind::Comment => 8,
        Kind::Document => 9,
        Kind::Doctype => 10,
        _ => 11,
    }
}

/// Returns the document in a frame.
fn inner_document(agent: &Agent, node: NodeRef) -> Option<NodeRef> {
    let window = web::info::info(node)?.window.get()?;
    let place = agent.web().place_number(window);
    if agent.frame(place, |frame| frame.is_remote) == Some(true) {
        return None;
    }
    Some(agent.web().scope_of(window)?.document())
}

impl Agent {
    /// Returns the number of a node.
    pub fn number_of(&self, node: NodeRef) -> u32 {
        let address = node.as_ptr() as usize;
        if let Some(known) = self.kept.numbers.borrow().get(&address) {
            return *known;
        }
        let mut nodes = self.kept.nodes.borrow_mut();
        nodes.push(Some(node));
        let number = nodes.len() as u32;
        self.kept.numbers.borrow_mut().insert(address, number);
        number
    }

    /// Stops keeping the nodes that are in no document that is shown, so that
    /// numbering them does not keep them alive. Their numbers are not reused.
    pub fn forget_gone_nodes(&self) {
        let web = self.web();
        for slot in self.kept.nodes.borrow_mut().iter_mut() {
            let is_gone = slot.is_some_and(|node| {
                !web::node::is_connected(node) || !web.is_in_window(node.owner())
            });
            if is_gone && let Some(node) = slot.take() {
                self.kept
                    .numbers
                    .borrow_mut()
                    .remove(&(node.as_ptr() as usize));
            }
        }
    }

    /// Returns the node a command is about.
    ///
    /// # Errors
    ///
    /// Fails when there is none.
    pub fn node_in(&self, params: &Json) -> Result<NodeRef, Failure> {
        let given = params.get("backendNodeId").as_i64();
        let given = given.or_else(|| params.get("nodeId").as_i64());
        if let Some(number) = given {
            let nodes = self.kept.nodes.borrow();
            let at = usize::try_from(number - 1).ok();
            let found = at.and_then(|at| nodes.get(at).copied().flatten());
            return found.map_or_else(|| fail("Could not find node with given id"), Ok);
        }
        let Some(name) = params.get("objectId").as_str() else {
            return fail("Either nodeId, backendNodeId or objectId must be specified");
        };
        let Some((value, _)) = self.handles.find(name) else {
            return fail("Could not find object with given id");
        };
        match self.web().as_node(value) {
            Some(node) => Ok(node),
            None => fail("Object id doesn't reference a Node"),
        }
    }

    /// Describes a node with what is in it down to a depth, or all of it if the
    /// depth is negative.
    fn show_node(&self, node: NodeRef, depth: i64, pierces: bool) -> Json {
        let number = self.number_of(node);
        let name = match node.kind() {
            Kind::Element => match node.as_element() {
                Some(own) if own.namespace == dom::Namespace::Html => {
                    own.qualified().as_str().to_ascii_uppercase()
                }
                own => own.map_or_else(String::new, |own| own.qualified().as_str().to_owned()),
            },
            Kind::Doctype => node
                .as_character()
                .map_or_else(String::new, |own| own.name.as_str().to_owned()),
            _ => node_name(node),
        };
        let value = match node.kind() {
            Kind::Doctype => String::new(),
            _ => node
                .as_character()
                .map_or_else(String::new, |own| own.data().clone()),
        };
        let mut shown = object! {
            "nodeId": number,
            "backendNodeId": number,
            "nodeType": node_type(node),
            "nodeName": name,
            "localName": node.as_element().map_or("", |own| own.local.as_str()),
            "nodeValue": value,
        };
        if node
            .as_element()
            .is_some_and(|own| own.namespace == dom::Namespace::Svg)
        {
            shown.set("isSVG", true);
        }
        if let Some(parent) = node.parent() {
            shown.set("parentId", self.number_of(parent));
        }
        if matches!(
            node.kind(),
            Kind::Element | Kind::Document | Kind::Fragment | Kind::Shadow
        ) {
            shown.set("childNodeCount", node.children().count());
        }
        if let Some(element) = node.as_element() {
            let attributes = element.attributes();
            let list = attributes.iter().flat_map(|one| {
                [
                    Json::from(one.qualified().as_str().to_owned()),
                    Json::from(one.value.to_string()),
                ]
            });
            shown.set("attributes", Json::Array(list.collect()));
            if let Some(parent) = node.parent()
                && parent.kind() == Kind::Document
                && let Some(window) = self.web().global_for(parent)
            {
                shown.set("frameId", self.frame_id(self.web().place_number(window)));
            }
        }
        if let Some(window) = web::info::info(node).and_then(|info| info.window.get()) {
            shown.set("frameId", self.frame_id(self.web().place_number(window)));
        }
        if let Some(own) = web::document::info(node)
            && node.kind() == Kind::Document
        {
            shown.set("documentURL", own.url.borrow().to_string());
            shown.set("baseURL", self.web().base_url(node).to_string());
            shown.set("xmlVersion", "");
            let is_quirky = node
                .as_document()
                .is_some_and(|own| own.quirks.get() == Quirks::Yes);
            let mode = if is_quirky {
                "QuirksMode"
            } else {
                "NoQuirksMode"
            };
            shown.set("compatibilityMode", mode);
            if let Some(window) = own.global.get() {
                shown.set("frameId", self.frame_id(self.web().place_number(window)));
            }
        }
        if let Some(shadow) = node.as_shadow() {
            let options = shadow.options.get();
            let kind = match (options.is_browsers, options.open) {
                (true, _) => "user-agent",
                (_, true) => "open",
                _ => "closed",
            };
            shown.set("shadowRootType", kind);
        }
        if let Some(root) = node.any_shadow() {
            let root = self.show_node(root, depth - i64::from(depth > 0), pierces);
            shown.set("shadowRoots", Json::Array(vec![root]));
        }
        if let Some(inner) = inner_document(self, node) {
            let depth = if pierces { depth } else { 0 };
            shown.set("contentDocument", self.show_node(inner, depth, pierces));
        }
        let mut children = node.children();
        let is_lone_text = node.as_element().is_some()
            && children
                .next()
                .is_some_and(|child| child.as_text().is_some() && !is_blank(child))
            && children.next().is_none();
        if depth != 0 || is_lone_text {
            let depth = depth - i64::from(depth > 0);
            let children = node.children().filter(|child| !is_blank(*child));
            let children = children.map(|child| self.show_node(child, depth, pierces));
            shown.set("children", Json::Array(children.collect()));
        }
        shown
    }

    /// Returns the outermost document a session sees.
    pub fn document_of(&self, session: &Session) -> Result<NodeRef, Failure> {
        let window = self.window_at(session.place);
        let scope = window.and_then(|window| self.web().scope_of(window));
        match scope {
            Some(scope) => Ok(scope.document()),
            None => fail("Document is not available"),
        }
    }
}

/// Reports whether a node is text that is only space, which clients are not
/// shown.
fn is_blank(node: NodeRef) -> bool {
    node.as_text()
        .is_some_and(|text| text.trim_ascii().is_empty())
}

/// Returns the corners of a quad one after another.
pub fn show_quad(quad: &Quad) -> Json {
    let numbers = quad.iter().flat_map(|(x, y)| [*x, *y]);
    Json::Array(numbers.map(Json::from).collect())
}

/// Returns where the frame a session follows starts in the outermost window,
/// which is what the places it tells of count from.
fn origin_of(agent: &Agent, session: &Session) -> (f64, f64) {
    let web = agent.web();
    let scope = agent.window_at(session.place);
    let scope = scope.and_then(|window| web.scope_of(window));
    scope.map_or((0.0, 0.0), |scope| {
        web.to_outer(scope.document(), [(0.0, 0.0); 4])[0]
    })
}

/// Returns a quad as counted from a point.
fn from_point((left, top): (f64, f64), quad: &Quad) -> Quad {
    quad.map(|(x, y)| (x - left, y - top))
}

/// Returns the files in a folder, each with its path from there, or a file alone.
fn files_in(path: &Path) -> Vec<(PathBuf, String)> {
    let mut found = Vec::new();
    let mut folders = vec![path.to_owned()];
    let top = path.parent().unwrap_or(path);
    while let Some(folder) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten().map(|entry| entry.path()) {
            if entry.is_dir() {
                folders.push(entry);
            } else {
                let shown = entry.strip_prefix(top).unwrap_or(&entry);
                let shown = shown.to_string_lossy().into_owned();
                found.push((entry, shown));
            }
        }
    }
    if !path.is_dir() {
        found.push((path.to_owned(), String::new()));
    }
    found.sort();
    found
}

/// Returns files with the content of others on the disk.
///
/// # Errors
///
/// Fails when one cannot be read.
pub fn read_files(agent: &Agent, paths: &[String]) -> Result<Vec<js::object::Obj>, Failure> {
    let web = agent.web();
    let list = web.new_array(&[]);
    for (path, shown) in paths.iter().flat_map(|path| files_in(Path::new(path))) {
        let bytes = std::fs::read(&path);
        let name = path.file_name().map(|name| name.to_string_lossy());
        let kind = web::mime::kind_for_name(&name.clone().unwrap_or_default());
        let modified = std::fs::metadata(&path).and_then(|data| data.modified());
        let modified = modified.ok().and_then(|time| {
            let since = time.duration_since(std::time::UNIX_EPOCH).ok()?;
            Some(since.as_millis() as f64)
        });
        let made = web.new_file_in(
            bytes.map_or_else(|_| Blob::gone(kind), |bytes| Blob::new(bytes, kind)),
            &name.unwrap_or_default(),
            modified.unwrap_or(0.0),
            &shown,
        );
        web.push(list, made.into());
    }
    Ok(list
        .dense()
        .iter()
        .filter_map(|file| file.as_object())
        .collect())
}

/// Gives a control for files some.
fn set_files(agent: &Agent, params: &Json) -> Answer {
    let node = agent.node_in(params)?;
    if !node.is_html(dom::name::input) || web::form::control_type(node) != "file" {
        return fail("Node is not a file input element");
    }
    let given = params.get("files").items().iter();
    let paths: Vec<String> = given
        .filter_map(|path| path.as_str().map(str::to_owned))
        .collect();
    let web = agent.web();
    web.in_realm(web.realm_for(node), || {
        let known = agent
            .chosen
            .borrow_mut()
            .insert(agent.number_of(node), paths.clone());
        if !paths.is_empty()
            && known.as_ref() == Some(&paths)
            && web.files_of(node).len() == paths.len()
        {
            web.cancel_choice(node);
            return Ok(nothing());
        }
        let mut files = read_files(agent, &paths)?;
        let has_many = web::form::attribute(node, dom::name::multiple).is_some();
        if has_many && crate::message::is_set(params, "append") {
            files.splice(0..0, web.files_of(node));
        }
        web.choose_files(node, files);
        Ok(nothing())
    })
}

/// Tells a session that follows the DOM about children that came or went and
/// characters that changed, where it knows the node.
pub fn tree_changed(agent: &Agent, session: &Session, target: NodeRef, change: &Change) {
    if !session.wants(Topic::Dom) || session.listed.borrow().is_empty() {
        return;
    }
    let is_listed = |node: NodeRef| session.listed.borrow().contains(&agent.number_of(node));
    match *change {
        Change::Data { .. } => {
            let is_known = std::iter::successors(target.parent(), |node| node.parent())
                .take(2)
                .any(is_listed);
            if let (true, Some(text)) = (is_known, target.as_character()) {
                let data = object! {
                    "nodeId": agent.number_of(target),
                    "characterData": text.data().clone(),
                };
                session.send("DOM.characterDataModified", data);
            }
        }
        Change::Children {
            added,
            removed,
            previous,
            ..
        } => {
            let was_inline = || {
                target.parent().is_some_and(is_listed)
                    && target
                        .children()
                        .filter(|child| !added.contains(child))
                        .all(|child| child.as_text().is_some())
            };
            if !is_listed(target) {
                if !was_inline() {
                    return;
                }
                session.listed.borrow_mut().insert(agent.number_of(target));
            }
            let number = agent.number_of(target);
            for node in removed.iter().filter(|node| !is_blank(**node)) {
                let gone = object! {
                    "parentNodeId": number,
                    "nodeId": agent.number_of(*node),
                };
                session.send("DOM.childNodeRemoved", gone);
            }
            let mut before = std::iter::successors(previous, |node| node.previous())
                .find(|node| !is_blank(*node))
                .map_or(0, |node| agent.number_of(node));
            for node in added.iter().filter(|node| !is_blank(**node)) {
                let came = object! {
                    "parentNodeId": number,
                    "previousNodeId": before,
                    "node": agent.show_node(*node, 0, false),
                };
                session.send("DOM.childNodeInserted", came);
                before = agent.number_of(*node);
            }
        }
        Change::Attribute { .. } => {}
    }
}

/// Tells a session that follows the DOM about an attribute of a node it knows.
pub fn attribute_changed(
    agent: &Agent,
    session: &Session,
    node: NodeRef,
    name: &str,
    value: Option<&str>,
) {
    if !session.wants(Topic::Dom) || session.listed.borrow().is_empty() {
        return;
    }
    let Some(parent) = node.parent() else { return };
    if !session.listed.borrow().contains(&agent.number_of(parent)) {
        return;
    }
    let number = agent.number_of(node);
    match value {
        Some(value) => {
            let set = object! { "nodeId": number, "name": name, "value": value };
            session.send("DOM.attributeModified", set);
        }
        None => {
            let gone = object! { "nodeId": number, "name": name };
            session.send("DOM.attributeRemoved", gone);
        }
    }
}

/// Runs `performSearch`: finds nodes by an XPath expression, a selector or a
/// part of their text, name or attributes.
fn perform_search(agent: &Agent, session: &Session, params: &Json) -> Answer {
    let query = text(params, "query")?;
    let document = agent.document_of(session)?;
    let mut found = web::xpath::search(query, document).unwrap_or_default();
    match agent.web().selectors(query) {
        Ok(list) => found.extend(css::query_all(document, &list)),
        Err(_) => {
            agent.web().take_exception();
        }
    }
    collect_matching(document, query, &mut found);
    let mut seen = std::collections::HashSet::new();
    let numbers: Vec<u32> = found
        .into_iter()
        .map(|node| agent.number_of(node))
        .filter(|number| seen.insert(*number))
        .collect();
    let count = numbers.len();
    let mut searches = session.searches.borrow_mut();
    searches.push(numbers);
    Ok(object! { "searchId": searches.len().to_string(), "resultCount": count as u32 })
}

/// Adds the nodes under a node whose text, name or attributes contain a text.
fn collect_matching(node: NodeRef, query: &str, found: &mut Vec<NodeRef>) {
    for child in node.children() {
        let is_match = match child.as_element() {
            Some(element) => {
                element.local.as_str().contains(query)
                    || element
                        .attributes()
                        .iter()
                        .any(|one| one.value.contains(query))
            }
            None => child.as_text().is_some_and(|text| text.contains(query)),
        };
        if is_match {
            found.push(child);
        }
        collect_matching(child, query, found);
    }
}

/// Runs `getSearchResults`.
fn search_results(agent: &Agent, session: &Session, params: &Json) -> Answer {
    let search = text(params, "searchId")?;
    let from = params.get("fromIndex").as_i64().unwrap_or(0).max(0) as usize;
    let to = params.get("toIndex").as_i64().unwrap_or(0).max(0) as usize;
    let numbers = search
        .parse::<usize>()
        .ok()
        .and_then(|at| session.searches.borrow().get(at.checked_sub(1)?).cloned());
    let Some(numbers) = numbers else {
        return fail("No search session with given id found");
    };
    let Some(wanted) = numbers.get(from..to) else {
        return fail("Invalid search result range");
    };
    for number in wanted {
        let node = agent.node_in(&object! { "nodeId": *number })?;
        lead_to(agent, session, node);
    }
    let wanted = wanted.iter().map(|number| Json::from(*number));
    Ok(object! { "nodeIds": Json::Array(wanted.collect()) })
}

/// Runs `setAttributesAsText`: sets the attributes written as in markup, and
/// removes the named one if the text does not have it.
fn set_attributes_as_text(agent: &Agent, params: &Json) -> Answer {
    let node = agent.node_in(params)?;
    if node.as_element().is_none() {
        return fail("Node is not an Element");
    }
    let given = written_attributes(text(params, "text")?);
    if let Some(name) = params.get("name").as_str()
        && !given.iter().any(|(known, _)| known == name)
    {
        agent
            .web()
            .drop_attribute(node, dom::Namespace::None, Atom::new(name));
    }
    for (name, value) in given {
        agent.web().set_attribute(node, Atom::new(&name), &value);
    }
    Ok(nothing())
}

/// Reads attributes written as in markup, as names and values.
fn written_attributes(mut text: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    loop {
        text = text.trim_start();
        if text.is_empty() {
            return found;
        }
        let end = text
            .find(|c: char| c == '=' || c.is_ascii_whitespace())
            .unwrap_or(text.len())
            .max(1);
        let (name, rest) = text.split_at(text.ceil_char_boundary(end));
        text = rest.trim_start();
        let mut value = "";
        if let Some(rest) = text.strip_prefix('=') {
            let rest = rest.trim_start();
            let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''));
            let (held, after) = match quote {
                Some(quote) => rest[1..].split_once(quote).unwrap_or((&rest[1..], "")),
                None => rest
                    .split_once(|c: char| c.is_ascii_whitespace())
                    .unwrap_or((rest, "")),
            };
            value = held;
            text = after;
        }
        let value = value.replace("&quot;", "\"").replace("&amp;", "&");
        found.push((name.to_ascii_lowercase(), value));
    }
}

/// Notes that a session was sent the children of a node down to a depth, or of
/// everything in it if the depth is negative.
fn mark(agent: &Agent, session: &Session, node: NodeRef, depth: i64) {
    if depth == 0 {
        return;
    }
    session.listed.borrow_mut().insert(agent.number_of(node));
    for child in node.children().filter(|child| !is_blank(*child)) {
        mark(agent, session, child, depth - i64::from(depth > 0));
    }
}

/// Sends a session that follows the DOM what it does not know yet of the way
/// from the document to a node, so that it can place the node in its tree.
fn lead_to(agent: &Agent, session: &Session, node: NodeRef) {
    if !session.wants(Topic::Dom) {
        return;
    }
    let above = |node: NodeRef| {
        node.parent()
            .or_else(|| node.as_shadow().map(|own| own.host))
    };
    let way: Vec<NodeRef> = std::iter::successors(above(node), |node| above(*node)).collect();
    for parent in way.into_iter().rev() {
        let number = agent.number_of(parent);
        if !session.listed.borrow_mut().insert(number) {
            continue;
        }
        let children = parent.children().filter(|child| !is_blank(*child));
        let shown = children.map(|child| agent.show_node(child, 0, false));
        let shown = object! {
            "parentId": number,
            "nodes": Json::Array(shown.collect()),
        };
        session.send("DOM.setChildNodes", shown);
    }
}

/// Runs `querySelector` or `querySelectorAll`.
fn query(agent: &Agent, session: &Session, params: &Json, all: bool) -> Answer {
    let node = agent.node_in(params)?;
    let selector = text(params, "selector")?;
    let Ok(list) = agent.web().selectors(selector) else {
        agent.web().take_exception();
        return fail("DOM Error while querying");
    };
    if all {
        let found = css::query_all(node, &list).into_iter();
        let found = found.map(|node| {
            lead_to(agent, session, node);
            Json::from(agent.number_of(node))
        });
        return Ok(object! { "nodeIds": Json::Array(found.collect()) });
    }
    let found = css::query(node, &list).map_or(0, |node| {
        lead_to(agent, session, node);
        agent.number_of(node)
    });
    Ok(object! { "nodeId": found })
}

/// Gives a client the object that stands for a node.
fn resolve(agent: &Agent, session: &Session, params: &Json) -> Answer {
    let node = agent.node_in(params)?;
    let web = agent.web();
    let Some(window) = web.global_for(node.owner()) else {
        return fail("Node with given id does not belong to the document");
    };
    let context = match params.get("executionContextId").as_i64() {
        Some(id) => {
            let id = u32::try_from(id).unwrap_or(0);
            let known = agent.context(id);
            if known.is_err() {
                return fail("Node with given id does not belong to the document");
            }
            id
        }
        None => {
            let place = web.place_number(window);
            agent.context_of(place, None).unwrap_or(0)
        }
    };
    let apart = agent.context(context).is_ok_and(|(of, _)| {
        let site = |window| agent.frame(web.place_number(window), |frame| frame.site.clone());
        site(of) != site(window)
    });
    if apart {
        return fail("Node with given id does not belong to the document");
    }
    let look = Look {
        group: params.get("objectGroup").as_str().unwrap_or(""),
        context,
        session: session.number,
        ..Look::default()
    };
    let shown = crate::remote::show(web, &agent.handles, web.wrap(node), look)?;
    Ok(object! { "object": shown })
}

/// Returns the node at a place.
fn node_at(agent: &Agent, session: &Session, params: &Json) -> Answer {
    let x = crate::message::number(params, "x")?;
    let y = crate::message::number(params, "y")?;
    let Some(window) = agent.window_at(session.place) else {
        return fail("Document is not available");
    };
    let web = agent.web();
    let spots = web.spots_at(window, x, y);
    let Some(spot) = spots.last() else {
        return fail("No node found at given location");
    };
    let frame = web.global_for(spot.node.owner());
    let frame = frame.map_or(session.place, |frame| web.place_number(frame));
    let number = agent.number_of(spot.node);
    Ok(object! {
        "backendNodeId": number,
        "nodeId": number,
        "frameId": agent.frame_id(frame),
    })
}

/// Returns the words that name the field of a form a piece of a card or of an
/// address goes into, the most telling first.
fn field_words(kind: &str) -> &'static [&'static str] {
    match kind {
        "number" => &["number", "cardnum"],
        "name" => &["ccname", "cc-name", "name"],
        "expiryMonth" => &["month", "ccmm"],
        "expiryYear" => &["year", "ccyy"],
        "cvc" => &["cvc", "cvv", "csc"],
        "NAME_FULL" => &["name"],
        "NAME_FIRST" => &["given-name", "first"],
        "NAME_LAST" => &["family-name", "last"],
        "ADDRESS_HOME_STREET_ADDRESS" | "ADDRESS_HOME_LINE1" => &["street", "address"],
        "ADDRESS_HOME_CITY" => &["city", "address-level2"],
        "ADDRESS_HOME_STATE" => &["state", "address-level1", "region"],
        "ADDRESS_HOME_ZIP" => &["zip", "postal"],
        "ADDRESS_HOME_COUNTRY" => &["country"],
        "EMAIL_ADDRESS" => &["email"],
        "PHONE_HOME_WHOLE_NUMBER" => &["phone", "tel"],
        _ => &[],
    }
}

/// Fills the fields of the form a field is in with a card or an address. Each
/// filled field hears `input` and `change`.
///
/// # Errors
///
/// Fails when the field is not known or neither a card nor an address is given.
pub fn autofill(agent: &Agent, params: &Json) -> Answer {
    let found = params.get("fieldId").as_i64().unwrap_or(0);
    let field = agent.node_in(&object! { "backendNodeId": found })?;
    let card = params.get("card");
    let mut pieces: Vec<(&str, &str)> = Vec::new();
    if *card != Json::Null {
        for kind in ["number", "expiryMonth", "expiryYear", "cvc", "name"] {
            pieces.extend(card.get(kind).as_str().map(|value| (kind, value)));
        }
    } else {
        for one in params.get("address").get("fields").items() {
            let kind = one.get("name").as_str();
            pieces.extend(kind.zip(one.get("value").as_str()));
        }
    }
    if pieces.is_empty() {
        return fail("Either card or address must be given");
    }
    let form = field
        .ancestors()
        .find(|node| node.is_html(dom::name::form))
        .unwrap_or_else(|| field.owner());
    let web = agent.web();
    let mut left: Vec<NodeRef> = form
        .descendants()
        .filter(|node| {
            node.is_html(dom::name::input)
                && !matches!(
                    web::form::control_type(*node).as_str(),
                    "submit" | "button" | "reset" | "file" | "hidden" | "image"
                )
        })
        .collect();
    web.in_realm(web.realm_for(field), || {
        for (kind, value) in pieces {
            let at = field_words(kind).iter().find_map(|word| {
                left.iter().position(|node| {
                    [dom::name::id, dom::name::name, dom::name::autocomplete]
                        .into_iter()
                        .filter_map(|local| web::form::attribute(*node, local))
                        .any(|text| text.to_ascii_lowercase().contains(word))
                })
            });
            let Some(at) = at else { continue };
            let node = left.remove(at);
            if web::control::set_value(web, node, value).is_ok() {
                use web::event::flag::{BUBBLES, COMPOSED};
                web::event::fire_at(web, node, "input", BUBBLES | COMPOSED);
                web::event::fire_at(web, node, "change", BUBBLES);
            }
        }
    });
    Ok(nothing())
}

/// Runs a command of the `DOM` domain.
pub fn run(agent: &Agent, session: &Session, name: &str, params: &Json) -> Answer {
    let web = agent.web();
    let depth = |missing: i64| params.get("depth").as_i64().unwrap_or(missing);
    match name {
        "enable" | "disable" => {
            session.follow(Topic::Dom, name == "enable");
            Ok(nothing())
        }
        "getDocument" => {
            let document = agent.document_of(session)?;
            web.settle_media();
            let depth = depth(2);
            session.listed.borrow_mut().clear();
            mark(agent, session, document, depth);
            let shown = agent.show_node(document, depth, is_set(params, "pierce"));
            Ok(object! { "root": shown })
        }
        "describeNode" => {
            let node = agent.node_in(params)?;
            web.settle_media();
            let mut shown = agent.show_node(node, depth(0), is_set(params, "pierce"));
            shown.set("nodeId", 0);
            Ok(object! { "node": shown })
        }
        "requestNode" => {
            let node = agent.node_in(params)?;
            lead_to(agent, session, node);
            Ok(object! { "nodeId": agent.number_of(node) })
        }
        "pushNodesByBackendIdsToFrontend" => {
            let ids = params.get("backendNodeIds").clone();
            for id in ids.items() {
                let node = agent.node_in(&object! { "backendNodeId": id.clone() })?;
                lead_to(agent, session, node);
            }
            Ok(object! { "nodeIds": ids })
        }
        "resolveNode" => resolve(agent, session, params),
        "getContentQuads" => {
            let node = agent.node_in(params)?;
            let quads = web.quads_of(node);
            if quads.is_empty() {
                return fail("Could not compute content quads.");
            }
            let origin = origin_of(agent, session);
            let quads = quads
                .iter()
                .map(|quad| show_quad(&from_point(origin, quad)));
            Ok(object! { "quads": Json::Array(quads.collect()) })
        }
        "getBoxModel" => {
            let node = agent.node_in(params)?;
            let Some((quads, (width, height))) = web.model_of(node) else {
                return fail("Could not compute box model.");
            };
            let origin = origin_of(agent, session);
            let [content, padding, border, margin] =
                quads.map(|quad| show_quad(&from_point(origin, &quad)));
            Ok(object! {
                "model": object! {
                    "content": content,
                    "padding": padding,
                    "border": border,
                    "margin": margin,
                    "width": width.round(),
                    "height": height.round(),
                },
            })
        }
        "scrollIntoViewIfNeeded" => {
            let node = agent.node_in(params)?;
            if !web::node::is_connected(node) {
                return fail("Node is detached from document");
            }
            if web.quads_of(node).is_empty() {
                return fail("Node does not have a layout object");
            }
            web.reveal(node);
            Ok(nothing())
        }
        "getFrameOwner" => {
            let wanted = agent.place_in(session, params)?;
            let window = agent.window_at(wanted).expect("the place was checked");
            let scope = web.scope_of(window).expect("frames are windows");
            let Some(frame) = scope.window().frame.get() else {
                return fail("Frame with the given id does not belong to the target.");
            };
            let number = agent.number_of(frame);
            Ok(object! { "backendNodeId": number, "nodeId": number })
        }
        "querySelector" => query(agent, session, params, false),
        "querySelectorAll" => query(agent, session, params, true),
        "performSearch" => perform_search(agent, session, params),
        "getSearchResults" => search_results(agent, session, params),
        "discardSearchResults" => Ok(nothing()),
        "setAttributesAsText" => set_attributes_as_text(agent, params),
        "focus" => {
            let node = agent.node_in(params)?;
            if !web::html::is_focusable(node) {
                return fail("Element is not focusable");
            }
            web.focus(node);
            Ok(nothing())
        }
        "getOuterHTML" => {
            let node = match params.members().is_empty() {
                true => agent.document_of(session)?,
                false => agent.node_in(params)?,
            };
            let markup = match node.kind() {
                Kind::Document => html::inner_html(node, true),
                _ => html::outer_html(node, true),
            };
            Ok(object! { "outerHTML": markup })
        }
        "setFileInputFiles" => set_files(agent, params),
        "getNodeForLocation" => node_at(agent, session, params),
        "setAttributeValue" => {
            let node = agent.node_in(params)?;
            if node.as_element().is_none() {
                return fail("Node is not an Element");
            }
            let local = Atom::new(text(params, "name")?);
            web.set_attribute(node, local, text(params, "value")?);
            Ok(nothing())
        }
        "removeAttribute" => {
            let node = agent.node_in(params)?;
            if node.as_element().is_none() {
                return fail("Node is not an Element");
            }
            let local = Atom::new(text(params, "name")?);
            web.drop_attribute(node, dom::Namespace::None, local);
            Ok(nothing())
        }
        "getAttributes" => {
            let node = agent.node_in(params)?;
            let shown = agent.show_node(node, 0, false);
            Ok(object! { "attributes": shown.get("attributes").clone() })
        }
        "removeNode" => {
            web.remove(agent.node_in(params)?);
            Ok(nothing())
        }
        "setNodeValue" => {
            let node = agent.node_in(params)?;
            if node.as_character().is_none() {
                return fail("Can only set value of text nodes");
            }
            web.replace_data(node, 0, u32::MAX, text(params, "value")?);
            Ok(nothing())
        }
        "requestChildNodes" => {
            let node = agent.node_in(params)?;
            let depth = depth(1);
            mark(agent, session, node, depth);
            let children = node.children().filter(|child| !is_blank(*child));
            let shown = children.map(|child| agent.show_node(child, depth - 1, false));
            let shown = object! {
                "parentId": agent.number_of(node),
                "nodes": Json::Array(shown.collect()),
            };
            session.send("DOM.setChildNodes", shown);
            Ok(nothing())
        }
        "markUndoableState" | "setInspectedNode" => Ok(nothing()),
        "getFileInfo" => invalid("Object id doesn't reference a File"),
        _ => unknown(&format!("DOM.{name}")),
    }
}
