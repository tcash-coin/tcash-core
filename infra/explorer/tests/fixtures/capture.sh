#!/usr/bin/env bash
# Regenerates regtest.json, the zebrad answers the HTTP tests replay (tests/http.rs).
#
# Usage: capture.sh <zebrad-rpc-port>   (a FRESH TCASH Regtest zebrad, cookie auth off)
#
# Mines: heights 1–2 transparent coinbase to TM, 3–4 PQ3 coinbase to the bare PQ address
# (PQ-F2), 5–6 Ironwood coinbase to UA. Coinbase txids are deterministic; block hashes depend on
# the time (the tests read them from the file). Then records every answer the explorer can ask for, plus some errors.
set -euo pipefail
PORT=$1
TM=TmPmrcSXBh4WZdVUwE28hyuag8LFmA6suLw
PQ=tcpqregtest1qyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjwyay9u
UA=tcuregtest12m8e5za8zwlnj7j6r5mpst7687dkkuqsx0e98ru9k7s57ks20q5lmsyvutar4pz5sdee6rhcacq86qxjxn000p06fxzg25a2rc3esrka
T1=T18bWJVjVbDYBfp9QXsVee7e8tquzuGwvpo
UNKNOWN=00ff00ff00ff00ff00ff00ff00ff00ff00ff00ff00ff00ff00ff00ff00ff00ff

raw() { # <method> <params-json>: the full JSON-RPC reply
  curl -sS --max-time 60 -H 'content-type: application/json' \
    --data "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"$1\",\"params\":$2}" "http://127.0.0.1:$PORT/"
}
[ "$(raw getblockcount '[]' | jq .result)" = 0 ] || { echo "need a fresh Regtest node" >&2; exit 1; }
raw generatetoaddress "[2, \"$TM\"]" >/dev/null
raw generatetoaddress "[2, \"$PQ\"]" >/dev/null
raw generatetoaddress "[2, \"$UA\"]" >/dev/null

calls=()
add() { calls+=("$1|$2"); }
add getblockchaininfo '[]'
add getblockcount '[]'
add getrawmempool '[]'
for h in 0 1 2 3 4 5 6; do
  add getblock "[\"$h\",1]"; add getblock "[\"$h\",2]"
  hash=$(raw getblockhash "[$h]" | jq -r .result)
  add getblock "[\"$hash\",1]"; add getblock "[\"$hash\",2]"
  for txid in $(raw getblock "[\"$h\",1]" | jq -r '.result.tx[]'); do
    add getrawtransaction "[\"$txid\",1]"
    add getblock "[\"$txid\",1]" # not a block: the search falls through to the transaction
  done
done
add getblock '["7",2]'
add getblock "[\"$UNKNOWN\",1]"; add getblock "[\"$UNKNOWN\",2]"
add getrawtransaction "[\"$UNKNOWN\",1]"
for a in $TM $PQ $T1; do add validateaddress "[\"$a\"]"; done
for a in $TM $PQ; do
  for m in getaddressbalance getaddresstxids getaddressutxos; do add $m "[{\"addresses\":[\"$a\"]}]"; done
done

for c in "${calls[@]}"; do
  m=${c%%|*} p=${c#*|}
  raw "$m" "$p" | jq -c --arg m "$m" --argjson p "$p" '{method: $m, params: $p} + ({result, error} | with_entries(select(.value != null)))'
# Drop the Equihash solutions and raw hex, which the explorer doesn't read, to keep the file small.
done | jq -s 'walk(if type == "object" then del(.solution, .hex) else . end)' > "$(dirname "$0")/regtest.json"
echo "wrote $(dirname "$0")/regtest.json"
