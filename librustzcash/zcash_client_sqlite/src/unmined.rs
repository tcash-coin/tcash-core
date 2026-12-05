//! The wallet's own unmined transactions: what a wallet needs to keep them alive in the
//! network's mempool until they are mined or expire.
//!
//! These are wallet bug fixes, not TCASH policy: they apply on every network.

use std::borrow::{Borrow, BorrowMut};

use rusqlite::{OptionalExtension, named_params};
use zcash_protocol::{
    TxId,
    consensus::{self, BlockHeight},
};

use crate::{WalletDb, error::SqliteClientError, wallet};

/// An SQL condition that the transaction `t` is the wallet's own: the wallet built it
/// (`created` is set), or it spends at least one output, in any pool, of an account whose
/// spending key the wallet holds (`has_spend_key`; e.g. the same seed's transaction built by
/// another copy of the wallet). A transaction that spends only a view-only account's outputs
/// was built by someone else, who decides whether it is sent: it is not the wallet's own.
const OWN_TRANSACTION_CONDITION: &str = "
    (
        t.created IS NOT NULL
        OR EXISTS (
            SELECT 1 FROM sapling_received_note_spends s
            JOIN sapling_received_notes n ON n.id = s.sapling_received_note_id
            JOIN accounts a ON a.id = n.account_id
            WHERE s.transaction_id = t.id_tx AND a.has_spend_key
        )
        OR EXISTS (
            SELECT 1 FROM orchard_received_note_spends s
            JOIN orchard_received_notes n ON n.id = s.orchard_received_note_id
            JOIN accounts a ON a.id = n.account_id
            WHERE s.transaction_id = t.id_tx AND a.has_spend_key
        )
        OR EXISTS (
            SELECT 1 FROM ironwood_received_note_spends s
            JOIN ironwood_received_notes n ON n.id = s.ironwood_received_note_id
            JOIN accounts a ON a.id = n.account_id
            WHERE s.transaction_id = t.id_tx AND a.has_spend_key
        )
        OR EXISTS (
            SELECT 1 FROM transparent_received_output_spends s
            JOIN transparent_received_outputs o ON o.id = s.transparent_received_output_id
            JOIN accounts a ON a.id = o.account_id
            WHERE s.transaction_id = t.id_tx AND a.has_spend_key
        )
        OR EXISTS (
            SELECT 1 FROM tcash_pq3_received_output_spends s
            JOIN tcash_pq3_received_outputs o ON o.id = s.output_id
            JOIN tcash_pq3_addresses p ON p.id = o.address_id
            JOIN accounts a ON a.id = p.account_id
            WHERE s.transaction_id = t.id_tx AND a.has_spend_key
        )
    )";

/// One of the wallet's own transactions that is not mined and has not expired.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnminedTransaction {
    txid: TxId,
    raw: Vec<u8>,
}

impl UnminedTransaction {
    /// The transaction's id.
    pub fn txid(&self) -> TxId {
        self.txid
    }

    /// The transaction's serialized bytes, as the wallet stored them.
    pub fn raw(&self) -> &[u8] {
        &self.raw
    }
}

/// See [`WalletDb::unmined_own_transactions`].
pub(crate) fn unmined_own_transactions(
    conn: &rusqlite::Connection,
    limit: usize,
) -> Result<Vec<UnminedTransaction>, SqliteClientError> {
    let Some(chain_tip) = wallet::chain_tip_height(conn)? else {
        return Ok(vec![]);
    };
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT t.txid, t.raw
         FROM transactions t
         WHERE t.mined_height IS NULL
         AND t.raw IS NOT NULL
         AND (t.expiry_height = 0 OR t.expiry_height > :chain_tip)
         AND {OWN_TRANSACTION_CONDITION}
         ORDER BY t.min_observed_height, t.id_tx
         LIMIT :limit"
    ))?;
    let rows = stmt.query_map(
        named_params![":chain_tip": u32::from(chain_tip), ":limit": limit],
        |row| {
            let txid: [u8; 32] = row.get(0)?;
            let raw: Vec<u8> = row.get(1)?;
            Ok(UnminedTransaction {
                txid: TxId::from_bytes(txid),
                raw,
            })
        },
    )?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// One of the wallet's own unmined, unexpired transactions, and the transactions that created
/// its wallet inputs and are themselves not mined in the wallet's view of the chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnminedInputSources {
    txid: TxId,
    sources: Vec<InputSource>,
}

impl UnminedInputSources {
    /// The spending transaction's id.
    pub fn txid(&self) -> TxId {
        self.txid
    }

    /// The unmined transactions whose outputs it spends, in ascending order of txid.
    pub fn sources(&self) -> &[InputSource] {
        &self.sources
    }
}

/// An unmined transaction whose output one of the wallet's unmined transactions spends, with
/// what the wallet knows about whether it can still be mined.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputSource {
    txid: TxId,
    is_coinbase: bool,
    expiry_height: Option<BlockHeight>,
}

impl InputSource {
    /// The source transaction's id.
    pub fn txid(&self) -> TxId {
        self.txid
    }

    /// Whether the wallet knows the source to be a coinbase transaction: one of the wallet's
    /// PQ3 outputs records it, or its stored bytes have a coinbase input. A coinbase that is not
    /// in the best chain can never be mined again in a new block. `false` when unknown (e.g. a
    /// shielded output found by compact scanning, whose transaction the wallet does not hold).
    pub fn is_coinbase(&self) -> bool {
        self.is_coinbase
    }

    /// The source's own expiry height, as the wallet stored it, if known and nonzero. The
    /// source cannot be mined in any block above this height.
    pub fn expiry_height(&self) -> Option<BlockHeight> {
        self.expiry_height
    }
}

/// The wallet outputs each transaction spends, as (spending transaction, source transaction)
/// row ids, in every pool.
const WALLET_INPUTS: &str = "
    SELECT s.transaction_id AS spender, n.transaction_id AS source
    FROM sapling_received_note_spends s
    JOIN sapling_received_notes n ON n.id = s.sapling_received_note_id
    UNION
    SELECT s.transaction_id, n.transaction_id
    FROM orchard_received_note_spends s
    JOIN orchard_received_notes n ON n.id = s.orchard_received_note_id
    UNION
    SELECT s.transaction_id, n.transaction_id
    FROM ironwood_received_note_spends s
    JOIN ironwood_received_notes n ON n.id = s.ironwood_received_note_id
    UNION
    SELECT s.transaction_id, o.transaction_id
    FROM transparent_received_output_spends s
    JOIN transparent_received_outputs o ON o.id = s.transparent_received_output_id
    UNION
    SELECT s.transaction_id, o.transaction_id
    FROM tcash_pq3_received_output_spends s
    JOIN tcash_pq3_received_outputs o ON o.id = s.output_id";

/// See [`WalletDb::unmined_input_sources`].
pub(crate) fn unmined_input_sources<P: consensus::Parameters>(
    conn: &rusqlite::Connection,
    params: &P,
) -> Result<Vec<UnminedInputSources>, SqliteClientError> {
    let Some(chain_tip) = wallet::chain_tip_height(conn)? else {
        return Ok(vec![]);
    };
    let mut stmt = conn.prepare_cached(&format!(
        "WITH inputs AS ({WALLET_INPUTS})
         SELECT t.txid, src.txid, src.expiry_height, src.raw,
             EXISTS (
                 SELECT 1 FROM tcash_pq3_received_outputs o
                 WHERE o.transaction_id = src.id_tx AND o.is_coinbase
             ) AS pq3_coinbase
         FROM inputs i
         JOIN transactions t ON t.id_tx = i.spender
         JOIN transactions src ON src.id_tx = i.source
         WHERE t.mined_height IS NULL
         AND (t.expiry_height = 0 OR t.expiry_height > :chain_tip)
         AND src.mined_height IS NULL
         AND src.id_tx != t.id_tx
         AND {OWN_TRANSACTION_CONDITION}
         ORDER BY t.id_tx, src.txid"
    ))?;
    let rows = stmt.query_map(named_params![":chain_tip": u32::from(chain_tip)], |row| {
        let txid: [u8; 32] = row.get(0)?;
        let source: [u8; 32] = row.get(1)?;
        let expiry: Option<u32> = row.get(2)?;
        let raw: Option<Vec<u8>> = row.get(3)?;
        let pq3_coinbase: bool = row.get(4)?;
        Ok((
            TxId::from_bytes(txid),
            TxId::from_bytes(source),
            expiry,
            raw,
            pq3_coinbase,
        ))
    })?;
    let mut result: Vec<UnminedInputSources> = vec![];
    for row in rows {
        let (txid, source, expiry, raw, pq3_coinbase) = row?;
        let expiry_height = expiry.filter(|h| *h > 0).map(BlockHeight::from_u32);
        // Bytes that do not parse prove nothing: the source is then not known to be coinbase.
        let raw_coinbase = raw.is_some_and(|raw| {
            wallet::parse_tx(params, &raw, None, expiry_height, Some(chain_tip))
                .is_ok_and(|(_, tx)| tx.transparent_bundle().is_some_and(|b| b.is_coinbase()))
        });
        let source = InputSource {
            txid: source,
            is_coinbase: pq3_coinbase || raw_coinbase,
            expiry_height,
        };
        match result.last_mut() {
            Some(last) if last.txid == txid => last.sources.push(source),
            _ => result.push(UnminedInputSources {
                txid,
                sources: vec![source],
            }),
        }
    }
    Ok(result)
}

/// See [`WalletDb::unmined_transaction_can_be_mined`].
pub(crate) fn unmined_transaction_can_be_mined(
    conn: &rusqlite::Connection,
    txid: TxId,
) -> Result<bool, SqliteClientError> {
    let Some(chain_tip) = wallet::chain_tip_height(conn)? else {
        return Ok(false);
    };
    let found = conn
        .query_row(
            "SELECT 1 FROM transactions
             WHERE txid = :txid
             AND mined_height IS NULL
             AND (expiry_height IS NULL OR expiry_height = 0 OR expiry_height > :chain_tip)",
            named_params![":txid": txid.as_ref(), ":chain_tip": u32::from(chain_tip)],
            |_| Ok(()),
        )
        .optional()?;
    Ok(found.is_some())
}

/// See [`WalletDb::mark_transaction_failed`].
pub(crate) fn mark_transaction_failed(
    conn: &rusqlite::Connection,
    txid: TxId,
) -> Result<bool, SqliteClientError> {
    let Some(chain_tip) = wallet::chain_tip_height(conn)? else {
        return Ok(false);
    };
    // An expiry height of 0 means "never expires", so a wallet at genesis cannot mark one.
    if chain_tip == BlockHeight::from_u32(0) {
        return Ok(false);
    }
    let updated = conn.execute(
        "UPDATE transactions
         SET tcash_failed_expiry_height = expiry_height,
             expiry_height = :chain_tip
         WHERE txid = :txid
         AND mined_height IS NULL
         AND tcash_failed_expiry_height IS NULL
         AND (expiry_height = 0 OR expiry_height > :chain_tip)",
        named_params![":txid": txid.as_ref(), ":chain_tip": u32::from(chain_tip)],
    )?;
    Ok(updated > 0)
}

impl<C: Borrow<rusqlite::Connection>, P: consensus::Parameters, CL, R> WalletDb<C, P, CL, R> {
    /// Returns up to `limit` of the wallet's own transactions that are unmined but can still be
    /// mined: those the wallet built or that spend outputs of an account whose spending key it
    /// holds (not those spending only view-only accounts' outputs), whose bytes it holds, that are
    /// not mined in its view of the chain, and whose expiry height (if any) is above its chain
    /// tip. Oldest first.
    pub fn unmined_own_transactions(
        &self,
        limit: usize,
    ) -> Result<Vec<UnminedTransaction>, SqliteClientError> {
        unmined_own_transactions(self.conn.borrow(), limit)
    }

    /// Returns, for each of the wallet's own unmined transactions (as for
    /// [`WalletDb::unmined_own_transactions`]: built by the wallet, or spending a spend-capable
    /// account's outputs) that could still be mined in the next block, the transactions that created its wallet inputs (in any pool) and are not
    /// mined in the wallet's view of the chain, with whether each is known to be a coinbase and
    /// its stored expiry height. Transactions whose inputs all come from mined transactions are
    /// omitted. Ordered by when the wallet stored the spending transaction.
    pub fn unmined_input_sources(&self) -> Result<Vec<UnminedInputSources>, SqliteClientError> {
        unmined_input_sources(self.conn.borrow(), &self.params)
    }

    /// Returns whether the wallet holds `txid` as an unmined transaction that can still be mined
    /// in the next block: it is not mined in the wallet's view of the chain, and its expiry
    /// height (as stored, so including [`WalletDb::mark_transaction_failed`]) is zero, unknown or
    /// above the wallet's chain tip. `false` for an unknown, mined, expired or failed
    /// transaction, or while the wallet's chain tip is unknown.
    pub fn unmined_transaction_can_be_mined(&self, txid: TxId) -> Result<bool, SqliteClientError> {
        unmined_transaction_can_be_mined(self.conn.borrow(), txid)
    }
}

impl<C: BorrowMut<rusqlite::Connection>, P: consensus::Parameters, CL, R> WalletDb<C, P, CL, R> {
    /// Records that the unmined transaction `txid` can never be mined, as if it had expired at
    /// the wallet's chain tip: its expiry height becomes the tip height, so the outputs it
    /// spends are spendable again and its own outputs (change) no longer count as pending.
    ///
    /// The transaction's own expiry height is kept (`tcash_failed_expiry_height`) and restored
    /// as soon as the transaction is recorded as mined by any path (compact scanning included),
    /// or stored again with its real expiry height (seen in the mempool). A reorganization that
    /// later un-mines it then finds its real expiry height, not the stand-in.
    ///
    /// Returns `false`, changing nothing, if the transaction is unknown, mined, already
    /// expired or marked failed, or the wallet's chain tip is unknown or at genesis.
    pub fn mark_transaction_failed(&mut self, txid: TxId) -> Result<bool, SqliteClientError> {
        mark_transaction_failed(self.conn.borrow_mut(), txid)
    }
}

#[cfg(test)]
mod tests {
    use secrecy::SecretVec;
    use transparent::bundle::OutPoint;
    use zcash_client_backend::data_api::{WalletRead, WalletWrite};
    use zcash_protocol::consensus::TcashNetwork;

    use rusqlite::named_params;
    use zcash_protocol::TxId;

    use crate::tcash_pq3::tests::{
        PAYMENT_VALUE, SEED, SPEND_EXPIRY, coinbase, create_account, h, pq_out, store,
        stranger_out, tcash_tx, truncate, wallet,
    };

    use super::{InputSource, UnminedInputSources};

    fn source_txids(s: &UnminedInputSources) -> Vec<TxId> {
        s.sources().iter().map(InputSource::txid).collect()
    }

    /// The value the test spends pay to a stranger.
    const SENT_VALUE: u64 = 100_000;
    /// The fee of the test spends.
    const FEE: u64 = 21_200;
    /// The expiry height of the test payments to the wallet.
    const PAYMENT_EXPIRY: u32 = 100;
    /// The height at which the test payment is mined.
    const PAYMENT_HEIGHT: u32 = 20;
    /// The wallet's chain tip in the tests.
    const TIP: u32 = 50;
    /// More than the number of transactions in each test.
    const LIMIT: usize = 10;

    #[test]
    fn unmined_own_transactions_are_those_that_can_still_be_mined() {
        let params = TcashNetwork::Regtest;
        let (_file, mut db) = wallet(params);
        let account = create_account(&mut db, &SEED);
        let seed = SecretVec::new(SEED.to_vec());
        let a = db.tcash_pq3_generate_address(account, &seed).unwrap();
        db.update_chain_tip(h(TIP)).unwrap();
        assert!(db.unmined_own_transactions(LIMIT).unwrap().is_empty());

        // A mined payment to the wallet, and an unmined one from someone else: neither is the
        // wallet's own.
        let pay = tcash_tx(
            None,
            vec![OutPoint::new([9; 32], 0)],
            vec![pq_out(PAYMENT_VALUE, &a)],
            PAYMENT_EXPIRY,
        );
        store(&mut db, &pay, Some(PAYMENT_HEIGHT));
        let incoming = tcash_tx(
            None,
            vec![OutPoint::new([8; 32], 0)],
            vec![pq_out(PAYMENT_VALUE, &a)],
            SPEND_EXPIRY,
        );
        store(&mut db, &incoming, None);
        assert!(db.unmined_own_transactions(LIMIT).unwrap().is_empty());

        // The wallet's unmined spend of the payment: listed, with its bytes.
        let change = PAYMENT_VALUE - SENT_VALUE - FEE;
        let spend = tcash_tx(
            None,
            vec![OutPoint::new(*pay.txid().as_ref(), 0)],
            vec![stranger_out(SENT_VALUE), pq_out(change, &a)],
            SPEND_EXPIRY,
        );
        store(&mut db, &spend, None);
        let mut raw = vec![];
        spend.write(&mut raw).unwrap();
        let listed = db.unmined_own_transactions(LIMIT).unwrap();
        assert_eq!(
            listed
                .iter()
                .map(|t| (t.txid(), t.raw().to_vec()))
                .collect::<Vec<_>>(),
            vec![(spend.txid(), raw)]
        );
        assert!(db.unmined_own_transactions(0).unwrap().is_empty());

        // Once mined it is not listed; a reorg that un-mines it lists it again.
        store(&mut db, &spend, Some(TIP));
        assert!(db.unmined_own_transactions(LIMIT).unwrap().is_empty());
        truncate(&mut db, params, h(TIP - 1));
        db.update_chain_tip(h(TIP)).unwrap();
        assert_eq!(db.unmined_own_transactions(LIMIT).unwrap().len(), 1);

        // From its expiry height it can no longer be mined in the next block.
        db.update_chain_tip(h(SPEND_EXPIRY - 1)).unwrap();
        assert_eq!(db.unmined_own_transactions(LIMIT).unwrap().len(), 1);
        db.update_chain_tip(h(SPEND_EXPIRY)).unwrap();
        assert!(db.unmined_own_transactions(LIMIT).unwrap().is_empty());
    }

    /// A spend whose input came from a transaction a reorg removed is reported with that
    /// source; marking it failed releases its input and drops its change, and it is no longer
    /// rebroadcast or reported. Seeing it again restores it.
    #[test]
    fn a_failed_transaction_releases_its_inputs_and_change() {
        let params = TcashNetwork::Regtest;
        let (_file, mut db) = wallet(params);
        let account = create_account(&mut db, &SEED);
        let seed = SecretVec::new(SEED.to_vec());
        let a = db.tcash_pq3_generate_address(account, &seed).unwrap();
        db.update_chain_tip(h(TIP)).unwrap();

        let pay = tcash_tx(
            None,
            vec![OutPoint::new([9; 32], 0)],
            vec![pq_out(PAYMENT_VALUE, &a)],
            PAYMENT_EXPIRY,
        );
        store(&mut db, &pay, Some(PAYMENT_HEIGHT));
        let change = PAYMENT_VALUE - SENT_VALUE - FEE;
        let spend = tcash_tx(
            None,
            vec![OutPoint::new(*pay.txid().as_ref(), 0)],
            vec![stranger_out(SENT_VALUE), pq_out(change, &a)],
            SPEND_EXPIRY,
        );
        store(&mut db, &spend, None);
        let unspent = |db: &crate::tcash_pq3::tests::TestDb<TcashNetwork>| {
            db.tcash_pq3_unspent_outputs(account, None, h(TIP + 1))
                .unwrap()
                .iter()
                .map(|o| o.outpoint().clone())
                .collect::<Vec<_>>()
        };
        let pay_out = OutPoint::new(*pay.txid().as_ref(), 0);
        let change_out = OutPoint::new(*spend.txid().as_ref(), 1);

        // While its input's source is mined there is nothing to report.
        assert!(db.unmined_input_sources().unwrap().is_empty());

        // A reorg un-mines the payment: the spend is reported with it as its source, and still
        // holds its input, with its change pending.
        truncate(&mut db, params, h(PAYMENT_HEIGHT - 1));
        db.update_chain_tip(h(TIP)).unwrap();
        let sources = db.unmined_input_sources().unwrap();
        assert_eq!(
            sources
                .iter()
                .map(|s| (s.txid(), source_txids(s)))
                .collect::<Vec<_>>(),
            vec![(spend.txid(), vec![pay.txid()])]
        );
        assert_eq!(unspent(&db), vec![change_out.clone()]);

        // Marked failed: the input is released and the change is gone, at once.
        assert!(db.unmined_transaction_can_be_mined(spend.txid()).unwrap());
        assert!(db.mark_transaction_failed(spend.txid()).unwrap());
        assert!(!db.unmined_transaction_can_be_mined(spend.txid()).unwrap());
        assert_eq!(unspent(&db), vec![pay_out.clone()]);
        assert!(db.unmined_input_sources().unwrap().is_empty());
        assert!(db.unmined_own_transactions(LIMIT).unwrap().is_empty());
        // Idempotent; unknown and mined transactions are not changed.
        assert!(!db.mark_transaction_failed(spend.txid()).unwrap());
        assert!(
            !db.mark_transaction_failed(TxId::from_bytes([1; 32]))
                .unwrap()
        );
        store(&mut db, &pay, Some(PAYMENT_HEIGHT));
        assert!(!db.mark_transaction_failed(pay.txid()).unwrap());

        // Unknown and mined transactions cannot be mined (again).
        assert!(
            !db.unmined_transaction_can_be_mined(TxId::from_bytes([1; 32]))
                .unwrap()
        );
        assert!(!db.unmined_transaction_can_be_mined(pay.txid()).unwrap());

        // Seen again (in the mempool), the spend has its own expiry height back.
        store(&mut db, &spend, None);
        assert!(db.unmined_transaction_can_be_mined(spend.txid()).unwrap());
        assert_eq!(unspent(&db), vec![change_out]);
        assert_eq!(db.unmined_own_transactions(LIMIT).unwrap().len(), 1);
        // From its own expiry height it cannot be mined.
        db.update_chain_tip(h(SPEND_EXPIRY)).unwrap();
        assert!(!db.unmined_transaction_can_be_mined(spend.txid()).unwrap());
    }

    /// The input sources of a spend are found in every pool's spend records.
    #[test]
    fn input_sources_come_from_every_pool() {
        let params = TcashNetwork::Regtest;
        let (_file, mut db) = wallet(params);
        create_account(&mut db, &SEED);
        db.update_chain_tip(h(TIP)).unwrap();

        // Unmined source transactions, one per pool, and a spender of all of them, written as
        // rows: the shielded pools need real notes to be stored otherwise.
        let txid = |n: u8| TxId::from_bytes([n; 32]);
        let insert_tx = |db: &crate::tcash_pq3::tests::TestDb<TcashNetwork>, n: u8| -> i64 {
            db.conn
                .execute(
                    "INSERT INTO transactions (txid, expiry_height, min_observed_height)
                     VALUES (:txid, :expiry, :observed)",
                    named_params![
                        ":txid": txid(n).as_ref(),
                        ":expiry": SPEND_EXPIRY,
                        ":observed": TIP,
                    ],
                )
                .unwrap();
            db.conn.last_insert_rowid()
        };
        let sources = [1u8, 2, 3, 4].map(|n| insert_tx(&db, n));
        let spender = insert_tx(&db, 9);
        let account_id: i64 = db
            .conn
            .query_row("SELECT id FROM accounts", [], |row| row.get(0))
            .unwrap();
        let (address_id, address): (i64, String) = db
            .conn
            .query_row("SELECT id, address FROM addresses LIMIT 1", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .unwrap();
        let blob = vec![0u8; 32];
        let insert = |sql: &str, source: i64| {
            let mut stmt = db.conn.prepare(sql).unwrap();
            let params: Vec<(&str, &dyn rusqlite::ToSql)> = [
                (":tx", &source as &dyn rusqlite::ToSql),
                (":account", &account_id),
                (":blob", &blob),
                (":address_id", &address_id),
                (":address", &address),
            ]
            .into_iter()
            .filter(|(name, _)| sql.contains(name))
            .collect();
            stmt.execute(params.as_slice()).unwrap();
            db.conn.last_insert_rowid()
        };
        let sapling = insert(
            "INSERT INTO sapling_received_notes
                (transaction_id, output_index, account_id, diversifier, value, rcm, is_change)
             VALUES (:tx, 0, :account, :blob, 1, :blob, 0)",
            sources[0],
        );
        let orchard = insert(
            "INSERT INTO orchard_received_notes
                (transaction_id, action_index, account_id, diversifier, value, rho, rseed,
                 is_change)
             VALUES (:tx, 0, :account, :blob, 1, :blob, :blob, 0)",
            sources[1],
        );
        let ironwood = insert(
            "INSERT INTO ironwood_received_notes
                (transaction_id, action_index, account_id, diversifier, value, rho, rseed,
                 is_change, note_version)
             VALUES (:tx, 0, :account, :blob, 1, :blob, :blob, 0, 3)",
            sources[2],
        );
        let transparent = insert(
            "INSERT INTO transparent_received_outputs
                (transaction_id, output_index, account_id, address, script, value_zat,
                 address_id)
             VALUES (:tx, 0, :account, :address, :blob, 1, :address_id)",
            sources[3],
        );
        for (table, column, id) in [
            (
                "sapling_received_note_spends",
                "sapling_received_note_id",
                sapling,
            ),
            (
                "orchard_received_note_spends",
                "orchard_received_note_id",
                orchard,
            ),
            (
                "ironwood_received_note_spends",
                "ironwood_received_note_id",
                ironwood,
            ),
            (
                "transparent_received_output_spends",
                "transparent_received_output_id",
                transparent,
            ),
        ] {
            db.conn
                .execute(
                    &format!(
                        "INSERT INTO {table} ({column}, transaction_id) VALUES (:id, :spender)"
                    ),
                    named_params![":id": id, ":spender": spender],
                )
                .unwrap();
        }

        let mut expected = [1u8, 2, 3, 4].map(txid).to_vec();
        expected.sort_by_key(|t| *t.as_ref());
        let found = db.unmined_input_sources().unwrap();
        assert_eq!(
            found
                .iter()
                .map(|s| (s.txid(), source_txids(s)))
                .collect::<Vec<_>>(),
            vec![(txid(9), expected)]
        );
    }

    /// A reorganization that un-mines an ordinary payment (not a coinbase, unexpired) reports it
    /// as a source that can still be mined: not coinbase, with its own expiry height. The spend
    /// keeps its input and change, and is mined normally once the payment is mined again.
    #[test]
    fn a_spend_of_a_reorged_payment_stays_pending_and_confirms_when_it_is_mined_again() {
        let params = TcashNetwork::Regtest;
        let (_file, mut db) = wallet(params);
        let account = create_account(&mut db, &SEED);
        let seed = SecretVec::new(SEED.to_vec());
        let a = db.tcash_pq3_generate_address(account, &seed).unwrap();
        db.update_chain_tip(h(TIP)).unwrap();

        let pay = tcash_tx(
            None,
            vec![OutPoint::new([9; 32], 0)],
            vec![pq_out(PAYMENT_VALUE, &a)],
            PAYMENT_EXPIRY,
        );
        store(&mut db, &pay, Some(PAYMENT_HEIGHT));
        let change = PAYMENT_VALUE - SENT_VALUE - FEE;
        let spend = tcash_tx(
            None,
            vec![OutPoint::new(*pay.txid().as_ref(), 0)],
            vec![stranger_out(SENT_VALUE), pq_out(change, &a)],
            SPEND_EXPIRY,
        );
        store(&mut db, &spend, None);
        let change_out = OutPoint::new(*spend.txid().as_ref(), 1);
        let unspent = |db: &crate::tcash_pq3::tests::TestDb<TcashNetwork>| {
            db.tcash_pq3_unspent_outputs(account, None, h(TIP + 1))
                .unwrap()
                .iter()
                .map(|o| o.outpoint().clone())
                .collect::<Vec<_>>()
        };

        truncate(&mut db, params, h(PAYMENT_HEIGHT - 1));
        db.update_chain_tip(h(TIP)).unwrap();
        let sources = db.unmined_input_sources().unwrap();
        assert_eq!(sources.len(), 1);
        assert_eq!(
            sources[0].sources(),
            &[InputSource {
                txid: pay.txid(),
                is_coinbase: false,
                expiry_height: Some(h(PAYMENT_EXPIRY)),
            }]
        );
        // Still pending: its input is held and its change is pending.
        assert_eq!(unspent(&db), vec![change_out.clone()]);
        assert_eq!(db.unmined_own_transactions(LIMIT).unwrap().len(), 1);

        // The payment is mined again, then the spend: nothing is reported, and the change is
        // the spend's mined output.
        store(&mut db, &pay, Some(TIP - 1));
        assert!(db.unmined_input_sources().unwrap().is_empty());
        store(&mut db, &spend, Some(TIP));
        assert!(db.unmined_own_transactions(LIMIT).unwrap().is_empty());
        assert_eq!(unspent(&db), vec![change_out]);
        assert_eq!(
            db.get_tx_height(spend.txid()).unwrap(),
            Some(h(TIP)),
            "the spend is mined"
        );
    }

    /// A coinbase from an orphaned block is reported as one (from the wallet's PQ3 output and
    /// from its stored bytes, after the reorganization cleared its block position); failing the
    /// spend releases its other input.
    #[test]
    fn an_orphaned_coinbase_source_is_reported_as_coinbase() {
        const COINBASE_HEIGHT: u32 = 30;
        let params = TcashNetwork::Regtest;
        let (_file, mut db) = wallet(params);
        let account = create_account(&mut db, &SEED);
        let seed = SecretVec::new(SEED.to_vec());
        let a = db.tcash_pq3_generate_address(account, &seed).unwrap();
        db.update_chain_tip(h(TIP)).unwrap();

        let pay = tcash_tx(
            None,
            vec![OutPoint::new([9; 32], 0)],
            vec![pq_out(PAYMENT_VALUE, &a)],
            PAYMENT_EXPIRY,
        );
        store(&mut db, &pay, Some(PAYMENT_HEIGHT));
        let cb = coinbase(COINBASE_HEIGHT, vec![pq_out(PAYMENT_VALUE, &a)]);
        store(&mut db, &cb, Some(COINBASE_HEIGHT));
        let spend = tcash_tx(
            None,
            vec![
                OutPoint::new(*pay.txid().as_ref(), 0),
                OutPoint::new(*cb.txid().as_ref(), 0),
            ],
            vec![stranger_out(2 * PAYMENT_VALUE - FEE)],
            SPEND_EXPIRY,
        );
        store(&mut db, &spend, None);
        let pay_out = OutPoint::new(*pay.txid().as_ref(), 0);
        let unspent = |db: &crate::tcash_pq3::tests::TestDb<TcashNetwork>| {
            db.tcash_pq3_unspent_outputs(account, None, h(TIP + 1))
                .unwrap()
                .iter()
                .map(|o| o.outpoint().clone())
                .collect::<Vec<_>>()
        };

        // The coinbase's block is orphaned; the payment stays mined.
        truncate(&mut db, params, h(COINBASE_HEIGHT - 1));
        db.update_chain_tip(h(TIP)).unwrap();
        let sources = db.unmined_input_sources().unwrap();
        assert_eq!(sources.len(), 1);
        assert_eq!(
            sources[0].sources(),
            &[InputSource {
                txid: cb.txid(),
                is_coinbase: true,
                expiry_height: Some(h(COINBASE_HEIGHT)),
            }]
        );
        // Its bytes alone also show it is a coinbase.
        db.conn
            .execute("UPDATE tcash_pq3_received_outputs SET is_coinbase = 0", [])
            .unwrap();
        assert!(db.unmined_input_sources().unwrap()[0].sources()[0].is_coinbase());

        assert!(unspent(&db).is_empty());
        assert!(db.mark_transaction_failed(spend.txid()).unwrap());
        assert_eq!(unspent(&db), vec![pay_out]);
    }

    /// A source without stored bytes or a recorded expiry (found by compact scanning) is not
    /// known to be a coinbase and has no expiry height.
    #[test]
    fn a_source_the_wallet_knows_little_about_proves_nothing() {
        let params = TcashNetwork::Regtest;
        let (_file, mut db) = wallet(params);
        create_account(&mut db, &SEED);
        db.update_chain_tip(h(TIP)).unwrap();
        let insert_tx =
            |db: &crate::tcash_pq3::tests::TestDb<TcashNetwork>, n: u8, expiry: Option<u32>| {
                db.conn
                    .execute(
                        "INSERT INTO transactions (txid, expiry_height, min_observed_height)
                     VALUES (:txid, :expiry, :observed)",
                        named_params![
                            ":txid": [n; 32],
                            ":expiry": expiry,
                            ":observed": TIP,
                        ],
                    )
                    .unwrap();
                db.conn.last_insert_rowid()
            };
        let source = insert_tx(&db, 1, None);
        let zero = insert_tx(&db, 2, Some(0));
        let spender = insert_tx(&db, 9, Some(SPEND_EXPIRY));
        let (account_id, address_id, address): (i64, i64, String) = db
            .conn
            .query_row(
                "SELECT account_id, id, address FROM addresses LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        for (n, tx) in [source, zero].into_iter().enumerate() {
            db.conn
                .execute(
                    "INSERT INTO transparent_received_outputs
                        (transaction_id, output_index, account_id, address, script, value_zat,
                         address_id)
                     VALUES (:tx, :n, :account, :address, x'00', 1, :address_id)",
                    named_params![
                        ":tx": tx,
                        ":n": n as i64,
                        ":account": account_id,
                        ":address": address,
                        ":address_id": address_id,
                    ],
                )
                .unwrap();
            let output = db.conn.last_insert_rowid();
            db.conn
                .execute(
                    "INSERT INTO transparent_received_output_spends
                        (transparent_received_output_id, transaction_id)
                     VALUES (:output, :spender)",
                    named_params![":output": output, ":spender": spender],
                )
                .unwrap();
        }
        let found = db.unmined_input_sources().unwrap();
        assert_eq!(
            found[0].sources(),
            &[
                InputSource {
                    txid: TxId::from_bytes([1; 32]),
                    is_coinbase: false,
                    expiry_height: None,
                },
                InputSource {
                    txid: TxId::from_bytes([2; 32]),
                    is_coinbase: false,
                    expiry_height: None,
                },
            ]
        );
    }

    /// A transaction spending only a view-only account's outputs is not the wallet's own, so it
    /// is neither rebroadcast nor checked for a dead input; one the wallet built is, whatever it
    /// spends.
    #[test]
    fn only_spend_capable_or_built_transactions_are_own() {
        let params = TcashNetwork::Regtest;
        let (_file, mut db) = wallet(params);
        let account = create_account(&mut db, &SEED);
        let seed = SecretVec::new(SEED.to_vec());
        let a = db.tcash_pq3_generate_address(account, &seed).unwrap();
        db.update_chain_tip(h(TIP)).unwrap();
        let pay = tcash_tx(
            None,
            vec![OutPoint::new([9; 32], 0)],
            vec![pq_out(PAYMENT_VALUE, &a)],
            PAYMENT_EXPIRY,
        );
        store(&mut db, &pay, Some(PAYMENT_HEIGHT));
        let spend = tcash_tx(
            None,
            vec![OutPoint::new(*pay.txid().as_ref(), 0)],
            vec![stranger_out(PAYMENT_VALUE - FEE)],
            SPEND_EXPIRY,
        );
        store(&mut db, &spend, None);
        let listed = |db: &crate::tcash_pq3::tests::TestDb<TcashNetwork>| {
            db.unmined_own_transactions(LIMIT)
                .unwrap()
                .iter()
                .map(|t| t.txid())
                .collect::<Vec<_>>()
        };
        assert_eq!(listed(&db), vec![spend.txid()]);

        // Its payment is un-mined by a reorganization: the spend is checked for a dead input.
        truncate(&mut db, params, h(PAYMENT_HEIGHT - 1));
        db.update_chain_tip(h(TIP)).unwrap();
        assert_eq!(db.unmined_input_sources().unwrap().len(), 1);

        // The account becomes view-only: its spend is someone else's to send, or to judge.
        db.conn
            .execute("UPDATE accounts SET has_spend_key = 0", [])
            .unwrap();
        assert!(listed(&db).is_empty());
        assert!(db.unmined_input_sources().unwrap().is_empty());

        // A transaction the wallet built is its own.
        db.conn
            .execute(
                "UPDATE transactions SET created = '2026-12-04' WHERE txid = :txid",
                named_params![":txid": spend.txid().as_ref()],
            )
            .unwrap();
        assert_eq!(listed(&db), vec![spend.txid()]);
        assert_eq!(db.unmined_input_sources().unwrap().len(), 1);
    }

    /// A failed transaction that compact scanning then finds mined gets its own expiry height
    /// back, so a reorganization that un-mines it leaves it pending, not expired. Seen again in
    /// the mempool it also gets it back.
    #[test]
    fn a_failed_transaction_found_mined_by_compact_scanning_keeps_its_expiry() {
        use zcash_client_backend::wallet::WalletTx;
        use zcash_protocol::consensus::TxIndex;

        let params = TcashNetwork::Regtest;
        let (_file, mut db) = wallet(params);
        let account = create_account(&mut db, &SEED);
        let seed = SecretVec::new(SEED.to_vec());
        let a = db.tcash_pq3_generate_address(account, &seed).unwrap();
        db.update_chain_tip(h(TIP)).unwrap();
        let pay = tcash_tx(
            None,
            vec![OutPoint::new([9; 32], 0)],
            vec![pq_out(PAYMENT_VALUE, &a)],
            PAYMENT_EXPIRY,
        );
        store(&mut db, &pay, Some(PAYMENT_HEIGHT));
        let spend = tcash_tx(
            None,
            vec![OutPoint::new(*pay.txid().as_ref(), 0)],
            vec![stranger_out(PAYMENT_VALUE - FEE)],
            SPEND_EXPIRY,
        );
        store(&mut db, &spend, None);
        let columns = |db: &crate::tcash_pq3::tests::TestDb<TcashNetwork>| -> (u32, Option<u32>) {
            db.conn
                .query_row(
                    "SELECT expiry_height, tcash_failed_expiry_height FROM transactions
                     WHERE txid = :txid",
                    named_params![":txid": spend.txid().as_ref()],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap()
        };

        assert!(db.mark_transaction_failed(spend.txid()).unwrap());
        assert_eq!(columns(&db), (TIP, Some(SPEND_EXPIRY)));
        // Marking again changes nothing (the real expiry height is not overwritten).
        assert!(!db.mark_transaction_failed(spend.txid()).unwrap());
        assert_eq!(columns(&db), (TIP, Some(SPEND_EXPIRY)));

        // Compact scanning finds it mined (`put_tx_meta`, which knows nothing of expiry) in the
        // block it has just scanned.
        db.conn
            .execute(
                "INSERT INTO blocks (height, hash, time, sapling_tree) VALUES (:h, x'00', 0, x'')",
                named_params![":h": TIP],
            )
            .unwrap();
        let found = WalletTx::new(
            spend.txid(),
            TxIndex::from(1u16),
            vec![],
            vec![],
            vec![],
            vec![],
            vec![],
            vec![],
            vec![],
            vec![],
        );
        crate::wallet::put_tx_meta(&db.conn, &found, h(TIP)).unwrap();
        assert_eq!(columns(&db), (SPEND_EXPIRY, None));

        // A reorganization un-mines it: pending, with its own expiry height, not expired.
        truncate(&mut db, params, h(TIP - 1));
        db.update_chain_tip(h(TIP)).unwrap();
        assert_eq!(columns(&db), (SPEND_EXPIRY, None));
        assert!(db.unmined_transaction_can_be_mined(spend.txid()).unwrap());
        assert_eq!(db.unmined_own_transactions(LIMIT).unwrap().len(), 1);

        // Failed again, then seen again in the mempool: its own expiry height is back.
        assert!(db.mark_transaction_failed(spend.txid()).unwrap());
        store(&mut db, &spend, None);
        assert_eq!(columns(&db), (SPEND_EXPIRY, None));

        // Failed again, then mined by full decryption: likewise.
        assert!(db.mark_transaction_failed(spend.txid()).unwrap());
        store(&mut db, &spend, Some(TIP));
        assert_eq!(columns(&db), (SPEND_EXPIRY, None));
    }
}
