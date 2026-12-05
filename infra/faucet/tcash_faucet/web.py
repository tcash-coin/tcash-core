"""The faucet's web page and JSON API (infra/faucet/README.md, "API").

    GET  /                    the page
    GET  /api/status          network, amount, balance, limits, today's payouts
    POST /api/request         {"address": "...", "captcha": "..."} -> 202 {"token": ..., ...}
    GET  /api/request/<token> the request's status, and its txid once sent
    GET  /healthz             200 "ok", or 503 with the reason (wallet down, balance low)

Run it behind a TLS-terminating reverse proxy, and list that proxy in FAUCET_TRUSTED_PROXIES so the
client's address is taken from X-Forwarded-For; otherwise the TCP peer address is used.
"""

import html
import ipaddress
import json
import logging
import os
import re
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

from . import TICKER, ZAT_PER_TCSH, format_tcsh
from .address import NETWORKS, AddressError, parse
from .store import Refused, ip_key, net48_key

log = logging.getLogger("tcash-faucet.web")

MAX_BODY = 8192
# Seconds a connection may sit idle or take to send its request (audit FC-28 f).
SOCKET_TIMEOUT = 20
# Requests handled at once; more wait in the listen backlog (audit FC-28 f).
MAX_THREADS = 64
TOKEN_RE = re.compile(r"^/api/request/([A-Za-z0-9_-]{10,64})$")
PAGE = os.path.join(os.path.dirname(__file__), "static", "index.html")


def display_tcsh(zat):
    """"10.00000000" -> "10", "0.50000000" -> "0.5"."""
    text = format_tcsh(zat)
    return text.rstrip("0").rstrip(".")


class Faucet:
    """Everything a request needs: settings, the store, the payer (for the balance) and the captcha."""

    def __init__(self, config, store, payer, captcha, ip_secret):
        self.config = config
        self.store = store
        self.payer = payer
        self.captcha = captcha
        self.ip_secret = ip_secret
        with open(PAGE, encoding="utf-8") as f:
            self.page_template = f.read()

    # --- client address --------------------------------------------------------------------------

    def _trusted(self, ip):
        """Whether `ip` (text) is a trusted proxy (any spelling: IPv4-mapped IPv6 is IPv4)."""
        try:
            addr = ipaddress.ip_address(ip.strip().split("%", 1)[0])
        except ValueError:
            return False
        if isinstance(addr, ipaddress.IPv6Address) and addr.ipv4_mapped is not None:
            addr = addr.ipv4_mapped
        return any(addr in net for net in self.config.trusted_proxies)

    def client_ip(self, peer, forwarded_for):
        """The client's IP: the TCP peer, or, when the peer is a trusted proxy, the right-most
        X-Forwarded-For entry that isn't a trusted proxy. `forwarded_for` is every X-Forwarded-For
        header line joined with commas (a proxy may add its own line after the client's)."""
        if not self._trusted(peer) or not forwarded_for:
            return peer
        for hop in reversed([h.strip() for h in forwarded_for.split(",")]):
            if hop and not self._trusted(hop):
                try:
                    ipaddress.ip_address(hop.split("%", 1)[0])
                except ValueError:
                    return peer
                return hop
        return peer

    # --- API -------------------------------------------------------------------------------------

    def status(self):
        st = self.store.stats()
        cfg = self.config
        p = self.payer
        return {
            "network": NETWORKS[cfg.network]["name"],
            "ticker": TICKER,
            "amount": format_tcsh(cfg.amount_zat),
            "balance": None if p.balance_zat is None else format_tcsh(p.balance_zat),
            "low_balance": p.low_balance,
            "wallet_ok": p.wallet_ok,
            "synced_height": p.synced_height,
            "window_hours": cfg.window_s / 3600,
            "paid_in_window": format_tcsh(st["window_paid_zat"]),
            "window_cap": format_tcsh(cfg.daily_cap_zat),
            "queued": st["counts"].get("queued", 0) + st["counts"].get("sending", 0)
            + st["counts"].get("unknown", 0),
            "limits": {"per_address": cfg.per_address, "per_ip_network": cfg.per_ip},
            "captcha": cfg.captcha,
            "accepts": ["unified (Ironwood receiver)", "post-quantum (tcpq…)", "transparent (Tm…, T2…)"],
        }

    def request(self, body, client_ip):
        """Returns (HTTP status, JSON reply, extra headers)."""
        address_text = body.get("address")
        if not isinstance(address_text, str):
            return 400, {"error": "no_address", "message": "Enter an address."}, {}
        try:
            addr = parse(address_text, self.config.network)
        except AddressError as e:
            return 400, {"error": e.code, "message": str(e)}, {}
        try:
            key = ip_key(self.ip_secret, client_ip)
            key48 = net48_key(self.ip_secret, client_ip)
        except ValueError:
            return 400, {"error": "client", "message": "Unknown client address."}, {}
        try:
            # The limits first (cheap), then the captcha (a remote call of up to 10 s), then the
            # limits again while recording (audit FC-28 f).
            self.store.precheck(addr.text, key, self.config.amount_zat, self.payer.balance_zat, key48)
            token = body.get("captcha")
            if not self.captcha.verify(token if isinstance(token, str) else "", client_ip):
                return 403, {"error": "captcha", "message": "Please complete the captcha."}, {}
            rid = self.store.admit(addr.text, addr.kind, key, self.config.amount_zat, self.payer.balance_zat, key48)
        except Refused as e:
            status = 503 if e.code in ("empty", "busy") else 429
            headers = {"Retry-After": str(e.retry_after)} if e.retry_after else {}
            return status, {"error": e.code, "message": str(e), "retry_after": e.retry_after}, headers
        row = self.store.get(rid)
        log.info("request %d queued: %s (%s)", rid, addr.kind, addr.text[:16])
        return 202, self.describe(row), {}

    def describe(self, row):
        out = {
            "token": row["token"],
            # A payout in doubt is still being sent, as far as the requester is concerned.
            "status": "sending" if row["status"] == "unknown" else row["status"],
            "kind": row["kind"],
            "amount": format_tcsh(row["amount_zat"]),
            "ticker": TICKER,
        }
        if row["txid"] and row["status"] in ("sent", "confirmed"):
            out["txid"] = row["txid"]
            if self.config.explorer_tx_url:
                out["explorer"] = self.config.explorer_tx_url.replace("{txid}", row["txid"])
        if row["status"] == "failed":
            out["message"] = "The faucet could not send this payout. You may request again."
        return out

    def health(self):
        if not self.payer.wallet_ok:
            return 503, "wallet unavailable"
        if self.payer.in_doubt:
            return 503, "payouts in doubt"
        if self.payer.low_balance:
            return 503, "balance low"
        return 200, "ok"

    # --- page ------------------------------------------------------------------------------------

    def page(self):
        cfg = self.config
        widget = script = ""
        spec = self.captcha.spec
        if self.captcha.enabled and spec:
            widget = f'<div class="{spec["widget_class"]}" data-sitekey="{html.escape(self.captcha.site_key)}"></div>'
            script = f'<script src="{spec["script"]}" async defer></script>'
        values = {
            "NETWORK": html.escape(NETWORKS[cfg.network]["name"]),
            "AMOUNT": display_tcsh(cfg.amount_zat),
            "TICKER": TICKER,
            "UA_PREFIX": NETWORKS[cfg.network]["ua_hrp"] + "1",
            "WINDOW_HOURS": f"{cfg.window_s / 3600:g}",
            "CAPTCHA_WIDGET": widget,
            "CAPTCHA_SCRIPT": script,
            "CAPTCHA_FIELD": spec["token_field"] if (self.captcha.enabled and spec) else "",
        }
        out = self.page_template
        for k, v in values.items():
            out = out.replace("{{" + k + "}}", v)
        return out

    def csp(self):
        origins = " ".join(self.captcha.spec["origins"]) if (self.captcha.enabled and self.captcha.spec) else ""
        return (
            "default-src 'none'; style-src 'self' 'unsafe-inline' " + origins
            + "; script-src 'self' 'unsafe-inline' " + origins
            + "; frame-src " + (origins or "'none'")
            + "; connect-src 'self' " + origins
            + "; img-src 'self' data:; base-uri 'none'; form-action 'self'; frame-ancestors 'none'"
        )


def make_handler(faucet):
    class Handler(BaseHTTPRequestHandler):
        server_version = "tcash-faucet"
        sys_version = ""
        timeout = SOCKET_TIMEOUT

        def log_message(self, fmt, *args):  # no client IPs in the logs
            # Also called for a request that timed out before its first line (no command yet).
            log.debug("%s %s", getattr(self, "command", "-"), getattr(self, "path", "-"))

        def _send(self, status, body, content_type, headers=None):
            data = body.encode() if isinstance(body, str) else body
            self.send_response(status)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(data)))
            self.send_header("Cache-Control", "no-store")
            self.send_header("X-Content-Type-Options", "nosniff")
            self.send_header("Referrer-Policy", "no-referrer")
            for k, v in (headers or {}).items():
                self.send_header(k, v)
            self.end_headers()
            if self.command != "HEAD":
                self.wfile.write(data)

        def _json(self, status, obj, headers=None):
            self._send(status, json.dumps(obj), "application/json", headers)

        def _client_ip(self):
            lines = self.headers.get_all("X-Forwarded-For") or []
            return faucet.client_ip(self.client_address[0], ",".join(lines))

        def _cross_site(self):
            """Whether a browser sent this from another site: `Sec-Fetch-Site`, or an `Origin`
            whose host isn't the one this request was sent to (audit FC-28 d)."""
            if self.headers.get("Sec-Fetch-Site", "").lower() in ("cross-site", "same-site"):
                return True
            origin = self.headers.get("Origin")
            if origin is None:
                return False
            host = (self.headers.get("Host") or "").lower()
            return origin.lower().split("://", 1)[-1].rstrip("/") != host

        def do_GET(self):
            path = self.path.split("?", 1)[0]
            if path == "/":
                self._send(200, faucet.page(), "text/html; charset=utf-8",
                           {"Content-Security-Policy": faucet.csp(), "X-Frame-Options": "DENY"})
            elif path == "/api/status":
                self._json(200, faucet.status())
            elif path == "/healthz":
                status, text = faucet.health()
                self._send(status, text + "\n", "text/plain")
            else:
                m = TOKEN_RE.match(path)
                row = faucet.store.get_by_token(m.group(1)) if m else None
                if row:
                    self._json(200, faucet.describe(row))
                else:
                    self._json(404, {"error": "not_found", "message": "Not found."})

        do_HEAD = do_GET

        def do_POST(self):
            if self.path.split("?", 1)[0] != "/api/request":
                return self._json(404, {"error": "not_found", "message": "Not found."})
            try:
                length = int(self.headers.get("Content-Length", "0"))
            except ValueError:
                length = -1
            if not 0 < length <= MAX_BODY:
                return self._json(413 if length > MAX_BODY else 400, {"error": "body", "message": "Bad request body."})
            raw = self.rfile.read(length)
            # Only JSON, and only from this site: a cross-site "simple" POST (text/plain, no
            # preflight) is refused (audit FC-28 d).
            content_type = (self.headers.get("Content-Type") or "").split(";", 1)[0].strip().lower()
            if content_type != "application/json":
                return self._json(415, {"error": "body", "message": "Send application/json."})
            if self._cross_site():
                return self._json(403, {"error": "origin", "message": "Requests from other sites are refused."})
            try:
                body = json.loads(raw)
            except (ValueError, RecursionError):  # RecursionError: deeply nested JSON (FC-28 g)
                body = None
            if not isinstance(body, dict):
                return self._json(400, {"error": "body", "message": "Send a JSON object."})
            status, reply, headers = faucet.request(body, self._client_ip())
            self._json(status, reply, headers)

    return Handler


def serve(faucet, host, port):
    import socket

    class Server(ThreadingHTTPServer):
        address_family = socket.AF_INET6 if ":" in host else socket.AF_INET
        # socketserver's default backlog of 5 refuses connections in a burst (found by the
        # end-to-end script's 30 parallel requests).
        request_queue_size = 128

        def process_request(self, request, client_address):
            # At most MAX_THREADS handler threads; the accept loop waits for a free one.
            self.slots.acquire()
            try:
                super().process_request(request, client_address)
            except BaseException:
                self.slots.release()
                raise

        def process_request_thread(self, request, client_address):
            try:
                super().process_request_thread(request, client_address)
            finally:
                self.slots.release()

        def handle_error(self, request, client_address):
            # socketserver prints a traceback with the peer address to stderr; the faucet never
            # logs client addresses (README).
            log.exception("request handler failed")

    server = Server((host, port), make_handler(faucet))
    server.slots = threading.BoundedSemaphore(MAX_THREADS)
    server.daemon_threads = True
    log.info("listening on %s:%d (%s, %s %s per request)", host, port, NETWORKS[faucet.config.network]["name"],
             display_tcsh(faucet.config.amount_zat), TICKER)
    return server


__all__ = ["Faucet", "serve", "make_handler", "display_tcsh", "ZAT_PER_TCSH"]
