//! The chain index's legacy type vocabulary, and its conversions to and from
//! the domain types ChainView and the mempool speak.
//!
//! The legacy shapes live in `zaino-chain-store-zainodb` and are re-exported
//! because the public `ChainIndex` traits are written against them. Every
//! conversion between them and the domain is here, so both services convert
//! the same way.
//!
//! The wire conversions stay in [`super::wire_types`].

use std::collections::HashSet;
use std::num::NonZeroU128;

use zaino_chain::{ChainBlock, ChainTxPosition, SpendStatus, TransactionLocations};
use zaino_primitives::types as domain;

use crate::chain_index::source::BlockchainSourceError;
use crate::error::ChainIndexError;

pub use zaino_chain_store_zainodb::types::*;

pub(crate) fn domain_hash(hash: BlockHash) -> domain::BlockHash {
    domain::BlockHash::from(hash.0)
}

pub(crate) fn local_hash(hash: domain::BlockHash) -> BlockHash {
    BlockHash(hash.into())
}

/// `None` beyond the protocol maximum, where no block can be.
pub(crate) fn domain_height(height: Height) -> Option<domain::Height> {
    domain::Height::try_from(height.0).ok()
}

pub(crate) fn local_height(height: domain::Height) -> Height {
    Height(u32::from(height))
}

pub(crate) fn domain_txid(txid: &TransactionHash) -> domain::TransactionId {
    domain::TransactionId::from(txid.0)
}

pub(crate) fn local_txid(txid: domain::TransactionId) -> TransactionHash {
    TransactionHash(txid.into())
}

pub(crate) fn domain_scope(scope: ChainScope) -> zaino_chain::ChainScope {
    match scope {
        ChainScope::Finalised => zaino_chain::ChainScope::Finalised,
        ChainScope::FullChain => zaino_chain::ChainScope::FullChain,
    }
}

pub(crate) fn block_index(block: domain::BlockRef) -> BlockIndex {
    BlockIndex {
        height: local_height(block.height),
        hash: local_hash(block.hash),
    }
}

/// The transaction that spent an outpoint, or `None` if none in scope did.
///
/// A spend whose spender is unknown is an error: `None` would claim the output
/// unspent.
pub(crate) fn spender(status: SpendStatus) -> Result<Option<TransactionHash>, ChainIndexError> {
    match status {
        SpendStatus::Unspent => Ok(None),
        SpendStatus::SpentBy(txid) => Ok(Some(local_txid(txid))),
        other => Err(ChainIndexError::internal(format!(
            "outpoint is spent but its spender cannot be named: {other:?}"
        ))),
    }
}

/// Where a transaction was mined, in the legacy location shapes.
pub(crate) fn chain_locations(
    locations: TransactionLocations,
) -> (Option<BestChainLocation>, HashSet<NonBestChainLocation>) {
    let at = |position: ChainTxPosition| {
        (
            local_hash(position.block.hash),
            local_height(position.block.height),
        )
    };
    (
        locations.best_chain.map(|position| {
            let (hash, height) = at(position);
            BestChainLocation::Block(hash, height)
        }),
        locations
            .non_best_chain
            .into_iter()
            .map(|position| {
                let (hash, height) = at(position);
                NonBestChainLocation::Block(hash, height)
            })
            .collect(),
    )
}

/// A ChainView block, in the legacy shape.
///
/// The store's conversion takes a chainwork, so a placeholder stands in for it
/// and is replaced by the view's own: the real value, or `None` where the view
/// cannot know it.
pub(crate) fn indexed_block(block: ChainBlock) -> Result<IndexedBlock, ChainIndexError> {
    let chainwork = block.chainwork;
    let stored = zaino_chain_store::StoredBlock {
        header: block.header,
        transactions: block.transactions,
        tree_roots: block.tree_roots,
        chainwork: chainwork.unwrap_or(domain::AbsoluteChainWork::new(NonZeroU128::MIN)),
    };
    Ok(
        zaino_chain_store_zainodb::adapter::indexed_block_from_stored(&stored)?
            .map_chainwork(|_| chainwork),
    )
}

/// The consensus branch a transaction at `height` is validated under.
pub(crate) fn branch_id(
    network: &zebra_chain::parameters::Network,
    height: domain::Height,
) -> Option<u32> {
    zebra_chain::parameters::ConsensusBranchId::current(
        network,
        zebra_chain::block::Height(u32::from(height)),
    )
    .map(u32::from)
}

/// The addresses of a balance or UTXO request, rejected as the legacy source
/// rejected them.
pub(crate) fn balance_request_addresses(
    request: &zebra_rpc::client::GetAddressBalanceRequest,
) -> Result<Vec<domain::TransparentAddress>, ChainIndexError> {
    use zebra_rpc::methods::ValidateAddresses as _;

    let invalid = |error: &dyn std::fmt::Display| {
        ChainIndexError::backing_validator(BlockchainSourceError::Unrecoverable(format!(
            "invalid address: {error}"
        )))
    };
    request
        .valid_addresses()
        .map_err(|error| invalid(&error))?
        .into_iter()
        .map(|address| {
            domain::TransparentAddress::try_new(address.to_string())
                .map_err(|error| invalid(&error))
        })
        .collect()
}

/// Encoded addresses the validator is asked about directly, rejected as it
/// rejects them.
pub(crate) fn encoded_addresses(
    addresses: impl IntoIterator<Item = String>,
) -> Result<Vec<domain::TransparentAddress>, ChainIndexError> {
    addresses
        .into_iter()
        .map(|address| {
            domain::TransparentAddress::try_new(address)
                .map_err(ChainIndexError::validator_rejected)
        })
        .collect()
}

/// TCASH (PLAN-PHASE4 ZN5, Q10 a): refuses, with `InvalidArgument`, a transparent address that
/// is not for the served TCASH `network`.
///
/// Zaino's address index is keyed by the script, which a Zcash `t1…`/`tm…` address shares
/// with the TCASH `T1…`/`Tm…` address of the same key hash, so without this check a Zcash
/// address would be answered with the TCASH address's history.
///
/// - Zcash networks (upstream): no check; transparent addresses are accepted whatever network
///   they encode for.
/// - TCASH networks: the address must encode for the served TCASH network
///   ([`NetworkType::TcashMain`](zcash_protocol::consensus::NetworkType::TcashMain) on TCASH
///   Mainnet, [`NetworkType::TcashTest`](zcash_protocol::consensus::NetworkType::TcashTest) on
///   TCASH Testnet and Regtest, which share transparent encodings).
pub(crate) fn check_transparent_address_networks<'a>(
    network: &zebra_chain::parameters::Network,
    addresses: impl IntoIterator<Item = &'a domain::TransparentAddress>,
) -> Result<(), ChainIndexError> {
    use zcash_protocol::consensus::NetworkType;
    use zebra_chain::parameters::tcash::TcashKind;

    let expected = match network.tcash_kind() {
        None => return Ok(()),
        Some(TcashKind::Mainnet) => NetworkType::TcashMain,
        Some(TcashKind::Testnet | TcashKind::Regtest) => NetworkType::TcashTest,
    };
    match addresses
        .into_iter()
        .find(|address| address.network() != expected)
    {
        None => Ok(()),
        Some(address) => Err(ChainIndexError::invalid_argument(format!(
            "address {address} is not a {network} transparent address"
        ))),
    }
}

/// TCASH (PLAN-PHASE4 ZN7, PLAN P28): a request's addresses, with its PQ3 (`tcpq…`) addresses
/// taken out.
///
/// - Zcash networks (upstream): nothing is taken out; every address goes the upstream way.
/// - TCASH networks: an address that decodes as PQ3 is answered from Zaino's PQ3 index. It must
///   encode for the served network (`tcpq` on Mainnet, `tcpqtest` on Testnet, `tcpqregtest` on
///   Regtest; each is its own network type), else the whole request is refused with
///   `InvalidArgument`, as ZN5 refuses another network's transparent address. Every other address
///   is left for the upstream path and its checks.
pub(crate) fn take_pq3_addresses(
    network: &zebra_chain::parameters::Network,
    addresses: Vec<String>,
) -> Result<(Vec<String>, Vec<domain::TransparentAddress>), ChainIndexError> {
    match network.tcash_kind() {
        None => Ok((addresses, Vec::new())),
        Some(_) => {
            use zcash_protocol::consensus::Parameters as _;
            let served = network.network_type();
            let mut legacy = Vec::new();
            let mut pq3 = Vec::new();
            for address in addresses {
                match domain::TransparentAddress::try_new_with_pq3(address.clone()) {
                    Ok(parsed) if parsed.pq3_lock().is_some() => {
                        if parsed.network() != served {
                            return Err(ChainIndexError::invalid_argument(format!(
                                "address {address} is not a {network} PQ3 address"
                            )));
                        }
                        pq3.push(parsed);
                    }
                    _ => legacy.push(address),
                }
            }
            Ok((legacy, pq3))
        }
    }
}

/// TCASH (ZN7): the PQ3 locks of `addresses`.
pub(crate) fn pq3_locks(addresses: &[domain::TransparentAddress]) -> Vec<domain::PqLock> {
    addresses
        .iter()
        .filter_map(domain::TransparentAddress::pq3_lock)
        .collect()
}

/// TCASH (ZN7): PQ3 UTXOs as the domain's UTXOs. A PQ3 output has no script, so the script is
/// empty; the address is the `tcpq…` address it pays.
pub(crate) fn pq3_utxos(
    addresses: &[domain::TransparentAddress],
    utxos: Vec<domain::PqUtxo>,
) -> Vec<domain::Utxo> {
    utxos
        .into_iter()
        .filter_map(|utxo| {
            let address = addresses
                .iter()
                .find(|address| address.pq3_lock() == Some(utxo.lock))?;
            Some(domain::Utxo {
                address: address.clone(),
                txid: utxo.outpoint.txid,
                output_index: utxo.outpoint.index,
                script: domain::Script::new(Vec::new()),
                satoshis: utxo.value,
                height: utxo.height,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// TCASH (ZN7): on a TCASH network, a PQ3 address of that network is taken out of the
    /// request (in order), another network's PQ3 address refuses the request with
    /// `InvalidArgument`, and every other address is left for the upstream path. On a Zcash
    /// network nothing is taken out.
    #[test]
    fn pq3_addresses_are_taken_out_on_tcash_only() {
        use zcash_address::{ToAddress as _, ZcashAddress};
        use zcash_protocol::consensus::NetworkType;
        use zebra_chain::parameters::Network;

        let mut data = [5u8; domain::PqLock::LEN];
        data[0] = 1;
        let pq3 = |net| {
            ZcashAddress::from_pq_transparent(net, data)
                .expect("a TCASH network")
                .encode()
        };
        let t_addr = |net| ZcashAddress::from_transparent_p2pkh(net, [7; 20]).encode();

        for (network, own) in [
            (Network::new_tcash_mainnet(), NetworkType::TcashMain),
            (Network::new_tcash_testnet(), NetworkType::TcashTest),
            (Network::new_tcash_regtest(), NetworkType::TcashRegtest),
        ] {
            let request = vec![t_addr(NetworkType::TcashTest), pq3(own), pq3(own)];
            let (legacy, taken) =
                take_pq3_addresses(&network, request.clone()).expect("own PQ3 accepted");
            assert_eq!(legacy, vec![request[0].clone()]);
            assert_eq!(taken.len(), 2);
            assert_eq!(pq3_locks(&taken), vec![domain::PqLock(data); 2]);

            for other in [
                NetworkType::TcashMain,
                NetworkType::TcashTest,
                NetworkType::TcashRegtest,
            ]
            .into_iter()
            .filter(|net| *net != own)
            {
                let error = take_pq3_addresses(&network, vec![pq3(own), pq3(other)])
                    .expect_err("another network's PQ3 address is refused");
                assert_eq!(
                    tonic::Status::from(crate::error::NodeBackedIndexerServiceError::from(error))
                        .code(),
                    tonic::Code::InvalidArgument,
                    "{network} {other:?}"
                );
            }
        }

        for network in [Network::Mainnet, Network::new_default_testnet()] {
            let request = vec![pq3(NetworkType::TcashMain), t_addr(NetworkType::Main)];
            let (legacy, taken) = take_pq3_addresses(&network, request.clone()).expect("upstream");
            assert_eq!(legacy, request);
            assert!(taken.is_empty());
        }
    }

    /// TCASH (ZN7): PQ3 UTXOs become domain UTXOs with the `tcpq` address and an empty script.
    #[test]
    fn pq3_utxos_carry_their_address() {
        use zcash_address::{ToAddress as _, ZcashAddress};
        use zcash_protocol::consensus::NetworkType;

        let mut data = [5u8; domain::PqLock::LEN];
        data[0] = 1;
        let encoded = ZcashAddress::from_pq_transparent(NetworkType::TcashRegtest, data)
            .expect("a TCASH network")
            .encode();
        let address = domain::TransparentAddress::try_new_with_pq3(encoded.clone()).expect("PQ3");
        let utxo = domain::PqUtxo {
            lock: domain::PqLock(data),
            outpoint: domain::Outpoint {
                txid: domain::TransactionId::from([3; 32]),
                index: 2,
            },
            value: domain::Zatoshis::new(1_000).expect("a value"),
            height: domain::Height::try_from(4).expect("a height"),
        };
        let utxos = pq3_utxos(&[address], vec![utxo]);
        assert_eq!(utxos.len(), 1);
        assert_eq!(utxos[0].address.as_str(), encoded);
        assert_eq!(utxos[0].output_index, 2);
        assert!(utxos[0].script.as_bytes().is_empty());
        assert_eq!(u64::from(utxos[0].satoshis), 1_000);
    }

    /// TCASH (PLAN-PHASE4 ZN5, Q10 a): a TCASH network accepts only its own transparent
    /// addresses (`InvalidArgument` otherwise); Zcash networks accept every transparent
    /// address, as upstream.
    #[test]
    fn transparent_addresses_must_be_for_the_served_tcash_network() {
        use zcash_address::{ToAddress as _, ZcashAddress};
        use zcash_protocol::consensus::NetworkType;
        use zebra_chain::parameters::Network;

        let encodings = |net: NetworkType| {
            [
                ZcashAddress::from_transparent_p2pkh(net, [7; 20]).encode(),
                ZcashAddress::from_transparent_p2sh(net, [7; 20]).encode(),
            ]
            .map(|encoded| {
                domain::TransparentAddress::try_new(encoded).expect("a transparent address")
            })
        };
        let all_types = [
            NetworkType::Main,
            NetworkType::Test,
            NetworkType::TcashMain,
            NetworkType::TcashTest,
        ];

        for (network, own) in [
            (Network::new_tcash_mainnet(), NetworkType::TcashMain),
            (Network::new_tcash_testnet(), NetworkType::TcashTest),
            (Network::new_tcash_regtest(), NetworkType::TcashTest),
        ] {
            for net in all_types {
                for address in encodings(net) {
                    let result = check_transparent_address_networks(&network, [&address]);
                    if net == own {
                        result.unwrap_or_else(|error| panic!("{network} {address}: {error}"));
                    } else {
                        let error = result.expect_err("another network's address is refused");
                        assert_eq!(
                            tonic::Status::from(crate::error::NodeBackedIndexerServiceError::from(
                                error
                            ))
                            .code(),
                            tonic::Code::InvalidArgument,
                            "{network} {address}"
                        );
                    }
                }
                // One foreign address in a list refuses the whole request.
                if net != own {
                    let mixed = [encodings(own)[0].clone(), encodings(net)[0].clone()];
                    assert!(check_transparent_address_networks(&network, &mixed).is_err());
                }
            }
        }

        for network in [
            Network::Mainnet,
            Network::new_default_testnet(),
            Network::new_regtest(Default::default()),
        ] {
            for net in all_types {
                for address in encodings(net) {
                    check_transparent_address_networks(&network, [&address])
                        .unwrap_or_else(|error| panic!("{network} {address}: {error}"));
                }
            }
        }
    }

    fn domain_ref(height: u32, tag: u8) -> domain::BlockRef {
        domain::BlockRef {
            hash: domain::BlockHash::from([tag; 32]),
            height: domain::Height::try_from(height).expect("test height is in range"),
        }
    }

    #[test]
    fn identifiers_survive_the_round_trip() {
        let hash = BlockHash([7; 32]);
        assert_eq!(local_hash(domain_hash(hash)), hash);

        let txid = TransactionHash([9; 32]);
        assert_eq!(local_txid(domain_txid(&txid)), txid);

        let height = Height(1_234);
        assert_eq!(
            domain_height(height).map(local_height),
            Some(height),
            "a valid height survives"
        );
    }

    #[test]
    fn a_height_beyond_the_protocol_maximum_names_no_block() {
        assert_eq!(domain_height(Height(u32::MAX)), None);
    }

    #[test]
    fn a_block_ref_becomes_a_block_index() {
        let index = block_index(domain_ref(5, 3));
        assert_eq!(index.height, Height(5));
        assert_eq!(index.hash, BlockHash([3; 32]));
    }

    #[test]
    fn a_spend_with_no_nameable_spender_is_an_error_not_unspent() {
        assert_eq!(spender(SpendStatus::Unspent).expect("unspent"), None);
        assert_eq!(
            spender(SpendStatus::SpentBy(domain::TransactionId::from([4; 32]))).expect("spent"),
            Some(TransactionHash([4; 32]))
        );
        assert!(spender(SpendStatus::SpentSpenderUnknown).is_err());
    }

    #[test]
    fn locations_keep_best_and_competing_blocks_apart() {
        let mut locations = TransactionLocations::default();
        locations.best_chain = Some(ChainTxPosition {
            block: domain_ref(10, 1),
            tx_index: 0,
        });
        locations.non_best_chain = vec![ChainTxPosition {
            block: domain_ref(10, 2),
            tx_index: 1,
        }];

        let (best, others) = chain_locations(locations);
        assert_eq!(
            best,
            Some(BestChainLocation::Block(BlockHash([1; 32]), Height(10)))
        );
        assert_eq!(
            others,
            HashSet::from([NonBestChainLocation::Block(BlockHash([2; 32]), Height(10))])
        );
    }

    #[test]
    fn an_unparseable_address_is_rejected() {
        let error = encoded_addresses(["not an address".to_string()])
            .expect_err("an unparseable address is invalid");
        assert!(error.to_string().contains("validator rejected the query"));
    }

    /// A vector's `u64` tree size, as the domain carries it.
    fn vector_tree_size(size: u64) -> domain::TreeSize {
        domain::TreeSize::try_from(size).expect("vector tree sizes fit u32")
    }

    /// The store's domain-block conversion agrees with the `zebra_chain` path
    /// the golden vectors pin, except for chain work, which it is not given.
    #[test]
    fn domain_block_conversion_agrees_with_the_zebra_path() {
        use crate::chain_index::tests::vectors::{indexed_block_chain, load_test_vectors};

        let vectors = load_test_vectors().expect("test vectors load");
        for (vector, expected) in vectors
            .blocks
            .iter()
            .zip(indexed_block_chain(&vectors.blocks))
        {
            let block = zaino_convert_zebra::block_from_zebra(
                &vector.zebra_block,
                domain::ChainMetadata::new(
                    vector_tree_size(vector.sapling_tree_size),
                    vector_tree_size(vector.orchard_tree_size),
                    domain::TreeSize::ZERO,
                ),
            )
            .expect("vector block converts to the domain shape");
            let tree_roots = domain::TreeRoots {
                sapling: Some(domain::TreeRootInfo {
                    root: <[u8; 32]>::from(vector.sapling_root).into(),
                    size: vector_tree_size(vector.sapling_tree_size),
                }),
                orchard: Some(domain::TreeRootInfo {
                    root: <[u8; 32]>::from(vector.orchard_root).into(),
                    size: vector_tree_size(vector.orchard_tree_size),
                }),
                ironwood: None,
            };

            let actual: IndexedBlock =
                zaino_chain_store_zainodb::conversion::indexed_block(&block, &tree_roots, None)
                    .expect("conversion succeeds");

            assert_eq!(actual.context.index, expected.context.index, "block index");
            assert_eq!(actual.context.parent_hash, expected.context.parent_hash);
            assert_eq!(actual.context.chainwork, None);
            assert_eq!(actual.data, expected.data, "block header data");
            assert_eq!(actual.commitment_tree_data, expected.commitment_tree_data);
            assert_eq!(actual.transactions.len(), expected.transactions.len());
            for (actual_tx, expected_tx) in actual.transactions.iter().zip(expected.transactions())
            {
                assert_eq!(actual_tx.transparent(), expected_tx.transparent());
                assert_eq!(actual_tx.index(), expected_tx.index(), "transaction index");
                assert_eq!(actual_tx.txid(), expected_tx.txid(), "txid");
                assert_eq!(
                    actual_tx.balances(),
                    expected_tx.balances(),
                    "pool balances"
                );
            }
        }
    }

    /// Every coinbase carries the null prevout the stored form keeps, exactly
    /// once, and no other transaction carries one.
    #[test]
    fn the_coinbase_null_prevout_is_present_exactly_once() {
        use crate::chain_index::tests::vectors::{indexed_block_chain, load_test_vectors};

        let vectors = load_test_vectors().expect("test vectors load");
        for expected in indexed_block_chain(&vectors.blocks) {
            for transaction in expected.transactions() {
                let nulls = transaction
                    .transparent()
                    .inputs()
                    .iter()
                    .filter(|input| **input == TxInCompact::null_prevout())
                    .count();
                assert_eq!(nulls, usize::from(transaction.index() == 0));
            }
        }
    }
}
