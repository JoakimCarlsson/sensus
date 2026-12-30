//! Pictures of pages and their size.

use crate::agent::{Agent, Session};
use crate::message::{Answer, fail, is_set, wall_time};
use json::{Json, object};
use net::websocket::to_base64;
use std::rc::Rc;
use std::time::{Duration, Instant};
use web::shot::Shot;

/// The largest side of a picture in pixels.
const MOST_PIXELS: f64 = 16_384.0;

/// The time between two looks at a page that changes.
const CAST_STEP: Duration = Duration::from_millis(40);

/// The most frames a client may have not acknowledged.
const MOST_UNACKNOWLEDGED: u32 = 2;

/// A stream of pictures of a page a client asked for.
pub struct Cast {
    /// Whether the pictures are JPEG and not PNG.
    is_jpeg: bool,
    /// The quality of JPEG pictures.
    quality: u8,
    /// The largest width and height of a picture.
    most: (f64, f64),
    /// How many frames were sent.
    sent: u32,
    /// How many of them were not acknowledged.
    open: u32,
    /// When the page was looked at last.
    looked: Option<Instant>,
    /// The pixels of the last frame.
    last: Vec<image::Pixel>,
}

/// Begins to send pictures of the page of a session.
pub fn start(session: &Session, params: &Json) {
    let most = |name: &str| {
        let given = params.get(name).as_f64().filter(|size| *size > 0.0);
        given.unwrap_or(MOST_PIXELS)
    };
    let quality = params.get("quality").as_i64().unwrap_or(80);
    session.cast.replace(Some(Cast {
        is_jpeg: params.get("format").as_str() == Some("jpeg"),
        quality: quality.clamp(0, 100) as u8,
        most: (most("maxWidth"), most("maxHeight")),
        sent: 0,
        open: 0,
        looked: None,
        last: Vec::new(),
    }));
}

/// Notes that a client got a frame.
pub fn acknowledge(session: &Session) {
    if let Some(cast) = session.cast.borrow_mut().as_mut() {
        cast.open = cast.open.saturating_sub(1);
    }
}

/// Sends the frames that are due. Returns how long the page may wait, which is
/// at most `wait`.
pub fn cast(agent: &Agent, wait: Duration) -> Duration {
    let sessions: Vec<Rc<Session>> = agent.sessions.borrow().clone();
    let mut wait = wait;
    for session in sessions {
        let mut own = session.cast.borrow_mut();
        let Some(cast) = own.as_mut() else { continue };
        if cast.open >= MOST_UNACKNOWLEDGED {
            continue;
        }
        let passed = cast.looked.map_or(CAST_STEP, |looked| looked.elapsed());
        if passed < CAST_STEP {
            wait = wait.min(CAST_STEP - passed);
            continue;
        }
        wait = wait.min(CAST_STEP);
        cast.looked = Some(Instant::now());
        if let Some(frame) = frame(agent, &session, cast) {
            session.send("Page.screencastFrame", frame);
        }
    }
    wait
}

/// Takes the next frame of a stream, if the page looks different by now.
fn frame(agent: &Agent, session: &Session, cast: &mut Cast) -> Option<Json> {
    let document = agent.document_of(session).ok()?;
    let web = agent.web();
    let device = web.device_for(agent.window_at(session.place));
    if device.width <= 0.0 || device.height <= 0.0 {
        return None;
    }
    let (width, height) = seen_size(agent, session);
    let fitting = (cast.most.0 / width).min(cast.most.1 / height);
    let shot = Shot {
        area: [0.0, 0.0, device.width, device.height],
        scale: fitting.min(device.ratio) * width / device.width,
        base: agent.pretence.borrow().base.unwrap_or([255; 4]),
    };
    let bitmap = web.shoot(document, &shot)?.to_bitmap();
    if bitmap.pixels == cast.last {
        return None;
    }
    let bytes = if cast.is_jpeg {
        image::write_jpeg(&bitmap, cast.quality, false)
    } else {
        image::write_png(&bitmap)
    };
    cast.last = bitmap.pixels;
    cast.sent += 1;
    cast.open += 1;
    let scroll = web.scrolled(document);
    Some(object! {
        "data": to_base64(&bytes),
        "metadata": object! {
            "offsetTop": 0,
            "pageScaleFactor": width / device.width,
            "deviceWidth": width,
            "deviceHeight": height,
            "scrollOffsetX": scroll.0,
            "scrollOffsetY": scroll.1,
            "timestamp": wall_time(),
        },
        "sessionId": cast.sent,
    })
}

/// Lays out a new document, so that what only its looks name is loaded.
pub fn draw_once(agent: &Agent, window: js::object::Obj) {
    let web = agent.web();
    if let Some(scope) = web.scope_of(window) {
        let _ = web.view_of(scope.document());
    }
}

/// Returns the size of the window of a session on the screen, which is smaller
/// than that of its layout on a mobile device that shows a wide page.
fn seen_size(agent: &Agent, session: &Session) -> (f64, f64) {
    let web = agent.web();
    let device = web.device_for(agent.window_at(session.place));
    if device.is_mobile && agent.top_of(session.place) == session.place {
        let own = web.device.get();
        (own.width, own.height)
    } else {
        (device.width, device.height)
    }
}

/// Describes how large a page is and what of it is seen.
pub fn metrics(agent: &Agent, session: &Session) -> Answer {
    let document = agent.document_of(session)?;
    let web = agent.web();
    let window = agent.window_at(session.place);
    let device = web.device_for(window);
    let scale = seen_size(agent, session).0 / device.width.max(1.0);
    let scroll = web.scrolled(document);
    let (width, height) = web.content_size(document);
    let port = object! {
        "pageX": scroll.0, "pageY": scroll.1,
        "clientWidth": device.width, "clientHeight": device.height,
    };
    let seen = object! {
        "offsetX": 0, "offsetY": 0,
        "pageX": scroll.0, "pageY": scroll.1,
        "clientWidth": device.width, "clientHeight": device.height,
        "scale": scale, "zoom": 1,
    };
    let whole = object! { "x": 0, "y": 0, "width": width, "height": height };
    Ok(object! {
        "layoutViewport": port.clone(),
        "visualViewport": seen.clone(),
        "contentSize": whole.clone(),
        "cssLayoutViewport": port,
        "cssVisualViewport": seen,
        "cssContentSize": whole,
    })
}

/// Takes a picture of a page.
pub fn screenshot(agent: &Agent, session: &Session, params: &Json) -> Answer {
    let document = agent.document_of(session)?;
    let web = agent.web();
    let is_beyond = is_set(params, "captureBeyondViewport");
    web.shows_all.set(is_beyond);
    web.run_frame();
    let device = web.device_for(agent.window_at(session.place));
    let scroll = web.scrolled(document);
    let clip = params.get("clip");
    let read = |name: &str, missing: f64| clip.get(name).as_f64().unwrap_or(missing);
    let (area, scale) = if clip.is_null() {
        let (size, scale) = match is_beyond {
            true => (web.content_size(document), 1.0),
            false => {
                let scale = seen_size(agent, session).0 / device.width.max(1.0);
                ((device.width, device.height), scale)
            }
        };
        ([0.0, 0.0, size.0, size.1], scale)
    } else {
        let area = [
            read("x", 0.0) - scroll.0,
            read("y", 0.0) - scroll.1,
            read("width", device.width).floor(),
            read("height", device.height).floor(),
        ];
        (area, read("scale", 1.0))
    };
    let scale = scale * device.ratio;
    if area[2] <= 0.0 || area[3] <= 0.0 {
        web.shows_all.set(false);
        return fail("Unable to capture screenshot");
    }
    let most = MOST_PIXELS / area[2].max(area[3]);
    let shot = Shot {
        area,
        scale: scale.min(most),
        base: agent.pretence.borrow().base.unwrap_or([255; 4]),
    };
    let shot = web.shoot(document, &shot);
    web.shows_all.set(false);
    let Some(mut surface) = shot else {
        return fail("Unable to capture screenshot");
    };
    surface.see_as(&agent.pretence.borrow().vision);
    let bitmap = surface.into_bitmap();
    let bytes = match params.get("format").as_str() {
        Some("jpeg") => {
            let quality = params.get("quality").as_i64().unwrap_or(80);
            image::write_jpeg(&bitmap, quality.clamp(0, 100) as u8, false)
        }
        Some("webp") => {
            let quality = params.get("quality").as_i64();
            let quality = quality.filter(|quality| *quality < 100);
            image::write_webp(&bitmap, quality.map(|quality| quality.max(0) as u8))
        }
        _ => image::write_png(&bitmap),
    };
    Ok(object! { "data": to_base64(&bytes) })
}
