# Running a TCASH mining pool (stratum)

TCASH's reference pool is the Zcash Foundation's **s-nomp** (`zebra-mining` branch) with its
**node-stratum-pool** library and the native **equihashverify** share checker, adapted for TCASH
(CHANGES TB14a–TB14g). It speaks Zcash stratum ([ZIP 301](https://zips.z.cash/zip-0301)) to miners
and uses zebrad's `getblocktemplate` / `submitblock`:

```
miners (tcash-nheqminer, ...)  --stratum, TCP-->  s-nomp + stratum-pool  --JSON-RPC-->  zebrad (TCASH)
                                                        |
                                                      Redis (shares, stats)
```

| Part | Path | Licence |
|---|---|---|
| s-nomp (portal, share accounting, website) | `infra/s-nomp` | GPL-2.0 |
| node-stratum-pool (stratum server, share checks, block submission) | `infra/node-stratum-pool` | GPL-2.0 |
| equihashverify (native Equihash verifier) | `infra/equihashverify` | MIT |

s-nomp's README and `package.json` say MIT, but its `LICENSE` file is the GPL-2.0; we follow the
GPL-2.0. If you distribute the pool (modified or not), offer its source.

## What is TCASH-specific

- **Proof of work: Equihash (200, 9) with personalization `TcashPoW`.** Stratum has no field for
  it, so pool and miners are configured for it separately. The pool refuses to start unless the
  coin config names it (`coins/tcash/testnet.json`); a pool or miner left on Zcash's `ZcashPoW`
  connects normally and then has every share rejected as `invalid solution`.
- **zebrad builds the coinbase.** The pool mines zebrad's `coinbasetxn` unchanged: the whole block
  reward goes to zebrad's `[mining] miner_address`, with TCASH's branch ID. The pool's own
  `address` setting is only its identity.
- **Payouts are off** (launch decision). All block rewards go to the pool node's `miner_address`,
  which should be a TCASH unified address with an **Ironwood** receiver (`tcutest1…`), so coinbase
  is shielded from the start (transparent coinbase would have to be shielded to Ironwood before it
  can be spent anyway, PLAN P6). Distributing rewards to miners needs the TCASH wallet's payment
  adapter and is a later, reviewed change.
- Amounts are in **TCSH** (1 TCSH = 10^8 zatoshi).

## Requirements

- Linux x86-64 (Debian 12+, Ubuntu 22.04+; macOS works for development).
- **Node.js 22 LTS** (18 or newer; Node 10, which upstream used, is not supported).
- **Redis** 6 or newer, local to the pool.
- Build tools for the native modules: `build-essential python3 libsodium-dev libboost-dev`
  (Boost headers only). macOS: `brew install node@22 redis libsodium boost`.
- A **TCASH Testnet zebrad** built from this repository, synced, with at least one peer
  (zebrad only serves block templates when it believes it is at the chain tip). 4 vCPU, 8 GB RAM
  and 100 GB SSD is plenty for zebrad, Redis and the pool together on Testnet.

## 1. zebrad

```toml
[network]
network = "TcashTestnet"

[mining]
# A TCASH Testnet unified address with an Ironwood receiver, made on a trusted machine with
# tools/tcash-keygen (keep its seed offline). Use a key made for this pool and this network only.
miner_address = "tcutest1…"

[rpc]
listen_addr = "127.0.0.1:18532"   # never expose RPC beyond localhost
rpc_user = "pool"
rpc_password_file = "/etc/tcash-pool/rpc-password"
```

**RPC authentication.** zebrad's RPC can create blocks for its `miner_address` and reveals the node's
state, so every request needs credentials. The pool supports both of zebrad's schemes (CHANGES POOL-11):

- **Static credentials (recommended)**, as above. Make a random password once and let zebrad's and
  the pool's users read it through a shared group (here `tcash-rpc`; mode 0640, no access for others):

  ```sh
  sudo groupadd --system tcash-rpc
  sudo usermod -aG tcash-rpc <zebrad user> && sudo usermod -aG tcash-rpc <pool user>
  sudo install -d -m 0750 -g tcash-rpc /etc/tcash-pool
  head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n' | sudo tee /etc/tcash-pool/rpc-password >/dev/null
  sudo chgrp tcash-rpc /etc/tcash-pool/rpc-password && sudo chmod 0640 /etc/tcash-pool/rpc-password
  ```

  In the pool config the daemon entry is `"user": "pool", "passwordFile": "/etc/tcash-pool/rpc-password"`.
  zebrad reads the file at start, the pool at every request; to change the password, write the
  file and restart zebrad.
- **zebrad's cookie** (zebrad's default when no static credentials are set): zebrad writes
  `<cookie_dir>/.cookie` with mode 0600 at each start, so only a pool running as **zebrad's own
  user** can read it. Then the daemon entry is `"cookieFile": "<cookie_dir>/.cookie"`, and the pool
  picks up the new cookie after a zebrad restart by itself.

Don't run zebrad with `enable_cookie_auth = false` and no static credentials: its RPC is then open
to every local process. HTTP Basic sends the password in clear, so keep RPC on localhost.

Check it: `curl -s -u "pool:$(sudo cat /etc/tcash-pool/rpc-password)" -H 'content-type: application/json' --data '{"jsonrpc":"2.0","id":1,"method":"getblocktemplate","params":[]}' http://127.0.0.1:18532/`
must return a template (not "not synced").

## 2. Install the pool

```sh
git clone <TCASH source repository> tcash && cd tcash
infra/s-nomp/tcash/install.sh     # npm ci in equihashverify, node-stratum-pool, s-nomp; runs their tests
```

The three directories link to each other (`file:` dependencies), so install them with this script
rather than a single `npm ci`.

## 3. Configure

Copy the two examples out of the source tree and edit them:

```sh
sudo mkdir -p /etc/tcash-pool/pool_configs
sudo cp infra/s-nomp/tcash/config.example.json /etc/tcash-pool/config.json
sudo cp infra/s-nomp/tcash/pool_configs/tcash_testnet.json /etc/tcash-pool/pool_configs/
```

| File | Setting | Value |
|---|---|---|
| `pool_configs/tcash_testnet.json` | `address` | a TCASH Testnet transparent address (`Tm…`); zebrad must accept it (`validateaddress`) or the pool stops at start-up. It doesn't receive rewards |
| | `daemons[0]` | zebrad's RPC (`127.0.0.1:18532`) and its credentials: `user` + `passwordFile`, or `cookieFile` (§1) |
| | `ports` | stratum port (default 3333), start difficulty 0.001, vardiff 0.0002–64, target one share per 15 s |
| | `paymentProcessing.enabled` | `false` (keep) |
| | `blockRetention` | found blocks (and their rounds) kept in Redis while payouts are off; default 1000, 0 keeps all |
| `config.json` `defaultPoolConfigs` | `maxConnections` / `maxConnectionsPerIP` | stratum connections per pool process (default 10000) and per IP address (default 64); 0 turns a cap off. Raise the per-IP cap for a farm behind one NAT address. With `tcpProxyProtocol` the per-IP cap is off (every socket comes from the proxy) |
| | `handshakeTimeout` | seconds a new connection has to authorize (default 30) |
| | `banning` | an IP address whose last `checkThreshold` shares are at least `invalidPercent` % invalid is banned for `time` seconds; counted per address, across reconnects |
| `config.json` | `cliPort` | `0` (off). s-nomp's CLI port is unauthenticated and TCASH's pool doesn't use it (zebrad has no blocknotify); if you turn it on, keep `cliServer` on 127.0.0.1 |
| `config.json` | `website.stratumHost` | the public host name miners connect to (shown on the pool website) |
| | `website.host` / `port` | the stats website; keep it on localhost and put a reverse proxy in front if you publish it. It sends a Content-Security-Policy; its five cdnjs files are pinned by `integrity` hash, so a proxy must not rewrite them. `website.keyGenerator` stays unset (it would ask the daemon for `dumpprivkey`) and `adminCenter` off |
| | `redis` | the local Redis |

Difficulty: 1 is a share target of 2^243 − 1; TCASH Testnet's minimum block difficulty (PoW limit
2^251 − 1) is 1/256. Keep every difficulty above 0.000123: below that the target no longer fits in
the 256-bit value that `mining.set_target` sends, and miners get a wrong target.

Worker names are not checked against zebrad (`validateWorkerUsername: false`): zebrad's
`validateaddress` knows only transparent addresses, and with payouts off the name is only a label.

## 4. Run

```sh
cd infra/s-nomp
SNOMP_CONFIG=/etc/tcash-pool/config.json SNOMP_POOL_CONFIGS=/etc/tcash-pool/pool_configs node init.js
```

The start-up banner must show `Stratum Pool Server Started for tcash_testnet [TCSH] {equihash}`.
For a service, run that command from a systemd unit as an unprivileged user with `Restart=always`,
after `redis-server.service` and zebrad.

Firewall: open only the stratum port to the internet. zebrad's RPC port and Redis stay on
localhost (and the s-nomp CLI port, if you turn it on).

Run it with `SNOMP_CONFIG`: without it `node init.js` reads s-nomp's upstream `config.json`, which
is not TCASH's configuration.

**Capacity.** One pool process verifies shares one at a time on its event loop: a TCASH (200, 9)
share check takes about 0.2 ms (Apple M-series, POOL-13 measurement), so one process handles a few
thousand shares per second, while vardiff aims at one share per miner every 15 s. The per-process
connection cap (10000) is reached long before share checking saturates. For more, s-nomp's
`clustering` runs one process per CPU (each applies its own caps; bans are shared through the
master); it is untested with TCASH, and its processes pick their extranonce ranges at random, so
test it on Testnet before relying on it. Moving share verification to worker threads would be a redesign of stratum-pool's
synchronous share path and isn't needed at Testnet scale.

## 5. Miners

Miners must use Equihash (200, 9) with `TcashPoW`:

```sh
# tcash-nheqminer (docs/tcash/mining.md): CPU, and NVIDIA with a CUDA build
./nheqminer -l <pool-host>:3333 -u <TCASH address>.<worker> -t <threads>
```

Closed-source GPU miners are untested with TCASH; see [mining.md](mining.md) for their flags, and
always set the personalization explicitly (`--pers TcashPoW`). The pool also appends
`"200_9", "TcashPoW"` to each `mining.notify` (a non-standard s-nomp extension some miners read for
an automatic personalization); whether any closed-source miner's "auto" mode uses it is untested.

`tools/tcash-testminer` is a slow single-thread test miner for any platform: use it to check a pool
(`--personalization ZcashPoW` imitates a stock Zcash miner, whose shares must all be rejected).

## 6. Check it works

- **End-to-end test (any OS, Regtest):**
  `infra/s-nomp/tcash/e2e-regtest.sh zebra/target/release/zebrad tools/tcash-testminer/target/release/tcash-testminer [path/to/nheqminer]`.
  It starts a TCASH Regtest zebrad, Redis and the pool; TcashPoW shares must be accepted, the pool's
  blocks accepted by zebrad with Ironwood-only coinbases, and ZcashPoW shares all rejected. With a
  third argument it also runs tcash-nheqminer against the pool. On Regtest zebrad doesn't check PoW,
  so there the pool's share check is the PoW test; on Testnet zebrad checks every block too.
- **On a live pool:** Redis `hgetall tcash_testnet:stats` shows `validShares`, `invalidShares`,
  `validBlocks` and `invalidBlocks`. `invalidBlocks` must stay 0, and the log must have no
  `rejected a supposedly valid block`. Stale shares (`job not found`) after each new block are normal
  but should stay under ~2%.

## Troubleshooting

| Symptom | Cause |
|---|---|
| Pool exits with `parameters.personalization must be an 8-byte string` | The coin config has no TCASH PoW parameters; use `coins/tcash/testnet.json` |
| A miner connects but every share is `invalid solution`, then it is banned | The miner uses `ZcashPoW` (a stock Zcash miner, or `--pers auto`/`--coin ZEC`) |
| `Daemon reports address is not valid` | The pool `address` isn't a TCASH Testnet `Tm…` address |
| `Content-Type: application/json is required` | A pool build without TCASH's stratum-pool; reinstall with `install.sh` |
| `Daemon is still syncing` / no template | zebrad is not synced or has no peers |
| `Unauthorized RPC access` / `RPC password file … is empty` / `RPC cookie file …` | The pool's daemon credentials don't match zebrad's `rpc_user`/`rpc_password_file`, or the pool can't read the file (§1) |
| `Refused a connection from … (maxConnectionsPerIP)` | More connections from one address than `maxConnectionsPerIP`; raise it for a farm behind NAT |
| `getblocktemplate call failed … socket hang up` once in a while | Seen a few seconds after start in the Regtest test; the pool retries and continues. Under investigation |
