use crate::{
    block::{Block, MAX_BLOCK_BYTES},
    parameters::Network,
    serialization::{
        CompactSizeMessage, SerializationError, ZcashDeserialize, ZcashDeserializeInto,
        ZcashSerialize,
    },
    work::equihash::{Solution, SOLUTION_SIZE},
};

use super::super::*;

/// Includes the 32-byte nonce.
const EQUIHASH_SOLUTION_BLOCK_OFFSET: usize = equihash::Solution::INPUT_LENGTH + 32;

/// Includes the 3-byte equihash length field.
const BLOCK_HEADER_LENGTH: usize = EQUIHASH_SOLUTION_BLOCK_OFFSET + 3 + equihash::SOLUTION_SIZE;

#[test]
fn equihash_solution_test_vectors() {
    let _init_guard = zebra_test::init();

    for block in zebra_test::vectors::BLOCKS.iter() {
        let solution_bytes = &block[EQUIHASH_SOLUTION_BLOCK_OFFSET..BLOCK_HEADER_LENGTH];

        let solution = solution_bytes
            .zcash_deserialize_into::<equihash::Solution>()
            .expect("Test vector EquihashSolution should deserialize");

        let mut data = Vec::new();
        solution
            .zcash_serialize(&mut data)
            .expect("Test vector EquihashSolution should serialize");

        assert_eq!(solution_bytes.len(), data.len());
        assert_eq!(solution_bytes, data.as_slice());
    }
}

#[test]
fn equihash_solution_test_vectors_are_valid() -> color_eyre::eyre::Result<()> {
    let _init_guard = zebra_test::init();

    for block in zebra_test::vectors::BLOCKS.iter() {
        let block =
            Block::zcash_deserialize(&block[..]).expect("block test vector should deserialize");

        block
            .header
            .solution
            .check(&block.header, &Network::Mainnet)?;
    }

    Ok(())
}

static EQUIHASH_SIZE_TESTS: &[usize] = &[
    0,
    1,
    SOLUTION_SIZE - 1,
    SOLUTION_SIZE,
    SOLUTION_SIZE + 1,
    (MAX_BLOCK_BYTES - 1) as usize,
    MAX_BLOCK_BYTES as usize,
];

#[test]
fn equihash_solution_size_field() {
    let _init_guard = zebra_test::init();

    for size in EQUIHASH_SIZE_TESTS.iter().copied() {
        let mut data = Vec::new();

        let size: CompactSizeMessage = size
            .try_into()
            .expect("test size fits in MAX_PROTOCOL_MESSAGE_LEN");
        size.zcash_serialize(&mut data)
            .expect("CompactSize should serialize");
        data.resize(data.len() + SOLUTION_SIZE, 0);

        let result = Solution::zcash_deserialize(data.as_slice());
        if size == SOLUTION_SIZE.try_into().unwrap() {
            result.expect("Correct size field in EquihashSolution should deserialize");
        } else {
            result.expect_err("Wrong size field in EquihashSolution should fail on deserialize");
        }
    }
}

#[test]
fn equihash_solution_rejects_oversize_compactsize_before_allocating() {
    let _init_guard = zebra_test::init();

    let mut data = Vec::new();
    let oversize: CompactSizeMessage = (SOLUTION_SIZE + 1)
        .try_into()
        .expect("fits in MAX_PROTOCOL_MESSAGE_LEN");
    oversize
        .zcash_serialize(&mut data)
        .expect("CompactSize should serialize");

    let err = Solution::zcash_deserialize(data.as_slice())
        .expect_err("oversize equihash CompactSize must fail to deserialize");

    // This is fragile, but the only current way to check if the deserializer
    // rejected the size before allocating.
    // If this fails, double check if the message error has not changed.
    assert!(
        matches!(
            err,
            SerializationError::Parse("incorrect equihash solution size"),
        ),
        "expected size-rejection Parse error, got: {err:?}",
    );
}

/// Real Zcash blocks have valid Equihash solutions on Zcash networks only: TCASH networks check
/// solutions with the `TcashPoW` personalization, so every Zcash solution fails there.
#[test]
fn zcash_equihash_solutions_are_invalid_on_tcash() {
    let _init_guard = zebra_test::init();

    for block in zebra_test::vectors::BLOCKS.iter() {
        let block =
            Block::zcash_deserialize(&block[..]).expect("block test vector should deserialize");

        for network in Network::iter() {
            assert!(block.header.solution.check(&block.header, &network).is_ok());
        }
        for network in Network::iter_tcash() {
            assert!(
                block
                    .header
                    .solution
                    .check(&block.header, &network)
                    .is_err(),
                "{network}"
            );
        }
    }
}

/// The personalization is `TcashPoW` on every TCASH network and `ZcashPoW` on every Zcash network.
#[test]
fn pow_personalization_per_network() {
    use crate::work::equihash::{pow_personalization, TCASH_POW_PERSONALIZATION};

    let _init_guard = zebra_test::init();

    assert_eq!(&TCASH_POW_PERSONALIZATION, b"TcashPoW");
    for network in Network::iter() {
        assert_eq!(pow_personalization(&network), b"ZcashPoW", "{network}");
    }
    for network in Network::iter_tcash() {
        assert_eq!(pow_personalization(&network), b"TcashPoW", "{network}");
    }
}

/// A solution mined for TCASH Mainnet is valid on every TCASH network and invalid on every Zcash
/// network.
#[cfg(feature = "internal-miner")]
#[test]
fn tcash_equihash_solutions_are_invalid_on_zcash() {
    use crate::{
        parameters::Network,
        work::{difficulty::ParameterDifficulty as _, equihash::Solution},
    };

    let _init_guard = zebra_test::init();

    let block = Block::zcash_deserialize(&zebra_test::vectors::BLOCK_MAINNET_1_BYTES[..])
        .expect("block test vector should deserialize");
    let mut header = *block.header;
    // The easiest target there is, so the solver returns after its first valid solution.
    header.difficulty_threshold = Network::new_tcash_regtest()
        .target_difficulty_limit()
        .to_compact();

    let solved = Solution::solve(header, &Network::new_tcash_mainnet(), || Ok(()))
        .expect("the solver is never cancelled");
    let header = solved.first();

    for network in Network::iter_tcash() {
        assert!(header.solution.check(header, &network).is_ok(), "{network}");
    }
    for network in Network::iter() {
        assert!(
            header.solution.check(header, &network).is_err(),
            "{network}"
        );
    }
}

/// TB18c: the solver applies the header update before each run and hashes the updated header, so
/// a returned header carries the updated time and its solution is valid for it (and not for the
/// template's time).
#[cfg(feature = "internal-miner")]
#[test]
fn solver_header_update_is_hashed() {
    use crate::{
        parameters::Network,
        work::{difficulty::ParameterDifficulty as _, equihash::Solution},
    };

    let _init_guard = zebra_test::init();

    let network = Network::new_tcash_testnet();
    let block = Block::zcash_deserialize(&zebra_test::vectors::BLOCK_MAINNET_1_BYTES[..])
        .expect("block test vector should deserialize");
    let mut template = *block.header;
    // The easiest target there is, so the solver returns after its first valid solution.
    template.difficulty_threshold = Network::new_tcash_regtest()
        .target_difficulty_limit()
        .to_compact();
    let start_nonce = template.nonce;

    let mut runs = 0u32;
    let solved = Solution::solve_with_header_update(
        template,
        &network,
        || Ok(()),
        |header| {
            runs += 1;
            header.time += chrono::Duration::seconds(1000);
            // Nonce changes are ignored.
            *header.nonce = [0xff; 32];
        },
    )
    .expect("the solver is never cancelled");

    assert!(runs >= 1);
    for header in solved.iter() {
        assert_eq!(
            header.time,
            template.time + chrono::Duration::seconds(1000 * i64::from(runs)),
            "the header has the time of the last update"
        );
        assert_ne!(*header.nonce, [0xff; 32]);
        assert_ne!(header.nonce, start_nonce, "the solver advanced the nonce");
        assert!(header.solution.check(header, &network).is_ok());

        let mut stale = *header;
        stale.time = template.time;
        assert!(
            stale.solution.check(&stale, &network).is_err(),
            "the solution commits to the updated time"
        );
    }
}
