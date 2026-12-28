//! Pictures of pages and their size.

use crate::agent::{Agent, Session};
use crate::message::{Answer, fail, is_set};
use json::{Json, object};
use net::websocket::to_base64;
use web::shot::Shot;

/// The largest side of a picture in pixels.
const MOST_PIXELS: f64 = 16_384.0;

/// Describes how large a page is and what of it is seen.
pub fn metrics(agent: &Agent, session: &Session) -> Answer {
    let document = agent.document_of(session)?;
    let web = agent.web();
    let window = agent.window_at(session.place);
    let device = web.device_for(window);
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
        "scale": 1, "zoom": 1,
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
    web.run_frame();
    let device = web.device_for(agent.window_at(session.place));
    let scroll = web.scrolled(document);
    let clip = params.get("clip");
    let read = |name: &str, missing: f64| clip.get(name).as_f64().unwrap_or(missing);
    let (area, scale) = if clip.is_null() {
        let (width, height) = match is_set(params, "captureBeyondViewport") {
            true => web.content_size(document),
            false => (device.width, device.height),
        };
        ([0.0, 0.0, width, height], 1.0)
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
        return fail("Unable to capture screenshot");
    }
    let most = MOST_PIXELS / area[2].max(area[3]);
    let shot = Shot {
        area,
        scale: scale.min(most),
        base: agent.pretence.borrow().base.unwrap_or([255; 4]),
    };
    let Some(surface) = web.shoot(document, &shot) else {
        return fail("Unable to capture screenshot");
    };
    let bitmap = surface.into_bitmap();
    let bytes = match params.get("format").as_str() {
        Some("jpeg") => {
            let quality = params.get("quality").as_i64().unwrap_or(80);
            image::write_jpeg(&bitmap, quality.clamp(0, 100) as u8)
        }
        Some("webp") => image::write_webp(&bitmap),
        _ => image::write_png(&bitmap),
    };
    Ok(object! { "data": to_base64(&bytes) })
}
