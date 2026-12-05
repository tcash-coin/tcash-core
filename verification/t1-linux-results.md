# T1: seeder and miner checks on Linux x86-64 (2026-12-03)

Task T1 from the team's Linux test-machine task list, run at `main` = `eea7f3837` on a maintainer's Linux machine:
- AMD Ryzen 7 5700U (16 threads, AVX and AVX2), 14 GiB RAM;
- Arch Linux (Omarchy), kernel 7.2.15-1-omarchy, GCC 16.2.1, Boost 1.92.0, fasm 1.73.35, libsodium 1.0.22;
- `cargo` builds with the toolchains pinned in each crate.

No GPU on this machine, so the optional CUDA build wasn't run.

## Results

| Check | Result |
|---|---|
| `zeeder`: `cargo test --locked` | **pass**: 166 passed, 0 failed |
| `zeeder`: `cargo clippy --all-targets --all-features -- -D warnings` | **pass**: clean |
| `zeeder`: `probe_reports_a_peer_that_hangs_up` ×10 (`--release`) | **10 of 10 passed** on Linux (flaky on macOS, `baseline/README.md`) |
| `tcash-verify`: `cargo build --release --locked && cargo test --release --locked` | **pass**: 5 passed |
| `nheqminer` build on Arch (Boost 1.92) | **FAIL**: doesn't compile; see finding 1 |
| `nheqminer` build in a `debian:13` container (Boost 1.83, fasm 1.73.32, CMake 3.31.6), same CPU | **pass** |
| `ctest --output-on-failure` (Debian 13 build) | 4 passed, `stratum_non_clean_jobs` **Not Run**; see finding 2. Built explicitly, it **passes**, so 5 of 5 pass |
| `nheqminer -b 20 -s -t 1 -e 2 \| tcash-verify` (xenoncat AVX2) | **pass**: `Equihash (200, 9): 30 solutions valid under TcashPoW and invalid under ZcashPoW, 0 failed` |
| `nheqminer -b 20 -s -t 1 -e 1 \| tcash-verify` (xenoncat AVX) | **pass**: `33 solutions valid under TcashPoW and invalid under ZcashPoW, 0 failed` |
| `nheqminer -b 5 -s -t 1 -e 0 \| tcash-verify` (cpu_tromp) | **pass**: `5 solutions valid under TcashPoW and invalid under ZcashPoW, 0 failed` |

The three solver runs used the Debian 13 build. Only nheqminer's stdout was piped into `tcash-verify`, exactly as in
the task; stderr went to separate logs.

## Findings

1. **nheqminer doesn't build with Boost ≥ 1.87.** Boost 1.87 removed the deprecated `boost::asio::io_service` and
   `boost::asio::ip::address_v4::from_string`, and no compatibility flag restores them. Any system with Boost ≥ 1.87
   hits this (verified on Arch, Boost 1.92). Debian 13 (Boost 1.83, verified) builds fine, as should Debian 12 and
   Ubuntu 24.04, which ship older Boost. 30 compile errors, the first ones:
   ```
   nheqminer/api.hpp:5:38: error: 'io_service' is not a member of 'boost::asio'; did you mean 'use_service'?
   nheqminer/api.cpp:28:74: error: 'from_string' is not a member of 'boost::asio::ip::address_v4'
   nheqminer/libstratum/StratumClient.h:100:52: error: 'io_service' is not a member of 'boost::asio'
   ```
   The fix is mechanical: `io_service` → `io_context`, `address_v4::from_string` → `make_address_v4`, plus the
   `io_service::work` / `post` call sites. Until then, document "Boost < 1.87" in `infra/nheqminer/README.md` or
   build release binaries on Debian/Ubuntu. Not fixed here (no code changes from the test machine).
2. **`ctest` can't run `stratum_non_clean_jobs` after the documented build.** `infra/nheqminer/CMakeLists.txt:218`
   declares it `add_executable(stratum_non_clean_jobs EXCLUDE_FROM_ALL …)`, but `add_test` registers it. So
   `cmake --build … && ctest` reports it as `Not Run` ("Could not find executable"), and `ctest` exits 8. Building it
   explicitly (`cmake --build <dir> --target stratum_non_clean_jobs`) and rerunning gives `100% tests passed`. Either
   drop `EXCLUDE_FROM_ALL`, or add `--target all stratum_non_clean_jobs` to the documented build command.

## Deviations from the task's commands

- `cmake --build … --parallel 6` instead of `$(nproc)` (16), to stay within this machine's memory.
- nheqminer was built and run in `debian:13` (finding 1). The Arch attempt's full log is kept as
  `nheq-build-arch-boost192.log`.
- The CUDA build was skipped (no GPU).

Raw logs were kept on the test machine (not committed).
