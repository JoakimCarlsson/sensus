//! Tests of reachability, reuse and weak containers.

use crate::{Gc, Heap, List, Marker, Trace, Weak};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// A linked cell that counts how many of its kind were dropped.
struct Node {
    next: Cell<Option<Gc<Node>>>,
    value: usize,
    drops: Rc<Cell<usize>>,
}

unsafe impl Trace for Node {
    fn trace(&self, marker: &mut Marker) {
        self.next.trace(marker);
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        self.drops.set(self.drops.get() + 1);
    }
}

/// Builds a chain of `length` nodes.
#[inline(never)]
fn chain(heap: &Heap, length: usize, drops: &Rc<Cell<usize>>) -> Gc<Node> {
    let mut head = None;
    for value in 0..length {
        head = Some(heap.alloc(Node {
            next: Cell::new(head),
            value,
            drops: drops.clone(),
        }));
    }
    head.unwrap()
}

/// Overwrites stale stack slots so that old pointers do not linger.
#[inline(never)]
fn scrub() {
    std::hint::black_box([0usize; 2048]);
}

#[test]
fn locals_keep_a_chain_alive() {
    let heap = Heap::new();
    let drops = Rc::default();
    let head = chain(&heap, 10_000, &drops);
    heap.collect();
    chain(&heap, 10_000, &drops);
    let mut count = 0;
    let mut at = Some(head);
    while let Some(node) = at {
        count += 1;
        assert_eq!(node.value, 10_000 - count);
        at = node.next.get();
    }
    assert_eq!(count, 10_000);
}

#[test]
fn garbage_is_dropped_and_memory_reused() {
    let heap = Heap::new();
    let drops: Rc<Cell<usize>> = Rc::default();
    for _ in 0..20 {
        chain(&heap, 1000, &drops);
        scrub();
        heap.collect();
    }
    heap.collect();
    assert!(drops.get() >= 18_000, "dropped {}", drops.get());
    drop(heap);
    assert_eq!(drops.get(), 20_000);
}

#[test]
fn lists_and_roots_hold_cells() {
    let heap = Heap::new();
    let drops: Rc<Cell<usize>> = Rc::default();
    let mut list = List::new(&heap);
    for _ in 0..100 {
        list.push(chain(&heap, 10, &drops));
    }
    let slot = Rc::new(Cell::new(Some(chain(&heap, 50, &drops))));
    let root = slot.clone();
    heap.add_root(move |marker| root.get().trace(marker));
    scrub();
    heap.collect();
    heap.collect();
    assert_eq!(drops.get(), 0);
    assert_eq!(slot.get().unwrap().value, 49);
    assert!(list.iter().all(|node| node.value == 9));
}

/// A buffer with bytes behind the value.
struct Buffer {
    length: usize,
}

unsafe impl Trace for Buffer {
    fn trace(&self, _: &mut Marker) {}
}

#[test]
fn every_size_is_usable() {
    let heap = Heap::new();
    let mut list = List::new(&heap);
    for length in (0..9000).step_by(37).chain([70_000, 300_000]) {
        let cell = heap.alloc_extra(Buffer { length }, length);
        unsafe {
            cell.as_ptr()
                .add(1)
                .cast::<u8>()
                .write_bytes(length as u8, length);
        }
        list.push(cell);
    }
    heap.collect();
    for cell in list.iter() {
        let bytes =
            unsafe { std::slice::from_raw_parts(cell.as_ptr().add(1).cast::<u8>(), cell.length) };
        assert!(bytes.iter().all(|byte| *byte == cell.length as u8));
    }
}

/// A map whose entries live as long as their keys.
struct Ephemerons {
    entries: RefCell<Vec<(Gc<Node>, Gc<Node>)>>,
}

unsafe impl Trace for Ephemerons {
    fn trace(&self, marker: &mut Marker) {
        marker.defer_weak(self);
    }
}

impl Weak for Ephemerons {
    fn propagate(&self, marker: &mut Marker) -> bool {
        let mut found = false;
        for (key, value) in self.entries.borrow().iter() {
            if marker.is_marked(*key) && !marker.is_marked(*value) {
                marker.mark(*value);
                found = true;
            }
        }
        found
    }

    fn clear(&self, marker: &Marker) {
        self.entries
            .borrow_mut()
            .retain(|(key, _)| marker.is_marked(*key));
    }
}

/// Adds entries whose keys nothing else holds.
#[inline(never)]
fn add_dead_entries(heap: &Heap, map: Gc<Ephemerons>, drops: &Rc<Cell<usize>>) {
    for _ in 0..100 {
        let entry = (chain(heap, 1, drops), chain(heap, 1, drops));
        map.entries.borrow_mut().push(entry);
    }
}

#[test]
fn weak_entries_follow_their_keys() {
    let heap = Heap::new();
    let drops: Rc<Cell<usize>> = Rc::default();
    let map = heap.alloc(Ephemerons {
        entries: RefCell::default(),
    });
    let first = chain(&heap, 1, &drops);
    let second = chain(&heap, 1, &drops);
    let last = chain(&heap, 1, &drops);
    map.entries.borrow_mut().push((second, last));
    map.entries.borrow_mut().push((first, second));
    add_dead_entries(&heap, map, &drops);
    scrub();
    heap.collect();
    let left = map.entries.borrow().len();
    assert!((2..10).contains(&left), "{left} entries left");
    assert_eq!(first.value + second.value + last.value, 0);
}

#[test]
fn cells_made_after_a_collection_survive_the_next() {
    let heap = Heap::new();
    let drops: Rc<Cell<usize>> = Rc::default();
    let mut list = List::new(&heap);
    for value in 0..50 {
        list.push(chain(&heap, 3, &drops));
        heap.collect();
        assert_eq!(drops.get(), 0, "after collection {value}");
    }
}

#[test]
fn downcast_checks_the_type() {
    let heap = Heap::new();
    let cell = heap.alloc(Buffer { length: 3 }).erase();
    assert!(cell.downcast::<Node>().is_none());
    assert_eq!(cell.downcast::<Buffer>().unwrap().length, 3);
}
