#!/usr/bin/env bash
# TCASH release build for macOS on Apple Silicon (release/RELEASING.md, "macOS"; PLAN P48).
#
# Usage: release/build-macos.sh <version> [<commit-ish>] [<output-dir>]
#   version:     the release name, e.g. v0.1.0-testnet. It names the archive.
#   commit-ish:  what to build. Default: the tag named <version>.
#   output-dir:  default release/dist-macos. Must be empty or not exist.
#
# Run it on an Apple Silicon Mac. It builds zebrad, tcash-wallet (+ tcash-wallet-zebra),
# tcash-keygen and the `tcash` CLI from a `git archive` of the commit (never from the working
# tree), with each project's pinned Rust (rust-toolchain.toml) and the Linux release's features,
# and writes <output-dir>/tcash-<version>-macos-aarch64.tar.gz, install.sh (the one-line
# installer), SHA256SUMS (both) and BINARIES.sha256. SHA256SUMS has the same format as the Linux
# build's, so the two are merged into the one SHA256SUMS that is signed (the identical install.sh
# lines become one: release/RELEASING.md). tcash-nheqminer is not built: the pool miner is Linux x86-64 only.
#
# Needs: the Xcode command line tools (clang, ld, codesign, otool), rustup, protoc (Homebrew:
# `brew install protobuf`), about 30 GB of free disk and 15+ minutes. The binaries are unsigned
# (ad-hoc code signatures only, which the linker adds): README-binaries-macos.txt says how users
# run them.
#
# Reproducible on the same Mac with the same Xcode and protoc: release/check-reproducible.sh
# --macos builds twice and compares. Not pinned (recorded in BUILD-INFO.txt instead): the Xcode
# command line tools (clang, the linker, the macOS SDK) and protoc.
#
# Environment:
#   CARGO_BUILD_JOBS      limits parallel jobs.
#   CARGO_HOME            the crate cache (default ~/.cargo); its path is remapped out of the binaries.
#   TCASH_MACOS_WORK      the build directory (default /private/tmp/tcash-release-macos). A fixed
#                         path, so that two builds see the same paths; removed afterwards.
#   ZEBRAD_FEATURES, WALLET_FEATURES, TCASH_SKIP_CHECKS, TCASH_COMPONENTS: as in
#                         release/build-in-container.sh (TCASH_COMPONENTS: a subset of
#                         "zebrad wallet keygen cli", for debugging only).
set -euo pipefail

[ $# -ge 1 ] || { sed -n '2,30p' "$0" | sed 's/^# \{0,1\}//'; exit 2; }
VERSION=$1
COMMITISH=${2:-$VERSION}
REPO=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
OUT=${3:-$REPO/release/dist-macos}
WORK=${TCASH_MACOS_WORK:-/private/tmp/tcash-release-macos}

step() { printf '\n== %s\n' "$*"; }
fail() { echo "FAIL: $*" >&2; exit 1; }

case "$VERSION" in
  v[0-9]*.[0-9]*.[0-9]*) ;;
  *) echo "version must look like v0.1.0-testnet, got: $VERSION" >&2; exit 2 ;;
esac
[ "$(uname -s)" = Darwin ] && [ "$(uname -m)" = arm64 ] ||
  fail "this builds the macOS Apple Silicon release on an Apple Silicon Mac; this is $(uname -s) $(uname -m)"

# The Linux release's features (release/build-in-container.sh), so the two never drift.
release_default() {
  sed -n "s/^$1=\${$1:-\(.*\)}\$/\1/p" "$REPO/release/build-in-container.sh"
}
ZEBRAD_FEATURES=${ZEBRAD_FEATURES:-$(release_default ZEBRAD_FEATURES)}
WALLET_FEATURES=${WALLET_FEATURES:-$(release_default WALLET_FEATURES)}
[ -n "$ZEBRAD_FEATURES" ] && [ -n "$WALLET_FEATURES" ] ||
  fail "can't read ZEBRAD_FEATURES and WALLET_FEATURES from release/build-in-container.sh"
case " ${ZEBRAD_FEATURES} ${WALLET_FEATURES} " in
  *zcash-networks*) fail "release builds never enable zcash-networks" ;;
esac
ALL_COMPONENTS="zebrad wallet keygen cli"
COMPONENTS=${TCASH_COMPONENTS:-$ALL_COMPONENTS}
want() { case " $COMPONENTS " in *" $1 "*) return 0 ;; *) return 1 ;; esac; }

for tool in clang codesign otool lipo shasum protoc rustup; do
  command -v "$tool" >/dev/null || fail "$tool not found (see the requirements at the top of $0)"
done

COMMIT=$(git -C "$REPO" rev-parse --verify "${COMMITISH}^{commit}")
SOURCE_DATE_EPOCH=$(git -C "$REPO" log -1 --format=%ct "$COMMIT")
mkdir -p "$OUT"
OUT=$(cd "$OUT" && pwd)
[ -z "$(ls -A "$OUT")" ] || fail "output directory is not empty: $OUT"
mkdir "$WORK" 2>/dev/null ||
  fail "$WORK exists: another macOS build is running, or one was interrupted (then remove it)"
trap 'rm -rf "$WORK"' EXIT
WORK=$(cd "$WORK" && pwd -P)

echo "building TCASH $VERSION from commit $COMMIT (commit time $SOURCE_DATE_EPOCH) for macos-aarch64"

SRC=$WORK/tcash
mkdir "$SRC"
git -C "$REPO" archive --format=tar "$COMMIT" | tar -x -C "$SRC"

export LC_ALL=C TZ=UTC SOURCE_DATE_EPOCH
umask 022

# --- Toolchains: exactly the ones each project pins ---------------------------------------------
channel() { sed -n 's/^channel *= *"\(.*\)"/\1/p' "$1"; }
ZEBRA_RUST=$(channel "$SRC/zebra/rust-toolchain.toml")
WALLET_RUST=$(channel "$SRC/wallet/rust-toolchain.toml")
CLI_RUST=$(channel "$SRC/cli/rust-toolchain.toml")
for toolchain in $ZEBRA_RUST $WALLET_RUST $CLI_RUST; do
  rustup toolchain list | grep -q "^${toolchain}-aarch64-apple-darwin" ||
    rustup toolchain install --profile minimal "$toolchain"
done

export CARGO_HOME=${CARGO_HOME:-$HOME/.cargo}
export CARGO_INCREMENTAL=0 CARGO_TERM_COLOR=never
export CARGO_TARGET_DIR=$WORK/target
# Rust and C/C++ paths: the source tree, the crate cache and the build directory become fixed
# names, so that neither the user's name nor the build directory ends up in the binaries.
export RUSTFLAGS="--remap-path-prefix=${SRC}=/tcash --remap-path-prefix=${CARGO_HOME}=/cargo --remap-path-prefix=${WORK}=/build"
PREFIX_MAP="-ffile-prefix-map=${SRC}=/tcash -ffile-prefix-map=${CARGO_HOME}=/cargo -ffile-prefix-map=${WORK}=/build"
export CFLAGS="$PREFIX_MAP" CXXFLAGS="$PREFIX_MAP"
# No debug info in the binaries: on macOS it stays in the object files, and the binary would only
# point at them by absolute path (N_OSO entries). Linux keeps line tables; here they'd be useless.
export CARGO_PROFILE_RELEASE_STRIP=debuginfo
# The oldest macOS the binaries run on (the first one for Apple Silicon, Rust's default for this
# target), pinned so that a newer SDK doesn't raise it silently.
export MACOSX_DEPLOYMENT_TARGET=11.0
# Static libraries (ar) without timestamps.
export ZERO_AR_DATE=1
# zebrad reports this as its commit (`zebrad --version`): there is no .git directory here.
export SHORT_SHA=${COMMIT:0:9}
# Build scripts and checks must not read or write the user's own configuration.
USER_HOME=$HOME
export HOME=$WORK/home
mkdir -p "$HOME"

NAME=tcash-${VERSION}-macos-aarch64
STAGE=$WORK/stage/$NAME
mkdir -p "$STAGE/licenses"
BINARIES=""

build() { # <toolchain> <directory> <cargo build arguments...>
  local toolchain=$1 dir=$2
  shift 2
  (cd "$SRC/$dir" && RUSTUP_TOOLCHAIN=$toolchain cargo build --release --locked "$@")
}

if want zebrad; then
  step "zebrad (Rust ${ZEBRA_RUST}; features: ${ZEBRAD_FEATURES})"
  build "$ZEBRA_RUST" zebra --features "$ZEBRAD_FEATURES" --package zebrad --bin zebrad
  install -m 0755 "$CARGO_TARGET_DIR/release/zebrad" "$STAGE/zebrad"
  BINARIES="$BINARIES zebrad"
fi

if want wallet; then
  # One target directory for all workspaces would mix their lockfiles' builds: give each its own.
  step "tcash-wallet (Rust ${WALLET_RUST}; backend features: ${WALLET_FEATURES})"
  CARGO_TARGET_DIR=$WORK/target-wallet-zebra build "$WALLET_RUST" wallet/backends/zebra \
    --features "$WALLET_FEATURES" --bin tcash-wallet-zebra
  CARGO_TARGET_DIR=$WORK/target-wallet build "$WALLET_RUST" wallet --bin tcash-wallet
  install -m 0755 "$WORK/target-wallet/release/tcash-wallet" "$STAGE/tcash-wallet"
  install -m 0755 "$WORK/target-wallet-zebra/release/tcash-wallet-zebra" "$STAGE/tcash-wallet-zebra"
  BINARIES="$BINARIES tcash-wallet tcash-wallet-zebra"
fi

if want keygen; then
  step "tcash-keygen (Rust ${ZEBRA_RUST})"
  CARGO_TARGET_DIR=$WORK/target-keygen build "$ZEBRA_RUST" tools/tcash-keygen
  install -m 0755 "$WORK/target-keygen/release/tcash-keygen" "$STAGE/tcash-keygen"
  BINARIES="$BINARIES tcash-keygen"
fi

if want cli; then
  step "tcash (Rust ${CLI_RUST})"
  CARGO_TARGET_DIR=$WORK/target-cli build "$CLI_RUST" cli --bin tcash
  install -m 0755 "$WORK/target-cli/release/tcash" "$STAGE/tcash"
  BINARIES="$BINARIES tcash"
fi

# --- Checks (as in build-in-container.sh). They never change the artifacts ------------------------
if [ -z "${TCASH_SKIP_CHECKS:-}" ]; then
  step "checks"
  for binary in $BINARIES; do
    f=$STAGE/$binary
    [ "$(lipo -archs "$f")" = arm64 ] || fail "$binary is not an arm64-only binary: $(lipo -archs "$f")"
    # Only macOS's own libraries: RocksDB and everything else is linked in.
    otool -L "$f" | tail -n +2 | awk '{print $1}' | while read -r lib; do
      case "$lib" in
        /usr/lib/* | /System/Library/*) ;;
        *) fail "$binary links a library that isn't part of macOS: $lib" ;;
      esac
    done
    # No LC_RPATH into the build tree, Homebrew or a relative directory.
    otool -l "$f" | awk '/cmd LC_RPATH/{getline; getline; print $2}' | while read -r rpath; do
      case "$rpath" in
        @loader_path* | @executable_path* | /usr/lib*) ;;
        *) fail "$binary has an LC_RPATH outside macOS: $rpath" ;;
      esac
    done
    # Apple Silicon runs only signed code: the linker's ad-hoc signature must be intact.
    codesign --verify --strict "$f" || fail "$binary: its ad-hoc code signature does not verify"
    # The remapping worked: no build directory, crate cache or home directory in the binary.
    for path in "$WORK" "$CARGO_HOME" "$USER_HOME"; do
      if grep -a -q -F "$path" "$f"; then
        fail "$binary contains the path $path: $(grep -a -o -F "$path" "$f" | head -1)"
      fi
    done
  done
  echo "arm64 only, only macOS's own libraries, no outside LC_RPATH, ad-hoc signed, no build paths: ok"
  CHECKS=$WORK/checks
  mkdir -p "$CHECKS"
  if want zebrad; then
    "$STAGE/zebrad" --version | tee "$CHECKS/zebrad-version.txt"
    grep -q "$SHORT_SHA" "$CHECKS/zebrad-version.txt" || fail "zebrad --version does not show commit $SHORT_SHA"
    # A release zebrad must refuse Zcash networks, naming the feature that would enable them.
    printf '[network]\nnetwork = "Testnet"\n' >"$CHECKS/zcash-testnet.toml"
    if "$STAGE/zebrad" -c "$CHECKS/zcash-testnet.toml" start >"$CHECKS/refusal.txt" 2>&1; then
      fail "zebrad started on Zcash Testnet"
    fi
    grep -q 'zcash-networks' "$CHECKS/refusal.txt" || { cat "$CHECKS/refusal.txt"; fail "unexpected refusal message"; }
    echo "zebrad refuses Zcash Testnet: ok"
  fi
  if want wallet; then
    "$STAGE/tcash-wallet" --version
    "$STAGE/tcash-wallet-zebra" --version
  fi
  if want keygen; then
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
    "$STAGE/tcash" --help >"$CHECKS/tcash-help.txt"
    for command in init install node wallet mine doctor; do
      grep -q "^  ${command} " "$CHECKS/tcash-help.txt" || fail "tcash --help does not list '${command}'"
    done
    # doctor on an empty TCASH_HOME: exit 3 (not initialized); after `init`, 7 (nothing installed).
    CLI_TEST_HOME=$CHECKS/tcash-home
    doctor_exit() {
      local status=0
      TCASH_HOME=$CLI_TEST_HOME "$STAGE/tcash" doctor --json >"$CHECKS/tcash-doctor.json" 2>"$CHECKS/tcash-doctor.err" || status=$?
      [ "$status" = "$1" ] || { cat "$CHECKS/tcash-doctor.json" "$CHECKS/tcash-doctor.err"; fail "tcash doctor --json exited $status, expected $1"; }
      grep -q '"command":"doctor"' "$CHECKS/tcash-doctor.json" || fail "tcash doctor --json printed no doctor JSON"
    }
    doctor_exit 3
    TCASH_HOME=$CLI_TEST_HOME "$STAGE/tcash" init --network testnet --json >/dev/null
    doctor_exit 7
    grep -q '"id":"binaries"' "$CHECKS/tcash-doctor.json" || fail "tcash doctor --json has no binaries check"
    echo "tcash --version, --help and doctor --json: ok"
  fi
fi

# --- Package: a deterministic archive -------------------------------------------------------------
step "package"
cp "$SRC/zebra/LICENSE-MIT" "$STAGE/licenses/zebra-LICENSE-MIT"
cp "$SRC/zebra/LICENSE-APACHE" "$STAGE/licenses/zebra-LICENSE-APACHE"
cp "$SRC/wallet/LICENSE-MIT" "$STAGE/licenses/wallet-LICENSE-MIT"
cp "$SRC/wallet/LICENSE-APACHE" "$STAGE/licenses/wallet-LICENSE-APACHE"
cp "$SRC/release/README-binaries-macos.txt" "$STAGE/README.txt"
chmod 0644 "$STAGE"/licenses/* "$STAGE/README.txt"
{
  echo "version:           ${VERSION}"
  echo "commit:            ${COMMIT}"
  echo "source date epoch: ${SOURCE_DATE_EPOCH}"
  echo "target:            macos-aarch64 (macOS ${MACOSX_DEPLOYMENT_TARGET} or newer)"
  echo "zebrad features:   ${ZEBRAD_FEATURES}"
  echo "wallet features:   ${WALLET_FEATURES}"
  [ "$COMPONENTS" = "$ALL_COMPONENTS" ] || echo "PARTIAL BUILD, NOT A RELEASE: ${COMPONENTS}"
  echo "rust (zebrad, tcash-keygen): ${ZEBRA_RUST}"
  echo "rust (tcash-wallet):         ${WALLET_RUST}"
  echo "rust (tcash):                ${CLI_RUST}"
  echo "build macOS:       $(sw_vers -productVersion) ($(sw_vers -buildVersion))"
  echo "macOS SDK:         $(xcrun --show-sdk-version)"
  echo "clang:             $(clang --version | head -1)"
  echo "linker:            $(ld -v 2>&1 | head -1)"
  echo "protoc:            $(protoc --version)"
  echo "code signature:    ad-hoc (not signed by a developer ID, not notarized)"
} >"$STAGE/BUILD-INFO.txt"
chmod 0644 "$STAGE/BUILD-INFO.txt"

(cd "$STAGE" && shasum -a 256 $BINARIES) >"$OUT/BINARIES.sha256"
STAMP=$(date -u -r "$SOURCE_DATE_EPOCH" +%Y%m%d%H%M.%S)
find "$STAGE" -exec touch -h -t "$STAMP" {} +
# bsdtar: names in sorted order (-n: no recursion, so the list is the order), owner 0, no
# extended attributes, ACLs, file flags or AppleDouble files; ustar, so no pax time headers.
(cd "$WORK/stage" && find "$NAME" | LC_ALL=C sort >"$WORK/files.txt" &&
  COPYFILE_DISABLE=1 tar --format ustar --uid 0 --gid 0 --uname '' --gname '' \
    --no-mac-metadata --no-xattrs --no-acls --no-fflags -n -c -f - -T "$WORK/files.txt") |
  gzip -9 -n >"$OUT/${NAME}.tar.gz"
# The one-line installer (PLAN P57), as in the Linux build: the same file, the same line.
install -m 0644 "$SRC/release/install.sh" "$OUT/install.sh"
(cd "$OUT" && shasum -a 256 "${NAME}.tar.gz" install.sh >SHA256SUMS)

step "done"
cat "$OUT/BINARIES.sha256" "$OUT/SHA256SUMS"
