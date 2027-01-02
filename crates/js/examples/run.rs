//! Runs script files and prints the value of the last statement of each.

use js::vm::Vm;
use std::time::Instant;

/// Where all memory comes from, as in the browser.
#[global_allocator]
static HEAP: heap::Heap = heap::Heap;

/// Runs the files named on the command line in one engine.
fn main() {
    let vm = Vm::new();
    for path in std::env::args().skip(1) {
        let source = std::fs::read(&path).expect("the file can be read");
        let start = Instant::now();
        let result = vm.run_script(&source, &path);
        let time = start.elapsed();
        let is_error = result.is_err();
        let value = result.unwrap_or_else(|_| {
            let error = vm.state.exception.get();
            let message = error
                .as_object()
                .and_then(|error| vm.get(error, vm.state.keys.message).ok());
            message.unwrap_or(error)
        });
        let text = vm.to_str(value).map(|text| text.to_string());
        let prefix = if is_error { "throws " } else { "" };
        println!("{path}: {prefix}{} in {time:.1?}", text.unwrap_or_default());
    }
}
