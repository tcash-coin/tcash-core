#!/usr/bin/env python3
"""TCASH network stats collector for the website (infra/stats/README.md).

Runs on a TCASH node VM and reads that node's JSON-RPC on 127.0.0.1 (cookie auth). It checks the tip every
TIP_POLL seconds and pushes at once when it changes, otherwise every INTERVAL seconds; writes the
aggregate-only stats.json (schema: infra/stats/worker/src/validate.js) atomically, keeps a 24-hour
history of hashrate and difficulty, and pushes the file to the tcash-stats Cloudflare Worker, which
serves it at https://tcash.one/api/<network>/stats.json.

Standard library only. Configuration comes from environment variables (see README.md).
"""

import base64
import json
import logging
import os
import signal
import sys
import tempfile
import time
import urllib.error
import urllib.request
from datetime import datetime, timezone

ZAT_PER_COIN = 100_000_000
MAX_SUPPLY = "21000000"
TARGET_SPACING_S = 25
# PLAN P9: first halving at 5,039,995, then every 5,040,000 blocks (Zebra's unmodified halving formula).
FIRST_HALVING_HEIGHT = 5_039_995
HALVING_INTERVAL = 5_040_000

log = logging.getLogger("tcash-stats")


def env(name, default=None, required=False):
    value = os.environ.get(name, default)
    if required and not value:
        sys.exit(f"tcash-stats: {name} must be set")
    return value


def read_secret(path):
    with open(path, encoding="utf-8") as f:
        return f.read().strip()


def coins(zat):
    """Format an integer amount of base units as a TCSH decimal string with 8 places (ticker TCSH, PLAN P29)."""
    if not isinstance(zat, int) or zat < 0:
        raise ValueError(f"unexpected amount {zat!r}")
    return f"{zat // ZAT_PER_COIN}.{zat % ZAT_PER_COIN:08d}"


def coins_from_float(value):
    """RPC fields without a zat twin (getblocksubsidy) are floats with at most 8 decimals."""
    return coins(int(round(value * ZAT_PER_COIN)))


def next_halving(height):
    if height < FIRST_HALVING_HEIGHT:
        return FIRST_HALVING_HEIGHT
    return FIRST_HALVING_HEIGHT + ((height - FIRST_HALVING_HEIGHT) // HALVING_INTERVAL + 1) * HALVING_INTERVAL


class Rpc:
    """JSON-RPC client for a zebrad on the same host, authenticated with its cookie file.

    zebrad writes a new cookie (`__cookie__:<password>`) every time it starts, so the file is read
    for every round. No static credential exists anywhere (audit FA-08).
    """

    def __init__(self, url, cookie_file, timeout=10):
        self.url = url
        self.cookie_file = cookie_file
        self.timeout = timeout
        self.headers = {}

    def refresh(self):
        token = base64.b64encode(read_secret(self.cookie_file).encode()).decode()
        self.headers = {"content-type": "application/json", "authorization": f"Basic {token}"}

    def __call__(self, method, params=None):
        body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params or []}).encode()
        request = urllib.request.Request(self.url, data=body, headers=self.headers, method="POST")
        with urllib.request.urlopen(request, timeout=self.timeout) as response:
            reply = json.load(response)
        if reply.get("error"):
            raise RuntimeError(f"{method}: {reply['error']}")
        return reply["result"]


class History:
    """One sample per STEP seconds, kept for WINDOW seconds, persisted across restarts."""

    def __init__(self, path, step, window):
        self.path, self.step, self.window = path, step, window
        self.data = {"hashrate": [], "difficulty": []}
        try:
            with open(path, encoding="utf-8") as f:
                loaded = json.load(f)
            self.data = {k: [list(p) for p in loaded.get(k, [])] for k in self.data}
        except FileNotFoundError:
            pass
        except (OSError, ValueError) as error:
            log.warning("ignoring unreadable history %s: %s", path, error)

    def add(self, now, hashrate, difficulty):
        last = self.data["hashrate"][-1][0] if self.data["hashrate"] else 0
        if now - last >= self.step:
            self.data["hashrate"].append([now, hashrate])
            self.data["difficulty"].append([now, round(difficulty, 6)])
        cutoff = now - self.window
        for key in self.data:
            self.data[key] = [p for p in self.data[key] if p[0] >= cutoff]
        write_atomically(self.path, json.dumps(self.data, separators=(",", ":")))


def write_atomically(path, text):
    directory = os.path.dirname(path) or "."
    fd, tmp = tempfile.mkstemp(dir=directory, prefix=".tmp-")
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as f:
            f.write(text)
            f.flush()
            os.fsync(f.fileno())
        os.chmod(tmp, 0o644)
        os.replace(tmp, path)
    except BaseException:
        try:
            os.unlink(tmp)
        except FileNotFoundError:
            pass
        raise


def collect(rpc, network, genesis_hash, history, best, seen):
    """Builds stats.json for the tip `best`. `seen` is when this collector first saw that tip, or None."""
    info = rpc("getblockchaininfo")
    rpc("getblockcount")  # listed in the task; the tip is taken from the best block itself
    tip = rpc("getblock", [best, 1])
    solps = rpc("getnetworksolps")
    subsidy = rpc("getblocksubsidy", [tip["height"]])

    pools = {pool["id"]: pool["chainValueZat"] for pool in info["valuePools"]}
    now = int(time.time())
    difficulty = float(info["difficulty"])
    hashrate = int(solps)
    history.add(now, hashrate, difficulty)

    return {
        "network": network,
        "updated": datetime.fromtimestamp(now, timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "tip": {"height": tip["height"], "hash": tip["hash"], "time": tip["time"]}
        | ({"seen": seen} if seen is not None else {}),
        "genesis": {"hash": genesis_hash, "coins_created": 0},
        "supply": {"circulating": coins(info["chainSupply"]["chainValueZat"]), "max": MAX_SUPPLY},
        "pools": {
            "transparent": coins(pools.get("transparent", 0)),
            "ironwood": coins(pools.get("ironwood", 0)),
            "nsm": coins(info["nsmValueBalance"]["chainValueZat"]),
        },
        "reward": {"current": coins_from_float(subsidy["miner"])},
        "halving": {"next_height": next_halving(tip["height"])},
        "params": {"target_spacing_s": TARGET_SPACING_S},
        "difficulty": round(difficulty, 6),
        "hashrate_sols": hashrate,
        "history": history.data,
    }


def push(url, token, body, timeout=10):
    request = urllib.request.Request(
        url,
        data=body.encode(),
        method="PUT",
        headers={
            "content-type": "application/json",
            "authorization": f"Bearer {token}",
            "user-agent": "tcash-stats-collector/1",
        },
    )
    with urllib.request.urlopen(request, timeout=timeout) as response:
        return response.status


def main():
    logging.basicConfig(level=logging.INFO, format="%(levelname)s %(message)s")
    network = env("TCASH_STATS_NETWORK", "testnet")
    rpc = Rpc(
        env("TCASH_STATS_RPC_URL", "http://127.0.0.1:18532"),
        env("TCASH_STATS_RPC_COOKIE_FILE", "/var/lib/zebrad/.cookie"),
    )
    state_dir = env("TCASH_STATS_STATE_DIR", "/var/lib/tcash-stats")
    out_path = os.path.join(state_dir, "stats.json")
    interval = float(env("TCASH_STATS_INTERVAL_S", "15"))
    # A new block is pushed within one tip poll; otherwise the file is refreshed every `interval`.
    tip_poll = float(env("TCASH_STATS_TIP_POLL_S", "2"))
    history = History(
        os.path.join(state_dir, "history.json"),
        int(env("TCASH_STATS_HISTORY_STEP_S", "300")),
        int(env("TCASH_STATS_HISTORY_WINDOW_S", "86400")),
    )
    push_url = env("TCASH_STATS_PUSH_URL")
    push_token = read_secret(env("TCASH_STATS_PUSH_TOKEN_FILE")) if push_url else None
    once = "--once" in sys.argv[1:]

    stop = []
    signal.signal(signal.SIGTERM, lambda *_: stop.append(True))
    genesis_hash = None
    observed_tip = None  # the tip at the previous poll
    seen = {}  # tip hash -> Unix time this process first saw it (only tips that changed while it ran)
    pushed_tip = None
    last_push = None
    failures = 0
    while not stop:
        started = time.monotonic()
        try:
            rpc.refresh()
            if genesis_hash is None:
                genesis_hash = rpc("getblockhash", [0])
            best = rpc("getbestblockhash")
            if best != observed_tip:
                # After a restart the first tip's arrival time is unknown, so it gets no `seen`.
                seen = {best: int(time.time())} if observed_tip is not None else {}
                observed_tip = best
            due = last_push is None or time.monotonic() - last_push >= interval
            if best != pushed_tip or due or once:
                stats = collect(rpc, network, genesis_hash, history, best, seen.get(best))
                body = json.dumps(stats, separators=(",", ":"))
                write_atomically(out_path, body)
                if push_url:
                    push(push_url, push_token, body)
                pushed_tip, last_push = best, time.monotonic()
                if failures:
                    log.info("recovered after %d failed rounds", failures)
                failures = 0
        except (OSError, urllib.error.URLError, RuntimeError, KeyError, ValueError) as error:
            failures += 1
            # Log the first failure and then every 20th, so an outage doesn't flood the journal.
            if failures == 1 or failures % 20 == 0:
                log.warning("round failed (%d in a row): %s", failures, error)
        if once:
            return 0 if failures == 0 else 1
        time.sleep(max(0.0, tip_poll - (time.monotonic() - started)))
    return 0


if __name__ == "__main__":
    sys.exit(main())
