//! Tests with small modules written byte by byte.

use crate::instance::{fits, host_func, instantiate};
use crate::module::{Kind, Module, Options};
use crate::run::{Failure, Trap, call_func};
use crate::store::{Hooks, Instance, Item, Store};
use gc::Gc;
use js::value::Value;
use js::vm::Vm;
use std::rc::Rc;
use std::sync::Arc;

/// An engine with what modules need.
struct Host {
    /// What instances share.
    store: Rc<Store>,
    /// The engine.
    vm: Box<Vm>,
}

impl Host {
    /// Makes an engine.
    fn new() -> Host {
        let vm = Box::new(Vm::new());
        vm.new_realm();
        let hooks = Hooks {
            wrap: |vm, _| vm.new_object(),
            unwrap: |_| None,
        };
        let store = Store::new(&vm, hooks);
        Host { store, vm }
    }

    /// Makes an instance of a module whose imports are functions of the host.
    fn load(&self, bytes: &[u8], hosts: &[Value]) -> Gc<Instance> {
        let module = Module::new(bytes.to_vec(), Options::default());
        let module = Arc::new(module.expect("the module is valid"));
        let items: Vec<Item> = module
            .imports
            .iter()
            .zip(hosts)
            .map(|(import, host)| {
                let crate::module::External::Func(ty) = import.kind else {
                    unreachable!("only functions are imported");
                };
                let item = Item::Func(host_func(&self.vm, ty, *host));
                assert!(fits(&item, &import.kind));
                item
            })
            .collect();
        instantiate(&self.vm, &self.store, &module, &items).expect("the module starts")
    }

    /// Calls an exported function.
    fn call(&self, own: Gc<Instance>, index: u32, args: &[u64]) -> Result<u64, Failure> {
        let Item::Func(func) = Instance::item(own, &self.vm, Kind::Func, index) else {
            unreachable!("functions were asked for");
        };
        let mut slots = [0; 4];
        slots[..args.len()].copy_from_slice(args);
        call_func(&self.vm, &self.store, func, &mut slots).map(|()| slots[0])
    }
}

/// Puts a section around its content.
fn section(id: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![id];
    let mut size = content.len();
    loop {
        out.push((size & 0x7f) as u8 | if size > 0x7f { 0x80 } else { 0 });
        size >>= 7;
        if size == 0 {
            break;
        }
    }
    out.extend_from_slice(content);
    out
}

/// Makes a module of its sections.
fn module(sections: &[Vec<u8>]) -> Vec<u8> {
    let mut out = b"\0asm\x01\0\0\0".to_vec();
    sections.iter().for_each(|own| out.extend_from_slice(own));
    out
}

/// Puts the size in front of a function without variables.
fn body(code: &[u8]) -> Vec<u8> {
    let mut out = vec![code.len() as u8 + 2, 0];
    out.extend_from_slice(code);
    out.push(0x0b);
    out
}

/// Makes a module of one function from a number to a number.
fn single(code: &[u8]) -> Vec<u8> {
    let mut content = vec![1];
    content.extend(body(code));
    module(&[
        section(1, &[1, 0x60, 1, 0x7f, 1, 0x7f]),
        section(3, &[1, 0]),
        section(5, &[1, 0, 1]),
        section(10, &content),
    ])
}

/// `fib` with a call for each number.
const FIB: [u8; 27] = [
    0x20, 0, 0x41, 2, 0x48, 0x04, 0x40, 0x20, 0, 0x0f, 0x0b, 0x20, 0, 0x41, 1, 0x6b, 0x10, 0, 0x20,
    0, 0x41, 2, 0x6b, 0x10, 0, 0x6a, 0x01,
];

#[test]
fn calls_itself() {
    let host = Host::new();
    let own = host.load(&single(&FIB), &[]);
    assert_eq!(host.call(own, 0, &[25]).ok(), Some(75025));
}

#[test]
fn loops_do_not_grow_the_native_stack() {
    let code = [
        0x03, 0x40, 0x20, 0, 0x41, 1, 0x6b, 0x22, 0, 0x0d, 0, 0x0b, 0x20, 0,
    ];
    let host = Host::new();
    let own = host.load(&single(&code), &[]);
    assert_eq!(host.call(own, 0, &[50_000_000]).ok(), Some(0));
}

#[test]
fn no_instruction_grows_the_native_stack() {
    let bodies: [&[u8]; 9] = [
        &[0x41, 1, 0xfd, 0x0f, 0xfd, 0x60, 0x1a],
        &[0x41, 1, 0xfd, 0x11, 0xfd, 0x67, 0x1a],
        &[0x41, 1, 0xfd, 0x11, 0xfd, 0xf8, 0x01, 0x1a],
        &[0x41, 1, 0xfd, 0x0f, 0x41, 1, 0xfd, 0x6b, 0x1a],
        &[0x41, 0, 0xfd, 0x01, 0, 0, 0x1a],
        &[0x41, 0, 0x41, 0, 0x41, 8, 0xfc, 0x0b, 0],
        &[0x41, 0, 0x41, 8, 0x41, 8, 0xfc, 0x0a, 0, 0],
        &[0x41, 0, 0x40, 0, 0x1a],
        &[0x06, 0x40, 0x41, 1, 0x08, 0, 0x07, 0, 0x1a, 0x0b],
    ];
    let host = Host::new();
    for own in bodies {
        let mut code = vec![0x03, 0x40];
        code.extend_from_slice(own);
        code.extend_from_slice(&[0x20, 0, 0x41, 1, 0x6b, 0x22, 0, 0x0d, 0, 0x0b, 0x20, 0]);
        let mut content = vec![1];
        content.extend(body(&code));
        let own = host.load(
            &module(&[
                section(1, &[2, 0x60, 1, 0x7f, 1, 0x7f, 0x60, 1, 0x7f, 0]),
                section(3, &[1, 0]),
                section(5, &[1, 0, 1]),
                section(13, &[1, 0, 1]),
                section(10, &content),
            ]),
            &[],
        );
        assert_eq!(host.call(own, 0, &[1_000_000]).ok(), Some(0));
    }
}

#[test]
fn calls_at_the_end_need_no_room() {
    let code = [
        0x20, 0, 0x45, 0x04, 0x40, 0x41, 7, 0x0f, 0x0b, 0x20, 0, 0x41, 1, 0x6b, 0x12, 0,
    ];
    let host = Host::new();
    let own = host.load(&single(&code), &[]);
    assert_eq!(host.call(own, 0, &[2_000_000]).ok(), Some(7));
}

#[test]
fn traps_are_told_apart() {
    let host = Host::new();
    let trap = |code: &[u8], arg| {
        let own = host.load(&single(code), &[]);
        match host.call(own, 0, &[arg]) {
            Err(Failure::Trap(trap)) => trap,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(trap(&[0x00], 0), Trap::Unreachable);
    assert_eq!(trap(&[0x41, 1, 0x20, 0, 0x6d], 0), Trap::DivideByZero);
    assert_eq!(trap(&[0x20, 0, 0x28, 2, 0], 65533), Trap::MemoryBounds);
    assert_eq!(
        trap(&[0x20, 0, 0x28, 2, 0], u32::MAX.into()),
        Trap::MemoryBounds
    );
    assert_eq!(trap(&[0x20, 0, 0x10, 0], 0), Trap::Overflow);
}

#[test]
fn variables_keep_their_value_on_the_stack() {
    let code = [0x20, 0, 0x41, 7, 0x21, 0, 0x20, 0, 0x6b];
    let host = Host::new();
    let own = host.load(&single(&code), &[]);
    assert_eq!(host.call(own, 0, &[10]).ok(), Some(3));
}

#[test]
fn memory_grows_in_place() {
    let code = [
        0x41, 1, 0x40, 0, 0x1a, 0x20, 0, 0x41, 42, 0x36, 2, 0, 0x20, 0, 0x28, 2, 0,
    ];
    let host = Host::new();
    let own = host.load(&single(&code), &[]);
    assert_eq!(host.call(own, 0, &[70_000]).ok(), Some(42));
}

#[test]
fn old_exceptions_are_caught() {
    let code = [0x06, 0x7f, 0x20, 0, 0x08, 0, 0x07, 0, 0x41, 1, 0x6a, 0x0b];
    let mut content = vec![1];
    content.extend(body(&code));
    let bytes = module(&[
        section(1, &[2, 0x60, 1, 0x7f, 1, 0x7f, 0x60, 1, 0x7f, 0]),
        section(3, &[1, 0]),
        section(13, &[1, 0, 1]),
        section(10, &content),
    ]);
    let host = Host::new();
    let own = host.load(&bytes, &[]);
    assert_eq!(host.call(own, 0, &[41]).ok(), Some(42));
}

#[test]
fn wrong_types_are_refused() {
    let refuse = |code: &[u8]| Module::new(single(code), Options::default()).is_err();
    assert!(refuse(&[0x42, 1]));
    assert!(refuse(&[]));
    assert!(refuse(&[0x20, 1]));
    assert!(refuse(&[0x20, 0, 0x20, 0]));
    assert!(!refuse(&[0x00]));
}
