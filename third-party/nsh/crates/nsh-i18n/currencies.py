#!/usr/bin/env python3
"""Writes the currency symbols of `data/*.json` from CLDR.

    npm pack cldr-numbers-full@49.0.0 && tar xzf cldr-numbers-full-49.0.0.tgz
    python3 crates/nsh-i18n/currencies.py package

Each language file gets a top-level `currencies`: by ISO 4217 code, the
symbol (`"US$"`) or, where the narrow symbol differs, both
(`["US$", "$"]`), for the currencies in `CURRENCIES`. A code whose symbols
are the code itself is left out. `currencyRegions` holds, by region
(`"CH"`, as `regions` names them), the entries that differ there. The data is cldr-json's, which
has every inherited value resolved, so a locale's file is all it takes.

Run it again after a CLDR update; it replaces the `currencies` lines it
wrote and leaves everything else as it is.
"""

import json
import re
import sys
from pathlib import Path

DATA = Path(__file__).resolve().parent / "data"

# The currencies Intl formats with a symbol of the language's; any other
# is written as its code.
CURRENCIES = [
    "AFN", "ARS", "AUD", "BRL", "CAD", "CHF", "CLP", "CNY", "COP", "DKK",
    "EUR", "GBP", "HKD", "IDR", "ILS", "INR", "IRR", "JPY", "KRW", "MXN",
    "MYR", "NGN", "NOK", "NZD", "PHP", "PLN", "RUB", "SEK", "SGD", "THB",
    "TRY", "TWD", "UAH", "USD", "VND", "ZAR",
]

# The CLDR locale of a language file, where it is not the language's
# own: English without a region is CLDR's `en-001` (`en`'s regions ""
# and US are CLDR's `en`).
LANGUAGE = {"en": "en-001"}

# The CLDR locale of a region (`regions.<region>`), where it is not
# `<language>-<region>`. A region with no CLDR locale of its own takes
# its parent's (`supplementalData.xml` `parentLocales`).
REGION = {
    ("en", ""): "en",
    ("en", "US"): "en",
    ("en", "MX"): "en",
    ("zh", "SG"): "zh-Hans-SG",
    ("zh", "TW"): "zh-Hant",
    ("zh", "HK"): "zh-Hant-HK",
    ("zh", "MO"): "zh-Hant-MO",
}

# Regions with currencies of their own and nothing else in `regions`:
# tags CLDR gives another parent than the language file's (`en-MX`
# takes `en`, not `en-001`), or whose own currency the language's
# table writes as a code (`en-SG`'s `$`, `zh-SG`'s).
EXTRA_REGIONS = {"en": ["MX", "SG"], "zh": ["SG"]}


def symbols(cldr: Path, locale: str) -> dict:
    path = cldr / "main" / locale / "currencies.json"
    data = json.loads(path.read_text(encoding="utf-8"))
    table = data["main"][locale]["numbers"]["currencies"]
    out = {}
    for code in CURRENCIES:
        entry = table.get(code, {})
        symbol = entry.get("symbol", code)
        narrow = entry.get("symbol-alt-narrow", symbol)
        if symbol == narrow == code:
            continue
        out[code] = symbol if symbol == narrow else [symbol, narrow]
    return out


def line(indent: int, table: dict) -> str:
    body = json.dumps(table, ensure_ascii=False, separators=(", ", ": "))
    return " " * indent + f'"currencies": {body}'


def write(path: Path, cldr: Path) -> None:
    lang = path.stem
    text = path.read_text(encoding="utf-8")
    # Drop what an earlier run wrote.
    text = re.sub(r'\n  "currencyRegions": \{\n(    [^\n]*\n)*  \},', "", text)
    text = re.sub(r'\n  "currencies": [^\n]*', "", text)
    data = json.loads(text)
    base = symbols(cldr, LANGUAGE.get(lang, lang))
    regions = list((data.get("regions") or {}).keys()) + EXTRA_REGIONS.get(lang, [])

    def region_table(region: str) -> dict:
        locale = REGION.get((lang, region), f"{lang}-{region}")
        if not (cldr / "main" / locale).exists():
            sys.exit(f"{lang}: no CLDR locale {locale} for region {region!r}")
        own = symbols(cldr, locale)
        diff = {code: v for code, v in own.items() if base.get(code) != v}
        # A currency the language writes with a symbol and the region
        # with its code.
        for code in base:
            if code not in own:
                diff[code] = code
        return dict(sorted(diff.items()))

    tables = {region: region_table(region) for region in regions}
    tables = {region: table for region, table in tables.items() if table}
    added = [line(2, base) + ","]
    if tables:
        rows = [line(4, table).replace('"currencies"', json.dumps(region), 1)
                for region, table in tables.items()]
        added += ['  "currencyRegions": {', ",\n".join(rows), "  },"]
    lines = text.split("\n")
    at = lines.index('  "numbers": {')
    end = next(i for i in range(at + 1, len(lines)) if lines[i].startswith("  }"))
    lines[end + 1:end + 1] = "\n".join(added).split("\n")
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
