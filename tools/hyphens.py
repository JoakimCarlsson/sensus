#!/usr/bin/env python3
"""Generate crates/unicode/src/data/hyphens.bin from the patterns of hyph-utf8.

Usage: tools/hyphens.py path/to/hyph-utf8/tex/generic/hyph-utf8/patterns/tex

The table starts with the number of languages in 2 bytes, and for each of them
its tag in 8 bytes, where its part starts in 4, and how many letters there are
at least before and after a hyphen in one each. All numbers are little-endian,
and offsets in a part count from its start.

A part has the offset of its levels in 4 bytes, that of its root in 4, the
number of its letters in 2, and its letters in 2 each, sorted. Levels are kept
once each: how many zeros come first, how many others follow, and those.

The patterns are a tree. A node has the number of its branches in one byte and
then the branches: one byte with the number of a letter, 64 added if a pattern
ends there, 128 if more letters follow, then the offset of the levels in 2
bytes and that of the next node in 3, if they are there. Nodes that are the
same are kept once.

The notices of the files go to hyphens.txt beside the table.
"""

import pathlib
import re
import struct
import sys

SOURCE = pathlib.Path(sys.argv[1])
TARGET = pathlib.Path(__file__).parent.parent / "crates/unicode/src/data"

LANGUAGES = {
    "af": "af",
    "be": "be",
    "bg": "bg",
    "ca": "ca",
    "cy": "cy",
    "da": "da",
    "de": "de-1996",
    "el": "el-monoton",
    "en-gb": "en-gb",
    "en-us": "en-us",
    "es": "es",
    "et": "et",
    "eu": "eu",
    "fi": "fi",
    "fr": "fr",
    "ga": "ga",
    "gl": "gl",
    "hr": "hr",
    "it": "it",
    "ka": "ka",
    "lt": "lt",
    "no": "no",
    "nl": "nl",
    "pl": "pl",
    "pt": "pt",
    "ru": "ru",
    "sk": "sk",
    "sl": "sl",
    "sq": "sq",
    "sv": "sv",
    "tr": "tr",
    "uk": "uk",
}


def words_of(text, command):
    """Return the words in the curly brackets after a command."""
    text = re.sub(r"%.*", "", text)
    found = re.findall(r"\\" + command + r"\s*\{(.*?)\}", text, re.S)
    return [word for part in found for word in part.split()]


def pattern_of(word):
    """Return the letters of a pattern and the levels around them."""
    letters, levels = [], [0]
    for c in word:
        if c.isdigit():
            levels[-1] = int(c)
        else:
            letters.append(c)
            levels.append(0)
    return "".join(letters), levels


def exception_of(word):
    """Return a pattern for a whole word that says where its hyphens are."""
    letters, levels = ["."], [0, 10]
    for c in word:
        if c == "-":
            levels[-1] = 11
        else:
            letters.append(c)
            levels.append(10)
    levels[-1] = 10
    return "".join(letters) + ".", [*levels, 0]


def least_of(text):
    """Return how many letters go before and after a hyphen."""
    part = text.split("typesetting:")[-1] if "typesetting:" in text else text
    left = re.search(r"left:\s*(\d)", part)
    right = re.search(r"right:\s*(\d)", part)
    return int(left.group(1)) if left else 2, int(right.group(1)) if right else 2


def tree_of(patterns):
    """Return the patterns as nested dictionaries by letter."""
    root = {}
    for letters, levels in patterns.items():
        node = root
        for c in letters[:-1]:
            node = node.setdefault(c, [None, {}])[1]
        node.setdefault(letters[-1], [None, {}])[0] = levels
    return root


def part_of(text):
    """Return the part of the table for a language."""
    patterns = dict(pattern_of(word) for word in words_of(text, "patterns"))
    patterns.update(exception_of(word) for word in words_of(text, "hyphenation"))
    letters = sorted({c for pattern in patterns for c in pattern})
    assert len(letters) <= 64, len(letters)
    numbers = {c: number for number, c in enumerate(letters)}
    levels_out, levels_at = bytearray(), {}
    nodes_out, nodes_at = bytearray(), {}

    def put_levels(levels):
        """Add levels and return where they are."""
        skipped = next((at for at, level in enumerate(levels) if level), 0)
        kept = bytes(levels[skipped:]).rstrip(b"\0")
        packed = bytes((skipped, len(kept))) + kept
        if packed not in levels_at:
            levels_at[packed] = len(levels_out)
            levels_out.extend(packed)
        return levels_at[packed]

    def put_node(node):
        """Add a node after those below it and return where it is."""
        packed = bytearray((len(node),))
        for c in sorted(node):
            levels, below = node[c]
            mark = numbers[c] | (64 if levels else 0) | (128 if below else 0)
            packed.append(mark)
            if levels:
                packed += struct.pack("<H", put_levels(levels))
            if below:
                packed += struct.pack("<I", put_node(below))[:3]
        packed = bytes(packed)
        if packed not in nodes_at:
            nodes_at[packed] = len(nodes_out)
            nodes_out.extend(packed)
        return nodes_at[packed]

    root = put_node(tree_of(patterns))
    head = 10 + 2 * len(letters)
    made = struct.pack("<IIH", head + len(nodes_out), root, len(letters))
    made += b"".join(struct.pack("<H", ord(c)) for c in letters)
    return made + nodes_out + levels_out


def notice_of(text):
    """Return what a file says about itself before its patterns."""
    lines = []
    for line in text.splitlines():
        if not line.startswith("%") or line.startswith("% ====="):
            break
        lines.append(line[1:].removeprefix(" ").rstrip())
    return "\n".join(lines)


def main():
    """Write the table and the notices."""
    heads, parts, notices = [], [], []
    start = 2 + 14 * len(LANGUAGES)
    for tag in sorted(LANGUAGES):
        text = (SOURCE / f"hyph-{LANGUAGES[tag]}.tex").read_text(encoding="utf-8")
        part = part_of(text)
        left, right = least_of(text)
        heads.append(tag.encode().ljust(8, b"\0") + struct.pack("<IBB", start, left, right))
        start += len(part)
        parts.append(part)
        notices.append(notice_of(text))
    table = struct.pack("<H", len(heads)) + b"".join(heads) + b"".join(parts)
    (TARGET / "hyphens.bin").write_bytes(table)
    (TARGET / "hyphens.txt").write_text("\n\n----\n\n".join(notices) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
