//! Transparent Zcash address.

use zcash_address::{ConversionError, TryFromAddress, ZcashAddress};
use zcash_protocol::consensus::NetworkType;

use crate::types::{PqLock, ScriptType};

/// A transparent Zcash address.
///
/// Holds the canonical encoded string, and only ever a string that is a
/// well-formed transparent (P2PKH or P2SH) address. The constructor
/// [`try_new`](TransparentAddress::try_new) is the one place the format is
/// checked, so every consumer inherits a validated address for free: there is
/// no unchecked door.
///
/// # What validates
///
/// Construction parses the string with the `zcash_address` protocol library and
/// accepts *only* the two transparent kinds. Shielded (Sapling), unified,
/// Sprout, and TEX addresses decode successfully but are rejected as
/// [`TransparentAddressError::NotTransparent`]; anything that does not decode as
/// a Zcash address at all is rejected as
/// [`TransparentAddressError::Undecodable`] with the parser's reason preserved.
///
/// The address library's parser stays inside this module. What the address
/// *is* is exposed as its network, in the protocol's own [`NetworkType`], and
/// its script form, as Zaino's [`ScriptType`].
///
/// # Network-blindness
///
/// A transparent address is accepted regardless of which network it encodes
/// for; the network is then reported by [`network`](TransparentAddress::network).
/// The primitive states what the address *is*; deciding whether that network is
/// the one a given query should act on is the consumer's policy, not the
/// address's invariant.
///
/// # Stored metadata
///
/// The network and script form are parsed once at construction and stored
/// alongside the string, so [`network`](TransparentAddress::network) and
/// [`script_type`](TransparentAddress::script_type) are field reads rather than
/// a re-parse on every call. The two extra machine words are cheaper than
/// re-running base58 decoding at each accessor, and both are `Copy` so the
/// struct stays cheap to clone.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TransparentAddress {
    encoded: String,
    network: NetworkType,
    script_type: ScriptType,
    /// TCASH (ZN7): the lock of a PQ3 (`tcpq…`) address; `None` for P2PKH and P2SH.
    pq3: Option<PqLock>,
}

impl TransparentAddress {
    /// Parses and validates a transparent address string.
    ///
    /// # Errors
    ///
    /// - [`TransparentAddressError::Undecodable`] if the string is not a
    ///   decodable Zcash address.
    /// - [`TransparentAddressError::NotTransparent`] if it decodes as a Zcash
    ///   address of a non-transparent kind (shielded, unified, Sprout, TEX).
    pub fn try_new(address: impl Into<String>) -> Result<Self, TransparentAddressError> {
        let encoded = address.into();
        let parsed = ZcashAddress::try_from_encoded(&encoded)
            .map_err(|e| TransparentAddressError::Undecodable(e.to_string()))?;

        // `convert` dispatches on the parsed address kind without checking the
        // network, so acceptance is network-blind. The `(NetworkType, _)` impl
        // pairs the network with the inner conversion's result. The only failure
        // it can produce for a successfully decoded address is `Unsupported`,
        // raised by the defaulted non-transparent arms of `ScriptType`'s impl
        // below — hence any error here means "decoded, but not transparent".
        let (network, script_type) = parsed
            .convert::<(NetworkType, ScriptType)>()
            .map_err(|e| TransparentAddressError::NotTransparent(e.to_string()))?;

        Ok(Self {
            encoded,
            network,
            script_type,
            pq3: None,
        })
    }

    /// TCASH (PLAN-PHASE4 ZN7): as [`try_new`](Self::try_new), but also accepts a post-quantum
    /// transparent (PQ3, `tcpq…`) address.
    ///
    /// Only the address queries backed by Zaino's PQ3 index call this; every other consumer
    /// keeps [`try_new`](Self::try_new), which refuses PQ3 addresses (fail closed). A PQ3
    /// address has no script: its [`script_type`](Self::script_type) is
    /// [`ScriptType::NonStandard`] and its lock is [`pq3_lock`](Self::pq3_lock). A PQ3 address
    /// decodes only under a TCASH network type, so the caller's network check decides whether it
    /// is for the served network.
    pub fn try_new_with_pq3(address: impl Into<String>) -> Result<Self, TransparentAddressError> {
        let encoded = address.into();
        let parsed = ZcashAddress::try_from_encoded(&encoded)
            .map_err(|e| TransparentAddressError::Undecodable(e.to_string()))?;
        let (network, kind) = parsed
            .convert::<(NetworkType, AddressKind)>()
            .map_err(|e| TransparentAddressError::NotTransparent(e.to_string()))?;
        let (script_type, pq3) = match kind {
            AddressKind::Script(script_type) => (script_type, None),
            AddressKind::Pq3(lock) => (ScriptType::NonStandard, Some(lock)),
        };
        Ok(Self {
            encoded,
            network,
            script_type,
            pq3,
        })
    }

    /// TCASH (ZN7): the lock (`alg ‖ key_hash`) of a PQ3 address; `None` for P2PKH and P2SH.
    pub fn pq3_lock(&self) -> Option<PqLock> {
        self.pq3
    }

    /// The network this address encodes for.
    ///
    /// Transparent testnet and regtest addresses share one encoding, so an
    /// address parsed from a string is only ever [`NetworkType::Main`] or
    /// [`NetworkType::Test`].
    pub fn network(&self) -> NetworkType {
        self.network
    }

    /// The transparent script form this address pays to — [`ScriptType::P2PKH`]
    /// or [`ScriptType::P2SH`].
    pub fn script_type(&self) -> ScriptType {
        self.script_type
    }

    /// The canonical encoded address string.
    pub fn as_str(&self) -> &str {
        &self.encoded
    }
}

impl core::fmt::Display for TransparentAddress {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{}", self.encoded)
    }
}

impl From<TransparentAddress> for String {
    fn from(a: TransparentAddress) -> Self {
        a.encoded
    }
}

/// Reads the script form off a parsed address.
///
/// Only the two transparent arms are implemented; the defaulted arms reject
/// every other kind (shielded, unified, Sprout, TEX) as `Unsupported`, which
/// [`TransparentAddress::try_new`] reports as
/// [`TransparentAddressError::NotTransparent`].
impl TryFromAddress for ScriptType {
    // No transparent arm produces a user error, so the user-error channel is
    // uninhabited.
    type Error = core::convert::Infallible;

    fn try_from_transparent_p2pkh(
        _net: NetworkType,
        _data: [u8; 20],
    ) -> Result<Self, ConversionError<Self::Error>> {
        Ok(ScriptType::P2PKH)
    }

    fn try_from_transparent_p2sh(
        _net: NetworkType,
        _data: [u8; 20],
    ) -> Result<Self, ConversionError<Self::Error>> {
        Ok(ScriptType::P2SH)
    }
}

/// TCASH (ZN7): what [`TransparentAddress::try_new_with_pq3`] accepts: a transparent script form
/// or a PQ3 lock.
enum AddressKind {
    Script(ScriptType),
    Pq3(PqLock),
}

impl TryFromAddress for AddressKind {
    type Error = core::convert::Infallible;

    fn try_from_transparent_p2pkh(
        _net: NetworkType,
        _data: [u8; 20],
    ) -> Result<Self, ConversionError<Self::Error>> {
        Ok(AddressKind::Script(ScriptType::P2PKH))
    }

    fn try_from_transparent_p2sh(
        _net: NetworkType,
        _data: [u8; 20],
    ) -> Result<Self, ConversionError<Self::Error>> {
        Ok(AddressKind::Script(ScriptType::P2SH))
    }

    fn try_from_pq_transparent(
        _net: NetworkType,
        data: [u8; PqLock::LEN],
    ) -> Result<Self, ConversionError<Self::Error>> {
        Ok(AddressKind::Pq3(PqLock(data)))
    }
}

/// Why a string was rejected as a transparent address.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TransparentAddressError {
    /// The string is not a decodable Zcash address. Carries the parser's reason.
    #[error("not a decodable Zcash address: {0}")]
    Undecodable(String),
    /// The string decodes as a Zcash address, but not a transparent one
    /// (shielded, unified, Sprout, or TEX).
    #[error("not a transparent address: {0}")]
    NotTransparent(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    // Real vectors. The mainnet pair is from `zcash_address`'s own encoding
    // tests; the testnet pair and the shielded / unified / Sprout rejections
    // are the vectors pinned in `zaino-address`'s classifier tests.
    const MAINNET_P2PKH: &str = "t1Hsc1LR8yKnbbe3twRp88p6vFfC5t7DLbs";
    const MAINNET_P2SH: &str = "t3JZcvsuaXE6ygokL4XUiZSTrQBUoPYFnXJ";
    const TESTNET_P2PKH: &str = "tmVqEASZxBNKFTbmASZikGa5fPLkd68iJyx";
    const TESTNET_P2SH: &str = "t2MjoXQ2iDrjG9QXNZNCY9io8ecN4FJYK1u";
    const SAPLING: &str = "zregtestsapling1jalqhycwumq3unfxlzyzcktq3n478n82k2wacvl8gwfxk6ahshkxmtp2034qj28n7gl92ka5wca";
    const UNIFIED: &str = "uregtest1njwg60x0jarhyuuxrcdvw854p68cgdfe85822lmclc7z9vy9xqr7t49n3d97k2dwlee82skwwe0ens0rc06p4vr04tvd3j9ckl3qry83ckay4l4ngdq9atg7vuj9z58tfjs0mnsgyrnprtqfv8almu564z498zy6tp2aa569tk8fyhdazyhytel2m32awe4kuy6qq996um3ljaajj36";
    const SPROUT: &str = "ztfhKyLouqi8sSwjRm4YMQdWPjTmrJ4QgtziVQ1Kd1e9EsRHYKofjoJdF438FwcUQnix8yrbSrzPpJJNABewgNffs5d4YZJ";
    const TEX: &str = "textest1qyqszqgpqyqszqgpqyqszqgpqyqszqgpfcjgfy";

    /// TCASH (ZN7): `try_new_with_pq3` accepts a PQ3 address of every TCASH network, with its
    /// lock; `try_new` keeps refusing it; both accept a P2PKH address without a lock.
    #[test]
    fn pq3_addresses_only_through_try_new_with_pq3() {
        use zcash_address::{ToAddress as _, ZcashAddress};

        let mut data = [9u8; PqLock::LEN];
        data[0] = 1;
        for net in [
            NetworkType::TcashMain,
            NetworkType::TcashTest,
            NetworkType::TcashRegtest,
        ] {
            let encoded = ZcashAddress::from_pq_transparent(net, data)
                .expect("a PQ3 address on a TCASH network")
                .encode();
            assert!(encoded.starts_with("tcpq"));
            let address = TransparentAddress::try_new_with_pq3(encoded.clone()).expect("PQ3");
            assert_eq!(address.network(), net);
            assert_eq!(address.pq3_lock(), Some(PqLock(data)));
            assert_eq!(address.script_type(), ScriptType::NonStandard);
            assert_eq!(address.as_str(), encoded);
            assert!(matches!(
                TransparentAddress::try_new(encoded),
                Err(TransparentAddressError::NotTransparent(_))
            ));
        }
        let p2pkh = TransparentAddress::try_new_with_pq3(MAINNET_P2PKH).expect("P2PKH");
        assert_eq!(p2pkh.pq3_lock(), None);
        assert_eq!(
            p2pkh,
            TransparentAddress::try_new(MAINNET_P2PKH).expect("P2PKH")
        );
        assert!(TransparentAddress::try_new_with_pq3(SAPLING).is_err());
    }

    #[test]
    fn mainnet_p2pkh_accepted() {
        let a = TransparentAddress::try_new(MAINNET_P2PKH).expect("valid mainnet t1");
        assert_eq!(a.network(), NetworkType::Main);
        assert_eq!(a.script_type(), ScriptType::P2PKH);
        assert_eq!(a.as_str(), MAINNET_P2PKH);
    }

    #[test]
    fn mainnet_p2sh_accepted() {
        let a = TransparentAddress::try_new(MAINNET_P2SH).expect("valid mainnet t3");
        assert_eq!(a.network(), NetworkType::Main);
        assert_eq!(a.script_type(), ScriptType::P2SH);
    }

    #[test]
    fn testnet_p2pkh_accepted() {
        let a = TransparentAddress::try_new(TESTNET_P2PKH).expect("valid testnet tm");
        assert_eq!(a.network(), NetworkType::Test);
        assert_eq!(a.script_type(), ScriptType::P2PKH);
    }

    #[test]
    fn testnet_p2sh_accepted() {
        let a = TransparentAddress::try_new(TESTNET_P2SH).expect("valid testnet t2");
        assert_eq!(a.network(), NetworkType::Test);
        assert_eq!(a.script_type(), ScriptType::P2SH);
    }

    #[test]
    fn garbage_is_undecodable() {
        assert!(matches!(
            TransparentAddress::try_new("not an address"),
            Err(TransparentAddressError::Undecodable(_))
        ));
    }

    /// A valid t1 address with its final character mutated: still base58, but
    /// the checksum no longer holds, so it does not decode.
    #[test]
    fn bad_checksum_is_undecodable() {
        let mutated = "t1Hsc1LR8yKnbbe3twRp88p6vFfC5t7DLbt";
        assert_ne!(mutated, MAINNET_P2PKH);
        assert!(matches!(
            TransparentAddress::try_new(mutated),
            Err(TransparentAddressError::Undecodable(_))
        ));
    }

    #[test]
    fn shielded_is_not_transparent() {
        assert!(matches!(
            TransparentAddress::try_new(SAPLING),
            Err(TransparentAddressError::NotTransparent(_))
        ));
    }

    #[test]
    fn unified_is_not_transparent() {
        assert!(matches!(
            TransparentAddress::try_new(UNIFIED),
            Err(TransparentAddressError::NotTransparent(_))
        ));
    }

    #[test]
    fn sprout_is_not_transparent() {
        assert!(matches!(
            TransparentAddress::try_new(SPROUT),
            Err(TransparentAddressError::NotTransparent(_))
        ));
    }

    #[test]
    fn tex_is_not_transparent() {
        assert!(matches!(
            TransparentAddress::try_new(TEX),
            Err(TransparentAddressError::NotTransparent(_))
        ));
    }

    #[test]
    fn round_trips_through_string_and_display() {
        let a = TransparentAddress::try_new(MAINNET_P2PKH).expect("valid mainnet t1");
        assert_eq!(a.to_string(), MAINNET_P2PKH);
        assert_eq!(String::from(a), MAINNET_P2PKH);
    }
}
