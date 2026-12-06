#!/usr/bin/env python3
"""Generate TCASH Testnet's checkpoint list (audit T5, CHANGES T5-CKPT).

Prints `<height> <hash>` lines, the format of Zebra's checkpoint files, to stdout. The output replaces
`zebra/zebra-chain/src/parameters/checkpoint/tcash-test-checkpoints.txt`.

Checkpoints are chosen exactly as upstream's `zebra-checkpoints` tool chooses them
(`zebra/zebra-utils/src/bin/zebra-checkpoints/main.rs`): genesis, then a block whenever the bytes since the last
checkpoint reach MAX_CHECKPOINT_BYTE_COUNT or the height gap reaches MAX_CHECKPOINT_HEIGHT_GAP
(`zebra-node-services/src/constants.rs`), over the blocks strictly below `tip - MAX_BLOCK_REORG_HEIGHT` (1,000), so
no reorg-able block is ever checkpointed.

Unlike `zebra-checkpoints`, it fetches every block from genesis up and checks the chain before printing anything:
heights are contiguous, block 0 is TCASH Testnet's genesis, and each block's previous-block hash is the hash of the
block below it. Any failure exits non-zero with no output.

Sources:
  --rpc URL       a local, fully synced zebrad's JSON-RPC (preferred for releases: our own node validated every
                  block). Uses `getblockchaininfo` and `getblock <h> 1` (falling back to `getblock <h> 0` for the
                  size). With cookie authentication, pass --cookie <path to .cookie>.
  --explorer URL  the public explorer API, e.g. https://explorer.tcash.one/testnet/api/v2 (`/blocks` pages for the
                  tip, `/block/{h}` per block for hash, size and previous hash).

  --compare FILE  after generating, check FILE against the new list: every checkpoint in FILE must be in the new
                  list with the same hash. Use it to cross-check the committed file against our own node.

Release step (release/RELEASING.md): regenerate from our own synced node with --rpc, and compare with the explorer:
  tools/tcash-testnet-checkpoints.py --rpc http://127.0.0.1:18532 --cookie <cache_dir>/.cookie > /tmp/node.txt
  tools/tcash-testnet-checkpoints.py --explorer https://explorer.tcash.one/testnet/api/v2 --compare /tmp/node.txt

curl does the HTTP (the explorer's proxy refuses Python's default client).
"""

import argparse
import concurrent.futures
import json
import subprocess
import sys

TCASH_TESTNET_GENESIS = "01b75ead243807526a8a7fd722bef3a50dc00992ae79169d42b05e063d2c0ac0"
# zebra-chain/src/parameters/constants.rs
MAX_BLOCK_REORG_HEIGHT = 1000
# zebra-chain/src/parameters/checkpoint/constants.rs (re-exported by zebra-node-services)
MAX_CHECKPOINT_HEIGHT_GAP = 400
MAX_CHECKPOINT_BYTE_COUNT = 32 * 1024 * 1024


def die(msg):
    print(f"error: {msg}", file=sys.stderr)
    sys.exit(1)


def curl(args, data=None):
    cmd = ["curl", "-fsS", "--retry", "5", "--retry-all-errors", "--max-time", "60"] + args
    out = subprocess.run(cmd, input=data, capture_output=True, text=True)
    if out.returncode != 0:
        raise RuntimeError(f"curl {' '.join(args)}: {out.stderr.strip()}")
    return json.loads(out.stdout)


class Rpc:
    def __init__(self, url, cookie):
        self.url = url
        self.auth = []
        if cookie:
            with open(cookie) as f:
                self.auth = ["-u", f.read().strip()]

    def call(self, method, params):
        body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params})
        resp = curl(self.auth + ["-H", "content-type: application/json", "--data-binary", "@-", self.url], body)
        if resp.get("error"):
            raise RuntimeError(f"{method}: {resp['error']}")
        return resp["result"]

    def tip(self):
        return int(self.call("getblockchaininfo", [])["blocks"])

    def block(self, height):
        b = self.call("getblock", [str(height), 1])
        size = b.get("size")
        if size is None:
            size = len(self.call("getblock", [str(height), 0])) // 2
        return int(b["height"]), b["hash"], int(size), b.get("previousblockhash")


class Explorer:
    def __init__(self, url):
        self.url = url.rstrip("/")

    def tip(self):
        return int(curl([f"{self.url}/blocks?limit=1"])["blocks"][0]["height"])

    def block(self, height):
        b = curl([f"{self.url}/block/{height}"])
        return int(b["height"]), b["hash"], int(b["size"]), b.get("previous_block_hash")


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    src = p.add_mutually_exclusive_group(required=True)
    src.add_argument("--rpc", metavar="URL")
    src.add_argument("--explorer", metavar="URL")
    p.add_argument("--cookie", metavar="PATH", help="zebrad RPC cookie file (with --rpc)")
    p.add_argument("--jobs", type=int, default=8, help="parallel requests (default 8)")
    p.add_argument("--compare", metavar="FILE", help="checkpoint file that must agree with the generated list")
    args = p.parse_args()

    source = Rpc(args.rpc, args.cookie) if args.rpc else Explorer(args.explorer)
    tip = source.tip()
    height_limit = tip - MAX_BLOCK_REORG_HEIGHT
    if height_limit <= 0:
        die(f"tip {tip}: checkpoint generation needs more than {MAX_BLOCK_REORG_HEIGHT} blocks")
    print(f"tip {tip}; checkpointing heights 0..{height_limit - 1}", file=sys.stderr)

    with concurrent.futures.ThreadPoolExecutor(max_workers=args.jobs) as pool:
        try:
            blocks = list(pool.map(source.block, range(height_limit)))
        except RuntimeError as err:
            die(str(err))

    # Check the chain links before choosing anything.
    for expected_height, (height, hash_, _, prev) in enumerate(blocks):
        if height != expected_height:
            die(f"asked for block {expected_height}, got {height}")
        if height == 0:
            if hash_ != TCASH_TESTNET_GENESIS:
                die(f"block 0 is {hash_}, not TCASH Testnet's genesis {TCASH_TESTNET_GENESIS}")
        elif prev != blocks[height - 1][1]:
            die(f"block {height} ({hash_}) links to {prev}, not block {height - 1} ({blocks[height - 1][1]})")
    print(f"chain links verified for {len(blocks)} blocks", file=sys.stderr)

    # The same selection as `zebra-checkpoints`.
    checkpoints = []
    cumulative_bytes = 0
    last_checkpoint_height = 0
    for height, hash_, size, _ in blocks:
        cumulative_bytes += size
        if (
            height == 0
            or cumulative_bytes >= MAX_CHECKPOINT_BYTE_COUNT
            or height - last_checkpoint_height >= MAX_CHECKPOINT_HEIGHT_GAP
        ):
            checkpoints.append((height, hash_))
            cumulative_bytes = 0
            last_checkpoint_height = height

    if args.compare:
        generated = dict(checkpoints)
        with open(args.compare) as f:
            for line in f:
                height, hash_ = line.split()
                if generated.get(int(height)) != hash_:
                    die(f"{args.compare}: checkpoint {height} {hash_} disagrees with this source "
                        f"({generated.get(int(height))})")
        print(f"{args.compare} agrees with this source", file=sys.stderr)

    for height, hash_ in checkpoints:
        print(f"{height} {hash_}")


if __name__ == "__main__":
    main()
