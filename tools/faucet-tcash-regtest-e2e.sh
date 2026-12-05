#!/usr/bin/env bash
# End-to-end check of the TCASH faucet (infra/faucet, TB13) on TCASH Regtest, driving real release
# binaries:
#
#   1. a TCASH Regtest zebrad release build (`cargo build --release -p zebrad`), and
#   2. tcash-wallet's zebra backend (`tcash-wallet-zebra`),
#
# plus the faucet itself (`python3 -I infra/faucet/tcash-faucet`, standard library only).
#
# It funds the faucet the way the Testnet faucet is funded, by mining straight to the faucet
# account's Ironwood (Orchard) receiver (coinbase into Ironwood, Z8), checks that the account's
# default unified address (Ironwood + PQ3, WPQ-8) is also paid in Ironwood, not PQ3 (PQ-Z4 order),
# and lets the coinbase reach the wallet's 100-confirmation coinbase rule (P42) by mining to an
# outside address. It then requests payouts to each address kind the faucet pays (a unified
# address, paid to its Ironwood receiver; a transparent `Tm…` address, requested explicitly as a
# legacy receiver since the default address has none (P39); and a post-quantum `tcpq…` address,
# TB13l), checks that they arrive in the recipients' accounts (pools, amounts, ZIP 317 fees, only
# Ironwood spent), that every other kind is refused (Zcash, another TCASH network, Sapling-only,
# another network's `tcpq…`, TEX), that the per-address, per-network and global limits hold, also
# across a restart, that 30 parallel requests neither pass the cap nor overdraw, and that the
# balance alarm fires.
#
# E2E_KEEP=1 leaves the processes running on failure, for inspection.
#
# Usage: tools/faucet-tcash-regtest-e2e.sh <zebrad> <tcash-wallet-zebra>
# Needs: curl, jq, python3 (3.9 or newer). Leaves its work directory behind on failure.
set -euo pipefail

ZEBRAD=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
ZALLET=$(cd "$(dirname "$2")" && pwd)/$(basename "$2")
FAUCET_DIR=$(cd "$(dirname "$0")/../infra/faucet" && pwd)
WORK=$(mktemp -d "${TMPDIR:-/tmp}/faucet-tcash-e2e.XXXXXX")
echo "work directory: $WORK"

BASE=$((20000 + RANDOM % 12000)) # below Linux's ephemeral range 32768+ (T25)
P2P=$BASE RPC=$((BASE + 1)) IDX=$((BASE + 2)) ZRPC=$((BASE + 3)) FPORT=$((BASE + 4))
USER=faucet PASS=e2e-wallet-password
FAUCET_URL=http://127.0.0.1:$FPORT

ZEBRAD_PID= ZALLET_PID= FAUCET_PID=
COMPLETED= INTERRUPTED=
cleanup() {
  status=$?
  # Passed only if the run reached its last line (COMPLETED); an early exit with status 0 (as
  # after a signal) is a failure.
  [ "$status" -eq 0 ] && [ -z "$COMPLETED" ] && status=1
  if [ $status -ne 0 ] && [ -n "${E2E_KEEP:-}" ]; then
    echo "E2E_KEEP: leaving zebrad ($ZEBRAD_PID), tcash-wallet ($ZALLET_PID), faucet ($FAUCET_PID) running"
    exit "$status"
  fi
  [ -n "$FAUCET_PID" ] && kill "$FAUCET_PID" 2>/dev/null || true
  [ -n "$ZALLET_PID" ] && kill "$ZALLET_PID" 2>/dev/null || true
  [ -n "$ZEBRAD_PID" ] && kill "$ZEBRAD_PID" 2>/dev/null || true
  wait 2>/dev/null || true
  if [ $status -eq 0 ]; then rm -rf "$WORK"; echo "PASS"; else
    echo "${INTERRUPTED:+INTERRUPTED ($INTERRUPTED): }FAIL (exit $status); logs in $WORK"; tail -n 30 "$WORK/faucet.log" 2>/dev/null || true; fi
  exit "$status"
}
trap cleanup EXIT
trap 'INTERRUPTED=SIGINT; exit 130' INT
trap 'INTERRUPTED=SIGTERM; exit 143' TERM

fail() { echo "FAIL: $*" >&2; exit 1; }
step() { echo; echo "== $*"; }

rpc() { # <port> <auth> <method> <params>
  local out
  out=$(curl -sS --max-time 600 -u "$2" -H 'content-type: application/json' \
    --data "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"$3\",\"params\":$4}" \
    "http://127.0.0.1:$1/") || return 1
  [ -n "$out" ] || return 1
  if [ "$(jq -r '.error // empty | tostring' <<<"$out")" != "" ]; then
    echo "RPC $3 $4 failed: $out" >&2; return 1; fi
  jq -c '.result' <<<"$out"
}
zebra() { rpc "$RPC" "x:x" "$@"; }
zallet() { rpc "$ZRPC" "$USER:$PASS" "$@"; }

wait_for() { # <description> <seconds> <command...>
  local what=$1 secs=$2; shift 2
  for _ in $(seq "$secs"); do if "$@" >/dev/null 2>&1; then return 0; fi; sleep 1; done
  fail "timed out waiting for $what"
}
synced() { zallet getwalletstatus '[]' | jq -e "(.fully_synced_height // 0) >= $1" >/dev/null; }
# Mines <blocks> blocks to <address>, then one more, and waits for the wallet to scan them all. The
# extra block is a margin, as in zallet-tcash-regtest-e2e.sh: after an account is created, the
# wallet re-queues its newest block and reports it fully synced only once it scans the next one.
mine_to() { # <blocks> <address>
  local n tip
  for n in "$1" 1; do
    zebra generatetoaddress "[$n, \"$2\"]" >/dev/null
    tip=$(zebra getblockcount '[]')
    wait_for "the wallet to sync to $tip" 300 synced "$tip"
  done
}
balances() { zallet z_getbalanceforaccount "[\"$1\", 1]"; }

# The faucet's HTTP API. `ask <address> <client ip>` prints "<HTTP status> <json>"; the faucet trusts
# 127.0.0.1 as a reverse proxy, so X-Forwarded-For sets the client address.
ask() {
  local reply; reply=$(mktemp "$WORK/reply.XXXXXX")  # one file per call: callers run in parallel
  curl -sS -o "$reply" -w '%{http_code}' -H 'content-type: application/json' \
    -H "X-Forwarded-For: $2" --data "{\"address\": \"$1\"}" "$FAUCET_URL/api/request"
  echo " $(cat "$reply")"
  rm -f "$reply"
}
expect() { # <http status> <error code or -> <address> <client ip>
  local got; got=$(ask "$3" "$4")
  [ "${got%% *}" = "$1" ] || fail "request for ${3:0:24}… from $4: expected HTTP $1, got $got"
  if [ "$2" != "-" ]; then
    jq -e --arg c "$2" '.error == $c' <<<"${got#* }" >/dev/null || fail "expected error $2, got $got"
  fi
  echo "${got#* }"
}
request_status() { curl -sS "$FAUCET_URL/api/request/$1" | jq -r '.status'; }
is_status() { [ "$(request_status "$1")" = "$2" ]; }

# Addresses for the refusal checks, built with the faucet's own encoders.
pyaddr() { python3 -I -c "import sys; sys.path.insert(0, '$FAUCET_DIR'); from tcash_faucet import address as A; $1"; }

# ------------------------------------------------------------------------------------------------
step "start a TCASH Regtest zebrad"
cat > "$WORK/zebrad.toml" <<EOF
[network]
network = "TcashRegtest"
listen_addr = "127.0.0.1:$P2P"
initial_testnet_peers = []
cache_dir = false

[state]
cache_dir = "$WORK/zebra-state"

[rpc]
listen_addr = "127.0.0.1:$RPC"
indexer_listen_addr = "127.0.0.1:$IDX"
enable_cookie_auth = false

[mempool]
debug_enable_at_height = 0
EOF
"$ZEBRAD" -c "$WORK/zebrad.toml" start > "$WORK/zebrad.log" 2>&1 &
ZEBRAD_PID=$!
wait_for "zebrad RPC" 120 zebra getblockcount '[]'
zebra getblockchaininfo '[]' | jq -e '.chain == "tcashregtest"' >/dev/null || fail "not a TCASH Regtest node"

# ------------------------------------------------------------------------------------------------
step "set up tcash-wallet with the faucet account and two recipient accounts"
[[ $("$ZALLET" --version) == "tcash-wallet "* ]] || fail "not a tcash-wallet binary: $("$ZALLET" --version)"
ZD=$WORK/wallet
mkdir -p "$ZD"
cat > "$ZD/zallet.toml" <<EOF
[builder]
[builder.limits]
[consensus]
network = "tcashregtest"
[database]
[external]
[features]
as_of_version = "$("$ZALLET" --version | awk '{print $2}')"
[features.deprecated]
[features.experimental]
[indexer]
validator_address = "127.0.0.1:$RPC"
validator_user = "x"
validator_password = "x"
[indexer.read_state_service]
grpc_address = "127.0.0.1:$IDX"
zebra_state_path = "$WORK/zebra-state"
[keystore]
[note_management]
[rpc]
bind = ["127.0.0.1:$ZRPC"]
[[rpc.auth]]
user = "$USER"
password = "$PASS"
EOF
"$ZALLET" --datadir "$ZD" generate-encryption-identity > "$WORK/setup.log" 2>&1
"$ZALLET" --datadir "$ZD" init-wallet-encryption >> "$WORK/setup.log" 2>&1
"$ZALLET" --datadir "$ZD" generate-mnemonic >> "$WORK/setup.log" 2>&1
# Creates the faucet's account; its miner address (a `tcpq…`, P39) is not used.
"$ZALLET" --datadir "$ZD" regtest generate-account-and-miner-address >/dev/null 2>>"$WORK/setup.log"
"$ZALLET" --datadir "$ZD" start > "$WORK/wallet.log" 2>&1 &
ZALLET_PID=$!
wait_for "tcash-wallet RPC" 180 zallet getwalletinfo '[]'
# Blocks that pay no wallet account: a PQ3 address with an arbitrary key hash. Fast to mine (no
# proofs), and they add no coinbase the faucet could spend.
OUTSIDE=$(pyaddr "print(A.bech32m_encode('tcpqregtest', bytes([1]) + bytes(range(32))))")
# The wallet derives addresses only once it knows a chain height.
mine_to 1 "$OUTSIDE"

FAUCET_ACCOUNT=$(zallet z_listaccounts '[]' | jq -r '.[0].account_uuid')
FAUCET_UA=$(zallet z_getaddressforaccount "[\"$FAUCET_ACCOUNT\"]" | jq -r '.address')
[[ $FAUCET_UA == tcuregtest1* ]] || fail "not a TCASH Regtest unified address: $FAUCET_UA"
# The default address is Ironwood + PQ3, without a legacy transparent receiver (WPQ-8, P39).
RECEIVERS=$(zallet z_listunifiedreceivers "[\"$FAUCET_UA\"]")
jq -e 'has("orchard") and has("pq3") and (has("p2pkh") | not)' <<<"$RECEIVERS" >/dev/null \
  || fail "the faucet address is not Ironwood + PQ3: $RECEIVERS"
FAUCET_IW=$(jq -r '.orchard' <<<"$RECEIVERS")  # the Orchard-only unified address
[[ $FAUCET_IW == tcuregtest1* ]] || fail "not a TCASH Regtest Ironwood address: $FAUCET_IW"
# Recipients: created before funding, so their birthdays precede every payout.
R1=$(zallet z_getnewaccount '["recipient-1"]' | jq -r '.account_uuid')
R2=$(zallet z_getnewaccount '["recipient-2"]' | jq -r '.account_uuid')
R1_UA=$(zallet z_getaddressforaccount "[\"$R1\"]" | jq -r '.address')
R1_PQ=$(zallet z_listunifiedreceivers "[\"$R1_UA\"]" | jq -r '.pq3')
# Legacy transparent only on request (P39): a unified address with an explicit P2PKH receiver.
R1_LEGACY=$(zallet z_getaddressforaccount "[\"$R1\", [\"orchard\", \"p2pkh\"], 1]" | jq -r '.address')
R1_T=$(zallet z_listunifiedreceivers "[\"$R1_LEGACY\"]" | jq -r '.p2pkh')
R2_UA=$(zallet z_getaddressforaccount "[\"$R2\"]" | jq -r '.address')
[[ $R1_T == Tm* ]] || fail "not a TCASH Regtest transparent address: $R1_T"
[[ $R1_PQ == tcpqregtest1* ]] || fail "not a TCASH Regtest post-quantum address: $R1_PQ"
echo "faucet account $FAUCET_ACCOUNT, address $FAUCET_UA, Ironwood receiver $FAUCET_IW"

# ------------------------------------------------------------------------------------------------
step "fund the faucet by mining 21 blocks to its Ironwood receiver, 2 to its default address"
SUBSIDY=208333333
mine_to 20 "$FAUCET_IW"
# The default address (Ironwood + PQ3) is paid in Ironwood too: Orchard comes before PQ3 (PQ-Z4).
mine_to 1 "$FAUCET_UA"
COINBASE=$(zallet z_listunspent '[0]' | jq --arg a "$FAUCET_ACCOUNT" '[.[] | select(.account_uuid == $a)]')
jq -e --argjson s $SUBSIDY 'length == 23 and all(.pool == "ironwood" and .valueZat == $s)' \
  <<<"$COINBASE" >/dev/null || fail "mined coinbase is not 23 Ironwood notes of one subsidy: $(head -c 600 <<<"$COINBASE")"
# tcash-wallet spends coinbase only at 100 confirmations (P42): mine 100 blocks that pay no account.
FUNDED=$(balances "$FAUCET_ACCOUNT" | jq '.pools.ironwood.valueZat // 0')
[ "$FUNDED" = 0 ] || fail "immature Ironwood coinbase is spendable: $(balances "$FAUCET_ACCOUNT")"
mine_to 99 "$OUTSIDE"
FUNDED=$(balances "$FAUCET_ACCOUNT" | jq '.pools.ironwood.valueZat // 0')
[ "$FUNDED" = $((SUBSIDY * 23)) ] || fail "the faucet account's spendable Ironwood is not 23 subsidies: $(balances "$FAUCET_ACCOUNT")"
jq -e '.pools | keys == ["ironwood"]' <<<"$(balances "$FAUCET_ACCOUNT")" >/dev/null \
  || fail "the faucet account holds funds outside Ironwood: $(balances "$FAUCET_ACCOUNT")"
echo "faucet: $(jq length <<<"$COINBASE") Ironwood coinbase notes; spendable after 100 confirmations: $FUNDED zat"

# ------------------------------------------------------------------------------------------------
step "start the faucet (captcha off, 1 TCSH per request, cap 4 TCSH)"
echo "$PASS" > "$WORK/wallet-rpc-password"
chmod 600 "$WORK/wallet-rpc-password"
cat > "$WORK/faucet.env" <<EOF
FAUCET_NETWORK=regtest
FAUCET_LISTEN=127.0.0.1:$FPORT
FAUCET_WALLET_RPC_URL=http://127.0.0.1:$ZRPC/
FAUCET_WALLET_RPC_USER=$USER
FAUCET_WALLET_RPC_PASSWORD_FILE=$WORK/wallet-rpc-password
FAUCET_ACCOUNT=$FAUCET_ACCOUNT
FAUCET_FROM_ADDRESS=$FAUCET_UA
FAUCET_CAPTCHA=none
FAUCET_STATE_DIR=$WORK/faucet-state
FAUCET_TRUSTED_PROXIES=127.0.0.1
FAUCET_AMOUNT=1
FAUCET_DAILY_CAP=4
FAUCET_LOW_BALANCE=10
FAUCET_INTERVAL_SECONDS=1
FAUCET_CONFIRMATIONS=2
EOF
start_faucet() { # [extra KEY=VALUE ...]
  env "$@" python3 -I "$FAUCET_DIR/tcash-faucet" --env-file "$WORK/faucet.env" >> "$WORK/faucet.log" 2>&1 &
  FAUCET_PID=$!
  wait_for "the faucet's balance" 60 sh -c "curl -sf $FAUCET_URL/api/status | jq -e '.balance != null' >/dev/null"
}
stop_faucet() { kill "$FAUCET_PID"; wait "$FAUCET_PID" 2>/dev/null || true; FAUCET_PID=; }
start_faucet
STATUS=$(curl -sS "$FAUCET_URL/api/status")
jq -e '.network == "TCASH Regtest" and .ticker == "TCSH" and .amount == "1.00000000" and .wallet_ok' \
  <<<"$STATUS" >/dev/null || fail "unexpected status: $STATUS"
curl -sS "$FAUCET_URL/" | grep -q "Send me 1 TCSH" || fail "the page doesn't offer 1 TCSH"
[ "$(curl -sS "$FAUCET_URL/healthz")" = ok ] || fail "faucet not healthy"
echo "status: $STATUS"

# ------------------------------------------------------------------------------------------------
step "refused: Zcash, other TCASH networks (also tcpq), Sapling-only, TEX, garbage"
# The re-encoded unified addresses keep R1's one-byte typecodes (Orchard), not its PQ3 receiver.
ZCASH_TM=$(pyaddr "print(A.b58check_encode(bytes([0x1d, 0x25]) + A.b58check_decode('$R1_T')[2:]))")
ZCASH_UREGTEST=$(pyaddr "h, d, _ = A.bech32_decode('$R1_UA'); r = A.unified_receivers(h, d)
raw = b''.join(bytes([t, len(v)]) + v for t, v in r if t < 0xfd) + b'uregtest'.ljust(16, b'\0'); print(A.bech32m_encode('uregtest', A.f4jumble(raw)))")
MAINNET_T=$(pyaddr "print(A.b58check_encode(bytes([0x0e, 0xa4]) + A.b58check_decode('$R1_T')[2:]))")
TESTNET_UA=$(pyaddr "h, d, _ = A.bech32_decode('$R1_UA'); r = A.unified_receivers(h, d)
raw = b''.join(bytes([t, len(v)]) + v for t, v in r if t < 0xfd) + b'tcutest'.ljust(16, b'\0'); print(A.bech32m_encode('tcutest', A.f4jumble(raw)))")
SAPLING_ONLY=$(pyaddr "raw = bytes([2, 43]) + bytes(43) + b'tcuregtest'.ljust(16, b'\0'); print(A.bech32m_encode('tcuregtest', A.f4jumble(raw)))")
TESTNET_PQ=$(pyaddr "print(A.bech32m_encode('tcpqtest', bytes([1]) + bytes(32)))")
TEX=$(pyaddr "print(A.bech32m_encode('tctexregtest', A.b58check_decode('$R1_T')[2:]))")
expect 400 wrong_network "$ZCASH_TM" 192.0.2.10 >/dev/null
expect 400 wrong_network "$ZCASH_UREGTEST" 192.0.2.10 >/dev/null
expect 400 wrong_network "$MAINNET_T" 192.0.2.10 >/dev/null
expect 400 wrong_network "$TESTNET_UA" 192.0.2.10 >/dev/null
expect 400 no_ironwood_receiver "$SAPLING_ONLY" 192.0.2.10 >/dev/null
expect 400 wrong_network "$TESTNET_PQ" 192.0.2.10 >/dev/null
expect 400 tex_not_supported "$TEX" 192.0.2.10 >/dev/null
expect 400 invalid "${R1_UA%?}x" 192.0.2.10 >/dev/null
echo "8 refusals"

# ------------------------------------------------------------------------------------------------
step "pay a unified address (Ironwood) and a transparent address"
T_UA=$(expect 202 - "$R1_UA" 198.51.100.7 | jq -r '.token')
T_T=$(expect 202 - "$R1_T" 203.0.113.7 | jq -r '.token')
wait_for "both payouts to be sent" 300 sh -c "[ \"\$(curl -sS $FAUCET_URL/api/request/$T_UA | jq -r .status)\" = sent ] && [ \"\$(curl -sS $FAUCET_URL/api/request/$T_T | jq -r .status)\" = sent ]"
TX_UA=$(curl -sS "$FAUCET_URL/api/request/$T_UA" | jq -r '.txid')
TX_T=$(curl -sS "$FAUCET_URL/api/request/$T_T" | jq -r '.txid')
echo "sent: UA in $TX_UA, transparent in $TX_T"

step "per-address and per-network limits"
expect 429 address_limited "$R1_UA" 198.51.100.200 >/dev/null  # same address, another network
expect 429 ip_limited "$R2_UA" 198.51.100.99 >/dev/null         # same /24 as the first payout
expect 429 ip_limited "$R2_UA" "::ffff:203.0.113.50" >/dev/null # IPv4-mapped IPv6, same /24
echo "limits hold"

step "confirm and check the payouts arrived"
mine_to 2 "$FAUCET_UA"
wait_for "both payouts to be confirmed" 60 sh -c "[ \"\$(curl -sS $FAUCET_URL/api/request/$T_UA | jq -r .status)\" = confirmed ] && [ \"\$(curl -sS $FAUCET_URL/api/request/$T_T | jq -r .status)\" = confirmed ]"
balances "$R1" | jq -e '.pools.ironwood.valueZat == 100000000 and .pools.transparent.valueZat == 100000000' \
  >/dev/null || fail "recipient did not receive 1 TCSH in Ironwood and 1 TCSH transparent: $(balances "$R1")"
for TX in $(echo "$TX_UA $TX_T" | tr ' ' '\n' | sort -u); do
  VIEW=$(zallet z_viewtransaction "[\"$TX\"]")
  jq -e '([.spends[] | .pool] | unique) == ["ironwood"] and
         ([.outputs[] | .pool] - ["ironwood", "transparent"]) == [] and
         all(.outputs[] | select(.walletInternal); .pool == "ironwood") and
         .status == "mined"' <<<"$VIEW" >/dev/null \
    || fail "payout $TX is not an Ironwood spend with Ironwood/transparent outputs: $VIEW"
  # ZIP 317 at TCASH's 400 zatoshi per logical action (P26).
  ACTIONS=$(jq '[2, (.spends | length), ([.outputs[] | select(.pool == "ironwood")] | length)] | max' <<<"$VIEW")
  TOUT=$(jq '[.outputs[] | select(.pool == "transparent")] | length' <<<"$VIEW")
  jq -e --argjson fee $((400 * (ACTIONS + TOUT))) '(.fee * 100000000 | round) == $fee' <<<"$VIEW" >/dev/null \
    || fail "payout $TX fee is not ZIP 317 at 400 zat/action: $(jq .fee <<<"$VIEW")"
done
echo "recipient: $(balances "$R1")"

step "pay a post-quantum tcpq address (TB13l)"
T_PQ=$(expect 202 - "$R1_PQ" 172.16.5.1 | jq -r '.token')
wait_for "the tcpq payout to be sent" 300 is_status "$T_PQ" sent
TX_PQ=$(curl -sS "$FAUCET_URL/api/request/$T_PQ" | jq -r '.txid')
mine_to 2 "$FAUCET_UA"
wait_for "the tcpq payout to be confirmed" 60 is_status "$T_PQ" confirmed
balances "$R1" | jq -e '.pools.pq3.valueZat == 100000000' >/dev/null \
  || fail "recipient did not receive 1 TCSH in PQ3: $(balances "$R1")"
# z_viewtransaction lists no PQ3 outputs, so only the spends are checked here.
zallet z_viewtransaction "[\"$TX_PQ\"]" | jq -e '([.spends[] | .pool] | unique) == ["ironwood"]' >/dev/null \
  || fail "tcpq payout $TX_PQ does not spend only Ironwood: $(zallet z_viewtransaction "[\"$TX_PQ\"]")"
echo "sent: tcpq in $TX_PQ; recipient: $(balances "$R1")"

# ------------------------------------------------------------------------------------------------
step "global cap: one more payout fits, then the cap refuses"
T3=$(expect 202 - "$R2_UA" 192.0.2.77 | jq -r '.token')
NEW_T=$(pyaddr "import os; print(A.b58check_encode(bytes([0x0f, 0x12]) + os.urandom(20)))")
expect 429 daily_cap "$NEW_T" 100.64.0.1 >/dev/null
wait_for "the third payout to be sent" 300 is_status "$T3" sent

step "limits survive a restart"
stop_faucet
start_faucet
expect 429 address_limited "$R1_T" 100.64.9.9 >/dev/null
expect 429 daily_cap "$NEW_T" 100.64.10.10 >/dev/null
mine_to 1 "$FAUCET_UA"
wait_for "the third payout to be confirmed" 60 is_status "$T3" confirmed
balances "$R2" | jq -e '.pools.ironwood.valueZat == 100000000' >/dev/null \
  || fail "second recipient did not receive 1 TCSH in Ironwood: $(balances "$R2")"

# ------------------------------------------------------------------------------------------------
step "30 parallel requests with room for 5 more: exactly 5 admitted, paid in one batch"
stop_faucet
start_faucet FAUCET_DAILY_CAP=9
ADDRS=$(pyaddr "import os
for _ in range(30): print(A.b58check_encode(bytes([0x0f, 0x12]) + os.urandom(20)))")
PIDS=
i=0
for ADDR in $ADDRS; do
  i=$((i + 1))
  ask "$ADDR" "10.$i.0.1" > "$WORK/par.$i" &
  PIDS="$PIDS $!"
done
wait $PIDS  # only the requests: a bare `wait` would wait for zebrad and the wallet too
ADMITTED=$(grep -l '^202 ' "$WORK"/par.* | wc -l | tr -d ' ')
CAPPED=$(grep -l '"daily_cap"' "$WORK"/par.* | wc -l | tr -d ' ')
[ "$ADMITTED" = 5 ] && [ "$CAPPED" = 25 ] || fail "expected 5 admitted and 25 capped, got $ADMITTED and $CAPPED"
TOKENS=$(grep -h '^202 ' "$WORK"/par.* | cut -d' ' -f2- | jq -r '.token')
all_sent() { for t in $TOKENS; do is_status "$t" sent || return 1; done; }
wait_for "the 5 payouts to be sent" 300 all_sent
TXIDS=$(for t in $TOKENS; do curl -sS "$FAUCET_URL/api/request/$t" | jq -r '.txid'; done | sort -u)
echo "5 payouts in $(wc -l <<<"$TXIDS" | tr -d ' ') transaction(s)"
curl -sS "$FAUCET_URL/api/status" | jq -e '.paid_in_window == "9.00000000"' >/dev/null \
  || fail "paid in window is not exactly the cap: $(curl -sS "$FAUCET_URL/api/status")"

# ------------------------------------------------------------------------------------------------
step "balance alarm"
stop_faucet
start_faucet FAUCET_LOW_BALANCE=100000
wait_for "the health check to report the low balance" 30 sh -c "[ \"\$(curl -sS $FAUCET_URL/healthz)\" = 'balance low' ]"
grep -q "BALANCE LOW" "$WORK/faucet.log" || fail "no BALANCE LOW line in the faucet log"
curl -sS "$FAUCET_URL/api/status" | jq -e '.low_balance' >/dev/null || fail "status does not report low_balance"
grep -E '([0-9]{1,3}\.){3}[0-9]{1,3}' "$WORK/faucet.log" | grep -v '127.0.0.1' && fail "the faucet log contains a client IP"
echo "alarm fires; no client IP in the log"

# Reached only when every step above ran (see cleanup).
COMPLETED=1
