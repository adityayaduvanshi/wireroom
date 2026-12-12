# ADR-0001: Parse YAML with `serde-saphyr`

- Status: accepted
- Date: 2026-12-13

## Context

Configuration, sources, rules and taxonomies are YAML. The spec names `serde_yaml`, but that crate
is archived and published as `0.9.34+deprecated`. Its fork `serde_yml` has had soundness problems.
`figment`'s own `yaml` feature depends on `serde_yaml`.

## Options

1. `serde_yaml` (deprecated): no fixes or security updates.
2. `serde_yaml_ng` / `serde_norway`: maintained forks of the same libyaml-derived code.
3. `serde-saphyr` 3.x: pure-Rust parser focused on panic-free parsing and good error messages,
   with a built-in `figment` `Format` provider. Licensed MIT/Apache-2.0.

## Decision

Use `serde-saphyr` for all YAML, including figment config loading via
`serde_saphyr::figment::Yaml`. `deny.toml` bans `serde_yaml` and `serde_yml` so they cannot creep in
through new dependencies.

## Consequences

- One YAML implementation across the workspace, with error messages that point at the offending file.
- If `serde-saphyr` stops being maintained, `serde_norway` is the fallback; the switch is limited to
  `wireroom-config` because no other crate parses YAML directly.
