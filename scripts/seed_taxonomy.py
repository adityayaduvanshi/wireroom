#!/usr/bin/env python3
"""Regenerate Wireroom taxonomy seed files from authoritative public sources.

Dev-only tool (see docs/adr/0002-taxonomy-seeding.md). Uses the Python standard library only.

Sources (all free, attribution in the generated file headers):
  * UN M49 standard country/area codes        https://unstats.un.org/unsd/methodology/m49/overview/
  * GeoNames countryInfo + ISO language codes https://download.geonames.org/export/dump/  (CC BY 4.0)
  * Google canonical country centroids        https://developers.google.com/public-data/docs/canonical/countries_csv (CC BY 4.0)
  * IPTC Media Topics                         https://cv.iptc.org/newscodes/mediatopic/  (CC BY 4.0)

Usage: seed_taxonomy.py --out config/taxonomy [--cache DIR]
"""

from __future__ import annotations

import argparse
import csv
import datetime as dt
import html.parser
import io
import json
import re
import sys
import urllib.request
from pathlib import Path

USER_AGENT = "wireroom-taxonomy-seed/0.1 (open-source dev tool; one-off download)"

URLS = {
    "m49.html": "https://unstats.un.org/unsd/methodology/m49/overview/",
    "countryInfo.txt": "https://download.geonames.org/export/dump/countryInfo.txt",
    "iso-languagecodes.txt": "https://download.geonames.org/export/dump/iso-languagecodes.txt",
    "countries_csv.html": "https://developers.google.com/public-data/docs/canonical/countries_csv",
    "mediatopic.json": "https://cv.iptc.org/newscodes/mediatopic/?format=json&lang=en-GB",
}

# GeoNames entries that are not current ISO 3166-1 countries.
SKIP_COUNTRIES = {"AN", "CS"}

# Countries missing from the UN M49 table, mapped to (continent, subregion).
M49_OVERRIDES = {
    "TW": ("asia", "eastern-asia"),
    "XK": ("europe", "southern-europe"),
}

GEONAMES_CONTINENT = {
    "AF": "africa", "AS": "asia", "EU": "europe", "NA": "americas",
    "SA": "americas", "OC": "oceania", "AN": "antarctica",
}

# Curated short slugs for the 17 IPTC top-level topics, plus filter aliases.
IPTC_TOP = {
    "01000000": ("arts-culture", ["arts", "culture", "entertainment", "media"]),
    "02000000": ("crime-law", ["crime", "justice", "law"]),
    "03000000": ("disaster", ["accident", "emergency"]),
    "04000000": ("economy-business", ["business", "economy", "finance"]),
    "05000000": ("education", []),
    "06000000": ("environment", []),
    "07000000": ("health", []),
    "08000000": ("human-interest", []),
    "09000000": ("labour", ["labor"]),
    "10000000": ("lifestyle", ["leisure"]),
    "11000000": ("politics", []),
    "12000000": ("religion", []),
    "13000000": ("science-technology", ["science", "technology", "tech"]),
    "14000000": ("society", []),
    "15000000": ("sport", ["sports"]),
    "16000000": ("conflict", ["war"]),
    "17000000": ("weather", []),
}


def slugify(text: str) -> str:
    text = text.lower().replace("&", " and ")
    text = re.sub(r"[^a-z0-9]+", "-", text)
    return text.strip("-")


def q(value: str) -> str:
    """Quote a scalar as a YAML double-quoted string (JSON strings are valid YAML)."""
    return json.dumps(value, ensure_ascii=False)


def fetch(cache: Path, name: str) -> bytes:
    path = cache / name
    if path.exists():
        return path.read_bytes()
    req = urllib.request.Request(URLS[name], headers={"User-Agent": USER_AGENT})
    with urllib.request.urlopen(req, timeout=60) as resp:  # noqa: S310 - fixed https URLs
        data = resp.read()
    cache.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)
    return data


class TableParser(html.parser.HTMLParser):
    """Collects the cell text of one <table> selected by id (or the first table)."""

    def __init__(self, table_id: str | None) -> None:
        super().__init__()
        self.table_id = table_id
        self.depth = 0
        self.rows: list[list[str]] = []
        self.cell: list[str] | None = None

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if tag == "table":
            if self.depth == 0 and (self.table_id is None or attrs.get("id") == self.table_id):
                if not self.rows:
                    self.depth = 1
            elif self.depth:
                self.depth += 1
        elif self.depth and tag == "tr":
            self.rows.append([])
        elif self.depth and tag in ("td", "th"):
            self.cell = []

    def handle_endtag(self, tag):
        if tag == "table" and self.depth:
            self.depth -= 1
        elif self.depth and tag in ("td", "th") and self.cell is not None:
            self.rows[-1].append("".join(self.cell).strip())
            self.cell = None

    def handle_data(self, data):
        if self.cell is not None:
            self.cell.append(data)


def parse_table(raw: bytes, table_id: str | None) -> list[list[str]]:
    parser = TableParser(table_id)
    parser.feed(raw.decode("utf-8"))
    return [r for r in parser.rows if r]


def build_regions(cache: Path):
    rows = parse_table(fetch(cache, "m49.html"), "downloadTableEN")
    header, body = rows[0], rows[1:]
    col = {name: i for i, name in enumerate(header)}
    continents: dict[str, dict] = {}
    subregions: dict[str, dict] = {}
    country_region: dict[str, tuple[str, str | None]] = {}
    for r in body:
        get = lambda name: r[col[name]] if col[name] < len(r) else ""  # noqa: E731
        iso2 = get("ISO-alpha2 Code")
        region_name, region_code = get("Region Name"), get("Region Code")
        if not region_name:
            if iso2 == "AQ":
                continents.setdefault("antarctica", {"id": "antarctica", "name": "Antarctica", "m49": None})
                country_region["AQ"] = ("antarctica", None)
            continue
        cont = slugify(region_name)
        continents.setdefault(cont, {"id": cont, "name": region_name, "m49": region_code})
        sub_id = None
        if get("Sub-region Name"):
            sub_id = slugify(get("Sub-region Name"))
            subregions.setdefault(sub_id, {
                "id": sub_id, "name": get("Sub-region Name"), "m49": get("Sub-region Code"),
                "continent": cont, "parent": None,
            })
        if get("Intermediate Region Name"):
            inter = slugify(get("Intermediate Region Name"))
            subregions.setdefault(inter, {
                "id": inter, "name": get("Intermediate Region Name"),
                "m49": get("Intermediate Region Code"), "continent": cont, "parent": sub_id,
            })
            sub_id = inter
        if iso2:
            country_region[iso2] = (cont, sub_id)
    continents.setdefault("antarctica", {"id": "antarctica", "name": "Antarctica", "m49": None})
    return continents, subregions, country_region


def build_languages(cache: Path) -> list[dict]:
    text = fetch(cache, "iso-languagecodes.txt").decode("utf-8")
    reader = csv.reader(io.StringIO(text), delimiter="\t")
    next(reader)
    out: dict[str, dict] = {}
    for row in reader:
        if len(row) < 4:
            continue
        iso3, _iso2b, iso1, name = (c.strip() for c in row[:4])
        if re.fullmatch(r"[a-z]{2}", iso1) and iso1 not in out:
            out[iso1] = {"code": iso1, "name": name, "iso639_3": iso3 or None}
    return sorted(out.values(), key=lambda l: l["code"])


def build_centroids(cache: Path) -> dict[str, tuple[float, float]]:
    rows = parse_table(fetch(cache, "countries_csv.html"), None)
    out = {}
    for r in rows[1:]:
        if len(r) >= 3 and r[1] and r[2]:
            out[r[0]] = (float(r[1]), float(r[2]))
    return out


def build_countries(cache: Path, country_region, languages, warnings) -> list[dict]:
    lang_codes = {l["code"] for l in languages}
    centroids = build_centroids(cache)
    text = fetch(cache, "countryInfo.txt").decode("utf-8")
    out = []
    for line in text.splitlines():
        if not line or line.startswith("#"):
            continue
        f = line.split("\t")
        iso2, iso3, numeric, _fips, name, capital = f[0], f[1], f[2], f[3], f[4], f[5]
        population, gn_continent, langs, geoname_id = f[7], f[8], f[15], f[16]
        if iso2 in SKIP_COUNTRIES:
            continue
        if iso2 in country_region:
            continent, sub = country_region[iso2]
        elif iso2 in M49_OVERRIDES:
            continent, sub = M49_OVERRIDES[iso2]
        else:
            continent, sub = GEONAMES_CONTINENT[gn_continent], None
            warnings.append(f"{iso2} not in UN M49 table; continent from GeoNames ({continent})")
        seen: list[str] = []
        for tag in langs.split(","):
            code = tag.strip().split("-")[0].lower()
            if code in lang_codes and code not in seen:
                seen.append(code)
        centroid = centroids.get(iso2)
        if centroid is None:
            warnings.append(f"{iso2} has no centroid")
        out.append({
            "code": iso2, "alpha3": iso3, "numeric": numeric or None, "name": name,
            "continent": continent, "subregion": sub,
            "centroid": centroid, "languages": seen, "capital": capital or None,
            "population": int(population) if population.isdigit() and int(population) > 0 else None,
            "geoname_id": int(geoname_id) if geoname_id.isdigit() else None,
        })
    return sorted(out, key=lambda c: c["code"])


def build_categories(cache: Path, warnings) -> tuple[list[dict], str]:
    data = json.loads(fetch(cache, "mediatopic.json"))
    released = data.get("dateReleased", "")
    concepts = {c["qcode"]: c for c in data["conceptSet"] if not c.get("retired")}
    label = lambda c: c.get("prefLabel", {}).get("en-GB", "").strip()  # noqa: E731
    definition = lambda c: c.get("definition", {}).get("en-GB", "").strip() or None  # noqa: E731
    out, used = [], set()
    top_slugs = {}
    for code, (slug, aliases) in IPTC_TOP.items():
        concept = concepts.get(f"medtop:{code}")
        if concept is None:
            raise SystemExit(f"IPTC top-level topic {code} missing from vocabulary")
        top_slugs[concept["qcode"]] = slug
        used.add(slug)
        name = label(concept)
        out.append({"id": slug, "name": name[:1].upper() + name[1:], "iptc": concept["qcode"],
                    "parent": None, "aliases": aliases, "definition": definition(concept)})
    for qcode, concept in sorted(concepts.items()):
        broader = [b.replace("http://cv.iptc.org/newscodes/mediatopic/", "medtop:")
                   for b in concept.get("broader", [])]
        parents = [p for p in broader if p in top_slugs]
        if not parents or qcode in top_slugs:
            continue
        parent = top_slugs[parents[0]]
        slug = slugify(label(concept))
        if slug in used:
            slug = f"{slug}-{parent}"
        if not slug or slug in used:
            warnings.append(f"skipping {qcode}: cannot derive a unique slug")
            continue
        used.add(slug)
        name = label(concept)
        out.append({"id": slug, "name": name[:1].upper() + name[1:], "iptc": qcode,
                    "parent": parent, "aliases": [], "definition": definition(concept)})
    for cat in out:
        kept = [a for a in cat["aliases"] if a not in used]
        for dropped in set(cat["aliases"]) - set(kept):
            warnings.append(f"alias `{dropped}` of {cat['id']} collides with a category id; dropped")
        cat["aliases"] = kept
    return out, released


def header(sources: str) -> str:
    today = dt.date.today().isoformat()
    return (f"# GENERATED by scripts/seed_taxonomy.sh on {today}. Do not edit by hand;\n"
            f"# re-run the script instead. Sources: {sources}\n")


def write_regions(out: Path, continents, subregions):
    lines = [header("UN M49 (unstats.un.org/unsd/methodology/m49)"), "continents:"]
    for c in sorted(continents.values(), key=lambda c: c["id"]):
        lines.append(f"  - id: {c['id']}\n    name: {q(c['name'])}")
        if c["m49"]:
            lines.append(f"    m49: {q(c['m49'])}")
    lines.append("subregions:")
    for s in sorted(subregions.values(), key=lambda s: s["m49"]):
        lines.append(f"  - id: {s['id']}\n    name: {q(s['name'])}\n    m49: {q(s['m49'])}"
                     f"\n    continent: {s['continent']}")
        if s["parent"]:
            lines.append(f"    parent: {s['parent']}")
    (out / "regions_m49.yaml").write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")


def write_countries(out: Path, countries):
    lines = [header("GeoNames countryInfo (CC BY 4.0), UN M49, Google canonical centroids (CC BY 4.0)"),
             "countries:"]
    for c in countries:
        lines.append(f"  - code: {c['code']}\n    alpha3: {c['alpha3']}")
        if c["numeric"]:
            lines.append(f"    numeric: {q(c['numeric'])}")
        lines.append(f"    name: {q(c['name'])}\n    continent: {c['continent']}")
        if c["subregion"]:
            lines.append(f"    subregion: {c['subregion']}")
        if c["centroid"]:
            lines.append(f"    centroid: {{ lat: {c['centroid'][0]}, lon: {c['centroid'][1]} }}")
        if c["languages"]:
            lines.append(f"    languages: [{', '.join(c['languages'])}]")
        if c["capital"]:
            lines.append(f"    capital: {q(c['capital'])}")
        if c["population"]:
            lines.append(f"    population: {c['population']}")
        if c["geoname_id"]:
            lines.append(f"    geoname_id: {c['geoname_id']}")
    (out / "countries.yaml").write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")


def write_languages(out: Path, languages):
    lines = [header("GeoNames iso-languagecodes (CC BY 4.0)"), "languages:"]
    for l in languages:
        lines.append(f"  - code: {l['code']}\n    name: {q(l['name'])}")
        if l["iso639_3"]:
            lines.append(f"    iso639_3: {l['iso639_3']}")
    (out / "languages.yaml").write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")


def write_categories(out: Path, categories, released):
    lines = [header(f"IPTC Media Topics, release {released} (CC BY 4.0, (c) IPTC - https://iptc.org). "
                    "Top two levels; top-level slugs curated in scripts/seed_taxonomy.py"),
             "categories:"]
    for c in categories:
        lines.append(f"  - id: {c['id']}\n    name: {q(c['name'])}\n    iptc: {q(c['iptc'])}")
        if c["parent"]:
            lines.append(f"    parent: {c['parent']}")
        if c["aliases"]:
            lines.append(f"    aliases: [{', '.join(c['aliases'])}]")
        if c["definition"]:
            lines.append(f"    definition: {q(c['definition'])}")
    (out / "iptc_media_topics.yaml").write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--out", type=Path, required=True)
    ap.add_argument("--cache", type=Path, default=Path("scripts/.cache/taxonomy"))
    args = ap.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    warnings: list[str] = []

    continents, subregions, country_region = build_regions(args.cache)
    languages = build_languages(args.cache)
    countries = build_countries(args.cache, country_region, languages, warnings)
    categories, released = build_categories(args.cache, warnings)

    write_regions(args.out, continents, subregions)
    write_languages(args.out, languages)
    write_countries(args.out, countries)
    write_categories(args.out, categories, released)

    for w in warnings:
        print(f"warning: {w}", file=sys.stderr)
    print(f"continents={len(continents)} subregions={len(subregions)} countries={len(countries)} "
          f"languages={len(languages)} categories={len(categories)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
