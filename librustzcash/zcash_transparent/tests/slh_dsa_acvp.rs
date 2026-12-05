//! NIST ACVP known-answer tests for SLH-DSA-SHA2-128s (FIPS 205), the TCASH PQ3 signature
//! scheme, against the pinned `slh-dsa` crate.
//!
//! The vectors in `data/slh-dsa-sha2-128s-acvp.json` are every SLH-DSA-SHA2-128s test case
//! of NIST's ACVP-Server `SLH-DSA-{keyGen,sigGen,sigVer}-FIPS205/internalProjection.json`
//! (commit `c719d09ba78c58c8a2083f0967c23fafb2e088bc`), except the HashSLH-DSA (pre-hash)
//! groups, which TCASH does not use. Both the internal interface (`slh_*_internal`) and the
//! external pure interface with a context string are covered, deterministic and hedged.
//! `pq3_interface_vectors` adds the interface PQ3 itself uses (empty context, 32-byte message),
//! which no ACVP case covers.

use serde_json::Value;
use slh_dsa::{Sha2_128s, Signature, SigningKey, VerifyingKey, signature::Keypair};

/// SLH-DSA-SHA2-128s public key length in bytes (FIPS 205 Table 2: 2n, n = 16).
const PUBLIC_KEY_LEN: usize = 32;
/// SLH-DSA-SHA2-128s signature length in bytes (FIPS 205 Table 2).
const SIGNATURE_LEN: usize = 7_856;

fn vectors() -> Value {
    serde_json::from_str(include_str!("data/slh-dsa-sha2-128s-acvp.json"))
        .expect("the vector file is valid JSON")
}

fn bytes(case: &Value, field: &str) -> Vec<u8> {
    hex::decode(case[field].as_str().expect("hex field")).expect("valid hex")
}

fn cases<'a>(vectors: &'a Value, kind: &str) -> &'a Vec<Value> {
    vectors[kind].as_array().expect("a list of test cases")
}

#[test]
fn key_generation() {
    let vectors = vectors();
    let cases = cases(&vectors, "keyGen");
    assert_eq!(cases.len(), 10);
    for case in cases {
        let sk = SigningKey::<Sha2_128s>::slh_keygen_internal(
            &bytes(case, "skSeed"),
            &bytes(case, "skPrf"),
            &bytes(case, "pkSeed"),
        );
        assert_eq!(
            sk.to_bytes().as_slice(),
            bytes(case, "sk"),
            "{}",
            case["tcId"]
        );
        let pk = sk.verifying_key().to_bytes();
        assert_eq!(pk.len(), PUBLIC_KEY_LEN);
        assert_eq!(pk.as_slice(), bytes(case, "pk"), "{}", case["tcId"]);
    }
}

#[test]
fn signature_generation() {
    let vectors = vectors();
    let cases = cases(&vectors, "sigGen");
    assert_eq!(cases.len(), 28);
    for case in cases {
        let id = format!("tg {} tc {}", case["tgId"], case["tcId"]);
        let sk = SigningKey::<Sha2_128s>::try_from(bytes(case, "sk").as_slice()).unwrap();
        assert_eq!(
            sk.verifying_key().to_bytes().as_slice(),
            bytes(case, "pk"),
            "{id}"
        );
        let message = bytes(case, "message");
        let rand = case
            .get("additionalRandomness")
            .map(|_| bytes(case, "additionalRandomness"));
        let signature = match case["interface"].as_str().unwrap() {
            "internal" => sk.slh_sign_internal(&[&message], rand.as_deref()),
            "external" => sk
                .try_sign_with_context(&message, &bytes(case, "context"), rand.as_deref())
                .unwrap(),
            other => panic!("unknown interface {other}"),
        };
        let encoded = signature.to_bytes();
        assert_eq!(encoded.len(), SIGNATURE_LEN);
        assert_eq!(encoded.as_slice(), bytes(case, "signature"), "{id}");
    }
}

#[test]
fn signature_verification() {
    let vectors = vectors();
    let cases = cases(&vectors, "sigVer");
    assert_eq!(cases.len(), 28);
    let mut accepted = 0;
    for case in cases {
        let id = format!(
            "tg {} tc {} ({})",
            case["tgId"], case["tcId"], case["reason"]
        );
        let pk = VerifyingKey::<Sha2_128s>::try_from(bytes(case, "pk").as_slice()).unwrap();
        let message = bytes(case, "message");
        let expected = case["testPassed"].as_bool().unwrap();
        // A signature of the wrong length does not decode, which is a rejection.
        let verified = Signature::<Sha2_128s>::try_from(bytes(case, "signature").as_slice())
            .is_ok_and(|signature| match case["interface"].as_str().unwrap() {
                "internal" => pk.slh_verify_internal(&[&message], &signature).is_ok(),
                "external" => pk
                    .try_verify_with_context(&message, &bytes(case, "context"), &signature)
                    .is_ok(),
                other => panic!("unknown interface {other}"),
            });
        assert_eq!(verified, expected, "{id}");
        accepted += usize::from(verified);
    }
    // Both interfaces have valid cases, so the test cannot pass by rejecting everything.
    assert_eq!(accepted, 4);
}

/// The exact interface PQ3 uses (PLAN-PQ3-SPEC §5.3; audit FA-19): pure SLH-DSA, empty context
/// string, 32-byte message (the signature hash), through `pq::SigningKey` and `pq::verify_spend`.
///
/// No ACVP case has an empty context and a 32-byte message, so these vectors are anchored to
/// the ACVP-validated pieces instead: keys come from ACVP keyGen cases (checked above), and
/// each signature must equal FIPS 205 Algorithm 22's definition, `slh_sign_internal` (checked
/// against ACVP) over `M' = 0x00 ‖ |ctx| = 0x00 ‖ M`, deterministic (`opt_rand = PK.seed`).
/// The BLAKE2b digests of the signatures are pinned, so any change of the `slh-dsa` version
/// that changes a signature fails here. This is not a differential test against an independent
/// FIPS 205 implementation; that remains a pre-Mainnet item (PINS.md).
#[test]
fn pq3_interface_vectors() {
    use zcash_protocol::value::Zatoshis;
    use zcash_transparent::{bundle::OutPoint, pq};

    let vectors = vectors();
    let keygen = cases(&vectors, "keyGen");
    let seeds = |case: &Value| -> [[u8; 16]; 3] {
        ["skSeed", "skPrf", "pkSeed"].map(|f| bytes(case, f).try_into().unwrap())
    };
    let messages: [[u8; 32]; 3] = [[0; 32], [0xff; 32], core::array::from_fn(|i| i as u8)];
    let pinned = [
        "a008f435fa9935102d92f6244f5f69544b6bd8668a2273dc0dfdadadff527481",
        "92fa342717fc9fd67f47da94e28028abde020a249ad8729115d03af4e31a7dec",
        "a0c80f72a506c24e938375ff069a6b39acaa00504add05c97b429cd93a5fac88",
    ];

    let mut digests = Vec::new();
    for (n, case) in keygen.iter().take(3).enumerate() {
        let [sk_seed, sk_prf, pk_seed] = seeds(case);
        let key = pq::SigningKey::from_seeds(&sk_seed, &sk_prf, &pk_seed);
        assert_eq!(key.public_key(), bytes(case, "pk"), "key {n}");
        let raw = SigningKey::<Sha2_128s>::slh_keygen_internal(&sk_seed, &sk_prf, &pk_seed);
        let message = messages[n];

        // Deterministic signing: `opt_rand = PK.seed` (FIPS 205 Algorithm 22).
        let witness = key.sign(&message, &pk_seed);
        assert_eq!(witness.signature().len(), SIGNATURE_LEN);
        assert_eq!(witness.sighash_type(), pq::SIGHASH_ALL);
        let internal = raw.slh_sign_internal(&[&[0x00, 0x00], &message], None);
        assert_eq!(
            witness.signature(),
            internal.to_bytes().as_slice(),
            "key {n}"
        );
        let digest = blake2b_simd::Params::new()
            .hash_length(32)
            .hash(witness.signature());
        digests.push(hex::encode(digest.as_bytes()));

        let pk = VerifyingKey::<Sha2_128s>::try_from(witness.public_key()).unwrap();
        let signature = Signature::<Sha2_128s>::try_from(witness.signature()).unwrap();
        assert!(
            pk.slh_verify_internal(&[&[0x00, 0x00], &message], &signature)
                .is_ok()
        );
        assert!(
            pk.try_verify_with_context(&message, &[], &signature)
                .is_ok()
        );

        // The PQ3 verifier accepts it for the matching spent output.
        let alg = pq::Alg::SlhDsaSha2_128s;
        let spent = pq::TxOut::new(
            Zatoshis::const_from_u64(1),
            alg,
            pq::KeyHash::derive(alg, witness.public_key()),
        );
        let txin = |witness: pq::Witness| {
            pq::TxIn::from_parts(OutPoint::new([n as u8; 32], 0), 0, alg, witness)
        };
        assert_eq!(
            pq::verify_spend(&txin(witness.clone()), &spent, &message),
            Ok(())
        );

        // Negatives: another message, a non-empty context, a context-free internal
        // signature, and another key (with its own key hash, so only the signature fails).
        let mut other = message;
        other[31] ^= 1;
        assert_eq!(
            pq::verify_spend(&txin(witness.clone()), &spent, &other),
            Err(pq::SpendError::InvalidSignature)
        );
        for ctx in [&b"TCASH-PQ3"[..], &[0x00][..]] {
            assert!(
                pk.try_verify_with_context(&message, ctx, &signature)
                    .is_err()
            );
            let with_ctx = raw.try_sign_with_context(&message, ctx, None).unwrap();
            let witness = pq::Witness::from_parts(
                alg,
                witness.public_key().to_vec(),
                with_ctx.to_vec(),
                pq::SIGHASH_ALL,
            )
            .unwrap();
            assert_eq!(
                pq::verify_spend(&txin(witness), &spent, &message),
                Err(pq::SpendError::InvalidSignature),
                "key {n} ctx {ctx:?}"
            );
        }
        let bare = raw.slh_sign_internal(&[&message], None);
        assert!(pk.try_verify_with_context(&message, &[], &bare).is_err());

        let [o_sk_seed, o_sk_prf, o_pk_seed] = seeds(&keygen[3 + n]);
        let other_key = pq::SigningKey::from_seeds(&o_sk_seed, &o_sk_prf, &o_pk_seed);
        let wrong_key = pq::Witness::from_parts(
            alg,
            other_key.public_key(),
            witness.signature().to_vec(),
            pq::SIGHASH_ALL,
        )
        .unwrap();
        let other_spent = pq::TxOut::new(spent.value(), alg, other_key.key_hash());
        assert_eq!(
            pq::verify_spend(&txin(wrong_key), &other_spent, &message),
            Err(pq::SpendError::InvalidSignature),
            "key {n}"
        );

        // Hedged signatures (fresh randomness) differ and verify.
        let hedged = key.sign(&message, &[0x5a; 16]);
        assert_ne!(hedged.signature(), witness.signature());
        assert_eq!(pq::verify_spend(&txin(hedged), &spent, &message), Ok(()));
    }
    assert_eq!(digests, pinned, "pinned PQ3-interface signature digests");
}
