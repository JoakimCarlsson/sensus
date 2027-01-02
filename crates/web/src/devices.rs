//! What a page asks of the device it runs on and only a tool can answer yet:
//! Bluetooth, whose adapter and devices tools make up, and whether the user is
//! away.

use crate::bind::{Class, NEW, call};
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use json::Json;
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Whether the browser was started with the feature `WebBluetooth`; without it
/// pages see nothing of it.
pub static BLUETOOTH: AtomicBool = AtomicBool::new(false);

/// An adapter a tool made up.
struct Adapter {
    /// Whether it is switched on.
    is_on: bool,
    /// The addresses and names of the devices around it.
    devices: Vec<(String, String)>,
}

/// The adapter of the browser, if a tool made one up.
static ADAPTER: Mutex<Option<Adapter>> = Mutex::new(None);

/// The speed of the network a tool makes up, as round trip time in
/// milliseconds and bytes down per second.
static NETWORK: Mutex<Option<(f64, f64)>> = Mutex::new(None);

/// Changes the network `navigator.connection` speaks of. Without latency and
/// throughput it is the real one again.
pub fn set_network(latency: f64, throughput: f64) {
    let made_up = (latency > 0.0 || throughput > 0.0).then_some((latency, throughput));
    *NETWORK.lock().unwrap_or_else(PoisonError::into_inner) = made_up;
}

/// Returns the round trip time in milliseconds and the megabits down per
/// second of the network, rounded as browsers do.
fn network() -> (f64, f64) {
    let made_up = *NETWORK.lock().unwrap_or_else(PoisonError::into_inner);
    let (latency, throughput) = made_up.unwrap_or((50.0, -1.0));
    let downlink = match throughput > 0.0 {
        true => (throughput * 8.0 / 25_000.0).round() * 0.025,
        false => 10.0,
    };
    ((latency / 25.0).round() * 25.0, downlink)
}

/// Returns what `effectiveType` says of a round trip time.
fn effective_type(rtt: f64) -> &'static str {
    match rtt {
        2010.0.. => "slow-2g",
        1420.0.. => "2g",
        272.0.. => "3g",
        _ => "4g",
    }
}

thread_local! {
    /// What a tool says of the user of the page of this thread: whether the
    /// user is active and whether the screen is unlocked.
    static IDLE: Cell<Option<(bool, bool)>> = const { Cell::new(None) };
}

/// Returns the adapter.
fn adapter() -> MutexGuard<'static, Option<Adapter>> {
    ADAPTER.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs a command of the domain `BluetoothEmulation`. Reports whether there is
/// such a command.
pub fn emulate(name: &str, params: &Json) -> bool {
    let read = |name: &str| params.get(name).as_str().unwrap_or("").to_owned();
    match name {
        "enable" => {
            *adapter() = Some(Adapter {
                is_on: read("state") == "powered-on",
                devices: Vec::new(),
            });
        }
        "disable" => *adapter() = None,
        "setSimulatedCentralState" => {
            if let Some(adapter) = adapter().as_mut() {
                adapter.is_on = read("state") == "powered-on";
            }
        }
        "simulatePreconnectedPeripheral" => {
            if let Some(adapter) = adapter().as_mut() {
                adapter.devices.push((read("address"), read("name")));
            }
        }
        _ => return false,
    }
    true
}

/// A choice of a device the user is asked for.
struct Prompt {
    /// Its number.
    number: u32,
    /// What waits for the choice.
    promise: Obj,
    /// Whether tools were told of it.
    is_told: bool,
}

/// The data of `navigator.bluetooth`.
#[derive(Default)]
struct BluetoothData {
    /// The choices that are under way.
    prompts: RefCell<Vec<Prompt>>,
}

unsafe impl gc::Trace for BluetoothData {
    fn trace(&self, marker: &mut gc::Marker) {
        for prompt in &*self.prompts.borrow() {
            prompt.promise.trace(marker);
        }
    }
}

/// A choice of a device as tools are told about it.
pub struct Asked {
    /// Its number.
    pub number: u32,
    /// The addresses and names of the devices to choose from.
    pub devices: Vec<(String, String)>,
}

/// Returns the choices of a window tools were not told of, and marks them as
/// told.
pub fn asked(web: &Web, global: Obj) -> Vec<Asked> {
    let Some(holder) = web.from_navigator(global, "bluetooth") else {
        return Vec::new();
    };
    let Some(own) = data::<BluetoothData>(&holder) else {
        return Vec::new();
    };
    let devices = adapter().as_ref().map(|adapter| adapter.devices.clone());
    let mut prompts = own.prompts.borrow_mut();
    prompts
        .iter_mut()
        .filter_map(|prompt| {
            (!std::mem::replace(&mut prompt.is_told, true)).then_some(prompt.number)
        })
        .map(|number| Asked {
            number,
            devices: devices.clone().unwrap_or_default(),
        })
        .collect()
}

/// Ends a choice of a window with the device of an address, or without one.
/// Reports whether there is such a choice.
pub fn choose(web: &Web, global: Obj, number: u32, address: Option<&str>) -> bool {
    let Some(holder) = web.from_navigator(global, "bluetooth") else {
        return false;
    };
    let Some(own) = data::<BluetoothData>(&holder) else {
        return false;
    };
    let prompt = {
        let mut prompts = own.prompts.borrow_mut();
        let at = prompts.iter().position(|prompt| prompt.number == number);
        let Some(at) = at else {
            return false;
        };
        prompts.remove(at)
    };
    let found = adapter().as_ref().and_then(|adapter| {
        let mut devices = adapter.devices.iter();
        devices
            .find(|(known, _)| Some(known.as_str()) == address)
            .cloned()
    });
    web.in_realm(web.realm_of_window(global), || match found {
        Some(device) => {
            let interface = Interface::named("BluetoothDevice");
            let made = web.new_platform(interface, DeviceData(device));
            web.resolve_promise(prompt.promise, made.into());
        }
        None => {
            let message = "User cancelled the requestDevice() chooser.";
            let error = crate::error::new_exception(web, "NotFoundError", message);
            web.reject_promise(prompt.promise, error.into());
        }
    });
    web.checkpoint();
    true
}

/// The data of a `BluetoothDevice`: its address and name.
struct DeviceData((String, String));

unsafe impl gc::Trace for DeviceData {
    fn trace(&self, _: &mut gc::Marker) {}
}

/// `requestDevice(options)`: asks the user to choose a device.
fn request_device(web: &Web, this: Obj, _: &[Value]) -> Result {
    let promise = web.new_promise();
    let is_on = adapter().as_ref().is_some_and(|adapter| adapter.is_on);
    match data::<BluetoothData>(&this).filter(|_| is_on) {
        Some(own) => {
            static LAST: AtomicU32 = AtomicU32::new(0);
            own.prompts.borrow_mut().push(Prompt {
                number: LAST.fetch_add(1, Ordering::Relaxed) + 1,
                promise,
                is_told: false,
            });
        }
        None => {
            let message = "Bluetooth adapter not available.";
            let error = crate::error::new_exception(web, "NotFoundError", message);
            web.reject_promise(promise, error.into());
        }
    }
    Ok(promise.into())
}

/// The data of an `IdleDetector`.
#[derive(Default)]
struct DetectorData {
    /// Whether it watches.
    is_started: Cell<bool>,
}

unsafe impl gc::Trace for DetectorData {
    fn trace(&self, _: &mut gc::Marker) {}
}

/// Returns the list of the detectors of the document of the current window that
/// watch.
fn detectors(web: &Web, global: Obj) -> Option<Obj> {
    let document = web.scope_of(global)?.document();
    let wrapper = web.wrap(document).as_object()?;
    let kept = web.kept(wrapper, "idleDetectors", || Ok(web.new_array(&[])));
    kept.ok()?.as_object()
}

/// Changes what a tool says of the user and tells the detectors of a window.
pub fn set_idle(web: &Web, global: Obj, state: Option<(bool, bool)>) {
    IDLE.set(state);
    let Some(list) = detectors(web, global) else {
        return;
    };
    let watching: Vec<Obj> = list
        .dense()
        .iter()
        .filter_map(|value| value.as_object())
        .collect();
    web.in_realm(web.realm_of_window(global), || {
        for detector in web.hold(watching).iter().copied() {
            crate::event::fire(web, detector, "change", 0);
        }
    });
    web.checkpoint();
}

/// `start(options)`: begins to watch, if the page may.
fn start(web: &Web, this: Obj, args: &[Value]) -> Result {
    let threshold = match args[0].as_object() {
        Some(options) => web.get(options, web.key("threshold"))?.as_number(),
        None => None,
    };
    let global = web.realm().global;
    let error = if web.grant_state(global, "idle-detection") != "granted" {
        let message = "Idle detection permission denied";
        Some(crate::error::new_exception(web, "NotAllowedError", message).into())
    } else if threshold.is_some_and(|threshold| threshold < 60_000.0) {
        let message = "Minimum threshold is 1 minute.";
        let _ = web.fail(ErrorKind::Type, message);
        Some(web.take_exception())
    } else {
        None
    };
    if let Some(error) = error {
        return Ok(web.rejected(error).into());
    }
    let promise = web.resolved(Value::UNDEFINED);
    let own = data::<DetectorData>(&this).filter(|own| !own.is_started.replace(true));
    if own.is_some()
        && let Some(list) = detectors(web, global)
    {
        let next = list.dense().len();
        web.set(list, web.index_key(next as f64), this.into(), list.into())?;
        crate::event::fire(web, this, "change", 0);
    }
    Ok(promise.into())
}

/// Returns what a detector says of the user or the screen, or `null` before it
/// watches.
fn seen(web: &Web, this: Obj, names: [&str; 2], pick: fn((bool, bool)) -> bool) -> Value {
    let is_started = data::<DetectorData>(&this).is_some_and(|own| own.is_started.get());
    let state = IDLE.get().unwrap_or((true, true));
    match is_started {
        true => web.text(names[usize::from(!pick(state))]),
        false => Value::NULL,
    }
}

/// The data of `navigator.connection`.
struct ConnectionData;

unsafe impl gc::Trace for ConnectionData {
    fn trace(&self, _: &mut gc::Marker) {}
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "Navigator",
        &[call("bluetooth", |web, this, _| {
            web.kept(this, "bluetooth", || {
                let interface = Interface::named("Bluetooth");
                Ok(web.new_platform(interface, BluetoothData::default()))
            })
        })],
    ),
    (
        "Navigator",
        &[call("connection", |web, this, _| {
            web.kept(this, "connection", || {
                let interface = Interface::named("NetworkInformation");
                Ok(web.new_platform(interface, ConnectionData))
            })
        })],
    ),
    (
        "NetworkInformation",
        &[
            call("effectiveType", |web, _, _| {
                Ok(web.text(effective_type(network().0)))
            }),
            call("rtt", |_, _, _| Ok(network().0.into())),
            call("downlink", |_, _, _| Ok(network().1.into())),
            call("saveData", |_, _, _| Ok(Value::FALSE)),
        ],
    ),
    (
        "Bluetooth",
        &[
            call("getAvailability", |web, _, _| {
                let is_on = adapter().as_ref().is_some_and(|adapter| adapter.is_on);
                Ok(web.resolved(is_on.into()).into())
            }),
            call("requestDevice", request_device),
        ],
    ),
    (
        "BluetoothDevice",
        &[
            call("id", |web, this, _| {
                let own = data::<DeviceData>(&this);
                Ok(web.text(own.map_or("", |own| own.0.0.as_str())))
            }),
            call("name", |web, this, _| {
                let own = data::<DeviceData>(&this);
                Ok(web.text(own.map_or("", |own| own.0.1.as_str())))
            }),
        ],
    ),
    (
        "IdleDetector",
        &[
            call(NEW, |web, proto, _| {
                let interface = Interface::named("IdleDetector");
                let made = DetectorData::default();
                Ok(web.new_platform_with(proto, interface, made).into())
            }),
            call("userState", |web, this, _| {
                Ok(seen(web, this, ["active", "idle"], |state| state.0))
            }),
            call("screenState", |web, this, _| {
                Ok(seen(web, this, ["unlocked", "locked"], |state| state.1))
            }),
            call("start", start),
        ],
    ),
];
