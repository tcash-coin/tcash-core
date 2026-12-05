"""Tests for tcash_faucet.store: limits, the queue and IP handling."""

import atexit
import os
import shutil
import sys
import tempfile
import threading
import unittest

sys.path.insert(0, os.path.join(os.path.dirname(__file__), ".."))

from tcash_faucet import store as S  # noqa: E402

DAY = 86400
COIN = 100_000_000


class Clock:
    def __init__(self):
        self.t = 1_000_000.0

    def __call__(self):
        return self.t


def make(**kw):
    args = dict(window_s=DAY, per_address=1, per_ip=1, daily_cap_zat=100 * COIN, max_queue=1000)
    args.update(kw)
    clock = Clock()
    tmp = tempfile.mkdtemp()
    atexit.register(shutil.rmtree, tmp, True)
    return S.Store(os.path.join(tmp, "faucet.sqlite"), S.Limits(**args), clock=clock), clock, tmp


class IpNetworks(unittest.TestCase):
    def test_prefixes(self):
        self.assertEqual(S.ip_network("192.0.2.77"), "192.0.2.0/24")
        self.assertEqual(S.ip_network("2001:db8:1:2:3:4:5:6"), "2001:db8:1:2::/64")
        self.assertEqual(S.ip_network("::ffff:192.0.2.9"), "192.0.2.0/24")
        self.assertEqual(S.ip_network("fe80::1%en0"), "fe80::/64")
        with self.assertRaises(ValueError):
            S.ip_network("not-an-ip")

    def test_key_is_per_network_and_secret(self):
        a, b = b"k" * 32, b"j" * 32
        self.assertEqual(S.ip_key(a, "192.0.2.1"), S.ip_key(a, "192.0.2.200"))
        self.assertNotEqual(S.ip_key(a, "192.0.2.1"), S.ip_key(a, "192.0.3.1"))
        self.assertEqual(S.ip_key(a, "2001:db8::1"), S.ip_key(a, "2001:db8::ffff:1"))
        self.assertNotEqual(S.ip_key(a, "2001:db8::1"), S.ip_key(a, "2001:db8:0:1::1"))
        self.assertNotEqual(S.ip_key(a, "192.0.2.1"), S.ip_key(b, "192.0.2.1"))
        self.assertNotIn("192", S.ip_key(a, "192.0.2.1"))


class Limits(unittest.TestCase):
    def test_per_address(self):
        st, clock, _ = make()
        st.admit("A", "p2pkh", "ip1", COIN)
        with self.assertRaises(S.Refused) as ctx:
            st.admit("A", "p2pkh", "ip2", COIN)
        self.assertEqual(ctx.exception.code, "address_limited")
        self.assertEqual(ctx.exception.retry_after, DAY)
        clock.t += DAY - 10
        with self.assertRaises(S.Refused) as ctx:
            st.admit("A", "p2pkh", "ip2", COIN)
        self.assertEqual(ctx.exception.retry_after, 10)
        clock.t += 11
        st.admit("A", "p2pkh", "ip2", COIN)

    def test_per_ip(self):
        st, clock, _ = make()
        st.admit("A", "p2pkh", "ip1", COIN)
        with self.assertRaises(S.Refused) as ctx:
            st.admit("B", "p2pkh", "ip1", COIN)
        self.assertEqual(ctx.exception.code, "ip_limited")
        st.admit("B", "p2pkh", "ip2", COIN)

    def test_daily_cap(self):
        st, clock, _ = make(per_address=100, per_ip=100, daily_cap_zat=3 * COIN)
        for i in range(3):
            st.admit(f"A{i}", "p2pkh", f"ip{i}", COIN)
        with self.assertRaises(S.Refused) as ctx:
            st.admit("A9", "p2pkh", "ip9", COIN)
        self.assertEqual(ctx.exception.code, "daily_cap")
        clock.t += DAY + 1
        st.admit("A9", "p2pkh", "ip9", COIN)

    def test_balance_and_queue_length(self):
        st, _, _ = make(per_address=100, per_ip=100, max_queue=2)
        st.admit("A", "p2pkh", "ip", COIN, available_zat=2 * COIN)
        with self.assertRaises(S.Refused) as ctx:
            st.admit("B", "p2pkh", "ip", 2 * COIN, available_zat=2 * COIN)
        self.assertEqual(ctx.exception.code, "empty")
        st.admit("B", "p2pkh", "ip", COIN, available_zat=2 * COIN)
        with self.assertRaises(S.Refused) as ctx:
            st.admit("C", "p2pkh", "ip", COIN)
        self.assertEqual(ctx.exception.code, "busy")

    def test_failed_requests_stop_counting(self):
        st, _, _ = make()
        rid = st.admit("A", "p2pkh", "ip1", COIN)
        st.take_batch(10)
        st.retry_or_fail([rid], "boom", max_attempts=1)
        self.assertEqual(st.get(rid)["status"], "failed")
        st.admit("A", "p2pkh", "ip1", COIN)

    def test_parallel_admission_never_passes_a_limit(self):
        # 100 threads ask at once for 50 distinct addresses from 10 networks: exactly one per network
        # gets through, and the cap of 5 coins is never exceeded.
        st, _, _ = make(daily_cap_zat=5 * COIN)
        results = []

        def ask(i):
            try:
                results.append(st.admit(f"A{i % 50}", "p2pkh", f"ip{i % 10}", COIN))
            except S.Refused as e:
                results.append(e.code)

        threads = [threading.Thread(target=ask, args=(i,)) for i in range(100)]
        for t in threads:
            t.start()
        for t in threads:
            t.join()
        admitted = [r for r in results if isinstance(r, int)]
        self.assertEqual(len(admitted), 5)
        self.assertEqual(st.stats()["window_paid_zat"], 5 * COIN)


class Queue(unittest.TestCase):
    def test_lifecycle(self):
        st, _, _ = make(per_address=10, per_ip=10)
        ids = [st.admit(f"A{i}", "p2pkh", "ip", COIN) for i in range(3)]
        batch = st.take_batch(2)
        self.assertEqual([r["id"] for r in batch], ids[:2])
        self.assertEqual([r["id"] for r in st.take_batch(5)], ids[2:])
        st.set_operation(ids[:2], "op-1")
        self.assertEqual([r["id"] for r in st.sending_with_operation()], ids[:2])
        st.mark_sent(ids[:2], "tx1")
        st.retry_or_fail(ids[2:], "insufficient funds", max_attempts=3)
        self.assertEqual(st.get(ids[2])["status"], "queued")
        self.assertEqual(st.unconfirmed_txids(), {"tx1": ids[:2]})
        st.mark_confirmed("tx1")
        self.assertEqual(st.unconfirmed_txids(), {})
        self.assertEqual(st.get(ids[0])["status"], "confirmed")
        self.assertEqual(st.stats()["counts"], {"confirmed": 2, "queued": 1})

    def test_restart_puts_interrupted_sends_in_doubt(self):
        # FC-28 (a): the process may have died after z_sendmany returned and before the operation id
        # was stored, so a "sending" row without an operation id is in doubt, not queued.
        st, clock, tmp = make(per_address=10, per_ip=10)
        a = st.admit("A", "p2pkh", "ip", COIN)
        b = st.admit("B", "p2pkh", "ip", COIN)
        st.take_batch(2)
        st.set_operation([b], "op-9")
        st2 = S.Store(os.path.join(tmp, "faucet.sqlite"), st.limits, clock=clock)
        self.assertEqual(st2.get(a)["status"], "unknown")
        self.assertEqual(st2.get(b)["status"], "sending")

    def test_purge_keeps_rows_that_count(self):
        st, clock, _ = make(per_address=10, per_ip=10)
        a = st.admit("A", "p2pkh", "ip", COIN)
        st.take_batch(1)
        st.mark_sent([a], "tx")
        st.mark_confirmed("tx")
        st.purge(0)
        self.assertIsNotNone(st.get(a))
        clock.t += DAY + 1
        st.purge(0)
        self.assertIsNone(st.get(a))


if __name__ == "__main__":
    unittest.main()
