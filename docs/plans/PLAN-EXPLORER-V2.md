# Explorer v2: plan

Status: **approved (PLAN P37); backend started 2026-12-04**, in parallel with the wallet PQ3 work (owner's call). §6 is
answered. Charts are built and tested on Regtest data until the reset Testnet has history.

## 1. Why

The v1 explorer (`infra/explorer/`, P35) is deliberately minimal: correct, read-only and safe, but it has no history,
charts or live updates, and plain styling. The explorer is one of the most visited pages of a coin's ecosystem, and
the owner wants it to look as good as the website: very clean, with live animation like the homepage's block
animation.

## 2. Look and feel

- **Same design language as the website**: its fonts (Space Grotesk, IBM Plex Mono), colour
  tokens, spacing and components. **Copy** them (design tokens, the network panel `NetworkPanel.astro` and
  `src/scripts/network.ts`, the block animation) into the explorer front end rather than redrawing them; no shared package.
  When the design changes, update both.
- **Live**: new blocks animate in as they arrive (the homepage's block animation), the mempool updates in place, and
  counters tick, all pushed over a WebSocket. Nothing needs a reload.
- **Clean and fast**: generous whitespace, one idea per panel, readable on a phone; respects `prefers-reduced-motion`
  (animations off, content identical); works without JavaScript for every page except the live parts (server-rendered
  first).
- **Accessible**: semantic HTML, keyboard navigation, colour contrast meeting WCAG AA.

## 3. Features

| Area | What |
|---|---|
| Home | Live block stream (animated), tip, difficulty, hash rate, mempool size, the next halving countdown, value pools |
| Blocks and transactions | v1's pages, redesigned: transparent and PQ3 inputs/outputs (alg, key hash), Ironwood actions count and value balance (shielded amounts are never shown), fees, confirmations live |
| Addresses | `Tm…`/`tcpq…` pages with paged history, balance over time |
| Mempool | Pending transactions, fees paid, size |
| Charts (from our own index) | Block time, difficulty, hash rate, transactions per day, fees; supply and issuance schedule |
| Privacy views | Ironwood pool size over time; share of transactions that are fully shielded |
| Post-quantum views | Coins held in PQ3 outputs over time; PQ3 transactions per day (unique to TCASH) |
| Search | Height, hash, txid, address; clear errors for other networks' and Zcash addresses |
| API | Versioned JSON API (v1's endpoints kept) and the WebSocket feed, documented; also feeds the website's live stats |

## 4. Architecture (proposed)

- **Backend (Rust, extends `infra/explorer/`)**: a small indexer that follows zebrad's RPC and stores what the charts
  and history need in an embedded database (SQLite to start), handling reorgs; the JSON API; a WebSocket that pushes
  new blocks, mempool changes and stats. Still read-only towards the node, no RPC passthrough, bounded inputs.
- **Frontend**: Astro, like the website, server-rendered with small client scripts for live parts and charts (a light
  charting approach without heavy frameworks). Where it lives is an open question (§6).
- **Website integration**: the homepage's live panel can read the explorer's WebSocket and API, so one data path
  serves both.

## 5. Acceptance

- Page and API values match zebrad on a synced Testnet node (automated E2E on Regtest, as v1, plus chart backfill
  checks).
- Survives a reorg in the indexer (test), and a node restart.
- Lighthouse performance and accessibility scores ≥ 90 on home, block, transaction and address pages.
- Reviewed by the owner visually before deployment.

## 6a. Owner's answers (2026-12-04)

1. **The website team builds the front end**, against the explorer's API and live feed; the backend is built in this
   monorepo (`infra/explorer/`). The API contract (`infra/explorer/API.md`) is the hand-off.
2. **The front end lives in its own repository** (published at launch, P16), built by the
   website team in the website's design system (shared tokens and components), deployed at its own hostname. (Changed
   by the owner on 2026-12-04 from "in the website repo".)
3. **One host, networks as path prefixes** (owner, 2026-12-04, superseding separate hostnames): the explorer is
   `https://explorer.<domain>`; **Testnet at `/testnet/...`** (e.g. `/testnet/block/123`), Mainnet at the root once it
   launches (until then `/` redirects to `/testnet`), with a Mainnet | Testnet toggle. Browser API and live feed:
   `https://explorer.<domain>/testnet/api/v2/...` and `wss://explorer.<domain>/testnet/api/v2/live`. The front end is
   Astro with server-side rendering on Cloudflare Workers; its Worker strips the `/testnet` prefix and proxies (incl.
   WebSocket upgrades) to the Testnet backend's own origin, **`testnet-explorer.<domain>`** (no path prefix there),
   forwarding the browser's `Origin`, so the backend's allowed WebSocket origin is `https://explorer.<domain>`.
4. **SQLite** to start.

## 6. Questions (asked and answered in §6a)

1. Where the frontend lives: in the website repo as `/explorer` pages sharing its components (recommended) · in the
   monorepo beside the backend, importing the website's design tokens · a separate repo.
2. Hostname: `explorer.<domain>` (recommended) · `<domain>/explorer`.
3. Database: SQLite (recommended to start) · PostgreSQL.
4. Who builds the frontend: the website team, against the explorer's API (recommended: one design hand) · the
   explorer stream.
