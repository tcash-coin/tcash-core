// tcash-stats: serves https://tcash.one/api/testnet/stats.json (infra/stats/README.md; schema in validate.js).
//
// GET/HEAD return the latest file, cached at the edge for 10 s (audit FA-09a). GET /api/testnet/live upgrades to a
// WebSocket that receives every new file as it's pushed (src/live.js). PUT stores a new file; it's accepted
// only from the collector (shared bearer token in the PUSH_TOKEN secret) and only if it passes the strict schema in
// validate.js (FA-09b, c). Body size is measured in bytes (FA-09d). Aggregates only: the collector reads a node's RPC
// on 127.0.0.1; no node RPC is ever reachable from here.

import { validateStats } from "./validate.js";
import { LiveStats } from "./live.js";

export { LiveStats };

const NETWORKS = { "/api/testnet/stats.json": "testnet" };
const LIVE = { "/api/testnet/live": "testnet" };
const ORIGINS = new Set(["https://www.tcash.one", "https://tcash.one"]);
const MAX_BYTES = 64 * 1024;
const MAX_AGE_S = 10;

const json = (status, body, extra = {}) =>
  new Response(JSON.stringify(body) + "\n", {
    status,
    headers: { "content-type": "application/json; charset=utf-8", "cache-control": "no-store", ...extra },
  });

function tokenMatches(header, token) {
  if (!token) return false;
  const expected = new TextEncoder().encode(`Bearer ${token}`);
  const given = new TextEncoder().encode(header || "");
  return given.byteLength === expected.byteLength && crypto.subtle.timingSafeEqual(given, expected);
}

// The one global LiveStats Durable Object for a network.
const live = (env, network) => env.LIVE.get(env.LIVE.idFromName(network));

// GET /api/testnet/live (WebSocket): pages from our own origins only; the Durable Object does the rest.
function connectLive(request, env, network) {
  if (request.method !== "GET") return json(405, { error: "method not allowed" }, { allow: "GET" });
  if (request.headers.get("upgrade")?.toLowerCase() !== "websocket") {
    return json(426, { error: "upgrade to websocket required" }, { upgrade: "websocket" });
  }
  if (!ORIGINS.has(request.headers.get("origin"))) return json(403, { error: "origin not allowed" });
  return live(env, network).fetch(new Request("https://live/connect", request));
}

// One cache entry per hostname and path. The query string is ignored, so "?nocache=…" can't force R2 reads.
const cacheKey = (url) => new Request(`${url.origin}${url.pathname}`, { method: "GET" });

async function serve(request, env, ctx, url, key) {
  const cache = caches.default;
  let response = await cache.match(cacheKey(url));
  if (!response) {
    const object = await env.STATS.get(key);
    if (!object) return json(503, { error: "no data yet" }, { "retry-after": "15" });
    response = new Response(object.body, {
      headers: {
        "content-type": "application/json; charset=utf-8",
        "cache-control": `public, max-age=${MAX_AGE_S}`,
        etag: object.httpEtag,
        "last-modified": object.uploaded.toUTCString(),
        "x-content-type-options": "nosniff",
      },
    });
    ctx.waitUntil(cache.put(cacheKey(url), response.clone()));
  }
  return request.method === "HEAD" ? new Response(null, { status: response.status, headers: response.headers }) : response;
}

async function store(request, env, ctx, url, key, network) {
  if (!tokenMatches(request.headers.get("authorization"), env.PUSH_TOKEN)) return json(401, { error: "unauthorized" });
  if (Number(request.headers.get("content-length") || 0) > MAX_BYTES) return json(413, { error: "too large" });
  const bytes = await request.arrayBuffer();
  if (bytes.byteLength > MAX_BYTES) return json(413, { error: "too large" });
  let stats;
  try {
    stats = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(bytes));
  } catch {
    return json(400, { error: "not UTF-8 JSON" });
  }
  const problem = validateStats(stats, network);
  if (problem) return json(400, { error: `invalid stats: ${problem}` });
  // Store our own serialization of the validated value, never the raw bytes.
  const body = JSON.stringify(stats);
  await env.STATS.put(key, body, { httpMetadata: { contentType: "application/json; charset=utf-8" } });
  ctx.waitUntil(caches.default.delete(cacheKey(url)));
  // Push the same bytes to every open live page.
  ctx.waitUntil(live(env, network).fetch("https://live/broadcast", { method: "POST", body }));
  return new Response(null, { status: 204, headers: { "cache-control": "no-store" } });
}

export default {
  async fetch(request, env, ctx) {
    const url = new URL(request.url);
    if (LIVE[url.pathname]) return connectLive(request, env, LIVE[url.pathname]);
    const network = NETWORKS[url.pathname];
    if (!network) return json(404, { error: "not found" });
    const key = `${network}/stats.json`;
    if (request.method === "GET" || request.method === "HEAD") return serve(request, env, ctx, url, key);
    if (request.method === "PUT") return store(request, env, ctx, url, key, network);
    return json(405, { error: "method not allowed" }, { allow: "GET, HEAD, PUT" });
  },
};
