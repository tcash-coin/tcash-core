//! Tests for the TCASH genesis blocks and their builder.

use zcash_script::{opcode::Evaluable, pattern::push_num};

use crate::{
    amount::{Amount, NonNegative},
    block::{merkle, Height},
    parameters::{tcash::TcashKind, Network, NetworkUpgrade, GENESIS_PREVIOUS_BLOCK_HASH},
    serialization::ZcashSerialize,
    transparent::{
        self,
        serialize::{
            is_genesis_coinbase_script, parse_coinbase_height, GENESIS_COINBASE_SCRIPT_SIG,
        },
    },
    work::difficulty::ParameterDifficulty,
};

use super::*;

/// The TCASH networks that have an embedded genesis block.
fn embedded() -> impl Iterator<Item = (TcashKind, GenesisInputs<'static>, Arc<Block>)> {
    [TcashKind::Testnet, TcashKind::Regtest]
        .into_iter()
        .map(|kind| {
            (
                kind,
                genesis_inputs(kind).expect("TCASH Testnet and Regtest have genesis inputs"),
                genesis_block(kind).expect("TCASH Testnet and Regtest have genesis blocks"),
            )
        })
}

/// The embedded genesis blocks parse, re-serialize to the same bytes, and their hashes are the
/// networks' genesis hashes and the genesis checkpoints.
#[test]
fn embedded_genesis_blocks_match_network_genesis_hashes() {
    let _init_guard = zebra_test::init();

    for (kind, _, block) in embedded() {
        let network = Network::new_tcash(kind);
        let hash = block.hash();

        assert_eq!(hash, network.genesis_hash(), "{network}");
        assert_eq!(hash, kind.genesis_hash(), "{network}");
        assert_eq!(
            network.checkpoint_list().hash(Height(0)),
            Some(hash),
            "{network} genesis checkpoint"
        );
        // TCASH Testnet ships a longer list (audit T5, tested in
        // `tcash_testnet_checkpoints_are_the_shipped_list`); Regtest stays genesis-only.
        match kind {
            TcashKind::Testnet => assert!(network.checkpoint_list().max_height() > Height(0)),
            TcashKind::Regtest => assert_eq!(
                network.checkpoint_list().max_height(),
                Height(0),
                "{network} checkpoints stay genesis-only"
            ),
            TcashKind::Mainnet => unreachable!("TCASH Mainnet has no embedded genesis block"),
        }

        let embedded_hex = match kind {
            TcashKind::Testnet => include_str!("../block-tcash-testnet-0.txt"),
            TcashKind::Regtest => include_str!("../block-tcash-regtest-0.txt"),
            TcashKind::Mainnet => unreachable!("TCASH Mainnet has no embedded genesis block"),
        };
        assert_eq!(
            hex::encode(
                block
                    .zcash_serialize_to_vec()
                    .expect("vec serialization works")
            ),
            embedded_hex.trim(),
            "{network} genesis block round-trips"
        );
    }

    // The displayed hashes, as recorded in INPUTS.md.
    assert_eq!(
        tcash_testnet_genesis_block().hash().to_string(),
        "01b75ead243807526a8a7fd722bef3a50dc00992ae79169d42b05e063d2c0ac0"
    );
    assert_eq!(
        tcash_regtest_genesis_block().hash().to_string(),
        "8d4917d2bc2eab1295747ab06a0a79db149bf3e48eaaad7f543965a5b0b1c680"
    );
}

/// TCASH Mainnet has no genesis block yet, and its genesis hash is still the placeholder.
#[test]
fn tcash_mainnet_has_no_genesis_block_yet() {
    let _init_guard = zebra_test::init();

    assert!(genesis_inputs(TcashKind::Mainnet).is_none());
    assert!(genesis_block(TcashKind::Mainnet).is_none());
    assert_eq!(
        Network::new_tcash_mainnet().genesis_hash(),
        crate::block::Hash([0x7c; 32])
    );
}

/// The embedded genesis blocks have the structure in the module documentation, and create no
/// value.
#[test]
fn embedded_genesis_blocks_have_the_documented_structure() {
    let _init_guard = zebra_test::init();

    for (kind, inputs, block) in embedded() {
        let network = Network::new_tcash(kind);
        let header = &block.header;

        // Header.
        assert_eq!(header.version, 4, "{network}");
        assert_eq!(header.previous_block_hash, GENESIS_PREVIOUS_BLOCK_HASH);
        assert_eq!(*header.commitment_bytes, [0; 32], "{network}");
        assert_eq!(header.time.timestamp(), i64::from(inputs.time), "{network}");
        assert_eq!(
            header.difficulty_threshold,
            network.target_difficulty_limit().to_compact(),
            "{network}"
        );
        assert_eq!(
            header.merkle_root,
            block.transactions.iter().collect::<merkle::Root>(),
            "{network}"
        );
        assert_eq!(
            NetworkUpgrade::current(&network, Height(0)),
            NetworkUpgrade::Genesis,
            "{network}"
        );
        assert!(matches!(
            block.commitment(&network),
            Ok(crate::block::Commitment::PreSaplingReserved(bytes)) if bytes == [0; 32]
        ));

        // One version 1 coinbase transaction.
        assert_eq!(block.transactions.len(), 1, "{network}");
        let coinbase = &block.transactions[0];
        assert_eq!(coinbase.version(), 1, "{network}");
        assert!(!coinbase.is_overwintered(), "{network}");
        assert!(coinbase.is_coinbase(), "{network}");
        assert_eq!(block.coinbase_height(), Some(Height(0)), "{network}");

        let script = genesis_coinbase_script(inputs.headline).expect("valid headline");
        let inputs_ = coinbase.inputs();
        assert_eq!(inputs_.len(), 1, "{network}");
        assert!(matches!(
            &inputs_[0],
            transparent::Input::Coinbase { height: Height(0), data, sequence: u32::MAX }
                if *data == script
        ));
        assert_eq!(inputs_[0].coinbase_script(), Some(script.clone()));
        assert_eq!(script[0], OP_0);
        assert_eq!(&script[2..], inputs.headline.as_bytes());

        // Exactly one zero-value `OP_RETURN` output.
        let outputs = coinbase.outputs();
        assert_eq!(outputs.len(), 1, "{network}");
        assert_eq!(
            outputs[0].value(),
            Amount::<NonNegative>::zero(),
            "{network}"
        );
        assert_eq!(
            outputs[0].lock_script.as_raw_bytes(),
            [OP_RETURN],
            "{network}"
        );

        // No shielded data.
        assert!(!coinbase.has_shielded_data(), "{network}");
        assert_eq!(coinbase.joinsplit_count(), 0, "{network}");

        // The coinbase transaction bytes are exactly the builder's.
        assert_eq!(
            coinbase
                .zcash_serialize_to_vec()
                .expect("vec serialization works"),
            genesis_coinbase_transaction(inputs.headline).expect("valid headline"),
            "{network}"
        );
    }
}

/// The builder regenerates the embedded TCASH Regtest genesis block from its recorded inputs,
/// without solving Equihash.
#[test]
fn builder_regenerates_embedded_regtest_genesis_block() {
    let _init_guard = zebra_test::init();

    let bytes = build_genesis_block(&TCASH_REGTEST_GENESIS_INPUTS).expect("valid inputs");
    assert_eq!(
        bytes,
        tcash_regtest_genesis_block()
            .zcash_serialize_to_vec()
            .expect("vec serialization works")
    );

    // Its solution is 36 zero bytes, and its nonce is the recorded nonce.
    let block = tcash_regtest_genesis_block();
    assert_eq!(block.header.solution, Solution::Regtest([0; 36]));
    assert_eq!(*block.header.nonce, nonce_bytes(0));
}

/// The builder regenerates the embedded TCASH Testnet genesis block from its recorded inputs.
///
/// This runs the Equihash solver from the recorded starting nonce, so it needs the
/// `internal-miner` feature and takes a few seconds in release builds.
#[cfg(feature = "internal-miner")]
#[test]
fn builder_regenerates_embedded_testnet_genesis_block() {
    let _init_guard = zebra_test::init();

    let bytes = build_genesis_block(&TCASH_TESTNET_GENESIS_INPUTS).expect("valid inputs");
    assert_eq!(
        bytes,
        tcash_testnet_genesis_block()
            .zcash_serialize_to_vec()
            .expect("vec serialization works")
    );
}

/// Without the solver, the builder refuses to build the TCASH Mainnet and Testnet genesis blocks
/// rather than returning an unsolved block.
#[cfg(not(feature = "internal-miner"))]
#[test]
fn builder_needs_the_solver_on_tcash_mainnet_and_testnet() {
    let _init_guard = zebra_test::init();

    for kind in [TcashKind::Mainnet, TcashKind::Testnet] {
        let inputs = GenesisInputs {
            kind,
            ..TCASH_TESTNET_GENESIS_INPUTS
        };
        assert_eq!(
            build_genesis_block(&inputs),
            Err(GenesisError::SolverUnavailable(kind))
        );
    }
}

/// The TCASH Testnet genesis Equihash solution is valid with the TCASH personalization only, and
/// its hash meets its `nBits`.
#[test]
fn testnet_genesis_pow_is_tcash_only() {
    let _init_guard = zebra_test::init();

    let block = tcash_testnet_genesis_block();
    let header = &block.header;

    assert!(matches!(header.solution, Solution::Common(_)));
    assert!(
        block.hash()
            <= header
                .difficulty_threshold
                .to_expanded()
                .expect("valid difficulty")
    );

    for network in Network::iter_tcash() {
        if network.tcash_kind() != Some(TcashKind::Regtest) {
            header
                .solution
                .check(header, &network)
                .unwrap_or_else(|error| panic!("valid on {network}: {error:?}"));
        }
    }
    for network in [
        Network::Mainnet,
        Network::new_default_testnet(),
        Network::new_regtest(Default::default()),
    ] {
        assert!(
            header.solution.check(header, &network).is_err(),
            "invalid on {network}"
        );
    }
}

/// The builder's coinbase script and transaction encoding, and its headline checks.
#[test]
fn genesis_coinbase_script_encoding() {
    let _init_guard = zebra_test::init();

    // `OP_0` is the minimal encoding of height 0.
    assert_eq!(push_num(0).to_bytes(), [OP_0]);

    assert_eq!(
        genesis_coinbase_script("ab").expect("valid headline"),
        [0x00, 0x02, b'a', b'b']
    );
    let longest = "x".repeat(MAX_HEADLINE_LEN);
    assert_eq!(
        genesis_coinbase_script(&longest)
            .expect("valid headline")
            .len(),
        MAX_HEADLINE_LEN + 2
    );

    for invalid in [
        "".to_string(),
        "x".repeat(MAX_HEADLINE_LEN + 1),
        "tab\there".to_string(),
        "non-ascii é".to_string(),
    ] {
        assert_eq!(
            genesis_coinbase_script(&invalid),
            Err(GenesisError::InvalidHeadline),
            "{invalid:?}"
        );
        assert_eq!(
            build_genesis_block(&GenesisInputs {
                headline: &invalid,
                ..TCASH_REGTEST_GENESIS_INPUTS
            }),
            Err(GenesisError::InvalidHeadline)
        );
    }

    // Same inputs, same bytes; any changed input changes the bytes.
    let base = build_genesis_block(&TCASH_REGTEST_GENESIS_INPUTS).expect("valid inputs");
    assert_eq!(
        base,
        build_genesis_block(&TCASH_REGTEST_GENESIS_INPUTS).expect("valid inputs")
    );
    for changed in [
        GenesisInputs {
            headline: "TCASH Regtest genesis!",
            ..TCASH_REGTEST_GENESIS_INPUTS
        },
        GenesisInputs {
            time: TCASH_REGTEST_GENESIS_INPUTS.time + 1,
            ..TCASH_REGTEST_GENESIS_INPUTS
        },
        GenesisInputs {
            start_nonce: 1,
            ..TCASH_REGTEST_GENESIS_INPUTS
        },
    ] {
        assert_ne!(
            base,
            build_genesis_block(&changed).expect("valid inputs"),
            "{changed:?}"
        );
    }
}

/// Zebra recognises exactly Zcash's genesis coinbase script and the embedded TCASH ones as height
/// 0 coinbase scripts. Before Z7, Zebra rejected the TCASH ones as invalid BIP-34 heights.
#[test]
fn genesis_coinbase_script_recognition() {
    let _init_guard = zebra_test::init();

    assert!(is_genesis_coinbase_script(&GENESIS_COINBASE_SCRIPT_SIG));

    for (_, inputs, _) in embedded() {
        let script = genesis_coinbase_script(inputs.headline).expect("valid headline");
        assert!(is_genesis_coinbase_script(&script));
        assert!(is_tcash_genesis_coinbase_script(&script));
        // The height parser that Zebra uses for every other coinbase script rejects it.
        assert!(parse_coinbase_height(&script).is_err());
    }
    assert!(!is_tcash_genesis_coinbase_script(
        &GENESIS_COINBASE_SCRIPT_SIG
    ));

    // Other `OP_0` scripts, including other headlines, prefixes and extensions of the embedded
    // scripts, are not genesis scripts.
    let testnet =
        genesis_coinbase_script(TCASH_TESTNET_GENESIS_INPUTS.headline).expect("valid headline");
    let mut extended = testnet.clone();
    extended.push(0);
    for script in [
        genesis_coinbase_script("TCASH Mainnet genesis").expect("valid headline"),
        testnet[..testnet.len() - 1].to_vec(),
        extended,
        vec![OP_0, OP_0],
        vec![],
    ] {
        assert!(!is_genesis_coinbase_script(&script), "{script:?}");
    }
}
