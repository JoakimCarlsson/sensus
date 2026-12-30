//! Runs the official test suite of the language.
//!
//! `test262 <suite> [filter...]` runs all tests whose path contains one of the
//! filters and prints how many pass. The failures are written to
//! `build/test262.txt`. Tests run in child processes, so that a crash fails one
//! test only.

use js::buffer::Block;
use js::code::Script;
use js::object::Obj;
use js::string::JsStr;
use js::value::{Result, Value};
use js::vm::{Args, ErrorKind, Host, Module, Vm};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Seconds after which a test is stopped.
const LIMIT: u64 = 20;

/// What the comment at the start of a test says about it.
#[derive(Default)]
struct Meta {
    /// Files of the harness it needs.
    includes: Vec<String>,
    /// Its flags.
    flags: Vec<String>,
    /// The phase and type of the error it must fail with.
    negative: Option<(String, String)>,
}

/// Returns the entries of a list in the comment, in either notation.
fn list(text: &str, name: &str) -> Vec<String> {
    let Some(at) = text.find(&format!("\n{name}:")) else {
        return Vec::new();
    };
    let rest = &text[at + name.len() + 2..];
    if let Some(inner) = rest.trim_start_matches(' ').strip_prefix('[') {
        let end = inner.find(']').unwrap_or(0);
        let items = inner[..end].split(',');
        return items.map(|item| item.trim().to_owned()).collect();
    }
    rest.lines()
        .skip(1)
        .map_while(|line| line.trim().strip_prefix("- "))
        .map(|item| item.trim().to_owned())
        .collect()
}

/// Reads the comment at the start of a test.
fn meta(source: &str) -> Meta {
    let start = source.find("/*---").map_or(0, |at| at + 5);
    let end = source[start..].find("---*/").map_or(start, |at| start + at);
    let text = source[start..end].replace('\r', "\n");
    let field = |name: &str| {
        let at = text.find("\nnegative:")?;
        let rest = &text[at..];
        let at = rest.find(&format!(" {name}:"))?;
        let value = rest[at + name.len() + 2..].lines().next()?;
        Some(value.trim().to_owned())
    };
    Meta {
        includes: list(&text, "includes"),
        flags: list(&text, "flags"),
        negative: field("phase").zip(field("type")),
    }
}

/// A buffer another agent shares, its largest length and its number.
type Shared = (Arc<Block>, Option<usize>, i32);
/// Modules by path and type.
type Modules = Rc<RefCell<HashMap<(PathBuf, String), gc::Gc<Module>>>>;

/// What the agents of a test tell each other.
struct Agents {
    /// Sends buffers to each agent.
    buffers: Vec<Sender<Shared>>,
    /// Takes reports.
    reports: Receiver<String>,
    /// Handed to new agents.
    report: Sender<String>,
}

/// What an agent knows of the test that started it.
struct Agent {
    /// Gives it buffers.
    buffers: Receiver<(Arc<Block>, Option<usize>, i32)>,
    /// Sends reports.
    report: Sender<String>,
}

thread_local! {
    /// The agents of the current test.
    static AGENTS: RefCell<Agents> = {
        let (report, reports) = channel();
        RefCell::new(Agents { buffers: Vec::new(), reports, report })
    };
    /// Set in the thread of an agent.
    static AGENT: RefCell<Option<Agent>> = const { RefCell::new(None) };
    /// When the thread started, for `monotonicNow`.
    static START: Instant = Instant::now();
    /// What the test printed.
    static PRINTED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// `print`
fn print(vm: &Vm, args: &Args) -> Result {
    let text = vm.to_str(args.get(0))?.to_string();
    PRINTED.with_borrow_mut(|printed| printed.push(text));
    Ok(Value::UNDEFINED)
}

/// `$262.createRealm`
fn create_realm(vm: &Vm, _: &Args) -> Result {
    let before = vm.state.realm.get();
    vm.new_realm();
    let host = install(vm);
    vm.state.realm.set(before);
    Ok(host.into())
}

/// `$262.detachArrayBuffer`
fn detach(_: &Vm, args: &Args) -> Result {
    if let Some(buffer) = args.get(0).as_object()
        && let Some(data) = buffer.data::<js::buffer::BufferData>()
    {
        data.block.borrow_mut().take();
    }
    Ok(Value::NULL)
}

/// `$262.evalScript`
fn eval_script(vm: &Vm, args: &Args) -> Result {
    let source = vm.to_str(args.get(0))?.to_wtf8();
    vm.run_script(&source, "evalScript")
}

/// `$262.gc`
fn collect(vm: &Vm, _: &Args) -> Result {
    vm.heap.collect();
    Ok(Value::UNDEFINED)
}

/// `$262.agent.start`
fn agent_start(vm: &Vm, args: &Args) -> Result {
    let source = vm.to_str(args.get(0))?.to_wtf8();
    let (send, buffers) = channel();
    let report = AGENTS.with_borrow_mut(|agents| {
        agents.buffers.push(send);
        agents.report.clone()
    });
    let run = move || {
        AGENT.set(Some(Agent { buffers, report }));
        let vm = Vm::new();
        vm.new_realm();
        install(&vm);
        if vm.run_script(&source, "agent").is_err() {
            vm.take_exception();
        }
        loop {
            vm.run_jobs();
            let count = vm.state.waits.borrow().len();
            if count == 0 {
                break;
            }
            vm.poll_waits();
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    let thread = std::thread::Builder::new().stack_size(16 << 20).spawn(run);
    drop(thread);
    Ok(Value::UNDEFINED)
}

/// `$262.agent.broadcast`
fn agent_broadcast(vm: &Vm, args: &Args) -> Result {
    let Some(buffer) = args.get(0).as_object() else {
        return Ok(Value::UNDEFINED);
    };
    let id = vm.to_number(args.get(1)).unwrap_or(0.0) as i32;
    if let Some(data) = buffer.data::<js::buffer::BufferData>()
        && let Some(block) = data.block.borrow().clone()
    {
        AGENTS.with_borrow(|agents| {
            for agent in &agents.buffers {
                let _ = agent.send((block.clone(), data.max, id));
            }
        });
    }
    Ok(Value::UNDEFINED)
}

/// `$262.agent.receiveBroadcast`
fn agent_receive(vm: &Vm, args: &Args) -> Result {
    let received = AGENT.with_borrow(|agent| {
        let agent = agent.as_ref()?;
        agent.buffers.recv_timeout(Duration::from_secs(LIMIT)).ok()
    });
    let Some((block, max, id)) = received else {
        return Ok(Value::UNDEFINED);
    };
    let proto = vm.proto(js::vm::Proto::SharedArrayBuffer);
    let buffer = vm.buffer_from(proto, block, max, true);
    vm.call(args.get(0), Value::UNDEFINED, &[buffer.into(), id.into()])
}

/// `$262.agent.report`
fn agent_report(vm: &Vm, args: &Args) -> Result {
    let text = vm.to_str(args.get(0))?.to_string();
    AGENT.with_borrow(|agent| {
        if let Some(agent) = agent {
            let _ = agent.report.send(text);
        }
    });
    Ok(Value::UNDEFINED)
}

/// `$262.agent.getReport`
fn agent_get_report(vm: &Vm, _: &Args) -> Result {
    let report = AGENTS.with_borrow(|agents| agents.reports.try_recv().ok());
    Ok(report.map_or(Value::NULL, |report| vm.text(&report)))
}

/// `$262.agent.sleep`
fn agent_sleep(vm: &Vm, args: &Args) -> Result {
    let time = vm.to_number(args.get(0))?.max(0.0);
    std::thread::sleep(Duration::from_secs_f64(time / 1000.0));
    Ok(Value::UNDEFINED)
}

/// `$262.agent.monotonicNow`
fn agent_now(_: &Vm, _: &Args) -> Result {
    Ok((START.with(Instant::elapsed).as_secs_f64() * 1000.0).into())
}

/// `$262.agent.leaving`
fn agent_leaving(_: &Vm, _: &Args) -> Result {
    Ok(Value::UNDEFINED)
}

/// `$262.agent.setTimeout`, which calls back after sleeping.
fn set_timeout(vm: &Vm, args: &Args) -> Result {
    let until = Instant::now()
        + Duration::from_secs_f64(vm.to_number(args.get(1))?.clamp(0.0, 1e5) / 1000.0);
    let function = vm.key("callback");
    let entry = vm.object_with(&[]);
    vm.put(entry, function, args.get(0), js::shape::Attributes::ALL);
    TIMERS.with_borrow_mut(|timers| timers.push((until, entry)));
    let kept = vm.key("timers");
    let global = vm.realm().global;
    let list = vm.get(global, kept)?;
    let list = match list.as_object() {
        Some(list) => list,
        None => {
            let list = vm.new_array(&[]);
            vm.put(global, kept, list.into(), js::shape::Attributes::HIDDEN);
            list
        }
    };
    vm.push(list, entry.into());
    Ok(Value::UNDEFINED)
}

thread_local! {
    /// Functions to be called later.
    static TIMERS: RefCell<Vec<(Instant, Obj)>> = const { RefCell::new(Vec::new()) };
}

/// Adds `$262` and `print` to the current realm.
fn install(vm: &Vm) -> Obj {
    let global = vm.realm().global;
    let host = vm.object_with(&[("global", global.into())]);
    vm.add_methods(
        host,
        &[
            ("createRealm", 0, create_realm),
            ("detachArrayBuffer", 1, detach),
            ("evalScript", 1, eval_script),
            ("gc", 0, collect),
        ],
    );
    let masked = vm.new_masked(|_, _| Ok(Value::NULL));
    vm.put(
        host,
        vm.key("IsHTMLDDA"),
        masked.into(),
        js::shape::Attributes::HIDDEN,
    );
    let agent = vm.object_with(&[]);
    vm.add_methods(
        agent,
        &[
            ("broadcast", 2, agent_broadcast),
            ("getReport", 0, agent_get_report),
            ("leaving", 0, agent_leaving),
            ("monotonicNow", 0, agent_now),
            ("receiveBroadcast", 1, agent_receive),
            ("report", 1, agent_report),
            ("setTimeout", 2, set_timeout),
            ("sleep", 1, agent_sleep),
            ("start", 1, agent_start),
        ],
    );
    let hidden = js::shape::Attributes::HIDDEN;
    vm.put(host, vm.key("agent"), agent.into(), hidden);
    vm.put(global, vm.key("$262"), host.into(), hidden);
    vm.add_methods(
        global,
        &[("print", 1, print), ("setTimeout", 2, set_timeout)],
    );
    host
}

/// Returns the name of the class of an error and its message.
fn describe(vm: &Vm, error: Value) -> (String, String) {
    let Some(object) = error.as_object() else {
        return ("thrown value".to_owned(), vm.show(error));
    };
    let read = |object: Obj, key: &str| {
        let value = vm.get(object, vm.key(key)).unwrap_or(Value::UNDEFINED);
        value
            .as_string()
            .map_or_else(String::new, |text| text.to_string())
    };
    let class = vm.get(object, vm.key("constructor"));
    let class = class.ok().and_then(|class| class.as_object());
    let name = class.map_or_else(String::new, |class| read(class, "name"));
    (name, read(object, "message"))
}

/// Loads modules from the folder of a test.
struct Loader {
    /// The folder with all tests.
    root: PathBuf,
    /// Modules by path and type.
    known: Modules,
}

impl Loader {
    /// Finds a module.
    fn find(&self, vm: &Vm, path: PathBuf, kind: String) -> Result<gc::Gc<Module>> {
        let key = (path, kind);
        if let Some(module) = self.known.borrow().get(&key) {
            return Ok(*module);
        }
        let source = std::fs::read(self.root.join(&key.0)).map_err(|_| {
            let message = format!("Cannot find module '{}'", key.0.display());
            vm.fail(ErrorKind::Type, &message)
        })?;
        let module = match key.1.as_str() {
            "" => vm.parse_module(&source, &key.0.display().to_string(), 1)?,
            "json" => {
                let text = js::string::Str::from_wtf8(&vm.heap, &source);
                vm.new_value_module(vm.parse_json(text)?)
            }
            "text" => vm.new_value_module(js::string::Str::from_wtf8(&vm.heap, &source).into()),
            "bytes" => {
                let made = vm.new_buffer_of(&source)?;
                let view = js::buffer::ViewData {
                    buffer: vm.freeze_buffer(made),
                    element: js::buffer::Element::Uint8,
                    offset: 0,
                    fixed: Some(source.len()),
                };
                let array = vm.new_typed(js::buffer::Element::Uint8, view, None);
                vm.new_value_module(array.into())
            }
            kind => {
                let message = format!("Modules of type '{kind}' are not supported");
                return Err(vm.fail(ErrorKind::Type, &message));
            }
        };
        self.known.borrow_mut().insert(key, module);
        Ok(module)
    }
}

impl Host for Loader {
    fn load(
        &self,
        vm: &Vm,
        referrer: &Script,
        specifier: JsStr,
        attributes: &[(JsStr, JsStr)],
        ticket: u32,
    ) {
        let from = referrer.mark.base.as_ref().unwrap_or(&referrer.name);
        let folder = Path::new(from).parent().unwrap_or(Path::new(""));
        let name = specifier.to_string();
        let path = folder.join(name.trim_start_matches("./"));
        let kind = attributes
            .first()
            .map_or_else(String::new, |(_, value)| value.to_string());
        let found = self.find(vm, path, kind);
        vm.finish_load(ticket, found.map_err(|_| vm.take_exception()));
    }

    fn fill_meta(&self, _: &Vm, _: &Script, _: Obj) {}
}

/// Runs a test that is a module. Returns the error it fails with.
fn run_module(vm: &Vm, loader: &Loader, path: &Path) -> Option<Value> {
    let module = match loader.find(vm, path.to_owned(), String::new()) {
        Ok(module) => module,
        Err(_) => return Some(vm.take_exception()),
    };
    let failed = |promise: Obj| {
        vm.run_jobs();
        let data = promise.data::<js::PromiseData>()?;
        (data.state() == js::PromiseState::Rejected).then(|| data.result())
    };
    if let Some(error) = failed(vm.load_requests(module)) {
        return Some(error);
    }
    if vm.link(module).is_err() {
        return Some(vm.take_exception());
    }
    failed(vm.evaluate(module))
}

/// The harness and the suite.
struct Suite {
    /// The folder of the suite.
    root: PathBuf,
    /// Files of the harness that were read.
    harness: HashMap<String, Vec<u8>>,
}

impl Suite {
    /// Returns a file of the harness.
    fn harness(&mut self, name: &str) -> Vec<u8> {
        let path = self.root.join("harness").join(name);
        let read = || std::fs::read(path).unwrap_or_default();
        self.harness
            .entry(name.to_owned())
            .or_insert_with(read)
            .clone()
    }

    /// Runs a test in one mode. Returns why it failed.
    fn run(&mut self, path: &Path, source: &[u8], meta: &Meta, strict: bool) -> Option<String> {
        let has = |flag: &str| meta.flags.iter().any(|known| known == flag);
        PRINTED.set(Vec::new());
        AGENTS.with_borrow_mut(|agents| {
            agents.buffers.clear();
            while agents.reports.try_recv().is_ok() {}
        });
        TIMERS.set(Vec::new());
        let vm = Vm::new();
        vm.can_block.set(!has("CanBlockIsFalse"));
        vm.new_realm();
        install(&vm);
        let done = Arc::new(Mutex::new(false));
        let (flag, finished) = (vm.interrupt.clone(), done.clone());
        std::thread::spawn(move || {
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(LIMIT) {
                std::thread::sleep(Duration::from_millis(20));
                if finished.lock().is_ok_and(|done| *done) {
                    return;
                }
            }
            flag.store(true, Ordering::Relaxed);
            std::thread::sleep(Duration::from_secs(5));
            if !finished.lock().is_ok_and(|done| *done) {
                std::process::abort();
            }
        });
        let result = self.check(&vm, path, source, meta, strict);
        if let Ok(mut done) = done.lock() {
            *done = true;
        }
        result
    }

    /// Runs a test in an engine that is ready.
    fn check(
        &mut self,
        vm: &Vm,
        path: &Path,
        source: &[u8],
        meta: &Meta,
        strict: bool,
    ) -> Option<String> {
        let has = |flag: &str| meta.flags.iter().any(|known| known == flag);
        if !has("raw") {
            let mut files = vec!["assert.js".to_owned(), "sta.js".to_owned()];
            if has("async") {
                files.push("doneprintHandle.js".to_owned());
            }
            files.extend(meta.includes.iter().cloned());
            for file in files {
                if vm.run_script(&self.harness(&file), &file).is_err() {
                    let (name, message) = describe(vm, vm.take_exception());
                    return Some(format!("harness {file}: {name}: {message}"));
                }
            }
        }
        let known = Rc::<RefCell<HashMap<_, gc::Gc<Module>>>>::default();
        let roots = known.clone();
        vm.heap.add_root(move |marker| {
            for module in roots.borrow().values() {
                marker.mark(*module);
            }
        });
        let loader = Rc::new(Loader {
            root: self.root.join("test"),
            known,
        });
        *vm.host.borrow_mut() = Some(loader.clone());
        let name = path.display().to_string();
        let is_module = has("module");
        let result = if is_module {
            Ok(Value::UNDEFINED)
        } else if strict {
            let mut text = b"\"use strict\";\n".to_vec();
            text.extend_from_slice(source);
            vm.run_script_at(&text, &name, 0)
        } else {
            vm.run_script(source, &name)
        };
        let mut error = result.is_err().then(|| vm.take_exception());
        if is_module {
            error = run_module(vm, &loader, path);
        }
        loop {
            vm.run_jobs();
            let waits = vm.poll_waits();
            let now = Instant::now();
            let due = TIMERS.with_borrow_mut(|timers| {
                let at = timers.iter().position(|(until, _)| *until <= now)?;
                Some(timers.remove(at).1)
            });
            if let Some(entry) = due {
                let function = vm.get(entry, vm.key("callback"));
                let called = function.and_then(|function| vm.call(function, Value::UNDEFINED, &[]));
                if called.is_err() {
                    error = Some(vm.take_exception());
                }
                continue;
            }
            let is_waiting = waits || TIMERS.with_borrow(|timers| !timers.is_empty());
            let is_done = PRINTED.with_borrow(|printed| !printed.is_empty());
            if !is_waiting || is_done || vm.is_interrupted() {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        vm.run_jobs();
        if vm.is_interrupted() {
            return Some("timeout".to_owned());
        }
        let error = error.map(|error| describe(vm, error));
        if let Some((_, wanted)) = &meta.negative {
            return match error {
                Some((name, _)) if name == *wanted => None,
                Some((name, message)) => Some(format!("wanted {wanted}, got {name}: {message}")),
                None => Some(format!("wanted {wanted}, got no error")),
            };
        }
        if let Some((name, message)) = error {
            return Some(format!("{name}: {message}"));
        }
        if has("async") {
            let printed = PRINTED.take();
            return match printed.first() {
                Some(line) if line == "Test262:AsyncTestComplete" => None,
                Some(line) => Some(line.clone()),
                None => Some("never finished".to_owned()),
            };
        }
        None
    }
}

/// Runs the tests named on the standard input.
fn work(root: PathBuf) {
    let mut suite = Suite {
        root,
        harness: HashMap::new(),
    };
    for line in std::io::stdin().lines() {
        let Ok(line) = line else { return };
        let path = suite.root.join("test").join(&line);
        let source = std::fs::read(&path).unwrap_or_default();
        let meta = meta(&String::from_utf8_lossy(&source));
        let has = |flag: &str| meta.flags.iter().any(|known| known == flag);
        let modes: &[bool] = if has("onlyStrict") {
            &[true]
        } else if has("noStrict") || has("raw") || has("module") {
            &[false]
        } else {
            &[false, true]
        };
        for strict in modes {
            let result = suite.run(Path::new(&line), &source, &meta, *strict);
            let result = result.unwrap_or_default().replace(['\n', '\r'], " ");
            let mode = if *strict { "strict" } else { "sloppy" };
            println!("{mode}\t{result}");
        }
        println!("end");
        let _ = std::io::stdout().flush();
    }
}

/// A child process that runs tests.
struct Worker {
    /// The process.
    child: Child,
    /// Takes the paths.
    input: ChildStdin,
    /// Gives the results.
    output: BufReader<ChildStdout>,
}

/// Starts a child process.
fn start(root: &Path) -> Worker {
    let program = std::env::current_exe().expect("the program has a path");
    let mut child = Command::new(program)
        .arg("--worker")
        .arg(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("the program can be started");
    let input = child.stdin.take().expect("it has an input");
    let output = BufReader::new(child.stdout.take().expect("it has an output"));
    Worker {
        child,
        input,
        output,
    }
}

/// Lets a worker run one test. Returns the results by mode, or nothing if it
/// died.
fn ask(worker: &mut Worker, path: &str) -> Option<Vec<(String, String)>> {
    writeln!(worker.input, "{path}").ok()?;
    let mut results = Vec::new();
    loop {
        let mut line = String::new();
        if worker.output.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let line = line.trim_end_matches('\n');
        if line == "end" {
            return Some(results);
        }
        let (mode, result) = line.split_once('\t')?;
        results.push((mode.to_owned(), result.to_owned()));
    }
}

/// Finds all tests in a folder.
fn find(folder: &Path, root: &Path, found: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            find(&path, root, found);
            continue;
        }
        let name = path.to_string_lossy();
        if name.ends_with(".js")
            && !name.contains("_FIXTURE")
            && let Ok(short) = path.strip_prefix(root)
        {
            found.push(short.to_string_lossy().into_owned());
        }
    }
}

/// Runs the suite.
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|first| first == "--worker") {
        let root = PathBuf::from(&args[1]);
        let run = move || work(root);
        let thread = std::thread::Builder::new().stack_size(16 << 20).spawn(run);
        let _ = thread.map(|thread| thread.join());
        return;
    }
    let root = PathBuf::from(args.first().expect("the folder of the suite"));
    let filters = &args[1..];
    let tests = root.join("test");
    let mut paths = Vec::new();
    find(&tests, &tests, &mut paths);
    paths.retain(|path| filters.is_empty() || filters.iter().any(|filter| path.contains(filter)));
    paths.sort();
    let queue = Mutex::new(VecDeque::from(paths));
    let results = Mutex::new(Vec::new());
    let start_time = Instant::now();
    let threads = std::thread::available_parallelism().map_or(4, |count| count.get().min(12));
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                let mut worker = start(&root);
                loop {
                    let next = queue.lock().ok().and_then(|mut queue| queue.pop_front());
                    let Some(path) = next else { break };
                    let outcome = ask(&mut worker, &path).unwrap_or_else(|| {
                        let _ = worker.child.wait();
                        worker = start(&root);
                        vec![("both".to_owned(), "crashed".to_owned())]
                    });
                    if let Ok(mut results) = results.lock() {
                        results.extend(
                            outcome
                                .into_iter()
                                .map(|(mode, result)| (path.clone(), mode, result)),
                        );
                    }
                }
                let _ = worker.child.kill();
                let _ = worker.child.wait();
            });
        }
    });
    let mut results = results.into_inner().unwrap_or_default();
    results.sort();
    let failed: Vec<_> = results
        .iter()
        .filter(|(_, _, result)| !result.is_empty())
        .collect();
    let mut text = String::new();
    for (path, mode, result) in &failed {
        text.push_str(&format!("{path}\t{mode}\t{result}\n"));
    }
    let _ = std::fs::write("build/test262.txt", text);
    println!(
        "{} of {} pass in {:.1?}",
        results.len() - failed.len(),
        results.len(),
        start_time.elapsed()
    );
}
