# Network stats for the website (`https://www.tcash.one/api/testnet/stats.json`)

The website's live network panel reads one
aggregate-only JSON file from its own domain, and gets new blocks pushed over a WebSocket. This directory holds the
code. The team's deployment specifics are kept in its operations documentation.

```
A Testnet relay node (one VM)
   zebrad RPC on 127.0.0.1:18532, cookie auth (never on a network interface)
      ▲  getblockchaininfo, getblockcount, getbestblockhash, getblock <tip> 1, getnetworksolps, getblocksubsidy
   tcash-stats-collector (systemd, sandboxed): checks the tip every 2 s; on a new block pushes at once,
   │                                           otherwise every 15 s
   │  HTTPS PUT, bearer token
   ▼
Cloudflare Worker "tcash-stats" (routes <host>/api/testnet/* on the apex and www)
   ├──▶ R2 bucket, key testnet/stats.json  ──▶ GET stats.json (edge-cached 10 s): first paint, clock offset, fallback
   └──▶ Durable Object "LiveStats" (one, global)  ──WebSocket──▶ open pages (GET /api/testnet/live)
```

Why this shape:
- **No new VM and no new port.** The node RPC never leaves `127.0.0.1` and uses zebrad's own cookie, so no RPC
  credential exists.
- **One narrow credential.** The only one is a push token that can replace this one file, and the Worker validates
  each push strictly.
- **History of the design:** the first version read RPC across the private network with a static, full-RPC login.
  An independent audit flagged that (FA-08), and the collector moved onto the node.

## Collector (`collector/`)

`tcash-stats-collector.py` uses only the Python standard library, so there's nothing to install on the node.
- **Amounts** are built from the RPC's integer base units (`chainValueZat`), formatted as 8-decimal strings, never
  floats. The reward comes from `getblocksubsidy` (a float with ≤ 8 decimals), rounded to base units.
- **Timing:** every 2 s (`TCASH_STATS_TIP_POLL_S`) one cheap `getbestblockhash` call. When the tip changes, the full
  collect and push run at once, and a new block reaches open pages about 1–2 s later (measured 1.2–2.2 s).
  Otherwise the file is refreshed every 15 s (`TCASH_STATS_INTERVAL_S`). A failed push is retried at the next check.
- **`tip.seen`:** Unix seconds when this collector first saw that tip hash. Block header times arrive 10–100 s old
  (miners keep the timestamp from when they started work), so "last block N s ago" should use `seen`. After a
  collector restart the current tip's arrival is unknown, so `seen` is left out until the first new block.
- **History:** one `[unix_time, value]` sample of hashrate (sol/s) and difficulty per 5 minutes, for 24 hours (≤ 288
  points each). It's kept in `history.json` so restarts don't lose it.
- **Writes** go to a temp file, then fsync, then rename, so a reader never sees a partial file.
- **Failures** are logged (first, then every 20th) and the loop keeps going. The last good file stays published; its
  `updated` field shows its age. On a VM without IPv6, Python reports a failed IPv4 attempt as the IPv6 fallback's
  `Network is unreachable`; that message doesn't mean IPv6 is the problem.

Installed on the node as:

| Path | What |
|---|---|
| `/usr/local/lib/tcash-stats/tcash-stats-collector.py` | the script |
| `/etc/systemd/system/tcash-stats-collector.service` | the unit ([`collector/tcash-stats-collector.service`](collector/tcash-stats-collector.service)): runs as `zebrad`, because zebrad writes its cookie `0600`. The sandbox (`ProtectSystem=strict`, syscall and address-family filters, no capabilities) keeps `/var/lib/zebrad` read-only for it. `systemd-analyze security`: 1.7 "OK" |
| `/etc/tcash-stats/collector.env` | settings, from [`collector/collector.env.example`](collector/collector.env.example) |
| `/etc/tcash-stats/push-token` | the only secret, `0640 root:zebrad` |
| `/var/lib/tcash-stats/stats.json`, `history.json` | output and history |

One-off run, for testing:
```bash
sudo -u zebrad env $(grep -v '^#' /etc/tcash-stats/collector.env | xargs) \
  python3 -I /usr/local/lib/tcash-stats/tcash-stats-collector.py --once
```

The node keeps zebrad's default RPC settings (`listen_addr = "127.0.0.1:18532"`, cookie auth). The collector reads
`/var/lib/zebrad/.cookie` every round, so a zebrad restart, which writes a new cookie, needs nothing. Trade-off: as the
same Unix user, the collector could signal zebrad. That's far less exposure than an RPC login on the network.

## Worker (`worker/`)

| Request | Result |
|---|---|
| `GET /api/testnet/live` with `Upgrade: websocket` | live updates (below). `426` without the upgrade; `403` unless `Origin` is `https://www.tcash.one` or `https://tcash.one`; `503` beyond 2,000 open sockets (pages then poll) |
| `GET`/`HEAD /api/testnet/stats.json` | the latest file, edge-cached 10 s per hostname with the query string ignored (`caches.default`, so repeats don't read R2). `Cache-Control: public, max-age=10`, `ETag`, `Last-Modified`; `503` until the first push |
| `PUT /api/testnet/stats.json` with `Authorization: Bearer <PUSH_TOKEN>` | `204` if the body passes [`src/validate.js`](worker/src/validate.js). The Worker stores its own re-serialization of the validated value, never the raw bytes, drops the local cached copy, and broadcasts to live sockets |
| invalid body: not UTF-8 JSON, not an object, or failing the schema | `400` with the reason. The schema: exact keys at every level (`tip.seen` optional), integer ranges, 64-hex hashes, 8-decimal amount strings ≤ 21M, fixed `supply.max`/`target_spacing_s`/`coins_created`, `halving.next_height` > tip, and ≤ 300 time-ordered `[unix_time, number]` history points (audit FA-09) |
| body > 64 KiB, counted in bytes | `413` |
| wrong or missing token | `401` |
| more than ~50 requests per 10 s from one IP to `/api/` | `429` for 10 s (a zone rate-limiting rule on `/api/`, counted per IP and data centre) |
| any other path under the route | `404` |
| any other method | `405` |

### Live updates (`GET /api/testnet/live`, Durable Object `LiveStats`, `worker/src/live.js`)

- **One global object**, SQLite-backed so it runs on the Workers Free plan, using the WebSocket Hibernation API.
  Idle sockets cost no duration.
- **On connect** it sends the latest `stats.json` as one text frame: exactly the bytes `GET` returns, no envelope.
  The copy comes from its own storage, or from R2 the first time.
- **After every accepted PUT** the Worker writes R2 first, then asks the object to broadcast. Every socket gets the
  same bytes as one text frame, so a page that then GETs `stats.json` sees the same file.
- **Clients never need to send anything.** `ctx.setWebSocketAutoResponse("ping" → "pong")` answers keepalives
  without waking the object. Any other message closes that socket with `1008`.
- **Limits and privacy:** at most 2,000 sockets. Aggregates only: nothing about clients is logged or stored.

Same origin, so no CORS headers. **Tests:** `npm test` runs Node's built-in test runner with no extra packages. There
are 50 tests, with in-memory stand-ins for R2, the edge cache, `timingSafeEqual` and the Durable Object's sockets and
storage, and the fixture is a real `stats.json`. Run them before every deploy.

**Deploy** with the pinned wrangler. The config has no account or zone IDs: `account_id` comes from the environment
and routes use `zone_name`.

```bash
cd infra/stats/worker && npm ci && npm test
export WRANGLER_SEND_METRICS=false CLOUDFLARE_ACCOUNT_ID=<account id> CLOUDFLARE_API_TOKEN=<token with Workers, routes and R2 rights>
npx wrangler deploy
# Set or rotate the push token: write the new one to the collector's push-token file, then
tr -d '\n' < NEW_TOKEN_FILE | npx wrangler secret put PUSH_TOKEN
```

`cf deploy` (Cloudflare's newer CLI) needs a `cloudflare.config.ts`, so this project uses `wrangler deploy` directly.

## Costs

The free tiers cover this.
- **R2:** one write per push, about 5,800/day from the 15 s refresh plus one per block (3,456/day at the 25 s
  target), well under the 1M/month free allowance. The edge cache means GETs rarely read R2.
- **Durable Object:** one request per WebSocket connect and one per broadcast. Keepalive pings are auto-answered and
  don't count; outgoing frames are free.
- **Worker invocations:** every GET still runs the Worker. Route Workers run before Cloudflare's cache, so
  `caches.default` saves R2 reads and latency but not invocations, and the free plan allows 100k a day.
  - A polling tab costs one every 15–30 s, roughly 20–30 visitors around the clock.
  - A tab with a live socket costs one request to connect, and each broadcast is shared by every socket, which is
    what lets the free plan carry many more visitors.
  - Past 100k a day the Worker, including the collector's PUT, fails until the daily reset. The rate limit stops
    one client exhausting it. If the site gets busier, move to Workers Paid ($5/month, 10M requests).

## Mainnet later

- Add `"/api/mainnet/stats.json": "mainnet"` to `NETWORKS` and `"/api/mainnet/live": "mainnet"` to `LIVE` in
  `worker/src/index.js`, and routes for `/api/mainnet/*`. The Durable Object is per network: it's named after the
  network.
- Run a second collector instance on a Mainnet node: `TCASH_STATS_NETWORK=mainnet`, its own state directory, and
  its own push token if wanted.
