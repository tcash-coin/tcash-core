#!/usr/bin/env bash
# Installs the TCASH pool's Node.js dependencies (CHANGES TB14g): the native share verifier, the
# stratum library and s-nomp, in that order. s-nomp and stratum-pool use their in-repo
# dependencies through `file:` links, and npm doesn't install a linked package's own
# dependencies, so each one gets its own `npm ci`. Needs Node.js >= 18 (tested: 22), python3,
# a C++17 compiler, libsodium and the Boost headers (docs/tcash/pool.md).
set -euo pipefail
INFRA=$(cd "$(dirname "$0")/../.." && pwd)
for dir in equihashverify node-stratum-pool s-nomp; do
  echo "== npm ci in infra/$dir"
  (cd "$INFRA/$dir" && npm ci --no-audit --no-fund)
done
echo "== tests"
(cd "$INFRA/equihashverify" && npx mocha)
(cd "$INFRA/node-stratum-pool" && npm test)
(cd "$INFRA/s-nomp" && npm test)
