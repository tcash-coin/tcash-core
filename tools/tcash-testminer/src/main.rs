//! `tcash-testminer`: a minimal ZIP 301 stratum test miner (see the crate docs and README).

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::process::ExitCode;
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use tcash_testminer::*;

const USAGE: &str = "\
usage:
  tcash-testminer mine --pool HOST:PORT --user ADDRESS.WORKER [--pass X]
                       [--personalization TcashPoW|ZcashPoW|<8 bytes>]
                       [--shares N] [--min-blocks B] [--timeout SECONDS]
  tcash-testminer solve --header-prefix <108-byte hex> --nonce <32-byte hex>
                       [--personalization P]

mine: connects to a stratum (ZIP 301) pool, solves each job with Equihash (200, 9) under the
personalization (default TcashPoW), and submits every solution that meets the share target. It
stops after N submitted shares (default 5), of which at least B (default 0) met the job's
network target (block candidates), or at the timeout (default 600 s). It prints one line per
share and a final `summary submitted=.. accepted=.. rejected=.. blocks=..` line, and exits 0 if
it got that far (whatever the pool answered), 1 otherwise.

solve: prints `solution <140-byte header hex> <1344-byte solution hex>` for each solution of one
nonce (the format of `nheqminer -s`, which tcash-verify reads).";

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1).cloned())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("mine") => mine(&args[1..]),
        Some("solve") => solve_cmd(&args[1..]),
        _ => Err(USAGE.to_owned()),
    };
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("tcash-testminer: {e}");
            ExitCode::from(2)
        }
    }
}

fn personalization(args: &[String]) -> Result<[u8; 8], String> {
    parse_personalization(&arg(args, "--personalization").unwrap_or_else(|| "TcashPoW".into()))
        .map_err(|e| e.to_string())
}

fn solve_cmd(args: &[String]) -> Result<bool, String> {
    let pers = personalization(args)?;
    let prefix: [u8; HEADER_PREFIX_LEN] = hex::decode(arg(args, "--header-prefix").ok_or(USAGE)?)
        .map_err(|e| e.to_string())?
        .try_into()
        .map_err(|_| "header prefix must be 108 bytes")?;
    let nonce: [u8; 32] = hex::decode(arg(args, "--nonce").ok_or(USAGE)?)
        .map_err(|e| e.to_string())?
        .try_into()
        .map_err(|_| "nonce must be 32 bytes")?;
    for s in solve(&pers, &prefix, nonce) {
        println!(
            "solution {}{} {}",
            hex::encode(prefix),
            hex::encode(nonce),
            hex::encode(s)
        );
    }
    Ok(true)
}

struct Conn {
    stream: TcpStream,
    next_id: u64,
}

impl Conn {
    fn send(&mut self, method: &str, params: Value) -> Result<u64, String> {
        self.next_id += 1;
        let line = json!({"id": self.next_id, "method": method, "params": params}).to_string();
        self.stream
            .write_all(format!("{line}\n").as_bytes())
            .map_err(|e| format!("send {method}: {e}"))?;
        Ok(self.next_id)
    }
}

fn mine(args: &[String]) -> Result<bool, String> {
    let pool = arg(args, "--pool").ok_or(USAGE)?;
    let user = arg(args, "--user").ok_or(USAGE)?;
    let pass = arg(args, "--pass").unwrap_or_else(|| "x".into());
    let pers = personalization(args)?;
    let want: u64 = arg(args, "--shares")
        .map_or(Ok(5), |s| s.parse())
        .map_err(|_| "bad --shares")?;
    let min_blocks: u64 = arg(args, "--min-blocks")
        .map_or(Ok(0), |s| s.parse())
        .map_err(|_| "bad --min-blocks")?;
    let timeout = Duration::from_secs(
        arg(args, "--timeout")
            .map_or(Ok(600), |s| s.parse())
            .map_err(|_| "bad --timeout")?,
    );
    let deadline = Instant::now() + timeout;

    let stream = TcpStream::connect(&pool).map_err(|e| format!("connect {pool}: {e}"))?;
    let reader = BufReader::new(stream.try_clone().map_err(|e| e.to_string())?);
    let (tx, rx) = mpsc::channel::<Value>();
    std::thread::spawn(move || {
        for line in reader.lines() {
            let Ok(line) = line else { break };
            match serde_json::from_str::<Value>(&line) {
                Ok(v) => {
                    if tx.send(v).is_err() {
                        break;
                    }
                }
                Err(e) => eprintln!("unparsable pool message ({e}): {line}"),
            }
        }
    });
    let mut conn = Conn { stream, next_id: 0 };

    let host = pool
        .rsplit_once(':')
        .map_or(pool.as_str(), |(h, _)| h)
        .to_owned();
    let port = pool.rsplit_once(':').map_or("", |(_, p)| p).to_owned();
    let sub_id = conn.send(
        "mining.subscribe",
        json!(["tcash-testminer/0.1.0", null, host, port]),
    )?;
    let auth_id = conn.send("mining.authorize", json!([user, pass]))?;

    let salt = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64)
        ^ (u64::from(std::process::id()) << 32);
    let mut nonce1: Option<Vec<u8>> = None;
    let mut target: Option<[u8; 32]> = None;
    let mut job: Option<Job> = None;
    let mut counter = 0u64;
    // id -> (job id, block candidate)
    let mut pending: std::collections::HashMap<u64, (String, bool)> = Default::default();
    let (mut submitted, mut accepted, mut rejected, mut blocks) = (0u64, 0u64, 0u64, 0u64);
    // Done after `want` shares, of which at least `min_blocks` met the job's network target.
    let done = |submitted: u64, blocks: u64| submitted >= want && blocks >= min_blocks;

    let mut handle = |msg: Value,
                      nonce1: &mut Option<Vec<u8>>,
                      target: &mut Option<[u8; 32]>,
                      job: &mut Option<Job>,
                      pending: &mut std::collections::HashMap<u64, (String, bool)>|
     -> Result<(), String> {
        let id = msg.get("id").and_then(Value::as_u64);
        match msg.get("method").and_then(Value::as_str) {
            Some("mining.notify") => {
                let j = Job::from_notify(&msg["params"]).map_err(|e| e.to_string())?;
                println!("job {} (clean_jobs={})", j.job_id, j.clean_jobs);
                *job = Some(j);
            }
            Some("mining.set_target") => {
                let t = parse_target(&msg["params"]).map_err(|e| e.to_string())?;
                println!("target {}", hex::encode(t));
                *target = Some(t);
            }
            Some(other) => println!("ignored pool method {other}"),
            None if id == Some(sub_id) => {
                let n1 = msg["result"]
                    .get(1)
                    .and_then(Value::as_str)
                    .ok_or_else(|| format!("subscribe failed: {msg}"))?;
                *nonce1 = Some(hex::decode(n1).map_err(|e| format!("NONCE_1: {e}"))?);
                println!("subscribed, NONCE_1 {n1}");
            }
            None if id == Some(auth_id) => {
                if msg["result"] != json!(true) {
                    return Err(format!("authorize failed: {msg}"));
                }
                println!("authorized");
            }
            None => {
                if let Some((job_id, block)) = id.and_then(|id| pending.remove(&id)) {
                    if msg["result"] == json!(true) {
                        accepted += 1;
                        println!(
                            "share accepted (job {job_id}{})",
                            if block { ", block candidate" } else { "" }
                        );
                    } else {
                        rejected += 1;
                        println!("share rejected (job {job_id}): {}", msg["error"]);
                    }
                }
            }
        }
        Ok(())
    };

    loop {
        // Drain pool messages; block briefly when there is nothing to work on.
        let wait =
            if job.is_some() && nonce1.is_some() && target.is_some() && !done(submitted, blocks) {
                Duration::ZERO
            } else {
                Duration::from_millis(200)
            };
        match rx.recv_timeout(wait) {
            Ok(msg) => {
                handle(msg, &mut nonce1, &mut target, &mut job, &mut pending)?;
                while let Ok(msg) = rx.try_recv() {
                    handle(msg, &mut nonce1, &mut target, &mut job, &mut pending)?;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                println!("pool closed the connection");
                break;
            }
        }
        if done(submitted, blocks) && pending.is_empty() {
            break;
        }
        if Instant::now() > deadline {
            println!("timeout");
            break;
        }
        let (Some(j), Some(n1), Some(t)) = (job.clone(), nonce1.clone(), target) else {
            continue;
        };
        if done(submitted, blocks) {
            continue;
        }
        let prefix = j.header_prefix();
        counter += 1;
        let n = nonce(&n1, salt, counter).map_err(|e| e.to_string())?;
        for s in solve(&pers, &prefix, n) {
            // Read what the pool sent while we solved: a new clean job makes these solutions
            // stale (the pool would answer "job not found"), so drop them.
            while let Ok(msg) = rx.try_recv() {
                handle(msg, &mut nonce1, &mut target, &mut job, &mut pending)?;
            }
            if job
                .as_ref()
                .is_some_and(|new| new.job_id != j.job_id && new.clean_jobs)
            {
                println!("dropping solutions for stale job {}", j.job_id);
                break;
            }
            let hash = block_hash(&prefix, &n, &s);
            if !meets_target(&hash, &t) || done(submitted, blocks) {
                continue;
            }
            let mut be = hash;
            be.reverse();
            let block = meets_target(&hash, &bits_target(&j.bits));
            if block {
                blocks += 1;
            }
            let id = conn.send("mining.submit", submit_params(&user, &j, n1.len(), &n, &s))?;
            pending.insert(id, (j.job_id.clone(), block));
            submitted += 1;
            println!("submitted share {submitted} hash {}", hex::encode(be));
        }
    }
    println!(
        "summary submitted={submitted} accepted={accepted} rejected={rejected} blocks={blocks}"
    );
    Ok(done(submitted, blocks))
}
