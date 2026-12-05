//! `nheqminer -b <iterations> -s ... | tcash-verify [-n N -k K]`
//!
//! Reads nheqminer's output from stdin, checks every `solution` line with the `equihash` crate
//! TCASH's Zebra uses, and exits 0 only if at least one solution was found and every solution is
//! valid under `TcashPoW` and invalid under `ZcashPoW`. Other lines are passed through to stderr.

use std::io::{self, BufRead};
use std::process::ExitCode;

use tcash_verify::{check, parse_line};

fn main() -> ExitCode {
    let (mut n, mut k) = (200, 9);
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let value = |args: &mut dyn Iterator<Item = String>| {
            args.next().and_then(|value| value.parse().ok())
        };
        match arg.as_str() {
            "-n" => n = value(&mut args).unwrap_or(0),
            "-k" => k = value(&mut args).unwrap_or(0),
            _ => {
                eprintln!("usage: nheqminer -b <iterations> -s ... | tcash-verify [-n N -k K]");
                return ExitCode::from(2);
            }
        }
    }

    let (mut passed, mut failed) = (0usize, 0usize);
    for line in io::stdin().lock().lines() {
        let Ok(line) = line else {
            eprintln!("tcash-verify: stdin is not UTF-8");
            return ExitCode::from(2);
        };
        match parse_line(&line) {
            None => eprintln!("{line}"),
            Some(Ok(solution)) => match check(n, k, &solution) {
                Ok(()) => passed += 1,
                Err(error) => {
                    failed += 1;
                    eprintln!("tcash-verify: FAIL: {error}: {line}");
                }
            },
            Some(Err(error)) => {
                failed += 1;
                eprintln!("tcash-verify: FAIL: {error}");
            }
        }
    }

    println!(
        "tcash-verify: Equihash ({n}, {k}): {passed} solutions valid under TcashPoW and invalid under ZcashPoW, {failed} failed"
    );
    if failed == 0 && passed > 0 {
        ExitCode::SUCCESS
    } else {
        if passed == 0 && failed == 0 {
            eprintln!("tcash-verify: no `solution` lines: run nheqminer with `-b <iterations> -s`");
        }
        ExitCode::FAILURE
    }
}
