// Strict schema for stats.json (infra/stats/README.md), enforced on every PUT (audit FA-09).
// A leaked push token can then only publish a well-formed stats file: no extra keys, no free text, no
// out-of-range numbers.

const HEX64 = /^[0-9a-f]{64}$/;
const AMOUNT = /^(0|[1-9][0-9]{0,7})\.[0-9]{8}$/; // 8-decimal TCASH string, < 10^8 coins
const UPDATED = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z$/;
const MAX_BASE_UNITS = 21_000_000n * 100_000_000n;
const MAX_HEIGHT = 2 ** 31 - 1;
const MIN_TIME = 1_735_689_600; // 2025-01-01T00:00:00Z
const MAX_FUTURE_S = 3 * 3600; // allows block timestamps a little ahead of the clock
const MAX_HISTORY = 300; // 24 h at one point per 5 min is 288
const MAX_NUMBER = 1e20;

class Invalid extends Error {}

function fail(path, why) {
  throw new Invalid(`${path}: ${why}`);
}

function object(value, path, keys, optional = []) {
  if (value === null || typeof value !== "object" || Array.isArray(value)) fail(path, "must be an object");
  const actual = Object.keys(value);
  const missing = keys.filter((key) => !actual.includes(key));
  const unknown = actual.filter((key) => !keys.includes(key) && !optional.includes(key));
  if (missing.length || unknown.length) {
    const allowed = [...keys, ...optional.map((key) => `${key} (optional)`)].join(", ");
    fail(path, `keys must be exactly ${allowed}`);
  }
  return value;
}

function integer(value, path, min, max) {
  if (!Number.isSafeInteger(value) || value < min || value > max) fail(path, `must be an integer in [${min}, ${max}]`);
  return value;
}

function number(value, path, min, max) {
  if (typeof value !== "number" || !Number.isFinite(value) || value < min || value > max) {
    fail(path, `must be a number in [${min}, ${max}]`);
  }
  return value;
}

function amount(value, path) {
  if (typeof value !== "string" || !AMOUNT.test(value)) fail(path, "must be an 8-decimal TCASH string");
  if (BigInt(value.replace(".", "")) > MAX_BASE_UNITS) fail(path, "exceeds 21,000,000 TCASH");
  return value;
}

function hex64(value, path) {
  if (typeof value !== "string" || !HEX64.test(value)) fail(path, "must be 64 lowercase hex characters");
  return value;
}

function history(value, path, now) {
  if (!Array.isArray(value) || value.length > MAX_HISTORY) fail(path, `must be an array of at most ${MAX_HISTORY} points`);
  let previous = 0;
  value.forEach((point, i) => {
    if (!Array.isArray(point) || point.length !== 2) fail(`${path}[${i}]`, "must be [unix_time, value]");
    const time = integer(point[0], `${path}[${i}][0]`, MIN_TIME, now + MAX_FUTURE_S);
    if (time < previous) fail(`${path}[${i}][0]`, "times must not decrease");
    previous = time;
    number(point[1], `${path}[${i}][1]`, 0, MAX_NUMBER);
  });
}

/** Returns null if `stats` is a valid stats file for `network`, otherwise a short reason. */
export function validateStats(stats, network, now = Math.floor(Date.now() / 1000)) {
  try {
    object(stats, "$", [
      "network", "updated", "tip", "genesis", "supply", "pools", "reward",
      "halving", "params", "difficulty", "hashrate_sols", "history",
    ]);
    if (stats.network !== network) fail("network", `must be "${network}"`);

    if (typeof stats.updated !== "string" || !UPDATED.test(stats.updated)) fail("updated", "must be YYYY-MM-DDTHH:MM:SSZ");
    const updated = Date.parse(stats.updated) / 1000;
    if (!Number.isFinite(updated) || updated < MIN_TIME || updated > now + 300) fail("updated", "out of range");

    // tip.seen (optional): when the collector first saw this tip hash, in Unix seconds.
    object(stats.tip, "tip", ["height", "hash", "time"], ["seen"]);
    const height = integer(stats.tip.height, "tip.height", 0, MAX_HEIGHT);
    hex64(stats.tip.hash, "tip.hash");
    integer(stats.tip.time, "tip.time", MIN_TIME, now + MAX_FUTURE_S);
    if ("seen" in stats.tip) integer(stats.tip.seen, "tip.seen", MIN_TIME, now + 300);

    object(stats.genesis, "genesis", ["hash", "coins_created"]);
    hex64(stats.genesis.hash, "genesis.hash");
    if (stats.genesis.coins_created !== 0) fail("genesis.coins_created", "must be 0");

    object(stats.supply, "supply", ["circulating", "max"]);
    amount(stats.supply.circulating, "supply.circulating");
    if (stats.supply.max !== "21000000") fail("supply.max", 'must be "21000000"');

    // pools.orchard is accepted, optionally, only while collectors that still send it are replaced (PLAN P53): the
    // file's shielded pool is pools.ironwood.
    object(stats.pools, "pools", ["transparent", "ironwood", "nsm"], ["orchard"]);
    for (const pool of ["transparent", "ironwood", "nsm"]) amount(stats.pools[pool], `pools.${pool}`);
    if ("orchard" in stats.pools) amount(stats.pools.orchard, "pools.orchard");

    object(stats.reward, "reward", ["current"]);
    amount(stats.reward.current, "reward.current");

    object(stats.halving, "halving", ["next_height"]);
    integer(stats.halving.next_height, "halving.next_height", height + 1, MAX_HEIGHT);

    object(stats.params, "params", ["target_spacing_s"]);
    if (stats.params.target_spacing_s !== 25) fail("params.target_spacing_s", "must be 25");

    number(stats.difficulty, "difficulty", 0, MAX_NUMBER);
    number(stats.hashrate_sols, "hashrate_sols", 0, MAX_NUMBER);

    object(stats.history, "history", ["hashrate", "difficulty"]);
    history(stats.history.hashrate, "history.hashrate", now);
    history(stats.history.difficulty, "history.difficulty", now);
    return null;
  } catch (error) {
    if (error instanceof Invalid) return error.message;
    throw error;
  }
}
