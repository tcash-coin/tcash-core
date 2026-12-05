# Phase 3 Linux verification results

These are records of past runs. Tags and commit hashes cited here (`phase3-verify`, `145cf342f`, …) belong to the
history before the first public release, which isn't in the public repository; to verify a release yourself, follow
[docs/tcash/linux-verification.md](../docs/tcash/linux-verification.md) at a release tag.

Run of [docs/tcash/linux-verification.md](../docs/tcash/linux-verification.md) against tag `phase3-verify`
(commit `145cf342f`), 2026-12-03, on a maintainer's Arch Linux (Omarchy) machine: x86-64, 16 CPUs, 14 GiB RAM,
kernel 7.2.15-1-omarchy, clang 23.1.3, protobuf 36.1, rustup 1.29.3, cargo-nextest 0.9.152. Arch
instructions from `main` (`fca5ead13`) were followed, so RocksDB was the bundled build.

## Result: everything passes except two step 5 tests missing from the expected list

| Step | Result |
|---|---|
| 1. librustzcash crates come from the repo | `OK` |
| 2. librustzcash workspace, all features | 1,749 passed, 0 failed, 20 ignored (49 test binaries) |
| 3. Equihash release, x86-64 native solver hash | 31 passed, 0 failed, 2 ignored (exhaustive kernel sweep; fixture regenerator) |
| 4. Zebra full CI profile + `zcash-networks` | **2,290 passed, 0 failed**, 44 skipped, no flaky retries |
| 5. zebrad release build (TCASH networks only) | 516 passed, 65 failed runs (61 distinct tests). 59 are on the expected list; **2 are not** (below). 7 tests on the expected list passed on Linux |
| 6. TCASH PoW with the real solver | 11 passed, 0 failed |
| 7. Internal miner on TCASH Testnet | `tcash_testnet_internal_miner_mines_without_peers` passed (37.7 s) |

## The two unexpected step 5 failures

- `integration::tcash_e2e::address_index_rpcs_answer_other_chain_addresses_with_empty_results`
- `integration::tcash_e2e::tcash_and_zcash_regtest_nodes_are_isolated`

Both start a **Zcash** Regtest zebrad to check cross-chain behaviour. A release build refuses that by design:
`Regtest is a Zcash network, and this zebrad was built without the zcash-networks feature, so it only runs
TCASH networks`. Both **pass in step 4**, where `zcash-networks` is enabled. The expected-failures list
`baseline/zebrad-without-zcash-networks-expected-failures.txt` was last changed in Z11 (`72284761b`), before
the E2E commit (`d3210fbb3`) added these tests. So this is a stale list, not a code defect: either add both
names to the list or gate the tests on `zcash-networks`. Full output is in `5-unexpected-failures-output.txt`.

## Deviations from the guide

- `CARGO_BUILD_JOBS=6`, because this machine has 14 GiB of RAM; the guide asks for 16 GB or more. This
  limits compilation only.
- Step 4 ran with `NEXTEST_TEST_THREADS=8` (the `ci` profile's own value, used by the passing GitHub run)
  instead of `2 * nproc` = 32, for the same memory reason. Test selection is unchanged.

## Files

- `phase3-linux-results.txt`: the guide's section 5 extract
- `5-unexpected-failures.txt`: step 5 failures not on the expected list
- `5-unexpected-failures-output.txt`: their full STDOUT/STDERR from the nextest log
- `5-expected-but-passed-on-linux.txt`: expected-list entries that passed on Linux (macOS-only failures)
