"""Writes `crates/time/src/windows.txt`: what Windows calls time zones and the
name each has in the time zone database, with a tab between them.

Usage: `windows_zones.py <windowsZones.json>`, which is a file of the package
`cldr-core`.
"""

import json
import pathlib
import sys

TARGET = pathlib.Path("crates/time/src/windows.txt")

table = json.loads(pathlib.Path(sys.argv[1]).read_text())
rows = table["supplemental"]["windowsZones"]["mapTimezones"]
zones = [row["mapZone"] for row in rows]
lines = [f"{zone['_other']}\t{zone['_type']}\n" for zone in zones if zone["_territory"] == "001"]
TARGET.write_text("".join(sorted(lines)), newline="\n")
