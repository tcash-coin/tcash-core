#!/usr/bin/env bash
# Tests release/install.sh, the one-line installer (PLAN P57), against a fake local release.
#
# Usage: tools/install-sh-test.sh [<test tcash> [<release tcash>]]
#   test tcash:    a `tcash` built with the tests-only feature `test-release-keys` (default: built
#                  here into cli/target/test-release-keys/release/tcash), which trusts
#                  TCASH_INSTALL_TEST_PUBKEY with TCASH_INSTALL_TEST=1;
#   release tcash: one built as a release builds it, without that feature (default: built here,
#                  cli/target/release/tcash). It must refuse the test-signed release (INST13).
#
# It builds a release directory like a real one: tcash-v0.0.1-test-<platform>.tar.gz holding that
# `tcash` and stand-in scripts for zebrad and the wallet, install.sh, IMAGE-DIGESTS, SHA256SUMS
# listing all three, and SHA256SUMS.minisig signed with a key made for the test (the release key
# is offline). The installer reads it through its test-only settings (TCASH_INSTALL_TEST=1 with
# TCASH_INSTALL_BASE_URL=file:///…/ and TCASH_INSTALL_TEST_PUBKEY), which it passes on to `tcash
# install` (it trusts that key only with TCASH_INSTALL_TEST=1). The first install starts from an
# empty home, as a new user's; the others first run `tcash init --network regtest` with the test
# key in config.toml (the init-first path).
#
# Checks, each in a new HOME: an install without minisign on the PATH (tcash alone verifies the
# signature) puts every binary into ~/.tcash/bin with a verified manifest and adds one marked PATH
# line to the profiles (~/.profile, ~/.bashrc, ~/.zshrc for SHELL=zsh, fish's conf.d when ~/.config/
# fish exists), and a second run adds none; the PATH line works in sh; --no-modify-path and
# TCASH_NO_MODIFY_PATH=1 leave the profiles alone; TCASH_HOME is respected; a tampered archive is
# refused (hash mismatch) and nothing is installed; with minisign: a valid signature is reported
# and a release not signed by the expected key is refused; --version picks the release and
# refuses another; the test settings are refused without TCASH_INSTALL_TEST=1; a release tcash
# ignores the test key in the environment (INST13) and in config.toml (audit T6); the installer's
# release key is the one built into tcash. Needs minisign (to sign the fake release; brew or apt
# install minisign) and shellcheck (optional: the installer is checked when it is installed).
set -euo pipefail

REPO=$(cd "$(dirname "$0")/.." && pwd)
INSTALLER=$REPO/release/install.sh
if [ $# -ge 1 ]; then TCASH=$1; else
  (cd "$REPO/cli" && CARGO_TARGET_DIR=target/test-release-keys cargo build --release --locked \
    --features test-release-keys --bin tcash)
  TCASH=$REPO/cli/target/test-release-keys/release/tcash
fi
if [ $# -ge 2 ]; then RELEASE_TCASH=$2; else
  (cd "$REPO/cli" && cargo build --release --locked --bin tcash)
  RELEASE_TCASH=$REPO/cli/target/release/tcash
fi
[ -x "$TCASH" ] && [ -x "$RELEASE_TCASH" ] || { echo "FAIL: no tcash at $TCASH or $RELEASE_TCASH" >&2; exit 1; }
command -v minisign >/dev/null || { echo "FAIL: minisign is needed to sign the test release" >&2; exit 1; }
WORK=$(mktemp -d "${TMPDIR:-/tmp}/tcash-install-test.XXXXXX")
trap 'rm -rf "$WORK"' EXIT
fail() { echo "FAIL: $*" >&2; exit 1; }
step() { echo; echo "== $*"; }

case "$(uname -s)-$(uname -m)" in
  Linux-x86_64) PLAT=linux-x86_64 ;;
  Darwin-arm64) PLAT=macos-aarch64 ;;
  *) echo "SKIP: no release archive for $(uname -s) $(uname -m)"; exit 0 ;;
esac
VERSION=v0.0.1-test

if command -v shellcheck >/dev/null; then
  step "shellcheck"
  shellcheck -s sh "$INSTALLER"
fi

step "the installer's release key is the one built into tcash"
KEY_SH=$(sed -n "s/^TESTNET_RELEASE_PUBLIC_KEY='\(.*\)'$/\1/p" "$INSTALLER")
KEY_RS=$(tr -d '\n' <"$REPO/cli/tcash-core/src/names.rs" |
  sed -n 's/.*pub const TESTNET_RELEASE_PUBLIC_KEY: &str = *"\([^"]*\)".*/\1/p')
[ -n "$KEY_SH" ] && [ "$KEY_SH" = "$KEY_RS" ] || fail "install.sh key '$KEY_SH' != names.rs key '$KEY_RS'"

# release DIR VERSION [TCASH]: a signed fake release in DIR (with TCASH as its tcash).
release() {
  local dir=$1 version=$2 cli=${3:-$TCASH} name stage
  [ -n "$cli" ] || cli=$TCASH
  name=tcash-$version-$PLAT
  stage=$WORK/stage-$version/$name
  mkdir -p "$stage" "$dir"
  cp "$cli" "$stage/tcash"
  printf '#!/bin/sh\necho zebrad stand-in\n' >"$stage/zebrad"
  printf '#!/bin/sh\n' >"$stage/tcash-wallet-zebra"
  # The wallet's offline commands that `init` runs, as cli/tcash/tests/cli.rs's fake_build.
  cat >"$stage/tcash-wallet" <<'EOF'
#!/bin/sh
case "$*" in
  --version) echo "tcash-wallet 0.0.0-test" ;;
  *generate-encryption-identity*) touch "$2/encryption-identity.txt" ;;
  *init-wallet-encryption*) touch "$2/wallet.db" ;;
  *generate-mnemonic*) echo "Seed fingerprint: zip32seedfp1test" ;;
esac
EOF
  chmod 755 "$stage"/*
  (cd "$WORK/stage-$version" && tar -czf "$dir/$name.tar.gz" "$name")
  cp "$INSTALLER" "$dir/install.sh"
  echo "ghcr.io/tcash-coin/tcash-node:$version@sha256:$(printf '0%.0s' $(seq 64))" >"$dir/IMAGE-DIGESTS"
  (cd "$dir" && for f in "$name.tar.gz" install.sh IMAGE-DIGESTS; do
    if command -v sha256sum >/dev/null; then sha256sum "$f"; else shasum -a 256 "$f"; fi
  done >SHA256SUMS)
  minisign -S -s "$WORK/test.key" -m "$dir/SHA256SUMS" -t "TCASH $version" >/dev/null
}

step "with wget (no curl), a redirect to http:// is refused; https:// redirects are followed"
mkdir -p "$WORK/fakebin"
# A stand-in wget: writes the file, and prints the response headers named by $FAKE_LOCATION.
cat >"$WORK/fakebin/wget" <<'EOF'
#!/bin/sh
while [ $# -gt 1 ]; do [ "$1" = -O ] && out=$2; shift; done
echo data >"$out"
printf '  HTTP/1.1 302 Found\n  Location: %s\n  HTTP/1.1 200 OK\n' "$FAKE_LOCATION" >&2
EOF
chmod 755 "$WORK/fakebin/wget"
wget_fetch() { # <Location header>: runs the installer's fetch_wget with the stand-in
  FAKE_LOCATION=$1 PATH="$WORK/fakebin:$PATH" sh -c "
    say() { :; }; err() { echo \"error: \$*\"; exit 1; }
    $(sed -n '/^fetch_wget() {/,/^}/p' "$INSTALLER")
    fetch_wget https://github.com/x \"\$1\"" sh "$WORK/wget.out" 2>&1
}
OUT=$(wget_fetch "http://evil.example/x") && fail "followed a redirect to http://: $OUT"
grep -qF "redirects to a URL that isn't https://" <<<"$OUT" || fail "no refusal: $OUT"
[ ! -e "$WORK/wget.out" ] || fail "kept the file fetched through http://"
OUT=$(wget_fetch "https://objects.githubusercontent.com/x") || fail "refused an https:// redirect: $OUT"
[ -f "$WORK/wget.out" ] && [ ! -e "$WORK/wget.out.headers" ] || fail "no file, or headers left"
OUT=$(wget_fetch "/relative/x") || fail "refused a relative redirect: $OUT"

step "a signed fake release"
minisign -G -W -p "$WORK/test.pub" -s "$WORK/test.key" >/dev/null
PUB=$(sed -n 2p "$WORK/test.pub")
# releases ROOT [TCASH]: a releases directory laid out as GitHub's: ROOT/download/<version>/
# with the signed release, and ROOT/latest/download/ with only its SHA256SUMS (the installer
# must take everything else from the version's own directory, as "latest" can move meanwhile).
releases() {
  release "$1/download/$VERSION" "$VERSION" "${2:-}"
  mkdir -p "$1/latest/download"
  cp "$1/download/$VERSION/SHA256SUMS" "$1/latest/download/SHA256SUMS"
}
ROOT=$WORK/releases
releases "$ROOT"
cat "$ROOT/download/$VERSION/SHA256SUMS"

# The PATH without minisign's directory (empty when minisign is in a system directory).
NO_MINISIGN_PATH=
mdir=$(dirname "$(command -v minisign)")
case "$mdir" in
  /usr/bin | /bin) ;;
  *) NO_MINISIGN_PATH=$(printf '%s' "$PATH" | tr ':' '\n' | grep -vxF "$mdir" | paste -sd: -) ;;
esac

# home NAME [fresh]: a new HOME, initialized on Regtest with the test key trusted in config.toml
# (the init-first path); with `fresh`, left empty, as for a new user (the installer passes
# TCASH_INSTALL_TEST_PUBKEY on to tcash, which reads it only with TCASH_INSTALL_TEST=1).
home() {
  H=$WORK/$1
  mkdir -p "$H"
  [ "${2:-}" != fresh ] || return 0
  local th=${TH:-$H/.tcash}
  TCASH_HOME=$th TCASH_NO_UPDATE_CHECK=1 "$TCASH" init --network regtest --json >/dev/null
  sed -i.bak "s|^trusted_public_keys = \[\]|trusted_public_keys = [\"$PUB\"]|" "$th/config.toml"
  grep -q "$PUB" "$th/config.toml" || fail "could not trust the test key"
}

# run <expected exit> [VAR=value ...] -- [installer args]: runs the installer as `curl | sh` does
# (the script on stdin, stdin not a terminal) in $H, output in $OUT.
run() {
  local want=$1 code=0; shift
  local envs=()
  while [ "$1" != -- ]; do envs+=("$1"); shift; done
  shift
  OUT=$(env -i HOME="$H" PATH="${RUN_PATH:-$PATH}" SHELL="${RUN_SHELL:-/bin/bash}" TMPDIR="$WORK" \
    TCASH_NO_UPDATE_CHECK=1 TCASH_INSTALL_TEST=1 TCASH_INSTALL_BASE_URL="file://$ROOT/" \
    TCASH_INSTALL_TEST_PUBKEY="$PUB" ${envs[@]+"${envs[@]}"} sh -s -- "$@" <"$INSTALLER" 2>&1) || code=$?
  [ "$code" = "$want" ] || fail "installer exited $code, expected $want: $OUT"
}
has() { grep -qF -- "$1" <<<"$OUT" || fail "no '$1' in: $OUT"; }
lines() { grep -cF '# added by the TCASH installer' "$1" 2>/dev/null || true; }

if [ -n "$NO_MINISIGN_PATH" ]; then
  step "a fresh install without minisign (no init yet): tcash verifies the signature, PATH lines added once"
  home a fresh
  mkdir -p "$H/.config/fish"
  RUN_PATH=$NO_MINISIGN_PATH run 0 --
  has "minisign is not installed"
  has "SHA-256 matches SHA256SUMS"
  has "TCASH $VERSION is installed in $H/.tcash/bin"
  has "tcash mine start"
  has "Next, 'tcash init' creates your wallet"
  [ ! -e "$H/.tcash/config.toml" ] || fail "the installer ran init"
  for b in tcash zebrad tcash-wallet tcash-wallet-zebra; do
    [ -x "$H/.tcash/bin/$b" ] || fail "$b not installed"
  done
  cmp "$TCASH" "$H/.tcash/bin/tcash" || fail "bin/tcash is not the release's"
  grep -q '"release_version": "'"$VERSION"'"' "$H/.tcash/bin/MANIFEST.json" || fail "manifest: $(cat "$H/.tcash/bin/MANIFEST.json")"
  grep -q "\"public_key\": \"$PUB\"" "$H/.tcash/bin/MANIFEST.json" || fail "no verified signature in the manifest"
  for f in .profile .bashrc .config/fish/conf.d/tcash.fish; do
    [ "$(lines "$H/$f")" = 1 ] || fail "$f: $(cat "$H/$f" 2>&1)"
  done
  [ ! -e "$H/.zshrc" ] || fail ".zshrc written for SHELL=bash"
  RUN_PATH=$NO_MINISIGN_PATH run 0 --
  for f in .profile .bashrc .config/fish/conf.d/tcash.fish; do
    [ "$(lines "$H/$f")" = 1 ] || fail "second run: $f: $(cat "$H/$f")"
  done
  has "is already installed; nothing changed" # tcash install, the second time
  # The line puts bin/ on the PATH of a new shell, once.
  P=$(env -i HOME="$H" PATH=/usr/bin:/bin sh -c '. "$HOME/.profile"; . "$HOME/.profile"; echo "$PATH"')
  [ "$P" = "$H/.tcash/bin:/usr/bin:/bin" ] || fail "PATH after .profile: $P"
  for t in "$H"/.tcash/.install-tmp.* "$WORK"/tcash-install.*; do
    [ ! -e "$t" ] || fail "temporary files left: $t"
  done
else
  echo "(minisign is in a system directory: the install without minisign is not tested here)"
fi

step "install with minisign: the signature is checked first; zsh profile; TCASH_HOME"
TH=$WORK/b-data
home b
RUN_SHELL=/bin/zsh run 0 TCASH_HOME="$TH" --
unset TH
has "SHA256SUMS: signature verified (minisign"
has "Keep TCASH_HOME=$WORK/b-data set"
[ -x "$WORK/b-data/bin/tcash" ] || fail "TCASH_HOME/bin/tcash not installed"
[ ! -e "$H/.tcash" ] || fail "installed into ~/.tcash despite TCASH_HOME"
if [ "$(lines "$H/.zshrc")" != 1 ] || ! grep -qF "$WORK/b-data/bin" "$H/.zshrc"; then
  fail ".zshrc: $(cat "$H/.zshrc" 2>&1)"
fi

step "--no-modify-path and TCASH_NO_MODIFY_PATH=1 leave the profiles alone; --version"
home c
run 0 -- --no-modify-path --version "$VERSION"
[ ! -e "$H/.profile" ] && [ ! -e "$H/.bashrc" ] || fail "profiles written with --no-modify-path"
has "add $H/.tcash/bin to your PATH"
home d
run 0 TCASH_NO_MODIFY_PATH=1 -- -y
[ ! -e "$H/.profile" ] || fail "profiles written with TCASH_NO_MODIFY_PATH=1"
home e
# A version directory that serves another version's files is refused.
cp -R "$ROOT/download/$VERSION" "$ROOT/download/v9.9.9-test"
run 1 -- --version v9.9.9-test
has "the release at file://$ROOT/download/v9.9.9-test/ is $VERSION, not v9.9.9-test"
[ ! -e "$H/.tcash/bin/tcash" ] || fail "installed another version than asked"

step "a profile that can't be written is a warning, not a failure (the install is done)"
home j
printf 'export X=1\n' >"$H/.profile"
chmod 444 "$H/.profile"
run 0 --
has "warning: can't write $H/.profile"
has "To use it, add $H/.tcash/bin to your PATH"
[ -x "$H/.tcash/bin/tcash" ] || fail "not installed"
[ "$(lines "$H/.bashrc")" = 1 ] || fail ".bashrc not written: $(cat "$H/.bashrc" 2>&1)"
[ "$(cat "$H/.profile")" = "export X=1" ] || fail ".profile changed"
chmod 644 "$H/.profile"

step "run as root: a warning (it installs into root's home, which is rarely meant)"
mkdir -p "$WORK/fakeroot"
cat >"$WORK/fakeroot/id" <<'EOF'
#!/bin/sh
if [ "$1" = -u ]; then echo 0; else exec /usr/bin/id "$@"; fi
EOF
chmod 755 "$WORK/fakeroot/id"
home k
RUN_PATH="$WORK/fakeroot:$PATH" run 0 --
has "warning: running as root: TCASH goes into $H/.tcash"
home l
run 0 --
if grep -qF "running as root" <<<"$OUT"; then fail "root warning for a normal user"; fi

step "a tampered archive is refused and nothing is installed"
cp -R "$ROOT" "$WORK/tampered"
printf 'x' >>"$WORK/tampered/download/$VERSION/tcash-$VERSION-$PLAT.tar.gz"
home f
ROOT_SAVE=$ROOT ROOT=$WORK/tampered
run 1 --
ROOT=$ROOT_SAVE
has "does not match SHA256SUMS"
[ ! -e "$H/.tcash/bin/zebrad" ] && [ ! -e "$H/.profile" ] || fail "something was installed from a tampered archive"

step "a tcash that can't be executed (exit 126, as on a noexec mount) is named as such, not glibc"
printf '#!/bin/sh\nexit 126\n' >"$WORK/tcash-126"
chmod 755 "$WORK/tcash-126"
ROOT_SAVE=$ROOT ROOT=$WORK/rel-126
releases "$ROOT" "$WORK/tcash-126"
home i
run 1 --
ROOT=$ROOT_SAVE
has "exit 126: permission denied"
if grep -qF glibc <<<"$OUT"; then fail "blamed glibc: $OUT"; fi
for t in "$H"/.tcash/.install-tmp.*; do [ ! -e "$t" ] || fail "temporary files left: $t"; done

step "a release tcash (no test-release-keys feature) ignores the test key: verification fails (INST13)"
ROOT_SAVE=$ROOT ROOT=$WORK/rel-release
releases "$ROOT" "$RELEASE_TCASH"
home m fresh
run 1 --
ROOT=$ROOT_SAVE
has "SHA256SUMS is not signed by a trusted TCASH release key"
has "tcash install failed"
[ ! -e "$H/.tcash/bin/zebrad" ] || fail "a release tcash installed a test-signed release"
if grep -qF "test release key" <<<"$OUT"; then fail "a release tcash read the test key: $OUT"; fi

step "a release tcash ignores a key added to config.toml: verification fails (audit T6)"
ROOT_SAVE=$ROOT ROOT=$WORK/rel-release
home n
run 1 --
ROOT=$ROOT_SAVE
has "SHA256SUMS is not signed by a trusted TCASH release key"
[ ! -e "$H/.tcash/bin/zebrad" ] || fail "a release tcash trusted a key from config.toml"

step "with minisign, a release not signed by the expected key is refused"
home g
run 1 TCASH_INSTALL_TEST_PUBKEY="$KEY_SH" --
has "SHA256SUMS is not signed by the TCASH release key"
[ ! -e "$H/.tcash/bin/zebrad" ] || fail "installed a release signed by another key"

step "the test settings need TCASH_INSTALL_TEST=1"
home h
run 1 TCASH_INSTALL_TEST= --
has "for the installer's tests only"
run 1 TCASH_INSTALL_BASE_URL="https://example.invalid/" --
has "must be a file:///"

echo
echo PASS
