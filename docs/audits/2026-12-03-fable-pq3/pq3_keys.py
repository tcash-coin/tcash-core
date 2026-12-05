"""Independent check of the TCASH PQ3 key-derivation vectors (PLAN-PQ3-SPEC section 9).

Written from the ZIP 32 text (registered key derivation) and FIPS 205 (SLH-DSA-SHA2-128s
key generation), not from the Rust code. Standard library only.
"""
import hashlib
import struct


def b2b512(person, data):
    return hashlib.blake2b(data, digest_size=64, person=person).digest()


def prf_expand(sk, t):
    return b2b512(b"Zcash_ExpandSeed", sk + t)


def ckdh_reg(sk, c, i, tag=b""):
    assert i >= 1 << 31
    out = prf_expand(c, b"\xac" + sk + struct.pack("<I", i) + tag)  # lead 0, empty tag
    return out[:32], out[32:]


def registered(context, seed, zip_number, subpath):
    ikm = bytes([len(context)]) + context + bytes([len(seed)]) + seed
    i = b2b512(b"ZIPRegistered_KD", ikm)
    sk, c = i[:32], i[32:]
    sk, c = ckdh_reg(sk, c, zip_number + (1 << 31))
    for index in subpath:
        sk, c = ckdh_reg(sk, c, index + (1 << 31))
    return sk


# FIPS 205, SLH-DSA-SHA2-128s: n=16, h=63, d=7, h'=9, lg_w=4, len=35.
N, D, HP, W, LEN = 16, 7, 9, 16, 35
WOTS_HASH, WOTS_PK, TREE, WOTS_PRF = 0, 1, 2, 5


def adrs(layer, tree, typ, w1=0, w2=0, w3=0):
    # Compressed address: layer (1) || tree (8) || type (1) || three 4-byte words.
    return bytes([layer]) + tree.to_bytes(8, "big") + bytes([typ]) + struct.pack(">III", w1, w2, w3)


def h(pk_seed, a, m):
    return hashlib.sha256(pk_seed + bytes(64 - N) + a + m).digest()[:N]


def wots_pk(sk_seed, pk_seed, layer, tree, keypair):
    tmp = b""
    for i in range(LEN):
        x = h(pk_seed, adrs(layer, tree, WOTS_PRF, keypair, i, 0), sk_seed)
        for j in range(W - 1):
            x = h(pk_seed, adrs(layer, tree, WOTS_HASH, keypair, i, j), x)
        tmp += x
    return h(pk_seed, adrs(layer, tree, WOTS_PK, keypair, 0, 0), tmp)


def xmss_node(sk_seed, pk_seed, i, z, layer, tree):
    if z == 0:
        return wots_pk(sk_seed, pk_seed, layer, tree, i)
    left = xmss_node(sk_seed, pk_seed, 2 * i, z - 1, layer, tree)
    right = xmss_node(sk_seed, pk_seed, 2 * i + 1, z - 1, layer, tree)
    return h(pk_seed, adrs(layer, tree, TREE, 0, z, i), left + right)


def slh_public_key(sk_seed, pk_seed):
    return pk_seed + xmss_node(sk_seed, pk_seed, 0, HP, D - 1, 0)


CHARSET = "qpzry9x8gf2tvdw0s3jn54khce6mua7l"


def bech32m(hrp, data):
    def polymod(values):
        gen = [0x3B6A57B2, 0x26508E6D, 0x1EA119FA, 0x3D4233DD, 0x2A1462B3]
        chk = 1
        for v in values:
            b = chk >> 25
            chk = (chk & 0x1FFFFFF) << 5 ^ v
            for i in range(5):
                chk ^= gen[i] if ((b >> i) & 1) else 0
        return chk

    acc, bits, five = 0, 0, []
    for byte in data:
        acc = (acc << 8) | byte
        bits += 8
        while bits >= 5:
            bits -= 5
            five.append((acc >> bits) & 31)
    if bits:
        five.append((acc << (5 - bits)) & 31)
    exp = [ord(x) >> 5 for x in hrp] + [0] + [ord(x) & 31 for x in hrp]
    pm = polymod(exp + five + [0] * 6) ^ 0x2BC830A3
    return hrp + "1" + "".join(CHARSET[d] for d in five + [(pm >> 5 * (5 - i)) & 31 for i in range(6)])


def derive(seed, coin_type, account, index):
    k = registered(b"TCASH PQ3 SLH-DSA", seed, 21584, [coin_type, account, index])
    e = prf_expand(k, b"\x00")
    sk_seed, _sk_prf, pk_seed = e[:16], e[16:32], e[32:48]
    pk = slh_public_key(sk_seed, pk_seed)
    kh = hashlib.blake2b(b"\x01" + pk, digest_size=32, person=b"TcashPQ3_KeyHash").digest()
    return pk, kh


# Pinned in librustzcash/zcash_transparent/src/pq.rs (key_derivation_tests::VECTORS).
VECTORS = [
    (1034, 0, 0, "3ee5f224821f57a8c7eb71715fa94551399ee8a00b29ed4860d20c4e140cfa98",
     "48ec0634192c907599b8a73d62258db0b77a6886859aa05b0e894025e23861c5"),
    (1034, 0, 1, "b914bc8aa61ee1d505a94a39b76d02478013aca79e255e9e9c1eb1e1dd343371",
     "669604d338ae392ec052e5cdf33ba048d849db41e7b3c36b9ed25c8fa000cb4c"),
    (1034, 1, 0, "a65b38da25aaff244100856f9cb7b124f14d8a7c75249b11ccab45ef61d6e8aa",
     "2b499770447a3f711fc9e54aaab275704f4d93ea3f4c885ca09ba03160ee50d3"),
    (1, 0, 0, "c77ac70ac6868b463cfa8d748290a06387f0caaffd32565e9ac901e455fe2087",
     "84e075b47791133c904480b7a438d7cda1b3469f159d02bc9c6235f59a1dd31c"),
]
# Pinned in zebra/zebra-chain/src/transaction/tests/tcash_pq.rs.
ADDRESSES = {
    ("tcpq", 0): "tcpq1q9ywcp35rykfqavehznn6c393kctw7ngs6ze4gzmp6y5qf0z8psu2yz7vm7",
    ("tcpqtest", 3): "tcpqtest1qxzwqad5w7g3x0ysgjqt0fpc6lx6rv6xnu2e6q4un33rtav6rhf3c5xd7lt",
    ("tcpqregtest", 3): "tcpqregtest1qxzwqad5w7g3x0ysgjqt0fpc6lx6rv6xnu2e6q4un33rtav6rhf3cmj7quk",
}

if __name__ == "__main__":
    seed = bytes(range(32))
    ok = True
    results = []
    for coin, account, index, pk_hex, kh_hex in VECTORS:
        pk, kh = derive(seed, coin, account, index)
        match = pk.hex() == pk_hex and kh.hex() == kh_hex
        ok &= match
        results.append(kh)
        print(f"coin {coin} account {account} index {index}: {'MATCH' if match else 'MISMATCH'}")
        if not match:
            print("  pk ", pk.hex(), "\n  kh ", kh.hex())
    for (hrp, v), expected in ADDRESSES.items():
        got = bech32m(hrp, b"\x01" + results[v])
        match = got == expected
        ok &= match
        print(f"{hrp}: {'MATCH' if match else 'MISMATCH ' + got} ({len(got)} chars)")
    print("ALL MATCH" if ok else "FAILED")
