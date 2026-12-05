//! Response type for the `validateaddress` RPC.

use derive_getters::Getters;
use derive_new::new;
use jsonrpsee::core::RpcResult;
use zebra_chain::{parameters::Network, primitives};

use crate::methods::types::validate_address;

/// `validateaddress` response
#[derive(
    Clone, Default, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, Getters, new,
)]
pub struct ValidateAddressResponse {
    /// Whether the address is valid.
    ///
    /// If not, this is the only property returned.
    #[serde(rename = "isvalid")]
    pub(crate) is_valid: bool,

    /// The zcash address that has been validated.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) address: Option<String>,

    /// If the key is a script.
    #[serde(rename = "isscript")]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[getter(copy)]
    pub(crate) is_script: Option<bool>,
}

impl ValidateAddressResponse {
    /// Creates an empty response with `isvalid` of false.
    pub fn invalid() -> Self {
        Self::default()
    }
}

/// Checks if a zcash transparent address of type P2PKH, P2SH or TEX is valid.
/// Returns information about the given address if valid.
pub fn validate_address(
    network: Network,
    raw_address: String,
) -> RpcResult<ValidateAddressResponse> {
    let Ok(address) = raw_address.parse::<zcash_address::ZcashAddress>() else {
        return Ok(ValidateAddressResponse::invalid());
    };

    // TCASH (PLAN-PQ3-SPEC §8, §10): a post-quantum transparent (PQ3) `tcpq…` address is a valid
    // transparent address on the TCASH network it was encoded for. It is not a script.
    match tcash_pq_address(&network, &address) {
        Some(true) => {
            return Ok(ValidateAddressResponse {
                address: Some(raw_address),
                is_valid: true,
                is_script: Some(false),
            })
        }
        Some(false) => return Ok(ValidateAddressResponse::invalid()),
        None => {}
    }

    let address = match address.convert::<primitives::Address>() {
        Ok(address) => address,
        Err(err) => {
            tracing::debug!(?err, "conversion error");
            return Ok(ValidateAddressResponse::invalid());
        }
    };

    // We want to match zcashd's behaviour
    if !address.is_transparent() {
        return Ok(ValidateAddressResponse::invalid());
    }

    // Testnet & regtest share format; only mainnet differs. Zcash and TCASH addresses are
    // never valid on each other's networks.
    if !address
        .network()
        .shares_transparent_encoding_with(network.kind())
    {
        tracing::info!(
            ?network,
            address_network = ?address.network(),
            "invalid address in validateaddress RPC: Zebra's configured network must match address network"
        );
        return Ok(validate_address::ValidateAddressResponse::invalid());
    }

    Ok(validate_address::ValidateAddressResponse {
        address: Some(raw_address),
        is_valid: true,
        is_script: Some(address.is_script_hash()),
    })
}

/// TCASH: the data of a post-quantum transparent (PQ3) address, `alg ‖ key_hash`.
struct PqAddressData;

impl zcash_address::TryFromAddress for PqAddressData {
    type Error = ();

    fn try_from_pq_transparent(
        _net: zcash_protocol::consensus::NetworkType,
        data: [u8; zcash_address::tcash_pq::DATA_LEN],
    ) -> Result<Self, zcash_address::ConversionError<Self::Error>> {
        // `zcash_address` only decodes PQ3 data with a defined algorithm.
        debug_assert!(zcash_address::tcash_pq::is_valid_data(&data));
        Ok(PqAddressData)
    }
}

/// TCASH: returns `None` if `address` is not a post-quantum transparent (PQ3) address, and
/// otherwise whether it is valid on `network`: a TCASH network whose network type matches the
/// address encoding (`tcpq`, `tcpqtest` or `tcpqregtest`, PLAN-PQ3-SPEC §8).
pub(crate) fn tcash_pq_address(
    network: &Network,
    address: &zcash_address::ZcashAddress,
) -> Option<bool> {
    use zcash_protocol::consensus::Parameters as _;

    let (address_network, PqAddressData) = address
        .clone()
        .convert::<(zcash_protocol::consensus::NetworkType, PqAddressData)>()
        .ok()?;
    Some(network.is_tcash() && address_network == network.network_type())
}

#[cfg(test)]
mod tests {
    use zcash_address::{ToAddress, ZcashAddress};
    use zcash_protocol::consensus::Parameters as _;

    use super::*;
    use crate::methods::types::z_validate_address::{z_validate_address, ZValidateAddressType};

    /// TCASH (PQ-Z4): `validateaddress` and `z_validateaddress` accept a PQ3 `tcpq…` address on
    /// the TCASH network it was encoded for, and reject it on every other network, including
    /// every Zcash network. A PQ3 address with an undefined algorithm doesn't decode.
    #[test]
    fn pq3_addresses_validate_on_their_tcash_network_only() {
        let _init_guard = zebra_test::init();

        let mut data = [0x11; zcash_address::tcash_pq::DATA_LEN];
        data[0] = zcash_address::tcash_pq::ALG_SLH_DSA_SHA2_128S;

        let all_networks: Vec<Network> = Network::iter_tcash().chain(Network::iter()).collect();
        for address_network in Network::iter_tcash() {
            let encoded = ZcashAddress::from_pq_transparent(address_network.network_type(), data)
                .expect("TCASH networks have PQ3 addresses")
                .encode();
            assert!(encoded.starts_with("tcpq"), "{encoded}");

            for node_network in &all_networks {
                let valid = *node_network == address_network;
                let response = validate_address(node_network.clone(), encoded.clone())
                    .expect("never an RPC error");
                assert_eq!(response.is_valid, valid, "{node_network}: {encoded}");
                if valid {
                    assert_eq!(response.is_script, Some(false));
                    assert_eq!(response.address.as_deref(), Some(encoded.as_str()));
                }

                let response = z_validate_address(node_network.clone(), encoded.clone())
                    .expect("never an RPC error");
                assert_eq!(response.is_valid, valid, "{node_network}: {encoded}");
                if valid {
                    assert_eq!(
                        response.address_type,
                        Some(ZValidateAddressType::PqTransparent)
                    );
                    assert_eq!(
                        serde_json::to_value(&response).expect("serializes")["address_type"],
                        "pq3"
                    );
                }
            }

            // An undefined algorithm is not a valid PQ3 address.
            let mut bad = data;
            bad[0] = 0x02;
            assert!(
                ZcashAddress::from_pq_transparent(address_network.network_type(), bad).is_none()
            );
        }
    }

    /// PLAN P26 (3): the address index RPCs (`getaddressbalance`, `getaddressutxos`,
    /// `getaddresstxids`) accept `tcpq…` addresses and look them up as PQ3 addresses.
    #[test]
    fn address_index_rpcs_accept_pq3_addresses() {
        use crate::methods::{GetAddressBalanceRequest, ValidateAddresses};

        let _init_guard = zebra_test::init();

        let mut data = [0x11; zcash_address::tcash_pq::DATA_LEN];
        data[0] = zcash_address::tcash_pq::ALG_SLH_DSA_SHA2_128S;
        for network in Network::iter_tcash() {
            let encoded = ZcashAddress::from_pq_transparent(network.network_type(), data)
                .expect("TCASH networks have PQ3 addresses")
                .encode();
            let addresses = GetAddressBalanceRequest::new(vec![encoded.clone()])
                .valid_addresses()
                .expect("a PQ3 address is valid for the address index");
            let address = addresses.into_iter().next().expect("one address");
            assert_eq!(address.network_kind(), network.kind());
            assert!(address.pq_lock().is_some(), "{encoded}");
            assert_eq!(address.to_string(), encoded);
        }
    }
}
