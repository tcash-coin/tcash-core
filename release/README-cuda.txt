tcash-nheqminer-cuda: TCASH pool miner for NVIDIA GPUs (Linux x86-64)
=====================================================================

TCASH is a privacy chain forked from Zcash. This is a TESTNET release: Testnet coins have no value.

This package is separate from the main TCASH release because it is licensed differently:
tcash-nheqminer-cuda includes the CUDA solver cuda_djezo, which is licensed under the GNU General
Public License version 3 (COPYING), so this program as a whole is GPL-3.0. The rest of nheqminer
is MIT-licensed (licenses/nheqminer-LICENSE-MIT). You may copy, change and share it under the GPL.

Source code: the complete source of this exact build is the TCASH repository at the commit in
BUILD-INFO.txt (directory infra/nheqminer; build script release/build-cuda-in-container.sh).
The release notes name the public repository. If you received this binary without access to that
source, you may ask the TCASH project for it.

Files
-----
tcash-nheqminer-cuda   stratum pool miner: NVIDIA GPUs (CUDA, cuda_djezo) and CPU solvers
gpu-selftest.sh        checks that this miner finds valid TCASH solutions on your GPUs
tcash-verify           checks Equihash solutions with TCASH's rules (used by gpu-selftest.sh;
                       MIT or Apache-2.0)
COPYING                the GNU General Public License, version 3
licenses/              the MIT licence of the rest of nheqminer; tcash-verify's licences
BUILD-INFO.txt         commit, CUDA version and GPU architectures of this build

Needs: Linux x86-64 with glibc 2.36 or newer, and
- an NVIDIA GPU with compute capability 5.0 or newer: Maxwell (GeForce GTX 9xx) and every later
  generation: Pascal (GTX 10xx, Tesla P-series), Volta (Tesla V100, Titan V), Turing (RTX 20xx,
  GTX 16xx, T4), Ampere (RTX 30xx, A100, A10, A40), Ada (RTX 40xx, L4, L40S), Hopper (H100). GPU code
  is built for all of these; newer GPUs (Blackwell, RTX 50xx) run its PTX, which the driver compiles
  on first start (that can take a minute; the driver caches it);
- an NVIDIA driver that supports CUDA 12.0 or newer (Linux driver 525.60.13 or newer; nvidia-smi
  shows "CUDA Version: 12.x" or later);
- the NVIDIA CUDA runtime library libcudart.so.12, version 12.6 or newer (CUDA 12.x). It is NOT
  included in this package and NOT part of the NVIDIA driver: install it from NVIDIA, e.g. on
  Debian/Ubuntu from NVIDIA's CUDA repository
      sudo apt install cuda-cudart-12-6      (or any newer cuda-cudart-12-*)
  or with the CUDA Toolkit 12.x, or your distribution's libcudart12 package if it is 12.6 or
  newer (this build uses CUDA 12.6; an older 12.x runtime is untested). The miner finds it through
  LD_LIBRARY_PATH, /usr/local/cuda/lib64, /usr/local/cuda-12/lib64 or the system's library cache
  (ldconfig).
  Check: `ldd ./tcash-nheqminer-cuda | grep cudart` must not say "not found"; `tcash doctor`
  checks it too.

Use it through the tcash command (it installs and runs this miner):

    tcash install --gpu
    tcash mine start --pool stratum+tcp://<pool-host>:<port> --gpu

Without tcash
-------------
Unpack the archive anywhere and run the programs from that directory.

1. Check the driver and the CUDA runtime:

       nvidia-smi                                  # your GPUs, driver, "CUDA Version: 12.x"
       ldd ./tcash-nheqminer-cuda | grep cudart    # must not say "not found"
       ./tcash-nheqminer-cuda -ci                  # the GPUs the miner sees (#0, #1, ...)

2. Self-test (no network, no pool; a few minutes):

       ./gpu-selftest.sh              # every GPU, 100 nonces each
       ./gpu-selftest.sh 300 0        # GPU 0 only, 300 nonces

   It runs the miner's benchmark on each GPU (and on all of them together) and checks every
   solution with tcash-verify: each must be valid under TCASH's personalization (TcashPoW) and
   invalid under Zcash's (ZcashPoW), and there must be about 1.9 solutions per nonce (at least
   1.5). It ends with PASS (exit 0) or FAIL and the reason. A FAIL means: don't mine with this
   GPU; report it with the output.

3. Mine at a TCASH pool:

       ./tcash-nheqminer-cuda -l <pool-host>:<port> -u <TCASH address>.<worker> -t 0 -cd 0
       ./tcash-nheqminer-cuda -l <pool-host>:<port> -u <TCASH address>.<worker> -t 0 -cd 0 1   # GPUs 0 and 1

   -cd selects the GPUs, -t 0 uses no CPU threads (-t N adds N CPU solver threads). Always pass
   -l and -u. It mines only TCASH (personalization TcashPoW), at a TCASH pool. The pool shows your
   accepted shares; the miner prints its speed (Sol/s).

It includes Boost (Boost Software License 1.0), libsodium (ISC licence) and the GNU C++ runtime
(GPL-3.0 with the GCC Runtime Library Exception). It does not include any NVIDIA software: the
NVIDIA driver (libcuda.so.1) and the CUDA runtime (libcudart.so.12) are loaded from your system at
run time, under NVIDIA's own licences.
