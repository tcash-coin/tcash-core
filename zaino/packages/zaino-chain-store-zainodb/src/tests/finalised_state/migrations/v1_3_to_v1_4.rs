//! TCASH (PLAN-PHASE4 ZN7): v1.3.0 to v1.4.0 migration tests (the PQ3 address index).
//!
//! Coverage note: the test vectors are Zcash Regtest blocks, so this exercises the Zcash arm (no
//! PQ3 data can exist; the migration only advances the version and the new tables stay empty).
//! The TCASH arm refetches every block from `TcashPq` activation from the validator; it needs
//! TCASH test vectors with PQ3 transactions (and Ironwood commitment roots, which `FakeValidator`
//! does not serve) and is not unit-tested here. The write and rollback paths it shares with the
//! block writer are tested in `v1::pq3_index_follows_block_writes_and_rollbacks`.

use std::path::PathBuf;
use tempfile::TempDir;
use zaino_common::network::ActivationHeights;

use crate::config::{StoreSettings, ZainoDbConfig};
use crate::store::capability::{Capability, DbVersion, MigrationStatus};
use crate::store::finalised_source::v1::DB_VERSION_V1;
use crate::store::FinalisedState;
use crate::tests::fixtures::{fake_validator_with_tip, load_test_vectors, TestVectorData};
use crate::tests::init_tracing;
use crate::types::Height;
use zaino_chain_store::{ChainStoreConfig, PqAddressIndex as _};
use zaino_status::StatusType;

/// A v1.3.0 Zcash database migrates to v1.4.0, validates, keeps its height, advertises the PQ3
/// index, and answers every PQ3 query with an empty history.
// multi_thread required: the background validator runs blocking LMDB validation inline on its
// task, which would starve this test's status polling on a current-thread runtime.
#[tokio::test(flavor = "multi_thread")]
async fn v1_3_0_cache_migrates_to_v1_4_0_with_an_empty_pq3_index() {
    init_tracing();

    let TestVectorData { blocks, .. } = load_test_vectors().unwrap();
    let active_height = Height(150);
    let temporary_directory: TempDir = tempfile::tempdir().unwrap();
    let database_path: PathBuf = temporary_directory.path().to_path_buf();
    let database_config = StoreSettings::new(
        ChainStoreConfig::at_path(database_path),
        ZainoDbConfig::new(ActivationHeights::default().to_regtest_network()),
    );
    let source = fake_validator_with_tip(&blocks.clone(), active_height.0);

    let v1_3_0 = DbVersion::new(1, 3, 0);
    assert!(!v1_3_0.capability().has(Capability::PQ_ADDRESS_INDEX));
    let old_database =
        FinalisedState::build_db_to_version(database_config.clone(), source.clone(), v1_3_0)
            .await
            .unwrap();
    old_database.wait_until_synced().await;
    assert_eq!(old_database.get_metadata().await.unwrap().version, v1_3_0);
    old_database.shutdown().await.unwrap();
    drop(old_database);

    let migrated = std::sync::Arc::new(
        FinalisedState::spawn(
            database_config.store.clone(),
            database_config.db.clone(),
            source.clone(),
        )
        .await
        .unwrap(),
    );
    migrated.wait_until_synced().await;
    assert_eq!(migrated.status(), StatusType::Ready);

    let metadata = migrated.get_metadata().await.unwrap();
    assert_eq!(metadata.version, DB_VERSION_V1);
    assert_eq!(DB_VERSION_V1, DbVersion::new(1, 4, 0));
    assert_eq!(metadata.migration_status, MigrationStatus::Empty);
    assert!(DB_VERSION_V1.capability().has(Capability::PQ_ADDRESS_INDEX));
    assert_eq!(migrated.db_height().await.unwrap(), Some(active_height));

    let mut lock = [7u8; crate::types::PQ_LOCK_LEN];
    lock[0] = 1;
    let events = migrated
        .to_reader()
        .pq_address_events(
            &[zaino_primitives::types::PqLock(lock)],
            zaino_primitives::types::Height::GENESIS,
            zaino_primitives::types::Height::try_from(active_height.0).unwrap(),
        )
        .await
        .unwrap();
    assert!(events.is_empty());

    migrated.shutdown().await.unwrap();
}
