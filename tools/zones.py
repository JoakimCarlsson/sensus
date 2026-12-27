"""Packs the time zone database into `crates/time/src/zones.bin`.

The file starts with the length of an index as a 32-bit little-endian number.
The index has a line for each zone, sorted by its name in lower case: the name,
the name of the zone it is known by today, and the place of its data after the
index. The data is in the compact form of RFC 9636.
"""

import pathlib
import shutil
import struct
import subprocess

SOURCE = pathlib.Path("/usr/share/zoneinfo")
SCRATCH = pathlib.Path("build/zones")
TARGET = pathlib.Path("crates/time/src/zones.bin")

PRIMARY = {
    "Africa/Asmera": "Africa/Asmara",
    "Africa/Timbuktu": "Africa/Bamako",
    "America/Argentina/ComodRivadavia": "America/Argentina/Catamarca",
    "America/Atka": "America/Adak",
    "America/Coral_Harbour": "America/Atikokan",
    "America/Kralendijk": "America/Kralendijk",
    "America/Virgin": "America/St_Thomas",
    "Antarctica/South_Pole": "Antarctica/McMurdo",
    "Atlantic/Jan_Mayen": "Arctic/Longyearbyen",
    "Iceland": "Atlantic/Reykjavik",
    "Pacific/Ponape": "Pacific/Pohnpei",
    "Pacific/Truk": "Pacific/Chuuk",
    "Pacific/Yap": "Pacific/Chuuk",
    "US/Aleutian": "America/Adak",
}
"""Links whose modern name the database does not tell."""


def read_database():
    """Returns the names of zones and a dictionary of links to their targets."""
    zones, links = [], {}
    for line in (SOURCE / "tzdata.zi").read_text().splitlines():
        fields = line.split()
        if fields[:1] == ["Z"]:
            zones.append(fields[1])
        elif fields[:1] == ["L"]:
            links[fields[2]] = fields[1]
    return zones, links


def primary(name, links, listed):
    """Returns the name a zone is known by today."""
    if name in PRIMARY:
        return PRIMARY[name]
    if name in listed:
        return name
    while name in links and name not in listed:
        name = links[name]
    if name in ("Etc/UTC", "Etc/GMT", "GMT"):
        return "UTC"
    return name


def main():
    """Writes the file."""
    zones, links = read_database()
    listed = {
        line.split("\t")[2]
        for line in (SOURCE / "zone.tab").read_text().splitlines()
        if not line.startswith("#")
    }
    shutil.rmtree(SCRATCH, ignore_errors=True)
    command = ["zic", "-b", "slim", "-d", str(SCRATCH), str(SOURCE / "tzdata.zi")]
    subprocess.run(command, check=True)
    index, data, places = [], b"", {}
    for name in sorted([*zones, *links], key=str.lower):
        if name == "Factory":
            continue
        content = (SCRATCH / name).read_bytes()
        if content not in places:
            places[content] = len(data)
            data += content
        index.append(f"{name}\t{primary(name, links, listed)}\t{places[content]}")
    text = "\n".join(index).encode()
    TARGET.write_bytes(struct.pack("<I", len(text)) + text + data)
    shutil.rmtree(SCRATCH)
    print(len(index), "zones,", TARGET.stat().st_size, "bytes")


main()
