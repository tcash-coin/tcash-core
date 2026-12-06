# TCASH Phase 2 Plan

Status: **APPROVED 2026-12-02** (P1–P5, identity values, Phase 3 go-ahead).
Inputs: [RECON.md](RECON.md) (map and risks), [PINS.md](PINS.md) (upstream commits).

---

## 1. Design as decided

### 1.1 Your decisions (2026-12-02)

| # | Decision | Source |
|---|---|---|
| D1 | NU ceiling **NU7**. Every NU through NU7 is active at height 1. The live shielded pool is **Ironwood** (Orchard protocol, V3 circuit) | Owner |
| D2 | Emissions as NU7-at-height-1 implies: ~2.0833 TCASH per 25 s block, halving every 5,040,000 blocks (~4 years), 21M cap, no slow start. NU7 fee rules unchanged: 60% of fees go to the NSM (ZIP 235), with NSM reissuance per ZIP 237 | Owner |
| D3 | PoW: **Equihash (200,9) with a TCASH personalization** (`"TcashPoW"`) | Owner |
| D4 | Privacy model: **Zcash's model, including transparent.** Pools are transparent + Ironwood. **No Sprout, no Sapling.** No new privacy features | Owner |
| D5 | No dev fund, funding streams or lockbox | your brief's default |
| D6 | Identity values chosen by me (§1.3) | Owner |
| D7 | No shielded coinbase maturity. This matches Zcash: ZIP 213 limits coinbase maturity to transparent outputs only | ZIP 213, Zebra behaviour |

### 1.2 Consensus proposals

| # | Decision | Status | Why |
|---|---|---|---|
| **P1** | **Coinbase follows Zcash:** the miner may pay to transparent or Ironwood. `getblocktemplate` defaults to Ironwood when given a UA with a shielded receiver | **Approved** | No new consensus rule, no divergence |
| **P2** | **One unique TCASH consensus branch ID**, used for TCASH's NU7. It's added as a new `BranchId` variant with NU7's semantics; Zcash's IDs are untouched. New rule: on TCASH networks every v5/v6 tx must carry the TCASH branch ID, and Zcash's NU7 ID is rejected | **Approved** | Because TCASH is added alongside Zcash (P3) and every NU is at height 1, only one ID is needed and no upstream test breaks. A TCASH tx is self-identifying, and Zcash-only signers (hardware wallet apps) fail cleanly. Replay is already impossible with a fresh genesis, so this is identity and defence in depth. It touches the sighash path, so it's [MINT] |
| **P3** | **Add TCASH as new networks alongside Zcash**, instead of overwriting Zcash's constants. Zcash networks stay compiled **only as test fixtures**; the shipped `zebrad` refuses to start on a Zcash network (change Z11) | **Approved** | Keeps upstream's consensus regression tests (which use real Zcash blocks) valid for the code we inherit unmodified, and keeps upstream security-fix tests runnable after merges. ~89 match-arm lines. An unpatched crate fails to compile instead of silently emitting Zcash addresses |
| **P4** | **Orchard pool rules stay as upstream NU7 has them** (no new rule; invariant test only) | **Approved** | The pool is provably always 0 |
| **P5** | **PoW limit 2^251−1** for TCASH mainnet at launch | **Approved** | Zcash Mainnet's 2^243−1 could stall a low-hashrate launch. Difficulty adjusts up within about an hour at 25 s blocks |
| **P6** | **Transparent coinbase must be spent into a shielded pool** (Zcash Mainnet's rule; `should_allow_unshielded_coinbase_spends = false` on every TCASH network) | **Approved 2026-12-03** | Follows P1 and D4; mined coins pass through Ironwood before reaching transparent addresses |
| **P7** | **End-of-support halt on TCASH Mainnet:** nodes halt **16 weeks** of TCASH blocks (112 days, ≈387,072 blocks at 25 s) after their release height, with warnings for the last **14 days**. The release height is 0 until TCASH Mainnet launches, then updated each release. TCASH Testnet and Regtest never halt. Built in Z11 | **Approved 2026-12-03, corrected the same day** | Keeps the network on current software. Correction: Zebra 7.2.0's own window is 16 days (warning 4 days), not the 16 weeks first described; the user chose 16 weeks and 14 days for TCASH |
| **P8** | **CI:** GitHub Actions workflow running the full Zebra and librustzcash suites on Linux x86-64, **manual trigger only** (`workflow_dispatch`) | **Approved 2026-12-03** | Covers the x86-only PoW path and Linux-only tests without spending minutes on every push |
| **P9** | **First halving at height 5,039,995** (5 blocks early), from Zebra's unmodified halving formula with genesis as a pre-Blossom block; later halvings every 5,040,000 blocks | **Approved 2026-12-03** | No TCASH-only code in the minting path; pinned by Z3 tests |
| **P10** | **ZIP 237 NSM reissuance kept as in Zcash NU7**: from height 17,927,269 the block subsidy reissues from the NSM balance; total issuance stays ≤ 21M | **Approved 2026-12-03** | Part of NU7's rules (D2); pinned by Z3 tests |
| **P11** | **`getblockchaininfo.upgrades` on TCASH lists only NU7** (with the TCASH branch ID), not the earlier Zcash upgrades that also activate at height 1 | **Approved 2026-12-03** | Less confusing for TCASH users; a deliberate RPC-shape divergence from zcashd (Z9) |
| **P12** | **Default network is TCASH Mainnet** in release builds (without `zcash-networks`, Z11), including `zebrad generate`. Until TCASH Mainnet launches, an unconfigured node stops with a clear "not launched yet" error; testers set `TcashTestnet` | **Approved 2026-12-03** | Builds with `zcash-networks` (tests only) keep upstream's default |
| **P13** | **Genesis time close to launch.** Every TCASH genesis (the PQ3 Testnet reset and Mainnet) is generated with its time set close to when mining starts. A genesis hours older forces "catch-up" blocks and delays difficulty adjustment (the first public Testnet: limit until height 121). No consensus change; regression tests replay the real Testnet headers | **Approved 2026-12-03** | Root cause of the stuck early difficulty: ZIP 218 rules working as specified (102-block window; mean target = limit through h102) plus a 7-hour-old genesis |
| **P14** | **Mainnet launch difficulty ramp:** decided using PQ3 Testnet data with realistic miners, before Mainnet genesis. Options: keep ZIP 218 as is, a Mainnet-specific lower initial limit, a shorter early window, or a slow start | **Deferred (owner, 2026-12-03)** | With strong hashrate at launch, ~2,000–3,000 blocks could come much faster than 25 s (fair-launch concern) |
| **P15** | **Block 1 difficulty follows the protocol-spec formula** (0.84 × limit), not zcashd's "limit for early heights" | **Approved 2026-12-03** | TCASH runs Zebra only, so all nodes agree |
| **P16** | **Open source before announcement.** All TCASH code (node, libraries, wallets, miner, seeder, website) is made public, with downloadable client binaries, before the project is announced | **Approved 2026-12-03** | The website assumes users can download the client |
| **P17** | **No tip-age mining refusal on TCASH Mainnet.** Drop Zebra's 125-minute "tip too old" refusal (getblocktemplate and the mempool) for TCASH Mainnet; keep the peer-based "close to tip" sync check. Upstream exempts test networks the same way "so miners can restart a network that has stalled" | **Approved 2026-12-03** | Audit FA-01: with no minimum-difficulty rule and no second node implementation, one long gap or a difficulty-spike attack could stop TCASH Mainnet for good |
| **P18** | **After an emergency freeze, coinbase may pay post-quantum (PQ3) addresses** and those outputs spend normally; P6 is unchanged until a freeze | **Approved 2026-12-03** | Audit FA-07: otherwise every newly mined coin is unspendable during an emergency and miners leave. Goes into the emergency recovery plan and the pre-written freeze release |
| **P19** | **Publishing (P16) from a fresh public repository.** The public source is a reviewed tree, published as one commit per release (P50); operational material is not part of it | **Approved 2026-12-03** | Audit FA-18 |
| **P20** | **The stats Worker moves off the free plan's daily request quota before the website is announced** | **Approved 2026-12-03** | T8: every stats GET runs the Worker; quota exhaustion would also block the collector's updates |
| **P21** | **GitHub organization `tcash-coin`.** The project's repositories moved there on 2026-12-03; the public repo (P19) is created there at launch | **Approved 2026-12-03** | |
| **P22** | **PQ3 relay dust limit 2,391 zatoshi** (mempool policy, not consensus) and **ZIP 32 registered-derivation identifier 21584 (0x5450)** for PQ3 keys, fixed forever and pinned by test vectors | **Approved 2026-12-03** | Answers to the PQ3 agent's questions |
| **P23** | **Wallet UX on TCASH:** exported unified viewing keys contain no Sapling component (internal derivation unchanged); signed messages use the prefix "TCASH Signed Message" on TCASH networks (Zcash networks unchanged) | **Approved 2026-12-03** | No hint of Sapling support; message signatures can't be replayed across the two chains |
| **P24** | **First public Testnet release: Linux x86-64 only, right after the PQ3 Testnet reset**, as a quiet soft launch before the website is announced. Order: PQ3 merged → Testnet reset → release engineering (reproducible Linux builds, signed checksums with an offline release key, tag e.g. `v0.1.0-testnet`, release notes) → publish the cleaned public repo (P19) with the release attached (zebrad, tcash-wallet, tcash-keygen, CPU miner) → website "Download and join" later (P20 first). Seeders, explorer, faucet and Zaino aren't prerequisites | **Approved 2026-12-03** | macOS and Windows later, after feedback |
| **P25** | **Docker for Windows and Mac users:** the first public Testnet release also ships a **multi-arch (linux/amd64 + linux/arm64) `tcash-node` image** on `ghcr.io/tcash-coin`: zebrad on TCASH Testnet with the built-in internal miner, configured by environment (e.g. `MINER_ADDRESS`), state in a volume, one `docker run` to sync and mine. Native on Windows (WSL2), Intel and Apple Silicon Macs, and Linux. An nheqminer (x86-64, optional NVIDIA) pool-miner image follows once the pool exists | **Approved 2026-12-03** | nheqminer is stratum-only and x86-only, so it doesn't fit the "one command on any OS" goal yet |
| **P26** | **PQ3 follow-ups:** (1) **fees:** keep Zebra's relay fee of **400 zatoshi per logical action** for all transactions (a typical 1-in-2-out PQ3 transfer: 53 actions = 21,200 zat); align PLAN-PQ3-SPEC §7 and the librustzcash builder with Zebra. (2) A bare **`tcpq…` address is accepted as `mining.miner_address`** (needed before any freeze drill, P18). (3) The **`tcpq` address index** for the getaddress* RPCs is built **before the PQ3 Testnet reset**, in the unreleased state format 30 | **Approved 2026-12-03** | Answers to Q-PQ3-14/15/16 |
| **P27** | **Light-wallet indexer naming:** the Zaino fork's `zainod` binary ships as **`tcash-indexer`**; its GetLightdInfo vendor string is **"TCASH ZainoD (ZingoLabs Zaino)"** (credits upstream) | **Approved 2026-12-03** | Matches tcash-wallet and tcash-keygen |
| **P28** | **Light wallets see PQ3 funds:** Zaino (`tcash-indexer`) gets a `tcpq` address index (a ZainoDB migration, **ZN7**) right after P26 lands, so light wallets can show PQ3 balances at the first public Testnet release | **Approved 2026-12-03** | Until then Zaino refuses `tcpq` addresses |
| **P29** | **Ticker symbol: TCSH.** The coin and project name stay **TCASH**; amounts, units, exchange/price listings and UI show **TCSH** (e.g. "2.08333333 TCSH per block"). The atomic unit stays the zatoshi (1 TCSH = 10^8 zat). Display/branding only: no consensus, address or key change | **Approved 2026-12-03** | A quick search found no existing TCSH listing; re-check CoinGecko/CoinMarketCap before the announcement |
| **P30** | **PQ3 dust limit: 63,600 zatoshi** (relay policy, not consensus), superseding P22's 2,391. It is 3 × the ZIP 317 fee of spending one PQ3 input at Zebra's 400 zatoshi per logical action (53 actions × 400 = 21,200), so the rule's purpose ("dust if spending it costs more than a third of its value") holds. Pinned as a constant with a test that checks the derivation | **Approved 2026-12-03** | PQ3 audit FB-02 (`docs/audits/2026-12-03-fable-pq3/REPORT.md` on branch `audit/fable-pq3`) |
| **P31** | **Fee recommendation:** on TCASH, `getstandardfee` recommends **400 zatoshi per logical action**, the same as the relay minimum (P26) and the librustzcash builder, so third-party wallets pay what ours do. Zcash networks unchanged | **Approved 2026-12-03** | Q-PQ3-17. Raise via a recommendation change if blocks fill |
| **P32** | **Release signing and build baseline (REL1):** `SHA256SUMS` is signed with **minisign**; key custody is documented in the team's private signing runbook. Linux release binaries are built on **Debian 12 (glibc 2.36)**, so they run on Debian 12, Ubuntu 24.04 and newer. The Linux release `zebrad` **includes the internal miner** (`internal-miner`), like the `tcash-node` image | **Approved 2026-12-03** | Details P24. `release/RELEASING.md`. Whether the Docker image is signed too is open. Image tags: the version (`v0.1.0-testnet`) and a moving `testnet`, no `latest`. The default Testnet DNS seeder goes into zebrad's code (`DEFAULT_TCASH_TESTNET_PEERS`) as a separate reviewed change before the first tag |
| **P35** | **Block explorer: build a minimal one of our own** (open source, in the monorepo) that reads zebrad's RPC directly: blocks, transactions (Ironwood, transparent, PQ3), transparent and `tcpq` address pages, network stats, TCSH units. Not a ZecBlock fork | **Approved 2026-12-03** | TB15 spike: ZecBlock's indexer can't read TCASH blocks (built on another Zebra fork); adapting it ~18–30 days vs ~5–8 for our own |
| **P36** | **`tcash-wallet` supports PQ3 (`tcpq…`) before the first public Testnet release:** derive PQ3 keys and addresses from the seed (PLAN-PQ3-SPEC §9, ZIP 32 id 21584), track PQ3 outputs (incl. mined coinbase), spend them (SLH-DSA, via the librustzcash builder; coinbase only to Ironwood per P6), and show/shield them through the wallet RPCs; light-client support via Zaino's `tcpq` index where practical | **Approved 2026-12-04** | Until then the wallet refuses `tcpq` (PQ-M3); funds sent there are recoverable from the seed once this lands |
| **P37** | **Explorer v2** (`docs/plans/PLAN-EXPLORER-V2.md`): a polished explorer in the website's design language, very clean, with live block animation like the homepage, history and charts, mempool, supply and halving, Ironwood privacy views and PQ3 adoption views. v1 (P35) is deployed meanwhile. v2's backend starts now, in parallel with the wallet PQ3 work (owner, 2026-12-04); the **website team builds the front end in its own repository**, at **`explorer.<domain>`**, backend in `infra/explorer/` with **SQLite** | **Approved in outline 2026-12-04** | Detailed questions in the plan's §6 are asked when the stream starts |
| **P38** | **Testnet faucet settings:** captcha **Cloudflare Turnstile**; **1 TCSH per request**, one request per address and per IP block (/24 IPv4, /64 IPv6) per 24 h, **at most 200 TCSH paid per 24 h**, low-balance alarm below **20 TCSH**. All are configuration, changeable without code | **Approved 2026-12-04** | Testnet coins only |
| **P39** | **Post-quantum transparent by default:** wherever TCASH tools would hand out a legacy transparent (`Tm…`/`t1…`) address, they hand out a PQ3 `tcpq…` address instead: (1) `tcash-keygen` prints a `tcpq` address; (2) mining docs and examples recommend mining to a `tcpq` address (an Ironwood UA remains the private option); (3) `tcash-wallet` gives `tcpq` where it would give a legacy transparent address. **Shielded Ironwood stays the wallet's default receive address.** Legacy transparent stays supported | **Approved 2026-12-04** | tcpq is transparent (public amounts) and each spend costs ~21,200 zat (P26) |
| **P40** | **Mainnet's post-quantum gate is PQ3 only.** Post-quantum transparent outputs (PQ3) are active from Mainnet's first block. PQ1 (hybrid ML-KEM note encryption, awaiting a cryptographer's review) and the remaining PQ2 recoverability work are not launch blockers; they can be added after launch by network upgrade. Supersedes the "required before Mainnet" wording of §3.0 | **Approved 2026-12-04** | The website already says this |
| **P41** | **Onboarding is a launch-critical feature** (`docs/plans/PLAN-ONBOARDING.md`): one umbrella **`tcash` CLI** (init, install/verify signed binaries, node, wallet, mine CPU/GPU solo or pool, doctor, status) with all data under **`~/.tcash/`** (override `TCASH_HOME`), **agent-first** (non-interactive, `--json` everywhere, stable exit codes, idempotent, AGENTS.md and `/llms.txt`, optional MCP server), built on a shared Rust core (`tcash-core`) that a **desktop GUI** (node, wallet, mining) uses too. GPU: ship the open-source NVIDIA (CUDA) solver as a separate GPL package, check closed-source miners, research AMD. Order: CLI first, GUI right after. **The first public Testnet release (P24) waits for the CLI** | **Approved 2026-12-04** | Mobile light wallet stays a separate Phase 6 track |
| **P42** | **Shielded coinbase maturity.** Zebra (like Zcash) enforces the 100-block coinbase maturity only on *transparent* coinbase outputs; Ironwood coinbase notes are spendable at once, and on TCASH nearly all coinbase is shielded (P6). **Now:** `tcash-wallet` refuses to spend coinbase notes (Ironwood and PQ3) until **100 confirmations** (wallet policy, no reset); the `tcash` CLI relies on that rule and reports maturity (`immature_coinbase_zat`; a refused payment says from which height it is spendable), which P49 (5) found sufficient (audit FC-21). **Later, before Mainnet genesis:** a consensus rule applying the 100-block maturity to shielded coinbase outputs (a [MINT]-reviewed change, in the Mainnet genesis or a network upgrade) | **Approved 2026-12-04** | Found by the CLI stream on Regtest; a reorg could otherwise undo payments made from freshly mined coins |
| **P43** | **Testnet deployments:** reviewed changes that pass the merge gate and Linux verification may be deployed to the Testnet; deployment changes are approved by the maintainers before rollout. Economic and consensus parameters and anything Mainnet are decided separately | **Approved 2026-12-04** | |
| **P44** | **GPU mining and a bridge limit:** (1) port the open-source CUDA solver (`cuda_djezo`, today Maxwell/Pascal only) to current NVIDIA GPUs (Volta/Turing/Ampere/Ada and newer), tested on real NVIDIA hardware; (2) the GPU package links the **CUDA runtime dynamically** against the user's installed CUDA instead of bundling it; (3) tcash-bridge `settings.minDepositPq3` stays **0.005 TCSH** | **Approved 2026-12-05** | Owner's answers |
| **P45** | **GPU hardware test deferred:** the ported CUDA solver (GPU1-1..7: sm_50–sm_90 + PTX, dynamic libcudart, self-test, no cwd-relative RUNPATH) is merged but **not run on any GPU**. No GPU test hardware is scheduled yet. **The GPU package (`tcash-nheqminer-cuda`) is not published until its self-test passes on real hardware** (steps: the GPU1 report / `release/README-cuda.txt`); the CPU release is unaffected | **Approved 2026-12-05** | CUDA 12.6 kept; old-runtime policy: warn only; self-test shipped in the GPU package |
| **P46** | **Desktop GUI** (`docs/plans/PLAN-GUI.md`): **Tauri 2** with a web UI in the website's design system, on `tcash-core` in-process (the CLI's orchestration moves into `tcash_core::ops` first, so both share one code path; same `~/.tcash`). Lives in a **separate repo** (e.g. `tcash-coin/tcash-desktop`, depending on `tcash-core` from the monorepo). **Apple signing: not yet** (Testnet previews ship unsigned; decide before a public signed release). **Timing:** after the first public Testnet release (P24), as a Testnet preview; a signed release later. The plan's other defaults stand unless the owner says otherwise | **Approved 2026-12-05** | |
| **P47** | **Reorg window:** keep `MAX_BLOCK_REORG_HEIGHT` = **1,000** blocks on TCASH (as Zcash; ~7 h at 25 s blocks) for now; **revisit before Mainnet genesis** with Testnet data. The wallet-lag fixes (WR3) address the restart/lag cost without changing it | **Approved 2026-12-05** | Diagnosis: internal note |
| **P48** | **First public Testnet release (`v0.1.0-testnet`), now:** native downloads for **Linux x86-64 and macOS Apple Silicon** (macOS unsigned; Windows via Docker/WSL), amends P24; signed with a **Testnet-only minisign key** (a separate Mainnet key is created before Mainnet; amends P32 for Testnet); the **public source repo is prepared now and published after the owner reviews it** (P16/P19). Then the website's "Download and join" page and agent instructions | **Approved 2026-12-05** | Early testers are being invited |
| **P49** | **Answers to the 2026-12-04 full audit** (branch `audit/2026-12-04-full`, findings FC-01..35): (1) immature coinbase is listed and flagged in `z_listunspent` (done in WR2); (2) **PQ3 gap: refuse hand-out beyond 20 unused `tcpq` addresses and rescan when the gap extends; default unified addresses stop consuming a new `tcpq` index each time** (FC-06); (3) **refuse PQ3 payments below the 63,600 zat dust limit in the wallet's send path** (FC-27); (4) per-IP peer limit: **keep 8 on Testnet; decide TCASH Mainnet's value before launch** (FC-26); (5) the wallet's P42 rule is sufficient (the CLI reports maturity); (6) **fix the inherited pool defects (FC-02..04, FC-22..24, FC-33) before the pool goes public**; (7) Docker image signing decided with the release | **Approved 2026-12-05** | Fix priority: live services (explorer, faucet) → release-blocking (CLI/release) → wallet/Zaino → pool |
| **P50** | **Publishing the source:** the public repository (P60) holds one commit per release of the reviewed tree, authored as **"TCASH developers"**; each release tag (from **`v0.1.0-testnet`**) is built from that public commit, so every release is reproducible from public source. TCASH's own code: `MIT OR Apache-2.0`, **"The TCASH developers"**. Security contact: **GitHub private vulnerability reporting + `security@tcash.one`** | **Approved 2026-12-05** | |
| **P52** | **Release freshness (signed `expires=`) before Mainnet, not for v0.1.0-testnet.** `tcash install` refuses downgrades of an existing install (FC-15, `min=` floor); a fresh install can still accept an old signed release from a hostile mirror. Documented as a known limit for Testnet; add a signed expiry with a re-sign schedule before Mainnet | Owner, 2026-12-05 |
| **P53** | **No Zcash legacy pool names (Sprout, Sapling, Orchard) in anything public**: website, explorer, docs, README, agent docs, release notes, `tcash` CLI output and JSON, faucet messages, the explorer and stats APIs. No "TCASH has no X" wording either; Ironwood is simply TCASH's shielded pool (Halo 2, no trusted setup). Exempt: inherited code identifiers, and zebrad's and tcash-wallet's Zcash-compatible JSON-RPC fields (`orchard`, `sapling` in valuePools, balances, tree state), which stay as they are. Also covers Zcash's developer-fund mechanisms TCASH never had: lockbox, funding streams and founders' reward (owner's rule as applied 2026-12-05: "no mention of any of the old legacy stuff that we left out"); the public wording is "no premine, no developer fund: every block reward goes to the miner who found it". Same exemptions (e.g. `getblocksubsidy`'s `fundingstreams`, valuePools' `lockbox`) | Owner, 2026-12-05 |
| **P54** | **`tcash` checks for a newer signed release when it starts, at most once a day, and notifies** ("run `tcash update`"; an `update_available` field in `--json` for agents). It never installs or restarts on its own. On by default; opt out with `update_check = false` in `~/.tcash/config.toml` or `TCASH_NO_UPDATE_CHECK=1`; uses the configured proxy; documented plainly, since a check reveals the user's IP to the release host. Uses the existing GitHub Releases (no new infrastructure); ships in v0.1.0-testnet so its users hear about later releases | Owner, 2026-12-05 |
| **P55** | **GPU mining approach.** The main release is CPU-only (node, wallet, `tcash`, CPU solvers); GPU code never blocks or slows it. GPUs mine through the standard pool protocol (stratum): publish a "GPU miners" spec (Equihash 200,9, personalization `TcashPoW`, pool address), test third-party miners (e.g. lolMiner, miniZ with a custom personalization) on NVIDIA hardware when available, and list the ones that work. Our open-source CUDA miner (P44) stays a separate best-effort package that `tcash mine --gpu` uses if installed; no AMD port of our own. **The pool's audit fixes (FC-02..04, 22..24, 33) come right after v0.1.0-testnet**, then the pool goes public with the GPU miners page | Owner, 2026-12-05 |
| **P56** | **Public repo review answers (v0.1.0-testnet):** (1) engineering records (PLAN, CHANGES, plans, audits) keep Zcash's pool names as an accurate record; the README says "Records of changes to inherited Zcash code use Zcash's names for its pools; TCASH's shielded pool is Ironwood." (P53 applies to user-facing material); (2) the 2026-12-04 full audit is recorded through its CHANGES rows; (3) `security@tcash.one` is already configured; (4) FC-09 (wallet sync atomicity) ships in v0.1.0; (5) PLAN numbering gaps left as they are. (6) The `tcash-node` image is verified through its digests: an `IMAGE-DIGESTS` file (multi-arch index and per-arch digests) is listed in the minisign-signed `SHA256SUMS`, and the docs pull by `@sha256:` digest; no cosign for Testnet. Wallet PQ3 gap rule (P49) applies to wallet-chosen indexes; explicit-index requests (integrators such as the bridge) are exempt and the caller re-derives its indexes after a restore | Owner, 2026-12-05 |
| **P57** | **One-line install, like leading CLIs (uv, Bun, Deno, rustup).** `curl -fsSL https://tcash.one/install.sh \| sh` installs `tcash`, node and wallet into `~/.tcash/bin` from the latest signed GitHub release. The script lives in the tcash repo, is attached to every release (covered by the signed `SHA256SUMS`), and the website serves that URL from the latest release. It checks the archive hash (and the minisign signature if `minisign` is present); `tcash` then verifies the release with its built-in key. It adds `~/.tcash/bin` to PATH in the shell profile (one marked line; opt out with `--no-modify-path` / `TCASH_NO_MODIFY_PATH=1`), is non-interactive for agents (`TCASH_YES=1`), and takes `--version`. Then `tcash init` and `tcash mine start` (starting the node if needed); `tcash update` for updates (P54). First install trusts HTTPS, like those tools; the manual minisign path stays documented. No Homebrew tap planned | Owner, 2026-12-05 |
| **P58** | **No backup gate on any network.** `tcash init` creates the wallet (seed saved encrypted in `~/.tcash/wallet/<network>/`) and it is usable at once: addresses and mining work straight away, so the start is three commands (install, `tcash init`, `tcash mine start`). `init` tells the person where the wallet is and how to view the recovery phrase any time (`tcash wallet backup --show`, only on their own terminal, never in JSON); `status`, `mine start` and `doctor` keep reminding until the backup is confirmed. The phrase-handling rules for agents are unchanged. Passphrase / OS keychain protection later, with the GUI. Replaces PLAN-ONBOARDING §9 item 4's gate | Owner, 2026-12-05 |
| **P59** | **The bridge is not a launch gate for the public Testnet.** Bridge work continues alongside, but the core network and wallet come first when they compete, and nothing on the bridge delays the Testnet release. The Mainnet hardening items (key plan, fees, reserve, reproducible bytecode, audits; the bridge's own plan) are needed for Mainnet, not Testnet | Owner, 2026-12-05; corrected the same day |
| **P60** | **The public source repository is `github.com/tcash-coin/tcash-core`**: one fresh commit per release, generated from the team's working repository. Release URLs (`tcash install`/`update`, `zebrad` end of support, `install.sh`, issue links) point to it | Owner, 2026-12-04 |
| **P61** | **External scalability audit review (AUD1), owner's decisions 2026-12-05:** (1) **T2:** a Testnet-only minimum-difficulty rule (as Zcash Testnet has), shipped at one planned Testnet reset together with T4; it is a consensus change on Testnet, so a plan is approved before any code; until then the project's miners stand by as rescue hashrate. (2) **T10:** peerless mining becomes an explicit opt-in that only the project's bootstrap miners set; normal nodes wait for peers; `tcash mine start` refuses at zero peers; add `tcash node reset` (not consensus). (3) **T4:** every Testnet reset changes the P2P network magic; zebrad compares the stored genesis and exits with a plain reset message; the CLI gets a reset path. (4) **T1:** fix `tcash init --restore` in v0.1.1 (wallet recovery from the chain's start), with a known-issue note until then. The other T-items (T3, T5–T8, canonical `tcpq` parsing) and S19 go into v0.1.1 as ordinary changes. | Owner, 2026-12-05 |
| **P62** | **Web wallet (`docs/plans/PLAN-WEBWALLET.md`), owner's decisions 2026-12-05:** (1) one wallet home, `~/.tcash`, for every app: the CLI, a desktop app, `tcash app` locally and the hosted `app.tcash.one`, all through the local `tcash-wallet` (the hosted site pairs with it; spends are approved on a loopback page); an in-browser light mode remains for people without `tcash`, its hosted-Mainnet vault decided after the Testnet beta and the security review; (2) run it via `tcash app`, IPFS, Docker and a signed desktop app; (3) PQ3 data is added to compact blocks before Mainnet (no consensus change); (4) the W0 spike starts after v0.1.1, in parallel with the pool fixes (P55). Copy Polkadot.js Apps' structure (Apache-2.0) where it fits. | Owner, 2026-12-05 |
| **P63** | **Post-quantum multisig and offline signing, as user features (owner, 2026-12-05; raised by the bridge's reserve trial, built for all users):** (1) a **PQ3 k-of-n output kind** (e.g. 2-of-3; output commits to the n SLH-DSA keys, a spend reveals them plus k signatures) is in **Mainnet's consensus rules from the first block**: a consensus change, so a plan (with sizes, sighash binding, cost weight and mempool policy) is approved before any code; tested on Testnet at the planned reset (with T2/T4); in the pre-Mainnet audit scope (AUD1 M11 freeze). (2) **PCZT support for PQ3**, no consensus change: paying `tcpq` outputs first, then spending PQ3 inputs from an offline signer; before Mainnet, scheduled after v0.1.1 alongside the pool (P55) and web wallet (P62) work. Legacy P2SH stays valid on Mainnet (Q11a); FROST shielded threshold signing remains a complementary option. | Owner, 2026-12-05 |

### 1.3 Identity values (D6)

| Item | Mainnet | Testnet | Regtest | Zcash (for contrast) |
|---|---|---|---|---|
| Network magic | `f4af93f7` | `b2cfbef0` | `e7ec7297` | `24e92764` / `fa1af9bf` / `aae83f5f` |
| P2P port | 8533 | 18533 | 18544 | 8233 / 18233 / 18344 |
| RPC port | 8532 | 18532 | 18543 | 8232 / 18232 / 18232 |
| zebrad indexer gRPC port (recommended, off by default; PLAN-PHASE4 Q7) | 8530 | 18530 | 18541 | 8230 |
| Zaino gRPC port (PLAN-PHASE4 Q7) | 8537 | 18537 | 18548 | 8137 |
| Zallet (`tcash-wallet`) RPC port (PLAN-PHASE4 Q7) | 8538 | 18538 | 18549 | 28232 (example) |
| SLIP-44 coin type | **1034** (first unassigned number; *provisional* until a SLIP-44 PR is merged) | 1 (SLIP-44 convention for all testnets) | 1 | 133 / 1 / 1 |
| Unified address (R0 / R2 shielded / R2 transparent-incl.) | `tcu` / `tczu` / `tctu` | `tcutest` / `tczutest` / `tctutest` | `tcuregtest` / `tczuregtest` / `tcturegtest` | `u` / `zu` / `tu` |
| UFVK (R0 / R2) | `tcuview` / `tcuvf` | `tcuviewtest` / `tcuvftest` | `tcuviewregtest` / `tcuvfregtest` | `uview` / `uvf` |
| UIVK (R0 / R2) | `tcuivk` / `tcuvi` | `tcuivktest` / `tcuvitest` | `tcuivkregtest` / `tcuviregtest` | `uivk` / `uvi` |
| TEX | `tctex` | `tctextest` | `tctexregtest` | `tex` |
| P2PKH Base58 (2-byte prefix → leading chars) | `[0x0e,0xa4]` → `T1…` | `[0x0f,0x12]` → `Tm…` | same as testnet | `t1…` / `tm…` |
| P2SH Base58 | `[0x0e,0xa9]` → `T3…` | `[0x0e,0xa7]` → `T2…` | same as testnet | `t3…` / `t2…` |
| WIF secret key prefix | `0xb9` | `0xba` | `0xba` | `0x80` / `0xef` |
| Sapling HRPs (decode-and-reject only) | `tcs`, `tcxviews`, `secret-extended-key-tcash` | `…test` | `…regtest` | `zs`, `zxviews`, … |
| Sprout Base58 (decode-and-reject only) | a distinct value, chosen and tested in L3 | | | `zc…` |
| Chain name (RPC `chain`, lightwalletd `chainName`) | `tcash` | `tcashtest` | `tcashregtest` | `main` / `test` / `regtest` |
| User agent | `/TcashZebra:<ver>/` | | | `/Zebra:<ver>/` |
| Equihash personalization | `"TcashPoW"` ‖ n ‖ k | same | same | `"ZcashPoW"` ‖ n ‖ k |

Notes:
- All unified HRPs are ≤ 16 bytes, as ZIP 316's F4Jumble padding requires. All Base58 prefixes were computed so that *every*
  address with that prefix starts with the stated two characters. Magic bytes are random and differ from all three Zcash magics.
- Testnet coin type 1 is shared with every testnet by convention. Testnet keys can therefore coincide with Zcash-testnet keys,
  but the addresses still differ (HRPs). If you want, we can use a TCASH-specific testnet coin type instead.
- **You need to:** open the SLIP-44 registration PR (an external, public action), and set up DNS seeders and the GitHub
  org/repos for the forks (§2.1).

---

## 2. Fork strategy

### 2.1 Repository: one private monorepo, `tcash`

You'll create a private `tcash` repo in your GitHub account. Layout:

```
tcash/
  README.md, RECON.md, PLAN.md, PINS.md, CHANGES.md
  zebra/          # upstream Zebra imported with git subtree (full history), plus our commits
  librustzcash/   # upstream librustzcash imported with git subtree (full history), plus our commits
  wallet/, zaino/ # Phase 4, same way
  tools/          # tcash-genesis, CI guard scripts
```

- **git subtree, not squashed, not submodules.** Upstream history is preserved inside the monorepo, so `git blame` and audits
  can tell upstream lines from ours. Upstream syncs are `git subtree pull --prefix zebra <zebra-upstream> <tag>`, a real
  merge commit. Submodules would need separate fork repos, which you don't want.
- orchard, halo2, sapling-crypto, zip32, zcash_note_encryption: **not imported**; crates.io deps at Zebra's locked versions.
- Nothing is pushed until the repo exists and you say so. Until then, work happens in a local repository.

### 2.2 How Zebra consumes our librustzcash

- `[patch.crates-io]` in `zebra/Cargo.toml` with **path** dependencies into `../librustzcash/...` for **every**
  librustzcash crate in the graph. With P3 they all must be ours, or exhaustive matches won't compile. That's a useful guard:
  a missed crate is a build error, not a silent Zcash address.
- No vendoring; subtree keeps upstream provenance instead.
- **CI guard:** a check that `cargo tree` shows no librustzcash crate sourced from crates.io.

**Fork-base construction (L0).** No single upstream commit matches Zebra 7.2.0's lockfile. `zcash_transparent 0.11.1` and
`equihash 0.3.1` were cut on maintenance branches. We build `tcash/base` from `zcash_primitives-0.31.1`, then cherry-pick
the 0.11.1 and 0.3.1 diffs. We then **verify each crate's packaged source byte-matches the published crates.io `.crate`**
before any TCASH change. That makes the base auditable as "exactly what Zcash ships".

### 2.3 Branches and upstream tracking

- `main`: our trunk.
- `sync/<repo>-<tag>` (e.g. `sync/zebra-v7.3.0`): one branch per upstream release, doing the `git subtree pull`, then merged
  (not rebased) into `main`. Merging keeps our divergence commits and their review history intact for auditors.
- `change/<id>-<slug>`: one per change in §3, matching CHANGES.md ids.
- **Security patches:** watch GitHub security advisories for zebra, librustzcash, orchard and halo2. Orchard/halo2 fixes are a
  version bump. Zebra/librustzcash fixes go through a `sync/` branch. Upstream ships consensus changes every few weeks, so we
  should only sync releases, never upstream `main`.
- **CHANGES.md** (created with the first commit) lists every divergence: id, files, reason, consensus impact, test names.
  It is the audit and merge map.

---

## 3. Ordered changes

Rules for every change: one change per commit, tests in the same commit, `cargo test` green at every commit, no existing
check disabled or weakened without an explicit callout. A change marked **[MINT]** touches value balance, coinbase, proof
verification, nullifiers or the turnstile, and §4 lists its invariant and tests.

### Phase 3a: toolchain and bases (no behaviour change)

| Id | Change |
|---|---|
| S0 | Install the Rust toolchain pinned by each repo's `rust-toolchain.toml`. Build upstream Zebra 7.2.0 and librustzcash and run their test suites **unmodified**, recording the baseline (any upstream-flaky tests noted before we touch anything) |
| M0 | Monorepo setup: import Zebra v7.2.0 and the librustzcash base as subtrees; docs at root |
| L0 | librustzcash base construction plus crates.io byte-match verification (§2.2) |
| Z0 | Zebra: `[patch.crates-io]` → the librustzcash base with **zero** TCASH changes. Full test suite must equal the S0 baseline. This proves the patch plumbing changes nothing |

### Phase 3b: librustzcash fork

| Id | Change |
|---|---|
| L1 | `equihash`: add a personalization-taking verify/solve API. The existing `ZcashPoW` functions are unchanged and delegate to it. Tests: existing vectors still pass, and a solution made under one personalization fails under the other |
| L2 | `zcash_protocol`: add `NetworkType::{TcashMain, TcashTest, TcashRegtest}` plus TCASH constant modules (§1.3), with match arms in zcash_protocol only. Tests: every constant exposed, Zcash constants unchanged |
| L3 | `zcash_address`: TCASH HRPs and prefixes, encode/decode arms. Tests: round-trip every TCASH address kind; **a Zcash address is rejected when TCASH is expected and vice versa**; HRP length ≤ 16; Base58 leading-char claims from §1.3 |
| L4 | `zcash_keys`, `zcash_transparent`, `pczt`: match arms and constant copies (with the upstream cross-copy consistency test extended to TCASH). Tests: ZIP 32 derivation with coin type 1034 gives receivers that differ from coin type 133 for the same seed |
| L5 | `zcash_client_backend` / `zcash_client_sqlite`: match arms; chain-name mapping `tcash`/`tcashtest`/`tcashregtest`. A `TcashNetwork` `Parameters` impl with every NU at height 1 |
| L6 | **[MINT] (P2)** `zcash_protocol`: add `BranchId::TcashNu7` with a unique random u32 (checked against all Zcash IDs) and NU7's semantics (`has_orchard`, `orchard_protocol_revision`, suggested tx version). `BranchId::for_height` returns it for TCASH `Parameters`. Tests: txid/sighash under `TcashNu7` differ from `Nu7` for the same tx data; the Zcash ZIP 244 vectors are unchanged |

### Phase 3c: Zebra fork

| Id | Change |
|---|---|
| Z1 | Bump the patch to librustzcash `tcash/main`, plus the compile fixes that P3's new enum variants force. No behaviour change on Zcash networks; Zcash test suite unchanged |
| Z2 | **Network identity.** Add `Network::Tcash(Arc<tcash::Parameters>)` and matching `NetworkKind`s, reusing the existing configurable-parameters builder internally. Every `match` on `Network`/`NetworkKind` gets an explicit TCASH arm. The compiler enumerates them; each is listed in CHANGES.md with its chosen behaviour. TCASH arms **do not** inherit the Testnet minimum-difficulty rule (RECON §0.3); the max-block-time rule is enforced from genesis; and the end-of-support halt policy is stated explicitly. Covers magic, ports, chain names, protocol minimums, user agent, state directory |
| Z3 | **TCASH consensus parameters [MINT]:** NU heights (all at 1), no funding streams, founders reward or lockbox; slow start 0; halving interval; PoW limit (P5); NSM initial balance 0. Tests: subsidy table at sampled heights, total issuance ≤ 21M, NSM reissuance height computed or `None` as ZIP 237 expects, `NetworkUpgrade::current(h)` = NU7 for all h ≥ 1 |
| Z4 | **PoW personalization:** Zebra verifies Equihash with `TcashPoW` on TCASH networks and `ZcashPoW` on Zcash networks. Tests: a TCASH header passes on TCASH and fails on Zcash params, and vice versa; Zcash mainnet vectors still pass |
| Z5 | **Sapling rejection [MINT]:** new rule in `check_common_consensus_rules` (so both block and mempool paths run it, RECON §2.1). On TCASH networks, reject any transaction with a non-empty Sapling bundle (spends or outputs) |
| Z6 | **Sprout and legacy-version proof:** no code change expected. Tests that v1–v4 transactions are rejected on TCASH at every height ≥ 1, so the Sprout/JoinSplit paths are unreachable. If a test fails, it becomes a rule change and you're told |
| Z7 | **Genesis:** a `tcash-genesis` tool in `zebra-utils` that builds the genesis block (§5), plus embedded genesis bytes and hash per TCASH network |
| Z8 | **getblocktemplate:** TCASH miner address validation (TCASH HRPs only); coinbase default to Ironwood when a UA has an Ironwood/Orchard receiver. If P1's alternative is chosen, this also enforces it |
| Z9 | **RPC surface:** `getblockchaininfo.chain`, `getmininginfo`, `z_gettreestate` (empty Sapling tree), address RPCs (TCASH prefixes). No RPC is removed |
| Z11 | **TCASH-only release binary:** `zebrad` refuses to start on a Zcash network unless built with a test-only feature. Zcash networks remain usable from `cargo test` |
| Z12 | **[MINT] (P2) Branch ID rule:** on TCASH networks, every v5/v6 tx's branch ID must be `TcashNu7`; Zebra's NU↔branch-ID mapping becomes network-aware. Rule lives in the common path (block and mempool). Tests: a tx with Zcash's NU7 ID is rejected on TCASH (mempool and block), a TCASH tx is rejected on Zcash regtest, and signatures made under the wrong ID fail |
| Z10 | **Miner:** a reference Equihash solver path with the TCASH personalization (Zebra's internal miner, if it can be safely enabled for TCASH, or a small `tcash-miner` using getblocktemplate + the L1 solver) |

Later phases, for planning only: **Phase 4**, Zallet and Zaino forks (RECON §4). **Phase 5**, public testnet, then mainnet launch checklist. **Phase 6**, ecosystem (§3.1).

### 2.9 Approvals for implementation (2026-12-03)

| Plan | Status |
|---|---|
| `docs/plans/PLAN-TESTNET-BLOCKERS.md` | **Approved.** Faucet and pool payouts follow the Zallet fork |
| `docs/plans/PLAN-PHASE4.md` | **Approved.** Zallet first, then Zaino, including the P11 compatibility patches |
| `docs/plans/PLAN-PQ.md` | **Approved for PQ2 and PQ3.** PQ1 (hybrid note encryption) waits for a cryptographer's review of its design |
| `docs/plans/PLAN-TESTNET-RESET2.md` | **Draft, awaiting approval.** One planned Testnet reset: T2 minimum difficulty, T4 reset rule, PQ3 multisig on the new chain (P61, P63) |
| Phase 3 | **Signed off by the owner (2026-12-03)** after the Linux verification (`verification/README.md`); tag `phase3-signed-off` |

### 3.0 Phase PQ: post-quantum safety (approved 2026-12-03; Mainnet gate narrowed to PQ3 by P40)

The user decided that TCASH Mainnet does not launch until these three post-quantum pieces are in. Each one is
a consensus change. It gets its own design, approval, tests and audit, in the same way as Phase 2 and Phase 3.
A detailed PQ plan is written after Phase 3 is signed off, and work stops for approval before any PQ consensus
code is written. The pieces are TCASH network upgrades on top of NU7, and they activate before the Mainnet
genesis, or at it.

| # | Piece | Goal | Main questions for the PQ plan |
|---|---|---|---|
| PQ1 | **Hybrid post-quantum note encryption** | Ironwood output ciphertexts also use an ML-KEM (FIPS 203) encapsulation, so they stay private even if the elliptic-curve key agreement is broken ("harvest now, decrypt later") | Where the ML-KEM ciphertext and key live (output description, address/receiver format, unified address typecode, viewing keys); size about +1 KB per output; fee and ZIP 317 impact; wallet and librustzcash changes; which audited implementation |
| PQ2 | **Quantum recoverability** | Every note is bound to a hash-based secret, so that after an elliptic-curve break the chain can switch to post-quantum spend proofs and holders can recover their funds | Builds on Zcash's Orchard quantum-recoverability research; which secrets are committed and how; what the emergency upgrade looks like; whether any part needs a circuit change now |
| PQ3 | **Post-quantum transparent addresses** | A new transparent address and script type signed with ML-DSA (FIPS 204) or SLH-DSA (FIPS 205) | Scheme choice; script/opcode design versus a new input type; signature sizes (2.4–17 KB) and fees; address encoding (Base58 vs Bech32m); sighash |

**User-experience requirements (user, 2026-12-03): post-quantum must be usable and not too difficult.** The PQ
plan has to meet these, and each design option is judged against them:

- **No extra secrets.** Post-quantum keys are derived from the same wallet seed (ZIP 32-style), so backup and
  restore stay one seed phrase.
- **No user action, by default.** Wallets create post-quantum receivers and addresses automatically. Users
  never choose "PQ or not". Recoverability (PQ2) needs nothing from users unless the emergency upgrade happens,
  and even then recovery is a single wallet action.
- **Addresses stay usable.** The user accepted long unified addresses (about 2,006 characters with ML-KEM-768,
  2026-12-03) in exchange for the simplest sound cryptography. Every wallet must make them painless: QR codes,
  payment links (ZIP 321), copy buttons, and never asking users to type or read an address.
- **Fees stay reasonable.** Larger ciphertexts and signatures must not price out ordinary payments; the plan
  includes the fee (ZIP 317) impact and any adjustment.
- **Tooling does the work.** Wallet libraries (librustzcash), Zallet, the mobile wallet and the RPCs handle PQ
  internally. There is a one-step migration for any pre-PQ funds, and clear status in wallets (e.g. "protected").
- **Exchanges and integrators** get a short integration guide, and the RPC address formats stay consistent.

Out of scope before Mainnet: a fully post-quantum shielded pool (a hash-based proof system to replace Halo2).
It stays a research track. Phase 5 (Mainnet launch) depends on **PQ3 only** (P40); PQ1 and the rest of PQ2 can follow
after launch by network upgrade.

### 3.1 Phase 6: ecosystem (approved 2026-12-03, to be scoped in detail after Phase 3)

Built after the core (Phases 3–4), except the **testnet blockers** (marked ★), which are scoped and built as
**prerequisites of the Phase 5 public testnet** so it isn't delayed.

| Area | Items | Notes |
|---|---|---|
| Mining | ★ A `TcashPoW` Equihash (200,9) CPU/GPU miner; ★ a stratum/pool path (getblocktemplate-based) | Existing Zcash ASIC and GPU miners hard-code `ZcashPoW`, so they can't mine TCASH as-is |
| Network infrastructure | ★ DNS seeders; ★ testnet faucet; ★ block explorer; release binaries and Docker images (built **without** `zcash-networks`, Z11); monitoring dashboards | Seeders are also listed as a user task (§2) |
| Docs and website | Node-operator, miner/pool, exchange-integration (RPCs, address formats, confirmations) and wallet guides; project website (downloads, docs, explorer link, network status, specifications) | Written once addresses, RPC output and PoW are final |
| Mobile light wallet | A Zashi-style mobile wallet on the Phase 4 Zaino fork | Largest item; separate plan |

---

## 4. Minting-critical invariants

**A bug here means silent unlimited minting.** The defences already in Zebra stay untouched (RECON §2.2). Each **[MINT]**
change must preserve the invariants below. Every test runs on **both** the block-verify path and the mempool-reuse path,
and on the finalized path, because those diverge (RECON §2.1, §1.4).

| Invariant | Guarded by (upstream) | Changes that touch it | Tests |
|---|---|---|---|
| **I1.** Coinbase output == block subsidy + (fees − NSM contribution) | `subsidy/check.rs:208-279` | Z3, Z8 | A mined block whose coinbase claims +1 zatoshi too much is rejected, and −1 too little is rejected; same for transparent-only, Ironwood-only and mixed coinbases; with and without fees |
| **I2.** Every chain value pool is ≥ 0 (ZIP 209), and total supply ≤ MAX_MONEY | `value_balance.rs:358-384` | Z3, Z5 | Property test over random valid chains: the Sprout, Sapling and Orchard pools stay exactly 0 and the NSM balance is ≥ 0; supply equals the sum of subsidies minus NSM-held value |
| **I3.** The issuance schedule matches D2 exactly | `subsidy.rs` schedule functions | Z3 | Table test at heights 1, 5,039,999, 5,040,000, era boundaries, and the NSM reissuance height. Closed-form total ≤ 21M |
| **I4.** No Sapling value can enter or leave | new Z5 rule plus ZIP 209 | Z5 | Txs with a Sapling output only, a Sapling spend only, both, and a zero-value Sapling bundle are all rejected in mempool and in a block. A coinbase with a Sapling output is rejected |
| **I5.** No Sprout value: v1–v4 rejected | upstream NU7 gating | Z6 | One tx of each legacy version, mempool and block, at heights 1 and far future |
| **I6.** The Orchard pool stays 0 forever (P4) | NU6.3 rules `check.rs:217-258` | none (assertion only) | Orchard-output tx rejected; coinbase with Orchard rejected; property test on the pool |
| **I7.** Nullifiers are unique across chain, block and tx (Ironwood) | `check/nullifier.rs`, `check.rs:382-415` | none | Duplicate nullifier in one tx, across txs in one block, and against the finalized chain, all rejected. Also checked after a reorg that re-includes a tx |
| **I8.** Proofs and signatures are verified for every Ironwood/transparent spend; the InsecureV1 Orchard verifying key is never selected | `primitives/halo2.rs`, script verifier | Z2, Z3 (NU heights) | Corrupted Halo2 proof, binding signature and spend-auth signature are each rejected; the transparent bad-signature case is rejected; test that the NU→verifying-key era for every TCASH height ≥ 1 is the NU6.3+ key |
| **I9.** Checkpoints never cover unvalidated blocks | `router.rs`, `checkpoint.rs:692-742` | Z2, Z7 | TCASH Mainnet and Regtest ship genesis-only checkpoints; TCASH Testnet ships a list from our fully validating nodes, at least 1,000 blocks below the tip (audit T5, CHANGES T5-CKPT). `tcash_testnet_checkpoints_are_the_shipped_list` pins its last checkpoint and generation tip, so changing the file fails until the new validation run is recorded (release checklist step 1); `tcash_mainnet_and_regtest_checkpoints_are_genesis_only` |
| **I11.** A tx is valid on TCASH only if signed for the TCASH branch ID; signature checks still run on every spend | sighash (ZIP 244), `check.rs:895-915` | L6, Z12 | Zcash-NU7-ID tx rejected on TCASH; TCASH tx rejected on Zcash regtest; a tx with the TCASH ID but signatures computed under the Zcash ID is rejected; transparent and Ironwood variants of each |
| **I10.** Genesis creates no spendable value | `zebra_db/block.rs:755-771`, `block.rs:270` | Z7 | Genesis coinbase value is 0; the value pools after genesis are all 0 |

Each [MINT] commit also gets a written note in CHANGES.md stating the invariant it preserves and the test names.

---

## 5. Genesis procedure

1. Choose a **timestamp headline** (a newspaper-style string proving the chain wasn't pre-mined before a date) and
   a **launch time**. These are your call; I'll prompt for them at Z7.
2. Build the coinbase: a **v4-or-earlier transaction** (genesis is the pre-Overwinter `Genesis` NU, RECON §0.4) with one
   null-prevout input whose script carries height 0 and the headline, and **one zero-value OP_RETURN output**. No value is
   created; genesis outputs are never added to the UTXO set or pools anyway.
3. Header: version 4, prev hash 0, Merkle root, `hashBlockCommitments` reserved/zero as Zebra expects for genesis, launch
   time, `nBits` = PoW limit (P5).
4. Solve Equihash (200,9) with the `TcashPoW` personalization using the L1 solver.
5. `tcash-genesis` prints the block hex and hash. It is **deterministic given its inputs**, and its inputs are committed, so anyone
   can reproduce the genesis.
6. Commit the bytes and hash into zebra-chain for each TCASH network, as Regtest's genesis is embedded today, so nodes don't
   need `submitblock`.
7. Tests: genesis parses, passes the checkpoint verifier, hash matches, value pools are zero after it, block 1 builds on it.
8. Mainnet genesis is generated **last**, after the testnet has run, with fresh timestamps.

---

## 6. Test plan

| Stage | What | Pass criteria |
|---|---|---|
| Unit / property | Per-change tests from §3 and §4, in the same commit | `cargo test` green, plus the full upstream suite equals the S0 baseline |
| TCASH regtest | Single node; mine with `generate` | Every NU = NU7 from height 1; mine 300+ blocks; coinbase to transparent and to Ironwood; spend a matured transparent coinbase (100 blocks) and an immature one (rejected); Ironwood send/receive |
| Invalid-tx suite | Hand-built txs submitted via `sendrawtransaction` **and** inside mined blocks | Rejected: wrong value balance (±1 zatoshi), coinbase overclaim, duplicate nullifier (same tx / same block / chained), Sapling bundle, Orchard-pool inflow, v1–v4 tx, Zcash-branch-personalized PoW, Zcash addresses in miner config, a tx signed for Zcash mainnet |
| Private multi-node testnet | 4–5 nodes (docker-compose), real Equihash mining with the TCASH personalization | Sync from genesis; partition and heal → **reorg** of 10+ blocks; no tx loss beyond orphaned coinbase; value pools identical on every node after the reorg; restart from disk; fresh node syncs |
| Wallet | Orchard-protocol/Ironwood send/receive first through a librustzcash-based test harness (L5 `Parameters`), then Zallet in Phase 4 | Shielded→shielded, transparent→shielded, shielded→transparent; balances match; UA encodes with `tcu…`/`tczu…` |
| Difficulty | Testnet with hashrate swings | No minimum-difficulty blocks accepted after a 450 s gap (RECON §0.3); difficulty adjusts up from the PoW limit |
| Cross-chain isolation | Point a stock Zcash Zebra at a TCASH node, and vice versa | Handshake rejected (magic); addresses rejected each way |

---

## 7. Audit scope

| Priority | Scope | Why |
|---|---|---|
| 1 | Zebra diff: Z2–Z5, Z7, Z8, Z12, plus L6. Especially every `Network::Tcash` match arm (difficulty, subsidy, NU selection, verifying-key era) | Minting and chain-security risk |
| 1 | Economic review of the TCASH subsidy/NSM parameters (I1–I3) and the genesis | Silent inflation and launch fairness |
| 2 | librustzcash diff L1–L5 | Address and key isolation; PoW personalization |
| 2 | Fork-base verification (L0) and the dependency-guard CI | Supply chain |
| 3 | Zallet / Zaino forks (Phase 4) | User funds handling, not consensus |
| Out of scope | orchard, halo2, sapling-crypto, upstream Zebra consensus code we don't modify | Unmodified upstream, audited by Zcash. We inherit both those audits and any upstream bugs, so the security-advisory watch in §2.3 matters |

---

## 8. Needed from you to approve this plan

1. **P2:** yes or no to the unique TCASH branch ID (§1.2).
2. Approve or override the **identity values** (§1.3).
3. **Final go-ahead for Phase 3** (starts at S0/M0: toolchain, baseline, monorepo import; no TCASH changes until L1).
4. When the private `tcash` repo exists, send its URL. I'll add it as a remote but push only when you say so.
5. Later: who opens the SLIP-44 PR, and who runs the DNS seeders (not needed until the public testnet).
