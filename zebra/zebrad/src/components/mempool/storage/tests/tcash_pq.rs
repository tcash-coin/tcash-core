//! TCASH PQ3 mempool policy (PQ-Z4; PLAN-PQ3-SPEC §7, PLAN P30 superseding P22).

use zcash_transparent::pq;
use zebra_chain::{
    amount::Amount,
    block::Height,
    transaction::{LockTime, Transaction},
    transparent::{self, pq_dust_threshold, PqLock},
};

use crate::components::mempool::storage::{check_standard_outputs, NonStandardTransactionError};

/// The PQ3 dust threshold is 63,600 zatoshi (PLAN P30): 3 × ⌈7,930 / 150⌉ actions × 400.
#[test]
fn pq3_dust_threshold_is_63600_zatoshi() {
    let alg = pq::Alg::SlhDsaSha2_128s;
    assert_eq!(alg.tx_in_len(), 7_930);
    assert_eq!(
        pq_dust_threshold(alg),
        3 * 7_930_u64.div_ceil(150) * zebra_chain::transaction::zip317::MARGINAL_FEE
    );
    assert_eq!(pq_dust_threshold(alg), 63_600);
}

/// The mempool rejects a PQ3 output below 63,600 zatoshi as dust, and accepts one at 63,600.
/// The old P22 limit, 2,391, is now dust.
#[test]
fn pq3_dust_outputs_are_non_standard() {
    let _init_guard = zebra_test::init();

    let lock = PqLock {
        alg: pq::Alg::SlhDsaSha2_128s,
        key_hash: pq::KeyHash::derive(pq::Alg::SlhDsaSha2_128s, &[1; 32]),
    };
    let tx = |value: i64| {
        Transaction::test_tcash(
            vec![transparent::Input::PrevOut {
                outpoint: transparent::OutPoint {
                    hash: zebra_chain::transaction::Hash([1; 32]),
                    index: 0,
                },
                unlock_script: transparent::Script::new(&[]),
                sequence: u32::MAX,
            }],
            vec![],
            pq::Bundle::from_parts(
                vec![],
                vec![lock.to_tx_out(Amount::try_from(value).expect("valid"))],
                pq::Authorized,
            ),
            LockTime::unlocked(),
            Height(100),
        )
    };

    assert_eq!(
        check_standard_outputs(&tx(63_599), 80),
        Err(NonStandardTransactionError::IsDust)
    );
    assert_eq!(
        check_standard_outputs(&tx(2_391), 80),
        Err(NonStandardTransactionError::IsDust)
    );
    assert_eq!(check_standard_outputs(&tx(63_600), 80), Ok(()));
    assert_eq!(check_standard_outputs(&tx(1_000_000), 80), Ok(()));
}
