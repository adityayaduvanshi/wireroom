# ADR-0004: Workspace lint policy

- Status: accepted
- Date: 2026-12-13

## Decision

Lints are set once in the root `Cargo.toml` under `[workspace.lints]`; every crate opts in with
`[lints] workspace = true`. CI runs `cargo clippy --workspace --all-targets --all-features -- -D warnings`.

- `unsafe_code = "forbid"`: no crate needs `unsafe`; adding it requires a new ADR.
- `missing_docs`, `unreachable_pub`, `rust_2018_idioms`: warn, so they fail under `-D warnings`.
- `clippy::pedantic`: enabled, with this reviewed allow-list:
  - `module_name_repetitions`: `wireroom_config::ConfigError`-style names read better at call sites.
  - `must_use_candidate`: too noisy on small getters; `#[must_use]` is added where ignoring a
    result is a real bug (builders).
  - `missing_errors_doc`: error enums are documented per variant instead of per function.
- `unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, `dbg_macro`: **deny**, enforcing
  spec §0.4/§0.5 in non-test code. `clippy.toml` allows them inside tests; integration-test files
  allow `unwrap`/`expect` at the file level for helper functions.
- `clippy.toml` lists product names (GeoNames, GeoJSON, PostGIS, ...) as valid doc identifiers.

## Consequences

Local allows need an inline comment explaining why (e.g. `too_many_lines` on the one-statement-per-
table taxonomy sync).
