#!/usr/bin/env python3
"""Writes the unit patterns of `data/*.json` from CLDR.

    npm pack cldr-units-full@49.0.0 && tar xzf cldr-units-full-49.0.0.tgz
    python3 crates/nsh-i18n/units.py package

Each language file gets a top-level `units`: by display (`long`, `short`,
`narrow`) and unit (`hour`, as `Intl.NumberFormat`'s `unit` names it), the
unit's patterns by plural category (`{"one": "{0} Stunde", "other":
"{0} Stunden"}`), for the units in `UNITS`. A category whose pattern is
the `other` one is left out. `regions.<region>.units` holds, by display
and unit, the entries that differ in a region `regions` already names.
The data is cldr-json's, which has every inherited value resolved, so a
locale's file is all it takes.

Run it again after a CLDR update; it replaces the `units` lines it wrote
and leaves everything else as it is.
"""

import json
import re
import sys
from pathlib import Path

DATA = Path(__file__).resolve().parent / "data"

# The units `Intl.NumberFormat` formats (`style: "unit"`), by their CLDR
# keys.
UNITS = {
    "percent": "concentr-percent",
    "bit": "digital-bit",
    "byte": "digital-byte",
    "kilobyte": "digital-kilobyte",
    "megabyte": "digital-megabyte",
    "gigabyte": "digital-gigabyte",
    "terabyte": "digital-terabyte",
    "millisecond": "duration-millisecond",
    "second": "duration-second",
    "minute": "duration-minute",
    "hour": "duration-hour",
    "day": "duration-day",
    "week": "duration-week",
    "month": "duration-month",
    "year": "duration-year",
    "millimeter": "length-millimeter",
    "centimeter": "length-centimeter",
    "meter": "length-meter",
    "kilometer": "length-kilometer",
    "inch": "length-inch",
    "foot": "length-foot",
    "mile": "length-mile",
    "gram": "mass-gram",
    "kilogram": "mass-kilogram",
    "pound": "mass-pound",
    "liter": "volume-liter",
    "milliliter": "volume-milliliter",
    "celsius": "temperature-celsius",
    "fahrenheit": "temperature-fahrenheit",
    "degree": "angle-degree",
    "kilometer-per-hour": "speed-kilometer-per-hour",
    "mile-per-hour": "speed-mile-per-hour",
    "meter-per-second": "speed-meter-per-second",
}

DISPLAYS = ["long", "short", "narrow"]
CATEGORIES = ["one", "few", "many"]

# The CLDR locale of a language file and its regions, as `currencies.py`
# reads them.
LANGUAGE = {"en": "en-001"}
REGION = {
    ("en", ""): "en",
    ("en", "US"): "en",
    ("zh", "SG"): "zh-Hans-SG",
    ("zh", "TW"): "zh-Hant",
    ("zh", "HK"): "zh-Hant-HK",
    ("zh", "MO"): "zh-Hant-MO",
}


def patterns(cldr: Path, locale: str) -> dict:
    path = cldr / "main" / locale / "units.json"
    data = json.loads(path.read_text(encoding="utf-8"))["main"][locale]["units"]
    out = {}
    for display in DISPLAYS:
        table = {}
        for unit, key in UNITS.items():
            entry = data[display][key]
            other = entry["unitPattern-count-other"]
            forms = {}
            for category in CATEGORIES:
                pattern = entry.get(f"unitPattern-count-{category}", other)
                if pattern != other:
                    forms[category] = pattern
            forms["other"] = other
            table[unit] = forms
        out[display] = table
    return out


def block(indent: int, name: str, units: dict) -> list:
    pad = " " * indent
    lines = [f'{pad}"{name}": {{']
    displays = list(units.items())
    for d, (display, table) in enumerate(displays):
        lines.append(f'{pad}  "{display}": {{')
        rows = list(table.items())
        for r, (unit, forms) in enumerate(rows):
            body = json.dumps(forms, ensure_ascii=False, separators=(", ", ": "))
            comma = "," if r + 1 < len(rows) else ""
            lines.append(f'{pad}    "{unit}": {body}{comma}')
        lines.append(f'{pad}  }}' + ("," if d + 1 < len(displays) else ""))
    lines.append(f"{pad}}}")
    return lines


def write(path: Path, cldr: Path) -> None:
    lang = path.stem
    text = path.read_text(encoding="utf-8")
    # Drop what an earlier run wrote.
    for key in ("units", "unitRegions"):
        text = re.sub(r'\n  "' + key + r'": \{\n(    [^\n]*\n)*  \},', "", text)
    data = json.loads(text)
    base = patterns(cldr, LANGUAGE.get(lang, lang))
    lines = text.split("\n")
    added = block(2, "units", base)
    added[-1] += ","
    at = lines.index('  "relative": {')
    lines[at:at] = added
    out = "\n".join(lines)
    data = json.loads(out)

    # The entries that differ in a region `regions` names, under
    # `unitRegions`, beside `units`.
    tables = {}
    for region in (data.get("regions") or {}):
        locale = REGION.get((lang, region), f"{lang}-{region}")
        if not (cldr / "main" / locale).exists():
            sys.exit(f"{lang}: no CLDR locale {locale} for region {region!r}")
        own = patterns(cldr, locale)
        diff = {}
        for display in DISPLAYS:
            table = {u: f for u, f in own[display].items() if base[display][u] != f}
            if table:
                diff[display] = table
        if diff:
            tables[region] = diff
    if tables:
        lines = out.split("\n")
        at = lines.index('  "relative": {')
        added = ['  "unitRegions": {']
        for r, (region, diff) in enumerate(tables.items()):
            body = json.dumps(diff, ensure_ascii=False, separators=(", ", ": "))
            comma = "," if r + 1 < len(tables) else ""
            added.append(f"    {json.dumps(region)}: {body}{comma}")
        added.append("  },")
        lines[at:at] = added
        out = "\n".join(lines)
    json.loads(out)
    path.write_text(out, encoding="utf-8")


def main() -> None:
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    cldr = Path(sys.argv[1])
    for path in sorted(DATA.glob("*.json")):
        write(path, cldr)


if __name__ == "__main__":
    main()
