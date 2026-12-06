#!/usr/bin/env bash
# Runs a built `tcash-node` image and checks it end to end. Needs Docker; takes a few minutes.
#
# Usage: docker/tcash-node/test-image.sh <image>
#
# Nothing here touches the public Testnet: the mining and sync tests run on a Docker network with
# no route to the outside, where a TCASH Testnet miner mines alone from the genesis block
# (docs/tcash/mining.md) and a second node syncs from it.
set -euo pipefail

IMAGE=${1:?usage: test-image.sh <image>}
PREFIX=tcash-node-test-$$
VOLUME=$PREFIX-data
NETWORK=$PREFIX-net
MINE_TIMEOUT=${MINE_TIMEOUT:-900} # seconds to wait for 3 blocks at Testnet's starting difficulty

cleanup() {
  docker rm -f "$PREFIX-miner" "$PREFIX-node" "$PREFIX-regtest" >/dev/null 2>&1 || true
  docker volume rm "$VOLUME" >/dev/null 2>&1 || true
  docker network rm "$NETWORK" >/dev/null 2>&1 || true
}
trap cleanup EXIT
fail() { echo "FAIL: $*" >&2; exit 1; }
step() { echo; echo "== $*"; }

# zebrad JSON-RPC from inside a container, with the cookie, using only bash and coreutils.
rpc() { # <container> <port> <method> <params-json>
  docker exec -e PORT="$2" -e BODY="{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"$3\",\"params\":$4}" "$1" bash -c '
    auth=$(printf %s "$(cat /data/.cookie)" | base64 -w0)
    exec 3<>/dev/tcp/127.0.0.1/$PORT
    printf "POST / HTTP/1.0\r\nHost: localhost\r\nAuthorization: Basic %s\r\nContent-Type: application/json\r\nContent-Length: %d\r\n\r\n%s" \
      "$auth" "${#BODY}" "$BODY" >&3
    timeout 30 cat <&3 | tail -n 1'
}
wait_for_log() { # <container> <text> <seconds> [<count>]
  local deadline=$(($(date +%s) + $3))
  until [ "$(docker logs "$1" 2>&1 | grep -c -- "$2")" -ge "${4:-1}" ]; do
    [ "$(docker inspect --format '{{.State.Running}}' "$1")" = true ] ||
      { docker logs --tail 30 "$1"; fail "$1 stopped while waiting for '$2'"; }
    [ "$(date +%s)" -lt "$deadline" ] || { docker logs --tail 30 "$1"; fail "no '$2' x${4:-1} in $1 after $3 s"; }
    sleep 5
  done
}

step "image basics"
docker run --rm "$IMAGE" zebrad --version
[ "$(docker run --rm "$IMAGE" id -u)" = 10001 ] || fail "the image does not run as UID 10001"
docker run --rm "$IMAGE" bash -c '! ldd /usr/local/bin/zebrad | grep -i rocksdb' || fail "zebrad links a system RocksDB"
echo "runs as UID 10001: ok"

step "a miner address made with the image, offline"
KEYS=$(docker run --rm --network none "$IMAGE" tcash-keygen new --network testnet --print-seed --json)
# PLAN P39: tcash-keygen's transparent address is the post-quantum tcpqtest1… one (68 characters).
ADDRESS=$(printf '%s' "$KEYS" | grep -o '"tcpqtest1[02-9ac-hj-np-z]*"' | head -n 1 | tr -d '"')
[ ${#ADDRESS} -eq 68 ] || fail "tcash-keygen printed no Testnet post-quantum (tcpq) address"
echo "miner address: $ADDRESS"

step "refusals"
refused() { # <description> <expected text> <docker run args>...
  local description=$1 expected=$2 output
  shift 2
  if output=$(docker run --rm --network none "$@" "$IMAGE" 2>&1); then fail "$description: the node started"; fi
  printf '%s' "$output" | grep -q -- "$expected" || { printf '%s\n' "$output" | tail -n 15; fail "$description: unexpected message"; }
  echo "$description: refused"
}
refused "Zcash Testnet miner address" "is a Zcash address" -e MINER_ADDRESS=tmNx5hvxWCzjG9CuDRa2Zpj69B8zDpJYfCB
refused "TCASH Mainnet miner address" "TCASH Mainnet address" -e MINER_ADDRESS=T1Nx5hvxWCzjG9CuDRa2Zpj69B8zDpJYfCB
# Right shape, wrong checksum (last character changed): only zebrad can tell.
case "$ADDRESS" in *q) BAD=${ADDRESS%?}p ;; *) BAD=${ADDRESS%?}q ;; esac
refused "miner address with a bad checksum (zebrad's check)" "miner_address\|miner address" -e MINER_ADDRESS="$BAD"
refused "Zcash Mainnet" "TCASH_NETWORK must be" -e TCASH_NETWORK=Mainnet
# A user's own configuration naming a Zcash network: the binary itself refuses.
if output=$(docker run --rm --network none -e ZEBRAD_CONFIG=/tmp/zcash.toml --entrypoint bash "$IMAGE" -c \
  'printf "[network]\nnetwork = \"Testnet\"\n" >/tmp/zcash.toml; exec tcash-node-entrypoint start' 2>&1); then
  fail "own config on Zcash Testnet: the node started"
fi
printf '%s' "$output" | grep -q 'zcash-networks' || { printf '%s\n' "$output" | tail -n 15; fail "own config on Zcash Testnet: unexpected message"; }
echo "own config on Zcash Testnet: refused"

step "TCASH Regtest node"
docker run -d --name "$PREFIX-regtest" --network none -e TCASH_NETWORK=TcashRegtest -e HEALTH_MIN_PEERS=0 "$IMAGE" >/dev/null
wait_for_log "$PREFIX-regtest" "Opened RPC endpoint" 120
rpc "$PREFIX-regtest" 18532 getblockchaininfo '[]' | grep -q '"chain":"tcashregtest"' || fail "the Regtest node is not on tcashregtest"
echo "chain tcashregtest: ok"
docker rm -f "$PREFIX-regtest" >/dev/null

step "TCASH Testnet miner on an isolated network (mines alone from genesis); up to $MINE_TIMEOUT s"
docker volume create "$VOLUME" >/dev/null
docker network create --internal "$NETWORK" >/dev/null
run_miner() {
  docker run -d --name "$PREFIX-miner" --network "$NETWORK" -v "$VOLUME":/data \
    -e MINER_ADDRESS="$ADDRESS" -e TCASH_PEERS= -e HEALTH_MIN_PEERS=0 -e COINBASE_TAG=image-test -e SOLO_BOOTSTRAP=1 -e CHECKPOINT_SYNC=0 \
    --health-interval 5s --health-start-period 5s "$IMAGE" >/dev/null
}
run_miner
wait_for_log "$PREFIX-miner" "successfully mined a new block" "$MINE_TIMEOUT" 3
rpc "$PREFIX-miner" 18532 getblockchaininfo '[]' | grep -q '"chain":"tcashtest"' || fail "the miner is not on tcashtest"
HEIGHT=$(rpc "$PREFIX-miner" 18532 getblockcount '[]' | sed 's/.*"result":\([0-9]*\).*/\1/')
[ "$HEIGHT" -ge 3 ] || fail "height $HEIGHT after 3 mined blocks"
rpc "$PREFIX-miner" 18532 getblock '["1", 2]' | grep -q "\"$ADDRESS\"" || fail "block 1's coinbase does not pay $ADDRESS"
echo "height $HEIGHT; block 1 pays $ADDRESS: ok"
[ "$(docker exec "$PREFIX-miner" id -u)" = 10001 ] || fail "zebrad is not running as UID 10001"
[ "$(docker exec "$PREFIX-miner" stat -c %u /data/zebrad.toml)" = 10001 ] || fail "/data is not owned by UID 10001"
deadline=$(($(date +%s) + 60))
until [ "$(docker inspect --format '{{.State.Health.Status}}' "$PREFIX-miner")" = healthy ]; do
  [ "$(date +%s)" -lt "$deadline" ] || fail "the container did not become healthy"
  sleep 2
done
echo "healthcheck: healthy"

step "restart: the chain is kept in the volume"
# zebrad writes its non-finalized state backup at most every 5 s (zebra-state
# MIN_DURATION_BETWEEN_BACKUP_UPDATES) and doesn't flush it on shutdown: wait past that, so the
# newest block is on disk before the stop (found flaky on fast x86, Linux test machine T16).
sleep 10
docker stop -t 60 "$PREFIX-miner" >/dev/null
[ "$(docker inspect --format '{{.State.ExitCode}}' "$PREFIX-miner")" != 137 ] || fail "zebrad had to be killed"
docker rm "$PREFIX-miner" >/dev/null
run_miner
wait_for_log "$PREFIX-miner" "Opened RPC endpoint" 120
AFTER=$(rpc "$PREFIX-miner" 18532 getblockcount '[]' | sed 's/.*"result":\([0-9]*\).*/\1/')
[ "$AFTER" -ge "$HEIGHT" ] || fail "height $AFTER after the restart, $HEIGHT before"
echo "height $AFTER after the restart (was $HEIGHT): ok"

step "a second node syncs from the miner"
docker run -d --name "$PREFIX-node" --network "$NETWORK" -e TCASH_PEERS="$PREFIX-miner:18533" -e CHECKPOINT_SYNC=0 "$IMAGE" >/dev/null
deadline=$(($(date +%s) + 600))
until SYNCED=$(rpc "$PREFIX-node" 18532 getblockcount '[]' 2>/dev/null | sed 's/.*"result":\([0-9]*\).*/\1/') &&
  [ "${SYNCED:-0}" -ge "$HEIGHT" ] 2>/dev/null; do
  [ "$(date +%s)" -lt "$deadline" ] || { docker logs --tail 30 "$PREFIX-node"; fail "the node did not sync to height $HEIGHT"; }
  sleep 5
done
hash_at() { rpc "$1" 18532 getblockhash "[$HEIGHT]" | sed 's/.*"result":"\([0-9a-f]*\)".*/\1/'; }
[ "$(hash_at "$PREFIX-node")" = "$(hash_at "$PREFIX-miner")" ] || fail "the node and the miner disagree at height $HEIGHT"
echo "node synced to height $SYNCED; block $HEIGHT is $(hash_at "$PREFIX-node") on both: ok"
deadline=$(($(date +%s) + 90))
until [ "$(docker inspect --format '{{.State.Health.Status}}' "$PREFIX-node")" = healthy ]; do
  [ "$(date +%s)" -lt "$deadline" ] || fail "the synced node did not become healthy (it needs 1 peer)"
  sleep 3
done
echo "healthcheck with the default of 1 peer: healthy"

echo
echo PASS
