//! Reading pages for the command line.

use crate::arguments::Arguments;
use crate::worker::{self, Worker};
use crate::{kept, wrap};
use ipc::Store;
use job::{Failure, Job, Output};
use net::{Client, Config};
use std::borrow::Cow;
use std::io::Write;
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use web::shared::lock;

/// The size of the stack of a page.
const STACK_SIZE: usize = 16 * 1024 * 1024;

/// What reading a page gave.
struct Outcome {
    /// What is written.
    bytes: Vec<u8>,
    /// Why there is less than there should be.
    failure: Option<Failure>,
    /// What people are told.
    notes: Vec<Cow<'static, str>>,
}

/// Prints a failure and returns its exit code.
pub fn report(failure: &Failure) -> ExitCode {
    eprintln!("sensus: {failure}");
    ExitCode::from(failure.exit_code())
}

/// Reads one page.
fn read(
    arguments: &Arguments,
    output: Option<Output>,
    index: usize,
    client: &Arc<Client>,
) -> Outcome {
    let mut json = arguments.job.clone();
    json.set("url", arguments.pages[index].as_str());
    let is_line = arguments.pages.len() > 1 && arguments.output.is_none();
    let is_wrapped = is_line
        || ["json", "timings"]
            .iter()
            .any(|name| !json.get(name).is_null());
    let work = || {
        let (mut job, how) = Job::parse(output, &json)?;
        let number = index as u64 + 1;
        let before = match &arguments.jar {
            Some(path) => kept::read(path)?,
            None => net::Jar::default(),
        };
        let (after, bytes, notes) = if arguments.is_apart {
            let request = worker::Request {
                output: output.map(|output| output.name().to_owned()),
                timeout: job.timeout,
                is_private: job.private,
                job: json.clone(),
                is_wrapped,
                number,
                jar: before,
            };
            let (after, done) = Worker::start(true)?.run(&request);
            let answer = done?;
            let notes = answer.notes.into_iter().map(Cow::Owned).collect();
            (after.unwrap_or(request.jar), answer.body.0, notes)
        } else {
            job.is_last = true;
            let jar = Arc::new(Store::new(before));
            let done = job.run(client, &jar)?;
            let notes = done.notes.iter().map(|note| Cow::Borrowed(*note)).collect();
            let bytes = match is_wrapped {
                true => wrap::envelope(output, done, &how, number)
                    .to_string()
                    .into_bytes(),
                false => wrap::plain(output, done).1,
            };
            let after = std::mem::take(&mut *jar.lock());
            (after, bytes, notes)
        };
        if let Some(path) = &arguments.jar {
            kept::write(path, &after)?;
        }
        Ok((bytes, notes))
    };
    match work() {
        Ok((bytes, notes)) => Outcome {
            bytes,
            failure: None,
            notes,
        },
        Err(failure) => Outcome {
            bytes: match is_wrapped {
                true => wrap::failure(&failure, index as u64 + 1)
                    .to_string()
                    .into_bytes(),
                false => Vec::new(),
            },
            failure: Some(failure),
            notes: Vec::new(),
        },
    }
}

/// Writes what was read from a page.
fn write(arguments: &Arguments, index: usize, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(path) = &arguments.output {
        return std::fs::write(path.replace("{n}", &(index + 1).to_string()), bytes);
    }
    let mut out = std::io::stdout().lock();
    out.write_all(bytes)?;
    if arguments.pages.len() > 1 && !bytes.ends_with(b"\n") {
        out.write_all(b"\n")?;
    }
    out.flush()
}

/// Reads all pages, several at a time, and writes the results in order.
pub fn read_all(arguments: &Arguments, output: Option<Output>) -> ExitCode {
    let count = arguments.pages.len();
    let has_places = arguments
        .output
        .as_ref()
        .is_some_and(|path| path.contains("{n}"));
    if count > 1 && arguments.output.is_some() && !has_places {
        let message = "several pages need {n} in the output path";
        return report(&Failure::new("bad_request", message));
    }
    let client = Arc::new(Client::new(Config::default()));
    let next = AtomicUsize::new(0);
    let worst = Mutex::new(0);
    let done: Mutex<(usize, Vec<Option<Outcome>>)> =
        Mutex::new((0, (0..count).map(|_| None).collect()));
    let finish = |index: usize, outcome: Outcome| {
        let mut done = lock(&done);
        done.1[index] = Some(outcome);
        loop {
            let at = done.0;
            let Some(outcome) = done.1.get_mut(at).and_then(Option::take) else {
                break;
            };
            done.0 += 1;
            for note in &outcome.notes {
                eprintln!("sensus: page {}: {note}", at + 1);
            }
            let mut code = 0;
            if let Some(failure) = &outcome.failure {
                eprintln!("sensus: page {}: {failure}", at + 1);
                code = failure.exit_code();
            }
            if !outcome.bytes.is_empty() || outcome.failure.is_none() {
                if let Err(error) = write(arguments, at, &outcome.bytes) {
                    eprintln!("sensus: {error}");
                    code = code.max(3);
                }
            }
            let mut worst = lock(&worst);
            *worst = code.max(*worst);
        }
    };
    let work = || loop {
        let index = next.fetch_add(1, Ordering::Relaxed);
        if index >= count {
            return;
        }
        finish(index, read(arguments, output, index, &client));
        if index + 1 == count && count == 1 {
            std::process::exit(i32::from(*lock(&worst)));
        }
    };
    std::thread::scope(|scope| {
        for _ in 0..arguments.concurrency.min(count) {
            let thread = std::thread::Builder::new().stack_size(STACK_SIZE);
            if let Err(error) = thread.spawn_scoped(scope, work) {
                eprintln!("sensus: {error}");
            }
        }
    });
    let worst = *lock(&worst);
    ExitCode::from(worst)
}
