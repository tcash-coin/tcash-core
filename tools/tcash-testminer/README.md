# tcash-testminer

A minimal ZIP 301 (Zcash stratum) **test** miner for TCASH pools. It is not a production miner: it
uses one CPU thread and this repository's Rust Equihash (200, 9) solver (the one Zebra's internal
miner uses), a few solutions per second. Use [tcash-nheqminer](../../infra/nheqminer) to mine.

It exists so the pool (`infra/s-nomp`, [docs/tcash/pool.md](../../docs/tcash/pool.md)) can be tested
end to end on any platform, including macOS where tcash-nheqminer doesn't build, and so that a
**stock Zcash miner** can be imitated: `--personalization ZcashPoW` solves with Zcash's
personalization, and a TCASH pool must reject every such share.

```sh
cd tools/tcash-testminer
cargo build --release --locked
./target/release/tcash-testminer mine --pool 127.0.0.1:3333 --user <TCASH address>.<worker> --shares 5
./target/release/tcash-testminer mine --pool 127.0.0.1:3333 --user <TCASH address>.<worker> \
  --personalization ZcashPoW --shares 3    # every share must be rejected
```

It prints one line per share (`share accepted`, `share rejected: …`) and ends with
`summary submitted=N accepted=A rejected=R blocks=B` (`blocks` counts solutions that also met the
job's network target, whether or not the pool accepted them). It exits 0 once it has submitted N
shares (and, with `--min-blocks B`, at least B block candidates), whatever the pool answered.
Solutions for a job the pool replaced (clean job) while it was solving are dropped, not submitted.

`solve --header-prefix <108 bytes hex> --nonce <32 bytes hex>` prints the solutions of one nonce in
`nheqminer -s` format (`solution <header> <solution>`), which `infra/nheqminer/tcash-verify` reads.

Tests: `cargo test` (unit tests, plus the binary against an in-process mock pool that checks each
share with the `equihash` crate: TcashPoW shares valid, ZcashPoW shares invalid). Standalone crate
with its own `Cargo.lock`; `tools/check-librustzcash-from-repo.sh` checks that `equihash` comes
from this repository.
