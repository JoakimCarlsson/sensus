//! The side of the browser: starts processes for pages, listens to them and
//! keeps what they share.

#[cfg(target_os = "linux")]
use super::NURSERY;
use super::{Hatch, JAR, NO_FILES, News, Order, Programs, Question, Setup, WORD};
use crate::agent::{Host, Note};
use crate::browser::Browser;
use crate::message::Sink;
#[cfg(target_os = "linux")]
use font::Stamp;
use ipc::{Bytes, Ledger, Lender, Lending, Store, Wire, to_bytes};
use json::Json;
use net::Jar;
use page::Settings;
#[cfg(target_os = "linux")]
use sandbox::nursery::{Handle, Nursery};
use std::collections::HashMap;
use std::fs::File;
#[cfg(unix)]
use std::os::fd::OwnedFd;
#[cfg(windows)]
use std::os::windows::io::OwnedHandle;
use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Instant;
use url::Url;
use web::shared::{AREA, Shared, lock};

/// The number of the browser itself among those that share values.
const OWN: u32 = 0;
/// The size of the stack of a thread that listens.
const STACK_SIZE: usize = 512 * 1024;
/// The groups of processors that new pages keep to, with the process of the page
/// and when it began.
static GROUPS: Mutex<Vec<(u32, u32, Instant)>> = Mutex::new(Vec::new());

/// Returns the first group of processors that no other new page keeps to, since
/// that one was used last and runs at full speed.
fn take_group(process: u32) -> u32 {
    let mut groups = lock(&GROUPS);
    groups.retain(|(.., start)| start.elapsed() < super::GATHERED);
    let is_free = |group: &u32| groups.iter().all(|(own, ..)| own != group);
    let group = (0..).find(is_free).unwrap_or_default();
    groups.push((group, process, Instant::now()));
    group
}

/// A shared value for the browser, or nothing if it is wanted back.
type Lent = (String, Option<Vec<u8>>);

/// What the pages of a browser context share, and which process has what.
pub struct Bank {
    /// All that changes.
    desk: Mutex<Desk>,
    /// What the browser itself has of it.
    own: OnceLock<(Weak<Shared>, Weak<Store<Jar>>)>,
}

/// Who has what, and how to reach everybody.
#[derive(Default)]
struct Desk {
    /// Who has what.
    ledger: Ledger,
    /// The processes by number.
    members: HashMap<u32, Wire>,
    /// Leads to the thread that takes values for the browser.
    own: Option<Sender<Lent>>,
    /// What processes show each other, by name.
    board: HashMap<String, Bytes>,
}

impl Desk {
    /// Tells everybody who is there.
    fn show_members(&self) {
        let numbers: Vec<u32> = self.members.keys().copied().chain([OWN]).collect();
        for member in self.members.values() {
            member.send(&Order::Live(numbers.clone()));
        }
    }

    /// Passes a word on from a process to another one or all others.
    fn pass(&self, from: u32, to: Option<u32>, word: &Bytes) {
        for (who, member) in &self.members {
            if *who != from && to.is_none_or(|to| to == *who) {
                member.send(&Order::Word(word.clone()));
            }
        }
    }

    /// Tells everybody what they have to know about a value.
    fn tell(&self, name: &str, told: Vec<(u32, Lending)>) {
        for (who, what) in told {
            let value = match what {
                Lending::Take(value) => Some(value),
                Lending::Return => None,
            };
            if who == OWN {
                if let Some(own) = &self.own {
                    let _ = own.send((name.to_owned(), value));
                }
            } else if let Some(member) = self.members.get(&who) {
                member.send(&Order::Lend(name.to_owned(), value.map(Bytes)));
            }
        }
    }
}

impl Bank {
    /// Makes what the pages of a context share.
    pub fn open() -> (Arc<Bank>, Arc<Shared>, Arc<Store<Jar>>) {
        let bank = Arc::new(Bank {
            desk: Mutex::default(),
            own: OnceLock::new(),
        });
        let lender: Arc<dyn Lender> = bank.clone();
        let shared = Arc::new(Shared::lent(Arc::clone(&lender)));
        let jar = Arc::new(Store::lent(lender, JAR));
        let own = (Arc::downgrade(&shared), Arc::downgrade(&jar));
        let _ = bank.own.set(own);
        (bank, shared, jar)
    }

    /// Makes all stored texts known to the browser, which can then list them.
    pub fn gather(&self, shared: &Shared) {
        let names = lock(&self.desk).ledger.names(AREA);
        for name in names {
            shared.area(name.trim_start_matches(AREA));
        }
    }

    /// Lets a process share the values.
    fn join(&self, who: u32, wire: &Wire) {
        let mut desk = lock(&self.desk);
        for (name, value) in &desk.board {
            wire.send(&Order::Board(name.clone(), Some(value.clone())));
        }
        desk.members.insert(who, wire.clone());
        desk.show_members();
    }

    /// Notes that a process is gone.
    fn leave(&self, who: u32) {
        let mut desk = lock(&self.desk);
        desk.members.remove(&who);
        desk.show_members();
        for (name, who, what) in desk.ledger.leave(who) {
            desk.tell(&name, vec![(who, what)]);
        }
    }

    /// Lets a process have a value as soon as the others gave it back.
    fn want(&self, name: &str, who: u32) {
        let mut desk = lock(&self.desk);
        let told = desk.ledger.ask(name, who);
        desk.tell(name, told);
    }

    /// Takes a value back.
    fn take_back(&self, name: &str, who: u32, value: Vec<u8>) {
        let mut desk = lock(&self.desk);
        let told = desk.ledger.give(name, who, value);
        desk.tell(name, told);
    }

    /// Starts the thread that takes values for the browser itself. It must not
    /// be one that asks for them.
    fn attend(&self) {
        let mut desk = lock(&self.desk);
        let Some((shared, jar)) = self.own.get().filter(|_| desk.own.is_none()) else {
            return;
        };
        let (sender, receiver) = channel::<Lent>();
        let (shared, jar) = (Weak::clone(shared), Weak::clone(jar));
        let work = move || {
            for (name, value) in receiver {
                if name != JAR {
                    if let Some(shared) = shared.upgrade() {
                        shared.lend(&name, value.as_deref());
                    }
                } else if let Some(jar) = jar.upgrade() {
                    jar.settle(value.as_deref());
                }
            }
        };
        let thread = std::thread::Builder::new().name("bank".to_owned());
        if thread.stack_size(STACK_SIZE).spawn(work).is_ok() {
            desk.own = Some(sender);
        }
    }
}

impl Lender for Bank {
    fn ask(&self, name: &str) {
        self.attend();
        self.want(name, OWN);
    }

    fn give(&self, name: &str, value: Vec<u8>) {
        self.take_back(name, OWN, value);
    }

    fn copy(&self, name: &str, value: Vec<u8>) {
        lock(&self.desk).ledger.copy(name, OWN, value);
    }
}

/// A process as the system knows it.
enum Body {
    /// One that was started.
    Started(Child),
    /// A copy of the nursery, which looks after it.
    #[cfg(target_os = "linux")]
    Copied(Handle),
}

impl Body {
    /// Ends the process, if it still runs.
    fn kill(&mut self) {
        match self {
            Body::Started(child) => {
                let _ = child.kill();
            }
            #[cfg(target_os = "linux")]
            Body::Copied(handle) => handle.kill(),
        }
    }

    /// Waits until it ended, so that the system forgets it.
    fn wait(&mut self) {
        match self {
            Body::Started(child) => {
                let _ = child.wait();
            }
            #[cfg(target_os = "linux")]
            Body::Copied(_) => {}
        }
    }
}

/// Starts the processes of pages.
#[derive(Default)]
pub struct Nest {
    /// How many it started.
    count: usize,
    /// What is copied from the third one on, once it is ready, with the fonts it
    /// knows. Whoever has a single page does not pay for it.
    #[cfg(target_os = "linux")]
    nursery: Option<(Nursery, Stamp)>,
    /// Whether copies cannot be made here.
    #[cfg(target_os = "linux")]
    is_barren: bool,
}

/// A process with its input and output.
type Hatchling = (Body, File, File);

impl Nest {
    /// Copies the nursery. Returns nothing if there is none yet; one is started
    /// where it is worth it and where the fonts have changed.
    #[cfg(target_os = "linux")]
    fn copy(&mut self, has_files: bool) -> Option<Hatchling> {
        if self.count < 3 || self.is_barren {
            return None;
        }
        let is_stale = self.nursery.as_ref().map(|(_, fonts)| !fonts.is_current());
        if is_stale == Some(true) {
            font::System::prepare();
        }
        if is_stale != Some(false) {
            let fonts = Stamp::now();
            let nursery = Nursery::start(&[NURSERY]).ok();
            self.nursery = nursery.map(|nursery| (nursery, fonts));
        }
        let made = self.nursery.as_mut().and_then(|(nursery, _)| {
            let is_ready = nursery.is_ready().ok()?;
            match is_ready {
                true => nursery.copy(has_files.into()).ok().map(Some),
                false => Some(None),
            }
        });
        if made.is_none() {
            self.nursery = None;
            self.is_barren = true;
        }
        let copy = made.flatten()?;
        Some((Body::Copied(copy.handle), copy.input, copy.output))
    }

    /// Starts a process. Returns it with its input and output.
    ///
    /// # Errors
    ///
    /// Fails when the system does not start it.
    fn start(&mut self, has_files: bool) -> std::io::Result<Hatchling> {
        self.count += 1;
        #[cfg(target_os = "linux")]
        if let Some(copy) = self.copy(has_files) {
            return Ok(copy);
        }
        let words = match has_files {
            true => &[WORD][..],
            false => &[WORD, NO_FILES],
        };
        let mut child = sandbox::command(words)?.spawn()?;
        let gone = || std::io::Error::other("the process has no pipes");
        let input = child.stdin.take().ok_or_else(gone)?;
        let output = child.stdout.take().ok_or_else(gone)?;
        #[cfg(unix)]
        let (input, output) = (OwnedFd::from(input), OwnedFd::from(output));
        #[cfg(windows)]
        let (input, output) = (OwnedHandle::from(input), OwnedHandle::from(output));
        Ok((Body::Started(child), input.into(), output.into()))
    }
}

/// A process that runs a page.
pub struct Process {
    /// Its number.
    number: u32,
    /// The process, which ends with this.
    child: Arc<Mutex<Body>>,
    /// Leads to it.
    wire: Wire,
    /// Where messages for clients go, by their numbers.
    lines: Mutex<HashMap<u32, Sink>>,
    /// Told the place of the first window of its page.
    made: Mutex<Option<Sender<u32>>>,
    /// What its pages share with others.
    bank: Arc<OnceLock<Arc<Bank>>>,
    /// Whether it is gone.
    is_gone: AtomicBool,
}

impl Drop for Process {
    fn drop(&mut self) {
        lock(&self.child).kill();
    }
}

impl Process {
    /// Starts a process that waits for its page.
    ///
    /// # Errors
    ///
    /// Fails when the system does not start it.
    pub fn start(
        nest: &mut Nest,
        browser: Weak<Browser>,
        settings: &Settings,
    ) -> std::io::Result<Arc<Process>> {
        static LAST: AtomicU32 = AtomicU32::new(OWN);
        let (child, input, output) = nest.start(settings.origins.is_none())?;
        let process = Arc::new(Process {
            number: LAST.fetch_add(1, Ordering::Relaxed) + 1,
            child: Arc::new(Mutex::new(child)),
            wire: Wire::new(input)?,
            lines: Mutex::default(),
            made: Mutex::default(),
            bank: Arc::default(),
            is_gone: AtomicBool::new(false),
        });
        let listener = Listener {
            browser,
            console: settings.console.clone(),
            child: Arc::clone(&process.child),
            process: Arc::downgrade(&process),
            number: process.number,
            bank: Arc::clone(&process.bank),
        };
        let thread = std::thread::Builder::new().name("process".to_owned());
        thread
            .stack_size(STACK_SIZE)
            .spawn(move || listener.listen(output))?;
        Ok(process)
    }

    /// Reports whether it is gone.
    pub fn is_gone(&self) -> bool {
        self.is_gone.load(Ordering::Acquire)
    }

    /// Tells it how its pages are made and what they share.
    fn begin(&self, settings: &Settings, bank: &Arc<Bank>, is_whole: bool) {
        let _ = self.bank.set(Arc::clone(bank));
        let setup = Setup::new(self.number, settings, is_whole, take_group(self.number));
        self.wire.send(&Order::Begin(setup));
        bank.join(self.number, &self.wire);
    }

    /// Makes its page. Returns what gives the place of its first window, or
    /// nothing if the process ends before that.
    pub fn open(
        &self,
        settings: &Settings,
        bank: &Arc<Bank>,
        is_whole: bool,
        engine: u32,
        url: Option<String>,
    ) -> Receiver<u32> {
        let (sender, receiver) = channel();
        *lock(&self.made) = Some(sender);
        self.begin(settings, bank, is_whole);
        self.wire.send(&Order::Page(engine, url));
        if self.is_gone() {
            lock(&self.made).take();
        }
        receiver
    }

    /// Makes the service worker of an extension: its address, whether it is a
    /// module and what runs before it.
    pub fn hatch(
        &self,
        settings: &Settings,
        bank: &Arc<Bank>,
        engine: u32,
        (url, is_module, prelude): (Url, bool, String),
    ) {
        self.begin(settings, bank, false);
        let order = Order::Background(engine, url.to_string(), is_module, prelude);
        self.wire.send(&order);
    }

    /// Leaves something for a page or worker in it.
    pub fn put(&self, engine: u32, note: Note) {
        if let Note::Attach { line, .. } = &note {
            lock(&self.lines).insert(line.number, Arc::clone(&line.send));
        }
        self.wire.send(&Order::Note(engine, note));
    }

    /// Tells it where the files of an extension are, or that it was removed.
    pub fn package(&self, name: &str, folder: Option<&str>) {
        let folder = folder.map(str::to_owned);
        self.wire.send(&Order::Package(name.to_owned(), folder));
    }

    /// Passes on a command about devices.
    pub fn emulate(&self, name: &str, params: &Json) {
        self.wire
            .send(&Order::Devices(name.to_owned(), params.clone()));
    }
}

/// Listens to a process.
struct Listener {
    /// The browser.
    browser: Weak<Browser>,
    /// Is told what pages write to the console.
    console: Option<page::Console>,
    /// The process as the system knows it.
    child: Arc<Mutex<Body>>,
    /// The process, unless nobody needs it anymore.
    process: Weak<Process>,
    /// Its number.
    number: u32,
    /// What its pages share with others.
    bank: Arc<OnceLock<Arc<Bank>>>,
}

impl Listener {
    /// Takes care of what the process says until it ends.
    fn listen(self, output: File) {
        let mut output = std::io::BufReader::with_capacity(64 * 1024, output);
        while let Some(news) = ipc::read::<News>(&mut output) {
            let (Some(browser), Some(process)) = (self.browser.upgrade(), self.process.upgrade())
            else {
                break;
            };
            self.hear(&browser, &process, news);
        }
        if let Some(bank) = self.bank.get() {
            bank.leave(self.number);
        }
        if let Some(process) = self.process.upgrade() {
            process.is_gone.store(true, Ordering::Release);
            lock(&process.made).take();
            if let Some(browser) = self.browser.upgrade() {
                browser.lost(&process);
            }
        }
        let mut child = lock(&self.child);
        child.kill();
        child.wait();
    }

    /// Takes care of one thing the process says. Numbers of pages it does not
    /// run are of no use to it.
    fn hear(&self, browser: &Browser, process: &Process, news: News) {
        let lent = |act: &dyn Fn(&Bank)| {
            if let Some(bank) = process.bank.get() {
                act(bank);
            }
        };
        let engine = match &news {
            News::Made(engine, _) | News::Ended(engine) => Some(*engine),
            News::Changed(spot, ..)
            | News::DownloadBegins(spot, ..)
            | News::DownloadFailed(spot, ..)
            | News::Downloaded(spot, ..)
            | News::Joined(spot)
            | News::Closed(spot)
            | News::Crashed(spot)
            | News::Activated(spot) => Some(spot.0),
            News::Question(_, question) => Some(match question {
                Question::Opened(spot, ..) | Question::Isolated(spot, ..) => spot.0,
                Question::Hatched(hatch) => hatch.engine,
                Question::Programs(engine, ..) => *engine,
            }),
            _ => None,
        };
        let is_first = matches!(news, News::Made(..));
        if !is_first && engine.is_some_and(|engine| !browser.is_run_by(engine, process)) {
            if let News::Question(ticket, question) = news {
                let answer = match question {
                    Question::Opened(..) | Question::Isolated(..) => to_bytes(&false),
                    Question::Hatched(_) => to_bytes(&None::<u32>),
                    Question::Programs(..) => to_bytes(&Programs::new()),
                };
                process.wire.send(&Order::Reply(ticket, Bytes(answer)));
            }
            return;
        }
        match news {
            News::Made(_, place) => {
                if let Some(made) = lock(&process.made).take() {
                    let _ = made.send(place);
                }
            }
            News::Message(line, text) => {
                let send = lock(&process.lines).get(&line).cloned();
                if let Some(send) = send {
                    send(text);
                }
            }
            News::Console(level, text) => {
                if let Some(console) = &self.console {
                    console(&level, &text);
                }
            }
            News::Question(ticket, question) => {
                let answer = Listener::answer(browser, process, question);
                process.wire.send(&Order::Reply(ticket, Bytes(answer)));
            }
            News::Want(name) => lent(&|bank| bank.want(&name, process.number)),
            News::Give(name, value) => {
                lent(&|bank| bank.take_back(&name, process.number, value.0.clone()));
            }
            News::Copy(name, value) => lent(&|bank| {
                let mut desk = lock(&bank.desk);
                desk.ledger.copy(&name, process.number, value.0.clone());
            }),
            News::Word(to, word) => {
                lent(&|bank| lock(&bank.desk).pass(process.number, to, &word));
            }
            News::Board(name, value) => lent(&|bank| {
                let mut desk = lock(&bank.desk);
                for (who, member) in &desk.members {
                    if *who != process.number {
                        member.send(&Order::Board(name.clone(), value.clone()));
                    }
                }
                match &value {
                    Some(value) => desk.board.insert(name.clone(), value.clone()),
                    None => desk.board.remove(&name),
                };
            }),
            News::Changed((engine, place), title, url) => {
                browser.changed(engine, place, &title, &url);
            }
            News::DownloadBegins((engine, place), url, name) => {
                browser.download_begins(engine, place, &url, &name);
            }
            News::DownloadFailed((engine, place), url, name) => {
                browser.download_failed(engine, place, &url, &name);
            }
            News::Downloaded((engine, place), url, name, body) => {
                browser.downloaded(engine, place, &url, &name, &body.0);
            }
            News::Joined((engine, place)) => browser.joined(engine, place),
            News::Closed((engine, place)) => {
                lock(&GROUPS).retain(|(_, owner, _)| *owner != process.number);
                browser.closed(engine, place);
            }
            News::Crashed((engine, place)) => browser.crashed(engine, place),
            News::Activated((engine, place)) => browser.activated(engine, place),
            News::Ended(engine) => browser.ended(engine),
        }
    }

    /// Answers a question of the process.
    fn answer(browser: &Browser, process: &Process, question: Question) -> Vec<u8> {
        match question {
            Question::Opened((engine, place), opener, url) => {
                to_bytes(&browser.opened(engine, place, opener, &url))
            }
            Question::Isolated((engine, place), parent, around, url) => {
                to_bytes(&browser.isolated(engine, place, parent, around, &url))
            }
            Question::Hatched(hatch) => to_bytes(&browser.hatched(&hatch, process)),
            Question::Programs(engine, url, is_top) => {
                let url = Url::parse(&url, None);
                let found = url.map(|url| browser.programs(engine, &url, is_top));
                to_bytes(&found.unwrap_or_default())
            }
        }
    }
}

impl Hatch {
    /// Describes a worker an agent makes.
    pub fn new(agent: &crate::agent::Agent, start: &web::worker::Start) -> Hatch {
        let web = agent.web();
        let place = web.place_number(web.realm().global);
        Hatch {
            engine: agent.engine,
            place: agent.root_of(place),
            owner: agent.frame_id(place),
            is_service: start.is_service(),
            is_shared: start.is_shared(),
            url: start.url().to_string(),
            name: start.name().to_owned(),
        }
    }
}
