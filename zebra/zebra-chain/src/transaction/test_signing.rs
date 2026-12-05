//! Signing transparent-only transactions in tests.
//!
//! Regtest tests use this to put real, signed, spendable transactions into block templates and
//! blocks.

use secp256k1::{PublicKey, SecretKey};
use zcash_primitives::transaction::{
    builder::default_tx_expiry_delta,
    fees::{
        transparent::InputSize,
        zip317::{FeeRule, P2PKH_STANDARD_OUTPUT_SIZE},
        FeeRule as _,
    },
    sighash::{PrecomputedSighashData, SignableInput},
    Authorized, TransactionData, TxVersion, Unauthorized,
};
use zcash_protocol::{consensus::BranchId, value::Zatoshis};
use zcash_transparent::{
    address::TransparentAddress,
    builder::{TransparentBuilder, TransparentSigningSet},
    bundle::OutPoint,
};

use crate::{
    amount::{Amount, NonNegative},
    block::Height,
    parameters::{Network, NetworkKind},
    transaction::{compat, Transaction},
    transparent, BoxError,
};

/// A secp256k1 key that owns pay-to-public-key-hash outputs.
#[derive(Clone, Debug)]
pub struct TransparentSigningKey {
    secret: SecretKey,
    public: PublicKey,
}

impl TransparentSigningKey {
    /// Generates a random key.
    pub fn random() -> Self {
        let secret = loop {
            if let Ok(secret) = SecretKey::from_secret_bytes(rand::random()) {
                break secret;
            }
        };
        let public = PublicKey::from_secret_key(&secret);

        Self { secret, public }
    }

    /// Returns the pay-to-public-key-hash address of this key.
    pub fn address(&self, network_kind: NetworkKind) -> transparent::Address {
        match TransparentAddress::from_pubkey(&self.public) {
            TransparentAddress::PublicKeyHash(hash) => {
                transparent::Address::from_pub_key_hash(network_kind, hash)
            }
            _ => unreachable!("a public key always hashes to a P2PKH address"),
        }
    }
}

impl Transaction {
    /// Builds and signs a transparent-only transaction that spends `inputs`, which must all be
    /// P2PKH outputs owned by `key`, to `outputs`.
    ///
    /// Pays the ZIP-317 conventional fee and returns the remainder to `key` as a final change
    /// output, so `inputs` must cover `outputs` plus the fee with a non-dust amount left over.
    pub fn signed_transparent(
        network: &Network,
        target_height: Height,
        key: &TransparentSigningKey,
        inputs: &[(transparent::OutPoint, transparent::Output)],
        outputs: &[(transparent::Address, Amount<NonNegative>)],
    ) -> Result<Self, BoxError> {
        let target_height = compat::height_to_block_height(target_height);

        // The change output counts towards the fee, so it is always added below.
        let fee = FeeRule::standard()
            .fee_required(
                network,
                target_height,
                inputs.iter().map(|_| InputSize::STANDARD_P2PKH),
                std::iter::repeat_n(P2PKH_STANDARD_OUTPUT_SIZE, outputs.len() + 1),
                0,
                0,
                0,
                0,
            )
            .map_err(|err| format!("{err:?}"))?;

        let input_total: i64 = inputs
            .iter()
            .map(|(_, output)| output.value().zatoshis())
            .sum();
        let output_total: i64 = outputs.iter().map(|(_, value)| value.zatoshis()).sum();
        let change = input_total - output_total - i64::try_from(u64::from(fee))?;
        if change <= 0 {
            return Err(format!(
                "inputs ({input_total}) must exceed outputs ({output_total}) plus fee ({fee:?})"
            )
            .into());
        }

        let mut signing_set = TransparentSigningSet::new();
        let pubkey = signing_set.add_key(key.secret);

        let mut builder = TransparentBuilder::empty();
        for (outpoint, output) in inputs {
            builder.add_p2pkh_input(
                pubkey,
                OutPoint::new(outpoint.hash.0, outpoint.index),
                compat::output_to_txout(output),
            )?;
        }

        let change_output = (key.address(network.kind()), Amount::try_from(change)?);
        // The mempool rejects dust outputs as non-standard.
        if transparent::Output::new(change_output.1, change_output.0.script()).is_dust() {
            return Err(format!("change ({change}) would be a dust output").into());
        }
        for (address, value) in outputs.iter().chain(std::iter::once(&change_output)) {
            builder.add_output(
                &(*address).try_into()?,
                Zatoshis::from_u64(u64::from(*value))?,
            )?;
        }
        let bundle = builder
            .build()
            .ok_or("transaction has no transparent inputs or outputs")?;

        let branch_id = BranchId::for_height(network, target_height);
        let version = TxVersion::suggested_for_branch(branch_id);
        let expiry_height = target_height + default_tx_expiry_delta(branch_id);

        let unauthed_tx = TransactionData::<Unauthorized>::from_parts(
            version,
            branch_id,
            0,
            expiry_height,
            Some(bundle),
            None,
            None,
            None,
        );
        let sighash_data = PrecomputedSighashData::new(unauthed_tx);
        let signed_bundle = sighash_data
            .tx()
            .transparent_bundle()
            .expect("bundle was just added")
            .clone()
            .apply_signatures(
                |input| {
                    *sighash_data
                        .signature_hash(&SignableInput::Transparent(input))
                        .as_ref()
                },
                &signing_set,
            )?;

        let signed_tx = TransactionData::<Authorized>::from_parts(
            version,
            branch_id,
            0,
            expiry_height,
            Some(signed_bundle),
            None,
            None,
            None,
        )
        .freeze()?;

        Ok(Self(signed_tx))
    }
}

/// TCASH: a post-quantum transparent (PQ3) output spent by a test transaction, with the key that
/// owns it.
#[derive(Clone, Debug)]
pub struct PqTestSpend {
    /// The key whose hash the spent output pays to.
    pub key: zcash_transparent::pq::SigningKey,
    /// The spent output.
    pub outpoint: transparent::OutPoint,
    /// The spent output's value.
    pub value: Amount<NonNegative>,
}

impl PqTestSpend {
    /// Returns the PQ3 output this spends, as the signature hash commits to it.
    pub fn spent_output(&self) -> zcash_transparent::pq::TxOut {
        transparent::PqLock::of_key(&self.key).to_tx_out(self.value)
    }
}

impl transparent::PqLock {
    /// Returns the lock of PQ3 outputs paying to `key`.
    pub fn of_key(key: &zcash_transparent::pq::SigningKey) -> Self {
        transparent::PqLock {
            alg: key.alg(),
            key_hash: key.key_hash(),
        }
    }
}

/// TCASH: returns a deterministic PQ3 signing key for tests, derived from `seed`.
pub fn pq_test_key(seed: u8) -> zcash_transparent::pq::SigningKey {
    zcash_transparent::pq::SigningKey::from_seeds(
        &[seed; 16],
        &[seed ^ 0x5a; 16],
        &[seed ^ 0xa5; 16],
    )
}

/// TCASH: the parts of a TCASH-format test transaction with legacy and PQ3 inputs and outputs.
///
/// The transaction's fee is whatever the inputs leave over: no change is added.
#[derive(Clone, Debug, Default)]
pub struct TcashPqTestTx<'a> {
    /// The key that owns every legacy input (P2PKH).
    pub legacy_key: Option<&'a TransparentSigningKey>,
    /// Legacy P2PKH inputs owned by `legacy_key`.
    pub legacy_inputs: &'a [(transparent::OutPoint, transparent::Output)],
    /// PQ3 inputs.
    pub pq_inputs: &'a [PqTestSpend],
    /// Legacy outputs.
    pub legacy_outputs: &'a [(transparent::Address, Amount<NonNegative>)],
    /// PQ3 outputs.
    pub pq_outputs: &'a [(transparent::PqLock, Amount<NonNegative>)],
    /// The transaction's lock time.
    pub lock_time: u32,
    /// The sequence number of every PQ3 input; `None` means `0xFFFFFFFF`.
    pub pq_sequence: Option<u32>,
}

impl Transaction {
    /// TCASH: builds and signs a TCASH-format transaction for `network` at `target_height`,
    /// which must be in its TcashPq epoch.
    pub fn signed_tcash_pq(
        network: &Network,
        target_height: Height,
        parts: &TcashPqTestTx<'_>,
    ) -> Result<Self, BoxError> {
        let branch_id =
            BranchId::for_height(network, compat::height_to_block_height(target_height));
        Self::signed_tcash_pq_with(target_height, parts, branch_id, |_, key, sighash| {
            key.sign(sighash, &rand::random())
        })
    }

    /// TCASH: like [`Transaction::signed_tcash_pq`], but every signature hash is computed under
    /// `signing_branch_id` (the transaction still carries TcashPq's branch ID), and each PQ3
    /// input's witness is made by `pq_signer(pq_input_index, key, sighash)`.
    ///
    /// Tests use this to make invalid PQ3 spends.
    pub fn signed_tcash_pq_with(
        target_height: Height,
        parts: &TcashPqTestTx<'_>,
        signing_branch_id: BranchId,
        pq_signer: impl Fn(
            usize,
            &zcash_transparent::pq::SigningKey,
            &[u8; 32],
        ) -> zcash_transparent::pq::Witness,
    ) -> Result<Self, BoxError> {
        use zcash_transparent::pq;

        let target_height = compat::height_to_block_height(target_height);
        let expiry_height = target_height + default_tx_expiry_delta(BranchId::TcashPq);

        let mut signing_set = TransparentSigningSet::new();
        let mut builder = TransparentBuilder::empty();
        if let Some(key) = parts.legacy_key {
            let pubkey = signing_set.add_key(key.secret);
            for (outpoint, output) in parts.legacy_inputs {
                builder.add_p2pkh_input(
                    pubkey,
                    OutPoint::new(outpoint.hash.0, outpoint.index),
                    compat::output_to_txout(output),
                )?;
            }
        } else if !parts.legacy_inputs.is_empty() {
            return Err("legacy inputs need a legacy key".into());
        }
        for (address, value) in parts.legacy_outputs {
            builder.add_output(
                &(*address).try_into()?,
                Zatoshis::from_u64(u64::from(*value))?,
            )?;
        }
        let transparent_bundle = builder.build();

        let pq_sequence = parts.pq_sequence.unwrap_or(u32::MAX);
        let pq_bundle = pq::Bundle::from_parts(
            parts
                .pq_inputs
                .iter()
                .map(|spend| {
                    pq::TxIn::from_parts(
                        OutPoint::new(spend.outpoint.hash.0, spend.outpoint.index),
                        pq_sequence,
                        spend.key.alg(),
                        (),
                    )
                })
                .collect(),
            parts
                .pq_outputs
                .iter()
                .map(|(lock, value)| lock.to_tx_out(*value))
                .collect(),
            pq::EffectsOnly::new(
                parts
                    .pq_inputs
                    .iter()
                    .map(PqTestSpend::spent_output)
                    .collect(),
            ),
        );

        let unauthed_tx = TransactionData::<Unauthorized>::from_parts_tcash_v6(
            signing_branch_id,
            parts.lock_time,
            expiry_height,
            transparent_bundle,
            None,
            None,
            None,
            pq_bundle,
        );
        let sighash_data = PrecomputedSighashData::new(unauthed_tx);

        let pq_witnesses: Vec<_> = parts
            .pq_inputs
            .iter()
            .enumerate()
            .map(|(index, spend)| {
                let sighash = sighash_data.signature_hash(&SignableInput::Pq { index });
                pq_signer(index, &spend.key, sighash.as_ref())
            })
            .collect();
        let signed_transparent = sighash_data
            .tx()
            .transparent_bundle()
            .map(|bundle| {
                bundle.clone().apply_signatures(
                    |input| {
                        *sighash_data
                            .signature_hash(&SignableInput::Transparent(input))
                            .as_ref()
                    },
                    &signing_set,
                )
            })
            .transpose()?;
        let signed_pq = sighash_data
            .tx()
            .pq_bundle()
            .cloned()
            .map(|bundle| {
                bundle
                    .into_authorized(pq_witnesses)
                    .ok_or("one witness per PQ3 input")
            })
            .transpose()?;

        let signed_tx = TransactionData::<Authorized>::from_parts_tcash_v6(
            BranchId::TcashPq,
            parts.lock_time,
            expiry_height,
            signed_transparent,
            None,
            None,
            None,
            signed_pq,
        )
        .freeze()?;

        Ok(Self(signed_tx))
    }

    /// TCASH: returns this TCASH-format transaction with its legacy transparent and PQ3 bundles
    /// changed by `f`, keeping every other field and all authorizing data, for tests.
    pub fn with_tcash_bundles_mapped(
        &self,
        f: impl FnOnce(
            &mut Option<zcash_transparent::bundle::Bundle<zcash_transparent::bundle::Authorized>>,
            &mut Option<zcash_transparent::pq::Bundle<zcash_transparent::pq::Authorized>>,
        ),
    ) -> Self {
        let data = self.0.clone().into_data();
        let mut transparent_bundle = data.transparent_bundle().cloned();
        let mut pq_bundle = data.pq_bundle().cloned();
        f(&mut transparent_bundle, &mut pq_bundle);
        let tx = TransactionData::<Authorized>::from_parts_tcash_v6(
            data.consensus_branch_id(),
            data.lock_time(),
            data.expiry_height(),
            transparent_bundle,
            data.sapling_bundle().cloned(),
            data.orchard_bundle().cloned(),
            data.ironwood_bundle().cloned(),
            pq_bundle,
        )
        .freeze()
        .expect("a TCASH-format transaction rebuilds");
        Self(tx)
    }
}
