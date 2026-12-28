//! The part of the `CSS` domain that tells of the styles of an element.

use crate::agent::{Agent, Session};
use crate::coverage::Match;
use crate::message::{Answer, fail, unknown};
use css::block::{Block, Target};
use css::parse::Context;
use css::{Property, Value};
use dom::{NodeRef, name};
use json::{Json, object};

/// Describes declarations as the source has them.
fn describe(text: &str) -> Json {
    let block = Block::parse(text, Context::default());
    let properties = block.list.iter().map(|each| {
        object! {
            "name": each.target.name(),
            "value": Value::to_string(&each.value),
            "important": each.is_important,
        }
    });
    object! {
        "cssProperties": Json::Array(properties.collect()),
        "shorthandEntries": Json::Array(Vec::new()),
        "cssText": text,
    }
}

/// Describes a rule that matches an element.
fn describe_match(found: &Match) -> Json {
    let selectors = found.selectors.iter();
    let selectors = selectors.map(|text| object! { "text": text.as_str() });
    let mut style = describe(&found.body);
    style.set("styleSheetId", found.sheet.to_string());
    let matching = found.matching.iter().map(|at| Json::from(*at));
    object! {
        "rule": object! {
            "styleSheetId": found.sheet.to_string(),
            "selectorList": object! {
                "selectors": Json::Array(selectors.collect()),
                "text": found.prelude.as_str(),
            },
            "origin": "regular",
            "style": style,
        },
        "matchingSelectors": Json::Array(matching.collect()),
    }
}

/// Describes what sets the styles of an element itself.
fn describe_element(agent: &Agent, session: &Session, node: NodeRef) -> Json {
    let rules = agent.matches_of(session.place, node);
    let mut own = object! {
        "matchedCSSRules": Json::Array(rules.iter().map(describe_match).collect()),
    };
    let inline = node
        .as_element()
        .and_then(|element| element.attribute(name::style));
    if let Some(inline) = inline {
        own.set("inlineStyle", describe(&inline.to_string()));
    }
    own
}

/// Runs a command that asks for the styles of an element.
pub fn run(agent: &Agent, session: &Session, command: &str, params: &Json) -> Answer {
    let node = match command {
        "getComputedStyleForNode" | "getMatchedStylesForNode" | "getInlineStylesForNode" => {
            agent.node_in(params)?
        }
        _ => return unknown(&format!("CSS.{command}")),
    };
    if node.as_element().is_none() {
        return fail("Node is not an element");
    }
    if command == "getComputedStyleForNode" {
        let web = agent.web();
        let shown = Property::longs().map(|property| {
            object! {
                "name": property.name(),
                "value": web.shown_value(node, None, Target::Known(property)),
            }
        });
        return Ok(object! {
            "computedStyle": Json::Array(shown.collect()),
            "extraFields": object! { "isAppearanceBase": false },
        });
    }
    let mut answer = describe_element(agent, session, node);
    if command == "getMatchedStylesForNode" {
        let mut above = Vec::new();
        let mut next = node.parent();
        while let Some(parent) = next.filter(|parent| parent.as_element().is_some()) {
            above.push(describe_element(agent, session, parent));
            next = parent.parent();
        }
        answer.set("inherited", Json::Array(above));
        answer.set("pseudoElements", Json::Array(Vec::new()));
        answer.set("cssKeyframesRules", Json::Array(Vec::new()));
    }
    Ok(answer)
}
