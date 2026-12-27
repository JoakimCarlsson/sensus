//! The sensus browser on the command line.

mod arguments;
mod chrome;
mod kept;
mod read;
mod serve;
mod wrap;

use arguments::{Arguments, Command};
use std::process::ExitCode;

/// Runs the command and returns its exit code.
fn main() -> ExitCode {
    let words: Vec<String> = std::env::args().skip(1).collect();
    if chrome::is_wanted(&words) {
        return chrome::run(&words);
    }
    if words.first().is_some_and(|word| word == "serve") {
        return serve::run(&words[1..]);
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
