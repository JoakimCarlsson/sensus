#!/usr/bin/env python3
"""Generate crates/url/src/suffixes.txt from the public suffix list.

Usage: tools/suffixes.py path/to/public_suffix_list.dat

Rules are written in ASCII, one to a line, sorted by bytes.
"""

import pathlib
import sys


def ascii_label(label):
    """Return a label of a rule in the form domain names have on the wire."""
    if label.isascii():
        return label
    return "xn--" + label.encode("punycode").decode()


def main():
    """Write the rules next to the code that reads them."""
    rules = set()
    for line in pathlib.Path(sys.argv[1]).read_text(encoding="utf-8").splitlines():
        rule = line.strip()
        if not rule or rule.startswith("//"):
            continue
        mark = "!" if rule.startswith("!") else ""
        labels = rule[len(mark) :].lower().split(".")
        rules.add(mark + ".".join(ascii_label(label) for label in labels))
    target = pathlib.Path(__file__).parent.parent / "crates/url/src/suffixes.txt"
    target.write_text("\n".join(sorted(rules)) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
