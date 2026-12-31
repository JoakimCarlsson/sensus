//! Where threads run. The system spreads the threads of a page over all
//! processors, and those that were idle are slow at first: their clocks are low
//! and their caches are empty. A page that is loaded in a few milliseconds would
//! never see a fast one, unless it stays on the few that pages before it used.

use std::ffi::c_int;
use std::sync::OnceLock;

/// A set of processors.
type Set = [u64; 16];

/// How many processors are in a group.
const GROUP: usize = 4;

unsafe extern "C" {
    fn sched_getaffinity(thread: c_int, size: usize, set: *mut Set) -> c_int;
    fn sched_setaffinity(thread: c_int, size: usize, set: *const Set) -> c_int;
}

/// Returns the processors this process may use.
fn allowed() -> Set {
    let mut all: Set = [0; 16];
    unsafe { sched_getaffinity(0, size_of::<Set>(), &raw mut all) };
    all
}

/// Returns a group of the processors in a set, or nothing if there are not
/// that many.
fn group(all: &Set, number: usize) -> Option<Set> {
    let has = |place: &usize| all[place / 64] >> (place % 64) & 1 != 0;
    let mut found = [0; 16];
    let mut count = 0;
    for place in (0..1024).filter(has).skip(number * GROUP).take(GROUP) {
        found[place / 64] |= 1 << (place % 64);
        count += 1;
    }
    (count == GROUP).then_some(found)
}

/// Lets all threads of this process run on some processors only. A thread that
/// starts meanwhile gets those of the one that starts it, so this looks again
/// until there is none it has not seen.
fn keep_to(set: &Set) {
    let mut seen: Vec<c_int> = Vec::new();
    loop {
        let Ok(threads) = std::fs::read_dir("/proc/self/task") else {
            return;
        };
        let names = threads.flatten().map(|thread| thread.file_name());
        let known = seen.len();
        for thread in names.filter_map(|name| name.to_str()?.parse().ok()) {
            if !seen.contains(&thread) {
                unsafe { sched_setaffinity(thread, size_of::<Set>(), set) };
                seen.push(thread);
            }
        }
        if seen.len() == known {
            return;
        }
    }
}

/// Keeps this process to a group of processors until what this returns is
/// called. Returns nothing if there is no such group. Copies of a process that
/// did this know which processors there were before.
pub fn gather(number: usize) -> Option<impl Fn() + Copy + Send + use<>> {
    static ALL: OnceLock<Set> = OnceLock::new();
    let all = ALL.get_or_init(allowed);
    match group(all, number) {
        Some(own) => keep_to(&own),
        None => {
            keep_to(all);
            return None;
        }
    }
    Some(|| keep_to(all))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Groups leave out processors that may not be used.
    #[test]
    fn groups_are_apart() {
        let mut all: Set = [0; 16];
        all[0] = 0b1111_0101_1000;
        all[1] = 0b1;
        assert_eq!(group(&all, 0).unwrap()[..2], [0b1_0101_1000, 0]);
        assert_eq!(group(&all, 1).unwrap()[..2], [0b1110_0000_0000, 1]);
        assert!(group(&all, 2).is_none());
    }
}
