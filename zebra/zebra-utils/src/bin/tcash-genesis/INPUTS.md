# TCASH genesis inputs

The `tcash-genesis` tool builds a TCASH genesis block deterministically from these inputs: the same
inputs always give the same block bytes. The embedded blocks are in
`zebra-chain/src/block/genesis/block-tcash-{testnet,regtest}-0.txt`, and the same inputs are in
`zebra-chain/src/block/genesis/tcash.rs` (`TCASH_TESTNET_GENESIS_INPUTS`,
`TCASH_REGTEST_GENESIS_INPUTS`), where tests check that they regenerate the embedded bytes.

| Network       | Headline                           | Time (Unix seconds)                      | Start nonce | Winning nonce | Block hash                                                         |
|---------------|------------------------------------|------------------------------------------|-------------|---------------|--------------------------------------------------------------------|
| TCASH Testnet | `TCASH Testnet genesis 2026-12-04` | `1796362176` (2026-12-04 05:29:36 UTC)   | `0`         | `26`          | `01b75ead243807526a8a7fd722bef3a50dc00992ae79169d42b05e063d2c0ac0` |
| TCASH Regtest | `TCASH Regtest genesis`            | `1796304452` (the first Testnet's time)  | `0`         | `0` (no PoW)  | `8d4917d2bc2eab1295747ab06a0a79db149bf3e48eaaad7f543965a5b0b1c680` |
| TCASH Mainnet | not generated yet                  |                                          |             |               | placeholder; `zebrad` refuses to start on TCASH Mainnet            |

The Testnet time is when the tool was run to generate the block. The nonce is a 256-bit
little-endian integer; the tool tries nonces from the start nonce upwards, runs the Equihash
(200, 9) solver once per nonce with the `TcashPoW` personalization, and keeps the first solution
(in the solver's sorted order) that is valid and whose block hash meets `nBits`.

## Reproduce

```sh
cargo run --release -p zebra-utils --features tcash-genesis --bin tcash-genesis -- \
    --network testnet --headline "TCASH Testnet genesis 2026-12-04" --time 1796362176 --start-nonce 0

cargo run --release -p zebra-utils --features tcash-genesis --bin tcash-genesis -- \
    --network regtest --headline "TCASH Regtest genesis" --time 1796304452 --start-nonce 0
```

Each prints the inputs, the winning nonce, the block hash and the block hex, and says whether the
block is identical to the embedded one. The Testnet run takes about 10 seconds on one core.

## PQ3 Testnet reset (done 2026-12-04)

**Done:** the Testnet row of the table above is the reset's genesis. It was generated with the command below on
2026-12-04 at 05:29:36 UTC on x86-64 Linux (release build), immediately before the redeploy, and embedded in CHANGES T4-G. The first Testnet's genesis was
`00e5ba578d6883a7e614f91b867d68b776426831ffec55eff44ce8b43f6185ff` (`TCASH Testnet genesis 2026-12-03`,
time `1796304452`, winning nonce `41`). The procedure below stays as the record of how it was done.

The PQ3 series (PLAN-PQ3-SPEC §11, decision Q-PQ3-12 (a), PLAN P13) restarts TCASH Testnet with a new genesis
block, so that `TcashPq` (post-quantum transparent, TCASH transaction format) is active from height 1 of a fresh
chain. The block wasn't in the PQ3 commits: P13 requires its time to be close to when mining starts, so it was
generated immediately before the redeploy. Regtest's genesis is unchanged.

| Input | Value |
|---|---|
| Network | TCASH Testnet |
| Headline | `TCASH Testnet genesis <YYYY-MM-DD>`, the UTC date on which the tool runs |
| Time | the Unix time when the tool runs (`date -u +%s`), not edited afterwards |
| Start nonce | `0` |

The exact command, run from `zebra/` on x86-64 Linux (release build), with nothing between it and the redeploy
steps below:

```sh
TCASH_GENESIS_TIME=$(date -u +%s)
TCASH_GENESIS_DATE=$(date -u -d "@$TCASH_GENESIS_TIME" +%F)
cargo run --release --locked -p zebra-utils --features tcash-genesis --bin tcash-genesis -- \
    --network testnet --headline "TCASH Testnet genesis $TCASH_GENESIS_DATE" \
    --time "$TCASH_GENESIS_TIME" --start-nonce 0 | tee "tcash-testnet-genesis-$TCASH_GENESIS_TIME.txt"
```

Keep the output file: it holds the inputs, the winning nonce, the block hash and the block hex. The tool reports the
block as different from the embedded one (expected: the embedded one is the old Testnet's).

Then, in one commit on the release branch (the embedding commit), replace the old Testnet genesis everywhere:

1. `zebra-chain/src/block/genesis/block-tcash-testnet-0.txt`: the new block hex.
2. `zebra-chain/src/block/genesis/tcash.rs`: `TCASH_TESTNET_GENESIS_INPUTS` (headline and time). Testnet now has
   its own time; keep `TCASH_REGTEST_GENESIS_INPUTS` (and Regtest's block and hash) as they are.
3. `zebra-chain/src/parameters/network/tcash.rs`: `TCASH_TESTNET_GENESIS_HASH` (bytes in internal order, the reverse
   of the displayed hash) and its doc comment.
4. `zebra-chain/src/block/genesis/tcash/tests.rs`: the expected Testnet hash.
5. This file: the Testnet row of the table above, and mark this section done.
6. `docs/tcash/operators.md` (§1, the genesis hash) and a CHANGES.md row with the inputs, nonce and hash.
7. **Checkpoints (audit T5):** reset `zebra-chain/src/parameters/checkpoint/tcash-test-checkpoints.txt` to the
   single line `0 <new genesis hash>`, and set `TCASH_TESTNET_LAST_CHECKPOINT` in
   `zebra-chain/src/parameters/network/tests/tcash.rs` to `(0, "<new genesis hash>")` (and `TCASH_TESTNET_CHECKPOINTS_GENERATED_AT_TIP` to `1_000`, so
   the test's "at least 1,000 below the tip" check still holds). The old list's hashes are the old
   chain's: a node built with them would never accept the new chain's blocks, and its miners could not mine it
   (blocks at or below the last checkpoint go to the checkpoint verifier). Regenerate the list from the new
   chain at the next release (`release/RELEASING.md`, checklist step 1).

Check before building the release: `cargo nextest run -p zebra-chain genesis` and, with `internal-miner`,
`cargo nextest run -p zebra-chain --features internal-miner genesis` (the builder regenerates the new Testnet block
byte for byte); `cargo nextest run -p zebra-consensus genesis`; `cargo nextest run -p zebrad tcash` (a real
`zebrad` starts on TCASH Testnet with the new genesis as its tip).

### Redeploy steps (follow in this order)

1. **Regenerate** the genesis with the command above, with the time set at deploy, and make the embedding commit
   (steps 1–6). Do not reuse a block generated earlier (P13: an old genesis time forces catch-up blocks and delays
   difficulty adjustment).
2. **Build** the release `zebrad` from that commit (the same build for every node).
3. **Stop and wipe the state on every TCASH Testnet node**, miners and full nodes alike: stop `zebrad`, then delete
   the whole state directory (`/var/lib/zebrad/state`, including `state/v29`, `state/v30` and any `state/v31`). The
   reset release uses state format 31 (CHANGES PQ-S31), which never reuses a v29 or v30 database. The old chain is
   invalid from height 1 under TcashPq, and the recommended config sets `delete_old_database = false`
   ([operators.md](../../../../../docs/tcash/operators.md) §3), so nothing is removed automatically. Delete the
   non-finalized state cache (`/var/lib/zebrad/non_finalized_state/`, which also holds old-chain blocks) and the peer
   address cache (`/var/lib/zebrad/network/`), so no node keeps dialling old-chain addresses.
4. **Deploy** the new build to every node.
5. **Start the new chain** as for any new network ([operators.md](../../../../../docs/tcash/operators.md) §4,
   "Starting a new network"): one miner alone first, relay nodes once it has about 20 blocks, further miners only
   after every node reports the same `bestblockhash`.
6. **Check** on any node: `getblockhash [0]` returns the **new** genesis hash, and `getblockchaininfo` reports
   `"chain": "tcashtest"`.

## Mainnet

TCASH Mainnet's genesis block is generated last, after the TCASH Testnet has run, with a fresh
headline and time. Zebra only parses the coinbase scripts of the genesis blocks embedded in
`zebra-chain` (see `is_tcash_genesis_coinbase_script`), so adding TCASH Mainnet's genesis block
also means adding its inputs to `genesis_inputs()` and its bytes and hash to `zebra-chain`.
