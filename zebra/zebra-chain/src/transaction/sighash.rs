//! Signature hashes for Zcash transactions

use std::sync::Arc;

use zcash_protocol::value::ZatBalance;
use zcash_transparent::sighash::SighashType;

use super::Transaction;

use crate::parameters::{ConsensusBranchId, Network, NetworkUpgrade};
use crate::{transparent, Error};

use crate::primitives::zcash_primitives::{pq_sighash, sighash, sighash_v4_raw, PrecomputedTxData};

bitflags::bitflags! {
    /// The different SigHash types, as defined in <https://zips.z.cash/zip-0143>
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    pub struct HashType: u32 {
        /// Sign all the outputs
        const ALL = 0b0000_0001;
        /// Sign none of the outputs - anyone can spend
        const NONE = 0b0000_0010;
        /// Sign one of the outputs - anyone can spend the rest
        const SINGLE = Self::ALL.bits() | Self::NONE.bits();
        /// Anyone can add inputs to this transaction
        const ANYONECANPAY = 0b1000_0000;

        /// Sign all the outputs and Anyone can add inputs to this transaction
        const ALL_ANYONECANPAY = Self::ALL.bits() | Self::ANYONECANPAY.bits();
        /// Sign none of the outputs and Anyone can add inputs to this transaction
        const NONE_ANYONECANPAY = Self::NONE.bits() | Self::ANYONECANPAY.bits();
        /// Sign one of the outputs and Anyone can add inputs to this transaction
        const SINGLE_ANYONECANPAY = Self::SINGLE.bits() | Self::ANYONECANPAY.bits();
    }
}

impl TryFrom<HashType> for SighashType {
    type Error = ();

    fn try_from(hash_type: HashType) -> Result<Self, Self::Error> {
        Ok(match hash_type {
            HashType::ALL => Self::ALL,
            HashType::NONE => Self::NONE,
            HashType::SINGLE => Self::SINGLE,
            HashType::ALL_ANYONECANPAY => Self::ALL_ANYONECANPAY,
            HashType::NONE_ANYONECANPAY => Self::NONE_ANYONECANPAY,
            HashType::SINGLE_ANYONECANPAY => Self::SINGLE_ANYONECANPAY,
            _other => return Err(()),
        })
    }
}

/// A Signature Hash (or SIGHASH) as specified in
/// <https://zips.z.cash/protocol/protocol.pdf#sighash>
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub struct SigHash(pub [u8; 32]);

impl AsRef<[u8; 32]> for SigHash {
    fn as_ref(&self) -> &[u8; 32] {
        &self.0
    }
}

impl AsRef<[u8]> for SigHash {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

impl From<SigHash> for [u8; 32] {
    fn from(sighash: SigHash) -> Self {
        sighash.0
    }
}

/// A SigHasher context which stores precomputed data that is reused
/// between sighash computations for the same transaction.
#[derive(Debug)]
pub struct SigHasher {
    precomputed_tx_data: PrecomputedTxData,
}

impl SigHasher {
    /// Create a new SigHasher for the given transaction.
    ///
    /// # Panics
    ///
    /// - If `trans` can't be converted to its `librustzcash` equivalent. This could happen, for
    ///   example, if `trans` contains the `nConsensusBranchId` field, and `nu` doesn't match it.
    ///   More details in [`PrecomputedTxData::new`].
    /// - If `nu` doesn't contain a consensus branch id convertible to its `librustzcash`
    ///   equivalent.
    ///
    /// Uses the Zcash consensus branch ID of `nu`, so V5+ TCASH transactions fail here. Code that
    /// can run on any network must use [`SigHasher::new_for_network`].
    pub fn new(
        trans: &Transaction,
        nu: NetworkUpgrade,
        all_previous_outputs: Arc<Vec<transparent::Output>>,
    ) -> Result<Self, Error> {
        Ok(SigHasher {
            precomputed_tx_data: PrecomputedTxData::new(trans, nu, all_previous_outputs)?,
        })
    }

    /// Create a new SigHasher for the given transaction, using the consensus branch ID of `nu`
    /// on `network`.
    ///
    /// TCASH: on TCASH networks the sighash commits to TCASH's branch ID, so signatures made for
    /// Zcash's branch ID don't verify.
    ///
    /// Returns an error if `nu` has no consensus branch ID on `network`, or if that branch ID
    /// doesn't match a V5+ transaction's own branch ID.
    pub fn new_for_network(
        trans: &Transaction,
        network: &Network,
        nu: NetworkUpgrade,
        all_previous_outputs: Arc<Vec<transparent::Output>>,
    ) -> Result<Self, Error> {
        Self::with_branch_id(trans, nu.branch_id_for(network), all_previous_outputs)
    }

    /// Create a new SigHasher for the given transaction, using `branch_id` as the consensus
    /// branch ID.
    ///
    /// Returns an error if `branch_id` is `None` or unknown, or if it doesn't match a V5+
    /// transaction's own branch ID.
    pub fn with_branch_id(
        trans: &Transaction,
        branch_id: Option<ConsensusBranchId>,
        all_previous_outputs: Arc<Vec<transparent::Output>>,
    ) -> Result<Self, Error> {
        Ok(SigHasher {
            precomputed_tx_data: PrecomputedTxData::with_branch_id(
                trans,
                branch_id,
                all_previous_outputs,
            )?,
        })
    }

    /// Create a new SigHasher for the given transaction, using `branch_id` as the consensus
    /// branch ID, with the outputs spent by its TCASH post-quantum transparent (PQ3) inputs in
    /// PQ3 input order.
    ///
    /// TCASH: every signature hash of a TCASH-format transaction, legacy, PQ3 and shielded,
    /// commits to the PQ3 spent outputs (PLAN-PQ3-SPEC §5.3, invariant I15). The other
    /// constructors pass no PQ3 spent outputs, which is correct for every transaction without
    /// PQ3 inputs.
    pub fn with_branch_id_and_pq_outputs(
        trans: &Transaction,
        branch_id: Option<ConsensusBranchId>,
        all_previous_outputs: Arc<Vec<transparent::Output>>,
        pq_spent_outputs: Arc<Vec<zcash_transparent::pq::TxOut>>,
    ) -> Result<Self, Error> {
        Ok(SigHasher {
            precomputed_tx_data: PrecomputedTxData::with_branch_id_and_pq_outputs(
                trans,
                branch_id,
                all_previous_outputs,
                pq_spent_outputs,
            )?,
        })
    }

    /// TCASH: calculates the signature hash of the PQ3 input at `pq_input_index`
    /// (PLAN-PQ3-SPEC §5.3), or returns `None` if the transaction has no PQ3 input there.
    pub fn pq_sighash(&self, pq_input_index: usize) -> Option<SigHash> {
        pq_sighash(&self.precomputed_tx_data, pq_input_index)
    }

    /// TCASH: returns the outputs spent by the transaction's PQ3 inputs, in PQ3 input order,
    /// that this sighasher commits to.
    pub fn pq_spent_outputs(&self) -> &[zcash_transparent::pq::TxOut] {
        self.precomputed_tx_data.pq_spent_outputs()
    }

    /// Calculate the sighash for the current transaction.
    ///
    /// # Details
    ///
    /// The `input_index_script_code` tuple indicates the index of the
    /// transparent Input for which we are producing a sighash and the
    /// respective script code being validated, or None if it's a shielded
    /// input.
    ///
    /// # Panics
    ///
    /// - if the input index is out of bounds for self.inputs()
    pub fn sighash(
        &self,
        hash_type: HashType,
        input_index_script_code: Option<(usize, Vec<u8>)>,
    ) -> SigHash {
        sighash(
            &self.precomputed_tx_data,
            hash_type,
            input_index_script_code,
        )
    }

    /// Calculate the sighash for the current pre-V5 (V4) transaction using the
    /// raw `hash_type` byte taken directly from the signature.
    ///
    /// This preserves non-canonical bits (e.g. `0x41`) in the preimage so that
    /// the resulting digest matches `zcashd`'s pre-V5 sighash semantics.
    /// Callers handling V5+ transactions must use [`SigHasher::sighash`].
    pub fn sighash_v4_raw(
        &self,
        raw_hash_type: u8,
        input_index_script_code: Option<(usize, Vec<u8>)>,
    ) -> SigHash {
        sighash_v4_raw(
            &self.precomputed_tx_data,
            raw_hash_type,
            input_index_script_code,
        )
    }

    /// Returns the Orchard bundle in the precomputed transaction data.
    pub fn orchard_bundle(
        &self,
    ) -> Option<::orchard::bundle::Bundle<::orchard::bundle::Authorized, ZatBalance>> {
        self.precomputed_tx_data.orchard_bundle()
    }

    /// Returns the Ironwood bundle in the precomputed transaction data (NU6.3 onward).
    pub fn ironwood_bundle(
        &self,
    ) -> Option<::orchard::bundle::Bundle<::orchard::bundle::Authorized, ZatBalance>> {
        self.precomputed_tx_data.ironwood_bundle()
    }

    /// Returns the Sapling bundle in the precomputed transaction data.
    pub fn sapling_bundle(
        &self,
    ) -> Option<sapling_crypto::Bundle<sapling_crypto::bundle::Authorized, ZatBalance>> {
        self.precomputed_tx_data.sapling_bundle()
    }
}
