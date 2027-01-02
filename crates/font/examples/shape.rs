//! Prints the glyphs of a text: font, text, script, language, `rtl` or
//! `ltr`, then values of axes such as `wght=700`.

use font::{Data, Face, Font, Request, normalize};
use std::path::Path;
use std::sync::Arc;

/// Shapes the text of the arguments.
fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let data = Data::open(Path::new(&arguments[0])).expect("the file is there");
    let face = Face::new(Arc::new(data), 0).expect("the file is a font");
    let text = &arguments[1];
    let script = text
        .chars()
        .map(unicode::script)
        .find(|script| !script.is_open())
        .unwrap_or(unicode::Script::COMMON);
    let values: Vec<([u8; 4], f32)> = arguments[4..]
        .iter()
        .filter_map(|text| {
            let (tag, value) = text.split_once('=')?;
            Some((tag.as_bytes().try_into().ok()?, value.parse().ok()?))
        })
        .collect();
    let places = normalize(&face.axes, face.avar(), &values);
    let font = Font::new(Arc::new(face), places);
    let request = Request {
        script,
        language: &arguments[2],
        is_reversed: arguments[3] == "rtl",
        is_vertical: arguments[3] == "ttb",
        joins: (false, false),
        features: &[],
    };
    let glyphs: Vec<String> = font
        .shape(text, &request)
        .iter()
        .map(|glyph| {
            let mut text = format!("{}={}", glyph.id, glyph.cluster);
            if glyph.x.round() != 0.0 || glyph.y.round() != 0.0 {
                text += &format!("@{},{}", glyph.x.round(), glyph.y.round());
            }
            text + &format!("+{}", glyph.advance.round())
        })
        .collect();
    println!("[{}]", glyphs.join("|"));
}
