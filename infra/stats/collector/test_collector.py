"""Tests for tcash-stats-collector.py: the stats.json it builds (schema: worker/src/validate.js).

Run: python3 -m unittest discover -s infra/stats/collector
"""

import importlib.util
import json
import os
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("collector", os.path.join(HERE, "tcash-stats-collector.py"))
collector = importlib.util.module_from_spec(spec)
spec.loader.exec_module(collector)

HASH = "ab" * 32


def fake_rpc(method, params=None):
    # zebrad's getblockchaininfo reports every value pool, the inherited Zcash ones included.
    pools = [("transparent", 1_041_666_665), ("sprout", 0), ("sapling", 0), ("orchard", 0), ("lockbox", 0),
             ("ironwood", 416_666_666)]
    return {
        "getblockchaininfo": {
            "difficulty": 1.5,
            "chainSupply": {"chainValueZat": 1_458_333_331},
            "valuePools": [{"id": i, "chainValueZat": v} for i, v in pools],
            "nsmValueBalance": {"chainValueZat": 7},
        },
        "getblockcount": 7,
        "getblock": {"height": 7, "hash": HASH, "time": 1_796_304_456},
        "getnetworksolps": 8,
        "getblocksubsidy": {"miner": 2.08333333},
    }[method]


class Collect(unittest.TestCase):
    def test_pools_are_tcash_pools_only(self):
        # PLAN P53: the file names TCASH's pools only (the Worker accepts it without `orchard`, P53-3).
        with tempfile.TemporaryDirectory() as d:
            history = collector.History(os.path.join(d, "history.json"), 300, 86_400)
            stats = collector.collect(fake_rpc, "testnet", HASH, history, HASH, None)
        self.assertEqual(
            stats["pools"],
            {"transparent": "10.41666665", "ironwood": "4.16666666", "nsm": "0.00000007"},
        )
        text = json.dumps(stats).lower()
        for word in ("sprout", "sapling", "orchard"):
            self.assertNotIn(word, text)

    def test_matches_the_worker_fixture_shape(self):
        with open(os.path.join(HERE, "..", "worker", "test", "fixtures", "stats.json"), encoding="utf-8") as f:
            fixture = json.load(f)
        with tempfile.TemporaryDirectory() as d:
            history = collector.History(os.path.join(d, "history.json"), 300, 86_400)
            stats = collector.collect(fake_rpc, "testnet", HASH, history, HASH, 1_796_304_458)
        self.assertEqual(sorted(stats), sorted(fixture))
        self.assertEqual(sorted(stats["pools"]), sorted(fixture["pools"]))


if __name__ == "__main__":
    unittest.main()
