//! Reading a live document: the `Sensus` domain, which is not part of the
//! protocol of Chrome.

use crate::agent::{Agent, Session};
use crate::message::{Answer, fail, text, unknown};
use extract::Options;
use job::Live;
use json::{Json, object};

/// Runs a command. `read` takes a `kind` (`markdown`, `html`, `links`,
/// `metadata` or `extract`), a `frameId`, a CSS `selector` to limit what is read
/// and, to extract, a `spec`. It returns the result as `value`.
pub fn run(agent: &Agent, session: &Session, name: &str, params: &Json) -> Answer {
    if name != "read" {
        return unknown(&format!("Sensus.{name}"));
    }
    let kind = text(params, "kind")?;
    let place = agent.place_in(session, params)?;
    let web = agent.web();
    let window = agent.window_at(place);
    let Some(scope) = window.and_then(|window| web.scope_of(window)) else {
        return fail("Document is not available");
    };
    let document = scope.document();
    let root = match params.get("selector").as_str() {
        None => document,
        Some(selector) => {
            let realm = window.map(|window| web.realm_of_window(window));
            let realm = realm.expect("the window has a scope");
            let Ok(list) = web.in_realm(realm, || web.selectors(selector)) else {
                return fail(format!("Invalid selector {selector}"));
            };
            match css::query(document, &list) {
                Some(found) => found,
                None => return fail(format!("No match for selector {selector}")),
            }
        }
    };
    let look = Live(web);
    let options = Options {
        url: web::document::info(document).map(|own| own.url.borrow().clone()),
        ..Options::default()
    };
    let value = match kind {
        "markdown" => extract::markdown(root, &look, &options).into(),
        "html" if root == document => html::inner_html(root, true).into(),
        "html" => html::outer_html(root, true).into(),
        "links" => extract::links(root, &look, &options),
        "metadata" => extract::metadata(document, &options),
        "extract" => extract::select(root, params.get("spec"), &look, &options),
        _ => return fail(format!("Cannot read {kind}")),
    };
    Ok(object! { "value": value })
}
