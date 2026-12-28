//! The folder where a browser keeps what users have between its runs.

use crate::cookies;
use json::{Json, object};
use net::Jar;
use std::io::{Error, ErrorKind};
use std::path::{Path, PathBuf};
use web::shared::Shared;
use web::storage::{list_areas, new_area};

/// The name of the link that says which program uses the folder.
const LOCK: &str = "SingletonLock";
/// The name of the file with cookies and texts.
const FILE: &str = "sensus.json";

/// A folder only this program uses, until this is dropped.
pub struct Profile(PathBuf);

/// Reports whether the program that made a lock still runs.
fn is_used(lock: &Path) -> bool {
    let owner = std::fs::read_link(lock).unwrap_or_default();
    let owner = owner.to_string_lossy();
    let number = owner.rsplit('-').next().unwrap_or("");
    !number.is_empty() && Path::new("/proc").join(number).exists()
}

impl Profile {
    /// Opens a folder, which is made if it is not there.
    ///
    /// # Errors
    ///
    /// Fails when the folder cannot be written or another program uses it.
    pub fn open(folder: &Path) -> Result<Profile, Error> {
        std::fs::create_dir_all(folder)?;
        let lock = folder.join(LOCK);
        if is_used(&lock) {
            return Err(Error::new(ErrorKind::AddrInUse, "the profile is in use"));
        }
        if lock.symlink_metadata().is_ok() {
            std::fs::remove_file(&lock)?;
        }
        std::os::unix::fs::symlink(format!("sensus-{}", std::process::id()), lock)?;
        Ok(Profile(folder.to_owned()))
    }

    /// Fills cookies and stored texts with what was kept.
    pub fn load(&self, jar: &mut Jar, shared: &Shared) {
        let text = std::fs::read_to_string(self.0.join(FILE)).unwrap_or_default();
        let kept = Json::parse(&text).unwrap_or(Json::Null);
        for cookie in kept.get("cookies").items() {
            if let Ok(cookie) = cookies::read(cookie, None) {
                jar.store(cookie, false);
            }
        }
        let mut areas = web::shared::lock(&shared.areas);
        for area in kept.get("areas").items() {
            let texts = area.get("texts").items().iter().filter_map(|pair| {
                let read = |at: usize| pair.items().get(at)?.as_str().map(str::to_owned);
                Some((read(0)?, read(1)?))
            });
            if let Some(key) = area.get("key").as_str() {
                areas.insert(key.to_owned(), new_area(texts));
            }
        }
    }

    /// Keeps cookies that outlive a session, and stored texts.
    ///
    /// # Errors
    ///
    /// Fails when the file cannot be written.
    pub fn save(&self, jar: &Jar, shared: &Shared) -> Result<(), Error> {
        let lasting = jar.all().into_iter();
        let lasting = lasting.filter(|cookie| cookie.expires.is_some());
        let areas = list_areas(&web::shared::lock(&shared.areas));
        let areas = areas.into_iter().map(|(key, texts)| {
            let texts = texts.into_iter();
            let texts = texts.map(|(name, text)| Json::Array(vec![name.into(), text.into()]));
            object! { "key": key, "texts": Json::Array(texts.collect()) }
        });
        let kept = object! {
            "cookies": Json::Array(lasting.map(cookies::describe).collect()),
            "areas": Json::Array(areas.collect()),
        };
        std::fs::write(self.0.join(FILE), kept.to_string())
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.0.join(LOCK));
    }
}
