//! Texts that pages keep: `localStorage` and `sessionStorage`.

use crate::bind::{Class, call};
use crate::exotic::Rules;
use crate::fetching::Site;
use crate::idl::Interface;
use crate::object::data;
use crate::shared::{Shared, lock};
use crate::web::Web;
use gc::{Gc, Marker, Trace};
use ipc::Store;
use js::object::Obj;
use js::value::{Result, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Whether what an origin stores is kept apart by the site of the page around
/// it, as it is unless the browser is told otherwise.
pub static PARTITIONS: AtomicBool = AtomicBool::new(true);
/// How many characters an origin can store.
const MOST: usize = 5 * 1024 * 1024;

/// What an origin stored.
#[derive(Default)]
pub struct Texts {
    /// The texts by name.
    texts: BTreeMap<String, String>,
    /// How many characters all have.
    size: usize,
}

ipc::pack_struct!(Texts { texts, size });

/// What is shared by all that see the same texts.
pub type Area = Arc<Store<Texts>>;

/// Areas by origin.
pub type Areas = dom::FastMap<String, Area>;

/// Returns the area of an origin, or makes one.
fn area_of(areas: &mut Areas, key: String) -> Area {
    Arc::clone(areas.entry(key).or_default())
}

/// Returns a copy of areas that changes on its own.
pub fn copy_areas(areas: &Areas) -> Areas {
    let copy = |area: &Area| {
        let texts = area.lock();
        Arc::new(Store::new(Texts {
            texts: texts.texts.clone(),
            size: texts.size,
        }))
    };
    let areas = areas.iter();
    areas.map(|(key, area)| (key.clone(), copy(area))).collect()
}

/// Returns the texts of all known areas by origin.
pub fn list_areas(shared: &Shared) -> Vec<(String, Vec<(String, String)>)> {
    let list = |area: &Area| {
        let own = area.lock();
        let texts = own.texts.iter();
        texts
            .map(|(name, text)| (name.clone(), text.clone()))
            .collect()
    };
    let areas = lock(&shared.areas).clone();
    let areas = areas.iter();
    areas.map(|(key, area)| (key.clone(), list(area))).collect()
}

impl Texts {
    /// Replaces all texts.
    pub fn fill(&mut self, texts: impl Iterator<Item = (String, String)>) {
        self.texts = texts.collect();
        let sizes = self.texts.iter();
        self.size = sizes.map(|(name, text)| name.len() + text.len()).sum();
    }
}

/// The data of a storage object.
struct StorageData {
    /// The texts.
    area: Area,
    /// The window it belongs to.
    global: Obj,
}

unsafe impl Trace for StorageData {
    fn trace(&self, marker: &mut Marker) {
        self.global.trace(marker);
    }
}

/// Returns the data of a storage object.
fn storage(object: &Obj) -> &StorageData {
    data::<StorageData>(object).expect("the interface was checked")
}

/// What happened to a text: its name, the text before and the one after.
type Change = (Option<String>, Option<String>, Option<String>);

/// Tells all other windows that see the same texts about a change.
fn tell(web: &Web, object: Obj, change: &Change) {
    let own = storage(&object);
    let Some(scope) = web.scope_of(own.global) else {
        return;
    };
    let info = crate::document::info(scope.document());
    let url = info.map_or_else(String::new, |info| info.url.borrow().to_string());
    let globals = web.all_globals();
    for global in globals
        .iter()
        .copied()
        .filter(|global| *global != own.global)
    {
        for name in ["localStorage", "sessionStorage"] {
            let kept = crate::object::head(&global).and_then(|head| head.kept(name));
            let other = match kept.and_then(|kept| kept.as_object()) {
                Some(kept) => kept,
                None => {
                    let made = web
                        .scope_of(global)
                        .and_then(|_| open(web, global, name).ok());
                    let Some(made) = made.and_then(|made| made.as_object()) else {
                        continue;
                    };
                    made
                }
            };
            if !Arc::ptr_eq(&storage(&other).area, &own.area) {
                continue;
            }
            let (change, url) = (change.clone(), url.clone());
            web.queue_task(vec![global.erase(), other.erase()], move |web, held| {
                let global: Obj = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
                let other: Obj = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
                web.in_realm(web.realm_of_window(global), || {
                    let fields = [
                        ("key", web.optional(change.0.as_deref())),
                        ("oldValue", web.optional(change.1.as_deref())),
                        ("newValue", web.optional(change.2.as_deref())),
                        ("url", web.text(&url)),
                        ("storageArea", other.into()),
                    ];
                    let interface = Interface::named("StorageEvent");
                    let made = crate::event::new_event(web, interface, "storage", 0, &fields);
                    crate::event::dispatch(web, global, made);
                });
            });
        }
    }
}

/// Stores a text.
fn put(web: &Web, object: Obj, name: &str, text: String) -> Result<()> {
    let old = {
        let mut area = storage(&object).area.lock();
        let old = area.texts.get(name).cloned();
        if old.as_ref() == Some(&text) {
            return Ok(());
        }
        let before = old.as_ref().map_or(0, |old| name.len() + old.len());
        let size = area.size - before + name.len() + text.len();
        if size > MOST {
            drop(area);
            let message = format!("Setting the value of '{name}' exceeded the quota.");
            let error = crate::error::new_quota_error(web, &message);
            return Err(web.throw(error.into()));
        }
        area.size = size;
        area.texts.insert(name.to_owned(), text.clone());
        old
    };
    tell(web, object, &(Some(name.to_owned()), old, Some(text)));
    Ok(())
}

/// Forgets a text.
fn remove(web: &Web, object: Obj, name: &str) {
    let old = {
        let mut area = storage(&object).area.lock();
        let Some(old) = area.texts.remove(name) else {
            return;
        };
        area.size -= name.len() + old.len();
        old
    };
    tell(web, object, &(Some(name.to_owned()), Some(old), None));
}

/// The properties of a storage object.
static RULES: Rules = Rules {
    named: Some(|web, object, name| {
        let area = storage(&object).area.lock();
        area.texts.get(name).map(|text| web.text(text))
    }),
    names: Some(|_, object| storage(&object).area.lock().texts.keys().cloned().collect()),
    set_named: Some(|web, object, name, value| {
        let text = web.to_str(value)?.to_string();
        put(web, object, name, text)
    }),
    delete_named: Some(|web, object, name| {
        remove(web, object, name);
        Ok(())
    }),
    ..Rules::NONE
};

/// Returns a storage object of a window.
fn open(web: &Web, this: Obj, name: &'static str) -> Result {
    let scope = web.scope_of(this).expect("the interface was checked");
    let origin = scope.origin.borrow().clone();
    if origin.is_opaque() {
        let message = format!("Failed to read '{name}': access is denied for this document.");
        return Err(web.fail_dom("SecurityError", &message));
    }
    web.kept(this, name, || {
        let key = web.storage_key(this);
        let area = if name == "localStorage" {
            web.shared.area(&key)
        } else {
            area_of(&mut scope.window().place.session().areas.borrow_mut(), key)
        };
        web.in_realm(scope.realm(), || {
            let made = StorageData { area, global: this };
            Ok(web.new_exotic(Interface::named("Storage"), &RULES, made))
        })
    })
}

impl Web {
    /// Returns what tells apart the things an origin stores, which depends on
    /// the site of the page around it.
    pub fn storage_key(&self, global: Obj) -> String {
        let scope = self.scope_of(global).expect("the object is a global");
        let own = scope.origin.borrow().clone();
        self.storage_key_of(&own, Some(global))
    }

    /// Returns what tells apart the things an origin stores in a window, which
    /// depends on the site of the page around it.
    pub fn storage_key_of(&self, own: &crate::origin::Origin, global: Option<Obj>) -> String {
        if !PARTITIONS.load(Ordering::Relaxed) {
            return own.key().to_string();
        }
        let parent = |global: &Obj| self.scope_of(*global)?.window.as_ref()?.parent.get();
        let top = std::iter::successors(global, parent).last();
        let top = top.and_then(|top| Some(self.scope_of(top)?.origin.borrow().clone()));
        match top {
            Some(top) if !top.is_same_site(own) => format!("{} {}", own.key(), top.site()),
            _ => own.key().to_string(),
        }
    }

    /// Returns the site of the outermost page around a window and whether a
    /// page of another site is among them.
    pub fn site_around(&self, global: Obj) -> Site {
        let parent = |global: &Obj| self.scope_of(*global)?.window.as_ref()?.parent.get();
        let chain: Vec<_> = std::iter::successors(Some(global), parent)
            .filter_map(|global| Some(self.scope_of(global)?.origin.borrow().clone()))
            .collect();
        let top = chain.last();
        Site {
            top: top.map_or_else(String::new, |top| top.site()),
            is_cross: top.is_some_and(|top| chain.iter().any(|own| !own.is_same_site(top))),
        }
    }
}

/// An object of the platform that needs nothing of its own.
struct Plain;

unsafe impl Trace for Plain {
    fn trace(&self, _: &mut Marker) {}
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "Navigator WorkerNavigator",
        &[call("storage", |web, this, _| {
            web.kept(this, "storage", || {
                Ok(web.new_platform(Interface::named("StorageManager"), Plain))
            })
        })],
    ),
    (
        "StorageManager",
        &[call("getDirectory", |web, this, _| {
            web.kept(this, "root", || {
                let interface = Interface::named("FileSystemDirectoryHandle");
                Ok(web.new_platform(interface, Plain))
            })
        })],
    ),
    (
        "FileSystemHandle",
        &[
            call("kind", |web, _, _| Ok(web.text("directory"))),
            call("name", |web, _, _| Ok(web.text(""))),
        ],
    ),
    (
        "Window",
        &[
            call("localStorage", |web, this, _| {
                open(web, this, "localStorage")
            }),
            call("sessionStorage", |web, this, _| {
                open(web, this, "sessionStorage")
            }),
        ],
    ),
    (
        "Storage",
        &[
            call("length", |_, this, _| {
                Ok((storage(&this).area.lock().texts.len() as u32).into())
            }),
            call("key", |web, this, args| {
                let index = args[0].as_number().unwrap_or(0.0) as usize;
                let area = storage(&this).area.lock();
                let name = area.texts.keys().nth(index);
                Ok(web.optional(name.map(String::as_str)))
            }),
            call("getItem", |web, this, args| {
                let area = storage(&this).area.lock();
                let text = area.texts.get(&web.string(args[0]));
                Ok(web.optional(text.map(String::as_str)))
            }),
            call("setItem", |web, this, args| {
                put(web, this, &web.string(args[0]), web.string(args[1]))?;
                Ok(Value::UNDEFINED)
            }),
            call("removeItem", |web, this, args| {
                remove(web, this, &web.string(args[0]));
                Ok(Value::UNDEFINED)
            }),
            call("clear", |web, this, _| {
                let had_some = {
                    let mut area = storage(&this).area.lock();
                    area.size = 0;
                    !std::mem::take(&mut area.texts).is_empty()
                };
                if had_some {
                    tell(web, this, &(None, None, None));
                }
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
];
