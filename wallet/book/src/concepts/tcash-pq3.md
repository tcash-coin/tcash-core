# Post-quantum transparent funds (TCASH PQ3)

On the TCASH networks, `tcash-wallet` holds **post-quantum transparent** (PQ3) funds: outputs
that pay a hash of an SLH-DSA (FIPS 205, SLH-DSA-SHA2-128s) public key instead of a secp256k1 key.
Their addresses start with `tcpq1` (Mainnet), `tcpqtest1` (Testnet) or `tcpqregtest1` (Regtest).
Like legacy transparent (`t…`/`Tm…`) funds, PQ3 amounts and addresses are public on chain; the
private default stays the Ironwood (shielded) unified address. PQ3 does not exist on Zcash
networks.

## Keys and addresses

PQ3 keys come from the wallet's seed only: ZIP 32 registered derivation with the context
`"TCASH PQ3 SLH-DSA"`, ZIP number 21584, and the hardened path `[coin_type', account', index']`
(coin type 1034 on Mainnet, 1 on Testnet and Regtest). The same seed, account and index give
the same address in every TCASH tool that follows this derivation (for example `tcash-keygen`).
There is no viewing key for PQ3, so:

- `z_getnewpq3address <account>` derives a new address at the account's next index. The
  wallet must be unlocked (`walletpassphrase`), and the seed must be backed up.
- `listaddresses` lists an account's PQ3 addresses under `pq3`.
- On TCASH Regtest, `regtest generate-account-and-miner-address` prints the account's first
  PQ3 address (index 0) as the miner address; `--legacy-transparent` prints a `Tm…` address.
- On TCASH the default unified address (`z_getaddressforaccount` with no receiver types) is
  Orchard (Ironwood) + PQ3, without P2PKH (PLAN P39). Request `["orchard", "p2pkh"]` for a
  legacy transparent receiver, or include `"pq3"` in an explicit list. Asking again for the
  same diversifier index (and receiver types) returns the same string, with the same PQ3
  receiver. How the PQ3 receiver is chosen depends on the request:
  - **Default receivers, no diversifier index** (the wallet picks the index): the PQ3 receiver
    of the last such address, as long as that PQ3 address has received nothing; otherwise the
    account's next PQ3 address. So default addresses handed out between two PQ3 deposits share
    one PQ3 receiver (anyone who sees two of them can tell they are the same wallet's), and do
    not use up the gap limit below.
  - **Explicit receiver types with `"pq3"`, no diversifier index**: the account's next PQ3
    address, never shared, subject to the gap limit below.
  - **An explicit diversifier index `d`** (with default or explicit receivers): the PQ3
    address at index 2^30 + `d` (`d` must be below 2^30 = 1073741824), never shared and not
    subject to the gap limit: the caller keeps track of the indices it uses, as for
    transparent receivers at explicit indices. An index of 2^30 or more is refused for a PQ3
    receiver (`RPC_INVALID_PARAMETER`), before anything is derived or stored. Deriving it does
    not rescan: a new receiver has received nothing. See "Restoring a wallet that used
    explicit indices" below, which also covers addresses handed out before this rule.
- The wallet watches 20 PQ3 addresses beyond the last one used or handed out (a gap limit,
  like transparent addresses), derived when an account is created or recovered, at startup
  (if the seed can be decrypted) and whenever the seed is used. A wallet restored from its
  seed therefore finds PQ3 funds sent to its first addresses, and to later ones within the gap.
  Gap addresses are not listed until handed out or paid.
- So that a restored wallet finds funds sent to every address handed out, the wallet hands out
  PQ3 addresses (`z_getnewpq3address`, or a new PQ3 receiver for a unified address) only up to
  20 beyond the last one that received funds. Once 20 handed-out addresses in a row are unused,
  a further request fails with a wallet error (-4) that says so: give out an address already
  handed out (`listaddresses`), or wait until one of them has received funds and the wallet has
  scanned that block, then retry.
- When a PQ3 address that received funds moves the gap further than before (as when a restored
  wallet finds funds near the end of its gap), the wallet scans the account's blocks again from
  its birthday, so that funds already sent to the newly watched addresses are found. The
  running wallet checks for this every 10 seconds and extends the gap as soon as it can decrypt
  the seed (at once for a wallet without a passphrase; after `walletpassphrase` otherwise), as
  well as whenever the seed is used (see above); the rescan runs in the background.

## Restoring a wallet that used explicit indices

A wallet restored from its seed finds by itself the PQ3 addresses the wallet chose (within the
gap limit), but not the receivers of unified addresses requested at explicit diversifier
indices: it cannot know which indices were used. The service that chose them keeps the list
(index and receiver types of each address it handed out) and, after the restore:

1. Restores the account from the seed (`z_recoveraccounts`, or `tcash init --restore`), starts
   the wallet and unlocks it if it is encrypted (`walletpassphrase`): PQ3 receivers are derived
   from the seed.
2. Calls `z_getaddressforaccount <account> <receiver types> <index>` for each recorded index,
   with the same receiver types as before. Each call returns the same string as before the
   restore (the Orchard and P2PKH receivers are derived at the index, the PQ3 receiver at
   2^30 + index), and the wallet watches its receivers from then on. Deriving them queues no
   rescan. An index the restored wallet has already recorded by itself (it found a payment to
   it while scanning, and stored it with the receivers it chooses: Orchard and P2PKH) is
   handed out with the receiver types requested all the same; only an index a caller already
   requested with other receiver types is refused (code -4). `tcash_getaddressatindex
   <account> <index>` shows how one index is held ("requested", with the address and receiver
   types handed out; "recorded"; "reserved"; or "none") without changing anything.
3. Has the wallet rescan once: stop it, run `tcash-wallet --datadir <datadir> repair rescan`
   (from the wallet's birthday; `--from-height <h>` to start later), and start it again. The
   wallet scans the blocks again at startup, finding deposits made to these receivers before
   step 2; it reports itself catching up until then.

Exception: a unified address handed out at an explicit index by a wallet from before this rule
(PQ3 receivers derived from the index) carries a PQ3 receiver from the wallet's own sequence of
PQ3 indices instead. The wallet that handed it out keeps it (it is recorded, watched, and
returned again for the same index and receiver types), but after a restore the index gives a
different PQ3 receiver; its Orchard and P2PKH receivers are the same. Funds paid to the old PQ3
receiver are still the seed's: they are found if the restored wallet's gap of PQ3 addresses
reaches that sequence index. This affects only Testnet wallets from before this change.

## Balances

PQ3 funds are reported as their own pool, `pq3`:

- `getbalances`: per account, `pq3` with `spendable` and `pending` (unconfirmed funds and
  immature coinbase); included in `total`.
- `z_getbalanceforaccount`: `pools.pq3` (spendable).
- `z_gettotalbalance`: `pq3` (in TCSH), included in `total`.
- `z_listunspent`: outputs with `"pool": "pq3"`, the `tcpq` address, and for coinbase
  `generated` and `blockstomaturity`.

Mined PQ3 coinbase (a node mining to a `tcpq` address) matures after 100 blocks, like legacy
transparent coinbase. On TCASH the wallet applies the same rule to coinbase mined into Ironwood
(a unified address as miner address, PLAN P42): such a note is pending, and not spent, until it
has 100 confirmations.

## Matching deposits to the addresses handed out

`z_listtransactions` lists each output under `to_address`, the address that was paid, and adds
`unified_address` when that address is a receiver of a unified address handed out with a PQ3
receiver (`z_getaddressforaccount` with the default receivers, or with `"pq3"`):

- A payment to the unified address, or to its Orchard-only form (`z_listunifiedreceivers`
  `"orchard"`), is an Ironwood output with `to_address` the address without its PQ3 receiver
  (for the default receivers, exactly the Orchard-only form) and `unified_address` the address
  as handed out. The two cannot be told apart on chain (both pay the same Orchard receiver), so
  an integrator should match either string.
- A payment to its PQ3 receiver (`z_listunifiedreceivers` `"pq3"`) is a `"pq3"` output with
  `to_address` the `tcpq` address and `unified_address` the address as handed out. Default
  unified addresses at wallet-chosen indices may share a PQ3 receiver (see above); a deposit
  to a shared receiver cannot be attributed to one of them, so it has no `unified_address`,
  and `unified_addresses` lists all of them, oldest first. To tell payers apart by their PQ3
  deposits, give each one an address with explicitly requested receivers or at an explicit
  diversifier index (never shared), or a bare `tcpq` address (`z_getnewpq3address`).
- Every output with a `unified_address` or a shared receiver also has `unified_addresses`,
  the list of the unified addresses handed out that contain the receiver paid. `to_address`
  is always the address paid, in the same form as before: for shielded deposits the address
  without its PQ3 receiver, for transparent and PQ3 deposits the `t…` or `tcpq…` address.
- A payment to a unified address handed out without a PQ3 receiver (for example
  `["orchard"]`), or to a bare `tcpq` address (`z_getnewpq3address`), has no
  `unified_address`; `to_address` is that address.

A wallet restored from its seed has no record of which unified addresses were handed out with
which PQ3 receiver, so after a restore its PQ3 deposits are listed under their `tcpq`
addresses only.

## Spending

- `z_sendmany "<tcpq address>" [...]` spends the address's mature, confirmed, non-coinbase PQ3
  outputs. Recipients: `tcpq` addresses, legacy transparent addresses, or unified addresses
  with an Orchard receiver (paid in Ironwood). Change returns to the source `tcpq` address,
  unless it would be below the PQ3 dust limit, in which case it goes to the account's Ironwood
  change address. The privacy policy must allow revealed senders (`AllowRevealedSenders`), or
  `AllowFullyTransparent` when any output is transparent (a `tcpq` or `t` recipient, or PQ3
  change).
- `z_shieldcoinbase "<tcpq address>" "<unified address>"` shields the address's mature PQ3
  coinbase into the unified address's Orchard receiver (Ironwood). Coinbase can only be spent
  into a shielded pool (PLAN P6), so `z_sendmany` never selects PQ3 coinbase.
- Ironwood funds can pay a `tcpq` address with `z_sendmany` (privacy policy
  `AllowRevealedRecipients` or weaker).

Every PQ3 input is signed with SLH-DSA (about 0.4 s per input) and each signature is verified
before the transaction leaves the wallet.

## Fees and limits

TCASH charges ZIP 317 fees at 400 zatoshis per logical action. A PQ3 input is 7,930 bytes, 53
logical actions: a one-input transfer to `tcpq` addresses pays 21,200 zatoshis (0.000212 TCSH);
shielding one PQ3 coinbase output into Ironwood pays 22,000. A PQ3 output below **63,600
zatoshis** (0.000636 TCSH) is dust: nodes do not relay it, and the wallet refuses to create one.
A transaction spends at most 200 PQ3 inputs.
