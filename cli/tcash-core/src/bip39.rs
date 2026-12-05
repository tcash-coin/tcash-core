//! BIP 39 recovery phrases: the English word list and the checksum, checked before a phrase is
//! handed to the wallet (CHANGES CLI2-10). Errors name a bad word's position, never the word:
//! a typo is usually one letter away from the real seed word, and error messages end up in
//! `--json` output and agent logs.

use sha2::{Digest, Sha256};

use crate::error::{Error, ErrorCode, Result};

/// The BIP 39 English word list, in order (2048 words; its SHA-256 is checked in the tests).
const ENGLISH: &str = include_str!("bip39-english.txt");

/// The number of words a BIP 39 phrase may have.
pub const WORD_COUNTS: [usize; 5] = [12, 15, 18, 21, 24];

/// The index of `word` in the English list (the list is sorted).
fn index_of(words: &[&'static str], word: &str) -> Option<usize> {
    words.binary_search(&word).ok()
}

fn word_list() -> Vec<&'static str> {
    ENGLISH.lines().collect()
}

/// Checks a phrase (words separated by whitespace): its word count, each word against the
/// English list, and the checksum. The error never contains a word of `phrase`.
pub fn check(phrase: &str) -> Result<()> {
    let list = word_list();
    let count = phrase.split_whitespace().count();
    if !WORD_COUNTS.contains(&count) {
        return Err(Error::new(
            ErrorCode::Usage,
            format!("a recovery phrase has 12, 15, 18, 21 or 24 words; this has {count}"),
        ));
    }
    // 11 bits per word: the entropy, then its checksum (one bit per 32 bits of entropy).
    let mut bits = zeroize::Zeroizing::new(Vec::with_capacity(count * 11));
    for (pos, word) in phrase.split_whitespace().enumerate() {
        let Some(i) = index_of(&list, word) else {
            return Err(Error::new(
                ErrorCode::Rejected,
                format!(
                    "word {} of the recovery phrase is not in the BIP 39 English word list \
                     (words are lowercase; check its spelling)",
                    pos + 1
                ),
            ));
        };
        bits.extend((0..11).rev().map(|b| (i >> b) & 1 == 1));
    }
    let entropy_bits = count * 11 * 32 / 33;
    let mut entropy = zeroize::Zeroizing::new(vec![0u8; entropy_bits / 8]);
    for (k, bit) in bits[..entropy_bits].iter().enumerate() {
        if *bit {
            entropy[k / 8] |= 0x80 >> (k % 8);
        }
    }
    let hash = Sha256::digest(&*entropy);
    let ok = bits[entropy_bits..]
        .iter()
        .enumerate()
        .all(|(k, bit)| *bit == (hash[k / 8] & (0x80 >> (k % 8)) != 0));
    if !ok {
        return Err(Error::new(
            ErrorCode::Rejected,
            "the recovery phrase's checksum does not match: a word is wrong or the words are \
             out of order",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_word_list_is_bip39_english() {
        // The SHA-256 of bitcoin/bips bip-0039/english.txt.
        assert_eq!(
            hex::encode(Sha256::digest(ENGLISH.as_bytes())),
            "2f5eed53a4727b4bf8880d8f3f199efc90e58503646d9ff8eff3a2ed3b24dbda"
        );
        let list = word_list();
        assert_eq!(list.len(), 2048);
        assert!(list.windows(2).all(|w| w[0] < w[1]), "sorted");
    }

    #[test]
    fn phrases_are_checked_without_naming_their_words() {
        // BIP 39 test vectors (Trezor's vectors.json).
        for ok in [
            "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about",
            "legal winner thank year wave sausage worth useful legal winner thank yellow",
            "letter advice cage absurd amount doctor acoustic avoid letter advice cage above",
            "zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo wrong",
            "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon agent",
            "scheme spot photo card baby mountain device kick cradle pact join borrow",
            "void come effort suffer camp survey warrior heavy shoot primary clutch crush open amazing screen patrol group space point ten exist slush involve unfold",
        ] {
            check(ok).unwrap();
            // Layout doesn't matter.
            check(&format!("  {}\n", ok.replace(' ', "\n  "))).unwrap();
        }
        check(&[["abandon"; 23].join(" ").as_str(), "art"].join(" ")).unwrap();

        let e = check("abandon abandon").unwrap_err();
        assert_eq!(e.code, ErrorCode::Usage);
        // Checksum.
        let e = check(&["abandon"; 12].join(" ")).unwrap_err();
        assert_eq!(e.code, ErrorCode::Rejected);
        assert!(e.message.contains("checksum"), "{}", e.message);
        let e = check("zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo").unwrap_err();
        assert!(e.message.contains("checksum"));
        // Unknown words: the position only, never the word.
        for (phrase, pos, typo) in [
            (
                "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandn abandon about",
                10,
                "abandn",
            ),
            (
                "Legal winner thank year wave sausage worth useful legal winner thank yellow",
                1,
                "Legal",
            ),
            (
                "legal winner thank year wave sausage worth useful legal winner thank yellowx",
                12,
                "yellow",
            ),
        ] {
            let e = check(phrase).unwrap_err();
            assert_eq!(e.code, ErrorCode::Rejected);
            assert!(e.message.contains(&format!("word {pos} ")), "{}", e.message);
            let shown = format!("{} {:?}", e.message, e.hint);
            for w in phrase.split_whitespace().chain([typo]) {
                assert!(!shown.contains(w), "{w} in {shown}");
            }
        }
    }
}
