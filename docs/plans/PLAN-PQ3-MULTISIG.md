# TCASH PQ3 multisig plan: a post-quantum k-of-n output kind

Status: **DRAFT for approval.** No consensus code is written until the owner approves this plan and answers §8
(CLAUDE.md; PLAN P63 (1)). The design in §1–§2 also needs a cryptographer's review (§5) before code.

Inputs: PLAN.md P40 (Mainnet's PQ gate is PQ3), **P63** (a PQ3 k-of-n output kind in Mainnet's rules from the first
block; PCZT support for PQ3 before Mainnet); [PLAN-PQ.md](PLAN-PQ.md) §5 (Q9a SLH-DSA-SHA2-128s; Q10a a non-script
PQ input/output type with an algorithm byte; "k-of-n can be a later output kind"); [PLAN-PQ3-SPEC.md](PLAN-PQ3-SPEC.md)
(format, digests, addresses, keys, fees, dust; owner decisions §12a; P26, P30); code on `main` at dd4e35574:
`librustzcash/zcash_transparent/src/pq.rs`, `librustzcash/zcash_primitives/src/transaction/{sighash_v6,txid}.rs`,
`librustzcash/components/zcash_address/src/tcash_pq.rs`, `zebra/zebra-script/src/lib.rs` (`verify_pq_input`),
`zebra/zebra-chain/src/transparent/utxo.rs` (`PqLock`, `pq_dust_threshold`),
`zebra/zebra-chain/src/transaction/unmined/zip317.rs`, `librustzcash/zcash_primitives/src/transaction/builder.rs`
(`build_for_pczt` returns `PqUnsupportedByPczt`), `librustzcash/pczt/`.

Legend: **[CONSENSUS]** marks every consensus change (a block or transaction valid under today's TcashPq rules
becomes invalid, or the reverse). **[MINT]** as in PLAN §3. **[POLICY]** is mempool/relay policy only. **[WALLET]** is
wallet or tooling only. **Rec** is a recommendation awaiting approval; **Q-MS-n** refers to §8.

Notation as in PLAN-PQ3-SPEC: `‖` concatenation; `H_p(x)` = BLAKE2b-256 with 16-byte personalization `p`; integers
little-endian; `pk` is a 32-byte SLH-DSA-SHA2-128s public key; `sig` is a 7,856-byte signature.

---

## 0. Summary

| Item | Rec |
|---|---|
| What | A second PQ3 lock kind: **k-of-n SLH-DSA-SHA2-128s**, `2 ≤ n ≤ 16`, `1 ≤ k ≤ n`. Non-script, verified by Zebra directly, like single-key PQ3 (Q10a) |
| Output | **Unchanged layout, 41 bytes:** `value ‖ kind ‖ commitment`, kind `0x81` (= `0x80 | alg 0x01`), commitment `H_"TcashPQ3MultiKey"(kind ‖ k ‖ n ‖ pk_1 ‖ … ‖ pk_n)` over **strictly ascending** keys. k and n are hidden until the first spend, as in P2SH |
| Spend | **Reveal all n keys** (32 bytes each), a 16-bit signer bitmap and k signatures: `46 + 32n + 7,856k` bytes. 2-of-3 = **15,854 bytes**, 3-of-5 = **23,774** |
| Sighash | **Unchanged algorithm.** Each of the k signers signs the input's existing PQ3 signature digest, which already commits to the kind byte and the commitment (and so to k, n and every key), every input amount and every output. Only the auth-digest leaf learns the new witness encoding |
| Fees | Byte-based ZIP 317 as is (no new weight): 2-of-3 spend, 1-in-2-out **42,400 zat**; 3-of-5 **63,600 zat** (single PQ3: 21,200). Verification work per block stays bounded by bytes (≤ 254 SLH-DSA verifications per 2 MB block, as today) |
| Address | Same `tcpq` HRP and 33-byte data `kind ‖ commitment`: **64 characters, starts `tcpq1s…`** (single-key starts `tcpq1q…`). Not a UA receiver. A text **descriptor** `tcpqmulti(k,[origin]pk,…)` reproduces it |
| Keys | Participant keys from a **separate ZIP 32 registered tree** (context `"TCASH PQ3 SLH-DSA multisig"`), never the single-key PQ3 keys |
| Tooling | PCZT support for PQ3 (P63 (2)) extended with multisig fields, through the existing `pczt_*` RPCs; **explicit long expiry** (default 7 days; today's default dies in ~50 min); **truly offline** `inspect`/`sign` (no network, node or synced wallet; air-gapped computers, since no hardware wallet signs SLH-DSA); hot-wallet refills to `tcpq` or directly to Ironwood (proved online, verified by `inspect`); verified totals, change marking and an allow-list for signers; `tcash multisig …` / `tcash pczt …`; balance via `getaddressbalance` and Zaino; explorer display |
| Rollout | Part of the **TcashPq rules from height 1** (no new upgrade, no new branch ID) at the planned Testnet reset (with T2/T4, PLAN-TESTNET-RESET2) and at Mainnet genesis; in the pre-Mainnet audit |
| Effort | ~45–58 engineer-days including PCZT-PQ, wallet and CLI; consensus part ~12–15 days |

---

## 1. Output format, address, descriptor, keys

### 1.1 Lock kinds **[CONSENSUS]**

Today `PqOut` is `value (u64) ‖ alg (u8) ‖ key_hash (32)` and the only valid `alg` is `0x01` (SLH-DSA-SHA2-128s,
single key). This plan renames the byte's role to **lock kind** and defines:

| `kind` | Meaning | Status |
|---|---|---|
| `0x00` | — | reserved, invalid |
| `0x01` | single key, SLH-DSA-SHA2-128s (PLAN-PQ3-SPEC) | valid, unchanged |
| `0x02`–`0x7F` | future single-key algorithms (e.g. ML-DSA) | invalid until an upgrade defines them |
| **`0x81`** | **k-of-n multisig, every key SLH-DSA-SHA2-128s** (`0x80 | 0x01`) | **new, valid from TcashPq** |
| `0x80`, `0x82`–`0xFF` | future multisig kinds (`0x80 | alg`) | invalid |

Rule: bit 7 set means k-of-n over the algorithm in bits 0–6. An unknown kind stays a **parse error**, in `PqOut` and
`PqIn` (PLAN-PQ3-SPEC §2.2a rule 1). The value `0x81` also makes multisig addresses visibly distinct (§1.4); `0x02`
would not (Q-MS-3).

### 1.2 `PqOut` for kind `0x81` (41 bytes, same layout) **[CONSENSUS]**

| Field | Encoding |
|---|---|
| `value` | `u64`, `0 ≤ value ≤ MAX_MONEY` |
| `kind` | `0x81` |
| `commitment` | 32 bytes, `MultiKeyHash` below |

```
MultiKeyHash(kind, k, n, pk_1..pk_n) = H_"TcashPQ3MultiKey"(kind ‖ k ‖ n ‖ pk_1 ‖ pk_2 ‖ … ‖ pk_n)
    kind = 0x81 (u8), k (u8), n (u8), each pk_i 32 bytes, pk_1 < pk_2 < … < pk_n (bytewise, strictly)
```

- **Flat (concatenation) hash, not a Merkle root (Q-MS-1).** SLH-DSA-SHA2-128s public keys are 32 bytes, so revealing
  all n keys costs at most 512 bytes at n = 16, against 7,856 bytes per signature. A Merkle tree would save at most
  `32(n−k)` bytes minus `32·⌈log2 n⌉` per proof, which is nothing or negative for 2-of-3 and 3-of-5, and adds a second
  hash structure to specify, audit and test. Merkle commitments pay off for large n or for hiding alternative spending
  policies; neither is in scope (§6).
- **k and n are inside the commitment, not in the output (Q-MS-4).** The output and the UTXO record keep their fixed
  41-byte and `(kind, 32-byte hash)` shapes, so Zebra's `PqLock`, the state's address index (variants 12/13/14 +
  `alg ‖ key_hash`), Zaino's `tcpq` index and the explorer key everything as today. Anyone who holds the descriptor
  (§1.5) can verify k, n and the keys; after the first spend they are public on chain.
- **Strictly ascending keys (Q-MS-5).** One key set gives one address, and the spend rule (§2.3) then also proves the
  keys are pairwise distinct, so no holder can count twice. A wallet that commits to unsorted keys creates an
  unspendable output; every TCASH tool sorts before hashing and the descriptor checker refuses unsorted input.
- **Personalization `TcashPQ3MultiKey`** (16 ASCII bytes) differs from `TcashPQ3_KeyHash`, and the first hashed byte
  is the kind, so a multisig commitment can never equal a single-key hash of any key (domain separation, §5).
- **No network byte** in the commitment, as in single-key PQ3 (Q-PQ3-2, PLAN-PQ3-SPEC §5.3): networks are separated
  by their histories and by the coin type in key derivation (§1.6). The FB-03 coinbase caveat applies equally (§5.6).
- **Coinbase:** a coinbase may pay a `0x81` output, like any PQ output (P1); P6 still forces its spend to shielded
  outputs; maturity is 100 blocks; the FA-02 block-reward total counts it in `Σ PqOut.value` **[MINT]** (Q-MS-12).

Sizes: commitment preimage `3 + 32n` bytes (99 for 2-of-3). Output 41 bytes for every k, n.

### 1.3 Parameter bounds **[CONSENSUS]**

| Bound | Value | Why |
|---|---|---|
| `n` | `2 ≤ n ≤ N_MAX = 16` (Q-MS-2) | `n = 1` would duplicate single-key PQ3 under a second address; 16 fits a 16-bit bitmap and covers treasuries and federations. Verification cost does not depend on n (keys are hashed once) |
| `k` | `1 ≤ k ≤ n` (Q-MS-7) | 1-of-n is useful (shared spending account, any one of several devices) |

These are checked when the spend is parsed (§2.1); an output cannot be checked (k and n are hidden), so wallets enforce
them when they derive an address.

### 1.4 Address encoding (Q-MS-3)

**Rec:** reuse the `tcpq` / `tcpqtest` / `tcpqregtest` HRPs and Bech32m data `kind ‖ commitment` (33 bytes), exactly as
PLAN-PQ3-SPEC §8 including its canonical-encoding rules (lowercase only, zero padding bit, no surplus group).

| Item | Value |
|---|---|
| Data | `0x81 ‖ commitment` |
| Length | 64 characters on Mainnet, 68 Testnet, 71 Regtest (same as single-key) |
| Visible marker | the first data character is **`s`** for kind `0x81` (`0x81` = `10000|001…`, Bech32 index 16) and `q` for kind `0x01`: `tcpq1s…` is multisig, `tcpq1q…` single-key, as `t3`/`t1` distinguish P2SH/P2PKH |
| Unified addresses | **not allowed.** The UA receiver `0x5450` keeps accepting only kind `0x01`. A UA belongs to one wallet; its Ironwood receiver could not be k-of-n. Decoders refuse a `0x5450` receiver with kind `0x81` |
| Decoders | `zcash_address::tcash_pq::is_valid_data` accepts kinds `0x01` and `0x81`; it is the only address-layer change. Software built before this change refuses `tcpq1s…` (unknown kind), which is the safe failure |
| TEX | none (as Q-PQ3-5) |

Test vector to be fixed in MS-L3: Mainnet, kind `0x81`, commitment `0x42 × 32`.

Alternative (b): new HRPs `tcpqms` / `tcpqmstest` / `tcpqmsregtest`. Clearer to humans, but every index, RPC parser,
explorer route and the state's address variants would need a second address type for the same 33 bytes.

### 1.5 Deriving an address: the descriptor **[WALLET]**

A multisig is described by a **descriptor**, a text string every holder can check independently:

```
tcpqmulti(2,[a1b2c3d4/21584'/1034'/0'/0']<pk hex>,[e5f6a7b8/21584'/1034'/0'/0']<pk hex>,[0badc0de/21584'/1034'/0'/0']<pk hex>)#<checksum>
```

| Part | Meaning |
|---|---|
| `tcpqmulti(k, …)` | the only function; keys are sorted by the tool (there is no unsorted variant, since consensus requires ascending order) |
| `[fingerprint/path]` | optional key origin: a 4-byte fingerprint of the holder's seed (ZIP 32 seed fingerprint, truncated) and the participant path (§1.6). Lets each signer find its key; not part of the address |
| `<pk hex>` | 64 hex characters, the SLH-DSA public key |
| `#checksum` | BIP 380 descriptor checksum (8 characters) |
| network | implied by the coin type in the paths and stated by the tool; the address is computed per network |

Procedure (deterministic): parse, check `2 ≤ n ≤ 16`, `1 ≤ k ≤ n`, every pk 32 bytes and distinct; sort the keys
bytewise; compute `MultiKeyHash`; Bech32m-encode with the network's HRP. Origins and their order never affect the
address. The descriptor is not secret (it holds only public keys), so a reserve publishes it next to its address and
anyone recomputes the address offline (`tcash multisig verify`, §3.8).

**No xpub exists for SLH-DSA** (PLAN-PQ §5.3), so every new multisig address needs a fresh public key from every
holder. Holders export key lists (`index → pk`) ahead of time. SLH-DSA is stateless with ~2^64 signatures per key, so
reusing one multisig address is cryptographically safe; a reserve or treasury normally uses one address (good for
public verification), and an exchange that wants per-deposit addresses imports key lists.

### 1.6 Holder key derivation **[WALLET]**

Same procedure as PLAN-PQ3-SPEC §9 (ZIP 32 registered derivation, then `PRF^expand(k, [0x00])` split 16/16/16, then
`slh_keygen_internal`), with a **different context string**, so participant keys come from a tree independent of
single-key PQ3 keys (Q-MS-9):

| Item | Single-key PQ3 (unchanged) | Multisig participant (new) |
|---|---|---|
| `ContextString` | `TCASH PQ3 SLH-DSA` (17 bytes) | **`TCASH PQ3 SLH-DSA multisig`** (26 bytes) |
| `ZipNumber` | 21584 (`0x5450`) | 21584 (`0x5450`); the context string makes the tree distinct |
| `subpath` | `[coin_type', account', index']` | `[coin_type', account', index']` (account = which multisig the holder participates in; index = address index) |
| coin type | 1034 Mainnet, 1 Testnet/Regtest | same |

Why separate: a holder's spending wallet never shows a multisig participant key as one of its own receive addresses, a
leaked single-key secret never reveals participant keys, and the bridge's ZIP 48 practice (distinct purpose per
script type) is kept. Fixed test vectors (seed → pk) for Mainnet and Testnet, reproduced by an independent Python
script, as PQ-L2 did.

Hardware and HSM signers: compute each signature twice (or verify it) before releasing it (fault attacks;
PLAN-PQ3-SPEC §5.3). Hedged signing (fresh `opt_rand`).

---

## 2. Spend format, sighash, consensus rules, cost, policy

### 2.1 `PqIn` for kind `0x81` **[CONSENSUS]**

The `PqIn` layout is selected by its kind byte, as the `alg` byte selects lengths today:

| Field | Encoding | Bytes |
|---|---|---|
| `prevout` | txid ‖ `u32` index | 36 |
| `sequence` | `u32` | 4 |
| `kind` | `0x81` | 1 |
| `k` | `u8` | 1 |
| `n` | `u8` | 1 |
| `pks` | `n × 32` bytes, no prefix | 32n |
| `signers` | `u16` bitmap; bit i set means key `pk_{i+1}` signed | 2 |
| `sigs` | `k × 7,856` bytes, in ascending signer position | 7,856k |
| `sighash_type` | `u8` | 1 |

Size: **`46 + 32n + 7,856k`**.

| Policy | Input bytes | vs single-key 7,930 |
|---|---|---|
| 1-of-2 | 7,966 | +36 |
| 2-of-2 | 15,822 | |
| **2-of-3** | **15,854** | 2.0× |
| **3-of-5** | **23,774** | 3.0× |
| 2-of-16 | 16,270 | |
| 16-of-16 (largest) | 126,254 | |

**Parse rules** (added to PLAN-PQ3-SPEC §2.2a; violations are parse errors): `n` outside `2..=16`; `k` outside
`1..=n`; truncation. These are needed because n and k decide how many bytes follow. Everything else is a typed
consensus error in §2.3. The minimum `PqIn` size over all kinds stays 7,930 bytes, so Zebra's `TrustedPreallocate`
bound is unchanged.

**Reveal all n keys, not only the k used (Q-MS-1).** The commitment is a flat hash, so the verifier needs every key;
the cost is `32(n−k)` bytes (32 for 2-of-3), under 0.3% of the input.

### 2.2 Digests and signer binding **[CONSENSUS]**

- **txid:** unchanged. `pq_prevouts` hashes `prevout ‖ kind`; `pq_outputs` hashes `value ‖ kind ‖ commitment`. Keys,
  bitmap and signatures are witness data, outside the txid.
- **Auth digest leaf (`hashAuthDataRoot`):** `pq_auth = H_"TcashPQ3AuthHash"(for each PqIn: witness bytes)`, where
  the witness bytes are, for kind `0x01`, `alg ‖ pk ‖ sig ‖ sighash_type` (unchanged) and, for kind `0x81`,
  `kind ‖ k ‖ n ‖ pks ‖ signers ‖ sigs ‖ sighash_type`. This is the one digest change.
- **Signature digest: unchanged algorithm** (PLAN-PQ3-SPEC §5.3, `sighash_v6.rs`). For input i spending a multisig
  output, `pq_txin = H_"TcashPQ3TxInHash"(sighash_type ‖ prevout ‖ kind ‖ commitment ‖ value ‖ sequence)`, and
  `pq_key_hashes` hashes `kind ‖ commitment` of every spent output. **All k signers sign the same 32-byte
  `SigHash_i`** with pure SLH-DSA, empty context (Q-PQ3-2), as a single-key signer does (Q-MS-6).

What this binds, and why nothing more is needed:

| Threat | Prevented by |
|---|---|
| Reuse of a signature on another input of the same or another transaction | `SigHash_i` commits to input i's prevout, kind, commitment, value and sequence, and to the whole transaction (I15) |
| Moving a signature to another key position | Each signature is verified under the key at its bitmap position; keys are distinct (ascending), so a signature by `pk_a` fails under `pk_b` |
| One holder counting twice | Strictly ascending keys ⇒ distinct keys; the bitmap names k distinct positions |
| Swapping keys, k or n | They are the commitment's preimage, which the output and every signer's digest commit to |
| Reusing a multisig signature as a single-key signature or the reverse | The digest commits to the kind byte and to a hash under a different personalization |
| Fee or amount deception of an offline signer | Every signer commits to every input amount and spent commitment/key hash (Q-PQ3-4, I15) |

The digest does **not** commit to the bitmap. If more than k holders sign, whoever assembles the spend chooses which k
signatures go in; that changes the auth digest and wtxid but not the txid (the same witness malleability as legacy
`CHECKMULTISIG` with surplus signatures, and as SLH-DSA's randomized signatures already allow). No signer can be
harmed by it. Option (b) of Q-MS-6, a per-position message `H(SigHash_i ‖ position)`, would bind positions but
forces signers to know their position and gives HSMs a non-standard message, for no security gain.

Invariant I15 holds unchanged: every legacy, PQ and Ironwood signature in a TCASH-format transaction commits to
`pq_sig`, now including multisig inputs and outputs. The mutation test is extended to the new fields.

### 2.3 Consensus rules (TCASH networks, from TcashPq) **[CONSENSUS]**

Added to PLAN-PQ3-SPEC §3. For each `PqIn` with kind `0x81` spending `PqOut` `o`:

1. `PqIn.kind == o.kind` (`0x81`).
2. `pk_1 < pk_2 < … < pk_n` strictly (bytewise).
3. `MultiKeyHash(0x81, k, n, pks) == o.commitment`.
4. `signers` has exactly k bits set, all below bit n.
5. `sighash_type == 0x01`.
6. For the j-th set bit (ascending), at position p: `Verify(pk_{p+1}, SigHash_i, sig_j)` succeeds. **All k must
   succeed**; there is no early accept.

Unchanged rules apply to multisig exactly as to single-key PQ3: value pool and ZIP 209 (I13, transparent pool)
**[MINT]**; FA-02 coinbase total **[MINT]**; P6; coinbase maturity; double-spend; lock time with `sequence`;
outpoint numbering (Q-PQ3-7); "has inputs and outputs"; expiry. A legacy input spending a `0x81` output, or a `PqIn`
of kind `0x01` spending it, is invalid (rule 1 and the existing cross-kind rule).

Errors: new `SpendError` variants `KindMismatch`, `KeysNotAscending`, `CommitmentMismatch`, `InvalidSignerSet`,
`InvalidSignature { position }`. Zebra runs the k verifications on the blocking pool per transaction, as today.

**Nothing existing is weakened.** Kind `0x01` parsing, hashing, verification and costs are byte-for-byte unchanged;
existing vectors must still pass.

### 2.4 Cost, limits and fees

**Verification work stays bounded by size.** Every SLH-DSA verification needs a 7,856-byte signature in the block, so
a 2,000,000-byte block carries at most ⌊2,000,000 / 7,856⌋ = **254** verifications, single-key or multisig, the same
bound as PLAN-PQ3-SPEC §3 rule 10. Hashing the keys is ≤ 515 bytes per input. No sigop count, per-transaction cap or
weight is needed beyond `N_MAX` (Q-MS-11).

**ZIP 317 (byte-based, 400 zat per logical action, P26):** no formula change. Zebra's
`unmined/zip317.rs` and the librustzcash fee rule already add `txin.serialized_size()` per PQ input, which becomes
kind-aware. The wallet must know k and n (from the descriptor) to estimate the fee before signing.

| Transaction | `t_in` bytes | logical actions | fee (zat) | fee (TCSH) |
|---|---|---|---|---|
| single-key PQ3, 1-in-2-out (reference) | 7,930 | 53 | 21,200 | 0.000212 |
| **2-of-3, 1-in-2-out** (pay hot wallet + change) | 15,854 | ⌈105.7⌉ = 106 | **42,400** | 0.000424 |
| 2-of-3, 2-in-2-out | 31,708 | 212 | 84,800 | 0.000848 |
| 2-of-3 → Ironwood + multisig change | 15,854 | 106 + 2 | 43,200 | 0.000432 |
| **3-of-5, 1-in-2-out** | 23,774 | ⌈158.5⌉ = 159 | **63,600** | 0.000636 |
| 1-of-2, 1-in-2-out | 7,966 | 54 | 21,600 | 0.000216 |

Outputs: 2 × 41 bytes = 82 → 3 actions, below the input side in every row.

Capacity: ~125 2-of-3 spends or ~83 3-of-5 spends per 2 MB block (~5 or ~3 per second at 25 s blocks); ample for
reserves and treasuries, which spend rarely.

### 2.5 Mempool policy and dust **[POLICY]**

- **Dust (Q-MS-10):** k and n are hidden in the output, so the mempool cannot price its eventual spend. **Rec:** dust
  threshold for kind `0x81` = 3 × the fee of the cheapest possible multisig spend (1-of-2, 54 actions × 400 = 21,600)
  = **64,800 zat**, as a constant with a derivation test next to `PQ_SLH_DSA_SHA2_128S_DUST_THRESHOLD`. Wallets apply
  the real threshold for multisigs they know (2-of-3: 3 × 42,400 = 127,200) when paying into them. Relay policy only;
  a block with a smaller output is valid.
- Standardness: no other new rule. Surplus bytes, unknown kinds and out-of-range k/n are already parse failures.
- Mempool verification uses the same code path as blocks (`verify_pq_input`), so policy and consensus cannot diverge.

---

## 3. Wallets and tooling

All of §3 is **[WALLET]** or **[POLICY]**: no consensus change. What exists today: the wallet has the PCZT RPCs
`pczt_create`, `pczt_prove`, `pczt_inspect`, `pczt_sign`, `pczt_combine` and `pczt_extract`
(`wallet/zallet-core/src/components/json_rpc/methods.rs`), but they cannot carry PQ3 data
(`build_for_pczt` returns `Error::PqUnsupportedByPczt`), and `pczt_inspect` reports creator-recorded data without
verifying it ("nothing is cryptographically verified until `pczt_extract`"). This section extends those RPCs rather
than adding a parallel set.

### 3.1 PCZT for PQ3 (P63 (2)), extended for multisig

P63 (2) orders the work: (1) paying `tcpq` outputs; (2) spending single-key PQ3 inputs from an offline signer; this plan
adds (3) multisig inputs and outputs. One format change covers all three (Q-MS-15: a new TCASH PCZT version with a
`pq` bundle; the v2 encoding with Ironwood stays readable).

PCZT `pq` bundle fields:

| Level | Field | Roles that set it |
|---|---|---|
| input | `prevout`, `sequence`, `kind`, spent `value`, spent `key_hash`/commitment | Creator |
| input | single-key: `pk`, optional `zip32_derivation` (seed fingerprint, path) | Creator / Updater |
| input | multisig: `k`, `n`, `pks`, per-key optional `zip32_derivation` (the descriptor's origins) | Creator / Updater |
| input | `partial_signatures: map pk → sig` (7,856 bytes each) | Signer; merged by Combiner |
| input | final witness (`pk`/`sig`, or `signers` + `sigs`) | Spend Finalizer |
| output | `value`, `kind`, `key_hash`/commitment; for change, the full descriptor, so any signer can recompute that the output pays the same multisig | Creator / Updater |
| global | `consensus_branch_id`, `coin_type`, `expiry_height` (already in PCZT `common`); new creator metadata `created_at_height` and `created_at_time`, so an offline `inspect` can turn the expiry into a date (§3.2) | Creator |

Roles: **Creator** (online; `build_for_pczt` with PQ inputs/outputs; fee for the final size from k and n; sets the
expiry, §3.2) → **IO Finalizer** (online; locks inputs and outputs, signs Ironwood dummy spends) → **Prover** (online,
§3.4) → **Verifier** (anyone: `MultiKeyHash(preimage) == spent commitment`, amounts, fee, change descriptor, shielded
outputs, §3.6) → **Signer** (offline, §3.3; signs for each key whose origin matches its seed or key file,
double-computes) → **Combiner** (unions `partial_signatures`; refuses PCZTs that differ in anything but signatures and
proofs) → **Spend Finalizer** (once ≥ k signatures exist, picks the k lowest positions, sets the bitmap, verifies every
signature) → **Tx Extractor** (TCASH v6 bytes; runs the same `verify_spend` before handing out the transaction).

Signing does not depend on proving: the Halo2 proof is authorizing data, outside every signature digest, so holders
may sign before or after `pczt_prove`.

Sizes: a 2-of-3, 1-input PCZT with two signatures is ~17 KB, plus the Ironwood actions and proof when present; too
large for one QR code, fine for files, USB or animated QR. SLH-DSA-SHA2-128s signing takes ~0.1–1 s per signature on
a desktop.

### 3.2 Expiry, and what else can go stale (blocker fix)

Holders sign hours or days apart. **Today a PCZT dies within the hour:** the builder sets `nExpiryHeight = target
height + default_tx_expiry_delta`, which on TCASH (`TcashPq`) is `NU7_DEFAULT_TX_EXPIRY_DELTA` = **120 blocks ≈ 50
minutes** at 25 s (`zcash_primitives/src/transaction/builder.rs`; Zcash's pre-NU7 value is 40 blocks), and
`pczt_create` keeps the builder's value (`pczt_create.rs`: "Do not override the builder-derived expiry height").

**What consensus allows (checked in code):** `nExpiryHeight = 0` means **no expiry** on TCASH, as on Zcash (protocol
spec: "if a transaction is not a coinbase transaction and its nExpiryHeight field is nonzero, then it MUST NOT be mined
at a block height greater than its nExpiryHeight"; Zebra's `Transaction::expiry_height()` maps 0 to `None`, and
`non_coinbase_expiry_height` then skips the check). The maximum is 499,999,999. Zebra has no "expiring soon" mempool
rule; the mempool evicts a transaction when the tip reaches its expiry height, and never by expiry if it is 0. So the
fix needs **no consensus change**.

**Plan:** multisig and offline-signer PCZT creation takes an explicit expiry (Q-MS-16):

| Option | Meaning |
|---|---|
| `--expiry 7d` (**default** for multisig PCZTs) | `nExpiryHeight = tip + ⌈duration / 25 s⌉`; 7 days = **24,192 blocks** |
| `--expiry <duration>` / `--expiry-height <h>` | any duration or absolute height |
| `--expiry none` | `nExpiryHeight = 0`, with a warning: a fully signed transaction then stays valid until one of its inputs is spent by another transaction, and the only way to cancel it is to spend an input elsewhere |

The expiry is in the header digest that every signature commits to, so extending it means signing again. `inspect`
shows it as a height **and** a wall-clock time: offline, estimated from the PCZT's `created_at_height` and
`created_at_time` at 25 s per block (labelled as an estimate); online, also from the current tip ("expires in ~5 d
22 h").

**Everything that can go stale while a PCZT waits for signatures:**

| Item | Goes stale? | Handling |
|---|---|---|
| Expiry | yes, at `nExpiryHeight` | above |
| **Consensus branch ID** | yes, across a network upgrade: every signature commits to the branch ID, and a transaction is valid only under the branch active at the height it is mined | the creator caps the expiry at the activation height − 1 of any scheduled upgrade it knows, and says so; after an upgrade, rebuild and re-sign |
| **Ironwood anchor** | **no**, for the output-only Ironwood bundle of a refill (§3.4) | Zebra requires `anchorIronwood`, whenever there are Ironwood actions (output-only bundles included), to be some earlier block's final Ironwood root (`zebra-state/src/service/check/anchors.rs`), and keeps every final root for ever (`ironwood_anchors` column family), so a valid anchor never expires. The creator uses the **empty-tree root** (`orchard::Anchor::empty_tree()`, as the builder already does for coinbase Ironwood bundles), which no reorg can remove. Multisig PCZTs never spend Ironwood notes, so they never need a recent anchor |
| Inputs | yes, if a UTXO is spent by another transaction meanwhile | the wallet locks the UTXOs of an outstanding PCZT until it is extracted, expires or is abandoned (`tcash pczt abandon`); the Combiner and Finalizer report "input already spent" |
| Fee | not by itself: the relay fee is fixed at 400 zat/action (P26) | none |
| Proof | no: the Halo2 proof is bound to the actions and anchor, not to the tip | none |

### 3.3 Offline signing (requirement)

**Requirement:** `tcash pczt inspect` and `tcash pczt sign` work with **no network, no node and no synced wallet**:
only the PCZT file plus either the seed (the wallet's encrypted seed file) or a **participant key file** (the SLH-DSA
secret seeds of one multisig account's indexes, exported by `tcash multisig keys export --secret`, so a signing
machine need not hold the full seed). They are pure functions of their inputs.

The PCZT carries everything the signer needs, and the signer trusts nothing else:

| Needed to sign or inspect | Carried as |
|---|---|
| The signature digest | every effecting field of the transaction (all bundles), and the spent value and commitment/key hash of **every** PQ input (and legacy inputs' amounts and scripts) |
| That the input really is the agreed multisig | the preimage `k, n, pks`; the signer recomputes the commitment and compares it with the descriptor the holder stored |
| Change | the change descriptor; the signer recomputes its commitment |
| Network and upgrade | `consensus_branch_id`, `coin_type` |
| Expiry in time | `expiry_height`, creation height and time |
| Shielded recipients | the Ironwood output plaintexts (§3.4) |

The wallet RPCs `pczt_sign` and `pczt_inspect` stay; the CLI adds a standalone path that calls the librustzcash PCZT
roles directly, without starting the wallet or contacting a node.

**No hardware wallet signs SLH-DSA today** (no consumer device supports SLH-DSA, let alone TCASH's PQ3 digest), so
holder keys live on **air-gapped computers** running the **reproducible release build**, verified against the signed
`SHA256SUMS` on a connected machine before transfer. PCZTs move by USB or file. The signer computes each SLH-DSA
signature twice (fault defence, §1.6).

**Test (MS-T2):** on Linux, run `tcash pczt inspect` and `tcash pczt sign` inside a network namespace with no
interfaces (`unshare --net --map-root-user`), with no node configured and no wallet database, once from a seed file
and once from a participant key file; the signatures must verify, and the sighash and the inspect summary must equal
the online signer's. A unit test pins that the signer API takes no network or state handle.

### 3.4 Refilling a hot wallet

Two supported shapes, both in the Testnet trial (§4):

| Shape | Outputs | Fee (2-of-3, 1 input) |
|---|---|---|
| (a) to a single-key `tcpq1q…` address | hot-wallet `PqOut` + multisig change | 106 actions → 42,400 zat |
| (b) directly to an Ironwood address (UA) | Ironwood output (2 actions with padding) + multisig change | 108 actions → 43,200 zat |

For (b), the Ironwood bundle is **output-only**: its only spends are the builder's dummy padding spends, whose random
keys and signatures the online IO Finalizer handles. An output-only bundle needs **no spending key**, so the **Prover
runs on the online creator** (`pczt_prove`, which caches the Halo2 proving key). **Offline signers never prove** and
never hold Ironwood keys. The anchor is the empty-tree root (§3.2).

The PCZT carries each Ironwood output's plaintext (`recipient`, `value`, `rseed`, and the memo), as PCZT does for
Orchard outputs. `inspect` **verifies** them instead of trusting them: it recomputes the note commitment `cmx` from
recipient, value, `rseed` and the action's `rho`, and decrypts `enc_ciphertext` with the `esk` derived from `rseed`
(ZIP 212), so the recipient and amount it shows are facts, and the recipient can find the note. If a Redactor removed
the plaintext, `inspect` shows the output as **unverified**, and `sign` refuses unless `--accept-unverified-shielded`.

### 3.5 Paying into a multisig; many inputs; consolidation

**Paying a multisig:** `z_sendmany` and `z_sendfromaccount` accept a `tcpq1s…` recipient exactly as they accept
`tcpq1q…` (a transparent-pool recipient, `payments.rs`), and so does `pczt_create`. Privacy policy: from shielded funds
the payment needs **`AllowRevealedRecipients`**; from transparent or PQ3 funds, **`AllowFullyTransparent`** (as
`tcash_pq3_send.rs` requires today for PQ3). The send path refuses an amount below the `0x81` dust threshold,
**64,800 zat** (§2.5; the P49 (3) pattern), and, when the recipient is a multisig the wallet has imported, below its
real threshold (3 × its spend fee: 127,200 zat for 2-of-3).

**Many inputs:** consensus caps only the transaction size, and Zebra has no transaction-size or PQ policy limit below
the 2,000,000-byte block (`MAX_BLOCK_BYTES`; the only per-transaction policy limits are sigop counts, and PQ inputs
count zero sigops). So one transaction holds at most ~**125** 2-of-3 inputs (15,854 bytes each) or ~**83** 3-of-5
inputs, and would fill a block on its own. Wallet policy (Q-MS-18): at most **50 multisig inputs per transaction**
(~790 KB for 2-of-3; ~1 minute of SLH-DSA signing per holder); larger consolidations go in batches.

**Input selection** picks the **fewest inputs** that cover the payments and fee (largest first, then swaps in the
smallest single input that suffices), since each input costs ~21,200 zat per signature. `inspect` states the input
count and whether it is the minimum possible for these outputs.

**Consolidation:** `tcash multisig consolidate --address tcpq1s…` spends up to 50 UTXOs to **one output at the same
address**. Example: 10 2-of-3 inputs = 158,540 bytes → 1,057 actions → **422,800 zat**. `inspect` labels it
"consolidation: all value returns to the same multisig, minus the fee".

### 3.6 What signers see (`inspect`, and `sign` before signing)

`tcash pczt inspect` / `pczt_inspect` (and `sign`, which prints the same summary and asks for confirmation unless
`--yes`) reports, from verified fields only:

1. **Totals:** total in; total out to others; change; fee (= in − out), also in logical actions.
2. **Each output**, marked **CHANGE** when its commitment equals that of the descriptor being spent (or of another
   descriptor the holder has stored), otherwise a payment with its address and amount; shielded outputs verified as in
   §3.4.
3. **Allow-list:** holders agree beforehand on a destination allow-list file (one address per line, with a label), and
   each holder stores the same file; `inspect` prints its SHA-256 so holders can compare it out of band. Any output to
   an address not on the list and not change gets a loud **WARNING: destination not on the agreed allow-list**, and
   `sign` refuses unless `--accept-unlisted` is given (Q-MS-17).
4. Expiry (height and estimated date), branch ID and network, inputs (count; minimum or not), and which key positions
   have signed so far.

### 3.7 Wallet and node RPCs

New wallet RPCs; the PCZT RPCs are extended, not duplicated:

| RPC | Does |
|---|---|
| `z_exportmultisigkeys account start count` | the holder's participant public keys with origins (§1.6) |
| `z_createmultisig k [keys]` | descriptor + address from public keys (pure function; also offline in the CLI) |
| `z_importmultisig descriptor [label] [birthday_height]` | watch the multisig (watch-only, plus "can sign" for keys whose origin matches this wallet's seed); rescans from the birthday |
| `z_listmultisig` | imported multisigs: address, descriptor, k-of-n, balance, our keys, outstanding PCZTs |
| `pczt_create` (extended) | multisig `from` address, `expiry` (§3.2), Ironwood or `tcpq` recipients, fewest-input selection, input cap |
| `pczt_inspect` (extended) | §3.6, verifying PQ preimages, change and shielded outputs |
| `pczt_sign` (extended) | signs single-key and multisig PQ inputs; allow-list and confirmation rules of §3.6 |
| `pczt_combine`, `pczt_prove`, `pczt_extract` (extended) | PQ partial signatures; Spend Finalizer and a local `verify_spend` in `pczt_extract` |
| `z_sendmany`, `z_sendfromaccount` | accept `tcpq1s…` recipients (§3.5) |

Node RPCs (zebrad), no new methods: `getaddressbalance`, `getaddressutxos`, `getaddresstxids` accept `tcpq1s…` through
the existing `tcpq` index (the state stores `kind ‖ commitment` under variants 12/13/14; `PqLock.alg` widens to a kind
type). `validateaddress` / `z_validateaddress` report `"pq_kind": "multisig"`. `getrawtransaction` verbose shows
multisig inputs as `{kind, k, n, keys, signers}`. **Anyone can verify a reserve:** recompute the address from the
published descriptor, then `getaddressbalance` on any node or Zaino (`tcash-indexer`'s `tcpq` index, which must accept
kind `0x81`).

### 3.8 `tcash` CLI (agent-first, JSON envelope per `cli/SCHEMA.md`)

`tcash multisig keys export [--secret]`, `tcash multisig create --k 2 --key … --key …`, `tcash multisig verify
<descriptor> [--address tcpq1s…]` (offline), `tcash multisig import`, `tcash multisig list`, `tcash multisig balance`,
`tcash multisig send --from <address> --to … --amount … [--expiry 7d] --out tx.pczt`, `tcash multisig consolidate`,
`tcash pczt inspect|sign [--allow-list <file>]` (offline-capable, §3.3), `tcash pczt prove|combine|finalize|broadcast|
abandon`. Each refuses a descriptor whose keys are not distinct 32-byte values or whose k/n are out of range, and prints
the address for the holder to compare on every machine (address-substitution defence).

### 3.9 Explorer (v1/v2, `infra/explorer/API.md`)

Address page for `tcpq1s…`: "Post-quantum multisig". Before any spend: "k-of-n not yet revealed" plus an optional
"verify descriptor" box (computed in the browser). After a spend: "2-of-3", the three keys, and per spend which
positions signed. Transaction page: multisig inputs with size and signer positions. API additions: `pq_kind`,
`multisig: {k, n, keys, signers}`; PQ3 adoption views count multisig separately.

### 3.10 General user needs covered

| Need (exchanges, treasuries, escrow, personal 2-of-3, bridge reserves) | Provided by |
|---|---|
| Balance anyone can verify | published descriptor → address; `getaddressbalance`, Zaino, explorer |
| Holders sign separately, hours or days apart, on air-gapped machines | PCZT files; long expiry (§3.2); offline `inspect`/`sign` (§3.3) |
| Know exactly what is being signed | verified totals, change marking, allow-list (§3.6) |
| Refill a hot wallet, transparent or shielded | §3.4 (a) and (b) |
| Receive from ordinary wallets | `z_sendmany` / `z_sendfromaccount` to `tcpq1s…` (§3.5) |
| Many small deposits | fewest-input selection; consolidation (§3.5) |
| **Replace a holder after a lost or compromised key** | the remaining holders (at least k of them) build a new descriptor with the replacement holder's key and **move everything to the new address** (consolidation spends); the old descriptor is retired and the new one published |
| Migration from legacy P2SH multisig | one transaction: legacy 2-of-3 inputs → `tcpq1s…` output (legacy P2SH stays valid, Q11a) |

---

## 4. Rollout

| Step | What |
|---|---|
| Regtest | Multisig is part of TcashPq's rules; Regtest's configurable TcashPq height covers activation tests |
| **Testnet** | Ships in the TcashPq rules of the **new Testnet genesis** at the planned reset, together with T2 (minimum difficulty) and T4 (new magic) (P61, P63; `docs/plans/PLAN-TESTNET-RESET2.md`). **No new network upgrade or branch ID** (Q-MS-13): the reset's new genesis and magic separate old nodes, and pre-reset nodes could not join anyway. If multisig is not ready by the reset date, Q-MS-14 decides whether the reset waits |
| Testnet trial | A public 2-of-3 trial: three holders on three machines (Linux and macOS, at least one air-gapped signer running the release build offline); fund it from ordinary wallets with `z_sendmany` (shielded and transparent sources); publish the descriptor and verify the balance via explorer and Zaino; sign with holders at least a day apart (7-day expiry); refill a hot wallet (a) to a `tcpq1q…` address and (b) directly to an Ironwood UA, checked with `inspect`; an allow-list with one deliberately unlisted destination (must warn and refuse); a consolidation of ≥ 10 small deposits; **holder replacement:** declare one key lost, the remaining two move everything to a new 2-of-3 with a replacement key. The bridge's reserve rehearsal is one run of it |
| Audit | §1–§2 and the PCZT signer in the pre-Mainnet audit scope (AUD1 M11 freeze) |
| **Mainnet** | In TcashPq rules from height 1 (P63). No Mainnet behaviour differs from Testnet |
| Zcash networks | Unchanged: no TCASH-format transactions exist there (explicit `match` arms) |

---

## 5. Security analysis and review items

1. **Commitment collision resistance.** Unlike a single-key hash, a multisig commitment faces *collision* attacks
   by a participant: a dishonest holder who picks its key last could grind keys to make the agreed commitment collide
   with one it controls alone (the P2SH 160-bit issue, PLAN-PQ §2). BLAKE2b-256 gives ~2^128 classical collision
   resistance; quantum collision search (BHT) is ~2^85 queries with ~2^85 memory, which is generally considered
   impractical and is in line with SLH-DSA-128s's category 1. **Cryptographer:** confirm 256 bits suffices, or
   choose a 384-bit commitment (output 57 bytes, address ~90 characters; Q-MS-8). Procedural mitigation regardless:
   holders commit to their keys (hash) before revealing them when building a descriptor.
2. **Domain separation.** Distinct personalization; kind byte first; k and n hashed; fixed lengths so the preimage
   is unambiguous. Confirm no preimage can be parsed two ways and no collision with `KeyHash`.
3. **Signer binding (§2.2).** Review that position binding through distinct keys is sufficient and that the
   unbound bitmap only allows harmless witness malleability.
4. **SLH-DSA properties.** Stateless, ~2^64 signatures per key, so address reuse is safe; public keys revealed at
   spend give nothing (hash-based). Signatures are randomized (hedged), not unique: witness malleability only.
5. **Verifier correctness.** All k verifications must run and succeed; bitmap popcount and range; ascending check;
   no panic on any input (fuzzing). Block and mempool paths share code.
6. **Cross-network replay.** As PLAN-PQ3-SPEC §5.3: separated by histories and coin types; the FB-03 coinbase caveat
   applies if a pool mines two networks to the same multisig (same keys on two networks are impossible with §1.6
   derivation, since coin types differ). Documented, no network byte (Q-PQ3-2 stands).
7. **DoS.** Verification bounded by bytes (§2.4); parse bounds n ≤ 16; preallocation unchanged.
8. **Wallet threats.** Address substitution by a coordinator (each holder recomputes the address from the
   descriptor and compares); change substitution (signers check change descriptors); destination substitution
   (allow-list, §3.6); shielded-output substitution (`inspect` recomputes `cmx` and decrypts, §3.4); fee deception
   (digests commit to amounts); fault attacks on signing (double computation); unsorted or duplicate keys (refused by
   tools); a long-lived or non-expiring signed transaction (`--expiry none`) that someone broadcasts later (cancel by
   spending an input elsewhere; default expiry 7 days, §3.2); a compromised online creator (it can only propose: every
   signer verifies offline from the PCZT alone, §3.3).
9. **Implementation scope for the audit:** `pq.rs` kind/parse/verify, the auth-digest leaf, Zebra parse and
   verification, state `PqLock` kind, dust constant, PCZT signer and finalizer, descriptor parser and checksum.

---

## 6. Alternatives considered

| Alternative | Why not (now) |
|---|---|
| **Script-based** (`OP_CHECKMULTISIGPQ` in a forked `zcash_script`, P2SH/P2WSH-style) | The owner chose non-script PQ3 (Q10a): a script-interpreter fork with lifted 520-byte element and 10 KB script limits is a large audit surface; P2SH's 160-bit hash is too weak for multi-party commitments. A fixed output kind gives the needed k-of-n with a small verifier |
| **Merkle-root commitment** (reveal only the k keys + proofs, taproot-like) | No size gain with 32-byte keys at n ≤ 16 (§1.2); more spec and test surface. Useful later for large n or alternative policies (e.g. timelocked recovery leaves) as another kind (`0x80 | …` space is reserved) |
| **Explicit k, n (or keys) in the output** | Larger, variable-length outputs and UTXO records; new index keys. Gains only pre-spend visibility, which the published descriptor already gives (Q-MS-4) |
| **FROST threshold signing in Ironwood** (RedPallas) | Complementary (P63), private, but classical (discrete log, not post-quantum), interactive rounds, and the balance is not publicly verifiable without sharing viewing keys |
| **Threshold / aggregate hash-based signatures** (MPC-generated SLH-DSA, STARK-aggregated SPHINCS+) | No standard; MPC SLH-DSA signing is very expensive; SNARK/STARK aggregation adds a proof system to consensus. Threshold ML-DSA schemes are research and would add a lattice assumption |
| **One SLH-DSA key split by Shamir/MPC off-chain** | A single on-chain key: reconstruction is a single point of failure, and the chain cannot show the policy |
| **Keep legacy P2SH multisig** | Stays valid (Q11a) but ECDSA is not post-quantum; spends expose keys in flight |
| **ML-DSA keys for multisig** | Smaller signatures (2,420 B) but 1,312-byte keys and a lattice assumption; Q9a chose SLH-DSA. Can be kind `0x82` later |

---

## 7. Work breakdown, estimates and tests

IDs follow the PQ3 series; each is one commit with its tests and a CHANGES.md row. Consensus items are marked.

| ID | Change | Repo | Est. (days) | Consensus |
|---|---|---|---|---|
| MS-0 | Plan approval (§8) and cryptographer review of §1–§2 (§5 items 1–3) | — | — | — |
| MS-L1 | `zcash_transparent::pq`: lock kind type (`0x01`, `0x81`), `MultiKeyHash`, multisig witness parse/serialize, `verify_spend` for kind `0x81`, new errors, `serialized_size` | librustzcash | 3–4 | **[CONSENSUS]** |
| MS-L2 | `zcash_primitives`: auth-digest leaf for multisig witnesses; builder `add_pq_multisig_input` (local keys or external signatures); fee sizing | librustzcash | 2–3 | **[CONSENSUS]** |
| MS-L3 | `zcash_address`: accept kind `0x81` in `tcpq`, refuse it in the UA receiver; vectors | librustzcash | 1 | address layer |
| MS-L4 | Participant key derivation (§1.6); descriptor type, parser, checksum, sorting; vectors + independent Python | librustzcash | 2 | — |
| MS-Z1 | zebra-chain: parse, sizes, preallocation, `PqLock` kind, value pool; state disk format accepts kind `0x81` (format bump if needed; new Testnet genesis anyway) | zebra | 2–3 | **[CONSENSUS] [MINT]** (value pool) |
| MS-Z2 | zebra-consensus/zebra-script: rules §2.3 on block and mempool paths; blocking-pool verification of k signatures | zebra | 2 | **[CONSENSUS]** |
| MS-Z3 | Mempool dust for `0x81` (§2.5); RPC: `validateaddress`, `getrawtransaction` verbose, `getaddress*` | zebra | 1–2 | [POLICY] |
| PCZT-PQ1 | PCZT format with a `pq` bundle (inputs, outputs, change descriptors, creation height/time); paying `tcpq` outputs (P63 (2) step 1) | librustzcash | 3 | — |
| PCZT-PQ2 | Spending single-key PQ3 inputs from an offline signer (P63 (2) step 2); explicit expiry in `pczt_create` with the upgrade cap (§3.2) | librustzcash, wallet | 4–5 | — |
| PCZT-PQ3 | Multisig inputs: fields, Verifier, Combiner, Spend Finalizer | librustzcash | 3–4 | — |
| PCZT-PQ4 | Verified `inspect` (§3.6): totals, change marking, allow-list, shielded-output verification (`cmx` + decryption, §3.4), expiry in wall-clock terms | librustzcash, wallet, cli | 3 | — |
| MS-W1 | Wallet: participant keys and key-file export, descriptor import (watch-only + can-sign), UTXO tracking and locking for outstanding PCZTs, fewest-input selection, 50-input cap, consolidation, `z_sendmany`/`z_sendfromaccount` to `tcpq1s…` with dust and policy checks, RPCs §3.7 | wallet | 8–10 | — |
| MS-I1 | Zaino `tcpq` index and compact-block PQ data accept kind `0x81` | zaino | 1–2 | — |
| MS-C1 | `tcash multisig …` and `tcash pczt …` (§3.8), including the standalone offline `inspect`/`sign` path (§3.3), SCHEMA.md | cli | 4–5 | — |
| MS-E1 | Explorer backend and API fields (§3.9) | infra/explorer | 2 | — |
| MS-V1 | **Publish test vectors as soon as each set is fixed**, without waiting for the rest: descriptor → commitment → address (after Q-MS-1–5, 8 and the cryptographer), participant key derivation (after Q-MS-9), and full-transaction sighash/txid/auth vectors (after MS-L2), as JSON under `docs/tcash/vectors/pq3-multisig/` with the independent Python script, marked provisional until the Testnet reset, so integrators and a second implementation can build against them early | docs | 1 | — |
| MS-T1 | E2E on Regtest (real zebrad): 2-of-3 and 3-of-5 across three wallet processes, invalid-spend suite; then the Testnet trial (§4) | all | 3–4 | — |
| MS-T2 | Offline-signer test: `inspect` and `sign` in a network namespace with no interfaces, no node and no wallet database, from a seed file and a participant key file (§3.3); run on the Linux test machine | cli | 1 | — |
| MS-D1 | User and exchange guide: descriptors, verification, allow-lists, expiry, air-gapped signing, hot-wallet refills, holder replacement, fees | docs | 1–2 | — |

Total ~45–58 engineer-days; consensus core (MS-L1, L2, Z1, Z2) ~10–12 days plus vectors.
Order: MS-L1 → L3/L4 (→ MS-V1 address and key vectors) → L2 (→ MS-V1 transaction vectors) → Z1 → Z2 → Z3 (consensus,
before the Testnet reset); PCZT-PQ1–4, MS-W1, C1 and T2 in parallel after v0.1.1 (P63 (2)); MS-I1, E1, T1 before the
trial.

### Test plan

| Area | Tests |
|---|---|
| Vectors | descriptor → sorted keys → `MultiKeyHash` → address (Mainnet, Testnet, Regtest), fixed; participant key derivation seed → pk; full multisig transactions (2-of-3, 3-of-5, 1-of-2, 16-of-16) with bytes, txid, auth digest and each input's sighash |
| Independent recomputation | a Python script (hashlib BLAKE2b, Bech32m) reproduces commitments, addresses, participant keys and the auth-digest leaf; Rust recomputation of the digest leaves in `tcash_pq3_tests.rs` |
| Consensus (librustzcash and Zebra, block and mempool paths) | accept exactly-valid spends; reject each rule of §2.3: kind mismatch, unsorted keys, duplicate keys, wrong commitment, popcount ≠ k, bit ≥ n, signature by a non-listed key, signature moved to another position, signature from another input, wrong sighash type, k−1 valid + 1 invalid; parse rejects n ∈ {0, 1, 17, 255}, k ∈ {0, n+1}, truncation, trailing bytes |
| Mutation | every multisig field changes the auth digest (witness) or the txid (outputs) as §2.2 says; I15 mutation test covers multisig inputs/outputs |
| Value and coinbase [MINT] | coinbase paying `0x81`: allowed total accepted, +1 zat rejected (FA-02 paths); maturity 99/100; P6; I13 property test with multisig |
| Fees and policy | §2.4 table reproduced by Zebra and librustzcash; dust 64,800 boundary; derivation test |
| Regression | every existing PQ3 and Zcash vector unchanged; kind `0x01` sizes and fees unchanged |
| Property / fuzz | parse/serialize round trip; fuzz the multisig parser and verifier (no panics) |
| Cross-implementation | librustzcash builder ↔ Zebra verifier; PCZTs produced on Linux signed on macOS and vice versa; Zaino and zebrad report the same balance; explorer matches `getaddressbalance` |
| E2E | three `tcash-wallet` instances, separate seeds, offline signing by file, broadcast, spend change again |
| PCZT and tooling | expiry: default 24,192 blocks, `none` → 0, cap before a scheduled upgrade, a PCZT signed past its expiry is refused by `extract`; a PCZT built before a Regtest upgrade and extracted after it is refused with a clear "rebuild" message; refill (b) with the empty-tree anchor mined many blocks later; `inspect` detects a tampered Ironwood recipient/value/`rseed`, a tampered change descriptor, an unlisted destination (refusal without `--accept-unlisted`), and reports correct totals; input selection uses the fewest inputs; 50-input cap; consolidation; `z_sendmany` to `tcpq1s…` with each privacy policy and the 64,800 dust boundary |
| Offline signer | MS-T2 (§3.3): a network namespace with no interfaces, no node, no wallet DB; seed file and participant key file |

---

## 8. Owner decisions (multiple choice, recommended option first)

| # | Question | Options |
|---|---|---|
| Q-MS-1 | How does the output commit to the n keys, and what does a spend reveal? | **(a) Flat hash of all n keys; a spend reveals all n keys (32 B each) + bitmap + k signatures** (2-of-3 input 15,854 B) · (b) Merkle root; a spend reveals only the k signing keys + Merkle proofs (no size gain at n ≤ 16; more to audit) · (c) all keys in the output itself (variable-length outputs, ~100–500 B) |
| Q-MS-2 | Maximum n | **(a) 16** (16-bit bitmap) · (b) 15 (legacy P2SH's practical limit) · (c) 32 (32-bit bitmap) |
| Q-MS-3 | Output kind byte and address format | **(a) kind `0x81` (= multisig flag `0x80` + alg 1) in the existing byte; same `tcpq` HRPs; addresses start `tcpq1s…`; not allowed in unified addresses** · (b) new HRPs `tcpqms`/`tcpqmstest`/`tcpqmsregtest` with the same data · (c) kind `0x02` with the same HRP (multisig and single-key addresses look alike, `tcpq1q…`) |
| Q-MS-4 | Where k and n live | **(a) Inside the commitment** (41-byte output like single-key; k-of-n public at the first spend or from the published descriptor) · (b) explicit in the output and address (43-byte output, longer address, visible before spending) |
| Q-MS-5 | Key order | **(a) Consensus requires strictly ascending keys** (one address per key set; proves keys distinct) · (b) any order, consensus checks only that keys are distinct (allows fixed role order; two addresses per key set) · (c) no rule (duplicate keys possible; wallet-only checks) |
| Q-MS-6 | What each signer signs | **(a) The input's existing PQ3 signature digest, unchanged** (binding via distinct keys; signers need not know their position) · (b) `H(sighash ‖ position)` per signer (binds positions; non-standard message for HSMs) |
| Q-MS-7 | Range of k | **(a) `1 ≤ k ≤ n`** (1-of-n allowed) · (b) `2 ≤ k ≤ n` |
| Q-MS-8 | Commitment hash size (pending the cryptographer) | **(a) BLAKE2b-256, personalization `TcashPQ3MultiKey`** (41-byte output, 64-char address) · (b) BLAKE2b-384 (57-byte output, ~90-char address) |
| Q-MS-9 | Holder key derivation | **(a) ZIP 32 registered, context `"TCASH PQ3 SLH-DSA multisig"`, ZipNumber 21584, subpath `[coin_type', account', index']`** (independent of single-key keys) · (b) the single-key PQ3 context with an extra subpath element (shares a tree with spending keys) · (c) reuse single-key PQ3 keys |
| Q-MS-10 | Mempool dust for multisig outputs | **(a) 64,800 zat** (3 × the cheapest multisig spend, 1-of-2; wallets use the real k-of-n threshold for their own) · (b) 63,600 (same as single-key) · (c) 127,200 (assume 2-of-3) |
| Q-MS-11 | Fee weight | **(a) No extra weight: byte-based ZIP 317 as is** (2-of-3 spend 42,400 zat; verification bounded by bytes) · (b) an extra charge per signature verification |
| Q-MS-12 | Coinbase paying a multisig output | **(a) Allowed, like single-key PQ3** (P6 and maturity apply when spent; useful for pool treasuries) · (b) Forbidden |
| Q-MS-13 | Activation | **(a) Part of the TcashPq rules from height 1 on the reset Testnet and on Mainnet; no new upgrade or branch ID** · (b) a new TCASH network upgrade and branch ID |
| Q-MS-14 | If multisig is not ready by the planned Testnet reset (T2/T4) | **(a) The reset waits for the consensus part (MS-L1–Z3; tooling can follow)** · (b) Reset without multisig; another Testnet reset later adds it |
| Q-MS-15 | PCZT format for PQ3 | **(a) A new TCASH PCZT version with a `pq` bundle (single-key and multisig); older versions stay readable** · (b) Extend the existing v2 encoding in place |
| Q-MS-16 | Default expiry of multisig (and offline-signer) PCZTs; consensus already allows 0 = no expiry (§3.2), so this is wallet policy | **(a) 7 days (24,192 blocks), configurable; `--expiry none` allowed explicitly with a warning** · (b) no expiry by default (a signed transaction stays valid until an input is spent elsewhere) · (c) 24 hours (3,456 blocks) |
| Q-MS-17 | A signer's PCZT pays an address that is not on the holders' agreed allow-list (and is not change) | **(a) `inspect` warns loudly and `sign` refuses unless `--accept-unlisted` is given** · (b) warn only, sign normally · (c) no allow-list feature |
| Q-MS-18 | Wallet cap on multisig inputs per transaction (consensus allows ~125 2-of-3 inputs, one full block) | **(a) 50 inputs (~790 KB for 2-of-3); larger consolidations in batches** · (b) as many as fit in a block (~125 for 2-of-3) · (c) 25 inputs |
| Q-MS-19 | What an air-gapped signing machine holds | **(a) Either the wallet seed or a participant key file (only that multisig account's SLH-DSA secrets); the key file is recommended** · (b) the wallet seed only · (c) participant key files only |
