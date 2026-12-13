#!/usr/bin/env python3
"""Generates the gazetteer used to place news on the map.

Outputs (under --out, normally config/taxonomy):
  gazetteer/cities.tsv     GeoNames cities (population >= --min-population) with names in many
                           languages, coordinates, population and ISO 3166-2 subdivision.
  gazetteer/countries.tsv  Country names in every supported language (CLDR).
  subdivisions.yaml        ISO 3166-2 subdivisions with English names (CLDR).

Sources (downloaded once into --cache):
  * GeoNames cities15000 + admin1 codes  https://download.geonames.org/export/dump/  (CC BY 4.0)
  * Unicode CLDR 49 territory and subdivision names  https://cldr.unicode.org  (Unicode License v3)

Standard library only; run through scripts/seed_taxonomy.sh.
"""

from __future__ import annotations

import argparse
import io
import json
import re
import sys
import unicodedata
import urllib.request
import zipfile
from pathlib import Path

USER_AGENT = "wireroom-seed/0.1 (+https://github.com/adityayaduvanshi/wireroom)"
CLDR_TAG = "49.0.0"
CLDR_XML_BRANCH = "release-49"

# Languages Wireroom ingests (keep in sync with the language detector).
LANGUAGES = [
    "en", "es", "de", "fr", "pt", "ru", "it", "nl", "ko", "ja", "id", "ar", "zh", "vi", "tr", "th",
    "sv", "hi", "ro", "nb", "hu", "fi", "fa", "cs", "bn", "ur", "uk", "ta", "sw", "pl", "he", "da",
    "el", "bg", "ms", "fil", "sr", "hr", "sk",
]

# The only two-letter country aliases kept.
SHORT_ALIASES = {"US", "UK"}

# Populated-place feature codes kept (sections, historical, abandoned and destroyed places dropped).
FEATURE_CODES = {"PPL", "PPLA", "PPLA2", "PPLA3", "PPLA4", "PPLA5", "PPLC", "PPLG", "PPLS", "PPLF", "PPLR"}

# Alternate names from GeoNames are untagged and noisy ("Paras", "Pari" for Paris collide with
# words in other languages), so they are filtered:
#  * non-Latin scripts (Киев, كييف, 基辅): cities >= NON_LATIN_MIN_POPULATION (Han/Kana names, which
#    are matched without word boundaries, need CJK_MIN_POPULATION);
#  * Latin script: cities >= LATIN_MIN_POPULATION and sharing the first three letters with the
#    city's own name (Kiew, Kijów, Moskau, Mosca); other Latin forms come language-tagged from
#    CLDR exemplar cities or from gazetteer/aliases.yaml (Bombay, Peking, Saigon, ...).
NON_LATIN_MIN_POPULATION = 100_000
CJK_MIN_POPULATION = 300_000
LATIN_MIN_POPULATION = 1_000_000

# Words dropped when comparing GeoNames admin1 names with CLDR subdivision names.
ADMIN_WORDS = {
    "state", "province", "provincia", "region", "regione", "oblast", "oblast'", "krai", "kray",
    "governorate", "prefecture", "county", "district", "department", "departamento", "departement",
    "voivodeship", "canton", "estado", "of", "the", "de", "del", "la", "le", "do", "da", "autonomous",
    "republic", "territory", "municipality", "city", "capital", "special", "administrative", "national",
    "metropolitan", "federal", "community", "comunidad", "autonoma", "land", "emirate",
}


def fetch(cache: Path, name: str, url: str) -> bytes:
    path = cache / name
    if path.exists():
        return path.read_bytes()
    req = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
    with urllib.request.urlopen(req, timeout=120) as resp:  # noqa: S310 - fixed https URLs
        data = resp.read()
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)
    return data


def fold(text: str) -> str:
    """Case- and accent-insensitive comparison key."""
    text = unicodedata.normalize("NFKD", text.casefold())
    return "".join(ch for ch in text if not unicodedata.combining(ch))


def admin_key(name: str) -> str:
    words = re.split(r"[\s\-'’,.()]+", fold(name))
    return " ".join(w for w in words if w and w not in ADMIN_WORDS)


def keep_alternate(name: str) -> bool:
    name = name.strip()
    min_len = 2 if script_of(name) == "cjk" else 3
    if len(name) < min_len or any(ch.isdigit() for ch in name):
        return False
    if name.isascii() and name.isupper() and len(name) <= 5:  # airport and other codes
        return False
    if "http" in name or "|" in name or "\t" in name:
        return False
    return True


def script_of(name: str) -> str:
    for ch in name:
        if not ch.isalpha():
            continue
        cp = ord(ch)
        if 0x4E00 <= cp <= 0x9FFF or 0x3040 <= cp <= 0x30FF or 0x3400 <= cp <= 0x4DBF:
            return "cjk"
        if cp < 0x250 or 0x1E00 <= cp <= 0x1EFF:
            return "latin"
        return "other"
    return "latin"


def keep_city_alternate(alt: str, primary: str, population: int) -> bool:
    if not keep_alternate(alt):
        return False
    script = script_of(alt)
    if script == "cjk":
        return population >= CJK_MIN_POPULATION and len(alt) >= 2
    if script == "other":
        return population >= NON_LATIN_MIN_POPULATION
    return (
        population >= LATIN_MIN_POPULATION
        and len(alt) >= 5
        and alt[0].isupper()
        and " " not in alt
        and fold(alt)[:3] == fold(primary)[:3]
    )


def build_subdivisions(cache: Path) -> dict[str, list[tuple[str, str]]]:
    """country -> [(ISO 3166-2 code, English name)] from CLDR."""
    raw = fetch(
        cache,
        f"cldr-{CLDR_XML_BRANCH}-subdivisions-en.xml",
        f"https://raw.githubusercontent.com/unicode-org/cldr/{CLDR_XML_BRANCH}/common/subdivisions/en.xml",
    ).decode("utf-8")
    out: dict[str, list[tuple[str, str]]] = {}
    for match in re.finditer(r'<subdivision type="([a-z]{2})([a-z0-9]{1,4})"(?: [^>]*)?>([^<]+)</subdivision>', raw):
        country, sub, name = match.group(1).upper(), match.group(2).upper(), match.group(3).strip()
        name = name.replace("&amp;", "&").replace("&apos;", "'")
        out.setdefault(country, []).append((f"{country}-{sub}", name))
    return out


def map_admin1(cache: Path, subdivisions) -> tuple[dict[str, str], int, int]:
    """GeoNames admin1 key (`CC.code`) -> ISO 3166-2 code, matched by normalized English name."""
    raw = fetch(cache, "admin1CodesASCII.txt", "https://download.geonames.org/export/dump/admin1CodesASCII.txt")
    by_country: dict[str, dict[str, str]] = {}
    for country, subs in subdivisions.items():
        index: dict[str, str] = {}
        for code, name in subs:
            index.setdefault(admin_key(name), code)
        by_country[country] = index
    mapping: dict[str, str] = {}
    total = matched = 0
    for line in raw.decode("utf-8").splitlines():
        parts = line.split("\t")
        if len(parts) < 3:
            continue
        key, name, ascii_name = parts[0], parts[1], parts[2]
        total += 1
        index = by_country.get(key.split(".")[0], {})
        code = index.get(admin_key(name)) or index.get(admin_key(ascii_name))
        if code:
            mapping[key] = code
            matched += 1
    return mapping, total, matched


def build_cities(cache: Path, admin1: dict[str, str], min_population: int) -> list[list[str]]:
    raw = fetch(cache, "cities15000.zip", "https://download.geonames.org/export/dump/cities15000.zip")
    with zipfile.ZipFile(io.BytesIO(raw)) as archive:
        text = archive.read("cities15000.txt").decode("utf-8")
    rows = []
    for line in text.splitlines():
        f = line.split("\t")
        if len(f) < 19 or f[7] not in FEATURE_CODES:
            continue
        population = int(f[14] or 0)
        if population < min_population:
            continue
        names = [f[1], f[2]]
        names += [n for n in f[3].split(",") if keep_city_alternate(n, f[2], population)]
        seen, unique = set(), []
        for n in names:
            n = n.strip()
            if n and n not in seen:
                seen.add(n)
                unique.append(n)
        subdivision = admin1.get(f"{f[8]}.{f[10]}", "")
        rows.append([f[0], f[1], f[8], subdivision, f"{float(f[4]):.4f}", f"{float(f[5]):.4f}", str(population), "|".join(unique)])
    rows.sort(key=lambda r: -int(r[6]))
    return rows


def add_cldr_exemplar_cities(cache: Path, rows: list[list[str]]) -> int:
    """Adds language-tagged city names from CLDR time zone exemplar cities (Moskau, Pekín, ...)."""
    by_name: dict[str, list[str]] = {}
    for row in rows:  # rows are sorted by population, so the first hit is the largest city
        for name in (row[1], *row[7].split("|")):
            by_name.setdefault(fold(name), row)

    def exemplars(lang: str) -> dict[str, str]:
        url = (
            f"https://raw.githubusercontent.com/unicode-org/cldr-json/{CLDR_TAG}/cldr-json/"
            f"cldr-dates-full/main/{lang}/timeZoneNames.json"
        )
        raw = fetch(cache, f"cldr-{CLDR_TAG}-timezones-{lang}.json", url)
        zones = next(iter(json.loads(raw)["main"].values()))["dates"]["timeZoneNames"]["zone"]
        out: dict[str, str] = {}

        def walk(node: dict, path: list[str]) -> None:
            for key, value in node.items():
                if isinstance(value, dict) and "exemplarCity" in value:
                    out["/".join([*path, key])] = value["exemplarCity"]
                elif isinstance(value, dict):
                    walk(value, [*path, key])

        walk(zones, [])
        return out

    english = exemplars("en")
    added = 0
    for lang in LANGUAGES:
        try:
            local = exemplars(lang)
        except Exception as error:  # noqa: BLE001
            print(f"warning: no CLDR time zones for {lang}: {error}", file=sys.stderr)
            continue
        for zone, name in local.items():
            # English exemplar, or the zone id's city part ("America/New_York" -> "New York").
            en_name = english.get(zone) or zone.rsplit("/", 1)[-1].replace("_", " ")
            row = by_name.get(fold(en_name))
            if row is None or not keep_alternate(name):
                continue
            names = row[7].split("|")
            if name not in names and name != row[1]:
                names.append(name)
                row[7] = "|".join(names)
                added += 1
    return added


def build_country_names(cache: Path, english: dict[str, str]) -> dict[str, list[str]]:
    names: dict[str, list[str]] = {code: [name] for code, name in english.items()}
    for lang in LANGUAGES:
        url = (
            f"https://raw.githubusercontent.com/unicode-org/cldr-json/{CLDR_TAG}/cldr-json/"
            f"cldr-localenames-full/main/{lang}/territories.json"
        )
        try:
            raw = fetch(cache, f"cldr-{CLDR_TAG}-territories-{lang}.json", url)
        except Exception as error:  # noqa: BLE001 - report and continue with other languages
            print(f"warning: no CLDR territories for {lang}: {error}", file=sys.stderr)
            continue
        data = json.loads(raw)
        territories = next(iter(data["main"].values()))["localeDisplayNames"]["territories"]
        for key, value in territories.items():
            code = key.split("-alt-")[0]
            if code not in names:
                continue
            alt = key.split("-alt-")[1] if "-alt-" in key else None
            # Short alternates like "US"/"UK" are kept (matched case-sensitively); "variant"
            # forms are usually official long names and also useful.
            if alt not in (None, "short", "variant"):
                continue
            value = value.strip()
            # Two-letter aliases ("RU" = United Kingdom in Spanish, "AS") collide with codes and
            # words; only the unambiguous English ones are kept.
            if len(value) <= 2 and value not in SHORT_ALIASES:
                continue
            if value and value not in names[code]:
                names[code].append(value)
    return names


def read_countries(path: Path) -> dict[str, str]:
    """`code -> English name` from config/taxonomy/countries.yaml (avoids a YAML dependency)."""
    out, code = {}, None
    for line in path.read_text(encoding="utf-8").splitlines():
        m = re.match(r"\s*-?\s*code:\s*\"?([A-Z]{2})\"?", line)
        if m:
            code = m.group(1)
            continue
        m = re.match(r"\s*name:\s*\"?(.+?)\"?\s*$", line)
        if m and code and code not in out:
            out[code] = m.group(1)
    return out


def tsv_safe(value: str) -> str:
    return value.replace("\t", " ").replace("\n", " ")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--cache", type=Path, required=True)
    parser.add_argument("--min-population", type=int, default=15_000)
    args = parser.parse_args()
    cache = args.cache
    out_dir = args.out / "gazetteer"
    out_dir.mkdir(parents=True, exist_ok=True)

    subdivisions = build_subdivisions(cache)
    admin1, total, matched = map_admin1(cache, subdivisions)
    print(f"admin1 -> ISO 3166-2: {matched}/{total} matched by name", file=sys.stderr)

    cities = build_cities(cache, admin1, args.min_population)
    print(f"CLDR exemplar city names added: {add_cldr_exemplar_cities(cache, cities)}", file=sys.stderr)
    with (out_dir / "cities.tsv").open("w", encoding="utf-8", newline="\n") as fh:
        fh.write("# GeoNames cities (CC BY 4.0, https://www.geonames.org). Generated by scripts/seed_gazetteer.py.\n")
        fh.write("# geoname_id\tname\tcountry\tsubdivision\tlat\tlon\tpopulation\tnames\n")
        for row in cities:
            fh.write("\t".join(tsv_safe(v) for v in row) + "\n")
    print(f"cities: {len(cities)}", file=sys.stderr)

    english = read_countries(args.out / "countries.yaml")
    country_names = build_country_names(cache, english)
    with (out_dir / "countries.tsv").open("w", encoding="utf-8", newline="\n") as fh:
        fh.write("# Country names, Unicode CLDR 49 (Unicode License v3). Generated by scripts/seed_gazetteer.py.\n")
        fh.write("# code\tnames\n")
        for code in sorted(country_names):
            fh.write(f"{code}\t{'|'.join(tsv_safe(n) for n in country_names[code])}\n")
    print(f"countries: {len(country_names)}", file=sys.stderr)

    with (args.out / "subdivisions.yaml").open("w", encoding="utf-8", newline="\n") as fh:
        fh.write("# ISO 3166-2 subdivisions with English names, Unicode CLDR 49 (Unicode License v3).\n")
        fh.write("# Generated by scripts/seed_gazetteer.py - do not edit by hand.\n")
        fh.write("subdivisions:\n")
        for country in sorted(subdivisions):
            for code, name in subdivisions[country]:
                fh.write(f"  - {{ code: {json.dumps(code)}, country: {country}, name: {json.dumps(name, ensure_ascii=False)} }}\n")
    print(f"subdivisions: {sum(len(v) for v in subdivisions.values())}", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
