# Z2: every network-dependent site in Zebra and its TCASH behaviour

Companion to the Z2 row in [CHANGES.md](../CHANGES.md). Line numbers refer to the tree before Z2 (commit 3eef9e91e).

## (a) Inventory rows → TCASH behaviour

Legend: "T-main/T-test/T-reg" = TCASH Mainnet/Testnet/Regtest. "Explicit arm" = a `match` with a `Network::Tcash`/TCASH-kind arm,
with no wildcard.

### zebra-chain

| site | TCASH behaviour |
|---|---|
| network.rs `enum NetworkKind` (bincode order) | 3 TCASH kinds appended after `Regtest`. Indexes 0/1/2 are unchanged (test `network_kind_bincode_indexes_are_stable`) |
| network.rs `enum Network`, serde `into NetworkKind`, `#[default] Mainnet` | new `Tcash(Arc<tcash::Parameters>)` variant. Serializes as its kind (`"TcashMainnet"`…). Default is still Zcash Mainnet |
| network.rs `MAINNET_/TESTNET_TEMPORARY_ORCHARD…` consts | unused by TCASH |
| network.rs `b58_pubkey_address_prefix` | T-main → `tcash_mainnet`, T-test/T-reg → `tcash_testnet` prefixes |
| network.rs `b58_script_address_prefix` | same as above |
| network.rs `bip70_network_name` ⚠️ | exhaustive match: `tcash` / `tcashtest` / `tcashregtest`. Zcash `main`/`test`/`test` unchanged |
| network.rs `tex_address_prefix` | returns `Option`, `None` for TCASH kinds (see deviation D1) |
| network.rs kind display strings | `TcashMainnetKind` / `TcashTestnetKind` / `TcashRegtestKind` |
| network.rs `&str from &Network` | `TcashMainnet` / `TcashTestnet` / `TcashRegtest` |
| network.rs `Debug for Network` | explicit arm, prints the name (like Mainnet) |
| network.rs constructors | added `new_tcash*`. Zcash constructors unchanged |
| network.rs `is_default_testnet` | exhaustive match. Always false on TCASH |
| network.rs `is_regtest` Ⓜ | exhaustive match. True for Zcash Regtest and T-reg |
| network.rs `kind()` | T-main/T-test/T-reg → the three TCASH kinds |
| network.rs `t_addr_kind()` | T-main → TcashMainnet. T-test/T-reg → TcashTestnet |
| network.rs `iter()` | unchanged (Zcash only). New `iter_tcash()` |
| network.rs `is_max_block_time_enforced` | `true` at every height on TCASH |
| network.rs `default_port` | 8533 / 18533 / 18544 |
| network.rs `mandatory_checkpoint_height` | 0 (Canopy at 1), tested |
| network.rs `lowercase_name` | `tcashmainnet` etc. |
| network.rs `directory_name` | exhaustive match. No magic suffix for TCASH, so dirs are `tcashmainnet`/`tcashtestnet`/`tcashregtest` |
| network.rs `is_a_test_network` ⚠️ | exhaustive match: T-main false, T-test/T-reg true. Consensus callers no longer use it (see the difficulty rows) |
| network.rs `lockbox_disbursement_total_amount` | explicit arm, delegates to the (empty) inner list → zero |
| network.rs `lockbox_disbursements` | explicit arm → empty |
| network.rs `temporary_orchard_disabling_soft_fork_height` | explicit arm → `None` (builder `disable_temporary_orchard_disabling_soft_fork()`) |
| network.rs `is_orchard_temporarily_disabled` (consumer) | always false on TCASH |
| network.rs `orchard_canonical_proof_size_rule_active` (consumer) | active from height 1 (NU6.2 at 1) |
| network.rs `FromStr` | adds `tcashmainnet`/`tcash`, `tcashtestnet`/`tcashtest`, `tcashregtest` (case-insensitive) |
| network.rs `Parameters::network_type` | `TcashMain/TcashTest/TcashRegtest`. librustzcash then picks `BranchId::TcashNu7` (expected mismatch until Z12, not "fixed") |
| network.rs `Parameters::activation_height` (consumer) | NU7 (and every earlier NU after Genesis) at 1 |
| network_upgrade.rs `TryFrom<u32> for NetworkUpgrade` | untouched (Z12) |
| network_upgrade.rs `MAINNET/TESTNET_ACTIVATION_HEIGHTS` | not used by TCASH |
| network_upgrade.rs `CONSENSUS_BRANCH_IDS` | untouched (Z12) |
| network_upgrade.rs `TESTNET_MINIMUM_DIFFICULTY_START_HEIGHT`, `TESTNET_MAX_TIME_START_HEIGHT` | not used by TCASH |
| network_upgrade.rs `activation_list` | explicit arm → inner list `{0: Genesis, 1: Nu7}` (all NUs Overwinter..=NU7 set to 1; the BTreeMap keeps the last). No NU after NU7 (zfuture not set) |
| network_upgrade.rs `branch_id_list`/`branch_id` | untouched (Z12) |
| network_upgrade.rs `minimum_difficulty_spacing_for_height` | explicit `(Tcash(_), _) => None` |
| network_upgrade.rs `is_testnet_min_difficulty_block` (consumer) | always false on TCASH (tested) |
| network_upgrade.rs `ConsensusBranchId::current` | untouched (Z12). Gives Zcash's NU7 ID on TCASH |
| magic.rs `Network::magic` | explicit arm → f4af93f7 / b2cfbef0 / e7ec7297 |
| constants.rs `magics` | added the `TCASH_*` magics |
| constants.rs `SLOW_START_INTERVAL/SHIFT` | not used by TCASH |
| checkpoint/list.rs `MAINNET/TESTNET_CHECKPOINTS` | not used by TCASH |
| checkpoint/list.rs `genesis_hash` | explicit arm → placeholder constant per network |
| checkpoint/list.rs `checkpoint_list` | explicit arm → genesis-only list `{0: placeholder}` |
| testnet.rs:364 FS address must be Testnet (assert) | never reached (TCASH has no funding streams). Not changed |
| testnet.rs:743 `branch_id_list` in activation validation | runs for TCASH via the builder. All NUs have IDs |
| testnet.rs:1132-1137 checkpoint/genesis validation | runs for TCASH via `new_tcash` → `to_network()` |
| testnet.rs `Parameters::is_default_testnet` | false for TCASH inner (tested) |
| testnet.rs `Parameters::is_regtest` | false for TCASH inner (magic ≠ REGTEST, tested). `Network::is_regtest` handles T-reg |
| testnet.rs `parameters()` Ⓜ | exhaustive match → `None` for TCASH (not configurable/serializable as Testnet params) |
| testnet.rs `disable_pow()` Ⓜ | exhaustive match → inner: false on T-main/T-test, true on T-reg |
| testnet.rs `slow_start_interval()` Ⓜ | exhaustive match → 0 |
| testnet.rs `slow_start_shift()` Ⓜ | exhaustive match → 0 |
| testnet.rs `funding_streams(height)` (consumer) | always `None` |
| testnet.rs `all_funding_streams()` Ⓜ | exhaustive match → empty vec (never Zcash Mainnet FS) |
| testnet.rs `should_allow_unshielded_coinbase_spends()` Ⓜ | exhaustive match → false on all three |
| testnet.rs `founder_address_list` | explicit arm → `&[]` |
| subsidy.rs `height_for_first_halving` (derived) | derived from the TCASH intervals |
| subsidy.rs `post_blossom_halving_interval` | explicit arm → 1_680_000 |
| subsidy.rs `pre_blossom_halving_interval` | explicit arm → 840_000 |
| subsidy.rs `post_nu7_halving_interval` | explicit arm, post-Blossom × 3 = 5_040_000 (tested, equals Zcash Mainnet's constant) |
| subsidy.rs `funding_stream_address_change_interval` | derived (35_000). Unused because there are no FS |
| subsidy.rs `initial_nsm_value_balance` | explicit arm → 0 |
| subsidy.rs `nsm_reissuance_height` | explicit arm → inner calculated height. Tested equal to `nsm_reissuance_crossing_height(&tcash_network)` |
| subsidy.rs `nsm_reissuance_is_active` (consumer) | uses the above |
| subsidy.rs `founders_reward_address` (consumer) | added an empty-list guard that returns `None`, so it never divides by zero. Unreachable at h≥1 anyway (Canopy@1, and check.rs skips h=0) |
| subsidy/check.rs:167 `must_have_disbursements` | false on TCASH (unchanged expression, correct) |
| subsidy/constants/mainnet.rs FS table | not reachable from TCASH |
| work/difficulty.rs `target_difficulty_limit` | explicit arm → inner: 2^251−1 (compact-normalised) on T-main/T-test, `[0x0f;32]` on T-reg |
| work/equihash.rs `REGTEST_SOLUTION_SIZE` | used by T-reg |
| work/equihash.rs `Solution::serialized_size` | via `is_regtest()`: 1347 bytes on T-main/T-test, Regtest size on T-reg (tested) |
| block/header.rs `Header::serialized_size` | same as above |
| block/genesis.rs `regtest_genesis_block()` | Zcash Regtest only. Not used for T-reg (see start.rs row) |
| transaction.rs:762 `coinbase_spend_restriction` (consumer) | transparent coinbase spends forbidden on all TCASH |
| transaction.rs:965 TCASH branch-ID guard | untouched (Z12) |
| transaction/compat.rs `branch_id_to_network_upgrade` | untouched (Z12) |
| transparent.rs:316 output address rendering | uses `t_addr_kind()` → TCASH prefixes |
| transparent/address.rs TEX `FromStr` HRP match | added `tctex` / `tctextest` / `tctexregtest` → TCASH kinds |
| transparent/address.rs `zcash_serialize` | Base58 uses TCASH prefixes. TEX with a TCASH kind returns an `io::Error` (no binary TEX prefix exists, D1) |
| transparent/address.rs `zcash_deserialize` ◇ | added TCASH P2PKH/P2SH prefixes → TcashMainnet/TcashTestnet (all 4 differ from Zcash's) |
| primitives/address.rs `TryFrom<NetworkType>` | TcashMain/Test/Regtest → the TCASH kinds |
| primitives/address.rs `From<NetworkKind> for NetworkType` | TCASH kinds → TCASH types |
| *(missed)* testnet.rs `RESERVED_NETWORK_NAMES` / `with_network_magic` | TCASH names, kind names and magics are now reserved for configured Testnets (D2) |
| *(missed, test-only)* tests/vectors.rs `Network::is_mainnet()` + fixture loaders (`proptest-impl`) | unchanged. Zcash fixtures only, never called with TCASH |
| *(missed)* arbitrary.rs `Arbitrary for Network` | unchanged (Zcash only, used by Zcash fixtures) |

### zebra-network

| site | TCASH behaviour |
|---|---|
| constants.rs `CURRENT_NETWORK_PROTOCOL_VERSION` | unchanged (170_190) |
| constants.rs `INITIAL_MIN_NETWORK_PROTOCOL_VERSION` | 3 TCASH keys = `CURRENT_NETWORK_PROTOCOL_VERSION`. A test checks that every kind has a key and that lookups don't panic |
| types.rs:87 `.get(..).expect` | key always present (expect message updated) |
| types.rs:121 `min_specified_for_upgrade` | first arm `(Tcash(_), _) => CURRENT` for every NU including Genesis |
| codec.rs:90 `Builder` default network | still Zcash Mainnet (callers set the network) |
| codec.rs outgoing/incoming magic | use the TCASH magics |
| config.rs `DEFAULT_MAINNET/TESTNET_PEERS` | not used by TCASH (no TCASH seeders). TB1 adds `DEFAULT_TCASH_MAINNET/TESTNET_PEERS` (TB9: Testnet `testnet.seeder.tcash.one:18533`, Mainnet empty): a TCASH Mainnet/Testnet list that names Zcash's defaults uses them instead |
| config.rs `initial_peer_hostnames` | explicit arm: T-main uses `initial_mainnet_peers`, T-test/T-reg use `initial_testnet_peers`, all **filtered of Zcash default seeders** (so the default config gives an empty list) (D3) |
| config.rs `initial_peers` regtest localhost-only | applies to T-reg (via `is_regtest`) |
| config.rs defaults (`listen_addr`, `network: Mainnet`) | unchanged. A TCASH network fills in its own port |
| config.rs `DNetwork` | TCASH serialized as `DefaultForKind(TcashX)` = `network = "TcashMainnet"` etc. |
| config.rs `From<Arc<testnet::Parameters>> for DTestnetParameters` | never reached for TCASH (`parameters()` is `None`) |
| config.rs `From<Config> for DConfig` ◇ | wildcard replaced with explicit `Mainnet|TcashMainnet|TcashTestnet|TcashRegtest => DefaultForKind(kind)` |
| config.rs TOML → Network | `DefaultForKind(TcashX), None` → fixed TCASH network. `DefaultForKind(TcashX), Some(_)` → error "testnet_parameters can't be configured for …: TCASH network parameters are fixed" |
| config.rs `default_port()` fill-in | 8533/18533/18544 (tested) |
| config.rs `is_default_initial_peer` | used to filter Zcash seeders on TCASH |
| config.rs configured-testnet parsing (976-1100) | Zcash only. TCASH magics are now rejected there through the builder (D2) |
| config/cache_dir.rs `directory_name()` | `tcashmainnet` etc. |
| peer_set/initialize.rs:751 wrong-port warning | uses the TCASH default port |
| peer_set/initialize.rs:1157 peer-cache re-add | disabled on T-reg (via `is_regtest`) |
| peer_set.rs:210 broadcast fan-out | T-reg broadcasts to all peers (via `is_regtest`) |
| peer/priority.rs:82 `PeerPreference` | on TCASH the "canonical port" list is `TCASH_RPC_PORTS` [8532,18532,18543] (mirrors Zcash, D6). Zcash list unchanged |
| peer/priority.rs:126 listener port validity | TCASH: default port OK, TCASH RPC ports rejected. Zcash 8232/18232/18344 and other-coin ports still rejected. Zcash networks unchanged (D7) |
| handshake.rs:212 default unspecified addr | uses the TCASH default port |
| connection_metrics.rs label | `tcash` / `tcashtest` / `tcashregtest` |

### zebra-consensus (no code changes needed; every site is a consumer)

| site | TCASH behaviour |
|---|---|
| block.rs:552 PoW (`disable_pow`) | full Equihash + difficulty on T-main/T-test. Threshold-only on T-reg |
| block.rs:648 subsidy/NSM | no FS/FR/lockbox. NSM per the calculated height |
| block/check.rs:85 PoWLimit | 2^251−1 on T-main/T-test, Regtest limit on T-reg |
| checkpoint.rs:289 / router.rs:364 / router.rs:500 | genesis-only list. Max checkpoint height 0 (no panic, tested via `min_height_in_range`) |
| checkpoint.rs:725 PoW | as block.rs |
| transaction/epoch.rs:43, :114 | activation list. No Orchard soft-fork split |
| transaction.rs:929 / :952 | Orchard never disabled. Canonical proof-size rule active from 1 |
| transaction/check.rs:640 | coinbase spends must be shielded |

### zebra-state

| site | TCASH behaviour |
|---|---|
| service/check.rs:303 max block time | enforced at every height |
| service/check.rs:445 subsidy (consumer) | TCASH parameters |
| check/difficulty.rs:219 regtest no-retarget | applies to T-reg (via `is_regtest`), like Zcash Regtest |
| check/difficulty.rs:223-233 ⚠️ | rule never fires on TCASH (spacing `None`). Assert now `matches!(network, Network::Testnet(_))` (Zcash Testnet only) |
| check/difficulty.rs:255,271 | TCASH PoW limit |
| check/utxo.rs:61 | coinbase spends must be shielded |
| service.rs:1271 assert height > mandatory checkpoint (0) | blocks ≥1 are semantically verified |
| finalized_state.rs:552 deferred pool change | zero (no FS, no lockbox) |
| non_finalized_state.rs:941 NSM path | TCASH NSM height |
| chain_tip.rs:614 tip reset on activation / soft fork | activation at 1 only. No soft fork |
| non_finalized_state.rs:156 ◇ index memory cap | via `is_a_test_network`: T-main gets the production cap, T-test/T-reg the test cap (policy only) |
| non_finalized_state.rs:323 ◇ max forks | same split as above |
| read/difficulty.rs:323 template NSM | TCASH NSM height |
| read/difficulty.rs:416 template max_time | always enforced |
| read/difficulty.rs:431 template cur_time | T-reg uses `min_time` (like Zcash Regtest) |
| read/difficulty.rs:471 ⚠️ | explicit `Network::Mainnet | Network::Tcash(_) => return`. Testnet adjustment is Zcash Testnet only |
| read/difficulty.rs:496 second guard | `None` on TCASH anyway |
| disk_format/chain.rs:60-73 history tree kind | TCASH kinds bincode 3/4/5 (new indexes, Zcash unchanged) |
| disk_format/transparent.rs `address_variant` | new bytes: T-main P2PKH 6, P2SH 7, T-test/T-reg P2PKH 8, P2SH 9, T-main TEX 10, T-test/T-reg TEX 11. `FromDisk` (test/proptest only) maps 6-11 back. 0-5 decoding unchanged |
| add_subtrees.rs:262 ◇ Sapling quick check | explicit match: Zcash Mainnet only. TCASH skips |
| add_subtrees.rs:316 ◇ Orchard quick check | same as above |
| config.rs:148,170,279 dirs | `tcashmainnet` / `tcashtestnet` / `tcashregtest` |
| disk_db.rs:1073 secondary temp dir | same names as above |

### zebra-rpc

| site | TCASH behaviour |
|---|---|
| methods.rs:1352 `getinfo.testnet` ◇ | T-main false, T-test/T-reg true (display) |
| methods.rs:1391 `getdeprecationinfo.end_of_service` ◇ | explicit match → `None` on TCASH ("TCASH end-of-support policy is set at launch (Z11)") |
| methods.rs:1399 EOS fallback | not reached on TCASH |
| methods.rs:1453 genesis fallback | placeholder genesis hash (Z7) |
| methods.rs:1486 `verificationprogress` | 1.0 on T-reg |
| methods.rs:1496 `upgrades` | every NU at 1 |
| methods.rs:1535 `chain` ◇ | `tcash` / `tcashtest` / `tcashregtest` |
| methods.rs:2755 `stop` | allowed remotely on T-reg (like Regtest) |
| methods.rs:3408 `z_converttex` network check ◇ | `shares_transparent_encoding_with`: TCASH addresses only on TCASH networks, Zcash only on Zcash. Test/regtest share within a chain |
| methods.rs:3428 TEX encoding | `tctex1` / `tctextest1` / `tctexregtest1` (tested) |
| methods.rs:3460-3538 `getblocksubsidy` | no FS. Founders 0 for h≥1 |
| methods.rs:3644/3711 `generate*` | only T-reg (`disable_pow`) |
| methods.rs:3746 `addnode` | T-reg only |
| methods.rs:5584/5616 `getdifficulty` | TCASH PoW limit |
| get_block_template.rs:615, precompute.rs:888 NSM | TCASH NSM height |
| get_block_template.rs:1042 skip synced-check on `disable_pow` | T-reg skips |
| get_block_template.rs:1052 ◇ stale-tip refusal | explicit match: Mainnet and **T-main** refuse a stale tip. T-test does not. T-reg skips earlier (tested) |
| precompute.rs:217 cache invalidation | min-difficulty spacing `None` → no time-based invalidation |
| zip317.rs:116 header size | 1487-byte header on T-main/T-test, Regtest size on T-reg |
| transaction.rs:155, 256 template coinbase outputs | no FS, no lockbox |
| get_standard_fee.rs:37 ◇ | explicit match: TCASH networks recommend `MARGINAL_FEE` (400 per logical action) at every height (PLAN P31, CHANGES PQ-F4; tested) |
| validate_address.rs:66 ◇ | `shares_transparent_encoding_with` (tested across all 6×6 network pairs) |
| z_validate_address.rs:100 | added `(true, TcashRegtest) => TcashTestnet` collapse (mirrors Zcash Regtest) |
| config/mining.rs:146 `default_miner_address` | now returns `Option`. `None` for TCASH kinds, no panic (D4, tested) |
| get_mining_info.rs:54 ◇ | `chain` as above. `testnet` from `is_a_test_network` (T-main false) |
| lightwalletd/methods.rs:1134 ◇ | `network` = `tcash` / `tcashtest` / `tcashregtest` |
| methods.rs:4203, 5092 defaults | unchanged (Zcash Mainnet defaults) |
| indexer/methods.rs:302 | network-agnostic, unchanged |
| *(missed)* config/rpc.rs `listen_addr` docs | added the TCASH RPC ports 8532/18532/18543 to the recommended-ports doc. Zebra has no per-network RPC port default |
| *(missed, unchanged)* address-index RPCs (`ValidateAddresses`) | don't compare networks (upstream). A Zcash address on a TCASH node looks up Zcash DB keys, which never match TCASH keys, so the result is empty, as upstream does for cross-network queries |
| *(missed, Z8)* `MinerParams::new` → `zcash_keys::Address::try_from_zcash_address(net, …)` | network check is done by librustzcash using `network_type()`. Not changed |

### zebra-script / zebra-node-services
No sites.

### zebrad

| site | TCASH behaviour |
|---|---|
| end_of_support.rs:62 ◇ halt task | explicit match: TCASH logs "Release always valid on TCASH networks". Comment "TCASH end-of-support policy is set at launch (Z11)" |
| end_of_support.rs:80 ◇ EOS height | explicit match → `None` on TCASH (tested) |
| start.rs:501/695 wiring | gets `None` / no halt |
| start.rs:280 mempool enabled at 0 | T-reg (via `is_regtest`), like Zcash Regtest |
| start.rs:550 sidecar network | unreachable on TCASH: start() now returns an error before any zcashd-compat setup when `zcashd_compat.enabled` on a TCASH network |
| start.rs:721 genesis self-commit | explicit `commits_regtest_genesis` match: `Testnet(p) => p.is_regtest()` (Zcash Regtest only). `Tcash(_) => false`, with the comment "TCASH Regtest has no genesis block until it is mined (Z7)" |
| sync.rs:628 genesis hash | placeholder (Z7) |
| sync.rs:632/669 restart delay | T-reg short delay |
| sync/status.rs:41,91 | T-reg always "close to tip" |
| sync/progress.rs:102,234 | genesis-only checkpoints. Min-difficulty spacing `None` |
| mempool.rs:108 ◇ stale-tip activation | explicit match: Mainnet and **T-main** require a recent tip. T-test/T-reg don't (tested) |
| mempool.rs:166 branch-ID grace | TCASH activation list |
| health.rs:236 ◇ `/ready` bypass | via `is_a_test_network`: enforced on T-main, bypassable on T-test/T-reg |
| inbound.rs:843 compact-block PoW | as block.rs |
| config.rs:194 `With<MinerAddressType>` | `default_miner_address` → `Option`. Leaves `miner_address` unset on TCASH |
| tracing/component.rs:99,115 | banner shown except on regtests. `tcashmainnet` name |
| application.rs:182 user agent | unchanged (Z11) |
| application.rs:317/498 | span `TcashMainnet` etc. (full name) |
| sentry.rs:69/245 | tag `TcashMainnet` etc. |
| zcashd_compat/supervisor.rs:100 | TCASH kinds `unreachable!` (startup and preflight refuse TCASH first) |
| zcashd_compat/preflight.rs:232 | TCASH kinds `unreachable!`. Also, `run_preflight` now returns an error for TCASH before anything else, even with `--unsafe-low-specs` (tested) |

### zebra-utils

| site | TCASH behaviour |
|---|---|
| block-template-to-proposal args `Network::from_str` | accepts the TCASH names |

## (b) Deviations from the design

- **D1 TEX binary prefix.** `NetworkKind::tex_address_prefix()` now returns `Option<[u8;2]>`, with `None` for TCASH. Neither the design
  nor librustzcash defines a 2-byte TEX prefix for TCASH (only HRPs), and I didn't want to invent one. The only use is
  `ZcashSerialize for transparent::Address::Tex`, which now returns an `io::Error` for TCASH TEX. Nothing in production
  binary-serializes TEX addresses: `Display` uses Bech32m, and the DB uses its own variant byte.
- **D2 Reserved names/magics.** `RESERVED_NETWORK_NAMES` grows from 6 to 12 (TCASH names and kind names). `with_network_magic` also rejects
  the three TCASH magics. So a configured Zcash Testnet can no longer call itself `TcashMainnet` or speak a TCASH magic.
  This is an additive safety check and changes only configured-Testnet acceptance of those exact values.
- **D3 Seed peers.** The design says "DNS seeders: none (empty list)". The default config does give an empty list on TCASH. But an
  operator's own `initial_mainnet_peers` (T-main) or `initial_testnet_peers` (T-test/T-reg) are still used, after filtering out
  Zcash's default seeders. Otherwise a TCASH node could not be pointed at any peer.
- **D4** `default_miner_address` changed signature to return `Option<&'static str>` (the design asked for "return None").
  The test callers got `.expect(..)`.
- **D5** `founders_reward_address` gained an empty-list guard (`None`) instead of only a test. Unguarded,
  `div_ceil(0)` panics if anyone calls it on TCASH.
- **D6** `PeerPreference` "canonical port" on TCASH = the TCASH RPC ports, mirroring Zcash's `[8232, 18232]`. As on Zcash,
  those ports are rejected before the preference is computed whenever a network is given, so this is effectively inert.
- **D7** The TCASH RPC ports are rejected as peer/listener ports **only on TCASH networks**. Zcash networks are left
  byte-for-byte unchanged (they still accept 8532 etc.), rather than adding the ports to a global list.
- **D8** I added `NetworkKind::is_mainnet()`, `shares_transparent_encoding_with()`, `Network::tcash_kind()`, `TcashKind::iter()` and
  `tcash::Parameters::new(kind)`. The two new `NetworkKind` methods replace ad-hoc `== Mainnet` comparisons in three RPCs.
- **D9** `tcash::Parameters::testnet_parameters()` is `pub`, not `pub(crate)`. It is harmless (returns `&`, and the inner type's
  fields are private), and it lets the subsidy and difficulty arms delegate uniformly.

## (c) Zcash code paths that changed shape (behaviour identical)

- `bip70_network_name`: `if == Mainnet {main} else {test}` → exhaustive match. Zcash Regtest still `"test"` (tested).
- `is_default_testnet`, `is_regtest`, `parameters`, `disable_pow`, `slow_start_*`, `all_funding_streams`,
  `should_allow_unshielded_coinbase_spends`: `if let Testnet .. else X` → `match`, with the same Zcash arms and values.
- `directory_name`: `matches!(Testnet(p) if ...)` → `match`, with the same predicate.
- `is_a_test_network`: `!= Mainnet` → match (`Testnet(_) => true`, `Mainnet => false`).
- `tex_address_prefix` → `Option`: Zcash returns `Some(same bytes)` and serialization writes the same bytes (tested).
- `founders_reward_address`: early `None` only when the list is empty (never on Zcash).
- `transparent::Address` `FromStr`/`zcash_deserialize`/`TryFrom<NetworkType>`: added arms only. The TCASH prefixes and HRPs are distinct from
  Zcash's, so no Zcash input changes result.
- `check/difficulty.rs` assert: `is_a_test_network()` → `matches!(network, Testnet(_))`. For Zcash these are equivalent.
- `read/difficulty.rs`: `if == Mainnet return` → `match { Mainnet | Tcash => return, Testnet => {} }`.
- `add_subtrees.rs`: `!= Mainnet return` → explicit match.
- `validate_address` / `z_convert_tex`: `(a==Mainnet)==(n==Mainnet)` → `a.shares_transparent_encoding_with(n)`. With both
  kinds Zcash, `is_tcash()` is false on both sides, so the result is identical (truth table tested).
- `z_validate_address`: added one arm that only matches `TcashRegtest`.
- `get_block_template::check_synced_to_tip`, `mempool::is_near_network_tip`, `standard_fee`, `end_of_support::{start, end_of_support_height}`,
  `getdeprecationinfo`: `matches!/== Mainnet` → explicit `match` with Mainnet and Testnet arms unchanged.
- `default_miner_address` → `Option`: same strings for Zcash (`MINER_ADDRESS.get(..).get(..)`). zebrad's `With` impl `map`s,
  so Zcash is unchanged.
- zebrad `start.rs` genesis self-commit: `is_regtest` → `match { Testnet(p) => p.is_regtest(), .. }`, which is the same for Zcash.
  The zcashd-compat refusal and the `run_preflight` early return only trigger for TCASH.
- zebra-network config `From<Config> for DConfig`: `other_kind =>` wildcard → explicit kinds, same result for Mainnet.
- `PeerPreference::new`: converts `network` to `Option` before the validity check, and uses the same `[8232,18232]` list for Zcash.
  `address_is_valid_for_inbound_listeners`: the new check is guarded by `network.is_tcash()`.
- `min_specified_for_upgrade`: new first arm matches only `Tcash(_)`. `INITIAL_MIN_NETWORK_PROTOCOL_VERSION`: only added keys.
- `disk_format::transparent` `address_variant`: added arms only. Test-only `FromDisk`: early returns only for bytes 6-11.

