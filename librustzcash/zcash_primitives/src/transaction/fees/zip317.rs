//! Types related to implementing a [`FeeRule`] provides [ZIP 317] fee calculation.
//!
//! [`FeeRule`]: crate::transaction::fees::FeeRule
//! [ZIP 317]: https//zips.z.cash/zip-0317
use alloc::vec::Vec;
use core::cmp::max;

use ::transparent::bundle::OutPoint;
use zcash_protocol::{
    consensus::{self, BlockHeight, Chain},
    value::{BalanceError, Zatoshis},
};

use crate::transaction::fees::transparent;

/// The standard [ZIP 317] marginal fee.
///
/// [ZIP 317]: https//zips.z.cash/zip-0317
pub const MARGINAL_FEE: Zatoshis = Zatoshis::const_from_u64(5_000);

/// The minimum number of logical actions that must be paid according to [ZIP 317].
///
/// [ZIP 317]: https//zips.z.cash/zip-0317
pub const GRACE_ACTIONS: usize = 2;

/// The standard size of a P2PKH input, in bytes, according to [ZIP 317].
///
/// [ZIP 317]: https//zips.z.cash/zip-0317
pub const P2PKH_STANDARD_INPUT_SIZE: usize = 150;

/// The standard size of a P2PKH output, in bytes, according to [ZIP 317].
///
/// [ZIP 317]: https//zips.z.cash/zip-0317
pub const P2PKH_STANDARD_OUTPUT_SIZE: usize = 34;

/// The consensus maximum size of a serialized transparent input: outpoint (36) +
/// CompactSize prefix for the scriptSig (at most 9) + scriptSig (at most
/// `MAX_SCRIPT_SIZE = 10_000`) + sequence (4). This is the safe upper bound for a
/// transparent input whose script size is unknown.
pub const MAX_TRANSPARENT_INPUT_SIZE: usize = 36 + 9 + 10_000 + 4;

/// The per-bundle overhead of a transparent bundle: two CompactSize vector-length
/// prefixes (one for `vin`, one for `vout`), at most 9 bytes each.
pub const TRANSPARENT_BUNDLE_OVERHEAD: usize = 18;

/// The fixed size of a Zcash transaction header: version (4) +
/// `consensus_branch_id` (4) + `lock_time` (4) + `expiry_height` (4). The constant
/// leaves room for future header fields.
pub const TX_HEADER_SIZE: usize = 32;

/// The minimum conventional fee computed from the standard [ZIP 317] constants. Equivalent to
/// `MARGINAL_FEE * GRACE_ACTIONS`.
///
/// [ZIP 317]: https//zips.z.cash/zip-0317
pub const MINIMUM_FEE: Zatoshis = Zatoshis::const_from_u64(10_000);

/// TCASH: the standard ZIP 317 marginal fee on the TCASH networks, in zatoshis per logical action.
///
/// It equals the relay fee of TCASH's node (Zebra's `zip317::MARGINAL_FEE`), PLAN P26 (1), so a
/// transaction built with [`FeeRule::standard`] for a TCASH network pays exactly the minimum the
/// TCASH mempool requires: no more, and never less. Zcash networks keep [`MARGINAL_FEE`].
pub const TCASH_MARGINAL_FEE: Zatoshis = Zatoshis::const_from_u64(400);

/// TCASH: the minimum conventional fee on the TCASH networks, `TCASH_MARGINAL_FEE * GRACE_ACTIONS`.
pub const TCASH_MINIMUM_FEE: Zatoshis = Zatoshis::const_from_u64(800);

/// Returns the standard ZIP 317 marginal fee of `chain`.
pub fn standard_marginal_fee(chain: Chain) -> Zatoshis {
    match chain {
        Chain::Zcash => MARGINAL_FEE,
        Chain::Tcash => TCASH_MARGINAL_FEE,
    }
}

/// A [`FeeRule`] implementation that implements the [ZIP 317] fee rule.
///
/// This fee rule supports Ironwood, Orchard, Sapling, and (P2PKH only) transparent
/// inputs. Returns an error if a coin containing a non-P2PKH script is provided as an input.
///
/// This fee rule may slightly overestimate fees in case where the user is attempting
/// to spend a large number of transparent inputs. This is intentional and is relied
/// on for the correctness of transaction construction algorithms in the
/// `zcash_client_backend` crate.
///
/// [`FeeRule`]: crate::transaction::fees::FeeRule
/// [ZIP 317]: https//zips.z.cash/zip-0317
#[derive(Clone, Debug)]
pub struct FeeRule {
    marginal_fee: Zatoshis,
    /// TCASH: the marginal fee used on the TCASH networks.
    tcash_marginal_fee: Zatoshis,
    grace_actions: usize,
    p2pkh_standard_input_size: usize,
    p2pkh_standard_output_size: usize,
}

impl FeeRule {
    /// Construct a new FeeRule using the standard [ZIP 317] constants.
    ///
    /// TCASH: the marginal fee depends on the network the fee is computed for:
    /// [`MARGINAL_FEE`] on Zcash networks and [`TCASH_MARGINAL_FEE`] on TCASH networks
    /// (see [`FeeRule::marginal_fee_for`]).
    ///
    /// [ZIP 317]: https//zips.z.cash/zip-0317
    pub fn standard() -> Self {
        Self {
            marginal_fee: MARGINAL_FEE,
            tcash_marginal_fee: TCASH_MARGINAL_FEE,
            grace_actions: GRACE_ACTIONS,
            p2pkh_standard_input_size: P2PKH_STANDARD_INPUT_SIZE,
            p2pkh_standard_output_size: P2PKH_STANDARD_OUTPUT_SIZE,
        }
    }

    /// Construct a new FeeRule instance with the specified parameter values.
    ///
    /// Using this fee rule with
    /// ```compile_fail
    /// marginal_fee < 5000 || grace_actions < 2
    ///     || p2pkh_standard_input_size > P2PKH_STANDARD_INPUT_SIZE
    ///     || p2pkh_standard_output_size > P2PKH_STANDARD_OUTPUT_SIZE
    /// ```
    /// violates ZIP 317, and might cause transactions built with it to fail.
    ///
    /// Returns `None` if either `p2pkh_standard_input_size` or `p2pkh_standard_output_size` are
    /// zero.
    #[cfg(feature = "non-standard-fees")]
    pub fn non_standard(
        marginal_fee: Zatoshis,
        grace_actions: usize,
        p2pkh_standard_input_size: usize,
        p2pkh_standard_output_size: usize,
    ) -> Option<Self> {
        if p2pkh_standard_input_size == 0 || p2pkh_standard_output_size == 0 {
            None
        } else {
            Some(Self {
                marginal_fee,
                // A non-standard rule uses its marginal fee on every network.
                tcash_marginal_fee: marginal_fee,
                grace_actions,
                p2pkh_standard_input_size,
                p2pkh_standard_output_size,
            })
        }
    }

    /// Returns the ZIP 317 marginal fee on Zcash networks.
    ///
    /// TCASH: use [`FeeRule::marginal_fee_for`] for the marginal fee on a given network.
    pub fn marginal_fee(&self) -> Zatoshis {
        self.marginal_fee
    }
    /// Returns the ZIP 317 marginal fee this rule charges on the network of `params`.
    pub fn marginal_fee_for<P: consensus::Parameters>(&self, params: &P) -> Zatoshis {
        match params.network_type().chain() {
            Chain::Zcash => self.marginal_fee,
            Chain::Tcash => self.tcash_marginal_fee,
        }
    }
    /// Returns the ZIP 317 number of grace actions
    pub fn grace_actions(&self) -> usize {
        self.grace_actions
    }
    /// Returns the ZIP 317 standard P2PKH input size
    pub fn p2pkh_standard_input_size(&self) -> usize {
        self.p2pkh_standard_input_size
    }
    /// Returns the ZIP 317 standard P2PKH output size
    pub fn p2pkh_standard_output_size(&self) -> usize {
        self.p2pkh_standard_output_size
    }
}

/// Errors that can occur in ZIP 317 fee computation
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FeeError {
    /// An overflow or underflow of amount computation occurred.
    Balance(BalanceError),
    /// Transparent inputs provided to the fee calculation included coins that pay to
    /// unknown P2SH redeem scripts.
    UnknownP2shInputs(Vec<OutPoint>),
}

impl From<BalanceError> for FeeError {
    fn from(err: BalanceError) -> Self {
        FeeError::Balance(err)
    }
}

impl core::fmt::Display for FeeError {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        match &self {
            FeeError::Balance(e) => write!(
                f,
                "A balance calculation violated amount validity bounds: {e}."
            ),
            FeeError::UnknownP2shInputs(_) => {
                write!(f, "Only P2PKH or known-P2SH inputs are supported.")
            }
        }
    }
}

impl super::FeeRule for FeeRule {
    type Error = FeeError;

    fn fee_required<P: consensus::Parameters>(
        &self,
        params: &P,
        _target_height: BlockHeight,
        transparent_input_sizes: impl IntoIterator<Item = transparent::InputSize>,
        transparent_output_sizes: impl IntoIterator<Item = usize>,
        sapling_input_count: usize,
        sapling_output_count: usize,
        orchard_action_count: usize,
        ironwood_action_count: usize,
    ) -> Result<Zatoshis, Self::Error> {
        let mut t_in_total_size: usize = 0;
        let mut unknown_p2sh_outpoints = vec![];
        for sz in transparent_input_sizes.into_iter() {
            match sz {
                transparent::InputSize::Known(s) => {
                    t_in_total_size += s;
                }
                transparent::InputSize::Unknown(outpoint) => {
                    unknown_p2sh_outpoints.push(outpoint.clone());
                }
            }
        }

        if !unknown_p2sh_outpoints.is_empty() {
            return Err(FeeError::UnknownP2shInputs(unknown_p2sh_outpoints));
        }

        let t_out_total_size = transparent_output_sizes.into_iter().sum();

        let ceildiv = |num: usize, den: usize| num.div_ceil(den);

        let logical_actions = max(
            ceildiv(t_in_total_size, self.p2pkh_standard_input_size),
            ceildiv(t_out_total_size, self.p2pkh_standard_output_size),
        ) + max(sapling_input_count, sapling_output_count)
            + orchard_action_count
            + ironwood_action_count;

        (self.marginal_fee_for(params) * max(self.grace_actions, logical_actions))
            .ok_or_else(|| BalanceError::Overflow.into())
    }
}

#[cfg(test)]
mod tests {
    use core::iter;

    use zcash_protocol::{consensus::BlockHeight, value::Zatoshis};

    use super::{FeeRule, MARGINAL_FEE};
    use crate::transaction::fees::{FeeRule as _, transparent::InputSize};

    fn fee_for(orchard_action_count: usize, ironwood_action_count: usize) -> Zatoshis {
        FeeRule::standard()
            .fee_required(
                &zcash_protocol::consensus::MAIN_NETWORK,
                BlockHeight::from_u32(1_000_000),
                iter::empty::<InputSize>(),
                iter::empty::<usize>(),
                0,
                0,
                orchard_action_count,
                ironwood_action_count,
            )
            .unwrap()
    }

    #[test]
    fn ironwood_actions_charged_marginal_fee() {
        // Five Ironwood actions exceed the grace allowance, so each is charged the
        // marginal fee.
        assert_eq!(fee_for(0, 5), (MARGINAL_FEE * 5usize).unwrap());
    }

    #[test]
    fn ironwood_actions_combine_with_orchard() {
        // Orchard and Ironwood actions are summed into the logical action count.
        assert_eq!(fee_for(2, 3), (MARGINAL_FEE * 5usize).unwrap());
    }

    /// TCASH (PLAN P26 (1)): the standard rule charges Zebra's relay fee, 400 zatoshis per
    /// logical action, on every TCASH network, and Zcash's 5,000 on every Zcash network. PQ3
    /// bytes are in the transparent totals: a 1-in-2-out PQ3 transfer (one 7,930-byte input,
    /// two 41-byte outputs) is 53 logical actions, 21,200 zatoshis on TCASH.
    #[test]
    fn tcash_networks_use_the_tcash_marginal_fee() {
        use zcash_protocol::consensus::{
            MAIN_NETWORK, NetworkType, Parameters, TCASH_MAIN_NETWORK, TCASH_TEST_NETWORK,
            TEST_NETWORK,
        };

        use super::{MINIMUM_FEE, TCASH_MARGINAL_FEE, TCASH_MINIMUM_FEE, standard_marginal_fee};

        assert_eq!(TCASH_MARGINAL_FEE, Zatoshis::const_from_u64(400));
        assert_eq!(
            Some(TCASH_MINIMUM_FEE),
            TCASH_MARGINAL_FEE * super::GRACE_ACTIONS
        );
        assert_eq!(Some(MINIMUM_FEE), MARGINAL_FEE * super::GRACE_ACTIONS);

        fn fee<P: Parameters>(
            rule: &FeeRule,
            params: &P,
            inputs: &[usize],
            outputs: &[usize],
        ) -> Zatoshis {
            rule.fee_required(
                params,
                BlockHeight::from_u32(1),
                inputs.iter().map(|s| InputSize::Known(*s)),
                outputs.iter().copied(),
                0,
                0,
                0,
                0,
            )
            .unwrap()
        }

        let standard = FeeRule::standard();

        // Each network type, with its chain's marginal fee.
        for network_type in [
            NetworkType::Main,
            NetworkType::Test,
            NetworkType::Regtest,
            NetworkType::TcashMain,
            NetworkType::TcashTest,
            NetworkType::TcashRegtest,
        ] {
            let expected = match network_type {
                NetworkType::Main | NetworkType::Test | NetworkType::Regtest => MARGINAL_FEE,
                NetworkType::TcashMain | NetworkType::TcashTest | NetworkType::TcashRegtest => {
                    TCASH_MARGINAL_FEE
                }
            };
            assert_eq!(standard_marginal_fee(network_type.chain()), expected);
        }

        for (marginal, pq3_fee, grace_fee) in [
            (
                standard.marginal_fee_for(&TCASH_MAIN_NETWORK),
                fee(&standard, &TCASH_MAIN_NETWORK, &[7_930], &[41, 41]),
                fee(&standard, &TCASH_MAIN_NETWORK, &[150], &[34]),
            ),
            // A PQ3 input is 7,930 bytes and a PQ3 output 41 (PLAN-PQ3-SPEC §6).
            (
                standard.marginal_fee_for(&TCASH_TEST_NETWORK),
                fee(&standard, &TCASH_TEST_NETWORK, &[7_930], &[41, 41]),
                fee(&standard, &TCASH_TEST_NETWORK, &[150], &[34]),
            ),
        ] {
            assert_eq!(marginal, TCASH_MARGINAL_FEE);
            assert_eq!(pq3_fee, Zatoshis::const_from_u64(21_200));
            assert_eq!(grace_fee, TCASH_MINIMUM_FEE);
        }

        // Zcash networks: unchanged (three P2PKH inputs and two outputs are 3 logical actions).
        for (marginal, fee_1_in_2_out, grace_fee) in [
            (
                standard.marginal_fee_for(&MAIN_NETWORK),
                fee(&standard, &MAIN_NETWORK, &[150, 150, 150], &[34, 34]),
                fee(&standard, &MAIN_NETWORK, &[150], &[34]),
            ),
            (
                standard.marginal_fee_for(&TEST_NETWORK),
                fee(&standard, &TEST_NETWORK, &[150, 150, 150], &[34, 34]),
                fee(&standard, &TEST_NETWORK, &[150], &[34]),
            ),
        ] {
            assert_eq!(marginal, MARGINAL_FEE);
            assert_eq!(fee_1_in_2_out, Zatoshis::const_from_u64(15_000));
            assert_eq!(grace_fee, MINIMUM_FEE);
        }
        assert_eq!(standard.marginal_fee(), MARGINAL_FEE);
    }

    /// TCASH: a non-standard rule charges its own marginal fee on every network.
    #[cfg(feature = "non-standard-fees")]
    #[test]
    fn non_standard_rule_uses_its_marginal_fee_everywhere() {
        use zcash_protocol::consensus::{MAIN_NETWORK, TCASH_REGTEST_NETWORK};

        let rule = FeeRule::non_standard(Zatoshis::const_from_u64(1_000), 2, 150, 34).unwrap();
        assert_eq!(
            rule.marginal_fee_for(&MAIN_NETWORK),
            Zatoshis::const_from_u64(1_000)
        );
        assert_eq!(
            rule.marginal_fee_for(&TCASH_REGTEST_NETWORK),
            Zatoshis::const_from_u64(1_000)
        );
    }
}
