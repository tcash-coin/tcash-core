# `tcash` JSON output and exit codes

Schema **`tcash.cli/1`**. Every `tcash` command accepts `--json`. It then prints exactly one JSON
document on stdout (one line) and nothing else on stdout; progress, if any, goes to stderr. Within
`tcash.cli/1`, fields are only ever added, never removed or changed in meaning. A breaking change
gets a new schema name (`tcash.cli/2`).

## Envelope

Success:

```json
{"schema": "tcash.cli/1", "command": "node start", "ok": true, "data": {}, "warnings": [],
 "update_available": null}
```

Failure (the process exits with `error.exit_code`):

```json
{"schema": "tcash.cli/1", "command": "init", "ok": false,
 "error": {"code": "already_exists", "exit_code": 4, "message": "…", "hint": "…"},
 "warnings": [], "update_available": null}
```

| Field | Type | Meaning |
|---|---|---|
| `schema` | string | `tcash.cli/1` |
| `command` | string | The command, e.g. `init`, `node start`, `wallet balance`. Empty for a usage error found while parsing |
| `ok` | bool | `true` on success (exit 0) |
| `data` | object | Success only: the command's result (below) |
| `error.code` | string | Failure only: a stable code (table below) |
| `error.exit_code` | int | The process exit status |
| `error.message` | string | What went wrong, for people |
| `error.hint` | string or null | What to do next. When one command does it, the hint contains `run: <command>` with the exact, non-interactive command line (placeholders in `<ANGLE BRACKETS>` must be filled in); `doctor`'s `fix` and `next_steps` follow the same rule |
| `warnings` | array of strings | Things that worked but deserve attention |
| `update_available` | object or null | A newer signed release than the installed one, found by the daily update check ([below](#update-check)); `null` when there is none, the check is off or it failed. Never changes `ok` or the exit code |

One command, `doctor`, can fail with data: then `ok` is `false` and both `error` and `data` are
present.

Amounts are integers in zatoshis (`…_zat`; 1 TCSH = 100,000,000 zat). Paths are absolute. Times
are Unix seconds.

## Update check

Every command except `install` and `update` checks, **at most once a day**, whether a newer
signed release exists (PLAN P54), and says so; it **never installs or restarts anything**.

```json
"update_available": {"version": "v0.1.1-testnet", "installed": "v0.1.0-testnet",
 "url": "https://github.com/tcash-coin/tcash-core/releases/tag/v0.1.1-testnet", "supported": true,
 "local_build": false, "command": "tcash update",
 "message": "tcash v0.1.1-testnet is available (installed: v0.1.0-testnet): run `tcash update`"}
```

- `version`: the newest release, strictly newer than `installed`, the last release installed
  here (versions ordered as `install` orders them). The same or an older release is never
  announced.
- `supported: false`: the release is signed with a minimum version (`min=`) above `installed`:
  the installed version is **no longer supported** and `message` says so; update soon.
- `local_build: true`: local builds (`--from-dir`) are installed now; `installed` is the last
  release installed before them. Nothing is checked before a release has been installed here.
- `url`: the release page (or `config.toml`'s `release.url` when set). `command`: what installs
  it, to run **only if the person agrees** (cli/AGENTS.md).
- Without `--json`, the `message` is one line on stderr after the output; stdout is unchanged.

How: it downloads `SHA256SUMS` and `SHA256SUMS.minisig` of the newest release (GitHub's
`releases/latest/download/`, or `release.url`) and verifies them exactly as `install` does (a
trusted key, the trusted comment's version and `min=`); an unverified answer is ignored, so a
notice can't be faked by the network. It runs beside the command with a 3 s limit (a command that
ends sooner waits at most until then, once a day); any failure is silent. The time of the last
attempt and the verified answer are kept in `~/.tcash/update-check.json` (with `last_error`, for
debugging), so there is at most one request a day. **Privacy:** the request tells the release host
(GitHub) this computer's IP address and that it runs `tcash`. It uses the proxy in `ALL_PROXY`,
`HTTPS_PROXY` or `HTTP_PROXY` if set (the first one set; `socks5h://`, `socks5://`, `socks4a://`,
`socks4://`, `http://` or `https://`; hosts in `NO_PROXY` are reached directly), exactly as
`install` does: a proxy that is set but malformed or unreachable means no check, never a direct
connection. **Off:** `update_check = false` in `~/.tcash/config.toml`
(a top-level key), or the environment variable `TCASH_NO_UPDATE_CHECK=1`.

## Exit codes

| Exit | `error.code` | Meaning | Typical next step |
|---|---|---|---|
| 0 | | Success | |
| 1 | `internal` | Unexpected failure (I/O error, bug) | Read `message` |
| 2 | `usage` | Bad arguments or config values | Fix the command or `config.toml` |
| 3 | `not_initialized` | No `config.toml`, or no wallet yet | `tcash init`, `tcash install` |
| 4 | `already_exists` | Refused to overwrite something (wallet, config, file) | Nothing: the existing data is kept |
| 5 | `verification_failed` | A signature, checksum or installed binary did not verify | Don't use the files; reinstall |
| 6 | `not_running` | The node or wallet is not running or not answering | `tcash node start` |
| 7 | `checks_failed` | `tcash doctor` found a failing check | Read `data.checks` |
| 8 | `confirmation_required` | Needs a confirmation; no prompts without a terminal | The command in `error.hint`: `--yes`, or `--backup-confirmed` for the seed's backup |
| 9 | `unsupported` | Not supported (yet), or not on this network or OS | |
| 10 | `timeout` | Waited longer than the time limit | Retry; `tcash node logs` |
| 11 | `binary_missing` | A required binary is not installed | The command in `error.hint`: `tcash install`, or until a release is signed `tcash install --from-dir <DIR>` |
| 12 | `backup_required` | The seed's backup must be confirmed first. Not returned since PLAN P58 (no backup gate); kept for the wallet's own refusal, should a hand-edited config ask for one | `tcash wallet backup --confirm` |
| 13 | `network` | A download failed | Check the connection or URL |
| 14 | `rejected` | The node or wallet refused the request (e.g. insufficient funds) | Read `message` |
| 15 | `busy` | Another `tcash` command is changing the data directory | Wait, then retry |
| 16 | `rollback_refused` | `install`/`update` refused a release older than the installed one (a rollback) | Nothing to run: keep the installed release and tell the person. **Never add `--allow-downgrade` on your own**: only the person can ask for a downgrade |
| 17 | `archive_mismatch` | `install`/`update` was offered the installed version with another archive: a signed release never changes, so this may be tampering | Nothing to run: keep the installed release, tell the person and report the release URL. **Never add `--allow-downgrade` on your own** |
| 18 | `no_peers` | `mine start` (solo) refused: the node found no peers within 90 s, so mining alone would mine a chain of its own (PLAN P61 (2)). Mining stays as it was | Fix the connection (outgoing port 18533; `tcash doctor`'s `peers` check), then `tcash mine start` |

## Behaviour for scripts and agents

- **No prompts without a terminal.** With `--json`, or when stdin or stderr isn't a terminal, a
  command that needs a confirmation fails with exit 8 instead of asking. `--yes` confirms,
  except the seed's backup, which needs `--backup-confirmed`.
- **Idempotent.** Repeating a command that has already taken effect succeeds and changes nothing
  (`node start` on a running node, `mine stop` when not mining), except where noted: `init`
  never overwrites and fails with exit 4 the second time, and **`wallet send` and `wallet shield`
  are not idempotent**: each run that succeeds makes a new transaction. After a `send` or
  `shield` failed with exit 1, 6 or 10 (the answer was lost or unreadable, the wallet stopped, or
  the transaction was still being built; `message` says "outcome unknown" or names the
  operation), the payment may have left: never repeat it blindly. Run
  `wallet operations --json` (with `--id <OPID>` when the error names one) and
  `wallet balance --json` first; the error's `hint` says so. Exit 14 whose `message` says "kept
  by the wallet" (with the transaction id, `kept by the wallet as <TXID>`, from a wallet of this
  release on) means the wallet built and stored the transaction but the node did not take it
  yet: the wallet hands it to the node again at each new block, so it may still be paid. Don't
  repeat it either. Any other exit 14, and every other exit code, sent nothing.
- **Secrets** (the seed phrase, RPC cookies, the wallet's identity) never appear in arguments, in
  JSON output or in logs. They are read from and written to files with owner-only permissions.

## Addresses

Every command names an address's type with one field, `address_type`, and one vocabulary:

| `address_type` | Looks like (Testnet) | What it is | Amounts |
|---|---|---|---|
| `unified` | `tcutest1…` | A unified address. The wallet's have an Ironwood receiver and a post-quantum PQ3 receiver (PLAN P39); payers and zebrad's miner pay the Ironwood one | Private (Ironwood) |
| `pq` | `tcpqtest1…` | A bare post-quantum transparent address (PLAN P36) | Public; shield before spending (`wallet shield`) |
| `transparent` | `tm…`, `t2…` | A legacy transparent address | Public; shield before spending |

`wallet address` returns `address_type` with `kind` (which address was asked for: `--kind
ironwood`, the default, and `--kind unified` both give a `unified` address); `mine start`,
`mine stop` and `mine status` return `address_type` for the address coins go to, with
`address_kind`, its older name (`pq_transparent` there means `pq`).

## Synced

One definition, used by `status` (`sync`), `status --wait synced`, `node status` (`synced`),
`wallet balance` (`synced`, `node_synced`) and `doctor`'s `sync` check:

- **The node is synced** (`node_synced`) when its RPC answers, its height is at most **10 blocks**
  below `estimated_height` (zebrad's estimate of the network's height, from the tip's time and
  the target spacing: it runs ahead while the next block is late, and 10 blocks is about 4
  minutes on the Testnet), and, except on Regtest, it has **at least one peer** (always: synced
  implies a peer). On Regtest the estimate means nothing and only the RPC counts. It also needs
  zebrad's **mempool active** (`mempool_active` not `false`): zebrad takes transactions only once
  its own peer-based sync check says it reached the tip, up to about 30 s after the height rule
  above, so synced means a payment can be sent. `mempool_active` is `null` when the node doesn't
  say (then it doesn't count).
- **A late block isn't falling behind:** when `mempool_active` is `true` (zebrad found the tip
  from its peers since it started) and the node has a peer, the node stays synced up to **60
  blocks** below `estimated_height` (25 minutes on the Testnet), since the estimate is only a
  clock: a wait of 10 blocks' time (250 s) for the next block comes by chance about once a week,
  one of 60 never. `sync`'s description then says the next block is late. Further behind, it is not synced
  and the description says no block came for a long time (the node may be catching up after a
  pause, cut off from the network, or the network may have stalled): `tcash doctor` shows the
  peers.
- **The wallet is synced** (`wallet_synced`) when it has scanned exactly up to the node's tip
  (`wallet_height` equals the node's height as the wallet sees it), so a balance includes every
  block the node has. A wallet that has just started reports the tip some seconds before it
  answers its balance: `balance_ready` (in `status`'s `sync`) is `false` until it does, and
  keeps `synced` `false` (`null`: no account yet, or not asked because the wallet isn't at the
  tip).
- **A wallet without its account yet** (`wallet_has_account` `false` in `status`'s `sync`): `tcash
  init` makes the wallet; `mine start` or `wallet address` makes its account. Until then a wallet
  that answers has nothing to scan, so it counts as synced (`wallet_synced` `true`) and doesn't
  hold up `status --wait synced`; the description says "wallet ready, no account yet". A wallet
  that doesn't answer is never synced ("wallet not answering yet"). `null` when there is no
  wallet.
- **A restored wallet is recovering** (`wallet_recovering` in `status`'s `sync`, `recovering` in
  `wallet balance`) from the first wallet command after `init --restore` (which recovers the
  account from the chain's start, [`init`](#init)) until the wallet has stayed synced for 20 s
  (two of its checks for further post-quantum `tcpq` addresses, each of which can start another
  scan): `true` keeps `synced` `false`, since earlier payments may still be missing. `false`
  otherwise, also for a wallet that was created new; `null` in `sync` when there is no wallet.
- **Synced** (`synced`) means both (the node alone when there is no wallet yet), and no recovery
  in progress.

## Commands

### `init`

`tcash init [--network testnet|regtest] [--restore [--phrase-file PATH|-]]` (default: `testnet`;
Mainnet is refused until it launches)

```json
{"home": "/home/u/.tcash", "network": "regtest", "config_file": "/home/u/.tcash/config.toml",
 "wallet": {"state": "pending_install"}, "next_steps": ["tcash install --from-dir <DIR>"]}
```

The install step in `next_steps` is `tcash install` when a release key is known: the TCASH
Testnet release key is built in (PLAN P48). (Builds with no key built in and none in `config.toml`
say `tcash install --from-dir <DIR>` instead; a release install would fail with exit 5.)

`wallet` (also in `install`'s output):

| `wallet.state` | Meaning |
|---|---|
| `pending_init` | `install` ran before `init` (the one-line installer does, PLAN P57): `next_steps` is `["tcash init"]`, which creates the config and the wallet |
| `pending_install` | Created by `tcash install` once `tcash-wallet` is installed |
| `pending_restore` | `--restore` before install: run `tcash install`, then `tcash init --restore` again |
| `created` | Created now and usable at once; also `wallet_dir`, `seed_fingerprint` (public), `restored`, `backup_required` (the phrase's backup is not confirmed yet: a reminder, not a gate, PLAN P58) |
| `existing` | A wallet already existed and was kept |

With the binaries installed, `init` creates the wallet at once and `next_steps` is `["tcash mine
start"]`. No network makes the wallet wait for its backup (PLAN P58): addresses and mining work
straight away, and `status`, `mine start` and `doctor` remind until the backup is confirmed. The
text output names the wallet's directory (`~/.tcash/wallet/<network>/`) and says "View your
recovery phrase any time: tcash wallet backup --show" (on the person's own terminal; the phrase
is never in JSON).

`init` refuses with exit 4, changing nothing, when a wallet exists, when `config.toml` exists for
another network, or when there is nothing left to do. `--restore` reads the phrase from a terminal
prompt, or from `--phrase-file` (`--mnemonic-file` is an alias; lines starting with `#` are ignored; `-` is stdin; at most 4096 bytes); never from
an argument. Before the wallet sees it, `tcash` checks the phrase against the BIP 39 English word list
and its checksum: a wrong word count is exit 2; an unknown word (named by its position only, never
the word) or a wrong checksum is exit 14 (`rejected`), and nothing is created. If the wallet still
refuses it, exit 14 with a fixed message: the wallet's own error output is never shown, since it
can quote words of the phrase.

A restored wallet recovers its history (audit T1): the first command that needs the wallet's
account (`wallet balance`, `wallet address`, `mine start`) creates account 0 with
`z_recoveraccounts` from the chain's start (birthday height 1, the first block a TCASH wallet
scans), not from the current tip as for a new wallet, so payments made to the phrase before the
restore are found, post-quantum `tcpq` ones included (the wallet watches 20 unused `tcpq`
addresses beyond the last one paid, and more as payments are found). Until that scan is over,
`wallet balance` and `status` report it recovering ([Synced](#synced)): `recovering: true`,
`synced: false`, a warning with the command to wait (`tcash status --wait synced --timeout
3600`). It is safe to interrupt: the account is made at most once (`tcash` checks the wallet's
accounts first), and a restarted wallet goes on scanning. A wallet restored with an older `tcash`
already has an account whose history starts at the tip, and is not changed: stop it (`tcash node
stop`), move its directory `~/.tcash/wallet/<network>/` away, and run `tcash init --restore`
again (the node's chain is kept).

### `install`, `update`

`tcash install [--from-dir DIR]... [--url URL] [--version V] [--allow-downgrade] [--gpu]`; `tcash update [--url URL] [--version V] [--allow-downgrade]`

```json
{"source": "release", "release_version": "v0.1.0-testnet", "previous_version": null,
 "changed": true, "signature_verified": true,
 "binaries": [{"name": "zebrad", "path": "/home/u/.tcash/bin/zebrad", "sha256": "…"}],
 "missing_optional": ["tcash-nheqminer"], "macos_quarantine": null}
```

- `source`: `release` (signed) or `local` (`--from-dir`; a warning says it is not signature-verified).
- `previous_version`: the release installed before, `"local"` for local builds, or `null`.
- `changed: false`: the same binaries were already installed and intact; nothing was done.
- `binaries` includes `tcash` itself when the source has it (the release archive does since
  REL2-1); it is optional, and a source without it leaves an installed `bin/tcash` in place
  (unlisted in the manifest), since it may be the `tcash` running.
- Exit 11 when a required binary (`zebrad`, `tcash-wallet`, `tcash-wallet-zebra`) is missing:
  `message` names every missing one, and for `--from-dir` `hint` gives the commands that build them
  all into one directory (`tools/build-local.sh`, with this source tree's paths when a `--from-dir`
  or the working directory is in one, else `<CHECKOUT>` placeholders) and install them. Nothing is
  installed.
- A release is installed only if `SHA256SUMS.minisig` verifies with a trusted key, its trusted
  comment is `TCASH <version>` (optionally `TCASH <version> min=<version>`) for the archive's
  version, every archive in `SHA256SUMS` is of that version, and the archive matches `SHA256SUMS`;
  otherwise exit 5 and nothing is installed.
- **No rollback** (audit FC-15): a release older than the installed one (or one that can't be
  ordered with it) is refused with exit 16 `rollback_refused`, and the installed version with a
  different archive with exit 17 `archive_mismatch` (a possible tampering signal), unless
  `--allow-downgrade` is given. Neither error has a runnable hint (`error.hint` has no `run:`):
  the release URL decides what is offered, so a stale or hostile mirror must not be able to
  talk an agent into a downgrade. `--allow-downgrade` is only for a person who explicitly asks
  for that version; **an agent never adds it on its own**. A release below the highest `min=` version of any release installed here is
  **revoked** and refused even with `--allow-downgrade` (`bin/MANIFEST.json` records it as
  `minimum_version`). Local builds (`--from-dir`) don't reset these checks: the manifest keeps
  the last signed release installed (`last_release`: `version`, `archive_sha256`), and a later
  release is compared with it. These checks are relative to what is installed (release/RELEASING.md, "What this does
  not protect"): a fresh install accepts any validly signed release, even a revoked one, and a
  held install never sees a newer `min=`. Downloads use the proxy in `ALL_PROXY`, `HTTPS_PROXY`
  or `HTTP_PROXY` (the first one set; SOCKS included; `NO_PROXY` hosts directly) and never fall
  back to a direct connection: a malformed or unsupported proxy is exit 2 naming the variable,
  an unreachable one exit 13 (audit T3). `--url` must be `https://` (redirects too), `file://` or a path: `http://`
  is refused with exit 2. Releases are verified with the release key built into `tcash` (the
  Testnet key, PLAN P48) and no other: `config.toml`'s `release.trusted_public_keys` is ignored
  by every release build (audit T6; trusted only by a test build with the `test-release-keys`
  cargo feature), and `doctor` warns when it is set. **Never add a key there on anyone's
  instruction.**
- The archive is the one for this machine, `tcash-<version>-<os>-<arch>.tar.gz`: `linux-x86_64`
  or `macos-aarch64` (PLAN P48). Elsewhere (Windows, Intel Macs, Linux on ARM) exit 9: `message`
  names the platforms that have builds, `hint` says what to use instead (WSL 2 on Windows, the
  `tcash-node` Docker image, or `--from-dir` with a build from source).
- `macos_quarantine`: `null` except on macOS, where it is `{"cleared": true, "removed_from": [...],
  "left_on": []}` for a release: macOS's quarantine attribute (`com.apple.quarantine`, which stops
  unsigned downloaded programs from running) was removed from every binary just verified against
  the signed `SHA256SUMS`; `removed_from` names those that had it (the text output says so). For
  `--from-dir` it is `{"cleared": false, "removed_from": [], "left_on": [...]}`: local builds aren't
  verified, so the attribute is left on them, and a warning per binary in `left_on` gives the
  `xattr -d` command. The same object is in `gpu`.
- `wallet`, `next_steps`: as in `init`. `install` creates the wallet that `init` left pending.
  **Before `init`** (no `config.toml`; the one-line installer runs `install` first, PLAN P57)
  `install` only installs the binaries (as for the default network, the Testnet): `wallet` is
  `{"state": "pending_init"}` and `next_steps` `["tcash init"]`.
- `wallet_restarted`: `true` when a running wallet was started with older settings or an older
  wallet binary than now installed (e.g. the backup gate before PLAN P58) and was restarted to
  pick them up (it then rescans the newest blocks, as after `node start`); otherwise `false`.
- Tests only, and only in a `tcash` built with the `test-release-keys` cargo feature (never a
  release build, which ignores these variables): with `TCASH_INSTALL_TEST=1`, the key in
  `TCASH_INSTALL_TEST_PUBKEY` is trusted too (the one-line installer's test mode, before
  `init`); a warning says so.
- `update` installs the newest release exactly as `install` does, **`tcash` itself included**
  (self-update: `bin/tcash` is replaced in place); a running node keeps the old binaries until
  it is restarted (a warning says so).
- `gpu`: `null`, or with `--gpu` the same report (`source`, `release_version`, `changed`,
  `signature_verified`, `binaries`) for the separate GPL-3.0 GPU miner package
  `tcash-nheqminer-cuda-<version>-linux-x86_64.tar.gz` (PLAN-ONBOARDING §7.1): from the same
  release and verified the same way (the signed `SHA256SUMS` lists both archives), or from
  `--from-dir`; recorded in `bin/MANIFEST-gpu.json`; a warning names its licence. Once installed,
  later installs and updates refresh it too (a warning if they can't). Exit 9 where the release
  has no GPU package (anything but Linux x86-64). A release GPU package must be of the installed
  release's version (FC-15d): another version is refused with exit 5 (the hint installs the
  matching one) unless the person asks for it with `--allow-downgrade`; with local builds
  installed (`--from-dir`) there is no release version to compare with.

### `node start`, `node stop`, `node status`, `node logs`, `node reset`

A process object (`node`, and later `wallet`):

```json
{"running": true, "pid": 4242, "changed": true, "log_file": "/home/u/.tcash/logs/zebrad-testnet.log"}
```

`changed`: this command started it (`false`: it was already running). Before each start tcash
appends a line to `log_file`, `=== started by tcash: <executable> <arguments…> at <unix time>`
(arguments shell-quoted; none are secret: file paths, and for the pool miner the pool, the public
`<address>.<worker>` and thread or GPU counts), so `head` of a fresh log, or `grep '=== started by
tcash'`, shows how each run was started; what follows the last such line is the current run.

- `node start` → `{"network": "testnet", "node": <process>, "wallet": <process> | null,
  "mining": bool, "pool_miner": <process> | null}` (`wallet` `null`: no wallet yet; `pool_miner`:
  the pool miner resumed when pool mining is on). Starts zebrad, then the wallet. Waits up to 180 s for zebrad's RPC;
  exit 10 if it is still starting, exit 1 with the log's last lines if it exited. Exit 2 if a local
  port is taken by another program: `message` names it, and `hint` (as `doctor`'s `ports` fix)
  is a `config.toml` snippet moving each taken port to a free one found just then, with the real
  keys (`[node]` `rpc_port`, `indexer_port`, `p2p_port`; `[wallet]` `rpc_port`), e.g.
  `[node]\nrpc_port = 18534`; the lines go into the file's existing tables.
- `node stop` → `{"network": "testnet", "node": <stop>, "wallet": <stop>}`, each
  `"graceful" | "killed" | "not_running"`. The wallet first; SIGTERM, then a kill after 90 s.
- `node status` →
  ```json
  {"network": "testnet", "process": <process>, "rpc_ok": true, "chain": "tcashtest",
   "blocks": 1234, "estimated_height": 1300, "sync_progress": 0.95, "peers": 8,
   "tip_time": 1796300000, "tip_hash": "…", "mempool_active": true, "wallet": <process>,
   "synced": false}
  ```
  Never fails because the node is down: `process.running` is `false` and the rest `null`.
  `estimated_height` is zebrad's estimate of the network's height from the tip's time; while the
  node syncs it is often low and grows (so `sync_progress` overstates early progress).
  `mempool_active`: whether zebrad takes transactions now (`false` while it finishes syncing;
  `null` if it didn't say). `synced`:
  the node has caught up with the network ([Synced](#synced)); the wallet syncs after the node
  (`tcash status`).
- `node logs [-n N] [--component node|wallet]` → `{"component": "node", "log_file": "…", "lines": ["…"]}`.
  Logs (`logs/<component>-<network>.log`) are rotated at 64 MiB, into `<log>.1` (the newest)
  to `<log>.3`: when the process starts, and, while it runs, by any `tcash` command (copied, then
  emptied in place). A node left running with no `tcash` command for a long time can exceed it
  until the next one. `<log>.scan` beside a log keeps what `mine status` and `doctor` count in it
  (blocks mined, pool shares): each reading reads only the lines added since, and the counts carry
  over a rotation. Deleting it is harmless (the log is read again from its start).
- `node reset --yes` → `{"network": "testnet", "state_dir": "/home/u/.tcash/node/testnet/state",
  "removed": true, "node": <stop>, "wallet": <stop>, "wallet_exists": true, "next_steps": ["tcash
  node start"]}` (PLAN P61 (2)). Asks for confirmation: without a terminal and without `--yes`,
  exit 8 and nothing changes. Stops the wallet (it reads the node's state) and the node, then
  deletes `node/<network>/state/` (the stored chain) and nothing else: the wallet, `config.toml`,
  the generated `zebrad.toml` and zebrad's peer cache stay. Neither is started again; the next
  `node start` syncs the chain from the network. `removed: false`: there was no stored chain.
  For a node that mined or synced a chain of its own. With a wallet, a warning says what to do
  if that wallet scanned such a chain (its balance isn't real, and once the node has synced the
  network's chain the wallet can stop, its log saying its chain history diverges from the best
  chain): rebuild it from its recovery phrase (the same addresses) by moving `wallet/<network>/`
  aside and running `tcash init --restore --phrase-file FILE --network <network>`. A wallet that
  only scanned the network's chain resumes by itself.

### `wallet address`, `balance`, `send`, `shield`, `operations`, `backup`

Need the wallet running (`node start`), except `backup` without options and `backup --to-file`.

- `wallet address [--pq3 | --kind ironwood|pq|unified] [--new]` →
  `{"address": "tcutest1…", "address_type": "unified", "kind": "ironwood", "account_uuid": "…", "new": false}`
  (`address_type`: [Addresses](#addresses)).
  - default (`kind: "ironwood"`): a unified address with an Ironwood receiver and a post-quantum
    PQ3 receiver (PLAN P39; CHANGES WPQ-8). Payments to it in Ironwood are private.
  - `--pq3` (= `--kind pq`, `kind: "pq"`, `address_type: "pq"`): a bare post-quantum `tcpq…` address. Transparent:
    amounts are public.
  - `--kind unified`: the wallet's own default unified address (on TCASH also Ironwood + PQ3).

  The default and `--pq3` addresses are the same on every call (`new: false` after the first);
  `--new` derives a fresh one. On a Regtest chain with no block yet, exit 10. No backup is
  needed first (PLAN P58; before it, Testnet answered exit 12 until the backup was confirmed).
- `wallet balance` →
  ```json
  {"synced": true, "node_synced": true, "recovering": false, "wallet_height": 120, "node_height": 120, "spendable_zat": 416666666,
   "pending_zat": 20833333300, "immature_coinbase_zat": 20833333300,
   "pools": {"ironwood": {"spendable_zat": 416666666, "pending_zat": 20833333300,
   "immature_coinbase_zat": 20833333300}}}
  ```
  `pools` has an entry per pool the account holds funds in: `ironwood`, `pq3` (post-quantum
  `tcpq`), `transparent`, and `legacy` (inherited Zcash pools TCASH doesn't use: never on TCASH;
  before 2026-12-05 these were listed under the wallet's own names). `pending_zat`
  is everything not yet spendable; `immature_coinbase_zat` is the part of it that is mined
  coinbase with fewer than 100 confirmations, which the wallet won't spend yet (PLAN P42; shielded
  coinbase included). `synced`: the balance is complete ([Synced](#synced): the node with the
  network and the wallet with the node); `node_synced`: the node part alone. While the wallet
  catches up, `synced` is `false`, `wallet_height` is below `node_height`, the amounts are only
  what it has scanned (recently mined coins may be missing), and the first warning says so with
  both heights and `run: tcash status --wait synced --timeout 600`; while only the node is behind
  the network, the warning says that instead. A wallet that has just started and doesn't answer
  its balance yet (for up to about 10 s) is waited for, at most 20 s; then exit 10 (`timeout`),
  "the wallet is still loading", with a hint to run `tcash status --wait synced` and ask again:
  never a zero balance that isn't real. (`status` doesn't wait: its `wallet.balance` is `null`
  meanwhile.) `recovering`: a restored wallet is still scanning the chain from its start for
  earlier payments ([Synced](#synced), [`init`](#init)); `synced` is `false` and the first
  warning says so, with `run: tcash status --wait synced --timeout 3600`.
- `wallet send --to ADDR --amount 1.5 [--memo TEXT]` (asks; `--yes`) →
  `{"txid": "…", "operation_id": "…", "to": "…", "amount_zat": 150000000}`. Exit 14 if the wallet
  refuses (e.g. insufficient funds; when mined coinbase that is still immature (P42) is part of the
  account, the message adds how much and from which height enough of it is spendable, and the hint
  says to repeat the command then). Paying a transparent or `tcpq` address reveals the amount.
  **Not idempotent** (audit FC-20): exit 10 (the wallet took longer than 10 minutes, or its answer
  timed out), exit 6 (it stopped mid-request) or exit 1 (an I/O error or an unreadable answer
  from the wallet) means the outcome is unknown; `message` says "outcome unknown" or "don't
  repeat" and names the operation id when the wallet had accepted the request, and `hint` is
  `run: tcash wallet operations [--id <OPID>] --json`. `send` and `shield` hold the data
  directory's lock while the wallet builds the transaction, so `wallet backup --show/--to-file`,
  `mine start` and `node stop` can't restart the wallet under it (they exit 15 meanwhile).
  **The node finishing sync** (`mempool_active` `false`, [Synced](#synced)): `send` and `shield`
  first wait up to 60 s for zebrad to take transactions (a note on stderr without `--json`);
  still not: exit 14 with nothing sent and the hint "the node is still finishing sync; retry in
  a minute". If zebrad refuses the built transaction after all (for that reason or any other,
  audit T7), exit 14 with "kept by the wallet as <TXID>" and "do not repeat the payment" in
  `message`: the wallet stored the transaction and hands it to the node again at the next block;
  the hint says to check `wallet operations` and `wallet balance` instead (in a minute, when the
  node was finishing sync).
- `wallet shield` → `{"txid": "…", "operation_id": "…", "transactions": [{"txid": "…",
  "operation_id": "…"}, …]}`: mature mined coins into Ironwood (P6): the account's transparent
  coinbase, and the PQ3 coinbase of the wallet's `tcpq` address (`--pq3`, `mine start --to-pq3`),
  at most 50 PQ3 outputs per run (repeat it for more). `txid` is the first transaction's. Exit 14
  if nothing mature was there. Exit 6 or 10: as for `send`.
- `wallet operations [--id OPID]` → `{"operations": [{"operation_id": "opid-…", "method":
  "z_sendmany", "status": "success", "creation_time": 1796400000, "txid": "…", "error": null,
  "params": {…}}]}`: the wallet's payments and shieldings since it last started, oldest first
  (`status`: `queued`, `executing`, `success`, `failed`, `cancelled`; `params`: the request,
  recipients and amounts included). A `send` or `shield` that finished in `tcash` is not listed
  (`tcash` collected its result, which removes it from the wallet's list); one whose answer was
  lost is, until the wallet restarts: it forgets them then, and `wallet balance` is what shows
  whether a payment left.
- `wallet backup` → `{"seed_fingerprint": "…", "backup_confirmed": false, "backup_confirmed_at": null,
  "backup_required_for_addresses": false, "last_db_backup": null, "phrase_files_left": []}`.
  `backup_required_for_addresses` is `false` on every network since PLAN P58.
  `phrase_files_left`: files `--to-file` wrote that still exist (absolute paths); while any
  does, a warning names them with the `rm` command to delete them, and once the backup is
  confirmed `doctor`'s `wallet_backup` check warns with that `fix`.
- `wallet backup --show`: text on a terminal only (stdin, stdout and stderr): with `--json`,
  without a terminal or with stdout redirected (`--show > file`), exit 2.
- `wallet backup --to-file PATH` → `{"file": PATH}`; a new file, owner-only; refuses to overwrite (exit 4).
- `wallet backup --confirm [--backup-confirmed]`: on a terminal, the wallet asks for three words
  of the phrase. With `--backup-confirmed` (required without a terminal, else exit 8; it implies
  `--confirm`) tcash answers the wallet's quiz itself: the caller states that the person has
  written the phrase down and stored it safely. That needs the phrase to have been revealed first
  (`--show` or `--to-file`, recorded in the wallet's state; a restored wallet counts): otherwise
  exit 8, with the commands in `hint` (audit FC-31 (a)). `--yes` does **not** answer this
  (PLAN-ONBOARDING §9.4). Returns the status object. Idempotent.
- `wallet backup --db [--db-dir DIR]` → `{"db_backup": "…/wallet-testnet-<time>.db", "identity_file": "…"}`.

### `mine start`, `mine stop`, `mine status`

`tcash mine start [--cpu N] [--to ADDRESS | --to-pq3 | --to-ironwood] [--pool URL [--worker NAME] [--gpu] | --solo]`

Two backends, remembered in `config.toml` (`mining.backend`):

- **solo** (default; `--solo` switches back): zebrad's internal CPU miner. Starts the node (and
  wallet) if needed and restarts a running node only if its mining settings change: zebrad
  reads them only when it starts. `mine stop` restarts a running node without its miner. A
  running wallet keeps running through these restarts (it reconnects to the node and stays at
  its tip). **Peers first** (PLAN P61 (2)): on the Testnet, before switching the miner on, it
  starts the node (without its miner) if needed and waits up to 90 s for its first peer; with
  none, exit 18 `no_peers` and mining stays as it was (`config.toml` unchanged), because a node
  without peers would mine a chain of its own. This comes first, before the waits below (CLI
  UX1-1). **Then sync:** it waits until the node is synced with the network (`node_synced`,
  [Synced](#synced), which includes a peer), then for the wallet's address (a new wallet's first
  address waits for its scan up to the node's tip); both together at most 120 s with `--json` or
  without a terminal, 30 minutes on a person's terminal (progress on stderr every 10 s without
  `--json`: peers, the node's height against zebrad's estimate, the wallet's scan). Not synced
  by then: exit 10 (`timeout`), mining stays as it was and the node keeps syncing; `message`
  says how far it got, and `hint` says to wait (`run: tcash status --wait synced --timeout
  1800`, then `tcash mine start`) or, if the node's height doesn't grow, to see `tcash doctor`
  and check outgoing port 18533. Regtest waits for neither. zebrad itself also mines only
  with peers, so a miner that loses its peers later waits (`doctor`'s `peers` check says so).
- **pool** (`--pool stratum+tcp://HOST:PORT`): `tcash-nheqminer` with `--cpu N` solver threads, or
  with `--gpu` `tcash-nheqminer-cuda` on every NVIDIA GPU the driver lists that it supports
  (compute capability 5.0 or newer; others are left out with a warning, and with none of those,
  exit 9 with the CPU pool and solo commands as the hint; exit 9 too when the dynamic loader
  can't find the CUDA runtime `libcudart.so.12` for it, with how to install it), as a background
  process (pid in `miner/<network>/`, log `logs/tcash-nheqminer-<network>.log`). The stratum user
  is `<address>.<worker>` (worker default `tcash`); the pool finds the blocks and decides payouts
  (a warning says so). zebrad's own miner is switched off; the node isn't needed (it is started
  only if the wallet must hand out the address). `--pool` respecifies pool mining (`--gpu` or not);
  `--gpu` or `--worker` alone change the current pool settings. Later `node start` resumes the
  pool miner; `node stop` leaves it running (with a warning); `mine stop` stops it. The miners are
  built for Linux x86-64 only: elsewhere, without a miner in `~/.tcash/bin`, exit 9 with a hint
  giving `tcash mine start --solo --cpu 1` and the Docker command for this pool; on Linux x86-64
  exit 11 (`run: tcash install`, or `tcash install --gpu`). `stratum+ssl://` pools: exit 9.
  The new pool miner is started first; one that exits within 3 s fails the command (exit 1, its
  log's tail in the message) and changes nothing: `config.toml`, the node's own miner and a pool
  miner it was to replace (started again with its old settings) stay as they were.

Idempotent: an unchanged start keeps the running node or miner. Where coins go is remembered in `config.toml`: `--to ADDRESS`; `--to-pq3`, the
wallet's bare `tcpq` address (public amounts; shield before use, `wallet shield`); or by default
(and again after `--to-ironwood`) the wallet's Ironwood address with a PQ3 receiver, whose Ironwood
receiver zebrad pays, so coins are private from the start (before the wallet has seen a block, its
default unified address, which zebrad pays the same way). Mined coins are spendable after 100
confirmations (PLAN P42; `wallet balance` shows them as `immature_coinbase_zat`). All three return:

```json
{"enabled": true, "backend": "solo", "active": true,
 "address": "tcutest1…", "address_type": "unified", "address_kind": "unified", "address_source": "wallet_ironwood",
 "cpu_threads_requested": 2, "cpu_threads": 2, "node_restarted": false, "node_restart_reason": null,
 "blocks": 1234, "blocks_mined_since_start": 8, "mining_since": 1796381086,
 "last_block_mined_at": 1796381133, "last_block_mined_height": 1171, "network_solps": 39.0,
 "peers": 3, "template_height": 1235, "template_since": 1796381130, "templates_since_start": 2,
 "waiting_for_template": false,
 "node": <process>, "sync": <status's sync>, "backup_confirmed": false}
```

- `backup_confirmed`: whether the wallet's recovery phrase backup is confirmed (`null` without a
  wallet). Mining never waits for it (PLAN P58); while it is `false`, `mine start` adds a warning
  (the person runs `tcash wallet backup --show` on their own terminal, writes the phrase down,
  then `wallet backup --confirm`), as `status` does.
- Right after `init`, `mine start` alone is enough (PLAN P57): it starts the node and the wallet,
  then (solo) waits for a peer, for the node's sync and for a new wallet's first scan before it
  can hand out its first address: at most 90 s for the peer (then exit 18), and at most 120 s
  for the rest with `--json` or without a terminal (then exit 10, `timeout`: run it again), at
  most 30 minutes on a person's terminal. Pool mining waits only for the wallet's address.

- `node_restarted`: this command stopped the running node and started it again (a new pid);
  `node.changed`: this command started or restarted it; `node_restart_reason`: why, or `null`
  (e.g. "zebrad reads its miner settings only when it starts: the node was restarted to switch
  its miner off (the wallet kept running)", or "the node was not running: started"). Always `false`/`null` in
  `mine status`.
- `sync`: whether the node and wallet are synced, as `status`'s `sync` ([Synced](#synced)):
  with `wallet_synced` `true`, `wallet balance` includes every block mined so far. (In
  `status`, `sync` is beside `mining`, not in it.)
- `backend`: `solo` or `pool`.
- `active`: solo: the node is running with its miner on; pool: the pool miner is running.
  `enabled` without `active`: switched on, but the node (solo) or the miner (pool) is stopped.
- `pool`: `null` for solo; for pool mining:
  ```json
  {"url": "stratum+tcp://pool.example:3333", "worker": "tcash", "user": "tcutest1….tcash",
   "solver": "cpu", "gpu_devices": [], "miner": <process>,
   "stats": {"hashrate_sols": 25.0, "iterations_per_sec": 13.0, "shares_accepted": 12,
             "shares_rejected": 0, "shares_stale": 1, "shares_duplicate": 0}}
  ```
  `solver`: `cpu` or `gpu`; `stats` since the miner last started, from its log (`hashrate_sols`:
  Equihash solutions per second, `null` until its first 15-second report). Shares the pool
  refused, by the reason it gave: `shares_stale`, their job was already replaced by a new block
  ("job not found"; some are normal, more the faster blocks come); `shares_duplicate`, already
  submitted (rare, harmless); `shares_rejected`, bad work (invalid solution, low difficulty, any
  other reason). Before CLI6, `shares_rejected` also counted stale and duplicate shares: the
  three fields sum to that older number.
- `address_type`: `unified` (Ironwood; private), `pq` (`tcpq`) or `transparent`
  ([Addresses](#addresses)); for the last two a warning says amounts are public and coins must
  be shielded before use (P6). `address_kind`: the same, by its older name (`pq_transparent` for
  `pq`).
- `address_source`: `config` (`--to` or `mining.address`), `wallet_ironwood`, `wallet_unified`,
  `wallet_pq3` (`--to-pq3`).
- `cpu_threads`: CPU threads actually mining: `--cpu N` (default 1, remembered in `config.toml`
  as `mining.cpu_threads`) for solo mining (zebrad's internal miner runs N solver threads,
  capped by zebrad at the machine's cores) and for a pool CPU miner; `0` for the GPU miner or
  when not mining.
- `blocks_mined_since_start`: counted from the node's log since the miner last started.
- `mining_since`, `last_block_mined_at`, `last_block_mined_height` (solo, while active; else
  `null`): when zebrad's miner started, and when and at which height it last mined a block (Unix
  times, from the node's log since the node last started). zebrad doesn't report this machine's
  solution rate (no RPC has it; `network_solps`, from `getmininginfo`, is the whole network's
  estimate), so solo mining has no local hash rate: its share of the network is about
  `blocks_mined_since_start` over the blocks the chain gained since `mining_since`. Pool mining
  reports the miner's own rate in `pool.stats.hashrate_sols`.
- What shows a solo miner is hashing (CLI UX1-2; from the node's log since the miner started):
  `template_height` and `template_since`, the block template its solver threads (`cpu_threads`)
  work on now and since when (`null` before the first one); `templates_since_start`, how many
  it has had (a new one comes with each block on the network or new transactions);
  `waiting_for_template`, `true` while zebrad says it can't get a valid template (the node is
  syncing or has no peers: it isn't hashing), `null` when not solo mining. `peers`: the node's
  connected peers (`null` when it isn't running).
- Text output (not JSON) starts with one summary line, e.g. `Solo CPU · 4 threads · 3 peers ·
  mining` (or `waiting for peers`, `waiting for a block template`, `starting`, `node stopped`),
  `Pool GPU · 2 GPUs · stratum+tcp://… · mining`, or `Mining off`, then the address and, while
  solo mining, a `Hashing:` line with the template above.
- Exit 9 if the installed zebrad has no internal miner; exit 2 for an address of another network
  or of Zcash.

`tcash mine status --wait block [--timeout SECONDS]` first waits (looking every 5 s; without
`--json`, a progress line on stderr about every 10 s: the time waited, the height, blocks mined and
the summary line) until this node's miner finds a new block: its first one, or one
more than when the command began (a miner restarted meanwhile counts from its new start). At
most `--timeout` seconds (default 600); then it returns the report with `"wait": {"for":
"block", "found": true, "waited_secs": 35, "blocks_mined_before": 0}`. No block by then: exit
10 (`timeout`) with `data` (`wait.found: false`) and a hint with the command to wait again.
Mining off, or its node stopped: exit 6 at once (`run: tcash mine start`, or `run: tcash node
start`). Pool mining: exit 9 (the pool finds the blocks; its shares are in `pool.stats`). A block
the node has mined shows in `wallet balance` once the wallet is synced (`tcash status --wait
synced`).

### `status`

`tcash status [--wait synced [--timeout SECONDS]]` — without `--wait`, never fails once
initialized (exit 3 before `init`). It only reads: it never creates the wallet's account or
restarts the wallet (`wallet.balance` is `null` until the account exists):

```json
{"network": "testnet", "home": "/home/u/.tcash", "installed": "v0.1.0-testnet",
 "node": <node status>, "wallet": {"exists": true, "running": true, "backup_confirmed": true,
 "backup_exported_to": [], "balance": <wallet balance> | null}, "mining": <mining report>,
 "sync": {"synced": false, "node_synced": true, "mempool_active": true, "node_height": 1168,
          "estimated_height": 1168, "wallet_synced": false, "wallet_height": 608,
          "balance_ready": null, "wallet_recovering": false, "wallet_has_account": true},
 "wait": null}
```

`installed`: the release version, `"local"`, or `null`.

`wallet.backup_confirmed`: `false` until the recovery phrase's backup is confirmed; meanwhile a
warning reminds the person to view it (`tcash wallet backup --show`, on their own terminal) and
write it down (PLAN P58: a reminder, the wallet works without it).
`wallet.backup_exported_to` (array of absolute paths, CLI UX1-5): the files `wallet backup
--to-file` wrote the phrase into that still exist (`[]` when none). When the phrase was exported
and the backup isn't confirmed, the warning (and the text output's `Backup:` line, and `doctor`'s
`wallet_backup` message) says "Recovery phrase exported to <FILE>; offline backup not confirmed
yet" with the confirm command (`tcash wallet backup --confirm`; without a terminal `--confirm
--backup-confirmed`, after asking the person), instead of "not backed up yet".

`sync`: `node_synced`, `mempool_active`, `balance_ready`, `wallet_synced` (`null` without a wallet; `false` while
it doesn't answer), `wallet_recovering` and `synced`, as defined in [Synced](#synced). A warning says how far they are while the
node runs and they aren't synced.

`--wait synced`: first waits until `sync.synced` (looking every 5 s; without `--json`, a
progress line on stderr about every 10 s: the time waited, the node's height against
`estimated_height`, the wallet's scanned height or its recovery, and the peers; with `--json`
nothing but the one result), at most `--timeout` seconds (default 600), then returns the status with `"wait":
{"for": "synced", "synced": true, "waited_secs": 212}`. Not synced by then: exit 10 (`timeout`)
with `data` (the status reached, `wait.synced: false`) and a hint with the command to wait
again. The node, or a wallet that exists, not running: exit 6 at once.

### `doctor`

`tcash doctor` → `{"checks": [{"id": "binaries", "status": "ok", "message": "…", "fix": null}, …],
"failed": 0, "warned": 1}`. Exit 0 if no check fails, else exit 7 with `ok: false`,
`error.code: "checks_failed"` and the same `data`.

| `id` | Checks | Fails when |
|---|---|---|
| `config` | `config.toml` reads | (else exit 2 or 3 before any check) |
| `binaries` | Every installed binary matches `bin/MANIFEST.json`. Local builds (not signature-verified) are `ok` while no release key exists (P32), and warn (`fix`: `run: tcash install`) once a signed release can be installed | Missing, changed, or nothing installed |
| `release_keys` | Only when `config.toml` lists `release.trusted_public_keys` (audit T6): always a warning (`fix`: remove the list). A release build ignores those keys; a test build would trust them | Never fails |
| `miner` | Only when solo mining is on: zebrad has the internal miner | It hasn't |
| `pool_miner` | Only when pool mining is on: the miner (and for `--gpu` the NVIDIA driver) is there and runs; its hash rate and shares (accepted, rejected, stale, duplicate). Only bad work counts against it: from 10 submitted shares it warns when over 5% were `shares_rejected` (`fix`: the miner's log, for the pool's reasons), or over 25% stale (`fix`: a pool with lower latency); duplicates never warn | Not installed or not available on this OS (warns when stopped, and as above) |
| `gpu` | The NVIDIA driver (`nvidia-smi`): GPUs with their compute capability, driver version, CUDA version ≥ 12.0, whether `tcash-nheqminer-cuda` is installed (`fix`: `run: tcash install --gpu`), and whether it can load the CUDA runtime `libcudart.so.12` (asked of `ldd` for the installed miner, else looked for where the loader searches; the message ends `; CUDA runtime <path>`; a runtime older than 12.6, from its file name, warns); `skip` without a driver. GPUs the miner doesn't support (compute capability below 5.0) are named: `warn` if others remain | Only when GPU mining is on: no driver, no GPU, no supported GPU (`fix`: the CPU pool and solo commands), CUDA too old, the GPU miner missing, or the CUDA runtime missing (`fix`: how to install it) (otherwise those warn) |
| `disk` | Free space for the data directory | Under 2 GiB (warns under 10 GiB) |
| `ports` | When the node is stopped: its ports and the wallet's are free. `fix` names a free port for each taken one, as `config.toml` lines (`[node]` `rpc_port`, `indexer_port`, `p2p_port`; `[wallet]` `rpc_port`) | Another program holds one |
| `node` | Running, RPC answers, on the configured chain | RPC silent, or another chain (warns when stopped) |
| `sync` | The node and wallet are synced ([Synced](#synced); the same test as `status`) | (warns while syncing, with `fix` `run: tcash status --wait synced --timeout 600`) |
| `peers` | At least one peer (Testnet) | (warns with none; skipped on Regtest) |
| `clock` | The newest block isn't more than 10 min ahead of this clock | It is: this clock is behind |
| `wallet` | The wallet exists and runs | No wallet (warns when stopped) |
| `wallet_backup` | The recovery phrase's backup is confirmed, and no file `wallet backup --to-file` wrote is left (warns, naming them). Not confirmed: warns, with the `fix` (PLAN P58: a reminder, never a failure) | Never |

`status` is `ok`, `warn`, `fail` or `skip` (not applicable now). Ids are stable; checks may be added.
