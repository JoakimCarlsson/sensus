//! Prints the area and length of the outlines of all glyphs: font, number,
//! then values of axes such as `wght=700`.

use font::{Data, Face, Segment, normalize};
use std::path::Path;
use std::sync::Arc;

/// Prints the sums of all coordinates of each glyph.
fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let data = Data::open(Path::new(&arguments[0])).expect("the file is there");
    let number = arguments[1].parse().expect("a number");
    let face = Face::new(Arc::new(data), number).expect("the file is a font");
    let values: Vec<([u8; 4], f32)> = arguments[2..]
        .iter()
        .filter_map(|text| {
            let (tag, value) = text.split_once('=')?;
            Some((tag.as_bytes().try_into().ok()?, value.parse().ok()?))
        })
        .collect();
    let mut places = normalize(&face.axes, face.avar(), &values);
    if values.is_empty() {
        places.clear();
    }
    for glyph in 0..face.glyphs {
        let outline = face.outline(glyph, &places);
        let (mut across, mut up, mut count) = (0.0, 0.0, 0);
        for segment in &outline.segments {
            let points = match *segment {
                Segment::Move(to) | Segment::Line(to) => vec![to],
                Segment::Quad(one, to) => vec![one, to],
                Segment::Cubic(one, two, to) => vec![one, two, to],
                Segment::Close => vec![],
            };
            count += points.len();
            for point in points {
                across += f64::from(point.x);
                up += f64::from(point.y);
            }
        }
        println!(
            "{glyph} {count} {across:.1} {up:.1} {:.1}",
            face.width(glyph, &places)
        );
    }
}
