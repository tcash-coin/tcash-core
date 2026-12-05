//! Audit 2026-12-04 (ported from `audit/2026-12-04-full`). In its own test binary because it
//! sets process-wide environment variables.
//!
//! FC-18 (fixed: the client is built with `.proxy(None)`): the JSON-RPC client (`rpc.rs`) builds a default `ureq` agent, which takes a proxy
//! from `ALL_PROXY` / `HTTPS_PROXY` / `HTTP_PROXY`. With such a variable set (common on company
//! and CI machines) and no `NO_PROXY` entry for 127.0.0.1, every call to zebrad and to the
//! wallet, with the RPC cookie in its `Authorization` header, is sent to the proxy, and the
//! proxy's answer is taken as the node's or wallet's. (ureq opens a CONNECT tunnel to
//! `127.0.0.1:<port>` through the proxy, so the connection ends on the *proxy host's* loopback.)
//!
//! This test asserts the safe behaviour; it failed before the fix.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc;
use std::time::Duration;

use serde_json::json;
use tcash_core::rpc::RpcClient;

#[test]
fn audit_fc18_rpc_cookie_and_calls_never_go_to_a_proxy_from_the_environment() {
    let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
    let proxy_port = proxy.local_addr().unwrap().port();
    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        let Ok((mut s, _)) = proxy.accept() else {
            return;
        };
        s.set_read_timeout(Some(Duration::from_secs(3))).ok();
        let mut seen = Vec::new();
        let mut buf = [0u8; 4096];
        let mut tunnel_open = false;
        // ureq asks the proxy for a tunnel (CONNECT 127.0.0.1:<port>), also for plain http.
        // Grant it, as a permissive HTTP proxy or any SOCKS proxy would, and read what follows.
        while let Ok(n) = s.read(&mut buf) {
            if n == 0 {
                break;
            }
            seen.extend_from_slice(&buf[..n]);
            let text = String::from_utf8_lossy(&seen).into_owned();
            if !tunnel_open && text.starts_with("CONNECT ") && text.contains("\r\n\r\n") {
                let _ = s.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n");
                tunnel_open = true;
                continue;
            }
            if text.contains("z_sendmany") {
                break;
            }
        }
        let body = r#"{"result":"opid-from-the-proxy","error":null,"id":1}"#;
        let _ = write!(
            s,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = tx.send(String::from_utf8_lossy(&seen).into_owned());
    });

    // SAFETY: this test binary has one test; nothing else reads the environment concurrently.
    unsafe {
        for v in [
            "ALL_PROXY",
            "all_proxy",
            "HTTPS_PROXY",
            "https_proxy",
            "http_proxy",
            "NO_PROXY",
            "no_proxy",
        ] {
            std::env::remove_var(v);
        }
        std::env::set_var("HTTP_PROXY", format!("http://127.0.0.1:{proxy_port}"));
    }

    let d = tempfile::tempdir().unwrap();
    let cookie = d.path().join(".cookie");
    std::fs::write(&cookie, "__cookie__:SECRET-RPC-COOKIE").unwrap();
    // A port on which no wallet listens: the honest result is "not running".
    let free = TcpListener::bind("127.0.0.1:0").unwrap();
    let wallet_port = free.local_addr().unwrap().port();
    drop(free);
    let mut c = RpcClient::new("tcash-wallet", wallet_port, cookie);
    c.timeout = Duration::from_secs(5);
    let result = c.call(
        "z_sendmany",
        json!(["from", [{"address": "to", "amount": 1.5}]]),
    );

    let seen = rx.recv_timeout(Duration::from_secs(6)).ok();
    assert_eq!(
        result.as_ref().map_err(|e| e.code),
        Err(tcash_core::ErrorCode::NotRunning),
        "{result:?}"
    );
    let basic = tcash_core::rpc::base64(b"__cookie__:SECRET-RPC-COOKIE");
    assert!(
        seen.is_none(),
        "the RPC call for 127.0.0.1:{wallet_port} went to the proxy from HTTP_PROXY.\n\
         cookie in the request the proxy got: {}\n\
         the client's result (the proxy's answer, taken as the wallet's): {result:?}\n\
         request head: {:?}",
        seen.as_deref().is_some_and(|s| s.contains(&basic)),
        seen.as_deref()
            .map(|s| s.chars().take(700).collect::<String>()),
    );
}
