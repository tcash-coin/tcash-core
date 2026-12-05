//! TCASH WR1-16: keeps the real expiry height of a transaction the wallet marked failed, and
//! restores it whenever the transaction is seen mined or stored again.
//!
//! [`WalletDb::mark_transaction_failed`] records that an unmined transaction can never be mined
//! by setting its `expiry_height` to the wallet's chain tip, so that every query treats it as
//! expired. Its own expiry height is saved in the new `tcash_failed_expiry_height` column. The
//! new trigger puts it back when any path records the transaction as mined (compact scanning,
//! full decryption, a status check, a transparent output), or when the transaction is stored
//! again with its real expiry height (seen in the mempool), and then clears the column. Without
//! it, compact scanning mined the transaction but left the stand-in expiry height, and a later
//! reorganization made the transaction look expired although it could still be mined.
//!
//! Existing rows get NULL: nothing was marked failed before this migration in a released wallet.
//!
//! [`WalletDb::mark_transaction_failed`]: crate::WalletDb::mark_transaction_failed

use std::collections::HashSet;

use schemerz_rusqlite::RusqliteMigration;
use uuid::Uuid;

use super::{fix_v_transactions_multi_account_totals, tcash_pq3_address_exposure, tx_observation_height};
use crate::wallet::{db, init::WalletMigrationError};

/// Identifies this migration in the wallet's schema-migration DAG.
pub const MIGRATION_ID: Uuid = Uuid::from_u128(0x04100cda_dab1_49c0_b882_82d2d3e74e24);

// `tx_observation_height` is the last migration to rebuild `transactions` (a rebuild would drop
// the column and the trigger); `fix_v_transactions_multi_account_totals` is the last to change
// the views over it; `tcash_pq3_address_exposure` orders this after the other TCASH migrations.
pub(super) const DEPENDENCIES: &[Uuid] = &[
    tx_observation_height::MIGRATION_ID,
    fix_v_transactions_multi_account_totals::MIGRATION_ID,
    tcash_pq3_address_exposure::MIGRATION_ID,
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
        "Keeps the real expiry height of a transaction marked failed, restoring it when the transaction is mined or stored again (TCASH)."
    }
}

impl RusqliteMigration for Migration {
    type Error = WalletMigrationError;

    fn up(&self, transaction: &rusqlite::Transaction) -> Result<(), Self::Error> {
        transaction.execute_batch(&format!(
            "ALTER TABLE transactions ADD COLUMN tcash_failed_expiry_height INTEGER;
             {};",
            db::TRIGGER_TCASH_FAILED_TRANSACTION_RESTORE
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

    use crate::wallet::init::migrations::tests::test_migrate;

    #[test]
    fn migrate() {
        test_migrate(&[super::MIGRATION_ID]);
    }

    /// An existing wallet with transactions migrates, keeping every row, with nothing marked
    /// failed.
    #[test]
    fn existing_transactions_are_kept_unmarked() {
        use schemerz_rusqlite::RusqliteMigration as _;

        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE transactions (
                id_tx INTEGER PRIMARY KEY,
                txid BLOB NOT NULL UNIQUE,
                mined_height INTEGER,
                expiry_height INTEGER
            );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO transactions (txid, mined_height, expiry_height)
             VALUES (x'01', NULL, :expiry), (x'02', 7, 9)",
            named_params![":expiry": 40],
        )
        .unwrap();
        let mut conn = conn;
        let tx = conn.transaction().unwrap();
        super::Migration.up(&tx).unwrap();
        tx.commit().unwrap();
        let rows: Vec<(Option<u32>, Option<u32>)> = conn
            .prepare("SELECT expiry_height, tcash_failed_expiry_height FROM transactions ORDER BY id_tx")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(rows, vec![(Some(40), None), (Some(9), None)]);
    }
}
