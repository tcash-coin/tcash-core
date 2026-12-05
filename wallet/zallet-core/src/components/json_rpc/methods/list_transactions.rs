use documented::Documented;
use jsonrpsee::core::RpcResult;
use rusqlite::named_params;
use schemars::JsonSchema;
use serde::Serialize;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;
use zcash_client_sqlite::error::SqliteClientError;
use zcash_protocol::{
    PoolType, ShieldedPool, TxId,
    memo::{Memo, MemoBytes},
    value::{ZatBalance, Zatoshis},
};

use transparent::pq;
use zcash_keys::address::Address;

use crate::components::{database::DbConnection, json_rpc::server::LegacyCode};
use crate::network::Network;

const POOL_TRANSPARENT: &str = "transparent";
const POOL_SAPLING: &str = "sapling";
const POOL_ORCHARD: &str = "orchard";
const POOL_IRONWOOD: &str = "ironwood";
/// TCASH post-quantum transparent (PQ3, `tcpq…`) outputs (PLAN P36).
const POOL_PQ3: &str = "pq3";

/// Response to a `z_viewtransaction` RPC request.
pub(crate) type Response = RpcResult<ResultType>;

/// A list of transactions involving the wallet.
#[derive(Clone, Debug, Serialize, Documented, JsonSchema)]
#[serde(transparent)]
pub(crate) struct ResultType(Vec<WalletTx>);

pub(super) const PARAM_ACCOUNT_UUID_DESC: &str =
    "The UUID of the account to list transactions for.";
pub(super) const PARAM_START_HEIGHT_DESC: &str =
    "The (inclusive) lower bound on block heights for which transactions should be retrieved";
pub(super) const PARAM_END_HEIGHT_DESC: &str =
    "The (exclusive) upper bound on block heights for which transactions should be retrieved";
pub(super) const PARAM_OFFSET_DESC: &str =
    "The number of results to skip before returning a page of results.";
pub(super) const PARAM_LIMIT_DESC: &str =
    "The maximum number of results to return from a single call.";

/// Basic information about a transaction output that was either created or received by this
/// wallet.
#[derive(Clone, Debug, Serialize, JsonSchema)]
struct WalletTxOutput {
    pool: String,
    output_index: u32,
    from_account: Option<String>,
    to_account: Option<String>,
    to_address: Option<String>,
    value: u64,
    is_change: bool,
    memo: Option<String>,
    /// TCASH (WR2-12): the unified address with a PQ3 receiver that the wallet handed out
    /// (`z_getaddressforaccount`) and that contains the receiver this output paid: for an
    /// Ironwood or Orchard output, the handed-out address whose shielded receiver is
    /// `to_address`'s; for a PQ3 output, the one whose PQ3 receiver is `to_address`. Omitted if
    /// there is none, or if there are several (see `unified_addresses`). `to_address` stays the
    /// address paid.
    #[serde(skip_serializing_if = "Option::is_none")]
    unified_address: Option<String>,
    /// TCASH: every unified address handed out with a PQ3 receiver that contains the receiver
    /// this output paid, oldest first. Several default unified addresses may share one PQ3
    /// receiver (PLAN P49 (2)), so a PQ3 deposit to it cannot be attributed to one of them.
    /// Omitted if there is none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    unified_addresses: Vec<String>,
}

/// TCASH: the `unified_address` and `unified_addresses` of an output, from the JSON array of
/// the handed-out encodings containing its receiver (`NULL` or `[]`: none). `unified_address`
/// only when there is exactly one.
fn handed_out_addresses(
    encodings: Option<String>,
) -> Result<(Option<String>, Vec<String>), SqliteClientError> {
    let all: Vec<String> = match encodings {
        Some(json) => serde_json::from_str(&json).map_err(|e| {
            SqliteClientError::CorruptedData(format!("invalid handed-out address list: {e}"))
        })?,
        None => vec![],
    };
    let unique = match all.as_slice() {
        [only] => Some(only.clone()),
        _ => None,
    };
    Ok((unique, all))
}

impl WalletTxOutput {
    fn parse_pool_code(pool_code: i64) -> Option<PoolType> {
        match pool_code {
            0 => Some(PoolType::Transparent),
            2 => Some(PoolType::SAPLING),
            3 => Some(PoolType::ORCHARD),
            4 => Some(PoolType::Shielded(ShieldedPool::Ironwood)),
            _ => None,
        }
    }

    /// Builds the output detail for a `v_tx_outputs` row.
    ///
    /// Returns `None` only if the pool code is one Zallet cannot render (there is
    /// currently no such case; every known pool, including Ironwood, is surfaced).
    #[allow(clippy::too_many_arguments)]
    fn new(
        pool_code: i64,
        output_index: u32,
        from_account: Option<Uuid>,
        to_account: Option<Uuid>,
        to_address: Option<String>,
        value: i64,
        is_change: bool,
        memo: Option<Vec<u8>>,
        unified_addresses: Option<String>,
    ) -> Result<Option<Self>, SqliteClientError> {
        let (unified_address, unified_addresses) = handed_out_addresses(unified_addresses)?;
        let pool = match Self::parse_pool_code(pool_code).ok_or(
            SqliteClientError::CorruptedData(format!("Invalid pool code: {pool_code}")),
        )? {
            PoolType::Transparent => POOL_TRANSPARENT,
            PoolType::Shielded(ShieldedPool::Sapling) => POOL_SAPLING,
            PoolType::Shielded(ShieldedPool::Orchard) => POOL_ORCHARD,
            // Ironwood notes are Orchard-shaped but tracked as a distinct pool.
            PoolType::Shielded(ShieldedPool::Ironwood) => POOL_IRONWOOD,
        }
        .to_string();

        Ok(Some(Self {
            pool,
            output_index,
            from_account: from_account.map(|u| u.to_string()),
            to_account: to_account.map(|u| u.to_string()),
            to_address,
            value: u64::from(Zatoshis::from_nonnegative_i64(value).map_err(|e| {
                SqliteClientError::CorruptedData(format!("Invalid output value {value}: {e:?}"))
            })?),
            is_change,
            memo: memo.as_deref().map(render_memo).transpose()?.flatten(),
            unified_address,
            unified_addresses,
        }))
    }
}

/// The `memo` field of an output with the stored memo `bytes`: the text of a text memo, the
/// hex encoding of any other memo, or `None` for an empty memo.
///
/// A memo whose first byte announces text (0xF4 or below) but which is not valid UTF-8 is
/// not a valid ZIP 302 memo; zebrad's Ironwood coinbase notes carry such memos, and before
/// WR2-4 one failed the whole call. It is rendered in hex, as `z_viewtransaction` does. Only
/// stored bytes that are not a memo at all (longer than 512 bytes) are an error.
fn render_memo(bytes: &[u8]) -> Result<Option<String>, SqliteClientError> {
    let memo_bytes = MemoBytes::from_bytes(bytes)
        .map_err(|e| SqliteClientError::CorruptedData(format!("Invalid memo data: {e:?}")))?;
    Ok(match Memo::try_from(&memo_bytes) {
        Ok(Memo::Empty) => None,
        Ok(Memo::Text(text_memo)) => Some(text_memo.to_string()),
        Ok(Memo::Future(memo_bytes)) => Some(hex::encode(memo_bytes.as_slice())),
        Ok(Memo::Arbitrary(m)) => Some(hex::encode(&m[..])),
        Err(_) => Some(hex::encode(memo_bytes.as_slice())),
    })
}

impl WalletTxOutput {
    /// TCASH (WR2-3): a PQ3 output received by the wallet at one of its `tcpq` addresses.
    fn pq3(
        output_index: u32,
        from_account: Option<Uuid>,
        to_account: Uuid,
        to_address: String,
        value: i64,
        is_change: bool,
        unified_addresses: Option<String>,
    ) -> Result<Self, SqliteClientError> {
        let (unified_address, unified_addresses) = handed_out_addresses(unified_addresses)?;
        Ok(Self {
            pool: POOL_PQ3.into(),
            output_index,
            from_account: from_account.map(|u| u.to_string()),
            to_account: Some(to_account.to_string()),
            to_address: Some(to_address),
            value: u64::from(Zatoshis::from_nonnegative_i64(value).map_err(|e| {
                SqliteClientError::CorruptedData(format!("Invalid output value {value}: {e:?}"))
            })?),
            is_change,
            memo: None,
            unified_address,
            unified_addresses,
        })
    }

    /// TCASH (WR2-3): the wallet records a PQ3 payment it sent in the transparent pool, to the
    /// recipient's `tcpq` address (WR2-2); it is reported in the `"pq3"` pool. Zcash networks
    /// never decode a `tcpq` address, so nothing changes there.
    fn relabel_pq3(mut self, params: &Network) -> Self {
        if self.pool == POOL_TRANSPARENT
            && self.to_address.as_deref().is_some_and(|a| {
                matches!(
                    Address::decode(params, a),
                    Some(Address::PqTransparent { .. })
                )
            })
        {
            self.pool = POOL_PQ3.into();
        }
        self
    }
}

/// A transaction that affects an account in a wallet.
#[derive(Clone, Debug, Serialize, Documented, JsonSchema)]
pub(crate) struct WalletTx {
    /// The UUID of the account that this transaction entry is acting on.
    ///
    /// A transaction that has effects on multiple accounts will have multiple rows in the result.
    account_uuid: String,
    /// The height at which the transaction was mined
    mined_height: Option<u32>,
    /// The transaction identifier
    txid: String,
    /// The expiry height of the transaction
    expiry_height: Option<u32>,
    /// The delta to the account produced by the transaction
    account_balance_delta: i64,
    /// The fee paid by the transaction, if known.
    fee_paid: Option<u64>,
    /// The number of outputs produced by the transaction.
    sent_note_count: usize,
    /// The number of outputs received by the transaction.
    received_note_count: usize,
    /// The timestamp at which the block was mined.
    block_time: Option<i64>,
    /// The human-readable datetime at which the block was mined.
    block_datetime: Option<String>,
    /// Whether or not the transaction expired without having been mined.
    expired_unmined: bool,
    /// The outputs of the transaction received by the wallet.
    outputs: Vec<WalletTxOutput>,
}

impl WalletTx {
    #[allow(clippy::too_many_arguments)]
    fn from_parts(
        account_uuid: Vec<u8>,
        mined_height: Option<u32>,
        txid: Vec<u8>,
        expiry_height: Option<u32>,
        account_balance_delta: i64,
        fee_paid: Option<u64>,
        sent_note_count: usize,
        received_note_count: usize,
        block_time: Option<i64>,
        expired_unmined: bool,
        outputs: Vec<WalletTxOutput>,
    ) -> Result<Self, SqliteClientError> {
        Ok(WalletTx {
            account_uuid: Uuid::from_bytes(<[u8; 16]>::try_from(account_uuid).map_err(|e| {
                SqliteClientError::CorruptedData(format!("Invalid account uuid: {}", e.len()))
            })?)
            .to_string(),
            mined_height,
            txid: TxId::from_bytes(<[u8; 32]>::try_from(txid).map_err(|e| {
                SqliteClientError::CorruptedData(format!("Invalid txid: {}", e.len()))
            })?)
            .to_string(),
            expiry_height,
            account_balance_delta: i64::from(ZatBalance::from_i64(account_balance_delta).map_err(
                |e| {
                    SqliteClientError::CorruptedData(format!(
                        "Invalid balance delta {account_balance_delta}: {e:?}"
                    ))
                },
            )?),
            fee_paid: fee_paid
                .map(|v| {
                    Zatoshis::from_u64(v)
                        .map_err(|e| {
                            SqliteClientError::CorruptedData(format!(
                                "Invalid fee value {v}: {e:?}"
                            ))
                        })
                        .map(u64::from)
                })
                .transpose()?,
            sent_note_count,
            received_note_count,
            block_time,
            block_datetime: block_time
                .map(|t| {
                    let datetime = time::OffsetDateTime::from_unix_timestamp(t).map_err(|e| {
                        SqliteClientError::CorruptedData(format!("Invalid unix timestamp {t}: {e}"))
                    })?;
                    Ok::<_, SqliteClientError>(
                        datetime
                            .format(&Rfc3339)
                            .expect("datetime can be formatted"),
                    )
                })
                .transpose()?,
            expired_unmined,
            outputs,
        })
    }
}

/// TCASH (WR2-3): per account and transaction, the PQ3 outputs the account received
/// (`received`, change excluded) and spent (`spent`), and their net value (`delta`).
///
/// A PQ3 output is change when it pays an address that the same transaction spends from (the
/// PQ3 builder returns change to the source address). `v_transactions` covers only the
/// wallet's shielded and legacy transparent outputs; these columns are added to its rows, and a
/// transaction whose only wallet involvement is PQ3 gets a row of its own.
const PQ3_BY_TX_CTE: &str = "
    pq3_notes AS (
        SELECT a.account_id                 AS account_id,
               o.transaction_id             AS transaction_id,
               o.value_zat                  AS value,
               CASE WHEN EXISTS (
                   SELECT 1 FROM tcash_pq3_received_output_spends s
                   JOIN tcash_pq3_received_outputs so ON so.id = s.output_id
                   WHERE s.transaction_id = o.transaction_id AND so.address_id = o.address_id
               ) THEN 0 ELSE 1 END          AS received
        FROM tcash_pq3_received_outputs o
        JOIN tcash_pq3_addresses a ON a.id = o.address_id
        UNION ALL
        SELECT a.account_id, s.transaction_id, -o.value_zat, 0
        FROM tcash_pq3_received_output_spends s
        JOIN tcash_pq3_received_outputs o ON o.id = s.output_id
        JOIN tcash_pq3_addresses a ON a.id = o.address_id
    ),
    pq3_by_tx AS (
        SELECT accounts.uuid                AS account_uuid,
               t.id_tx                      AS id_tx,
               t.txid                       AS txid,
               SUM(pq3_notes.value)         AS delta,
               SUM(pq3_notes.received)      AS received
        FROM pq3_notes
        JOIN accounts ON accounts.id = pq3_notes.account_id
        JOIN transactions t ON t.id_tx = pq3_notes.transaction_id
        GROUP BY pq3_notes.account_id, pq3_notes.transaction_id
    ),
    wallet_txs AS (
        SELECT v.account_uuid, v.mined_height, v.txid, v.expiry_height,
               v.account_balance_delta + IFNULL(p.delta, 0)    AS account_balance_delta,
               v.fee_paid, v.sent_note_count,
               v.received_note_count + IFNULL(p.received, 0)   AS received_note_count,
               v.block_time, v.expired_unmined
        FROM v_transactions v
        LEFT JOIN pq3_by_tx p ON p.account_uuid = v.account_uuid AND p.txid = v.txid
        UNION ALL
        SELECT p.account_uuid, t.mined_height, t.txid, t.expiry_height,
               p.delta, t.fee,
               (SELECT COUNT(*) FROM sent_notes sn
                JOIN accounts fa ON fa.id = sn.from_account_id
                WHERE sn.transaction_id = t.id_tx AND fa.uuid = p.account_uuid
                  AND sn.to_account_id IS NULL),
               p.received,
               blocks.time,
               IFNULL(
                   t.mined_height IS NULL
                     AND t.expiry_height BETWEEN 1 AND (SELECT MAX(height) FROM blocks),
                   0
               )
        FROM pq3_by_tx p
        JOIN transactions t ON t.id_tx = p.id_tx
        LEFT JOIN blocks ON blocks.height = t.mined_height
        WHERE NOT EXISTS (
            SELECT 1 FROM v_transactions v
            WHERE v.account_uuid = p.account_uuid AND v.txid = p.txid
        )
    )";

/// TCASH (WR2-3): the PQ3 outputs of a transaction that pay the wallet, with the account that
/// funded the transaction (one that spent its outputs or recorded sending in it), if any.
const PQ3_OUTPUTS_QUERY: &str = "
    SELECT o.output_index           AS output_index,
           a.alg                    AS alg,
           a.key_hash               AS key_hash,
           o.value_zat              AS value,
           -- TCASH (WR2-12): the unified address handed out with this PQ3 receiver, if any.
           -- Several may share the PQ3 receiver (PLAN P49 (2)): all of them, oldest first.
           (SELECT json_group_array(encoding) FROM (
                SELECT u.encoding FROM tcash_pq3_unified_addresses u
                WHERE u.pq3_address_id = a.id ORDER BY u.id
            )) AS unified_addresses,
           acc.uuid                 AS to_account_uuid,
           (SELECT MIN(fa.uuid) FROM (
                SELECT ro.account_id AS account_id
                FROM v_received_output_spends ros
                JOIN v_received_outputs ro
                  ON ro.pool = ros.pool AND ro.id_within_pool_table = ros.received_output_id
                WHERE ros.transaction_id = o.transaction_id
                UNION
                SELECT sa.account_id
                FROM tcash_pq3_received_output_spends s
                JOIN tcash_pq3_received_outputs so ON so.id = s.output_id
                JOIN tcash_pq3_addresses sa ON sa.id = so.address_id
                WHERE s.transaction_id = o.transaction_id
                UNION
                SELECT sn.from_account_id FROM sent_notes sn
                WHERE sn.transaction_id = o.transaction_id
            ) f JOIN accounts fa ON fa.id = f.account_id) AS from_account_uuid,
           EXISTS (
               SELECT 1 FROM tcash_pq3_received_output_spends s
               JOIN tcash_pq3_received_outputs so ON so.id = s.output_id
               WHERE s.transaction_id = o.transaction_id AND so.address_id = o.address_id
           )                        AS is_change
    FROM tcash_pq3_received_outputs o
    JOIN transactions t ON t.id_tx = o.transaction_id
    JOIN tcash_pq3_addresses a ON a.id = o.address_id
    JOIN accounts acc ON acc.id = a.account_id
    WHERE t.txid = :txid
    ORDER BY o.output_index";

/// The `tcpq` encoding of a wallet PQ3 address read from `tcash_pq3_addresses`.
fn pq3_address(params: &Network, alg: u8, key_hash: Vec<u8>) -> Result<String, SqliteClientError> {
    let alg = pq::Alg::from_byte(alg)
        .ok_or_else(|| SqliteClientError::CorruptedData(format!("Invalid PQ3 algorithm {alg}")))?;
    let key_hash = <[u8; pq::KEY_HASH_LEN]>::try_from(key_hash)
        .map(pq::KeyHash::from_bytes)
        .map_err(|e| {
            SqliteClientError::CorruptedData(format!("Invalid PQ3 key hash length {}", e.len()))
        })?;
    Ok(Address::PqTransparent { alg, key_hash }.encode(params))
}

fn query_transactions(
    conn: &rusqlite::Transaction<'_>,
    params: &Network,
    account_uuid: Option<Uuid>,
    start_height: Option<u32>,
    end_height: Option<u32>,
    offset: Option<u32>,
    limit: Option<u32>,
) -> Result<Vec<WalletTx>, SqliteClientError> {
    let mut stmt_txs = conn.prepare(&format!(
        "WITH {PQ3_BY_TX_CTE}
            SELECT account_uuid,
                mined_height,
                txid,
                expiry_height,
                account_balance_delta,
                fee_paid,
                sent_note_count,
                received_note_count,
                block_time,
                expired_unmined,
                -- Fallback order for transaction history ordering:
                COALESCE(
                    -- Block height the transaction was mined at (if mined and known).
                    mined_height,
                    -- Expiry height for the transaction (if non-zero, which is always the
                    -- case for transactions we create).
                    CASE WHEN expiry_height == 0 THEN NULL ELSE expiry_height END
                    -- Mempool height (i.e. chain height + 1, so it appears most recently
                    -- in history). We represent this with NULL.
                ) AS sort_height
            FROM wallet_txs
            WHERE (:account_uuid IS NULL OR account_uuid = :account_uuid)
              AND (
                -- ignore the start height if the provided value is None
                :start_height IS NULL OR
                -- the transaction is mined in the desired range
                mined_height >= :start_height OR
                -- the start height is non-null, but we permit mempool transactions
                (mined_height IS NULL AND :end_height IS NULL)
              )
              AND (
                -- ignore the end height & allow mempool txs if the provided value is None
                :end_height IS NULL OR 
                -- if an end height is provided, then the tx is required to be mined
                mined_height < :end_height
              )
            ORDER BY sort_height ASC NULLS LAST
            LIMIT :limit
            OFFSET :offset"
    ))?;

    let mut stmt_outputs = conn.prepare(
        "SELECT
                output_pool,
                output_index,
                from_account_uuid,
                to_account_uuid,
                to_address,
                -- TCASH (WR2-8, WR2-12): the unified address handed out with a PQ3 receiver
                -- for the address paid (which the wallet stores without that receiver). The
                -- address paid stays `to_address`: a payer may have used the address without
                -- the PQ3 receiver (`z_listunifiedreceivers`).
                (SELECT json_group_array(encoding) FROM (
                     SELECT u.encoding FROM tcash_pq3_unified_addresses u
                     WHERE u.address = v_tx_outputs.to_address ORDER BY u.id
                 )) AS unified_addresses,
                value,
                is_change,
                memo
             FROM v_tx_outputs
             WHERE txid = :txid
               -- TCASH (WR2-3): a PQ3 output to the wallet is listed from the PQ3 tables
               -- (below), not as the transparent payment the wallet recorded sending.
               AND NOT (output_pool = 0 AND EXISTS (
                   SELECT 1 FROM tcash_pq3_received_outputs o
                   WHERE o.transaction_id = v_tx_outputs.transaction_id
                     AND o.output_index = v_tx_outputs.output_index
               ))",
    )?;
    let mut stmt_pq3_outputs = conn.prepare(PQ3_OUTPUTS_QUERY)?;

    stmt_txs
        .query_and_then::<_, SqliteClientError, _, _>(
            named_params! {
                ":account_uuid": account_uuid,
                ":start_height": start_height,
                ":end_height": end_height,
                ":limit": limit.map_or(-1, i64::from),
                ":offset": offset.unwrap_or(0)
            },
            |row| {
                let txid = row
                    .get::<_, Vec<u8>>("txid")
                    .map_err(|e| SqliteClientError::CorruptedData(format!("{e}")))?;

                let mut tx_outputs = stmt_outputs
                    .query_and_then::<_, SqliteClientError, _, _>(
                        named_params![":txid": txid],
                        |out_row| {
                            WalletTxOutput::new(
                                out_row.get("output_pool")?,
                                out_row.get("output_index")?,
                                out_row.get("from_account_uuid")?,
                                out_row.get("to_account_uuid")?,
                                out_row.get("to_address")?,
                                out_row.get("value")?,
                                out_row.get("is_change")?,
                                out_row.get("memo")?,
                                out_row.get("unified_addresses")?,
                            )
                        },
                    )?
                    .collect::<Result<Vec<_>, _>>()?
                    .into_iter()
                    .flatten()
                    .map(|output| output.relabel_pq3(params))
                    .collect::<Vec<_>>();
                for output in stmt_pq3_outputs.query_and_then::<_, SqliteClientError, _, _>(
                    named_params![":txid": txid],
                    |out_row| {
                        WalletTxOutput::pq3(
                            out_row.get("output_index")?,
                            out_row.get("from_account_uuid")?,
                            out_row.get("to_account_uuid")?,
                            pq3_address(params, out_row.get("alg")?, out_row.get("key_hash")?)?,
                            out_row.get("value")?,
                            out_row.get("is_change")?,
                            out_row.get("unified_addresses")?,
                        )
                    },
                )? {
                    tx_outputs.push(output?);
                }

                WalletTx::from_parts(
                    row.get("account_uuid")?,
                    row.get("mined_height")?,
                    txid,
                    row.get("expiry_height")?,
                    row.get("account_balance_delta")?,
                    row.get("fee_paid")?,
                    row.get("sent_note_count")?,
                    row.get("received_note_count")?,
                    row.get("block_time")?,
                    row.get("expired_unmined")?,
                    tx_outputs,
                )
            },
        )?
        .collect::<Result<Vec<WalletTx>, _>>()
}

pub(crate) async fn call(
    wallet: &DbConnection,
    account_uuid: Option<String>,
    start_height: Option<u32>,
    end_height: Option<u32>,
    offset: Option<u32>,
    limit: Option<u32>,
) -> Response {
    let account_uuid = account_uuid
        .map(|s| {
            Uuid::try_parse(&s).map_err(|_| {
                LegacyCode::InvalidParameter.with_message(format!("not a valid UUID: {s}"))
            })
        })
        .transpose()?;

    wallet.with_raw_mut(|conn, params| {
        let db_tx = conn
            .transaction()
            .map_err(|e| LegacyCode::Database.with_message(format!("{e}")))?;

        Ok(ResultType(
            query_transactions(
                &db_tx,
                params,
                account_uuid,
                start_height,
                end_height,
                offset,
                limit,
            )
            .map_err(|e| LegacyCode::Database.with_message(format!("{e}")))?,
        ))
    })
}

#[cfg(test)]
mod tests {
    /// WR2-4: a memo that announces text but is not valid UTF-8 (as zebrad's Ironwood coinbase
    /// memos) is rendered in hex instead of failing; text and empty memos are unchanged, and
    /// bytes too long for a memo are still an error.
    #[test]
    fn memos_that_are_not_valid_text_render_in_hex() {
        use std::str::FromStr as _;
        use zcash_protocol::memo::{Memo, MemoBytes};

        let invalid_utf8 = [0xc3, 0x28];
        let rendered = super::render_memo(&invalid_utf8).unwrap().unwrap();
        let padded = MemoBytes::from_bytes(&invalid_utf8).unwrap();
        assert_eq!(rendered, hex::encode(padded.as_slice()));

        let text = Memo::from_str("thanks").unwrap().encode();
        assert_eq!(
            super::render_memo(text.as_slice()).unwrap().as_deref(),
            Some("thanks")
        );
        assert_eq!(
            super::render_memo(MemoBytes::empty().as_slice()).unwrap(),
            None
        );
        assert!(super::render_memo(&[0; 513]).is_err());
    }

    use rand::{rand_core::UnwrapErr, rngs::SysRng};
    use rusqlite::{Connection, named_params};
    use secrecy::SecretVec;
    use serde_json::json;
    use transparent::pq;
    use zcash_client_backend::data_api::{AccountBirthday, WalletWrite, chain::ChainState};
    use zcash_client_sqlite::{
        AccountUuid, WalletDb, error::SqliteClientError, tcash_pq3::Pq3Address, util::SystemClock,
        wallet::init::WalletMigrator,
    };
    use zcash_keys::address::Address;
    use zcash_primitives::block::BlockHash;
    use zcash_protocol::consensus::{self, BlockHeight};

    use super::query_transactions;
    use crate::network::Network;

    const SEED: [u8; 32] = [7; 32];
    const DEPOSIT: i64 = 100_000;
    const PAID: i64 = 70_000;
    const FEE: i64 = 1_000;
    const CHANGE: i64 = DEPOSIT - PAID - FEE;

    /// WR2-3: a PQ3 deposit is listed (pool `"pq3"`, to the `tcpq` address it paid), and a PQ3
    /// spend is listed with the account's balance change, its payment to a stranger's `tcpq`
    /// address as sent by the account, and its change to the source address as change.
    /// A migrated TCASH Regtest wallet database with one account and its first PQ3 address.
    fn tcash_wallet(conn: &mut Connection) -> (AccountUuid, Pq3Address) {
        let params = Network::Tcash(consensus::TcashNetwork::Regtest);
        let mut db = WalletDb::from_connection(conn, params, SystemClock, UnwrapErr(SysRng));
        WalletMigrator::new().init_or_migrate(&mut db).unwrap();
        let seed = SecretVec::new(SEED.to_vec());
        let birthday = AccountBirthday::from_parts(
            ChainState::empty(BlockHeight::from_u32(0), BlockHash([0; 32])),
            None,
        );
        let (account, _) = db.create_account("a", &seed, &birthday, None).unwrap();
        let address = db.tcash_pq3_generate_address(account, &seed).unwrap();
        (account, address)
    }

    /// WR2-8, WR2-12: an output to a unified address handed out with a PQ3 receiver is listed
    /// under the address paid, with the address as handed out in `unified_address`: an Ironwood
    /// output under the wallet's encoding without the PQ3 receiver (the Orchard-only address a
    /// payer gets from `z_listunifiedreceivers`), a PQ3 output under its `tcpq` address. Other
    /// outputs have no `unified_address`.
    #[test]
    fn handed_out_unified_addresses_are_reported_with_the_address_paid() {
        const STORED: &str = "the wallet encoding";
        const HANDED_OUT: &str = "the encoding handed out";
        let params = Network::Tcash(consensus::TcashNetwork::Regtest);
        let mut conn = Connection::open_in_memory().unwrap();
        let (account, bare) = tcash_wallet(&mut conn);
        let (receiver, _) =
            WalletDb::from_connection(&mut conn, params, SystemClock, UnwrapErr(SysRng))
                .tcash_pq3_generate_unified_address(
                    account,
                    &SecretVec::new(SEED.to_vec()),
                    zcash_client_sqlite::tcash_pq3::Pq3ReceiverChoice::SharedDefault,
                    STORED,
                    |_| Ok::<_, SqliteClientError>(HANDED_OUT.to_string()),
                )
                .unwrap();
        // One transaction: PQ3 deposits to the unified address's PQ3 receiver (output 0) and to
        // a bare PQ3 address (output 1), and an Ironwood output (pool 4) the wallet recorded
        // sending to the stored encoding.
        conn.execute_batch(&format!(
            "INSERT INTO transactions (id_tx, txid, expiry_height, min_observed_height)
             VALUES (1, X'{t}', 100, 10);
             INSERT INTO tcash_pq3_received_outputs
                 (transaction_id, output_index, address_id, value_zat, is_coinbase)
             SELECT 1, 0, id, {DEPOSIT}, 0 FROM tcash_pq3_addresses WHERE address_index = {r}
             UNION ALL
             SELECT 1, 1, id, {DEPOSIT}, 0 FROM tcash_pq3_addresses WHERE address_index = {b};
             INSERT INTO sent_notes
                 (transaction_id, output_pool, output_index, from_account_id, to_address, value)
             SELECT 1, 4, 0, id, '{STORED}', {PAID} FROM accounts;",
            t = "01".repeat(32),
            r = receiver.index(),
            b = bare.index(),
        ))
        .unwrap();
        let db_tx = conn.transaction().unwrap();
        let listed = query_transactions(&db_tx, &params, None, None, None, None, None).unwrap();
        let listed = serde_json::to_value(listed).unwrap();
        let addresses = listed[0]["outputs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| {
                (
                    o["pool"].clone(),
                    o["to_address"].clone(),
                    o.get("unified_address").cloned(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            addresses,
            [
                (json!("ironwood"), json!(STORED), Some(json!(HANDED_OUT))),
                (
                    json!("pq3"),
                    json!(receiver.to_address().encode(&params)),
                    Some(json!(HANDED_OUT))
                ),
                (json!("pq3"), json!(bare.to_address().encode(&params)), None),
            ]
        );
        drop(db_tx);

        // Review of audit FC-06: a second default address shares the PQ3 receiver. The PQ3
        // deposit is then not attributed to either (no `unified_address`), and lists both in
        // `unified_addresses`; the Ironwood output keeps its one address. `to_address` is
        // unchanged.
        const STORED2: &str = "the second wallet encoding";
        const HANDED_OUT2: &str = "the second encoding handed out";
        // (Recorded directly: the receiver has been paid, so the wallet would not share it now.)
        conn.execute(
            "INSERT INTO tcash_pq3_unified_addresses (address, pq3_address_id, encoding, shareable)
             SELECT ?1, pq3_address_id, ?2, 1 FROM tcash_pq3_unified_addresses WHERE address = ?3",
            rusqlite::params![STORED2, HANDED_OUT2, STORED],
        )
        .unwrap();
        let db_tx = conn.transaction().unwrap();
        let listed = query_transactions(&db_tx, &params, None, None, None, None, None).unwrap();
        let listed = serde_json::to_value(listed).unwrap();
        let addresses = listed[0]["outputs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| {
                (
                    o["to_address"].clone(),
                    o.get("unified_address").cloned(),
                    o.get("unified_addresses").cloned(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            addresses,
            [
                (
                    json!(STORED),
                    Some(json!(HANDED_OUT)),
                    Some(json!([HANDED_OUT]))
                ),
                (
                    json!(receiver.to_address().encode(&params)),
                    None,
                    Some(json!([HANDED_OUT, HANDED_OUT2]))
                ),
                (json!(bare.to_address().encode(&params)), None, None),
            ]
        );
    }

    #[test]
    fn pq3_deposits_and_spends_are_listed() {
        let params = Network::Tcash(consensus::TcashNetwork::Regtest);
        let mut conn = Connection::open_in_memory().unwrap();
        let (account, address) = tcash_wallet(&mut conn);
        let stranger = Address::PqTransparent {
            alg: pq::Alg::SlhDsaSha2_128s,
            key_hash: pq::KeyHash::from_bytes([0xee; pq::KEY_HASH_LEN]),
        }
        .encode(&params);
        // Transaction 1 pays the account's PQ3 address; transaction 2 spends that output,
        // paying the stranger (output 0) with change back to the address (output 1).
        conn.execute_batch(&format!(
            "INSERT INTO transactions (id_tx, txid, expiry_height, min_observed_height, fee)
             VALUES (1, X'{t1}', 100, 10, NULL), (2, X'{t2}', 101, 10, {FEE});
             INSERT INTO tcash_pq3_received_outputs
                 (id, transaction_id, output_index, address_id, value_zat, is_coinbase)
             SELECT 1, 1, 0, id, {DEPOSIT}, 0 FROM tcash_pq3_addresses WHERE address_index = {i}
             UNION ALL
             SELECT 2, 2, 1, id, {CHANGE}, 0 FROM tcash_pq3_addresses WHERE address_index = {i};
             INSERT INTO tcash_pq3_received_output_spends (output_id, transaction_id)
             VALUES (1, 2);",
            t1 = "01".repeat(32),
            t2 = "02".repeat(32),
            i = address.index(),
        ))
        .unwrap();
        conn.execute(
            "INSERT INTO sent_notes
                 (transaction_id, output_pool, output_index, from_account_id, to_address, value)
             SELECT 2, 0, 0, id, :to, :value FROM accounts",
            named_params![":to": stranger, ":value": PAID],
        )
        .unwrap();

        let db_tx = conn.transaction().unwrap();
        let listed = query_transactions(&db_tx, &params, None, None, None, None, None).unwrap();
        let listed = serde_json::to_value(listed).unwrap();
        let account = account.expose_uuid().to_string();
        let address = address.to_address().encode(&params);
        let common = |txid: &str, expiry: u32, delta: i64, fee: Option<i64>, sent, received| {
            json!({
                "account_uuid": account,
                "mined_height": null,
                "txid": txid,
                "expiry_height": expiry,
                "account_balance_delta": delta,
                "fee_paid": fee,
                "sent_note_count": sent,
                "received_note_count": received,
                "block_time": null,
                "block_datetime": null,
                "expired_unmined": false,
            })
        };
        let mut deposit = common(&"01".repeat(32), 100, DEPOSIT, None, 0, 1);
        deposit["outputs"] = json!([{
            "pool": "pq3", "output_index": 0, "from_account": null, "to_account": account,
            "to_address": address, "value": DEPOSIT, "is_change": false, "memo": null,
        }]);
        let mut spend = common(&"02".repeat(32), 101, CHANGE - DEPOSIT, Some(FEE), 1, 0);
        spend["outputs"] = json!([
            {
                "pool": "pq3", "output_index": 0, "from_account": account, "to_account": null,
                "to_address": stranger, "value": PAID, "is_change": false, "memo": null,
            },
            {
                "pool": "pq3", "output_index": 1, "from_account": account, "to_account": account,
                "to_address": address, "value": CHANGE, "is_change": true, "memo": null,
            },
        ]);
        assert_eq!(listed, json!([deposit, spend]));
    }
}
