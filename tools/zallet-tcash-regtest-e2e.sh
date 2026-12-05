#!/usr/bin/env bash
# End-to-end check of Zallet on TCASH Regtest (PLAN-PHASE4 §4, "Regtest, Zallet"), driving real
# release binaries:
#
#   1. a TCASH Regtest zebrad release build, which includes the `indexer` feature since Z14
#      (Zallet reads its state and follows its tip over the indexer gRPC), and
#   2. Zallet's zebra backend (`tcash-wallet-zebra`).
#
# It checks that Zallet starts against the TCASH node (the ZL3 consensus check accepts it), syncs,
# creates a TCASH unified address (Ironwood/Orchard + transparent receivers, `tcuregtest1…`),
# receives mined transparent coinbase (one 2.08333333 TCSH subsidy per block), shields it to
# Ironwood with `z_shieldcoinbase` (P6), sends Ironwood to Ironwood and Ironwood to a transparent
# address with `z_sendmany`, and checks balances, the pools of every input and output (only
# transparent and Ironwood; never Orchard or Sapling) and the ZIP 317 fee of each transaction.
#
# Then (PLAN-PHASE4 ZN4 cross-check) it starts the TCASH indexer (Zaino) on the same node,
# imports both accounts' unified full viewing keys (`z_exportviewingkey`) into the light client,
# syncs it from the indexer, and checks that it finds the same Ironwood notes as Zallet: the same
# (txid, action index, value, nullifier, spending txid) rows in both wallets' databases, and the
# same Ironwood balance.
#
# A send that needs the change of a send not yet mined says to wait for it, and succeeds once the
# change is mined (WR2-9).
#
# A restarted wallet resumes from its own tip, without rescanning the blocks it had or rewinding,
# while its view of the node catches up (WR2-5), and scans the 40 blocks mined while it was down
# within 15 s (WR2-6).
#
# Finally (WR1) it checks the wallet's handling of reorganizations, using zebrad's `invalidateblock`:
# a transaction removed from the chain is handed to the node again (WR1-1). With a second wallet
# that received a payment from the first and spent it, the payment's block is invalidated while
# the first wallet is stopped: the spend stays pending (the payment can still be mined) and the
# wallet still returns its bytes from `getrawtransaction` (WR1-3); once the first wallet is back
# and the payment is mined again, the spend is mined too (WR1-2, WR1-8). A second such spend,
# whose dropped payment then expires, is marked failed 10 blocks (WR1-15) after the payment's
# expiry height, and `getrawtransaction` then refuses to offer it for a resend (WR1-12). It also
# checks that the startup genesis check (WR1-5) accepted the node, and that a wallet without
# accounts reports itself synced to its tip (WR1-4).
#
# E2E_KEEP=1 leaves the processes running on failure, for inspection.
#
# Usage: tools/zallet-tcash-regtest-e2e.sh <zebrad> <tcash-wallet-zebra> <indexer> <tcash-lightclient>
#   zebrad:        e.g. zebra/target/release/zebrad, built with
#                  `cargo build --release -p zebrad` (default features, no `zcash-networks`)
#   tcash-wallet-zebra:  e.g. wallet/backends/zebra/target/release/tcash-wallet-zebra
#   indexer:       the Zaino binary, e.g. zaino/target/release/tcash-indexer
#   tcash-lightclient:   e.g. tools/tcash-lightclient/target/release/tcash-lightclient
# Needs: curl, jq, sqlite3. Leaves its work directory behind on failure for inspection.
set -euo pipefail

ZEBRAD=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
ZALLET=$(cd "$(dirname "$2")" && pwd)/$(basename "$2")
INDEXER=$(cd "$(dirname "$3")" && pwd)/$(basename "$3")
LC=$(cd "$(dirname "$4")" && pwd)/$(basename "$4")
WORK=$(mktemp -d "${TMPDIR:-/tmp}/zallet-tcash-e2e.XXXXXX")
echo "work directory: $WORK"

# Ports: a random base, so parallel runs and other services don't collide.
# Below Linux's ephemeral port range (32768-60999) and macOS's (49152-65535), so no port is in use
# by an outgoing connection (T15).
BASE=$((20000 + RANDOM % 12000))
P2P=$BASE RPC=$((BASE + 1)) IDX=$((BASE + 2)) ZRPC=$((BASE + 3)) GRPC=$((BASE + 4))
ZRPC_B=$((BASE + 5))
USER=e2e PASS=e2e-password

ZEBRAD_PID= ZALLET_PID= INDEXER_PID= ZALLET_B_PID=
COMPLETED= INTERRUPTED=
cleanup() {
  status=$?
  # Passed only if the run reached its last line (COMPLETED); an early exit with status 0 (as
  # after a signal) is a failure.
  [ "$status" -eq 0 ] && [ -z "$COMPLETED" ] && status=1
  if [ $status -ne 0 ] && [ -n "${E2E_KEEP:-}" ]; then
    echo "E2E_KEEP: leaving zebrad ($ZEBRAD_PID, RPC $RPC) and Zallet ($ZALLET_PID, RPC $ZRPC) running"
    exit "$status"
  fi
  [ -n "$INDEXER_PID" ] && kill "$INDEXER_PID" 2>/dev/null || true
  [ -n "$ZALLET_B_PID" ] && kill "$ZALLET_B_PID" 2>/dev/null || true
  [ -n "$ZALLET_PID" ] && kill "$ZALLET_PID" 2>/dev/null || true
  [ -n "$ZEBRAD_PID" ] && kill "$ZEBRAD_PID" 2>/dev/null || true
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

# JSON-RPC helpers. `zebra <method> <params-json>` and `zallet <method> <params-json>` print
# `.result`, and fail on an RPC error.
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
# The error message of a wallet RPC that must fail (empty if it succeeded).
zallet_error() { # <method> <params>
  curl -sS --max-time 600 -u "$USER:$PASS" -H 'content-type: application/json' \
    --data "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"$1\",\"params\":$2}" \
    "http://127.0.0.1:$ZRPC/" | jq -r '.error.message // empty'
}

mine() { zebra generatetoaddress "[$1, \"$MINER\"]" >/dev/null; } # <blocks>, to the wallet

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
zebra getblockchaininfo '[]' | jq -e '.chain == "tcashregtest" and (.upgrades | keys == ["63a25770"])' \
  >/dev/null || fail "unexpected getblockchaininfo: $(zebra getblockchaininfo '[]')"

# ------------------------------------------------------------------------------------------------
step "set up a TCASH Regtest Zallet wallet"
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
MINER=$("$ZALLET" --datadir "$ZD" regtest generate-account-and-miner-address --legacy-transparent \
  2>>"$WORK/setup.log")
echo "miner address: $MINER"
[[ $MINER == Tm* ]] || fail "miner address is not a TCASH Regtest P2PKH address: $MINER"

synced() { # <height>: the wallet has fully scanned up to at least <height>
  zallet getwalletstatus '[]' | jq -e "(.fully_synced_height // 0) >= $1" >/dev/null
}
# Mines <blocks> blocks, then one more, waiting for the wallet to scan each. The extra block is a
# margin: a wallet that has re-queued its newest block as an unscanned chain-tip range (it does
# so when an account is created, see below) cannot spend notes in the open shard until it scans
# the next block.
mine_and_sync() { # <blocks>
  local tip
  for n in "$1" 1; do
    mine "$n"
    tip=$(zebra getblockcount '[]')
    wait_for "Zallet to sync to $tip" 300 synced "$tip"
  done
}
# An operation has finished once its status is no longer queued or executing. (Only
# `z_getoperationresult` removes it, so it is read once, after this.)
op_done() {
  zallet z_getoperationstatus "[[\"$1\"]]" \
    | jq -e 'length == 1 and (.[0].status | IN("queued", "executing") | not)' >/dev/null
}
# Waits for operation <opid> and prints its txid; fails unless it succeeded.
op_txid() { # <opid> <what>
  wait_for "$2" 600 op_done "$1"
  local res
  res=$(zallet z_getoperationresult "[[\"$1\"]]")
  jq -e '.[0].status == "success"' <<<"$res" >/dev/null || fail "$2 failed: $res"
  jq -r '.[0].result.txid' <<<"$res"
}
# ZIP 317 fee in zatoshis for <transparent logical actions> and <Ironwood actions> (an Ironwood
# bundle has at least 2 actions, so callers count max(2, spends, outputs)). TCASH's marginal fee
# is 400 zatoshi per logical action (PQ-F1, PLAN P26), the relay minimum.
TCASH_MARGINAL_FEE=400
zip317_fee() { echo $((TCASH_MARGINAL_FEE * ($1 + $2 > 2 ? $1 + $2 : 2))); }

# ------------------------------------------------------------------------------------------------
step "mine 101 blocks of transparent coinbase to the wallet, then start Zallet"
mine 101
"$ZALLET" --datadir "$ZD" start > "$WORK/zallet.log" 2>&1 &
ZALLET_PID=$!
wait_for "Zallet RPC" 180 zallet getwalletinfo '[]'
grep -q "consensus rules are compatible" "$WORK/zallet.log" \
  || fail "Zallet did not report a compatible TCASH node (ZL3)"
wait_for "Zallet to sync to 101" 300 synced 101

ACCOUNT=$(zallet z_listaccounts '[]' | jq -r '.[0].account_uuid')
UA=$(zallet z_getaddressforaccount "[\"$ACCOUNT\"]" | jq -r '.address')
echo "account $ACCOUNT, address $UA"
[[ $UA == tcuregtest1* ]] || fail "not a TCASH Regtest unified address: $UA"
zallet z_listunifiedreceivers "[\"$UA\"]" \
  | jq -e 'has("orchard") and has("pq3") and (has("p2pkh") | not) and (has("sapling") | not)' >/dev/null \
  || fail "unexpected receivers (ZL4): $(zallet z_listunifiedreceivers "[\"$UA\"]")"

# A second account, to receive the Ironwood payment below. It is created here, before the
# wallet's funds are shielded: a new account's birthday is the chain tip, and creating it queues
# the tip block for rescanning, which keeps notes in the open shard unspendable until the next
# block is scanned.
ACCOUNT2=$(zallet z_getnewaccount '["second"]' | jq -r '.account_uuid')
UA2=$(zallet z_getaddressforaccount "[\"$ACCOUNT2\"]" | jq -r '.address')
mine 1
wait_for "Zallet to sync to 102" 300 synced 102

balances() { zallet z_getbalanceforaccount "[\"$1\", 1]"; } # <account>
# Every coinbase output is one block subsidy, 2.08333333 TCASH (D2), to the miner address.
SUBSIDY=208333333
COINBASE=$(zallet z_listunspent '[0]' | jq '[.[] | select(.pool == "transparent")]')
jq -e --argjson s $SUBSIDY 'length >= 2 and all(.generated and .valueZat == $s)' <<<"$COINBASE" \
  >/dev/null || fail "unexpected spendable coinbase outputs: $COINBASE"
# All 102 blocks mined so far paid the wallet's miner address.
TOTAL=$(zallet z_gettotalbalance '[0, true]')
jq -e --argjson v $((SUBSIDY * 102)) '(.transparent | tonumber * 100000000 | round) == $v' \
  <<<"$TOTAL" >/dev/null || fail "transparent total is not 102 block subsidies: $TOTAL"
echo "coinbase: $(jq length <<<"$COINBASE") spendable outputs; total $TOTAL"

# No address the wallet stores or shows has a Sapling receiver (ZL4, and the zcash_client_sqlite
# fix): neither the addresses created with each account nor those derived on request.
no_sapling_anywhere() {
  local listed uas ua
  listed=$(zallet listaddresses '[]')
  jq -e '[.. | objects | select(has("receiver_types")) | .receiver_types[]] | index("sapling") | not' \
    <<<"$listed" >/dev/null || fail "a stored address has a Sapling receiver: $listed"
  uas=$(jq -r '.. | objects | select(has("receiver_types")) | .address' <<<"$listed")
  [ -n "$uas" ] || fail "listaddresses shows no unified address: $listed"
  for ua in $uas; do
    [[ $ua == tcuregtest1* ]] || fail "not a TCASH Regtest unified address: $ua"
    zallet z_listunifiedreceivers "[\"$ua\"]" | jq -e 'has("sapling") | not' >/dev/null \
      || fail "a listed address has a Sapling receiver: $ua"
  done
  echo "listaddresses: $(wc -w <<<"$uas" | tr -d ' ') unified addresses, none with a Sapling receiver"
}
no_sapling_anywhere

# ------------------------------------------------------------------------------------------------
step "a Sapling receiver is refused on TCASH (ZL4)"
ZS=$(zallet z_getaddressforaccount "[\"$ACCOUNT\", [\"sapling\", \"orchard\"]]" 2>&1 || true)
grep -q "Sapling" <<<"$ZS" || fail "a Sapling receiver was offered: $ZS"

# ------------------------------------------------------------------------------------------------
step "shield mature transparent coinbase to Ironwood (z_shieldcoinbase, P6)"
SHIELD_N=2
OP=$(zallet z_shieldcoinbase "[\"$MINER\", \"$UA\", null, $SHIELD_N]" | jq -r '.opid')
TXID=$(op_txid "$OP" z_shieldcoinbase)
mine_and_sync 1
VIEW=$(zallet z_viewtransaction "[\"$TXID\"]")
FEE=$(zip317_fee $SHIELD_N 2)
jq -e --argjson s $SUBSIDY --argjson n $SHIELD_N --argjson fee $FEE '
  ([.spends[]? | .pool] | unique | . - ["transparent"]) == [] and
  ([.outputs[] | .pool] | unique) == ["ironwood"] and
  ([.outputs[] | .valueZat] | add) == ($s * $n - $fee)' <<<"$VIEW" >/dev/null \
  || fail "shielding transaction is not transparent -> Ironwood with a ZIP 317 fee: $VIEW"
echo "shielded $SHIELD_N coinbase outputs into Ironwood (fee $FEE zat): $(balances "$ACCOUNT")"
balances "$ACCOUNT" | jq -e --argjson v $((SUBSIDY * SHIELD_N - FEE)) '.pools.ironwood.valueZat == $v' \
  >/dev/null || fail "unexpected Ironwood balance after shielding: $(balances "$ACCOUNT")"

# ------------------------------------------------------------------------------------------------
step "send Ironwood to Ironwood (z_sendmany to a second account)"
SEND=150000000
OP=$(zallet z_sendmany "[\"$UA\", [{\"address\": \"$UA2\", \"amount\": 1.5}], 1, null, \"FullPrivacy\"]" \
  | jq -r '.')
TXID=$(op_txid "$OP" z_sendmany)
mine_and_sync 1
VIEW=$(zallet z_viewtransaction "[\"$TXID\"]")
ACTIONS=$(jq '[2, (.spends | length), (.outputs | length)] | max' <<<"$VIEW")
jq -e --argjson fee "$(zip317_fee 0 "$ACTIONS")" --argjson send $SEND '
  ([.spends[] | .pool] | unique) == ["ironwood"] and
  ([.outputs[] | .pool] | unique) == ["ironwood"] and
  (.fee * 100000000 | round) == $fee and
  any(.outputs[]; .valueZat == $send and (.walletInternal | not))' <<<"$VIEW" >/dev/null \
  || fail "z_sendmany transaction is not Ironwood -> Ironwood with a ZIP 317 fee: $VIEW"
echo "second account: $(balances "$ACCOUNT2")"
balances "$ACCOUNT2" | jq -e --argjson v $SEND '.pools == {"ironwood": {"valueZat": $v}}' >/dev/null \
  || fail "second account did not receive 1.5 TCASH in Ironwood: $(balances "$ACCOUNT2")"

# ------------------------------------------------------------------------------------------------
step "send Ironwood to a transparent address (z_sendmany, change stays in Ironwood)"
# P39: the default address has a PQ3 receiver instead of P2PKH; legacy P2PKH on request.
UA2_P2PKH=$(zallet z_getaddressforaccount "[\"$ACCOUNT2\", [\"orchard\", \"p2pkh\"]]" | jq -r '.address')
TADDR=$(zallet z_listunifiedreceivers "[\"$UA2_P2PKH\"]" | jq -r '.p2pkh')
[[ $TADDR == Tm* ]] || fail "not a TCASH Regtest P2PKH receiver: $TADDR"
TSEND=50000000
OP=$(zallet z_sendmany \
  "[\"$UA\", [{\"address\": \"$TADDR\", \"amount\": 0.5}], 1, null, \"AllowRevealedRecipients\"]" \
  | jq -r '.')
TXID=$(op_txid "$OP" "z_sendmany to $TADDR")
mine_and_sync 1
VIEW=$(zallet z_viewtransaction "[\"$TXID\"]")
ACTIONS=$(jq '[2, (.spends | length), ([.outputs[] | select(.pool == "ironwood")] | length)] | max' \
  <<<"$VIEW")
jq -e --argjson fee "$(zip317_fee 1 "$ACTIONS")" --argjson send $TSEND '
  ([.spends[] | .pool] | unique) == ["ironwood"] and
  ([.outputs[] | .pool] | unique) == ["ironwood", "transparent"] and
  ([.outputs[] | select(.pool == "transparent")] | length) == 1 and
  any(.outputs[]; .pool == "transparent" and .valueZat == $send) and
  all(.outputs[] | select(.walletInternal); .pool == "ironwood") and
  (.fee * 100000000 | round) == $fee' <<<"$VIEW" >/dev/null \
  || fail "Ironwood -> transparent transaction has unexpected pools or fee: $VIEW"
balances "$ACCOUNT2" | jq -e --argjson v $TSEND '.pools.transparent.valueZat == $v' >/dev/null \
  || fail "second account did not receive 0.5 TCASH at $TADDR: $(balances "$ACCOUNT2")"
echo "second account: $(balances "$ACCOUNT2")"

# Every address the wallet created along the way, for both accounts.
no_sapling_anywhere

# ------------------------------------------------------------------------------------------------
step "WR2-9: a send right after a send that needs its change says to wait for confirmation"
IRONWOOD=$(balances "$ACCOUNT" | jq '.pools.ironwood.valueZat')
FIRST_SEND=10000000
OP=$(zallet z_sendmany "[\"$UA\", [{\"address\": \"$UA2\", \"amount\": 0.1}], 1, null, \"FullPrivacy\"]" \
  | jq -r '.')
FIRST=$(op_txid "$OP" "the first of two sends")
# All the account's Ironwood less the first payment and a fee margin: only the first send's change
# (unmined) can make up the difference.
FEE_MARGIN=1000000
SECOND=$(awk -v z=$((IRONWOOD - FIRST_SEND - FEE_MARGIN)) 'BEGIN { printf "%.8f", z / 100000000 }')
# Paid to the account itself, so that its funds stay for the steps below.
SECOND_SEND="[\"$UA\", [{\"address\": \"$UA\", \"amount\": $SECOND}], 1, null, \"FullPrivacy\"]"
ERR=$(zallet_error z_sendmany "$SECOND_SEND")
[[ $ERR == *"not confirmed yet"*"wait for the next block"* ]] \
  || fail "a send needing unconfirmed change did not say to wait for it: ${ERR:-it succeeded}"
echo "second send at once: $ERR"
mine_and_sync 1
OP=$(zallet z_sendmany "$SECOND_SEND" | jq -r '.')
SECOND_TX=$(op_txid "$OP" "the second send, after its change confirmed")
mine_and_sync 1
echo "first send $FIRST; the second ($SECOND TCSH) succeeded once mined: $SECOND_TX"

# ------------------------------------------------------------------------------------------------
step "WR2-5: a restarted wallet resumes from its own tip and catches up without rescanning"
# A restarted wallet reads zebrad's state again from its on-disk tip, below the blocks zebrad
# holds in memory, until its tip follower catches up: the node looks behind the wallet. The
# wallet keeps its tip and waits, then scans only the blocks mined while it was down.
OLD_TIP=$(zebra getblockcount '[]')
kill "$ZALLET_PID"; wait "$ZALLET_PID" 2>/dev/null || true; ZALLET_PID=
# WR2-6: steady state scans these one at a time; at the decryptor's former 500 ms per block,
# 40 blocks took at least 20 s.
CATCH_UP=40
mine $CATCH_UP
TIP=$(zebra getblockcount '[]')
LOG_FROM=$(($(wc -l < "$WORK/zallet.log") + 1))
"$ZALLET" --datadir "$ZD" start >> "$WORK/zallet.log" 2>&1 &
ZALLET_PID=$!
wait_for "Zallet RPC" 180 zallet getwalletinfo '[]'
STARTED=$(date +%s)
wait_for "the restarted Zallet to sync to $TIP" 120 synced "$TIP"
ELAPSED=$(($(date +%s) - STARTED))
[ "$ELAPSED" -le 15 ] || fail "the restarted wallet took ${ELAPSED}s to scan $CATCH_UP blocks"
RESCANNED=$(tail -n +"$LOG_FROM" "$WORK/zallet.log" \
  | sed -nE 's/.*Scanning block ([0-9]+) .*/\1/p' | awk -v t="$OLD_TIP" '$1 <= t' | wc -l | tr -d ' ')
[ "$RESCANNED" = 0 ] || fail "the restarted wallet rescanned $RESCANNED blocks it had (tip $OLD_TIP)"
tail -n +"$LOG_FROM" "$WORK/zallet.log" | grep -q "Chain reorg detected" \
  && fail "the restarted wallet took the node's catching-up tip for a reorganization"
WAITED=$(tail -n +"$LOG_FROM" "$WORK/zallet.log" | grep -c "below the wallet's" || true)
echo "restarted at $OLD_TIP, scanned $CATCH_UP new blocks to $TIP in ${ELAPSED}s, none rescanned" \
  "(waited for the node $WAITED times)"

# ------------------------------------------------------------------------------------------------
step "cross-check (ZN4): a light client syncing from the indexer finds Zallet's Ironwood notes"
cat > "$WORK/indexer.toml" <<EOF
backend = "fetch"
network = "tcashregtest"

[grpc_settings]
listen_address = "127.0.0.1:$GRPC"

[validator_settings]
validator_jsonrpc_listen_address = "127.0.0.1:$RPC"
validator_grpc_listen_address = "127.0.0.1:$IDX"

[storage.database]
path = "$WORK/indexer-db"
EOF
"$INDEXER" start --config "$WORK/indexer.toml" > "$WORK/indexer.log" 2>&1 &
INDEXER_PID=$!
indexer_at_tip() {
  "$LC" latest --server "http://127.0.0.1:$GRPC" \
    | jq -e --argjson tip "$(zebra getblockcount '[]')" '.height == $tip'
}
wait_for "the indexer to serve the tip" 300 indexer_at_tip
UFVK1=$(zallet z_exportviewingkey "[\"$UA\"]" | jq -r '.')
UFVK2=$(zallet z_exportviewingkey "[\"$UA2\"]" | jq -r '.')
[[ $UFVK1 == tcuviewregtest1* && $UFVK2 == tcuviewregtest1* ]] \
  || fail "not TCASH Regtest unified full viewing keys: $UFVK1 $UFVK2"
LCDB=$WORK/lightclient.sqlite
SUMMARY=$("$LC" sync --server "http://127.0.0.1:$GRPC" --network regtest --ufvk "$UFVK1" \
  --ufvk "$UFVK2" --birthday 1 --wallet "$LCDB")
echo "light client (both accounts, view-only): $SUMMARY"

# Every Ironwood note a wallet has, with its nullifier and the mined transaction that spent it.
notes() { # <wallet db>
  sqlite3 -readonly "$1" "
    SELECT lower(hex(t.txid)), n.action_index, n.value, lower(hex(n.nf)),
           coalesce((SELECT lower(hex(st.txid)) FROM ironwood_received_note_spends s
                     JOIN transactions st ON st.id_tx = s.transaction_id
                     WHERE s.ironwood_received_note_id = n.id AND st.mined_height IS NOT NULL), '')
    FROM ironwood_received_notes n JOIN transactions t ON t.id_tx = n.transaction_id
    ORDER BY 1, 2"
}
ZALLET_NOTES=$(notes "$ZD/wallet.db")
LC_NOTES=$(notes "$LCDB")
[ -n "$ZALLET_NOTES" ] || fail "Zallet has no Ironwood notes"
[ "$ZALLET_NOTES" = "$LC_NOTES" ] || fail "the light client's Ironwood notes differ from Zallet's:
Zallet:
$ZALLET_NOTES
light client:
$LC_NOTES"
IRONWOOD=$(( $(balances "$ACCOUNT" | jq '.pools.ironwood.valueZat // 0') \
  + $(balances "$ACCOUNT2" | jq '.pools.ironwood.valueZat // 0') ))
jq -e --argjson v $IRONWOOD '.ironwood_total == $v' <<<"$SUMMARY" >/dev/null \
  || fail "light client Ironwood balance $(jq .ironwood_total <<<"$SUMMARY") != Zallet's $IRONWOOD"
echo "$(wc -l <<<"$ZALLET_NOTES" | tr -d ' ') Ironwood notes, nullifiers and spends match; Ironwood balance $IRONWOOD"

# ------------------------------------------------------------------------------------------------
step "WR1-1: a transaction a reorg took out of the chain is handed to the node again"
# zebrad itself resubmits a `sendrawtransaction` transaction that is in neither its mempool nor its
# chain, until it sees it in one of them; it looks once per block spacing (25 seconds on TCASH)
# after its tip height changes. Waiting two spacings after a transaction is mined lets zebrad drop
# it, so that only the wallet can bring it back after a reorg.
ZEBRA_RESUBMIT_SETTLE=55
# The wallet follows the indexer's tip, which reports a reorg once the new branch is longer than
# the wallet's tip, so after invalidating <n> blocks the test mines <n> + 1 on the new branch.
in_mempool() { zebra getrawmempool '[]' | jq -e --arg t "$1" 'index($t) != null' >/dev/null; }
not_in_mempool() { ! in_mempool "$1"; }
OP=$(zallet z_sendmany "[\"$UA\", [{\"address\": \"$UA2\", \"amount\": 0.1}], 1, null, \"FullPrivacy\"]" \
  | jq -r '.')
RTX=$(op_txid "$OP" "z_sendmany (rebroadcast check)")
wait_for "$RTX in the mempool" 60 in_mempool "$RTX"
mine 1
H=$(zebra getblockcount '[]')
wait_for "Zallet to sync to $H" 300 synced "$H"
zebra getrawtransaction "[\"$RTX\", 1]" | jq -e --argjson h "$H" '.height == $h' >/dev/null \
  || fail "$RTX was not mined at $H"
sleep $ZEBRA_RESUBMIT_SETTLE
# Invalidating its block takes it out of the chain; zebrad does not put a removed block's
# transactions back into its mempool, so only the wallet can. Two blocks on the new branch
# (without it) are the reorganization the wallet sees.
zebra invalidateblock "[$(zebra getblockhash "[$H]")]" >/dev/null
[ "$(zebra getblockcount '[]')" = $((H - 1)) ] || fail "invalidateblock did not take the tip back"
mine 2
in_mempool "$RTX" && fail "$RTX is in the mempool before the wallet saw the reorg"
wait_for "the wallet to rebroadcast $RTX" 120 in_mempool "$RTX"
grep -q "Rebroadcast unmined transaction $RTX" "$WORK/zallet.log" \
  || fail "the wallet did not log the rebroadcast of $RTX"
mine 1
wait_for "$RTX to be mined again" 60 not_in_mempool "$RTX"
zebra getrawtransaction "[\"$RTX\", 1]" | jq -e --argjson h $((H + 2)) '.height == $h' >/dev/null \
  || fail "$RTX was not mined again at $((H + 2))"
wait_for "Zallet to sync to $((H + 2))" 300 synced $((H + 2))
echo "$RTX: mined at $H, taken out by invalidateblock, rebroadcast by the wallet, mined at $((H + 2))"

# ------------------------------------------------------------------------------------------------
step "WR1-5: the startup check accepted the node's genesis block"
grep -q "consensus rules are compatible" "$WORK/zallet.log" || fail "no compatibility line"
grep -q "genesis block is" "$WORK/zallet.log" && fail "the genesis check complained"

# ------------------------------------------------------------------------------------------------
step "WR1-2: a second wallet's spend whose input's source a reorg dropped stays pending"
ZB=$WORK/zallet-b
mkdir -p "$ZB"
sed -e "s|127.0.0.1:$ZRPC|127.0.0.1:$ZRPC_B|" "$ZD/zallet.toml" > "$ZB/zallet.toml"
"$ZALLET" --datadir "$ZB" generate-encryption-identity >> "$WORK/setup.log" 2>&1
"$ZALLET" --datadir "$ZB" init-wallet-encryption >> "$WORK/setup.log" 2>&1
"$ZALLET" --datadir "$ZB" generate-mnemonic >> "$WORK/setup.log" 2>&1
"$ZALLET" --datadir "$ZB" start > "$WORK/zallet-b.log" 2>&1 &
ZALLET_B_PID=$!
zallet_b() { rpc "$ZRPC_B" "$USER:$PASS" "$@"; }
wait_for "the second wallet's RPC" 180 zallet_b getwalletinfo '[]'
synced_b() { zallet_b getwalletstatus '[]' | jq -e "(.fully_synced_height // 0) >= $1" >/dev/null; }
TIP=$(zebra getblockcount '[]')
# WR1-4: a wallet without accounts counts as synced to its tip.
wait_for "the second wallet (no accounts) to report itself synced to $TIP" 300 synced_b "$TIP"
ACCOUNT_B=$(zallet_b z_getnewaccount '["b"]' | jq -r '.account_uuid')
UA_B=$(zallet_b z_getaddressforaccount "[\"$ACCOUNT_B\"]" | jq -r '.address')
op_done_b() {
  zallet_b z_getoperationstatus "[[\"$1\"]]" \
    | jq -e 'length == 1 and (.[0].status | IN("queued", "executing") | not)' >/dev/null
}
# The first wallet pays the second, whose block is <height> below the tip (two blocks are mined:
# the new account's birthday block was queued for rescanning); the second wallet then spends the
# note that payment gave it: it pays <amount>, more than any other note it has. Sets SRC (the
# payment), HS (its height) and SPEND. <later> more blocks are mined before the spend (default 0).
pay_then_spend() { # <amount> [<later>]
  local op res
  op=$(zallet z_sendmany "[\"$UA\", [{\"address\": \"$UA_B\", \"amount\": 0.3}], 1, null, \"FullPrivacy\"]" \
    | jq -r '.')
  SRC=$(op_txid "$op" "z_sendmany to the second wallet")
  wait_for "$SRC in the mempool" 60 in_mempool "$SRC"
  mine 1
  HS=$(zebra getblockcount '[]')
  mine $((1 + ${2:-0}))
  TIP=$(zebra getblockcount '[]')
  wait_for "Zallet to sync to $TIP" 300 synced "$TIP"
  wait_for "the second wallet to sync to $TIP" 300 synced_b "$TIP"
  sleep $ZEBRA_RESUBMIT_SETTLE
  op=$(zallet_b z_sendmany "[\"$UA_B\", [{\"address\": \"$UA\", \"amount\": $1}], 1, null, \"FullPrivacy\"]" \
    | jq -r '.')
  wait_for "the second wallet's z_sendmany" 600 op_done_b "$op"
  res=$(zallet_b z_getoperationresult "[[\"$op\"]]")
  jq -e '.[0].status == "success"' <<<"$res" >/dev/null || fail "the second wallet's send failed: $res"
  SPEND=$(jq -r '.[0].result.txid' <<<"$res")
  wait_for "$SPEND in the mempool" 60 in_mempool "$SPEND"
}
# Stops the first wallet, which could resend $SRC, and invalidates $SRC's block. The node drops
# $SPEND from its mempool when it re-verifies it after the fork, and does not put $SRC back.
drop_source() {
  kill "$ZALLET_PID"; wait "$ZALLET_PID" 2>/dev/null || true; ZALLET_PID=
  zebra invalidateblock "[$(zebra getblockhash "[$HS]")]" >/dev/null
  wait_for "$SPEND to leave the mempool" 120 not_in_mempool "$SPEND"
  in_mempool "$SRC" && fail "$SRC is back in the mempool; the check needs it gone"
  return 0
}
le_hex() { awk '{for (i = length($0) - 1; i > 0; i -= 2) printf "%s", substr($0, i, 2)}' <<<"$1"; }
b_column() { # <column> <txid>: the second wallet's stored value
  sqlite3 -readonly "$ZB/wallet.db" \
    "SELECT $1 FROM transactions WHERE lower(hex(txid)) = '$(le_hex "$2")'"
}
marked_failed() { grep -q "Transaction $1 can never be mined" "$WORK/zallet-b.log"; }

# Case 1: the source is an ordinary payment that can be mined again. Upstream behaviour, and what
# a node that re-mines the payment needs: the spend stays pending, then confirms.
pay_then_spend 0.1
DEAD=$SPEND
SPEND_EXPIRY=$(b_column expiry_height "$DEAD")
drop_source
# Three blocks on the new branch ($HS and the block above it were invalidated) are the
# reorganization the second wallet sees; one more block runs its check again at a later tip.
mine 3
TIP=$(zebra getblockcount '[]')
wait_for "the second wallet to sync to $TIP" 300 synced_b "$TIP"
mine 1
TIP=$(zebra getblockcount '[]')
wait_for "the second wallet to sync to $TIP" 300 synced_b "$TIP"
marked_failed "$DEAD" && fail "$DEAD was marked failed although $SRC can still be mined"
[ "$(b_column expiry_height "$DEAD")" = "$SPEND_EXPIRY" ] \
  || fail "$DEAD's expiry height changed from $SPEND_EXPIRY to $(b_column expiry_height "$DEAD")"
[ -z "$(b_column mined_height "$DEAD")" ] || fail "$DEAD is recorded as mined"
echo "$DEAD: still pending at $TIP (expiry height $SPEND_EXPIRY) while $SRC is out of the chain"

step "WR1-3: getrawtransaction returns the wallet's copy of a pending transaction the node dropped"
zebra getrawtransaction "[\"$DEAD\"]" >/dev/null 2>&1 && fail "the node still has $DEAD"
HEX=$(zallet_b getrawtransaction "[\"$DEAD\"]" | jq -r '.')
zallet_b getrawtransaction "[\"$DEAD\", 1]" \
  | jq -e --arg t "$DEAD" --arg hex "$HEX" '.txid == $t and .hex == $hex and (.height == null)' \
  >/dev/null || fail "unexpected getrawtransaction for $DEAD: $(zallet_b getrawtransaction "[\"$DEAD\", 1]")"
echo "getrawtransaction $DEAD: the wallet's copy ($(( ${#HEX} / 2 )) bytes)"

step "WR1-2: the payment is mined again, and then the pending spend"
# The first wallet comes back and hands $SRC to the node again (WR1-1); once it is mined, the
# second wallet's rebroadcast of $DEAD is accepted and mined.
"$ZALLET" --datadir "$ZD" start >> "$WORK/zallet.log" 2>&1 &
ZALLET_PID=$!
wait_for "Zallet RPC" 180 zallet getwalletinfo '[]'
wait_for "Zallet to sync to $TIP" 300 synced "$TIP"
mined() { zebra getrawtransaction "[\"$1\", 1]" | jq -e '.height != null' >/dev/null; }
src_back() { in_mempool "$SRC" || mined "$SRC"; }
# The wallet rebroadcasts on a new tip (it may already have, on seeing the reorganization).
src_back || mine 1
wait_for "the first wallet to rebroadcast $SRC" 120 src_back
in_mempool "$SRC" && mine 1
wait_for "$SRC to be mined again" 60 mined "$SRC"
HSRC=$(zebra getrawtransaction "[\"$SRC\", 1]" | jq '.height')
wait_for "the second wallet to rebroadcast $DEAD" 120 in_mempool "$DEAD"
mine 1
TIP=$(zebra getblockcount '[]')
zebra getrawtransaction "[\"$DEAD\", 1]" | jq -e --argjson h "$TIP" '.height == $h' >/dev/null \
  || fail "$DEAD was not mined at $TIP"
wait_for "the second wallet to sync to $TIP" 300 synced_b "$TIP"
[ "$(b_column mined_height "$DEAD")" = "$TIP" ] || fail "the second wallet did not record $DEAD mined"
marked_failed "$DEAD" && fail "$DEAD was marked failed"
wait_for "Zallet to sync to $TIP" 300 synced "$TIP"
echo "$SRC: mined again at $HSRC; $DEAD: mined at $TIP"

# Case 2: the source is gone and expires without being mined again: the spend can never be mined,
# and is marked failed once the chain is the reorganization safety margin (WR1-15) above the
# source's expiry height. The spend is made that many blocks (and two more) after the payment, so
# that it has not expired itself by then.
DEAD_SOURCE_MARGIN=10
step "WR1-2: a spend whose input's source left the chain and expired is marked failed"
# The second wallet's other note, the change of the first spend, is below 0.2.
pay_then_spend 0.25 $((DEAD_SOURCE_MARGIN + 2))
SRC_EXPIRY=$(b_column expiry_height "$SRC")
SPEND_EXPIRY=$(b_column expiry_height "$SPEND")
DEAD_AT=$((SRC_EXPIRY + DEAD_SOURCE_MARGIN))
[ "$DEAD_AT" -lt "$SPEND_EXPIRY" ] \
  || fail "$SRC expires at $SRC_EXPIRY, too close to $SPEND's expiry height $SPEND_EXPIRY"
drop_source
# Up to just below that height the spend is pending; at it, it is dead. The new branch is longer
# than the old one, so the second wallet sees the reorganization.
mine $((DEAD_AT - 1 - $(zebra getblockcount '[]')))
wait_for "the second wallet to sync to $((DEAD_AT - 1))" 300 synced_b $((DEAD_AT - 1))
marked_failed "$SPEND" && fail "$SPEND was marked failed before $SRC_EXPIRY + $DEAD_SOURCE_MARGIN"
mine 1
wait_for "the second wallet to mark $SPEND failed" 120 marked_failed "$SPEND"
grep -q "Transaction $SPEND can never be mined: it spends an output of $SRC, which is not in the best chain and expired at height $SRC_EXPIRY" \
  "$WORK/zallet-b.log" || fail "unexpected reason: $(grep "Transaction $SPEND" "$WORK/zallet-b.log")"
# Marked failed = expired at the wallet's tip: its expiry height is at or below the tip.
EXPIRY=$(b_column expiry_height "$SPEND")
B_TIP=$(zallet_b getwalletstatus '[]' | jq '.wallet_tip.height')
[ -n "$EXPIRY" ] && [ "$EXPIRY" -le "$B_TIP" ] \
  || fail "$SPEND is not recorded as expired (expiry $EXPIRY, wallet tip $B_TIP)"
echo "$SPEND: marked failed at $B_TIP, $DEAD_SOURCE_MARGIN blocks after $SRC expired at $SRC_EXPIRY (expiry height now $EXPIRY)"

step "WR1-12: getrawtransaction does not offer the failed transaction for a resend"
OUT=$(curl -sS --max-time 60 -u "$USER:$PASS" -H 'content-type: application/json' \
  --data "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"getrawtransaction\",\"params\":[\"$SPEND\"]}" \
  "http://127.0.0.1:$ZRPC_B/")
jq -e '.result == null and (.error.message | startswith("The wallet holds this transaction, but it can no longer be mined"))' \
  <<<"$OUT" >/dev/null || fail "unexpected getrawtransaction for the failed $SPEND: $OUT"
echo "getrawtransaction $SPEND: $(jq -r .error.message <<<"$OUT")"

# Reached only when every step above ran (see cleanup).
COMPLETED=1
