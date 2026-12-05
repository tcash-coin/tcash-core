// Tests for the tcash-stats Worker (audit FA-09). Run with `npm test` (Node's built-in runner, no extra packages).
// The Workers runtime pieces the code uses (caches.default, crypto.subtle.timingSafeEqual, an R2 binding) are
// replaced by small in-memory stand-ins below; Request, Response and TextDecoder are Node's own.

import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { timingSafeEqual } from "node:crypto";
import worker from "../src/index.js";
import { LiveStats, MAX_SOCKETS } from "../src/live.js";
import { validateStats } from "../src/validate.js";

crypto.subtle.timingSafeEqual = (a, b) => timingSafeEqual(Buffer.from(a), Buffer.from(b));

// Workers-only WebSocket pieces. Node's Response refuses status 101, so let the upgrade response through.
class FakeSocket {
  sent = [];
  closed = null;
  send(message) {
    if (this.closed) throw new Error("socket closed");
    this.sent.push(message);
  }
  close(code, reason) {
    this.closed = { code, reason };
  }
}
globalThis.WebSocketPair = function WebSocketPair() {
  return { 0: new FakeSocket(), 1: new FakeSocket() };
};
globalThis.WebSocketRequestResponsePair = class {
  constructor(request, response) {
    Object.assign(this, { request, response });
  }
};
const NodeResponse = Response;
globalThis.Response = class extends NodeResponse {
  constructor(body, init = {}) {
    super(init.status === 101 ? null : body, init.status === 101 ? { ...init, status: 200 } : init);
    if (init.status === 101) {
      Object.defineProperty(this, "status", { value: 101 });
      this.webSocket = init.webSocket;
    }
  }
};

// The Durable Object's state: hibernatable sockets and storage.
class FakeState {
  sockets = [];
  stored = new Map();
  autoResponse = null;
  storage = { get: async (key) => this.stored.get(key), put: async (key, value) => void this.stored.set(key, value) };
  acceptWebSocket(socket) {
    this.sockets.push(socket);
  }
  getWebSockets() {
    return this.sockets.filter((socket) => !socket.closed);
  }
  setWebSocketAutoResponse(pair) {
    this.autoResponse = pair;
  }
}

class MemoryCache {
  entries = new Map();
  async match(request) {
    return this.entries.get(request.url)?.clone();
  }
  async put(request, response) {
    this.entries.set(request.url, response.clone());
  }
  async delete(request) {
    return this.entries.delete(request.url);
  }
}

class MemoryR2 {
  objects = new Map();
  gets = 0;
  async get(key) {
    this.gets += 1;
    const text = this.objects.get(key);
    if (text === undefined) return null;
    return {
      body: new Response(text).body,
      text: async () => text,
      httpEtag: '"etag"',
      uploaded: new Date("2026-12-03T00:00:00Z"),
    };
  }
  async put(key, value) {
    this.objects.set(key, value);
  }
}

const TOKEN = "test-token-1234567890";
const BASE = "https://www.tcash.one/api/testnet/stats.json";
const fixture = () => JSON.parse(readFileSync(new URL("./fixtures/stats.json", import.meta.url), "utf8"));

function setup() {
  globalThis.caches = { default: new MemoryCache() };
  const env = { STATS: new MemoryR2(), PUSH_TOKEN: TOKEN };
  const state = new FakeState();
  const object = new LiveStats(state, env);
  env.LIVE = {
    idFromName: (name) => name,
    get: () => ({ fetch: (input, init) => object.fetch(input instanceof Request ? input : new Request(input, init)) }),
  };
  const pending = [];
  const ctx = { waitUntil: (promise) => pending.push(promise) };
  const call = async (method, { url = BASE, body, headers = {} } = {}) => {
    const response = await worker.fetch(new Request(url, { method, body, headers }), env, ctx);
    await Promise.all(pending.splice(0));
    return response;
  };
  const put = (body, headers = { authorization: `Bearer ${TOKEN}` }) =>
    call("PUT", { body: typeof body === "string" || body instanceof Uint8Array ? body : JSON.stringify(body), headers });
  return { env, state, object, call, put };
}

test("the live fixture passes the schema", () => {
  assert.equal(validateStats(fixture(), "testnet"), null);
});

test("pools without the transitional orchard key pass, and with it it is still checked (P53)", () => {
  const stats = fixture();
  delete stats.pools.orchard;
  assert.equal(validateStats(stats, "testnet"), null);
  stats.pools.orchard = "0.00000000";
  assert.equal(validateStats(stats, "testnet"), null);
  stats.pools.orchard = "-1";
  assert.match(validateStats(stats, "testnet"), /^pools\.orchard: /);
  delete stats.pools.orchard;
  delete stats.pools.ironwood;
  assert.match(validateStats(stats, "testnet"), /^pools: /);
});

test("GET before any data is 503 and not cached", async () => {
  const { call } = setup();
  const response = await call("GET");
  assert.equal(response.status, 503);
  assert.equal(response.headers.get("cache-control"), "no-store");
});

test("a valid PUT is stored as compact JSON and served with max-age=10", async () => {
  const { env, call, put } = setup();
  const stats = fixture();
  assert.equal((await put(JSON.stringify(stats, null, 2))).status, 204);
  assert.equal(env.STATS.objects.get("testnet/stats.json"), JSON.stringify(stats));
  const response = await call("GET");
  assert.equal(response.status, 200);
  assert.equal(response.headers.get("cache-control"), "public, max-age=10");
  assert.equal(response.headers.get("x-content-type-options"), "nosniff");
  assert.deepEqual(await response.json(), stats);
});

test("GETs are served from the edge cache, whatever the query string", async () => {
  const { env, call, put } = setup();
  await put(fixture());
  await call("GET");
  await call("GET");
  await call("GET", { url: `${BASE}?nocache=${Math.random()}` });
  assert.equal(env.STATS.gets, 1);
});

test("a PUT invalidates the cached copy", async () => {
  const { env, call, put } = setup();
  await put(fixture());
  await call("GET");
  const newer = fixture();
  newer.tip.height += 1;
  await put(newer);
  assert.equal((await (await call("GET")).json()).tip.height, newer.tip.height);
  assert.equal(env.STATS.gets, 2);
});

test("HEAD returns headers without a body", async () => {
  const { call, put } = setup();
  await put(fixture());
  const response = await call("HEAD");
  assert.equal(response.status, 200);
  assert.equal(await response.text(), "");
});

test("PUT without the right token is 401", async () => {
  const { put } = setup();
  assert.equal((await put(fixture(), {})).status, 401);
  assert.equal((await put(fixture(), { authorization: "Bearer wrong" })).status, 401);
  assert.equal((await put(fixture(), { authorization: `Bearer ${TOKEN}x` })).status, 401);
  assert.equal((await put(fixture(), { authorization: TOKEN })).status, 401);
});

test("an unset PUSH_TOKEN fails closed", async () => {
  const { env, put } = setup();
  delete env.PUSH_TOKEN;
  assert.equal((await put(fixture(), { authorization: "Bearer " })).status, 401);
  assert.equal((await put(fixture(), { authorization: "Bearer undefined" })).status, 401);
});

test("non-object JSON is 400, not 500 (FA-09c)", async () => {
  const { put } = setup();
  for (const body of ["null", "[]", '"text"', "42", "true"]) assert.equal((await put(body)).status, 400, body);
});

test("malformed bodies are 400", async () => {
  const { put } = setup();
  assert.equal((await put("{not json")).status, 400);
  assert.equal((await put(new Uint8Array([0x7b, 0xff, 0xfe, 0x7d]))).status, 400); // invalid UTF-8
});

test("size is measured in bytes, not UTF-16 units (FA-09d)", async () => {
  const { put } = setup();
  // 22,000 three-byte characters: 22,000 UTF-16 units (under 64 KiB) but 66,000 bytes (over).
  const body = JSON.stringify({ ...fixture(), pad: "€".repeat(22_000) });
  assert.ok(body.length < 64 * 1024 && new TextEncoder().encode(body).byteLength > 64 * 1024);
  assert.equal((await put(body)).status, 413);
});

const mutations = {
  "extra top-level key": (s) => (s.extra = 1),
  "missing top-level key": (s) => delete s.reward,
  "extra nested key": (s) => (s.tip.note = "hello"),
  "wrong network": (s) => (s.network = "mainnet"),
  "free text in updated": (s) => (s.updated = "buy now"),
  "updated in the future": (s) => (s.updated = "2099-01-01T00:00:00Z"),
  "negative height": (s) => (s.tip.height = -1),
  "fractional height": (s) => (s.tip.height = 1.5),
  "uppercase hash": (s) => (s.tip.hash = s.tip.hash.toUpperCase().replace(/^0/, "A")),
  "short hash": (s) => (s.genesis.hash = "00e5"),
  "coins created at genesis": (s) => (s.genesis.coins_created = 1),
  "amount as a number": (s) => (s.supply.circulating = 1.5),
  "amount with 7 decimals": (s) => (s.pools.transparent = "1.0000000"),
  "amount with a leading zero": (s) => (s.pools.ironwood = "01.00000000"),
  "negative amount": (s) => (s.pools.nsm = "-1.00000000"),
  "amount above 21M": (s) => (s.supply.circulating = "21000000.00000001"),
  "changed max supply": (s) => (s.supply.max = "42000000"),
  "halving not ahead of the tip": (s) => (s.halving.next_height = s.tip.height),
  "changed target spacing": (s) => (s.params.target_spacing_s = 1),
  "infinite-ish difficulty": (s) => (s.difficulty = 1e30),
  "hashrate as text": (s) => (s.hashrate_sols = "fast"),
  "history too long": (s) => (s.history.hashrate = Array.from({ length: 301 }, (_, i) => [1_796_300_000 + i, 1])),
  "history point with three items": (s) => (s.history.difficulty = [[1_796_300_000, 1, 2]]),
  "history going back in time": (s) => (s.history.hashrate = [[1_796_300_100, 1], [1_796_300_000, 1]]),
  "history value as text": (s) => (s.history.hashrate = [[1_796_300_000, "x"]]),
};

for (const [name, mutate] of Object.entries(mutations)) {
  test(`strict schema rejects: ${name} (FA-09b)`, async () => {
    const { env, put } = setup();
    const stats = fixture();
    mutate(stats);
    const response = await put(stats);
    assert.equal(response.status, 400);
    assert.match((await response.json()).error, /^invalid stats: /);
    assert.equal(env.STATS.objects.size, 0);
  });
}

test("other paths are 404 and other methods 405", async () => {
  const { call } = setup();
  assert.equal((await call("GET", { url: "https://www.tcash.one/api/testnet/other" })).status, 404);
  assert.equal((await call("GET", { url: "https://www.tcash.one/api/mainnet/stats.json" })).status, 404);
  const response = await call("POST");
  assert.equal(response.status, 405);
  assert.equal(response.headers.get("allow"), "GET, HEAD, PUT");
});

// ---- Live updates over WebSocket (GET /api/testnet/live) ----

const LIVE_URL = "https://www.tcash.one/api/testnet/live";
const upgrade = (origin = "https://www.tcash.one") => ({ upgrade: "websocket", origin });

test("live: a non-WebSocket request is 426", async () => {
  const { call } = setup();
  const response = await call("GET", { url: LIVE_URL, headers: { origin: "https://www.tcash.one" } });
  assert.equal(response.status, 426);
});

test("live: other origins are refused with 403", async () => {
  const { state, call } = setup();
  for (const origin of ["https://evil.example", "http://www.tcash.one", "https://www.tcash.one.evil.example", null]) {
    const headers = origin ? upgrade(origin) : { upgrade: "websocket" };
    assert.equal((await call("GET", { url: LIVE_URL, headers })).status, 403, String(origin));
  }
  assert.equal(state.sockets.length, 0);
});

test("live: both of our origins connect and get the latest file at once", async () => {
  const { state, call, put } = setup();
  const stats = fixture();
  await put(stats);
  for (const origin of ["https://www.tcash.one", "https://tcash.one"]) {
    const response = await call("GET", { url: LIVE_URL, headers: upgrade(origin) });
    assert.equal(response.status, 101);
  }
  assert.equal(state.sockets.length, 2);
  for (const socket of state.sockets) assert.deepEqual(socket.sent, [JSON.stringify(stats)]);
});

test("live: the first connection falls back to R2 when nothing was broadcast yet", async () => {
  const { env, state, call } = setup();
  env.STATS.objects.set("testnet/stats.json", JSON.stringify(fixture()));
  await call("GET", { url: LIVE_URL, headers: upgrade() });
  assert.deepEqual(state.sockets[0].sent, [JSON.stringify(fixture())]);
});

test("live: with no data yet, the socket opens and waits", async () => {
  const { state, call } = setup();
  assert.equal((await call("GET", { url: LIVE_URL, headers: upgrade() })).status, 101);
  assert.deepEqual(state.sockets[0].sent, []);
});

test("live: every accepted PUT reaches every socket, byte for byte the GET body", async () => {
  const { state, call, put } = setup();
  await call("GET", { url: LIVE_URL, headers: upgrade() });
  await call("GET", { url: LIVE_URL, headers: upgrade("https://tcash.one") });
  const newer = fixture();
  newer.tip.height += 1;
  newer.tip.seen = newer.tip.time + 3;
  assert.equal((await put(JSON.stringify(newer, null, 2))).status, 204);
  const getBody = await (await call("GET")).text();
  for (const socket of state.sockets) assert.equal(socket.sent.at(-1), getBody);
});

test("live: a rejected PUT is not broadcast", async () => {
  const { state, call, put } = setup();
  await call("GET", { url: LIVE_URL, headers: upgrade() });
  const bad = fixture();
  bad.extra = 1;
  assert.equal((await put(bad)).status, 400);
  assert.equal((await put(fixture(), { authorization: "Bearer wrong" })).status, 401);
  assert.deepEqual(state.sockets[0].sent, []);
});

test("live: keepalive ping is answered by the runtime auto-response", async () => {
  const { state } = setup();
  assert.equal(state.autoResponse.request, "ping");
  assert.equal(state.autoResponse.response, "pong");
});

test("live: any message that reaches the object closes that socket", async () => {
  const { state, object, call } = setup();
  await call("GET", { url: LIVE_URL, headers: upgrade() });
  await object.webSocketMessage(state.sockets[0], "x".repeat(17));
  assert.equal(state.sockets[0].closed.code, 1008);
  assert.equal(state.getWebSockets().length, 0);
});

test(`live: connections beyond ${MAX_SOCKETS} get 503`, async () => {
  const { state, call } = setup();
  state.sockets = Array.from({ length: MAX_SOCKETS }, () => new FakeSocket());
  const response = await call("GET", { url: LIVE_URL, headers: upgrade() });
  assert.equal(response.status, 503);
  assert.equal(state.sockets.length, MAX_SOCKETS);
});

test("live: closed sockets don't break a broadcast", async () => {
  const { state, call, put } = setup();
  await call("GET", { url: LIVE_URL, headers: upgrade() });
  await call("GET", { url: LIVE_URL, headers: upgrade() });
  state.sockets[0].close(1000, "gone");
  assert.equal((await put(fixture())).status, 204);
  assert.equal(state.sockets[1].sent.length, 1);
});

test("live: other methods are 405, and stats.json is unchanged", async () => {
  const { call, put } = setup();
  assert.equal((await call("POST", { url: LIVE_URL, headers: upgrade() })).status, 405);
  await put(fixture());
  const response = await call("GET");
  assert.equal(response.status, 200);
  assert.equal(response.headers.get("cache-control"), "public, max-age=10");
});

test("schema: tip.seen is optional and must be a plausible Unix time", () => {
  const stats = fixture();
  stats.tip.seen = stats.tip.time + 5;
  assert.equal(validateStats(stats, "testnet"), null);
  stats.tip.seen = "soon";
  assert.match(validateStats(stats, "testnet"), /^tip.seen/);
  stats.tip.seen = 4_000_000_000;
  assert.match(validateStats(stats, "testnet"), /^tip.seen/);
});
