//! What clients do in place of the user: the `Input` domain.

use crate::agent::{Agent, Session};
use crate::message::{Answer, Failure, fail, invalid, is_set, nothing, number, text, unknown};
use js::object::Obj;
use json::{Json, object};
use web::caret::Unit;
use web::input::{Act, Mouse, Nib};
use web::keys::Stroke;
use web::touch::Finger;

/// The operations a drag allows, as bits: copy, link and move.
fn mask_of(allowed: &str) -> u32 {
    match allowed {
        "none" => 0,
        "copy" => 1,
        "link" => 2,
        "copyLink" => 3,
        "move" => 16,
        "copyMove" => 17,
        "linkMove" => 18,
        _ => 19,
    }
}

/// Describes what is dragged.
pub fn show_drag(transfer: Obj) -> Json {
    let (allowed, _) = web::transfer::effects_of(&transfer);
    let items = web::transfer::texts_of(&transfer).into_iter();
    let items = items.map(|(kind, data)| object! { "mimeType": kind, "data": data });
    object! {
        "data": object! {
            "items": Json::Array(items.collect()),
            "dragOperationsMask": mask_of(allowed),
        },
    }
}

/// Returns the window a session uses.
fn window_of(agent: &Agent, session: &Session) -> Result<Obj, Failure> {
    match agent.window_at(session.place) {
        Some(window) => Ok(window),
        None => fail("Not attached to an active page"),
    }
}

/// Returns the keys that are held.
fn held(params: &Json) -> u8 {
    params.get("modifiers").as_i64().unwrap_or(0) as u8
}

/// Returns how a pen or finger touches the screen.
fn nib_of(params: &Json) -> Nib {
    let read = |name: &str| params.get(name).as_f64();
    let or_none = |name: &str| read(name).unwrap_or(0.0);
    let radii = read("radiusX").zip(read("radiusY"));
    Nib {
        is_pen: params.get("pointerType").as_str() == Some("pen"),
        size: radii.map(|(x, y)| (x * 2.0, y * 2.0)),
        pressure: read("force"),
        barrel: or_none("tangentialPressure"),
        tilt: (or_none("tiltX"), or_none("tiltY")),
        twist: or_none("twist"),
    }
}

/// Does what a client does with the mouse.
fn mouse(agent: &Agent, session: &Session, params: &Json) -> Answer {
    let window = window_of(agent, session)?;
    let (x, y) = (number(params, "x")?, number(params, "y")?);
    let button = match params.get("button").as_str() {
        Some("left") => 0,
        Some("middle") => 1,
        Some("right") => 2,
        Some("back") => 3,
        Some("forward") => 4,
        _ => -1,
    };
    let act = match text(params, "type")? {
        "mousePressed" => Act::Press,
        "mouseReleased" => Act::Release,
        "mouseMoved" => Act::Move,
        "mouseWheel" => {
            let read = |name: &str| params.get(name).as_f64().unwrap_or(0.0);
            let by = (read("deltaX"), read("deltaY"));
            agent.web().use_wheel(window, (x, y), by, held(params));
            return Ok(nothing());
        }
        kind => return invalid(format!("Unexpected event type '{kind}'")),
    };
    let clicks = params.get("clickCount").as_i64().unwrap_or(0);
    let is_free = params.get("buttons").as_i64().unwrap_or(0) == 0;
    let device = agent.web().device_for(Some(window));
    let is_outside = x < 0.0 || y < 0.0 || x >= device.width || y >= device.height;
    if matches!(act, Act::Move) && is_free && is_outside {
        return Ok(nothing());
    }
    let done = Mouse {
        act,
        x,
        y,
        button,
        clicks: u32::try_from(clicks).unwrap_or(0),
        held: held(params),
    };
    let hand = &agent.web().roots.hand;
    if let Some(buttons) = params.get("buttons").as_i64() {
        let bit = [1, 4, 2, 8, 16].get(usize::try_from(button).unwrap_or(9));
        let bit = bit.copied().unwrap_or(0);
        let buttons = buttons as u16;
        hand.buttons.set(match act {
            Act::Press => buttons & !bit,
            Act::Release => buttons | bit,
            Act::Move => buttons,
        });
    }
    hand.nib.set(nib_of(params));
    agent.web().use_mouse(window, &done);
    hand.nib.set(Nib::default());
    Ok(nothing())
}

/// Does what the commands for text of an editor are for.
fn run_editor(agent: &Agent, window: Obj, name: &str) {
    let web = agent.web();
    let Some((document, _)) = web.focus_in(window) else {
        return;
    };
    let base = name.strip_suffix(':').unwrap_or(name);
    let (base, extends) = match base.strip_suffix("AndModifySelection") {
        Some(base) => (base, true),
        None => (base, false),
    };
    let to = |forward: bool, unit: Unit| {
        web.move_caret(document, forward, unit, extends);
    };
    match base {
        "selectAll" => web.select_all(document),
        "copy" => {
            web.copy(document, false);
        }
        "cut" => {
            web.copy(document, true);
        }
        "paste" => {
            web.paste(document);
        }
        "undo" | "redo" => {
            web::editing::undo(web, document, base == "redo");
        }
        "moveLeft" | "moveBackward" => to(false, Unit::Letter),
        "moveRight" | "moveForward" => to(true, Unit::Letter),
        "moveUp" => to(false, Unit::Line),
        "moveDown" => to(true, Unit::Line),
        "moveWordLeft" | "moveWordBackward" => to(false, Unit::Word),
        "moveWordRight" | "moveWordForward" => to(true, Unit::Word),
        "moveToBeginningOfLine" | "moveToLeftEndOfLine" => to(false, Unit::Edge),
        "moveToEndOfLine" | "moveToRightEndOfLine" => to(true, Unit::Edge),
        "moveToBeginningOfDocument" => to(false, Unit::All),
        "moveToEndOfDocument" => to(true, Unit::All),
        "deleteBackward" => {
            web.erase(document, false, Unit::Letter);
        }
        "deleteForward" => {
            web.erase(document, true, Unit::Letter);
        }
        "deleteWordBackward" => {
            web.erase(document, false, Unit::Word);
        }
        "deleteWordForward" => {
            web.erase(document, true, Unit::Word);
        }
        "deleteToBeginningOfLine" => {
            web.erase(document, false, Unit::Edge);
        }
        "deleteToEndOfLine" => {
            web.erase(document, true, Unit::Edge);
        }
        _ => {}
    }
}

/// Does what a client does with the keyboard.
fn key(agent: &Agent, session: &Session, params: &Json) -> Answer {
    let window = window_of(agent, session)?;
    let read = |name: &str| params.get(name).as_str().unwrap_or("").to_owned();
    let count = |name: &str| {
        let given = params.get(name).as_i64().unwrap_or(0);
        u32::try_from(given).unwrap_or(0)
    };
    let mut stroke = Stroke {
        key: read("key"),
        code: read("code"),
        number: count("windowsVirtualKeyCode"),
        location: count("location"),
        text: read("text"),
        held: held(params),
        repeats: is_set(params, "autoRepeat"),
    };
    if is_set(params, "isKeypad") && stroke.location == 0 {
        stroke.location = 3;
    }
    let web = agent.web();
    match text(params, "type")? {
        "keyDown" | "rawKeyDown" => {
            let is_free = web.key_down(window, &stroke);
            if is_free {
                for command in params.get("commands").items() {
                    run_editor(agent, window, command.as_str().unwrap_or(""));
                }
                if !stroke.text.is_empty() {
                    web.key_text(window, &stroke);
                }
            }
        }
        "char" => web.key_text(window, &stroke),
        "keyUp" => web.key_up(window, &stroke),
        kind => return invalid(format!("Unexpected event type '{kind}'")),
    }
    Ok(nothing())
}

/// Does what a client does with fingers.
fn touch(agent: &Agent, session: &Session, params: &Json) -> Answer {
    let window = window_of(agent, session)?;
    let points = params.get("touchPoints").items().iter().enumerate();
    let fingers: Vec<Finger> = points
        .map(|(at, point)| Finger {
            id: point.get("id").as_i64().map_or(at as u32, |id| id as u32),
            x: point.get("x").as_f64().unwrap_or(0.0),
            y: point.get("y").as_f64().unwrap_or(0.0),
            nib: nib_of(point),
        })
        .collect();
    let (web, held) = (agent.web(), held(params));
    match text(params, "type")? {
        "touchStart" => web.touch_start(window, &fingers, held),
        "touchMove" => web.touch_move(window, &fingers, held),
        kind @ ("touchEnd" | "touchCancel") => {
            let lifted: Vec<u32> = fingers.iter().map(|finger| finger.id).collect();
            web.touch_end(window, &lifted, held, kind == "touchCancel");
        }
        kind => return invalid(format!("Unexpected event type '{kind}'")),
    }
    Ok(nothing())
}

/// Moves something a client drags.
fn drag(agent: &Agent, session: &Session, params: &Json) -> Answer {
    let window = window_of(agent, session)?;
    let at = (number(params, "x")?, number(params, "y")?);
    let (web, held) = (agent.web(), held(params));
    let data = params.get("data");
    let texts = data.get("items").items().iter().map(|item| {
        let read = |name: &str| item.get(name).as_str().unwrap_or("").to_owned();
        (read("mimeType"), read("data"))
    });
    let paths = data.get("files").items().iter();
    let paths: Vec<String> = paths
        .filter_map(|path| path.as_str().map(str::to_owned))
        .collect();
    let files = web.in_realm(web.realm_of_window(window), || {
        crate::nodes::read_files(agent, &paths)
    })?;
    web.bring(window, texts.collect(), files);
    match text(params, "type")? {
        "dragEnter" | "dragOver" => {
            web.drag_over(window, at, held);
        }
        "drop" => {
            web.drag_over(window, at, held);
            web.drop(window, at, held);
        }
        "dragCancel" => web.cancel_drag(),
        kind => return invalid(format!("Unexpected event type '{kind}'")),
    }
    Ok(nothing())
}

/// Runs a command.
pub fn run(agent: &Agent, session: &Session, name: &str, params: &Json) -> Answer {
    match name {
        "dispatchMouseEvent" => mouse(agent, session, params),
        "dispatchKeyEvent" => key(agent, session, params),
        "dispatchTouchEvent" => touch(agent, session, params),
        "dispatchDragEvent" => drag(agent, session, params),
        "insertText" => {
            let window = window_of(agent, session)?;
            agent.web().insert_text(window, text(params, "text")?);
            Ok(nothing())
        }
        "imeSetComposition" => {
            let window = window_of(agent, session)?;
            agent.web().insert_text(window, text(params, "text")?);
            Ok(nothing())
        }
        "synthesizeTapGesture" => {
            let window = window_of(agent, session)?;
            let finger = Finger {
                nib: Nib::default(),
                id: 0,
                x: number(params, "x")?,
                y: number(params, "y")?,
            };
            agent.web().touch_start(window, &[finger], 0);
            agent.web().touch_end(window, &[], 0, false);
            Ok(nothing())
        }
        "synthesizeScrollGesture" => {
            let window = window_of(agent, session)?;
            let at = (number(params, "x")?, number(params, "y")?);
            let read = |name: &str| params.get(name).as_f64().unwrap_or(0.0);
            let by = (-read("xDistance"), -read("yDistance"));
            agent.web().use_wheel(window, at, by, 0);
            Ok(nothing())
        }
        "setInterceptDrags" => {
            session.intercepts_drags.set(is_set(params, "enabled"));
            Ok(nothing())
        }
        "cancelDragging" => {
            agent.web().cancel_drag();
            Ok(nothing())
        }
        "setIgnoreInputEvents" => Ok(nothing()),
        _ => unknown(&format!("Input.{name}")),
    }
}
