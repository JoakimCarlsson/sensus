//! Extensions: the domain `Extensions`, and the programs and styles extensions
//! add to pages.

use crate::agent::Agent;
use crate::message::{Answer, fail, nothing, text, unknown};
use js::object::Obj;
use json::{Json, object};
use ring::digest::{SHA256, digest};
use std::path::Path;
use web::coding::from_base64;

/// What an extension adds to pages.
struct Addition {
    /// The patterns of addresses it is for.
    matches: Vec<String>,
    /// The patterns of addresses it is not for.
    excluded: Vec<String>,
    /// Whether it is for frames in pages too.
    is_for_all: bool,
    /// Whether its programs run in the world of the page.
    is_shared: bool,
    /// The programs and styles.
    source: String,
}

/// An extension.
pub struct Extension {
    /// Its name.
    id: String,
    /// What it says about itself.
    manifest: Json,
    /// Where it is.
    path: String,
    /// What it adds to pages.
    additions: Vec<Addition>,
}

/// A program for a page, with the world it runs in if that is not the page's.
pub type Program = (Option<String>, String);

/// Reports whether a text fits a pattern where `*` stands for anything.
fn fits(pattern: &str, text: &str) -> bool {
    let Some((first, rest)) = pattern.split_once('*') else {
        return pattern == text;
    };
    let Some(left) = text.strip_prefix(first) else {
        return false;
    };
    let mut starts = left.char_indices().map(|(at, _)| at).chain([left.len()]);
    starts.any(|at| fits(rest, &left[at..]))
}

/// Reports whether an address fits a pattern of an extension.
fn matches(pattern: &str, address: &url::Url) -> bool {
    let is_web = matches!(address.scheme(), "http" | "https");
    if pattern == "<all_urls>" {
        return is_web || address.scheme() == "file";
    }
    let Some((scheme, rest)) = pattern.split_once("://") else {
        return false;
    };
    let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let own = address.hostname();
    let is_host = match host.strip_prefix("*.") {
        Some(end) => own
            .strip_suffix(end)
            .is_some_and(|left| left.is_empty() || left.ends_with('.')),
        None => host == "*" || host == own,
    };
    let shown = address.to_string();
    let after = shown.split_once("://").map_or("", |(_, rest)| rest);
    let own_path = after.find('/').map_or("/", |at| &after[at..]);
    let own_path = own_path.split('#').next().unwrap_or("");
    (scheme == address.scheme() || scheme == "*" && is_web) && is_host && fits(path, own_path)
}

/// Returns the texts of a list.
fn texts(list: &Json) -> Vec<String> {
    let own = list.items().iter();
    own.filter_map(|item| item.as_str().map(str::to_owned))
        .collect()
}

/// Returns the name browsers give an extension with a key or, without one, at a
/// path.
fn name_of(key: Option<&str>, path: &str) -> String {
    let key = key.and_then(|key| from_base64(key.as_bytes()));
    let hash = digest(&SHA256, &key.unwrap_or_else(|| path.as_bytes().to_vec()));
    let halves = hash.as_ref()[..16]
        .iter()
        .flat_map(|byte| [byte >> 4, byte & 15]);
    halves.map(|half| char::from(b'a' + half)).collect()
}

impl Extension {
    /// Reads an extension in a folder.
    ///
    /// # Errors
    ///
    /// Fails with a reason when a file is missing or makes no sense.
    fn read(folder: &str) -> Result<Extension, String> {
        let lost = "Manifest file is missing or unreadable";
        let path = Path::new(folder).canonicalize().map_err(|_| lost)?;
        let manifest = std::fs::read_to_string(path.join("manifest.json")).map_err(|_| lost)?;
        let manifest = Json::parse(&manifest).map_err(|_| "Manifest is not valid JSON.")?;
        for name in ["name", "version"] {
            if manifest.get(name).as_str().is_none() {
                return Err(format!("Required value '{name}' is missing or invalid."));
            }
        }
        let mut additions = Vec::new();
        for given in manifest.get("content_scripts").items() {
            let mut source = String::new();
            for (kind, name) in [("css", "css"), ("javascript", "js")] {
                for file in texts(given.get(name)) {
                    let own = std::fs::read_to_string(path.join(&file));
                    let own =
                        own.map_err(|_| format!("Could not load {kind} '{file}' for script."))?;
                    source.push_str(&match name {
                        "css" => format!(
                            "(document.head ?? document.documentElement).appendChild(Object.assign(\
                             document.createElement('style'), {{ textContent: {} }}));\n",
                            Json::from(own)
                        ),
                        _ => own + "\n;",
                    });
                }
            }
            additions.push(Addition {
                matches: texts(given.get("matches")),
                excluded: texts(given.get("exclude_matches")),
                is_for_all: given.get("all_frames").as_bool() == Some(true),
                is_shared: given.get("world").as_str() == Some("MAIN"),
                source,
            });
        }
        let path = path.to_string_lossy().into_owned();
        Ok(Extension {
            id: name_of(manifest.get("key").as_str(), &path),
            manifest,
            path,
            additions,
        })
    }

    /// Returns what it adds to a page.
    pub fn programs(&self, address: &url::Url, is_top: bool) -> Vec<Program> {
        let own = self.additions.iter().filter(|own| {
            let is_any = |list: &[String]| list.iter().any(|pattern| matches(pattern, address));
            (is_top || own.is_for_all) && is_any(&own.matches) && !is_any(&own.excluded)
        });
        own.map(|own| {
            (
                (!own.is_shared).then(|| self.id.clone()),
                own.source.clone(),
            )
        })
        .collect()
    }
}

/// Runs a command of the domain `Extensions`.
///
/// # Errors
///
/// Fails when an extension cannot be read or is not there.
pub fn run(all: &mut Vec<Extension>, name: &str, params: &Json) -> Answer {
    match name {
        "loadUnpacked" => match Extension::read(text(params, "path")?) {
            Ok(made) => {
                let id = made.id.clone();
                all.retain(|known| known.id != id);
                all.push(made);
                Ok(object! { "id": id })
            }
            Err(why) => fail(why),
        },
        "uninstall" => {
            let id = text(params, "id")?;
            let count = all.len();
            all.retain(|known| known.id != id);
            match all.len() < count {
                true => Ok(nothing()),
                false => fail("Uninstall failed. Reason: could not find extension."),
            }
        }
        "getExtensions" => {
            let shown = all.iter().map(|own| {
                object! {
                    "id": own.id.clone(),
                    "name": own.manifest.get("name").clone(),
                    "version": own.manifest.get("version").clone(),
                    "path": own.path.clone(),
                    "enabled": true,
                }
            });
            Ok(object! { "extensions": Json::Array(shown.collect()) })
        }
        _ => unknown(&format!("Extensions.{name}")),
    }
}

impl Agent {
    /// Runs what extensions add to a document that was read.
    pub fn extend(&self, window: Obj, place: u32) {
        let web = self.web();
        let scope = web.scope_of(window).expect("frames are windows");
        let Some(info) = web::document::info(scope.document()) else {
            return;
        };
        let address = info.url.borrow().clone();
        let is_top = self.top_of(place) == place;
        for (world, source) in self.host.programs(self.engine, &address, is_top) {
            self.add_program(window, world.as_deref(), &source);
        }
    }
}
