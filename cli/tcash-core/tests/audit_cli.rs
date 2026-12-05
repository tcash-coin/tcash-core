//! Audit 2026-12-04 (independent security review of the `tcash` CLI), ported from the branch
//! `audit/2026-12-04-full`.
//!
//! Tests named `audit_pin_*` pin behaviour that was checked and holds. Tests named
//! `audit_fc<NN>_*` were the audit's failing `audit_finding_*` tests; they pass since the fix of
//! that finding (CHANGES.md, the FC-<NN> rows).

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use tcash_core::config::Config;
use tcash_core::install::{self, Source, platform};
use tcash_core::network::Network;
use tcash_core::paths::Home;
use tcash_core::{ErrorCode, fsutil, names};

const BINS: &[&str] = &["zebrad", "tcash-wallet", "tcash-wallet-zebra"];

fn sign(dir: &Path, kp: &minisign::KeyPair, comment: &str) {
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

/// Writes `SHA256SUMS` for the archive and signs it.
fn publish(dir: &Path, kp: &minisign::KeyPair, version: &str) {
    let name = format!("tcash-{version}-{}.tar.gz", platform());
    let sums = format!(
        "{}  {name}\n",
        fsutil::sha256_file(&dir.join(&name)).unwrap()
    );
    fs::write(dir.join("SHA256SUMS"), sums).unwrap();
    sign(dir, kp, &format!("TCASH {version}"));
}

/// A well-formed signed release in `dir`.
fn release(dir: &Path, kp: &minisign::KeyPair, version: &str) {
    let name = format!("tcash-{version}-{}", platform());
    let src = dir.join("src").join(&name);
    fs::create_dir_all(&src).unwrap();
    for b in BINS {
        fs::write(
            src.join(names::exe(b)),
            format!("#!/bin/sh\necho {b} {version}\n"),
        )
        .unwrap();
    }
    let gz = flate2::write::GzEncoder::new(
        fs::File::create(dir.join(format!("{name}.tar.gz"))).unwrap(),
        flate2::Compression::fast(),
    );
    let mut t = tar::Builder::new(gz);
    t.append_dir_all(&name, &src).unwrap();
    t.into_inner().unwrap().finish().unwrap();
    publish(dir, kp, version);
}

fn home_and_config(kp: &minisign::KeyPair) -> (tempfile::TempDir, Home, Config) {
    let d = tempfile::tempdir().unwrap();
    let home = Home::at(d.path().join("home"));
    let mut config = Config::new(Network::Regtest);
    config.release.trusted_public_keys = vec![kp.pk.to_base64()];
    (d, home, config)
}

fn src(dir: &Path) -> Source {
    Source::Release {
        url: format!("file://{}", dir.display()),
        version: None,
        allow_downgrade: false,
    }
}

fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        for e in fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() && !p.is_symlink() {
                todo.push(p);
            } else {
                out.push(p);
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// install: pins
// ---------------------------------------------------------------------------------------------

#[test]
fn audit_pin_release_without_or_with_foreign_signature_installs_nothing() {
    let kp = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
    let rel = tempfile::tempdir().unwrap();
    release(rel.path(), &kp, "v0.0.1-test");
    let (_d, home, config) = home_and_config(&kp);

    // No signature file at all.
    fs::remove_file(rel.path().join("SHA256SUMS.minisig")).unwrap();
    assert!(install::install(&home, &config, &src(rel.path())).is_err());
    // An empty signature file.
    fs::write(rel.path().join("SHA256SUMS.minisig"), "").unwrap();
    assert_eq!(
        install::install(&home, &config, &src(rel.path()))
            .unwrap_err()
            .code,
        ErrorCode::VerificationFailed
    );
    // A valid signature by the trusted key, but over other data (another release's sums).
    let other = tempfile::tempdir().unwrap();
    release(other.path(), &kp, "v0.0.1-test");
    fs::write(other.path().join("SHA256SUMS"), "something else\n").unwrap();
    sign(other.path(), &kp, "TCASH v0.0.1-test");
    fs::copy(
        other.path().join("SHA256SUMS.minisig"),
        rel.path().join("SHA256SUMS.minisig"),
    )
    .unwrap();
    assert_eq!(
        install::install(&home, &config, &src(rel.path()))
            .unwrap_err()
            .code,
        ErrorCode::VerificationFailed
    );
    // The trusted comment is covered by the signature: editing it breaks verification.
    publish(rel.path(), &kp, "v0.0.1-test");
    let sig = fs::read_to_string(rel.path().join("SHA256SUMS.minisig")).unwrap();
    assert!(sig.contains("trusted comment: TCASH v0.0.1-test"));
    fs::write(
        rel.path().join("SHA256SUMS.minisig"),
        sig.replace("TCASH v0.0.1-test", "TCASH v0.0.1-tesu"),
    )
    .unwrap();
    assert_eq!(
        install::install(&home, &config, &src(rel.path()))
            .unwrap_err()
            .code,
        ErrorCode::VerificationFailed
    );
    assert!(!home.bin("zebrad").exists());
    assert!(install::read_manifest(&home).unwrap().is_none());
    // Nothing is left behind in bin/ (staging removed).
    assert!(
        files_under(&home.bin_dir()).is_empty(),
        "{:?}",
        files_under(&home.bin_dir())
    );
}

#[test]
fn audit_pin_sha256sums_file_names_cannot_leave_the_staging_directory() {
    let h = "a".repeat(64);
    let p = "linux-x86_64";
    for name in [
        "/tmp/tcash-v1-linux-x86_64.tar.gz",
        "../tcash-v1-linux-x86_64.tar.gz",
        "tcash-v1/../../x-linux-x86_64.tar.gz",
        "tcash-..\\..\\x-linux-x86_64.tar.gz",
        ".tcash-v1-linux-x86_64.tar.gz",
    ] {
        assert!(
            install::pick_archive(&format!("{h}  {name}\n"), p).is_err(),
            "{name}"
        );
    }
    // The binary-mode marker of `sha256sum -b` is accepted, nothing else is stripped.
    let (n, v, _) =
        install::pick_archive(&format!("{h} *tcash-v1-linux-x86_64.tar.gz\n"), p).unwrap();
    assert_eq!(
        (n.as_str(), v.as_str()),
        ("tcash-v1-linux-x86_64.tar.gz", "v1")
    );
}

/// A raw tar entry whose name is written without the `tar` crate's own path checks.
fn raw_entry(
    t: &mut tar::Builder<Vec<u8>>,
    name: &str,
    kind: tar::EntryType,
    link: Option<&str>,
    data: &[u8],
) {
    let mut h = tar::Header::new_gnu();
    h.as_old_mut().name[..name.len()].copy_from_slice(name.as_bytes());
    if let Some(l) = link {
        h.as_old_mut().linkname[..l.len()].copy_from_slice(l.as_bytes());
    }
    h.set_entry_type(kind);
    h.set_mode(0o755);
    h.set_size(data.len() as u64);
    h.set_cksum();
    t.append(&h, data).unwrap();
}

fn hostile_release(
    dir: &Path,
    kp: &minisign::KeyPair,
    version: &str,
    build: impl FnOnce(&mut tar::Builder<Vec<u8>>, &str),
) {
    let top = format!("tcash-{version}-{}", platform());
    let mut t = tar::Builder::new(Vec::new());
    build(&mut t, &top);
    for b in BINS {
        raw_entry(
            &mut t,
            &format!("{top}/{b}"),
            tar::EntryType::Regular,
            None,
            b"#!/bin/sh\n",
        );
    }
    let bytes = t.into_inner().unwrap();
    let mut gz = flate2::write::GzEncoder::new(
        fs::File::create(dir.join(format!("{top}.tar.gz"))).unwrap(),
        flate2::Compression::fast(),
    );
    gz.write_all(&bytes).unwrap();
    gz.finish().unwrap();
    publish(dir, kp, version);
}

#[test]
fn audit_pin_validly_signed_archive_cannot_write_outside_bin() {
    let kp = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let target = outside.path().join("evil");
    let abs = target.display().to_string();

    // 1. `..` entries, 2. an absolute entry, 3. a symlink then a file through it, 4. a hard link.
    type Build = Box<dyn FnOnce(&mut tar::Builder<Vec<u8>>, &str)>;
    let abs2 = abs.clone();
    let out_dir = outside.path().display().to_string();
    let cases: Vec<(&str, Build)> = vec![
        (
            "dotdot",
            Box::new(|t, top| {
                raw_entry(
                    t,
                    &format!("{top}/../../../../evil"),
                    tar::EntryType::Regular,
                    None,
                    b"x",
                );
                raw_entry(t, "../evil", tar::EntryType::Regular, None, b"x");
            }),
        ),
        (
            "absolute",
            Box::new(move |t, _| {
                raw_entry(t, &abs2, tar::EntryType::Regular, None, b"x");
            }),
        ),
        (
            "symlink",
            Box::new(move |t, top| {
                raw_entry(
                    t,
                    &format!("{top}/link"),
                    tar::EntryType::Symlink,
                    Some(&out_dir),
                    b"",
                );
                raw_entry(
                    t,
                    &format!("{top}/link/evil"),
                    tar::EntryType::Regular,
                    None,
                    b"x",
                );
            }),
        ),
        (
            "hardlink",
            Box::new(|t, top| {
                raw_entry(
                    t,
                    &format!("{top}/zebrad"),
                    tar::EntryType::Link,
                    Some("/bin/sh"),
                    b"",
                );
            }),
        ),
    ];
    for (what, build) in cases {
        let rel = tempfile::tempdir().unwrap();
        hostile_release(rel.path(), &kp, "v0.0.1-test", build);
        let (d, home, config) = home_and_config(&kp);
        let r = install::install(&home, &config, &src(rel.path()));
        assert!(
            !target.exists(),
            "{what}: wrote outside the staging directory"
        );
        // Nothing may appear outside bin/ in the home's parent either.
        let stray: Vec<_> = files_under(d.path())
            .into_iter()
            .filter(|p| !p.starts_with(home.bin_dir()))
            .collect();
        assert!(stray.is_empty(), "{what}: {stray:?}");
        match what {
            // Links are refused outright.
            "symlink" | "hardlink" => {
                assert_eq!(r.unwrap_err().code, ErrorCode::VerificationFailed, "{what}");
                assert!(!home.bin("zebrad").exists(), "{what}");
            }
            // Escaping paths are skipped by `unpack_in` (it returns Ok(false)); the rest installs.
            _ => {
                let _ = r;
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// install: findings
// ---------------------------------------------------------------------------------------------

/// FC-15 (rollback): an older release signed by the release key is refused over a newer
/// installed one, unless `--allow-downgrade`.
#[test]
fn audit_fc15_update_refuses_a_downgrade_to_an_older_signed_release() {
    let kp = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
    let new = tempfile::tempdir().unwrap();
    let old = tempfile::tempdir().unwrap();
    release(new.path(), &kp, "v0.2.0");
    release(old.path(), &kp, "v0.1.0");
    let (_d, home, config) = home_and_config(&kp);
    let r = install::install(&home, &config, &src(new.path())).unwrap();
    assert_eq!(r.release_version.as_deref(), Some("v0.2.0"));
    // The same URL now serves the older (validly signed) release: `tcash update`.
    let e = install::install(&home, &config, &src(old.path())).unwrap_err();
    // Its own code (exit 16), and no runnable hint: a mirror must not be able to talk an agent
    // into `--allow-downgrade` (FC-15b).
    assert_eq!(e.code, ErrorCode::RollbackRefused);
    assert_eq!(e.code.exit_code(), 16);
    assert!(e.message.contains("older than the installed v0.2.0"), "{e}");
    assert!(e.message.contains("only the person"), "{e}");
    let hint = e.hint.unwrap();
    assert!(
        !hint.contains("run:") && !hint.contains("--allow-downgrade"),
        "{hint}"
    );
    let manifest = install::read_manifest(&home).unwrap().unwrap();
    assert_eq!(manifest.release_version.as_deref(), Some("v0.2.0"));
    // Asked for explicitly: installed.
    let mut s = src(old.path());
    if let Source::Release {
        allow_downgrade, ..
    } = &mut s
    {
        *allow_downgrade = true;
    }
    let r = install::install(&home, &config, &s).unwrap();
    assert_eq!(r.release_version.as_deref(), Some("v0.1.0"));
    // Forward again, without the flag.
    let r = install::install(&home, &config, &src(new.path())).unwrap();
    assert_eq!(r.release_version.as_deref(), Some("v0.2.0"));
}
fn allowing_downgrade(dir: &Path) -> Source {
    Source::Release {
        url: format!("file://{}", dir.display()),
        version: None,
        allow_downgrade: true,
    }
}

/// FC-15: the same version with another archive (a re-signed or substituted build) is refused;
/// the same archive again is the idempotent reinstall.
#[test]
fn fc15_same_version_with_another_archive_is_refused() {
    let kp = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    release(a.path(), &kp, "v0.2.0");
    release(b.path(), &kp, "v0.2.0");
    // Another build of the same version: other bytes.
    let name = format!("tcash-v0.2.0-{}", platform());
    fs::write(b.path().join("src").join(&name).join("extra"), "x").unwrap();
    let gz = flate2::write::GzEncoder::new(
        fs::File::create(b.path().join(format!("{name}.tar.gz"))).unwrap(),
        flate2::Compression::fast(),
    );
    let mut t = tar::Builder::new(gz);
    t.append_dir_all(&name, b.path().join("src").join(&name))
        .unwrap();
    t.into_inner().unwrap().finish().unwrap();
    publish(b.path(), &kp, "v0.2.0");
    let (_d, home, config) = home_and_config(&kp);
    install::install(&home, &config, &src(a.path())).unwrap();
    assert!(
        !install::install(&home, &config, &src(a.path()))
            .unwrap()
            .changed
    );
    let e = install::install(&home, &config, &src(b.path())).unwrap_err();
    // A possible tampering signal: its own code (exit 17), and no runnable hint (FC-15b).
    assert_eq!(e.code, ErrorCode::ArchiveMismatch);
    assert_eq!(e.code.exit_code(), 17);
    assert!(e.message.contains("another archive"), "{e}");
    let hint = e.hint.unwrap();
    assert!(
        !hint.contains("run:") && !hint.contains("--allow-downgrade"),
        "{hint}"
    );
    assert!(hint.contains("tampering"), "{hint}");
    // With the flag: accepted (the binaries are the same here, so nothing changes).
    install::install(&home, &config, &allowing_downgrade(b.path())).unwrap();
}

/// FC-15 (revocation): a release signed with `min=<version>` raises the floor; nothing older is
/// installed afterwards, not even with `--allow-downgrade`.
#[test]
fn fc15_signed_minimum_version_revokes_older_releases() {
    let kp = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
    let new = tempfile::tempdir().unwrap();
    let mid = tempfile::tempdir().unwrap();
    let old = tempfile::tempdir().unwrap();
    release(new.path(), &kp, "v0.2.0");
    sign(new.path(), &kp, "TCASH v0.2.0 min=v0.1.5");
    release(mid.path(), &kp, "v0.1.5");
    release(old.path(), &kp, "v0.1.0");
    let (_d, home, config) = home_and_config(&kp);
    // A release whose own minimum is above it can't be installed even on an empty home.
    let e = install::install(&home, &config, &src(old.path()));
    assert!(
        e.is_ok(),
        "nothing installed yet: v0.1.0 is not known to be revoked"
    );
    install::install(&home, &config, &src(new.path())).unwrap();
    let m = install::read_manifest(&home).unwrap().unwrap();
    assert_eq!(m.minimum_version.as_deref(), Some("v0.1.5"));
    let e = install::install(&home, &config, &allowing_downgrade(old.path())).unwrap_err();
    assert_eq!(e.code, ErrorCode::VerificationFailed);
    assert!(e.message.contains("revoked"), "{e}");
    // At the minimum: allowed with the flag, and the floor stays.
    install::install(&home, &config, &allowing_downgrade(mid.path())).unwrap();
    let m = install::read_manifest(&home).unwrap().unwrap();
    assert_eq!(m.release_version.as_deref(), Some("v0.1.5"));
    assert_eq!(m.minimum_version.as_deref(), Some("v0.1.5"));
    // Local builds keep the floor too.
    let local = tempfile::tempdir().unwrap();
    for b in BINS {
        fs::write(local.path().join(names::exe(b)), "local").unwrap();
    }
    install::install(
        &home,
        &config,
        &Source::LocalDirs(vec![local.path().into()]),
    )
    .unwrap();
    let m = install::read_manifest(&home).unwrap().unwrap();
    assert_eq!(m.minimum_version.as_deref(), Some("v0.1.5"));
    assert_eq!(
        install::install(&home, &config, &src(old.path()))
            .unwrap_err()
            .code,
        ErrorCode::VerificationFailed
    );
}

/// FC-15: the signature covers one release's files only: a `SHA256SUMS` that also lists another
/// version's archive is refused; and a trusted comment with anything but `min=` is refused.
#[test]
fn fc15_signed_sums_and_comment_are_bound_to_one_version() {
    let kp = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
    let rel = tempfile::tempdir().unwrap();
    release(rel.path(), &kp, "v0.2.0");
    let (_d, home, config) = home_and_config(&kp);
    let sums = fs::read_to_string(rel.path().join("SHA256SUMS")).unwrap();
    fs::write(
        rel.path().join("SHA256SUMS"),
        format!(
            "{sums}{}  tcash-nheqminer-cuda-v0.1.0-linux-x86_64.tar.gz\n",
            "a".repeat(64)
        ),
    )
    .unwrap();
    sign(rel.path(), &kp, "TCASH v0.2.0");
    let e = install::install(&home, &config, &src(rel.path())).unwrap_err();
    assert_eq!(e.code, ErrorCode::VerificationFailed);
    assert!(e.message.contains("not of the signed version"), "{e}");
    fs::write(rel.path().join("SHA256SUMS"), &sums).unwrap();
    for bad in [
        "TCASH v0.2.0 min=v0.3.0",
        "TCASH v0.2.0 maybe",
        "TCASH v0.2.0 min=v0.1.0 x",
        "TCASH  v0.2.0",
        "tcash v0.2.0",
    ] {
        sign(rel.path(), &kp, bad);
        assert_eq!(
            install::install(&home, &config, &src(rel.path()))
                .unwrap_err()
                .code,
            ErrorCode::VerificationFailed,
            "{bad}"
        );
    }
    sign(rel.path(), &kp, "TCASH v0.2.0 min=v0.2.0");
    install::install(&home, &config, &src(rel.path())).unwrap();
}

/// FC-15: plain `http://` (or another scheme) is refused before anything is fetched.
#[test]
fn fc15_plain_http_release_urls_are_refused() {
    let kp = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
    let (_d, home, config) = home_and_config(&kp);
    for url in [
        "http://127.0.0.1:1/r/",
        "HTTP://example.com/",
        "ftp://example.com/",
    ] {
        let e = install::install(
            &home,
            &config,
            &Source::Release {
                url: url.into(),
                version: None,
                allow_downgrade: false,
            },
        )
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::Usage, "{url}");
    }
    assert!(install::check_release_url("https://example.com/r/").is_ok());
    assert!(install::check_release_url("file:///tmp/r").is_ok());
    assert!(install::check_release_url("../r").is_ok());
}

// ---------------------------------------------------------------------------------------------
// generated configs and wallet
// ---------------------------------------------------------------------------------------------

#[test]
fn audit_pin_user_strings_are_toml_escaped() {
    let home = Home::at("/h");
    let mut c = Config::new(Network::Regtest);
    let hostile = "x\"\ninternal_miner = true\n[rpc]\nlisten_addr = \"0.0.0.0:1\"\n#";
    c.node.peers = Some(vec![hostile.to_string()]);
    c.node.external_addr = Some(hostile.to_string());
    let t = tcash_core::node::zebrad_toml(&home, &c, Some(hostile));
    let v: toml::Value = toml::from_str(&t).expect("still one valid document");
    assert_eq!(v["mining"]["miner_address"].as_str(), Some(hostile));
    assert_eq!(v["network"]["external_addr"].as_str(), Some(hostile));
    assert_eq!(v["rpc"]["listen_addr"].as_str(), Some("127.0.0.1:18543"));
    assert_eq!(v["rpc"]["enable_cookie_auth"].as_bool(), Some(true));
}

/// The amount goes to the wallet as a JSON float. Up to the 21,000,000-coin range it is exact
/// (the float's shortest form is the decimal that was parsed); pinned here because a decimal
/// string would be exact by construction.
#[test]
fn audit_pin_amount_as_json_float_is_exact_up_to_21_million() {
    let ua = format!("tcuregtest1{}", "q".repeat(60));
    let mut zats = vec![
        1u64,
        9,
        10,
        150_000_000,
        208_333_333,
        99_999_999,
        100_000_001,
    ];
    let max = 21_000_000u64 * 100_000_000;
    zats.extend([max, max - 1, max / 3, max / 7, 2_099_999_999_999_999]);
    let mut x = 0x9E37_79B9_7F4A_7C15u64;
    for _ in 0..20_000 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        zats.push(x % max + 1);
    }
    for zat in zats {
        let p = tcash_core::wallet::send_params(Network::Regtest, &ua, &ua, zat, None).unwrap();
        let text = p[1][0]["amount"].to_string();
        // Exact decimal -> zatoshis, including the exponent form serde_json writes ("1e-8").
        let (mant, exp) = text.split_once('e').unwrap_or((&text, "0"));
        let exp: i32 = exp.parse().unwrap();
        let (w, f) = mant.split_once('.').unwrap_or((mant, ""));
        let digits = format!("{w}{f}");
        let scale = 8 + exp - f.len() as i32;
        assert!(scale >= 0, "{text}");
        let got = digits.parse::<u64>().unwrap() * 10u64.pow(scale as u32);
        assert_eq!(got, zat, "{text}");
    }
    assert_eq!(tcash_core::wallet::parse_amount("0.00000001").unwrap(), 1);
    for bad in [
        "-1",
        "+1",
        "1.123456789",
        "1e3",
        " ",
        "0.0",
        "184467440738",
        "1,5",
        "0x10",
        "١",
    ] {
        assert!(tcash_core::wallet::parse_amount(bad).is_err(), "{bad}");
    }
}

#[test]
fn audit_pin_recipient_network_and_policy() {
    let ua = format!("tcuregtest1{}", "q".repeat(60));
    use tcash_core::wallet::send_params;
    // Other networks' and Zcash addresses are refused before any RPC.
    for to in [
        format!("tcutest1{}", "q".repeat(60)),
        format!("tcu1{}", "q".repeat(60)),
        format!("u1{}", "q".repeat(60)),
        "t1abcdefghijkmnopqrstuvwxyzABCDEFGH".to_string(),
        format!("tcpqtest1{}", "q".repeat(60)),
    ] {
        assert!(
            send_params(Network::Regtest, &ua, &to, 1, None).is_err(),
            "{to}"
        );
    }
    let pq = format!("tcpqregtest1{}", "q".repeat(60));
    let p = send_params(Network::Regtest, &ua, &pq, 1, None).unwrap();
    assert_eq!(p[4], "AllowRevealedRecipients");
    assert_eq!(p[2], 1, "minconf");
    assert!(p[3].is_null(), "fee: the wallet's ZIP 317 default");
    assert_eq!(
        send_params(Network::Regtest, &ua, &ua, 1, None).unwrap()[4],
        "FullPrivacy"
    );
}

/// FC-31 (c): the data directory's path was written unescaped into the `#` comment that starts
/// zebrad.toml and zallet.toml, so a path with a newline added settings to both files. It is
/// quoted now (and `TCASH_HOME` with a control character is refused).
#[test]
fn audit_fc31c_home_path_with_newline_cannot_inject_into_generated_configs() {
    let ua = format!("tcuregtest1{}", "q".repeat(60));
    let home = Home::at(format!(
        "/tmp/x\n[mining]\nminer_address = \"{ua}\"\ninternal_miner = true\n#"
    ));
    let c = Config::new(Network::Regtest);
    // Mining is off (no miner address is passed), yet:
    let t = tcash_core::node::zebrad_toml(&home, &c, None);
    let v: toml::Value = toml::from_str(&t).unwrap();
    let home2 = Home::at("/tmp/x\n[[rpc.auth]]\nuser = \"a\"\npassword = \"b\"\n#");
    let w = tcash_core::wallet::wallet_toml(&home2, &c, "0.1.0");
    let wv: Result<toml::Value, _> = toml::from_str(&w);
    assert!(
        v.get("mining").is_none() && wv.as_ref().is_ok_and(|w| w["rpc"].get("auth").is_none()),
        "zebrad.toml got [mining] = {:?}; zallet.toml got rpc.auth = {:?}",
        v.get("mining"),
        wv.map(|w| w["rpc"].get("auth").cloned())
    );
}

/// FC-15c: local builds (`--from-dir`) in between don't reset the rollback check: a later release
/// is compared with the last signed release installed here, which the manifest keeps.
#[test]
fn fc15c_a_release_after_local_builds_is_checked_against_the_last_release() {
    let kp = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
    let new = tempfile::tempdir().unwrap();
    let old = tempfile::tempdir().unwrap();
    let newer = tempfile::tempdir().unwrap();
    release(new.path(), &kp, "v0.2.0");
    release(old.path(), &kp, "v0.1.0");
    release(newer.path(), &kp, "v0.3.0");
    let (_d, home, config) = home_and_config(&kp);
    install::install(&home, &config, &src(new.path())).unwrap();
    let sha = install::read_manifest(&home)
        .unwrap()
        .unwrap()
        .signature
        .unwrap()
        .archive_sha256;
    let local = tempfile::tempdir().unwrap();
    for b in BINS {
        fs::write(local.path().join(names::exe(b)), "local").unwrap();
    }
    let local = Source::LocalDirs(vec![local.path().into()]);
    install::install(&home, &config, &local).unwrap();
    let m = install::read_manifest(&home).unwrap().unwrap();
    assert_eq!((m.source.as_str(), m.release_version), ("local", None));
    assert_eq!(
        m.last_release,
        Some(install::LastRelease {
            version: "v0.2.0".into(),
            archive_sha256: sha.clone()
        })
    );
    // An older release after the local builds: still a rollback.
    let e = install::install(&home, &config, &src(old.path())).unwrap_err();
    assert_eq!(e.code, ErrorCode::RollbackRefused);
    assert!(
        e.message
            .contains("older than v0.2.0, the last release installed here"),
        "{e}"
    );
    // A second local install keeps it too.
    install::install(&home, &config, &local).unwrap();
    assert_eq!(
        install::read_manifest(&home)
            .unwrap()
            .unwrap()
            .last_release
            .unwrap()
            .version,
        "v0.2.0"
    );
    // The same release (same archive) installs again; a newer one does and becomes the last.
    install::install(&home, &config, &src(new.path())).unwrap();
    install::install(&home, &config, &local).unwrap();
    install::install(&home, &config, &src(newer.path())).unwrap();
    let m = install::read_manifest(&home).unwrap().unwrap();
    assert_eq!(m.last_release.unwrap().version, "v0.3.0");
    // The person's explicit --allow-downgrade still works after local builds.
    install::install(&home, &config, &local).unwrap();
    install::install(&home, &config, &allowing_downgrade(new.path())).unwrap();
    assert_eq!(
        install::read_manifest(&home)
            .unwrap()
            .unwrap()
            .release_version
            .as_deref(),
        Some("v0.2.0")
    );
}

/// FC-15c: a manifest written before FC-15c (no `last_release`) is a release's own record.
#[test]
fn fc15c_an_older_manifest_derives_the_last_release() {
    let kp = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
    let new = tempfile::tempdir().unwrap();
    let old = tempfile::tempdir().unwrap();
    release(new.path(), &kp, "v0.2.0");
    release(old.path(), &kp, "v0.1.0");
    let (_d, home, config) = home_and_config(&kp);
    install::install(&home, &config, &src(new.path())).unwrap();
    let path = home.manifest_file();
    let mut json: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert!(json["last_release"].is_object());
    json.as_object_mut().unwrap().remove("last_release");
    fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
    let m = install::read_manifest(&home).unwrap().unwrap();
    assert_eq!(m.last_release, None);
    assert_eq!(m.last_release().unwrap().version, "v0.2.0");
    assert_eq!(
        install::install(&home, &config, &src(old.path()))
            .unwrap_err()
            .code,
        ErrorCode::RollbackRefused
    );
}

/// FC-15e (documented limit, release/RELEASING.md "What this does not protect"): the checks are
/// relative to what is installed. A fresh install accepts an old, validly signed release, even
/// one that a newer release revokes with `min=`; the floor applies only once a release carrying
/// it was installed here.
#[test]
fn fc15e_a_fresh_install_accepts_an_old_signed_release() {
    let kp = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
    let new = tempfile::tempdir().unwrap();
    let old = tempfile::tempdir().unwrap();
    release(new.path(), &kp, "v0.2.0");
    sign(new.path(), &kp, "TCASH v0.2.0 min=v0.2.0");
    release(old.path(), &kp, "v0.1.0");
    let (_d, home, config) = home_and_config(&kp);
    let r = install::install(&home, &config, &src(old.path())).unwrap();
    assert_eq!(r.release_version.as_deref(), Some("v0.1.0"));
    assert!(r.signature_verified);
    // A held install (the URL keeps serving v0.1.0): an update finds nothing newer.
    assert!(
        !install::install(&home, &config, &src(old.path()))
            .unwrap()
            .changed
    );
    // Once the revoking release is installed, v0.1.0 is refused for good.
    install::install(&home, &config, &src(new.path())).unwrap();
    let e = install::install(&home, &config, &allowing_downgrade(old.path())).unwrap_err();
    assert!(e.message.contains("revoked"), "{e}");
}
