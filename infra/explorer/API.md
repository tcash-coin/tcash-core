# TCASH Explorer API (v2)

This is the contract between the explorer backend (`infra/explorer/`, the `tcash-explorer` binary) and any front end:
the explorer's web pages, the website's homepage panel, and third-party tools. It's self-contained:
everything a client needs is on this page. The contract tests (`tests/api_contract.rs`) check every example
marked `<!-- example ... -->` below against the server's real responses: every key, its JSON type and its nesting
must match. When an example here changes, the server must change with it, and the reverse.

- **Hostnames:** `https://explorer.<domain>` for browsers, with networks as path prefixes: Testnet at
  `https://explorer.<domain>/testnet/` (this API at `/testnet/api/v2/...`, the feed at `/testnet/api/v2/live`), Mainnet at
  the root once it launches. The backend serves this API **without** a network prefix: a reverse proxy may strip
  the prefix and forward requests (including WebSocket upgrades) to the backend as its upstream. Set
  `--ws-allowed-origin` to the public origin the browser sees (e.g. `https://explorer.<domain>`). On the backend
  itself, the JSON API is under `/api/v2/` and the live feed is `wss://<host>/api/v2/live`.
- **v1 stays.** `/api/v1/status`, `/api/v1/block/{id}`, `/api/v1/tx/{txid}` and `/api/v1/address/{address}` keep
  their v1 shapes (README), and the server-rendered HTML pages (`/`, `/block/…`, `/tx/…`, `/address/…`,
  `/search`) stay as the no-JavaScript fallback. v1 reads zebrad directly; v2 reads the explorer's own index.
- **Read-only.** Only `GET` and `HEAD` (and `OPTIONS` for CORS preflight). Anything else gets `405`.

## 1. Conventions

### Units and types

| What | Representation |
|---|---|
| Amounts | `*_zat`: integer zatoshi (1 TCSH = 100,000,000 zat). The largest possible amount, 21,000,000 TCSH = 2.1 × 10^15 zat, is below 2^53, so JavaScript numbers hold every amount exactly. Some amounts are negative (value balances, deltas) |
| Amounts for display | `*_tcsh`: a decimal string with exactly 8 decimals and no unit, e.g. `"2.08333333"`, `"-0.00010000"`. Given where a page shows a headline number (stats, pools, supply, reward); everywhere else format `*_zat` yourself |
| Times | Integer Unix seconds (UTC). Block `time` is the header's timestamp, which miners set (often 10–100 s before the block arrives); a block's `first_seen` is when the explorer saw it arrive (§2 Block summary) |
| Heights, counts, sizes | Integers. Sizes are bytes |
| Hashes, txids | 64 lowercase hex characters, in the byte order zebrad shows |
| Difficulty | A JSON number (float), as zebrad's `getdifficulty` |
| Hash rate | `hashrate_sols`: Equihash solutions per second, an integer, computed exactly as zebrad's `getnetworksolps` (the work of the last 120 blocks divided by the time they span) |
| Fractions | JSON numbers from 0 to 1 (e.g. `shielded_share`) |
| Network | `"mainnet"`, `"testnet"` or `"regtest"`; `chain` is zebrad's name (`"tcash"`, `"tcashtest"`, `"tcashregtest"`) |

Every key listed in an object is always present. A value that can be unknown or absent is `null` (marked
`… \| null` below); keys are never omitted. Clients must ignore keys they don't know: new keys can be added within
v2, but none is removed or changes type without a new version. One exception (2026-12-05): v2 no longer lists
the inherited Zcash pools TCASH doesn't use (they are always empty), in `pools` lists, the website stats and
transactions; no client used them.

### Privacy

Shielded (Ironwood) amounts are never public and never appear. For each transaction the API gives only the
Ironwood **action count** and the **value balance**, the public net amount that leaves (positive) or enters
(negative) the pool. Unified addresses, TEX addresses and viewing keys have no public history and are refused.

### Errors

Every error is JSON, with the HTTP status and a stable `code`:

<!-- example error -->
```json
{ "error": { "code": "refused", "message": "That is a Zcash address, not a TCASH address." } }
```

| Status | `code` | When |
|---|---|---|
| 400 | `invalid_input` | A malformed parameter (`limit`, `cursor`, `range`, an unknown chart), or an input over 512 bytes |
| 400 | `refused` | An address the explorer will not look up: Zcash, another TCASH network, unified/TEX/viewing key, a legacy-prefix `tcs…` address. `message` says why and can be shown to the user |
| 403 | `forbidden` | The live feed refused the page's `Origin` (§4) |
| 404 | `not_found` | No such block, transaction, address format or route |
| 405 | `method_not_allowed` | Not `GET`/`HEAD`/`OPTIONS` |
| 426 | `upgrade_required` | `/api/v2/live` without a WebSocket upgrade |
| 429 | `rate_limited` | The live feed already has the most sockets allowed from this client address (§4) |
| 502 | `node_unavailable` | The answer needs zebrad (address checksum, mempool transaction, reward) and zebrad is unreachable |
| 503 | `unavailable` | The index isn't open yet, the server is overloaded, or the request timed out (20 s). Retry with backoff |

`message` is plain text for people. Node error details are logged and never returned.

### Pagination

Lists are keyset-paginated, newest first. A response holds `next_cursor`: pass it back as `?cursor=` for the next
page, or stop when it's `null`. Cursors are opaque strings: don't build or parse them. A page is stable while new
blocks arrive (new blocks don't shift it). After a reorg, a cursor continues on the new best chain. `limit` sets the
page size: each list's default and maximum are given with it; a larger `limit` is `400 invalid_input`.

### Caching

| Responses | `Cache-Control` |
|---|---|
| Live data: stats, blocks list, block, transaction, address, mempool, search, health, website stats | `public, max-age=5` |
| Charts and the supply schedule | `public, max-age=60` |
| Errors | `no-store` |

Everything changes with the tip, including confirmations and a block's `next_block_hash`, so nothing is marked
immutable. Use the WebSocket for live updates instead of polling faster than every 5 s.

### CORS

The front end is served from another origin, so every `/api/` response (including errors) carries:

```
Access-Control-Allow-Origin: *
Access-Control-Allow-Methods: GET, HEAD, OPTIONS
Access-Control-Allow-Headers: Content-Type
Access-Control-Max-Age: 86400
```

The API is public, read-only and uses no cookies or credentials, so `*` is safe; don't send credentials
(`credentials: "omit"`, the default for `fetch` across origins). `OPTIONS` on any `/api/` path answers `204` with
those headers. HTML pages carry no CORS headers. The WebSocket has its own origin check (§4).

### Limits

All input is bounded (path segments and `q` ≤ 512 bytes), each request has a 20 s timeout, and the server serves a
fixed number of requests at once (64 by default; beyond that requests queue). Rate limits per client are applied at
the reverse proxy or CDN in front of the explorer. There is no RPC passthrough: no route forwards anything to the
node.

### The index

v2 answers from the explorer's own SQLite index, which follows zebrad block by block from genesis and rolls back on
reorgs. While it catches up (`stats.index.synced` is `false`), answers reflect the index's tip, not the node's.
Heights above the index tip are `404`.

## 2. Objects used in several places

### Block summary

<!-- example object block_summary -->
```json
{
  "height": 7,
  "hash": "0177b4c9cb6d1c1b0e5f1e6e1d6bd7c0d4c17d2dc8c5f0e0c3c4ef62b6e0d1a2",
  "time": 1796304456,
  "size": 1638,
  "tx_count": 2,
  "difficulty": 1.0,
  "fees_zat": 10000,
  "coinbase_zat": 208337333,
  "issuance_zat": 208333333,
  "coinbase_to": "transparent",
  "miner_address": "TmPmrcSXBh4WZdVUwE28hyuag8LFmA6suLw",
  "ironwood_actions": 2,
  "shielded_tx_count": 0,
  "pq3_tx_count": 1,
  "first_seen": 1796304458
}
```

| Field | |
|---|---|
| `fees_zat` | Sum of the fees of the block's non-coinbase transactions (every input value is known to the index) |
| `coinbase_zat` | Everything the coinbase transaction pays: its transparent and PQ3 outputs plus the value it puts into Ironwood. That is the block subsidy plus the miner's share of fees (from NU7, 60% of fees go to the NSM, ZIP 235) |
| `issuance_zat` | New coins: the change of the chain supply this block made (`null` if zebrad didn't report value pools for it) |
| `coinbase_to` | Where the coinbase pays: `"transparent"`, `"pq3"`, `"ironwood"`, `"mixed"` (more than one of those), `"none"` (genesis) |
| `miner_address` | The single public address the coinbase pays, or `null` (Ironwood, several addresses, or none) |
| `ironwood_actions` | Total Ironwood actions in the block |
| `shielded_tx_count` | Fully shielded transactions: not coinbase, no transparent or PQ3 inputs or outputs, at least one Ironwood action |
| `pq3_tx_count` | Transactions with at least one PQ3 input or output (coinbase included) |
| `first_seen` | When the explorer first saw the block at the node's tip (Unix s), or `null` if it indexed the block while catching up (or before it recorded this). Use it for "N s ago"; `time` is the miner's header time, which can be a minute or more earlier. Added in EXP2-7 (additive) |

### Transaction summary

<!-- example object tx_summary -->
```json
{
  "txid": "bcc9daa133ca39194957aaa969df8df6a5044521da8571468dd61cd93c98cec1",
  "index": 0,
  "coinbase": true,
  "size": 150,
  "fee_zat": null,
  "transparent_inputs": 0,
  "transparent_outputs": 1,
  "pq3_inputs": 0,
  "pq3_outputs": 0,
  "ironwood_actions": 0,
  "ironwood_value_balance_zat": 0,
  "public_output_zat": 208333333,
  "fully_shielded": false,
  "has_pq3": false
}
```

`index` is the position in the block. `fee_zat` is `null` for coinbase. `transparent_inputs` never counts the
coinbase input. `public_output_zat` is the total of transparent and PQ3 outputs.

### Pool

<!-- example object pool -->
```json
{ "id": "ironwood", "name": "Ironwood (shielded)", "status": "active", "value_zat": 416666666, "value_tcsh": "4.16666666" }
```

`id` is zebrad's pool id. Only TCASH's active pools are listed, with `status` `"active"`: `transparent` (incl. PQ3)
and `ironwood` (TCASH's shielded pool). Pools inherited from Zcash that TCASH doesn't use are listed only if they ever hold value (they never
should), summed into one entry with id `legacy` and `status` `"unsupported"`. Lists are ordered active, then
unsupported.

### Mempool transaction

<!-- example object mempool_tx -->
```json
{
  "txid": "1111111111111111111111111111111111111111111111111111111111111111",
  "time": 1796304500,
  "size": 8200,
  "fee_zat": 10000,
  "transparent_inputs": 1,
  "transparent_outputs": 1,
  "pq3_inputs": 1,
  "pq3_outputs": 1,
  "ironwood_actions": 2,
  "ironwood_value_balance_zat": 0,
  "public_output_zat": 400000000,
  "fully_shielded": false,
  "has_pq3": true
}
```

`time` is when zebrad accepted it. `fee_zat` is zebrad's.

## 3. Endpoints

| Endpoint | Returns |
|---|---|
| `GET /api/v2/stats` | Home: tip, difficulty, hash rate, mempool, reward, halving, supply, pools, latest blocks |
| `GET /api/v2/blocks?cursor=&limit=` | Blocks, newest first (limit default 20, max 100) |
| `GET /api/v2/block/{height-or-hash}` | One block with its first 50 transactions |
| `GET /api/v2/block/{height-or-hash}/transactions?cursor=&limit=` | A block's transactions, in block order (default 50, max 100) |
| `GET /api/v2/tx/{txid}` | One transaction, mined or in the mempool |
| `GET /api/v2/address/{address}` | A `T…` or `tcpq…` address: balance and totals |
| `GET /api/v2/address/{address}/transactions?cursor=&limit=` | Its history, newest first, with the balance after each (default 20, max 100) |
| `GET /api/v2/address/{address}/utxos?cursor=&limit=` | Its unspent outputs, newest first (default 20, max 100) |
| `GET /api/v2/address/{address}/balance-history` | Its balance over time (≤ 500 points) |
| `GET /api/v2/mempool?limit=` | Mempool totals and transactions, newest first (default 50, max 200) |
| `GET /api/v2/charts` | The chart series available |
| `GET /api/v2/charts/{series}?range=` | One series |
| `GET /api/v2/supply` | Supply, reward, and the issuance schedule by halving era |
| `GET /api/v2/search?q=` | What a height, hash, txid or address refers to |
| `GET /api/v2/health` | Index and node status, for monitoring |
| `GET /api/v2/website/stats.json` | The website homepage's stats file (schema: `infra/stats/worker/src/validate.js`), byte-compatible with `/api/testnet/stats.json` |
| `GET /api/v2/live` (WebSocket) | Live feed (§4) |

### `GET /api/v2/stats`

<!-- example GET /api/v2/stats -->
```json
{
  "network": "regtest",
  "chain": "tcashregtest",
  "ticker": "TCSH",
  "updated": 1796304460,
  "index": { "height": 7, "hash": "0177b4c9cb6d1c1b0e5f1e6e1d6bd7c0d4c17d2dc8c5f0e0c3c4ef62b6e0d1a2", "node_height": 7, "synced": true },
  "tip": { "height": 7, "hash": "0177b4c9cb6d1c1b0e5f1e6e1d6bd7c0d4c17d2dc8c5f0e0c3c4ef62b6e0d1a2", "time": 1796304456, "seen": 1796304458 },
  "difficulty": 1.0,
  "hashrate_sols": 8,
  "block_time_avg_s": 24.6,
  "mempool": { "tx_count": 1, "bytes": 8200, "fees_zat": 10000 },
  "reward": { "current_zat": 208333333, "current_tcsh": "2.08333333" },
  "halving": {
    "index": 0, "next_height": 5039995, "blocks_remaining": 5039988, "next_reward_zat": 104166666,
    "target_spacing_s": 25, "estimated_time": 1922304156
  },
  "supply": {
    "circulating_zat": 1458333331, "circulating_tcsh": "14.58333331",
    "max_zat": 2100000000000000, "max_tcsh": "21000000.00000000"
  },
  "pools": [
    { "id": "transparent", "name": "Transparent (incl. PQ3)", "status": "active", "value_zat": 1041666665, "value_tcsh": "10.41666665" }
  ],
  "pq3": { "value_zat": 416666666, "value_tcsh": "4.16666666" },
  "nsm": { "value_zat": 0, "value_tcsh": "0.00000000" },
  "shielded_share": 0.2857,
  "latest_blocks": [
    { "height": 7, "hash": "0177b4c9cb6d1c1b0e5f1e6e1d6bd7c0d4c17d2dc8c5f0e0c3c4ef62b6e0d1a2", "time": 1796304456, "size": 1638, "tx_count": 2, "difficulty": 1.0, "fees_zat": 10000, "coinbase_zat": 208337333, "issuance_zat": 208333333, "coinbase_to": "transparent", "miner_address": "TmPmrcSXBh4WZdVUwE28hyuag8LFmA6suLw", "ironwood_actions": 2, "shielded_tx_count": 0, "pq3_tx_count": 1, "first_seen": 1796304458 }
  ]
}
```

| Field | |
|---|---|
| `updated` | When the server computed this object |
| `index` | The index's tip, and the node's tip as last seen (`node_height` is `null` until the node has answered). `synced`: the index has caught up with the node |
| `tip` | The index's tip block. `seen`: when the explorer first saw it (Unix s; prefer it for "last block N s ago"; the tip's `first_seen`), `null` if it indexed the tip while catching up |
| `difficulty` | The tip block's difficulty |
| `hashrate_sols` | At the tip, 120-block window (see §1) |
| `block_time_avg_s` | Mean interval between the last 121 blocks' timestamps (120 intervals, fewer near genesis); `null` with fewer than 2 blocks |
| `mempool` | Transactions, total bytes and total fees, as of the last mempool poll (every 2 s) |
| `reward` | The miner subsidy of the next block (zebrad's `getblocksubsidy`; includes NSM reissuance once ZIP 237 reissues), `null` values if the node hasn't answered yet |
| `halving` | TCASH's schedule (PLAN P9, from zebra-chain): first halving at height 5,039,995, then every 5,040,000 blocks. `index`: halvings so far. `next_reward_zat`: the scheduled subsidy after the next halving. `estimated_time`: `tip.time + blocks_remaining × 25` |
| `supply` | Chain supply (zebrad's `chainSupply` at the tip) and the 21,000,000 TCSH cap |
| `pools` | zebrad's value pools at the tip (§2 Pool) |
| `pq3` | Value held in unspent PQ3 outputs (part of the transparent pool), from the index |
| `nsm` | The NSM balance: fees set aside to be reissued to miners later (ZIP 235/237) |
| `shielded_share` | Ironwood pool ÷ chain supply (0 to 1), `null` while the supply is 0 |
| `latest_blocks` | The 10 newest blocks (§2 Block summary) |

### `GET /api/v2/blocks`

<!-- example GET /api/v2/blocks -->
```json
{
  "blocks": [
    { "height": 7, "hash": "0177b4c9cb6d1c1b0e5f1e6e1d6bd7c0d4c17d2dc8c5f0e0c3c4ef62b6e0d1a2", "time": 1796304456, "size": 1638, "tx_count": 2, "difficulty": 1.0, "fees_zat": 10000, "coinbase_zat": 208337333, "issuance_zat": 208333333, "coinbase_to": "transparent", "miner_address": "TmPmrcSXBh4WZdVUwE28hyuag8LFmA6suLw", "ironwood_actions": 2, "shielded_tx_count": 0, "pq3_tx_count": 1, "first_seen": 1796304458 }
  ],
  "next_cursor": "7"
}
```

### `GET /api/v2/block/{height-or-hash}`

A block summary (§2) plus the fields below. A height means the block at that height on the best chain.

<!-- example GET /api/v2/block/{id} -->
```json
{
  "height": 3,
  "hash": "6dcace19ef7fbd02878fbc6f0263f1801faa1609f2cbc6cb022395adac441eb0",
  "time": 1796304454,
  "size": 1638,
  "tx_count": 1,
  "difficulty": 1.0,
  "fees_zat": 0,
  "coinbase_zat": 208333333,
  "issuance_zat": 208333333,
  "coinbase_to": "pq3",
  "miner_address": "tcpqregtest1qyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjwyay9u",
  "ironwood_actions": 0,
  "shielded_tx_count": 0,
  "pq3_tx_count": 1,
  "first_seen": null,
  "confirmations": 5,
  "version": 4,
  "bits": "200f0f0f",
  "merkle_root": "c470308666876542a2f10b19f56ee13b71157dc459ecb0cdd7b854be0afec608",
  "previous_block_hash": "615c40744bda1d156d7e1c566e4bd2621b878d51397db7cd3b2e89c0cf76c4e5",
  "next_block_hash": "a7de3f15f816e1d4ac91850d2a796f6780ad891d61843e12560e83865fee77dc",
  "hashrate_sols": 8,
  "supply_zat": 624999999,
  "pools": [
    { "id": "transparent", "value_zat": 624999999, "delta_zat": 208333333 }
  ],
  "nsm_zat": 0,
  "pq3_value_zat": 208333333,
  "transactions": [
    { "txid": "c470308666876542a2f10b19f56ee13b71157dc459ecb0cdd7b854be0afec608", "index": 0, "coinbase": true, "size": 150, "fee_zat": null, "transparent_inputs": 0, "transparent_outputs": 0, "pq3_inputs": 0, "pq3_outputs": 1, "ironwood_actions": 0, "ironwood_value_balance_zat": 0, "public_output_zat": 208333333, "fully_shielded": false, "has_pq3": true }
  ],
  "transactions_next_cursor": null
}
```

| Field | |
|---|---|
| `previous_block_hash` | `null` for genesis. `next_block_hash`: `null` at the tip |
| `hashrate_sols` | The hash rate at this block (120-block window ending here) |
| `supply_zat`, `pools`, `nsm_zat` | zebrad's value pools after this block, each with the change this block made (`delta_zat`). `pools` lists the pools zebrad reports, without names (`transparent`, `ironwood`); inherited pools TCASH doesn't use are left out while empty, and summed into one `legacy` entry (last) if they ever hold value or change. `supply_zat` and `nsm_zat` are `null`, and `pools` empty, if zebrad didn't report them |
| `pq3_value_zat` | Value in unspent PQ3 outputs after this block |
| `transactions` | The first 50, in block order. `transactions_next_cursor`: the cursor for `…/transactions`, or `null` if that was all |

### `GET /api/v2/block/{height-or-hash}/transactions`

<!-- example GET /api/v2/block/{id}/transactions -->
```json
{
  "transactions": [
    { "txid": "c470308666876542a2f10b19f56ee13b71157dc459ecb0cdd7b854be0afec608", "index": 0, "coinbase": true, "size": 150, "fee_zat": null, "transparent_inputs": 0, "transparent_outputs": 0, "pq3_inputs": 0, "pq3_outputs": 1, "ironwood_actions": 0, "ironwood_value_balance_zat": 0, "public_output_zat": 208333333, "fully_shielded": false, "has_pq3": true }
  ],
  "next_cursor": null
}
```

### `GET /api/v2/tx/{txid}`

<!-- example GET /api/v2/tx/{txid} -->
```json
{
  "txid": "1111111111111111111111111111111111111111111111111111111111111111",
  "status": "mined",
  "height": 7,
  "block_hash": "0177b4c9cb6d1c1b0e5f1e6e1d6bd7c0d4c17d2dc8c5f0e0c3c4ef62b6e0d1a2",
  "index": 1,
  "confirmations": 1,
  "time": 1796304456,
  "size": 8200,
  "version": 6,
  "lock_time": 0,
  "expiry_height": 40,
  "coinbase": false,
  "fee_zat": 10000,
  "public_input_zat": 308333333,
  "public_output_zat": 308323333,
  "inputs": [
    { "index": 0, "coinbase": null, "prev_txid": "bcc9daa133ca39194957aaa969df8df6a5044521da8571468dd61cd93c98cec1", "prev_index": 0, "address": "TmPmrcSXBh4WZdVUwE28hyuag8LFmA6suLw", "value_zat": 208333333 }
  ],
  "outputs": [
    { "index": 0, "type": "pubkeyhash", "address": "TmPmrcSXBh4WZdVUwE28hyuag8LFmA6suLw", "value_zat": 208323333, "spent_by": { "txid": "2222222222222222222222222222222222222222222222222222222222222222", "input_index": 0, "height": 9 } }
  ],
  "pq3_inputs": [
    { "index": 0, "prev_txid": "c470308666876542a2f10b19f56ee13b71157dc459ecb0cdd7b854be0afec608", "prev_index": 0, "alg": 1, "alg_name": "SLH-DSA-SHA2-128s", "key_hash": "0909090909090909090909090909090909090909090909090909090909090909", "address": "tcpqregtest1qyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjwyay9u", "value_zat": 100000000 }
  ],
  "pq3_outputs": [
    { "index": 1, "alg": 1, "alg_name": "SLH-DSA-SHA2-128s", "key_hash": "0909090909090909090909090909090909090909090909090909090909090909", "address": "tcpqregtest1qyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjwyay9u", "value_zat": 100000000, "spent_by": null }
  ],
  "ironwood": { "actions": 2, "value_balance_zat": 0 },
  "fully_shielded": false,
  "has_pq3": true
}
```

| Field | |
|---|---|
| `status` | `"mined"` (in the index's best chain) or `"mempool"`. For `"mempool"`: `height`, `block_hash`, `index` are `null`, `confirmations` is 0, `time` is when zebrad accepted it, and `spent_by` is always `null` |
| `inputs` | Transparent inputs. A coinbase input has `coinbase` (its script, hex) and `null` elsewhere. For other inputs `address` and `value_zat` come from the spent output; they are `null` only for a mempool transaction whose parent is unknown |
| `outputs` | Transparent outputs. `type` is zebrad's script type (`"pubkeyhash"`, `"scripthash"`, `"nulldata"`, `"nonstandard"`, …); `address` is `null` for scripts without one. `spent_by`: the input spending it on the best chain, or `null` |
| `pq3_inputs`, `pq3_outputs` | Post-quantum transparent inputs and outputs. Transparent and PQ3 outputs share one index space (`index` is the output's `n`). `alg` 1 is `"SLH-DSA-SHA2-128s"` (others: `"unknown"`). `key_hash` is the 32-byte key hash, hex. On inputs, `key_hash`, `address`, `value_zat` come from the spent output |
| `ironwood` | Action count and public value balance only |
| `fee_zat` | Public inputs + Ironwood value balance − public outputs; `null` for coinbase or when an input value is unknown |
| `public_input_zat` | Sum of transparent and PQ3 input values; `null` for coinbase or when one is unknown |

### `GET /api/v2/address/{address}`

`{address}` is this network's transparent address (`T1…`/`T3…` on Mainnet, `Tm…`/`T2…` on Testnet and Regtest) or
PQ3 address (`tcpq1…`, `tcpqtest1…`, `tcpqregtest1…`). Anything else is refused (`400 refused`, with the reason)
without reaching the node. A well-formed address that never appeared on chain answers with zeros.

<!-- example GET /api/v2/address/{address} -->
```json
{
  "address": "tcpqregtest1qyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjwyay9u",
  "kind": "pq3",
  "balance_zat": 416666666,
  "received_zat": 416666666,
  "sent_zat": 0,
  "tx_count": 2,
  "utxo_count": 2,
  "first_seen": { "height": 3, "time": 1796304454 },
  "last_seen": { "height": 4, "time": 1796304454 }
}
```

`kind` is `"transparent"` or `"pq3"`. Balances count only the best chain (not the mempool). `first_seen` and
`last_seen` are `null` for an address that never appeared.

### `GET /api/v2/address/{address}/transactions`

<!-- example GET /api/v2/address/{address}/transactions -->
```json
{
  "transactions": [
    { "txid": "4f4a1bd2f2a4f0e4d1e2c7a3f0b9a3d8e3f9c1b0a2e4d6c8b0a1f2e3d4c5b6a7", "height": 4, "index": 0, "time": 1796304454, "received_zat": 208333333, "sent_zat": 0, "delta_zat": 208333333, "balance_zat": 416666666 }
  ],
  "next_cursor": "4.0"
}
```

One entry per transaction touching the address: what it received (outputs to it), what it sent (inputs spending
its outputs), the net `delta_zat` and the balance after it.

### `GET /api/v2/address/{address}/utxos`

<!-- example GET /api/v2/address/{address}/utxos -->
```json
{
  "utxos": [
    { "txid": "4f4a1bd2f2a4f0e4d1e2c7a3f0b9a3d8e3f9c1b0a2e4d6c8b0a1f2e3d4c5b6a7", "index": 0, "height": 4, "value_zat": 208333333 }
  ],
  "next_cursor": null
}
```

### `GET /api/v2/address/{address}/balance-history`

<!-- example GET /api/v2/address/{address}/balance-history -->
```json
{
  "address": "tcpqregtest1qyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjwyay9u",
  "points": [ [1796304454, 3, 208333333], [1796304454, 4, 416666666] ],
  "sampled": false
}
```

`points` are `[time, height, balance_zat]`, oldest first: the balance after each transaction. With more than 500
transactions it's sampled down to 500 points (`sampled: true`), always keeping the latest.

### `GET /api/v2/mempool`

<!-- example GET /api/v2/mempool -->
```json
{
  "tx_count": 1,
  "bytes": 8200,
  "fees_zat": 10000,
  "updated": 1796304500,
  "transactions": [
    { "txid": "1111111111111111111111111111111111111111111111111111111111111111", "time": 1796304500, "size": 8200, "fee_zat": 10000, "transparent_inputs": 1, "transparent_outputs": 1, "pq3_inputs": 1, "pq3_outputs": 1, "ironwood_actions": 2, "ironwood_value_balance_zat": 0, "public_output_zat": 400000000, "fully_shielded": false, "has_pq3": true }
  ],
  "truncated": false
}
```

Totals cover the whole mempool. `transactions` lists at most `limit`, newest first; `truncated` says there are
more (the explorer tracks details of at most 5,000). `updated` is the last poll (every 2 s).

### `GET /api/v2/charts`

<!-- example GET /api/v2/charts -->
```json
{
  "ranges": ["24h", "7d", "30d", "90d", "1y", "all"],
  "series": [
    { "id": "block_time", "title": "Block time", "unit": "s", "aggregate": "mean" }
  ]
}
```

| `id` | `unit` | Value per bucket |
|---|---|---|
| `block_time` | `s` | Mean interval between consecutive blocks whose later block is in the bucket |
| `difficulty` | `difficulty` | Mean block difficulty |
| `hashrate` | `sol/s` | Mean of each block's `hashrate_sols` (120-block window) |
| `transactions` | `tx` | Transactions (coinbase included); with daily buckets this is transactions per day |
| `fees` | `zat` | Sum of fees |
| `ironwood_pool` | `zat` | The Ironwood pool after the bucket's last block |
| `shielded_share` | `fraction` | Fully shielded ÷ non-coinbase transactions; `null` if the bucket has none |
| `shielded_transactions` | `tx` | Fully shielded transactions (as `shielded_tx_count`); with `noncoinbase_transactions`, a range-wide share is Σ`shielded_transactions` ÷ Σ`noncoinbase_transactions` |
| `noncoinbase_transactions` | `tx` | Transactions other than the coinbase |
| `pq3_value` | `zat` | Value in unspent PQ3 outputs after the bucket's last block |
| `pq3_transactions` | `tx` | Transactions with a PQ3 input or output |
| `supply` | `zat` | Chain supply after the bucket's last block |
| `issuance` | `zat` | New coins issued in the bucket (sum of `issuance_zat`) |
| `mempool` | `tx` | Mempool size, the last sample in the bucket (sampled each minute, kept 90 days) |

`aggregate` is `"mean"`, `"sum"` or `"last"`, telling how a bucket's blocks are combined.

### `GET /api/v2/charts/{series}?range=`

`range` is `24h`, `7d`, `30d`, `90d`, `1y` or `all` (default `30d`). Buckets: 5 minutes for `24h`, 1 hour for `7d`,
6 hours for `30d`, 1 day for `90d` and `1y`. For `all` the bucket is the smallest of 1 minute, 5 minutes, 1 hour,
6 hours, 1 day or 1 week that gives at most 1,000 points.

<!-- example GET /api/v2/charts/{series} -->
```json
{
  "id": "ironwood_pool",
  "unit": "zat",
  "aggregate": "last",
  "range": "30d",
  "bucket_s": 21600,
  "points": [ [1796299200, 416666666] ]
}
```

`points` are `[bucket_start_time, value]`, oldest first; buckets without blocks are left out (draw a gap or a step
as fits). Values are numbers or `null`. The time base is block header time, so a bucket can hold a block a little
out of order. A range is relative to the tip's time, not the clock: `24h` is the 24 hours up to the tip.

### `GET /api/v2/supply`

<!-- example GET /api/v2/supply -->
```json
{
  "height": 7,
  "circulating_zat": 1458333331,
  "circulating_tcsh": "14.58333331",
  "max_zat": 2100000000000000,
  "max_tcsh": "21000000.00000000",
  "nsm_zat": 0,
  "reward_zat": 208333333,
  "target_spacing_s": 25,
  "schedule": [
    { "era": 0, "start_height": 1, "end_height": 5039994, "block_subsidy_zat": 208333333, "block_subsidy_tcsh": "2.08333333", "supply_at_end_zat": 1049998748320002, "estimated_start_time": null }
  ]
}
```

`schedule` lists every era with a nonzero scheduled subsidy (genesis creates no coins; era 0 starts at height 1).
`supply_at_end_zat` is the scheduled supply at the era's last block. `estimated_start_time` is `null` for eras that
started, otherwise the tip's time plus 25 s per remaining block. The schedule is the halving schedule only: ZIP 237's
reissuance of the NSM balance adds back fees that were set aside, so it doesn't raise the cap.

### `GET /api/v2/search?q=`

<!-- example GET /api/v2/search -->
```json
{ "type": "block", "height": 3, "hash": "6dcace19ef7fbd02878fbc6f0263f1801faa1609f2cbc6cb022395adac441eb0", "txid": null, "address": null, "status": null }
```

| `type` | Filled fields |
|---|---|
| `"block"` | `height`, `hash` (a height or block hash) |
| `"transaction"` | `txid`, `status` (`"mined"` or `"mempool"`) |
| `"address"` | `address` (normalized, e.g. lowercase `tcpq…`) |

Unknown heights and hashes are `404 not_found`; refused addresses are `400 refused` with a message to show.

### `GET /api/v2/health`

<!-- example GET /api/v2/health -->
```json
{ "status": "ok", "index_height": 7, "node_height": 7, "lag_blocks": 0, "node_reachable": true, "mempool_updated": 1796304500 }
```

`status` is `"ok"` (synced), `"syncing"` (the index is behind the node) or `"node_unavailable"` (the last node call
failed). Always `200`; monitors check `status`.

### `GET /api/v2/website/stats.json`

The website homepage's live stats file, in exactly the shape of `https://tcash.one/api/testnet/stats.json`
(it passes the stats Worker's schema, `infra/stats/worker/src/validate.js`), computed from the index, so the
homepage can read the explorer instead of the separate collector. `history` holds one point per 5-minute bucket
with blocks, over the 24 hours up to the tip (the bucket's last block's hash rate and difficulty).

<!-- example GET /api/v2/website/stats.json -->
```json
{
  "network": "regtest",
  "updated": "2026-12-03T13:27:40Z",
  "tip": { "height": 7, "hash": "0177b4c9cb6d1c1b0e5f1e6e1d6bd7c0d4c17d2dc8c5f0e0c3c4ef62b6e0d1a2", "time": 1796304456, "seen": 1796304458 },
  "genesis": { "hash": "8d4917d2bc2eab1295747ab06a0a79db149bf3e48eaaad7f543965a5b0b1c680", "coins_created": 0 },
  "supply": { "circulating": "14.58333331", "max": "21000000" },
  "pools": { "transparent": "10.41666665", "ironwood": "4.16666666", "nsm": "0.00000000" },
  "reward": { "current": "2.08333333" },
  "halving": { "next_height": 5039995 },
  "params": { "target_spacing_s": 25 },
  "difficulty": 1.0,
  "hashrate_sols": 8,
  "history": { "hashrate": [[1796304300, 8]], "difficulty": [[1796304300, 1.0]] }
}
```

`tip.seen` is omitted (not `null`) when unknown, as in the original contract. `503 unavailable` until the index has
a block and the node has answered the reward.

## 4. Live feed: `GET /api/v2/live` (WebSocket)

Connect with `new WebSocket("wss://<host>/api/v2/live")`, optionally with `?from_height=H&from_hash=X` to resume
(below). Every server message is one text frame holding one JSON object with a `type`.

**Client to server:** nothing is needed. The text `ping` is answered with the text `pong` (an application
keepalive). Any other message, or a message over 64 bytes, closes the socket with code `1008`. The server also
sends WebSocket ping frames every 30 s and closes a socket that hasn't answered with a pong for 90 s.

In `hello` and `resync`, `tip` is `null` until the index has its first block. Its `first_seen` is the tip block's
(§2 Block summary).

**Order.** `hello` first, then (when resuming) the missed `block` messages, then live messages in the order things
happened. A `reorg` always comes before the `block` messages of the new chain.

### Messages

<!-- example ws hello -->
```json
{
  "type": "hello",
  "v": 2,
  "network": "regtest",
  "server_time": 1796304460,
  "tip": { "height": 7, "hash": "0177b4c9cb6d1c1b0e5f1e6e1d6bd7c0d4c17d2dc8c5f0e0c3c4ef62b6e0d1a2", "time": 1796304456, "first_seen": 1796304458 },
  "mempool": { "tx_count": 1, "bytes": 8200, "fees_zat": 10000 }
}
```

<!-- example ws block -->
```json
{
  "type": "block",
  "block": { "height": 8, "hash": "4c0bd3e8b0d4d7c0e2a1e9b6f5c4d3e2a1b0c9d8e7f6a5b4c3d2e1f0a9b8c7d6", "time": 1796304481, "size": 1638, "tx_count": 1, "difficulty": 1.0, "fees_zat": 0, "coinbase_zat": 208333333, "issuance_zat": 208333333, "coinbase_to": "transparent", "miner_address": "TmPmrcSXBh4WZdVUwE28hyuag8LFmA6suLw", "ironwood_actions": 0, "shielded_tx_count": 0, "pq3_tx_count": 0, "first_seen": 1796304482 },
  "txids": ["9e0f6d47c9d1b2a3e4f5a6b7c8d9e0f1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7"],
  "txids_truncated": false
}
```

A new block on the best chain. `txids`: its transactions in block order (at most 100; `txids_truncated` when there
are more), so a page can drop them from its mempool list.

<!-- example ws reorg -->
```json
{
  "type": "reorg",
  "fork_height": 6,
  "removed": [ { "height": 7, "hash": "0177b4c9cb6d1c1b0e5f1e6e1d6bd7c0d4c17d2dc8c5f0e0c3c4ef62b6e0d1a2" } ],
  "removed_truncated": false
}
```

The best chain changed: every block above `fork_height` (the last block both chains share) is gone. `removed` lists
them newest first (at most 100). Drop them from the page; the new chain's `block` messages follow. Their
transactions may come back in the mempool.

<!-- example ws mempool -->
```json
{
  "type": "mempool",
  "tx_count": 1,
  "bytes": 8200,
  "fees_zat": 10000,
  "added": [
    { "txid": "1111111111111111111111111111111111111111111111111111111111111111", "time": 1796304500, "size": 8200, "fee_zat": 10000, "transparent_inputs": 1, "transparent_outputs": 1, "pq3_inputs": 1, "pq3_outputs": 1, "ironwood_actions": 2, "ironwood_value_balance_zat": 0, "public_output_zat": 400000000, "fully_shielded": false, "has_pq3": true }
  ],
  "removed": ["2222222222222222222222222222222222222222222222222222222222222222"],
  "truncated": false
}
```

Sent when the mempool changed, at most every 2 s: new totals, the transactions added since the last message (§2
Mempool transaction, at most 50) and the txids removed (mined or evicted, at most 500). `truncated`: more changed
than listed, so refetch `GET /api/v2/mempool` if the page shows the full list.

<!-- example ws stats -->
```json
{
  "type": "stats",
  "stats": {
    "network": "regtest", "chain": "tcashregtest", "ticker": "TCSH", "updated": 1796304460,
    "index": { "height": 7, "hash": "0177b4c9cb6d1c1b0e5f1e6e1d6bd7c0d4c17d2dc8c5f0e0c3c4ef62b6e0d1a2", "node_height": 7, "synced": true },
    "tip": { "height": 7, "hash": "0177b4c9cb6d1c1b0e5f1e6e1d6bd7c0d4c17d2dc8c5f0e0c3c4ef62b6e0d1a2", "time": 1796304456, "seen": 1796304458 },
    "difficulty": 1.0, "hashrate_sols": 8, "block_time_avg_s": 24.6,
    "mempool": { "tx_count": 1, "bytes": 8200, "fees_zat": 10000 },
    "reward": { "current_zat": 208333333, "current_tcsh": "2.08333333" },
    "halving": { "index": 0, "next_height": 5039995, "blocks_remaining": 5039988, "next_reward_zat": 104166666, "target_spacing_s": 25, "estimated_time": 1922304156 },
    "supply": { "circulating_zat": 1458333331, "circulating_tcsh": "14.58333331", "max_zat": 2100000000000000, "max_tcsh": "21000000.00000000" },
    "pools": [ { "id": "transparent", "name": "Transparent (incl. PQ3)", "status": "active", "value_zat": 1041666665, "value_tcsh": "10.41666665" } ],
    "pq3": { "value_zat": 416666666, "value_tcsh": "4.16666666" },
    "nsm": { "value_zat": 0, "value_tcsh": "0.00000000" },
    "shielded_share": 0.2857,
    "latest_blocks": []
  }
}
```

The `GET /api/v2/stats` object, sent after each new block (after its `block` message) and every 15 s. In this
message `latest_blocks` is always empty: blocks arrive as `block` messages.

<!-- example ws resync -->
```json
{ "type": "resync", "reason": "lagged", "tip": { "height": 7, "hash": "0177b4c9cb6d1c1b0e5f1e6e1d6bd7c0d4c17d2dc8c5f0e0c3c4ef62b6e0d1a2", "time": 1796304456, "first_seen": 1796304458 } }
```

The client missed messages and should refetch what it shows over REST (`stats`, `blocks`, `mempool`), then carry
on. `reason`: `"too_far_behind"` (a resume more than 100 blocks back), `"unknown_hash"` (the resume hash isn't on
the best chain: it was reorged away), or `"lagged"` (the client read too slowly; the server closes the socket with
code `1013` right after, so reconnect with `from_height`).

### Resuming after a disconnect

Reconnect with `?from_height=<last height you have>&from_hash=<its hash>`, waiting 1 s, then 2 s, 4 s, … up to 60 s
between attempts (with some random jitter). After `hello` the server sends a `block` message for every block above
`from_height`, oldest first, if there are at most 100. If `from_hash` isn't the best chain's block at `from_height`,
or there are more than 100, it sends `resync` instead. `from_hash` is optional; without it only the height is used.
`from_height` above the tip is treated as the tip.

### Limits and backpressure

- At most 1,000 sockets at once by default (`--ws-max-connections`); beyond that the upgrade is answered `503`.
  Fall back to polling `GET /api/v2/stats` every 15–30 s.
- At most 16 sockets per client address (IPv4, or IPv6 /64) by default (`--ws-max-per-client`); beyond that the
  upgrade is answered `429 rate_limited`. Behind a reverse proxy the client address is taken from
  `X-Forwarded-For` when the proxy is trusted (`--trusted-proxy`, loopback by default).
- A request without the WebSocket upgrade is `426 upgrade_required`; an invalid `from_height`/`from_hash` is
  `400 invalid_input`.
- `Origin`: when the operator sets `--ws-allowed-origin` (the front end's origin, e.g. `https://explorer.<domain>`),
  other origins get `403 forbidden`. Without it any origin may connect: the feed carries only public data.
- Each socket has a queue of 256 messages. A socket that falls behind (a slow client) gets `resync` and is closed
  with `1013`; a write that blocks for 10 s closes it. A slow client never slows the server or other clients.
- On shutdown the server closes sockets with `1001`; reconnect as above.

## 5. Consistency guarantees

- Values match zebrad: heights, hashes, sizes, difficulty, value pools and chain supply are zebrad's
  (`getblock … 2`); output values and addresses are the transaction's own; fees and input values are computed from
  the outputs they spend; `hashrate_sols` uses zebrad's formula. The Regtest end-to-end test
  (`tools/explorer-tcash-regtest-e2e.sh`) checks them against zebrad.
- A response comes from one consistent snapshot of the index (one SQLite read transaction).
- Reorgs: the index rolls back to the fork point and applies the new chain before answering again; the WebSocket
  announces it with `reorg`.
