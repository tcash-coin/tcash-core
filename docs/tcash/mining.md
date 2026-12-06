# Mining TCASH with Zebra's internal miner

Zebra's internal miner is a reference CPU miner for TCASH testing. It runs Equihash (200,9) with
the TCASH personalization (`TcashPoW`), so its blocks are valid only on TCASH networks
(PLAN D3, CHANGES Z4). It uses one CPU thread by default (`mining.internal_miner_threads`, below)
and about 144 MB of RAM per thread. It is not built for production hash rates: use it to bootstrap
and test a TCASH Testnet, not to compete on TCASH Mainnet.

Existing Zcash mining software (ASIC firmware, GPU miners, pools) uses `ZcashPoW` and can't mine
TCASH as-is.

## Build

The miner is behind the `internal-miner` cargo feature. Build in release mode: the Equihash
solver is very slow in debug builds.

```sh
cd zebra
cargo build --release --locked -p zebrad --features internal-miner
```

## Configure

Minimal `zebrad.toml` for a TCASH Testnet node that mines:

```toml
[network]
network = "TcashTestnet"
# The TCASH Testnet DNS seeder is the preferred peer source (zebrad's default on TCASH Testnet,
# CHANGES TB9); peers.testnet.tcash.one is a fallback if the seeder can't be reached.
# A node with no peers doesn't mine: it waits for peers (below, "Mining with no peers").
initial_testnet_peers = ["testnet.seeder.tcash.one:18533", "peers.testnet.tcash.one:18533"]

[mining]
# Required. A TCASH Testnet address: recommended a post-quantum `tcpqtest1…` address (from
# tools/tcash-keygen), or a `tcutest1…` unified address to mine privately into Ironwood.
# Legacy `Tm…` transparent addresses still work. Zcash addresses are refused.
miner_address = "tcpqtest1…"
internal_miner = true

# Optional: only if you also want to call getblocktemplate/getblock over RPC.
[rpc]
listen_addr = "127.0.0.1:18532"
```

| Key | Value | Notes |
|---|---|---|
| `network.network` | `"TcashTestnet"` | Also `"TcashRegtest"` (PoW checks are off there; `generate` is simpler) |
| `mining.internal_miner` | `true` | Ignored unless zebrad was built with `--features internal-miner` |
| `mining.internal_miner_threads` | `1` (default) | Equihash solver threads, one CPU core and about 144 MB of RAM each; capped at the number of cores. Every thread stops as soon as the best tip changes or another thread's block is accepted, so threads never fork the miner's own chain (CHANGES TB19) |
| `mining.miner_address` | a TCASH address for the same network | `tcpqtest1…` recommended (below). Without a valid one the miner waits and logs `miner parameters are required` every 20 s. A unified address needs an Ironwood or transparent receiver (Z8) |
| `mining.extra_coinbase_data` | optional string | Appended to the coinbase input after Zebra's marker |
| `mining.tcash_testnet_solo_bootstrap` | `false` (default) | Only for a node that bootstraps a fresh network: mine with no peers (below). Never set it on an ordinary miner |

### Miner address

**Recommended: a post-quantum `tcpq` address** (PLAN P39). Create it offline, on your own machine, with
[`tools/tcash-keygen`](../../tools/tcash-keygen/README.md):

```sh
tcash-keygen new --network testnet --seed-file ~/tcash-testnet-miner.seed
```

and put the printed line in `zebrad.toml`:

```toml
[mining]
miner_address = "tcpqtest1…"
```

zebrad pays each block's reward as a post-quantum (PQ3, SLH-DSA) coinbase output to that address (CHANGES PQ-F2).
The miner only needs the address; keep the seed off the server.

- **A `tcpq` address is transparent:** the amounts it receives and spends are public on the chain, like a
  Bitcoin address. What is post-quantum is its signature scheme (SLH-DSA), not its privacy.
- **The private option is an Ironwood unified address** (`tcutest1…`, also printed by `tcash-keygen`, with an
  Ironwood and a PQ3 receiver): zebrad pays its Ironwood receiver, so the coinbase goes straight into Ironwood
  and amounts are hidden.
- **Mined coins must be shielded before any other use** (PLAN P6): a transparent coinbase, `tcpq` or legacy, can
  only be spent into Ironwood. Each `tcpq` spend costs about 21,200 zat (0.000212 TCSH) in fees (PLAN P26).
- **Spending:** restore the mnemonic in `tcash-wallet` and shield the coins into Ironwood (see "Spending coins mined
  to a `tcpq` address" below). `tcash-keygen` can't spend.
- Legacy transparent `Tm…` addresses (`tcash-keygen --legacy-transparent`) still work as miner addresses.

**Use a different key on every network.** Never mine TCASH Mainnet and Testnet (or Regtest) to the same key, and in
particular to the same post-quantum (`tcpq…`/PQ3) key: a coinbase that pays only a PQ3 output can have the same
transaction ID on two networks, so a spend of it could be replayed on the other one (PQ3 audit FB-03). Wallets that
derive keys from a seed (`tcash-wallet`, `tcash-keygen`) already use different keys per network.

### Spending coins mined to a `tcpq` address

Coinbase mined to a post-quantum `tcpq…` address is spendable with `tcash-wallet` (PLAN P36). Restore the seed in
the wallet (the seed whose account 0, index 0 key gives the miner address; `tcash-keygen` and the wallet derive the
same key, PLAN-PQ3-SPEC §9) with a birthday before the first mined block (the wallet watches the account's first 20 PQ3 addresses from the
birthday, so the coinbase is found), then call the wallet's JSON-RPC methods (shown in the `tcash-wallet rpc` form of a
build with the `rpc-cli` feature; any JSON-RPC client works):

```sh
tcash-wallet rpc z_getnewpq3address '"<account uuid>"'   # index 0 first: the miner address; repeat for more
tcash-wallet rpc z_listunspent                           # mined outputs, pool "pq3", with blockstomaturity
tcash-wallet rpc z_shieldcoinbase '"tcpqtest1…"' '"<unified address>"'
```

- A coinbase output matures after 100 blocks. `z_shieldcoinbase` shields mature PQ3 coinbase from that address
  into the unified address's Ironwood receiver; add a `limit` to shield in batches (each PQ3 input is
  about 7.9 kB, at most 200 per transaction).
- Mined coins can only be spent into Ironwood (PLAN P6): `z_shieldcoinbase` is the only way to spend them, and a
  transparent or `tcpq` destination is refused. The fee is 400 zat per logical action, 53 per PQ3 input: shielding
  one output costs 22,000 zat.
- Once shielded, the coins are ordinary Ironwood funds. Coins later *paid* to a `tcpq` address (not coinbase) can
  be spent with `z_sendmany` from that address. See the wallet book's "Post-quantum transparent funds" page.

## Run

```sh
./target/release/zebrad -c zebrad.toml start
```

Look for `successfully mined a new block` in the log. At TCASH Testnet's PoW limit (2^251−1),
a block takes a few seconds to a minute on one core; difficulty then adjusts towards the 25 s
target spacing.

## Mining with no peers (TCASH Testnet only)

Zebra normally refuses to build block templates until its syncer says it is close to the network
chain tip, and a node with no peers never gets there. **A miner with no peers therefore waits and
mines nothing**: the log says `the internal miner waits for peers` at startup. That is the
default, and it is what you want: a node that can't reach the network (a firewall blocking
outbound port 18533, the seeder down, the relays full) would otherwise mine a private chain from
genesis, show coins that don't exist on the real chain, and after 1,000 blocks never be able to
rejoin it (PLAN P61 (2)). If your miner isn't mining, check its peers (`tcash doctor`).

**Bootstrap nodes only.** To start a fresh TCASH Testnet from the embedded genesis block, the
project's bootstrap miner sets the opt-in:

```toml
[mining]
internal_miner = true
tcash_testnet_solo_bootstrap = true
```

With it, when zebrad is built with `internal-miner` and `mining.internal_miner = true`, a TCASH
Testnet node with **no recently live peers** treats its own tip as the chain tip: the mempool
activates and the miner extends the local chain. The log says `TCASH Testnet solo mining` at
startup. As soon as the node has a peer, the normal sync rule applies again, so mining pauses
until the node has synced with its peers. A bootstrap node with an old database mines its own
fork until it meets peers; the longer chain wins when they connect. The setting is ignored on
every other network. zebrad refuses unknown config keys, so a zebrad older than this change
(CHANGES T10a) won't start with it.

Solo mining is never enabled on TCASH Mainnet or on Zcash networks: there, mining needs at least
one synced peer, as in upstream Zebra.

## External miners

`getblocktemplate` and `submitblock` work as in Zcash, with these TCASH differences:

- Equihash personalization `"TcashPoW"` ‖ n ‖ k (n = 200, k = 9) instead of `"ZcashPoW"`.
- Coinbase transactions carry TCASH's NU7 consensus branch ID `0x7B5AA02F` (Z12).
- On TCASH Testnet, the no-peers exception above applies only when the internal miner is enabled.

## tcash-nheqminer (CPU and NVIDIA GPU miner)

`infra/nheqminer` is the Zcash Foundation's nheqminer (`zebra-mining` branch, imported squashed and
without its Windows-only `3rdparty/`; PINS.md) with every solver switched to TCASH's personalization
(CHANGES TB6):

| Solver | Hardware | Where the personalization lives | Built by default |
|---|---|---|---|
| `cpu_xenoncat` | x86-64 with AVX or AVX2 (fasm assembly) | `cpu_xenoncat/asm*/data_blake2b.asm`: BLAKE2b state word 6 = IV[6] xor `0x576f506873616354` (`TcashPoW` as a little-endian u64) | yes |
| `cpu_generic` | any CPU (C++, libsodium); used only for (n, k) other than (200, 9) | `cpu_generic/cpu_generic.hpp` (`"TcashPoW"`) | yes |
| `cpu_tromp` | x86-64 with SSE2 | `cpu_tromp/equi.h` (`"TcashPoW01230123"`) | no (`-DUSE_CPU_TROMP=ON`) |
| `cuda_djezo` | NVIDIA (CUDA toolkit) | `cuda_djezo/equi_miner.cu` | no (`-DUSE_CUDA_DJEZO=ON`; GPL-3.0) |
| `cuda_tromp` | NVIDIA | shares `cpu_tromp/equi.h` | no |

It mines **only** TCASH: its solutions are invalid on Zcash, and a stock Zcash miner's are invalid
on TCASH. Stratum has no personalization field, so a pool must also use `TcashPoW`. nheqminer
speaks stratum only: it needs a TCASH pool ([pool.md](pool.md): s-nomp with
`personalization: "TcashPoW"`), not zebrad's RPC directly. A connected miner whose every share is rejected is the symptom
of a personalization mismatch.

**Licences:** MIT, except `cuda_djezo` (GPL-3.0). A binary built with `USE_CUDA_DJEZO` is
GPL-3.0 as a whole: whoever receives it must be able to get its source.

**Release checklist (owner's decision, 2026-12-03)** before any miner binary goes to testers:

1. **Publish the miner's source in a public repository first** (all of `infra/nheqminer` at the
   exact commit the binaries are built from, with `LICENSE_MIT`, `cuda_djezo/LICENSE` and the
   build instructions). This is required before any GPU (CUDA djezo) binary is distributed, and
   recommended for CPU-only binaries too.
2. Name that public repository and commit in the release notes next to each binary, with its
   SHA-256.
3. Run the `tcash-verify` checks below on the build machine for every solver shipped.

### Build (Linux x86-64; Debian 12/13, Ubuntu 22.04+, Arch)

nheqminer supports **Boost 1.83 to 1.92** (Debian 13 ships 1.83, Arch and Homebrew 1.92; CHANGES
TB8 ported it from the `io_service` API that Boost 1.87 removed; Debian 12's 1.74 is what the
release build uses, with Boost, libsodium (`-DSODIUM_LIBRARY=<path of libsodium.a>`) and the C++
runtime linked statically: `release/build-in-container.sh`, CHANGES REL1a). It needs x86-64:
the base binary uses SSE2 BLAKE2b, and xenoncat and tromp are x86-only. It does not build on macOS
arm64 (only `cpu_generic` and its test do, see below). The xenoncat objects are referenced as `../nheqminer/cpu_xenoncat/...` from the
build directory, so build in a sibling directory of a source directory named `nheqminer`, as the
upstream Dockerfile does:

```bash
sudo apt-get install -y build-essential cmake fasm libsodium-dev libboost-system-dev \
  libboost-log-dev libboost-date-time-dev libboost-filesystem-dev libboost-thread-dev
cd tcash/infra
(cd nheqminer/cpu_xenoncat/asm_linux && fasm -m 1280000 equihash_avx1.asm && fasm -m 1280000 equihash_avx2.asm)

# CPU only (xenoncat + generic), with the tests:
cmake -S nheqminer -B nheqminer-build -DUSE_CPU_TROMP=ON -DUSE_CUDA_DJEZO=OFF -DUSE_CUDA_TROMP=OFF -DBUILD_TESTING=ON
cmake --build nheqminer-build --parallel "$(nproc)"
(cd nheqminer-build && ctest --output-on-failure)   # 6 tests: cpu_generic_48_5, cpu_generic_200_9,
                                                    # stratum_non_clean_jobs, stratum_reconnect
                                                    # and two refusal tests

# NVIDIA (cuda_djezo, GPL-3.0): CMake 3.18+ and the CUDA toolkit 12.x (nvcc; CUDA 12 is the last
# series that builds for Maxwell and Pascal). By default it builds GPU code for sm_50 to sm_90 and
# PTX for newer GPUs, and links the CUDA runtime dynamically (libcudart.so.12, CHANGES GPU1);
# -DCMAKE_CUDA_ARCHITECTURES=86 (your GPU's compute capability without the dot) builds faster.
cmake -S nheqminer -B nheqminer-cuda -DUSE_CUDA_DJEZO=ON -DUSE_CUDA_TROMP=OFF
cmake --build nheqminer-cuda --parallel "$(nproc)"
# cuda_tromp still uses CMake's old FindCUDA module: build it in its own directory
# (-DUSE_CUDA_DJEZO=OFF -DUSE_CUDA_TROMP=ON), not together with cuda_djezo.
```

`USE_CPU_TROMP=ON` above builds the tromp solver too, so it can be checked: for (200, 9) nheqminer
uses xenoncat when the CPU has AVX (or `-e 1`/`-e 2`) and tromp otherwise (`-e 0`). `cpu_generic`
is checked at (200, 9) by `ctest` (`cpu_generic_200_9`).

### Check that it mines TCASH (required on each machine type before use)

`-b <iterations> -s` runs the benchmark and prints every solution; `tcash-verify` (a small Rust
tool in `infra/nheqminer/tcash-verify`, using this repository's `equihash` crate with Zebra's
features) accepts the run only if solutions were found and **every** one is valid under `TcashPoW`
and invalid under `ZcashPoW`:

```bash
(cd nheqminer/tcash-verify && cargo build --release --locked && cargo test --release --locked)
V=nheqminer/tcash-verify/target/release/tcash-verify
nheqminer-build/nheqminer -b 20 -s -t 1 -e 2 | $V   # xenoncat AVX2
nheqminer-build/nheqminer -b 20 -s -t 1 -e 1 | $V   # xenoncat AVX
nheqminer-build/nheqminer -b 5 -s -t 1 -e 0 | $V    # without AVX: cpu_tromp (needs -DUSE_CPU_TROMP=ON)
nheqminer-cuda/nheqminer -b 20 -s -t 0 -cd 0 -cv 0 | $V   # CUDA djezo, GPU 0
```

Each run prints `tcash-verify: Equihash (200, 9): N solutions valid under TcashPoW and invalid
under ZcashPoW, 0 failed` and exits 0. A stock (Zcash) nheqminer fails it. The final check is a
TCASH pool accepting shares and zebrad accepting the blocks: run the pool's end-to-end test with
nheqminer as its third argument ([pool.md](pool.md#6-check-it-works)).

### Check the GPU miner on an NVIDIA GPU

Needs Linux x86-64, an NVIDIA GPU (compute capability 5.0 or newer), its driver (CUDA 12.0 or
newer) and the CUDA runtime 12.6 or newer (`libcudart.so.12`; release/README-cuda.txt). With the
GPU package (`release/build-cuda.sh`) or a local `nheqminer-cuda` build:

```bash
infra/nheqminer/gpu-selftest.sh <path of tcash-nheqminer-cuda> $V        # every GPU, 100 nonces each
infra/nheqminer/gpu-selftest.sh <path of tcash-nheqminer-cuda> $V 300 0  # GPU 0 only, 300 nonces
```

The GPU package ships the script and `tcash-verify` (GPU1-7): in its unpacked directory,
`./gpu-selftest.sh` (or `./gpu-selftest.sh 300 0`) does the same without the source tree
(release/README-cuda.txt, "Without tcash").

For each GPU (and all at once when there are several) it pipes the benchmark's solutions into
`tcash-verify` and requires every one valid under `TcashPoW` and invalid under `ZcashPoW`, and at
least 1.5 solutions per nonce on average (Equihash (200, 9) has about 1.9; a solver whose warps
lose synchronization finds fewer or invalid ones). It prints `PASS` and exits 0, or `FAIL` with
the reason. With the CUDA toolkit installed, NVIDIA's `compute-sanitizer --tool synccheck` and
`--tool racecheck` on a one-nonce benchmark (`-b 1 -t 0 -cd 0`) check the kernels' warp
synchronization and shared-memory accesses directly. The pool end-to-end test mines with a GPU
too: `NHEQ_ARGS="-t 0 -cd 0" infra/s-nomp/tcash/e2e-regtest.sh <zebrad> <tcash-testminer> <GPU miner>`.

### With the `tcash` CLI

`tcash` installs and runs the pool miners for you (cli/AGENTS.md, cli/SCHEMA.md):

```bash
tcash install                       # the release includes tcash-nheqminer (CPU solvers)
tcash mine start --pool stratum+tcp://<pool-host>:<port> --cpu <threads> [--worker <name>]
tcash install --gpu                 # NVIDIA: the separate GPL package tcash-nheqminer-cuda
tcash mine start --pool stratum+tcp://<pool-host>:<port> --gpu
tcash mine status                   # hash rate (Sol/s) and accepted/rejected shares
tcash mine stop
```

It mines to the wallet's Ironwood address by default (`--to-pq3` or `--to ADDRESS` otherwise), runs
the miner in the background with its log in `~/.tcash/logs/`, and `tcash doctor` checks the miner
and, for `--gpu`, the NVIDIA driver (`nvidia-smi`; CUDA 12.0 or newer). The GPU package's solver,
`cuda_djezo`, runs on GPUs with compute capability 5.0 or newer (Maxwell to Hopper natively,
newer ones from PTX; ported to Volta and newer by CHANGES GPU1). It loads the **CUDA runtime
12.6 or newer** (`libcudart.so.12`) from your CUDA installation: it isn't in the package
(release/README-cuda.txt says how to install it). `tcash` reads each GPU's compute capability from
`nvidia-smi` and mines only on those it supports (older GPUs are named by `doctor`); `doctor` also
checks that the miner can load the CUDA runtime, and `mine start --gpu` refuses if it can't. On macOS,
Windows and ARM Linux the miners aren't built: `tcash` says so and gives the alternatives (solo
mining, or the CPU miner in Docker: `docker build -t tcash-nheqminer infra/nheqminer`).

### Run

```bash
./nheqminer -l <pool-host>:<port> -u <TCASH address>.<worker> -t <threads>   # CPU
./nheqminer -l <pool-host>:<port> -u <TCASH address>.<worker> -t 0 -cd 0 1   # GPUs 0 and 1 only
```

Always pass `-l` and `-u`: without them, upstream's defaults point at a NiceHash Zcash pool and a
NiceHash address.

### Closed-source GPU miners (untested)

Both accept a personalization flag, but **neither has been tried with TCASH**. Whether they mine
(200, 9) with a non-Zcash personalization is unknown; check accepted shares at a TCASH pool, not just
the connection. Both charge a developer fee and are closed source.

| Miner | Flags for TCASH | Notes |
|---|---|---|
| lolMiner (AMD, NVIDIA) | `--algo EQUI200_9 --pers TcashPoW --pool <host>:<port> --user <TCASH address>.<worker>` | Its README documents `--pers` ("required when using `--algo` for Equihash") but its supported-algorithm table lists only Equihash 144/5, 192/7 and 210/9; a 2026 Zcash guide uses `--algo EQUI200_9`. Never use `--coin ZEC` or `--pers auto` (both pick `ZcashPoW`) |
| miniZ (NVIDIA) | `--par=200,9 --pers=TcashPoW --url=<TCASH address>.<worker>@<host>:<port>` | `--pers` is an 8-character personalization; an older changelog says its 200,9 solver was removed, while current guides use `--par=200,9` |
