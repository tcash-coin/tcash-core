//! The `tcash` binary, run as a script or agent would: `--json`, no terminal, exit codes.

use std::path::Path;
use std::process::{Command, Output};

use serde_json::Value;

fn tcash(home: &Path, args: &[&str]) -> (i32, Value, Output) {
    let out = Command::new(env!("CARGO_BIN_EXE_tcash"))
        .args(args)
        .env("TCASH_HOME", home)
        // No update check (PLAN P54) in tests: never a request to GitHub.
        .env("TCASH_NO_UPDATE_CHECK", "1")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let doc = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
    (out.status.code().unwrap(), doc, out)
}

#[test]
fn init_json_then_refuses_to_overwrite() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    let (code, doc, _) = tcash(&home, &["init", "--network", "regtest", "--json"]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["schema"], "tcash.cli/1");
    assert_eq!(doc["command"], "init");
    assert_eq!(doc["ok"], true);
    assert_eq!(doc["data"]["network"], "regtest");
    // The Testnet release key is built in (PLAN P48): the next step installs a signed release.
    assert_eq!(
        doc["data"]["next_steps"],
        serde_json::json!(["tcash install"])
    );
    let config = std::fs::read(home.join("config.toml")).unwrap();

    let (code, doc, _) = tcash(&home, &["init", "--network", "testnet", "--json", "--yes"]);
    assert_eq!(code, 4, "{doc}");
    assert_eq!(doc["ok"], false);
    assert_eq!(doc["error"]["code"], "already_exists");
    assert_eq!(std::fs::read(home.join("config.toml")).unwrap(), config);
}

/// PLAN P58: `init` (text) says where the wallet is and how to view the recovery phrase; the
/// phrase itself never appears.
#[cfg(unix)]
#[test]
fn init_says_where_the_wallet_is_and_how_to_see_the_phrase() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    let build = d.path().join("build");
    fake_build(&build);
    tcash(
        &home,
        &["install", "--from-dir", build.to_str().unwrap(), "--json"],
    );
    let (code, _, out) = tcash(&home, &["init", "--network", "regtest"]);
    assert_eq!(code, 0);
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains(&format!(
            "Wallet created in {}: ready to receive and mine.",
            home.join("wallet/regtest").display()
        )),
        "{text}"
    );
    assert!(
        text.contains("View your recovery phrase any time: tcash wallet backup --show"),
        "{text}"
    );
    assert!(text.contains("Next:\n  tcash mine start"), "{text}");
}

#[test]
fn usage_errors_are_json_with_exit_2() {
    let d = tempfile::tempdir().unwrap();
    let (code, doc, _) = tcash(d.path(), &["init", "--network", "zcash", "--json"]);
    assert_eq!(code, 2);
    assert_eq!(doc["error"]["code"], "usage");
    let (code, doc, _) = tcash(d.path(), &["init", "--network", "mainnet", "--json"]);
    assert_eq!(code, 9, "{doc}");
    assert_eq!(doc["error"]["code"], "unsupported");
}

#[test]
fn text_mode_errors_go_to_stderr() {
    let d = tempfile::tempdir().unwrap();
    tcash(d.path(), &["init", "--network", "regtest"]);
    let (code, _, out) = tcash(d.path(), &["init", "--network", "regtest"]);
    assert_eq!(code, 4);
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("already initialized"));
}

/// A fake pool miner: records its arguments, prints a speed report, an accepted, a stale and a
/// duplicate share in nheqminer's format, then runs until stopped.
#[cfg(unix)]
const FAKE_MINER: &str = r#"#!/bin/sh
echo "$*" > "$0.args"
echo "[10:00:00] Using SSE2: YES"
echo "[10:00:01][0x7] Speed [15 sec]: 3.5 I/s, 6.5 Sols/s"
echo "[10:00:02] stratum | Accepted share #1"
echo "[10:00:03] stratum | Rejected share #2 (job not found)"
echo "[10:00:04] stratum | Rejected share #3 (duplicate share)"
exec sleep 120
"#;

/// Fake binaries: a `tcash-wallet` script that behaves like the wallet's offline commands.
#[cfg(unix)]
fn fake_build(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(dir).unwrap();
    let wallet = r#"#!/bin/sh
case "$*" in
  --version) echo "tcash-wallet 0.0.0-test" ;;
  *generate-encryption-identity*) touch "$2/encryption-identity.txt" ;;
  *init-wallet-encryption*) touch "$2/wallet.db" ;;
  *generate-mnemonic*) echo "Seed fingerprint: zip32seedfp1test" ;;
  *"import-mnemonic --phrase-file -"*)
    echo "$*" > "$2/import.args"
    [ -f "$2/exit-early" ] && exit 3
    read -r phrase
    case "$phrase" in
      "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about")
        touch "$2/wallet.db"; echo "Seed fingerprint: zip32seedfp1restored" ;;
      *) echo "Error: mnemonic contains an unknown word: $phrase" >&2; echo "$phrase"; exit 1 ;;
    esac ;;
esac
"#;
    for (b, body) in [
        ("zebrad", "#!/bin/sh\n"),
        ("tcash-wallet", wallet),
        ("tcash-wallet-zebra", "#!/bin/sh\n"),
        ("tcash-nheqminer", FAKE_MINER),
    ] {
        let p = dir.join(b);
        std::fs::write(&p, body).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn install_from_dir_is_idempotent_needs_init_and_creates_the_wallet() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    let build = d.path().join("build");
    fake_build(&build);
    let dir = build.to_str().unwrap();
    // PLAN P57: `install` works before `init` (the one-line installer runs it first): the
    // binaries are installed, nothing else is set up, and `init` is next.
    let (code, doc, _) = tcash(&home, &["install", "--from-dir", dir, "--json"]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["data"]["wallet"]["state"], "pending_init", "{doc}");
    assert_eq!(doc["data"]["next_steps"], serde_json::json!(["tcash init"]));
    assert!(home.join("bin/zebrad").is_file());
    assert!(!home.join("config.toml").exists());
    // Then `init` creates the config and the wallet at once, usable at once (PLAN P58): the
    // next step is mining; the backup is a reminder.
    let (code, doc, _) = tcash(&home, &["init", "--network", "regtest", "--json"]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["data"]["wallet"]["state"], "created", "{doc}");
    assert_eq!(doc["data"]["wallet"]["backup_required"], true, "{doc}");
    assert_eq!(
        doc["data"]["next_steps"],
        serde_json::json!(["tcash mine start"])
    );
    let (code, doc, _) = tcash(&home, &["install", "--from-dir", dir, "--json"]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["data"]["changed"], false, "{doc}");
    assert_eq!(doc["data"]["wallet"]["state"], "existing", "{doc}");
    // From an empty home: `init` first, then `install` creates the wallet `init` left pending.
    let home = d.path().join("home2");
    tcash(&home, &["init", "--network", "regtest", "--json"]);
    let (code, doc, _) = tcash(&home, &["install", "--from-dir", dir, "--json"]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["data"]["changed"], true);
    assert_eq!(doc["data"]["signature_verified"], false);
    assert_eq!(doc["warnings"].as_array().unwrap().len(), 1);
    assert_eq!(doc["data"]["wallet"]["state"], "created", "{doc}");
    assert_eq!(
        doc["data"]["next_steps"],
        serde_json::json!(["tcash mine start"]),
        "{doc}"
    );
    assert_eq!(
        doc["data"]["wallet"]["seed_fingerprint"],
        "zip32seedfp1test"
    );
    assert!(home.join("wallet/regtest/state.json").exists());
    let (code, doc, _) = tcash(&home, &["install", "--from-dir", dir, "--json"]);
    assert_eq!((code, doc["data"]["changed"].as_bool()), (0, Some(false)));
    assert_eq!(doc["data"]["wallet"]["state"], "existing");
    // init never overwrites the wallet.
    let (code, doc, _) = tcash(&home, &["init", "--network", "regtest", "--json", "--yes"]);
    assert_eq!(
        (code, doc["error"]["code"].as_str()),
        (4, Some("already_exists"))
    );
    // The phrase is never shown in JSON or without a terminal.
    let (code, doc, _) = tcash(&home, &["wallet", "backup", "--show", "--json"]);
    assert_eq!((code, doc["error"]["code"].as_str()), (2, Some("usage")));
    let (code, doc, _) = tcash(&home, &["wallet", "backup", "--json"]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["data"]["backup_confirmed"], false);
    // Confirming without a terminal needs --backup-confirmed; --yes does not answer it
    // (PLAN-ONBOARDING §9.4), and the hint names the exact command.
    for args in [
        &["wallet", "backup", "--confirm", "--json"][..],
        &["wallet", "backup", "--confirm", "--yes", "--json"][..],
    ] {
        let (code, doc, _) = tcash(&home, args);
        assert_eq!(
            (code, doc["error"]["code"].as_str()),
            (8, Some("confirmation_required")),
            "{doc}"
        );
        assert!(
            doc["error"]["hint"]
                .as_str()
                .unwrap()
                .contains("run: tcash wallet backup --confirm --backup-confirmed"),
            "{doc}"
        );
    }
    let (code, doc, _) = tcash(&home, &["wallet", "backup", "--json"]);
    assert_eq!(doc["data"]["backup_confirmed"], false, "{doc}");
    assert_eq!(code, 0);
    // --backup-confirmed can't be combined with showing the phrase.
    let (code, _, _) = tcash(
        &home,
        &["wallet", "backup", "--backup-confirmed", "--show", "--json"],
    );
    assert_eq!(code, 2);
    // Audit FC-31 (a): nobody can have written down a phrase that was never shown or written out.
    let (code, doc, _) = tcash(
        &home,
        &[
            "wallet",
            "backup",
            "--confirm",
            "--backup-confirmed",
            "--json",
        ],
    );
    assert_eq!(
        (code, doc["error"]["code"].as_str()),
        (8, Some("confirmation_required")),
        "{doc}"
    );
    assert!(
        doc["error"]["message"]
            .as_str()
            .unwrap()
            .contains("never shown or written out"),
        "{doc}"
    );
    assert!(
        doc["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("tcash wallet backup --to-file <FILE>"),
        "{doc}"
    );
    // The wallet isn't running: RPC commands say so.
    let (code, doc, _) = tcash(&home, &["wallet", "balance", "--json"]);
    assert_eq!(
        (code, doc["error"]["code"].as_str()),
        (6, Some("not_running")),
        "{doc}"
    );
    // Hints give the exact command to run.
    assert_eq!(doc["error"]["hint"], "run: tcash node start");
    // A release install from a URL without a signed SHA256SUMS fails before anything is
    // installed (here the local build dir has no SHA256SUMS: a network/fetch error).
    let (code, doc, _) = tcash(&home, &["update", "--url", dir, "--json"]);
    assert_eq!(
        (code, doc["error"]["code"].as_str()),
        (13, Some("network")),
        "{doc}"
    );
}

#[test]
fn node_commands_without_binaries() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    tcash(&home, &["init", "--network", "regtest", "--json"]);
    let (code, doc, _) = tcash(&home, &["node", "start", "--json"]);
    assert_eq!(
        (code, doc["error"]["code"].as_str()),
        (11, Some("binary_missing")),
        "{doc}"
    );
    let (code, doc, _) = tcash(&home, &["node", "status", "--json"]);
    assert_eq!(code, 0);
    assert_eq!(doc["command"], "node status");
    assert_eq!(doc["data"]["process"]["running"], false);
    let (code, doc, _) = tcash(&home, &["node", "stop", "--json"]);
    assert_eq!(
        (code, doc["data"]["node"].as_str()),
        (0, Some("not_running"))
    );
    let (code, doc, _) = tcash(&home, &["node", "logs", "--json"]);
    assert_eq!(code, 0);
    assert_eq!(doc["data"]["lines"].as_array().unwrap().len(), 0);
}

/// Audit S9: any command rotates a log that reached 64 MiB, in place (its process may be
/// writing it), and leaves smaller ones alone.
#[test]
fn audit_s9_any_command_rotates_a_full_log() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    tcash(&home, &["init", "--network", "regtest", "--json"]);
    let logs = home.join("logs");
    let big = logs.join("zebrad-regtest.log");
    let small = logs.join("tcash-wallet-regtest.log");
    let mut text = b"first line\n".to_vec();
    text.resize(64 << 20, b'x');
    std::fs::write(&big, &text).unwrap();
    std::fs::write(&small, "small\n").unwrap();
    let (code, _, _) = tcash(&home, &["node", "status", "--json"]);
    assert_eq!(code, 0);
    assert_eq!(
        std::fs::metadata(&big).unwrap().len(),
        0,
        "emptied in place"
    );
    assert_eq!(
        std::fs::metadata(logs.join("zebrad-regtest.log.1"))
            .unwrap()
            .len(),
        64 << 20
    );
    assert_eq!(std::fs::read_to_string(&small).unwrap(), "small\n");
    assert!(!logs.join("tcash-wallet-regtest.log.1").exists());
}

/// PLAN P61 (2): `node reset` needs a confirmation, then deletes this network's node state and
/// nothing else (not the wallet, not config.toml, not the node's generated config), and says
/// what to do about a wallet that scanned a chain of the node's own.
#[test]
fn node_reset_deletes_the_node_state_only() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    tcash(&home, &["init", "--network", "testnet", "--json"]);
    let state = home.join("node/testnet/state");
    std::fs::create_dir_all(state.join("v27/testnet")).unwrap();
    std::fs::write(state.join("v27/testnet/CURRENT"), "x").unwrap();
    std::fs::write(home.join("node/testnet/zebrad.toml"), "x").unwrap();
    let wallet = home.join("wallet/testnet");
    std::fs::create_dir_all(&wallet).unwrap();
    std::fs::write(wallet.join("wallet.db"), "w").unwrap();
    let config = std::fs::read(home.join("config.toml")).unwrap();

    // Without a terminal and without --yes: refused, nothing deleted.
    let (code, doc, _) = tcash(&home, &["node", "reset", "--json"]);
    assert_eq!(
        (code, doc["error"]["code"].as_str()),
        (8, Some("confirmation_required")),
        "{doc}"
    );
    assert!(
        doc["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("node reset --json --yes"),
        "{doc}"
    );
    assert!(state.join("v27/testnet/CURRENT").exists());

    let (code, doc, _) = tcash(&home, &["node", "reset", "--yes", "--json"]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["command"], "node reset");
    let data = &doc["data"];
    assert_eq!(data["network"], "testnet");
    assert_eq!(data["removed"], true);
    assert_eq!(data["node"], "not_running");
    assert_eq!(data["wallet"], "not_running");
    assert_eq!(data["wallet_exists"], true);
    assert_eq!(data["next_steps"][0], "tcash node start");
    assert!(
        data["state_dir"]
            .as_str()
            .unwrap()
            .ends_with("node/testnet/state")
    );
    assert!(!state.exists());
    assert!(home.join("node/testnet/zebrad.toml").exists());
    assert_eq!(std::fs::read(wallet.join("wallet.db")).unwrap(), b"w");
    assert_eq!(std::fs::read(home.join("config.toml")).unwrap(), config);
    let warning = doc["warnings"][0].as_str().unwrap();
    assert!(warning.contains("the wallet was kept"), "{warning}");
    assert!(
        warning.contains("tcash init --restore --phrase-file <FILE> --network testnet"),
        "{warning}"
    );

    // Again: nothing left to delete, still fine.
    let (code, doc, _) = tcash(&home, &["node", "reset", "--yes", "--json"]);
    assert_eq!((code, &doc["data"]["removed"]), (0, &Value::Bool(false)));
}

#[test]
fn doctor_fails_with_data_and_status_never_fails() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    let (code, doc, _) = tcash(&home, &["status", "--json"]);
    assert_eq!(
        (code, doc["error"]["code"].as_str()),
        (3, Some("not_initialized"))
    );
    assert_eq!(doc["error"]["hint"], "run: tcash init --network testnet");
    tcash(&home, &["init", "--network", "regtest", "--json"]);
    let (code, doc, _) = tcash(&home, &["doctor", "--json"]);
    assert_eq!(code, 7, "{doc}");
    assert_eq!(doc["ok"], false);
    assert_eq!(doc["error"]["code"], "checks_failed");
    let checks = doc["data"]["checks"].as_array().unwrap();
    let binaries = checks.iter().find(|c| c["id"] == "binaries").unwrap();
    assert_eq!(binaries["status"], "fail");
    // A signed release exists (Testnet key, PLAN P48): the fix installs it.
    assert_eq!(binaries["fix"], "run: tcash install");
    let (code, doc, _) = tcash(&home, &["status", "--json"]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["data"]["network"], "regtest");
    assert_eq!(doc["data"]["node"]["process"]["running"], false);
    assert_eq!(doc["data"]["wallet"]["exists"], false);
    assert_eq!(doc["data"]["mining"]["enabled"], false);
    assert_eq!(doc["data"]["sync"]["synced"], false);
    assert_eq!(doc["data"]["sync"]["wallet_synced"], Value::Null);
    assert_eq!(doc["data"]["wait"], Value::Null);
    // Waiting for a node that isn't running would never end: exit 6 at once.
    let (code, doc, _) = tcash(
        &home,
        &["status", "--wait", "synced", "--timeout", "30", "--json"],
    );
    assert_eq!(
        (code, doc["error"]["code"].as_str()),
        (6, Some("not_running")),
        "{doc}"
    );
    assert_eq!(doc["error"]["hint"], "run: tcash node start");
    let (code, doc, _) = tcash(&home, &["status", "--timeout", "30", "--json"]);
    assert_eq!(
        (code, doc["error"]["code"].as_str()),
        (2, Some("usage")),
        "{doc}"
    );
    // Waiting for a block while mining is off would never end either (agent trial 2, item 3).
    let (code, doc, _) = tcash(
        &home,
        &[
            "mine",
            "status",
            "--wait",
            "block",
            "--timeout",
            "30",
            "--json",
        ],
    );
    assert_eq!(
        (code, doc["error"]["code"].as_str()),
        (6, Some("not_running")),
        "{doc}"
    );
    assert_eq!(doc["error"]["hint"], "run: tcash mine start");
    let (code, _, _) = tcash(&home, &["mine", "status", "--timeout", "30", "--json"]);
    assert_eq!(code, 2);
    let (code, _, _) = tcash(&home, &["mine", "status", "--wait", "shares", "--json"]);
    assert_eq!(code, 2);
}

/// CLI UX1-5: after `wallet backup --to-file`, `status` says the phrase was exported and only
/// its offline backup isn't confirmed (`wallet.backup_exported_to`), not "not backed up yet".
#[cfg(unix)]
#[test]
fn ux1_status_says_an_exported_phrase_awaits_confirmation() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    let build = d.path().join("build");
    fake_build(&build);
    tcash(&home, &["init", "--network", "regtest", "--json"]);
    let (code, doc, _) = tcash(
        &home,
        &["install", "--from-dir", build.to_str().unwrap(), "--json"],
    );
    assert_eq!(code, 0, "{doc}");
    let (_, doc, _) = tcash(&home, &["status", "--json"]);
    assert_eq!(
        doc["data"]["wallet"]["backup_exported_to"],
        serde_json::json!([])
    );
    assert!(
        doc["warnings"][0]
            .as_str()
            .unwrap()
            .starts_with("the recovery phrase is not backed up yet"),
        "{doc}"
    );
    // What `--to-file` records (the fake wallet can't export a phrase).
    let phrase = d.path().join("phrase.txt");
    std::fs::write(&phrase, "words").unwrap();
    let state = home.join("wallet/regtest/state.json");
    let mut s: Value = serde_json::from_slice(&std::fs::read(&state).unwrap()).unwrap();
    s["phrase_files"] = serde_json::json!([phrase.to_str().unwrap()]);
    std::fs::write(&state, s.to_string()).unwrap();
    let (code, doc, _) = tcash(&home, &["status", "--json"]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["data"]["wallet"]["backup_confirmed"], false);
    assert_eq!(
        doc["data"]["wallet"]["backup_exported_to"],
        serde_json::json!([phrase.to_str().unwrap()])
    );
    let w = doc["warnings"][0].as_str().unwrap();
    assert!(
        w.starts_with(&format!(
            "Recovery phrase exported to {}; offline backup not confirmed yet: ",
            phrase.display()
        )) && w.contains("run: tcash wallet backup --confirm"),
        "{w}"
    );
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_tcash"))
        .args(["status"])
        .env("TCASH_HOME", &home)
        .env("TCASH_NO_UPDATE_CHECK", "1")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains(&format!(
            "\nBackup:    Recovery phrase exported to {};",
            phrase.display()
        )) && !text.contains("not backed up yet"),
        "{text}"
    );
    let (_, doc, _) = tcash(&home, &["doctor", "--json"]);
    let checks = doc["data"]["checks"].as_array().unwrap();
    let b = checks.iter().find(|c| c["id"] == "wallet_backup").unwrap();
    assert!(
        b["message"]
            .as_str()
            .unwrap()
            .starts_with("Recovery phrase exported to "),
        "{b}"
    );
}

/// CLI UX1-4: `doctor` names an occupied port and gives a `config.toml` snippet with a free one.
#[test]
fn ux1_doctor_gives_free_ports_for_occupied_ones() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    tcash(&home, &["init", "--network", "regtest", "--json"]);
    let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = held.local_addr().unwrap().port();
    let config = home.join("config.toml");
    let text = std::fs::read_to_string(&config).unwrap();
    assert!(text.contains("\n[node]\n"), "{text}");
    std::fs::write(
        &config,
        text.replace("\n[node]\n", &format!("\n[node]\nrpc_port = {port}\n")),
    )
    .unwrap();
    let (code, doc, _) = tcash(&home, &["doctor", "--json"]);
    assert_eq!(code, 7, "{doc}");
    let checks = doc["data"]["checks"].as_array().unwrap();
    let ports = checks.iter().find(|c| c["id"] == "ports").unwrap();
    assert_eq!(ports["status"], "fail", "{ports}");
    assert_eq!(
        ports["message"],
        format!("in use by another program: RPC {port}")
    );
    let fix = ports["fix"].as_str().unwrap();
    assert!(fix.contains(config.to_str().unwrap()), "{fix}");
    let (_, snippet) = fix.split_once(":\n").unwrap();
    let free: u16 = snippet
        .strip_prefix("[node]\nrpc_port = ")
        .unwrap()
        .parse()
        .unwrap();
    assert!(free > port, "{fix}");
    // Text: the snippet indented under the check, still copyable.
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_tcash"))
        .args(["doctor"])
        .env("TCASH_HOME", &home)
        .env("TCASH_NO_UPDATE_CHECK", "1")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    // Under the fix's text: 7 + 14 + 6 spaces.
    let pad = " ".repeat(27);
    assert!(
        text.contains(&format!("\n{pad}[node]\n{pad}rpc_port = {free}\n")),
        "{text}"
    );
    drop(held);
}

#[cfg(unix)]
#[test]
fn pool_mining_runs_the_miner_like_the_node() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    let build = d.path().join("build");
    fake_build(&build);
    tcash(&home, &["init", "--network", "regtest", "--json"]);
    let (code, doc, _) = tcash(
        &home,
        &["install", "--from-dir", build.to_str().unwrap(), "--json"],
    );
    assert_eq!(code, 0, "{doc}");
    let to = format!("tcpqregtest1{}", "q".repeat(60));
    let start = [
        "mine",
        "start",
        "--pool",
        "stratum+tcp://127.0.0.1:3333",
        "--cpu",
        "2",
        "--worker",
        "rig1",
        "--to",
        &to,
        "--json",
    ];
    // --worker and --gpu are for pool mining only.
    let (code, _, _) = tcash(&home, &["mine", "start", "--worker", "w", "--json"]);
    assert_eq!(code, 2);
    let (code, doc, _) = tcash(&home, &["mine", "start", "--gpu", "--json"]);
    assert_eq!(
        (code, doc["error"]["code"].as_str()),
        (2, Some("usage")),
        "{doc}"
    );
    assert!(
        doc["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("--pool <URL> --gpu")
    );
    let (code, doc, _) = tcash(
        &home,
        &["mine", "start", "--pool", "stratum+ssl://p:1", "--json"],
    );
    assert_eq!(code, 9, "{doc}");

    let (code, doc, _) = tcash(&home, &start);
    assert_eq!(code, 0, "{doc}");
    // The pool finds the blocks: no block of this node's to wait for.
    let (code, wait, _) = tcash(&home, &["mine", "status", "--wait", "block", "--json"]);
    assert_eq!(
        (code, wait["error"]["code"].as_str()),
        (9, Some("unsupported")),
        "{wait}"
    );
    let data = &doc["data"];
    assert_eq!(data["backend"], "pool");
    // `sync`, as in `status` (the fake node isn't running).
    assert_eq!(data["sync"]["synced"], false, "{doc}");
    assert_eq!(data["sync"]["node_synced"], false, "{doc}");
    // PLAN P58: mining works before the backup; a field and a warning remind until it is done.
    assert_eq!(data["backup_confirmed"], false, "{doc}");
    assert!(
        doc["warnings"]
            .to_string()
            .contains("the recovery phrase is not backed up yet"),
        "{doc}"
    );
    let (_, status, _) = tcash(&home, &["status", "--json"]);
    assert_eq!(
        status["data"]["wallet"]["backup_confirmed"], false,
        "{status}"
    );
    assert!(
        status["warnings"]
            .to_string()
            .contains("tcash wallet backup --show"),
        "{status}"
    );
    assert_eq!(data["active"], true, "{doc}");
    assert_eq!(data["cpu_threads"], 2);
    assert_eq!(data["pool"]["solver"], "cpu");
    assert_eq!(data["pool"]["worker"], "rig1");
    assert_eq!(data["pool"]["user"], format!("{to}.rig1"));
    let pid = data["pool"]["miner"]["pid"].as_u64().unwrap();
    let warnings = doc["warnings"].to_string();
    assert!(
        warnings.contains("payout") && warnings.contains("transparent"),
        "{warnings}"
    );
    let args = std::fs::read_to_string(home.join("bin/tcash-nheqminer.args")).unwrap();
    assert_eq!(args.trim(), format!("-l 127.0.0.1:3333 -u {to}.rig1 -t 2"));

    // Status: hash rate and shares from the miner's log.
    let (code, doc, _) = tcash(&home, &["mine", "status", "--json"]);
    assert_eq!(code, 0);
    let stats = &doc["data"]["pool"]["stats"];
    assert_eq!(stats["hashrate_sols"], 6.5, "{doc}");
    assert_eq!(stats["shares_accepted"], 1);
    // Stale and duplicate shares are counted apart from bad work, and don't fail `doctor`.
    assert_eq!(stats["shares_rejected"], 0);
    assert_eq!(stats["shares_stale"], 1);
    assert_eq!(stats["shares_duplicate"], 1);
    let (_, doc, _) = tcash(&home, &["doctor", "--json"]);
    let check = doc["data"]["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "pool_miner")
        .unwrap()
        .clone();
    assert_eq!(check["status"], "ok", "{check}");
    assert!(
        check["message"]
            .as_str()
            .unwrap()
            .ends_with("1 shares accepted, 0 rejected, 1 stale, 1 duplicate"),
        "{check}"
    );

    // Idempotent: the same settings keep the same process; new ones restart it.
    let (_, doc, _) = tcash(
        &home,
        &start[..start.len() - 1]
            .iter()
            .chain(&["--json"])
            .copied()
            .collect::<Vec<_>>(),
    );
    assert_eq!(doc["data"]["pool"]["miner"]["pid"].as_u64(), Some(pid));
    let (code, doc, _) = tcash(&home, &["mine", "start", "--cpu", "3", "--json"]);
    assert_eq!(code, 0, "{doc}");
    assert_ne!(doc["data"]["pool"]["miner"]["pid"].as_u64(), Some(pid));
    assert_eq!(doc["data"]["cpu_threads"], 3);

    // node stop leaves the pool miner (it doesn't need the node) and says so.
    let (code, doc, _) = tcash(&home, &["node", "stop", "--json"]);
    assert_eq!(code, 0);
    assert!(
        doc["warnings"].to_string().contains("tcash mine stop"),
        "{doc}"
    );

    let (code, doc, _) = tcash(&home, &["mine", "stop", "--json"]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["data"]["active"], false);
    assert_eq!(doc["data"]["pool"]["miner"]["running"], false);
    assert!(!home.join("miner/regtest/tcash-nheqminer.pid").exists());
    let (_, doc, _) = tcash(&home, &["mine", "stop", "--json"]);
    assert_eq!(doc["ok"], true, "idempotent");
}

/// CLI2-11: a pool miner that exits at once changes nothing: config.toml stays, and a pool
/// miner it was to replace runs again with its old settings.
#[cfg(unix)]
#[test]
fn a_pool_miner_that_fails_to_start_leaves_mining_as_it_was() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    let build = d.path().join("build");
    fake_build(&build);
    // This miner exits at once when asked for 3 threads or for the pool on port 4444.
    write_exe(
        &build.join("tcash-nheqminer"),
        &FAKE_MINER.replacen(
            "#!/bin/sh\n",
            "#!/bin/sh\ncase \"$*\" in *\"-t 3\"*|*:4444*) echo 'cannot connect' >&2; exit 1 ;; esac\n",
            1,
        ),
    );
    tcash(&home, &["init", "--network", "regtest", "--json"]);
    let (code, doc, _) = tcash(
        &home,
        &["install", "--from-dir", build.to_str().unwrap(), "--json"],
    );
    assert_eq!(code, 0, "{doc}");
    let to = format!("tcpqregtest1{}", "q".repeat(60));
    let config = || std::fs::read_to_string(home.join("config.toml")).unwrap();

    // Not mining yet: the failed start leaves config.toml as it was, and mining off.
    let before = config();
    let (code, doc, _) = tcash(
        &home,
        &[
            "mine",
            "start",
            "--pool",
            "127.0.0.1:4444",
            "--to",
            &to,
            "--json",
        ],
    );
    assert_ne!(code, 0, "{doc}");
    assert_eq!(config(), before);
    let (_, doc, _) = tcash(&home, &["mine", "status", "--json"]);
    assert_eq!(doc["data"]["enabled"], false, "{doc}");

    // Pool mining with 2 threads; a failed switch to 3 keeps it running with 2.
    let (code, doc, _) = tcash(
        &home,
        &[
            "mine",
            "start",
            "--pool",
            "127.0.0.1:3333",
            "--cpu",
            "2",
            "--to",
            &to,
            "--json",
        ],
    );
    assert_eq!(code, 0, "{doc}");
    let before = config();
    let (code, doc, _) = tcash(&home, &["mine", "start", "--cpu", "3", "--json"]);
    assert_ne!(code, 0, "{doc}");
    assert_eq!(config(), before);
    let (_, doc, _) = tcash(&home, &["mine", "status", "--json"]);
    assert_eq!(doc["data"]["active"], true, "{doc}");
    assert_eq!(doc["data"]["cpu_threads"], 2, "{doc}");
    assert_eq!(doc["data"]["pool"]["miner"]["running"], true, "{doc}");
    let args = std::fs::read_to_string(home.join("bin/tcash-nheqminer.args")).unwrap();
    assert_eq!(args.trim(), format!("-l 127.0.0.1:3333 -u {to}.tcash -t 2"));
    tcash(&home, &["mine", "stop", "--json"]);
    assert!(!home.join("miner/regtest/tcash-nheqminer.pid").exists());
}

#[cfg(unix)]
#[test]
fn restore_reads_the_phrase_from_a_file_never_from_arguments() {
    let d = tempfile::tempdir().unwrap();
    let build = d.path().join("build");
    fake_build(&build);
    let words = ["abandon"; 11].join(" ") + " about";
    let file = d.path().join("phrase.txt");
    std::fs::write(
        &file,
        format!("# my phrase\n{}\n{}\n", &words[..40], &words[40..]),
    )
    .unwrap();
    let home = d.path().join("home");
    // Without a terminal, --restore needs the file; the hint says how.
    let (code, doc, _) = tcash(
        &home,
        &["init", "--network", "regtest", "--restore", "--json"],
    );
    assert_eq!(code, 2, "{doc}");
    assert!(
        doc["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("--restore --phrase-file <FILE>")
    );
    // Before install: remembered; install doesn't generate a seed; next step names the file.
    let f = file.to_str().unwrap();
    let (code, doc, _) = tcash(
        &home,
        &[
            "init",
            "--network",
            "regtest",
            "--restore",
            "--phrase-file",
            f,
            "--json",
        ],
    );
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["data"]["wallet"]["state"], "pending_restore");
    assert_eq!(
        doc["data"]["next_steps"][1],
        "tcash init --network regtest --restore --phrase-file <FILE>"
    );
    tcash(
        &home,
        &["install", "--from-dir", build.to_str().unwrap(), "--json"],
    );
    // A wrong phrase is refused by the wallet, and nothing is created.
    let bad = d.path().join("bad.txt");
    std::fs::write(&bad, ["abandon"; 12].join(" ")).unwrap();
    let (code, doc, _) = tcash(
        &home,
        &[
            "init",
            "--network",
            "regtest",
            "--restore",
            "--phrase-file",
            bad.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(
        (code, doc["error"]["code"].as_str()),
        (14, Some("rejected")),
        "{doc}"
    );
    // The old flag name still works.
    let (code, doc, _) = tcash(
        &home,
        &[
            "init",
            "--network",
            "regtest",
            "--restore",
            "--mnemonic-file",
            f,
            "--json",
        ],
    );
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["data"]["wallet"]["state"], "created");
    assert_eq!(doc["data"]["wallet"]["restored"], true);
    assert_eq!(
        doc["data"]["wallet"]["seed_fingerprint"],
        "zip32seedfp1restored"
    );
    let args = std::fs::read_to_string(home.join("wallet/regtest/import.args")).unwrap();
    assert!(
        !args.contains("abandon"),
        "the phrase is never an argument: {args}"
    );
}

/// CLI2-10: no word of a refused phrase reaches the output, in JSON or text, whether tcash
/// refuses it (an unknown word, a checksum) or the wallet does (its stderr quotes the phrase).
#[cfg(unix)]
#[test]
fn a_refused_phrase_never_appears_in_the_output() {
    let d = tempfile::tempdir().unwrap();
    let build = d.path().join("build");
    fake_build(&build);
    let home = d.path().join("home");
    tcash(&home, &["init", "--network", "regtest", "--json"]);
    tcash(
        &home,
        &["install", "--from-dir", build.to_str().unwrap(), "--json"],
    );
    std::fs::remove_dir_all(home.join("wallet")).unwrap();
    let cases = [
        // A typo: tcash names its position only.
        (
            "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandn abandon about",
            "word 10 of the recovery phrase",
        ),
        (
            "zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo",
            "checksum",
        ),
        // Valid for tcash; the fake wallet refuses it and prints it to stderr and stdout.
        (
            "legal winner thank year wave sausage worth useful legal winner thank yellow",
            "its error output is not shown",
        ),
    ];
    for (phrase, expected) in cases {
        let file = d.path().join("phrase.txt");
        std::fs::write(&file, format!("{phrase}\n")).unwrap();
        for json in [true, false] {
            let mut args = vec![
                "init",
                "--network",
                "regtest",
                "--restore",
                "--phrase-file",
                file.to_str().unwrap(),
            ];
            if json {
                args.push("--json");
            }
            let (code, _, out) = tcash(&home, &args);
            assert_eq!(code, 14);
            let shown = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(shown.contains(expected), "{shown}");
            for w in phrase.split_whitespace() {
                assert!(!shown.contains(w), "{w:?} shown: {shown}");
            }
            assert!(!home.join("wallet/regtest/wallet.db").exists());
        }
    }
    // CLI2-13: a wallet that exits before reading the phrase is waited for, and its exit status
    // is what the message reports.
    std::fs::write(home.join("wallet/regtest/exit-early"), "").unwrap();
    let (code, doc, _) = tcash(
        &home,
        &[
            "init",
            "--network",
            "regtest",
            "--restore",
            "--phrase-file",
            d.path().join("phrase.txt").to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(code, 14, "{doc}");
    let m = doc["error"]["message"].as_str().unwrap();
    assert!(m.contains("exit status: 3"), "{m}");
    assert!(!home.join("wallet/regtest/wallet.db").exists());
}

/// `tcash` with this PATH (to put a fake `nvidia-smi` on it).
#[cfg(unix)]
fn tcash_path(home: &Path, path: &str, args: &[&str]) -> (i32, Value) {
    let out = Command::new(env!("CARGO_BIN_EXE_tcash"))
        .args(args)
        .env("TCASH_HOME", home)
        .env("TCASH_NO_UPDATE_CHECK", "1")
        .env("PATH", path)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let doc = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
    (out.status.code().unwrap(), doc)
}

#[cfg(unix)]
fn write_exe(p: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(p, body).unwrap();
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
#[test]
fn gpu_mining_uses_the_cuda_miner_on_every_gpu() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    let build = d.path().join("build");
    fake_build(&build);
    write_exe(&build.join("tcash-nheqminer-cuda"), FAKE_MINER);
    // A fake NVIDIA driver with a Pascal GPU, an Ampere RTX 3080 (supported since GPU1) and a
    // Kepler Tesla K80 (unsupported, CLI2-12); one whose driver is too old for CUDA 12; one with
    // the K80 only; one where the dynamic loader can't find the CUDA runtime (GPU1). A fake `ldd`
    // answers for the CUDA runtime.
    let gpus = "0, NVIDIA GeForce GTX 1080, 550.54.14, 6.1\\n1, NVIDIA GeForce RTX 3080, 550.54.14, 8.6\\n";
    let kepler = "2, Tesla K80, 550.54.14, 3.7\\n";
    let cudart_ok = "\\tlibcudart.so.12 => /usr/local/cuda/lib64/libcudart.so.12 (0x1)\\n";
    let driver = |dir: &str, cuda: &str, gpus: &str, ldd: &str| {
        let bin = d.path().join(dir);
        std::fs::create_dir_all(&bin).unwrap();
        write_exe(
            &bin.join("nvidia-smi"),
            &format!(
                "#!/bin/sh\nif [ $# -eq 0 ]; then echo '| NVIDIA-SMI 550.54.14   Driver Version: 550.54.14   CUDA Version: {cuda}  |'\n\
                 else printf '{gpus}'; fi\n"
            ),
        );
        write_exe(&bin.join("ldd"), &format!("#!/bin/sh\nprintf '{ldd}'\n"));
        format!("{}:/usr/bin:/bin", bin.display())
    };
    let new = driver("nv12", "12.4", &format!("{gpus}{kepler}"), cudart_ok);
    let old = driver("nv11", "11.8", gpus, cudart_ok);
    let kepler_only = driver("kepler", "12.4", kepler, cudart_ok);
    let no_runtime = driver("nort", "12.4", gpus, "\\tlibcudart.so.12 => not found\\n");
    let none = "/usr/bin:/bin";
    let b = build.to_str().unwrap();
    tcash(&home, &["init", "--network", "regtest", "--json"]);
    let (code, doc) = tcash_path(
        &home,
        none,
        &["install", "--from-dir", b, "--gpu", "--json"],
    );
    assert_eq!(code, 0, "{doc}");
    assert_eq!(
        doc["data"]["gpu"]["binaries"][0]["name"],
        "tcash-nheqminer-cuda"
    );
    assert!(doc["warnings"].to_string().contains("GPL-3.0"), "{doc}");
    assert!(home.join("bin/MANIFEST-gpu.json").is_file());
    let (_, doc) = tcash_path(
        &home,
        none,
        &["install", "--from-dir", b, "--gpu", "--json"],
    );
    assert_eq!(doc["data"]["gpu"]["changed"], false, "idempotent");

    let to = format!("tcpqregtest1{}", "q".repeat(60));
    let start = [
        "mine",
        "start",
        "--pool",
        "127.0.0.1:3333",
        "--gpu",
        "--to",
        &to,
        "--json",
    ];
    // No NVIDIA driver, or one too old: refused, nothing changed.
    let (code, doc) = tcash_path(&home, none, &start);
    assert_eq!(
        (code, doc["error"]["code"].as_str()),
        (9, Some("unsupported")),
        "{doc}"
    );
    let (code, doc) = tcash_path(&home, &old, &start);
    assert_eq!(code, 9, "{doc}");
    assert!(
        doc["error"]["message"]
            .as_str()
            .unwrap()
            .contains("CUDA 11.8")
    );
    // Only a Tesla K80: unsupported, with the CPU and solo commands instead.
    let (code, doc) = tcash_path(&home, &kepler_only, &start);
    assert_eq!(code, 9, "{doc}");
    let e = &doc["error"];
    assert!(
        e["message"]
            .as_str()
            .unwrap()
            .starts_with("no NVIDIA GPU here can be used: not supported by the GPU miner: 2: Tesla K80 (compute 3.7)")
            && e["message"].as_str().unwrap().contains("compute capability 5.0 or newer"),
        "{e}"
    );
    assert!(
        e["hint"]
            .as_str()
            .unwrap()
            .contains("run: tcash mine start --pool stratum+tcp://127.0.0.1:3333 --cpu 1"),
        "{e}"
    );
    // No CUDA runtime for the miner: refused with how to install it.
    let (code, doc) = tcash_path(&home, &no_runtime, &start);
    assert_eq!(code, 9, "{doc}");
    let e = &doc["error"];
    assert!(
        e["message"].as_str().unwrap().starts_with(
            "the GPU miner can't load the NVIDIA CUDA runtime (libcudart.so.12, CUDA 12.6 or newer)"
        ),
        "{e}"
    );
    assert!(
        e["hint"].as_str().unwrap().contains("cuda-cudart-12-6"),
        "{e}"
    );
    let (_, doc) = tcash_path(&home, &new, &["mine", "status", "--json"]);
    assert_eq!(doc["data"]["enabled"], false, "{doc}");

    let (code, doc) = tcash_path(&home, &new, &start);
    assert_eq!(code, 0, "{doc}");
    let pool = &doc["data"]["pool"];
    assert_eq!(pool["solver"], "gpu");
    assert_eq!(pool["gpu_devices"], serde_json::json!([0, 1]));
    assert_eq!(doc["data"]["cpu_threads"], 0);
    assert!(
        doc["warnings"]
            .to_string()
            .contains("GPUs left unused: not supported by the GPU miner: 2: Tesla K80"),
        "{doc}"
    );
    let args = std::fs::read_to_string(home.join("bin/tcash-nheqminer-cuda.args")).unwrap();
    assert_eq!(
        args.trim(),
        format!("-l 127.0.0.1:3333 -u {to}.tcash -t 0 -cd 0 1")
    );
    let (_, doc) = tcash_path(&home, &new, &["doctor", "--json"]);
    let gpu = doc["data"]["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "gpu")
        .unwrap()
        .clone();
    assert_eq!(gpu["status"], "warn", "{gpu}");
    let m = gpu["message"].as_str().unwrap();
    assert!(
        m.contains("GTX 1080")
            && m.contains("RTX 3080 (compute 8.6)")
            && m.contains("not supported by the GPU miner: 2: Tesla K80")
            && m.ends_with("; CUDA runtime /usr/local/cuda/lib64/libcudart.so.12"),
        "{m}"
    );
    // `--pool` without `--gpu` switches back to the CPU miner.
    let (code, doc) = tcash_path(
        &home,
        &new,
        &["mine", "start", "--pool", "127.0.0.1:3333", "--json"],
    );
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["data"]["pool"]["solver"], "cpu");
    let (code, _) = tcash_path(&home, &new, &["mine", "stop", "--json"]);
    assert_eq!(code, 0);
}

/// `tools/build-local.sh` (AGENTS.md step 1) builds every binary `install` requires, with the
/// features of a release build (release/build-in-container.sh), into one directory.
#[cfg(unix)]
#[test]
fn build_local_builds_what_a_release_ships() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out = Command::new(repo.join("tools/build-local.sh"))
        .args(["--dry-run", "/tmp/x"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let plan = String::from_utf8(out.stdout).unwrap();
    let release = std::fs::read_to_string(repo.join("release/build-in-container.sh")).unwrap();
    let default = |var: &str| {
        let start = format!("{var}=${{{var}:-");
        let line = release.lines().find(|l| l.starts_with(&start)).unwrap();
        line[start.len()..line.len() - 1].to_string()
    };
    let (zebrad, wallet) = (default("ZEBRAD_FEATURES"), default("WALLET_FEATURES"));
    assert!(zebrad.contains("internal-miner") && wallet.contains("rpc-cli"));
    assert!(plan.starts_with("output: /tmp/x\n"), "{plan}");
    for (line, wanted) in [
        (
            "zebrad: (cd zebra && ",
            format!("--features \"{zebrad}\" --package zebrad --bin zebrad"),
        ),
        (
            "tcash-wallet-zebra: (cd wallet/backends/zebra && ",
            format!("--features \"{wallet}\" --bin tcash-wallet-zebra"),
        ),
        ("tcash-wallet: (cd wallet && ", "--bin tcash-wallet)".into()),
        (
            "tcash-keygen: (cd tools/tcash-keygen && ",
            "--release --locked".into(),
        ),
        ("tcash: (cd cli && ", "--bin tcash)".into()),
    ] {
        let l = plan
            .lines()
            .find(|l| l.starts_with(line))
            .unwrap_or_else(|| panic!("no {line}: {plan}"));
        assert!(
            l.contains("cargo build --release --locked") && l.contains(&wanted),
            "{l}"
        );
    }
    // Then `init`, then `install` from that directory (agent trial 2: the script named only
    // `install`, skipping AGENTS.md step 2).
    let next: Vec<&str> = plan
        .lines()
        .skip_while(|l| !l.starts_with("next "))
        .skip(1)
        .collect();
    assert_eq!(
        next,
        [
            "  /tmp/x/tcash init --network testnet --json",
            "  /tmp/x/tcash install --from-dir /tmp/x --json"
        ],
        "{plan}"
    );
    // Every binary `install` requires is built.
    for (name, _) in tcash_core::names::RELEASE_BINARIES
        .iter()
        .filter(|(_, required)| *required)
    {
        assert!(plan.contains(&format!("\n{name}: ")), "{plan}");
    }
}

/// `install --from-dir` names every missing binary at once, and the command that builds them
/// (agent onboarding trial, C1).
#[test]
fn install_names_every_missing_binary_and_how_to_build_them() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    let empty = d.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    tcash(&home, &["init", "--network", "regtest", "--json"]);
    // Run from the source tree, as an agent following AGENTS.md does.
    let repo = std::fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_tcash"))
        .args(["install", "--from-dir", empty.to_str().unwrap(), "--json"])
        .env("TCASH_HOME", &home)
        .current_dir(&repo)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(11), "{doc}");
    let exe = |n: &str| format!("{n}{}", std::env::consts::EXE_SUFFIX);
    assert_eq!(
        doc["error"]["message"],
        format!(
            "{}, {}, {} are not in {}",
            exe("zebrad"),
            exe("tcash-wallet"),
            exe("tcash-wallet-zebra"),
            empty.display()
        )
    );
    assert_eq!(
        doc["error"]["hint"],
        format!(
            "nothing was installed; build them all into one directory: run: {}, then run: tcash install --from-dir {}",
            repo.join("tools/build-local.sh").display(),
            repo.join("target/tcash-local").display()
        )
    );
    assert!(!home.join("bin/zebrad").exists());
}

/// The help describes what the commands do now (agent onboarding trial, M2).
#[test]
fn help_is_current() {
    let help = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_tcash"))
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    };
    let top = help(&["--help"]);
    assert!(!top.contains("later"), "{top}");
    assert!(top.contains("Mine: solo with the node's CPU miner (N threads), or at a stratum pool (CPU, or NVIDIA GPUs)"), "{top}");
    let start = help(&["mine", "start", "--help"]);
    assert!(
        start.contains("CPU threads (default 1, remembered)"),
        "{start}"
    );
    let install = help(&["install", "--help"]);
    assert!(install.contains("tools/build-local.sh"), "{install}");
    // `init` makes a wallet usable at once and never shows the phrase itself (PLAN P58).
    let init = help(&["init", "--help"]);
    assert!(init.contains("usable at once"), "{init}");
    assert!(init.contains("tcash wallet backup --show"), "{init}");
    assert!(!init.contains("checks that it is written down"), "{init}");
    // `update` updates tcash itself too (PLAN P57), and `mine start` starts what it needs.
    let update = help(&["update", "--help"]);
    assert!(update.contains("Update tcash itself"), "{update}");
    assert!(
        start.contains("Starts the node and the wallet first when they aren't running"),
        "{start}"
    );
}

/// A signed release of `version` in `dir`, built from `fake_build`'s binaries (`extra` adds a
/// file, so that two releases of one version differ), signed with `kp` and `comment`.
#[cfg(unix)]
fn signed_release(dir: &Path, kp: &minisign::KeyPair, version: &str, extra: &str, comment: &str) {
    use tcash_core::install::platform;
    let name = format!("tcash-{version}-{}", platform());
    let src = dir.join("src").join(&name);
    fake_build(&src);
    std::fs::write(src.join("extra"), extra).unwrap();
    let archive = dir.join(format!("{name}.tar.gz"));
    let gz = flate2::write::GzEncoder::new(
        std::fs::File::create(&archive).unwrap(),
        flate2::Compression::fast(),
    );
    let mut t = tar::Builder::new(gz);
    t.append_dir_all(&name, &src).unwrap();
    t.into_inner().unwrap().finish().unwrap();
    let sums = format!(
        "{}  {name}.tar.gz\n",
        tcash_core::fsutil::sha256_file(&archive).unwrap()
    );
    std::fs::write(dir.join("SHA256SUMS"), &sums).unwrap();
    let sig = minisign::sign(
        Some(&kp.pk),
        &kp.sk,
        std::io::Cursor::new(sums),
        Some(comment),
        None,
    )
    .unwrap();
    std::fs::write(dir.join("SHA256SUMS.minisig"), sig.into_string()).unwrap();
}

/// FC-15b: a rollback and a same-version archive mismatch have their own exit codes and error
/// codes, and no runnable hint (an agent runs `error.hint`; it must never be led to
/// `--allow-downgrade`); a revoked release and plain HTTP keep theirs. Needs a key from
/// `config.toml`, trusted only with the `test-release-keys` feature (audit T6): run with
/// `cargo test --locked --features test-release-keys`.
#[cfg(all(unix, feature = "test-release-keys"))]
#[test]
fn release_rollbacks_have_their_own_codes_and_no_runnable_hint() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    let kp = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
    let rel = |name: &str, version: &str, extra: &str, comment: &str| {
        let dir = d.path().join(name);
        signed_release(&dir, &kp, version, extra, comment);
        dir.display().to_string()
    };
    let new = rel("new", "v0.2.0", "a", "TCASH v0.2.0 min=v0.1.5");
    let other = rel("other", "v0.2.0", "b", "TCASH v0.2.0");
    let mid = rel("mid", "v0.1.5", "a", "TCASH v0.1.5");
    let old = rel("old", "v0.1.0", "a", "TCASH v0.1.0");
    tcash(&home, &["init", "--network", "regtest", "--json"]);
    let config = home.join("config.toml");
    let text = std::fs::read_to_string(&config).unwrap();
    let text = text.replacen(
        "trusted_public_keys = []",
        &format!("trusted_public_keys = [\"{}\"]", kp.pk.to_base64()),
        1,
    );
    std::fs::write(&config, text).unwrap();
    let (code, doc, _) = tcash(&home, &["install", "--url", &new, "--json"]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["data"]["release_version"], "v0.2.0");
    let no_command = |doc: &serde_json::Value| {
        let hint = doc["error"]["hint"].as_str().unwrap();
        assert!(
            !hint.contains("run:") && !hint.contains("--allow-downgrade"),
            "{doc}"
        );
    };
    for (url, exit, name) in [
        (&mid, 16, "rollback_refused"),
        (&other, 17, "archive_mismatch"),
    ] {
        for cmd in ["install", "update"] {
            let (code, doc, _) = tcash(&home, &[cmd, "--url", url, "--json"]);
            assert_eq!(
                (code, doc["error"]["code"].as_str()),
                (exit, Some(name)),
                "{doc}"
            );
            assert_eq!(doc["error"]["exit_code"], exit);
            no_command(&doc);
        }
    }
    // Only the person's explicit request installs a different archive of the same version; a
    // revoked release (below the signed min=v0.1.5) stays refused even then (exit 5).
    let (code, doc, _) = tcash(
        &home,
        &["install", "--url", &other, "--allow-downgrade", "--json"],
    );
    assert_eq!(code, 0, "{doc}");
    let (code, doc, _) = tcash(
        &home,
        &["update", "--url", &old, "--allow-downgrade", "--json"],
    );
    assert_eq!(
        (code, doc["error"]["code"].as_str()),
        (5, Some("verification_failed")),
        "{doc}"
    );
    assert!(
        doc["error"]["message"]
            .as_str()
            .unwrap()
            .contains("revoked")
    );
    let (code, doc, _) = tcash(
        &home,
        &["update", "--url", "http://127.0.0.1:1/r", "--json"],
    );
    assert_eq!(
        (code, doc["error"]["code"].as_str()),
        (2, Some("usage")),
        "{doc}"
    );
}

/// SCHEMA.md's exit-code table lists every error code with its exit status.
#[test]
fn schema_lists_every_exit_code() {
    let schema = include_str!("../../SCHEMA.md");
    let agents = include_str!("../../AGENTS.md");
    for c in tcash_core::ErrorCode::ALL {
        let row = format!("| {} | `{}` |", c.exit_code(), c.as_str());
        assert!(schema.contains(&row), "SCHEMA.md lacks {row}");
    }
    for c in [
        tcash_core::ErrorCode::RollbackRefused,
        tcash_core::ErrorCode::ArchiveMismatch,
        tcash_core::ErrorCode::NoPeers,
    ] {
        let row = format!("| {} | `{}` |", c.exit_code(), c.as_str());
        assert!(agents.contains(&row), "AGENTS.md lacks {row}");
    }
}

/// `tcash` with the daily update check (PLAN P54) as a person has it: on unless `no_check`.
#[cfg(all(unix, feature = "test-release-keys"))]
fn tcash_checking(home: &Path, args: &[&str], no_check: bool) -> (i32, Value, Output) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tcash"));
    cmd.args(args)
        .env("TCASH_HOME", home)
        .env_remove("TCASH_NO_UPDATE_CHECK")
        .stdin(std::process::Stdio::null());
    if no_check {
        cmd.env("TCASH_NO_UPDATE_CHECK", "1");
    }
    let out = cmd.output().unwrap();
    let doc = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
    (out.status.code().unwrap(), doc, out)
}

/// PLAN P54: any command says when a newer signed release exists (JSON: `update_available`;
/// text: one line on stderr), at most one request a day, never for install and update, never
/// changing the exit code, and not when turned off or when the release host doesn't answer.
/// Needs a key from `config.toml`: only with the `test-release-keys` feature (audit T6).
#[cfg(all(unix, feature = "test-release-keys"))]
#[test]
fn every_command_announces_a_newer_signed_release() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    let kp = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
    let rel = |name: &str, version: &str| {
        let dir = d.path().join(name);
        signed_release(&dir, &kp, version, "a", &format!("TCASH {version}"));
        dir.display().to_string()
    };
    let installed = rel("installed", "v0.1.0");
    let newer = rel("newer", "v0.2.0");
    tcash(&home, &["init", "--network", "regtest", "--json"]);
    let config = home.join("config.toml");
    let set_release_url = |url: &str, extra: &str| {
        let text = std::fs::read_to_string(&config).unwrap();
        let mut out = String::new();
        for line in text.lines() {
            if line.starts_with("url = ") || line.starts_with("update_check") {
                continue;
            }
            if line.starts_with("trusted_public_keys") {
                out.push_str(&format!(
                    "url = \"{url}\"\ntrusted_public_keys = [\"{}\"]\n",
                    kp.pk.to_base64()
                ));
            } else if line.starts_with("network = ") {
                out.push_str(&format!("{line}\n{extra}"));
            } else {
                out.push_str(line);
                out.push('\n');
            }
        }
        std::fs::write(&config, out).unwrap();
    };
    let cache = home.join("update-check.json");
    set_release_url(&installed, "");
    // install and update never check.
    let (code, doc, _) = tcash_checking(&home, &["install", "--json"], false);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["update_available"], Value::Null);
    assert!(!cache.exists());

    set_release_url(&newer, "");
    let (code, doc, out) = tcash_checking(&home, &["status", "--json"], false);
    assert_eq!(code, 0, "{doc}");
    let u = &doc["update_available"];
    assert_eq!(u["version"], "v0.2.0", "{doc}");
    assert_eq!(u["installed"], "v0.1.0");
    assert_eq!(u["url"], newer.as_str());
    assert_eq!(u["supported"], true);
    assert_eq!(u["command"], "tcash update");
    assert!(
        out.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    // Text: one line on stderr, nothing on stdout.
    let (_, _, out) = tcash_checking(&home, &["status"], false);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("tcash v0.2.0 is available (installed: v0.1.0): run `tcash update`"),
        "{stderr}"
    );
    assert!(!String::from_utf8_lossy(&out.stdout).contains("available"));

    // A failing command keeps its exit code and carries the field too.
    let (want, off, _) = tcash_checking(&home, &["wallet", "balance", "--json"], true);
    assert_ne!(want, 0, "{off}");
    assert_eq!(off["update_available"], Value::Null);
    let (code, doc, _) = tcash_checking(&home, &["wallet", "balance", "--json"], false);
    assert_eq!(code, want, "{doc}");
    assert_eq!(doc["error"], off["error"]);
    assert_eq!(doc["update_available"]["version"], "v0.2.0");

    // Within a day it doesn't ask again: a v0.3.0 published now isn't seen yet.
    std::fs::remove_dir_all(&newer).unwrap();
    signed_release(Path::new(&newer), &kp, "v0.3.0", "a", "TCASH v0.3.0");
    let (_, doc, _) = tcash_checking(&home, &["status", "--json"], false);
    assert_eq!(doc["update_available"]["version"], "v0.2.0");
    // Opt out: the environment, or config.toml.
    let (_, doc, _) = tcash_checking(&home, &["status", "--json"], true);
    assert_eq!(doc["update_available"], Value::Null);
    set_release_url(&newer, "update_check = false\n");
    let (code, doc, _) = tcash_checking(&home, &["status", "--json"], false);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["update_available"], Value::Null);

    // A release host that never answers: the command still succeeds, within the 3 s limit.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let mut held = vec![];
        for s in listener.incoming() {
            held.push(s);
        }
    });
    set_release_url(&format!("https://127.0.0.1:{port}/"), "");
    let t = std::time::Instant::now();
    let (code, doc, out) = tcash_checking(&home, &["status", "--json"], false);
    let took = t.elapsed();
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["ok"], true);
    assert_eq!(doc["update_available"], Value::Null);
    assert!(out.stderr.is_empty());
    assert!(took < std::time::Duration::from_secs(6), "{took:?}");
    let c: Value = serde_json::from_slice(&std::fs::read(&cache).unwrap()).unwrap();
    assert_eq!(c["url"], format!("https://127.0.0.1:{port}/"));
}

/// Audit T6: a release build (no `test-release-keys` feature) ignores signing keys added to
/// `config.toml` (`release.trusted_public_keys`): a release signed only with such a key is not
/// verified (exit 5) and nothing is installed; `doctor` warns that the list is set. A test
/// build trusts the key and installs.
#[cfg(unix)]
#[test]
fn keys_added_to_the_config_are_ignored_by_a_release_build() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    let rel = d.path().join("rel");
    let kp = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
    signed_release(&rel, &kp, "v0.2.0", "a", "TCASH v0.2.0");
    tcash(&home, &["init", "--network", "regtest", "--json"]);
    let config = home.join("config.toml");
    let text = std::fs::read_to_string(&config).unwrap().replacen(
        "trusted_public_keys = []",
        &format!("trusted_public_keys = [\"{}\"]", kp.pk.to_base64()),
        1,
    );
    std::fs::write(&config, text).unwrap();
    let (code, doc, _) = tcash(
        &home,
        &["install", "--url", &rel.display().to_string(), "--json"],
    );
    if cfg!(feature = "test-release-keys") {
        assert_eq!(code, 0, "{doc}");
        assert!(home.join("bin/zebrad").exists());
    } else {
        assert_eq!(
            (code, doc["error"]["code"].as_str()),
            (5, Some("verification_failed")),
            "{doc}"
        );
        assert!(!home.join("bin/zebrad").exists());
    }
    let (_, doc, _) = tcash(&home, &["doctor", "--json"]);
    let checks = doc["data"]["checks"].as_array().unwrap();
    let keys = checks.iter().find(|c| c["id"] == "release_keys").unwrap();
    assert_eq!(keys["status"], "warn", "{keys}");
    let message = keys["message"].as_str().unwrap();
    assert_eq!(
        message.contains("this tcash ignores it"),
        !cfg!(feature = "test-release-keys"),
        "{message}"
    );
}

/// PLAN P57 (review of INST2, item 2): a signed release installs before `init`, as the one-line
/// installer runs it: no `config.toml` (so no configured key; the test key comes from
/// `TCASH_INSTALL_TEST_PUBKEY`, read only with `TCASH_INSTALL_TEST=1` and only in a build with
/// the `test-release-keys` feature), the binaries installed and verified, nothing else set up,
/// `init` next. Without the feature (the default, and every release build) the same run must
/// fail verification: the guard that a shipped tcash ignores the variables (INST13).
#[cfg(unix)]
#[test]
fn a_release_installs_before_init() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    let rel = d.path().join("rel");
    std::fs::create_dir_all(&rel).unwrap();
    let kp = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
    signed_release(&rel, &kp, "v0.0.1-test", "a", "TCASH v0.0.1-test");
    let url = format!("file://{}", rel.display());
    let run = |test: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_tcash"))
            .args(["install", "--url", &url, "--json"])
            .env("TCASH_HOME", &home)
            .env("TCASH_NO_UPDATE_CHECK", "1")
            .env("TCASH_INSTALL_TEST", test)
            .env("TCASH_INSTALL_TEST_PUBKEY", kp.pk.to_base64())
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
        (out.status.code().unwrap(), doc)
    };
    // Without the test switch the key is ignored: not signed by a trusted key.
    let (code, doc) = run("0");
    assert_eq!(
        (code, doc["error"]["code"].as_str()),
        (5, Some("verification_failed")),
        "{doc}"
    );
    assert!(!home.join("bin/zebrad").exists());
    // INST13: a build without the `test-release-keys` feature (every release build) never
    // trusts a key from the environment, even with the switch: exit 5, nothing installed.
    #[cfg(not(feature = "test-release-keys"))]
    {
        let (code, doc) = run("1");
        assert_eq!(
            (code, doc["error"]["code"].as_str()),
            (5, Some("verification_failed")),
            "{doc}"
        );
        assert!(!home.join("bin/zebrad").exists());
        assert!(!doc["warnings"].to_string().contains("test release key"));
        return;
    }
    #[allow(unreachable_code)]
    let (code, doc) = run("1");
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["data"]["source"], "release");
    assert_eq!(doc["data"]["signature_verified"], true);
    assert_eq!(doc["data"]["release_version"], "v0.0.1-test");
    assert_eq!(doc["data"]["wallet"]["state"], "pending_init", "{doc}");
    assert_eq!(doc["data"]["next_steps"], serde_json::json!(["tcash init"]));
    assert!(
        doc["warnings"]
            .to_string()
            .contains("TCASH_INSTALL_TEST=1: also trusting the test release key"),
        "{doc}"
    );
    assert!(home.join("bin/zebrad").is_file());
    assert!(!home.join("config.toml").exists());
    // `init` then creates the wallet with the installed binaries.
    let (code, doc, _) = tcash(&home, &["init", "--network", "regtest", "--json"]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["data"]["wallet"]["state"], "created", "{doc}");
}
