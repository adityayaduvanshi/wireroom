# ADR-0009: Language detection with an expected-language prior

- Status: accepted
- Date: 2026-12-13

## Context

`lingua` is accurate on sentences but headlines are short and full of names. Because lingua rules
out languages whose alphabet lacks a character it sees, one foreign name ("Rýmařov") can make an
English headline score ~0 for English and ~0.9 for Tagalog. In the first live run this mislabelled
a small share of English items from Czech, Latvian and Philippine outlets.

## Decision

`LanguageStage` scores two texts and averages them: the full title + summary, and the same text
without mid-sentence capitalized words (names of people and places; caseless scripts are
unaffected). The source's expected language and the feed-declared language are then multiplied by
`enricher.language.expected_language_weight` (default 20) before normalizing and picking the
winner. Results below `min_confidence` fall back to the feed-declared language, the source default,
then `whatlang`.

## Consequences

- Borderline headlines follow the source's language; clearly different text still wins (Japanese
  stories in a Korean feed are labelled `ja`, verified by test).
- Two detector passes per item; enrichment stays in the low milliseconds.
- Setting the weight to `1.0` restores plain detection.
