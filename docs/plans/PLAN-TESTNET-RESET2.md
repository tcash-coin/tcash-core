# PLAN-TESTNET-RESET2: one planned TCASH Testnet reset (minimum difficulty, reset rule, PQ3 multisig)

- **Status:** DRAFT for the owner's approval (2026-12-06). Plan only: no code. Nothing here is built before the owner
  answers §9 and approves the plan (CLAUDE.md: no consensus code before an approved plan).
- **Ask:** PLAN P61 (1) and (3), P63 (1); audit AUD1 (`docs/audits/2026-12-04-external-review/REPORT.md`) T2, T4,
  "Batch the Testnet consensus changes", M3, S18. Bundle every Testnet consensus change into **one** planned reset.
- **Related:** P5 (PoW limit 2^251−1), P13 (genesis time close to launch), P14 (Mainnet launch ramp, deferred), P17
  (no tip-age refusal), P47 (reorg window 1,000), Z10 (internal miner), CHANGES T4-G (last reset), T5-CKPT
  (checkpoints), T10a–c (peerless mining opt-in, `mine start` refusal, `tcash node reset`), AUD1-T1 (restore from the
  chain's start), WR1-5 (wallet refuses a node with another genesis), `zebra-utils/src/bin/tcash-genesis/INPUTS.md`.
- **Code read at:** `main` dd4e35574. Line numbers below are at that commit.

Legend: **[CONSENSUS]** = a consensus change. **[WEAKENED]** = an existing consensus check is relaxed.
**[TIGHTENED]** = a check becomes stricter. **[POLICY]** = not consensus (P2P, startup, tooling).
Every TCASH-only behaviour is an explicit `match` arm (CLAUDE.md rule 3); Zcash networks and TCASH Mainnet keep
today's behaviour unless a line says otherwise.

---

## 1. Summary

1. **T2, minimum difficulty, TCASH Testnet only [CONSENSUS] [WEAKENED].** When no block has been found for a set gap
   (recommended 12 × 25 s = 300 s), the next block may be mined at the PoW limit. Unlike Zcash Testnet, such blocks
   **do not reset the real difficulty**: in the difficulty average each one counts as the last real target eased by
   ×1.32 per consecutive limit block (the DAA's own maximum easing per block). The gap is measured from the latest of
   the previous 11 block times, not the parent's, and a block at the PoW limit may be at most 10 minutes ahead of the
   node's clock (2 hours today) **[TIGHTENED]**. Simulated: after a 1,000× hashrate drop the chain recovers in about
   10.5 h with 5-minute blocks meanwhile, against 45 days with no rule; an attacker with free minimum-difficulty
   blocks gets about 13% of blocks and moves the difficulty by about 10%, where Zcash's rule gives about 37,000 blocks in
   6 hours. **TCASH Mainnet: no minimum-difficulty rule** (unchanged). The Mainnet launch ramp stays a separate
   owner question (P14/M3, Q5).
2. **T4, the reset rule [POLICY] + new genesis [MINT-adjacent, CONSENSUS for the new chain].** Each reset gets a new
   P2P magic, a new genesis (INPUTS.md procedure), a checkpoint list back to genesis only, a raised TCASH Testnet
   protocol version (also the minimum peer version), and the TCASH release in the user agent (S18). zebrad compares
   the stored height-0 hash with its built-in genesis and exits with "the TCASH Testnet was reset; run
   `tcash node reset`". The wallet records its chain's genesis and refuses an old-chain database with a plain
   message; `tcash wallet rebuild` rebuilds it from the same seed (AUD1-T1 recovery).
3. **PQ3 k-of-n multisig (P63 (1)) is tested on the new chain from height 1.** Designed in
   `docs/plans/PLAN-PQ3-MULTISIG.md` (being written); this plan only lists the dependency (§5).
4. **Rollout:** v0.1.1 (T10a peerless-mining opt-in, T1 restore) ships first; a private-network rehearsal on the
   Linux test machine; the reset release with a signed `min=` so every `tcash` says "no longer supported"; announcement
   72 h ahead; services (seeders, relays, miners, explorer, faucet, pool, bridge) cut over in a fixed order (§6).

---

## 2. T2: a Testnet-only minimum-difficulty rule

### 2.1 What exists today

**TCASH:** no minimum-difficulty rule on any TCASH network: `minimum_difficulty_spacing_for_height` returns `None`
for `Network::Tcash(_)` (`zebra/zebra-chain/src/parameters/network_upgrade.rs:613-614`). The DAA is ZIP 218 with
N = 102, 25 s spacing, damping 4, at most −16%/+32% timespan per adjustment
(`zebra/zebra-state/src/service/check/difficulty.rs:47-60`). The max-time rule (`nTime ≤ MTP + 90 min`) is enforced
from genesis on TCASH (`zebra-chain/src/parameters/network.rs:372-379`). Blocks more than 2 hours ahead of the node's
clock are rejected (`zebra-chain/src/block/header.rs:107-126`, called from `zebra-consensus/src/block.rs:584,638`).

**Zcash Testnet, as Zebra implements it:**

| Item | Where | Behaviour |
|---|---|---|
| Start height | `network_upgrade.rs:337` `TESTNET_MINIMUM_DIFFICULTY_START_HEIGHT` = 299,188 | No rule below it (ZIP 205/208) |
| Gap | `network_upgrade.rs:327` (×6 before NU7), `:332` (×18 from NU7); `minimum_difficulty_spacing_for_height` `:601-624` | 6 × 150 s = 900 s pre-Blossom, 6 × 75 s = 450 s after Blossom; **post-NU7: 18 × 25 s = 450 s** (zcash/zips#1382 keeps the 450 s threshold when spacing drops to 25 s) |
| Trigger | `is_testnet_min_difficulty_block` `:642-656` | `block.time − parent.time > gap` (strictly greater) |
| Validation | `zebra-state/src/service/check/difficulty.rs:214-237` (`expected_difficulty_threshold`), called by `check.rs:267-321` | When triggered, `nBits` must equal the PoW limit; else `ThresholdBits`. An `assert!` (`:229-232`) requires `Network::Testnet(_)` |
| DAA | `mean_target_difficulty` `:264-293` | **Min-difficulty blocks count in `MeanTarget` at the PoW limit.** Since the mean is over targets, one limit block among 102 dominates it: at 1,000× the limit one such block drops the next difficulty to about 93× |
| Templates | `zebra-state/src/service/read/difficulty.rs:465-560` (`adjust_difficulty_and_time_for_testnet`, gated at `:473-476`); `zebra-rpc/.../get_block_template/precompute.rs:215-228` (template refresh) | Offers a min-difficulty template only once real time is past the gap; Zebra stopped future-dating timestamps for this because it "produced a stream of future-dated minimum-difficulty blocks … depressing the difficulty far below equilibrium" (zcash/zips#1321, comment at `:516-536`) |
| Sync progress | `zebrad/src/components/sync/progress.rs:232-234` | Uses the gap as the expected maximum block interval (logging only) |

### 2.2 Known problems with such rules

- **Bitcoin testnet3, "difficulty reset" and block storms.** testnet3 allows a minimum-difficulty block after a
  20-minute gap. Between retargets a normal block takes the last non-minimum block's bits, but the retarget at each
  2,016-block boundary started from the *last* block's bits; when that block was a minimum-difficulty one, the
  difficulty reset to 1 for a whole period, giving storms of thousands of blocks (BIP 94 motivation).
- **Timestamp gaming.** The trigger reads only timestamps, which the miner chooses. Anyone can claim the gap by
  stamping `parent.time + gap + 1`, up to the node's future limit. Honest miners then stamp real time, which is
  *earlier* than the gamed block (allowed while `> MTP`), so the next gamed block is again only one gap ahead.
  The simulation (§2.5) confirms this: with a parent-based gap an attacker gets a minimum-difficulty block after
  almost every honest block.
- **BIP 94 (testnet4).** Two fixes: the retarget uses the *first* block of the period's bits, so a minimum-difficulty
  block cannot reset the real difficulty; and a timewarp rule (the first block of a period may not be more than 600 s
  before the previous block). The 20-minute exception stays. Reported since (bitcoin-dev "Unbreaking testnet4",
  2025; Bitcoin Core PR #34420, January 2026, closed): CPU-mined minimum-difficulty blocks became roughly 85–90% of
  testnet4 blocks, and a flag-day removal of the exception was proposed. Not verified here beyond those public
  threads; the lesson is that "cannot reset the real difficulty" is necessary but not sufficient: the exception
  itself must be hard to claim early.
- **Zcash Testnet.** Includes minimum-difficulty blocks in the mean (above), so each one cuts the difficulty sharply;
  zcash/zips#1321 records the resulting depression. Zcash's own fix was in Zebra's template code (stop future-dating),
  not in consensus, so a miner that games timestamps still can.

### 2.3 Proposed TCASH Testnet rule (recommended options; alternatives in §9)

All of it in TCASH Testnet arms only. TCASH Mainnet and Regtest: none of it. Zcash networks: unchanged.

1. **Trigger [CONSENSUS] [WEAKENED].** For a TCASH Testnet block at height ≥ 1 (Q4):
   `block.time > R + G`, where `G` = 12 × 25 s = **300 s** (Q2) and `R` = **the latest `time` among the previous 11
   blocks** (Q3; 11 = `POW_MEDIAN_BLOCK_SPAN`, already in the context). Then `nBits` **must** equal the PoW limit
   (`0x2007ffff`, P5). Otherwise `nBits` must equal `ThresholdBits` as today. This relaxes the existing
   "nBits = ThresholdBits" check on TCASH Testnet: **weakened, called out**.
   Using `R` instead of the parent's time stops the interleaving in §2.2: once a gamed block sits in the last 11, the
   next minimum-difficulty claim must be a further gap ahead of it, so gaming accumulates against the future limit.
2. **Future limit for PoW-limit blocks [TIGHTENED].** On TCASH Testnet a block whose `nBits` is the PoW limit (height
   ≥ 1) is rejected if `time > now + 10 min` (all other blocks keep 2 hours). This bounds how far ahead a gamed run
   can go. It is clock-based like the existing 2-hour rule. Honest minimum-difficulty blocks are stamped with real
   time, so this costs an honest miner nothing; nodes with clocks more than 10 minutes slow reject honest
   minimum-difficulty blocks until their clock passes them (risk R3).
3. **DAA treatment [CONSENSUS].** In `MeanTarget` (TCASH Testnet only), a block in the 102-block window whose `nBits`
   is the PoW limit contributes `min(PoWLimit, T × 1.32^k)` instead of the limit, where `T` is the target of the
   nearest earlier block in the 113-block context whose `nBits` is not the PoW limit, and `k` is the number of limit
   blocks from that block up to and including this one. If the context has no non-limit block, it contributes the
   limit (so a new chain, all at the limit, behaves exactly as today). 1.32 = `(100 + POW_MAX_ADJUST_DOWN_PERCENT)/100`,
   the DAA's own largest easing per block. Classifying by "`nBits` is the PoW limit" needs no extra context and is
   deterministic; a normal block whose `ThresholdBits` is legitimately the limit is treated the same way, which changes
   its contribution by at most a factor it would reach anyway (it is capped at the limit). The median-timespan part of
   the DAA is unchanged. Effect: a stall eases the difficulty at the DAA's maximum rate per block while blocks still
   come every ~5 minutes; a single or gamed limit block moves the mean by at most 1.32× of one of 102 entries.
4. **Templates and miners [POLICY].** `getblocktemplate` (`read/difficulty.rs:465-560`) offers a limit-target template
   only when real time is past `R + G` (never future-dated, as today), with `max_time` clamped to `now + 10 min`. The
   internal miner and s-nomp refresh their template when the gap passes (`precompute.rs:215-228` already invalidates a
   standard-difficulty template once `now > max_time`; check s-nomp's `blockRefreshInterval`).
5. **What does not change.** Chain work: a limit block adds almost no work, so a competing normal block at the same
   height wins (expected and harmless). MTP, the 90-minute max-time rule, ZIP 218's window and damping, the PoW limit,
   checkpoints. **TCASH Mainnet: no minimum-difficulty rule** (explicit arm returns `None`, as today).

### 2.4 Mainnet

TCASH Mainnet keeps **no** minimum-difficulty rule (P17's reasoning stands: a Mainnet rule would let anyone mine
cheap blocks after any gap). The Mainnet launch ramp (P14, deferred; AUD1 M3: 544 to 2,585 blocks in the first hour at
10× to 10,000× launch hashrate, against 144 scheduled) and Mainnet's own stall recovery remain separate owner decisions;
this reset's Testnet gives the data P14 asked for (live hashrate swings, plus L5 below). Q5.

### 2.5 Simulation results

`daa.py` (the audit's model of the ZIP 218 DAA) extended with the rule, stochastic block times, 5 seeds, medians;
the extension is described in Appendix A. "Recovered" = the normal difficulty is within 2× of the new hashrate (normal
blocks back under ~50 s). Hashrate in units of "the rate that gives 25 s blocks at the PoW limit". Columns:
**none** = today; **zcash** = Zcash's rule (limit blocks count at the limit); **exclude** = limit blocks left out of
the mean (empty → limit); **decay** = §2.3 (3). Gap reference `R` = latest of 11 (§2.3 (1)).

**Recovery after a hashrate drop:**

| Gap | Scenario | none | zcash | exclude | decay (recommended) |
|---|---|---|---|---|---|
| 150 s (6×25) | 10× drop at 100× | 8.9 h | 0.4 h | 6.2 h | 4.1 h |
| | 100× drop at 100× | 4.5 d | 1.9 h | 23.4 h | 4.3 h |
| | 1,000× drop at 1,000× | 44.9 d | 2.0 h | 11.5 h | 5.0 h |
| **300 s (12×25)** | 10× drop at 100× | 8.9 h | 1.1 h | 7.7 h | **6.8 h** |
| | 100× drop at 100× | 4.5 d | 3.5 h | 36.2 h | **11.5 h** |
| | 1,000× drop at 1,000× | 44.9 d | 3.5 h | 20.5 h | **10.5 h** |
| 450 s (18×25, Zcash post-NU7) | 10× drop at 100× | 8.9 h | 2.0 h | 8.5 h | 8.0 h |
| | 100× drop at 100× | 4.5 d | 5.5 h | 46.2 h | 16.5 h |
| | 1,000× drop at 1,000× | 44.9 d | 5.3 h | 4.1 d | 20.3 h |

The **none** column reproduces the audit's `daa.py` (8.5 h, 4.3 d, 43 d there). With any rule, blocks keep coming at
about one per `G + 25 s / hashrate` during the recovery, so the chain stays usable; "recovered" is when normal
25 s blocks return.

**Steady state (100× equilibrium, 20,000 blocks, no attacker):** at 300 s and 450 s no minimum-difficulty block occurs
by chance (P(gap > 300 s) = e^−12 ≈ 6 × 10^−6 per block, about one in 47 days). At 150 s about 0.23% of blocks are
(45 in 20,000); with **zcash** they pull the difficulty down to 31× and the mean interval to 19.6 s; with **decay** to
87× (no visible effect). Each also invites a reorg race against a normal block at the same height.

**Attacker with free minimum-difficulty blocks** (honest 100× at equilibrium; the attacker publishes a gamed block
whenever the rules allow, right after each honest block; 6 hours, schedule 864 blocks):

| Gap | Future limit | zcash | exclude | decay (recommended) |
|---|---|---|---|---|
| 300 s | 2 h (today) | 63,984 blocks, difficulty → 1.1× | 1,074 blocks, → 48× | 1,477 blocks, → 39× |
| **300 s** | **10 min** | 36,767 blocks, → 2.5× | 895 blocks, → 99.6× | **1,006 blocks (130 gamed), → 89.6×** |
| 150 s | 10 min | 49,327, → 2.0× | 906, → 99.6× | 1,059 (177 gamed), → 88× |
| 450 s | 10 min | 28,068, → 3.2× | 877, → 99.6× | 951 (82 gamed), → 91× |

With the gap measured from the **parent** (Zcash's trigger) at 300 s, 10-minute limit and the decay rule (×4/3 in
that run), the attacker got 435 gamed blocks in 6 hours and pushed the difficulty to 79×: the latest-of-11 reference
cuts the gamed blocks by about 3×. **Zcash's rule is not fit for a public Testnet with free CPU blocks:** every row is a
block storm. **exclude** resists attack best but recovers 2–4× slower than **decay**. **decay** recovers in about half
a day at 300 s and keeps an attack to about 13% of blocks with a ~10% difficulty dip.

Limits of the model: one honest miner with constant hashrate; exponential block times; no propagation delay or reorgs;
the attacker's blocks cost nothing (true at the limit: about one CPU-thread-second per block). L5 and L17 (§8) measure
it on real nodes.

### 2.6 Code sites (T2)

| # | File:line | Change |
|---|---|---|
| 1 | `zebra-chain/src/parameters/network_upgrade.rs:323-337` | New constants: `TCASH_TESTNET_MINIMUM_DIFFICULTY_GAP_MULTIPLIER` (12, Q2), `TCASH_TESTNET_MINIMUM_DIFFICULTY_START_HEIGHT` (1, Q4), `TCASH_TESTNET_MIN_DIFFICULTY_FUTURE_LIMIT` (10 min, Q3), `TCASH_TESTNET_MIN_DIFFICULTY_DECAY_PERCENT` (132, Q1) |
| 2 | `network_upgrade.rs:601-624` | `minimum_difficulty_spacing_for_height`: replace the `(Network::Tcash(_), _) => None` arm (`:613-614`) with a `match params.kind()`: `Testnet` → `Some(25 s × 12)` from height 1; `Mainnet` and `Regtest` → `None` |
| 3 | `network_upgrade.rs:642-656` | `is_testnet_min_difficulty_block` takes the gap reference time; new `min_difficulty_reference_time(network, recent_times)`: Zcash Testnet → parent time (unchanged), TCASH Testnet → max of the previous 11 times. Callers updated |
| 4 | `zebra-state/src/service/check/difficulty.rs:214-237` | `expected_difficulty_threshold`: pass the reference time; replace the `assert!(matches!(.., Network::Testnet(_)))` (`:229-232`) with an exhaustive match that allows Zcash Testnet and TCASH Testnet only |
| 5 | `difficulty.rs:264-293` | `mean_target_difficulty`: TCASH Testnet arm with the decay contribution (§2.3 (3)); Zcash and TCASH Mainnet arms unchanged. Same overflow-safe quotient/remainder sum |
| 6 | `zebra-state/src/service/check.rs:267-321` | No logic change; the doc comment lists the TCASH Testnet rule |
| 7 | `zebra-chain/src/block/header.rs:107-126`, `zebra-consensus/src/block/check.rs:209-215`, `zebra-consensus/src/block.rs:584,638` | Network-aware future limit: TCASH Testnet ∧ height ≥ 1 ∧ `nBits` = PoW limit → `now + 10 min`; else 2 h. Explicit arms |
| 8 | `zebrad/src/components/sync.rs:1935` | Read and test: a `VerifyBlockError::Time` must not mark the block hash permanently invalid or ban an honest peer (clock skew); fix there if it does [POLICY] |
| 9 | `zebra-state/src/service/read/difficulty.rs:457,465-560` | `adjust_difficulty_and_time_for_testnet`: the `match` at `:473-476` gets `Network::Tcash(p) if p.kind() == Testnet`; uses the new reference time; clamps `max_time` of a limit template to `now + 10 min` |
| 10 | `zebra-rpc/src/methods/types/get_block_template/precompute.rs:215-228` | No change expected (gated on `minimum_difficulty_spacing_for_height(..).is_some()`); covered by a test |
| 11 | `zebrad/src/components/sync/progress.rs:232-234` | No change (logging uses the new gap) |
| 12 | `zebra-chain/src/parameters/network/tests/tcash.rs:593-604` | Today asserts `None` on every TCASH network: split into Testnet (`Some(300 s)` from height 1) and Mainnet/Regtest (`None`) |
| 13 | `tcash.rs` tests `:1060-1090` (per-network parameter table) | Expected "min-difficulty spacing" row updated for TCASH Testnet |
| 14 | `zebra-state/src/service/check/difficulty/tests/tcash_testnet.rs` + `tcash_testnet_headers.txt` | Existing replay of first-Testnet headers must still pass (no gap > 300 s in those headers is a limit block, or the fixture gets a note); new tests below |
| 15 | `docs/tcash/mining.md`, `docs/tcash/operators.md` | The rule, the 10-minute clock requirement (NTP), what a stall looks like |

### 2.7 Tests (T2)

- zebra-chain: `tcash_testnet_min_difficulty_spacing` (300 s from height 1; `None` at height 0, on TCASH Mainnet and
  Regtest, and unchanged values on Zcash Mainnet/Testnet/Regtest at the existing boundary heights, extending
  `parameters/tests.rs:464` `minimum_difficulty_spacing_boundaries`).
- zebra-chain: `tcash_min_difficulty_reference_is_latest_of_11` (a parent earlier than a block 5 back: the trigger
  uses the later one; Zcash Testnet still uses the parent).
- zebra-state: `tcash_testnet_gap_allows_limit_bits` (gap 301 s → only the limit is valid; 300 s → only
  `ThresholdBits`; both directions rejected with `InvalidDifficultyThreshold`).
- zebra-state: `tcash_testnet_limit_blocks_decay_in_mean_target` (hand-computed vectors: 1, 3 and 30 consecutive
  limit blocks after a 1,000× window; no non-limit block in context → limit; a new chain at the limit is unchanged
  from today's `expected_difficulty_threshold`).
- zebra-state: `tcash_mainnet_never_takes_min_difficulty` (a 10-hour gap on TCASH Mainnet: limit bits rejected).
- zebra-state: Zcash Testnet vectors (`zebra-chain/src/work/difficulty/tests/vectors.rs:392-460`) unchanged.
- zebra-consensus: `tcash_testnet_limit_block_future_limit` (limit block at now + 9 min accepted, + 11 min rejected;
  a non-limit block at + 1 h 59 min accepted; TCASH Mainnet and Zcash unchanged at 2 h).
- zebra-state read: `adjust_difficulty_and_time_for_testnet` on TCASH Testnet (standard before `R + G`, limit after,
  `max_time ≤ now + 10 min`), mirroring the Zcash tests at `read/difficulty.rs:629-729`.
- zebra-rpc: the precompute cache drops a standard TCASH Testnet template once the gap passes.
- zebrad integration (`internal-miner`): a TCASH Testnet-parameter regtest-style chain whose miner is throttled past
  300 s mines a limit block, and the next normal block's bits follow §2.3 (3).
- Property test: for random windows, the decay mean is between the plain mean of non-limit targets and the limit, and
  equals today's mean when no block is at the limit.

---

## 3. T4: the reset rule

### 3.1 Rule (owner decision P61 (3), details in §9)

Every TCASH Testnet reset changes, together and in one embedding commit: (1) the genesis block, (2) the P2P network
magic, (3) the TCASH Testnet protocol version (current and minimum), (4) the checkpoint list (genesis only). The state
database version is **not** bumped for a reset (the format is the same; the genesis check below detects the old chain).

### 3.2 New genesis [MINT: the genesis creates no value, as T4-G]

Follow `zebra/zebra-utils/src/bin/tcash-genesis/INPUTS.md` ("PQ3 Testnet reset" section; steps 1–7 and the redeploy
steps), generated immediately before the redeploy (P13). Files: `zebra-chain/src/block/genesis/block-tcash-testnet-0.txt`,
`zebra-chain/src/block/genesis/tcash.rs:80` (`TCASH_TESTNET_GENESIS_INPUTS`),
`zebra-chain/src/parameters/network/tcash.rs:29-43` (`TCASH_TESTNET_GENESIS_HASH`),
`zebra-chain/src/block/genesis/tcash/tests.rs`, and also (not in INPUTS.md's list today, to be added to it):
`wallet/backends/zebra/src/chain.rs:741` (WR1-5 test literal), `tools/tcash-testnet-checkpoints.py:40`,
`docs/tcash/operators.md:8,14`, `docs/tcash/website-brief.md` (and the website repo's `BRIEF.md`). INPUTS.md gets a
"Reset 2" section and a table row; the old genesis is recorded.

### 3.3 New magic [POLICY]

`zebra-chain/src/parameters/constants.rs:48` (`magics::TCASH_TESTNET`). Recommended (Q6): derived, not invented:
the first 4 bytes of `BLAKE2b-256(personal "TCASH_TestnetMag", new genesis hash)`; if the result equals any known magic
(Zcash's three, TCASH's other two, Bitcoin's four) or has a zero byte, hash again with a counter. A test pins the
derivation so the constant can be regenerated. Other places that name the magic: `PLAN.md:94` (identity table),
`infra/zeeder/src/config.rs:71` (doc comment; zeeder builds against our Zebra and picks the value up on rebuild),
zeeder's `tcash_zones_crawl_tcash_networks` test, `docs/tcash/operators.md`. s-nomp's P2P block notify is disabled
(`infra/s-nomp/tcash/pool_configs/tcash_testnet.json:50`), so the pool has no magic to change.

**Effect on old nodes:** a node with the old magic cannot complete a handshake with any new node (the message header is
rejected), so it has zero peers. With v0.1.1+ (T10a) it waits and mines nothing; v0.1.0 nodes with the internal miner
on would mine a private chain from their old tip (risk R1, why v0.1.1 must ship first). The node stalls; `tcash`'s
update notice and `doctor` tell the user (§6.2).

### 3.4 Stored-genesis check in zebrad [POLICY] [TIGHTENED startup]

- **Where:** `zebrad/src/commands/start.rs`, right after `zebra_state::init` (`:389-397`) and **before**
  `zebra_consensus::router::init` (`:445`), because the router's background checkpoint check would otherwise panic
  first with "invalid block in state … Delete and re-sync" (`zebra-consensus/src/router.rs:364-376`; with a
  genesis-only list, checkpoint 0 is the new genesis).
- **What:** read `BestChainBlockHash(Height(0))` from the read-only state. If it is `Some(h)` and `h` ≠
  `network.genesis_hash()`, exit (no panic) with a `Report`, by network:
  - TCASH Testnet: "The TCASH Testnet was reset: this node's stored chain (genesis `<h>`) is the old Testnet. Run
    `tcash node reset` (or delete `<state dir>`), then start again. [tcash:network-reset]"
  - TCASH Mainnet and Regtest: same check, wording without "reset" ("this state directory holds another chain").
  - Zcash networks: upstream behaviour (no check), explicit arm.
  The `[tcash:network-reset]` marker is a stable string the CLI matches in the log.
- Replaces today's path, where the commit of the embedded genesis panics with `expect("should validate the embedded
  genesis block")` (`start.rs:792-808`).
- The non-finalized backup lives under the state cache dir (`zebra-state/src/config.rs:163-171`), so `tcash node
  reset` (deletes `node/<network>/state/`) clears it too. The peer cache (`node/<network>/`) is kept; old addresses
  fail the handshake and age out.

### 3.5 Protocol version, minimum peer version, user agent (S18) [POLICY]

- Today one constant serves every network: `CURRENT_NETWORK_PROTOCOL_VERSION` = 170,190
  (`zebra-network/src/constants.rs:419`), sent in the handshake (`zebra-network/src/peer/handshake.rs:743`), used to
  negotiate (`:880`) and reported by RPCs (`zebra-rpc/src/methods.rs:1372,3320`); TCASH's minimum equals it
  (`constants.rs:520-524`).
- **Change:** a per-network current version, `constants::current_protocol_version(&Network)`: Zcash networks →
  170,190 (unchanged); TCASH Mainnet and Regtest → 170,190 (unchanged until Mainnet); **TCASH Testnet → 170,200 + reset
  number (170,202 for this reset)** (Q7). `INITIAL_MIN_NETWORK_PROTOCOL_VERSION[TcashTestnet]` = that value, so a
  relay refuses older TCASH Testnet releases even if they somehow had the new magic. Call sites: handshake `:743`,
  `:880`, RPC `:1372`, `:3320`, the peer-set tests that use the constant.
- **User agent** (`zebrad/src/application.rs:194-197`, today `/Zebra:<zebra version>/`): TCASH networks send
  `/TcashZebra:<tcash release>/Zebra:<zebra version>/`, e.g. `/TcashZebra:0.2.0-testnet/Zebra:7.2.0/` (Q8; PLAN §1.3
  names `/TcashZebra:<ver>/`). The release comes from `TCASH_VERSION`, which `release/build.sh:68` already passes into
  the build container: read it with `option_env!` at compile time, `dev` when absent (reproducibility unaffected: same
  inputs, same string). Zcash networks keep `/Zebra:<ver>/`. The user agent is passed at `start.rs:435,558`.
- **Relays and `doctor` [POLICY]:** a relay logs at `info` the user agents and versions of refused peers (one line per
  distinct version per hour), so the project sees how many old nodes remain. `tcash doctor` warns when connected peers
  advertise a newer TCASH release than the local one (AUD1 decision 8, Q15).

### 3.6 Checkpoints (T5-CKPT) [WEAKENED until regenerated]

`zebra-chain/src/parameters/checkpoint/tcash-test-checkpoints.txt` back to the single line `0 <new genesis hash>`;
`zebra-chain/src/parameters/network/tests/tcash.rs:397-401` (`TCASH_TESTNET_LAST_CHECKPOINT` = `(0, "<hash>")`,
`TCASH_TESTNET_CHECKPOINTS_GENERATED_AT_TIP` = 1,000), as INPUTS.md step 7 says. **Called out:** until the list is
regenerated at the next release, a fresh node has no checkpoint anchor on the new chain (the T5 exposure is back for
that window); the minimum-difficulty rule does not make a fake chain cheaper (a fake chain from genesis was already all
limit blocks). Regenerate the list (`tools/tcash-testnet-checkpoints.py`, RELEASING checklist step 1) in the first
release after the new chain is 1,400+ blocks deep, and say so in the release notes.

### 3.7 The CLI and the wallet across a reset [POLICY, tooling and wallet]

**Today:** `tcash node reset [--yes]` stops wallet and node and deletes `node/<network>/state/` only
(`cli/tcash-core/src/node.rs:438-452`; CLI `cli/tcash/src/commands.rs:397-428`, warning text `:62-76`). The wallet
binary refuses a node with another genesis (WR1-5, `wallet/backends/zebra/src/chain.rs:149-155,228-240`), but a
**new** wallet binary with an **old-chain** wallet database is not detected: its scanned blocks and notes are the old
chain's, the fork search walks back to the birthday and stops with `WalletDivergedBelowBirthday`
(`wallet/zallet-core/src/components/sync.rs:979-1006`), and the CLI then reports "not running".

**Why the wallet must be rebuilt:** every note, UTXO, transaction and scanned block in it belongs to the old chain;
none exists on the new one. The seed, accounts and addresses are still good: the same seed gives the same addresses on
the new chain (Testnet coins do not carry over).

**Changes:**

1. **Wallet records its chain [POLICY].** `tcash-wallet` stores the genesis hash in its database at creation (an
   `ext_zallet_*` row; migration fills it for existing wallets from the node's `getblockhash 0` on the first start
   where the wallet's own block 1 hash matches the node, else leaves it unknown). At startup, after WR1-5's check
   (`check_consensus_compatibility`), a stored genesis ≠ the node's → refuse with "this wallet was made on another
   chain (the TCASH Testnet was reset): run `tcash wallet rebuild`". Files: `wallet/zallet-core/src/components/chain.rs`,
   `components/database` migrations, `backends/zebra/src/chain.rs`.
2. **`tcash wallet rebuild [--yes]` (new).** Stops the wallet; reads the phrase offline through
   `tcash-wallet export-mnemonic --armor` (as `cli/tcash-core/src/wallet.rs:639` does) and decrypts it in memory;
   moves `wallet/<network>/` to `wallet/<network>.before-reset-<old genesis 8 hex>/` (kept, never deleted); runs the
   `init --restore` path with the phrase in memory (no file written); the account is recovered from height 1
   (AUD1-T1) and PQ3 addresses by the gap limit (WPQ-9). Refuses (exit 8) without `--yes` and no terminal. A wallet with
   imported standalone keys: rebuild warns that imported keys must be re-imported (list them).
3. **`tcash node start` and `status`.** When zebrad exits early and its log tail contains `[tcash:network-reset]`, the
   CLI returns a new error `network_reset` (next free exit code; 19 at `cli/tcash-core/src/error.rs:75,98,122`) with
   the hint `tcash node reset --yes && tcash wallet rebuild --yes && tcash node start`. `doctor` gets a `chain` check
   (node genesis vs the installed release's, wallet genesis vs node's).
4. **`tcash node reset`.** When it is run because of a reset (marker seen, or the wallet's stored genesis differs from
   the new node's), its `next_steps` include `tcash wallet rebuild`; otherwise unchanged (T10c's reasoning stands).
5. **Agents.** `cli/AGENTS.md` and `cli/SCHEMA.md`: a "Testnet reset" section with the exact three commands and the
   new exit code.

### 3.8 Tests (T4)

- zebra-chain: `tcash_testnet_magic_is_derived_from_genesis` (derivation reproduces the constant; differs from every
  known magic); identity table test updated.
- zebra-network: `tcash_testnet_protocol_version_is_raised` (TCASH Testnet current = minimum = 170,202; Zcash and TCASH
  Mainnet/Regtest unchanged); handshake test: a TCASH Testnet peer at 170,190 is refused; a Zcash Testnet handshake is
  unchanged.
- zebrad: `user_agent_names_the_tcash_release` (TCASH networks with and without `TCASH_VERSION`; Zcash unchanged).
- zebrad integration: `tcash_testnet_old_chain_state_exits_with_reset_message` (a state directory holding the
  previous genesis: exit non-zero, no panic, the message and marker in stderr, nothing written to the state);
  `…_same_chain_starts` (control).
- zebra-consensus: the router's checkpoint task does not panic on a fresh state with a genesis-only list.
- wallet: `stored_genesis_mismatch_refuses_start` (unit, pure decision function), migration test
  (`tcash_wallet_genesis` filled / left unknown), error-path test that the migration's writes roll back together.
- cli: `wallet_rebuild_keeps_the_old_wallet_and_restores_the_seed` (fake wallet dir, mock `export-mnemonic`; old dir
  moved, never deleted; no phrase written to disk; `--yes` required); `node_start_maps_reset_marker_to_network_reset`;
  `doctor_chain_check`; `schema_lists_every_exit_code` extended.
- E2E (`tools/tcash-cli-regtest-e2e.sh`, TCASH Regtest with two genesis builds is not possible, so on the Linux test
  machine as L8, §8).

---

## 4. Batched consensus changes at this reset

| Item | Source | Status for this reset |
|---|---|---|
| T2 minimum difficulty | §2 | This plan |
| PQ3 k-of-n multisig | P63 (1), `PLAN-PQ3-MULTISIG.md` | Separate plan; dependency in §5 |
| Orchard bundles (external C-09, AUD1 M11) | Audit "Batch the Testnet consensus changes" | Owner decision before the reset (Q11): if anything changes, it lands here too |
| Shielded coinbase maturity / forbidding shielded coinbase (AUD1 M5) | same | Same (Q11) |
| New genesis, magic, protocol version, checkpoints | §3 | This plan |

---

## 5. Dependency on the PQ3 multisig plan (P63 (1))

Not designed here. The reset depends on `docs/plans/PLAN-PQ3-MULTISIG.md` for:

1. **Approval** of that plan (sizes, sighash binding, cost weight, mempool policy, P63) before its code starts.
2. **Its consensus code merged** with CHANGES rows, active on TCASH Testnet **from height 1 of the new chain** (as it
   will be on Mainnet from the first block), and its Linux test record.
3. **Its state-format change, if any.** If multisig adds a UTXO kind and bumps `DATABASE_FORMAT_VERSION`
   (`zebra-state/src/constants.rs:37`, now 31), the reset release carries that bump; §3.1's "no bump for a reset"
   still holds for the reset itself.
4. **Wallet and CLI support** enough to test it on the new chain: create a k-of-n `tcpq` output, spend it with k
   signatures (at least through RPC; PCZT offline signing is P63 (2), not a reset dependency).
5. **Explorer and indexer** decoding of the new output kind (explorer v2 backend, `tcpq` index), so Testnet users can
   see it.
6. **Its test vectors** included in the rehearsal (§6.4).

If the multisig plan slips, Q10 decides whether the reset waits.

---

## 6. Coordinated rollout

### 6.1 Order

1. **v0.1.1** ships first and at least 7 days before the reset (Q13): T10a (peerless mining opt-in: normal miners
   wait for peers, so an un-upgraded-at-reset v0.1.1 miner stalls instead of mining a private chain), T10b/c, AUD1-T1
   restore, the update check. Its release notes announce the coming reset.
2. **Code complete** for this plan and the multisig plan; full Linux suites; reviews.
3. **Rehearsal** on a private network (§6.4). Fixes, repeat until clean.
4. **Announcement, 72 h ahead:** website banner and Testnet page, release notes draft, Telegram, explorer banner,
   faucet and bridge notices: date and hour (UTC), what users run, that Testnet coins do not carry over, that
   wallets are rebuilt from the same seed.
5. **Reset day (one operator session, Linux test machine):**
   1. Pause the bridge (deposits and withdrawals), the faucet and the pool (stratum closed).
   2. Generate the genesis (INPUTS.md, P13), derive the magic, make the embedding commit, build the release
      reproducibly (two machines), sign `SHA256SUMS` with **`min=<this release>`** (so every older `tcash` shows "no
      longer supported", `cli/tcash-core/src/update_check.rs`), build and push the image, publish (tcash-core commit,
      GitHub release, image digest).
   3. Stop and wipe the old chain on every project node (INPUTS.md redeploy step 3); deploy the new build to the
      **bootstrap miner** first (with `tcash_testnet_solo_bootstrap`, T10a), let it mine ~20 blocks.
   4. Relays (raise the inbound limit as T10 recommends) and seeders (zeeder rebuilt against the new Zebra, so it
      speaks the new magic and version); check DNS returns new relays.
   5. Second project miner; check every node reports the same `bestblockhash` (operators.md §4).
   6. Explorer: wipe and reindex from genesis (the backend refuses an index of another chain,
      `infra/explorer/README.md:179-181`); banner "Testnet reset on <date>, genesis `<hash>`".
   7. Faucet: `tcash wallet rebuild`; fund from the project miners' early coinbase once mature; limits reset.
   8. Pool: clear s-nomp's Redis state (shares, blocks, balances), restart against the new node; payouts stay off.
   9. Bridge: §6.3.
   10. Publish the release notes and website update; un-pause services; watch alerting for 24 h.
6. **Follow-up release** with a regenerated checkpoint list once the chain is 1,400+ blocks deep (§3.6).

### 6.2 How users learn, and what old nodes do

| User | What happens | What tells them |
|---|---|---|
| `tcash` (any version with the update check) | Daily check finds the release; signed `min=` above the installed version | "this version of tcash (vX) is no longer supported: vY is available; run `tcash update`", in every command's output and JSON (`update_available.supported = false`) |
| Old zebrad (any) | Old magic: no handshake with new nodes, 0 peers, stalls. v0.1.1+: its miner waits. v0.1.0 with the internal miner: mines a private chain from the old tip (R1) | `tcash doctor` (no peers), update notice, website, explorer banner |
| New zebrad on old state | Exits at start with the reset message and marker (§3.4) | The message; `tcash node start` returns `network_reset` with the three commands |
| Wallet | New wallet + old DB refuses with "run `tcash wallet rebuild`" (§3.7) | Same |
| Docker users | Image tag `:testnet` moves to the new release; old containers stall; a new container on an old volume exits with the reset message | Release notes, image README: `docker run … tcash node reset` equivalent (delete the volume's `state/`) |
| Bare-zebrad operators | Same as new zebrad on old state | `docs/tcash/operators.md` "Testnet reset" section (new), release notes |

Release notes (`release/RELEASE-NOTES-TEMPLATE.md`) get a "Testnet reset" section: new genesis and magic, the three
commands, Docker and bare-zebrad steps, the minimum-difficulty rule in one paragraph, "Testnet coins do not carry over".

### 6.3 The bridge's Testnet state

The bridge (separate repo and session, bridge.tcash.one) holds Testnet deposits in its `tcash-wallet` and a record
of deposits and withdrawals, and a counterpart on the other chain's test network. At the reset every Testnet-side
balance and deposit address history becomes void. Recommended (Q12): pause before the reset; after it, rebuild the
bridge wallet (`tcash wallet rebuild`, its seed-restore rehearsal already exists), reset its database, and reset the
counterpart side (redeploy or reset the test token so no wrapped balance stays unbacked); announce that bridged test
balances are not carried over. The bridge session owns the steps; this plan only fixes the order (paused at step
5.1, back at step 5.10) and needs from it: a written checklist in its repo, and the v0.1.1 wallet items it depends on
(CLAUDE.md "v0.1.1 wallet items") landed first.

### 6.4 Rehearsal on a private network (Linux test machine)

A rehearsal branch builds the candidate with a **throwaway** genesis and magic (never published), so no public node can
peer with it; nodes use explicit `initial_peers` only, firewalled from the internet.

1. Start an "old" network with the current release (v0.1.1): 1 bootstrap miner, 2 relays, 1 user node with
   `tcash` + wallet holding funds, 1 Docker node, explorer, faucet, pool. Mine 1,200 blocks.
2. Perform §6.1 step 5 exactly, from the written runbook, timing each step.
3. On the user node: run the old `tcash` (update notice with `min=` from a local signed release directory), then
   `tcash update`, `node start` (expect `network_reset`), `node reset --yes`, `wallet rebuild --yes`, `node start`;
   check addresses are unchanged and the old wallet directory is kept. Docker node: same with the image.
4. Leave one v0.1.0 node and one v0.1.1 node un-upgraded: record what they show (L8).
5. Exercise the minimum-difficulty rule live: L5 and L17 (§8) on the rehearsal network.
6. Multisig: run its plan's Testnet test vectors on the rehearsal chain.
7. Record the result in the operations notes; fix anything found; repeat until a clean run.

---

## 7. Risks

| # | Risk | Mitigation |
|---|---|---|
| R1 | v0.1.0 nodes with the internal miner lose all peers at the reset and mine a private chain (pre-T10a behaviour), showing users coins that do not exist | v0.1.1 ≥ 7 days before; announcement; signed `min=`; nothing else can reach a v0.1.0 node with the old magic |
| R2 | The minimum-difficulty rule is gamed (CPU blocks with future timestamps) | Latest-of-11 reference, 10-minute future limit, decay in the mean (§2.5: ~13% of blocks, ~10% dip); monitor the share of limit blocks; owner can revisit at the next reset |
| R3 | Clock-based 10-minute limit: nodes with slow clocks reject honest limit blocks for a while; a `Time` error might be cached as invalid | NTP in operator docs and `doctor` (clock check against peers' times); code site 8 checks and fixes caching; L19 measures it |
| R4 | A consensus mistake in the new DAA arm splits the Testnet | Hand-computed vectors, property test, Zcash vectors unchanged, rehearsal, all nodes on one build; Testnet only |
| R5 | Checkpoint anchor gone until regenerated (T5 exposure) | Short window; regenerate in the first follow-up release (§3.6) |
| R6 | Users lose track of the wallet after rebuild (imported keys, moved directory) | Old directory kept and named; rebuild lists imported keys; same seed, same addresses |
| R7 | The multisig plan slips and holds the reset, leaving T2 open (stall risk) | Project miners stay on call as rescue hashrate (P61 (1)); Q10 fallback |
| R8 | Bridge test balances on the counterpart chain stay unbacked | §6.3, Q12 |
| R9 | Third-party miners/pools ignore the 10-minute limit or stamp ahead, producing rejected limit blocks | Release notes; s-nomp and nheqminer use the template's `curtime`; L17 with s-nomp |
| R10 | Zcash behaviour accidentally changed by new shared code (protocol version, future limit, reference time) | Explicit arms; tests that Zcash values are unchanged; the full Zebra suite with `zcash-networks` |

---

## 8. Tests on the Linux test machine

All on release binaries, on the rehearsal network unless stated. Numbering continues AUD1 §7.

| Id | Test | Pass / record |
|---|---|---|
| L5 (extended) | Difficulty: mine to equilibrium with N threads, cut to N/10 and N/100; with the rule on | Time to recover and max block interval vs §2.5 (decision input) |
| L8 (extended) | Reset: old state + new build; old build vs new peers; new wallet + old DB; `doctor --json`; Docker volume | Exact messages, exit codes, `network_reset`; no panic |
| L17 (new) | Gaming: a script that submits limit-target blocks stamped `R + G + 1` after every honest block, and a variant stamping 9 and 11 minutes ahead, while N honest threads mine (internal miner and s-nomp + nheqminer) | Share of gamed blocks, lowest difficulty, blocks per hour vs §2.5; 11-minute blocks rejected everywhere |
| L18 (new) | Full rehearsal (§6.4) | Clean runbook run; times per step |
| L19 (new) | Clock skew: one node 9 and 15 minutes slow during a stall | Rejected limit blocks are accepted once its clock passes them; no peer bans; no permanent split |
| — | Full Zebra suite, librustzcash, CLI, wallet suites at the release commit (CLAUDE.md "Testing") | 0 failures on Linux x86-64 |

---

## 9. Owner decisions (multiple choice, recommended first)

**Q1. How do minimum-difficulty blocks count in the difficulty average (TCASH Testnet)?** [CONSENSUS]
- (a) **Recommended:** decay: each counts as the last real target × 1.32 per consecutive limit block (the DAA's own
  maximum easing), capped at the limit. Recovers a 1,000× drop in ~10.5 h at a 300 s gap; an attacker gets ~13% of
  blocks and a ~10% difficulty dip.
- (b) Exclude them from the average (all-limit window → limit). Most attack-resistant (~0% dip); recovery 1–4 days.
- (c) As Zcash Testnet: they count at the PoW limit. Fastest recovery (~3.5 h) but block storms: 28,000–64,000 blocks
  in 6 h under attack, and difficulty dips from chance gaps.

**Q2. The gap after which a block may be mined at the PoW limit (TCASH Testnet)?** [CONSENSUS]
- (a) **Recommended:** 12 × 25 s = 300 s. Never triggered by chance at equilibrium (about once in 47 days); stall
  blocks every ~5 min; recovery ~10–12 h.
- (b) 6 × 25 s = 150 s. Fastest recovery (~4–5 h), blocks every ~2.5 min in a stall, but ~0.2% of blocks trigger by
  chance (reorg races) and attackers get slightly more blocks.
- (c) 18 × 25 s = 450 s (Zcash Testnet's post-NU7 value). Slowest recovery (~16–20 h).

**Q3. Protection against timestamp gaming (testnet4-style)?** [CONSENSUS; (a) TIGHTENED + clock-based]
- (a) **Recommended:** measure the gap from the latest of the previous 11 block times, and allow a PoW-limit block at
  most 10 minutes ahead of the node's clock (others keep 2 hours).
- (b) Latest-of-11 only, keep the 2-hour limit everywhere (no new clock rule; under attack the difficulty dips to
  ~39× of 100×, 1,477 blocks in 6 h).
- (c) Zcash's trigger (parent time) and 2 hours (attackers claim a gamed block after almost every honest block).

**Q4. From which height is the rule active on the new Testnet?** [CONSENSUS]
- (a) **Recommended:** from height 1 (a new chain is at the limit anyway; it covers a stall early in the chain).
- (b) From height 1,000 (once the reorg window is full).

**Q5. Mainnet: minimum difficulty and the launch ramp (P14, AUD1 M3)?** [CONSENSUS, Mainnet]
- (a) **Recommended:** no minimum-difficulty rule on Mainnet (as now); keep P14 deferred and decide it with data from
  this Testnet (L5, live swings) before Mainnet genesis, together with Mainnet's own stall recovery.
- (b) Decide the launch ramp now (options from P14: keep ZIP 218, a lower initial limit, a shorter early window, a
  slow start) and leave stall recovery open.
- (c) Give Mainnet the same rule as Testnet (not recommended: anyone could mine cheap Mainnet blocks after a gap).

**Q6. How is the new network magic chosen?** [POLICY]
- (a) **Recommended:** derived from the new genesis hash (BLAKE2b, first 4 bytes, re-derived on a collision), pinned
  by a test.
- (b) Random bytes chosen at the reset and recorded in INPUTS.md.

**Q7. Protocol version at each reset?** [POLICY]
- (a) **Recommended:** TCASH Testnet current = minimum = 170,200 + reset number (170,202 now); Zcash and TCASH
  Mainnet/Regtest unchanged.
- (b) Magic only, no protocol version change.

**Q8. User agent on TCASH networks?** [POLICY]
- (a) **Recommended:** `/TcashZebra:<tcash release>/Zebra:<zebra version>/`.
- (b) `/TcashZebra:<tcash release>/` only.

**Q9. The wallet across a reset?** [POLICY]
- (a) **Recommended:** the wallet records its chain's genesis and refuses an old-chain database; new
  `tcash wallet rebuild` moves the old wallet aside and restores the same seed from height 1.
- (b) Manual instructions only (today's `node reset` warning text).

**Q10. If the PQ3 multisig plan is not ready when T2/T4 are?**
- (a) **Recommended:** the reset waits for multisig (one reset, P63), with project miners as rescue hashrate meanwhile.
- (b) Reset when T2/T4 are ready; multisig at a later reset.
- (c) Reset when T2/T4 are ready; activate multisig later on Testnet at an activation height (no reset, but Testnet
  then differs from Mainnet, where it is active from the first block).

**Q11. The other audit consensus items (Orchard bundles C-09/M11; shielded coinbase M5)?**
- (a) **Recommended:** decide both before the reset; any consensus change lands in this reset.
- (b) Leave them out of this reset.

**Q12. The bridge's Testnet balances?**
- (a) **Recommended:** pause, reset both sides, announce that bridged test balances are not carried over.
- (b) Snapshot and re-credit users on the new chain (manual, from the faucet).

**Q13. Timing?**
- (a) **Recommended:** v0.1.1 first, the reset at least 7 days later, announced 72 h ahead, after a clean rehearsal.
- (b) One release that is both v0.1.1 and the reset.

**Q14. The old chain after the reset?**
- (a) **Recommended:** stop every project node on it at the reset; no archive.
- (b) Keep a read-only explorer of the old chain for 2 weeks.

**Q15. Telling Testnet nodes they are out of date (AUD1 decision 8)?** [POLICY]
- (a) **Recommended:** relays log refused versions; `tcash doctor` warns when peers run a newer TCASH release;
  end-of-support stays off on Testnet.
- (b) Also enable an end-of-support halt on Testnet.

---

## 10. Consensus and weakened-check summary (for the CHANGES rows when built)

| Change | Networks | Kind |
|---|---|---|
| `nBits` may be the PoW limit after a 300 s gap from the latest of 11 times | TCASH Testnet | [CONSENSUS] **[WEAKENED]**: relaxes "nBits = ThresholdBits" |
| `MeanTarget` decay for PoW-limit blocks | TCASH Testnet | [CONSENSUS] |
| PoW-limit blocks at most 10 min in the future | TCASH Testnet | [TIGHTENED], clock-based |
| New genesis | TCASH Testnet | [CONSENSUS] new chain; [MINT]-style check that it creates no value |
| Checkpoints back to genesis only | TCASH Testnet | **[WEAKENED]** sync anchor until regenerated |
| New magic, protocol version, minimum peer version, user agent | TCASH Testnet (version, magic); all TCASH (user agent) | [POLICY] |
| Stored-genesis exit; wallet genesis check | TCASH networks | [POLICY], stricter startup |
| PQ3 multisig | TCASH Testnet and Mainnet | [CONSENSUS], its own plan |
| Zcash networks, TCASH Mainnet difficulty | — | Unchanged |

---

## Appendix A. `daa.py` extension (patch description; not committed)

Applied to `docs/audits/2026-12-04-external-review/daa.py`; the same numbers come from a scratch copy run on
2026-12-06.

1. **State per block:** `times`, `bits` (target as a fraction of the limit), and for the chain start a history of
   113 blocks at equilibrium `K` (targets `LIMIT/K`, times 25 s apart) instead of warming up.
2. **Mean target by mode:**
   ```
   none, zcash: mean(bits[-102:])
   exclude:     mean(b for b in bits[-102:] if b < LIMIT) or LIMIT
   decay:       mean(daa[-102:]) where daa[i] = bits[i] if bits[i] < LIMIT
                else min(LIMIT, last_nonlimit_target_within_113 * 1.32**run)   # LIMIT if none
   threshold = min(LIMIT, mean / AWT * clamp(AWT + (median_timespan - AWT)/4, 0.84*AWT, 1.32*AWT))
   ```
3. **Gap reference:** `R = times[-1]` (parent, Zcash) or `max(times[-11:])` (recommended).
4. **Honest block:** draw `x ~ Exp(25 * LIMIT / threshold / hashrate)`. If `x <= R + G - wall`: normal block at
   `wall + x`, stamped `max(wall, MTP + 1)`. Otherwise wait to `R + G`, draw `y ~ Exp(25 / hashrate)` at the limit,
   stamp `max(wall, MTP + 1)`, `bits = LIMIT`. Every stamp capped at `MTP + 5400`. (`none` mode: no gap.)
5. **Scenarios:** (B) start at equilibrium `K`, hashrate `K/D` from t = 0, stop when `LIMIT/threshold <= 2 *
   hashrate`, report hours (median of seeds 0–4); (E) equilibrium for 20,000 blocks: count limit blocks, lowest
   normal difficulty, mean interval; (X) attack: before each honest block, the attacker adds a limit block stamped
   `max(R + G + 1, MTP + 1)` if that is `<= wall + F` and `<= MTP + 5400`; 6 hours; count blocks, gamed blocks, lowest
   difficulty. `F` = 7,200 s (today) or 600 s (Q3 (a)).
6. **Runs:** gaps 150/300/450 s; modes none/zcash/exclude/decay; reference parent and latest-of-11; decay factor 1.32
   (and 4/3 in an earlier run, same picture). Python 3, about 4 minutes per gap.
