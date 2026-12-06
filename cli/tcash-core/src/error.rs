//! Errors with stable codes. Each code has a fixed exit status and a fixed name in JSON output
//! (`cli/SCHEMA.md`, "Exit codes"): scripts and agents branch on these, so they never change
//! meaning. New codes may be added.

use std::fmt;

use serde::Serialize;

/// A stable error code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// Anything not covered below (I/O errors, bugs). Exit 1.
    Internal,
    /// Bad arguments or configuration values. Exit 2.
    Usage,
    /// `tcash init` has not been run, or the wallet does not exist yet. Exit 3.
    NotInitialized,
    /// Refused because it would overwrite something (a wallet, a config, a file). Exit 4.
    AlreadyExists,
    /// A signature, checksum or installed binary did not verify. Exit 5.
    VerificationFailed,
    /// The node or the wallet is not running or not answering. Exit 6.
    NotRunning,
    /// `tcash doctor` found at least one failing check. Exit 7.
    ChecksFailed,
    /// The command needs a confirmation: pass `--yes` (no prompts without a terminal). Exit 8.
    ConfirmationRequired,
    /// Not supported yet, or not on this network or OS. Exit 9.
    Unsupported,
    /// Waited for something longer than its time limit. Exit 10.
    Timeout,
    /// A required binary is not installed: run `tcash install`. Exit 11.
    BinaryMissing,
    /// The seed's backup must be confirmed first (`tcash wallet backup --confirm`). Exit 12.
    BackupRequired,
    /// A download failed. Exit 13.
    Network,
    /// The node or the wallet refused a request (e.g. insufficient funds). Exit 14.
    Rejected,
    /// Another `tcash` command holds the lock on this data directory. Exit 15.
    Busy,
    /// A release older than (or not ordered with) the installed one: a rollback, refused
    /// (audit FC-15). Only the person can ask for it (`--allow-downgrade`): no runnable hint.
    /// Exit 16.
    RollbackRefused,
    /// A release of the installed version whose archive differs from the installed one: a
    /// possible tampering signal (audit FC-15). No runnable hint. Exit 17.
    ArchiveMismatch,
    /// The node has no peers, so solo mining would mine a chain of its own: refused (PLAN P61
    /// (2)). Fix the node's connection, then run the command again. Exit 18.
    NoPeers,
}

impl ErrorCode {
    /// Every code, for documentation tests.
    pub const ALL: [ErrorCode; 18] = [
        ErrorCode::Internal,
        ErrorCode::Usage,
        ErrorCode::NotInitialized,
        ErrorCode::AlreadyExists,
        ErrorCode::VerificationFailed,
        ErrorCode::NotRunning,
        ErrorCode::ChecksFailed,
        ErrorCode::ConfirmationRequired,
        ErrorCode::Unsupported,
        ErrorCode::Timeout,
        ErrorCode::BinaryMissing,
        ErrorCode::BackupRequired,
        ErrorCode::Network,
        ErrorCode::Rejected,
        ErrorCode::Busy,
        ErrorCode::RollbackRefused,
        ErrorCode::ArchiveMismatch,
        ErrorCode::NoPeers,
    ];

    /// The process exit status for this code.
    pub fn exit_code(self) -> i32 {
        match self {
            ErrorCode::Internal => 1,
            ErrorCode::Usage => 2,
            ErrorCode::NotInitialized => 3,
            ErrorCode::AlreadyExists => 4,
            ErrorCode::VerificationFailed => 5,
            ErrorCode::NotRunning => 6,
            ErrorCode::ChecksFailed => 7,
            ErrorCode::ConfirmationRequired => 8,
            ErrorCode::Unsupported => 9,
            ErrorCode::Timeout => 10,
            ErrorCode::BinaryMissing => 11,
            ErrorCode::BackupRequired => 12,
            ErrorCode::Network => 13,
            ErrorCode::Rejected => 14,
            ErrorCode::Busy => 15,
            ErrorCode::RollbackRefused => 16,
            ErrorCode::ArchiveMismatch => 17,
            ErrorCode::NoPeers => 18,
        }
    }

    /// The name in JSON output.
    pub fn as_str(self) -> &'static str {
        match self {
            ErrorCode::Internal => "internal",
            ErrorCode::Usage => "usage",
            ErrorCode::NotInitialized => "not_initialized",
            ErrorCode::AlreadyExists => "already_exists",
            ErrorCode::VerificationFailed => "verification_failed",
            ErrorCode::NotRunning => "not_running",
            ErrorCode::ChecksFailed => "checks_failed",
            ErrorCode::ConfirmationRequired => "confirmation_required",
            ErrorCode::Unsupported => "unsupported",
            ErrorCode::Timeout => "timeout",
            ErrorCode::BinaryMissing => "binary_missing",
            ErrorCode::BackupRequired => "backup_required",
            ErrorCode::Network => "network",
            ErrorCode::Rejected => "rejected",
            ErrorCode::Busy => "busy",
            ErrorCode::RollbackRefused => "rollback_refused",
            ErrorCode::ArchiveMismatch => "archive_mismatch",
            ErrorCode::NoPeers => "no_peers",
        }
    }
}

/// An error: a code, a message for people, and optionally what to do about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    /// The stable code.
    pub code: ErrorCode,
    /// What went wrong.
    pub message: String,
    /// What to do next, e.g. the command to run.
    pub hint: Option<String>,
}

impl Error {
    /// An error with a code and a message.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Error {
            code,
            message: message.into(),
            hint: None,
        }
    }

    /// Adds what to do next.
    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    /// An internal error from anything displayable, with context.
    pub fn io(context: impl fmt::Display, e: impl fmt::Display) -> Self {
        Error::new(ErrorCode::Internal, format!("{context}: {e}"))
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

/// The result type of the core.
pub type Result<T, E = Error> = std::result::Result<T, E>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_codes_and_names_are_unique_and_not_zero() {
        let mut codes: Vec<i32> = ErrorCode::ALL.iter().map(|c| c.exit_code()).collect();
        let mut names: Vec<&str> = ErrorCode::ALL.iter().map(|c| c.as_str()).collect();
        assert!(!codes.contains(&0));
        codes.sort();
        codes.dedup();
        names.sort();
        names.dedup();
        assert_eq!(codes.len(), ErrorCode::ALL.len());
        assert_eq!(names.len(), ErrorCode::ALL.len());
        for c in ErrorCode::ALL {
            assert_eq!(serde_json::to_value(c).unwrap(), c.as_str());
        }
    }
}
