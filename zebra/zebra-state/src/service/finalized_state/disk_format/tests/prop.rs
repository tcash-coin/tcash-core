//! Randomised tests for the finalized disk format.

use proptest::prelude::*;

use zebra_chain::{
    amount::{Amount, NonNegative},
    block::{self, Height},
    block_info::BlockInfo,
    orchard, sapling, sprout,
    subtree::{NoteCommitmentSubtreeData, NoteCommitmentSubtreeIndex},
    transaction::{self, Transaction},
    transparent,
    value_balance::ValueBalance,
};

use crate::service::finalized_state::{
    arbitrary::assert_value_properties,
    disk_format::{
        block::MAX_ON_DISK_HEIGHT,
        transparent::{
            AddressBalanceLocation, AddressLocation, AddressTransaction, AddressUnspentOutput,
            OutputLocation,
        },
        FromDisk, IntoDisk, TransactionLocation,
    },
};

// Common

/// This test has a fixed value, so testing it once is sufficient.
#[test]
fn roundtrip_unit_type() {
    let _init_guard = zebra_test::init();

    // The unit type `()` is serialized to the empty (zero-length) array `[]`.
    #[allow(clippy::let_unit_value)]
    let value = ();
    assert_value_properties(value);
}

// Block
// TODO: split these tests into the disk_format sub-modules

#[test]
fn roundtrip_block_height() {
    let _init_guard = zebra_test::init();

    proptest!(
        |(mut val in any::<Height>())| {
            // Limit the random height to the valid on-disk range.
            // Blocks outside this range are rejected before they reach the state.
            // (It would take decades to generate a valid chain this high.)
            val.0 %= MAX_ON_DISK_HEIGHT.0 + 1;
            assert_value_properties(val)
        }
    );
}

#[test]
fn roundtrip_block_hash() {
    let _init_guard = zebra_test::init();

    proptest!(|(val in any::<block::Hash>())| assert_value_properties(val));
}

#[test]
fn roundtrip_block_header() {
    let _init_guard = zebra_test::init();

    proptest!(|(val in any::<block::Header>())| assert_value_properties(val));
}

// Transaction

#[test]
fn roundtrip_transaction_location() {
    let _init_guard = zebra_test::init();

    proptest!(
        |(mut val in any::<TransactionLocation>())| {
            val.height.0 %= MAX_ON_DISK_HEIGHT.0 + 1;
            assert_value_properties(val)
        }
    );
}

#[test]
fn roundtrip_transaction_hash() {
    let _init_guard = zebra_test::init();

    proptest!(|(val in any::<transaction::Hash>())| assert_value_properties(val));
}

#[test]
fn roundtrip_transaction() {
    let _init_guard = zebra_test::init();

    proptest!(|(val in any::<Transaction>())| {
        // Coinbase transactions with Sapling spends are rejected during deserialization
        // (GHSA-rgwx-8r98-p34c), so they cannot round-trip through `IntoDisk`/`FromDisk`.
        // The arbitrary `Transaction` strategy still produces them so the
        // `transaction_roundtrip` proptest in `zebra-chain` can exercise the rejection path.
        prop_assume!(!(val.is_coinbase() && val.sapling_spends().count() > 0));
        assert_value_properties(val)
    });
}

// Transparent

// TODO: turn this into a generic function like assert_value_properties()
#[test]
fn serialized_transparent_address_equal() {
    let _init_guard = zebra_test::init();

    proptest!(|(val1 in any::<transparent::Address>(), val2 in any::<transparent::Address>())| {
        if val1 == val2 {
            prop_assert_eq!(
                val1.as_bytes(),
                val2.as_bytes(),
                "struct values were equal, but serialized bytes were not.\n\
                 Values:\n\
                 {:?}\n\
                 {:?}",
                val1,
                val2,
            );
        } else {
            prop_assert_ne!(
                val1.as_bytes(),
                val2.as_bytes(),
                "struct values were not equal, but serialized bytes were equal.\n\
                 Values:\n\
                 {:?}\n\
                 {:?}",
                val1,
                val2,
            );
        }
    }
    );
}

#[test]
fn roundtrip_transparent_address() {
    let _init_guard = zebra_test::init();

    proptest!(|(val in any::<transparent::Address>())| assert_value_properties(val));
}

/// TCASH PQ3 address database keys (PLAN P26 (3)) round-trip, have their own variant byte on
/// each TCASH network, and never equal a legacy address key.
#[test]
fn tcash_pq_address_keys_are_distinct() {
    use zebra_chain::parameters::NetworkKind::{self, *};

    use crate::service::finalized_state::disk_format::transparent::PQ_ADDRESS_DISK_BYTES;

    let _init_guard = zebra_test::init();

    let lock = transparent::PqLock {
        alg: zcash_transparent::pq::Alg::SlhDsaSha2_128s,
        key_hash: zcash_transparent::pq::KeyHash::from_bytes([0x42; 32]),
    };
    let legacy_keys: Vec<Vec<u8>> = [Mainnet, Testnet, Regtest, TcashMainnet, TcashTestnet]
        .into_iter()
        .flat_map(|kind: NetworkKind| {
            [
                transparent::Address::from_pub_key_hash(kind, [0x42; 20]).as_bytes(),
                transparent::Address::from_script_hash(kind, [0x42; 20]).as_bytes(),
                transparent::Address::from_tex(kind, [0x42; 20]).as_bytes(),
            ]
        })
        .collect();

    let mut pq_keys = Vec::new();
    for (kind, variant) in [(TcashMainnet, 12), (TcashTestnet, 13), (TcashRegtest, 14)] {
        let address = transparent::Address::from_pq_lock(kind, lock).expect("a TCASH network");
        let key = address.as_bytes();
        assert_eq!(key.len(), PQ_ADDRESS_DISK_BYTES);
        assert_eq!(key[0], variant);
        assert_eq!(key[1], lock.alg.to_byte());
        assert_eq!(&key[2..], lock.key_hash.as_bytes());
        assert!(!legacy_keys.contains(&key));
        let decoded = transparent::Address::from_bytes(&key);
        assert_eq!(decoded, address);
        assert_eq!(decoded.network_kind(), kind);
        pq_keys.push(key);
    }
    pq_keys.sort();
    pq_keys.dedup();
    assert_eq!(pq_keys.len(), 3);

    // PQ3 addresses exist only on TCASH networks.
    for kind in [Mainnet, Testnet, Regtest] {
        assert_eq!(transparent::Address::from_pq_lock(kind, lock), None);
    }
}

/// TCASH transparent address database keys round-trip, and never equal a Zcash address key.
#[test]
fn tcash_transparent_address_keys_are_distinct() {
    use zebra_chain::parameters::NetworkKind::{self, *};

    let _init_guard = zebra_test::init();

    let hash = [0x42; 20];
    let addresses = |kind: NetworkKind| {
        [
            transparent::Address::from_pub_key_hash(kind, hash),
            transparent::Address::from_script_hash(kind, hash),
            transparent::Address::from_tex(kind, hash),
        ]
    };

    let zcash_keys: Vec<_> = [Mainnet, Testnet, Regtest]
        .into_iter()
        .flat_map(addresses)
        .map(|address| address.as_bytes())
        .collect();

    let mut tcash_keys = Vec::new();
    for kind in [TcashMainnet, TcashTestnet, TcashRegtest] {
        for address in addresses(kind) {
            let key = address.as_bytes();
            assert!(!zcash_keys.contains(&key), "{address:?}");
            assert!(key[0] >= 6, "{address:?} must use a new variant byte");
            tcash_keys.push(key.clone());

            // TCASH Regtest uses the TCASH Testnet variants, as Zcash Regtest uses Testnet's.
            let expected_kind = if kind == TcashRegtest {
                TcashTestnet
            } else {
                kind
            };
            let decoded = transparent::Address::from_bytes(&key);
            assert_eq!(decoded.network_kind(), expected_kind, "{address:?}");
            assert_eq!(decoded.hash_bytes(), hash);
            assert_eq!(decoded.as_bytes(), key);
            assert_eq!(
                std::mem::discriminant(&decoded),
                std::mem::discriminant(&address)
            );
        }
    }

    // Six distinct TCASH variants: TCASH Regtest shares TCASH Testnet's keys.
    tcash_keys.sort();
    tcash_keys.dedup();
    assert_eq!(tcash_keys.len(), 6);

    // The Zcash variant bytes are unchanged.
    assert_eq!(
        zcash_keys.iter().map(|key| key[0]).collect::<Vec<_>>(),
        vec![0, 1, 4, 2, 3, 5, 2, 3, 5]
    );
}

#[test]
fn roundtrip_output_location() {
    let _init_guard = zebra_test::init();

    proptest!(
        |(mut val in any::<OutputLocation>())| {
            val.height_mut().0 %= MAX_ON_DISK_HEIGHT.0 + 1;
            assert_value_properties(val)
        }
    );
}

#[test]
fn roundtrip_address_location() {
    let _init_guard = zebra_test::init();

    proptest!(
        |(mut val in any::<AddressLocation>())| {
            val.height_mut().0 %= MAX_ON_DISK_HEIGHT.0 + 1;
            assert_value_properties(val)
        }
    );
}

#[test]
fn roundtrip_address_balance_location() {
    let _init_guard = zebra_test::init();

    proptest!(
        |(mut val in any::<AddressBalanceLocation>())| {
            val.height_mut().0 %= MAX_ON_DISK_HEIGHT.0 + 1;
            assert_value_properties(val)
        }
    );
}

#[test]
fn roundtrip_transparent_output() {
    let _init_guard = zebra_test::init();

    proptest!(|(val in any::<transparent::Output>())| assert_value_properties(val));
}

#[test]
fn roundtrip_address_unspent_output() {
    let _init_guard = zebra_test::init();

    proptest!(
        |(mut val in any::<AddressUnspentOutput>())| {
            val.address_location_mut().height_mut().0 %= MAX_ON_DISK_HEIGHT.0 + 1;
            val.unspent_output_location_mut().height_mut().0 %= MAX_ON_DISK_HEIGHT.0 + 1;

            assert_value_properties(val)
        }
    );
}

#[test]
fn roundtrip_address_transaction() {
    let _init_guard = zebra_test::init();

    proptest!(
        |(mut val in any::<AddressTransaction>())| {
            val.address_location_mut().height_mut().0 %= MAX_ON_DISK_HEIGHT.0 + 1;
            val.transaction_location_mut().height.0 %= MAX_ON_DISK_HEIGHT.0 + 1;

            assert_value_properties(val)
        }
    );
}

#[test]
fn roundtrip_amount() {
    let _init_guard = zebra_test::init();

    proptest!(|(val in any::<Amount::<NonNegative>>())| assert_value_properties(val));
}

#[test]
fn roundtrip_note_commitment_subtree_index() {
    let _init_guard = zebra_test::init();

    proptest!(|(val in any::<NoteCommitmentSubtreeIndex>())| {
        assert_value_properties(val)
    });
}

// Sprout

#[test]
fn serialized_sprout_nullifier_equal() {
    let _init_guard = zebra_test::init();

    proptest!(|(val1 in any::<sprout::Nullifier>(), val2 in any::<sprout::Nullifier>())| {
        if val1 == val2 {
            prop_assert_eq!(
                val1.as_bytes(),
                val2.as_bytes(),
                "struct values were equal, but serialized bytes were not.\n\
                 Values:\n\
                 {:?}\n\
                 {:?}",
                val1,
                val2,
            );
        } else {
            prop_assert_ne!(
                val1.as_bytes(),
                val2.as_bytes(),
                "struct values were not equal, but serialized bytes were equal.\n\
                 Values:\n\
                 {:?}\n\
                 {:?}",
                val1,
                val2,
            );
        }
    }
    );
}

#[test]
fn serialized_sprout_tree_root_equal() {
    let _init_guard = zebra_test::init();

    proptest!(|(val1 in any::<sprout::tree::Root>(), val2 in any::<sprout::tree::Root>())| {
        if val1 == val2 {
            prop_assert_eq!(
                val1.as_bytes(),
                val2.as_bytes(),
                "struct values were equal, but serialized bytes were not.\n\
                 Values:\n\
                 {:?}\n\
                 {:?}",
                val1,
                val2,
            );
        } else {
            prop_assert_ne!(
                val1.as_bytes(),
                val2.as_bytes(),
                "struct values were not equal, but serialized bytes were equal.\n\
                 Values:\n\
                 {:?}\n\
                 {:?}",
                val1,
                val2,
            );
        }
    }
    );
}

#[test]
fn roundtrip_sprout_tree_root() {
    let _init_guard = zebra_test::init();

    proptest!(|(val in any::<sprout::tree::Root>())| assert_value_properties(val));
}

// TODO: test note commitment tree round-trip, after implementing proptest::Arbitrary

// Sapling

#[test]
fn serialized_sapling_nullifier_equal() {
    let _init_guard = zebra_test::init();

    proptest!(|(val1 in any::<sapling::Nullifier>(), val2 in any::<sapling::Nullifier>())| {
        if val1 == val2 {
            prop_assert_eq!(
                val1.as_bytes(),
                val2.as_bytes(),
                "struct values were equal, but serialized bytes were not.\n\
                 Values:\n\
                 {:?}\n\
                 {:?}",
                val1,
                val2,
            );
        } else {
            prop_assert_ne!(
                val1.as_bytes(),
                val2.as_bytes(),
                "struct values were not equal, but serialized bytes were equal.\n\
                 Values:\n\
                 {:?}\n\
                 {:?}",
                val1,
                val2,
            );
        }
    }
    );
}

#[test]
fn serialized_sapling_tree_root_equal() {
    let _init_guard = zebra_test::init();

    proptest!(|(val1 in any::<sapling::tree::Root>(), val2 in any::<sapling::tree::Root>())| {
        if val1 == val2 {
            prop_assert_eq!(
                val1.as_bytes(),
                val2.as_bytes(),
                "struct values were equal, but serialized bytes were not.\n\
                 Values:\n\
                 {:?}\n\
                 {:?}",
                val1,
                val2,
            );
        } else {
            prop_assert_ne!(
                val1.as_bytes(),
                val2.as_bytes(),
                "struct values were not equal, but serialized bytes were equal.\n\
                 Values:\n\
                 {:?}\n\
                 {:?}",
                val1,
                val2,
            );
        }
    }
    );
}

#[test]
fn roundtrip_sapling_tree_root() {
    let _init_guard = zebra_test::init();

    proptest!(|(val in any::<sapling::tree::Root>())| assert_value_properties(val));
}

#[test]
fn roundtrip_sapling_subtree_data() {
    let _init_guard = zebra_test::init();

    proptest!(|(mut val in any::<NoteCommitmentSubtreeData<sapling::tree::legacy::Node>>())| {
        val.end_height.0 %= MAX_ON_DISK_HEIGHT.0 + 1;
        assert_value_properties(val.root.0)
    });
}

// TODO: test note commitment tree round-trip, after implementing proptest::Arbitrary

// Orchard

#[test]
fn serialized_orchard_nullifier_equal() {
    let _init_guard = zebra_test::init();

    proptest!(|(val1 in any::<orchard::Nullifier>(), val2 in any::<orchard::Nullifier>())| {
        if val1 == val2 {
            prop_assert_eq!(
                val1.as_bytes(),
                val2.as_bytes(),
                "struct values were equal, but serialized bytes were not.\n\
                 Values:\n\
                 {:?}\n\
                 {:?}",
                val1,
                val2,
            );
        } else {
            prop_assert_ne!(
                val1.as_bytes(),
                val2.as_bytes(),
                "struct values were not equal, but serialized bytes were equal.\n\
                 Values:\n\
                 {:?}\n\
                 {:?}",
                val1,
                val2,
            );
        }
    }
    );
}

#[test]
fn serialized_orchard_tree_root_equal() {
    let _init_guard = zebra_test::init();

    proptest!(|(val1 in any::<orchard::tree::Root>(), val2 in any::<orchard::tree::Root>())| {
        if val1 == val2 {
            prop_assert_eq!(
                val1.as_bytes(),
                val2.as_bytes(),
                "struct values were equal, but serialized bytes were not.\n\
                 Values:\n\
                 {:?}\n\
                 {:?}",
                val1,
                val2,
            );
        } else {
            prop_assert_ne!(
                val1.as_bytes(),
                val2.as_bytes(),
                "struct values were not equal, but serialized bytes were equal.\n\
                 Values:\n\
                 {:?}\n\
                 {:?}",
                val1,
                val2,
            );
        }
    }
    );
}

#[test]
fn roundtrip_orchard_tree_root() {
    let _init_guard = zebra_test::init();

    proptest!(|(val in any::<orchard::tree::Root>())| assert_value_properties(val));
}

#[test]
fn roundtrip_orchard_subtree_data() {
    let _init_guard = zebra_test::init();

    proptest!(|(mut val in any::<NoteCommitmentSubtreeData<orchard::tree::Node>>())| {
        val.end_height.0 %= MAX_ON_DISK_HEIGHT.0 + 1;
        assert_value_properties(val)
    });
}

// TODO: test note commitment tree round-trip, after implementing proptest::Arbitrary

// Chain

// TODO: test NonEmptyHistoryTree round-trip, after implementing proptest::Arbitrary

#[test]
fn roundtrip_value_balance() {
    let _init_guard = zebra_test::init();

    proptest!(|(val in any::<ValueBalance::<NonNegative>>())| assert_value_properties(val));
}

#[test]
fn roundtrip_block_info() {
    let _init_guard = zebra_test::init();

    proptest!(
        |(value_pools in any::<ValueBalance<NonNegative>>(), size in any::<u32>())| {
            assert_value_properties(BlockInfo::new(value_pools, size))
        }
    );
}

/// Read legacy records and preserve the v28 prefix when appending the NSM reserve.
#[test]
fn block_info_reads_every_record_layout() {
    let _init_guard = zebra_test::init();

    let size = 0x0000_069c_u32;
    let size_bytes = size.to_le_bytes();
    let nsm_reserve = Amount::<NonNegative>::try_from(60_001).expect("valid amount");
    let nsm_bytes = nsm_reserve.to_bytes();

    // A pre-NU6.3 record: a 40-byte value pool, then the size.
    let legacy_40 = [[0; 40].as_slice(), &size_bytes].concat();
    // A pre-NU7 record: a 48-byte value pool, then the size.
    let narrow = [[0; 48].as_slice(), &size_bytes].concat();
    // NSM follows the complete pre-NU7 record, preserving the block-size offset.
    let wide_zero = [narrow.as_slice(), &[0; 8]].concat();
    let wide = [narrow.as_slice(), &nsm_bytes].concat();

    for (bytes, layout, expected_nsm_reserve) in [
        (legacy_40, "pre-NU6.3", Amount::zero()),
        (narrow, "pre-NU7", Amount::zero()),
        (wide_zero.clone(), "zero NSM reserve", Amount::zero()),
        (wide.clone(), "non-zero NSM reserve", nsm_reserve),
    ] {
        let block_info = <BlockInfo as FromDisk>::from_bytes(&bytes);

        assert_eq!(
            block_info.size(),
            size,
            "the block size must be read from the right offset in a {layout} record",
        );

        let mut expected_pools = ValueBalance::zero();
        expected_pools.set_nsm_amount(expected_nsm_reserve);
        assert_eq!(
            *block_info.value_pools(),
            expected_pools,
            "the pools of a zeroed {layout} record must be zero apart from its NSM reserve",
        );
    }

    // Both zero and nonzero balances use the v29 layout.
    assert_eq!(
        BlockInfo::new(ValueBalance::zero(), size)
            .as_bytes()
            .as_slice(),
        wide_zero,
        "a zero reserve still occupies its field in the v29 layout",
    );

    let mut value_pools = ValueBalance::zero();
    value_pools.set_nsm_amount(nsm_reserve);
    assert_eq!(
        BlockInfo::new(value_pools, size).as_bytes().as_slice(),
        wide,
        "NSM follows the unchanged pre-NU7 pool-and-size prefix",
    );
}

/// History trees store their `NetworkKind` with bincode, so the Zcash kinds must keep their
/// variant indexes, and the TCASH kinds must come after them.
#[test]
fn network_kind_bincode_indexes_are_stable() {
    use bincode::Options;
    use zebra_chain::parameters::NetworkKind::{self, *};

    let _init_guard = zebra_test::init();

    for (kind, index) in [
        (Mainnet, 0u8),
        (Testnet, 1),
        (Regtest, 2),
        (TcashMainnet, 3),
        (TcashTestnet, 4),
        (TcashRegtest, 5),
    ] {
        let options = bincode::DefaultOptions::new();
        let bytes = options.serialize(&kind).expect("serializes");
        assert_eq!(bytes, vec![index], "{kind}");
        assert_eq!(
            options
                .deserialize::<NetworkKind>(&bytes)
                .expect("deserializes"),
            kind
        );
    }
}
