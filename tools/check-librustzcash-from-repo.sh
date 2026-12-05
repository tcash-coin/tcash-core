#!/usr/bin/env bash
# CI guard (PLAN.md §2.2, PLAN-PHASE4.md ZL1): every crate that exists in this repo's librustzcash/
# subtree must be built from the subtree (a path dependency, so no `source` line in the lockfile),
# never from crates.io or git. A miss would mean a TCASH binary silently uses upstream Zcash code
# for that crate. The same holds for Zebra's crates in the wallet lockfiles: Zallet links
# zebra-state and reads zebrad's database, so it must use the zebra/ subtree's code.
#
# Lockfiles checked (each must exist, and must contain the crates named after it, so a lockfile
# that stops using the subtree crates, or is replaced by an unrelated one, can't pass by accident):
#   zebra/Cargo.lock                         librustzcash crates
#   wallet/Cargo.lock                        librustzcash crates and zebra/ crates
#   wallet/backends/zebra/Cargo.lock         librustzcash crates and zebra/ crates
#   infra/zeeder/Cargo.lock                  librustzcash crates and zebra/ crates (CHANGES TB3)
#   zaino/Cargo.lock                         librustzcash crates and zebra/ crates (CHANGES ZN0)
#   infra/nheqminer/tcash-verify/Cargo.lock  librustzcash crates (CHANGES TB6)
#   tools/tcash-keygen/Cargo.lock            librustzcash crates (CHANGES K1)
#   tools/tcash-lightclient/Cargo.lock       librustzcash crates (CHANGES ZN4)
#   tools/tcash-testminer/Cargo.lock         librustzcash crates (CHANGES TB14d)
#
# Then (audit FC-17): the cryptographic crates in WATCH (proof system, curves, signature schemes,
# note encryption, script) must resolve to the same versions in every one of these lockfiles that
# has them, and in librustzcash/Cargo.lock (librustzcash's own tests), so the prover (the wallet)
# never runs other code than the verifier (zebrad). Align a drift with
# `cargo update -p <crate> --precise <zebra's version>`.
#
# Finally (audit FC-32 (b)): every Cargo.lock in the repository is either checked above or on the
# UNCHECKED list below with its reason (those said to have no subtree crates are checked for
# that), and no Cargo.toml has a `path = "…"` that leaves the repository.
set -euo pipefail
ROOT=${1:-$(cd "$(dirname "$0")/.." && pwd)}
lrz=$(mktemp); zebra=$(mktemp); both=$(mktemp); trap 'rm -f "$lrz" "$zebra" "$both"' EXIT

crate_names() { # <dir> <maxdepth>: package names of the Cargo.toml files under <dir>
  find "$1" -mindepth 2 -maxdepth "$2" -name Cargo.toml -not -path '*/target/*' \
    -exec sed -n '/^\[package\]/,/^\[/s/^name = "\(.*\)"/\1/p' {} \; | sort -u
}
crate_names "$ROOT/librustzcash" 3 > "$lrz"
crate_names "$ROOT/zebra" 2 > "$zebra"
cat "$lrz" "$zebra" | sort -u > "$both"

# Prints "<name> <version> <source>" for every package in <lockfile> named in <names> that has a
# `source` (that is, is not a path dependency).
sourced() { # <names> <lockfile>
  awk 'NR==FNR{want[$1]=1; next}
    /^\[\[package\]\]/{if(name!="" && want[name] && src!="") print name" "ver" "src; name=ver=src=""}
    /^name = /{gsub(/"/,"",$3); name=$3} /^version = /{gsub(/"/,"",$3); ver=$3} /^source = /{src=$3}
    END{if(name!="" && want[name] && src!="") print name" "ver" "src}' "$1" "$2"
}

# Prints the package names in <lockfile>.
packages() { # <lockfile>
  sed -n 's/^name = "\(.*\)"/\1/p' "$1" | sort -u
}

fail=0
check() { # <names> <lockfile> <what> <crates that must be in the lockfile>
  if [ ! -f "$2" ]; then
    echo "${2#"$ROOT"/}: missing"; fail=1; return 0
  fi
  missing=""
  for crate in $4; do
    grep -qx "$crate" "$1" || { echo "check-librustzcash-from-repo.sh: $crate is not a subtree crate"; exit 2; }
    packages "$2" | grep -qx "$crate" || missing="$missing $crate"
  done
  if [ -n "$missing" ]; then
    echo "${2#"$ROOT"/}: expected subtree crates not in the lockfile:$missing"; fail=1; return 0
  fi
  bad=$(sourced "$1" "$2")
  if [ -n "$bad" ]; then
    echo "${2#"$ROOT"/}: $3 crates not built from this repo:"; echo "$bad"; fail=1
  else
    echo "OK: all $3 crates in ${2#"$ROOT"/} come from this repo"
  fi
}
check "$lrz" "$ROOT/zebra/Cargo.lock" "librustzcash" \
  "equihash zcash_keys zcash_primitives zcash_protocol"
check "$both" "$ROOT/wallet/Cargo.lock" "librustzcash and Zebra" \
  "equihash zcash_keys zcash_primitives zcash_protocol"
check "$both" "$ROOT/wallet/backends/zebra/Cargo.lock" "librustzcash and Zebra" \
  "zcash_primitives zcash_protocol zebra-chain zebra-state"
check "$both" "$ROOT/infra/zeeder/Cargo.lock" "librustzcash and Zebra" \
  "zcash_primitives zcash_protocol zebra-chain zebra-network"
check "$both" "$ROOT/zaino/Cargo.lock" "librustzcash and Zebra" \
  "zcash_primitives zcash_protocol zebra-chain zebra-state"
check "$lrz" "$ROOT/infra/nheqminer/tcash-verify/Cargo.lock" "librustzcash" \
  "equihash"
check "$lrz" "$ROOT/tools/tcash-keygen/Cargo.lock" "librustzcash" \
  "zcash_keys zcash_protocol"
check "$lrz" "$ROOT/tools/tcash-lightclient/Cargo.lock" "librustzcash" \
  "zcash_client_backend zcash_client_sqlite zcash_keys zcash_primitives zcash_protocol"
check "$lrz" "$ROOT/tools/tcash-testminer/Cargo.lock" "librustzcash" \
  "equihash"

# Same versions of the watched crates everywhere (audit FC-17).
WATCH="halo2_proofs halo2_gadgets pasta_curves bls12_381 jubjub pairing sinsemilla orchard
  sapling-crypto redjubjub reddsa zcash_note_encryption zip32 slh-dsa secp256k1 zcash_script"
LOCKS="zebra wallet wallet/backends/zebra infra/zeeder zaino infra/nheqminer/tcash-verify
  tools/tcash-keygen tools/tcash-lightclient tools/tcash-testminer librustzcash"
versions() { # <crate> <lockfile>: its versions in the lockfile, one line, "" if absent
  awk -v n="$1" '$0 == "name = \""n"\"" {getline; gsub(/"/, "", $3); print $3}' "$2" | sort -u | tr '\n' ' '
}
drift=0
for crate in $WATCH; do
  seen=""
  for l in $LOCKS; do
    [ -f "$ROOT/$l/Cargo.lock" ] || continue
    v=$(versions "$crate" "$ROOT/$l/Cargo.lock")
    [ -n "$v" ] && seen="$seen$l/Cargo.lock: $v"$'\n'
  done
  if [ "$(printf '%s' "$seen" | sed 's/^[^:]*: //' | sort -u | wc -l)" -gt 1 ]; then
    echo "$crate resolves to different versions:"; printf '%s' "$seen" | sed 's/^/  /'
    drift=1
  fi
done
if [ "$drift" -eq 0 ]; then
  echo "OK: the watched cryptographic crates have one version in every lockfile"
else
  fail=1
fi

# Every lockfile accounted for. <lockfile directory>|<reason>; "none" = no subtree crates at all.
UNCHECKED="cli|none
infra/explorer|none
zaino/tools/workbench|none
zaino/live-tests|upstream Zaino's live test harness against crates.io releases; builds no TCASH binary
librustzcash|the librustzcash subtree's own workspace (its crates are the subtree); watched crates above"
unaccounted=""
while IFS= read -r lock; do
  dir=${lock#"$ROOT"/}; dir=${dir%/Cargo.lock}
  case " $(echo $LOCKS) " in *" $dir "*) continue ;; esac
  reason=$(printf '%s\n' "$UNCHECKED" | awk -F'|' -v d="$dir" '$1 == d {print $2}')
  if [ -z "$reason" ]; then
    unaccounted="$unaccounted $dir/Cargo.lock"
  elif [ "$reason" = none ]; then
    found=$(packages "$lock" | grep -xFf "$both" || true)
    if [ -n "$found" ]; then
      echo "$dir/Cargo.lock: listed as having no subtree crates, but has: $(echo $found)"; fail=1
    fi
  fi
done < <(find "$ROOT" -name Cargo.lock -not -path '*/target/*' -not -path '*/.git/*' -not -path '*/node_modules/*' | sort)
if [ -n "$unaccounted" ]; then
  echo "lockfiles neither checked nor on the UNCHECKED list:$unaccounted"; fail=1
else
  echo "OK: every Cargo.lock is checked or listed with its reason"
fi

# No path dependency (or other `path = "…"`) leaves the repository.
escapes=$(python3 -I - "$ROOT" <<'PY'
import os, re, sys
root = os.path.realpath(sys.argv[1])
pat = re.compile(r'\bpath\s*=\s*"([^"]+)"')
for d, dirs, files in os.walk(root):
    dirs[:] = [x for x in dirs if x not in ("target", ".git", "node_modules")]
    if "Cargo.toml" not in files:
        continue
    toml = os.path.join(d, "Cargo.toml")
    with open(toml, encoding="utf-8", errors="replace") as f:
        for n, line in enumerate(f, 1):
            for p in pat.findall(line.split("#", 1)[0]):
                t = os.path.realpath(os.path.join(d, p))
                if t != root and not t.startswith(root + os.sep):
                    print(f"{os.path.relpath(toml, root)}:{n}: {p}")
PY
)
if [ -n "$escapes" ]; then
  echo "paths outside the repository:"; echo "$escapes"; fail=1
else
  echo "OK: no Cargo.toml path leaves the repository"
fi
exit $fail
