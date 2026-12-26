#!/usr/bin/env python3
"""Generate crates/html/src/entities.txt from the HTML standard's entities.json.

Usage: tools/entities.py path/to/entities.json

Each line holds a name without its ampersand, a space and the replacement.
Names that also work without a semicolon come a second time without one. Lines
are sorted by bytes so that the tokenizer can search them in place.
"""

import json
import pathlib
import sys


def main():
    """Write the table next to the tokenizer."""
    source = json.loads(pathlib.Path(sys.argv[1]).read_text(encoding="utf-8"))
    lines = []
    for name, entry in source.items():
        value = entry["characters"].replace("\n", "\\n").replace("\t", "\\t")
        lines.append(f"{name[1:]} {value}")
    lines.sort(key=lambda line: line.split(" ", 1)[0].encode())
    target = pathlib.Path(__file__).parent.parent / "crates/html/src/entities.txt"
    target.write_text("\n".join(lines) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
