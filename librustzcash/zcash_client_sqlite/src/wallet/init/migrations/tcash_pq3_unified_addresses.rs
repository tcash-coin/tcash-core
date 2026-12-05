//! TCASH WR2-8: records the encoding of each unified address the wallet handed out with a PQ3
//! receiver.
//!
//! The wallet stores a unified address without its PQ3 receiver (`addresses.address`, the
//! encoding of the receivers `zcash_keys` knows), and adds the PQ3 receiver only to the string it
//! hands out. A transaction list reporting the stored encoding then named a different string
//! than the one given to the payer. This table maps the stored encoding to the one handed out.

use std::collections::HashSet;

use schemerz_rusqlite::RusqliteMigration;
use uuid::Uuid;

use super::{tcash_failed_transactions, tcash_pq3_addresses};
use crate::wallet::{db, init::WalletMigrationError};

/// Identifies this migration in the wallet's schema-migration DAG.
pub const MIGRATION_ID: Uuid = Uuid::from_u128(0x2d6c1a53_7f0e_4c4b_9a8e_5b3f0c71d2a9);

// `tcash_pq3_addresses` creates the table this one references; `tcash_failed_transactions`
// orders this after the other TCASH migrations.
pub(super) const DEPENDENCIES: &[Uuid] = &[
    tcash_pq3_addresses::MIGRATION_ID,
    tcash_failed_transactions::MIGRATION_ID,
];

pub(super) struct Migration;

impl schemerz::Migration<Uuid> for Migration {
    fn id(&self) -> Uuid {
        MIGRATION_ID
    }

    fn dependencies(&self) -> HashSet<Uuid> {
        DEPENDENCIES.iter().copied().collect()
    }

    fn description(&self) -> &'static str {
        "Records the encoding of each unified address handed out with a PQ3 receiver (TCASH)."
    }
}

impl RusqliteMigration for Migration {
    type Error = WalletMigrationError;

    fn up(&self, transaction: &rusqlite::Transaction) -> Result<(), Self::Error> {
        // The table as this migration created it; `tcash_pq3_shared_unified_receivers` later
        // drops the uniqueness of `pq3_address_id`.
        transaction.execute_batch(&format!(
            "CREATE TABLE tcash_pq3_unified_addresses (
                id INTEGER PRIMARY KEY,
                address TEXT NOT NULL,
                pq3_address_id INTEGER NOT NULL UNIQUE
                    REFERENCES tcash_pq3_addresses(id) ON DELETE CASCADE,
                encoding TEXT NOT NULL UNIQUE
             );
             {};",
            db::INDEX_TCASH_PQ3_UNIFIED_ADDRESSES_ADDRESS,
        ))?;
        Ok(())
    }

    fn down(&self, _transaction: &rusqlite::Transaction) -> Result<(), Self::Error> {
        Err(WalletMigrationError::CannotRevert(MIGRATION_ID))
    }
}

#[cfg(test)]
mod tests {
    use crate::wallet::init::migrations::tests::test_migrate;

    #[test]
    fn migrate() {
        test_migrate(&[super::MIGRATION_ID]);
    }
}
