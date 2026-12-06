//! Tests for the TCASH networks' identity and fixed consensus parameters.

use std::str::FromStr;

use zcash_protocol::consensus::{NetworkType, Parameters as _};

use crate::{
    amount::{Amount, NonNegative, MAX_MONEY},
    block::{self, Height},
    parameters::{
        constants::magics,
        network::error::ParametersBuilderError,
        subsidy::{
            block_subsidy, cumulative_scheduled_issuance, founders_reward, founders_reward_address,
            funding_stream_values, halving, height_for_halving, nsm_reissuance_crossing_height,
            nsm_reissuance_is_active, ParameterSubsidy as _,
        },
        tcash::{self, TcashKind},
        testnet::{self, RESERVED_NETWORK_NAMES},
        Magic, Network, NetworkKind, NetworkUpgrade,
    },
    work::{difficulty::ParameterDifficulty as _, difficulty::U256, equihash::Solution},
};

/// Heights sampled by the tests below, from genesis to past the first post-NU7 halving.
const SAMPLE_HEIGHTS: [u32; 10] = [
    0, 1, 2, 100, 1_000, 299_188, 653_606, 5_039_999, 5_040_000, 10_080_001,
];

/// The Zcash networks, for comparison with the TCASH networks.
fn zcash_networks() -> [Network; 3] {
    [
        Network::Mainnet,
        Network::new_default_testnet(),
        Network::new_regtest(Default::default()),
    ]
}

/// The expected identity of each TCASH network.
struct ExpectedIdentity {
    kind: TcashKind,
    network_kind: NetworkKind,
    network_type: NetworkType,
    t_addr_kind: NetworkKind,
    name: &'static str,
    kind_name: &'static str,
    bip70_name: &'static str,
    magic: Magic,
    port: u16,
    is_a_test_network: bool,
    is_regtest: bool,
}

fn expected_identities() -> [ExpectedIdentity; 3] {
    [
        ExpectedIdentity {
            kind: TcashKind::Mainnet,
            network_kind: NetworkKind::TcashMainnet,
            network_type: NetworkType::TcashMain,
            t_addr_kind: NetworkKind::TcashMainnet,
            name: "TcashMainnet",
            kind_name: "TcashMainnetKind",
            bip70_name: "tcash",
            magic: Magic([0xf4, 0xaf, 0x93, 0xf7]),
            port: 8533,
            is_a_test_network: false,
            is_regtest: false,
        },
        ExpectedIdentity {
            kind: TcashKind::Testnet,
            network_kind: NetworkKind::TcashTestnet,
            network_type: NetworkType::TcashTest,
            t_addr_kind: NetworkKind::TcashTestnet,
            name: "TcashTestnet",
            kind_name: "TcashTestnetKind",
            bip70_name: "tcashtest",
            magic: Magic([0xb2, 0xcf, 0xbe, 0xf0]),
            port: 18533,
            is_a_test_network: true,
            is_regtest: false,
        },
        ExpectedIdentity {
            kind: TcashKind::Regtest,
            network_kind: NetworkKind::TcashRegtest,
            network_type: NetworkType::TcashRegtest,
            // TCASH Regtest shares TCASH Testnet's transparent address encoding.
            t_addr_kind: NetworkKind::TcashTestnet,
            name: "TcashRegtest",
            kind_name: "TcashRegtestKind",
            bip70_name: "tcashregtest",
            magic: Magic([0xe7, 0xec, 0x72, 0x97]),
            port: 18544,
            is_a_test_network: true,
            is_regtest: true,
        },
    ]
}

#[test]
fn tcash_network_identity() {
    let _init_guard = zebra_test::init();

    for expected in expected_identities() {
        let network = Network::new_tcash(expected.kind);
        let name = expected.name;

        assert!(network.is_tcash(), "{name}");
        assert_eq!(network.tcash_kind(), Some(expected.kind), "{name}");
        assert_eq!(network.kind(), expected.network_kind, "{name}");
        assert!(network.kind().is_tcash(), "{name}");
        assert_eq!(NetworkKind::from(&network), expected.network_kind, "{name}");
        assert_eq!(network.t_addr_kind(), expected.t_addr_kind, "{name}");

        // NetworkKind <-> NetworkType round trip
        assert_eq!(network.network_type(), expected.network_type, "{name}");
        assert_eq!(
            NetworkType::from(expected.network_kind),
            expected.network_type,
            "{name}"
        );
        assert_eq!(
            NetworkKind::try_from(expected.network_type),
            Ok(expected.network_kind),
            "{name}"
        );

        assert_eq!(network.magic(), expected.magic, "{name}");
        assert_eq!(network.default_port(), expected.port, "{name}");

        assert_eq!(network.to_string(), expected.name);
        assert_eq!(<&str>::from(&network), expected.name);
        assert_eq!(format!("{network:?}"), expected.name);
        assert_eq!(network.lowercase_name(), expected.name.to_ascii_lowercase());
        assert_eq!(
            network.directory_name(),
            expected.name.to_ascii_lowercase(),
            "{name}"
        );
        assert_eq!(expected.network_kind.to_string(), expected.kind_name);
        assert_eq!(network.bip70_network_name(), expected.bip70_name);

        assert_eq!(network.is_a_test_network(), expected.is_a_test_network);
        assert_eq!(network.is_regtest(), expected.is_regtest, "{name}");
        assert!(!network.is_default_testnet(), "{name}");

        // TCASH parameters are not Zcash Testnet parameters.
        assert!(network.parameters().is_none(), "{name}");
        let Network::Tcash(params) = &network else {
            panic!("{name} must be a Network::Tcash");
        };
        assert_eq!(params.kind(), expected.kind);
        assert!(!params.testnet_parameters().is_regtest(), "{name}");
        assert!(!params.testnet_parameters().is_default_testnet(), "{name}");

        // The parameters are cached and equal on every construction.
        assert_eq!(network, Network::new_tcash(expected.kind));
        assert_ne!(network, Network::Mainnet);
    }
}

#[test]
fn tcash_network_constructors_and_parsing() {
    let _init_guard = zebra_test::init();

    assert_eq!(
        Network::new_tcash_mainnet().kind(),
        NetworkKind::TcashMainnet
    );
    assert_eq!(
        Network::new_tcash_testnet().kind(),
        NetworkKind::TcashTestnet
    );
    assert_eq!(
        Network::new_tcash_regtest().kind(),
        NetworkKind::TcashRegtest
    );

    for (input, expected) in [
        ("tcashmainnet", Network::new_tcash_mainnet()),
        ("TcashMainnet", Network::new_tcash_mainnet()),
        ("tcash", Network::new_tcash_mainnet()),
        ("tcashtestnet", Network::new_tcash_testnet()),
        ("TcashTestnet", Network::new_tcash_testnet()),
        ("tcashtest", Network::new_tcash_testnet()),
        ("tcashregtest", Network::new_tcash_regtest()),
        ("TcashRegtest", Network::new_tcash_regtest()),
        // Zcash names are unchanged.
        ("mainnet", Network::Mainnet),
        ("testnet", Network::new_default_testnet()),
    ] {
        assert_eq!(Network::from_str(input).expect(input), expected, "{input}");
    }
    assert!(Network::from_str("tcashregtestnet").is_err());
    assert!(Network::from_str("regtest").is_err());

    // `Network::iter()` stays Zcash-only, `Network::iter_tcash()` has every TCASH network.
    assert!(Network::iter().all(|network| !network.is_tcash()));
    assert_eq!(
        Network::iter_tcash()
            .map(|network| network.kind())
            .collect::<Vec<_>>(),
        vec![
            NetworkKind::TcashMainnet,
            NetworkKind::TcashTestnet,
            NetworkKind::TcashRegtest,
        ]
    );

    for network in zcash_networks() {
        assert!(!network.is_tcash(), "{network}");
        assert_eq!(network.tcash_kind(), None, "{network}");
        assert!(!network.kind().is_tcash(), "{network}");
    }
}

/// Every NetworkKind converts to a NetworkType and back, and the Zcash ones are unchanged.
#[test]
fn every_network_kind_round_trips_through_network_type() {
    let _init_guard = zebra_test::init();

    for (kind, network_type) in [
        (NetworkKind::Mainnet, NetworkType::Main),
        (NetworkKind::Testnet, NetworkType::Test),
        (NetworkKind::Regtest, NetworkType::Regtest),
        (NetworkKind::TcashMainnet, NetworkType::TcashMain),
        (NetworkKind::TcashTestnet, NetworkType::TcashTest),
        (NetworkKind::TcashRegtest, NetworkType::TcashRegtest),
    ] {
        assert_eq!(NetworkType::from(kind), network_type);
        assert_eq!(NetworkKind::try_from(network_type), Ok(kind));
    }

    for (kind, bip70) in [
        (NetworkKind::Mainnet, "main"),
        (NetworkKind::Testnet, "test"),
        (NetworkKind::Regtest, "test"),
    ] {
        assert_eq!(kind.bip70_network_name(), bip70);
    }
}

/// The TCASH magics, ports and genesis hashes are distinct from each other and
/// from Zcash's.
#[test]
fn tcash_identities_are_distinct() {
    let _init_guard = zebra_test::init();

    let all_networks: Vec<Network> = zcash_networks()
        .into_iter()
        .chain(Network::iter_tcash())
        .collect();

    for (i, a) in all_networks.iter().enumerate() {
        for b in all_networks.iter().skip(i + 1) {
            assert_ne!(
                a.magic(),
                b.magic(),
                "{a} and {b} must have distinct magics"
            );
            assert_ne!(
                a.genesis_hash(),
                b.genesis_hash(),
                "{a} and {b} must have distinct genesis hashes"
            );
            assert_ne!(a.directory_name(), b.directory_name(), "{a} and {b}");
            assert_ne!(a.to_string(), b.to_string(), "{a} and {b}");
            assert_ne!(a.kind(), b.kind(), "{a} and {b}");
        }
    }

    // Zcash Testnet and Regtest share a default port, so only check the TCASH ports here.
    for tcash in Network::iter_tcash() {
        for other in &all_networks {
            if other != &tcash {
                assert_ne!(
                    tcash.default_port(),
                    other.default_port(),
                    "{tcash} {other}"
                );
            }
        }
        for zcash_port in [8232, 8233, 18232, 18233, 18344] {
            assert_ne!(tcash.default_port(), zcash_port, "{tcash}");
        }
    }

    // The genesis hashes are the named constants (TCASH Mainnet's is still a placeholder).
    assert_eq!(
        Network::new_tcash_mainnet().genesis_hash(),
        tcash::TCASH_MAINNET_GENESIS_HASH
    );
    assert_eq!(
        Network::new_tcash_testnet().genesis_hash(),
        tcash::TCASH_TESTNET_GENESIS_HASH
    );
    assert_eq!(
        Network::new_tcash_regtest().genesis_hash(),
        tcash::TCASH_REGTEST_GENESIS_HASH
    );
}

/// Configured Zcash Testnets can't use TCASH names or magics.
#[test]
fn configured_testnets_cannot_impersonate_tcash() {
    let _init_guard = zebra_test::init();

    for network in Network::iter_tcash() {
        for name in [network.to_string(), network.kind().to_string()] {
            assert!(RESERVED_NETWORK_NAMES.contains(&name.as_str()), "{name}");
            assert!(matches!(
                testnet::Parameters::build().with_network_name(&name),
                Err(ParametersBuilderError::ReservedNetworkName { .. })
            ));
        }

        assert!(
            matches!(
                testnet::Parameters::build().with_network_magic(network.magic()),
                Err(ParametersBuilderError::ReservedNetworkMagic)
            ),
            "{network}"
        );
    }

    // The TCASH magic constants are the ones the networks use.
    assert_eq!(Network::new_tcash_mainnet().magic(), magics::TCASH_MAINNET);
    assert_eq!(Network::new_tcash_testnet().magic(), magics::TCASH_TESTNET);
    assert_eq!(Network::new_tcash_regtest().magic(), magics::TCASH_REGTEST);
}

/// Every network upgrade from Overwinter to NU7, and TcashPq, activates at height 1. The
/// height-keyed activation list holds the last of them, TcashPq, at height 1.
#[test]
fn tcash_activation_heights() {
    let _init_guard = zebra_test::init();

    for network in Network::iter_tcash() {
        assert_eq!(
            network.activation_list(),
            [
                (Height(0), NetworkUpgrade::Genesis),
                (Height(1), NetworkUpgrade::TcashPq)
            ]
            .into_iter()
            .collect(),
            "{network}"
        );

        assert_eq!(
            NetworkUpgrade::Genesis.activation_height(&network),
            Some(Height(0))
        );
        for upgrade in NetworkUpgrade::iter().skip(1) {
            assert_eq!(
                upgrade.activation_height(&network),
                (upgrade <= NetworkUpgrade::TcashPq).then_some(Height(1)),
                "{network} {upgrade:?}"
            );
        }

        assert_eq!(
            NetworkUpgrade::current(&network, Height(0)),
            NetworkUpgrade::Genesis
        );
        for height in [1, 2, 1_000, 5_040_000, Height::MAX.0] {
            assert_eq!(
                NetworkUpgrade::current(&network, Height(height)),
                NetworkUpgrade::TcashPq,
                "{network} {height}"
            );
        }

        assert_eq!(network.sapling_activation_height(), Height(1));
        assert_eq!(
            network.mandatory_checkpoint_height(),
            Height(0),
            "{network}"
        );

        // librustzcash sees the same heights.
        assert_eq!(
            network.activation_height(zcash_protocol::consensus::NetworkUpgrade::Nu7),
            Some(zcash_protocol::consensus::BlockHeight::from_u32(1))
        );
        assert_eq!(
            network.activation_height(zcash_protocol::consensus::NetworkUpgrade::TcashPq),
            Some(zcash_protocol::consensus::BlockHeight::from_u32(1))
        );
    }
}

/// The last checkpoint in TCASH Testnet's shipped list, and the tip of the chain it was generated
/// from (PLAN I9: a checkpoint above genesis needs a recorded validation run). Generated
/// 2026-12-05 with `tools/tcash-testnet-checkpoints.py --explorer` at tip 7,557, with every
/// chain link from genesis checked (CHANGES T5-CKPT). Regenerating the file means updating these
/// and recording the new run in CHANGES.md.
const TCASH_TESTNET_LAST_CHECKPOINT: (u32, &str) = (
    6_800,
    "00079b78a6e8910fddaaa05634af04ad41ed53cd75f01dce6d89a416b3c5d54a",
);
const TCASH_TESTNET_CHECKPOINTS_GENERATED_AT_TIP: u32 = 8_106;

/// Audit T5: TCASH Testnet ships a checkpoint list (upstream's format and spacing) that starts at
/// its genesis, is strictly increasing, stays at least `MAX_BLOCK_REORG_HEIGHT` below the tip it
/// was generated at, and ends at the recorded validation run's last checkpoint.
#[test]
fn tcash_testnet_checkpoints_are_the_shipped_list() {
    use crate::parameters::{
        checkpoint::constants::MAX_CHECKPOINT_HEIGHT_GAP, constants::MAX_BLOCK_REORG_HEIGHT,
    };

    let _init_guard = zebra_test::init();

    let network = Network::new_tcash_testnet();
    let checkpoints: Vec<_> = network.checkpoint_list().iter_cloned().collect();

    assert_eq!(
        checkpoints.first(),
        Some(&(Height(0), network.genesis_hash()))
    );
    assert_eq!(
        network.genesis_hash().to_string(),
        "01b75ead243807526a8a7fd722bef3a50dc00992ae79169d42b05e063d2c0ac0"
    );
    for pair in checkpoints.windows(2) {
        let ((low, _), (high, _)) = (pair[0], pair[1]);
        assert!(low < high, "{low:?} < {high:?}");
        assert!(
            high.0 - low.0 <= MAX_CHECKPOINT_HEIGHT_GAP as u32,
            "{low:?}..{high:?} is within zebra-checkpoints' gap"
        );
    }

    let (last_height, last_hash) = TCASH_TESTNET_LAST_CHECKPOINT;
    assert_eq!(
        checkpoints.last(),
        Some(&(Height(last_height), last_hash.parse().expect("valid hash")))
    );
    assert!(last_height + MAX_BLOCK_REORG_HEIGHT <= TCASH_TESTNET_CHECKPOINTS_GENERATED_AT_TIP);

    // Checkpoint sync covers the whole list; the mandatory checkpoint is still genesis.
    assert_eq!(network.checkpoint_list().max_height(), Height(last_height));
    assert_eq!(network.mandatory_checkpoint_height(), Height(0));

    // The parameters carry the same list that `checkpoint_list()` returns.
    let Network::Tcash(params) = &network else {
        unreachable!("new_tcash_testnet is a TCASH network")
    };
    assert_eq!(
        params.testnet_parameters().checkpoints(),
        network.checkpoint_list()
    );
}

/// TCASH Mainnet (no chain yet) and TCASH Regtest keep genesis-only checkpoint lists.
#[test]
fn tcash_mainnet_and_regtest_checkpoints_are_genesis_only() {
    let _init_guard = zebra_test::init();

    for network in [Network::new_tcash_mainnet(), Network::new_tcash_regtest()] {
        let checkpoints = network.checkpoint_list();
        assert_eq!(
            checkpoints.iter_cloned().collect::<Vec<_>>(),
            vec![(Height(0), network.genesis_hash())],
            "{network}"
        );
        assert_eq!(checkpoints.max_height(), Height(0));
        assert_eq!(
            checkpoints.min_height_in_range(network.mandatory_checkpoint_height()..),
            Some(Height(0))
        );
    }
}

/// TCASH has no funding streams, lockbox disbursements, founders' reward or temporary
/// Orchard-disabling soft fork.
#[test]
fn tcash_has_no_dev_fund_outputs() {
    let _init_guard = zebra_test::init();

    for network in Network::iter_tcash() {
        assert!(network.all_funding_streams().is_empty(), "{network}");
        assert!(network.founder_address_list().is_empty(), "{network}");
        assert_eq!(network.temporary_orchard_disabling_soft_fork_height(), None);

        for height in SAMPLE_HEIGHTS.map(Height) {
            assert!(
                network.funding_streams(height).is_none(),
                "{network} {height:?}"
            );
            assert!(network.lockbox_disbursements(height).is_empty());
            assert_eq!(
                network.lockbox_disbursement_total_amount(height),
                Amount::<NonNegative>::zero()
            );
            assert!(!network.is_orchard_temporarily_disabled(height));
            // Canopy activates at height 1, so there is no founders' reward after genesis.
            // (The genesis coinbase is never checked for a founders' reward output.)
            if height > Height::MIN {
                assert_eq!(
                    founders_reward(&network, height),
                    Amount::<NonNegative>::zero()
                );
            }
            // There are no founders' reward addresses, and looking one up doesn't panic.
            assert_eq!(founders_reward_address(&network, height), None);

            let subsidy = block_subsidy(height, &network).expect("valid subsidy");
            assert!(
                funding_stream_values(height, &network, subsidy)
                    .expect("valid funding streams")
                    .is_empty(),
                "{network} {height:?}"
            );
        }
    }
}

#[test]
fn tcash_subsidy_parameters() {
    let _init_guard = zebra_test::init();

    for network in Network::iter_tcash() {
        assert_eq!(network.slow_start_interval(), Height::MIN, "{network}");
        assert_eq!(network.slow_start_shift(), Height::MIN, "{network}");

        // Zcash Mainnet's halving intervals, so with NU7 at height 1 the post-NU7 interval is
        // 5,040,000 blocks.
        assert_eq!(network.pre_blossom_halving_interval(), 840_000);
        assert_eq!(network.post_blossom_halving_interval(), 1_680_000);
        assert_eq!(network.post_nu7_halving_interval(), 5_040_000, "{network}");
        assert_eq!(
            network.post_nu7_halving_interval(),
            Network::Mainnet.post_nu7_halving_interval()
        );

        // 12.5 / 2 / 3 ZEC per block from height 1.
        assert_eq!(
            block_subsidy(Height(1), &network).expect("valid subsidy"),
            Amount::<NonNegative>::try_from(208_333_333).expect("valid amount"),
            "{network}"
        );
        assert_eq!(halving(Height(1), &network), 0);

        assert_eq!(
            network.initial_nsm_value_balance(),
            Amount::<NonNegative>::zero()
        );
        // The ZIP 237 reissuance height is the calculation for the TCASH network itself.
        assert_eq!(
            network.nsm_reissuance_height(),
            nsm_reissuance_crossing_height(&network).expect("valid schedule"),
            "{network}"
        );
    }
}

#[test]
fn tcash_pow_and_difficulty_parameters() {
    let _init_guard = zebra_test::init();

    let limit_2_251 = crate::work::difficulty::ExpandedDifficulty::from((U256::one() << 251) - 1)
        .to_compact()
        .to_expanded()
        .expect("valid limit");
    let zcash_regtest = Network::new_regtest(Default::default());

    for network in Network::iter_tcash() {
        let (expected_limit, expected_disable_pow, expected_solution_size) =
            match network.tcash_kind().expect("TCASH network") {
                TcashKind::Mainnet | TcashKind::Testnet => {
                    (limit_2_251, false, Solution::SERIALIZED_SIZE)
                }
                TcashKind::Regtest => (
                    zcash_regtest.target_difficulty_limit(),
                    true,
                    Solution::REGTEST_SERIALIZED_SIZE,
                ),
            };

        assert_eq!(
            network.target_difficulty_limit(),
            expected_limit,
            "{network}"
        );
        assert_eq!(network.disable_pow(), expected_disable_pow, "{network}");
        assert_eq!(Solution::serialized_size(&network), expected_solution_size);
        assert!(
            !network.should_allow_unshielded_coinbase_spends(),
            "{network}"
        );

        for height in SAMPLE_HEIGHTS.map(Height) {
            // The Testnet minimum difficulty rule never applies on TCASH.
            assert_eq!(
                NetworkUpgrade::minimum_difficulty_spacing_for_height(&network, height),
                None,
                "{network} {height:?}"
            );
            assert!(!NetworkUpgrade::is_testnet_min_difficulty_block(
                &network,
                height,
                chrono::DateTime::<chrono::Utc>::UNIX_EPOCH + chrono::Duration::days(1),
                chrono::DateTime::<chrono::Utc>::UNIX_EPOCH,
            ));
            // The maximum block time rule is enforced from genesis.
            assert!(network.is_max_block_time_enforced(height), "{network}");
            assert!(network.orchard_canonical_proof_size_rule_active(height) || height.0 == 0);
        }
    }
}

/// The TCASH parameters can be accessed concurrently and lazily.
#[test]
fn tcash_parameters_are_cached() {
    let _init_guard = zebra_test::init();

    for kind in TcashKind::iter() {
        let a = tcash::Parameters::new(kind);
        let b = tcash::Parameters::new(kind);
        assert!(std::sync::Arc::ptr_eq(&a, &b));
        assert_eq!(a.network_name(), kind.network_name());
        assert_eq!(a.network_magic(), kind.network_magic());
        assert_eq!(a.genesis_hash(), kind.genesis_hash());
        assert_ne!(a.genesis_hash(), block::Hash([0; 32]));
    }
}

/// The first halving height on every TCASH network.
///
/// Genesis is a pre-Blossom block, which the halving formula weights as six post-NU7 blocks, so
/// the first era is 5,039,994 blocks (heights 1 to 5,039,994) instead of 5,040,000.
const TCASH_FIRST_HALVING_HEIGHT: u32 = 5_039_995;

/// The number of blocks between later TCASH halvings.
const TCASH_HALVING_INTERVAL: u32 = 5_040_000;

/// The scheduled block subsidy, in zatoshis, in each TCASH halving era before ZIP 237 reissuance
/// starts.
const TCASH_ERA_SUBSIDIES: [u64; 4] = [208_333_333, 104_166_666, 52_083_333, 26_041_666];

/// The height at which ZIP 237 NSM reissuance replaces the scheduled subsidy on TCASH.
const TCASH_NSM_REISSUANCE_HEIGHT: u32 = 17_927_269;

/// The scheduled genesis subsidy (12.5 coins), which is never spendable.
const TCASH_GENESIS_SUBSIDY: u64 = 1_250_000_000;

/// The total scheduled issuance of the schedule, in zatoshis, including the genesis subsidy.
const TCASH_TOTAL_SCHEDULED_ISSUANCE: u64 = 2_099_999_926_080_002;

/// TCASH's issuance schedule, block by block at every era boundary: about 2.0833 coins per
/// block from height 1, halving every 5,040,000 blocks, until ZIP 237 reissuance starts.
#[test]
fn tcash_issuance_schedule() {
    let _init_guard = zebra_test::init();

    for network in Network::iter_tcash() {
        assert_eq!(
            block_subsidy(Height(0), &network),
            Ok(Amount::try_from(TCASH_GENESIS_SUBSIDY).expect("valid amount")),
            "{network}"
        );

        for (era, subsidy) in TCASH_ERA_SUBSIDIES.into_iter().enumerate() {
            let era = u32::try_from(era).expect("four eras");
            let start = if era == 0 {
                1
            } else {
                TCASH_FIRST_HALVING_HEIGHT + (era - 1) * TCASH_HALVING_INTERVAL
            };
            let end = (TCASH_FIRST_HALVING_HEIGHT + era * TCASH_HALVING_INTERVAL)
                .min(TCASH_NSM_REISSUANCE_HEIGHT);

            if era > 0 {
                assert_eq!(height_for_halving(era, &network), Some(Height(start)));
            }
            for height in [start, start + 1, (start + end) / 2, end - 1] {
                assert_eq!(halving(Height(height), &network), era, "{network} {height}");
                assert_eq!(
                    block_subsidy(Height(height), &network),
                    Ok(Amount::try_from(subsidy).expect("valid amount")),
                    "{network} {height}"
                );
            }
        }
    }
}

/// The whole schedule issues at most 21 million coins, and the genesis subsidy is the only
/// difference from 21 million beyond rounding.
#[test]
fn tcash_total_issuance_is_capped() {
    let _init_guard = zebra_test::init();

    for network in Network::iter_tcash() {
        let total = cumulative_scheduled_issuance(Height::MAX, &network).expect("valid schedule");
        assert_eq!(
            u64::from(total),
            TCASH_TOTAL_SCHEDULED_ISSUANCE,
            "{network}"
        );
        assert!(i64::try_from(TCASH_TOTAL_SCHEDULED_ISSUANCE).expect("fits") <= MAX_MONEY);
        assert_eq!(
            cumulative_scheduled_issuance(Height(0), &network),
            Ok(Amount::try_from(TCASH_GENESIS_SUBSIDY).expect("valid amount")),
        );
    }
}

/// ZIP 237 NSM reissuance starts at the height its own calculation gives for the TCASH
/// schedule, inside the fourth halving era, and not before.
#[test]
fn tcash_nsm_reissuance_height() {
    let _init_guard = zebra_test::init();

    for network in Network::iter_tcash() {
        assert_eq!(
            network.nsm_reissuance_height(),
            Some(Height(TCASH_NSM_REISSUANCE_HEIGHT)),
            "{network}"
        );
        assert!(height_for_halving(3, &network) < Some(Height(TCASH_NSM_REISSUANCE_HEIGHT)));
        assert!(Some(Height(TCASH_NSM_REISSUANCE_HEIGHT)) < height_for_halving(4, &network));
        for height in [1, 1_000, TCASH_NSM_REISSUANCE_HEIGHT - 1] {
            assert!(!nsm_reissuance_is_active(Height(height), &network));
        }
        assert!(nsm_reissuance_is_active(
            Height(TCASH_NSM_REISSUANCE_HEIGHT),
            &network
        ));
    }
}

/// A Zcash Regtest with every network upgrade through NU7 active from height 1.
fn zcash_regtest_with_nu7() -> Network {
    Network::new_regtest(testnet::RegtestParameters {
        activation_heights: testnet::ConfiguredActivationHeights {
            nu7: Some(1),
            ..Default::default()
        },
        ..Default::default()
    })
}

/// TCASH networks use TCASH's own NU7 branch ID; Zcash networks keep Zcash's branch IDs.
#[test]
fn tcash_branch_ids() {
    use zcash_protocol::consensus::{BranchId, Chain};

    use crate::parameters::ConsensusBranchId;

    let _init_guard = zebra_test::init();

    let tcash_nu7 = ConsensusBranchId::from(0x7b5a_a02f);
    let zcash_nu7 = ConsensusBranchId::from(0x7719_0ad9);
    assert_eq!(ConsensusBranchId::from(BranchId::TcashNu7), tcash_nu7);
    assert_eq!(NetworkUpgrade::Nu7.branch_id(), Some(zcash_nu7));

    // Round trips: both NU7 branch IDs map back to NU7, and to their own `BranchId`.
    assert_eq!(
        NetworkUpgrade::try_from(u32::from(tcash_nu7)).expect("known branch ID"),
        NetworkUpgrade::Nu7,
    );
    assert_eq!(
        NetworkUpgrade::try_from(u32::from(zcash_nu7)).expect("known branch ID"),
        NetworkUpgrade::Nu7,
    );
    assert_eq!(BranchId::try_from(tcash_nu7), Ok(BranchId::TcashNu7));
    assert_eq!(BranchId::try_from(zcash_nu7), Ok(BranchId::Nu7));
    assert_eq!(
        BranchId::TcashNu7.network_upgrade(),
        BranchId::Nu7.network_upgrade()
    );

    for network in [
        Network::new_tcash_mainnet(),
        Network::new_tcash_testnet(),
        Network::new_tcash_regtest(),
    ] {
        assert_eq!(network.network_type().chain(), Chain::Tcash, "{network}");

        for upgrade in NetworkUpgrade::iter() {
            let expected = match upgrade {
                NetworkUpgrade::Nu7 => Some(tcash_nu7),
                NetworkUpgrade::TcashPq => Some(ConsensusBranchId::from(BranchId::TcashPq)),
                _ => upgrade.branch_id(),
            };
            assert_eq!(
                upgrade.branch_id_for(&network),
                expected,
                "{network} {upgrade}"
            );
        }

        for height in SAMPLE_HEIGHTS.into_iter().chain([Height::MAX.0]) {
            let height = Height(height);
            // TCASH: every height from 1 uses TcashPq's branch ID (TcashNu7's epoch is empty).
            let tcash_pq = ConsensusBranchId::from(BranchId::TcashPq);
            let expected = (height > Height(0)).then_some(tcash_pq);
            assert_eq!(
                ConsensusBranchId::current(&network, height),
                expected,
                "{network} {height:?}"
            );
            if height > Height(0) {
                // Zebra and librustzcash agree on the branch ID to sign and verify with.
                assert_eq!(
                    ConsensusBranchId::from(BranchId::for_height(&network, height.0.into())),
                    tcash_pq,
                    "{network} {height:?}"
                );
            }
        }
    }

    for network in zcash_networks()
        .into_iter()
        .chain([zcash_regtest_with_nu7()])
    {
        assert_eq!(network.network_type().chain(), Chain::Zcash, "{network}");

        for upgrade in NetworkUpgrade::iter() {
            assert_eq!(
                upgrade.branch_id_for(&network),
                upgrade.branch_id(),
                "{network} {upgrade}"
            );
        }
        assert_eq!(
            NetworkUpgrade::Nu7.branch_id_for(&network),
            Some(zcash_nu7),
            "{network}"
        );

        for height in SAMPLE_HEIGHTS.into_iter().chain([Height::MAX.0]) {
            let height = Height(height);
            let current = ConsensusBranchId::current(&network, height);
            assert_eq!(
                current,
                NetworkUpgrade::current(&network, height).branch_id(),
                "{network} {height:?}"
            );
            if let Some(current) = current {
                assert_eq!(
                    ConsensusBranchId::from(BranchId::for_height(&network, height.0.into())),
                    current,
                    "{network} {height:?}"
                );
            }
        }
    }

    // On a Zcash network with NU7 active, the current branch ID is Zcash's NU7 ID.
    assert_eq!(
        ConsensusBranchId::current(&zcash_regtest_with_nu7(), Height(1)),
        Some(zcash_nu7),
    );
}

/// TCASH: `TcashPq` and its branch ID map both ways between Zebra and librustzcash, activate
/// at height 1 on every TCASH network (PQ-Z1), and never on Zcash networks.
#[test]
fn tcash_pq_is_active_on_tcash_networks_only() {
    use zcash_protocol::consensus::BranchId;

    use crate::parameters::ConsensusBranchId;

    let _init_guard = zebra_test::init();

    let tcash_pq = ConsensusBranchId::from(0x63a2_5770);
    assert_eq!(ConsensusBranchId::from(BranchId::TcashPq), tcash_pq);
    assert_eq!(
        NetworkUpgrade::try_from(u32::from(tcash_pq)).expect("known branch ID"),
        NetworkUpgrade::TcashPq
    );
    assert_eq!(
        NetworkUpgrade::from(zcash_protocol::consensus::NetworkUpgrade::TcashPq),
        NetworkUpgrade::TcashPq
    );
    assert_eq!(NetworkUpgrade::TcashPq.branch_id(), None);
    assert_eq!(
        NetworkUpgrade::Nu7.next_upgrade(),
        Some(NetworkUpgrade::TcashPq)
    );

    for network in Network::iter() {
        assert_eq!(
            NetworkUpgrade::TcashPq.activation_height(&network),
            None,
            "{network}"
        );
        assert_eq!(
            network.activation_height(zcash_protocol::consensus::NetworkUpgrade::TcashPq),
            None,
            "{network}"
        );
        assert_ne!(
            NetworkUpgrade::current(&network, Height::MAX),
            NetworkUpgrade::TcashPq,
            "{network}"
        );
    }
    for network in Network::iter_tcash() {
        assert_eq!(
            NetworkUpgrade::TcashPq.activation_height(&network),
            Some(Height(1)),
            "{network}"
        );
        assert_eq!(
            NetworkUpgrade::current(&network, Height::MAX),
            NetworkUpgrade::TcashPq,
            "{network}"
        );
    }
    for network in Network::iter() {
        assert_eq!(
            NetworkUpgrade::TcashPq.branch_id_for(&network),
            None,
            "{network}"
        );
    }
    for network in Network::iter_tcash() {
        assert_eq!(
            NetworkUpgrade::TcashPq.branch_id_for(&network),
            Some(tcash_pq),
            "{network}"
        );
    }
}

/// TCASH PQ-Z1: activating `TcashPq` at height 1 (with NU7) changes no NU7 rule. For every TCASH
/// network, the parameters with and without `TcashPq` give identical NU7 activation, subsidy,
/// halving, NSM (ZIP 235/237), target spacing and difficulty window at sampled heights; only the
/// current upgrade and the branch ID differ.
#[test]
fn tcash_pq_changes_no_nu7_rule() {
    use zcash_protocol::consensus::BranchId;

    use crate::parameters::{
        subsidy::{
            halving_divisor, halving_interval, nsm_value_balance_is_tracked,
            scheduled_block_subsidy,
        },
        ConsensusBranchId,
    };

    let _init_guard = zebra_test::init();

    /// Heights around every rule boundary: height 1, the halvings, ZIP 237 reissuance and the
    /// end of the chain.
    const HEIGHTS: [u32; 15] = [
        0,
        1,
        2,
        3,
        1_000,
        5_039_994,
        5_039_995,
        5_039_996,
        10_079_995,
        15_119_995,
        17_927_268,
        17_927_269,
        17_927_270,
        100_000_000,
        u32::MAX >> 1,
    ];

    for kind in TcashKind::iter() {
        let with = Network::Tcash(tcash::Parameters::new(kind));
        let without = Network::Tcash(tcash::Parameters::new_without_tcash_pq(kind));

        assert_eq!(
            NetworkUpgrade::Nu7.activation_height(&with),
            Some(Height(1))
        );
        assert_eq!(
            NetworkUpgrade::Nu7.activation_height(&without),
            Some(Height(1))
        );
        assert_eq!(
            NetworkUpgrade::TcashPq.activation_height(&with),
            Some(Height(1))
        );
        assert_eq!(NetworkUpgrade::TcashPq.activation_height(&without), None);
        for nu in NetworkUpgrade::iter().filter(|nu| *nu != NetworkUpgrade::TcashPq) {
            assert_eq!(
                nu.activation_height(&with),
                nu.activation_height(&without),
                "{kind:?} {nu}"
            );
        }
        assert_eq!(
            with.nsm_reissuance_height(),
            without.nsm_reissuance_height()
        );
        assert_eq!(
            with.nsm_reissuance_height(),
            Some(Height(17_927_269)),
            "{kind:?}"
        );
        assert_eq!(
            with.post_nu7_halving_interval(),
            without.post_nu7_halving_interval()
        );
        assert_eq!(
            cumulative_scheduled_issuance(Height::MAX, &with),
            cumulative_scheduled_issuance(Height::MAX, &without)
        );
        for halving_index in 1..=4 {
            assert_eq!(
                height_for_halving(halving_index, &with),
                height_for_halving(halving_index, &without)
            );
        }

        for height in HEIGHTS.map(Height) {
            let at = |f: &dyn Fn(&Network) -> String| (f(&with), f(&without));
            let checks: [(&str, (String, String)); 13] = [
                (
                    "subsidy",
                    at(&|n| format!("{:?}", block_subsidy(height, n))),
                ),
                (
                    "scheduled subsidy",
                    at(&|n| format!("{:?}", scheduled_block_subsidy(height, n))),
                ),
                ("halving", at(&|n| format!("{:?}", halving(height, n)))),
                (
                    "halving divisor",
                    at(&|n| format!("{:?}", halving_divisor(height, n))),
                ),
                (
                    "halving interval",
                    at(&|n| format!("{:?}", halving_interval(height, n))),
                ),
                (
                    "NSM tracked",
                    at(&|n| format!("{:?}", nsm_value_balance_is_tracked(height, n))),
                ),
                (
                    "NSM reissuance",
                    at(&|n| format!("{:?}", nsm_reissuance_is_active(height, n))),
                ),
                (
                    "funding streams",
                    at(&|n| format!("{:?}", funding_stream_values(height, n, Amount::zero()))),
                ),
                (
                    "target spacing",
                    at(&|n| format!("{:?}", NetworkUpgrade::target_spacing_for_height(n, height))),
                ),
                (
                    "duration from genesis",
                    at(&|n| {
                        format!(
                            "{:?}",
                            NetworkUpgrade::duration_between_heights(n, Height(0), height)
                        )
                    }),
                ),
                (
                    "averaging window",
                    at(&|n| {
                        format!(
                            "{:?}",
                            NetworkUpgrade::averaging_window_for_height(n, height)
                        )
                    }),
                ),
                (
                    "min-difficulty spacing",
                    at(&|n| {
                        format!(
                            "{:?}",
                            NetworkUpgrade::minimum_difficulty_spacing_for_height(n, height)
                        )
                    }),
                ),
                (
                    "librustzcash NU7 active",
                    at(&|n| {
                        format!(
                            "{:?}",
                            n.is_nu_active(
                                zcash_protocol::consensus::NetworkUpgrade::Nu7,
                                height.0.into()
                            )
                        )
                    }),
                ),
            ];
            for (rule, (with_value, without_value)) in checks {
                assert_eq!(with_value, without_value, "{kind:?} {height:?} {rule}");
            }

            // The intended changes: the current upgrade and the branch ID from height 1.
            if height >= Height(1) {
                assert_eq!(
                    NetworkUpgrade::current(&with, height),
                    NetworkUpgrade::TcashPq
                );
                assert_eq!(
                    NetworkUpgrade::current(&without, height),
                    NetworkUpgrade::Nu7
                );
                assert_eq!(
                    ConsensusBranchId::current(&with, height),
                    Some(BranchId::TcashPq.into())
                );
                assert_eq!(
                    ConsensusBranchId::current(&without, height),
                    Some(BranchId::TcashNu7.into())
                );
                assert_eq!(
                    BranchId::for_height(&with, height.0.into()),
                    BranchId::TcashPq
                );
            } else {
                assert_eq!(
                    NetworkUpgrade::current(&with, height),
                    NetworkUpgrade::Genesis
                );
            }
        }
    }
}

/// A TCASH Regtest with `TcashPq` activating later keeps TCASH's NU7 epoch before it, with the
/// same NU7 rules on both sides.
#[test]
fn tcash_regtest_can_activate_tcash_pq_later() {
    use zcash_protocol::consensus::BranchId;

    use crate::parameters::ConsensusBranchId;

    let _init_guard = zebra_test::init();

    let late = Network::new_tcash_regtest_with_tcash_pq_at(Height(10));
    let default = Network::new_tcash_regtest();
    assert_eq!(
        NetworkUpgrade::Nu7.activation_height(&late),
        Some(Height(1))
    );
    assert_eq!(
        NetworkUpgrade::TcashPq.activation_height(&late),
        Some(Height(10))
    );
    for (height, nu, branch) in [
        (1, NetworkUpgrade::Nu7, BranchId::TcashNu7),
        (9, NetworkUpgrade::Nu7, BranchId::TcashNu7),
        (10, NetworkUpgrade::TcashPq, BranchId::TcashPq),
        (1_000, NetworkUpgrade::TcashPq, BranchId::TcashPq),
    ] {
        let height = Height(height);
        assert_eq!(NetworkUpgrade::current(&late, height), nu, "{height:?}");
        assert_eq!(
            ConsensusBranchId::current(&late, height),
            Some(branch.into()),
            "{height:?}"
        );
        assert_eq!(BranchId::for_height(&late, height.0.into()), branch);
        assert_eq!(
            block_subsidy(height, &late),
            block_subsidy(height, &default)
        );
        assert_eq!(
            NetworkUpgrade::target_spacing_for_height(&late, height),
            NetworkUpgrade::target_spacing_for_height(&default, height)
        );
    }
    assert_eq!(
        late.nsm_reissuance_height(),
        default.nsm_reissuance_height()
    );
}
