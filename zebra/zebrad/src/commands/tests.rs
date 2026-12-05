//! Tests for parsing zebrad commands

use clap::Parser;

use crate::commands::ZebradCmd;

use super::EntryPoint;

#[test]
fn args_with_subcommand_pass_through() {
    let test_cases = [
        (false, true, false, vec!["zebrad"]),
        (false, true, true, vec!["zebrad", "-v"]),
        (false, true, true, vec!["zebrad", "--verbose"]),
        (true, false, false, vec!["zebrad", "-h"]),
        (true, false, false, vec!["zebrad", "--help"]),
        (false, true, false, vec!["zebrad", "start"]),
        (false, true, true, vec!["zebrad", "-v", "start"]),
        (false, true, false, vec!["zebrad", "--filters", "warn"]),
        (true, false, false, vec!["zebrad", "warn"]),
        (false, true, false, vec!["zebrad", "start", "warn"]),
        (true, false, false, vec!["zebrad", "help", "warn"]),
    ];

    for (should_exit, should_be_start, should_be_verbose, args) in test_cases {
        let args = EntryPoint::process_cli_args(args.iter().map(Into::into).collect());

        if should_exit {
            args.expect_err("parsing invalid args or 'help'/'--help' should return an error");
            continue;
        }

        let args: Vec<std::ffi::OsString> = args.expect("args should parse into EntryPoint");

        let args =
            EntryPoint::try_parse_from(args).expect("hardcoded args should parse successfully");

        assert!(args.config.is_none(), "args.config should be none");
        assert!(args.cmd.is_some(), "args.cmd should not be none");
        assert_eq!(
            args.verbose, should_be_verbose,
            "process_cli_args should preserve top-level args"
        );

        assert_eq!(matches!(args.cmd(), ZebradCmd::Start(_)), should_be_start,);
    }
}

/// TCASH (Z11): without the `zcash-networks` feature, zebrad refuses to run a node or open chain
/// state on every Zcash network, and always allows TCASH networks.
#[test]
fn zcash_networks_need_the_zcash_networks_feature() {
    use zebra_chain::parameters::{testnet, Network};

    use super::{check_network_can_run, check_network_is_allowed, ZCASH_NETWORKS_ALLOWED};

    let _init_guard = zebra_test::init();

    let configured_testnet = testnet::Parameters::build()
        .with_network_name("ConfiguredTestnet")
        .expect("valid network name")
        .to_network()
        .expect("configured Testnet parameters are valid");

    let zcash_networks = [
        Network::Mainnet,
        Network::new_default_testnet(),
        configured_testnet,
        Network::new_regtest(Default::default()),
    ];

    for network in &zcash_networks {
        assert!(!network.is_tcash(), "{network}");

        check_network_is_allowed(network, true)
            .unwrap_or_else(|error| panic!("{network} is allowed with the feature: {error}"));

        let error = check_network_is_allowed(network, false)
            .expect_err("Zcash networks are refused without the feature");
        assert_eq!(
            error.to_string(),
            format!(
                "{network} is a Zcash network, and this zebrad was built without the \
                 `zcash-networks` feature, so it only runs TCASH networks. \
                 Hint: set `network.network` to TcashMainnet, TcashTestnet or TcashRegtest. \
                 Zcash networks are for testing only: build zebrad with \
                 `--features zcash-networks` to use them"
            )
        );

        // The build's own gate follows the feature.
        assert_eq!(
            check_network_can_run(network).is_ok(),
            cfg!(feature = "zcash-networks"),
            "{network}"
        );
    }

    assert_eq!(ZCASH_NETWORKS_ALLOWED, cfg!(feature = "zcash-networks"));

    for network in Network::iter_tcash() {
        for zcash_networks_allowed in [false, true] {
            check_network_is_allowed(&network, zcash_networks_allowed)
                .unwrap_or_else(|error| panic!("{network} is always allowed: {error}"));
        }
        check_network_can_run(&network)
            .unwrap_or_else(|error| panic!("{network} is always allowed: {error}"));
    }
}

/// TCASH (Z11): the commands that run a node or open chain state check their network, and
/// `generate` doesn't.
#[test]
fn commands_that_open_state_check_their_network() {
    use crate::config::ZebradConfig;

    let _init_guard = zebra_test::init();

    let config = ZebradConfig::default();

    for (args, opens_state) in [
        (vec!["zebrad", "start"], true),
        (vec!["zebrad", "copy-state"], true),
        (
            vec!["zebrad", "tip-height", "--network", "TcashTestnet"],
            true,
        ),
        (vec!["zebrad", "generate"], false),
    ] {
        let entry_point = EntryPoint::try_parse_from(&args).expect("valid arguments");
        let cmd = entry_point.cmd();

        assert_eq!(
            cmd.network_to_run(&config).is_some(),
            opens_state,
            "{args:?}"
        );
    }

    let entry_point =
        EntryPoint::try_parse_from(["zebrad", "tip-height", "--network", "TcashTestnet"])
            .expect("valid arguments");
    assert_eq!(
        entry_point
            .cmd()
            .network_to_run(&config)
            .map(ToString::to_string),
        Some("TcashTestnet".to_string())
    );

    // `start` and `copy-state` use the configured network.
    let entry_point = EntryPoint::try_parse_from(["zebrad", "start"]).expect("valid arguments");
    assert_eq!(
        entry_point.cmd().network_to_run(&config),
        Some(&config.network.network)
    );
}

/// TCASH: zebrad refuses to start on a TCASH network with a configured miner address it can't
/// pay, such as another chain's address; a usable address or no address is fine, and Zcash
/// networks keep upstream's behaviour. (Sapling-only addresses go through the same `MinerParams`
/// validation, tested in zebra-rpc's `tcash_miner_address_rules`.)
#[test]
fn tcash_refuses_unusable_miner_addresses_at_startup() {
    use zebra_chain::{
        parameters::{Network, NetworkKind},
        transparent,
    };
    use zebra_rpc::config::mining::Config;

    use super::check_miner_address;

    /// Placeholder key hash; encodings don't validate it.
    const KEY_HASH: [u8; 20] = [0x42; 20];

    let _init_guard = zebra_test::init();

    let mining = |kind: Option<NetworkKind>| Config {
        miner_address: kind.map(|kind| {
            transparent::Address::from_pub_key_hash(kind, KEY_HASH)
                .to_string()
                .parse()
                .expect("transparent addresses parse")
        }),
        ..Default::default()
    };

    for network in Network::iter_tcash() {
        assert!(check_miner_address(&network, &mining(None)).is_ok());
        assert!(check_miner_address(&network, &mining(Some(network.t_addr_kind()))).is_ok());
        for zcash in [NetworkKind::Mainnet, NetworkKind::Testnet] {
            let error = check_miner_address(&network, &mining(Some(zcash)))
                .expect_err("another chain's miner address is refused on TCASH");
            assert!(
                error.to_string().contains("mining.miner_address"),
                "{network} {zcash}: {error}"
            );
        }
    }

    // Zcash networks are not checked at startup, as upstream.
    for network in Network::iter() {
        assert!(check_miner_address(&network, &mining(Some(NetworkKind::TcashMainnet))).is_ok());
    }
}

/// PLAN P26 (2): a bare PQ3 `tcpq…` miner address is accepted at startup on its own TCASH
/// network, and refused on the other TCASH networks.
#[test]
fn tcash_accepts_a_bare_pq3_miner_address_at_startup() {
    use zcash_address::{ToAddress, ZcashAddress};
    use zcash_protocol::consensus::Parameters as _;
    use zebra_chain::parameters::Network;
    use zebra_rpc::config::mining::Config;

    use super::check_miner_address;

    let _init_guard = zebra_test::init();

    let mut data = [0x42; zcash_address::tcash_pq::DATA_LEN];
    data[0] = zcash_address::tcash_pq::ALG_SLH_DSA_SHA2_128S;
    let mining = |network: &Network| Config {
        miner_address: Some(
            ZcashAddress::from_pq_transparent(network.network_type(), data)
                .expect("a TCASH network"),
        ),
        ..Default::default()
    };

    for network in Network::iter_tcash() {
        assert!(
            check_miner_address(&network, &mining(&network)).is_ok(),
            "{network}"
        );
        for other in Network::iter_tcash().filter(|other| other.kind() != network.kind()) {
            let error = check_miner_address(&network, &mining(&other))
                .expect_err("another TCASH network's tcpq address is refused");
            assert!(
                error.to_string().contains("mining.miner_address"),
                "{network} {other}: {error}"
            );
        }
    }
}
