//! What is dragged or copied: `DataTransfer` and its parts.

use crate::bind::{Class, NEW, both, call};
use crate::exotic::Rules;
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use gc::{Gc, Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use std::cell::{Cell, RefCell};

/// Something in a transfer.
#[derive(Clone)]
enum Item {
    /// A text with its type.
    Text(String, String),
    /// A file.
    File(Obj),
}

/// The data of a `DataTransfer`.
pub struct TransferData {
    /// What is in it.
    items: RefCell<Vec<Item>>,
    /// What will be done with it.
    effect: Cell<&'static str>,
    /// What may be done with it.
    allowed: Cell<&'static str>,
    /// Whether programs can read its texts.
    is_open: Cell<bool>,
}

unsafe impl Trace for TransferData {
    fn trace(&self, marker: &mut Marker) {
        for item in &*self.items.borrow() {
            if let Item::File(file) = item {
                file.trace(marker);
            }
        }
    }
}

/// The data of a `DataTransferItemList`: the transfer.
struct ListData(Obj);

unsafe impl Trace for ListData {
    fn trace(&self, marker: &mut Marker) {
        self.0.trace(marker);
    }
}

/// The data of a `DataTransferItem`.
struct ItemData(Item);

unsafe impl Trace for ItemData {
    fn trace(&self, marker: &mut Marker) {
        if let Item::File(file) = &self.0 {
            file.trace(marker);
        }
    }
}

/// The properties of a `DataTransferItemList`.
static LIST: Rules = Rules {
    item: Some(|web, object, index| {
        let list = data::<ListData>(&object)?;
        let item = transfer(&list.0)
            .items
            .borrow()
            .get(index as usize)
            .cloned()?;
        let interface = Interface::named("DataTransferItem");
        Some(web.new_platform(interface, ItemData(item)).into())
    }),
    count: Some(|_, object| {
        data::<ListData>(&object).map_or(0, |list| transfer(&list.0).items.borrow().len() as u32)
    }),
    ..Rules::NONE
};

/// What can be done with something that is dragged.
const EFFECTS: [&str; 4] = ["none", "copy", "link", "move"];
/// What can be allowed.
const ALLOWED: [&str; 9] = [
    "none",
    "copy",
    "copyLink",
    "copyMove",
    "link",
    "linkMove",
    "move",
    "all",
    "uninitialized",
];

/// Returns the data of a transfer.
fn transfer(object: &Obj) -> &TransferData {
    data::<TransferData>(object).expect("the object is a transfer")
}

/// Returns the data of an item.
fn item(object: &Obj) -> &Item {
    &data::<ItemData>(object)
        .expect("the interface was checked")
        .0
}

/// Makes the data of a transfer with texts by type.
fn fresh(texts: Vec<(String, String)>) -> TransferData {
    let items = texts
        .into_iter()
        .map(|(kind, text)| Item::Text(kind, text))
        .collect();
    TransferData {
        items: RefCell::new(items),
        effect: Cell::new("none"),
        allowed: Cell::new("uninitialized"),
        is_open: Cell::new(true),
    }
}

/// Makes a transfer with texts by type.
pub fn new_transfer(web: &Web, texts: Vec<(String, String)>) -> Obj {
    web.new_platform(Interface::named("DataTransfer"), fresh(texts))
}

/// Returns the texts in a transfer by type.
pub fn texts_of(object: &Obj) -> Vec<(String, String)> {
    let items = transfer(object).items.borrow();
    let texts = items.iter().filter_map(|item| match item {
        Item::Text(kind, text) => Some((kind.clone(), text.clone())),
        Item::File(_) => None,
    });
    texts.collect()
}

/// Returns what may be done and what will be done with a transfer.
pub fn effects_of(object: &Obj) -> (&'static str, &'static str) {
    let own = transfer(object);
    (own.allowed.get(), own.effect.get())
}

/// Says whether programs can read the texts in a transfer.
pub fn set_open(object: &Obj, is_open: bool) {
    transfer(object).is_open.set(is_open);
}

/// Says what will be done with a transfer.
pub fn set_effect(object: &Obj, effect: &'static str) {
    transfer(object).effect.set(effect);
}

/// Adds a file to a transfer.
pub fn add_file(object: &Obj, file: Obj) {
    transfer(object).items.borrow_mut().push(Item::File(file));
}

/// Changes the text of a type.
pub fn put_text(object: &Obj, kind: &str, text: &str) {
    let mut items = transfer(object).items.borrow_mut();
    items.retain(|item| !matches!(item, Item::Text(known, _) if known == kind));
    items.push(Item::Text(kind.to_owned(), text.to_owned()));
}

/// Returns the full name of a type.
fn full_kind(kind: &str) -> String {
    let kind = kind.to_ascii_lowercase();
    match kind.as_str() {
        "text" => "text/plain".to_owned(),
        "url" => "text/uri-list".to_owned(),
        _ => kind,
    }
}

/// Returns the files in a transfer.
fn files(web: &Web, this: Obj) -> Obj {
    let items = transfer(&this).items.borrow();
    let files = items.iter().filter_map(|item| match item {
        Item::File(file) => Some(*file),
        Item::Text(..) => None,
    });
    web.new_file_list(files.collect())
}

/// Returns the transfer a list is of.
fn owner(this: &Obj) -> Obj {
    data::<ListData>(this).expect("the interface was checked").0
}

/// Adds a text or file to a list.
fn add(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = owner(&this);
    let file = args[0]
        .as_object()
        .filter(|object| crate::files::blob_of(object).is_some());
    let made = match file {
        Some(file) => Item::File(file),
        None => {
            let kind = full_kind(&web.string(args.get(1).copied().unwrap_or(Value::UNDEFINED)));
            let has = transfer(&own)
                .items
                .borrow()
                .iter()
                .any(|item| matches!(item, Item::Text(known, _) if *known == kind));
            if has {
                let message = "An item already exists for this type.";
                return Err(web.fail_dom("NotSupportedError", message));
            }
            Item::Text(kind, web.string(args[0]))
        }
    };
    transfer(&own).items.borrow_mut().push(made.clone());
    let interface = Interface::named("DataTransferItem");
    Ok(web.new_platform(interface, ItemData(made)).into())
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "DataTransfer",
        &[
            call(NEW, |web, proto, _| {
                let interface = Interface::named("DataTransfer");
                let made = web.new_platform_with(proto, interface, fresh(Vec::new()));
                transfer(&made).allowed.set("none");
                Ok(made.into())
            }),
            both(
                "dropEffect",
                |web, this, _| Ok(web.text(transfer(&this).effect.get())),
                |web, this, args| {
                    let wanted = web.string(args[0]);
                    if let Some(known) = EFFECTS.iter().find(|known| **known == wanted) {
                        transfer(&this).effect.set(known);
                    }
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "effectAllowed",
                |web, this, _| Ok(web.text(transfer(&this).allowed.get())),
                |web, this, args| {
                    let wanted = web.string(args[0]);
                    if let Some(known) = ALLOWED.iter().find(|known| **known == wanted) {
                        transfer(&this).allowed.set(known);
                    }
                    Ok(Value::UNDEFINED)
                },
            ),
            call("items", |web, this, _| {
                web.kept(this, "items", || {
                    let interface = Interface::named("DataTransferItemList");
                    Ok(web.new_exotic(interface, &LIST, ListData(this)))
                })
            }),
            call("setDragImage", |_, _, _| Ok(Value::UNDEFINED)),
            call("types", |web, this, _| {
                let list = web.new_array(&[]);
                let items = transfer(&this).items.borrow().clone();
                for item in &items {
                    if let Item::Text(kind, _) = item {
                        web.push(list, web.text(kind));
                    }
                }
                if items.iter().any(|item| matches!(item, Item::File(_))) {
                    web.push(list, web.text("Files"));
                }
                web.freeze(list);
                Ok(list.into())
            }),
            call("getData", |web, this, args| {
                let wanted = full_kind(&web.string(args[0]));
                let items = transfer(&this).items.borrow();
                let is_open = transfer(&this).is_open.get();
                let found = items.iter().find_map(|item| match item {
                    Item::Text(kind, text) if is_open && *kind == wanted => Some(text.as_str()),
                    _ => None,
                });
                Ok(web.text(found.unwrap_or("")))
            }),
            call("setData", |web, this, args| {
                let kind = full_kind(&web.string(args[0]));
                put_text(&this, &kind, &web.string(args[1]));
                Ok(Value::UNDEFINED)
            }),
            call("clearData", |web, this, args| {
                let wanted = args.first().filter(|kind| !kind.is_undefined());
                let wanted = wanted.map(|kind| full_kind(&web.string(*kind)));
                let mut items = transfer(&this).items.borrow_mut();
                items.retain(|item| match (item, &wanted) {
                    (Item::Text(kind, _), Some(wanted)) => kind != wanted,
                    (Item::Text(..), None) => false,
                    (Item::File(_), _) => true,
                });
                Ok(Value::UNDEFINED)
            }),
            call("files", |web, this, _| Ok(files(web, this).into())),
        ],
    ),
    (
        "DataTransferItemList",
        &[
            call("length", |_, this, _| {
                Ok((transfer(&owner(&this)).items.borrow().len() as u32).into())
            }),
            call("add", add),
            call("remove", |_, this, args| {
                let at = args[0].as_number().unwrap_or(0.0) as usize;
                let own = owner(&this);
                let mut items = transfer(&own).items.borrow_mut();
                if at < items.len() {
                    items.remove(at);
                }
                Ok(Value::UNDEFINED)
            }),
            call("clear", |_, this, _| {
                transfer(&owner(&this)).items.borrow_mut().clear();
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
    (
        "DataTransferItem",
        &[
            call("kind", |web, this, _| {
                Ok(web.text(match item(&this) {
                    Item::Text(..) => "string",
                    Item::File(_) => "file",
                }))
            }),
            call("type", |web, this, _| {
                Ok(web.text(match item(&this) {
                    Item::Text(kind, _) => kind,
                    Item::File(file) => {
                        crate::files::blob_of(file).map_or("", |file| file.blob.kind.as_str())
                    }
                }))
            }),
            call("getAsString", |web, this, args| {
                let Some(callback) = args[0].as_object() else {
                    return Ok(Value::UNDEFINED);
                };
                if let Item::Text(_, text) = item(&this) {
                    let text = text.clone();
                    web.queue_task(vec![callback.erase()], move |web, held| {
                        let callback: Obj = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
                        web.invoke(callback.into(), Value::UNDEFINED, &[web.text(&text)]);
                    });
                }
                Ok(Value::UNDEFINED)
            }),
            call("getAsFile", |_, this, _| {
                Ok(match item(&this) {
                    Item::Text(..) => Value::NULL,
                    Item::File(file) => (*file).into(),
                })
            }),
        ],
    ),
];
