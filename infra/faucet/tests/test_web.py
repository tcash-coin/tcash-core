"""Tests for the web API, the page, the captcha hook and the configuration."""

import atexit
import json
import os
import shutil
import sys
import tempfile
import threading
import unittest
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

sys.path.insert(0, os.path.join(os.path.dirname(__file__), ".."))
sys.path.insert(0, os.path.dirname(__file__))

from tcash_faucet import config as C  # noqa: E402
from tcash_faucet import store as S  # noqa: E402
from tcash_faucet.captcha import Captcha  # noqa: E402
from tcash_faucet.payer import Payer  # noqa: E402
from tcash_faucet.web import Faucet, display_tcsh, serve  # noqa: E402
from test_address import TCASH_REGTEST_UA, TCASH_TESTNET_T, TCASH_TESTNET_UA, ZCASH_T1  # noqa: E402
from test_payer import FakeWallet  # noqa: E402

COIN = 100_000_000


def tmpdir():
    d = tempfile.mkdtemp()
    atexit.register(shutil.rmtree, d, True)
    return d


def base_env(tmp, **kw):
    pw = os.path.join(tmp, "pw")
    with open(pw, "w") as f:
        f.write("secret-password\n")
    env = {
        "FAUCET_NETWORK": "regtest",
        "FAUCET_WALLET_RPC_URL": "http://127.0.0.1:1/",
        "FAUCET_WALLET_RPC_USER": "faucet",
        "FAUCET_WALLET_RPC_PASSWORD_FILE": pw,
        "FAUCET_ACCOUNT": "acct",
        "FAUCET_FROM_ADDRESS": "tcuregtest1faucet",
        "FAUCET_CAPTCHA": "none",
        "FAUCET_STATE_DIR": tmp,
    }
    env.update(kw)
    return env


class CaptchaProvider:
    """A stand-in siteverify endpoint: accepts the token "good" for the secret "s3cret"."""

    def __init__(self):
        seen = self.seen = []

        class H(BaseHTTPRequestHandler):
            def log_message(self, *a):
                pass

            def do_POST(self):
                form = urllib.parse.parse_qs(self.rfile.read(int(self.headers["Content-Length"])).decode())
                seen.append(form)
                ok = form.get("secret") == ["s3cret"] and form.get("response") == ["good"]
                data = json.dumps({"success": ok}).encode()
                self.send_response(200)
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

        import urllib.parse  # noqa: F401
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), H)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}/siteverify"


class Api(unittest.TestCase):
    def start(self, captcha=None, **env):
        tmp = tmpdir()
        cfg = C.Config(base_env(tmp, **{"FAUCET_AMOUNT": "10", "FAUCET_DAILY_CAP": "25", **env}))
        store = S.Store(os.path.join(tmp, "f.sqlite"),
                        S.Limits(cfg.window_s, cfg.per_address, cfg.per_ip, cfg.daily_cap_zat, cfg.max_queue))
        self.wallet = FakeWallet()
        self.payer = Payer(self.wallet, store, account="acct", from_address="tcuregtest1faucet",
                           sleep=lambda s: None, low_balance_zat=cfg.low_balance_zat)
        self.payer.tick()
        self.faucet = Faucet(cfg, store, self.payer, captcha or Captcha("none"), b"k" * 32)
        server = serve(self.faucet, "127.0.0.1", 0)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.shutdown)
        self.base = f"http://127.0.0.1:{server.server_address[1]}"

    def http(self, method, path, body=None, headers=None):
        data = json.dumps(body).encode() if body is not None else None
        req = urllib.request.Request(self.base + path, data=data, method=method,
                                     headers={"Content-Type": "application/json", **(headers or {})})
        try:
            with urllib.request.urlopen(req) as r:
                return r.status, r.read().decode(), dict(r.headers)
        except urllib.error.HTTPError as e:
            return e.code, e.read().decode(), dict(e.headers)

    def ask(self, address, **kw):
        status, text, headers = self.http("POST", "/api/request", {"address": address, **kw})
        return status, json.loads(text), headers

    def test_request_flow(self):
        self.start()
        status, q, _ = self.ask(TCASH_REGTEST_UA)
        self.assertEqual(status, 202, q)
        self.assertEqual((q["status"], q["amount"], q["ticker"], q["kind"]), ("queued", "10.00000000", "TCSH", "unified"))
        self.assertNotIn("address", q)
        self.payer.tick()
        status, text, _ = self.http("GET", "/api/request/" + q["token"])
        q2 = json.loads(text)
        self.assertEqual((status, q2["status"], q2["txid"]), (200, "sent", "tx0"))
        self.assertEqual(self.http("GET", "/api/request/nonexistent-token")[0], 404)

    def test_refusals(self):
        self.start()
        status, q, _ = self.ask(ZCASH_T1)
        self.assertEqual((status, q["error"]), (400, "wrong_network"))
        status, q, _ = self.ask(TCASH_TESTNET_UA)  # a Testnet UA on a Regtest faucet
        self.assertEqual((status, q["error"]), (400, "wrong_network"))
        self.assertEqual(self.ask(TCASH_TESTNET_T)[0], 202)
        status, q, headers = self.ask(TCASH_TESTNET_T)
        self.assertEqual((status, q["error"]), (429, "address_limited"))
        self.assertIn(int(headers["Retry-After"]), (86399, 86400))
        status, q, _ = self.ask(TCASH_REGTEST_UA)  # same client network
        self.assertEqual((status, q["error"]), (429, "ip_limited"))
        status, q, _ = self.ask("  ")
        self.assertEqual((status, q["error"]), (400, "no_address"))  # not "empty", the out-of-coins code
        self.assertEqual(self.http("POST", "/api/request", None)[0], 400)
        self.assertEqual(self.http("POST", "/api/nope", {})[0], 404)

    def test_forwarded_for_only_from_trusted_proxy(self):
        self.start(FAUCET_TRUSTED_PROXIES="127.0.0.1", FAUCET_PER_ADDRESS="5")
        h = {"X-Forwarded-For": "198.51.100.7, 203.0.113.9"}
        self.assertEqual(self.ask(TCASH_TESTNET_T)[0], 202)  # from 127.0.0.1 itself
        self.assertEqual(self.http("POST", "/api/request", {"address": TCASH_REGTEST_UA}, h)[0], 202)
        # Same right-most client network (203.0.113.0/24): limited; the spoofable left entry is ignored.
        h2 = {"X-Forwarded-For": "192.0.2.1, 203.0.113.200"}
        self.assertEqual(self.http("POST", "/api/request", {"address": TCASH_TESTNET_T}, h2)[0], 429)
        f = self.faucet
        self.assertEqual(f.client_ip("10.0.0.5", "203.0.113.9"), "10.0.0.5")  # untrusted peer
        self.assertEqual(f.client_ip("127.0.0.1", "203.0.113.9, 127.0.0.1"), "203.0.113.9")
        self.assertEqual(f.client_ip("127.0.0.1", "garbage"), "127.0.0.1")

    def test_daily_cap_and_status(self):
        self.start(FAUCET_PER_IP="10")
        self.assertEqual(self.ask(TCASH_TESTNET_T)[0], 202)
        self.assertEqual(self.ask(TCASH_REGTEST_UA)[0], 202)
        from tcash_faucet.address import b58check_decode, b58check_encode
        p2sh = b58check_encode(bytes([0x0E, 0xA7]) + b58check_decode(TCASH_TESTNET_T)[2:])
        status, q, _ = self.ask(p2sh)
        self.assertEqual((status, q["error"]), (429, "daily_cap"))
        s = json.loads(self.http("GET", "/api/status")[1])
        self.assertEqual((s["network"], s["ticker"], s["amount"]), ("TCASH Regtest", "TCSH", "10.00000000"))
        self.assertEqual((s["paid_in_window"], s["window_cap"], s["queued"]), ("20.00000000", "25.00000000", 2))
        self.assertEqual(s["balance"], "1000.00000000")

    def test_empty_faucet(self):
        self.start()
        self.wallet.balance = 5 * COIN
        self.payer.tick()
        status, q, _ = self.ask(TCASH_TESTNET_T)
        self.assertEqual((status, q["error"]), (503, "empty"))

    def test_health(self):
        self.start()
        self.assertEqual(self.http("GET", "/healthz")[:2], (200, "ok\n"))
        self.wallet.balance = 0
        self.payer.tick()
        self.assertEqual(self.http("GET", "/healthz")[:2], (503, "balance low\n"))
        self.wallet.down = True
        self.payer.tick()
        self.assertEqual(self.http("GET", "/healthz")[:2], (503, "wallet unavailable\n"))
        self.wallet.down = False
        self.wallet.balance = 1000 * COIN
        self.payer.in_doubt = 1  # FC-10
        self.payer.wallet_ok = True
        self.assertEqual(self.http("GET", "/healthz")[:2], (503, "payouts in doubt\n"))

    def test_page(self):
        self.start()
        status, page, headers = self.http("GET", "/")
        self.assertEqual(status, 200)
        self.assertIn("TCASH Regtest Faucet", page)
        self.assertIn("10 TCSH", page)
        self.assertIn("tcuregtest1…", page)
        self.assertNotIn("{{", page)
        self.assertNotIn("js.hcaptcha.com", page)
        self.assertNotIn("challenges.cloudflare.com", page)
        self.assertIn("default-src 'none'", headers["Content-Security-Policy"])

    def test_captcha(self):
        provider = CaptchaProvider()
        self.addCleanup(provider.server.shutdown)
        captcha = Captcha("turnstile", "site-key", "s3cret", provider.url)
        self.start(captcha=captcha)
        status, q, _ = self.ask(TCASH_TESTNET_T)
        self.assertEqual((status, q["error"]), (403, "captcha"))
        self.assertEqual(provider.seen, [])  # no token: the provider isn't even asked
        status, q, _ = self.ask(TCASH_TESTNET_T, captcha="bad")
        self.assertEqual((status, q["error"]), (403, "captcha"))
        status, q, _ = self.ask(TCASH_TESTNET_T, captcha="good")
        self.assertEqual(status, 202, q)
        self.assertEqual(provider.seen[-1]["remoteip"], ["127.0.0.1"])
        # A bad address is refused before the captcha is spent.
        n = len(provider.seen)
        self.assertEqual(self.ask(ZCASH_T1, captcha="good")[0], 400)
        self.assertEqual(len(provider.seen), n)
        page = self.http("GET", "/")
        self.assertIn('class="cf-turnstile" data-sitekey="site-key"', page[1])
        self.assertIn("https://challenges.cloudflare.com", page[2]["Content-Security-Policy"])
        # An unreachable provider fails closed.
        self.assertFalse(Captcha("hcaptcha", "k", "s3cret", "http://127.0.0.1:1/").verify("good", "192.0.2.1"))


    def test_parallel_connections_are_not_refused(self):
        # 60 clients at once: every one gets an answer (202 or a limit), none a refused connection.
        self.start(FAUCET_TRUSTED_PROXIES="127.0.0.1", FAUCET_DAILY_CAP="1000")
        from tcash_faucet.address import b58check_encode
        codes = []

        def one(i):
            addr = b58check_encode(bytes([0x0F, 0x12]) + i.to_bytes(20, "big"))
            codes.append(self.http("POST", "/api/request", {"address": addr}, {"X-Forwarded-For": f"10.{i}.0.1"})[0])

        threads = [threading.Thread(target=one, args=(i,)) for i in range(60)]
        for t in threads:
            t.start()
        for t in threads:
            t.join()
        self.assertEqual(len(codes), 60)
        self.assertEqual(sorted(set(codes)), [202])


class Config(unittest.TestCase):
    def test_defaults_and_units(self):
        tmp = tmpdir()
        cfg = C.Config(base_env(tmp))
        self.assertEqual(cfg.amount_zat, 1 * COIN)
        self.assertEqual(cfg.daily_cap_zat, 200 * COIN)
        self.assertEqual(cfg.low_balance_zat, 20 * COIN)
        self.assertEqual(cfg.window_s, 86400)
        self.assertEqual(cfg.wallet_password, "secret-password")
        self.assertEqual((cfg.listen_host, cfg.listen_port), ("127.0.0.1", 8080))
        cfg = C.Config(base_env(tmp, FAUCET_AMOUNT="0.5", FAUCET_LISTEN="[::1]:9000"))
        self.assertEqual(cfg.amount_zat, COIN // 2)
        self.assertEqual((cfg.listen_host, cfg.listen_port), ("::1", 9000))

    def test_errors(self):
        tmp = tmpdir()
        bad = [
            {"FAUCET_CAPTCHA": ""},
            {"FAUCET_CAPTCHA": "recaptcha"},
            {"FAUCET_CAPTCHA": "hcaptcha"},  # no keys
            {"FAUCET_NETWORK": "mainnet"},
            {"FAUCET_AMOUNT": "0.123456789"},
            {"FAUCET_AMOUNT": "-1"},
            {"FAUCET_AMOUNT": "0"},
            {"FAUCET_PER_IP": "0"},
            {"FAUCET_WALLET_RPC_PASSWORD_FILE": os.path.join(tmp, "missing")},
            {"FAUCET_EXPLORER_TX_URL": "https://example.invalid/tx/"},
        ]
        for override in bad:
            with self.assertRaises(C.ConfigError, msg=str(override)):
                C.Config(base_env(tmp, **override))

    def test_env_file(self):
        tmp = tmpdir()
        env = base_env(tmp)
        path = os.path.join(tmp, "faucet.env")
        with open(path, "w") as f:
            f.write("# comment\n\nFAUCET_AMOUNT=2.5\n" + "".join(f"{k}={v}\n" for k, v in env.items()))
        cfg = C.load(path, environ={"FAUCET_AMOUNT": "3"})
        self.assertEqual(cfg.amount_zat, 3 * COIN)  # the environment wins
        self.assertEqual(cfg.account, "acct")

    def test_display(self):
        self.assertEqual(display_tcsh(10 * COIN), "10")
        self.assertEqual(display_tcsh(COIN // 2), "0.5")
        self.assertEqual(display_tcsh(1), "0.00000001")


if __name__ == "__main__":
    unittest.main()
