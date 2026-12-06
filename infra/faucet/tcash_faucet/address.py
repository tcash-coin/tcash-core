"""Which addresses the faucet pays (infra/faucet/README.md, "Addresses").

The faucet pays exactly two kinds of address of its own TCASH network:

- a unified address (`tcutest1…` on TCASH Testnet) with an Orchard receiver. On TCASH the Orchard
  receiver is paid into the Ironwood pool (CHANGES ZL4, Z8). A unified address without one (for
  example Sapling-only) is refused: TCASH has no Sapling pool (Z5).
- a transparent address (`Tm…` P2PKH or `T2…` P2SH).
- a post-quantum transparent (PQ3) address of the faucet's network (`tcpqtest1…`), paid since `tcash-wallet` gained
  PQ3 support (PLAN P36, CHANGES WPQ-3).

Everything else is refused with a reason: every Zcash address (`tm…`, `t1…`, `utest1…`, `u1…`,
`ztestsapling1…`, …), addresses of the other TCASH networks (Mainnet `T1…`/`tcu1…`), TCASH Sapling
addresses, TEX addresses (`tctextest1…`: ZIP 320 requires transparent-only inputs, and the faucet
pays from Ironwood), and other networks' post-quantum addresses (`tcpq1…`, `tcpqregtest1…`).

This check runs before anything is queued. The wallet checks every recipient again when it builds
the transaction (ZL4), so this module is the faucet's first line, not its only one.

TCASH Testnet and TCASH Regtest share their transparent prefixes, as Zcash's Testnet and Regtest do,
so a `Tm…` address is valid on both; only the unified address prefix differs.
"""

import hashlib

# --- Network constants (librustzcash components/zcash_protocol/src/constants/*.rs) ---------------

# Base58Check version bytes of transparent addresses: (prefix bytes) -> (network, kind).
TRANSPARENT_PREFIXES = {
    bytes([0x0F, 0x12]): ("tcash-testnet-or-regtest", "p2pkh"),  # Tm…
    bytes([0x0E, 0xA7]): ("tcash-testnet-or-regtest", "p2sh"),  # T2…
    bytes([0x0E, 0xA4]): ("tcash-mainnet", "p2pkh"),  # T1…
    bytes([0x0E, 0xA9]): ("tcash-mainnet", "p2sh"),  # T3…
    bytes([0x1C, 0xB8]): ("zcash-mainnet", "p2pkh"),  # t1…
    bytes([0x1C, 0xBD]): ("zcash-mainnet", "p2sh"),  # t3…
    bytes([0x1D, 0x25]): ("zcash-testnet-or-regtest", "p2pkh"),  # tm…
    bytes([0x1C, 0xBA]): ("zcash-testnet-or-regtest", "p2sh"),  # t2…
}

# The faucet's networks: the unified address HRP and the transparent "network" above.
NETWORKS = {
    "testnet": {"name": "TCASH Testnet", "ua_hrp": "tcutest", "pq_hrp": "tcpqtest", "transparent": "tcash-testnet-or-regtest"},
    "regtest": {"name": "TCASH Regtest", "ua_hrp": "tcuregtest", "pq_hrp": "tcpqregtest", "transparent": "tcash-testnet-or-regtest"},
}

# Bech32(m) HRPs the faucet recognises only to give a precise refusal.
FOREIGN_HRPS = {
    # TCASH unified addresses of the other networks
    "tcu": "a TCASH Mainnet unified address",
    "tcutest": "a TCASH Testnet unified address",
    "tcuregtest": "a TCASH Regtest unified address",
    # TCASH legacy-prefix addresses (`tcs…`, inherited, never paid: P53)
    "tcs": "not a supported TCASH address",
    "tcstest": "not a supported TCASH address",
    "tcsregtest": "not a supported TCASH address",
    # TCASH TEX
    "tctex": "a TEX address",
    "tctextest": "a TEX address",
    "tctexregtest": "a TEX address",
    # TCASH post-quantum transparent (PQ3)
    "tcpq": "a post-quantum (tcpq) address",
    "tcpqtest": "a post-quantum (tcpq) address",
    "tcpqregtest": "a post-quantum (tcpq) address",
    # Zcash
    "u": "a Zcash address",
    "utest": "a Zcash address",
    "uregtest": "a Zcash address",
    "zs": "a Zcash address",
    "ztestsapling": "a Zcash address",
    "zregtestsapling": "a Zcash address",
    "tex": "a Zcash address",
    "textest": "a Zcash address",
    "texregtest": "a Zcash address",
}

# ZIP 316 typecodes.
TYPECODE_P2PKH, TYPECODE_P2SH, TYPECODE_SAPLING, TYPECODE_ORCHARD = 0, 1, 2, 3
# TCASH's PQ3 (post-quantum transparent) receiver: algorithm byte + 32-byte key hash (PLAN-PQ3-SPEC §4). tcash-keygen
# puts it in its default unified address (PLAN P39). The faucet doesn't pay it (tcash-wallet can't send to PQ3 yet),
# but a unified address that carries it alongside an Ironwood receiver is valid and paid through Ironwood.
TYPECODE_TCASH_PQ3 = 0x5450
PQ3_ADDRESS_DATA_LENGTH = 33
PQ3_ALG_SLH_DSA_SHA2_128S = 0x01
RECEIVER_LENGTHS = {TYPECODE_P2PKH: 20, TYPECODE_P2SH: 20, TYPECODE_SAPLING: 43, TYPECODE_ORCHARD: 43,
                    TYPECODE_TCASH_PQ3: 33}
RECEIVER_NAMES = {TYPECODE_P2PKH: "p2pkh", TYPECODE_P2SH: "p2sh", TYPECODE_SAPLING: "sapling", TYPECODE_ORCHARD: "orchard",
                  TYPECODE_TCASH_PQ3: "tcash_pq3"}

MAX_ADDRESS_LENGTH = 1000  # far above any real unified address; bounds the work per request


class AddressError(ValueError):
    """An address the faucet does not pay. `code` is stable (JSON API), `str()` is for people."""

    def __init__(self, code, message):
        super().__init__(message)
        self.code = code


class Address:
    """A payable address: `kind` is "unified", "p2pkh" or "p2sh"."""

    def __init__(self, text, kind, receivers=()):
        self.text = text
        self.kind = kind
        self.receivers = tuple(receivers)

    @property
    def is_shielded(self):
        return self.kind == "unified"

    def __repr__(self):
        return f"Address({self.kind}, {self.text[:16]}…)"


# --- Base58Check ---------------------------------------------------------------------------------

B58_ALPHABET = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"
B58_INDEX = {c: i for i, c in enumerate(B58_ALPHABET)}


def b58check_decode(text):
    """Returns the payload (version bytes included) of a Base58Check string, or None."""
    if not text or any(c not in B58_INDEX for c in text):
        return None
    n = 0
    for c in text:
        n = n * 58 + B58_INDEX[c]
    raw = n.to_bytes((n.bit_length() + 7) // 8, "big") if n else b""
    raw = b"\x00" * (len(text) - len(text.lstrip("1"))) + raw
    if len(raw) < 5:
        return None
    payload, checksum = raw[:-4], raw[-4:]
    if hashlib.sha256(hashlib.sha256(payload).digest()).digest()[:4] != checksum:
        return None
    return payload


def b58check_encode(payload):
    """Base58Check encoding (used by the tests to build addresses of other networks)."""
    raw = payload + hashlib.sha256(hashlib.sha256(payload).digest()).digest()[:4]
    n = int.from_bytes(raw, "big")
    out = ""
    while n:
        n, r = divmod(n, 58)
        out = B58_ALPHABET[r] + out
    return "1" * (len(raw) - len(raw.lstrip(b"\x00"))) + out


# --- Bech32m (BIP 350), without BIP 173's 90-character limit (ZIP 316) ----------------------------

BECH32_CHARSET = "qpzry9x8gf2tvdw0s3jn54khce6mua7l"
BECH32M_CONST = 0x2BC830A3
BECH32_CONST = 1


def _polymod(values):
    gen = (0x3B6A57B2, 0x26508E6D, 0x1EA119FA, 0x3D4233DD, 0x2A1462B3)
    chk = 1
    for v in values:
        top = chk >> 25
        chk = (chk & 0x1FFFFFF) << 5 ^ v
        for i in range(5):
            chk ^= gen[i] if ((top >> i) & 1) else 0
    return chk


def _hrp_expand(hrp):
    return [ord(c) >> 5 for c in hrp] + [0] + [ord(c) & 31 for c in hrp]


def _convertbits(data, frombits, tobits, pad):
    acc = bits = 0
    out = []
    maxv = (1 << tobits) - 1
    for value in data:
        acc = (acc << frombits) | value
        bits += frombits
        while bits >= tobits:
            bits -= tobits
            out.append((acc >> bits) & maxv)
    if pad:
        if bits:
            out.append((acc << (tobits - bits)) & maxv)
    elif bits >= frombits or ((acc << (tobits - bits)) & maxv):
        return None
    return out


def bech32_decode(text):
    """Returns (hrp, data bytes, variant) with variant "bech32m" or "bech32", or None."""
    if text.lower() != text and text.upper() != text:
        return None
    text = text.lower()
    pos = text.rfind("1")
    if pos < 1 or pos + 7 > len(text):
        return None
    hrp, rest = text[:pos], text[pos + 1 :]
    if any(ord(c) < 33 or ord(c) > 126 for c in hrp) or any(c not in BECH32_CHARSET for c in rest):
        return None
    values = [BECH32_CHARSET.index(c) for c in rest]
    check = _polymod(_hrp_expand(hrp) + values)
    variant = {BECH32M_CONST: "bech32m", BECH32_CONST: "bech32"}.get(check)
    if variant is None:
        return None
    data = _convertbits(values[:-6], 5, 8, False)
    if data is None:
        return None
    return hrp, bytes(data), variant


def bech32m_encode(hrp, data):
    """Bech32m encoding (used by the tests)."""
    values = _convertbits(data, 8, 5, True)
    polymod = _polymod(_hrp_expand(hrp) + values + [0] * 6) ^ BECH32M_CONST
    checksum = [(polymod >> 5 * (5 - i)) & 31 for i in range(6)]
    return hrp + "1" + "".join(BECH32_CHARSET[d] for d in values + checksum)


# --- F4Jumble (ZIP 316) ---------------------------------------------------------------------------


def _xor(a, b):
    return bytes(x ^ y for x, y in zip(a, b))


def _h(i, u, length):
    return hashlib.blake2b(u, digest_size=length, person=b"UA_F4Jumble_H" + bytes([i, 0, 0])).digest()


def _g(i, u, length):
    out = b""
    j = 0
    while len(out) < length:
        out += hashlib.blake2b(u, digest_size=64, person=b"UA_F4Jumble_G" + bytes([i]) + j.to_bytes(2, "little")).digest()
        j += 1
    return out[:length]


def _split(m):
    if not 48 <= len(m) <= 4194368:
        raise ValueError("F4Jumble input length out of range")
    left = min(64, len(m) // 2)
    return m[:left], m[left:]


def f4jumble(m):
    a, b = _split(m)
    x = _xor(b, _g(0, a, len(b)))
    y = _xor(a, _h(0, x, len(a)))
    d = _xor(x, _g(1, y, len(x)))
    c = _xor(y, _h(1, d, len(y)))
    return c + d


def f4jumble_inv(m):
    c, d = _split(m)
    y = _xor(c, _h(1, d, len(c)))
    x = _xor(d, _g(1, y, len(d)))
    a = _xor(y, _h(0, x, len(y)))
    b = _xor(x, _g(0, a, len(x)))
    return a + b


# The largest typecode ZIP 316 allows.
MAX_TYPECODE = 0x02000000


def _compact_size(data, pos):
    if pos >= len(data):
        raise ValueError("truncated")
    first = data[pos]
    if first < 0xFD:
        return first, pos + 1
    width = {0xFD: 2, 0xFE: 4, 0xFF: 8}[first]
    if pos + 1 + width > len(data):
        raise ValueError("truncated")
    value = int.from_bytes(data[pos + 1 : pos + 1 + width], "little")
    if value < {2: 0xFD, 4: 0x10000, 8: 0x100000000}[width]:
        raise ValueError("non-canonical compact size")
    return value, pos + 1 + width


def unified_receivers(hrp, data):
    """Parses a unified address's jumbled bytes into [(typecode, bytes)] (ZIP 316 rules)."""
    raw = f4jumble_inv(data)
    padding = hrp.encode().ljust(16, b"\x00")
    if len(hrp) > 16 or raw[-16:] != padding:
        raise ValueError("bad padding")
    raw = raw[:-16]
    items, pos, last = [], 0, -1
    while pos < len(raw):
        typecode, pos = _compact_size(raw, pos)
        length, pos = _compact_size(raw, pos)
        if pos + length > len(raw):
            raise ValueError("truncated item")
        value, pos = raw[pos : pos + length], pos + length
        if typecode <= last:
            raise ValueError("items are not in ascending typecode order")
        if typecode > MAX_TYPECODE:
            # ZIP 316: typecodes are at most 0x02000000; the wallet refuses larger ones, which
            # would make every batch with this address fail (audit FC-28 h).
            raise ValueError(f"typecode {typecode:#x} is above ZIP 316's maximum")
        last = typecode
        if typecode in RECEIVER_LENGTHS and length != RECEIVER_LENGTHS[typecode]:
            raise ValueError("receiver has the wrong length")
        if 0xE0 <= typecode <= 0xFC:
            # "Must understand" metadata (ZIP 316 revision 1). Other unknown typecodes, including receivers above
            # 0xFC such as TCASH's PQ3 receiver (0x5450), are ignored as ZIP 316 requires (T19 fix).
            raise ValueError(f"unsupported typecode {typecode:#x}")
        items.append((typecode, value))
    codes = [t for t, _ in items]
    if TYPECODE_P2PKH in codes and TYPECODE_P2SH in codes:
        raise ValueError("both P2PKH and P2SH receivers")
    if not any(t < 0xC0 or t > 0xFC for t in codes):
        raise ValueError("no receiver")
    return items


# --- The faucet's check ---------------------------------------------------------------------------


def parse(text, network):
    """Returns the `Address` the faucet will pay on `network` ("testnet" or "regtest"), or raises
    `AddressError` saying why it won't."""
    net = NETWORKS[network]
    text = (text or "").strip()
    if not text:
        raise AddressError("no_address", "Enter an address.")
    if len(text) > MAX_ADDRESS_LENGTH:
        raise AddressError("invalid", "That is not a valid address.")

    payload = b58check_decode(text)
    if payload is not None:
        prefix, body = payload[:2], payload[2:]
        known = TRANSPARENT_PREFIXES.get(prefix)
        if known is None or len(body) != 20:
            raise AddressError("wrong_network", f"Only {net['name']} addresses can receive coins from this faucet.")
        address_network, kind = known
        if address_network != net["transparent"]:
            what = "a Zcash address" if address_network.startswith("zcash") else "a TCASH Mainnet address"
            raise AddressError("wrong_network", f"That is {what}. This faucet pays {net['name']} addresses only.")
        return Address(text, kind)

    decoded = bech32_decode(text)
    if decoded is None:
        raise AddressError("invalid", "That is not a valid address.")
    hrp, data, variant = decoded
    if hrp == net["ua_hrp"]:
        if variant != "bech32m":
            raise AddressError("invalid", "That is not a valid address.")
        try:
            items = unified_receivers(hrp, data)
        except ValueError:
            raise AddressError("invalid", "That is not a valid unified address.") from None
        codes = [t for t, _ in items]
        if TYPECODE_ORCHARD not in codes:
            raise AddressError(
                "no_ironwood_receiver",
                "That unified address has no Ironwood receiver. Use a unified address with an Ironwood receiver, "
                "or a transparent (tcpq or Tm) address.",
            )
        return Address(text.lower(), "unified", [RECEIVER_NAMES.get(t, f"unknown-{t}") for t in codes])

    if hrp == net["pq_hrp"]:
        # TCASH post-quantum transparent (PQ3) address: Bech32m, algorithm byte 0x01 (SLH-DSA-SHA2-128s) + 32-byte
        # key hash (PLAN-PQ3-SPEC §4). tcash-wallet can pay it since P36 (CHANGES WPQ-3).
        # Canonical form only, as librustzcash decodes it (PLAN-PQ3-SPEC §8, audit CR-03): lowercase (an
        # uppercase tcpq address is refused, not normalised) and zero padding (bech32_decode is strict).
        if (
            variant != "bech32m"
            or text != text.lower()
            or len(data) != PQ3_ADDRESS_DATA_LENGTH
            or data[0] != PQ3_ALG_SLH_DSA_SHA2_128S
        ):
            raise AddressError("invalid", "That is not a valid post-quantum (tcpq) address.")
        return Address(text, "pq3")

    what = FOREIGN_HRPS.get(hrp)
    if what is None:
        raise AddressError("invalid", "That is not a valid address.")
    if hrp.startswith("tctex"):
        raise AddressError(
            "tex_not_supported",
            "TEX addresses only accept transparent funds, and this faucet pays from Ironwood. Use the "
            "transparent address the TEX address encodes, or a unified address.",
        )
    if hrp.startswith("tcs"):
        raise AddressError(
            "unsupported_address",
            "That is not a supported TCASH address. Use a unified address with an Ironwood receiver, "
            "or a transparent (tcpq or Tm) address.",
        )
    raise AddressError("wrong_network", f"That is {what}. This faucet pays {net['name']} addresses only.")
