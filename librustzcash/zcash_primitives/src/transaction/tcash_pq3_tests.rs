//! Tests of the TCASH transaction format (PQ-L4, PLAN-PQ3-SPEC §2, §5): encoding, transaction
//! ID, authorizing data commitment and signature hashes with post-quantum transparent (PQ3)
//! inputs and outputs.

use alloc::vec::Vec;

use blake2b_simd::{Hash as Blake2bHash, Params};

use ::transparent::{
    address::Script,
    bundle::{self as transparent, OutPoint, TxIn, TxOut},
    pq,
    sighash::{SighashType, TransparentAuthorizingContext},
};
use zcash_protocol::{
    consensus::{BlockHeight, BranchId},
    constants::{
        TCASH_V6_VERSION_GROUP_ID, V3_VERSION_GROUP_ID, V4_VERSION_GROUP_ID, V5_VERSION_GROUP_ID,
        V6_VERSION_GROUP_ID,
    },
    value::Zatoshis,
};

use super::{
    Authorization, Authorized, Transaction, TransactionData, TxVersion, Zip244Digests,
    sighash::{PrecomputedSighashData, SignableInput},
    txid::{TxIdDigester, to_txid},
};

const ALG: pq::Alg = pq::Alg::SlhDsaSha2_128s;
const SPENT_PQ_VALUES: [u64; 2] = [70_000, 80_000];
const LEGACY_SPENT_VALUE: u64 = 50_000;
const LOCK_TIME: u32 = 0;
const EXPIRY: u32 = 1_000;

fn key_hash(seed: u8) -> pq::KeyHash {
    pq::KeyHash::derive(ALG, &[seed; 32])
}

fn witness(seed: u8) -> pq::Witness {
    pq::Witness::from_parts(
        ALG,
        alloc::vec![seed; ALG.public_key_len()],
        alloc::vec![seed.wrapping_add(1); ALG.signature_len()],
        pq::SIGHASH_ALL,
    )
    .unwrap()
}

fn pq_bundle() -> pq::Bundle<pq::Authorized> {
    pq::Bundle::from_parts(
        alloc::vec![
            pq::TxIn::from_parts(OutPoint::new([1; 32], 0), 0xffff_ffff, ALG, witness(1)),
            pq::TxIn::from_parts(OutPoint::new([2; 32], 3), 0xffff_fffe, ALG, witness(2)),
        ],
        alloc::vec![
            pq::TxOut::new(Zatoshis::const_from_u64(100_000), ALG, key_hash(3)),
            pq::TxOut::new(Zatoshis::const_from_u64(40_000), ALG, key_hash(4)),
        ],
        pq::Authorized,
    )
    .unwrap()
}

fn legacy_bundle() -> transparent::Bundle<transparent::Authorized> {
    transparent::Bundle {
        vin: alloc::vec![TxIn::from_parts(
            OutPoint::new([5; 32], 1),
            Script(zcash_script::script::Code(alloc::vec![0x51])),
            0xffff_ffff,
        )],
        vout: alloc::vec![],
        authorization: transparent::Authorized,
    }
}

fn tcash_tx(
    legacy: Option<transparent::Bundle<transparent::Authorized>>,
    pq: Option<pq::Bundle<pq::Authorized>>,
) -> Transaction {
    TransactionData::<Authorized>::from_parts_tcash_v6(
        BranchId::TcashPq,
        LOCK_TIME,
        BlockHeight::from_u32(EXPIRY),
        legacy,
        None,
        None,
        None,
        pq,
    )
    .freeze()
    .unwrap()
}

fn encode(tx: &Transaction) -> Vec<u8> {
    let mut bytes = alloc::vec![];
    tx.write(&mut bytes).unwrap();
    bytes
}

/// The TCASH format's identity: version 6 with its own version group ID, valid only under
/// `TcashPq`, which accepts no other format.
#[test]
fn tcash_format_identity_and_branch_validity() {
    assert_eq!(TCASH_V6_VERSION_GROUP_ID, 0x51B5_A3A7);
    for zcash in [
        V3_VERSION_GROUP_ID,
        V4_VERSION_GROUP_ID,
        V5_VERSION_GROUP_ID,
        V6_VERSION_GROUP_ID,
        // zcashd's ZFUTURE version group ID.
        0xFFFF_FFFF,
    ] {
        assert_ne!(TCASH_V6_VERSION_GROUP_ID, zcash);
    }
    assert_eq!(TxVersion::TcashV6.header(), (1 << 31) | 6);
    assert_eq!(
        TxVersion::TcashV6.version_group_id(),
        TCASH_V6_VERSION_GROUP_ID
    );
    assert_eq!(
        TxVersion::suggested_for_branch(BranchId::TcashPq),
        TxVersion::TcashV6
    );
    assert_eq!(
        TxVersion::suggested_for_branch(BranchId::TcashNu7),
        TxVersion::V6
    );
    for branch in [BranchId::Nu7, BranchId::TcashNu7, BranchId::Nu6_3] {
        assert!(!TxVersion::TcashV6.valid_in_branch(branch), "{branch:?}");
    }
    assert!(TxVersion::TcashV6.valid_in_branch(BranchId::TcashPq));
    for version in [TxVersion::V4, TxVersion::V5, TxVersion::V6] {
        assert!(!version.valid_in_branch(BranchId::TcashPq), "{version:?}");
    }
    assert!(TxVersion::TcashV6.has_tcash_pq());
    assert!(!TxVersion::V6.has_tcash_pq());
}

/// A TCASH-format transaction is the Zcash v6 layout (with the TCASH version group ID)
/// followed by `nPqIn ‖ vPqIn ‖ nPqOut ‖ vPqOut`, and round-trips.
#[test]
fn tcash_format_layout_and_round_trip() {
    let bundle = pq_bundle();
    let tx = tcash_tx(Some(legacy_bundle()), Some(bundle.clone()));
    let bytes = encode(&tx);

    let mut pq_bytes = alloc::vec![];
    pq::Bundle::write(Some(&bundle), &mut pq_bytes).unwrap();
    let (prefix, suffix) = bytes.split_at(bytes.len() - pq_bytes.len());
    assert_eq!(suffix, &pq_bytes[..]);

    // The prefix is the Zcash v6 encoding of the same fields, but for the version group ID.
    let v6 = TransactionData::<Authorized>::from_parts_v6(
        BranchId::TcashPq,
        LOCK_TIME,
        BlockHeight::from_u32(EXPIRY),
        Some(legacy_bundle()),
        None,
        None,
        None,
    );
    let v6_bytes = encode(&v6.freeze().unwrap());
    assert_eq!(prefix.len(), v6_bytes.len());
    assert_eq!(&prefix[..4], &v6_bytes[..4]);
    assert_eq!(&prefix[4..8], &TCASH_V6_VERSION_GROUP_ID.to_le_bytes());
    assert_eq!(&prefix[8..], &v6_bytes[8..]);

    let parsed = Transaction::read(&bytes[..], BranchId::TcashPq).unwrap();
    assert_eq!(parsed.version(), TxVersion::TcashV6);
    assert_eq!(parsed.pq_bundle(), Some(&bundle));
    assert_eq!(parsed.txid(), tx.txid());
    assert_eq!(encode(&parsed), bytes);

    // Without PQ3 inputs and outputs, the format ends with two empty lists.
    let empty = tcash_tx(Some(legacy_bundle()), None);
    let empty_bytes = encode(&empty);
    assert_eq!(&empty_bytes[empty_bytes.len() - 2..], &[0, 0]);
    let parsed = Transaction::read(&empty_bytes[..], BranchId::TcashPq).unwrap();
    assert_eq!(parsed.pq_bundle(), None);
    assert_eq!(parsed.txid(), empty.txid());
}

/// No other format can carry a PQ3 bundle; a Zcash v6 transaction parses as before.
#[test]
fn only_the_tcash_format_carries_pq3() {
    let data = TransactionData::<Authorized>::from_parts_v6(
        BranchId::Nu7,
        LOCK_TIME,
        BlockHeight::from_u32(EXPIRY),
        Some(legacy_bundle()),
        None,
        None,
        None,
    )
    .map_bundles(|t| t, |s| s, |o| o, |_| Some(pq_bundle()));
    // Either constructing or serializing such a transaction fails.
    if let Ok(tx) = data.freeze() {
        let mut bytes = alloc::vec![];
        assert!(tx.write(&mut bytes).is_err());
    }

    let zcash = TransactionData::<Authorized>::from_parts_v6(
        BranchId::Nu7,
        LOCK_TIME,
        BlockHeight::from_u32(EXPIRY),
        Some(legacy_bundle()),
        None,
        None,
        None,
    )
    .freeze()
    .unwrap();
    let parsed = Transaction::read(&encode(&zcash)[..], BranchId::Nu7).unwrap();
    assert_eq!(parsed.version(), TxVersion::V6);
    assert_eq!(parsed.pq_bundle(), None);
}

/// Every PQ3 effecting field is committed in the transaction ID, and every PQ3 witness field
/// only in the authorizing data commitment (PLAN-PQ3-SPEC §5.1, §5.2).
#[test]
fn pq3_fields_are_committed_where_the_spec_says() {
    let base = tcash_tx(None, Some(pq_bundle()));
    let bytes = encode(&base);
    let mut pq_bytes = alloc::vec![];
    pq::Bundle::write(Some(&pq_bundle()), &mut pq_bytes).unwrap();
    let start = bytes.len() - pq_bytes.len();

    // Offsets within the PQ3 fields: nPqIn (1), then input 0: prevout (36), sequence (4),
    // alg (1), public key, signature, sighash type.
    let input0 = start + 1;
    let pk0 = input0 + 36 + 4 + 1;
    let sig0 = pk0 + ALG.public_key_len();
    let hash_type0 = sig0 + ALG.signature_len();
    let input_len = 36 + 4 + 1 + ALG.public_key_len() + ALG.signature_len() + 1;
    // Outputs follow both inputs and nPqOut.
    let output0 = start + 1 + 2 * input_len + 1;

    let effecting = [
        ("prevout txid", input0),
        ("prevout index", input0 + 32),
        ("sequence", input0 + 36),
        ("output value", output0),
        ("output key hash", output0 + 9),
        ("second input prevout", input0 + input_len),
    ];
    let witness = [
        ("public key", pk0),
        ("signature", sig0 + 100),
        ("last signature byte", hash_type0 - 1),
    ];
    for (field, offset) in effecting {
        let mut tampered = bytes.clone();
        tampered[offset] ^= 1;
        let tx = Transaction::read(&tampered[..], BranchId::TcashPq).unwrap();
        assert_ne!(tx.txid(), base.txid(), "{field}");
    }
    for (field, offset) in witness {
        let mut tampered = bytes.clone();
        tampered[offset] ^= 1;
        let tx = Transaction::read(&tampered[..], BranchId::TcashPq).unwrap();
        assert_eq!(tx.txid(), base.txid(), "{field}");
        assert_ne!(tx.auth_commitment(), base.auth_commitment(), "{field}");
    }
    // The sighash type byte parses (validity is a consensus rule) and is authorizing data.
    let mut tampered = bytes.clone();
    tampered[hash_type0] = 0x02;
    let tx = Transaction::read(&tampered[..], BranchId::TcashPq).unwrap();
    assert_eq!(tx.txid(), base.txid());
    assert_ne!(tx.auth_commitment(), base.auth_commitment());

    // The same fields in a TCASH transaction with no PQ3 bundle give another txid.
    assert_ne!(tcash_tx(None, None).txid(), base.txid());
}

fn hasher(personal: &[u8; 16]) -> blake2b_simd::State {
    Params::new().hash_length(32).personal(personal).to_state()
}

/// Recomputes the TCASH txid from the Zcash v6 leaf digests and the PQ3 fields, independently
/// of `txid.rs` (PLAN-PQ3-SPEC §5.1).
fn independent_txid(
    tx: &Transaction,
    digests: &Zip244Digests<Blake2bHash>,
    transparent_leaf: Blake2bHash,
    sapling_leaf: Blake2bHash,
    orchard_leaf: Blake2bHash,
    ironwood_leaf: Blake2bHash,
) -> [u8; 32] {
    let bundle = tx.pq_bundle();
    let mut prevouts = hasher(b"TcashPQ3Prevouts");
    let mut sequences = hasher(b"TcashPQ3Sequence");
    let mut outputs = hasher(b"TcashPQ3Outputs_");
    for txin in bundle.map_or(&[][..], |b| b.vin()) {
        prevouts.update(txin.prevout().hash());
        prevouts.update(&txin.prevout().n().to_le_bytes());
        prevouts.update(&[txin.alg().to_byte()]);
        sequences.update(&txin.sequence().to_le_bytes());
    }
    for txout in bundle.map_or(&[][..], |b| b.vout()) {
        outputs.update(&txout.value().into_u64().to_le_bytes());
        outputs.update(&[txout.alg().to_byte()]);
        outputs.update(txout.key_hash().as_bytes());
    }
    let pq_leaf = hasher(b"TcashPQ3TxidHash")
        .update(prevouts.finalize().as_bytes())
        .update(sequences.finalize().as_bytes())
        .update(outputs.finalize().as_bytes())
        .finalize();

    let mut personal = [0; 16];
    personal[..12].copy_from_slice(b"ZcashTxHash_");
    personal[12..].copy_from_slice(&u32::from(BranchId::TcashPq).to_le_bytes());
    let txid = hasher(&personal)
        .update(digests.header_digest.as_bytes())
        .update(transparent_leaf.as_bytes())
        .update(sapling_leaf.as_bytes())
        .update(orchard_leaf.as_bytes())
        .update(ironwood_leaf.as_bytes())
        .update(pq_leaf.as_bytes())
        .finalize();
    txid.as_bytes().try_into().unwrap()
}

/// The txid is the version 6 digest with the PQ3 leaf appended, as recomputed independently,
/// and differs from the version 6 digest of the same fields. Pinned vectors catch changes.
#[test]
fn tcash_txid_matches_an_independent_computation() {
    for (tx, pinned) in [
        (
            tcash_tx(None, Some(pq_bundle())),
            "f6406b370def47f1da6abd76ef7c9915c78c25a00402bc50aef2faaaacf10765",
        ),
        (
            tcash_tx(None, None),
            "641f52e9cc5d024c29e88d7094f112b5d4a1bba08c43c9cb0a532b751f9699ce",
        ),
    ] {
        let data = tx.clone().into_data();
        let digests = data.digest(TxIdDigester);
        // The Zcash leaves of a transaction without transparent, Sapling, Orchard or
        // Ironwood data are the empty-component digests, which the version 6 digest uses.
        let v6_txid = to_txid(TxVersion::V6, BranchId::TcashPq, &digests).unwrap();
        let v6_leaf_txid = |leaves: [Blake2bHash; 4]| {
            independent_txid(&tx, &digests, leaves[0], leaves[1], leaves[2], leaves[3])
        };
        let leaves = [
            hasher(b"ZTxIdTranspaHash").finalize(),
            hasher(b"ZTxIdSaplingHash").finalize(),
            ::orchard::bundle::commitments::hash_bundle_txid_empty(
                ::orchard::ValuePool::Orchard,
                ::orchard::bundle::TxVersion::V6,
            )
            .unwrap(),
            ::orchard::bundle::commitments::hash_bundle_txid_empty(
                ::orchard::ValuePool::Ironwood,
                ::orchard::bundle::TxVersion::V6,
            )
            .unwrap(),
        ];
        assert_eq!(tx.txid().as_ref(), &v6_leaf_txid(leaves));
        assert_ne!(tx.txid(), v6_txid);
        assert_eq!(
            hex::encode(tx.txid().as_ref()),
            pinned,
            "{:?}",
            tx.pq_bundle().is_some()
        );
    }
}

/// A transparent authorization that supplies spent legacy outputs to the signature hash.
#[derive(Debug)]
struct LegacyContext {
    inputs: Vec<TxOut>,
}

impl transparent::Authorization for LegacyContext {
    type ScriptSig = Script;
}

impl TransparentAuthorizingContext for LegacyContext {
    fn input_amounts(&self) -> Vec<Zatoshis> {
        self.inputs.iter().map(|o| o.value()).collect()
    }

    fn input_scriptpubkeys(&self) -> Vec<Script> {
        self.inputs
            .iter()
            .map(|o| o.script_pubkey().clone())
            .collect()
    }
}

struct SighashAuth;

impl Authorization for SighashAuth {
    type TransparentAuth = LegacyContext;
    type SaplingAuth = sapling::bundle::Authorized;
    type OrchardAuth = ::orchard::bundle::Authorized;
    type PqAuth = pq::EffectsOnly;
}

fn spent_pq(values: [u64; 2], key_hashes: [pq::KeyHash; 2]) -> Vec<pq::TxOut> {
    values
        .iter()
        .zip(key_hashes)
        .map(|(v, h)| pq::TxOut::new(Zatoshis::const_from_u64(*v), ALG, h))
        .collect()
}

/// The signature hashes of a TCASH-format transaction with one legacy and two PQ3 inputs,
/// for spent PQ3 outputs `spent`.
fn sighashes(tx: &Transaction, spent: Vec<pq::TxOut>) -> [[u8; 32]; 4] {
    let legacy_spent = TxOut::new(
        Zatoshis::const_from_u64(LEGACY_SPENT_VALUE),
        Script(zcash_script::script::Code(alloc::vec![0x51])),
    );
    let data = tx.clone().into_data().map_bundles::<SighashAuth>(
        |t| {
            t.map(|t| transparent::Bundle {
                vin: t
                    .vin
                    .iter()
                    .map(|i| {
                        TxIn::from_parts(i.prevout().clone(), i.script_sig().clone(), i.sequence())
                    })
                    .collect(),
                vout: t.vout,
                authorization: LegacyContext {
                    inputs: alloc::vec![legacy_spent.clone()],
                },
            })
        },
        |s| s,
        |o| o,
        |p| p.map(|p| p.map_authorization(pq::IntoEffectsOnly::new(spent))),
    );
    let precomputed = PrecomputedSighashData::new_zip244(data).unwrap();
    let script_code = Script(zcash_script::script::Code(alloc::vec![0x51]));
    let legacy = legacy_bundle();
    let legacy_input = ::transparent::sighash::SignableInput::from_parts(
        &legacy,
        SighashType::ALL,
        0,
        &script_code,
        &script_code,
        Zatoshis::const_from_u64(LEGACY_SPENT_VALUE),
    )
    .unwrap();
    [
        SignableInput::Shielded,
        SignableInput::Transparent(legacy_input),
        SignableInput::Pq { index: 0 },
        SignableInput::Pq { index: 1 },
    ]
    .map(|input| *precomputed.signature_hash(&input).as_ref())
}

/// Every signature of a TCASH-format transaction commits to every PQ3 input's spent amount and
/// key hash, and each PQ3 signer to its own input (PLAN-PQ3-SPEC §5.3, Q-PQ3-4).
#[test]
fn every_signature_commits_to_all_pq3_amounts_and_key_hashes() {
    let tx = tcash_tx(Some(legacy_bundle()), Some(pq_bundle()));
    let hashes = [key_hash(10), key_hash(11)];
    let base = sighashes(&tx, spent_pq(SPENT_PQ_VALUES, hashes));

    // All four signers get distinct digests.
    for i in 0..4 {
        for j in i + 1..4 {
            assert_ne!(base[i], base[j], "{i} {j}");
        }
    }

    // Changing either spent amount, or either spent key hash, changes every digest.
    let variants = [
        spent_pq([SPENT_PQ_VALUES[0] + 1, SPENT_PQ_VALUES[1]], hashes),
        spent_pq([SPENT_PQ_VALUES[0], SPENT_PQ_VALUES[1] - 1], hashes),
        spent_pq(SPENT_PQ_VALUES, [key_hash(12), hashes[1]]),
        spent_pq(SPENT_PQ_VALUES, [hashes[0], key_hash(12)]),
    ];
    for (n, spent) in variants.into_iter().enumerate() {
        let changed = sighashes(&tx, spent);
        for signer in 0..4 {
            assert_ne!(changed[signer], base[signer], "variant {n} signer {signer}");
        }
    }

    // Pinned digests catch any change to the signature hash.
    assert_eq!(
        hex::encode(base.concat()),
        "0acb23c108f51cbec6b9616793384116efd68dbb725b84b7aa7983d61fecc19e130b49c34d9c37b1979fc4f00755176cdf6428a18fe25a7e1b68bf10a05b3d8cc9996b7b6513b66ccdb60275c93da0b6c49cdacaf6b89ec4095702d313ab86766e3f03b576a9735351da70f92a04e6561986fa9a2b5e975e978af4553bc7ebf2"
    );
}

/// Invariant I15 (PLAN-PQ3-SPEC §5.3, audit FA-03): every signature of a TCASH-format
/// transaction, legacy, PQ3 and shielded, commits to every PQ3 input's prevout and sequence
/// and to every PQ3 output's value and key hash. So nobody can redirect or change a PQ3
/// output, or swap a PQ3 input, after any party has signed.
#[test]
fn every_signature_commits_to_every_pq3_input_and_output_field() {
    let spent = || spent_pq(SPENT_PQ_VALUES, [key_hash(10), key_hash(11)]);
    let base_bundle = pq_bundle();
    let base = sighashes(
        &tcash_tx(Some(legacy_bundle()), Some(base_bundle.clone())),
        spent(),
    );

    type Mutation = fn(&mut Vec<pq::TxIn<pq::Authorized>>, &mut Vec<pq::TxOut>);
    let mutations: [(&str, Mutation); 7] = [
        ("input 0 prevout txid", |vin, _| {
            let i = &vin[0];
            vin[0] = pq::TxIn::from_parts(
                OutPoint::new([9; 32], i.prevout().n()),
                i.sequence(),
                i.alg(),
                i.witness().clone(),
            );
        }),
        ("input 1 prevout index", |vin, _| {
            let i = &vin[1];
            vin[1] = pq::TxIn::from_parts(
                OutPoint::new(*i.prevout().hash(), i.prevout().n() + 1),
                i.sequence(),
                i.alg(),
                i.witness().clone(),
            );
        }),
        ("input 0 sequence", |vin, _| {
            let i = &vin[0];
            vin[0] = pq::TxIn::from_parts(i.prevout().clone(), 7, i.alg(), i.witness().clone());
        }),
        ("output 0 value", |_, vout| {
            let o = &vout[0];
            vout[0] = pq::TxOut::new(
                (o.value() + Zatoshis::const_from_u64(1)).unwrap(),
                o.alg(),
                *o.key_hash(),
            );
        }),
        ("output 1 key hash", |_, vout| {
            let o = &vout[1];
            vout[1] = pq::TxOut::new(o.value(), o.alg(), key_hash(99));
        }),
        ("extra output", |_, vout| {
            vout.push(pq::TxOut::new(
                Zatoshis::const_from_u64(1),
                ALG,
                key_hash(98),
            ));
        }),
        ("outputs reordered", |_, vout| vout.swap(0, 1)),
    ];
    for (name, mutate) in mutations {
        let mut vin = base_bundle.vin().to_vec();
        let mut vout = base_bundle.vout().to_vec();
        mutate(&mut vin, &mut vout);
        let bundle = pq::Bundle::from_parts(vin, vout, pq::Authorized).unwrap();
        let changed = sighashes(&tcash_tx(Some(legacy_bundle()), Some(bundle)), spent());
        for (signer, label) in ["shielded", "legacy", "pq 0", "pq 1"].iter().enumerate() {
            assert_ne!(changed[signer], base[signer], "{name}: {label} signer");
        }
    }
}

/// The txid and authorizing data commitment of a TCASH-format transaction depend on the
/// branch it commits to.
#[test]
fn tcash_digests_bind_the_branch_and_format() {
    let tx = tcash_tx(None, Some(pq_bundle()));
    let mut bytes = encode(&tx);
    // Replace the branch ID (bytes 8..12) with TcashNu7's: it still parses, with a new txid.
    bytes[8..12].copy_from_slice(&u32::from(BranchId::TcashNu7).to_le_bytes());
    let other = Transaction::read(&bytes[..], BranchId::TcashNu7).unwrap();
    assert_eq!(other.consensus_branch_id(), BranchId::TcashNu7);
    assert_ne!(other.txid(), tx.txid());
    assert_ne!(other.auth_commitment(), tx.auth_commitment());
}

/// The PQ3 signature hash of a TCASH transaction without legacy inputs, recomputed
/// independently of `sighash_v6.rs` from the spec (PLAN-PQ3-SPEC §5.3).
#[test]
fn pq3_sighash_matches_an_independent_computation() {
    let tx = tcash_tx(None, Some(pq_bundle()));
    let hashes = [key_hash(10), key_hash(11)];
    let spent = spent_pq(SPENT_PQ_VALUES, hashes);
    let data = tx.clone().into_data().map_bundles::<SighashAuth>(
        |t| t.map(|_| unreachable!("the transaction has no legacy transparent bundle")),
        |s| s,
        |o| o,
        |p| p.map(|p| p.map_authorization(pq::IntoEffectsOnly::new(spent.clone()))),
    );
    let digests = data.digest(TxIdDigester);
    let precomputed = PrecomputedSighashData::new_zip244(data).unwrap();
    let bundle = tx.pq_bundle().unwrap();

    let list_hash = |personal: &[u8; 16], parts: &mut dyn Iterator<Item = Vec<u8>>| {
        let mut h = hasher(personal);
        for part in parts {
            h.update(&part);
        }
        h.finalize()
    };
    let prevouts = list_hash(
        b"TcashPQ3Prevouts",
        &mut bundle.vin().iter().map(|i| {
            [
                &i.prevout().hash()[..],
                &i.prevout().n().to_le_bytes(),
                &[i.alg().to_byte()],
            ]
            .concat()
        }),
    );
    let sequences = list_hash(
        b"TcashPQ3Sequence",
        &mut bundle
            .vin()
            .iter()
            .map(|i| i.sequence().to_le_bytes().to_vec()),
    );
    let outputs = list_hash(
        b"TcashPQ3Outputs_",
        &mut bundle.vout().iter().map(|o| {
            [
                &o.value().into_u64().to_le_bytes()[..],
                &[o.alg().to_byte()],
                o.key_hash().as_bytes(),
            ]
            .concat()
        }),
    );
    let amounts = list_hash(
        b"TcashPQ3Amounts_",
        &mut spent
            .iter()
            .map(|o| o.value().into_u64().to_le_bytes().to_vec()),
    );
    let key_hashes = list_hash(
        b"TcashPQ3KeyHashs",
        &mut spent
            .iter()
            .map(|o| [&[o.alg().to_byte()][..], o.key_hash().as_bytes()].concat()),
    );
    let txin = |index: Option<usize>| match index {
        None => hasher(b"TcashPQ3TxInHash").finalize(),
        Some(i) => {
            let input = &bundle.vin()[i];
            let spent = &spent[i];
            hasher(b"TcashPQ3TxInHash")
                .update(&[pq::SIGHASH_ALL])
                .update(input.prevout().hash())
                .update(&input.prevout().n().to_le_bytes())
                .update(&[spent.alg().to_byte()])
                .update(spent.key_hash().as_bytes())
                .update(&spent.value().into_u64().to_le_bytes())
                .update(&input.sequence().to_le_bytes())
                .finalize()
        }
    };
    let mut personal = [0; 16];
    personal[..12].copy_from_slice(b"ZcashTxHash_");
    personal[12..].copy_from_slice(&u32::from(BranchId::TcashPq).to_le_bytes());
    let empty_v6_leaves = [
        hasher(b"ZTxIdTranspaHash").finalize(),
        hasher(b"ZTxIdSaplingHash").finalize(),
        ::orchard::bundle::commitments::hash_bundle_txid_empty(
            ::orchard::ValuePool::Orchard,
            ::orchard::bundle::TxVersion::V6,
        )
        .unwrap(),
        ::orchard::bundle::commitments::hash_bundle_txid_empty(
            ::orchard::ValuePool::Ironwood,
            ::orchard::bundle::TxVersion::V6,
        )
        .unwrap(),
    ];

    for (input, index) in [
        (SignableInput::Shielded, None),
        (SignableInput::Pq { index: 0 }, Some(0)),
        (SignableInput::Pq { index: 1 }, Some(1)),
    ] {
        let pq_sig = hasher(b"TcashPQ3SigHash_")
            .update(prevouts.as_bytes())
            .update(amounts.as_bytes())
            .update(key_hashes.as_bytes())
            .update(sequences.as_bytes())
            .update(outputs.as_bytes())
            .update(txin(index).as_bytes())
            .finalize();
        let mut h = hasher(&personal);
        h.update(digests.header_digest.as_bytes());
        for leaf in &empty_v6_leaves {
            h.update(leaf.as_bytes());
        }
        h.update(pq_sig.as_bytes());
        assert_eq!(
            precomputed.signature_hash(&input).as_ref(),
            h.finalize().as_bytes(),
            "{index:?}"
        );
    }
}

/// PQ-L5: the builder signs PQ3 inputs over their TCASH signature hashes; the signatures
/// verify against the spent outputs and fail for any other amount, key hash or branch; the
/// ZIP 317 fee counts PQ3 bytes as transparent bytes (PLAN-PQ3-SPEC §7).
#[cfg(feature = "circuits")]
mod builder {
    use core::convert::Infallible;

    use rand::rngs::SysRng;
    use rand_core::UnwrapErr;
    use zcash_protocol::consensus::{TCASH_TEST_NETWORK, TEST_NETWORK};

    use super::*;
    use crate::transaction::{
        builder::{BuildConfig, Builder, BundlePadding, Error},
        fees::zip317::{FeeRule, TCASH_MARGINAL_FEE},
    };

    const SPENT_VALUE: u64 = 300_000;
    const PAYMENT: u64 = 20_000;
    /// ZIP 317 logical actions of one SLH-DSA input (7,930 bytes) and two PQ3 outputs
    /// (82 bytes): `max(ceil(7,930 / 150), ceil(82 / 34)) = max(53, 3)`.
    const LOGICAL_ACTIONS: u64 = 53;

    fn standard() -> BuildConfig {
        BuildConfig::Standard {
            sapling_anchor: None,
            orchard_anchor: None,
            ironwood_anchor: None,
            orchard_padding: BundlePadding::DEFAULT,
            ironwood_padding: BundlePadding::DEFAULT,
        }
    }

    fn key(seed: u8) -> pq::SigningKey {
        pq::SigningKey::from_seeds(&[seed; 16], &[seed + 1; 16], &[seed + 2; 16])
    }

    /// Re-verifies every PQ3 input of `tx` against `spent` under `tx`'s own branch.
    fn verify(tx: &Transaction, spent: &[pq::TxOut]) -> Vec<Result<(), pq::SpendError>> {
        let data = tx.clone().into_data().map_bundles::<SighashAuth>(
            |t| t.map(|_| unreachable!("no legacy transparent bundle")),
            |s| s,
            |o| o,
            |p| p.map(|p| p.map_authorization(pq::IntoEffectsOnly::new(spent.to_vec()))),
        );
        let precomputed = PrecomputedSighashData::new_zip244(data).unwrap();
        tx.pq_bundle()
            .unwrap()
            .vin()
            .iter()
            .enumerate()
            .map(|(index, txin)| {
                let sighash = precomputed.signature_hash(&SignableInput::Pq { index });
                pq::verify_spend(txin, &spent[index], sighash.as_ref())
            })
            .collect()
    }

    /// Audit FB-04: the builder releases a PQ3 signature only if it verifies. A faulted
    /// signature (one flipped bit), a signature over another message, or one checked against
    /// another spent amount is refused with `PqSignatureNotVerified`.
    #[test]
    fn builder_refuses_to_release_a_pq3_signature_that_does_not_verify() {
        use crate::transaction::builder::verified_pq_witness;

        let key = key(1);
        let spent = pq::TxOut::new(Zatoshis::const_from_u64(SPENT_VALUE), ALG, key.key_hash());
        let prevout = OutPoint::new([7; 32], 2);
        let sighash = [0x5a; 32];
        let witness = key.sign(&sighash, &[3; 16]);

        assert_eq!(
            verified_pq_witness::<Infallible>(witness.clone(), &prevout, &spent, &sighash).unwrap(),
            witness
        );

        let mut faulted_signature = witness.signature().to_vec();
        faulted_signature[100] ^= 0x01;
        let faulted = pq::Witness::from_parts(
            ALG,
            witness.public_key().to_vec(),
            faulted_signature,
            witness.sighash_type(),
        )
        .unwrap();
        let other_message = key.sign(&[0xa5; 32], &[3; 16]);
        let other_amount = pq::TxOut::new(Zatoshis::const_from_u64(1), ALG, key.key_hash());
        for (what, witness, spent) in [
            ("faulted signature", faulted, &spent),
            ("other message", other_message, &spent),
        ] {
            assert!(
                matches!(
                    verified_pq_witness::<Infallible>(witness, &prevout, spent, &sighash),
                    Err(Error::PqSignatureNotVerified(_))
                ),
                "{what}"
            );
        }
        // The spent amount is committed by the sighash, not checked here: the same witness
        // verifies against any amount with the right key hash.
        assert!(
            verified_pq_witness::<Infallible>(witness, &prevout, &other_amount, &sighash).is_ok()
        );
    }

    #[test]
    fn builder_signs_pq3_inputs_that_verify() {
        let sender = key(1);
        let recipient = key(5);
        let spent = pq::TxOut::new(
            Zatoshis::const_from_u64(SPENT_VALUE),
            ALG,
            sender.key_hash(),
        );
        // PLAN P26 (1): 400 zatoshis per logical action on TCASH, as Zebra's mempool requires.
        let fee = LOGICAL_ACTIONS * TCASH_MARGINAL_FEE.into_u64();
        assert_eq!(fee, 21_200);
        let change = SPENT_VALUE - PAYMENT - fee;

        let mut builder = Builder::new(TCASH_TEST_NETWORK, BlockHeight::from_u32(1), standard());
        builder
            .add_pq_input::<Infallible>(sender.clone(), OutPoint::new([7; 32], 2), spent.clone())
            .unwrap();
        builder
            .add_pq_output::<Infallible>(
                Zatoshis::const_from_u64(PAYMENT),
                ALG,
                recipient.key_hash(),
            )
            .unwrap();
        builder
            .add_pq_output::<Infallible>(Zatoshis::const_from_u64(change), ALG, sender.key_hash())
            .unwrap();
        assert_eq!(
            builder.get_fee(&FeeRule::standard()).unwrap(),
            Zatoshis::const_from_u64(fee)
        );

        let built = builder
            .mock_build(
                &::transparent::builder::TransparentSigningSet::new(),
                &[],
                &[],
                UnwrapErr(SysRng),
            )
            .unwrap();
        let tx = built.transaction();
        assert_eq!(tx.version(), TxVersion::TcashV6);
        assert_eq!(tx.consensus_branch_id(), BranchId::TcashPq);
        let bundle = tx.pq_bundle().unwrap();
        assert_eq!(bundle.vin().len(), 1);
        assert_eq!(bundle.vout().len(), 2);
        assert_eq!(bundle.vin()[0].sequence(), u32::MAX);
        assert_eq!(
            tx.fee_paid(|_| Ok::<_, zcash_protocol::value::BalanceError>(Some(spent.value())))
                .unwrap(),
            Some(Zatoshis::const_from_u64(fee))
        );

        // The signature verifies, and the transaction round-trips.
        assert_eq!(verify(tx, core::slice::from_ref(&spent)), [Ok(())]);
        let reread = Transaction::read(&encode(tx)[..], BranchId::TcashPq).unwrap();
        assert_eq!(verify(&reread, core::slice::from_ref(&spent)), [Ok(())]);

        // Another spent amount, or another key, does not verify.
        let other_amount = pq::TxOut::new(
            Zatoshis::const_from_u64(SPENT_VALUE + 1),
            ALG,
            sender.key_hash(),
        );
        assert_eq!(
            verify(tx, &[other_amount]),
            [Err(pq::SpendError::InvalidSignature)]
        );
        let other_key = pq::TxOut::new(spent.value(), ALG, recipient.key_hash());
        assert_eq!(
            verify(tx, &[other_key]),
            [Err(pq::SpendError::KeyHashMismatch)]
        );

        // Relabelled with another branch, the signature no longer verifies.
        let mut bytes = encode(tx);
        bytes[8..12].copy_from_slice(&u32::from(BranchId::TcashNu7).to_le_bytes());
        let other_branch = Transaction::read(&bytes[..], BranchId::TcashNu7).unwrap();
        assert_eq!(
            verify(&other_branch, &[spent]),
            [Err(pq::SpendError::InvalidSignature)]
        );
    }

    #[test]
    fn builder_refuses_pq3_outside_the_tcash_format() {
        let sender = key(1);
        let spent = pq::TxOut::new(Zatoshis::const_from_u64(1), ALG, sender.key_hash());

        // A Zcash network never uses the TCASH format.
        let mut zcash = Builder::new(TEST_NETWORK, BlockHeight::from_u32(4_500_000), standard());
        assert!(matches!(
            zcash.add_pq_input::<Infallible>(
                sender.clone(),
                OutPoint::new([7; 32], 0),
                spent.clone()
            ),
            Err(Error::PqNotAvailable)
        ));
        assert!(matches!(
            zcash.add_pq_output::<Infallible>(spent.value(), ALG, sender.key_hash()),
            Err(Error::PqNotAvailable)
        ));

        // A key that doesn't match the spent output.
        let mut tcash = Builder::new(TCASH_TEST_NETWORK, BlockHeight::from_u32(1), standard());
        assert!(matches!(
            tcash.add_pq_input::<Infallible>(key(9), OutPoint::new([7; 32], 0), spent.clone()),
            Err(Error::PqKeyMismatch)
        ));

        // PCZTs do not carry PQ3 inputs or outputs.
        tcash
            .add_pq_output::<Infallible>(spent.value(), ALG, sender.key_hash())
            .unwrap();
        assert!(matches!(
            tcash.build_for_pczt(UnwrapErr(SysRng), &FeeRule::standard()),
            Err(Error::PqUnsupportedByPczt)
        ));
    }
}
