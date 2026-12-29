//! The thread that runs all connections.

use crate::connection::{Step, Wire};
use crate::hsts::Hosts;
use crate::http1::{Item, Reader, write_request};
use crate::http2::{Http2, StreamEvent};
use crate::sys::{Interest, Poller, Readiness, Waker, start_connect};
use crate::{Ending, Error, Event, KeyHash, Proxy, ProxyKind, Request, Timing, TlsInfo};
use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

/// Connections to one host at the same time, as browsers have it.
const PER_HOST: usize = 6;
/// How long one address may take when there is another to try.
const ADDRESS_TIMEOUT: Duration = Duration::from_secs(3);
/// How long connecting may take in all.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// How long an unused connection is kept.
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// How long the address of a name is remembered.
const LOOKUP_LIFE: Duration = Duration::from_secs(60);
/// The number the waker is registered with.
const WAKER: u64 = u64::MAX;

/// Receives what happens to a request, on the network thread.
type Sink = Box<dyn FnMut(Event) + Send>;

/// Whether servers are not offered HTTP/2.
pub static HTTP1_ONLY: AtomicBool = AtomicBool::new(false);

/// Settings for all requests of a client.
#[derive(Clone, Default, Debug)]
pub struct Config {
    /// Addresses for names; a name that starts with a dot stands for all names
    /// that end with it.
    pub hosts: Vec<(String, IpAddr)>,
    /// The hashes of public keys whose certificates are always accepted.
    pub keys: Arc<[KeyHash]>,
}

/// Something for the network thread to do.
enum Command {
    /// Send a request.
    Start(Box<Job>),
    /// Answer a request without sending it.
    Answer(Box<Job>, Box<crate::Head>),
    /// Send bytes on an upgraded connection.
    Write(u64, Vec<u8>),
    /// Forget a request.
    Cancel(u64),
    /// So many bytes of a body were of use, or all that will come if none are
    /// named.
    Took(u64, Option<usize>),
    /// Use the addresses of a host.
    Resolved(String, Vec<IpAddr>),
    /// End the thread.
    Stop,
}

/// What both sides see.
struct Shared {
    /// Work for the network thread.
    commands: Mutex<Vec<Command>>,
    /// Wakes the network thread.
    waker: Waker,
    /// The number of the next request.
    next: AtomicU64,
}

impl Shared {
    /// Hands work to the network thread.
    fn send(&self, command: Command) {
        let mut commands = self.lock();
        commands.push(command);
        if commands.len() == 1 {
            self.waker.wake();
        }
    }

    /// Returns the queue.
    fn lock(&self) -> MutexGuard<'_, Vec<Command>> {
        self.commands.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Sends requests. Dropping it ends all of them.
pub struct Client {
    /// What the network thread sees too.
    shared: Arc<Shared>,
    /// The hosts that asked to be reached only with encryption.
    hosts: Arc<Mutex<Hosts>>,
}

/// A request in progress.
#[derive(Clone)]
pub struct Handle {
    /// What the network thread sees too.
    shared: Arc<Shared>,
    /// The number of the request.
    id: u64,
}

impl Handle {
    /// Gives the request up. Events that are on their way may still come.
    pub fn cancel(&self) {
        self.shared.send(Command::Cancel(self.id));
    }

    /// Tells that so many bytes of the body were of use, so that as many more may
    /// come. Without a number there is no limit from now on.
    pub fn took(&self, count: Option<usize>) {
        self.shared.send(Command::Took(self.id, count));
    }

    /// Sends bytes on an upgraded connection.
    pub fn write(&self, bytes: Vec<u8>) {
        self.shared.send(Command::Write(self.id, bytes));
    }
}

impl Client {
    /// Starts the network thread.
    ///
    /// # Panics
    ///
    /// Panics when the system has no room for a thread or a file.
    pub fn new(config: Config) -> Self {
        let shared = Arc::new(Shared {
            commands: Mutex::default(),
            waker: Waker::new().expect("a process can have one more file"),
            next: AtomicU64::new(1),
        });
        let poller = Poller::new().expect("a process can have one more file");
        let interest = Interest {
            read: true,
            write: false,
        };
        poller
            .add(&shared.waker, WAKER, interest)
            .expect("a new waker can be watched");
        let driver = Driver {
            shared: shared.clone(),
            config,
            poller,
            connections: HashMap::new(),
            next: 0,
            groups: HashMap::new(),
            lookups: HashMap::new(),
            buffer: vec![0; 64 * 1024].into_boxed_slice(),
        };
        thread::Builder::new()
            .name("net".into())
            .stack_size(512 * 1024)
            .spawn(move || driver.run())
            .expect("a process can have one more thread");
        Client {
            shared,
            hosts: Arc::default(),
        }
    }

    /// Sends a request. `sink` is called on the network thread and must not
    /// block.
    pub fn start(
        &self,
        mut request: Request,
        mut sink: impl FnMut(Event) + Send + 'static,
    ) -> Handle {
        let id = self.shared.next.fetch_add(1, Ordering::Relaxed);
        let known = self.hosts.lock().unwrap_or_else(PoisonError::into_inner);
        let upgrade = known.upgrade(&request.url);
        drop(known);
        let key = Key::new(&request);
        if key.login.is_some() {
            request.headers.remove("proxy-authorization");
        }
        let hosts = Arc::clone(&self.hosts);
        let asked =
            (request.url.scheme() == "https" && !request.insecure).then(|| request.url.clone());
        let job = Box::new(Job {
            id,
            key,
            request,
            sink: Box::new(move |event| {
                if let (Some(url), Event::Head(head)) = (&asked, &event) {
                    let mut known = hosts.lock().unwrap_or_else(PoisonError::into_inner);
                    known.note(url, head);
                }
                sink(event);
            }),
            queued: Instant::now(),
            sent: None,
            interim: None,
            begun: None,
            answered: false,
            retried: false,
            ahead: 0,
        });
        self.shared.send(match upgrade {
            Some(head) => Command::Answer(job, Box::new(head)),
            None => Command::Start(job),
        });
        Handle {
            shared: self.shared.clone(),
            id,
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.shared.send(Command::Stop);
    }
}

/// Requests with equal keys can share a connection.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    /// Whether the connection is encrypted.
    secure: bool,
    /// The host; empty when an HTTP proxy takes requests for any host.
    host: String,
    /// The port.
    port: u16,
    /// The proxy in between.
    proxy: Option<Arc<Proxy>>,
    /// Whether any certificate is accepted.
    insecure: bool,
    /// Whether private addresses are allowed.
    private: bool,
    /// Whether the connection changes its protocol.
    upgrade: bool,
    /// The partition of the request.
    partition: u64,
    /// What a tunnel is asked for with, after a proxy wanted to know.
    login: Option<String>,
}

impl Key {
    /// Returns the key of a request.
    fn new(request: &Request) -> Self {
        let host = request.url.hostname();
        let secure = matches!(request.url.scheme(), "https" | "wss");
        let bare = host.trim_matches(['[', ']']);
        let port = request
            .url
            .effective_port()
            .unwrap_or(if secure { 443 } else { 80 });
        let proxy = request.proxy.as_ref();
        let proxy = proxy.and_then(|proxy| proxy.choose(request.url.scheme(), bare, port));
        let mut key = Key {
            secure,
            host,
            port,
            proxy,
            insecure: request.insecure,
            private: request.private,
            upgrade: request.upgrade,
            partition: request.partition,
            login: None,
        };
        if key.proxy.is_some() && !key.is_forwarded() {
            let login = request.headers.get("proxy-authorization");
            key.login = login.map(str::to_owned);
        }
        if key.is_forwarded() {
            key.host = String::new();
            key.port = 0;
        }
        key
    }

    /// Reports whether requests are sent to an HTTP proxy as they are, without
    /// a tunnel.
    fn is_forwarded(&self) -> bool {
        !self.secure
            && !self.upgrade
            && self
                .proxy
                .as_ref()
                .is_some_and(|proxy| proxy.kind != ProxyKind::Socks5)
    }

    /// Returns the host and port to connect to.
    fn target(&self) -> (&str, u16) {
        match &self.proxy {
            Some(proxy) => (&proxy.host, proxy.port),
            None => (&self.host, self.port),
        }
    }

    /// Returns what to do between connecting and the first request. Certificates
    /// with one of the keys are accepted.
    fn steps(&self, keys: &Arc<[KeyHash]>) -> Vec<Step> {
        let mut steps = Vec::new();
        if let Some(proxy) = &self.proxy {
            if proxy.kind == ProxyKind::Https {
                steps.push(Step::Secure {
                    host: proxy.host.clone(),
                    http2: false,
                    insecure: self.insecure,
                    keys: Arc::clone(keys),
                });
            }
            if proxy.kind == ProxyKind::Socks5 {
                steps.push(Step::SocksHello(proxy.clone()));
                steps.push(Step::SocksConnect(self.host.clone(), self.port));
            } else if !self.is_forwarded() {
                let target = format!("{}:{}", self.host, self.port);
                steps.push(Step::Tunnel(target, proxy.clone(), self.login.clone()));
            }
        }
        if self.secure {
            steps.push(Step::Secure {
                host: self.host.clone(),
                http2: !self.upgrade && !HTTP1_ONLY.load(Ordering::Relaxed),
                insecure: self.insecure,
                keys: Arc::clone(keys),
            });
        }
        steps
    }
}

/// A request on its way.
struct Job {
    /// The number of the request.
    id: u64,
    /// Which connections it can use.
    key: Key,
    /// The request.
    request: Request,
    /// Who wants to know.
    sink: Sink,
    /// When it was handed over.
    queued: Instant,
    /// When it was written.
    sent: Option<Instant>,
    /// When the first response came that was not the last.
    interim: Option<Instant>,
    /// When the first bytes of the next response came.
    begun: Option<Instant>,
    /// Whether the response began.
    answered: bool,
    /// Whether it was sent before on a connection that was closed.
    retried: bool,
    /// How many bytes of the body came that were of no use yet.
    ahead: usize,
}

impl Job {
    /// Reports whether no more of the body should come for now.
    fn is_full(&self) -> bool {
        self.request
            .most_ahead
            .is_some_and(|most| self.ahead >= most)
    }

    /// Hands on an answer that has no body, in place of the one of the server.
    fn answer(mut self, head: Box<crate::Head>) {
        (self.sink)(Event::Head(head));
        (self.sink)(Event::End(Ending::now(0)));
    }

    /// Reports a failure.
    fn fail(mut self, error: Error) {
        (self.sink)(Event::Failed(error));
    }
}

/// Requests and connections with the same key.
#[derive(Default)]
struct Group {
    /// Requests without a connection.
    waiting: VecDeque<Box<Job>>,
    /// All connections, also those being made.
    connections: Vec<u64>,
    /// Whether the server speaks HTTP/2.
    http2: bool,
}

/// What a connection is doing.
enum Phase {
    /// Waiting for the address of the host.
    Lookup,
    /// Waiting for the socket, with other addresses to try.
    Connecting(TcpStream, VecDeque<SocketAddr>),
    /// Talking to proxies or shaking hands.
    Preparing(Wire),
    /// Speaking HTTP/1.1, with the current request.
    One(Wire, Option<(Reader, Box<Job>)>),
    /// Speaking HTTP/2, with all requests by stream.
    Two(Wire, Box<Http2>, HashMap<u32, Box<Job>>),
    /// Speaking another protocol.
    Raw(Wire, Box<Job>),
    /// Being changed.
    Gone,
}

/// A connection.
struct Connection {
    /// Which requests it takes.
    key: Key,
    /// What it is doing.
    phase: Phase,
    /// What the poller waits for.
    interest: Interest,
    /// When to give up or close.
    deadline: Instant,
    /// The address of the server or proxy.
    remote: Option<SocketAddr>,
    /// When the lookup began and ended.
    lookup: (Instant, Instant),
    /// When the current address was tried.
    tried: Instant,
    /// When the socket was connected.
    connected: Option<Instant>,
    /// When the connection was ready for requests.
    ready: Option<Instant>,
    /// Details of the encryption.
    tls: Option<Arc<TlsInfo>>,
    /// Number of requests so far.
    used: u64,
}

impl Connection {
    /// Returns the bytes of the connection.
    fn wire(&mut self) -> Option<&mut Wire> {
        match &mut self.phase {
            Phase::Preparing(wire)
            | Phase::One(wire, _)
            | Phase::Two(wire, ..)
            | Phase::Raw(wire, _) => Some(wire),
            _ => None,
        }
    }

    /// Reports whether another request can start now.
    fn has_room(&self) -> bool {
        match &self.phase {
            Phase::One(_, job) => job.is_none(),
            Phase::Two(_, http2, _) => http2.has_room(),
            _ => false,
        }
    }

    /// Reports whether the connection is not ready yet.
    fn is_starting(&self) -> bool {
        matches!(
            self.phase,
            Phase::Lookup | Phase::Connecting(..) | Phase::Preparing(_)
        )
    }

    /// Reports whether no request uses the connection.
    fn is_idle(&self) -> bool {
        match &self.phase {
            Phase::One(_, job) => job.is_none(),
            Phase::Two(_, _, jobs) => jobs.is_empty(),
            _ => false,
        }
    }

    /// Reports whether nothing should be read for now.
    fn is_full(&self) -> bool {
        matches!(&self.phase, Phase::One(_, Some((_, job))) if job.is_full())
    }

    /// Hands an event to the job it belongs to, with all that is known about
    /// the connection.
    fn deliver(&self, id: u64, job: &mut Job, event: Event) {
        let event = match event {
            Event::Head(mut head) => {
                let first = self.used == 1;
                let now = Instant::now();
                head.remote = self.remote;
                head.connection = (id, !first);
                head.tls.clone_from(&self.tls);
                head.timing = Some(Timing {
                    queued: job.queued,
                    lookup: first.then_some(self.lookup),
                    connect: self
                        .ready
                        .filter(|_| first)
                        .map(|ready| (self.lookup.1, ready)),
                    secure: self.connected.filter(|_| first && self.key.secure),
                    sent: job.sent.unwrap_or(now),
                    interim: job.interim,
                    answered: job.begun.unwrap_or(now),
                });
                job.answered = true;
                Event::Head(head)
            }
            Event::Data(data) => {
                job.ahead += data.len();
                Event::Data(data)
            }
            other => other,
        };
        (job.sink)(event);
    }
}

/// The state of the network thread.
struct Driver {
    /// What the callers see too.
    shared: Arc<Shared>,
    /// Settings.
    config: Config,
    /// Waits for sockets.
    poller: Poller,
    /// All connections by number.
    connections: HashMap<u64, Connection>,
    /// The number of the next connection.
    next: u64,
    /// Requests and connections by key.
    groups: HashMap<Key, Group>,
    /// Known addresses, or connections that wait for them.
    lookups: HashMap<String, Lookup>,
    /// Room for bytes from a socket.
    buffer: Box<[u8]>,
}

/// The state of a name.
enum Lookup {
    /// Being looked up for these connections.
    Running(Vec<u64>),
    /// Known, since when.
    Known(Vec<IpAddr>, Instant),
}

/// Reports whether an address belongs to a private or special network.
fn is_private(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => {
            let [first, second, ..] = address.octets();
            address.is_private()
                || address.is_loopback()
                || address.is_link_local()
                || address.is_unspecified()
                || address.is_broadcast()
                || address.is_multicast()
                || address.is_documentation()
                || first == 0
                || (first == 100 && second & 0xc0 == 64)
                || (first == 198 && second & 0xfe == 18)
                || first >= 240
        }
        IpAddr::V6(address) => {
            let first = address.segments()[0];
            match address.to_ipv4_mapped() {
                Some(address) => is_private(IpAddr::V4(address)),
                None => {
                    address.is_loopback()
                        || address.is_unspecified()
                        || address.is_multicast()
                        || first & 0xfe00 == 0xfc00
                        || first & 0xffc0 == 0xfe80
                }
            }
        }
    }
}

/// Turns the reason why a socket did not connect into ours.
fn explain(error: &std::io::Error) -> Error {
    match error.kind() {
        std::io::ErrorKind::ConnectionRefused => Error::Refused,
        std::io::ErrorKind::TimedOut => Error::TimedOut,
        std::io::ErrorKind::ConnectionReset => Error::Reset,
        _ => Error::Unreachable,
    }
}

impl Driver {
    /// Works until the client is dropped.
    fn run(mut self) {
        let mut ready: Vec<Readiness> = Vec::new();
        loop {
            let timeout = self.next_deadline().map(|at| {
                at.saturating_duration_since(Instant::now())
                    .min(Duration::from_secs(3600))
            });
            ready.clear();
            if self.poller.wait(timeout, &mut ready).is_err() {
                return;
            }
            for event in &ready {
                if event.token == WAKER {
                    self.shared.waker.reset();
                    let commands = std::mem::take(&mut *self.shared.lock());
                    for command in commands {
                        if matches!(command, Command::Stop) {
                            return;
                        }
                        self.command(command);
                    }
                } else {
                    self.advance(event.token, event.read);
                }
            }
            self.check_deadlines();
        }
    }

    /// Returns when something has to happen without outside help.
    fn next_deadline(&self) -> Option<Instant> {
        let connections = self
            .connections
            .values()
            .map(|connection| connection.deadline);
        let waiting = self
            .groups
            .values()
            .flat_map(|group| &group.waiting)
            .filter_map(|job| job.request.deadline);
        let running = self
            .connections
            .values()
            .flat_map(|connection| match &connection.phase {
                Phase::One(_, Some((_, job))) => vec![job.request.deadline],
                Phase::Two(_, _, jobs) => jobs.values().map(|job| job.request.deadline).collect(),
                _ => Vec::new(),
            })
            .flatten();
        connections.chain(waiting).chain(running).min()
    }

    /// Ends what took too long.
    fn check_deadlines(&mut self) {
        let now = Instant::now();
        let late = |job: &Job| job.request.deadline.is_some_and(|deadline| deadline <= now);
        let mut failed = Vec::new();
        for group in self.groups.values_mut() {
            if group.waiting.iter().any(|job| late(job)) {
                let (gone, rest) = std::mem::take(&mut group.waiting)
                    .into_iter()
                    .partition::<Vec<_>, _>(|job| late(job));
                failed.extend(gone);
                group.waiting = rest.into();
            }
        }
        for job in failed {
            job.fail(Error::TimedOut);
        }
        let running: Vec<u64> = self
            .connections
            .values()
            .flat_map(|connection| match &connection.phase {
                Phase::One(_, Some((_, job))) if late(job) => vec![job.id],
                Phase::Two(_, _, jobs) => jobs
                    .values()
                    .filter(|job| late(job))
                    .map(|job| job.id)
                    .collect(),
                _ => Vec::new(),
            })
            .collect();
        for id in running {
            self.cancel(id, Some(Error::TimedOut));
        }
        let expired: Vec<u64> = self
            .connections
            .iter()
            .filter(|(_, connection)| connection.deadline <= now)
            .map(|(id, _)| *id)
            .collect();
        for id in expired {
            let Some(connection) = self.connections.get_mut(&id) else {
                continue;
            };
            match std::mem::replace(&mut connection.phase, Phase::Gone) {
                Phase::Connecting(_, rest) if !rest.is_empty() => {
                    self.connect(id, rest, Error::TimedOut);
                }
                phase @ (Phase::One(..) | Phase::Two(..) | Phase::Raw(..)) => {
                    connection.phase = phase;
                    if connection.is_idle() {
                        self.close(id);
                    } else {
                        connection.deadline = now + IDLE_TIMEOUT;
                    }
                }
                _ => self.fail_connection(id, Error::TimedOut),
            }
        }
    }

    /// Does what a caller asked for.
    fn command(&mut self, command: Command) {
        match command {
            Command::Start(job) => self.start(job),
            Command::Answer(job, head) => job.answer(head),
            Command::Cancel(id) => self.cancel(id, None),
            Command::Took(id, count) => self.take_more(id, count),
            Command::Write(id, bytes) => {
                let found =
                    self.connections
                        .iter_mut()
                        .find_map(|(at, connection)| match &mut connection.phase {
                            Phase::Raw(wire, job) if job.id == id => {
                                wire.send(&bytes);
                                Some(*at)
                            }
                            Phase::Two(wire, http2, jobs) => {
                                let mut found = jobs.iter().filter(|(_, job)| job.id == id);
                                let stream = found.next().map(|(stream, _)| *stream)?;
                                let mut out = Vec::new();
                                http2.write(&mut out, stream, &bytes);
                                wire.send(&out);
                                Some(*at)
                            }
                            _ => None,
                        });
                if let Some(at) = found {
                    self.settle(at, None);
                }
            }
            Command::Resolved(host, addresses) => {
                let known = Lookup::Known(addresses.clone(), Instant::now());
                let old = if addresses.is_empty() {
                    self.lookups.remove(&host)
                } else {
                    self.lookups.insert(host, known)
                };
                if let Some(Lookup::Running(waiting)) = old {
                    for id in waiting {
                        self.resolved(id, &addresses);
                    }
                }
            }
            Command::Stop => {}
        }
    }

    /// Lets more of a body come after so many bytes of it were of use, or all of
    /// it.
    fn take_more(&mut self, job_id: u64, count: Option<usize>) {
        let relax = |job: &mut Job| {
            let was_full = job.is_full();
            match count {
                Some(count) => job.ahead = job.ahead.saturating_sub(count),
                None => job.request.most_ahead = None,
            }
            was_full && !job.is_full()
        };
        let waiting = self.groups.values_mut().flat_map(|own| &mut own.waiting);
        if let Some(job) = waiting.into_iter().find(|job| job.id == job_id) {
            relax(job);
            return;
        }
        let mut found = None;
        for (id, connection) in &mut self.connections {
            match &mut connection.phase {
                Phase::One(_, Some((_, job))) if job.id == job_id => {
                    found = relax(job).then_some(*id);
                    break;
                }
                Phase::Two(wire, http2, jobs) => {
                    let mut own = jobs.iter_mut().filter(|(_, job)| job.id == job_id);
                    let Some((stream, job)) = own.next() else {
                        continue;
                    };
                    if relax(job) {
                        let mut out = Vec::new();
                        http2.hold(&mut out, *stream, false);
                        wire.send(&out);
                        found = Some(*id);
                    }
                    break;
                }
                _ => {}
            }
        }
        if let Some(id) = found {
            self.settle(id, None);
        }
    }

    /// Finds or makes a connection for a request.
    fn start(&mut self, mut job: Box<Job>) {
        if job.key.upgrade && self.can_connect(&job.key) {
            job.key.upgrade = false;
        }
        let key = job.key.clone();
        let group = self.groups.entry(key.clone()).or_default();
        let place = group
            .waiting
            .iter()
            .position(|other| other.request.urgency < job.request.urgency)
            .unwrap_or(group.waiting.len());
        group.waiting.insert(place, job);
        self.serve(&key);
    }

    /// Reports whether a connection for other requests can also carry one that
    /// switches its protocol.
    fn can_connect(&self, key: &Key) -> bool {
        let key = Key {
            upgrade: false,
            ..key.clone()
        };
        let connections = self.groups.get(&key).map(|group| group.connections.iter());
        connections.into_iter().flatten().any(|id| {
            let connection = self.connections.get(id);
            connection.is_some_and(|connection| match &connection.phase {
                Phase::Two(_, http2, _) => http2.connects && http2.has_room(),
                _ => false,
            })
        })
    }

    /// Hands waiting requests to connections and makes more of them.
    fn serve(&mut self, key: &Key) {
        loop {
            let Some(group) = self.groups.get_mut(key) else {
                return;
            };
            if group.waiting.is_empty() {
                if group.connections.is_empty() && !group.http2 {
                    self.groups.remove(key);
                }
                return;
            }
            let free = group
                .connections
                .iter()
                .copied()
                .find(|id| self.connections.get(id).is_some_and(Connection::has_room));
            if let Some(id) = free {
                if let Some(job) = group.waiting.pop_front() {
                    self.send(id, job);
                }
                continue;
            }
            let starting = group
                .connections
                .iter()
                .filter(|id| {
                    self.connections
                        .get(id)
                        .is_some_and(Connection::is_starting)
                })
                .count();
            if key.upgrade {
                let is_raw = |id: &u64| {
                    let connection = self.connections.get(id);
                    connection.is_some_and(|it| matches!(it.phase, Phase::Raw(..)))
                };
                if !group.connections.iter().all(is_raw) {
                    return;
                }
            } else {
                let wanted = if group.http2 { 1 } else { group.waiting.len() };
                if starting >= wanted || group.connections.len() >= PER_HOST {
                    return;
                }
            }
            self.open(key.clone());
        }
    }

    /// Begins a new connection.
    fn open(&mut self, key: Key) {
        let id = self.next;
        self.next += 1;
        let now = Instant::now();
        let host = key.target().0.to_owned();
        self.groups
            .entry(key.clone())
            .or_default()
            .connections
            .push(id);
        self.connections.insert(
            id,
            Connection {
                key,
                phase: Phase::Lookup,
                interest: Interest {
                    read: true,
                    write: true,
                },
                deadline: now + CONNECT_TIMEOUT,
                remote: None,
                lookup: (now, now),
                tried: now,
                connected: None,
                ready: None,
                tls: None,
                used: 0,
            },
        );
        if let Some(addresses) = self.known_addresses(&host) {
            self.resolved(id, &addresses);
            return;
        }
        if let Some(Lookup::Running(waiting)) = self.lookups.get_mut(&host) {
            waiting.push(id);
            return;
        }
        self.lookups.insert(host.clone(), Lookup::Running(vec![id]));
        let shared = self.shared.clone();
        let name = host.clone();
        let lookup = move || {
            let found = (host.trim_end_matches('.'), 0).to_socket_addrs();
            let mut addresses: Vec<IpAddr> = Vec::new();
            for address in found.into_iter().flatten() {
                if !addresses.contains(&address.ip()) {
                    addresses.push(address.ip());
                }
            }
            shared.send(Command::Resolved(host, addresses));
        };
        if thread::Builder::new()
            .name("lookup".into())
            .spawn(lookup)
            .is_err()
        {
            self.shared.send(Command::Resolved(name, Vec::new()));
        }
    }

    /// Returns the addresses of a host if they are known without a lookup.
    fn known_addresses(&self, host: &str) -> Option<Vec<IpAddr>> {
        let host = host.trim_matches(['[', ']']);
        if let Ok(address) = host.parse() {
            return Some(vec![address]);
        }
        let rule = self.config.hosts.iter().find(|(name, _)| {
            host.eq_ignore_ascii_case(name)
                || (name.starts_with('.') && host.ends_with(name.as_str()))
        });
        if let Some((_, address)) = rule {
            return Some(vec![*address]);
        }
        let name = host.trim_end_matches('.');
        if name == "localhost" || name.ends_with(".localhost") {
            return Some(vec![Ipv4Addr::LOCALHOST.into(), Ipv6Addr::LOCALHOST.into()]);
        }
        match self.lookups.get(host) {
            Some(Lookup::Known(addresses, since)) if since.elapsed() < LOOKUP_LIFE => {
                Some(addresses.clone())
            }
            _ => None,
        }
    }

    /// Goes on once the addresses of a host are known.
    fn resolved(&mut self, id: u64, addresses: &[IpAddr]) {
        let Some(connection) = self.connections.get_mut(&id) else {
            return;
        };
        connection.lookup.1 = Instant::now();
        let port = connection.key.target().1;
        let blocked = !connection.key.private && connection.key.proxy.is_none();
        let allowed: VecDeque<SocketAddr> = addresses
            .iter()
            .filter(|address| !blocked || !is_private(**address))
            .map(|address| SocketAddr::new(*address, port))
            .collect();
        let error = if addresses.is_empty() {
            Error::Lookup
        } else {
            Error::Blocked
        };
        self.connect(id, allowed, error);
    }

    /// Tries the next address, or gives up with `error`.
    fn connect(&mut self, id: u64, mut addresses: VecDeque<SocketAddr>, mut error: Error) {
        while let Some(address) = addresses.pop_front() {
            let Some(connection) = self.connections.get_mut(&id) else {
                return;
            };
            match start_connect(address) {
                Ok(socket) => {
                    let _ = socket.set_nodelay(true);
                    let interest = Interest {
                        read: false,
                        write: true,
                    };
                    let now = Instant::now();
                    connection.tried = now;
                    connection.remote = Some(address);
                    connection.interest = interest;
                    let patience = if addresses.is_empty() {
                        CONNECT_TIMEOUT
                    } else {
                        ADDRESS_TIMEOUT
                    };
                    connection.deadline = now + patience;
                    if self.poller.add(&socket, id, interest).is_err() {
                        break;
                    }
                    connection.phase = Phase::Connecting(socket, addresses);
                    return;
                }
                Err(reason) => error = explain(&reason),
            }
        }
        self.fail_connection(id, error);
    }

    /// Goes on with a connection whose socket is ready.
    fn advance(&mut self, id: u64, readable: bool) {
        let Some(connection) = self.connections.get_mut(&id) else {
            return;
        };
        if let Phase::Connecting(..) = connection.phase {
            let Phase::Connecting(socket, rest) =
                std::mem::replace(&mut connection.phase, Phase::Gone)
            else {
                return;
            };
            match socket.take_error() {
                Ok(None) => {
                    connection.connected = Some(Instant::now());
                    let wire = Wire::new(socket, connection.key.steps(&self.config.keys));
                    connection.phase = Phase::Preparing(wire);
                    connection.deadline = Instant::now() + CONNECT_TIMEOUT;
                }
                Ok(Some(error)) | Err(error) => {
                    self.connect(id, rest, explain(&error));
                    return;
                }
            }
        }
        let mut error = None;
        if readable {
            for _ in 0..16 {
                let Some(connection) = self.connections.get_mut(&id) else {
                    return;
                };
                let Some(wire) = connection.wire() else {
                    return;
                };
                match wire.fill(&mut self.buffer) {
                    Ok(true) => {
                        let ended = wire.ended;
                        self.process(id);
                        let is_full = self.connections.get(&id).is_some_and(Connection::is_full);
                        if ended || is_full {
                            break;
                        }
                    }
                    Ok(false) => break,
                    Err(reason) => {
                        error = Some(reason);
                        break;
                    }
                }
            }
        }
        self.settle(id, error);
    }

    /// Writes what is queued, moves on to the next phase and closes the
    /// connection if it is over.
    fn settle(&mut self, id: u64, error: Option<Error>) {
        let Some(connection) = self.connections.get_mut(&id) else {
            return;
        };
        if let Phase::Preparing(wire) = &mut connection.phase {
            match error.map_or_else(|| wire.prepare(), Err) {
                Ok(true) => {
                    self.ready(id);
                    self.process(id);
                }
                Ok(false) => {}
                Err(error) => {
                    let _ = wire.flush();
                    self.fail_connection(id, error);
                    return;
                }
            }
        } else if let Some(error) = error {
            self.lose(id, error);
            return;
        }
        let Some(connection) = self.connections.get_mut(&id) else {
            return;
        };
        let interest = connection.interest;
        let is_full = connection.is_full();
        let Some(wire) = connection.wire() else {
            return;
        };
        if wire.flush().is_err() && !wire.ended {
            wire.ended = true;
        }
        let ended = wire.ended;
        let wanted = Interest {
            read: !is_full,
            write: wire.is_blocked(),
        };
        if wanted != interest {
            let _ = self.poller.change(&wire.socket, id, wanted);
            connection.interest = wanted;
        }
        if ended && self.close_head(id) {
            self.process(id);
        }
        if ended {
            self.lose(id, Error::Reset);
        }
    }

    /// Ends the headers of a response whose server closed the connection
    /// after a whole line of them. Returns whether there were such.
    fn close_head(&mut self, id: u64) -> bool {
        let Some(connection) = self.connections.get_mut(&id) else {
            return false;
        };
        let Phase::One(wire, Some((reader, _))) = &mut connection.phase else {
            return false;
        };
        let input = &mut wire.input;
        let is_cut = reader.awaits_head() && input.starts_with(b"HTTP/") && input.ends_with(b"\n");
        if is_cut {
            input.extend_from_slice(b"\r\n");
        }
        is_cut
    }

    /// Lets requests use a connection whose preparations are done.
    fn ready(&mut self, id: u64) {
        let Some(connection) = self.connections.get_mut(&id) else {
            return;
        };
        let Phase::Preparing(mut wire) = std::mem::replace(&mut connection.phase, Phase::Gone)
        else {
            return;
        };
        connection.ready = Some(Instant::now());
        connection.tls = wire.tls().map(Arc::new);
        connection.deadline = Instant::now() + IDLE_TIMEOUT;
        let http2 = wire.is_http2();
        let key = connection.key.clone();
        if http2 {
            let mut hello = Vec::new();
            let state = Http2::new(&mut hello);
            wire.send(&hello);
            connection.phase = Phase::Two(wire, Box::new(state), HashMap::new());
            let others = self.groups.get_mut(&key).map(|group| {
                group.http2 = true;
                group.connections.clone()
            });
            for other in others.unwrap_or_default() {
                let starting = self
                    .connections
                    .get(&other)
                    .is_some_and(Connection::is_starting);
                if other != id && starting {
                    self.close(other);
                }
            }
        } else {
            connection.phase = Phase::One(wire, None);
        }
        self.serve(&key);
    }

    /// Writes a request to a connection that has room.
    fn send(&mut self, id: u64, mut job: Box<Job>) {
        let Some(connection) = self.connections.get_mut(&id) else {
            return;
        };
        connection.used += 1;
        job.sent = Some(Instant::now());
        let mut bytes = Vec::with_capacity(1024);
        match &mut connection.phase {
            Phase::One(wire, current) => {
                write_request(&mut bytes, &job.request, connection.key.is_forwarded());
                wire.send(&bytes);
                *current = Some((Reader::new(&job.request.method), job));
            }
            Phase::Two(wire, http2, jobs) => {
                let stream = http2.start(&mut bytes, &job.request);
                wire.send(&bytes);
                jobs.insert(stream, job);
            }
            _ => {}
        }
        self.settle(id, None);
    }

    /// Reads responses from the bytes that came.
    fn process(&mut self, id: u64) {
        let Some(connection) = self.connections.get_mut(&id) else {
            return;
        };
        let mut phase = std::mem::replace(&mut connection.phase, Phase::Gone);
        let mut broken = None;
        let mut free = false;
        let mut again = Vec::new();
        match &mut phase {
            Phase::One(wire, current) => {
                let input = std::mem::take(&mut wire.input);
                let mut at = 0;
                while let Some((reader, job)) = current {
                    if reader.awaits_head() && at < input.len() {
                        job.begun.get_or_insert_with(Instant::now);
                    }
                    match reader.next(&input[at..]) {
                        Ok((used, item)) => {
                            at += used;
                            match item {
                                None => break,
                                Some(Item::Interim) => {
                                    let begun = job.begun.take();
                                    job.interim = job.interim.or(begun);
                                }
                                Some(Item::Data(data)) => {
                                    connection.deliver(id, job, Event::Data(data.to_vec()));
                                }
                                Some(Item::Head(head)) => {
                                    let switched = head.status == 101;
                                    connection.deliver(id, job, Event::Head(head));
                                    if switched && job.request.upgrade {
                                        break;
                                    }
                                }
                                Some(Item::End) => {
                                    let reusable = reader.reusable && !job.request.upgrade;
                                    let ending = Ending::now(reader.framing);
                                    connection.deliver(id, job, Event::End(ending));
                                    *current = None;
                                    free = reusable && at == input.len();
                                    if !free {
                                        broken = Some(Error::Reset);
                                    }
                                }
                            }
                        }
                        Err(error) => {
                            broken = Some(error);
                            break;
                        }
                    }
                }
                wire.input = input;
                wire.input.drain(..at);
                if current.is_none() && !wire.input.is_empty() {
                    broken = Some(Error::Reset);
                }
            }
            Phase::Two(wire, http2, jobs) => {
                let (mut events, mut out) = (Vec::new(), Vec::new());
                let input = std::mem::take(&mut wire.input);
                match http2.receive(&input, &mut out, &mut events) {
                    Ok(used) => {
                        wire.input = input;
                        wire.input.drain(..used);
                    }
                    Err(error) => broken = Some(error),
                }
                wire.send(&out);
                for (stream, event) in events {
                    let event = match event {
                        StreamEvent::Interim => {
                            if let Some(job) = jobs.get_mut(&stream) {
                                job.interim.get_or_insert_with(Instant::now);
                            }
                            continue;
                        }
                        StreamEvent::Head(head) => Event::Head(head),
                        StreamEvent::Data(data) => Event::Data(data),
                        StreamEvent::End => Event::End(Ending::now(0)),
                        StreamEvent::Failed(error, unhandled) => {
                            if let Some(mut job) = jobs.remove(&stream) {
                                if unhandled && !job.retried {
                                    job.retried = true;
                                    again.push(job);
                                } else {
                                    job.fail(error);
                                }
                            }
                            free = true;
                            continue;
                        }
                    };
                    let ends = matches!(event, Event::End(_));
                    if let Some(job) = jobs.get_mut(&stream) {
                        connection.deliver(id, job, event);
                        if job.is_full() {
                            http2.hold(&mut out, stream, true);
                        }
                    }
                    if ends {
                        jobs.remove(&stream);
                        free = true;
                    }
                }
                if http2.leaving && jobs.is_empty() {
                    broken = Some(Error::Reset);
                }
            }
            Phase::Raw(wire, job) if !wire.input.is_empty() => {
                let data = std::mem::take(&mut wire.input);
                (job.sink)(Event::Data(data));
            }
            _ => {}
        }
        connection.phase = match phase {
            Phase::One(wire, Some((_, job))) if job.request.upgrade && job.answered => {
                free = true;
                Phase::Raw(wire, job)
            }
            other => other,
        };
        if free {
            connection.deadline = Instant::now() + IDLE_TIMEOUT;
        }
        let key = connection.key.clone();
        if matches!(&connection.phase, Phase::Raw(wire, _) if !wire.input.is_empty()) {
            self.process(id);
        }
        if let Some(error) = broken {
            self.lose(id, error);
        }
        for job in again {
            self.start(job);
        }
        if free {
            self.serve(&key);
        }
    }

    /// Ends a connection that was ready, after the other side closed it or
    /// broke the rules.
    fn lose(&mut self, id: u64, error: Error) {
        let Some(mut connection) = self.remove(id) else {
            return;
        };
        let key = connection.key.clone();
        let reused = connection.used > 1;
        let mut again = Vec::new();
        let mut give_up = |mut job: Box<Job>, error: Error| {
            let closed = matches!(error, Error::Reset | Error::Empty);
            if reused && closed && !job.answered && !job.retried {
                job.retried = true;
                again.push(job);
            } else {
                job.fail(error);
            }
        };
        match std::mem::replace(&mut connection.phase, Phase::Gone) {
            Phase::One(_, Some((reader, mut job))) => match reader.finish() {
                _ if !matches!(error, Error::Reset) => give_up(job, error),
                Ok(()) => (job.sink)(Event::End(Ending::now(reader.framing))),
                Err(reason) => give_up(job, reason),
            },
            Phase::Two(_, _, jobs) => {
                for job in jobs.into_values() {
                    give_up(job, error.clone());
                }
            }
            Phase::Raw(_, mut job) => (job.sink)(Event::End(Ending::now(0))),
            _ => {}
        }
        for job in again {
            self.start(job);
        }
        self.serve(&key);
    }

    /// Ends a connection that never became ready, and the requests that wait
    /// for it.
    fn fail_connection(&mut self, id: u64, error: Error) {
        let Some(connection) = self.remove(id) else {
            return;
        };
        let challenge = match connection.phase {
            Phase::Preparing(wire) => wire.challenge,
            _ => None,
        };
        let Some(group) = self.groups.get_mut(&connection.key) else {
            return;
        };
        let others = group.connections.iter().any(|other| {
            self.connections
                .get(other)
                .is_some_and(|other| !other.is_starting())
        });
        if !others {
            for job in std::mem::take(&mut group.waiting) {
                match &challenge {
                    Some(head) => job.answer(head.clone()),
                    None => job.fail(error.clone()),
                }
            }
        }
        self.serve(&connection.key);
    }

    /// Forgets a connection and returns it.
    fn remove(&mut self, id: u64) -> Option<Connection> {
        let connection = self.connections.remove(&id)?;
        self.poller.forget(id);
        if let Some(group) = self.groups.get_mut(&connection.key) {
            group.connections.retain(|other| *other != id);
        }
        Some(connection)
    }

    /// Closes a connection nobody needs.
    fn close(&mut self, id: u64) {
        if let Some(connection) = self.remove(id) {
            self.serve(&connection.key);
        }
    }

    /// Ends a request, with an error if the caller should know.
    fn cancel(&mut self, job_id: u64, error: Option<Error>) {
        let finish = |job: Box<Job>| {
            if let Some(error) = &error {
                job.fail(error.clone());
            }
        };
        for group in self.groups.values_mut() {
            if let Some(at) = group.waiting.iter().position(|job| job.id == job_id) {
                if let Some(job) = group.waiting.remove(at) {
                    finish(job);
                }
                return;
            }
        }
        let mut found = None;
        for (id, connection) in &mut self.connections {
            match &mut connection.phase {
                Phase::One(_, current) => {
                    if let Some((_, job)) = current.take_if(|(_, job)| job.id == job_id) {
                        finish(job);
                        found = Some((*id, true));
                    }
                }
                Phase::Raw(wire, job) if job.id == job_id => {
                    let _ = wire.flush();
                    found = Some((*id, true));
                }
                Phase::Two(wire, http2, jobs) => {
                    let stream = jobs
                        .iter()
                        .find(|(_, job)| job.id == job_id)
                        .map(|(stream, _)| *stream);
                    if let Some(stream) = stream {
                        let mut out = Vec::new();
                        http2.cancel(&mut out, stream);
                        wire.send(&out);
                        if let Some(job) = jobs.remove(&stream) {
                            finish(job);
                        }
                        found = Some((*id, false));
                    }
                }
                _ => {}
            }
            if found.is_some() {
                break;
            }
        }
        match found {
            Some((id, true)) => self.close(id),
            Some((id, false)) => self.settle(id, None),
            None => {}
        }
    }
}
