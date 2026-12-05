//! Offline key derivation for TCASH.
//!
//! A BIP 39 mnemonic gives a 64-byte seed (empty passphrase, as in zcashd). From it,
//! ZIP 32 account keys are derived with TCASH's coin type (1034 on Mainnet, 1 on Testnet and
//! Regtest), and from the account's unified full viewing key:
//!
//! - the post-quantum (PQ3) transparent `tcpq` address of the account and index, from
//!   `transparent::pq::SigningKey::from_seed` (PLAN-PQ3-SPEC §9);
//! - a unified address with an Orchard (Ironwood) receiver and that PQ3 receiver (typecode
//!   0x5450), and **no Sapling or P2PKH receiver** (TCASH has no Sapling pool; PLAN P39 puts PQ3
//!   where P2PKH was);
//! - the legacy forms: a unified address with Orchard and transparent P2PKH receivers, and that
//!   P2PKH receiver on its own.
//!
//! Address index `i` uses diversifier index `i` for Orchard, hardened index `i'` for PQ3 and the
//! non-hardened external child `m/44'/coin'/account'/0/i` for transparent, so all receivers of
//! one unified address belong to the same index.

use std::{fmt, fs, io::Write, path::Path};

use bip0039::{English, Mnemonic};
use serde::Serialize;
use transparent::{
    keys::NonHardenedChildIndex,
    pq::{self, SLH_DSA_SHA2_128S_SEED_LEN, TCASH_PQ3_CONTEXT_STRING, TCASH_PQ3_ZIP_NUMBER},
};
use zcash_address::{
    ToAddress, ZcashAddress, tcash_pq,
    unified::{self, Encoding},
};
use zcash_keys::{
    address::UnifiedAddress,
    encoding::encode_transparent_address_p,
    keys::{ReceiverRequirement, UnifiedAddressRequest, UnifiedSpendingKey},
};
use zcash_protocol::consensus::{
    BlockHeight, NetworkConstants, NetworkType, NetworkUpgrade, Parameters, TCASH_MAIN_NETWORK,
    TCASH_REGTEST_NETWORK, TCASH_TEST_NETWORK,
};
use zeroize::{Zeroize, Zeroizing};
use zip32::{
    AccountId, ChildIndex, DiversifierIndex,
    registered::{PathElement, SecretKey},
};

/// The TCASH network to derive keys for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Network {
    /// TCASH Mainnet (not launched yet).
    Mainnet,
    /// TCASH Testnet.
    Testnet,
    /// TCASH Regtest.
    Regtest,
}

impl Network {
    /// The librustzcash network type.
    pub fn network_type(self) -> NetworkType {
        match self {
            Network::Mainnet => NetworkType::TcashMain,
            Network::Testnet => NetworkType::TcashTest,
            Network::Regtest => NetworkType::TcashRegtest,
        }
    }

    /// Consensus parameters for this network.
    pub fn params(self) -> TcashParams {
        TcashParams(self)
    }

    /// The SLIP-44 coin type used in ZIP 32 / BIP 44 paths.
    pub fn coin_type(self) -> u32 {
        self.network_type().coin_type()
    }

    /// A human-readable name.
    pub fn display_name(self) -> &'static str {
        match self {
            Network::Mainnet => "TCASH Mainnet",
            Network::Testnet => "TCASH Testnet",
            Network::Regtest => "TCASH Regtest",
        }
    }

    /// Warnings to show whenever keys for this network are produced.
    pub fn warnings(self) -> Vec<String> {
        match self {
            Network::Mainnet => vec![MAINNET_WARNING.to_string()],
            Network::Testnet | Network::Regtest => vec![],
        }
    }
}

impl fmt::Display for Network {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Network::Mainnet => "mainnet",
            Network::Testnet => "testnet",
            Network::Regtest => "regtest",
        })
    }
}

/// The warning printed for Mainnet keys.
pub const MAINNET_WARNING: &str = "TCASH Mainnet has NOT launched. Mainnet addresses can't receive \
     anything yet, and the Mainnet coin type (1034) is provisional until its SLIP-44 registration \
     is merged. Use --network testnet for testing.";

/// librustzcash consensus parameters for a TCASH network.
///
/// Each network delegates to librustzcash's `TCASH_MAIN_NETWORK`, `TCASH_TEST_NETWORK` or
/// `TCASH_REGTEST_NETWORK` (CHANGES L7); every upgrade activates at height 1 on all three.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TcashParams(Network);

impl Parameters for TcashParams {
    fn network_type(&self) -> NetworkType {
        self.0.network_type()
    }

    fn activation_height(&self, nu: NetworkUpgrade) -> Option<BlockHeight> {
        match self.0 {
            Network::Mainnet => TCASH_MAIN_NETWORK.activation_height(nu),
            Network::Testnet => TCASH_TEST_NETWORK.activation_height(nu),
            Network::Regtest => TCASH_REGTEST_NETWORK.activation_height(nu),
        }
    }
}

/// Errors from this crate.
#[derive(Debug)]
pub enum Error {
    /// The mnemonic is not a valid English BIP 39 phrase.
    InvalidMnemonic(String),
    /// The account number is out of range.
    InvalidAccount(u32),
    /// The address index is out of range for a transparent child index.
    InvalidIndex(u32),
    /// Key or address derivation failed.
    Derivation(String),
    /// The OS random number generator failed.
    Rng(String),
    /// Writing the seed file failed.
    SeedFile(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidMnemonic(e) => write!(f, "invalid BIP 39 mnemonic: {e}"),
            Error::InvalidAccount(a) => {
                write!(f, "invalid account {a}: must be below 2^31 (2147483648)")
            }
            Error::InvalidIndex(i) => {
                write!(
                    f,
                    "invalid address index {i}: must be below 2^31 (2147483648)"
                )
            }
            Error::Derivation(e) => write!(f, "key derivation failed: {e}"),
            Error::Rng(e) => write!(f, "the OS random number generator failed: {e}"),
            Error::SeedFile(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for Error {}

/// Generates a fresh 24-word English mnemonic from 256 bits of OS randomness.
pub fn generate_mnemonic() -> Result<Mnemonic<English>, Error> {
    let mut entropy = Zeroizing::new([0u8; 32]);
    getrandom::fill(entropy.as_mut()).map_err(|e| Error::Rng(e.to_string()))?;
    // 256 bits of entropy is the 24-word length. The heap copy is moved into the `Mnemonic`, which
    // keeps it in a `Zeroizing` buffer; only a rejected entropy would be dropped unzeroized, and
    // 32 bytes is always valid.
    Mnemonic::<English>::from_entropy(entropy.to_vec()).map_err(mnemonic_error)
}

/// The text for an invalid mnemonic. An unknown word is never echoed (it is usually a mistyped
/// secret word) and is zeroized here.
fn mnemonic_error(error: bip0039::Error) -> Error {
    match error {
        bip0039::Error::UnknownWord(mut word) => {
            word.zeroize();
            Error::InvalidMnemonic("a word is not in the English BIP 39 word list".into())
        }
        // Word and bit counts, and the checksum failure, reveal nothing secret.
        e @ (bip0039::Error::BadWordCount(_)
        | bip0039::Error::BadEntropyBitCount(_)
        | bip0039::Error::InvalidChecksum) => Error::InvalidMnemonic(e.to_string()),
    }
}

/// Parses a mnemonic typed or piped by a user: surrounding and repeated whitespace and letter
/// case are ignored. Any valid English BIP 39 length is accepted.
pub fn parse_mnemonic(input: &str) -> Result<Mnemonic<English>, Error> {
    // Build the normalized phrase in one buffer that is never reallocated, so no unzeroized copy
    // of the words is left behind: lowercasing at most triples a UTF-8 string's length.
    let mut normalized = Zeroizing::new(String::with_capacity(input.len().saturating_mul(3)));
    let capacity = normalized.capacity();
    for word in input.split_whitespace() {
        if !normalized.is_empty() {
            normalized.push(' ');
        }
        normalized.extend(word.chars().flat_map(char::to_lowercase));
    }
    debug_assert_eq!(
        normalized.capacity(),
        capacity,
        "the phrase was reallocated"
    );
    if normalized.is_empty() {
        return Err(Error::InvalidMnemonic("no words were given".into()));
    }
    Mnemonic::<English>::from_phrase(normalized.as_str()).map_err(mnemonic_error)
}

/// The 64-byte BIP 39 seed for a mnemonic, with an empty passphrase.
pub fn seed_from_mnemonic(mnemonic: &Mnemonic<English>) -> Zeroizing<[u8; 64]> {
    Zeroizing::new(mnemonic.to_seed(""))
}

/// Public keys and addresses derived for one account and address index.
///
/// The serialized field names are the `--json` output format documented in the README.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Derived {
    /// `mainnet`, `testnet` or `regtest`.
    pub network: Network,
    /// SLIP-44 coin type used in the derivation paths.
    pub coin_type: u32,
    /// ZIP 32 account number.
    pub account: u32,
    /// Address index: Orchard diversifier index and transparent external child index.
    pub address_index: u32,
    /// Unified address with an Orchard (Ironwood) and a PQ3 receiver (no P2PKH, no Sapling).
    pub unified_address: String,
    /// The legacy unified address, with an Orchard and a transparent P2PKH receiver. Not in the
    /// default JSON output (PLAN P39): `tcash-keygen --legacy-transparent` adds it.
    #[serde(skip_serializing)]
    pub legacy_unified_address: String,
    /// The post-quantum (PQ3, SLH-DSA-SHA2-128s) transparent address: `tcpq1…`, `tcpqtest1…` or
    /// `tcpqregtest1…`.
    pub pq_address: String,
    /// The PQ3 key hash that `pq_address` pays to, hex.
    pub pq_key_hash: String,
    /// The ZIP 32 registered-derivation path of the PQ3 key behind `pq_address`.
    pub pq_path: String,
    /// The transparent P2PKH receiver of `legacy_unified_address`, Base58Check-encoded. Not in
    /// the default JSON output (PLAN P39): `tcash-keygen --legacy-transparent` adds it.
    #[serde(skip_serializing)]
    pub transparent_address: String,
    /// Unified full viewing key of the account (Orchard and transparent items, no Sapling).
    pub ufvk: String,
    /// ZIP 32 path of the Orchard spending key.
    pub ironwood_path: String,
    /// BIP 44 path of the transparent key behind `transparent_address`. Not in the default JSON
    /// output, like `transparent_address`.
    #[serde(skip_serializing)]
    pub transparent_path: String,
}

/// Derives the account keys and the addresses at `index` from a BIP 39 seed.
pub fn derive(seed: &[u8], network: Network, account: u32, index: u32) -> Result<Derived, Error> {
    let params = network.params();
    let account_id = AccountId::try_from(account).map_err(|_| Error::InvalidAccount(account))?;
    let child = NonHardenedChildIndex::from_index(index).ok_or(Error::InvalidIndex(index))?;

    // The spending key is zeroized on drop (zcash_keys `zeroize` feature); only public data leaves
    // this function.
    let usk = UnifiedSpendingKey::from_seed(&params, seed, account_id)
        .map_err(|e| Error::Derivation(format!("{e:?}")))?;
    let ufvk = usk.to_unified_full_viewing_key();
    drop(usk);

    let ua = ufvk
        .address(DiversifierIndex::from(child), orchard_and_transparent())
        .map_err(|e| Error::Derivation(format!("{e:?}")))?;
    let taddr = ua
        .transparent()
        .ok_or_else(|| Error::Derivation("no transparent receiver".into()))?;

    let coin_type = network.coin_type();
    // The PQ3 key, exactly as wallets derive it (librustzcash, PLAN-PQ3-SPEC §9). The signing key
    // is zeroized when it goes out of scope; only its key hash leaves this block.
    let (pq_alg, pq_key_hash) = {
        let pq_key = pq::SigningKey::from_seed(seed, coin_type, account, index)
            .map_err(|e| Error::Derivation(format!("PQ3 key: {e:?}")))?;
        (pq_key.alg(), *pq_key.key_hash().as_bytes())
    };
    let mut pq_data = [0u8; tcash_pq::DATA_LEN];
    pq_data[0] = pq_alg.to_byte();
    pq_data[1..].copy_from_slice(&pq_key_hash);
    let pq_address = ZcashAddress::from_pq_transparent(network.network_type(), pq_data)
        .ok_or_else(|| Error::Derivation("no PQ3 address encoding for this network".into()))?
        .encode();

    // The default unified address: the same Orchard receiver, and the PQ3 receiver in place of
    // P2PKH (PLAN-PQ3-SPEC §8, PLAN P39). ZIP 316 Revision 0, as the legacy one.
    let orchard = ua
        .orchard()
        .ok_or_else(|| Error::Derivation("no Orchard receiver".into()))?
        .to_raw_address_bytes();
    let pq_ua = unified::Address::try_from_items(
        unified::Revision::R0,
        vec![
            unified::Uitem::Data(unified::Receiver::Orchard(orchard)),
            unified::Uitem::Data(unified::Receiver::Unknown {
                typecode: tcash_pq::RECEIVER_TYPECODE,
                data: pq_data.to_vec(),
            }),
        ],
    )
    .map_err(|e| Error::Derivation(format!("unified address: {e}")))?;
    let unified_address = ZcashAddress::from_unified(network.network_type(), pq_ua).encode();

    Ok(Derived {
        network,
        coin_type,
        account,
        address_index: index,
        unified_address,
        legacy_unified_address: ua.encode(&params),
        pq_address,
        pq_key_hash: to_hex(&pq_key_hash),
        pq_path: pq_path(coin_type, account, index),
        transparent_address: encode_transparent_address_p(&params, taddr),
        ufvk: ufvk
            .encode(&params)
            .map_err(|e| Error::Derivation(format!("{e:?}")))?,
        ironwood_path: format!("m/32'/{coin_type}'/{account}' (diversifier index {index})"),
        transparent_path: format!("m/44'/{coin_type}'/{account}'/0/{index}"),
    })
}

/// The PQ3 key's derivation path: ZIP 32 registered derivation with TCASH's context string,
/// ZIP number 21584 and the hardened subpath `[coin_type', account', index']`.
fn pq_path(coin_type: u32, account: u32, index: u32) -> String {
    format!(
        "ZIP 32 registered \"{}\": {TCASH_PQ3_ZIP_NUMBER}'/{coin_type}'/{account}'/{index}'",
        String::from_utf8_lossy(TCASH_PQ3_CONTEXT_STRING)
    )
}

/// Lowercase hex.
fn to_hex(bytes: &[u8]) -> String {
    use fmt::Write as _;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        write!(s, "{b:02x}").expect("writing to a String never fails");
    }
    s
}

/// The FIPS 205 secret key (`SK.seed ‖ SK.prf ‖ PK.seed ‖ PK.root`, 64 bytes) of the PQ3 key
/// for `account` and `index`, as lowercase hex. **Secret:** anyone with it can spend everything
/// the `tcpq` address receives.
///
/// librustzcash doesn't export PQ3 secret keys, so this repeats PLAN-PQ3-SPEC §9's derivation
/// and refuses to return a key whose public key differs from
/// `transparent::pq::SigningKey::from_seed`'s.
pub fn pq_secret_key_hex(
    seed: &[u8],
    network: Network,
    account: u32,
    index: u32,
) -> Result<Zeroizing<String>, Error> {
    let coin_type = network.coin_type();
    let hardened = |i: u32| {
        (i < (1 << 31))
            .then(|| ChildIndex::hardened(i))
            .ok_or(Error::Derivation("index of 2^31 or more".into()))
    };
    AccountId::try_from(account).map_err(|_| Error::InvalidAccount(account))?;
    NonHardenedChildIndex::from_index(index).ok_or(Error::InvalidIndex(index))?;
    let subpath = [
        PathElement::new(hardened(coin_type)?, &[]),
        PathElement::new(hardened(account)?, &[]),
        PathElement::new(hardened(index)?, &[]),
    ];
    let k = SecretKey::from_subpath(
        TCASH_PQ3_CONTEXT_STRING,
        seed,
        TCASH_PQ3_ZIP_NUMBER,
        &subpath,
    )
    .map_err(|e| Error::Derivation(format!("PQ3 key: {e:?}")))?;
    // PRF^expand(k, [0x00]) (protocol spec §5.4.2); its first 48 bytes are the three seeds.
    let expanded = Zeroizing::new(
        *blake2b_simd::Params::new()
            .hash_length(64)
            .personal(b"Zcash_ExpandSeed")
            .to_state()
            .update(k.data())
            .update(&[0x00])
            .finalize()
            .as_array(),
    );
    drop(k);
    let n = SLH_DSA_SHA2_128S_SEED_LEN;
    let sk = slh_dsa::SigningKey::<slh_dsa::Sha2_128s>::slh_keygen_internal(
        &expanded[..n],
        &expanded[n..2 * n],
        &expanded[2 * n..3 * n],
    );

    let expected = pq::SigningKey::from_seed(seed, coin_type, account, index)
        .map_err(|e| Error::Derivation(format!("PQ3 key: {e:?}")))?;
    let public: &slh_dsa::VerifyingKey<slh_dsa::Sha2_128s> = sk.as_ref();
    if public.to_vec() != expected.public_key() {
        return Err(Error::Derivation(
            "the PQ3 secret key doesn't match librustzcash's derivation".into(),
        ));
    }
    let bytes = Zeroizing::new(sk.to_vec());
    Ok(Zeroizing::new(to_hex(&bytes)))
}

/// The unified address request: Orchard and P2PKH required, Sapling omitted.
pub fn orchard_and_transparent() -> UnifiedAddressRequest {
    UnifiedAddressRequest::custom(
        ReceiverRequirement::Require,
        ReceiverRequirement::Omit,
        ReceiverRequirement::Require,
    )
    .expect("an Orchard receiver is a shielded receiver")
}

/// Decodes a unified address for `network` with librustzcash, as wallets and Zebra do.
pub fn decode_unified_address(network: Network, s: &str) -> Option<UnifiedAddress> {
    match zcash_keys::address::Address::decode(&network.params(), s)? {
        zcash_keys::address::Address::Unified(ua) => Some(*ua),
        _ => None,
    }
}

/// Writes `phrase` and a newline to a new file at `path` with mode 0600.
///
/// Refuses to overwrite an existing file (including a symlink at that path).
#[cfg(unix)]
pub fn write_seed_file(path: &Path, phrase: &str) -> Result<(), Error> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| {
            Error::SeedFile(if e.kind() == std::io::ErrorKind::AlreadyExists {
                format!(
                    "refusing to overwrite the existing file {}; choose a new path",
                    path.display()
                )
            } else {
                format!("can't create the seed file {}: {e}", path.display())
            })
        })?;
    // `mode` is filtered by the umask; set it exactly.
    let mut write = || -> std::io::Result<()> {
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        file.write_all(phrase.as_bytes())?;
        file.write_all(b"\n")?;
        file.sync_all()
    };
    write().map_err(|e| {
        let _ = fs::remove_file(path);
        Error::SeedFile(format!("can't write the seed file {}: {e}", path.display()))
    })
}

/// Seed files rely on Unix permissions; other platforms are refused.
#[cfg(not(unix))]
pub fn write_seed_file(path: &Path, _phrase: &str) -> Result<(), Error> {
    Err(Error::SeedFile(format!(
        "--seed-file is supported on Unix only; not writing {}",
        path.display()
    )))
}

#[cfg(all(test, unix))]
mod tests;
