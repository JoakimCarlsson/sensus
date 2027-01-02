#!/usr/bin/env python3
"""Generate crates/unicode/src/data/words.bin from the dictionaries of ICU.

Usage: tools/words.py path/to/icu4c/source/data/brkitr/dictionaries

The table has the words of scripts that put no spaces between them. It starts
with where the root of each script is, in 4 little-endian bytes each, in the
order of SCRIPTS.

The words of a script are a tree. A node has the number of its branches in one
byte, 128 added if a word ends before it, and then the branches: one byte with
the place of the letter in the block of the script, 128 added if the word may go
on, and then how many bytes before this node the next one starts, in groups of 7
bits from the lowest on, with 128 added to all but the last. Without that the
word ends. Nodes that are the same are kept once.

The notices of the files go to words.txt beside the table.
"""

import pathlib
import struct
import sys

SOURCE = pathlib.Path(sys.argv[1])
TARGET = pathlib.Path(__file__).parent.parent / "crates/unicode/src/data"

SCRIPTS = {"thai": 0xE00, "lao": 0xE80, "burmese": 0x1000, "khmer": 0x1780}

ENDS = "ends"


def read(name):
    """Return the words of a dictionary and the comments before them."""
    text = (SOURCE / f"{name}dict.txt").read_text(encoding="utf-8-sig")
    words, notices = set(), []
    for line in text.splitlines():
        line = line.strip()
        if line.startswith("#"):
            if not words:
                notices.append(line.lstrip("#").strip())
        elif line:
            words.add(line.split("#")[0].split()[0])
    return words, "\n".join(notices)


def tree_of(words, base):
    """Return words that are all in a block as nested dictionaries by letter."""
    root = {}
    for word in words:
        letters = [ord(c) - base for c in word]
        if all(0 <= letter < 128 for letter in letters):
            node = root
            for letter in letters:
                node = node.setdefault(letter, {})
            node[ENDS] = True
    return root


def packed_number(number):
    """Return a number in groups of 7 bits."""
    out = bytearray()
    while number > 127:
        out.append(number & 127 | 128)
        number >>= 7
    out.append(number)
    return out


def main():
    """Write the table and the notices."""
    out = bytearray(4 * len(SCRIPTS))
    known = {}

    def put(node):
        """Add a node after those below it and return where it is."""
        letters = sorted(letter for letter in node if letter != ENDS)
        below = [None if node[one] == {ENDS: True} else put(node[one]) for one in letters]
        own = (ENDS in node, tuple(zip(letters, below)))
        if own not in known:
            start = known[own] = len(out)
            out.append(len(letters) | (128 if ENDS in node else 0))
            for letter, place in zip(letters, below):
                out.append(letter | (0 if place is None else 128))
                if place is not None:
                    out.extend(packed_number(start - place))
        return known[own]

    notices = []
    for number, (name, base) in enumerate(SCRIPTS.items()):
        words, notice = read(name)
        notices.append(notice)
        root = put(tree_of(words, base))
        out[4 * number : 4 * number + 4] = struct.pack("<I", root)
    (TARGET / "words.bin").write_bytes(out)
    (TARGET / "words.txt").write_text("\n\n----\n\n".join(notices) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
