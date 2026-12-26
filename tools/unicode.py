#!/usr/bin/env python3
"""Generate the tables of crates/unicode from the Unicode Character Database.

Usage: tools/unicode.py path/to/folder

The folder holds the files of the database and IdnaMappingTable.txt.

A `*.bin` made by `ranges` holds little-endian 32-bit words, each the first
code point of a range shifted left by 8 with the value of the range below it.
A range ends where the next one starts.
"""

import pathlib
import struct
import sys

SOURCE = pathlib.Path(sys.argv[1])
TARGET = pathlib.Path(__file__).parent.parent / "crates/unicode/src/data"
LAST = 0x110000

CATEGORIES = (
    "Cn Lu Ll Lt Lm Lo Mn Mc Me Nd Nl No Pc Pd Ps Pe Pi Pf Po Sm Sc Sk So "
    "Zs Zl Zp Cc Cf Cs Co"
).split()
BIDI = "L R AL EN ES ET AN CS NSM BN B S WS ON LRE LRO RLE RLO PDF LRI RLI FSI PDI".split()
JOINING = "U C D L R T".split()


def rows(name):
    """Yield the first and last code point and the other fields of each line."""
    for line in (SOURCE / name).read_text(encoding="utf-8").splitlines():
        line = line.split("#")[0].strip()
        if not line:
            continue
        fields = [field.strip() for field in line.split(";")]
        first, _, last = fields[0].partition("..")
        yield int(first, 16), int(last or first, 16), fields[1:]


def ranges(name, values):
    """Write a table with one value for each code point."""
    words = []
    for code, value in enumerate(values):
        if not words or words[-1] & 0xFF != value:
            words.append(code << 8 | value)
    (TARGET / name).write_bytes(struct.pack(f"<{len(words)}I", *words))


def property_table(source, names, default):
    """Return the index in `names` of a property for every code point."""
    values = [names.index(default)] * LAST
    for first, last, fields in rows(source):
        values[first : last + 1] = [names.index(fields[0])] * (last - first + 1)
    return values


def bidi_classes():
    """Return bidirectional classes with the defaults for unassigned code points."""
    values = [BIDI.index("L")] * LAST
    long_names = {
        "Left_To_Right": "L",
        "Right_To_Left": "R",
        "Arabic_Letter": "AL",
        "European_Terminator": "ET",
        "Boundary_Neutral": "BN",
    }
    for line in (SOURCE / "DerivedBidiClass.txt").read_text(encoding="utf-8").splitlines():
        if line.startswith("# @missing:"):
            span, name = line[11:].split(";")
            first, last = (int(part, 16) for part in span.strip().split(".."))
            index = BIDI.index(long_names[name.strip()])
            values[first : last + 1] = [index] * (last - first + 1)
    for first, last, fields in rows("DerivedBidiClass.txt"):
        values[first : last + 1] = [BIDI.index(fields[0])] * (last - first + 1)
    return values


def decompositions():
    """Write decompositions and the pairs that compose.

    `decompose.bin` holds for each character its code point with bit 31 set
    for compatibility mappings, the offset of its mapping in characters and
    the length. `decomposed.bin` holds the mappings as 32-bit words.
    `compose.bin` holds first, second and composed character, sorted.
    """
    excluded = set()
    for first, last, fields in rows("DerivedNormalizationProps.txt"):
        if fields[0] == "Full_Composition_Exclusion":
            excluded.update(range(first, last + 1))
    entries, text, pairs = [], [], []
    for line in (SOURCE / "UnicodeData.txt").read_text(encoding="utf-8").splitlines():
        fields = line.split(";")
        if not fields[5]:
            continue
        code = int(fields[0], 16)
        parts = fields[5].split()
        compatible = parts[0].startswith("<")
        mapping = [int(part, 16) for part in parts[1 if compatible else 0 :]]
        flag = 0x80000000 if compatible else 0
        entries.append(struct.pack("<IHH", code | flag, len(text), len(mapping)))
        text.extend(mapping)
        if not compatible and len(mapping) == 2 and code not in excluded:
            pairs.append((*mapping, code))
    (TARGET / "decompose.bin").write_bytes(b"".join(entries))
    (TARGET / "decomposed.bin").write_bytes(struct.pack(f"<{len(text)}I", *text))
    pairs.sort()
    (TARGET / "compose.bin").write_bytes(b"".join(struct.pack("<3I", *pair) for pair in pairs))


def idna():
    """Write the mapping of domain names.

    `idna.bin` holds for each range its first code point, then the offset of
    its mapping in `idna.txt` shifted left by 8 with the length in bytes, or
    0xFD for valid, 0xFE for ignored and 0xFF for disallowed characters.
    """
    text, known, entries = b"", {}, []
    for first, _, fields in rows("IdnaMappingTable.txt"):
        status = fields[0]
        if status == "mapped":
            mapping = "".join(chr(int(part, 16)) for part in fields[1].split()).encode()
            if mapping not in known:
                known[mapping] = len(text)
                text += mapping
            assert len(mapping) < 0xFD
            word = known[mapping] << 8 | len(mapping)
        else:
            word = {"valid": 0xFD, "deviation": 0xFD, "ignored": 0xFE, "disallowed": 0xFF}[status]
        if not entries or entries[-1][1] != word:
            entries.append((first, word))
    (TARGET / "idna.bin").write_bytes(b"".join(struct.pack("<II", *entry) for entry in entries))
    (TARGET / "idna.txt").write_bytes(text)


def main():
    """Write all tables."""
    TARGET.mkdir(parents=True, exist_ok=True)
    ranges("category.bin", property_table("DerivedGeneralCategory.txt", CATEGORIES, "Cn"))
    ranges("joining.bin", property_table("DerivedJoiningType.txt", JOINING, "U"))
    ranges("bidi.bin", bidi_classes())
    combining = [0] * LAST
    for first, last, fields in rows("DerivedCombiningClass.txt"):
        combining[first : last + 1] = [int(fields[0])] * (last - first + 1)
    ranges("combining.bin", combining)
    decompositions()
    idna()


if __name__ == "__main__":
    main()
