//! TCASH: what the wallet holds at one diversifier index of an account.

use std::borrow::Borrow;

use rusqlite::{OptionalExtension, named_params};
use zcash_keys::address::UnifiedAddress;
use zcash_protocol::consensus::{self, BlockHeight};
use zip32::DiversifierIndex;

use crate::{
    AccountUuid, WalletDb,
    error::SqliteClientError,
    wallet::{
        encoding::{KeyScope, ReceiverFlags, encode_diversifier_index_be},
        get_account,
        tcash_address_requests::address_with_receivers,
    },
};

/// How the address stored at a diversifier index came to be stored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IndexOrigin {
    /// A caller asked for it (`WalletWrite::get_address_for_index` or
    /// `WalletWrite::get_next_available_address`); this is the address that caller was given.
    Requested(Box<UnifiedAddress>),
    /// The wallet recorded it by itself and exposed it, for example when it stored a note paid
    /// to it, and no caller has asked for it.
    Recorded,
    /// The wallet stored it in advance (as a transparent gap address) and has not exposed it.
    NotExposed,
}

/// The address the wallet stores at a diversifier index of an account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddressAtIndex {
    stored: UnifiedAddress,
    exposed_at_height: Option<BlockHeight>,
    origin: IndexOrigin,
}

impl AddressAtIndex {
    /// The stored address: every receiver the wallet watches at this index (the receivers asked
    /// for, and any it recorded by itself).
    pub fn stored(&self) -> &UnifiedAddress {
        &self.stored
    }

    /// The height at which the address may first have been exposed, if it has been.
    pub fn exposed_at_height(&self) -> Option<BlockHeight> {
        self.exposed_at_height
    }

    /// How the address came to be stored.
    pub fn origin(&self) -> &IndexOrigin {
        &self.origin
    }
}

impl<C: Borrow<rusqlite::Connection>, P: consensus::Parameters, CL, R> WalletDb<C, P, CL, R> {
    /// The address stored at external diversifier index `index` of `account`, if any. Reads
    /// only.
    ///
    /// # Errors
    ///
    /// [`SqliteClientError::AccountUnknown`] if there is no such account;
    /// [`SqliteClientError::CorruptedData`] if the stored address or receivers cannot be
    /// decoded; a derivation error if the address a caller was given cannot be derived again.
    pub fn tcash_address_at_index(
        &self,
        account: AccountUuid,
        index: DiversifierIndex,
    ) -> Result<Option<AddressAtIndex>, SqliteClientError> {
        let conn = self.conn.borrow();
        let account =
            get_account(conn, &self.params, account)?.ok_or(SqliteClientError::AccountUnknown)?;
        let stored = conn
            .query_row(
                "SELECT a.address, a.exposed_at_height, r.receiver_flags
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
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<u32>>(1)?,
                        row.get::<_, Option<i64>>(2)?,
                    ))
                },
            )
            .optional()?;
        let Some((address, exposed_at_height, requested)) = stored else {
            return Ok(None);
        };
        let stored = UnifiedAddress::decode(&self.params, &address)
            .map_err(|e| SqliteClientError::CorruptedData(e.to_string()))?;
        let exposed_at_height = exposed_at_height.map(BlockHeight::from_u32);
        let origin = match (requested, exposed_at_height) {
            (Some(bits), _) => {
                let flags = ReceiverFlags::from_bits(bits).ok_or_else(|| {
                    SqliteClientError::CorruptedData(format!("invalid receiver flags {bits}"))
                })?;
                IndexOrigin::Requested(Box::new(address_with_receivers(&account, index, flags)?))
            }
            (None, Some(_)) => IndexOrigin::Recorded,
            (None, None) => IndexOrigin::NotExposed,
        };
        Ok(Some(AddressAtIndex {
            stored,
            exposed_at_height,
            origin,
        }))
    }
}

#[cfg(all(test, feature = "orchard"))]
mod tests {
    use zcash_client_backend::data_api::WalletWrite;
    use zcash_keys::keys::{ReceiverRequirement::*, UnifiedAddressRequest};
    use zcash_protocol::consensus::TcashNetwork;
    use zip32::DiversifierIndex;

    use super::IndexOrigin;
    use crate::{
        error::SqliteClientError,
        tcash_pq3::tests::{SEED, create_account, h, wallet},
        wallet::tcash_tests::record_scanned_orchard_note,
    };

    /// The chain tip of the test wallet.
    const TIP: u32 = 50;
    /// The height at which scanning finds a payment.
    const FUNDED_AT: u32 = 20;

    /// The lookup reports nothing at an unused index; a recorded index with its stored address
    /// and exposure; a requested index with the address the caller was given; a pre-generated
    /// gap address as not exposed; and refuses an unknown account.
    #[test]
    fn one_index_is_looked_up() {
        let params = TcashNetwork::Regtest;
        let (_file, mut db) = wallet(params);
        let account = create_account(&mut db, &SEED);
        db.update_chain_tip(h(TIP)).unwrap();
        let recorded = DiversifierIndex::from(1_000u32);
        let requested = DiversifierIndex::from(1_001u32);
        let orchard = UnifiedAddressRequest::unsafe_custom(Require, Omit, Omit);

        assert_eq!(db.tcash_address_at_index(account, requested).unwrap(), None);

        record_scanned_orchard_note(&mut db, &params, account, recorded, h(FUNDED_AT));
        let at = db
            .tcash_address_at_index(account, recorded)
            .unwrap()
            .unwrap();
        assert_eq!(at.origin(), &IndexOrigin::Recorded);
        assert_eq!(at.exposed_at_height(), Some(h(FUNDED_AT)));
        assert!(at.stored().orchard().is_some() && at.stored().transparent().is_some());

        let given = db
            .get_address_for_index(account, requested, orchard)
            .unwrap()
            .unwrap();
        let at = db
            .tcash_address_at_index(account, requested)
            .unwrap()
            .unwrap();
        assert_eq!(
            at.origin(),
            &IndexOrigin::Requested(Box::new(given.clone()))
        );
        assert_eq!(at.stored(), &given);
        assert_eq!(at.exposed_at_height(), Some(h(TIP)));

        // A recorded index asked for with other receivers: requested, stored keeps both sets.
        let given = db
            .get_address_for_index(account, recorded, orchard)
            .unwrap()
            .unwrap();
        let at = db
            .tcash_address_at_index(account, recorded)
            .unwrap()
            .unwrap();
        assert_eq!(at.origin(), &IndexOrigin::Requested(Box::new(given)));
        assert!(at.stored().transparent().is_some());
        assert_eq!(at.exposed_at_height(), Some(h(FUNDED_AT)));

        // A transparent gap address stored at account creation and never exposed.
        let gap = DiversifierIndex::from(5u32);
        let at = db.tcash_address_at_index(account, gap).unwrap().unwrap();
        assert_eq!(at.origin(), &IndexOrigin::NotExposed);
        assert_eq!(at.exposed_at_height(), None);

        let unknown = crate::AccountUuid::from_uuid(uuid::Uuid::nil());
        assert!(matches!(
            db.tcash_address_at_index(unknown, gap),
            Err(SqliteClientError::AccountUnknown)
        ));
    }
}
