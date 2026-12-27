//! What XPath expressions find.

use super::parse::{Axis, Expr, Function, Operator, Start, Step, Test};
use crate::custom::is_html_document;
use dom::{Atom, Kind, Namespace, NodeRef};
use std::collections::HashSet;

/// Something a path can find.
#[derive(Clone, Copy)]
pub enum Item {
    /// A node.
    Node(NodeRef),
    /// An attribute of an element, by its place.
    Attribute(NodeRef, u32),
}

/// The value of an expression.
pub enum Found {
    /// Nodes in the order of the document.
    Items(Vec<Item>),
    /// A number.
    Number(f64),
    /// Text.
    Text(String),
    /// Whether something holds.
    Bool(bool),
}

/// An expression has a value of the wrong type.
#[derive(Debug)]
pub struct Mismatch;

/// What an expression is about.
#[derive(Clone, Copy)]
pub struct Context {
    /// The node.
    pub item: Item,
    /// Its number among others.
    pub position: usize,
    /// How many there are.
    pub size: usize,
}

impl Item {
    /// Returns what tells this one from others.
    fn key(self) -> (usize, u32) {
        match self {
            Item::Node(node) => (node.as_ptr() as usize, 0),
            Item::Attribute(node, at) => (node.as_ptr() as usize, at + 1),
        }
    }

    /// Returns the item for a node.
    pub fn of(node: NodeRef) -> Item {
        if let Some(attr) = node.as_attr()
            && let Some(owner) = attr.element.get()
            && let Some(element) = owner.as_element()
        {
            let own = attr.attribute.borrow();
            let place = element
                .attributes()
                .iter()
                .position(|known| known.local == own.local && known.namespace == own.namespace);
            if let Some(place) = place {
                return Item::Attribute(owner, place as u32);
            }
        }
        Item::Node(node)
    }

    /// Returns the text the item stands for.
    pub fn text(self) -> String {
        match self {
            Item::Attribute(node, at) => {
                let element = node.as_element().expect("only elements have attributes");
                let attributes = element.attributes();
                attributes
                    .get(at as usize)
                    .map_or_else(String::new, |own| own.value.to_string())
            }
            Item::Node(node) => match (node.as_attr(), node.as_character()) {
                (Some(attr), _) => attr.attribute.borrow().value.to_string(),
                (_, Some(text)) => text.data().clone(),
                _ => node.text_content(),
            },
        }
    }

    /// Returns the namespace, prefix and local name.
    fn name(self) -> (&'static str, Atom, Atom) {
        let empty = Atom::new("");
        match self {
            Item::Attribute(node, at) => {
                let element = node.as_element().expect("only elements have attributes");
                let attributes = element.attributes();
                match attributes.get(at as usize) {
                    Some(own) => (own.namespace.url(), own.prefix, own.local),
                    None => ("", empty, empty),
                }
            }
            Item::Node(node) => {
                if let Some(element) = node.as_element() {
                    return (element.namespace.url(), element.prefix.get(), element.local);
                }
                if let Some(attr) = node.as_attr() {
                    let own = attr.attribute.borrow();
                    return (own.namespace.url(), own.prefix, own.local);
                }
                match node.as_character() {
                    Some(text) if node.kind() == Kind::Instruction => ("", empty, text.name),
                    _ => ("", empty, empty),
                }
            }
        }
    }

    /// Returns the item around this one.
    fn parent(self) -> Option<NodeRef> {
        match self {
            Item::Node(node) => node.parent(),
            Item::Attribute(node, _) => Some(node),
        }
    }
}

/// Reads a number as XPath writes it.
fn to_number(text: &str) -> f64 {
    let text = text.trim_matches([' ', '\t', '\r', '\n']);
    let digits = text.strip_prefix('-').unwrap_or(text);
    let is_plain = digits.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    let has_digit = digits.bytes().any(|b| b.is_ascii_digit());
    if !is_plain || !has_digit {
        return f64::NAN;
    }
    text.parse().unwrap_or(f64::NAN)
}

/// Writes a number as XPath does.
fn from_number(number: f64) -> String {
    if number.is_nan() {
        "NaN".to_owned()
    } else if number.is_infinite() {
        if number > 0.0 {
            "Infinity"
        } else {
            "-Infinity"
        }
        .to_owned()
    } else if number == 0.0 {
        "0".to_owned()
    } else {
        number.to_string()
    }
}

impl Found {
    /// Returns the value as a number.
    pub fn number(&self) -> f64 {
        match self {
            Found::Number(number) => *number,
            Found::Bool(is) => f64::from(u8::from(*is)),
            _ => to_number(&self.text()),
        }
    }

    /// Returns the value as text.
    pub fn text(&self) -> String {
        match self {
            Found::Items(items) => items.first().map_or_else(String::new, |item| item.text()),
            Found::Number(number) => from_number(*number),
            Found::Text(text) => text.clone(),
            Found::Bool(is) => is.to_string(),
        }
    }

    /// Returns whether the value counts as true.
    pub fn is_true(&self) -> bool {
        match self {
            Found::Items(items) => !items.is_empty(),
            Found::Number(number) => *number != 0.0 && !number.is_nan(),
            Found::Text(text) => !text.is_empty(),
            Found::Bool(is) => *is,
        }
    }
}

/// Puts items in the order of the document and drops those that are there
/// twice.
fn ordered(items: Vec<Item>) -> Vec<Item> {
    let Some(first) = items.first() else {
        return items;
    };
    let mut left: HashSet<(usize, u32)> = items.iter().map(|item| item.key()).collect();
    let (Item::Node(start) | Item::Attribute(start, _)) = *first;
    let root = crate::node::root(start);
    let mut made = Vec::with_capacity(left.len());
    let mut at = Some(root);
    while let Some(node) = at {
        if left.is_empty() {
            break;
        }
        if left.remove(&Item::Node(node).key()) {
            made.push(Item::Node(node));
        }
        if let Some(element) = node.as_element() {
            for place in 0..element.attributes().len() as u32 {
                let item = Item::Attribute(node, place);
                if left.remove(&item.key()) {
                    made.push(item);
                }
            }
        }
        at = after(node, root, true);
    }
    made
}

/// Returns the node after another one in the tree below `top`, without going
/// into it unless that is wanted.
fn after(node: NodeRef, top: NodeRef, enters: bool) -> Option<NodeRef> {
    if enters && let Some(first) = node.first() {
        return Some(first);
    }
    let mut at = node;
    loop {
        if at == top {
            return None;
        }
        if let Some(next) = at.next() {
            return Some(next);
        }
        at = at.parent()?;
    }
}

/// Reports whether a step wants an item.
fn is_wanted(step: &Step, item: Item) -> bool {
    let (space, local) = match &step.test {
        Test::Any => return true,
        Test::Name { space, local } => (space.as_deref(), *local),
        test => {
            let Item::Node(node) = item else {
                return false;
            };
            return match (test, node.kind()) {
                (Test::Text, Kind::Text | Kind::CData) | (Test::Comment, Kind::Comment) => true,
                (Test::Instruction(wanted), Kind::Instruction) => wanted
                    .as_deref()
                    .is_none_or(|wanted| item.name().2.as_str() == wanted),
                _ => false,
            };
        }
    };
    let (own_space, _, own_local) = item.name();
    let is_attribute = match item {
        Item::Attribute(..) => true,
        Item::Node(node) => node.as_attr().is_some(),
    };
    if is_attribute {
        return step.axis == Axis::Attribute
            && own_space != Namespace::Xmlns.url()
            && match local {
                Some(local) => own_local == local && own_space == space.unwrap_or(""),
                None => space.is_none_or(|space| own_space == space),
            };
    }
    let Item::Node(node) = item else { return false };
    let Some(element) = node.as_element() else {
        return false;
    };
    let Some(local) = local else {
        return space.is_none_or(|space| own_space == space);
    };
    if is_html_document(node.owner()) {
        if element.namespace == Namespace::Html {
            return own_local.as_str().eq_ignore_ascii_case(local.as_str())
                && space.is_none_or(|space| own_space == space);
        }
        return own_local == local && space.is_some_and(|space| own_space == space);
    }
    own_local == local && own_space == space.unwrap_or("")
}

/// Calls a function with the nodes below another one.
fn below(node: NodeRef, mut visit: impl FnMut(NodeRef)) {
    let mut at = node.first();
    while let Some(own) = at {
        visit(own);
        at = after(own, node, true);
    }
}

/// Returns what a step finds from an item, the nearest first.
fn walk(step: &Step, from: Item) -> Vec<Item> {
    let mut found = Vec::new();
    let mut offer = |item: Item| {
        if is_wanted(step, item) {
            found.push(item);
        }
    };
    let node = match from {
        Item::Node(node) => Some(node),
        Item::Attribute(..) => None,
    };
    match step.axis {
        Axis::Itself => offer(from),
        Axis::Child => {
            for child in node.iter().flat_map(|node| node.children()) {
                offer(Item::Node(child));
            }
        }
        Axis::Descendant | Axis::DescendantOrSelf => {
            if step.axis == Axis::DescendantOrSelf {
                offer(from);
            }
            if let Some(node) = node {
                below(node, |node| offer(Item::Node(node)));
            }
        }
        Axis::Parent => {
            if let Some(parent) = from.parent() {
                offer(Item::Node(parent));
            }
        }
        Axis::Ancestor | Axis::AncestorOrSelf => {
            if step.axis == Axis::AncestorOrSelf {
                offer(from);
            }
            let mut at = from.parent();
            while let Some(node) = at {
                offer(Item::Node(node));
                at = node.parent();
            }
        }
        Axis::Attribute => {
            if let Some(element) = node.as_ref().and_then(|node| node.as_element()) {
                for place in 0..element.attributes().len() as u32 {
                    offer(Item::Attribute(node.expect("it has attributes"), place));
                }
            }
        }
        Axis::FollowingSibling => {
            let mut at = node.and_then(|node| node.next());
            while let Some(node) = at {
                offer(Item::Node(node));
                at = node.next();
            }
        }
        Axis::PrecedingSibling => {
            let mut at = node.and_then(|node| node.previous());
            while let Some(node) = at {
                offer(Item::Node(node));
                at = node.previous();
            }
        }
        Axis::Following => {
            let (start, enters) = match from {
                Item::Node(node) => (node, false),
                Item::Attribute(node, _) => (node, true),
            };
            let root = crate::node::root(start);
            let mut at = after(start, root, enters);
            while let Some(node) = at {
                offer(Item::Node(node));
                at = after(node, root, true);
            }
        }
        Axis::Preceding => {
            let (Item::Node(start) | Item::Attribute(start, _)) = from;
            let mut around = Some(start);
            while let Some(node) = around {
                let mut at = node.previous();
                while let Some(own) = at {
                    let mut inner = Vec::new();
                    below(own, |node| inner.push(node));
                    for node in inner.into_iter().rev() {
                        offer(Item::Node(node));
                    }
                    offer(Item::Node(own));
                    at = own.previous();
                }
                around = node.parent();
            }
        }
        Axis::Namespace => {}
    }
    found
}

/// Reports whether an axis goes against the order of the document.
fn is_backward(axis: Axis) -> bool {
    matches!(
        axis,
        Axis::Ancestor | Axis::AncestorOrSelf | Axis::Preceding | Axis::PrecedingSibling
    )
}

/// Keeps the items something holds for.
fn filter(items: Vec<Item>, filters: &[Expr]) -> Result<Vec<Item>, Mismatch> {
    let mut items = items;
    for filter in filters {
        if let Expr::Number(wanted) = filter {
            let place = *wanted as usize;
            let is_whole = place as f64 == *wanted && place > 0;
            let kept = is_whole.then(|| items.get(place - 1).copied());
            items = kept.flatten().into_iter().collect();
            continue;
        }
        let size = items.len();
        let mut kept = Vec::new();
        for (at, item) in items.into_iter().enumerate() {
            let context = Context {
                item,
                position: at + 1,
                size,
            };
            let holds = match run(filter, &context)? {
                Found::Number(number) => number == (at + 1) as f64,
                found => found.is_true(),
            };
            if holds {
                kept.push(item);
            }
        }
        items = kept;
    }
    Ok(items)
}

/// Finds the end of a path.
fn follow(start: Vec<Item>, steps: &[Step]) -> Result<Vec<Item>, Mismatch> {
    let mut items = start;
    for step in steps {
        if let [only] = items[..] {
            items = filter(walk(step, only), &step.filters)?;
            if is_backward(step.axis) {
                items.reverse();
            }
            continue;
        }
        let mut found = Vec::new();
        for item in items {
            found.append(&mut filter(walk(step, item), &step.filters)?);
        }
        let is_ordered = matches!(step.axis, Axis::Itself | Axis::Attribute);
        items = if is_ordered { found } else { ordered(found) };
    }
    Ok(items)
}

/// Compares two values that are not nodes.
fn compare_plain(operator: Operator, left: &Found, right: &Found) -> bool {
    let equal = || match (left, right) {
        (Found::Bool(_), _) | (_, Found::Bool(_)) => left.is_true() == right.is_true(),
        (Found::Number(_), _) | (_, Found::Number(_)) => left.number() == right.number(),
        _ => left.text() == right.text(),
    };
    match operator {
        Operator::Equal => equal(),
        Operator::Unequal => !equal(),
        Operator::Less => left.number() < right.number(),
        Operator::LessEqual => left.number() <= right.number(),
        Operator::Greater => left.number() > right.number(),
        _ => left.number() >= right.number(),
    }
}

/// Compares two values. Nodes compare as asked if any of them does.
fn compare(operator: Operator, left: &Found, right: &Found) -> bool {
    match (left, right) {
        (Found::Items(_), Found::Bool(_)) => {
            compare_plain(operator, &Found::Bool(left.is_true()), right)
        }
        (Found::Bool(_), Found::Items(_)) => {
            compare_plain(operator, left, &Found::Bool(right.is_true()))
        }
        (Found::Items(ours), Found::Items(others)) => {
            let others: Vec<Found> = others.iter().map(|item| Found::Text(item.text())).collect();
            if operator == Operator::Equal {
                let known: HashSet<String> = others.iter().map(Found::text).collect();
                return ours.iter().any(|item| known.contains(&item.text()));
            }
            ours.iter().any(|item| {
                let own = Found::Text(item.text());
                others
                    .iter()
                    .any(|other| compare_plain(operator, &own, other))
            })
        }
        (Found::Items(items), _) => items
            .iter()
            .any(|item| compare_plain(operator, &Found::Text(item.text()), right)),
        (_, Found::Items(items)) => items
            .iter()
            .any(|item| compare_plain(operator, left, &Found::Text(item.text()))),
        _ => compare_plain(operator, left, right),
    }
}

/// Rounds a number, half up.
fn round(number: f64) -> f64 {
    if number.fract() == 0.0 || number.is_nan() {
        number
    } else {
        (number + 0.5).floor()
    }
}

/// Returns a part of a text, given the number of its first character and how
/// many it has.
fn substring(text: &str, from: f64, count: Option<f64>) -> String {
    let start = round(from);
    let end = count.map_or(f64::INFINITY, |count| start + round(count));
    let numbered = text.chars().enumerate();
    numbered
        .filter(|(at, _)| {
            let place = (*at + 1) as f64;
            place >= start && place < end
        })
        .map(|(_, c)| c)
        .collect()
}

/// Reports whether the language of an item is another one or a kind of it.
fn has_language(item: Item, wanted: &str) -> bool {
    let (Item::Node(node) | Item::Attribute(node, _)) = item;
    let mut at = Some(node);
    while let Some(node) = at {
        if let Some(element) = node.as_element() {
            let attributes = element.attributes();
            let own = attributes.iter().find(|own| {
                own.local.as_str() == "lang"
                    && matches!(own.namespace, Namespace::Xml | Namespace::None)
            });
            if let Some(own) = own {
                let value = own.value.to_ascii_lowercase();
                let wanted = wanted.to_ascii_lowercase();
                let rest = value.strip_prefix(&wanted);
                return rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('-'));
            }
        }
        at = node.parent();
    }
    false
}

/// Finds elements by the names in a value.
fn by_names(found: &Found, item: Item) -> Vec<Item> {
    let names = match found {
        Found::Items(items) => {
            let texts: Vec<String> = items.iter().map(|item| item.text()).collect();
            texts.join(" ")
        }
        _ => found.text(),
    };
    let (Item::Node(node) | Item::Attribute(node, _)) = item;
    let root = crate::node::root(node);
    let found = names
        .split([' ', '\t', '\r', '\n'])
        .filter_map(|name| crate::text::by_id(root, name));
    ordered(found.map(Item::Node).collect())
}

/// Calls a function.
fn call(function: Function, args: &[Expr], context: &Context) -> Result<Found, Mismatch> {
    let value = |at: usize| run(&args[at], context);
    let own_or = |at: usize| match args.get(at) {
        Some(expr) => run(expr, context),
        None => Ok(Found::Items(vec![context.item])),
    };
    let items = |at: usize| match run(&args[at], context)? {
        Found::Items(items) => Ok(items),
        _ => Err(Mismatch),
    };
    let named = |read: fn((&'static str, Atom, Atom)) -> String| match own_or(0)? {
        Found::Items(items) => {
            let text = items.first().map(|item| read(item.name()));
            Ok(Found::Text(text.unwrap_or_default()))
        }
        _ => Err(Mismatch),
    };
    Ok(match function {
        Function::Boolean => Found::Bool(value(0)?.is_true()),
        Function::Not => Found::Bool(!value(0)?.is_true()),
        Function::True => Found::Bool(true),
        Function::False => Found::Bool(false),
        Function::Ceiling => Found::Number(value(0)?.number().ceil()),
        Function::Floor => Found::Number(value(0)?.number().floor()),
        Function::Round => Found::Number(round(value(0)?.number())),
        Function::Number => Found::Number(own_or(0)?.number()),
        Function::Count => Found::Number(items(0)?.len() as f64),
        Function::Sum => {
            let items = items(0)?;
            Found::Number(items.iter().map(|item| to_number(&item.text())).sum())
        }
        Function::Position => Found::Number(context.position as f64),
        Function::Last => Found::Number(context.size as f64),
        Function::Id => Found::Items(by_names(&value(0)?, context.item)),
        Function::Lang => Found::Bool(has_language(context.item, &value(0)?.text())),
        Function::LocalName => named(|(_, _, local)| local.as_str().to_owned())?,
        Function::NamespaceUri => named(|(space, _, _)| space.to_owned())?,
        Function::Name => named(|(_, prefix, local)| {
            if prefix.as_str().is_empty() {
                local.as_str().to_owned()
            } else {
                format!("{}:{}", prefix.as_str(), local.as_str())
            }
        })?,
        Function::String => Found::Text(own_or(0)?.text()),
        Function::StringLength => Found::Number(own_or(0)?.text().chars().count() as f64),
        Function::NormalizeSpace => {
            let text = own_or(0)?.text();
            let words = text.split([' ', '\t', '\r', '\n']);
            let words: Vec<&str> = words.filter(|word| !word.is_empty()).collect();
            Found::Text(words.join(" "))
        }
        Function::Concat => {
            let mut text = String::new();
            for arg in args {
                text.push_str(&run(arg, context)?.text());
            }
            Found::Text(text)
        }
        Function::Contains => Found::Bool(value(0)?.text().contains(&value(1)?.text())),
        Function::StartsWith => Found::Bool(value(0)?.text().starts_with(&value(1)?.text())),
        Function::SubstringBefore => {
            let text = value(0)?.text();
            let before = text.split_once(&value(1)?.text());
            Found::Text(before.map_or("", |(before, _)| before).to_owned())
        }
        Function::SubstringAfter => {
            let text = value(0)?.text();
            let after = text.split_once(&value(1)?.text());
            Found::Text(after.map_or("", |(_, after)| after).to_owned())
        }
        Function::Substring => {
            let count = match args.len() {
                3 => Some(value(2)?.number()),
                _ => None,
            };
            Found::Text(substring(&value(0)?.text(), value(1)?.number(), count))
        }
        Function::Translate => {
            let from: Vec<char> = value(1)?.text().chars().collect();
            let to: Vec<char> = value(2)?.text().chars().collect();
            let text = value(0)?.text();
            let moved =
                text.chars()
                    .filter_map(|c| match from.iter().position(|known| *known == c) {
                        Some(at) => to.get(at).copied(),
                        None => Some(c),
                    });
            Found::Text(moved.collect())
        }
    })
}

/// Finds the value of an expression.
///
/// # Errors
///
/// Fails when nodes are needed and something else is given.
pub fn run(expr: &Expr, context: &Context) -> Result<Found, Mismatch> {
    Ok(match expr {
        Expr::Number(number) => Found::Number(*number),
        Expr::Text(text) => Found::Text(text.to_string()),
        Expr::Negative(inner) => Found::Number(-run(inner, context)?.number()),
        Expr::Call(function, args) => call(*function, args, context)?,
        Expr::Path(start, steps) => {
            let start = match start {
                Start::Here => vec![context.item],
                Start::Root => {
                    let (Item::Node(node) | Item::Attribute(node, _)) = context.item;
                    vec![Item::Node(crate::node::root(node))]
                }
                Start::From(inner, filters) => match run(inner, context)? {
                    Found::Items(items) => filter(items, filters)?,
                    _ => return Err(Mismatch),
                },
            };
            Found::Items(follow(start, steps)?)
        }
        Expr::Both(operator, left, right) => {
            let left = run(left, context)?;
            match operator {
                Operator::Or if left.is_true() => return Ok(Found::Bool(true)),
                Operator::And if !left.is_true() => return Ok(Found::Bool(false)),
                _ => {}
            }
            let right = run(right, context)?;
            let number =
                |apply: fn(f64, f64) -> f64| Found::Number(apply(left.number(), right.number()));
            match operator {
                Operator::Or | Operator::And => Found::Bool(right.is_true()),
                Operator::Add => number(|a, b| a + b),
                Operator::Subtract => number(|a, b| a - b),
                Operator::Multiply => number(|a, b| a * b),
                Operator::Divide => number(|a, b| a / b),
                Operator::Remainder => number(|a, b| a % b),
                Operator::Union => match (left, right) {
                    (Found::Items(mut ours), Found::Items(mut others)) => {
                        ours.append(&mut others);
                        Found::Items(ordered(ours))
                    }
                    _ => return Err(Mismatch),
                },
                _ => Found::Bool(compare(*operator, &left, &right)),
            }
        }
    })
}
