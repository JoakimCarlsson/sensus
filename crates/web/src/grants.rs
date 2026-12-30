//! What pages are allowed to do, and where they are told the device is.

use crate::bind::{Class, call};
use crate::event::{self, Target};
use crate::idl::Interface;
use crate::object::{data, head};
use crate::web::Web;
use dom::NodeRef;
use gc::{Gc, Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use std::cell::{Cell, RefCell};

/// The name under which a document keeps that it asked for its storage.
const STORAGE_ACCESS: &str = "storageAccess";

/// What is known to be asked for, with whether pages may do it unasked.
const NAMES: &[(&str, bool)] = &[
    ("accelerometer", true),
    ("ambient-light-sensor", true),
    ("background-fetch", true),
    ("background-sync", true),
    ("camera", false),
    ("captured-surface-control", false),
    ("clipboard-read", false),
    ("clipboard-write", true),
    ("display-capture", false),
    ("geolocation", false),
    ("gyroscope", true),
    ("idle-detection", false),
    ("keyboard-lock", false),
    ("local-fonts", false),
    ("local-network", false),
    ("local-network-access", false),
    ("loopback-network", false),
    ("magnetometer", true),
    ("microphone", false),
    ("midi", false),
    ("notifications", false),
    ("payment-handler", true),
    ("persistent-storage", false),
    ("pointer-lock", false),
    ("push", false),
    ("screen-wake-lock", true),
    ("speaker-selection", false),
    ("storage-access", false),
    ("top-level-storage-access", false),
    ("window-management", false),
];

/// What a tool allows.
#[derive(Default)]
pub struct Grants {
    /// What pages of an origin, or of all others, may do; everything else is
    /// denied to them.
    given: Vec<(Option<String>, Vec<String>)>,
    /// Single answers for an origin.
    single: Vec<(Option<String>, String, String)>,
}

ipc::pack_struct!(Grants { given, single });

impl Grants {
    /// Allows an origin, or all if there is none, only these things.
    pub fn give(&mut self, origin: Option<String>, names: Vec<String>) {
        self.given.retain(|(known, _)| *known != origin);
        self.single.retain(|(known, ..)| *known != origin);
        self.given.push((origin, names));
    }

    /// Sets the answer for one thing.
    pub fn set(&mut self, origin: Option<String>, name: &str, state: &str) {
        self.single
            .retain(|(known, about, _)| *known != origin || about != name);
        self.single
            .push((origin, name.to_owned(), state.to_owned()));
    }

    /// Forgets everything.
    pub fn clear(&mut self) {
        *self = Grants::default();
    }

    /// Returns `granted`, `denied` or `prompt` for a thing.
    pub fn state(&self, origin: &str, name: &str) -> &str {
        let single = |wanted: Option<&str>| {
            let mut all = self.single.iter();
            all.find(|(known, about, _)| known.as_deref() == wanted && about == name)
                .map(|(.., state)| state.as_str())
        };
        let given = |wanted: Option<&str>| {
            let mut all = self.given.iter();
            let (_, names) = all.find(|(known, _)| known.as_deref() == wanted)?;
            let is_given = names.iter().any(|known| known == name);
            Some(if is_given { "granted" } else { "denied" })
        };
        let found = single(Some(origin))
            .or_else(|| given(Some(origin)))
            .or_else(|| single(None))
            .or_else(|| given(None));
        found.unwrap_or_else(|| {
            let mut names = NAMES.iter();
            match names.find(|(known, _)| *known == name) {
                Some((_, true)) => "granted",
                _ => "prompt",
            }
        })
    }
}

/// Returns the name of an origin in frames of pages of another one.
pub fn inside(around: &str, own: &str) -> String {
    format!("{around} {own}")
}

/// Where the device is said to be.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    /// The degrees to the north.
    pub latitude: f64,
    /// The degrees to the east.
    pub longitude: f64,
    /// How exact that is, in metres.
    pub accuracy: f64,
    /// The height, how exact that is, the direction and the speed.
    pub rest: [Option<f64>; 4],
}

unsafe impl Trace for Spot {
    fn trace(&self, _: &mut Marker) {}
}

/// The data of a `GeolocationPosition`.
struct PositionData {
    /// The coordinates.
    coords: Obj,
    /// When it was taken.
    time: f64,
}

unsafe impl Trace for PositionData {
    fn trace(&self, marker: &mut Marker) {
        self.coords.trace(marker);
    }
}

/// The data of a `GeolocationPositionError`: the code and message.
struct ErrorData(i32, &'static str);

unsafe impl Trace for ErrorData {
    fn trace(&self, _: &mut Marker) {}
}

/// Somebody who follows the place of the device.
struct Watch {
    /// Its number.
    number: i32,
    /// Is told the place.
    found: Value,
    /// Is told that there is none.
    failed: Value,
}

/// The data of `Geolocation`.
#[derive(Default)]
struct LocatorData {
    /// Those who follow the place.
    watches: RefCell<Vec<Watch>>,
    /// The number of the last one.
    last: Cell<i32>,
}

unsafe impl Trace for LocatorData {
    fn trace(&self, marker: &mut Marker) {
        for watch in &*self.watches.borrow() {
            watch.found.trace(marker);
            watch.failed.trace(marker);
        }
    }
}

/// The data of `Permissions`: the answers that follow changes.
#[derive(Default)]
struct AnswersData(RefCell<Vec<Obj>>);

unsafe impl Trace for AnswersData {
    fn trace(&self, marker: &mut Marker) {
        for answer in &*self.0.borrow() {
            answer.trace(marker);
        }
    }
}

/// The data of a `PermissionStatus`.
struct StatusData {
    /// What it is about.
    name: String,
    /// The answer.
    state: RefCell<String>,
    /// The global object it was made in.
    global: Obj,
}

unsafe impl Trace for StatusData {
    fn trace(&self, marker: &mut Marker) {
        self.global.trace(marker);
    }
}

/// Returns the name a descriptor stands for.
fn name_of(web: &Web, wanted: Value) -> String {
    let name = web.string_field(wanted, "name").unwrap_or_default();
    match name.as_str() {
        "push" => "notifications".to_owned(),
        _ => name,
    }
}

/// Asks whether something is allowed.
fn query(web: &Web, this: Obj, args: &[Value]) -> Result {
    let wanted = args[0];
    let name = web.string_field(wanted, "name");
    let Some(name) = name else {
        let message = "Failed to read the 'name' property from 'PermissionDescriptor': Required \
                       member is undefined.";
        return Err(web.fail(ErrorKind::Type, message));
    };
    if !NAMES.iter().any(|(known, _)| *known == name) {
        let message = format!(
            "The provided value '{name}' is not a valid enum value of type PermissionName."
        );
        return Err(web.fail(ErrorKind::Type, &message));
    }
    let global = web.realm().global;
    let state = web.grant_state(global, &name_of(web, wanted));
    let status = StatusData {
        name,
        state: RefCell::new(state),
        global,
    };
    let status = web.new_platform(Interface::named("PermissionStatus"), status);
    if let Some(answers) = data::<AnswersData>(&this) {
        answers.0.borrow_mut().push(status);
    }
    Ok(status.into())
}

/// Tells who asked where the device is, or why not.
fn tell_place(web: &Web, global: Obj, found: Value, failed: Value) {
    let state = web.grant_state(global, "geolocation");
    let failure = match (state.as_str(), web.spot.get()) {
        ("granted", Some(spot)) => {
            let coords = web.new_platform(Interface::named("GeolocationCoordinates"), spot);
            let time = (web.scope().origin_time.get() + web.now()).floor();
            let made = PositionData { coords, time };
            let made = web.new_platform(Interface::named("GeolocationPosition"), made);
            web.invoke(found, Value::UNDEFINED, &[made.into()]);
            return;
        }
        ("granted", None) => ErrorData(2, "Position unavailable."),
        _ => ErrorData(1, "User denied Geolocation"),
    };
    if !failed.is_nullish() {
        let made = web.new_platform(Interface::named("GeolocationPositionError"), failure);
        web.invoke(failed, Value::UNDEFINED, &[made.into()]);
    }
}

/// Tells somebody in a task where the device is.
fn locate(web: &Web, found: Value, failed: Value) {
    let global = web.realm().global;
    let pair = web.new_array(&[found, failed]);
    web.queue_task(vec![global.erase(), pair.erase()], |web, held| {
        let global: Obj = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
        let pair: Obj = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
        web.in_realm(web.realm_of_window(global), || {
            if let Ok(list) = web.list_of(pair) {
                tell_place(web, global, list[0], list[1]);
            }
        });
    });
}

impl Web {
    /// Returns `granted`, `denied` or `prompt` for something a page wants.
    pub fn grant_state(&self, global: Obj, name: &str) -> String {
        let mut origin = self.origin_of(global);
        if name == "storage-access" {
            let around = self.origin_of(self.top_of(global));
            if around != origin {
                origin = inside(&around, &origin);
            }
        }
        self.shared.grants.lock().state(&origin, name).to_owned()
    }

    /// Returns what `Notification.permission` says of the current page.
    fn notification_permission(&self) -> &'static str {
        match self
            .grant_state(self.realm().global, "notifications")
            .as_str()
        {
            "granted" => "granted",
            "denied" => "denied",
            _ => "default",
        }
    }

    /// Returns something the navigator of a global object keeps, if a program
    /// used it.
    pub(crate) fn from_navigator(&self, global: Obj, name: &str) -> Option<Obj> {
        let navigator = head(&global)?.kept("navigator")?.as_object()?;
        head(&navigator)?.kept(name)?.as_object()
    }

    /// Tells pages what changed about what they may do.
    pub fn grants_changed(&self) {
        let globals = self.roots.globals.borrow().clone();
        for global in globals {
            let Some(permissions) = self.from_navigator(global, "permissions") else {
                continue;
            };
            let answers = data::<AnswersData>(&permissions).map(|own| own.0.borrow().clone());
            for answer in answers.unwrap_or_default() {
                let own = data::<StatusData>(&answer).expect("answers have data");
                let state = self.grant_state(own.global, &own.name);
                if *own.state.borrow() != state {
                    *own.state.borrow_mut() = state;
                    let realm = self.realm_of_window(own.global);
                    self.in_realm(realm, || event::fire(self, answer, "change", 0));
                }
            }
        }
    }

    /// Moves the device, or takes away what is known about its place.
    pub fn move_to(&self, spot: Option<Spot>) {
        self.spot.set(spot);
        let globals = self.roots.globals.borrow().clone();
        for global in globals {
            let Some(locator) = self.from_navigator(global, "geolocation") else {
                continue;
            };
            let own = data::<LocatorData>(&locator).expect("the object has data");
            let watches: Vec<(Value, Value)> = {
                let watches = own.watches.borrow();
                watches.iter().map(|one| (one.found, one.failed)).collect()
            };
            for (found, failed) in watches {
                self.in_realm(self.realm_of_window(global), || locate(self, found, failed));
            }
        }
    }
}

/// Returns the coordinates of an object.
fn spot(this: &Obj) -> &Spot {
    data::<Spot>(this).expect("the interface was checked")
}

/// Returns a number, or null if there is none.
fn or_null(number: Option<f64>) -> Value {
    number.map_or(Value::NULL, Into::into)
}

/// Copies members of an object into a plain one.
fn plain(web: &Web, this: Obj, names: &[&'static str]) -> Result {
    let mut fields = Vec::with_capacity(names.len());
    for name in names {
        fields.push((*name, web.get(this, web.key(name))?));
    }
    Ok(web.object_with(&fields).into())
}

/// Fails unless a page may do something with the clipboard.
fn check_clipboard(web: &Web, name: &str) -> Result<()> {
    if web.grant_state(web.realm().global, name) == "granted" {
        return Ok(());
    }
    let way = name.trim_start_matches("clipboard-");
    let message = format!(
        "Failed to execute '{way}Text' on 'Clipboard': {} permission denied.",
        match way {
            "read" => "Read",
            _ => "Write",
        }
    );
    Err(web.fail_dom("NotAllowedError", &message))
}

/// `requestStorageAccess()`: allows a frame of another site to use its
/// cookies if that was granted, and rejects otherwise.
fn request_storage_access(web: &Web, this: Obj, _: &[Value]) -> Result {
    let global = web.realm().global;
    if web.site_around(global).is_cross && web.grant_state(global, "storage-access") != "granted" {
        let message = "requestStorageAccess not allowed";
        let error = crate::error::new_exception(web, "NotAllowedError", message);
        return Ok(web.rejected(error.into()).into());
    }
    if let Some(own) = head(&this) {
        own.keep(STORAGE_ACCESS, Value::TRUE);
    }
    Ok(web.resolved(Value::UNDEFINED).into())
}

impl Web {
    /// Notes that an element is shown in front of the page and of all that is
    /// there already.
    pub fn put_in_front(&self, node: NodeRef) {
        let number = crate::motion::Motion::next_number();
        self.info(node)
            .front
            .set(u32::try_from(number).unwrap_or(u32::MAX));
    }

    /// Returns the element of a document that fills the screen.
    pub fn fullscreen_in(&self, document: NodeRef) -> Option<NodeRef> {
        let shown = crate::document::info(document)?.fullscreen.get();
        shown.filter(|node| crate::node::is_connected(*node))
    }

    /// Lets an element fill the screen, with the frames around it.
    pub fn enter_fullscreen(&self, node: NodeRef) {
        let frames = std::iter::successors(self.frame_around(node.owner()), |frame| {
            self.frame_around(frame.owner())
        });
        let all: Vec<NodeRef> = std::iter::once(node).chain(frames).collect();
        let all = self.hold(all);
        for shown in all.iter().rev() {
            self.show_full(shown.owner(), Some(*shown));
        }
    }

    /// Lets nothing fill the screen anymore in a document and in those around
    /// it. Returns whether something did.
    pub fn leave_fullscreen(&self, document: NodeRef) -> bool {
        if self.fullscreen_in(document).is_none() {
            return false;
        }
        let documents = std::iter::successors(Some(document), |document| {
            self.frame_around(*document).map(|frame| frame.owner())
        });
        let all = self.hold(documents.collect());
        for document in all.iter() {
            self.show_full(*document, None);
        }
        true
    }

    /// Changes which element of a document fills the screen and tells the page.
    fn show_full(&self, document: NodeRef, node: Option<NodeRef>) {
        let Some(info) = crate::document::info(document) else {
            return;
        };
        let before = info.fullscreen.get();
        info.fullscreen.set(node);
        if let Some(node) = node {
            self.put_in_front(node);
        }
        document.touch();
        if let Some(changed) = node.or(before) {
            event::fire_at(self, changed, "fullscreenchange", event::flag::BUBBLES);
        }
    }
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "Notification",
        &[
            call("permission", |web, _, _| {
                Ok(web.text(web.notification_permission()))
            }),
            call("requestPermission", |web, _, _| {
                Ok(web.text(web.notification_permission()))
            }),
        ],
    ),
    (
        "Element",
        &[call("requestFullscreen", |web, this, _| {
            web.enter_fullscreen(web.node(this));
            Ok(web.resolved(Value::UNDEFINED).into())
        })],
    ),
    (
        "Document",
        &[
            call("exitFullscreen", |web, this, _| {
                web.leave_fullscreen(web.node(this).owner());
                Ok(web.resolved(Value::UNDEFINED).into())
            }),
            call("fullscreenEnabled", |_, _, _| Ok(Value::TRUE)),
        ],
    ),
    (
        "Document",
        &[
            call("hasStorageAccess", |web, this, _| {
                let was_given = head(&this).and_then(|own| own.kept(STORAGE_ACCESS));
                let is_own = !web.site_around(web.realm().global).is_cross;
                Ok(web.resolved((is_own || was_given.is_some()).into()).into())
            }),
            call("requestStorageAccess", request_storage_access),
        ],
    ),
    (
        "PublicKeyCredential",
        &[
            call("static getClientCapabilities", |web, _, _| {
                let found = web.object_with(&[("conditionalGet", Value::FALSE)]);
                Ok(web.resolved(found.into()).into())
            }),
            call("static isConditionalMediationAvailable", |web, _, _| {
                Ok(web.resolved(Value::FALSE).into())
            }),
            call(
                "static isUserVerifyingPlatformAuthenticatorAvailable",
                |web, _, _| Ok(web.resolved(Value::FALSE).into()),
            ),
        ],
    ),
    (
        "Document ShadowRoot",
        &[call("fullscreenElement", |web, this, _| {
            let root = web.node(this);
            let node = web.fullscreen_in(root.owner());
            let shown = node.and_then(|node| {
                event::retarget(web, Target::Node(node), Target::Node(root)).node()
            });
            let shown = shown.filter(|shown| crate::node::root(*shown) == root);
            Ok(web.wrap_or_null(shown))
        })],
    ),
    (
        "Window",
        &[call("showDirectoryPicker", |web, _, _| {
            let message = "The user aborted a request.";
            let error = crate::error::new_exception(web, "AbortError", message);
            Ok(web.rejected(error.into()).into())
        })],
    ),
    (
        "Navigator",
        &[call("wakeLock", |web, this, _| {
            web.kept(this, "wakeLock", || {
                Ok(web.new_platform(Interface::named("WakeLock"), ()))
            })
        })],
    ),
    (
        "WakeLock",
        &[call("request", |web, _, _| {
            let lock = web.new_platform(Interface::named("WakeLockSentinel"), ());
            Ok(web.resolved(lock.into()).into())
        })],
    ),
    (
        "Navigator WorkerNavigator",
        &[
            call("permissions", |web, this, _| {
                let interface = Interface::named("Permissions");
                web.kept(this, "permissions", || {
                    Ok(web.new_platform(interface, AnswersData::default()))
                })
            }),
            call("geolocation", |web, this, _| {
                let interface = Interface::named("Geolocation");
                web.kept(this, "geolocation", || {
                    Ok(web.new_platform(interface, LocatorData::default()))
                })
            }),
            call("clipboard", |web, this, _| {
                let interface = Interface::named("Clipboard");
                web.kept(this, "clipboard", || Ok(web.new_platform(interface, ())))
            }),
        ],
    ),
    (
        "Window",
        &[call("queryLocalFonts", |web, _, _| {
            let font = web.new_platform(Interface::named("FontData"), ());
            let fonts = web.new_array(&[font.into()]);
            Ok(web.resolved(fonts.into()).into())
        })],
    ),
    (
        "FontData",
        &[
            call("family", |web, _, _| Ok(web.text("Arial"))),
            call("fullName", |web, _, _| Ok(web.text("Arial"))),
            call("postscriptName", |web, _, _| Ok(web.text("ArialMT"))),
            call("style", |web, _, _| Ok(web.text("Regular"))),
        ],
    ),
    ("Permissions", &[call("query", query)]),
    (
        "PermissionStatus",
        &[
            call("name", |web, this, _| {
                let own = data::<StatusData>(&this).expect("the interface was checked");
                Ok(web.text(&own.name))
            }),
            call("state", |web, this, _| {
                let own = data::<StatusData>(&this).expect("the interface was checked");
                Ok(web.text(&own.state.borrow()))
            }),
        ],
    ),
    (
        "Geolocation",
        &[
            call("getCurrentPosition", |web, _, args| {
                locate(web, args[0], args[1]);
                Ok(Value::UNDEFINED)
            }),
            call("watchPosition", |web, this, args| {
                let own = data::<LocatorData>(&this).expect("the interface was checked");
                let number = own.last.get() + 1;
                own.last.set(number);
                own.watches.borrow_mut().push(Watch {
                    number,
                    found: args[0],
                    failed: args[1],
                });
                locate(web, args[0], args[1]);
                Ok(Value::int(number))
            }),
            call("clearWatch", |_, this, args| {
                let own = data::<LocatorData>(&this).expect("the interface was checked");
                let number = args[0].as_number().unwrap_or(0.0);
                let mut watches = own.watches.borrow_mut();
                watches.retain(|watch| f64::from(watch.number) != number);
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
    (
        "GeolocationPosition",
        &[
            call("coords", |_, this, _| {
                let own = data::<PositionData>(&this).expect("the interface was checked");
                Ok(own.coords.into())
            }),
            call("timestamp", |_, this, _| {
                let own = data::<PositionData>(&this).expect("the interface was checked");
                Ok(own.time.into())
            }),
            call("toJSON", |web, this, _| {
                let own = data::<PositionData>(&this).expect("the interface was checked");
                let coords = plain(web, own.coords, COORDINATES)?;
                let fields = [("timestamp", own.time.into()), ("coords", coords)];
                Ok(web.object_with(&fields).into())
            }),
        ],
    ),
    (
        "GeolocationCoordinates",
        &[
            call("accuracy", |_, this, _| Ok(spot(&this).accuracy.into())),
            call("latitude", |_, this, _| Ok(spot(&this).latitude.into())),
            call("longitude", |_, this, _| Ok(spot(&this).longitude.into())),
            call("altitude", |_, this, _| Ok(or_null(spot(&this).rest[0]))),
            call("altitudeAccuracy", |_, this, _| {
                Ok(or_null(spot(&this).rest[1]))
            }),
            call("heading", |_, this, _| Ok(or_null(spot(&this).rest[2]))),
            call("speed", |_, this, _| Ok(or_null(spot(&this).rest[3]))),
            call("toJSON", |web, this, _| plain(web, this, COORDINATES)),
        ],
    ),
    (
        "GeolocationPositionError",
        &[
            call("code", |_, this, _| {
                let own = data::<ErrorData>(&this).expect("the interface was checked");
                Ok(Value::int(own.0))
            }),
            call("message", |web, this, _| {
                let own = data::<ErrorData>(&this).expect("the interface was checked");
                Ok(web.text(own.1))
            }),
        ],
    ),
    (
        "Clipboard",
        &[
            call("readText", |web, _, _| {
                check_clipboard(web, "clipboard-read")?;
                let given = web.clipboard.borrow();
                let text = given.iter().find(|(kind, _)| kind == "text/plain");
                Ok(web.text(text.map_or("", |(_, text)| text.as_str())))
            }),
            call("writeText", |web, _, args| {
                check_clipboard(web, "clipboard-write")?;
                let text = web.string(args[0]);
                *web.clipboard.borrow_mut() = vec![("text/plain".to_owned(), text)];
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
];

/// The names of what says where the device is.
const COORDINATES: &[&str] = &[
    "accuracy",
    "latitude",
    "longitude",
    "altitude",
    "altitudeAccuracy",
    "heading",
    "speed",
];
