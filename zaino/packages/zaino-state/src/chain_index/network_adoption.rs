//! Adopting the validator's activation schedule at first contact.
//!
//! Zaino does not carry a compiled-in activation schedule for the chain it
//! serves. It reads one from the validator, verifies it, and builds the runtime
//! `Network` from it — so an indexer and its validator cannot disagree about
//! where an upgrade activates, which would silently corrupt the index.
//!
//! # On the source ports
//!
//! This module reads `getblockchaininfo` through the `zaino-source`
//! [`GetBlockchainInfo`] port, so it never deserializes the validator's own
//! response shape — in particular it never parses the value pools, whose ZEC
//! `chainValue` float zebra's own type rejects when it does not round-trip to a
//! whole zatoshi (the mainnet-boot crash this replaced).
//!
//! The port yields the domain upgrade schedule keyed by consensus branch id —
//! the protocol-defined identity. Each branch id is translated to zebra's
//! `NetworkUpgrade` locally, only where a zebra `Network` must be built. A
//! branch id this build does not recognise is a validator ahead of Zaino: it is
//! skipped, never rejected, so a newer validator cannot fail adoption.

use tracing::info;
use zaino_primitives::types::NetworkUpgradeInfo;
use zaino_source::GetBlockchainInfo;
use zcash_protocol::consensus::{BranchId, Chain};

use crate::chain_index::source::BlockchainSourceError;
use crate::config::CommonBackendConfig;

mod zebra_bridge;

/// Constructs the runtime network at first contact with the validator.
///
/// The validator is the single source of truth for activation heights
/// (zaino#1076): the config carries only a network kind, and the runtime
/// network is constructed here before anything consumes one. On regtest the
/// schedule is adopted wholesale from the validator's report. On Mainnet and
/// The Public Testnet the compiled zebra parameters are used, but the
/// validator's reported schedule is verified against them first, so a
/// validator reporting custom activation heights under the `PubTestnet`
/// kind (a regtest net in configured-testnet clothing) fails loud here
/// instead of silently drifting from the index. There is no fallback: a
/// silently wrong schedule is the failure mode this removes.
///
/// Adoption happens exactly once, at spawn. A validator restarted
/// mid-session with a different schedule is out of scope (the test harness
/// restarts validator and indexer together); it would invalidate the index
/// without being re-detected here.
pub(crate) async fn adopt_network(
    common: &CommonBackendConfig,
    source: &impl GetBlockchainInfo,
) -> Result<zebra_chain::parameters::Network, BlockchainSourceError> {
    // Read the schedule through the source port: the domain `BlockchainInfo`,
    // not the validator's own response shape. This never parses the value pools
    // (whose ZEC float zebra's type rejects when it does not round-trip to a
    // whole zatoshi — the mainnet-boot crash this replaced); only the upgrade
    // schedule below is used.
    let blockchain_info = source.get_blockchain_info().await.map_err(|error| {
        BlockchainSourceError::Unrecoverable(format!(
            "cannot fetch activation heights from the validator at {}: {error}",
            common.validator_rpc_address
        ))
    })?;
    let upgrades = &blockchain_info.upgrades;

    // Shared by the Mainnet / The Public Testnet arms: the compiled network is only
    // trusted after the validator's report agrees with it.
    let verified = |network: zebra_chain::parameters::Network| {
        verify_reported_upgrades(&network, upgrades).map_err(|reason| {
            BlockchainSourceError::Unrecoverable(format!(
                "the validator at {} disagrees with the compiled {network} parameters: {reason}",
                common.validator_rpc_address
            ))
        })?;
        Ok(network)
    };

    // TCASH (PLAN-PHASE4 ZN2): a Zcash kind never adopts a TCASH validator's report. Upstream
    // Zebra does not know TCASH's branch ids (NU7, TcashPq) and would skip them, but TCASH's
    // Zebra maps them to `Nu7` and `TcashPq`, so without this check a Zcash Regtest Zaino would
    // build a Zcash network from a TCASH node's schedule.
    let refuse_tcash = || {
        refuse_branch_ids_of_other_chain(Chain::Zcash, upgrades).map_err(|reason| {
            BlockchainSourceError::Unrecoverable(format!(
                "the validator at {} does not serve the configured {} network: {reason}",
                common.validator_rpc_address, common.network
            ))
        })
    };

    match common.network {
        zaino_common::Network::Mainnet => {
            refuse_tcash()?;
            verified(zebra_chain::parameters::Network::Mainnet)
        }
        zaino_common::Network::PubTestnet => {
            refuse_tcash()?;
            verified(zebra_chain::parameters::Network::new_default_testnet())
        }
        // TCASH (PLAN-PHASE4 ZN2, P11): TCASH networks have a fixed, compiled schedule (Regtest
        // included), so nothing is adopted; the validator's report is verified against it.
        zaino_common::Network::TcashMainnet
        | zaino_common::Network::TcashTestnet
        | zaino_common::Network::TcashRegtest => {
            let kind = common
                .network
                .tcash_kind()
                .expect("a TCASH network kind has a TcashKind");
            let network = zebra_chain::parameters::Network::new_tcash(kind);
            verify_tcash_report(&network, &blockchain_info.chain, upgrades).map_err(|reason| {
                BlockchainSourceError::Unrecoverable(format!(
                    "the validator at {} does not serve {network}: {reason}",
                    common.validator_rpc_address
                ))
            })?;
            info!(%network, "Verified the validator's TCASH schedule");
            Ok(network)
        }
        zaino_common::Network::Regtest => {
            refuse_tcash()?;
            let heights = activation_heights_from_upgrades(upgrades).map_err(|reason| {
                BlockchainSourceError::Unrecoverable(format!(
                    "cannot adopt activation heights from the validator at {}: {reason}",
                    common.validator_rpc_address
                ))
            })?;
            info!(?heights, "Adopted activation heights from the validator");
            Ok(heights.to_regtest_network())
        }
    }
}

/// The chain a reported consensus branch id belongs to, or `None` for one this build does not
/// know (a validator ahead of Zaino) or for Sprout's, which belongs to no single chain.
fn reported_chain(upgrade_info: &NetworkUpgradeInfo) -> Option<Chain> {
    BranchId::try_from(u32::from(upgrade_info.branch_id))
        .ok()
        .and_then(|branch_id| branch_id.chain())
}

/// TCASH (PLAN-PHASE4 ZN2): rejects a report that names a branch id of a chain other than
/// `expected`. Unknown branch ids are left to the callers' skip rule.
fn refuse_branch_ids_of_other_chain(
    expected: Chain,
    upgrades: &[NetworkUpgradeInfo],
) -> Result<(), String> {
    for upgrade_info in upgrades {
        match reported_chain(upgrade_info) {
            Some(chain) if chain != expected => {
                return Err(format!(
                    "the validator reports consensus branch id {:08x}, which belongs to the \
                     {chain:?} chain, not the {expected:?} chain",
                    u32::from(upgrade_info.branch_id)
                ));
            }
            Some(_) | None => {}
        }
    }
    Ok(())
}

/// TCASH (PLAN-PHASE4 ZN2): verifies a validator's `getblockchaininfo` against the compiled
/// TCASH `network`.
///
/// A TCASH zebrad reports only the TCASH upgrades (NU7 and TcashPq) whose rules are in effect
/// for some height, under TCASH's branch ids, with every earlier upgrade implied at height 1
/// (PLAN P11, PLAN-PQ3-SPEC §1): on every compiled TCASH network that is TcashPq alone, at
/// height 1. The report is accepted only if:
/// - its `chain` is `network`'s chain name (`tcash`, `tcashtest` or `tcashregtest`): all
///   three TCASH networks report the same schedule, so only the name tells them apart (as
///   Zallet's FA-14 check);
/// - it names no Zcash branch id;
/// - every upgrade it names activates at the compiled height; and
/// - the TCASH branch ids it names are exactly [`expected_tcash_branch_ids`] (so an empty or
///   Zcash-only report, or a node without TcashPq, is refused). Unknown ids are skipped, as
///   upstream does for a validator ahead of Zaino.
fn verify_tcash_report(
    network: &zebra_chain::parameters::Network,
    chain_name: &str,
    upgrades: &[NetworkUpgradeInfo],
) -> Result<(), String> {
    let expected_name = network.bip70_network_name();
    if chain_name != expected_name {
        return Err(format!(
            "the validator reports chain \"{chain_name}\", expected \"{expected_name}\""
        ));
    }
    refuse_branch_ids_of_other_chain(Chain::Tcash, upgrades)?;
    verify_reported_upgrades(network, upgrades)?;
    let expected = expected_tcash_branch_ids(network);
    let reported: Vec<u32> = upgrades
        .iter()
        .filter(|upgrade_info| reported_chain(upgrade_info) == Some(Chain::Tcash))
        .map(|upgrade_info| u32::from(upgrade_info.branch_id))
        .collect();
    let format = |ids: &[u32]| {
        ids.iter()
            .map(|id| format!("{id:08x}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    if reported != expected {
        return Err(format!(
            "the validator reports the TCASH upgrades [{}], expected [{}]",
            format(&reported),
            format(&expected)
        ));
    }
    Ok(())
}

/// TCASH (PLAN-PHASE4 ZN2, PLAN-PQ3-SPEC §1): the branch ids a TCASH zebrad reports for
/// `network`, in activation order: the TCASH upgrades (NU7, TcashPq) whose rules are in effect
/// for some height. This is zebrad's `network_upgrades_info` rule; the activation list holds,
/// at each height, the last upgrade activating there.
fn expected_tcash_branch_ids(network: &zebra_chain::parameters::Network) -> Vec<u32> {
    use zebra_chain::parameters::NetworkUpgrade;

    let in_effect = network.activation_list();
    network
        .full_activation_list()
        .into_iter()
        .filter(|(height, upgrade)| {
            matches!(upgrade, NetworkUpgrade::Nu7 | NetworkUpgrade::TcashPq)
                && in_effect.get(height) == Some(upgrade)
        })
        .filter_map(|(_height, upgrade)| upgrade.branch_id_for(network))
        .map(u32::from)
        .collect()
}

/// Checks every `(upgrade, height)` the validator reports against `network`'s
/// compiled activation schedule, rejecting the first disagreement.
///
/// Only reported entries are checked — the report's *completeness* is not, and
/// an upgrade whose branch id this build does not know is skipped (see
/// [`zebra_bridge::network_upgrade`]), so a validator ahead of Zaino is never
/// rejected here.
fn verify_reported_upgrades(
    network: &zebra_chain::parameters::Network,
    upgrades: &[NetworkUpgradeInfo],
) -> Result<(), String> {
    for upgrade_info in upgrades {
        let Some(upgrade) = zebra_bridge::network_upgrade(upgrade_info) else {
            continue;
        };
        let reported = zebra_bridge::height(upgrade_info.activation_height);
        let compiled = upgrade.activation_height(network);
        if compiled != Some(reported) {
            return Err(format!(
                "the validator reports {upgrade:?} activating at height {}, \
                 but the compiled parameters say {:?}",
                reported.0,
                compiled.map(|compiled_height| compiled_height.0)
            ));
        }
    }
    Ok(())
}

/// Builds the regtest activation heights from the validator's reported
/// upgrade schedule (`getblockchaininfo.upgrades`).
///
/// The validator's configured activation heights are authoritative: the
/// config type is a payload-free kind, so both connector arms construct the
/// runtime network here at first contact, before anything consumes a
/// `Network` (zaino#1076). An upgrade absent from the validator's map is
/// never-activated — nothing is backfilled from defaults. Mainnet and
/// The Public Testnet use zebra's compiled parameters and never take this
/// path.
///
/// `before_overwinter` is always `None` here: entries are keyed by consensus
/// branch ID, which `BeforeOverwinter` does not have, so it can never appear
/// in the report. Correctness relies on zebra's `new_regtest` supplying its
/// own `BeforeOverwinter` handling when `to_regtest_network` builds the
/// runtime network from these heights.
fn activation_heights_from_upgrades(
    upgrades: &[NetworkUpgradeInfo],
) -> Result<zaino_common::config::network::ActivationHeights, String> {
    let mut heights = zaino_common::config::network::ActivationHeights::NEVER_ACTIVATED;
    for upgrade_info in upgrades {
        // A branch id this build does not know has no configuration slot.
        let Some(upgrade) = zebra_bridge::network_upgrade(upgrade_info) else {
            continue;
        };
        // Genesis is height 0 by definition; it has no configuration slot.
        let Some(slot) = heights.slot_mut(upgrade) else {
            continue;
        };
        if slot
            .replace(u32::from(upgrade_info.activation_height))
            .is_some()
        {
            return Err(format!("validator reported {upgrade:?} twice"));
        }
    }
    Ok(heights)
}

/// Shared fixtures for the adoption tests: the consensus branch ids the code
/// keys on, named so tests read as schedules rather than hex, plus the builder.
#[cfg(test)]
mod test_upgrades {
    use zaino_primitives::types::{
        ConsensusBranchId, Height, NetworkUpgradeInfo, NetworkUpgradeStatus,
    };

    pub(super) const OVERWINTER: u32 = 0x5ba8_1b19;
    pub(super) const SAPLING: u32 = 0x76b8_09bb;
    pub(super) const BLOSSOM: u32 = 0x2bb4_0e60;
    pub(super) const HEARTWOOD: u32 = 0xf5b9_230b;
    pub(super) const CANOPY: u32 = 0xe9ff_75a6;
    pub(super) const NU5: u32 = 0xc2d6_d0b4;
    pub(super) const NU6: u32 = 0xc8e7_1055;
    pub(super) const NU6_1: u32 = 0x4dec_4df0;
    pub(super) const NU6_2: u32 = 0x5437_f330;
    pub(super) const NU6_3: u32 = 0x37a5_165b;

    /// NU7's consensus branch ID. Zebra 7 assigns the final ID (it used the
    /// `0xfffffffe` placeholder before) and schedules NU7 on Mainnet.
    pub(super) const NU7: u32 = 0x7719_0ad9;

    /// A branch id no build knows.
    pub(super) const UNKNOWN_BRANCH: u32 = 0x0bad_0bad;

    /// Sapling's compiled Mainnet activation height.
    pub(super) const SAPLING_MAINNET_HEIGHT: u32 = 419_200;

    /// An upgrade entry. Only the branch id and height matter to the code under
    /// test, so the name and status are fixed.
    pub(super) fn upgrade(branch_id: u32, activation_height: u32) -> NetworkUpgradeInfo {
        NetworkUpgradeInfo {
            branch_id: ConsensusBranchId::new(branch_id),
            name: String::new(),
            activation_height: Height::try_from(activation_height).expect("height within range"),
            status: NetworkUpgradeStatus::Active,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_upgrades::*;
    use zaino_common::config::network::ActivationHeights;
    use zaino_primitives::types::NetworkUpgradeInfo;

    /// All-`None` heights: the starting point adoption fills from the
    /// validator's report, and the expected value for every absent upgrade.
    const NEVER_ACTIVATED: ActivationHeights = ActivationHeights::NEVER_ACTIVATED;

    fn adopted_heights(upgrades: &[NetworkUpgradeInfo]) -> ActivationHeights {
        super::activation_heights_from_upgrades(upgrades).expect("valid schedule")
    }

    /// An upgrade absent from the validator's report is never-activated —
    /// nothing is backfilled from any default schedule.
    #[test]
    fn regtest_network_from_upgrades_leaves_absent_upgrades_never_activated() {
        let upgrades = [upgrade(NU5, 2), upgrade(NU6, 2)];

        assert_eq!(
            adopted_heights(&upgrades),
            ActivationHeights {
                nu5: Some(2),
                nu6: Some(2),
                ..NEVER_ACTIVATED
            }
        );
    }

    /// The ORCHARD_THEN_IRONWOOD transition shape: everything through NU6.2
    /// at 1–2, NU6.3 at 6 — the schedule the ironwood_activation fixtures
    /// launch validators with.
    #[test]
    fn regtest_network_from_upgrades_reads_a_transition_schedule() {
        let upgrades = [
            upgrade(OVERWINTER, 1),
            upgrade(SAPLING, 1),
            upgrade(BLOSSOM, 1),
            upgrade(HEARTWOOD, 1),
            upgrade(CANOPY, 1),
            upgrade(NU5, 2),
            upgrade(NU6, 2),
            upgrade(NU6_1, 2),
            upgrade(NU6_2, 2),
            upgrade(NU6_3, 6),
        ];

        assert_eq!(
            adopted_heights(&upgrades),
            ActivationHeights {
                overwinter: Some(1),
                sapling: Some(1),
                blossom: Some(1),
                heartwood: Some(1),
                canopy: Some(1),
                nu5: Some(2),
                nu6: Some(2),
                nu6_1: Some(2),
                nu6_2: Some(2),
                nu6_3: Some(6),
                ..NEVER_ACTIVATED
            }
        );
    }

    /// A validator reporting the same upgrade twice is nonsense; adoption must
    /// fail loudly rather than pick a height. Entries are keyed by branch id,
    /// so a duplicate is the *same* branch id, not merely a repeated name.
    #[test]
    fn regtest_network_from_upgrades_rejects_a_duplicate_upgrade() {
        let upgrades = [upgrade(NU5, 2), upgrade(NU5, 3)];

        let reason =
            super::activation_heights_from_upgrades(&upgrades).expect_err("duplicate must fail");
        assert!(
            reason.contains("twice"),
            "error should name the duplication, got: {reason}"
        );
    }

    /// An upgrade whose branch id this build does not recognise is a validator
    /// ahead of Zaino: skipped, neither adopted nor an error.
    #[test]
    fn regtest_network_from_upgrades_skips_an_unknown_branch() {
        let upgrades = [upgrade(NU5, 2), upgrade(UNKNOWN_BRANCH, 9)];

        assert_eq!(
            adopted_heights(&upgrades),
            ActivationHeights {
                nu5: Some(2),
                ..NEVER_ACTIVATED
            }
        );
    }
}

#[cfg(test)]
mod verify_reported_upgrades {
    use super::test_upgrades::*;

    /// A report agreeing with the compiled schedule passes.
    #[test]
    fn accepts_a_report_matching_the_compiled_schedule() {
        let upgrades = [upgrade(SAPLING, SAPLING_MAINNET_HEIGHT)];

        super::verify_reported_upgrades(&zebra_chain::parameters::Network::Mainnet, &upgrades)
            .expect("mainnet Sapling at its compiled height matches");
    }

    /// A reported height disagreeing with the compiled schedule fails loud —
    /// the wrong-schedule / wrong-network drift class.
    #[test]
    fn rejects_a_mismatched_height() {
        let reported = SAPLING_MAINNET_HEIGHT + 1;
        let upgrades = [upgrade(SAPLING, reported)];

        let reason =
            super::verify_reported_upgrades(&zebra_chain::parameters::Network::Mainnet, &upgrades)
                .expect_err("a wrong Sapling height must be rejected");
        assert!(
            reason.contains(&reported.to_string()),
            "error should name the reported height, got: {reason}"
        );
    }

    /// An upgrade the compiled schedule disables on this network must be
    /// rejected when the validator reports a height for it.
    #[test]
    fn rejects_an_upgrade_the_compiled_schedule_lacks() {
        let upgrades = [upgrade(NU7, 123)];

        // Zebra 7 schedules NU7 on Mainnet, so use a Regtest network that stops at NU5 as the
        // compiled schedule that lacks it.
        let regtest = zebra_chain::parameters::Network::new_regtest(
            zebra_chain::parameters::testnet::ConfiguredActivationHeights {
                nu5: Some(1),
                ..Default::default()
            }
            .into(),
        );
        let reason = super::verify_reported_upgrades(&regtest, &upgrades)
            .expect_err("an unscheduled upgrade with a reported height must be rejected");
        assert!(
            reason.contains("None"),
            "error should show the compiled schedule has no height, got: {reason}"
        );
    }

    /// A branch id no build knows is skipped, not rejected — forward-compat for
    /// a validator ahead of Zaino.
    #[test]
    fn skips_an_unknown_branch() {
        let upgrades = [upgrade(UNKNOWN_BRANCH, 123)];

        super::verify_reported_upgrades(&zebra_chain::parameters::Network::Mainnet, &upgrades)
            .expect("an unknown branch id must be skipped, not rejected");
    }
}

/// TCASH (PLAN-PHASE4 ZN2): adoption of a TCASH validator's report.
#[cfg(test)]
mod tcash_adoption {
    use super::test_upgrades::*;
    use zebra_chain::parameters::{tcash::TcashKind, Network};

    /// TCASH's NU7 branch id. A TCASH zebrad reports it only where TcashPq activates later.
    const TCASH_NU7: u32 = 0x7b5a_a02f;

    /// TCASH's PQ branch id (PLAN-PQ3-SPEC §1): the only upgrade a TCASH zebrad reports on the
    /// compiled TCASH networks (P11), where TcashPq activates with NU7 at height 1.
    const TCASH_PQ: u32 = 0x63a2_5770;

    fn tcash_report() -> Vec<zaino_primitives::types::NetworkUpgradeInfo> {
        vec![upgrade(TCASH_PQ, 1)]
    }

    /// A Zcash node's report: every upgrade at 1, as a Zcash Regtest zebrad reports it.
    fn zcash_report() -> Vec<zaino_primitives::types::NetworkUpgradeInfo> {
        [
            OVERWINTER, SAPLING, BLOSSOM, HEARTWOOD, CANOPY, NU5, NU6, NU6_1, NU6_2, NU6_3, NU7,
        ]
        .into_iter()
        .map(|branch_id| upgrade(branch_id, 1))
        .collect()
    }

    /// Each TCASH network accepts a TCASH zebrad's P11 report under its own chain name.
    #[test]
    fn accepts_a_tcash_report_under_the_right_chain_name() {
        for (kind, name) in [
            (TcashKind::Mainnet, "tcash"),
            (TcashKind::Testnet, "tcashtest"),
            (TcashKind::Regtest, "tcashregtest"),
        ] {
            super::verify_tcash_report(&Network::new_tcash(kind), name, &tcash_report())
                .unwrap_or_else(|reason| panic!("{kind:?}: {reason}"));
        }
    }

    /// All three TCASH networks report the same schedule, so the chain name must decide:
    /// another TCASH network's name, or a Zcash one, is refused.
    #[test]
    fn refuses_another_networks_chain_name() {
        let testnet = Network::new_tcash(TcashKind::Testnet);
        for name in ["tcash", "tcashregtest", "test", "main", "regtest", ""] {
            let reason = super::verify_tcash_report(&testnet, name, &tcash_report())
                .expect_err("a wrong chain name must be refused");
            assert!(reason.contains("tcashtest"), "{reason}");
        }
    }

    /// A Zcash node's report is refused on TCASH, even under a TCASH chain name.
    #[test]
    fn refuses_a_zcash_report() {
        let regtest = Network::new_tcash(TcashKind::Regtest);
        let reason = super::verify_tcash_report(&regtest, "tcashregtest", &zcash_report())
            .expect_err("a Zcash report must be refused");
        assert!(reason.contains("Zcash chain"), "{reason}");

        // Zcash's NU7 alone, or alongside TCASH's, is refused too.
        for report in [
            vec![upgrade(NU7, 1)],
            vec![upgrade(TCASH_PQ, 1), upgrade(NU7, 1)],
            vec![upgrade(TCASH_PQ, 1), upgrade(SAPLING, 1)],
        ] {
            super::verify_tcash_report(&regtest, "tcashregtest", &report)
                .expect_err("a Zcash branch id must be refused");
        }
    }

    /// TcashPq at another height, or a report without it, is refused.
    #[test]
    fn refuses_a_wrong_or_missing_tcash_pq() {
        let mainnet = Network::new_tcash(TcashKind::Mainnet);
        super::verify_tcash_report(&mainnet, "tcash", &[upgrade(TCASH_PQ, 2)])
            .expect_err("TcashPq at height 2 must be refused");
        let reason = super::verify_tcash_report(&mainnet, "tcash", &[])
            .expect_err("an empty report must be refused");
        assert!(reason.contains("63a25770"), "{reason}");
        // An unknown branch id is skipped (upstream's forward-compatibility rule), but does
        // not stand in for TcashPq.
        super::verify_tcash_report(&mainnet, "tcash", &[upgrade(UNKNOWN_BRANCH, 5)])
            .expect_err("a report without TcashPq must be refused");
        super::verify_tcash_report(
            &mainnet,
            "tcash",
            &[upgrade(TCASH_PQ, 1), upgrade(UNKNOWN_BRANCH, 5)],
        )
        .expect("an unknown branch id is skipped");
    }

    /// A TCASH node from before PQ3 (only TCASH's NU7), or one that reports NU7 alongside
    /// TcashPq at the same height, does not serve the compiled TCASH network.
    #[test]
    fn refuses_a_node_without_tcash_pq() {
        for kind in TcashKind::iter() {
            let network = Network::new_tcash(kind);
            let name = network.bip70_network_name();
            let reason = super::verify_tcash_report(&network, &name, &[upgrade(TCASH_NU7, 1)])
                .expect_err("a pre-PQ3 TCASH report must be refused");
            assert!(
                reason.contains("7b5aa02f") && reason.contains("63a25770"),
                "{reason}"
            );
            super::verify_tcash_report(
                &network,
                &name,
                &[upgrade(TCASH_NU7, 1), upgrade(TCASH_PQ, 1)],
            )
            .expect_err("NU7 is not in effect at any height where TcashPq activates with it");
        }
    }

    /// The expected report follows zebrad's rule: TcashPq alone on the compiled networks; NU7
    /// then TcashPq on a TCASH Regtest whose TcashPq activates later.
    #[test]
    fn expected_tcash_branch_ids_follow_zebrads_rule() {
        for kind in TcashKind::iter() {
            assert_eq!(
                super::expected_tcash_branch_ids(&Network::new_tcash(kind)),
                vec![TCASH_PQ],
                "{kind:?}"
            );
        }
        let later = Network::new_tcash_regtest_with_tcash_pq_at(zebra_chain::block::Height(10));
        assert_eq!(
            super::expected_tcash_branch_ids(&later),
            vec![TCASH_NU7, TCASH_PQ]
        );
        super::verify_tcash_report(
            &later,
            "tcashregtest",
            &[upgrade(TCASH_NU7, 1), upgrade(TCASH_PQ, 10)],
        )
        .expect("NU7 then TcashPq matches a later TcashPq");
    }

    /// A Zcash kind refuses a TCASH validator's report (TCASH's Zebra maps TCASH's NU7 branch
    /// id to `Nu7`, so it must not be adopted as a Zcash schedule), and accepts a Zcash one.
    #[test]
    fn zcash_kinds_refuse_a_tcash_report() {
        let reason = super::refuse_branch_ids_of_other_chain(
            zcash_protocol::consensus::Chain::Zcash,
            &tcash_report(),
        )
        .expect_err("a TCASH report must be refused on Zcash");
        assert!(reason.contains("Tcash chain"), "{reason}");
        super::refuse_branch_ids_of_other_chain(
            zcash_protocol::consensus::Chain::Zcash,
            &[upgrade(TCASH_NU7, 1)],
        )
        .expect_err("TCASH's NU7 id must be refused on Zcash");
        super::refuse_branch_ids_of_other_chain(
            zcash_protocol::consensus::Chain::Zcash,
            &zcash_report(),
        )
        .expect("a Zcash report passes");
        super::refuse_branch_ids_of_other_chain(
            zcash_protocol::consensus::Chain::Zcash,
            &[upgrade(UNKNOWN_BRANCH, 1)],
        )
        .expect("an unknown branch id is left to the skip rule");
    }
}
