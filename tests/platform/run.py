#!/usr/bin/env python3
"""Checks that the program works on the system it was built for.

Usage: python3 tests/platform/run.py path/to/sensus

It runs a page from a file, takes pictures of it, loads a page over TLS, and
drives the browser over HTTP and over pipes. The pictures stay in
`build/platform`.
"""
import json
import os
import re
import subprocess
import sys
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BIN = str(Path(sys.argv[1]).resolve())
OUT = ROOT / "build" / "platform"
PAGE = (Path(__file__).parent / "page.html").resolve().as_uri()
PLATFORM = {"win32": "Win32", "darwin": "MacIntel"}.get(sys.platform, "Linux x86_64")


def run(*words):
    """Runs the program and returns what it printed."""
    done = subprocess.run([BIN, *words], capture_output=True, timeout=120)
    assert done.returncode == 0, (words, done.returncode, done.stderr.decode())
    return done.stdout


def evaluate(script):
    """Returns what a script on the page returns."""
    return json.loads(run("eval", "--script", script, PAGE))


def check_page():
    """The engine, WebAssembly, WebGL, deep calls and what the system tells."""
    found = evaluate("window.result")
    print(json.dumps(found, indent=1), flush=True)
    assert found["wasm"] == 5 and found["num"] == "1.234,5", found
    assert found["deep"] == "RangeErrortrue" and found["random"] == 36, found
    assert found["platform"] == PLATFORM and found["zone"], found
    widths = evaluate("[...document.querySelectorAll('span')].map(own => own.offsetWidth)")
    assert len(widths) == 3 and min(widths) > 100 and len(set(widths)) == 3, widths


def check_pictures():
    """Text is drawn, and a PDF file is written."""
    for name, words in [("page.png", ["screenshot"]), ("page.pdf", ["pdf"])]:
        run(*words, "-o", str(OUT / name), PAGE)
        assert (OUT / name).stat().st_size > 5000, name


def check_network():
    """A page comes over TLS."""
    assert b"Example Domain" in run("html", "https://example.com/")


def check_driving():
    """The protocol of DevTools answers over a socket, and over pipes."""
    process = subprocess.Popen([BIN, "--headless", "--remote-debugging-port=0"],
                               stderr=subprocess.PIPE, text=True)
    try:
        lines = iter(process.stderr.readline, "")
        port = next(found[1] for line in lines if (found := re.search(r"ws://[^/]*:(\d+)/", line)))
        address = f"http://127.0.0.1:{port}/json/version"
        with urllib.request.urlopen(address, timeout=30) as reply:
            print(json.load(reply)["User-Agent"], flush=True)
    finally:
        process.kill()
        process.wait()
    if os.name == "posix":
        check_pipe()


def check_pipe():
    """The files 3 and 4 carry messages, and closing them ends the program."""
    (from_us, to_it), (from_it, to_us) = os.pipe(), os.pipe()
    script = f'exec "$0" --headless --remote-debugging-pipe 3<&{from_us} 4>&{to_us}'
    process = subprocess.Popen(["sh", "-c", script, BIN], pass_fds=[from_us, to_us])
    os.close(from_us)
    os.close(to_us)
    os.write(to_it, b'{"id":1,"method":"Browser.getVersion"}\0')
    assert b'"id":1' in os.read(from_it, 65536)
    os.close(to_it)
    assert process.wait(timeout=30) == 0


def main():
    """Runs every check, raising on the first that fails."""
    OUT.mkdir(parents=True, exist_ok=True)
    for check in (check_pictures, check_page, check_network, check_driving):
        check()
        print(check.__name__, "passed", flush=True)


if __name__ == "__main__":
    main()
