# Zaino 0.10.2 baseline (S4, unmodified import)

Unmodified `zaino/` at the M4 import (tag 0.10.2, commit `5ced0ae83d`), macOS aarch64, its pinned toolchain
1.96.0, debug profile, `CARGO_BUILD_JOBS=4`, 2026-12-03.

| Command | Result |
|---|---|
| `cargo build --locked --workspace --all-targets` | OK |
| `cargo nextest run --locked --workspace --no-fail-fast` (upstream's runner, one process per test) | **973 passed, 2 skipped, 0 failed** |
| `cargo test --locked --workspace --no-fail-fast` (all tests of a crate in one process) | 939 passed, 52 failed, 8 ignored, plus 2 doctest targets that do not compile |

Use nextest for Zaino. Under `cargo test`, 50 of the 52 `zaino-state` failures are
`SetGlobalDefaultError("a global default trace dispatcher has already been set")` at
`packages/zaino-state/src/chain_index/tests.rs:20` (each test installs a global tracing subscriber, which only
works with one test per process); the doctests of `zaino-chain-store-zainodb` and `zaino-state` fail to compile
upstream (`cannot find store in crate`, `NodeBackedIndexerServiceConfig::default`). Toolchain 1.100.0 and
Linux x86-64 not run yet. `live-tests/` (k8s `ztest` harness, separate workspace) not run.
