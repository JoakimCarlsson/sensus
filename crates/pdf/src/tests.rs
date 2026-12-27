use crate::{Document, Link, Mark, Page, Part, Target, write};
use paint::{Matrix, Outline, Paint, Rect, Rule, Surface, add_rect};

/// Returns a surface with a red rectangle noted on it.
fn red_square() -> Surface {
    let mut surface = Surface::recording(100, 100);
    let mut outline = Outline::default();
    add_rect(&mut outline, &Rect::new(10.0, 10.0, 20.0, 20.0));
    let clip = surface.clip();
    let paint = Paint::color([255, 0, 0, 255]);
    surface.fill(&outline, &Matrix::IDENTITY, Rule::NonZero, &paint, &clip);
    surface
}

/// Returns a document of two pages with a link and an outline.
fn two_pages() -> Document {
    let page = || Page {
        width: 612.0,
        height: 792.0,
        parts: vec![Part {
            surface: red_square(),
            at: (0.0, 0.0),
            scale: 0.75,
        }],
        links: vec![Link {
            area: [0.0, 0.0, 10.0, 10.0],
            target: Target::Address("https://example.com/(a)".into()),
        }],
    };
    Document {
        title: "Title".into(),
        pages: vec![page(), page()],
        marks: vec![Mark {
            level: 1,
            title: "One".into(),
            page: 1,
            top: 20.0,
        }],
        language: Some("en".into()),
    }
}

#[test]
fn table_of_objects_points_at_them() {
    let out = write(&two_pages());
    let text = String::from_utf8_lossy(&out);
    assert!(out.starts_with(b"%PDF-1.7"));
    assert!(text.ends_with("%%EOF\n"));
    assert!(text.contains("/Count 2"));
    assert!(text.contains("/Outlines"));
    assert!(text.contains("\\(a\\)") || text.contains("(https://example.com/\\(a\\))"));
    let table = out
        .windows(5)
        .rposition(|at| at == b"\nxref")
        .expect("there is a table");
    let lines = std::str::from_utf8(&out[table + 1..]).expect("it is text");
    for (number, line) in lines.lines().skip(3).enumerate() {
        let Some(place) = line.strip_suffix(" 00000 n ") else {
            break;
        };
        let place: usize = place.parse().expect("it is a number");
        let start = format!("{} 0 obj", number + 1);
        assert!(out[place..].starts_with(start.as_bytes()), "{start}");
    }
}

#[test]
fn noted_surfaces_turn_into_the_same_pixels() {
    let mut noted = red_square();
    noted.rasterize();
    assert_eq!(noted.pixel(15, 15), [255, 0, 0, 255]);
    assert_eq!(noted.pixel(5, 5), [0; 4]);
}

#[test]
fn written_text_is_packed_and_the_language_is_said() {
    let out = write(&two_pages());
    let text = String::from_utf8_lossy(&out);
    assert!(text.contains("/Lang (en)") || text.contains("/Lang <"));
    assert!(text.contains("/FlateDecode"));
    assert!(text.contains("/Subtype /Link"));
}
