//! TCASH post-quantum transparent (PQ3, `tcpq…`) addresses and funds (PLAN-PQ3-SPEC §9, PLAN
//! P36).
//!
//! PQ3 keys are derived from the account's seed only (there is no viewing key that can derive
//! them), so the wallet records each PQ3 address it generates, with the address index needed
//! to re-derive its signing key from the seed. PQ3 exists only on the TCASH networks; every
//! operation here refuses a Zcash network.

use std::borrow::{Borrow, BorrowMut};
use std::fmt;

use rusqlite::{OptionalExtension, named_params};
use secrecy::{ExposeSecret, SecretVec};
use transparent::bundle::OutPoint;
use transparent::pq;
use zcash_client_backend::data_api::TransactionStatus;
use zcash_keys::{
    address::Address,
    keys::tcash_pq3::{self as pq3_keys, Pq3KeyError},
};
use zcash_primitives::transaction::Transaction;
use zcash_protocol::{
    consensus::{self, BlockHeight, COINBASE_MATURITY_BLOCKS},
    value::{BalanceError, Zatoshis},
};
use zip32::fingerprint::SeedFingerprint;

#[cfg(feature = "transparent-inputs")]
use crate::GapLimits;
use crate::{AccountUuid, WalletDb, error::SqliteClientError, wallet};

/// The largest PQ3 address index: indices are hardened ZIP 32 child indices.
const MAX_ADDRESS_INDEX: u32 = (1 << 31) - 1;

/// The PQ3 address index of the PQ3 receiver of a unified address requested at an explicit
/// diversifier index `d` is `PQ3_EXPLICIT_INDEX_BASE + d`, so that the caller, who chose `d`,
/// can derive the same receiver again (after a seed restore) by requesting `d` again. Indices
/// the wallet chooses itself (`z_getnewpq3address`, unified addresses at wallet-chosen
/// diversifier indices) are below it, counted in order and covered by the gap limit.
pub const PQ3_EXPLICIT_INDEX_BASE: u32 = 1 << 30;

/// The largest PQ3 address index the wallet chooses itself.
const MAX_SEQUENTIAL_INDEX: u32 = PQ3_EXPLICIT_INDEX_BASE - 1;

/// How the PQ3 receiver of a unified address handed out is chosen
/// ([`WalletDb::tcash_pq3_generate_unified_address`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pq3ReceiverChoice {
    /// A unified address with the default receivers at a wallet-chosen diversifier index: the
    /// PQ3 receiver of the last such address while it has received nothing, otherwise the
    /// account's next PQ3 address (subject to the gap limit).
    SharedDefault,
    /// Receivers requested explicitly at a wallet-chosen diversifier index: the account's next
    /// PQ3 address (subject to the gap limit), never shared.
    Next,
    /// A diversifier index chosen by the caller: the PQ3 address at
    /// [`PQ3_EXPLICIT_INDEX_BASE`] + that index, never shared and not subject to the gap
    /// limit (the caller keeps track of its indices). The index must be below
    /// [`PQ3_EXPLICIT_INDEX_BASE`]. Deriving it queues no rescan: after a seed restore the
    /// caller re-derives its indices, then has the wallet rescan once.
    AtDiversifierIndex(zip32::DiversifierIndex),
}

/// Errors specific to the TCASH PQ3 wallet operations.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Pq3Error {
    /// PQ3 exists only on the TCASH networks.
    NotTcash,
    /// The account is not derived from a seed (an imported viewing key, for example), so it has
    /// no PQ3 keys.
    AccountNotDerived,
    /// The seed given is not the one the account was derived from.
    SeedMismatch,
    /// Every hardened address index of the account has been used.
    AddressIndicesExhausted,
    /// The PQ3 address is not one of this wallet's.
    UnknownAddress,
    /// The seed could not be used for PQ3 key derivation.
    KeyDerivation(Pq3KeyError),
    /// A stored PQ3 address does not match the key derived for it.
    DerivationMismatch,
    /// A PQ3 receiver can be derived for an explicit diversifier index only below
    /// [`PQ3_EXPLICIT_INDEX_BASE`].
    DiversifierIndexOutOfRange,
    /// [`PQ3_GAP_LIMIT`] addresses beyond the last one that received funds are handed out and
    /// unused: a wallet restored from the seed would not find funds sent to a further one.
    GapLimitReached,
}

impl fmt::Display for Pq3Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Pq3Error::NotTcash => write!(
                f,
                "post-quantum transparent (PQ3) addresses exist only on the TCASH networks"
            ),
            Pq3Error::AccountNotDerived => write!(
                f,
                "the account is not derived from a seed, so it has no PQ3 keys"
            ),
            Pq3Error::SeedMismatch => {
                write!(f, "the seed is not the one the account was derived from")
            }
            Pq3Error::AddressIndicesExhausted => {
                write!(f, "every PQ3 address index of the account is in use")
            }
            Pq3Error::UnknownAddress => write!(f, "the PQ3 address is not one of this wallet's"),
            Pq3Error::KeyDerivation(e) => write!(f, "{e}"),
            Pq3Error::DerivationMismatch => write!(
                f,
                "a stored PQ3 address does not match the key derived for it"
            ),
            Pq3Error::DiversifierIndexOutOfRange => write!(
                f,
                "a post-quantum transparent (pq3) receiver can be derived only for a \
                 diversifier index below {PQ3_EXPLICIT_INDEX_BASE}"
            ),
            Pq3Error::GapLimitReached => write!(
                f,
                "the account has handed out {PQ3_GAP_LIMIT} post-quantum transparent (tcpq) \
                 addresses after the last one that received funds, and none of them has \
                 received funds yet; a wallet restored from the seed would not find funds sent \
                 to a further address. Give out one of the addresses already handed out \
                 (listaddresses), or wait until one of them has received funds and the wallet \
                 has scanned that block, then retry"
            ),
        }
    }
}

impl std::error::Error for Pq3Error {}

impl From<Pq3Error> for SqliteClientError {
    fn from(e: Pq3Error) -> Self {
        SqliteClientError::TcashPq3(e)
    }
}

/// A PQ3 address the wallet generated for one of its accounts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pq3Address {
    account: AccountUuid,
    index: u32,
    alg: pq::Alg,
    key_hash: pq::KeyHash,
}

impl Pq3Address {
    /// The account the address belongs to.
    pub fn account(&self) -> AccountUuid {
        self.account
    }

    /// The hardened ZIP 32 address index the address's key is derived at.
    pub fn index(&self) -> u32 {
        self.index
    }

    /// The signature algorithm of the address's key.
    pub fn alg(&self) -> pq::Alg {
        self.alg
    }

    /// The key hash that PQ3 outputs to this address pay.
    pub fn key_hash(&self) -> &pq::KeyHash {
        &self.key_hash
    }

    /// The address, for encoding as `tcpq…`.
    pub fn to_address(&self) -> Address {
        Address::PqTransparent {
            alg: self.alg,
            key_hash: self.key_hash,
        }
    }
}

/// The seed derivation of an account: its internal id and ZIP 32 account index.
struct Derivation {
    account_id: i64,
    account_index: zip32::AccountId,
}

fn require_tcash<P: consensus::Parameters>(params: &P) -> Result<(), Pq3Error> {
    pq3_keys::coin_type(params.network_type())
        .map(|_| ())
        .ok_or(Pq3Error::NotTcash)
}

/// Looks up the account's seed derivation, checking `seed` against it when given.
fn account_derivation(
    conn: &rusqlite::Connection,
    account: AccountUuid,
    seed: Option<&SecretVec<u8>>,
) -> Result<Derivation, SqliteClientError> {
    let row = conn
        .query_row(
            "SELECT id, hd_seed_fingerprint, hd_account_index FROM accounts WHERE uuid = :uuid",
            named_params![":uuid": account.expose_uuid()],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, Option<[u8; 32]>>(1)?,
                    row.get::<_, Option<u32>>(2)?,
                ))
            },
        )
        .optional()?
        .ok_or(SqliteClientError::AccountUnknown)?;
    let (account_id, fingerprint, index) = row;
    let (Some(fingerprint), Some(index)) = (fingerprint, index) else {
        return Err(Pq3Error::AccountNotDerived.into());
    };
    if let Some(seed) = seed {
        let given = SeedFingerprint::from_seed(seed.expose_secret())
            .ok_or(Pq3Error::KeyDerivation(Pq3KeyError::InvalidInput))?;
        if given.to_bytes() != fingerprint {
            return Err(Pq3Error::SeedMismatch.into());
        }
    }
    let account_index = zip32::AccountId::try_from(index).map_err(|_| {
        SqliteClientError::CorruptedData(format!("invalid ZIP 32 account index {index}"))
    })?;
    Ok(Derivation {
        account_id,
        account_index,
    })
}

fn read_address(row: &rusqlite::Row<'_>) -> Result<Pq3Address, SqliteClientError> {
    let uuid: uuid::Uuid = row.get("account_uuid")?;
    let index: u32 = row.get("address_index")?;
    let alg: u8 = row.get("alg")?;
    let key_hash: [u8; pq::KEY_HASH_LEN] = row.get("key_hash")?;
    Ok(Pq3Address {
        account: AccountUuid::from_uuid(uuid),
        index,
        alg: pq::Alg::from_byte(alg).ok_or_else(|| {
            SqliteClientError::CorruptedData(format!("unknown PQ3 algorithm byte {alg}"))
        })?,
        key_hash: pq::KeyHash::from_bytes(key_hash),
    })
}

const SELECT_ADDRESSES: &str =
    "SELECT accounts.uuid AS account_uuid, a.address_index, a.alg, a.key_hash
     FROM tcash_pq3_addresses a
     JOIN accounts ON accounts.id = a.account_id";

pub(crate) fn get_addresses(
    conn: &rusqlite::Connection,
    account: AccountUuid,
) -> Result<Vec<Pq3Address>, SqliteClientError> {
    get_addresses_where(conn, account, None)
}

/// The account's handed-out or used PQ3 addresses (or, with `index`, the address at that
/// index whatever its state), by index.
fn get_addresses_where(
    conn: &rusqlite::Connection,
    account: AccountUuid,
    index: Option<u32>,
) -> Result<Vec<Pq3Address>, SqliteClientError> {
    let mut stmt = conn.prepare_cached(&format!(
        "{SELECT_ADDRESSES} WHERE accounts.uuid = :uuid
         AND (
            (:index IS NULL AND (a.exposed = 1 OR EXISTS (
                SELECT 1 FROM tcash_pq3_received_outputs o WHERE o.address_id = a.id
            )))
            OR a.address_index = :index
         )
         ORDER BY a.address_index"
    ))?;
    let mut rows = stmt.query(named_params![
        ":uuid": account.expose_uuid(),
        ":index": index,
    ])?;
    let mut result = vec![];
    while let Some(row) = rows.next()? {
        result.push(read_address(row)?);
    }
    Ok(result)
}

pub(crate) fn find_address(
    conn: &rusqlite::Connection,
    alg: pq::Alg,
    key_hash: &pq::KeyHash,
) -> Result<Option<Pq3Address>, SqliteClientError> {
    let mut stmt = conn.prepare_cached(&format!(
        "{SELECT_ADDRESSES} WHERE a.alg = :alg AND a.key_hash = :key_hash"
    ))?;
    let mut rows = stmt.query(named_params![
        ":alg": alg.to_byte(),
        ":key_hash": key_hash.as_bytes(),
    ])?;
    rows.next()?.map(read_address).transpose()
}

/// The number of PQ3 addresses the wallet keeps derived beyond the last one used or handed
/// out, per account, so that funds sent to them are found (for example after a seed restore).
/// The same default as the transparent gap limit for external addresses.
pub const PQ3_GAP_LIMIT: u32 = 20;

/// The highest address index of the account that was handed out or has received funds.
fn last_relevant_index(
    conn: &rusqlite::Connection,
    account_id: i64,
) -> Result<Option<u32>, SqliteClientError> {
    Ok(conn.query_row(
        "SELECT MAX(a.address_index) FROM tcash_pq3_addresses a
         WHERE a.account_id = :account_id AND a.address_index < :base
         AND (a.exposed = 1 OR EXISTS (
            SELECT 1 FROM tcash_pq3_received_outputs o WHERE o.address_id = a.id
         ))",
        named_params![":account_id": account_id, ":base": PQ3_EXPLICIT_INDEX_BASE],
        |row| row.get(0),
    )?)
}

/// The highest wallet-chosen address index of the account that has received funds in a mined
/// transaction on the wallet's chain: a seed restore finds only those (an unmined, expired or
/// reorganized-away payment is not on chain, and a truncation un-mines the transaction).
fn last_used_index(
    conn: &rusqlite::Connection,
    account_id: i64,
) -> Result<Option<u32>, SqliteClientError> {
    Ok(conn.query_row(
        "SELECT MAX(a.address_index) FROM tcash_pq3_addresses a
         WHERE a.account_id = :account_id AND a.address_index < :base
         AND EXISTS (
            SELECT 1 FROM tcash_pq3_received_outputs o
            JOIN transactions t ON t.id_tx = o.transaction_id
            WHERE o.address_id = a.id AND t.mined_height IS NOT NULL
         )",
        named_params![":account_id": account_id, ":base": PQ3_EXPLICIT_INDEX_BASE],
        |row| row.get(0),
    )?)
}

/// The highest address index whose funds a wallet restored from the seed is sure to find, given
/// the highest index that has received funds: [`PQ3_GAP_LIMIT`] beyond it. Addresses are handed
/// out up to this index only (audit FC-06).
fn restorable_index(last_used: Option<u32>) -> u32 {
    last_used
        .map_or(PQ3_GAP_LIMIT - 1, |i| i.saturating_add(PQ3_GAP_LIMIT))
        .min(MAX_SEQUENTIAL_INDEX)
}

/// Queues the account's blocks, from its birthday to the chain tip, for scanning again, so that
/// PQ3 addresses just added to those watched are looked for in blocks already scanned.
fn queue_gap_rescan(
    conn: &rusqlite::Transaction<'_>,
    account_id: i64,
) -> Result<(), SqliteClientError> {
    let birthday: u32 = conn.query_row(
        "SELECT birthday_height FROM accounts WHERE id = :account_id",
        named_params![":account_id": account_id],
        |row| row.get(0),
    )?;
    if let Some(tip) = wallet::chain_tip_height(conn)? {
        wallet::scanning::queue_rescan(conn, BlockHeight::from(birthday)..tip + 1)?;
    }
    Ok(())
}

/// Inserts the PQ3 address of `index` (derived from `seed`), handed out or not.
fn insert_address<P: consensus::Parameters>(
    conn: &rusqlite::Connection,
    params: &P,
    account: AccountUuid,
    derivation: &Derivation,
    seed: &SecretVec<u8>,
    index: u32,
    exposed: bool,
) -> Result<Pq3Address, SqliteClientError> {
    if index > MAX_ADDRESS_INDEX {
        return Err(Pq3Error::AddressIndicesExhausted.into());
    }
    let key = pq3_keys::derive_signing_key(
        params,
        seed.expose_secret(),
        derivation.account_index,
        index,
    )
    .map_err(Pq3Error::KeyDerivation)?;
    let address = Pq3Address {
        account,
        index,
        alg: key.alg(),
        key_hash: key.key_hash(),
    };
    conn.execute(
        "INSERT INTO tcash_pq3_addresses (account_id, address_index, alg, key_hash, exposed)
         VALUES (:account_id, :address_index, :alg, :key_hash, :exposed)",
        named_params![
            ":account_id": derivation.account_id,
            ":address_index": address.index,
            ":alg": address.alg.to_byte(),
            ":key_hash": address.key_hash.as_bytes(),
            ":exposed": exposed,
        ],
    )?;
    Ok(address)
}

/// Derives and records (not handed out) the account's PQ3 addresses up to [`PQ3_GAP_LIMIT`]
/// beyond the last one used or handed out. Idempotent; returns how many were added.
///
/// Audit FC-06: when an added address is within [`PQ3_GAP_LIMIT`] of the last one that received
/// funds, another wallet with the same seed may have handed it out and it may have been paid in
/// a block already scanned, so the account's blocks are queued for scanning again. Addresses
/// added only because this wallet handed out others cannot have been handed out elsewhere (the
/// gap limit holds there too), so they need no rescan.
fn reserve_gap<P: consensus::Parameters>(
    conn: &rusqlite::Transaction<'_>,
    params: &P,
    account: AccountUuid,
    seed: &SecretVec<u8>,
) -> Result<u32, SqliteClientError> {
    require_tcash(params)?;
    let derivation = account_derivation(conn, account, Some(seed))?;
    let last = last_relevant_index(conn, derivation.account_id)?;
    let target = last
        .map_or(PQ3_GAP_LIMIT - 1, |i| i.saturating_add(PQ3_GAP_LIMIT))
        .min(MAX_SEQUENTIAL_INDEX);
    let max: Option<u32> = conn.query_row(
        "SELECT MAX(address_index) FROM tcash_pq3_addresses
         WHERE account_id = :account_id AND address_index < :base",
        named_params![
            ":account_id": derivation.account_id,
            ":base": PQ3_EXPLICIT_INDEX_BASE
        ],
        |row| row.get(0),
    )?;
    let mut added = 0;
    for index in max.map_or(0, |m| m + 1)..=target {
        insert_address(conn, params, account, &derivation, seed, index, false)?;
        added += 1;
    }
    let restorable = restorable_index(last_used_index(conn, derivation.account_id)?);
    if added > 0 && max.is_none_or(|m| m < restorable) {
        queue_gap_rescan(conn, derivation.account_id)?;
    }
    Ok(added)
}

/// Hands out the account's next PQ3 address: the lowest one derived ahead of use (beyond every
/// address used or handed out), or a newly derived one; then tops up the gap. Refuses an address
/// beyond [`restorable_index`] ([`Pq3Error::GapLimitReached`]).
fn generate_address<P: consensus::Parameters>(
    conn: &rusqlite::Transaction<'_>,
    params: &P,
    account: AccountUuid,
    seed: &SecretVec<u8>,
) -> Result<Pq3Address, SqliteClientError> {
    require_tcash(params)?;
    let derivation = account_derivation(conn, account, Some(seed))?;
    let last = last_relevant_index(conn, derivation.account_id)?;
    let reserved: Option<u32> = conn.query_row(
        "SELECT MIN(address_index) FROM tcash_pq3_addresses
         WHERE account_id = :account_id AND exposed = 0 AND address_index > :last
         AND address_index < :base",
        named_params![
            ":account_id": derivation.account_id,
            ":last": last.map_or(-1, i64::from),
            ":base": PQ3_EXPLICIT_INDEX_BASE,
        ],
        |row| row.get(0),
    )?;
    let next = match reserved {
        Some(index) => index,
        None => conn.query_row(
            "SELECT COALESCE(MAX(address_index) + 1, 0) FROM tcash_pq3_addresses
             WHERE account_id = :account_id AND address_index < :base",
            named_params![
                ":account_id": derivation.account_id,
                ":base": PQ3_EXPLICIT_INDEX_BASE
            ],
            |row| row.get(0),
        )?,
    };
    if next > restorable_index(last_used_index(conn, derivation.account_id)?) {
        return Err(Pq3Error::GapLimitReached.into());
    }
    let address = match reserved {
        Some(index) => {
            conn.execute(
                "UPDATE tcash_pq3_addresses SET exposed = 1
                 WHERE account_id = :account_id AND address_index = :index",
                named_params![":account_id": derivation.account_id, ":index": index],
            )?;
            get_addresses_where(conn, account, Some(index))?
                .pop()
                .ok_or_else(|| SqliteClientError::CorruptedData("PQ3 address vanished".into()))?
        }
        None => insert_address(conn, params, account, &derivation, seed, next, true)?,
    };
    reserve_gap(conn, params, account, seed)?;
    Ok(address)
}

/// The account's PQ3 address for the explicit diversifier index `diversifier_index`
/// ([`Pq3ReceiverChoice::AtDiversifierIndex`]), derived and recorded as handed out if it is not
/// recorded yet. Not subject to the gap limit, and queues no rescan.
fn explicit_address<P: consensus::Parameters>(
    conn: &rusqlite::Transaction<'_>,
    params: &P,
    account: AccountUuid,
    seed: &SecretVec<u8>,
    diversifier_index: zip32::DiversifierIndex,
) -> Result<Pq3Address, SqliteClientError> {
    require_tcash(params)?;
    let derivation = account_derivation(conn, account, Some(seed))?;
    let index = u32::try_from(u128::from(diversifier_index))
        .ok()
        .filter(|d| *d < PQ3_EXPLICIT_INDEX_BASE)
        .ok_or(Pq3Error::DiversifierIndexOutOfRange)?
        + PQ3_EXPLICIT_INDEX_BASE;
    match get_addresses_where(conn, account, Some(index))?.pop() {
        Some(address) => {
            conn.execute(
                "UPDATE tcash_pq3_addresses SET exposed = 1
                 WHERE account_id = :account_id AND address_index = :index",
                named_params![":account_id": derivation.account_id, ":index": index],
            )?;
            Ok(address)
        }
        // No rescan: in normal operation a newly derived receiver has not been handed out
        // before. After a seed restore, the caller re-derives its indices and then requests one
        // rescan (Zallet: `repair rescan`).
        None => insert_address(conn, params, account, &derivation, seed, index, true),
    }
}

/// Re-derives the signing key of a wallet PQ3 address from `seed`, checking that it matches.
pub(crate) fn signing_key<P: consensus::Parameters>(
    conn: &rusqlite::Connection,
    params: &P,
    address: &Pq3Address,
    seed: &SecretVec<u8>,
) -> Result<pq::SigningKey, SqliteClientError> {
    require_tcash(params)?;
    let derivation = account_derivation(conn, address.account, Some(seed))?;
    let key = pq3_keys::derive_signing_key(
        params,
        seed.expose_secret(),
        derivation.account_index,
        address.index,
    )
    .map_err(Pq3Error::KeyDerivation)?;
    if key.alg() != address.alg || key.key_hash() != address.key_hash {
        return Err(Pq3Error::DerivationMismatch.into());
    }
    Ok(key)
}

/// Whether a PQ3 output was created by a coinbase transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pq3OutputOrigin {
    /// Paid by a coinbase transaction: spendable only after [`COINBASE_MATURITY_BLOCKS`] blocks, and only
    /// into a shielded pool (PLAN P6).
    Coinbase,
    /// Paid by an ordinary transaction.
    Regular,
}

/// An unspent PQ3 output paid to one of the wallet's PQ3 addresses.
#[derive(Clone, Debug)]
pub struct Pq3Output {
    outpoint: OutPoint,
    txout: pq::TxOut,
    address: Pq3Address,
    mined_height: Option<BlockHeight>,
    origin: Pq3OutputOrigin,
}

/// The spendability of a [`Pq3Output`] at a target height.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pq3Spendability {
    /// Spendable with the confirmations required.
    Spendable,
    /// Mined, but with fewer confirmations than required, or unmined (and unexpired).
    Pending,
    /// A mined coinbase output that has not reached [`COINBASE_MATURITY_BLOCKS`].
    ImmatureCoinbase,
}

impl Pq3Output {
    /// The outpoint of the output (its index counts the transaction's legacy outputs first).
    pub fn outpoint(&self) -> &OutPoint {
        &self.outpoint
    }

    /// The output's value, algorithm and key hash.
    pub fn txout(&self) -> &pq::TxOut {
        &self.txout
    }

    /// The value of the output.
    pub fn value(&self) -> Zatoshis {
        self.txout.value()
    }

    /// The wallet address the output pays.
    pub fn address(&self) -> &Pq3Address {
        &self.address
    }

    /// The height at which the output's transaction was mined, if it is mined in the wallet's
    /// view of the main chain.
    pub fn mined_height(&self) -> Option<BlockHeight> {
        self.mined_height
    }

    /// Whether the output was paid by a coinbase transaction.
    pub fn origin(&self) -> Pq3OutputOrigin {
        self.origin
    }

    /// The number of confirmations the output has for a transaction mined at `target_height`
    /// (0 if unmined).
    pub fn confirmations(&self, target_height: BlockHeight) -> u32 {
        self.mined_height
            .map_or(0, |h| u32::from(target_height).saturating_sub(u32::from(h)))
    }

    /// The spendability of the output by a transaction mined at `target_height` that requires
    /// `min_confirmations` confirmations (at least 1 is always required).
    pub fn spendability(
        &self,
        target_height: BlockHeight,
        min_confirmations: u32,
    ) -> Pq3Spendability {
        let confirmations = self.confirmations(target_height);
        match self.origin {
            Pq3OutputOrigin::Coinbase if self.mined_height.is_some() => {
                if confirmations >= COINBASE_MATURITY_BLOCKS.max(min_confirmations) {
                    Pq3Spendability::Spendable
                } else if confirmations >= COINBASE_MATURITY_BLOCKS {
                    Pq3Spendability::Pending
                } else {
                    Pq3Spendability::ImmatureCoinbase
                }
            }
            _ if self.mined_height.is_some() && confirmations >= min_confirmations.max(1) => {
                Pq3Spendability::Spendable
            }
            _ => Pq3Spendability::Pending,
        }
    }
}

/// The PQ3 balance of an account at a target height.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pq3Balance {
    spendable: Zatoshis,
    pending: Zatoshis,
    immature_coinbase: Zatoshis,
}

impl Pq3Balance {
    /// Constructs a balance from its parts.
    pub fn from_parts(spendable: Zatoshis, pending: Zatoshis, immature_coinbase: Zatoshis) -> Self {
        Pq3Balance {
            spendable,
            pending,
            immature_coinbase,
        }
    }

    /// Sums `outputs` by their spendability at `target_height` with `min_confirmations`.
    pub fn from_outputs<'a>(
        outputs: impl IntoIterator<Item = &'a Pq3Output>,
        target_height: BlockHeight,
        min_confirmations: u32,
    ) -> Result<Self, BalanceError> {
        let mut balance = Pq3Balance {
            spendable: Zatoshis::ZERO,
            pending: Zatoshis::ZERO,
            immature_coinbase: Zatoshis::ZERO,
        };
        for output in outputs {
            let slot = match output.spendability(target_height, min_confirmations) {
                Pq3Spendability::Spendable => &mut balance.spendable,
                Pq3Spendability::Pending => &mut balance.pending,
                Pq3Spendability::ImmatureCoinbase => &mut balance.immature_coinbase,
            };
            *slot = (*slot + output.value()).ok_or(BalanceError::Overflow)?;
        }
        Ok(balance)
    }

    /// Value spendable now.
    pub fn spendable(&self) -> Zatoshis {
        self.spendable
    }

    /// Value awaiting confirmations (including unmined, unexpired outputs).
    pub fn pending(&self) -> Zatoshis {
        self.pending
    }

    /// Value of mined coinbase outputs that have not yet matured.
    pub fn immature_coinbase(&self) -> Zatoshis {
        self.immature_coinbase
    }

    /// The sum of every category.
    pub fn total(&self) -> Result<Zatoshis, BalanceError> {
        (self.spendable + self.pending + self.immature_coinbase).ok_or(BalanceError::Overflow)
    }
}

/// Records the PQ3 outputs of `tx` that pay the wallet's PQ3 addresses, and its PQ3 inputs that
/// spend the wallet's PQ3 outputs, storing the transaction if either exists. Idempotent.
///
/// Writes: the transaction row (and its mined status), one row per wallet output and spend, and
/// the fee; the caller must run this inside the transaction that stores the rest of `tx`.
pub(crate) fn store_tx<P: consensus::Parameters>(
    conn: &rusqlite::Transaction,
    params: &P,
    #[cfg(feature = "transparent-inputs")] gap_limits: &GapLimits,
    tx: &Transaction,
    mined_height: Option<BlockHeight>,
) -> Result<(), SqliteClientError> {
    let Some(bundle) = tx.pq_bundle() else {
        return Ok(());
    };
    // PQ3 outputs are numbered after the legacy transparent outputs (PLAN-PQ3-SPEC §2.3).
    let legacy_outputs = tx.transparent_bundle().map_or(0, |b| b.vout.len());
    let origin = if tx.transparent_bundle().is_some_and(|b| b.is_coinbase()) {
        Pq3OutputOrigin::Coinbase
    } else {
        Pq3OutputOrigin::Regular
    };

    let mut received = vec![];
    for (i, txout) in bundle.vout().iter().enumerate() {
        if let Some(address_id) = address_id(conn, txout.alg(), txout.key_hash())? {
            let index = u32::try_from(legacy_outputs + i)
                .map_err(|_| SqliteClientError::CorruptedData("output index overflow".into()))?;
            received.push((index, address_id, txout.value()));
        }
    }
    let mut spent = vec![];
    let mut unknown = vec![];
    for txin in bundle.vin() {
        match output_id(conn, txin.prevout())? {
            Some(output_id) => spent.push(output_id),
            None => unknown.push(txin.prevout()),
        }
    }
    // TCASH (WR2-15): a spend of an output the wallet does not hold (yet) is kept while an
    // earlier block is unscanned, to be applied if the output turns out to be the wallet's.
    if let Some(height) = mined_height {
        record_pending_spends(conn, tx.txid(), height, &unknown)?;
    }
    if received.is_empty() && spent.is_empty() {
        return Ok(());
    }

    let chain_tip = wallet::chain_tip_height(conn)?.ok_or(SqliteClientError::ChainHeightUnknown)?;
    let observed_height = mined_height.unwrap_or(chain_tip + 1);
    let tx_ref = wallet::put_tx_data(conn, tx, None, None, None, observed_height)?;
    if let Some(height) = mined_height {
        wallet::set_transaction_status(
            conn,
            params,
            #[cfg(feature = "transparent-inputs")]
            gap_limits,
            tx.txid(),
            TransactionStatus::Mined(height),
        )?;
    }

    for &(index, address_id, value) in &received {
        conn.execute(
            "INSERT INTO tcash_pq3_received_outputs
                (transaction_id, output_index, address_id, value_zat, is_coinbase)
             VALUES (:tx, :index, :address_id, :value, :coinbase)
             ON CONFLICT (transaction_id, output_index) DO NOTHING",
            named_params![
                ":tx": tx_ref.0,
                ":index": index,
                ":address_id": address_id,
                ":value": u64::from(value),
                ":coinbase": origin == Pq3OutputOrigin::Coinbase,
            ],
        )?;
    }
    for output_id in spent {
        conn.execute(
            "INSERT INTO tcash_pq3_received_output_spends (output_id, transaction_id)
             VALUES (:output_id, :tx)
             ON CONFLICT (output_id, transaction_id) DO NOTHING",
            named_params![":output_id": output_id, ":tx": tx_ref.0],
        )?;
    }
    // TCASH (WR2-15): spends of the outputs just received that were scanned before them.
    for (index, _, _) in &received {
        apply_pending_spends(
            conn,
            params,
            #[cfg(feature = "transparent-inputs")]
            gap_limits,
            &OutPoint::new(*tx.txid().as_ref(), *index),
        )?;
    }

    // The fee is known when every input's value is: a transaction whose inputs are all the
    // wallet's PQ3 outputs (the transactions this wallet builds from PQ3 funds).
    let only_pq3_inputs = tx.transparent_bundle().is_none_or(|b| b.vin.is_empty());
    if only_pq3_inputs && !bundle.vin().is_empty() {
        let fee = tx.fee_paid(|outpoint| -> Result<Option<Zatoshis>, SqliteClientError> {
            output_value(conn, outpoint)
        })?;
        if let Some(fee) = fee {
            conn.execute(
                "UPDATE transactions SET fee = :fee WHERE id_tx = :tx AND fee IS NULL",
                named_params![":fee": u64::from(fee), ":tx": tx_ref.0],
            )?;
        }
    }
    Ok(())
}

/// TCASH (WR2-15): records that the transaction `spending_txid`, mined at `height`, spends the
/// PQ3 outputs `prevouts` that the wallet does not hold, unless every block below `height` is
/// already scanned (then none of them can be the wallet's). Also drops the spends kept for blocks
/// that are now preceded only by scanned blocks.
fn record_pending_spends(
    conn: &rusqlite::Connection,
    spending_txid: zcash_protocol::TxId,
    height: BlockHeight,
    prevouts: &[&OutPoint],
) -> Result<(), SqliteClientError> {
    let fully_scanned = wallet::fully_scanned_height(conn)?;
    if let Some(fully_scanned) = fully_scanned {
        conn.execute(
            "DELETE FROM tcash_pq3_pending_spends WHERE mined_height <= :height",
            named_params![":height": u32::from(fully_scanned) + 1],
        )?;
    }
    if prevouts.is_empty() || fully_scanned.is_some_and(|f| f + 1 >= height) {
        return Ok(());
    }
    let mut insert = conn.prepare_cached(
        "INSERT INTO tcash_pq3_pending_spends
            (prevout_txid, prevout_index, spending_txid, mined_height)
         VALUES (:prevout_txid, :prevout_index, :spending_txid, :height)
         ON CONFLICT (prevout_txid, prevout_index, spending_txid)
         DO UPDATE SET mined_height = :height",
    )?;
    for prevout in prevouts {
        insert.execute(named_params![
            ":prevout_txid": prevout.hash(),
            ":prevout_index": prevout.n(),
            ":spending_txid": spending_txid.as_ref(),
            ":height": u32::from(height),
        ])?;
    }
    Ok(())
}

/// TCASH (WR2-15): applies the spends of the wallet's PQ3 output `outpoint` that were scanned
/// before it ([`record_pending_spends`]). A spending transaction the wallet has not stored is
/// recorded by its txid, as mined at its height, and queued for retrieval, so that the wallet
/// stores it in full (its other outputs, and the account that funded it) once fetched; one the
/// wallet has stored is queued too, to be stored again now that its funding account is known.
fn apply_pending_spends<P: consensus::Parameters>(
    conn: &rusqlite::Transaction,
    params: &P,
    #[cfg(feature = "transparent-inputs")] gap_limits: &GapLimits,
    outpoint: &OutPoint,
) -> Result<(), SqliteClientError> {
    let pending = conn
        .prepare_cached(
            "SELECT spending_txid, mined_height FROM tcash_pq3_pending_spends
             WHERE prevout_txid = :txid AND prevout_index = :index",
        )?
        .query_map(
            named_params![":txid": outpoint.hash(), ":index": outpoint.n()],
            |row| Ok((row.get::<_, [u8; 32]>(0)?, row.get::<_, u32>(1)?)),
        )?
        .collect::<Result<Vec<_>, _>>()?;
    if pending.is_empty() {
        return Ok(());
    }
    let output_id = output_id(conn, outpoint)?
        .ok_or_else(|| SqliteClientError::CorruptedData("a received PQ3 output vanished".into()))?;
    for (spending_txid, height) in pending {
        let spending_txid = zcash_protocol::TxId::from_bytes(spending_txid);
        let height = BlockHeight::from_u32(height);
        let stored: Option<i64> = conn
            .query_row(
                "SELECT id_tx FROM transactions WHERE txid = :txid",
                named_params![":txid": spending_txid.as_ref()],
                |row| row.get(0),
            )
            .optional()?;
        let tx_ref = match stored {
            Some(id) => id,
            None => {
                let id = conn.query_row(
                    "INSERT INTO transactions (txid, min_observed_height)
                     VALUES (:txid, :height)
                     RETURNING id_tx",
                    named_params![
                        ":txid": spending_txid.as_ref(),
                        ":height": u32::from(height),
                    ],
                    |row| row.get(0),
                )?;
                wallet::set_transaction_status(
                    conn,
                    params,
                    #[cfg(feature = "transparent-inputs")]
                    gap_limits,
                    spending_txid,
                    TransactionStatus::Mined(height),
                )?;
                id
            }
        };
        conn.execute(
            "INSERT INTO tcash_pq3_received_output_spends (output_id, transaction_id)
             VALUES (:output_id, :tx)
             ON CONFLICT (output_id, transaction_id) DO NOTHING",
            named_params![":output_id": output_id, ":tx": tx_ref],
        )?;
        wallet::queue_tx_enhancement(conn, spending_txid)?;
    }
    conn.execute(
        "DELETE FROM tcash_pq3_pending_spends
         WHERE prevout_txid = :txid AND prevout_index = :index",
        named_params![":txid": outpoint.hash(), ":index": outpoint.n()],
    )?;
    Ok(())
}

fn address_id(
    conn: &rusqlite::Connection,
    alg: pq::Alg,
    key_hash: &pq::KeyHash,
) -> Result<Option<i64>, SqliteClientError> {
    Ok(conn
        .query_row(
            "SELECT id FROM tcash_pq3_addresses WHERE alg = :alg AND key_hash = :key_hash",
            named_params![":alg": alg.to_byte(), ":key_hash": key_hash.as_bytes()],
            |row| row.get(0),
        )
        .optional()?)
}

/// TCASH (WR2-12): the PQ3 address and the first encoding recorded for the unified address
/// handed out for the wallet address `wallet_address`, if any.
fn unified_address_handed_out(
    conn: &rusqlite::Connection,
    wallet_address: &str,
) -> Result<Option<(Pq3Address, String)>, SqliteClientError> {
    let mut stmt = conn.prepare_cached(
        "SELECT accounts.uuid AS account_uuid, a.address_index, a.alg, a.key_hash, u.encoding
         FROM tcash_pq3_unified_addresses u
         JOIN tcash_pq3_addresses a ON a.id = u.pq3_address_id
         JOIN accounts ON accounts.id = a.account_id
         WHERE u.address = :address
         ORDER BY u.id LIMIT 1",
    )?;
    let mut rows = stmt.query(named_params![":address": wallet_address])?;
    rows.next()?
        .map(|row| Ok((read_address(row)?, row.get::<_, String>("encoding")?)))
        .transpose()
}

/// TCASH (PLAN P49 (2)): the PQ3 receiver of the default unified address most recently handed
/// out for `account` at a wallet-chosen index ([`Pq3ReceiverChoice::SharedDefault`]), if that
/// PQ3 address has received nothing.
fn unused_unified_receiver(
    conn: &rusqlite::Connection,
    account: AccountUuid,
) -> Result<Option<Pq3Address>, SqliteClientError> {
    let mut stmt = conn.prepare_cached(
        "SELECT accounts.uuid AS account_uuid, a.address_index, a.alg, a.key_hash
         FROM tcash_pq3_unified_addresses u
         JOIN tcash_pq3_addresses a ON a.id = u.pq3_address_id
         JOIN accounts ON accounts.id = a.account_id
         WHERE accounts.uuid = :account
         AND NOT EXISTS (
            SELECT 1 FROM tcash_pq3_received_outputs o WHERE o.address_id = a.id
         )
         AND u.id = (
            SELECT MAX(u2.id) FROM tcash_pq3_unified_addresses u2
            JOIN tcash_pq3_addresses a2 ON a2.id = u2.pq3_address_id
            WHERE a2.account_id = accounts.id AND u2.shareable = 1
         )",
    )?;
    let mut rows = stmt.query(named_params![":account": account.expose_uuid()])?;
    rows.next()?.map(read_address).transpose()
}

/// The PQ3 outputs of a transaction, taken before it is stored, to record those that pay no
/// address of this wallet as sent by the account that funded it (WR2-2).
pub(crate) struct SentPq3Outputs {
    txid: zcash_protocol::TxId,
    /// Each output with its index in the transaction's single output index space (legacy
    /// transparent outputs first, then PQ3 outputs).
    outputs: Vec<(usize, pq::TxOut)>,
}

impl SentPq3Outputs {
    pub(crate) fn of(tx: &Transaction) -> Self {
        let legacy_outputs = tx.transparent_bundle().map_or(0, |b| b.vout.len());
        Self {
            txid: tx.txid(),
            outputs: tx
                .pq_bundle()
                .into_iter()
                .flat_map(|bundle| bundle.vout().iter().cloned().enumerate())
                .map(|(i, txout)| (legacy_outputs + i, txout))
                .collect(),
        }
    }

    /// Records the outputs that pay no address of this wallet as sent by `funding`: in the
    /// transparent pool, to their `tcpq` address, as the wallet records the PQ3 payments of the
    /// transactions it builds through a proposal. Outputs to the wallet's own PQ3 addresses are
    /// recorded as received by [`store_tx`] instead. Does nothing if the transaction was not
    /// stored.
    pub(crate) fn store<P: consensus::Parameters>(
        &self,
        conn: &rusqlite::Transaction,
        params: &P,
        funding: AccountUuid,
    ) -> Result<(), SqliteClientError> {
        let Some(tx_ref) = conn
            .query_row(
                "SELECT id_tx FROM transactions WHERE txid = :txid",
                named_params![":txid": self.txid.as_ref()],
                |row| row.get::<_, i64>(0),
            )
            .optional()?
        else {
            return Ok(());
        };
        for (index, txout) in &self.outputs {
            if address_id(conn, txout.alg(), txout.key_hash())?.is_some() {
                continue;
            }
            let recipient = zcash_client_backend::wallet::Recipient::External {
                recipient_address: Address::PqTransparent {
                    alg: txout.alg(),
                    key_hash: *txout.key_hash(),
                }
                .to_zcash_address(params),
                output_pool: zcash_protocol::PoolType::TRANSPARENT,
            };
            wallet::put_sent_output(
                conn,
                params,
                funding,
                crate::TxRef(tx_ref),
                *index,
                &recipient,
                txout.value(),
                None,
            )?;
        }
        Ok(())
    }
}

/// The accounts that received the PQ3 outputs `spent` (WR2-2): an account that spends its PQ3
/// outputs in a transaction funded it, so the wallet records the transaction's outputs as sent
/// by that account, as for its other pools.
pub(crate) fn detect_spending_accounts<'a>(
    conn: &rusqlite::Connection,
    spent: impl Iterator<Item = &'a OutPoint>,
) -> Result<std::collections::HashSet<AccountUuid>, SqliteClientError> {
    let mut account_q = conn.prepare_cached(
        "SELECT accounts.uuid
         FROM tcash_pq3_received_outputs o
         JOIN tcash_pq3_addresses a ON a.id = o.address_id
         JOIN accounts ON accounts.id = a.account_id
         JOIN transactions t ON t.id_tx = o.transaction_id
         WHERE t.txid = :txid AND o.output_index = :index",
    )?;
    let mut accounts = std::collections::HashSet::new();
    for prevout in spent {
        let mut rows = account_q.query_and_then(
            named_params![":txid": prevout.hash(), ":index": prevout.n()],
            |row| row.get(0).map(AccountUuid),
        )?;
        if let Some(account) = rows.next() {
            accounts.insert(account?);
        }
    }
    Ok(accounts)
}

fn output_id(
    conn: &rusqlite::Connection,
    outpoint: &OutPoint,
) -> Result<Option<i64>, SqliteClientError> {
    Ok(conn
        .query_row(
            "SELECT o.id FROM tcash_pq3_received_outputs o
             JOIN transactions t ON t.id_tx = o.transaction_id
             WHERE t.txid = :txid AND o.output_index = :index",
            named_params![":txid": outpoint.hash(), ":index": outpoint.n()],
            |row| row.get(0),
        )
        .optional()?)
}

fn output_value(
    conn: &rusqlite::Connection,
    outpoint: &OutPoint,
) -> Result<Option<Zatoshis>, SqliteClientError> {
    conn.query_row(
        "SELECT o.value_zat FROM tcash_pq3_received_outputs o
         JOIN transactions t ON t.id_tx = o.transaction_id
         WHERE t.txid = :txid AND o.output_index = :index",
        named_params![":txid": outpoint.hash(), ":index": outpoint.n()],
        |row| row.get::<_, u64>(0),
    )
    .optional()?
    .map(|v| {
        Zatoshis::from_u64(v)
            .map_err(|_| SqliteClientError::CorruptedData(format!("invalid PQ3 value {v}")))
    })
    .transpose()
}

/// The wallet's unspent PQ3 outputs of `account` (optionally of one address) that a transaction
/// mined at `target_height` could still see: mined outputs, and unmined ones whose transaction
/// has not expired. An output counts as spent while a spending transaction is mined or
/// unexpired.
pub(crate) fn get_unspent_outputs(
    conn: &rusqlite::Connection,
    account: AccountUuid,
    address: Option<&Pq3Address>,
    target_height: BlockHeight,
) -> Result<Vec<Pq3Output>, SqliteClientError> {
    let mut stmt = conn.prepare_cached(
        "SELECT t.txid, o.output_index, o.value_zat, o.is_coinbase, t.mined_height,
                accounts.uuid AS account_uuid, a.address_index, a.alg, a.key_hash
         FROM tcash_pq3_received_outputs o
         JOIN transactions t ON t.id_tx = o.transaction_id
         JOIN tcash_pq3_addresses a ON a.id = o.address_id
         JOIN accounts ON accounts.id = a.account_id
         WHERE accounts.uuid = :account
         AND (:key_hash IS NULL OR (a.alg = :alg AND a.key_hash = :key_hash))
         AND (
            t.mined_height IS NOT NULL
            OR (o.is_coinbase = 0 AND (t.expiry_height = 0 OR t.expiry_height >= :target_height))
         )
         AND NOT EXISTS (
            SELECT 1 FROM tcash_pq3_received_output_spends s
            JOIN transactions st ON st.id_tx = s.transaction_id
            WHERE s.output_id = o.id
            AND (
                st.mined_height IS NOT NULL
                OR st.expiry_height IS NULL
                OR st.expiry_height = 0
                OR st.expiry_height >= :target_height
            )
         )
         ORDER BY t.mined_height IS NULL, t.mined_height, t.txid, o.output_index",
    )?;
    let mut rows = stmt.query(named_params![
        ":account": account.expose_uuid(),
        ":alg": address.map(|a| a.alg().to_byte()),
        ":key_hash": address.map(|a| a.key_hash().as_bytes().to_vec()),
        ":target_height": u32::from(target_height),
    ])?;
    let mut result = vec![];
    while let Some(row) = rows.next()? {
        let txid: [u8; 32] = row.get("txid")?;
        let index: u32 = row.get("output_index")?;
        let value: u64 = row.get("value_zat")?;
        let coinbase: bool = row.get("is_coinbase")?;
        let mined_height: Option<u32> = row.get("mined_height")?;
        let address = read_address(row)?;
        let value = Zatoshis::from_u64(value)
            .map_err(|_| SqliteClientError::CorruptedData(format!("invalid PQ3 value {value}")))?;
        result.push(Pq3Output {
            outpoint: OutPoint::new(txid, index),
            txout: pq::TxOut::new(value, address.alg(), *address.key_hash()),
            address,
            mined_height: mined_height.map(BlockHeight::from),
            origin: if coinbase {
                Pq3OutputOrigin::Coinbase
            } else {
                Pq3OutputOrigin::Regular
            },
        });
    }
    Ok(result)
}

/// TCASH (PLAN P42): whether a shielded note received in a coinbase transaction mined at
/// `mined_height` is too young for a transaction mined at `target_height` to spend: the wallet
/// requires [`COINBASE_MATURITY_BLOCKS`] confirmations, as consensus does for transparent
/// coinbase. Wallet policy, not consensus. Zcash networks have no such rule (ZIP 213), so this
/// is always `false` there.
pub(crate) fn coinbase_note_is_immature<P: consensus::Parameters>(
    params: &P,
    from_coinbase: bool,
    mined_height: Option<BlockHeight>,
    target_height: BlockHeight,
) -> bool {
    match params.network_type() {
        consensus::NetworkType::TcashMain
        | consensus::NetworkType::TcashTest
        | consensus::NetworkType::TcashRegtest => {
            from_coinbase
                && mined_height.is_none_or(|h| {
                    u32::from(target_height).saturating_sub(u32::from(h)) < COINBASE_MATURITY_BLOCKS
                })
        }
        consensus::NetworkType::Main
        | consensus::NetworkType::Test
        | consensus::NetworkType::Regtest => false,
    }
}

/// TCASH (PLAN P42, audit FC-08): the SQL form of [`coinbase_note_is_immature`] negated: a
/// condition that holds for a note received in transaction `tx` (an alias of `transactions`)
/// unless it is a coinbase note too young for a transaction mined at `:target_height` to spend.
///
/// Note selection by value puts it in the query, so that the running sum over the candidate
/// notes never counts a note that is then dropped as immature. Zcash networks have no such
/// rule: the condition is always true there.
pub(crate) fn coinbase_mature_sql_condition<P: consensus::Parameters>(
    params: &P,
    tx: &str,
) -> String {
    match params.network_type() {
        consensus::NetworkType::TcashMain
        | consensus::NetworkType::TcashTest
        | consensus::NetworkType::TcashRegtest => format!(
            "NOT (IFNULL({tx}.tx_index = 0, 0) AND ({tx}.block IS NULL
                  OR :target_height - {tx}.block < {COINBASE_MATURITY_BLOCKS}))"
        ),
        consensus::NetworkType::Main
        | consensus::NetworkType::Test
        | consensus::NetworkType::Regtest => "1".to_string(),
    }
}

impl<C: Borrow<rusqlite::Connection>, P: consensus::Parameters, CL, R> WalletDb<C, P, CL, R> {
    /// The seed-derived accounts whose watched PQ3 addresses do not reach [`PQ3_GAP_LIMIT`]
    /// beyond the last one used or handed out, so that [`Self::tcash_pq3_reserve_gap`] (which
    /// needs the account's seed) would add addresses: typically after a payment to an address
    /// near the end of the range was stored. Empty on a Zcash network.
    pub fn tcash_pq3_accounts_short_of_gap(&self) -> Result<Vec<AccountUuid>, SqliteClientError> {
        if require_tcash(&self.params).is_err() {
            return Ok(vec![]);
        }
        let conn = self.conn.borrow();
        let mut stmt = conn.prepare_cached(
            "SELECT id, uuid FROM accounts
             WHERE hd_seed_fingerprint IS NOT NULL AND hd_account_index IS NOT NULL",
        )?;
        let accounts = stmt
            .query_map([], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, uuid::Uuid>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let mut short = vec![];
        for (account_id, uuid) in accounts {
            let target = last_relevant_index(conn, account_id)?
                .map_or(PQ3_GAP_LIMIT - 1, |i| i.saturating_add(PQ3_GAP_LIMIT))
                .min(MAX_SEQUENTIAL_INDEX);
            let max: Option<u32> = conn.query_row(
                "SELECT MAX(address_index) FROM tcash_pq3_addresses
                 WHERE account_id = :account_id AND address_index < :base",
                named_params![":account_id": account_id, ":base": PQ3_EXPLICIT_INDEX_BASE],
                |row| row.get(0),
            )?;
            if max.is_none_or(|m| m < target) {
                short.push(AccountUuid::from_uuid(uuid));
            }
        }
        Ok(short)
    }

    /// Returns the PQ3 addresses the wallet has generated for `account`, by address index.
    pub fn tcash_pq3_addresses(
        &self,
        account: AccountUuid,
    ) -> Result<Vec<Pq3Address>, SqliteClientError> {
        get_addresses(self.conn.borrow(), account)
    }

    /// Returns the wallet's PQ3 address with the given algorithm and key hash, if any.
    pub fn tcash_pq3_find_address(
        &self,
        alg: pq::Alg,
        key_hash: &pq::KeyHash,
    ) -> Result<Option<Pq3Address>, SqliteClientError> {
        find_address(self.conn.borrow(), alg, key_hash)
    }

    /// Returns the unspent PQ3 outputs of `account` (of `address` only, if given) as seen by a
    /// transaction mined at `target_height`: mined outputs, and unmined outputs of unexpired
    /// non-coinbase transactions. An output is spent while a spending transaction is mined or
    /// unexpired. Use [`Pq3Output::spendability`] to apply confirmation and maturity rules.
    pub fn tcash_pq3_unspent_outputs(
        &self,
        account: AccountUuid,
        address: Option<&Pq3Address>,
        target_height: BlockHeight,
    ) -> Result<Vec<Pq3Output>, SqliteClientError> {
        get_unspent_outputs(self.conn.borrow(), account, address, target_height)
    }

    /// Returns the PQ3 balance of `account` for a transaction mined at `target_height` that
    /// requires `min_confirmations` confirmations.
    pub fn tcash_pq3_balance(
        &self,
        account: AccountUuid,
        target_height: BlockHeight,
        min_confirmations: u32,
    ) -> Result<Pq3Balance, SqliteClientError> {
        let outputs = get_unspent_outputs(self.conn.borrow(), account, None, target_height)?;
        Ok(Pq3Balance::from_outputs(
            &outputs,
            target_height,
            min_confirmations,
        )?)
    }

    /// Re-derives the signing key of the wallet's PQ3 `address` from `seed`.
    ///
    /// # Errors
    ///
    /// [`Pq3Error::NotTcash`] on a Zcash network; [`Pq3Error::SeedMismatch`] if `seed` is not the
    /// account's; [`Pq3Error::DerivationMismatch`] if the stored address does not match the key.
    pub fn tcash_pq3_signing_key(
        &self,
        address: &Pq3Address,
        seed: &SecretVec<u8>,
    ) -> Result<pq::SigningKey, SqliteClientError> {
        signing_key(self.conn.borrow(), &self.params, address, seed)
    }
}

impl<C: BorrowMut<rusqlite::Connection>, P: consensus::Parameters, CL, R> WalletDb<C, P, CL, R> {
    /// Derives and records, without handing them out, the PQ3 addresses of `account` up to
    /// [`PQ3_GAP_LIMIT`] beyond the last one used or handed out, so that funds sent to them are
    /// found by scanning (seed restore). Idempotent; returns how many addresses were added.
    ///
    /// When an address added is within [`PQ3_GAP_LIMIT`] of the last one that received funds (so
    /// another wallet with the same seed may have handed it out), the account's blocks from its
    /// birthday to the chain tip are queued for scanning again, so that funds already sent to it
    /// are found.
    ///
    /// # Errors
    ///
    /// As [`Self::tcash_pq3_generate_address`].
    pub fn tcash_pq3_reserve_gap(
        &mut self,
        account: AccountUuid,
        seed: &SecretVec<u8>,
    ) -> Result<u32, SqliteClientError> {
        let params = self.params.clone();
        self.transactionally(|wdb| reserve_gap(wdb.conn.0, &params, account, seed))
    }

    /// Hands out the next PQ3 address of `account` (PLAN-PQ3-SPEC §9): the lowest address
    /// derived ahead of use beyond every address used or handed out, or a newly derived one,
    /// deriving keys from `seed`; then tops up the gap ([`Self::tcash_pq3_reserve_gap`]).
    /// Addresses are handed out only up to [`PQ3_GAP_LIMIT`] beyond the last one that received
    /// funds, so that a wallet restored from the seed finds funds sent to any of them.
    ///
    /// # Errors
    ///
    /// [`Pq3Error::GapLimitReached`] when the next address would be beyond that limit;
    /// [`Pq3Error::NotTcash`] on a Zcash network; [`Pq3Error::AccountNotDerived`] for an account
    /// without a seed derivation; [`Pq3Error::SeedMismatch`] if `seed` is not the account's;
    /// [`SqliteClientError::AccountUnknown`] for an unknown account.
    pub fn tcash_pq3_generate_address(
        &mut self,
        account: AccountUuid,
        seed: &SecretVec<u8>,
    ) -> Result<Pq3Address, SqliteClientError> {
        let params = self.params.clone();
        self.transactionally(|wdb| generate_address(wdb.conn.0, &params, account, seed))
    }

    /// TCASH (WR2-8): chooses the PQ3 receiver of a unified address handed out as `choice`
    /// says, and records `encode(&address)`, the unified address as handed out, against
    /// `wallet_address`, the wallet's own encoding of that unified address without the PQ3
    /// receiver (as stored in its addresses). Returns the PQ3 address and the encoding.
    ///
    /// With [`Pq3ReceiverChoice::SharedDefault`] several unified addresses may share a PQ3
    /// receiver; with the other choices each gets its own.
    ///
    /// TCASH (WR2-12): if a unified address was already handed out for `wallet_address`, that
    /// one is returned again (its PQ3 address and its first recorded encoding) and nothing is
    /// derived or written, so the same wallet address is always handed out as the same string.
    ///
    /// Both are written in one database transaction: if `encode` or a write fails, neither is.
    ///
    /// # Errors
    ///
    /// As [`Self::tcash_pq3_generate_address`] ([`Pq3Error::GapLimitReached`] only for a
    /// wallet-chosen index); [`Pq3Error::DiversifierIndexOutOfRange`] for an explicit
    /// diversifier index not below [`PQ3_EXPLICIT_INDEX_BASE`]; and `encode`'s error.
    pub fn tcash_pq3_generate_unified_address<E>(
        &mut self,
        account: AccountUuid,
        seed: &SecretVec<u8>,
        choice: Pq3ReceiverChoice,
        wallet_address: &str,
        encode: impl FnOnce(&Pq3Address) -> Result<String, E>,
    ) -> Result<(Pq3Address, String), E>
    where
        E: From<SqliteClientError> + From<rusqlite::Error>,
    {
        let params = self.params.clone();
        self.transactionally(|wdb| {
            let conn = wdb.conn.0;
            if let Some(handed_out) = unified_address_handed_out(conn, wallet_address)? {
                return Ok(handed_out);
            }
            require_tcash(&params).map_err(SqliteClientError::from)?;
            account_derivation(conn, account, Some(seed))?;
            let address = match choice {
                // PLAN P49 (2): default unified addresses take a new PQ3 index only once the
                // last one's PQ3 receiver is used, so they do not fill the gap limit.
                Pq3ReceiverChoice::SharedDefault => match unused_unified_receiver(conn, account)? {
                    Some(address) => address,
                    None => generate_address(conn, &params, account, seed)?,
                },
                Pq3ReceiverChoice::Next => generate_address(conn, &params, account, seed)?,
                Pq3ReceiverChoice::AtDiversifierIndex(d) => {
                    explicit_address(conn, &params, account, seed, d)?
                }
            };
            let encoding = encode(&address)?;
            let pq3_address_id =
                address_id(conn, address.alg(), address.key_hash())?.ok_or_else(|| {
                    SqliteClientError::CorruptedData("a generated PQ3 address is not stored".into())
                })?;
            conn.execute(
                "INSERT INTO tcash_pq3_unified_addresses
                    (address, pq3_address_id, encoding, shareable)
                 VALUES (:address, :pq3_address_id, :encoding, :shareable)",
                named_params![
                    ":address": wallet_address,
                    ":pq3_address_id": pq3_address_id,
                    ":encoding": encoding,
                    ":shareable": choice == Pq3ReceiverChoice::SharedDefault,
                ],
            )?;
            Ok((address, encoding))
        })
    }

    /// TCASH (WR2-8): the first unified address handed out with a PQ3 receiver for the wallet
    /// address `wallet_address` (the wallet's own encoding, without the PQ3 receiver), if any.
    pub fn tcash_pq3_unified_address_encoding(
        &self,
        wallet_address: &str,
    ) -> Result<Option<String>, SqliteClientError> {
        Ok(self
            .conn
            .borrow()
            .query_row(
                "SELECT encoding FROM tcash_pq3_unified_addresses
                 WHERE address = :address ORDER BY id LIMIT 1",
                named_params![":address": wallet_address],
                |row| row.get(0),
            )
            .optional()?)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use rusqlite::Connection;
    use secrecy::SecretVec;
    use tempfile::NamedTempFile;
    use transparent::{address::Script, bundle::OutPoint, pq};
    use zcash_client_backend::data_api::wallet::decrypt_and_store_transaction;
    use zcash_client_backend::data_api::{AccountBirthday, WalletWrite, chain::ChainState};
    use zcash_keys::keys::tcash_pq3 as pq3_keys;
    use zcash_primitives::{
        block::BlockHash,
        transaction::{Authorized, Transaction, TransactionData},
    };
    use zcash_protocol::{
        consensus::{BlockHeight, BranchId, Network, Parameters, TcashNetwork},
        value::Zatoshis,
    };

    use zcash_client_backend::data_api::scanning::ScanPriority;

    use super::{
        PQ3_EXPLICIT_INDEX_BASE, Pq3Address, Pq3Error, Pq3OutputOrigin,
        Pq3ReceiverChoice::{self, AtDiversifierIndex, Next, SharedDefault},
        Pq3Spendability,
    };
    use crate::{
        AccountUuid, WalletDb,
        error::SqliteClientError,
        testing::db::{test_clock, test_rng},
        util::testing::FixedClock,
        wallet::init::WalletMigrator,
    };
    #[cfg(feature = "orchard")]
    use {
        zcash_client_backend::data_api::{
            InputSource, TargetValue, locking::LockFilter, wallet::ConfirmationsPolicy,
        },
        zcash_protocol::ShieldedPool,
    };

    /// The seed of every test account.
    pub(crate) const SEED: [u8; 32] = [7; 32];

    pub(crate) type TestDb<P> = WalletDb<Connection, P, FixedClock, rand_chacha::ChaChaRng>;

    pub(crate) fn wallet<P: Parameters + Clone + 'static>(params: P) -> (NamedTempFile, TestDb<P>) {
        let file = NamedTempFile::new().unwrap();
        let mut db = WalletDb::for_path(file.path(), params, test_clock(), test_rng()).unwrap();
        WalletMigrator::new().init_or_migrate(&mut db).unwrap();
        (file, db)
    }

    pub(crate) fn create_account<P: Parameters + Clone + 'static>(
        db: &mut TestDb<P>,
        seed: &[u8],
    ) -> AccountUuid {
        let birthday = AccountBirthday::from_parts(
            ChainState::empty(BlockHeight::from_u32(0), BlockHash([0; 32])),
            None,
        );
        db.create_account("test", &SecretVec::new(seed.to_vec()), &birthday, None)
            .unwrap()
            .0
    }

    /// Addresses are derived at consecutive indices with the network's coin type, re-derive to
    /// the same keys, and are found by key hash; another seed is refused.
    #[test]
    fn pq3_addresses_derive_from_the_account_seed() {
        for params in [
            TcashNetwork::Main,
            TcashNetwork::Test,
            TcashNetwork::Regtest,
        ] {
            let (_file, mut db) = wallet(params);
            let account = create_account(&mut db, &SEED);
            let seed = SecretVec::new(SEED.to_vec());

            let first = db.tcash_pq3_generate_address(account, &seed).unwrap();
            let second = db.tcash_pq3_generate_address(account, &seed).unwrap();
            assert_eq!((first.index(), second.index()), (0, 1));
            assert_eq!(first.account(), account);
            for address in [&first, &second] {
                let expected = pq3_keys::derive_signing_key(
                    &params,
                    &SEED,
                    zip32::AccountId::ZERO,
                    address.index(),
                )
                .unwrap();
                assert_eq!(address.key_hash(), &expected.key_hash());
                assert_eq!(
                    db.tcash_pq3_signing_key(address, &seed).unwrap().key_hash(),
                    expected.key_hash()
                );
                assert!(address.to_address().encode(&params).starts_with("tcpq"));
                assert_eq!(
                    db.tcash_pq3_find_address(address.alg(), address.key_hash())
                        .unwrap()
                        .as_ref(),
                    Some(address)
                );
            }
            assert_eq!(db.tcash_pq3_addresses(account).unwrap(), [first, second]);

            let other = SecretVec::new(vec![8; 32]);
            assert!(matches!(
                db.tcash_pq3_generate_address(account, &other),
                Err(SqliteClientError::TcashPq3(Pq3Error::SeedMismatch))
            ));
            // Nothing was recorded for the refused request.
            assert_eq!(db.tcash_pq3_addresses(account).unwrap().len(), 2);
        }
    }

    /// WR2-8: the unified address handed out with a PQ3 receiver is recorded against the
    /// wallet's own encoding, the first one stays the answer, and a failed encoding records
    /// nothing (not even the PQ3 address). WR2-12: handing the same wallet address out again
    /// returns the recorded one.
    #[test]
    fn handed_out_unified_addresses_are_recorded() {
        let params = TcashNetwork::Regtest;
        let (_file, mut db) = wallet(params);
        let account = create_account(&mut db, &SEED);
        let seed = SecretVec::new(SEED.to_vec());
        let handed_out =
            |a: &Pq3Address| Ok::<_, SqliteClientError>(format!("ua+pq3-{}", a.index()));

        let (first, encoding) = db
            .tcash_pq3_generate_unified_address(account, &seed, SharedDefault, "ua", handed_out)
            .unwrap();
        assert_eq!(encoding, format!("ua+pq3-{}", first.index()));
        assert_eq!(
            db.tcash_pq3_unified_address_encoding("ua").unwrap(),
            Some(encoding.clone())
        );
        // WR2-12: the same wallet address is handed out again as the same string, with the
        // same PQ3 receiver, and no PQ3 address is derived or handed out for it.
        let addresses = db.tcash_pq3_addresses(account).unwrap();
        let again = db
            .tcash_pq3_generate_unified_address(account, &seed, SharedDefault, "ua", |_| {
                Err(SqliteClientError::CorruptedData("not encoded again".into()))
            })
            .unwrap();
        assert_eq!(again, (first.clone(), encoding.clone()));
        assert_eq!(db.tcash_pq3_addresses(account).unwrap(), addresses);
        assert_eq!(
            db.tcash_pq3_unified_address_encoding("ua").unwrap(),
            Some(encoding)
        );
        // PLAN P49 (2), audit FC-06: another wallet address shares the PQ3 receiver while it
        // has received nothing, so no PQ3 index is consumed.
        let shared =
            |a: &Pq3Address| Ok::<_, SqliteClientError>(format!("ua-other+pq3-{}", a.index()));
        let (second, _) = db
            .tcash_pq3_generate_unified_address(account, &seed, SharedDefault, "ua-other", shared)
            .unwrap();
        assert_eq!(second, first);
        assert_eq!(db.tcash_pq3_addresses(account).unwrap(), addresses);
        assert_eq!(
            db.tcash_pq3_unified_address_encoding("other").unwrap(),
            None
        );
        // Once it has received funds, the next wallet address gets the next PQ3 receiver.
        db.update_chain_tip(h(10)).unwrap();
        let deposit = tcash_tx(
            None,
            vec![OutPoint::new([9; 32], 0)],
            vec![pq_out(PAYMENT_VALUE, &first)],
            100,
        );
        store(&mut db, &deposit, Some(5));
        let (third, _) = db
            .tcash_pq3_generate_unified_address(
                account,
                &seed,
                SharedDefault,
                "ua-third",
                handed_out,
            )
            .unwrap();
        assert!(third.index() > first.index());
        // The PQ3 receiver of the last one is shared again.
        let (fourth, _) = db
            .tcash_pq3_generate_unified_address(
                account,
                &seed,
                SharedDefault,
                "ua-fourth",
                |a: &Pq3Address| Ok::<_, SqliteClientError>(format!("ua-fourth+pq3-{}", a.index())),
            )
            .unwrap();
        assert_eq!(fourth, third);

        let before = db.tcash_pq3_addresses(account).unwrap();
        assert!(
            db.tcash_pq3_generate_unified_address(account, &seed, SharedDefault, "ua2", |_| {
                Err(SqliteClientError::CorruptedData("no encoding".into()))
            })
            .is_err()
        );
        assert_eq!(db.tcash_pq3_addresses(account).unwrap(), before);
        assert_eq!(db.tcash_pq3_unified_address_encoding("ua2").unwrap(), None);
    }

    #[test]
    fn pq3_addresses_are_refused_on_zcash_networks() {
        let (_file, mut db) = wallet(Network::TestNetwork);
        let account = create_account(&mut db, &SEED);
        assert!(matches!(
            db.tcash_pq3_generate_address(account, &SecretVec::new(SEED.to_vec())),
            Err(SqliteClientError::TcashPq3(Pq3Error::NotTcash))
        ));
        assert!(db.tcash_pq3_addresses(account).unwrap().is_empty());
    }

    /// The transaction-version fields of the test transactions.
    const LOCK_TIME: u32 = 0;
    /// The expiry height of the test spending transactions.
    pub(crate) const SPEND_EXPIRY: u32 = 60;
    const COINBASE_VALUE: u64 = 1_000_000;
    pub(crate) const PAYMENT_VALUE: u64 = 500_000;
    const SPEND_FEE: u64 = 21_200;

    fn witness(alg: pq::Alg) -> pq::Witness {
        pq::Witness::from_parts(
            alg,
            vec![1; alg.public_key_len()],
            vec![2; alg.signature_len()],
            pq::SIGHASH_ALL,
        )
        .unwrap()
    }

    pub(crate) fn pq_out(value: u64, address: &Pq3Address) -> pq::TxOut {
        pq::TxOut::new(
            Zatoshis::from_u64(value).unwrap(),
            address.alg(),
            *address.key_hash(),
        )
    }

    pub(crate) fn stranger_out(value: u64) -> pq::TxOut {
        pq::TxOut::new(
            Zatoshis::from_u64(value).unwrap(),
            pq::Alg::SlhDsaSha2_128s,
            pq::KeyHash::from_bytes([0xee; pq::KEY_HASH_LEN]),
        )
    }

    pub(crate) fn tcash_tx(
        legacy: Option<transparent::bundle::Bundle<transparent::bundle::Authorized>>,
        vin: Vec<OutPoint>,
        vout: Vec<pq::TxOut>,
        expiry: u32,
    ) -> Transaction {
        let alg = pq::Alg::SlhDsaSha2_128s;
        let bundle = pq::Bundle::from_parts(
            vin.into_iter()
                .map(|prevout| pq::TxIn::from_parts(prevout, u32::MAX, alg, witness(alg)))
                .collect(),
            vout,
            pq::Authorized,
        )
        .unwrap();
        TransactionData::<Authorized>::from_parts_tcash_v6(
            BranchId::TcashPq,
            LOCK_TIME,
            BlockHeight::from_u32(expiry),
            legacy,
            None,
            None,
            None,
            Some(bundle),
        )
        .freeze()
        .unwrap()
    }

    /// A coinbase at `height` whose only output is a PQ3 output (the legacy part is the
    /// coinbase input alone).
    pub(crate) fn coinbase(height: u32, vout: Vec<pq::TxOut>) -> Transaction {
        let legacy = transparent::bundle::Bundle {
            vin: vec![transparent::bundle::TxIn::from_parts(
                OutPoint::NULL,
                Script(zcash_script::script::Code(vec![0x51])),
                u32::MAX,
            )],
            vout: vec![],
            authorization: transparent::bundle::Authorized,
        };
        tcash_tx(Some(legacy), vec![], vout, height)
    }

    pub(crate) fn store(db: &mut TestDb<TcashNetwork>, tx: &Transaction, height: Option<u32>) {
        decrypt_and_store_transaction(
            &TcashNetwork::Regtest,
            db,
            tx,
            height.map(BlockHeight::from_u32),
        )
        .unwrap();
    }

    fn count(db: &TestDb<TcashNetwork>, table: &str) -> i64 {
        db.conn
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap()
    }

    pub(crate) fn h(height: u32) -> BlockHeight {
        BlockHeight::from_u32(height)
    }

    /// Rewinds the wallet to `height` as a chain reorganization does. The test wallets scan no
    /// blocks, so this applies the internal primitive behind `WalletWrite::truncate_to_height`.
    pub(crate) fn truncate<P: Parameters + Clone + 'static>(
        db: &mut TestDb<P>,
        params: P,
        height: BlockHeight,
    ) {
        db.transactionally(|wdb| {
            crate::wallet::truncate_to_height_internal(
                wdb.conn.0,
                &params,
                #[cfg(feature = "transparent-inputs")]
                &crate::GapLimits::default(),
                height,
                height,
            )
        })
        .unwrap();
    }

    fn zat(value: u64) -> Zatoshis {
        Zatoshis::from_u64(value).unwrap()
    }

    /// PQ3 coinbase and ordinary outputs to the wallet are recorded with their maturity,
    /// spends remove them while current, unrelated transactions are not stored, and a reorg
    /// (truncation) un-mines them until they are seen again.
    #[test]
    fn pq3_outputs_are_tracked_through_spends_maturity_and_reorgs() {
        let params = TcashNetwork::Regtest;
        let (_file, mut db) = wallet(params);
        let account = create_account(&mut db, &SEED);
        let seed = SecretVec::new(SEED.to_vec());
        let a = db.tcash_pq3_generate_address(account, &seed).unwrap();
        let b = db.tcash_pq3_generate_address(account, &seed).unwrap();
        db.update_chain_tip(h(50)).unwrap();

        // A mined PQ3 coinbase to `a` at height 5.
        let cb = coinbase(5, vec![pq_out(COINBASE_VALUE, &a)]);
        store(&mut db, &cb, Some(5));
        // An ordinary payment to `b` at height 20 (PQ3 output index 1: one other PQ3 output
        // and no legacy outputs come first).
        let pay = tcash_tx(
            None,
            vec![OutPoint::new([9; 32], 0)],
            vec![stranger_out(70_000), pq_out(PAYMENT_VALUE, &b)],
            100,
        );
        store(&mut db, &pay, Some(20));
        // An unrelated PQ3 transaction is not stored.
        let before = count(&db, "transactions");
        store(
            &mut db,
            &tcash_tx(
                None,
                vec![OutPoint::new([8; 32], 0)],
                vec![stranger_out(70_000)],
                100,
            ),
            Some(21),
        );
        assert_eq!(count(&db, "transactions"), before);

        let outputs = db.tcash_pq3_unspent_outputs(account, None, h(51)).unwrap();
        assert_eq!(outputs.len(), 2);
        assert_eq!(outputs[0].origin(), Pq3OutputOrigin::Coinbase);
        assert_eq!(
            outputs[0].outpoint(),
            &OutPoint::new(*cb.txid().as_ref(), 0)
        );
        assert_eq!(outputs[0].address(), &a);
        assert_eq!(outputs[1].origin(), Pq3OutputOrigin::Regular);
        assert_eq!(
            outputs[1].outpoint(),
            &OutPoint::new(*pay.txid().as_ref(), 1)
        );
        assert_eq!(
            db.tcash_pq3_unspent_outputs(account, Some(&b), h(51))
                .unwrap()
                .len(),
            1
        );

        // Coinbase maturity: 100 blocks.
        let balance = db.tcash_pq3_balance(account, h(51), 1).unwrap();
        assert_eq!(balance.spendable(), zat(PAYMENT_VALUE));
        assert_eq!(balance.immature_coinbase(), zat(COINBASE_VALUE));
        assert_eq!(
            outputs[0].spendability(h(104), 1),
            Pq3Spendability::ImmatureCoinbase
        );
        assert_eq!(
            outputs[0].spendability(h(105), 1),
            Pq3Spendability::Spendable
        );
        // Confirmations of an ordinary output.
        assert_eq!(outputs[1].spendability(h(25), 10), Pq3Spendability::Pending);
        assert_eq!(
            outputs[1].spendability(h(30), 10),
            Pq3Spendability::Spendable
        );

        // An unmined spend of `b`'s output (with PQ3 change to `a`) removes it while unexpired,
        // records its own change, and its fee is known.
        let change = PAYMENT_VALUE - SPEND_FEE - 100_000;
        let spend = tcash_tx(
            None,
            vec![outputs[1].outpoint().clone()],
            vec![stranger_out(100_000), pq_out(change, &a)],
            SPEND_EXPIRY,
        );
        store(&mut db, &spend, None);
        let after = db.tcash_pq3_unspent_outputs(account, None, h(51)).unwrap();
        assert_eq!(after.len(), 2);
        assert_eq!(
            after[1].outpoint(),
            &OutPoint::new(*spend.txid().as_ref(), 1)
        );
        assert_eq!(after[1].mined_height(), None);
        let balance = db.tcash_pq3_balance(account, h(51), 1).unwrap();
        assert_eq!(balance.spendable(), Zatoshis::ZERO);
        assert_eq!(balance.pending(), zat(change));
        let fee: Option<u64> = db
            .conn
            .query_row(
                "SELECT fee FROM transactions WHERE txid = ?",
                [spend.txid().as_ref()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(fee, Some(SPEND_FEE));
        // Once the spend has expired unmined, `b`'s output is unspent again and the change
        // is gone.
        let expired = db
            .tcash_pq3_unspent_outputs(account, None, h(SPEND_EXPIRY + 1))
            .unwrap();
        assert_eq!(
            expired
                .iter()
                .map(|o| o.outpoint().clone())
                .collect::<Vec<_>>(),
            vec![outputs[0].outpoint().clone(), outputs[1].outpoint().clone()]
        );

        // A reorg back to height 4 un-mines both: the coinbase disappears, the payment is
        // pending while unexpired.
        // (The test wallet has scanned no blocks, so it is truncated with the internal
        // primitive that `WalletWrite::truncate_to_height` applies.)
        db.transactionally(|wdb| {
            crate::wallet::truncate_to_height_internal(
                wdb.conn.0,
                &params,
                #[cfg(feature = "transparent-inputs")]
                &crate::GapLimits::default(),
                h(4),
                h(4),
            )
        })
        .unwrap();
        db.update_chain_tip(h(50)).unwrap();
        let reorged = db.tcash_pq3_unspent_outputs(account, None, h(51)).unwrap();
        assert_eq!(reorged.len(), 1);
        assert_eq!(reorged[0].address(), &a);
        assert_eq!(reorged[0].mined_height(), None);
        // `b`'s output is still spent by the pending spend; once re-mined, the coinbase and
        // the payment are back.
        store(&mut db, &cb, Some(6));
        store(&mut db, &pay, Some(22));
        let back = db.tcash_pq3_unspent_outputs(account, None, h(51)).unwrap();
        assert_eq!(back.len(), 2);
        assert_eq!(back[0].mined_height(), Some(h(6)));
        assert_eq!(count(&db, "tcash_pq3_received_outputs"), 3);
    }

    /// Storing a transaction's PQ3 outputs and spends is several writes; an error inside the
    /// enclosing transaction leaves none of them.
    #[test]
    fn pq3_storage_rolls_back_with_its_transaction() {
        let params = TcashNetwork::Regtest;
        let (_file, mut db) = wallet(params);
        let account = create_account(&mut db, &SEED);
        let a = db
            .tcash_pq3_generate_address(account, &SecretVec::new(SEED.to_vec()))
            .unwrap();
        db.update_chain_tip(h(50)).unwrap();
        let cb = coinbase(5, vec![pq_out(COINBASE_VALUE, &a)]);
        let result = db.transactionally(|wdb| {
            super::store_tx(
                wdb.conn.0,
                &params,
                #[cfg(feature = "transparent-inputs")]
                &crate::GapLimits::default(),
                &cb,
                Some(h(5)),
            )?;
            Err::<(), _>(SqliteClientError::ChainHeightUnknown)
        });
        assert!(result.is_err());
        assert_eq!(count(&db, "tcash_pq3_received_outputs"), 0);
        assert_eq!(count(&db, "transactions"), 0);
    }

    /// WR2-2: a transaction spending the wallet's PQ3 outputs is funded by their account, so
    /// the wallet records its outputs to others as sent by that account (here a PQ3 payment;
    /// before, a PQ3 spend looked like a stranger's transaction). Its PQ3 change to the wallet
    /// is received, not sent. A payment from a stranger records nothing as sent.
    #[test]
    fn pq3_spends_fund_their_transaction() {
        use zcash_client_backend::data_api::ll::LowLevelWalletRead as _;

        let params = TcashNetwork::Regtest;
        let (_file, mut db) = wallet(params);
        let account = create_account(&mut db, &SEED);
        let seed = SecretVec::new(SEED.to_vec());
        let a = db.tcash_pq3_generate_address(account, &seed).unwrap();
        db.update_chain_tip(h(200)).unwrap();

        let cb = coinbase(5, vec![pq_out(COINBASE_VALUE, &a)]);
        store(&mut db, &cb, Some(5));
        let prevout = OutPoint::new(*cb.txid().as_ref(), 0);
        assert_eq!(
            super::detect_spending_accounts(&db.conn, [&prevout].into_iter()).unwrap(),
            [account].into()
        );
        assert!(
            super::detect_spending_accounts(&db.conn, [&OutPoint::new([9; 32], 0)].into_iter())
                .unwrap()
                .is_empty()
        );

        let paid = 70_000;
        let change = COINBASE_VALUE - paid - SPEND_FEE;
        let spend = tcash_tx(
            None,
            vec![prevout],
            vec![stranger_out(paid), pq_out(change, &a)],
            300,
        );
        let funding = db
            .transactionally(|wdb| wdb.get_funding_accounts(&spend))
            .unwrap();
        assert_eq!(funding, [account].into());
        store(&mut db, &spend, Some(110));

        let sent = |db: &TestDb<TcashNetwork>, txid: zcash_protocol::TxId| {
            db.conn
                .prepare(
                    "SELECT output_pool, output_index, from_account_uuid, to_address, value
                     FROM v_tx_outputs WHERE txid = :txid AND to_account_uuid IS NULL",
                )
                .unwrap()
                .query_map(rusqlite::named_params![":txid": txid.as_ref()], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, u32>(1)?,
                        row.get::<_, Option<uuid::Uuid>>(2)?.map(AccountUuid),
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, u64>(4)?,
                    ))
                })
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
        };
        let stranger = stranger_out(paid);
        let stranger_address = zcash_keys::address::Address::PqTransparent {
            alg: stranger.alg(),
            key_hash: *stranger.key_hash(),
        }
        .encode(&params);
        assert_eq!(
            sent(&db, spend.txid()),
            [(0, 0, Some(account), Some(stranger_address), paid)]
        );
        // The change is the account's own, unspent PQ3 output.
        let unspent = db.tcash_pq3_unspent_outputs(account, None, h(111)).unwrap();
        assert_eq!(unspent.len(), 1);
        assert_eq!(
            unspent[0].outpoint(),
            &OutPoint::new(*spend.txid().as_ref(), 1)
        );

        // A stranger's payment to `a` funds nothing of ours.
        let pay = tcash_tx(
            None,
            vec![OutPoint::new([9; 32], 0)],
            vec![stranger_out(paid), pq_out(PAYMENT_VALUE, &a)],
            300,
        );
        store(&mut db, &pay, Some(111));
        assert!(sent(&db, pay.txid()).is_empty());
    }

    /// A transaction's inputs for [`LowLevelWalletRead::get_funding_accounts`], without a real
    /// transaction (an Ironwood spend cannot be built here without proving).
    #[cfg(all(feature = "transparent-inputs", feature = "orchard"))]
    struct FakeInputs {
        transparent: Vec<OutPoint>,
        ironwood: Vec<orchard::note::Nullifier>,
        pq3: Vec<OutPoint>,
    }

    #[cfg(all(feature = "transparent-inputs", feature = "orchard"))]
    impl zcash_client_backend::data_api::ll::TxMeta for FakeInputs {
        fn transparent_spends(&self) -> impl Iterator<Item = &OutPoint> {
            self.transparent.iter()
        }
        fn sapling_spent_note_nullifiers(&self) -> impl Iterator<Item = &::sapling::Nullifier> {
            std::iter::empty()
        }
        fn orchard_spent_note_nullifiers(&self) -> impl Iterator<Item = &orchard::note::Nullifier> {
            std::iter::empty()
        }
        fn ironwood_spent_note_nullifiers(
            &self,
        ) -> impl Iterator<Item = &orchard::note::Nullifier> {
            self.ironwood.iter()
        }
        fn tcash_pq3_spends(&self) -> impl Iterator<Item = &OutPoint> {
            self.pq3.iter()
        }
        fn fee_paid<E, F>(&self, _get_prevout: F) -> Result<Option<Zatoshis>, E>
        where
            E: From<zcash_protocol::value::BalanceError>,
            F: FnMut(&OutPoint) -> Result<Option<Zatoshis>, E>,
        {
            Ok(None)
        }
    }

    /// A transaction with only a legacy transparent bundle.
    #[cfg(feature = "transparent-inputs")]
    fn legacy_tx(
        legacy: transparent::bundle::Bundle<transparent::bundle::Authorized>,
        expiry: u32,
    ) -> Transaction {
        TransactionData::<Authorized>::from_parts_tcash_v6(
            BranchId::TcashPq,
            LOCK_TIME,
            BlockHeight::from_u32(expiry),
            Some(legacy),
            None,
            None,
            None,
            None,
        )
        .freeze()
        .unwrap()
    }

    /// The account's first transparent (P2PKH) receiver.
    #[cfg(feature = "transparent-inputs")]
    fn transparent_receiver(
        db: &TestDb<TcashNetwork>,
        account: AccountUuid,
    ) -> transparent::address::TransparentAddress {
        use zcash_client_backend::data_api::WalletRead as _;
        db.get_transparent_receivers(account, false, false)
            .unwrap()
            .into_keys()
            .next()
            .expect("an account has transparent receivers")
    }

    /// WR2-13: when several of the wallet's accounts fund one transaction, through Ironwood,
    /// legacy transparent and PQ3 inputs, every input kind is detected, and the account recorded
    /// as sending is the same for every output (the least account): the legacy transparent
    /// payment recorded by `store_decrypted_tx` and the PQ3 payment recorded by the PQ3 path.
    /// Before, the first used `HashSet` order and the second the least account. A PQ3 payment
    /// to another account of the wallet is received by it, not recorded as sent to a stranger.
    #[cfg(all(feature = "transparent-inputs", feature = "orchard"))]
    #[test]
    fn one_account_is_recorded_as_funding_a_transaction_of_several() {
        use zcash_client_backend::data_api::ll::{LowLevelWalletRead as _, select_funding_account};

        let params = TcashNetwork::Regtest;
        let (_file, mut db) = wallet(params);
        let a = create_account(&mut db, &SEED);
        let b = create_account(&mut db, &[8; 32]);
        let c = create_account(&mut db, &[9; 32]);
        let a_pq3 = db
            .tcash_pq3_generate_address(a, &SecretVec::new(SEED.to_vec()))
            .unwrap();
        let b_pq3 = db
            .tcash_pq3_generate_address(b, &SecretVec::new(vec![8; 32]))
            .unwrap();
        db.update_chain_tip(h(200)).unwrap();

        // a: a PQ3 coinbase output; b: a legacy transparent output; c: an Ironwood note.
        let cb = coinbase(5, vec![pq_out(COINBASE_VALUE, &a_pq3)]);
        store(&mut db, &cb, Some(5));
        let a_prevout = OutPoint::new(*cb.txid().as_ref(), 0);
        let b_taddr = transparent_receiver(&db, b);
        let deposit = legacy_tx(
            transparent::bundle::Bundle {
                vin: vec![transparent::bundle::TxIn::from_parts(
                    OutPoint::new([8; 32], 0),
                    Script(zcash_script::script::Code(vec![])),
                    u32::MAX,
                )],
                vout: vec![transparent::bundle::TxOut::new(
                    zat(COINBASE_VALUE),
                    b_taddr.script().into(),
                )],
                authorization: transparent::bundle::Authorized,
            },
            300,
        );
        store(&mut db, &deposit, Some(6));
        let b_prevout = OutPoint::new(*deposit.txid().as_ref(), 0);
        let c_nf = orchard::note::Nullifier::from_bytes(&[1; 32]).unwrap();
        db.conn
            .execute(
                "INSERT INTO transactions (id_tx, txid, min_observed_height)
                 VALUES (900, :txid, 7)",
                rusqlite::named_params![":txid": [0x90u8; 32]],
            )
            .unwrap();
        db.conn
            .execute(
                "INSERT INTO ironwood_received_notes (transaction_id, action_index, account_id,
                     diversifier, value, rho, rseed, nf, is_change, note_version)
                 SELECT 900, 0, id, X'00', 1, X'00', X'00', :nf, 0, 0
                 FROM accounts WHERE uuid = :uuid",
                rusqlite::named_params![":nf": c_nf.to_bytes(), ":uuid": c.expose_uuid()],
            )
            .unwrap();

        // Every input kind is detected, and the least account is the one recorded.
        let all = FakeInputs {
            transparent: vec![b_prevout.clone()],
            ironwood: vec![c_nf],
            pq3: vec![a_prevout.clone()],
        };
        let funding = db
            .transactionally(|wdb| wdb.get_funding_accounts(&all))
            .unwrap();
        assert_eq!(funding, [a, b, c].into());
        assert_eq!(
            select_funding_account(&funding),
            [a, b, c].into_iter().min()
        );
        let none: std::collections::HashSet<AccountUuid> = Default::default();
        assert_eq!(select_funding_account(&none), None);

        // A real transaction funded by a (PQ3) and b (legacy transparent): it pays a stranger
        // in both kinds, and b's PQ3 address.
        let stranger_taddr = transparent::address::TransparentAddress::PublicKeyHash([0x11; 20]);
        let legacy = transparent::bundle::Bundle {
            vin: vec![transparent::bundle::TxIn::from_parts(
                b_prevout,
                Script(zcash_script::script::Code(vec![])),
                u32::MAX,
            )],
            vout: vec![transparent::bundle::TxOut::new(
                zat(PAYMENT_VALUE),
                stranger_taddr.script().into(),
            )],
            authorization: transparent::bundle::Authorized,
        };
        let to_b = 600_000;
        let spend = tcash_tx(
            Some(legacy),
            vec![a_prevout],
            vec![stranger_out(PAYMENT_VALUE), pq_out(to_b, &b_pq3)],
            300,
        );
        let expected = [a, b].into_iter().min();
        assert_eq!(
            select_funding_account(
                &db.transactionally(|wdb| wdb.get_funding_accounts(&spend))
                    .unwrap()
            ),
            expected
        );
        store(&mut db, &spend, Some(10));

        let sent: Vec<(i64, u32, Option<AccountUuid>)> = db
            .conn
            .prepare(
                "SELECT output_pool, output_index, from_account_uuid
                 FROM v_tx_outputs WHERE txid = :txid AND to_account_uuid IS NULL
                 ORDER BY output_index",
            )
            .unwrap()
            .query_map(
                rusqlite::named_params![":txid": spend.txid().as_ref()],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get::<_, Option<uuid::Uuid>>(2)?.map(AccountUuid),
                    ))
                },
            )
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        // Output 0: the legacy payment; output 1: the PQ3 payment (after the legacy outputs).
        assert_eq!(sent, [(0, 0, expected), (0, 1, expected)]);

        // The payment to b's PQ3 address (output 2) is b's, unspent, and not sent to a stranger.
        let b_unspent = db.tcash_pq3_unspent_outputs(b, None, h(11)).unwrap();
        assert_eq!(b_unspent.len(), 1);
        assert_eq!(
            b_unspent[0].outpoint(),
            &OutPoint::new(*spend.txid().as_ref(), 2)
        );
        assert_eq!(b_unspent[0].value(), zat(to_b));
        assert!(
            db.tcash_pq3_unspent_outputs(a, None, h(11))
                .unwrap()
                .is_empty()
        );
    }

    /// WR2-15: history recovery can scan a PQ3 spend before the deposit it spends. The spend is
    /// kept and applied when the deposit is found: the output is spent, the spending transaction
    /// is recorded as mined and queued for retrieval, and once stored in full it is recorded as
    /// sent by the account. A kept spend whose block is rolled back is dropped.
    #[test]
    fn a_spend_scanned_before_its_deposit_is_applied_when_the_deposit_is_found() {
        use zcash_client_backend::data_api::{TransactionDataRequest, WalletRead as _};

        let params = TcashNetwork::Regtest;
        let (_file, mut db) = wallet(params);
        let account = create_account(&mut db, &SEED);
        let a = db
            .tcash_pq3_generate_address(account, &SecretVec::new(SEED.to_vec()))
            .unwrap();
        db.update_chain_tip(h(200)).unwrap();

        // The deposit (block 5) and a spend of it paying only a stranger (block 110), scanned
        // in the opposite order.
        let cb = coinbase(5, vec![pq_out(COINBASE_VALUE, &a)]);
        let paid = COINBASE_VALUE - SPEND_FEE;
        let spend = tcash_tx(
            None,
            vec![OutPoint::new(*cb.txid().as_ref(), 0)],
            vec![stranger_out(paid)],
            300,
        );
        store(&mut db, &spend, Some(110));
        assert_eq!(count(&db, "tcash_pq3_pending_spends"), 1);
        assert_eq!(
            count(&db, "transactions"),
            0,
            "nothing of the wallet's is known yet"
        );

        store(&mut db, &cb, Some(5));
        assert!(
            db.tcash_pq3_unspent_outputs(account, None, h(201))
                .unwrap()
                .is_empty()
        );
        assert_eq!(count(&db, "tcash_pq3_pending_spends"), 0);
        assert_eq!(
            db.get_tx_height(spend.txid()).unwrap(),
            Some(h(110)),
            "the spend is recorded as mined"
        );
        assert!(
            db.transaction_data_requests()
                .unwrap()
                .contains(&TransactionDataRequest::Enhancement(spend.txid()))
        );

        // Retrieved and stored in full: the payment is sent by the account.
        store(&mut db, &spend, Some(110));
        let sent: Vec<Option<uuid::Uuid>> = db
            .conn
            .prepare(
                "SELECT from_account_uuid FROM v_tx_outputs
                 WHERE txid = :txid AND to_account_uuid IS NULL",
            )
            .unwrap()
            .query_map(
                rusqlite::named_params![":txid": spend.txid().as_ref()],
                |row| row.get(0),
            )
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(sent, [Some(account.expose_uuid())]);
        assert!(
            !db.transaction_data_requests()
                .unwrap()
                .contains(&TransactionDataRequest::Enhancement(spend.txid()))
        );
        assert!(
            db.tcash_pq3_unspent_outputs(account, None, h(201))
                .unwrap()
                .is_empty()
        );

        // A spend with PQ3 change to the wallet is stored at once; its input is applied when
        // the deposit is found, and only the change is unspent.
        let cb2 = coinbase(6, vec![pq_out(COINBASE_VALUE, &a)]);
        let change = COINBASE_VALUE - PAYMENT_VALUE - SPEND_FEE;
        let spend2 = tcash_tx(
            None,
            vec![OutPoint::new(*cb2.txid().as_ref(), 0)],
            vec![stranger_out(PAYMENT_VALUE), pq_out(change, &a)],
            301,
        );
        store(&mut db, &spend2, Some(120));
        store(&mut db, &cb2, Some(6));
        let unspent = db.tcash_pq3_unspent_outputs(account, None, h(201)).unwrap();
        assert_eq!(unspent.len(), 1);
        assert_eq!(
            unspent[0].outpoint(),
            &OutPoint::new(*spend2.txid().as_ref(), 1)
        );

        // A kept spend whose block is rolled back no longer applies.
        let cb3 = coinbase(7, vec![pq_out(COINBASE_VALUE, &a)]);
        let spend3 = tcash_tx(
            None,
            vec![OutPoint::new(*cb3.txid().as_ref(), 0)],
            vec![stranger_out(paid)],
            302,
        );
        store(&mut db, &spend3, Some(150));
        assert_eq!(count(&db, "tcash_pq3_pending_spends"), 1);
        truncate(&mut db, params, h(140));
        assert_eq!(count(&db, "tcash_pq3_pending_spends"), 0);
        store(&mut db, &cb3, Some(7));
        assert!(
            db.tcash_pq3_unspent_outputs(account, None, h(141))
                .unwrap()
                .iter()
                .any(|o| o.outpoint() == &OutPoint::new(*cb3.txid().as_ref(), 0))
        );
    }

    /// PLAN P42: on TCASH a shielded coinbase note needs 100 confirmations (99 is refused);
    /// other notes, and every note on Zcash networks, are unaffected.
    #[test]
    fn shielded_coinbase_notes_mature_after_100_confirmations() {
        use super::coinbase_note_is_immature as immature;
        let mined = h(10);
        for params in [
            TcashNetwork::Main,
            TcashNetwork::Test,
            TcashNetwork::Regtest,
        ] {
            assert!(immature(&params, true, Some(mined), h(10 + 99)));
            assert!(!immature(&params, true, Some(mined), h(10 + 100)));
            assert!(immature(&params, true, None, h(10 + 100)));
            assert!(!immature(&params, false, Some(mined), h(11)));
        }
        for params in [Network::MainNetwork, Network::TestNetwork] {
            assert!(!immature(&params, true, Some(mined), h(11)));
        }
    }

    /// A restored seed whose PQ3 index 0 and index 5 received funds: the gap limit makes the
    /// wallet watch both before scanning, finds both outputs, extends the gap past index 5,
    /// and hands out index 6 next. Gap addresses are not listed.
    #[test]
    fn restored_seed_finds_pq3_funds_within_the_gap_limit() {
        let params = TcashNetwork::Regtest;
        let (_file, mut db) = wallet(params);
        let account = create_account(&mut db, &SEED);
        let seed = SecretVec::new(SEED.to_vec());
        db.update_chain_tip(h(50)).unwrap();

        assert_eq!(
            db.tcash_pq3_reserve_gap(account, &seed).unwrap(),
            super::PQ3_GAP_LIMIT
        );
        assert_eq!(db.tcash_pq3_reserve_gap(account, &seed).unwrap(), 0);
        assert!(db.tcash_pq3_addresses(account).unwrap().is_empty());

        // Funds sent (before the restore) to the keys at indexes 0 and 5.
        let key = |index| {
            let k = pq3_keys::derive_signing_key(&params, &SEED, zip32::AccountId::ZERO, index)
                .unwrap();
            pq::TxOut::new(zat(PAYMENT_VALUE), k.alg(), k.key_hash())
        };
        for (n, index) in [(1u8, 0u32), (2, 5)] {
            let tx = tcash_tx(None, vec![OutPoint::new([n; 32], 0)], vec![key(index)], 100);
            store(&mut db, &tx, Some(10 + u32::from(n)));
        }
        let found = db.tcash_pq3_unspent_outputs(account, None, h(51)).unwrap();
        assert_eq!(
            found
                .iter()
                .map(|o| o.address().index())
                .collect::<Vec<_>>(),
            vec![0, 5]
        );
        // Used addresses are listed; the gap now reaches 5 + 20.
        assert_eq!(
            db.tcash_pq3_addresses(account)
                .unwrap()
                .iter()
                .map(|a| a.index())
                .collect::<Vec<_>>(),
            vec![0, 5]
        );
        assert_eq!(db.tcash_pq3_reserve_gap(account, &seed).unwrap(), 6);
        assert_eq!(
            db.tcash_pq3_generate_address(account, &seed)
                .unwrap()
                .index(),
            6
        );
        assert_eq!(count(&db, "tcash_pq3_addresses"), 27);
    }

    /// Reserving the gap is many writes; an error inside the enclosing transaction leaves none.
    #[test]
    fn pq3_gap_reservation_rolls_back_with_its_transaction() {
        let params = TcashNetwork::Regtest;
        let (_file, mut db) = wallet(params);
        let account = create_account(&mut db, &SEED);
        let seed = SecretVec::new(SEED.to_vec());
        let result = db.transactionally(|wdb| {
            super::reserve_gap(wdb.conn.0, &params, account, &seed)?;
            Err::<(), _>(SqliteClientError::ChainHeightUnknown)
        });
        assert!(result.is_err());
        assert_eq!(count(&db, "tcash_pq3_addresses"), 0);
    }

    /// Records an Ironwood note of the test account as received in the
    /// transaction at index `tx_index` of block `height`, at commitment tree position
    /// `position`, with a stabilized witness (so that selection does not depend on scan state).
    #[cfg(feature = "orchard")]
    fn insert_ironwood_note(
        db: &TestDb<TcashNetwork>,
        height: u32,
        tx_index: u32,
        position: u32,
        value: u64,
    ) {
        let usk = zcash_keys::keys::UnifiedSpendingKey::from_seed(
            &TcashNetwork::Regtest,
            &SEED,
            zip32::AccountId::ZERO,
        )
        .unwrap();
        let address = usk
            .to_unified_full_viewing_key()
            .orchard()
            .unwrap()
            .address_at(0u32, zip32::Scope::External);
        // Distinct per note: the transaction id, rho and nullifier.
        let tag = u8::try_from(position + 1).unwrap();
        let mut rho = [0u8; 32];
        rho[0] = tag;
        db.conn
            .execute(
                "INSERT INTO blocks (height, hash, time, sapling_tree)
                 VALUES (:height, zeroblob(32), 0, x'00')",
                rusqlite::named_params![":height": height],
            )
            .unwrap();
        db.conn
            .execute(
                "INSERT INTO transactions (txid, block, mined_height, tx_index, min_observed_height)
                 VALUES (:txid, :height, :height, :tx_index, :height)",
                rusqlite::named_params![
                    ":txid": [tag; 32],
                    ":height": height,
                    ":tx_index": tx_index,
                ],
            )
            .unwrap();
        db.conn
            .execute(
                "INSERT INTO ironwood_received_notes
                    (transaction_id, action_index, account_id, diversifier, value, rho, rseed,
                     nf, is_change, commitment_tree_position, recipient_key_scope, note_version,
                     witness_stabilized)
                 SELECT t.id_tx, 0, a.id, :diversifier, :value, :rho, :rseed,
                        :nf, 0, :position, 0, 3, 1
                 FROM transactions t, accounts a
                 WHERE t.txid = :txid",
                rusqlite::named_params![
                    ":diversifier": address.diversifier().as_array(),
                    ":value": value,
                    ":rho": rho,
                    ":rseed": [3u8; 32],
                    ":nf": [tag; 32],
                    ":position": position,
                    ":txid": [tag; 32],
                ],
            )
            .unwrap();
    }

    /// TCASH (PLAN P42, audit FC-08): value-targeted selection sums notes oldest first in SQL;
    /// an immature coinbase note is left out of that sum, so a mature note younger than it is
    /// selected when the immature note alone would "cover" the amount (it used to be counted,
    /// then dropped, and the wallet reported insufficient funds that its balance showed).
    /// Zcash networks keep no maturity condition.
    #[cfg(feature = "orchard")]
    #[test]
    fn a_mature_note_behind_an_immature_coinbase_note_is_selected() {
        let (_file, mut db) = wallet(TcashNetwork::Regtest);
        let account = create_account(&mut db, &SEED);
        db.update_chain_tip(h(200)).unwrap();
        // An anchor exists at the tip.
        for table in ["sapling_tree_checkpoints", "orchard_tree_checkpoints"] {
            db.conn
                .execute(
                    &format!("INSERT INTO {table} (checkpoint_id, position) VALUES (200, NULL)"),
                    [],
                )
                .unwrap();
        }
        // A coinbase note mined at 150 (immature until target height 250), then an ordinary
        // note mined at 160 (40 confirmations at the tip).
        insert_ironwood_note(&db, 150, 0, 0, COINBASE_VALUE);
        insert_ironwood_note(&db, 160, 1, 1, PAYMENT_VALUE);

        let select = |target: u32, value: u64| {
            db.select_spendable_notes(
                account,
                TargetValue::AtLeast(zat(value)),
                &[ShieldedPool::Ironwood],
                h(target).into(),
                ConfirmationsPolicy::MIN,
                &[],
                LockFilter::Unfiltered,
            )
            .map(|notes| {
                notes
                    .ironwood()
                    .iter()
                    .map(|n| u64::from(n.note_value().unwrap()))
                    .collect::<Vec<_>>()
            })
            .map_err(|e| e.to_string())
        };
        // Control: asking for more than the coinbase note reaches the ordinary note.
        assert_eq!(
            select(201, COINBASE_VALUE + 1),
            Ok(vec![PAYMENT_VALUE]),
            "control"
        );
        // Asking for less than the (immature) coinbase note must select the ordinary note.
        assert_eq!(select(201, PAYMENT_VALUE), Ok(vec![PAYMENT_VALUE]));
        assert_eq!(
            super::coinbase_mature_sql_condition(&Network::MainNetwork, "t"),
            "1"
        );
    }

    /// The scan ranges queued at [`ScanPriority::Historic`] that cover `height`.
    fn historic_rescan_covers(db: &TestDb<TcashNetwork>, height: u32) -> bool {
        db.conn
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM scan_queue
                 WHERE block_range_start <= :h AND :h < block_range_end AND priority = :p)",
                rusqlite::named_params![
                    ":h": height,
                    ":p": crate::wallet::scanning::priority_code(&ScanPriority::Historic),
                ],
                |row| row.get(0),
            )
            .unwrap()
    }

    /// Audit FC-06 (a), PLAN P49 (2): the wallet hands out at most [`super::PQ3_GAP_LIMIT`]
    /// addresses beyond the last one that received funds, so a wallet restored from the seed
    /// watches every address handed out; a further request is refused, with nothing written,
    /// until one of them receives funds.
    #[test]
    fn pq3_addresses_are_not_handed_out_beyond_the_gap_limit() {
        let params = TcashNetwork::Regtest;
        let seed = SecretVec::new(SEED.to_vec());
        let (_file, mut db) = wallet(params);
        let account = create_account(&mut db, &SEED);
        db.update_chain_tip(h(50)).unwrap();
        let mut handed_out = vec![];
        for _ in 0..super::PQ3_GAP_LIMIT {
            handed_out.push(db.tcash_pq3_generate_address(account, &seed).unwrap());
        }
        let listed = db.tcash_pq3_addresses(account).unwrap();
        let stored = count(&db, "tcash_pq3_addresses");
        let refused = db.tcash_pq3_generate_address(account, &seed).unwrap_err();
        assert!(matches!(
            refused,
            SqliteClientError::TcashPq3(Pq3Error::GapLimitReached)
        ));
        assert!(refused.to_string().contains("listaddresses"), "{refused}");
        assert_eq!(db.tcash_pq3_addresses(account).unwrap(), listed);
        assert_eq!(count(&db, "tcash_pq3_addresses"), stored);

        // A wallet restored from the seed watches the last address handed out.
        let last = handed_out.last().unwrap();
        let (_file2, mut restored) = wallet(params);
        let restored_account = create_account(&mut restored, &SEED);
        restored
            .tcash_pq3_reserve_gap(restored_account, &seed)
            .unwrap();
        assert!(
            restored
                .tcash_pq3_find_address(last.alg(), last.key_hash())
                .unwrap()
                .is_some()
        );

        // Once index 5 has received funds, five more can be handed out (up to 5 + 20).
        let deposit = tcash_tx(
            None,
            vec![OutPoint::new([9; 32], 0)],
            vec![pq_out(PAYMENT_VALUE, &handed_out[5])],
            100,
        );
        store(&mut db, &deposit, Some(20));
        for index in super::PQ3_GAP_LIMIT..=super::PQ3_GAP_LIMIT + 5 {
            assert_eq!(
                db.tcash_pq3_generate_address(account, &seed)
                    .unwrap()
                    .index(),
                index
            );
        }
        assert!(matches!(
            db.tcash_pq3_generate_address(account, &seed),
            Err(SqliteClientError::TcashPq3(Pq3Error::GapLimitReached))
        ));
    }

    /// Audit FC-06 (b): extending the gap because an address near its end received funds
    /// queues the account's blocks for scanning again, so an output paid in an already scanned
    /// block to an address that was beyond the gap then is found. Extending it because this
    /// wallet handed out addresses queues nothing.
    #[test]
    fn an_output_beyond_the_gap_is_found_once_the_gap_reaches_it() {
        let params = TcashNetwork::Regtest;
        let (_file, mut db) = wallet(params);
        let account = create_account(&mut db, &SEED);
        let seed = SecretVec::new(SEED.to_vec());
        db.update_chain_tip(h(50)).unwrap();
        assert_eq!(
            db.tcash_pq3_reserve_gap(account, &seed).unwrap(),
            super::PQ3_GAP_LIMIT
        );
        // The chain is scanned: nothing is queued below the tip.
        db.conn
            .execute(
                "UPDATE scan_queue SET priority = :p",
                rusqlite::named_params![
                    ":p": crate::wallet::scanning::priority_code(&ScanPriority::Scanned)
                ],
            )
            .unwrap();

        let key = |index| {
            let k = pq3_keys::derive_signing_key(&params, &SEED, zip32::AccountId::ZERO, index)
                .unwrap();
            pq::TxOut::new(zat(PAYMENT_VALUE), k.alg(), k.key_hash())
        };
        // Before the restore the owner had handed out indexes 0..=25; 25 was paid at height
        // 11 and 5 at height 12. The restored wallet scans both blocks watching 0..=19.
        let txs: Vec<_> = [(1u8, 25u32), (2, 5)]
            .into_iter()
            .map(|(n, index)| {
                tcash_tx(None, vec![OutPoint::new([n; 32], 0)], vec![key(index)], 100)
            })
            .collect();
        for (n, tx) in (1u32..).zip(&txs) {
            store(&mut db, tx, Some(10 + n));
        }
        assert!(!historic_rescan_covers(&db, 11));
        // The next seed use extends the gap to 5 + 20 = 25 and queues the blocks again.
        assert_eq!(db.tcash_pq3_reserve_gap(account, &seed).unwrap(), 6);
        assert!(historic_rescan_covers(&db, 11) && historic_rescan_covers(&db, 50));
        // Scanning them again finds the output at index 25.
        for (n, tx) in (1u32..).zip(&txs) {
            store(&mut db, tx, Some(10 + n));
        }
        let found = db.tcash_pq3_unspent_outputs(account, None, h(51)).unwrap();
        assert_eq!(
            found
                .iter()
                .map(|o| o.address().index())
                .collect::<Vec<_>>(),
            vec![25, 5]
        );

        // Index 25 received funds, so the gap extends to 45, and 26..=45 may have been handed
        // out elsewhere: the blocks are queued again.
        assert_eq!(
            db.tcash_pq3_reserve_gap(account, &seed).unwrap(),
            super::PQ3_GAP_LIMIT
        );
        assert!(historic_rescan_covers(&db, 11));
        // Handing out addresses extends the gap without queuing a rescan.
        db.conn
            .execute(
                "UPDATE scan_queue SET priority = :p",
                rusqlite::named_params![
                    ":p": crate::wallet::scanning::priority_code(&ScanPriority::Scanned)
                ],
            )
            .unwrap();
        let before = count(&db, "tcash_pq3_addresses");
        db.tcash_pq3_generate_address(account, &seed).unwrap();
        assert_eq!(count(&db, "tcash_pq3_addresses"), before + 1);
        assert!(!historic_rescan_covers(&db, 11));
    }

    /// Audit FC-05 (regression; fixed by WR2-15): history is not scanned in height order, so
    /// the transaction that spends a wallet PQ3 output can be stored before the one that
    /// created it; the output must not then be reported unspent.
    #[test]
    fn audit_fc05_a_spend_scanned_before_its_output_is_applied() {
        let params = TcashNetwork::Regtest;
        let (_file, mut db) = wallet(params);
        let account = create_account(&mut db, &SEED);
        let seed = SecretVec::new(SEED.to_vec());
        let a = db.tcash_pq3_generate_address(account, &seed).unwrap();
        db.update_chain_tip(h(50)).unwrap();

        // On chain: `pay` (height 20) pays the wallet; `spend` (height 30) spends that output
        // to a stranger.
        let pay = tcash_tx(
            None,
            vec![OutPoint::new([9; 32], 0)],
            vec![pq_out(PAYMENT_VALUE, &a)],
            100,
        );
        let spend = tcash_tx(
            None,
            vec![OutPoint::new(*pay.txid().as_ref(), 0)],
            vec![stranger_out(PAYMENT_VALUE - SPEND_FEE)],
            100,
        );
        // The wallet scans the later block first.
        store(&mut db, &spend, Some(30));
        store(&mut db, &pay, Some(20));

        let unspent = db.tcash_pq3_unspent_outputs(account, None, h(51)).unwrap();
        assert!(
            unspent.is_empty(),
            "an output spent on chain at height 30 is reported unspent: {:?}",
            unspent.iter().map(|o| o.outpoint()).collect::<Vec<_>>()
        );
        assert_eq!(
            db.tcash_pq3_balance(account, h(51), 1).unwrap(),
            super::Pq3Balance::from_parts(Zatoshis::ZERO, Zatoshis::ZERO, Zatoshis::ZERO)
        );
    }

    /// Audit FC-07 (regression; fixed by WR2-1): a wallet holding an Ironwood coinbase note
    /// younger than 100 blocks can still list its unspent notes (`z_listunspent`).
    #[cfg(feature = "orchard")]
    #[test]
    fn audit_fc07_unspent_notes_are_listed_with_an_immature_coinbase_note() {
        let (_file, mut db) = wallet(TcashNetwork::Regtest);
        let account = create_account(&mut db, &SEED);
        db.update_chain_tip(h(200)).unwrap();
        // A coinbase note (first transaction of block 10).
        insert_ironwood_note(&db, 10, 0, 0, COINBASE_VALUE);
        assert_eq!(count(&db, "ironwood_received_notes"), 1);

        let list = |target: u32| {
            db.select_unspent_notes(
                account,
                &[ShieldedPool::Ironwood],
                h(target).into(),
                &[],
                LockFilter::Unfiltered,
            )
            .map(|notes| notes.ironwood().len())
            .map_err(|e| e.to_string())
        };
        // Mature (100 confirmations at target height 110): the listing works.
        assert_eq!(list(110), Ok(1));
        // Immature (99 confirmations): the note is still listed (it is unspent).
        assert_eq!(list(109), Ok(1));
    }

    /// Coordinator review of FC-06a: only default unified addresses at wallet-chosen indices
    /// share a PQ3 receiver. Explicitly requested receivers get the next PQ3 index each time
    /// (subject to the gap limit) and are never shared; a caller-chosen diversifier index `d`
    /// gets the PQ3 address at `PQ3_EXPLICIT_INDEX_BASE + d`, outside the gap limit, watched,
    /// the same in a wallet restored from the seed, and queues no rescan. Indices from
    /// `PQ3_EXPLICIT_INDEX_BASE` up are refused.
    #[test]
    fn explicit_pq3_receivers_are_never_shared() {
        let params = TcashNetwork::Regtest;
        let (_file, mut db) = wallet(params);
        let account = create_account(&mut db, &SEED);
        let seed = SecretVec::new(SEED.to_vec());
        db.update_chain_tip(h(50)).unwrap();
        let ua = |db: &mut TestDb<TcashNetwork>, choice: Pq3ReceiverChoice, name: &str| {
            db.tcash_pq3_generate_unified_address(account, &seed, choice, name, |a| {
                Ok::<_, SqliteClientError>(format!("{name}+pq3-{}", a.index()))
            })
            .map(|(a, _)| a)
        };
        let default = ua(&mut db, SharedDefault, "d1").unwrap();
        // Explicit receivers at wallet-chosen indices: a new index each, never shared, and a
        // later default address does not share them either.
        let explicit = ua(&mut db, Next, "e1").unwrap();
        assert!(explicit.index() > default.index());
        let explicit2 = ua(&mut db, Next, "e2").unwrap();
        assert!(explicit2.index() > explicit.index());
        assert_eq!(ua(&mut db, SharedDefault, "d2").unwrap(), default);

        // Caller-chosen indices: the PQ3 address at the base + the index.
        let mark_scanned = |db: &TestDb<TcashNetwork>| {
            db.conn
                .execute(
                    "UPDATE scan_queue SET priority = :p",
                    rusqlite::named_params![
                        ":p": crate::wallet::scanning::priority_code(&ScanPriority::Scanned)
                    ],
                )
                .unwrap();
        };
        mark_scanned(&db);
        let at7 = ua(&mut db, AtDiversifierIndex(7u32.into()), "x7").unwrap();
        assert_eq!(at7.index(), PQ3_EXPLICIT_INDEX_BASE + 7);
        // Deriving it queues no rescan (one is requested explicitly after a restore).
        assert!(!historic_rescan_covers(&db, 11));
        // Watched: a deposit to it is found.
        let deposit = tcash_tx(
            None,
            vec![OutPoint::new([9; 32], 0)],
            vec![pq_out(PAYMENT_VALUE, &at7)],
            100,
        );
        store(&mut db, &deposit, Some(20));
        assert_eq!(
            db.tcash_pq3_unspent_outputs(account, None, h(51))
                .unwrap()
                .iter()
                .map(|o| o.address().index())
                .collect::<Vec<_>>(),
            vec![PQ3_EXPLICIT_INDEX_BASE + 7]
        );
        // Not subject to the gap limit, and not counted in it: many caller-chosen indices
        // with nothing paid, and the wallet still hands out its own next address.
        for d in 100u32..130 {
            ua(&mut db, AtDiversifierIndex(d.into()), &format!("x{d}")).unwrap();
        }
        assert!(
            db.tcash_pq3_generate_address(account, &seed)
                .unwrap()
                .index()
                < 20
        );
        // The same index again, under another wallet address, gives the same receiver.
        mark_scanned(&db);
        assert_eq!(
            ua(&mut db, AtDiversifierIndex(7u32.into()), "x7-again").unwrap(),
            at7
        );
        assert!(!historic_rescan_covers(&db, 11));
        // Out of range.
        assert!(matches!(
            ua(
                &mut db,
                AtDiversifierIndex(PQ3_EXPLICIT_INDEX_BASE.into()),
                "too-far"
            ),
            Err(SqliteClientError::TcashPq3(
                Pq3Error::DiversifierIndexOutOfRange
            ))
        ));

        // A wallet restored from the seed derives the same receiver for the same index.
        let (_file2, mut restored) = wallet(params);
        let restored_account = create_account(&mut restored, &SEED);
        let again = restored
            .tcash_pq3_generate_unified_address(
                restored_account,
                &seed,
                AtDiversifierIndex(7u32.into()),
                "x7",
                |a| Ok::<_, SqliteClientError>(format!("x7+pq3-{}", a.index())),
            )
            .unwrap()
            .0;
        assert_eq!(
            (again.alg(), again.key_hash(), again.index()),
            (at7.alg(), at7.key_hash(), at7.index())
        );
    }

    /// Review of audit FC-06: only a mined payment moves the gap limit. A payment seen only in
    /// the mempool (or later expired or rolled back) is not on chain, so a seed restore would
    /// not find it, nor addresses beyond the gap it would have opened.
    #[test]
    fn only_mined_payments_extend_the_hand_out_limit() {
        let params = TcashNetwork::Regtest;
        let seed = SecretVec::new(SEED.to_vec());
        let (_file, mut db) = wallet(params);
        let account = create_account(&mut db, &SEED);
        db.update_chain_tip(h(50)).unwrap();
        let mut handed_out = vec![];
        for _ in 0..super::PQ3_GAP_LIMIT {
            handed_out.push(db.tcash_pq3_generate_address(account, &seed).unwrap());
        }
        let deposit = tcash_tx(
            None,
            vec![OutPoint::new([9; 32], 0)],
            vec![pq_out(PAYMENT_VALUE, &handed_out[5])],
            100,
        );
        // Unmined: still refused.
        store(&mut db, &deposit, None);
        assert!(matches!(
            db.tcash_pq3_generate_address(account, &seed),
            Err(SqliteClientError::TcashPq3(Pq3Error::GapLimitReached))
        ));
        // Mined: allowed.
        store(&mut db, &deposit, Some(20));
        assert_eq!(
            db.tcash_pq3_generate_address(account, &seed)
                .unwrap()
                .index(),
            super::PQ3_GAP_LIMIT
        );
        // Rolled back by a reorganization: refused again beyond what is mined.
        truncate(&mut db, params, h(19));
        for _ in 0..5 {
            assert!(matches!(
                db.tcash_pq3_generate_address(account, &seed),
                Err(SqliteClientError::TcashPq3(Pq3Error::GapLimitReached))
            ));
        }
    }

    /// Review of audit FC-06: an account is reported short of its PQ3 gap when a payment to an
    /// address near the end of the watched range is stored, so that the wallet can top the gap
    /// up (it needs the seed) without waiting for another use of the seed.
    #[test]
    fn accounts_short_of_the_gap_are_reported_after_a_payment_near_its_end() {
        let params = TcashNetwork::Regtest;
        let seed = SecretVec::new(SEED.to_vec());
        let (_file, mut db) = wallet(params);
        let account = create_account(&mut db, &SEED);
        db.update_chain_tip(h(50)).unwrap();
        // Before any reservation: short.
        assert_eq!(db.tcash_pq3_accounts_short_of_gap().unwrap(), vec![account]);
        db.tcash_pq3_reserve_gap(account, &seed).unwrap();
        assert!(db.tcash_pq3_accounts_short_of_gap().unwrap().is_empty());
        // A payment to index 15 (watched, not handed out) is found by scanning.
        let k = pq3_keys::derive_signing_key(&params, &SEED, zip32::AccountId::ZERO, 15).unwrap();
        let tx = tcash_tx(
            None,
            vec![OutPoint::new([3; 32], 0)],
            vec![pq::TxOut::new(zat(PAYMENT_VALUE), k.alg(), k.key_hash())],
            100,
        );
        store(&mut db, &tx, Some(12));
        assert_eq!(db.tcash_pq3_accounts_short_of_gap().unwrap(), vec![account]);
        assert_eq!(db.tcash_pq3_reserve_gap(account, &seed).unwrap(), 16);
        assert!(db.tcash_pq3_accounts_short_of_gap().unwrap().is_empty());
        // Zcash networks have no PQ3.
        let (_file2, mut zcash) = wallet(Network::TestNetwork);
        create_account(&mut zcash, &SEED);
        assert!(zcash.tcash_pq3_accounts_short_of_gap().unwrap().is_empty());
    }

    /// Review of audit FC-06: a unified address handed out at an explicit diversifier index
    /// before PQ3 receivers were derived from the index carries a receiver from the wallet's
    /// own sequence. Without a restore it keeps working: requesting the index again returns the
    /// recorded address and receiver, deposits to that receiver are found, and default
    /// addresses never share it (migrated rows are not shareable).
    #[test]
    fn explicit_addresses_handed_out_before_keep_their_pq3_receiver() {
        let params = TcashNetwork::Regtest;
        let (_file, mut db) = wallet(params);
        let account = create_account(&mut db, &SEED);
        let seed = SecretVec::new(SEED.to_vec());
        db.update_chain_tip(h(50)).unwrap();
        // As recorded before: the next sequential PQ3 index, not shareable.
        let (old, old_encoding) = db
            .tcash_pq3_generate_unified_address(account, &seed, Next, "x7", |a| {
                Ok::<_, SqliteClientError>(format!("x7+pq3-{}", a.index()))
            })
            .unwrap();
        assert!(old.index() < PQ3_EXPLICIT_INDEX_BASE);
        // After the upgrade, the bridge requests index 7 again (same wallet address).
        let again = db
            .tcash_pq3_generate_unified_address(
                account,
                &seed,
                AtDiversifierIndex(7u32.into()),
                "x7",
                |_| Err(SqliteClientError::CorruptedData("not encoded again".into())),
            )
            .unwrap();
        assert_eq!(again, (old.clone(), old_encoding));
        // A default address does not share it.
        let default = db
            .tcash_pq3_generate_unified_address(account, &seed, SharedDefault, "d", |a| {
                Ok::<_, SqliteClientError>(format!("d+pq3-{}", a.index()))
            })
            .unwrap()
            .0;
        assert_ne!(default, old);
        // Deposits to it are found.
        let deposit = tcash_tx(
            None,
            vec![OutPoint::new([9; 32], 0)],
            vec![pq_out(PAYMENT_VALUE, &old)],
            100,
        );
        store(&mut db, &deposit, Some(20));
        assert_eq!(
            db.tcash_pq3_unspent_outputs(account, None, h(51))
                .unwrap()
                .iter()
                .map(|o| o.address().clone())
                .collect::<Vec<_>>(),
            vec![old]
        );
    }
}
