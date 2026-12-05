//! TCASH post-quantum transparent (PQ3) inputs and outputs.
//!
//! A PQ3 output pays `value` to the hash of a post-quantum signature public key. A PQ3 input
//! spends one by revealing the public key and a signature over the transaction's signature
//! hash. These are a separate, non-script kind of transparent input and output, valid only in
//! the TCASH transaction format; see `docs/plans/PLAN-PQ3-SPEC.md` in the TCASH repository.

use alloc::vec::Vec;
use core::fmt::Debug;
use corez::io::{self, Read, Write};

use slh_dsa::signature::Keypair;
use zcash_encoding::{CompactSize, Vector};
use zcash_protocol::value::Zatoshis;

use crate::bundle::OutPoint;

/// The BLAKE2b-256 personalization of [`KeyHash::derive`].
const KEY_HASH_PERSONALIZATION: &[u8; 16] = b"TcashPQ3_KeyHash";

/// The length of a [`KeyHash`] in bytes.
pub const KEY_HASH_LEN: usize = 32;

/// The encoded length of a [`TxOut`] in bytes.
pub const TX_OUT_LEN: usize = 8 + 1 + KEY_HASH_LEN;

/// The only signature hash type a PQ3 input may use: the signature commits to the whole
/// transaction.
pub const SIGHASH_ALL: u8 = 0x01;

/// A PQ3 signature algorithm.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Alg {
    /// SLH-DSA-SHA2-128s ([FIPS 205]), pure signing with an empty context string.
    ///
    /// [FIPS 205]: https://csrc.nist.gov/pubs/fips/205/final
    SlhDsaSha2_128s,
}

impl Alg {
    /// Returns the algorithm identifier byte.
    pub const fn to_byte(self) -> u8 {
        match self {
            Alg::SlhDsaSha2_128s => 0x01,
        }
    }

    /// Parses an algorithm identifier byte, returning `None` for an undefined algorithm.
    pub const fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            0x01 => Some(Alg::SlhDsaSha2_128s),
            _ => None,
        }
    }

    /// Returns the length in bytes of a public key of this algorithm.
    pub const fn public_key_len(self) -> usize {
        match self {
            Alg::SlhDsaSha2_128s => 32,
        }
    }

    /// Returns the encoded length in bytes of a PQ3 input of this algorithm: prevout (36),
    /// sequence (4), algorithm (1), public key, signature and signature hash type (1).
    pub const fn tx_in_len(self) -> usize {
        36 + 4 + 1 + self.public_key_len() + self.signature_len() + 1
    }

    /// Returns the length in bytes of a signature of this algorithm.
    pub const fn signature_len(self) -> usize {
        match self {
            Alg::SlhDsaSha2_128s => 7_856,
        }
    }

    fn read<R: Read>(mut reader: R) -> io::Result<Self> {
        let mut byte = [0; 1];
        reader.read_exact(&mut byte)?;
        Alg::from_byte(byte[0]).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "unknown post-quantum signature algorithm",
            )
        })
    }
}

/// The hash of a PQ3 public key, `BLAKE2b-256("TcashPQ3_KeyHash", alg ‖ pk)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct KeyHash([u8; KEY_HASH_LEN]);

impl KeyHash {
    /// Returns the key hash with the given bytes.
    pub const fn from_bytes(bytes: [u8; KEY_HASH_LEN]) -> Self {
        KeyHash(bytes)
    }

    /// Returns the bytes of this key hash.
    pub const fn as_bytes(&self) -> &[u8; KEY_HASH_LEN] {
        &self.0
    }

    /// Computes the key hash of public key `pk` of algorithm `alg`.
    pub fn derive(alg: Alg, pk: &[u8]) -> Self {
        let hash = blake2b_simd::Params::new()
            .hash_length(KEY_HASH_LEN)
            .personal(KEY_HASH_PERSONALIZATION)
            .to_state()
            .update(&[alg.to_byte()])
            .update(pk)
            .finalize();
        KeyHash(
            hash.as_bytes()
                .try_into()
                .expect("the hash length is KEY_HASH_LEN"),
        )
    }
}

/// A PQ3 output: `value ‖ alg ‖ key_hash`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TxOut {
    value: Zatoshis,
    alg: Alg,
    key_hash: KeyHash,
}

impl TxOut {
    /// Constructs a PQ3 output.
    pub fn new(value: Zatoshis, alg: Alg, key_hash: KeyHash) -> Self {
        TxOut {
            value,
            alg,
            key_hash,
        }
    }

    /// Returns the value of this output.
    pub fn value(&self) -> Zatoshis {
        self.value
    }

    /// Returns the signature algorithm of the key this output pays to.
    pub fn alg(&self) -> Alg {
        self.alg
    }

    /// Returns the hash of the key this output pays to.
    pub fn key_hash(&self) -> &KeyHash {
        &self.key_hash
    }

    /// Reads an output, rejecting values above `MAX_MONEY` and undefined algorithms.
    pub fn read<R: Read>(mut reader: R) -> io::Result<Self> {
        let mut value = [0; 8];
        reader.read_exact(&mut value)?;
        let value = Zatoshis::from_u64(u64::from_le_bytes(value))
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "value out of range"))?;
        let alg = Alg::read(&mut reader)?;
        let mut key_hash = [0; KEY_HASH_LEN];
        reader.read_exact(&mut key_hash)?;
        Ok(TxOut::new(value, alg, KeyHash(key_hash)))
    }

    /// Writes this output.
    pub fn write<W: Write>(&self, mut writer: W) -> io::Result<()> {
        writer.write_all(&self.value.into_u64().to_le_bytes())?;
        writer.write_all(&[self.alg.to_byte()])?;
        writer.write_all(&self.key_hash.0)
    }
}

/// The authorizing data of a PQ3 input: the public key, the signature and its hash type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Witness {
    public_key: Vec<u8>,
    signature: Vec<u8>,
    sighash_type: u8,
}

impl Witness {
    /// Constructs a witness for algorithm `alg`, or returns `None` if the public key or the
    /// signature does not have `alg`'s length.
    pub fn from_parts(
        alg: Alg,
        public_key: Vec<u8>,
        signature: Vec<u8>,
        sighash_type: u8,
    ) -> Option<Self> {
        (public_key.len() == alg.public_key_len() && signature.len() == alg.signature_len())
            .then_some(Witness {
                public_key,
                signature,
                sighash_type,
            })
    }

    /// Returns the public key.
    pub fn public_key(&self) -> &[u8] {
        &self.public_key
    }

    /// Returns the signature.
    pub fn signature(&self) -> &[u8] {
        &self.signature
    }

    /// Returns the signature hash type byte. Only [`SIGHASH_ALL`] is valid in a transaction.
    pub fn sighash_type(&self) -> u8 {
        self.sighash_type
    }

    fn read<R: Read>(mut reader: R, alg: Alg) -> io::Result<Self> {
        let mut public_key = alloc::vec![0; alg.public_key_len()];
        reader.read_exact(&mut public_key)?;
        let mut signature = alloc::vec![0; alg.signature_len()];
        reader.read_exact(&mut signature)?;
        let mut sighash_type = [0; 1];
        reader.read_exact(&mut sighash_type)?;
        Ok(Witness {
            public_key,
            signature,
            sighash_type: sighash_type[0],
        })
    }

    fn write<W: Write>(&self, mut writer: W) -> io::Result<()> {
        writer.write_all(&self.public_key)?;
        writer.write_all(&self.signature)?;
        writer.write_all(&[self.sighash_type])
    }
}

/// The length in bytes of each of the three FIPS 205 key-generation seeds (`SK.seed`, `SK.prf`,
/// `PK.seed`) for SLH-DSA-SHA2-128s (`n` = 16).
pub const SLH_DSA_SHA2_128S_SEED_LEN: usize = 16;

/// The length in bytes of the `opt_rand` signing randomness for SLH-DSA-SHA2-128s.
pub const SLH_DSA_SHA2_128S_RAND_LEN: usize = 16;

/// A PQ3 signing key.
#[derive(Clone)]
pub struct SigningKey {
    inner: slh_dsa::SigningKey<slh_dsa::Sha2_128s>,
}

impl Debug for SigningKey {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SigningKey")
            .field("key_hash", &self.key_hash())
            .finish_non_exhaustive()
    }
}

impl SigningKey {
    /// Derives an SLH-DSA-SHA2-128s key pair from its three seeds, with FIPS 205
    /// `slh_keygen_internal`.
    pub fn from_seeds(
        sk_seed: &[u8; SLH_DSA_SHA2_128S_SEED_LEN],
        sk_prf: &[u8; SLH_DSA_SHA2_128S_SEED_LEN],
        pk_seed: &[u8; SLH_DSA_SHA2_128S_SEED_LEN],
    ) -> Self {
        SigningKey {
            inner: slh_dsa::SigningKey::slh_keygen_internal(sk_seed, sk_prf, pk_seed),
        }
    }

    /// Returns the signature algorithm of this key.
    pub fn alg(&self) -> Alg {
        Alg::SlhDsaSha2_128s
    }

    /// Returns the public key.
    pub fn public_key(&self) -> Vec<u8> {
        self.inner.verifying_key().to_vec()
    }

    /// Returns the hash of the public key, which PQ3 outputs and addresses pay to.
    pub fn key_hash(&self) -> KeyHash {
        KeyHash::derive(self.alg(), &self.public_key())
    }

    /// Signs a transaction signature hash with pure SLH-DSA and an empty context string,
    /// using `opt_rand` as the FIPS 205 signing randomness, and returns the input witness
    /// with hash type [`SIGHASH_ALL`].
    pub fn sign(&self, sighash: &[u8; 32], opt_rand: &[u8; SLH_DSA_SHA2_128S_RAND_LEN]) -> Witness {
        let signature = self
            .inner
            .try_sign_with_context(sighash, &[], Some(opt_rand))
            .expect("the empty context string is shorter than 256 bytes");
        Witness {
            public_key: self.public_key(),
            signature: signature.to_vec(),
            sighash_type: SIGHASH_ALL,
        }
    }
}

/// The ZIP 32 registered-derivation context string of TCASH PQ3 keys (PLAN-PQ3-SPEC §9).
pub const TCASH_PQ3_CONTEXT_STRING: &[u8] = b"TCASH PQ3 SLH-DSA";

/// The ZIP 32 registered-derivation "ZIP number" of TCASH PQ3 keys (PLAN-PQ3-SPEC §9, PLAN P22):
/// `21584` (`0x5450`). TCASH defines this identifier itself; it is not a ZIP number assigned by
/// the Zcash ZIP editors. It is **fixed forever**: changing it would change every PQ3 key derived
/// from every seed, and the test vectors pin it.
pub const TCASH_PQ3_ZIP_NUMBER: u16 = 0x5450;

/// Why a PQ3 key could not be derived from a seed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyDerivationError {
    /// The seed is shorter than 32 or longer than 252 bytes, or an index is 2^31 or more.
    InvalidInput,
}

impl SigningKey {
    /// Derives the PQ3 key of `account` and address `index` from a wallet `seed` under SLIP-44
    /// `coin_type` (1034 on TCASH Mainnet, 1 on Testnet and Regtest), per PLAN-PQ3-SPEC §9:
    ///
    /// 1. `k` = the key data of ZIP 32 registered derivation with context
    ///    [`TCASH_PQ3_CONTEXT_STRING`], ZIP number [`TCASH_PQ3_ZIP_NUMBER`] and subpath
    ///    `[coin_type', account', index']` (hardened, empty tags);
    /// 2. `(SK.seed, SK.prf, PK.seed)` = the first 48 bytes of
    ///    `BLAKE2b-512("Zcash_ExpandSeed", k ‖ [0x00])`, split 16/16/16;
    /// 3. FIPS 205 `slh_keygen_internal(SK.seed, SK.prf, PK.seed)` for SLH-DSA-SHA2-128s.
    pub fn from_seed(
        seed: &[u8],
        coin_type: u32,
        account: u32,
        index: u32,
    ) -> Result<Self, KeyDerivationError> {
        use zip32::{
            ChildIndex,
            registered::{PathElement, SecretKey},
        };

        let hardened = |i: u32| {
            (i < (1 << 31))
                .then(|| ChildIndex::hardened(i))
                .ok_or(KeyDerivationError::InvalidInput)
        };
        let subpath = [
            PathElement::new(hardened(coin_type)?, &[]),
            PathElement::new(hardened(account)?, &[]),
            PathElement::new(hardened(index)?, &[]),
        ];
        let k = SecretKey::from_subpath(
            TCASH_PQ3_CONTEXT_STRING,
            seed,
            TCASH_PQ3_ZIP_NUMBER,
            &subpath,
        )
        .map_err(|_| KeyDerivationError::InvalidInput)?;

        let expanded = blake2b_simd::Params::new()
            .hash_length(64)
            .personal(b"Zcash_ExpandSeed")
            .to_state()
            .update(k.data())
            .update(&[0x00])
            .finalize();
        let expanded = expanded.as_bytes();
        let part = |i: usize| -> [u8; SLH_DSA_SHA2_128S_SEED_LEN] {
            expanded[i * SLH_DSA_SHA2_128S_SEED_LEN..(i + 1) * SLH_DSA_SHA2_128S_SEED_LEN]
                .try_into()
                .expect("a 64-byte hash has three 16-byte parts")
        };
        Ok(Self::from_seeds(&part(0), &part(1), &part(2)))
    }
}

/// Why a PQ3 input does not validly spend an output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpendError {
    /// The input's algorithm is not the spent output's algorithm.
    AlgorithmMismatch,
    /// The hash of the input's public key is not the spent output's key hash.
    KeyHashMismatch,
    /// The input's signature hash type is not [`SIGHASH_ALL`].
    UnsupportedSighashType,
    /// The signature does not verify over the signature hash under the public key.
    InvalidSignature,
}

impl core::fmt::Display for SpendError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            SpendError::AlgorithmMismatch => "PQ3 input algorithm differs from the spent output's",
            SpendError::KeyHashMismatch => "PQ3 public key does not match the spent key hash",
            SpendError::UnsupportedSighashType => "PQ3 signature hash type is not SIGHASH_ALL",
            SpendError::InvalidSignature => "PQ3 signature is invalid",
        })
    }
}

impl core::error::Error for SpendError {}

/// Checks that `txin` validly spends `spent`, given the input's transaction signature hash
/// (PLAN-PQ3-SPEC §3 rule 6): same algorithm, matching key hash, `SIGHASH_ALL`, and a valid
/// pure SLH-DSA signature with an empty context string.
pub fn verify_spend(
    txin: &TxIn<Authorized>,
    spent: &TxOut,
    sighash: &[u8; 32],
) -> Result<(), SpendError> {
    if txin.alg != spent.alg {
        return Err(SpendError::AlgorithmMismatch);
    }
    let witness = &txin.witness;
    if KeyHash::derive(txin.alg, &witness.public_key) != spent.key_hash {
        return Err(SpendError::KeyHashMismatch);
    }
    if witness.sighash_type != SIGHASH_ALL {
        return Err(SpendError::UnsupportedSighashType);
    }
    match txin.alg {
        Alg::SlhDsaSha2_128s => {
            let key = slh_dsa::VerifyingKey::<slh_dsa::Sha2_128s>::try_from(
                witness.public_key.as_slice(),
            )
            .map_err(|_| SpendError::InvalidSignature)?;
            let signature =
                slh_dsa::Signature::<slh_dsa::Sha2_128s>::try_from(witness.signature.as_slice())
                    .map_err(|_| SpendError::InvalidSignature)?;
            key.try_verify_with_context(sighash, &[], &signature)
                .map_err(|_| SpendError::InvalidSignature)
        }
    }
}

/// The authorization state of a PQ3 bundle.
pub trait Authorization: Debug {
    /// The authorizing data of each input.
    type Witness: Debug + Clone + PartialEq;
}

/// A fully authorized PQ3 bundle, as it appears in a transaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Authorized;

impl Authorization for Authorized {
    type Witness = Witness;
}

/// A PQ3 bundle without authorizing data, together with the outputs its inputs spend, which
/// the signature hash commits to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffectsOnly {
    inputs: Vec<TxOut>,
}

impl EffectsOnly {
    /// Constructs the authorization state from the outputs spent by the bundle's inputs, in
    /// input order.
    pub fn new(inputs: Vec<TxOut>) -> Self {
        EffectsOnly { inputs }
    }
}

impl Authorization for EffectsOnly {
    type Witness = ();
}

/// Information about the outputs spent by a PQ3 bundle's inputs, which every signature hash
/// of a TCASH-format transaction commits to.
pub trait AuthorizingContext: Authorization {
    /// Returns the outputs spent by the bundle's inputs, in input order.
    fn spent_outputs(&self) -> &[TxOut];
}

impl AuthorizingContext for EffectsOnly {
    fn spent_outputs(&self) -> &[TxOut] {
        &self.inputs
    }
}

/// A PQ3 input: `prevout ‖ sequence ‖ alg` and the input's authorizing data.
#[derive(Clone, Debug, PartialEq)]
pub struct TxIn<A: Authorization> {
    prevout: OutPoint,
    sequence: u32,
    alg: Alg,
    witness: A::Witness,
}

impl<A: Authorization> TxIn<A> {
    /// Constructs an input spending `prevout`.
    pub fn from_parts(prevout: OutPoint, sequence: u32, alg: Alg, witness: A::Witness) -> Self {
        TxIn {
            prevout,
            sequence,
            alg,
            witness,
        }
    }

    /// Returns the outpoint this input spends.
    pub fn prevout(&self) -> &OutPoint {
        &self.prevout
    }

    /// Returns the sequence number of this input.
    pub fn sequence(&self) -> u32 {
        self.sequence
    }

    /// Returns the signature algorithm of this input.
    pub fn alg(&self) -> Alg {
        self.alg
    }

    /// Returns the authorizing data of this input.
    pub fn witness(&self) -> &A::Witness {
        &self.witness
    }
}

impl TxIn<Authorized> {
    /// Reads an input, rejecting undefined algorithms.
    pub fn read<R: Read>(mut reader: R) -> io::Result<Self> {
        let prevout = OutPoint::read(&mut reader)?;
        let mut sequence = [0; 4];
        reader.read_exact(&mut sequence)?;
        let alg = Alg::read(&mut reader)?;
        let witness = Witness::read(&mut reader, alg)?;
        Ok(TxIn::from_parts(
            prevout,
            u32::from_le_bytes(sequence),
            alg,
            witness,
        ))
    }

    /// Writes this input.
    pub fn write<W: Write>(&self, mut writer: W) -> io::Result<()> {
        self.prevout.write(&mut writer)?;
        writer.write_all(&self.sequence.to_le_bytes())?;
        writer.write_all(&[self.alg.to_byte()])?;
        self.witness.write(&mut writer)
    }

    /// Returns the encoded length of this input in bytes.
    pub fn serialized_size(&self) -> usize {
        self.alg.tx_in_len()
    }
}

/// Maps the authorization state of a PQ3 bundle.
pub trait MapAuth<A: Authorization, B: Authorization> {
    /// Maps the authorizing data of one input.
    fn map_witness(&self, witness: A::Witness) -> B::Witness;
    /// Maps the authorization state of the bundle.
    fn map_authorization(&self, authorization: A) -> B;
}

/// Maps a PQ3 bundle in any authorization state to [`EffectsOnly`], dropping its witnesses
/// and recording the outputs its inputs spend, so its signature hashes can be computed.
#[derive(Clone, Debug)]
pub struct IntoEffectsOnly {
    inputs: Vec<TxOut>,
}

impl IntoEffectsOnly {
    /// Constructs the mapping, given the outputs spent by the bundle's inputs, in input
    /// order.
    pub fn new(inputs: Vec<TxOut>) -> Self {
        IntoEffectsOnly { inputs }
    }
}

impl<A: Authorization> MapAuth<A, EffectsOnly> for IntoEffectsOnly {
    fn map_witness(&self, _: A::Witness) {}

    fn map_authorization(&self, _: A) -> EffectsOnly {
        EffectsOnly::new(self.inputs.clone())
    }
}

/// The PQ3 inputs and outputs of a transaction.
#[derive(Clone, Debug, PartialEq)]
pub struct Bundle<A: Authorization> {
    vin: Vec<TxIn<A>>,
    vout: Vec<TxOut>,
    authorization: A,
}

impl<A: Authorization> Bundle<A> {
    /// Constructs a bundle, or returns `None` if it has no inputs and no outputs (a
    /// transaction without PQ3 inputs and outputs has no bundle).
    pub fn from_parts(vin: Vec<TxIn<A>>, vout: Vec<TxOut>, authorization: A) -> Option<Self> {
        (!(vin.is_empty() && vout.is_empty())).then_some(Bundle {
            vin,
            vout,
            authorization,
        })
    }

    /// Returns the inputs.
    pub fn vin(&self) -> &[TxIn<A>] {
        &self.vin
    }

    /// Returns the outputs.
    pub fn vout(&self) -> &[TxOut] {
        &self.vout
    }

    /// Returns the authorization state.
    pub fn authorization(&self) -> &A {
        &self.authorization
    }

    /// Maps the authorization state of this bundle.
    pub fn map_authorization<B: Authorization>(self, f: impl MapAuth<A, B>) -> Bundle<B> {
        Bundle {
            vin: self
                .vin
                .into_iter()
                .map(|txin| TxIn {
                    prevout: txin.prevout,
                    sequence: txin.sequence,
                    alg: txin.alg,
                    witness: f.map_witness(txin.witness),
                })
                .collect(),
            vout: self.vout,
            authorization: f.map_authorization(self.authorization),
        }
    }
}

impl<A: Authorization<Witness = ()>> Bundle<A> {
    /// Attaches `witnesses`, one per input in input order, returning `None` if their number
    /// differs from the number of inputs.
    pub fn into_authorized(self, witnesses: Vec<Witness>) -> Option<Bundle<Authorized>> {
        (witnesses.len() == self.vin.len()).then(|| Bundle {
            vin: self
                .vin
                .into_iter()
                .zip(witnesses)
                .map(|(txin, witness)| TxIn {
                    prevout: txin.prevout,
                    sequence: txin.sequence,
                    alg: txin.alg,
                    witness,
                })
                .collect(),
            vout: self.vout,
            authorization: Authorized,
        })
    }
}

impl Bundle<Authorized> {
    /// Reads the `nPqIn ‖ vPqIn ‖ nPqOut ‖ vPqOut` fields of a TCASH-format transaction,
    /// returning `None` if both lists are empty.
    pub fn read<R: Read>(mut reader: R) -> io::Result<Option<Self>> {
        let vin = Vector::read(&mut reader, |r| TxIn::read(r))?;
        let vout = Vector::read(&mut reader, |r| TxOut::read(r))?;
        Ok(Bundle::from_parts(vin, vout, Authorized))
    }

    /// Writes the `nPqIn ‖ vPqIn ‖ nPqOut ‖ vPqOut` fields of a TCASH-format transaction for
    /// `bundle`, which writes two empty lists for `None`.
    pub fn write<W: Write>(bundle: Option<&Self>, mut writer: W) -> io::Result<()> {
        match bundle {
            Some(bundle) => {
                Vector::write(&mut writer, &bundle.vin, |w, txin| txin.write(w))?;
                Vector::write(&mut writer, &bundle.vout, |w, txout| txout.write(w))
            }
            None => {
                CompactSize::write(&mut writer, 0)?;
                CompactSize::write(&mut writer, 0)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;

    const ALG: Alg = Alg::SlhDsaSha2_128s;

    fn witness() -> Witness {
        Witness::from_parts(
            ALG,
            vec![7; ALG.public_key_len()],
            vec![9; ALG.signature_len()],
            SIGHASH_ALL,
        )
        .unwrap()
    }

    fn bundle() -> Bundle<Authorized> {
        let pk = vec![7; ALG.public_key_len()];
        Bundle::from_parts(
            vec![TxIn::from_parts(
                OutPoint::new([3; 32], 5),
                0xffff_fffe,
                ALG,
                witness(),
            )],
            vec![TxOut::new(
                Zatoshis::const_from_u64(12_345),
                ALG,
                KeyHash::derive(ALG, &pk),
            )],
            Authorized,
        )
        .unwrap()
    }

    #[test]
    fn algorithm_bytes_and_sizes() {
        assert_eq!(ALG.to_byte(), 0x01);
        assert_eq!(Alg::from_byte(0x01), Some(ALG));
        for byte in [0x00, 0x02, 0xff] {
            assert_eq!(Alg::from_byte(byte), None);
        }
        assert_eq!(ALG.public_key_len(), 32);
        assert_eq!(ALG.signature_len(), 7_856);
        assert_eq!(TX_OUT_LEN, 41);
        assert_eq!(bundle().vin()[0].serialized_size(), 7_930);
    }

    #[test]
    fn key_hash_binds_algorithm_and_key() {
        let pk = [7; 32];
        let hash = KeyHash::derive(ALG, &pk);
        assert_ne!(KeyHash::derive(ALG, &[8; 32]), hash);
        // Independent recomputation: BLAKE2b-256, personalization, alg byte then key.
        let expected = blake2b_simd::Params::new()
            .hash_length(32)
            .personal(b"TcashPQ3_KeyHash")
            .hash(&[&[0x01][..], &pk[..]].concat());
        assert_eq!(hash.as_bytes(), expected.as_bytes());
    }

    #[test]
    fn bundle_round_trips_with_exact_sizes() {
        let bundle = bundle();
        let mut bytes = vec![];
        Bundle::write(Some(&bundle), &mut bytes).unwrap();
        // nPqIn, one input, nPqOut, one output.
        assert_eq!(bytes.len(), 1 + 7_930 + 1 + TX_OUT_LEN);
        assert_eq!(Bundle::read(&bytes[..]).unwrap(), Some(bundle));

        let mut empty = vec![];
        Bundle::write(None, &mut empty).unwrap();
        assert_eq!(empty, [0, 0]);
        assert_eq!(Bundle::read(&empty[..]).unwrap(), None);
    }

    #[test]
    fn malformed_encodings_are_rejected() {
        let mut bytes = vec![];
        Bundle::write(Some(&bundle()), &mut bytes).unwrap();
        // The input's alg byte follows nPqIn (1), prevout (36) and sequence (4).
        let alg_offset = 1 + 36 + 4;
        for bad in [0x00, 0x02, 0xff] {
            let mut tampered = bytes.clone();
            tampered[alg_offset] = bad;
            assert!(Bundle::read(&tampered[..]).is_err(), "input alg {bad:#04x}");
        }
        // The output's alg byte follows its 8-byte value.
        let out_alg_offset = bytes.len() - TX_OUT_LEN + 8;
        let mut tampered = bytes.clone();
        tampered[out_alg_offset] = 0x02;
        assert!(Bundle::read(&tampered[..]).is_err());
        // Truncated anywhere.
        for len in [1, alg_offset + 1, alg_offset + 100, bytes.len() - 1] {
            assert!(Bundle::read(&bytes[..len]).is_err(), "length {len}");
        }
        // Non-canonical counts (PLAN-PQ3-SPEC §2.2a): zero inputs as `0xfd 0x00 0x00`, and
        // zero outputs as `0xfe 0 0 0 0`.
        assert!(Bundle::read(&[0xfd, 0x00, 0x00, 0x00][..]).is_err());
        assert!(Bundle::read(&[0x00, 0xfe, 0x00, 0x00, 0x00, 0x00][..]).is_err());
        // A count above the CompactSize bound.
        assert!(Bundle::read(&[0xfe, 0x01, 0x00, 0x00, 0x02][..]).is_err());
        // Value above MAX_MONEY.
        let mut tampered = bytes.clone();
        let value_offset = bytes.len() - TX_OUT_LEN;
        tampered[value_offset..value_offset + 8].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(Bundle::read(&tampered[..]).is_err());
    }

    fn signing_key(seed: u8) -> SigningKey {
        SigningKey::from_seeds(&[seed; 16], &[seed + 1; 16], &[seed + 2; 16])
    }

    fn spend(key: &SigningKey, witness: Witness) -> (TxIn<Authorized>, TxOut) {
        (
            TxIn::from_parts(OutPoint::new([1; 32], 0), 0, key.alg(), witness),
            TxOut::new(Zatoshis::const_from_u64(5), key.alg(), key.key_hash()),
        )
    }

    #[test]
    fn signatures_verify_only_for_their_key_message_and_hash_type() {
        let key = signing_key(1);
        assert_eq!(key.public_key().len(), ALG.public_key_len());
        let sighash = [9; 32];
        let witness = key.sign(&sighash, &[3; 16]);
        assert_eq!(witness.signature().len(), ALG.signature_len());
        assert_eq!(witness.sighash_type(), SIGHASH_ALL);
        let (txin, spent) = spend(&key, witness.clone());
        assert_eq!(verify_spend(&txin, &spent, &sighash), Ok(()));

        // Hedged signing: other randomness gives another valid signature.
        let other_rand = key.sign(&sighash, &[4; 16]);
        assert_ne!(other_rand.signature(), witness.signature());
        assert_eq!(
            verify_spend(&spend(&key, other_rand).0, &spent, &sighash),
            Ok(())
        );

        // Another message.
        assert_eq!(
            verify_spend(&txin, &spent, &[8; 32]),
            Err(SpendError::InvalidSignature)
        );
        // Another key's output.
        let other = signing_key(5);
        let other_spent = TxOut::new(spent.value(), ALG, other.key_hash());
        assert_eq!(
            verify_spend(&txin, &other_spent, &sighash),
            Err(SpendError::KeyHashMismatch)
        );
        // Another key's signature presented with this key.
        let forged = Witness::from_parts(
            ALG,
            key.public_key(),
            other.sign(&sighash, &[3; 16]).signature().to_vec(),
            SIGHASH_ALL,
        )
        .unwrap();
        assert_eq!(
            verify_spend(&spend(&key, forged).0, &spent, &sighash),
            Err(SpendError::InvalidSignature)
        );
        // A corrupted signature.
        let mut signature = witness.signature().to_vec();
        signature[1000] ^= 1;
        let corrupted = Witness::from_parts(ALG, key.public_key(), signature, SIGHASH_ALL).unwrap();
        assert_eq!(
            verify_spend(&spend(&key, corrupted).0, &spent, &sighash),
            Err(SpendError::InvalidSignature)
        );
        // Any hash type other than SIGHASH_ALL, even with a valid signature.
        for hash_type in [0x00, 0x02, 0x03, 0x81] {
            let other_type = Witness::from_parts(
                ALG,
                key.public_key(),
                witness.signature().to_vec(),
                hash_type,
            )
            .unwrap();
            assert_eq!(
                verify_spend(&spend(&key, other_type).0, &spent, &sighash),
                Err(SpendError::UnsupportedSighashType),
                "{hash_type:#04x}"
            );
        }
    }

    /// `SigningKey::sign` is FIPS 205 pure SLH-DSA with an empty context string (decision
    /// Q-PQ3-2): its signatures verify with the crate's context API and `ctx = []`, and not
    /// with another context or with the internal (context-free) interface.
    #[test]
    fn signing_is_pure_slh_dsa_with_an_empty_context() {
        let key = signing_key(7);
        let sighash = [6; 32];
        let witness = key.sign(&sighash, &[2; 16]);
        let verifying =
            slh_dsa::VerifyingKey::<slh_dsa::Sha2_128s>::try_from(&key.public_key()[..]).unwrap();
        let signature =
            slh_dsa::Signature::<slh_dsa::Sha2_128s>::try_from(witness.signature()).unwrap();
        assert!(
            verifying
                .try_verify_with_context(&sighash, &[], &signature)
                .is_ok()
        );
        assert!(
            verifying
                .try_verify_with_context(&sighash, b"TCASH-PQ3", &signature)
                .is_err()
        );
        assert!(
            verifying
                .slh_verify_internal(&[&sighash], &signature)
                .is_err()
        );
    }

    #[test]
    fn witnesses_have_their_algorithm_lengths() {
        assert!(Witness::from_parts(ALG, vec![0; 31], vec![0; 7_856], SIGHASH_ALL).is_none());
        assert!(Witness::from_parts(ALG, vec![0; 32], vec![0; 7_855], SIGHASH_ALL).is_none());
        assert!(Witness::from_parts(ALG, vec![0; 32], vec![0; 7_856], SIGHASH_ALL).is_some());
    }
}

#[cfg(test)]
mod key_derivation_tests {
    use super::*;

    /// PQ-L2 (PLAN-PQ3-SPEC §9, PLAN P22): fixed vectors for the seed `00 01 … 1f`. They pin the
    /// context string, the ZIP number 21584 (0x5450), the subpath, the seed expansion and FIPS 205
    /// key generation: two wallets must derive the same key from one seed, forever. The key
    /// hashes were checked independently (Python `hashlib.blake2b`, personalization
    /// `TcashPQ3_KeyHash`, over `0x01 ‖ pk`). The addresses for these key hashes are pinned in
    /// Zebra's `tcash_pq3_key_vectors_encode_to_pinned_addresses`.
    const VECTORS: [(u32, u32, u32, &str, &str); 4] = [
        (
            1034,
            0,
            0,
            "3ee5f224821f57a8c7eb71715fa94551399ee8a00b29ed4860d20c4e140cfa98",
            "48ec0634192c907599b8a73d62258db0b77a6886859aa05b0e894025e23861c5",
        ),
        (
            1034,
            0,
            1,
            "b914bc8aa61ee1d505a94a39b76d02478013aca79e255e9e9c1eb1e1dd343371",
            "669604d338ae392ec052e5cdf33ba048d849db41e7b3c36b9ed25c8fa000cb4c",
        ),
        (
            1034,
            1,
            0,
            "a65b38da25aaff244100856f9cb7b124f14d8a7c75249b11ccab45ef61d6e8aa",
            "2b499770447a3f711fc9e54aaab275704f4d93ea3f4c885ca09ba03160ee50d3",
        ),
        (
            1,
            0,
            0,
            "c77ac70ac6868b463cfa8d748290a06387f0caaffd32565e9ac901e455fe2087",
            "84e075b47791133c904480b7a438d7cda1b3469f159d02bc9c6235f59a1dd31c",
        ),
    ];

    fn seed() -> [u8; 32] {
        core::array::from_fn(|i| i as u8)
    }

    #[test]
    fn seed_derivation_vectors() {
        assert_eq!(TCASH_PQ3_ZIP_NUMBER, 21584);
        assert_eq!(TCASH_PQ3_CONTEXT_STRING, b"TCASH PQ3 SLH-DSA");
        for (coin_type, account, index, pk, key_hash) in VECTORS {
            let key = SigningKey::from_seed(&seed(), coin_type, account, index).unwrap();
            assert_eq!(hex::encode(key.public_key()), pk);
            assert_eq!(hex::encode(key.key_hash().as_bytes()), key_hash);
            // The derived key signs and verifies.
            let witness = key.sign(&[9; 32], &[0; SLH_DSA_SHA2_128S_RAND_LEN]);
            let spent = TxOut::new(Zatoshis::ZERO, key.alg(), key.key_hash());
            let txin = TxIn::from_parts(OutPoint::new([0; 32], 0), 0, key.alg(), witness);
            assert_eq!(verify_spend(&txin, &spent, &[9; 32]), Ok(()));
        }
    }

    #[test]
    fn seed_derivation_rejects_invalid_input() {
        assert_eq!(
            SigningKey::from_seed(&[0; 31], 1, 0, 0).unwrap_err(),
            KeyDerivationError::InvalidInput
        );
        assert_eq!(
            SigningKey::from_seed(&[0; 253], 1, 0, 0).unwrap_err(),
            KeyDerivationError::InvalidInput
        );
        assert_eq!(
            SigningKey::from_seed(&seed(), 1 << 31, 0, 0).unwrap_err(),
            KeyDerivationError::InvalidInput
        );
        assert!(SigningKey::from_seed(&[0; 252], 1, 0, (1 << 31) - 1).is_ok());
    }
}
