#!/usr/bin/env bash
# Entrypoint of the `tcash-node` image: zebrad on TCASH Testnet, configured by environment.
#
#   MINER_ADDRESS    a TCASH Testnet address. When set, the built-in CPU miner is on.
#   TCASH_PEERS      comma-separated host:port list. Default: the Testnet DNS seeder,
#                    testnet.seeder.tcash.one:18533. Empty: no peers (a miner then waits for peers and never mines).
#   EXTERNAL_ADDR    public <ip>:<port> to advertise, for a node whose P2P port is reachable from
#                    the internet. Default: advertise nothing (right for a node behind NAT).
#   COINBASE_TAG     optional short text for mined blocks' coinbase (letters, digits, " ._/-").
#   SOLO_BOOTSTRAP   1: the miner mines even with no peers (PLAN P61 (2), CHANGES T10a). Only for the
#                    project's bootstrap miners and isolated test networks: a node that mines alone
#                    shows coins that don't exist on the real Testnet. Needs MINER_ADDRESS. Default:
#                    off (a miner waits for peers).
#   CHECKPOINT_SYNC  0: don't use the built-in Testnet checkpoints (CHANGES T5-CKPT): every block is
#                    fully verified, and the node can follow or mine a chain other than the public
#                    Testnet (an isolated test network). Default: 1.
#   RPC_LISTEN_ADDR  default 127.0.0.1:18532 (inside the container only; cookie auth stays on).
#   HEALTH_MIN_PEERS peers needed for the container to report healthy. Default 1.
#   ZEBRAD_CONFIG    path of your own zebrad.toml. Everything above is then ignored.
#   TCASH_NETWORK    TcashTestnet (default) or TcashRegtest (local testing).
#   TCASH_DATA_DIR   the data directory, default /data (the volume). An absolute path of
#                    letters, digits and "._/-" only: it is written into zebrad.toml.
#
# The generated configuration is written to /data/zebrad.toml at every start. Bash 3.2 compatible,
# so test-entrypoint.sh also runs on macOS.
set -euo pipefail

DATA_DIR=${TCASH_DATA_DIR:-/data}
NETWORK=${TCASH_NETWORK:-TcashTestnet}
DEFAULT_TESTNET_PEERS=testnet.seeder.tcash.one:18533

die() {
  echo "tcash-node: ERROR: $*" >&2
  exit 64
}

# It goes into zebrad.toml three times (audit FC-32 (a)): nothing that could end the string.
case "$DATA_DIR" in
  /*) ;;
  *) die "TCASH_DATA_DIR must be an absolute path" ;;
esac
case "$DATA_DIR" in
  *[!A-Za-z0-9._/-]*) die "TCASH_DATA_DIR may contain only letters, digits and ._/-" ;;
esac

# Anything that isn't a zebrad argument runs as given, e.g. `docker run -it ... bash`.
case "${1:-start}" in
  start | -*) ;;
  zebrad) shift ;;
  *) exec "$@" ;;
esac

case "$NETWORK" in
  TcashTestnet) P2P_PORT=18533 UNIFIED_HRP=tcutest PQ_HRP=tcpqtest NETWORK_NAME="TCASH Testnet" ;;
  TcashRegtest) P2P_PORT=18544 UNIFIED_HRP=tcuregtest PQ_HRP=tcpqregtest NETWORK_NAME="TCASH Regtest" ;;
  *) die "TCASH_NETWORK must be TcashTestnet or TcashRegtest, not '$NETWORK'. TCASH Mainnet has not launched, and this image never runs Zcash networks." ;;
esac

# Refuses anything that isn't shaped like a TCASH address of this network, with a hint for the
# usual mistakes. zebrad then checks the address fully (checksum and receivers) and refuses to
# start if it can't mine to it (CHANGES Z13).
check_miner_address() {
  local address=$1 base58='^[1-9A-HJ-NP-Za-km-z]+$' bech32='^[02-9ac-hj-np-z]+$'
  case "$address" in
    Tm* | T2*)
      [ ${#address} -eq 35 ] && [[ $address =~ $base58 ]] ||
        die "MINER_ADDRESS '$address' is not a valid $NETWORK_NAME transparent address (35 Base58 characters starting with Tm)."
      ;;
    "${UNIFIED_HRP}1"*)
      local data=${address#"${UNIFIED_HRP}1"}
      [ ${#data} -ge 40 ] && [[ $data =~ $bech32 ]] ||
        die "MINER_ADDRESS '$address' is not a valid $NETWORK_NAME unified address."
      ;;
    "${PQ_HRP}1"*)
      local data=${address#"${PQ_HRP}1"}
      [ ${#data} -ge 40 ] && [[ $data =~ $bech32 ]] ||
        die "MINER_ADDRESS '$address' is not a valid $NETWORK_NAME post-quantum address."
      ;;
    T1* | T3* | tcu1* | tcpq1*)
      die "MINER_ADDRESS '$address' is a TCASH Mainnet address. This node runs $NETWORK_NAME: create an address with 'tcash-keygen new --network testnet'."
      ;;
    tcutest1* | tcuregtest1* | tcpqtest1* | tcpqregtest1*)
      die "MINER_ADDRESS '$address' is for another TCASH network. This node runs $NETWORK_NAME."
      ;;
    t1* | t3* | tm* | t2* | u1* | utest1* | uregtest1* | zs1* | ztestsapling1* | tex1* | textest1*)
      die "MINER_ADDRESS '$address' is a Zcash address. TCASH has its own addresses: a $NETWORK_NAME address starts with Tm or ${UNIFIED_HRP}1."
      ;;
    *)
      die "MINER_ADDRESS '$address' is not a $NETWORK_NAME address. It must start with Tm (transparent), ${UNIFIED_HRP}1 (unified) or ${PQ_HRP}1 (post-quantum)."
      ;;
  esac
}

socket_addr='^([0-9]{1,3}(\.[0-9]{1,3}){3}|\[[0-9a-fA-F:]+\]):[0-9]{1,5}$'

generate_config() {
  local peers=${TCASH_PEERS-} peer peer_list="" external_addr=${EXTERNAL_ADDR:-0.0.0.0:0}
  local rpc_addr=${RPC_LISTEN_ADDR:-127.0.0.1:18532} min_peers=${HEALTH_MIN_PEERS:-1}

  if [ "$NETWORK" = TcashTestnet ] && [ -z "${TCASH_PEERS+set}" ]; then peers=$DEFAULT_TESTNET_PEERS; fi
  local IFS=','
  for peer in $peers; do
    [[ $peer =~ ^[A-Za-z0-9.-]+:[0-9]{1,5}$ || $peer =~ $socket_addr ]] ||
      die "TCASH_PEERS entry '$peer' is not host:port."
    peer_list="${peer_list}${peer_list:+, }\"$peer\""
  done
  unset IFS

  [[ $external_addr =~ $socket_addr ]] || die "EXTERNAL_ADDR '$external_addr' is not <ip>:<port>."
  [[ $rpc_addr =~ $socket_addr ]] || die "RPC_LISTEN_ADDR '$rpc_addr' is not <ip>:<port>."
  [[ $min_peers =~ ^[0-9]+$ ]] || die "HEALTH_MIN_PEERS '$min_peers' is not a number."

  cat <<TOML
# Written by the tcash-node entrypoint at every start. Changes made here are lost: set the
# container's environment variables instead, or mount your own file and set ZEBRAD_CONFIG.
[network]
network = "$NETWORK"
listen_addr = "0.0.0.0:$P2P_PORT"
external_addr = "$external_addr"
initial_testnet_peers = [$peer_list]
cache_dir = "$DATA_DIR"

[state]
cache_dir = "$DATA_DIR"

[rpc]
listen_addr = "$rpc_addr"
cookie_dir = "$DATA_DIR"

[health]
listen_addr = "127.0.0.1:8080"
min_connected_peers = $min_peers

[tracing]
use_color = false
TOML

  if [ -n "${MINER_ADDRESS:-}" ]; then
    check_miner_address "$MINER_ADDRESS"
    local tag=${COINBASE_TAG:-}
    [[ $tag =~ ^[A-Za-z0-9\ ._/-]{0,40}$ ]] ||
      die "COINBASE_TAG may hold up to 40 letters, digits, spaces and . _ / - only."
    cat <<TOML

[mining]
miner_address = "$MINER_ADDRESS"
internal_miner = true
TOML
    if [ -n "$tag" ]; then echo "extra_coinbase_data = \"$tag\""; fi
    case "${SOLO_BOOTSTRAP:-}" in
      "" | 0) ;;
      1) echo "tcash_testnet_solo_bootstrap = true" ;;
      *) die "SOLO_BOOTSTRAP must be 1 or 0, not '$SOLO_BOOTSTRAP'." ;;
    esac
  elif [ -n "${COINBASE_TAG:-}" ]; then
    die "COINBASE_TAG is set but MINER_ADDRESS is not."
  elif [ "${SOLO_BOOTSTRAP:-0}" != 0 ]; then
    die "SOLO_BOOTSTRAP is set but MINER_ADDRESS is not."
  fi
  case "${CHECKPOINT_SYNC:-1}" in
    1) ;;
    0) printf '\n[consensus]\ncheckpoint_sync = false\n' ;;
    *) die "CHECKPOINT_SYNC must be 1 or 0, not '$CHECKPOINT_SYNC'." ;;
  esac
}

if [ -n "${ZEBRAD_CONFIG:-}" ]; then
  [ -r "$ZEBRAD_CONFIG" ] || die "ZEBRAD_CONFIG '$ZEBRAD_CONFIG' can't be read."
  CONFIG=$ZEBRAD_CONFIG
  echo "tcash-node: using your configuration $CONFIG (environment settings are ignored)" >&2
else
  # Generate before touching the disk, so a bad setting stops here.
  CONFIG_TEXT=$(generate_config)
  if [ -n "${TCASH_NODE_PRINT_CONFIG:-}" ]; then
    printf '%s\n' "$CONFIG_TEXT"
    exit 0
  fi
  [ -d "$DATA_DIR" ] && [ -w "$DATA_DIR" ] ||
    die "$DATA_DIR is not writable by user $(id -u):$(id -g). Use a Docker volume (-v tcash-data:/data), or give that user the directory you mount."
  CONFIG=$DATA_DIR/zebrad.toml
  printf '%s\n' "$CONFIG_TEXT" >"$CONFIG"
  if [ -n "${MINER_ADDRESS:-}" ]; then
    echo "tcash-node: $NETWORK_NAME node, mining to $MINER_ADDRESS" >&2
  else
    echo "tcash-node: $NETWORK_NAME node, not mining (set MINER_ADDRESS to mine)" >&2
  fi
fi

exec zebrad -c "$CONFIG" "${@:-start}"
