#!/usr/bin/env bash
# Tests entrypoint.sh's settings checks and the zebrad.toml it writes, without Docker or zebrad.
# Usage: docker/tcash-node/test-entrypoint.sh   (prints PASS and exits 0, or the failures)
set -uo pipefail
ENTRYPOINT=$(cd "$(dirname "$0")" && pwd)/entrypoint.sh
failures=0

# Runs the entrypoint with only the given environment, printing the configuration it would write.
config() { env -i PATH="$PATH" TCASH_NODE_PRINT_CONFIG=1 "$@" bash "$ENTRYPOINT" 2>&1; }

accepts() { # <description> <expected line> <env>...
  local description=$1 expected=$2 output
  shift 2
  if output=$(config "$@") && printf '%s\n' "$output" | grep -qxF -- "$expected"; then return; fi
  echo "FAIL (should accept): $description"; printf '%s\n' "$output" | sed 's/^/    /'
  failures=$((failures + 1))
}
refuses() { # <description> <expected error text> <env>...
  local description=$1 expected=$2 output
  shift 2
  if output=$(config "$@"); then
    echo "FAIL (should refuse): $description"; failures=$((failures + 1)); return
  fi
  if ! printf '%s\n' "$output" | grep -qF -- "$expected"; then
    echo "FAIL (wrong error): $description"; printf '%s\n' "$output" | sed 's/^/    /'
    failures=$((failures + 1))
  fi
  if printf '%s\n' "$output" | grep -q '^\['; then
    echo "FAIL (printed a configuration): $description"; failures=$((failures + 1))
  fi
}

# Addresses of the right shape. zebrad checks checksums; these tests only cover the entrypoint.
TM=TmNx5hvxWCzjG9CuDRa2Zpj69B8zDpJYfCB
T2=T2KnYMK4gEh9WdpywogPTwJxxqARHp3wbad
BECH=qpzry9x8gf2tvdw0s3jn54khce6mua7lqpzry9x8gf2tvdw0s3jn54khce6mua7l

# Defaults: Testnet, the DNS seeder, nothing advertised, no miner.
accepts "default network" 'network = "TcashTestnet"'
accepts "default seeder" 'initial_testnet_peers = ["testnet.seeder.tcash.one:18533"]'
accepts "default listener" 'listen_addr = "0.0.0.0:18533"'
accepts "advertises nothing by default" 'external_addr = "0.0.0.0:0"'
accepts "state in /data" 'cache_dir = "/data"'
accepts "RPC stays inside the container" 'listen_addr = "127.0.0.1:18532"'
accepts "health endpoint" 'min_connected_peers = 1'
if config | grep -q 'mining\|miner'; then echo "FAIL: mining configured without MINER_ADDRESS"; failures=$((failures + 1)); fi

# Mining.
accepts "transparent miner address" "miner_address = \"$TM\"" MINER_ADDRESS=$TM
accepts "miner on" 'internal_miner = true' MINER_ADDRESS=$TM
accepts "P2SH miner address" "miner_address = \"$T2\"" MINER_ADDRESS=$T2
accepts "unified miner address" "miner_address = \"tcutest1$BECH\"" MINER_ADDRESS=tcutest1$BECH
accepts "post-quantum miner address" "miner_address = \"tcpqtest1$BECH\"" MINER_ADDRESS=tcpqtest1$BECH
accepts "coinbase tag" 'extra_coinbase_data = "my rig/1"' MINER_ADDRESS=$TM COINBASE_TAG="my rig/1"
accepts "regtest unified address" "miner_address = \"tcuregtest1$BECH\"" TCASH_NETWORK=TcashRegtest MINER_ADDRESS=tcuregtest1$BECH

refuses "Zcash Testnet transparent" "is a Zcash address" MINER_ADDRESS=tmNx5hvxWCzjG9CuDRa2Zpj69B8zDpJYfCB
refuses "Zcash Mainnet transparent" "is a Zcash address" MINER_ADDRESS=t1Nx5hvxWCzjG9CuDRa2Zpj69B8zDpJYfCB
refuses "Zcash unified" "is a Zcash address" MINER_ADDRESS=utest1$BECH
refuses "Zcash shielded" "is a Zcash address" MINER_ADDRESS=zs1$BECH
refuses "TCASH Mainnet transparent" "TCASH Mainnet address" MINER_ADDRESS=T1Nx5hvxWCzjG9CuDRa2Zpj69B8zDpJYfCB
refuses "TCASH Mainnet unified" "TCASH Mainnet address" MINER_ADDRESS=tcu1$BECH
refuses "TCASH Mainnet post-quantum" "TCASH Mainnet address" MINER_ADDRESS=tcpq1$BECH
refuses "TCASH Regtest unified on Testnet" "another TCASH network" MINER_ADDRESS=tcuregtest1$BECH
refuses "TCASH Testnet unified on Regtest" "another TCASH network" TCASH_NETWORK=TcashRegtest MINER_ADDRESS=tcutest1$BECH
refuses "short transparent" "not a valid TCASH Testnet transparent address" MINER_ADDRESS=TmNx5hvx
refuses "transparent with a non-Base58 character" "not a valid TCASH Testnet transparent address" MINER_ADDRESS=TmNx5hvxWCzjG9CuDRa2Zpj69B8zDpJYf0B
refuses "unified with a non-Bech32 character" "not a valid TCASH Testnet unified address" MINER_ADDRESS=tcutest1${BECH}b
refuses "not an address" "is not a TCASH Testnet address" MINER_ADDRESS=hello
refuses "TOML injection in the address" "is not a" MINER_ADDRESS='Tm"
internal_miner = false'
refuses "TOML injection in the tag" "COINBASE_TAG may hold" MINER_ADDRESS=$TM COINBASE_TAG='a"b'
refuses "tag without a miner" "MINER_ADDRESS is not" COINBASE_TAG=x
accepts "solo bootstrap (T10a)" 'tcash_testnet_solo_bootstrap = true' MINER_ADDRESS=$TM SOLO_BOOTSTRAP=1
accepts "checkpoint sync off (T5-CKPT)" 'checkpoint_sync = false' CHECKPOINT_SYNC=0
refuses "checkpoint sync with a bad value" "CHECKPOINT_SYNC must be 1 or 0" CHECKPOINT_SYNC=no
refuses "solo bootstrap without a miner" "SOLO_BOOTSTRAP is set but MINER_ADDRESS is not" SOLO_BOOTSTRAP=1
refuses "solo bootstrap with a bad value" "SOLO_BOOTSTRAP must be 1 or 0" MINER_ADDRESS=$TM SOLO_BOOTSTRAP=yes

# Peers and addresses.
accepts "own peers" 'initial_testnet_peers = ["node1.testnet.tcash.one:18533", "203.0.113.5:18533"]' \
  TCASH_PEERS=node1.testnet.tcash.one:18533,203.0.113.5:18533
accepts "no peers" 'initial_testnet_peers = []' TCASH_PEERS=
accepts "regtest has no default peers" 'initial_testnet_peers = []' TCASH_NETWORK=TcashRegtest
accepts "regtest port" 'listen_addr = "0.0.0.0:18544"' TCASH_NETWORK=TcashRegtest
accepts "external address" 'external_addr = "203.0.113.5:18533"' EXTERNAL_ADDR=203.0.113.5:18533
accepts "health peers" 'min_connected_peers = 0' HEALTH_MIN_PEERS=0
refuses "peer without a port" "is not host:port" TCASH_PEERS=node1.testnet.tcash.one
refuses "peer with a quote" "is not host:port" TCASH_PEERS='a:1",x'
refuses "external hostname" "EXTERNAL_ADDR" EXTERNAL_ADDR=example.com:18533
refuses "RPC address" "RPC_LISTEN_ADDR" RPC_LISTEN_ADDR=localhost

# The data directory is written into zebrad.toml: only plain absolute paths (audit FC-32 (a)).
accepts "data directory" 'cache_dir = "/srv/tcash-1.data"' TCASH_DATA_DIR=/srv/tcash-1.data
NL='
'
refuses "data directory with a quote" "TCASH_DATA_DIR may contain only" TCASH_DATA_DIR='/data" #'
refuses "data directory with a newline" "TCASH_DATA_DIR may contain only" \
  TCASH_DATA_DIR="/data\"${NL}enable_cookie_auth = false #"
refuses "data directory with a space" "TCASH_DATA_DIR may contain only" TCASH_DATA_DIR="/a b"
refuses "relative data directory" "TCASH_DATA_DIR must be an absolute path" TCASH_DATA_DIR=data

# Networks this image never runs.
for network in Mainnet Testnet Regtest TcashMainnet; do
  refuses "network $network" "TCASH_NETWORK must be TcashTestnet or TcashRegtest" TCASH_NETWORK=$network
done

if [ "$failures" -eq 0 ]; then echo PASS; else echo "$failures failure(s)"; exit 1; fi
