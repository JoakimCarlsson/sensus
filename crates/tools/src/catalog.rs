//! What tools there are and what arguments they take.

use json::{Json, object};

/// A tool.
#[derive(Debug)]
pub struct Tool {
    /// Its name.
    pub name: &'static str,
    /// What it does, for people and models.
    pub description: &'static str,
    /// The names of its arguments, separated by spaces; `!` marks those that
    /// are needed.
    fields: &'static str,
    /// Whether it changes nothing.
    pub is_read: bool,
    /// Whether it can change or destroy something.
    pub is_destructive: bool,
    /// Whether it reaches the network.
    pub is_open: bool,
}

/// The arguments that pick an element.
macro_rules! pick {
    () => {
        "ref selector role name text frame"
    };
}

/// Makes a tool from its name, arguments, three marks and description.
macro_rules! tool {
    ($name:literal, $fields:expr, $read:literal, $destructive:literal, $open:literal, $description:literal) => {
        Tool {
            name: $name,
            description: $description,
            fields: $fields,
            is_read: $read,
            is_destructive: $destructive,
            is_open: $open,
        }
    };
}

/// All tools.
pub const TOOLS: [Tool; 24] = [
    tool!(
        "goto",
        "url!",
        false,
        true,
        true,
        "Open an absolute HTTP(S) URL in the current tab and wait for it to load."
    ),
    tool!(
        "search",
        "query!",
        false,
        true,
        true,
        "Show web search results. The query goes to the configured search provider."
    ),
    tool!(
        "markdown",
        "selector offset limit frame",
        true,
        false,
        false,
        "Read the rendered page or a CSS subtree as Markdown."
    ),
    tool!(
        "html",
        "selector offset limit frame",
        true,
        false,
        false,
        "Read the live HTML, optionally of one CSS selector."
    ),
    tool!(
        "screenshot",
        "",
        true,
        false,
        false,
        "Take a PNG picture of the viewport."
    ),
    tool!(
        "links",
        "selector offset limit frame",
        true,
        false,
        false,
        "List the links of the page with where they lead."
    ),
    tool!(
        "tree",
        "offset limit frame",
        true,
        false,
        false,
        "Show the rendered page with its frames and shadow roots. Refs such as e3 last until the page changes."
    ),
    tool!(
        "elements",
        "offset limit frame",
        true,
        false,
        false,
        "List the controls with their names and refs."
    ),
    tool!(
        "forms",
        "offset limit frame",
        true,
        false,
        false,
        "Show forms and their controls, without the values of fields."
    ),
    tool!(
        "structured_data",
        "offset limit frame",
        true,
        false,
        false,
        "Read metadata and embedded structured data."
    ),
    tool!(
        "find",
        concat!(pick!(), " offset limit"),
        true,
        false,
        false,
        "Find elements by CSS, by role and accessible name, or by visible text."
    ),
    tool!(
        "click",
        pick!(),
        false,
        true,
        true,
        "Click one element. It may submit a form, download or change data."
    ),
    tool!(
        "hover",
        pick!(),
        false,
        false,
        true,
        "Move the pointer over one element."
    ),
    tool!(
        "fill",
        concat!(pick!(), " value secret"),
        false,
        true,
        true,
        "Replace what a field holds with value, or pass secret as the NAME of a granted environment variable, never a password."
    ),
    tool!(
        "select",
        concat!(pick!(), " value!"),
        false,
        true,
        true,
        "Choose an option of a list by its value."
    ),
    tool!(
        "check",
        concat!(pick!(), " checked"),
        false,
        true,
        true,
        "Set a checkbox or radio button. It is checked unless checked is false."
    ),
    tool!(
        "press",
        concat!(pick!(), " key!"),
        false,
        true,
        true,
        "Press a key such as Enter or Tab, optionally after focusing an element."
    ),
    tool!(
        "scroll",
        "x y",
        false,
        false,
        true,
        "Scroll by x and y CSS pixels, by default down most of a window."
    ),
    tool!(
        "wait",
        concat!(pick!(), " ms"),
        true,
        false,
        false,
        "Wait for a selector, role, text or ref, or for ms. timeoutMs bounds the wait."
    ),
    tool!(
        "extract",
        "schema! selector offset limit frame",
        true,
        false,
        false,
        "Read fields as JSON by a schema such as {\"title\":\"h1\",\"links\":{\"selector\":\"a\",\"attr\":\"href\",\"all\":true}}."
    ),
    tool!(
        "evaluate",
        "expression! offset limit frame",
        false,
        true,
        true,
        "Run JavaScript in the page and return its result as JSON. There are no host APIs. It can change data."
    ),
    tool!(
        "cookies",
        "action offset limit",
        false,
        true,
        false,
        "List cookie names and scopes without values, or clear the cookies."
    ),
    tool!(
        "tabs",
        "action tab offset limit",
        false,
        true,
        false,
        "List, open, switch or close tabs. Take tab ids from the list."
    ),
    tool!(
        "upload",
        concat!(pick!(), " filename! data!"),
        false,
        true,
        true,
        "Put a file of base64 bytes into a file input. No host path is read."
    ),
];

/// Returns the type of an argument.
fn kind_of(name: &str) -> &'static str {
    match name {
        "limit" | "offset" | "timeoutMs" | "ms" | "frame" | "x" | "y" => "integer",
        "checked" => "boolean",
        "schema" => "object",
        _ => "string",
    }
}

/// Returns the smallest and largest value of a number.
fn range_of(name: &str) -> (i64, i64) {
    match name {
        "limit" => (1, 64_000),
        "timeoutMs" => (1, 60_000),
        "ms" => (0, 60_000),
        "x" | "y" => (-1_000_000, 1_000_000),
        _ => (0, i64::from(u32::MAX)),
    }
}

impl Tool {
    /// Returns the tool with a name.
    pub fn named(name: &str) -> Option<&'static Tool> {
        TOOLS.iter().find(|tool| tool.name == name)
    }

    /// Returns the names of the arguments and whether each is needed.
    pub fn fields(&self) -> impl Iterator<Item = (&'static str, bool)> {
        let own = self.fields.split_ascii_whitespace();
        let all = ["browser", "timeoutMs"].into_iter().chain(own);
        all.map(|field| (field.trim_end_matches('!'), field.ends_with('!')))
    }

    /// Returns the JSON schema of the arguments. Without `is_shared` it has no
    /// handle of a browser.
    pub fn schema(&self, is_shared: bool) -> Json {
        let mut properties = Json::Object(Vec::new());
        let mut required = Vec::new();
        for (name, is_needed) in self
            .fields()
            .filter(|(name, _)| is_shared || *name != "browser")
        {
            let kind = kind_of(name);
            let mut property = object! { "type": kind };
            if kind == "integer" {
                let (least, most) = range_of(name);
                property.set("minimum", least as f64);
                property.set("maximum", most as f64);
            }
            let told = match name {
                "browser" => {
                    "Streamable HTTP only: the handle a previous call returned, to go on in the same browser."
                }
                "frame" => "Frame number from tree; the main frame is 0.",
                "limit" => "UTF-8 bytes to return, 8000 by default.",
                "offset" => "Continue at the nextOffset of the previous result.",
                "name" => "Exact accessible name, optionally with role.",
                "text" => "Visible text of the element, not a value to enter.",
                "ref" => "Ref from tree, elements or find, such as e3.",
                _ => "",
            };
            if !told.is_empty() {
                property.set("description", told);
            }
            if name == "action" {
                let actions: &[&str] = match self.name {
                    "tabs" => &["list", "open", "switch", "close"],
                    _ => &["list", "clear"],
                };
                let actions = actions.iter().map(|action| Json::from(*action));
                property.set("enum", Json::Array(actions.collect()));
            }
            properties.set(name, property);
            if is_needed {
                required.push(Json::from(name));
            }
        }
        object! {
            "type": "object",
            "properties": properties,
            "required": Json::Array(required),
            "additionalProperties": false,
        }
    }

    /// Describes the tool as the Model Context Protocol does.
    pub fn describe(&self) -> Json {
        object! {
            "name": self.name,
            "description": self.description,
            "inputSchema": self.schema(true),
            "annotations": object! {
                "readOnlyHint": self.is_read,
                "destructiveHint": self.is_destructive,
                "idempotentHint": self.is_read,
                "openWorldHint": self.is_open,
            },
        }
    }
}

/// Checks the arguments of a call.
///
/// # Errors
///
/// Fails with what is wrong with them.
pub fn validate(tool: &Tool, arguments: &Json) -> Result<(), String> {
    let Json::Object(members) = arguments else {
        return Err("Expected an arguments object.".to_owned());
    };
    for (name, is_needed) in tool.fields() {
        if is_needed && arguments.get(name).is_null() {
            return Err(format!("Missing required argument: {name}."));
        }
    }
    for (name, value) in members {
        if !tool.fields().any(|(known, _)| known == name) {
            return Err(format!("Unknown argument {name}. See tools/list."));
        }
        let kind = kind_of(name);
        let is_right = match kind {
            "integer" => {
                let (least, most) = range_of(name);
                let number = value.as_f64().filter(|number| number.fract() == 0.0);
                let Some(number) = number else {
                    return Err(format!("Expected integer: {name}."));
                };
                if number < least as f64 || number > most as f64 {
                    return Err(format!("Out of range: {name}. See tools/list."));
                }
                true
            }
            "boolean" => value.as_bool().is_some(),
            "object" => matches!(value, Json::Object(_)),
            _ => value.as_str().is_some(),
        };
        if !is_right {
            return Err(format!("Expected {kind}: {name}."));
        }
    }
    let has = |name: &str| !arguments.get(name).is_null();
    if has("ref")
        && ["selector", "text", "role", "name", "frame"]
            .iter()
            .any(|name| has(name))
    {
        return Err("Use a ref alone, or a locator without a ref.".to_owned());
    }
    if let Some(action) = arguments.get("action").as_str() {
        let is_known = action == "list"
            || tool.name == "tabs" && ["open", "switch", "close"].contains(&action)
            || tool.name == "cookies" && action == "clear";
        if !is_known {
            return Err("Unknown action. Start with list.".to_owned());
        }
    }
    Ok(())
}
