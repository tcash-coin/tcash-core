#!/usr/bin/env bash
# Checks that the TCASH release build is reproducible (release/RELEASING.md).
#
# Usage:
#   release/check-reproducible.sh <version> [<commit-ish>]
#       Builds the commit twice, in two fresh containers, and compares the results byte for byte.
#   release/check-reproducible.sh <version> <commit-ish> --against <SHA256SUMS>
#       Builds once and compares with a published SHA256SUMS (anyone can check a release this way).
#       The published file lists every platform's archive: only the line of the archive built
#       here is compared.
#   release/check-reproducible.sh --macos <version> [<commit-ish>] [--against <SHA256SUMS>]
#       The same for the macOS Apple Silicon archive, with release/build-macos.sh, on an Apple
#       Silicon Mac. Only a Mac with the same Xcode and protoc is expected to match (RELEASING.md).
#
# Exit status 0 means every file matches. Work directory: release/repro (release/repro-macos with
# --macos; must not exist).
set -euo pipefail

BUILD=build.sh
REPRO=repro
if [ "${1:-}" = --macos ]; then BUILD=build-macos.sh REPRO=repro-macos; shift; fi
[ $# -ge 1 ] || { sed -n '2,16p' "$0" | sed 's/^# \{0,1\}//'; exit 2; }
VERSION=$1
COMMITISH=${2:-$VERSION}
AGAINST=
if [ "${3:-}" = --against ]; then AGAINST=${4:?--against needs a SHA256SUMS file}; fi

HERE=$(cd "$(dirname "$0")" && pwd)
# Resolved once, so that both builds use the same commit even if a branch moves meanwhile.
COMMITISH=$(git -C "$HERE" rev-parse --verify "${COMMITISH}^{commit}")
WORK=$HERE/$REPRO
[ ! -e "$WORK" ] || { echo "remove $WORK first" >&2; exit 1; }

"$HERE/$BUILD" "$VERSION" "$COMMITISH" "$WORK/a"
if [ -n "$AGAINST" ]; then
  mkdir "$WORK/b"
  # The line(s) for the archive(s) built here; a missing line is a mismatch.
  while read -r _ name; do
    awk -v n="$name" '$2 == n || $2 == "*" n' "$AGAINST"
  done <"$WORK/a/SHA256SUMS" >"$WORK/b/SHA256SUMS"
else
  "$HERE/$BUILD" "$VERSION" "$COMMITISH" "$WORK/b"
  # Narrows a mismatch down to a binary.
  diff "$WORK/a/BINARIES.sha256" "$WORK/b/BINARIES.sha256" || true
fi

echo
if diff "$WORK/a/SHA256SUMS" "$WORK/b/SHA256SUMS"; then
  [ -n "$AGAINST" ] || cmp "$WORK"/a/*.tar.gz "$WORK"/b/*.tar.gz
  echo "REPRODUCIBLE: $(cat "$WORK/a/SHA256SUMS")"
  # A debugging build (release/build.sh, TCASH_NOT_A_RELEASE) is reproducible, but not a release.
  if tar -xzOf "$(ls "$WORK"/a/*.tar.gz | head -1)" --wildcards '*/BUILD-INFO.txt' | grep 'NOT A RELEASE'; then
    echo "(NOT A RELEASE BUILD: see BUILD-INFO.txt)"
  fi
else
  echo "NOT REPRODUCIBLE: the SHA256SUMS above differ" >&2
  exit 1
fi
