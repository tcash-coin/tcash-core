//! TCASH (WR5): the receivers a caller asked for at each diversifier index.
//!
//! An address at a diversifier index is stored when a caller asks for it and when scanning finds
//! a payment to it (with the receivers the wallet chooses). The table `tcash_requested_addresses`
//! marks the first kind with the receivers asked for. On the TCASH networks an index that only
//! the wallet recorded may be asked for with any receivers: the stored address is widened to hold
//! them all, so no receiver stops being watched. An index a caller asked for keeps its receivers.

use rusqlite::{Connection, OptionalExtension, named_params};
use zcash_client_backend::data_api::Account as _;
use zcash_keys::{
    address::UnifiedAddress,
    keys::{AddressGenerationError, ReceiverRequirement, UnifiedAddressRequest},
};
use zcash_protocol::consensus::{self, BlockHeight};
use zip32::DiversifierIndex;

use super::{Account, KeyScope, ReceiverFlags, encode_diversifier_index_be, upsert_address};
use crate::{AddressRef, error::SqliteClientError};

#[cfg(feature = "transparent-inputs")]
use {::transparent::keys::NonHardenedChildIndex, zcash_keys::encoding::AddressCodec};

/// Records that a caller asked for the address `address_id` with the receivers of `address`.
/// An earlier record is kept.
pub(crate) fn record_request(
    conn: &Connection,
    address_id: AddressRef,
    address: &UnifiedAddress,
) -> Result<(), SqliteClientError> {
    conn.prepare_cached(
        "INSERT INTO tcash_requested_addresses (address_id, receiver_flags)
         VALUES (:address_id, :receiver_flags)
         ON CONFLICT (address_id) DO NOTHING",
    )?
    .execute(named_params![
        ":address_id": address_id.0,
        ":receiver_flags": ReceiverFlags::from(address).bits(),
    ])?;
    Ok(())
}

/// The receivers a caller asked for at the address `address_id`, if a caller asked for it.
#[cfg(test)]
pub(crate) fn requested_receivers(
    conn: &Connection,
    address_id: AddressRef,
) -> Result<Option<ReceiverFlags>, SqliteClientError> {
    conn.query_row(
        "SELECT receiver_flags FROM tcash_requested_addresses WHERE address_id = :address_id",
        named_params![":address_id": address_id.0],
        |row| row.get::<_, i64>(0),
    )
    .optional()?
    .map(decode_flags)
    .transpose()
}

fn decode_flags(bits: i64) -> Result<ReceiverFlags, SqliteClientError> {
    ReceiverFlags::from_bits(bits)
        .ok_or_else(|| SqliteClientError::CorruptedData(format!("invalid receiver flags {bits}")))
}

/// The account's address at `index` with exactly the receivers of `flags` (Orchard, Sapling and
/// P2PKH; others are ignored).
pub(crate) fn address_with_receivers(
    account: &Account,
    index: DiversifierIndex,
    flags: ReceiverFlags,
) -> Result<UnifiedAddress, SqliteClientError> {
    let requirement = |flag| {
        if flags.contains(flag) {
            ReceiverRequirement::Require
        } else {
            ReceiverRequirement::Omit
        }
    };
    let request = UnifiedAddressRequest::custom(
        requirement(ReceiverFlags::ORCHARD),
        requirement(ReceiverFlags::SAPLING),
        requirement(ReceiverFlags::P2PKH),
    )
    .map_err(|_| AddressGenerationError::NoSatisfiableReceiver)?;
    Ok(account.uivk().address(index, request)?)
}

/// TCASH: stores `address`, the account's address at `index` that a caller asked for, exposed
/// at `exposed_at`, and returns its row.
///
/// - No address stored at `index`, or one never exposed: as `upsert_address` for a caller
///   (the stored address is replaced).
/// - An address a caller asked for: with the same receivers, its exposure is updated; with
///   others, [`SqliteClientError::DiversifierIndexReuse`] with the address that caller was given.
/// - An address only the wallet recorded (exposed, no caller asked for it): the stored address
///   is widened to the receivers of both.
pub(crate) fn upsert_requested_address<P: consensus::Parameters>(
    conn: &Connection,
    params: &P,
    account: &Account,
    index: DiversifierIndex,
    address: &UnifiedAddress,
    exposed_at: BlockHeight,
) -> Result<AddressRef, SqliteClientError> {
    let stored = conn
        .query_row(
            "SELECT a.id, a.address, a.exposed_at_height IS NOT NULL, r.receiver_flags
             FROM addresses a
             LEFT JOIN tcash_requested_addresses r ON r.address_id = a.id
             WHERE a.account_id = :account_id
             AND a.diversifier_index_be = :diversifier_index_be
             AND a.key_scope = :key_scope",
            named_params![
                ":account_id": account.internal_id().0,
                ":diversifier_index_be": encode_diversifier_index_be(index),
                ":key_scope": KeyScope::EXTERNAL.encode(),
            ],
            |row| {
                Ok((
                    AddressRef(row.get(0)?),
                    row.get::<_, String>(1)?,
                    row.get::<_, bool>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                ))
            },
        )
        .optional()?;
    let requested = ReceiverFlags::from(address);
    match stored {
        None | Some((_, _, false, _)) => upsert_address(
            conn,
            params,
            account.internal_id(),
            index,
            address,
            Some(exposed_at),
            true,
        ),
        Some((_, _, true, Some(bits))) => {
            let held = decode_flags(bits)?;
            if held == requested {
                upsert_address(
                    conn,
                    params,
                    account.internal_id(),
                    index,
                    address,
                    Some(exposed_at),
                    false,
                )
            } else {
                Err(SqliteClientError::DiversifierIndexReuse(
                    index,
                    Box::new(address_with_receivers(account, index, held)?),
                ))
            }
        }
        Some((address_id, recorded, true, None)) => {
            let recorded = UnifiedAddress::decode(params, &recorded)
                .map_err(|e| SqliteClientError::CorruptedData(e.to_string()))?;
            let widened =
                address_with_receivers(account, index, ReceiverFlags::from(&recorded) | requested)?;
            widen(conn, params, address_id, index, &widened, exposed_at)?;
            Ok(address_id)
        }
    }
}

/// Replaces the address `address_id` at `index` by `widened`, which holds all its receivers, and
/// lowers its exposure height to `exposed_at` if that is lower.
fn widen<P: consensus::Parameters>(
    conn: &Connection,
    params: &P,
    address_id: AddressRef,
    index: DiversifierIndex,
    widened: &UnifiedAddress,
    exposed_at: BlockHeight,
) -> Result<(), SqliteClientError> {
    // As `upsert_address`: a transparent receiver is cached with its child index.
    #[cfg(feature = "transparent-inputs")]
    let (transparent_child_index, cached_taddr) = match (
        NonHardenedChildIndex::try_from(index).ok(),
        widened.transparent(),
    ) {
        (Some(idx), Some(r)) => (Some(idx.index()), Some(r.encode(params))),
        (_, None) => (None, None),
        (None, Some(addr)) => return Err(SqliteClientError::AddressNotRecognized(*addr)),
    };
    #[cfg(not(feature = "transparent-inputs"))]
    let (transparent_child_index, cached_taddr): (Option<u32>, Option<String>) = {
        let _ = index;
        (None, None)
    };
    conn.execute(
        "UPDATE addresses
         SET address = :address,
             receiver_flags = :receiver_flags,
             transparent_child_index = COALESCE(transparent_child_index, :transparent_child_index),
             cached_transparent_receiver_address =
                COALESCE(cached_transparent_receiver_address, :cached_transparent_receiver_address),
             exposed_at_height = MIN(exposed_at_height, :exposed_at_height)
         WHERE id = :id",
        named_params![
            ":address": widened.encode(params),
            ":receiver_flags": ReceiverFlags::from(widened).bits(),
            ":transparent_child_index": transparent_child_index,
            ":cached_transparent_receiver_address": cached_taddr,
            ":exposed_at_height": u32::from(exposed_at),
            ":id": address_id.0,
        ],
    )?;
    Ok(())
}

#[cfg(all(test, feature = "orchard"))]
mod tests {
    use secrecy::SecretVec;
    use transparent::bundle::OutPoint;
    use zcash_client_backend::data_api::{Account as _, WalletRead, WalletWrite};
    use zcash_keys::{
        address::UnifiedAddress,
        encoding::AddressCodec,
        keys::{ReceiverRequirement::*, UnifiedAddressRequest},
    };
    use zcash_protocol::consensus::{self, Parameters, TcashNetwork};
    use zip32::DiversifierIndex;

    use super::requested_receivers;
    use crate::{
        AccountUuid, AddressRef,
        error::SqliteClientError,
        tcash_pq3::{
            PQ3_EXPLICIT_INDEX_BASE,
            Pq3ReceiverChoice::AtDiversifierIndex,
            tests::{
                PAYMENT_VALUE, SEED, TestDb, create_account, h, pq_out, store, tcash_tx, wallet,
            },
        },
        wallet::{
            KeyScope, encode_diversifier_index_be, get_account,
            tcash_tests::{index_with_sapling, record_scanned_orchard_note, stored_address_at},
            upsert_address,
        },
    };

    /// The diversifier index of the deposit address in these tests (below 2^30, so it may have a
    /// PQ3 receiver, and below 2^31, so it may have a P2PKH one).
    const INDEX: u32 = 1_000;
    /// The chain tip of the test wallets.
    const TIP: u32 = 50;
    /// The height at which scanning finds the payment to the deposit address.
    const FUNDED_AT: u32 = 20;
    /// The height of the PQ3 deposit.
    const PQ3_DEPOSIT_AT: u32 = 30;
    /// The expiry height of the PQ3 deposit transaction.
    const PQ3_DEPOSIT_EXPIRY: u32 = 100;

    const ORCHARD: UnifiedAddressRequest =
        UnifiedAddressRequest::unsafe_custom(Require, Omit, Omit);
    const ORCHARD_P2PKH: UnifiedAddressRequest =
        UnifiedAddressRequest::unsafe_custom(Require, Omit, Require);

    fn index() -> DiversifierIndex {
        DiversifierIndex::from(INDEX)
    }

    fn new_wallet<P: Parameters + Clone + 'static>(
        params: P,
    ) -> (tempfile::NamedTempFile, TestDb<P>, AccountUuid) {
        let (file, mut db) = wallet(params);
        let account = create_account(&mut db, &SEED);
        db.update_chain_tip(h(TIP)).unwrap();
        (file, db, account)
    }

    /// The row id of the address stored at `index`.
    fn address_id<P: Parameters + Clone + 'static>(
        db: &TestDb<P>,
        index: DiversifierIndex,
    ) -> AddressRef {
        AddressRef(
            db.conn
                .query_row(
                    "SELECT id FROM addresses WHERE key_scope = :external
                     AND diversifier_index_be = :index",
                    rusqlite::named_params![
                        ":external": KeyScope::EXTERNAL.encode(),
                        ":index": encode_diversifier_index_be(index),
                    ],
                    |row| row.get(0),
                )
                .unwrap(),
        )
    }

    /// Stores `address` at `index` as recorded by the wallet itself (as scanning does), exposed at
    /// [`FUNDED_AT`].
    fn record_as_scanned<P: Parameters + Clone + 'static>(
        db: &mut TestDb<P>,
        account: AccountUuid,
        index: DiversifierIndex,
        address: &UnifiedAddress,
    ) {
        let params = db.params.clone();
        let account = get_account(&db.conn, &params, account).unwrap().unwrap();
        upsert_address(
            &db.conn,
            &params,
            account.internal_id(),
            index,
            address,
            Some(h(FUNDED_AT)),
            false,
        )
        .unwrap();
    }

    fn reuse_error(result: Result<Option<UnifiedAddress>, SqliteClientError>) -> UnifiedAddress {
        match result {
            Err(SqliteClientError::DiversifierIndexReuse(i, held)) if i == index() => *held,
            other => panic!("expected DiversifierIndexReuse at {INDEX}: {other:?}"),
        }
    }

    /// WR5: an index the wallet recorded while scanning (here Orchard + P2PKH, as after a seed
    /// restore) can be asked for with other receivers: the address asked for is returned, the
    /// stored address keeps every receiver (so P2PKH stays watched), and from then on the index
    /// is held with the receivers asked for, so others are refused with the address held.
    #[test]
    fn an_index_the_wallet_recorded_can_be_asked_for_with_other_receivers() {
        let params = TcashNetwork::Regtest;
        let (_file, mut db, account) = new_wallet(params);
        record_scanned_orchard_note(&mut db, &params, account, index(), h(FUNDED_AT));
        let recorded = stored_address_at(&db, &params, account, index()).unwrap();
        assert!(recorded.orchard().is_some() && recorded.transparent().is_some());
        assert_eq!(
            requested_receivers(&db.conn, address_id(&db, index())).unwrap(),
            None
        );

        let asked = db
            .get_address_for_index(account, index(), ORCHARD)
            .unwrap()
            .unwrap();
        assert!(asked.orchard().is_some() && asked.transparent().is_none());
        assert_eq!(
            stored_address_at(&db, &params, account, index()).unwrap(),
            recorded
        );
        // The same receivers again: the same address.
        assert_eq!(
            db.get_address_for_index(account, index(), ORCHARD)
                .unwrap()
                .unwrap(),
            asked
        );
        // Others: refused, with the address held.
        assert_eq!(
            reuse_error(db.get_address_for_index(account, index(), ORCHARD_P2PKH)),
            asked
        );
    }

    /// An address recorded by scanning before WR5-1 has a Sapling receiver on TCASH; it can be
    /// asked for with Orchard + P2PKH (the rehearsal's refusal), and the stored address keeps
    /// every receiver it had.
    #[test]
    fn an_index_recorded_with_sapling_can_be_asked_for_without_it() {
        let params = TcashNetwork::Regtest;
        let (_file, mut db, account) = new_wallet(params);
        let index = index_with_sapling(&params);
        let ufvk = db
            .get_account(account)
            .unwrap()
            .unwrap()
            .ufvk()
            .unwrap()
            .clone();
        let with_sapling = ufvk
            .address(index, UnifiedAddressRequest::ALLOW_ALL)
            .unwrap();
        assert!(with_sapling.sapling().is_some());
        record_as_scanned(&mut db, account, index, &with_sapling);

        let asked = db
            .get_address_for_index(account, index, ORCHARD_P2PKH)
            .unwrap()
            .unwrap();
        assert!(asked.sapling().is_none());
        assert_eq!(
            stored_address_at(&db, &params, account, index).unwrap(),
            with_sapling
        );
    }

    /// Widening adds the receivers asked for to the stored address, and the P2PKH receiver
    /// added is watched (cached as the stored address's transparent receiver).
    #[test]
    fn widening_adds_the_receivers_asked_for() {
        let params = TcashNetwork::Regtest;
        let (_file, mut db, account) = new_wallet(params);
        let ufvk = db
            .get_account(account)
            .unwrap()
            .unwrap()
            .ufvk()
            .unwrap()
            .clone();
        let orchard_only = ufvk.address(index(), ORCHARD).unwrap();
        record_as_scanned(&mut db, account, index(), &orchard_only);

        let asked = db
            .get_address_for_index(account, index(), ORCHARD_P2PKH)
            .unwrap()
            .unwrap();
        assert_eq!(
            stored_address_at(&db, &params, account, index()).unwrap(),
            asked
        );
        let cached: Option<String> = db
            .conn
            .query_row(
                "SELECT cached_transparent_receiver_address FROM addresses WHERE id = :id",
                rusqlite::named_params![":id": address_id(&db, index()).0],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(cached, Some(asked.transparent().unwrap().encode(&params)));
    }

    /// A failure after the widening, in the same database transaction, leaves the stored address
    /// and the record of what was asked for as they were.
    #[test]
    fn widening_rolls_back_with_its_transaction() {
        let params = TcashNetwork::Regtest;
        let (_file, mut db, account) = new_wallet(params);
        let ufvk = db
            .get_account(account)
            .unwrap()
            .unwrap()
            .ufvk()
            .unwrap()
            .clone();
        let orchard_only = ufvk.address(index(), ORCHARD).unwrap();
        record_as_scanned(&mut db, account, index(), &orchard_only);

        let result = db.transactionally(|wdb| {
            wdb.get_address_for_index(account, index(), ORCHARD_P2PKH)?;
            Err::<(), _>(SqliteClientError::CorruptedData("injected".into()))
        });
        assert!(result.is_err());
        assert_eq!(
            stored_address_at(&db, &params, account, index()).unwrap(),
            orchard_only
        );
        assert_eq!(
            requested_receivers(&db.conn, address_id(&db, index())).unwrap(),
            None
        );
    }

    /// Zcash networks keep upstream behaviour: an exposed index asked for with other receivers
    /// is refused, whoever recorded it.
    #[test]
    fn zcash_networks_refuse_other_receivers_at_an_exposed_index() {
        let params = consensus::Network::TestNetwork;
        let (_file, mut db, account) = new_wallet(params);
        let ufvk = db
            .get_account(account)
            .unwrap()
            .unwrap()
            .ufvk()
            .unwrap()
            .clone();
        let recorded = ufvk.address(index(), ORCHARD_P2PKH).unwrap();
        record_as_scanned(&mut db, account, index(), &recorded);
        assert_eq!(
            reuse_error(db.get_address_for_index(account, index(), ORCHARD)),
            recorded
        );
    }

    /// WR5: a PQ3 receiver added on top of the receivers held at an index is not a conflict,
    /// whether a caller asked for the index before or the wallet recorded it.
    #[test]
    fn a_pq3_receiver_on_top_of_a_held_set_is_not_a_conflict() {
        let params = TcashNetwork::Regtest;
        let (_file, mut db, account) = new_wallet(params);
        let seed = SecretVec::new(SEED.to_vec());
        let scanned = DiversifierIndex::from(INDEX + 1);
        record_scanned_orchard_note(&mut db, &params, account, scanned, h(FUNDED_AT));
        let held = db
            .get_address_for_index(account, index(), ORCHARD_P2PKH)
            .unwrap()
            .unwrap();
        for index in [index(), scanned] {
            // The PQ3 receiver is not part of the stored request: the same request again.
            let ua = db
                .get_address_for_index(account, index, ORCHARD_P2PKH)
                .unwrap()
                .unwrap();
            if index == self::index() {
                assert_eq!(ua, held);
            }
            let (pq3, _) = db
                .tcash_pq3_generate_unified_address(
                    account,
                    &seed,
                    AtDiversifierIndex(index),
                    &ua.encode(&params),
                    |a| Ok::<_, SqliteClientError>(format!("{INDEX}+pq3-{}", a.index())),
                )
                .unwrap();
            assert_eq!(
                pq3.index(),
                PQ3_EXPLICIT_INDEX_BASE + u32::try_from(index).unwrap()
            );
            // And without the PQ3 receiver again.
            assert_eq!(
                db.get_address_for_index(account, index, ORCHARD_P2PKH)
                    .unwrap()
                    .unwrap(),
                ua
            );
        }
    }

    /// The Mainnet-bridge requirement: a deposit address handed out at an explicit index with a
    /// PQ3 receiver (`["orchard","pq3"]`) and funded, after a seed restore, is recorded by the
    /// scan with the wallet's receivers (Orchard + P2PKH); asking for it again with the caller's
    /// receivers gives the same address and PQ3 receiver, and a rescan (`repair rescan`, which
    /// stores the transactions of the rescanned blocks again) then finds the PQ3 deposit made to
    /// it before, which the restored wallet had not seen.
    #[test]
    fn a_restored_wallet_sees_a_tcpq_deposit_to_a_funded_index_after_re_derive_and_rescan() {
        let params = TcashNetwork::Regtest;
        let seed = SecretVec::new(SEED.to_vec());
        let hand_out = |db: &mut TestDb<TcashNetwork>, account| {
            let ua = db
                .get_address_for_index(account, index(), ORCHARD)
                .unwrap()
                .unwrap();
            db.tcash_pq3_generate_unified_address(
                account,
                &seed,
                AtDiversifierIndex(index()),
                &ua.encode(&params),
                |a| Ok::<_, SqliteClientError>(format!("deposit+pq3-{}", a.index())),
            )
            .unwrap()
        };

        // The wallet that handed the address out.
        let (_file, mut original, account) = new_wallet(params);
        let (pq3, encoding) = hand_out(&mut original, account);
        let deposit = tcash_tx(
            None,
            vec![OutPoint::new([9; 32], 0)],
            vec![pq_out(PAYMENT_VALUE, &pq3)],
            PQ3_DEPOSIT_EXPIRY,
        );

        // The restored wallet: the scan records the funded index, and does not see the PQ3
        // deposit (the PQ3 receiver at an explicit index is derived only when asked for).
        let (_file2, mut restored, account) = new_wallet(params);
        record_scanned_orchard_note(&mut restored, &params, account, index(), h(FUNDED_AT));
        store(&mut restored, &deposit, Some(PQ3_DEPOSIT_AT));
        let unspent = |db: &TestDb<TcashNetwork>| {
            db.tcash_pq3_unspent_outputs(account, None, h(TIP + 1))
                .unwrap()
                .iter()
                .map(|o| (o.address().index(), u64::from(o.value())))
                .collect::<Vec<_>>()
        };
        assert_eq!(unspent(&restored), vec![]);

        // Re-derive: the same address, with the same PQ3 receiver.
        let (pq3_again, encoding_again) = hand_out(&mut restored, account);
        assert_eq!(
            (pq3_again.alg(), pq3_again.key_hash(), pq3_again.index()),
            (pq3.alg(), pq3.key_hash(), pq3.index())
        );
        assert_eq!(encoding_again, encoding);

        // Rescan: the deposit is found.
        store(&mut restored, &deposit, Some(PQ3_DEPOSIT_AT));
        assert_eq!(
            unspent(&restored),
            vec![(PQ3_EXPLICIT_INDEX_BASE + INDEX, PAYMENT_VALUE)]
        );
    }
}
