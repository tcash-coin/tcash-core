//! Output: one JSON document per command with `--json` (`cli/SCHEMA.md`), text otherwise.

use std::io::{IsTerminal, Write};

use serde_json::{Value, json};
use tcash_core::update_check::UpdateNotice;
use tcash_core::{Error, ErrorCode, names};

/// How the command talks to its caller.
#[derive(Clone, Copy, Debug)]
pub struct Ui {
    /// `--json`: one JSON document on stdout, nothing else on stdout.
    pub json: bool,
    /// `--yes`: answers yes to every confirmation.
    pub yes: bool,
    /// Whether a person can answer prompts: stdin and stderr are terminals and not `--json`.
    pub interactive: bool,
}

impl Ui {
    /// From the global flags and the terminal.
    pub fn new(json: bool, yes: bool) -> Self {
        let interactive =
            !json && std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
        Ui {
            json,
            yes,
            interactive,
        }
    }

    /// Asks for a yes/no confirmation. `--yes` answers yes; without a terminal there is no
    /// prompt and the answer is [`ErrorCode::ConfirmationRequired`].
    pub fn confirm(&self, question: &str) -> Result<(), Error> {
        if self.yes {
            return Ok(());
        }
        if !self.interactive {
            return Err(Error::new(
                ErrorCode::ConfirmationRequired,
                format!("needs confirmation: {question}"),
            )
            .hint(format!(
                "ask the person; if they agree, run: {}",
                command_with_yes(std::env::args().skip(1))
            )));
        }
        eprint!("{question} [y/N] ");
        let _ = std::io::stderr().flush();
        let mut answer = String::new();
        std::io::stdin()
            .read_line(&mut answer)
            .map_err(|e| Error::io("stdin", e))?;
        if matches!(answer.trim(), "y" | "Y" | "yes" | "Yes") {
            Ok(())
        } else {
            Err(Error::new(
                ErrorCode::ConfirmationRequired,
                "not confirmed; nothing was changed",
            ))
        }
    }

    /// Progress for people (stderr), never in JSON mode.
    pub fn progress(&self, msg: &str) {
        if !self.json {
            eprintln!("{msg}");
        }
    }
}

/// The command line that was run, with `--yes` added: the exact command to repeat once the
/// person has agreed. Arguments are quoted for a POSIX shell where needed.
pub fn command_with_yes(args: impl Iterator<Item = String>) -> String {
    let mut out = vec![names::CLI.to_string()];
    for a in args {
        out.push(tcash_core::fsutil::shell_quote(&a));
    }
    out.push("--yes".into());
    out.join(" ")
}

/// A finished command.
pub struct Done {
    /// The `data` object of the JSON output.
    pub data: Value,
    /// The text shown without `--json`.
    pub text: String,
    /// Warnings: in JSON, the `warnings` array; in text, on stderr.
    pub warnings: Vec<String>,
    /// A failure that still has data to show (`doctor`): `ok` is false, and both `error` and
    /// `data` are present.
    pub failure: Option<Error>,
}

impl Done {
    /// A result with its data and text.
    pub fn new(data: impl serde::Serialize, text: impl Into<String>) -> Self {
        Done {
            data: serde_json::to_value(data).expect("reports serialize"),
            text: text.into(),
            warnings: vec![],
            failure: None,
        }
    }

    /// Adds warnings.
    pub fn warn(mut self, warnings: impl IntoIterator<Item = String>) -> Self {
        self.warnings.extend(warnings);
        self
    }
}

/// Writes the result and returns the exit code. A newer release found by the daily update check
/// (PLAN P54) is the envelope's `update_available` in JSON, else one line on stderr; it never
/// changes the exit code.
pub fn emit(
    ui: &Ui,
    command: &str,
    result: Result<Done, Error>,
    update: Option<&UpdateNotice>,
) -> i32 {
    let code = emit_result(ui, command, result, update);
    if let Some(u) = update.filter(|_| !ui.json) {
        eprintln!("{}", u.message);
    }
    code
}

fn emit_result(
    ui: &Ui,
    command: &str,
    result: Result<Done, Error>,
    update: Option<&UpdateNotice>,
) -> i32 {
    let update = serde_json::to_value(update).expect("the notice serializes");
    match result {
        Ok(done) => {
            if ui.json {
                let mut doc = json!({
                    "schema": names::JSON_SCHEMA,
                    "command": command,
                    "ok": done.failure.is_none(),
                    "data": done.data,
                    "warnings": done.warnings,
                });
                if let Some(e) = &done.failure {
                    doc["error"] = error_doc(command, e)["error"].clone();
                }
                doc["update_available"] = update;
                println!("{doc}");
            } else {
                for w in &done.warnings {
                    eprintln!("warning: {w}");
                }
                if !done.text.is_empty() {
                    println!("{}", done.text.trim_end());
                }
                if let Some(e) = &done.failure {
                    eprintln!("error: {}", e.message);
                }
            }
            done.failure.map(|e| e.code.exit_code()).unwrap_or(0)
        }
        Err(e) => {
            if ui.json {
                let mut doc = error_doc(command, &e);
                doc["update_available"] = update;
                println!("{doc}");
            } else {
                eprintln!("error: {}", e.message);
                if let Some(h) = &e.hint {
                    eprintln!("hint: {h}");
                }
            }
            e.code.exit_code()
        }
    }
}

/// The JSON document of a failed command.
pub fn error_doc(command: &str, e: &Error) -> Value {
    json!({
        "schema": names::JSON_SCHEMA,
        "command": command,
        "ok": false,
        "error": {
            "code": e.code.as_str(),
            "exit_code": e.code.exit_code(),
            "message": e.message,
            "hint": e.hint,
        },
        "warnings": [],
        "update_available": null,
    })
}

/// Formats zatoshis as TCSH with 8 decimals.
pub fn coins(zat: u64) -> String {
    format!(
        "{}.{:08} {}",
        zat / names::ZATOSHIS_PER_COIN,
        zat % names::ZATOSHIS_PER_COIN,
        names::TICKER
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_document_shape() {
        let e = Error::new(ErrorCode::AlreadyExists, "x").hint("y");
        let d = error_doc("init", &e);
        assert_eq!(d["ok"], false);
        assert_eq!(d["error"]["code"], "already_exists");
        assert_eq!(d["error"]["exit_code"], 4);
        assert_eq!(d["schema"], names::JSON_SCHEMA);
    }

    #[test]
    fn coin_formatting() {
        assert_eq!(coins(208_333_333), "2.08333333 TCSH");
        assert_eq!(coins(5), "0.00000005 TCSH");
    }

    #[test]
    fn the_hint_repeats_the_command_with_yes() {
        let args = [
            "wallet",
            "send",
            "--to",
            "tcu1x",
            "--memo",
            "it's paid",
            "--json",
        ];
        assert_eq!(
            command_with_yes(args.iter().map(|s| s.to_string())),
            "tcash wallet send --to tcu1x --memo 'it'\\''s paid' --json --yes"
        );
    }

    #[test]
    fn no_prompt_without_terminal() {
        let ui = Ui {
            json: false,
            yes: false,
            interactive: false,
        };
        assert_eq!(
            ui.confirm("go?").unwrap_err().code,
            ErrorCode::ConfirmationRequired
        );
        let ui = Ui {
            json: true,
            yes: true,
            interactive: false,
        };
        ui.confirm("go?").unwrap();
    }
}
