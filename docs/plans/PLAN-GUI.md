# Desktop GUI: plan

Status: **approved 2026-12-05 (PLAN P46): Tauri 2; separate repo; unsigned Testnet preview after P24; other §7 defaults stand** (PLAN P41: "a desktop GUI (node, wallet, mining) built on the same Rust
core (`tcash-core`) as the CLI; CLI first, GUI right after"). Inputs: PLAN P6, P12, P23, P29, P32, P36, P39,
P41, P42, P44, P45; `docs/plans/PLAN-ONBOARDING.md` §6 and §9; `cli/` (`tcash-core`, `SCHEMA.md`, `AGENTS.md`);
`docs/plans/PLAN-EXPLORER-V2.md`; the website's content rules. Questions for the owner are in §7. Anything not checked
against code or a primary source is marked **(unverified)**.

## 1. Goals and non-goals

**Goals**

- **One app for people who prefer windows to terminals**: run a node, hold a wallet, mine, on Windows, macOS and Linux.
- **Same core and same data as the CLI.** The app is a front end on `tcash-core`; it reads and writes `~/.tcash/`
  (`TCASH_HOME`), so a person can switch between `tcash` and the app at any time, even while the other is running.
- **Safe by default** (PLAN-ONBOARDING §1): the seed is backed up before any address is handed out, secrets never reach
  logs, the default receive address is private (Ironwood, P39), mined coins go to Ironwood and stay unspendable for 100
  confirmations (P42), and paying a public address is explained before it happens.
- **Simple and beautiful**: the website's design language (Space Grotesk, IBM Plex Mono, its colour tokens, the live
  block animation), one idea per screen, light and dark themes, `prefers-reduced-motion` respected.
- **Private**: no analytics, no telemetry, no remote content. The only network traffic is the node's own P2P, local RPC
  on 127.0.0.1, and (if the person allows it) the release check and downloads.

**Non-goals (v1)**

- Mobile. The Zashi-style light wallet stays a separate Phase 6 track (PLAN §3.1).
- A light-client mode (wallet against a remote `tcash-indexer`). v1 always runs a local full node. Possible later.
- Multiple accounts, hardware wallets, address books, price or fiat display, exchange features.
- New wallet or node capabilities that the CLI lacks. Anything the GUI needs goes into `tcash-core` first, so the CLI
  gets it too.
- Localisation. Strings are kept in one file so it can be added later.

## 2. Toolkit

### 2.1 Recommendation

**Tauri 2 with a web UI in the website's design system.** The Rust side is a thin adapter over `tcash-core`
(in-process); the UI is plain HTML/CSS/TypeScript (Svelte 5 + Vite proposed: small, compiled, no virtual DOM; Astro's static output is
the alternative if the website team prefers its own tool, though an app with live state suits Svelte better), styled with
design tokens, fonts and the block animation **copied** from the TCASH website, as the explorer does
(PLAN-EXPLORER-V2 §2).

Why: it is the only option that reuses the website's design system as-is, keeps the core in Rust in the same process,
has a capability-based IPC allow-list, ships a small shell, and has a maintained updater that verifies minisign-format
signatures, the same signature scheme as our releases (P32).

### 2.2 Comparison

| | **Tauri 2** (recommended) | **egui** (native Rust, immediate mode) | **iced** (native Rust, Elm style) | **Electron** |
|---|---|---|---|---|
| How the UI is drawn | System webview: WebView2 (Windows), WKWebView (macOS), WebKitGTK (Linux) | Own renderer (wgpu or glow) | Own renderer (wgpu or tiny-skia) | Bundled Chromium |
| Reuses the website's design | **Yes**: same CSS tokens, fonts, SVG and the block animation script | No: fonts yes, every component redrawn by hand; looks "tool-like" without much work | No: same as egui, somewhat better styling | Yes |
| Calls `tcash-core` | In process (Rust commands) | In process, directly | In process, directly | Through a native addon (napi-rs) or by spawning `tcash --json` |
| App shell size (without node/wallet) | ~3–10 MB (unverified) | ~5–15 MB (unverified) | ~8–20 MB (unverified) | ~80–150 MB (unverified) |
| Security model | Per-window **capabilities** allow-list each IPC command and plugin; CSP set in config and injected; no Node.js in the UI; optional isolation pattern; assets served from the bundle over a custom protocol | No web content, so no XSS or injected-script class at all; the smallest attack surface | Same as egui | Large: Node.js in the main process; must configure `contextIsolation`, `sandbox`, a minimal preload; Chromium security updates every few weeks |
| Platforms | Windows 10+, macOS 10.15+, Linux (WebKitGTK 4.1); Apple Silicon native (unverified: exact minimums) | All three; Apple Silicon native | All three; Apple Silicon native | All three; Apple Silicon native |
| Weak spot | Three different webviews; **WebKitGTK on Linux** renders and animates less smoothly than the others and has had blank-window bugs with some NVIDIA drivers (unverified for current versions; a known workaround is an environment variable) | Polish and typography; text input and IME are basic; long-address rendering and selection need care | Smaller ecosystem; screen-reader support behind egui (unverified) | Size, memory, patch treadmill |
| Accessibility | Webview's native accessibility (VoiceOver, Narrator/NVDA, Orca) from semantic HTML, the same as the website's WCAG AA work | AccessKit integration (Windows and macOS good; Linux via AT-SPI, maturing) (unverified) | Limited (unverified) | Chromium's, very good |
| Auto-update | Official updater plugin; signatures are **minisign-format** keys (`tauri signer`) | Build our own (`self_update`-style) | Build our own | `electron-updater` (code-signing based) |
| Licence | MIT / Apache-2.0 | MIT / Apache-2.0 | MIT | MIT (Chromium BSD + others) |
| Who can build the UI | The website team's skills apply directly | Rust GUI work only | Rust GUI work only | Web skills |

Two things limit how much the shell size matters: the node and wallet binaries dominate any bundle (local macOS arm64
builds today: `zebrad` 98 MB and `tcash-wallet-zebra` 100 MB, uncompressed), and every option needs code signing on
macOS and Windows (§2.3). So the decision is mainly **design reuse and security model**: Tauri wins the first and is
acceptable on the second if the allow-list is kept tight (§3.5). egui is the fallback if the owner prefers "no web
technology at all" over the website's look.

### 2.3 Code signing and notarization

| Platform | Without signing | With signing | Cost and action |
|---|---|---|---|
| **macOS** | Gatekeeper blocks the app. Since macOS 15 the right-click "Open" bypass is gone: people must allow it in System Settings → Privacy & Security (unverified: exact wording per version). Unacceptable for a flagship app | Developer ID Application certificate, hardened runtime, every executable in the bundle signed (the app, `zebrad`, `tcash-wallet`, `tcash-wallet-zebra`), then notarized with `notarytool` and stapled | **Apple Developer Program, US$99/year** (unverified: current price). An **individual** account shows the account holder's legal name as the developer in the certificate and to users; an **organization** account shows the organization but needs a legal entity and a D-U-N-S number (free, takes days to weeks) |
| **Windows** | SmartScreen shows "Windows protected your PC" until the file builds reputation; people click "More info → Run anyway" | Authenticode-signed installer and binaries | Options (all unverified, prices change): **Azure Trusted Signing** (~US$10/month; eligibility limited to established organizations and some individuals in some countries); an **OV certificate** (~US$200–500/year, key must live in an HSM or cloud signing service since 2023). EV certificates no longer skip SmartScreen's reputation check, so they aren't worth their premium |
| **Linux** | Normal | Not applicable | AppImage and `.deb` covered by the existing signed `SHA256SUMS` (P32); nothing to buy |

How this fits P32: Apple and Microsoft signatures are made on an online build machine with those certificates; the
**release minisign key still signs `SHA256SUMS`**, which then lists the signed installers. One wrinkle: signed
macOS and Windows files are not byte-reproducible (the signature changes them). The release notes would publish the
hash of the unsigned build too, and `check-reproducible.sh` compares after stripping signatures (macOS `codesign
--remove-signature`; Windows `osslsigncode remove-signature`) (unverified that stripping restores identical bytes;
to be tested in G5).

### 2.4 Auto-update

- **Node and wallet binaries** already update through `tcash-core::install` (minisign over `SHA256SUMS`, trusted
  comment names the version, per-archive SHA-256). The GUI calls the same code: nothing new to trust.
- **The app itself**, two steps:
  1. **G5: verified "update available".** The app (if allowed, §5 first run) checks the release feed at most daily,
     verifies `SHA256SUMS.minisig` with the built-in release key via `tcash-core`, and offers the new installer. The
     person installs it.
  2. **G7: one-click update** with Tauri's updater. Its signature files are minisign-format, so the **same
     release key** can sign each installer (`.sig`) at release time (unverified: that a key made with
     `minisign -G` loads in Tauri's updater as-is; if not, a second updater key). The app also checks
     the installer against the signed `SHA256SUMS`, so one key compromise alone is not enough.
- The update check is the app's only call home. It is opt-in at first run (recommended on), and says what it
  contacts (the GitHub releases URL, which sees the IP address).
- On Mainnet, the node's end-of-support halt (P7) makes updates matter: the dashboard warns from the node's own
  warning period onwards.

## 3. Architecture

### 3.1 Shape

```text
┌──────────── TCASH app (one process) ─────────────┐
│ Web UI (bundled assets only; CSP; no remote URLs)│
│   stores ← events ── status poller               │
│   invoke(cmd) ──► IPC allow-list (capabilities)  │
│ Rust adapter (gui/src-tauri)                     │
│   commands → tcash-core::ops (shared with CLI)   │
│   supervisor thread, keychain, tray              │
└───────────────┬──────────────────────────────────┘
                │ spawn / pid files / logs   JSON-RPC on 127.0.0.1 (cookies)
      zebrad ◄──┴──► tcash-wallet   tcash-nheqminer[-cuda]
                       ~/.tcash/  (shared with the `tcash` CLI)
```

### 3.2 In-process `tcash-core`, not `tcash --json`

| | In process (recommended) | Drive `tcash --json` |
|---|---|---|
| Types | Shared Rust structs, serialised as the CLI's `data` objects | Parse JSON from stdout |
| Live status | Cheap polling, no process per poll | A process per poll |
| Seed handling | Seed stays in the app's memory, `Zeroizing`; shown from it | `tcash` deliberately won't print the seed to a pipe (SCHEMA: `backup --show` is terminal-only), so the GUI would need a new channel anyway |
| Drift risk | Low **if** the orchestration lives in `tcash-core` | None for behaviour, but the CLI must be bundled and found |

`tcash-core` already fits ("Nothing here prompts: the front end decides what to ask people, and passes their answers
in", `lib.rs`). But about 900 lines of orchestration live in the CLI binary (`cli/tcash/src/commands.rs`: `start_all`,
`backup`, `mine`, `status`, locking). **G0 lifts that into a front-end-neutral `tcash_core::ops` module** returning the
same reports, so the CLI and the GUI call one function per action and cannot drift. The CLI's JSON output stays
byte-identical (its integration tests in `cli/tcash/tests/cli.rs` are the guard).

The GUI also keeps the CLI's error vocabulary: every IPC command returns the `tcash.cli/1` envelope shape (`ok`,
`data`, `error.code`, `error.message`, `error.hint`, `warnings`), so the UI branches on the same stable codes
(`busy`, `backup_required`, `not_running`…) as agents do.

`tcash-core` is synchronous (`ureq`, threads, no async runtime). Tauri commands that block run on a worker thread
(`async` commands with `spawn_blocking`), never on the UI's main thread. Long operations (install, `wait_synced`,
send) report progress as events.

### 3.3 State model

- **Disk is the truth.** `~/.tcash/config.toml`, pid files and the processes' RPC are authoritative, because the CLI may
  change them while the app runs.
- **The Rust side** keeps a `Home`, the parsed `Config` (re-read when the file changes: file watcher plus a check on
  every action), and one **status poller** thread: every 2 s while the window is visible (every 15 s in the tray) it
  builds the same `Status` as `tcash status` (node, sync, wallet balance, mining) and emits it as an event only when it
  changed. A new tip triggers the block animation.
- **The UI** holds read-only stores fed by those events, plus per-screen form state. It never computes balances or sync
  itself.
- **Writes** go through `ops`, which take the data-directory lock (`fsutil::DirLock`). If the CLI holds it, the action
  returns `busy`; the UI says "a `tcash` command is changing things" and retries for a few seconds.

### 3.4 Process supervision

- `tcash-core` starts zebrad, tcash-wallet and the pool miners **detached**, tracked by pid files that record
  executable and start time (`process.rs`). So the app **adopts** whatever is running (started by the CLI or a
  previous app session) and the CLI sees what the app started.
- **Supervisor** (new, in `tcash-core` so a future `tcash node start --foreground` or service mode can reuse it): checks
  liveness every 5 s; if a process the person wanted running dies, the app shows the last log lines and restarts it,
  with backoff, at most 3 times in 10 minutes, then stops and explains.
- **Window close and quit**: closing the window keeps the node and wallet running with a tray icon; **Quit** stops the
  miner, wallet and node gracefully (owner question 9 offers alternatives). Start-at-login is opt-in.
- **Windows graceful stop**: today `process.rs` terminates on Windows (no SIGTERM), which risks the node's RocksDB and
  the wallet's SQLite. G0 stops through the RPC `stop` method first (zebrad has one; tcash-wallet's is unverified),
  then the console control event, then terminate.
- **Mining and sleep**: the app keeps the machine awake only while mining and only if the person turns that on; on
  battery it pauses CPU mining by default (setting).

### 3.5 Security model

- **No remote content.** The webview loads only bundled assets. CSP: `default-src 'self'; script-src 'self';
  style-src 'self'; img-src 'self' data:; font-src 'self'; connect-src ipc: http://ipc.localhost; frame-src 'none';
  object-src 'none'` (unverified: Tauri 2's exact IPC origins per platform). No `eval`, no inline scripts. External
  links (explorer, docs) open in the system browser after a confirmation, never inside the app.
- **IPC allow-list.** One capability file per window. The main window gets only our own commands (status, the `ops`
  actions) and no generic plugins: no shell, no file-system, no HTTP plugin. The seed window gets only the three seed
  commands. Dev tools are compiled out of release builds.
- **Inputs are validated in Rust** (addresses with `network.classify_address`, amounts with `wallet::parse_amount`,
  memo length, pool URLs with `pool::parse_pool_url`), never trusted from the UI.
- **Dependencies**: a small, locked npm tree (no UI kit), audited in CI-style checks; Rust deps through `cargo deny`
  like `wallet/`.

### 3.6 Secrets

| Secret | Where it lives | Rule |
|---|---|---|
| Seed phrase | Encrypted by tcash-wallet to its age identity (`wallet/<network>/`), as today | Decrypted only to show it in the seed window or to check the backup quiz; held in `Zeroizing` memory; never in IPC logs, events, crash reports, the clipboard or the status poller |
| Wallet identity (`encryption-identity.txt`) | Today a plain file, owner-only. **Proposed:** passphrase-encrypted (Zallet supports this: `generate-encryption-identity -p`, then `walletpassphrase` to unlock; `wallet/book/src/guide/setup.md`), with a random 256-bit passphrase stored in the **OS keychain** (macOS Keychain, Windows Credential Manager, Linux Secret Service, via the `keyring` crate) | `tcash-core` gets the keychain code, so the CLI unlocks the same way. Where no keychain exists (headless Linux), the CLI asks for a passphrase or reads `--passphrase-file`. Converting an existing plain identity in place is unverified and tested first on Regtest. This is PLAN-ONBOARDING §9.5 ("seed passphrase via the OS keychain later, with the GUI"), read as a wallet-encryption passphrase, **not** a BIP 39 passphrase (which would break restoring into other wallets). Owner question 8 |
| RPC cookies | Node and wallet data directories, owner-only (`rpc.rs`) | Unchanged |

Seed window specifics: a separate window with **content protection** on (excluded from screenshots and screen
sharing on macOS and Windows; Tauri's `content_protected`; not available on Linux (unverified)); no copy button;
the words are removed from the DOM when it closes; restore input is word by word with BIP 39 autocomplete from
`tcash_core::bip39`, and errors name a word's position, never the word (as the CLI does).

### 3.7 Binaries and data

- The installer **bundles** `zebrad`, `tcash-wallet` and `tcash-wallet-zebra` for its platform (one signed and
  notarized unit; works offline). At first run the app installs them into `~/.tcash/bin/` through a new
  `install::Source::Bundled`, verified against the `SHA256SUMS` and `.minisig` shipped inside the app, so the CLI and
  the app share one `bin/` and one `MANIFEST.json`. If `bin/` already holds a newer verified release, it's kept.
- The GPL GPU miner (`tcash-nheqminer-cuda`) is **never bundled**: it is offered as the separate package (`install
  --gpu`), Linux x86-64 only, and only once it is published (P45). This also keeps the app's own licence MIT/Apache-2.0.
- **Branding in one place.** Product name, ticker, home directory and binary names come from `tcash_core::names`
  through one IPC call; UI copy uses them. The app's bundle identifier (`one.tcash.desktop`, say) is hard to change
  after a signed release (keychain items and app data hang off it), so it is settled before the first **signed**
  release (owner question 6).

### 3.8 Where the code lives

Proposed: **`gui/` in the monorepo**, its own Cargo workspace like `cli/` (path dependency on `../cli/tcash-core`), with
`gui/ui/` for the web front end and `gui/ui/design/` holding the copied website tokens, fonts and block animation
(with a note of the website commit they came from). One change can then touch `tcash-core`, the CLI and the GUI
together, with one review. Alternatives in owner question 4.

## 4. Screens and flows

The whole app has a fixed left rail (Home, Receive, Send, Mining, Node, Doctor, Settings) and a network badge. On
Testnet the badge and a thin top bar say **"Testnet: coins have no value"** (as on the website). Units are TCSH
(P29) with 8 decimals, from `names::TICKER`. Amounts are integers in zatoshi all the way to the formatter.

| Screen | Contents | Core calls (existing, or new in G0) |
|---|---|---|
| **First run** | 1. Welcome (what will happen, disk needed). 2. Network: Testnet (Mainnet shown as "not launched", P12; Regtest under "Developer"). 3. Create or restore. 4. Install the bundled binaries (progress). 5. **Backup, mandatory**: the seed window shows the words; the person ticks "I wrote these down and stored them safely"; then a quiz of three random words; only then `confirm_backup_automatically`. No address is shown before this (the wallet refuses anyway on Testnet). "Do it later" is allowed only before any address exists, and the dashboard then shows a persistent "Back up your wallet" card. 6. Optional: update checks on/off, start at login, wallet protection (keychain). 7. Start the node | `ops::init`, `install` (Bundled), `wallet::create`, `reveal_mnemonic`, new `check_backup_words`, `confirm_backup_automatically` |
| **Home (dashboard)** | Live block animation from the website (respects reduced motion); sync: node height / network estimate, peers, "wallet scanning to N"; balance with honest labels: **Private (Ironwood)**, **Post-quantum transparent (tcpq, amounts public)**, **Transparent (legacy)**; **Not yet spendable: mined, M of 100 confirmations** (P42 `immature_coinbase_zat`) and pending; "Shield N TCSH" button when mature transparent or PQ3 coinbase waits (P6); recent transactions; mining summary. While not synced, the balance says it may be incomplete (SCHEMA "Synced") | `doctor::status`, `wallet::balance`, new `wallet::transactions`, `wallet::shield` |
| **Receive** | Default: the Ironwood unified address (carries a PQ3 receiver, P39), with a QR code (rendered in Rust as SVG, `qrcode` crate), copy button, and a ZIP 321 request builder (amount, memo). "Show a post-quantum transparent (`tcpq`) address" as a secondary option with one line: public amounts, and coins should be shielded before use. "New address" for a fresh one. Addresses are never typed or read out (PLAN §3.0 UX rules) | `wallet::address` (`ironwood`, `pq`, `--new`) |
| **Send** | Paste an address or a ZIP 321 URI (QR from an image file later). The app classifies it: **Ironwood/unified** → "Private: amount and recipient are hidden" (`FullPrivacy`); **`tcpq` or transparent** → a clear warning card "This payment is public: anyone can see the amount and the recipient" and an explicit tick (`AllowRevealedRecipients`, as `send_params` chooses today). Memo only for shielded recipients (≤ 512 bytes). Fee shown before confirming (ZIP 317 at 400 zat per logical action, P26/P31; a PQ3 input adds ~21,200 zat). Spendable vs immature shown; if immature coinbase blocks the amount, the message says from which height it's spendable (as the CLI). Confirmation screen, then progress, then txid with an explorer link (opens the browser) | `wallet::send`; **new: fee preview** (from a wallet proposal RPC if tcash-wallet has one, else computed from ZIP 317 and the selected notes; unverified which) |
| **Mining** | Solo (default): CPU threads slider (1 … cores; default 1; a note on heat and battery), where coins go (Ironwood default; `tcpq` with the public-amounts note), active/stopped, blocks found since start, last block, network solutions/s and the expected share (solo has no local hash rate, SCHEMA). Pool: URL, worker, CPU or GPU, hash rate and shares (accepted, stale, duplicate, rejected). GPU option only on Linux x86-64 with a supported NVIDIA GPU and the published GPU package (P45); elsewhere a short explanation. Mining needs a synced node; the screen waits and says so | `mining::start/stop/status`, `gpu::detect`, `doctor::gpu_check` |
| **Node** | Running/stopped, start/stop, peers, ports, external address, custom peers, disk used, data directory (read-only; `TCASH_HOME`), logs viewer (tail, filter, "open log folder") | `node::status`, `node::logs`, config edits through `ops` |
| **Doctor** | The `tcash doctor` checks as a list (ok/warn/fail/skip) with the `fix` text; where the fix is one action, a button does it. G0 adds a structured `action` id to each check (an additive field in `tcash.cli/1`), so the GUI doesn't parse `run: …` strings | `doctor::doctor` |
| **Settings** | Network switch (stops miner, wallet, node; changes `config.network`; starts the other network; each network has its own wallet and seed, and the app says so); theme (system/light/dark); update checks; start at login; keep running in the tray; wallet protection; backup again / show seed (re-authenticates with the OS where possible); wallet database backup | new `ops::switch_network`; `wallet::backup_db` |

Design: copy the website's tokens (`--bg`, `--surface`, `--card`, `--text`, `--muted`, `--accent`, `--line`; light and
dark sets), fonts (self-hosted woff2, OFL) and `network.ts`'s block animation into `gui/ui/design/`; numbers and
addresses in IBM Plex Mono; generous spacing; no modal stacks; every state (loading, syncing, empty, error) designed.
The website team proposes two directions as static HTML mockups of Home, Send and first-run before G2, and the owner
picks one (owner question 5).

## 5. Phasing, tests and risks

### 5.1 Phases (rough effort in focused agent-days; each phase ends with review and the owner's look)

| Phase | Work | Effort | Depends on |
|---|---|---|---|
| **G0** Core | `tcash_core::ops` (lift CLI orchestration; CLI output unchanged), `switch_network`, supervisor, graceful stop via RPC (all platforms), `install::Source::Bundled`, keychain unlock (CLI too), backup-word check, transactions list, fee preview, structured doctor actions. CHANGES rows, tests per change | 5–7 | |
| **G1** Design | Website team: two directions as HTML mockups (Home, Send, first run, Mining) in the copied tokens; owner picks | 2–3, parallel with G0 | owner pick |
| **G2** Skeleton | Tauri 2 app in `gui/`, capabilities and CSP locked down, envelope-shaped IPC, status poller and events, adoption of running processes, Home (read-only), Node, Doctor; Linux and macOS dev builds | 4–5 | G0 (partly), G1 |
| **G3** Wallet | First run (create, restore, mandatory backup with quiz), seed window, Receive (QR, ZIP 321), Send (privacy policy, fee preview, confirmation), Shield, keychain protection | 6–8 | G0, G2 |
| **G4** Mining and settings | Mining (solo, pool, GPU where available), network switching, tray and background, start at login, logs | 4–5 | G2 |
| **G5** Packaging | Linux AppImage and `.deb`; macOS arm64 `.dmg` (signed and notarized if the account exists); Windows installer (signed if a certificate exists); release builds of zebrad and tcash-wallet for macOS and Windows (also unblocks the CLI there); reproducibility notes; RELEASING.md additions; verified update notice | 5–8, plus **0–10 for Windows** if zebrad or tcash-wallet need porting fixes (unverified) | G3, G4, owner signing answers |
| **G6** Test and review | E2E suite on Regtest (Linux test machine), agent-driven scenario test, accessibility pass, independent security review of IPC and seed handling (P43: significant work gets an independent review) | 4–6 | G5 |
| **G7** One-click update | Tauri updater signed with the release key, cross-checked against `SHA256SUMS` | 2–3 | after the first GUI release |

Total about 30–45 agent-days of work; calendar time depends on parallel streams (G1 with G0; G4 with G3).

### 5.2 Test strategy

1. **Core**: unit and integration tests for every new `ops` function, on Regtest, in `cli/` (the CLI's `cli.rs`
   suite also proves the lift changed no output).
2. **Adapter**: Rust tests that every IPC command validates input and returns the envelope; a test that the
   capability files list exactly the expected commands (a new command fails the test until it is added on purpose);
   a test that no IPC response or log line contains a seed word (run a create + backup + restore flow with a fixed
   Regtest seed and grep everything captured).
3. **UI in a browser**: the front end runs in Vite with Tauri's IPC mocked (`@tauri-apps/api/mocks`); Playwright
   component and flow tests with fixture statuses (syncing, synced, immature coinbase, `busy`, node down); **axe**
   accessibility checks on every screen in both themes; screenshots for visual review.
4. **Real E2E on the Linux test machine**: the built app driven through WebDriver (`tauri-driver` with WebKitWebDriver; Tauri's
   WebDriver support covers Linux and Windows, not macOS (unverified for Tauri 2.x current)) against Regtest:
   create wallet → backup quiz → mine → watch 100 confirmations → shield → send private and public → switch network →
   quit and confirm processes stopped. Also CLI/GUI interplay: start with `tcash node start`, open the app (adopts),
   `tcash mine start` while the app runs (app shows it), lock contention (`busy`).
5. **Agent-driven UI test (feasible)**: every control has an accessible name (also the accessibility work), so an
   agent can drive the app through the same WebDriver session with a small tool wrapper (list screen elements by role
   and name, click, type, screenshot) and follow a written scenario ("set up a new user on Regtest and mine until
   the balance is spendable"), reporting each step with screenshots. Like the CLI's agent-onboarding trials, the
   measure is: no blockers, and every confusion becomes a fix. Run before each GUI release, on Testnet once Regtest
   passes. On macOS, manual review plus the browser-mode tests.
6. **Owner review** of the look before each release (as the explorer).

### 5.3 Risks

| Risk | Impact | Mitigation |
|---|---|---|
| zebrad and tcash-wallet on **Windows** aren't built or tested by us yet; releases are Linux x86-64 only (RELEASING.md) | Windows GUI slips | Linux and macOS first; Windows a separate step with its own estimate after a build spike |
| **WebKitGTK** differences on Linux (rendering, animation smoothness, NVIDIA blank-window bugs) | Looks worse on Linux, or doesn't start | Test on a Linux machine early (G2); CSS kept simple; motion degrades gracefully; documented workaround |
| **Signing costs and identity**: an individual Apple account shows a person's legal name | Privacy, or an unsigned macOS app | Owner question 2 |
| **Seed in webview memory** while shown | A compromised webview could read it | Separate window with its own minimal capability, no remote content, CSP, content protection, words removed on close, independent review |
| **Two front ends** changing `~/.tcash/` at once | Confusing states | Directory lock (`busy`), disk as truth, file watcher, adoption tests |
| **Hard terminate on Windows** | Node or wallet database damage | Graceful RPC `stop` in G0 before any Windows build |
| **Bundle size** (~200 MB of node and wallet binaries uncompressed) | Slow download | Compressed installers (expected well under that; unverified); release binaries are stripped |
| **Reproducibility vs signing** | Signed files can't be reproduced byte for byte | Publish unsigned hashes; compare after stripping signatures (G5 test) |
| **Mainnet disk growth** | Full-node-only app gets heavy | Light-client mode as a later option (non-goal for v1) |

## 6. Done means

A person on Linux or macOS (and Windows when G5's Windows step lands) installs one file, creates a wallet, is made to
back it up, sees the node sync with the live block animation, receives to an Ironwood address by QR, mines on
Testnet, sees mined coins as "not yet spendable" until 100 confirmations, sends privately (and publicly only after a
clear warning), switches to the CLI and back without losing anything; the E2E, accessibility (axe clean, WCAG AA) and
agent-driven tests pass; an independent review found no open issue in IPC or seed handling; the owner approved the
look.

## 7. Questions for the owner

Multiple choice; the recommended option is first.

1. **Toolkit.** (a) **Tauri 2 with a web UI in the website's design system** (recommended: reuses the website's look,
   in-process Rust core, small shell, capability allow-list, minisign-compatible updater) · (b) egui, native Rust (no
   web technology at all; plainer look, redrawn by hand) · (c) iced, native Rust · (d) Electron (large, Chromium patch
   treadmill).
2. **Apple code signing and notarization** (Apple Developer Program, ~US$99/year). (a) **Yes, as an organization**
   (the organization's name is shown, not yours; needs a legal entity and a free D-U-N-S number, which takes days to
   weeks) · (b) yes, as an individual (fastest; the individual's legal name is shown to every macOS user and in the certificate) ·
   (c) not yet: macOS users get the CLI and Docker until signing is set up · (d) ship unsigned (people must override
   Gatekeeper in System Settings; not recommended for a flagship app).
3. **Windows code signing.** (a) **Decide later: Windows GUI comes after Linux and macOS**, once the Windows build
   spike shows the effort · (b) Azure Trusted Signing (~US$10/month; eligibility depends on the organization) ·
   (c) an OV certificate with cloud or HSM signing (~US$200–500/year) · (d) ship unsigned with the SmartScreen warning.
4. **Where the GUI lives.** (a) **`gui/` in the monorepo**, its own Cargo workspace beside `cli/` (one change can touch
   core, CLI and GUI together; part of the public repo, P19) · (b) a separate repo `tcash-coin/tcash-desktop` with
   `tcash-core` as a git dependency (like the explorer front end) · (c) a member of the `cli/` workspace.
5. **Who builds the front end.** (a) **The website team designs it (two mockup directions for your pick, then
   reviews), the GUI stream builds it in `gui/` with copied tokens** · (b) the website team builds the whole front
   end · (c) the GUI stream alone, copying the website's tokens.
6. **Release timing.** (a) **After the first public Testnet release (P24), as a "Testnet preview" for Linux x86-64
   and macOS Apple Silicon** · (b) together with the
   first public Testnet release (delays it by the GUI's G0–G6) · (c) only as a signed release.
7. **Platforms, in order.** (a) **Linux x86-64 and macOS Apple Silicon first, Windows x86-64 next, Intel Macs only
   if asked** · (b) all three at once · (c) Linux only first.
8. **Wallet protection default.** (a) **A random passphrase kept in the OS keychain, unlocked automatically** (protects
   the wallet files if copied, synced or backed up; no typing; the CLI unlocks the same way) · (b) a password the
   person types at each start, optionally remembered in the keychain · (c) as the CLI today: a plain identity file
   with owner-only permissions.
9. **Closing the window.** (a) **Keep the node and wallet running in the tray; Quit stops everything gracefully** ·
   (b) closing stops everything · (c) ask the first time and remember.
10. **App updates.** (a) **A verified "update available" notice first (checked against the minisign-signed
    `SHA256SUMS`), opt-in at first run; one-click updates later, signed by the same release key** ·
    (b) one-click auto-update from the first release · (c) no update check: people watch the releases page.
