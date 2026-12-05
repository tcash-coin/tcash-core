#!/bin/sh
# The TCASH installer (PLAN P57): installs `tcash`, the node and the wallet into ~/.tcash/bin.
#
#   curl -fsSL https://tcash.one/install.sh | sh
#   curl -fsSL https://tcash.one/install.sh | sh -s -- --version v0.1.0-testnet --no-modify-path
#
# What it does, on Linux x86-64 and macOS on Apple Silicon:
#   1. finds the newest release on GitHub (or takes --version's), then downloads SHA256SUMS,
#      SHA256SUMS.minisig and this computer's archive from that version's directory, over HTTPS
#      only;
#   2. checks the archive's SHA-256 against SHA256SUMS and, if `minisign` is installed, the
#      signature of SHA256SUMS with the TCASH Testnet release key below;
#   3. unpacks it in a temporary directory in the data directory and runs the archive's own `tcash install` on these
#      files, which verifies the signature again with the key built into `tcash` (with or without
#      minisign) and installs every binary, tcash included, into ~/.tcash/bin ($TCASH_HOME/bin);
#   4. adds that directory to the PATH of new shells: one marked line in the shell profiles
#      (sh, bash, zsh; fish if present), added once.
# Then: `tcash init` and `tcash mine start`. Later updates: `tcash update`.
#
# Options (or environment variables):
#   -y, --yes           don't ask (TCASH_YES=1). It never asks when stdin isn't a terminal,
#                       as with `curl ... | sh`.
#   --no-modify-path    leave the shell profiles alone (TCASH_NO_MODIFY_PATH=1)
#   --version VERSION   install this release (e.g. v0.1.0-testnet) instead of the newest
#   -h, --help          this text
# TCASH_HOME            the data directory (default ~/.tcash); binaries go into its bin/.
#
# It needs no root rights and changes nothing outside the data directory, the shell profiles
# and a temporary directory it removes. Its source: release/install.sh in the TCASH repository;
# every release lists it in the signed SHA256SUMS. Windows: use WSL 2 (Ubuntu), then run this
# inside it, or Docker Desktop with the tcash-node image.
#
# Tests only (tools/install-sh-test.sh). They can't change what is trusted: the base URL only
# says where files come from, and the key only feeds the optional minisign pre-check; the
# archive's tcash then verifies SHA256SUMS.minisig with its built-in key, and a release tcash
# ignores any key in the environment (only a build with the test-release-keys feature, never a
# release, reads TCASH_INSTALL_TEST_PUBKEY). With TCASH_INSTALL_TEST=1, TCASH_INSTALL_BASE_URL may
# name a local releases directory as file:///path/ (holding latest/download/ and
# download/<version>/, as GitHub does) and TCASH_INSTALL_TEST_PUBKEY a test key.
# Both are refused without TCASH_INSTALL_TEST=1.

set -u

# The TCASH Testnet release key (minisign, key ID B0D885FECE8F4021): the same key as
# RELEASE_PUBLIC_KEYS in cli/tcash-core/src/names.rs (a test checks that they match).
TESTNET_RELEASE_PUBLIC_KEY='RWQhQI/O/oXYsI2T87+xYkDtgZ2aSz460gqTzoPbF8yN8XzeYFHmIYaa'
RELEASES='https://github.com/tcash-coin/tcash-core/releases'
DOCKER_HINT='run the node in Docker: docker run -d --name tcash-node -v tcash-data:/data ghcr.io/tcash-coin/tcash-node:testnet'
MARK='# added by the TCASH installer'

say() { printf 'tcash-install: %s\n' "$*" >&2; }
err() {
  printf 'error: %s\n' "$*" >&2
  exit 1
}

usage() {
  cat <<'USAGE'
The TCASH installer: installs tcash, the node and the wallet into ~/.tcash/bin.

usage: curl -fsSL https://tcash.one/install.sh | sh -s -- [options]

  -y, --yes           don't ask (TCASH_YES=1); it never asks when stdin isn't a terminal
  --no-modify-path    leave the shell profiles alone (TCASH_NO_MODIFY_PATH=1)
  --version VERSION   install this release (e.g. v0.1.0-testnet) instead of the newest
  -h, --help          this text

TCASH_HOME: the data directory (default ~/.tcash); binaries go into its bin/.
USAGE
}

# The release archive's platform name for this computer, or an error saying what to use.
platform() {
  os=$(uname -s) || err "uname failed"
  arch=$(uname -m) || err "uname failed"
  case "$os" in
    Linux)
      case "$arch" in
        x86_64 | amd64) echo linux-x86_64 ;;
        *) err "there is no TCASH build for Linux on $arch (builds: Linux x86-64, macOS on Apple Silicon); $DOCKER_HINT" ;;
      esac
      ;;
    Darwin)
      # A shell under Rosetta reports x86_64 on an Apple Silicon Mac.
      if [ "$arch" = x86_64 ] && [ "$(sysctl -n sysctl.proc_translated 2>/dev/null)" = 1 ]; then
        arch=arm64
      fi
      case "$arch" in
        arm64 | aarch64) echo macos-aarch64 ;;
        *) err "there is no TCASH build for Intel Macs (only Apple Silicon); $DOCKER_HINT" ;;
      esac
      ;;
    MINGW* | MSYS* | CYGWIN* | Windows_NT)
      err "there is no Windows build: install WSL 2 (wsl --install, Ubuntu) and run this installer inside it, or use Docker Desktop and $DOCKER_HINT"
      ;;
    *) err "there is no TCASH build for $os $arch (builds: Linux x86-64, macOS on Apple Silicon); $DOCKER_HINT" ;;
  esac
}

need() {
  command -v "$1" >/dev/null 2>&1 || err "this installer needs '$1': install it, then run the installer again"
}

# fetch URL FILE: HTTPS only (TLS 1.2 or newer, redirects too), with curl (preferred) or wget; a
# test's file:// URL is copied.
fetch() {
  case "$1" in
    file://*)
      [ "$TEST" = 1 ] || err "refusing $1: releases are downloaded over https:// only"
      cp "${1#file://}" "$2" 2>/dev/null || err "can't download $1"
      return
      ;;
    https://*) ;;
    *) err "refusing $1: releases are downloaded over https:// only" ;;
  esac
  if command -v curl >/dev/null 2>&1; then
    curl --proto '=https' --tlsv1.2 -fsSL --retry 3 -o "$2" "$1" || err "can't download $1"
  elif command -v wget >/dev/null 2>&1; then
    fetch_wget "$1" "$2"
  else
    err "this installer needs curl or wget"
  fi
}

# fetch_wget URL FILE: wget, when there is no curl. wget's --https-only governs only recursive
# downloads, not redirects, so the response headers (-S) are checked: a redirect to anything but
# https:// is refused (relative redirects stay on the same https:// host). Even a file fetched
# over plain HTTP couldn't pass: the archive must match the signed SHA256SUMS, which tcash
# verifies with its built-in key.
fetch_wget() {
  wget --https-only --secure-protocol=TLSv1_2 -q -S -O "$2" "$1" 2>"$2.headers" ||
    err "can't download $1"
  if grep -i '^ *location: *[a-z][a-z0-9+.-]*:' "$2.headers" | grep -viq '^ *location: *https://'; then
    rm -f "$2" "$2.headers"
    err "refusing $1: it redirects to a URL that isn't https://"
  fi
  rm -f "$2.headers"
}

# pick_archive: this platform's main archive in $tmp/SHA256SUMS, tcash-<version>-<platform>.tar.gz
# (not tcash-nheqminer-cuda-…, install.sh or IMAGE-DIGESTS, which it lists too): sets want
# (its SHA-256), archive and found_version.
pick_archive() {
  found=$(awk -v p="$plat" '{ n = $2; sub(/^\*/, "", n);
      if (n ~ ("^tcash-v[0-9][A-Za-z0-9.-]*-" p "\\.tar\\.gz$")) print $1, n }' "$tmp/SHA256SUMS")
  [ -n "$found" ] || err "this release has no archive for $plat"
  [ "$(printf '%s\n' "$found" | wc -l | tr -d ' ')" = 1 ] || err "SHA256SUMS lists several $plat archives"
  want=${found%% *}
  archive=${found#* }
  found_version=${archive#tcash-}
  found_version=${found_version%-"$plat".tar.gz}
  printf '%s' "$want" | grep -Eqx '[0-9a-fA-F]{64}' || err "bad SHA-256 in SHA256SUMS for $archive"
}

sha256() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | cut -d ' ' -f 1
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1" | cut -d ' ' -f 1
  elif command -v openssl >/dev/null 2>&1; then
    openssl dgst -sha256 -r "$1" | cut -d ' ' -f 1
  else
    err "this installer needs sha256sum, shasum or openssl to check the download"
  fi
}

# add_line FILE LINE: appends LINE to FILE unless it is there already. A profile that can't be
# written (read-only, a link into a managed store) is only a warning: the install itself is done,
# and the closing message gives the PATH line to add by hand. Sets PATH_FAILED then.
add_line() {
  if [ -f "$1" ] && grep -qxF "$2" "$1"; then
    return 0
  fi
  if ! mkdir -p "$(dirname "$1")" 2>/dev/null; then
    say "warning: can't create $(dirname "$1"): $BINDIR not added to PATH there"
    PATH_FAILED=1
    return 0
  fi
  # A file that doesn't end with a newline gets one first.
  if { [ -s "$1" ] && [ "$(tail -c 1 "$1" | od -An -c | tr -d ' ')" != '\n' ] &&
    ! { printf '\n' >>"$1"; } 2>/dev/null; } || ! { printf '%s\n' "$2" >>"$1"; } 2>/dev/null; then
    say "warning: can't write $1: $BINDIR not added to PATH there"
    PATH_FAILED=1
    return 0
  fi
  say "added $BINDIR to PATH in $1"
}

# modify_path BINDIR: the marked PATH line in each shell's profile.
modify_path() {
  case "$1" in
    *[\"\$\`\\]* | *"
"*)
      say "not adding $1 to PATH: the path has characters a profile line can't hold; add it yourself"
      return 1
      ;;
  esac
  sh_line="case \":\${PATH}:\" in *\":$1:\"*) ;; *) export PATH=\"$1:\$PATH\" ;; esac  $MARK"
  BINDIR=$1
  PATH_FAILED=0
  add_line "$HOME/.profile" "$sh_line"
  shell=$(basename "${SHELL:-sh}")
  if [ -f "$HOME/.bashrc" ] || [ "$shell" = bash ]; then
    add_line "$HOME/.bashrc" "$sh_line"
  fi
  # bash's login shells read these instead of ~/.profile when they exist.
  for f in "$HOME/.bash_profile" "$HOME/.bash_login"; do
    if [ -f "$f" ]; then add_line "$f" "$sh_line"; fi
  done
  zdot=${ZDOTDIR:-$HOME}
  if [ -f "$zdot/.zshrc" ] || [ "$shell" = zsh ]; then
    add_line "$zdot/.zshrc" "$sh_line"
  fi
  fishdir=${XDG_CONFIG_HOME:-$HOME/.config}/fish
  if command -v fish >/dev/null 2>&1 || [ -d "$fishdir" ]; then
    add_line "$fishdir/conf.d/tcash.fish" "contains -- \"$1\" \$PATH; or set -gx PATH \"$1\" \$PATH  $MARK"
  fi
  [ "$PATH_FAILED" = 0 ]
}

main() {
  yes=${TCASH_YES:-0}
  no_modify_path=${TCASH_NO_MODIFY_PATH:-0}
  version=
  while [ $# -gt 0 ]; do
    case "$1" in
      -y | --yes) yes=1 ;;
      --no-modify-path) no_modify_path=1 ;;
      --version)
        [ $# -ge 2 ] || err "--version needs a version, e.g. --version v0.1.0-testnet"
        version=$2
        shift
        ;;
      --version=*) version=${1#--version=} ;;
      -h | --help)
        usage
        exit 0
        ;;
      *) err "unknown option: $1 (see --help)" ;;
    esac
    shift
  done
  case "$yes" in 0 | '') yes=0 ;; *) yes=1 ;; esac
  case "$no_modify_path" in 0 | '') no_modify_path=0 ;; *) no_modify_path=1 ;; esac
  if [ -n "$version" ]; then
    case "$version" in
      v[0-9]*) ;;
      *) err "--version must look like v0.1.0-testnet, got: $version" ;;
    esac
    case "$version" in
      *[!A-Za-z0-9.-]*) err "--version must look like v0.1.0-testnet, got: $version" ;;
    esac
  fi

  TEST=0
  pubkey=$TESTNET_RELEASE_PUBLIC_KEY
  if [ -n "${TCASH_INSTALL_BASE_URL:-}" ] || [ -n "${TCASH_INSTALL_TEST_PUBKEY:-}" ]; then
    [ "${TCASH_INSTALL_TEST:-}" = 1 ] ||
      err "TCASH_INSTALL_BASE_URL and TCASH_INSTALL_TEST_PUBKEY are for the installer's tests only"
    TEST=1
    pubkey=${TCASH_INSTALL_TEST_PUBKEY:-$pubkey}
  fi
  # The releases' root: <root>/latest/download/ (the newest) and <root>/download/<version>/.
  root=$RELEASES
  if [ -n "${TCASH_INSTALL_BASE_URL:-}" ]; then
    case "$TCASH_INSTALL_BASE_URL" in
      file:///*/) root=${TCASH_INSTALL_BASE_URL%/} ;;
      *) err "TCASH_INSTALL_BASE_URL must be a file:///…/ directory (tests only)" ;;
    esac
  fi
  if [ -n "$version" ]; then
    base="$root/download/$version/"
  else
    base="$root/latest/download/"
  fi

  [ -n "${HOME:-}" ] || err "HOME is not set"
  plat=$(platform) || exit 1
  for c in uname mktemp tar gzip awk grep sed cut od tr; do need "$c"; done
  home=${TCASH_HOME:-$HOME/.tcash}
  case "$home" in /*) ;; *) err "TCASH_HOME must be an absolute path, got: $home" ;; esac
  bindir=$home/bin
  if [ "$(id -u 2>/dev/null)" = 0 ]; then
    say "warning: running as root: TCASH goes into $home, root's own data directory. No root rights are needed: to install for yourself, run the installer as yourself, without sudo"
  fi

  # The download is unpacked and run from inside the data directory, not /tmp, which may be
  # mounted noexec; the directory is removed on exit.
  mkdir -p "$home" || err "can't create $home"
  tmp=$(mktemp -d "$home/.install-tmp.XXXXXX") || err "can't create a temporary directory in $home"
  trap 'rm -rf "$tmp"' EXIT
  trap 'exit 130' INT TERM

  say "downloading the release's checksums from $base"
  fetch "${base}SHA256SUMS" "$tmp/SHA256SUMS"
  pick_archive
  if [ -n "$version" ] && [ "$found_version" != "$version" ]; then
    err "the release at $base is $found_version, not $version"
  fi
  if [ -z "$version" ]; then
    # "latest" can move to a newer release while this runs: everything else, SHA256SUMS too,
    # comes from that version's own directory, so the files always belong together.
    first=$archive
    base="$root/download/$found_version/"
    fetch "${base}SHA256SUMS" "$tmp/SHA256SUMS"
    pick_archive
    [ "$archive" = "$first" ] || err "the release at $base lists $archive, not $first"
  fi
  version=$found_version
  fetch "${base}SHA256SUMS.minisig" "$tmp/SHA256SUMS.minisig"

  if command -v minisign >/dev/null 2>&1; then
    comment=$(minisign -V -Q -P "$pubkey" -m "$tmp/SHA256SUMS" -x "$tmp/SHA256SUMS.minisig" 2>/dev/null) ||
      err "SHA256SUMS is not signed by the TCASH release key: don't use this download"
    case "$comment" in
      "TCASH $version" | "TCASH $version min="*) ;;
      *) err "the signature's trusted comment is '$comment', expected 'TCASH $version'" ;;
    esac
    say "SHA256SUMS: signature verified (minisign, TCASH release key)"
  else
    say "minisign is not installed: tcash install checks the signature below with its built-in key"
  fi

  if [ "$yes" = 0 ] && [ -t 0 ]; then
    printf 'Install TCASH %s into %s? [Y/n] ' "$version" "$bindir" >&2
    read -r answer || answer=n
    case "$answer" in '' | y | Y | yes | Yes) ;; *) err "not installed" ;; esac
  fi

  say "downloading $archive"
  fetch "$base$archive" "$tmp/$archive"
  got=$(sha256 "$tmp/$archive")
  [ "$(printf '%s' "$got" | tr 'A-F' 'a-f')" = "$(printf '%s' "$want" | tr 'A-F' 'a-f')" ] ||
    err "$archive: SHA-256 $got does not match SHA256SUMS ($want): don't use this download"
  say "$archive: SHA-256 matches SHA256SUMS"

  mkdir "$tmp/unpacked" || err "can't create $tmp/unpacked"
  tar -xzf "$tmp/$archive" -C "$tmp/unpacked" || err "can't unpack $archive"
  tcash=$tmp/unpacked/${archive%.tar.gz}/tcash
  [ -f "$tcash" ] && [ -x "$tcash" ] || err "$archive has no tcash"
  rc=0
  "$tcash" --version >/dev/null 2>&1 || rc=$?
  case "$rc:$plat" in
    0:*) ;;
    126:*) err "can't execute $tcash (exit 126: permission denied; is $home on a filesystem mounted noexec?)" ;;
    *:linux-*) err "the release's tcash doesn't run here (exit $rc): it needs glibc 2.36 or newer (Debian 12, Ubuntu 24.04, Fedora 37 or newer); or $DOCKER_HINT" ;;
    *) err "the release's tcash doesn't run here (exit $rc; macOS 11 or newer is needed)" ;;
  esac
  # The archive's tcash verifies SHA256SUMS.minisig with its built-in key and installs.
  "$tcash" install --url "$tmp" --version "$version" ||
    err "tcash install failed (above); nothing else was changed"
  [ -x "$bindir/tcash" ] || err "tcash was not installed into $bindir"

  path_note=
  if [ "$no_modify_path" = 1 ]; then
    path_note="add $bindir to your PATH: export PATH=\"$bindir:\$PATH\""
  elif modify_path "$bindir"; then
    case ":$PATH:" in
      *":$bindir:"*) ;;
      *) path_note="open a new terminal, or run: export PATH=\"$bindir:\$PATH\"" ;;
    esac
  else
    path_note="add $bindir to your PATH: export PATH=\"$bindir:\$PATH\""
  fi

  echo
  echo "TCASH $version is installed in $bindir."
  [ -z "$path_note" ] || echo "To use it, $path_note"
  [ -z "${TCASH_HOME:-}" ] || echo "Keep TCASH_HOME=$TCASH_HOME set when you run tcash."
  echo
  echo "Next:"
  echo "  tcash init         # creates your wallet (TCASH Testnet)"
  echo "  tcash mine start   # starts the node and mines to your wallet"
  echo
  echo "Back up your recovery phrase: tcash wallet backup --show. Updates: tcash update."
}

main "$@"
