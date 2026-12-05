//! Error types for Zallet.

use std::fmt;
use std::ops::Deref;

use abscissa_core::error::{BoxError, Context};

use crate::components::sync::SyncError;

#[cfg(feature = "rpc-cli")]
pub use crate::commands::rpc_cli::RpcCliError;

macro_rules! wfl {
    ($f:ident, $message_id:literal) => {
        write!($f, "{}", $crate::fl!($message_id))
    };

    ($f:ident, $message_id:literal, $($args:expr),* $(,)?) => {
        write!($f, "{}", $crate::fl!($message_id, $($args), *))
    };
}

#[allow(unused_macros)]
macro_rules! wlnfl {
    ($f:ident, $message_id:literal) => {
        writeln!($f, "{}", $crate::fl!($message_id))
    };

    ($f:ident, $message_id:literal, $($args:expr),* $(,)?) => {
        writeln!($f, "{}", $crate::fl!($message_id, $($args), *))
    };
}

/// The kinds of errors Zallet reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    /// A general error not covered by the other kinds.
    Generic,
    /// A failure while initializing Zallet or one of its components.
    Init,
    /// A failure in the chain-data backend.
    Chain,
    /// A failure in the `zallet rpc` client.
    #[cfg(feature = "rpc-cli")]
    RpcCli(RpcCliError),
    /// A failure in the wallet sync process.
    Sync,
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ErrorKind::Generic => wfl!(f, "err-kind-generic"),
            ErrorKind::Init => wfl!(f, "err-kind-init"),
            ErrorKind::Chain => wfl!(f, "err-kind-chain"),
            #[cfg(feature = "rpc-cli")]
            ErrorKind::RpcCli(e) => e.fmt(f),
            ErrorKind::Sync => wfl!(f, "err-kind-sync"),
        }
    }
}

impl std::error::Error for ErrorKind {}

impl ErrorKind {
    /// Creates an error context from this error.
    pub fn context(self, source: impl Into<BoxError>) -> Context<ErrorKind> {
        Context::new(self, Some(source.into()))
    }
}

/// Where the error footer asks people to report problems. TCASH (FR1): this binary is
/// TCASH's `tcash-wallet`, so the footer points at TCASH's issue tracker, not upstream Zallet's
/// (`https://github.com/zcash/zallet/issues`), on every network it runs.
pub(crate) const ISSUES_URL: &str = "https://github.com/tcash-coin/tcash-core/issues";

/// Error type
#[derive(Debug)]
pub struct Error(Box<Context<ErrorKind>>);

impl Deref for Error {
    type Target = Context<ErrorKind>;

    fn deref(&self) -> &Context<ErrorKind> {
        &self.0
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "{}", self.0)?;
        writeln!(f)?;
        writeln!(f, "[ {} ]", crate::fl!("err-ux-A"))?;
        write!(
            f,
            "[ {}: {ISSUES_URL} {} ]",
            crate::fl!("err-ux-B"),
            crate::fl!("err-ux-C")
        )
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.0.source()
    }
}

impl From<ErrorKind> for Error {
    fn from(kind: ErrorKind) -> Self {
        Context::new(kind, None).into()
    }
}

impl From<Context<ErrorKind>> for Error {
    fn from(context: Context<ErrorKind>) -> Self {
        Error(Box::new(context))
    }
}

impl From<SyncError> for Error {
    fn from(e: SyncError) -> Self {
        ErrorKind::Sync.context(e).into()
    }
}

#[cfg(feature = "rpc-cli")]
impl From<RpcCliError> for Error {
    fn from(e: RpcCliError) -> Self {
        ErrorKind::RpcCli(e).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// TCASH (FR1): the footer sends reports to TCASH, and its two lines stay the same width.
    #[test]
    fn the_footer_points_to_tcash() {
        crate::i18n::load_languages(&[]);
        let shown = Error::from(ErrorKind::Init).to_string();
        assert!(
            shown.contains("Tell us: https://github.com/tcash-coin/tcash-core/issues"),
            "{shown}"
        );
        assert!(!shown.contains("zcash/zallet"), "{shown}");
        let footer: Vec<&str> = shown.lines().rev().take(2).collect();
        assert_eq!(
            footer[0].chars().count(),
            footer[1].chars().count(),
            "{shown}"
        );
    }
}
