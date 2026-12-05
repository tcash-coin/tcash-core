"""The faucet's state: the request queue and the rate limits (infra/faucet/README.md, "Limits").

One SQLite file. Each accepted request is a row; the limits are counts over those rows, so a request
is admitted and recorded in one transaction under one lock: 100 parallel requests can't pass a limit
together or promise more coins than the daily cap.

Limits (all over a sliding window, default 24 hours):
- per address: `per_address` requests;
- per IP network: `per_ip` requests from the same IPv4 /24 or IPv6 /64;
- global: at most `daily_cap_zat` zatoshis promised in total.

A request that finally fails (the wallet never sent it) stops counting, so the person can ask again.
A request whose send may or may not have happened (status `unknown`, "in doubt": the wallet's answer
to `z_sendmany` was lost) keeps counting until the payer reconciles it (audit FC-10). Independently
of the rows, every hand-over to the wallet is recorded in `handed`, and the zatoshis handed over in
a window are capped at the daily cap too, so no bug in the row bookkeeping can pay out more.

Privacy: the IP address is never stored. The row keeps only an HMAC of its /24 or /64 network under a
secret key that never leaves the host (`ip_key`), enough to count requests per network.
"""

import hashlib
import hmac
import ipaddress
import sqlite3
import secrets
import threading
import time

SCHEMA = """
CREATE TABLE IF NOT EXISTS requests (
    id          INTEGER PRIMARY KEY,
    created     REAL    NOT NULL,
    address     TEXT    NOT NULL,
    kind        TEXT    NOT NULL,
    ip_key      TEXT    NOT NULL,
    amount_zat  INTEGER NOT NULL,
    status      TEXT    NOT NULL,  -- queued, sending, unknown (in doubt), sent, confirmed, failed
    attempts    INTEGER NOT NULL DEFAULT 0,
    opid        TEXT,
    txid        TEXT,
    error       TEXT,
    updated     REAL    NOT NULL,
    token       TEXT    NOT NULL UNIQUE  -- the requester's handle for status queries
);
CREATE INDEX IF NOT EXISTS requests_address ON requests (address, created);
CREATE INDEX IF NOT EXISTS requests_ip ON requests (ip_key, created);
CREATE INDEX IF NOT EXISTS requests_status ON requests (status, id);
CREATE INDEX IF NOT EXISTS requests_txid ON requests (txid);
-- Zatoshis handed to the wallet per batch (released when the batch provably paid nothing).
CREATE TABLE IF NOT EXISTS handed (at REAL NOT NULL, zat INTEGER NOT NULL, batch TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS handed_at ON handed (at);
"""

# Columns added after the first release (added to an existing file on open).
ADDED_COLUMNS = (
    ("batch", "TEXT"),  # which take_batch/take moved the row to "sending"
    ("doubt_height", "INTEGER"),  # the wallet's synced height when the row went in doubt
    ("net48_key", "TEXT"),  # an IPv6 client's /48, keyed like ip_key (NULL for IPv4)
)

# Statuses that still count against the limits and the daily cap.
COUNTING = ("queued", "sending", "unknown", "sent", "confirmed")
OUTSTANDING = ("queued", "sending")


def ip_network(ip):
    """The network a client is limited by: its IPv4 /24 or IPv6 /64 (an IPv4-mapped IPv6 address
    counts as IPv4). Returns a string such as "192.0.2.0/24"; raises ValueError on garbage."""
    addr = ipaddress.ip_address(ip.strip().split("%", 1)[0])
    if isinstance(addr, ipaddress.IPv6Address) and addr.ipv4_mapped is not None:
        addr = addr.ipv4_mapped
    prefix = 24 if addr.version == 4 else 64
    return str(ipaddress.ip_network(f"{addr}/{prefix}", strict=False))


def ip_key(secret, ip):
    """The value stored for a client: an HMAC-SHA256 of its /24 or /64 network."""
    return hmac.new(secret, ip_network(ip).encode(), hashlib.sha256).hexdigest()[:32]


def net48_key(secret, ip):
    """For an IPv6 client, an HMAC-SHA256 of its /48 (a common allocation to one site, with
    65,536 /64s, audit FC-28 e); None for IPv4."""
    network = ip_network(ip)
    if ":" not in network:
        return None
    wide = str(ipaddress.ip_network(network).supernet(new_prefix=48))
    return hmac.new(secret, wide.encode(), hashlib.sha256).hexdigest()[:32]


class Refused(Exception):
    """A request the limits refuse. `code` is stable (JSON API); `retry_after` is in seconds or None."""

    def __init__(self, code, message, retry_after=None):
        super().__init__(message)
        self.code = code
        self.retry_after = retry_after


class Limits:
    def __init__(self, window_s, per_address, per_ip, daily_cap_zat, max_queue, per_net48=None):
        self.window_s = window_s
        self.per_address = per_address
        self.per_ip = per_ip
        self.daily_cap_zat = daily_cap_zat
        self.max_queue = max_queue
        # Requests per IPv6 /48 (default: four times the per-network limit).
        self.per_net48 = per_net48 if per_net48 is not None else 4 * per_ip


class Store:
    def __init__(self, path, limits, clock=time.time):
        self.limits = limits
        self.clock = clock
        self.lock = threading.Lock()
        self.db = sqlite3.connect(path, check_same_thread=False, isolation_level=None, timeout=30)
        self.db.row_factory = sqlite3.Row
        with self.lock:
            self.db.execute("PRAGMA journal_mode=WAL")
            self.db.executescript(SCHEMA)
            columns = {r[1] for r in self.db.execute("PRAGMA table_info(requests)")}
            for name, decl in ADDED_COLUMNS:
                if name not in columns:
                    self.db.execute(f"ALTER TABLE requests ADD COLUMN {name} {decl}")
            self.db.execute("CREATE INDEX IF NOT EXISTS requests_net48 ON requests (net48_key, created)")
            # A crash while sending leaves rows in "sending" with no operation id. The process may
            # have died after z_sendmany returned and before the operation id was stored (audit
            # FC-28 a), so they are in doubt, not queued: the payer reconciles them with the wallet.
            self.db.execute(
                "UPDATE requests SET status = 'unknown', error = 'interrupted while sending', updated = ?"
                " WHERE status = 'sending' AND opid IS NULL",
                (self.clock(),),
            )

    # --- admission -------------------------------------------------------------------------------

    def _retry_after(self, where, args, now):
        row = self.db.execute(
            f"SELECT MIN(created) FROM requests WHERE {where} AND created > ? AND status IN {COUNTING}",
            (*args, now - self.limits.window_s),
        ).fetchone()
        return max(1, int(row[0] + self.limits.window_s - now)) if row[0] is not None else None

    def _check(self, address, ip_key_value, amount_zat, available_zat, net48, now):
        """Raises `Refused` if a limit refuses the request (call under the lock)."""
        lim = self.limits
        since = now - lim.window_s
        n = self.db.execute(
            f"SELECT COUNT(*) FROM requests WHERE address = ? AND created > ? AND status IN {COUNTING}",
            (address, since),
        ).fetchone()[0]
        if n >= lim.per_address:
            raise Refused(
                "address_limited",
                "This address has already received coins recently.",
                self._retry_after("address = ?", (address,), now),
            )
        if net48 is not None:
            n = self.db.execute(
                f"SELECT COUNT(*) FROM requests WHERE net48_key = ? AND created > ? AND status IN {COUNTING}",
                (net48, since),
            ).fetchone()[0]
            if n >= lim.per_net48:
                raise Refused(
                    "ip_limited",
                    "Your network has already received coins recently.",
                    self._retry_after("net48_key = ?", (net48,), now),
                )
        n = self.db.execute(
            f"SELECT COUNT(*) FROM requests WHERE ip_key = ? AND created > ? AND status IN {COUNTING}",
            (ip_key_value, since),
        ).fetchone()[0]
        if n >= lim.per_ip:
            raise Refused(
                "ip_limited",
                "Your network has already received coins recently.",
                self._retry_after("ip_key = ?", (ip_key_value,), now),
            )
        promised = self.db.execute(
            f"SELECT COALESCE(SUM(amount_zat), 0) FROM requests WHERE created > ? AND status IN {COUNTING}",
            (since,),
        ).fetchone()[0]
        if promised + amount_zat > lim.daily_cap_zat:
            raise Refused(
                "daily_cap", "The faucet has paid out its daily limit. Please try again later.",
                self._retry_after("1 = ?", (1,), now),
            )
        queued, outstanding = self.db.execute(
            f"SELECT COUNT(*), COALESCE(SUM(amount_zat), 0) FROM requests WHERE status IN {OUTSTANDING}"
        ).fetchone()
        if queued >= lim.max_queue:
            raise Refused("busy", "The faucet is busy. Please try again in a few minutes.", 60)
        if available_zat is not None and outstanding + amount_zat > available_zat:
            raise Refused("empty", "The faucet is out of coins for now. Please try again later.", 600)

    def precheck(self, address, ip_key_value, amount_zat, available_zat=None, net48=None):
        """Raises `Refused` if the request would be refused now, without recording anything: run
        before the (slow) captcha check, so refused clients cost nothing (audit FC-28 f)."""
        with self.lock:
            self._check(address, ip_key_value, amount_zat, available_zat, net48, self.clock())

    def admit(self, address, kind, ip_key_value, amount_zat, available_zat=None, net48=None):
        """Records a request if every limit allows it, and returns its id; raises `Refused`.

        `available_zat` is the wallet's spendable balance, if known: a request is refused when the
        queue already promises it all. `net48` is the IPv6 client's `net48_key`, if any."""
        with self.lock:
            now = self.clock()
            self.db.execute("BEGIN IMMEDIATE")
            try:
                self._check(address, ip_key_value, amount_zat, available_zat, net48, now)
                cur = self.db.execute(
                    "INSERT INTO requests (created, address, kind, ip_key, net48_key, amount_zat, status, updated, token)"
                    " VALUES (?, ?, ?, ?, ?, ?, 'queued', ?, ?)",
                    (now, address, kind, ip_key_value, net48, amount_zat, now, secrets.token_urlsafe(16)),
                )
                self.db.execute("COMMIT")
                return cur.lastrowid
            except BaseException:
                self.db.execute("ROLLBACK")
                raise

    # --- the payout worker -----------------------------------------------------------------------

    def _rows(self, sql, args=()):
        return [dict(r) for r in self.db.execute(sql, args).fetchall()]

    def take_batch(self, max_n):
        """Moves up to `max_n` queued requests (oldest first) to "sending" and returns them."""
        with self.lock:
            rows = self._rows("SELECT * FROM requests WHERE status = 'queued' ORDER BY id LIMIT ?", (max_n,))
            now = self.clock()
            batch = secrets.token_hex(8)
            for r in rows:
                self.db.execute(
                    "UPDATE requests SET status = 'sending', attempts = attempts + 1, batch = ?, updated = ?"
                    " WHERE id = ?",
                    (batch, now, r["id"]),
                )
                r["batch"] = batch
            return rows

    def take(self, ids):
        """Moves the given queued requests to "sending" and returns them."""
        with self.lock:
            now = self.clock()
            batch = secrets.token_hex(8)
            rows = []
            for i in ids:
                cur = self.db.execute(
                    "UPDATE requests SET status = 'sending', attempts = attempts + 1, batch = ?, updated = ?"
                    " WHERE id = ? AND status = 'queued'",
                    (batch, now, i),
                )
                if cur.rowcount:
                    rows += self._rows("SELECT * FROM requests WHERE id = ?", (i,))
            return rows

    def set_operation(self, ids, opid):
        with self.lock:
            now = self.clock()
            for i in ids:
                self.db.execute("UPDATE requests SET opid = ?, updated = ? WHERE id = ?", (opid, now, i))

    def mark_sent(self, ids, txid):
        with self.lock:
            now = self.clock()
            for i in ids:
                self.db.execute(
                    "UPDATE requests SET status = 'sent', txid = ?, error = NULL, updated = ? WHERE id = ?",
                    (txid, now, i),
                )

    def mark_confirmed(self, txid):
        with self.lock:
            self.db.execute(
                "UPDATE requests SET status = 'confirmed', updated = ? WHERE txid = ? AND status = 'sent'",
                (self.clock(), txid),
            )

    def retry_or_fail(self, ids, error, max_attempts):
        """Puts requests back in the queue, or marks them failed after `max_attempts` sends."""
        with self.lock:
            now = self.clock()
            for i in ids:
                self.db.execute(
                    "UPDATE requests SET status = CASE WHEN attempts >= ? THEN 'failed' ELSE 'queued' END,"
                    " opid = NULL, txid = NULL, error = ?, updated = ? WHERE id = ?",
                    (max_attempts, error[:500], now, i),
                )

    def requeue(self, ids, error):
        """Puts requests back in the queue without using up an attempt (the send never happened,
        or its transaction can never be mined)."""
        with self.lock:
            now = self.clock()
            for i in ids:
                self.db.execute(
                    "UPDATE requests SET status = 'queued', attempts = MAX(attempts - 1, 0), opid = NULL,"
                    " txid = NULL, error = ?, updated = ? WHERE id = ?",
                    (error[:500], now, i),
                )

    def fail(self, ids, error):
        """Marks requests failed for good; they stop counting against the limits."""
        with self.lock:
            now = self.clock()
            for i in ids:
                self.db.execute(
                    "UPDATE requests SET status = 'failed', error = ?, updated = ? WHERE id = ?",
                    (error[:500], now, i),
                )

    def mark_in_doubt(self, ids, error, height):
        """The wallet may or may not have sent these requests (its answer was lost). They keep
        counting against the limits and are never sent again automatically: the payer reconciles
        them with the wallet (audit FC-10)."""
        with self.lock:
            now = self.clock()
            for i in ids:
                self.db.execute(
                    "UPDATE requests SET status = 'unknown', error = ?, doubt_height = ?, updated = ?"
                    " WHERE id = ?",
                    (error[:500], height, now, i),
                )

    def in_doubt(self):
        """Requests in doubt, grouped by the batch they were sent in: [[row, ...], ...]."""
        with self.lock:
            groups = {}
            for r in self._rows("SELECT * FROM requests WHERE status = 'unknown' ORDER BY id"):
                groups.setdefault(r["batch"] or f"row-{r['id']}", []).append(r)
            return list(groups.values())

    def adopt_operation(self, ids, opid):
        """In-doubt requests whose wallet operation was found: back to "sending" with that id."""
        with self.lock:
            now = self.clock()
            for i in ids:
                self.db.execute(
                    "UPDATE requests SET status = 'sending', opid = ?, updated = ? WHERE id = ? AND status = 'unknown'",
                    (opid, now, i),
                )

    def known_txids(self):
        with self.lock:
            return {r[0] for r in self.db.execute("SELECT DISTINCT txid FROM requests WHERE txid IS NOT NULL")}

    def known_opids(self):
        with self.lock:
            return {r[0] for r in self.db.execute("SELECT DISTINCT opid FROM requests WHERE opid IS NOT NULL")}

    def hand_over(self, zat, batch):
        """Records zatoshis about to be handed to the wallet for `batch`, if the window's
        hand-overs stay within the daily cap; returns False (recording nothing) otherwise."""
        with self.lock:
            now = self.clock()
            handed = self.db.execute(
                "SELECT COALESCE(SUM(zat), 0) FROM handed WHERE at > ?", (now - self.limits.window_s,)
            ).fetchone()[0]
            if handed + zat > self.limits.daily_cap_zat:
                return False
            self.db.execute("INSERT INTO handed (at, zat, batch) VALUES (?, ?, ?)", (now, zat, batch))
            return True

    def release(self, batch):
        """Forgets `batch`'s hand-over: the wallet provably paid nothing for it."""
        with self.lock:
            self.db.execute("DELETE FROM handed WHERE batch = ?", (batch,))

    def sending_with_operation(self):
        """Requests handed to the wallet whose operation result is not known yet (after a restart)."""
        with self.lock:
            return self._rows("SELECT * FROM requests WHERE status = 'sending' AND opid IS NOT NULL ORDER BY id")

    def unconfirmed_txids(self):
        """{txid: [request ids]} of sent, not yet confirmed payouts."""
        with self.lock:
            out = {}
            for r in self._rows("SELECT id, txid FROM requests WHERE status = 'sent' ORDER BY id"):
                out.setdefault(r["txid"], []).append(r["id"])
            return out

    # --- reporting -------------------------------------------------------------------------------

    def get(self, request_id):
        with self.lock:
            rows = self._rows("SELECT * FROM requests WHERE id = ?", (request_id,))
            return rows[0] if rows else None

    def get_by_token(self, token):
        with self.lock:
            rows = self._rows("SELECT * FROM requests WHERE token = ?", (token,))
            return rows[0] if rows else None

    def stats(self):
        with self.lock:
            now = self.clock()
            since = now - self.limits.window_s
            promised = self.db.execute(
                f"SELECT COALESCE(SUM(amount_zat), 0) FROM requests WHERE created > ? AND status IN {COUNTING}",
                (since,),
            ).fetchone()[0]
            counts = dict(self.db.execute("SELECT status, COUNT(*) FROM requests GROUP BY status").fetchall())
            outstanding = self.db.execute(
                f"SELECT COALESCE(SUM(amount_zat), 0) FROM requests WHERE status IN {OUTSTANDING}"
            ).fetchone()[0]
            return {"window_paid_zat": promised, "outstanding_zat": outstanding, "counts": counts}

    def purge(self, older_than_s):
        """Deletes finished rows older than `older_than_s` (and never rows that still count)."""
        with self.lock:
            cutoff = self.clock() - max(older_than_s, self.limits.window_s)
            self.db.execute(
                "DELETE FROM requests WHERE created < ? AND status IN ('confirmed', 'failed')", (cutoff,)
            )
            self.db.execute("DELETE FROM handed WHERE at < ?", (cutoff,))
