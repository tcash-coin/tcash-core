//! Types for the `getstandardfee` RPC.

use derive_getters::Getters;
use derive_new::new;

use zebra_chain::{block::Height, parameters::Network, transaction::zip317::MARGINAL_FEE};

/// The ZIP 317 marginal fee wallets paid before [`MARGINAL_FEE`] was lowered, in zatoshis per
/// logical action.
const LEGACY_MARGINAL_FEE: u64 = 5_000;

/// The lowest fee per logical action, in zatoshis, that `getstandardfee` recommends to wallets
/// once they stop paying [`LEGACY_MARGINAL_FEE`].
///
/// Wallets are told to pay at least this much, even though the mempool only requires
/// [`MARGINAL_FEE`], so that their transactions still relay through nodes that require 1,000
/// zatoshis per logical action.
const MIN_STANDARD_FEE: u64 = 1_000;

/// The Mainnet height from which `getstandardfee` reports the higher of [`MIN_STANDARD_FEE`] and
/// [`MARGINAL_FEE`] instead of [`LEGACY_MARGINAL_FEE`].
///
/// The mempool accepts [`MIN_STANDARD_FEE`] as soon as a node upgrades, but nodes that have not
/// upgraded drop those transactions. The [draft ZIP] has wallets switch at this height, after
/// the end-of-support halt of Zebra v6.3.0 (height 3,564,960), so that they switch together
/// instead of revealing their wallet software by the fee they pay.
///
/// [draft ZIP]: https://github.com/zcash/zips/pull/1352
const MAINNET_STANDARD_FEE_ACTIVATION_HEIGHT: Height = Height(3_590_000);

/// The fee per logical action, in zatoshis, that `getstandardfee` recommends on every TCASH
/// network: the mempool's [`MARGINAL_FEE`], the fee the TCASH librustzcash builder pays.
///
/// TCASH has no older nodes that require [`MIN_STANDARD_FEE`], so wallets are told to pay
/// exactly what relay requires.
const TCASH_STANDARD_FEE: u64 = MARGINAL_FEE;

/// Returns the fee per logical action, in zatoshis, that wallets should pay for a transaction
/// mined in the block at `height` on `network`.
///
/// Zcash test networks report the higher of [`MIN_STANDARD_FEE`] and [`MARGINAL_FEE`] at every
/// height, because the draft ZIP only schedules the switch on Mainnet.
///
/// Every TCASH network reports [`TCASH_STANDARD_FEE`] at every height.
pub(crate) fn standard_fee(network: &Network, height: Height) -> u64 {
    match network {
        Network::Mainnet if height >= MAINNET_STANDARD_FEE_ACTIVATION_HEIGHT => {
            MARGINAL_FEE.max(MIN_STANDARD_FEE)
        }
        Network::Mainnet => LEGACY_MARGINAL_FEE,
        Network::Testnet(_) => MARGINAL_FEE.max(MIN_STANDARD_FEE),
        Network::Tcash(_) => TCASH_STANDARD_FEE,
    }
}

/// A response to a `getstandardfee` RPC request.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize, Getters, new)]
pub struct GetStandardFeeResponse {
    /// Recommended fee per logical action, in zatoshis.
    #[getter(copy)]
    pub(crate) standard_fee: u64,

    /// Estimator version identifier.
    #[getter(copy)]
    pub(crate) version: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every TCASH network recommends Zebra's relay fee of 400 zatoshis per logical action at
    /// every height; the Zcash networks are unchanged.
    #[test]
    fn standard_fee_on_each_network() {
        let standard = MARGINAL_FEE.max(MIN_STANDARD_FEE);
        assert_eq!(standard, 1_000);
        assert_eq!(TCASH_STANDARD_FEE, 400);
        let heights = [
            0,
            1,
            MAINNET_STANDARD_FEE_ACTIVATION_HEIGHT.0 - 1,
            MAINNET_STANDARD_FEE_ACTIVATION_HEIGHT.0,
            Height::MAX.0,
        ];

        for network in Network::iter_tcash() {
            for height in heights {
                assert_eq!(
                    standard_fee(&network, Height(height)),
                    TCASH_STANDARD_FEE,
                    "{network}"
                );
            }
        }

        for network in [
            Network::new_default_testnet(),
            Network::new_regtest(Default::default()),
        ] {
            for height in heights {
                assert_eq!(
                    standard_fee(&network, Height(height)),
                    standard,
                    "{network}"
                );
            }
        }

        assert_eq!(
            standard_fee(
                &Network::Mainnet,
                Height(MAINNET_STANDARD_FEE_ACTIVATION_HEIGHT.0 - 1)
            ),
            LEGACY_MARGINAL_FEE
        );
        assert_eq!(
            standard_fee(&Network::Mainnet, MAINNET_STANDARD_FEE_ACTIVATION_HEIGHT),
            standard
        );
    }
}
