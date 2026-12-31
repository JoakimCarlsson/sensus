//! Processes that run pages and can do little else: they start no programs,
//! change no files, take no connections and do nothing to other processes.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "linux")]
mod near;
#[cfg(target_os = "linux")]
pub mod nursery;
#[cfg(windows)]
mod windows;

use std::io;
use std::path::PathBuf;
use std::process::{Command, Stdio};

/// Keeps this process to a small group of processors, which has a number, until
/// what this returns is called. Returns nothing if there is no such group or if
/// the system has no way to do that.
pub fn gather(number: usize) -> Option<impl Fn() + Copy + Send + use<>> {
    #[cfg(target_os = "linux")]
    return near::gather(number);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = number;
        None::<fn()>
    }
}

/// What of the environment pages need: where fonts and sound are, the language
/// and the time zone. The rest may be secret.
const NEEDED: &[&str] = &[
    "HOME",
    "LANG",
    "LOCALAPPDATA",
    "PULSE_COOKIE",
    "PULSE_RUNTIME_PATH",
    "PULSE_SERVER",
    "SENSUS_GC_STRESS",
    "SystemRoot",
    "TZ",
    "USERPROFILE",
    "WINDIR",
    "XDG_CACHE_HOME",
    "XDG_DATA_DIRS",
    "XDG_DATA_HOME",
    "XDG_RUNTIME_DIR",
];

/// What a process may still do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Limits {
    /// The files and folders it may read, or nothing if it may read all.
    pub reads: Option<Vec<PathBuf>>,
    /// How many bytes of memory it may have.
    pub memory: u64,
}

/// Returns what starts this program again with some words. It talks over its
/// input and output and knows only what it needs of the environment.
///
/// # Errors
///
/// Fails when the system does not say where this program is.
pub fn command(words: &[&str]) -> io::Result<Command> {
    let program = match cfg!(target_os = "linux") {
        true => PathBuf::from("/proc/self/exe"),
        false => std::env::current_exe()?,
    };
    let mut command = Command::new(program);
    command.args(words).env_clear();
    for name in NEEDED {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    command.stdin(Stdio::piped()).stdout(Stdio::piped());
    Ok(command)
}

/// Gives up what the limits do not leave to this process, for good. It must not
/// have other threads yet. What the system does not know how to take away stays.
///
/// # Errors
///
/// Fails when the system refuses.
pub fn enter(limits: &Limits) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    return linux::enter(limits);
    #[cfg(target_os = "macos")]
    return macos::enter(limits);
    #[cfg(windows)]
    {
        let _ = limits;
        windows::enter()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let _ = limits;
        Ok(())
    }
}
