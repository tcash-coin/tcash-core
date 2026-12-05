#!/usr/bin/env bash
# Builds the TCASH release binaries inside the release build container (release/Dockerfile.build).
# Run it through release/build.sh, never directly on a workstation: the output is only reproducible
# in that container, at the fixed paths used below.
#
# Input:  the source tree at /build/tcash (a `git archive` of the release commit, without .git);
#         TCASH_VERSION, TCASH_COMMIT (full hash), SOURCE_DATE_EPOCH (the commit's time).
# Output: /out/tcash-<version>-linux-<arch>.tar.gz, /out/install.sh (the one-line installer,
#         PLAN P57), /out/SHA256SUMS (both), /out/BINARIES.sha256.
set -euo pipefail

: "${TCASH_VERSION:?}" "${TCASH_COMMIT:?}" "${SOURCE_DATE_EPOCH:?}"
# zebrad's features. Never add `zcash-networks` to a release build (CHANGES Z11).
ZEBRAD_FEATURES=${ZEBRAD_FEATURES:-default-release-binaries internal-miner}
# The wallet backend's features. `zcashd-import` needs `zcash-networks`, so it is not built.
WALLET_FEATURES=${WALLET_FEATURES:-rpc-cli}
RELEASE_ZEBRAD_FEATURES="default-release-binaries internal-miner" RELEASE_WALLET_FEATURES="rpc-cli"
# For debugging only (for example, to rebuild the one binary that differs): a subset of
# "zebrad wallet keygen miner cli". A release always builds all of them.
ALL_COMPONENTS="zebrad wallet keygen miner cli"
COMPONENTS=${TCASH_COMPONENTS:-$ALL_COMPONENTS}

SRC=/build/tcash
OUT=/out
export LC_ALL=C.UTF-8 TZ=UTC SOURCE_DATE_EPOCH
umask 022

case "$(uname -m)" in
  x86_64) ARCH=x86_64 ;;
  aarch64) ARCH=aarch64 ;; # for testing this script only: releases are x86-64 (PLAN P24)
  *) echo "unsupported architecture: $(uname -m)" >&2; exit 1 ;;
esac

step() { printf '\n== %s\n' "$*"; }
fail() { echo "FAIL: $*" >&2; exit 1; }
want() { case " $COMPONENTS " in *" $1 "*) return 0 ;; *) return 1 ;; esac; }

case " ${ZEBRAD_FEATURES} ${WALLET_FEATURES} " in
  *zcash-networks*) fail "release builds never enable zcash-networks" ;;
esac

# --- Toolchains: exactly the ones each project pins, already installed in the container ----------
channel() { sed -n 's/^channel *= *"\(.*\)"/\1/p' "$1"; }
ZEBRA_RUST=$(channel "$SRC/zebra/rust-toolchain.toml")
WALLET_RUST=$(channel "$SRC/wallet/rust-toolchain.toml")
CLI_RUST=$(channel "$SRC/cli/rust-toolchain.toml")
for toolchain in "$ZEBRA_RUST" "$WALLET_RUST" "$CLI_RUST"; do
  rustup toolchain list | grep -q "^${toolchain}-" ||
    fail "Rust ${toolchain} is pinned by a rust-toolchain.toml but is not in the build container: update release/Dockerfile.build"
done

export CARGO_HOME=/build/cargo
export CARGO_INCREMENTAL=0
export CARGO_TERM_COLOR=never
# Build paths are fixed in the container; remapping also keeps them out of the binaries.
export RUSTFLAGS="--remap-path-prefix=${SRC}=/tcash --remap-path-prefix=${CARGO_HOME}=/cargo"
# zebrad reports this as its commit (`zebrad --version`): there is no .git directory here.
export SHORT_SHA=${TCASH_COMMIT:0:9}

NAME=tcash-${TCASH_VERSION}-linux-${ARCH}
STAGE=/build/stage/${NAME}
rm -rf /build/stage
mkdir -p "$STAGE/licenses"

BINARIES=""

if want zebrad; then
  step "zebrad (Rust ${ZEBRA_RUST}; features: ${ZEBRAD_FEATURES})"
  (cd "$SRC/zebra" &&
    RUSTUP_TOOLCHAIN=$ZEBRA_RUST cargo build --release --locked --features "$ZEBRAD_FEATURES" --package zebrad --bin zebrad)
  install -m 0755 "$SRC/zebra/target/release/zebrad" "$STAGE/zebrad"
  BINARIES="$BINARIES zebrad"
fi

if want wallet; then
  step "tcash-wallet (Rust ${WALLET_RUST}; backend features: ${WALLET_FEATURES})"
  (cd "$SRC/wallet/backends/zebra" &&
    RUSTUP_TOOLCHAIN=$WALLET_RUST cargo build --release --locked --features "$WALLET_FEATURES" --bin tcash-wallet-zebra)
  (cd "$SRC/wallet" &&
    RUSTUP_TOOLCHAIN=$WALLET_RUST cargo build --release --locked --bin tcash-wallet)
  install -m 0755 "$SRC/wallet/target/release/tcash-wallet" "$STAGE/tcash-wallet"
  install -m 0755 "$SRC/wallet/backends/zebra/target/release/tcash-wallet-zebra" "$STAGE/tcash-wallet-zebra"
  BINARIES="$BINARIES tcash-wallet tcash-wallet-zebra"
fi

if want keygen; then
  step "tcash-keygen (Rust ${ZEBRA_RUST})"
  (cd "$SRC/tools/tcash-keygen" && RUSTUP_TOOLCHAIN=$ZEBRA_RUST cargo build --release --locked)
  install -m 0755 "$SRC/tools/tcash-keygen/target/release/tcash-keygen" "$STAGE/tcash-keygen"
  BINARIES="$BINARIES tcash-keygen"
fi

if want cli; then
  # The `tcash` CLI (PLAN P41, P24): its own workspace and Cargo.lock in cli/ (cli/AGENTS.md).
  step "tcash (Rust ${CLI_RUST})"
  (cd "$SRC/cli" && RUSTUP_TOOLCHAIN=$CLI_RUST cargo build --release --locked --bin tcash)
  install -m 0755 "$SRC/cli/target/release/tcash" "$STAGE/tcash"
  BINARIES="$BINARIES tcash"
fi

if want miner && [ "$ARCH" = x86_64 ]; then
  # CPU solvers only (xenoncat, generic, tromp): all MIT. The GPL-3.0 CUDA solver cuda_djezo is
  # never built here (docs/tcash/mining.md, "Licences").
  step "tcash-nheqminer (CPU solvers, without CUDA)"
  (cd "$SRC/infra/nheqminer/cpu_xenoncat/asm_linux" &&
    fasm -m 1280000 equihash_avx1.asm && fasm -m 1280000 equihash_avx2.asm)
  cmake -S "$SRC/infra/nheqminer" -B "$SRC/infra/nheqminer-build" \
    -DUSE_CPU_XENONCAT=ON -DUSE_CPU_GENERIC=ON -DUSE_CPU_TROMP=ON \
    -DUSE_CUDA_DJEZO=OFF -DUSE_CUDA_TROMP=OFF -DBUILD_TESTING=ON \
    -DCMAKE_C_FLAGS="-ffile-prefix-map=${SRC}=/tcash" -DCMAKE_CXX_FLAGS="-ffile-prefix-map=${SRC}=/tcash" \
    -DSODIUM_LIBRARY="$(dpkg-architecture -qDEB_HOST_MULTIARCH | sed 's|.*|/usr/lib/&/libsodium.a|')" \
    -DCMAKE_EXE_LINKER_FLAGS="-static-libgcc -static-libstdc++"
  cmake --build "$SRC/infra/nheqminer-build" --parallel "$(nproc)"
  install -m 0755 "$SRC/infra/nheqminer-build/nheqminer" "$STAGE/tcash-nheqminer"
  BINARIES="$BINARIES tcash-nheqminer"
  grep -q 'USE_CUDA_DJEZO:BOOL=OFF' "$SRC/infra/nheqminer-build/CMakeCache.txt" || fail "cuda_djezo is enabled"
fi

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

# --- Checks (operators.md section 2). They never change the artifacts ---------------------------
# The safety checks (bundled libraries, RUNPATH, zebrad's commit, zebrad refuses Zcash networks)
# always run (audit FC-14). TCASH_SKIP_CHECKS (debugging only) skips the functional ones after
# them, and BUILD-INFO.txt then says so: such a build is not a release.
step "safety checks"
{
  # Allowed from the system: glibc, and for the Rust binaries libgcc and libstdc++ (RocksDB is C++).
  for binary in $BINARIES; do
    if ldd "$STAGE/$binary" | grep -Ei 'rocksdb|boost|sodium'; then
      fail "$binary links a library that must be bundled"
    fi
  done
  if want miner && [ "$ARCH" = x86_64 ] && ldd "$STAGE/tcash-nheqminer" | grep -E 'libstdc\+\+|libgcc'; then
    fail "tcash-nheqminer must carry its own C++ runtime"
  fi
  echo "no binary needs RocksDB, Boost or libsodium from the system: ok"
  for binary in $BINARIES; do check_runpath "$STAGE/$binary"; done
  echo "no binary has a relative or build-tree RUNPATH: ok"
  if want zebrad; then
    "$STAGE/zebrad" --version | tee /build/zebrad-version.txt
    grep -q "$SHORT_SHA" /build/zebrad-version.txt || fail "zebrad --version does not show commit $SHORT_SHA"
    # A release zebrad must refuse Zcash networks, naming the feature that would enable them.
    printf '[network]\nnetwork = "Testnet"\n' >/build/zcash-testnet.toml
    if "$STAGE/zebrad" -c /build/zcash-testnet.toml start >/build/refusal.txt 2>&1; then
      fail "zebrad started on Zcash Testnet"
    fi
    grep -q 'zcash-networks' /build/refusal.txt || { cat /build/refusal.txt; fail "unexpected refusal message"; }
    echo "zebrad refuses Zcash Testnet: ok"
  fi
}
if [ -z "${TCASH_SKIP_CHECKS:-}" ]; then
  step "checks"
  if want wallet; then
    "$STAGE/tcash-wallet" --version
    "$STAGE/tcash-wallet-zebra" --version
  fi
  if want keygen; then
    # Since P39 the default output is a post-quantum `tcpqtest1…` address and a unified address
    # (Ironwood + PQ3); the legacy `Tm…` address needs --legacy-transparent.
    KEYGEN_JSON=$("$STAGE/tcash-keygen" new --network testnet --print-seed --json)
    printf '%s' "$KEYGEN_JSON" | grep -q '"pq_address": *"tcpqtest1' ||
      fail "tcash-keygen did not print a TCASH Testnet post-quantum (tcpqtest1) address"
    printf '%s' "$KEYGEN_JSON" | grep -q '"unified_address": *"tcutest1' ||
      fail "tcash-keygen did not print a TCASH Testnet unified address"
    "$STAGE/tcash-keygen" new --network testnet --legacy-transparent --print-seed --json |
      grep -q '"transparent_address": *"Tm' ||
      fail "tcash-keygen --legacy-transparent did not print a TCASH Testnet transparent address"
    echo "tcash-keygen testnet addresses: ok"
  fi
  if want cli; then
    "$STAGE/tcash" --version | grep -q '^tcash [0-9]' || fail "tcash --version"
    "$STAGE/tcash" --help >/build/tcash-help.txt
    for command in init install node wallet mine doctor; do
      grep -q "^  ${command} " /build/tcash-help.txt || fail "tcash --help does not list '${command}'"
    done
    # doctor on an empty TCASH_HOME: one JSON document and a documented exit code (3: not
    # initialized), never a crash; then after `init` (no binaries yet: 7, checks failed).
    CLI_TEST_HOME=/build/tcash-home
    rm -rf "$CLI_TEST_HOME"
    doctor_exit() {
      local status=0
      TCASH_HOME=$CLI_TEST_HOME "$STAGE/tcash" doctor --json >/build/tcash-doctor.json 2>/build/tcash-doctor.err || status=$?
      [ "$status" = "$1" ] || { cat /build/tcash-doctor.json /build/tcash-doctor.err; fail "tcash doctor --json exited $status, expected $1"; }
      grep -q '"command":"doctor"' /build/tcash-doctor.json || fail "tcash doctor --json printed no doctor JSON"
    }
    doctor_exit 3
    TCASH_HOME=$CLI_TEST_HOME "$STAGE/tcash" init --network testnet --json >/dev/null
    doctor_exit 7
    grep -q '"id":"binaries"' /build/tcash-doctor.json || fail "tcash doctor --json has no binaries check"
    rm -rf "$CLI_TEST_HOME"
    echo "tcash --version, --help and doctor --json: ok"
  fi
  if want miner && [ "$ARCH" = x86_64 ]; then
    (cd "$SRC/infra/nheqminer-build" && ctest --output-on-failure)
    # mining.md: every solver shipped must pass tcash-verify on the build machine.
    (cd "$SRC/infra/nheqminer/tcash-verify" && RUSTUP_TOOLCHAIN=$ZEBRA_RUST cargo build --release --locked)
    VERIFY=$SRC/infra/nheqminer/tcash-verify/target/release/tcash-verify
    "$STAGE/tcash-nheqminer" -b 5 -s -t 1 -e 0 | "$VERIFY"
    for level in 1:avx 2:avx2; do
      if grep -qw "${level#*:}" /proc/cpuinfo; then
        "$STAGE/tcash-nheqminer" -b 20 -s -t 1 -e "${level%:*}" | "$VERIFY"
      else
        echo "SKIPPED: tcash-verify -e ${level%:*}: this build machine has no ${level#*:}"
      fi
    done
  fi
fi

# --- Package: a deterministic tarball -------------------------------------------------------------
step "package"
cp "$SRC/zebra/LICENSE-MIT" "$STAGE/licenses/zebra-LICENSE-MIT"
cp "$SRC/zebra/LICENSE-APACHE" "$STAGE/licenses/zebra-LICENSE-APACHE"
cp "$SRC/wallet/LICENSE-MIT" "$STAGE/licenses/wallet-LICENSE-MIT"
cp "$SRC/wallet/LICENSE-APACHE" "$STAGE/licenses/wallet-LICENSE-APACHE"
cp "$SRC/infra/nheqminer/LICENSE_MIT" "$STAGE/licenses/nheqminer-LICENSE-MIT"
cp "$SRC/release/README-binaries.txt" "$STAGE/README.txt"
{
  echo "version:           ${TCASH_VERSION}"
  echo "commit:            ${TCASH_COMMIT}"
  echo "source date epoch: ${SOURCE_DATE_EPOCH}"
  echo "target:            linux-${ARCH}"
  echo "zebrad features:   ${ZEBRAD_FEATURES}"
  echo "wallet features:   ${WALLET_FEATURES}"
  [ "$COMPONENTS" = "$ALL_COMPONENTS" ] || echo "PARTIAL BUILD, NOT A RELEASE: ${COMPONENTS}"
  [ -z "${TCASH_SKIP_CHECKS:-}" ] || echo "FUNCTIONAL CHECKS SKIPPED (TCASH_SKIP_CHECKS), NOT A RELEASE"
  [ "$ZEBRAD_FEATURES" = "$RELEASE_ZEBRAD_FEATURES" ] && [ "$WALLET_FEATURES" = "$RELEASE_WALLET_FEATURES" ] ||
    echo "FEATURES CHANGED FROM THE RELEASE'S, NOT A RELEASE"
  echo "rust (zebrad, tcash-keygen): ${ZEBRA_RUST}"
  echo "rust (tcash-wallet):         ${WALLET_RUST}"
  echo "rust (tcash):                ${CLI_RUST}"
  echo "glibc of the build container: $(ldd --version | sed -n '1s/.* //p')"
} >"$STAGE/BUILD-INFO.txt"

mkdir -p "$OUT"
(cd "$STAGE" && sha256sum $BINARIES) >"$OUT/BINARIES.sha256"
find "$STAGE" -exec touch -h -d "@${SOURCE_DATE_EPOCH}" {} +
tar --sort=name --mtime="@${SOURCE_DATE_EPOCH}" --owner=0 --group=0 --numeric-owner \
  --format=posix --pax-option=exthdr.name=%d/PaxHeaders/%f,delete=atime,delete=ctime \
  -C /build/stage -cf - "$NAME" | gzip -9 -n >"$OUT/${NAME}.tar.gz"
# The one-line installer (PLAN P57) is a release file too, so the signed SHA256SUMS covers it.
install -m 0644 "$SRC/release/install.sh" "$OUT/install.sh"
(cd "$OUT" && sha256sum "${NAME}.tar.gz" install.sh >SHA256SUMS)

step "done"
cat "$OUT/BINARIES.sha256" "$OUT/SHA256SUMS"
