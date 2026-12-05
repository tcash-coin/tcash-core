# TCASH Phase 1 Recon

Status: **read-only recon complete, awaiting approval.** No code has been changed.
Upstream pins are in [PINS.md](PINS.md). All `file:line` references below are relative to the
repo named in the section header, at the pinned commit.

Method: four parallel code sweeps (network params, consensus paths, librustzcash/orchard, Zallet/Zaino),
then direct spot-checks of the load-bearing claims. Items I confirmed by reading the source myself are
marked **[verified]**. Items not confirmed end-to-end are marked **UNVERIFIED**.

---

## 0. Findings that change the brief

These come first because each one needs a decision from you before PLAN.md can be written.

### 0.1 "Every NU up to current" and "Orchard-only" conflict

The pinned Zebra (v7.2.0) is well past NU5. NUs that exist and are **not** feature-gated:

| NU | Zcash Mainnet height | What it does that matters to us |
|---|---|---|
| NU5 / NU6 / NU6.1 | 1,687,104 / 2,726,400 / 3,146,400 | Orchard uses the **`InsecureV1`** circuit ("historical unsound Orchard circuit"). NU6 makes coinbase output == subsidy + fees (exact equality). NU6.1 adds lockbox disbursements. |
| NU6.2 | 3,364,600 | Orchard **V2** ("fixed") circuit. Orchard coinbase still allowed. Last NU where the Orchard pool is a normal live pool. |
| NU6.3 "Ironwood" | 3,428,143 | New **Ironwood** value pool (Orchard protocol, V3 circuit, separate tree, nullifiers and value balance) and **v6 transactions**. The Orchard pool is frozen: `valueBalanceOrchard ≥ 0` (no inflows) and coinbase must have **no** Orchard component. Shielded coinbase goes to Ironwood. **[verified]** `zebra-consensus/src/transaction/check.rs:217-258`, `librustzcash/components/zcash_protocol/src/consensus.rs:1063-1099`, `zcash_primitives/src/transaction/builder.rs:407-411` |
| NU7 | 3,543,405 (active on Zcash Mainnet) | **25-second blocks** (from 75 s), a ZIP 218 per-block action limit, ZIP 235 (miner may claim only part of fees), ZIP 237 NSM (Network Sustainability Mechanism: burn and reissuance), v4 rejected, difficulty averaging window 17→102, a third subsidy era. |

So if every NU is active at height 1, the Orchard pool can **never** receive value: coinbase can't go there,
and with a fresh genesis the pool starts at 0 and the `≥ 0` balance rule blocks inflows. The live
pool would be Ironwood. There are two coherent designs:

- **A. Ceiling at NU6.2.** v5 transactions, Orchard V2 circuit, Orchard coinbase, 75 s blocks, no NSM. Closest to
  the brief as written. Cost: we freeze on a consensus branch that upstream is moving away from. Upstream fixes
  will increasingly target Ironwood/v6 code paths, and NU6.2-era paths become legacy upstream.
- **B. Ceiling at NU7, Ironwood as the single live pool.** "Orchard-only" becomes "Orchard-protocol, Ironwood
  pool only". The Orchard *pool* is permanently empty and the code paths stay reachable only as rejections. This matches
  where upstream is maintained, but NU7's economics (25 s blocks, NSM burn/reissuance, fee split) come with it
  unless we change them, and each change is a divergence.

Either way, **NU5, NU6 and NU6.1 must never be the active NU for any block above genesis**, because they select the
`InsecureV1` Orchard circuit. With every NU at height 1 the latest NU wins (`network_upgrade.rs:360-367`),
so this holds by construction, but it needs a test.

### 0.2 Equihash (200,9) is shared with Zcash's ASIC hashrate

PoW is hard-coded to (200,9) with personalization `"ZcashPoW"||n||k`
(`zebra/zebra-chain/src/work/equihash.rs:73-90`, `librustzcash/components/equihash/src/verify.rs:119-127`).
A new chain with Zcash's PoW can be 51%-attacked by a tiny fraction of Zcash's existing hashrate. This is a
launch-security decision, not just a parameter.

### 0.3 Zebra applies Zcash-Testnet-only rules to every custom network

These are hard-coded for any `Network::Testnet(_)`, and custom networks are always that arm:

- **Minimum-difficulty blocks from height 299,188.** After a 450 s gap anyone may mine a block at the PoW limit.
  **[verified]** `zebra-chain/src/parameters/network_upgrade.rs:307-310, 531-552`. Fatal for a production chain.
- **Max-block-time rule not enforced below height 653,606.** `network_upgrade.rs:316`, `network.rs:241-247`.
- Default P2P port 18233 for all custom networks (`network.rs:250-256`). It can be overridden by `listen_addr`.
- `getblockchaininfo.chain = "test"` and `getmininginfo.testnet = true` (`network.rs:100-106`).

So **TCASH cannot ship as a configured testnet.** It needs a real network identity in code.

### 0.4 Transparent cannot be fully removed (unavoidable cases)

1. **Coinbase input.** "Is coinbase" means a transparent bundle with a null-prevout input
   (`zebra-chain/src/transaction.rs:241-243`), and the block height is the BIP34 script in that input
   (`zebra-chain/src/block.rs:78-90`). Every TCASH coinbase keeps exactly one transparent *input* and zero
   transparent outputs. This matches ZIP 213 practice.
2. **Genesis transaction.** Height 0 is always the `Genesis` NU, which has no branch ID, and the block checks
   that every tx's NU matches the block's NU (**[verified]** `zebra-chain/src/block.rs:124-141`). So the genesis
   coinbase must be a pre-v5 tx (v1–v4), i.e. a transparent-style coinbase. Genesis outputs are never added to the
   UTXO set or value pools (`zebra-state/.../zebra_db/block.rs:755-771`, `zebra-chain/src/block.rs:270,352-354`),
   so it mints nothing spendable. We could make it carry zero value.
3. **ZIP 244 sighash** has a transparent component that is digested as empty. That's harmless; it's not a code path to remove.

### 0.5 Lots of protection already exists; the job is restriction, not invention

- Shielded coinbase with an Orchard/Ironwood receiver already works via `getblocktemplate`
  (`zebra-rpc/src/methods/types/transaction.rs:146-297`).
- The anti-minting coinbase check already counts shielded value balance as coinbase output, and from NU6 requires
  `output == subsidy + fees` **[verified]** `zebra-chain/src/parameters/network/subsidy/check.rs:208-279`.
- ZIP 209 non-negative pool checks cover every pool (`zebra-chain/src/value_balance.rs:358-384`).
- Coinbase outputs must decrypt with a zero OVK (ZIP 212/213) (`zebra-consensus/src/transaction/check.rs:468-499`).

---

## 1. Zebra: network parameters

### 1.1 Configurable today (zebrad.toml `[network.testnet_parameters]`)

Builder: `zebra-chain/src/parameters/network/testnet.rs:544-994`. Deserialization: `zebra-network/src/config.rs:625-1112`.
Docs: `book/src/user/custom-testnets.md`.

| Parameter | Where | Notes |
|---|---|---|
| Network name | `testnet.rs:630-662` | ≤ 30 chars, `[A-Za-z0-9_]`, not a reserved name |
| Network magic | `testnet.rs:665-679`, `config.rs:1100-1108` | Must differ from the Mainnet/Testnet/Regtest magics (`constants.rs:36-45`) |
| Genesis hash | `testnet.rs:682-691` | Hash only. The block itself must be supplied (see §1.3) |
| Activation heights | `testnet.rs:695-770` | ≥ 1, non-decreasing, equal heights allowed. Omitted NUs stay inactive. NUs below the lowest set one fall back to its height (`network_upgrade.rs:405-415`) |
| Funding streams | `testnet.rs:784-832` | `funding_streams = []` clears them. Recipients are **transparent only** (`subsidy.rs:170`) |
| Lockbox disbursements | `testnet.rs:931-940` | **Must set `[]` explicitly**, or Zcash Testnet's 10 NU6.1 outputs are inherited |
| Slow start interval | `testnet.rs:773` | Must be ~0 with Blossom at height 1 (`testnet.rs:1009-1029`) |
| Pre-Blossom halving interval | `testnet.rs:911-928` | Post-Blossom is always 2×. Post-NU7 is post-Blossom ×3 (`subsidy.rs:284-292`) |
| PoW limit / `disable_pow` | `testnet.rs:836-852` | |
| NSM seed and reissuance height | `testnet.rs:869-904` | NU7 only |
| Checkpoints | `testnet.rs:943-981` | Default is genesis only |
| Temporary Orchard-disable soft fork height | `testnet.rs:985-994` | Inherited at 4,048,500 and moot if NU6.2 ≤ that (`network.rs:385-390`) |
| Peers / seeders | `zebra-network/src/config.rs:59-70, 285-296` | Zcash seeders are rejected for incompatible nets |
| Ports | `listen_addr`, `rpc.listen_addr` | P2P default is 18233 unless overridden |

The state directory gets a `-{magic}` suffix (`network.rs:292-301`), so it's isolated from Zcash data.

### 1.2 Not configurable: needs code

| Item | Location |
|---|---|
| Address HRPs / Base58 prefixes / coin type | Collapse to `NetworkType::Test` (`zebra-chain/src/primitives/address.rs:184-208`, `network.rs:78-116, 437-450`, `transparent/address.rs:140-252`). See §3 |
| Branch IDs | `network_upgrade.rs:232-248`, shared by all networks |
| Equihash (n,k), solution size | `work/equihash.rs:32-35, 73-90` |
| Target spacing 150/75/25 s, averaging window, damping, adjustment bounds | `network_upgrade.rs:251-296`, `zebra-state/src/service/check/difficulty.rs:25-66` |
| MAX_MONEY (21M), MAX_BLOCK_SUBSIDY (12.5) | `amount.rs:610`, `subsidy/constants.rs:13` |
| Testnet min-difficulty and max-time start heights | §0.3 |
| Default P2P port | `network.rs:250-256` (TODO in source) |
| Protocol version, user agent | `zebra-network/src/constants.rs:406, 500-505`; `zebrad/src/application.rs:182-185` |
| `Network` enum has only `Mainnet` / `Testnet(params)` | `network.rs:65-73`; ~21 match sites in `network.rs`, plus `magic.rs`, `checkpoint/list.rs`, `subsidy.rs`, `difficulty.rs`, zebra-state disk format (`disk_format/transparent.rs:627-660`), zebra-rpc, zebrad |
| End-of-support halt | `zebrad/src/components/sync/end_of_support.rs:52-80`. **Mainnet only**, so it matters only if TCASH gets its own `Network` arm or reuses `Mainnet` |

### 1.3 Genesis

- Only Regtest has embedded genesis bytes (`zebra-chain/src/block/genesis.rs:10-19`). "Zebra cannot currently
  generate genesis blocks" (`custom-testnets.md:169`, **[verified]**).
- A custom net learns the block from a peer (`zebrad/src/components/sync.rs:1287-1300`) or via `submitblock`.
  Genesis goes through the checkpoint verifier against the height-0 hash (`zebra-consensus/src/router.rs:249-251`).
  **UNVERIFIED:** that submitblock-of-genesis works on a fresh custom net.
- We'll need our own genesis generator. The tx constraints are in §0.4.

### 1.4 Checkpoints and validation coverage

- **The checkpoint verifier skips subsidy and fee checks** (`zebra-consensus/src/checkpoint.rs:692-742`). It checks only PoW,
  coinbase height and Merkle root. With Canopy at 1, the mandatory checkpoint is height 0, so full validation runs from
  block 1. **Any future checkpoint list skips the anti-minting checks for the blocks it covers**, so checkpoints must
  only ever be generated from a fully-validated node.

---

## 2. Zebra: Sprout, Sapling and transparent consensus paths

Transactions wrap `zcash_primitives` (`zebra-chain/src/transaction.rs:59`). Parsing accepts every version; rejection
happens in consensus.

### 2.1 Where to restrict (rule placement)

`check_common_consensus_rules` (`zebra-consensus/src/transaction.rs:865-891`) is shared by the block and mempool verifiers.
Blocks re-use mempool-verified txs and re-run **only** `check_block_context_rules` (`transaction.rs:824-842`,
`block/mempool_reuse.rs`). **Any new TCASH rule must live in the common path, or block and mempool validation diverge.**

### 2.2 Map

| Path | Pool | Location | Proposed treatment |
|---|---|---|---|
| Tx version ↔ NU gating | all | `transaction.rs:836-841, 1036-1081, 1123-1180, 1226-1265, 1303-1329` | Reject at consensus: v1–v3 already rejected. v4 is rejected at NU7, else must be rejected. Choose v5 (design A) or v5+v6 / v6-only (design B) |
| Branch ID == current NU | all | `transaction/check.rs:895-915`, `zebra-chain/src/block.rs:124-139` | Keep |
| Parse-time checks (BIP34, coinbase Sapling spends, v4 Sapling balance) | T/Sapling | `zebra-chain/src/transaction.rs:902-1023` | Keep (BIP34 needed); rest becomes unreachable |
| `has_inputs_and_outputs` | T/S/O | `check.rs:130-138` | **New rule nearby:** no transparent outputs ever; no transparent inputs except the coinbase null-prevout |
| Sapling spends/outputs present | Sapling | v5/v6 can carry Sapling at any NU; batch verify `transaction.rs:1436-1501`, `primitives/sapling.rs:234-302` | **Reject at consensus** (new rule) |
| JoinSplits | Sprout | `check.rs:315-361`; Groth16/Ed25519 `transaction.rs:1364-1430` | v5+ has no JoinSplit field, so unreachable once v4 is rejected |
| Orchard flags / cross-address / NU6.3 Orchard freeze / coinbase Orchard empty | Orchard | `check.rs:149-258` | Keep. Design-dependent (§0.1) |
| Coinbase: no JoinSplit, Sapling spend or enableSpends | S/S/O/I | `check.rs:277-309` | Keep |
| Duplicate nullifiers / outpoints within tx | all | `check.rs:382-415` | Keep |
| Coinbase zero-OVK decryptability | S/O/I | `check.rs:468-499`, `block.rs:686` | Keep. 0x01 lead byte grace TODO at `check.rs:465-467` should be impossible for us |
| Coinbase expiry == height | coinbase | `check.rs:506-540`, `block/check.rs:305-326` | Keep |
| Transparent coinbase maturity / shielding requirement | T | `zebra-state/.../check/utxo.rs:195-226`, `transaction.rs:762-772`, `1004-1017` | Unreachable. Note `should_allow_unshielded_coinbase_spends` defaults **true** on Regtest (`testnet.rs:1307-1309`) |
| **Shielded coinbase maturity** | O/I | **none exists** | **UNVERIFIED** whether the spec requires one. Needs a decision (reorg risk) |
| Transparent scripts / sigops | T | `transaction.rs:1335-1361`, `zebra-script/src/lib.rs:219,328,491`, `block.rs:333,718-724` | Unreachable once transparent spends are rejected |
| Lock time | T | `check.rs:71-103`, `transaction.rs:134-152` | Never enforced without transparent inputs (same as Zcash shielded txs). Note only |
| Halo2 + RedPallas batch | O/I | `transaction.rs:1512-1589`, `primitives/halo2.rs:87-120, 312-449` | Keep. Verifying key chosen by NU era; must never select the InsecureV1 key |
| Per-tx value balance and fee | all | `zebra-chain/src/transaction.rs:681-758`, `value_balance.rs:236-248`, `zebra-consensus/src/transaction.rs:1592-1602`, `check/utxo.rs:236-290` | **Keep. Critical** |
| Chain value pools / ZIP 209 | all | `zebra-chain/src/block.rs:280-371`, `value_balance.rs:358-384`, `non_finalized_state/chain.rs:2543-2596`, `zebra_db/chain.rs:249-280` | **Keep. Critical.** Sprout/Sapling/transparent pools stay 0 |
| Coinbase output == subsidy + fees | all | `subsidy/check.rs:208-279`; called `block.rs:733-744`, and from NSM reissuance `zebra-state/src/service/check.rs:432-470` | **Keep. Critical anti-minting check** |
| Funding streams / founders / lockbox | T | `subsidy/check.rs:51-203` | Configure empty. Shielded funding streams don't exist upstream |
| Anchors / nullifier sets / note trees | all | `check/anchors.rs`, `check/nullifier.rs:37,109,174`, `chain.rs:2095-2266`, `zebra_db/shielded.rs` | Keep. Sapling/Sprout trees stay empty |
| UTXO set, transparent address index | T | `zebra_db/transparent.rs:491-900` | Unreachable (empty) |
| History tree (ZIP 221) | Sapling field | `zebra-chain/src/primitives/zcash_history.rs:254-365` | Keep. Commits to the empty Sapling root, which is valid and has no alternative path |
| Block commitment / auth data root | all | `zebra-state/src/service/check.rs:137-224`, `block/commitment.rs:107-150` | Keep. Height-1 case uses `CHAIN_HISTORY_ACTIVATION_RESERVED` (`check.rs:192-196`) |
| ZIP 244 sighash | T component | `zebra-chain/src/primitives/zcash_primitives.rs:25-60, 222-297, 418-470` | Keep |
| Mempool standardness (scripts, dust, OP_RETURN, sigops) | T | `check.rs:749-874`, `zebrad/src/components/mempool/storage.rs:164-381` | Policy only; unreachable |
| ZIP 317 fees | all | `zebra-chain/src/transaction/unmined/zip317.rs:142-175` | Keep |

### 2.3 RPCs

- **getblocktemplate:** builds coinbase with librustzcash `BuildConfig::Coinbase`. A UA `miner_address` → Orchard
  (or Ironwood at NU6.3+), else Sapling, else transparent (`zebra-rpc/src/methods/types/transaction.rs:231-254`).
  **Change needed:** reject non-Orchard/Ironwood miner addresses at config load. Funding-stream outputs are always transparent
  (`:256-271`), so they must stay empty. Zebra can't build pre-Canopy templates (irrelevant for us).
- **Transparent-only, can't return anything useful:** `getaddressbalance`, `getaddresstxids`, `getaddressutxos`,
  `gettxout`, `validateaddress`, `z_converttex`. Wallets and tools may call them, so the plan should decide whether they
  return empty results or an error. **Don't delete them without proving no downstream caller depends on them.**
- **Mixed:** `z_gettreestate` (always reports an empty Sapling tree), `z_validateaddress`, `z_listunifiedreceivers`,
  `getblocksubsidy`, `getrawtransaction`.

---

## 3. librustzcash / orchard / halo2

### 3.1 Address identity is hard-wired to a closed enum

- `NetworkType { Main, Test, Regtest }` is closed (`zcash_protocol/src/consensus.rs:214-224`). `NetworkConstants` is sealed and
  blanket-implemented for every `Parameters` type, matching on `NetworkType` (`:229-538`). A custom `Parameters`
  impl **cannot** override HRPs, Base58 prefixes or coin type.
- zcash_address has its own copy of all HRPs (`zcash_address/src/constants.rs:13-371`) and a sealed `Encoding` trait.
  Unified HRPs come only from `NetworkType` + revision (`kind/unified.rs:609-664`). zcash_keys has a third copy
  (`zcash_keys/src/constants.rs:13-110`, with a test asserting the copies match).
- UA HRPs are bound into F4Jumble padding (≤ 16 bytes, `kind/unified.rs:30,680`), so a TCASH UA can't be re-labelled as a Zcash UA.
- Orchard-only UAs are valid under ZIP 316 (`kind/unified.rs:867-925`).

**Least invasive option (to be confirmed in PLAN.md): a constants-only fork.** Keep `NetworkType` as is and
reinterpret `Main`/`Test`/`Regtest` as TCASH mainnet/testnet/regtest. Change only literal values (coin type, HRPs,
Base58 prefixes, optionally branch IDs) in zcash_protocol, zcash_address and zcash_keys, about 60 lines, and wire it in with
`[patch.crates-io]`. No API change, so every downstream crate compiles unmodified. Adding a `NetworkType::Tcash` variant
instead would break exhaustive matches across ~8 crates plus Zebra, Zallet and Zaino.

The trade-off: any binary that accidentally links *unpatched* zcash_address would silently produce Zcash
addresses. That needs a CI guard (dependency-tree check plus HRP assertion tests).

### 3.2 Branch IDs and replay

- `BranchId` u32 values are hard-coded (`consensus.rs:893-938`). Zebra mirrors them (`network_upgrade.rs:232-245`).
- Orchard/Ironwood txs are already non-replayable across chains: sighash commits to the branch ID, and spends must use
  an anchor from the chain's own tree. Unique branch IDs are still defence in depth and protect hardware wallets, which
  display or verify branch IDs. They require the zcash_protocol fork plus Zebra.

### 3.3 Coin type and key reuse

Same seed + same coin type ⇒ **byte-identical Orchard receivers on Zcash and TCASH**, which links users across chains. A unique
SLIP-44 coin type is a privacy requirement, not cosmetic. The coin type comes only from `NetworkType` (`zcash_keys/src/keys.rs:274-294`,
`pczt/src/common.rs:150,249`).

### 3.4 Per-crate verdict

| Crate | Verdict |
|---|---|
| zcash_protocol, zcash_address, zcash_keys | **Fork (constants only)** in one librustzcash fork |
| zcash_primitives, zcash_transparent, zcash_proofs, pczt, zcash_client_backend, zcash_client_sqlite, zcash_history, zip321 | Upstream source, rebuilt against the patched crates via `[patch]`. A TCASH `Parameters` impl lives in our code. Optional: `zcash_client_backend/src/proto.rs:336-340` chain-name mapping |
| orchard, halo2_proofs, halo2_gadgets, zip32, zcash_note_encryption, sapling-crypto, f4jumble | **Upstream, unmodified.** Orchard's `z.cash:*` domain separators feed precomputed fixed-base tables and the circuit. Changing them means regenerating circuit constants plus a full re-audit, with no security gain. Halo2 has no chain-specific content |
| equihash | Upstream, **or** a one-line personalization fork if we want PoW separation (§0.2) |

Notes:
- zcash_primitives' coinbase builder **can't build an Orchard coinbase at NU6.3+** (`builder.rs:407-411`) and always creates
  an unused Sapling builder for coinbase (`:381-384`).
- zcash_client_backend/sqlite **require Sapling to be "activated"**. Scanning silently does nothing otherwise
  (`zcash_client_sqlite/src/wallet/scanning.rs:619-623`, `wallet.rs:643-647, 2654-2657`). So we keep the Sapling NU
  *active at height 1* and reject Sapling *components* at consensus, rather than leaving Sapling unactivated.

---

## 4. Zallet and Zaino (secondary)

| | Zallet v0.1.0-beta.4 | Zaino 0.10.1 |
|---|---|---|
| Role | Wallet (zcash_client_sqlite) | Indexer / lightwalletd gRPC |
| Talks to node | Embeds zebra-state `ReadStateService` on zebrad's RocksDB (same host) + gRPC indexer + 4 JSON-RPCs | JSON-RPC (default) or embedded zebra-state |
| Zebra crate skew vs 7.2.0 | chain 15 / state 16 / rpc 19 (= Zebra 7.0.0). Same DB format (29). Moderate API churn | chain 12 / state 13 / rpc 16 (= Zebra 6.3.0). **4–5 majors behind**, DB format 28, so direct mode can't read a 7.2.0 DB |
| librustzcash skew | Matches (0.31 / 0.14 / 0.11) | One minor behind on every crate |
| Network model | `NetworkType`: Main / Test (public) / Regtest. **No custom-net support** (`backends/zebra/src/read_state.rs:110-133`) | Mainnet / PubTestnet / Regtest. A custom net can only pose as Regtest (`zaino-state/.../network_adoption.rs:77-91`) |
| Sapling assumptions | Requires the Sapling tree after Sapling activation (`backends/zebra/src/chain.rs:354-394`). Default UA = Orchard + Sapling + P2PKH (`get_address_for_account.rs:138-150`) | **Hard-fails ingest without a Sapling root** (`zaino-chain-store-zainodb/src/store.rs:372-428`) |
| Transparent | `z_shieldcoinbase`, transparent import/export, privacy policies, zcashd migration: unreachable or irrelevant | Transparent gRPC calls and indexes: return empty |
| Maturity | Beta. Every release breaking. Zaino backend just removed | Pre-1.0, mid-restructure |
| Verdict | **Fork.** Small–medium: network plumbing, Orchard-only default receivers, dep bump to our Zebra fork | **Fork, larger.** 4–5 major Zebra bumps, network variant, chain name |

Both confirm the §3.4 decision: **keep an empty Sapling tree and root per block** rather than removing Sapling storage.
The compact-block and gRPC formats work unchanged for Orchard-only (empty Sapling/transparent fields).

Recommendation: defer both until the node runs on a private testnet. Zaino's version skew means waiting for upstream
to catch up to Zebra 7.x may be cheaper than doing the bump ourselves.

---

## 5. What's configurable vs. what needs a fork

| Need | Config only? | Where |
|---|---|---|
| Magic, name, peers, ports, isolated datadir | Yes (for a testnet) | zebrad.toml |
| Genesis hash | Yes; the block needs our own generator | zebrad.toml + tool |
| NU heights all at 1, no funding streams or lockbox | Yes | zebrad.toml |
| Production network identity (no Testnet-only rules, own default port, `chain` name, protocol version, user agent) | **No** | zebra-chain/network/rpc/zebrad |
| HRPs, Base58 prefixes, coin type, branch IDs | **No** | librustzcash fork + zebra-chain |
| Orchard-only consensus (reject Sapling and transparent components) | **No** | zebra-consensus |
| Orchard/Ironwood-only miner address | **No** | zebra-rpc |
| Emission / block time beyond halving interval | **No** | zebra-chain subsidy |
| Distinct PoW | **No** | zebra-chain + equihash |

**Repos to fork:** zebra (substantial), librustzcash (constants only), Zallet and Zaino (later).
**Stay upstream:** orchard, halo2, sapling-crypto, zip32, zcash_note_encryption, and (unless we change PoW) equihash.

---

## 6. Risk list (ranked)

1. **Silent minting via the coinbase/value-balance path.** Defences are `miner_fees_are_valid` (`subsidy/check.rs:208-279`)
   and ZIP 209 pool checks. Specific hazards:
   - (a) a checkpoint list above genesis bypasses subsidy checks;
   - (b) rules added outside `check_common_consensus_rules` skip the mempool-reuse path;
   - (c) the NSM reissuance path moves the check into zebra-state, with an `expect` that assumes NU7 (`non_finalized_state.rs:940-947`);
   - (d) any emission change touches `subsidy.rs` functions used by that check.
2. **Unsound Orchard circuit.** NU5–NU6.1 select `InsecureV1`. It must never be the active NU above genesis; test it.
3. **51% attack from shared Equihash (200,9) hashrate** (§0.2).
4. **Testnet min-difficulty rule** from height 299,188 and no max-time rule below 653,606 (§0.3). Must be forked out for production.
5. **Address/key confusion.** Without the librustzcash fork, TCASH addresses are literally Zcash testnet addresses
   (`utest…`, coin type 1). With the constants-only fork, an unpatched dependency would encode Zcash HRPs. Same coin type ⇒
   cross-chain receiver linkability.
6. **Shielded coinbase maturity:** no rule exists. Deep reorgs could orphan spends of coinbase notes. UNVERIFIED whether
   the spec requires one; needs a decision.
7. **Genesis tooling:** none upstream. The genesis tx must be a pre-v5 transparent-style coinbase (§0.4).
8. **Upstream velocity:** Zebra ships consensus changes every few weeks (7.0 → 7.2 in six weeks, NU7 just activated).
   Every divergence costs us on each merge. Keep the diff small and well-documented.
9. **Downstream skew:** Zaino is 4–5 Zebra majors behind; Zallet is beta. Wallet UX at launch depends on them.
10. **Toolchain:** no Rust toolchain on this machine yet (`cargo`/`rustc` not found). Needed before Phase 3.
