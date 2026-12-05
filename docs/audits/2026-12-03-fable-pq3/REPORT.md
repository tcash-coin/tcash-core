# TCASH PQ3 audit, 2026-12-03 (Fable)

Branch `audit/fable-pq3`, based on `main` at `f25cf724a` (contains `0a5845a79`). Scope: PQ3, the post-quantum
transparent outputs merged since the previous audit (`docs/audits/2026-12-03-fable/REPORT.md`): the TCASH transaction
format, SLH-DSA-SHA2-128s spends, `tcpq` addresses, the `TcashPq` upgrade (branch ID `0x63A25770`, height 1) and state
format 30. CHANGES.md rows PQ-L1 to PQ-L5, PQ-Z1 to PQ-Z5, PQ-L2, PQ-R1, PQ-M1, PQ-M2.

**How this was done, and its limits.** One reviewer, working from a fresh clone on macOS (arm64), read the production
diff against `8c89636c2` of the files that carry PQ3's consensus, state, mempool, RPC, digest, address and key code
(Zebra's `zebra-chain`, `zebra-consensus`, `zebra-script`, `zebra-state`, `zebra-rpc`, `zebrad` mempool; librustzcash's
`zcash_transparent::pq`, the `zcash_primitives` transaction module and builder, `zcash_address`), and then searched
Zebra for every place that walks only the legacy transparent inputs or outputs. No parallel reviewers were used. Unlike the previous
audit, some things were run (release builds, §5). The machine was shared with other builds, so **the full Zebra and
librustzcash suites were not re-run**, and nothing here says they pass. Linux x86-64 was not used. The `slh-dsa` crate's
source was not read (previous audit FA-19 stands). Wallets (Zallet, Zaino, `zcash_client_*`) were not reviewed.

No production code, config or plan was changed. Added: one failing test (FB-01), two passing confirmation tests in
zebra-state, and an independent key-derivation script (`pq3_keys.py`, beside this report).

Known gaps, treated as such and not listed as findings (work in progress on other branches, PLAN P26): the `tcpq`
address index for the `getaddress*` RPCs, the 400 zatoshi per action fee alignment between Zebra, the spec §7 and the
librustzcash builder, and a bare `tcpq` miner address.

## 1. Executive summary

**No way was found to spend a PQ3 output without a valid SLH-DSA signature, to spend one twice, to mint or burn value
through PQ3, or to replay a PQ3 spend from Zcash.** The two design-stage findings of the previous audit that mattered
most are fixed in code: the coinbase total counts PQ3 outputs (FA-02), and every signature in a TCASH-format transaction
commits to all PQ3 data (FA-03, invariant I15).

What was found is small:

1. **`gettxout` reports an unspent PQ3 output as missing (FB-01, Low).** It only looks at legacy outputs. With the
   address index still to come, no RPC can say whether a PQ3 output is unspent. Proven by a failing test.
2. **The PQ3 dust limit is far below what it costs to spend a PQ3 output (FB-02, Low, owner's parameter).** 2,391
   zatoshi is relayed, but the cheapest spend of one PQ3 input costs 21,200 zatoshi at Zebra's relay fee. Outputs in
   between are accepted and then never worth spending.
3. Five informational notes (FB-03 to FB-07): cross-network replay of coinbase spends under a reused key, no
   self-check of signatures in the builder, format 30 being shared with the unfinished address index, the v29 database
   deletion applying to Zcash networks too, and a spec test that does not exist in the form the spec describes.

The key-derivation vectors (seed to address, ZIP 32 identifier 21584) were reproduced by an independent implementation.
SLH-DSA verification cost was measured: the most a block can hold, 252 PQ3 inputs, verifies in about 86 ms on one
thread.

## 2. Findings

Severity as in the previous report: Critical = loss of funds, inflation or chain split; High = consensus divergence,
node DoS or privacy loss. "Evidence": **run** (test or script executed here), **code** (read), **text** (document).

| Id | Severity | Area | Where | Finding and failure scenario | Evidence | Recommended fix |
|---|---|---|---|---|---|---|
| FB-01 | **Low** | Zebra RPC (PQ-Z4) | `zebra/zebra-rpc/src/methods.rs:3858-3864` (`get_tx_out`, state path); `zebra/zebrad/src/components/mempool.rs:1215-1222` (`Request::UnspentOutput`, mempool path) | Both paths index `tx.outputs()`, the legacy outputs. PQ3 outputs have indexes `n … n+m−1` after them (spec §2.3), so `gettxout <txid> <index of a PQ3 output>` returns `null`, the answer for "spent or never existed", without asking the state. **Scenario:** an exchange or wallet credits a `tcpq` deposit seen in `getrawtransaction` (`vpqout[].n`), then polls `gettxout` to check it is still unspent, as it does for legacy outputs. It reads every PQ3 deposit as already spent. Until the address index lands there is no RPC that answers "is this PQ3 output unspent?"; the only way is to scan every block's `vpqin`. The state itself is correct (`IsTransparentOutputSpent` and `UnspentBestChainUtxo` know PQ3 outputs) | **run**: `audit_gettxout_reports_an_unspent_pq3_output` fails (`cargo test --release --locked -p zebra-rpc --lib -- audit_gettxout`) | Look the output up with `pq_outputs_with_index()` when the index is past the legacy outputs, in both paths, and return an object with `valueZat`, `alg`, `keyHash`, the `tcpq` address, `confirmations` and `coinbase`. RPC shape is the owner's call (Z9 pattern). Do it with the address index, and document it in the exchange guide (PQ-Doc) |
| FB-02 | **Low** (economic parameter: the owner decides; nothing here should be changed without that) | Mempool policy (P22, P26) | `zebra/zebra-chain/src/transparent/utxo.rs` (`pq_dust_threshold`); `zebra/zebra-chain/src/transaction/unmined/zip317.rs:22` (`MARGINAL_FEE` = 400), `:155-169` | The dust rule says an output is dust if spending it costs more than a third of its value at 100 zatoshi/kB, which gives 2,391. But relay requires ZIP 317 fees, and one PQ3 input is 53 logical actions: 21,200 zatoshi at Zebra's 400 per action (P26), 265,000 at the spec §7 figure. So a PQ3 output worth 2,391 to about 21,000 zatoshi is relayed and mined, and can never be spent alone without paying more than it holds. **Scenario:** each such output is a permanent 42-byte UTXO record plus index entries, for about 2,900 zatoshi (the output plus roughly 1.2 extra actions of fee). That is more per entry than legacy dust costs today (54 zatoshi plus fee), so this is not a new attack, but the stated purpose of the rule (Q-PQ3-13: "dust if spending it costs more than a third of its value") is not met by a factor of about 27 | **code** + arithmetic; the 2,391 figure itself is pinned by `pq3_dust_threshold_is_2391_zatoshi` | Owner question, to settle with P26's fee alignment: keep 2,391 (accept the gap, reword the reason), or tie the limit to the real fee, e.g. 3 × the ZIP 317 cost of one PQ3 input (63,600 at 400 per action) |
| FB-03 | Info | Domain separation (spec §5.3) | `docs/plans/PLAN-PQ3-SPEC.md` §5.3 "Domain separation", fact (1); `zebra/zebra-rpc/src/methods/types/transaction.rs:242-255` | The spec says TCASH networks are separated because "an outpoint signed for on one network does not exist on another unless an identical transaction was mined on both". For coinbase transactions that is easier than it sounds: a coinbase that pays only a PQ3 output (a miner address with a PQ3 receiver and no Orchard receiver, which PQ-Z4 supports and P18 plans for) has no randomness in it. Same height, same key hash, same value (subsidy, no fees), same coinbase script give the **same txid** on Testnet and Regtest, and on Mainnet too if a miner reuses one key. The key hash is not network-specific; only the `tcpq…` HRP is. A spend of that output is then valid on the other network if its Ironwood anchor is. Harm is limited: P6 forces the spend to pay only shielded outputs the signer chose, so a replay moves the victim's coins to the victim's own address. It needs a miner who ignored the coin-type rule (§9) | **code** + **text**; not reproduced | Add the caveat to §5.3 and to the mining guide ("never mine Mainnet and Testnet to the same PQ3 key"). If stronger separation is ever wanted, the cheap place is `KeyHash` (hash in a network byte), which is a consensus change and would need a Testnet reset; not recommended now |
| FB-04 | Info | librustzcash builder (PQ-L5) | `librustzcash/zcash_primitives/src/transaction/builder.rs:1803-1812`; spec §5.3 "SLH-DSA signing" | The spec says a single faulted SLH-DSA signature can leak enough to forge, and makes "compute twice or verify before release" a signer requirement for hardware signers. The software builder releases each signature unchecked. Verification costs about 0.3 ms (§5), signing about 390 ms, so the check is free. A bit flip on a desktop is rare, but the result is key compromise, not a failed transaction | **code** | Call `pq::verify_spend` on each witness in `Builder::build` and fail if it does not verify |
| FB-05 | Info | zebra-state format (PQ-Z3b, P26 (3)) | `zebra/zebra-state/src/constants.rs:37-53` | Format `30.0.0` is on `main` now and P26 (3) adds the `tcpq` address index "in the unreleased state format 30". A database written by today's `main` holds PQ3 UTXOs with no index entries. If the index commit keeps `30.0.0` and adds no backfill, such a database opens cleanly and the index is silently incomplete for every PQ3 output created before the upgrade | **code** + **text** (the index branch was not read) | The index commit should bump the minor version with a backfill upgrade, or state in CHANGES.md that every pre-index v30 database (the Regtest and E2E ones, any Testnet node started from `main`) must be wiped, and enforce that with the Testnet reset |
| FB-06 | Info | zebra-state format, Zcash networks (CLAUDE.md rule 3) | `zebra/zebra-state/src/constants.rs:48-53`; `zebra/zebra-state/src/config.rs:327-345` | The version bump is not per network. A `zebrad` built with `zcash-networks` and pointed at Zcash Mainnet or Testnet now deletes a v29 state (hundreds of GB) at startup and syncs from genesis, although a Zcash v29 database can never hold a PQ3 record and would be readable as is. Not a consensus matter, and release binaries are TCASH-only; it matters for the differential tests and for anyone running the fork against Zcash. A v28 directory, by contrast, is kept (29 is a restorable version), so old directories can also be left behind | **code**; PQ-M2 covers the v28 half | Either register a no-migration upgrade for 30 (a v29 database of any network is a valid v30 database), or record this as a deliberate Zcash-network divergence in CHANGES.md |
| FB-07 | Info | Spec §13 test plan | `docs/plans/PLAN-PQ3-SPEC.md` §13 row PQ-L4; `librustzcash/zcash_primitives/src/transaction/tcash_pq3_tests.rs:280-345, 581-` | §13 promises fixed vectors "generated by our code **and** by an independent Python script from this spec". No such script is in the repository. The independent recomputations are Rust functions in the same crate, written by the same hand, that take the Zcash v6 leaf digests from the code under test. They do check the PQ3 leaves and their order, so a divergence from the spec there would be caught; a shared misreading of the spec would not | **code** + **text** | Either add the script (the one beside this report shows the style) or reword §13 |

Checked and not a finding (each was a candidate while reading):

- **Mempool reuse by the block verifier.** A block transaction taken from the mempool skips the transaction verifier,
  including SLH-DSA checks. It is taken only if its witnessed ID matches (`mempool_reuse.rs` `check_candidate`), and the
  authorizing-data digest covers `alg ‖ pk ‖ sig ‖ sighash_type` of every PQ3 input (`txid.rs` `digest_pq`), so a
  block can't swap in a different signature under the same txid. The state still checks existence, double spends,
  maturity and the spend kind.
- **Invalid PQ3 spends and peers.** `PqSpend`, `TransparentSpendKindMismatch` and `CoinbaseHasPqInput` score 100 in
  `mempool_misbehavior_score`, as CHANGES says. Rejections are cached by witnessed ID, so a third party can't block a
  transaction by relaying a copy with a broken signature.
- **The disk record tag.** A legacy `utxo_by_out_loc` record can't be 42 bytes long with `0xFF` at offset 8: that byte
  starts the script's `CompactSize`, and `0xFF` there means a script of at least 2^32 bytes.
- **`NetworkUpgrade::Nu7.activation_height()` on TCASH.** NU7 and TcashPq both activate at height 1 and the activation
  map keeps one upgrade per height, so NU7 is not in the map. `activation_height` falls back to the next upgrade's
  height, so the subsidy and NSM call sites that ask for NU7's height still get height 1.
- **PQ3 UTXOs carry the lock script `OP_RETURN`.** Nothing in Zebra prunes or special-cases `OP_RETURN` outputs in the
  UTXO set or the value pools.

## 3. Checklist against the audit questions

"Verified" means the code was read and the claim holds by reading. "Run" names a test executed here (§5).

| Question | Result |
|---|---|
| Spend without a valid SLH-DSA signature | Not found. Every PQ3 input gets one `verify_spend` on both paths (`verify_tcash_v6_transaction` → `verify_pq_inputs`), uncached. Order: algorithm, key hash, hash type `0x01`, signature. The only skip is mempool reuse (above). Checkpoint-verified blocks skip all signatures, as upstream; TCASH has only its genesis checkpoint. Run: `invalid_pq_spends_are_rejected`, `pq_spend_verifies_in_block_and_mempool` |
| Spend twice | Not found. `Transaction::spent_outpoints()` now yields PQ3 prevouts, and every double-spend site uses it: `check::spend_conflicts` (one transaction), `transparent_spend` (block and chain), the non-finalized `spent_utxos` index, the finalized delete, the mempool's conflict set and its eviction on a mined block. Run: `audit_pq_utxo_cannot_be_spent_twice` (same block; two non-finalized blocks; across the finalized tip; both finalized) |
| Across a reorg | Not found. The non-finalized chain adds and removes spends with `spent_outpoints()` symmetrically; created outputs live in the block's `new_outputs`, which include PQ3. Run: `reorg_restores_pq_utxo` |
| Wrong sighash or branch ID | Not found. The verifier computes every digest under `branch_id_for(network)`; a TCASH-format transaction must carry TcashPq's ID at parse time and again in `consensus_branch_id`. The PQ3 digest matches spec §5.3 field for field, including the hash-type byte first. Run: `invalid_pq_spends_are_rejected` covers signatures made for TcashNu7 and NU6.3 |
| By a Zcash-format transaction | Not found. From TcashPq only the TCASH format passes (`tcash_format_matches_network_upgrade`, plus the v4/v5/v6 version rules, on the block path, the mempool path and the reuse path). Inside a TCASH-format transaction a legacy input can't spend a PQ3 output: explicit kind rule in the verifier and in the state, and the stored script is `OP_RETURN`. Run: `zcash_formats_are_rejected_from_tcash_pq`, `spend_kind_mismatch_is_rejected` (both crates) |
| Value balance, fees | Verified. PQ3 values are in the transparent balance in one function, `Transaction::value_balance`, used by the miner fee, the mempool fee, the chain value pool and the RPC fee. Sums are checked `Amount`s; a `PqOut.value` above `MAX_MONEY` fails to parse |
| Mint or burn | Not found. `miner_fees_are_valid` adds Σ PQ3 coinbase outputs (FA-02), and the block's pool change comes from `value_balance`. Every other place that sums or walks only legacy outputs was read: funding-stream matching, address balances and indexes, metrics, mempool created outputs, RPC rendering, memory accounting. None feeds a consensus total. Run: `coinbase_pq_outputs_count_towards_miner_fees`, `pq_coinbase_output_in_finalized_state_and_value_pool` |
| Coinbase maturity, P6 | Verified. PQ3 UTXOs carry `from_coinbase` in memory, and `tx_index == 0` rebuilds it from disk, as for legacy records. `coinbase_spend_restriction` counts PQ3 outputs. Run: `audit_immature_pq_coinbase_output_cannot_be_spent` (non-finalized and from disk), `pq_coinbase_outputs_mature_and_must_be_shielded` |
| Sighash and signature domain separation | Zcash: separated by branch ID and version group ID (`0x51B5A3A7`); a Zcash network rejects the format, and a TCASH network rejects Zcash formats. Between TCASH networks: as the spec says, by history and coin type only; see FB-03 |
| Key derivation, ZIP 32 id 21584 | **Reproduced independently.** `pq3_keys.py` implements ZIP 32 registered derivation from the ZIP text, `PRF^expand`, and FIPS 205 key generation for SLH-DSA-SHA2-128s from the standard, in plain Python. All four pinned public keys and key hashes match, and so do the three pinned addresses |
| `tcpq` encoding, network confusion | Verified. Bech32m only; three distinct HRPs; data must be 33 bytes with `alg = 0x01`; not constructible or decodable for Zcash networks; `validateaddress` accepts an address only on its own TCASH network. Lengths 64/68/71 confirmed by the script. Testnet and Regtest addresses for one key differ only in HRP (by design) |
| DoS: verification cost | Measured (§5): 0.34 ms per verification, 86 ms for a full block of 252, one thread. Cheap checks (UTXO exists, kind, key hash, ZIP 317 fee) run before any signature check, and the signature hash is O(1) per input after one pass. Signing costs the attacker about 1,000 times what verifying costs the node |
| DoS: sizes | Verified. No count limit beyond 2 MB (Q-PQ3-8). Counts are canonical and capped at 2^25; items are read one at a time, so a large claimed count allocates nothing. The parallel block scanner knows the PQ3 fields and falls back to the serial decoder on any mismatch |
| Dust, mempool eviction | Dust rule is enforced before verification and at insert (FB-02 on the level). Eviction uses the upstream ZIP 401 cost; nothing PQ3-specific. The mempool does not chain unconfirmed PQ3 outputs (documented policy): a sweep of a just-received PQ3 output waits one block |
| State format 30 | Verified: one changed record type, no new column family; the one reader, one writer and one delete of `utxo_by_out_loc` go through the new type. FB-05 |
| Rollback and reorg of PQ3 UTXOs | Verified and run (above) |
| v29 non-reuse | Verified: 30 is not in `restorable_db_versions`, so a v29 directory is never moved or opened; it is deleted when `delete_old_database` is on. FB-06 |
| Coinbase paying a PQ3 receiver (P18) | Verified: the template pays a unified address's PQ3 receiver after Ironwood and before legacy transparent, on TCASH only; the verifier accepts it and counts it. Not re-run here: `tcash_coinbase_pays_a_unified_address_pq3_receiver` and the E2E test. P18's "spend normally after a freeze" is future work; today P6 applies |

## 4. Per-CHANGES-row status

| Row | Status |
|---|---|
| PQ-L1, PQ-L1b | Verified by reading the Zebra side (`branch_id_for`, version rules, NU7-equivalent arms). librustzcash `zcash_protocol` diff skimmed only |
| PQ-L3 | Verified (encoding, UA receiver handling on TCASH only). Lengths and three addresses reproduced by script |
| PQ-L4, PQ-L4b [MINT] | Verified: format reader and writer, txid, auth digest, signature digest against spec §2 and §5. FB-07. `pczt` not read |
| PQ-L5 [MINT] | Verified: `verify_spend`, builder balance and signing. FB-04. Fee level is the P26 gap |
| PQ-L2 | Verified and reproduced independently |
| PQ-Z1, PQ-Z1b [MINT] | Verified: activation, format rule on all three paths, parse guard, scanner |
| PQ-Z3a, PQ-Z3b [MINT] | Verified; confirmation tests added and run. FB-05, FB-06 |
| PQ-Z2 [MINT] | Verified; its ten zebra-consensus tests run and pass |
| PQ-Z4 | Verified. FB-01, FB-02. The "Not done" items in the row are the known gaps |
| PQ-Z5 | Test read in outline, not run (needs a `zebrad` build) |
| PQ-R1 | Document only; not reviewed beyond the redeploy order |
| PQ-M1, PQ-M2 | Read; not run |
| PQ-D1, PQ-D1b | Not re-reviewed (previous audit FA-19) |
| Weakened checks | None found. Removing `PqTransparentNotYetAccepted` is the intended activation and is called out in PQ-Z2 |

## 5. What was run

macOS arm64, release profile, `--locked`, on a machine under heavy load from other builds (load average 45 to 65 on 10
cores), so times are upper bounds.

| Command | Result |
|---|---|
| `cargo test --release --locked -p zebra-chain -p zebra-state -p zebra-consensus -p zebra-script --lib -- tcash_pq` | 24 passed, 0 failed (zebra-chain 8, zebra-consensus 10, zebra-state 6) |
| `cargo test --release --locked -p zebra-chain -p zebra-state -p zebra-consensus -p zebra-script --lib -- audit_` | 2 passed, 0 failed (the two zebra-state confirmation tests) |
| `cargo test --release --locked -p zebra-rpc --lib -- audit_gettxout` | 0 passed, **1 failed**, as intended: "gettxout answered null for an unspent PQ3 output" |
| `python3 docs/audits/2026-12-03-fable-pq3/pq3_keys.py` | 4 key vectors and 3 addresses: all match |
| Timing (a temporary test in zebra-script, not committed): one `SigningKey::sign`, then 252 × `pq::verify_spend` | sign 390 ms; 252 valid verifications 86 ms; 252 with a wrong message 136 ms; one thread |

Tests added on this branch:

- `zebra/zebra-rpc/src/methods/tests/vectors.rs`: `audit_gettxout_reports_an_unspent_pq3_output` (**fails on purpose**, FB-01).
- `zebra/zebra-state/src/service/check/tests/tcash_pq.rs`: `audit_pq_utxo_cannot_be_spent_twice`,
  `audit_immature_pq_coinbase_output_cannot_be_spent` (pass; they pin behaviour the existing tests did not cover).

So on this branch the Zebra suite has one more failure than `main`, by design. Don't merge the failing test without the fix.

## 6. Not covered

- The full Zebra suite, the librustzcash suite and the E2E test: not run here. Linux x86-64: not used.
- The `slh-dsa` crate source and its constant-time behaviour; the ACVP tests were not re-run.
- Wallet code: `zcash_client_backend`, `zcash_client_sqlite`, `pczt`, Zallet, Zaino. In particular nothing was checked
  about how a wallet finds, tracks or sweeps PQ3 outputs.
- The branches with the `tcpq` address index and the fee alignment (P26).
- An independent recomputation of the full TCASH txid and signature hash from the spec (only the key path was
  reproduced independently; the digests were compared with the spec by reading).
- A long reorg through the finalized boundary on a real node, and behaviour at the TcashPq activation height on a
  Regtest that activates it later than height 1 (read, and covered by existing tests, but not run).
- P2P handling of a `tx` message with bytes after the transaction (only `sendrawtransaction` was checked).
