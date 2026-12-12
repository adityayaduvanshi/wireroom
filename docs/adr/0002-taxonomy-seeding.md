# ADR-0002: Generate taxonomy seed files from authoritative sources

- Status: accepted
- Date: 2026-12-13

## Context

Taxonomies are data (spec §5): IPTC Media Topics, UN M49 regions, ISO 3166-1 countries,
ISO 639-1 languages and blocs. Typing hundreds of codes by hand is error-prone. The data must come
from free sources and be reproducible.

## Options

1. Hand-write the YAML: unreviewable and drifts from the standards.
2. Download at service startup: makes runtime depend on third-party hosts and their uptime.
3. A dev-time script that downloads, converts and writes committed YAML.

## Decision

Option 3. `scripts/seed_taxonomy.sh` runs `scripts/seed_taxonomy.py` (Python standard library only,
dev-only tool, not used in CI or at runtime), then validates the result with
`wireroom-admin taxonomy validate`. Sources:

| File | Source | Licence |
|---|---|---|
| `regions_m49.yaml` | UN Statistics Division M49 overview table | public UN data |
| `countries.yaml` | GeoNames `countryInfo.txt` + M49 mapping + Google canonical centroids | CC BY 4.0 |
| `languages.yaml` | GeoNames `iso-languagecodes.txt` | CC BY 4.0 |
| `iptc_media_topics.yaml` | IPTC Media Topics (top two levels) | CC BY 4.0 |
| `blocs.yaml` | hand-maintained, with an `as_of` date per bloc | — |

The 17 IPTC top-level topics get curated short slugs (`politics`, `science-technology`,
`economy-business`, ...) plus filter aliases (`technology`, `business`, ...). Level-two slugs are
derived from the English labels. Countries the UN table does not list (Taiwan, Kosovo) get explicit
overrides in the script.

## Consequences

- Generated files carry a header with the source and date; they are reviewed in diffs like code.
- ISO 3166-2 subdivisions and GeoNames cities need a much larger import; they come with the
  gazetteer in milestone M4.
- Python is only needed to regenerate the data, not to build or run Wireroom.
