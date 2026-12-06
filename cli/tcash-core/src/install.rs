//! `tcash install` / `tcash update`: verified release binaries in `~/.tcash/bin/`.
//!
//! A release (release/RELEASING.md) is a directory with `SHA256SUMS`, its minisign signature
//! `SHA256SUMS.minisig` (PLAN P32) and one archive per platform,
//! `tcash-<version>-<os>-<arch>.tar.gz`. Installing one:
//!
//! 1. downloads `SHA256SUMS` and `SHA256SUMS.minisig` and verifies the signature with a trusted
//!    key: built in ([`names::RELEASE_PUBLIC_KEYS`]) or listed in `config.toml`;
//! 2. checks the signed trusted comment names the same version as the archive (`TCASH <version>`,
//!    optionally followed by ` min=<version>`) and that every archive in `SHA256SUMS` carries that
//!    version, so a signature can't be reused for another release's checksums;
//! 3. refuses a rollback (audit FC-15): a version older than the installed release, or the same
//!    version with another archive, unless `--allow-downgrade`; and, even then, a version below
//!    the **minimum version** that any installed release's signature named (`min=`, the
//!    revocation mechanism: release/RELEASING.md, "Revoking a release");
//! 4. downloads this platform's archive and checks its SHA-256 against the signed `SHA256SUMS`;
//! 5. unpacks it into a staging directory, checks every required binary is there, then moves each
//!    into `bin/` (an atomic rename per file) and records their hashes in `bin/MANIFEST.json`.
//!
//! On macOS, step 4 also removes the quarantine attribute ([`names::MACOS_QUARANTINE_ATTR`]) from
//! the installed binaries of a verified release, so that Gatekeeper lets the unsigned programs
//! run ([`QuarantineReport`]); local builds keep it.
//!
//! Release URLs must be `https://` (redirects too), `file://` or a local path: plain `http://` is
//! refused. `--from-dir` installs local builds instead (unsigned; the manifest says so), and
//! [`verify_installed`] re-hashes what is installed against the manifest.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::config::Config;
use crate::error::{Error, ErrorCode, Result};
use crate::fsutil;
use crate::names;
use crate::paths::Home;

/// The manifest format version.
pub const MANIFEST_VERSION: u32 = 1;

/// The largest file `install` downloads (an archive is about 100 MB today).
const MAX_DOWNLOAD: u64 = 2 << 30;

/// Where binaries come from.
#[derive(Clone, Debug)]
pub enum Source {
    /// A signed release at this directory URL (`https://`, `file://` or a path).
    Release {
        /// The release directory.
        url: String,
        /// Install only this version (refuse any other).
        version: Option<String>,
        /// Allow a version older than the installed one, or the same version with another
        /// archive (`--allow-downgrade`). Never below the signed minimum version.
        allow_downgrade: bool,
    },
    /// Local builds: each binary is taken from the first directory that has it.
    LocalDirs(Vec<PathBuf>),
}

/// `bin/MANIFEST.json`: what is installed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// [`MANIFEST_VERSION`].
    pub version: u32,
    /// `release` or `local`.
    pub source: String,
    /// The release version; `None` for local builds.
    pub release_version: Option<String>,
    /// The release URL or the local directories.
    pub origin: String,
    /// The signature that was verified; `None` for local builds.
    pub signature: Option<SignatureInfo>,
    /// Unix time of the install.
    pub installed_at: u64,
    /// Binary name to SHA-256 (hex).
    pub binaries: BTreeMap<String, String>,
    /// The highest minimum version (`min=` in a release signature's trusted comment) of any
    /// release installed here: nothing older is installed again, even with `--allow-downgrade`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minimum_version: Option<String>,
    /// The last signed release installed here, kept across local (`--from-dir`) installs so that
    /// a later release is still checked against it for a rollback (FC-15c). `None` before any
    /// release; manifests written before FC-15c derive it from a release's own fields
    /// ([`Manifest::last_release`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_release: Option<LastRelease>,
}

/// The last signed release installed: its version and archive.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastRelease {
    /// The release version.
    pub version: String,
    /// The SHA-256 of its archive (hex), as signed in `SHA256SUMS`.
    pub archive_sha256: String,
}

impl Manifest {
    /// The last signed release installed here: the recorded one, or (for a manifest written
    /// before FC-15c) this manifest's own release.
    pub fn last_release(&self) -> Option<LastRelease> {
        self.last_release.clone().or_else(|| {
            (self.source == "release")
                .then(|| {
                    Some(LastRelease {
                        version: self.release_version.clone()?,
                        archive_sha256: self.signature.as_ref()?.archive_sha256.clone(),
                    })
                })
                .flatten()
        })
    }
}

/// A verified signature.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignatureInfo {
    /// The public key that verified it (base64).
    pub public_key: String,
    /// The signed trusted comment, e.g. `TCASH v0.1.0-testnet`.
    pub trusted_comment: String,
    /// The SHA-256 of the archive, as listed in the signed `SHA256SUMS`.
    pub archive_sha256: String,
    /// The archive's file name.
    pub archive: String,
}

/// What `install` did.
#[derive(Debug, Serialize)]
pub struct InstallReport {
    /// `release` or `local`.
    pub source: String,
    /// The installed release version, if a release.
    pub release_version: Option<String>,
    /// The version installed before, if any.
    pub previous_version: Option<String>,
    /// Whether anything changed (`false`: already installed, nothing to do).
    pub changed: bool,
    /// Whether a signature was verified.
    pub signature_verified: bool,
    /// The installed binaries.
    pub binaries: Vec<InstalledBinary>,
    /// Optional binaries the source didn't have.
    pub missing_optional: Vec<String>,
    /// macOS only (`null` elsewhere): the quarantine attribute on the installed binaries.
    pub macos_quarantine: Option<QuarantineReport>,
}

/// What `install` did about macOS's quarantine attribute ([`names::MACOS_QUARANTINE_ATTR`]).
///
/// Gatekeeper refuses to run a quarantined program that isn't signed by an Apple developer ID,
/// and TCASH's binaries aren't (PLAN P48). A release's binaries were just verified against the
/// signed `SHA256SUMS`, so the attribute is removed from them, and only from them; local builds
/// (`--from-dir`) weren't verified, so it is left on them and reported.
#[derive(Debug, Default, Serialize, PartialEq, Eq)]
pub struct QuarantineReport {
    /// `true` for a verified release: every installed binary is now free of the attribute.
    pub cleared: bool,
    /// The binaries the attribute was removed from (those that had it).
    pub removed_from: Vec<String>,
    /// Local builds that still carry it: macOS won't run them until it is removed.
    pub left_on: Vec<String>,
}

/// One installed binary.
#[derive(Debug, Serialize)]
pub struct InstalledBinary {
    /// Its name.
    pub name: String,
    /// Its path.
    pub path: String,
    /// Its SHA-256.
    pub sha256: String,
}

/// This machine's platform as release archives name it: `linux-x86_64`, `macos-aarch64`
/// ([`names::RELEASE_PLATFORMS`]), or another `<os>-<arch>` that has no archive.
pub fn platform() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

/// The error for a platform the release has no archive for, with what to use instead.
pub fn unsupported_platform(platform: &str) -> Error {
    let docker = format!(
        "run the node in Docker: docker run -d --name tcash-node -v tcash-data:/data {}",
        names::NODE_DOCKER_IMAGE
    );
    let hint = if platform.starts_with("windows-") {
        format!(
            "on Windows use WSL 2 (install the linux-x86_64 release inside it) or Docker Desktop; {docker}"
        )
    } else if platform.starts_with("macos-") {
        format!("release archives are for Apple Silicon Macs only; {docker}")
    } else {
        format!(
            "{docker}; or build from source, then run: {}",
            names::cmd("install --from-dir <DIR>")
        )
    };
    Error::new(
        ErrorCode::Unsupported,
        format!(
            "this release has no build for {platform} (release builds: {})",
            names::RELEASE_PLATFORMS.join(", ")
        ),
    )
    .hint(hint)
}

/// Whether `path` carries macOS's quarantine attribute (always `false` on other systems).
pub fn is_quarantined(path: &Path) -> bool {
    cfg!(target_os = "macos")
        && std::process::Command::new("/usr/bin/xattr")
            .args(["-p", names::MACOS_QUARANTINE_ATTR])
            .arg(path)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
}

/// Removes macOS's quarantine attribute from `path`; returns whether it was there. Only for
/// files whose hash was just verified against a signed `SHA256SUMS`.
fn remove_quarantine(path: &Path) -> Result<bool> {
    if !is_quarantined(path) {
        return Ok(false);
    }
    let status = std::process::Command::new("/usr/bin/xattr")
        .args(["-d", names::MACOS_QUARANTINE_ATTR])
        .arg(path)
        .status()
        .map_err(|e| Error::io("/usr/bin/xattr", e))?;
    if !status.success() || is_quarantined(path) {
        return Err(Error::new(
            ErrorCode::Internal,
            format!(
                "could not remove {} from {}",
                names::MACOS_QUARANTINE_ATTR,
                path.display()
            ),
        )
        .hint(format!(
            "run: xattr -d {} {}",
            names::MACOS_QUARANTINE_ATTR,
            path.display()
        )));
    }
    Ok(true)
}

/// On macOS, removes the quarantine attribute from the installed `binaries` of a verified release
/// (`verified`), or lists the local builds that carry it. `None` on other systems.
fn handle_quarantine<'a>(
    home: &Home,
    verified: bool,
    binaries: impl Iterator<Item = &'a String>,
) -> Result<Option<QuarantineReport>> {
    if !cfg!(target_os = "macos") {
        return Ok(None);
    }
    let mut report = QuarantineReport {
        cleared: verified,
        ..Default::default()
    };
    for name in binaries {
        let path = home.bin(name);
        if verified {
            if remove_quarantine(&path)? {
                report.removed_from.push(name.clone());
            }
        } else if is_quarantined(&path) {
            report.left_on.push(name.clone());
        }
    }
    Ok(Some(report))
}

/// Reads the manifest, if there is one.
pub fn read_manifest(home: &Home) -> Result<Option<Manifest>> {
    read_manifest_at(&home.manifest_file())
}

/// The GPU package's manifest, `bin/MANIFEST-gpu.json`: kept apart from the main one, which
/// every main install rewrites.
pub fn gpu_manifest_file(home: &Home) -> PathBuf {
    home.bin_dir().join("MANIFEST-gpu.json")
}

fn read_manifest_at(path: &Path) -> Result<Option<Manifest>> {
    match fs::read(path) {
        Ok(b) => serde_json::from_slice(&b).map(Some).map_err(|e| {
            Error::new(
                ErrorCode::VerificationFailed,
                format!("bin/MANIFEST.json: {e}"),
            )
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Error::io(path.display(), e)),
    }
}

/// `install --gpu`: installs the separate GPL GPU miner package (`tcash-nheqminer-cuda`,
/// PLAN-ONBOARDING §7.1) from the same release as the main archive, verified the same way (the
/// signed `SHA256SUMS` lists both), or from local builds. Idempotent.
pub fn install_gpu(home: &Home, config: &Config, source: &Source) -> Result<InstallReport> {
    let name = names::GPU_MINER_BIN;
    fs::create_dir_all(home.bin_dir()).map_err(|e| Error::io(home.bin_dir().display(), e))?;
    let previous = read_manifest_at(&gpu_manifest_file(home))?;
    let main = read_manifest(home)?;
    let floor = highest_version([
        main.as_ref().and_then(|m| m.minimum_version.as_deref()),
        previous.as_ref().and_then(|m| m.minimum_version.as_deref()),
    ]);
    let staging = home
        .bin_dir()
        .join(format!(".staging-gpu-{}", std::process::id()));
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging).map_err(|e| Error::io(staging.display(), e))?;
    let result = (|| {
        let (dirs, mut manifest) = match source {
            Source::LocalDirs(dirs) => {
                let origin = dirs
                    .iter()
                    .map(|d| d.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ");
                (
                    dirs.clone(),
                    new_manifest(
                        "local",
                        None,
                        origin,
                        None,
                        floor.clone(),
                        previous.as_ref(),
                    ),
                )
            }
            Source::Release {
                url,
                version,
                allow_downgrade,
            } => {
                let (version, sig, unpacked, floor) = fetch_release(
                    config,
                    &Wanted {
                        url,
                        version: version.as_deref(),
                        allow_downgrade: *allow_downgrade,
                        previous: previous.as_ref(),
                        floor: floor.as_deref(),
                    },
                    &staging,
                    names::GPU_ARCHIVE_PREFIX,
                )
                .map_err(|e| match e.code {
                    ErrorCode::Unsupported => Error::new(
                        ErrorCode::Unsupported,
                        format!(
                            "this release has no GPU miner package for {}: it is built for Linux x86-64 only",
                            platform()
                        ),
                    )
                    .hint(format!(
                        "mine with the CPU instead, run: {}",
                        names::cmd("mine start --solo --cpu 1")
                    )),
                    _ => e,
                })?;
                check_gpu_matches_release(main.as_ref(), &version, *allow_downgrade)?;
                (
                    vec![unpacked],
                    new_manifest(
                        "release",
                        Some(version),
                        url.clone(),
                        Some(sig),
                        floor,
                        previous.as_ref(),
                    ),
                )
            }
        };
        let src = dirs
            .iter()
            .map(|d| d.join(names::exe(name)))
            .find(|p| p.is_file())
            .ok_or_else(|| {
                Error::new(
                    ErrorCode::BinaryMissing,
                    format!("{} is not in {}", names::exe(name), manifest.origin),
                )
                .hint("nothing was installed")
            })?;
        let hash = fsutil::sha256_file(&src)?;
        manifest.binaries.insert(name.to_string(), hash.clone());
        let intact = home.bin(name).is_file()
            && fsutil::sha256_file(&home.bin(name)).ok().as_ref() == Some(&hash);
        let changed = !(intact
            && previous.as_ref().is_some_and(|p| {
                p.binaries == manifest.binaries
                    && p.minimum_version == manifest.minimum_version
                    && p.last_release == manifest.last_release
            }));
        if !changed {
            return Ok((
                previous.clone().expect("unchanged implies installed"),
                false,
            ));
        }
        let dest = home.bin(name);
        let tmp = dest.with_extension("new");
        fs::copy(&src, &tmp).map_err(|e| Error::io(tmp.display(), e))?;
        fsutil::make_executable(&tmp)?;
        if fsutil::sha256_file(&tmp)? != hash {
            let _ = fs::remove_file(&tmp);
            return Err(Error::new(
                ErrorCode::VerificationFailed,
                format!("{name} changed while installing"),
            ));
        }
        fs::rename(&tmp, &dest).map_err(|e| Error::io(dest.display(), e))?;
        let text = serde_json::to_vec_pretty(&manifest).expect("manifest serializes");
        fsutil::write_atomic(&gpu_manifest_file(home), &text, false)?;
        Ok((manifest, true))
    })();
    let _ = fs::remove_dir_all(&staging);
    let (manifest, changed) = result?;
    let macos_quarantine =
        handle_quarantine(home, manifest.signature.is_some(), manifest.binaries.keys())?;
    Ok(InstallReport {
        source: manifest.source.clone(),
        release_version: manifest.release_version.clone(),
        previous_version: previous.and_then(|p| p.release_version.or(Some(p.source))),
        changed,
        signature_verified: manifest.signature.is_some(),
        binaries: manifest
            .binaries
            .iter()
            .map(|(n, h)| InstalledBinary {
                name: n.clone(),
                path: home.bin(n).display().to_string(),
                sha256: h.clone(),
            })
            .collect(),
        missing_optional: vec![],
        macos_quarantine,
    })
}

/// The GPU miner package must be of the installed release's version (FC-15d): it is built from
/// the same source tree, and a package of another version (an older one from a stale mirror, or
/// one ahead of the node) is refused unless the person asked for it (`--allow-downgrade`). With
/// local builds installed (`--from-dir`) there is no release version to compare with.
fn check_gpu_matches_release(main: Option<&Manifest>, gpu: &str, allowed: bool) -> Result<()> {
    let Some(release) = main
        .filter(|m| m.source == "release")
        .and_then(|m| m.release_version.as_deref())
    else {
        return Ok(());
    };
    if allowed || compare_versions(gpu, release) == Some(std::cmp::Ordering::Equal) {
        return Ok(());
    }
    Err(Error::new(
        ErrorCode::VerificationFailed,
        format!(
            "the GPU miner package offered is {gpu}, but the installed release is {release}: they \
             must be the same version; nothing was installed (installing another version is the \
             person's explicit decision only)"
        ),
    )
    .hint(format!(
        "install the GPU miner of the installed release: run: {}",
        names::cmd(&format!("install --gpu --version {release}"))
    )))
}

/// Installs binaries from `source`. Idempotent: if the same release (or the same local
/// binaries) is already installed and intact, nothing changes.
pub fn install(home: &Home, config: &Config, source: &Source) -> Result<InstallReport> {
    fs::create_dir_all(home.bin_dir()).map_err(|e| Error::io(home.bin_dir().display(), e))?;
    let previous = read_manifest(home)?;
    let staging = home
        .bin_dir()
        .join(format!(".staging-{}", std::process::id()));
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging).map_err(|e| Error::io(staging.display(), e))?;
    let result = install_inner(config, source, previous.as_ref(), &staging)
        .and_then(|staged| commit_install(home, previous.as_ref(), staged));
    let _ = fs::remove_dir_all(&staging);
    let (manifest, changed, missing_optional) = result?;
    // Every binary in the manifest was just verified: copied and re-hashed, or found intact.
    let macos_quarantine =
        handle_quarantine(home, manifest.signature.is_some(), manifest.binaries.keys())?;
    Ok(InstallReport {
        source: manifest.source.clone(),
        release_version: manifest.release_version.clone(),
        previous_version: previous.and_then(|p| p.release_version.or(Some(p.source))),
        changed,
        signature_verified: manifest.signature.is_some(),
        binaries: manifest
            .binaries
            .iter()
            .map(|(n, h)| InstalledBinary {
                name: n.clone(),
                path: home.bin(n).display().to_string(),
                sha256: h.clone(),
            })
            .collect(),
        missing_optional,
        macos_quarantine,
    })
}

type Staged = (Manifest, Vec<(String, PathBuf)>, Vec<String>);

/// Moves the staged binaries into `bin/` unless the same ones are already installed and intact.
fn commit_install(
    home: &Home,
    previous: Option<&Manifest>,
    staged: Staged,
) -> Result<(Manifest, bool, Vec<String>)> {
    let (manifest, found, missing_optional) = staged;
    let intact = verify_installed(home)
        .map(|c| c.iter().all(|b| b.ok))
        .unwrap_or(false);
    let changed = !(intact
        && previous.is_some_and(|p| {
            p.binaries == manifest.binaries
                && p.minimum_version == manifest.minimum_version
                && p.last_release == manifest.last_release
        }));
    if !changed {
        return Ok((
            previous.cloned().expect("unchanged implies installed"),
            false,
            missing_optional,
        ));
    }
    for (name, src) in &found {
        let dest = home.bin(name);
        let tmp = dest.with_extension("new");
        fs::copy(src, &tmp).map_err(|e| Error::io(tmp.display(), e))?;
        fsutil::make_executable(&tmp)?;
        if fsutil::sha256_file(&tmp)? != manifest.binaries[name] {
            let _ = fs::remove_file(&tmp);
            return Err(Error::new(
                ErrorCode::VerificationFailed,
                format!("{name} changed while installing"),
            ));
        }
        // Windows can't replace a running executable (`bin/tcash.exe` updating itself), but can
        // rename it: move the old one aside first. Unix replaces it in place.
        if cfg!(windows) && dest.exists() {
            let old = dest.with_extension("old");
            let _ = fs::remove_file(&old);
            let _ = fs::rename(&dest, &old);
        }
        fs::rename(&tmp, &dest).map_err(|e| Error::io(dest.display(), e))?;
    }
    // Binaries the new source doesn't have are removed, so nothing stale stays behind; except
    // `tcash` itself, which may be the program running this (local builds often lack it).
    for (name, _) in names::RELEASE_BINARIES {
        if *name != names::CLI && !manifest.binaries.contains_key(*name) {
            let _ = fs::remove_file(home.bin(name));
        }
    }
    let text = serde_json::to_vec_pretty(&manifest).expect("manifest serializes");
    fsutil::write_atomic(&home.manifest_file(), &text, false)?;
    Ok((manifest, true, missing_optional))
}

fn install_inner(
    config: &Config,
    source: &Source,
    previous: Option<&Manifest>,
    staging: &Path,
) -> Result<Staged> {
    let floor = highest_version([previous.and_then(|m| m.minimum_version.as_deref())]);
    let (dirs, mut manifest) = match source {
        Source::LocalDirs(dirs) => {
            let origin = dirs
                .iter()
                .map(|d| d.display().to_string())
                .collect::<Vec<_>>()
                .join(", ");
            (
                dirs.clone(),
                new_manifest("local", None, origin, None, floor, previous),
            )
        }
        Source::Release {
            url,
            version,
            allow_downgrade,
        } => {
            let (version, sig, unpacked, floor) = fetch_release(
                config,
                &Wanted {
                    url,
                    version: version.as_deref(),
                    allow_downgrade: *allow_downgrade,
                    previous,
                    floor: floor.as_deref(),
                },
                staging,
                names::RELEASE_ARCHIVE_PREFIX,
            )?;
            (
                vec![unpacked],
                new_manifest(
                    "release",
                    Some(version),
                    url.clone(),
                    Some(sig),
                    floor,
                    previous,
                ),
            )
        }
    };
    let mut found = vec![];
    let mut missing = vec![];
    let mut missing_optional = vec![];
    for (name, required) in names::RELEASE_BINARIES {
        match dirs
            .iter()
            .map(|d| d.join(names::exe(name)))
            .find(|p| p.is_file())
        {
            Some(p) => {
                manifest
                    .binaries
                    .insert(name.to_string(), fsutil::sha256_file(&p)?);
                found.push((name.to_string(), p));
            }
            None if *required => missing.push(names::exe(name)),
            None => missing_optional.push(name.to_string()),
        }
    }
    if !missing.is_empty() {
        // Every missing binary at once, and how to get them all.
        let hint = match source {
            Source::LocalDirs(dirs) => format!("nothing was installed; {}", build_hint(dirs)),
            Source::Release { .. } => {
                "nothing was installed; the release archive is incomplete: report it".into()
            }
        };
        return Err(Error::new(
            ErrorCode::BinaryMissing,
            format!(
                "{} {} not in {}",
                missing.join(", "),
                if missing.len() == 1 { "is" } else { "are" },
                manifest.origin
            ),
        )
        .hint(hint));
    }
    Ok((manifest, found, missing_optional))
}

/// The script that builds every binary a release ships into one directory (cli/AGENTS.md step 1).
pub const BUILD_SCRIPT: &str = "tools/build-local.sh";

/// Where [`BUILD_SCRIPT`] puts the binaries, relative to the source tree.
pub const BUILD_OUTPUT: &str = "target/tcash-local";

/// How to build the binaries `install --from-dir` needs: with the exact paths when one of `dirs`
/// (or the working directory) is in a TCASH source tree, else with a placeholder for it.
pub fn build_hint(dirs: &[PathBuf]) -> String {
    build_hint_from(dirs, std::env::current_dir().ok())
}

fn build_hint_from(dirs: &[PathBuf], cwd: Option<PathBuf>) -> String {
    let tree = dirs
        .iter()
        .filter_map(|d| fs::canonicalize(d).ok())
        .chain(cwd)
        .find_map(|d| {
            d.ancestors()
                .find(|a| a.join(BUILD_SCRIPT).is_file())
                .map(Path::to_path_buf)
        });
    match tree {
        Some(t) => format!(
            "build them all into one directory: run: {}, then run: {}",
            t.join(BUILD_SCRIPT).display(),
            names::cmd(&format!(
                "install --from-dir {}",
                t.join(BUILD_OUTPUT).display()
            ))
        ),
        None => format!(
            "build them all into one directory from a TCASH source checkout: run: <CHECKOUT>/{BUILD_SCRIPT}, then run: {}",
            names::cmd(&format!("install --from-dir <CHECKOUT>/{BUILD_OUTPUT}"))
        ),
    }
}

fn new_manifest(
    source: &str,
    version: Option<String>,
    origin: String,
    signature: Option<SignatureInfo>,
    minimum_version: Option<String>,
    previous: Option<&Manifest>,
) -> Manifest {
    // A release is the last release now; local builds keep the one before.
    let last_release = match (&version, &signature) {
        (Some(v), Some(sig)) => Some(LastRelease {
            version: v.clone(),
            archive_sha256: sig.archive_sha256.clone(),
        }),
        _ => previous.and_then(Manifest::last_release),
    };
    Manifest {
        version: MANIFEST_VERSION,
        source: source.into(),
        release_version: version,
        origin,
        signature,
        installed_at: crate::now(),
        binaries: BTreeMap::new(),
        minimum_version,
        last_release,
    }
}

/// What to run to install the binaries: `run: tcash install` once a release key is built in;
/// until then `tcash install` fails (exit 5), so local builds: `run: tcash install --from-dir
/// <DIR>`, with how to build them.
pub fn install_hint() -> String {
    if names::RELEASE_PUBLIC_KEYS.is_empty() {
        format!(
            "run: {} (no release is signed yet: {BUILD_SCRIPT}, in the source tree, builds them into {BUILD_OUTPUT})",
            names::cmd("install --from-dir <DIR>")
        )
    } else {
        format!("run: {}", names::cmd("install"))
    }
}

/// Whether a release can be verified: a release key is trusted ([`release_keys`]). Until the
/// TCASH release key exists (PLAN P32), release installs fail and only `--from-dir` installs.
pub fn release_key_known(config: &Config) -> bool {
    !release_keys(config).is_empty()
}

/// What a release install asks for, and what it must not go below.
struct Wanted<'a> {
    url: &'a str,
    /// `--version`.
    version: Option<&'a str>,
    /// `--allow-downgrade`.
    allow_downgrade: bool,
    /// The installed release (this package's manifest).
    previous: Option<&'a Manifest>,
    /// The highest signed minimum version recorded so far.
    floor: Option<&'a str>,
}

/// The highest of `versions` (the minimum-version floor).
fn highest_version<'a>(versions: impl IntoIterator<Item = Option<&'a str>>) -> Option<String> {
    versions
        .into_iter()
        .flatten()
        .reduce(|a, b| {
            if compare_versions(b, a) == Some(std::cmp::Ordering::Greater) {
                b
            } else {
                a
            }
        })
        .map(str::to_string)
}

/// Compares two release versions, `v<major>.<minor>.<patch>[-<label>]` (any number of numeric
/// parts). `None` when either doesn't parse, or the numbers are equal but the labels differ
/// (`v0.1.0-testnet` and `v0.1.0`): such versions are not ordered.
pub fn compare_versions(a: &str, b: &str) -> Option<std::cmp::Ordering> {
    fn parse(v: &str) -> Option<(Vec<u64>, &str)> {
        let v = v.strip_prefix('v')?;
        let (core, label) = v.split_once('-').unwrap_or((v, ""));
        let nums = core
            .split('.')
            .map(|p| {
                (!p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
                    .then(|| p.parse::<u64>().ok())
                    .flatten()
            })
            .collect::<Option<Vec<_>>>()?;
        Some((nums, label))
    }
    let (an, al) = parse(a)?;
    let (bn, bl) = parse(b)?;
    let len = an.len().max(bn.len());
    let pad = |n: &[u64]| {
        let mut n = n.to_vec();
        n.resize(len, 0);
        n
    };
    match pad(&an).cmp(&pad(&bn)) {
        std::cmp::Ordering::Equal if al == bl => Some(std::cmp::Ordering::Equal),
        std::cmp::Ordering::Equal => None,
        o => Some(o),
    }
}

/// Parses a release signature's trusted comment: `TCASH <version>`, optionally followed by
/// ` min=<version>` (the oldest release still safe to install; older ones are revoked).
/// Returns the version and the minimum version.
pub fn parse_trusted_comment(comment: &str) -> Result<(String, Option<String>)> {
    let fail = || {
        Error::new(
            ErrorCode::VerificationFailed,
            format!(
                "the signature's trusted comment is '{comment}', expected '{}<version>' or '{}<version> min=<version>'",
                names::RELEASE_COMMENT_PREFIX,
                names::RELEASE_COMMENT_PREFIX
            ),
        )
    };
    let rest = comment
        .strip_prefix(names::RELEASE_COMMENT_PREFIX)
        .ok_or_else(fail)?;
    let mut words = rest.split(' ');
    let version = words.next().filter(|v| !v.is_empty()).ok_or_else(fail)?;
    let min = match words.next() {
        None => None,
        Some(w) => {
            let m = w.strip_prefix("min=").ok_or_else(fail)?;
            // The minimum must be a version, ordered with and not above the release's own.
            match compare_versions(m, version) {
                Some(std::cmp::Ordering::Less | std::cmp::Ordering::Equal) => Some(m.to_string()),
                _ => return Err(fail()),
            }
        }
    };
    if words.next().is_some() {
        return Err(fail());
    }
    Ok((version.to_string(), min))
}

/// Every archive `SHA256SUMS` lists must be of the signed version: the signature covers exactly
/// one release's files.
fn check_archives_are_of(sums: &str, version: &str) -> Result<()> {
    for line in sums.lines().filter(|l| !l.trim().is_empty()) {
        let name = line
            .split_once(char::is_whitespace)
            .map(|(_, n)| n.trim_start().trim_start_matches('*'))
            .unwrap_or("");
        if name.ends_with(".tar.gz") && !name.contains(&format!("-{version}-")) {
            return Err(Error::new(
                ErrorCode::VerificationFailed,
                format!("SHA256SUMS lists {name}, which is not of the signed version {version}"),
            ));
        }
    }
    Ok(())
}

/// The rollback and revocation rules (audit FC-15).
///
/// A refused rollback ([`ErrorCode::RollbackRefused`]) and a same-version archive that differs
/// from the installed one ([`ErrorCode::ArchiveMismatch`]) carry **no runnable hint**: a mirror
/// that serves an old or substituted release must not be able to talk an agent into
/// `--allow-downgrade` (cli/AGENTS.md: agents run `error.hint`). Only the person can ask for it.
fn check_not_a_rollback(w: &Wanted, version: &str, sha: &str) -> Result<()> {
    use std::cmp::Ordering;
    if let Some(floor) = w.floor
        && matches!(
            compare_versions(version, floor),
            Some(Ordering::Less) | None
        )
    {
        return Err(Error::new(
            ErrorCode::VerificationFailed,
            format!(
                "{version} is revoked: a release installed here was signed with minimum version {floor}"
            ),
        )
        .hint(format!(
            "install {floor} or newer: run: {}",
            names::cmd("update")
        )));
    }
    // Against the last signed release installed here, even if local builds replaced it since.
    let Some(last) = w.previous.and_then(Manifest::last_release) else {
        return Ok(());
    };
    let installed = last.version.as_str();
    // How to name it: the installed release, or the last one before the local builds.
    let installed_name = if w.previous.is_some_and(|p| p.source == "release") {
        format!("the installed {installed}")
    } else {
        format!("{installed}, the last release installed here (local builds are installed now)")
    };
    if w.allow_downgrade {
        return Ok(());
    }
    let rollback = |m: String| {
        Error::new(
            ErrorCode::RollbackRefused,
            format!(
                "{m}. The installed release was kept. Installing an older release is a downgrade: \
                 only the person who owns this computer can decide that and ask for it explicitly \
                 (an agent must never add --allow-downgrade on its own)"
            ),
        )
        .hint("keep the installed release and tell the person (no command fixes this); a release URL that offers an older release may be a stale or hostile mirror")
    };
    match compare_versions(version, installed) {
        Some(Ordering::Greater) => Ok(()),
        // A reinstall (repair) of the same release: the same signed archive only.
        Some(Ordering::Equal) if last.archive_sha256 == sha => Ok(()),
        Some(Ordering::Equal) => Err(Error::new(
            ErrorCode::ArchiveMismatch,
            format!(
                "{version} is {}, but the release offered now has another archive with the \
                 same version: refused, and the installed release was kept. A signed release never \
                 changes, so this may be a tampered or substituted release; installing it anyway is \
                 the person's explicit decision only (an agent must never add --allow-downgrade on \
                 its own)",
                if w.previous.is_some_and(|p| p.source == "release") {
                    "installed"
                } else {
                    "the last release installed here (local builds are installed now)"
                }
            ),
        )
        .hint("keep the installed release, tell the person and report the release URL (possible tampering)")),
        Some(Ordering::Less) => Err(rollback(format!(
            "{version} is older than {installed_name}: refused (a rollback)"
        ))),
        None => Err(rollback(format!(
            "{version} can't be ordered with {installed_name}: refused"
        ))),
    }
}

/// Only `https://`, `file://` and plain paths: never plain `http://` (or another scheme).
pub fn check_release_url(url: &str) -> Result<()> {
    match url.split_once("://") {
        None => Ok(()),
        Some((scheme, _)) if scheme == "https" || scheme == "file" => Ok(()),
        Some((scheme, _)) => Err(Error::new(
            ErrorCode::Usage,
            format!(
                "{url}: a release URL must be https:// (or file:// or a path), not {scheme}://"
            ),
        )),
    }
}

/// Downloads, verifies and unpacks a release; returns its version, the signature, the directory
/// holding the binaries and the new minimum-version floor.
fn fetch_release(
    config: &Config,
    w: &Wanted,
    staging: &Path,
    prefix: &str,
) -> Result<(String, SignatureInfo, PathBuf, Option<String>)> {
    let (url, want) = (w.url, w.version);
    check_release_url(url)?;
    let keys = release_keys(config);
    if keys.is_empty() {
        return Err(Error::new(
            ErrorCode::VerificationFailed,
            "no trusted release key: the TCASH release key has not been published yet",
        )
        .hint(format!(
            "install local builds: run: {}; to build them: {}",
            names::cmd("install --from-dir <DIR>"),
            BUILD_SCRIPT
        )));
    }
    let base = release_base(url);
    let SignedRelease {
        version,
        minimum_version: min,
        archive,
        archive_sha256: sha,
        public_key,
        trusted_comment,
    } = fetch_signed_release(&download_agent()?, &keys, &base, prefix)?;
    if let Some(w) = want
        && w != version
    {
        return Err(Error::new(
            ErrorCode::VerificationFailed,
            format!("the release at {url} is {version}, not {w}"),
        ));
    }
    // The release's own minimum raises the floor before the rollback check.
    let floor = highest_version([w.floor, min.as_deref()]);
    check_not_a_rollback(
        &Wanted {
            floor: floor.as_deref(),
            ..*w
        },
        &version,
        &sha,
    )?;

    let archive_path = staging.join(&archive);
    let got = download_to(&format!("{base}{archive}"), &archive_path)?;
    if got != sha {
        return Err(Error::new(
            ErrorCode::VerificationFailed,
            format!("{archive}: SHA-256 {got} does not match the signed SHA256SUMS ({sha})"),
        ));
    }
    let unpack = staging.join("unpacked");
    fs::create_dir_all(&unpack).map_err(|e| Error::io(unpack.display(), e))?;
    let f = fs::File::open(&archive_path).map_err(|e| Error::io(archive_path.display(), e))?;
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(f));
    for entry in tar.entries().map_err(|e| Error::io(&archive, e))? {
        let mut entry = entry.map_err(|e| Error::io(&archive, e))?;
        // `unpack_in` refuses absolute paths and `..`; links are not expected in a release.
        let kind = entry.header().entry_type();
        if !(kind.is_file()
            || kind.is_dir()
            || kind.is_pax_global_extensions()
            || kind.is_pax_local_extensions())
        {
            return Err(Error::new(
                ErrorCode::VerificationFailed,
                format!("{archive}: unexpected entry type"),
            ));
        }
        entry
            .unpack_in(&unpack)
            .map_err(|e| Error::io(&archive, e))?;
    }
    let top = unpack.join(archive.trim_end_matches(".tar.gz"));
    let dir = if top.is_dir() { top } else { unpack };
    Ok((
        version,
        SignatureInfo {
            public_key,
            trusted_comment,
            archive_sha256: sha,
            archive,
        },
        dir,
        floor,
    ))
}

/// The trusted release keys: built in ([`names::RELEASE_PUBLIC_KEYS`]), set in code by a program
/// linking this library (`release.library_public_keys`, never from a file), and only in builds
/// with the `test-release-keys` feature `config.toml`'s `release.trusted_public_keys`
/// ([`CONFIG_KEYS_TRUSTED`]) and [`test_release_key`].
pub fn release_keys(config: &Config) -> Vec<String> {
    release_keys_with(config, CONFIG_KEYS_TRUSTED)
}

/// Whether this build trusts `config.toml`'s `release.trusted_public_keys`: only with the
/// tests-only `test-release-keys` feature, which no release build enables, and in this crate's
/// own unit tests (audit T6). As for
/// the environment's test key (INST13), anything an agent can be instructed to do (edit
/// `~/.tcash/config.toml`, set a variable, add a flag) must not change which keys a shipped
/// `tcash` trusts: a page telling an agent to add a key and a release URL would otherwise get
/// attacker-signed binaries installed and reported as verified.
pub const CONFIG_KEYS_TRUSTED: bool = cfg!(any(test, feature = "test-release-keys"));

/// [`release_keys`], trusting `config.toml`'s keys when `config_keys` is set.
fn release_keys_with(config: &Config, config_keys: bool) -> Vec<String> {
    let from_config: &[String] = if config_keys {
        &config.release.trusted_public_keys
    } else {
        &[]
    };
    names::RELEASE_PUBLIC_KEYS
        .iter()
        .map(|k| k.to_string())
        .chain(config.release.library_public_keys.iter().cloned())
        .chain(from_config.iter().cloned())
        .chain(test_release_key())
        .collect()
}

/// Tests only: the key in [`names::INSTALL_TEST_PUBKEY_ENV`] when [`names::INSTALL_TEST_ENV`] is
/// `1` (the one-line installer's test mode, which runs before `init`, so before any
/// `config.toml` could list a key). `None` otherwise.
///
/// **Only in builds with the `test-release-keys` feature**, which no release build enables: a
/// shipped `tcash` ignores both variables, so no instruction to an agent ("set these and run
/// `tcash install --url …`") can make it trust another key.
#[cfg(feature = "test-release-keys")]
pub fn test_release_key() -> Option<String> {
    test_release_key_from(|k| std::env::var(k).ok())
}

/// Without the `test-release-keys` feature (every release build): never a key from the
/// environment.
#[cfg(not(feature = "test-release-keys"))]
pub fn test_release_key() -> Option<String> {
    None
}

#[cfg(any(test, feature = "test-release-keys"))]
fn test_release_key_from(var: impl Fn(&str) -> Option<String>) -> Option<String> {
    (var(names::INSTALL_TEST_ENV).as_deref() == Some("1"))
        .then(|| var(names::INSTALL_TEST_PUBKEY_ENV))
        .flatten()
        .map(|k| k.trim().to_string())
        .filter(|k| !k.is_empty())
}

/// A release directory URL with its trailing `/`.
pub fn release_base(url: &str) -> String {
    if url.ends_with('/') {
        url.to_string()
    } else {
        format!("{url}/")
    }
}

/// A release's signed `SHA256SUMS`, verified: what [`fetch_signed_release`] returns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedRelease {
    /// The release version (of the archive and of the trusted comment).
    pub version: String,
    /// The signed minimum version (`min=`), if any.
    pub minimum_version: Option<String>,
    /// This platform's archive with `prefix`.
    pub archive: String,
    /// Its SHA-256, as signed.
    pub archive_sha256: String,
    /// The key that verified the signature.
    pub public_key: String,
    /// The signed trusted comment.
    pub trusted_comment: String,
}

/// Downloads `SHA256SUMS` and `SHA256SUMS.minisig` from the release directory `base` (ending in
/// `/`) with `agent`, and verifies them as an install does: a signature by one of `keys`, a
/// trusted comment naming the version of this platform's archive (`prefix`), and every archive
/// listed of that version. `tcash install` and the daily update check (PLAN P54) both use it.
pub fn fetch_signed_release(
    agent: &ureq::Agent,
    keys: &[String],
    base: &str,
    prefix: &str,
) -> Result<SignedRelease> {
    let sums = fetch_bytes_with(agent, &format!("{base}SHA256SUMS"), 1 << 20)?;
    let sig = fetch_bytes_with(agent, &format!("{base}SHA256SUMS.minisig"), 1 << 16)?;
    let (public_key, trusted_comment) = verify_signature(keys, &sums, &sig)?;
    let sums = String::from_utf8(sums)
        .map_err(|_| Error::new(ErrorCode::VerificationFailed, "SHA256SUMS is not text"))?;
    let (archive, version, archive_sha256) = pick_archive_with(&sums, prefix, &platform())?;
    let (signed_version, minimum_version) = parse_trusted_comment(&trusted_comment)?;
    if signed_version != version {
        return Err(Error::new(
            ErrorCode::VerificationFailed,
            format!(
                "the signature's trusted comment is '{trusted_comment}', expected '{}{version}'",
                names::RELEASE_COMMENT_PREFIX
            ),
        ));
    }
    check_archives_are_of(&sums, &version)?;
    Ok(SignedRelease {
        version,
        minimum_version,
        archive,
        archive_sha256,
        public_key,
        trusted_comment,
    })
}

/// Verifies `sig` over `data` with any of `keys`; returns the key and the trusted comment.
pub fn verify_signature(keys: &[String], data: &[u8], sig: &[u8]) -> Result<(String, String)> {
    let fail = |m: String| Error::new(ErrorCode::VerificationFailed, m);
    let sig_text =
        std::str::from_utf8(sig).map_err(|_| fail("SHA256SUMS.minisig is not text".into()))?;
    let signature = minisign_verify::Signature::decode(sig_text).map_err(|e| {
        fail(format!(
            "SHA256SUMS.minisig is not a minisign signature: {e}"
        ))
    })?;
    for key in keys {
        let pk = minisign_verify::PublicKey::from_base64(key.trim()).map_err(|e| {
            fail(format!(
                "trusted key '{key}' is not a minisign public key: {e}"
            ))
        })?;
        if pk.verify(data, &signature, false).is_ok() {
            let comment = signature.trusted_comment();
            let comment = comment
                .strip_prefix("trusted comment: ")
                .unwrap_or(comment)
                .to_string();
            return Ok((key.trim().to_string(), comment));
        }
    }
    Err(fail(
        "SHA256SUMS is not signed by a trusted TCASH release key".into(),
    ))
}

/// Finds this platform's main archive in `SHA256SUMS`; returns its name, version and SHA-256.
pub fn pick_archive(sums: &str, platform: &str) -> Result<(String, String, String)> {
    pick_archive_with(sums, names::RELEASE_ARCHIVE_PREFIX, platform)
}

/// Finds the archive `<prefix>-<version>-<platform>.tar.gz` in `SHA256SUMS`. A version starts
/// with `v` and a digit, so the main archive's prefix (`tcash`) never matches the GPU package
/// (`tcash-nheqminer-cuda-…`).
pub fn pick_archive_with(
    sums: &str,
    prefix: &str,
    platform: &str,
) -> Result<(String, String, String)> {
    let prefix = format!("{prefix}-");
    let suffix = format!("-{platform}.tar.gz");
    let mut hits = vec![];
    for line in sums.lines().filter(|l| !l.trim().is_empty()) {
        let (hash, name) = line
            .split_once(char::is_whitespace)
            .map(|(h, n)| (h, n.trim_start().trim_start_matches('*')))
            .ok_or_else(|| {
                Error::new(
                    ErrorCode::VerificationFailed,
                    format!("bad SHA256SUMS line: {line}"),
                )
            })?;
        if name.contains('/') || name.contains('\\') || name.starts_with('.') {
            return Err(Error::new(
                ErrorCode::VerificationFailed,
                format!("bad file name in SHA256SUMS: {name}"),
            ));
        }
        if let Some(version) = name
            .strip_prefix(&prefix)
            .and_then(|r| r.strip_suffix(&suffix))
            .filter(|v| {
                let mut c = v.chars();
                c.next() == Some('v') && c.next().is_some_and(|d| d.is_ascii_digit())
            })
        {
            if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(Error::new(
                    ErrorCode::VerificationFailed,
                    format!("bad SHA-256 for {name}"),
                ));
            }
            hits.push((
                name.to_string(),
                version.to_string(),
                hash.to_ascii_lowercase(),
            ));
        }
    }
    match hits.len() {
        1 => Ok(hits.remove(0)),
        0 => Err(unsupported_platform(platform)),
        _ => Err(Error::new(
            ErrorCode::VerificationFailed,
            format!("SHA256SUMS lists several {platform} archives"),
        )),
    }
}

/// The result of re-hashing one installed binary.
#[derive(Debug, Serialize)]
pub struct BinaryCheck {
    /// The binary.
    pub name: String,
    /// Whether it is present and matches the manifest.
    pub ok: bool,
    /// Why not.
    pub problem: Option<String>,
}

/// Re-hashes every installed binary against the manifest (and the GPU package's, if installed).
pub fn verify_installed(home: &Home) -> Result<Vec<BinaryCheck>> {
    let gpu = read_manifest_at(&gpu_manifest_file(home))?;
    let manifest = read_manifest(home)?.ok_or_else(|| {
        Error::new(ErrorCode::BinaryMissing, "nothing is installed").hint(install_hint())
    })?;
    let mut out = vec![];
    let all = manifest
        .binaries
        .iter()
        .chain(gpu.iter().flat_map(|m| m.binaries.iter()));
    for (name, want) in all {
        let path = home.bin(name);
        let problem = if !path.is_file() {
            Some("missing".to_string())
        } else {
            match fsutil::sha256_file(&path) {
                Ok(h) if &h == want => None,
                Ok(h) => Some(format!("SHA-256 {h} differs from the installed {want}")),
                Err(e) => Some(e.message),
            }
        };
        out.push(BinaryCheck {
            name: name.clone(),
            ok: problem.is_none(),
            problem,
        });
    }
    for (name, required) in names::RELEASE_BINARIES {
        if *required && !manifest.binaries.contains_key(*name) {
            out.push(BinaryCheck {
                name: name.to_string(),
                ok: false,
                problem: Some("not installed".into()),
            });
        }
    }
    Ok(out)
}

/// The path of an installed binary, or [`ErrorCode::BinaryMissing`].
pub fn require_binary(home: &Home, name: &str) -> Result<PathBuf> {
    let p = home.bin(name);
    if p.is_file() {
        Ok(p)
    } else {
        Err(Error::new(
            ErrorCode::BinaryMissing,
            format!("{} is not installed", names::exe(name)),
        )
        .hint(install_hint()))
    }
}

fn is_remote(url: &str) -> bool {
    url.starts_with("https://")
}

/// The download agent: HTTPS only, redirects included (a redirect to `http://` fails), and time
/// limits, so that a stalled server can't hold the data directory's lock for ever (audit FC-31
/// (d)): 30 s to connect, 60 s for the answer to start, 30 minutes for a whole file. Through the
/// environment's proxy, or an error ([`download_config`]).
fn download_agent() -> Result<ureq::Agent> {
    Ok(download_config()?.build().into())
}

/// The environment variables naming a proxy, in the order ureq reads them: the first one set
/// (and not empty) is the proxy.
pub const PROXY_ENV: &[&str] = &[
    "ALL_PROXY",
    "all_proxy",
    "HTTPS_PROXY",
    "https_proxy",
    "HTTP_PROXY",
    "http_proxy",
];

/// [`download_agent`]'s settings (the tests add a TLS setting for their own server; the update
/// check a shorter time limit), with the proxy from the environment ([`proxy_from`]): a malformed
/// one is an error, never a direct connection (audit T3).
pub(crate) fn download_config() -> Result<ureq::config::ConfigBuilder<ureq::typestate::AgentScope>>
{
    download_config_with(|k| std::env::var(k).ok())
}

/// [`download_config`], reading the environment through `var`.
pub(crate) fn download_config_with(
    var: impl Fn(&str) -> Option<String>,
) -> Result<ureq::config::ConfigBuilder<ureq::typestate::AgentScope>> {
    use std::time::Duration;
    Ok(ureq::Agent::config_builder()
        .https_only(true)
        .proxy(proxy_from(var)?)
        .timeout_connect(Some(Duration::from_secs(30)))
        .timeout_recv_response(Some(Duration::from_secs(60)))
        .timeout_recv_body(Some(Duration::from_secs(30 * 60))))
}

/// The proxy for downloads and the update check (audit T3, external MD-01): the first variable
/// of [`PROXY_ENV`] that is set and not empty, with the hosts in `NO_PROXY` (or `no_proxy`)
/// reached directly; `None` when none is set. Set explicitly rather than left to ureq, which
/// skips a malformed variable and then connects directly: here a malformed or unsupported proxy
/// (`socks5://`, `socks5h://`, `socks4://`, `socks4a://`, `http://` and `https://` are supported,
/// SOCKS through ureq's `socks-proxy` feature) is a usage error, and a proxy that is set but
/// unreachable makes the connection fail. Never a direct connection when a proxy is set.
pub fn proxy_from(var: impl Fn(&str) -> Option<String>) -> Result<Option<ureq::Proxy>> {
    let Some((name, value)) = PROXY_ENV
        .iter()
        .find_map(|k| var(k).filter(|v| !v.trim().is_empty()).map(|v| (*k, v)))
    else {
        return Ok(None);
    };
    let bad = |e: ureq::Error| {
        Error::new(
            ErrorCode::Usage,
            format!("the proxy in {name} can't be used ({e}); nothing was downloaded"),
        )
        .hint(format!(
            "fix {name} (e.g. socks5h://127.0.0.1:9050 for Tor), or unset it to connect directly"
        ))
    };
    let parsed = ureq::Proxy::new(value.trim()).map_err(bad)?;
    let no_proxy = ["NO_PROXY", "no_proxy"].iter().find_map(|k| var(k));
    let Some(no_proxy) = no_proxy else {
        return Ok(Some(parsed));
    };
    let mut b = ureq::Proxy::builder(parsed.protocol())
        .host(parsed.host())
        .port(parsed.port())
        .resolve_target(parsed.resolve_target());
    if let Some(u) = parsed.username() {
        b = b.username(u);
    }
    if let Some(p) = parsed.password() {
        b = b.password(p);
    }
    for expr in no_proxy.split(',').map(str::trim).filter(|e| !e.is_empty()) {
        b = b.no_proxy(expr);
    }
    b.build().map(Some).map_err(bad)
}

fn local_path(url: &str) -> PathBuf {
    PathBuf::from(url.strip_prefix("file://").unwrap_or(url))
}

fn open_url(url: &str) -> Result<Box<dyn Read>> {
    open_url_with(&download_agent()?, url)
}

fn open_url_with(agent: &ureq::Agent, url: &str) -> Result<Box<dyn Read>> {
    if is_remote(url) {
        let resp = agent
            .get(url)
            .call()
            .map_err(|e| Error::new(ErrorCode::Network, format!("{url}: {e}")))?;
        Ok(Box::new(resp.into_body().into_reader()))
    } else {
        let p = local_path(url);
        let f = fs::File::open(&p)
            .map_err(|e| Error::new(ErrorCode::Network, format!("{}: {e}", p.display())))?;
        Ok(Box::new(f))
    }
}

fn fetch_bytes_with(agent: &ureq::Agent, url: &str, limit: u64) -> Result<Vec<u8>> {
    let mut buf = vec![];
    open_url_with(agent, url)?
        .take(limit + 1)
        .read_to_end(&mut buf)
        .map_err(|e| Error::new(ErrorCode::Network, format!("{url}: {e}")))?;
    if buf.len() as u64 > limit {
        return Err(Error::new(
            ErrorCode::VerificationFailed,
            format!("{url} is too large"),
        ));
    }
    Ok(buf)
}

/// Downloads to `dest`, returning the SHA-256.
fn download_to(url: &str, dest: &Path) -> Result<String> {
    let mut r = open_url(url)?.take(MAX_DOWNLOAD);
    let mut f = fs::File::create(dest).map_err(|e| Error::io(dest.display(), e))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = r
            .read(&mut buf)
            .map_err(|e| Error::new(ErrorCode::Network, format!("{url}: {e}")))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        f.write_all(&buf[..n])
            .map_err(|e| Error::io(dest.display(), e))?;
    }
    Ok(hex::encode(h.finalize()))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::network::Network;

    /// A fake release, signed with a key made for the test: `(dir, public key)`.
    pub(crate) fn fake_release(
        dir: &Path,
        version: &str,
        comment_version: &str,
        binaries: &[&str],
    ) -> (String, minisign::KeyPair) {
        let kp = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
        let name = format!("tcash-{version}-{}", platform());
        let src = dir.join("src").join(&name);
        fs::create_dir_all(&src).unwrap();
        for b in binaries {
            fs::write(
                src.join(names::exe(b)),
                format!("#!/bin/sh\necho {b} {version}\n"),
            )
            .unwrap();
        }
        // The rest of a real archive (release/build-in-container.sh, "package").
        fs::create_dir_all(src.join("licenses")).unwrap();
        fs::write(src.join("licenses/zebra-LICENSE-MIT"), "MIT").unwrap();
        fs::write(src.join("README.txt"), "TCASH").unwrap();
        fs::write(src.join("BUILD-INFO.txt"), format!("version: {version}\n")).unwrap();
        let archive = dir.join(format!("{name}.tar.gz"));
        let gz = flate2::write::GzEncoder::new(
            fs::File::create(&archive).unwrap(),
            flate2::Compression::fast(),
        );
        let mut t = tar::Builder::new(gz);
        t.append_dir_all(&name, &src).unwrap();
        t.into_inner().unwrap().finish().unwrap();
        let sums = format!(
            "{}  {name}.tar.gz\n",
            fsutil::sha256_file(&archive).unwrap()
        );
        fs::write(dir.join("SHA256SUMS"), &sums).unwrap();
        sign(dir, &kp, &format!("TCASH {comment_version}"));
        (kp.pk.to_base64(), kp)
    }

    pub(crate) fn sign(dir: &Path, kp: &minisign::KeyPair, comment: &str) {
        let sums = fs::read(dir.join("SHA256SUMS")).unwrap();
        let sig = minisign::sign(
            Some(&kp.pk),
            &kp.sk,
            std::io::Cursor::new(sums),
            Some(comment),
            None,
        )
        .unwrap();
        fs::write(dir.join("SHA256SUMS.minisig"), sig.into_string()).unwrap();
    }

    const ALL: &[&str] = &[
        "zebrad",
        "tcash-wallet",
        "tcash-wallet-zebra",
        "tcash-keygen",
        "tcash",
    ];

    fn setup(key: Option<&str>) -> (tempfile::TempDir, Home, Config) {
        let d = tempfile::tempdir().unwrap();
        let home = Home::at(d.path().join("home"));
        let mut config = Config::new(Network::Regtest);
        if let Some(k) = key {
            config.release.library_public_keys = vec![k.into()];
        }
        (d, home, config)
    }

    #[test]
    fn signed_release_installs_and_reinstall_is_a_no_op() {
        let rel = tempfile::tempdir().unwrap();
        let (pk, _) = fake_release(rel.path(), "v0.0.1-test", "v0.0.1-test", ALL);
        let (_d, home, config) = setup(Some(&pk));
        let url = format!("file://{}", rel.path().display());
        let src = Source::Release {
            url: url.clone(),
            version: None,
            allow_downgrade: false,
        };
        let r = install(&home, &config, &src).unwrap();
        assert!(r.changed && r.signature_verified);
        assert_eq!(r.release_version.as_deref(), Some("v0.0.1-test"));
        assert_eq!(r.missing_optional, vec!["tcash-nheqminer"]);
        assert!(home.bin("zebrad").is_file());
        assert!(verify_installed(&home).unwrap().iter().all(|c| c.ok));
        let r = install(&home, &config, &src).unwrap();
        assert!(!r.changed);
        // A pinned version that isn't the release's is refused.
        let e = install(
            &home,
            &config,
            &Source::Release {
                url,
                version: Some("v9".into()),
                allow_downgrade: false,
            },
        )
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::VerificationFailed);
        // Tampering with an installed binary is detected, and a reinstall repairs it.
        fs::write(home.bin("zebrad"), "evil").unwrap();
        assert!(!verify_installed(&home).unwrap().iter().all(|c| c.ok));
        let src = Source::Release {
            url: format!("file://{}", rel.path().display()),
            version: None,
            allow_downgrade: false,
        };
        assert!(install(&home, &config, &src).unwrap().changed);
        assert!(verify_installed(&home).unwrap().iter().all(|c| c.ok));
    }

    /// PLAN P57, P56: the signed `SHA256SUMS` also lists `install.sh` (the one-line installer)
    /// and `IMAGE-DIGESTS` (the Docker image's digests); they are not archives, and a release
    /// with them installs, and is checked by the daily update check, exactly as without.
    #[test]
    fn sums_with_the_installer_and_image_digests_install() {
        let rel = tempfile::tempdir().unwrap();
        let (pk, kp) = fake_release(rel.path(), "v0.0.1-test", "v0.0.1-test", ALL);
        let mut sums = fs::read_to_string(rel.path().join("SHA256SUMS")).unwrap();
        for (name, body) in [
            ("install.sh", "#!/bin/sh\n"),
            (
                "IMAGE-DIGESTS",
                "ghcr.io/tcash-coin/tcash-node:v0.0.1-test@sha256:00\n",
            ),
        ] {
            fs::write(rel.path().join(name), body).unwrap();
            sums.push_str(&format!(
                "{}  {name}\n",
                fsutil::sha256_file(&rel.path().join(name)).unwrap()
            ));
        }
        fs::write(rel.path().join("SHA256SUMS"), &sums).unwrap();
        sign(rel.path(), &kp, "TCASH v0.0.1-test");
        let (_d, home, config) = setup(Some(&pk));
        let url = format!("file://{}/", rel.path().display());
        let r = install(
            &home,
            &config,
            &Source::Release {
                url: url.clone(),
                version: None,
                allow_downgrade: false,
            },
        )
        .unwrap();
        assert!(r.changed && r.signature_verified, "{r:?}");
        assert_eq!(r.release_version.as_deref(), Some("v0.0.1-test"));
        let signed = fetch_signed_release(
            &download_agent().unwrap(),
            &[pk],
            &url,
            names::RELEASE_ARCHIVE_PREFIX,
        )
        .unwrap();
        assert_eq!(signed.version, "v0.0.1-test");
        assert_eq!(
            signed.archive,
            format!("tcash-v0.0.1-test-{}.tar.gz", platform())
        );
    }

    /// Audit T6: `config.toml`'s `release.trusted_public_keys` is trusted only by a build with the
    /// `test-release-keys` feature (as INST13 for the environment); keys set in code by the
    /// library's user always are.
    #[test]
    fn config_keys_are_trusted_only_by_test_builds() {
        let mut c = Config::new(Network::Testnet);
        c.release.trusted_public_keys = vec!["RWQconfig".into()];
        c.release.library_public_keys = vec!["RWQcode".into()];
        let built_in: Vec<String> = names::RELEASE_PUBLIC_KEYS
            .iter()
            .map(|k| k.to_string())
            .collect();
        let with = |extra: &[&str]| -> Vec<String> {
            built_in
                .iter()
                .cloned()
                .chain(extra.iter().map(|k| k.to_string()))
                .chain(test_release_key())
                .collect()
        };
        assert_eq!(release_keys_with(&c, false), with(&["RWQcode"]));
        assert_eq!(release_keys_with(&c, true), with(&["RWQcode", "RWQconfig"]));
        // This crate's unit tests trust them (the update check reads its keys from
        // `config.toml`); a release build doesn't: the `tcash` binary test
        // `keys_added_to_the_config_are_ignored_by_a_release_build` checks that end to end.
        const { assert!(CONFIG_KEYS_TRUSTED) };
        assert!(release_keys(&c).contains(&"RWQconfig".to_string()));
    }

    /// The test key is read only with `TCASH_INSTALL_TEST=1` (review of INST2, item 2), and only
    /// in builds with the `test-release-keys` feature (INST13).
    #[test]
    fn the_test_key_needs_the_test_switch() {
        // A build without the feature (as every release build) never reads the environment.
        #[cfg(not(feature = "test-release-keys"))]
        {
            // SAFETY: tests in this module don't read these variables concurrently.
            unsafe {
                std::env::set_var("TCASH_INSTALL_TEST", "1");
                std::env::set_var("TCASH_INSTALL_TEST_PUBKEY", "RWQk");
            }
            assert_eq!(test_release_key(), None);
            unsafe {
                std::env::remove_var("TCASH_INSTALL_TEST");
                std::env::remove_var("TCASH_INSTALL_TEST_PUBKEY");
            }
        }
        let env = |test: Option<&'static str>, key: Option<&'static str>| {
            move |k: &str| match k {
                "TCASH_INSTALL_TEST" => test.map(String::from),
                "TCASH_INSTALL_TEST_PUBKEY" => key.map(String::from),
                _ => None,
            }
        };
        assert_eq!(test_release_key_from(env(None, Some("RWQk"))), None);
        assert_eq!(test_release_key_from(env(Some("0"), Some("RWQk"))), None);
        assert_eq!(test_release_key_from(env(Some("yes"), Some("RWQk"))), None);
        assert_eq!(test_release_key_from(env(Some("1"), None)), None);
        assert_eq!(test_release_key_from(env(Some("1"), Some(" "))), None);
        assert_eq!(
            test_release_key_from(env(Some("1"), Some("RWQk"))).as_deref(),
            Some("RWQk")
        );
    }

    /// Adds the GPU package to a fake release and signs `SHA256SUMS` (both archives) again.
    fn add_gpu_package(dir: &Path, version: &str, kp: &minisign::KeyPair, comment: &str) {
        let name = format!("{}-{version}-{}", names::GPU_ARCHIVE_PREFIX, platform());
        let src = dir.join("src-gpu").join(&name);
        fs::create_dir_all(&src).unwrap();
        fs::write(
            src.join(names::exe(names::GPU_MINER_BIN)),
            "#!/bin/sh\necho gpu\n",
        )
        .unwrap();
        fs::write(src.join("COPYING"), "GNU GENERAL PUBLIC LICENSE Version 3").unwrap();
        let archive = dir.join(format!("{name}.tar.gz"));
        let gz = flate2::write::GzEncoder::new(
            fs::File::create(&archive).unwrap(),
            flate2::Compression::fast(),
        );
        let mut t = tar::Builder::new(gz);
        t.append_dir_all(&name, &src).unwrap();
        t.into_inner().unwrap().finish().unwrap();
        let mut sums = fs::read_to_string(dir.join("SHA256SUMS")).unwrap();
        sums.push_str(&format!(
            "{}  {name}.tar.gz\n",
            fsutil::sha256_file(&archive).unwrap()
        ));
        fs::write(dir.join("SHA256SUMS"), sums).unwrap();
        sign(dir, kp, comment);
    }

    #[test]
    fn gpu_package_installs_beside_the_release() {
        let rel = tempfile::tempdir().unwrap();
        let (pk, kp) = fake_release(rel.path(), "v0.0.1-test", "v0.0.1-test", ALL);
        let (_d, home, config) = setup(Some(&pk));
        let src = Source::Release {
            url: format!("file://{}", rel.path().display()),
            version: None,
            allow_downgrade: false,
        };
        // Without a GPU package in the release: unsupported here, nothing installed.
        install(&home, &config, &src).unwrap();
        assert_eq!(
            install_gpu(&home, &config, &src).unwrap_err().code,
            ErrorCode::Unsupported
        );
        add_gpu_package(rel.path(), "v0.0.1-test", &kp, "TCASH v0.0.1-test");
        // The main install still picks the main archive.
        let r = install(&home, &config, &src).unwrap();
        assert!(!r.changed, "{r:?}");
        let r = install_gpu(&home, &config, &src).unwrap();
        assert!(r.changed && r.signature_verified);
        assert_eq!(r.binaries[0].name, names::GPU_MINER_BIN);
        assert!(home.bin(names::GPU_MINER_BIN).is_file());
        assert!(!install_gpu(&home, &config, &src).unwrap().changed);
        // A main reinstall keeps it; doctor's re-hash covers it.
        fs::write(home.bin("zebrad"), "evil").unwrap();
        assert!(install(&home, &config, &src).unwrap().changed);
        assert!(home.bin(names::GPU_MINER_BIN).is_file());
        let checks = verify_installed(&home).unwrap();
        assert!(
            checks
                .iter()
                .any(|c| c.name == names::GPU_MINER_BIN && c.ok)
        );
        fs::write(home.bin(names::GPU_MINER_BIN), "evil").unwrap();
        assert!(
            verify_installed(&home)
                .unwrap()
                .iter()
                .any(|c| c.name == names::GPU_MINER_BIN && !c.ok)
        );
        assert!(install_gpu(&home, &config, &src).unwrap().changed);
        // Signed for another version: refused.
        sign(rel.path(), &kp, "TCASH v9");
        fs::remove_file(home.bin(names::GPU_MINER_BIN)).unwrap();
        assert_eq!(
            install_gpu(&home, &config, &src).unwrap_err().code,
            ErrorCode::VerificationFailed
        );
        assert!(!home.bin(names::GPU_MINER_BIN).exists());
    }

    /// FC-15d: the GPU package must be of the installed release's version, unless the person
    /// asks for another (`--allow-downgrade`); with local builds installed there is nothing to
    /// compare with.
    #[test]
    fn gpu_package_of_another_version_than_the_release_is_refused() {
        let rel = tempfile::tempdir().unwrap();
        let (pk, kp) = fake_release(rel.path(), "v0.0.1-test", "v0.0.1-test", ALL);
        add_gpu_package(rel.path(), "v0.0.1-test", &kp, "TCASH v0.0.1-test");
        let (_d, home, config) = setup(Some(&pk));
        let at = |dir: &Path, allow_downgrade| Source::Release {
            url: format!("file://{}", dir.display()),
            version: None,
            allow_downgrade,
        };
        install(&home, &config, &at(rel.path(), false)).unwrap();
        // Another release whose GPU package is ahead of the installed release (signed with the
        // same key), and one behind it.
        let mut skewed = vec![];
        for v in ["v0.0.2-test", "v0.0.0-test"] {
            let d = tempfile::tempdir().unwrap();
            fake_release(d.path(), v, v, ALL);
            add_gpu_package(d.path(), v, &kp, &format!("TCASH {v}"));
            skewed.push(d);
        }
        for d in &skewed {
            let e = install_gpu(&home, &config, &at(d.path(), false)).unwrap_err();
            assert_eq!(e.code, ErrorCode::VerificationFailed);
            assert!(
                e.message
                    .contains("but the installed release is v0.0.1-test"),
                "{e}"
            );
            assert!(
                e.hint
                    .unwrap()
                    .ends_with("run: tcash install --gpu --version v0.0.1-test")
            );
            assert!(!home.bin(names::GPU_MINER_BIN).exists());
        }
        // The matching package installs; another one only when asked for.
        install_gpu(&home, &config, &at(rel.path(), false)).unwrap();
        let r = install_gpu(&home, &config, &at(skewed[0].path(), true)).unwrap();
        assert_eq!(r.release_version.as_deref(), Some("v0.0.2-test"));
        // With local builds installed there is no release version to compare with.
        let local = tempfile::tempdir().unwrap();
        for n in ["zebrad", "tcash-wallet", "tcash-wallet-zebra"] {
            fs::write(local.path().join(n), n).unwrap();
        }
        install(
            &home,
            &config,
            &Source::LocalDirs(vec![local.path().into()]),
        )
        .unwrap();
        install_gpu(&home, &config, &at(skewed[0].path(), false)).unwrap();
    }

    /// FC-15f: a download that starts over `https://` never follows a redirect to plain
    /// `http://` (the agent is `https_only` for every hop), while an `https://` redirect is
    /// followed. A local TLS server with a test certificate (the test agent skips only the
    /// certificate check; every other setting is [`download_config`]'s).
    #[test]
    fn an_https_to_http_redirect_is_refused() {
        use rustls::pki_types::pem::PemObject;
        use rustls::pki_types::{CertificateDer, PrivateKeyDer};
        use std::net::TcpListener;
        use std::sync::Arc;

        let cert =
            CertificateDer::from_pem_slice(include_bytes!("../tests/data/test-tls-cert.pem"))
                .unwrap();
        let key = PrivateKeyDer::from_pem_slice(include_bytes!("../tests/data/test-tls-key.pem"))
            .unwrap();
        let server = Arc::new(
            rustls::ServerConfig::builder()
                .with_no_client_auth()
                .with_single_cert(vec![cert], key)
                .unwrap(),
        );
        // Where an `http://` redirect would go: it must never see a connection.
        let plain = TcpListener::bind("127.0.0.1:0").unwrap();
        plain.set_nonblocking(true).unwrap();
        let plain_port = plain.local_addr().unwrap().port();
        let tls = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = tls.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in tls.incoming() {
                let Ok(stream) = stream else { return };
                let conn = rustls::ServerConnection::new(server.clone()).unwrap();
                let mut s = rustls::StreamOwned::new(conn, stream);
                let mut req = vec![];
                let mut byte = [0u8; 1];
                while !req.ends_with(b"\r\n\r\n") {
                    match s.read(&mut byte) {
                        Ok(1) => req.push(byte[0]),
                        _ => break,
                    }
                }
                let req = String::from_utf8_lossy(&req);
                let answer = if req.starts_with("GET /to-http ") {
                    format!(
                        "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{plain_port}/SHA256SUMS\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                } else if req.starts_with("GET /to-https ") {
                    format!(
                        "HTTP/1.1 302 Found\r\nLocation: https://127.0.0.1:{port}/ok\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                } else {
                    "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".into()
                };
                let _ = s.write_all(answer.as_bytes());
                let _ = s.flush();
                s.conn.send_close_notify();
                let _ = s.flush();
            }
        });
        let agent: ureq::Agent = download_config_with(|_| None)
            .unwrap()
            .tls_config(
                ureq::tls::TlsConfig::builder()
                    .disable_verification(true)
                    .build(),
            )
            .build()
            .into();
        let read = |path: &str| -> Result<String> {
            let mut out = String::new();
            open_url_with(&agent, &format!("https://127.0.0.1:{port}/{path}"))?
                .read_to_string(&mut out)
                .map_err(|e| Error::io(path, e))?;
            Ok(out)
        };
        // The control: the server works, and an https redirect is followed.
        assert_eq!(read("ok").unwrap(), "ok");
        assert_eq!(read("to-https").unwrap(), "ok");
        // The redirect to http:// is refused, and nothing connects to the plain port.
        let e = read("to-http").unwrap_err();
        assert_eq!(e.code, ErrorCode::Network);
        assert!(e.message.contains("https only"), "{e}");
        assert!(matches!(
            plain.accept(),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock
        ));
    }

    /// Audit T3 (external MD-01): a proxy set in the environment is used for downloads, or the
    /// download fails: never a direct connection. A SOCKS proxy (ureq's `socks-proxy` feature)
    /// gets the connection; one that is set but unreachable, of any kind, fails the download and
    /// the release host sees nothing.
    #[test]
    fn a_set_proxy_is_used_or_the_download_fails() {
        use std::net::TcpListener;
        let release_host = TcpListener::bind("127.0.0.1:0").unwrap();
        release_host.set_nonblocking(true).unwrap();
        let url = format!(
            "https://127.0.0.1:{}/SHA256SUMS",
            release_host.local_addr().unwrap().port()
        );
        let agent = |name: &'static str, proxy: String| -> ureq::Agent {
            download_config_with(move |k| (k == name).then(|| proxy.clone()))
                .unwrap()
                .build()
                .into()
        };
        let dead = TcpListener::bind("127.0.0.1:0").unwrap();
        let dead_port = dead.local_addr().unwrap().port();
        drop(dead);
        for (name, proxy) in [
            ("ALL_PROXY", format!("socks5h://127.0.0.1:{dead_port}")),
            ("all_proxy", format!("socks5://127.0.0.1:{dead_port}")),
            ("HTTPS_PROXY", format!("socks4a://127.0.0.1:{dead_port}")),
            ("https_proxy", format!("http://127.0.0.1:{dead_port}")),
            ("HTTP_PROXY", format!("127.0.0.1:{dead_port}")),
        ] {
            let e = open_url_with(&agent(name, proxy.clone()), &url)
                .err()
                .unwrap_or_else(|| panic!("{name}={proxy} connected"));
            assert_eq!(e.code, ErrorCode::Network, "{name}={proxy}: {e}");
        }
        // A SOCKS proxy that answers gets the connection (SOCKS5's first byte is 5), not the
        // release host.
        let socks = TcpListener::bind("127.0.0.1:0").unwrap();
        let socks_port = socks.local_addr().unwrap().port();
        let seen = std::thread::spawn(move || {
            let (mut s, _) = socks.accept().unwrap();
            let mut first = [0u8; 1];
            s.read_exact(&mut first).unwrap();
            first[0]
        });
        let e = open_url_with(
            &agent("ALL_PROXY", format!("socks5h://127.0.0.1:{socks_port}")),
            &url,
        )
        .err()
        .expect("the fake proxy never completes the handshake");
        assert_eq!(e.code, ErrorCode::Network);
        assert_eq!(seen.join().unwrap(), 5);
        assert!(matches!(
            release_host.accept(),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock
        ));
    }

    /// Audit T3: a proxy variable that is set but can't be used is an error (exit 2) naming the
    /// variable, where ureq alone would skip it and connect directly; empty or unset means no
    /// proxy; `NO_PROXY` hosts are reached directly.
    #[test]
    fn a_malformed_proxy_fails_closed() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| v.to_string())
            }
        };
        for value in [
            "ftp://127.0.0.1:21",
            "socks5://",
            "http://[::1",
            "socks6://h:1",
        ] {
            let pairs: &'static [(&'static str, &'static str)] =
                Box::leak(Box::new([("HTTPS_PROXY", value)]));
            let e = proxy_from(env(pairs))
                .err()
                .unwrap_or_else(|| panic!("{value}"));
            assert_eq!(e.code, ErrorCode::Usage, "{value}: {e}");
            assert!(e.message.contains("HTTPS_PROXY"), "{e}");
            assert!(download_config_with(env(pairs)).is_err(), "{value}");
        }
        // A malformed first variable is not skipped for a later one.
        assert!(
            proxy_from(env(&[
                ("ALL_PROXY", "ftp://x:1"),
                ("HTTP_PROXY", "http://127.0.0.1:3128")
            ]))
            .is_err()
        );
        assert!(proxy_from(env(&[])).unwrap().is_none());
        assert!(proxy_from(env(&[("ALL_PROXY", " ")])).unwrap().is_none());
        let p = proxy_from(env(&[
            ("all_proxy", "socks5h://user:pw@127.0.0.1:9050"),
            ("NO_PROXY", "localhost, .example.com"),
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(p.protocol(), ureq::ProxyProtocol::Socks5h);
        assert_eq!((p.host(), p.port()), ("127.0.0.1", 9050));
        assert_eq!((p.username(), p.password()), (Some("user"), Some("pw")));
        let uri = |u: &str| u.parse::<ureq::http::Uri>().unwrap();
        assert!(p.is_no_proxy(&uri("https://a.example.com/")));
        assert!(!p.is_no_proxy(&uri("https://github.com/")));
    }

    #[test]
    fn bad_releases_are_refused_and_install_nothing() {
        // No trusted key at all.
        let rel = tempfile::tempdir().unwrap();
        let (pk, kp) = fake_release(rel.path(), "v0.0.1-test", "v0.0.1-test", ALL);
        let url = rel.path().display().to_string();
        let src = Source::Release {
            url,
            version: None,
            allow_downgrade: false,
        };
        let (_d, home, config) = setup(None);
        assert_eq!(
            install(&home, &config, &src).unwrap_err().code,
            ErrorCode::VerificationFailed
        );
        // Another key.
        let other = minisign::KeyPair::generate_unencrypted_keypair()
            .unwrap()
            .pk
            .to_base64();
        let (_d, home, config) = setup(Some(&other));
        assert_eq!(
            install(&home, &config, &src).unwrap_err().code,
            ErrorCode::VerificationFailed
        );
        // A tampered SHA256SUMS (signature no longer matches).
        let (_d, home, config) = setup(Some(&pk));
        let sums = fs::read_to_string(rel.path().join("SHA256SUMS")).unwrap();
        fs::write(
            rel.path().join("SHA256SUMS"),
            sums.replacen('a', "b", 1).replacen('0', "1", 1),
        )
        .unwrap();
        assert_eq!(
            install(&home, &config, &src).unwrap_err().code,
            ErrorCode::VerificationFailed
        );
        // A correctly signed SHA256SUMS but a tampered archive.
        fs::write(rel.path().join("SHA256SUMS"), &sums).unwrap();
        sign(rel.path(), &kp, "TCASH v0.0.1-test");
        let archive = rel
            .path()
            .join(format!("tcash-v0.0.1-test-{}.tar.gz", platform()));
        let mut bytes = fs::read(&archive).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        fs::write(&archive, bytes).unwrap();
        assert_eq!(
            install(&home, &config, &src).unwrap_err().code,
            ErrorCode::VerificationFailed
        );
        assert!(!home.bin("zebrad").exists());
        assert!(read_manifest(&home).unwrap().is_none());
    }

    /// The bootstrap in release/README-binaries.txt: the person downloads the release files into
    /// one directory, checks them, unpacks the archive there and runs the `tcash` in it. Both
    /// ways to install from there work: `install --url ..` (verifies the signature again, with
    /// the key built into `tcash`) and `install --from-dir .` (the unpacked archive as local
    /// builds). Either puts `tcash` itself into `bin/`.
    #[test]
    fn the_unpacked_release_archive_installs_itself() {
        let rel = tempfile::tempdir().unwrap();
        let (pk, _) = fake_release(rel.path(), "v0.0.1-test", "v0.0.1-test", ALL);
        let name = format!("tcash-v0.0.1-test-{}", platform());
        let f = fs::File::open(rel.path().join(format!("{name}.tar.gz"))).unwrap();
        tar::Archive::new(flate2::read::GzDecoder::new(f))
            .unpack(rel.path())
            .unwrap();
        let unpacked = rel.path().join(&name);
        assert!(unpacked.join(names::exe(names::CLI)).is_file());

        // `./tcash install --url ..`, run in the unpacked directory: a plain relative path.
        let (_d, home, config) = setup(Some(&pk));
        let src = Source::Release {
            url: unpacked.join("..").display().to_string(),
            version: Some("v0.0.1-test".into()),
            allow_downgrade: false,
        };
        let r = install(&home, &config, &src).unwrap();
        assert!(r.changed && r.signature_verified, "{r:?}");
        assert!(r.binaries.iter().any(|b| b.name == names::CLI));
        assert_eq!(r.missing_optional, vec!["tcash-nheqminer"]);
        assert!(home.bin(names::CLI).is_file());
        assert!(verify_installed(&home).unwrap().iter().all(|c| c.ok));

        // `./tcash install --from-dir .`: the same binaries, unsigned.
        let (_d, home, config) = setup(None);
        let r = install(&home, &config, &Source::LocalDirs(vec![unpacked.clone()])).unwrap();
        assert!(r.changed && !r.signature_verified);
        assert!(home.bin(names::CLI).is_file());
        // Local builds without `tcash` replace the rest but keep the installed `tcash` (it may
        // be the program running), unlisted in the manifest.
        let other = tempfile::tempdir().unwrap();
        for n in ["zebrad", "tcash-wallet", "tcash-wallet-zebra"] {
            fs::write(other.path().join(names::exe(n)), "other").unwrap();
        }
        let r = install(
            &home,
            &config,
            &Source::LocalDirs(vec![other.path().into()]),
        )
        .unwrap();
        assert!(r.changed);
        assert!(r.missing_optional.contains(&names::CLI.to_string()));
        assert!(home.bin(names::CLI).is_file());
        assert!(!home.bin("tcash-keygen").exists());
        let manifest = read_manifest(&home).unwrap().unwrap();
        assert!(!manifest.binaries.contains_key(names::CLI));
        assert!(verify_installed(&home).unwrap().iter().all(|c| c.ok));
    }

    #[test]
    fn signature_for_another_version_is_refused() {
        let rel = tempfile::tempdir().unwrap();
        let (pk, _) = fake_release(rel.path(), "v0.0.2-test", "v0.0.1-test", ALL);
        let (_d, home, config) = setup(Some(&pk));
        let src = Source::Release {
            url: rel.path().display().to_string(),
            version: None,
            allow_downgrade: false,
        };
        let e = install(&home, &config, &src).unwrap_err();
        assert_eq!(e.code, ErrorCode::VerificationFailed);
        assert!(e.message.contains("trusted comment"), "{e}");
    }

    #[test]
    fn release_missing_a_required_binary_is_refused() {
        let rel = tempfile::tempdir().unwrap();
        let (pk, _) = fake_release(rel.path(), "v0.0.1-test", "v0.0.1-test", &["zebrad"]);
        let (_d, home, config) = setup(Some(&pk));
        let src = Source::Release {
            url: rel.path().display().to_string(),
            version: None,
            allow_downgrade: false,
        };
        assert_eq!(
            install(&home, &config, &src).unwrap_err().code,
            ErrorCode::BinaryMissing
        );
        assert!(!home.bin("zebrad").exists());
    }

    #[test]
    fn local_dirs_install_unsigned() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        fs::write(a.path().join(names::exe("zebrad")), "z").unwrap();
        for n in ["tcash-wallet", "tcash-wallet-zebra"] {
            fs::write(b.path().join(names::exe(n)), n).unwrap();
        }
        let (_d, home, config) = setup(None);
        let src = Source::LocalDirs(vec![a.path().into(), b.path().into()]);
        let r = install(&home, &config, &src).unwrap();
        assert!(r.changed && !r.signature_verified);
        assert_eq!(r.source, "local");
        assert!(!install(&home, &config, &src).unwrap().changed);
        let only_a = Source::LocalDirs(vec![a.path().into()]);
        let e = install(&home, &config, &only_a).unwrap_err();
        assert_eq!(e.code, ErrorCode::BinaryMissing);
        // Every missing binary in one message, and how to build them.
        assert!(
            e.message.starts_with(&format!(
                "{}, {} are not in ",
                names::exe("tcash-wallet"),
                names::exe("tcash-wallet-zebra")
            )),
            "{e}"
        );
        let hint = e.hint.unwrap();
        assert!(
            hint.starts_with("nothing was installed; build them all")
                && hint.contains(BUILD_SCRIPT),
            "{hint}"
        );
        assert!(verify_installed(&home).unwrap().iter().all(|c| c.ok));
    }

    #[test]
    fn the_install_hint_installs_a_signed_release_once_a_release_key_exists() {
        // The Testnet release key is built in (PLAN P48).
        assert!(!names::RELEASE_PUBLIC_KEYS.is_empty());
        assert_eq!(install_hint(), "run: tcash install");
        let d = tempfile::tempdir().unwrap();
        let home = Home::at(d.path());
        assert_eq!(
            require_binary(&home, "zebrad").unwrap_err().hint,
            Some(install_hint())
        );
        assert_eq!(
            verify_installed(&home).unwrap_err().hint,
            Some(install_hint())
        );
    }

    #[test]
    fn the_build_hint_names_the_source_tree() {
        let t = tempfile::tempdir().unwrap();
        let tree = fs::canonicalize(t.path()).unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        // Outside a source tree: placeholders.
        assert_eq!(
            build_hint_from(&[elsewhere.path().into()], Some(elsewhere.path().into())),
            "build them all into one directory from a TCASH source checkout: run: \
             <CHECKOUT>/tools/build-local.sh, then run: tcash install --from-dir <CHECKOUT>/target/tcash-local"
        );
        fs::create_dir_all(tree.join("tools")).unwrap();
        fs::write(tree.join(BUILD_SCRIPT), "").unwrap();
        let build = tree.join("zebra/target/release");
        fs::create_dir_all(&build).unwrap();
        let exact = format!(
            "build them all into one directory: run: {}, then run: tcash install --from-dir {}",
            tree.join("tools/build-local.sh").display(),
            tree.join("target/tcash-local").display()
        );
        // A --from-dir in the tree, or the working directory.
        assert_eq!(
            build_hint_from(&[elsewhere.path().into(), build], None),
            exact
        );
        assert_eq!(build_hint_from(&[], Some(tree.join("tools"))), exact);
    }

    /// Sets macOS's quarantine attribute, as a browser does on a download.
    #[cfg(target_os = "macos")]
    fn quarantine(path: &Path) {
        let ok = std::process::Command::new("/usr/bin/xattr")
            .args(["-w", names::MACOS_QUARANTINE_ATTR, "0081;00000000;Safari;"])
            .arg(path)
            .status()
            .unwrap()
            .success();
        assert!(ok && is_quarantined(path));
    }

    /// PLAN P48: on macOS a verified release's binaries lose the quarantine attribute (and the
    /// report says which had it); local builds keep it and are reported; elsewhere `null`.
    #[test]
    fn macos_quarantine_is_removed_only_from_verified_binaries() {
        let rel = tempfile::tempdir().unwrap();
        let (pk, _) = fake_release(rel.path(), "v0.0.1-test", "v0.0.1-test", ALL);
        let (_d, home, config) = setup(Some(&pk));
        let src = Source::Release {
            url: rel.path().display().to_string(),
            version: None,
            allow_downgrade: false,
        };
        let r = install(&home, &config, &src).unwrap();
        if !cfg!(target_os = "macos") {
            assert_eq!(r.macos_quarantine, None);
            return;
        }
        #[cfg(target_os = "macos")]
        {
            let q = r.macos_quarantine.unwrap();
            assert!(q.cleared && q.removed_from.is_empty() && q.left_on.is_empty());
            // Quarantined after install (an intact reinstall verifies the hashes): removed.
            quarantine(&home.bin("zebrad"));
            quarantine(&home.bin(names::CLI));
            let r = install(&home, &config, &src).unwrap();
            assert!(!r.changed);
            let q = r.macos_quarantine.unwrap();
            assert_eq!(
                q.removed_from,
                vec![names::CLI.to_string(), "zebrad".into()]
            );
            assert!(!is_quarantined(&home.bin("zebrad")));
            assert!(!is_quarantined(&home.bin(names::CLI)));
            // A changed binary isn't verified by a no-op: the install replaces it, unquarantined.
            fs::write(home.bin("tcash-keygen"), "evil").unwrap();
            quarantine(&home.bin("tcash-keygen"));
            let r = install(&home, &config, &src).unwrap();
            assert!(r.changed);
            assert!(!is_quarantined(&home.bin("tcash-keygen")));
            // Local builds: not verified, so the attribute stays and is reported.
            let local = tempfile::tempdir().unwrap();
            for n in ["zebrad", "tcash-wallet", "tcash-wallet-zebra"] {
                fs::write(local.path().join(n), n).unwrap();
            }
            quarantine(&local.path().join("zebrad"));
            let (_d2, home2, config2) = setup(None);
            let r = install(
                &home2,
                &config2,
                &Source::LocalDirs(vec![local.path().into()]),
            )
            .unwrap();
            let q = r.macos_quarantine.unwrap();
            assert!(!q.cleared && q.removed_from.is_empty());
            assert_eq!(q.left_on, vec!["zebrad".to_string()]);
            assert!(is_quarantined(&home2.bin("zebrad")));
        }
    }

    /// PLAN P48: one signed SHA256SUMS lists both platforms' archives (and the GPU package);
    /// each machine picks its own, and other platforms get Docker/WSL hints.
    #[test]
    fn each_platform_picks_its_archive_from_the_merged_sums() {
        let h = "b".repeat(64);
        let sums = format!(
            "{h}  tcash-v0.1.0-testnet-linux-x86_64.tar.gz\n\
             {h}  tcash-nheqminer-cuda-v0.1.0-testnet-linux-x86_64.tar.gz\n\
             {h}  tcash-v0.1.0-testnet-macos-aarch64.tar.gz\n"
        );
        for p in names::RELEASE_PLATFORMS {
            let (name, v, _) = pick_archive(&sums, p).unwrap();
            assert_eq!(name, format!("tcash-v0.1.0-testnet-{p}.tar.gz"));
            assert_eq!(v, "v0.1.0-testnet");
        }
        assert!(names::RELEASE_PLATFORMS.contains(&"macos-aarch64"));
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        assert_eq!(platform(), "macos-aarch64");
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        assert_eq!(platform(), "linux-x86_64");
        let e = pick_archive(&sums, "windows-x86_64").unwrap_err();
        assert_eq!(e.code, ErrorCode::Unsupported);
        assert!(e.message.contains("linux-x86_64, macos-aarch64"), "{e}");
        let hint = e.hint.unwrap();
        assert!(
            hint.contains("WSL 2") && hint.contains(names::NODE_DOCKER_IMAGE),
            "{hint}"
        );
        let hint = pick_archive(&sums, "macos-x86_64")
            .unwrap_err()
            .hint
            .unwrap();
        assert!(
            hint.contains("Apple Silicon") && hint.contains("docker run"),
            "{hint}"
        );
        let hint = pick_archive(&sums, "linux-aarch64")
            .unwrap_err()
            .hint
            .unwrap();
        assert!(
            hint.contains("docker run") && hint.contains("--from-dir"),
            "{hint}"
        );
    }

    #[test]
    fn release_versions_are_ordered() {
        use std::cmp::Ordering::*;
        for (a, b, o) in [
            ("v0.1.0-testnet", "v0.2.0-testnet", Some(Less)),
            ("v0.10.0", "v0.9.9", Some(Greater)),
            ("v1.0", "v1.0.0", Some(Equal)),
            ("v0.1.0-testnet", "v0.1.0-testnet", Some(Equal)),
            ("v0.1.1", "v0.1.0-testnet", Some(Greater)),
            // Same numbers, other label: not ordered.
            ("v0.1.0-testnet", "v0.1.0", None),
            ("0.1.0", "v0.1.0", None),
            ("v0..1", "v0.1", None),
            ("v0.x", "v0.1", None),
        ] {
            assert_eq!(compare_versions(a, b), o, "{a} {b}");
        }
        assert_eq!(
            highest_version([Some("v0.1.5"), None, Some("v0.10.0"), Some("v0.2.0")]).as_deref(),
            Some("v0.10.0")
        );
    }

    #[test]
    fn trusted_comments_parse() {
        assert_eq!(
            parse_trusted_comment("TCASH v0.1.0-testnet").unwrap(),
            ("v0.1.0-testnet".into(), None)
        );
        assert_eq!(
            parse_trusted_comment("TCASH v0.3.0-testnet min=v0.2.1-testnet").unwrap(),
            ("v0.3.0-testnet".into(), Some("v0.2.1-testnet".into()))
        );
        for bad in [
            "TCASH ",
            "TCASH v1 min=v2",
            "TCASH v1-testnet min=v1",
            "TCASH v1 min=",
            "TCASH v1 since=v0",
            "TCASH v1 min=v0 more",
            "ZCASH v1",
        ] {
            assert_eq!(
                parse_trusted_comment(bad).unwrap_err().code,
                ErrorCode::VerificationFailed,
                "{bad}"
            );
        }
    }

    #[test]
    fn archive_selection() {
        let h = "a".repeat(64);
        let sums = format!(
            "{h}  tcash-v1.0.0-linux-x86_64.tar.gz\n{h}  tcash-v1.0.0-macos-aarch64.tar.gz\n\
             {h}  tcash-nheqminer-cuda-v1.0.0-linux-x86_64.tar.gz\n"
        );
        // The GPU package is a separate archive in the same SHA256SUMS.
        let (name, v, _) =
            pick_archive_with(&sums, names::GPU_ARCHIVE_PREFIX, "linux-x86_64").unwrap();
        assert_eq!(
            (name.as_str(), v.as_str()),
            ("tcash-nheqminer-cuda-v1.0.0-linux-x86_64.tar.gz", "v1.0.0")
        );
        assert_eq!(
            pick_archive_with(&sums, names::GPU_ARCHIVE_PREFIX, "macos-aarch64")
                .unwrap_err()
                .code,
            ErrorCode::Unsupported
        );
        let (name, v, _) = pick_archive(&sums, "linux-x86_64").unwrap();
        assert_eq!(
            (name.as_str(), v.as_str()),
            ("tcash-v1.0.0-linux-x86_64.tar.gz", "v1.0.0")
        );
        assert_eq!(
            pick_archive(&sums, "windows-x86_64").unwrap_err().code,
            ErrorCode::Unsupported
        );
        assert!(
            pick_archive(
                &format!("{h}  ../tcash-v1-linux-x86_64.tar.gz\n"),
                "linux-x86_64"
            )
            .is_err()
        );
        assert!(pick_archive("zz  tcash-v1-linux-x86_64.tar.gz\n", "linux-x86_64").is_err());
    }
}
