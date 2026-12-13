#!/usr/bin/env bash
# Regenerates config/taxonomy/*.yaml (except blocs.yaml, which is hand-maintained) from
# UN M49, GeoNames, Google canonical centroids and IPTC Media Topics.
#
# Usage: scripts/seed_taxonomy.sh [--refresh]
#   --refresh   ignore the download cache and fetch fresh copies
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cache="$root/scripts/.cache/taxonomy"

if [[ "${1:-}" == "--refresh" ]]; then
  rm -rf "$cache"
fi

python_bin="$(command -v python3 || command -v python || true)"
if [[ -z "$python_bin" ]]; then
  echo "error: python3 is required (standard library only)" >&2
  exit 1
fi

"$python_bin" -I "$root/scripts/seed_taxonomy.py" --out "$root/config/taxonomy" --cache "$cache"
"$python_bin" -I "$root/scripts/seed_gazetteer.py" --out "$root/config/taxonomy" --cache "$root/scripts/.cache/gazetteer"

if command -v cargo >/dev/null 2>&1; then
  (cd "$root" && cargo run --quiet -p wireroom-admin -- taxonomy validate)
fi
