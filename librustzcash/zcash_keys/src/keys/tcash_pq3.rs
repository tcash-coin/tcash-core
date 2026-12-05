//! TCASH post-quantum transparent (PQ3) keys of a wallet account (PLAN-PQ3-SPEC §9).
//!
//! PQ3 keys are SLH-DSA-SHA2-128s keys derived from the wallet seed with ZIP 32 registered
//! derivation (context `"TCASH PQ3 SLH-DSA"`, ZIP number 21584) at the hardened subpath
//! `[coin_type', account', index']`. There is no public derivation: every key, and so every
//! `tcpq…` address, needs the seed. The derivation itself is
//! [`transparent::pq::SigningKey::from_seed`] (PQ-L2, pinned by its test vectors); this module
//! picks the coin type for the network and refuses Zcash networks, which have no PQ3.

use transparent::pq::{KeyDerivationError, SigningKey};
use zcash_protocol::consensus::{NetworkConstants, NetworkType, Parameters};

use crate::address::Address;

/// Errors that can occur while deriving a PQ3 key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pq3KeyError {
    /// PQ3 exists only on the TCASH networks.
    NotTcash,
    /// The seed length or the address index is out of range (see
    /// [`SigningKey::from_seed`]).
    InvalidInput,
}

impl core::fmt::Display for Pq3KeyError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Pq3KeyError::NotTcash => write!(
                f,
                "post-quantum transparent (PQ3) keys exist only on the TCASH networks"
            ),
            Pq3KeyError::InvalidInput => write!(
                f,
                "invalid seed length or PQ3 address index for PQ3 key derivation"
            ),
        }
    }
}

#[cfg(feature = "std")]
impl std::error::Error for Pq3KeyError {}

impl From<KeyDerivationError> for Pq3KeyError {
    fn from(e: KeyDerivationError) -> Self {
        match e {
            KeyDerivationError::InvalidInput => Pq3KeyError::InvalidInput,
        }
    }
}

/// The SLIP-44 coin type under which a network's PQ3 keys are derived: 1034 on TCASH Mainnet,
/// 1 on TCASH Testnet and Regtest (PLAN-PQ3-SPEC §9, PLAN §1.3). `None` on Zcash networks.
///
/// Distinct coin types keep a Mainnet key from ever being a Testnet key (audit FB-03); Testnet
/// and Regtest share coin type 1, as for every other key type.
pub fn coin_type(network: NetworkType) -> Option<u32> {
    match network {
        NetworkType::TcashMain | NetworkType::TcashTest | NetworkType::TcashRegtest => {
            Some(network.coin_type())
        }
        NetworkType::Main | NetworkType::Test | NetworkType::Regtest => None,
    }
}

/// Derives the PQ3 signing key of `account` at hardened address index `index` from `seed`, on
/// the network of `params`.
pub fn derive_signing_key<P: Parameters>(
    params: &P,
    seed: &[u8],
    account: zip32::AccountId,
    index: u32,
) -> Result<SigningKey, Pq3KeyError> {
    let coin_type = coin_type(params.network_type()).ok_or(Pq3KeyError::NotTcash)?;
    Ok(SigningKey::from_seed(
        seed,
        coin_type,
        u32::from(account),
        index,
    )?)
}

/// The bare `tcpq…` address that `key` receives at.
pub fn address(key: &SigningKey) -> Address {
    Address::PqTransparent {
        alg: key.alg(),
        key_hash: key.key_hash(),
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;

    use zcash_protocol::consensus::{Network, Parameters, TcashNetwork};

    use super::{Pq3KeyError, address, coin_type, derive_signing_key};

    /// The PQ-L2 seed: bytes `00 01 … 1f`.
    fn seed() -> [u8; 32] {
        core::array::from_fn(|i| i as u8)
    }

    /// Wallet-level derivation reproduces the pinned PQ-L2 vectors (zcash_transparent
    /// `pq::key_derivation_tests`) and the pinned addresses (zebra-chain
    /// `tcash_pq3_key_vectors_encode_to_pinned_addresses`), with the coin type chosen per network.
    #[test]
    fn wallet_derivation_matches_the_pinned_vectors() {
        let account = |i| zip32::AccountId::try_from(i).unwrap();
        let cases: [(TcashNetwork, u32, u32, &str, &str); 5] = [
            (
                TcashNetwork::Main,
                0,
                0,
                "48ec0634192c907599b8a73d62258db0b77a6886859aa05b0e894025e23861c5",
                "tcpq1q9ywcp35rykfqavehznn6c393kctw7ngs6ze4gzmp6y5qf0z8psu2yz7vm7",
            ),
            (
                TcashNetwork::Main,
                0,
                1,
                "669604d338ae392ec052e5cdf33ba048d849db41e7b3c36b9ed25c8fa000cb4c",
                "",
            ),
            (
                TcashNetwork::Main,
                1,
                0,
                "2b499770447a3f711fc9e54aaab275704f4d93ea3f4c885ca09ba03160ee50d3",
                "",
            ),
            (
                TcashNetwork::Test,
                0,
                0,
                "84e075b47791133c904480b7a438d7cda1b3469f159d02bc9c6235f59a1dd31c",
                "tcpqtest1qxzwqad5w7g3x0ysgjqt0fpc6lx6rv6xnu2e6q4un33rtav6rhf3c5xd7lt",
            ),
            (
                TcashNetwork::Regtest,
                0,
                0,
                "84e075b47791133c904480b7a438d7cda1b3469f159d02bc9c6235f59a1dd31c",
                "tcpqregtest1qxzwqad5w7g3x0ysgjqt0fpc6lx6rv6xnu2e6q4un33rtav6rhf3cmj7quk",
            ),
        ];
        for (params, acct, index, key_hash, encoded) in cases {
            let key = derive_signing_key(&params, &seed(), account(acct), index).unwrap();
            assert_eq!(hex::encode(key.key_hash().as_bytes()), key_hash);
            if !encoded.is_empty() {
                assert_eq!(address(&key).encode(&params), encoded);
            }
        }
    }

    #[test]
    fn coin_types_are_per_network_and_tcash_only() {
        assert_eq!(coin_type(TcashNetwork::Main.network_type()), Some(1034));
        assert_eq!(coin_type(TcashNetwork::Test.network_type()), Some(1));
        assert_eq!(coin_type(TcashNetwork::Regtest.network_type()), Some(1));
        for params in [Network::MainNetwork, Network::TestNetwork] {
            assert_eq!(coin_type(params.network_type()), None);
            assert_eq!(
                derive_signing_key(&params, &seed(), zip32::AccountId::ZERO, 0).unwrap_err(),
                Pq3KeyError::NotTcash
            );
        }
        // Mainnet and Testnet keys of the same seed, account and index differ (FB-03).
        let main =
            derive_signing_key(&TcashNetwork::Main, &seed(), zip32::AccountId::ZERO, 0).unwrap();
        let test =
            derive_signing_key(&TcashNetwork::Test, &seed(), zip32::AccountId::ZERO, 0).unwrap();
        assert_ne!(main.key_hash(), test.key_hash());
        // Out-of-range inputs.
        assert_eq!(
            derive_signing_key(&TcashNetwork::Test, &[0; 31], zip32::AccountId::ZERO, 0)
                .unwrap_err(),
            Pq3KeyError::InvalidInput
        );
        assert_eq!(
            derive_signing_key(
                &TcashNetwork::Test,
                &seed(),
                zip32::AccountId::ZERO,
                1 << 31
            )
            .unwrap_err()
            .to_string(),
            Pq3KeyError::InvalidInput.to_string()
        );
    }
}
