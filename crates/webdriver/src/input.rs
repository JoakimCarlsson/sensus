//! Input devices clients pretend to use: keyboards, mice, pens, fingers and
//! wheels.

use crate::failure::{Answer, Failure, fail, invalid};
use crate::keys::{Key, SHIFT, needs_shift, split};
use crate::session::Session;
use json::{Json, object};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use web::shared::lock;

/// How long two clicks may be apart to count as one after the other.
const CLICK_TIME: Duration = Duration::from_millis(500);
/// How far apart, in pixels, two clicks may be that are a double one.
const CLICK_SPACE: f64 = 2.0;
/// The time between the steps of a slow move.
const STEP: Duration = Duration::from_millis(16);

/// What a device is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// Nothing; it only waits.
    None,
    /// A keyboard.
    Key,
    /// A mouse.
    Mouse,
    /// A pen.
    Pen,
    /// A finger.
    Touch,
    /// A wheel.
    Wheel,
}

/// A device.
pub struct Source {
    /// Its name.
    id: String,
    /// What it is.
    kind: Kind,
    /// Its number among fingers.
    number: u32,
    /// Where it points to.
    at: (f64, f64),
    /// The buttons that are held.
    buttons: Vec<i64>,
    /// The keys that are held.
    keys: Vec<Key>,
    /// The last click of each button: the button, where, when and how many
    /// there were.
    clicks: Vec<(i64, (f64, f64), Instant, u32)>,
}

/// The devices of a window.
pub type Devices = Arc<Mutex<Desk>>;

/// The devices of a window and what must be let go.
#[derive(Default)]
pub struct Desk {
    /// The devices.
    sources: Vec<Source>,
    /// The actions that undo those that were done.
    undo: Vec<(String, Json)>,
}

/// A slow move or scroll that goes on.
struct Glide {
    /// The place of the device.
    source: usize,
    /// The action.
    action: Json,
    /// Where it began, or how far it scrolled.
    from: (f64, f64),
    /// Where it ends, or how far it scrolls.
    to: (f64, f64),
    /// Where the wheel is.
    spot: (f64, f64),
    /// How long it takes.
    time: Duration,
}

/// Sends what devices do to a page.
struct Hand<'s> {
    /// The session.
    session: &'s Session,
    /// The window or frame places are relative to.
    context: String,
    /// The window.
    window: String,
    /// The session of the browser.
    target: String,
    /// Whether places outside the window are refused.
    is_strict: bool,
    /// The answers to come.
    answers: Vec<Receiver<Answer>>,
}

/// Returns the name of a button.
fn button_name(button: Option<i64>) -> &'static str {
    match button {
        Some(0) => "left",
        Some(1) => "middle",
        Some(2) => "right",
        Some(3) => "back",
        Some(4) => "forward",
        _ => "none",
    }
}

/// Returns the key an action is about.
fn value_of(action: &Json) -> Key {
    Key::of(action.get("value").as_str().unwrap_or(""))
}

/// Returns how a pen leans to the sides, from its angles.
fn tilt(action: &Json) -> (f64, f64) {
    use std::f64::consts::{FRAC_PI_2, PI};
    let read = |name: &str, missing: f64| action.get(name).as_f64().unwrap_or(missing);
    let (height, around) = (read("altitudeAngle", FRAC_PI_2), read("azimuthAngle", 0.0));
    let (x, y) = if height == 0.0 {
        let side = |value: f64| {
            if value.abs() < 1e-9 {
                0.0
            } else {
                value.signum() * FRAC_PI_2
            }
        };
        (side(around.cos()), side(around.sin()))
    } else {
        let slope = height.tan();
        ((around.cos() / slope).atan(), (around.sin() / slope).atan())
    };
    ((x * 180.0 / PI).round(), (y * 180.0 / PI).round())
}

impl Source {
    /// Returns the buttons as bits.
    fn mask(&self) -> u32 {
        let bits = self.buttons.iter().map(|button| match button {
            0 => 1,
            1 => 4,
            2 => 2,
            3 => 8,
            4 => 16,
            _ => 0,
        });
        bits.sum()
    }
}

impl Desk {
    /// Lets the next click be a first one, as each command of classic WebDriver
    /// does.
    fn forget_clicks(&mut self) {
        for source in &mut self.sources {
            source.clicks.clear();
        }
    }

    /// Returns the place of a device, which is added if it is new.
    fn source(&mut self, id: &str, kind: Kind) -> Result<usize, Failure> {
        if let Some(at) = self.sources.iter().position(|source| source.id == id) {
            if self.sources[at].kind != kind {
                return invalid(format!("Input source {id} is another device"));
            }
            return Ok(at);
        }
        self.sources.push(Source {
            id: id.to_owned(),
            kind,
            number: self.sources.len() as u32 + 1,
            at: (0.0, 0.0),
            buttons: Vec::new(),
            keys: Vec::new(),
            clicks: Vec::new(),
        });
        Ok(self.sources.len() - 1)
    }

    /// Returns the keys that are held as bits.
    fn held(&self) -> u8 {
        let keys = self.sources.iter().flat_map(|source| &source.keys);
        keys.fold(0, |bits, key| bits | key.bit())
    }

    /// Describes the fingers on the screen but one.
    fn fingers(&self, but: Option<usize>) -> Json {
        let touches = self.sources.iter().enumerate().filter(|(at, source)| {
            source.kind == Kind::Touch && !source.buttons.is_empty() && Some(*at) != but
        });
        let touches = touches.map(|(_, source)| {
            object! { "x": source.at.0, "y": source.at.1, "id": source.number }
        });
        Json::Array(touches.collect())
    }
}

/// Adds the pressure and angles of an action to an event.
fn add_fields(params: &mut Json, action: &Json) {
    let (mut across, mut down) = tilt(action);
    if let Some(given) = action.get("tiltX").as_f64() {
        across = given;
    }
    if let Some(given) = action.get("tiltY").as_f64() {
        down = given;
    }
    params.set("tiltX", across);
    params.set("tiltY", down);
    for (name, own) in [
        ("force", "pressure"),
        ("tangentialPressure", "tangentialPressure"),
        ("twist", "twist"),
    ] {
        if !action.get(own).is_null() {
            params.set(name, action.get(own).clone());
        }
    }
    for (name, own) in [("radiusX", "width"), ("radiusY", "height")] {
        if let Some(size) = action.get(own).as_f64() {
            params.set(name, size / 2.0);
        }
    }
}

impl Hand<'_> {
    /// Sends an event.
    fn send(&mut self, method: &str, params: Json) {
        let answer = self
            .session
            .ask_page(&self.window, &self.target, method, params);
        self.answers.push(answer);
    }

    /// Waits until the page took all events. Returns whether it goes on, not
    /// asks the user something.
    fn settle(&mut self) -> Result<bool, Failure> {
        for answer in self.answers.drain(..) {
            match crate::wire::wait(&answer, None) {
                Err(failure) if failure.code == "unexpected alert open" => return Ok(false),
                Err(failure) if failure.code == "no such window" => return Ok(false),
                answer => answer.map(|_| ())?,
            }
        }
        Ok(true)
    }

    /// Returns where an action points to.
    fn spot(&self, action: &Json, from: (f64, f64)) -> Result<(f64, f64), Failure> {
        let read = |name: &str| action.get(name).as_f64().unwrap_or(0.0);
        let by = (read("x"), read("y"));
        let origin = action.get("origin");
        let place = match origin.as_str() {
            Some("pointer") if from == (0.0, 0.0) && !self.is_strict => {
                let offset = self.session.frame_offset(&self.context)?;
                (offset.0 + by.0, offset.1 + by.1)
            }
            Some("pointer") => (from.0 + by.0, from.1 + by.1),
            other => {
                let offset = self.session.frame_offset(&self.context)?;
                let base = match (other, origin) {
                    (None, Json::Object(_)) => self.center(origin)?,
                    _ => (0.0, 0.0),
                };
                (offset.0 + base.0 + by.0, offset.1 + base.1 + by.1)
            }
        };
        let size = match self.is_strict {
            true => self.session.window_size(&self.window)?,
            false => (f64::MAX, f64::MAX),
        };
        if place.0 < 0.0 || place.1 < 0.0 || place.0 > size.0 || place.1 > size.1 {
            let why = format!(
                "Cannot move beyond viewport (x: {}, y: {})",
                place.0, place.1
            );
            return fail("move target out of bounds", why);
        }
        Ok(place)
    }

    /// Returns the middle of an element.
    fn center(&self, origin: &Json) -> Result<(f64, f64), Failure> {
        let element = match origin.get("element") {
            Json::Null => origin.clone(),
            element => {
                let mut element = element.clone();
                element.set("type", "node");
                element
            }
        };
        let found = self.session.atom(&self.context, "center", vec![element]);
        let found = found.map_err(|failure| match failure.code {
            "no such node" => Failure::new("no such element", failure.message),
            _ => failure,
        })?;
        let read = |at: usize| found.items().get(at).and_then(Json::as_f64).unwrap_or(0.0);
        Ok((read(0), read(1)))
    }

    /// Presses or lets go of a key.
    fn key(&mut self, desk: &mut Desk, at: usize, key: Key, is_down: bool) {
        let source = &mut desk.sources[at];
        let known = source.keys.iter().position(|held| held.name == key.name);
        match (is_down, known) {
            (false, None) => return,
            (false, Some(place)) => {
                source.keys.remove(place);
            }
            (true, None) => source.keys.push(key.clone()),
            (true, Some(_)) => {}
        }
        let held = desk.held();
        let text = key.clone().shifted(held).text(held).filter(|_| is_down);
        let kind = match (is_down, &text) {
            (false, _) => "keyUp",
            (true, Some(_)) => "keyDown",
            (true, None) => "rawKeyDown",
        };
        let key = match key.name.chars().count() {
            1 if held & crate::keys::SHIFT != 0 && key.name.chars().all(char::is_alphabetic) => {
                key.shifted(held)
            }
            _ => key,
        };
        let mut params = object! {
            "type": kind,
            "key": key.name,
            "code": key.code,
            "windowsVirtualKeyCode": key.number,
            "location": u32::from(key.location),
            "isKeypad": key.location == 3,
            "autoRepeat": known.is_some() && is_down,
            "modifiers": u32::from(held),
        };
        if let Some(text) = text {
            params.set("text", text);
        }
        self.send("Input.dispatchKeyEvent", params);
    }

    /// Moves a device somewhere.
    fn move_to(&mut self, desk: &mut Desk, at: usize, to: (f64, f64), action: &Json) {
        let held = desk.held();
        let source = &mut desk.sources[at];
        if source.at == to {
            return;
        }
        source.at = to;
        let kind = source.kind;
        if kind == Kind::Touch {
            if !source.buttons.is_empty() {
                let mut finger = object! { "x": to.0, "y": to.1, "id": source.number };
                add_fields(&mut finger, action);
                let params = object! {
                    "type": "touchMove",
                    "touchPoints": Json::Array(vec![finger]),
                    "modifiers": u32::from(held),
                };
                self.send("Input.dispatchTouchEvent", params);
            }
            return;
        }
        if kind == Kind::Pen && source.buttons.is_empty() && !self.is_strict {
            return;
        }
        let mut params = object! {
            "type": "mouseMoved",
            "x": to.0,
            "y": to.1,
            "button": button_name(source.buttons.first().copied()),
            "buttons": source.mask(),
            "clickCount": 0,
            "modifiers": u32::from(held),
            "pointerType": if kind == Kind::Pen { "pen" } else { "mouse" },
        };
        add_fields(&mut params, action);
        self.send("Input.dispatchMouseEvent", params);
    }

    /// Presses or lets go of a button.
    fn button(&mut self, desk: &mut Desk, at: usize, action: &Json, is_down: bool) {
        let held = desk.held();
        let button = action.get("button").as_i64().unwrap_or(0);
        let source = &mut desk.sources[at];
        let known = source.buttons.iter().position(|held| *held == button);
        match (is_down, known) {
            (true, Some(_)) | (false, None) => return,
            (true, None) => source.buttons.push(button),
            (false, Some(place)) => {
                source.buttons.remove(place);
            }
        }
        let (x, y) = source.at;
        if source.kind == Kind::Touch {
            let mut finger = object! { "x": x, "y": y, "id": source.number };
            add_fields(&mut finger, action);
            let points = match is_down {
                true => Json::Array(vec![finger]),
                false => desk.fingers(Some(at)),
            };
            let params = object! {
                "type": if is_down { "touchStart" } else { "touchEnd" },
                "touchPoints": points,
                "modifiers": u32::from(held),
            };
            return self.send("Input.dispatchTouchEvent", params);
        }
        let last = source.clicks.iter().position(|(last, ..)| *last == button);
        if is_down {
            let last = last.map(|last| source.clicks.swap_remove(last));
            let count = match last {
                Some((_, (left, top), time, count))
                    if (left - x).abs() <= CLICK_SPACE
                        && (top - y).abs() <= CLICK_SPACE
                        && time.elapsed() < CLICK_TIME =>
                {
                    count + 1
                }
                _ => 1,
            };
            source.clicks.push((button, (x, y), Instant::now(), count));
        }
        let mut clicks = source.clicks.iter();
        let count = clicks
            .find(|(last, ..)| *last == button)
            .map_or(0, |(.., count)| *count);
        let mut params = object! {
            "type": if is_down { "mousePressed" } else { "mouseReleased" },
            "x": x,
            "y": y,
            "button": button_name(Some(button)),
            "buttons": source.mask(),
            "clickCount": count,
            "modifiers": u32::from(held),
            "pointerType": if source.kind == Kind::Pen { "pen" } else { "mouse" },
        };
        add_fields(&mut params, action);
        self.send("Input.dispatchMouseEvent", params);
    }

    /// Turns a wheel.
    fn scroll(&mut self, desk: &Desk, spot: (f64, f64), by: (f64, f64)) {
        let params = object! {
            "type": "mouseWheel",
            "x": spot.0,
            "y": spot.1,
            "deltaX": by.0,
            "deltaY": by.1,
            "modifiers": u32::from(desk.held()),
        };
        self.send("Input.dispatchMouseEvent", params);
    }

    /// Does what several devices do at the same time. Returns whether the page
    /// goes on after it.
    fn tick(&mut self, desk: &mut Desk, actions: &[(usize, Json)]) -> Result<bool, Failure> {
        let start = Instant::now();
        let time = |action: &Json| {
            let time = action.get("duration").as_f64().unwrap_or(0.0);
            Duration::from_millis(time.max(0.0) as u64)
        };
        let whole = actions.iter().map(|(_, action)| time(action)).max();
        let whole = whole.unwrap_or_default();
        let mut glides = Vec::new();
        for (at, action) in actions {
            let at = *at;
            let undo = |kind: &str| {
                let mut undo = action.clone();
                undo.set("type", kind);
                undo
            };
            match action.get("type").as_str().unwrap_or("") {
                "keyDown" => {
                    let undo = (desk.sources[at].id.clone(), undo("keyUp"));
                    desk.undo.push(undo);
                    self.key(desk, at, value_of(action), true);
                }
                "keyUp" => self.key(desk, at, value_of(action), false),
                "pointerDown" => {
                    let undo = (desk.sources[at].id.clone(), undo("pointerUp"));
                    desk.undo.push(undo);
                    self.button(desk, at, action, true);
                }
                "pointerUp" => self.button(desk, at, action, false),
                "pointerMove" => {
                    let from = desk.sources[at].at;
                    let to = self.spot(action, from)?;
                    let own = match action.get("duration").is_null() {
                        true => whole,
                        false => time(action),
                    };
                    let is_touch = desk.sources[at].kind == Kind::Touch;
                    if own.is_zero() || is_touch && self.is_strict {
                        self.move_to(desk, at, to, action);
                    } else {
                        glides.push(Glide {
                            source: at,
                            action: action.clone(),
                            from,
                            to,
                            spot: to,
                            time: own,
                        });
                    }
                }
                "scroll" => {
                    if action.get("origin").as_str() == Some("pointer") {
                        return invalid("\"pointer\" origin is invalid for scrolling.");
                    }
                    if self.is_strict && matches!(action.get("origin"), Json::Object(_)) {
                        let element = vec![action.get("origin").clone()];
                        self.session.atom(&self.context, "approach", element)?;
                    }
                    let spot = self.spot(action, (0.0, 0.0))?;
                    let read = |name: &str| action.get(name).as_f64().unwrap_or(0.0);
                    let by = (read("deltaX"), read("deltaY"));
                    let own = match action.get("duration").is_null() {
                        true => whole,
                        false => time(action),
                    };
                    if own.is_zero() {
                        self.scroll(desk, spot, by);
                    } else {
                        glides.push(Glide {
                            source: at,
                            action: action.clone(),
                            from: (0.0, 0.0),
                            to: by,
                            spot,
                            time: own,
                        });
                    }
                }
                _ => {}
            }
        }
        while !glides.is_empty() {
            if !self.settle()? {
                return Ok(false);
            }
            std::thread::sleep(STEP.min(whole));
            let passed = start.elapsed();
            for glide in &mut glides {
                let part = (passed.as_secs_f64() / glide.time.as_secs_f64()).min(1.0);
                let step = |from: f64, to: f64| match part < 1.0 {
                    true => (from + (to - from) * part).round(),
                    false => to,
                };
                if desk.sources[glide.source].kind == Kind::Wheel {
                    let now = (step(0.0, glide.to.0), step(0.0, glide.to.1));
                    let by = (now.0 - glide.from.0, now.1 - glide.from.1);
                    if by != (0.0, 0.0) {
                        self.scroll(desk, glide.spot, by);
                    }
                    glide.from = now;
                } else {
                    let to = (
                        step(glide.from.0, glide.to.0),
                        step(glide.from.1, glide.to.1),
                    );
                    self.move_to(desk, glide.source, to, &glide.action);
                }
            }
            glides.retain(|glide| passed < glide.time);
        }
        let goes_on = self.settle()?;
        if let Some(left) = whole.checked_sub(start.elapsed()).filter(|_| goes_on) {
            std::thread::sleep(left);
        }
        Ok(goes_on)
    }
}

/// Returns the devices of the window around a context and a hand for them.
fn prepare<'s>(
    session: &'s Session,
    context: &str,
    is_strict: bool,
) -> Result<(Hand<'s>, Devices), Failure> {
    let mut state = session.state();
    let target = state.context(context)?.target.clone();
    let window = state.top_of(context).unwrap_or(context).to_owned();
    let devices = Arc::clone(state.inputs.entry(window.clone()).or_default());
    let hand = Hand {
        session,
        context: context.to_owned(),
        window,
        target,
        is_strict,
        answers: Vec::new(),
    };
    Ok((hand, devices))
}

/// Does what lists of actions say, which begin at the same time.
///
/// # Errors
///
/// Fails when a list makes no sense or a place cannot be reached.
pub fn perform(
    session: &Session,
    context: &str,
    lists: &Json,
    is_strict: bool,
) -> Result<(), Failure> {
    let (mut hand, devices) = prepare(session, context, is_strict)?;
    let mut desk = lock(&devices);
    if is_strict {
        desk.forget_clicks();
    }
    let mut ticks: Vec<Vec<(usize, Json)>> = Vec::new();
    for list in lists.items() {
        let pointer = list.get("parameters").get("pointerType").as_str();
        let kind = match (list.get("type").as_str(), pointer) {
            (Some("key"), _) => Kind::Key,
            (Some("pointer"), Some("pen")) => Kind::Pen,
            (Some("pointer"), Some("touch")) => Kind::Touch,
            (Some("pointer"), _) => Kind::Mouse,
            (Some("wheel"), _) => Kind::Wheel,
            _ => Kind::None,
        };
        let source = desk.source(list.get("id").as_str().unwrap_or(""), kind)?;
        for (at, action) in list.get("actions").items().iter().enumerate() {
            if let Some(value) = action.get("value").as_str()
                && split(value).len() != 1
            {
                return invalid(format!("Invalid key value: {value}"));
            }
            if ticks.len() == at {
                ticks.push(Vec::new());
            }
            ticks[at].push((source, action.clone()));
        }
    }
    for tick in &ticks {
        if !hand.tick(&mut desk, tick)? {
            if !is_strict && session.state().context(context).is_err() {
                return fail("no such frame", format!("Context {context} not found"));
            }
            break;
        }
    }
    Ok(())
}

/// Clicks somewhere in a frame with a mouse of its own.
///
/// # Errors
///
/// Fails when the frame is gone.
pub fn click(session: &Session, context: &str, place: (f64, f64)) -> Result<(), Failure> {
    let (mut hand, _) = prepare(session, context, false)?;
    let mut desk = Desk::default();
    let at = desk.source("mouse", Kind::Mouse)?;
    let action = |kind: &str| {
        let action = object! { "type": kind, "button": 0, "x": place.0, "y": place.1 };
        (at, action)
    };
    let steps = ["pointerMove", "pointerDown", "pointerUp"].map(action);
    hand.tick(&mut desk, &steps).map(|_| ())
}

/// Types a text into what has the focus. Keys like Shift are held until they are
/// named again or the text ends.
///
/// # Errors
///
/// Fails when the context is gone.
pub fn type_text(session: &Session, context: &str, text: &str) -> Result<(), Failure> {
    let (mut hand, _) = prepare(session, context, false)?;
    let mut desk = Desk::default();
    let at = desk.source("keyboard", Kind::Key)?;
    let let_go = |hand: &mut Hand, desk: &mut Desk| {
        for key in desk.sources[at].keys.clone().into_iter().rev() {
            hand.key(desk, at, key, false);
        }
    };
    for part in split(text) {
        let key = Key::of(&part);
        if part == "\u{E000}" {
            let_go(&mut hand, &mut desk);
        } else if key.bit() != 0 {
            let is_down = desk.held() & key.bit() == 0;
            hand.key(&mut desk, at, key, is_down);
        } else {
            let mut letters = part.chars();
            let is_upper = letters.next().is_some_and(needs_shift) && letters.next().is_none();
            let shifts = is_upper && desk.held() & SHIFT == 0;
            if shifts {
                hand.key(&mut desk, at, Key::of("\u{E008}"), true);
            }
            hand.key(&mut desk, at, key.clone(), true);
            hand.key(&mut desk, at, key, false);
            if shifts {
                hand.key(&mut desk, at, Key::of("\u{E008}"), false);
            }
        }
        if !hand.settle()? {
            return Ok(());
        }
    }
    let_go(&mut hand, &mut desk);
    hand.settle().map(|_| ())
}

/// Lets go of everything that is held.
///
/// # Errors
///
/// Fails when the context is gone.
pub fn release(session: &Session, context: &str) -> Result<(), Failure> {
    let (mut hand, devices) = prepare(session, context, false)?;
    let mut desk = lock(&devices);
    let undo = std::mem::take(&mut desk.undo);
    for (id, action) in undo.into_iter().rev() {
        if let Some(at) = desk.sources.iter().position(|source| source.id == id)
            && !hand.tick(&mut desk, &[(at, action)])?
        {
            break;
        }
    }
    drop(desk);
    session.state().inputs.remove(&hand.window);
    Ok(())
}
