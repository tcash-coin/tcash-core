# TCASH

TCASH is a privacy chain forked from Zcash. It runs the Zebra node and librustzcash, with its own
networks, launched from a fresh genesis block: it inherits no Zcash state or balances.

- **Shielded by default.** TCASH's shielded pool is **Ironwood** (Halo 2 proofs, no trusted setup).
- **Post-quantum transparent addresses** (`tcpq…`, SLH-DSA signatures, "PQ3") are **live on the
  Testnet**. Hybrid post-quantum note encryption is planned ([docs/plans/PLAN-PQ.md](docs/plans/PLAN-PQ.md)).
- **Fair launch:** Equihash (200, 9) proof of work with a TCASH personalization, about 2.0833 TCSH
  per 25-second block, a 21M cap, no premine and no dev fund.
- **Ticker: TCSH** (1 TCSH = 100,000,000 zatoshis).

> **Status: Testnet only.** Mainnet has not launched. **Testnet coins have no value, and the Testnet
> may be reset.**

## Quick start

**From a release** (Linux x86-64, and macOS on Apple Silicon). Download the archive for your
platform, `SHA256SUMS` and `SHA256SUMS.minisig` from the
[releases page](https://github.com/tcash-coin/tcash-core/releases), check the signature and checksum as
the release notes describe, then, from the unpacked directory:

```sh
./tcash init --network testnet
./tcash install --url ..         # checks the signature again and installs into ~/.tcash/bin
export PATH="$HOME/.tcash/bin:$PATH"
tcash wallet backup --show       # write the recovery phrase down on paper
tcash wallet backup --confirm
tcash node start
tcash mine start
```

`tcash` installs the verified binaries, runs the node and wallet in the background, backs up the
wallet's recovery phrase and mines on the CPU, all under `~/.tcash/`. The macOS build is not signed
by Apple: see `README-binaries-macos.txt` in the archive. Windows: use WSL 2 or Docker.

**Updates.** `tcash` checks for a newer signed release when it starts, at most once a day, and tells
you to run `tcash update`; it never installs or restarts anything on its own. The check contacts
GitHub Releases, which sees your IP address. Turn it off with `update_check = false` in
`~/.tcash/config.toml` or `TCASH_NO_UPDATE_CHECK=1`.

**AI agents and scripts:** follow [cli/AGENTS.md](cli/AGENTS.md), tested steps from nothing to mining
with the expected `--json` output, and [cli/SCHEMA.md](cli/SCHEMA.md) (JSON schema, exit codes).

**Docker** (Windows, macOS, Linux; x86-64 and arm64): one line runs a Testnet node that syncs and
mines to your address.

```sh
docker run -d --name tcash-node --restart unless-stopped -v tcash-data:/data -e MINER_ADDRESS=<your tcpqtest1... address> ghcr.io/tcash-coin/tcash-node:testnet
```

Leave out `-e MINER_ADDRESS=...` to run a node that doesn't mine. No address yet? Create one offline
with `docker run --rm --network none ghcr.io/tcash-coin/tcash-node:testnet tcash-keygen new --network testnet --print-seed`,
and keep the seed phrase private. More in [docker/tcash-node/README.md](docker/tcash-node/README.md).

**Mining.** The release mines on the CPU (solo through your own node, or through a pool). GPU miners
will connect through the standard pool protocol (stratum); a list of tested GPU miners and pool
details will be published later. See [docs/tcash/mining.md](docs/tcash/mining.md).

**Public Testnet services:** explorer <https://explorer.tcash.one/testnet>, faucet
<https://faucet.tcash.one>, bridge <https://bridge.tcash.one> (Testnet TCSH to and from ERC-20 tokens
on Sepolia and Base Sepolia; its source is in a separate repository), DNS seeder
`testnet.seeder.tcash.one` (zebrad's default on TCASH Testnet).

## Build from source

```sh
tools/build-local.sh             # into target/tcash-local; or: tools/build-local.sh DIR
```

This builds everything a release ships, with the release's features: `zebrad` (with the internal
miner), `tcash-wallet` and `tcash-wallet-zebra`, `tcash-keygen` and `tcash`. You need Rust through
rustup (each workspace's `rust-toolchain.toml` picks its version), a C/C++ compiler with clang
(Xcode's command line tools on macOS; `build-essential clang pkg-config protobuf-compiler` on
Debian or Ubuntu) and `protoc`. A clean build takes 20 to 60 minutes and about 25 GB of disk. Then
`target/tcash-local/tcash install --from-dir target/tcash-local` (see [cli/AGENTS.md](cli/AGENTS.md)).

Reproducible release builds (Linux x86-64 in a container, macOS Apple Silicon natively):
[release/RELEASING.md](release/RELEASING.md). Running the test suites:
[docs/tcash/linux-verification.md](docs/tcash/linux-verification.md) and [CLAUDE.md](CLAUDE.md)
("Testing").

## Documentation

| Doc | What it covers |
|---|---|
| [PLAN.md](PLAN.md) | Design decisions, identity values (ports, prefixes, magic bytes), invariants, change list |
| [CHANGES.md](CHANGES.md) | Every divergence from upstream Zebra, librustzcash, Zallet and Zaino, with reason, consensus impact and tests |
| [PINS.md](PINS.md), [RECON.md](RECON.md) | The exact upstream commits imported; a map of the upstream code and its risks |
| [docs/tcash/operators.md](docs/tcash/operators.md) | Running a node or miner: configuration, firewall, systemd, peer-address hygiene |
| [docs/tcash/mining.md](docs/tcash/mining.md), [docs/tcash/pool.md](docs/tcash/pool.md) | Solo and pool mining; the reference pool |
| [docs/tcash/emergency-recovery-plan.md](docs/tcash/emergency-recovery-plan.md) | What happens if elliptic-curve cryptography is broken |
| [docs/plans/](docs/plans/) | Design plans: post-quantum (PQ, PQ3 spec), wallets, onboarding, explorer, desktop GUI |
| [docs/audits/](docs/audits/) | Independent audit reports and how each finding was handled (`FA-*` and `FB-*` in CHANGES.md; later audits' findings are recorded there as `FC-*`) |
| [tools/tcash-keygen/README.md](tools/tcash-keygen/README.md) | Offline key and address tool |
| [infra/](infra/) | DNS seeder (`zeeder`), block explorer, faucet, network stats, miner (`nheqminer`) and pool |
| [verification/](verification/), [baseline/](baseline/) | Recorded Linux test runs and the expected-failure baselines |
| [CLAUDE.md](CLAUDE.md) | How the project works with AI coding agents (rules, testing, layout) |

Records of changes to inherited Zcash code use Zcash's names for its pools; TCASH's shielded pool is Ironwood.

## Repository layout

| Path | Contents |
|---|---|
| `zebra/` | Zebra (the node), with TCASH's changes |
| `librustzcash/` | librustzcash, with TCASH's changes; Zebra builds every librustzcash crate from here |
| `wallet/` | Zallet, shipped as `tcash-wallet` |
| `zaino/` | Zaino, the light-wallet indexer, shipped as `tcash-indexer` |
| `cli/` | The `tcash` command and its core library `tcash-core` |
| `tools/` | `tcash-keygen`, test tools, regtest end-to-end scripts, supply-chain guards |
| `infra/` | Seeder, explorer, faucet, stats, miner and pool |
| `release/`, `docker/` | Reproducible release builds and the `tcash-node` image |

This repository was published from a cleaned snapshot. Commit hashes and tags cited in `CHANGES.md`,
`PLAN.md` and `verification/` refer to the project's pre-publication history.

## Licences

TCASH's own code (`cli/`, `tools/`, `infra/explorer`, `infra/faucet`, `infra/stats` and the TCASH
changes throughout) is dual-licensed under the [MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE)
licence, at your option. Imported projects keep their own licences and notices:

| Path | Licence |
|---|---|
| `zebra/` | MIT or Apache 2.0 (Zcash Foundation; `zebra/LICENSE-*`) |
| `librustzcash/` | MIT or Apache 2.0 (Electric Coin Company and contributors; `librustzcash/LICENSE-*`, `COPYING.md`) |
| `wallet/` | MIT or Apache 2.0 (Electric Coin Company; `wallet/LICENSE-*`) |
| `zaino/` | Apache 2.0 (ZingoLabs; `zaino/LICENSE`) |
| `infra/zeeder/` | MIT or Apache 2.0 (Zcash Foundation) |
| `infra/nheqminer/` | MIT (`LICENSE_MIT`, `nheqminer/COPYING`), except the NVIDIA solver `cuda_djezo/`, **GPL-3.0** (`cuda_djezo/LICENSE`; off by default, shipped only as a separate package) |
| `infra/s-nomp/`, `infra/node-stratum-pool/` | **GPL-2.0** (each `LICENSE`; see [docs/tcash/pool.md](docs/tcash/pool.md)) |
| `infra/equihashverify/` | MIT (`LICENSE`) |

## Security

Please report vulnerabilities privately, not in public issues: use GitHub's private vulnerability
reporting (this repository's **Security** tab, "Report a vulnerability"), or email
**security@tcash.one**. Include the affected component, version or commit, and steps to reproduce.
