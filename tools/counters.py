#!/usr/bin/env python3
"""Writes the ready-made counter styles of the W3C note as a table.

Usage: python3 tools/counters.py page.html crates/layout/src/counters.txt > ready.txt

The page is https://w3c.github.io/predefined-counter-styles/. Each rule becomes
a line with its name and its descriptors between bars. Styles the given table
has already are left out.
"""

import html
import re
import sys

COMMENT = re.compile(r"/\*.*?\*/", re.S)
RULE = re.compile(r"@counter-style\s+([-\w]+)\s*\{(.*?)\n?\s*\}", re.S)
STRING = r"'(?:[^'\\]|\\.)*'|\"(?:[^\"\\]|\\.)*\""
DESCRIPTOR = re.compile(r"([-a-z]+)\s*:\s*((?:%s|[^;'\"])*)" % STRING)


WORD = re.compile(r"(%s)|([^\s,'\"]+)" % STRING)


def quoted(key, match):
    """Returns a symbol in quotes. The note writes symbols as bare escapes,
    where the space that ends one would join it to the next."""
    string, word = match.groups()
    if string or (key == "additive-symbols" and word.isdigit()):
        return string or word
    return f"'{word}'"


def clean(key, value):
    """Puts the value of a descriptor on one line, with its symbols in quotes,
    and the bars in it escaped."""
    value = " ".join(value.split()).replace("|", "\\7C ")
    if key.endswith("symbols"):
        return WORD.sub(lambda match: quoted(key, match), value)
    return value


def rules(page):
    """Returns the names and descriptors of the rules of the page."""
    text = COMMENT.sub(" ", html.unescape(re.sub(r"<[^>]*>", "", page)))
    for name, body in RULE.findall(text):
        found = [(key, clean(key, value)) for key, value in DESCRIPTOR.findall(body)]
        if any(key == "system" or key.endswith("symbols") for key, _ in found):
            yield name, found


def main():
    """Prints the lines of the styles the table does not have."""
    page, table = (open(path, encoding="utf-8").read() for path in sys.argv[1:3])
    known = {line.split("|")[0].strip() for line in table.splitlines()}
    for name, found in rules(page):
        if name not in known:
            known.add(name)
            print(" | ".join([name, *(f"{key}: {value}" for key, value in found)]))


if __name__ == "__main__":
    main()
