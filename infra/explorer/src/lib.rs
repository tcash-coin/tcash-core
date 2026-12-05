//! `tcash-explorer`: a read-only TCASH block explorer over zebrad's JSON-RPC (PLAN P35, P37).
//!
//! v1 (the HTML pages and `/api/v1`) is built from zebrad's RPC (`getblockchaininfo`,
//! `getblock`, `getrawtransaction`, `getaddress*`, ...), with a small in-memory cache. v2 adds an
//! indexer that follows zebrad into SQLite (`db`, `indexer`) for history, charts and live updates.

pub mod app;
pub mod chain;
pub mod client;
pub mod db;
pub mod explorer;
pub mod html;
pub mod indexer;
pub mod live;
pub mod model;
pub mod network;
pub mod queries;
pub mod query;
pub mod rpc;
pub mod units;
pub mod v2;

use std::{path::Path, time::Duration};

/// Asks zebrad which chain it serves and returns the TCASH network, refusing any other chain.
pub async fn detect_network(rpc: &rpc::RpcClient) -> Result<network::Network, String> {
    let info: model::BlockchainInfo = rpc
        .call(
            rpc::Method::GetBlockchainInfo,
            serde_json::json!([]),
            Duration::ZERO,
        )
        .await
        .map_err(|e| e.to_string())?;
    network::Network::from_chain(&info.chain).map_err(|e| e.to_string())
}

/// Refuses a credential file other users can read or write (audit FC-30). Group access is
/// allowed: the documented setup shares zebrad's password file with the explorer's group (0640).
pub fn check_credential_file(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(path)?.permissions().mode();
        if mode & 0o007 != 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!(
                    "{} is accessible to other users (mode {:o}); chmod o-rwx it",
                    path.display(),
                    mode & 0o777
                ),
            ));
        }
    }
    Ok(())
}

/// Reads an RPC password file (zebrad's `rpc_password_file` format): the whole file, with
/// trailing newlines trimmed. An empty password, or a file other users can access, is refused.
pub fn read_password_file(path: &Path) -> std::io::Result<String> {
    check_credential_file(path)?;
    let password = std::fs::read_to_string(path)?
        .trim_end_matches(['\r', '\n'])
        .to_owned();
    if password.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("{} is empty", path.display()),
        ));
    }
    Ok(password)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_file_is_trimmed_and_must_not_be_empty() {
        let dir = std::env::temp_dir().join(format!("tcash-explorer-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("password");
        std::fs::write(&file, "s3cret \r\n\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
            let refused = read_password_file(&file).unwrap_err();
            assert!(refused.to_string().contains("other users"), "{refused}");
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).unwrap();
        }
        assert_eq!(read_password_file(&file).unwrap(), "s3cret ");
        std::fs::write(&file, "\n").unwrap();
        assert!(read_password_file(&file).is_err());
        assert!(read_password_file(&dir.join("missing")).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
