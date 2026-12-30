//! Pages in processes of their own. The process around them keeps windows,
//! sessions and what pages share; each of the others runs one page with its
//! popups and workers, and can do little else.

mod inner;
mod outer;

#[cfg(target_os = "linux")]
pub use inner::tend;
pub use inner::{pipes, run};
pub use outer::{Bank, Nest, Process};

use crate::agent::Note;
use crate::extensions::Program;
use ipc::{Bytes, pack_enum, pack_struct};
use json::Json;
use net::{KeyHash, Proxy};
use page::Settings;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// The first word of a process that runs a page.
pub const WORD: &str = "run-page";
/// The first word of a process that is copied for each page.
#[cfg(target_os = "linux")]
pub const NURSERY: &str = "tend-pages";
/// The word after it if the page may not read files.
const NO_FILES: &str = "no-files";
/// How many bytes of memory the process of a page may have.
const MOST_MEMORY: u64 = 4 << 30;
/// How long a new page keeps to a few processors.
const GATHERED: Duration = Duration::from_millis(100);
/// What a process that may not read files still reads: libraries, how names are
/// looked up, time zones, certificates, itself and how many processors it has.
const SYSTEM: &[&str] = &[
    "/dev/null",
    "/dev/urandom",
    "/etc",
    "/lib",
    "/lib64",
    "/nix/store",
    "/proc/self",
    "/run/systemd/resolve",
    "/sys/devices/system/cpu",
    "/sys/fs/cgroup",
    "/usr",
];

/// Returns what the process of a page may do. `has_files` says whether pages
/// may read the files of the user.
pub fn limits(has_files: bool) -> sandbox::Limits {
    let system = SYSTEM.iter().map(PathBuf::from);
    sandbox::Limits {
        reads: (!has_files).then(|| system.chain(font::System::places()).collect()),
        memory: MOST_MEMORY,
    }
}

/// The name of the cookies among what processes share.
const JAR: &str = "jar";

/// How the pages of a process are made.
struct Setup {
    /// The number of the process.
    number: u32,
    /// Addresses for names of hosts.
    hosts: Vec<(String, IpAddr)>,
    /// Hashes of keys whose certificates are accepted.
    keys: Vec<KeyHash>,
    /// What the browser calls itself.
    user_agent: String,
    /// The languages for servers.
    language: String,
    /// Headers of every request.
    headers: Vec<(String, String)>,
    /// The proxy.
    proxy: Option<Arc<Proxy>>,
    /// The size of windows.
    size: (f64, f64),
    /// Whether any certificate is accepted.
    is_insecure: bool,
    /// Whether hosts in private networks may be asked.
    is_private: bool,
    /// Whether somebody wants to know what is written to the console.
    has_console: bool,
    /// The only origins that may be asked, if there are such.
    origins: Option<Arc<Vec<String>>>,
    /// Whether frames of other sites stay parts of their pages.
    is_whole: bool,
    /// What flags of the program turned on or off.
    switches: Vec<bool>,
    /// The names and folders of extensions.
    packages: Vec<(String, String)>,
    /// The group of processors to keep to at first.
    group: u32,
}

pack_struct!(Setup {
    number,
    hosts,
    keys,
    user_agent,
    language,
    headers,
    proxy,
    size,
    is_insecure,
    is_private,
    has_console,
    origins,
    is_whole,
    switches,
    packages,
    group,
});

/// Returns what flags of the program can turn on or off.
fn switches() -> [&'static AtomicBool; 6] {
    [
        &net::HTTP1_ONLY,
        &web::storage::PARTITIONS,
        &web::devices::BLUETOOTH,
        &web::model_context::ENABLED,
        &web::audio::IS_FREE,
        &web::audio::IS_HEARD,
    ]
}

impl Setup {
    /// Describes settings for another process, which keeps to a `group` of
    /// processors at first.
    fn new(number: u32, settings: &Settings, is_whole: bool, group: u32) -> Setup {
        let switches = switches();
        let switches = switches.iter();
        Setup {
            number,
            hosts: settings.config.hosts.clone(),
            keys: settings.config.keys.to_vec(),
            user_agent: settings.user_agent.clone(),
            language: settings.language.clone(),
            headers: settings.headers.clone(),
            proxy: settings.proxy.clone(),
            size: settings.size,
            is_insecure: settings.insecure,
            is_private: settings.private,
            has_console: settings.console.is_some(),
            origins: settings.origins.clone(),
            is_whole,
            switches: switches.map(|own| own.load(Ordering::Relaxed)).collect(),
            packages: page::packages(),
            group,
        }
    }
}

/// A worker a page starts, as the browser shows it.
pub struct Hatch {
    /// The number of the page.
    pub engine: u32,
    /// The place of the outermost window around it that clients follow.
    pub place: u32,
    /// The name of the frame it is made in.
    pub owner: String,
    /// Whether it is a service worker.
    pub is_service: bool,
    /// Whether several pages use it.
    pub is_shared: bool,
    /// The address of its script.
    pub url: String,
    /// Its name.
    pub name: String,
}

pack_struct!(Hatch {
    engine,
    place,
    owner,
    is_service,
    is_shared,
    url,
    name
});

/// What the process of a page is told.
enum Order {
    /// How its pages are made. This comes first.
    Begin(Setup),
    /// Make a page with a number, which goes to an address once it is let go.
    Page(u32, Option<String>),
    /// Make the service worker of an extension with a number: its address,
    /// whether that is a module and what runs before it.
    Background(u32, String, bool, String),
    /// Something for the page or worker with a number.
    Note(u32, Note),
    /// The answer to a question with a number.
    Reply(u32, Bytes),
    /// A shared value that was asked for, or nothing if it is wanted back.
    Lend(String, Option<Bytes>),
    /// A command about devices.
    Devices(String, Json),
    /// An extension with a name was put into a folder, or removed.
    Package(String, Option<String>),
    /// Something from the engines of another process.
    Word(Bytes),
    /// The numbers of all processes that share something.
    Live(Vec<u32>),
    /// Something with a name other processes show, or nothing if it is gone.
    Board(String, Option<Bytes>),
}

pack_enum!(Order {
    0 => Begin(setup),
    1 => Page(engine, url),
    2 => Background(engine, url, is_module, prelude),
    3 => Note(engine, note),
    4 => Reply(ticket, answer),
    5 => Lend(name, value),
    6 => Devices(name, params),
    7 => Package(name, folder),
    8 => Word(word),
    9 => Live(numbers),
    10 => Board(name, value),
});

/// A window with the number of its page and its place there.
type Spot = (u32, u32);

/// What the process of a page tells.
enum News {
    /// A page was made; its first window is at the place.
    Made(u32, u32),
    /// A message for the client with a number.
    Message(u32, String),
    /// Something was written to the console: how important it is, and what.
    Console(String, String),
    /// A question with a number.
    Question(u32, Question),
    /// A shared value is wanted.
    Want(String),
    /// A shared value is given back.
    Give(String, Bytes),
    /// A shared value changed.
    Copy(String, Bytes),
    /// A window shows something else: the title and address.
    Changed(Spot, String, String),
    /// A window stores something: the address and name.
    DownloadBegins(Spot, String, String),
    /// That failed.
    DownloadFailed(Spot, String, String),
    /// That is there.
    Downloaded(Spot, String, String, Bytes),
    /// A frame is part of what is around it again.
    Joined(Spot),
    /// A window was closed.
    Closed(Spot),
    /// A window crashed.
    Crashed(Spot),
    /// A window came to the front.
    Activated(Spot),
    /// A page or worker ended.
    Ended(u32),
    /// Something for the engines of the process with a number, or of all
    /// others.
    Word(Option<u32>, Bytes),
    /// Something with a name for all others, or nothing if it is gone.
    Board(String, Option<Bytes>),
}

pack_enum!(News {
    0 => Made(engine, place),
    1 => Message(line, text),
    2 => Console(level, text),
    3 => Question(ticket, question),
    4 => Want(name),
    5 => Give(name, value),
    6 => Copy(name, value),
    7 => Changed(spot, title, url),
    8 => DownloadBegins(spot, url, name),
    9 => DownloadFailed(spot, url, name),
    10 => Downloaded(spot, url, name, body),
    11 => Joined(spot),
    12 => Closed(spot),
    13 => Crashed(spot),
    14 => Activated(spot),
    15 => Ended(engine),
    16 => Word(process, word),
    17 => Board(name, value),
});

/// What a page waits for an answer to.
enum Question {
    /// A window was opened by the one at the second place. Has it to wait?
    Opened(Spot, Option<u32>, String),
    /// A frame is shown apart: the place around it, that of the frame clients
    /// follow, and its address. Has it to wait?
    Isolated(Spot, u32, u32, String),
    /// A worker is made. What is its number?
    Hatched(Hatch),
    /// What do extensions add to a document of a page?
    Programs(u32, String, bool),
}

pack_enum!(Question {
    0 => Opened(spot, opener, url),
    1 => Isolated(spot, parent, around, url),
    2 => Hatched(hatch),
    3 => Programs(engine, url, is_top),
});

/// The answer to [`Question::Programs`].
type Programs = Vec<Program>;
