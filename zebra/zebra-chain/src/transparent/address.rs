//! Transparent Address types.

use std::{fmt, io};

use crate::{
    parameters::NetworkKind,
    serialization::{SerializationError, ZcashDeserialize, ZcashSerialize},
    transparent::{opcodes::OpCode, Script},
};

#[cfg(test)]
use proptest::prelude::*;
use zcash_address::{ToAddress, ZcashAddress};
use zcash_transparent::address::TransparentAddress;

/// Transparent Zcash Addresses
///
/// In Bitcoin a single byte is used for the version field identifying
/// the address type. In Zcash two bytes are used. For addresses on
/// the production network, this and the encoded length cause the first
/// two characters of the Base58Check encoding to be fixed as "t3" for
/// P2SH addresses, and as "t1" for P2PKH addresses. (This does not
/// imply that a transparent Zcash address can be parsed identically
/// to a Bitcoin address just by removing the "t".)
///
/// <https://zips.z.cash/protocol/protocol.pdf#transparentaddrencoding>
// TODO Remove this type and move to `TransparentAddress` in `zcash-transparent`.
#[derive(
    Clone, Copy, Eq, PartialEq, Hash, serde_with::SerializeDisplay, serde_with::DeserializeFromStr,
)]
pub enum Address {
    /// P2SH (Pay to Script Hash) addresses
    PayToScriptHash {
        /// Production, test, or other network
        network_kind: NetworkKind,
        /// 20 bytes specifying a script hash.
        script_hash: [u8; 20],
    },

    /// P2PKH (Pay to Public Key Hash) addresses
    PayToPublicKeyHash {
        /// Production, test, or other network
        network_kind: NetworkKind,
        /// 20 bytes specifying a public key hash, which is a RIPEMD-160
        /// hash of a SHA-256 hash of a compressed ECDSA key encoding.
        pub_key_hash: [u8; 20],
    },

    /// Transparent-Source-Only Address.
    ///
    /// <https://zips.z.cash/zip-0320.html>
    Tex {
        /// Production, test, or other network
        network_kind: NetworkKind,
        /// 20 bytes specifying the validating key hash.
        validating_key_hash: [u8; 20],
    },

    /// TCASH: a post-quantum transparent (PQ3) address, `tcpq…` (PLAN-PQ3-SPEC §8).
    ///
    /// It identifies the PQ3 outputs locked to `lock`, for the address index (PLAN P26 (3)). It
    /// exists only on the TCASH networks: [`Address::from_pq_lock`] refuses other network kinds.
    PqTransparent {
        /// Production, test, or other TCASH network
        network_kind: NetworkKind,
        /// The algorithm and key hash of the outputs this address receives.
        lock: crate::transparent::PqLock,
    },
}

/// TCASH: the `alg ‖ key_hash` data of a PQ3 address with `lock`.
fn pq_address_data(lock: &crate::transparent::PqLock) -> [u8; zcash_address::tcash_pq::DATA_LEN] {
    let mut data = [0; zcash_address::tcash_pq::DATA_LEN];
    data[0] = lock.alg.to_byte();
    data[1..].copy_from_slice(lock.key_hash.as_bytes());
    data
}

/// TCASH: the network and lock of a decoded PQ3 address.
struct PqAddressParts(
    zcash_protocol::consensus::NetworkType,
    crate::transparent::PqLock,
);

impl zcash_address::TryFromAddress for PqAddressParts {
    type Error = &'static str;

    fn try_from_pq_transparent(
        net: zcash_protocol::consensus::NetworkType,
        data: [u8; zcash_address::tcash_pq::DATA_LEN],
    ) -> Result<Self, zcash_address::ConversionError<Self::Error>> {
        let alg = zcash_transparent::pq::Alg::from_byte(data[0])
            .ok_or("unknown post-quantum transparent algorithm")?;
        let mut key_hash = [0; zcash_transparent::pq::KEY_HASH_LEN];
        key_hash.copy_from_slice(&data[1..]);
        Ok(PqAddressParts(
            net,
            crate::transparent::PqLock {
                alg,
                key_hash: zcash_transparent::pq::KeyHash::from_bytes(key_hash),
            },
        ))
    }
}

impl From<Address> for ZcashAddress {
    fn from(taddr: Address) -> Self {
        match taddr {
            Address::PayToScriptHash {
                network_kind,
                script_hash,
            } => ZcashAddress::from_transparent_p2sh(network_kind.into(), script_hash),
            Address::PayToPublicKeyHash {
                network_kind,
                pub_key_hash,
            } => ZcashAddress::from_transparent_p2pkh(network_kind.into(), pub_key_hash),
            Address::Tex {
                network_kind,
                validating_key_hash,
            } => ZcashAddress::from_tex(network_kind.into(), validating_key_hash),
            Address::PqTransparent { network_kind, lock } => {
                ZcashAddress::from_pq_transparent(network_kind.into(), pq_address_data(&lock))
                    .expect("PQ3 addresses only exist on TCASH networks")
            }
        }
    }
}

impl TryFrom<Address> for TransparentAddress {
    type Error = &'static str;

    fn try_from(taddr: Address) -> Result<Self, Self::Error> {
        match taddr {
            Address::PayToScriptHash { script_hash, .. } => Ok(Self::ScriptHash(script_hash)),
            Address::PayToPublicKeyHash { pub_key_hash, .. } => {
                Ok(Self::PublicKeyHash(pub_key_hash))
            }
            Address::Tex { .. } => Err("TransparentAddress can't be a Tex address"),
            Address::PqTransparent { .. } => {
                Err("TransparentAddress can't be a post-quantum transparent address")
            }
        }
    }
}

impl fmt::Debug for Address {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let mut debug_struct = f.debug_struct("TransparentAddress");

        match self {
            Address::PayToScriptHash {
                network_kind,
                script_hash,
            } => debug_struct
                .field("network_kind", network_kind)
                .field("script_hash", &hex::encode(script_hash))
                .finish(),
            Address::PayToPublicKeyHash {
                network_kind,
                pub_key_hash,
            } => debug_struct
                .field("network_kind", network_kind)
                .field("pub_key_hash", &hex::encode(pub_key_hash))
                .finish(),
            Address::Tex {
                network_kind,
                validating_key_hash,
            } => debug_struct
                .field("network_kind", network_kind)
                .field("validating_key_hash", &hex::encode(validating_key_hash))
                .finish(),
            Address::PqTransparent { network_kind, lock } => debug_struct
                .field("network_kind", network_kind)
                .field("alg", &lock.alg)
                .field("key_hash", &hex::encode(lock.key_hash.as_bytes()))
                .finish(),
        }
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            // TEX addresses are Bech32m-encoded (ZIP 320), the inverse of the
            // Bech32 branch of `FromStr`.
            Address::Tex { .. } => f.write_str(&ZcashAddress::from(*self).encode()),

            // TCASH: PQ3 addresses are Bech32m-encoded `tcpq…` addresses.
            Address::PqTransparent { .. } => f.write_str(&ZcashAddress::from(*self).encode()),

            Address::PayToScriptHash { .. } | Address::PayToPublicKeyHash { .. } => {
                let mut bytes = io::Cursor::new(Vec::new());
                let _ = self.zcash_serialize(&mut bytes);

                f.write_str(&bs58::encode(bytes.get_ref()).with_check().into_string())
            }
        }
    }
}

impl std::str::FromStr for Address {
    type Err = SerializationError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        // Try Base58Check (prefixes: t1, t3, tm, t2)
        if let Ok(data) = bs58::decode(s).with_check(None).into_vec() {
            return Address::zcash_deserialize(&data[..]);
        }

        // TCASH: try a PQ3 address (prefixes: tcpq, tcpqtest, tcpqregtest).
        if let Some(address) = Address::from_pq_str(s) {
            return Ok(address);
        }

        // Try Bech32 (prefixes: tex, textest, texregtest, tctex, tctextest, tctexregtest)
        let (hrp, payload) =
            bech32::decode(s).map_err(|_| SerializationError::Parse("invalid Bech32 encoding"))?;

        // We can’t meaningfully call `Address::zcash_deserialize` for Bech32 addresses, because
        // that method is explicitly reading two binary prefix bytes (the Base58Check version) + 20 hash bytes.
        // Bech32 textual addresses carry no such binary "version" on the wire, so there’s nothing in the
        // reader for zcash_deserialize to match.

        // Instead, we deserialize the Bech32 address here:

        if payload.len() != 20 {
            return Err(SerializationError::Parse("unexpected payload length"));
        }

        let mut hash_bytes = [0u8; 20];
        hash_bytes.copy_from_slice(&payload);

        match hrp.as_str() {
            zcash_address::constants::mainnet::HRP_TEX_ADDRESS => Ok(Address::Tex {
                network_kind: NetworkKind::Mainnet,
                validating_key_hash: hash_bytes,
            }),

            zcash_address::constants::testnet::HRP_TEX_ADDRESS => Ok(Address::Tex {
                network_kind: NetworkKind::Testnet,
                validating_key_hash: hash_bytes,
            }),

            zcash_address::constants::regtest::HRP_TEX_ADDRESS => Ok(Address::Tex {
                network_kind: NetworkKind::Regtest,
                validating_key_hash: hash_bytes,
            }),

            zcash_address::constants::tcash_mainnet::HRP_TEX_ADDRESS => Ok(Address::Tex {
                network_kind: NetworkKind::TcashMainnet,
                validating_key_hash: hash_bytes,
            }),

            zcash_address::constants::tcash_testnet::HRP_TEX_ADDRESS => Ok(Address::Tex {
                network_kind: NetworkKind::TcashTestnet,
                validating_key_hash: hash_bytes,
            }),

            zcash_address::constants::tcash_regtest::HRP_TEX_ADDRESS => Ok(Address::Tex {
                network_kind: NetworkKind::TcashRegtest,
                validating_key_hash: hash_bytes,
            }),

            _ => Err(SerializationError::Parse("unknown Bech32 HRP")),
        }
    }
}

impl ZcashSerialize for Address {
    fn zcash_serialize<W: io::Write>(&self, mut writer: W) -> Result<(), io::Error> {
        match self {
            Address::PayToScriptHash {
                network_kind,
                script_hash,
            } => {
                writer.write_all(&network_kind.b58_script_address_prefix())?;
                writer.write_all(script_hash)?
            }
            Address::PayToPublicKeyHash {
                network_kind,
                pub_key_hash,
            } => {
                writer.write_all(&network_kind.b58_pubkey_address_prefix())?;
                writer.write_all(pub_key_hash)?
            }
            Address::Tex {
                network_kind,
                validating_key_hash,
            } => {
                let prefix = network_kind.tex_address_prefix().ok_or_else(|| {
                    io::Error::other("TCASH TEX addresses have no binary encoding")
                })?;
                writer.write_all(&prefix)?;
                writer.write_all(validating_key_hash)?
            }
            Address::PqTransparent { .. } => {
                return Err(io::Error::other(
                    "TCASH post-quantum transparent addresses have no binary encoding",
                ))
            }
        }

        Ok(())
    }
}

impl ZcashDeserialize for Address {
    fn zcash_deserialize<R: io::Read>(mut reader: R) -> Result<Self, SerializationError> {
        let mut version_bytes = [0; 2];
        reader.read_exact(&mut version_bytes)?;

        let mut hash_bytes = [0; 20];
        reader.read_exact(&mut hash_bytes)?;

        match version_bytes {
            zcash_address::constants::mainnet::B58_SCRIPT_ADDRESS_PREFIX => {
                Ok(Address::PayToScriptHash {
                    network_kind: NetworkKind::Mainnet,
                    script_hash: hash_bytes,
                })
            }
            zcash_address::constants::testnet::B58_SCRIPT_ADDRESS_PREFIX => {
                Ok(Address::PayToScriptHash {
                    network_kind: NetworkKind::Testnet,
                    script_hash: hash_bytes,
                })
            }
            zcash_address::constants::mainnet::B58_PUBKEY_ADDRESS_PREFIX => {
                Ok(Address::PayToPublicKeyHash {
                    network_kind: NetworkKind::Mainnet,
                    pub_key_hash: hash_bytes,
                })
            }
            zcash_address::constants::testnet::B58_PUBKEY_ADDRESS_PREFIX => {
                Ok(Address::PayToPublicKeyHash {
                    network_kind: NetworkKind::Testnet,
                    pub_key_hash: hash_bytes,
                })
            }
            // TCASH Regtest shares TCASH Testnet's Base58 prefixes, so its addresses are
            // decoded as TCASH Testnet addresses, like Zcash Regtest's.
            zcash_address::constants::tcash_mainnet::B58_SCRIPT_ADDRESS_PREFIX => {
                Ok(Address::PayToScriptHash {
                    network_kind: NetworkKind::TcashMainnet,
                    script_hash: hash_bytes,
                })
            }
            zcash_address::constants::tcash_testnet::B58_SCRIPT_ADDRESS_PREFIX => {
                Ok(Address::PayToScriptHash {
                    network_kind: NetworkKind::TcashTestnet,
                    script_hash: hash_bytes,
                })
            }
            zcash_address::constants::tcash_mainnet::B58_PUBKEY_ADDRESS_PREFIX => {
                Ok(Address::PayToPublicKeyHash {
                    network_kind: NetworkKind::TcashMainnet,
                    pub_key_hash: hash_bytes,
                })
            }
            zcash_address::constants::tcash_testnet::B58_PUBKEY_ADDRESS_PREFIX => {
                Ok(Address::PayToPublicKeyHash {
                    network_kind: NetworkKind::TcashTestnet,
                    pub_key_hash: hash_bytes,
                })
            }
            _ => Err(SerializationError::Parse("bad t-addr version/type")),
        }
    }
}

impl Address {
    /// Create an address for the given public key hash and network.
    pub fn from_pub_key_hash(network_kind: NetworkKind, pub_key_hash: [u8; 20]) -> Self {
        Self::PayToPublicKeyHash {
            network_kind,
            pub_key_hash,
        }
    }

    /// Create an address for the given script hash and network.
    pub fn from_script_hash(network_kind: NetworkKind, script_hash: [u8; 20]) -> Self {
        Self::PayToScriptHash {
            network_kind,
            script_hash,
        }
    }

    /// Returns the network kind for this address.
    pub fn network_kind(&self) -> NetworkKind {
        match self {
            Address::PayToScriptHash { network_kind, .. } => *network_kind,
            Address::PayToPublicKeyHash { network_kind, .. } => *network_kind,
            Address::Tex { network_kind, .. } => *network_kind,
            Address::PqTransparent { network_kind, .. } => *network_kind,
        }
    }

    /// TCASH: returns the PQ3 address of the outputs locked to `lock` on `network_kind`, or
    /// `None` if `network_kind` is not a TCASH network.
    pub fn from_pq_lock(
        network_kind: NetworkKind,
        lock: crate::transparent::PqLock,
    ) -> Option<Self> {
        network_kind
            .is_tcash()
            .then_some(Self::PqTransparent { network_kind, lock })
    }

    /// TCASH: returns the PQ3 lock of this address, if it is a PQ3 address.
    pub fn pq_lock(&self) -> Option<crate::transparent::PqLock> {
        match self {
            Address::PqTransparent { lock, .. } => Some(*lock),
            Address::PayToScriptHash { .. }
            | Address::PayToPublicKeyHash { .. }
            | Address::Tex { .. } => None,
        }
    }

    /// TCASH: parses a PQ3 `tcpq…` address, returning `None` if `s` is not one.
    fn from_pq_str(s: &str) -> Option<Self> {
        let PqAddressParts(net, lock) = s
            .parse::<ZcashAddress>()
            .ok()?
            .convert::<PqAddressParts>()
            .ok()?;
        let network_kind = match net {
            zcash_protocol::consensus::NetworkType::TcashMain => NetworkKind::TcashMainnet,
            zcash_protocol::consensus::NetworkType::TcashTest => NetworkKind::TcashTestnet,
            zcash_protocol::consensus::NetworkType::TcashRegtest => NetworkKind::TcashRegtest,
            zcash_protocol::consensus::NetworkType::Main
            | zcash_protocol::consensus::NetworkType::Test
            | zcash_protocol::consensus::NetworkType::Regtest => return None,
        };
        Self::from_pq_lock(network_kind, lock)
    }

    /// Returns `true` if the address is `PayToScriptHash`, and `false` if it is `PayToPublicKeyHash`.
    pub fn is_script_hash(&self) -> bool {
        matches!(self, Address::PayToScriptHash { .. })
    }

    /// Returns the hash bytes for this address, regardless of the address type.
    ///
    /// TCASH: a PQ3 address has a 32-byte key hash, so this returns only its first 20 bytes,
    /// which don't identify the address. Use [`Address::pq_lock`] for PQ3 addresses.
    ///
    /// # Correctness
    ///
    /// Use [`ZcashSerialize`] and [`ZcashDeserialize`] for consensus-critical serialization.
    pub fn hash_bytes(&self) -> [u8; 20] {
        match *self {
            Address::PayToScriptHash { script_hash, .. } => script_hash,
            Address::PayToPublicKeyHash { pub_key_hash, .. } => pub_key_hash,
            Address::Tex {
                validating_key_hash,
                ..
            } => validating_key_hash,
            Address::PqTransparent { lock, .. } => lock.key_hash.as_bytes()[..20]
                .try_into()
                .expect("a key hash is longer than 20 bytes"),
        }
    }

    /// Turns the address into the `scriptPubKey` script that can be used in a coinbase output.
    ///
    /// TEX addresses are not supported and return an empty script.
    ///
    /// TCASH: a PQ3 address has no legacy script. It returns the lock script of a PQ3 UTXO,
    /// [`PQ_UTXO_LOCK_SCRIPT`](crate::transparent::PQ_UTXO_LOCK_SCRIPT) (`OP_RETURN`), which
    /// no input can spend: PQ3 outputs are created with a PQ3 output, never a script.
    pub fn script(&self) -> Script {
        let mut script_bytes = Vec::new();

        match self {
            // https://developer.bitcoin.org/devguide/transactions.html#pay-to-script-hash-p2sh
            Address::PayToScriptHash { .. } => {
                script_bytes.push(OpCode::Hash160 as u8);
                script_bytes.push(OpCode::Push20Bytes as u8);
                script_bytes.extend(self.hash_bytes());
                script_bytes.push(OpCode::Equal as u8);
            }
            // https://developer.bitcoin.org/devguide/transactions.html#pay-to-public-key-hash-p2pkh
            Address::PayToPublicKeyHash { .. } => {
                script_bytes.push(OpCode::Dup as u8);
                script_bytes.push(OpCode::Hash160 as u8);
                script_bytes.push(OpCode::Push20Bytes as u8);
                script_bytes.extend(self.hash_bytes());
                script_bytes.push(OpCode::EqualVerify as u8);
                script_bytes.push(OpCode::CheckSig as u8);
            }
            Address::Tex { .. } => {}
            Address::PqTransparent { .. } => {
                script_bytes.extend(crate::transparent::PQ_UTXO_LOCK_SCRIPT);
            }
        };

        Script::new(&script_bytes)
    }

    /// Create a TEX address from the given network kind and validating key hash.
    pub fn from_tex(network_kind: NetworkKind, validating_key_hash: [u8; 20]) -> Self {
        Self::Tex {
            network_kind,
            validating_key_hash,
        }
    }
}

#[cfg(test)]
mod tests {
    use ripemd::{Digest, Ripemd160};
    use secp256k1::PublicKey;
    use sha2::Sha256;

    use super::*;

    trait ToAddressWithNetwork {
        /// Convert `self` to an `Address`, given the current `network`.
        fn to_address(&self, network: NetworkKind) -> Address;
    }

    impl ToAddressWithNetwork for Script {
        fn to_address(&self, network_kind: NetworkKind) -> Address {
            Address::PayToScriptHash {
                network_kind,
                script_hash: Address::hash_payload(self.as_raw_bytes()),
            }
        }
    }

    impl ToAddressWithNetwork for PublicKey {
        fn to_address(&self, network_kind: NetworkKind) -> Address {
            Address::PayToPublicKeyHash {
                network_kind,
                pub_key_hash: Address::hash_payload(&self.serialize()[..]),
            }
        }
    }

    impl Address {
        /// A hash of a transparent address payload, as used in
        /// transparent pay-to-script-hash and pay-to-publickey-hash
        /// addresses.
        ///
        /// The resulting hash in both of these cases is always exactly 20
        /// bytes.
        /// <https://en.bitcoin.it/Base58Check_encoding#Encoding_a_Bitcoin_address>
        #[allow(dead_code)]
        fn hash_payload(bytes: &[u8]) -> [u8; 20] {
            let sha_hash = Sha256::digest(bytes);
            let ripe_hash = Ripemd160::digest(sha_hash);
            let mut payload = [0u8; 20];
            payload[..].copy_from_slice(&ripe_hash[..]);
            payload
        }
    }

    #[test]
    fn pubkey_mainnet() {
        let _init_guard = zebra_test::init();

        let pub_key = PublicKey::from_slice(&[
            3, 23, 183, 225, 206, 31, 159, 148, 195, 42, 67, 115, 146, 41, 248, 140, 11, 3, 51, 41,
            111, 180, 110, 143, 114, 134, 88, 73, 198, 174, 52, 184, 78,
        ])
        .expect("A PublicKey from slice");

        let t_addr = pub_key.to_address(NetworkKind::Mainnet);

        assert_eq!(format!("{t_addr}"), "t1bmMa1wJDFdbc2TiURQP5BbBz6jHjUBuHq");
    }

    #[test]
    fn pubkey_testnet() {
        let _init_guard = zebra_test::init();

        let pub_key = PublicKey::from_slice(&[
            3, 23, 183, 225, 206, 31, 159, 148, 195, 42, 67, 115, 146, 41, 248, 140, 11, 3, 51, 41,
            111, 180, 110, 143, 114, 134, 88, 73, 198, 174, 52, 184, 78,
        ])
        .expect("A PublicKey from slice");

        let t_addr = pub_key.to_address(NetworkKind::Testnet);

        assert_eq!(format!("{t_addr}"), "tmTc6trRhbv96kGfA99i7vrFwb5p7BVFwc3");
    }

    #[test]
    fn empty_script_mainnet() {
        let _init_guard = zebra_test::init();

        let script = Script::new(&[0u8; 20]);

        let t_addr = script.to_address(NetworkKind::Mainnet);

        assert_eq!(format!("{t_addr}"), "t3Y5pHwfgHbS6pDjj1HLuMFxhFFip1fcJ6g");
    }

    #[test]
    fn empty_script_testnet() {
        let _init_guard = zebra_test::init();

        let script = Script::new(&[0; 20]);

        let t_addr = script.to_address(NetworkKind::Testnet);

        assert_eq!(format!("{t_addr}"), "t2L51LcmpA43UMvKTw2Lwtt9LMjwyqU2V1P");
    }

    #[test]
    fn from_string() {
        let _init_guard = zebra_test::init();

        let t_addr: Address = "t3Vz22vK5z2LcKEdg16Yv4FFneEL1zg9ojd".parse().unwrap();

        assert_eq!(format!("{t_addr}"), "t3Vz22vK5z2LcKEdg16Yv4FFneEL1zg9ojd");
    }

    /// The validating key hash of the ZIP 320 test vector, whose TEX address
    /// is [`TEX_MAINNET`] and whose P2PKH address is
    /// `t1VmmGiyjVNeCjxDZzg7vZmd99WyzVby9yC`.
    const TEX_KEY_HASH: &str = "8286bf790866805397e3a947640b77a43f0b43a5";

    /// The ZIP 320 test vector: [`TEX_KEY_HASH`] with the Mainnet HRP.
    const TEX_MAINNET: &str = "tex1s2rt77ggv6q989lr49rkgzmh5slsksa9khdgte";

    /// [`TEX_KEY_HASH`] with the Testnet HRP.
    const TEX_TESTNET: &str = "textest1s2rt77ggv6q989lr49rkgzmh5slsksa90ej7wz";

    /// [`TEX_KEY_HASH`] with the Regtest HRP.
    const TEX_REGTEST: &str = "texregtest1s2rt77ggv6q989lr49rkgzmh5slsksa990zqpk";

    /// Parses a TEX address, checks its network kind and validating key hash,
    /// and checks that `Display` gives the parsed string back.
    fn check_tex_roundtrip(encoded: &str, network_kind: NetworkKind) {
        let t_addr: Address = encoded.parse().expect("a valid TEX address");

        let validating_key_hash: [u8; 20] = hex::decode(TEX_KEY_HASH)
            .expect("valid hex")
            .try_into()
            .expect("20 bytes");
        assert_eq!(t_addr, Address::from_tex(network_kind, validating_key_hash));

        assert_eq!(format!("{t_addr}"), encoded);
    }

    #[test]
    fn tex_mainnet() {
        let _init_guard = zebra_test::init();

        check_tex_roundtrip(TEX_MAINNET, NetworkKind::Mainnet);
    }

    #[test]
    fn tex_testnet() {
        let _init_guard = zebra_test::init();

        check_tex_roundtrip(TEX_TESTNET, NetworkKind::Testnet);
    }

    #[test]
    fn tex_regtest() {
        let _init_guard = zebra_test::init();

        check_tex_roundtrip(TEX_REGTEST, NetworkKind::Regtest);
    }

    /// A TEX address and the P2PKH address with the same key hash must not
    /// display the same, and the P2PKH encoding is unchanged.
    #[test]
    fn tex_and_p2pkh_display_differently() {
        let _init_guard = zebra_test::init();

        let tex: Address = TEX_MAINNET.parse().expect("a valid TEX address");
        let p2pkh = Address::from_pub_key_hash(NetworkKind::Mainnet, tex.hash_bytes());

        assert_eq!(format!("{p2pkh}"), "t1VmmGiyjVNeCjxDZzg7vZmd99WyzVby9yC");
        assert_ne!(format!("{tex}"), format!("{p2pkh}"));
    }

    #[test]
    fn debug() {
        let _init_guard = zebra_test::init();

        let t_addr: Address = "t3Vz22vK5z2LcKEdg16Yv4FFneEL1zg9ojd".parse().unwrap();

        assert_eq!(
            format!("{t_addr:?}"),
            "TransparentAddress { network_kind: Mainnet, script_hash: \"7d46a730d31f97b1930d3368a967c309bd4d136a\" }"
        );
    }

    /// TCASH (PLAN P26 (3)): a PQ3 `tcpq…` address parses into [`Address::PqTransparent`] for
    /// its own TCASH network, displays as the same string, and has no binary encoding; PQ3
    /// addresses exist only on TCASH networks.
    #[test]
    fn pq3_addresses_parse_and_display() {
        use zcash_address::{ToAddress, ZcashAddress};
        use zcash_protocol::consensus::NetworkType;

        let _init_guard = zebra_test::init();

        let lock = crate::transparent::PqLock {
            alg: zcash_transparent::pq::Alg::SlhDsaSha2_128s,
            key_hash: zcash_transparent::pq::KeyHash::from_bytes([0x42; 32]),
        };
        let data = pq_address_data(&lock);

        for (net, kind, prefix) in [
            (NetworkType::TcashMain, NetworkKind::TcashMainnet, "tcpq1"),
            (
                NetworkType::TcashTest,
                NetworkKind::TcashTestnet,
                "tcpqtest1",
            ),
            (
                NetworkType::TcashRegtest,
                NetworkKind::TcashRegtest,
                "tcpqregtest1",
            ),
        ] {
            let encoded = ZcashAddress::from_pq_transparent(net, data)
                .expect("a TCASH network")
                .encode();
            assert!(encoded.starts_with(prefix), "{encoded}");

            let parsed: Address = encoded.parse().expect("a valid PQ3 address");
            assert_eq!(
                parsed,
                Address::PqTransparent {
                    network_kind: kind,
                    lock
                }
            );
            assert_eq!(parsed.network_kind(), kind);
            assert_eq!(parsed.pq_lock(), Some(lock));
            assert!(!parsed.is_script_hash());
            assert_eq!(parsed.to_string(), encoded);
            assert_eq!(
                parsed.script().as_raw_bytes(),
                crate::transparent::PQ_UTXO_LOCK_SCRIPT
            );
            assert!(TransparentAddress::try_from(parsed).is_err());
            assert!(parsed.zcash_serialize(Vec::new()).is_err());
        }

        for kind in [
            NetworkKind::Mainnet,
            NetworkKind::Testnet,
            NetworkKind::Regtest,
        ] {
            assert_eq!(Address::from_pq_lock(kind, lock), None);
        }

        // Legacy addresses have no PQ3 lock.
        let p2pkh = Address::from_pub_key_hash(NetworkKind::TcashMainnet, [7; 20]);
        assert_eq!(p2pkh.pq_lock(), None);
    }
}

#[cfg(test)]
proptest! {

    #[test]
    fn transparent_address_roundtrip(taddr in any::<Address>()) {
        let _init_guard = zebra_test::init();

        let mut data = Vec::new();

        taddr.zcash_serialize(&mut data).expect("t-addr should serialize");

        let taddr2 = Address::zcash_deserialize(&data[..]).expect("randomized t-addr should deserialize");

        prop_assert_eq![taddr, taddr2];
    }
}
