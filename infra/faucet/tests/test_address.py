"""Tests for tcash_faucet.address: which addresses the faucet pays and refuses."""

import os
import sys
import unittest

sys.path.insert(0, os.path.join(os.path.dirname(__file__), ".."))

from tcash_faucet import address as A  # noqa: E402

# Pinned vectors from tools/tcash-keygen/src/tests.rs (one mnemonic, account 0, index 0), produced by
# librustzcash's TCASH encoders: the faucet's decoder must agree with them byte for byte.
TCASH_TESTNET_UA = (
    "tcutest195kth6hwqqek49nqr9kqwg9efcdmu38x0a3c07qwhlyn8y439jfmkc0mgzqzd2dp8ew20j3htrmwenmpdzksatruc0t9k7z"
    "wt3auhmgxals5serjm3tzsu2m950kpnfmhdxhjk5l6vh"
)
TCASH_MAINNET_UA = (
    "tcu1vzev48frqgdgza0xxu9jm8hz007pzv0k6dwskzxaufdatqug3fhvrmfxwp0naj4xuvdf0nherq05p8m3e3xzfcey62qzncqytcuk"
    "zcsvemxm70epqme6ju3sux9ry423uqw8u62zayw"
)
TCASH_REGTEST_UA = (
    "tcuregtest1zns5zj7wurlja7603dgkc3ak5gpfndpmea0ashx4c34en6n7xpv9z9qxsxtfzrxva6xju6nd54mgqntnkrk5fykpma67t"
    "m6yqyd9l75rrp863yu7d5adrm8klnwukm5u8h9v7kh9dpm"
)
TCASH_TESTNET_T = "TmR7C5o1UJjundrSnH2Z2wuy5Yu2xxsrY4W"
TCASH_MAINNET_T = "T1F7R25BrAKVQGHdqpn19a182XdGfgKdhgT"
# Zcash vectors from librustzcash test data.
ZCASH_MAINNET_UA = (
    "u1qpatys4zruk99pg59gcscrt7y6akvl9vrhcfyhm9yxvxz7h87q6n8cgrzzpe9zru68uq39uhmlpp5uefxu0su5uqyqfe5zp3tycn0ecl"
)
ZCASH_TESTNET_UA = (
    "utest10c5kutapazdnf8ztl3pu43nkfsjx89fy3uuff8tsmxm6s86j37pe7uz94z5jhkl49pqe8yz75rlsaygexk6jpaxwx0esjr8wm5ut7d5s"
)
ZCASH_SAPLING = "ztestsapling1n65uaftvs2g7075q2x2a04shfk066u3lldzxsrprfrqtzxnhc9ps73v4lhx4l9yfxj46sl0q90k"
ZCASH_T1 = "t1akrJKTy2zhHuNAiWiz42PUC21nUbeq8qv"
ZCASH_T2 = "t26mVucHnnapM6ZzpVdgu4gfJQAK99PwELJ"
TCASH_TESTNET_PQ = "tcpqtest1qxzwqad5w7g3x0ysgjqt0fpc6lx6rv6xnu2e6q4un33rtav6rhf3c5xd7lt"


def reprefix(taddr, prefix):
    """The same key hash as `taddr` under another network's version bytes."""
    return A.b58check_encode(bytes(prefix) + A.b58check_decode(taddr)[2:])


def unified(hrp, items):
    """Encodes a unified address from [(typecode, bytes)] (test helper)."""
    def compact(n):
        # Bitcoin CompactSize, as ZIP 316 uses for typecodes and lengths.
        if n < 0xFD:
            return bytes([n])
        if n <= 0xFFFF:
            return b"\xfd" + n.to_bytes(2, "little")
        return b"\xfe" + n.to_bytes(4, "little")

    raw = b"".join(compact(t) + compact(len(v)) + v for t, v in items) + hrp.encode().ljust(16, b"\x00")
    return A.bech32m_encode(hrp, A.f4jumble(raw))


class Primitives(unittest.TestCase):
    def test_f4jumble_round_trip(self):
        for n in (48, 64, 83, 128, 129, 200, 1000):
            m = bytes((i * 7 + n) % 256 for i in range(n))
            self.assertEqual(A.f4jumble_inv(A.f4jumble(m)), m)
            self.assertNotEqual(A.f4jumble(m), m)

    def test_f4jumble_librustzcash_vector(self):
        # The first F4Jumble test vector (librustzcash components/f4jumble/src/test_vectors.rs), 48 bytes.
        normal = bytes.fromhex(
            "5d7a8f739a2d9e945b0ce152a8049e294c4d6e66b164939daffa2ef6ee6921481cdd86b3cc4318d9614fc820905d042b"
        )
        jumbled = bytes.fromhex(
            "0304d029141b995da5387c125970673504d6c764d91ea6c082123770c7139ccd88ee27368cd0c0921a0444c8e5858d22"
        )
        self.assertEqual(A.f4jumble(normal), jumbled)
        self.assertEqual(A.f4jumble_inv(jumbled), normal)

    def test_keygen_vector_receivers(self):
        hrp, data, variant = A.bech32_decode(TCASH_TESTNET_UA)
        self.assertEqual((hrp, variant), ("tcutest", "bech32m"))
        codes = [t for t, _ in A.unified_receivers(hrp, data)]
        self.assertEqual(codes, [A.TYPECODE_P2PKH, A.TYPECODE_ORCHARD])
        # The UA's transparent receiver is the keygen vector's Tm… address.
        p2pkh = dict(A.unified_receivers(hrp, data))[A.TYPECODE_P2PKH]
        self.assertEqual(A.b58check_encode(bytes([0x0F, 0x12]) + p2pkh), TCASH_TESTNET_T)

    def test_base58_round_trip(self):
        payload = A.b58check_decode(TCASH_TESTNET_T)
        self.assertEqual(payload[:2], bytes([0x0F, 0x12]))
        self.assertEqual(A.b58check_encode(payload), TCASH_TESTNET_T)
        self.assertIsNone(A.b58check_decode(TCASH_TESTNET_T[:-1] + "X"))


class Pays(unittest.TestCase):
    def test_testnet_unified_with_ironwood(self):
        a = A.parse(TCASH_TESTNET_UA, "testnet")
        self.assertEqual(a.kind, "unified")
        self.assertTrue(a.is_shielded)
        self.assertIn("orchard", a.receivers)

    def test_uppercase_unified_is_normalised(self):
        self.assertEqual(A.parse(TCASH_TESTNET_UA.upper(), "testnet").text, TCASH_TESTNET_UA)

    def test_orchard_only_unified(self):
        ua = unified("tcutest", [(A.TYPECODE_ORCHARD, bytes(range(43)))])
        self.assertEqual(A.parse(ua, "testnet").receivers, ("orchard",))

    def test_unknown_receiver_alongside_orchard(self):
        ua = unified("tcutest", [(A.TYPECODE_ORCHARD, bytes(43)), (0x30, b"future")])
        self.assertEqual(A.parse(ua, "testnet").kind, "unified")

    def test_keygen_p39_unified_with_pq3_receiver(self):
        # tcash-keygen's default UA since P39: Ironwood + TCASH PQ3 (typecode 0x5450, 33 bytes). Paid via Ironwood.
        ua = unified("tcutest", [(A.TYPECODE_ORCHARD, bytes(43)), (A.TYPECODE_TCASH_PQ3, bytes([1]) + bytes(32))])
        a = A.parse(ua, "testnet")
        self.assertEqual(a.kind, "unified")
        self.assertIn("orchard", a.receivers)
        self.assertIn("tcash_pq3", a.receivers)

    def test_unknown_high_typecode_receiver_is_ignored(self):
        ua = unified("tcutest", [(A.TYPECODE_ORCHARD, bytes(43)), (0x1234, b"future")])
        self.assertEqual(A.parse(ua, "testnet").kind, "unified")

    def test_pq3_only_unified_has_no_ironwood_receiver(self):
        ua = unified("tcutest", [(A.TYPECODE_TCASH_PQ3, bytes([1]) + bytes(32))])
        with self.assertRaises(A.AddressError) as ctx:
            A.parse(ua, "testnet")
        self.assertEqual(ctx.exception.code, "no_ironwood_receiver")

    def test_pq3_receiver_with_the_wrong_length(self):
        ua = unified("tcutest", [(A.TYPECODE_ORCHARD, bytes(43)), (A.TYPECODE_TCASH_PQ3, bytes(32))])
        with self.assertRaises(A.AddressError) as ctx:
            A.parse(ua, "testnet")
        self.assertEqual(ctx.exception.code, "invalid")

    def test_must_understand_metadata_is_refused(self):
        ua = unified("tcutest", [(A.TYPECODE_ORCHARD, bytes(43)), (0xE0, b"x")])
        with self.assertRaises(A.AddressError) as ctx:
            A.parse(ua, "testnet")
        self.assertEqual(ctx.exception.code, "invalid")

    def test_pq3_testnet_address(self):
        # PQ3 (tcpq) address: Bech32m of alg byte 0x01 + 32-byte key hash; paid since P36 (WPQ-3).
        addr = A.bech32m_encode("tcpqtest", bytes([1]) + bytes(range(32)))
        a = A.parse(addr, "testnet")
        self.assertEqual(a.kind, "pq3")
        self.assertEqual(a.text, addr)
        self.assertEqual(A.parse(A.bech32m_encode("tcpqregtest", bytes([1]) + bytes(32)), "regtest").kind, "pq3")

    def test_pq3_bad_encodings(self):
        for bad in (
            A.bech32m_encode("tcpqtest", bytes([2]) + bytes(32)),  # unknown algorithm
            A.bech32m_encode("tcpqtest", bytes([1]) + bytes(31)),  # short key hash
        ):
            with self.assertRaises(A.AddressError) as ctx:
                A.parse(bad, "testnet")
            self.assertEqual(ctx.exception.code, "invalid")

    def test_pq3_only_canonical(self):
        # Audit CR-03, as librustzcash: only the exact encoding of the data. Non-zero padding, a surplus 5-bit
        # group and the uppercase form are refused (all checksum-valid).
        def from_values(hrp, values):
            polymod = A._polymod(A._hrp_expand(hrp) + values + [0] * 6) ^ A.BECH32M_CONST
            checksum = [(polymod >> 5 * (5 - i)) & 31 for i in range(6)]
            return hrp + "1" + "".join(A.BECH32_CHARSET[d] for d in values + checksum)

        data = bytes([1]) + bytes([0x42] * 32)
        values = A._convertbits(data, 8, 5, True)
        self.assertEqual(len(values), 53)
        canonical = from_values("tcpqtest", values)
        self.assertEqual(canonical, A.bech32m_encode("tcpqtest", data))
        self.assertEqual(A.parse(canonical, "testnet").text, canonical)
        padded = values[:-1] + [values[-1] | 1]
        for bad in (
            from_values("tcpqtest", padded),
            from_values("tcpqtest", values + [0]),
            from_values("tcpqtest", values + [1]),
            canonical.upper(),
        ):
            self.assertNotEqual(bad, canonical)
            with self.assertRaises(A.AddressError) as ctx:
                A.parse(bad, "testnet")
            self.assertEqual(ctx.exception.code, "invalid")
        # The Rust test vectors (librustzcash zcash_address tcash_tests, Mainnet, same data).
        self.assertEqual(
            A.bech32m_encode("tcpq", data), "tcpq1q9pyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyy8d4t0l"
        )
        for bad in (
            "tcpq1q9pyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpy96mp7jd",
            "tcpq1q9pyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyysjzgfpyyplt2gz0",
        ):
            self.assertIsNone(A.bech32_decode(bad))

    def test_pq3_other_networks(self):
        for hrp in ("tcpq", "tcpqregtest"):
            with self.assertRaises(A.AddressError) as ctx:
                A.parse(A.bech32m_encode(hrp, bytes([1]) + bytes(32)), "testnet")
            self.assertEqual(ctx.exception.code, "wrong_network")

    def test_transparent_p2pkh_and_p2sh(self):
        self.assertEqual(A.parse(TCASH_TESTNET_T, "testnet").kind, "p2pkh")
        t2 = reprefix(TCASH_TESTNET_T, [0x0E, 0xA7])
        self.assertTrue(t2.startswith("T2"), t2)
        self.assertEqual(A.parse(t2, "testnet").kind, "p2sh")
        self.assertEqual(A.parse("  " + TCASH_TESTNET_T + "\n", "testnet").text, TCASH_TESTNET_T)

    def test_regtest(self):
        self.assertEqual(A.parse(TCASH_REGTEST_UA, "regtest").kind, "unified")
        self.assertEqual(A.parse(TCASH_TESTNET_T, "regtest").kind, "p2pkh")


class Refuses(unittest.TestCase):
    def refused(self, text, code, network="testnet"):
        with self.assertRaises(A.AddressError) as ctx:
            A.parse(text, network)
        self.assertEqual(ctx.exception.code, code, str(ctx.exception))
        return str(ctx.exception)

    def test_zcash_addresses(self):
        self.assertIn("Zcash", self.refused(ZCASH_MAINNET_UA, "wrong_network"))
        self.assertIn("Zcash", self.refused(ZCASH_TESTNET_UA, "wrong_network"))
        self.assertIn("Zcash", self.refused(ZCASH_SAPLING, "wrong_network"))
        self.assertIn("Zcash", self.refused(ZCASH_T1, "wrong_network"))
        self.assertIn("Zcash", self.refused(ZCASH_T2, "wrong_network"))
        # A Zcash Testnet tm… address with the very key hash of a valid Tm… address.
        tm = reprefix(TCASH_TESTNET_T, [0x1D, 0x25])
        self.assertTrue(tm.startswith("tm"), tm)
        self.assertIn("Zcash", self.refused(tm, "wrong_network"))

    def test_zcash_ua_with_the_same_receivers(self):
        # The TCASH Testnet UA's receivers re-encoded as a Zcash Testnet UA.
        hrp, data, _ = A.bech32_decode(TCASH_TESTNET_UA)
        utest = unified("utest", A.unified_receivers(hrp, data))
        self.assertTrue(utest.startswith("utest1"))
        self.refused(utest, "wrong_network")

    def test_other_tcash_networks(self):
        self.assertIn("Mainnet", self.refused(TCASH_MAINNET_UA, "wrong_network"))
        self.assertIn("Mainnet", self.refused(TCASH_MAINNET_T, "wrong_network"))
        self.assertIn("Regtest", self.refused(TCASH_REGTEST_UA, "wrong_network"))
        self.assertIn("Testnet", self.refused(TCASH_TESTNET_UA, "wrong_network", network="regtest"))
        self.refused(reprefix(TCASH_TESTNET_T, [0x0E, 0xA9]), "wrong_network")

    def test_sapling_only_unified(self):
        ua = unified("tcutest", [(A.TYPECODE_SAPLING, bytes(43))])
        self.refused(ua, "no_ironwood_receiver")
        ua = unified("tcutest", [(A.TYPECODE_P2PKH, bytes(20)), (A.TYPECODE_SAPLING, bytes(43))])
        self.refused(ua, "no_ironwood_receiver")

    def test_tcash_sapling_and_tex(self):
        self.assertIn("not a supported TCASH address", self.refused(A.bech32m_encode("tcstest", bytes(43)), "unsupported_address"))
        self.refused(A.bech32m_encode("tctextest", bytes(20)), "tex_not_supported")

    def test_no_legacy_pool_names_in_user_facing_strings(self):
        # PLAN P53: no refusal code or message names a Zcash legacy pool, for every kind of refused address.
        legacy = ("sprout", "sapling", "orchard")
        refused = [
            unified("tcutest", [(A.TYPECODE_SAPLING, bytes(43))]),
            unified("tcutest", [(A.TYPECODE_P2PKH, bytes(20)), (A.TYPECODE_SAPLING, bytes(43))]),
            ZCASH_MAINNET_UA, ZCASH_TESTNET_UA, ZCASH_SAPLING, ZCASH_T1, ZCASH_T2,
            TCASH_MAINNET_UA, TCASH_MAINNET_T, TCASH_REGTEST_UA, "", "hello", "x" * 5000,
        ] + [A.bech32m_encode(hrp, bytes(43)) for hrp in A.FOREIGN_HRPS]
        for text in refused:
            with self.assertRaises(A.AddressError) as ctx:
                A.parse(text, "testnet")
            shown = (ctx.exception.code + " " + str(ctx.exception)).lower()
            for word in legacy:
                self.assertNotIn(word, shown, text)
        for what in A.FOREIGN_HRPS.values():
            for word in legacy:
                self.assertNotIn(word, what.lower())
        # The page and the other modules carry no such word at all (address.py keeps ZIP 316 identifiers).
        root = os.path.join(os.path.dirname(__file__), "..", "tcash_faucet")
        for name in ("static/index.html", "web.py", "payer.py", "store.py", "wallet.py", "config.py",
                     "captcha.py", "__main__.py"):
            with open(os.path.join(root, name), encoding="utf-8") as f:
                text = f.read().lower()
            for word in legacy:
                self.assertNotIn(word, text, name)

    def test_real_tcash_testnet_pq3_address_is_paid(self):
        # The real tcpqtest vector address was refused until tcash-wallet gained PQ3 sends (P36).
        self.assertEqual(A.parse(TCASH_TESTNET_PQ, "testnet").kind, "pq3")

    def test_malformed(self):
        self.refused("", "no_address")
        self.refused("   ", "no_address")
        self.refused("hello", "invalid")
        self.refused(TCASH_TESTNET_UA[:-1] + ("q" if TCASH_TESTNET_UA[-1] != "q" else "p"), "invalid")
        self.refused(TCASH_TESTNET_T[:-1] + "Z", "invalid")
        self.refused("x" * 5000, "invalid")
        # Mixed case is invalid bech32.
        self.refused(TCASH_TESTNET_UA[:20] + TCASH_TESTNET_UA[20:].upper(), "invalid")

    def test_malformed_unified(self):
        # Bad padding (another network's HRP inside), duplicates, out of order, wrong lengths.
        orchard = (A.TYPECODE_ORCHARD, bytes(43))
        raw = bytes([3, 43]) + bytes(43) + b"utest".ljust(16, b"\x00")
        self.refused(A.bech32m_encode("tcutest", A.f4jumble(raw)), "invalid")
        self.refused(unified("tcutest", [orchard, orchard]), "invalid")
        self.refused(unified("tcutest", [orchard, (A.TYPECODE_P2PKH, bytes(20))]), "invalid")
        self.refused(unified("tcutest", [(A.TYPECODE_ORCHARD, bytes(42))]), "invalid")
        self.refused(
            unified("tcutest", [(A.TYPECODE_P2PKH, bytes(20)), (A.TYPECODE_P2SH, bytes(20)), orchard]), "invalid"
        )
        self.refused(unified("tcutest", [orchard, (0xE0, bytes(4))]), "invalid")
        # Bech32 (not Bech32m) checksum.
        hrp, data, _ = A.bech32_decode(TCASH_TESTNET_UA)
        values = A._convertbits(data, 8, 5, True)
        polymod = A._polymod(A._hrp_expand(hrp) + values + [0] * 6) ^ A.BECH32_CONST
        bech32 = hrp + "1" + "".join(A.BECH32_CHARSET[d] for d in values + [(polymod >> 5 * (5 - i)) & 31 for i in range(6)])
        self.refused(bech32, "invalid")


if __name__ == "__main__":
    unittest.main()
