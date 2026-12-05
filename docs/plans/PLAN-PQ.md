# TCASH Phase PQ Plan: post-quantum safety

Status: **DRAFT for approval.** No PQ code is written until you approve this plan (PLAN §3.0).
Inputs: [PLAN.md](PLAN.md) §1 (D1–D7, P1–P12), §3.0 (PQ1–PQ3 and the UX requirements), §7; [CHANGES.md](CHANGES.md) (state at Z13);
local sources `upstream/orchard` 0.16.0, `librustzcash`, `zebra` 7.2.0.

Legend: **[MINT]** as in PLAN §3. **Decided** means it follows from an approved decision. **Rec** means a recommendation
that needs your approval. **Q** means a question in §8. **⚠ unsure** marks claims I couldn't verify, or design points
that need a cryptographer's review before we rely on them.

---

## 0. Summary

| Piece | What it is | Rec | Consensus | Circuit (Halo2/Orchard) |
|---|---|---|---|---|
| PQ1 | Hybrid note encryption | **1B: two-layer hybrid.** A classical (Pallas ECDH) 27-byte detection header plus an ML-KEM-768 + ECDH hybrid body, with a per-address ML-KEM key carried in the unified address. Mandatory on every Ironwood action | Yes: new per-action fields in a new TCASH tx format, and txid/sighash changes [MINT] | **No change** |
| PQ2 | Quantum recoverability | **2A: already in Ironwood** (ZIP 2005 V3 notes, which TCASH has from height 1). Add tests and wallet checks, and write a TCASH Emergency Recovery Plan. Track Zcash's Recovery Protocol instead of building a dormant verifier now | Tests only now. The emergency upgrade is future work | **No change now** |
| PQ3 | PQ transparent | **3B: a new non-script PQ input/output type** with SLH-DSA-SHA2-128s and a 32-byte key hash. Bech32m address (~64 chars) and a UA receiver | Yes: new output type, signature verification, sighash, UTXO disk format [MINT] | No |

The biggest finding: **PQ2 is largely done.** TCASH's live pool, Ironwood, uses Orchard protocol V3 with V3 note
plaintexts. That is ZIP 2005 "Ironwood Quantum Recoverability" (Final, activated with Zcash NU6.3), and it's already in our
tree (`upstream/orchard/src/note.rs` `rcm_v3`, `IronwoodDomain` accepts only V3). Because the Orchard pool is frozen at 0
from height 1 (P4, I6), **no note a conforming TCASH wallet accepts is non-recoverable.** Consensus can't see `rcm`
(§3.1), so this rests on wallets and the coinbase rule, not on consensus. Recovery protects funds only if the freeze comes
before any exploit, and it needs a post-quantum proof system that isn't built yet (§3.2; audit FA-06).

The biggest cost is **PQ1's address length.** Non-interactive PQ encryption needs the recipient's ML-KEM public key
(800–1,568 bytes) at the sender. No standardised KEM is smaller. A unified address that carries it is **~1,390 characters
(ML-KEM-512) or ~2,010 (ML-KEM-768)**, against 108–143 today (§4).

---

## 1. Threat model

A CRQC is a cryptographically relevant quantum computer: one that runs Shor's algorithm and computes discrete logs on
Pallas/Vesta and secp256k1. The same analysis covers a classical discrete-log break. Grover gives at most a quadratic
speed-up against hashes and symmetric ciphers. Every TCASH hash is ≥ 256-bit except the legacy 160-bit Hash160.

### 1.1 What a CRQC breaks in TCASH today (pre-PQ, i.e. the Z13 tree)

| Component | Primitive | Breaks? | Consequence | After Phase PQ |
|---|---|---|---|---|
| Equihash PoW, block/tx hashes, Merkle (block), ZIP 244 digests, `TcashPoW` | BLAKE2b, SHA-256 | No (Grover only) | none | unchanged |
| Seed, ZIP 32 hardened derivation, `PRF^expand`, nullifier PRF inputs, `ovk`/`ock` | BLAKE2b, Poseidon, symmetric | No | none | unchanged |
| Ironwood **spend soundness**: Halo2 IPA (Pallas/Vesta), Sinsemilla note commitments and tree, Pedersen `cv`, RedPallas spend-auth and binding sigs | discrete log | **Yes** | Forged proofs and sigs: **unlimited minting and theft** in Ironwood. ZIP 209 turnstiles (I2) cap the pool's balance at ≥ 0, so minting can't leave more than the pool holds, but that pool can be drained | **Not fixed** (out of scope, PLAN §3.0). PQ2 gives the emergency path: disable Halo2 spends, recover via a PQ proof |
| Ironwood **privacy without the address** | `cv` perfectly hiding; ZK proofs; hash-derived `rcm` | No new leakage (ZIP 2005: no further leakage when addresses are unknown) ⚠ unsure: not formally proved for V3 | Observers who don't know a recipient address learn nothing new | unchanged |
| Ironwood **note encryption** (ZIP 212 in-band, Pallas ECDH → ChaCha20-Poly1305) | discrete log | **Yes, given the address** | From a published address (`g_d`, `pk_d`) a CRQC recovers **`ivk`** and trial-decrypts **every past and future note to that account, across all its diversified addresses**: value, memo, `rseed`, and therefore sender-visible metadata. **Harvest now, decrypt later (HNDL):** the ciphertexts are permanent and public | **PQ1** protects note contents (1A also hides the recipient; 1B hides contents but not "this output is for that known account", §2.1) |
| Outgoing recovery (`out_ciphertext` under `ock`) | symmetric | No | none | extended for PQ1 (+32 B) |
| Transparent **P2PKH/P2SH** spends | secp256k1 ECDSA | **Yes** | Theft from any key whose public key is visible: reused addresses (long-range), and **any spend in flight** (short-range: derive the key from the mempool tx and race it within ~25 s) | **PQ3** gives a PQ output type; legacy ECDSA outputs stay vulnerable |
| Transparent **xpubs** (BIP 32 non-hardened, in UFVKs) | secp256k1 | **Yes** | One xpub plus a CRQC gives every child private key | PQ3 keys are hardened-only (no xpub); §6.4 |
| P2SH (Hash160) | 160-bit hash | collision ~2^80 classically, worse with quantum collision search ⚠ unsure how practical | multi-party script collision | PQ3 uses 256-bit hashes |
| P2P transport | none (plaintext) | n/a | already unencrypted | unchanged |

### 1.2 What each piece protects, and what it does not

| Piece | Protects | Does **not** protect |
|---|---|---|
| PQ1 | Contents (value, memo, `rseed`, diversifier) of Ironwood outputs sent **after** activation, against HNDL by someone who knows the address. Mainnet has no pre-PQ outputs, so this is every Mainnet output | Spend soundness, so no protection against minting or theft. Under **1B**: the fact that an output goes to a *known* account (§2.1). Anything the counterparty knows. Metadata at the network and light-client server level |
| PQ2 | **Funds** in Ironwood notes: after a CRQC, a holder can prove ownership with a PQ proof and move value out | Privacy. Liveness: between the break and the emergency upgrade, the pool is exposed, and after it, spends are frozen until recovery ships. The recovery itself reveals the note it recovers |
| PQ3 | Transparent funds held at PQ addresses: theft, including mempool races | Legacy ECDSA outputs. Transparent privacy (there is none) |
| Out of scope (PLAN §3.0) | A fully PQ shielded pool (a hash-based proof system replacing Halo2) | — |

**HNDL exposure, ranked** (highest first): (1) published or reused shielded addresses (exchange deposit, donation and
merchant addresses), where the attacker gets the account's whole incoming history; (2) addresses known to counterparties;
(3) everything else, where nothing new leaks without an address. PQ1 targets (1) and (2).

---

## 2. PQ1: hybrid post-quantum note encryption

### 2.0 Constraints from the existing protocol

- The recipient's `(g_d, pk_d)` is committed in the note commitment and checked in the circuit, so the **classical ECDH
  must stay**. PQ1 adds a KEM *alongside* it (a hybrid). Replacing it, e.g. with X-Wing's X25519, would change the
  circuit. **Decided:** hybrid, keep Pallas ECDH.
- Encryption is outside the proof, so **no circuit change** is needed for any option. Ciphertexts must be committed in
  the txid (ZIP 244 effecting data), or a relayer could swap them and make notes undecryptable. So PQ1 changes
  the tx format and the sighash **[MINT]**.
- ZIP 212 derives `esk` from `rseed`, and the recipient checks `epk = [esk]g_d`. PQ1 mirrors this: the ML-KEM
  encapsulation randomness `m` is derived from `rseed`, and the recipient re-encapsulates and checks `ct_kem`.
  ⚠ This uses FIPS 203's derandomised `Encaps_internal`. It is non-FIPS-validated usage, and its circular structure
  (`rseed` encrypted under a key derived from `m(rseed)`) needs a proof in the ROM, as ZIP 212's does.
- **ML-KEM keys can't be diversified.** One key per account makes all of an account's diversified addresses linkable by
  anyone who sees two of them (a classical regression from Orchard). Per-address keys avoid that, but then the recipient
  must know *which* key to decapsulate with.
- **Seed only (UX).** All KEM keys are derived from the seed: `s_kem = PRF^expand_dk(tcash_tag)`, then
  `(d_j, z_j) = PRF^expand_{s_kem}(I2LEOSP(j))` and `ML-KEM.KeyGen_internal(d_j, z_j)` for diversifier index `j`. `dk` is
  already in every IVK and FVK and is symmetric-only, so **no viewing-key format changes**. All new derivations use a
  16-byte **TCASH BLAKE2b personalization**, so they can't collide with Zcash's `PRF^expand` domain bytes now or later.
  (Zcash's existing ones include `0x04` esk, `0x09` ψ and `0x0B` rcm-v3.)

### 2.1 Options

| | **1A: single-layer hybrid, per-account key** | **1B: two-layer, per-address key (Rec)** | 1C: out-of-band (Tachyon-style) | 1D: nothing (baseline) |
|---|---|---|---|---|
| Mechanism | Every action carries `ct_kem`. `K = KDF(ss_dh ‖ ss_kem ‖ epk ‖ ct_kem)` encrypts the whole note plaintext. The recipient decapsulates **every** output | **Header:** `d` (11 B) under the unchanged classical key, AEAD (27 B). **Body:** the existing 580-B note ciphertext under the hybrid key. The recipient opens the header with `ivk` (as today), gets `d → j` (FF1 with `dk`), derives `dk_kem_j`, and decapsulates only on a match | Payment data goes off-chain (relay or PIR). ML-KEM in the out-of-band channel | Today's ZIP 212 |
| Hides from an attacker who knows the address | contents **and** recipient | **contents** (value, memo, `rseed`). Not recipient: a CRQC holding a known address reads headers and learns "output *n* is for this account" | contents and recipient | nothing |
| Diversified addresses unlinkable (classical) | **No** (shared `ek`) | Yes | Yes | Yes |
| Extra bytes per action (768 / 512) | +1,120 / +800 | **+1,147 / +827** (`ct_kem` + 27 B header + 32 B in `out_ciphertext`) | ~0 on-chain | 0 |
| Action size (today ~3,156 B incl. proof share and sig) | +35% / +25% | **+36% / +26%** | ~0 | — |
| Compact block per action (today 148 B) | 1,236 / 916 B (**8.4× / 6.2×**) | **175 B (+18%)** | new protocol | 148 |
| Wallet scan cost | +1 ML-KEM decapsulation per output per account (roughly doubles CPU ⚠ to benchmark) | ~unchanged (one extra small AEAD). Decapsulation only on hits | new | — |
| Light-client leak | none new | Wallets must fetch the full tx for hits (as zcash light wallets already do for memos), so the lightwalletd/Zaino server sees which txs are fetched. Optional: fetch whole blocks (Q4) | new trust in a relay | — |
| Consensus | new per-action field, txid/sighash | same plus header field | large new protocol | — |
| Circuit | none | none | none (Tachyon itself changes much more) | — |
| Effort | M | M+ (~1.2× 1A) | **XL**, research-grade; Zcash's own design is unfinished | 0 |
| Fit with "addresses shareable" | `ek` per account; addresses long (§4) | addresses long (§4) | short addresses | — |

**Rec: 1B.** It keeps Orchard's unlinkable diversified addresses and keeps light-client bandwidth and scan cost close
to today. It protects everything an HNDL attacker values (amounts, memos, the spending-relevant `rseed`). The one thing it
gives up compared with 1A is hiding *which outputs* a known account received, and only against a CRQC holding that
address. 1A is the stronger-privacy alternative, if you prefer that and accept ~8× light-client bandwidth and linkable
diversified addresses (Q1). 1C is what Zcash is heading towards (Tachyon), but it isn't specified. Waiting for it would
delay Mainnet indefinitely.

### 2.2 1B construction (draft; ⚠ needs a cryptographer's review and a security argument before code)

Per Ironwood action, in addition to today's fields:

| Field | Size (768) | Content |
|---|---|---|
| `encHeader` | 27 | `ChaCha20Poly1305(K_hdr, nonce 0, d)`, with `K_hdr = BLAKE2b-256(P_hdr, repr(ss_dh) ‖ epk)` |
| `ctKem` | 1,088 (512: 768) | `ML-KEM.Encaps_internal(ek_j, m)`, with `m = PRF^expand_rseed(P_m ‖ ρ)` |
| `encCiphertext` | 580 (unchanged) | as today, but under `K = BLAKE2b-256(P_body, ss_kem ‖ repr(ss_dh) ‖ epk ‖ ctKem)` |
| `outCiphertext` | 112 (was 80) | `ock`-encrypted `pk_d ‖ esk ‖ ss_kem` |

Recipient checks, extending ZIP 212's: header AEAD; body AEAD; `epk = [esk]g_d`; re-encapsulation gives `ctKem`;
note commitment matches `cmx` (V3 `rcm`).

**Diversifier binding (audit FA-05; required, and on the cryptographer's review list R3).** Without it, a sender who
knows two addresses A and B of one account can build a note to B whose header carries A's diversifier and is encrypted
to A's ML-KEM key; the note is accepted, and the account learns that A and B were given to the same sender. That is the
diversified-address linking attack ZIP 212 closed, and unlinkability is why 1B was chosen. So:
1. The diversifier in the header must equal the diversifier in the decrypted note plaintext: `d_hdr == d_body`, else
   the output is rejected (treated as not for this wallet).
2. The re-encapsulation check derives `ek_j` from the **plaintext** `d` (via `j = FF1⁻¹_dk(d)`), not from the header.
3. `g_d ‖ pk_d ‖ H(ek_j)` is an input to both `K_hdr` and `K` (the body KDF), so a header or body built for one address
   can't be opened under another.
The construction above must be revised with these before PQ-O2 and reviewed together with the key-privacy argument. **Mandatory and uniform** (Rec): every Ironwood action carries the fields at
fixed sizes. That includes dummy and padding actions (`ctKem` from encapsulating to a fresh random key, random header and
body) and upstream's "randomized ciphertext" spends. So PQ and non-PQ outputs can't be told apart, and senders have no
downgrade path.

### 2.3 Parameter set

| | ML-KEM-512 | **ML-KEM-768 (Rec)** | ML-KEM-1024 |
|---|---|---|---|
| NIST category (FIPS 203) | 1 | 3 | 5 |
| ek / ct / ss bytes | 800 / 768 / 32 | 1,184 / 1,088 / 32 | 1,568 / 1,568 / 32 |
| UA length (§4) | ~1,391 | ~2,006 | ~2,620 |
| Who uses it | — | TLS `X25519MLKEM768`, X-Wing, OpenSSH `mlkem768x25519` | CNSA 2.0, Signal PQXDH (Kyber-1024) |

**Rec: 768.** HNDL is the *only* threat PQ1 addresses, and ciphertexts are public forever, so the margin matters more
than the extra ~615 address characters. 512 is a legitimate category-1 choice if you weight address length more (Q2).

### 2.4 Fees, size and block capacity

- ZIP 317 charges per logical action (an Ironwood action = 1), not per byte. A minimum 2-action shielded tx grows from
  ~9.2 KB to ~11.5 KB (768) or ~10.9 KB (512), at an **unchanged fee of 10,000 zatoshi** (Rec, Q3). The per-byte cost of
  shielded data then falls ~25%. That's acceptable because the 2 MB block limit is the real DoS bound.
- Capacity: ~633 → ~465 actions per 2 MB block (768), i.e. ~18.6 actions/s at 25 s blocks. That's still ~2.5× Zcash's
  per-second capacity. **Rec: keep 2 MB** (Q5).

### 2.5 Wallet and library impact

`orchard` and `zcash_note_encryption` must be **imported as forks**: a new `IronwoodPqDomain` (with per-domain `ss_kem`),
the two-layer batch scanner, the builder, PCZT fields and dummy generation. PLAN §2.1 currently keeps them as crates.io
dependencies, and §7 keeps them out of audit scope. **Both change** (§7 here). Other changes: `zcash_keys` (KEM key
derivation, per-address `ek` cache); `zcash_address` (receiver typecode, §4); `zcash_client_backend` and `zcash_client_sqlite`
(scanning, a "protected" flag, fetching full txs for hits); the compact-block proto (`encHeader`); Zaino and Zallet in Phase 4.

---

## 3. PQ2: quantum recoverability

### 3.1 What is already in TCASH (verified in source)

| ZIP 2005 element | Status in our tree |
|---|---|
| V3 note plaintext (lead byte `0x03`), `rcm = PRF^expand_rseed([0x0B] ‖ g_d ‖ pk_d ‖ v ‖ ρ ‖ ψ)` (pq-binding), `ψ` and `esk` restated as hashes of `rseed` | `orchard/src/note.rs` `rcm_v3`; `IronwoodDomain` parses **only** V3 (`note_encryption.rs`) |
| Every Ironwood output must be recoverable; Orchard-pool outputs must not exist | TCASH: Orchard pool frozen at 0 from height 1 (P4/I6), so every note a conforming TCASH wallet accepts is V3. Consensus can't see `rcm`. **The recipient's wallet enforces it**: a note with a non-V3 `rcm` fails the commitment check and is never "received" |
| Key derivation `ask, nk, rivk = H(sk)` (`use_qsk = false`); FROST and hardware wallets use `qsk` | Standard ZIP 32 Orchard keys from the seed, so **no extra secret.** No FROST on TCASH today |
| Circuit | ZIP 2005: no circuit change needed now |

### 3.2 What is missing

The **Recovery Protocol**, a PQ-knowledge-sound proof of: Merkle membership, recomputed V3 `rcm`/`cm`, nullifier and key
derivations from `sk`. It is only outlined in ZIP 2005. Zcash hasn't specified the proof system (a STARK-like hash-based
proof is the natural fit; ⚠ unsure; proofs likely 100 KB+). It still needs a RedDSA signature that ZIP 2005 itself calls
not long-term secure. Recovered value needs a PQ-safe destination. **PQ3 provides one** (ValarDragon, Zcash forum, Nov 2026:
"PQ Transparent gives a live solution today for where Ironwood recovery can go").

### 3.3 Options

| | **2A: verify + plan (Rec)** | 2B: 2A + dormant recovery verifier | 2C: 2B + automatic "quantum canary" trigger |
|---|---|---|---|
| Now | Tests pinning V3-only scanning and building on TCASH; wallet check of `use_qsk = false`; a written **TCASH Emergency Recovery Plan** (trigger, emergency NU, freeze rules, destination = PQ3) | Also design, build and audit a PQ recovery statement and verifier, compiled in but inactive | Also a consensus rule: an on-chain discrete-log solution to a nothing-up-my-sleeve Pallas point auto-activates the freeze |
| Consensus now | none | dead code until activated | **yes** (trigger rule) |
| Circuit | none | new PQ proof system (not Halo2) | same |
| UX in an emergency | Users wait for an emergency release, then "Recover funds" (one action, recovering to their PQ3 address) | Faster: no new crypto to write under pressure | Fastest freeze, but funds frozen until recovery is usable |
| Effort / audit | S / small | **XL / large** (new proof system, research not finished upstream) | XL + a risky trigger |
| Risk | Emergency response depends on future work, which Zcash is also doing | Builds on an unfinished spec; may diverge from Zcash's eventual protocol | An attacker with a CRQC won't claim the canary. A freeze without recovery = frozen funds |

**Rec: 2A**, and follow Zcash's Recovery Protocol so we can adopt it. Re-evaluate before Mainnet if Zcash publishes a
spec (Q6). Emergency trigger: an ordinary emergency NU decided by TCASH maintainers with public notice (Q7). Recovery
destination: PQ3 addresses (Q8).

The plan document is [docs/tcash/emergency-recovery-plan.md](../tcash/emergency-recovery-plan.md).

**Emergency NU sketch (for the plan document, not code now):** new branch ID; Ironwood: no Halo2-proved spends (outputs
already impossible without spends); legacy ECDSA transparent: spends disabled or restricted (⚠ open: outputs whose
public key was never revealed could be recovered with a seed-derivation proof, a research item); PQ3: unaffected;
recovery spends: PQ proof → PQ3 output, with nullifiers checked against the Ironwood set (I7) and the turnstile kept (I2).

### 3.4 UX

No extra secrets (seed → `sk`). No user action until an emergency, then one wallet action. The wallet shows Ironwood
balances as **"Protected (recoverable)"**. Status wording must not over-claim: it is *recoverable*, not
quantum-proof.

---

## 4. The address-length problem

Today a TCASH UA (`tcu1…`) is 108 chars (Ironwood only) or 143 (plus P2PKH). Lengths below are computed with ZIP 316
encoding (typecode + compactsize length + data per item, 16-byte HRP padding, F4Jumble, Bech32m) and the `tcu` HRP.
Testnet adds 4 characters. QR capacity is alphanumeric (upper-cased Bech32), from the standard capacity table.

| Encoding | Payload | Chars | QR (L / M) | Notes |
|---|---|---|---|---|
| Today: Ironwood receiver | 43 B | **108** | v6 / v7 | |
| **E1:** new combined receiver `d ‖ pk_d ‖ ek` **ML-KEM-768** (Rec) | 1,227 B | **2,006** (+PQ transparent: 2,062) | v27 (125×125) / v31 | copy-paste fine; QR large but within range ⚠ phone-scan reliability to test |
| E1 with ML-KEM-512 | 843 B | **1,391** (1,447) | v22 (105×105) / v25 | |
| E1 with ML-KEM-1024 | 1,611 B | 2,620 | ~v32 / ~v36 | |
| **E2:** commitment `d ‖ pk_d ‖ H(ek)`, key fetched out of band | 75 B | **159** (215) | v6 / v7 | needs a key-delivery channel (below) |
| E3: E2 plus `ek` in the ZIP 321 payment request (`tcash:` URI `&pqkey=`) | URI ~1.6–2.2 K | — | as E1 | only works when the payer starts from a request |
| E4: on-chain key registry, address carries `H(ek)` | 75 B | 159 | v6 | **rejected:** a new wallet can't be paid until it has registered (which needs funds), plus fees and a linkable registration |
| PQ transparent alone (§5), Bech32m `tcpq1…` | 33 B | **64** | v3–4 | key hash only; no length problem |

**Key delivery for E2** would need a recipient-run or server-hosted key endpoint (as in messaging: Signal PQXDH prekeys,
Apple PQ3). For a payment address, that adds infrastructure, an availability dependency, a privacy leak (the server
learns who is being paid), and **a first-payment failure** if the key was never published. A payer holding only the
commitment would have to fail closed (refuse) rather than downgrade.

**Rec: E1 with a combined receiver typecode** (one item carrying `d ‖ pk_d ‖ ek`, so a wallet can't drop the PQ part).
Encoding rule for TCASH HRPs: **an Ironwood receiver without the PQ part is invalid**, so senders never fall back.
Typecode value: TBD, chosen to avoid ZIP 316's assigned and likely-future values. UX mitigations:
- Wallets show a short **fingerprint** (e.g. `tcu1…` plus the first and last 8 characters, or a BLAKE2b-based checksum
  phrase) for visual confirmation. Hardware wallets show only the fingerprint plus the ML-KEM key hash ⚠ needs device-app design.
- Copy, paste and deep links are unaffected by length. QR is v27-L: fine on screens, poor on small print.
- An optional **short form (E2) is a later enhancement** (Phase 6), only once a key-delivery service exists, and always
  fail-closed.
- Integration guide: address fields must accept **≥ 2,100 chars** (many integrators assume ≤ 255).

---

## 5. PQ3: post-quantum transparent addresses

The implementation spec (wire format, digests, fees, addresses, open points) is [PLAN-PQ3-SPEC.md](PLAN-PQ3-SPEC.md).

### 5.1 Scheme

| | **SLH-DSA-SHA2-128s (Rec)** | ML-DSA-44 | ML-DSA-65 | Hybrid ECDSA + ML-DSA-44 | Bonsai / SHRINCS-class (non-standard) |
|---|---|---|---|---|---|
| Standard | FIPS 205 | FIPS 204 | FIPS 204 | composite (IETF draft) | none (Zakura/Valar, Dec 2026) |
| Assumption | hash functions only | Module-LWE/SIS | same | both | hashes |
| NIST category | 1 | 2 | 3 | — | ~160-bit claimed |
| pk / sig bytes | 32 / 7,856 | 1,312 / 2,420 | 1,952 / 3,309 | +33 / +~72 | ? / 7,812 |
| PQ input size (approx.) | ~7.9 KB | ~3.8 KB | ~5.3 KB | ~3.9 KB | ~7.9 KB |
| Signing speed | slow (≈0.1–1 s desktop; tens of seconds on HW wallets ⚠) | fast | fast | fast | profile-dependent |
| Stateless | yes | yes | yes | yes | ⚠ limited signature count |
| Zcash direction | PoC uses SLH-DSA 128s; NU8 proposal "128 bit and 192 bit SPHINCS variants" | — | — | — | Zakura |

**Rec: SLH-DSA-SHA2-128s.** Its security rests on hashes alone, so it has no shared fate with ML-KEM's lattices. It is
stateless and standardised, and it's the family Zcash is converging on. Cost: signatures are 3× larger than ML-DSA-44's
(Q9). Add an algorithm byte for agility, so an ML-DSA type or a Zcash-compatible variant can be added later.

### 5.2 Mechanism

| | 3A: new opcode in transparent script | **3B: new non-script PQ input/output type (Rec)** |
|---|---|---|
| Design | `OP_CHECKSIGPQ` in a forked `zcash_script` (Rust, 0.6.1). Template: `<H(pk)> …`. Element (520 B) and script (10 KB) limits must be lifted for this opcode | In the TCASH tx format: `vout_pq = {value, alg, H(pk)}`, `vin_pq = {prevout, sequence, alg, pk, sig}`. Verified by Zebra directly. Coins in the UTXO set as a new kind, counted in the transparent value pool |
| Multisig, timelocks | yes, via script | not initially (k-of-n can be a later output kind) |
| Audit surface | script interpreter fork plus limit changes | small, self-contained verifier |
| Sighash | ZIP 244 script-code path, extended | ZIP 244-style new digest leaves for PQ inputs and outputs; the signature digest commits to **all** input amounts and key hashes (hardware-wallet fee safety) **[MINT]** |
| Effort | L | M |

**Rec: 3B.** Q10.

### 5.3 Addresses, keys and UAs

- Address: **Bech32m**, HRP proposal `tcpq` / `tcpqtest` / `tcpqregtest`, payload `alg ‖ BLAKE2b-256(pk)` → **64 chars**
  (Base58 would be ~52 chars but has weaker error detection; Rec Bech32m). TEX (ZIP 320) equivalent: a `tctexpq` variant,
  or the same HRP with a TEX flag. Proposal; decided at implementation.
- UA: a new transparent-PQ receiver typecode (35 bytes). TCASH wallets put it in UAs **instead of** P2PKH (Q11).
- Keys: ZIP 32 *registered* hardened derivation (`zip32::registered`) under coin type 1034, account and address index →
  `SLH-DSA.KeyGen_internal` seeds. One seed, **no extra secret**. **No xpub-style public derivation exists for SLH-DSA or
  ML-DSA**, so watch-only and exchange deposit-address generation need exported key-hash lists. UFVKs gain an optional
  list or a "PQ transparent viewing" item ⚠ design open.

### 5.4 Fees and capacity

Under unchanged ZIP 317, a PQ input counts as `ceil(7,933 / 150) = 53` logical actions, so a 1-in-2-out PQ transfer
costs **265,000 zatoshi (0.00265 TCSH)** instead of 10,000 (ML-DSA-44: ~130,000). A 2 MB block holds ~250 SLH-DSA
inputs (~10 inputs/s). **Rec: keep byte-based ZIP 317** (DoS-safe). In absolute terms it's cheap unless TCASH's price
is high. Shielded payments (the default path) aren't affected. Discount options are in Q12.

### 5.5 Legacy ECDSA transparent

**Rec (Q11):** keep P2PKH/P2SH valid (D4, exchange and hardware-wallet compatibility, TEX), but TCASH wallets never
*generate* ECDSA receive addresses by default. UAs carry the PQ transparent receiver. Wallets auto-shield or auto-sweep
any ECDSA receipt into Ironwood or PQ3 (the one-step migration) and flag ECDSA balances "Not protected". Coinbase: P6
already forces mined transparent coins through Ironwood. PQ3 outputs are allowed in coinbase under the same P6 rule.

---

## 6. Activation, branch IDs, interaction with Ironwood

1. **One TCASH network upgrade, "TcashPq"**, with a new random branch ID (checked against all Zcash IDs, as L6), at
   **height 1 on TCASH Mainnet** alongside NU7, so Mainnet never has a pre-PQ block. TCASH Regtest: configurable height,
   so tests can exercise the activation and later emergency-NU mechanics. TCASH Testnet: reset the genesis with PQ at
   height 1 (Rec), or activate at a height (Q13). `TcashNu7` stays defined (Testnet/Regtest history and tests) but is
   never current on Mainnet. P11: `getblockchaininfo.upgrades` lists only the current TCASH upgrade (Q14).
2. **Tx format:** a TCASH transaction version (Rec: version 6 with a **new TCASH version group ID**, so Zcash's future v7
   can't clash) carrying the PQ1 action fields and the PQ3 bundle. After TcashPq, Zebra rejects Zcash-format v5/v6 on
   TCASH (block and mempool), in the same pattern as Z12.
3. **Ironwood: new fields, not a new pool (Rec).** PQ1 changes only off-circuit encryption. The note commitment, tree,
   nullifiers and value balance are unchanged, so a new pool would add value-pool code (more [MINT] surface) and give
   nothing, because Mainnet has no pre-PQ Ironwood notes. The fields are mandatory, so there's no mixed population to
   fingerprint.
4. **Halo2 / Orchard circuit: unchanged.** The Ironwood verifying key and its era (I8) stay as they are.

---

## 7. Proposed change list (ordered; each change follows PLAN §3's rules)

Prerequisites: §8 answered, then a cryptographer's review of §2.2 (R3) **before** PQ-O2.

| Id | Crate / repo | Change | Tests | Crit. |
|---|---|---|---|---|
| PQ-M0 | monorepo | Import `orchard` 0.16.0 and `zcash_note_encryption` 0.5.1 as subtrees; byte-verify against crates.io (extends L0); `[patch]` in Zebra and librustzcash. No behaviour change | full suites = baseline; dependency guard extended | — |
| PQ-D1 | workspace | Add pinned PQ crates (Q15); NIST ACVP/KAT vectors for ML-KEM and SLH-DSA in CI; constant-time checks (e.g. dudect or valgrind-taint) on x86-64 and aarch64 | KATs pass; CT harness report | — |
| PQ-T1 | orchard, zcash_client_backend, zebra E2E | **PQ2 pinning:** TCASH builders emit only V3 notes, including coinbase, change and dummies; scanning rejects V2-on-Ironwood and wrong-`rcm` notes; `use_qsk = false` derivation vectors | new tests | — |
| PQ-S1 | docs | **TCASH Emergency Recovery Plan** (§3.3) and **TCASH PQ spec** (§2.2, §5) written as ZIP-style documents for audit | review | — |
| PQ-L1 | zcash_protocol | `BranchId::TcashPq`, NU semantics, activation per TCASH network (L6 pattern) | unique ID; txid/sighash differ from TcashNu7; Zcash vectors unchanged | **[MINT]** |
| PQ-L2 | zcash_keys / zip32 use | KEM seed from `dk`; per-index ML-KEM keypair; PQ3 key derivation via registered ZIP 32 | determinism vectors; distinct per index and per coin type; viewing-key holders derive the same `ek` | — |
| PQ-L3 | zcash_address | Combined Ironwood-PQ receiver typecode; PQ transparent receiver; `tcpq` Bech32m; TCASH rule "Ironwood without PQ is invalid"; length tests vs §4 | round trips; rejects a stripped receiver; Zcash encodings unchanged | — |
| PQ-O1 | orchard (fork) | Action gains `encHeader`, `ctKem`, 112-B `outCiphertext` (TCASH-only bundle variant); serialization | encode/decode; sizes | **[MINT]** (txid input) |
| PQ-O2 | orchard (fork) | `IronwoodPqDomain`: two-layer encryption, hybrid KDF, derandomised encapsulation, decryption checks, uniform dummies; batch scanner | ZIP 212-style vectors; tamper tests for each field; dummy indistinguishability (statistical); ovk recovery; decapsulate only on hits | privacy-critical |
| PQ-L4 | zcash_primitives | TCASH tx format (v6, new version group): PQ action fields, PQ3 bundle; ZIP 244 digests extended (txid, auth, signature digest with all amounts and key hashes); builder and PCZT | new test vectors; every PQ1 ciphertext field (`encHeader`, `ctKem`, `encCiphertext`, `outCiphertext`) covered by the txid **and** the signature digest, and only PQ3 `pk`/`sig`/`sighash_type` by the auth digest alone (mutation test, audit FA-04); Zcash ZIP 244 vectors unchanged | **[MINT]** |
| PQ-L5 | zcash_primitives / zcash_transparent | PQ3 signing, verification and fee accounting (ZIP 317 sizes) | sign/verify vectors; wrong alg, key, amount or branch rejected | **[MINT]** |
| PQ-L6 | zcash_client_backend / sqlite | Scanning with header-first matching, full-tx fetch for hits, per-address `ek` storage, PQ3 UTXOs, "protected" status, ECDSA auto-sweep, compact proto `encHeader` | wallet E2E on TCASH Regtest | — |
| PQ-Z1 | zebra-chain | `TcashPq` NU and branch ID; network-aware mapping (Z12 pattern); parse the TCASH format; reject Zcash v5/v6 after activation | Z12-style tests | **[MINT]** |
| PQ-Z2 | zebra-consensus | PQ3 verification on the block and mempool paths; PQ1 field presence and sizes; P6 applied to PQ coinbase outputs | bad sig, alg or key hash; missing or short PQ1 fields; both paths | **[MINT]** |
| PQ-Z3 | zebra-state | UTXO disk format for PQ outputs (format version bump, upgrade test); transparent value pool includes PQ (I2); address index for `tcpq` | I2 property tests incl. PQ; reorg tests | **[MINT]** |
| PQ-Z4 | zebra-rpc, mempool | ZIP 317 for PQ inputs; getblocktemplate (PQ coinbase, miner UA must carry the PQ receiver; updates Z8/Z13); `validateaddress`, `z_validateaddress`, address RPCs | RPC vectors | — |
| PQ-Z5 | zebrad E2E | Extend `tcash_e2e`: PQ Ironwood send and receive, PQ3 send and receive, migration sweep, invalid-tx suite incl. stripped or mutated PQ fields | E2E | — |
| PQ-Doc | docs | Exchange integration guide (address lengths, `tcpq`, no xpub, fees, `validateaddress`) | review | — |
| (Phase 4) | Zaino, Zallet | compact `encHeader`, full-tx fetch, UI status | | — |

New invariants for PLAN §4: **I12** every TCASH tx after TcashPq carries well-formed PQ1 fields on every Ironwood action,
and every PQ1 ciphertext field is committed in the txid **and** in every signature digest (audit FA-04: a field under
the auth digest alone could be replaced by a relayer without breaking any signature, making the note undecryptable). **I13** PQ3 value is in the transparent pool and every PQ3 spend has a
verified signature over a digest committing to all input amounts. **I14** no Zcash-format tx is valid on TCASH after
TcashPq.

**Audit scope change (PLAN §7):** priority 1 adds PQ-L1, L4, L5, Z1–Z3, the orchard fork (PQ-O1/O2, now *in* scope), and a
**cryptographer's review** of the §2.2 construction and the §3.3 recovery plan. Priority 2 adds PQ-L2, L3, L6 and the PQ
crate choice.

---

## 7a. User decisions (2026-12-03)

| Q | Decision |
|---|---|
| Address length | **Long addresses accepted** (about 2,006-character unified addresses with ML-KEM-768). Wallet tooling must handle them: QR codes, payment links and copy buttons; no manual typing |
| Q1 | **(a) 1B: two-layer, per-address keys** |
| Q2 | **(a) ML-KEM-768** |
| Q7 | **(a) TCASH maintainers trigger the emergency upgrade, via an emergency NU release with public notice** |
| Q3–Q6, Q8–Q15 | **The recommended option (a)** for each: ZIP 317 unchanged; compact blocks carry only `encHeader`; 2 MB blocks; PQ2 = 2A (verify + written plan); recovered funds to PQ3 addresses; SLH-DSA-SHA2-128s; 3B new non-script type; legacy ECDSA valid, wallets default to PQ3 and auto-sweep; byte-based ZIP 317; reset Testnet genesis with TcashPq at height 1; new `TcashPq` branch ID; `libcrux-ml-kem` + RustCrypto `slh-dsa`, covered by our audit |

Still required before PQ1's note-encryption code is written: a cryptographer's review of the hybrid design. Then the
user's overall approval of this plan.

## 8. QUESTIONS FOR YOU (recommended option first)

| # | Question | Options |
|---|---|---|
| Q1 | PQ1 design | **(a) 1B: two-layer, per-address keys** (contents PQ-private; known-address recipient linkage remains; light wallets ~unchanged) · (b) 1A: single-layer, per-account key (also hides the recipient; ~8× light-wallet bandwidth; diversified addresses linkable) · (c) wait for Zcash Tachyon-style out-of-band (delays Mainnet) |
| Q2 | ML-KEM parameter set | **(a) ML-KEM-768** (UA ~2,006 chars) · (b) ML-KEM-512 (~1,391) · (c) ML-KEM-1024 (~2,620) |
| Q3 | Shielded fee with PQ1 | **(a) ZIP 317 unchanged** (10,000 zat minimum) · (b) add a per-byte surcharge for PQ bytes · (c) raise the marginal fee |
| Q4 | Light-wallet compact data (wallet policy, affects the compact proto) | **(a) compact blocks carry only `encHeader`; fetch full tx for hits** (same server leak as memos today) · (b) also carry `ctKem` for all outputs (no new leak; ~6–8× bandwidth) |
| Q5 | Block size | **(a) keep 2 MB** · (b) raise it to offset the ~26–36% larger actions (value to be decided) |
| Q6 | PQ2 scope before Mainnet | **(a) 2A: verify + written plan; adopt Zcash's Recovery Protocol later** · (b) 2B: also build and audit a dormant recovery verifier · (c) 2C: 2B plus automatic canary trigger |
| Q7 | Who triggers the emergency upgrade | **(a) TCASH maintainers via an emergency NU release with public notice** · (b) automatic canary (needs Q6c) · (c) a defined multi-party sign-off (you name the parties) |
| Q8 | Where recovered Ironwood funds go | **(a) PQ3 transparent addresses** (privacy lost, funds safe) · (b) only a future PQ shielded pool (funds frozen until it exists) |
| Q9 | PQ3 signature scheme | **(a) SLH-DSA-SHA2-128s** · (b) ML-DSA-44 · (c) ML-DSA-65 · (d) wait for Zcash's PQ transparent ZIP and match it |
| Q10 | PQ3 mechanism | **(a) 3B: new non-script input/output type** · (b) 3A: new script opcode (multisig and timelocks now; bigger audit) |
| Q11 | Legacy ECDSA transparent | **(a) keep valid; wallets default to PQ3 and auto-sweep ECDSA receipts** · (b) ban new ECDSA outputs from genesis (breaks TEX, P2SH multisig, existing tooling) · (c) ECDSA stays the default, PQ3 optional (violates "no user choice") |
| Q12 | PQ3 fee | **(a) byte-based ZIP 317 unchanged** (~0.00265 TCSH per SLH-DSA input) · (b) count a PQ input as a fixed k logical actions (you set k) · (c) a separate PQ marginal fee |
| Q13 | TCASH Testnet | **(a) reset Testnet genesis with TcashPq at height 1** (mirrors Mainnet; Testnet isn't public yet) · (b) activate at a height on the current Testnet (exercises migration) |
| Q14 | Branch ID and RPC | **(a) new `TcashPq` branch ID; `getblockchaininfo` lists only the current TCASH upgrade** · (b) fold PQ into `TcashNu7` (needs Q13a; no new ID) |
| Q15 | PQ crypto implementations | **(a) `libcrux-ml-kem` (hax/F*-verified; pre-0.1) for ML-KEM, RustCrypto `slh-dsa` for SLH-DSA, both covered by our audit** · (b) RustCrypto for both (pure Rust, both unaudited) · (c) `aws-lc-rs` (FIPS-validated ML-KEM, C, not `no_std`; hardware-wallet use harder) |

---

## 9. Risks and open research

| # | Risk / open item | Mitigation |
|---|---|---|
| R1 | Forking `orchard` and `zcash_note_encryption` moves audited upstream code into our audit scope, and upstream syncs (Zcash's NU8/Tachyon touches the same files) will conflict | Keep the PQ domain additive (new types, no edits to `OrchardDomain`/`IronwoodDomain`); sync only releases |
| R2 | Library maturity: RustCrypto `ml-kem` and `slh-dsa` README: "never been independently audited". libcrux: "pre-release", all crates < 0.1, but formally verified and, per its authors, deployed in OpenSSH, NSS and Signal ⚠ (authors' claim) | KAT/ACVP plus CT tests (PQ-D1); include the crate in the audit; pin exact versions |
| R3 | **The hybrid construction is TCASH-specific**: derandomised ML-KEM from `rseed`, circular key use, the two-layer leak bound, KDF input choice (X-Wing drops `ct` from its combiner, which is safe only for ML-KEM's FO transform; we include it); the diversifier binding of §2.2 (`d_hdr == d_body`, `ek_j` from the plaintext `d`, `g_d ‖ pk_d ‖ H(ek)` in both KDFs; audit FA-05) and key privacy of the whole two-layer scheme | Written security argument plus external cryptographer review before PQ-O2 |
| R4 | Address length breaks integrators (DB columns, 280-char chat limits, hardware-wallet screens, small printed QR) | Integration guide; fingerprints; QR scan testing on real phones ⚠; later optional short form |
| R5 | PQ2 relies on research Zcash hasn't finished. An emergency before recovery tooling exists means frozen funds | Track Zcash; Q6 escalation path; PQ3 ready as the destination |
| R6 | PQ3 signatures (7.9 KB) make transparent spends ~26× costlier, and SLH-DSA signing on hardware wallets is slow | Shielded stays the default path; algorithm byte allows ML-DSA or a faster scheme later |
| R7 | No public derivation for PQ transparent keys: exchange deposit-address workflows change | Exported key-hash lists; guide |
| R8 | Under 1B, a CRQC holding a known address learns which outputs it received; light-wallet full-tx fetch leaks to the server (as memos do today) | Documented; Q1 and Q4 alternatives; PIR later |
| R9 | FIPS 203/205 compliance: derived seeds and derandomised encapsulation aren't FIPS-approved usage | Not a goal; stated in the spec |
| R10 | zebra-state disk-format change for PQ UTXOs | Format version bump plus an upgrade test (TCASH Mainnet has no state yet) |
| R11 | Divergence from Zcash, which may ship different PQ transparent opcodes and Tachyon ML-KEM in NU8 (target late Jan 2027 per the forum) | Algorithm byte and typecodes leave room to add Zcash-compatible variants; revisit before Mainnet |

Open research: (1) the security argument for §2.2; (2) benchmarks of ML-KEM decapsulation and two-layer scanning on
mobile ARM; (3) a QR phone-scan study at v22–v31; (4) whether recovery can cover unrevealed-pubkey ECDSA outputs via a
seed-derivation proof; (5) whether ZIP 2005's no-leak claim holds for V3 notes against a discrete-log adversary
(nullifier and commitment linkage) ⚠.

### Effort (rough; one experienced Rust/ZK engineer, excluding review latency) ⚠ estimate

| Block | Engineer-weeks |
|---|---|
| PQ-M0, D1, T1, S1 (imports, crypto CI, PQ2 pinning, specs) | 4–6 |
| PQ1 (L2, L3, O1, O2, part of L4, L6) | 10–14 |
| PQ3 (part of L4, L5, Z2, Z3, part of L6) | 7–10 |
| Zebra integration, RPC, E2E (L1, Z1, Z4, Z5) | 4–6 |
| **Total** | **~25–36** (6–9 months for one engineer; ~4–5 with two) |
| External: cryptographer review (2–4 weeks) plus audit of the PQ scope (6–10 weeks) | calendar, parallel to the end of the work |
| 2B, if chosen in Q6 | +12–20 and research risk |

---

## 10. Sources

- ZIP 2005, Ironwood Quantum Recoverability (Final, NU6.3): https://zips.z.cash/zip-2005
- ZIP 212 (in-band encryption, `rseed`): https://zips.z.cash/zip-0212 · ZIP 316 (Unified Addresses): https://zips.z.cash/zip-0316 ·
  ZIP 317 (fees): https://zips.z.cash/zip-0317 · ZIP 244 (txid/sighash): https://zips.z.cash/zip-0244 · ZIP 32 (incl.
  registered derivation): https://zips.z.cash/zip-0032 · ZIP 321 (payment requests): https://zips.z.cash/zip-0321 ·
  ZIP 320 (TEX): https://zips.z.cash/zip-0320
- Zcash forum, "Vision for January 2027" (ValarDragon, str4d et al., Nov 2026: Tachyon ML-KEM, PQ transparent SPHINCS
  opcodes, NU8 timing): https://forum.zcashcommunity.com/t/vision-for-january-2027/59124
- CoinDesk Research, "Building the Zcash Machine: Tachyon and Quantum Readiness" (roadmap: recoverability → ML-KEM with
  Tachyon → PQ pool): https://www.coindesk.com/research/building-the-zcash-machine-tachyon-and-quantum-readiness
- Crypto Briefing, Bonsai PQ signature (Dec 3, 2026; 7,812-B sigs; secondary source): https://cryptobriefing.com/zcash-bonsai-quantum-resistant-upgrade/
- ZecHub, "Is Zcash Post-Quantum?": https://zechub.wiki/zcash-tech/is-zcash-post-quantum
- NIST FIPS 203 (ML-KEM): https://csrc.nist.gov/pubs/fips/203/final · FIPS 204 (ML-DSA): https://csrc.nist.gov/pubs/fips/204/final ·
  FIPS 205 (SLH-DSA): https://csrc.nist.gov/pubs/fips/205/final
- X-Wing KEM, draft-connolly-cfrg-xwing-kem-11 (combiner, sizes, derandomised API): https://datatracker.ietf.org/doc/draft-connolly-cfrg-xwing-kem/
- Hybrid TLS ML-KEM: https://datatracker.ietf.org/doc/draft-ietf-tls-ecdhe-mlkem/ · Signal PQXDH: https://signal.org/docs/specifications/pqxdh/ ·
  Apple iMessage PQ3: https://security.apple.com/blog/imessage-pq3/
- RustCrypto `ml-kem` ("never been independently audited"): https://github.com/RustCrypto/KEMs/tree/master/ml-kem ·
  `slh-dsa` docs: https://docs.rs/slh-dsa/latest/slh_dsa/ · `ml-dsa`: https://docs.rs/crate/ml-dsa/latest
- libcrux (formally verified; pre-release): https://github.com/celabshq/libcrux · verification write-up: https://cryspen.com/post/ml-kem-verification/ ·
  deployment claims (RWC 2025 slides): https://cryspen.com/post/rwc-2025/RWC_2025_Slides.pdf
- NIST PQC forum, review of PQ crypto in Rust (Aug 2025): https://groups.google.com/a/list.nist.gov/g/pqc-forum/c/94RfGMmFqt0
- BIP-360 (P2QRH → P2MR, Merkle-root outputs without a key path): https://github.com/bitcoin/bips/blob/master/bip-0360.mediawiki ·
  bitcoin-dev discussion: https://groups.google.com/g/bitcoindev/c/nSAd0UmDSvc
- QR capacities: https://www.thonky.com/qr-code-tutorial/character-capacities
- QRL (XMSS hash-based addresses; ⚠ I did not re-verify its current ML-DSA "Zond" migration): https://www.theqrl.org/ ·
  Algorand state proofs (Falcon signatures for light-client certificates, not accounts): https://developer.algorand.org/docs/get-details/stateproofs/

Other projects: QRL and BIP-360 both keep **addresses short by hashing a signature key**, which works for signatures
(PQ3) because the key is revealed only at spend. It does **not** work for encryption (PQ1): the sender needs the full
KEM key before paying. That is why messaging systems (Signal, iMessage) deliver PQ keys through servers, and why Zcash's
Tachyon moves payment delivery out of band. I found no deployed shielded-pool design that puts ML-KEM keys in static
addresses. ⚠ TCASH would be early here.
