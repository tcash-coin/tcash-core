use blake2b_simd::{Hash as Blake2bHash, Params};
use corez::io::Write;

use ::transparent::{pq, sighash::TransparentAuthorizingContext};

use crate::{
    encoding::StateWrite,
    transaction::{
        Authorization, PqDigests, TransactionData, Zip244Digests,
        sighash::SignableInput,
        sighash_v5::{TransparentInputsDigests, transparent_sig_digest},
        txid::{to_hash_v6, to_hash_v6_with_pq},
    },
};

// TCASH post-quantum transparent (PQ3) signature digest personalizations
// (PLAN-PQ3-SPEC §5.3).
const TCASH_PQ_SIG_PERSONALIZATION: &[u8; 16] = b"TcashPQ3SigHash_";
const TCASH_PQ_AMOUNTS_PERSONALIZATION: &[u8; 16] = b"TcashPQ3Amounts_";
const TCASH_PQ_KEY_HASHES_PERSONALIZATION: &[u8; 16] = b"TcashPQ3KeyHashs";
const TCASH_PQ_TXIN_PERSONALIZATION: &[u8; 16] = b"TcashPQ3TxInHash";

fn hasher(personal: &[u8; 16]) -> StateWrite {
    StateWrite(Params::new().hash_length(32).personal(personal).to_state())
}

/// The digests of the outputs spent by a PQ3 bundle's inputs, which every signature hash of a
/// TCASH-format transaction commits to.
#[derive(Clone, Debug)]
pub(crate) struct PqInputsDigests {
    amounts: Blake2bHash,
    key_hashes: Blake2bHash,
}

impl PqInputsDigests {
    /// Computes the digests of the outputs spent by `bundle`'s inputs, or of empty lists if
    /// there is no bundle.
    pub(crate) fn new<A: pq::AuthorizingContext>(bundle: Option<&pq::Bundle<A>>) -> Self {
        let mut amounts = hasher(TCASH_PQ_AMOUNTS_PERSONALIZATION);
        let mut key_hashes = hasher(TCASH_PQ_KEY_HASHES_PERSONALIZATION);
        if let Some(bundle) = bundle {
            for spent in bundle.authorization().spent_outputs() {
                amounts
                    .write_all(&spent.value().into_u64().to_le_bytes())
                    .unwrap();
                key_hashes.write_all(&[spent.alg().to_byte()]).unwrap();
                key_hashes.write_all(spent.key_hash().as_bytes()).unwrap();
            }
        }
        PqInputsDigests {
            amounts: amounts.finalize(),
            key_hashes: key_hashes.finalize(),
        }
    }
}

/// The PQ3 leaf of a TCASH-format signature hash (PLAN-PQ3-SPEC §5.3).
///
/// Every signature of the transaction commits to the prevouts, spent amounts, spent key
/// hashes and sequence numbers of all PQ3 inputs and to all PQ3 outputs (invariant I15). A PQ3
/// signer also commits to its hash type and its own input; any other signer commits to the
/// empty input digest.
///
/// # Panics
///
/// Panics if `input` is a PQ3 input whose index is not an input of `bundle`.
fn pq_sig_digest<A: pq::AuthorizingContext>(
    bundle: Option<&pq::Bundle<A>>,
    digests: &PqDigests<Blake2bHash>,
    inputs_digests: &PqInputsDigests,
    input: &SignableInput<'_>,
) -> Blake2bHash {
    let mut txin = hasher(TCASH_PQ_TXIN_PERSONALIZATION);
    if let SignableInput::Pq { index } = input {
        let bundle = bundle.expect("a PQ3 input is signed only in a transaction with PQ3 inputs");
        let pq_in = &bundle.vin()[*index];
        // The signature hash type comes first, as `hash_type` does in ZIP 244 S.2, so a
        // signature can't be relabelled with another type (PLAN-PQ3-SPEC §5.3). Only
        // `SIGHASH_ALL` is defined, and the verifier rejects any other witness byte
        // (`pq::verify_spend`), so the committed byte is that constant.
        txin.write_all(&[pq::SIGHASH_ALL]).unwrap();
        pq_in.prevout().write(&mut txin).unwrap();
        // The spent output's algorithm, key hash and value. If the context lacks the spent
        // output, the digest differs from the signer's, so no signature verifies.
        if let Some(spent) = bundle.authorization().spent_outputs().get(*index) {
            txin.write_all(&[spent.alg().to_byte()]).unwrap();
            txin.write_all(spent.key_hash().as_bytes()).unwrap();
            txin.write_all(&spent.value().into_u64().to_le_bytes())
                .unwrap();
        }
        txin.write_all(&pq_in.sequence().to_le_bytes()).unwrap();
    }

    let mut h = hasher(TCASH_PQ_SIG_PERSONALIZATION);
    h.write_all(digests.prevouts_digest.as_bytes()).unwrap();
    h.write_all(inputs_digests.amounts.as_bytes()).unwrap();
    h.write_all(inputs_digests.key_hashes.as_bytes()).unwrap();
    h.write_all(digests.sequence_digest.as_bytes()).unwrap();
    h.write_all(digests.outputs_digest.as_bytes()).unwrap();
    h.write_all(txin.finalize().as_bytes()).unwrap();
    h.finalize()
}

/// Implements the TCASH-format transaction signature hash (PLAN-PQ3-SPEC §5.3): the version
/// 6 signature hash with the PQ3 leaf appended.
pub(crate) fn tcash_v6_signature_hash<
    TA: TransparentAuthorizingContext,
    PA: pq::AuthorizingContext,
    A: Authorization<TransparentAuth = TA, PqAuth = PA>,
>(
    tx: &TransactionData<A>,
    signable_input: &SignableInput<'_>,
    txid_parts: &Zip244Digests<Blake2bHash>,
    inputs_digests: Option<&TransparentInputsDigests>,
    pq_inputs_digests: &PqInputsDigests,
) -> Blake2bHash {
    assert_eq!(
        tx.transparent_bundle.is_some(),
        txid_parts.transparent_digests.is_some()
    );

    to_hash_v6_with_pq(
        tx.consensus_branch_id,
        txid_parts.header_digest,
        transparent_sig_digest(
            tx.transparent_bundle
                .as_ref()
                .zip(txid_parts.transparent_digests.as_ref()),
            inputs_digests,
            signable_input,
        ),
        txid_parts.sapling_digest,
        txid_parts.orchard_digest,
        txid_parts.ironwood_digest,
        Some(pq_sig_digest(
            tx.pq_bundle.as_ref(),
            &txid_parts.pq_digests,
            pq_inputs_digests,
            signable_input,
        )),
    )
}

/// Implements the version 6 transaction signature hash, using the `txid_parts` and
/// transparent `inputs_digests` of `tx`.
pub(crate) fn v6_signature_hash<
    TA: TransparentAuthorizingContext,
    A: Authorization<TransparentAuth = TA>,
>(
    tx: &TransactionData<A>,
    signable_input: &SignableInput<'_>,
    txid_parts: &Zip244Digests<Blake2bHash>,
    inputs_digests: Option<&TransparentInputsDigests>,
) -> Blake2bHash {
    // The caller must provide the transparent digests if and only if the
    // transaction has a transparent component.
    assert_eq!(
        tx.transparent_bundle.is_some(),
        txid_parts.transparent_digests.is_some()
    );

    to_hash_v6(
        tx.consensus_branch_id,
        txid_parts.header_digest,
        transparent_sig_digest(
            tx.transparent_bundle
                .as_ref()
                .zip(txid_parts.transparent_digests.as_ref()),
            inputs_digests,
            signable_input,
        ),
        txid_parts.sapling_digest,
        txid_parts.orchard_digest,
        txid_parts.ironwood_digest,
    )
}
