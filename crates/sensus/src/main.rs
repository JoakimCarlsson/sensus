//! The sensus browser on the command line.

mod agent;
mod arguments;
mod chrome;
mod driver;
mod kept;
mod mcp;
#[cfg(all(target_env = "gnu", target_feature = "crt-static", unix))]
mod names;
mod read;
mod run;
mod serve;
#[cfg_attr(windows, path = "signals_windows.rs")]
mod signals;
mod worker;
mod wrap;

use arguments::{Arguments, Command};
use std::process::ExitCode;

/// Where all memory comes from.
#[global_allocator]
static HEAP: heap::Heap = heap::Heap;

/// Runs the command and returns its exit code.
fn main() -> ExitCode {
    #[cfg(all(target_env = "gnu", target_feature = "crt-static", unix))]
    names::look_up_alone();
    let words: Vec<String> = std::env::args().skip(1).collect();
    if words
        .first()
        .is_some_and(|word| word == devtools::apart::WORD)
    {
        return devtools::apart::run(&words[1..]);
    }
    #[cfg(target_os = "linux")]
    if words
        .first()
        .is_some_and(|word| word == devtools::apart::NURSERY)
    {
        return devtools::apart::tend();
    }
    if words.first().is_some_and(|word| word == worker::WORD) {
        return worker::run(&words[1..]);
    }
    if chrome::is_wanted(&words) {
        return chrome::run(&words);
    }
    if driver::is_wanted(&words) {
        return driver::run(&words);
    }
    match words.first().map(String::as_str) {
        Some("mcp") => return mcp::run(&words[1..], false),
        Some("serve") if words.iter().any(|word| word == "--mcp") => {
            return mcp::run(&words[1..], true);
        }
        Some("serve") => return serve::run(&words[1..]),
        Some("agent") => return agent::run(&words[1..]),
        Some("run") => return run::run(&words[1..]),
        _ => {}
    }
    let arguments = match Arguments::parse(words.into_iter()) {
        Ok(arguments) => arguments,
        Err(failure) => return read::report(&failure),
    };
    match arguments.command {
        Command::Help => {
            print!("{}", arguments::HELP);
            ExitCode::SUCCESS
        }
        Command::Version => {
            println!("sensus {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Command::Read(output) => read::read_all(&arguments, output),
    }
}
