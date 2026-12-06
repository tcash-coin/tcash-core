#!/usr/bin/env bash
# End-to-end check of the `tcash` CLI (PLAN P41, cli/) on TCASH Regtest, the way an agent drives
# it: every command with --json, no terminal, from an empty TCASH_HOME to mining and back.
#
#   install --from-dir before init (local release builds, as the one-line installer does) ->
#   init (the wallet, usable at once) -> mine start --cpu 1 (starts the node and wallet; the
#   backup is a reminder) -> node start (idempotent) -> mine stop, mine start (the node restarted:
#   new pid, reason; the wallet kept)
#   -> mine status --wait block (twice) -> wait for blocks
#   -> status --wait synced -> balance: all coinbase immature (P42), send refused
#   -> 100 more blocks -> balance spendable -> wallet address (Ironwood + PQ3; --pq3) -> send
#   -> wallet operations
#   -> mine start --to-pq3 -> PQ3 coinbase matures -> wallet shield -> status -> doctor
#   -> wallet backup --to-file (named until deleted) -> wallet backup --confirm (--yes is not
#   enough; --backup-confirmed) -> [pool mining] -> mine stop -> node stop -> init again refuses
#   -> restore (audit T1): the phrase in a fresh TCASH_HOME over a copy of the chain, interrupted
#   twice (a wallet restart; tcash dying before it records the account), finds the same balance
#
# It checks each command's JSON (schema tcash.cli/1, cli/SCHEMA.md) and exit code, the exact
# commands in next_steps and hints, that the Ironwood coinbase reaches the wallet and is immature
# for 100 confirmations, that repeated commands are idempotent, that nothing keeps running
# afterwards, and that a second `init` changes nothing. Blocks past the first few are made with
# zebrad's `generate` RPC (Regtest; the internal miner is too slow for 100-block maturity).
#
# Pool mining (optional, 5th argument): with tcash-testminer, the pool (infra/s-nomp, after
# infra/s-nomp/tcash/install.sh), redis-server and node, `mine start --pool` runs a stand-in for
# tcash-nheqminer (a script that runs tcash-testminer and prints nheqminer's share lines) against
# a TCASH pool with its own Regtest zebrad; shares must be accepted, and `mine status`, `doctor`
# and the pool must count them. The real tcash-nheqminer is Linux x86-64 only: see the CLI2
# report for the Linux steps.
#
# Usage: tools/tcash-cli-regtest-e2e.sh <tcash> <zebrad> <tcash-wallet> <tcash-wallet-zebra> [<tcash-testminer>]
# tools/build-local.sh builds the first four into target/tcash-local, as a release does:
#   B=target/tcash-local; tools/tcash-cli-regtest-e2e.sh $B/tcash $B/zebrad $B/tcash-wallet $B/tcash-wallet-zebra
# or each on its own:
#   tcash:               cli/target/release/tcash           (cd cli && cargo build --release)
#   zebrad:              zebra/target/release/zebrad, built with the internal miner:
#                        cargo build --release -p zebrad --features "default-release-binaries internal-miner"
#   tcash-wallet:        wallet/target/release/tcash-wallet  (cd wallet && cargo build --release --bin tcash-wallet)
#   tcash-wallet-zebra:  wallet/backends/zebra/target/release/tcash-wallet-zebra
#                        (cd wallet/backends/zebra && cargo build --release --features rpc-cli --bin tcash-wallet-zebra)
#   tcash-testminer:     tools/tcash-testminer/target/release/tcash-testminer (optional)
# E2E_POOL_MINER=<path to tcash-nheqminer> (Linux x86-64): the pool part runs the real miner
# instead of the tcash-testminer stand-in, and checks its hash rate.
# Needs: jq, curl. Uses the Regtest ports 18541, 18543, 18544 and 18549 (PLAN.md §1.3,
# cli/tcash-core/src/network.rs); they must be free. Leaves its work directory behind on failure
# for inspection. E2E_BLOCKS (default 5): blocks to mine with the internal miner first.
set -euo pipefail

abs() { echo "$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"; }
TCASH=$(abs "$1")
ZEBRAD=$(abs "$2")
TESTMINER=${5:+$(abs "$5")}
WORK=$(mktemp -d "${TMPDIR:-/tmp}/tcash-cli-e2e.XXXXXX")
# The three binaries come from three build directories: --from-dir takes each in turn.
DIRS=()
for b in "$2" "$3" "$4"; do DIRS+=(--from-dir "$(cd "$(dirname "$b")" && pwd)"); done
export TCASH_HOME=$WORK/home
# The daily update check (PLAN P54) stays on, as people have it: with only local builds installed
# (no release to compare with) it makes no request; the end checks it never did.
unset TCASH_NO_UPDATE_CHECK
BLOCKS=${E2E_BLOCKS:-5}
SUBSIDY=208333333
NODE_RPC=18543 WALLET_RPC=18549
REPO=$(cd "$(dirname "$0")/.." && pwd)
echo "work directory: $WORK"

REDIS_PID= POOL_PID= POOL_ZEBRAD_PID=
COMPLETED= INTERRUPTED=
cleanup() {
  status=$?
  # Passed only if the run reached its last line (COMPLETED); an early exit with status 0 (as
  # after a signal) is a failure.
  [ "$status" -eq 0 ] && [ -z "$COMPLETED" ] && status=1
  "$TCASH" mine stop --json >/dev/null 2>&1 || true
  "$TCASH" node stop --json >/dev/null 2>&1 || true
  for pid in $POOL_PID $REDIS_PID $POOL_ZEBRAD_PID; do kill "$pid" 2>/dev/null || true; done
  wait 2>/dev/null || true
  if [ $status -eq 0 ]; then rm -rf "$WORK"; echo "PASS"; else
    echo "${INTERRUPTED:+INTERRUPTED ($INTERRUPTED): }FAIL (exit $status); TCASH_HOME kept in $TCASH_HOME"
    "$TCASH" node logs -n 20 2>/dev/null || true
    "$TCASH" node logs -n 20 --component wallet 2>/dev/null || true
    tail -n 20 "$WORK/pool.log" 2>/dev/null || true
  fi
  exit "$status"
}
trap cleanup EXIT
trap 'INTERRUPTED=SIGINT; exit 130' INT
trap 'INTERRUPTED=SIGTERM; exit 143' TERM

fail() { echo "FAIL: $*" >&2; exit 1; }
step() { echo; echo "== $*"; }

# t <expected exit> <args...>: runs `tcash <args> --json </dev/null`, checks the exit code and the
# envelope, and leaves the document in $OUT.
t() {
  local want=$1 code=0; shift
  OUT=$("$TCASH" "$@" --json </dev/null) || code=$?
  [ "$code" = "$want" ] || fail "tcash $* exited $code, expected $want: $OUT"
  jq -e --arg c "$*" '.schema == "tcash.cli/1" and (.ok | type == "boolean")' <<<"$OUT" >/dev/null \
    || fail "tcash $*: not a tcash.cli/1 document: $OUT"
  echo "tcash $* -> exit $code"
}
check() { jq -e "$1" <<<"$OUT" >/dev/null || fail "unexpected output ($1): $OUT"; } # <jq filter>
# PLAN P53: no key or string value of the output names a Zcash legacy pool.
NO_LEGACY_NAMES='[(.. | strings), (.. | objects | keys[])] | map(ascii_downcase | test("sprout|sapling|orchard")) | any | not'

# rpc <port> <cookie file> <method> <params-json>: prints .result (cookie authentication, as tcash).
rpc() {
  local out
  out=$(curl -sS --max-time 120 -u "__cookie__:$(cut -d: -f2 "$2")" -H 'content-type: application/json' \
    --data "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"$3\",\"params\":$4}" "http://127.0.0.1:$1/") || return 1
  [ "$(jq -r '.error // empty | tostring' <<<"$out")" = "" ] || { echo "RPC $3 failed: $out" >&2; return 1; }
  jq -c '.result' <<<"$out"
}
zebra() { rpc $NODE_RPC "$TCASH_HOME/node/regtest/.cookie" "$@"; }
wallet_rpc() { rpc $WALLET_RPC "$TCASH_HOME/wallet/regtest/.cookie" "$@"; }
# generate <n>: n blocks paying zebrad's configured miner address (the one `mine start` chose),
# ten per call so that each call stays well within curl's time limit on a busy machine.
generate() {
  local left=$1 n
  while [ "$left" -gt 0 ]; do
    n=$((left < 10 ? left : 10))
    zebra generate "[$n]" >/dev/null || fail "generate $n failed"
    left=$((left - n))
  done
}
# synced <jq condition on .data>: waits (up to 300 s) until `wallet balance` is synced and meets it.
synced() {
  local cond=$1
  for _ in $(seq 300); do
    "$TCASH" wallet balance --json </dev/null | jq -e ".data | .synced and ($cond)" >/dev/null && return 0
    sleep 1
  done
  fail "wallet balance never met: $cond: $("$TCASH" wallet balance --json </dev/null)"
}

# ------------------------------------------------------------------------------------------------
step "install --from-dir before init (as the one-line installer does, PLAN P57): binaries only"
[ ! -e "$TCASH_HOME" ] || fail "TCASH_HOME exists"
t 0 install "${DIRS[@]}"
check '.data.source == "local" and .data.changed and (.data.signature_verified | not)'
check '[.data.binaries[].name] | contains(["zebrad", "tcash-wallet", "tcash-wallet-zebra"])'
check '.data.wallet.state == "pending_init" and .data.next_steps == ["tcash init"]'
[ ! -e "$TCASH_HOME/config.toml" ] || fail "install before init wrote config.toml"
t 3 status
t 0 install "${DIRS[@]}"
check '(.data.changed | not) and .data.wallet.state == "pending_init"'

step "init: the config and a wallet usable at once (PLAN P58); next: mine start"
t 0 init --network regtest
check '.ok and .data.network == "regtest" and .data.wallet.state == "created"'
check '(.data.wallet.seed_fingerprint | startswith("zip32seedfp1")) and .data.wallet.backup_required'
check '.data.next_steps == ["tcash mine start"]'
[ -f "$TCASH_HOME/config.toml" ] || fail "no config.toml"
t 0 install "${DIRS[@]}"
check '(.data.changed | not) and .data.wallet.state == "existing"'

step "the recovery phrase never appears in JSON or without a terminal"
t 2 wallet backup --show
check '.error.code == "usage" and (.error.hint | contains("tcash wallet backup --to-file <FILE>"))'
t 0 wallet backup
check '.data.backup_confirmed == false and .data.backup_required_for_addresses == false'
t 6 wallet balance
check '.error.hint == "run: tcash node start"'

step "mine start --cpu 1 right after init: starts the node and the wallet, and mines (PLAN P57)"
t 0 mine start --cpu 1
check '.data.active and .data.enabled and .data.backend == "solo" and .data.cpu_threads == 1 and .data.pool == null'
check '(.data.address | startswith("tcuregtest1")) and .data.address_kind == "unified" and .data.address_type == "unified"'
check '(.data.address_source | IN("wallet_ironwood", "wallet_unified")) and .data.node.running'
# The backup is a reminder, not a gate (PLAN P58).
check '.data.backup_confirmed == false and (.warnings | map(test("recovery phrase is not backed up yet")) | any)'
MINER=$(jq -r .data.address <<<"$OUT")
t 0 status
check '.data.wallet.running and .data.wallet.backup_confirmed == false'
check '.warnings | map(test("tcash wallet backup --show")) | any'

step "node start: idempotent once mine start started everything; the PLAN §1.3 ports"
t 0 node start
check '(.data.node.changed | not) and (.data.wallet.changed | not) and .data.mining'
NODE_PID=$(jq .data.node.pid <<<"$OUT")
t 0 node status
check '.data.rpc_ok and .data.chain == "tcashregtest" and .data.wallet.running'
# FR1: zebrad's mempool answers the probe (Regtest's mempool is on from the first block).
check '.data.mempool_active == true'
grep -q 'indexer_listen_addr = "127.0.0.1:18541"' "$TCASH_HOME/node/regtest/zebrad.toml" \
  || fail "zebrad's indexer is not on 18541"
grep -q 'bind = \["127.0.0.1:18549"\]' "$TCASH_HOME/wallet/regtest/zallet.toml" \
  || fail "the wallet RPC is not on 18549"
grep -q '^require_backup = false$' "$TCASH_HOME/wallet/regtest/zallet.toml" \
  || fail "zallet.toml keeps the backup gate"

step "install with a running wallet that has older settings (from before PLAN P58): it is restarted"
t 0 node status
OLD_WALLET_PID=$(jq .data.wallet.pid <<<"$OUT")
sed -i.bak '/^require_backup = false$/d' "$TCASH_HOME/wallet/regtest/zallet.toml"
t 0 install "${DIRS[@]}"
check '.data.wallet_restarted and (.data.changed | not)'
grep -q '^require_backup = false$' "$TCASH_HOME/wallet/regtest/zallet.toml" || fail "zallet.toml not rewritten"
t 0 node status
check '.data.wallet.running and .data.wallet.pid != '"$OLD_WALLET_PID"
t 0 install "${DIRS[@]}"
check '.data.wallet_restarted == false'

step "mine stop, then mine start --cpu 1: the running node restarts with its miner (new pid, reason)"
t 0 mine stop
check '(.data.enabled | not) and .data.node_restarted and .data.node.pid != '"$NODE_PID"
NODE_PID=$(jq .data.node.pid <<<"$OUT")
t 0 node status
WALLET_PID=$(jq .data.wallet.pid <<<"$OUT")
t 0 mine start --cpu 1
check '.data.active and .data.address == "'"$MINER"'" and .data.node_restarted'
# The node was restarted with its miner on: a new pid, reported as a change, with the reason.
check '.data.node.changed and .data.node.pid != '"$NODE_PID"' and (.data.node_restart_reason | contains("restarted to switch its miner on"))'
# Only zebrad restarts: the wallet keeps running (and at its tip), so it doesn't scan the newest
# blocks again (agent trial 2: four minutes on the Testnet after each restart).
check '.data.node_restart_reason | contains("the wallet kept running")'
NODE_PID=$(jq .data.node.pid <<<"$OUT")
t 0 node status
check '.data.wallet.running and .data.wallet.pid == '"$WALLET_PID"
t 0 mine start --cpu 1
check '(.data.node_restarted | not) and .data.address == "'"$MINER"'"'
check '(.data.node.changed | not) and .data.node.pid == '"$NODE_PID"' and .data.node_restart_reason == null'

step "mine status --wait block: returns once the miner finds its first block"
t 0 mine status --wait block --timeout 600
check '.data.wait.for == "block" and .data.wait.found and .data.wait.blocks_mined_before == 0'
check '.data.blocks_mined_since_start >= 1 and (.data.wait.waited_secs | type == "number")'
check '.data.sync.node_synced and (.data.sync.wallet_synced | type == "boolean")'
echo "first block after $(jq .data.wait.waited_secs <<<"$OUT") s"
t 0 mine status --wait block --timeout 600
check '.data.wait.found and .data.blocks_mined_since_start > .data.wait.blocks_mined_before'

step "wait for $BLOCKS blocks"
mined() { "$TCASH" mine status --json </dev/null | jq -e --argjson n "$BLOCKS" '.data.blocks >= $n' >/dev/null; }
for _ in $(seq 600); do mined && break; sleep 1; done
mined || fail "fewer than $BLOCKS blocks after 600 s: $("$TCASH" mine status --json)"
t 0 mine status
check '.data.active and .data.blocks_mined_since_start >= 1'
check '.data.mining_since <= .data.last_block_mined_at and .data.last_block_mined_height >= 1 and .data.last_block_mined_height <= .data.blocks'
check '(now - .data.mining_since) < 3600 and .data.cpu_threads == 1'
echo "height $(jq .data.blocks <<<"$OUT"), mined $(jq .data.blocks_mined_since_start <<<"$OUT")"

step "status --wait synced: the node and the wallet catch up"
t 0 status --wait synced --timeout 300
check '.data.sync.synced and .data.sync.node_synced and .data.sync.wallet_synced and .data.wait.synced'
check '.data.sync.mempool_active == true and .data.sync.balance_ready == true'
check '.data.sync.wallet_height == .data.sync.node_height and (.data.wait.waited_secs | type == "number")'
check "$NO_LEGACY_NAMES"

step "wallet balance: the Ironwood coinbase reached the wallet, immature for 100 blocks (P42)"
synced ".wallet_height >= $BLOCKS and .pending_zat > 0"
t 0 wallet balance
check '.data.pools.ironwood.pending_zat > 0 and .data.spendable_zat == 0'
check '.data.immature_coinbase_zat == .data.pending_zat and .data.pools.ironwood.immature_coinbase_zat == .data.pending_zat'
check "(.data.pending_zat % $SUBSIDY == 0) and ([.data.pools | keys[]] == [\"ironwood\"])"
check "$NO_LEGACY_NAMES"
echo "balance: $(jq -c .data <<<"$OUT")"

step "wallet address: Ironwood with a PQ3 receiver by default, the same each time; --pq3"
t 0 wallet address
check '(.data.address | startswith("tcuregtest1")) and .data.kind == "ironwood" and .data.address_type == "unified"'
ADDR=$(jq -r .data.address <<<"$OUT")
RECEIVERS=$(wallet_rpc z_listunifiedreceivers "[\"$ADDR\"]")
jq -e 'has("orchard") and has("pq3") and (has("p2pkh") | not)' <<<"$RECEIVERS" >/dev/null \
  || fail "the default address's receivers: $RECEIVERS"
t 0 wallet address
check '.data.address == "'"$ADDR"'" and (.data.new | not)'
t 0 wallet address --new
check '.data.address != "'"$ADDR"'" and .data.new'
NEW=$(jq -r .data.address <<<"$OUT")
t 0 wallet address --pq3
check '(.data.address | test("^tcpqregtest1[a-z0-9]+$")) and .data.kind == "pq" and .data.address_type == "pq"'
PQ=$(jq -r .data.address <<<"$OUT")
t 0 wallet address --kind pq
check '.data.address == "'"$PQ"'" and (.data.new | not)'

step "wallet send: refused while every coin is immature; after 100 more blocks, pays"
t 14 wallet send --to "$NEW" --amount 1.5 --yes
check '.error.code == "rejected" and (.error.message | contains("mined coinbase that becomes spendable after 100 confirmations"))'
check '.error.hint | contains("then run the same command again")'
generate 100
# Right after 100 blocks the wallet is usually still scanning: then balance says so.
t 0 wallet balance
if jq -e '.data.synced | not' <<<"$OUT" >/dev/null; then
  check '.data.wallet_height < .data.node_height and (.warnings[0] | startswith("the wallet is still syncing (height ")) and (.warnings[0] | contains("run: tcash status --wait synced --timeout 600"))'
  echo "(the wallet was still syncing: warned)"
fi
synced '.spendable_zat > 0'
t 0 wallet balance
check '.data.pools.ironwood.spendable_zat > 0 and .data.immature_coinbase_zat > 0'
echo "balance: $(jq -c .data <<<"$OUT")"
t 8 wallet send --to "$NEW" --amount 1.5
check '.error.code == "confirmation_required" and .error.hint == "ask the person; if they agree, run: tcash wallet send --to '"$NEW"' --amount 1.5 --json --yes"'
t 0 wallet send --to "$NEW" --amount 1.5 --yes
check '(.data.txid | test("^[0-9a-f]{64}$")) and .data.amount_zat == 150000000'
OPID=$(jq -r .data.operation_id <<<"$OUT")
# FC-20: the wallet's operations; a send that finished in tcash was collected, so it isn't listed.
t 0 wallet operations
check '(.data.operations | type == "array") and ([.data.operations[] | select(.operation_id == "'"$OPID"'")] | length == 0)'
t 0 wallet operations --id "$OPID"
check '.data.operations == []'
t 14 wallet shield
check '.error.code == "rejected"'

step "mine start --to-pq3: coinbase to the wallet's tcpq address; it matures and is shielded"
t 0 mine start --to-pq3
check '.data.address == "'"$PQ"'" and .data.address_source == "wallet_pq3" and .data.address_kind == "pq_transparent" and .data.address_type == "pq"'
check '.data.node_restarted and ([.warnings[] | select(contains("transparent"))] | length == 1)'
t 0 node status
check '.data.wallet.pid == '"$WALLET_PID"
# The wallet, kept running, follows the restarted node within seconds.
t 0 status --wait synced --timeout 60
t 0 mine start
check '.data.address == "'"$PQ"'" and (.data.node_restarted | not)'
H=$(zebra getblockcount '[]')
generate 101
synced ".wallet_height >= $((H + 101)) and .pools.pq3.spendable_zat > 0"
t 0 wallet balance
check '.data.pools.pq3.immature_coinbase_zat > 0 and .data.pools.pq3.spendable_zat > 0'
echo "balance: $(jq -c .data <<<"$OUT")"
t 0 wallet shield
check '(.data.txid | test("^[0-9a-f]{64}$")) and (.data.transactions | length >= 1)'
t 0 mine start --to-ironwood
check '(.data.address | startswith("tcuregtest1")) and .data.address_source != "wallet_pq3"'

step "status and doctor"
t 0 status
check '.data.network == "regtest" and .data.installed == "local" and .data.node.process.running'
check '.data.wallet.exists and .data.wallet.running and .data.mining.active'
t 0 status --wait synced --timeout 120
t 0 doctor
check '.data.failed == 0 and ([.data.checks[] | select(.status == "fail")] | length) == 0'
# Local builds warn, with the signed release as the fix, now that a release key is built in
# (CLI5-7, REL4).
check '[.data.checks[] | select(.id == "binaries")][0] | .status == "warn" and (.message | contains("local builds, not signature-verified")) and .fix == "to use the signed release instead, run: tcash install"'
check '([.data.checks[] | select(.id == "node" or .id == "clock" or .id == "wallet")] | all(.status == "ok"))'
# `sync` is the same test as `status` (CLI5-2): synced, or (a block mined since) the node synced
# and the wallet scanning that block.
check '[.data.checks[] | select(.id == "sync")][0] | .status == "ok" and (.message | startswith("node and wallet synced at")) or (.status == "warn" and (.message | startswith("node synced at")))'

step "wallet backup --to-file: a new private file; backup status names it until it is deleted"
PHRASE=$WORK/phrase.txt
t 0 wallet backup --to-file "$PHRASE"
# GNU stat first: on Linux `stat -f` means file-system status and would print that and fail (T25).
[ "$(stat -c %a "$PHRASE" 2>/dev/null || stat -f %Lp "$PHRASE")" = 600 ] || fail "the phrase file is not owner-only"
[ "$(grep -v '^#' "$PHRASE" | wc -w | tr -d ' ')" = 24 ] || fail "the phrase file has no 24 words"
t 4 wallet backup --to-file "$PHRASE"
t 0 wallet backup
check '(.data.phrase_files_left | length == 1) and (.data.phrase_files_left[0] | endswith("/phrase.txt"))'
check '.warnings[0] | contains("still in plain text") and contains("rm ")'

step "wallet backup --confirm: --yes is not enough; --backup-confirmed (tcash answers the quiz), idempotent"
t 8 wallet backup --confirm
check '.error.hint | contains("run: tcash wallet backup --confirm --backup-confirmed")'
t 8 wallet backup --confirm --yes
t 0 wallet backup --confirm --backup-confirmed
check '.data.backup_confirmed and (.data.backup_confirmed_at | type == "number")'
t 0 wallet backup --confirm --backup-confirmed
t 0 wallet backup --db
check '.data.db_backup | test("wallet-regtest-[0-9]+\\.db$")'
[ -s "$(jq -r .data.db_backup <<<"$OUT")" ] || fail "empty database backup"
t 0 doctor
check '[.data.checks[] | select(.id == "wallet_backup")][0] | .status == "warn" and (.fix | startswith("once it is written on paper, delete it: rm "))'
# Kept for the restore at the end (audit T1).
cp "$PHRASE" "$WORK/phrase-kept.txt"
rm "$PHRASE"
t 0 wallet backup
check '.data.phrase_files_left == [] and .warnings == []'
t 0 doctor
check '([.data.checks[] | select(.id == "wallet_backup")][0].status) == "ok"'

# ------------------------------------------------------------------------------------------------
if [ -n "$TESTMINER" ]; then
  step "pool mining: a TCASH pool with its own node, tcash-testminer standing in for tcash-nheqminer"
  SNOMP=$REPO/infra/s-nomp
  for tool in node redis-server redis-cli; do command -v "$tool" >/dev/null || fail "$tool not found"; done
  [ -d "$SNOMP/node_modules/stratum-pool" ] || fail "run infra/s-nomp/tcash/install.sh first"
  BASE=$((20000 + RANDOM % 12000)) # below Linux's ephemeral range 32768+ (T25)
  REDIS=$BASE STRATUM=$((BASE + 1)) CLIPORT=$((BASE + 2)) PZ_P2P=$((BASE + 3)) PZ_RPC=$((BASE + 4))
  # The pool's own node, as a real pool has (infra/s-nomp/tcash/e2e-regtest.sh): a second Regtest
  # zebrad whose miner address is a public test UA (BIP 39 "abandon" x23 + "art", account 0).
  POOL_UA=tcuregtest1zns5zj7wurlja7603dgkc3ak5gpfndpmea0ashx4c34en6n7xpv9z9qxsxtfzrxva6xju6nd54mgqntnkrk5fykpma67tm6yqyd9l75rrp863yu7d5adrm8klnwukm5u8h9v7kh9dpm
  cat >"$WORK/pool-zebrad.toml" <<EOF
[network]
network = "TcashRegtest"
listen_addr = "127.0.0.1:$PZ_P2P"
initial_testnet_peers = []
cache_dir = false
[state]
cache_dir = "$WORK/pool-zebra-state"
[rpc]
listen_addr = "127.0.0.1:$PZ_RPC"
enable_cookie_auth = false
[mining]
miner_address = "$POOL_UA"
EOF
  "$ZEBRAD" -c "$WORK/pool-zebrad.toml" start >"$WORK/pool-zebrad.log" 2>&1 &
  POOL_ZEBRAD_PID=$!
  pool_zebra() { curl -sS --max-time 30 -H 'content-type: application/json' \
    --data "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"$1\",\"params\":$2}" "http://127.0.0.1:$PZ_RPC/" | jq -c .result; }
  for _ in $(seq 120); do pool_zebra getblockcount '[]' 2>/dev/null | grep -q '^[0-9]' && break; sleep 1; done
  redis-server --port "$REDIS" --bind 127.0.0.1 --save '' --appendonly no --dir "$WORK" >"$WORK/redis.log" 2>&1 &
  REDIS_PID=$!
  for _ in $(seq 30); do redis-cli -p "$REDIS" ping >/dev/null 2>&1 && break; sleep 1; done
  # The pool's own address is only its identity (docs/tcash/pool.md); payouts are off.
  TADDR=TmR7C5o1UJjundrSnH2Z2wuy5Yu2xxsrY4W
  mkdir -p "$WORK/pool_configs"
  jq --argjson cli "$CLIPORT" --argjson redis "$REDIS" '
    ._comment = "generated by tcash-cli-regtest-e2e.sh" | .cliPort = $cli | .logColors = false
    | .defaultPoolConfigs.redis.port = $redis | .redis.port = $redis
    | .defaultPoolConfigs.blockRefreshInterval = 500 | .website.enabled = false' \
    "$SNOMP/tcash/config.example.json" >"$WORK/config.json"
  jq --arg addr "$TADDR" --arg port "$STRATUM" --argjson rpc "$PZ_RPC" '
    .coin = "tcash/regtest.json" | .address = $addr
    | .daemons[0].port = $rpc | .paymentProcessing.daemon.port = $rpc
    | .ports = {($port): {"diff": 0.0002, "tls": false}}' \
    "$SNOMP/tcash/pool_configs/tcash_testnet.json" >"$WORK/pool_configs/tcash_regtest.json"
  (cd "$SNOMP" && SNOMP_CONFIG="$WORK/config.json" SNOMP_POOL_CONFIGS="$WORK/pool_configs" \
    exec node init.js) >"$WORK/pool.log" 2>&1 &
  POOL_PID=$!
  for _ in $(seq 120); do (exec 3<>"/dev/tcp/127.0.0.1/$STRATUM") 2>/dev/null && break; sleep 1; done

  # The stand-in: nheqminer's command line in, nheqminer's share lines out.
  SHIM=$WORK/shim
  mkdir -p "$SHIM"
  cat >"$SHIM/tcash-nheqminer" <<EOF
#!/usr/bin/env bash
# tcash-nheqminer stand-in for the CLI e2e: -l HOST:PORT -u USER -t N -> tcash-testminer.
while [ \$# -gt 0 ]; do case "\$1" in -l) L=\$2; shift 2 ;; -u) U=\$2; shift 2 ;; *) shift ;; esac; done
# tcash starts it in its own process group and stops it with SIGTERM: take the whole group down.
trap 'trap - TERM; kill 0' TERM
n=0
"$TESTMINER" mine --pool "\$L" --user "\$U" --shares 100000 --timeout 100000 | while read -r line; do
  case "\$line" in
    "share accepted"*) n=\$((n + 1)); echo "stratum | Accepted share #\$n" ;;
    "share rejected"*) n=\$((n + 1)); echo "stratum | Rejected share #\$n (\${line#share rejected: })" ;;
  esac
done &
wait
EOF
  chmod +x "$SHIM/tcash-nheqminer"
  # E2E_POOL_MINER: the real tcash-nheqminer instead (Linux x86-64): then a hash rate is checked too.
  if [ -n "${E2E_POOL_MINER:-}" ]; then cp "$E2E_POOL_MINER" "$SHIM/tcash-nheqminer"; fi
  t 0 install "${DIRS[@]}" --from-dir "$SHIM"
  check '[.data.binaries[].name] | index("tcash-nheqminer")'
  H0=$(pool_zebra getblockcount '[]')
  t 0 mine start --pool "stratum+tcp://127.0.0.1:$STRATUM" --worker e2e --cpu 1
  check '.data.backend == "pool" and .data.active and .data.pool.solver == "cpu" and .data.pool.worker == "e2e"'
  check '.data.pool.miner.running and (.data.pool.user | endswith(".e2e")) and .data.cpu_threads == 1'
  check '[.warnings[] | select(contains("payout"))] | length == 1'
  # tcash's line before the miner's output names its command line.
  MINER_LOG=$(jq -r .data.pool.miner.log_file <<<"$OUT")
  BANNER=$(grep '^=== started by tcash: ' "$MINER_LOG" | tail -n 1)
  grep -q "^=== started by tcash: .*tcash-nheqminer -l 127.0.0.1:$STRATUM -u .*\.e2e -t 1 at [0-9]*\$" <<<"$BANNER" ||
    fail "the miner log's start line doesn't name its arguments: $BANNER"
  # zebrad's own miner is off while mining at the pool.
  grep -q 'internal_miner = true' "$TCASH_HOME/node/regtest/zebrad.toml" && fail "the internal miner is still on"
  shares() { "$TCASH" mine status --json </dev/null | jq -e '.data.pool.stats.shares_accepted >= 3' >/dev/null; }
  for _ in $(seq 600); do shares && break; sleep 1; done
  t 0 mine status
  # No bad work; stale shares (a new Regtest block every ~2 s replaced the job: "job not found")
  # and duplicate shares are counted apart and allowed.
  check '.data.pool.stats.shares_accepted >= 3 and .data.pool.stats.shares_rejected == 0'
  check '(.data.pool.stats.shares_stale | type) == "number" and (.data.pool.stats.shares_duplicate | type) == "number"'
  if [ -n "${E2E_POOL_MINER:-}" ]; then
    rate() { "$TCASH" mine status --json </dev/null | jq -e '.data.pool.stats.hashrate_sols > 0' >/dev/null; }
    for _ in $(seq 60); do rate && break; sleep 1; done
    t 0 mine status
    check '.data.pool.stats.hashrate_sols > 0 and .data.pool.stats.shares_rejected == 0'
  fi
  echo "pool: $(jq -c .data.pool.stats <<<"$OUT"); pool chain height $H0 -> $(pool_zebra getblockcount '[]')"
  t 0 doctor
  # ok; or, only for many stale shares (fast Regtest blocks), a warning that says so.
  check '[.data.checks[] | select(.id == "pool_miner")][0] | .status == "ok" or (.status == "warn" and (.message | contains("were stale")))'
  t 0 node stop
  check '[.warnings[] | select(contains("tcash mine stop"))] | length == 1'
  t 0 mine stop
  check '(.data.active | not) and (.data.pool.miner.running | not)'
  VALID=$(redis-cli -p "$REDIS" hget tcash_regtest:stats validShares)
  [ "${VALID:-0}" -ge 3 ] || fail "the pool recorded ${VALID:-0} valid shares"
  # (the pattern is the miner's own command line, which this script's arguments never contain)
  if pgrep -f "$TESTMINER mine --pool" >/dev/null; then fail "the miner is still running after mine stop"; fi
  t 0 node start
  check '.data.pool_miner == null'
  # The pool is done: stop it, its Redis and its node.
  for pid in $POOL_PID $REDIS_PID $POOL_ZEBRAD_PID; do kill "$pid" 2>/dev/null || true; done
  wait $POOL_PID $REDIS_PID $POOL_ZEBRAD_PID 2>/dev/null || true
  POOL_PID= REDIS_PID= POOL_ZEBRAD_PID=
fi

# ------------------------------------------------------------------------------------------------
step "mine stop and node stop, idempotent; nothing left running"
# The balance the restore must find (audit T1): every payment mined first (none left in the
# mempool), then no more blocks.
for _ in $(seq 300); do [ "$(zebra getrawmempool '[]')" = "[]" ] && break; sleep 1; done
[ "$(zebra getrawmempool '[]')" = "[]" ] || fail "transactions still unmined: $(zebra getrawmempool '[]')"
NODE_PID=$("$TCASH" node status --json </dev/null | jq .data.process.pid)
WALLET_PID=$("$TCASH" node status --json </dev/null | jq .data.wallet.pid)
t 0 mine stop
check '(.data.enabled | not) and (.data.active | not) and .data.node.running'
if [ -z "$TESTMINER" ]; then # (after the pool part, the node already runs without its miner)
  check '.data.node_restarted and .data.node.changed and .data.node.pid != '"$NODE_PID"' and (.data.node_restart_reason | contains("to switch its miner off"))'
fi
t 0 node status
check '.data.wallet.running and .data.wallet.pid == '"$WALLET_PID"
t 0 mine stop
check '(.data.node_restarted | not) and (.data.node.changed | not) and .data.node_restart_reason == null'
t 0 status --wait synced --timeout 300
t 0 wallet balance
check '.data.synced and (.data.recovering | not) and .data.pools.pq3 != null'
A_BALANCE=$(jq -c '.data | {spendable_zat, pending_zat, immature_coinbase_zat, pools}' <<<"$OUT")
A_HEIGHT=$(jq .data.node_height <<<"$OUT")
A_FP=$(jq -r .seed_fingerprint "$TCASH_HOME/wallet/regtest/state.json")
echo "wallet A at $A_HEIGHT: $A_BALANCE"
t 0 node stop
check '.data.node == "graceful" and .data.wallet == "graceful"'
t 0 node stop
check '.data.node == "not_running" and .data.wallet == "not_running"'
[ ! -e "$TCASH_HOME/node/regtest/zebrad.pid" ] && [ ! -e "$TCASH_HOME/wallet/regtest/tcash-wallet.pid" ] \
  && [ ! -e "$TCASH_HOME/miner/regtest/tcash-nheqminer.pid" ] || fail "pid files left behind"
if pgrep -f "$TCASH_HOME" >/dev/null; then fail "processes still running: $(pgrep -fl "$TCASH_HOME")"; fi
check '.update_available == null'
[ ! -e "$TCASH_HOME/update-check.json" ] || fail "the update check made a request with no release installed"

step "init again refuses and changes nothing"
sum() { cat "$TCASH_HOME/config.toml" "$TCASH_HOME/wallet/regtest/wallet.db" \
  "$TCASH_HOME/wallet/regtest/encryption-identity.txt" | cksum; }
BEFORE=$(sum)
t 4 init --network regtest --yes
check '.error.code == "already_exists" and .error.hint == "nothing was changed; to see what is there, run: tcash status --json"'
t 4 init --network testnet --yes
[ "$(sum)" = "$BEFORE" ] || fail "init changed the config or the wallet"

# ------------------------------------------------------------------------------------------------
step "restore (audit T1): the phrase in a fresh home over the same chain finds the whole balance"
A_HOME=$TCASH_HOME
export TCASH_HOME=$WORK/home-restored
t 0 install "${DIRS[@]}"
t 0 init --network regtest --restore --phrase-file "$WORK/phrase-kept.txt"
check '.data.wallet.state == "created" and .data.wallet.restored and (.data.wallet.backup_required | not)'
check '.data.wallet.seed_fingerprint == "'"$A_FP"'"'
# The same chain: a copy of A's node state (A is stopped; Regtest has no peers to sync from).
rm -rf "$TCASH_HOME/node/regtest/state"
cp -R "$A_HOME/node/regtest/state" "$TCASH_HOME/node/regtest/state"
t 0 node start
check '.data.node.running and .data.wallet.running'
# Read-only: no account yet, so nothing is recovering and there is no balance. Waiting for the
# wallet to see the tip first makes the next step use z_recoveraccounts (on a Regtest chain the
# wallet hasn't seen yet, tcash makes the account offline, also from the chain's start).
t 0 status --wait synced --timeout 300
check '.data.wallet.balance == null and .data.sync.wallet_recovering == false'
# The first command that needs the account recovers it from the chain's start.
t 0 wallet balance
check '.data.recovering and (.data.synced | not)'
check '.warnings[0] | contains("recovering the restored wallet") and contains("tcash status --wait synced --timeout 3600")'
STATE=$TCASH_HOME/wallet/regtest/state.json
ACCOUNT=$(jq -r .account_uuid "$STATE")
[ "$(jq -r .recovery_birthday "$STATE")" = 1 ] || fail "no recovery recorded: $(cat "$STATE")"
accounts() { wallet_rpc z_listaccounts '[false]' | jq -c '[.[].account_uuid]'; }
[ "$(accounts)" = "[\"$ACCOUNT\"]" ] || fail "accounts after the recovery: $(accounts)"
t 0 status
check '.data.sync.wallet_recovering == true and (.data.sync.synced | not)'
# Interrupted: the wallet restarts mid-recovery (it goes on scanning) ...
t 0 node stop
t 0 node start
# ... and tcash dies after the wallet made the account but before recording it: the rerun must
# take the wallet's account, not recover a second one.
jq 'del(.account_uuid)' "$STATE" >"$WORK/state.json"
cp "$WORK/state.json" "$STATE"
t 0 wallet balance
check '.data.recovering or .data.synced'
[ "$(accounts)" = "[\"$ACCOUNT\"]" ] || fail "a second account was made: $(accounts)"
[ "$(jq -r .account_uuid "$STATE")" = "$ACCOUNT" ] || fail "the account was not recorded again"
t 0 status --wait synced --timeout 900
check '.data.sync.synced and .data.sync.wallet_recovering == false'
t 0 wallet balance
check '.data.synced and (.data.recovering | not) and .data.node_height == '"$A_HEIGHT"
B_BALANCE=$(jq -c '.data | {spendable_zat, pending_zat, immature_coinbase_zat, pools}' <<<"$OUT")
echo "restored wallet: $B_BALANCE"
[ "$B_BALANCE" = "$A_BALANCE" ] || fail "the restored balance differs: $B_BALANCE; wallet A had $A_BALANCE"
check '.data.pools.pq3 != null and .data.pools.ironwood.spendable_zat > 0'
# Over for good: a later restart's catching up is ordinary syncing.
[ "$(jq -r '.recovery_done_at | type' "$STATE")" = number ] || fail "the recovery is not marked done: $(cat "$STATE")"
t 0 node stop
if pgrep -f "$TCASH_HOME" >/dev/null; then fail "processes still running: $(pgrep -fl "$TCASH_HOME")"; fi

# Reached only when every step above ran (see cleanup).
COMPLETED=1
