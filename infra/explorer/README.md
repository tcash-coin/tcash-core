# tcash-explorer

A read-only block explorer for TCASH. It reads one `zebrad` over JSON-RPC and serves plain HTML
pages (no JavaScript) and a JSON API. With `--db` it also keeps its own SQLite index, which serves
the v2 API and live WebSocket feed ([API.md](API.md)) that the v2 front end (in the website repo)
and the website's homepage read. It has no dependency on Zebra or librustzcash crates.

- **Pages:** home (tip, difficulty, supply, value pools, latest blocks), block (by height or
  hash), transaction, transparent (`T…`) and PQ3 (`tcpq…`) address pages, and search.
- **TCASH-native:** amounts in TCSH with 8 decimals. Ironwood is TCASH's shielded pool (Halo 2,
  no trusted setup); only active pools are listed. Transactions list their PQ3
  inputs and outputs (`vpqin`/`vpqout`) with algorithm and key hash.
- **Private by design:** for Ironwood, a transaction page shows only the action count and the
  public value balance. Note data and amounts are never shown.
- **Refuses** Zcash addresses, addresses of other TCASH networks, unified/TEX addresses and
  viewing keys (which have no public balance), and legacy-prefix `tcs…` addresses. These are checked locally
  and never sent to the node.

## Build

```sh
cd infra/explorer
cargo build --release --locked      # binary: target/release/tcash-explorer
```

This is a standalone crate with its own `Cargo.lock`, not part of the Zebra workspace. It needs
Rust 1.85 or later.

## The node it reads

Use a TCASH `zebrad` that is fully synced. It can be a relay node, but not a miner. Keep its
RPC on loopback. The explorer uses only these RPC methods: `getblockchaininfo`, `getblockcount`,
`getblock`, `getrawtransaction`, `getrawmempool`, `getaddressbalance`, `getaddresstxids`,
`getaddressutxos` and `validateaddress`; with `--db`, the indexer also uses `getbestblockhash`,
`getblockhash` and `getblocksubsidy` (and `getblock <h> 2`, `getrawmempool true`). Zebra always keeps the address index these calls need,
including `tcpq` addresses.

```toml
# zebrad.toml (excerpt)
[rpc]
listen_addr = "127.0.0.1:18532"     # TCASH Testnet; Mainnet 8532
# Either keep the default cookie auth and run the explorer as zebrad's user, or (recommended
# when they run as separate users) give the explorer a static credential:
rpc_user = "explorer"
rpc_password_file = "/etc/zebrad/rpc-password"   # mode 0640, group readable by the explorer
```

At startup the explorer asks for `getblockchaininfo.chain`. It serves only `tcash`, `tcashtest`
or `tcashregtest`, and exits on any other chain. While zebrad is unreachable it waits and
retries.

## Configuration

Every flag can also be set as an environment variable (`tcash-explorer --help`).

| Flag | Env | Default | |
|---|---|---|---|
| `--listen` | `EXPLORER_LISTEN` | `127.0.0.1:8540` | Keep it on loopback, behind a TLS reverse proxy |
| `--rpc-url` | `EXPLORER_RPC_URL` | `http://127.0.0.1:18532` | zebrad's RPC |
| `--rpc-cookie-file` | `EXPLORER_RPC_COOKIE_FILE` | none | zebrad's `.cookie`, re-read on every call |
| `--rpc-user` + `--rpc-password-file` | `EXPLORER_RPC_USER`, `EXPLORER_RPC_PASSWORD_FILE` | none | Static credentials, matching zebrad's `rpc_user`/`rpc_password_file`. The password can instead be in `EXPLORER_RPC_PASSWORD` (environment only: there is no flag, since arguments show in the process list). The password and cookie files must not be accessible to other users (group access is fine) |
| `--rpc-timeout-secs` | `EXPLORER_RPC_TIMEOUT` | 10 | Per RPC call |
| `--max-rpc-response-mib` | `EXPLORER_MAX_RPC_RESPONSE_MIB` | 64 | Larger answers are refused |
| `--cache-entries` | `EXPLORER_CACHE_ENTRIES` | 4096 | In-memory LRU of RPC answers |
| `--cache-mib` | `EXPLORER_CACHE_MIB` | 32 | Bytes of cached RPC answers (as received); larger answers than a quarter of it aren't cached |
| `--rpc-max-in-flight` | `EXPLORER_RPC_MAX_IN_FLIGHT` | 8 | RPC calls sent to zebrad at once by the v1 pages and API; concurrent identical calls are made once |
| `--request-timeout-secs` | `EXPLORER_REQUEST_TIMEOUT` | 20 | Per HTTP request, including the wait for a free slot (503 after) |
| `--max-concurrent-requests` | `EXPLORER_MAX_CONCURRENT_REQUESTS` | 64 | Requests served at once |
| `--max-rpc-requests` | `EXPLORER_MAX_RPC_REQUESTS` | 16 | Of those, requests to the RPC-backed v1 pages and `/api/v1` (v1 address pages come from the index when it is at the node's tip) |
| `--max-connections` | `EXPLORER_MAX_CONNECTIONS` | 2048 | Open client connections, live feed included; more wait in the backlog |
| `--db` | `EXPLORER_DB` | none | The SQLite index file (created if missing). Enables v2: the indexer, `/api/v2` and the live feed. Without it only v1 is served |
| `--db-readers` | `EXPLORER_DB_READERS` | 4 | Read connections to the index |
| `--index-poll-ms` | `EXPLORER_INDEX_POLL_MS` | 1000 | How often the indexer checks zebrad's tip |
| `--mempool-poll-ms` | `EXPLORER_MEMPOOL_POLL_MS` | 2000 | How often the indexer polls zebrad's mempool |
| `--ws-max-connections` | `EXPLORER_WS_MAX_CONNECTIONS` | 1000 | Live feed sockets at once (more get 503) |
| `--ws-max-per-client` | `EXPLORER_WS_MAX_PER_CLIENT` | 16 | Live feed sockets per client address (IPv4, IPv6 /64; more get 429) |
| `--trusted-proxy` | `EXPLORER_TRUSTED_PROXY` | `127.0.0.0/8,::1` | Reverse proxies (addresses or networks; repeatable, comma-separated in the env) whose `X-Forwarded-For` names the client |
| `--ws-allowed-origin` | `EXPLORER_WS_ALLOWED_ORIGIN` | any | Origins allowed to open the live feed (repeatable; comma-separated in the env). Set it to the front end's origin in production |
| `--stats-interval-secs` | `EXPLORER_STATS_INTERVAL` | 15 | How often the live feed sends stats between blocks |

Logging uses `RUST_LOG` (default `tcash_explorer=info`). Node errors are logged and never shown
to visitors.

## JSON API

The v2 API and the live WebSocket feed (the contract for the v2 front end) are specified in
[API.md](API.md). v1, below, stays unchanged.

All endpoints are read-only `GET`. Amounts are integers in zatoshi (1 TCSH = 100,000,000
zatoshi).

| Endpoint | |
|---|---|
| `/api/v1/status` | Network, tip, difficulty, supply, NSM balance, value pools, mempool size, latest 10 blocks |
| `/api/v1/block/{height-or-hash}` | Block header fields and a summary of each transaction |
| `/api/v1/tx/{txid}` | Inputs, outputs, PQ3 inputs/outputs, Ironwood action count and value balance, fee |
| `/api/v1/address/{address}?page=N` | Balance, received, transaction ids (newest first, 50 per page), unspent outputs (newest 100) |

Errors are JSON `{"error": "..."}`, with status 400 (refused input), 404 (not found) or 502
(node unavailable).

With `--db`, v1's blocks (`/api/v1/status` `latest_blocks`, `/api/v1/block/…`) also carry `first_seen`: when the
index first saw the block at the node's tip (Unix seconds), or `null` (no index, or the block was indexed while
catching up). The HTML pages show a block's age from it ("12 s ago"), or from its header time, marked as such, when
it is unknown; the header time is still shown.

## Deploying

The public layout is one small VM or container: the explorer, a reverse proxy that terminates
TLS, and a synced zebrad. The zebrad can be on the same machine or reachable over a private
network. The explorer needs about 1 vCPU and 256 MB of RAM (512 MB with the index). The index
grows with the chain: plan on roughly 1 KB per transaction output, on local SSD. zebrad's own
requirements are in `docs/tcash/operators.md`.

1. Build on the deploy host, or copy a release build: `install -m 0755 target/release/tcash-explorer /usr/local/bin/`.
2. Create a system user: `useradd --system --no-create-home --shell /usr/sbin/nologin explorer`.
3. Give it the RPC credential: add `explorer` to the group that can read
   `/etc/zebrad/rpc-password`, or run it with zebrad's cookie file (see above).
4. Install the systemd unit below and start it with `systemctl enable --now tcash-explorer`.
5. Put a TLS reverse proxy in front of it (example below). Allow only 80/443 inbound and never
   expose 8540 or zebrad's RPC port.
6. Check `https://<explorer-domain>/api/v1/status`: its `tip_height` must match
   `getblockcount` on two independent nodes.

```ini
# /etc/systemd/system/tcash-explorer.service
[Unit]
Description=TCASH block explorer
Wants=network-online.target
After=network-online.target zebrad.service

[Service]
User=explorer
Group=explorer
Environment=EXPLORER_LISTEN=127.0.0.1:8540
Environment=EXPLORER_RPC_URL=http://127.0.0.1:18532
Environment=EXPLORER_RPC_USER=explorer
Environment=EXPLORER_RPC_PASSWORD_FILE=/etc/zebrad/rpc-password
Environment=EXPLORER_DB=/var/lib/tcash-explorer/index.sqlite
# Only the front end's pages may open the live feed:
Environment=EXPLORER_WS_ALLOWED_ORIGIN=https://<explorer-domain>
StateDirectory=tcash-explorer
ExecStart=/usr/local/bin/tcash-explorer
Restart=on-failure
RestartSec=5
NoNewPrivileges=true
PrivateTmp=true
PrivateDevices=true
ProtectSystem=strict
ProtectHome=true
ProtectKernelTunables=true
ProtectKernelModules=true
ProtectControlGroups=true
RestrictSUIDSGID=true
RestrictAddressFamilies=AF_INET AF_INET6
CapabilityBoundingSet=
MemoryMax=1G

[Install]
WantedBy=multi-user.target
```

```caddyfile
# /etc/caddy/Caddyfile: automatic TLS; replace the placeholder with the real name
<explorer-domain> {
    encode gzip
    reverse_proxy 127.0.0.1:8540
}
```

Rate limiting: the explorer limits concurrency but not per-client request rates. Add a per-IP
limit at the proxy or CDN if the site is attacked.

Caddy's `reverse_proxy` passes the WebSocket (`/api/v2/live`) through as is. Behind another proxy,
forward the `Upgrade`/`Connection` headers and allow long-lived connections.

Upgrades: replace the binary and restart. The index resumes where it stopped (and first checks
the node still has its tip, rolling back if not). It needs no backup: deleting the file makes
the explorer rebuild it from genesis. A new schema version refuses an old index with a message;
delete it then. After a Testnet reset, point it at a node on the new chain and delete the index
(it refuses an index of another chain, and a reset chain's genesis differs).

## Tests

```sh
cd infra/explorer && cargo test --locked
# End to end against real release binaries, on TCASH Regtest:
tools/explorer-tcash-regtest-e2e.sh zebra/target/release/zebrad infra/explorer/target/release/tcash-explorer
```

`tests/indexer.rs`, `tests/api_v2.rs`, `tests/live.rs` and `tests/api_contract.rs` run the
indexer, the v2 API and the live feed against a programmable mock zebrad (`tests/common`), including
reorgs and restarts; the contract test holds every example in API.md to the real responses.
`tests/http.rs` replays zebrad answers recorded from a TCASH Regtest node
(`tests/fixtures/regtest.json`). To regenerate them, run `tests/fixtures/capture.sh <rpc-port>`
against a fresh Regtest zebrad with cookie auth off.

## Licence

MIT OR Apache-2.0, like Zebra.
