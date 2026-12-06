//! Tests for the TCASH receiver restriction in address generation ([`super::chain_address_request`]).
//!
//! TCASH has no Sapling pool, so a TCASH wallet must never create, store or show an address with
//! a Sapling receiver. Zcash wallets keep upstream behaviour.

use rusqlite::{Connection, OptionalExtension};
use secrecy::SecretVec;
use tempfile::NamedTempFile;
use zcash_client_backend::data_api::{AccountBirthday, WalletRead, WalletWrite, chain::ChainState};
use zcash_keys::{
    address::{Address, UnifiedAddress},
    keys::{
        AddressGenerationError, ReceiverRequirement::*, UnifiedAddressRequest, UnifiedSpendingKey,
    },
};
use zcash_primitives::block::BlockHash;
use zcash_protocol::consensus::{
    self, BlockHeight, MAIN_NETWORK, NetworkUpgrade, Parameters, TEST_NETWORK, TcashNetwork,
};
use zip32::{AccountId, DiversifierIndex};

use super::chain_address_request;
use crate::{
    WalletDb,
    error::SqliteClientError,
    testing::db::{test_clock, test_rng},
    util::testing::FixedClock,
    wallet::init::WalletMigrator,
};

#[cfg(feature = "orchard")]
use {
    incrementalmerkletree::Position,
    orchard::{
        ValuePool,
        note::{Note, NoteVersion, RandomSeed, Rho},
        value::NoteValue,
    },
    zcash_client_backend::wallet::WalletOrchardOutput,
    zcash_note_encryption::EphemeralKeyBytes,
};

/// The seed of every test account.
const SEED: [u8; 32] = [7; 32];

type TestDb<P> = WalletDb<Connection, P, FixedClock, rand_chacha::ChaChaRng>;

/// A fresh, migrated wallet database for `params`.
fn wallet<P: Parameters + Clone + 'static>(params: P) -> (NamedTempFile, TestDb<P>) {
    let file = NamedTempFile::new().unwrap();
    let mut db = WalletDb::for_path(file.path(), params, test_clock(), test_rng()).unwrap();
    WalletMigrator::new().init_or_migrate(&mut db).unwrap();
    (file, db)
}

/// Creates the account of [`SEED`], born just before Sapling activation, and sets the chain tip
/// to its birthday so that addresses can be exposed.
fn create_account<P: Parameters + Clone + 'static>(
    db: &mut TestDb<P>,
    params: &P,
) -> crate::AccountUuid {
    let birthday_height = params
        .activation_height(NetworkUpgrade::Sapling)
        .map_or(BlockHeight::from_u32(0), |h| h - 1);
    let birthday =
        AccountBirthday::from_parts(ChainState::empty(birthday_height, BlockHash([0; 32])), None);
    let (account, _) = db
        .create_account("test", &SecretVec::new(SEED.to_vec()), &birthday, None)
        .unwrap();
    db.update_chain_tip(birthday_height + 1).unwrap();
    account
}

/// Every address the wallet stores for `account` (including those it shows through
/// `list_addresses`), decoded.
fn stored_addresses<P: Parameters + Clone + 'static>(
    db: &TestDb<P>,
    params: &P,
    account: crate::AccountUuid,
) -> Vec<Address> {
    let mut stmt = db
        .conn
        .prepare(
            "SELECT addresses.address FROM addresses
             JOIN accounts ON accounts.id = addresses.account_id
             WHERE accounts.uuid = :uuid",
        )
        .unwrap();
    let stored: Vec<Address> = stmt
        .query_map(
            rusqlite::named_params! {":uuid": account.expose_uuid()},
            |row| row.get::<_, String>(0),
        )
        .unwrap()
        .map(|s| Address::decode(params, &s.unwrap()).expect("stored addresses decode"))
        .collect();
    let shown = db.list_addresses(account).unwrap();
    assert!(!shown.is_empty());
    assert!(!stored.is_empty());
    stored
}

fn has_sapling(address: &Address) -> bool {
    match address {
        Address::Sapling(_) => true,
        Address::Unified(ua) => ua.sapling().is_some(),
        Address::Transparent(_) | Address::Tex(_) | Address::PqTransparent { .. } => false,
    }
}

/// The ways a wallet generates and stores addresses: account creation (the default address,
/// from `AllAvailableKeys`, and the pre-generated transparent gap addresses),
/// `get_next_available_address` and `get_address_for_index`.
fn exercise_address_generation<P: Parameters + Clone + 'static>(
    params: P,
) -> (Vec<Address>, Result<(), SqliteClientError>) {
    let (_file, mut db) = wallet(params.clone());
    let account = create_account(&mut db, &params);
    // (`AllAvailableKeys` is what account creation uses for the default address. Asked of
    // `get_next_available_address` on Zcash it requires Sapling and transparent at once, which
    // runs into the transparent gap limit; that is upstream behaviour and not under test here.)
    for request in [
        UnifiedAddressRequest::ALLOW_ALL,
        UnifiedAddressRequest::unsafe_custom(Allow, Allow, Omit),
    ] {
        db.get_next_available_address(account, request)
            .unwrap()
            .expect("account exists");
    }
    for index in [1_000u32, 2_000] {
        db.get_address_for_index(
            account,
            DiversifierIndex::from(index),
            UnifiedAddressRequest::ALLOW_ALL,
        )
        .unwrap();
    }
    // A request that requires a Sapling receiver.
    let require_sapling = db
        .get_next_available_address(
            account,
            UnifiedAddressRequest::unsafe_custom(Allow, Require, Omit),
        )
        .map(|_| ());
    (stored_addresses(&db, &params, account), require_sapling)
}

/// On every TCASH network, no address the wallet creates, stores or lists has a Sapling
/// receiver, every unified address has an Orchard one, and a request requiring Sapling is
/// refused.
#[test]
fn tcash_wallets_never_store_sapling_receivers() {
    for network in [
        TcashNetwork::Main,
        TcashNetwork::Test,
        TcashNetwork::Regtest,
    ] {
        let (addresses, require_sapling) = exercise_address_generation(network);
        for address in &addresses {
            assert!(!has_sapling(address), "{network:?}: {address:?}");
            if let Address::Unified(ua) = address {
                assert!(ua.orchard().is_some(), "{network:?}: {address:?}");
            }
        }
        assert!(
            matches!(
                require_sapling,
                Err(SqliteClientError::AddressGeneration(
                    AddressGenerationError::ReceiverTypeNotSupported(_)
                ))
            ),
            "{network:?}: {require_sapling:?}"
        );
    }
}

/// Zcash wallets keep upstream behaviour: Sapling receivers are generated and stored.
#[test]
fn zcash_wallets_keep_sapling_receivers() {
    for network in [
        consensus::Network::MainNetwork,
        consensus::Network::TestNetwork,
    ] {
        let (addresses, require_sapling) = exercise_address_generation(network);
        assert!(addresses.iter().any(has_sapling), "{network:?}");
        require_sapling.unwrap();
    }
}

/// [`chain_address_request`] maps requests on TCASH and passes them through on Zcash.
#[test]
fn chain_address_request_per_chain() {
    let ufvk = UnifiedSpendingKey::from_seed(&TEST_NETWORK, &SEED, AccountId::ZERO)
        .unwrap()
        .to_unified_full_viewing_key();
    let uivk = ufvk.to_unified_incoming_viewing_key();

    let requirements = |request: UnifiedAddressRequest| match request {
        UnifiedAddressRequest::Custom(r) => (r.orchard(), r.sapling(), r.p2pkh()),
        UnifiedAddressRequest::AllAvailableKeys => panic!("expected a custom request"),
    };

    // Zcash: unchanged, including AllAvailableKeys.
    assert!(matches!(
        chain_address_request(
            &MAIN_NETWORK,
            &uivk,
            UnifiedAddressRequest::AllAvailableKeys
        ),
        Ok(UnifiedAddressRequest::AllAvailableKeys)
    ));
    assert_eq!(
        requirements(
            chain_address_request(
                &TEST_NETWORK,
                &uivk,
                UnifiedAddressRequest::unsafe_custom(Allow, Require, Omit)
            )
            .unwrap()
        ),
        (Allow, Require, Omit)
    );

    // TCASH: Sapling omitted, or refused when required.
    let tcash = TcashNetwork::Regtest;
    assert_eq!(
        requirements(
            chain_address_request(&tcash, &uivk, UnifiedAddressRequest::AllAvailableKeys).unwrap()
        ),
        (Require, Omit, Require)
    );
    assert_eq!(
        requirements(
            chain_address_request(&tcash, &uivk, UnifiedAddressRequest::ALLOW_ALL).unwrap()
        ),
        (Allow, Omit, Allow)
    );
    assert!(matches!(
        chain_address_request(
            &tcash,
            &uivk,
            UnifiedAddressRequest::unsafe_custom(Allow, Require, Omit)
        ),
        Err(AddressGenerationError::ReceiverTypeNotSupported(_))
    ));
    // Sapling alone cannot be the shielded receiver on TCASH.
    assert!(matches!(
        chain_address_request(
            &tcash,
            &uivk,
            UnifiedAddressRequest::unsafe_custom(Omit, Allow, Require)
        ),
        Err(AddressGenerationError::NoSatisfiableReceiver)
    ));
}

/// Records, as scanning does when it finds an Orchard note paid to the account's address at
/// `index` (`put_received_note` through `ensure_address`), that address as exposed at `height`.
#[cfg(feature = "orchard")]
pub(crate) fn record_scanned_orchard_note<P: Parameters + Clone + 'static>(
    db: &mut TestDb<P>,
    params: &P,
    account: crate::AccountUuid,
    index: DiversifierIndex,
    height: BlockHeight,
) {
    let recipient = UnifiedSpendingKey::from_seed(params, &SEED, AccountId::ZERO)
        .unwrap()
        .to_unified_full_viewing_key()
        .orchard()
        .unwrap()
        .address_at(index, zip32::Scope::External);
    let rho = Option::from(Rho::from_bytes(&[0; 32])).unwrap();
    let rseed = Option::from(RandomSeed::from_bytes([0x1b; 32], &rho)).unwrap();
    let note: Note = Option::from(Note::from_parts(
        recipient,
        NoteValue::from_raw(NOTE_VALUE),
        rho,
        rseed,
        NoteVersion::V2,
    ))
    .unwrap();
    let output = WalletOrchardOutput::from_parts(
        0,
        EphemeralKeyBytes([0; 32]),
        (note, ValuePool::Orchard),
        false,
        Position::from(0u64),
        None,
        account,
        Some(zip32::Scope::External),
    );
    let tx = db.conn.transaction().unwrap();
    super::orchard::ensure_address(&tx, params, &output, Some(height)).unwrap();
    tx.commit().unwrap();
}

/// The value of the notes [`record_scanned_orchard_note`] records (any value will do).
#[cfg(feature = "orchard")]
const NOTE_VALUE: u64 = 10_000;

/// The address stored for `account` at `index` (external scope), decoded, if any.
pub(crate) fn stored_address_at<P: Parameters + Clone + 'static>(
    db: &TestDb<P>,
    params: &P,
    account: crate::AccountUuid,
    index: DiversifierIndex,
) -> Option<UnifiedAddress> {
    db.conn
        .query_row(
            "SELECT addresses.address FROM addresses
             JOIN accounts ON accounts.id = addresses.account_id
             WHERE accounts.uuid = :uuid AND key_scope = :external
             AND diversifier_index_be = :index",
            rusqlite::named_params! {
                ":uuid": account.expose_uuid(),
                ":external": super::KeyScope::EXTERNAL.encode(),
                ":index": super::encoding::encode_diversifier_index_be(index),
            },
            |row| row.get::<_, String>(0),
        )
        .optional()
        .unwrap()
        .map(
            |s| match Address::decode(params, &s).expect("stored addresses decode") {
                Address::Unified(ua) => *ua,
                other => panic!("not a unified address: {other:?}"),
            },
        )
}

/// The first diversifier index from 1000 at which the account of [`SEED`] has a Sapling
/// receiver (below 2^31, so it has a transparent receiver too).
#[cfg(feature = "orchard")]
pub(crate) fn index_with_sapling<P: Parameters>(params: &P) -> DiversifierIndex {
    UnifiedSpendingKey::from_seed(params, &SEED, AccountId::ZERO)
        .unwrap()
        .to_unified_full_viewing_key()
        .sapling()
        .unwrap()
        .find_address(DiversifierIndex::from(1_000u32))
        .unwrap()
        .0
}

/// WR5-1: scanning records a funded diversifier index that the wallet had not stored (as after a
/// seed restore) without a Sapling receiver on TCASH, with Orchard and P2PKH. Zcash networks keep
/// upstream behaviour (every receiver the key has).
#[cfg(feature = "orchard")]
#[test]
fn scanning_records_a_funded_index_without_sapling_on_tcash() {
    fn recorded<P: Parameters + Clone + 'static>(params: P) -> UnifiedAddress {
        let (_file, mut db) = wallet(params.clone());
        let account = create_account(&mut db, &params);
        let index = index_with_sapling(&params);
        assert!(stored_address_at(&db, &params, account, index).is_none());
        let tip = db.chain_height().unwrap().unwrap();
        record_scanned_orchard_note(&mut db, &params, account, index, tip);
        stored_address_at(&db, &params, account, index).expect("recorded by the scan")
    }
    for network in [
        TcashNetwork::Main,
        TcashNetwork::Test,
        TcashNetwork::Regtest,
    ] {
        let ua = recorded(network);
        assert!(
            ua.orchard().is_some() && ua.sapling().is_none() && ua.transparent().is_some(),
            "{network:?}"
        );
    }
    for network in [
        consensus::Network::MainNetwork,
        consensus::Network::TestNetwork,
    ] {
        let ua = recorded(network);
        assert!(
            ua.orchard().is_some() && ua.sapling().is_some() && ua.transparent().is_some(),
            "{network:?}"
        );
    }
}
