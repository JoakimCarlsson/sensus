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
LINE = (
    "XX AI AK AL AP AS B2 BA BB BK CB CJ CL CM CP CR EB EM EX GL H2 H3 HH HL HY ID IN IS JL JT "
    "JV LF NL NS NU OP PO PR QU RI SA SG SP SY VF VI WJ ZW ZWJ"
).split()
GRAPHEME = (
    "Other CR LF Control Extend ZWJ Regional_Indicator Prepend SpacingMark L V T LV LVT"
).split()
WORD = (
    "Other CR LF Newline Extend ZWJ Format Katakana Hebrew_Letter ALetter Single_Quote "
    "Double_Quote MidNumLet MidLetter MidNum Numeric ExtendNumLet WSegSpace Regional_Indicator"
).split()
SENTENCE = (
    "Other CR LF Extend Sep Format Sp Lower Upper OLetter Numeric ATerm SContinue STerm Close"
).split()
VERTICAL = "R U Tu Tr".split()
CONJUNCT = "None Linker Consonant Extend".split()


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


def aliases(name):
    """Yield the fields of each line of a file of aliases."""
    for line in (SOURCE / name).read_text(encoding="utf-8").splitlines():
        line = line.split("#")[0].strip()
        if line:
            yield [field.strip() for field in line.split(";")]


def varint(value):
    """Return a number in 7-bit groups, the lowest first."""
    out = bytearray()
    while value >= 0x80:
        out.append(value & 0x7F | 0x80)
        value >>= 7
    out.append(value)
    return bytes(out)


BINARY = (
    "ASCII_Hex_Digit Alphabetic Bidi_Control Bidi_Mirrored Case_Ignorable Cased "
    "Changes_When_Casefolded Changes_When_Casemapped Changes_When_Lowercased "
    "Changes_When_NFKC_Casefolded Changes_When_Titlecased Changes_When_Uppercased Dash "
    "Default_Ignorable_Code_Point Deprecated Diacritic Emoji Emoji_Component Emoji_Modifier "
    "Emoji_Modifier_Base Emoji_Presentation Extended_Pictographic Extender Grapheme_Base "
    "Grapheme_Extend Hex_Digit IDS_Binary_Operator IDS_Trinary_Operator ID_Continue ID_Start "
    "Ideographic Join_Control Logical_Order_Exception Lowercase Math Noncharacter_Code_Point "
    "Pattern_Syntax Pattern_White_Space Quotation_Mark Radical Regional_Indicator "
    "Sentence_Terminal Soft_Dotted Terminal_Punctuation Unified_Ideograph Uppercase "
    "Variation_Selector White_Space XID_Continue XID_Start"
).split()


def code_point_sets():
    """Write the sets that regular expressions name.

    Each line of `sets.txt` holds the names of a set separated by `|`, the
    offset of its data in `sets.bin` and the length. The data are the distances
    between the places where the set begins and ends, as varints.
    """
    data, lines = b"", []

    def add(names, points):
        nonlocal data
        edges, last = [], None
        for point in sorted(points):
            if point != last:
                if last is not None:
                    edges.append(last)
                edges.append(point)
            last = point + 1
        if last is not None:
            edges.append(last)
        packed = b"".join(varint(b - a) for a, b in zip([0, *edges], edges))
        lines.append(f"{'|'.join(dict.fromkeys(names))} {len(data)} {len(packed)}")
        data += packed

    categories = {}
    for first, last, fields in rows("DerivedGeneralCategory.txt"):
        categories.setdefault(fields[0], set()).update(range(first, last + 1))
    values = {"gc": {}, "sc": {}}
    names = {}
    for fields in aliases("PropertyValueAliases.txt"):
        if fields[0] in values:
            values[fields[0]][fields[1]] = fields[1:]
    for fields in aliases("PropertyAliases.txt"):
        for field in fields:
            names[field] = fields
    groups = {"LC": ["Lu", "Ll", "Lt"]}
    for short, all_names in values["gc"].items():
        parts = groups.get(short) or [name for name in categories if name.startswith(short)]
        add([f"gc={name}" for name in all_names], set().union(*(categories[p] for p in parts)))
    scripts = {}
    for first, last, fields in rows("Scripts.txt"):
        scripts.setdefault(fields[0], set()).update(range(first, last + 1))
    by_long = {all_names[1]: short for short, all_names in values["sc"].items()}
    extended = {by_long[name]: set(points) for name, points in scripts.items()}
    for first, last, fields in rows("ScriptExtensions.txt"):
        for point in range(first, last + 1):
            for name in ("Zyyy", "Zinh"):
                extended[name].discard(point)
        for name in fields[0].split():
            extended.setdefault(name, set()).update(range(first, last + 1))
    for name, points in scripts.items():
        short = by_long[name]
        all_names = values["sc"][short]
        if points == extended[short]:
            add([f"{key}={name}" for key in ("sc", "scx") for name in all_names], points)
        else:
            add([f"sc={name}" for name in all_names], points)
            add([f"scx={name}" for name in all_names], extended[short])
    binary = {name: set() for name in BINARY}
    for source in ("PropList.txt", "DerivedCoreProperties.txt", "emoji-data.txt",
                   "DerivedNormalizationProps.txt"):
        for first, last, fields in rows(source):
            if fields[0] in binary:
                binary[fields[0]].update(range(first, last + 1))
    for line in (SOURCE / "UnicodeData.txt").read_text(encoding="utf-8").splitlines():
        fields = line.split(";")
        if fields[9] == "Y":
            binary["Bidi_Mirrored"].add(int(fields[0], 16))
    for name, points in binary.items():
        assert points, name
        known = names.get(name, [name])
        add([name, *known], points)
    (TARGET / "sets.bin").write_bytes(data)
    (TARGET / "sets.txt").write_text("\n".join(lines) + "\n", encoding="utf-8")


def emoji_sequences():
    """Write the emoji sequences, a line for each kind with its name first."""
    kinds = {}
    for source in ("emoji-sequences.txt", "emoji-zwj-sequences.txt"):
        for line in (SOURCE / source).read_text(encoding="utf-8").splitlines():
            line = line.split("#")[0].strip()
            if not line:
                continue
            points, kind = (field.strip() for field in line.split(";")[:2])
            if ".." in points:
                first, last = (int(part, 16) for part in points.split(".."))
                found = [chr(point) for point in range(first, last + 1)]
            else:
                found = ["".join(chr(int(part, 16)) for part in points.split())]
            kinds.setdefault(kind, []).extend(found)
    lines = [" ".join([kind, *found]) for kind, found in kinds.items()]
    (TARGET / "emoji.txt").write_text("\n".join(lines) + "\n", encoding="utf-8")


def folding():
    """Write simple case folding.

    `fold.bin` holds runs of characters that fold by the same distance: the
    first and last as 32-bit words, the step between them and the distance.
    """
    runs = []
    for line in (SOURCE / "CaseFolding.txt").read_text(encoding="utf-8").splitlines():
        fields = [field.strip() for field in line.split("#")[0].split(";")]
        if len(fields) < 3 or fields[1] not in "CS":
            continue
        code, target = int(fields[0], 16), int(fields[2], 16)
        distance = target - code
        if runs and runs[-1][3] == distance:
            first, last, step, _ = runs[-1]
            gap = code - last
            if gap <= 2 and (first == last or gap == step):
                runs[-1] = (first, code, gap, distance)
                continue
        runs.append((code, code, 1, distance))
    (TARGET / "fold.bin").write_bytes(b"".join(struct.pack("<IIii", *run) for run in runs))



def scripts():
    """Write the script of every code point and the names of the scripts.

    `scripts.txt` has a line for each script with its four letters.
    """
    short = {f[2]: f[1] for f in aliases("PropertyValueAliases.txt") if f[0] == "sc"}
    names = sorted({fields[0] for _, _, fields in rows("Scripts.txt")} - {"Common", "Inherited"})
    names = ["Unknown", "Common", "Inherited", *names]
    ranges("script.bin", property_table("Scripts.txt", names, "Unknown"))
    lines = [short.get(name, "Zzzz") for name in names]
    (TARGET / "scripts.txt").write_text("\n".join(lines) + "\n", encoding="utf-8")


def pairs():
    """Write mirrored characters and brackets.

    `mirror.bin` holds each character and its mirror image. `brackets.bin`
    holds each bracket and its partner, with bit 31 set for closing ones.
    """
    mirrored = [(first, int(fields[0], 16)) for first, _, fields in rows("BidiMirroring.txt")]
    data = b"".join(struct.pack("<II", *pair) for pair in sorted(mirrored))
    (TARGET / "mirror.bin").write_bytes(data)
    brackets = []
    for first, _, fields in rows("BidiBrackets.txt"):
        if fields[1] != "n":
            closing = 0x80000000 if fields[1] == "c" else 0
            brackets.append((first, int(fields[0], 16) | closing))
    data = b"".join(struct.pack("<II", *pair) for pair in sorted(brackets))
    (TARGET / "brackets.bin").write_bytes(data)


def segmentation():
    """Write the classes that lines, words and sentences are split by."""
    ranges("line.bin", property_table("LineBreak.txt", LINE, "XX"))
    ranges("grapheme.bin", property_table("GraphemeBreakProperty.txt", GRAPHEME, "Other"))
    ranges("word.bin", property_table("WordBreakProperty.txt", WORD, "Other"))
    ranges("sentence.bin", property_table("SentenceBreakProperty.txt", SENTENCE, "Other"))
    ranges("vertical.bin", property_table("VerticalOrientation.txt", VERTICAL, "R"))
    wide = [0] * LAST
    for first, last, fields in rows("EastAsianWidth.txt"):
        if fields[0] in "FWH":
            wide[first : last + 1] = [1] * (last - first + 1)
    ranges("wide.bin", wide)
    pictures = [0] * LAST
    for first, last, fields in rows("emoji-data.txt"):
        bit = {"Extended_Pictographic": 1, "Emoji_Presentation": 2}.get(fields[0], 0)
        for point in range(first, last + 1):
            pictures[point] |= bit
    ranges("pictures.bin", pictures)
    conjunct = [0] * LAST
    for first, last, fields in rows("DerivedCoreProperties.txt"):
        if fields[0] == "InCB":
            conjunct[first : last + 1] = [CONJUNCT.index(fields[1])] * (last - first + 1)
    ranges("conjunct.bin", conjunct)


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
    code_point_sets()
    emoji_sequences()
    folding()
    scripts()
    pairs()
    segmentation()


if __name__ == "__main__":
    main()
