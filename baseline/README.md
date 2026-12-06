# Test baselines

Every Zebra-side change must leave the Zebra suite with **no failures beyond this baseline**.

Command (upstream CI's `tests-unit.yml`, with 10 threads, plus the `zcash-networks` feature):

    cargo nextest run --profile ci --locked --release --features default-release-binaries,zcash-networks --run-ignored=all

Since Z11, `zebrad` refuses to start on Zcash networks unless built with the test-only `zcash-networks`
feature, and Zebra's integration tests start `zebrad` on Zcash Mainnet, Testnet and Regtest, so the test
command enables it. Release builds never do. The baselines below were recorded before Z11 without the
feature; the failing set is the same with it.

### zebrad without `zcash-networks` (release feature set)

Also run (CI step "zebrad tests without zcash-networks"):

    cargo nextest run -p zebrad --locked --release --features default-release-binaries

This build is what users get: it refuses Zcash networks and its default network is TCASH Mainnet. Its
expected failures are listed in `zebrad-without-zcash-networks-expected-failures.txt` (66 names, from the
macOS run on 2026-12-03, with `--profile ci --run-ignored=all`; 543 tests run, 473 passed, 70 failed;
66 distinct names). They are exactly:

- the 15 zebrad entries of the macOS baseline above;
- 40 `zebrad::zebrad-tests` tests that start `zebrad` on Zcash Mainnet, Testnet or Regtest, which this
  build refuses;
- the new `unit::cli::zcash_networks_are_refused_without_the_feature` (see below);
- 10 tests that rely on upstream's default network being Zcash Mainnet: `unit::config::config_load_defaults`
  and nine `components::sync::tests::vectors::sync_*` tests that build `ZebradConfig::default()` and use
  Zcash Mainnet fixtures. They are left unchanged so Zebra's tests stay upstream's.

On Linux, the macOS-only baseline entries pass, except those that also start `zebrad` on a Zcash network
(they keep failing, now because of the refusal). The new
`unit::cli::zcash_networks_are_refused_without_the_feature` fails on macOS only for the
baseline child-process reason ("failure reading test process logs" / "Operation not permitted") and is
expected to pass on Linux. Any failure outside these categories is a regression.

**Added 2026-12-06 (Linux release-style run at e0de257db):** four more `zebrad::zebrad-tests` tests that start
`zebrad` on Zcash Mainnet (refused without `zcash-networks`): `integration::sync::sync_one_checkpoint_mainnet`,
`integration::sync::restart_stop_at_height`, `integration::network::live_mainnet_peer_handshake`, and
`integration::network::disconnects_from_misbehaving_peers` (its helper nodes fail to start the same way). All four
pass with `zcash-networks`; they also failed in the v0.1.0 release suites, where they were missed because nextest
retries print `TRY n FAIL`. The file now lists 72 names. Compare distinct names failing every attempt.

## Upstream Zebra v7.2.0, unmodified, on the macOS (Apple M5) dev machine — 2026-12-02

2171 tests run: 2134 passed, 37 failed, 44 skipped.
The failing tests were 35 names (all listed below). **Since TEST-M1 (2026-12-04) the list in
`zebra-v7.2.0-macos-known-failures.txt` has 4 names**: the 3 `zebra-network` listener tests and the `inbound` test.
The `zebra-test::command` and `zebrad::zebrad-tests` failures had one cause, fixed in TEST-M1 (see below). None are in consensus,
chain or state crates. They are:

- `zebra-test::command` (17): spawn a child process and read its output; fail here with
  "failure reading test process logs".
- `zebrad::zebrad-tests` (`unit::cli`, `unit::config`, `integration::*conflict*`, one RPC and one regtest
  test): spawn the `zebrad` binary.
- `zebra-network` listener tests (3): bind loopback addresses other than 127.0.0.1, which macOS lacks
  ("Can't assign requested address").
- `zebrad components::inbound::tests::real_peer_set::dropping_network_owner_stops_real_inbound_consumers`.

Upstream CI runs only on Linux, so these are not expected to pass on macOS. They must be re-checked on
Linux CI before launch.

Plain `cargo test` (not used by upstream) additionally fails five `zebra-consensus` tests because tests
share global batch-verifier state within one process; each passes on its own and under nextest.

## librustzcash at zcash_primitives-0.31.1 (pre-L0)

`cargo test --workspace --locked --no-fail-fast`: 1468 passed, 0 failed.

## Z0 (patch to in-repo librustzcash, no TCASH changes)

Same command: 2134 passed, 37 failed, 44 skipped; failing set identical to the v7.2.0 baseline.

## Lint baseline (macOS)

`cargo clippy --workspace --all-targets -- -D warnings` fails on unmodified upstream v7.2.0 on macOS with
`function cgroup_limit is never used` (`zebrad/src/components/metrics/process_memory.rs`): its only caller is
`#[cfg(target_os = "linux")]`. Per-crate clippy is used for crates we change until Linux CI exists.

## TEST-M1: the child-process failures were a harness bug (2026-12-04)

The 31 `zebra-test::command` and `zebrad::zebrad-tests` macOS failures had one cause: Zebra's test harness kills a
child's process group while keeping the exited leader unreaped, and Darwin returns EPERM (Linux: ESRCH) for a group
whose only members are exited or exiting. TEST-M1 treats that EPERM as "already exited" on macOS only, once the
leader's exit is observable. Full suite after it: 2310 run, 2305 passed, 5 failed (the 4 remaining baseline names,
plus the load-sensitive test below).

## Known macOS flakes outside the Zebra baseline (2026-12-03)

- `infra/zeeder`: `crawl::activation::tests::probe_reports_a_peer_that_hangs_up_as_handshake_closed` fails about
  3 runs in 5 on macOS with `HandshakeFailed` instead of `HandshakeClosed`. It races on whether a peer that accepts
  and immediately drops a connection is seen as a reset or a clean close. The test and the code it exercises are
  upstream zeeder, unchanged by TCASH (TB4 only adds a TCASH arm to `observes_activation`). To confirm on Linux:
  `cd infra/zeeder && for i in 1 2 3 4 5 6 7 8 9 10; do cargo test --release --locked probe_reports_a_peer_that_hangs_up; done`.
  **Confirmed macOS-only:** 10 of 10 runs pass on Linux x86-64 (`verification/t1-linux-results.md`, 2026-12-03).
- `zebrad::zebrad-tests integration::tcash_e2e::tcash_miner_address_must_be_a_tcash_address`: fails occasionally
  on macOS with "Operation not permitted" while reading the child's logs, the same sandbox cause as the baseline's
  `zebra-test::command` failures. It passed 3 of 3 on rerun and passed on Linux. **Fixed by TEST-M1** (20 of 20 passes).
- `zebrad::zebrad-tests integration::regtest::compact_relay::opted_in_nodes_use_compact_blocks_and_ordinary_peers_receive_full_blocks`:
  a 23-second multi-node test, load-sensitive on macOS. It failed once in the full suite after TEST-M1 (when the 31
  previously failing tests started running to completion alongside it) and passed 3 of 3 alone. Rerun it alone
  before treating it as a regression.
- `zebrad::zebrad-tests integration::tcash_e2e::tcash_regtest_end_to_end`: load-sensitive on macOS in the same way. It
  failed once in a full suite run ("Zebra's state is empty" while a template was being built, 2026-12-04, with three
  other builds running) and passed 2 of 2 alone. Rerun it alone before treating it as a regression.
