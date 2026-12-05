#!/usr/bin/env bash
# End-to-end check of the TCASH block explorer (infra/explorer, PLAN P35) on TCASH Regtest,
# with real release binaries:
#
#   1. a TCASH Regtest zebrad (`cargo build --release -p zebrad` in zebra/), with RPC cookie
#      authentication on, as in production;
#   2. tcash-explorer (`cargo build --release --locked` in infra/explorer/), reading the cookie.
#
# zebrad mines transparent coinbase to a `Tm…` address, PQ3 coinbase to a bare `tcpqregtest1…`
# miner address (CHANGES PQ-F2) and Ironwood coinbase to a unified address. The script then checks
# the explorer's JSON API and HTML pages against zebrad's own RPC answers: the status and value
# pools, a block by height and by hash, the PQ3 coinbase transaction (`vpqout` with algorithm and
# key hash), an Ironwood transaction (action count and value balance only), the `Tm…` and `tcpq…`
# address pages (equal to getaddressbalance/getaddresstxids/getaddressutxos), search redirects,
# refusals of Zcash and other-network addresses, and that no RPC passthrough exists.
#
# Explorer v2 (PLAN P37, CHANGES EXP2-5): the explorer runs with its SQLite index (`--db`). The
# script compares the v2 API with zebrad for every block (hash, size, time, bits, difficulty,
# links, transactions, value pools with deltas, chain supply, NSM), every transaction (outputs,
# PQ3 outputs, Ironwood counts), the stats (tip, pools, supply, reward = getblocksubsidy, hash rate
# = getnetworksolps, halving) and the addresses (= getaddress*). It checks the website stats file
# with the stats Worker's own validator (node), then makes a reorg with `invalidateblock` and new
# blocks, and checks the index followed it (old block gone, every value equal to zebrad again) and
# that the live WebSocket announced it (reorg, then the new blocks), and finally restarts the
# explorer after more blocks and checks it resumed.
#
# The addresses have no known keys (key hash 0x09…, from `tools/tcash-lightclient encode`), so
# the script needs no wallet; zebrad's validateaddress confirms each one first.
#
# Usage: tools/explorer-tcash-regtest-e2e.sh <zebrad> <tcash-explorer>
# Needs: curl, jq, node 22+ (the stats validator and a WebSocket client). E2E_KEEP=1 leaves the processes running on failure. Leaves its work directory
# behind on failure for inspection.
set -euo pipefail

ZEBRAD=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
EXPLORER=$(cd "$(dirname "$2")" && pwd)/$(basename "$2")
WORK=$(mktemp -d "${TMPDIR:-/tmp}/explorer-tcash-e2e.XXXXXX")
echo "work directory: $WORK"

BASE=$((20000 + RANDOM % 12000)) # below Linux's ephemeral range 32768+ (T25)
P2P=$BASE RPC=$((BASE + 1)) WEB=$((BASE + 2))
E=http://127.0.0.1:$WEB

TM=TmPmrcSXBh4WZdVUwE28hyuag8LFmA6suLw
PQ=tcpqregtest1qyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjwyay9u
UA=tcuregtest12m8e5za8zwlnj7j6r5mpst7687dkkuqsx0e98ru9k7s57ks20q5lmsyvutar4pz5sdee6rhcacq86qxjxn000p06fxzg25a2rc3esrka
# The same key hash on other networks, which the explorer must refuse.
ZCASH_TM=tmAY8EgUDr45QEAq4QcE19fGCoqYSfBNXzh
TCASH_T1=T18bWJVjVbDYBfp9QXsVee7e8tquzuGwvpo
PQ_TESTNET=tcpqtest1qyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjpsw6xp
SUBSIDY=208333333

ZEBRAD_PID= EXPLORER_PID= LIVE_PID=
COMPLETED= INTERRUPTED=
cleanup() {
  status=$?
  # Passed only if the run reached its last line (COMPLETED); an early exit with status 0 (as
  # after a signal) is a failure.
  [ "$status" -eq 0 ] && [ -z "$COMPLETED" ] && status=1
  if [ $status -ne 0 ] && [ -n "${E2E_KEEP:-}" ]; then
    echo "E2E_KEEP: leaving zebrad ($ZEBRAD_PID, RPC $RPC) and the explorer ($EXPLORER_PID, $E) running"
    exit "$status"
  fi
  [ -n "$LIVE_PID" ] && kill "$LIVE_PID" 2>/dev/null || true
  [ -n "$EXPLORER_PID" ] && kill "$EXPLORER_PID" 2>/dev/null || true
  [ -n "$ZEBRAD_PID" ] && kill "$ZEBRAD_PID" 2>/dev/null || true
  wait 2>/dev/null || true
  if [ $status -eq 0 ]; then rm -rf "$WORK"; echo "PASS"; else
    echo "${INTERRUPTED:+INTERRUPTED ($INTERRUPTED): }FAIL (exit $status); logs in $WORK"; tail -n 20 "$WORK"/explorer.log 2>/dev/null || true; fi
  exit "$status"
}
trap cleanup EXIT
trap 'INTERRUPTED=SIGINT; exit 130' INT
trap 'INTERRUPTED=SIGTERM; exit 143' TERM

fail() { echo "FAIL: $*" >&2; exit 1; }
step() { echo; echo "== $*"; }

zebra() { # <method> <params-json>: prints .result, fails on an RPC error
  local out cookie
  cookie=$(cat "$WORK/cookie/.cookie") && [ -n "$cookie" ] || return 1
  out=$(curl -sS --max-time "${RPC_TIMEOUT:-600}" -u "$cookie" -H 'content-type: application/json' \
    --data "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"$1\",\"params\":$2}" "http://127.0.0.1:$RPC/") || return 1
  [ -n "$out" ] || return 1
  if [ "$(jq -r '.error // empty | tostring' <<<"$out")" != "" ]; then
    echo "RPC $1 $2 failed: $out" >&2; return 1; fi
  jq -c '.result' <<<"$out"
}
api() { curl -sS --max-time 60 "$E/api/v1/$1"; }
page() { curl -sS --max-time 60 "$E$1"; }
code() { curl -sS --max-time 60 -o /dev/null -w '%{http_code}' "$@"; }
wait_for() { # <description> <seconds> <command...>
  local what=$1 secs=$2; shift 2
  for _ in $(seq "$secs"); do if "$@" >/dev/null 2>&1; then return 0; fi; sleep 1; done
  fail "timed out waiting for $what"
}
expect() { # <description> <jq filter> <json>
  jq -e "$2" <<<"$3" >/dev/null || fail "$1: $3"
}
contains() { # <description> <text> <html>
  grep -qF -- "$2" <<<"$3" || fail "$1: page lacks '$2'"
}

# ------------------------------------------------------------------------------------------------
step "start a TCASH Regtest zebrad (cookie auth on)"
mkdir -p "$WORK/cookie"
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
enable_cookie_auth = true
cookie_dir = "$WORK/cookie"

[mempool]
debug_enable_at_height = 0
EOF
"$ZEBRAD" -c "$WORK/zebrad.toml" start > "$WORK/zebrad.log" 2>&1 &
ZEBRAD_PID=$!
RPC_TIMEOUT=5 wait_for "zebrad RPC" 120 zebra getblockcount '[]'
for a in "$TM" "$PQ"; do
  zebra validateaddress "[\"$a\"]" | jq -e '.isvalid' >/dev/null || fail "zebrad rejects $a"
done

step "mine: 2 transparent, 2 PQ3 (bare tcpq miner address), 2 Ironwood, then 1 transparent"
zebra generatetoaddress "[2, \"$TM\"]" >/dev/null
zebra generatetoaddress "[2, \"$PQ\"]" >/dev/null
zebra generatetoaddress "[2, \"$UA\"]" >/dev/null
zebra generatetoaddress "[1, \"$TM\"]" >/dev/null
TIP=$(zebra getblockcount '[]')
[ "$TIP" = 7 ] || fail "tip is $TIP, expected 7"
PQ_BLOCK=$(zebra getblock '["3", 2]')
expect "block 3 pays PQ3 coinbase" '.tx[0] | (.vpqout | length) == 1 and (.vout | length) == 0' "$PQ_BLOCK"
PQ_TX=$(jq -r '.tx[0].txid' <<<"$PQ_BLOCK")
IW_TX=$(zebra getblock '["5", 1]' | jq -r '.tx[0]')
BLOCK_1=$(zebra getblock '["1", 1]' | jq -r '.hash')

step "start the explorer (cookie file auth)"
start_explorer() {
  "$EXPLORER" --listen "127.0.0.1:$WEB" --rpc-url "http://127.0.0.1:$RPC" \
    --rpc-cookie-file "$WORK/cookie/.cookie" --db "$WORK/index.sqlite" \
    --index-poll-ms 200 --mempool-poll-ms 500 >> "$WORK/explorer.log" 2>&1 &
  EXPLORER_PID=$!
}
start_explorer
wait_for "the explorer" 60 curl -sf "$E/api/v1/status"

step "status and value pools equal zebrad's"
STATUS=$(api status)
INFO=$(zebra getblockchaininfo '[]')
jq -e --argjson tip "$TIP" --argjson info "$INFO" '
  .network == "Regtest" and .chain == "tcashregtest" and .tip_height == $tip
  and .tip_hash == $info.bestblockhash and (.latest_blocks | length) == 8
  and ([.pools[] | {(.id): .value_zat}] | add)
      == ([$info.valuePools[] | select(.id != "lockbox") | {(.id): .chainValueZat}] | add)
  and ([.pools[] | select(.id == "sapling" or .id == "sprout") | .status] | unique) == ["unsupported"]
  and (.pools[] | select(.id == "ironwood") | .value_zat) == 2 * 208333333' <<<"$STATUS" >/dev/null \
  || fail "status disagrees with zebrad: $STATUS vs $(jq -c '.valuePools' <<<"$INFO")"
HOME_PAGE=$(page /)
for text in "TCASH Regtest" "Ironwood (shielded)" "unsupported on TCASH" "4.16666666 TCSH"; do
  contains "home page" "$text" "$HOME_PAGE"
done
echo "status OK: tip $TIP, pools $(jq -c '[.pools[] | "\(.id)=\(.value_zat)"]' <<<"$STATUS")"

step "block by height and by hash"
B_HEIGHT=$(api block/1)
B_HASH=$(api "block/$BLOCK_1")
[ "$B_HEIGHT" = "$B_HASH" ] || fail "block 1 by height and by hash differ"
jq -e --arg h "$BLOCK_1" --argjson tip "$TIP" '
  .hash == $h and .height == 1 and .confirmations == $tip
  and .transactions[0].coinbase and .transactions[0].public_output_zat == 208333333' <<<"$B_HEIGHT" >/dev/null \
  || fail "block 1: $B_HEIGHT"
contains "block page" "Block 1" "$(page /block/1)"
[ "$(code "$E/block/99")" = 404 ] || fail "a block above the tip is not a 404"

step "PQ3 coinbase transaction"
TX=$(api "tx/$PQ_TX")
jq -e --arg a "$PQ" --argjson z "$(jq -c '.tx[0].vpqout[0]' <<<"$PQ_BLOCK")" '
  .height == 3 and .coinbase and (.outputs | length) == 0
  and .pq_outputs == [{index: $z.n, alg: $z.alg, alg_name: "SLH-DSA-SHA2-128s", key_hash: $z.keyHash,
                       address: $a, value_zat: $z.valueZat}]' <<<"$TX" >/dev/null || fail "PQ3 tx: $TX"
TX_PAGE=$(page "/tx/$PQ_TX")
for text in "PQ3 outputs (1)" "SLH-DSA-SHA2-128s" "$PQ" "2.08333333 TCSH"; do contains "PQ3 tx page" "$text" "$TX_PAGE"; done
echo "PQ3 tx OK: $PQ_TX"

step "Ironwood transaction: action count and value balance only"
TX=$(api "tx/$IW_TX")
expect "Ironwood tx" '.ironwood == {actions: 1, value_balance_zat: -208333333} and (.outputs | length) == 0' "$TX"
TX_PAGE=$(page "/tx/$IW_TX")
contains "Ironwood tx page" "2.08333333 TCSH entering the pool" "$TX_PAGE"
! grep -qE 'encCiphertext|cmx|nullifier' <<<"$TX_PAGE" || fail "the Ironwood tx page shows note data"

step "address pages equal zebrad's getaddress* answers"
for a in "$TM" "$PQ"; do
  A=$(api "address/$a")
  BAL=$(zebra getaddressbalance "[{\"addresses\":[\"$a\"]}]")
  TXIDS=$(zebra getaddresstxids "[{\"addresses\":[\"$a\"]}]")
  UTXOS=$(zebra getaddressutxos "[{\"addresses\":[\"$a\"]}]")
  jq -e --argjson bal "$BAL" --argjson txids "$TXIDS" --argjson utxos "$UTXOS" '
    .balance_zat == $bal.balance and .received_zat == $bal.received
    and .txids == ($txids | reverse) and .transaction_count == ($txids | length)
    and .utxo_count == ($utxos | length)
    and ([.utxos[] | {txid, index, value_zat}] | sort) == ([$utxos[] | {txid, index: .outputIndex, value_zat: .satoshis}] | sort)' \
    <<<"$A" >/dev/null || fail "address $a: $A vs $BAL $TXIDS $UTXOS"
  echo "address OK: $a ($(jq -c '{kind, balance_zat, transaction_count}' <<<"$A"))"
done
expect "tcpq address kind" '.kind == "pq3" and .balance_zat == 2 * 208333333' "$(api "address/$PQ")"
expect "Tm address kind" '.kind == "transparent" and .balance_zat == 3 * 208333333' "$(api "address/$TM")"
contains "tcpq page" "PQ3 address" "$(page "/address/$PQ")"

step "search"
for pair in "3=/block/3" "$BLOCK_1=/block/$BLOCK_1" "$PQ_TX=/tx/$PQ_TX" "$TM=/address/$TM" "$PQ=/address/$PQ"; do
  q=${pair%%=*} to=${pair#*=}
  got=$(curl -sS -o /dev/null -w '%{http_code} %{redirect_url}' "$E/search?q=$q")
  [ "$got" = "303 $E$to" ] || fail "search $q: $got"
done

step "refusals: Zcash and other-network addresses, unified addresses, no passthrough"
for a in "$ZCASH_TM" "$TCASH_T1" "$PQ_TESTNET" "$UA"; do
  [ "$(code "$E/api/v1/address/$a")" = 400 ] || fail "$a was not refused"
  [ "$(code "$E/search?q=$a")" = 400 ] || fail "search for $a was not refused"
done
for path in /api/v1/rpc /rpc "/api/v1/getblockchaininfo"; do
  [ "$(code "$E$path")" = 404 ] || fail "$path exists"
done
[ "$(code -X POST --data '{"method":"stop"}' "$E/")" = 405 ] || fail "POST is accepted"
kill -0 "$ZEBRAD_PID" || fail "zebrad stopped"

# ------------------------------------------------------------------------------------------------
# Explorer v2: the SQLite index and the API against zebrad.
REPO=$(cd "$(dirname "$0")/.." && pwd)
api2() { curl -sS --max-time 60 "$E/api/v2/$1"; }
synced() { curl -sf --max-time 5 "$E/api/v2/health" | jq -e --argjson h "$1" '.status == "ok" and .index_height == $h' >/dev/null; }
wait_synced() { wait_for "the index at height $1" 120 synced "$1"; }

check_v2() { # every block, transaction, the stats and the addresses equal zebrad's
  local tip info stats subsidy solps h b v txid t r
  tip=$(zebra getblockcount '[]')
  wait_synced "$tip"
  info=$(zebra getblockchaininfo '[]')
  stats=$(api2 stats)
  subsidy=$(zebra getblocksubsidy "[$((tip + 1))]")
  solps=$(zebra getnetworksolps '[]')
  jq -e --argjson info "$info" --argjson subsidy "$subsidy" --argjson solps "$solps" '
    .tip.height == $info.blocks and .tip.hash == $info.bestblockhash and .index.synced
    and .supply.circulating_zat == $info.chainSupply.chainValueZat
    and .nsm.value_zat == $info.nsmValueBalance.chainValueZat
    and ([.pools[] | {(.id): .value_zat}] | add)
        == ([$info.valuePools[] | select(.id != "lockbox") | {(.id): .chainValueZat}] | add)
    and .reward.current_zat == ($subsidy.miner * 100000000 | round)
    and .hashrate_sols == $solps and .difficulty == $info.difficulty
    and .halving.next_height == 5039995 and .halving.blocks_remaining == 5039995 - $info.blocks
    and .supply.max_tcsh == "21000000.00000000"' <<<"$stats" >/dev/null \
    || fail "v2 stats disagree with zebrad: $stats vs $info, subsidy $subsidy, solps $solps"
  for h in $(seq 0 "$tip"); do
    b=$(zebra getblock "[\"$h\", 2]")
    v=$(api2 "block/$h")
    jq -e --argjson b "$b" --argjson tip "$tip" '
      .hash == $b.hash and .height == $b.height and .size == $b.size and .time == $b.time
      and .bits == $b.bits and .difficulty == $b.difficulty and .merkle_root == $b.merkleroot
      and .version == $b.version and .confirmations == $tip - $b.height + 1
      and .previous_block_hash == $b.previousblockhash and .next_block_hash == $b.nextblockhash
      and .tx_count == ($b.tx | length) and [.transactions[].txid] == [$b.tx[].txid]
      and .supply_zat == $b.chainSupply.chainValueZat and .nsm_zat == $b.nsmValueBalance.chainValueZat
      and .pools == [$b.valuePools[] | {id, value_zat: .chainValueZat, delta_zat: .valueDeltaZat}]
      and .ironwood_actions == ([$b.tx[] | .ironwood.actions // [] | length] | add)
      and .pq3_tx_count == ([$b.tx[] | select(((.vpqin // []) + (.vpqout // [])) | length > 0)] | length)' \
      <<<"$v" >/dev/null || fail "v2 block $h disagrees with zebrad: $v"
    for txid in $(jq -r '.tx[].txid' <<<"$b"); do
      t=$(zebra getrawtransaction "[\"$txid\", 1]")
      r=$(api2 "tx/$txid")
      jq -e --argjson t "$t" --argjson h "$h" '
        .status == "mined" and .height == $h and .size == $t.size
        and ([.outputs[] | del(.spent_by)]
             == [$t.vout[] | {index: .n, type: .scriptPubKey.type, address: (.scriptPubKey.addresses // [null])[0], value_zat: .valueZat}])
        and ([.pq3_outputs[] | {index, alg, key_hash, address, value_zat}]
             == [($t.vpqout // [])[] | {index: .n, alg, key_hash: .keyHash, address, value_zat: .valueZat}])
        and .ironwood.actions == ($t.ironwood.actions // 0 | if type == "array" then length else . end)
        and .ironwood.value_balance_zat == ($t.ironwood.valueBalanceZat // 0)' <<<"$r" >/dev/null \
        || fail "v2 tx $txid disagrees with zebrad: $r vs $t"
    done
  done
  local a bal txids utxos summary history
  for a in "$@"; do
    bal=$(zebra getaddressbalance "[{\"addresses\":[\"$a\"]}]")
    txids=$(zebra getaddresstxids "[{\"addresses\":[\"$a\"]}]")
    utxos=$(zebra getaddressutxos "[{\"addresses\":[\"$a\"]}]")
    summary=$(api2 "address/$a")
    history=$(api2 "address/$a/transactions?limit=100")
    jq -e --argjson bal "$bal" --argjson txids "$txids" --argjson utxos "$utxos" --argjson hist "$history" '
      .balance_zat == $bal.balance and .received_zat == $bal.received
      and .tx_count == ($txids | length) and .utxo_count == ($utxos | length)
      and [$hist.transactions[].txid] == ($txids | reverse)
      and ($hist.transactions[0].balance_zat // 0) == $bal.balance' <<<"$summary" >/dev/null \
      || fail "v2 address $a disagrees with zebrad: $summary $history vs $bal $txids"
    [ "$(api2 "address/$a/utxos?limit=100" | jq -c '[.utxos[] | {txid, index, value_zat}] | sort')" \
      = "$(jq -c '[.[] | {txid, index: .outputIndex, value_zat: .satoshis}] | sort' <<<"$utxos")" ] \
      || fail "v2 UTXOs of $a disagree with zebrad"
  done
  echo "v2 OK at height $tip: $(jq -c '{supply: .supply.circulating_tcsh, pq3: .pq3.value_tcsh, hashrate_sols}' <<<"$stats")"
}

step "v2: the index equals zebrad"
check_v2 "$TM" "$PQ"
PQ_V2=$(api2 "tx/$PQ_TX")
jq -e '.pq3_outputs[0].alg_name == "SLH-DSA-SHA2-128s" and .coinbase and .has_pq3' <<<"$PQ_V2" >/dev/null || fail "v2 PQ3 tx: $PQ_V2"
jq -e '.ironwood == {actions: 1, value_balance_zat: -208333333} and (.outputs | length) == 0' <<<"$(api2 "tx/$IW_TX")" >/dev/null \
  || fail "v2 Ironwood tx"
B3=$(api2 block/3)
jq -e --arg pq "$PQ" '.coinbase_to == "pq3" and .miner_address == $pq' <<<"$B3" >/dev/null || fail "v2 block 3: $B3"
# EXP2-7: the index started behind zebrad, so only the block it indexed at zebrad's tip was seen live:
# it has a first-seen time (the stats' tip.seen), the blocks before it have none; header times stay.
TIP_H=$(zebra getblockcount '[]')
TIP_V2=$(api2 "block/$TIP_H")
jq -e --argjson seen "$(api2 stats | jq .tip.seen)" '(.first_seen | type) == "number" and .first_seen >= .time
  and .first_seen == $seen' <<<"$TIP_V2" >/dev/null || fail "v2 tip has no first_seen: $TIP_V2"
jq -e '.first_seen == null and (.time | type) == "number"' <<<"$(api2 block/0)" >/dev/null \
  || fail "v2 block 0 has a first_seen although it was indexed while catching up"
[ "$(api2 "search?q=$PQ_TX" | jq -r .type)" = transaction ] || fail "v2 search for a txid"
[ "$(code "$E/api/v2/address/$ZCASH_TM")" = 400 ] || fail "v2 accepts a Zcash address"
[ "$(code -X OPTIONS "$E/api/v2/stats")" = 204 ] || fail "no CORS preflight"
curl -sSI "$E/api/v2/stats" | grep -qi '^access-control-allow-origin: \*' || fail "no CORS header"
for series in $(api2 charts | jq -r '.series[].id'); do
  [ "$(code "$E/api/v2/charts/$series?range=all")" = 200 ] || fail "chart $series"
done
[ "$(api2 'charts/supply?range=all' | jq '.points[-1][1]')" = "$(zebra getblockchaininfo '[]' | jq .chainSupply.chainValueZat)" ] \
  || fail "the supply chart doesn't end at zebrad's supply"

step "v2: the website stats pass the stats Worker's validator"
api2 website/stats.json > "$WORK/website-stats.json"
node --input-type=module -e "
  import { readFileSync } from 'node:fs';
  import { validateStats } from '$REPO/infra/stats/worker/src/validate.js';
  const reason = validateStats(JSON.parse(readFileSync('$WORK/website-stats.json', 'utf8')), 'regtest');
  if (reason) { console.error(reason); process.exit(1); }
" || fail "website stats invalid: $(cat "$WORK/website-stats.json")"

step "v2: a reorg (invalidateblock 6, then 3 new PQ3 blocks) reaches the index and the live feed"
OLD_6=$(zebra getblockhash '[6]' | jq -r .)
OLD_7=$(zebra getblockhash '[7]' | jq -r .)
cat > "$WORK/live.mjs" <<'LIVE'
// Prints every live message as a JSON line; exits 0 after a reorg and then the block at height
// argv[3], or 1 after 60 s.
const [url, target] = [process.argv[2], Number(process.argv[3])];
const ws = new WebSocket(url);
let reorged = false;
const timer = setTimeout(() => { console.error('timed out'); process.exit(1); }, 60000);
ws.onmessage = (event) => {
  const m = JSON.parse(event.data);
  console.log(JSON.stringify(m));
  if (m.type === 'reorg') reorged = true;
  if (reorged && m.type === 'block' && m.block.height === target) { clearTimeout(timer); ws.close(); process.exit(0); }
};
ws.onerror = (e) => { console.error('socket error', e.message); process.exit(1); };
LIVE
node "$WORK/live.mjs" "ws://127.0.0.1:$WEB/api/v2/live" 8 > "$WORK/live.jsonl" 2> "$WORK/live.err" &
LIVE_PID=$!
wait_for "the live feed's hello" 30 grep -q '"type":"hello"' "$WORK/live.jsonl"
zebra invalidateblock "[\"$OLD_6\"]" >/dev/null
[ "$(zebra getblockcount '[]')" = 5 ] || fail "invalidateblock didn't roll zebrad back to 5"
zebra generatetoaddress "[3, \"$PQ\"]" >/dev/null
[ "$(zebra getblockcount '[]')" = 8 ] || fail "zebrad didn't mine the new chain"
[ "$(zebra getblockhash '[6]' | jq -r .)" != "$OLD_6" ] || fail "block 6 didn't change"
wait "$LIVE_PID" || fail "the live feed didn't announce the reorg: $(cat "$WORK/live.jsonl" "$WORK/live.err")"
jq -s -e --arg h6 "$OLD_6" --arg h7 "$OLD_7" '
  (map(.type) | index("reorg")) as $r
  | .[$r].fork_height == 5 and .[$r].removed == [{height: 7, hash: $h7}, {height: 6, hash: $h6}]
  and ([.[$r + 1:][] | select(.type == "block") | .block.height] == [6, 7, 8])' "$WORK/live.jsonl" >/dev/null \
  || fail "live messages: $(cat "$WORK/live.jsonl")"
echo "live feed OK: $(jq -s -c 'map(.type)' "$WORK/live.jsonl")"
check_v2 "$TM" "$PQ"
[ "$(code "$E/api/v2/block/$OLD_6")" = 404 ] || fail "the reorged-away block 6 is still served"
[ "$(api2 block/6 | jq -r .coinbase_to)" = pq3 ] || fail "block 6 isn't the new chain's"

step "v2: restart the explorer after 2 more blocks; the index resumes"
kill "$EXPLORER_PID"; wait "$EXPLORER_PID" 2>/dev/null || true
zebra generatetoaddress "[2, \"$TM\"]" >/dev/null
start_explorer
wait_for "the explorer" 60 curl -sf "$E/api/v1/status"
check_v2 "$TM" "$PQ"
grep -q "reorg: rolled the index back" "$WORK/explorer.log" || fail "the explorer log doesn't show the reorg"
kill -0 "$ZEBRAD_PID" || fail "zebrad stopped"

# Reached only when every step above ran (see cleanup).
COMPLETED=1
