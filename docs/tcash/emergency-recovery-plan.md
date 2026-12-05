# TCASH Emergency Recovery Plan (quantum or discrete-log break)

Status: **Plan of record for PQ2** (decision 2A, approved 2026-12-03; [PLAN-PQ.md](../plans/PLAN-PQ.md) §3, §7a).
This is a procedure, not code. Nothing here is active consensus. The emergency network upgrade it describes is written
and released only if the trigger below is met. It must be reviewed by a cryptographer together with the PQ plan, and
re-checked before Mainnet launch and whenever Zcash publishes its Recovery Protocol.

## 1. Purpose and scope

TCASH's shielded funds sit in Ironwood notes. Their spend soundness rests on discrete-log hardness (Halo2 over
Pallas/Vesta, RedPallas, Pedersen value commitments). A cryptographically relevant quantum computer (CRQC), or a classical
discrete-log break, would let an attacker forge Ironwood spends and drain the pool. ZIP 209 turnstiles cap the loss at the
pool's balance; they don't prevent it.

Every TCASH Ironwood note is a [ZIP 2005](https://zips.z.cash/zip-2005) V3 note. Its commitment trapdoor `rcm` is a hash
of `rseed` and the note's fields, so the commitment stays binding under a quantum adversary, and the owner, who knows the
seed, can later prove ownership with a post-quantum proof. The other shielded pools inherited from Zcash are frozen at zero from height 1 (P4, I6), so
**no note a conforming TCASH wallet accepts lacks this property**. Consensus can't see `rcm`: wallets (and the coinbase
rule) enforce it, and the wallet side is pinned by tests (CHANGES.md PQ-T1).

**Limits (audit FA-06).** Recovery protects funds **only if the freeze comes before any exploit.** Before a freeze, an
attacker who can solve discrete logs can forge Halo2 proofs and signatures: drain the pool, or mint counterfeit V3 notes
that would pass the recovery statement just as genuine ones do. Recovery is capped by the pool balance (I2), so after an
exploit it becomes first come, first served. Recovery also needs a post-quantum proof system **that isn't built yet**
(§5.2, §8 item 3): until it exists, a freeze leaves Ironwood funds frozen, not recoverable. Note amounts and memos stay
encrypted after a break; which payments a known address received may not (PLAN-PQ §1.1, §2.1).

This plan says what TCASH does if the break happens: who decides, what the emergency upgrade changes, where recovered
funds go, and what users do.

| In scope | Out of scope |
|---|---|
| Ironwood funds (recovery by post-quantum proof) | Privacy of past transactions (PQ1 covers note contents; recovery itself reveals the recovered note) |
| Freezing the broken spend paths | A full post-quantum shielded pool (research track, PLAN §3.0) |
| Legacy ECDSA transparent outputs (freeze; recovery is open, §5.3) | Liveness during the gap between the break and activation |
| PQ3 transparent outputs (unaffected) | |

## 2. Trigger and decision (decision Q7a)

**Who:** the TCASH maintainers decide, and ship an **emergency network upgrade release with public notice**. There is no
automatic on-chain trigger (no "quantum canary"; Q6 chose 2A, not 2C).

**When to invoke.** Any one of these is sufficient grounds to start §4; the maintainers record which one applied:

1. A credible public demonstration of discrete-log solving on a curve of ≥ 255 bits, or on secp256k1 / Pallas / Vesta.
2. Zcash (ECC, Zcash Foundation or the Zcash protocol maintainers) starts its own emergency response for the same reason.
3. Evidence of a forgery on TCASH that a node can actually observe: a transparent ECDSA spend from an address whose
   owner credibly reports that the key was never exposed, or a valid Ironwood transaction that a holder credibly shows
   spends their note without their key (a nullifier they never published). (Audit FA-06: a shrinking shielded pool is
   not evidence, because legitimate shielded spends are indistinguishable from forged ones.)
4. A credible private disclosure that one of the above is imminent.

Warning signs that start **preparation only** (§3 readiness review, no freeze): steady published progress in logical-qubit
counts or error rates toward breaking 256-bit elliptic curves, or a NIST or national-agency deadline that moves
materially earlier.

**Public notice.** The emergency release is announced on every TCASH channel (website, GitHub release, node operator list,
exchange contacts) with: the reason; the activation height; what is frozen; what users must do (normally nothing until
the recovery release, §6); and the expected timeline. The notice period between release and activation is set by the
maintainers at the time, balancing upgrade time for operators against exposure. Under trigger 3 it may be as short as
operators can reasonably upgrade.

## 3. Readiness (kept current while there is no emergency)

| Item | Owner | Status today |
|---|---|---|
| PQ3 post-quantum transparent addresses live, so recovered funds have a safe destination (Q8a) | core | Planned (PQ3, in progress) |
| Wallets derive a PQ3 address from the seed for every account, so every user already has a destination | wallets | Planned (PQ3, PQ-L6) |
| Wallets show Ironwood balances as "Protected (recoverable)" and never "quantum-proof" | wallets | Phase 4 |
| Track Zcash's Recovery Protocol (ZIP 2005 outline) and its proof system; re-evaluate 2B (a dormant verifier) before Mainnet if Zcash publishes a spec (Q6) | core | Tracking |
| A pre-written emergency release branch: the freeze rules of §5.1 behind a configurable activation height, with tests, kept rebased | core | To do before Mainnet |
| This document reviewed by a cryptographer | owner | Pending (with PLAN-PQ review) |
| Contact list: exchanges, pools, node operators, wallet vendors | owner | Phase 5 |

The pre-written freeze release matters most: it makes stage 1 of §4 a configuration change, not new consensus code
written under pressure.

## 4. Response stages

| Stage | What happens | Consensus change |
|---|---|---|
| 0. Decide | Maintainers confirm a trigger (§2), record the evidence, choose the activation height | none |
| 1. **Freeze** (emergency NU "TcashRecovery-1", new branch ID) | Release and announce. At activation: Halo2-proved Ironwood spends are invalid; legacy ECDSA spends are invalid or restricted (§5.3); PQ3 keeps working; coinbase pays PQ3 addresses (P18, §5.1). The maintainers choose the **pre-compromise anchor height** (the latest height they believe precedes any exploit) and publish it with the release; recovery accepts only notes committed at or below it | yes **[MINT]** |
| 2. **Recover** (second NU, or the same NU if the recovery protocol is ready) | Recovery spends become valid: a post-quantum proof of ownership of an unspent Ironwood note moves its value to a PQ3 output | yes **[MINT]** |
| 3. Steady state | Ironwood stays spend-frozen except by recovery. Shielded payments resume only on a future PQ shielded pool | — |

If a usable recovery protocol exists when the trigger fires, stages 1 and 2 ship as one upgrade. If not, funds are frozen
until it ships (risk R5 in PLAN-PQ §9). Funds already taken by an exploit before the freeze are not restored, and
counterfeit notes minted before the anchor height compete with genuine ones for the pool balance (§1 Limits).

## 5. Rules of the emergency upgrade (sketch; specified and reviewed when needed)

### 5.1 Freeze rules

- New TCASH branch ID, checked against every Zcash ID (as L6). Transactions must commit to it (as Z12), so pre-emergency
  signatures can't be replayed into the new rules.
- **Ironwood:** any transaction with an Ironwood action whose spend is proved by Halo2 is invalid, in block and mempool
  (common path, as Z5). Outputs need spends (or a coinbase), so this also stops new Ironwood notes.
  Coinbase may no longer pay Ironwood.
- **Coinbase after the freeze (decision P18, approved 2026-12-03; audit FA-07):** coinbase may pay PQ3 addresses, and
  those outputs spend normally after coinbase maturity. P6 (a transparent coinbase must be spent into a shielded pool)
  stays as it is until a freeze; the freeze upgrade lifts it for PQ3 coinbase outputs, since the shielded pool it routes
  through is frozen. Without this, every newly mined coin would be unspendable during the emergency and miners would
  leave. The pre-written freeze release (§3) includes this rule.
- **Ironwood state kept intact:** the note commitment tree, the nullifier set and the pool balance are not rewritten.
  Recovery (§5.2) needs them as they were.
- **PQ3:** unchanged. Its SLH-DSA signatures rest on hashes only.
- Legacy ECDSA transparent: §5.3.

### 5.2 Recovery spends

A recovery spend proves, with a post-quantum (hash-based) proof system and **not** Halo2:

1. Knowledge of the account's spending key `sk`, from which `ak`, `nk` and `rivk` derive as ZIP 32 specifies (no extra
   secret: `use_qsk = false`, pinned by `zcash_keys::tcash_tests::ironwood_keys_derive_from_the_seed_alone`).
2. A note opening: the V3 note fields with `rcm = PRF^expand_rseed([0x0B] ‖ g_d ‖ pk_d ‖ v ‖ ρ ‖ ψ)` reproducing a
   commitment `cmx` in the Ironwood tree at an anchor from before the freeze height.
3. The nullifier derived from `nk`, `ρ`, `ψ` and `cm`, which the chain checks against the Ironwood nullifier set (I7) and
   then adds to it.
4. The value `v`, which goes to a **PQ3 output** (Q8a), with the Ironwood turnstile kept (I2): the pool balance must cover it.

The signature that authorises the destination must be post-quantum (the PQ3 key's SLH-DSA signature, or a binding inside
the proof). ZIP 2005 notes that its RedDSA authorisation is not long-term secure, so TCASH will not rely on it here.
TCASH adopts Zcash's Recovery Protocol if one is specified and fits these rules, so the two chains share tooling and audit work.

### 5.3 Legacy ECDSA transparent outputs (open)

- Outputs whose public key is already on chain (spent-from or reused addresses) can be stolen by a CRQC. Their spends are
  **disabled** at the freeze. No recovery is planned for them.
- Outputs whose key was never revealed (a P2PKH address only ever received to) could in principle be recovered with a
  post-quantum proof of seed derivation. That is a research item (PLAN-PQ §9 open research 4). Until it exists they stay
  frozen.
- Mitigation now: TCASH wallets default to PQ3 and auto-sweep ECDSA receipts (Q11a), so little value should be in ECDSA
  outputs when an emergency comes.

## 6. User experience

- **Before an emergency:** nothing to do. Seed backup stays the only secret. Ironwood shows "Protected (recoverable)".
- **At the freeze:** wallets show Ironwood balances as "Frozen: recovery pending" and stop offering Ironwood sends. PQ3
  balances stay spendable.
- **At recovery:** one action, "Recover funds". The wallet builds one recovery spend per note, each to the account's own
  PQ3 address (derived from the same seed), and pays ordinary byte-based fees from the recovered value. A user with no PQ3
  address yet gets one automatically.
- Recovery reveals which note is recovered and its value (the proof opens it). Wallets tell users this before they confirm.
- Exchanges and custodians follow the same steps; the integration guide (PQ-Doc) gets an emergency section.

## 7. Invariants the emergency upgrade must keep

| Invariant | How |
|---|---|
| I2 turnstile: Ironwood pool ≥ 0 | recovered value is debited from the Ironwood pool, never minted |
| I7 nullifier uniqueness | each recovery nullifier is checked against and added to the Ironwood nullifier set |
| I11 branch binding | the emergency branch ID is committed in every signature and proof statement |
| No double recovery | a note recovered once has its nullifier spent; a pre-freeze spend of it also spent that nullifier |
| No new Ironwood value | after the freeze, Ironwood has no outputs except as recovery explicitly allows (none planned) |

Every change of the emergency NU is **[MINT]** and gets the full PLAN §3 treatment (tests on block and mempool paths,
CHANGES.md row, audit), compressed in time but not skipped.

## 8. Open items

1. Notice period and activation margin: set by the maintainers at the time (§2).
2. ECDSA unrevealed-key recovery (§5.3): research.
3. Proof system for recovery: follow Zcash. Re-evaluate building a dormant verifier (2B) before Mainnet if Zcash publishes
   a spec (Q6).
4. ~~Whether coinbase after the freeze pays PQ3 directly~~: decided, P18 (§5.1).
5. Hardware wallets: SLH-DSA signing is slow (PLAN-PQ §5.1); recovery UX on devices needs design.
