//! Every product name the CLI and the core use: the project, the commands, the home directory,
//! the binaries, the release files and the trusted release keys.
//!
//! They are all in this module (the address prefixes are in [`crate::network`]); nothing else
//! in `cli/` spells these names out.

/// The project's name, as shown to people.
pub const PRODUCT: &str = "TCASH";

/// The ticker (PLAN P29): amounts are shown in this unit.
pub const TICKER: &str = "TCSH";

/// The atomic unit: 1 TCSH = 10^8 zatoshis.
pub const ZATOSHIS_PER_COIN: u64 = 100_000_000;

/// The CLI's command name.
pub const CLI: &str = "tcash";

/// A `tcash` command line for hints and next steps: `cmd("node start")` is `tcash node start`.
pub fn cmd(args: &str) -> String {
    format!("{CLI} {args}")
}

/// The data directory's name in the user's home directory.
pub const HOME_DIR: &str = ".tcash";

/// The environment variable that overrides the data directory.
pub const HOME_ENV: &str = "TCASH_HOME";

/// The node binary.
pub const NODE_BIN: &str = "zebrad";

/// The wallet launcher binary.
pub const WALLET_BIN: &str = "tcash-wallet";

/// The wallet's backend binary; the launcher runs it from its own directory.
pub const WALLET_BACKEND_BIN: &str = "tcash-wallet-zebra";

/// The offline key tool.
pub const KEYGEN_BIN: &str = "tcash-keygen";

/// The stratum (pool) miner with CPU solvers (MIT), in the release archive.
pub const POOL_MINER_BIN: &str = "tcash-nheqminer";

/// The pool miner with the NVIDIA CUDA solver `cuda_djezo` (GPL-3.0, PLAN-ONBOARDING §7.1): a
/// separate package, `tcash-nheqminer-cuda-<version>-linux-x86_64.tar.gz`, never in the main
/// archive (release/build-cuda.sh), installed by `tcash install --gpu`.
pub const GPU_MINER_BIN: &str = "tcash-nheqminer-cuda";

/// The GPU package's archive name prefix: `tcash-nheqminer-cuda-<version>-<os>-<arch>.tar.gz`.
pub const GPU_ARCHIVE_PREFIX: &str = "tcash-nheqminer-cuda";

/// The Docker image name for the CPU pool miner built from infra/nheqminer/Dockerfile (for
/// computers where tcash-nheqminer isn't built).
pub const POOL_MINER_DOCKER_IMAGE: &str = "tcash-nheqminer";

/// The default worker name at a pool.
pub const DEFAULT_WORKER: &str = "tcash";

/// The release archive's name prefix: `tcash-<version>-<os>-<arch>.tar.gz`
/// (release/build-in-container.sh).
pub const RELEASE_ARCHIVE_PREFIX: &str = "tcash";

/// The platforms a release has an archive for (`<os>-<arch>`, Rust's names; PLAN P48): Linux on
/// x86-64 and macOS on Apple Silicon. Elsewhere (Windows, Intel Macs, Linux on ARM) the
/// `tcash-node` Docker image runs the node ([`NODE_DOCKER_IMAGE`]).
pub const RELEASE_PLATFORMS: &[&str] = &["linux-x86_64", "macos-aarch64"];

/// The node's Docker image (docker/tcash-node), for computers without a release archive.
pub const NODE_DOCKER_IMAGE: &str = "ghcr.io/tcash-coin/tcash-node:testnet";

/// The extended attribute macOS puts on downloaded files: Gatekeeper refuses to run an unsigned
/// program that carries it. `tcash install` removes it from the binaries it has verified.
pub const MACOS_QUARANTINE_ATTR: &str = "com.apple.quarantine";

/// The trusted comment of a release signature starts with this, followed by the version
/// (release/RELEASING.md, "Sign a release": `-t "TCASH <version>"`).
pub const RELEASE_COMMENT_PREFIX: &str = "TCASH ";

/// Where `tcash install` looks for the newest release by default. GitHub serves the newest
/// release's files under `latest/download/`; a version's files under `download/<version>/`.
pub const DEFAULT_RELEASE_URL: &str =
    "https://github.com/tcash-coin/tcash-core/releases/latest/download/";

/// The page of a release on GitHub: `<this><version>` (the release notes and downloads). The
/// daily update check (PLAN P54) links to it when the release URL is the default one.
pub const RELEASE_PAGE_URL: &str = "https://github.com/tcash-coin/tcash-core/releases/tag/";

/// Set to anything but `0` (or empty), this turns the daily update check off (PLAN P54), like
/// `update_check = false` in `config.toml`.
pub const NO_UPDATE_CHECK_ENV: &str = "TCASH_NO_UPDATE_CHECK";

/// The daily update check's cache in the data directory: when it last checked and what it found.
pub const UPDATE_CHECK_FILE: &str = "update-check.json";

/// The release signing public keys built into the CLI (minisign, PLAN P32), in the format of the
/// second line of a minisign `.pub` file.
///
/// **The TCASH Testnet release key** (PLAN P48), key ID `B0D885FECE8F4021`. It signs Testnet
/// releases only; a separate Mainnet key (PLAN P32) is created before Mainnet and added here then.
/// `config.toml`'s `release.trusted_public_keys` adds keys only in a `tcash` built with the
/// tests-only `test-release-keys` feature (audit T6); a release build ignores it.
pub const RELEASE_PUBLIC_KEYS: &[&str] = &[TESTNET_RELEASE_PUBLIC_KEY];

/// The TCASH Testnet release public key (minisign, key ID `B0D885FECE8F4021`; not for Mainnet).
pub const TESTNET_RELEASE_PUBLIC_KEY: &str =
    "RWQhQI/O/oXYsI2T87+xYkDtgZ2aSz460gqTzoPbF8yN8XzeYFHmIYaa";

/// Tests only: set to `1`, it lets [`INSTALL_TEST_PUBKEY_ENV`] add a trusted release key, as the
/// one-line installer's own test mode does (release/install.sh, tools/install-sh-test.sh).
/// **Read only by a build with the `test-release-keys` feature**, which no release build enables
/// (INST13): a shipped `tcash` ignores it, so a prompt-injected instruction can't use it.
pub const INSTALL_TEST_ENV: &str = "TCASH_INSTALL_TEST";

/// Tests only: a minisign public key trusted in addition to the built-in ones, read only when
/// [`INSTALL_TEST_ENV`] is `1`.
pub const INSTALL_TEST_PUBKEY_ENV: &str = "TCASH_INSTALL_TEST_PUBKEY";

/// The name and version of the JSON output schema (`cli/SCHEMA.md`).
pub const JSON_SCHEMA: &str = "tcash.cli/1";

/// The wallet's config file name in its data directory (upstream Zallet's name, kept by ZL7).
pub const WALLET_CONFIG_FILE: &str = "zallet.toml";

/// The binaries a full install contains, and whether each is required. The release archive
/// also carries the CLI itself ([`CLI`], release/build-in-container.sh): installing it puts
/// `tcash` in `bin/`, next to what it runs, so that `bin/` is the one directory to put on the
/// PATH and `tcash update` updates `tcash` too.
pub const RELEASE_BINARIES: &[(&str, bool)] = &[
    (NODE_BIN, true),
    (WALLET_BIN, true),
    (WALLET_BACKEND_BIN, true),
    (KEYGEN_BIN, false),
    (POOL_MINER_BIN, false),
    (CLI, false),
];

/// A binary's file name on this OS.
pub fn exe(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

#[cfg(test)]
mod release_key_tests {
    use super::*;

    /// The built-in Testnet release key decodes as a minisign public key with the recorded key ID.
    #[test]
    fn testnet_release_key_decodes_with_its_key_id() {
        assert_eq!(RELEASE_PUBLIC_KEYS, &[TESTNET_RELEASE_PUBLIC_KEY]);
        minisign_verify::PublicKey::from_base64(TESTNET_RELEASE_PUBLIC_KEY)
            .expect("the Testnet release key is a minisign public key");
        // A minisign public key is: 2-byte algorithm "Ed", 8-byte key ID (little-endian), 32-byte key.
        let raw = decode_base64(TESTNET_RELEASE_PUBLIC_KEY);
        assert_eq!(&raw[..2], b"Ed");
        let mut id = [0u8; 8];
        id.copy_from_slice(&raw[2..10]);
        assert_eq!(u64::from_le_bytes(id), 0xB0D8_85FE_CE8F_4021);
    }

    /// The one-line installer (release/install.sh, PLAN P57) checks the signature with the same
    /// key when `minisign` is installed: the two copies must match.
    #[test]
    fn the_installer_has_the_same_release_key() {
        let installer =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../release/install.sh");
        let text = std::fs::read_to_string(&installer).unwrap();
        let line = format!("TESTNET_RELEASE_PUBLIC_KEY='{TESTNET_RELEASE_PUBLIC_KEY}'");
        assert_eq!(
            text.lines()
                .filter(|l| l.starts_with("TESTNET_RELEASE_PUBLIC_KEY="))
                .collect::<Vec<_>>(),
            [line.as_str()],
            "{}",
            installer.display()
        );
    }

    /// Standard base64 (with padding), enough for a test.
    fn decode_base64(text: &str) -> Vec<u8> {
        const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut bits = 0u32;
        let mut count = 0;
        let mut out = Vec::new();
        for c in text.bytes().filter(|&c| c != b'=') {
            let value = ALPHABET
                .iter()
                .position(|&a| a == c)
                .expect("base64 character") as u32;
            bits = (bits << 6) | value;
            count += 6;
            if count >= 8 {
                count -= 8;
                out.push((bits >> count) as u8);
            }
        }
        out
    }
}
