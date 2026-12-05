#!/usr/bin/env bash
# Builds the separate GPL GPU miner package tcash-nheqminer-cuda for Linux x86-64
# (PLAN-ONBOARDING §7.1; release/RELEASING.md, "GPU miner package").
#
# Usage: release/build-cuda.sh <version> [<commit-ish>] [<output-dir>]
#   version:     the release name, e.g. v0.1.0-testnet (the same as the main release).
#   commit-ish:  what to build. Default: the tag named <version>.
#   output-dir:  default release/dist-cuda.
#
# Builds tcash-nheqminer with the NVIDIA CUDA solver cuda_djezo (GPL-3.0) from a `git archive` of
# the commit, in release/Dockerfile.build-cuda, and writes
# <output-dir>/tcash-nheqminer-cuda-<version>-linux-x86_64.tar.gz, its SHA256SUMS line and
# BINARIES.sha256. This package is never part of the main archive: `tcash install --gpu` fetches it.
# Its SHA256SUMS line is added to the release's SHA256SUMS before signing.
#
# Needs git and Docker; no GPU (nothing runs on a GPU during the build).
# Environment: TCASH_SKIP_CHECKS, CARGO_BUILD_JOBS (see build-cuda-in-container.sh).
set -euo pipefail

[ $# -ge 1 ] || { sed -n '2,18p' "$0" | sed 's/^# \{0,1\}//'; exit 2; }
VERSION=$1
COMMITISH=${2:-$VERSION}
REPO=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
OUT=${3:-$REPO/release/dist-cuda}
PLATFORM=linux/amd64
IMAGE=tcash-release-build-cuda:amd64

case "$VERSION" in
  v[0-9]*.[0-9]*.[0-9]*) ;;
  *) echo "version must look like v0.1.0-testnet, got: $VERSION" >&2; exit 2 ;;
esac

COMMIT=$(git -C "$REPO" rev-parse --verify "${COMMITISH}^{commit}")
EPOCH=$(git -C "$REPO" log -1 --format=%ct "$COMMIT")
mkdir -p "$OUT"
OUT=$(cd "$OUT" && pwd)
if [ -n "$(ls -A "$OUT")" ]; then
  echo "output directory is not empty: $OUT" >&2
  exit 1
fi

echo "building tcash-nheqminer-cuda $VERSION from commit $COMMIT for $PLATFORM"
git -C "$REPO" show "$COMMIT:release/Dockerfile.build-cuda" |
  docker build --platform "$PLATFORM" -t "$IMAGE" -f - "$REPO/release"

git -C "$REPO" archive --format=tar "$COMMIT" |
  docker run --rm -i --platform "$PLATFORM" \
    --user "$(id -u):$(id -g)" \
    -e TCASH_VERSION="$VERSION" -e TCASH_COMMIT="$COMMIT" -e SOURCE_DATE_EPOCH="$EPOCH" \
    -e TCASH_SKIP_CHECKS -e CARGO_BUILD_JOBS -e HOME=/build \
    -v "$OUT":/out \
    "$IMAGE" \
    bash -c 'mkdir /build/tcash && tar -x -C /build/tcash && exec bash /build/tcash/release/build-cuda-in-container.sh'

echo
echo "GPU package files in $OUT:"
ls -l "$OUT"
