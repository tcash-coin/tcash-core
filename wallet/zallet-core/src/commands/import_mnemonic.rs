use abscissa_core::Runnable;
use bip0039::{English, Mnemonic};
use secrecy::{ExposeSecret, SecretString};

use crate::{
    cli::ImportMnemonicCmd,
    commands::AsyncRunnable,
    components::{
        database::Database,
        keystore::{BackupStatus, KeyStore},
    },
    error::{Error, ErrorKind},
    fl,
    prelude::*,
};

impl AsyncRunnable for ImportMnemonicCmd {
    async fn run(&self) -> Result<(), Error> {
        let config = APP.config();
        let _lock = config.lock_datadir()?;

        let db = Database::open(&config).await?;
        let keystore = KeyStore::new(&config, db)?;

        let phrase = match &self.phrase_file {
            Some(path) => read_phrase_file(path)?,
            None => SecretString::new(
                rpassword::prompt_password(fl!("cmd-import-mnemonic-prompt"))
                    .map_err(|e| ErrorKind::Generic.context(e))?,
            ),
        };

        let mnemonic = Mnemonic::<English>::from_phrase(phrase.expose_secret())
            .map_err(|e| ErrorKind::Generic.context(e))?;

        // The operator typed this phrase, so they already hold it somewhere outside the
        // wallet. Asking them to confirm a backup of it would be asking them to repeat
        // what they have just done.
        let seedfp = keystore
            .encrypt_and_store_mnemonic(mnemonic, BackupStatus::Confirmed)
            .await?;

        println!(
            "{}",
            fl!("cmd-seed-fingerprint", seedfp = seedfp.to_string())
        );

        Ok(())
    }
}

/// TCASH: the most a phrase file may hold (24 words of at most 8 letters are under 220 bytes).
const MAX_PHRASE_FILE: usize = 4096;

/// TCASH: reads a mnemonic from `path` (`-`: standard input), ignoring `#` comment lines and
/// joining the words with single spaces. The text and the phrase each live in one buffer sized
/// up front (so no reallocation leaves a copy behind), and the text is zeroized after parsing.
fn read_phrase_file(path: &std::path::Path) -> Result<SecretString, Error> {
    use secrecy::zeroize::Zeroizing;
    use std::io::Read;

    let fail = |e: &dyn std::fmt::Display| -> Error {
        ErrorKind::Generic
            .context(format!("{}: {e}", path.display()))
            .into()
    };
    let read = |r: &mut dyn Read| -> std::io::Result<Zeroizing<String>> {
        // Room beyond the limit, so the buffer never fills up and never grows. `Zeroizing`
        // clears the whole buffer, read or not, when dropped.
        let mut text = Zeroizing::new(String::with_capacity(MAX_PHRASE_FILE + 64));
        let n = r
            .take(MAX_PHRASE_FILE as u64 + 1)
            .read_to_string(&mut text)?;
        if n > MAX_PHRASE_FILE {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("more than {MAX_PHRASE_FILE} bytes: not a recovery phrase"),
            ));
        }
        Ok(text)
    };
    let text = if path.as_os_str() == "-" {
        read(&mut std::io::stdin().lock())
    } else {
        std::fs::File::open(path).and_then(|mut f| read(&mut f))
    }
    .map_err(|e| fail(&e))?;
    Ok(phrase_from_text(&text))
}

/// The words of `text` outside `#` comment lines, separated by single spaces, in a buffer sized
/// up front (moved, not copied, into the `SecretString`).
fn phrase_from_text(text: &str) -> SecretString {
    use secrecy::zeroize::Zeroizing;
    let mut out = Zeroizing::new(String::with_capacity(text.len()));
    for w in text
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .flat_map(str::split_whitespace)
    {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(w);
    }
    SecretString::new(std::mem::take(&mut *out))
}

impl Runnable for ImportMnemonicCmd {
    fn run(&self) {
        self.run_on_runtime();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phrase_files_ignore_comments_and_layout() {
        let file = "# TCASH Testnet recovery phrase\n  abandon abandon\r\nabandon\n\n# end\nart\n";
        assert_eq!(
            phrase_from_text(file).expose_secret(),
            "abandon abandon abandon art"
        );
        assert_eq!(phrase_from_text("# only a comment\n").expose_secret(), "");
    }

    #[test]
    fn phrase_file_is_read_and_parses_as_bip39() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("phrase.txt");
        let words = [["abandon"; 23].join(" ").as_str(), "art"].join(" ");
        std::fs::write(&path, format!("# comment\n{words}\n")).unwrap();
        let phrase = read_phrase_file(&path).unwrap();
        assert_eq!(phrase.expose_secret(), &words);
        Mnemonic::<English>::from_phrase(phrase.expose_secret()).unwrap();
        assert!(read_phrase_file(&dir.path().join("missing")).is_err());
        std::fs::write(&path, "a".repeat(MAX_PHRASE_FILE + 1)).unwrap();
        assert!(read_phrase_file(&path).is_err());
    }
}
