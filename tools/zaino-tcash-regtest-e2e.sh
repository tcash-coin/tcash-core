#!/usr/bin/env bash
# End-to-end check of Zaino on TCASH Regtest (PLAN-PHASE4 §4, "Regtest, Zaino"; ZN2–ZN4), driving
# real release binaries:
#
#   1. a TCASH Regtest zebrad release build (default features; the indexer gRPC is included since
#      Z14, and Zaino's Direct backend follows the tip over it),
#   2. the TCASH indexer (Zaino's `zainod`, shipped as `tcash-indexer`, PLAN P27), run once with
#      each backend (`fetch`: JSON-RPC only; `state`: zebrad's RocksDB read
#      directly plus the indexer gRPC), and
#   3. tools/tcash-lightclient, a light client built on this repository's librustzcash
#      (`zcash_client_backend` gRPC client and sync, `zcash_client_sqlite` wallet), as the mobile
#      SDKs are.
#
# zebrad mines Ironwood coinbase to the light client's Ironwood-only unified address. For each
# backend the script checks that zainod accepts the TCASH node (ZN2), that `GetLightdInfo` serves
# TCASH values (ZN3), that every compact block carries the coinbase notes as Ironwood actions and
# no Sapling output or Orchard action, that `GetTreeState` equals zebrad's `z_gettreestate`, that
# Zaino follows new blocks, and that the light client syncs from genesis and finds every Ironwood
# coinbase note (one 2.08333333 TCSH subsidy per block, D2). It also checks (ZN4, ZN5) that
# Zaino indexes past blocks with PQ3 coinbase outputs and leaves PQ3 data out of compact blocks,
# `poolTypes` filtering, transparent receipts (`GetTaddressBalance`, `GetAddressUtxos`) against
# zebrad's, the refusal of Zcash addresses, PQ3 receipts from Zaino's PQ3 index (ZN7) against the
# `vpqout` of zebrad's blocks (gRPC and JSON-RPC; outputs in Zaino's store and in its recent
# window) and the refusal of another network's PQ3 address, `GetSubtreeRoots(IRONWOOD)` (no
# subtree is complete yet, as zebrad says), and, with the fetch backend, a spend through `SendTransaction`
# that Zaino's mempool shows and a second light client receives.
#
# E2E_KEEP=1 leaves the processes running on failure, for inspection.
#
# Usage: tools/zaino-tcash-regtest-e2e.sh <zebrad> <tcash-indexer> <tcash-lightclient>
#   zebrad:            e.g. zebra/target/release/zebrad (`cargo build --release -p zebrad`)
#   tcash-indexer:     e.g. zaino/target/release/tcash-indexer (`cargo build --release -p zainod`)
#   tcash-lightclient: e.g. tools/tcash-lightclient/target/release/tcash-lightclient
# Needs: curl, jq. Leaves its work directory behind on failure for inspection.
set -euo pipefail

ZEBRAD=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
ZAINOD=$(cd "$(dirname "$2")" && pwd)/$(basename "$2")
LC=$(cd "$(dirname "$3")" && pwd)/$(basename "$3")
WORK=$(mktemp -d "${TMPDIR:-/tmp}/zaino-tcash-e2e.XXXXXX")
echo "work directory: $WORK"

# Ports: a random base, so parallel runs and other services don't collide.
# Below Linux's ephemeral port range (32768-60999) and macOS's (49152-65535), so no port is in use
# by an outgoing connection (T15).
BASE=$((20000 + RANDOM % 12000))
P2P=$BASE RPC=$((BASE + 1)) IDX=$((BASE + 2)) GRPC=$((BASE + 3)) ZJSON=$((BASE + 4))
SERVER=http://127.0.0.1:$GRPC
[[ $("$ZAINOD" --version) == "tcash-indexer "* ]] \
  || { echo "not a tcash-indexer binary: $("$ZAINOD" --version)" >&2; exit 1; }

ZEBRAD_PID= ZAINOD_PID=
COMPLETED= INTERRUPTED=
cleanup() {
  status=$?
  # Passed only if the run reached its last line (COMPLETED); an early exit with status 0 (as
  # after a signal) is a failure.
  [ "$status" -eq 0 ] && [ -z "$COMPLETED" ] && status=1
  if [ $status -ne 0 ] && [ -n "${E2E_KEEP:-}" ]; then
    echo "E2E_KEEP: leaving zebrad ($ZEBRAD_PID, RPC $RPC) and zainod ($ZAINOD_PID, gRPC $GRPC) running"
    exit "$status"
  fi
  [ -n "$ZAINOD_PID" ] && kill "$ZAINOD_PID" 2>/dev/null || true
  [ -n "$ZEBRAD_PID" ] && kill "$ZEBRAD_PID" 2>/dev/null || true
  wait 2>/dev/null || true
  if [ $status -eq 0 ]; then rm -rf "$WORK"; echo "PASS"; else
    echo "${INTERRUPTED:+INTERRUPTED ($INTERRUPTED): }FAIL (exit $status); logs in $WORK"; tail -n 30 "$WORK"/zainod-*.log 2>/dev/null || true; fi
  exit "$status"
}
trap cleanup EXIT
trap 'INTERRUPTED=SIGINT; exit 130' INT
trap 'INTERRUPTED=SIGTERM; exit 143' TERM

fail() { echo "FAIL: $*" >&2; exit 1; }
step() { echo; echo "== $*"; }

# `zebra <method> <params-json>` (zebrad) and `zaino_rpc <method> <params-json>` (Zaino's own
# JSON-RPC server) print `.result`, and fail on an RPC error.
rpc() { # <port> <method> <params>
  local out
  out=$(curl -sS --max-time 600 -u x:x -H 'content-type: application/json' \
    --data "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"$2\",\"params\":$3}" \
    "http://127.0.0.1:$1/") || return 1
  [ -n "$out" ] || return 1
  if [ "$(jq -r '.error // empty | tostring' <<<"$out")" != "" ]; then
    echo "RPC $2 $3 failed: $out" >&2; return 1; fi
  jq -c '.result' <<<"$out"
}
zebra() { rpc "$RPC" "$@"; }
zaino_rpc() { rpc "$ZJSON" "$@"; }

wait_for() { # <description> <seconds> <command...>
  local what=$1 secs=$2; shift 2
  for _ in $(seq "$secs"); do if "$@" >/dev/null 2>&1; then return 0; fi; sleep 1; done
  fail "timed out waiting for $what"
}

# A fixed test seed: the light client's account 0 receives the coinbase.
SEED=$(printf '7e%.0s' $(seq 32))
SUBSIDY=208333333
# The only upgrade a TCASH zebrad reports (PLAN P11, PLAN-PQ3-SPEC §1): TcashPq, active with
# every earlier upgrade from height 1.
BRANCH=63a25770 UPGRADE=TcashPq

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
zebra getblockchaininfo '[]' | jq -e --arg b "$BRANCH" '.chain == "tcashregtest" and (.upgrades | keys == [$b])' \
  >/dev/null || fail "unexpected getblockchaininfo: $(zebra getblockchaininfo '[]')"

MINER=$("$LC" address --network regtest --seed "$SEED" | jq -r '.address')
[[ $MINER == tcuregtest1* ]] || fail "not a TCASH Regtest unified address: $MINER"
echo "light client address (Ironwood only): $MINER"

# Blocks mined so far: Ironwood coinbase to the light client (MINED, at the heights IW_HEIGHTS,
# which also lists blocks whose transactions carry Ironwood actions) and transparent coinbase to
# TADDR (T_BLOCKS, worth T_VALUE: subsidies plus the miner's share of the fees of the
# transactions they mined).
MINED=0 T_BLOCKS=0 T_VALUE=0 IW_HEIGHTS='[]'
tip_plus_one() { echo $(($(zebra getblockcount '[]') + 1)); }
mine() { # <blocks>: Ironwood coinbase to the light client
  local from; from=$(tip_plus_one)
  zebra generatetoaddress "[$1, \"$MINER\"]" >/dev/null
  MINED=$((MINED + $1))
  IW_HEIGHTS=$(jq -c --argjson h "$(seq "$from" $((from + $1 - 1)) | jq -s .)" '. + $h' <<<"$IW_HEIGHTS")
}
mine_t() { # <blocks>: transparent coinbase to TADDR
  zebra generatetoaddress "[$1, \"$TADDR\"]" >/dev/null
  T_BLOCKS=$((T_BLOCKS + $1)) T_VALUE=$((T_VALUE + SUBSIDY * $1))
}
mine 10

# Addresses with no known key, by key hash: a TCASH Regtest P2PKH (`Tm…`) address that receives
# transparent coinbase; a PQ3 (`tcpqregtest1…`) address, and a unified address with that PQ3
# receiver (and a Sapling one, which TCASH never pays) that receives PQ3 coinbase; and the Zcash
# Testnet/Regtest address (`tm…`) with the same key hash, which Zaino must refuse (ZN5, Q10 a).
TADDR=$("$LC" encode --kind p2pkh --net tcash-regtest --byte 9 | jq -r '.address')
TCPQ=$("$LC" encode --kind tcpq --net tcash-regtest --byte 9 | jq -r '.address')
ZCASH_TADDR=$("$LC" encode --kind p2pkh --net zcash-test --byte 9 | jq -r '.address')
PQ_UA=$("$LC" encode --kind ua-pq --net tcash-regtest --byte 9 | jq -r '.address')
TCPQ_TESTNET=$("$LC" encode --kind tcpq --net tcash-test --byte 9 | jq -r '.address')
[[ $TADDR == Tm* && $TCPQ == tcpqregtest1* && $ZCASH_TADDR == tm* ]] \
  || fail "unexpected test addresses: $TADDR $TCPQ $ZCASH_TADDR"

step "mine PQ3 coinbase (PLAN-PQ3-SPEC; Zaino must index past it), then transparent coinbase"
PQ_FROM=$(tip_plus_one)
zebra generatetoaddress "[2, \"$PQ_UA\"]" >/dev/null
PQ_TO=$((PQ_FROM + 1))
zebra getblock "[\"$PQ_FROM\", 2]" | jq -e '.tx[0] | (.vpqout | length) >= 1 and (.vout | length) == 0' \
  >/dev/null || fail "block $PQ_FROM does not pay PQ3 coinbase: $(zebra getblock "[\"$PQ_FROM\", 2]")"
# zebrad's view of the PQ3 address (ZN7): every `vpqout` paying it in the blocks mined to PQ_UA
# (PQ_HEIGHTS), as {outputs: [{txid, index, value_zat, height}], total}.
PQ_HEIGHTS="$(seq "$PQ_FROM" "$PQ_TO")"
refresh_pq_zebra() {
  PQ_ZEBRA=$(for h in $PQ_HEIGHTS; do zebra getblock "[\"$h\", 2]"; done | jq -s --arg a "$TCPQ" '
    [.[] | .height as $h | .tx[] | .txid as $t | (.vpqout // [])[] | select(.address == $a)
      | {txid: $t, index: .n, value_zat: .valueZat, height: $h}]
    | {outputs: ., total: (map(.value_zat) | add)}')
}
mine_pq() { # one PQ3 coinbase block to PQ_UA (no Ironwood action, so IW_HEIGHTS is unchanged)
  local height; height=$(tip_plus_one)
  zebra generatetoaddress "[1, \"$PQ_UA\"]" >/dev/null
  PQ_HEIGHTS="$PQ_HEIGHTS $height"
  refresh_pq_zebra
}
refresh_pq_zebra
jq -e '(.outputs | length) == 2 and .total > 0' <<<"$PQ_ZEBRA" >/dev/null \
  || fail "zebrad shows no PQ3 coinbase output to $TCPQ: $PQ_ZEBRA"
# 100 blocks also mature the light client's coinbase notes (heights 1..10) for the spend below.
mine_t 100

# ------------------------------------------------------------------------------------------------
# Runs every check against a running zainod.
check_zaino() { # <backend>
  local backend=$1 tip info blocks expected zebra_state zaino_state summary
  tip=$(zebra getblockcount '[]')

  info=$("$LC" info --server "$SERVER")
  echo "GetLightdInfo: $info"
  jq -e --argjson tip "$tip" --arg b "$BRANCH" --arg u "$UPGRADE" '
    .chain_name == "tcashregtest" and .network_type == "TcashRegtest" and
    .consensus_branch_id == $b and .upgrade_name == $u and .upgrade_height == 1 and
    .sapling_activation_height == 1 and (.vendor | startswith("TCASH")) and
    .block_height == $tip' <<<"$info" >/dev/null \
    || fail "$backend: unexpected GetLightdInfo (ZN3): $info"

  # Zaino's JSON-RPC renders the TCASH schedule as zebrad does (ZN4).
  zaino_rpc getblockchaininfo '[]' | jq -e --arg b "$BRANCH" --arg u "$UPGRADE" '
    .chain == "tcashregtest" and (.upgrades | keys == [$b]) and .upgrades[$b].name == $u and
    .consensus.chaintip == $b' >/dev/null \
    || fail "$backend: unexpected Zaino getblockchaininfo: $(zaino_rpc getblockchaininfo '[]')"

  # The default request (no pool types) carries shielded data only: Ironwood actions, at the
  # heights that have them, and no Sapling, Orchard or transparent data.
  blocks=$("$LC" blocks --server "$SERVER" --start 1 --end "$tip")
  echo "GetBlockRange 1..$tip: $blocks"
  jq -e --argjson tip "$tip" --argjson h "$IW_HEIGHTS" --argjson mined $MINED '
    .blocks == $tip and .sapling_outputs == 0 and .orchard_actions == 0 and
    .transparent_outputs == 0 and .ironwood_actions >= $mined and .heights_with_ironwood == $h' \
    <<<"$blocks" >/dev/null \
    || fail "$backend: compact blocks do not carry the coinbase notes as Ironwood actions only: $blocks"

  # `poolTypes` filtering (ZN4): transparent only, then Ironwood only. Each transparent coinbase
  # pays one output; PQ3 outputs are never in compact blocks (PLAN-PQ Q4).
  blocks=$("$LC" blocks --server "$SERVER" --start 1 --end "$tip" --pool-type transparent)
  jq -e --argjson t $T_BLOCKS '.transparent_outputs == $t and .ironwood_actions == 0' \
    <<<"$blocks" >/dev/null || fail "$backend: poolTypes [transparent] gave: $blocks"
  blocks=$("$LC" blocks --server "$SERVER" --start 1 --end "$tip" --pool-type ironwood)
  jq -e --argjson h "$IW_HEIGHTS" '.transparent_outputs == 0 and .heights_with_ironwood == $h' \
    <<<"$blocks" >/dev/null || fail "$backend: poolTypes [ironwood] gave: $blocks"
  blocks=$("$LC" blocks --server "$SERVER" --start "$PQ_FROM" --end "$PQ_TO" \
    --pool-type transparent --pool-type ironwood)
  jq -e '.blocks == 2 and .transparent_outputs == 0 and .ironwood_actions == 0' <<<"$blocks" \
    >/dev/null || fail "$backend: the PQ3 coinbase blocks carry unexpected data: $blocks"
  echo "poolTypes filtering and the PQ3 blocks are as expected"

  # Transparent receipts (GetTaddressBalance, GetAddressUtxos) equal zebrad's; a Zcash address
  # with the same key hash is refused with InvalidArgument (ZN5); a PQ3 address is refused.
  local zebra_balance taddr utxos
  zebra_balance=$(zebra getaddressbalance "[{\"addresses\": [\"$TADDR\"]}]" | jq '.balance')
  taddr=$("$LC" taddress --server "$SERVER" --address "$TADDR")
  utxos=$("$LC" utxos --server "$SERVER" --address "$TADDR")
  jq -e -n --argjson z "$zebra_balance" --argjson b "$taddr" --argjson u "$utxos" \
    --argjson v $T_VALUE --argjson n $T_BLOCKS '
    $z == $v and $b.value_zat == $v and $u.count == $n and $u.total == $v' >/dev/null \
    || fail "$backend: transparent receipts differ: zebrad $zebra_balance, Zaino $taddr, $utxos"
  "$LC" taddress --server "$SERVER" --address "$ZCASH_TADDR" \
    | jq -e '.error_code == "InvalidArgument"' >/dev/null \
    || fail "$backend: a Zcash t-address was not refused (ZN5): $("$LC" taddress --server "$SERVER" --address "$ZCASH_TADDR")"
  "$LC" utxos --server "$SERVER" --address "$ZCASH_TADDR" \
    | jq -e '.error_code == "InvalidArgument"' >/dev/null || fail "$backend: Zcash t-address UTXOs not refused"
  echo "transparent receipts equal zebrad's ($taddr); Zcash addresses refused"

  # PQ3 receipts (ZN7, PLAN P28): Zaino's own PQ3 index answers GetTaddressBalance,
  # GetAddressUtxos and the JSON-RPC address calls for the `tcpqregtest1…` address, equal to the
  # PQ3 coinbase outputs zebrad's blocks show (`vpqout`), output for output; another TCASH
  # network's `tcpq` address is refused with InvalidArgument.
  local pq_taddr pq_utxos pq_rpc_balance pq_rpc_utxos pq_rpc_txids
  pq_taddr=$("$LC" taddress --server "$SERVER" --address "$TCPQ")
  pq_utxos=$("$LC" utxos --server "$SERVER" --address "$TCPQ")
  jq -e -n --argjson b "$pq_taddr" --argjson u "$pq_utxos" --argjson z "$PQ_ZEBRA" --arg a "$TCPQ" '
    $b.value_zat == $z.total and $u.count == ($z.outputs | length) and $u.total == $z.total and
    ([$u.utxos[] | {txid, index, value_zat, height}] | sort) == ($z.outputs | sort) and
    all($u.utxos[]; .address == $a and .script == "")' >/dev/null \
    || fail "$backend: PQ3 receipts differ: zebrad $PQ_ZEBRA, Zaino $pq_taddr, $pq_utxos"
  pq_rpc_balance=$(zaino_rpc getaddressbalance "[{\"addresses\": [\"$TCPQ\"]}]")
  pq_rpc_utxos=$(zaino_rpc getaddressutxos "[{\"addresses\": [\"$TCPQ\"]}]")
  pq_rpc_txids=$(zaino_rpc getaddresstxids \
    "[{\"addresses\": [\"$TCPQ\"], \"start\": 1, \"end\": $tip}]")
  jq -e -n --argjson b "$pq_rpc_balance" --argjson u "$pq_rpc_utxos" --argjson t "$pq_rpc_txids" \
    --argjson z "$PQ_ZEBRA" '
    $b.balance == $z.total and $b.received == $z.total and
    ([$u[] | {txid, index: .outputIndex, value_zat: .satoshis, height}] | sort)
      == ($z.outputs | sort) and
    ($t | sort) == ([$z.outputs[].txid] | unique)' >/dev/null \
    || fail "$backend: PQ3 JSON-RPC answers differ: zebrad $PQ_ZEBRA, Zaino $pq_rpc_balance $pq_rpc_utxos $pq_rpc_txids"
  "$LC" taddress --server "$SERVER" --address "$TCPQ_TESTNET" \
    | jq -e '.error_code == "InvalidArgument"' >/dev/null \
    || fail "$backend: a TCASH Testnet PQ3 address was not refused: $("$LC" taddress --server "$SERVER" --address "$TCPQ_TESTNET")"
  echo "PQ3 receipts equal zebrad's vpqout ($pq_taddr, $(jq -c '{count, total}' <<<"$pq_utxos")); another network's tcpq refused"

  # No Ironwood subtree is complete yet (2^16 leaves): Zaino and zebrad agree.
  "$LC" subtrees --server "$SERVER" --protocol ironwood | jq -e '.subtrees == 0' >/dev/null \
    && zebra z_getsubtreesbyindex '["ironwood", 0]' | jq -e '.subtrees | length == 0' >/dev/null \
    || fail "$backend: unexpected Ironwood subtree roots"

  for height in 1 "$tip"; do
    zebra_state=$(zebra z_gettreestate "[\"$height\"]")
    zaino_state=$("$LC" treestate --server "$SERVER" --height "$height")
    jq -e -n --argjson z "$zebra_state" --argjson l "$zaino_state" '
      $l.network == "tcashregtest" and $l.height == $z.height and $l.hash == $z.hash and
      $l.sapling_tree == ($z.sapling.commitments.finalState // "") and
      $l.orchard_tree == ($z.orchard.commitments.finalState // "") and
      $l.ironwood_tree == ($z.ironwood.commitments.finalState // "") and
      $l.ironwood_tree != ""' >/dev/null \
      || fail "$backend: GetTreeState at $height differs from zebrad's z_gettreestate: $zaino_state vs $zebra_state"
  done
  echo "GetTreeState at 1 and $tip equals zebrad's z_gettreestate"

  rm -f "$WORK/wallet-$backend.sqlite"
  summary=$("$LC" sync --server "$SERVER" --network regtest --seed "$SEED" --birthday 1 \
    --wallet "$WORK/wallet-$backend.sqlite")
  echo "light client after sync: $summary"
  jq -e --argjson tip "$tip" --argjson v $((SUBSIDY * MINED - SPENT)) '
    .chain_tip_height == $tip and .fully_scanned_height == $tip and
    .ironwood_total == $v and .orchard_total == 0 and .sapling_total == 0' <<<"$summary" >/dev/null \
    || fail "$backend: the light client's Ironwood balance is not its coinbase less its spends: $summary"

  if [ "$RECEIVED" -gt 0 ]; then
    rm -f "$WORK/wallet2-$backend.sqlite"
    summary=$("$LC" sync --server "$SERVER" --network regtest --seed "$SEED2" --birthday 1 \
      --wallet "$WORK/wallet2-$backend.sqlite")
    jq -e --argjson v $RECEIVED '.ironwood_total == $v' <<<"$summary" >/dev/null \
      || fail "$backend: the second light client did not receive its payment: $summary"
  fi
}

# The second light client, which receives a payment the first one sends through Zaino.
SEED2=$(printf '5d%.0s' $(seq 32))
UA2=$("$LC" address --network regtest --seed "$SEED2" | jq -r '.address')
SPENT=0 RECEIVED=0

# The first light client spends Ironwood through Zaino's SendTransaction (TCASH v6 format, as
# every transaction after TcashPq); Zaino's mempool shows it until it is mined.
spend_through_zaino() { # <backend>
  local backend=$1 sent txid fee amount=100000000
  step "$backend: the light client spends Ironwood through Zaino (SendTransaction, mempool)"
  sent=$("$LC" send --server "$SERVER" --network regtest --seed "$SEED" --birthday 1 \
    --wallet "$WORK/send-$backend.sqlite" --to "$UA2" --amount $amount)
  echo "sent: $sent"
  # ZIP 317 on TCASH (PQ-F1, PLAN P26): 400 zatoshi per logical action, 2 Ironwood actions.
  jq -e '.sent | length == 1 and .[0].fee == 2 * 400 and .[0].ironwood_actions == 2 and
    .[0].version_group_id == "51b5a3a7"' <<<"$sent" >/dev/null \
    || fail "$backend: unexpected transaction (one ZIP 317 Ironwood transfer in TCASH v6 format): $sent"
  txid=$(jq -r '.sent[0].txid' <<<"$sent") fee=$(jq '.sent[0].fee' <<<"$sent")
  zebra getrawmempool '[]' | jq -e --arg t "$txid" 'index($t) != null' >/dev/null \
    || fail "$backend: zebrad's mempool lacks $txid"
  mempool_has() { "$LC" mempool --server "$SERVER" | jq -e --arg t "$txid" 'any(.txs[]; .txid == $t and .ironwood_actions == 2)'; }
  wait_for "Zaino's mempool to show $txid" 60 mempool_has
  local height; height=$(tip_plus_one)
  mine_t 1
  zebra getrawmempool '[]' | jq -e 'length == 0' >/dev/null || fail "$backend: $txid was not mined"
  IW_HEIGHTS=$(jq -c --argjson h "$height" '. + [$h] | sort' <<<"$IW_HEIGHTS")
  # The miner keeps part of the fee (NU7's ZIP 235 burns the rest): read it from the coinbase.
  local coinbase
  coinbase=$(zebra getblock "[\"$height\", 2]" | jq '.tx[0].vout[0].valueZat')
  [ "$coinbase" -gt "$SUBSIDY" ] && [ "$coinbase" -le $((SUBSIDY + fee)) ] \
    || fail "$backend: unexpected coinbase $coinbase for the spend's block"
  SPENT=$((SPENT + amount + fee)) RECEIVED=$((RECEIVED + amount))
  T_VALUE=$((T_VALUE + coinbase - SUBSIDY))
  wait_for "zainod ($backend) to reach the spend's block" 120 zaino_at_tip
}

zaino_at_tip() { # Zaino's own index (GetLatestBlock) has reached the validator's tip
  "$LC" latest --server "$SERVER" | jq -e --argjson tip "$(zebra getblockcount '[]')" '.height == $tip'
}

run_backend() { # <backend: fetch | state>
  local backend=$1
  step "zainod with the $backend backend"
  cat > "$WORK/zainod-$backend.toml" <<EOF
backend = "$backend"
network = "tcashregtest"
zebra_db_path = "$WORK/zebra-state"

[grpc_settings]
listen_address = "127.0.0.1:$GRPC"

[json_server_settings]
json_rpc_listen_address = "127.0.0.1:$ZJSON"

[validator_settings]
validator_jsonrpc_listen_address = "127.0.0.1:$RPC"
validator_grpc_listen_address = "127.0.0.1:$IDX"

[storage.database]
path = "$WORK/zaino-$backend"
EOF
  "$ZAINOD" start --config "$WORK/zainod-$backend.toml" > "$WORK/zainod-$backend.log" 2>&1 &
  ZAINOD_PID=$!
  wait_for "zainod ($backend) to serve the tip" 300 zaino_at_tip
  grep -q "Verified the validator's TCASH schedule" "$WORK/zainod-$backend.log" \
    || fail "$backend: zainod did not verify the TCASH node (ZN2)"
  check_zaino "$backend"

  if [ "$backend" = fetch ]; then
    spend_through_zaino "$backend"
    check_zaino "$backend"
  fi

  step "$backend: Zaino follows new blocks"
  # The PQ3 block stays in Zaino's recent window (not yet in its store), so the PQ3 answers
  # below join the store's index with the window's blocks (ZN7).
  mine 3
  mine_pq
  wait_for "zainod ($backend) to follow the tip" 120 zaino_at_tip
  check_zaino "$backend"

  kill "$ZAINOD_PID"; wait "$ZAINOD_PID" 2>/dev/null || true; ZAINOD_PID=
}

run_backend fetch
run_backend state

# ------------------------------------------------------------------------------------------------
step "a Zaino configured for another network refuses the TCASH Regtest node"
for network in tcashtest Regtest; do
  sed "s/^network = .*/network = \"$network\"/; s#zaino-fetch#zaino-wrong-$network#" \
    "$WORK/zainod-fetch.toml" > "$WORK/zainod-wrong-$network.toml"
  if "$ZAINOD" start --config "$WORK/zainod-wrong-$network.toml" > "$WORK/zainod-wrong-$network.log" 2>&1 &
  then
    pid=$!
    for _ in $(seq 60); do kill -0 "$pid" 2>/dev/null || break; sleep 1; done
    if kill -0 "$pid" 2>/dev/null; then kill "$pid"; fail "zainod ($network) kept running against TCASH Regtest"; fi
  fi
  # A release build refuses a Zcash network before connecting (ZN6).
  grep -Eq "tcashregtest|Tcash chain|TCASH networks only" "$WORK/zainod-wrong-$network.log" \
    || fail "zainod ($network) did not name the network mismatch: $(tail -n 5 "$WORK/zainod-wrong-$network.log")"
  echo "$network: refused"
done

# Reached only when every step above ran (see cleanup).
COMPLETED=1
