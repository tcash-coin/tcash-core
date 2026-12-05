# Onboarding: `tcash` CLI, agent-first setup, GPU mining and GUI clients

Status: **direction approved by the owner (PLAN P41, 2026-12-04)**; open decisions in §7. A critical launch item: anyone,
or anyone's AI agent, should go from nothing to a running node, a backed-up wallet and mining in minutes.

## 1. Goals

- **One front door.** A single `tcash` command installs, configures and runs everything: node, wallet, miner.
- **Agent-first.** An AI agent can set a user up end to end without a human typing commands: every step is
  non-interactive, has machine-readable output, and is safe to repeat.
- **One place for everything:** `~/.tcash/`, the same layout on every OS.
- **GPU mining as easy as CPU mining**, with CPU as the zero-setup fallback.
- **GUI clients** for people who prefer windows to terminals, built on the same core so CLI and GUI never drift apart.
- Safe by default: the seed is backed up before any funds arrive, secrets are never logged, mining pays a private
  (Ironwood) or post-quantum (`tcpq`) address (P39), and mined coins are shielded automatically where P6 requires it.

## 2. The `tcash` CLI

Commands (sketch; exact names settled in the design step):

| Command | What it does |
|---|---|
| `tcash init [--network testnet] [--restore]` | Creates `~/.tcash/`, the config, the wallet and its seed; prints the backup steps; `--restore` from a mnemonic. Refuses to overwrite an existing wallet |
| `tcash install` / `tcash update` | Downloads the signed release binaries for this OS (P32: minisign over `SHA256SUMS`), verifies them, installs into `~/.tcash/bin/` |
| `tcash node start\|stop\|status\|logs` | Runs zebrad as a managed background process (or a system service on request) |
| `tcash wallet address\|balance\|send\|shield\|backup` | Wraps `tcash-wallet`; default receive is Ironwood, transparent default is `tcpq` (P39) |
| `tcash mine start [--cpu N] [--gpu] [--pool URL] [--to ADDRESS]\|stop\|status` | Solo (zebrad's internal miner) or pool (stratum miner); picks CPU or GPU solver; benchmarks; shows hash rate and earnings |
| `tcash doctor` | Checks everything (binaries, disk, ports, sync, peers, clock, wallet backup, GPU drivers) and says what to fix |
| `tcash status` | One-screen summary: sync, peers, balance, mining |

Agent and script requirements: `--json` on every command with a documented schema; `--yes`/non-interactive mode;
stable exit codes; idempotent commands; no prompts when stdin isn't a terminal unless asked; secrets only via files or
the OS keychain, never arguments or logs.

## 3. `~/.tcash/` layout

```
~/.tcash/
  config.toml          one config for node, wallet, miner, network
  bin/                 verified release binaries (zebrad, tcash-wallet, tcash-indexer, miners)
  node/<network>/      zebrad state
  wallet/<network>/    wallet database (seed encrypted; backup state recorded)
  miner/               miner config, benchmarks
  logs/                rotated logs per component
```

`TCASH_HOME` overrides the location. Existing per-tool paths (`~/.tcash-wallet`, zebrad's cache dir) keep working for
people who run the tools directly; `tcash` points them at `~/.tcash/`.

## 4. Built for agents

- `AGENTS.md` in the repo and `/llms.txt` on the website: the exact, tested steps from zero to mining, with expected
  outputs.
- Optional MCP server (`tcash mcp`): exposes status, wallet address and balance, start/stop mining, and doctor as tools,
  with spending gated behind explicit user confirmation.
- CI-style tests run the agent path end to end on Regtest (and on Testnet before releases).

## 5. Mining

- **CPU:** zebrad's internal miner for solo, or the CPU solvers in `tcash-nheqminer` against a pool. Works everywhere,
  zero setup.
- **GPU:** the deciding factor for real hash rate. Today the only open-source GPU solver we have is NVIDIA-only (CUDA,
  `djezo` in nheqminer, GPL, off by default per FA-18); there is no open-source AMD solver for Equihash (200,9) that we've
  verified; closed-source GPU miners (lolMiner, miniZ, GMiner) may support a custom personalization but this is
  unconfirmed for (200,9) with `TcashPoW`. See §7 Q1.
- **Pools vs solo:** `tcash mine` supports both; the TCASH pool (TB14) is the default pool once deployed.
- Earnings: mined coins to an Ironwood address by default (private), or `tcpq`; `tcash` shields transparent coinbase
  automatically (P6).

## 6. GUI clients

- A desktop app (Windows, macOS, Linux) for node, wallet and mining, built on a shared Rust core library
  (`tcash-core`) that the CLI also uses; candidate toolkit: Tauri (Rust core, web UI in the website's design language).
- Same `~/.tcash/` data, so a user can switch between CLI and GUI freely.
- The mobile light wallet (Phase 6, on `tcash-indexer`) stays a separate track.

## 7. Owner's decisions (2026-12-04)

1. **GPU: ship NVIDIA now, research AMD.** Build and ship the open-source CUDA solver as a separate GPL miner package
   that `tcash mine --gpu` uses; verify closed-source miners' custom-personalization support for (200,9) `TcashPoW`
   and document any that work; research an open-source AMD (OpenCL/Vulkan) solver.
2. **CLI first, GUI right after**, both on `tcash-core`; GUI design can start in parallel with the website team.
3. **The first public Testnet release (P24) ships with the `tcash` CLI.**

## 8. Rough order

1. `tcash-core` + `tcash` CLI (init, install/verify, node, wallet, mine CPU, doctor, `--json`), `~/.tcash/`, AGENTS.md;
   tested on Regtest and Testnet; Linux, macOS, Windows builds.
2. GPU mining per Q1.
3. Desktop GUI on `tcash-core`.
4. MCP server; website `/llms.txt` and an "agent quick start" page.

## 9. Step 1 done; design decisions for the next CLI steps (reviewer, 2026-12-04)

Step 1 (`cli/`: `tcash-core` + `tcash`; CHANGES CLI1-1..7) is on `main`. Settled for the next steps:
1. `tcash-wallet` gains `--phrase-file` for mnemonic import, so a recovery phrase never appears in argv.
2. `tcash mine start --cpu N` kept a one-thread warning until TB19; since TB19 (and CLI3) solo mining runs N threads; GPU mining
   come with the pool/GPU step (`tcash-nheqminer`).
3. `tcash` ships in the release archive (P24/P32).
4. `--yes` does **not** answer the seed-backup confirmation; an agent must pass an explicit `--backup-confirmed`,
   stating that the user has stored the seed. **Since PLAN P58 (owner, 2026-12-05) there is no backup gate on any
   network:** `tcash init` creates a wallet that is usable at once (addresses and mining work straight away), says
   where it is (`~/.tcash/wallet/<network>/`) and how to view the phrase any time (`tcash wallet backup --show`, on
   the person's own terminal only, never in JSON); `status`, `mine start` and `doctor` keep reminding (and
   `backup_confirmed` in their JSON) until the backup is confirmed. The rules for agents are unchanged: an agent
   never asks for, prints or stores the phrase.
5. Seed passphrase via the OS keychain later, with the GUI.
6. Spending mined coinbase waits 100 confirmations (PLAN P42); `tcash` shows such coins as immature.
Linux and live-Testnet validation of step 1: Linux test machine task T22.
