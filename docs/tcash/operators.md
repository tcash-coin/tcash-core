# Operating TCASH nodes

How to run a TCASH node or miner. Placeholders in angle brackets (`<PUBLIC_IP>`) stand for your own values. This
guide is the generic version, with the lessons learned from running the public Testnet.

## 1. Network facts

| | Testnet (live; it will be reset when PQ3 lands, see PLAN.md) | Mainnet (not launched) |
|---|---|---|
| `network` in `zebrad.toml` | `"TcashTestnet"` | `"TcashMainnet"` (zebrad refuses to start until it has a genesis) |
| P2P port | 18533 | 8533 |
| RPC port | 18532: **localhost only** | 8532 |
| Chain name (RPC) | `tcashtest` | `tcash` |
| Genesis | `01b75ead243807526a8a7fd722bef3a50dc00992ae79169d42b05e063d2c0ac0` (since the PQ3 reset, 2026-12-04) | — |
| DNS seeder (preferred peer source) | `testnet.seeder.tcash.one:18533` (zebrad's default on TCASH Testnet, CHANGES TB9) | — (`mainnet.seeder.tcash.one:8533` at launch) |
| Fallback peers | `peers.testnet.tcash.one:18533` (or `node1`/`node2`/`node3.testnet.tcash.one:18533`) | — |

Release builds only run TCASH networks (CHANGES Z11), and **every config must set `network`**. Peers come from the
DNS seeder by default: with `network = "TcashTestnet"`, zebrad never dials Zcash's seeders and uses
`testnet.seeder.tcash.one:18533` in their place, as long as `initial_testnet_peers` is left at its default or names
the seeder (CHANGES TB1, TB9). Add `peers.testnet.tcash.one:18533` as a fallback, so a node still finds peers if the
seeder is unreachable. A list you write yourself is used exactly as written.

## 2. Build

- **Relay node:** `cargo build --release --locked -p zebrad --bin zebrad` (release features only).
- **Miner:** add `--features internal-miner`. **Never** add `zcash-networks` to a release build.
- **Build against the glibc of the machines that will run it.** For Debian 13 hosts, build in a `debian:13`
  container: install `build-essential clang libclang-dev pkg-config protobuf-compiler git curl`, install rustup with
  `--default-toolchain none`, and `rustup toolchain install` in `zebra/` picks the pinned version.
- Leave `ROCKSDB_LIB_DIR` unset, so zebrad links its bundled RocksDB and the nodes need no `librocksdb`.
- **Check every binary:**
  - `zebrad --version` shows the commit;
  - `ldd zebrad | grep rocksdb` prints nothing;
  - `network = "Testnet"` (a Zcash network) must be refused with a message naming the `zcash-networks` feature.

## 3. Relay node (`zebrad.toml`)

```toml
[network]
network = "TcashTestnet"
listen_addr = "<PUBLIC_IP>:18533"       # your public address: zebrad gossips its listen address as its own
external_addr = "<PUBLIC_IP>:18533"
# The DNS seeder first, then a fallback; or other public nodes. Never private addresses.
initial_testnet_peers = ["testnet.seeder.tcash.one:18533", "peers.testnet.tcash.one:18533"]
cache_dir = "/var/lib/zebrad"

[state]
cache_dir = "/var/lib/zebrad"
delete_old_database = false              # keep the old state on a database version change until you've resynced

[rpc]
listen_addr = "127.0.0.1:18532"          # never on a network interface; cookie auth stays on (the default)
cookie_dir = "/var/lib/zebrad"

[metrics]
endpoint_addr = "<PRIVATE_IP>:9999"      # private network only, if you scrape metrics

[health]
listen_addr = "<PRIVATE_IP>:8080"        # /healthy and /ready, private only

[tracing]
use_color = false
```

zebrad needs its metrics and health addresses to exist when it starts. If they don't yet (for example, a restored
VM with its network links down), it exits and systemd restarts it.

## 4. Miner

A miner is a node with `internal_miner = true` and a `miner_address`. Give it no public listener, and let it dial out
to public nodes:

```toml
[network]
network = "TcashTestnet"
listen_addr = "0.0.0.0:18533"            # unspecified: never gossiped (inbound P2P is closed in the firewall)
external_addr = "0.0.0.0:0"              # advertise no address at all (section 5)
initial_testnet_peers = ["testnet.seeder.tcash.one:18533", "peers.testnet.tcash.one:18533"]

[mining]
miner_address = "<MINER_ADDRESS>"
internal_miner = true
extra_coinbase_data = "<a short tag>"
```

(Same `[state]`, `[rpc]`, `[metrics]`, `[health]` and `[tracing]` as a relay node.) The internal miner keeps its
cores busy, so on a shared host give it a low CPU weight (systemd: `CPUWeight=25` in the unit, or your hypervisor's
equivalent).

By default the miner runs one solver thread. Set `internal_miner_threads = <n>` under `[mining]` to run more, one
CPU core and about 144 MB of RAM each (capped at the number of cores). All threads mine one chain: they stop as soon
as the node's tip changes, and when one thread's block is accepted the others stop too, so extra threads don't fork
the miner's own chain (CHANGES TB19).

### Miner address

Create it offline with `tools/tcash-keygen` (`new --network testnet --seed-file <file>`) on your own machine, never on
a server. The miner holds only the public address. Use the post-quantum `tcpqtest1…` address it prints (PLAN P39;
transparent, so amounts are public; an Ironwood unified address is the private option). Transparent coinbase,
`tcpq` or legacy `Tm…`, can only be spent into Ironwood (P6); `tcash-wallet` support for spending `tcpq` coins is
arriving (P36). See [mining.md](mining.md#miner-address).

A miner with no live peers waits and mines nothing (CHANGES T10a, PLAN P61 (2)), so a miner that loses its relays
stops instead of mining a fork of its own.

**Starting a new network:** start one miner alone first, with `tcash_testnet_solo_bootstrap = true` under `[mining]`
(it then mines with no peers; [mining.md](mining.md#mining-with-no-peers-tcash-testnet-only)). Add the relay nodes
once it has ~20 blocks, and start any further miner only after all nodes agree on the tip. Set the opt-in only on that
one bootstrap miner: never start two miners without peers, or they mine competing chains.

**Checkpoints (TCASH Testnet):** each release ships a list of Testnet block hashes, generated from our own synced
node at least 1,000 blocks below the tip. A new node follows only a chain through those blocks, and syncs them
without re-running transaction checks (as Zebra does on Zcash). Keep `checkpoint_sync` at its default (`true`). A
node whose saved state is on another chain stops at startup with "invalid block in state": delete its state directory
and sync again. After a Testnet reset the list goes back to the genesis block alone (reset procedure in
`zebra/zebra-utils/src/bin/tcash-genesis/INPUTS.md`), so the new chain can be mined from height 1.

**Upgrading live miners:** zebrad refuses unknown config keys, so add `tcash_testnet_solo_bootstrap` to a miner's
config only after that miner runs a zebrad with this change; an older zebrad won't start with it. Until a bootstrap
miner is upgraded and given the key, it keeps the old behaviour (mines with no peers); once upgraded without the key,
it waits for peers. Testnet has no minimum-difficulty rule: if every miner stops, blocks stop.

## 5. Peer-address hygiene

zebrad has no filter for private or loopback addresses (upstream TODO #3117). It shares with every peer:
- its own **listen** address (not `external_addr`);
- addresses it has connected to;
- addresses it has only heard about, for 3 hours.

For every inbound connection it also records a candidate made of **the connection's source IP and the port the peer
advertised**, stamped "seen now", and shares that too. So nodes that peer over a private network hand outside nodes
private addresses, and the NAT addresses of miners' hosts, where nothing listens. To avoid that, using configuration
only:
1. **P2P only on public addresses.** Relay nodes listen on, and peer with, public addresses. Never put a private
   address in `initial_testnet_peers` or `listen_addr`.
2. **Miners behind NAT advertise nothing.** Use `listen_addr = "0.0.0.0:18533"` and `external_addr = "0.0.0.0:0"`, so
   every candidate a relay builds for them has an unspecified IP or port 0 and is dropped.
3. **Miners accept no inbound P2P** (section 6).
4. **After changing this on a running network, clear every node's peer cache** (`<cache_dir>/network/*.peers`)
   during one coordinated restart. A rolling restart lets not-yet-restarted nodes reseed the others.
5. **Several nodes behind one public IP.** A node keeps at most `max_connections_per_ip` peers from one IP address
   (IPv6: one `/64`) and drops any further peer from it right after the handshake. The default is 8 on TCASH networks
   (Zcash networks keep 1), so a few miners behind one NAT can all peer with the same relay. The total number of peers
   stays bounded by `peerset_initial_target_size`. If an older `zebrad generate` wrote `max_connections_per_ip = 1`
   into your config, delete that line to get the default. Each such drop is logged (at most once a minute, with a
   count: "dropped handshaked peers whose IP address already has the maximum number of connections") and counted in
   `zcash_net_connection_outcomes_total{stage="peer_set",outcome="per_ip_limit"}`.

Metrics, health, SSH and RPC aren't P2P and never enter gossip.

## 6. Firewall (nftables, default deny)

```
#!/usr/sbin/nft -f
flush ruleset
table inet filter {
  chain input {
    type filter hook input priority 0; policy drop;
    ct state established,related accept
    ct state invalid drop
    iif lo accept
    meta l4proto { icmp, ipv6-icmp } accept
    tcp dport 18533 accept                                         # relay nodes only: public P2P
    ip saddr <PRIVATE_NET> tcp dport { 22, 8080, 9100, 9999 } accept   # SSH, health, metrics: private only
  }
  chain forward { type filter hook forward priority 0; policy drop; }
  chain output  { type filter hook output priority 0; policy accept; }
}
```

- **Miners:** drop the `18533` line entirely, and never allow 18533 from the private network either.
- **Ports that must never be public:** 18532 (RPC; 8532 on Mainnet), 18530 (indexer gRPC; 8530 on Mainnet), 9999 (metrics), 9100 (node exporter),
  8080 (health).
- **Install the firewall before anything else listens:** at first boot (e.g. cloud-init vendor data), and open
  18533 on relay nodes only once they're set up.

## 7. systemd unit

```ini
[Unit]
Description=TCASH zebrad
Wants=network-online.target
After=network-online.target

[Service]
User=zebrad
Group=zebrad
ExecStart=/usr/local/bin/zebrad -c /etc/zebrad/zebrad.toml start
Restart=on-failure
RestartSec=15
TimeoutStopSec=120
LimitNOFILE=65536
NoNewPrivileges=true
PrivateTmp=true
PrivateDevices=true
ProtectSystem=strict
ProtectHome=true
ReadWritePaths=/var/lib/zebrad
ProtectKernelTunables=true
ProtectKernelModules=true
ProtectControlGroups=true
RestrictSUIDSGID=true
CapabilityBoundingSet=

[Install]
WantedBy=multi-user.target
```

Run zebrad as its own system user with `/var/lib/zebrad` as its only writable path.

## 8. Monitoring, backups, upgrades

- **Monitoring:** scrape `:9999` (zebrad) and `:9100` (node exporter) over the private network. Use Zebra's alert
  rules (`zebra/docker/observability/prometheus/rules/zebra_alerts.yml`) plus alerts for no new block in 5 minutes,
  nodes diverging by more than 5 blocks, fewer than 2 peers, and disks over 80%.
- **Backups:** back up one node's state daily (a VM snapshot backup, or stop zebrad and tar
  `/var/lib/zebrad/state`). Keep a copy off the hosts, and test a restore. When the network is young, every copy of
  the chain may sit on hardware you control.
- **Upgrades:** roll through relay nodes one at a time and miners last, keeping the previous binary for rollback.
  A release that changes consensus rules is upgraded on all nodes together, at an announced time.

## 9. Security checklist

- RPC on `127.0.0.1` only, with cookie auth. Metrics and health on private addresses only. Default-deny firewall.
- One role per VM: relay nodes, miners, seeders and web are separate machines.
- No spending keys or seeds on any server; miners hold only a public address.
- SSH by key only, with no root login and no password login, and only from the private network.
- Unattended security updates. Rebuild a compromised VM from scratch, never clean it in place.

The website's network stats (`/api/testnet/stats.json` and the live WebSocket) are described in
[`infra/stats/README.md`](../../infra/stats/README.md).

The Testnet faucet is described in [`infra/faucet/README.md`](../../infra/faucet/README.md). It is the one exception
to "no spending keys on any server": its `tcash-wallet` is a hot wallet, so give it its own VM, keep only faucet
funds in it (fund it by mining to its address), and keep its RPC on `127.0.0.1`.

## 10. Block explorer

The explorer is `infra/explorer/` (`tcash-explorer`, PLAN P35). It is a read-only web server over one synced zebrad's
RPC, with no database. Run it on a web VM (one role per VM, §9) next to a non-mining relay zebrad, or with that zebrad
reachable over the private network, behind a TLS reverse proxy that is the only thing open to the internet. Give it a
static RPC credential (`rpc_user` with `rpc_password_file`), not zebrad's cookie, unless it runs as zebrad's own user.
Build, configuration, the systemd unit and the proxy example are in `infra/explorer/README.md`.
