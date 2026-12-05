//! Adds the tables in which the wallet tracks TCASH post-quantum transparent (PQ3) outputs paid
//! to its PQ3 addresses, and the transactions that spend them.
//!
//! Mined status is not stored here: an output is mined exactly when its transaction is, so a
//! chain reorganization that un-mines the transaction (wallet truncation) un-mines the output
//! too, and a spend is current exactly while its transaction is mined or unexpired.

use std::collections::HashSet;

use schemerz_rusqlite::RusqliteMigration;
use uuid::Uuid;

use super::tcash_pq3_addresses;
use crate::wallet::init::WalletMigrationError;

/// Identifies this migration in the wallet's schema-migration DAG.
pub const MIGRATION_ID: Uuid = Uuid::from_u128(0x04e611dc_a8de_4bd7_b186_e766e410f484);

// `tcash_pq3_addresses` creates the table this one references.
pub(super) const DEPENDENCIES: &[Uuid] = &[tcash_pq3_addresses::MIGRATION_ID];

pub(super) struct Migration;

impl schemerz::Migration<Uuid> for Migration {
    fn id(&self) -> Uuid {
        MIGRATION_ID
    }

    fn dependencies(&self) -> HashSet<Uuid> {
        DEPENDENCIES.iter().copied().collect()
    }

    fn description(&self) -> &'static str {
        "Adds the tables of TCASH post-quantum transparent (PQ3) outputs received by the wallet and their spends."
    }
}

impl RusqliteMigration for Migration {
    type Error = WalletMigrationError;

    fn up(&self, transaction: &rusqlite::Transaction) -> Result<(), Self::Error> {
        transaction.execute_batch(
            "CREATE TABLE tcash_pq3_received_outputs (
                id INTEGER PRIMARY KEY,
                transaction_id INTEGER NOT NULL
                    REFERENCES transactions(id_tx) ON DELETE CASCADE,
                output_index INTEGER NOT NULL,
                address_id INTEGER NOT NULL
                    REFERENCES tcash_pq3_addresses(id) ON DELETE CASCADE,
                value_zat INTEGER NOT NULL,
                is_coinbase INTEGER NOT NULL,
                UNIQUE (transaction_id, output_index)
            );
            CREATE INDEX idx_tcash_pq3_received_outputs_address
                ON tcash_pq3_received_outputs (address_id);
            CREATE TABLE tcash_pq3_received_output_spends (
                output_id INTEGER NOT NULL
                    REFERENCES tcash_pq3_received_outputs(id) ON DELETE CASCADE,
                transaction_id INTEGER NOT NULL
                    REFERENCES transactions(id_tx) ON DELETE CASCADE,
                UNIQUE (output_id, transaction_id)
            );",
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
