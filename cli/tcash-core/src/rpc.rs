//! JSON-RPC clients for zebrad and tcash-wallet on 127.0.0.1, authenticated with the cookie each
//! writes into its data directory (`.cookie`, `__cookie__:<password>`). No password is ever
//! stored in config files or passed in arguments.

use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Value, json};

use crate::error::{Error, ErrorCode, Result};

/// A JSON-RPC endpoint.
#[derive(Clone, Debug)]
pub struct RpcClient {
    /// `zebrad` or `tcash-wallet`, for messages.
    pub name: &'static str,
    /// The port on 127.0.0.1.
    pub port: u16,
    /// The cookie file.
    pub cookie: PathBuf,
    /// Per-request timeout.
    pub timeout: Duration,
}

impl RpcClient {
    /// A client.
    pub fn new(name: &'static str, port: u16, cookie: PathBuf) -> Self {
        RpcClient {
            name,
            port,
            cookie,
            timeout: Duration::from_secs(60),
        }
    }

    /// Calls `method` with `params`; returns `result`. [`ErrorCode::NotRunning`] if the endpoint
    /// doesn't answer, [`ErrorCode::Rejected`] for an RPC error.
    pub fn call(&self, method: &str, params: Value) -> Result<Value> {
        let cookie = std::fs::read_to_string(&self.cookie).map_err(|_| self.not_running())?;
        let auth = format!("Basic {}", base64(cookie.trim().as_bytes()));
        let body =
            json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string();
        // Never through a proxy (audit FC-18): ureq's default reads `ALL_PROXY`/`HTTP(S)_PROXY`,
        // which would send the cookie and the call to the proxy and take its answer as the
        // node's or the wallet's. The endpoint is this machine's loopback, so no redirects either.
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .timeout_global(Some(self.timeout))
            .http_status_as_error(false)
            .build()
            .into();
        let mut resp = agent
            .post(&format!("http://127.0.0.1:{}/", self.port))
            .header("Authorization", &auth)
            .header("Content-Type", "application/json")
            .send(body.as_bytes())
            .map_err(|e| match e {
                ureq::Error::Timeout(_) => Error::new(
                    ErrorCode::Timeout,
                    format!("{} RPC {method} timed out", self.name),
                ),
                _ => self.not_running(),
            })?;
        let status = resp.status().as_u16();
        let text = resp
            .body_mut()
            .with_config()
            .limit(64 << 20)
            .read_to_string()
            .map_err(|e| Error::io(format!("{} RPC {method}", self.name), e))?;
        if status == 401 || status == 403 {
            return Err(Error::new(
                ErrorCode::NotRunning,
                format!("{} refused the RPC cookie (HTTP {status})", self.name),
            )
            .hint(format!(
                "restart it: {}, then {}",
                crate::names::cmd("node stop"),
                crate::names::cmd("node start")
            )));
        }
        let v: Value = serde_json::from_str(&text).map_err(|_| {
            Error::new(
                ErrorCode::Internal,
                format!(
                    "{} RPC {method}: HTTP {status}: {}",
                    self.name,
                    truncate(&text)
                ),
            )
        })?;
        if let Some(err) = v.get("error").filter(|e| !e.is_null()) {
            let msg = err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("error");
            return Err(Error::new(
                ErrorCode::Rejected,
                format!("{} {method}: {msg}", self.name),
            ));
        }
        Ok(v.get("result").cloned().unwrap_or(Value::Null))
    }

    /// Whether the endpoint answers `method` now.
    pub fn answers(&self, method: &str) -> bool {
        let quick = RpcClient {
            timeout: Duration::from_secs(5),
            ..self.clone()
        };
        quick.call(method, json!([])).is_ok()
    }

    fn not_running(&self) -> Error {
        Error::new(
            ErrorCode::NotRunning,
            format!(
                "{} is not running or not answering on port {}",
                self.name, self.port
            ),
        )
        .hint(format!("run: {}", crate::names::cmd("node start")))
    }
}

fn truncate(s: &str) -> String {
    s.chars().take(200).collect()
}

/// Standard base64 with padding.
pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// A JSON-RPC endpoint for tests: answers each request, one per connection, with the next of
/// `answers` (a whole response object; the last one repeats), and records each request's
/// method. Runs until the test process ends.
#[cfg(test)]
pub(crate) fn mock_endpoint(
    dir: &std::path::Path,
    answers: Vec<Value>,
) -> (RpcClient, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use std::io::{BufRead, BufReader, Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let cookie = dir.join(".cookie");
    std::fs::write(&cookie, "__cookie__:test").unwrap();
    let methods = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = methods.clone();
    std::thread::spawn(move || {
        for (i, stream) in listener.incoming().enumerate() {
            let Ok(mut stream) = stream else { return };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut len = 0;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some((k, v)) = line.split_once(':')
                    && k.eq_ignore_ascii_case("content-length")
                {
                    len = v.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0; len];
            let _ = reader.read_exact(&mut body);
            let req: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            seen.lock()
                .unwrap()
                .push(req["method"].as_str().unwrap_or_default().to_string());
            let answer = answers[i.min(answers.len() - 1)].to_string();
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                answer.len()
            );
        }
    });
    (RpcClient::new("zebrad", port, cookie), methods)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_vectors() {
        for (i, o) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(i.as_bytes()), o);
        }
    }

    #[test]
    fn unreachable_endpoint_is_not_running() {
        let d = tempfile::tempdir().unwrap();
        let cookie = d.path().join(".cookie");
        let c = RpcClient::new("zebrad", 1, cookie.clone());
        assert_eq!(
            c.call("getinfo", json!([])).unwrap_err().code,
            ErrorCode::NotRunning
        );
        std::fs::write(&cookie, "__cookie__:x").unwrap();
        // Port 1 on localhost refuses connections.
        assert_eq!(
            c.call("getinfo", json!([])).unwrap_err().code,
            ErrorCode::NotRunning
        );
    }
}
