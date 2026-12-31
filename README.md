# sensus

[![CI](https://github.com/JoakimCarlsson/sensus/actions/workflows/ci.yml/badge.svg)](https://github.com/JoakimCarlsson/sensus/actions/workflows/ci.yml)

A headless browser in one 30 MB file, written from scratch in Rust.

sensus loads pages, runs their JavaScript, and gives you Markdown, data, screenshots or PDFs. Use it from the command line, over HTTP, from Playwright, Puppeteer or Selenium, or as browser tools for a language model.

It is not built on Chromium, WebKit or Gecko. The HTML parser, CSS and layout, JavaScript and WebAssembly engines, WebGL, fonts, and image, audio and video codecs are all in this repository. TLS is the only part that comes from other projects: `rustls`, `ring` and `webpki-roots`.

> [!NOTE]
> sensus is young (0.1.0). Many sites work, but it does not support everything Chrome does. See [Compatibility](#compatibility).

## Quick start

There are no releases yet, so build it with the latest stable [Rust](https://rustup.rs) and a C compiler:

```sh
git clone https://github.com/JoakimCarlsson/sensus
cd sensus
cargo build --release -p sensus
```

The program is `build/release/sensus` (`sensus.exe` on Windows). Copy it to a folder on your `PATH`, then:

```sh
sensus markdown example.com
sensus screenshot --full-page -o page.png example.com
```

It builds on Linux, macOS and Windows. On Linux the C library is built in, so the build needs a static glibc 2.36 or newer (`libc6-dev` on Debian and Ubuntu, `glibc-static` on Fedora), and the result runs on any distribution. Pages are drawn with the fonts installed on the system.

## Command line

```sh
# Only the main content, as Markdown
sensus markdown --main-only https://example.com

# Fields by CSS selector, as JSON
sensus extract --spec '{"link":{"selector":"a","attr":"href"}}' https://example.com

# What a script returns
sensus eval --script 'document.title' https://example.com

# A PDF
sensus pdf --paper A4 -o page.pdf https://example.com

# Several outputs from one visit
sensus render --outputs markdown,screenshot https://example.com
```

There are also `html`, `text`, `links`, `metadata` and `tables`. Several URLs can be given at once. `sensus help` lists the options for waiting, cookies, proxies, viewports and more.

## Playwright, Puppeteer and Selenium

sensus speaks the Chrome DevTools Protocol, WebDriver and WebDriver BiDi, and takes the place of the Chrome program:

```js
import { chromium } from "playwright-core";

const browser = await chromium.launch({ executablePath: "/path/to/sensus" });
const page = await browser.newPage();
await page.goto("https://example.com");
console.log(await page.title());
await browser.close();
```

Puppeteer's `launch` takes the same `executablePath`. To connect to a running browser instead:

```sh
sensus --headless --remote-debugging-port=9222
```

For WebDriver clients such as Selenium, `sensus --port=9515` answers as ChromeDriver does.

## HTTP service

```sh
sensus serve --port 9222
curl localhost:9222/v1/markdown -d '{"url":"https://example.com"}'
```

Each reading command has a path under `/v1`, and `/openapi.json` describes them. The service listens on `127.0.0.1` only. Any other address needs a token, best set in `SENSUS_TOKEN`.

## Models and agents

`sensus mcp` offers browser tools to a model over the [Model Context Protocol](https://modelcontextprotocol.io). Most clients take a configuration like this:

```json
{
  "mcpServers": {
    "sensus": { "command": "/path/to/sensus", "args": ["mcp"] }
  }
}
```

`sensus serve --mcp` offers the same over HTTP. `sensus agent` is a prompt with these tools and a model of your choice: set a key such as `ANTHROPIC_API_KEY` or `OPENAI_API_KEY`, or use a local server such as Ollama. `sensus run FILE.js` runs a page script without a model.

Local files and private networks are off by default. Text from web pages is untrusted, so be careful about which actions you let a model take.

## Security

DevTools, the HTTP service and MCP run each page in a sandboxed process of its own. The sandbox uses seccomp and Landlock on Linux, Seatbelt on macOS, and a low integrity level on Windows. `--single-process` turns it off.

Commands such as `sensus markdown` and `sensus agent` load pages in their own process, **without** the sandbox, unless you add `--isolate`. Add it for pages you do not trust.

The code has had no outside security audit.

## Speed

The same work given to sensus and to Chrome 151 over the DevTools Protocol, with pages from a local server:

| Work | | Time | Processor time | Peak memory |
|---|---|---:|---:|---:|
| 100 visits to a shop page, each in a new context | sensus | 0.42 s | not comparable | 21 MiB |
| | Chrome | 10.6 s | 35.6 s | 432 MiB |
| Crawl of a local site in one tab | sensus | 0.57 s | 0.43 s | 27 MiB |
| | Chrome | 18.9 s | 28.5 s | 551 MiB |

These are medians of five runs on Linux with a Ryzen 9 9950X3D, measured with `tools/bench.mjs`. The first processor time is left out because the script misses page processes that have already ended. Memory is sampled every 20 ms, so short peaks can be missed.

JavaScript runs in an interpreter without a JIT compiler, so pages that compute a lot can be slower than in Chrome.

## Compatibility

Results on Linux in December 2026:

| Suite | Passed | Counted |
|---|---:|---|
| test262 (JavaScript) | 103,791 of 103,970 | all tests run |
| web-platform-tests | 40,538 of 49,061 | test files, without tentative and Chrome-only ones and those that need a driver, a permission or HTTP/3 |
| Playwright, page tests | 2,622 of 2,625 | tests Chrome passes |
| Puppeteer | 1,595 of 1,618 | tests Chrome passes |
| Selenium | 743 of 745 | tests Chrome passes |
| WebDriver, from web-platform-tests | 3,617 of 3,631 | tests Chrome passes |
| WebDriver BiDi, from web-platform-tests | 5,915 of 5,934 | tests Chrome passes |

Known gaps include parts of CSS grid, anchor positioning and view transitions.

sensus presents itself to sites as headless Chrome 151.

## Development

```sh
cargo test --workspace
cargo fmt --all --check
python3 tests/platform/run.py build/release/sensus
python3 tests/tools/run.py build/release/sensus
```

The last two check the finished program and need a release build. The code is split into crates under `crates/`:

| Part | Crates |
|---|---|
| Programs and protocols | `sensus`, `devtools`, `webdriver`, `tools`, `job` |
| Pages | `page`, `web`, `dom`, `html`, `css`, `layout`, `render`, `extract` |
| Scripts | `js`, `wasm`, `regex`, `gc` |
| Graphics and media | `paint`, `gl`, `font`, `image`, `pdf`, `video`, `audio`, `media` |
| Text and time | `unicode`, `encoding`, `locale`, `time` |
| System | `net`, `url`, `compress`, `json`, `ipc`, `sandbox`, `heap` |

The scripts in `tools/` generate data tables from published standards and databases, and measure speed.

## License

[MIT](LICENSE). The program also contains data with terms of its own, including the Unicode Character Database and CLDR (Unicode License) and the Public Suffix List (MPL 2.0).
