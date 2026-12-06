> **TCASH fork (tcash-nheqminer).** Every solver here uses TCASH's Equihash personalization
> `TcashPoW` instead of Zcash's `ZcashPoW`, so this miner mines **only TCASH** (CHANGES TB6).
> Benchmark mode gains `-s` (print each solution) for `tcash-verify/`, which checks solutions with
> the equihash crate TCASH's Zebra uses. Build, verification and use: `docs/tcash/mining.md` at the
> repository root. `cuda_djezo` is GPL-3.0; the rest is MIT (PINS.md). Builds with **Boost 1.83 to
> 1.92** (ported from the `io_service` API removed in Boost 1.87; CHANGES TB8). `cmake --build` now
> also builds `stratum_non_clean_jobs` and `stratum_reconnect`, so `ctest` runs all six tests.
> The stratum client reconnects with backoff (3 s doubling to 60 s) when the pool drops it or
> refuses the worker, instead of exiting (CHANGES POOL-12).
>
> **Release checklist:** publish this miner's source in a public repository (at the exact commit
> binaries are built from) **before** any GPU binary goes to testers, because a `USE_CUDA_DJEZO`
> build is GPL-3.0; name the repository, commit and SHA-256 in the release notes; run the
> `tcash-verify` checks for every shipped solver. See `docs/tcash/mining.md`.

# Build instructions:

### Dependencies:
  - Boost 1.62+

## Windows:

Windows builds made by us are available here: https://github.com/nicehash/nheqminer/releases

Download and install:
- [CUDA SDK](https://developer.nvidia.com/cuda-downloads) (if not needed remove **USE_CUDA_TROMP** and **USE_CUDA_DJEZO** from **nheqminer** Preprocessor definitions under Properties > C/C++ > Preprocessor)
- Visual Studio 2013 Community: https://www.visualstudio.com/en-us/news/releasenotes/vs2013-community-vs
- [Visual Studio Update 5](https://www.microsoft.com/en-us/download/details.aspx?id=48129) installed
- 64 bit version only

Open **nheqminer.sln** under **nheqminer/nheqminer.sln** and build. You will have to build ReleaseSSE2 cpu_tromp project first, then Release7.5 cuda_tromp project, then select Release and build all.

### Enabled solvers: 
  - USE_CPU_TROMP
  - USE_CPU_XENONCAT
  - USE_CUDA_TROMP
  - USE_CUDA_DJEZO

If you don't wan't to build with all solvlers you can go to **nheqminer Properties > C/C++ > Preprocessor > Preprocessor Definitions** and remove the solver you don't need.

## Linux
Work in progress.
Working solvers CPU_TROMP, CPU_XENONCAT, CUDA_TROMP, CUDA_DJEZO

### General instructions:
  - Install CUDA SDK v8 (make sure you have cuda libraries in **LD_LIBRARY_PATH** and cuda toolkit bins in **PATH**)
    - example on Ubuntu:
    - LD_LIBRARY_PATH="$LD_LIBRARY_PATH:/usr/local/cuda-8.0/lib64:/usr/local/cuda-8.0/lib64/stubs"
    - PATH="$PATH:/usr/local/cuda-8.0/"
    - PATH="$PATH:/usr/local/cuda-8.0/bin"

  - Use Boost 1.62+ (if it is not available from the repos you will have to download and build it yourself)
  - CMake v3.5 (if it is not available from the repos you will have to download and build it yourself)
  - Currently support only static building (CPU_XENONCAT and CPU_GENERIC are enabled by default; TCASH turned CUDA_DJEZO off by default because it is GPL-3.0, enable it with `-DUSE_CUDA_DJEZO=ON`; check **CMakeLists.txt** in **nheqminer** root folder)
  - Install **fasm** from your distribution and make sure it is in **PATH** (TCASH removed the bundled `fasm`/`FASM.EXE` binaries)
  - After that open the terminal and run the following commands:
    - `git clone https://github.com/nicehash/nheqminer.git`
    - Generating asm object file:
      - `cd nheqminer/cpu_xenoncat/asm_linux/`
      - `sh assemble.sh` (runs `fasm` from **PATH**)
    - `cd ../../../`
    - `mkdir build && cd build`
    - `cmake ../nheqminer`
    - `make -j $(nproc)`
    
# Stratum job updates

Every new `mining.notify` job ID is handed to the miner, including same-parent
updates with `clean_jobs=false`. Workers finish their current solver call before
switching to the latest job. In-flight shares keep their original job ID and time;
the pool decides whether to accept them. Clean next-parent updates use the same
handoff as before.

The routing regression uses a loopback pool, the real Stratum client and mining
worker, and a synchronized solver supplying deterministic solution bytes. It checks
non-clean updates, an older in-flight share after two updates, and a clean
next-parent update. It tests job routing, not Equihash proof validity, and needs no
CUDA, assembly objects, or live pool.

From the repository root, with the build dependencies installed:

```sh
cmake -S . -B build-stratum -DBUILD_TESTING=ON \
  -DUSE_CPU_TROMP=OFF -DUSE_CPU_XENONCAT=OFF \
  -DUSE_CUDA_TROMP=OFF -DUSE_CUDA_DJEZO=OFF
cmake --build build-stratum --target stratum_non_clean_jobs stratum_reconnect --parallel 2
ctest --test-dir build-stratum -R '^stratum_' --output-on-failure
```

# Run instructions:

Parameters: 
	-h		Print this help and quit
	-l [location]	Stratum server:port
	-u [username]	Username (bitcoinaddress)
	-a [port]	Local API port (default: 0 = do not bind)
	-d [level]	Debug print level (0 = print all, 5 = fatal only, default: 2)
	-b [hashes]	Run in benchmark mode (default: 200 iterations)

CPU settings
	-t [num_thrds]	Number of CPU threads
	-e [ext]	Force CPU ext (0 = SSE2, 1 = AVX, 2 = AVX2)

NVIDIA CUDA settings
	-ci		CUDA info
	-cd [devices]	Enable CUDA mining on spec. devices
	-cb [blocks]	Number of blocks
	-ct [tpb]	Number of threads per block
Example: -cd 0 2 -cb 12 16 -ct 64 128

If run without parameters, miner will start mining with 75% of available logical CPU cores. Use parameter -h to learn about available parameters:

Example to run benchmark on your CPU:

        nheqminer -b
        
Example to mine on your CPU with your own BTC address and worker1 on NiceHash USA server:

        nheqminer -l equihash.usa.nicehash.com:3357 -u YOUR_BTC_ADDRESS_HERE.worker1

Example to mine on your CPU with your own BTC address and worker1 on EU server, using 6 threads:

        nheqminer -l equihash.eu.nicehash.com:3357 -u YOUR_BTC_ADDRESS_HERE.worker1 -t 6

<i>Note: if you have a 4-core CPU with hyper threading enabled (total 8 threads) it is best to run with only 6 threads (experimental benchmarks shows that best results are achieved with 75% threads utilized)</i>

Example to mine on your CPU as well on your CUDA GPUs with your own BTC address and worker1 on EU server, using 6 CPU threads and 2 CUDA GPUs:

        nheqminer -l equihash.eu.nicehash.com:3357 -u YOUR_BTC_ADDRESS_HERE.worker1 -t 6 -cd 0 1
