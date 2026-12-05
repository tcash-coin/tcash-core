#!/usr/bin/env bash
# Builds, from this source tree, the binaries a TCASH release ships, with the release's features,
# into one directory that `tcash install --from-dir` takes (cli/AGENTS.md, step 1).
#
# Usage: tools/build-local.sh [--dry-run] [<output-dir>]
#   output-dir: default target/tcash-local (in this repository; git ignores target/).
#   --dry-run:  print the build commands and the output directory, build nothing.
#
# Builds zebrad (with the internal miner), tcash-wallet and tcash-wallet-zebra (required by
# `tcash install`), tcash-keygen, and the `tcash` CLI itself. The features are read from
# release/build-in-container.sh, so a local build has what a release has. Not built here:
# tcash-nheqminer (the pool miner: Linux x86-64 only, CMake; see docs/tcash/mining.md); `tcash
# install` treats it as optional. Unlike release/build.sh this is not reproducible: it builds the
# working tree with this machine's compilers, for this machine.
#
# Needs: rustup (each workspace's rust-toolchain.toml picks its Rust version), a C/C++ compiler
# with clang/libclang (RocksDB), protobuf-compiler (protoc), pkg-config. A clean build takes 20-60
# minutes and about 25 GB of disk (the four target directories); later builds are incremental.
# CARGO_BUILD_JOBS limits parallel jobs. Exit status: 0 when every binary was built.
set -euo pipefail

DRY=
if [ "${1:-}" = --dry-run ]; then DRY=1; shift; fi
REPO=$(cd "$(dirname "$0")/.." && pwd)
OUT=${1:-$REPO/target/tcash-local}

# The release's features, from the release build script (its defaults), so the two never drift.
release_default() {
  sed -n "s/^$1=\${$1:-\(.*\)}\$/\1/p" "$REPO/release/build-in-container.sh"
}
ZEBRAD_FEATURES=$(release_default ZEBRAD_FEATURES)
WALLET_FEATURES=$(release_default WALLET_FEATURES)
[ -n "$ZEBRAD_FEATURES" ] && [ -n "$WALLET_FEATURES" ] ||
  { echo "FAIL: can't read ZEBRAD_FEATURES and WALLET_FEATURES from release/build-in-container.sh" >&2; exit 1; }

# binary  directory  cargo arguments
BUILDS=(
  "zebrad|zebra|build --release --locked --features \"$ZEBRAD_FEATURES\" --package zebrad --bin zebrad"
  "tcash-wallet-zebra|wallet/backends/zebra|build --release --locked --features \"$WALLET_FEATURES\" --bin tcash-wallet-zebra"
  "tcash-wallet|wallet|build --release --locked --bin tcash-wallet"
  "tcash-keygen|tools/tcash-keygen|build --release --locked"
  "tcash|cli|build --release --locked --bin tcash"
)

# What to run next (cli/AGENTS.md steps 2 and 3): `init` first, then `install` (agent trial 2).
next_steps() {
  echo "next (cli/AGENTS.md steps 2 and 3; init exits 4 and changes nothing if TCASH_HOME is set up already):"
  echo "  $1/tcash init --network testnet --json"
  echo "  $1/tcash install --from-dir $1 --json"
}

if [ -n "$DRY" ]; then
  echo "output: $OUT"
  for b in "${BUILDS[@]}"; do
    IFS='|' read -r name dir args <<<"$b"
    echo "$name: (cd $dir && cargo $args)"
  done
  next_steps "$OUT"
  exit 0
fi

command -v cargo >/dev/null || { echo "FAIL: cargo not found: install Rust with rustup (https://rustup.rs)" >&2; exit 1; }
# The toolchain comes from each directory's rust-toolchain.toml, as in a release build.
unset RUSTUP_TOOLCHAIN
mkdir -p "$OUT"
OUT=$(cd "$OUT" && pwd)
for b in "${BUILDS[@]}"; do
  IFS='|' read -r name dir args <<<"$b"
  printf '\n== %s (in %s)\n' "$name" "$dir"
  (cd "$REPO/$dir" && eval "cargo $args")
  install -m 0755 "$REPO/$dir/target/release/$name" "$OUT/$name"
done

printf '\n== done: %s\n' "$OUT"
(cd "$OUT" && for b in "${BUILDS[@]}"; do IFS='|' read -r name _ <<<"$b"; ls -l "$name"; done)
echo
next_steps "$OUT"
