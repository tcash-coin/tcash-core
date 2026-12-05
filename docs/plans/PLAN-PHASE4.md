# TCASH Phase 4 Plan: Zallet and Zaino forks

Status: **draft for approval.** Recon is read-only. No code or files in any repository were changed.
Inputs: [PLAN.md](PLAN.md) (§1 decisions, §2 monorepo, §3.0 Phase PQ, §3.1 Phase 6, §7 audit tiers),
[RECON.md](RECON.md) §4, [CHANGES.md](CHANGES.md) (L2, L6, Z2, Z5, Z8, Z9, Z11, Z12, Z13), [PINS.md](PINS.md).

`file:line` references are relative to `upstream/wallet` (Zallet v0.1.0-beta.4, `7b06224`) and
`upstream/zaino` (Zaino 0.10.1, `3244a74`), or to the TCASH `zebra/` and `librustzcash/` trees where stated.
**[verified]** means I read the code myself. **UNVERIFIED** means inferred and not yet checked by building or running.
**[FUNDS]** marks changes that affect user funds (key derivation, addresses, transaction building, note
selection, balances, or the data a wallet scans). They go to PLAN §7 audit tier 3.

---

## 0. Findings that change the picture

1. **Zallet will refuse to start against a TCASH zebrad, as built.** Its consensus-compatibility check
   (`zallet-core/src/components/chain.rs:347-460`) expects every Zcash upgrade from Overwinter to NU7, under Zcash
   branch IDs (`network.rs:23-35`), to be reported by `getblockchaininfo.upgrades`. On TCASH, zebrad reports only NU7,
   under `7b5aa02f` (P11, Z9). Every other upgrade therefore shows as "expected at height 1, not reported by the node",
   so the check returns `Diverged` and Zallet stops. **[verified by reading]** The check must become chain-aware
   (ZL3). It must not be disabled.
2. **Zaino adopts the regtest schedule from the same report, keyed by Zcash branch IDs**
   (`zaino-state/src/chain_index/network_adoption.rs:77-91, 140-161`). Against a TCASH node it would build a *Zcash*
   Regtest network. It also has no TCASH network kind at all (`zaino-common/src/config/network.rs:16-27`). ZN2 fixes both.
3. **Zallet's librustzcash pins already match TCASH's**: same major and minor versions on all of them (§2). Its Zebra
   crates are one release behind (Zebra 7.0, against TCASH's 7.2). Upstream already has a 7.0→7.1 bump branch that
   needed **no source changes** (`origin/deps/zebra-7.1-and-zcash-patch-releases`, commit `4038071`). So Zallet is a
   small fork.
4. **Zaino is the large item.** It is 4 Zebra majors behind (zebra-chain 12, state 13, rpc 16, i.e. Zebra 6.3) and one
   breaking minor behind on every librustzcash crate and on orchard. No upstream branch targets Zebra 7.x yet. The
   newest is `origin/chore/zebra-update` (zebra-chain 13, 2026-10-07).
5. **Ironwood is already supported in both projects.** Zaino 0.10.1 indexes Ironwood trees, subtrees and actions
   (`zaino-convert-zebra/src/lib.rs:147,219-230`, `zaino-source-zebra-readstate/src/adapter.rs:327,708-741`).
   Its lightwalletd protos are **byte-identical** to TCASH librustzcash's
   (`zaino-proto/lightwallet-protocol/walletrpc/*.proto` vs `librustzcash/zcash_client_backend/proto/*.proto`,
   including `ironwoodActions = 9`) **[verified: diff empty]**. Zallet reads Ironwood trees and subtrees
   (`backends/zebra/src/chain/reader.rs:222,343`). Ironwood shares the Orchard receiver
   (`librustzcash/zcash_keys/src/address.rs:847`), so an "Ironwood address" is a UA with an Orchard receiver.
6. **Sapling "hard-fail" from RECON §4 does not occur.** Zaino requires a Sapling root from Sapling activation onwards
   (`zaino-chain-store-zainodb/src/store.rs:372-428`), and Zallet does the same (`backends/zebra/src/chain.rs:354-362`).
   TCASH keeps Sapling *activated* at height 1 with an empty tree (RECON §3.4, Z5), so the roots exist. This needs a
   test only (ZL6, ZN4). **UNVERIFIED:** that Zebra's `z_gettreestate` on TCASH emits the `sapling` object (empty)
   rather than omitting it. Zaino's JSON-RPC path parses it at `zaino-source-zebra-rpc/src/parse.rs:278,816`.
7. **Transparent is reachable, so not dead code.** P6 makes transparent coinbase spendable only into a shielded pool.
   That makes Zallet's `z_shieldcoinbase` the normal path for miners who use transparent coinbase. RECON §4 called it
   "unreachable". That is corrected here.
8. **Zallet needs zebrad's `indexer` feature, which TCASH release builds don't include.** Zallet always runs
   co-located: it opens zebrad's RocksDB as a read-only secondary and follows the tip over zebrad's indexer gRPC
   (`backends/zebra/src/read_state.rs:1-12, 160-219`). Zaino's `Direct` backend needs the same
   (`zaino-state/src/chain_index/validator_source.rs:1181`). In TCASH `zebra/zebrad/Cargo.toml:72,81`, `indexer` is
   not in `default-release-binaries` (Z14, Q6).
9. **Sapling-only RPCs and Sapling receivers are footguns, not consensus risks.**
   - Zallet's default UA includes a Sapling receiver (`get_address_for_account.rs:137-150`).
   - `z_importkey` and `z_importviewingkey` are Sapling-only (`import_key.rs:32`, `import_viewing_key.rs:33`).
   - A Sapling recipient yields a transaction that Z5 rejects at broadcast. The selected notes then stay locked
     until the transaction expires.

   ZL4 refuses all of these up front.

---

## 1. Recon

### 1.1 Zallet (zcash/wallet v0.1.0-beta.4)

**Architecture.** There are two Cargo workspaces (split per zcash/zallet#540):

- The root workspace holds `zallet-core` (wallet logic, JSON-RPC server, keystore with age encryption, sync,
  `zcash_client_sqlite` DB), `zallet` (a launcher) and `tools/`.
- `backends/zebra` is a **separate workspace with its own lockfile**. It builds the `zallet-zebra` binary
  (`backends/zebra/src/main.rs`), which links zebra-state, and it is the only backend. The Zaino backend was removed
  upstream.

The `Chain`/`ChainView` traits (`zallet-core/src/components/chain.rs:140-190, 618-740`) are the backend boundary.

**How it talks to Zebra** **[verified]**:

| Channel | What | Where |
|---|---|---|
| zebra-state `ReadStateService` on zebrad's RocksDB (read-only secondary) | Tip, blocks, headers, Sapling, Orchard and Ironwood trees and subtrees, transactions, UTXO and spend lookups (`indexer` feature) | `backends/zebra/src/read_state.rs:160-219`, `chain/reader.rs:134-390` |
| zebrad **indexer gRPC** (non-finalized tip syncer, `zebra_rpc::sync::init_read_state_with_syncer`) | Follows the non-finalized chain | `read_state.rs:209-213`; default `127.0.0.1:8230` at `config.rs:935` |
| JSON-RPC | `getblockchaininfo` (consensus check), `sendrawtransaction`, `getrawmempool`, `getrawtransaction` | `backends/zebra/src/chain/rpc.rs:105-142`, `chain.rs:154-174` |

Zallet must use **the same zebra-state code and DB format** as the zebrad it reads (format 29 in both
`zebra/zebra-state/src/constants.rs:37` and Zallet's zebra-state 16). It checks the format on open
(`read_state.rs:191-207`).

**Zcash-specific assumptions** **[verified]**:

| Item | Location | Breaks on TCASH? |
|---|---|---|
| `Network` = `Consensus(consensus::Network)` (Zcash Main/Test only) or `RegTest(LocalNetwork)` (`network_type` always `Regtest`) | `zallet-core/src/network.rs:10-16, 39-88`; `librustzcash/components/zcash_protocol/src/consensus.rs:738-743`, `local_consensus.rs:59-62` | **Yes.** It can't represent TCASH. There is no TCASH regtest `Parameters` type in librustzcash (only `TcashMainNetwork` and `TcashTestNetwork`, `consensus.rs:682-726`), so L7 adds one |
| `NETWORK_UPGRADES` = Zcash branch IDs Overwinter…Nu7 | `network.rs:23-35` | **Yes** (finding 1) |
| Config/DB network strings `main`/`test`/`regtest` | `network.rs:176-196`; persisted in `ext_zallet_db_wallet_metadata.network_type` (`database/ext/migrations/initial_setup.rs:35-49`), checked on open (`database.rs:225-241`) | Needs `tcash`/`tcashtest`/`tcashregtest`. The mismatch check is a useful Zcash↔TCASH guard; keep it |
| Default network `Main` | `config.rs:354-360` | TCASH default per P12 |
| `regtest_nuparams` (Zcash branch-ID:height) | `config.rs:344-352`, `network.rs:116-140` | TCASH Regtest has a fixed schedule (Z2). Reject the setting on TCASH |
| Zebra network mapping (Main/Test/Regtest only) | `backends/zebra/src/read_state.rs:110-133` | **Yes.** Needs `Network::new_tcash(kind)` (`zebra/zebra-chain/src/parameters/network.rs:261-279`) |
| Regtest-only behaviour: `stop`, `help` filter, `require_backup` default, `generate-account-and-miner-address` | `methods/stop.rs:20`, `methods/help.rs:27`, `config.rs:190-194`, `commands/regtest/generate_account_and_miner_address.rs:24` | Must include TCASH Regtest |
| Default UA receivers Orchard + **Sapling** + P2PKH; `"sapling"` accepted | `methods/get_address_for_account.rs:97-150` | **[FUNDS]** Sapling receiver is useless on TCASH |
| Sapling spend policy and pool limits | `json_rpc/payments.rs:183-195, 248-298, 638-660` | Sapling recipient → tx rejected by Z5 → notes locked until expiry |
| Sapling-only `z_importkey` / `z_importviewingkey`; Sapling export arms | `methods/import_key.rs:32-56`, `import_viewing_key.rs:33-68`, `export_key.rs`, `z_export_viewing_key.rs` | Disable on TCASH |
| Sapling tree required after Sapling activation | `backends/zebra/src/chain.rs:354-362`; `zallet-core/src/components/chain.rs:560-616` | OK (finding 6) |
| zcashd migration (`migrate-zcashd-wallet`, `migrate-zcash-conf`, ports 8234 etc.) | `commands/migrate_zcashd_wallet.rs:176,234,288,1650`; `commands/migrate_zcash_conf.rs:518,542`; feature `zcashd-import` (`zallet-core/Cargo.toml`) pulls crates.io `zewif-zcashd` (depends on zcash_* crates) | No TCASH zcashd exists. Compile it out |
| Ports | indexer gRPC `127.0.0.1:8230` (`config.rs:935`); RPC bind example `28232` (`config.rs:756`) | Collide with Zcash services on the same host |
| Branding | `-zcash = Zcash` etc. in `zallet-core/i18n/en-US/zallet_core.ftl:13-16`; "Any Zcash shielded address" (`z_shieldcoinbase.rs:121`) | Cosmetic |
| Branch ID for signing | Comes from `BranchId::for_height(params, h)`, which is chain-aware since L6 (`consensus.rs:1098-1108`) | OK once `network_type()` is a TCASH type |
| Coin type | From `NetworkType` (L2): 1034 for TCASH Mainnet, 1 for TCASH Testnet/Regtest | OK |
| Tests use `MAIN_NETWORK` / `TEST_NETWORK` | e.g. `unified_encoding.rs:65-156`, `z_export_viewing_key.rs:170-318`, `payments.rs:1546,1964` | Keep; they run under the test-only `zcash-networks` feature |

### 1.2 Zaino (zingolabs/zaino 0.10.1)

**Architecture.** One workspace of 26 crates (~96k lines). It is mid-restructure into ports and adapters:

- `zaino-source*`: chain sources.
- `zaino-chain-store-zainodb`: LMDB finalized index.
- `zaino-chain-head*`, `zaino-mempool*`: non-finalized state and mempool.
- `zaino-state`: indexer services.
- `zaino-serve`: the gRPC lightwalletd `CompactTxStreamer` and a zcashd-compatible JSON-RPC.
- `zainod`: the binary.
- `live-tests/`: a separate workspace on a k8s `ztest` harness. It is not reusable for TCASH.

**How it talks to Zebra** **[verified]**:

| Backend (`zainod/src/config.rs:37-45`) | Channel | Where |
|---|---|---|
| `Direct` (ReadState) | `zebra_state::init_read_only` on zebrad's RocksDB plus the indexer-gRPC syncer (`init_read_state_with_syncer`) | `zaino-source-zebra-readstate/src/adapter.rs:117-122`; `zaino-state/src/chain_index/validator_source.rs:1181` |
| JSON-RPC | `getblock`, `getblockheader`, `getblockcount`, `getbestblockhash`, `getblockchaininfo`, `getinfo`, `z_gettreestate`, `z_getsubtreesbyindex`, `getrawtransaction`, `getrawmempool`, `sendrawtransaction`, `gettxout`, `getaddress{balance,txids,utxos,deltas}`, `getspentinfo`, `getblockdeltas`, `getpeerinfo`, `getmininginfo`, `getnetworksolps`, `getdifficulty`, `getchaintips`, `getblocksubsidy` | `zaino-source-zebra-rpc/src/{adapter,parse}.rs`, `zaino-rpc/src/*` |

**Zcash-specific assumptions** **[verified]**:

| Item | Location | Breaks on TCASH? |
|---|---|---|
| Config `Network` = Mainnet / PubTestnet / Regtest | `zaino-common/src/config/network.rs:16-37`; `From<zebra Network>` `:190-203`; `wait_on_server_sync` `:180-186` | **Yes**: no TCASH kind; compile break on `Network::Tcash` |
| Schedule adoption by Zcash branch IDs; Mainnet/PubTestnet verify against compiled params; Regtest builds a Zcash Regtest | `network_adoption.rs:46-91, 102-161`; `network_adoption/zebra_bridge.rs:23-27` | **Yes** (finding 2) |
| Store directories per `NetworkKind` (`mainnet`/`testnet`/`regtest`; legacy `live`/`test`/`local`) | `zaino-chain-store-zainodb/src/store.rs:273-279, 976-993` | Compile break on new `NetworkKind`s; needs distinct TCASH dirs |
| `GetLightdInfo`: Sapling branch ID `0x76b809bb` hard-coded to find `saplingActivationHeight`, falling back to 1 | `zaino-state/src/indexer/node_backed_indexer.rs:2135-2141` | Gives 1 on TCASH **by accident** (P11 omits Sapling). Make it explicit |
| `GetLightdInfo.chainName` = validator `chain`; `consensusBranchId` = `consensus.chaintip` | `node_backed_indexer.rs:2143-2160` | OK: `tcash*` and `7b5aa02f` pass through; `zcash_client_backend` maps the names (`proto.rs:336-343`, L2) |
| Default config: network `PubTestnet`, gRPC `127.0.0.1:8137`, validator JSON-RPC `18232`, indexer gRPC `18230` | `zainod/src/config.rs:361-386` | Wrong network and ports for TCASH |
| Transparent address parsing is network-blind | `zaino-primitives/src/types/transparent_address.rs:61-90` | A Zcash t-addr on TCASH gives silently empty results |
| `z_validateaddress` Sapling arm | `zaino-address/src/classify.rs:55-62`, `sapling.rs` | Should report invalid on TCASH |
| Sapling root required after activation | `store.rs:372-428` | OK (finding 6) |
| `vendor: "ZingoLabs ZainoD"`, donation address (must be the node's network) | `node_backed_indexer.rs:2156,2167-2172` | Cosmetic / config |
| Inverted comparison in an error message (`height > sapling_activation_height` labelled "below") | `node_backed_indexer.rs:1433,1459` | Upstream bug; message only. Report upstream; don't diverge |

---

## 2. Version compatibility

| Crate | TCASH tree | Zallet beta.4 | Zaino 0.10.1 (locked) |
|---|---|---|---|
| zebra-chain / -state / -rpc | 16.1 / 18 / 21 (`zebra/*/Cargo.toml`) | 15 / 16 / 19 (Zebra 7.0) | 12 / 13 / 16 (Zebra 6.3) |
| zcash_primitives / _proofs | 0.31.1 / 0.31 | 0.31.0 / 0.31 ✔ | 0.30.1 ✘ |
| zcash_protocol / _address / _keys / _transparent | 0.11 / 0.14 / 0.17 / 0.11.1 | 0.11 / 0.14 / 0.17 / 0.11.0 ✔ | 0.10.6 / 0.13 / 0.16.1 / 0.10 ✘ |
| zcash_client_backend / _sqlite / pczt / zip321 / zcash_pool_migration | 0.25 / 0.23 / 0.10 / 0.10 / 0.2 | same ✔ | not used |
| equihash / zcash_encoding | 0.3.1 / 0.5.1 | 0.3.0 / 0.5.0 ✔ (semver-compatible) | n/a |
| orchard / sapling-crypto / incrementalmerkletree | 0.16 / 0.9 / 0.9 (Zebra lock) | 0.16 / 0.9 / 0.9 ✔ | 0.15.3 / 0.7 / 0.8 ✘ |
| Toolchain | 1.100.0 (`zebra/rust-toolchain.toml`) | 1.95.0 | 1.96.0 |

**Can they build against the in-repo trees as path dependencies, as Zebra does?**

- **librustzcash.** Zallet can do it today: `[patch.crates-io]` path entries work because versions are
  semver-compatible. The list must be longer than Zebra's 10 crates: add `pczt`, `zip321`, `zcash_client_backend`,
  `zcash_client_sqlite`, `zcash_pool_migration` and `f4jumble`. It goes in **both** the root and the `backends/zebra`
  manifests. Zaino must first move to the 0.31 line (ZN0). A `[patch]` can't cross a semver-breaking boundary.
- **Zebra.** `[patch]` can't cross 15→16 or 12→16, so the `zebra-*` dependencies become direct `path =` dependencies
  into `../../zebra/…` (for Zallet's backend) or `../zebra/…` (for Zaino). For Zallet this means first taking Zebra
  7.1→7.2 (upstream needed no code for 7.0→7.1), then the TCASH API breaks:
  - new `Network::Tcash` and `NetworkKind::Tcash*`;
  - `From<NetworkType> for NetworkKind` is now `TryFrom` (L2);
  - `tex_address_prefix` and `default_miner_address` return `Option` (Z2);
  - network-aware sighash APIs (Z12).

  The compiler enumerates every site, as in Z2.
- **Third-party crates.io crates that depend on zcash_\*.** These get patched too and may not compile against the new
  `NetworkType` variants. The known one is `zewif-zcashd` (feature `zcashd-import`); ZL7 compiles it out.
  `zcash_script` 0.6 has no librustzcash dependency.
- **Lock-step.** Because Zallet and Zaino link zebra-state and read zebrad's DB, **zebrad, Zallet and Zaino must be
  released from the same monorepo commit**. Any Zebra subtree sync becomes a three-project sync.
- **Toolchain.** I'll build all four with Zebra's 1.100.0 (the monorepo's newest). **UNVERIFIED:** Zallet's and
  Zaino's lints (`#![deny(warnings)]` in `backends/zebra/src/main.rs:8`) may fire on the newer compiler. If they do,
  S4 records it and the fix is a separate commit.

---

## 3. Fork plan

### 3.1 Import (same method as M0)

- `wallet/` ← `zcash/wallet` and `zaino/` ← `zingolabs/zaino`, each with `git subtree add` (full history, not squashed),
  and the tree hash verified against the tag. Recorded in PINS.md and CHANGES.md "Imports".
- **Tag choice (Q1):** Zallet `v0.1.0-beta.4` (latest). For Zaino, `0.10.2` exists (2026-10-11, 119 commits and
  +15k lines over 0.10.1, with the same Zebra and librustzcash pins). The §1 line refs are against 0.10.1. If we
  import 0.10.2, I re-run this recon's greps on it before ZN changes begin.
- Upstream syncs follow PLAN §2.3: `sync/wallet-<tag>` and `sync/zaino-<tag>`, releases only, merged, not rebased.

### 3.2 Change list (ordered)

Same rules as PLAN §3: one change per commit, tests in the same commit, the suite green at every commit, and a
CHANGES.md row per change. Zcash behaviour stays unchanged under the test-only `zcash-networks` feature (P3 pattern).

**Phase 4a: bases and plumbing**

| Id | Crate | Change | Tests |
|---|---|---|---|
| S4 | all | Build and test **unmodified** Zallet (both workspaces) and Zaino with their own toolchains, then with 1.100.0, and record the baselines and flaky tests (like S0) | Baseline files under `baseline/` |
| M4 | monorepo | Subtree-import `wallet/` and `zaino/` (§3.1). No changes | Tree-hash check |
| L7 | zcash_protocol | **[FUNDS]** Add `TcashRegtestNetwork` (`Parameters`: every NU at height 1, `NetworkType::TcashRegtest`), plus an enum `TcashNetwork {Main, Test, Regtest}` implementing `Parameters`, so Zallet, Zaino and the Phase 6 SDK share one definition instead of hand-rolling it | `network_type`, all NUs at 1, `BranchId::for_height = TcashNu7` for h ≥ 1, coin types; Zcash unchanged |
| Z14 | zebrad | Q6: add `indexer` to TCASH release features, and give `indexer_listen_addr` a documented TCASH default (Q7). Zebra stays off by default if Q6 = (b) | Config round trip; a release-feature build exposes the indexer gRPC |
| ZL0 | wallet (both workspaces) | Zebra crates → 7.2 from crates.io (upstream-equivalent; no TCASH changes) | Suite equals the S4 baseline |
| ZL1 | wallet | Path deps: `[patch.crates-io]` for every librustzcash crate in both graphs; `zebra-*` → `path`. Forced compile fixes only: new `NetworkType`/`NetworkKind` arms **fail closed** ("TCASH network not supported yet"), as L2 did in Zebra. Extend `tools/check-librustzcash-from-repo.sh` (and add a Zebra-from-repo check) to cover `wallet/` and `zaino/` | Suite equals the baseline; guard passes, and fails without the patch |
| ZN0 | zaino | **Upstream catch-up** (Q2): Zebra 6.3 → 7.2 crates and librustzcash 0.30 → 0.31 line, orchard 0.16, sapling-crypto 0.9, incrementalmerkletree 0.9, from crates.io. No TCASH changes. If a ZainoDB on-disk type changes, it goes through Zaino's migration framework (`zaino-chain-store-zainodb/src/store/migrations.rs`) | Zaino suite equals the S4 baseline (minus documented API-only test rewrites); Zcash Regtest smoke with Zebra 7.2 in both backends |
| ZN1 | zaino | Path deps plus fail-closed compile fixes (as ZL1) | As ZL1 |

**Phase 4b: Zallet on TCASH**

| Id | Crate | Change | Tests |
|---|---|---|---|
| ZL2 | zallet-core | Network identity: `Network::Tcash(TcashNetwork)` (L7); config/DB strings `tcash`/`tcashtest`/`tcashregtest` (matching `chain` names, §1.3); `regtest_nuparams` rejected on TCASH; `network_to_zebra` → `Network::new_tcash`; regtest gating (`stop`, `help`, `require_backup`, miner-address command) includes TCASH Regtest; TCASH Mainnet default plus a "not launched" stop (P12) | Config parse and round trip; **a Zcash wallet DB refuses to open as TCASH and vice versa** (`database.rs:225-241`); mapping for each kind; regtest-only RPCs gated |
| ZL3 | zallet-core | Chain-aware consensus check: on TCASH, `NETWORK_UPGRADES` is `[TcashNu7]`; on Zcash, unchanged. The check stays mandatory | A TCASH zebrad report (P11) is compatible; a Zcash zebrad report against a TCASH wallet → `Diverged`; a report with Zcash's NU7 ID on TCASH → `Diverged`; Zcash fixtures unchanged |
| ZL4 | zallet-core | **[FUNDS]** Receiver and recipient policy on TCASH: default UA = Orchard (used for Ironwood) + P2PKH (Q5); the `"sapling"` receiver type is refused; `z_sendmany`/`z_shieldcoinbase` refuse Sapling and Sapling-only-UA recipients and sources **before proposal**, so no notes are locked; `z_importkey`/`z_importviewingkey` (Sapling-only) return "not supported on TCASH"; one `tcash_receiver_policy(params)` function holds this (§5) | UA has only the Orchard and P2PKH typecodes and the `tcu…`/`tcutest…`/`tcuregtest…` HRP; Sapling and Zcash recipients → `InvalidParameter` with no wallet DB change; same seed → different receivers from Zcash (coin type 1034 vs 133); import refusals |
| ZL5 | zallet-core | **[FUNDS]** Pool routing, test-first: every TCASH proposal puts shielded outputs and change in **Ironwood**, never Orchard (I6 would reject) or Sapling (I4). If a test fails, the fix goes in librustzcash (an L change), not Zallet. Covers `all_shielded_pools` and the privacy-policy crossings (`payments.rs:638-700`) and the ZIP 317 fee | Proposal and tx inspection for Ironwood→Ironwood, transparent→Ironwood, Ironwood→transparent, `z_shieldcoinbase`; empty Sapling/Orchard bundles; fee matches ZIP 317 |
| ZL6 | zallet-zebra | Trees and scanning on TCASH: Sapling present and empty, Orchard empty, Ironwood live. Expected to need tests only | `tree_state_as_of` and subtree reads on a TCASH Regtest chain; a missing tree is still an error |
| ZL7 | zallet | TCASH-only release: Zcash networks behind `zcash-networks` (test-only, as Z11); `zcashd-import`/`migrate-*` compiled out of TCASH builds (Q9); binary and datadir names (Q8); default ports (Q7); i18n `-zcash`/"ZEC" → TCASH terms | Release build refuses Zcash networks; `--help` and `help` RPC text snapshots |

**Phase 4c: Zaino on TCASH**

| Id | Crate | Change | Tests |
|---|---|---|---|
| ZN2 | zaino-common, zaino-state, zaino-chain-store-zainodb, zainod | Network identity: `Network::{TcashMainnet, TcashTestnet, TcashRegtest}` (config strings matching §1.3); `From<zebra Network>` arm; **adoption on TCASH uses the compiled `Network::new_tcash(kind)` and verifies the P11 report against it, regtest included** (fixed schedule, no adoption); distinct store directories; TCASH zainod defaults (network per P12, validator ports 8532/18532/18543, Q7 ports) | Adoption is accepted for a TCASH report and refused for a Zcash report; store directories distinct across all six kinds; config round trip |
| ZN3 | zaino-state | `GetLightdInfo` on TCASH: `saplingActivationHeight` explicit (TCASH → 1; it is the wallet-birthday floor for light clients); `chainName` `tcash*`; `consensusBranchId` `7b5aa02f`; `upgradeName` NU7; donation address must be a TCASH UA (refused at config load otherwise); vendor string | Snapshot per TCASH network; `zcash_client_backend` `LightdInfo::chain_name()` maps it to the right `NetworkType` |
| ZN4 | zaino-state, zaino-serve | **[FUNDS]** Light-client data correctness, test-first: compact blocks carry Ironwood actions in `ironwoodActions` (and nothing in `actions`/`outputs`); `GetTreeState` returns empty Sapling and Orchard trees plus Ironwood; `GetSubtreeRoots(IRONWOOD)`; `GetBlockRange` `poolTypes` filtering; mempool stream. Both backends | A Rust light client (librustzcash) syncs from Zaino and finds every note Zallet finds for the same seed; tree roots equal zebrad's `z_gettreestate` |
| ZN5 | zaino-primitives, zaino-address, zaino-serve | Address handling: transparent RPC/gRPC address arguments must be for the served network (Q10); `z_validateaddress` reports Sapling as invalid on TCASH; `T1…`/`Tm…` addresses work in `GetTaddress*`, `GetAddressUtxos` and the JSON-RPC address calls | Each TCASH address kind accepted; Zcash `t1…`, `zs…` and `u1…` rejected on TCASH; Zcash fixtures unchanged |
| ZN6 | zainod | TCASH-only release (as ZL7): Zcash networks test-only; binary and datadir names (Q8); metrics prefix unchanged | Release build refuses Zcash networks |

**Phase 4d: integration**

| Id | Change | Tests |
|---|---|---|
| E2E4 | Automated end-to-end suites (§4) driving real `zebrad` + `zallet-zebra` + `zainod` binaries on TCASH Regtest, plus a manual-trigger CI job (P8 workflow) | §4 |

Size: **20 changes**. That is S4, M4, L7 and Z14; ZL0–ZL7 (8); ZN0–ZN6 (7); and E2E4. Thirteen change TCASH behaviour (L7, Z14, ZL2–ZL7, ZN2–ZN6, with ZL5, ZL6 and ZN4 expected to be mostly tests); the rest are imports, bumps and plumbing. ZL4, ZL5 and ZN4 are **[FUNDS]**, and L7 is **[FUNDS]** because it selects the branch ID and coin type
that wallets sign and derive with. None of them is consensus ([MINT]) code.

---

## 4. Test plan

**Harness.** Upstream Zallet has CLI-level acceptance tests only (`backends/zebra/tests/acceptance.rs`). Zaino's live
tests use a k8s harness (`live-tests/`). So E2E4 builds its own harness, modelled on `zebrad/tests/integration/tcash_e2e.rs`:

- one TCASH Regtest `zebrad` built with `indexer`, mining with `generate`;
- one or two `zallet-zebra` instances;
- one `zainod` per backend mode;
- a Rust light-client driver built on `zcash_client_backend` + `zcash_client_sqlite` (TCASH librustzcash,
  `TcashNetwork::Regtest`) talking gRPC to Zaino.

| Stage | Scenario | Pass criteria |
|---|---|---|
| Regtest, Zallet | Mnemonic → `generate-account-and-miner-address` → zebrad `miner_address`; mine 101+ blocks with Ironwood coinbase, then with transparent coinbase (separate runs) | Balances match the subsidy (2.08333333 TCASH per block, D2); coinbase note visible in Ironwood |
| | `z_shieldcoinbase` transparent coinbase → Ironwood (P6); spending immature or unshielded coinbase to transparent is refused by the node | Tx mined; pools: transparent −x, Ironwood +x−fee |
| | `z_sendmany` Ironwood → Ironwood (same wallet, then a second Zallet), Ironwood → `Tm…`, `Tm…` → Ironwood; memos | Receiver sees note and memo; `z_getbalances` and `listunspent` agree; ZIP 317 fee |
| | Negative: Sapling recipient, Zcash `u1…`/`t1…` recipient, Zallet against a Zcash zebrad, a Zcash wallet DB | Refused before any note is locked; startup refused |
| | Restart; wipe the wallet DB and restore from seed; mine past a short reorg (two zebrads, partition and heal, as in PLAN §6) | Same balances and notes after restore; reorged tx re-mined or returned to pending |
| Regtest, Zaino (×2 backends) | Light client syncs from genesis via `GetBlockRange`/`GetTreeState`/`GetSubtreeRoots`; receives Ironwood and transparent; sends both ways via `SendTransaction` | **Cross-check:** the same seed in the light client and in Zallet yields identical notes, nullifiers and balances at every height |
| lightwalletd gRPC conformance | Every `CompactTxStreamer` method that `zcash_client_backend` 0.25 and Zashi-class SDKs call: `GetLightdInfo`, `GetLatestBlock`, `GetBlock(Range)`, `GetBlockNullifiers`, `GetTreeState`, `GetLatestTreeState`, `GetSubtreeRoots`, `GetTransaction`, `SendTransaction`, `GetTaddressTxids`/`GetTaddressTransactions`, `GetTaddressBalance(Stream)`, `GetAddressUtxos(Stream)`, `GetMempoolTx`, `GetMempoolStream` | Golden responses for TCASH; a CI check that Zaino's protos stay byte-identical to `librustzcash/zcash_client_backend/proto` |
| TCASH Testnet (private multi-node, then public) | Long-running zebrad + Zallet (faucet backend) + Zaino behind TLS; light client and Zallet transacting continuously across reorgs and restarts | No balance divergence between Zallet, light client and node over ≥ 1 week; Zaino index survives restarts |

**How this sets up Phase 6 (mobile).** A Zashi-class wallet runs the same Rust `zcash_client_backend`/`sqlite` code
through an FFI layer (`zcash-light-client-ffi` / the Android SDK's Rust backend). It talks only to a lightwalletd-gRPC
server. So Phase 4 delivers:

1. a Zaino endpoint whose gRPC is proven against the exact client library the SDKs embed;
2. `TcashNetwork` (L7) for the SDK's network parameters;
3. `GetTreeState` at arbitrary heights, which the SDKs use to build birthday checkpoints;
4. the light-client driver from E2E4, reusable as the SDK's integration fixture.

**UNVERIFIED (Phase 6 recon):** where the Kotlin and Swift SDKs hard-code Zcash networks, chain names, checkpoints
and endpoints. I expect that list to be long but mechanical.

---

## 5. How Phase PQ will affect these wallets

| PQ piece | Zallet impact | Zaino / light-client impact |
|---|---|---|
| PQ1 hybrid ML-KEM note encryption | New receiver item in UAs (a TCASH typecode) or a short commitment to the KEM key in the address with the key delivered separately (UX requirement); new UFVK/UIVK items; ML-KEM decapsulation key derived from the same seed; new note-decryption path; `zcash_client_sqlite` schema additions | Compact actions must carry enough to trial-decrypt. An ML-KEM ciphertext (768–1,088 B) per output would make compact blocks ~10–20× larger and add a decapsulation per output scanned. **That is a mobile bandwidth and battery problem, and the PQ plan must solve it.** Options include EC-only detection plus a PQ-protected payload, or detection tags. If the key is delivered out of band, someone must serve it: possibly a new Zaino gRPC service or a ZIP 321 payment-request extension |
| PQ2 quantum recoverability | Per-note hash-based secret. If derived from seed + note randomness, nothing new is stored; the recovery flow becomes one wallet RPC | Probably none until the emergency upgrade; then a recovery proof path. **UNVERIFIED** until the PQ design |
| PQ3 PQ transparent | New key derivation path (ML-DSA/SLH-DSA from the same seed), a new address kind, signing in `zcash_transparent`, 2.4–17 KB signatures (fees) | New script/address type in Zaino's transparent address index (ZainoDB schema change via migrations); `GetTaddress*` accepts the new kind |

**Rules for Phase 4 so we aren't painted into a corner:**

1. **One policy function for receivers** (`tcash_receiver_policy`, ZL4). Nothing else in Zallet hard-codes "Orchard
   only". PQ1 then changes one place.
2. **Keep ZIP 316 unknown-item tolerance.** Never strip or reject unknown UA typecodes. A PQ receiver must flow through
   today's parsers untouched.
3. **No TCASH-specific wallet DB or ZainoDB schema changes in Phase 4.** PQ schema migrations then land on an upstream
   schema, not on our own earlier divergence.
4. **Proto field numbers come only from the shared `librustzcash` proto files.** Zaino copies them and CI checks they
   match (§4). PQ fields are added once, in librustzcash.
5. **Seed-only key derivation.** All TCASH keys, PQ keys later included, derive from the one keystore seed (coin type
   1034). No second secret store in Zallet's keystore.
6. **Capability signalling.** Light clients detect the server's feature level through `GetLightdInfo.upgradeName` plus
   the branch ID, so a PQ network upgrade surfaces as a new branch ID. No silent format switch.

---

## 5a. User decisions (2026-12-03)

- **All ten questions in §6: the recommended option.**
- **P11 is kept** (TCASH `getblockchaininfo` lists only NU7). So the forks **must patch Zallet's startup
  compatibility check** (`zallet-core/src/components/chain.rs:347-460`) **and Zaino's network adoption**
  (`network_adoption.rs:77-161`) to accept TCASH's report: only NU7 under TCASH's branch ID, with every earlier
  upgrade implied at height 1. Add these as changes in §3, with tests that a TCASH zebrad is accepted and a Zcash node
  is refused.
- **Zallet names (Q8 detail, 2026-12-03): option (a).** The binaries are `tcash-wallet` (launcher, was `zallet`)
  and `tcash-wallet-zebra` (backend, was `zallet-zebra`); the default data directory is `~/.tcash-wallet`.
  Crate names stay upstream. Done in ZL7.
- **Zaino names (Q8 detail, 2026-12-03; PLAN P27).** The `zainod` binary ships as **`tcash-indexer`**;
  its default files live under `tcash-indexer` (config `$XDG_CONFIG_HOME/tcash-indexer/zainod.toml`,
  database `$XDG_CACHE_HOME/tcash-indexer`, cookie `$XDG_RUNTIME_DIR/tcash-indexer/.cookie`). Crate
  names, the `ZAINO_` environment prefix and the metrics prefix stay upstream. The `GetLightdInfo`
  vendor string on TCASH stays **"TCASH ZainoD (ZingoLabs Zaino)"** (credits upstream). Done in ZN3
  (vendor) and ZN6 (names).
- **Sapling receivers in stored addresses (2026-12-03): option (a).** Fix it in `zcash_client_sqlite`
  (librustzcash), so a TCASH account never creates or stores an address with a Sapling receiver, for every
  wallet built on the library (Zallet now, the mobile wallet later). Zcash networks keep upstream behaviour
  exactly, with explicit TCASH match arms, and tests cover both chains.

## 6. Questions for you

Each has a recommended option first.

1. **Import tags.**
   (a) **Latest release tags at import time: Zallet v0.1.0-beta.4 and Zaino 0.10.2.** I re-check the line refs on 0.10.2.
   (b) Exactly the PINS.md commits (Zaino 0.10.1).
   (c) Upstream `main`/`dev` heads.
2. **Zaino's Zebra 6.3 → 7.2 catch-up (ZN0).**
   (a) **We do it now, time-boxed, written so it can be offered upstream.**
   (b) Wait for upstream Zaino to support Zebra 7.x, and do Zallet meanwhile.
   (c) Use the legacy Go lightwalletd instead of Zaino (it needs its own fork, and Ironwood support there is **UNVERIFIED**).
3. **Order.**
   (a) **Zallet first (4b), then Zaino (4c).** Zallet is smaller and gives the testnet faucet and an exchange-style wallet early.
   (b) Zaino first, for the mobile path.
   (c) Both in parallel.
4. **Sapling key material in TCASH wallets.**
   (a) **Keep upstream key derivation, so USKs and UFVKs still contain a Sapling component (invisible), but never
   expose Sapling receivers or RPCs.** This is the smallest diff.
   (b) Strip Sapling from TCASH USKs and UFVKs (cleaner exports, but a larger librustzcash divergence and new tests
   in zcash_keys).
5. **Default receivers in a new TCASH UA.**
   (a) **Ironwood (Orchard receiver) + transparent P2PKH**, as zcashd and Zallet do minus Sapling.
   (b) Ironwood only.
6. **zebrad `indexer` feature (needed by Zallet always, and by Zaino's Direct mode).**
   (a) **Include it in TCASH release binaries.**
   (b) Ship a separate `zebrad` build with it.
   (c) Operators build it themselves.
7. **Default ports for the new services** (Zcash uses 8230 / 8137 / 28232).
   (a) **I pick a TCASH block next to §1.3 and record it there. Provisional values:**

   | Service | Mainnet | Testnet | Regtest |
   |---|---|---|---|
   | zebrad indexer gRPC | 8530 | 18530 | 18541 |
   | Zaino gRPC | 8537 | 18537 | 18548 |
   | Zallet RPC | 8538 | 18538 | 18549 |

   (b) Keep upstream defaults (they collide with Zcash services on one host).
8. **Names.**
   (a) **Rename only the binaries and default datadirs (e.g. `tcash-wallet`, `tcash-indexer`), and keep crate names
   upstream.** This avoids clashes with Zcash installs while keeping the diff small.
   (b) Keep `zallet`/`zainod`.
   (c) Full rename, including crates.
9. **zcashd migration tools in TCASH Zallet.**
   (a) **Compile them out of TCASH release builds** (no TCASH zcashd exists).
   (b) Keep them.
10. **A Zcash t-address sent to Zaino on TCASH.**
    (a) **Reject it with `InvalidArgument`.**
    (b) Return empty results, as Zebra does (Z9).

---

## 7. Risks and effort

| # | Risk | Mitigation |
|---|---|---|
| 1 | **Zaino ZN0 churn is unknown.** It spans four Zebra majors plus librustzcash and orchard bumps, may touch ZainoDB types, and Zaino is mid-restructure (0.10.1 → 0.10.2 is +15k lines) | Time-box it; offer it upstream; re-check upstream before starting (Q2) |
| 2 | **Lock-step releases.** Zallet and Zaino Direct read zebrad's RocksDB, so a mismatched zebrad and wallet means a format refusal or, worse, misreads | One monorepo commit per release triple; startup version checks (Zallet already checks the DB format) |
| 3 | **Wallet misrouting to Orchard or Sapling.** The tx is rejected, notes are locked until expiry, and users see "missing" funds | ZL4 and ZL5 refuse early and test every flow |
| 4 | **Light-client data errors** (missing Ironwood actions, wrong tree roots) make funds look lost or produce bad anchors | ZN4 cross-check against Zallet for the same seed |
| 5 | Temptation to disable Zallet's consensus check | ZL3 makes it chain-aware; disabling is a "Weakened check" in CHANGES.md and is not planned |
| 6 | Upstream velocity: Zallet is beta (every release breaking) and Zaino is pre-1.0. Each Zebra sync now drags three projects | Sync releases only; keep the TCASH diff in a few files (network, policy, defaults) |
| 7 | PQ1 reshapes addresses and compact blocks | §5 rules |
| 8 | Third-party crates.io crates that match on `NetworkType` fail to compile (e.g. `zewif-zcashd`) | Compile them out (ZL7); the CI guard lists the graph |
| 9 | Toolchain and lints (1.95/1.96 → 1.100, `deny(warnings)`) | S4 records it; fixes go in separate commits |
| 10 | `cargo vet` / `cargo deny` configs in `wallet/supply-chain` and `zaino/deny.toml` expect crates.io sources | Exempt path crates, or run the monorepo-level guard instead; record it as a weakened check if anything is disabled |

**Effort** (rough, engineer-weeks of focused work; **low confidence on ZN0**):

| Item | Estimate |
|---|---|
| S4, M4, L7, Z14 | 0.5–1 |
| Zallet ZL0–ZL7 | 2–3 |
| Zaino ZN0 | 1.5–4 (dominant uncertainty) |
| Zaino ZN1–ZN6 | 1.5–2 |
| E2E4 harness and suites | 1.5–2 |
| **Total** | **≈ 7–12**, plus the tier-3 audit of ZL4, ZL5, ZN4 and L7 |
