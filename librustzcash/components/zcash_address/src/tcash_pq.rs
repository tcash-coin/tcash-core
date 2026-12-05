//! Constants and checks for TCASH post-quantum transparent (PQ3) addresses and receivers.
//!
//! A PQ3 address or unified-address receiver carries `alg ‖ key_hash`: a one-byte signature
//! algorithm identifier followed by the 32-byte hash of the public key. These encodings exist
//! only on the TCASH networks.

/// The algorithm identifier for SLH-DSA-SHA2-128s (FIPS 205), the only PQ3 algorithm defined.
pub const ALG_SLH_DSA_SHA2_128S: u8 = 0x01;

/// The length of a PQ3 key hash in bytes.
pub const KEY_HASH_LEN: usize = 32;

/// The length of the data of a PQ3 address or receiver: the algorithm byte and the key hash.
pub const DATA_LEN: usize = 1 + KEY_HASH_LEN;

/// The unified-address data typecode of a PQ3 receiver on the TCASH networks.
///
/// On Zcash networks this typecode has no meaning, and a receiver with it is an unknown
/// receiver, as for any other unassigned typecode.
pub const RECEIVER_TYPECODE: u32 = 0x5450;

/// Returns whether `data` is well-formed PQ3 address or receiver data: [`DATA_LEN`] bytes
/// whose first byte is a defined algorithm identifier.
pub fn is_valid_data(data: &[u8]) -> bool {
    data.len() == DATA_LEN && data[0] == ALG_SLH_DSA_SHA2_128S
}
