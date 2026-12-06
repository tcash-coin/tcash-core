#!/usr/bin/env bash
# End-to-end check of the TCASH pool on TCASH Regtest (CHANGES TB14g, testnet-blocker plan §1.4):
#
#   zebrad (TCASH Regtest)  <-- getblocktemplate / submitblock --  s-nomp + stratum-pool  <-- stratum --  miners
#
# 1. Starts a TCASH Regtest zebrad whose mining.miner_address is a TCASH unified address with an
#    Ironwood (Orchard) receiver, a private Redis, and the pool (coins/tcash/regtest.json:
#    Equihash (200, 9), personalization TcashPoW, payouts off).
# 2. tcash-testminer mines with TcashPoW: every share must be accepted, and the pool must find
#    blocks (Regtest's target is easy) that zebrad accepts: the chain grows by exactly the
#    pool's valid blocks, each new block's coinbase pays the UA's Ironwood receiver, and the pool
#    logs no rejected block.
# 3. tcash-testminer mines with ZcashPoW (a stock Zcash miner): every share must be rejected as an
#    invalid solution, and no block may be added.
# 4. Optional: tcash-nheqminer (Linux x86-64 only) mines for NHEQ_SECONDS (default 60); the pool
#    must record valid shares from it; stale shares ("job not found") are allowed, any other
#    rejection fails, and every pool block must be one zebrad accepted (orphaned siblings are fine).
#
# Note: zebrad doesn't check PoW on Regtest (disable_pow), so zebrad's acceptance shows the pool
# builds blocks zebrad accepts (header, coinbase, transactions, branch ID); the PoW check in this
# test is the pool's own TcashPoW share check. On TCASH Testnet zebrad checks it too
# (docs/tcash/pool.md, "Verify on Linux").
#
# Usage: infra/s-nomp/tcash/e2e-regtest.sh <zebrad> <tcash-testminer> [<nheqminer>]
#   zebrad:          zebra/target/release/zebrad (`cargo build --release -p zebrad`, default features)
#   tcash-testminer: tools/tcash-testminer/target/release/tcash-testminer
#   nheqminer:       e.g. infra/nheqminer-build/nheqminer (docs/tcash/mining.md); NHEQ_ARGS sets its
#                    solver options (default "-t ${NHEQ_THREADS:-2}"; GPU 0: NHEQ_ARGS="-t 0 -cd 0")
# Needs: node (>= 18) with infra/s-nomp/tcash/install.sh already run (docs/tcash/pool.md),
# redis-server, redis-cli, curl, jq. E2E_KEEP=1 leaves the processes running on failure.
set -euo pipefail

abs() { echo "$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"; }
ZEBRAD=$(abs "$1")
MINER=$(abs "$2")
NHEQ=${3:+$(abs "$3")}
SNOMP=$(cd "$(dirname "$0")/.." && pwd)
WORK=$(mktemp -d "${TMPDIR:-/tmp}/tcash-pool-e2e.XXXXXX")
echo "work directory: $WORK"

for tool in node redis-server redis-cli curl jq; do
  command -v "$tool" >/dev/null || { echo "FAIL: $tool not found" >&2; exit 1; }
done
[ -d "$SNOMP/node_modules/stratum-pool" ] && [ -d "$SNOMP/../node-stratum-pool/node_modules" ] \
  && [ -f "$SNOMP/../equihashverify/build/Release/equihashverify.node" ] \
  || { echo "FAIL: run infra/s-nomp/tcash/install.sh first (docs/tcash/pool.md)" >&2; exit 1; }

BASE=$((20000 + RANDOM % 12000)) # below Linux's ephemeral range 32768+ (T25)
P2P=$BASE RPC=$((BASE + 1)) REDIS=$((BASE + 2)) STRATUM=$((BASE + 3)) CLI=$((BASE + 4))

# The BIP 39 test mnemonic "abandon" x23 + "art", account 0 (tcash-keygen restore --network
# regtest): a public test key, Ironwood + transparent receivers. Never use it outside tests.
UA=tcuregtest1zns5zj7wurlja7603dgkc3ak5gpfndpmea0ashx4c34en6n7xpv9z9qxsxtfzrxva6xju6nd54mgqntnkrk5fykpma67tm6yqyd9l75rrp863yu7d5adrm8klnwukm5u8h9v7kh9dpm
TADDR=TmR7C5o1UJjundrSnH2Z2wuy5Yu2xxsrY4W
COIN=tcash_regtest

ZEBRAD_PID= REDIS_PID= POOL_PID=
cleanup() {
  status=$?
  if [ $status -ne 0 ] && [ -n "${E2E_KEEP:-}" ]; then
    echo "E2E_KEEP: leaving zebrad ($ZEBRAD_PID, RPC $RPC), redis ($REDIS_PID, $REDIS), pool ($POOL_PID, stratum $STRATUM)"
    return
  fi
  for pid in $POOL_PID $REDIS_PID $ZEBRAD_PID; do kill "$pid" 2>/dev/null || true; done
  wait 2>/dev/null || true
  if [ $status -eq 0 ]; then rm -rf "$WORK"; echo "PASS"; else
    echo "FAIL (exit $status); logs in $WORK"; tail -n 40 "$WORK/pool.log" 2>/dev/null || true; fi
}
trap cleanup EXIT

fail() { echo "FAIL: $*" >&2; exit 1; }
step() { echo; echo "== $*"; }
wait_for() { # <description> <seconds> <command...>
  local what=$1 secs=$2; shift 2
  for _ in $(seq "$secs"); do if "$@" >/dev/null 2>&1; then return 0; fi; sleep 1; done
  fail "timed out waiting for $what"
}
zebra() { # <method> <params-json>: prints .result
  local out
  out=$(curl -sS --max-time 60 -H 'content-type: application/json' -u "pool:$(cat "$WORK/rpc-password")" \
    --data "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"$1\",\"params\":$2}" "http://127.0.0.1:$RPC/") || return 1
  [ "$(jq -r '.error // empty | tostring' <<<"$out")" = "" ] || { echo "RPC $1 failed: $out" >&2; return 1; }
  jq -c '.result' <<<"$out"
}
# The pool's counters in Redis. The miners run one after another, so each run's shares are the
# change in these counters.
rstat() { local v; v=$(redis-cli -p "$REDIS" hget "$COIN:stats" "$1"); echo "${v:-0}"; }

# ------------------------------------------------------------------------------------------------
step "start a TCASH Regtest zebrad mining to an Ironwood UA"
# RPC with static credentials, as docs/tcash/pool.md recommends (CHANGES POOL-11).
head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n' > "$WORK/rpc-password"
chmod 600 "$WORK/rpc-password"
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
rpc_user = "pool"
rpc_password_file = "$WORK/rpc-password"

[mining]
miner_address = "$UA"
EOF
"$ZEBRAD" -c "$WORK/zebrad.toml" start > "$WORK/zebrad.log" 2>&1 &
ZEBRAD_PID=$!
wait_for "zebrad RPC" 120 zebra getblockcount '[]'
zebra getblockchaininfo '[]' | jq -e '.chain == "tcashregtest" and (.upgrades | length == 1)' >/dev/null \
  || fail "not a TCASH Regtest node: $(zebra getblockchaininfo '[]')"
BRANCH=$(zebra getblockchaininfo '[]' | jq -r '.upgrades | keys[0]')
H0=$(zebra getblockcount '[]')
echo "zebrad at height $H0, branch ID $BRANCH"

step "start Redis and the pool"
redis-server --port "$REDIS" --bind 127.0.0.1 --save '' --appendonly no --dir "$WORK" \
  > "$WORK/redis.log" 2>&1 &
REDIS_PID=$!
wait_for "redis" 30 redis-cli -p "$REDIS" ping

mkdir -p "$WORK/pool_configs"
jq --argjson cli "$CLI" --argjson redis "$REDIS" '
  ._comment = "generated by e2e-regtest.sh" | .cliPort = $cli | .logColors = false
  | .defaultPoolConfigs.redis.port = $redis | .redis.port = $redis
  | .defaultPoolConfigs.blockRefreshInterval = 500
  | .website.enabled = false' "$SNOMP/tcash/config.example.json" > "$WORK/config.json"
jq --arg addr "$TADDR" --arg port "$STRATUM" --argjson rpc "$RPC" --arg pw "$WORK/rpc-password" '
  .coin = "tcash/regtest.json" | .address = $addr
  | .daemons[0].port = $rpc | .daemons[0].passwordFile = $pw | .paymentProcessing.daemon.port = $rpc
  # Diff 0.0002: a share target of ~2^255.3, so most solutions are shares (no vardiff).
  | .ports = {($port): {"diff": 0.0002, "tls": false}}' \
  "$SNOMP/tcash/pool_configs/tcash_testnet.json" > "$WORK/pool_configs/tcash_regtest.json"

(cd "$SNOMP" && SNOMP_CONFIG="$WORK/config.json" SNOMP_POOL_CONFIGS="$WORK/pool_configs" \
  exec node init.js) > "$WORK/pool.log" 2>&1 &
POOL_PID=$!
wait_for "the stratum port" 120 bash -c "exec 3<>/dev/tcp/127.0.0.1/$STRATUM"

# ------------------------------------------------------------------------------------------------
step "TcashPoW miner: every share accepted (except stale ones), blocks found"
# At least 20 shares, and on until 2 of them are blocks (about 1 share in 10 is one).
"$MINER" mine --pool "127.0.0.1:$STRATUM" --user "$TADDR.tcash" --shares 20 --min-blocks 2 --timeout 900 \
  | tee "$WORK/miner-tcash.log" | grep -E "share|summary"
# A share can go stale when a pool block replaces its job between solving and submitting
# (the pool answers "job not found", code 21); every other share must be accepted.
ACCEPTED=$(sed -n 's/^summary .* accepted=\([0-9]*\) .*/\1/p' "$WORK/miner-tcash.log")
STALE=$(grep -c 'share rejected.*\[21,"job not found"' "$WORK/miner-tcash.log" || true)
SHARES=$(sed -n 's/^summary submitted=\([0-9]*\) .*/\1/p' "$WORK/miner-tcash.log")
[ -n "$SHARES" ] && [ "$SHARES" -ge 20 ] || fail "the miner did not finish"
[ $((ACCEPTED + STALE)) -eq "$SHARES" ] || fail "TcashPoW shares rejected for a reason other than staleness"
[ $((STALE * 10)) -le "$SHARES" ] || fail "$STALE of $SHARES shares stale (over 10%)"
echo "accepted $ACCEPTED, stale $STALE"
CANDIDATES=$(sed -n 's/^summary .* blocks=\([0-9]*\)$/\1/p' "$WORK/miner-tcash.log")

sleep 3 # let the pool record the last shares and blocks
VALID_BLOCKS=$(rstat validBlocks)
INVALID_BLOCKS=$(rstat invalidBlocks)
echo "pool: valid shares $(rstat validShares), invalid shares $(rstat invalidShares), valid blocks $VALID_BLOCKS, invalid blocks $INVALID_BLOCKS; miner block candidates $CANDIDATES"
[ "$(rstat validShares)" -eq "$ACCEPTED" ] && [ "$(rstat invalidShares)" -eq "$STALE" ] \
  || fail "pool recorded $(rstat validShares) valid and $(rstat invalidShares) invalid shares, expected $ACCEPTED and $STALE"
[ "$VALID_BLOCKS" -ge 1 ] || fail "the pool found no block"
[ "$INVALID_BLOCKS" -eq 0 ] || fail "zebrad rejected $INVALID_BLOCKS pool block(s)"
grep -q "rejected a supposedly valid block\|was rejected by the daemon" "$WORK/pool.log" \
  && fail "the pool logged a rejected block"
H1=$(zebra getblockcount '[]')
# A candidate can go stale when an earlier block of the same job wins, so the chain grows by the
# pool's accepted blocks, not by the miner's candidates.
[ $((H1 - H0)) -eq "$VALID_BLOCKS" ] || fail "zebrad grew from $H0 to $H1, but the pool reports $VALID_BLOCKS blocks"
grep -c "Block found" "$WORK/pool.log" | grep -qx "$VALID_BLOCKS" || fail "pool log and stats disagree on blocks"
echo "zebrad accepted $VALID_BLOCKS pool block(s): height $H0 -> $H1"

step "each pool block's coinbase: v6, branch ID $BRANCH, pays the UA's Ironwood receiver"
for h in $(seq $((H0 + 1)) "$H1"); do
  block=$(zebra getblock "[\"$h\", 0]" | jq -r .)
  # 140-byte header, fd4005 + 1344-byte solution, then the transaction count (1: the coinbase).
  [ "${block:2974:2}" = "01" ] || fail "block $h: expected only the coinbase"
  cb=${block:2976}
  [ "${cb:0:8}" = "06000080" ] || fail "block $h: coinbase is not a v6 transaction"
  branch=$(echo "${cb:16:8}" | sed 's/../& /g' | awk '{print $4$3$2$1}')
  [ "$branch" = "$BRANCH" ] || fail "block $h: coinbase branch ID $branch, expected $BRANCH"
  txid=$(zebra getblock "[\"$h\", 1]" | jq -r '.tx[0]')
  tx=$(zebra getrawtransaction "[\"$txid\", 1]")
  # Ironwood (TCASH's shielded pool) only: no transparent output and no Orchard action.
  jq -e '(.vout | length) == 0 and (.orchard.actions | length) == 0
    and (.ironwood.actions | length) >= 1 and .ironwood.valueBalanceZat < 0' <<<"$tx" >/dev/null \
    || fail "block $h: coinbase does not pay only Ironwood: $(jq -c '{vout, orchard: (.orchard.actions | length), ironwood: (.ironwood | {actions: (.actions | length), valueBalanceZat})}' <<<"$tx")"
  echo "block $h: coinbase pays $(jq -r '-.ironwood.valueBalance' <<<"$tx") TCSH to Ironwood"
done
echo "all $VALID_BLOCKS coinbases pay Ironwood only"

# ------------------------------------------------------------------------------------------------
step "ZcashPoW miner (stock Zcash personalization): every share rejected, no block"
"$MINER" mine --pool "127.0.0.1:$STRATUM" --user "$TADDR.zcash" --personalization ZcashPoW \
  --shares 3 --timeout 300 | tee "$WORK/miner-zcash.log" | grep -E "share|summary"
grep -q "^summary submitted=3 accepted=0 rejected=3 " "$WORK/miner-zcash.log" \
  || fail "ZcashPoW shares were not all rejected"
[ "$(grep -c 'share rejected.*invalid solution' "$WORK/miner-zcash.log")" -eq 3 ] \
  || fail "ZcashPoW shares were rejected for another reason than an invalid solution"
sleep 2
[ "$(rstat validShares)" -eq "$ACCEPTED" ] || fail "the pool recorded a valid ZcashPoW share"
[ "$(rstat invalidShares)" -eq $((STALE + 3)) ] || fail "the pool did not record 3 invalid ZcashPoW shares"
[ "$(zebra getblockcount '[]')" -eq "$H1" ] || fail "a block was added during the ZcashPoW run"

# ------------------------------------------------------------------------------------------------
if [ -n "$NHEQ" ]; then
  step "tcash-nheqminer for ${NHEQ_SECONDS:-60} s"
  valid0=$(rstat validShares) invalid0=$(rstat invalidShares)
  vblocks0=$(rstat validBlocks) iblocks0=$(rstat invalidBlocks)
  pool_lines0=$(wc -l < "$WORK/pool.log") zebrad_lines0=$(wc -l < "$WORK/zebrad.log")
  # NHEQ_ARGS replaces the solver options, e.g. NHEQ_ARGS="-t 0 -cd 0" for GPU 0 (CHANGES GPU1).
  read -r -a nheq_args <<<"${NHEQ_ARGS:--t ${NHEQ_THREADS:-2}}"
  timeout "${NHEQ_SECONDS:-60}" "$NHEQ" -l "127.0.0.1:$STRATUM" -u "$TADDR.nheq" "${nheq_args[@]}" \
    > "$WORK/nheqminer.log" 2>&1 || true
  sleep 3
  valid=$(($(rstat validShares) - valid0)) invalid=$(($(rstat invalidShares) - invalid0))
  # On Regtest blocks come every ~2 s, so a share often arrives just after a new block replaced its
  # job: the pool answers "job not found" (stale). Only rejections for any other reason are errors
  # (T17 on a fast x86 box: 11-16 % stale, 0 "invalid solution").
  new_pool=$(tail -n +"$((pool_lines0 + 1))" "$WORK/pool.log")
  rejected=$(grep -c 'Share rejected' <<<"$new_pool" || true)
  stale=$(grep 'Share rejected' <<<"$new_pool" | grep -c 'job not found' || true)
  # A solver thread can find the same solution twice in one run; the pool rightly answers
  # "duplicate share" (1 in 669 on the Linux test machine, T25). Harmless for the miner, so it's tolerated.
  dup=$(grep 'Share rejected' <<<"$new_pool" | grep -c 'duplicate share' || true)
  echo "nheqminer: $valid valid, $invalid invalid shares ($stale stale, $dup duplicate); zebrad height $(zebra getblockcount '[]')"
  [ "$valid" -ge 1 ] || fail "no valid share from nheqminer (log: $WORK/nheqminer.log)"
  [ "$rejected" -eq "$((stale + dup))" ] || fail "nheqminer shares rejected for a reason other than staleness or a duplicate"
  [ $((stale * 2)) -le "$((valid + stale))" ] || fail "$stale of $((valid + stale)) nheqminer shares stale (over 50%)"
  # Two pool blocks for one height ms apart are both accepted by zebrad but only one stays in the
  # best chain; the pool's best-chain check then counts the other as "rejected by the daemon". Those
  # are orphaned siblings, not rejections: every block the pool submitted must be one zebrad accepted.
  submitted=$(( $(rstat validBlocks) - vblocks0 + $(rstat invalidBlocks) - iblocks0 ))
  accepted=$(tail -n +"$((zebrad_lines0 + 1))" "$WORK/zebrad.log" | grep -c 'submit block accepted' || true)
  rejected_by_zebrad=$(tail -n +"$((zebrad_lines0 + 1))" "$WORK/zebrad.log" | grep -c 'block was rejected' || true)
  echo "pool blocks submitted $submitted; zebrad accepted $accepted, rejected $rejected_by_zebrad"
  [ "$rejected_by_zebrad" -eq 0 ] || fail "zebrad rejected a pool block"
  [ "$accepted" -ge "$submitted" ] || fail "zebrad accepted $accepted of $submitted pool blocks"
fi
