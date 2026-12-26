#!/usr/bin/env python3
"""Generate the tables of crates/encoding from the Encoding Standard's data.

Usage: tools/encodings.py path/to/indexes.json path/to/encodings.json

`labels.txt` holds a label and the name it stands for on each line. Each
`*.bin` holds little-endian 16-bit code points by pointer, 0 where there is
none. `big5-astral.bin` has one bit per pointer that is set when 0x20000 is to
be added. `ranges.bin` holds pairs of pointer and code point for GB 18030.
"""

import json
import pathlib
import struct
import sys

TARGET = pathlib.Path(__file__).parent.parent / "crates/encoding/src/data"


def pack(values):
    """Return the low halves of code points as bytes."""
    return b"".join(struct.pack("<H", (value or 0) & 0xFFFF) for value in values)


def main():
    """Write all tables."""
    indexes = json.loads(pathlib.Path(sys.argv[1]).read_text(encoding="utf-8"))
    groups = json.loads(pathlib.Path(sys.argv[2]).read_text(encoding="utf-8"))
    TARGET.mkdir(parents=True, exist_ok=True)
    labels = [
        f"{label} {encoding['name']}"
        for group in groups
        for encoding in group["encodings"]
        for label in encoding["labels"]
    ]
    (TARGET / "labels.txt").write_text("\n".join(labels) + "\n", encoding="utf-8")
    for name in ["big5", "euc-kr", "gb18030", "jis0208", "jis0212"]:
        (TARGET / f"{name}.bin").write_bytes(pack(indexes[name]))
    bits = bytearray((len(indexes["big5"]) + 7) // 8)
    for pointer, value in enumerate(indexes["big5"]):
        if value and value > 0xFFFF:
            assert value >> 16 == 2
            bits[pointer // 8] |= 1 << (pointer % 8)
    (TARGET / "big5-astral.bin").write_bytes(bits)
    ranges = [pair for pair in indexes["gb18030-ranges"] if pair[1] < 0x10000]
    (TARGET / "ranges.bin").write_bytes(pack(part for pair in ranges for part in pair))
    single = [
        encoding["name"]
        for group in groups
        if group["heading"] == "Legacy single-byte encodings"
        for encoding in group["encodings"]
    ]
    blob = b""
    names = []
    for name in single:
        table = "iso-8859-8" if name == "ISO-8859-8-I" else name.lower()
        names.append(name)
        blob += pack(indexes[table])
    (TARGET / "single.bin").write_bytes(blob)
    (TARGET / "single.txt").write_text("\n".join(names) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
