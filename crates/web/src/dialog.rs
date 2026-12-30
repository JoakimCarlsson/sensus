//! Questions a page asks the user, random numbers and lists of texts.

use crate::bind::{Class, call};
use crate::confines::Confines;
use crate::database::key::{Units, show_units, units};
use crate::exotic::Rules;
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use gc::{Marker, Trace};
use js::buffer::BufferData;
use js::object::Obj;
use js::value::{Kind, Result, Value};

/// A question of a page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Question {
    /// It only tells something.
    Alert,
    /// It wants a yes or no.
    Confirm,
    /// It wants a text.
    Prompt,
    /// It asks whether it can be left.
    Leave,
}

/// Asks the user something. Returns the answer, or nothing for no.
fn ask(web: &Web, window: Obj, kind: Question, text: &str, given: &str) -> Option<String> {
    let document = web.scope_of(window)?.document();
    if !web.is_free(document, Confines::MODALS, "a dialog") {
        return None;
    }
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    web.in_realm(web.realm_of_window(window), || {
        web.client.ask(kind, &text, given)
    })
}

/// The data of a list of texts.
struct TextsData(Vec<Units>);

unsafe impl Trace for TextsData {
    fn trace(&self, _: &mut Marker) {}
}

/// Returns the texts of a list.
fn texts(object: &Obj) -> &[Units] {
    &data::<TextsData>(object)
        .expect("the interface was checked")
        .0
}

/// The properties of a list of texts.
static TEXTS: Rules = Rules {
    item: Some(|web, object, index| {
        let text = texts(&object).get(index as usize)?;
        Some(show_units(web, text))
    }),
    count: Some(|_, object| texts(&object).len() as u32),
    ..Rules::NONE
};

/// Makes a list of texts.
pub fn new_texts(web: &Web, list: Vec<String>) -> Obj {
    let list = list.iter().map(|text| text.encode_utf16().collect());
    new_names(web, list.collect())
}

/// Makes a list of texts that need not be valid Unicode.
pub fn new_names(web: &Web, list: Vec<Units>) -> Obj {
    web.new_exotic(Interface::named("DOMStringList"), &TEXTS, TextsData(list))
}

/// Fills an array with random bytes.
fn fill(web: &Web, _: Obj, args: &[Value]) -> Result {
    let object = args[0].as_object().expect("the argument was converted");
    let is_whole = object.kind() == Kind::TypedArray
        && object
            .data::<js::buffer::ViewData>()
            .is_some_and(|view| !view.element.name().starts_with("Float"));
    if !is_whole {
        let message = "The array must hold integers.";
        return Err(web.fail_dom("TypeMismatchError", message));
    }
    let Some((buffer, start, count)) = web.bytes_of(args[0]) else {
        return Ok(args[0]);
    };
    if count > 65_536 {
        let message = format!("The array has {count} bytes, more than the 65536 allowed.");
        return Err(web.throw(crate::error::new_quota_error(web, &message).into()));
    }
    let mut bytes = vec![0; count];
    crate::random::fill(&mut bytes);
    if let Some(memory) = buffer
        .data::<BufferData>()
        .filter(|memory| memory.len() >= start + count)
    {
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), memory.start().add(start), count);
        }
    }
    Ok(args[0])
}

/// `crypto.subtle.digest`
fn digest(web: &Web, _: Obj, args: &[Value]) -> Result {
    let name = match args[0].as_object() {
        Some(object) => web.get(object, web.key("name"))?,
        None => args[0],
    };
    let name = web.to_str(name)?.to_string();
    let algorithm = match name.to_ascii_uppercase().as_str() {
        "SHA-1" => &ring::digest::SHA1_FOR_LEGACY_USE_ONLY,
        "SHA-256" => &ring::digest::SHA256,
        "SHA-384" => &ring::digest::SHA384,
        "SHA-512" => &ring::digest::SHA512,
        _ => return Err(web.fail_dom("NotSupportedError", "Algorithm: Unrecognized name")),
    };
    let bytes = web.copy_bytes(args[1]).unwrap_or_default();
    web.new_bytes(ring::digest::digest(algorithm, &bytes).as_ref())
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "Window",
        &[
            call("alert", |web, this, args| {
                let text = args
                    .first()
                    .map_or_else(String::new, |text| web.string(*text));
                ask(web, this, Question::Alert, &text, "");
                Ok(Value::UNDEFINED)
            }),
            call("confirm", |web, this, args| {
                let answer = ask(web, this, Question::Confirm, &web.string(args[0]), "");
                Ok(answer.is_some().into())
            }),
            call("prompt", |web, this, args| {
                let given = web.string(args[1]);
                let answer = ask(web, this, Question::Prompt, &web.string(args[0]), &given);
                Ok(web.optional(answer.as_deref()))
            }),
            call("print", |web, this, _| {
                web.tell(|watcher| watcher.printed(web, this));
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
    (
        "Window WorkerGlobalScope",
        &[call("crypto", |web, this, _| {
            web.kept(this, "crypto", || {
                let scope = web.scope_of(this).expect("the interface was checked");
                web.in_realm(scope.realm(), || {
                    Ok(web.new_platform(Interface::named("Crypto"), ()))
                })
            })
        })],
    ),
    ("SubtleCrypto", &[call("digest", digest)]),
    (
        "Crypto",
        &[
            call("getRandomValues", fill),
            call("randomUUID", |web, _, _| {
                Ok(web.text(&crate::random::uuid()))
            }),
            call("subtle", |web, this, _| {
                web.kept(this, "subtle", || {
                    Ok(web.new_platform(Interface::named("SubtleCrypto"), ()))
                })
            }),
        ],
    ),
    (
        "DOMStringList",
        &[
            call(
                "length",
                |_, this, _| Ok((texts(&this).len() as u32).into()),
            ),
            call("item", |web, this, args| {
                let index = args[0].as_number().unwrap_or(0.0) as usize;
                let text = texts(&this).get(index);
                Ok(text.map_or(Value::NULL, |text| show_units(web, text)))
            }),
            call("contains", |_, this, args| {
                Ok(texts(&this).contains(&units(args[0])).into())
            }),
        ],
    ),
];
