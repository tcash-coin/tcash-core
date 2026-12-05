//! TCASH PQ2 (quantum recoverability) pinning tests.
//!
//! TCASH's only live shielded pool is Ironwood, whose notes use the [ZIP 2005] V3 note
//! plaintext: `rcm` is derived from `rseed` and the note's own fields, so the note
//! commitment is binding under a post-quantum adversary and the note can be recovered
//! with a post-quantum proof after an elliptic-curve break. These tests pin that every
//! note a TCASH transaction creates or spends is a V3 note, and that a scanner never
//! accepts a non-V3 note in the Ironwood pool.
//!
//! [ZIP 2005]: https://zips.z.cash/zip-2005

use alloc::{vec, vec::Vec};

use orchard::{
    Address, Anchor, Note,
    bundle::BundleVersion,
    keys::{FullViewingKey, OutgoingViewingKey, PreparedIncomingViewingKey, Scope, SpendingKey},
    note::{ExtractedNoteCommitment, NoteVersion, RandomSeed, Rho},
    note_encryption::{
        COMPACT_NOTE_SIZE, CompactAction, CompactNoteCiphertextBytes, IronwoodDomain,
        IronwoodNoteEncryption, NoteBytesData, NoteCiphertextBytes, OrchardDomain,
        OrchardNoteEncryption,
    },
    tree::{MerkleHashOrchard, MerklePath},
    value::{NoteValue, ValueCommitTrapdoor, ValueCommitment},
};
use rand::rngs::SysRng;
use rand_core::UnwrapErr;
use zcash_note_encryption::{
    Domain, EphemeralKeyBytes, OUT_CIPHERTEXT_SIZE, ShieldedOutput, batch,
    try_compact_note_decryption, try_note_decryption, try_output_recovery_with_ovk,
};
use zcash_protocol::{
    consensus::{
        BlockHeight, BranchId, NetworkUpgrade, Parameters, TCASH_MAIN_NETWORK, TCASH_TEST_NETWORK,
    },
    memo::MemoBytes,
    value::Zatoshis,
};

use super::builder::{BuildConfig, Builder, BundlePadding};
use crate::transaction::fees::zip317::{FeeRule, TCASH_MARGINAL_FEE};

#[cfg(feature = "transparent-inputs")]
use {
    ::transparent::{
        address::TransparentAddress,
        bundle::{OutPoint, TxOut},
        keys::{AccountPrivKey, NonHardenedChildIndex},
    },
    zip32::AccountId,
};

/// The value of the Ironwood note spent by the shielded test transaction.
const SPENT_VALUE: Zatoshis = Zatoshis::const_from_u64(100_000);
/// The value paid to the external recipient.
const PAYMENT_VALUE: Zatoshis = Zatoshis::const_from_u64(50_000);
/// The number of logical actions ZIP 317 charges for two Ironwood actions (the grace window).
const TWO_LOGICAL_ACTIONS: u64 = 2;
/// The value of the transparent coin in the transparent-to-Ironwood test transaction.
#[cfg(feature = "transparent-inputs")]
const TRANSPARENT_COIN_VALUE: Zatoshis = Zatoshis::const_from_u64(100_000);
/// The number of logical actions ZIP 317 charges for one transparent input and two Ironwood
/// actions.
#[cfg(feature = "transparent-inputs")]
const ONE_INPUT_TWO_ACTION_LOGICAL_ACTIONS: u64 = 3;

/// The ZIP 317 fee for `logical_actions` logical actions on TCASH (PLAN P26 (1)).
fn zip317_fee(logical_actions: u64) -> Zatoshis {
    Zatoshis::const_from_u64(logical_actions * TCASH_MARGINAL_FEE.into_u64())
}

/// TCASH heights sampled by these tests: the first block, the first halving, and far in
/// the future.
const TCASH_HEIGHTS: [u32; 4] = [1, 2, 5_040_000, u32::MAX / 2];

fn key(seed: u8) -> (SpendingKey, FullViewingKey) {
    let sk = SpendingKey::from_bytes([seed; 32]).expect("these test seeds give valid keys");
    let fvk = FullViewingKey::from(&sk);
    (sk, fvk)
}

/// A note with the given fields, using the first valid `rseed` of the form `[b; 32]`.
fn note_with_version(recipient: Address, value: u64, rho: Rho, version: NoteVersion) -> Note {
    let rseed = (0u8..=255)
        .find_map(|b| RandomSeed::from_bytes([b; 32], &rho).into_option())
        .expect("at least one test rseed is valid");
    Note::from_parts(recipient, NoteValue::from_raw(value), rho, rseed, version)
        .expect("the test note has a valid commitment")
}

fn cmx(note: &Note) -> ExtractedNoteCommitment {
    note.commitment().into()
}

/// Checks every action of a TCASH Ironwood PCZT bundle: the bundle is Ironwood V3, and
/// every spent and created note, including dummies and padding, is a V3 note whose
/// nullifier or commitment does not match the V2 note with the same fields.
fn assert_every_note_is_v3(bundle: &orchard::pczt::Bundle) {
    assert_eq!(*bundle.bundle_version(), BundleVersion::ironwood_v3());
    assert_eq!(bundle.bundle_version().note_version(), NoteVersion::V3);

    for (i, action) in bundle.actions().iter().enumerate() {
        let spend = action.spend();
        assert_eq!(*spend.note_version(), NoteVersion::V3, "spend {i}");
        let spent = |version| {
            Note::from_parts(
                spend
                    .recipient()
                    .expect("the builder records the spent note"),
                spend.value().expect("the builder records the spent note"),
                spend.rho().expect("the builder records the spent note"),
                spend.rseed().expect("the builder records the spent note"),
                version,
            )
            .unwrap()
        };
        let fvk = spend.fvk().as_ref().expect("the builder records the key");
        assert_eq!(
            spent(NoteVersion::V3).nullifier(fvk),
            *spend.nullifier(),
            "spend {i}"
        );
        assert_ne!(
            spent(NoteVersion::V2).nullifier(fvk),
            *spend.nullifier(),
            "spend {i}"
        );

        let output = action.output();
        assert_eq!(*output.note_version(), NoteVersion::V3, "output {i}");
        let rho = Rho::from_bytes(&spend.nullifier().to_bytes()).unwrap();
        let created = |version| {
            Note::from_parts(
                output
                    .recipient()
                    .expect("the builder records the created note"),
                output
                    .value()
                    .expect("the builder records the created note"),
                rho,
                output
                    .rseed()
                    .expect("the builder records the created note"),
                version,
            )
            .unwrap()
        };
        assert_eq!(cmx(&created(NoteVersion::V3)), *output.cmx(), "output {i}");
        assert_ne!(cmx(&created(NoteVersion::V2)), *output.cmx(), "output {i}");
    }
}

/// Trial-decrypts every action of `bundle` with `fvk`'s incoming viewing key for `scope`,
/// in the Ironwood domain and in the Orchard (V2) domain, and returns the values received.
fn received_values(bundle: &orchard::pczt::Bundle, fvk: &FullViewingKey, scope: Scope) -> Vec<u64> {
    let ivk = PreparedIncomingViewingKey::new(&fvk.to_ivk(scope));
    let mut values = vec![];
    for action in bundle.actions() {
        let ironwood = action
            .decrypt_output_with_ivk(&ivk, BundleVersion::ironwood_v3())
            .expect("Ironwood V3 has a note encryption domain");
        let as_orchard = action
            .decrypt_output_with_ivk(&ivk, BundleVersion::orchard_v3())
            .expect("Orchard V3 has a note encryption domain");
        assert!(
            as_orchard.is_none(),
            "an Ironwood note must not decrypt as an Orchard (V2) note"
        );
        if let Some((note, _, _)) = ironwood {
            assert_eq!(note.version(), NoteVersion::V3);
            values.push(note.value().inner());
        }
    }
    values.sort_unstable();
    values
}

/// Every TCASH network selects Ironwood under TCASH's branch ID from height 1, for both
/// ordinary and coinbase transactions, and never offers the Orchard pool: so every
/// shielded note a TCASH transaction can create is an Ironwood (V3) note.
#[test]
fn tcash_builders_offer_only_the_ironwood_pool() {
    fn check<P: Parameters + Clone>(params: P) {
        for height in TCASH_HEIGHTS.map(BlockHeight::from_u32) {
            assert_eq!(
                BranchId::for_height(&params, height),
                BranchId::TcashPq,
                "{height}"
            );
            assert!(params.is_nu_active(NetworkUpgrade::Nu6_3, height));
            assert_eq!(
                BranchId::TcashPq.orchard_protocol_revision(),
                Some(zcash_protocol::consensus::OrchardProtocolRevision::V3)
            );

            let recipient = key(3).1.address_at(0u32, Scope::External);
            let value = Zatoshis::const_from_u64(10_000);
            for config in [
                BuildConfig::Standard {
                    sapling_anchor: None,
                    orchard_anchor: Some(Anchor::empty_tree()),
                    ironwood_anchor: Some(Anchor::empty_tree()),
                    orchard_padding: BundlePadding::DEFAULT,
                    ironwood_padding: BundlePadding::DEFAULT,
                },
                BuildConfig::Coinbase { miner_data: None },
            ] {
                let mut builder = Builder::new(params.clone(), height, config);
                assert!(
                    builder
                        .add_orchard_output::<core::convert::Infallible>(
                            None,
                            recipient,
                            value,
                            MemoBytes::empty(),
                        )
                        .is_err(),
                    "{height}: the Orchard pool is closed to new notes"
                );
                builder
                    .add_ironwood_output::<core::convert::Infallible>(
                        None,
                        recipient,
                        value,
                        MemoBytes::empty(),
                    )
                    .expect("Ironwood is available on TCASH from height 1");
            }
        }
    }
    check(TCASH_MAIN_NETWORK);
    check(TCASH_TEST_NETWORK);
}

/// A shielded TCASH transaction (an Ironwood spend, a payment and a change output) creates
/// and spends only V3 notes. The recipient and the sender's change key receive their notes
/// in the Ironwood domain, and no output decrypts in the Orchard (V2) domain.
#[test]
fn tcash_shielded_transaction_notes_are_v3() {
    let (_, sender) = key(7);
    let (_, recipient) = key(9);
    let spent = note_with_version(
        sender.address_at(0u32, Scope::External),
        SPENT_VALUE.into_u64(),
        Rho::from_bytes(&[1; 32]).unwrap(),
        NoteVersion::V3,
    );
    let empty = MerkleHashOrchard::from_bytes(&[0; 32]).unwrap();
    let merkle_path = MerklePath::from_parts(0, [empty; 32]);
    let anchor = merkle_path.root(cmx(&spent));

    let change = SPENT_VALUE - PAYMENT_VALUE - zip317_fee(TWO_LOGICAL_ACTIONS);
    let change = change.expect("the spent note covers the payment and the fee");

    for params_height in TCASH_HEIGHTS.map(BlockHeight::from_u32) {
        let mut builder = Builder::new(
            TCASH_TEST_NETWORK,
            params_height,
            BuildConfig::Standard {
                sapling_anchor: None,
                orchard_anchor: None,
                ironwood_anchor: Some(anchor),
                orchard_padding: BundlePadding::DEFAULT,
                ironwood_padding: BundlePadding::DEFAULT,
            },
        );
        builder
            .add_ironwood_spend::<FeeRule>(sender.clone(), spent, merkle_path.clone())
            .unwrap();
        builder
            .add_ironwood_output::<FeeRule>(
                Some(sender.to_ovk(Scope::External)),
                recipient.address_at(0u32, Scope::External),
                PAYMENT_VALUE,
                MemoBytes::empty(),
            )
            .unwrap();
        builder
            .add_ironwood_output::<FeeRule>(
                Some(sender.to_ovk(Scope::Internal)),
                sender.address_at(0u32, Scope::Internal),
                change,
                MemoBytes::empty(),
            )
            .unwrap();

        let res = builder
            .build_for_pczt(UnwrapErr(SysRng), &FeeRule::standard())
            .unwrap();
        assert_eq!(res.pczt_parts.consensus_branch_id, BranchId::TcashPq);
        assert!(res.pczt_parts.orchard.is_none());
        let bundle = res
            .pczt_parts
            .ironwood
            .expect("the transaction uses Ironwood");
        assert_every_note_is_v3(&bundle);

        assert_eq!(
            received_values(&bundle, &recipient, Scope::External),
            vec![PAYMENT_VALUE.into_u64()]
        );
        assert_eq!(
            received_values(&bundle, &sender, Scope::Internal),
            vec![change.into_u64()]
        );
    }
}

/// Shielding transparent value on TCASH pads the Ironwood bundle with a dummy spend and a
/// dummy output; every one of those notes is a V3 note too.
#[cfg(feature = "transparent-inputs")]
#[test]
fn tcash_shielding_transaction_and_its_padding_are_v3() {
    let (_, recipient) = key(11);
    let mut builder = Builder::new(
        TCASH_TEST_NETWORK,
        BlockHeight::from_u32(1),
        BuildConfig::Standard {
            sapling_anchor: None,
            orchard_anchor: None,
            ironwood_anchor: Some(Anchor::empty_tree()),
            orchard_padding: BundlePadding::DEFAULT,
            ironwood_padding: BundlePadding::DEFAULT,
        },
    );

    let mut signing_set = ::transparent::builder::TransparentSigningSet::new();
    let tsk = AccountPrivKey::from_seed(&TCASH_TEST_NETWORK, &[0u8; 32], AccountId::ZERO).unwrap();
    let pubkey = signing_set.add_key(
        tsk.derive_external_secret_key(NonHardenedChildIndex::ZERO)
            .unwrap(),
    );
    let coin = TxOut::new(
        TRANSPARENT_COIN_VALUE,
        TransparentAddress::from_pubkey(&pubkey).script().into(),
    );
    builder
        .add_transparent_p2pkh_input(pubkey, OutPoint::fake(), coin)
        .unwrap();
    let shielded = (TRANSPARENT_COIN_VALUE - zip317_fee(ONE_INPUT_TWO_ACTION_LOGICAL_ACTIONS))
        .expect("the coin covers the fee");
    builder
        .add_ironwood_output::<FeeRule>(
            None,
            recipient.address_at(0u32, Scope::External),
            shielded,
            MemoBytes::empty(),
        )
        .unwrap();

    let res = builder
        .build_for_pczt(UnwrapErr(SysRng), &FeeRule::standard())
        .unwrap();
    let bundle = res
        .pczt_parts
        .ironwood
        .expect("the transaction uses Ironwood");
    assert_eq!(
        bundle.actions().len(),
        2,
        "one real output, padded to two actions"
    );
    assert_every_note_is_v3(&bundle);
    assert_eq!(
        received_values(&bundle, &recipient, Scope::External),
        vec![shielded.into_u64()]
    );
}

/// A received output, as a scanner sees it in a full transaction.
struct ReceivedOutput {
    epk: EphemeralKeyBytes,
    cmx: ExtractedNoteCommitment,
    enc_ciphertext: NoteCiphertextBytes,
    cv_net: ValueCommitment,
    out_ciphertext: [u8; OUT_CIPHERTEXT_SIZE],
}

impl<D> ShieldedOutput<D> for ReceivedOutput
where
    D: Domain<
            ExtractedCommitment = ExtractedNoteCommitment,
            ExtractedCommitmentBytes = [u8; 32],
            NoteCiphertextBytes = NoteCiphertextBytes,
            CompactNoteCiphertextBytes = CompactNoteCiphertextBytes,
        >,
{
    fn ephemeral_key(&self) -> EphemeralKeyBytes {
        self.epk.clone()
    }

    fn cmstar(&self) -> &ExtractedNoteCommitment {
        &self.cmx
    }

    fn enc_ciphertext(&self) -> Option<&NoteCiphertextBytes> {
        Some(&self.enc_ciphertext)
    }

    fn enc_ciphertext_compact(&self) -> CompactNoteCiphertextBytes {
        let mut compact = [0; COMPACT_NOTE_SIZE];
        compact.copy_from_slice(&self.enc_ciphertext.as_ref()[..COMPACT_NOTE_SIZE]);
        NoteBytesData(compact)
    }
}

impl ReceivedOutput {
    fn compact(&self, rho: Rho) -> CompactAction {
        let mut compact = [0; COMPACT_NOTE_SIZE];
        compact.copy_from_slice(&self.enc_ciphertext.as_ref()[..COMPACT_NOTE_SIZE]);
        CompactAction::from_parts(
            orchard::note::Nullifier::from_bytes(&rho.to_bytes()).unwrap(),
            self.cmx,
            self.epk.clone(),
            compact,
        )
    }
}

/// Encrypts `note` as `version`'s domain does, and pairs the ciphertext with `cmx`.
///
/// The outgoing ciphertext is made with the all-zero outgoing viewing key, as ZIP 213
/// requires of shielded coinbase outputs.
fn received(note: Note, cmx: ExtractedNoteCommitment) -> ReceivedOutput {
    let memo = [0; 512];
    let ovk = Some(OutgoingViewingKey::from([0; 32]));
    let rcv = ValueCommitTrapdoor::from_bytes([1; 32]).unwrap();
    let cv_net = ValueCommitment::derive(note.value() - NoteValue::ZERO, rcv);
    let mut rng = UnwrapErr(SysRng);
    let (epk, enc_ciphertext, out_ciphertext) = match note.version() {
        NoteVersion::V2 => {
            let enc = OrchardNoteEncryption::new(ovk, note, memo);
            (
                OrchardDomain::epk_bytes(enc.epk()),
                enc.encrypt_note_plaintext(),
                enc.encrypt_outgoing_plaintext(&cv_net, &cmx, &mut rng),
            )
        }
        NoteVersion::V3 => {
            let enc = IronwoodNoteEncryption::new(ovk, note, memo);
            (
                IronwoodDomain::epk_bytes(enc.epk()),
                enc.encrypt_note_plaintext(),
                enc.encrypt_outgoing_plaintext(&cv_net, &cmx, &mut rng),
            )
        }
    };
    ReceivedOutput {
        epk,
        cmx,
        enc_ciphertext,
        cv_net,
        out_ciphertext,
    }
}

/// What an Ironwood scanner (full, compact and batched trial decryption) accepts. Also checks
/// that the coinbase rule's recovery with the all-zero outgoing viewing key (Zebra's
/// `decrypts_successfully`, in the Ironwood domain) agrees.
fn ironwood_scanner_accepts(
    output: &ReceivedOutput,
    rho: Rho,
    ivk: &PreparedIncomingViewingKey,
) -> bool {
    let domain = IronwoodDomain::for_compact_action(&output.compact(rho));
    let full = try_note_decryption(&domain, ivk, output);
    let compact = try_compact_note_decryption(&domain, ivk, &output.compact(rho));
    let batched = batch::try_note_decryption(
        core::slice::from_ref(ivk),
        &[(
            IronwoodDomain::for_compact_action(&output.compact(rho)),
            output,
        )],
    );
    let batched_compact = batch::try_compact_note_decryption(
        core::slice::from_ref(ivk),
        &[(
            IronwoodDomain::for_compact_action(&output.compact(rho)),
            output.compact(rho),
        )],
    );
    let recovered = try_output_recovery_with_ovk(
        &domain,
        &OutgoingViewingKey::from([0; 32]),
        output,
        &output.cv_net,
        &output.out_ciphertext,
    );
    // All five paths must agree.
    let accepted = full.is_some();
    assert_eq!(recovered.is_some(), accepted);
    assert_eq!(compact.is_some(), accepted);
    assert_eq!(batched[0].is_some(), accepted);
    assert_eq!(batched_compact[0].is_some(), accepted);
    if let Some((note, _, _)) = full {
        assert_eq!(note.version(), NoteVersion::V3);
    }
    accepted
}

/// An Ironwood scanner receives a note only if it is a V3 note with the V3 (ZIP 2005)
/// `rcm`. A V2 note sent to the same address (lead byte `0x02`) and a note whose plaintext
/// says V3 but whose on-chain commitment uses the V2 `rcm` are both ignored, by full,
/// compact and batched trial decryption alike.
#[test]
fn tcash_ironwood_scanning_rejects_non_v3_notes() {
    let (_, fvk) = key(13);
    let ivk = PreparedIncomingViewingKey::new(&fvk.to_ivk(Scope::External));
    let recipient = fvk.address_at(0u32, Scope::External);
    let rho = Rho::from_bytes(&[2; 32]).unwrap();
    let v3 = note_with_version(recipient, 12_345, rho, NoteVersion::V3);
    let v2 = note_with_version(recipient, 12_345, rho, NoteVersion::V2);
    assert_ne!(cmx(&v2), cmx(&v3));

    // A genuine V3 note is received.
    assert!(ironwood_scanner_accepts(&received(v3, cmx(&v3)), rho, &ivk));

    // A V2 note (ZIP 212 plaintext) is not, although Orchard's domain accepts it.
    let v2_output = received(v2, cmx(&v2));
    assert!(!ironwood_scanner_accepts(&v2_output, rho, &ivk));
    let orchard_domain = OrchardDomain::for_compact_action(&v2_output.compact(rho));
    assert!(try_note_decryption(&orchard_domain, &ivk, &v2_output).is_some());

    // A V3 plaintext committed with the V2 rcm is not.
    assert!(!ironwood_scanner_accepts(
        &received(v3, cmx(&v2)),
        rho,
        &ivk
    ));
}
