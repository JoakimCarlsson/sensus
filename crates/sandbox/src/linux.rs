//! Limits on Linux: a filter of system calls, Landlock for files and other
//! processes, and a limit of memory.

use crate::Limits;
use std::ffi::{c_int, c_long, c_ulong, c_void};
use std::fs::OpenOptions;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

/// A limit of a resource.
#[repr(C)]
struct Limit {
    /// What counts.
    now: u64,
    /// How far it can be raised.
    most: u64,
}

/// An instruction of a filter.
#[repr(C)]
#[derive(Clone, Copy)]
struct Step {
    /// What to do.
    code: u16,
    /// How many steps to leave out if a comparison holds.
    yes: u8,
    /// How many to leave out if not.
    no: u8,
    /// The number that belongs to it.
    value: u32,
}

/// A filter.
#[repr(C)]
struct Program {
    /// How many steps there are.
    count: u16,
    /// The steps.
    steps: *const Step,
}

/// What Landlock watches over.
#[repr(C)]
struct Rules {
    /// Bits of what is done with files.
    files: u64,
    /// Bits of what is done with the network.
    network: u64,
    /// Bits of what stays among processes with the same limits.
    scope: u64,
}

/// A place Landlock allows something at.
#[repr(C, packed)]
struct Place {
    /// The bits of what is allowed.
    allowed: u64,
    /// The open file or folder.
    file: c_int,
}

unsafe extern "C" {
    fn prctl(option: c_int, ...) -> c_int;
    fn syscall(number: c_long, ...) -> c_long;
    fn setrlimit(resource: c_uint, limit: *const Limit) -> c_int;
}

/// What the C library calls the kind of a limit.
#[allow(non_camel_case_types)]
type c_uint = std::ffi::c_uint;

const RLIMIT_DATA: c_uint = 2;
const RLIMIT_CORE: c_uint = 4;
const PR_SET_NO_NEW_PRIVS: c_int = 38;
const PR_SET_SECCOMP: c_int = 22;
const SECCOMP_MODE_FILTER: c_ulong = 2;
const LANDLOCK_CREATE_RULESET: c_long = 444;
const LANDLOCK_ADD_RULE: c_long = 445;
const LANDLOCK_RESTRICT_SELF: c_long = 446;
const LANDLOCK_RULE_PATH_BENEATH: c_int = 1;
const LANDLOCK_CREATE_RULESET_VERSION: c_int = 1;
const O_PATH: c_int = 0o10_000_000;

/// Reading files and folders, as Landlock numbers it.
const READ_FILE: u64 = 1 << 2;
/// Listing folders.
const READ_FOLDER: u64 = 1 << 3;
/// Everything the first version knows: running, writing, reading, removing and
/// making.
const FIRST_FILES: u64 = (1 << 13) - 1;

const LOAD: u16 = 0x20;
const JUMP_EQUAL: u16 = 0x15;
const JUMP_ABOVE: u16 = 0x35;
const JUMP_SET: u16 = 0x45;
const RETURN: u16 = 0x06;
const ALLOW: u32 = 0x7fff_0000;
const FAIL: u32 = 0x0005_0000;
const EPERM: u32 = 1;
const ENOSYS: u32 = 38;
/// Where the number of the call is.
const NUMBER: u32 = 0;
/// Where the kind of the processor is.
const PROCESSOR: u32 = 4;
/// Where the first argument is; each takes eight bytes.
const ARGUMENTS: u32 = 16;
/// The flag of threads, which unlike processes may be made.
const CLONE_THREAD: u32 = 0x10000;
/// Puts something into the input of a terminal.
const TIOCSTI: u32 = 0x5412;
/// The kinds of sockets there may be: local ones, both kinds of the internet
/// and those the system tells its addresses over.
const FAMILIES: [u32; 4] = [1, 2, 10, 16];

/// The numbers of system calls on this processor.
#[cfg(target_arch = "x86_64")]
mod calls {
    /// The number of the processor.
    pub const PROCESSOR: u32 = 0xC000_003E;
    pub const SOCKET: u32 = 41;
    pub const CLONE: u32 = 56;
    pub const IOCTL: u32 = 16;
    pub const TGKILL: u32 = 234;
    /// Calls nobody may make: running programs, looking into other processes,
    /// changing the system, taking connections and what is hard to keep safe.
    pub const DENIED: &[u32] = &[
        50, 57, 58, 59, 62, 101, 103, 129, 135, 155, 159, 161, 163, 164, 165, 166, 167, 168, 169,
        172, 173, 175, 176, 179, 200, 227, 246, 248, 249, 250, 272, 297, 298, 304, 305, 308, 310,
        311, 312, 313, 320, 321, 322, 323,
    ];
}

/// The numbers of system calls on this processor.
#[cfg(target_arch = "aarch64")]
mod calls {
    /// The number of the processor.
    pub const PROCESSOR: u32 = 0xC000_00B7;
    pub const SOCKET: u32 = 198;
    pub const CLONE: u32 = 220;
    pub const IOCTL: u32 = 29;
    pub const TGKILL: u32 = 131;
    /// Calls nobody may make: running programs, looking into other processes,
    /// changing the system, taking connections and what is hard to keep safe.
    pub const DENIED: &[u32] = &[
        39, 40, 41, 51, 60, 89, 92, 97, 104, 105, 106, 112, 116, 117, 129, 130, 138, 142, 170, 171,
        201, 217, 218, 219, 221, 224, 225, 240, 241, 265, 266, 268, 270, 271, 272, 273, 280, 281,
        282, 294,
    ];
}

/// Calls nobody may make that have the same number on all processors: queues of
/// calls, handles of processes and new ways to mount.
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
const DENIED_EVERYWHERE: &[u32] = &[
    424, 425, 426, 427, 428, 429, 430, 431, 432, 433, 434, 438, 442,
];
/// Makes a thread or process in a way a filter cannot look at.
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
const CLONE3: u32 = 435;

/// Returns the last error of the system.
fn check(result: c_long) -> io::Result<c_long> {
    match result {
        ..0 => Err(io::Error::last_os_error()),
        fine => Ok(fine),
    }
}

/// Gives up what the limits do not leave.
pub fn enter(limits: &Limits) -> io::Result<()> {
    for (kind, most) in [(RLIMIT_CORE, 0), (RLIMIT_DATA, limits.memory)] {
        let limit = Limit { now: most, most };
        check(unsafe { setrlimit(kind, &limit) }.into())?;
    }
    let (on, off): (c_ulong, c_ulong) = (1, 0);
    check(unsafe { prctl(PR_SET_NO_NEW_PRIVS, on, off, off, off) }.into())?;
    watch_files(limits)?;
    filter_calls()
}

/// Lets nothing be done with files but reading those that are allowed.
fn watch_files(limits: &Limits) -> io::Result<()> {
    let none = std::ptr::null::<c_void>();
    let version = unsafe {
        syscall(
            LANDLOCK_CREATE_RULESET,
            none,
            0_usize,
            LANDLOCK_CREATE_RULESET_VERSION,
        )
    };
    if version < 1 {
        return Ok(());
    }
    let since = |first: c_long, bit: u64| if version >= first { bit } else { 0 };
    let rules = Rules {
        files: FIRST_FILES | since(2, 1 << 13) | since(3, 1 << 14),
        network: since(4, 1),
        scope: since(6, 3),
    };
    let size = match version {
        ..4 => 8_usize,
        4..6 => 16,
        _ => 24,
    };
    let made = unsafe { syscall(LANDLOCK_CREATE_RULESET, &rules, size, 0) };
    let set = check(made)? as c_int;
    match &limits.reads {
        None => allow(set, Path::new("/")),
        Some(places) => places.iter().for_each(|place| allow(set, place)),
    }
    check(unsafe { syscall(LANDLOCK_RESTRICT_SELF, set, 0) }).map(drop)
}

/// Lets a file or folder be read, if it is there.
fn allow(set: c_int, path: &Path) {
    let mut options = OpenOptions::new();
    let Ok(file) = options.read(true).custom_flags(O_PATH).open(path) else {
        return;
    };
    let is_folder = file.metadata().is_ok_and(|data| data.is_dir());
    let place = Place {
        allowed: READ_FILE | if is_folder { READ_FOLDER } else { 0 },
        file: file.as_raw_fd(),
    };
    unsafe {
        syscall(
            LANDLOCK_ADD_RULE,
            set,
            LANDLOCK_RULE_PATH_BENEATH,
            &place,
            0,
        );
    }
}

/// Returns a step of a filter.
fn step(code: u16, value: u32, yes: u8, no: u8) -> Step {
    Step {
        code,
        yes,
        no,
        value,
    }
}

/// Lets system calls fail that pages have no use for.
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
fn filter_calls() -> io::Result<()> {
    let refuse = step(RETURN, FAIL | EPERM, 0, 0);
    let allow = step(RETURN, ALLOW, 0, 0);
    let mut steps = vec![
        step(LOAD, PROCESSOR, 0, 0),
        step(JUMP_EQUAL, calls::PROCESSOR, 1, 0),
        refuse,
        step(LOAD, NUMBER, 0, 0),
        step(JUMP_ABOVE, 0x4000_0000, 0, 1),
        refuse,
        step(JUMP_EQUAL, CLONE3, 0, 1),
        step(RETURN, FAIL | ENOSYS, 0, 0),
    ];
    for number in calls::DENIED.iter().chain(DENIED_EVERYWHERE) {
        steps.extend([step(JUMP_EQUAL, *number, 0, 1), refuse]);
    }
    steps.extend([
        step(JUMP_EQUAL, calls::CLONE, 0, 4),
        step(LOAD, ARGUMENTS, 0, 0),
        step(JUMP_SET, CLONE_THREAD, 1, 0),
        refuse,
        allow,
        step(JUMP_EQUAL, calls::IOCTL, 0, 4),
        step(LOAD, ARGUMENTS + 8, 0, 0),
        step(JUMP_EQUAL, TIOCSTI, 0, 1),
        refuse,
        allow,
        step(JUMP_EQUAL, calls::TGKILL, 0, 4),
        step(LOAD, ARGUMENTS, 0, 0),
        step(JUMP_EQUAL, std::process::id(), 1, 0),
        refuse,
        allow,
        step(JUMP_EQUAL, calls::SOCKET, 0, 6),
        step(LOAD, ARGUMENTS, 0, 0),
    ]);
    for (at, family) in FAMILIES.iter().enumerate() {
        let rest = (FAMILIES.len() - at) as u8;
        steps.push(step(JUMP_EQUAL, *family, rest, 0));
    }
    steps.extend([refuse, allow]);
    let program = Program {
        count: steps.len() as u16,
        steps: steps.as_ptr(),
    };
    check(unsafe { prctl(PR_SET_SECCOMP, SECCOMP_MODE_FILTER, &program) }.into()).map(drop)
}

/// Leaves system calls as they are on processors nobody wrote a filter for.
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
fn filter_calls() -> io::Result<()> {
    Ok(())
}
