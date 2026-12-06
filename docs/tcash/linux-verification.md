# Phase 3 verification on Linux x86-64

This guide is for a person or an AI agent on a Linux x86-64 machine. It runs every TCASH test suite on Linux,
including the x86-64-only Equihash code that the macOS development machine can't run, and reports the
results. Follow it top to bottom. Don't change any code. If a step fails, keep going with the next steps and
report every failure.

## 0. Requirements

- Ubuntu 22.04+ or Debian 12+, x86-64.
- **At least 150 GB of free disk** (GitHub's runners ran out of space building librustzcash), and 16 GB+ of
  RAM. Check with `df -h ~` and `free -g`.
- Network access to GitHub and crates.io.
- Expect about 1–2 hours in total; most of it is compiling.

## 1. Get the exact code

Verify a release tag (for example `v0.1.0-testnet`), not whatever `main` is at the time:

```bash
git clone https://github.com/tcash-coin/tcash-core.git
cd tcash-core
git checkout v0.1.0-testnet
git log --oneline -1          # record this commit hash in the report
```

## 2. Install build dependencies

**Debian / Ubuntu:**

```bash
sudo apt-get update
sudo apt-get install -y build-essential clang pkg-config protobuf-compiler librocksdb-dev git curl
curl https://sh.rustup.rs -sSf | sh -s -- -y
. "$HOME/.cargo/env"
cargo install cargo-nextest --locked
export ROCKSDB_LIB_DIR=/usr/lib/
```

Keep `ROCKSDB_LIB_DIR` set in the shell that runs the steps below.

**Arch Linux, Omarchy and other Arch-based distributions:** use this instead of the block above.

```bash
sudo pacman -Syu --needed base-devel clang llvm pkgconf protobuf git curl
# Use rustup, not Arch's `rust` package, so the pinned toolchains install automatically:
sudo pacman -S --needed rustup        # or: curl https://sh.rustup.rs -sSf | sh -s -- -y && . "$HOME/.cargo/env"
rustup default stable
cargo install cargo-nextest --locked
unset ROCKSDB_LIB_DIR
```

On Arch, **don't** set `ROCKSDB_LIB_DIR`, and don't install the `rocksdb` package for this. Arch's RocksDB is much
newer than the version Zebra builds against, so Zebra compiles its own bundled copy instead (this adds about
10 minutes and needs `clang`). If `pacman -Syu` would upgrade a lot of the system and you don't want that, use
`pacman -S --needed` with the same package list. In the report, include `uname -r` and
`pacman -Q clang protobuf rustup`. Both workspaces pin their own Rust
version (`rust-toolchain.toml`), and rustup installs those automatically on the first build.

## 3. Run the suites

Run these from the repository root, in order. Each step writes a log in `../tcash-logs/`.

```bash
mkdir -p ../tcash-logs
L=$(cd ../tcash-logs && pwd)

# Step 1: Zebra builds every librustzcash crate from this repository (not crates.io).
tools/check-librustzcash-from-repo.sh 2>&1 | tee "$L/1-check-deps.log"

# Step 2: librustzcash, whole workspace, all features.
(cd librustzcash && cargo test --workspace --all-features --no-fail-fast) 2>&1 | tee "$L/2-librustzcash.log"

# Step 3: Equihash in release mode. On x86-64 this includes the native solver hash that macOS can't run.
(cd librustzcash && cargo test --release -p equihash --all-features --no-fail-fast) 2>&1 | tee "$L/3-equihash-x86.log"

# Step 4: Zebra, the full upstream CI command plus the test-only Zcash networks.
(cd zebra && NEXTEST_TEST_THREADS=$((2 * $(nproc))) cargo nextest run --profile ci --locked --release \
  --features default-release-binaries,zcash-networks --run-ignored=all --no-fail-fast) 2>&1 | tee "$L/4-zebra-full.log"

# Step 5: zebrad built like a release, which runs TCASH networks only.
(cd zebra && cargo nextest run -p zebrad --profile ci --locked --release \
  --features default-release-binaries --run-ignored=all --no-fail-fast) 2>&1 | tee "$L/5-zebrad-release.log"

# Step 6: TCASH proof-of-work with the real Equihash solver.
(cd zebra && cargo nextest run -p zebra-chain --release --locked --features internal-miner \
  -E 'test(equihash) | test(pow_personalization)') 2>&1 | tee "$L/6-pow.log"

# Step 7: the internal miner mines TCASH Testnet blocks with real proof-of-work.
(cd zebra && cargo nextest run -p zebrad --release --locked --features internal-miner,zcash-networks \
  tcash_testnet_internal_miner) 2>&1 | tee "$L/7-miner.log"
```

## 4. What to expect

| Step | Expected result |
|---|---|
| 1 | `OK: all librustzcash crates in zebra/Cargo.lock come from librustzcash/` |
| 2 | Every `test result:` line says `0 failed` |
| 3 | Every `test result:` line says `0 failed` |
| 4 | `0 failed` in the nextest `Summary` line. On macOS, 37 runs (35 tests) fail for macOS-only reasons; Linux is expected to pass them all |
| 5 | Failures only among the names in `baseline/zebrad-without-zcash-networks-expected-failures.txt`. These tests start zebrad on a Zcash network, which a release build refuses by design. On Linux, fewer of them should fail, because the macOS-only entries pass |
| 6 | All tests pass |
| 7 | `tcash_testnet_internal_miner_mines_without_peers`, `tcash_testnet_internal_miner_pays_ironwood` and `tcash_testnet_internal_miner_waits_for_peers` pass |

## 5. Report the results

Extract the results:

```bash
cd ../tcash-logs
{
  echo "commit: $(git -C ../tcash log --oneline -1)"
  echo "machine: $(uname -srm), $(nproc) CPUs, $(free -g | awk '/Mem:/{print $2}') GB RAM"
  for f in *.log; do
    echo "== $f"
    grep -hE "OK:|Summary|test result:|^\s+(FAIL|SIGSEGV|SIGABRT|TIMEOUT)|FAILED|^error(\[|:)|No space left" "$f" | sort -u
  done
} > phase3-linux-results.txt
cat phase3-linux-results.txt
```

For step 5, also compare the failing tests against the expected list:

```bash
export LC_ALL=C
grep -E "^\s+(FAIL|SIGSEGV|SIGABRT|TIMEOUT)" 5-zebrad-release.log | sed -E 's/.*\] +//' | sed -E 's/^\([0-9/ ]+\) //' \
  | sort -u > 5-failures.txt
sort -u ../tcash/baseline/zebrad-without-zcash-networks-expected-failures.txt > 5-expected.txt
comm -13 5-expected.txt 5-failures.txt > 5-unexpected-failures.txt
echo "unexpected step 5 failures: $(wc -l < 5-unexpected-failures.txt)"; cat 5-unexpected-failures.txt
```

Then send the results back in one of two ways:

- **Preferred:** commit them to a new branch. Never push to `main`.
  ```bash
  cd ../tcash
  git switch -c verify/phase3-linux
  mkdir -p verification && cp ../tcash-logs/phase3-linux-results.txt ../tcash-logs/5-unexpected-failures.txt verification/
  git add verification && git commit -m "Phase 3 Linux verification results"
  git push origin verify/phase3-linux
  ```
- Or paste `phase3-linux-results.txt` and `5-unexpected-failures.txt` into the chat.

If any test fails that isn't expected above, include the full failure output for that test, from its
`--- STDOUT`/`--- STDERR` sections in the log. Don't attempt fixes.
