# TCASH independent audit, 2026-12-03 (Fable)

> **Editor's note (before publication):** descriptions of the team's own Testnet deployment (how credentials
> travelled, network segmentation and firewall state) were removed from FA-08, FA-10, FA-11 and FA-18. The findings,
> their severity, the evidence and the recommended fixes are unchanged. Some files cited here (the website brief,
> the infrastructure guide, the as-deployed configs) are internal and not part of the public repository.

Branch `audit/fable-2026-12-03`, based on `main` at `8c89636c2`. Scope: what is on `main`, plus the PQ plan and the
PQ3 spec. The PQ3 code is not on `main` and was not reviewed.

**How this was done, and its limits.** One lead reviewer read the Zebra consensus diff against the v7.2.0 import
(`c61ae045b`). Three parallel reviewers covered (a) wallets, keys and addresses, (b) infrastructure and supply chain,
(c) the post-quantum design. The lead re-read the code or text behind each of their main findings before including it.
Almost everything here is from reading source and diffs. **Only one test was built and run** (FA-01); the machine was
shared, so the existing suites were not re-run and the Linux results in `verification/` were taken as reported. No live
host, DNS record or Cloudflare setting was touched or queried, so anything about deployed state is unconfirmed.

No production code, config or doc was changed. One test function was added
(`zebra/zebra-rpc/src/methods/types/get_block_template/tests.rs`, `audit_tcash_mainnet_can_resume_mining_after_a_stall`).
It fails on purpose.

## 1. Executive summary

No inflation, replay or chain-split defect was found in the code on `main`. The issuance schedule, branch ID rule,
PoW personalization, Sapling rejection and genesis handling match their CHANGES.md claims as far as reading can show.
The five most important findings:

1. **TCASH Mainnet can stop for good after one long block gap (FA-01, High).** A TCASH Mainnet node refuses to build a
   block template when the tip is more than 125 minutes old. The internal miner uses the same check. TCASH has no
   minimum-difficulty rule and no second node implementation, so if hash rate drops sharply (or an attacker pushes
   difficulty up and leaves), no stock node can mine the next block. The same rule blocks launch if the Mainnet genesis
   is more than 125 minutes old when mining starts. Proven by a failing test.
2. **The PQ3 spec does not say that post-quantum coinbase outputs count towards the block reward check (FA-02, design
   stage, would be Critical).** Today's check sums only legacy outputs. If PQ outputs are added as a new field and that
   function is not changed, a miner could pay itself any amount. The spec's test list has no case for it.
3. **Two options in the PQ plans would let a third party redirect or burn funds if chosen or implemented literally
   (FA-03, FA-04, design stage).** Open point Q-PQ3-4 option (b) leaves PQ outputs out of shielded and legacy
   signatures. The PQ1 invariant I12 and its planned test accept a ciphertext field covered only by the auth digest.
4. **The recoverability claims are stronger than the design (FA-06, Medium).** Recovery only protects funds if the
   freeze happens before anyone uses the break; after that, forged notes pass the recovery statement and compete for
   the pool. The recovery proof system does not exist yet. Website brief §6 says recorded transactions "can't be
   decrypted later" and that holders "can still … recover their funds", which the approved design does not support.
5. **The Testnet stats path sends a full-RPC credential across the network (FA-08, Medium/Low),** and
   several guard scripts and docs claim more than they check (FA-12).

## 2. Findings

Severity: Critical = loss of funds, inflation or chain split; High = consensus divergence, node DoS or privacy loss.
"Design stage" means no code exists yet; the severity is what it would be if implemented as written.
"Evidence" says how each finding was established: **run** (test executed), **code** (lead read the code),
**reviewer** (parallel reviewer's reading, lead spot-checked the cited lines), **text** (document quote checked).

| Id | Severity | Area | Where | Finding and failure scenario | Evidence | Recommended fix |
|---|---|---|---|---|---|---|
| FA-01 | **High** | Zebra mining policy (Z2 site "stale-tip refusal") | `zebra/zebra-rpc/src/methods/types/get_block_template.rs:1070-1081` (`check_synced_to_tip`), `constants.rs:39` (`MAX_TIME_SINCE_CHAIN_TIP` = 7,500 s); `zebrad/src/components/mempool.rs:102-124` | Z2 extended Zcash Mainnet's "tip must be recent" rule to TCASH Mainnet. When the best tip's header time is over 125 min old, `getblocktemplate` returns "Zebra has not synced to the chain tip" and the mempool turns off. The internal miner calls the same RPC path. TCASH Mainnet has no minimum-difficulty rule (by design) and Zebra is the only node, so nobody can produce the next block with stock software. After a longer stall even one rescue block does not help: the max-block-time rule (enforced from genesis) caps its time at median-time-past + 90 min, so the new tip is still "stale". **Scenarios:** (1) hash rate falls ~300× (expected gap 25 s × 300 = 7,500 s); (2) an attacker rents hash rate far above the honest network, raises difficulty for under an hour, then leaves; (3) launch: a Mainnet genesis older than 125 min can't be mined on. Upstream's own comment says test networks are exempt "so miners can restart a network that has stalled". | **run**: `audit_tcash_mainnet_can_resume_mining_after_a_stall` fails with both refusals (`cargo test --locked -p zebra-rpc --lib -- audit_tcash_mainnet`). The repo's own `tcash_mining_sync_requirements` pins the refusal as intended. The attack probabilities are my estimate, not measured | Owner decision (consensus-adjacent policy). Options: drop the tip-age condition on TCASH Mainnet and keep only `is_close_to_tip`; or keep it but exempt a node with peers that all report the same tip. Decide together with P14. Add the genesis-age limit to the launch checklist either way |
| FA-02 | Design stage, **Critical if built as written** [MINT] | PQ3 spec | `docs/plans/PLAN-PQ3-SPEC.md` §3 rule 2 (line 97), §10 (line 212), §13 PQ-Z1–Z3 (line 253); code: `zebra/zebra-chain/src/parameters/network/subsidy/check.rs:216-245` | Rule 2 allows PQ coinbase outputs. `miner_fees_are_valid` sums `coinbase_tx.outputs()` (legacy outputs) minus shielded balances. The spec says "transparent value balance includes PQ" for Zebra in general but never names the subsidy check, and the test list has no PQ coinbase ±1 zatoshi case. A PQ coinbase output left out of that sum mints value into the transparent pool; ZIP 209 only checks pools ≥ 0 | **text** + **code** | Add an explicit rule: total coinbase output includes Σ `PqOut.value`. Add I1 tests (PQ-only and mixed coinbase, ±1 zatoshi) on block, mempool-reuse and finalized paths. A second audit pass of the PQ3 code should start here |
| FA-03 | Design stage, **Critical if option (b) chosen** | PQ3 spec open point | `PLAN-PQ3-SPEC.md` §12 Q-PQ3-4 (line 234) | Option (b): "only PQ signatures; legacy and shielded digests unchanged from ZIP 244". Then in an Ironwood → PQ3 transaction (every emergency recovery is one) no signature commits to `pq_outputs`. Anyone who sees it swaps the output key hash for their own; all signatures still verify. The spec presents (b) only as a hardware-wallet trade-off | **text** | Remove option (b). Make (a) an invariant with a mutation test |
| FA-04 | Design stage, **High if built as written** | PQ1 plan | `docs/plans/PLAN-PQ.md` line 338 (PQ-L4 test: "covered by txid **or** auth digest"), line 350 (I12: "txid/auth digest") | §2.0 says ciphertexts must be in the txid, but I12 and the planned test accept auth-digest-only coverage. With `ctKem` or `encHeader` under the auth digest only, a relayer replaces it without breaking any signature and the recipient can never decrypt: funds burned | **text** | I12 and the test must require every PQ1 ciphertext field under the txid and the sighash. Only PQ3 `pk`/`sig` belong in the auth digest |
| FA-05 | Design stage, High for privacy if built as listed (confidence medium: depends on unwritten details) | PQ1 plan | `PLAN-PQ.md` §2.2 recipient checks | The check list omits "header diversifier = plaintext diversifier", and the header key does not depend on the diversifier. A sender who knows addresses A and B can build a note to B with A's diversifier and KEM key in the header; it is accepted only if A and B share an account. That is the diversified-address linking attack ZIP 212 closed, and unlinkability is why 1B was chosen | **reviewer** (not independently re-derived by the lead) | Require `d_hdr == d_body`; derive the re-encapsulation key from the plaintext `d`; bind `g_d ‖ pk_d ‖ H(ek)` into both KDFs. Put this and key privacy of the whole scheme on the cryptographer's list |
| FA-06 | Medium (claim accuracy; funds-safety limit) | PQ2, emergency plan, website brief | `PLAN-PQ.md:24`, `docs/tcash/emergency-recovery-plan.md` §1, §2 trigger 3 (line 39), §4 (line 77), §5.2; `docs/tcash/website-brief.md:212-214` | (1) "No non-recoverable shielded note can ever exist" — but PLAN-PQ §3.1 says consensus can't see `rcm`; only conforming wallets and the coinbase rule enforce V3. (2) Before a freeze, a discrete-log breaker can forge proofs, drain the pool or mint counterfeit V3 notes; these pass the recovery statement and recovery is capped by pool balance, so it becomes first come, first served. Trigger 3 ("pool shrinking without matching legitimate spends") can't be observed in a shielded pool. (3) The recovery proof system is unspecified (disclosed in the plans, not on the website). (4) Brief: "recorded transactions can't be decrypted later" contradicts `PLAN-PQ.md:96` (a quantum attacker with a known address learns which outputs are for that account) | **text** | Reword: "no note a conforming wallet accepts"; "amounts and memos stay encrypted"; "recovery protects funds only if the freeze comes before any exploit, and needs a proof system that isn't built yet". Rewrite or drop trigger 3. Define who picks the pre-compromise anchor height. See §4 table |
| FA-07 | Medium (acknowledged open item) | Emergency plan | `emergency-recovery-plan.md` §5.1, §8 item 4; P6 | After a freeze "coinbase may no longer pay Ironwood", and P6 says a coinbase spend may have no transparent or PQ outputs. So no coinbase could be spent, hash rate would leave during the emergency, and the "pre-written freeze release" can't be written | **text** | Decide now, e.g. lift P6 for PQ3 coinbase outputs from the freeze branch |
| FA-08 | Medium/Low | infra/stats | `infra/stats/collector/collector.env.example:3`, `tcash-stats-collector.py:68-69`, `infra/stats/README.md:52-55` | The collector sends a zebrad static RPC credential as HTTP Basic over the network every 15 s. zebrad has no per-method limits, so that login is full RPC on a public relay node (`submitblock`, `sendrawtransaction`, …). Anyone who can observe or spoof traffic on that network path could read and reuse it | **reviewer**; deployed firewall state unconfirmed | Run the collector on the node against `127.0.0.1` with cookie auth and push outbound; or put a read-only method allowlist proxy in front |
| FA-09 | Low | infra/stats Worker | `infra/stats/worker/src/index.js:29-40, 47-59` | (a) Every GET runs the Worker and an R2 read; `max-age=10` doesn't edge-cache a Worker response, so ~1.2 requests/s exhausts a 100k/day plan and also blocks the collector's PUT. (b) Only `network` and `tip.height` are validated, so a leaked push token publishes arbitrary numbers or strings from the official origin. (c) Body `null` passes `JSON.parse` then throws: 500 instead of 400. (d) `body.length` counts UTF-16 units, not bytes. Checked and fine: constant-time token compare, unset token fails closed, auth before body read, `nosniff`, no CORS | **code** (plan in use unconfirmed) | Cache GET with `caches.default`; rate-limit rule; strict schema (exact keys, ranges, hex and amount patterns); reject non-objects; measure bytes |
| FA-10 | Low | tcash-zeeder (TB4) | `infra/zeeder/src/crawl/servability.rs:81` | The servable filter rejects only loopback, unspecified and multicast. RFC 1918, CGNAT, link-local and ULA pass (upstream wrote it for private testnets). TB4 uses it for public zones. A private address is served only if it answers a TCASH handshake on the default port from the seeder, which is plausible for a seeder that shares a private network with nodes. Checked and fine: serving needs a successful TCASH-magic handshake; wrong-magic peers fail; TCASH zones never fall through to Zcash seeders | **code** (one line) + **reviewer** | On TCASH zones reject non-global addresses in `classify`, with a test per address class |
| FA-11 | Low | Testnet config (T2) | commit `32b6da682`; `docs/tcash/testnet/reports/2026-12-03/configs/` | T2 is a configuration change only; no code stops zebrad gossiping private addresses. The committed "as deployed" snapshots still predate T2. A redeploy from them, e.g. at the PQ3 Testnet reset, brings the private-address leak back | **reviewer** | Refresh or delete the snapshots. Consider a TCASH-only filter on outgoing `addr` and gossiped candidates, with a CHANGES row |
| FA-12 | Low | Supply-chain guards, CI | `tools/check-librustzcash-from-repo.sh:36, 44-47`; `tools/verify-librustzcash-base.sh:35-41`; `.github/workflows/tcash-ci.yml:32,35,77` | (a) The guard checks four lockfiles. CHANGES TB6 says it checks `tcash-verify/Cargo.lock`; it doesn't, nor `tools/tcash-keygen/Cargo.lock`. (b) A missing lockfile passes silently (`return 0`). (c) "No `source` line" proves a path dependency, not a path inside this repo. (d) The base verifier only walks files in the published crate, so a file added to our tree is never reported. (e) CI runs librustzcash tests without `--locked`; the release-feature step is `continue-on-error`. Current state is clean: the reviewer checked both unchecked lockfiles and compared all 10 base crates in both directions | **code** (script lines) + **reviewer** | Add the two lockfiles; fail on a missing file; assert expected names are present; diff file lists both ways; add `--locked`. Correct the TB6 row |
| FA-13 | Low | Zallet (ZL4) | `librustzcash/zcash_client_sqlite/src/wallet.rs:668-677`; `wallet/zallet-core/src/components/json_rpc/methods/{list_addresses,list_accounts,get_account,export_key,z_export_viewing_key}.rs` | Account creation stores the default address with `AllAvailableKeys`, so it has a Sapling receiver under a TCASH HRP. `listaddresses`, `z_listaccounts` and `z_getaccount` return it without consulting `tcash_receiver_policy`; `z_exportkey`/`z_exportviewingkey` also expose Sapling items. CHANGES ZL4 calls the Sapling component "invisible". No direct loss: senders with an Orchard receiver use it; a Sapling-only sender builds a transaction Z5 rejects | **code** (sqlite call and policy callers) + **reviewer**; RPC output not run | Take the default request from the policy on TCASH, or filter Sapling in the listing RPCs; route the export RPCs through the policy; correct the ZL4 wording |
| FA-14 | Low | Zallet (ZL3) | `wallet/zallet-core/src/components/chain.rs:343-369, 534-`; `network.rs:44` | The startup check compares only `getblockchaininfo.upgrades`. All three TCASH networks report the same single entry (`7b5aa02f` at height 1), so a Testnet wallet pointed at a Regtest or Mainnet node passes. On Zcash, differing activation heights made this check tell networks apart. Misconfiguration hazard, not theft (state dirs, coin type and anchors differ) | **code** + **reviewer** | Also require `getblockchaininfo.chain` to match, and/or the genesis hash |
| FA-15 | Info | Zallet | `wallet/zallet-core/src/components/json_rpc/methods/pczt_sign.rs:224-270`; `verify_message.rs:18` | `pczt_sign` doesn't check that the PCZT's branch ID is on the wallet's chain. TCASH Testnet shares coin type 1 with Zcash Testnet, so a Testnet wallet would sign a Zcash-testnet PCZT for the same seed (test coins only, authenticated caller). Signed-message prefix is still "Zcash Signed Message" | **reviewer** | Refuse a PCZT whose `BranchId::chain()` differs from the wallet's |
| FA-16 | Info | tcash-keygen | `tools/tcash-keygen/src/lib.rs:162-180` | A mistyped mnemonic word is echoed in the error text; two temporaries holding entropy and words aren't zeroized; a stale comment says librustzcash has no TCASH Regtest type. Otherwise sound: OS RNG, 0600 `create_new` seed file, no argv secrets, correct paths and coin types | **reviewer** | Map the unknown-word error to a fixed message; zeroize |
| FA-17 | Info | librustzcash (CLAUDE.md rule 3) | `librustzcash/components/zcash_protocol/src/consensus.rs:940-942, 1206-1210`; `zcash_address/src/convert.rs:359-399` | `BranchId::chain` ends `_ => Some(Chain::Zcash)` and `branch_id_on` ends `_ => self.branch_id()`. Correct today. A future TCASH branch ID (the PQ upgrade will add one) would silently be classed as Zcash, which ZL3 and `height_bounds` rely on | **code** | Exhaustive matches before `TcashPq` is added |
| FA-18 | Info | Repo contents | `infra/stats/worker/wrangler.jsonc`, `docs/tcash/testnet-infrastructure.md`; `infra/nheqminer/cpu_xenoncat/asm_linux/fasm`, `asm/FASM.EXE`, `nheqminer/silentarmy_gpu0.bin`; `infra/nheqminer/CMakeLists.txt:17`; `infra/zeeder/Dockerfile:7` | Infrastructure identifiers and the deployment's network layout are committed (no secrets found); matters under P16 (open source before announcement). Three opaque binaries ship in the miner tree. `USE_CUDA_DJEZO` is ON by default, so a default miner build is the GPL-3.0 one. TB3's path dependencies break the zeeder Docker build | **reviewer** | Scrub before publishing; delete or hash-pin the binaries; default the GPL solver off; fix or remove the Dockerfile |
| FA-19 | Medium (process) | PQ-D1 dependency | `librustzcash/zcash_transparent/tests/slh_dsa_acvp.rs`; `PINS.md` | The ACVP test does assert that the 24 invalid vectors fail and exactly 4 verify. Gaps: no positive verify vector for the interface PQ3 will use (empty context, 32-byte message); no wrong-key or wrong-context negative; the hedged cases use fixed randomness. CHANGES says "every" vector where the test excludes the pre-hash groups. Q-PQ3-9 (a) plans to swap to 0.2.0 final after re-running ACVP: four positive vectors can't show two versions verify identically, and a swap after Mainnet is a consensus change | **reviewer** (test read, not run) | Freeze the exact version before Mainnet; add differential tests against an independent FIPS 205 implementation; add the missing vectors; finish the constant-time and `cargo vet` items |
| FA-20 | Low (design stage) | PQ3 spec details | `PLAN-PQ3-SPEC.md` §2.1–2.2, §3, §5.3, §9, Q-PQ3-2 | (a) No §3 rule rejects `sighash_type` ≠ 0x01, and the byte isn't in the signed digest. (b) Q-PQ3-2's reason for an empty context is wrong for network separation: all three TCASH networks share one branch ID. (c) Unknown `alg` in an output, non-canonical counts and trailing bytes aren't normative parse errors; no PQ dust threshold. (d) §9 omits ZIP 32 registered derivation's mandatory ZIP number, so two wallets can derive different keys from one seed. (e) Hedged signing doesn't stop fault attacks on SLH-DSA; hardware signers need redundant computation | **reviewer** | Fix each in the spec before PQ-L4/L5 code |
| FA-21 | Info | CHANGES accuracy | `CHANGES.md` row Z3; `zebra/zebra-chain/src/parameters/network/subsidy.rs:883-897` | Row Z3 says NSM reissuance "replaces the scheduled subsidy" from height 17,927,269. The code **adds** `ceil(1375/10^10 × NSM balance)` to the scheduled subsidy. Supply stays capped (it reissues only burned fees; TCASH's NSM starts at 0), so this is wording only | **code** | Correct the row |

Retracted during the audit: a suspected hole letting a TEX miner address through Z13 (the miner address type is
`zcash_keys::Address`, whose TEX variant falls to `_ => false`).

## 3. Per-CHANGES-row checklist

"Verified" means the diff against the import commit was read and the claim checked by reading, unless stated. Tests
named in the rows were not re-run.

| Row | Status |
|---|---|
| M0 (Zebra, librustzcash imports) | Not reviewed: tree hashes not recomputed |
| L0 | Verified by the supply-chain reviewer against the local cargo registry, both directions; see FA-12(d) |
| M4, ZL0 | Lockfile changes verified (no new sources); tree hash and source bump not reviewed |
| TB2, TB5 | Not reviewed beyond lockfile and binary inventory (FA-18); tree hashes not recomputed |
| Z0 | Verified: 10 crates became path, no version change; guard passes (run by the reviewer). FA-12 |
| L1 | Verified: prefix threaded through scalar, SIMD midstate and verifier; Zcash wrappers delegate. x86-64 native path not read |
| L2 | Verified: prefixes, HRPs, coin types match PLAN §1.3; no collisions; decoders strict. Note: Sapling viewing-key HRPs are `tcxviewtest`/`tcxviewregtest` (no `s`) |
| L6 [MINT] | Verified in librustzcash (every `Nu7` site handles `TcashNu7`) and in Zebra's parse guard. FA-17. Uniqueness of `0x7B5AA02F` against Zcash's list not re-derived |
| Z2 [MINT] | Verified: `tcash.rs` parameters; every non-exhaustive network comparison in production code grepped and read; no map keyed by network kind lacks TCASH keys. **FA-01** |
| P8 | Verified (pinned actions, read-only permissions). FA-12(e) |
| Z3 [MINT] | Verified by reading `halving`, `scheduled_block_subsidy`, NSM functions with TCASH parameters. Numbers not recomputed. FA-21 |
| Z4 [MINT] | Verified: every `check`/`solve` caller passes the network; n = 200 is fixed, so a 36-byte solution can't pass on Mainnet/Testnet |
| Z5 [MINT] | Verified: rule is in `check_structure_and_network_rules`, shared by block and mempool paths |
| Z6 | Verified by reading the rule order; tests not run |
| Z7 [MINT] | Verified: exact-bytes script match; a genesis script at another height parses as height 0 and fails the height/checkpoint checks, as Zcash's does. Mainnet refuses to start |
| Z12 [MINT] | Verified: exact branch ID compared in the common path and the block consistency check; sighash, script verifier and ZIP 221 tree use `branch_id_for`; remaining `branch_id()` callers are test builders or fail closed |
| Z8, Z13 | Verified |
| Z9 | Verified |
| Z11 | Verified: all four commands classified; default network per build. The 112-day halt from release height 0 is as decided (P7) |
| Z10 | Verified: Testnet only, falls back to the normal rule with any live peer |
| E2E, P3-T | Spot-checked: rejections assert the specific reason, with control cases. Not run |
| K1 | Verified. FA-16 |
| L7 | Verified |
| ZL1 | Partially verified (patch lists, lockfiles) |
| ZL2 | Verified |
| ZL3 | Verified. FA-14 |
| ZL4 [FUNDS] | **FA-13**; the send/shield/import paths hold |
| ZL5, ZL6 | Not reviewed in depth (tests and a script; script not run) |
| ZL7 (part 1) | Verified; relies on abscissa calling `process_config` without a config file (not read) |
| TB1 | Verified (lists empty; Zcash seeders filtered) |
| TB3 | Verified. FA-18 (Docker build) |
| TB4 | Verified. FA-10 |
| TB6 | Verified: `0x576f506873616354` recomputed; all solvers; `tcash-verify` logic. Nothing built. FA-12(a) |
| TB7 | Read; FA-18 |
| PQ-T1 | Tests read, not run; they assert what the row says. The row's opening claim is too strong: FA-06 |
| PQ-S1a | Reviewed: FA-06, FA-07 |
| PQ-D1 | Checksum and pin verified; FA-19 |
| PQ-S1b | Reviewed: FA-02, FA-03, FA-20 |
| DIFF-T | Not reviewed (tests and fixture only); the max-block-time interaction it documents is part of FA-01 |
| T1–T3 commits | T1 results file only. T2: FA-11. T3: FA-08, FA-09 |
| Weakened checks: "None" | No weakened consensus check found |

## 4. Post-quantum design and spec review

No PQ1 or PQ3 consensus code is on this branch (searched librustzcash, zebra, wallet, tools). `slh-dsa` is a
dev-dependency of `zcash_transparent` only. This section is a document review; ZIP 2005, FIPS 203/205 and the cited
papers were not consulted online.

**PQ3 (SLH-DSA transparent type).** Sound in outline: the txid excludes `pk` and `sig`, so it doesn't depend on
signature randomness; each signature commits to its prevout, all amounts, key hashes and outputs; the 256-bit
personalized key hash is adequate; verification is bounded (≤ 252 per block) and priced well above shielded actions per
byte. Problems: FA-02, FA-03, FA-20. Open points with security weight: Q-PQ3-4 (FA-03), Q-PQ3-3 (option (c) is unsafe
without per-type digests), Q-PQ3-2 (network separation), Q-PQ3-9 (FA-19), Q-PQ3-10 (wallet interoperability), Q-PQ3-1
(draw new IDs if the format changes after a reset).

**PQ1 (hybrid ML-KEM).** The body-key combiner (both shared secrets, `epk`, `ctKem`, fixed lengths) is a sound
concatenation combiner. Seed-format ML-KEM keys from the wallet seed match FIPS 203's two 32-byte seeds. No downgrade
path found for stripping the PQ part of a receiver. Problems: FA-04, FA-05. Also for the cryptographer: key privacy
(anonymity) of the two-layer scheme including the derandomised encapsulation is an unstated proof obligation; what the
coinbase/zero-OVK consensus rule checks under PQ1 is undefined (if it runs ML-KEM, that library becomes
consensus-critical); the FIPS 203 encapsulation-key check on address import isn't mentioned; the address fingerprint
("first and last 8 characters") should be a ≥128-bit hash of the whole payload.

**What a discrete-log attacker still learns** (the plan is accurate here): value commitments are perfectly hiding, so no
amounts; with a known address under 1B they recover `ivk`, open every header and learn which outputs belong to that
account; addresses of one account are linkable. The reviewer found no nullifier linkage; the plan rightly lists it as
unproven.

**PQ2 and the emergency plan.** FA-06, FA-07. Also: ECDSA outputs with a revealed key are "disabled … No recovery is
planned" (§5.3), which is permanent loss and should be stated plainly to users and exchanges; P2SH isn't mentioned. PLAN-PQ
§1 says every TCASH hash is ≥ 256-bit except Hash160, but SLH-DSA-SHA2-128s uses 128-bit hashes internally, and all
recovered value would rest on that category-1 scheme while PQ1 was chosen at category 3.

**Website brief claims**

| Claim | Verdict |
|---|---|
| "private money that is built to survive the quantum era" (§1) | Overstated: a Halo 2 break is "Not fixed" (PLAN-PQ §1.1); shielded payments stop at a freeze |
| "recorded transactions can't be decrypted later by a quantum computer" (§6) | Contradicts 1B (`PLAN-PQ.md:96`). Accurate: amounts and memos stay encrypted; which payments an address received may not |
| "every shielded note is bound to a hash-based secret … holders can still prove ownership and recover their funds" (§6) | Overstated: "every" (consensus can't see `rcm`); recovery needs an unbuilt proof system; no protection for exploits before the freeze; recovery goes to a transparent address |
| "Post-quantum transparent addresses … SLH-DSA" (§6) | Supported. Omits that legacy `T1…/T3…` addresses stay valid and get no recovery |
| "Mainnet will not launch until three post-quantum protections are in place" (§6) | Supported as a commitment; for recoverability "in place" means a note format and a written plan |
| Halo 2 "could be attacked, which is why recoverability and a pre-planned emergency upgrade exist" (§6) | Supported but understated: the attack is unlimited minting and theft |
| Replay protection via the branch ID (§5.2) | Supported |
| Status "In development. Not yet on the Testnet"; ban on "fully quantum-proof" (§3, §6) | Accurate |

## 5. Not covered

- **PQ3 code** (not on `main`). Start a second pass at FA-02, then the digest coverage tests.
- **No suite was re-run.** Zebra, librustzcash, wallet, zeeder and miner tests, and the E2E script, are as reported in
  CHANGES.md and `verification/`.
- Upstream Zebra and librustzcash code TCASH did not change, including the NU7, NSM and Ironwood rules themselves, the
  script verifier and the proof verifiers. The x86-64 native Equihash solver hash.
- M0/M4/TB2/TB5 tree-hash claims; the uniqueness of the TCASH branch ID; the issuance numbers in Z3 (formulas read,
  figures not recomputed); DIFF-T.
- Zallet keystore, sync and scanning internals; PCZT roles other than sign; `tools/tcash-keygen` tests; the tail of
  `tools/zallet-tcash-regtest-e2e.sh`.
- `infra/stats/worker/package-lock.json` package by package; `tools/tcash-keygen/Cargo.lock` (175 packages) individually;
  the `slh-dsa` crate source; nheqminer solver changes beyond the personalization constants.
- Anything deployed (live services, DNS) and the website repository.
- `RECON.md`, `PLAN-PHASE4.md`, `PLAN-TESTNET-BLOCKERS.md`, `mining.md` and `linux-*.md` were read only where a finding
  touched them.
