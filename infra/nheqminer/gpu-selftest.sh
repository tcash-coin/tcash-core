#!/usr/bin/env bash
# GPU self-test for tcash-nheqminer built with cuda_djezo (CHANGES GPU1). Run it on a Linux machine
# with an NVIDIA GPU, its driver and the CUDA runtime 12.x (libcudart.so.12).
#
# Usage: gpu-selftest.sh [<nonces>] [<device>...]                      (in the GPU package)
#        infra/nheqminer/gpu-selftest.sh <miner> <tcash-verify> [<nonces>] [<device>...]
#   miner:         tcash-nheqminer-cuda (from the GPU package) or a local USE_CUDA_DJEZO build.
#                  Default: tcash-nheqminer-cuda next to this script.
#   tcash-verify:  infra/nheqminer/tcash-verify/target/release/tcash-verify
#                  (cd infra/nheqminer/tcash-verify && cargo build --release --locked).
#                  Default: tcash-verify next to this script (the GPU package ships both).
#   nonces:        benchmark iterations per GPU (default 100).
#   device:        CUDA device indexes (default: every device the miner lists).
#
# For each GPU, and then for all GPUs at once when there are several, it runs the miner's
# benchmark with -s and pipes every solution into tcash-verify, which checks it with the equihash
# crate TCASH's Zebra uses: each must be valid under TcashPoW and invalid under ZcashPoW. It also
# checks the number of solutions: Equihash (200, 9) has about 1.9 per nonce, and a solver whose
# warps lose synchronization (the Volta-and-newer bug class this port fixes) finds fewer or
# invalid ones. Exit 0 only if every run passes. No network, pool or node is needed.
set -euo pipefail

usage() { sed -n '2,/^set /p' "$0" | grep '^#' | sed 's/^# \{0,1\}//'; exit 2; }
case "${1:-}" in
  -h | --help) usage ;;
  '' | *[!0-9]*) ;;
  *) set -- "" "" "$@" ;; # only numbers: the package's own miner and tcash-verify
esac
if [ $# -eq 0 ]; then set -- "" ""; fi
[ $# -ge 2 ] || usage
HERE=$(cd "$(dirname "$0")" && pwd)
MINER=${1:-$HERE/tcash-nheqminer-cuda}
VERIFY=${2:-$HERE/tcash-verify}
NONCES=${3:-100}
shift 2
[ $# -gt 0 ] && shift
# Fewer solutions per nonce than this fails the run (expected about 1.9; 100 nonces give a
# standard deviation of about 0.14).
MIN_PER_NONCE=${MIN_PER_NONCE:-1.5}

[ -x "$MINER" ] || { echo "not an executable: $MINER" >&2; exit 2; }
[ -x "$VERIFY" ] || { echo "not an executable: $VERIFY" >&2; exit 2; }
case "$NONCES" in ''|*[!0-9]*) echo "nonces must be a number, got: $NONCES" >&2; exit 2 ;; esac

echo "== driver"
nvidia-smi --query-gpu=index,name,driver_version,compute_cap --format=csv,noheader || true
nvidia-smi | sed -n 's/.*\(CUDA Version: [0-9.]*\).*/\1/p' || true
echo "== CUDA runtime the miner loads"
ldd "$MINER" | grep -E 'libcudart|libcuda\.' || true
if ldd "$MINER" | grep -q 'libcudart.so.12 => not found'; then
  echo "FAIL: libcudart.so.12 not found: install the CUDA runtime 12.6 or newer (release/README-cuda.txt)" >&2
  exit 1
fi

echo "== devices"
INFO=$("$MINER" -ci 2>&1) || true
echo "$INFO" | grep -E 'CUDA devices|SM version' || { echo "$INFO" >&2; echo "FAIL: the miner lists no CUDA device" >&2; exit 1; }
if [ $# -gt 0 ]; then
  DEVICES=("$@")
else
  COUNT=$(echo "$INFO" | sed -n 's/.*Number of CUDA devices found: \([0-9]*\).*/\1/p')
  [ -n "$COUNT" ] && [ "$COUNT" -gt 0 ] || { echo "FAIL: no CUDA device" >&2; exit 1; }
  DEVICES=()
  for ((i = 0; i < COUNT; i++)); do DEVICES+=("$i"); done
fi

FAILED=0
run() { # run <label> <device...>
  local label=$1
  shift
  local log
  log=$(mktemp)
  echo
  echo "== $label: $NONCES nonces"
  local start end status=0
  start=$(date +%s)
  "$MINER" -b "$NONCES" -s -t 0 -cd "$@" 2>&1 | "$VERIFY" 2>"$log" | tee "$log.out" || status=$?
  end=$(date +%s)
  grep -E 'Speed|Total|error|CUDA' "$log" || true
  grep 'tcash-verify: FAIL' "$log" | head -5 || true
  local found
  found=$(sed -n 's/.*: \([0-9]*\) solutions valid under TcashPoW.*/\1/p' "$log.out")
  rm -f "$log" "$log.out"
  if [ "$status" -ne 0 ] || [ -z "$found" ]; then
    echo "FAIL: $label: tcash-verify exit $status" >&2
    FAILED=1
    return
  fi
  local per
  per=$(awk -v f="$found" -v n="$NONCES" 'BEGIN { printf "%.2f", f / n }')
  echo "$label: $found solutions for $NONCES nonces ($per per nonce) in $((end - start)) s"
  if awk -v p="$per" -v m="$MIN_PER_NONCE" 'BEGIN { exit !(p < m) }'; then
    echo "FAIL: $label: $per solutions per nonce, expected at least $MIN_PER_NONCE" >&2
    FAILED=1
  fi
}

for d in "${DEVICES[@]}"; do
  run "GPU $d" "$d"
done
if [ "${#DEVICES[@]}" -gt 1 ]; then
  run "all GPUs (${DEVICES[*]})" "${DEVICES[@]}"
fi

echo
if [ "$FAILED" -eq 0 ]; then
  echo "PASS: every solution valid under TcashPoW and invalid under ZcashPoW, enough solutions per nonce"
else
  echo "FAIL: see above" >&2
  exit 1
fi
