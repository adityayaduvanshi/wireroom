# ADR-0014: GDELT GKG for breadth; no Google News adapter

Status: accepted (with the project owner)

## Context

The spec lists `google_news` (RSS by edition/topic) and `gdelt` adapters for global breadth. It
also requires respecting robots.txt and site terms (§15).

## Decision

* **No Google News adapter.** news.google.com's robots.txt disallows `/rss` for all user agents;
  its allowed HTML pages are JavaScript-rendered, use encoded redirect links and are bot-protected.
  Neither scraping them nor paid proxies (which scrape Google) fit §15 or "no paid services".
  The project owner agreed; coverage comes from GDELT plus direct publisher feeds, and the YAML
  `html` scraper (M7) for sites without feeds.
* **GDELT 2.0 GKG** (`type: gdelt`): the 15-minute Global Knowledge Graph files (English, and the
  translation feed covering 65 languages) give title, URL, publisher and date for every article
  GDELT saw. The adapter downloads each file once, caps items per file and per publisher, credits
  the publisher as the item's source name, and falls back up to an hour when GDELT lists a file
  before uploading it (common for the translation feed). The DOC API is not used: it rate-limits
  to one request per 5 s and often answers 429.

## Consequences

* ~1,200 extra items per hour at the default caps (tunable per source).
* GDELT items have no summaries; place and category come from the title alone.
* Tier 4 reliability by default (aggregated, unvetted publishers).
