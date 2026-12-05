//! Building TCASH transactions that spend post-quantum transparent (PQ3) outputs (PLAN P36).
//!
//! PQ3 inputs are signed with SLH-DSA by the transaction builder, which verifies every PQ3
//! signature before releasing the transaction (PLAN-PQ3-SPEC §5.3). This module chooses the
//! inputs, applies the wallet rules for PQ3 funds and computes the change:
//!
//! - a transaction that spends a coinbase output pays only Ironwood (PLAN P6: transparent
//!   coinbase must be spent into a shielded pool), change included;
//! - no PQ3 output, payment or change, is below the PQ3 relay dust limit
//!   ([`TCASH_PQ3_DUST_THRESHOLD`], PLAN P30); change that would be dust goes to Ironwood;
//! - the fee is the ZIP 317 fee of the TCASH networks (400 zatoshis per logical action, 53
//!   actions per PQ3 input; PLAN P26, PLAN-PQ3-SPEC §7), computed by the builder.

use core::fmt;

use rand_core::{CryptoRng, Rng};
use sapling::prover::{OutputProver, SpendProver};
use transparent::{address::TransparentAddress, bundle::OutPoint, pq};
use zcash_primitives::transaction::{
    Transaction,
    builder::{BuildConfig, Builder, BundlePadding, Error as BuilderError},
    fees::{
        self as primitive_fees,
        zip317::{FeeError as Zip317FeeError, FeeRule},
    },
};
use zcash_protocol::{
    consensus::{self, BlockHeight},
    memo::MemoBytes,
    value::{BalanceError, Zatoshis},
};

/// The number of ZIP 317 logical actions of one PQ3 input: `⌈7,930 / 150⌉`.
#[cfg(test)]
const PQ3_INPUT_ACTIONS: u64 = 53;

/// The ratio of an output's value to the fee of spending it below which the output is dust
/// (the relay rule's "spending it costs more than a third of its value").
#[cfg(test)]
const DUST_FEE_RATIO: u64 = 3;

/// The PQ3 relay dust limit (PLAN P30), defined with input selection, which also enforces it.
/// The derivation is checked by a test.
pub use super::input_selection::TCASH_PQ3_DUST_THRESHOLD;

/// The most PQ3 inputs one transaction may spend: each is 7,930 bytes, and a transaction must
/// fit a 2,000,000-byte block with room for its other parts.
pub const MAX_PQ3_INPUTS: usize = 200;

/// Whether a PQ3 output was created by a coinbase transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pq3InputOrigin {
    /// Paid by a coinbase transaction (PLAN P6 applies to its spend).
    Coinbase,
    /// Paid by an ordinary transaction.
    Regular,
}

/// A wallet PQ3 output that may be spent.
#[derive(Clone, Debug)]
pub struct Pq3SpendCandidate {
    outpoint: OutPoint,
    txout: pq::TxOut,
    origin: Pq3InputOrigin,
}

impl Pq3SpendCandidate {
    /// Constructs a candidate from the output's outpoint, contents and origin.
    pub fn from_parts(outpoint: OutPoint, txout: pq::TxOut, origin: Pq3InputOrigin) -> Self {
        Self {
            outpoint,
            txout,
            origin,
        }
    }

    /// The outpoint of the output.
    pub fn outpoint(&self) -> &OutPoint {
        &self.outpoint
    }

    /// The output's value, algorithm and key hash.
    pub fn txout(&self) -> &pq::TxOut {
        &self.txout
    }

    /// Whether the output was paid by a coinbase transaction.
    pub fn origin(&self) -> Pq3InputOrigin {
        self.origin
    }
}

/// The recipient of a payment from PQ3 funds.
#[derive(Clone, Debug)]
pub enum Pq3Recipient {
    /// A PQ3 (`tcpq…`) address.
    Pq3 {
        /// The signature algorithm of the recipient's key.
        alg: pq::Alg,
        /// The recipient's key hash.
        key_hash: pq::KeyHash,
    },
    /// A legacy transparent address.
    Transparent(TransparentAddress),
    /// An Orchard receiver, paid in the Ironwood pool.
    Ironwood {
        /// The receiver.
        address: orchard::Address,
        /// The memo of the output.
        memo: MemoBytes,
    },
}

impl Pq3Recipient {
    fn is_shielded(&self) -> bool {
        matches!(self, Pq3Recipient::Ironwood { .. })
    }
}

/// One payment of a PQ3 spend.
#[derive(Clone, Debug)]
pub struct Pq3Payment {
    recipient: Pq3Recipient,
    value: Zatoshis,
}

impl Pq3Payment {
    /// A payment of `value` to `recipient`.
    pub fn new(recipient: Pq3Recipient, value: Zatoshis) -> Self {
        Self { recipient, value }
    }

    /// The recipient.
    pub fn recipient(&self) -> &Pq3Recipient {
        &self.recipient
    }

    /// The value paid.
    pub fn value(&self) -> Zatoshis {
        self.value
    }
}

/// Where the change of a PQ3 spend goes.
#[derive(Clone, Debug)]
pub struct Pq3ChangeTargets {
    pq3: Option<(pq::Alg, pq::KeyHash)>,
    ironwood: orchard::Address,
}

impl Pq3ChangeTargets {
    /// Change goes to the PQ3 key hash `pq3` when given and allowed (no coinbase input, not
    /// dust), and to the Ironwood receiver `ironwood` otherwise.
    pub fn new(pq3: Option<(pq::Alg, pq::KeyHash)>, ironwood: orchard::Address) -> Self {
        Self { pq3, ironwood }
    }
}

/// Errors from [`build_pq3_transaction`].
#[derive(Debug)]
#[non_exhaustive]
pub enum Pq3SpendError<KE> {
    /// No payment was requested.
    NoPayments,
    /// A coinbase output may be spent only into a shielded pool (PLAN P6): every payment must
    /// be to an Ironwood (Orchard) receiver.
    CoinbaseToNonShielded,
    /// A PQ3 payment is below the relay dust limit [`TCASH_PQ3_DUST_THRESHOLD`].
    DustPayment(Zatoshis),
    /// The spendable PQ3 funds do not cover the payments and the fee.
    InsufficientFunds {
        /// The value available.
        available: Zatoshis,
        /// The value required (payments and fee) with all usable inputs.
        required: Zatoshis,
    },
    /// The payments would need more than [`MAX_PQ3_INPUTS`] inputs.
    TooManyInputs,
    /// An Ironwood output is required but no Ironwood anchor was given.
    AnchorRequired,
    /// The signing key of an input could not be obtained.
    Key(KE),
    /// An arithmetic overflow.
    Balance(BalanceError),
    /// The transaction builder failed.
    Builder(BuilderError<Zip317FeeError>),
    /// The transaction builder failed while signing and proving.
    Build(BuilderError<core::convert::Infallible>),
    /// The built transaction could not be re-encoded.
    Io(std::io::Error),
}

impl<KE: fmt::Display> fmt::Display for Pq3SpendError<KE> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Pq3SpendError::NoPayments => write!(f, "no payment was requested"),
            Pq3SpendError::CoinbaseToNonShielded => write!(
                f,
                "coinbase funds can only be sent to a shielded (Ironwood) address"
            ),
            Pq3SpendError::DustPayment(v) => write!(
                f,
                "a payment of {} zatoshis to a post-quantum transparent address is below the dust limit of {} zatoshis",
                u64::from(*v),
                u64::from(TCASH_PQ3_DUST_THRESHOLD)
            ),
            Pq3SpendError::InsufficientFunds {
                available,
                required,
            } => write!(
                f,
                "insufficient post-quantum transparent funds: {} zatoshis available, {} required",
                u64::from(*available),
                u64::from(*required)
            ),
            Pq3SpendError::TooManyInputs => write!(
                f,
                "the payment needs more than {MAX_PQ3_INPUTS} post-quantum transparent inputs"
            ),
            Pq3SpendError::AnchorRequired => write!(f, "no Ironwood anchor is available"),
            Pq3SpendError::Key(e) => write!(f, "{e}"),
            Pq3SpendError::Balance(e) => write!(f, "{e}"),
            Pq3SpendError::Builder(e) => write!(f, "{e}"),
            Pq3SpendError::Build(e) => write!(f, "{e}"),
            Pq3SpendError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl<KE> From<BalanceError> for Pq3SpendError<KE> {
    fn from(e: BalanceError) -> Self {
        Pq3SpendError::Balance(e)
    }
}

/// How the value left after payments and fee is returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChangeKind {
    None,
    Pq3,
    Ironwood,
}

/// A planned PQ3 spend: how many candidates it spends, its change and its fee.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pq3Plan {
    inputs: usize,
    change: ChangeKind,
    change_value: Zatoshis,
    fee: Zatoshis,
}

impl Pq3Plan {
    /// The number of candidates spent (a prefix of the candidate list).
    pub fn input_count(&self) -> usize {
        self.inputs
    }

    /// Whether the change is returned to the PQ3 change target (a transparent output).
    pub fn has_pq3_change(&self) -> bool {
        self.change == ChangeKind::Pq3
    }

    /// Whether the change is returned to the Ironwood change target.
    pub fn has_ironwood_change(&self) -> bool {
        self.change == ChangeKind::Ironwood
    }

    /// The change value (zero without change).
    pub fn change_value(&self) -> Zatoshis {
        self.change_value
    }

    /// The fee.
    pub fn fee(&self) -> Zatoshis {
        self.fee
    }
}

fn add_payment<P: consensus::Parameters>(
    builder: &mut Builder<P, ()>,
    payment: &Pq3Payment,
    ovk: Option<&orchard::keys::OutgoingViewingKey>,
) -> Result<(), BuilderError<Zip317FeeError>> {
    match &payment.recipient {
        Pq3Recipient::Pq3 { alg, key_hash } => {
            builder.add_pq_output(payment.value, *alg, *key_hash)
        }
        Pq3Recipient::Transparent(addr) => builder
            .add_transparent_output(addr, payment.value)
            .map_err(BuilderError::TransparentBuild),
        Pq3Recipient::Ironwood { address, memo } => {
            builder.add_ironwood_output(ovk.cloned(), *address, payment.value, memo.clone())
        }
    }
}

/// The builder fee of a transaction with `inputs` PQ3 inputs (values irrelevant), `payments`
/// and the given change output.
fn fee_for<P: consensus::Parameters + Clone>(
    params: &P,
    target_height: BlockHeight,
    anchor: Option<orchard::Anchor>,
    inputs: &[Pq3SpendCandidate],
    payments: &[Pq3Payment],
    change: ChangeKind,
    targets: &Pq3ChangeTargets,
) -> Result<Zatoshis, BuilderError<Zip317FeeError>> {
    // The fee depends only on the shape of the transaction, so an empty-tree anchor stands in
    // for the real one, and one placeholder key for every input's key: the builder counts PQ3
    // inputs by their fixed encoded size.
    let mut builder = new_builder(
        params,
        target_height,
        Some(anchor.unwrap_or_else(orchard::Anchor::empty_tree)),
    );
    let placeholder = pq::SigningKey::from_seeds(
        &[0; pq::SLH_DSA_SHA2_128S_SEED_LEN],
        &[0; pq::SLH_DSA_SHA2_128S_SEED_LEN],
        &[0; pq::SLH_DSA_SHA2_128S_SEED_LEN],
    );
    for input in inputs {
        let spent = pq::TxOut::new(
            input.txout.value(),
            placeholder.alg(),
            placeholder.key_hash(),
        );
        builder.add_pq_input(placeholder.clone(), input.outpoint.clone(), spent)?;
    }
    for payment in payments {
        add_payment(&mut builder, payment, None)?;
    }
    match (change, targets.pq3) {
        (ChangeKind::Pq3, Some((alg, key_hash))) => {
            builder.add_pq_output(Zatoshis::ZERO, alg, key_hash)?
        }
        (ChangeKind::Ironwood, _) => builder.add_ironwood_output(
            None,
            targets.ironwood,
            Zatoshis::ZERO,
            MemoBytes::empty(),
        )?,
        _ => (),
    }
    builder
        .get_fee(&FeeRule::standard())
        .map_err(BuilderError::Fee)
}

fn new_builder<P: consensus::Parameters + Clone>(
    params: &P,
    target_height: BlockHeight,
    anchor: Option<orchard::Anchor>,
) -> Builder<P, ()> {
    Builder::new(
        params.clone(),
        target_height,
        BuildConfig::Standard {
            sapling_anchor: None,
            orchard_anchor: None,
            ironwood_anchor: anchor,
            orchard_padding: BundlePadding::DEFAULT,
            ironwood_padding: BundlePadding::DEFAULT,
        },
    )
}

/// Chooses the inputs (the shortest prefix of `candidates` that pays for the payments and the
/// fee) and the change of a PQ3 spend, without signing anything.
///
/// # Errors
///
/// As [`build_pq3_transaction`], except for key, anchor and builder signing errors.
pub fn plan_pq3_spend<P: consensus::Parameters + Clone, KE>(
    params: &P,
    target_height: BlockHeight,
    anchor: Option<orchard::Anchor>,
    candidates: &[Pq3SpendCandidate],
    payments: &[Pq3Payment],
    targets: &Pq3ChangeTargets,
) -> Result<Pq3Plan, Pq3SpendError<KE>> {
    if payments.is_empty() {
        return Err(Pq3SpendError::NoPayments);
    }
    for payment in payments {
        if matches!(payment.recipient, Pq3Recipient::Pq3 { .. })
            && payment.value < TCASH_PQ3_DUST_THRESHOLD
        {
            return Err(Pq3SpendError::DustPayment(payment.value));
        }
    }
    let total_payments = payments
        .iter()
        .try_fold(Zatoshis::ZERO, |acc, p| acc + p.value)
        .ok_or(BalanceError::Overflow)?;

    let mut available = Zatoshis::ZERO;
    let mut required = total_payments;
    for n in 1..=candidates.len() {
        if n > MAX_PQ3_INPUTS {
            return Err(Pq3SpendError::TooManyInputs);
        }
        let inputs = &candidates[..n];
        available = (available + inputs[n - 1].txout.value()).ok_or(BalanceError::Overflow)?;
        let coinbase = inputs.iter().any(|i| i.origin == Pq3InputOrigin::Coinbase);
        if coinbase && !payments.iter().all(|p| p.recipient.is_shielded()) {
            return Err(Pq3SpendError::CoinbaseToNonShielded);
        }
        let fee = |change| {
            fee_for(
                params,
                target_height,
                anchor,
                inputs,
                payments,
                change,
                targets,
            )
            .map_err(Pq3SpendError::Builder)
        };

        let fee_none = fee(ChangeKind::None)?;
        required = (total_payments + fee_none).ok_or(BalanceError::Overflow)?;
        let Some(excess) = available - required else {
            continue;
        };
        if excess == Zatoshis::ZERO {
            return Ok(Pq3Plan {
                inputs: n,
                change: ChangeKind::None,
                change_value: Zatoshis::ZERO,
                fee: fee_none,
            });
        }
        // PQ3 change, back to the source key, when allowed and not dust.
        if !coinbase && targets.pq3.is_some() {
            let fee_pq3 = fee(ChangeKind::Pq3)?;
            if let Some(change) = (total_payments + fee_pq3)
                .and_then(|r| available - r)
                .filter(|change| *change >= TCASH_PQ3_DUST_THRESHOLD)
            {
                return Ok(Pq3Plan {
                    inputs: n,
                    change: ChangeKind::Pq3,
                    change_value: change,
                    fee: fee_pq3,
                });
            }
        }
        // Otherwise Ironwood change; if even that leaves nothing, the excess is part of the fee.
        let fee_ironwood = fee(ChangeKind::Ironwood)?;
        return Ok(
            match (total_payments + fee_ironwood).and_then(|r| available - r) {
                Some(change) if change > Zatoshis::ZERO => Pq3Plan {
                    inputs: n,
                    change: ChangeKind::Ironwood,
                    change_value: change,
                    fee: fee_ironwood,
                },
                _ => Pq3Plan {
                    inputs: n,
                    change: ChangeKind::None,
                    change_value: Zatoshis::ZERO,
                    fee: (fee_none + excess).ok_or(BalanceError::Overflow)?,
                },
            },
        );
    }
    Err(Pq3SpendError::InsufficientFunds {
        available,
        required,
    })
}

/// The fee a plan fixed: the ZIP 317 fee, plus any remainder too small to return as change.
struct PlannedFee(Zatoshis);

impl primitive_fees::FeeRule for PlannedFee {
    type Error = core::convert::Infallible;

    fn fee_required<P: consensus::Parameters>(
        &self,
        _params: &P,
        _target_height: BlockHeight,
        _transparent_input_sizes: impl IntoIterator<Item = primitive_fees::transparent::InputSize>,
        _transparent_output_sizes: impl IntoIterator<Item = usize>,
        _sapling_input_count: usize,
        _sapling_output_count: usize,
        _orchard_action_count: usize,
        _ironwood_action_count: usize,
    ) -> Result<Zatoshis, Self::Error> {
        Ok(self.0)
    }
}

/// A built PQ3 spend.
#[derive(Debug)]
pub struct Pq3Spend {
    transaction: Transaction,
    spent: Vec<Pq3SpendCandidate>,
    fee: Zatoshis,
}

impl Pq3Spend {
    /// The signed transaction.
    pub fn transaction(&self) -> &Transaction {
        &self.transaction
    }

    /// The PQ3 outputs it spends.
    pub fn spent(&self) -> &[Pq3SpendCandidate] {
        &self.spent
    }

    /// The fee it pays.
    pub fn fee(&self) -> Zatoshis {
        self.fee
    }
}

/// Builds and signs a TCASH transaction that pays `payments` from PQ3 outputs.
///
/// `candidates` are the spendable outputs in order of preference; the shortest prefix that
/// pays for the payments and the fee is spent. `signing_key` returns the PQ3 signing key of an
/// output's key hash. `anchor` is the Ironwood anchor, required if the transaction has an
/// Ironwood output (a payment or change). `ovk` is used to encrypt Ironwood outputs for the
/// sender. The builder verifies every PQ3 signature before returning.
///
/// # Errors
///
/// See [`Pq3SpendError`]; nothing is signed unless the plan is valid.
#[allow(clippy::too_many_arguments)]
pub fn build_pq3_transaction<P, R, SP, OP, KE>(
    params: &P,
    target_height: BlockHeight,
    anchor: Option<orchard::Anchor>,
    candidates: &[Pq3SpendCandidate],
    payments: &[Pq3Payment],
    targets: &Pq3ChangeTargets,
    ovk: Option<&orchard::keys::OutgoingViewingKey>,
    mut signing_key: impl FnMut(&pq::TxOut) -> Result<pq::SigningKey, KE>,
    rng: R,
    spend_prover: &SP,
    output_prover: &OP,
) -> Result<Pq3Spend, Pq3SpendError<KE>>
where
    P: consensus::Parameters + Clone,
    R: Rng + CryptoRng,
    SP: SpendProver,
    OP: OutputProver,
{
    let plan =
        plan_pq3_spend::<P, KE>(params, target_height, anchor, candidates, payments, targets)?;
    let needs_anchor =
        plan.change == ChangeKind::Ironwood || payments.iter().any(|p| p.recipient.is_shielded());
    if needs_anchor && anchor.is_none() {
        return Err(Pq3SpendError::AnchorRequired);
    }

    let inputs = &candidates[..plan.inputs];
    let mut builder = new_builder(params, target_height, anchor);
    for input in inputs {
        let key = signing_key(&input.txout).map_err(Pq3SpendError::Key)?;
        builder
            .add_pq_input(key, input.outpoint.clone(), input.txout.clone())
            .map_err(Pq3SpendError::Builder)?;
    }
    for payment in payments {
        add_payment(&mut builder, payment, ovk).map_err(Pq3SpendError::Builder)?;
    }
    match plan.change {
        ChangeKind::None => (),
        ChangeKind::Pq3 => {
            let (alg, key_hash) = targets.pq3.expect("planned only with a PQ3 change target");
            builder
                .add_pq_output(plan.change_value, alg, key_hash)
                .map_err(Pq3SpendError::Builder)?
        }
        ChangeKind::Ironwood => builder
            .add_ironwood_output(
                ovk.cloned(),
                targets.ironwood,
                plan.change_value,
                MemoBytes::empty(),
            )
            .map_err(Pq3SpendError::Builder)?,
    }

    // The plan fixed the fee (the ZIP 317 fee, plus any excess too small to return as change).
    let fee_rule = PlannedFee(plan.fee);
    let built = builder
        .build(
            &transparent::builder::TransparentSigningSet::new(),
            &[],
            &[],
            rng,
            spend_prover,
            output_prover,
            &fee_rule,
        )
        .map_err(Pq3SpendError::Build)?;
    // `BuildResult` lends its transaction; an owned copy is read back from its encoding.
    let tx = built.transaction();
    let mut bytes = vec![];
    tx.write(&mut bytes)
        .and_then(|()| Transaction::read(&bytes[..], tx.consensus_branch_id()))
        .map_err(Pq3SpendError::Io)
        .map(|transaction| Pq3Spend {
            transaction,
            spent: inputs.to_vec(),
            fee: plan.fee,
        })
}

/// The value that sweeping all of `inputs` into one payment to `to` (with no change) pays to
/// `to`, and the fee: the sum of the inputs less the ZIP 317 fee.
///
/// # Errors
///
/// [`Pq3SpendError::InsufficientFunds`] if the inputs do not cover the fee (or, for a PQ3
/// recipient, leave less than the dust limit); [`Pq3SpendError::CoinbaseToNonShielded`] for a
/// coinbase input and a non-Ironwood `to`; [`Pq3SpendError::TooManyInputs`].
pub fn pq3_sweep_value<P: consensus::Parameters + Clone, KE>(
    params: &P,
    target_height: BlockHeight,
    inputs: &[Pq3SpendCandidate],
    to: &Pq3Recipient,
) -> Result<(Zatoshis, Zatoshis), Pq3SpendError<KE>> {
    if inputs.len() > MAX_PQ3_INPUTS {
        return Err(Pq3SpendError::TooManyInputs);
    }
    if !to.is_shielded() && inputs.iter().any(|i| i.origin == Pq3InputOrigin::Coinbase) {
        return Err(Pq3SpendError::CoinbaseToNonShielded);
    }
    let available = inputs
        .iter()
        .try_fold(Zatoshis::ZERO, |acc, i| acc + i.txout.value())
        .ok_or(BalanceError::Overflow)?;
    let placeholder = [Pq3Payment::new(to.clone(), Zatoshis::ZERO)];
    // The change target is unused (no change), so any receiver stands in for it.
    let targets = Pq3ChangeTargets::new(None, placeholder_ironwood_receiver());
    let fee = fee_for(
        params,
        target_height,
        None,
        inputs,
        &placeholder,
        ChangeKind::None,
        &targets,
    )
    .map_err(Pq3SpendError::Builder)?;
    let value = (available - fee).ok_or(Pq3SpendError::InsufficientFunds {
        available,
        required: fee,
    })?;
    let minimum = match to {
        Pq3Recipient::Pq3 { .. } => TCASH_PQ3_DUST_THRESHOLD,
        _ => Zatoshis::const_from_u64(1),
    };
    if value < minimum {
        return Err(Pq3SpendError::InsufficientFunds {
            available,
            required: (fee + minimum).ok_or(BalanceError::Overflow)?,
        });
    }
    Ok((value, fee))
}

/// An Orchard receiver used only to shape fee estimates (never paid).
fn placeholder_ironwood_receiver() -> orchard::Address {
    let sk: orchard::keys::SpendingKey =
        Option::from(orchard::keys::SpendingKey::from_bytes([0; 32]))
            .expect("the all-zero Orchard spending key is valid");
    orchard::keys::FullViewingKey::from(&sk).address_at(0u32, orchard::keys::Scope::External)
}

#[cfg(test)]
mod tests {
    use rand::{rand_core::UnwrapErr, rngs::SysRng};
    use transparent::{bundle::OutPoint, pq};
    use zcash_proofs::prover::LocalTxProver;
    use zcash_protocol::{
        consensus::{BlockHeight, Network, TcashNetwork},
        value::Zatoshis,
    };

    use super::{
        ChangeKind, Pq3ChangeTargets, Pq3InputOrigin, Pq3Payment, Pq3Recipient, Pq3SpendCandidate,
        Pq3SpendError, TCASH_PQ3_DUST_THRESHOLD, build_pq3_transaction,
        placeholder_ironwood_receiver, plan_pq3_spend, pq3_sweep_value,
    };

    const PARAMS: TcashNetwork = TcashNetwork::Regtest;
    /// A height at which TcashPq is active on TCASH Regtest.
    const TARGET: u32 = 10;
    /// The ZIP 317 fee of one PQ3 input and up to three PQ3 outputs: 53 actions × 400.
    const ONE_INPUT_FEE: u64 = 21_200;
    /// The same with an Ironwood bundle (2 actions) added.
    const ONE_INPUT_IRONWOOD_FEE: u64 = 22_000;

    type E = core::convert::Infallible;

    fn key(seed: u8) -> pq::SigningKey {
        pq::SigningKey::from_seeds(&[seed; 16], &[seed; 16], &[seed; 16])
    }

    fn zat(v: u64) -> Zatoshis {
        Zatoshis::const_from_u64(v)
    }

    fn candidate(owner: &pq::SigningKey, value: u64, origin: Pq3InputOrigin) -> Pq3SpendCandidate {
        Pq3SpendCandidate::from_parts(
            OutPoint::new([value as u8; 32], 0),
            pq::TxOut::new(zat(value), owner.alg(), owner.key_hash()),
            origin,
        )
    }

    fn to_pq3(owner: &pq::SigningKey, value: u64) -> Pq3Payment {
        Pq3Payment::new(
            Pq3Recipient::Pq3 {
                alg: owner.alg(),
                key_hash: owner.key_hash(),
            },
            zat(value),
        )
    }

    fn to_ironwood(value: u64) -> Pq3Payment {
        Pq3Payment::new(
            Pq3Recipient::Ironwood {
                address: placeholder_ironwood_receiver(),
                memo: zcash_protocol::memo::MemoBytes::empty(),
            },
            zat(value),
        )
    }

    fn targets(owner: &pq::SigningKey) -> Pq3ChangeTargets {
        Pq3ChangeTargets::new(
            Some((owner.alg(), owner.key_hash())),
            placeholder_ironwood_receiver(),
        )
    }

    fn h() -> BlockHeight {
        BlockHeight::from_u32(TARGET)
    }

    /// An ordinary PQ3 transfer pays 53 actions and returns its change to the source key; a
    /// coinbase input forces every output, change included, into Ironwood (P6).
    #[test]
    fn plans_follow_fees_change_and_p6() {
        let me = key(1);
        let them = key(2);
        let regular = [candidate(&me, 1_000_000, Pq3InputOrigin::Regular)];
        let plan = plan_pq3_spend::<_, E>(
            &PARAMS,
            h(),
            None,
            &regular,
            &[to_pq3(&them, 300_000)],
            &targets(&me),
        )
        .unwrap();
        assert_eq!(plan.input_count(), 1);
        assert_eq!(plan.fee(), zat(ONE_INPUT_FEE));
        assert!(plan.has_pq3_change());
        assert_eq!(
            plan.change_value(),
            zat(1_000_000 - 300_000 - ONE_INPUT_FEE)
        );

        // Change that would be PQ3 dust goes to Ironwood instead.
        let near = 1_000_000 - ONE_INPUT_IRONWOOD_FEE - 1_000;
        let plan = plan_pq3_spend::<_, E>(
            &PARAMS,
            h(),
            None,
            &regular,
            &[to_pq3(&them, near)],
            &targets(&me),
        )
        .unwrap();
        assert!(plan.has_ironwood_change());
        assert_eq!(plan.change_value(), zat(1_000));
        assert_eq!(plan.fee(), zat(ONE_INPUT_IRONWOOD_FEE));

        // Exact payment: no change.
        let exact = 1_000_000 - ONE_INPUT_FEE;
        let plan = plan_pq3_spend::<_, E>(
            &PARAMS,
            h(),
            None,
            &regular,
            &[to_pq3(&them, exact)],
            &targets(&me),
        )
        .unwrap();
        assert_eq!(plan.change, ChangeKind::None);

        // P6: a coinbase input may pay only Ironwood, and its change goes to Ironwood.
        let coinbase = [candidate(&me, 1_000_000, Pq3InputOrigin::Coinbase)];
        assert!(matches!(
            plan_pq3_spend::<_, E>(
                &PARAMS,
                h(),
                None,
                &coinbase,
                &[to_pq3(&them, 300_000)],
                &targets(&me)
            ),
            Err(Pq3SpendError::CoinbaseToNonShielded)
        ));
        let plan = plan_pq3_spend::<_, E>(
            &PARAMS,
            h(),
            None,
            &coinbase,
            &[to_ironwood(300_000)],
            &targets(&me),
        )
        .unwrap();
        assert!(plan.has_ironwood_change());
        assert!(!plan.has_pq3_change());
        assert_eq!(plan.fee(), zat(ONE_INPUT_IRONWOOD_FEE));
        // Sweeping coinbase: everything less the fee to one Ironwood output.
        assert_eq!(
            pq3_sweep_value::<_, E>(&PARAMS, h(), &coinbase, &to_ironwood(0).recipient).unwrap(),
            (
                zat(1_000_000 - ONE_INPUT_IRONWOOD_FEE),
                zat(ONE_INPUT_IRONWOOD_FEE)
            )
        );
        assert!(matches!(
            pq3_sweep_value::<_, E>(&PARAMS, h(), &coinbase, &to_pq3(&them, 0).recipient),
            Err(Pq3SpendError::CoinbaseToNonShielded)
        ));
    }

    /// The dust limit (PLAN P30, audit FC-27) applies to PQ3 outputs created, not to inputs: an
    /// address holding a normal output and a stranger's dust output is never refused, and a
    /// send of everything less the fee of spending both (as the bridge shields a `tcpq`
    /// address) always succeeds. Inputs are taken oldest first until the payment and fee are
    /// covered, so dust worth more than the fee of spending it is spent; dust worth less, when
    /// the normal output comes first, is left unspent and the difference goes to change or fee.
    #[test]
    fn dust_inputs_are_spent_like_any_other() {
        let me = key(1);
        let normal = 1_000_000;
        // Below the dust limit, above and below the fee of spending one PQ3 input.
        for (dust, normal_first_inputs) in [(50_000, 2), (10_000, 1)] {
            for (inputs, expected) in [
                (
                    [
                        candidate(&me, normal, Pq3InputOrigin::Regular),
                        candidate(&me, dust, Pq3InputOrigin::Regular),
                    ],
                    normal_first_inputs,
                ),
                (
                    [
                        candidate(&me, dust, Pq3InputOrigin::Regular),
                        candidate(&me, normal, Pq3InputOrigin::Regular),
                    ],
                    2,
                ),
            ] {
                assert!(dust < TCASH_PQ3_DUST_THRESHOLD.into_u64());
                let (value, fee) =
                    pq3_sweep_value::<_, E>(&PARAMS, h(), &inputs, &to_ironwood(0).recipient)
                        .unwrap();
                assert_eq!(value, (zat(normal + dust) - fee).unwrap());
                let plan = plan_pq3_spend::<_, E>(
                    &PARAMS,
                    h(),
                    None,
                    &inputs,
                    &[to_ironwood(value.into_u64())],
                    &targets(&me),
                )
                .unwrap();
                assert_eq!(plan.input_count(), expected, "dust {dust}");
                // Inputs spent = payment + fee + change.
                let spent = inputs[..plan.input_count()]
                    .iter()
                    .map(|i| i.txout.value().into_u64())
                    .sum::<u64>();
                assert_eq!(
                    spent,
                    value.into_u64() + plan.fee().into_u64() + plan.change_value().into_u64()
                );
            }
        }
    }

    #[test]
    fn plans_refuse_dust_shortfalls_and_zcash() {
        let me = key(1);
        let them = key(2);
        let regular = [
            candidate(&me, 100_000, Pq3InputOrigin::Regular),
            candidate(&me, 200_000, Pq3InputOrigin::Regular),
        ];
        let dust = TCASH_PQ3_DUST_THRESHOLD.into_u64() - 1;
        // PLAN P30: 3 × the fee of one PQ3 input (53 actions at the TCASH marginal fee).
        assert_eq!(
            TCASH_PQ3_DUST_THRESHOLD.into_u64(),
            super::DUST_FEE_RATIO
                * super::PQ3_INPUT_ACTIONS
                * zcash_primitives::transaction::fees::zip317::TCASH_MARGINAL_FEE.into_u64()
        );
        assert_eq!(
            super::PQ3_INPUT_ACTIONS,
            pq::Alg::SlhDsaSha2_128s
                .tx_in_len()
                .div_ceil(zcash_primitives::transaction::fees::zip317::P2PKH_STANDARD_INPUT_SIZE)
                as u64
        );
        assert!(matches!(
            plan_pq3_spend::<_, E>(&PARAMS, h(), None, &regular, &[to_pq3(&them, dust)], &targets(&me)),
            Err(Pq3SpendError::DustPayment(v)) if v == zat(dust)
        ));
        // Two inputs are needed and used (106 actions).
        let plan = plan_pq3_spend::<_, E>(
            &PARAMS,
            h(),
            None,
            &regular,
            &[to_pq3(&them, 150_000)],
            &targets(&me),
        )
        .unwrap();
        assert_eq!(plan.input_count(), 2);
        assert_eq!(plan.fee(), zat(2 * ONE_INPUT_FEE));
        assert!(matches!(
            plan_pq3_spend::<_, E>(
                &PARAMS,
                h(),
                None,
                &regular,
                &[to_pq3(&them, 290_000)],
                &targets(&me)
            ),
            Err(Pq3SpendError::InsufficientFunds { .. })
        ));
        // Zcash networks have no PQ3: the builder refuses.
        assert!(matches!(
            plan_pq3_spend::<_, E>(
                &Network::TestNetwork,
                h(),
                None,
                &regular,
                &[to_pq3(&them, 100_000)],
                &targets(&me)
            ),
            Err(Pq3SpendError::Builder(_))
        ));
    }

    /// A built PQ3 → PQ3 transfer carries verified SLH-DSA signatures, pays the planned fee
    /// and returns PQ3 change; an Ironwood output without an anchor is refused before signing.
    #[test]
    fn builds_and_signs_a_pq3_transfer() {
        let me = key(1);
        let them = key(2);
        let regular = [candidate(&me, 1_000_000, Pq3InputOrigin::Regular)];
        let spend = build_pq3_transaction::<_, _, _, _, E>(
            &PARAMS,
            h(),
            None,
            &regular,
            &[to_pq3(&them, 300_000)],
            &targets(&me),
            None,
            |_| Ok(me.clone()),
            UnwrapErr(SysRng),
            &LocalTxProver::bundled(),
            &LocalTxProver::bundled(),
        )
        .unwrap();
        let tx = spend.transaction();
        let bundle = tx.pq_bundle().unwrap();
        assert_eq!(bundle.vin().len(), 1);
        assert_eq!(bundle.vout().len(), 2);
        assert_eq!(bundle.vout()[1].key_hash(), &me.key_hash());
        assert_eq!(spend.fee(), zat(ONE_INPUT_FEE));
        assert_eq!(
            tx.fee_paid(|_| Ok::<_, zcash_protocol::value::BalanceError>(Some(zat(1_000_000))))
                .unwrap(),
            Some(zat(ONE_INPUT_FEE))
        );
        assert!(matches!(
            build_pq3_transaction::<_, _, _, _, E>(
                &PARAMS,
                h(),
                None,
                &regular,
                &[to_ironwood(300_000)],
                &targets(&me),
                None,
                |_| Ok(me.clone()),
                UnwrapErr(SysRng),
                &LocalTxProver::bundled(),
                &LocalTxProver::bundled(),
            ),
            Err(Pq3SpendError::AnchorRequired)
        ));
    }
}
