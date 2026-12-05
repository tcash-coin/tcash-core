# tcash-keygen

A small offline key tool for TCASH. It creates a BIP 39 mnemonic and derives TCASH addresses (unified,
and post-quantum transparent `tcpq…`) and the unified full viewing key (UFVK) from it. Use it to create **TCASH Testnet miner and faucet addresses until
the Zallet fork exists** (approved 2026-12-03). It isn't a wallet: it can't see balances or send.

- Uses this repository's librustzcash crates (`zcash_keys`, `zcash_protocol`, `zcash_address`,
  `zcash_transparent`, including its PQ3 key derivation `pq::SigningKey::from_seed`) by path, so it has TCASH's network identity (PLAN §1.3, CHANGES L2).
- No network access and no telemetry. It reads stdin and writes stdout, stderr and the seed file only.

## Build

```sh
cd tools/tcash-keygen
cargo build --release --locked
# binary: ./target/release/tcash-keygen
```

It's a standalone crate with its own `Cargo.lock`, not part of the Zebra or librustzcash workspaces.
Rust 1.89 or later.

## Commands

| Command | What it does |
|---|---|
| `new --network N --seed-file PATH` | Generates a 24-word mnemonic from 256 bits of OS randomness, writes it to `PATH` (new file, mode 0600) and prints account 0, address index 0 |
| `new --network N --print-seed` | Same, but prints the mnemonic to stdout instead. Both flags may be given; at least one is required |
| `restore --network N` | Reads a mnemonic from **stdin** and prints account 0, address index 0 |
| `address --network N [--account A] [--index I]` | Reads a mnemonic from stdin and prints the addresses for account `A`, index `I` (both default to 0, both below 2^31) |

`N` is `mainnet`, `testnet` or `regtest`; there is no default. Options for every command:

| Option | Effect |
|---|---|
| `--json` | JSON output (fields below) |
| `--legacy-transparent` | Also print the legacy transparent P2PKH address (`T1…`/`Tm…`) and its path |
| `--print-pq-secret-key` | Also print the SLH-DSA secret key of the `tcpq` address, with a warning on stderr. **Secret**; the mnemonic already recovers it, so you normally don't need it |

The mnemonic is never accepted as a command-line argument (it would end up in shell history and `ps`).

Each command prints:

- the **unified address** with an Ironwood receiver and the post-quantum (PQ3) receiver of the
  `tcpq` address below (typecode 0x5450), and no P2PKH receiver (PLAN P39): `tcu1…` / `tcutest1…` / `tcuregtest1…`. Funds paid to its Ironwood receiver are private, and
  senders and zebrad pay Ironwood first;
- the **post-quantum transparent address** (PQ3, SLH-DSA-SHA2-128s): `tcpq1…` / `tcpqtest1…` /
  `tcpqregtest1…`. This is the transparent address TCASH tools hand out by default (PLAN P39). Like any
  transparent address, its amounts and history are public;
- with `--legacy-transparent`, the **legacy unified address** (the same Ironwood receiver and a transparent
  P2PKH receiver) and the **legacy transparent P2PKH address**, which is that UA's transparent receiver on
  its own: `T1…` / `Tm…` / `Tm…`;
- the account's **UFVK** (Ironwood and transparent P2PKH items): `tcuview1…` /
  `tcuviewtest1…` / `tcuviewregtest1…`. It does not cover `tcpq` funds (there is no PQ3 viewing-key
  item yet);
- the `zebrad.toml` line `miner_address = "<tcpq address>"`.

`--network mainnet` prints a warning on stderr (and in the JSON `warnings`): TCASH Mainnet hasn't launched,
and its coin type 1034 is provisional until the SLIP-44 registration is merged.

## Testnet miner address (`mining.miner_address`)

On a trusted machine, not on a server:

```sh
cd tools/tcash-keygen
cargo build --release --locked
./target/release/tcash-keygen new --network testnet --seed-file ~/tcash-testnet-miner.seed
```

The output includes the line to paste into the mining node's `zebrad.toml`. **Mine to the post-quantum
`tcpq` address** (PLAN P39):

```toml
[mining]
miner_address = "tcpqtest1…"
```

For a script, take the value from the JSON output:

```sh
./target/release/tcash-keygen restore --network testnet --json < ~/tcash-testnet-miner.seed \
  | jq -r .pq_address
```

- The `tcpq` address is **transparent**: what it receives is public (amounts and history), as for any
  transparent address. Its keys are post-quantum (SLH-DSA).
- The **private option** is the `tcutest1…` unified address: the coinbase goes straight into Ironwood.
- **Mined coins must be shielded into Ironwood before any other use** (PLAN P6). To spend them, restore the
  mnemonic in `tcash-wallet`; its support for spending `tcpq` coins is arriving (PLAN P36), and until then
  they stay recoverable from the mnemonic. This tool can't spend.
- All three pass Zebra's miner-address check on TCASH Testnet (Z8, Z13, PQ-F2): the `tcpq` address, the
  unified address and the legacy `Tm…` address (`--legacy-transparent`, `jq -r .transparent_address`).

See [mining.md](../../docs/tcash/mining.md#miner-address) for the details. Amounts are in TCSH.

To show the addresses again later:

```sh
./target/release/tcash-keygen restore --network testnet < ~/tcash-testnet-miner.seed
```

**Faucet address:** run `new` again with a different seed file (recommended: the faucet's hot wallet should
not share a seed with the miners), or derive another account from the miner seed with
`address --network testnet --account 1 < ~/tcash-testnet-miner.seed`.

## JSON output

`--json` prints one object:

| Field | Type | Meaning |
|---|---|---|
| `network` | string | `mainnet`, `testnet` or `regtest` |
| `coin_type` | number | SLIP-44 coin type used: 1034 (Mainnet), 1 (Testnet, Regtest) |
| `account` | number | ZIP 32 account |
| `address_index` | number | Ironwood diversifier index and transparent child index |
| `unified_address` | string | UA with Ironwood and PQ3 receivers (no P2PKH), ZIP 316 Revision 0 encoding |
| `legacy_unified_address` | string | Only with `--legacy-transparent`: UA with Ironwood and P2PKH receivers |
| `pq_address` | string | Post-quantum transparent (PQ3) address, `tcpq…` |
| `pq_key_hash` | string | The PQ3 key hash `pq_address` pays to (hex, 32 bytes) |
| `pq_path` | string | e.g. `ZIP 32 registered "TCASH PQ3 SLH-DSA": 21584'/1'/0'/0'` |
| `ufvk` | string | Account UFVK (Ironwood + transparent P2PKH items) |
| `ironwood_path` | string | The Ironwood key path, e.g. `m/32'/1'/0' (diversifier index 0)` |
| `transparent_address` | string | Only with `--legacy-transparent`: P2PKH address (the legacy UA's transparent receiver) |
| `transparent_path` | string | Only with `--legacy-transparent`: e.g. `m/44'/1'/0'/0/0` |
| `pq_secret_key` | string | Only with `--print-pq-secret-key`: FIPS 205 secret key `SK.seed ‖ SK.prf ‖ PK.seed ‖ PK.root` (hex, 64 bytes). **Secret** |
| `seed_file` | string or null | Seed file written by `new`; `null` otherwise |
| `mnemonic` | string | Only with `new --print-seed`; absent otherwise |
| `warnings` | array of strings | Empty except on Mainnet and with `--print-pq-secret-key` |

New fields may be added; existing ones won't change meaning. Since PLAN P39, `unified_address` carries a
PQ3 receiver instead of P2PKH, and `transparent_address` and `transparent_path` appear only with
`--legacy-transparent` (scripts that read them must add the flag or
switch to `pq_address`).

## Derivation

- Mnemonic: BIP 39, English word list, 24 words for `new` (any valid length is accepted by `restore`).
  Seed = BIP 39 seed with an **empty passphrase** (as zcashd). Input is case- and
  whitespace-insensitive.
- Ironwood: ZIP 32 `m/32'/coin_type'/account'`, diversifier index = address index.
- Post-quantum (PQ3): PLAN-PQ3-SPEC §9, with librustzcash's `pq::SigningKey::from_seed(seed, coin_type,
  account, index)`: ZIP 32 registered derivation (context `TCASH PQ3 SLH-DSA`, ZIP number 21584, hardened
  subpath `coin_type'/account'/index'`), `BLAKE2b-512("Zcash_ExpandSeed", k ‖ 0x00)` split into the three
  FIPS 205 seeds, SLH-DSA-SHA2-128s key generation. Any wallet using that derivation (`tcash-wallet`, a
  miner's `tcpq` address) gets the same address from the same seed, account and index.
- Transparent (legacy): BIP 44 `m/44'/coin_type'/account'/0/index` (external chain).
- Coin type 1034 on Mainnet, 1 on Testnet and Regtest (PLAN §1.3). Mainnet and Testnet keys therefore
  differ, including PQ3 keys (never mine both networks to one key: PQ3 audit FB-03). Testnet and Regtest
  derive the same keys: their transparent addresses are identical (they share the Base58 prefix), their
  `tcpq` addresses have the same key hash under different HRPs, and their UAs differ by HRP. Testnet keys
  also coincide with Zcash Testnet keys for the same mnemonic; the encodings don't.

## Security notes

- The seed file is the money. Keep it **offline** (or on encrypted storage) and keep a backup, for example
  the 24 words on paper. Anyone with it can spend everything the derived addresses receive, on that
  network's coin type.
- Generate keys on a trusted workstation. **Only testnet keys belong on servers**, and only public data
  goes there: a miner VM needs just the `miner_address`, never the seed file. Never put a Mainnet seed on a
  server.
- The seed file is created with mode 0600 and the tool refuses to overwrite an existing file (or follow a
  symlink at that path). The mode is set to exactly 0600 whatever your umask.
- `--print-seed` writes the words to stdout: avoid it in logged sessions, CI, `tmux` scrollback or shared
  terminals. Typing a mnemonic at the `restore` prompt echoes it; prefer `< seed-file`.
- The SLH-DSA secret key of the `tcpq` address is never printed unless you pass `--print-pq-secret-key`
  (which warns on stderr). The same rules apply to it as to `--print-seed`.
- Secrets (entropy, mnemonic, seed, spending keys, input buffer) are zeroized when dropped, as far as the
  libraries allow; the operating system may still have copies (swap, terminal buffers).
- The UFVK reveals every transaction of the account to whoever holds it. Share it only with what needs
  to watch the account.

## Tests

```sh
cargo test
```

They cover: fixed-mnemonic test vectors for all three networks; librustzcash's pinned PQ3 vectors (PQ-L2:
key hashes, public keys and Zebra's pinned `tcpq` addresses for the seed `00…1f`); the `tcpq` address
equals `pq::SigningKey::from_seed`'s key hash; network separation of `tcpq` addresses (own HRP, decodes on
its network only, Mainnet and Testnet keys differ); the unified address round-trips and has exactly an
Ironwood and the matching PQ3 receiver; prefixes and coin types; the transparent
address against an independent BIP 44 derivation (`bip32` + Base58Check with TCASH's prefix); that the UA
and UFVK have no other shielded item; that the addresses decode only on their TCASH network and are refused on
Zcash networks; the Zebra miner-address rule (same librustzcash parsing as `MinerParams::new`);
`new` → `restore` round trips; seed file mode 0600 and no overwrite; and CLI behaviour (the legacy address
and the PQ3 secret key only with their flags). The miner-address check covers the unified address too.
