//! `DOMTokenList`.

use crate::bind::{Class, both, call};
use crate::exotic::Rules;
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use dom::{Atom, NodeRef};
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::ErrorKind;

/// The characters between words.
const SPACES: [char; 5] = ['\t', '\n', '\x0c', '\r', ' '];

/// The data of a list.
struct TokensData {
    /// The element.
    node: NodeRef,
    /// The attribute.
    local: Atom,
}

unsafe impl Trace for TokensData {
    fn trace(&self, marker: &mut Marker) {
        self.node.trace(marker);
    }
}

/// The properties of a list.
static RULES: Rules = Rules {
    item: Some(|web, object, index| {
        let words = words(object);
        words.get(index as usize).map(|word| web.text(word))
    }),
    count: Some(|_, object| words(object).len() as u32),
    ..Rules::NONE
};

/// Returns the list for an attribute of an element.
///
/// # Errors
///
/// Fails when the list cannot be made.
pub fn list_for(web: &Web, this: Obj, name: &'static str, local: Atom) -> Result {
    web.kept(this, name, || {
        let made = TokensData {
            node: web.node(this),
            local,
        };
        Ok(web.new_exotic(Interface::named("DOMTokenList"), &RULES, made))
    })
}

/// Returns the data of a list.
fn tokens(object: &Obj) -> &TokensData {
    data::<TokensData>(object).expect("the object is a token list")
}

/// Returns the text of the attribute.
fn source(object: Obj) -> Option<String> {
    let tokens = tokens(&object);
    let element = tokens.node.as_element()?;
    Some(element.attribute(tokens.local)?.to_string())
}

/// Splits a text into its words without repetitions.
pub fn split(text: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    for word in text.split(SPACES).filter(|word| !word.is_empty()) {
        if !words.iter().any(|known| known == word) {
            words.push(word.to_owned());
        }
    }
    words
}

/// Returns the words of a list.
fn words(object: Obj) -> Vec<String> {
    split(&source(object).unwrap_or_default())
}

/// Stores the words of a list.
fn store(web: &Web, object: Obj, words: &[String]) {
    let tokens = tokens(&object);
    if words.is_empty() && source(object).is_none() {
        return;
    }
    web.set_attribute(tokens.node, tokens.local, &words.join(" "));
}

/// Checks words a program gave.
fn check(web: &Web, args: &[Value]) -> Result<Vec<String>> {
    let words: Vec<String> = args.iter().map(|word| web.string(*word)).collect();
    if words.iter().any(String::is_empty) {
        let message = "The token provided must not be empty";
        return Err(web.fail_dom("SyntaxError", message));
    }
    if words.iter().any(|word| word.contains(SPACES)) {
        let message =
            "The token provided contains HTML space characters, which are not valid in tokens";
        return Err(web.fail_dom("InvalidCharacterError", message));
    }
    Ok(words)
}

/// Returns the words a list may hold, if they are known.
fn supported(object: Obj) -> Option<&'static [&'static str]> {
    let tokens = tokens(&object);
    let local = tokens.node.as_element()?.local;
    match (local.as_str(), tokens.local.as_str()) {
        ("link", "rel") => Some(&[
            "alternate",
            "dns-prefetch",
            "expect",
            "icon",
            "manifest",
            "modulepreload",
            "next",
            "pingback",
            "preconnect",
            "prefetch",
            "preload",
            "search",
            "stylesheet",
        ]),
        ("a" | "area" | "form", "rel") => Some(&["noreferrer", "noopener", "opener"]),
        ("iframe", "sandbox") => Some(&[
            "allow-downloads",
            "allow-forms",
            "allow-modals",
            "allow-orientation-lock",
            "allow-pointer-lock",
            "allow-popups",
            "allow-popups-to-escape-sandbox",
            "allow-presentation",
            "allow-same-origin",
            "allow-scripts",
            "allow-top-navigation",
            "allow-top-navigation-by-user-activation",
            "allow-top-navigation-to-custom-protocols",
        ]),
        ("video" | "audio", "controlslist") => Some(&[
            "nodownload",
            "nofullscreen",
            "noplaybackrate",
            "noremoteplayback",
        ]),
        ("link", "blocking") | ("script", "blocking") | ("style", "blocking") => Some(&["render"]),
        _ => None,
    }
}

/// Adds or removes a word.
fn toggle(web: &Web, this: Obj, args: &[Value]) -> Result {
    let word = check(web, &args[..1])?.remove(0);
    let mut words = words(this);
    let at = words.iter().position(|known| *known == word);
    let force = args[1].as_bool();
    match (at, force) {
        (Some(_), Some(true)) => return Ok(Value::TRUE),
        (None, Some(false)) => return Ok(Value::FALSE),
        (Some(at), _) => {
            words.remove(at);
        }
        (None, _) => words.push(word),
    }
    store(web, this, &words);
    Ok(at.is_none().into())
}

/// Replaces a word.
fn replace(web: &Web, this: Obj, args: &[Value]) -> Result {
    let given = check(web, args)?;
    let mut words = words(this);
    let Some(at) = words.iter().position(|known| *known == given[0]) else {
        return Ok(Value::FALSE);
    };
    words[at] = given[1].clone();
    store(web, this, &split(&words.join(" ")));
    Ok(Value::TRUE)
}

/// The members.
pub const CLASSES: &[Class] = &[(
    "DOMTokenList",
    &[
        call("length", |_, this, _| Ok((words(this).len() as u32).into())),
        call("item", |web, this, args| {
            let index = args[0].as_number().unwrap_or(0.0) as usize;
            Ok(web.optional(words(this).get(index).map(String::as_str)))
        }),
        call("contains", |web, this, args| {
            let wanted = web.string(args[0]);
            Ok(words(this).contains(&wanted).into())
        }),
        call("add", |web, this, args| {
            let given = check(web, args)?;
            let mut words = words(this);
            for word in given {
                if !words.contains(&word) {
                    words.push(word);
                }
            }
            store(web, this, &words);
            Ok(Value::UNDEFINED)
        }),
        call("remove", |web, this, args| {
            let given = check(web, args)?;
            let mut words = words(this);
            words.retain(|word| !given.contains(word));
            store(web, this, &words);
            Ok(Value::UNDEFINED)
        }),
        call("toggle", toggle),
        call("replace", replace),
        call("supports", |web, this, args| {
            let Some(known) = supported(this) else {
                let message = "DOMTokenList has no supported tokens";
                return Err(web.fail(ErrorKind::Type, message));
            };
            let wanted = web.string(args[0]).to_ascii_lowercase();
            Ok(known.contains(&wanted.as_str()).into())
        }),
        both(
            "value",
            |web, this, _| Ok(web.text(&source(this).unwrap_or_default())),
            |web, this, args| {
                let tokens = tokens(&this);
                web.set_attribute(tokens.node, tokens.local, &web.string(args[0]));
                Ok(Value::UNDEFINED)
            },
        ),
    ],
)];
