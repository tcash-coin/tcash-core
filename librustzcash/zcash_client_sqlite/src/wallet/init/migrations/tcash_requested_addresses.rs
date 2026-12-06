//! TCASH (WR5): records the receivers a caller asked for at each diversifier index.
//!
//! The wallet stores an address at a diversifier index both when a caller asks for it
//! (`get_address_for_index`, `get_next_available_address`) and when scanning finds a payment to
//! it, and nothing told the two apart. The new table `tcash_requested_addresses` marks the
//! addresses a caller asked for, with the receivers asked for.
//!
//! Exposed addresses stored before this migration are marked as asked for with their stored
//! receivers (whether a caller asked for them is unknown, and that keeps them as they were),
//! except on the TCASH networks those with a Sapling receiver: no caller can ask for one there,
//! so the wallet recorded them itself while scanning.

use std::collections::HashSet;

use rusqlite::named_params;
use schemerz_rusqlite::RusqliteMigration;
use uuid::Uuid;
use zcash_protocol::consensus;

use super::tcash_pq3_shared_unified_receivers;
use crate::wallet::{KeyScope, db, encoding::ReceiverFlags, init::WalletMigrationError};

/// Identifies this migration in the wallet's schema-migration DAG.
pub const MIGRATION_ID: Uuid = Uuid::from_u128(0xd55303bb_0667_4619_8007_798e0f769585);

// Ordered after the other TCASH migrations.
pub(super) const DEPENDENCIES: &[Uuid] = &[tcash_pq3_shared_unified_receivers::MIGRATION_ID];

pub(super) struct Migration<P> {
    pub(super) params: P,
}

impl<P> schemerz::Migration<Uuid> for Migration<P> {
    fn id(&self) -> Uuid {
        MIGRATION_ID
    }

    fn dependencies(&self) -> HashSet<Uuid> {
        DEPENDENCIES.iter().copied().collect()
    }

    fn description(&self) -> &'static str {
        "Records the receivers a caller asked for at each diversifier index (TCASH)."
    }
}

impl<P: consensus::Parameters> RusqliteMigration for Migration<P> {
    type Error = WalletMigrationError;

    fn up(&self, transaction: &rusqlite::Transaction) -> Result<(), Self::Error> {
        transaction.execute_batch(db::TABLE_TCASH_REQUESTED_ADDRESSES)?;
        // The receiver flags that mark an address no caller can have asked for.
        let never_requested = match self.params.network_type().chain() {
            consensus::Chain::Zcash => ReceiverFlags::UNKNOWN,
            consensus::Chain::Tcash => ReceiverFlags::SAPLING,
        };
        transaction.execute(
            "INSERT INTO tcash_requested_addresses (address_id, receiver_flags)
             SELECT id, receiver_flags FROM addresses
             WHERE key_scope = :external
             AND diversifier_index_be IS NOT NULL
             AND exposed_at_height IS NOT NULL
             AND (receiver_flags & :never_requested) = 0",
            named_params![
                ":external": KeyScope::EXTERNAL.encode(),
                ":never_requested": never_requested.bits(),
            ],
        )?;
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
    use zcash_protocol::consensus::{self, Parameters, TcashNetwork};

    use crate::{
        WalletDb,
        testing::db::{test_clock, test_rng},
        wallet::{
            encoding::ReceiverFlags,
            init::{WalletMigrator, migrations::tests::test_migrate},
        },
    };

    #[test]
    fn migrate() {
        test_migrate(&[super::MIGRATION_ID]);
    }

    /// The flags of the addresses the migration marks as asked for, by diversifier index, for
    /// rows inserted before it: exposed with Orchard + P2PKH (1), exposed with Sapling (2), not
    /// exposed (3).
    fn marked_after_migration<P: Parameters + Clone + 'static>(params: P) -> Vec<(u8, i64)> {
        let file = NamedTempFile::new().unwrap();
        let mut db = WalletDb::for_path(file.path(), params, test_clock(), test_rng()).unwrap();
        WalletMigrator::new()
            .with_seed(SecretVec::new(vec![7; 32]))
            .ignore_seed_relevance()
            .init_or_migrate_to(&mut db, super::DEPENDENCIES)
            .unwrap();
        db.conn.execute_batch("PRAGMA foreign_keys = OFF").unwrap();
        let orchard_p2pkh = (ReceiverFlags::ORCHARD | ReceiverFlags::P2PKH).bits();
        let with_sapling =
            (ReceiverFlags::ORCHARD | ReceiverFlags::SAPLING | ReceiverFlags::P2PKH).bits();
        for (index, flags, exposed) in [
            (1u8, orchard_p2pkh, Some(10u32)),
            (2, with_sapling, Some(10)),
            (3, orchard_p2pkh, None),
        ] {
            let mut index_be = [0u8; 11];
            index_be[10] = index;
            db.conn
                .execute(
                    "INSERT INTO addresses
                        (account_id, key_scope, diversifier_index_be, address,
                         exposed_at_height, receiver_flags)
                     VALUES (1, 0, :index, :address, :exposed, :flags)",
                    named_params![
                        ":index": index_be,
                        ":address": format!("address-{index}"),
                        ":exposed": exposed,
                        ":flags": flags,
                    ],
                )
                .unwrap();
        }
        WalletMigrator::new()
            .with_seed(SecretVec::new(vec![7; 32]))
            .ignore_seed_relevance()
            .init_or_migrate_to(&mut db, &[super::MIGRATION_ID])
            .unwrap();
        db.conn
            .prepare(
                "SELECT a.diversifier_index_be, r.receiver_flags
                 FROM tcash_requested_addresses r JOIN addresses a ON a.id = r.address_id
                 ORDER BY a.diversifier_index_be",
            )
            .unwrap()
            .query_map([], |row| {
                Ok((row.get::<_, Vec<u8>>(0)?[10], row.get::<_, i64>(1)?))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    /// Exposed addresses are marked as asked for with their receivers, except on TCASH those
    /// with a Sapling receiver; addresses never exposed are not marked.
    #[test]
    fn exposed_addresses_are_marked_as_asked_for() {
        let orchard_p2pkh = (ReceiverFlags::ORCHARD | ReceiverFlags::P2PKH).bits();
        let with_sapling =
            (ReceiverFlags::ORCHARD | ReceiverFlags::SAPLING | ReceiverFlags::P2PKH).bits();
        assert_eq!(
            marked_after_migration(TcashNetwork::Regtest),
            vec![(1, orchard_p2pkh)]
        );
        assert_eq!(
            marked_after_migration(consensus::Network::TestNetwork),
            vec![(1, orchard_p2pkh), (2, with_sapling)]
        );
    }
}
