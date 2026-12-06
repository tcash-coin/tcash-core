//! Reading a process's log incrementally (audit S17): `mine status`, `doctor` and the waits
//! read only what the log gained since the last reading, and keep what they derive from it
//! (blocks mined, shares, hash rate) in a small state file beside the log, `<log>.scan`.
//!
//! The state file records how far the log was read (complete lines only) and a fingerprint of
//! the log's first bytes, so a rotated log is recognised: when the log was rotated
//! ([`crate::process::rotate_logs`] copies it into `<log>.1` and empties it; a start renames it
//! to `<log>.1`), the rest of `<log>.1` is read first, then the new log from its start. Counts
//! don't go back when a log rotates. Without a usable state file (the first reading, or a newer
//! or older format) the whole log is read once, line by line: memory stays bounded, and the log
//! itself is bounded by rotation.

use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::process::rotated_name;

/// What is derived from a log, line by line.
pub trait LogState: Default + Serialize + DeserializeOwned {
    /// Takes the next complete line (without its newline).
    fn line(&mut self, line: &str);
}

/// How many first bytes of a log identify it.
const HEAD_BYTES: u64 = 256;

/// The state file of `log`: `<log>.scan`.
pub fn state_file(log: &Path) -> PathBuf {
    PathBuf::from(format!("{}.scan", log.display()))
}

#[derive(Serialize, Deserialize)]
struct Saved<S> {
    /// Format of this file.
    version: u32,
    /// Bytes of the log read (up to the end of its last complete line).
    offset: u64,
    /// How many first bytes of the log `head` covers (at most [`HEAD_BYTES`]).
    head_len: u64,
    /// SHA-256 of them, hex.
    head: String,
    state: S,
}

const VERSION: u32 = 1;

/// SHA-256 of the first `len` bytes of `path`; `None` if it is shorter or unreadable.
fn head_of(path: &Path, len: u64) -> Option<String> {
    let mut buf = Vec::with_capacity(len as usize);
    File::open(path)
        .ok()?
        .take(len)
        .read_to_end(&mut buf)
        .ok()?;
    (buf.len() as u64 == len).then(|| hex::encode(Sha256::digest(&buf)))
}

/// Whether `path` is the log `saved` was read from, at least as long as what was read.
fn same_log<S>(path: &Path, saved: &Saved<S>) -> bool {
    let Ok(m) = std::fs::metadata(path) else {
        return false;
    };
    m.len() >= saved.offset && head_of(path, saved.head_len).as_deref() == Some(&saved.head)
}

/// Feeds `state` the complete lines of `path` from `offset`; returns the offset after them.
fn feed<S: LogState>(path: &Path, offset: u64, state: &mut S) -> u64 {
    let Ok(mut f) = File::open(path) else {
        return offset;
    };
    if f.seek(SeekFrom::Start(offset)).is_err() {
        return offset;
    }
    let mut r = BufReader::with_capacity(1 << 16, f);
    let mut at = offset;
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match r.read_until(b'\n', &mut buf) {
            Ok(n) if n > 0 && buf.ends_with(b"\n") => {
                at += n as u64;
                let line = String::from_utf8_lossy(&buf[..n - 1]);
                state.line(line.trim_end_matches('\r'));
            }
            // The end, or a line still being written: it is read next time, whole.
            _ => return at,
        }
    }
}

/// The state of `log` now: the saved state (`<log>.scan`) brought up to date with the lines the
/// log gained since, across a rotation, and saved again. No log: the default state.
pub fn scan<S: LogState>(log: &Path) -> S {
    let state_path = state_file(log);
    let saved: Option<Saved<S>> = std::fs::read(&state_path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .filter(|s: &Saved<S>| s.version == VERSION);
    if !log.exists() {
        return S::default();
    }
    let (mut state, offset) = match saved {
        Some(s) if same_log(log, &s) => (s.state, s.offset),
        Some(mut s) => {
            // Rotated since: the rest of the old log first (if it is still there), then the new
            // one from its start.
            let old = rotated_name(log, 1);
            if same_log(&old, &s) {
                feed(&old, s.offset, &mut s.state);
            }
            (s.state, 0)
        }
        None => (S::default(), 0),
    };
    let offset = feed(log, offset, &mut state);
    let head_len = offset.min(HEAD_BYTES);
    if let Some(head) = head_of(log, head_len) {
        let saved = Saved {
            version: VERSION,
            offset,
            head_len,
            head,
            state,
        };
        let text = serde_json::to_vec(&saved).expect("log state serializes");
        // Not saved (a read-only directory): the next reading starts again from the log's start.
        let _ = crate::fsutil::write_atomic(&state_path, &text, false);
        return saved.state;
    }
    state
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// Counts `+` lines since the last `start` line.
    #[derive(Default, Serialize, Deserialize, Debug, PartialEq)]
    struct Count {
        plus: u64,
        lines: u64,
    }

    impl LogState for Count {
        fn line(&mut self, line: &str) {
            if line == "start" {
                *self = Count::default();
            }
            self.lines += 1;
            if line == "+" {
                self.plus += 1;
            }
        }
    }

    fn append(p: &Path, s: &str) {
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(p)
            .unwrap()
            .write_all(s.as_bytes())
            .unwrap();
    }

    #[test]
    fn reads_only_what_the_log_gained_and_survives_rotation() {
        let d = tempfile::tempdir().unwrap();
        let log = d.path().join("x.log");
        assert_eq!(scan::<Count>(&log), Count::default());
        assert!(!state_file(&log).exists());
        append(&log, "start\n+\n+\nno");
        assert_eq!(scan::<Count>(&log).plus, 2);
        // The partial line is read once complete; a second reading adds nothing.
        append(&log, "pe\n+\n");
        assert_eq!(scan::<Count>(&log), Count { plus: 3, lines: 5 });
        assert_eq!(scan::<Count>(&log), Count { plus: 3, lines: 5 });

        // Copy-truncate rotation, with lines the scan hadn't read yet in the old part.
        append(&log, "+\n");
        crate::process::rotate_logs_over(d.path(), 1);
        assert_eq!(std::fs::metadata(&log).unwrap().len(), 0);
        append(&log, "+\n");
        assert_eq!(scan::<Count>(&log).plus, 5, "the old part's last line too");
        // A restart: rotated by renaming, the new log begins with `start`.
        std::fs::rename(&log, rotated_name(&log, 1)).unwrap();
        append(&log, "start\n+\n");
        assert_eq!(scan::<Count>(&log), Count { plus: 1, lines: 2 });
        // Rotated twice since the last reading: the old parts are lost, the counts don't go
        // back.
        append(&log, "+\n");
        std::fs::rename(&log, rotated_name(&log, 2)).unwrap();
        std::fs::write(rotated_name(&log, 1), "other\n").unwrap();
        append(&log, "+\n");
        assert_eq!(scan::<Count>(&log).plus, 2);
        // A broken state file: the log is read again from its start.
        std::fs::write(state_file(&log), "garbage").unwrap();
        assert_eq!(scan::<Count>(&log), Count { plus: 1, lines: 1 });
    }
}
