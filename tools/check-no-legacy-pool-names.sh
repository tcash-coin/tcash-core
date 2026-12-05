#!/usr/bin/env bash
# PLAN P53: nothing public names a Zcash legacy pool (Sprout, Sapling, Orchard) or Zcash's developer-fund
# mechanisms (lockbox, funding streams, founders' reward). Checks the public docs and the files users, testers
# and their agents read; the only allowed mentions are listed below (literal RPC field names a doc must show).
# Usage: tools/check-no-legacy-pool-names.sh   (prints PASS and exits 0, or the offending lines)
set -euo pipefail
cd "$(dirname "$0")/.."

FILES=(README.md docs/tcash/*.md cli/AGENTS.md cli/SCHEMA.md release/README-binaries*.txt release/README-cuda.txt
  release/RELEASE-NOTES-TEMPLATE.md release/RELEASING.md docker/tcash-node/README.md tools/tcash-keygen/README.md
  infra/*/README.md infra/explorer/API.md infra/faucet/tcash_faucet/static/index.html)
# file:text pairs that may stay (grep -F patterns, matched against "file:line").
ALLOWED=(
  'infra/faucet/README.md:   gives its unified address `tcutest1…`, whose `z_listunifiedreceivers` must list the RPC field `orchard` (Ironwood).'
)
existing=()
for f in "${FILES[@]}"; do [ -f "$f" ] && existing+=("$f"); done
found=$(grep -n -i -E "sprout|sapling|orchard|lock[ _-]?box|funding[ _-]?streams?|founder'?s?'?[ _-]?rewards?" "${existing[@]}" | sed -E 's/^([^:]+):[0-9]+:/\1:/' || true)
for allowed in "${ALLOWED[@]}"; do
  found=$(grep -v -F -- "$allowed" <<<"$found" || true)
done
if [ -n "$found" ]; then
  echo "FAIL: Zcash legacy terms in public files (PLAN P53):"
  echo "$found"
  exit 1
fi
echo PASS
