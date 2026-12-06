# TCASH PQ3 implementation spec: post-quantum transparent (SLH-DSA)

Status: **APPROVED 2026-12-03**: the owner accepted every recommended option of §12, including Q-PQ3-13 and the ZIP 32 identifier (PLAN P22; see §12a).
Extends [PLAN-PQ.md](PLAN-PQ.md) §5–§7 (approved for PQ3 on 2026-12-03, decisions in §7a). PQ1 (hybrid note
encryption) is **not** part of this spec.

Decided inputs (not re-asked): SLH-DSA-SHA2-128s (Q9a); a new non-script input/output type verified directly by Zebra
(3B, Q10a); legacy ECDSA stays valid, wallets default to PQ3 and auto-sweep (Q11a); byte-based ZIP 317 (Q12a); TCASH
Testnet genesis reset with TcashPq at height 1 (Q13a); new `TcashPq` branch ID, `getblockchaininfo` lists only the
current TCASH upgrade (Q14a); RustCrypto `slh-dsa`, covered by our audit (Q15a); recovered Ironwood funds go to PQ3
(Q8a). PLAN-PQ §5.2: the signature digest commits to **all** input amounts and key hashes; §5.1: an algorithm byte for agility.

Notation: `‖` concatenation; `H_p(x)` = BLAKE2b-256 with 16-byte personalization `p`; integers little-endian unless
stated; `CompactSize` as in Bitcoin; **(choice)** marks a value this spec proposes and §12 asks about.

---

## 1. Network upgrade `TcashPq`

| Item | Value |
|---|---|
| librustzcash | `NetworkUpgrade::TcashPq` (TCASH chain only) and `BranchId::TcashPq` |
| Branch ID | a new u32 drawn uniformly at random when PQ-L1 is written, checked against every Zcash branch ID ever assigned, retired or reserved and against `TcashNu7` (`0x7B5AA02F`), as L6 did. Recorded in CHANGES.md |
| Rules | exactly `TcashNu7`'s rules (Sprout off, Sapling rejected by Z5, Orchard frozen, Ironwood protocol V3, Halo2 key era unchanged) **plus** §2–§8 of this spec |
| Activation | TCASH Mainnet: height 1. TCASH Testnet: height 1 on a **new genesis** (Q13a; §11). TCASH Regtest: configurable, default 1, so tests can activate it later |
| `TcashNu7` | stays defined (Regtest with a later TcashPq height, tests). Never current on Mainnet or the new Testnet |
| Zebra | `NetworkUpgrade::TcashPq` with the network-aware branch-ID mapping of Z12; P11/Q14a: `getblockchaininfo.upgrades` on TCASH lists only the current TCASH upgrade |
| Invariant I14 | after TcashPq activation on a TCASH network, only the TCASH format (§2) is valid, in blocks and the mempool, coinbase included; Zcash v5 and v6 transactions are rejected (common path, Z12 pattern) |

## 2. Transaction format (TCASH v6)

A transaction is in the TCASH format iff its header is `fOverwintered = 1`, `nVersion = 6` and `nVersionGroupId =
TCASH_PQ_VERSION_GROUP_ID` **(choice, Q-PQ3-1)**: a new u32 drawn at random and checked against every Zcash version
group ID (v3–v7), so a future Zcash format can't collide. Its `nConsensusBranchId` must be `TcashPq`.

| # | Field | Encoding | Notes |
|---|---|---|---|
| 1 | header | `u32` (`6 | 1<<31`) | |
| 2 | `nVersionGroupId` | `u32` | `TCASH_PQ_VERSION_GROUP_ID` |
| 3 | `nConsensusBranchId` | `u32` | `TcashPq` |
| 4 | `lock_time` | `u32` | |
| 5 | `nExpiryHeight` | `u32` | |
| 6 | transparent bundle | as ZIP 225 (`tx_in_count`, `tx_in`, `tx_out_count`, `tx_out`) | legacy ECDSA, unchanged |
| 7 | Sapling bundle | as ZIP 225 v5 | must be empty (Z5) |
| 8 | Orchard bundle | as Zcash v6 | must be empty (pool frozen, I6) |
| 9 | Ironwood bundle | as Zcash v6 | unchanged by PQ3; PQ1 would change it (Q-PQ3-1) |
| 10 | `nPqIn` | `CompactSize` | |
| 11 | `vPqIn` | `nPqIn` × `PqIn` | |
| 12 | `nPqOut` | `CompactSize` | |
| 13 | `vPqOut` | `nPqOut` × `PqOut` | |

Fields 1–9 are byte-for-byte the Zcash v6 layout, so the existing parsers are reused; Sapling and Orchard keep their
(empty) slots, at 2–3 bytes per transaction, so the layout stays aligned with Zcash's.

### 2.1 `PqOut` (41 bytes for alg 1)

| Field | Encoding |
|---|---|
| `value` | `u64`, `0 ≤ value ≤ MAX_MONEY` |
| `alg` | `u8` |
| `key_hash` | 32 bytes, `KeyHash(alg, pk)` (§4) |

### 2.2 `PqIn` (7,930 bytes for alg 1)

| Field | Encoding |
|---|---|
| `prevout` | 32-byte txid ‖ `u32` index (as a transparent `OutPoint`) |
| `sequence` | `u32` |
| `alg` | `u8` |
| `pk` | `pk_len(alg)` bytes, no length prefix |
| `sig` | `sig_len(alg)` bytes, no length prefix |
| `sighash_type` | `u8`; only `0x01` (`SIGHASH_ALL`) is valid (Q-PQ3-3 (a), §3 rule 6) |

Algorithms (lengths are fixed by `alg`, so encodings are canonical):

| `alg` | Scheme | `pk_len` | `sig_len` | Status |
|---|---|---|---|---|
| `0x00` | — | | | reserved, invalid |
| `0x01` | SLH-DSA-SHA2-128s, FIPS 205, pure (§5.3) | 32 | 7,856 | valid from TcashPq |
| `0x02`–`0xFF` | — | | | invalid until a future upgrade defines them |

An unknown `alg` is a **parse error** (the length of the rest of the input is unknown), as an unknown branch ID is today.

### 2.2a Canonical encoding (normative)

A TCASH-format transaction is invalid, and fails to parse, if any of these holds:

1. An `alg` byte, in a `PqIn` **or** a `PqOut`, is not a defined, active algorithm (`0x00` and `0x02`–`0xFF` today).
2. `nPqIn` or `nPqOut` is a non-canonical `CompactSize` (a value encoded in more bytes than needed), or exceeds
   `0x02000000` (the `CompactSize` bound of the Zcash encoding).
3. A `PqOut.value` exceeds `MAX_MONEY`.
4. Any field is truncated. A transaction ends exactly after `vPqOut`: in a block the next transaction starts there, and
   a block's transactions must parse back to back (a byte left over between them is the start of the next one and
   must parse as such). With fixed lengths per `alg` and canonical counts, the encoding is **canonical**: re-serializing
   a parsed transaction gives exactly the bytes parsed, so one transaction has one encoding.
5. A raw transaction submitted to a TCASH node (`sendrawtransaction`) with bytes after `vPqOut` is rejected (policy,
   PQ-Z4). The bytes after a transaction are outside its txid and authorizing data, so they can't change it.

`sighash_type` is not a parse rule: any byte parses, and §3 rule 6 rejects values other than `0x01`, so the error is a
typed consensus error rather than a parse failure.

### 2.3 Outpoints

PQ outputs share the transaction's output index space **(choice, Q-PQ3-7)**: legacy outputs are numbered `0 … n−1`
and PQ outputs `n … n+m−1`, where `n = tx_out_count`. So `OutPoint` stays one type, the UTXO set stays keyed by it, and
there's no cross-kind ambiguity. A legacy input that references a PQ output, or a `PqIn` that references a legacy output,
is invalid.

## 3. Consensus rules (TCASH networks, from TcashPq)

Rule placement: parsing in librustzcash and Zebra's deserializer; the rest in Zebra's shared checks (block and mempool
paths), with signature checks on the verifier's blocking pool, as transparent scripts are today.

1. **Format:** §1 I14 and §2. A TCASH-format transaction is invalid on Zcash networks and before TcashPq.
2. **Coinbase:** `nPqIn = 0`. PQ outputs are allowed (P1). Coinbase maturity (100 blocks) applies to PQ coinbase outputs.
   **Block reward (FA-02, [MINT]):** in the miner-fees rule (protocol spec §7.1.2, Zebra `miner_fees_are_valid` in
   `zebra-chain/src/parameters/network/subsidy/check.rs`) the coinbase transaction's *total output value* is
   `Σ legacy outputs + Σ PqOut.value − vbalanceSapling − vbalanceOrchard − vbalanceIronwood + totalDeferredOutput(height)`.
   Leaving `Σ PqOut.value` out would let a miner create PQ coinbase outputs from nothing (ZIP 209 only checks that pools
   stay ≥ 0). The same total is used wherever Zebra checks the coinbase against subsidy plus fees: block verification,
   the block template, and blocks whose transactions were already verified by the mempool. Tests (I1): PQ-only and
   mixed legacy + PQ coinbases, exactly the allowed total accepted and +1 zatoshi rejected, on the block path, the
   path that reuses mempool verifications, and the committed (finalized) chain value pool.
3. **P6 (transparent coinbase must be shielded):** a transaction that spends any coinbase output, legacy or PQ, must have
   no legacy transparent outputs and no PQ outputs.
4. **Inputs and outputs exist:** PQ inputs count as transparent inputs, and PQ outputs as transparent outputs, for the
   "has inputs and outputs" rule.
5. **No double spends:** no outpoint appears twice across `tx_in` and `vPqIn` of a transaction, a block or the chain.
6. **Spend validity**, for each `PqIn` spending `PqOut` `o`: `PqIn.alg == o.alg`; `KeyHash(alg, pk) == o.key_hash`;
   `PqIn.sighash_type == 0x01` (`SIGHASH_ALL`; every other value is invalid until an upgrade defines it);
   `Verify_alg(pk, SigHash_i, sig)` succeeds (§5), where `SigHash_i` commits to `sighash_type` (§5.3).
7. **Values:** each `PqOut.value ≤ MAX_MONEY`; sums are checked with overflow checks. The transaction's transparent value
   balance is `Σ legacy inputs + Σ PQ inputs − Σ legacy outputs − Σ PQ outputs`. **PQ value is in the chain's transparent
   value pool** (invariant I13), so ZIP 209 and the I2 property tests cover it.
8. **Lock time:** `lock_time` is enforced unless every input, legacy and PQ, has `sequence = 0xFFFFFFFF`. No relative locks.
9. **Expiry:** unchanged.
10. **Sigops:** PQ inputs and outputs count zero legacy sigops. SLH-DSA verification work is bounded by size: at most
    ⌊2,000,000 / 7,930⌋ = 252 PQ inputs per block.

## 4. Key hash

`KeyHash(alg, pk) = H_"TcashPQ3_KeyHash"(alg ‖ pk)` **(choice: the personalization, Q-PQ3-11)**. Including `alg` binds
the hash to the scheme, so a key can't be reinterpreted under a future algorithm.

## 5. Digests (ZIP 244 extended)

Every other leaf is ZIP 244 / Zcash v6 as implemented for `TcashNu7` today; only the PQ leaf is new. All new
personalizations are 16 ASCII bytes starting `TcashPQ3` **(choice, Q-PQ3-11)**.

### 5.1 txid

`txid = H_("ZcashTxHash_" ‖ branch_id)(header ‖ transparent ‖ sapling ‖ orchard ‖ ironwood ‖ pq_txid_digest)`

```
pq_txid_digest   = H_"TcashPQ3TxidHash"(pq_prevouts ‖ pq_sequences ‖ pq_outputs)
pq_prevouts      = H_"TcashPQ3Prevouts"(for each PqIn: prevout ‖ alg)
pq_sequences     = H_"TcashPQ3Sequence"(for each PqIn: sequence)
pq_outputs       = H_"TcashPQ3Outputs_"(for each PqOut: value ‖ alg ‖ key_hash)
```

(Each `H` over an empty list is the hash of the empty string.) `pk` and `sig` are witness data, outside the txid, so a
third party can't change a txid by re-encoding them.

### 5.2 Authorizing data commitment (block `hashAuthDataRoot` leaf)

`auth = H_("ZTxAuthHash_" ‖ branch_id)(transparent_auth ‖ sapling_auth ‖ orchard_auth ‖ ironwood_auth ‖ pq_auth)`,
`pq_auth = H_"TcashPQ3AuthHash"(for each PqIn: alg ‖ pk ‖ sig ‖ sighash_type)`.

### 5.3 Signature digest and signing

For **every** signature in a TCASH-format transaction (legacy ECDSA inputs, PQ inputs, and the Ironwood spend-auth and
binding signatures) **(choice, Q-PQ3-4)**:

`sighash = H_("ZcashTxHash_" ‖ branch_id)(header ‖ transparent_sig ‖ sapling ‖ orchard ‖ ironwood ‖ pq_sig)`

- `transparent_sig` is ZIP 244 S.2 as today. A PQ or shielded signer uses its "no transparent input selected,
  `SIGHASH_ALL`" form, which commits to every legacy input's amount and `scriptPubKey`.
- `pq_sig = H_"TcashPQ3SigHash_"(pq_prevouts ‖ pq_amounts ‖ pq_key_hashes ‖ pq_sequences ‖ pq_outputs ‖ pq_txin)` with
  `pq_amounts = H_"TcashPQ3Amounts_"(value of each spent PqOut)`,
  `pq_key_hashes = H_"TcashPQ3KeyHashs"(alg ‖ key_hash of each spent PqOut)`, and
  `pq_txin = H_"TcashPQ3TxInHash"(prevout ‖ alg ‖ key_hash ‖ value ‖ sequence)` of the PQ input being signed, or the
  empty-string hash for any other signer.
- `pq_txin` for the PQ input being signed is
  `H_"TcashPQ3TxInHash"(sighash_type ‖ prevout ‖ alg ‖ key_hash ‖ value ‖ sequence)`: the hash-type byte comes first,
  as `hash_type` does in ZIP 244 S.2, so a signature made for one hash type can never be relabelled as another when a
  later upgrade defines more types. Today it is always `0x01`.
- **Invariant I15 (FA-03, [MINT]):** every signature in a TCASH-format transaction (legacy ECDSA, PQ, and the Ironwood
  spend-authorization and binding signatures) commits to `pq_sig`, and so to every PQ input's prevout, amount, key hash
  and sequence and to every `PqOut`'s value, algorithm and key hash. There is no digest of a TCASH-format transaction
  that leaves the PQ data out. Without it, an Ironwood → PQ3 transaction (every emergency recovery is one) could have
  its PQ output's key hash swapped by anyone who relays it. Pinned by a mutation test: changing any PQ input or output
  field changes the signature digest of a legacy input, a PQ input and a shielded signer.
- So every signer commits to **all** input amounts (legacy and PQ) and all spent key hashes and scripts: a hardware wallet
  can't be tricked about the fee. A legacy `SIGHASH_ANYONECANPAY`/`NONE`/`SINGLE` signer still commits to `pq_sig`, so PQ
  inputs can't be added after it signs.
- **SLH-DSA signing:** pure SLH-DSA (FIPS 205 Algorithm 22, `slh_sign`), message = the 32-byte `sighash`, context string
  per **Q-PQ3-2** (empty). Wallets sign hedged (fresh `opt_rand`), as FIPS 205 recommends; verifiers can't tell and
  don't care. Hedging does **not** protect against fault attacks on SLH-DSA signing (a single faulted signature can
  leak enough to forge): hardware and HSM signers must compute each signature twice (or verify it) before releasing it.
  This is a signer requirement, not a consensus rule.
- **Domain separation (corrects the reasoning behind Q-PQ3-2):** the branch ID in the digest personalization separates
  TCASH from Zcash and from other TCASH upgrades. It does **not** separate TCASH Mainnet, Testnet and Regtest: all three
  use `TcashPq`'s branch ID. Separation between TCASH networks rests on two other facts: (1) every signature commits to
  its prevouts (txids), and the networks have different genesis blocks and histories, so an outpoint signed for on one
  network does not exist on another unless an identical transaction was mined on both; (2) wallets derive keys under
  the SLIP-44 coin type (§9: 1034 on Mainnet, 1 on Testnet and Regtest), so a Mainnet key is never a Testnet key.
  Testnet and Regtest share coin type 1; Regtest is local-only. Decision (a), an empty context, is unchanged.
  **Caveat (PQ3 audit FB-03):** fact (1) is weaker for coinbase transactions. A coinbase that pays only a PQ3 output
  has no randomness: the same height, key hash, value and coinbase script give the same txid on two TCASH networks,
  because the key hash is not network-specific (only the `tcpq` HRP is). A miner who mines two networks to the same
  PQ3 key can then have a spend of that coinbase replayed on the other network (if its Ironwood anchor is valid there).
  P6 limits the harm: the spend pays only shielded outputs the signer chose, so a replay moves the victim's coins to the
  victim's own address. Miners must never mine Mainnet and Testnet to the same PQ3 key (`docs/tcash/mining.md`). A
  network byte in `KeyHash` would close this, but it is a consensus change; not planned.

## 6. Sizes and limits

| Item | Bytes |
|---|---|
| `PqOut` | 41 |
| `PqIn` (alg 1) | 7,930 (including the sighash-type byte) |
| 1-in-2-out PQ transfer | ≈ 8,040 |
| Max transaction size | unchanged (Zcash's v5/v6 limit, the 2,000,000-byte block size) |

No new count limit **(choice, Q-PQ3-8)**. Deserialization preallocation is bounded by the minimum encoded sizes (41 and
7,930 bytes), with Zebra's `TrustedPreallocate`.

## 7. Fees (ZIP 317, byte-based, decision Q12a; fee level PLAN P26)

ZIP 317's transparent term with PQ added to the same byte totals:

```
t_in  = Σ legacy input sizes + Σ PqIn sizes        (serialized bytes)
t_out = Σ legacy output sizes + Σ PqOut sizes
logical_actions = max(ceil(t_in / 150), ceil(t_out / 34)) + (shielded terms unchanged)
fee = 400 × max(2, logical_actions)
```

The marginal fee is Zebra's relay fee, **400 zatoshi per logical action, for every TCASH transaction, PQ3 included**
(PLAN P26 (1); decision Q-PQ3-14 (a)). The librustzcash ZIP 317 rule charges it on the TCASH networks
(`zip317::TCASH_MARGINAL_FEE`; `FeeRule::standard()` picks the marginal fee by network), so a builder-made
transaction pays exactly Zebra's mempool minimum. Zcash networks keep 5,000 in librustzcash and Zebra's upstream 400.

A 1-in-2-out PQ transfer: `max(ceil(7,930/150) = 53, ceil(82/34) = 3) = 53` → **21,200 zatoshi** (0.000212 TCSH).
Shielding one PQ input to Ironwood (2 actions): 53 + 2 = 55 → 22,000. This is wallet and mempool policy; the NU7 fee
burn (ZIP 235) applies to whatever fee is paid. (Before P26 this section said 5,000 per action, 265,000 zatoshi.)

**Dust (PLAN P30, superseding Q-PQ3-13 (a)/P22's 2,391; audit FB-02; relay policy, not consensus):** the mempool
rejects a transaction with a `PqOut` worth less than **63,600 zatoshi** = 3 × the ZIP 317 fee of spending one PQ input
(`⌈7,930 / 150⌉ = 53` actions × 400 = 21,200), so an output is dust exactly when spending it costs more than a third
of its value. A block containing such an output stays valid. Zcash networks are unchanged (they have no PQ outputs).

## 8. Addresses and receivers

| Item | Value |
|---|---|
| Encoding | Bech32m (BIP 350) |
| HRP | `tcpq` / `tcpqtest` / `tcpqregtest` **(choice, Q-PQ3-5)** |
| Data | `alg ‖ key_hash` (33 bytes) |
| Length | 64 characters on Mainnet (`tcpq1` + 53 data + 6 checksum), 68 Testnet, 71 Regtest |
| TEX equivalent | none for now **(choice, Q-PQ3-5)** |
| UA receiver | new data typecode **(choice, Q-PQ3-6)**, payload `alg ‖ key_hash`. TCASH wallets put it in UAs instead of P2PKH (Q11a) |
| Rules | an unknown `alg` is a decoding error; TCASH HRPs only, never valid on Zcash (L3 pattern) |
| Canonical form | a decoder accepts a PQ3 address only if it is exactly the Bech32m encoding of its 33 data bytes (audit CR-03, AUD2-4): 53 data characters, the one padding bit zero, no surplus 5-bit group, **lowercase only**. BIP 350 lets decoders take an all-uppercase string; TCASH does not, as librustzcash already treats every Zcash Bech32 and Bech32m address, so each receiver has exactly one string (index and match by the string itself). An uppercase or otherwise non-canonical `tcpq` string is a decoding error (`InvalidEncoding`), never normalised. Mixed case is invalid Bech32m anyway. Encoders output lowercase. Test vectors (Mainnet, `alg` 0x01, key hash 0x42 × 32): canonical `tcpq1q9pyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyy8d4t0l`; refused: `tcpq1q9pyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpy96mp7jd` (padding bit set), `tcpq1q9pyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyyplt2gz0` (surplus group) and the canonical string in uppercase |

## 9. Keys (wallet; not consensus)

Seed-only, hardened-only (no xpub). Per account `a` and address index `i`:
`k = ZIP32.registered(seed, context = "TCASH PQ3 SLH-DSA", subpath = [coin_type', a', i'])` **(Q-PQ3-10 (a))**,
then `(SK.seed, SK.prf, PK.seed) = first 48 bytes of PRF^expand(k, [0x00])` split 16/16/16, then
`SLH-DSA.KeyGen_internal(SK.seed, SK.prf, PK.seed)`.

Exact derivation (FA-20 (d); two wallets must derive the same key from one seed):

| Item | Value |
|---|---|
| Procedure | ZIP 32 "Specification: Registered key derivation": master key from `(ContextString, seed)`, then the hardened child `ZipNumber'`, then each element of the subpath as a hardened child with an **empty tag**. In librustzcash: `zip32::registered::SecretKey::from_subpath(ContextString, seed, ZipNumber, subpath)` |
| `ContextString` | the 17 ASCII bytes `TCASH PQ3 SLH-DSA` (no terminator) |
| `ZipNumber` | **`TCASH_PQ3_ZIP_NUMBER = 21584` (`0x5450`). TCASH defines this constant itself: it is not a ZIP number assigned by the Zcash ZIP editors, and no ZIP of that number exists.** ZIP 32 makes the ZIP number a mandatory first path element (a `u16`). It matches the PQ receiver's UA typecode for recognisability. Uniqueness comes from the context string, which no Zcash protocol uses, so a future Zcash ZIP 21584 could not produce the same keys |
| `subpath` | `[coin_type', account', index']`, all hardened, empty tags. `coin_type` = 1034 on TCASH Mainnet, 1 on Testnet and Regtest (PLAN §1.3) |
| `seed` | the wallet's BIP 39 or ZIP 32 seed, 32–252 bytes |
| `k` | the 32-byte key data of the derived registered key (`SecretKey::data()`); its chain code is not used |
| `PRF^expand` | protocol spec §5.4.2: `BLAKE2b-512("Zcash_ExpandSeed", k ‖ [0x00])`. Domain byte `0x00` is safe here because `k` is used only for this derivation |
| Key generation | FIPS 205 `slh_keygen_internal(SK.seed, SK.prf, PK.seed)` for SLH-DSA-SHA2-128s |

PQ-L2 must ship this with fixed test vectors (seed → `k` → seeds → `pk` → `KeyHash` → address) for Mainnet and Testnet. Watch-only and exchange deposit addresses use exported key-hash
lists (PLAN-PQ §5.3, R7); the UFVK item for PQ transparent is a later wallet design (PQ-L6).

## 10. Zebra integration (implementation notes)

- **zebra-chain:** parse via librustzcash (Zebra's `Transaction` wraps it); `TcashPq` NU and branch ID; `ZcashSerialize`
  sizes; `TrustedPreallocate` bounds; transparent value balance includes PQ.
- **zebra-consensus:** rules of §3 in `check_common_consensus_rules` (block and mempool); SLH-DSA verification batched per
  transaction on the blocking pool; spent `PqOut`s looked up like transparent UTXOs (state and mempool).
- **zebra-state:** a PQ UTXO kind (value, alg, key hash, height, coinbase flag); database format version bump with an
  upgrade test; the transparent value pool includes PQ; address index keyed by `tcpq` addresses.
- **zebra-rpc / mempool:** ZIP 317 per §7; getblocktemplate builds TCASH-format coinbases (PQ coinbase outputs to a UA's
  PQ receiver, after Ironwood per P1); `validateaddress`, `z_validateaddress`, `getaddressutxos`, `getaddressbalance`,
  `getaddresstxids` accept `tcpq`; `getrawtransaction` verbose shows `vpqin`/`vpqout`.

## 11. Testnet genesis reset (Q13a)

Run `tcash-genesis` (Z7's process) with new inputs: headline `TCASH Testnet genesis <date of regeneration>`, the time the
tool runs, start nonce 0 **(the headline and time need the owner's approval, as in Z7; Q-PQ3-12)**. Update the embedded
block, hash and checkpoint; Regtest's genesis is unchanged. Existing Testnet nodes must wipe state (release note).
The inputs, the exact command and the redeploy steps are in `zebra/zebra-utils/src/bin/tcash-genesis/INPUTS.md`
("PQ3 Testnet reset"); the block is generated immediately before the redeploy (P13).

## 12. Open points (owner's answers needed; recommended option first)

| # | Question | Options |
|---|---|---|
| Q-PQ3-1 | PQ1 is not approved, but it will change the Ironwood action encoding inside the same TCASH format. How do we handle the format now? | **(a) Define the TCASH format now (§2, new version group ID) with PQ3 only; when PQ1 is approved, change the format and reset Testnet again before Mainnet** (Testnet isn't public; Mainnet sees one format) · (b) PQ1 later as its own upgrade and format on Testnet only (keeps Testnet history; more code paths) · (c) pause PQ3 consensus work until PQ1 is approved, so the format is defined once |
| Q-PQ3-2 | SLH-DSA context string (FIPS 205 `ctx`) | **(a) pure SLH-DSA with an empty context** (the branch-ID personalization separates TCASH from Zcash; TCASH's own networks share that branch ID and are separated by their distinct histories and coin types, §5.3 — corrected after audit FA-20 (b); maximum compatibility with hardware and HSM implementations) · (b) pure SLH-DSA with `ctx = "TCASH-PQ3"` (extra domain separation if a key were ever reused elsewhere) · (c) HashSLH-DSA with SHA-256 pre-hash |
| Q-PQ3-3 | Sighash types for PQ inputs | **(a) a sighash-type byte per input; only `SIGHASH_ALL` (0x01) valid for now** (+1 byte; other types can be enabled by a later upgrade without a format change) · (b) no byte, `SIGHASH_ALL` implied (a later change needs a format change) · (c) the full ZIP 244 set now (ALL/NONE/SINGLE ± ANYONECANPAY) |
| Q-PQ3-4 | Which signatures commit to the PQ input amounts and key hashes | **(a) every signature in a TCASH-format tx** (legacy, PQ, Ironwood), §5.3. This is now invariant I15, not an option: an alternative in which legacy and shielded digests leave out the PQ data was removed after audit FA-03, because then no signature of an Ironwood → PQ3 transaction would commit to its PQ outputs and a relayer could redirect them |
| Q-PQ3-5 | Address HRPs, and a TEX (ZIP 320) equivalent | **(a) `tcpq` / `tcpqtest` / `tcpqregtest`; no PQ TEX for now** (add one if an exchange needs it) · (b) the same HRPs plus `tctexpq` / `tctexpqtest` / `tctexpqregtest` TEX addresses now · (c) other HRPs (you name them) |
| Q-PQ3-6 | Unified-address typecode for the PQ transparent receiver (ZIP 316 data typecodes `0x04–0xBF` are reserved for Zcash's future use; `0xFFFA–0xFFFF` are for experiments only) | **(a) `0x5450` (above anything Zcash assigns sequentially; a 3-byte CompactSize)** · (b) `0x04`, the next unassigned Zcash value (short, but may clash with a future Zcash receiver) · (c) an experimental value `0xFFFA` (ZIP 316 says not for production) |
| Q-PQ3-7 | Outpoint numbering for PQ outputs | **(a) one index space: legacy outputs first, then PQ outputs** (§2.3; the UTXO set stays keyed by `OutPoint`) · (b) a separate PQ outpoint type and UTXO key space |
| Q-PQ3-8 | Limit on PQ inputs per transaction | **(a) none beyond the existing 2 MB size limit** (≤ 252 SLH-DSA verifications per block, roughly 0.1–0.5 s single-threaded ⚠ to benchmark) · (b) a cap (you set N) |
| Q-PQ3-9 | `slh-dsa` version (PQ-D1 pinned `=0.2.0-rc.5`) | **(a) keep 0.2.0-rc.5 now and move to 0.2.0 final when it ships (re-run ACVP; review the diff)** · (b) 0.1.0 (stable label but older, pre-release dependencies and `rand_core 0.6`) · (c) wait for 0.2.0 final before consensus code uses it |
| Q-PQ3-10 | PQ3 key derivation (wallet interoperability) | **(a) ZIP 32 registered derivation, context `"TCASH PQ3 SLH-DSA"`, subpath `[coin_type', account', index']`, §9** · (b) a BIP 44-style hardened path under purpose `44'` with SLH-DSA seeds from the child key · (c) other |
| Q-PQ3-11 | Identifiers chosen in this spec: the BLAKE2b personalizations (`TcashPQ3_KeyHash`, `TcashPQ3TxidHash`, …), the algorithm byte `0x01`, and the branch ID and version group ID drawn at random and checked against Zcash's | **(a) approve as written** · (b) change some (say which) |
| Q-PQ3-12 | New TCASH Testnet genesis inputs (Z7 process) | **(a) headline `TCASH Testnet genesis <date it runs>`, time = when the tool runs, start nonce 0** · (b) other headline or time |
| Q-PQ3-13 | Mempool dust policy for PQ outputs (FA-20 (c); the spec had none; policy, not consensus). Zebra's legacy rule rejects an output worth less than `3 × ⌊100 × (output size + 148) / 1000⌋` zatoshi (54 for P2PKH) | **(a) the same formula with PQ sizes, the output (41) plus the input that spends it (7,930): 2,391 zatoshi** (an output is dust if spending it costs more than a third of its value at the dust rate) · (b) the legacy P2PKH threshold, 54 zatoshi · (c) no dust rule for PQ outputs |

## 12a. Owner decisions (2026-12-03)

| Q | Decision |
|---|---|
| Q-PQ3-1 | **(a)** Define the TCASH format now with PQ3 only; when PQ1 is approved, change the format and reset Testnet again before Mainnet |
| Q-PQ3-2 | **(a)** Pure SLH-DSA with an empty context string |
| Q-PQ3-3 | **(a)** A sighash-type byte per PQ input; only `SIGHASH_ALL` (0x01) valid for now |
| Q-PQ3-4 | **(a)** Every signature in a TCASH-format transaction commits to all PQ input amounts and key hashes (now invariant I15, §5.3; the alternative was removed after audit FA-03) |
| Q-PQ3-5 | **(a)** HRPs `tcpq` / `tcpqtest` / `tcpqregtest`; no PQ TEX for now |
| Q-PQ3-6 | **(a)** UA data typecode `0x5450` |
| Q-PQ3-7 | **(a)** One output index space: legacy outputs first, then PQ outputs |
| Q-PQ3-8 | **(a)** No PQ input limit beyond the 2 MB size limit |
| Q-PQ3-9 | **(a)** Keep `slh-dsa =0.2.0-rc.5`; move to 0.2.0 final when it ships (re-run ACVP, review the diff) |
| Q-PQ3-10 | **(a)** ZIP 32 registered derivation, context `"TCASH PQ3 SLH-DSA"`, subpath `[coin_type', account', index']` |
| Q-PQ3-11 | **(a)** Identifiers approved as written |
| Q-PQ3-12 | **(a)** New Testnet genesis: headline `TCASH Testnet genesis <date it runs>`, time = when the tool runs, nonce 0. Its own commit near the end of the PQ3 series (it restarts the public Testnet; the coordinator schedules the redeploy) |
| Q-PQ3-13 | **(a)** PQ3 mempool dust limit **2,391 zatoshi** (PLAN P22): a PQ output worth less is not relayed or mined from the mempool. Relay policy, not consensus: a block containing such an output is valid |
| Q-PQ3-13, revised (PLAN P30, audit FB-02) | PQ3 mempool dust limit **63,600 zatoshi** = 3 × 53 actions × 400 (the ZIP 317 fee of one PQ3 input at Zebra's relay fee), replacing 2,391. Relay policy only |
| ZIP 32 identifier (§9) | `TCASH_PQ3_ZIP_NUMBER = 21584` (`0x5450`) confirmed (PLAN P22): **fixed forever**, never changed even if a Zcash ZIP 21584 appears, and pinned by the PQ-L2 test vectors (changing it would change every PQ3 key derived from every seed) |
| Q-PQ3-14 | **(a)** Keep Zebra's relay fee of 400 zatoshi per logical action for all TCASH transactions, PQ3 included; the librustzcash builder follows it (§7; PLAN P26 (1)) |
| Q-PQ3-15 | **(a)** A bare `tcpq…` address is accepted as `mining.miner_address` on its own TCASH network; the coinbase pays it as a PQ3 output (PLAN P26 (2), P18) |
| Q-PQ3-16 | **(a)** The `tcpq` address index for `getaddressbalance`/`getaddressutxos`/`getaddresstxids` is built before the PQ3 Testnet reset, in the unreleased state format 30 (PLAN P26 (3)): PQ3 address keys in `balance_by_transparent_addr` with their own variant bytes 12/13/14 (TCASH Mainnet/Testnet/Regtest) + `alg ‖ key_hash`; the UTXO and transaction indexes are keyed by address location, as for legacy addresses |

## 13. Test vectors and tests planned

| Change | Tests |
|---|---|
| PQ-D1 (done) | NIST ACVP SLH-DSA-SHA2-128s keyGen (10), sigGen (28), sigVer (28) |
| PQ-L1 `TcashPq` | branch ID unique vs every Zcash ID and `TcashNu7`; round trip; `for_height` per TCASH network incl. a Regtest activation at height 10; Zcash vectors unchanged |
| PQ-L3 addresses | encode/decode round trip per network; exact 64/68/71 lengths; Zcash parameters reject `tcpq`; unknown `alg` rejected; Bech32 (not m) rejected; UA with the PQ receiver round-trips and orders correctly |
| PQ-L4 format and digests | fixed TCASH-format vectors (bytes, txid, auth digest, sighash for a legacy input, a PQ input and a shielded signer) generated by our code, with the PQ3 leaves and their order recomputed independently in Rust (`tcash_pq3_tests.rs`); key derivation and `tcpq` addresses are reproduced by an independent Python script, `docs/audits/2026-12-03-fable-pq3/pq3_keys.py` (PQ3 audit FB-07: no independent Python script for the transaction digests exists); mutation test: changing any byte of a PQ field changes txid or auth digest as §5 says; Zcash ZIP 244 vectors unchanged; parse rejects unknown `alg`, truncated `pk`/`sig`, trailing bytes |
| PQ-L5 sign/verify | sign/verify round trip; rejected: wrong `alg`, wrong `pk` (key-hash mismatch), wrong amount, wrong key hash of another input, wrong branch, signature from another input, `sighash_type ≠ 0x01` |
| PQ-Z1–Z3 Zebra | all §3 rules on both block and mempool paths; I13 value-pool property test with PQ; coinbase PQ output maturity 99 vs 100; P6 with PQ; reorg restores PQ UTXOs; state upgrade test |
| PQ-Z2 block reward | FA-02 / §3 rule 2: PQ-only and mixed coinbase, allowed total accepted and +1 zatoshi rejected, on block, mempool-reuse and finalized paths |
| PQ-L4 invariant I15 | mutation test: each PQ input and output field changes the legacy, PQ and shielded signature digests |
| PQ-Z4 fees, RPC | ZIP 317 numbers of §7; RPC vectors for `tcpq` |
| PQ-Z5 E2E | PQ3 send/receive, ECDSA → PQ3 sweep, invalid-tx suite (bad sig, alg, key hash, stripped fields), on real zebrad (TCASH Regtest) |
| PQ-Doc | exchange guide: `tcpq` addresses, no xpub, fees, `validateaddress` |
