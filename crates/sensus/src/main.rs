//! The sensus browser on the command line.

mod arguments;
mod chrome;
mod failure;
mod fetch;
mod read;

use arguments::{Arguments, Command};
use failure::Failure;
use fetch::Fetcher;
use std::io::Write;
use std::process::ExitCode;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

/// What reading a page gave, once it is done.
type Slot = Option<Result<Vec<u8>, Failure>>;

/// Runs the command and returns its exit code.
fn main() -> ExitCode {
    let words: Vec<String> = std::env::args().skip(1).collect();
    if chrome::is_wanted(&words) {
        return chrome::run(&words);
    }
    let arguments = match Arguments::parse(words.into_iter()) {
        Ok(arguments) => arguments,
        Err(failure) => return report(&failure),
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
        Command::Read(_) => read_all(&arguments),
    }
}

/// Prints a failure and returns its exit code.
fn report(failure: &Failure) -> ExitCode {
    eprintln!("sensus: {failure}");
    ExitCode::from(failure.exit_code())
}

/// Reads all pages, several at a time, and writes the results in order.
fn read_all(arguments: &Arguments) -> ExitCode {
    let count = arguments.pages.len();
    let next = AtomicUsize::new(0);
    let done: Mutex<Vec<Slot>> = Mutex::new((0..count).map(|_| None).collect());
    let needs_network = arguments.html.is_none();
    let fetcher = needs_network.then(|| Fetcher::new(arguments));
    let work = || loop {
        let index = next.fetch_add(1, Ordering::Relaxed);
        let Some(address) = arguments.pages.get(index) else {
            return;
        };
        let result = read::read(address, arguments, fetcher.as_ref());
        if let Ok(mut done) = done.lock() {
            done[index] = Some(result);
        }
    };
    std::thread::scope(|scope| {
        for _ in 1..arguments.concurrency.min(count) {
            scope.spawn(work);
        }
        work();
    });
    let results = done.into_inner().unwrap_or_default();
    let mut worst = 0;
    let mut out = Vec::new();
    for result in results.into_iter().flatten() {
        match result {
            Ok(bytes) => out.extend(bytes),
            Err(failure) => {
                eprintln!("sensus: {failure}");
                worst = worst.max(failure.exit_code());
            }
        }
        if count > 1 && !out.is_empty() && !out.ends_with(b"\n") {
            out.push(b'\n');
        }
    }
    let written = match &arguments.output {
        Some(path) => std::fs::write(path, &out),
        None => std::io::stdout().lock().write_all(&out),
    };
    match written {
        Err(error) => report(&Failure::io(&error)),
        Ok(()) => ExitCode::from(worst),
    }
}
