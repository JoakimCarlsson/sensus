#!/usr/bin/env python3
"""Generate crates/unicode/src/data/phrases.bin from the model of BudouX.

Usage: tools/phrases.py path/to/budoux/models/ja.json

The table starts with the sum of all weights in 4 bytes. For each of the
features in FEATURES follow the number of its entries in 2 bytes and the
entries, sorted: their letters in 2 bytes each and their weight in 2. All
numbers are little-endian.

The notice of the model goes to phrases.txt beside the table.
"""

import json
import pathlib
import struct
import sys

SOURCE = pathlib.Path(sys.argv[1])
TARGET = pathlib.Path(__file__).parent.parent / "crates/unicode/src/data"

FEATURES = "UW1 UW2 UW3 UW4 UW5 UW6 BW1 BW2 BW3 TW1 TW2 TW3 TW4".split()

NOTICE = """The weights in phrases.bin are those of the Japanese model of BudouX,
https://github.com/google/budoux, in another form.

Copyright 2021 Google LLC

Licensed under the Apache License, Version 2.0 (the "License");
you may not use this file except in compliance with the License.
You may obtain a copy of the License at

    https://www.apache.org/licenses/LICENSE-2.0

Unless required by applicable law or agreed to in writing, software
distributed under the License is distributed on an "AS IS" BASIS,
WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
See the License for the specific language governing permissions and
limitations under the License.
"""


def part_of(entries):
    """Return the part of the table for a feature."""
    packed = [
        struct.pack(f"<{len(letters)}Hh", *map(ord, letters), weight)
        for letters, weight in sorted(entries.items())
    ]
    return struct.pack("<H", len(packed)) + b"".join(packed)


def main():
    """Write the table and the notice."""
    model = json.loads(SOURCE.read_text(encoding="utf-8"))
    assert sorted(model) == sorted(FEATURES), sorted(model)
    total = sum(weight for entries in model.values() for weight in entries.values())
    table = struct.pack("<i", total) + b"".join(part_of(model[name]) for name in FEATURES)
    (TARGET / "phrases.bin").write_bytes(table)
    (TARGET / "phrases.txt").write_text(NOTICE, encoding="utf-8")


if __name__ == "__main__":
    main()
