//! Prints the fonts for families, then for characters, or unpacks a font with
//! `--unpack`.

use font::{Data, Face, System, Wish, unpack};
use std::sync::Arc;
use std::time::Instant;

/// Looks for the fonts of the arguments.
fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if arguments[0] == "--unpack" {
        let data = std::fs::read(&arguments[1]).expect("the file is there");
        let made = unpack(data).expect("the font is whole");
        Face::new(Arc::new(Data::Owned(made.clone())), 0).expect("it is a font");
        std::fs::write(&arguments[2], made).expect("the file can be written");
        return;
    }
    let start = Instant::now();
    let system = System::get();
    println!("{} fonts in {:?}", system.entries.len(), start.elapsed());
    for text in &arguments {
        let start = Instant::now();
        let mut chars = text.chars();
        let number = match (chars.next(), chars.next()) {
            (Some(c), None) => system.fallback(c, "", &Wish::default(), false),
            _ => system.choose(text, &Wish::default()),
        };
        let found = number.map(|number| &system.entries[number as usize]);
        let path = found.map(|entry| (&entry.path, entry.number, entry.traits));
        println!("{text}: {path:?} in {:?}", start.elapsed());
    }
}
