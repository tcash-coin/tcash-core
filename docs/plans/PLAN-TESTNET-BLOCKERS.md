# TCASH Phase 6 testnet blockers: scoping plan

Status: **DRAFT for approval** (2026-12-03). Research and planning only: no code or files were changed in any repository.
Inputs: `PLAN.md` §1, §3.1, §5, §6; CHANGES.md Z2, Z4, Z7, Z8, Z10, Z11 (and L1);
`docs/tcash/mining.md`; the Zebra tree at `zebra/` (v7.2.0 base).
Scope: the four ★ items in PLAN §3.1 that must exist before the **Phase 5 public testnet**: (1) miner and pool/stratum
path, (2) DNS seeders, (3) faucet, (4) block explorer.

Legend: **[verified]** = checked in source or on the repo/API today; **[unverified]** = from docs, search results or
memory, needs a hands-on check; effort is in engineer-days for one developer working with Claude, and is rough.

---

## 0. Summary

| Item | Recommendation | Effort | Hard dependency |
|---|---|---|---|
| 1a. Miner | Fork **ZcashFoundation/nheqminer** (MIT, active) and add a `TcashPoW` personalization switch to its 4 solvers. In parallel, test whether closed-source **lolMiner `--pers`** works for 200,9 | 4–6 d | L1/Z4 (done); x86-64 CI for the native hash path |
| 1b. Pool / stratum | Fork **ZcashFoundation/s-nomp `zebra-mining`** + its `node-stratum-pool`. Personalization is already a coin-config parameter there. Launch with payouts **off** (block rewards go to the pool node's `miner_address`), turn on Zallet payouts after Phase 4 | 4–6 d (+3–5 d payouts) | Zebra RPC (done); Zallet fork (Phase 4) for payouts only |
| 2. DNS seeders | Fork **ZcashFoundation/zeeder** (MIT/Apache-2.0, ZF's production seeder). It uses exactly our crate versions (zebra-network 17.0.0, zebra-chain 16.1.0), so it builds against our fork with a `[patch]`; add a TCASH Testnet zone. Plus a small Zebra change: default TCASH seed hostnames | 4–6 d code + 1–2 d ops | A domain; ≥3 public TCASH Testnet nodes |
| 3. Faucet | Small service (Rust or TS) over the **Zallet fork's** RPC, paying from an Ironwood account to `tcutest…` UAs and `Tm…` addresses, with captcha + per-IP/per-address limits. Until Zallet is ready: a manual "ask in chat" faucet run with the L5 test harness | 5–8 d | **Zallet fork (Phase 4)**; P6 means every coin must pass through Ironwood first |
| 4. Block explorer | **Spike ZecBlock (ex-CipherScan)** (MIT, active, already NU6.3/Ironwood-aware, indexes Zebra directly, **no Zaino needed**). Fallback: a minimal read-only explorer over Zebra RPC | 2 d spike, then 8–15 d (fallback 7–10 d) | Zebra `indexer` feature / RPC only; **not** Zaino |

**Critical path:** release binaries/Docker (Z11 follow-up) → 3 public bootstrap nodes → seeders → miner + pool → explorer
→ Zallet fork (Phase 4) → faucet. The **Zallet fork is the long pole**: it gates the faucet and pool payouts. The explorer
and seeders do **not** depend on Zaino or Zallet, which removes Zaino from the testnet critical path.

---

## 1. Mining: miner and pool/stratum path

### 1.1 Facts that shape the choice

- TCASH PoW is Equihash (200,9) with BLAKE2b personalization `"TcashPoW"‖n‖k` (D3, Z4). The personalization changes the
  BLAKE2b initial state, so **any** solver or share validator that hard-codes `ZcashPoW` produces/accepts only invalid
  TCASH work [verified: Z4 tests].
- Zebra builds the whole coinbase inside `getblocktemplate` from `mining.miner_address`; with Z8 the address must be a TCASH
  address with an Orchard (Ironwood) or transparent receiver, and Z12 sets the TCASH branch ID. **A pool that uses Zebra's
  coinbase needs no TCASH coinbase logic.** Pools that build their own coinbase (Miningcore, old NOMP) would need TCASH
  v5/v6 coinbase, branch ID and no-funding-stream logic, so avoid them [verified for Zebra; Miningcore below].
- ZIP 301 (Zcash stratum, Active, MIT) carries header fields, nonce split and solution only. **No personalization or
  (n,k) field is in the protocol**: miner and pool must both be configured for `TcashPoW` out of band.
  https://zips.z.cash/zip-0301
- A miner or pool with the wrong personalization looks connected while every share is rejected
  (https://mr04.miningrigrentals.com/helpcenter/Rig-Setup/94). Acceptance tests must check accepted shares and blocks, not
  just connections.
- Zebra's no-peer solo mining (Z10) only applies to the internal miner on TCASH Testnet; a pool node on the public testnet
  needs at least one synced peer, as upstream.

### 1.2 Miner options

| Option | Licence / source | Maturity, maintenance | TCASH change needed | Verdict |
|---|---|---|---|---|
| **ZcashFoundation/nheqminer** (fork of NiceHash nheqminer, `zebra-mining` work) https://github.com/ZcashFoundation/nheqminer | MIT, open | Upstream NiceHash repo archived 2018; **ZF fork active** (last push 2026-11-09: "mine any Equihash parameters", stratum fix) [verified] | Personalization is a literal in 4 places [verified by grep]: `cpu_tromp/equi.h` (`"ZcashPoW01230123"`), `cuda_djezo/equi_miner.cu` (same), `cpu_generic/cpu_generic.hpp`, and `cpu_xenoncat/asm*/data_blake2b.asm` (a pre-XORed 64-bit constant `0x576f50687361635a` = `"ZcashPoW"`; the n,k word follows). Add a `--pers`/`--tcash` option; for xenoncat, patch the constant (build-time) | **Recommended.** CPU (tromp, xenoncat AVX/AVX2) plus NVIDIA CUDA (djezo, tromp). GPU kernels are 2016–17 era: expect old CUDA toolchain pain and modest speed; no AMD |
| tromp/equihash https://github.com/tromp/equihash | MIT | Reference solvers, last push 2020 [verified] | Same literal; it is the base of nheqminer's `cpu_tromp`/`cuda_tromp` | Use via nheqminer |
| librustzcash `equihash` tromp solver (our L1 fork, used by Zebra's internal miner) | MIT/Apache | Already takes a personalization (L1) [verified] | None for the solver; a stratum client wrapper would be new code | Good for a pure-Rust CPU miner later; single-threaded today, ~2–4 Sol/s per core (Zebra book figure, [unverified] for our build) |
| lolMiner https://github.com/Lolliedieb/lolMiner-releases | Closed source, ~0.7–1% dev fee | Active | README documents `--pers` (required with `--algo` for Equihash) and `--algo EQUI200_9` exists in guides; **whether it accepts a custom personalization for 200_9 is [unverified]** | **Test it** (1 h). If it works, testers get AMD+NVIDIA GPU mining with no code from us. Don't depend on it |
| miniZ | Closed, ~2% fee, no public repo | Active | Has `--pers` and `--par`; 200,9 + custom pers support [unverified] | Test alongside lolMiner |
| GMiner https://github.com/develsoftware/GMinerRelease | Closed, ~2% fee | Active | Has `--pers`, but its release notes list 144_5/125_4/210_9, **not 200_9** (https://dannywillems.github.io/blog/2026/06/02/zcash-mining-zebra-stratum/) | Probably unusable |
| EWBF, Bminer, DSTM | Closed | Abandoned | n/a | No |
| ASICs (Antminer Z15 420 kSol/s, Z15 Pro ~840 kSol/s) | Closed firmware (Bitmain; third-party LuxOS added Z15 Pro support in 2026, https://hashrateindex.com/blog/luxos-zcash-zec-antminer-z15-pro-v2/) | Dominant on Zcash | The coins listed for Z15 (ZEC, ZEN, KMD, ARRR, HUSH) all use `ZcashPoW` (https://pool.kryptex.com/device/asic/bitmain/antminer-z15; Miningcore `coins.json`). **I found no evidence that any Z-series firmware exposes a personalization setting.** Whether the BLAKE2b init state is fixed in silicon or set by the controller is unknown | **Assume ASICs cannot mine TCASH** at launch [unverified]. Precedent: Bitcoin Gold changed parameters and personalization (`BgoldPoW`, 144,5) in 2018 specifically to shut out Z9 ASICs (https://medium.com/@btcgpu/equihash-btg-our-new-pow-algorithm-4f5f8c5062be); it changed (n,k) too, so it isn't proof that personalization alone suffices |

**Launch-hashrate implication.** Without ASICs, TCASH hashrate is CPU (~2–4 Sol/s per core) and GPU (old Zcash-era GPU
figures were hundreds of Sol/s per card [unverified]). One Z15 is ~420,000 Sol/s, so if firmware ever gains a personalization
option, ASICs could arrive overnight with ~1,000× a GPU farm: a difficulty shock and a 51% risk on a small chain. For the
**testnet** this matters little (P5's 2^251−1 limit and the 25 s DAA cope with low hashrate; no min-difficulty rule on TCASH
Testnet, so we must keep baseline miners running or blocks stall). For **mainnet** it is a policy question (§6 Q3).

### 1.3 Pool / stratum options

| Option | Licence | Maturity, maintenance | Works with Zebra GBT/submitblock? | TCASH change needed | Verdict |
|---|---|---|---|---|---|
| **ZcashFoundation/s-nomp, branch `zebra-mining`** https://github.com/ZcashFoundation/s-nomp + pool lib `upbqdn/node-stratum-pool` + native `equihashverify` | **Ambiguous**: GitHub/sidebar says GPL-2.0, `package.json` and README say MIT [verified]. Either is fine for us to fork, but record the GPL-2.0 obligations | Node.js; old codebase, but **ZF actively updated it in Oct–Nov 2026**: NU6.3/Ironwood mining, long-poll adapter, Zallet payouts with shielding tracking [verified commits]. README: "only maintained … for mining with Zebra on testnet". Documented in the Zebra book (https://zebra.zfnd.org/user/mining-testnet-s-nomp.html) | **Yes** (the ZF-documented path); needs `rpc.enable_cookie_auth = false` or cookie support | `node-stratum-pool` already reads `coin.parameters.personalization` (default `ZcashPoW`) for share verification [verified: `lib/algoProperties.js`, `lib/jobManager.js`] → set `"TcashPoW"`, N 200, K 9. Check `equihashverify` honours the argument (looks like it passes through; [unverified]). Coin config: TCASH name/ports/address checks (`Tm…`/`tcutest…`). Payouts: point at the TCASH Zallet fork (Phase 4) | **Recommended** |
| Miningcore https://github.com/oliverw/miningcore | MIT | **Archived 2023-10-20** [verified]; forks exist (blackmennewstyle, also archived) | Builds its own Zcash coinbase (founders/funding-stream fields, Overwinter/Sapling tx versions in `coins.json`) [verified] | Personalization is easy (`solver.args: [200, 9, "TcashPoW"]`), but coinbase logic predates NU5/v5 and knows nothing of Ironwood or the TCASH branch ID | No |
| sovright/mining-infra https://github.com/sovright/mining-infra | MIT OR Apache-2.0 | Rust, Stratum **V2**, active (Nov 2026), no releases, 5 stars [verified]; template provider reads Zebra RPC | Yes (by design) | Uses the `equihash` crate: swap in our L1 crate and call the personalized API. But SV2 needs SV2-speaking miners, which no Equihash miner has [unverified] | Watch; possible mainnet option |
| z-nomp, NOMP, original s-nomp | MIT | Archived/unmaintained (z-nomp archived 2018) [verified] | Pre-NU5 | Large | No |
| YIIMP (tpruvot; Kudaraidee fork active) https://github.com/Kudaraidee/yiimp | No licence file detected by GitHub [verified] | PHP + C stratum, multi-algo | Unknown for Zebra/NU5+ [unverified] | Large | No |
| Our own Rust stratum server (ZIP 301 V1) on top of Zebra GBT + L1 `equihash` | ours | new | yes | all of it (~2–3 weeks) | Only if s-nomp proves unworkable |

Note: search results mention two Zebra-native pools (`wygogogo19/zebra-stratum-pool`, Python, MIT; `zkcodexcoder/zcash-mining-pool`,
Rust) but both repos returned **404** today [verified]; ignore.

### 1.4 Recommendation, effort, ops, acceptance

- **Miner (4–6 d):** fork ZF nheqminer as `tcash-nheqminer`; add a personalization option (default `TcashPoW`, refuse to
  start without an explicit choice if we keep Zcash support); patch the 4 solvers; build Linux x86-64 CPU and CUDA
  binaries in CI; document. Spend 1 h testing lolMiner/miniZ `--pers TcashPoW --algo EQUI200_9` against a TCASH
  regtest/testnet pool and publish what works.
- **Pool (4–6 d, +3–5 d payouts):** fork ZF s-nomp + node-stratum-pool; TCASH coin config with `personalization:
  "TcashPoW"`; run against a TCASH Testnet zebrad. Launch with **payouts disabled** (all rewards to the pool node's Ironwood
  `miner_address`, as the ZF testnet guide does), then wire Zallet payouts when the Zallet fork exists.
- **Ops:** one pool host (pool + zebrad + Redis), 4 vCPU / 8 GB / 100 GB SSD is ample for a testnet [estimate]; public
  stratum port (e.g. 3333) + TLS optional; two always-on baseline miners (CPU boxes or one GPU) so the testnet never stalls.
- **Acceptance:**
  1. nheqminer (each solver built: tromp CPU, xenoncat, CUDA if hardware) finds solutions that Zebra accepts on TCASH
     Testnet and that **fail** on Zcash Testnet (mirror of the Z4 test, run on x86-64 CI, which also covers the
     compile-checked-only native hash path from L1).
  2. A stock (Zcash) nheqminer's shares are **rejected** by the TCASH pool.
  3. Pool end to end: ≥2 miners connected, accepted-share ratio ≥ 99%, ≥ 20 pool-found blocks accepted by an independent
     TCASH node, coinbase pays the configured Ironwood UA, no `submitblock` rejects except stale.
  4. Long-poll: a new tip reaches miners within ~2 s (clean_jobs), and stale-share rate < 2%.
  5. After Phase 4: payouts reach miners' `tcutest…` and `Tm…` addresses; shielding of transparent coinbase works (P6).

---

## 2. DNS seeders

### 2.1 Options

| Option | Licence | Maturity, maintenance | TCASH change needed | Verdict |
|---|---|---|---|---|
| **ZcashFoundation/zeeder** (renamed from dnsseederNG) https://github.com/ZcashFoundation/zeeder | MIT OR Apache-2.0 [verified] | Rust, v1.9.1; **runs ZF's production seeders**, supersedes the CoreDNS seeder; active (push 2026-12-02); hickory-dns, Prometheus, health endpoint, per-IP rate limiting [verified]. Announcement: https://forum.zcashcommunity.com/t/strengthening-the-zcash-network-announcing-a-native-rust-dns-seeder/54366 | Depends on `zebra-network 17.0.0` and `zebra-chain 16.1.0`, **the same versions as our Zebra 7.2.0** [verified], so a `[patch.crates-io]` to our fork builds. Zones are keyed per network (`zones.mainnet`, `zones.testnet`): add `zones.tcash_testnet` (later `tcash_mainnet`) mapped to `Network::new_tcash_testnet()`. Its lints deny wildcard enum arms, so the compiler should list every site. Its "custom Testnet" path (`testnet_parameters`) is **not** usable: our Z2 forbids configured testnets with TCASH magics/names, and a stock build would default to port 18233 | **Recommended** |
| ZcashFoundation/dnsseeder (CoreDNS plugin) https://github.com/ZcashFoundation/dnsseeder | Apache-2.0 | Go; superseded by zeeder | Magic/port/version constants in Go | No |
| zcash/zcash-seeder https://github.com/zcash/zcash-seeder | No licence detected by the GitHub API (derived from sipa's bitcoin-seeder) [verified/unverified] | C++, zcashd-era; pushed 2026-07 | Edit magic, port, protocol version, seeds in source | Fallback only |
| Static peer list only (no seeder) | n/a | n/a | Ship `initial_testnet_peers` hostnames in docs/config | Acceptable for a private beta, not a public testnet |

### 2.2 Zebra-side change (new CHANGES row, small)

`zebra-network/src/config.rs` filters out Zcash's default seeders on TCASH and has **no TCASH defaults** [verified, lines
~59–70, 285–305]. Add `DEFAULT_TCASH_TESTNET_PEERS` (e.g. `testnet.seeder.<domain>:18533`, plus a second operator's
seeder) used when the configured list is the default. Mind the `is_default_initial_peer` filter so TCASH defaults are not
filtered themselves. Policy-only; ~1 d with tests.

### 2.3 Recommendation, effort, ops, acceptance

- **Effort:** zeeder fork 3–4 d; Zebra defaults 1 d; DNS/ops setup 1–2 d.
- **Hosting** (from zeeder `docs/operations.md` [verified]): a static public IP per seeder; **UDP and TCP port 53**
  reachable directly (no CDN, HTTP LB or Cloud Run); A/AAAA records for each nameserver; NS delegation of
  `testnet.seeder.<domain>` to all nameservers; nameserver names must be **outside** the zone they serve; **≥2
  independent seeders in different regions** (one process serves all zones). Small VPS each (1 vCPU / 1–2 GB) [estimate].
  The crawler needs live peers: run **≥3 public TCASH Testnet zebrad nodes** (they double as bootstrap peers).
- **Acceptance:** `dig A testnet.seeder.<domain>` from ≥3 public resolvers returns only TCASH Testnet peers that answer a
  TCASH handshake (magic `b2cfbef0`, port 18533); a fresh zebrad with an empty config syncs from genesis using only the
  defaults; Zcash nodes are never returned (crawler handshake rejects magic `fa1af9bf`); rate limiter drops floods
  (amplification test); killing one seeder doesn't break resolution; Prometheus metrics and health endpoint monitored.

---

## 3. Testnet faucet

### 3.1 TCASH constraints

- **P6:** transparent coinbase must be spent into a shielded pool. So the faucet wallet must build **Ironwood**
  transactions; a transparent-only faucet is impossible unless fed by shielded→transparent sends anyway.
- Fund the faucet by mining (pool node or baseline miners) directly to the faucet's Ironwood UA (`miner_address =
  tcutest…` with an Orchard receiver, Z8).
- Payout targets: `tcutest…`/`tczutest…` UAs (Ironwood receiver) and `Tm…`/`T2…` transparent. Reject Zcash addresses and
  Sapling-only receivers (L2 types already refuse Zcash; check Sapling explicitly).
- Shielded sends take seconds of proving and need note management: batch payouts and keep several notes split.

### 3.2 Options

| Option | Licence | Maturity | Backend | TCASH change | Verdict |
|---|---|---|---|---|---|
| **New small service over the Zallet fork's RPC** (`z_sendmany`-style) | ours | new | Zallet fork (Phase 4) + zebrad | All TCASH logic is in Zallet; the service does captcha, limits, queue | **Recommended** |
| zcash/zfaucet https://github.com/zcash/zfaucet | MIT | Django, last push 2024-12; built on zcashd `zcash-cli` RPCs via pyZcash [verified] | zcashd RPCs | Repoint to Zallet RPCs; addresses; Sapling assumptions | Borrow UI/rate-limit ideas |
| zcashbr/zecfaucet (ex james-katz) https://github.com/zcashbr/zecfaucet | MIT | "Proof of concept", active Dec 2026 [verified] | zingolib wrapper (needs lightwalletd/Zaino) + hCaptcha | zingolib TCASH params + Zaino fork | No (adds Zaino dependency) |
| ZecKit https://github.com/Supercoolkayy/ZecKit | Apache-2.0 | Regtest devnet toolkit; transparent-only faucet [unverified] | Zebra regtest | n/a | Ideas only |
| pk910/PoWFaucet https://github.com/pk910/PoWFaucet | AGPL-3.0 | Mature, EVM-only | EVM | Payout module rewrite | Pattern for proof-of-work abuse protection only |
| Stopgap: manual faucet (request in chat/issue; operator sends with the L5 librustzcash harness) | ours | — | L5 harness | none | Use until Zallet fork works |

### 3.3 Recommendation, effort, ops, acceptance

- **Effort:** 5–8 d after the Zallet fork can send Ironwood on TCASH Testnet.
- **Design:** web form → validate address (TCASH Testnet only) → hCaptcha/Turnstile → limits: e.g. 1 drip per address and
  per IP (/24 for IPv4, /64 for IPv6) per 24 h, small fixed amount (e.g. 10 TCSH, ≪ daily mined supply), global daily cap,
  queue with batched sends; optional GitHub-login tier for larger amounts. Hot-wallet balance capped; refills from the
  miner account. Logs without storing more personal data than IP hashes.
- **Hosting:** one VPS with zebrad + Zallet fork + faucet (4 vCPU / 8 GB / 50 GB [estimate]), behind TLS; can share the
  explorer host if needed, but keep wallet keys off public-facing app processes.
- **Acceptance:** pays a `tcutest…` UA (Ironwood) and a `Tm…` address, both confirmed on the explorer; refuses Zcash `tm…`,
  `utest…`, Sapling-only and mainnet `T1…`/`tcu…` addresses; second request within the window is refused per address
  and per IP; 100 parallel requests don't double-spend or overdraw; faucet survives a reorg (resubmits or marks failed);
  balance alarm fires below threshold.

---

## 4. Block explorer

### 4.1 What a TCASH explorer must handle

Chain names `tcashtest`/`tcash` (not `test`/`main`); address prefixes from PLAN §1.3 (`Tm…`/`T2…`, `tcutest…`, `tctextest`);
**no Sapling or Sprout** pools (hide them, or show 0 and never parse Sapling addresses as valid); **Ironwood** as the live
shielded pool (Orchard pool permanently 0, show it as frozen or hide); **NU7-only** upgrade list (P11) and TCASH branch ID
`0x7B5AA02F`; v5/v6 transactions; **NSM** balance and issuance (D2, ZIP 235/237) rather than funding streams; no dev fund;
25 s blocks and 2.0833 TCSH subsidy; ticker TCSH (P29).

### 4.2 Options

| Option | Licence | Maturity, maintenance | Backend | TCASH change needed | Verdict |
|---|---|---|---|---|---|
| **ZecBlock (formerly CipherScan)** https://github.com/Kenbak/zecblock + indexer https://github.com/Kenbak/cipherscan-rust (now `zecblock-rust`) | MIT (one AGPL file, `server/canary/host.rs`) [verified]. Indexer repo is MIT per GitHub but described as "Private Rust indexer" — **confirm it stays public** | Very active (pushes 2026-12-03), ZCG milestones, runs Zcash mainnet + testnet [verified] | Next.js + Express + PostgreSQL + Redis; Rust indexer reads **Zebra state directly** or via **Zebra JSON-RPC** (`INDEXER_BLOCK_SOURCE=rpc`), live updates via Zebra's gRPC `indexer` feature (present in our zebrad, `--features indexer`) [verified]. **No Zaino, no lightwalletd required** (lightwalletd optional) | Network identity (`NEXT_PUBLIC_NETWORK` gains `tcash-testnet`), address parsing/rendering (likely librustzcash types → point at our fork's TCASH params [unverified]), pool display (drop Sapling/Sprout, Ironwood/NSM), chain names, branch ID, upgrade names; strip NEAR Intents, CipherPay, signals, name service; RocksDB mode is tightly coupled to Zebra's on-disk format (our Z2 appended `NetworkKind` variants and `tcash*` state dirs) → use RPC mode | **Recommended, after a 2-day spike.** Already Ironwood/NU6.3-aware, which is most of the hard part |
| zcash/zcash-explorer (Nighthawk, Elixir/Phoenix) https://github.com/zcash/zcash-explorer (origin https://github.com/nighthawk-apps/zcash-explorer) | Apache-2.0 [verified] | ZCG-funded hosting grant 2025 (https://forum.zcashcommunity.com/t/block-explorer-testnet-infrastructure-2025/51451); repo last push 2025-06 [verified]; still ran zcashd in late 2025 | zcashd-style RPCs; `getaddressdeltas`, `getblockhashes`, `getmempoolinfo` are not in Zebra and were assigned to **Zaino** (https://github.com/ZcashFoundation/zebra/issues/8435) | Zaino fork (Phase 4) **plus** Zaino's Sapling-root hard-fail fixed (RECON §4); Elixir address/pool code (`zcashex`) | No: puts Zaino on the critical path, stale |
| Trezor Blockbook https://github.com/trezor/blockbook | AGPL-3.0 | Very active, Go; has Zcash support historically against zcashd [unverified] | Own index from node RPC | Zebra compatibility and TCASH coin def [unverified]; no shielded data | Possible later for exchanges/wallets; not for testnet |
| hellcatz/lbe-css https://github.com/hellcatz/lbe-css | none | Python, 2023 | RPC | Many | No |
| **Minimal own explorer** over Zebra RPC (`getblock` v2, `getrawtransaction`, `getaddressbalance/txids/utxos`, `getblockchaininfo` value pools, `getrawmempool` — all in Zebra [verified for the address RPCs in `zebra-rpc/src/methods.rs`]) | ours | new | zebrad only (with `indexer` for address RPCs as needed) | Built TCASH-native | **Fallback** (7–10 d) |

### 4.3 Recommendation, effort, ops, acceptance

- **Spike (2 d):** run ZecBlock + indexer in RPC mode against a TCASH Testnet zebrad; list every place that breaks
  (address decode, pool fields, chain name). Go if the fix list is ≤ ~10 d; otherwise build the minimal explorer.
- **Hosting:** one VPS: zebrad (with `indexer`), indexer, PostgreSQL, Redis, API, frontend (self-host Next.js, not Vercel, to
  keep one operator) — 4–6 vCPU / 16 GB / 200 GB SSD for a testnet [estimate; the Zcash explorer grant budgets ~$140–150/month
  for 4 vCPU/16 GB/500 GB on mainnet]. Uptime monitor (Uptime Kuma), disk alarms (that grant's outage was a full disk).
- **Acceptance:** shows blocks from genesis `00e5ba57…85ff` with heights/timestamps matching two independent nodes;
  transparent address page balance equals `getaddressbalance`; Ironwood pool total equals `getblockchaininfo` value pools;
  Sapling/Sprout/Orchard shown as 0 or hidden, never as live; search accepts `Tm…`, `T2…`, `tcutest…`, `tctextest…` and
  rejects Zcash `tm…`/`utest…`; upgrade list shows NU7 with branch ID `7b5aa02f`; follows a 10-block reorg within one
  block interval; mempool view shows a faucet tx before it's mined.

---

## 5. Roadmap to "public testnet ready"

Dependencies outside this plan: Phase 3 complete (Z12 branch ID in), x86-64 CI green (P8), release binaries/Docker built
without `zcash-networks` (Z11, PLAN §3.1), Zallet fork (Phase 4) for faucet and payouts.

| Step | Work | Needs | Effort |
|---|---|---|---|
| T0 | Decide domain, hosting, ASIC stance (§6) | user | — |
| T1 | Release binaries + Docker image for TCASH Testnet (`internal-miner`, `indexer` features available) | Z11 | 2–3 d |
| T2 | 3 public bootstrap zebrad nodes in ≥2 regions; 2 baseline miners (internal miner or nheqminer) | T1 | 1–2 d |
| T3 | tcash-nheqminer (personalization); lolMiner/miniZ check | L1/Z4 | 4–6 d (parallel with T2) |
| T4 | zeeder fork + DNS delegation + Zebra default TCASH seeds (new CHANGES row) | T0, T2 | 4–6 d + 1–2 d ops |
| T5 | s-nomp TCASH pool, payouts off | T2, T3 | 4–6 d |
| T6 | Explorer spike → ZecBlock fork or minimal explorer | T2 | 2 d + 7–15 d |
| T7 | Faucet stopgap (manual, L5 harness) | T2 | 0.5 d |
| T8 | Zallet fork sends Ironwood on TCASH Testnet (Phase 4) | Phase 4 | (Phase 4) |
| T9 | Faucet service; pool payouts | T8 | 5–8 d + 3–5 d |
| T10 | Docs (node, miner, pool, faucet, explorer pages); status/monitoring dashboard; 72-hour soak with all services | all | 3–5 d |

**Gate "public testnet ready":** every §1–§4 acceptance test passes; a 72-hour soak with ≥3 nodes, ≥2 seeders, pool + 2
independent miners, explorer and faucet shows no stalls > 10 min, no divergence between nodes, and all services monitored.
Total for T1–T10 excluding Phase 4: roughly **6–9 engineer-weeks**, of which ~3–4 weeks can run in parallel.
Option to go public in two stages: **Stage A** after T7 (nodes, seeders, miner, pool, explorer, manual faucet), **Stage B**
after T9.

---

## 6a. User decisions (2026-12-03)

| # | Question | Decision |
|---|---|---|
| 1 | Hosting | Decided by the team. Guidance for anyone running TCASH services: `docs/tcash/operators.md` |
| 2 | Domain | **A new dedicated TCASH domain** (the user registers it) |
| 3 | ASICs on Mainnet | **Decide before Mainnet**, using testnet data; document the personalization publicly |
| 4–10 | GPU miner, explorer, faucet payouts, faucet abuse protection, pool at launch, seeder operators, staging | **The recommended option (a)** for each |

## 6. QUESTIONS FOR THE USER

1. **Hosting.** (a) **Recommended:** a low-cost VPS provider, 5–6 small/medium machines in 2 regions; (b) a large
   cloud provider (easier IAM, higher cost); (c) self-hosted hardware.
2. **Domain.** (a) **Recommended:** a dedicated TCASH domain you register (seeders at `testnet.seeder.<domain>`,
   explorer `testnet.explorer.<domain>`, faucet `faucet.testnet.<domain>`); (b) subdomains of a domain you already own;
   (c) no seeders yet, static peer list only (private beta).
3. **ASICs on mainnet.** (a) **Recommended:** decide before mainnet; testnet is CPU/GPU only, and we document the
   personalization publicly so vendors *could* add it; (b) actively welcome ASICs (contact Bitmain/LuxOS before launch so
   hashrate is high from day 1, accepting centralisation); (c) resist ASICs (a different (n,k) or algorithm: a new consensus
   change, out of this plan's scope).
4. **GPU miner.** (a) **Recommended:** fork ZF nheqminer and also publish tested lolMiner/miniZ flags if they work;
   (b) also write a pure-Rust multi-threaded miner on our L1 crate (+1–2 weeks); (c) rely only on closed-source miners.
5. **Explorer.** (a) **Recommended:** 2-day ZecBlock spike, fallback minimal RPC explorer; (b) minimal own explorer from
   the start; (c) Nighthawk/zcash-explorer via the Zaino fork (waits for Phase 4).
6. **Faucet payouts.** (a) **Recommended:** both Ironwood UAs and transparent `Tm…`; (b) Ironwood only (simpler, more
   private); (c) transparent only (not possible without shielded sends anyway, P6).
7. **Faucet abuse protection.** (a) **Recommended:** captcha + per-IP and per-address daily limits + global cap;
   (b) GitHub login required; (c) proof-of-work in the browser (PoWFaucet-style).
8. **Pool at launch.** (a) **Recommended:** we run one reference pool, payouts off until the Zallet fork, then on;
   (b) no pool for testnet, solo mining only; (c) full payouts at launch (blocks the testnet on Phase 4).
9. **Seeder operators.** (a) **Recommended:** we run 2 seeders now, invite 1–2 community operators before mainnet;
   (b) we run all seeders indefinitely; (c) community only.
10. **Staging.** (a) **Recommended:** Stage A public testnet without the automated faucet, Stage B once Zallet works;
    (b) wait for everything (Phase 4 on the critical path).

---

## 7. Risks

| Risk | Impact | Mitigation |
|---|---|---|
| Zallet fork slips (beta upstream, breaking releases; RECON §4) | Faucet and pool payouts late | Staged launch (§5); manual faucet; payouts off |
| x86-64 native Equihash hash path is compile-checked only (L1) | Pool/miner shares invalid or mismatched on x86 | Run L1/Z4 tests on x86-64 CI (P8) before T3/T5; acceptance test 1 in §1.4 |
| Silent personalization mismatch (miner connects, shares rejected) | Wasted tester effort, support load | Pool logs and refuses with a clear error after N invalid shares; docs list exact flags |
| Sudden ASIC hashrate if a firmware gains a personalization option [unverified possibility] | Difficulty shock, 51% risk on mainnet | Q3 decision; monitor network hashrate; this is mainnet policy |
| Testnet stalls when hashrate leaves (no min-difficulty rule on TCASH Testnet, Z2) | Testnet unusable for hours | 2 always-on baseline miners; alert on block gap > 5 min |
| s-nomp is old Node.js with native modules (`bignum`, `equihashverify`) | Build pain on modern Node | Pin Node and Docker image; fallback: own Rust stratum (~2–3 weeks) |
| s-nomp licence ambiguity (GPL-2.0 vs MIT) | Licence compliance | Treat as GPL-2.0: publish our fork's source |
| Old CUDA kernels (djezo/tromp) don't build on current toolkits | No open-source GPU miner | lolMiner/miniZ if `--pers` works; CPU-only is acceptable for a testnet |
| ZecBlock is single-maintainer and product-heavy; indexer described as "private" | Fork drifts or source disappears | Fork and pin now; RPC mode only; fallback minimal explorer |
| zeeder tracks upstream Zebra crate versions | Fork breaks when we rebase Zebra | Rebase zeeder with each Zebra merge; seeder CI builds against our `zebra/` path |
| DNS seeder abused for amplification | Abuse complaints, host suspension | zeeder per-IP rate limits; monitor; provider that permits authoritative DNS |
| Faucet drained by sybils | Testers can't get coins | Limits + captcha + daily cap; refill from miners; testnet coins have no value (consider a testnet reset policy) |
| Centralisation: we run every service | Single point of failure; doesn't test decentralised ops | Q9: invite community operators before mainnet |
| Unverified claims in this plan (lolMiner/miniZ custom pers, ASIC firmware, Blockbook/Zebra, equihashverify arg pass-through, effort numbers) | Mis-scoping | Each has a short spike before commitment |

## Sources

ZIP 301 https://zips.z.cash/zip-0301 · Zebra mining docs https://zebra.zfnd.org/user/mining.html and
https://zebra.zfnd.org/user/mining-testnet-s-nomp.html · Zebra GBT coinbase cache PR https://github.com/ZcashFoundation/zebra/pull/10847 ·
Mining-stack survey https://dannywillems.github.io/blog/2026/06/02/zcash-mining-zebra-stratum/ ·
ZF nheqminer https://github.com/ZcashFoundation/nheqminer · NiceHash nheqminer https://github.com/nicehash/nheqminer ·
tromp https://github.com/tromp/equihash · lolMiner https://github.com/Lolliedieb/lolMiner-releases ·
GMiner https://github.com/develsoftware/GMinerRelease · ZF s-nomp https://github.com/ZcashFoundation/s-nomp ·
node-stratum-pool https://github.com/upbqdn/node-stratum-pool · Miningcore https://github.com/oliverw/miningcore (coins.json) ·
sovright https://github.com/sovright/mining-infra · YIIMP https://github.com/Kudaraidee/yiimp ·
Z15 https://pool.kryptex.com/device/asic/bitmain/antminer-z15 · LuxOS https://hashrateindex.com/blog/luxos-zcash-zec-antminer-z15-pro-v2/ ·
BTG https://medium.com/@btcgpu/equihash-btg-our-new-pow-algorithm-4f5f8c5062be ·
zeeder https://github.com/ZcashFoundation/zeeder · ZF seeder announcement https://forum.zcashcommunity.com/t/strengthening-the-zcash-network-announcing-a-native-rust-dns-seeder/54366 ·
dnsseeder https://github.com/ZcashFoundation/dnsseeder · zcash-seeder https://github.com/zcash/zcash-seeder ·
zfaucet https://github.com/zcash/zfaucet · zecfaucet https://github.com/zcashbr/zecfaucet · ZecKit https://github.com/Supercoolkayy/ZecKit ·
PoWFaucet https://github.com/pk910/PoWFaucet · ZecBlock https://github.com/Kenbak/zecblock · indexer https://github.com/Kenbak/cipherscan-rust ·
zcash-explorer https://github.com/zcash/zcash-explorer · Zebra explorer RPC epic https://github.com/ZcashFoundation/zebra/issues/8435 ·
explorer grant https://forum.zcashcommunity.com/t/block-explorer-testnet-infrastructure-2025/51451 ·
Blockbook https://github.com/trezor/blockbook · Zaino https://github.com/zingolabs/zaino · Zallet https://github.com/zcash/zallet
