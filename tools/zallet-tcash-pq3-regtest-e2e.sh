#!/usr/bin/env bash
# End-to-end check of tcash-wallet's post-quantum transparent (PQ3, `tcpq…`) support on TCASH
# Regtest (PLAN P36), driving real release binaries:
#
#   1. a TCASH Regtest zebrad release build (default features, which include the `indexer`
#      gRPC that the wallet follows), and
#   2. the wallet's zebra backend (`tcash-wallet-zebra`).
#
# It checks that:
#   - `z_getnewpq3address` gives `tcpqregtest1…` addresses, listed by `listaddresses` and valid
#     for `validateaddress` (WR2-7);
#   - zebrad mines to the wallet's bare `tcpq` address (PQ-F2), and the wallet sees the PQ3
#     coinbase as immature, then mature (100 blocks), in `getbalances`, `z_getbalanceforaccount`
#     and `z_listunspent` (pool "pq3");
#   - `z_shieldcoinbase` from the `tcpq` address shields PQ3 coinbase into Ironwood only (P6),
#     paying the ZIP 317 fee (400 zatoshis per logical action, 53 per PQ3 input; P26), and
#     `z_listtransactions` lists it as sent by the account (WR2-2), to the Orchard receiver paid,
#     with the unified address as handed out (WR2-8, WR2-12);
#   - `z_getaddressforaccount` at the same diversifier index gives the same string (WR2-12);
#   - no PQ3 address is handed out more than 20 beyond the last one paid, default unified
#     addresses share a PQ3 receiver until it is paid, and explicit diversifier indices are
#     outside the gap limit (FC-06);
#   - a PQ3 coinbase output cannot be sent to a transparent recipient, and a payment below the
#     PQ3 dust limit (63,600 zatoshis, P30) is refused;
#   - `z_sendmany` from Ironwood pays a `tcpq` address (a non-coinbase PQ3 output), and
#     `z_sendmany` from that `tcpq` address pays another `tcpq` address with PQ3 change;
#   - `z_listtransactions` lists PQ3 outputs (pool "pq3"): the coinbase receipts and the PQ3
#     transfer with its change (WR2-3);
#   - every PQ3 address's wallet balance equals zebrad's `getaddressbalance`, and every PQ3
#     output the wallet lists is unspent in zebrad's `getaddressutxos`;
#   - an Ironwood coinbase note is spent only after 100 confirmations (P42), and `z_listunspent`
#     lists it meanwhile, marked `generated` with its `blockstomaturity` (WR2-1), and
#     `z_listtransactions` lists it despite zebrad's non-text coinbase memo (WR2-4).
#   - payments to the Orchard-only form of an address derived at an explicit diversifier index,
#     to an Orchard-only address, and to a handed-out address's PQ3 receiver are listed under the
#     address paid, with the handed-out unified address in `unified_address` (WR2-12);
#   - when zebrad restarts under the running wallet and loses its newest block (asserted), the
#     wallet is locked and refuses sends while the node is behind it (WR2-11), keeps going, and
#     follows the node's new chain (WR2-5);
#   - a wallet restarted under a running zebrad, ~1,000 blocks past zebrad's on-disk tip, is not
#     locked while its view of zebrad (rebuilt from zebrad's indexer after it starts) lags zebrad,
#     which has the wallet's blocks: it never waits for the node as for one behind it (WR3-1);
#   - a wallet started on a second zebrad that has not synced yet is locked, then follows it while
#     it syncs from the first, and is unlocked at the tip (WR3-3: the read-state syncer neither
#     panics nor stalls while the node finalizes blocks fast).
#
# E2E_KEEP=1 leaves both processes running on failure, for inspection.
#
# Usage: tools/zallet-tcash-pq3-regtest-e2e.sh <zebrad> <tcash-wallet-zebra>
#   zebrad:              e.g. zebra/target/release/zebrad, built with
#                        `cargo build --release -p zebrad` (default features, no `zcash-networks`)
#   tcash-wallet-zebra:  e.g. wallet/backends/zebra/target/release/tcash-wallet-zebra
# Needs: curl, jq. Leaves its work directory behind on failure for inspection.
set -euo pipefail

ZEBRAD=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
ZALLET=$(cd "$(dirname "$2")" && pwd)/$(basename "$2")
WORK=$(mktemp -d "${TMPDIR:-/tmp}/zallet-tcash-pq3-e2e.XXXXXX")
echo "work directory: $WORK"

# Ports: a random base below the ephemeral port ranges (T15).
BASE=$((20000 + RANDOM % 12000))
P2P=$BASE RPC=$((BASE + 1)) IDX=$((BASE + 2)) ZRPC=$((BASE + 3))
P2PB=$((BASE + 4)) RPCB=$((BASE + 5)) IDXB=$((BASE + 6))
USER=e2e PASS=e2e-password

ZEBRAD_PID= ZALLET_PID= ZEBRADB_PID=
COMPLETED= INTERRUPTED=
cleanup() {
  status=$?
  # Passed only if the run reached its last line (COMPLETED); an early exit with status 0 (as
  # after a signal) is a failure.
  [ "$status" -eq 0 ] && [ -z "$COMPLETED" ] && status=1
  if [ $status -ne 0 ] && [ -n "${E2E_KEEP:-}" ]; then
    echo "E2E_KEEP: leaving zebrad ($ZEBRAD_PID, RPC $RPC), the second zebrad (${ZEBRADB_PID:-none}," \
      "RPC $RPCB) and the wallet ($ZALLET_PID, RPC $ZRPC) running"
    exit "$status"
  fi
  [ -n "$ZALLET_PID" ] && kill "$ZALLET_PID" 2>/dev/null || true
  [ -n "$ZEBRAD_PID" ] && kill "$ZEBRAD_PID" 2>/dev/null || true
  [ -n "$ZEBRADB_PID" ] && kill "$ZEBRADB_PID" 2>/dev/null || true
  wait 2>/dev/null || true
  if [ $status -eq 0 ]; then rm -rf "$WORK"; echo "PASS"; else
    echo "${INTERRUPTED:+INTERRUPTED ($INTERRUPTED): }FAIL (exit $status); logs in $WORK"; tail -n 30 "$WORK/zallet.log" 2>/dev/null || true; fi
  exit "$status"
}
trap cleanup EXIT
trap 'INTERRUPTED=SIGINT; exit 130' INT
trap 'INTERRUPTED=SIGTERM; exit 143' TERM

fail() { echo "FAIL: $*" >&2; exit 1; }
step() { echo; echo "== $*"; }

rpc() { # <port> <auth> <method> <params>
  local out
  out=$(curl -sS --max-time 900 -u "$2" -H 'content-type: application/json' \
    --data "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"$3\",\"params\":$4}" \
    "http://127.0.0.1:$1/") || return 1
  [ -n "$out" ] || return 1
  if [ "$(jq -r '.error // empty | tostring' <<<"$out")" != "" ]; then
    echo "RPC $3 $4 failed: $out" >&2; return 1; fi
  jq -c '.result' <<<"$out"
}
zebra() { rpc "$RPC" "x:x" "$@"; }
zallet() { rpc "$ZRPC" "$USER:$PASS" "$@"; }
# The raw error message of a wallet RPC that must fail.
zallet_error() { # <method> <params>
  curl -sS --max-time 900 -u "$USER:$PASS" -H 'content-type: application/json' \
    --data "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"$1\",\"params\":$2}" \
    "http://127.0.0.1:$ZRPC/" | jq -r '.error.message // empty'
}

wait_for() { # <description> <seconds> <command...>
  local what=$1 secs=$2; shift 2
  for _ in $(seq "$secs"); do if "$@" >/dev/null 2>&1; then return 0; fi; sleep 1; done
  fail "timed out waiting for $what"
}

# ------------------------------------------------------------------------------------------------
step "start a TCASH Regtest zebrad with the indexer gRPC"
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

# ------------------------------------------------------------------------------------------------
step "set up a TCASH Regtest wallet"
[[ $("$ZALLET" --version) == "tcash-wallet "* ]] || fail "not a tcash-wallet binary: $("$ZALLET" --version)"
ZD=$WORK/zallet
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
# PLAN P39: on TCASH the miner address is a post-quantum `tcpq` address (index 0).
PQ=$("$ZALLET" --datadir "$ZD" regtest generate-account-and-miner-address 2>>"$WORK/setup.log")
[[ $PQ == tcpqregtest1* && ${#PQ} -eq 71 ]] || fail "the miner address is not a TCASH Regtest tcpq address: $PQ"

synced() { # <height>
  zallet getwalletstatus '[]' | jq -e "(.fully_synced_height // 0) >= $1" >/dev/null
}
mine_to() { zebra generatetoaddress "[$1, \"$2\"]" >/dev/null; } # <blocks> <address>
sync_tip() {
  local tip
  tip=$(zebra getblockcount '[]')
  wait_for "the wallet to sync to $tip" 300 synced "$tip"
}
op_done() {
  zallet z_getoperationstatus "[[\"$1\"]]" \
    | jq -e 'length == 1 and (.[0].status | IN("queued", "executing") | not)' >/dev/null
}
op_txid() { # <opid> <what>
  wait_for "$2" 900 op_done "$1"
  local res
  res=$(zallet z_getoperationresult "[[\"$1\"]]")
  jq -e '.[0].status == "success"' <<<"$res" >/dev/null || fail "$2 failed: $res"
  jq -r '.[0].result.txid' <<<"$res"
}
op_error() { # <opid>: the error message of a failed operation
  wait_for "operation $1" 900 op_done "$1"
  zallet z_getoperationresult "[[\"$1\"]]" | jq -r '.[0].error.message // empty'
}
TCASH_MARGINAL_FEE=400
PQ3_INPUT_ACTIONS=53
SUBSIDY=208333333
PQ3_DUST=63600

# A first block, so that the wallet has a chain to follow.
mine_to 1 "$PQ"
"$ZALLET" --datadir "$ZD" start > "$WORK/zallet.log" 2>&1 &
ZALLET_PID=$!
wait_for "wallet RPC" 180 zallet getwalletinfo '[]'
sync_tip

ACCOUNT=$(zallet z_listaccounts '[]' | jq -r '.[0].account_uuid')
UA_JSON=$(zallet z_getaddressforaccount "[\"$ACCOUNT\"]")
UA=$(jq -r '.address' <<<"$UA_JSON")
# WR2-12: the same diversifier index is handed out again as the same string (same PQ3 receiver).
UA_AGAIN=$(zallet z_getaddressforaccount "[\"$ACCOUNT\", null, $(jq '.diversifier_index' <<<"$UA_JSON")]" | jq -r '.address')
[ "$UA_AGAIN" = "$UA" ] || fail "z_getaddressforaccount at the same index gave $UA_AGAIN after $UA"

# ------------------------------------------------------------------------------------------------
step "derive another PQ3 address (z_getnewpq3address)"
PQ2=$(zallet z_getnewpq3address "[\"$ACCOUNT\"]")
# The default unified address (z_getaddressforaccount above) took index 1 for its PQ3 receiver
# (P39: Orchard + PQ3, no P2PKH).
UA_PQ=$(zallet z_listunifiedreceivers "[\"$UA\"]")
jq -e 'has("orchard") and has("pq3") and (has("p2pkh") | not)' <<<"$UA_PQ" >/dev/null \
  || fail "the default unified address is not Orchard + PQ3: $UA_PQ"
UA_PQ=$(jq -r '.pq3' <<<"$UA_PQ")
jq -e --arg pq "$PQ" '.address_index == 2 and (.address | startswith("tcpqregtest1")) and .address != $pq' \
  <<<"$PQ2" >/dev/null || fail "unexpected second PQ3 address: $PQ2"
PQ2=$(jq -r '.address' <<<"$PQ2")
zallet listaddresses '[]' | jq -e --arg a "$PQ" --arg b "$PQ2" \
  --arg u "$UA_PQ" '[.[] | .pq3[]? | .addresses[]] == [$a, $u, $b]' >/dev/null \
  || fail "listaddresses does not list the PQ3 addresses: $(zallet listaddresses '[]')"
# WR2-7: the wallet's validateaddress accepts its tcpq addresses, as zebrad's does.
for A in "$PQ" "$PQ2"; do
  zallet validateaddress "[\"$A\"]" | jq -e --arg a "$A" '.isvalid and .address == $a and .isscript == false' \
    >/dev/null || fail "validateaddress refuses $A: $(zallet validateaddress "[\"$A\"]")"
done
echo "PQ3 addresses: $PQ $PQ2"

# ------------------------------------------------------------------------------------------------
step "FC-06: no PQ3 address is handed out beyond the gap limit (20 past the last one paid)"
# Index 0 ($PQ) has received funds, so indexes up to 20 may be handed out; 1 and 2 already are.
for I in $(seq 3 20); do
  zallet z_getnewpq3address "[\"$ACCOUNT\"]" | jq -e --argjson i "$I" '.address_index == $i' >/dev/null \
    || fail "PQ3 address index $I was not handed out"
done
GAP_ERR=$(zallet_error z_getnewpq3address "[\"$ACCOUNT\"]")
grep -q "listaddresses" <<<"$GAP_ERR" || fail "a PQ3 address beyond the gap was handed out: $GAP_ERR"
echo "refused beyond the gap: $GAP_ERR"
# A default unified address still works: it shares the default address's unpaid PQ3 receiver.
UA_SHARED=$(zallet z_getaddressforaccount "[\"$ACCOUNT\"]" | jq -r '.address')
[ "$(zallet z_listunifiedreceivers "[\"$UA_SHARED\"]" | jq -r '.pq3')" = "$UA_PQ" ] \
  || fail "a default unified address did not share the unpaid PQ3 receiver $UA_PQ"
# Explicit receivers at a wallet-chosen index take a new PQ3 index: refused beyond the gap.
ERR=$(zallet_error z_getaddressforaccount "[\"$ACCOUNT\", [\"orchard\", \"pq3\"]]")
grep -q "listaddresses" <<<"$ERR" || fail "explicit pq3 receivers were handed out beyond the gap: $ERR"
# At an explicit diversifier index the PQ3 receiver is outside the gap limit.
X5=$(zallet z_getaddressforaccount "[\"$ACCOUNT\", [\"orchard\", \"p2pkh\", \"pq3\"], 5]" | jq -r '.address')
X5_AGAIN=$(zallet z_getaddressforaccount "[\"$ACCOUNT\", [\"orchard\", \"p2pkh\", \"pq3\"], 5]" | jq -r '.address')
[ "$X5" = "$X5_AGAIN" ] || fail "index 5 gave $X5_AGAIN after $X5"
X5_PQ=$(zallet z_listunifiedreceivers "[\"$X5\"]" | jq -r '.pq3')
[ "$X5_PQ" != "null" ] && [ "$X5_PQ" != "$UA_PQ" ] || fail "index 5 has PQ3 receiver $X5_PQ"
echo "explicit index 5 beyond the gap: $X5"

# ------------------------------------------------------------------------------------------------
step "mine 101 more blocks to the bare tcpq address (PQ-F2)"
mine_to 101 "$PQ"
sync_tip
TIP=$(zebra getblockcount '[]')
# Blocks 1 to 102 all paid PQ; the coinbase of height h is mature in block h + 100.
UNSPENT=$(zallet z_listunspent '[0]' | jq '[.[] | select(.pool == "pq3")]')
jq -e --argjson s $SUBSIDY --arg a "$PQ" \
  'length == 102 and all(.generated and .valueZat == $s and .address == $a)' <<<"$UNSPENT" \
  >/dev/null || fail "the wallet does not list 102 PQ3 coinbase outputs: $UNSPENT"
BAL=$(zallet z_getbalances '[1]' | jq --arg u "$ACCOUNT" '.accounts[] | select(.account_uuid == $u) | .pq3')
MATURE=$(jq '[.[] | select(.blockstomaturity == 0)] | length' <<<"$UNSPENT")
jq -e --argjson m "$MATURE" --argjson s $SUBSIDY \
  '.spendable.valueZat == $m * $s and (.pending.valueZat // 0) == (102 - $m) * $s' <<<"$BAL" >/dev/null \
  || fail "unexpected PQ3 balance (mature $MATURE of 102): $BAL"
# WR2-3: z_listtransactions lists each PQ3 coinbase as a receipt of the account at $PQ.
zallet z_listtransactions "[\"$ACCOUNT\"]" | jq -e --arg pq "$PQ" --argjson s $SUBSIDY \
  '[.[] | select(any(.outputs[]; .pool == "pq3" and .to_address == $pq and .value == $s and
     .from_account == null and (.is_change | not)))] | length == 102 and all(.account_balance_delta == $s)' \
  >/dev/null || fail "z_listtransactions does not list the 102 PQ3 coinbase receipts"
echo "tip $TIP: 102 PQ3 coinbase outputs, $MATURE mature: $BAL"

# ------------------------------------------------------------------------------------------------
step "P6: PQ3 coinbase goes only to Ironwood; z_shieldcoinbase shields it"
UA_P2PKH=$(zallet z_getaddressforaccount "[\"$ACCOUNT\", [\"orchard\", \"p2pkh\"]]" | jq -r '.address')
TADDR=$(zallet z_listunifiedreceivers "[\"$UA_P2PKH\"]" | jq -r '.p2pkh')
ERR=$(zallet_error z_shieldcoinbase "[\"$PQ\", \"$TADDR\", null, 1]")
[ -n "$ERR" ] || fail "shielding PQ3 coinbase to a transparent address was accepted"
SHIELD_N=1
OP=$(zallet z_shieldcoinbase "[\"$PQ\", \"$UA\", null, $SHIELD_N]" | jq -r '.opid')
TXID=$(op_txid "$OP" "z_shieldcoinbase from $PQ")
mine_to 1 "$PQ"
sync_tip
FEE=$((TCASH_MARGINAL_FEE * (PQ3_INPUT_ACTIONS * SHIELD_N + 2)))
RAW=$(zebra getrawtransaction "[\"$TXID\", 1]")
VIEW=$(zallet z_viewtransaction "[\"$TXID\"]")
jq -e '((.vin // []) | length) == 0 and ((.vout // []) | length) == 0 and (.vpqin | length) == 1 and
  ((.vpqout // []) | length) == 0' <<<"$RAW" >/dev/null \
  || fail "the shielding transaction is not one PQ3 input and no transparent outputs: $RAW"
jq -e --argjson v $((SUBSIDY * SHIELD_N - FEE)) \
  '([.outputs[] | .pool] | unique) == ["ironwood"] and ([.outputs[] | .valueZat] | add) == $v' \
  <<<"$VIEW" >/dev/null || fail "the shielding transaction does not pay Ironwood less a ZIP 317 fee of $FEE: $VIEW"
# WR2-2: the wallet's own shielding is listed as sent by its account, not received from outside.
LISTED=$(zallet z_listtransactions "[\"$ACCOUNT\"]" | jq --arg t "$TXID" '[.[] | select(.txid == $t)]')
jq -e --arg u "$ACCOUNT" 'length == 1 and ([.[0].outputs[] | select(.pool == "ironwood")] | length) >= 1 and
  all(.[0].outputs[] | select(.pool == "ironwood"); .from_account == $u)' <<<"$LISTED" >/dev/null \
  || fail "z_listtransactions does not list the shielding as sent by $ACCOUNT: $LISTED"
# WR2-8, WR2-12: under the Orchard receiver paid, with the address as handed out (Orchard + PQ3).
UA_ORCH=$(zallet z_listunifiedreceivers "[\"$UA\"]" | jq -r '.orchard')
jq -e --arg ua "$UA" --arg o "$UA_ORCH" \
  '[.[0].outputs[] | select(.pool == "ironwood") | [.to_address, .unified_address]] | unique == [[$o, $ua]]' \
  <<<"$LISTED" >/dev/null || fail "z_listtransactions does not report the shielding to $UA_ORCH ($UA): $LISTED"
echo "shielded $SHIELD_N PQ3 coinbase output into Ironwood, fee $FEE zat"

# ------------------------------------------------------------------------------------------------
step "Ironwood pays a tcpq address (a non-coinbase PQ3 output)"
PAY=100000000
OP=$(zallet z_sendmany "[\"$UA\", [{\"address\": \"$PQ2\", \"amount\": 1.0}], 1, null, \"AllowRevealedRecipients\"]" | jq -r '.')
TXID=$(op_txid "$OP" "z_sendmany to $PQ2")
mine_to 1 "$PQ"
sync_tip
zebra getrawtransaction "[\"$TXID\", 1]" | jq -e --arg a "$PQ2" --argjson v $PAY \
  '[.vpqout[] | select(.valueZat == $v)] | length == 1' >/dev/null \
  || fail "no PQ3 output of 1 TCSH in $TXID: $(zebra getrawtransaction "[\"$TXID\", 1]")"
zallet z_listunspent '[1]' | jq -e --arg a "$PQ2" --argjson v $PAY \
  '[.[] | select(.pool == "pq3" and .address == $a and .valueZat == $v and (.generated | not))] | length == 1' \
  >/dev/null || fail "the wallet does not list the PQ3 payment to $PQ2"

# ------------------------------------------------------------------------------------------------
step "a tcpq address pays another tcpq address (z_sendmany, PQ3 change)"
ERR=$(zallet_error z_sendmany "[\"$PQ2\", [{\"address\": \"$PQ\", \"amount\": 0.0006}], 1, null, \"AllowFullyTransparent\"]" || true)
[[ $ERR == *dust* ]] || fail "a PQ3 payment below the dust limit was not refused: $ERR"
SEND=40000000
OP=$(zallet z_sendmany "[\"$PQ2\", [{\"address\": \"$PQ\", \"amount\": 0.4}], 1, null, \"AllowFullyTransparent\"]" | jq -r '.')
TXID=$(op_txid "$OP" "z_sendmany from $PQ2")
mine_to 1 "$PQ"
sync_tip
FEE=$((TCASH_MARGINAL_FEE * PQ3_INPUT_ACTIONS))
RAW=$(zebra getrawtransaction "[\"$TXID\", 1]")
jq -e --argjson send $SEND --argjson change $((PAY - SEND - FEE)) \
  '(.vpqin | length) == 1 and ([.vpqout[] | .valueZat] | sort) == ([$send, $change] | sort)' \
  <<<"$RAW" >/dev/null || fail "unexpected PQ3 transfer (fee $FEE): $RAW"
zallet z_listunspent '[1]' | jq -e --arg a "$PQ2" --argjson v $((PAY - SEND - FEE)) \
  '[.[] | select(.pool == "pq3" and .address == $a)] | map(.valueZat) == [$v]' >/dev/null \
  || fail "the wallet does not show only the PQ3 change at $PQ2: $(zallet z_listunspent '[1]')"
# WR2-3: z_listtransactions lists both PQ3 outputs, sent by the account, the change as change.
LISTED=$(zallet z_listtransactions "[\"$ACCOUNT\"]" | jq --arg t "$TXID" '[.[] | select(.txid == $t)]')
jq -e --arg u "$ACCOUNT" --arg pq "$PQ" --arg pq2 "$PQ2" --argjson send $SEND \
  --argjson change $((PAY - SEND - FEE)) --argjson fee $FEE \
  'length == 1 and .[0].account_balance_delta == -$fee and
   ([.[0].outputs[] | {pool, to_address, value, is_change, from_account, to_account}] | sort_by(.value)) ==
   ([{pool: "pq3", to_address: $pq, value: $send, is_change: false, from_account: $u, to_account: $u},
     {pool: "pq3", to_address: $pq2, value: $change, is_change: true, from_account: $u, to_account: $u}]
    | sort_by(.value))' <<<"$LISTED" >/dev/null \
  || fail "z_listtransactions does not list the PQ3 transfer: $LISTED"
echo "PQ3 -> PQ3: sent $SEND, change $((PAY - SEND - FEE)), fee $FEE"

# ------------------------------------------------------------------------------------------------
step "the wallet's PQ3 balances match zebrad's tcpq address index"
for A in "$PQ" "$PQ2"; do
  NODE=$(zebra getaddressbalance "[{\"addresses\": [\"$A\"]}]" | jq '.balance')
  WALLET=$(zallet z_listunspent '[0]' | jq --arg a "$A" '[.[] | select(.pool == "pq3" and .address == $a) | .valueZat] | add // 0')
  [ "$NODE" = "$WALLET" ] || fail "$A: zebrad balance $NODE != wallet $WALLET"
  NODE_UTXOS=$(zebra getaddressutxos "[{\"addresses\": [\"$A\"]}]" | jq -c '[.[] | "\(.txid):\(.outputIndex)"] | sort')
  WALLET_UTXOS=$(zallet z_listunspent '[0]' | jq -c --arg a "$A" '[.[] | select(.pool == "pq3" and .address == $a) | "\(.txid):\(.outindex)"] | sort')
  [ "$NODE_UTXOS" = "$WALLET_UTXOS" ] || fail "$A: zebrad UTXOs $NODE_UTXOS != wallet $WALLET_UTXOS"
  echo "$A: $NODE zat in $(jq length <<<"$NODE_UTXOS") outputs (zebrad and wallet agree)"
done
TOTAL=$(zallet z_gettotalbalance '[0, true]')
echo "z_gettotalbalance: $TOTAL"
jq -e 'has("pq3")' <<<"$TOTAL" >/dev/null || fail "z_gettotalbalance has no pq3 total: $TOTAL"

# ------------------------------------------------------------------------------------------------
step "P42: an Ironwood coinbase note is spendable only after 100 confirmations"
ACCOUNT2=$(zallet z_getnewaccount '["second"]' | jq -r '.account_uuid')
UA2=$(zallet z_getaddressforaccount "[\"$ACCOUNT2\"]" | jq -r '.address')
mine_to 1 "$PQ"
sync_tip
mine_to 1 "$UA2"   # an Ironwood coinbase output (P1) to the second account, its only funds
CB_HEIGHT=$(zebra getblockcount '[]')
mine_to 98 "$PQ"
sync_tip
# Tip CB_HEIGHT + 98: a transaction in the next block would give the note 99 confirmations.
zallet z_getbalances '[1]' | jq -e --arg u "$ACCOUNT2" --argjson s $SUBSIDY \
  '.accounts[] | select(.account_uuid == $u) | .ironwood.pending.valueZat == $s and
   (.ironwood.spendable.valueZat // 0) == 0' >/dev/null \
  || fail "the immature Ironwood coinbase is not pending: $(zallet z_getbalances '[1]')"
# WR2-1: z_listunspent lists the immature Ironwood coinbase note (it failed while one existed),
# marked generated, one block from maturity (a spend in the next block would have 99).
zallet z_listunspent '[0]' | jq -e --arg u "$ACCOUNT2" --argjson s $SUBSIDY \
  '[.[] | select(.account_uuid == $u)] | length == 1 and .[0].pool == "ironwood" and
   .[0].generated and .[0].blockstomaturity == 1 and .[0].valueZat == $s' >/dev/null \
  || fail "z_listunspent does not list the immature Ironwood coinbase: $(zallet z_listunspent '[0]')"
# WR2-4: z_listtransactions lists that coinbase (zebrad's coinbase memo is not valid text; it
# failed the call before).
zallet z_listtransactions "[\"$ACCOUNT2\"]" | jq -e --argjson s $SUBSIDY \
  '[.[] | select(any(.outputs[]; .pool == "ironwood" and .value == $s))] | length == 1' >/dev/null \
  || fail "z_listtransactions does not list the Ironwood coinbase: $(zallet z_listtransactions "[\"$ACCOUNT2\"]")"
ERR=$(zallet_error z_sendmany "[\"$UA2\", [{\"address\": \"$UA\", \"amount\": 0.5}], 1, null, \"FullPrivacy\"]")
[ -n "$ERR" ] || fail "an Ironwood coinbase note with 99 confirmations was spent"
# WR2-9: the refusal says the funds are maturing coinbase, not change to wait one block for.
[[ $ERR == *"mined coinbase"*"100 confirmations"* ]] \
  || fail "the refusal does not say the coinbase is maturing: $ERR"
echo "99 confirmations: refused ($ERR)"
mine_to 1 "$PQ"
sync_tip
OP=$(zallet z_sendmany "[\"$UA2\", [{\"address\": \"$UA\", \"amount\": 0.5}], 1, null, \"FullPrivacy\"]" | jq -r '.')
TXID=$(op_txid "$OP" "z_sendmany of the matured Ironwood coinbase")
echo "100 confirmations: spent in $TXID (coinbase at $CB_HEIGHT)"

# ------------------------------------------------------------------------------------------------
step "WR2-5, WR2-11: zebrad restarts under the running wallet and loses its newest block"
# zebrad backs its non-finalized state up at most every 5 s and does not flush it on shutdown.
# A block mined after a pause is backed up at once, and the next one 5 s after that, so of two
# blocks mined back to back the second is lost by a restart within those 5 s, and mined again
# differently. The wallet must neither stall nor take the node's lower tip for its own, must be
# locked (sends refused) while the node is behind it (WR2-11; the wallet is restarted to see it),
# and must follow the new chain from the fork. A slow machine can miss the window, so the restart
# is tried up to 3 times.
LOST=
for ATTEMPT in 1 2 3; do
  sleep 6   # one fixed pause per attempt, not a wait: let zebrad's backup rate limit lapse
  mine_to 2 "$PQ"
  sync_tip
  BEFORE=$(zebra getblockcount '[]')
  LOG_FROM=$(($(wc -l < "$WORK/zallet.log") + 1))
  kill "$ZEBRAD_PID"; wait "$ZEBRAD_PID" 2>/dev/null || true
  "$ZEBRAD" -c "$WORK/zebrad.toml" start >> "$WORK/zebrad.log" 2>&1 &
  ZEBRAD_PID=$!
  wait_for "zebrad RPC" 120 zebra getblockcount '[]'
  AFTER=$(zebra getblockcount '[]')
  if [ "$AFTER" -lt "$BEFORE" ]; then LOST=1; break; fi
  echo "attempt $ATTEMPT: zebrad kept its tip $BEFORE across the restart; retrying"
done
[ -n "$LOST" ] || fail "zebrad never lost a block across 3 restarts, so the node-behind path was not exercised"
# The running wallet's backend keeps its own copy of the node's newest blocks, so it does not see
# the node's lower tip until the node's chain moves on. A wallet restarted now reads the node's
# state afresh and finds the node behind it on the same chain.
kill "$ZALLET_PID"; wait "$ZALLET_PID" 2>/dev/null || true
"$ZALLET" --datadir "$ZD" start >> "$WORK/zallet.log" 2>&1 &
ZALLET_PID=$!
wait_for "wallet RPC after its restart" 180 zallet getwalletinfo '[]'
# WR2-11: the wallet (at $BEFORE) is locked while the node is behind it, and refuses a send.
wallet_locked() { zallet getwalletstatus '[]' | jq -e --argjson n "$AFTER" '.locked and .node_tip.height == $n' >/dev/null; }
wait_for "the wallet to report the node behind it" 60 wallet_locked
ERR=$(zallet_error z_sendmany "[\"$UA\", [{\"address\": \"$PQ2\", \"amount\": 0.01}], 1, null, \"AllowRevealedRecipients\"]")
[[ $ERR == *"node is behind the wallet"* ]] || fail "a send while the node is behind was not refused as such: $ERR"
echo "node at $AFTER behind the wallet at $BEFORE: locked, send refused ($ERR)"
mine_to 3 "$PQ"
TIP=$(zebra getblockcount '[]')
HASH=$(zebra getblockhash "[$TIP]" | jq -r .)
wallet_at_node_tip() { zallet getwalletstatus '[]' | jq -e --arg h "$HASH" '.wallet_tip.blockhash == $h' >/dev/null; }
wait_for "the wallet to follow the node's chain to $TIP" 180 wallet_at_node_tip
tail -n +"$LOG_FROM" "$WORK/zallet.log" | grep -q "diverges from the best chain" \
  && fail "the wallet gave up after the node restart"
sync_tip
zallet getwalletstatus '[]' | jq -e '.locked | not' >/dev/null || fail "the wallet stayed locked after the node caught up"
echo "zebrad tip $BEFORE before its restart, $AFTER after; the wallet follows the node's chain at $TIP"

# ------------------------------------------------------------------------------------------------
step "WR2-12: deposits to addresses derived at explicit diversifier indices are listed as paid"
# The bridge derives a unified address at an explicit diversifier index and gives payers its
# Orchard-only form (`z_listunifiedreceivers` "orchard"); the payment must be listed under that
# string. A unified address requested as Orchard only is listed under itself. A deposit to the
# PQ3 receiver of a handed-out address is listed under its tcpq address, with the unified address.
DI_UA=$(zallet z_getaddressforaccount "[\"$ACCOUNT\", null, 7]" | jq -r '.address')
DI_RECEIVERS=$(zallet z_listunifiedreceivers "[\"$DI_UA\"]")
DI_ORCH=$(jq -r '.orchard' <<<"$DI_RECEIVERS")
DI_PQ=$(jq -r '.pq3' <<<"$DI_RECEIVERS")
# An explicit diversifier index gets its own PQ3 receiver (never the shared default one).
[ "$DI_PQ" != "$UA_PQ" ] || fail "the address at index 7 shares the default PQ3 receiver $UA_PQ"
ORCH_ONLY=$(zallet z_getaddressforaccount "[\"$ACCOUNT\", [\"orchard\"], 8]" | jq -r '.address')
[ "$(zallet z_listunifiedreceivers "[\"$ORCH_ONLY\"]" | jq -r '.orchard')" = "$ORCH_ONLY" ] \
  || fail "the Orchard-only address $ORCH_ONLY is not its own Orchard receiver"
# The second account's change from its last send was in a block zebrad lost above; the wallet
# hands it to the node again (WR1), so mine until it is spendable.
ua2_spendable() {
  zallet z_getbalances '[1]' | jq -e --arg u "$ACCOUNT2" \
    '.accounts[] | select(.account_uuid == $u) | (.ironwood.spendable.valueZat // 0) >= 40000000' >/dev/null
}
for _ in 1 2 3; do mine_to 1 "$PQ"; sync_tip; if ua2_spendable; then break; fi; done
ua2_spendable || fail "the second account's change is not spendable: $(zallet z_getbalances '[1]')"
OP=$(zallet z_sendmany "[\"$UA2\", [{\"address\": \"$DI_ORCH\", \"amount\": 0.1}, {\"address\": \"$ORCH_ONLY\", \"amount\": 0.2}], 1, null, \"FullPrivacy\"]" | jq -r '.')
TXID=$(op_txid "$OP" "z_sendmany to Orchard-only addresses at indices 7 and 8")
mine_to 1 "$DI_PQ"
sync_tip
PQ_CB=$(zebra getblock "[\"$(zebra getblockcount '[]')\", 1]" | jq -r '.tx[0]')
LISTED=$(zallet z_listtransactions "[\"$ACCOUNT\"]")
jq -e --arg t "$TXID" --arg o "$DI_ORCH" --arg ua "$DI_UA" --arg o8 "$ORCH_ONLY" --arg acct "$ACCOUNT" \
  '[.[] | select(.txid == $t) | .outputs[] | select(.to_account == $acct) | [.to_address, .unified_address, .value]]
   | sort_by(.[2]) == [[$o, $ua, 10000000], [$o8, null, 20000000]]' <<<"$LISTED" >/dev/null \
  || fail "z_listtransactions does not list the payments under the addresses paid: $(jq --arg t "$TXID" '.[] | select(.txid == $t)' <<<"$LISTED")"
jq -e --arg t "$PQ_CB" --arg pq "$DI_PQ" --arg ua "$DI_UA" \
  '[.[] | select(.txid == $t) | .outputs[] | select(.pool == "pq3") | [.to_address, .unified_address]] == [[$pq, $ua]]' \
  <<<"$LISTED" >/dev/null \
  || fail "z_listtransactions does not list the PQ3 deposit under $DI_PQ with $DI_UA: $(jq --arg t "$PQ_CB" '.[] | select(.txid == $t)' <<<"$LISTED")"
NEXT_PQ=$(zallet z_listunifiedreceivers "[\"$(zallet z_getaddressforaccount "[\"$ACCOUNT\", null, 9]" | jq -r '.address')\"]" | jq -r '.pq3')
[ "$NEXT_PQ" != "$DI_PQ" ] && [ "$NEXT_PQ" != "null" ] \
  || fail "the address at index 9 did not get its own PQ3 receiver: $NEXT_PQ"
echo "index 7: paid at $DI_ORCH and $DI_PQ; index 8 (Orchard only): paid at $ORCH_ONLY; index 9: new PQ3 receiver $NEXT_PQ"

# ------------------------------------------------------------------------------------------------
step "WR3-1: a restarted wallet stays usable while only its view of the node lags"
# The wallet's zebra backend reads zebrad's on-disk state, which ends ~1,000 blocks
# (MAX_BLOCK_REORG_HEIGHT) below zebrad's tip, and rebuilds the blocks above it from zebrad's
# indexer after it starts, so for a while it sees zebrad below the wallet's tip. zebrad itself
# has the wallet's blocks, so the wallet must not be locked as for a node behind it (WR2-11).
for _ in $(seq 10); do mine_to 100 "$PQ"; done
sync_tip
TIP=$(zebra getblockcount '[]')
LOG_FROM=$(($(wc -l < "$WORK/zallet.log") + 1))
kill "$ZALLET_PID"; wait "$ZALLET_PID" 2>/dev/null || true
"$ZALLET" --datadir "$ZD" start >> "$WORK/zallet.log" 2>&1 &
ZALLET_PID=$!
wait_for "wallet RPC after its restart" 180 zallet getwalletinfo '[]'
view_lags() {
  tail -n +"$LOG_FROM" "$WORK/zallet.log" | grep -q "the wallet's view of the node is catching up"
}
wait_for "the wallet to find that only its view of the node lags" 60 view_lags
LAG=$(tail -n +"$LOG_FROM" "$WORK/zallet.log" | grep -m1 "view of the node is catching up" | sed -nE "s/.*The node's tip ([0-9]+) .*/\1/p")
unlocked() { zallet getwalletstatus '[]' | jq -e '.locked | not' >/dev/null; }
wait_for "the restarted wallet to be unlocked" 30 unlocked
zallet z_getbalances '[1]' >/dev/null || fail "a balance call failed while the wallet's view of the node lags"
at_tip() { zallet getwalletstatus '[]' | jq -e --argjson t "$TIP" '.node_tip.height == $t and (.locked | not)' >/dev/null; }
wait_for "the wallet's view of the node to reach $TIP" 300 at_tip
tail -n +"$LOG_FROM" "$WORK/zallet.log" | grep -q "on the same chain; waiting for it" \
  && fail "the wallet waited for a node that has its blocks"
tail -n +"$LOG_FROM" "$WORK/zallet.log" | grep -q "The node's tip $TIP has reached the wallet's" \
  || fail "the wallet did not log its view of the node catching up"
echo "restarted at $TIP with its view of the node at $LAG: unlocked, never waited for the node"

# ------------------------------------------------------------------------------------------------
step "WR3-3: a wallet started while its zebrad is still syncing follows it to the tip"
# The wallet is restarted on a second zebrad that has only the genesis block, and is locked: that
# node really is behind it. Then the second zebrad is restarted with the first as its peer, and
# syncs ~1,200 blocks under the running wallet, finalizing them faster than it streams them. The
# read-state syncer must neither panic nor stall (a live wallet's view of its syncing node froze
# for good this way), and the wallet must follow the node to the tip, and be unlocked there.
TIP=$(zebra getblockcount '[]')
sed -e "s/127.0.0.1:$P2P\"/127.0.0.1:$P2PB\"/" -e "s/127.0.0.1:$RPC\"/127.0.0.1:$RPCB\"/" \
  -e "s/127.0.0.1:$IDX\"/127.0.0.1:$IDXB\"/" -e "s|$WORK/zebra-state\"|$WORK/zebra-state-b\"|" \
  "$WORK/zebrad.toml" > "$WORK/zebrad-b-alone.toml"
sed -e "s/^initial_testnet_peers = .*/initial_testnet_peers = [\"127.0.0.1:$P2P\"]/" \
  "$WORK/zebrad-b-alone.toml" > "$WORK/zebrad-b.toml"
grep -q "127.0.0.1:$P2P\"]" "$WORK/zebrad-b.toml" || fail "the second zebrad's config has no peer"
kill "$ZALLET_PID"; wait "$ZALLET_PID" 2>/dev/null || true
"$ZEBRAD" -c "$WORK/zebrad-b-alone.toml" start > "$WORK/zebrad-b.log" 2>&1 &
ZEBRADB_PID=$!
zebrab() { rpc "$RPCB" "x:x" "$@"; }
wait_for "the second zebrad's RPC" 120 zebrab getblockcount '[]'
sed -i.bak -e "s/127.0.0.1:$RPC\"/127.0.0.1:$RPCB\"/" -e "s/127.0.0.1:$IDX\"/127.0.0.1:$IDXB\"/" \
  -e "s|$WORK/zebra-state\"|$WORK/zebra-state-b\"|" "$ZD/zallet.toml"
LOG_FROM=$(($(wc -l < "$WORK/zallet.log") + 1))
"$ZALLET" --datadir "$ZD" start >> "$WORK/zallet.log" 2>&1 &
ZALLET_PID=$!
wait_for "wallet RPC on the second zebrad" 180 zallet getwalletinfo '[]'
locked_behind() {
  zallet getwalletstatus '[]' | jq -e --argjson t "$TIP" '.locked and .node_tip.height < $t' >/dev/null
}
wait_for "the wallet to be locked behind the second zebrad" 60 locked_behind
kill "$ZEBRADB_PID"; wait "$ZEBRADB_PID" 2>/dev/null || true
"$ZEBRAD" -c "$WORK/zebrad-b.toml" start >> "$WORK/zebrad-b.log" 2>&1 &
ZEBRADB_PID=$!
at_b_tip() {
  zallet getwalletstatus '[]' | jq -e --argjson t "$TIP" \
    '.node_tip.height == $t and .wallet_tip.height == $t and (.locked | not)' >/dev/null
}
wait_for "the wallet to follow the syncing second zebrad to $TIP" 300 at_b_tip
kill -0 "$ZALLET_PID" 2>/dev/null || fail "the wallet exited"
tail -n +"$LOG_FROM" "$WORK/zallet.log" | grep -qE "panicked|read-state syncer" \
  && fail "the read-state syncer failed: $(tail -n +"$LOG_FROM" "$WORK/zallet.log" | grep -E -m3 'panicked|read-state syncer')"
echo "the wallet, locked on a second zebrad at genesis, followed it while it synced to $TIP, and is unlocked"

# Reached only when every step above ran (see cleanup).
COMPLETED=1
