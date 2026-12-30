//! Jobs in processes of their own, which can do little else. One process runs
//! one job at a time and is used again for others.

use crate::wrap;
use ipc::{Bytes, Store, Wire, pack_struct};
use job::{Failure, Job, Output};
use json::Json;
use net::{Client, Config, Jar};
use std::io::BufReader;
use std::process::{Child, ExitCode};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

/// The first word of a process that runs jobs.
pub const WORD: &str = "run-jobs";
/// The word after it if pages may not read files.
const NO_FILES: &str = "no-files";
/// How many jobs a process runs before another one takes its place.
const MOST_JOBS: u32 = 64;
/// How much longer than its job a process may take.
const PATIENCE: Duration = Duration::from_secs(5);
/// The size of the stack of a page.
const STACK_SIZE: usize = 16 * 1024 * 1024;

/// A job for another process.
pub struct Request {
    /// The name of what is read, or nothing if the job names it.
    pub output: Option<String>,
    /// The job.
    pub job: Json,
    /// The longest it may take, if that is less than what it says.
    pub timeout: Duration,
    /// Whether hosts in private networks may be asked.
    pub is_private: bool,
    /// Whether the result is wrapped in JSON whatever the job says.
    pub is_wrapped: bool,
    /// The number of the request.
    pub number: u64,
    /// The cookies.
    pub jar: Jar,
}

pack_struct!(Request {
    output,
    job,
    timeout,
    is_private,
    is_wrapped,
    number,
    jar
});

/// What a job gave.
pub struct Answer {
    /// The type of the result.
    pub kind: String,
    /// The result.
    pub body: Bytes,
    /// What people are told.
    pub notes: Vec<String>,
}

pack_struct!(Answer { kind, body, notes });

/// The cookies after a job, and what it gave or the code and message of why
/// not.
type Reply = (Jar, Result<Answer, (String, String)>);

/// A process that runs jobs. It ends with this.
pub struct Worker {
    /// The process.
    child: Child,
    /// Leads to it.
    wire: Wire,
    /// Gives what it answers.
    replies: Receiver<Reply>,
    /// How many jobs it ran.
    count: u32,
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Worker {
    /// Starts a process. `has_files` says whether pages may read files.
    ///
    /// # Errors
    ///
    /// Fails when the system does not start it.
    pub fn start(has_files: bool) -> Result<Worker, Failure> {
        let words = match has_files {
            true => &[WORD][..],
            false => &[WORD, NO_FILES],
        };
        let start = || {
            let mut child = sandbox::command(words)?.spawn()?;
            let gone = || std::io::Error::other("the process has no pipes");
            let input = child.stdin.take().ok_or_else(gone)?;
            let output = child.stdout.take().ok_or_else(gone)?;
            let (sender, replies) = channel();
            let thread = std::thread::Builder::new().stack_size(512 * 1024);
            thread.spawn(move || {
                let mut output = BufReader::new(output);
                while let Some(reply) = ipc::read::<Reply>(&mut output) {
                    if sender.send(reply).is_err() {
                        return;
                    }
                }
            })?;
            Ok(Worker {
                child,
                wire: Wire::new(input)?,
                replies,
                count: 0,
            })
        };
        start().map_err(|error| Failure::io(&error))
    }

    /// Runs a job. Returns the cookies after it, unless the process is gone, and
    /// what it gave.
    pub fn run(&mut self, request: &Request) -> (Option<Jar>, Result<Answer, Failure>) {
        self.count += 1;
        self.wire.send(request);
        match self.replies.recv_timeout(request.timeout + PATIENCE) {
            Ok((jar, done)) => {
                let done = done.map_err(|(code, message)| Failure::named(&code, message));
                (Some(jar), done)
            }
            Err(_) => {
                self.count = MOST_JOBS;
                let failure = Failure::new("internal", "the process of the page is gone");
                (None, Err(failure))
            }
        }
    }

    /// Reports whether it can run another job.
    pub fn is_good(&self) -> bool {
        self.count < MOST_JOBS
    }
}

/// Runs a job here.
fn work(request: Request, client: &Arc<Client>, jar: &Arc<Store<Jar>>) -> Result<Answer, Failure> {
    let output = request.output.as_deref().and_then(Output::named);
    let (mut job, mut how) = Job::parse(output, &request.job)?;
    job.timeout = job.timeout.min(request.timeout);
    job.private = request.is_private;
    how.is_wrapped |= request.is_wrapped;
    let done = job.run(client, jar)?;
    let notes = done.notes.iter().map(|note| (*note).to_owned()).collect();
    let (kind, body) = match how.is_wrapped {
        true => {
            let made = wrap::envelope(output, done, &how, request.number);
            ("application/json", made.to_string().into_bytes())
        }
        false => wrap::plain(output, done),
    };
    Ok(Answer {
        kind: kind.to_owned(),
        body: Bytes(body),
        notes,
    })
}

/// Runs jobs until nobody wants more. `words` are those after [`WORD`].
pub fn run(words: &[String]) -> ExitCode {
    let has_files = words.first().is_none_or(|word| word != NO_FILES);
    let start = || {
        sandbox::enter(&devtools::apart::limits(has_files))?;
        let (input, output) = devtools::apart::pipes()?;
        let wire = Wire::new(output)?;
        let thread = std::thread::Builder::new().stack_size(STACK_SIZE);
        thread.spawn(move || {
            let mut input = BufReader::new(input);
            let client = Arc::new(Client::new(Config::default()));
            while let Some(mut request) = ipc::read::<Request>(&mut input) {
                let jar = Arc::new(Store::new(std::mem::take(&mut request.jar)));
                let done = work(request, &client, &jar);
                let done = done.map_err(|failure| (failure.code.to_owned(), failure.message));
                let after = std::mem::take(&mut *jar.lock());
                wire.send(&(after, done));
            }
        })
    };
    match start().map(std::thread::JoinHandle::join) {
        Ok(_) => std::process::exit(0),
        Err(error) => {
            eprintln!("sensus: the process of a page cannot be made safe: {error}");
            ExitCode::FAILURE
        }
    }
}
