//! Prints the instructions of the global function `f` and the functions in it.

use gc::Gc;
use js::code::Template;
use js::vm::{FunctionData, Vm};

/// Prints a function and those in it.
fn dump(template: Gc<Template>) {
    println!("== {}", template.name.display());
    let Some(code) = template.code.get() else {
        println!("not compiled");
        return;
    };
    for (at, op) in code.ops.iter().enumerate() {
        println!(
            "{at:4} {:?} x={} a={} b={} c={}",
            op.code, op.x, op.a, op.b, op.c
        );
    }
    println!("{:?}", code.handlers);
    code.templates.iter().for_each(|template| dump(*template));
}

/// Runs the file named on the command line and prints its function `f`.
fn main() {
    let path = std::env::args().nth(1).expect("a file");
    let source = std::fs::read(&path).expect("the file can be read");
    let vm = Vm::new();
    println!("{:?}", vm.run_script(&source, &path));
    let function = vm.get(vm.realm().global, vm.key("f"));
    let function = function.ok().and_then(|value| value.as_object());
    if let Some(function) = function
        && let Some(data) = function.data::<FunctionData>()
    {
        dump(data.template);
    }
}
