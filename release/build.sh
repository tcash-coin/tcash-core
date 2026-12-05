#!/usr/bin/env bash
# Reproducible TCASH release build for Linux x86-64 (release/RELEASING.md).
#
# Usage: release/build.sh <version> [<commit-ish>] [<output-dir>]
#   version:     the release name, e.g. v0.1.0-testnet. It names the tarball.
#   commit-ish:  what to build. Default: the tag named <version>.
#   output-dir:  default release/dist.
#
# Builds zebrad, tcash-wallet (+ tcash-wallet-zebra), tcash-keygen, tcash-nheqminer and the
# `tcash` CLI from a `git archive` of the commit (never from the working tree) in the pinned build container, and
# writes <output-dir>/tcash-<version>-linux-x86_64.tar.gz, install.sh (the one-line installer, from
# the commit), SHA256SUMS (both) and BINARIES.sha256.
#
# Needs git and Docker. On a machine that isn't x86-64, Docker emulates it: the result is the
# same, but the build takes several times longer.
#
# Environment:
#   TCASH_BUILD_PLATFORM  default linux/amd64. linux/arm64 is for testing these scripts only: it
#                         has no miner and is not a release target.
#   ZEBRAD_FEATURES, WALLET_FEATURES, TCASH_SKIP_CHECKS, TCASH_COMPONENTS: see
#                         release/build-in-container.sh. For debugging only: any of them set
#                         makes the build refuse, unless TCASH_NOT_A_RELEASE=1 says it is not a
#                         release (audit FC-32 (e): a setting left in the shell must not silently
#                         change a release). BUILD-INFO.txt then says NOT A RELEASE.
set -euo pipefail

[ $# -ge 1 ] || { sed -n '2,20p' "$0" | sed 's/^# \{0,1\}//'; exit 2; }
VERSION=$1
COMMITISH=${2:-$VERSION}
REPO=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
OUT=${3:-$REPO/release/dist}
PLATFORM=${TCASH_BUILD_PLATFORM:-linux/amd64}
IMAGE=tcash-release-build:${PLATFORM#linux/}

case "$VERSION" in
  v[0-9]*.[0-9]*.[0-9]*) ;;
  *) echo "version must look like v0.1.0-testnet, got: $VERSION" >&2; exit 2 ;;
esac

overrides=""
for v in ZEBRAD_FEATURES WALLET_FEATURES TCASH_SKIP_CHECKS TCASH_COMPONENTS; do
  [ -z "${!v+x}" ] || overrides="$overrides $v"
done
if [ -n "$overrides" ] && [ "${TCASH_NOT_A_RELEASE:-}" != 1 ]; then
  echo "set in the environment:$overrides. A release build takes none of them: unset them, or set" >&2
  echo "TCASH_NOT_A_RELEASE=1 for a debugging build (BUILD-INFO.txt then says NOT A RELEASE)" >&2
  exit 2
fi

COMMIT=$(git -C "$REPO" rev-parse --verify "${COMMITISH}^{commit}")
EPOCH=$(git -C "$REPO" log -1 --format=%ct "$COMMIT")
mkdir -p "$OUT"
OUT=$(cd "$OUT" && pwd)
if [ -n "$(ls -A "$OUT")" ]; then
  echo "output directory is not empty: $OUT" >&2
  exit 1
fi

echo "building TCASH $VERSION from commit $COMMIT (commit time $EPOCH) for $PLATFORM"

# The container is built from the committed Dockerfile, like everything else.
git -C "$REPO" show "$COMMIT:release/Dockerfile.build" |
  docker build --platform "$PLATFORM" -t "$IMAGE" -f - "$REPO/release"

git -C "$REPO" archive --format=tar "$COMMIT" |
  docker run --rm -i --platform "$PLATFORM" \
    --user "$(id -u):$(id -g)" \
    -e TCASH_VERSION="$VERSION" -e TCASH_COMMIT="$COMMIT" -e SOURCE_DATE_EPOCH="$EPOCH" \
    -e ZEBRAD_FEATURES -e WALLET_FEATURES -e TCASH_SKIP_CHECKS -e CARGO_BUILD_JOBS -e TCASH_COMPONENTS \
    -e HOME=/build \
    -v "$OUT":/out \
    "$IMAGE" \
    bash -c 'mkdir /build/tcash && tar -x -C /build/tcash && exec bash /build/tcash/release/build-in-container.sh'

echo
echo "release files in $OUT:"
ls -l "$OUT"
