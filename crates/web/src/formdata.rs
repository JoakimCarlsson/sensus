//! `FormData` and what is sent for a form.

use crate::bind::{Class, NEW, call};
use crate::event::{self, flag};
use crate::files::{Blob, blob_of, files_of};
use crate::form::{attribute, control_type, controls, is_checked, is_selected, value_of};
use crate::idl::Interface;
use crate::info::info;
use crate::iterate::PAIR;
use crate::object::data;
use crate::web::Web;
use dom::{NodeRef, Tree, name};
use encoding::Encoding;
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use std::cell::RefCell;

/// The value of an entry.
#[derive(Clone)]
pub enum Entry {
    /// A text.
    Text(String),
    /// A `File`.
    File(Obj),
}

unsafe impl Trace for Entry {
    fn trace(&self, marker: &mut Marker) {
        if let Entry::File(file) = self {
            file.trace(marker);
        }
    }
}

/// The data of a `FormData`.
#[derive(Default)]
struct FormDataData(RefCell<Vec<(String, Entry)>>);

unsafe impl Trace for FormDataData {
    fn trace(&self, marker: &mut Marker) {
        for (_, entry) in &*self.0.borrow() {
            entry.trace(marker);
        }
    }
}

/// Returns the entries of an object if it is a `FormData`.
pub fn entries_of(object: &Obj) -> Option<&RefCell<Vec<(String, Entry)>>> {
    data::<FormDataData>(object).map(|data| &data.0)
}

/// Returns the entries of a `FormData`.
fn list(object: &Obj) -> &RefCell<Vec<(String, Entry)>> {
    entries_of(object).expect("the interface was checked")
}

/// Returns an entry as programs see it.
fn show(web: &Web, entry: &Entry) -> Value {
    match entry {
        Entry::Text(text) => web.text(text),
        Entry::File(file) => (*file).into(),
    }
}

/// Reads the name and value given to `append` and `set`.
fn read(web: &Web, args: &[Value]) -> (String, Entry) {
    let name = web.string(args[0]);
    let object = args[1].as_object();
    let Some(object) = object.filter(|object| blob_of(object).is_some()) else {
        return (name, Entry::Text(web.string(args[1])));
    };
    let blob = blob_of(&object).expect("it was checked");
    let given = args.get(2).and_then(|given| given.as_string());
    let is_file = crate::object::is_a(object, Interface::named("File"));
    let file = match given {
        None if is_file => object,
        Some(given) if is_file => {
            web.new_file_of(blob.blob.clone(), &given.to_string(), blob.modified)
        }
        Some(given) => web.new_file(blob.blob.clone(), &given.to_string()),
        None => web.new_file(blob.blob.clone(), "blob"),
    };
    (name, Entry::File(file))
}

impl Web {
    /// Makes a `FormData`.
    pub fn new_form_data(&self, entries: Vec<(String, Entry)>) -> Obj {
        let made = FormDataData(RefCell::new(entries));
        self.new_platform(Interface::named("FormData"), made)
    }

    /// Returns what is sent for a form as a `FormData`, or nothing while
    /// that is being found out already.
    pub fn collect_form(
        &self,
        form: NodeRef,
        button: Option<NodeRef>,
        encoding: Encoding,
    ) -> Option<Obj> {
        let own = self.info(form);
        if own.is_collecting.replace(true) {
            return None;
        }
        let made = self.new_form_data(Vec::new());
        for node in controls(form) {
            self.collect_control(node, button, made, encoding);
        }
        let interface = Interface::named("FormDataEvent");
        let fields = [("formData", made.into())];
        let told = event::new_event(self, interface, "formdata", flag::BUBBLES, &fields);
        event::dispatch_to(self, event::Target::Node(form), told, None);
        own.is_collecting.set(false);
        let entries = list(&made).borrow().clone();
        Some(self.new_form_data(entries))
    }

    /// Adds what is sent for a control.
    fn collect_control(
        &self,
        node: NodeRef,
        button: Option<NodeRef>,
        made: Obj,
        encoding: Encoding,
    ) {
        let push = |name: &str, entry: Entry| {
            list(&made).borrow_mut().push((name.to_owned(), entry));
        };
        let is_input = node.is_html(name::input);
        let kind = control_type(node);
        let is_button = (is_input || node.is_html(name::button))
            && ["submit", "image", "reset", "button"].contains(&kind.as_str());
        let is_box = is_input && ["checkbox", "radio"].contains(&kind.as_str());
        let is_left_out = crate::form::is_disabled(node)
            || node.ancestors().any(|node| node.is_html(name::datalist))
            || is_button && Some(node) != button
            || is_box && !is_checked(node)
            || node.is_html(name::fieldset)
            || node.is_html(name::output)
            || node.is_html(name::object);
        if is_left_out {
            return;
        }
        let given = attribute(node, name::name).filter(|name| !name.is_empty());
        if is_input && kind == "image" {
            let start = given.map(|name| format!("{name}.")).unwrap_or_default();
            for axis in ["x", "y"] {
                push(&format!("{start}{axis}"), Entry::Text("0".to_owned()));
            }
            return;
        }
        if let Some(value) = info(node).and_then(|info| info.submission.get()) {
            let object = value.as_object();
            match object.as_ref().and_then(entries_of) {
                Some(entries) => {
                    let entries = entries.borrow().clone();
                    list(&made).borrow_mut().extend(entries);
                }
                None => {
                    if let Some(name) = given {
                        let entry = read(self, &[self.text(&name), value]).1;
                        push(&name, entry);
                    }
                }
            }
            return;
        }
        let Some(name) = given else { return };
        let is_control = is_input
            || node.is_html(name::button)
            || node.is_html(name::select)
            || node.is_html(name::textarea);
        if !is_control {
            return;
        }
        if node.is_html(name::select) {
            for option in node.descendants() {
                if option.is_html(name::option) && is_selected(option) && !css::is_disabled(option)
                {
                    push(&name, Entry::Text(value_of(option)));
                }
            }
            return;
        }
        if is_input && kind == "file" {
            let files = info(node).and_then(|info| info.files.get());
            let files = files.as_ref().map_or(&[][..], files_of);
            for file in files {
                push(&name, Entry::File(*file));
            }
            if files.is_empty() {
                let empty = Blob::new(Vec::new(), "application/octet-stream");
                push(&name, Entry::File(self.new_file(empty, "")));
            }
            return;
        }
        if is_input && kind == "hidden" && name.eq_ignore_ascii_case("_charset_") {
            push(&name, Entry::Text(encoding.name().to_owned()));
            return;
        }
        push(&name, Entry::Text(value_of(node)));
        if let Some(wanted) = attribute(node, name::dirname).filter(|wanted| !wanted.is_empty())
            && (node.is_html(name::textarea)
                || [
                    "hidden", "text", "search", "tel", "url", "email", "password",
                ]
                .contains(&kind.as_str())
                || is_button)
        {
            push(
                &wanted,
                Entry::Text(
                    if css::is_right_to_left(node, &crate::control::directed_value) {
                        "rtl"
                    } else {
                        "ltr"
                    }
                    .to_owned(),
                ),
            );
        }
    }
}

/// Returns a text whose lines all end with a return and a new line.
fn full_lines(text: &str) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    text.replace('\n', "\r\n")
}

/// Returns the entries as names and texts, for ways to send that know no files.
pub fn flatten(entries: &[(String, Entry)]) -> Vec<(String, String)> {
    let plain = |entry: &Entry| match entry {
        Entry::Text(text) => full_lines(text),
        Entry::File(file) => blob_of(file).map_or(String::new(), |file| full_lines(&file.name)),
    };
    let pairs = entries.iter();
    pairs
        .map(|(name, entry)| (full_lines(name), plain(entry)))
        .collect()
}

/// Returns a line that separates parts.
pub fn new_boundary() -> String {
    let mut bytes = [0; 12];
    crate::random::fill(&mut bytes);
    let digits: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("----SensusFormBoundary{digits}")
}

/// Returns a text in an encoding. Characters that lacks become numeric
/// references.
pub fn write_text(text: &str, encoding: Encoding) -> Vec<u8> {
    encoding::encode(text, encoding, &mut |c, out: &mut Vec<u8>| {
        out.extend_from_slice(format!("&#{};", u32::from(c)).as_bytes());
    })
}

/// Writes entries as `multipart/form-data` in an encoding.
pub fn write_multipart(entries: &[(String, Entry)], boundary: &str, encoding: Encoding) -> Vec<u8> {
    let escape = |name: &str| {
        let name = name.replace('\n', "%0A").replace('\r', "%0D");
        name.replace('"', "%22")
    };
    let mut out = Vec::new();
    for (name, entry) in entries {
        let name = escape(&full_lines(name));
        let head = format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"");
        out.extend_from_slice(&write_text(&head, encoding));
        match entry {
            Entry::Text(text) => {
                out.extend_from_slice(b"\r\n\r\n");
                out.extend_from_slice(&write_text(&full_lines(text), encoding));
            }
            Entry::File(file) => {
                let file = blob_of(file).expect("entries hold files");
                let kind = if file.blob.kind.is_empty() {
                    "application/octet-stream"
                } else {
                    &file.blob.kind
                };
                let name = escape(&file.name);
                let rest = format!("; filename=\"{name}\"\r\nContent-Type: {kind}\r\n\r\n");
                out.extend_from_slice(&write_text(&rest, encoding));
                out.extend_from_slice(file.blob.bytes());
            }
        }
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    out
}

/// Finds some bytes in others.
fn find(bytes: &[u8], wanted: &[u8]) -> Option<usize> {
    bytes
        .windows(wanted.len())
        .position(|window| window == wanted)
}

/// Returns a parameter of a `Content-Disposition` header.
fn disposition(value: &str, wanted: &str) -> Option<String> {
    let key = format!("{wanted}=\"");
    let at = value
        .match_indices(&key)
        .find(|(at, _)| value[..*at].ends_with([';', ' ', '\t']))?
        .0;
    let start = at + key.len();
    let text = &value[start..];
    let text = &text[..text.find('"')?];
    let text = text.replace("%0A", "\n").replace("%0D", "\r");
    Some(text.replace("%22", "\""))
}

impl Web {
    /// Reads `multipart/form-data`. Returns nothing if it is broken.
    pub fn read_multipart(&self, bytes: &[u8], boundary: &str) -> Option<Vec<(String, Entry)>> {
        let mark = format!("--{boundary}");
        let mark = mark.as_bytes();
        let mut entries = Vec::new();
        let mut rest = &bytes[find(bytes, mark)?..];
        loop {
            rest = rest.strip_prefix(mark)?;
            if let Some(after) = rest.strip_prefix(b"--") {
                let is_closed = after
                    .first()
                    .is_none_or(|byte| matches!(byte, b'\r' | b' ' | b'\t'));
                return is_closed.then_some(entries);
            }
            let padding = rest.iter().take_while(|byte| matches!(byte, b' ' | b'\t'));
            rest = rest[padding.count()..].strip_prefix(b"\r\n")?;
            let (mut name, mut file, mut kind) = (None, None, None);
            loop {
                let end = find(rest, b"\r\n")?;
                let line = String::from_utf8_lossy(&rest[..end]).into_owned();
                rest = &rest[end + 2..];
                if line.is_empty() {
                    break;
                }
                let (header, value) = line.split_once(':')?;
                let value = value.trim_matches([' ', '\t']);
                if header.eq_ignore_ascii_case("content-disposition") {
                    if !value.starts_with("form-data") {
                        return None;
                    }
                    name = Some(disposition(value, "name")?);
                    file = disposition(value, "filename");
                } else if header.eq_ignore_ascii_case("content-type") {
                    kind = Some(value.to_owned());
                }
            }
            let end = [b"\r\n", mark].concat();
            let end = find(rest, &end)?;
            let body = &rest[..end];
            rest = &rest[end + 2..];
            let entry = match file {
                Some(file) => {
                    let kind = kind.unwrap_or_else(|| "text/plain".to_owned());
                    Entry::File(self.new_file(Blob::new(body.to_vec(), &kind), &file))
                }
                None => Entry::Text(String::from_utf8_lossy(body).into_owned()),
            };
            entries.push((name?, entry));
        }
    }
}

/// Makes a `FormData`, from a form if one is given.
fn construct(web: &Web, proto: Obj, args: &[Value]) -> Result {
    let mut entries = Vec::new();
    if let Some(form) = web.as_node(args[0]) {
        let button = web.as_node(args[1]);
        if let Some(button) = button {
            let kind = control_type(button);
            let can_submit = (button.is_html(name::button) && kind == "submit")
                || (button.is_html(name::input) && ["submit", "image"].contains(&kind.as_str()));
            if !can_submit {
                let message = "The specified element is not a submit button.";
                return Err(web.fail(ErrorKind::Type, message));
            }
            if crate::form::owner_of(button) != Some(form) {
                let message = "The specified element is not owned by this form element.";
                return Err(web.fail_dom("NotFoundError", message));
            }
        }
        let Some(found) = web.collect_form(form, button, Encoding::UTF_8) else {
            let message = "The form is constructing its entry list.";
            return Err(web.fail_dom("InvalidStateError", message));
        };
        entries = list(&found).borrow().clone();
    }
    let made = FormDataData(RefCell::new(entries));
    Ok(web
        .new_platform_with(proto, Interface::named("FormData"), made)
        .into())
}

/// The members.
pub const CLASSES: &[Class] = &[(
    "FormData",
    &[
        call(NEW, construct),
        call(PAIR, |web, this, args| {
            let index = args[0].as_number().unwrap_or(0.0) as usize;
            let pair = list(&this).borrow().get(index).cloned();
            Ok(pair.map_or(Value::UNDEFINED, |(name, entry)| {
                let name = web.text(&name);
                web.new_array(&[name, show(web, &entry)]).into()
            }))
        }),
        call("append", |web, this, args| {
            let entry = read(web, args);
            list(&this).borrow_mut().push(entry);
            Ok(Value::UNDEFINED)
        }),
        call("set", |web, this, args| {
            let (name, entry) = read(web, args);
            let mut list = list(&this).borrow_mut();
            match list.iter().position(|(known, _)| *known == name) {
                Some(at) => {
                    list[at].1 = entry;
                    let mut index = 0;
                    list.retain(|(known, _)| {
                        index += 1;
                        index <= at + 1 || *known != name
                    });
                }
                None => list.push((name, entry)),
            }
            Ok(Value::UNDEFINED)
        }),
        call("delete", |web, this, args| {
            let name = web.string(args[0]);
            list(&this).borrow_mut().retain(|(known, _)| *known != name);
            Ok(Value::UNDEFINED)
        }),
        call("get", |web, this, args| {
            let name = web.string(args[0]);
            let list = list(&this).borrow();
            let found = list.iter().find(|(known, _)| *known == name);
            Ok(found.map_or(Value::NULL, |(_, entry)| show(web, entry)))
        }),
        call("getAll", |web, this, args| {
            let name = web.string(args[0]);
            let found = web.new_array(&[]);
            for (known, entry) in &*list(&this).borrow() {
                if *known == name {
                    web.push(found, show(web, entry));
                }
            }
            Ok(found.into())
        }),
        call("has", |web, this, args| {
            let name = web.string(args[0]);
            Ok(list(&this)
                .borrow()
                .iter()
                .any(|(known, _)| *known == name)
                .into())
        }),
    ],
)];
