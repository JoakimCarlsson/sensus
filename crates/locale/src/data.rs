//! The texts made by `tools/locales.mjs`.

use crate::tag::Tag;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::OnceLock;

/// The file, which the tool describes.
static FILE: &[u8] = include_bytes!("locales.bin");

/// The number of tables to keep for the next use.
const KEPT: usize = 24;

/// Reads four bytes as a number.
fn number(at: usize) -> usize {
    let bytes = [FILE[at], FILE[at + 1], FILE[at + 2], FILE[at + 3]];
    u32::from_le_bytes(bytes) as usize
}

/// Returns the names of all texts with the places where they are described.
fn index() -> &'static HashMap<&'static str, usize> {
    static INDEX: OnceLock<HashMap<&'static str, usize>> = OnceLock::new();
    INDEX.get_or_init(|| {
        let count = number(0);
        let mut found = HashMap::with_capacity(count);
        let mut at = 4;
        for _ in 0..count {
            let end = at + 1 + usize::from(FILE[at]);
            let name = std::str::from_utf8(&FILE[at + 1..end]).unwrap_or_default();
            found.insert(name, end);
            at = end + 12;
        }
        found
    })
}

/// Unpacks a text, which is empty if there is none with the name.
pub fn text(name: &str) -> String {
    let Some(at) = index().get(name) else {
        return String::new();
    };
    let (start, length, size) = (number(*at), number(at + 4), number(at + 8));
    let bytes = compress::brotli(&FILE[start..start + length], size);
    String::from_utf8(bytes.unwrap_or_default()).unwrap_or_default()
}

/// Returns a text that all languages share, unpacked once.
pub fn shared(name: &'static str) -> &'static str {
    static TEXTS: OnceLock<std::sync::Mutex<HashMap<&'static str, &'static str>>> = OnceLock::new();
    let texts = TEXTS.get_or_init(Default::default);
    let mut texts = texts.lock().unwrap_or_else(|error| error.into_inner());
    texts
        .entry(name)
        .or_insert_with(|| Box::leak(text(name).into_boxed_str()))
}

/// Returns the rest of the line of a text that starts with a key and a tab.
pub fn find(name: &'static str, key: &str) -> Option<&'static str> {
    shared(name)
        .lines()
        .find_map(|line| line.strip_prefix(key)?.strip_prefix('\t'))
}

/// The names of the values of a section, in order.
struct Keys {
    /// The names, one per line.
    text: String,
    /// Where each starts and ends.
    places: Vec<(u32, u32)>,
}

/// The values of a section for a language.
pub struct Table {
    /// The names.
    keys: Rc<Keys>,
    /// The texts with values.
    texts: Vec<String>,
    /// The text of each value, where it starts and where it ends.
    values: Vec<(u8, u32, u32)>,
}

thread_local! {
    /// The tables used last.
    static TABLES: RefCell<Vec<(&'static str, String, Rc<Table>)>> = const { RefCell::new(Vec::new()) };
}

impl Table {
    /// Returns the values of a section for the data of a tag, as
    /// [`crate::negotiate::folder`] returns it.
    pub fn load(section: &'static str, folder: &str) -> Rc<Table> {
        let known = TABLES.with_borrow_mut(|tables| {
            let at = tables
                .iter()
                .position(|(own, tag, _)| *own == section && tag == folder)?;
            let found = tables.remove(at);
            let table = found.2.clone();
            tables.push(found);
            Some(table)
        });
        if let Some(table) = known {
            return table;
        }
        let table = Rc::new(Table::read(section, folder));
        TABLES.with_borrow_mut(|tables| {
            if tables.len() == KEPT {
                tables.remove(0);
            }
            tables.push((section, folder.to_owned(), table.clone()));
        });
        table
    }

    /// Reads the values of a section.
    fn read(section: &str, folder: &str) -> Table {
        let keys = text(section);
        let mut places = Vec::new();
        let mut at = 0;
        for line in keys.split('\n') {
            places.push((at, at + line.len() as u32));
            at += line.len() as u32 + 1;
        }
        let mut table = Table {
            values: vec![(0, 0, 0); places.len()],
            keys: Rc::new(Keys { text: keys, places }),
            texts: Vec::new(),
        };
        let language = folder.split('-').next().unwrap_or_default();
        table.add(text(&format!("{section}/und")), None);
        table.add(text(&format!("{section}/{language}")), None);
        if folder.len() > language.len() {
            table.add(text(&format!("{section}/{language}+")), Some(folder));
        }
        table
    }

    /// Takes over values of a text, or only of the part for a tag.
    fn add(&mut self, text: String, tag: Option<&str>) {
        let number = self.texts.len() as u8;
        let (mut at, mut start) = (0, 0);
        let mut is_wanted = tag.is_none();
        for line in text.split('\n') {
            let end = start + line.len();
            match line.split_once('\t') {
                Some(("", name)) => {
                    is_wanted = tag == Some(name);
                    at = 0;
                }
                Some((step, _)) if is_wanted => {
                    at += step.parse::<usize>().unwrap_or(0);
                    let from = start + step.len() + 1;
                    self.values[at] = (number, from as u32, end as u32);
                }
                _ => {}
            }
            start = end + 1;
        }
        self.texts.push(text);
    }

    /// Returns the name at a place.
    fn key(&self, at: usize) -> &str {
        let (start, end) = self.keys.places[at];
        &self.keys.text[start as usize..end as usize]
    }

    /// Returns the value at a place.
    fn value(&self, at: usize) -> Option<&str> {
        let (text, start, end) = self.values[at];
        (start < end).then(|| &self.texts[usize::from(text)][start as usize..end as usize])
    }

    /// Returns the place of a name or of the first one after it.
    fn place(&self, key: &str) -> usize {
        let places = &self.keys.places;
        places.partition_point(|(start, end)| &self.keys.text[*start as usize..*end as usize] < key)
    }

    /// Returns a value.
    pub fn get(&self, key: &str) -> Option<&str> {
        let at = self.place(key);
        (at < self.values.len() && self.key(at) == key).then(|| self.value(at))?
    }

    /// Returns the values whose names start with a text, without that text.
    pub fn under<'t>(&'t self, prefix: &'t str) -> impl Iterator<Item = (&'t str, &'t str)> + 't {
        (self.place(prefix)..self.values.len())
            .map_while(move |at| Some((at, self.key(at).strip_prefix(prefix)?)))
            .filter_map(|(at, name)| Some((name, self.value(at)?)))
    }
}

/// Returns the likely language, script and region for what is known.
pub fn likely(known: &str) -> Option<Tag> {
    static LIKELY: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    let all = LIKELY.get_or_init(|| {
        let lines = shared("likely").lines();
        lines.filter_map(|line| line.split_once('\t')).collect()
    });
    all.get(known).and_then(|full| Tag::parse(full))
}
