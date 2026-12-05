#!/usr/bin/env bash
# Requires bash >= 4 (associative arrays).
# Verify that every librustzcash crate in zebra/Cargo.lock that is sourced from crates.io
# is byte-identical (source files) to the copy in librustzcash/ in this repo, comparing the file
# lists in both directions.
# Usage: tools/verify-librustzcash-base.sh <repo-root> <work-dir>
set -euo pipefail
ROOT=$1; WORK=$2; mkdir -p "$WORK"
# Read the lockfile as upstream shipped it: after Z0, zebra/Cargo.lock has no crates.io sources or
# checksums for these crates. Override UPSTREAM_ZEBRA_REF after each upstream sync.
UPSTREAM_ZEBRA_REF=${UPSTREAM_ZEBRA_REF:-c61ae045b2d37c73a2bea6219fcad74456a7b789}
LOCK="$WORK/upstream-zebra-Cargo.lock"
git -C "$ROOT" show "$UPSTREAM_ZEBRA_REF:zebra/Cargo.lock" > "$LOCK"
# map crate name -> dir in librustzcash
declare -A DIRS
while IFS= read -r f; do
  n=$(sed -n 's/^name = "\(.*\)"/\1/p' "$f" | head -1)
  [ -n "$n" ] && DIRS[$n]=$(dirname "$f")
done < <(find "$ROOT/librustzcash" -name Cargo.toml -not -path '*/target/*' -mindepth 2 -maxdepth 3)
ALLOW="$ROOT/tools/librustzcash-base-known-diffs.txt"
# parse lock: name, version, source, checksum blocks
awk '/^\[\[package\]\]/{if(n)print n,v,s,c; n=v=s=c=""} /^name = /{gsub(/"/,"",$3);n=$3} /^version = /{gsub(/"/,"",$3);v=$3} /^source = /{s=$3} /^checksum = /{gsub(/"/,"",$3);c=$3} END{print n,v,s,c}' "$LOCK" |
{ fail=0; checked=0; while read -r name ver src sum; do
  dir=${DIRS[$name]:-}; [ -z "$dir" ] && continue
  case "$src" in *crates.io*) ;; *) echo "FAIL $name $ver: upstream lock has no crates.io source ($src)"; fail=1; continue;; esac
  checked=$((checked + 1))
  ourver=$(sed -n 's/^version = "\(.*\)"/\1/p' "$dir/Cargo.toml" | head -1)
  crate="$WORK/$name-$ver.crate"
  [ -f "$crate" ] || curl -sSfL "https://static.crates.io/crates/$name/$name-$ver.crate" -o "$crate"
  got=$(shasum -a 256 "$crate" | cut -d' ' -f1)
  if [ "$got" != "$sum" ]; then echo "FAIL $name $ver: crate checksum $got != lock $sum"; fail=1; continue; fi
  ex="$WORK/x/$name-$ver"; rm -rf "$ex"; mkdir -p "$WORK/x"; tar -xzf "$crate" -C "$WORK/x"
  if [ "$ourver" != "$ver" ]; then echo "FAIL $name: ours $ourver, zebra locks $ver"; fail=1; continue; fi
  # Compare every file in the published crate (except cargo-generated ones) to ours.
  d=0
  while IFS= read -r rel; do
    case "$rel" in Cargo.toml|Cargo.lock|.cargo_vcs_info.json) continue;; esac
    ours="$dir/$rel"; [ "$rel" = Cargo.toml.orig ] && ours="$dir/Cargo.toml"
    if ! cmp -s "$ex/$rel" "$ours"; then
      if grep -qE "^$name/$rel([[:space:]]|\$)" "$ALLOW"; then echo "  known-diff $name/$rel"; else echo "  DIFF $name/$rel"; d=1; fi
    fi
  done < <(cd "$ex" && find . -type f | sed 's|^\./||')
  # And the other direction: every file in our crate directory must be in the published crate,
  # since a path dependency builds from the directory, not from a package. Our directory may hold
  # files the published crate leaves out (by `include`/`exclude` or VCS ignores); those need a
  # known-diffs entry.
  while IFS= read -r rel; do
    case "$rel" in Cargo.toml|Cargo.lock) continue;; esac
    [ -e "$ex/$rel" ] && continue
    if grep -qE "^$name/$rel([[:space:]]|\$)" "$ALLOW"; then echo "  known-extra $name/$rel"; else echo "  EXTRA $name/$rel (not in the published crate)"; d=1; fi
  done < <(cd "$dir" && find . -type f -not -path './target/*' | sed 's|^\./||')
  if [ $d = 0 ]; then echo "OK   $name $ver"; else echo "FAIL $name $ver"; fail=1; fi
done
if [ "$checked" -eq 0 ]; then echo "FAIL: no crates were verified"; fail=1; fi
echo "verified $checked crates"; exit $fail; }
