# PLAN-WEBWALLET: a client-side web wallet (`app.tcash.one`)

- **Status:** approved direction, owner's decisions in §13 (P62). Build spec in §15; each phase is approved by the
  maintainers.
- **Ask (owner, 2026-12-05):** a pure client-side web app to create, restore, switch between and use TCASH wallets,
  with the full functionality of `tcash`, run from our site or locally, copying as much as possible from Polkadot.js
  Apps. A proper Testnet release first, then a production Mainnet application.
- **Related:** PLAN.md P28 and P36 (light wallets see PQ3 funds through Zaino's `tcpq` index), Phase 6 (mobile light
  wallet), `PLAN-GUI.md` (desktop GUI, light-client mode deferred), audit AUD1 rows M8 and M14 (the indexer is not yet
  fit to be public), S11, S13.

## 1. Summary

It can be built, and nothing rules it out. Every key, address derivation, scan, proof and signature runs in the
person's browser. The servers see what any light wallet's server sees, and never a seed or a spending key. The work
is in four places:

1. **A public light-wallet server.** Browsers scan compact blocks from `tcash-indexer` (Zaino) through a gRPC-web
   proxy. The indexer is not yet fit to face the public (AUD1 M8, M14). This server is also what any future mobile
   wallet needs.
2. **The wallet core in WebAssembly**, built from our librustzcash fork, **with PQ3 (`tcpq`) included**. Our PQ3
   wallet logic lives in `zcash_client_sqlite`, so the plan runs that same SQLite backend in the browser (§5.2) rather
   than rewriting it.
3. **The app.** React and TypeScript, laid out the way Polkadot.js Apps is (§3), and run the four ways Apps is run:
   hosted, IPFS, locally, and later as a desktop build.
4. **Security of code delivery.** This is the real risk of any web wallet: whoever can change the JavaScript served
   to a person can take their seed. Most of §7 is about it.

**One finding the owner should see first.** Polkadot.js Apps, the model for this plan, has moved away from keeping
keys in the browser. In-browser account storage is **off by default**. Its IPFS build **never** allows it. The app
warns that the hosted version will drop it, and points people to the browser extension, QR signers or hardware
wallets. The plan copies that structure: keys sit behind a signer interface.

**The owner's direction (D1): one wallet home, `~/.tcash`, for every app** (§6.4). The CLI, the desktop app, `tcash
app` run locally and the hosted `app.tcash.one` all use the same wallets in `~/.tcash`, through the local
`tcash-wallet`, which stays the only program that touches keys. A spend that the hosted site asks for is approved on
a page served by the person's own machine, never by the website. The in-browser wallet remains as **light mode**
for people without `tcash` installed (phones, a quick look).

## 2. Principles

- **Keys never leave the device.** No seed, spending key or password is sent anywhere, and nothing is logged.
- **No third-party code at runtime.** No analytics, no CDN scripts, no fonts or images from other origins. Every byte
  the app runs is in the signed bundle.
- **The same seed as `tcash`.** A 24-word BIP39 phrase with no passphrase (`zallet-core` `keystore.rs`), ZIP 32
  accounts, coin type 1034 on Mainnet and 1 on Testnet and Regtest. Restoring in either one gives the same Ironwood
  and `tcpq` addresses, and the same funds.
- **The wallet database is a cache.** Everything in it can be rebuilt from the seed and its birthday height. Losing
  browser storage costs a rescan, not funds, provided the phrase is backed up.
- **Open source in the public repo**, Apache-2.0 or MIT like the rest of TCASH, with Polkadot.js attributions kept
  wherever code is copied (it is Apache-2.0).
- **The same build everywhere:** one bundle, byte for byte, whether hosted, on IPFS, served locally or in a desktop
  build.
- **User-facing words follow P53:** Ironwood, PQ, transparent. No Zcash pool or dev-fund names in the UI.

## 3. What we copy from Polkadot.js Apps

Sources: `github.com/polkadot-js/apps`, `extension`, `common`, `ui` and `phishing`, all Apache-2.0 and active.

| Polkadot.js | What it does | TCASH web wallet |
|---|---|---|
| Hosted at `polkadot.js.org/apps` | Same app, any browser | `app.tcash.one`, on its own origin, separate from the website |
| IPFS build (by CID) and `dotapps.io` (IPNS) | Content-addressed copy, updated on releases | IPFS build pinned on each release; its CID in the signed `SHA256SUMS` (§7.2) |
| `yarn start` on localhost:3000 | Run from source | Same, plus **`tcash app`**, which serves the signed release bundle on localhost (§7.3) |
| Docker image (`nginx` serving the static build) | Self-hosting | `ghcr.io/tcash-coin/tcash-app`, pinned by digest like `tcash-node` |
| Electron desktop build | Keys in files, not localStorage ("local storage is susceptible to attacks using XSS") | Later: a desktop build (§12, W7) |
| In-browser account storage, default **off**; never in the IPFS build | Advanced users only, with warnings | In-browser encrypted vault; the default and the hosted policy are the owner's call (D1) |
| Browser extension (`window.injectedWeb3`, accounts plus a signer) | Keys in the extension, signing on request | Signer interface from day one; a TCASH extension before Mainnet if D1 says so |
| QR / air-gapped signer, Ledger | External signing | Later, through PCZTs (partially created Zcash transactions) (§12, W8); there is no TCASH Ledger app |
| Encrypted JSON export (scrypt N=2^17 + xsalsa20-poly1305; `ExportAll` / `ImportAll`) | Backup and move accounts | An encrypted vault export with the same idea (§6.2); the recovery phrase stays the primary backup |
| Endpoint selector, custom endpoints, `?rpc=` deep link | Choose the server | Light-wallet server selector, custom endpoints, `?server=` link; a TCASH light-client mode later |
| Genesis-hash check on QR accounts | Refuse the wrong chain | The app checks the server's chain and genesis hash before using it |
| Phishing lists (`all.json` hosts, `address.json`), checked on transfer recipients | Warn about scam sites and addresses | A TCASH list in the public repo, checked by the app and the extension |
| Subresource Integrity (webpack plugin), `frame-ancestors 'none'`, `X-Frame-Options: DENY` | Delivery hardening | All of these plus a strict CSP (§7.1) |
| i18next with 15 locales | Translation | i18next from the start, English first |
| Address book, settings, multi-account | Everyday use | Address book, settings, multiple wallets and accounts |
| `packages/apps` shell, `apps-routing` (one file per page), `page-*` packages, shared `react-*` packages | Monorepo layout | The same layout under `webwallet/` (§5.4) |

**Not copied:** Apps' chain API layer (`@polkadot/api`, Substrate-only), its Substrate account model and SS58
addresses. A shielded chain needs a scanning wallet core, which Polkadot does not have.

## 4. What exists to build on, and what doesn't

- **ChainSafe WebZjs** (MIT/Apache) runs librustzcash in WebAssembly and powers a Zcash MetaMask Snap. It is
  unreviewed and unaudited by its own README, not published on npm, built on a fork of librustzcash, and its demo has
  open "stopped working" issues. **Use it as a reference, not a dependency.** Its gRPC-web and threading set-up are
  worth copying: `tonic-web-wasm-client`, `wasm-bindgen-rayon`, the COOP/COEP headers and a Traefik `grpcWeb` proxy.
- **`zcash_client_memory`**, the in-memory wallet backend WebZjs uses, left librustzcash in 2026-06 for its own
  repository. It has no release, and many `WalletRead`/`WalletWrite` functions are `todo!()`, including seed-based
  account creation. It holds none of our PQ3 logic. **Not chosen.**
- **Our own code:**
  - Pure and reusable: PQ3 key derivation (`zcash_transparent/src/pq.rs`, `SigningKey::from_seed`), building and
    signing (`zcash_client_backend` `tcash_pq3.rs`: `plan_pq3_spend`, `build_pq3_transaction` take a signing
    closure and no database), and `tcpq` encoding (`zcash_address`).
  - Tied to SQLite: the PQ3 gap logic (FC-06, `PQ3_GAP_LIMIT = 20`, `reserve_gap`, explicit indexes at 2^30+d) and
    PQ3 storage, in `zcash_client_sqlite/src/tcash_pq3.rs` and seven migrations.
- **The indexer** serves lightwalletd's `CompactTxStreamer` and answers `tcpq` addresses through `GetTaddressTxids`,
  `GetAddressUtxos` and balance (ZN7). It has no gRPC-web or CORS support, and its compact blocks carry no PQ3 data.

## 5. Architecture

```
 browser (app.tcash.one, or IPFS / localhost / desktop)            servers (stateless, public data only)
 ┌──────────────────────────────────────────────────────┐
 │ UI: React + TypeScript (Polkadot-style pages)        │
 │   │ postMessage                                      │
 │ Wallet worker (WASM, Rust)                           │  gRPC-web   ┌──────────────┐   ┌──────────────────┐
 │   librustzcash fork: scan, Ironwood proofs (Halo 2), │────────────▶│ gRPC-web     │──▶│ tcash-indexer    │──▶ zebrad
 │   PQ3 (SLH-DSA) signing, tx building                 │  HTTPS      │ proxy (CORS) │   │ (Zaino, limits)  │
 │   zcash_client_sqlite on SQLite-WASM (OPFS)          │             └──────────────┘   └──────────────────┘
 │   rayon thread pool (needs COOP/COEP)                │
 │ Signers: vault (in-browser, encrypted) │ session     │
 │          │ extension (later) │ PCZT/QR (later)       │
 └──────────────────────────────────────────────────────┘
```

### 5.1 Wallet core (Rust → `wasm32-unknown-unknown`)

- **Crates:** our `librustzcash` fork, built for the TCASH networks only.
- **Blockers to clear (found in the workspace):**
  - `getrandom` needs its browser backend (`wasm_js`), wired into every version in the lock file.
  - `rayon` is a hard dependency of `zcash_client_backend`; it runs on `wasm-bindgen-rayon` threads.
  - The `multicore` features need either browser threads or a single-thread fallback.
  - `rusqlite` with `bundled` (§5.2).
  - `tokio` with `fs` and the tonic transport are already optional.
- **Proving:** Ironwood is Orchard's Halo 2 circuit, so there is no parameter download. The proving key is built
  in the browser once per session (seconds; measured in W0) and kept in the worker.
- **PQ3 signing:** `slh-dsa =0.2.0-rc.5` is pure Rust (`sha2`, `sha3`, `rand_core`), so no blocker is expected.
  Signing takes about 1 s per input natively; W0 measures the browser figure. `tcpq` address generation (an SLH-DSA
  key generation each) also needs measuring, since a restore derives at least 20.
- **One build, all networks:** Testnet and Mainnet are runtime choices, refused unless the server's genesis matches.

### 5.2 Wallet storage: run our SQLite wallet in the browser

- **Recommended:** `zcash_client_sqlite` compiled for the browser, on SQLite-WASM with the Origin Private File System
  (OPFS) as its disk. One code path for PQ3 storage, the gap rules, migrations and the restore logic the CLI already
  relies on (T1, FC-06, FC-09).
- **To prove in W0:** that `rusqlite`/SQLite build for `wasm32-unknown-unknown` with an OPFS file system. OPFS
  synchronous access runs only in a dedicated worker, which suits the wallet worker. Also test concurrency with two
  tabs open (§9) and the size of a real Testnet wallet.
- **Fallback, if W0 fails:** port the PQ3 parts to `zcash_client_memory`, finishing the functions it leaves
  unimplemented, and persist it as one IndexedDB blob, as WebZjs does. This is weeks more and a second copy of the
  PQ3 rules, which is why it is the fallback.

### 5.3 Light-wallet server

| Piece | Work |
|---|---|
| `tcash-indexer` (Zaino) | AUD1 M8: bound address-history reads by height in the store, and a global work budget. M14: limits on the gRPC server (concurrency, message size, per-IP rate), supervised, shipped in the release and the Docker image |
| gRPC-web | A proxy in front (Envoy, or Traefik's `grpcWeb` middleware as WebZjs does), or `tonic-web` inside Zaino. CORS allows only the app's origins and `http://localhost:*` |
| PQ3 privacy | Today a `tcpq` balance means asking the server about specific addresses, which shows it which addresses belong together. **Recommended for Mainnet: add PQ3 data to compact blocks** (each PQ3 output's 32-byte key hash, value and outpoint, and each PQ3 input's previous outpoint), so the browser finds its PQ3 funds locally, as it does for Ironwood. This changes the indexer and the compact-block format only; no consensus change (D3) |
| Endpoints | `lightwalletd.testnet.tcash.one` (name to be set), more than one server, and a `docker compose` (zebrad + indexer + proxy) so anyone can run their own and point the app at it |
| Abuse | Rate limits per IP; compact-block responses cached at the edge (they are public and immutable below the finality depth) |

**What the server learns:** the person's IP address and when they sync, which blocks they download (all of them),
the transactions they broadcast, and `tcpq` addresses if PQ3 lookups go by address. It never learns Ironwood balances
or which notes are theirs. In a browser there is no Tor routing, so the app says this plainly in Settings and
recommends running your own server for privacy.

### 5.4 The app

- **Stack:** React, TypeScript, Vite or webpack (whichever bundles WASM workers and SRI cleanly), i18next and a
  Playwright test suite.
- **Location:** `webwallet/` in the monorepo, so it is in the public repo:
  - `packages/app`: the shell.
  - `app-config`: networks, endpoints and genesis hashes.
  - `app-routing`: one file per page.
  - `page-*` packages: accounts, receive, send, history, address book, settings, backup.
  - `react-components`, `wallet-worker` (the WASM bindings) and `signer`.
- **Visuals:** from the website's design so it looks like TCASH. The website stays a separate site and origin.

## 6. Keys and wallets

### 6.1 Ways to hold a key (signers)

| Signer | What it is | When |
|---|---|---|
| **Local wallet (`~/.tcash`)** | The app talks to the person's own `tcash-wallet` through `tcash app`, after pairing; keys stay in `~/.tcash`; spends are approved on a page served by the person's machine (§6.4) | Testnet beta (W5); the default wherever `tcash` is installed |
| **Session** | Paste or type the phrase. It lives in worker memory only and is gone when the tab closes; the wallet cache can stay, encrypted, without the seed | Testnet beta |
| **Vault** | Phrases saved in browser storage, encrypted with a password. Lock and unlock, auto-lock after idle, several wallets with one switcher | Testnet beta; Mainnet per D1 |
| **Watch-only** | A viewing key (`tcuview…`): see balance and history, can't spend | Testnet beta |
| **Extension** | A TCASH browser extension holds the phrases and signs on request (Polkadot's model) | Before Mainnet if D1 says so |
| **PCZT / QR** | The app builds and proves; an offline device (the CLI, a phone) signs | After Mainnet launch |

Every signer sits behind one interface: the wallet worker asks it to sign a proposal. The UI never sees a seed after
import, except when the person asks to view the recovery phrase.

### 6.2 The vault (light mode)

- **Encryption:**
  - Key derivation: Argon2id in WASM, at memory-hard settings tuned so phones stay usable (measured in W0).
  - Cipher: XChaCha20-Poly1305, with the key never leaving the worker.
  - Scrypt plus xsalsa20 (Polkadot's format) is the alternative if Argon2id is too slow on phones.
- **Per wallet:** its name, network, birthday height and encrypted phrase. The wallet database holds viewing data
  only and is encrypted at rest with a key from the vault.
- **Export:** an encrypted backup file (all wallets, or one) with a password, and import of the same, like Polkadot's
  `ExportAll` and `ImportAll`.
- **Backup is the phrase.** Creating a wallet shows the phrase once, asks for three words back, and keeps a reminder
  until confirmed, as the CLI does (P58).

### 6.3 Browser storage can vanish

- Safari deletes all of a site's script-writable storage after seven days of Safari use without visiting it, unless
  the site is installed to the Home Screen. Chrome grants persistent storage only to sites it judges "important";
  Firefox asks the person.
- So the app calls `navigator.storage.persist()`, offers "Install app" (a PWA, which also helps on iOS), states on the
  create screen that the browser may delete the wallet, and makes the phrase backup unmissable. Losing storage means
  "restore from phrase" (rescan from birthday), never lost funds.

### 6.4 One wallet home for every app: `~/.tcash` (owner, D1)

Browsers cannot open `~/.tcash` themselves (pages are sandboxed from local files; Chrome's File System Access API is
Chrome-only and would mean two programs writing one wallet database). So every app reaches it through the program
that already owns it:

- **`tcash-wallet` is the only program that touches keys**, as today. The CLI already works this way.
- **`tcash app`** (the local companion, §7.3) serves the signed app bundle on `http://127.0.0.1:<port>` and exposes a
  **wallet bridge** on loopback: the subset of the wallet's RPC the app needs (accounts, addresses, balance,
  history, propose a send, status), with the wallet's cookie kept inside the companion, never handed to a page.
- **The local app** (`tcash app`, the desktop build) uses the bridge directly: same origin, full functionality, the
  person's own node (the most private mode: no light-wallet server involved).
- **The hosted `app.tcash.one`** connects to the bridge only after pairing:
  - The bridge answers browsers only from allowed origins (`app.tcash.one`, its IPFS gateway origins and loopback)
    and only after the person approves a pairing code shown by `tcash app` in their terminal or on its local page.
  - The browser itself also blocks public sites from calling loopback programs unless the program opts in. Chrome's
    Private Network Access needs `Access-Control-Allow-Private-Network`; the bridge sends it only to paired origins.
  - A paired origin is **read-only by default**. A send it requests is shown, with amount and recipient, on an
    **approval page served by `tcash app` on loopback** (or in the desktop app's own window). Only that approval
    signs. A compromised `app.tcash.one` can ask, but cannot approve.
  - Pairings are listed and revocable (`tcash app pairings`, `--revoke`), expire, and are per network.
  - Safari blocks HTTPS pages from calling `http://127.0.0.1` more strictly than Chrome and Firefox. Safari users open
    the local app (`tcash app`) instead, and the hosted site says so.
- **The desktop app (W7)** bundles the same web UI and runs `tcash-wallet` and the node through the same `~/.tcash`,
  so a wallet created in the desktop app appears in the CLI and in the browser, and the other way round.
- **Light mode** (in-browser vault and session, §6.1 to §6.3) is for people without `tcash`. It keeps its own
  browser storage. "Move this wallet to `~/.tcash`" (import its phrase into the local wallet through the bridge, with
  approval) and the reverse are offered, so a person can start light and move to a full node later.
- **Concurrency:** one `tcash-wallet` per `~/.tcash` network directory, as today (the CLI's lock, exit 15). Every app
  goes through it, so there is never a second writer.

## 7. Security of code delivery

This is the main risk. A web wallet runs whatever the server sent on this visit.

### 7.1 Hosting `app.tcash.one`

- **Static files only,** on an origin separate from `tcash.one`, served with:
  - a strict CSP: `default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; worker-src 'self'; connect-src` the
    configured servers; `frame-ancestors 'none'`;
  - COOP `same-origin` and COEP `require-corp`, needed for threads;
  - HSTS with preload, and Subresource Integrity on every script and WASM file.
- **Hosting account:** TLS with CAA records and DNSSEC. Deploys only from the signed release bundle, by a token
  limited to that one site, held offline. Cloudflare account with hardware 2FA and audit-log alerts.
- **The deployed bundle is checked automatically** against the signed hashes after each deploy and hourly, alerting
  on any difference (a watch from outside the hosting account).

### 7.2 Signed, reproducible bundle

- The app is built reproducibly in a pinned container, like the node.
- Each release adds `tcash-app-<version>.tar.gz` (the static bundle) and the IPFS CID to the signed `SHA256SUMS`,
  with the same minisign keys as the binaries: the Testnet key now, the Mainnet key later.
- Anyone can rebuild it and compare, or check the files their browser loaded against the published hashes. The
  About page shows the version, commit and bundle hash.

### 7.3 Running it without trusting our web server

- **`tcash app`** (new CLI command): downloads the release bundle, checks it with the signature built into `tcash`,
  and serves it on `http://127.0.0.1:<port>` with the same headers. The person's browser then runs exactly the signed
  code. It can also point the app at the person's own node's indexer.
- **IPFS:** the CID from the signed release, opened through any gateway or a local IPFS node.
- **Docker:** `tcash-app` image, pinned by digest.
- **From source:** `git clone` → `yarn install --frozen-lockfile && yarn start`, as Polkadot documents.
- **Desktop build (W7):** the same bundle in a desktop shell (Tauri preferred over Electron for size), signed and
  notarized, with the vault in the OS keychain.

### 7.4 Phishing and impersonation

- A TCASH phishing list (hosts and addresses) in the public repo, checked by the app on recipients and by the
  extension on pages.
- The app never asks for a phrase except on the explicit "Restore" and "Unlock" screens, and says so.
- The website and docs say where the app lives and how to verify it.

### 7.5 Reviews

- An independent security review of the wallet core, the vault, the signer interface and the hosting before Mainnet.
- An internal review (like AUD1) before the Testnet beta.

## 8. Features: the full `tcash` wallet, in a browser

| Area | Testnet beta (W5) | Mainnet (W6) | Later |
|---|---|---|---|
| Wallets | Create, restore (phrase and birthday, or scan from the start), switch, rename, remove, several per browser | Same | Several accounts per phrase |
| Receive | Ironwood unified address with a PQ3 receiver, bare `tcpq` addresses, QR codes, new address on request | Same | Payment requests (ZIP 321 URIs) |
| Send | To Ironwood, `tcpq` and transparent addresses; memo; fee shown (ZIP 317, PQ3 inputs at 21,200 zat); PQ3 dust rule (63,600 zat) | Same, plus phishing-list check | Batch payments |
| Shield | Shield `tcpq` and transparent funds into Ironwood, as `wallet shield` | Same | — |
| Balance and history | Spendable, pending and immature (coinbase maturity, P42), per pool; history with memos | Same | CSV export |
| Sync | Progress shown (scanned height of tip, ETA); "recovering" after restore, as the CLI shows | Same | Faster sync from stored checkpoints |
| Backup | View phrase (password plus warning), confirm backup, encrypted export and import | Same | — |
| Viewing keys | Export the viewing key; import a watch-only wallet | Same | — |
| Settings | Network, server (with a genesis check), language, auto-lock, persistent storage, About (version and hash) | Same | — |
| Mining | Not in the browser: links to `tcash mine start` and the pool | Same | — |

Every operation matches the CLI's behaviour and wording where a CLI command exists. The same seed, used in both,
must show the same addresses and balance (W4 tests this).

## 9. Hard cases

- **Two tabs:** one worker owns the database, through a SharedWorker or Web Locks, and the second tab attaches to it
  or waits. Never two writers.
- **A tab closed mid-send:** the wallet stores the signed transaction before broadcasting and rebroadcasts on the
  next open (WR1, S1 and S2 behaviour). The UI says "sent or pending" truthfully, as the CLI now does (T7).
- **A reorg or a Testnet reset:** the wallet sees the server's genesis change and offers a reset and rescan (T4's
  rule applies).
- **Slow devices:**
  - Proving on a phone may take tens of seconds; the UI shows progress.
  - Signing many PQ3 inputs takes about 1 s each natively and more in the browser, so the app warns before large
    consolidations.
  - Budgets are set in W0 from measurements.
- **Server down or lying:**
  - Several endpoints, and a genesis check on each.
  - A server can hide transactions but cannot forge Ironwood notes (they must decrypt and match commitments).
  - The app compares the tip with a second endpoint when one is available.

## 10. Testing

- **Unit tests:** the Rust core, native and WASM (`wasm-bindgen-test` in headless Chrome and Firefox).
- **Compatibility, the W4 gate:**
  - The same phrase in the CLI and in the app gives identical Ironwood and `tcpq` addresses (first 45 indexes).
  - Funds sent to either are seen by both.
  - A restore in the app finds everything the CLI wallet received, the audit's L6 case.
- **End to end:** Playwright drives the app against a Regtest stack (zebrad, indexer, proxy) on a Linux test machine:
  create, receive mined coins, shield, send to the CLI wallet, restore in a fresh profile.
- **Browsers:** Chrome, Firefox and Safari on desktop; Safari on iOS and Chrome on Android, for sync, proving,
  storage persistence and the seven-day eviction (simulated).
- **Security:**
  - CSP and SRI checked in CI against the built bundle.
  - A test that the deployed site serves the signed hashes.
  - A test that no request goes anywhere but the configured servers.
  - A review of every place a phrase is handled.

## 11. Performance targets (to confirm in W0)

| Operation | Target on a 2020 laptop | Target on a mid-range phone |
|---|---|---|
| Open and unlock | < 2 s | < 4 s |
| Sync 1 day of blocks (3,456) | < 10 s | < 30 s |
| Ironwood send (proof) | < 5 s | < 30 s |
| PQ3 send, 1 input | < 5 s | < 15 s |
| Restore, 20 `tcpq` addresses derived | < 10 s | < 40 s |

## 12. Phases

| Phase | What | Exit |
|---|---|---|
| **W0 Spike** (about a week) | Build the wallet core for WASM: `getrandom`, rayon threads, SQLite-WASM on OPFS with `zcash_client_sqlite`'s migrations. Measure proving, PQ3 keygen and signing, Argon2id and sync speed in Chrome, Firefox and Safari | A page that creates a Testnet wallet, syncs, shows an address and builds and signs a PQ3 and an Ironwood transaction (not sent). A go/no-go on §5.2, or the fallback |
| **W1 Server** | Indexer limits and bounded reads (M8, M14); gRPC-web proxy; CORS; rate limits; `docker compose` for self-hosting; a public Testnet endpoint | Linux-box load test: 500 concurrent syncing clients with no indexer degradation |
| **W2 Core** | Wallet worker API: create, restore, sync, balance, history, addresses, propose, prove, sign, broadcast, shield; vault and session signers | Rust and WASM tests; CLI-parity tests on Regtest |
| **W3 App** | Polkadot-style shell, pages from §8, i18n, settings, endpoints, phishing check, PWA install | Playwright end-to-end tests pass on Chrome, Firefox and Safari |
| **W4 Compatibility and hard cases** | §9 and §10 compatibility; two tabs; eviction; reorg and reset | All compatibility tests pass on Linux |
| **W5 Testnet beta** | Reproducible signed bundle in the release; `app.tcash.one` with §7.1; IPFS; `tcash app` with the wallet bridge, pairing and loopback approval (§6.4); Docker; internal security review; website section | Live on Testnet, labelled beta; a tester (and an AI agent) can create, receive, send and restore with only `app.tcash.one` |
| **W6 Mainnet** | Compact PQ3 data (D3) if chosen; extension (D1) if chosen; independent security review; deploy watch; runbooks for a compromised host or a bad release | Review findings closed; owner sign-off |
| **W7 Desktop** | Tauri build of the same bundle, running `tcash-wallet` and the node on the same `~/.tcash`; signed and notarized (owner, D2) | A wallet made in the desktop app shows in the CLI and the browser, and back |
| **W8 External signers** | PCZT and QR signing with the CLI or a phone | Optional |

**Dependencies:** W1 overlaps with AUD1 M8 and M14, which any light wallet needs anyway. W0 can start any time after
v0.1.1. The Mainnet steps (W6) also wait for the Mainnet gates in AUD1 §5.

## 13. Owner decisions (2026-12-05)

- **D1: keys.** One wallet home, `~/.tcash`, for every app (§6.4): the CLI, the desktop app, `tcash app` locally and
  the hosted `app.tcash.one` (paired to the local wallet; spends approved on a loopback page). The in-browser vault
  stays as light mode for people without `tcash`. Whether light mode's vault is offered on the hosted Mainnet app is
  settled after the Testnet beta and the security review.
- **D2: running it.** `tcash app` (signed bundle on localhost, plus the wallet bridge), IPFS, Docker, **and a signed
  desktop app** (W7, Tauri, sharing `~/.tcash`).
- **D3: `tcpq` privacy.** Add PQ3 data to compact blocks before Mainnet (indexer and compact-format change, no
  consensus change), so light mode finds PQ3 funds locally.
- **D4: start.** The W0 spike starts right after v0.1.1, in parallel with the pool fixes (P55).

## 14. Risks

| Risk | Effect | Mitigation |
|---|---|---|
| SQLite-WASM with OPFS doesn't work well enough | Fallback costs weeks and a second copy of the PQ3 rules | W0 decides before anything else is built |
| Hosting compromise | Seeds typed into the hosted app's light mode are stolen; a paired local wallet can be asked, but spends need loopback approval | §7 in full; §6.4 (keys in `~/.tcash`, approval on loopback) |
| Phones too slow for proving or PQ3 signing | Poor mobile experience | Measure in W0; progress UI; PCZT signing on a stronger device later |
| Public indexer overloaded or attacked | Wallets can't sync | W1 limits and caching, several endpoints, self-hosting |
| Browser storage evicted | Rescan needed; funds lost only without a phrase backup | §6.3 |
| Phishing clones of `app.tcash.one` | Stolen phrases | §7.4; local-wallet users never type a phrase into a site (§6.4) |
| Upstream librustzcash moves on | Harder merges | The WASM build is part of the regular test gate |

## 15. Build specification

This section turns the plan into a spec that a separate implementing agent builds exactly. Where it is silent,
the earlier sections apply. Where it is still silent, the implementer asks the maintainers rather than guessing.

### 15.1 Repository layout (in the monorepo, exported to the public repo)

```
webwallet/
  README.md                     how to build, run, test; the threat model in one page
  LICENSE-NOTICE.md             Polkadot.js attributions for any copied code (Apache-2.0 NOTICE terms)
  package.json, yarn.lock       yarn workspaces (yarn 4, --immutable); Node LTS pinned in .nvmrc
  packages/
    app/                        shell: routing, layout, network/server selector, lock screen
    app-config/                 networks (genesis hash, coin type, HRPs, default servers), i18n setup
    app-routing/                one file per page (Polkadot apps-routing style)
    page-wallets/               create, restore, switch, rename, remove, move to ~/.tcash
    page-receive/  page-send/  page-history/  page-addressbook/  page-backup/  page-settings/  page-about/
    react-components/           shared UI (amount input with zat/TCSH, address input with phishing + network check)
    react-hooks/
    signer/                     the Signer interface and its implementations (§15.4)
    wallet-worker/              TypeScript side of the WASM worker protocol (§15.3)
    bridge-client/              client for the local wallet bridge (§15.5)
    phishing/                   list loader and checks (§7.4)
  crates/
    tcash-web-core/             Rust → wasm32: wallet core over our librustzcash fork (§15.2)
  e2e/                          Playwright suites (§10)
  build/                        reproducible build container and scripts (§15.8)
cli/tcash-core/src/app/         `tcash app`: static server, wallet bridge, pairing, approvals (§15.5)
cli/tcash/src/...               `tcash app` subcommands
zaino/..., librustzcash/...     compact PQ3 data (§15.6), indexer limits (§15.7)
```

- **UI words:** all strings go through i18next (`en` first). User-facing words follow P53, and
  `tools/check-no-legacy-pool-names.sh` runs over `webwallet/packages/**` as part of its tests.

### 15.2 `tcash-web-core` (Rust → WASM)

- **Targets:** `wasm32-unknown-unknown` via `wasm-bindgen`. Threads come from `wasm-bindgen-rayon`, which needs
  cross-origin isolation, with a single-thread fallback when `crossOriginIsolated` is false. It must also build
  natively, so the same tests run in `cargo test`.
- **Dependencies:** our `librustzcash` crates by path. No crates.io copies of `zcash_*`; `tools/check-librustzcash-from-repo.sh`
  is extended to `webwallet/crates`. `getrandom` uses its browser backend.
- **Storage:** `zcash_client_sqlite` on SQLite-WASM with an OPFS virtual file system (§5.2), one database file per
  wallet: `opfs:/tcash/<network>/<wallet-id>/wallet.db`. Our existing migrations, unchanged.
- **Networks:** `TcashNetwork::{Main, Test, Regtest}` only. Zcash networks are refused at the API.
- **Exposed functions** (all async, called only from inside the worker):

| Function | Behaviour (must match the CLI and `tcash-wallet`) |
|---|---|
| `create_wallet(network, phrase_or_null, birthday_or_null)` | New 24-word phrase if none given (BIP39 English, no passphrase). A new wallet's birthday is the tip; a restored one's is height 1 unless given (T1). Creates ZIP 32 account 0 and reserves the PQ3 gap (FC-06) |
| `sync(progress_cb)` | Compact-block scan from the birthday; PQ3 discovery (§15.6 when present, else address queries); gap extension; reports scanned/tip heights and `recovering` as in the CLI |
| `balance()` | Same fields and meaning as `tcash wallet balance --json` (spendable, pending, immature, per pool) |
| `addresses(kind)` / `new_address(kind)` | `kind` is `unified` (Ironwood plus PQ3 receiver), `pq3` or `transparent`. The same index sequence and encodings as the CLI |
| `propose_send(recipients[], memo?)` | A proposal with fee (ZIP 317, TCASH constants), PQ3 input count and estimated signing time; dust rule FC-27 |
| `build_and_sign(proposal, signer)` | Ironwood proof in the worker; PQ3 signatures through the signer interface (§15.4); stores the transaction before broadcast (WR1, S1 semantics) |
| `broadcast(txids)` | Through the server; failure reporting with the AUD2-1 and AUD2-7 semantics and the same three stable phrases |
| `shield()` | As `tcash wallet shield` |
| `history(cursor)` | Transactions with memos, newest first |
| `export_viewing_key()` / `import_viewing_key()` | `tcuview…` encodings |
| `rescan(from_height)` | As `tcash-wallet repair rescan` |

### 15.3 Worker protocol

- **One owner per wallet database:** the wallet core runs in one dedicated worker. Tabs coordinate through Web Locks
  (`navigator.locks`, lock `tcash-wallet-<id>`): the lock holder owns the database, and other tabs show "open in
  another tab" with a "use here" button that asks the holder to release.
- **Messages** are `{id, method, params}` → `{id, result | error}`, with errors as `{code, message, hint}`. The codes
  reuse the CLI's stable error codes from `cli/SCHEMA.md` (`no_peers`, `timeout`, `rejected`, `insufficient_funds` and
  so on), so the UI handles the same conditions the CLI documents.
- **Progress events** arrive as `{event: "sync" | "prove" | "sign", ...}`.
- **Secrets stay in the worker:** a phrase, once handed in, never comes back out except through `reveal_phrase`. That
  call needs the vault password again and is shown with a warning.

### 15.4 Signer interface

```ts
interface Signer {
  kind: "local-bridge" | "vault" | "session" | "watch-only" | "extension" | "pczt";
  accounts(): Promise<Account[]>;                    // id, network, name, birthday, viewing key
  signPq3(txDigests: Pq3SignRequest[]): Promise<Pq3Signature[]>;   // shown to the person before signing
  authorizeIronwood(proposal: ProposalSummary): Promise<SpendAuthorization>;
}
```

- **Light mode** (vault, session): signing happens in the worker with keys derived from the decrypted phrase. The
  phrase is zeroized after use; the derived keys are held only while unlocked.
- **`local-bridge`:** the page never signs. It sends a proposal to the bridge, which builds, signs and broadcasts
  inside `tcash-wallet` after loopback approval (§15.5).
- **Extension and PCZT** are reserved names for W6 and W8, so later signers need no interface change.

### 15.5 `tcash app` and the wallet bridge

**Commands** (follow `cli/SCHEMA.md` conventions: `--json`, stable exit codes, `tcash app --help`):

- `tcash app [--port P] [--no-open] [--network testnet|mainnet]` installs or updates the app bundle from the
  release (verified with the built-in key, like `tcash install`), starts node and wallet if needed, serves the bundle
  and the bridge on `127.0.0.1:P` (default `18539` on Testnet, `8539` on Mainnet), and opens the browser.
- `tcash app pair [--origin URL]` shows a pairing code. `tcash app pairings [--revoke ID|--revoke-all]` lists and
  revokes pairings.
- `tcash app stop`.

**Bridge HTTP API**, at `http://127.0.0.1:P/bridge/v1/`, JSON only:

- **Result shapes:** every result has exactly the shape of the matching `tcash --json` command in `cli/SCHEMA.md`,
  produced by the same `tcash-core` functions (no second implementation).
- **Read endpoints:** `status`, `wallets`, `balance`, `addresses`, `history`, `operations`.
- **Write endpoints:**
  - `new-address` and `propose` (create and fee a proposal, no signing).
  - `request-send` (creates a pending approval and returns its id).
  - `approval/<id>` (state: pending, approved, rejected, expired; plus the txid when sent).
  - `import-phrase` (moving a light-mode wallet into `~/.tcash`; always needs approval).
- **Same-origin pages** (the app served by `tcash app` itself, or the desktop app) are trusted for reads and still
  need approval for sends. The approval page is the same.

**Pairing (hosted `app.tcash.one` or IPFS origins):**

- **Allowed origins:** built into `tcash` (`https://app.tcash.one` and the release's IPFS gateway origins) plus
  `--origin` additions typed by the person. Any other `Origin` header gets `403` and no CORS headers.
  `Access-Control-Allow-Private-Network: true` is sent only to allowed origins.
- **The flow:**
  1. The page calls `POST /bridge/v1/pair/start` and gets a 6-digit code to show.
  2. The person confirms the same code in `tcash app pair` or on the loopback page `http://127.0.0.1:P/approve`.
  3. The bridge then issues a random 256-bit bearer token bound to that origin, valid 30 days, revocable, and stored
     hashed in `~/.tcash/app/pairings.json`.
- **Scopes:** `read` (default) and `request-send`. A paired origin can never approve.

**Approval page** at `http://127.0.0.1:P/approve/<id>`, served by `tcash app` from the signed bundle's approval
route:

- It shows network, wallet, recipients (with phishing-list and network checks), amounts, fee and memo.
- The person types nothing secret; they click Approve or Reject. Approvals expire after 10 minutes.
- **One-time token:** the page gets a one-time CSRF token in its URL, which the bridge checks. It must be loaded from
  loopback and cannot be framed (CSP `frame-ancestors 'none'`).
- **What approval does:** the bridge runs the same send path as `tcash wallet send` and returns the CLI's result.

**Cookies and logs:** the wallet's RPC cookie never leaves `tcash`. The bridge logs every request (origin, endpoint,
result) to `~/.tcash/logs/app-<network>.log`, rotated like the others (S9).

### 15.6 PQ3 data in compact blocks (D3)

**Proto changes**, in both copies (`zaino/packages/zaino-proto/proto/compact_formats.proto` and
`librustzcash/zcash_client_backend/proto/compact_formats.proto`), in `CompactTx`:

```proto
// TCASH: PQ3 (SLH-DSA) transparent outputs and spends, so light wallets find PQ3 funds locally (PLAN P62 (3)).
repeated CompactPqOutput pqOutputs = 101;  // field numbers far from upstream's to avoid future collisions
repeated CompactPqSpend  pqSpends  = 102;
message CompactPqOutput { uint32 index = 1; bytes keyHash = 2; uint64 value = 3; uint32 alg = 4; }  // keyHash [32]
message CompactPqSpend  { bytes prevoutTxid = 1; uint32 prevoutIndex = 2; }
```

- **Indexer:** Zaino fills these for every block it serves. Old clients ignore unknown fields.
- **Wallet:** `zcash_client_backend`'s scanner matches `keyHash` against the wallet's PQ3 addresses (gap window
  included) and marks spends by outpoint. When the fields are present, no PQ3 address query goes to the server.
- **Tests:**
  - Byte-level fixtures for the new messages.
  - A scan test where a PQ3 payment and its spend are found from compact blocks alone.
  - The CLI wallet's results equal the light wallet's on the same Regtest chain.
- **Consensus:** none, and this is recorded as such in CHANGES.

### 15.7 Light-wallet server (W1)

- **Zaino:** AUD1 M8 (address history bounded by height in the store; a global work budget) and M14:
  - gRPC limits: concurrent streams, message size, per-IP rate (token bucket), request deadlines;
  - supervision;
  - `tcash-indexer` in the release archive and the `tcash-node` image (opt-in flag).
- **gRPC-web:** `tonic-web` in Zaino is preferred, so there is one process and one place for limits. An Envoy or
  Traefik `grpcWeb` proxy is the fallback. Either way: CORS for the app's origins and `http://localhost:*` /
  `http://127.0.0.1:*` only; TLS at the edge.
- **Deployment:** the maintainers deploy the hosted instance. The implementation ships the configs
  and a `docker compose` for self-hosting (`zebrad + tcash-indexer + proxy`) under `webwallet/server/`.

### 15.8 Reproducible bundle and release

- **Build:** in a pinned container (Node and Rust versions plus image digest recorded), with `SOURCE_DATE_EPOCH`, a
  frozen lockfile and no network after dependency fetch. Output: `tcash-app-<version>.tar.gz` and `APP-HASHES`
  (every file's SHA-256 plus the IPFS CID).
- **Signing:** both files go into the release's signed `SHA256SUMS` (release/RELEASING.md gets the steps, following
  the T8 ordering).
- **Checks:** `webwallet/build/check-reproducible.sh` rebuilds the bundle and compares, like the node's.
  `webwallet/build/check-deployed.sh <url>` fetches every file from a deployed site and compares it with
  `APP-HASHES` (§7.1 watch).

### 15.9 Vault format (light mode), version 1

```json
{ "format": "tcash-vault", "version": 1, "network": "testnet",
  "kdf": { "name": "argon2id", "m_kib": 65536, "t": 3, "p": 1, "salt": "<base64 16B>" },
  "cipher": { "name": "xchacha20poly1305", "nonce": "<base64 24B>" },
  "wallets": "<base64 ciphertext of the JSON array [{id, name, phrase, birthday, created_at}]>" }
```

- **Parameters:** the Argon2id settings above are the target. W0 measures them on a mid-range phone and may lower
  `m_kib` to no less than 19,456, which is OWASP's minimum. The chosen values are written into this section.
- **Storage:** IndexedDB, one record per network. The export file is the same JSON. Import accepts only
  `format: tcash-vault`, version ≤ 1.
- **Sessions:** wallets keep no vault record and only a wallet database, which is encrypted at rest with a random
  key held in memory, so it is useless after the tab closes.

