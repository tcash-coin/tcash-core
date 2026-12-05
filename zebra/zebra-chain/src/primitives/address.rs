//! `zcash_address` conversion to `zebra_chain` address types.
//!
//! Usage: <https://docs.rs/zcash_address/0.2.0/zcash_address/trait.TryFromAddress.html#examples>

use zcash_address::unified::{self, Container};
use zcash_protocol::consensus::NetworkType;

use crate::{parameters::NetworkKind, transparent, BoxError};

/// Zcash address variants
pub enum Address {
    /// Transparent address
    Transparent(transparent::Address),

    /// Sapling address
    Sapling {
        /// Address' network kind
        network: NetworkKind,

        /// Sapling address
        address: sapling_crypto::PaymentAddress,
    },

    /// Unified address
    Unified {
        /// Address' network kind
        network: NetworkKind,

        /// Unified address
        unified_address: zcash_address::unified::Address,

        /// Orchard address
        orchard: Option<orchard::Address>,

        /// Sapling address
        sapling: Option<sapling_crypto::PaymentAddress>,

        /// Transparent address
        transparent: Option<transparent::Address>,
    },
}

impl zcash_address::TryFromAddress for Address {
    // TODO: crate::serialization::SerializationError
    type Error = BoxError;

    fn try_from_transparent_p2pkh(
        network: NetworkType,
        data: [u8; 20],
    ) -> Result<Self, zcash_address::ConversionError<Self::Error>> {
        Ok(Self::Transparent(transparent::Address::from_pub_key_hash(
            network_kind(network)?,
            data,
        )))
    }

    fn try_from_transparent_p2sh(
        network: NetworkType,
        data: [u8; 20],
    ) -> Result<Self, zcash_address::ConversionError<Self::Error>> {
        Ok(Self::Transparent(transparent::Address::from_script_hash(
            network_kind(network)?,
            data,
        )))
    }

    fn try_from_sapling(
        network: NetworkType,
        data: [u8; 43],
    ) -> Result<Self, zcash_address::ConversionError<Self::Error>> {
        let network = network_kind(network)?;
        sapling_crypto::PaymentAddress::from_bytes(&data)
            .map(|address| Self::Sapling { address, network })
            .ok_or_else(|| BoxError::from("not a valid sapling address").into())
    }

    fn try_from_unified(
        network: NetworkType,
        unified_address: zcash_address::unified::Address,
    ) -> Result<Self, zcash_address::ConversionError<Self::Error>> {
        let network = network_kind(network)?;
        let mut orchard = None;
        let mut sapling = None;
        let mut transparent = None;

        for receiver in unified_address.items().into_iter() {
            match receiver {
                unified::Receiver::Orchard(data) => {
                    orchard = orchard::Address::from_raw_address_bytes(&data).into();
                    // ZIP 316: Consumers MUST reject Unified Addresses/Viewing Keys in
                    // which any constituent Item does not meet the validation
                    // requirements of its encoding.
                    if orchard.is_none() {
                        return Err(BoxError::from(
                            "Unified Address contains an invalid Orchard receiver.",
                        )
                        .into());
                    }
                }
                unified::Receiver::Sapling(data) => {
                    sapling = sapling_crypto::PaymentAddress::from_bytes(&data);
                    // ZIP 316: Consumers MUST reject Unified Addresses/Viewing Keys in
                    // which any constituent Item does not meet the validation
                    // requirements of its encoding.
                    if sapling.is_none() {
                        return Err(BoxError::from(
                            "Unified Address contains an invalid Sapling receiver",
                        )
                        .into());
                    }
                }
                unified::Receiver::P2pkh(data) => {
                    transparent = Some(transparent::Address::from_pub_key_hash(network, data));
                }
                unified::Receiver::P2sh(data) => {
                    transparent = Some(transparent::Address::from_script_hash(network, data));
                }
                unified::Receiver::Unknown { .. } => {
                    return Err(BoxError::from("Unsupported receiver in a Unified Address.").into());
                }
            }
        }

        Ok(Self::Unified {
            network,
            unified_address,
            orchard,
            sapling,
            transparent,
        })
    }

    fn try_from_tex(
        network: NetworkType,
        data: [u8; 20],
    ) -> Result<Self, zcash_address::ConversionError<Self::Error>> {
        Ok(Self::Transparent(transparent::Address::from_tex(
            network_kind(network)?,
            data,
        )))
    }
}

impl Address {
    /// Returns the network for the address.
    pub fn network(&self) -> NetworkKind {
        match &self {
            Self::Transparent(address) => address.network_kind(),
            Self::Sapling { network, .. } | Self::Unified { network, .. } => *network,
        }
    }

    /// Returns true if the address is PayToScriptHash
    /// Returns false if the address is PayToPublicKeyHash or shielded.
    pub fn is_script_hash(&self) -> bool {
        match &self {
            Self::Transparent(address) => address.is_script_hash(),
            Self::Sapling { .. } | Self::Unified { .. } => false,
        }
    }

    /// Returns true if address is of the [`Address::Transparent`] variant.
    /// Returns false if otherwise.
    pub fn is_transparent(&self) -> bool {
        matches!(self, Self::Transparent(_))
    }

    /// Returns the payment address for transparent or sapling addresses.
    pub fn payment_address(&self) -> Option<String> {
        use zcash_address::{ToAddress, ZcashAddress};

        match &self {
            Self::Transparent(address) => Some(address.to_string()),
            Self::Sapling { address, network } => {
                let data = address.to_bytes();
                let address = ZcashAddress::from_sapling(network.into(), data);
                Some(address.encode())
            }
            Self::Unified { .. } => None,
        }
    }
}

/// A `zcash_protocol` [`NetworkType`] that has no Zebra [`NetworkKind`].
///
/// Every known [`NetworkType`] now has a [`NetworkKind`], so this is not returned for them.
/// It is kept so that the conversion stays fallible if new network types are added.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("{0:?} addresses are not supported by this node")]
pub struct UnsupportedNetworkType(pub NetworkType);

impl TryFrom<NetworkType> for NetworkKind {
    type Error = UnsupportedNetworkType;

    fn try_from(network: NetworkType) -> Result<Self, Self::Error> {
        match network {
            NetworkType::Main => Ok(NetworkKind::Mainnet),
            NetworkType::Test => Ok(NetworkKind::Testnet),
            NetworkType::Regtest => Ok(NetworkKind::Regtest),
            NetworkType::TcashMain => Ok(NetworkKind::TcashMainnet),
            NetworkType::TcashTest => Ok(NetworkKind::TcashTestnet),
            NetworkType::TcashRegtest => Ok(NetworkKind::TcashRegtest),
        }
    }
}

/// Converts an address's network type for [`zcash_address::TryFromAddress`].
fn network_kind(
    network: NetworkType,
) -> Result<NetworkKind, zcash_address::ConversionError<BoxError>> {
    NetworkKind::try_from(network)
        .map_err(|error| zcash_address::ConversionError::User(error.into()))
}

impl From<NetworkKind> for NetworkType {
    fn from(network: NetworkKind) -> Self {
        match network {
            NetworkKind::Mainnet => NetworkType::Main,
            NetworkKind::Testnet => NetworkType::Test,
            NetworkKind::Regtest => NetworkType::Regtest,
            NetworkKind::TcashMainnet => NetworkType::TcashMain,
            NetworkKind::TcashTestnet => NetworkType::TcashTest,
            NetworkKind::TcashRegtest => NetworkType::TcashRegtest,
        }
    }
}

impl From<&NetworkKind> for NetworkType {
    fn from(network: &NetworkKind) -> Self {
        (*network).into()
    }
}

#[cfg(test)]
mod tcash_tests {
    use zcash_address::{
        unified::{self, Encoding},
        ToAddress, ZcashAddress,
    };
    use zcash_protocol::consensus::NetworkType;

    use super::Address;
    use crate::parameters::NetworkKind;

    /// Placeholder key-hash and receiver bytes.
    const DATA_BYTE: u8 = 0x42;

    const TCASH_NETWORKS: [NetworkType; 3] = [
        NetworkType::TcashMain,
        NetworkType::TcashTest,
        NetworkType::TcashRegtest,
    ];

    /// Returns the raw bytes of a valid Orchard address.
    fn valid_orchard_receiver() -> [u8; 43] {
        let sk = orchard::keys::SpendingKey::from_bytes([DATA_BYTE; 32])
            .expect("this spending key is valid");
        orchard::keys::FullViewingKey::from(&sk)
            .address_at(0u32, orchard::keys::Scope::External)
            .to_raw_address_bytes()
    }

    /// Returns a TCASH address of each kind that Zebra can convert from placeholder bytes.
    ///
    /// Sapling is left out: placeholder bytes are not a valid Sapling address.
    fn tcash_addresses(net: NetworkType) -> Vec<ZcashAddress> {
        let ua = unified::Address::try_from_items(
            unified::Revision::R0,
            vec![unified::Uitem::Data(unified::Receiver::Orchard(
                valid_orchard_receiver(),
            ))],
        )
        .expect("an Orchard-only unified address is valid");
        vec![
            ZcashAddress::from_transparent_p2pkh(net, [DATA_BYTE; 20]),
            ZcashAddress::from_transparent_p2sh(net, [DATA_BYTE; 20]),
            ZcashAddress::from_tex(net, [DATA_BYTE; 20]),
            ZcashAddress::from_unified(net, ua),
        ]
    }

    /// The Zebra kind that an address encoded for `net` decodes to.
    ///
    /// Base58 transparent addresses on TCASH Regtest share TCASH Testnet's encoding, so they
    /// decode as TCASH Testnet, like Zcash Regtest's decode as Zcash Testnet.
    fn decoded_kind(net: NetworkType, address: &ZcashAddress) -> NetworkKind {
        // TCASH Base58 transparent addresses start with `T1`, `T3`, `Tm` or `T2`.
        let is_base58 = address.encode().starts_with('T');
        match (net, is_base58) {
            (NetworkType::TcashRegtest, true) => NetworkKind::TcashTestnet,
            _ => NetworkKind::try_from(net).expect("TCASH network types have kinds"),
        }
    }

    /// Every TCASH-encoded address converts to its TCASH network kind, never to a Zcash kind.
    #[test]
    fn tcash_addresses_convert_to_tcash_network_kinds() {
        for net in TCASH_NETWORKS {
            let kind = NetworkKind::try_from(net).expect("TCASH network types have kinds");
            assert!(kind.is_tcash());
            assert_eq!(NetworkType::from(kind), net);

            for address in tcash_addresses(net) {
                let encoded = address.encode();

                // Converting the address, directly or after decoding its string, gives the
                // kind that the encoding identifies.
                let expected = decoded_kind(net, &address);
                let converted = address
                    .clone()
                    .convert::<Address>()
                    .unwrap_or_else(|error| panic!("{encoded}: {error:?}"));
                assert_eq!(converted.network(), expected, "{encoded}");

                let decoded = encoded
                    .parse::<ZcashAddress>()
                    .expect("valid encoding")
                    .convert::<Address>()
                    .unwrap_or_else(|error| panic!("{encoded}: {error:?}"));
                assert_eq!(decoded.network(), expected, "{encoded}");
                assert!(decoded.network().is_tcash(), "{encoded}");

                // TCASH addresses never share a transparent encoding with Zcash networks.
                for zcash_kind in [
                    NetworkKind::Mainnet,
                    NetworkKind::Testnet,
                    NetworkKind::Regtest,
                ] {
                    assert!(
                        !decoded
                            .network()
                            .shares_transparent_encoding_with(zcash_kind),
                        "{encoded}"
                    );
                    assert!(!zcash_kind.shares_transparent_encoding_with(decoded.network()));
                }
                assert!(decoded.network().shares_transparent_encoding_with(kind));
            }
        }
    }

    /// TCASH transparent addresses round-trip through Zebra's own transparent address type.
    #[test]
    fn tcash_transparent_addresses_round_trip() {
        use crate::{serialization::ZcashSerialize, transparent};

        for net in TCASH_NETWORKS {
            let kind = NetworkKind::try_from(net).expect("TCASH network types have kinds");
            // TCASH Regtest Base58 addresses decode as TCASH Testnet.
            let base58_kind = match kind {
                NetworkKind::TcashRegtest => NetworkKind::TcashTestnet,
                other => other,
            };

            for (zebra_address, expected_kind) in [
                (
                    transparent::Address::from_pub_key_hash(kind, [DATA_BYTE; 20]),
                    base58_kind,
                ),
                (
                    transparent::Address::from_script_hash(kind, [DATA_BYTE; 20]),
                    base58_kind,
                ),
                (transparent::Address::from_tex(kind, [DATA_BYTE; 20]), kind),
            ] {
                let encoded = zebra_address.to_string();
                let parsed: transparent::Address = encoded.parse().expect("valid address");
                assert_eq!(parsed.network_kind(), expected_kind, "{encoded}");
                assert_eq!(parsed.hash_bytes(), [DATA_BYTE; 20]);
                assert_eq!(parsed.to_string(), encoded);

                // Zebra encodes the same string as zcash_address.
                let zcash_address: ZcashAddress = zebra_address.into();
                assert_eq!(zcash_address.encode(), encoded);
            }

            assert!(
                transparent::Address::from_pub_key_hash(kind, [DATA_BYTE; 20])
                    .to_string()
                    .starts_with('T')
            );

            // TCASH TEX addresses have no binary encoding.
            assert_eq!(kind.tex_address_prefix(), None);
            assert!(transparent::Address::from_tex(kind, [DATA_BYTE; 20])
                .zcash_serialize_to_vec()
                .is_err());
        }

        // The Zcash TEX prefixes are unchanged.
        assert_eq!(
            NetworkKind::Mainnet.tex_address_prefix(),
            Some([0x1c, 0xb8])
        );
        assert_eq!(
            NetworkKind::Testnet.tex_address_prefix(),
            Some([0x1d, 0x25])
        );
        assert_eq!(
            NetworkKind::Regtest.tex_address_prefix(),
            Some([0x1d, 0x25])
        );
    }

    /// Zcash transparent address kinds still share encodings exactly as before.
    #[test]
    fn zcash_transparent_encoding_compatibility_is_unchanged() {
        use NetworkKind::*;
        for (a, b, expected) in [
            (Mainnet, Mainnet, true),
            (Mainnet, Testnet, false),
            (Mainnet, Regtest, false),
            (Testnet, Regtest, true),
            (Testnet, Testnet, true),
            (Regtest, Regtest, true),
            (TcashMainnet, TcashMainnet, true),
            (TcashMainnet, TcashTestnet, false),
            (TcashTestnet, TcashRegtest, true),
            (TcashMainnet, Mainnet, false),
            (TcashTestnet, Testnet, false),
            (TcashRegtest, Regtest, false),
        ] {
            assert_eq!(a.shares_transparent_encoding_with(b), expected, "{a} {b}");
            assert_eq!(b.shares_transparent_encoding_with(a), expected, "{b} {a}");
        }
    }

    /// The Zcash network types still convert to their Zebra kinds.
    #[test]
    fn zcash_network_types_still_convert() {
        for (net, kind) in [
            (NetworkType::Main, NetworkKind::Mainnet),
            (NetworkType::Test, NetworkKind::Testnet),
            (NetworkType::Regtest, NetworkKind::Regtest),
        ] {
            assert_eq!(NetworkKind::try_from(net), Ok(kind));
            let address = ZcashAddress::from_transparent_p2pkh(net, [DATA_BYTE; 20]);
            assert!(address.convert::<Address>().is_ok());
        }
    }
}
