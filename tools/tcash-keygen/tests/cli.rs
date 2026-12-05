//! End-to-end tests of the `tcash-keygen` binary.
#![cfg(unix)]

use std::{
    fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Output, Stdio},
};

use serde_json::Value;

const MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon abandon abandon abandon \
     abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon \
     abandon abandon abandon art";

fn run(args: &[&str], stdin: Option<&str>) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_tcash-keygen"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut pipe = child.stdin.take().unwrap();
        if let Some(input) = stdin {
            pipe.write_all(input.as_bytes()).unwrap();
        }
    }
    child.wait_with_output().unwrap()
}

fn json(out: &Output) -> Value {
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

/// The fields every derivation prints, without the seed-related ones.
fn keys(v: &Value) -> Value {
    let mut v = v.clone();
    let obj = v.as_object_mut().unwrap();
    obj.remove("seed_file");
    obj.remove("mnemonic");
    v
}

#[test]
fn new_writes_a_0600_seed_file_that_restore_round_trips() {
    let dir = tempfile::tempdir().unwrap();
    let seed_path = dir.path().join("miner.seed");
    let seed_arg = seed_path.to_str().unwrap();

    for network in ["testnet", "regtest", "mainnet"] {
        let path = dir.path().join(format!("{network}.seed"));
        let p = path.to_str().unwrap();
        let new = json(&run(
            &["new", "--network", network, "--seed-file", p, "--json"],
            None,
        ));
        assert_eq!(new["network"], network);
        assert_eq!(new["seed_file"], p);
        assert!(
            new.get("mnemonic").is_none(),
            "mnemonic must not be printed"
        );
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let phrase = fs::read_to_string(&path).unwrap();
        assert_eq!(phrase.split_whitespace().count(), 24);
        // The mnemonic never appears on stdout.
        assert!(!String::from_utf8_lossy(&run_new_stdout(network, &path)).contains(&phrase));

        let restored = json(&run(
            &["restore", "--network", network, "--json"],
            Some(&phrase),
        ));
        assert_eq!(keys(&new), keys(&restored), "{network}");
        assert_eq!(restored["seed_file"], Value::Null);

        let address = json(&run(
            &["address", "--network", network, "--json"],
            Some(&phrase),
        ));
        assert_eq!(keys(&new), keys(&address), "{network}");
    }

    // Refuses to overwrite, and prints no addresses in that case.
    fs::write(&seed_path, "keep me\n").unwrap();
    let out = run(
        &["new", "--network", "testnet", "--seed-file", seed_arg],
        None,
    );
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("refusing to overwrite"));
    assert_eq!(fs::read_to_string(&seed_path).unwrap(), "keep me\n");
}

/// Runs `new` with a fresh seed file next to `path` and returns its text stdout.
fn run_new_stdout(network: &str, path: &Path) -> Vec<u8> {
    let other = path.with_extension("text");
    let out = run(
        &[
            "new",
            "--network",
            network,
            "--seed-file",
            other.to_str().unwrap(),
        ],
        None,
    );
    assert!(out.status.success());
    let phrase = fs::read_to_string(&other).unwrap();
    assert!(!String::from_utf8_lossy(&out.stdout).contains(phrase.trim()));
    out.stdout
}

#[test]
fn new_needs_a_seed_destination() {
    let out = run(&["new", "--network", "testnet"], None);
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--seed-file"));
}

#[test]
fn print_seed_prints_a_restorable_mnemonic() {
    let new = json(&run(
        &["new", "--network", "testnet", "--print-seed", "--json"],
        None,
    ));
    let phrase = new["mnemonic"].as_str().unwrap();
    assert_eq!(phrase.split(' ').count(), 24);
    assert_eq!(new["seed_file"], Value::Null);
    let restored = json(&run(
        &["restore", "--network", "testnet", "--json"],
        Some(phrase),
    ));
    assert_eq!(keys(&new), keys(&restored));

    let text = run(&["new", "--network", "testnet", "--print-seed"], None);
    assert!(String::from_utf8_lossy(&text.stdout).contains("Mnemonic (SECRET"));
}

#[test]
fn restore_text_output_and_zebrad_line() {
    let out = run(&["restore", "--network", "testnet"], Some(MNEMONIC));
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("  tcutest1"), "{stdout}");
    // PLAN P39: the miner address is the PQ3 `tcpq` address; the legacy transparent address
    // isn't printed unless asked for.
    assert!(
        stdout.contains(
            "miner_address = \"tcpqtest1qyq2djnn5h3p37f3zsetlvw6e0fhejr48l8c03p4rh45hccph4jjuwmyat8\""
        ),
        "{stdout}"
    );
    assert!(stdout.contains("PLAN P6"), "{stdout}");
    assert!(
        !stdout.contains("TmR7C5o1UJjundrSnH2Z2wuy5Yu2xxsrY4W"),
        "{stdout}"
    );
    assert!(!stdout.contains("Legacy transparent"), "{stdout}");
    assert!(!stdout.contains("secret key"), "{stdout}");
    assert!(out.stderr.is_empty(), "no warning on Testnet");

    let out = run(
        &["restore", "--network", "testnet", "--legacy-transparent"],
        Some(MNEMONIC),
    );
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("Legacy transparent address (P2PKH, m/44'/1'/0'/0/0"));
    assert!(
        stdout.contains("  TmR7C5o1UJjundrSnH2Z2wuy5Yu2xxsrY4W"),
        "{stdout}"
    );
    assert!(
        stdout.contains("miner_address = \"tcpqtest1"),
        "still the recommended miner address: {stdout}"
    );
}

#[test]
fn legacy_transparent_address_only_with_its_flag() {
    let v = json(&run(
        &["restore", "--network", "testnet", "--json"],
        Some(MNEMONIC),
    ));
    assert!(v.get("transparent_address").is_none());
    assert!(v.get("transparent_path").is_none());
    assert!(v.get("legacy_unified_address").is_none());
    let legacy = json(&run(
        &[
            "restore",
            "--network",
            "testnet",
            "--json",
            "--legacy-transparent",
        ],
        Some(MNEMONIC),
    ));
    assert_eq!(
        legacy["transparent_address"],
        "TmR7C5o1UJjundrSnH2Z2wuy5Yu2xxsrY4W"
    );
    assert_eq!(legacy["transparent_path"], "m/44'/1'/0'/0/0");
    assert!(
        legacy["legacy_unified_address"]
            .as_str()
            .unwrap()
            .starts_with("tcutest1")
    );
    assert_ne!(legacy["legacy_unified_address"], legacy["unified_address"]);
    assert_eq!(legacy["unified_address"], v["unified_address"]);
    assert_eq!(legacy["pq_address"], v["pq_address"]);
}

/// The SLH-DSA secret key is printed only with `--print-pq-secret-key`, and then with a warning
/// on stderr (and in the JSON `warnings`).
#[test]
fn pq_secret_key_only_with_its_flag_and_a_warning() {
    for json_flag in [false, true] {
        let mut args = vec!["restore", "--network", "testnet"];
        if json_flag {
            args.push("--json");
        }
        let plain = run(&args, Some(MNEMONIC));
        assert!(plain.status.success());
        assert!(plain.stderr.is_empty());
        let stdout = String::from_utf8(plain.stdout).unwrap();
        assert!(!stdout.contains("pq_secret_key"), "{stdout}");
        assert!(!stdout.contains("SECRET"), "{stdout}");

        args.push("--print-pq-secret-key");
        let out = run(&args, Some(MNEMONIC));
        assert!(out.status.success());
        let stderr = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(
            stderr.contains("WARNING: --print-pq-secret-key prints the SLH-DSA secret key"),
            "{stderr}"
        );
        let stdout = String::from_utf8(out.stdout.clone()).unwrap();
        let key = if json_flag {
            let v = json(&out);
            assert!(
                v["warnings"][0]
                    .as_str()
                    .unwrap()
                    .contains("--print-pq-secret-key")
            );
            v["pq_secret_key"].as_str().unwrap().to_string()
        } else {
            assert!(stdout.contains("secret key of the tcpq address (SECRET"));
            stdout
                .lines()
                .skip_while(|l| !l.contains("secret key of the tcpq address"))
                .nth(1)
                .unwrap()
                .trim()
                .to_string()
        };
        assert_eq!(key.len(), 128, "64-byte FIPS 205 secret key, hex");
        assert!(key.bytes().all(|b| b.is_ascii_hexdigit()));
    }
}

#[test]
fn json_fields_are_stable() {
    let v = json(&run(
        &[
            "address",
            "--network",
            "testnet",
            "--account",
            "2",
            "--index",
            "9",
            "--json",
        ],
        Some(MNEMONIC),
    ));
    let mut fields: Vec<_> = v.as_object().unwrap().keys().cloned().collect();
    fields.sort();
    assert_eq!(
        fields,
        [
            "account",
            "address_index",
            "coin_type",
            "ironwood_path",
            "network",
            "pq_address",
            "pq_key_hash",
            "pq_path",
            "seed_file",
            "ufvk",
            "unified_address",
            "warnings",
        ]
    );
    assert_eq!(v["account"], 2);
    assert_eq!(v["address_index"], 9);
    assert_eq!(v["coin_type"], 1);
    assert_eq!(
        v["pq_path"],
        "ZIP 32 registered \"TCASH PQ3 SLH-DSA\": 21584'/1'/2'/9'"
    );
    assert_eq!(v["warnings"], serde_json::json!([]));
}

#[test]
fn mainnet_warns() {
    let out = run(
        &[
            "restore",
            "--network",
            "mainnet",
            "--json",
            "--legacy-transparent",
        ],
        Some(MNEMONIC),
    );
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(
        stderr.contains("WARNING: TCASH Mainnet has NOT launched"),
        "{stderr}"
    );
    let v = json(&out);
    assert!(v["warnings"][0].as_str().unwrap().contains("NOT launched"));
    assert!(v["unified_address"].as_str().unwrap().starts_with("tcu1"));
    assert!(v["transparent_address"].as_str().unwrap().starts_with("T1"));
    assert!(v["pq_address"].as_str().unwrap().starts_with("tcpq1"));
}

#[test]
fn bad_input_is_refused() {
    let bad = MNEMONIC.replace("art", "able");
    let out = run(&["restore", "--network", "testnet"], Some(&bad));
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("invalid BIP 39 mnemonic"));

    let out = run(&["restore", "--network", "testnet"], Some(""));
    assert!(!out.status.success());

    let out = run(&["restore", "--network", "zcash"], Some(MNEMONIC));
    assert!(!out.status.success());

    let out = run(
        &["address", "--network", "testnet", "--index", "2147483648"],
        Some(MNEMONIC),
    );
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("invalid address index"));
}

#[test]
fn mnemonic_is_not_a_cli_argument() {
    let out = run(&["restore", "--network", "testnet", MNEMONIC], None);
    assert!(!out.status.success());
}
