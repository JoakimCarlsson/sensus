//! The side of a page: a process that runs one with its popups and workers and
//! tells the browser about them.

use super::{Hatch, JAR, NO_FILES, News, Order, Programs, Question, Setup, switches};
use crate::agent::{Agent, Host, Link, Note};
use crate::browser::follow;
use crate::crew::Crew;
use crate::extensions::Program;
use ipc::{Bytes, Lender, Pack, Store, Wire, from_bytes};
use net::{Client, Config, Jar};
use page::{Loader, Page, Settings};
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::thread::Thread;
use std::time::{Duration, Instant};
use url::Url;
use web::shared::{Shared, Whither, lock};

/// How long a change is held back before others get a copy of it.
const DELAY: Duration = Duration::from_millis(100);
/// How long a page may take to notice that it is to be closed.
const PATIENCE: Duration = Duration::from_secs(5);

/// The process.
struct Den {
    /// Itself, for the threads of pages.
    this: Weak<Den>,
    /// Leads to the browser.
    wire: Wire,
    /// Leads to pages and workers by their numbers.
    links: Mutex<HashMap<u32, Arc<Link>>>,
    /// The number of the last question.
    last: AtomicU32,
    /// Those who wait for answers.
    waiting: Mutex<HashMap<u32, Sender<Vec<u8>>>>,
    /// How many pages and workers run.
    running: AtomicUsize,
    /// The threads of pages and workers.
    crew: Crew,
    /// How pages are made, with the connections and what they share.
    kit: OnceLock<Kit>,
    /// The thread that sends copies of what changed.
    saver: OnceLock<Thread>,
    /// Whether something changed since then.
    is_changed: AtomicBool,
}

/// What all pages of the process are made with.
struct Kit {
    /// How they are made.
    settings: Settings,
    /// The connections.
    client: Arc<Client>,
    /// The cookies.
    jar: Arc<Store<Jar>>,
    /// What else they share.
    shared: Arc<Shared>,
    /// Whether frames of other sites stay parts of their pages.
    is_whole: bool,
    /// Whether there are extensions.
    is_extended: AtomicBool,
}

/// Gives shared values back to the browser and asks for them.
struct Clerk(Weak<Den>);

impl Clerk {
    /// Tells the browser something.
    fn tell(&self, news: &News) {
        if let Some(den) = self.0.upgrade() {
            den.wire.send(news);
        }
    }
}

impl Lender for Clerk {
    fn ask(&self, name: &str) {
        self.tell(&News::Want(name.to_owned()));
    }

    fn give(&self, name: &str, value: Vec<u8>) {
        self.tell(&News::Give(name.to_owned(), Bytes(value)));
    }

    fn copy(&self, name: &str, value: Vec<u8>) {
        self.tell(&News::Copy(name.to_owned(), Bytes(value)));
    }

    fn changed(&self) {
        let Some(den) = self.0.upgrade() else { return };
        if !den.is_changed.swap(true, Ordering::AcqRel)
            && let Some(saver) = den.saver.get()
        {
            saver.unpark();
        }
    }
}

/// Returns the input and output of the process as files.
///
/// # Errors
///
/// Fails when they are closed.
#[cfg(unix)]
pub fn pipes() -> std::io::Result<(File, File)> {
    use std::os::fd::AsFd;
    let input = std::io::stdin().as_fd().try_clone_to_owned()?;
    let output = std::io::stdout().as_fd().try_clone_to_owned()?;
    Ok((input.into(), output.into()))
}

/// Returns the input and output of the process as files.
///
/// # Errors
///
/// Fails when they are closed.
#[cfg(windows)]
pub fn pipes() -> std::io::Result<(File, File)> {
    use std::os::windows::io::AsHandle;
    let input = std::io::stdin().as_handle().try_clone_to_owned()?;
    let output = std::io::stdout().as_handle().try_clone_to_owned()?;
    Ok((input.into(), output.into()))
}

/// Gives up what pages have no use for, then runs the one the browser asks for.
/// `words` are those after [`super::WORD`].
pub fn run(words: &[String]) -> ExitCode {
    match Den::new(words.first().is_none_or(|word| word != NO_FILES)) {
        Ok((den, input)) => den.obey(input),
        Err(error) => fail(&error),
    }
}

/// Tells why a page cannot run here.
fn fail(error: &std::io::Error) -> ExitCode {
    eprintln!("sensus: the process of a page cannot be made safe: {error}");
    ExitCode::FAILURE
}

/// Prepares for pages, then runs one in each copy of this process that the
/// browser asks for.
#[cfg(target_os = "linux")]
pub fn tend() -> ExitCode {
    let work = || {
        warm_up();
        web::window::processors();
        let _ = sandbox::gather(0);
        let den = match sandbox::nursery::tend() {
            Ok(None) => return ExitCode::SUCCESS,
            Ok(Some(word)) => Den::new(word != 0),
            Err(error) => Err(error),
        };
        let done = den.and_then(|(den, input)| {
            let lead = den.crew.enlist();
            let thread = std::thread::Builder::new().name("orders".to_owned());
            let orders = thread.spawn(move || den.obey(input))?;
            lead();
            let _ = orders.join();
            Ok(())
        });
        let code = done.map_or_else(|error| fail(&error), |()| ExitCode::SUCCESS);
        std::process::exit(i32::from(code != ExitCode::SUCCESS))
    };
    let thread = std::thread::Builder::new().name("page".to_owned());
    let thread = thread.stack_size(crate::crew::STACK_SIZE).spawn(work);
    match thread.map(std::thread::JoinHandle::join) {
        Ok(Ok(code)) => code,
        _ => ExitCode::FAILURE,
    }
}

/// Shows a page of our own, so that this thread knows the style sheets, names
/// and fonts all pages need. Its clock shows the real time again afterwards.
#[cfg(target_os = "linux")]
fn warm_up() {
    let Some(url) = Url::parse("http://warm.invalid/", None) else {
        return;
    };
    let mut job = job::Job::new(url, "");
    job.html = Some(include_str!("warm.html").to_owned());
    job.outputs = vec![job::Output::Screenshot];
    job.timeout = PATIENCE;
    let _ = job.run(&Arc::new(Client::new(Config::default())), &Arc::default());
    time::clock::reset();
}

impl Den {
    /// Gives up what pages have no use for. Returns the process with what the
    /// browser says.
    ///
    /// # Errors
    ///
    /// Fails when the system refuses.
    fn new(has_files: bool) -> std::io::Result<(Arc<Den>, impl Read + Send)> {
        sandbox::enter(&super::limits(has_files))?;
        let (input, output) = pipes()?;
        let wire = Wire::new(output)?;
        let den = Arc::new_cyclic(|this| Den {
            this: Weak::clone(this),
            wire,
            links: Mutex::default(),
            last: AtomicU32::new(0),
            waiting: Mutex::default(),
            running: AtomicUsize::new(0),
            crew: Crew::default(),
            kit: OnceLock::new(),
            saver: OnceLock::new(),
            is_changed: AtomicBool::new(false),
        });
        Ok((den, BufReader::with_capacity(64 * 1024, input)))
    }

    /// Does what the browser says until it is gone, then ends the process.
    fn obey(&self, mut input: impl Read) -> ! {
        while let Some(order) = ipc::read::<Order>(&mut input) {
            match order {
                Order::Begin(setup) => self.begin(setup),
                Order::Page(engine, url) => self.open(engine, url),
                Order::Background(engine, url, is_module, prelude) => {
                    self.start_background(engine, &url, is_module, prelude);
                }
                Order::Note(engine, note) => self.pass(engine, note),
                Order::Reply(ticket, answer) => {
                    if let Some(waiting) = lock(&self.waiting).remove(&ticket) {
                        let _ = waiting.send(answer.0);
                    }
                }
                Order::Lend(name, value) => {
                    let value = value.as_ref().map(|value| &value.0[..]);
                    match self.kit.get() {
                        Some(kit) if name == JAR => kit.jar.settle(value),
                        Some(kit) => kit.shared.lend(&name, value),
                        None => {}
                    }
                }
                Order::Devices(name, params) => {
                    web::devices::emulate(&name, &params);
                }
                Order::Word(word) => {
                    if let Some(kit) = self.kit.get() {
                        kit.shared.hear(&word.0);
                    }
                }
                Order::Board(name, value) => {
                    if let Some(kit) = self.kit.get() {
                        let value = value.as_ref().map(|value| &value.0[..]);
                        kit.shared.hear_service(name, value);
                    }
                }
                Order::Live(numbers) => {
                    let is_less = web::shared::set_live(numbers);
                    let shared = self.kit.get().map(|kit| Arc::clone(&kit.shared));
                    if let Some(shared) = shared.filter(|_| is_less) {
                        let thread = std::thread::Builder::new().stack_size(1024 * 1024);
                        let _ = thread.spawn(move || shared.recheck());
                    }
                }
                Order::Package(name, folder) => {
                    match folder {
                        Some(folder) => page::add_package(&name, &folder),
                        None => page::remove_package(&name),
                    }
                    if let Some(kit) = self.kit.get() {
                        kit.is_extended.store(true, Ordering::Release);
                    }
                }
            }
        }
        std::process::exit(0)
    }

    /// Prepares what pages are made with.
    fn begin(&self, setup: Setup) {
        web::window::processors();
        if let Some(release) = sandbox::gather(setup.group as usize) {
            let thread = std::thread::Builder::new().name("release".to_owned());
            let started = thread.stack_size(128 * 1024).spawn(move || {
                std::thread::sleep(super::GATHERED);
                release();
            });
            if started.is_err() {
                release();
            }
        }
        let wire = self.wire.clone();
        let far = move |to, word: Option<Vec<u8>>| {
            let word = word.map(Bytes);
            wire.send(&match to {
                Whither::One(to) => News::Word(Some(to), word.unwrap_or_default()),
                Whither::All => News::Word(None, word.unwrap_or_default()),
                Whither::Board(name) => News::Board(name, word),
            });
        };
        web::shared::join(setup.number, Box::new(far));
        for (own, is_on) in switches().iter().zip(&setup.switches) {
            own.store(*is_on, Ordering::Relaxed);
        }
        for (name, folder) in &setup.packages {
            page::add_package(name, folder);
        }
        let this = Weak::clone(&self.this);
        let console: page::Console = Arc::new(move |level: &str, text: &str| {
            if let Some(den) = this.upgrade() {
                den.wire
                    .send(&News::Console(level.to_owned(), text.to_owned()));
            }
        });
        let config = Config {
            hosts: setup.hosts,
            keys: setup.keys.into(),
        };
        let lender: Arc<dyn Lender> = Arc::new(Clerk(Weak::clone(&self.this)));
        let _ = self.kit.set(Kit {
            client: Arc::new(Client::new(config.clone())),
            settings: Settings {
                config,
                user_agent: setup.user_agent,
                language: setup.language,
                headers: setup.headers,
                proxy: setup.proxy,
                size: setup.size,
                insecure: setup.is_insecure,
                private: setup.is_private,
                console: setup.has_console.then_some(console),
                answer: None,
                origins: setup.origins,
            },
            jar: Arc::new(Store::lent(Arc::clone(&lender), JAR)),
            shared: Arc::new(Shared::lent(lender)),
            is_whole: setup.is_whole,
            is_extended: AtomicBool::new(!setup.packages.is_empty()),
        });
        let this = Weak::clone(&self.this);
        let thread = std::thread::Builder::new().name("saver".to_owned());
        let saver = thread.stack_size(1024 * 1024).spawn(move || {
            let mut delay = DELAY;
            loop {
                std::thread::park();
                let Some(den) = this.upgrade() else { return };
                if den.is_changed.load(Ordering::Acquire) {
                    std::thread::sleep(delay);
                    let start = Instant::now();
                    den.is_changed.store(false, Ordering::Release);
                    den.save();
                    delay = DELAY.max(start.elapsed() * 20);
                }
            }
        });
        if let Ok(saver) = saver {
            let _ = self.saver.set(saver.thread().clone());
        }
    }

    /// Sends copies of what changed.
    fn save(&self) {
        if let Some(kit) = self.kit.get() {
            kit.jar.save();
            kit.shared.save();
        }
    }

    /// Returns what leads to a page or worker.
    fn link(&self, engine: u32) -> Arc<Link> {
        Arc::clone(lock(&self.links).entry(engine).or_default())
    }

    /// Passes something on to a page or worker.
    fn pass(&self, engine: u32, mut note: Note) {
        if let Note::Attach { line, .. } = &mut note {
            let (wire, number) = (self.wire.clone(), line.number);
            line.send = Arc::new(move |text| wire.send(&News::Message(number, text)));
        }
        let link = self.link(engine);
        if matches!(note, Note::Close(_) | Note::Quit) {
            let watched = Arc::downgrade(&link);
            let watch = move || {
                std::thread::sleep(PATIENCE);
                if watched.upgrade().is_some_and(|link| link.is_stuck()) {
                    std::process::exit(1);
                }
            };
            let thread = std::thread::Builder::new().stack_size(128 * 1024);
            let _ = thread.spawn(watch);
        }
        link.put(note);
    }

    /// Runs something in a thread of its own; it counts as a page until then.
    fn run(&self, engine: u32, work: impl FnOnce(&Arc<Den>, Arc<Link>) + Send + 'static) {
        self.running.fetch_add(1, Ordering::AcqRel);
        let (this, link) = (Weak::clone(&self.this), self.link(engine));
        let started = self.crew.run(move || {
            if let Some(den) = this.upgrade() {
                work(&den, link);
            }
        });
        if started.is_err() {
            self.ended(engine);
        }
    }

    /// Makes a page.
    fn open(&self, engine: u32, url: Option<String>) {
        self.run(engine, move |den, link| {
            let kit = den.kit.get().expect("it came first");
            let page = Page::with(
                kit.settings.clone(),
                Arc::clone(&kit.client),
                Arc::clone(&kit.jar),
                Arc::clone(&kit.shared),
            );
            let agent = Agent::new(page, engine, link, den.clone(), None, false);
            *agent.start.borrow_mut() = url.and_then(|url| Url::parse(&url, None));
            agent.loader().overrides.borrow_mut().cache = Some(Arc::default());
            let place = agent.kept.frames.borrow()[0].place;
            den.wire.send(&News::Made(engine, place));
            follow(&agent);
        });
    }

    /// Makes the service worker of an extension.
    fn start_background(&self, engine: u32, url: &str, is_module: bool, prelude: String) {
        let Some(url) = Url::parse(url, None) else {
            return;
        };
        self.run(engine, move |den, link| {
            let kit = den.kit.get().expect("it came first");
            let shared = Arc::clone(&kit.shared);
            let start = web::worker::Start::extension(url, is_module, shared, prelude);
            let (client, jar) = (Arc::clone(&kit.client), Arc::clone(&kit.jar));
            let page = Page::worker(Loader::with(kit.settings.clone(), client, jar), start);
            let owner = Some(String::new());
            follow(&Agent::new(page, engine, link, den.clone(), owner, false));
        });
    }

    /// Asks the browser something and waits for the answer.
    fn ask<A: Pack>(&self, question: Question) -> Option<A> {
        let ticket = self.last.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = channel();
        lock(&self.waiting).insert(ticket, sender);
        self.wire.send(&News::Question(ticket, question));
        from_bytes(&receiver.recv().ok()?)
    }
}

impl Host for Den {
    fn opened(&self, engine: u32, place: u32, opener: Option<u32>, url: &str) -> bool {
        self.ask(Question::Opened((engine, place), opener, url.to_owned()))
            .unwrap_or_default()
    }

    fn changed(&self, engine: u32, place: u32, title: &str, url: &str) {
        let news = News::Changed((engine, place), title.to_owned(), url.to_owned());
        self.wire.send(&news);
    }

    fn download_begins(&self, engine: u32, place: u32, url: &str, name: &str) {
        let news = News::DownloadBegins((engine, place), url.to_owned(), name.to_owned());
        self.wire.send(&news);
    }

    fn download_failed(&self, engine: u32, place: u32, url: &str, name: &str) {
        let news = News::DownloadFailed((engine, place), url.to_owned(), name.to_owned());
        self.wire.send(&news);
    }

    fn downloaded(&self, engine: u32, place: u32, url: &str, name: &str, body: &[u8]) {
        self.wire.send(&News::Downloaded(
            (engine, place),
            url.to_owned(),
            name.to_owned(),
            Bytes(body.to_vec()),
        ));
    }

    fn spawned(&self, agent: &Agent, start: web::worker::Start) {
        let hatch = Hatch::new(agent, &start);
        let (owner, is_apart) = (hatch.owner.clone(), hatch.is_shared || hatch.is_service);
        let Some(Some(engine)) = self.ask::<Option<u32>>(Question::Hatched(hatch)) else {
            return;
        };
        let link = self.link(engine);
        agent.adopt(&link, engine, is_apart);
        let twin = agent.loader().twin();
        self.run(engine, move |den, link| {
            let page = Page::worker(twin(), start);
            let host: Arc<dyn Host> = den.clone();
            follow(&Agent::new(page, engine, link, host, Some(owner), is_apart));
        });
    }

    fn isolated(&self, engine: u32, place: u32, parent: u32, around: u32, url: &str) -> bool {
        self.ask(Question::Isolated(
            (engine, place),
            parent,
            around,
            url.to_owned(),
        ))
        .unwrap_or_default()
    }

    fn splits_frames(&self) -> bool {
        self.kit.get().is_some_and(|kit| !kit.is_whole)
    }

    fn joined(&self, engine: u32, place: u32) {
        self.wire.send(&News::Joined((engine, place)));
    }

    fn closed(&self, engine: u32, place: u32) {
        self.save();
        self.wire.send(&News::Closed((engine, place)));
    }

    fn programs(&self, engine: u32, address: &Url, is_top: bool) -> Vec<Program> {
        let is_extended = |kit: &Kit| kit.is_extended.load(Ordering::Acquire);
        if !self.kit.get().is_some_and(is_extended) {
            return Vec::new();
        }
        self.ask::<Programs>(Question::Programs(engine, address.to_string(), is_top))
            .unwrap_or_default()
    }

    fn crashed(&self, engine: u32, place: u32) {
        self.wire.send(&News::Crashed((engine, place)));
    }

    fn dismissed(&self, engine: u32) {
        self.wire.send(&News::Ended(engine));
    }

    fn ended(&self, engine: u32) {
        lock(&self.links).remove(&engine);
        self.save();
        self.wire.send(&News::Ended(engine));
        if self.running.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.wire.flush();
            std::process::exit(0);
        }
    }

    fn activated(&self, engine: u32, place: u32) {
        self.wire.send(&News::Activated((engine, place)));
    }
}
