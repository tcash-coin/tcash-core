#!/usr/bin/env bash
# Builds the GPU miner package inside release/Dockerfile.build-cuda. Run it through
# release/build-cuda.sh.
#
# Input:  the source tree at /build/tcash; TCASH_VERSION, TCASH_COMMIT, SOURCE_DATE_EPOCH.
# Output: /out/tcash-nheqminer-cuda-<version>-linux-x86_64.tar.gz, /out/SHA256SUMS,
#         /out/BINARIES.sha256.
#
# The package is GPL-3.0 as a whole (cuda_djezo is GPL-3.0; docs/tcash/mining.md, "Licences"):
# it carries the GPL text and says where its exact source is. It contains the miner and its GPU
# self-test (gpu-selftest.sh, tcash-verify).
set -euo pipefail

: "${TCASH_VERSION:?}" "${TCASH_COMMIT:?}" "${SOURCE_DATE_EPOCH:?}"
SRC=/build/tcash
OUT=/out
export LC_ALL=C.UTF-8 TZ=UTC SOURCE_DATE_EPOCH
umask 022
[ "$(uname -m)" = x86_64 ] || { echo "the GPU package is built for x86-64 only" >&2; exit 1; }

step() { printf '\n== %s\n' "$*"; }
fail() { echo "FAIL: $*" >&2; exit 1; }
# RUNPATH/RPATH entries of a binary must be absolute paths outside the build tree or start with
# $ORIGIN: a relative entry is resolved against the working directory, from which the loader would
# then take libraries (CHANGES GPU1-6).
check_runpath() {
  local entries entry
  entries=$(readelf -d "$1" | sed -n 's/.*(R[UN]*PATH).*\[\(.*\)\]/\1/p' | tr ':' '\n')
  while IFS= read -r entry; do
    case "$entry" in
      '') ;;
      '$ORIGIN'*) ;;
      /build/* | /tcash/* | "$SRC"*) fail "$1: build path in RUNPATH: $entry" ;;
      /*) ;;
      *) fail "$1: relative RUNPATH entry: $entry" ;;
    esac
  done <<<"$entries"
}

# GPU architectures (CMake CUDA_ARCHITECTURES): GPU code for Maxwell (sm_50, 52), Pascal (60, 61),
# Volta (70), Turing (75), Ampere (80, 86), Ada (89) and Hopper (90), and PTX for compute_90, which
# the driver compiles for newer GPUs (Blackwell). cuda_djezo uses the *_sync warp intrinsics since
# GPU1 (CHANGES). CUDA 12 is the last series that still builds for Maxwell and Pascal.
CUDA_ARCHS="50-real;52-real;60-real;61-real;70-real;75-real;80-real;86-real;89-real;90-real;90-virtual"
# The CUDA runtime major version the miner loads (libcudart.so.<major>, from the user's CUDA).
CUDART_SONAME=libcudart.so.12

NAME=tcash-nheqminer-cuda-${TCASH_VERSION}-linux-x86_64
STAGE=/build/stage/${NAME}
BIN=tcash-nheqminer-cuda
CUDA_STUBS=$(dirname "$(find /usr/local/cuda/ -name libcuda.so -path '*stubs*' | head -n 1)")
[ -d "$CUDA_STUBS" ] || fail "no libcuda.so stub in /usr/local/cuda (cuda-driver-dev)"
rm -rf /build/stage
mkdir -p "$STAGE/licenses"

step "tcash-nheqminer with cuda_djezo ($(nvcc --version | sed -n 's/.*release \([0-9.]*\).*/CUDA \1/p'))"
(cd "$SRC/infra/nheqminer/cpu_xenoncat/asm_linux" &&
  fasm -m 1280000 equihash_avx1.asm && fasm -m 1280000 equihash_avx2.asm)
cmake -S "$SRC/infra/nheqminer" -B "$SRC/infra/nheqminer-cuda" \
  -DUSE_CPU_XENONCAT=ON -DUSE_CPU_GENERIC=ON -DUSE_CPU_TROMP=OFF \
  -DUSE_CUDA_DJEZO=ON -DUSE_CUDA_TROMP=OFF -DBUILD_TESTING=OFF \
  -DCMAKE_CUDA_ARCHITECTURES="${CUDA_ARCHS}" -DCMAKE_CUDA_RUNTIME_LIBRARY=Shared \
  -DCMAKE_C_FLAGS="-ffile-prefix-map=${SRC}=/tcash" -DCMAKE_CXX_FLAGS="-ffile-prefix-map=${SRC}=/tcash" \
  -DSODIUM_LIBRARY=/usr/lib/x86_64-linux-gnu/libsodium.a \
  -DCMAKE_EXE_LINKER_FLAGS="-static-libgcc -static-libstdc++ -L${CUDA_STUBS}"
cmake --build "$SRC/infra/nheqminer-cuda" --parallel "$(nproc)"
grep -q 'USE_CUDA_DJEZO:BOOL=ON' "$SRC/infra/nheqminer-cuda/CMakeCache.txt" || fail "cuda_djezo is not enabled"
grep -q 'CMAKE_CUDA_RUNTIME_LIBRARY:STRING=Shared' "$SRC/infra/nheqminer-cuda/CMakeCache.txt" ||
  fail "the CUDA runtime is not linked dynamically"
install -m 0755 "$SRC/infra/nheqminer-cuda/nheqminer" "$STAGE/$BIN"

# The GPU self-test ships in the package (GPU1-7): gpu-selftest.sh and tcash-verify (MIT OR
# Apache-2.0; the equihash crate TCASH's Zebra uses), so users can check their GPU without the
# source tree or the tcash CLI.
step "tcash-verify (Rust $(rustc --version | cut -d' ' -f2))"
export CARGO_HOME=/build/cargo CARGO_INCREMENTAL=0 CARGO_TERM_COLOR=never
export RUSTFLAGS="--remap-path-prefix=${SRC}=/tcash --remap-path-prefix=${CARGO_HOME}=/cargo"
(cd "$SRC/infra/nheqminer/tcash-verify" && cargo build --release --locked)
VERIFY=$SRC/infra/nheqminer/tcash-verify/target/release/tcash-verify
install -m 0755 "$VERIFY" "$STAGE/tcash-verify"
install -m 0755 "$SRC/infra/nheqminer/gpu-selftest.sh" "$STAGE/gpu-selftest.sh"

if [ -z "${TCASH_SKIP_CHECKS:-}" ]; then
  step "checks"
  # Only glibc, the NVIDIA driver's libcuda.so.1 and the CUDA runtime (libcudart.so.12, from the
  # user's CUDA installation; PLAN P44) come from the system: Boost, libsodium and the C++ runtime
  # are linked in, and no NVIDIA code is in the binary but our kernels.
  ldd "$STAGE/$BIN" || true
  if ldd "$STAGE/$BIN" | grep -Ei 'boost|sodium|libstdc\+\+|libgcc_s'; then
    fail "$BIN links a library that must be bundled"
  fi
  NEEDED=$(readelf -d "$STAGE/$BIN" | sed -n 's/.*(NEEDED).*\[\(.*\)\]/\1/p' | sort | tr '\n' ' ')
  echo "NEEDED: $NEEDED"
  echo "$NEEDED" | grep -qw 'libcuda.so.1' || fail "$BIN does not load the NVIDIA driver (libcuda.so.1)"
  echo "$NEEDED" | grep -qw "$CUDART_SONAME" || fail "$BIN does not load the CUDA runtime dynamically ($CUDART_SONAME)"
  nm -D --undefined-only "$STAGE/$BIN" | grep -qw cudaMalloc || fail "$BIN does not import the CUDA runtime"
  if nm "$STAGE/$BIN" 2>/dev/null | grep -q '_ZN6cudart'; then
    fail "$BIN contains the static CUDA runtime"
  fi
  # Its RUNPATH names only NVIDIA's CUDA directories, no relative path (infra/nheqminer/CMakeLists.txt).
  RUNPATH=$(readelf -d "$STAGE/$BIN" | sed -n 's/.*(R[UN]*PATH).*\[\(.*\)\]/\1/p')
  echo "RUNPATH: $RUNPATH"
  [ "$RUNPATH" = /usr/local/cuda/lib64:/usr/local/cuda-12/lib64 ] || fail "unexpected RUNPATH: $RUNPATH"
  check_runpath "$STAGE/$BIN"
  # GPU code for every architecture (cuobjdump lists the cubins and the PTX).
  ARCHS_BUILT=$(cuobjdump --list-elf --list-ptx "$STAGE/$BIN" | grep -oE 'sm_[0-9]+' | sort -u | tr '\n' ' ')
  echo "GPU code: $ARCHS_BUILT"
  for a in 50 52 60 61 70 75 80 86 89 90; do
    echo "$ARCHS_BUILT" | grep -qw "sm_$a" || fail "no GPU code for sm_$a"
  done
  cuobjdump --list-ptx "$STAGE/$BIN" | grep -q 'sm_90' || fail "no PTX for compute_90"
  # The CPU solver still works and mines TCASH (no GPU here; the GPU is checked on an NVIDIA
  # machine: RELEASING.md, "GPU miner package"). The CUDA runtime is found here through
  # /usr/local/cuda/lib64 (the binary's RUNPATH), as on a user's machine with CUDA installed. There
  # is no NVIDIA driver here: the toolkit's stub stands in for libcuda.so.1 (a CPU-only run never
  # calls it).
  check_runpath "$STAGE/tcash-verify"
  ldd "$STAGE/tcash-verify" | grep -E 'libstdc|boost|sodium|cuda' && fail "tcash-verify needs more than glibc"
  "$STAGE/tcash-verify" -n 200 -k 9 </dev/null && fail "tcash-verify accepted no solutions"
  mkdir -p /build/driver-stub
  ln -sf "$CUDA_STUBS/libcuda.so" /build/driver-stub/libcuda.so.1
  if grep -qw avx /proc/cpuinfo; then
    LD_LIBRARY_PATH=/build/driver-stub "$STAGE/$BIN" -b 5 -s -t 1 -e 1 | "$STAGE/tcash-verify"
  else
    echo "SKIPPED: tcash-verify: this build machine has no AVX"
  fi
fi

step "package"
cp "$SRC/infra/nheqminer/cuda_djezo/LICENSE" "$STAGE/COPYING"
cp "$SRC/infra/nheqminer/LICENSE_MIT" "$STAGE/licenses/nheqminer-LICENSE-MIT"
# tcash-verify is MIT OR Apache-2.0 and contains librustzcash's equihash crate (same licences).
cp "$SRC/librustzcash/LICENSE-MIT" "$STAGE/licenses/tcash-verify-LICENSE-MIT"
cp "$SRC/librustzcash/LICENSE-APACHE" "$STAGE/licenses/tcash-verify-LICENSE-APACHE"
cp "$SRC/release/README-cuda.txt" "$STAGE/README.txt"
{
  echo "version:           ${TCASH_VERSION}"
  echo "commit:            ${TCASH_COMMIT}"
  echo "source date epoch: ${SOURCE_DATE_EPOCH}"
  echo "target:            linux-x86_64"
  echo "solvers:           cuda_djezo (GPL-3.0), cpu_xenoncat, cpu_generic"
  echo "self-test:         gpu-selftest.sh, tcash-verify ($(rustc --version | cut -d' ' -f2), --locked)"
  echo "gpu architectures: ${CUDA_ARCHS}"
  echo "cuda runtime:      ${CUDART_SONAME}, dynamically linked (not included: from the user's CUDA)"
  echo "cuda packages:"
  dpkg-query -W -f '  ${Package} ${Version}\n' 'cuda-nvcc-*' 'cuda-cudart-dev-*' 'cuda-driver-dev-*' 'cuda-cuobjdump-*'
  echo "glibc of the build container: $(ldd --version | sed -n '1s/.* //p')"
} >"$STAGE/BUILD-INFO.txt"

mkdir -p "$OUT"
(cd "$STAGE" && sha256sum "$BIN" tcash-verify) >"$OUT/BINARIES.sha256"
find "$STAGE" -exec touch -h -d "@${SOURCE_DATE_EPOCH}" {} +
tar --sort=name --mtime="@${SOURCE_DATE_EPOCH}" --owner=0 --group=0 --numeric-owner \
  --format=posix --pax-option=exthdr.name=%d/PaxHeaders/%f,delete=atime,delete=ctime \
  -C /build/stage -cf - "$NAME" | gzip -9 -n >"$OUT/${NAME}.tar.gz"
(cd "$OUT" && sha256sum "${NAME}.tar.gz" >SHA256SUMS)

step "done"
cat "$OUT/BINARIES.sha256" "$OUT/SHA256SUMS"
