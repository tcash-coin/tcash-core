// Copyright (c) 2026 The Zcash Foundation
// Distributed under the MIT software license, see the accompanying
// file LICENSE_MIT or http://www.opensource.org/licenses/mit-license.php.

// Tests the generic Equihash solver, in two ways:
//
// 1. A known-answer test over a fixture whose validity was established by an
// implementation that
//    shares no code with this one: `is_valid_solution()` from the Rust
//    `equihash` crate, the same one `zebra-chain` verifies blocks with. It
//    fails if the vendored verifier ever stops accepting a solution that is
//    known to be good, which no amount of solver self-consistency would catch.
//
// 2. A round trip: solve a fixed header, then verify what came back. This fails
// if the solver
//    stops producing valid solutions, independently of whether it still agrees
//    with itself.
//
//     cpu_generic_test [n] [k]
//
// Exits 0 only if both pass. Registered with CTest as cpu_generic_48_5.
//
// TCASH: both tests use TCASH's personalization, "TcashPoW". The round trip
// solves through `cpu_generic::solve` with the solver's default settings, so it
// checks the personalization the miner actually uses. A third test checks that
// the personalization separates the chains: TCASH solutions are invalid under
// "ZcashPoW", and a Zcash solution is invalid under "TcashPoW".

#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <string>
#include <vector>

#include "cpu_generic.hpp"
#include "crypto/equihash.h"

namespace {

// TCASH's Equihash personalization (TCASH PLAN D3), and Zcash's, for the
// cross-chain checks.
const char *TCASH_POW = "TcashPoW";
const char *ZCASH_POW = "ZcashPoW";

// The TCASH (48, 5) fixture. `cpu_generic` produced this solution for this
// header and nonce under "TcashPoW", and this repository's Rust `equihash`
// crate (the one Zebra verifies TCASH blocks with) confirmed it, and rejected
// it under "ZcashPoW" (`infra/nheqminer/tcash-verify`, test
// `nheqminer_48_5_fixture_is_tcash_only`):
//
//     equihash::is_valid_solution_with_personalization(b"TcashPoW", 48, 5, input, nonce, solution) -> Ok(())
//
// Regenerate by running this test, which prints any solution it finds in the
// same format.
const char *FIXTURE_INPUT_HEX =
    "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f"
    "202122232425262728292a2b2c2d2e2f303132333435363738393a3b3c3d3e3f"
    "404142434445464748494a4b4c4d4e4f505152535455565758595a5b5c5d5e5f"
    "606162636465666768696a6b";
const char *FIXTURE_NONCE_HEX =
    "00000000707172737475767778797a7b7c7d7e7f808182838485868788898a8b";
const char *FIXTURE_SOLUTION_HEX =
    "17f38b5a41e378c8d4564c16fef74f1281711fb632da16459f5fd4673b5c786725cdff1d";

// Upstream's Zcash (48, 5) fixture for the same input: valid under "ZcashPoW"
// (confirmed by `equihash::is_valid_solution`), so it must be invalid under
// "TcashPoW".
const char *ZCASH_FIXTURE_NONCE_HEX =
    "07000000707172737475767778797a7b7c7d7e7f808182838485868788898a8b";
const char *ZCASH_FIXTURE_SOLUTION_HEX =
    "007c5cfce131d621aa2154ced9058d1989c722e74b8f19a50e9f8d25a2a45d04378f19a5";

std::vector<unsigned char> FromHex(const std::string &hex) {
    std::vector<unsigned char> bytes(hex.size() / 2);
    for (size_t i = 0; i < bytes.size(); i++) {
        bytes[i] = static_cast<unsigned char>(
            strtoul(hex.substr(i * 2, 2).c_str(), nullptr, 16));
    }
    return bytes;
}

std::string ToHex(const std::vector<unsigned char> &bytes) {
    std::string hex;
    hex.reserve(bytes.size() * 2);
    for (unsigned char byte : bytes) {
        char buf[3];
        snprintf(buf, sizeof(buf), "%02x", byte);
        hex += buf;
    }
    return hex;
}

// A fixed, arbitrary 140-byte header: 108 bytes of block header followed by a
// 32-byte nonce. `i % 251` keeps the bytes non-uniform and the vector easy to
// restate in another language.
std::vector<unsigned char> RoundTripHeader() {
    std::vector<unsigned char> header(140);
    for (size_t i = 0; i < header.size(); i++) {
        header[i] = static_cast<unsigned char>(i % 251);
    }
    return header;
}

bool IsValid(unsigned int n, unsigned int k, const char *personalization,
             const std::vector<unsigned char> &header,
             const std::vector<unsigned char> &soln) {
    eh_HashState state;
    EhInitialiseState(n, k, state, personalization);
    crypto_generichash_blake2b_update(&state, header.data(), header.size());
    bool valid = false;
    EhIsValidSolution(n, k, state, soln, valid);
    return valid;
}

std::vector<unsigned char> FixtureHeader(const char *nonce_hex) {
    std::vector<unsigned char> header = FromHex(FIXTURE_INPUT_HEX);
    const std::vector<unsigned char> nonce = FromHex(nonce_hex);
    header.insert(header.end(), nonce.begin(), nonce.end());
    return header;
}

// 1. The TCASH fixture must still verify under "TcashPoW".
bool KnownAnswer(unsigned int n, unsigned int k) {
    if (n != 48 || k != 5) {
        printf("known answer: skipped, fixture is (48, 5)\n");
        return true;
    }

    const std::vector<unsigned char> header = FixtureHeader(FIXTURE_NONCE_HEX);
    const std::vector<unsigned char> soln = FromHex(FIXTURE_SOLUTION_HEX);

    if (header.size() != 140 || soln.size() != equihash_solution_size(n, k)) {
        printf("known answer: FAIL, fixture is malformed (header %zu, solution "
               "%zu)\n",
               header.size(), soln.size());
        return false;
    }

    bool valid = IsValid(n, k, TCASH_POW, header, soln);
    printf("known answer: %s (Rust equihash says this fixture is valid under "
           "TcashPoW)\n",
           valid ? "pass" : "FAIL");
    return valid;
}

// 2. The personalization separates the chains, both ways.
bool CrossChain(unsigned int n, unsigned int k) {
    if (n != 48 || k != 5) {
        printf("cross chain: skipped, fixtures are (48, 5)\n");
        return true;
    }

    const std::vector<unsigned char> tcash_header =
        FixtureHeader(FIXTURE_NONCE_HEX);
    const std::vector<unsigned char> tcash_soln =
        FromHex(FIXTURE_SOLUTION_HEX);
    const std::vector<unsigned char> zcash_header =
        FixtureHeader(ZCASH_FIXTURE_NONCE_HEX);
    const std::vector<unsigned char> zcash_soln =
        FromHex(ZCASH_FIXTURE_SOLUTION_HEX);

    bool zcash_valid_on_zcash =
        IsValid(n, k, ZCASH_POW, zcash_header, zcash_soln);
    bool zcash_valid_on_tcash =
        IsValid(n, k, TCASH_POW, zcash_header, zcash_soln);
    bool tcash_valid_on_zcash =
        IsValid(n, k, ZCASH_POW, tcash_header, tcash_soln);

    bool pass =
        zcash_valid_on_zcash && !zcash_valid_on_tcash && !tcash_valid_on_zcash;
    printf("cross chain: %s (Zcash fixture: ZcashPoW %s, TcashPoW %s; TCASH "
           "fixture: ZcashPoW %s)\n",
           pass ? "pass" : "FAIL", zcash_valid_on_zcash ? "valid" : "INVALID",
           zcash_valid_on_tcash ? "VALID" : "invalid",
           tcash_valid_on_zcash ? "VALID" : "invalid");
    return pass;
}

// 3. Solving with the miner's default settings must still produce something
// that verifies under "TcashPoW", and only under "TcashPoW".
bool RoundTrip(unsigned int n, unsigned int k) {
    std::vector<unsigned char> header = RoundTripHeader();
    int found = 0;
    int verified = 0;

    cpu_generic solver;
    solver.n = n;
    solver.k = k;

    std::function<void(const std::vector<uint32_t> &, size_t,
                       const unsigned char *)>
        solutionf = [&](const std::vector<uint32_t> &, size_t len,
                        const unsigned char *compressed) {
            if (found > 0) {
                return;
            }
            found++;
            const std::vector<unsigned char> soln(compressed, compressed + len);
            bool valid = IsValid(n, k, TCASH_POW, header, soln);
            bool valid_on_zcash = IsValid(n, k, ZCASH_POW, header, soln);
            if (valid && !valid_on_zcash) {
                verified++;
            }
            printf("round trip: nonce %s solution (%zu bytes) %s -> TcashPoW "
                   "%s, ZcashPoW %s\n",
                   ToHex(std::vector<unsigned char>(header.begin() + 108,
                                                    header.end()))
                       .c_str(),
                   soln.size(), ToHex(soln).c_str(),
                   valid ? "valid" : "INVALID",
                   valid_on_zcash ? "VALID" : "invalid");
        };

    // Most nonces yield no solution, so iterate like a miner does.
    const uint32_t max_nonces = 200;
    for (uint32_t counter = 0; counter < max_nonces && found == 0; counter++) {
        memcpy(&header[108], &counter, sizeof(counter));
        try {
            cpu_generic::solve(
                reinterpret_cast<const char *>(header.data()), 108,
                reinterpret_cast<const char *>(header.data() + 108), 32,
                [&found]() { return found > 0; }, solutionf, []() {}, solver);
        } catch (const std::exception &error) {
            printf("round trip: FAIL, solver threw: %s\n", error.what());
            return false;
        }
    }

    printf("round trip: %s (%d found, %d verified)\n",
           (found > 0 && found == verified) ? "pass" : "FAIL", found, verified);
    return found > 0 && found == verified;
}

} // namespace

int main(int argc, char **argv) {
    unsigned int n = argc > 1 ? strtoul(argv[1], nullptr, 10) : 48;
    unsigned int k = argc > 2 ? strtoul(argv[2], nullptr, 10) : 5;
    printf("params: n=%u k=%u, solution size %zu bytes\n", n, k,
           equihash_solution_size(n, k));

    bool known = KnownAnswer(n, k);
    bool cross_chain = CrossChain(n, k);
    bool round_trip = RoundTrip(n, k);
    return (known && cross_chain && round_trip) ? 0 : 1;
}
