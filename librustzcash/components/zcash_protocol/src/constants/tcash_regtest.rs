//! Constants for the TCASH regression-test network.
//!
//! Only [`COIN_TYPE`] is public. The remaining values back the deprecated
//! [`NetworkConstants`](crate::consensus::NetworkConstants) methods; their public homes are
//! `zcash_address::constants` and `zcash_keys::constants`.

/// The TCASH regtest coin type: the [SLIP 44] coin type shared by all test networks.
///
/// [SLIP 44]: https://github.com/satoshilabs/slips/blob/master/slip-0044.md
pub const COIN_TYPE: u32 = 1;

/// The HRP for a Bech32-encoded Sapling extended spending key.
pub(crate) const HRP_SAPLING_EXTENDED_SPENDING_KEY: &str = "secret-extended-key-tcashregtest";

/// The HRP for a Bech32-encoded Sapling extended full viewing key.
pub(crate) const HRP_SAPLING_EXTENDED_FULL_VIEWING_KEY: &str = "tcxviewregtest";

/// The HRP for a Bech32-encoded Sapling payment address.
pub(crate) const HRP_SAPLING_PAYMENT_ADDRESS: &str = "tcsregtest";

/// The prefix for a Base58Check-encoded Sprout address.
pub(crate) const B58_SPROUT_ADDRESS_PREFIX: [u8; 2] = [0x0a, 0x8c];

/// The prefix for a Base58Check-encoded secret key.
pub(crate) const B58_SECRET_KEY_PREFIX: [u8; 1] = [0xba];

/// The prefix for a Base58Check-encoded P2PKH address.
pub(crate) const B58_PUBKEY_ADDRESS_PREFIX: [u8; 2] = [0x0f, 0x12];

/// The prefix for a Base58Check-encoded P2SH address.
pub(crate) const B58_SCRIPT_ADDRESS_PREFIX: [u8; 2] = [0x0e, 0xa7];

/// The HRP for a Bech32m-encoded [ZIP 320] TEX address.
///
/// [ZIP 320]: https://zips.z.cash/zip-0320
pub(crate) const HRP_TEX_ADDRESS: &str = "tctexregtest";

/// The HRP for a Bech32m-encoded Unified Address.
pub(crate) const HRP_UNIFIED_ADDRESS: &str = "tcuregtest";

/// The HRP for a Bech32m-encoded Unified FVK.
pub(crate) const HRP_UNIFIED_FVK: &str = "tcuviewregtest";

/// The HRP for a Bech32m-encoded Unified IVK.
pub(crate) const HRP_UNIFIED_IVK: &str = "tcuivkregtest";
