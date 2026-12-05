"""FC-28 (audit 2026-12-04, Low): the faucet's restart, client-address, cross-site, connection,
JSON and address hardening. Ported from the audit's `audit_faucet.py`, where these failed."""

import http.client
import json
import logging
import os
import socket
import sys
import threading
import time
import unittest

sys.path.insert(0, os.path.join(os.path.dirname(__file__), ".."))
sys.path.insert(0, os.path.dirname(__file__))

from tcash_faucet import address as A  # noqa: E402
from tcash_faucet import config as C  # noqa: E402
from tcash_faucet import store as S  # noqa: E402
from tcash_faucet.captcha import Captcha  # noqa: E402
from tcash_faucet.payer import Payer  # noqa: E402
from tcash_faucet.web import Faucet, make_handler, serve  # noqa: E402
from test_address import TCASH_REGTEST_UA, TCASH_TESTNET_T, unified  # noqa: E402
from test_payer import COIN, UA, FakeWallet, make  # noqa: E402
from test_web import base_env, tmpdir  # noqa: E402


class Web(unittest.TestCase):
    def start(self, captcha=None, **env):
        tmp = tmpdir()
        cfg = C.Config(base_env(tmp, **{"FAUCET_AMOUNT": "1", "FAUCET_DAILY_CAP": "200", **env}))
        store = S.Store(os.path.join(tmp, "f.sqlite"),
                        S.Limits(cfg.window_s, cfg.per_address, cfg.per_ip, cfg.daily_cap_zat, cfg.max_queue,
                                 cfg.per_net48))
        self.store = store
        self.wallet = FakeWallet()
        self.payer = Payer(self.wallet, store, account="acct", from_address=UA, sleep=lambda s: None)
        self.payer.tick()
        self.faucet = Faucet(cfg, store, self.payer, captcha or Captcha("none"), b"k" * 32)
        self.server = serve(self.faucet, "127.0.0.1", 0)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)
        self.port = self.server.server_address[1]

    def post(self, body, header_lines, raw=False):
        """POST /api/request with the given header lines (a list, so a name can repeat)."""
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=10)
        self.addCleanup(conn.close)
        data = body if raw else json.dumps(body).encode()
        conn.putrequest("POST", "/api/request")
        for k, v in header_lines:
            conn.putheader(k, v)
        conn.putheader("Content-Length", str(len(data)))
        conn.endheaders()
        conn.send(data)
        r = conn.getresponse()
        return r.status, r.read().decode()

    # (b) Every X-Forwarded-For line counts: a proxy that appends its own line (HAProxy style)
    # leaves the client's forged line first.
    def test_forged_first_x_forwarded_for_line_does_not_pick_the_bucket(self):
        self.start(FAUCET_TRUSTED_PROXIES="127.0.0.1")
        statuses = []
        for i, addr in enumerate([TCASH_REGTEST_UA, TCASH_TESTNET_T]):
            status, _ = self.post({"address": addr}, [
                ("Content-Type", "application/json"),
                ("X-Forwarded-For", f"198.51.{i}.1"),  # forged by the client
                ("X-Forwarded-For", "203.0.113.5"),  # appended by the trusted proxy
            ])
            statuses.append(status)
        self.assertEqual(statuses, [202, 429])

    # (c) Trusted proxies are networks, and any spelling of an address matches.
    def test_trusted_proxy_cidr(self):
        self.start(FAUCET_TRUSTED_PROXIES="127.0.0.1,173.245.48.0/20")
        self.assertEqual(self.faucet.client_ip("127.0.0.1", "198.51.100.7, 173.245.48.9"), "198.51.100.7")

    def test_trusted_proxy_other_spelling_of_the_same_ip(self):
        self.start(FAUCET_TRUSTED_PROXIES="127.0.0.1,::1")
        self.assertEqual(self.faucet.client_ip("::ffff:127.0.0.1", "198.51.100.7"), "198.51.100.7")
        # An untrusted peer's header is still ignored.
        self.assertEqual(self.faucet.client_ip("198.51.100.9", "203.0.113.1"), "198.51.100.9")

    def test_bad_trusted_proxy_is_a_configuration_error(self):
        with self.assertRaises(C.ConfigError):
            C.Config(base_env(tmpdir(), FAUCET_TRUSTED_PROXIES="proxy.example"))

    # (d) A cross-site "simple" POST (text/plain, no preflight) is refused; so is another Origin.
    def test_cross_site_simple_post_is_refused(self):
        self.start()
        status, _ = self.post({"address": TCASH_REGTEST_UA}, [
            ("Content-Type", "text/plain"),
            ("Origin", "https://evil.example"),
            ("Sec-Fetch-Site", "cross-site"),
        ])
        self.assertEqual(status, 415)
        status, _ = self.post({"address": TCASH_REGTEST_UA}, [
            ("Content-Type", "application/json"), ("Origin", "https://evil.example"),
        ])
        self.assertEqual(status, 403)
        # The page itself (same origin) is served.
        status, _ = self.post({"address": TCASH_REGTEST_UA}, [
            ("Content-Type", "application/json"), ("Origin", f"http://127.0.0.1:{self.port}"),
            ("Sec-Fetch-Site", "same-origin"),
        ])
        self.assertEqual(status, 202)

    # (g) Deeply nested JSON gets a 400, not a dropped connection and a traceback.
    def test_deeply_nested_json_gets_a_400(self):
        self.start()
        try:
            status, _ = self.post(b"[" * 8000, [("Content-Type", "application/json")], raw=True)
        except (http.client.HTTPException, OSError) as e:
            self.fail(f"no HTTP answer: {e!r}")
        self.assertEqual(status, 400)

    # (f) Idle connections time out, and handler threads are capped.
    def test_idle_connections_time_out(self):
        import tcash_faucet.web as W
        self.assertEqual(make_handler(None).timeout, W.SOCKET_TIMEOUT)
        old, W.SOCKET_TIMEOUT = W.SOCKET_TIMEOUT, 1
        self.addCleanup(setattr, W, "SOCKET_TIMEOUT", old)
        self.start()
        s = socket.create_connection(("127.0.0.1", self.port))
        self.addCleanup(s.close)
        s.settimeout(10)
        started = time.time()
        self.assertEqual(s.recv(1), b"")  # the server closed the idle connection
        self.assertLess(time.time() - started, 5)

    def test_handler_threads_are_capped(self):
        import tcash_faucet.web as W
        self.start()
        before = threading.active_count()
        socks = [socket.create_connection(("127.0.0.1", self.port)) for _ in range(W.MAX_THREADS + 20)]
        for s in socks:
            self.addCleanup(s.close)
        time.sleep(1)
        self.assertLessEqual(threading.active_count() - before, W.MAX_THREADS)
        for s in socks:
            s.close()
        # Once they close, requests are served again.
        deadline = time.time() + 30
        while True:
            try:
                status, _ = self.post({"address": TCASH_REGTEST_UA}, [("Content-Type", "application/json")])
                break
            except OSError:
                if time.time() > deadline:
                    raise
        self.assertEqual(status, 202)

    # (f) The limits are checked before the (slow, remote) captcha.
    def test_limits_are_checked_before_the_captcha(self):
        calls = []

        class Counting(Captcha):
            def verify(self, token, ip):
                calls.append(token)
                return True

        self.start(captcha=Counting("none"))
        self.assertEqual(self.post({"address": TCASH_REGTEST_UA}, [("Content-Type", "application/json")])[0], 202)
        self.assertEqual(self.post({"address": TCASH_TESTNET_T}, [("Content-Type", "application/json")])[0], 429)
        self.assertEqual(len(calls), 1)

    # (e) An IPv6 /48 is counted as a whole too.
    def test_one_ipv6_slash_48_is_limited(self):
        self.start(FAUCET_TRUSTED_PROXIES="127.0.0.1", FAUCET_PER_ADDRESS="100")
        statuses = []
        for i in range(6):
            addr = unified("tcuregtest", [(3, bytes(range(43))), (0x100, bytes([i]))])
            statuses.append(self.post({"address": addr}, [
                ("Content-Type", "application/json"), ("X-Forwarded-For", f"2001:db8:1:{i:x}::1")])[0])
        self.assertEqual(statuses, [202] * 4 + [429] * 2)
        # Another /48 is not affected.
        addr = unified("tcuregtest", [(3, bytes(range(43))), (0x100, b"z")])
        self.assertEqual(self.post({"address": addr}, [
            ("Content-Type", "application/json"), ("X-Forwarded-For", "2001:db8:2::1")])[0], 202)

    def test_handler_errors_do_not_log_the_client_address(self):
        self.start()
        with self.assertLogs("tcash-faucet.web", logging.ERROR) as logs:
            self.server.handle_error(None, ("203.0.113.77", 1234))
        self.assertNotIn("203.0.113.77", "\n".join(logs.output))


class Restart(unittest.TestCase):
    # (a) A crash between z_sendmany and storing its operation id must not pay again on restart.
    def test_crash_after_send_before_the_operation_id_is_stored(self):
        st, w, p, tmp = make()
        st.admit("tcuregtest1a", "unified", "ip", COIN)
        batch = st.take_batch(20)
        w.call("z_sendmany", [UA, [{"address": batch[0]["address"], "amount": "1.00000000"}], 1, None, "FullPrivacy"])
        # ... process dies here; restart:
        st2 = S.Store(os.path.join(tmp, "f.sqlite"), st.limits)
        p2 = Payer(w, st2, account="acct", from_address=UA, sleep=lambda s: None)
        for _ in range(3):
            p2.tick()
        self.assertEqual(len(w.sends), 1, f"paid {len(w.sends)} times")
        self.assertEqual(st2.get(batch[0]["id"])["status"], "sent")  # its operation was found


class Addresses(unittest.TestCase):
    # (h) Typecodes above ZIP 316's maximum are refused (the wallet refuses them).
    def test_typecode_above_the_zip316_maximum_is_refused(self):
        ua = unified("tcutest", [(3, bytes(range(43))), (0x02000001, b"x")])
        with self.assertRaises(A.AddressError):
            A.parse(ua, "testnet")
        ua = unified("tcutest", [(3, bytes(range(43))), (0x02000000, b"x")])
        self.assertEqual(A.parse(ua, "testnet").kind, "unified")


if __name__ == "__main__":
    unittest.main()
