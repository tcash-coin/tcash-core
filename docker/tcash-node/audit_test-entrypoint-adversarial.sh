#!/usr/bin/env bash
# AUDIT 2026-12-04 (release engineering / supply chain reviewer; ported from the branch
# audit/2026-12-04-full). Adversarial cases for docker/tcash-node/entrypoint.sh, on top of
# test-entrypoint.sh. The two TCASH_DATA_DIR findings (FC-32 (a)) hold since that fix. No Docker, no zebrad: it only
# asks the entrypoint to print the zebrad.toml it would write (TCASH_NODE_PRINT_CONFIG=1).
#
# Usage: bash docker/tcash-node/audit_test-entrypoint-adversarial.sh
# Prints one line per case: HOLDS (the entrypoint refused / wrote what it should) or FINDING.
# Exit status 0 when every case HOLDS, 1 when at least one FINDING is shown.
set -uo pipefail
ENTRYPOINT=$(cd "$(dirname "$0")" && pwd)/entrypoint.sh
findings=0

config() { env -i PATH="$PATH" TCASH_NODE_PRINT_CONFIG=1 "$@" bash "$ENTRYPOINT" 2>&1; }

# The entrypoint must refuse: non-zero exit and no configuration printed.
must_refuse() { # <description> <env>...
  local description=$1 output
  shift
  if output=$(config "$@"); then
    echo "FINDING: accepted: $description"; printf '%s\n' "$output" | sed 's/^/    | /'
    findings=$((findings + 1))
  elif printf '%s\n' "$output" | grep -qx '\[network\]'; then  # the error text may quote a "[" line
    echo "FINDING: refused but printed a configuration: $description"; findings=$((findings + 1))
  else
    echo "HOLDS:   refused: $description"
  fi
}

# The configuration must not contain a line matching <regex>.
must_not_contain() { # <description> <regex> <env>...
  local description=$1 regex=$2 output
  shift 2
  output=$(config "$@")
  if printf '%s\n' "$output" | grep -Eq -- "$regex"; then
    echo "FINDING: $description"; printf '%s\n' "$output" | grep -En -- "$regex" | sed 's/^/    | /'
    findings=$((findings + 1))
  else
    echo "HOLDS:   $description"
  fi
}

TM=TmNx5hvxWCzjG9CuDRa2Zpj69B8zDpJYfCB
BECH=qpzry9x8gf2tvdw0s3jn54khce6mua7lqpzry9x8gf2tvdw0s3jn54khce6mua7l
NL='
'

echo "== newline / quote injection through each documented variable"
must_refuse "MINER_ADDRESS: valid transparent address + newline + key" MINER_ADDRESS="$TM${NL}internal_miner = false"
must_refuse "MINER_ADDRESS: valid address with a trailing newline" MINER_ADDRESS="$TM$NL"
must_refuse "MINER_ADDRESS: unified address + newline + [rpc] table" MINER_ADDRESS="tcutest1$BECH${NL}[rpc]${NL}enable_cookie_auth = false"
must_refuse "MINER_ADDRESS: post-quantum address with a quote" MINER_ADDRESS="tcpqtest1$BECH\""
must_refuse "COINBASE_TAG: newline + key" MINER_ADDRESS=$TM COINBASE_TAG="a${NL}internal_miner = false"
must_refuse "COINBASE_TAG: trailing newline" MINER_ADDRESS=$TM COINBASE_TAG="a$NL"
must_refuse "COINBASE_TAG: backslash" MINER_ADDRESS=$TM COINBASE_TAG='a\"b'
must_refuse "TCASH_PEERS: newline + key" TCASH_PEERS="a.example:1${NL}x = 1"
must_refuse "TCASH_PEERS: entry with a space" TCASH_PEERS="a.example:1 , b.example:2"
must_refuse "EXTERNAL_ADDR: newline + key" EXTERNAL_ADDR="203.0.113.5:18533${NL}x = 1"
must_refuse "RPC_LISTEN_ADDR: newline + cookie auth off" RPC_LISTEN_ADDR="127.0.0.1:18532${NL}enable_cookie_auth = false"
must_refuse "RPC_LISTEN_ADDR: quote + key" RPC_LISTEN_ADDR='127.0.0.1:18532" x="'
must_refuse "HEALTH_MIN_PEERS: newline + key" HEALTH_MIN_PEERS="1${NL}x = 1"
must_refuse "TCASH_NETWORK: newline + Zcash network" TCASH_NETWORK="TcashTestnet${NL}network = \"Mainnet\""

echo
echo "== RPC exposure"
must_not_contain "default RPC listener is loopback" '^listen_addr = "0\.0\.0\.0:18532"$'
must_not_contain "no variable turns cookie authentication off by default" 'enable_cookie_auth'
# By design (README: 'Never publish the RPC port'); recorded, not a failure: prints the line.
out=$(config RPC_LISTEN_ADDR=0.0.0.0:18532)
printf '%s\n' "$out" | grep -q '^listen_addr = "0.0.0.0:18532"$' &&
  echo "NOTE:    RPC_LISTEN_ADDR=0.0.0.0:18532 is accepted (documented; cookie auth stays zebrad's default)"

echo
echo "== TCASH_DATA_DIR is validated before it is written into zebrad.toml (FC-32 (a))"
# 1. A quote and a comment character survive into all three path settings.
must_not_contain "TCASH_DATA_DIR with a quote is written into zebrad.toml as given" \
  '^(cache_dir|cookie_dir) = "/data" #' TCASH_DATA_DIR='/data" #'
# 2. A newline adds a line of the caller's choosing after every cache_dir / cookie_dir line.
must_not_contain "TCASH_DATA_DIR with a newline adds a configuration line" \
  '^enable_cookie_auth = false' TCASH_DATA_DIR="/data\"${NL}enable_cookie_auth = false #"

echo
if [ "$findings" -eq 0 ]; then echo "ALL HOLD"; else echo "$findings FINDING(S)"; exit 1; fi
