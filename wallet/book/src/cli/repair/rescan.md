# The `repair rescan` command

`zallet repair rescan` queues the wallet's blocks, from a height up to the chain tip it has
seen, to be scanned again the next time the wallet syncs. Run it with the wallet stopped:

```
$ zallet repair rescan
1..2481
$ zallet repair rescan --from-height 2000
2000..2481
```

Without `--from-height` it starts at the wallet's birthday (the lowest birthday of its
accounts). It prints the range queued (end exclusive), or nothing when there is nothing to
rescan. The rescan runs at the next `zallet start`; until it is done the wallet reports itself
catching up and refuses balance and spend operations, as during any sync.

On TCASH, use it after a seed restore once a service has re-derived the addresses it handed out
at explicit diversifier indices (see the PQ3 page, "Restoring a wallet that used explicit
indices"): their receivers are new to the restored wallet, and only a rescan finds deposits made
to them before they were re-derived. The wallet does not rescan by itself when such an address
is derived.
