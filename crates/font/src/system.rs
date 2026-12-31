//! The fonts of the system.

use crate::choice::{Slant, Traits, Wish, choose};
use crate::data::Data;
use crate::face::{Face, count};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::UNIX_EPOCH;
use unicode::Script;

/// What starts the file that keeps what is known of fonts.
const MARK: &[u8; 8] = b"sensusf1";
/// How many bytes tell which blocks of 256 characters a font has.
const BLOCKS: usize = 64;

/// A font of the system.
#[derive(Clone, PartialEq, Debug)]
pub struct Entry {
    /// Its file.
    pub path: PathBuf,
    /// Its number in the file.
    pub number: u32,
    /// The names of its family in small letters.
    pub families: Vec<String>,
    /// Its own names in small letters.
    pub names: Vec<String>,
    /// What it offers.
    pub traits: Traits,
    /// Which blocks of characters it has some of.
    blocks: [u8; BLOCKS],
    /// Whether it has colours.
    has_colors: bool,
}

/// The fonts of the system.
#[derive(Debug, Default)]
pub struct System {
    /// All fonts.
    pub entries: Vec<Entry>,
    /// The fonts of each family.
    families: HashMap<String, Vec<u32>>,
    /// The fonts that were opened.
    faces: Mutex<HashMap<u32, Option<Arc<Face>>>>,
    /// The fonts that were found for characters no wanted font has.
    found: Mutex<HashMap<(char, bool, u32, bool), Option<u32>>>,
}

/// Families that look like others, with those others.
const ALIKE: &[(&str, &[&str])] = &[
    (
        "serif",
        &[
            "times new roman",
            "liberation serif",
            "tinos",
            "noto serif",
            "dejavu serif",
        ],
    ),
    (
        "sans-serif",
        &[
            "arial",
            "liberation sans",
            "arimo",
            "noto sans",
            "dejavu sans",
        ],
    ),
    (
        "system-ui",
        &["noto sans", "dejavu sans", "liberation sans", "arial"],
    ),
    (
        "ui-serif",
        &["noto serif", "dejavu serif", "liberation serif"],
    ),
    (
        "ui-sans-serif",
        &["noto sans", "dejavu sans", "liberation sans"],
    ),
    (
        "ui-monospace",
        &["noto sans mono", "dejavu sans mono", "liberation mono"],
    ),
    (
        "ui-rounded",
        &["noto sans", "dejavu sans", "liberation sans"],
    ),
    (
        "monospace",
        &[
            "noto sans mono",
            "dejavu sans mono",
            "liberation mono",
            "courier new",
        ],
    ),
    (
        "cursive",
        &[
            "comic neue",
            "comic sans ms",
            "noto sans",
            "dejavu sans",
            "liberation sans",
        ],
    ),
    (
        "fantasy",
        &["impact", "noto sans", "dejavu sans", "liberation sans"],
    ),
    (
        "math",
        &[
            "stix two math",
            "dejavu math tex gyre",
            "noto sans math",
            "dejavu serif",
        ],
    ),
    ("emoji", &["noto color emoji", "twemoji", "noto emoji"]),
    ("fangsong", &["noto serif cjk sc", "noto serif sc"]),
    ("arial", &["liberation sans", "arimo"]),
    ("helvetica", &["liberation sans", "arimo", "arial"]),
    ("arial narrow", &["liberation sans narrow"]),
    ("times new roman", &["liberation serif", "tinos"]),
    ("times", &["liberation serif", "tinos", "times new roman"]),
    ("courier new", &["liberation mono", "cousine"]),
    ("courier", &["liberation mono", "cousine", "courier new"]),
    ("cambria", &["caladea"]),
    ("calibri", &["carlito"]),
    ("georgia", &["gelasio"]),
];

/// Families every system of a kind has, tried before those above.
#[cfg(windows)]
const OWN: &[(&str, &[&str])] = &[
    ("system-ui", &["segoe ui"]),
    ("ui-serif", &["times new roman"]),
    ("ui-sans-serif", &["segoe ui"]),
    ("ui-monospace", &["consolas"]),
    ("ui-rounded", &["segoe ui"]),
    ("monospace", &["consolas"]),
    ("cursive", &["comic sans ms"]),
    ("math", &["cambria math"]),
    ("emoji", &["segoe ui emoji"]),
    ("fangsong", &["fangsong", "simsun"]),
    ("helvetica", &["arial"]),
    ("times", &["times new roman"]),
    ("courier", &["courier new"]),
];
/// Families every system of a kind has, tried before those above.
#[cfg(target_os = "macos")]
const OWN: &[(&str, &[&str])] = &[
    ("serif", &["times"]),
    ("sans-serif", &["helvetica"]),
    ("system-ui", &[".sf ns", "system font", "helvetica neue"]),
    ("ui-serif", &[".new york", "new york", "times"]),
    (
        "ui-sans-serif",
        &[".sf ns", "system font", "helvetica neue"],
    ),
    ("ui-monospace", &[".sf ns mono", "menlo"]),
    ("ui-rounded", &[".sf ns rounded", "helvetica neue"]),
    (
        "-apple-system",
        &[".sf ns", "system font", "helvetica neue"],
    ),
    (
        "blinkmacsystemfont",
        &[".sf ns", "system font", "helvetica neue"],
    ),
    ("monospace", &["menlo"]),
    ("cursive", &["apple chancery"]),
    ("fantasy", &["papyrus"]),
    ("emoji", &["apple color emoji"]),
    ("fangsong", &["stfangsong"]),
];
/// Families every system of a kind has, of which there are none here.
#[cfg(not(any(windows, target_os = "macos")))]
const OWN: &[(&str, &[&str])] = &[];

/// Families with ideographs every system of a kind has, for Korean, Japanese,
/// Chinese in Hong Kong and Taiwan, and other Chinese.
const EAST_ASIAN: [&str; 5] = if cfg!(windows) {
    [
        "malgun gothic",
        "yu gothic",
        "microsoft jhenghei",
        "microsoft jhenghei",
        "microsoft yahei",
    ]
} else if cfg!(target_os = "macos") {
    [
        "apple sd gothic neo",
        "hiragino sans",
        "pingfang hk",
        "pingfang tc",
        "pingfang sc",
    ]
} else {
    [
        "noto sans cjk kr",
        "noto sans cjk jp",
        "noto sans cjk hk",
        "noto sans cjk tc",
        "noto sans cjk sc",
    ]
};

/// Families every system of a kind has for characters of a script, tried before
/// those below.
const OWN_FOR_SCRIPTS: &[(&str, &str)] = if cfg!(windows) {
    &[
        ("Arab", "segoe ui"),
        ("Hebr", "segoe ui"),
        ("Deva", "nirmala ui"),
        ("Beng", "nirmala ui"),
        ("Guru", "nirmala ui"),
        ("Gujr", "nirmala ui"),
        ("Orya", "nirmala ui"),
        ("Taml", "nirmala ui"),
        ("Telu", "nirmala ui"),
        ("Knda", "nirmala ui"),
        ("Mlym", "nirmala ui"),
        ("Sinh", "nirmala ui"),
        ("Thai", "leelawadee ui"),
        ("Laoo", "leelawadee ui"),
        ("Khmr", "leelawadee ui"),
        ("Tibt", "microsoft himalaya"),
        ("Mymr", "myanmar text"),
        ("Ethi", "ebrima"),
        ("Mong", "mongolian baiti"),
    ]
} else if cfg!(target_os = "macos") {
    &[
        ("Arab", "arial"),
        ("Hebr", "arial"),
        ("Deva", "kohinoor devanagari"),
        ("Beng", "kohinoor bangla"),
        ("Gujr", "kohinoor gujarati"),
        ("Telu", "kohinoor telugu"),
    ]
} else {
    &[]
};

/// Families that are tried first for characters of a script.
const FOR_SCRIPTS: &[(&str, &str)] = &[
    ("Arab", "noto sans arabic"),
    ("Hebr", "noto sans hebrew"),
    ("Deva", "noto sans devanagari"),
    ("Beng", "noto sans bengali"),
    ("Guru", "noto sans gurmukhi"),
    ("Gujr", "noto sans gujarati"),
    ("Orya", "noto sans oriya"),
    ("Taml", "noto sans tamil"),
    ("Telu", "noto sans telugu"),
    ("Knda", "noto sans kannada"),
    ("Mlym", "noto sans malayalam"),
    ("Sinh", "noto sans sinhala"),
    ("Thai", "noto sans thai"),
    ("Laoo", "noto sans lao"),
    ("Tibt", "noto serif tibetan"),
    ("Mymr", "noto sans myanmar"),
    ("Khmr", "noto sans khmer"),
    ("Geor", "noto sans georgian"),
    ("Armn", "noto sans armenian"),
    ("Ethi", "noto sans ethiopic"),
    ("Mong", "noto sans mongolian"),
];

impl System {
    /// Returns the fonts of the system, which are looked for once.
    pub fn get() -> &'static System {
        static SYSTEM: OnceLock<System> = OnceLock::new();
        SYSTEM.get_or_init(|| {
            let cache = cache_path();
            let kept = cache.as_ref().and_then(|path| fs::read(path).ok());
            if let Some(entries) = kept.and_then(|bytes| recall(&bytes)) {
                return System::new(entries);
            }
            let (folders, entries) = scan();
            if let Some(path) = cache {
                keep(&path, &folders, &entries);
            }
            System::new(entries)
        })
    }

    /// Groups fonts by their families.
    fn new(entries: Vec<Entry>) -> System {
        let mut families: HashMap<String, Vec<u32>> = HashMap::new();
        for (at, entry) in entries.iter().enumerate() {
            for family in &entry.families {
                families.entry(family.clone()).or_default().push(at as u32);
            }
        }
        System {
            entries,
            families,
            ..System::default()
        }
    }

    /// Returns a font, opening its file if needed.
    pub fn face(&self, number: u32) -> Option<Arc<Face>> {
        let mut faces = self.faces.lock().unwrap_or_else(|error| error.into_inner());
        let face = faces.entry(number).or_insert_with(|| {
            let entry = self.entries.get(number as usize)?;
            let data = Data::open(&entry.path).ok()?;
            Face::new(Arc::new(data), entry.number).ok().map(Arc::new)
        });
        face.clone()
    }

    /// Returns the best font of a family. Families the system does not have
    /// can have others that look like them.
    pub fn choose(&self, family: &str, wish: &Wish) -> Option<u32> {
        let family = family.to_lowercase();
        self.choose_exact(&family, wish).or_else(|| {
            let known = OWN.iter().chain(ALIKE);
            known
                .filter(|(name, _)| *name == family)
                .flat_map(|(_, others)| *others)
                .find_map(|other| self.choose_exact(other, wish))
        })
    }

    /// Returns the best font of a family by its name in small letters.
    fn choose_exact(&self, family: &str, wish: &Wish) -> Option<u32> {
        let numbers = self.families.get(family)?;
        let traits = numbers.iter().map(|at| self.entries[*at as usize].traits);
        Some(numbers[choose(traits, wish)?])
    }

    /// Returns the font that has a full name or a name for printers.
    pub fn named(&self, name: &str) -> Option<u32> {
        let name = name.to_lowercase();
        let found = self
            .entries
            .iter()
            .position(|entry| entry.names.contains(&name));
        found.map(|at| at as u32)
    }

    /// Reports whether a font has a character.
    fn has(&self, number: u32, c: char) -> bool {
        let entry = &self.entries[number as usize];
        entry.may_have(c) && self.face(number).is_some_and(|face| face.glyph(c) != 0)
    }

    /// Returns a font that has a character, for text whose fonts do not.
    pub fn fallback(&self, c: char, language: &str, wish: &Wish, is_picture: bool) -> Option<u32> {
        let is_slanted = wish.slant != Slant::Upright;
        let key = (c, is_picture, wish.weight as u32, is_slanted);
        let is_east_asian = matches!(unicode::script(c).code(), "Hani" | "Bopo");
        let mut found = self.found.lock().unwrap_or_else(|error| error.into_inner());
        if !is_east_asian && let Some(known) = found.get(&key) {
            return *known;
        }
        let number = self.look_for(c, language, wish, is_picture);
        if !is_east_asian {
            found.insert(key, number);
        }
        number
    }

    /// Looks for a font that has a character.
    fn look_for(&self, c: char, language: &str, wish: &Wish, is_picture: bool) -> Option<u32> {
        let script = unicode::script(c);
        let known = OWN_FOR_SCRIPTS.iter().chain(FOR_SCRIPTS);
        let own = known.filter(|(code, _)| *code == script.code());
        let mut wanted: Vec<&str> = Vec::new();
        if is_picture {
            wanted.extend(["noto color emoji", "apple color emoji", "segoe ui emoji"]);
        }
        wanted.extend(own.map(|(_, family)| *family));
        if is_ideographic(script) || unicode::is_east_asian(c) {
            wanted.extend(east_asian(language, script));
        }
        wanted.extend(["noto sans", "dejavu sans", "liberation sans"]);
        wanted.extend(["noto sans symbols", "noto sans symbols 2", "noto sans math"]);
        wanted.extend(["segoe ui", "segoe ui symbol", "helvetica", "apple symbols"]);
        for family in wanted {
            if let Some(number) = self.choose_exact(family, wish)
                && self.has(number, c)
            {
                return Some(number);
            }
        }
        let mut best: Option<(u32, String)> = None;
        for (at, entry) in self.entries.iter().enumerate() {
            let at = at as u32;
            if !entry.may_have(c) || entry.has_colors && !is_picture || !self.has(at, c) {
                continue;
            }
            let family = entry.families.first().cloned().unwrap_or_default();
            if best.as_ref().is_none_or(|(_, other)| {
                (family.contains("serif"), &family) < (other.contains("serif"), other)
            }) {
                best = Some((at, family));
            }
        }
        let (number, family) = match best {
            Some(best) => best,
            None if !is_picture => return self.look_for(c, language, wish, true),
            None => return None,
        };
        let better = self.choose_exact(&family, wish);
        better.filter(|at| self.has(*at, c)).or(Some(number))
    }
}

/// Reports whether a script is written with ideographs or beside them.
fn is_ideographic(script: Script) -> bool {
    matches!(script.code(), "Hani" | "Hira" | "Kana" | "Hang" | "Bopo")
}

/// Returns the families for ideographs, which differ between languages.
fn east_asian(language: &str, script: Script) -> [&'static str; 2] {
    let language = language.to_ascii_lowercase();
    let [korean, japanese, hong_kong, taiwan, chinese] = EAST_ASIAN;
    let own = match script.code() {
        "Hang" => korean,
        "Hira" | "Kana" => japanese,
        "Bopo" => taiwan,
        _ if language.starts_with("ko") => korean,
        _ if language.starts_with("zh-hk") => hong_kong,
        _ if language.starts_with("zh-tw") || language.starts_with("zh-hant") => taiwan,
        _ if language.starts_with("zh") => chinese,
        _ => japanese,
    };
    [own, chinese]
}

impl Entry {
    /// Reads what is known of a font without looking at its glyphs.
    fn new(path: &Path, number: u32, face: &Face) -> Option<Entry> {
        let mut families = Vec::new();
        let mut names = Vec::new();
        for (kind, list) in [(16, 0), (1, 0), (4, 1), (6, 1)] {
            let list = if list == 0 { &mut families } else { &mut names };
            face.texts(kind, |text, _| {
                let text = text.trim().to_lowercase();
                if !text.is_empty() && !list.contains(&text) {
                    list.push(text);
                }
            });
        }
        if families.is_empty() {
            return None;
        }
        let mut blocks = [0; BLOCKS];
        face.ranges(|first, last| {
            let limit = (BLOCKS * 8 - 1) as u32;
            for block in (first >> 8)..=(last >> 8).min(limit) {
                blocks[block as usize / 8] |= 1 << (block % 8);
            }
        });
        Some(Entry {
            path: path.to_owned(),
            number,
            families,
            names,
            traits: face.offers(),
            blocks,
            has_colors: face.has_colors(),
        })
    }

    /// Reports whether the font has characters near one.
    fn may_have(&self, c: char) -> bool {
        let block = c as usize >> 8;
        self.blocks
            .get(block / 8)
            .is_none_or(|bits| bits >> (block % 8) & 1 != 0)
    }
}

impl Face {
    /// Returns what the font offers, with all it can change to.
    pub fn offers(&self) -> Traits {
        const WIDTHS: [f32; 9] = [50.0, 62.5, 75.0, 87.5, 100.0, 112.5, 125.0, 150.0, 200.0];
        let (weight, width, is_slanted) = self.traits();
        let axis = |tag: &[u8; 4]| self.axes.iter().find(|axis| axis.tag == *tag);
        let range =
            |tag: &[u8; 4], own: f32| axis(tag).map_or((own, own), |axis| (axis.least, axis.most));
        let mut traits = Traits {
            weight: range(b"wght", f32::from(weight)),
            width: range(b"wdth", WIDTHS[usize::from(width) - 1]),
            slant: if is_slanted {
                Slant::Italic
            } else {
                Slant::Upright
            },
            most_slant: 0.0,
        };
        if let Some(axis) = axis(b"slnt").filter(|_| !is_slanted) {
            traits.slant = Slant::Oblique(-axis.most);
            traits.most_slant = -axis.least;
        }
        traits
    }
}

impl System {
    /// Returns the folders the fonts of the system are in, and the file with
    /// what is known of them.
    pub fn places() -> Vec<PathBuf> {
        let mut places = roots();
        places.extend(cache_path());
        places
    }

    /// Keeps what is known of the fonts for processes that cannot write files,
    /// unless that was done and nothing changed.
    pub fn prepare() {
        let Some(path) = cache_path() else { return };
        let kept = fs::read(&path).ok().and_then(|bytes| recall(&bytes));
        if kept.is_none() {
            let (folders, entries) = scan();
            keep(&path, &folders, &entries);
        }
    }
}

/// Returns the folders fonts are in.
#[cfg(not(any(windows, target_os = "macos")))]
fn roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(home) = std::env::home_dir() {
        roots.push(home.join(".local/share/fonts"));
        roots.push(home.join(".fonts"));
    }
    roots.push("/usr/local/share/fonts".into());
    roots.push("/usr/share/fonts".into());
    roots
}

/// Returns the folders fonts are in.
#[cfg(target_os = "macos")]
fn roots() -> Vec<PathBuf> {
    let own = std::env::home_dir().map(|home| home.join("Library/Fonts"));
    let shared = ["/Library/Fonts", "/System/Library/Fonts"];
    own.into_iter().chain(shared.map(PathBuf::from)).collect()
}

/// Returns the folders fonts are in.
#[cfg(windows)]
fn roots() -> Vec<PathBuf> {
    let read = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let own = read("LOCALAPPDATA").map(|data| data.join(r"Microsoft\Windows\Fonts"));
    let system = read("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    own.into_iter().chain([system.join("Fonts")]).collect()
}

/// Returns where what is known of fonts is kept.
fn cache_path() -> Option<PathBuf> {
    let base = if let Some(path) = std::env::var_os("XDG_CACHE_HOME") {
        PathBuf::from(path)
    } else if cfg!(windows) {
        PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
    } else if cfg!(target_os = "macos") {
        std::env::home_dir()?.join("Library/Caches")
    } else {
        std::env::home_dir()?.join(".cache")
    };
    Some(base.join("sensus").join("fonts"))
}

/// Returns when a folder was last changed in microseconds, 0 if it is not
/// there.
fn changed(path: &Path) -> i64 {
    let time = fs::metadata(path).and_then(|data| data.modified()).ok();
    let since = time.and_then(|time| time.duration_since(UNIX_EPOCH).ok());
    since.map_or(0, |since| since.as_micros() as i64)
}

/// Looks for fonts. Returns the folders with their times and the fonts.
fn scan() -> (Vec<(PathBuf, i64)>, Vec<Entry>) {
    let mut folders = Vec::new();
    let mut files = Vec::new();
    let mut open = roots();
    while let Some(folder) = open.pop() {
        folders.push((folder.clone(), changed(&folder)));
        let Ok(list) = fs::read_dir(&folder) else {
            continue;
        };
        for item in list.flatten() {
            let path = item.path();
            if path.is_dir() {
                open.push(path);
                continue;
            }
            let ending = path.extension().and_then(|ending| ending.to_str());
            let ending = ending.unwrap_or_default().to_ascii_lowercase();
            if matches!(&ending[..], "ttf" | "otf" | "ttc" | "otc") {
                files.push(path);
            }
        }
    }
    files.sort();
    let mut entries = Vec::new();
    for path in files {
        let Ok(data) = Data::open(&path) else {
            continue;
        };
        let data = Arc::new(data);
        for number in 0..count(&data).min(256) {
            let face = Face::new(data.clone(), number);
            entries.extend(face.ok().and_then(|face| Entry::new(&path, number, &face)));
        }
    }
    (folders, entries)
}

/// Writes what is known of fonts to a file. That it cannot be written is no
/// problem: fonts are looked for again next time.
fn keep(path: &Path, folders: &[(PathBuf, i64)], entries: &[Entry]) {
    let mut bytes = MARK.to_vec();
    let text = |bytes: &mut Vec<u8>, text: &[u8]| {
        bytes.extend((text.len() as u16).to_le_bytes());
        bytes.extend(text);
    };
    bytes.extend((folders.len() as u32).to_le_bytes());
    for (folder, time) in folders {
        text(&mut bytes, folder.as_os_str().as_encoded_bytes());
        bytes.extend(time.to_le_bytes());
    }
    bytes.extend((entries.len() as u32).to_le_bytes());
    for entry in entries {
        text(&mut bytes, entry.path.as_os_str().as_encoded_bytes());
        bytes.extend(entry.number.to_le_bytes());
        for list in [&entry.families, &entry.names] {
            bytes.extend((list.len() as u16).to_le_bytes());
            for name in list {
                text(&mut bytes, name.as_bytes());
            }
        }
        let traits = &entry.traits;
        let (slant, least) = match traits.slant {
            Slant::Upright => (0, 0.0),
            Slant::Italic => (1, 0.0),
            Slant::Oblique(least) => (2, least),
        };
        let numbers = [
            traits.weight.0,
            traits.weight.1,
            traits.width.0,
            traits.width.1,
            least,
            traits.most_slant,
        ];
        bytes.extend(numbers.iter().flat_map(|number| number.to_le_bytes()));
        bytes.extend([slant, u8::from(entry.has_colors)]);
        bytes.extend(entry.blocks);
    }
    let Some(folder) = path.parent() else { return };
    let draft = path.with_extension(std::process::id().to_string());
    if fs::create_dir_all(folder).is_ok() && fs::write(&draft, bytes).is_ok() {
        let _ = fs::rename(&draft, path);
    }
}

/// Bytes of the file that keeps what is known of fonts.
struct Kept<'a>(&'a [u8]);

impl<'a> Kept<'a> {
    /// Takes a number of bytes.
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.0.split_first_chunk::<N>()?;
        self.0 = rest;
        Some(*head)
    }

    /// Takes a number of 16 bits.
    fn short(&mut self) -> Option<usize> {
        self.take()
            .map(|bytes| usize::from(u16::from_le_bytes(bytes)))
    }

    /// Takes a number of 32 bits.
    fn long(&mut self) -> Option<u32> {
        self.take().map(u32::from_le_bytes)
    }

    /// Takes a text.
    fn text(&mut self) -> Option<&'a str> {
        let length = self.short()?;
        let (head, rest) = self.0.split_at_checked(length)?;
        self.0 = rest;
        std::str::from_utf8(head).ok()
    }

    /// Takes a list of texts.
    fn texts(&mut self) -> Option<Vec<String>> {
        let count = self.short()?;
        (0..count).map(|_| self.text().map(str::to_owned)).collect()
    }
}

/// When the folders with fonts were last changed.
pub struct Stamp(Vec<(PathBuf, i64)>);

impl Stamp {
    /// Returns the times of the folders that [`System::prepare`] found.
    pub fn now() -> Stamp {
        let bytes = cache_path().and_then(|path| fs::read(path).ok());
        let known = bytes.and_then(|bytes| folders(&mut Kept(bytes.strip_prefix(MARK)?)));
        let places = known.map_or_else(roots, |known| {
            known.into_iter().map(|(folder, _)| folder).collect()
        });
        let times = places.into_iter().map(|folder| {
            let time = changed(&folder);
            (folder, time)
        });
        Stamp(times.collect())
    }

    /// Reports whether no folder has changed since.
    pub fn is_current(&self) -> bool {
        self.0.iter().all(|(folder, time)| changed(folder) == *time)
    }
}

/// Takes the folders with their times, which what is known of fonts begins
/// with.
fn folders(kept: &mut Kept) -> Option<Vec<(PathBuf, i64)>> {
    let count = kept.long()?;
    let mut found = Vec::new();
    for _ in 0..count {
        let folder = PathBuf::from(kept.text()?);
        found.push((folder, i64::from_le_bytes(kept.take()?)));
    }
    Some(found)
}

/// Reads what is known of fonts, unless a folder has changed since.
fn recall(bytes: &[u8]) -> Option<Vec<Entry>> {
    let mut kept = Kept(bytes.strip_prefix(MARK)?);
    let known = folders(&mut kept)?;
    let is_known = |root: &PathBuf| known.iter().any(|(folder, _)| folder == root);
    if !roots().iter().all(is_known) || !Stamp(known).is_current() {
        return None;
    }
    let count = kept.long()?;
    let mut entries = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let path = PathBuf::from(kept.text()?);
        let number = kept.long()?;
        let families = kept.texts()?;
        let names = kept.texts()?;
        let mut numbers = [0.0; 6];
        for number in &mut numbers {
            *number = f32::from_le_bytes(kept.take()?);
        }
        let [slant, has_colors] = kept.take()?;
        entries.push(Entry {
            path,
            number,
            families,
            names,
            traits: Traits {
                weight: (numbers[0], numbers[1]),
                width: (numbers[2], numbers[3]),
                slant: match slant {
                    0 => Slant::Upright,
                    1 => Slant::Italic,
                    _ => Slant::Oblique(numbers[4]),
                },
                most_slant: numbers[5],
            },
            blocks: kept.take()?,
            has_colors: has_colors != 0,
        });
    }
    Some(entries)
}
