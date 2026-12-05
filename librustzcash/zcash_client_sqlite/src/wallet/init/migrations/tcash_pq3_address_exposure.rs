//! Marks which PQ3 addresses the wallet has handed out (`exposed`), so that it can hold
//! addresses it has derived ahead of use, as a gap limit, without handing them out: those are
//! watched for funds (seed restore) but not listed. Existing addresses were all handed out.

use std::collections::HashSet;

use schemerz_rusqlite::RusqliteMigration;
use uuid::Uuid;

use super::tcash_pq3_outputs;
use crate::wallet::init::WalletMigrationError;

/// Identifies this migration in the wallet's schema-migration DAG.
pub const MIGRATION_ID: Uuid = Uuid::from_u128(0x88b1a84d_2f47_4737_a812_6a111b2ad265);

// `tcash_pq3_outputs` defines "used" PQ3 addresses (those with received outputs).
pub(super) const DEPENDENCIES: &[Uuid] = &[tcash_pq3_outputs::MIGRATION_ID];

pub(super) struct Migration;

impl schemerz::Migration<Uuid> for Migration {
    fn id(&self) -> Uuid {
        MIGRATION_ID
    }

    fn dependencies(&self) -> HashSet<Uuid> {
        DEPENDENCIES.iter().copied().collect()
    }

    fn description(&self) -> &'static str {
        "Marks the TCASH PQ3 addresses that were handed out, so that gap-limit addresses can be held unexposed."
    }
}

impl RusqliteMigration for Migration {
    type Error = WalletMigrationError;

    fn up(&self, transaction: &rusqlite::Transaction) -> Result<(), Self::Error> {
        transaction.execute_batch(
            "ALTER TABLE tcash_pq3_addresses ADD COLUMN exposed INTEGER NOT NULL DEFAULT 1;",
        )?;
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
