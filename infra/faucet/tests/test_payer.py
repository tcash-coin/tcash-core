"""Tests for tcash_faucet.payer against a fake wallet."""

import atexit
import os
import shutil
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.join(os.path.dirname(__file__), ".."))

from tcash_faucet import store as S  # noqa: E402
from tcash_faucet.payer import Payer  # noqa: E402
from tcash_faucet.wallet import WalletError  # noqa: E402

COIN = 100_000_000
UA = "tcuregtest1faucet"


class FakeWallet:
    """Just enough of tcash-wallet's RPC. `refuse` makes z_sendmany fail at once; `op_fail` makes the
    operation fail; `down` makes every call fail as if the wallet were unreachable."""

    def __init__(self, balance=1000 * COIN):
        self.balance = balance
        self.calls = []
        self.sends = []
        self.ops = {}
        self.op_params = {}
        self.txs = {}
        self.listed = []  # z_listtransactions entries
        self.synced = 200
        self.refuse = None
        self.op_fail = None
        self.down = False
        self.poison = None

    def call(self, method, params=()):
        if self.down:
            raise WalletError(f"wallet RPC {method}: connection refused", not_sent=True)
        self.calls.append(method)
        if method == "getwalletstatus":
            return {"fully_synced_height": self.synced, "node_tip": {"height": max(self.synced, 200)}}
        if method == "z_getbalanceforaccount":
            return {"pools": {"ironwood": {"valueZat": self.balance}}}
        if method == "z_sendmany":
            frm, recipients, minconf, fee, policy = params
            assert frm == UA and fee is None and minconf == 1
            if self.refuse:
                code, msg = self.refuse
                raise WalletError(msg, code)
            if self.poison and any(r["address"] == self.poison for r in recipients):
                raise WalletError("Invalid recipient address", -5)
            n = len(self.sends)
            opid = f"op-{n}"
            self.sends.append((recipients, policy))
            self.ops[opid] = ("failed", self.op_fail) if self.op_fail else ("success", f"tx{n}")
            self.op_params[opid] = {"fromaddress": frm, "amounts": recipients, "minconf": minconf}
            if not self.op_fail:
                self.txs[f"tx{n}"] = {"status": "waiting", "confirmations": -1}
                self.listed.append({
                    "txid": f"tx{n}", "mined_height": None, "block_time": None, "account_balance_delta":
                    -sum(int(round(float(r["amount"]) * COIN)) for r in recipients) - 10000,
                    "outputs": [{"to_address": r["address"], "value": int(round(float(r["amount"]) * COIN)),
                                 "is_change": False, "to_account": None} for r in recipients],
                })
            return opid
        if method == "z_getoperationstatus":
            (opids,) = params
            return [{"id": o, "status": self.ops[o][0], "method": "z_sendmany", "params": self.op_params.get(o)}
                    for o in (opids or list(self.ops)) if o in self.ops]
        if method == "z_listtransactions":
            account, start, end, offset, limit = params
            assert account == "acct"
            return self.listed[offset:offset + limit]
        if method == "z_getoperationresult":
            (opids,) = params
            out = []
            for o in opids:
                status, value = self.ops.pop(o)
                if status == "success":
                    out.append({"id": o, "status": "success", "result": {"txid": value}})
                else:
                    out.append({"id": o, "status": "failed", "error": {"code": -4, "message": value}})
            return out
        if method == "z_viewtransaction":
            return self.txs[params[0]]
        raise AssertionError(method)


def make(wallet=None, **kw):
    tmp = tempfile.mkdtemp()
    atexit.register(shutil.rmtree, tmp, True)
    st = S.Store(os.path.join(tmp, "f.sqlite"), S.Limits(86400, 10, 100, 10_000 * COIN, 1000))
    wallet = wallet or FakeWallet()
    args = dict(account="acct", from_address=UA, sleep=lambda s: None, low_balance_zat=50 * COIN)
    args.update(kw)
    return st, wallet, Payer(wallet, st, **args), tmp


class Payouts(unittest.TestCase):
    def test_batch_is_one_transaction_with_the_right_policy(self):
        st, w, p, _ = make()
        a = st.admit("tcuregtest1a", "unified", "ip", 10 * COIN)
        b = st.admit("tcuregtest1b", "unified", "ip", 10 * COIN)
        p.tick()
        self.assertEqual(len(w.sends), 1)
        recipients, policy = w.sends[0]
        self.assertEqual(policy, "FullPrivacy")
        self.assertEqual(recipients, [{"address": "tcuregtest1a", "amount": "10.00000000"},
                                      {"address": "tcuregtest1b", "amount": "10.00000000"}])
        self.assertEqual({st.get(a)["txid"], st.get(b)["txid"]}, {"tx0"})
        self.assertEqual(st.get(a)["status"], "sent")

        st.admit("Tmxyz", "p2pkh", "ip", 10 * COIN)
        st.admit("tcuregtest1c", "unified", "ip", COIN // 2)
        p.tick()
        self.assertEqual(w.sends[1][1], "AllowRevealedRecipients")
        self.assertEqual(w.sends[1][0][1]["amount"], "0.50000000")

    def test_same_address_twice_is_one_output(self):
        st, w, p, _ = make()
        st.admit("Tmxyz", "p2pkh", "ip", 10 * COIN)
        st.admit("Tmxyz", "p2pkh", "ip", 10 * COIN)
        p.tick()
        self.assertEqual(w.sends[0][0], [{"address": "Tmxyz", "amount": "20.00000000"}])

    def test_max_batch(self):
        st, w, p, _ = make(max_batch=2)
        for i in range(5):
            st.admit(f"Tm{i}", "p2pkh", "ip", COIN)
        p.tick()
        p.tick()
        p.tick()
        self.assertEqual([len(r) for r, _ in w.sends], [2, 2, 1])

    def test_confirmation_depth(self):
        st, w, p, _ = make(confirm_depth=3)
        a = st.admit("Tm1", "p2pkh", "ip", COIN)
        p.tick()
        w.txs["tx0"] = {"status": "mined", "confirmations": 2}
        p.tick()
        self.assertEqual(st.get(a)["status"], "sent")
        w.txs["tx0"] = {"status": "mined", "confirmations": 3}
        p.tick()
        self.assertEqual(st.get(a)["status"], "confirmed")

    def test_expired_transaction_is_paid_again(self):
        st, w, p, _ = make()
        a = st.admit("Tm1", "p2pkh", "ip", COIN)
        p.tick()
        w.txs["tx0"] = {"status": "mined", "confirmations": 1}
        p.tick()
        # Reorged out, then expired; the wallet (synced to 200) has scanned the expiry height.
        w.txs["tx0"] = {"status": "expired", "confirmations": -1, "expiryheight": 200}
        p.tick()  # sees it expired, re-queues, and pays again in the same round
        self.assertEqual(len(w.sends), 2)
        self.assertEqual(st.get(a)["txid"], "tx1")
        self.assertEqual(st.get(a)["attempts"], 1)

    def test_unmined_transaction_is_never_paid_again(self):
        # tcash-wallet reports confirmations = -1 for every unmined transaction, including one
        # waiting in the mempool (found by the end-to-end script): that must not trigger a re-pay.
        st, w, p, _ = make()
        a = st.admit("Tm1", "p2pkh", "ip", COIN)
        p.tick()
        for status in ("waiting", "expiringsoon", "waiting"):
            w.txs["tx0"] = {"status": status, "confirmations": -1}
            p.tick()
        self.assertEqual(len(w.sends), 1)
        self.assertEqual(st.get(a)["status"], "sent")


    def test_expired_is_not_trusted_while_the_wallet_is_behind(self):
        # FC-11 (the audit's test): the wallet reports "expired" from the node's tip; synced to 200,
        # it hasn't scanned the block at 230 that mined the transaction expiring at 240.
        st, w, p, _ = make()
        a = st.admit("tcuregtest1a", "unified", "ip", COIN)
        p.tick()
        w.txs["tx0"] = {"status": "expired", "confirmations": -1, "expiryheight": 240}
        p.tick()
        self.assertEqual(len(w.sends), 1, "re-paid a transaction the wallet could not have seen mined")
        # Without an expiry height, never.
        w.txs["tx0"] = {"status": "expired", "confirmations": -1}
        p.tick()
        self.assertEqual(len(w.sends), 1)
        # The wallet catches up past the expiry height and still finds it unmined: paid again.
        w.synced = 240
        w.txs["tx0"] = {"status": "expired", "confirmations": -1, "expiryheight": 240}
        p.tick()
        self.assertEqual(len(w.sends), 2)
        self.assertEqual(st.get(a)["txid"], "tx1")


class Failures(unittest.TestCase):
    def test_insufficient_funds_waits_without_using_attempts(self):
        st, w, p, _ = make(max_attempts=2)
        a = st.admit("Tm1", "p2pkh", "ip", COIN)
        w.refuse = (-6, "Insufficient funds: have 1, need 2")
        for _ in range(5):
            p.tick()
        self.assertEqual(st.get(a)["status"], "queued")
        self.assertEqual(st.get(a)["attempts"], 0)
        w.refuse = None
        w.op_fail = "Insufficient balance (have 0, need 100010000 including fee)"
        p.tick()
        self.assertEqual(st.get(a)["status"], "queued")
        w.op_fail = None
        p.tick()
        self.assertEqual(st.get(a)["status"], "sent")

    def test_failing_operation_retries_then_fails(self):
        st, w, p, _ = make(max_attempts=2)
        a = st.admit("Tm1", "p2pkh", "ip", COIN)
        w.op_fail = "proving failed"
        p.tick()
        self.assertEqual(st.get(a)["status"], "queued")
        p.tick()
        self.assertEqual(st.get(a)["status"], "failed")
        self.assertEqual(st.get(a)["error"], "proving failed")
        # A failed request no longer counts: the same address may ask again.
        st.admit("Tm1", "p2pkh", "ip", COIN)

    def test_one_bad_recipient_does_not_block_the_batch(self):
        st, w, p, _ = make(max_attempts=1)
        good = [st.admit(f"Tm{i}", "p2pkh", "ip", COIN) for i in range(3)]
        bad = st.admit("Tmbad", "p2pkh", "ip", COIN)
        w.poison = "Tmbad"
        p.tick()
        self.assertEqual([st.get(i)["status"] for i in good], ["sent"] * 3)
        self.assertEqual(st.get(bad)["status"], "failed")

    def test_wallet_down(self):
        st, w, p, _ = make()
        a = st.admit("Tm1", "p2pkh", "ip", COIN)
        w.down = True
        p.tick()
        self.assertFalse(p.wallet_ok)
        self.assertIn("connection refused", p.last_error)
        self.assertEqual(st.get(a)["status"], "queued")
        w.down = False
        p.tick()
        self.assertTrue(p.wallet_ok)
        self.assertEqual(st.get(a)["status"], "sent")

    def test_restart_resolves_handed_over_operations(self):
        st, w, p, tmp = make()
        a = st.admit("Tm1", "p2pkh", "ip", COIN)
        b = st.admit("Tm2", "p2pkh", "ip", COIN)
        # A previous run handed `a` to the wallet as op-0 and crashed; `b`'s operation is unknown.
        st.take_batch(2)
        st.set_operation([a], "op-0")
        st.set_operation([b], "op-lost")
        w.ops["op-0"] = ("success", "txold")
        w.txs["txold"] = {"status": "waiting", "confirmations": -1}
        p.tick()
        self.assertEqual(st.get(a)["status"], "sent")
        self.assertEqual(st.get(a)["txid"], "txold")
        self.assertEqual(st.get(b)["status"], "failed")
        self.assertEqual(w.sends, [])  # nothing paid twice


class InDoubt(unittest.TestCase):
    """FC-10: a z_sendmany whose answer is lost may have been sent: never send it again blindly."""

    class LostReply(FakeWallet):
        """The wallet runs z_sendmany, but its answer never arrives (a 60 s timeout, a reset)."""

        def __init__(self, **kw):
            super().__init__(**kw)
            self.lose = True

        def call(self, method, params=()):
            result = super().call(method, params)
            if method == "z_sendmany" and self.lose:
                raise WalletError("wallet RPC z_sendmany: timed out")
            return result

    def test_lost_reply_is_not_paid_again(self):
        # The audit's test (FC-10): it was paid 5 times.
        st, w, p, _ = make(self.LostReply())
        a = st.admit("tcuregtest1a", "unified", "ip", COIN)
        for _ in range(5):
            p.tick()
        self.assertEqual(len(w.sends), 1, f"paid {len(w.sends)} times")
        # The wallet's operation was found and followed: the request is sent, with its txid.
        self.assertEqual(st.get(a)["status"], "sent")
        self.assertEqual(st.get(a)["txid"], "tx0")

    def test_operation_gone_but_transaction_found(self):
        st, w, p, _ = make(self.LostReply())
        a = st.admit("tcuregtest1a", "unified", "ip", COIN)
        b = st.admit("Tm1", "p2pkh", "ip", 2 * COIN)
        with self.assertLogs("tcash-faucet.payer", "ERROR") as logs:
            p.tick()
        self.assertIn("PAYOUT IN DOUBT", logs.output[0])
        self.assertEqual(st.get(a)["status"], "unknown")
        self.assertEqual(p.in_doubt, 2)
        w.ops.clear()  # the wallet restarted: the operation is gone, its transaction isn't
        for _ in range(3):
            p.tick()
        self.assertEqual(len(w.sends), 1)
        self.assertEqual((st.get(a)["status"], st.get(a)["txid"]), ("sent", "tx0"))
        self.assertEqual((st.get(b)["status"], st.get(b)["txid"]), ("sent", "tx0"))
        self.assertEqual(p.in_doubt, 0)

    def test_requeued_only_when_provably_not_sent(self):
        clock = [1000.0]
        st, w, p, tmp = make(self.LostReply(), op_timeout_s=600)
        st.clock = lambda: clock[0]
        a = st.admit("tcuregtest1a", "unified", "ip", COIN)
        p.tick()
        self.assertEqual(st.get(a)["status"], "unknown")
        # Nothing was really sent: the wallet lost the operation and has no transaction.
        w.ops.clear()
        w.listed.clear()
        w.lose = False
        p.tick()
        self.assertEqual(st.get(a)["status"], "unknown", "re-queued before the operation timeout")
        self.assertEqual(len(w.sends), 1)
        clock[0] += 601
        p.tick()  # reconciled (not sent), queued again and paid in the same round
        self.assertEqual(len(w.sends), 2)
        self.assertEqual(st.get(a)["status"], "sent")

    def test_unaccounted_outgoing_transaction_keeps_it_in_doubt(self):
        clock = [1000.0]
        st, w, p, _ = make(self.LostReply(), op_timeout_s=600)
        st.clock = lambda: clock[0]
        a = st.admit("tcuregtest1a", "unified", "ip", COIN)
        p.tick()
        w.ops.clear()
        # The wallet has an outgoing transaction the faucet can't match (other outputs).
        w.listed[0]["outputs"] = [{"to_address": "tcuregtest1other", "value": COIN, "is_change": False}]
        clock[0] += 601
        with self.assertLogs("tcash-faucet.payer", "ERROR") as logs:
            for _ in range(3):
                p.tick()
        self.assertEqual(len(w.sends), 1)
        self.assertEqual(st.get(a)["status"], "unknown")
        self.assertEqual(len([m for m in logs.output if "can't be reconciled" in m]), 1)  # once

    def test_in_doubt_counts_against_the_daily_cap(self):
        st, w, p, _ = make(self.LostReply())
        st.limits.daily_cap_zat = 2 * COIN
        st.admit("tcuregtest1a", "unified", "ip", COIN)
        w.ops.clear()
        p.tick()
        st.admit("tcuregtest1b", "unified", "ip", COIN)
        with self.assertRaises(S.Refused):
            st.admit("tcuregtest1c", "unified", "ip", COIN)

    def test_new_batches_wait_while_a_fresh_doubt_is_reconciled(self):
        clock = [1000.0]
        st, w, p, _ = make(self.LostReply(), op_timeout_s=600)
        st.clock = lambda: clock[0]
        st.admit("tcuregtest1a", "unified", "ip", COIN)
        p.tick()
        w.ops.clear()
        w.listed[0]["outputs"] = [{"to_address": "tcuregtest1other", "value": COIN, "is_change": False}]
        w.lose = False
        b = st.admit("tcuregtest1b", "unified", "ip", COIN)
        p.tick()
        self.assertEqual(st.get(b)["status"], "queued")
        clock[0] += 601
        p.tick()
        self.assertEqual(st.get(b)["status"], "sent")

    def test_connection_refused_is_not_in_doubt(self):
        st, w, p, _ = make()
        a = st.admit("Tm1", "p2pkh", "ip", COIN)
        w.down = True
        p.tick()
        self.assertEqual(st.get(a)["status"], "queued")

    def test_hand_overs_are_capped_independently_of_rows(self):
        st, w, p, _ = make()
        st.limits.daily_cap_zat = 3 * COIN
        a = st.admit("Tm1", "p2pkh", "ip", COIN)
        p.tick()
        # A bug puts a paid row back in the queue twice: the hand-over cap stops the third payment.
        for _ in range(3):
            with st.lock:
                st.db.execute("UPDATE requests SET status = 'queued' WHERE id = ?", (a,))
            p.tick()
        self.assertEqual(len(w.sends), 3)

    def test_failed_operations_release_their_hand_over(self):
        st, w, p, _ = make(max_attempts=100)
        st.limits.daily_cap_zat = 2 * COIN
        a = st.admit("Tm1", "p2pkh", "ip", COIN)
        w.op_fail = "Insufficient balance (have 0, need 100010000 including fee)"
        for _ in range(5):
            p.tick()
        w.op_fail = None
        p.tick()
        self.assertEqual(st.get(a)["status"], "sent")


class WalletClient(unittest.TestCase):
    def test_only_refused_connections_are_not_sent(self):
        import http.server
        import socket
        import threading
        from tcash_faucet.wallet import WalletRpc

        # Nothing listens: refused, provably not sent.
        s = socket.socket()
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
        s.close()
        with self.assertRaises(WalletError) as e:
            WalletRpc(f"http://127.0.0.1:{port}/", "u", "p", timeout=2).call("z_sendmany")
        self.assertTrue(e.exception.not_sent)

        class Slow(http.server.BaseHTTPRequestHandler):
            def log_message(self, *a):
                pass

            def do_POST(self):
                self.rfile.read(int(self.headers["Content-Length"]))
                if self.path == "/garbage":
                    self.send_response(200)
                    self.send_header("Content-Length", "3")
                    self.end_headers()
                    self.wfile.write(b"<x>")
                    return
                threading.Event().wait(1.5)  # longer than the client's timeout

        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Slow)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        base = f"http://127.0.0.1:{server.server_address[1]}"
        for path, timeout in (("/", 0.5), ("/garbage", 5)):
            with self.assertRaises(WalletError) as e:
                WalletRpc(base + path, "u", "p", timeout=timeout).call("z_sendmany")
            self.assertIsNone(e.exception.code)
            self.assertFalse(e.exception.not_sent, path)


class Balance(unittest.TestCase):
    def test_low_balance_alarm(self):
        st, w, p, _ = make()
        w.balance = 60 * COIN
        p.tick()
        self.assertFalse(p.low_balance)
        self.assertEqual(p.balance_zat, 60 * COIN)
        w.balance = 49 * COIN
        with self.assertLogs("tcash-faucet.payer", "WARNING") as logs:
            p.tick()
        self.assertTrue(p.low_balance)
        self.assertIn("BALANCE LOW: 49.00000000 TCSH", logs.output[0])


if __name__ == "__main__":
    unittest.main()
