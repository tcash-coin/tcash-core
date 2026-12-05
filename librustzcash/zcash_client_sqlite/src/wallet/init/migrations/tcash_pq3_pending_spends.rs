//! TCASH WR2-15: records spends of PQ3 outputs the wallet does not hold yet.
//!
//! History recovery can scan the block that spends a PQ3 output before the block that pays it
//! to the wallet. The spend was dropped, and the output, once found, was shown as unspent. This
//! table keeps such spends until the output is found (or until every earlier block is scanned,
//! when the output cannot be the wallet's).

use std::collections::HashSet;

use schemerz_rusqlite::RusqliteMigration;
use uuid::Uuid;

use super::tcash_pq3_unified_addresses;
use crate::wallet::{db, init::WalletMigrationError};

/// Identifies this migration in the wallet's schema-migration DAG.
pub const MIGRATION_ID: Uuid = Uuid::from_u128(0xbf95bf03_e78c_4395_bd30_37d48312218a);

// Ordered after the other TCASH migrations.
pub(super) const DEPENDENCIES: &[Uuid] = &[tcash_pq3_unified_addresses::MIGRATION_ID];

pub(super) struct Migration;

impl schemerz::Migration<Uuid> for Migration {
    fn id(&self) -> Uuid {
        MIGRATION_ID
    }

    fn dependencies(&self) -> HashSet<Uuid> {
        DEPENDENCIES.iter().copied().collect()
    }

    fn description(&self) -> &'static str {
        "Records spends of PQ3 outputs scanned before the outputs themselves (TCASH)."
    }
}

impl RusqliteMigration for Migration {
    type Error = WalletMigrationError;

    fn up(&self, transaction: &rusqlite::Transaction) -> Result<(), Self::Error> {
        transaction.execute_batch(db::TABLE_TCASH_PQ3_PENDING_SPENDS)?;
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
