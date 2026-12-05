//! Fixed test vectors for zebra-network configuration.

use zebra_chain::{
    block::Height,
    parameters::{
        constants::magics,
        subsidy::FundingStreamReceiver,
        testnet::{self, ConfiguredFundingStreams},
        Magic, Network, NetworkUpgrade,
    },
};

use crate::{
    constants::{INBOUND_PEER_LIMIT_MULTIPLIER, OUTBOUND_PEER_LIMIT_MULTIPLIER},
    Config,
};

#[test]
fn parse_config_listen_addr() {
    let _init_guard = zebra_test::init();

    let fixtures = vec![
        ("listen_addr = '0.0.0.0'", "0.0.0.0:8233"),
        ("listen_addr = '0.0.0.0:9999'", "0.0.0.0:9999"),
        (
            "listen_addr = '0.0.0.0'\nnetwork = 'Testnet'",
            "0.0.0.0:18233",
        ),
        (
            "listen_addr = '0.0.0.0:8233'\nnetwork = 'Testnet'",
            "0.0.0.0:8233",
        ),
        ("listen_addr = '[::]'", "[::]:8233"),
        ("listen_addr = '[::]:9999'", "[::]:9999"),
        ("listen_addr = '[::]'\nnetwork = 'Testnet'", "[::]:18233"),
        (
            "listen_addr = '[::]:8233'\nnetwork = 'Testnet'",
            "[::]:8233",
        ),
        ("listen_addr = '[::1]:8233'", "[::1]:8233"),
        ("listen_addr = '[2001:db8::1]:8233'", "[2001:db8::1]:8233"),
    ];

    for (config, value) in fixtures {
        let config: Config = toml::from_str(config).unwrap();
        assert_eq!(config.listen_addr.to_string(), value);
    }
}

/// Make sure the peer connection limits are consistent with each other.
#[test]
fn ensure_peer_connection_limits_consistent() {
    let _init_guard = zebra_test::init();

    // Zebra should allow more inbound connections, to avoid connection exhaustion
    const {
        assert!(INBOUND_PEER_LIMIT_MULTIPLIER > OUTBOUND_PEER_LIMIT_MULTIPLIER);
    };

    let config = Config::default();

    assert!(
        config.peerset_inbound_connection_limit() - config.peerset_outbound_connection_limit()
            >= 50,
        "default config should allow more inbound connections, to avoid connection exhaustion",
    );
}

#[test]
fn testnet_params_serialization_roundtrip() {
    let _init_guard = zebra_test::init();

    let config = Config {
        network: testnet::Parameters::build()
            .with_network_magic(Magic([0; 4]))
            .unwrap()
            .with_disable_pow(true)
            .to_network()
            .expect("failed to build configured network"),
        initial_testnet_peers: [].into(),
        ..Config::default()
    };

    let serialized = toml::to_string(&config).unwrap();
    let deserialized: Config = toml::from_str(&serialized).unwrap();

    assert_eq!(config, deserialized);
}

#[test]
fn default_config_uses_ipv6() {
    let _init_guard = zebra_test::init();
    let config = Config::default();

    assert_eq!(config.listen_addr.to_string(), "[::]:8233");
    assert!(config.listen_addr.is_ipv6());
}

#[test]
fn funding_streams_serialization_roundtrip() {
    let _init_guard = zebra_test::init();

    let fs = testnet::Parameters::default()
        .funding_streams()
        .iter()
        .map(ConfiguredFundingStreams::from)
        .collect();

    let config = Config {
        network: testnet::Parameters::build()
            .with_network_magic(Magic([0; 4]))
            .unwrap()
            .with_funding_streams(fs)
            .to_network()
            .expect("failed to build configured network"),
        initial_testnet_peers: [].into(),
        ..Config::default()
    };

    let serialized = toml::to_string(&config).unwrap();
    let deserialized: Config = toml::from_str(&serialized).unwrap();

    assert_eq!(config, deserialized);
}

#[test]
fn empty_funding_streams_survive_configuration_roundtrip() {
    let _init_guard = zebra_test::init();
    let config = Config {
        network: testnet::Parameters::build()
            .with_network_magic(Magic([0; 4]))
            .unwrap()
            .with_funding_streams(Vec::new())
            .to_network()
            .unwrap(),
        initial_testnet_peers: [].into(),
        ..Config::default()
    };
    let deserialized: Config = toml::from_str(&toml::to_string(&config).unwrap()).unwrap();
    let Network::Testnet(params) = deserialized.network else {
        panic!("configured Testnet must stay a Testnet");
    };
    assert!(params.funding_streams().is_empty());

    let omitted: Config =
        toml::from_str("network = 'Testnet'\n[testnet_parameters]\ncheckpoints = true\n").unwrap();
    let Network::Testnet(params) = omitted.network else {
        panic!("configured Testnet must stay a Testnet");
    };
    assert_eq!(
        params.funding_streams(),
        testnet::Parameters::default().funding_streams(),
    );
}

#[test]
fn funding_stream_extension_rejects_zero_address_period() {
    let _init_guard = zebra_test::init();
    let config = r#"
network = "Testnet"
initial_testnet_peers = []
[testnet_parameters]
network_magic = [0, 0, 0, 0]
checkpoints = true
pre_blossom_halving_interval = 1
extend_funding_stream_addresses_as_required = true
"#;
    assert!(toml::from_str::<Config>(config).is_err());
}

/// Checks that a configured Testnet's temporary Orchard-disabling soft fork height
/// survives a serialization round-trip.
#[test]
fn temporary_orchard_disabling_soft_fork_height_serialization_roundtrip() {
    let _init_guard = zebra_test::init();

    let soft_fork_height = Height(2_000_000);

    let config = Config {
        network: testnet::Parameters::build()
            .with_network_magic(Magic([0; 4]))
            .unwrap()
            .with_temporary_orchard_disabling_soft_fork_height(soft_fork_height)
            .to_network()
            .expect("failed to build configured network"),
        initial_testnet_peers: [].into(),
        ..Config::default()
    };

    let serialized = toml::to_string(&config).unwrap();
    let deserialized: Config = toml::from_str(&serialized).unwrap();

    assert_eq!(config, deserialized);

    // The configured height must be preserved through the round-trip.
    let Network::Testnet(params) = &deserialized.network else {
        panic!("deserialized network must be a Testnet");
    };
    assert_eq!(
        params.temporary_orchard_disabling_soft_fork_height(),
        Some(soft_fork_height),
    );
}

/// Coalesced upgrades must not acquire earlier Regtest defaults after serialization.
#[test]
fn coincident_regtest_upgrades_preserve_activation_on_roundtrip() {
    let _init_guard = zebra_test::init();
    let config: Config = toml::from_str(
        "network = 'Regtest'\n\
         [testnet_parameters.activation_heights]\n\
         Overwinter = 10\n\
         NU7 = 10\n",
    )
    .unwrap();
    let restored: Config = toml::from_str(&toml::to_string(&config).unwrap()).unwrap();

    for network in [&config.network, &restored.network] {
        assert_eq!(
            NetworkUpgrade::current(network, Height(9)),
            NetworkUpgrade::Genesis
        );
        assert_eq!(
            NetworkUpgrade::current(network, Height(10)),
            NetworkUpgrade::Nu7
        );
    }
    assert_eq!(config, restored);
}

/// Checks that a Regtest configured to forbid unshielded coinbase spends survives a
/// serialization round-trip, and that the flag does not change the network's identity.
#[test]
fn regtest_should_allow_unshielded_coinbase_spends_serialization_roundtrip() {
    let _init_guard = zebra_test::init();

    let config = Config {
        network: Network::new_regtest(testnet::RegtestParameters {
            should_allow_unshielded_coinbase_spends: Some(false),
            ..Default::default()
        }),
        initial_testnet_peers: [].into(),
        ..Config::default()
    };

    // Forbidding unshielded coinbase spends must not stop the network from being Regtest.
    assert!(config.network.is_regtest());

    let serialized = toml::to_string(&config).unwrap();
    let deserialized: Config = toml::from_str(&serialized).unwrap();

    assert_eq!(config, deserialized);
    assert!(deserialized.network.is_regtest());

    let Network::Testnet(params) = &deserialized.network else {
        panic!("deserialized network must be Regtest");
    };
    assert!(!params.should_allow_unshielded_coinbase_spends());
}

/// Checks that the Regtest-only `should_allow_unshielded_coinbase_spends` knob is rejected
/// on a configured Testnet rather than silently ignored.
#[test]
fn should_allow_unshielded_coinbase_spends_rejected_on_testnet() {
    let _init_guard = zebra_test::init();

    let toml = "network = 'Testnet'\n\n[testnet_parameters]\nshould_allow_unshielded_coinbase_spends = true\n";
    let err = toml::from_str::<Config>(toml)
        .expect_err("configured Testnet must reject the Regtest-only field");

    assert!(
        err.to_string()
            .contains("should_allow_unshielded_coinbase_spends"),
        "unexpected error: {err}"
    );
}

/// A configured reissuance height must survive serialization and reject invalid boundaries.
#[test]
fn nsm_reissuance_configuration_is_validated() {
    let _init_guard = zebra_test::init();
    let configuration = |height| {
        format!(
            "network = 'Regtest'\n\
             [testnet_parameters]\n\
             nsm_reissuance_height = {height}\n\
             [testnet_parameters.activation_heights]\n\
             NU7 = 9\n"
        )
    };
    let config: Config = toml::from_str(&configuration(12)).unwrap();
    let config: Config = toml::from_str(&toml::to_string(&config).unwrap()).unwrap();
    let reserve = zebra_chain::amount::Amount::try_from(100_000_000).unwrap();
    assert_eq!(
        zebra_chain::parameters::subsidy::additional_block_subsidy(
            Height(11),
            &config.network,
            reserve
        )
        .zatoshis(),
        0,
    );
    assert!(
        zebra_chain::parameters::subsidy::additional_block_subsidy(
            Height(12),
            &config.network,
            reserve
        )
        .zatoshis()
            > 0
    );

    assert!(toml::from_str::<Config>(
        &configuration(12).replace("nsm_reissuance_height", "zip234_deployment_height")
    )
    .is_err());
    for height in [0, 8, u32::MAX] {
        assert!(toml::from_str::<Config>(&configuration(height)).is_err());
    }
    assert!(toml::from_str::<Config>(
        "network = 'Regtest'\n[testnet_parameters]\nnsm_reissuance_height = 12\n"
    )
    .is_err());
    let config: Config = toml::from_str(
        "network = 'Regtest'\n[testnet_parameters]\ninitial_nsm_value_balance = 100000000\n\
         [testnet_parameters.activation_heights]\nNU7 = 9\n",
    )
    .unwrap();
    assert_eq!(config.network.initial_nsm_value_balance(), reserve);
    let roundtrip: Config = toml::from_str(&toml::to_string(&config).unwrap()).unwrap();
    assert_eq!(roundtrip.network, config.network);
    assert_eq!(
        zebra_chain::parameters::subsidy::additional_block_subsidy(
            Height(9),
            &roundtrip.network,
            reserve
        )
        .zatoshis(),
        0,
    );
}

#[test]
fn public_nsm_seed_survives_config_roundtrip_and_rejects_override() {
    for (configuration, is_public_testnet) in [
        ("network = 'Testnet'", true),
        (
            "network = 'Testnet'\n[testnet_parameters]\ncheckpoints = true\ninitial_nsm_value_balance = 55768414957\n",
            true,
        ),
        (
            "network = 'Testnet'\n[testnet_parameters]\nnetwork_name = 'MyTestnet'\ncheckpoints = true\n",
            false,
        ),
    ] {
        let public: Config = toml::from_str(configuration).unwrap();
        let roundtrip: Config = toml::from_str(&toml::to_string(&public).unwrap()).unwrap();
        assert_eq!(public.network, roundtrip.network);
        assert_eq!(roundtrip.network.is_default_testnet(), is_public_testnet);
        assert_eq!(
            roundtrip.network.initial_nsm_value_balance().zatoshis(),
            55_768_414_957
        );
    }
    let configuration = |seed| {
        format!("network = 'Testnet'\n[testnet_parameters]\ninitial_nsm_value_balance = {seed}\n")
    };
    assert!(toml::from_str::<Config>(&configuration(0)).is_err());

    let private: Config = toml::from_str(
        "network = 'Testnet'\ninitial_testnet_peers = []\n[testnet_parameters]\ncheckpoints = true\nnetwork_magic = [0, 0, 0, 0]\ninitial_nsm_value_balance = 55768414957\n",
    )
    .unwrap();
    assert_eq!(
        private.network.initial_nsm_value_balance().zatoshis(),
        55_768_414_957,
    );
}

#[test]
fn incompatible_testnet_requires_isolated_magic() {
    let _init_guard = zebra_test::init();
    let uppercase_seed = Config::default()
        .initial_testnet_peers
        .first()
        .unwrap()
        .to_ascii_uppercase();

    // None of these peer lists can guarantee isolation from public Testnet.
    for peers in [format!("{uppercase_seed:?}"), String::new()] {
        let config = format!(
            "network = 'Testnet'\n\
             initial_testnet_peers = [{peers}]\n\
             [testnet_parameters]\n\
             checkpoints = true\n\
             temporary_orchard_disabling_soft_fork_height = 2000000\n"
        );
        assert!(toml::from_str::<Config>(&config).is_err());
        assert!(toml::from_str::<Config>(&format!(
            "{config}network_magic = {:?}\n",
            magics::TESTNET.0,
        ))
        .is_err());
    }

    let private: Config = toml::from_str(
        "network = 'Testnet'\n\
         initial_testnet_peers = ['127.0.0.1:18233']\n\
         [testnet_parameters]\n\
         checkpoints = true\n\
         network_magic = [0, 0, 0, 0]\n\
         temporary_orchard_disabling_soft_fork_height = 2000000\n",
    )
    .unwrap();
    assert_eq!(private.network.magic(), Magic([0; 4]));
    assert_eq!(private.network.initial_nsm_value_balance().zatoshis(), 0);
    let Network::Testnet(params) = private.network else {
        panic!("configured Testnet must stay a Testnet");
    };
    assert_eq!(
        params.temporary_orchard_disabling_soft_fork_height(),
        Some(Height(2_000_000)),
    );

    let public: Config = toml::from_str(&format!(
        "network = 'Testnet'\n\
         initial_testnet_peers = [{uppercase_seed:?}]\n\
         [testnet_parameters]\n\
         checkpoints = true\n\
         network_magic = {:?}\n",
        magics::TESTNET.0,
    ))
    .unwrap();
    assert_eq!(public.network, Network::new_default_testnet());
}

#[test]
fn legacy_public_testnet_overrides_require_migration() {
    let public: Config = toml::from_str(
        "network = 'Testnet'\ninitial_testnet_peers = []\n\
         [testnet_parameters]\ncheckpoints = true\n",
    )
    .unwrap();
    assert!(public.network.is_default_testnet());

    let mut without_nu7 = public.clone();
    let mut activation_heights: testnet::ConfiguredActivationHeights =
        public.network.activation_list().into();
    activation_heights.nu7 = None;
    without_nu7.network = testnet::Parameters::build()
        .with_activation_heights(activation_heights)
        .unwrap()
        .to_network()
        .unwrap();

    let mut legacy_funding = public.clone();
    let mut streams: Vec<ConfiguredFundingStreams> = public
        .network
        .all_funding_streams()
        .iter()
        .map(Into::into)
        .collect();
    streams
        .last_mut()
        .unwrap()
        .height_range
        .as_mut()
        .unwrap()
        .end = Height(4_476_000);
    legacy_funding.network = testnet::Parameters::build()
        .with_funding_streams(streams)
        .to_network()
        .unwrap();

    for legacy in [without_nu7, legacy_funding] {
        let mut serialized: toml::Value =
            toml::from_str(&toml::to_string(&legacy).unwrap()).unwrap();
        assert!(serialized.clone().try_into::<Config>().is_err());
        serialized["network"].as_table_mut().unwrap().insert(
            "network_magic".to_string(),
            toml::Value::Array([0, 0, 0, 0].into_iter().map(toml::Value::Integer).collect()),
        );
        let isolated: Config = serialized.try_into().unwrap();
        assert_eq!(isolated.network.magic(), Magic([0; 4]));
        assert!(!isolated.network.is_default_testnet());
    }
}

#[test]
fn empty_funding_ranges_allow_address_auto_extension() {
    for network in ["Testnet", "Regtest"] {
        let config: Config = toml::from_str(&format!(
            "network = '{network}'\n\
             initial_testnet_peers = []\n\
             [testnet_parameters]\n\
             checkpoints = {}\n\
             network_magic = [0, 0, 0, 0]\n\
             extend_funding_stream_addresses_as_required = true\n\
             funding_streams = [\
               {{ height_range = {{ start = 0, end = 0 }}, recipients = [{{ receiver = 'ECC', numerator = 7, addresses = [] }}] }},\
               {{ height_range = {{ start = 1, end = 2 }}, recipients = [{{ receiver = 'Deferred', numerator = 12 }}] }}\
             ]\n",
            network == "Testnet",
        ))
        .unwrap();
        assert!(config.network.funding_streams(Height(0)).is_none());
        assert_eq!(
            config
                .network
                .funding_streams(Height(1))
                .unwrap()
                .recipients()[&FundingStreamReceiver::Deferred]
                .numerator(),
            12,
        );
        assert!(
            config.network.all_funding_streams()[0].recipients()[&FundingStreamReceiver::Ecc]
                .addresses()
                .is_empty()
        );
    }
}

#[test]
fn empty_funding_streams_reject_legacy_declarations() {
    let _init_guard = zebra_test::init();

    for network in ["Testnet", "Regtest"] {
        let checkpoints = network == "Testnet";
        for legacy_field in ["pre_nu6_funding_streams", "post_nu6_funding_streams"] {
            let config = format!(
                "network = '{network}'\n\
                 initial_testnet_peers = []\n\
                 [testnet_parameters]\n\
                 checkpoints = {checkpoints}\n\
                 network_magic = [0, 0, 0, 0]\n\
                 funding_streams = []\n\
                 {legacy_field} = {{ height_range = {{ start = 1, end = 2 }}, recipients = [{{ receiver = 'Deferred', numerator = 1 }}] }}\n"
            );
            assert!(toml::from_str::<Config>(&config).is_err());

            // Omitting the new field must retain the requested legacy payout.
            let config: Config =
                toml::from_str(&config.replace("funding_streams = []\n", "")).unwrap();
            assert_eq!(
                config
                    .network
                    .funding_streams(Height(1))
                    .unwrap()
                    .recipients()[&FundingStreamReceiver::Deferred]
                    .numerator(),
                1,
            );
        }
    }
}

#[test]
fn legacy_funding_streams_combine_with_disjoint_nonempty_lists() {
    let _init_guard = zebra_test::init();

    for network in ["Testnet", "Regtest"] {
        let checkpoints = network == "Testnet";
        let config: Config = toml::from_str(&format!(
            "network = '{network}'\n\
             initial_testnet_peers = []\n\
             [testnet_parameters]\n\
             checkpoints = {checkpoints}\n\
             network_magic = [0, 0, 0, 0]\n\
             pre_nu6_funding_streams = {{ height_range = {{ start = 1, end = 4 }}, recipients = [{{ receiver = 'Deferred', numerator = 1 }}] }}\n\
             post_nu6_funding_streams = {{ height_range = {{ start = 4, end = 5 }}, recipients = [{{ receiver = 'Deferred', numerator = 2 }}] }}\n\
             funding_streams = [{{ height_range = {{ start = 5, end = 6 }}, recipients = [{{ receiver = 'Deferred', numerator = 3 }}] }}]\n"
        ))
        .unwrap();

        for (height, numerator) in [(3, 1), (4, 2), (5, 3)] {
            assert_eq!(
                config
                    .network
                    .funding_streams(Height(height))
                    .unwrap()
                    .recipients()[&FundingStreamReceiver::Deferred]
                    .numerator(),
                numerator,
            );
        }
    }
}

#[test]
fn legacy_post_nu6_defaults_do_not_depend_on_pre_nu6_streams() {
    let defaults = testnet::Parameters::default();
    let expected = &defaults.funding_streams()[1];

    for pre_nu6 in ["", "pre_nu6_funding_streams = {}\n"] {
        let config: Config = toml::from_str(&format!(
            "network = 'Testnet'\n\
             initial_testnet_peers = []\n\
             [testnet_parameters]\n\
             network_magic = [0, 0, 0, 0]\n\
             checkpoints = true\n\
             {pre_nu6}\
             post_nu6_funding_streams = {{}}\n"
        ))
        .unwrap();
        assert_eq!(
            config
                .network
                .funding_streams(expected.height_range().start),
            Some(expected),
        );
    }
}

#[test]
fn incompatible_testnet_rejects_public_seed_aliases() {
    for seed in [
        "DNSSEED.TESTNET.Z.CASH:18233",
        "dnsseed.testnet.z.cash.:18233",
        "DNSSEED.Z.CASH.:8233",
    ] {
        let config = format!(
            "network = 'Testnet'\n\
             initial_testnet_peers = ['{seed}']\n\
             [testnet_parameters]\n\
             network_magic = [0, 0, 0, 0]\n\
             checkpoints = true\n\
             disable_pow = true\n"
        );
        assert!(toml::from_str::<Config>(&config).is_err(), "{seed}");
    }
}

#[test]
fn configured_testnets_have_isolated_peer_caches() {
    let cache = crate::config::CacheDir::custom_path("cache");
    let networks = [0, 1].map(|byte| {
        testnet::Parameters::build()
            .with_network_magic(Magic([byte; 4]))
            .unwrap()
            .to_network()
            .unwrap()
    });
    assert_ne!(
        cache.peer_cache_file_path(&networks[0]),
        cache.peer_cache_file_path(&networks[1]),
    );
    for network in networks {
        assert_ne!(
            cache.peer_cache_file_path(&network),
            cache.peer_cache_file_path(&Network::new_default_testnet()),
        );
    }
}

#[tokio::test]
async fn regtest_skips_public_seed_resolution() {
    let mut config = Config {
        network: Network::new_regtest(Default::default()),
        ..Config::default()
    };
    assert!(config.initial_peer_hostnames().is_empty());
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(1), config.initial_peers())
            .await
            .unwrap()
            .is_empty()
    );

    config
        .initial_testnet_peers
        .insert("127.0.0.1:18233".into());
    let peers = tokio::time::timeout(std::time::Duration::from_secs(1), config.initial_peers())
        .await
        .unwrap();
    assert_eq!(peers, ["127.0.0.1:18233".parse().unwrap()].into());
}

/// Test that failing DNS doesn't stop Zebra loading its cached peers.
#[tokio::test(start_paused = true)]
async fn failing_dns_returns_cached_peers() {
    let _init_guard = zebra_test::init();

    let peer_cache_dir =
        tempfile::tempdir().expect("creating a temporary cache directory should succeed");
    let config = Config {
        cache_dir: crate::config::CacheDir::custom_path(peer_cache_dir.path()),
        // The `.invalid` top-level domain never resolves.
        initial_mainnet_peers: ["dns-failure.invalid:8233".to_string()].into(),
        ..Config::default()
    };
    let cached_peers: std::collections::HashSet<crate::PeerSocketAddr> =
        ["127.1.1.1:8233", "127.1.1.2:8233"]
            .into_iter()
            .map(|addr| addr.parse().expect("test peer addresses are valid"))
            .collect();
    config
        .update_peer_cache(cached_peers.clone())
        .await
        .expect("writing the temporary peer cache should succeed");

    let peers = tokio::time::timeout(
        crate::constants::DNS_LOOKUP_TIMEOUT * 3,
        config.initial_peers(),
    )
    .await
    .expect("initial peers are returned without retrying DNS when there are cached peers");

    assert_eq!(peers, cached_peers);
}

#[test]
fn initial_peer_metric_labels_only_name_default_seeders() {
    use super::super::seed_metric_label;

    assert_eq!(
        seed_metric_label("dnsseed.z.cash:8233"),
        "dnsseed.z.cash:8233"
    );
    assert_eq!(
        seed_metric_label("testnet.seeder.zfnd.org:18233"),
        "testnet.seeder.zfnd.org:18233"
    );
    assert_eq!(seed_metric_label("seed.example.internal:18233"), "custom");
    assert_eq!(seed_metric_label("100.64.0.1:18233"), "custom");

    // Near misses of a default seeder are custom entries too.
    for near_miss in [
        "DNSSEED.Z.CASH:8233",
        "dnsseed.z.cash.:8233",
        "dnsseed.z.cash:18233",
        "dnsseed.z.cash:8233x",
    ] {
        assert_eq!(seed_metric_label(near_miss), "custom", "{near_miss}");
    }
}

/// Compact block relay is negotiated with the option name and service bit that Zebra
/// 7.2.0-beta.1 and the draft Compact Block Relay ZIP use, and it is off by default.
///
/// Zebra rejects unknown configuration fields, and peers ignore service bits they don't know, so
/// another name or bit would stop this node negotiating compact relay with those nodes.
#[test]
fn compact_block_relay_uses_the_zip_service_bit_and_option_name() {
    let _init_guard = zebra_test::init();

    assert_eq!(
        crate::protocol::external::types::PeerServices::NODE_COMPACT_BLOCKS.bits(),
        1 << 16,
    );

    assert!(!Config::default().compact_block_relay);

    let config: Config =
        toml::from_str("compact_block_relay = true").expect("the option has this name");
    assert!(config.compact_block_relay);

    toml::from_str::<Config>("experimental_early_block_relay = true")
        .expect_err("the experimental option name is not accepted");
}

/// TCASH networks are configured by name, round-trip through TOML, and use their default ports.
#[test]
fn tcash_network_config_roundtrip() {
    let _init_guard = zebra_test::init();

    for (name, network, port) in [
        ("TcashMainnet", Network::new_tcash_mainnet(), 8533),
        ("TcashTestnet", Network::new_tcash_testnet(), 18533),
        ("TcashRegtest", Network::new_tcash_regtest(), 18544),
    ] {
        let config: Config =
            toml::from_str(&format!("network = '{name}'\nlisten_addr = '0.0.0.0'")).unwrap();
        assert_eq!(config.network, network, "{name}");
        assert_eq!(config.listen_addr.port(), port, "{name}");

        let serialized = toml::to_string(&config).unwrap();
        assert!(
            serialized.contains(&format!("network = \"{name}\"")),
            "{serialized}"
        );
        assert!(!serialized.contains("testnet_parameters"), "{serialized}");
        let deserialized: Config = toml::from_str(&serialized).unwrap();
        assert_eq!(config, deserialized, "{name}");

        let default_config = Config {
            network: network.clone(),
            ..Config::default()
        };
        let deserialized: Config =
            toml::from_str(&toml::to_string(&default_config).unwrap()).unwrap();
        assert_eq!(deserialized.network, network, "{name}");
    }
}

/// TCASH network parameters are fixed, so configured Testnet parameters are rejected.
#[test]
fn tcash_network_rejects_testnet_parameters() {
    let _init_guard = zebra_test::init();

    for name in ["TcashMainnet", "TcashTestnet", "TcashRegtest"] {
        for parameters in [
            "[testnet_parameters]\n",
            "[testnet_parameters]\ndisable_pow = true\n",
            "[testnet_parameters]\nnetwork_magic = [1, 2, 3, 4]\n",
        ] {
            let err = toml::from_str::<Config>(&format!("network = '{name}'\n{parameters}"))
                .expect_err("TCASH parameters are not configurable");
            assert!(
                err.to_string()
                    .contains("TCASH network parameters are fixed"),
                "{name}: {err}"
            );
        }
    }

    // Configured Testnets can't use TCASH magics.
    for magic in [
        magics::TCASH_MAINNET,
        magics::TCASH_TESTNET,
        magics::TCASH_REGTEST,
    ] {
        let config = format!(
            "network = 'Testnet'\n[testnet_parameters]\nnetwork_name = 'Custom'\nnetwork_magic = {:?}\n",
            magic.0
        );
        assert!(toml::from_str::<Config>(&config).is_err(), "{magic:?}");
    }
}

/// TCASH networks never use Zcash's default DNS seeders, but do use configured peers (and, on
/// TCASH Testnet, TCASH's own default seeder in their place).
#[test]
fn tcash_networks_never_use_zcash_seeders() {
    use super::super::is_default_initial_peer;

    let _init_guard = zebra_test::init();

    for network in Network::iter_tcash() {
        // Only TCASH Testnet has default seeders so far (TCASH Mainnet hasn't launched).
        let tcash_seeders: Vec<String> = if network == Network::new_tcash_testnet() {
            vec!["testnet.seeder.tcash.one:18533".to_string()]
        } else {
            Vec::new()
        };

        let config = Config {
            network: network.clone(),
            ..Config::default()
        };
        let peers = config.initial_peer_hostnames();
        assert!(
            !peers.iter().any(|peer| is_default_initial_peer(peer)),
            "{network}: {peers:?}"
        );
        assert_eq!(
            peers.into_iter().collect::<Vec<_>>(),
            tcash_seeders,
            "{network}"
        );

        let custom_peer = "tcash-peer.example:8533".to_string();
        let config = Config {
            network: network.clone(),
            initial_mainnet_peers: [custom_peer.clone(), "dnsseed.z.cash:8233".to_string()]
                .into_iter()
                .collect(),
            initial_testnet_peers: [
                custom_peer.clone(),
                "dnsseed.testnet.z.cash:18233".to_string(),
            ]
            .into_iter()
            .collect(),
            ..Config::default()
        };
        assert_eq!(
            config
                .initial_peer_hostnames()
                .into_iter()
                .collect::<Vec<_>>(),
            [custom_peer]
                .into_iter()
                .chain(tcash_seeders)
                .collect::<Vec<_>>(),
            "{network}"
        );
    }
}

/// A TCASH Testnet node with the default config gets the TCASH Testnet seeder, and nothing else.
/// TCASH Mainnet (not launched) and TCASH Regtest get no seeder, and Zcash networks keep exactly
/// Zcash's default seeders.
#[test]
fn default_config_tcash_testnet_node_uses_the_tcash_testnet_seeder() {
    let _init_guard = zebra_test::init();

    let peers_of = |network: Network| {
        Config {
            network,
            ..Config::default()
        }
        .initial_peer_hostnames()
        .into_iter()
        .collect::<Vec<_>>()
    };

    assert_eq!(
        peers_of(Network::new_tcash_testnet()),
        vec!["testnet.seeder.tcash.one:18533".to_string()],
    );
    assert!(peers_of(Network::new_tcash_mainnet()).is_empty());
    assert!(peers_of(Network::new_tcash_regtest()).is_empty());

    assert_eq!(
        peers_of(Network::Mainnet),
        [
            "dnsseed.str4d.xyz:8233",
            "dnsseed.z.cash:8233",
            "mainnet.seeder.shieldedinfra.net:8233",
            "mainnet.seeder.zfnd.org:8233",
            "seeder.zec.rocks:8233",
        ]
        .map(String::from)
        .to_vec(),
    );
    assert_eq!(
        peers_of(Network::new_default_testnet()),
        [
            "dnsseed.testnet.z.cash:18233",
            "seeder.testnet.zec.rocks:18233",
            "testnet.seeder.zfnd.org:18233",
        ]
        .map(String::from)
        .to_vec(),
    );
}

/// TCASH networks take their default DNS seeders from TCASH's own lists: Zcash's default seeders
/// in a configured list stand for them, and a list without Zcash's defaults is used as configured.
#[test]
fn tcash_default_seeders_replace_zcash_defaults() {
    use super::super::tcash_initial_peer_hostnames;

    let _init_guard = zebra_test::init();

    // Stand-in seeder lists, so the rules are tested independently of the real lists.
    let tcash_seeders = ["seed-a.tcash.example:18533", "seed-b.tcash.example:18533"];
    let custom_peer = "tcash-peer.example:18533".to_string();
    let as_vec = |peers: indexmap::IndexSet<String>| peers.into_iter().collect::<Vec<_>>();

    // The default config lists Zcash's seeders: they become the TCASH seeders.
    let default_peers = Config::default().initial_testnet_peers;
    assert_eq!(
        as_vec(tcash_initial_peer_hostnames(&default_peers, &tcash_seeders)),
        tcash_seeders.map(String::from).to_vec(),
    );

    // Any one Zcash default (with case, trailing dot or port differences) also means "the defaults",
    // and configured peers come first.
    let configured = [custom_peer.clone(), "DNSSEED.testnet.z.cash.:1".to_string()]
        .into_iter()
        .collect();
    assert_eq!(
        as_vec(tcash_initial_peer_hostnames(&configured, &tcash_seeders)),
        [custom_peer.clone()]
            .into_iter()
            .chain(tcash_seeders.map(String::from))
            .collect::<Vec<_>>(),
    );

    // A configured TCASH seeder isn't duplicated.
    let configured = [
        tcash_seeders[1].to_string(),
        "dnsseed.z.cash:8233".to_string(),
    ]
    .into_iter()
    .collect();
    assert_eq!(
        as_vec(tcash_initial_peer_hostnames(&configured, &tcash_seeders)),
        vec![tcash_seeders[1].to_string(), tcash_seeders[0].to_string()],
    );

    // Lists without Zcash's defaults are used as configured: custom peers only, or no peers.
    let configured = [custom_peer.clone()].into_iter().collect();
    assert_eq!(
        as_vec(tcash_initial_peer_hostnames(&configured, &tcash_seeders)),
        vec![custom_peer],
    );
    assert!(tcash_initial_peer_hostnames(&Default::default(), &tcash_seeders).is_empty());
}

/// TCASH's default seeders use their network's default port, are distinct from Zcash's, and are
/// used by the public API: TCASH Mainnet and Testnet use them by default, TCASH Regtest never does.
#[test]
fn tcash_default_seeders_are_used_by_tcash_networks_only() {
    use super::super::{
        is_default_initial_peer, is_tcash_default_seeder, DEFAULT_TCASH_MAINNET_PEERS,
        DEFAULT_TCASH_TESTNET_PEERS,
    };

    let _init_guard = zebra_test::init();

    for (seeders, port) in [
        (&DEFAULT_TCASH_MAINNET_PEERS[..], 8533),
        (&DEFAULT_TCASH_TESTNET_PEERS[..], 18533),
    ] {
        for seeder in seeders {
            assert!(seeder.ends_with(&format!(":{port}")), "{seeder}");
            assert!(!is_default_initial_peer(seeder), "{seeder}");
            assert!(is_tcash_default_seeder(seeder), "{seeder}");
        }
    }
    assert!(!is_tcash_default_seeder("tcash-peer.example:18533"));

    let as_vec = |config: &Config| {
        config
            .initial_peer_hostnames()
            .into_iter()
            .collect::<Vec<_>>()
    };
    let expected = [
        (
            Network::new_tcash_mainnet(),
            DEFAULT_TCASH_MAINNET_PEERS.map(String::from).to_vec(),
        ),
        (
            Network::new_tcash_testnet(),
            DEFAULT_TCASH_TESTNET_PEERS.map(String::from).to_vec(),
        ),
        (Network::new_tcash_regtest(), Vec::new()),
    ];
    for (network, expected) in expected {
        let config = Config {
            network: network.clone(),
            ..Config::default()
        };
        assert_eq!(as_vec(&config), expected, "{network}");

        // TCASH Regtest drops public seeders even when they are configured explicitly.
        if network.is_regtest() {
            let config = Config {
                network: network.clone(),
                initial_testnet_peers: DEFAULT_TCASH_TESTNET_PEERS
                    .iter()
                    .chain(&DEFAULT_TCASH_MAINNET_PEERS)
                    .map(|seeder| seeder.to_string())
                    .chain(["127.0.0.1:18544".to_string()])
                    .collect(),
                ..Config::default()
            };
            assert_eq!(as_vec(&config), vec!["127.0.0.1:18544".to_string()]);
        }
    }

    // Zcash networks keep Zcash's default seeders.
    let config = Config::default();
    assert_eq!(
        config.initial_peer_hostnames(),
        config.initial_mainnet_peers
    );
    let config = Config {
        network: Network::new_default_testnet(),
        ..Config::default()
    };
    assert_eq!(
        config.initial_peer_hostnames(),
        config.initial_testnet_peers
    );
}

/// TB18a: a config that leaves `max_connections_per_ip` out (or sets it to 0) uses its network's
/// default: 1 on Zcash networks (upstream), 8 on TCASH networks. An explicit value is kept.
#[test]
fn max_connections_per_ip_default_follows_the_network() {
    use crate::{
        config::default_max_connections_per_ip,
        constants::{DEFAULT_MAX_CONNS_PER_IP, DEFAULT_TCASH_MAX_CONNS_PER_IP},
    };

    let _init_guard = zebra_test::init();

    assert_eq!(DEFAULT_MAX_CONNS_PER_IP, 1);
    assert_eq!(DEFAULT_TCASH_MAX_CONNS_PER_IP, 8);
    assert_eq!(Config::default().max_connections_per_ip, 1);

    for (name, expected) in [
        ("Mainnet", 1),
        ("Testnet", 1),
        ("Regtest", 1),
        ("TcashMainnet", 8),
        ("TcashTestnet", 8),
        ("TcashRegtest", 8),
    ] {
        let config: Config = toml::from_str(&format!("network = '{name}'")).unwrap();
        assert_eq!(config.max_connections_per_ip, expected, "{name}: omitted");
        assert_eq!(
            default_max_connections_per_ip(&config.network),
            expected,
            "{name}"
        );

        let config: Config =
            toml::from_str(&format!("network = '{name}'\nmax_connections_per_ip = 0")).unwrap();
        assert_eq!(config.max_connections_per_ip, expected, "{name}: zero");

        for explicit in [1, 3] {
            let config: Config = toml::from_str(&format!(
                "network = '{name}'\nmax_connections_per_ip = {explicit}"
            ))
            .unwrap();
            assert_eq!(config.max_connections_per_ip, explicit, "{name}: explicit");

            // An explicit value survives a round trip.
            let deserialized: Config = toml::from_str(&toml::to_string(&config).unwrap()).unwrap();
            assert_eq!(deserialized.max_connections_per_ip, explicit, "{name}");
        }
    }

    // The peer set limits that bound the total number of peers don't change with the network.
    let tcash = Config {
        network: Network::new_tcash_testnet(),
        max_connections_per_ip: DEFAULT_TCASH_MAX_CONNS_PER_IP,
        ..Config::default()
    };
    assert_eq!(
        tcash.peerset_inbound_connection_limit(),
        Config::default().peerset_inbound_connection_limit()
    );
    assert!(DEFAULT_TCASH_MAX_CONNS_PER_IP < tcash.peerset_inbound_connection_limit());
}
