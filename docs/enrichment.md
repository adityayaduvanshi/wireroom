# Enrichment guide

Every raw item passes through the enricher's stage pipeline (`wireroom-enrich`):

```
normalize → dedupe keys → language → source defaults → geo → categories → entities
          → sentiment → importance → key terms          (then: store + cluster + outbox)
```

Each stage records **provenance** for the fields it sets (`classification` in the item: which
stage, confidence, detail). A stage only replaces a value set earlier if its confidence is higher.
The dashboard's item drawer shows this table; it is the first place to look when an item is
classified oddly.

All reference data is plain files under `config/`; edit, then restart the enricher. At startup
`wireroom-admin bootstrap` notices changed data (a fingerprint stored in the `settings` table) and
re-enriches the last 7 days of items; `wireroom-admin items reenrich [--since 30d]` does any range.

## Place (`geo` stage)

Data in `config/taxonomy/gazetteer/` (regenerate with `scripts/seed_taxonomy.sh`):

| File | Content | Source |
|---|---|---|
| `cities.tsv` | 31,695 cities ≥ 15,000 people: names, coordinates, population, ISO 3166-2 | GeoNames (CC BY 4.0) |
| `countries.tsv` | country names in ~38 languages | Unicode CLDR 49 |
| `../subdivisions.yaml` | 5,429 ISO 3166-2 subdivisions | Unicode CLDR 49 |
| `aliases.yaml` | hand-kept: former city names (Bombay), demonyms (Ukrainian → UA) | Wireroom |
| `stopwords.yaml` | hand-kept: place names that are common words or names (Nice, Reading, Jackson); "weak" country names (Chad, Jordan, Georgia) | Wireroom |

City alternate names are filtered for precision: non-Latin scripts for cities ≥ 100k people (Han/
Kana ≥ 300k), Latin variants only for cities ≥ 1M that share their first three letters with the
city's name (Kiew, Moskau), plus language-tagged CLDR exemplar city names.

Matching: one Aho-Corasick pass over title and summary; whole words and proper-noun capitals in
cased scripts; names of ≤ 3 letters (UK, UAE) must match a known spelling exactly.

Decision (first rule that applies):

1. A **city** named in the title, else a **subdivision**, else a **country**; then the same in the
   summary. A name that is also a country (Guatemala, Kuwait) means the country.
2. A city counts if its country is also mentioned, or it is in the source's country with ≥ 50k
   people, or it is a multi-word name with ≥ 200k people, or it has ≥ 1M people. Among same-named
   cities the corroborated, then home-country, then largest wins ("Paris" → France).
3. A subdivision counts if its country is mentioned, or it is the source's country, or its cities
   total ≥ 2M people.
4. Weak country names count only when repeated or backed by a city of that country.
5. Nothing found: the source country's centroid (`geo_precision: country`, provenance
   `source_default`).

Points get a small deterministic offset (cities ±0.02°, countries ±0.35°) so markers don't stack.
A story placed outside the source's country gets `scope: international`.

## Category (`categories` stage)

`config/rules/categories.yaml`: rules with multilingual terms, each pointing to an IPTC top-level
category and optionally a subcategory. Terms: whole words/phrases, `prefix*`, upper-case acronyms
of ≤ 5 letters match case-sensitively, Han/Kana match anywhere. A term in the title scores
`2 × weight`, in the summary `1 × weight`; categories sum their rules. The source's default
category gets a +1 prior. The best category wins if it scores ≥ `min_score` and leads the next by
≥ `margin`; confidence = `min(max, base + per_point × score)`. Items without a clear signal get no
category rather than a guess.

## Entities, sentiment

* `config/rules/entities/{companies,people,orgs}.yaml`: names and aliases (any language), matched
  as proper nouns. Companies add their **ticker** (`entities.tickers`, filter `ticker=`).
* `config/rules/sentiment.yaml`: positive/negative terms; score `(p − n) / (p + n + smoothing)`
  over distinct terms, title hits ×2. No hits → no sentiment. A coarse tone indicator.

## Importance

`importance = 0.4 × tier + 0.25 × category + 0.15 × entities + 0.2 × place` (weights and factors in
`enricher.importance`):

| Factor | Value |
|---|---|
| tier | reliability tier 1…5 → 1.0, 0.8, 0.6, 0.45, 0.3 |
| category | conflict, disaster 1.0 · politics 0.8 · economy, health 0.7 · … · lifestyle 0.2 (unknown 0.4) |
| entities | known people/organisations, 3 or more = 1.0 |
| place | named in the title 1.0, in the summary 0.6, none 0 |

When a story is covered by several sources, each new item gets `+ 0.25 × min(n − 1, 5) / 5`.

## Story clusters

The `key_terms` stage keeps up to 14 key terms per item: content words of title (×2) and summary
without stopwords (`config/rules/stopwords.yaml`), lightly stemmed, plus known entities and the
city. A new item joins the cluster of the most similar item published within ±36 h if they share
≥ 3 terms with a Jaccard similarity ≥ 0.34 (`enricher.clustering`). Clusters (`clusters` table)
keep counts, distinct sources, the lead (most important) item and the dominant category/country.
Same-language only for now; cross-language clustering arrives with the optional `ml` feature (M6).

## Trending

`GET /v1/trending` ranks clusters with ≥ 2 matching items in the window by
`ln(1 + sources) × (recent rate + 0.2) / (earlier rate + 0.2)` (items per hour in the last eighth
of the window vs. the rest). Any filter applies to the items counted.
