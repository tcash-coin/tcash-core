//! Runs the `tcash-testminer` binary against an in-process mock ZIP 301 pool that checks every
//! submitted solution with the `equihash` crate under `TcashPoW`.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::process::Command;

use serde_json::{Value, json};
use tcash_testminer::{HEADER_PREFIX_LEN, Job, TCASH_POW, ZCASH_POW, is_valid};

/// Serves one miner; returns (valid, invalid) share counts as checked under `TcashPoW`.
fn mock_pool(listener: TcpListener) -> (u32, u32) {
    let (stream, _) = listener.accept().unwrap();
    let mut out = stream.try_clone().unwrap();
    let mut send = |v: Value| out.write_all(format!("{v}\n").as_bytes()).unwrap();
    let nonce1 = [0x01u8, 0x02, 0x03, 0x04];
    let job = json!([
        "1",
        "04000000",
        "aa".repeat(32),
        "bb".repeat(32),
        "cc".repeat(32),
        "01020304",
        "0f0f0f20",
        true,
        "200_9",
        "TcashPoW"
    ]);
    let prefix: [u8; HEADER_PREFIX_LEN] = Job::from_notify(&job).unwrap().header_prefix();
    let (mut valid, mut invalid) = (0, 0);
    for line in BufReader::new(stream).lines() {
        let Ok(line) = line else { break };
        let msg: Value = serde_json::from_str(&line).unwrap();
        let id = msg["id"].clone();
        match msg["method"].as_str().unwrap() {
            "mining.subscribe" => {
                send(json!({"id": id, "result": [null, hex::encode(nonce1)], "error": null}))
            }
            "mining.authorize" => {
                send(json!({"id": id, "result": true, "error": null}));
                send(
                    json!({"id": null, "method": "mining.set_target", "params": ["ff".repeat(32)]}),
                );
                send(json!({"id": null, "method": "mining.notify", "params": job}));
            }
            "mining.submit" => {
                let p = &msg["params"];
                assert_eq!(p[1], "1");
                assert_eq!(p[2], "01020304");
                let mut nonce = nonce1.to_vec();
                nonce.extend(hex::decode(p[3].as_str().unwrap()).unwrap());
                let soln = hex::decode(p[4].as_str().unwrap()).unwrap();
                assert_eq!(&soln[..3], &[0xfd, 0x40, 0x05]);
                let nonce: [u8; 32] = nonce.try_into().unwrap();
                let ok = is_valid(&TCASH_POW, &prefix, &nonce, &soln[3..]);
                assert_eq!(!ok, is_valid(&ZCASH_POW, &prefix, &nonce, &soln[3..]));
                if ok {
                    valid += 1
                } else {
                    invalid += 1
                }
                let error = if ok {
                    Value::Null
                } else {
                    json!([20, "invalid solution", null])
                };
                send(json!({"id": id, "result": ok, "error": error}));
            }
            other => panic!("unexpected method {other}"),
        }
    }
    (valid, invalid)
}

fn run(personalization: &str) -> (String, (u32, u32)) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let pool = std::thread::spawn(move || mock_pool(listener));
    let out = Command::new(env!("CARGO_BIN_EXE_tcash-testminer"))
        .args([
            "mine",
            "--pool",
            &addr.to_string(),
            "--user",
            "tmTest.w1",
            "--shares",
            "2",
            "--timeout",
            "120",
            "--personalization",
            personalization,
        ])
        .output()
        .unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        out.status.success(),
        "miner failed: {stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    (stdout, pool.join().unwrap())
}

#[test]
fn tcash_shares_are_accepted() {
    let (stdout, counts) = run("TcashPoW");
    assert_eq!(counts, (2, 0));
    assert!(
        stdout.contains("summary submitted=2 accepted=2 rejected=0"),
        "{stdout}"
    );
}

#[test]
fn zcash_shares_are_rejected() {
    let (stdout, counts) = run("ZcashPoW");
    assert_eq!(counts, (0, 2));
    assert!(
        stdout.contains("summary submitted=2 accepted=0 rejected=2"),
        "{stdout}"
    );
}
