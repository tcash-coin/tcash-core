# T5 and T6 results (2026-12-03)

Tasks from the team's Linux test-machine task list, run on a maintainer's Linux machine (AMD Ryzen 7
5700U, 16 threads with AVX and AVX2, 14 GiB RAM, Arch Linux / Omarchy, kernel 7.2.15-1-omarchy).

## T5: the nheqminer Boost fix (`91d0b0ed6`, branch `change/TB8-nheqminer-boost`)

The task's commands were run exactly as written on both systems, from the same checkout, in separate build
directories. Only nheqminer's stdout is piped into `tcash-verify`.

| Step | Arch: Boost 1.92.0, GCC 16.2.1, CMake 4.4.4 | Debian 13 (`debian:13` container): Boost 1.83.0, GCC 14.2.0, CMake 3.31.6 |
|---|---|---|
| fasm (AVX, AVX2 objects) | ok | ok |
| `cmake` configure | ok | ok |
| `cmake --build --parallel 6` | **ok**, 0 compiler warnings | **ok** |
| `ctest --output-on-failure` | **5/5 passed**, including `stratum_non_clean_jobs` | **5/5 passed** |
| `tcash-verify` build | ok | (the Arch-built binary verified both) |
| `-b 20 -s -t 1 -e 2` (xenoncat AVX2) | **32 valid under TcashPoW, invalid under ZcashPoW, 0 failed** | **41 valid, 0 failed** |
| `-b 20 -s -t 1 -e 1` (xenoncat AVX) | **28 valid, 0 failed** | **54 valid, 0 failed** |
| `-b 5 -s -t 1 -e 0` (cpu_tromp) | **2 valid, 0 failed** | **13 valid, 0 failed** |

The solution counts differ between runs because each benchmark run uses its own random nonces. Every solution was
checked, and none failed.

Both T1 findings are fixed:
- nheqminer now builds with Boost ≥ 1.87; T1 failed with 30 errors on Boost 1.92.
- `ctest` runs all 5 tests straight after the documented build; T1 reported `stratum_non_clean_jobs` as `Not Run`.

Minor, not a failure: with Boost 1.92 the build prints Boost's own informational `#pragma message` notes about
deprecated headers. One comes from `boost/bind.hpp` (global `_1`, `_2` placeholders); others come via
`boost/smart_ptr/detail/deprecated_macros.hpp`. They aren't warnings today. A future Boost release may remove
those headers, so switching to `<boost/bind/bind.hpp>` with `using namespace boost::placeholders` (or lambdas) would
avoid the next break.

T6 (a setting of the project's web hosting) is recorded in the team's operations documentation.
