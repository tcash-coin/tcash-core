# TCASH: guide for contributors and AI coding agents

TCASH is a privacy chain forked from Zcash: the Zebra node (`zebra/`), librustzcash (`librustzcash/`), the Zallet
wallet (`wallet/`, shipped as `tcash-wallet`) and the Zaino indexer (`zaino/`, shipped as `tcash-indexer`), plus
TCASH's own CLI, tools and services. Read this file, then `PLAN.md` (design decisions and invariants) and
`CHANGES.md` (every divergence from upstream). The per-project `zebra/CLAUDE.md` and `librustzcash/CLAUDE.md` cover
code conventions. Ignore their upstream PR, contribution-gate and changelog-fragment rules: TCASH changes are not
upstreamed, and `CHANGES.md` is the changelog.

## Rules for every change

1. **Consensus and economic parameters are not changed without an explicit decision** recorded in `PLAN.md`. If a
   change needs one, stop and ask in the issue or pull request.
2. **Don't remove code only because it looks unused.** Prove it is unreachable on TCASH networks first.
3. **Never disable or weaken an existing consensus check silently.** Call it out, and list it under "Weakened
   checks" in `CHANGES.md`.
4. **One change per commit**, with its tests in the same commit and a row in `CHANGES.md` (id, area, files, reason,
   consensus impact, tests and exact results). Mark minting-critical changes **[MINT]** (value balance, coinbase,
   proof verification, nullifiers, the turnstile, the sighash) and state the invariant they preserve (`PLAN.md` §4).
5. **Zcash networks keep upstream behaviour.** Every TCASH-only behaviour is an explicit `match` arm. No
   `if let Testnet .. else <Mainnet value>` or `!= Mainnet` fallthroughs (see `changes/Z2-network-sites.md`).
6. Keep the build green and the tests passing at every commit.
7. Don't commit a stray `proptest-regressions/` directory: check `git status --short` before each commit.
8. User-facing text (docs, CLI output, release notes) uses TCASH's names: the shielded pool is **Ironwood**, not
   Zcash's legacy pool names (`tools/check-no-legacy-pool-names.sh`). Engineering records of changes to inherited
   Zcash code keep Zcash's names.

Report results plainly: say what failed and what was skipped, and never claim "tests pass" for a narrower run than
the phrase implies.

## Testing

- **Full Zebra suite (the merge gate):**
  `cd zebra && NEXTEST_TEST_THREADS=$((2*$(nproc))) cargo nextest run --profile ci --locked --release --features default-release-binaries,zcash-networks --run-ignored=all --no-fail-fast`
  - On **Linux x86-64**, where the suite is authoritative, expect **0 failures**.
  - On **macOS**, the failing set must equal `baseline/zebra-v7.2.0-macos-known-failures.txt` (`baseline/README.md`
    lists known load-sensitive tests to rerun alone). Compare against that file in the repository.
- **librustzcash:** `cd librustzcash && cargo test --workspace --all-features`; plus
  `cargo test --release -p equihash --all-features` (exercises the x86-64 native path on Linux).
- **Release-style zebrad** (TCASH networks only, no `zcash-networks`): expected failures are listed in
  `baseline/zebrad-without-zcash-networks-expected-failures.txt`.
- **CLI:** `cd cli && cargo test --release --locked`; Regtest end-to-end: `tools/tcash-cli-regtest-e2e.sh`.
- **Solver and miner** (`internal-miner` feature): `docs/tcash/linux-verification.md` steps 6–7.
- `tools/check-librustzcash-from-repo.sh` must pass: Zebra builds every librustzcash crate from `librustzcash/`.
- Full Linux procedure, including Arch: `docs/tcash/linux-verification.md`.
- macOS: put rustup's binaries on PATH (Homebrew rustup: `export PATH=/opt/homebrew/opt/rustup/bin:$PATH`).
  Workspace clippy fails upstream on macOS (`cgroup_limit`), so use per-crate clippy with `-D warnings`, and
  `-A dead_code` for zebrad.

## Where things are

| What | Where |
|---|---|
| Decisions, identity values, invariants, change list | `PLAN.md` |
| Every divergence from upstream | `CHANGES.md` |
| Upstream pins; upstream code map | `PINS.md`; `RECON.md` |
| Design plans (post-quantum, wallets, onboarding, explorer, GUI) | `docs/plans/` |
| Audit reports | `docs/audits/` |
| Running nodes and miners | `docs/tcash/operators.md` |
| Mining, pool, key tool | `docs/tcash/mining.md`, `docs/tcash/pool.md` (s-nomp in `infra/s-nomp`), `tools/tcash-keygen/README.md` |
| The `tcash` CLI (agent-first) | `cli/` (`AGENTS.md`, `SCHEMA.md`) |
| Release build, checklist, signing, notes template | `release/` (`RELEASING.md`) |
| `tcash-node` Docker image | `docker/tcash-node/` |
| Seeder, explorer backend (`API.md`), faucet, stats, miner, pool | `infra/` |
| Test baselines; recorded Linux runs | `baseline/`; `verification/` |

Commit hashes and tags cited in `CHANGES.md`, `PLAN.md` and `verification/` refer to the project's pre-publication
history, which is not in this repository.

## Security

Report vulnerabilities privately: GitHub's private vulnerability reporting (this repository's **Security** tab), or
**security@tcash.one**. Never put keys, seeds, cookies or passwords in commits, issues or logs.
