//! TCASH (PLAN P49 (2), audit FC-06): lets several handed-out unified addresses share one PQ3
//! receiver.
//!
//! A unified address handed out with a PQ3 receiver took a new PQ3 address each time, filling the
//! PQ3 gap limit with unused addresses. The wallet now gives a new default unified address (at a
//! wallet-chosen index) the PQ3 receiver of the last such address while that PQ3 address has
//! received nothing, so `tcash_pq3_unified_addresses.pq3_address_id` is no longer unique, and
//! the new column `shareable` marks the rows whose receiver may be shared (existing rows: not).

use std::collections::HashSet;

use schemerz_rusqlite::RusqliteMigration;
use uuid::Uuid;

use super::tcash_pq3_pending_spends;
use crate::wallet::{db, init::WalletMigrationError};

/// Identifies this migration in the wallet's schema-migration DAG.
pub const MIGRATION_ID: Uuid = Uuid::from_u128(0x9e6840ad_349a_4f29_89fb_d463945b2daf);

// Ordered after the other TCASH migrations.
pub(super) const DEPENDENCIES: &[Uuid] = &[tcash_pq3_pending_spends::MIGRATION_ID];

pub(super) struct Migration;

impl schemerz::Migration<Uuid> for Migration {
    fn id(&self) -> Uuid {
        MIGRATION_ID
    }

    fn dependencies(&self) -> HashSet<Uuid> {
        DEPENDENCIES.iter().copied().collect()
    }

    fn description(&self) -> &'static str {
        "Lets handed-out unified addresses share a PQ3 receiver (TCASH)."
    }
}

impl RusqliteMigration for Migration {
    type Error = WalletMigrationError;

    fn up(&self, transaction: &rusqlite::Transaction) -> Result<(), Self::Error> {
        transaction.execute_batch(&format!(
            r#"CREATE TABLE tcash_pq3_unified_addresses_new (
                id INTEGER PRIMARY KEY,
                address TEXT NOT NULL,
                pq3_address_id INTEGER NOT NULL
                    REFERENCES tcash_pq3_addresses(id) ON DELETE CASCADE,
                encoding TEXT NOT NULL UNIQUE,
                shareable INTEGER NOT NULL DEFAULT 0
            );
            INSERT INTO tcash_pq3_unified_addresses_new
                (id, address, pq3_address_id, encoding, shareable)
                SELECT id, address, pq3_address_id, encoding, 0
                FROM tcash_pq3_unified_addresses;
            DROP TABLE tcash_pq3_unified_addresses;
            ALTER TABLE tcash_pq3_unified_addresses_new RENAME TO tcash_pq3_unified_addresses;
            {};
            {};"#,
            db::INDEX_TCASH_PQ3_UNIFIED_ADDRESSES_ADDRESS,
            db::INDEX_TCASH_PQ3_UNIFIED_ADDRESSES_PQ3_ADDRESS,
        ))?;
        Ok(())
    }

    fn down(&self, _transaction: &rusqlite::Transaction) -> Result<(), Self::Error> {
        Err(WalletMigrationError::CannotRevert(MIGRATION_ID))
    }
}

#[cfg(test)]
mod tests {
    use rusqlite::named_params;
    use secrecy::SecretVec;
    use tempfile::NamedTempFile;
    use zcash_protocol::consensus::TcashNetwork;

    use crate::{
        WalletDb,
        testing::db::{test_clock, test_rng},
        wallet::init::{WalletMigrator, migrations::tests::test_migrate},
    };

    #[test]
    fn migrate() {
        test_migrate(&[super::MIGRATION_ID]);
    }

    /// A row recorded before the migration is kept, and a second row may then share its PQ3
    /// address.
    #[test]
    fn rows_are_kept_and_pq3_receivers_may_be_shared() {
        let file = NamedTempFile::new().unwrap();
        let mut db = WalletDb::for_path(
            file.path(),
            TcashNetwork::Regtest,
            test_clock(),
            test_rng(),
        )
        .unwrap();
        WalletMigrator::new()
            .with_seed(SecretVec::new(vec![7; 32]))
            .ignore_seed_relevance()
            .init_or_migrate_to(&mut db, &[super::DEPENDENCIES[0]])
            .unwrap();
        let insert_address = "INSERT INTO tcash_pq3_addresses
            (account_id, address_index, alg, key_hash, exposed)
            VALUES (1, 0, 1, zeroblob(32), 1)";
        let insert_ua = "INSERT INTO tcash_pq3_unified_addresses (address, pq3_address_id, encoding)
            VALUES (:address, 1, :encoding)";
        db.conn.execute_batch("PRAGMA foreign_keys = OFF").unwrap();
        db.conn.execute(insert_address, []).unwrap();
        db.conn
            .execute(insert_ua, named_params![":address": "a", ":encoding": "ua-a"])
            .unwrap();
        // Before: the PQ3 address could be the receiver of one unified address only.
        assert!(
            db.conn
                .execute(insert_ua, named_params![":address": "b", ":encoding": "ua-b"])
                .is_err()
        );

        WalletMigrator::new()
            .with_seed(SecretVec::new(vec![7; 32]))
            .ignore_seed_relevance()
            .init_or_migrate_to(&mut db, &[super::MIGRATION_ID])
            .unwrap();
        db.conn.execute_batch("PRAGMA foreign_keys = OFF").unwrap();
        db.conn
            .execute(insert_ua, named_params![":address": "b", ":encoding": "ua-b"])
            .unwrap();
        let rows: Vec<(String, String, bool)> = db
            .conn
            .prepare(
                "SELECT address, encoding, shareable FROM tcash_pq3_unified_addresses ORDER BY id",
            )
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        // Rows from before the migration are not shareable: default addresses never take their
        // receiver (it may be a caller's per-user address).
        assert_eq!(
            rows,
            vec![
                ("a".into(), "ua-a".into(), false),
                ("b".into(), "ua-b".into(), false)
            ]
        );
    }
}
