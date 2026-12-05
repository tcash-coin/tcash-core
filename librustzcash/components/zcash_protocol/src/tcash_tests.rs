//! Tests for the TCASH network types and consensus parameters.

use crate::consensus::{
    BlockHeight, BranchId, Chain, MAIN_NETWORK, NetworkConstants, NetworkType, NetworkUpgrade,
    OrchardProtocolRevision, Parameters, TCASH_ACTIVATION_HEIGHT, TCASH_MAIN_NETWORK,
    TCASH_REGTEST_NETWORK, TCASH_TEST_NETWORK, TEST_NETWORK, TcashNetwork, UPGRADES_IN_ORDER,
};
use crate::constants::{tcash_mainnet, tcash_regtest, tcash_testnet};

/// The TCASH mainnet SLIP 44 coin type (provisional until registered).
const TCASH_MAINNET_COIN_TYPE: u32 = 1034;

/// The SLIP 44 coin type shared by all test networks.
const TESTNET_COIN_TYPE: u32 = 1;

/// Heights well past activation, to check that nothing re-activates later.
const LATER_HEIGHTS: [u32; 4] = [2, 1_000, 5_040_000, u32::MAX - 1];

#[test]
fn tcash_network_types() {
    assert_eq!(TCASH_MAIN_NETWORK.network_type(), NetworkType::TcashMain);
    assert_eq!(TCASH_TEST_NETWORK.network_type(), NetworkType::TcashTest);
}

#[test]
fn tcash_coin_types() {
    assert_eq!(tcash_mainnet::COIN_TYPE, TCASH_MAINNET_COIN_TYPE);
    assert_eq!(tcash_testnet::COIN_TYPE, TESTNET_COIN_TYPE);
    assert_eq!(tcash_regtest::COIN_TYPE, TESTNET_COIN_TYPE);
    assert_eq!(TCASH_MAIN_NETWORK.coin_type(), TCASH_MAINNET_COIN_TYPE);
    assert_ne!(TCASH_MAIN_NETWORK.coin_type(), MAIN_NETWORK.coin_type());
}

/// Every upgrade through NU7, and TcashPq, is active from height 1, on both TCASH networks.
#[test]
fn tcash_upgrades_all_active_at_height_one() {
    for params in [&TCASH_MAIN_NETWORK as &dyn TcashParams, &TCASH_TEST_NETWORK] {
        for nu in UPGRADES_IN_ORDER {
            assert_eq!(params.height(*nu), Some(TCASH_ACTIVATION_HEIGHT), "{nu:?}");
        }
    }
    assert_eq!(TCASH_ACTIVATION_HEIGHT, BlockHeight::from_u32(1));
}

/// Height 0 (genesis) predates every upgrade; every later height uses TCASH's post-quantum
/// branch, so no TCASH Mainnet or Testnet block is ever validated under an earlier upgrade's
/// rules, including TCASH's NU7 without PQ3.
#[test]
fn tcash_branch_is_tcash_pq_from_height_one() {
    for params in [&TCASH_MAIN_NETWORK as &dyn TcashParams, &TCASH_TEST_NETWORK] {
        assert_eq!(params.branch(BlockHeight::from_u32(0)), BranchId::Sprout);
        assert_eq!(params.branch(TCASH_ACTIVATION_HEIGHT), BranchId::TcashPq);
        for h in LATER_HEIGHTS {
            assert_eq!(
                params.branch(BlockHeight::from_u32(h)),
                BranchId::TcashPq,
                "{h}"
            );
        }
    }
}

/// A TCASH network that activates TcashPq after NU7 (as TCASH Regtest can be configured to).
#[derive(Clone, Copy, Debug)]
struct LateTcashPq(BlockHeight);

impl Parameters for LateTcashPq {
    fn network_type(&self) -> NetworkType {
        NetworkType::TcashRegtest
    }

    fn activation_height(&self, nu: NetworkUpgrade) -> Option<BlockHeight> {
        match nu {
            NetworkUpgrade::TcashPq => Some(self.0),
            _ => TCASH_MAIN_NETWORK.activation_height(nu),
        }
    }
}

/// With TcashPq activating later, TCASH's NU7 branch covers the heights in between, and the
/// epochs agree with branch selection.
#[test]
fn tcash_pq_can_activate_after_nu7() {
    let pq_height = BlockHeight::from_u32(10);
    let params = LateTcashPq(pq_height);
    assert_eq!(params.branch(BlockHeight::from_u32(9)), BranchId::TcashNu7);
    assert_eq!(params.branch(pq_height), BranchId::TcashPq);
    assert_eq!(
        params.bounds(BranchId::TcashNu7),
        Some((TCASH_ACTIVATION_HEIGHT, Some(pq_height)))
    );
    assert_eq!(params.bounds(BranchId::TcashPq), Some((pq_height, None)));
    for h in 0..20 {
        let height = BlockHeight::from_u32(h);
        for branch in [
            BranchId::Sprout,
            BranchId::TcashNu7,
            BranchId::TcashPq,
            BranchId::Nu7,
        ] {
            let contains = params.bounds(branch).is_some_and(|(lower, upper)| {
                height >= lower && upper.is_none_or(|upper| height < upper)
            });
            assert_eq!(contains, params.branch(height) == branch, "{branch:?} {h}");
        }
    }
}

/// Object-safe access to the two TCASH `Parameters` types in one loop.
trait TcashParams {
    fn height(&self, nu: NetworkUpgrade) -> Option<BlockHeight>;
    fn branch(&self, height: BlockHeight) -> BranchId;
    fn bounds(&self, branch: BranchId) -> Option<(BlockHeight, Option<BlockHeight>)>;
}

impl<P: Parameters> TcashParams for P {
    fn height(&self, nu: NetworkUpgrade) -> Option<BlockHeight> {
        self.activation_height(nu)
    }
    fn branch(&self, height: BlockHeight) -> BranchId {
        BranchId::for_height(self, height)
    }
    fn bounds(&self, branch: BranchId) -> Option<(BlockHeight, Option<BlockHeight>)> {
        branch.height_bounds(self)
    }
}

/// Every branch ID Zcash has assigned, retired or reserved, which TCASH must not reuse.
const ZCASH_BRANCH_IDS: [u32; 15] = [
    0x0000_0000, // Sprout
    0x5ba8_1b19, // Overwinter
    0x76b8_09bb, // Sapling
    0x2bb4_0e60, // Blossom
    0xf5b9_230b, // Heartwood
    0xe9ff_75a6, // Canopy
    0xc2d6_d0b4, // NU5
    0xc8e7_1055, // NU6
    0x4dec_4df0, // NU6.1
    0x5437_f330, // NU6.2
    0x37a5_165b, // NU6.3
    0x7719_0ad9, // NU7
    0x7719_0ad8, // the retired NU7 proposal
    0xffff_fffc, // NuTachyon
    0xffff_ffff, // ZFUTURE and the pre-assignment NU7 placeholder
];

/// The TCASH NU7 branch identifier.
const TCASH_NU7_BRANCH_ID: u32 = 0x7b5a_a02f;

/// The TCASH post-quantum branch identifier.
const TCASH_PQ_BRANCH_ID: u32 = 0x63a2_5770;

#[test]
fn tcash_pq_branch_id_is_unique_and_round_trips() {
    assert_eq!(u32::from(BranchId::TcashPq), TCASH_PQ_BRANCH_ID);
    assert_eq!(
        BranchId::try_from(TCASH_PQ_BRANCH_ID),
        Ok(BranchId::TcashPq)
    );
    assert!(!ZCASH_BRANCH_IDS.contains(&TCASH_PQ_BRANCH_ID));
    assert_ne!(TCASH_PQ_BRANCH_ID, TCASH_NU7_BRANCH_ID);
    assert_eq!(
        BranchId::TcashPq.network_upgrade(),
        Some(NetworkUpgrade::TcashPq)
    );
    assert_eq!(NetworkUpgrade::TcashPq.branch_id(), BranchId::TcashPq);
}

/// `TcashPq` keeps NU7's shielded rules (PQ3 adds transparent inputs and outputs only).
#[test]
fn tcash_pq_branch_has_nu7_shielded_semantics() {
    let (nu7, pq) = (BranchId::TcashNu7, BranchId::TcashPq);
    assert_eq!(pq.has_sprout(), nu7.has_sprout());
    assert_eq!(pq.has_sapling(), nu7.has_sapling());
    assert_eq!(pq.has_orchard(), nu7.has_orchard());
    assert_eq!(
        pq.sprout_uses_groth_proofs(),
        nu7.sprout_uses_groth_proofs()
    );
    assert_eq!(
        pq.orchard_protocol_revision(),
        Some(OrchardProtocolRevision::V3)
    );
}

/// Zcash networks never activate TcashPq, and its branch has no epoch there.
#[test]
fn tcash_pq_never_activates_on_zcash() {
    for params in [&MAIN_NETWORK as &dyn TcashParams, &TEST_NETWORK] {
        assert_eq!(params.height(NetworkUpgrade::TcashPq), None);
        assert!(params.bounds(BranchId::TcashPq).is_none());
        assert_ne!(
            params.branch(BlockHeight::from_u32(u32::MAX - 1)),
            BranchId::TcashPq
        );
    }
}

#[test]
fn tcash_branch_id_is_unique_and_round_trips() {
    assert_eq!(u32::from(BranchId::TcashNu7), TCASH_NU7_BRANCH_ID);
    assert_eq!(
        BranchId::try_from(TCASH_NU7_BRANCH_ID),
        Ok(BranchId::TcashNu7)
    );
    assert!(!ZCASH_BRANCH_IDS.contains(&TCASH_NU7_BRANCH_ID));
    for id in ZCASH_BRANCH_IDS {
        assert_ne!(BranchId::try_from(id), Ok(BranchId::TcashNu7), "{id:#010x}");
    }
}

/// `TcashNu7` has exactly NU7's rules; only its identifier differs.
#[test]
fn tcash_branch_has_nu7_semantics() {
    let (nu7, tcash) = (BranchId::Nu7, BranchId::TcashNu7);
    assert_eq!(tcash.network_upgrade(), Some(NetworkUpgrade::Nu7));
    assert_eq!(tcash.has_sprout(), nu7.has_sprout());
    assert_eq!(tcash.has_sapling(), nu7.has_sapling());
    assert_eq!(tcash.has_orchard(), nu7.has_orchard());
    assert_eq!(
        tcash.sprout_uses_groth_proofs(),
        nu7.sprout_uses_groth_proofs()
    );
    assert_eq!(
        tcash.orchard_protocol_revision(),
        Some(OrchardProtocolRevision::V3)
    );
    assert_eq!(
        tcash.orchard_protocol_revision(),
        nu7.orchard_protocol_revision()
    );
}

#[test]
fn branch_ids_per_chain() {
    assert_eq!(NetworkType::Main.chain(), Chain::Zcash);
    assert_eq!(NetworkType::Regtest.chain(), Chain::Zcash);
    assert_eq!(NetworkType::TcashMain.chain(), Chain::Tcash);
    assert_eq!(NetworkType::TcashRegtest.chain(), Chain::Tcash);
    assert_eq!(BranchId::Sprout.chain(), None);
    assert_eq!(BranchId::Nu7.chain(), Some(Chain::Zcash));
    assert_eq!(BranchId::TcashNu7.chain(), Some(Chain::Tcash));
    assert_eq!(BranchId::TcashPq.chain(), Some(Chain::Tcash));
    for nu in UPGRADES_IN_ORDER {
        assert_eq!(nu.branch_id_on(Chain::Zcash), nu.branch_id());
        let tcash = nu.branch_id_on(Chain::Tcash);
        if *nu == NetworkUpgrade::Nu7 {
            assert_eq!(tcash, BranchId::TcashNu7);
        } else {
            assert_eq!(tcash, nu.branch_id());
        }
        assert_eq!(tcash.network_upgrade(), Some(*nu));
        // Every upgrade Zcash activates has a Zcash branch ID on the Zcash chain (FA-17).
        if *nu != NetworkUpgrade::TcashPq {
            assert_eq!(nu.branch_id_on(Chain::Zcash).chain(), Some(Chain::Zcash));
        }
    }
    // TCASH's own upgrades map to TCASH branch IDs on the TCASH chain.
    for nu in [NetworkUpgrade::Nu7, NetworkUpgrade::TcashPq] {
        assert_eq!(nu.branch_id_on(Chain::Tcash).chain(), Some(Chain::Tcash));
    }
    // TcashPq is never a Zcash upgrade, so it keeps its TCASH branch ID on either chain.
    assert_eq!(
        NetworkUpgrade::TcashPq.branch_id_on(Chain::Zcash),
        BranchId::TcashPq
    );
    for branch in [BranchId::Nu7, BranchId::TcashNu7, BranchId::TcashPq] {
        let expected = match branch {
            BranchId::Nu7 => Chain::Zcash,
            _ => Chain::Tcash,
        };
        assert_eq!(branch.chain(), Some(expected));
        assert_eq!(BranchId::try_from(u32::from(branch)), Ok(branch));
    }
}

/// Zcash parameters never select `TcashNu7`, and each chain's NU7 branch has no epoch on
/// the other chain.
#[test]
fn nu7_branches_stay_on_their_chain() {
    let nu7 = MAIN_NETWORK.activation_height(NetworkUpgrade::Nu7).unwrap();
    assert_eq!(BranchId::for_height(&MAIN_NETWORK, nu7), BranchId::Nu7);
    assert!(BranchId::TcashNu7.height_bounds(&MAIN_NETWORK).is_none());
    assert!(BranchId::TcashNu7.height_bounds(&TEST_NETWORK).is_none());
    for params in [&TCASH_MAIN_NETWORK as &dyn TcashParams, &TCASH_TEST_NETWORK] {
        assert!(params.bounds(BranchId::Nu7).is_none());
        // TcashPq activates at the same height, so TCASH's NU7 rules are never in effect.
        assert!(params.bounds(BranchId::TcashNu7).is_none());
        assert_eq!(
            params.bounds(BranchId::TcashPq),
            Some((TCASH_ACTIVATION_HEIGHT, None))
        );
        assert_eq!(
            params.bounds(BranchId::Sprout),
            Some((BlockHeight::from_u32(0), Some(TCASH_ACTIVATION_HEIGHT)))
        );
    }
}

/// TCASH Regtest has the same fixed schedule as the other TCASH networks, and
/// `TcashNetwork` selects the matching parameters for each kind.
#[test]
fn tcash_regtest_and_tcash_network_enum() {
    assert_eq!(
        TCASH_REGTEST_NETWORK.network_type(),
        NetworkType::TcashRegtest
    );
    for (net, network_type, coin_type) in [
        (
            TcashNetwork::Main,
            NetworkType::TcashMain,
            TCASH_MAINNET_COIN_TYPE,
        ),
        (
            TcashNetwork::Test,
            NetworkType::TcashTest,
            TESTNET_COIN_TYPE,
        ),
        (
            TcashNetwork::Regtest,
            NetworkType::TcashRegtest,
            TESTNET_COIN_TYPE,
        ),
    ] {
        assert_eq!(net.network_type(), network_type);
        assert_eq!(net.coin_type(), coin_type);
        assert_eq!(TcashNetwork::from_network_type(network_type), Some(net));
        for nu in UPGRADES_IN_ORDER {
            assert_eq!(
                net.activation_height(*nu),
                Some(TCASH_ACTIVATION_HEIGHT),
                "{net:?} {nu:?}"
            );
        }
        assert_eq!(
            BranchId::for_height(&net, BlockHeight::from_u32(0)),
            BranchId::Sprout
        );
        for h in core::iter::once(1).chain(LATER_HEIGHTS) {
            assert_eq!(
                BranchId::for_height(&net, BlockHeight::from_u32(h)),
                BranchId::TcashPq,
                "{net:?} {h}"
            );
        }
        assert!(net.bounds(BranchId::Nu7).is_none());
        assert!(net.bounds(BranchId::TcashNu7).is_none());
    }

    // Zcash network types are not TCASH networks, and Zcash parameters are unchanged.
    for network_type in [NetworkType::Main, NetworkType::Test, NetworkType::Regtest] {
        assert_eq!(TcashNetwork::from_network_type(network_type), None);
    }
    assert_ne!(
        MAIN_NETWORK.activation_height(NetworkUpgrade::Nu7),
        Some(TCASH_ACTIVATION_HEIGHT)
    );
}
