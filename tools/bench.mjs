/**
 * Compares this browser with others on the same work: starting, single pages,
 * the HTTP service, a crawl and a shop driven over the DevTools protocol.
 *
 * Usage: node tools/bench.mjs <site> <name=program>... [--rounds N] [--only LIST]
 *
 * The site is the folder `public` of https://github.com/lightpanda-io/demo.
 * It is served from this process, with the pictures it takes from elsewhere
 * replaced by one of its own, so nothing depends on the network. Rounds
 * take turns between the programs; medians are printed. Memory is the largest
 * sum of the proportional shares (PSS) of all processes of a program.
 */

import { spawn } from "node:child_process";
import { createReadStream, existsSync, readFileSync, readdirSync, statSync } from "node:fs";
import http from "node:http";
import { extname, join } from "node:path";

const words = process.argv.slice(2);

/** Takes an option with a value out of the arguments. */
const option = (name, other) => {
  const at = words.indexOf(name);
  return at < 0 ? other : words.splice(at, 2)[1];
};

const rounds = Number(option("--rounds", "5"));
const only = option("--only", "").split(",").filter(Boolean);
const [site, ...pairs] = words;
const programs = pairs.map((pair) => pair.split("="));

const KINDS = { ".html": "text/html", ".js": "text/javascript", ".json": "application/json", ".css": "text/css" };

/** Serves the files of the site. */
const server = http.createServer((request, response) => {
  let path = join(site, decodeURIComponent(new URL(request.url, "http://x").pathname));
  if (existsSync(path) && statSync(path).isDirectory()) path = join(path, "index.html");
  if (!existsSync(path)) return response.writeHead(404).end();
  const own = /\/amiibo\/.*\.json$/.test(path);
  const text = own && readFileSync(path, "utf8").replace(/https:[^"]*/, "/campfire-commerce/images/logo.jpg");
  response.writeHead(200, {
    "Content-Type": KINDS[extname(path)] ?? "application/octet-stream",
    "Content-Length": own ? Buffer.byteLength(text) : statSync(path).size,
  });
  if (own) return response.end(text);
  createReadStream(path).pipe(response);
});
await new Promise((done) => server.listen(0, "127.0.0.1", done));
const base = `http://127.0.0.1:${server.address().port}`;
const amiibos = readdirSync(join(site, "amiibo")).filter((name) => name.endsWith(".html"));

/** Returns a process and all it started. */
const family = (pid) => {
  const found = [pid];
  for (const own of found) {
    try {
      for (const thread of readdirSync(`/proc/${own}/task`)) {
        const children = readFileSync(`/proc/${own}/task/${thread}/children`, "utf8");
        found.push(...children.split(" ").filter(Boolean).map(Number));
      }
    } catch { }
  }
  return found;
};

/** Returns the memory of a process and all it started, in MiB. */
const memory = (pid) => {
  let sum = 0;
  for (const own of family(pid)) {
    try {
      sum += Number(readFileSync(`/proc/${own}/smaps_rollup`, "utf8").match(/^Pss:\s+(\d+)/m)[1]);
    } catch { }
  }
  return sum / 1024;
};

/** Returns the processor time of a process and all it started, in ms. */
const work = (pid) => {
  let sum = 0;
  for (const own of family(pid)) {
    try {
      const parts = readFileSync(`/proc/${own}/stat`, "utf8").split(") ")[1].split(" ");
      sum += Number(parts[11]) + Number(parts[12]) + Number(parts[13]) + Number(parts[14]);
    } catch { }
  }
  return sum * 10;
};

/** Runs a program until it ends. Returns its wall and processor time. */
const once = (program, list) =>
  new Promise((done, fail) => {
    const script = 'import os,sys,time\ns=time.perf_counter()\np=os.spawnvp(os.P_NOWAIT,sys.argv[1],sys.argv[1:])\n' +
      "_,c,u=os.wait4(p,0)\nprint(chr(10),time.perf_counter()-s,u.ru_utime+u.ru_stime,u.ru_maxrss/1024,c)";
    const child = spawn("python3", ["-c", script, program, ...list], { stdio: ["ignore", "pipe", "inherit"] });
    let text = "";
    child.stdout.on("data", (part) => (text += part));
    child.on("close", () => {
      const [wall, cpu, most, code] = text.trim().split(/\s+/).slice(-4).map(Number);
      if (code !== 0) return fail(new Error(`${program} ${list.join(" ")} ended with ${code}`));
      done({ wall: wall * 1000, cpu: cpu * 1000, memory: most });
    });
  });

/** Starts a server and waits until it answers at a path. */
const start = async (program, list, path) => {
  const port = 20000 + Math.floor(Math.random() * 20000);
  const child = spawn(program, list.map((word) => word.replace("PORT", port)), { stdio: "ignore" });
  const at = `http://127.0.0.1:${port}`;
  for (let tries = 0; tries < 500; tries++) {
    const answer = await fetch(at + path).catch(() => null);
    if (answer?.ok) return { child, at };
    await new Promise((done) => setTimeout(done, 5));
  }
  throw new Error(`${program} does not answer`);
};

/** Measures work given to a server. */
const measure = async (program, list, path, body) => {
  const { child, at } = await start(program, list, path);
  let most = 0;
  const watch = setInterval(() => (most = Math.max(most, memory(child.pid))), 20);
  const before = work(child.pid);
  const from = performance.now();
  await body(at);
  const wall = performance.now() - from;
  const cpu = work(child.pid) - before;
  clearInterval(watch);
  most = Math.max(most, memory(child.pid));
  child.kill();
  await new Promise((done) => child.on("exit", done));
  return { wall, cpu, memory: most };
};

const agent = new http.Agent({ keepAlive: true, maxSockets: 64 });

/** Sends a job to a service. Returns the body of the answer. */
const post = (at, path, job) =>
  new Promise((done, fail) => {
    const request = http.request(at + path, { method: "POST", agent, headers: { "Content-Type": "application/json" } });
    request.on("response", (response) => {
      const parts = [];
      response.on("data", (part) => parts.push(part));
      response.on("end", () => {
        const body = Buffer.concat(parts);
        if (response.statusCode === 200) done(body);
        else fail(new Error(`${path}: ${response.statusCode} ${body}`));
      });
    });
    request.on("error", fail);
    request.end(JSON.stringify(job));
  });

/** Calls a function for all items, some at the same time. */
const spread = async (items, width, body) => {
  const rest = [...items];
  const lane = async () => {
    while (rest.length > 0) await body(rest.shift());
  };
  await Promise.all(Array.from({ length: width }, lane));
};

/** Speaks the DevTools protocol. */
class Remote {
  /** Connects to a browser. */
  static async open(at) {
    const { webSocketDebuggerUrl } = await (await fetch(`${at}/json/version`)).json();
    const remote = new Remote();
    remote.socket = new WebSocket(webSocketDebuggerUrl);
    remote.waits = new Map();
    remote.last = 0;
    await new Promise((done) => (remote.socket.onopen = done));
    remote.socket.onmessage = ({ data }) => {
      const message = JSON.parse(data);
      const key = message.id ?? `${message.sessionId}:${message.method}`;
      remote.waits.get(key)?.(message);
      remote.waits.delete(key);
    };
    return remote;
  }

  /** Sends a command and returns its result. */
  send(method, params = {}, sessionId = undefined) {
    const id = ++this.last;
    this.socket.send(JSON.stringify({ id, method, params, sessionId }));
    return new Promise((done, fail) =>
      this.waits.set(id, (message) => (message.error ? fail(new Error(message.error.message)) : done(message.result))),
    );
  }

  /** Waits for an event of a session. */
  event(sessionId, method) {
    return new Promise((done) => this.waits.set(`${sessionId}:${method}`, done));
  }
}

const SHOP = `new Promise((done) => {
  const look = () => {
    const price = document.querySelector('#product-price')?.textContent;
    const reviews = document.querySelectorAll('#product-reviews > div').length;
    const related = document.querySelectorAll('#product-related > div').length;
    price && reviews && related ? done([price, reviews, related].join(' ')) : setTimeout(look, 1);
  };
  look();
})`;

/** Visits the shop in contexts of their own. */
const shop = (count) => async (at) => {
  const remote = await Remote.open(at);
  for (let run = 0; run < count; run++) {
    const { browserContextId } = await remote.send("Target.createBrowserContext");
    const { targetId } = await remote.send("Target.createTarget", { url: "about:blank", browserContextId });
    const { sessionId } = await remote.send("Target.attachToTarget", { targetId, flatten: true });
    await remote.send("Page.enable", {}, sessionId);
    const loaded = remote.event(sessionId, "Page.loadEventFired");
    await remote.send("Page.navigate", { url: `${base}/campfire-commerce/` }, sessionId);
    await loaded;
    const params = { expression: SHOP, awaitPromise: true, returnByValue: true };
    const { result } = await remote.send("Runtime.evaluate", params, sessionId);
    if (result.value !== "$244.99 3 3") throw new Error(`the shop shows ${JSON.stringify(result)}`);
    await remote.send("Target.closeTarget", { targetId });
    await remote.send("Target.disposeBrowserContext", { browserContextId });
  }
  remote.socket.close();
};

/** Visits all figures in one tab. */
const crawl = async (at) => {
  const remote = await Remote.open(at);
  const { targetId } = await remote.send("Target.createTarget", { url: "about:blank" });
  const { sessionId } = await remote.send("Target.attachToTarget", { targetId, flatten: true });
  await remote.send("Page.enable", {}, sessionId);
  let letters = 0;
  for (const name of amiibos) {
    const loaded = remote.event(sessionId, "Page.loadEventFired");
    await remote.send("Page.navigate", { url: `${base}/amiibo/${name}` }, sessionId);
    await loaded;
    const params = { expression: "document.body.innerText.length", returnByValue: true };
    letters += (await remote.send("Runtime.evaluate", params, sessionId)).result.value;
  }
  if (letters < amiibos.length * 10) throw new Error("the figures are empty");
  remote.socket.close();
};

const SMALL = "<title>Small</title><h1>Hello</h1><p>A <a href=/x>small</a> page.</p>";
const serve = ["serve", "--port", "PORT"];
const control = (program) =>
  program.includes("blood") ? ["serve", "--cdp", "--port", "PORT", "--allow-private-networks"] : ["--headless", "--remote-debugging-port=PORT", "--no-startup-window"];

/** The kinds of work. */
const WORK = {
  "start markdown": (program) => once(program, ["markdown", "--html", SMALL]),
  "start picture": (program) => once(program, ["screenshot", "--html", SMALL]),
  "shop markdown": (program) => once(program, ["markdown", `${base}/campfire-commerce/`]),
  "shop picture": (program) => once(program, ["screenshot", `${base}/campfire-commerce/`]),
  "service 300 markdown": (program) =>
    measure(program, serve, "/health", (at) => spread(Array(300).fill(0), 1, () => post(at, "/v1/markdown", { html: SMALL }))),
  "service 200 pictures": (program) =>
    measure(program, serve, "/health", (at) => spread(Array(200).fill(0), 1, () => post(at, "/v1/screenshot", { html: SMALL }))),
  "service 900 figures by 8": (program) =>
    measure(program, serve, "/health", (at) =>
      spread(amiibos, 8, (name) => post(at, "/v1/markdown", { url: `${base}/amiibo/${name}` }))),
  "devtools 100 shops": (program) => measure(program, control(program), "/json/version", shop(100)),
  "devtools crawl": (program) => measure(program, control(program), "/json/version", crawl),
};

/** Returns the middle of some numbers. */
const median = (list) => [...list].sort((a, b) => a - b)[Math.floor(list.length / 2)];

for (const [name, path] of programs) console.log(`${name}: ${statSync(path).size} bytes`);
for (const [title, run] of Object.entries(WORK)) {
  if (only.length > 0 && !only.some((part) => title.includes(part))) continue;
  const results = new Map(programs.map(([name]) => [name, []]));
  for (let round = 0; round < rounds; round++) {
    for (const [name, path] of round % 2 === 0 ? programs : [...programs].reverse()) {
      try {
        results.get(name).push(await run(path));
      } catch (error) {
        console.log(`${title}: ${name}: ${error.message}`);
      }
    }
  }
  for (const [name, list] of results) {
    if (list.length === 0) continue;
    const read = (part) => median(list.map((own) => own[part])).toFixed(1).padStart(8);
    console.log(`${title.padEnd(26)} ${name.padEnd(8)} ${read("wall")} ms ${read("cpu")} ms cpu ${read("memory")} MiB`);
  }
}
process.exit(0);
