# TCASH Testnet faucet

A small service that gives testers a fixed amount of TCASH Testnet coins (**TCSH**, no value). It pays from one
Ironwood account in `tcash-wallet` (the TCASH fork of Zallet) by driving the wallet's JSON-RPC; the faucet itself
holds no keys. Design and acceptance criteria: [testnet-blocker plan §3](../../docs/plans/PLAN-TESTNET-BLOCKERS.md);
changes: CHANGES.md rows TB13a–TB13j. Settings decided by the owner: PLAN P38.

This README is the public, generic guide. The team's deployment (host, domain, account, captcha keys) is kept in the
private operations repository. Placeholders in angle brackets (`<WALLET_RPC_PORT>`) stand for your own values.

```
browser ── HTTPS ──▶ reverse proxy (TLS) ──▶ tcash-faucet 127.0.0.1:8080 ──JSON-RPC──▶ tcash-wallet 127.0.0.1
                                               │ SQLite: queue, limits           │ keys, notes, proving
                                               ▼                                  ▼
                                        captcha provider (siteverify)      zebrad (TCASH Testnet)
```

Standard library Python only (3.9 or newer): nothing to install but `python3`.

## Addresses

| Paid | Refused (with a reason) |
|---|---|
| TCASH Testnet unified addresses `tcutest1…` **with an Ironwood receiver**; the payout goes to that receiver, in the Ironwood pool | Every Zcash address (`t1`, `t3`, `tm`, `t2`, `u1`, `utest1`, shielded `z…`, TEX) |
| Transparent `Tm…` (P2PKH) and `T2…` (P2SH) | Other TCASH networks (Mainnet `T1…`, `tcu1…`, `tcpq1…`; Regtest `tcuregtest1…`, `tcpqregtest1…`) |
| Post-quantum transparent `tcpqtest1…` (PQ3; `tcash-wallet` pays them since P36, CHANGES WPQ-3) | |
| | Unified addresses without an Ironwood receiver |
| | Legacy-prefix addresses (`tcstest1…`): not a supported TCASH address |
| | TEX addresses (`tctextest1…`): ZIP 320 requires transparent-only inputs, and the faucet pays from Ironwood |

TCASH Testnet and Regtest share transparent prefixes, as Zcash's do, so `Tm…` addresses are valid on both. The
wallet re-checks every recipient when it builds the transaction (CHANGES ZL4).

## How payouts work

- A request is checked in this order: address → captcha → limits. Accepted requests are queued in SQLite.
- Every `FAUCET_INTERVAL_SECONDS` one worker pays up to `FAUCET_MAX_BATCH` queued requests in **one** `z_sendmany`
  from the faucet's unified address (one output per address), and waits for the wallet to prove and broadcast it.
  Only one transaction is in flight at a time, so payouts never compete for the same notes. Every payout spends
  Ironwood notes; Ironwood change stays in the faucet's account. The fee is the wallet's ZIP 317 fee, 400 zatoshi
  per logical action (PLAN P26).
- A sent payout is followed until it has `FAUCET_CONFIRMATIONS` confirmations. If the wallet reports it **expired**
  (never mined, or reorged out, before its expiry height) it is paid again, once the wallet has itself scanned up to
  the expiry height (`fully_synced_height`; the wallet reports `expired` from the node's tip, so a wallet that is
  behind would call a mined transaction expired); an expired transaction can never be
  mined, so this can't pay twice. Nothing else triggers a re-pay.
- "Insufficient funds" (for example while the only notes left are change waiting for a confirmation) just leaves
  the batch queued. Other errors are
  retried up to `FAUCET_MAX_ATTEMPTS` times; then the request is marked failed and stops counting against the limits,
  so the tester can ask again. If the faucet restarts while a payout is with the wallet, it asks the wallet for the
  outcome; if the wallet no longer knows the operation, the request is marked failed and **not** re-sent.
- **Payouts in doubt.** If the wallet's answer to `z_sendmany` is lost (a timeout, a reset, a garbled reply: anything
  but a refused connection), the wallet may have sent it anyway. The requests go to status `unknown` (shown to the
  tester as `sending`), keep counting against the limits and the daily cap, and are **never sent again blindly**.
  Each round the faucet looks for the wallet's operation (`z_getoperationstatus`) and then for a wallet transaction
  paying exactly those outputs (`z_listtransactions`); it queues them again only when, 10 minutes
  after the send, the wallet has neither the operation nor any outgoing transaction the faucet can't account for.
  New batches wait while a doubt is that fresh. Anything else logs `PAYOUT IN DOUBT` once and keeps `/healthz` at
  503 (`payouts in doubt`) until resolved by hand: check the wallet (`z_listtransactions`), then in the state
  database set those rows to `sent` with their `txid` (paid) or to `queued` (provably not paid).
- Independently of the request rows, the zatoshis handed to the wallet in a window are capped at the daily cap
  (a hand-over that provably paid nothing, such as a failed operation, is released).

## Limits

Over a sliding window of `FAUCET_WINDOW_HOURS` (default 24):

- `FAUCET_PER_ADDRESS` payouts per address (default 1);
- `FAUCET_PER_IP` payouts per client network: an IPv4 /24 or an IPv6 /64 (default 1);
- `FAUCET_PER_IPV6_48` payouts per IPv6 /48 (default 4 × `FAUCET_PER_IP`): one site's /48 holds 65,536 /64s;
- at most `FAUCET_DAILY_CAP` TCSH promised in total (default 200);
- at most `FAUCET_MAX_QUEUE` requests waiting, and never more promised than the wallet's spendable balance.

Admission and recording are one SQLite transaction under one lock, so parallel requests can't pass a limit together.
The limits are also checked before the captcha, so a refused client costs no captcha call.
Refusals use HTTP 429 (limits, with `Retry-After`) or 503 (`empty`, `busy`).

`POST /api/request` takes `Content-Type: application/json` only (else 415) and refuses requests from other sites
(`Sec-Fetch-Site` cross-site or same-site, or an `Origin` other than the requested host: 403). A connection idle for
20 s is closed, and at most 64 requests are handled at once (more wait in the listen backlog).

**Privacy.** The client IP is never stored or logged. The database keeps an HMAC-SHA256 of the client's /24 or /64
under a random key created on first start (`ip-hash.key` in the state directory, mode 0600), and the payout
address (needed for the per-address limit). Finished rows are deleted after `FAUCET_RETENTION_DAYS` (default 7).

## Captcha

`FAUCET_CAPTCHA` must be set. **The public Testnet faucet uses `turnstile` (Cloudflare Turnstile, PLAN P38).**
`hcaptcha` is also supported (same server-side `siteverify` check), and `none` is for tests and private runs only
(logged as a warning). Give the provider's site
key in `FAUCET_CAPTCHA_SITE_KEY` and its secret in the file named by `FAUCET_CAPTCHA_SECRET_FILE`. If the provider
can't be reached, requests are refused (fail closed). The page loads the provider's script only when a captcha is on,
and its Content-Security-Policy allows only that provider.

## API

| Method and path | Answer |
|---|---|
| `GET /` | The page |
| `GET /api/status` | `network`, `ticker` (`TCSH`), `amount`, `balance`, `low_balance`, `wallet_ok`, `synced_height`, `paid_in_window`, `window_cap`, `queued`, `limits`, `captcha` |
| `POST /api/request` with `{"address": "…", "captcha": "<token>"}` | `202 {"token", "status": "queued", "kind", "amount", "ticker"}`; or `400`/`403`/`429`/`503 {"error": <code>, "message", "retry_after"}` |
| `GET /api/request/<token>` | `status` (`queued`, `sending`, `sent`, `confirmed`, `failed`), and `txid` once sent |
| `GET /healthz` | `200 ok`, or `503` with `wallet unavailable`, `payouts in doubt` or `balance low` (point your uptime monitor here) |

Error codes: `no_address`, `invalid`, `wrong_network`, `no_ironwood_receiver`, `unsupported_address`, `tex_not_supported`,
`pq_not_supported`, `captcha`, `address_limited`, `ip_limited`, `daily_cap`, `busy`, `empty` (faucet out of coins).
Amounts are strings with 8 decimals, in TCSH.

## Configuration

Environment variables, or a `KEY=VALUE` file given with `--env-file` (the environment wins). See
[`faucet.env.example`](faucet.env.example). Secrets are only ever read from files (`*_FILE`), never from the
environment file or the command line.

| Variable | Default | |
|---|---|---|
| `FAUCET_NETWORK` | `testnet` | `testnet`, or `regtest` for tests |
| `FAUCET_LISTEN` | `127.0.0.1:8080` | `[::1]:8080` for IPv6 |
| `FAUCET_TRUSTED_PROXIES` | (none) | Comma-separated proxy addresses or networks (`127.0.0.1`, `173.245.48.0/20`) whose `X-Forwarded-For` is used: all its lines, right-most untrusted hop. Behind a CDN, list the CDN's ranges too |
| `FAUCET_WALLET_RPC_URL`, `FAUCET_WALLET_RPC_USER`, `FAUCET_WALLET_RPC_PASSWORD_FILE` | required | The wallet's JSON-RPC |
| `FAUCET_ACCOUNT`, `FAUCET_FROM_ADDRESS` | required | The faucet account's UUID and its unified address; the faucet refuses to start if the address isn't a unified address of `FAUCET_NETWORK` with an Ironwood receiver, or the wallet doesn't know the account |
| `FAUCET_CAPTCHA`, `FAUCET_CAPTCHA_SITE_KEY`, `FAUCET_CAPTCHA_SECRET_FILE` | required / — / — | See "Captcha" |
| `FAUCET_AMOUNT` | `1` | TCSH per payout |
| `FAUCET_WINDOW_HOURS`, `FAUCET_PER_ADDRESS`, `FAUCET_PER_IP`, `FAUCET_PER_IPV6_48`, `FAUCET_DAILY_CAP`, `FAUCET_MAX_QUEUE` | `24`, `1`, `1`, `4`, `200`, `500` | See "Limits" |
| `FAUCET_LOW_BALANCE` | `20` | TCSH; below it the log says `BALANCE LOW` once and `/healthz` returns 503 |
| `FAUCET_MAX_BATCH`, `FAUCET_INTERVAL_SECONDS`, `FAUCET_CONFIRMATIONS`, `FAUCET_MAX_ATTEMPTS` | `20`, `10`, `3`, `3` | See "How payouts work" |
| `FAUCET_STATE_DIR`, `FAUCET_IP_KEY_FILE` | `/var/lib/tcash-faucet`, `<state dir>/ip-hash.key` | SQLite database and the HMAC key |
| `FAUCET_RETENTION_DAYS` | `7` | |
| `FAUCET_EXPLORER_TX_URL` | (none) | e.g. `https://<EXPLORER HOST>/tx/{txid}`, to link payouts |
| `FAUCET_LOG_LEVEL` | `INFO` | |

## Setting up

1. **Node and wallet.** Run a TCASH Testnet `zebrad` (see [`docs/tcash/operators.md`](../../docs/tcash/operators.md))
   and `tcash-wallet` on the same host, both with RPC on `127.0.0.1` only. Use a wallet that holds **only** the faucet's
   funds. Create its RPC user with `tcash-wallet add-rpc-user faucet` (put the printed `pwhash` in its `zallet.toml`
   and the password in `/etc/tcash-faucet/wallet-rpc-password`, mode 0600 root).
2. **The faucet's account and address.** `z_listaccounts` gives the account UUID; `z_getaddressforaccount <uuid>`
   gives its unified address `tcutest1…`, whose `z_listunifiedreceivers` must list the RPC field `orchard` (Ironwood).
3. **Fund it by mining to that address.** Set it as the miner address of a miner you run, for example a zebrad with
   the internal miner or the pool's node:

   ```toml
   [mining]
   miner_address = "<tcutest1… FAUCET UNIFIED ADDRESS>"
   ```

   On TCASH the coinbase then pays that address's Ironwood receiver, in the **Ironwood** pool (CHANGES Z8), so the
   coins are already shielded and the faucet can pay them out directly (P6 forbids spending transparent coinbase
   anywhere but into a shielded pool). The wallet's default address also has a PQ3 receiver; zebrad pays the
   Ironwood receiver first (PQ-Z4), never the PQ3 one while an Ironwood receiver exists. Do not mine to a bare
   `tcpq…` address for the faucet: that coinbase is PQ3. Each block pays 2.08333333 TCSH. `tcash-wallet` spends
   coinbase, Ironwood included, only after 100 confirmations (PLAN P42), so a new faucet can pay out about
   100 blocks after its first mined block. Coins can also be sent to the address from any Ironwood wallet. With the defaults
   (1 TCSH per request, 200 TCSH per day) the faucet needs about 96 blocks' worth of coinbase per day at full use.
4. **Install** (as root):

   ```bash
   install -d /usr/local/lib/tcash-faucet /etc/tcash-faucet
   cp -r infra/faucet/tcash-faucet infra/faucet/tcash_faucet /usr/local/lib/tcash-faucet/
   install -m 0644 infra/faucet/faucet.env.example /etc/tcash-faucet/faucet.env   # then edit it
   install -m 0600 /dev/null /etc/tcash-faucet/captcha-secret                      # then write the secret
   install -m 0644 infra/faucet/tcash-faucet.service /etc/systemd/system/
   systemctl daemon-reload && systemctl enable --now tcash-faucet
   journalctl -u tcash-faucet -f
   ```

   The unit runs as a dynamic unprivileged user with a strict sandbox; the secrets reach it through systemd
   credentials, and it can write only its state directory.
5. **Reverse proxy.** Terminate TLS in front of `127.0.0.1:8080` and set `X-Forwarded-For`, e.g. with Caddy:
   `<FAUCET HOST> { reverse_proxy 127.0.0.1:8080 }`. Keep the wallet and node RPC ports closed to the network.
6. **Monitoring.** Watch `GET /healthz` and alert on the `BALANCE LOW` and `PAYOUT IN DOUBT` log lines.

One-off run in a shell, for testing: `python3 -I infra/faucet/tcash-faucet --env-file <FILE>`.

## Tests

- Unit tests: `python3 -m unittest discover -s infra/faucet/tests` (no network; a fake wallet and a stand-in
  captcha provider).
- End to end on TCASH Regtest, with real `zebrad` and `tcash-wallet` release builds:
  `tools/faucet-tcash-regtest-e2e.sh zebra/target/release/zebrad wallet/backends/zebra/target/release/tcash-wallet-zebra`.
  It mines 21 blocks to the faucet's unified address (Ironwood coinbase, spendable at once), pays a unified
  address and a `Tm…` address and checks they arrive (pools, amounts, fees), checks every refusal and limit (also
  across a restart), sends 30 parallel requests against the cap, and checks the balance alarm.
