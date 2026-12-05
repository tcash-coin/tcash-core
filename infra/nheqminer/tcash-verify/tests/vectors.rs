//! TCASH checks for tcash-nheqminer: its solutions pass the `equihash` crate TCASH's Zebra uses
//! (under `TcashPoW`, and not under `ZcashPoW`), and every solver's personalization constant is
//! TCASH's.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use tcash_verify::{check, parse_line, Error, SolutionLine, TCASH_POW_PERSONALIZATION};

/// The fixed header `cpu_generic_test` uses: byte `i` is `i % 251`; bytes 108..112 are the nonce
/// counter.
fn round_trip_header(counter: u32) -> Vec<u8> {
    let mut header: Vec<u8> = (0..140u32).map(|i| (i % 251) as u8).collect();
    header[108..112].copy_from_slice(&counter.to_le_bytes());
    header
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn line(header: &[u8], solution_hex: &str) -> SolutionLine {
    parse_line(&format!("solution {} {solution_hex}", hex(header)))
        .expect("a solution line")
        .expect("well formed")
}

/// The (48, 5) solution `cpu_generic` found under `TcashPoW` for counter 0; it is the known-answer
/// fixture in `cpu_generic/test_vectors.cpp`.
const TCASH_48_5_SOLUTION: &str =
    "17f38b5a41e378c8d4564c16fef74f1281711fb632da16459f5fd4673b5c786725cdff1d";

/// Upstream nheqminer's Zcash (48, 5) fixture (counter 7), valid under `ZcashPoW`.
const ZCASH_48_5_SOLUTION: &str =
    "007c5cfce131d621aa2154ced9058d1989c722e74b8f19a50e9f8d25a2a45d04378f19a5";

#[test]
fn nheqminer_48_5_fixture_is_tcash_only() {
    let tcash = line(&round_trip_header(0), TCASH_48_5_SOLUTION);
    assert_eq!(check(48, 5, &tcash), Ok(()));

    // Control: the Zcash fixture is valid on Zcash, so `check` rejects it as a Zcash solution.
    let zcash = line(&round_trip_header(7), ZCASH_48_5_SOLUTION);
    let (input, nonce) = zcash.header.split_at(108);
    assert!(equihash::is_valid_solution(48, 5, input, nonce, &zcash.solution).is_ok());
    assert!(matches!(
        check(48, 5, &zcash),
        Err(Error::InvalidOnTcash(_))
    ));
}

/// A (200, 9) solution from nheqminer's `cpu_generic` solver with the TCASH default settings
/// (`cpu_generic_test 200 9`, macOS arm64): TCASH and Zcash Mainnet/Testnet parameters.
#[test]
fn nheqminer_200_9_solution_is_tcash_only() {
    let fixture = include_str!("fixtures/cpu_generic_200_9.txt");
    let solutions: Vec<SolutionLine> = fixture
        .lines()
        .filter_map(parse_line)
        .collect::<Result<_, _>>()
        .expect("fixture lines are well formed");
    assert!(!solutions.is_empty());

    for solution in &solutions {
        assert_eq!(solution.solution.len(), 1344);
        assert_eq!(check(200, 9, solution), Ok(()));

        // A single flipped bit anywhere in the header or solution is rejected.
        let mut tampered = solution.clone();
        tampered.header[0] ^= 1;
        assert!(matches!(
            check(200, 9, &tampered),
            Err(Error::InvalidOnTcash(_))
        ));
        let mut tampered = solution.clone();
        tampered.solution[1343] ^= 1;
        assert!(matches!(
            check(200, 9, &tampered),
            Err(Error::InvalidOnTcash(_))
        ));
    }
}

#[test]
fn malformed_lines_are_rejected_and_other_lines_ignored() {
    assert_eq!(parse_line("[12:00:00][0x1] Benchmark done!"), None);
    assert!(matches!(
        parse_line("solution 00"),
        Some(Err(Error::Malformed(_)))
    ));
    assert!(matches!(
        parse_line("solution 0 00"),
        Some(Err(Error::Malformed(_)))
    ));
    assert!(matches!(
        parse_line("solution zz 00"),
        Some(Err(Error::Malformed(_)))
    ));
    assert!(matches!(
        parse_line("solution 00 00"),
        Some(Err(Error::Malformed(_)))
    ));
}

fn run_cli(args: &[&str], stdin: &str) -> (bool, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_tcash-verify"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("runs");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(stdin.as_bytes())
        .expect("writes");
    let output = child.wait_with_output().expect("finishes");
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).into_owned()
            + &String::from_utf8_lossy(&output.stderr),
    )
}

#[test]
fn cli_accepts_only_tcash_solutions() {
    let tcash = format!(
        "solution {} {TCASH_48_5_SOLUTION}\n",
        hex(&round_trip_header(0))
    );
    let zcash = format!(
        "solution {} {ZCASH_48_5_SOLUTION}\n",
        hex(&round_trip_header(7))
    );

    let (ok, output) = run_cli(&["-n", "48", "-k", "5"], &format!("log line\n{tcash}"));
    assert!(ok, "{output}");
    assert!(output.contains("1 solutions valid"), "{output}");

    let (ok, output) = run_cli(&["-n", "48", "-k", "5"], &format!("{tcash}{zcash}"));
    assert!(!ok, "{output}");
    assert!(output.contains("1 failed"), "{output}");

    // No solutions at all is a failure, so a miner that finds nothing can't pass.
    let (ok, output) = run_cli(&[], "Benchmark done!\n");
    assert!(!ok, "{output}");

    let (ok, output) = run_cli(&["200", "9"], "");
    assert!(!ok, "{output}");

    let (ok, output) = run_cli(&[], include_str!("fixtures/cpu_generic_200_9.txt"));
    assert!(ok, "{output}");
}

fn source(path: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(path);
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// Every solver uses TCASH's personalization, including xenoncat's pre-XORed assembly constant.
#[test]
fn every_solver_uses_the_tcash_personalization() {
    // C and CUDA solvers: "TcashPoW" followed by four placeholder bytes each for n and k.
    for path in ["cpu_tromp/equi.h", "cuda_djezo/equi_miner.cu"] {
        let code = source(path);
        assert!(
            code.contains("personal[] = \"TcashPoW01230123\";"),
            "{path}"
        );
        assert!(!code.contains("\"ZcashPoW"), "{path}");
    }
    // cuda_tromp shares cpu_tromp's `setheader`.
    assert!(source("cuda_tromp/equi_miner.cu").contains("#include \"../cpu_tromp/equi.h\""));
    let generic = source("cpu_generic/cpu_generic.hpp");
    assert!(generic.contains("std::string personalization = \"TcashPoW\";"));
    assert!(!generic.contains("\"ZcashPoW"));

    // xenoncat (AVX, AVX2; Linux and Windows sources): BLAKE2b state word 6 is IV[6] XOR the
    // personalization's first 8 bytes as a little-endian u64.
    const BLAKE2B_IV6: u64 = 0x1f83_d9ab_fb41_bd6b;
    let expected = format!(
        "s6 dq {BLAKE2B_IV6:#018x} xor {:#018x}",
        u64::from_le_bytes(TCASH_POW_PERSONALIZATION)
    );
    assert_eq!(expected, "s6 dq 0x1f83d9abfb41bd6b xor 0x576f506873616354");
    for path in [
        "cpu_xenoncat/asm_linux/data_blake2b.asm",
        "cpu_xenoncat/asm/data_blake2b.asm",
    ] {
        let code = source(path);
        let s6: Vec<&str> = code
            .lines()
            .filter(|line| line.starts_with("s6 "))
            .collect();
        assert_eq!(s6.len(), 1, "{path}");
        assert!(s6[0].starts_with(&expected), "{path}: {}", s6[0]);
        // The next word carries (n, k) = (200, 9), unchanged from Zcash.
        assert!(
            code.contains("s7 dq 0x5be0cd19137e2179 xor 0x00000009000000c8"),
            "{path}"
        );
    }
}
