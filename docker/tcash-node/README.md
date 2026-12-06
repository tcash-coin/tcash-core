# tcash-node: a TCASH Testnet node and miner in one container

`tcash-node` runs zebrad (the TCASH node) on **TCASH Testnet**, with the built-in CPU miner, on
Windows (Docker Desktop with WSL 2), macOS (Intel and Apple Silicon) and Linux (PLAN P25). The image
is built for `linux/amd64` and `linux/arm64`. Testnet coins have no value, and the Testnet can be reset.

## Run it

**Which image: pull it by digest.** Each release lists the image's digests in `IMAGE-DIGESTS`, a
file covered by the release's signed `SHA256SUMS` (PLAN P56 (6); the image itself is not
cosign-signed). A digest names exactly one image, and Docker checks it on every pull, so running
`ghcr.io/tcash-coin/tcash-node@sha256:<digest>` with the multi-arch index digest from a verified
`IMAGE-DIGESTS` runs exactly the release's image. `:testnet` is only a moving tag: it names the
newest Testnet release, and whoever can push to the registry can move it; use it to try the image,
not for a node you leave running. `--restart unless-stopped` restarts the image you started; it
never pulls a new one.

Get and check the digest (on Linux; on macOS `shasum -a 256` instead of `sha256sum`), with the
release's `SHA256SUMS`, `SHA256SUMS.minisig` and `IMAGE-DIGESTS` downloaded from its GitHub release
page and the release public key from the release notes:

```sh
minisign -V -P <TCASH release public key> -m SHA256SUMS    # Signature and comment signature verified
sha256sum -c --ignore-missing SHA256SUMS                   # IMAGE-DIGESTS: OK
grep 'multi-arch index' IMAGE-DIGESTS                       # ghcr.io/tcash-coin/tcash-node:<version>  sha256:<digest>  multi-arch index
```

Sync with the Testnet (the same line works in PowerShell, cmd, macOS and Linux shells), with
`<digest>` the index digest from `IMAGE-DIGESTS`:

```
docker run -d --name tcash-node --restart unless-stopped -v tcash-data:/data ghcr.io/tcash-coin/tcash-node@sha256:<digest>
```

Sync and mine: add your TCASH Testnet address.

```
docker run -d --name tcash-node --restart unless-stopped -v tcash-data:/data -e MINER_ADDRESS=<your tcpqtest1... address> ghcr.io/tcash-coin/tcash-node@sha256:<digest>
```

To upgrade, `docker rm -f tcash-node` and `docker run` again with the new release's digest (the
chain is kept in the volume).

| To | Run |
|---|---|
| Watch it | `docker logs -f tcash-node` (a mined block logs `successfully mined a new block`) |
| See whether it has peers | `docker inspect --format "{{.State.Health.Status}}" tcash-node` |
| Stop it | `docker stop -t 60 tcash-node` |
| Start it again | `docker start tcash-node` |
| Change a setting | `docker rm -f tcash-node`, then `docker run` again with the new setting. The chain is kept in the `tcash-data` volume |
| Delete everything | `docker rm -f tcash-node` and `docker volume rm tcash-data` |

### Create a miner address

The image includes the offline key tool `tcash-keygen`. This prints a new 24-word seed phrase and
its addresses, with the container cut off from the network:

```
docker run --rm --network none ghcr.io/tcash-coin/tcash-node@sha256:<digest> tcash-keygen new --network testnet --print-seed
```

Write the seed phrase down and keep it private: it is the only way to spend what you mine. Use the
post-quantum address (`tcpqtest1…`) as `MINER_ADDRESS`. It is transparent (mined amounts are public); the
unified address (`tcutest1…`) is the private option. Mined coins must be shielded into Ironwood before any other
use. The node only ever holds the address, never the seed.

## Settings

All settings are environment variables (`-e NAME=value`), and all are optional.

| Variable | Default | Meaning |
|---|---|---|
| `MINER_ADDRESS` | not set: no mining | A TCASH Testnet address: `tcpqtest1…` (post-quantum transparent, recommended), `tcutest1…` (unified) or `Tm…` (legacy transparent). When set, the built-in miner is on. The container refuses to start with a Zcash address, a TCASH Mainnet or Regtest address, or an address zebrad can't mine to |
| `TCASH_PEERS` | `testnet.seeder.tcash.one:18533` (the Testnet DNS seeder) | Comma-separated `host:port` list of first peers. Fallback: `peers.testnet.tcash.one:18533`. Empty means no peers (a miner then never mines) |
| `EXTERNAL_ADDR` | advertise nothing | Your public `<ip>:18533`, if you forward the P2P port and want inbound connections. Also add `-p 18533:18533` |
| `COINBASE_TAG` | none | Up to 40 characters added to the coinbase of blocks you mine |
| `HEALTH_MIN_PEERS` | `1` | Peers needed for Docker to report the container `healthy` |
| `RPC_LISTEN_ADDR` | `127.0.0.1:18532` | zebrad's RPC address **inside** the container. Cookie authentication stays on (`/data/.cookie`). Never publish the RPC port to a network |
| `ZEBRAD_CONFIG` | none | Path of your own `zebrad.toml` inside the container. Every other setting is then ignored. Keep `[health] listen_addr = "127.0.0.1:8080"` in it, or the healthcheck fails |
| `TCASH_NETWORK` | `TcashTestnet` | `TcashRegtest` for local testing. Nothing else is accepted |
| `TCASH_DATA_DIR` | `/data` | The data directory inside the container: an absolute path of letters, digits and `._/-` only |

What the defaults do:

- **State:** the chain, the generated `zebrad.toml` and the RPC cookie are in the `/data` volume.
- **User:** zebrad runs as UID 10001, not root. A directory you bind-mount at `/data` on Linux must
  be writable by that UID (`sudo chown 10001:10001 <dir>`); a named volume needs nothing.
- **Network:** the node dials out to peers it finds through the DNS seeder and advertises no
  address of its own, which is right behind a home router or Docker's NAT (operators.md section 5).
  No port needs to be published.
- **Mining:** the built-in miner uses one CPU thread and about 144 MB of RAM
  ([mining.md](../../docs/tcash/mining.md)). **A miner that has no peers waits and mines nothing**
  ("the internal miner waits for peers" in the log), so a node that can't reach the network
  never mines a private chain of its own. If it isn't mining, check that it has peers (the
  container's health, or `zebrad`'s log). With `TCASH_PEERS=` (no peers) the miner never mines;
  only a network's own bootstrap node mines alone, with `SOLO_BOOTSTRAP=1` (or its own
  `zebrad.toml` setting `tcash_testnet_solo_bootstrap = true`; mining.md, "Mining with no peers").
- **Isolated test networks:** a chain that isn't the public Testnet needs `CHECKPOINT_SYNC=0` on every
  node (the built-in Testnet checkpoints reject any other chain below them; with it off, every block
  is fully verified). `docker/tcash-node/test-image.sh` runs its miner with `SOLO_BOOTSTRAP=1
  CHECKPOINT_SYNC=0` and its second node with `CHECKPOINT_SYNC=0`.
- **Health:** Docker reports `healthy` when zebrad has at least `HEALTH_MIN_PEERS` live peers.

## Build the image

From a `git archive` of a commit, never from the working tree: an image built from a checkout
with local changes would still be labelled with the clean commit. `TCASH_COMMIT` (the full commit
hash; the build fails without it) is what `zebrad --version` reports and the image's
`org.opencontainers.image.revision` label.

```sh
C=$(git rev-parse HEAD)          # or a release tag: C=$(git rev-parse "<version>^{commit}")
git archive --format=tar "$C" | docker build -f docker/tcash-node/Dockerfile \
  --build-arg TCASH_COMMIT="$C" \
  --build-arg SOURCE_DATE_EPOCH="$(git log -1 --format=%ct "$C")" \
  -t tcash-node -
```

### Multi-arch (linux/amd64 + linux/arm64)

A multi-arch image needs a `docker-container` builder (once per machine):

```sh
docker buildx create --name tcash --driver docker-container --use
docker buildx inspect --bootstrap        # must list linux/amd64 and linux/arm64
# On Linux, if one of them is missing: docker run --privileged --rm tonistiigi/binfmt --install arm64,amd64
```

**One machine** (the other architecture is emulated, which takes hours for zebrad):

```sh
C=$(git rev-parse "<version>^{commit}")
git archive --format=tar "$C" | docker buildx build --platform linux/amd64,linux/arm64 \
  -f docker/tcash-node/Dockerfile \
  --build-arg TCASH_COMMIT="$C" \
  --build-arg SOURCE_DATE_EPOCH="$(git log -1 --format=%ct "$C")" \
  -t ghcr.io/tcash-coin/tcash-node:<version> \
  --push -
```

**Two machines, each building its own architecture** (faster): on the x86-64 machine and on the
arm64 machine, from the same commit, run the single-architecture command with
`--platform linux/amd64` and `-t ghcr.io/tcash-coin/tcash-node:<version>-amd64` (or `linux/arm64`
and `-arm64`) and `--push`. Then join them, on either machine:

```sh
docker buildx imagetools create -t ghcr.io/tcash-coin/tcash-node:<version> \
  ghcr.io/tcash-coin/tcash-node:<version>-amd64 ghcr.io/tcash-coin/tcash-node:<version>-arm64
docker buildx imagetools inspect ghcr.io/tcash-coin/tcash-node:<version>   # lists both platforms
```

Pushing needs `docker login ghcr.io` with a token that may write packages in `tcash-coin`.
[RELEASING.md](../../release/RELEASING.md) has the release procedure, including the tags. The
image is verified through its digests (decided, PLAN P56 (6)): once it is pushed, the release's
`IMAGE-DIGESTS` is generated from the registry (RELEASING.md, "Release order", step 3) and listed
in `SHA256SUMS` before that is signed; the image is not cosign-signed.

## Test

- `docker/tcash-node/test-entrypoint.sh` checks the settings and the generated configuration
  (no Docker needed); `docker/tcash-node/audit_test-entrypoint-adversarial.sh` tries to inject
  settings through each variable (the 2026-12-04 audit's cases; prints `ALL HOLD`).
- `docker/tcash-node/test-image.sh <image>` runs the image: refusals, a Regtest node, and a
  Testnet miner with no network, which must mine blocks to the given address as a non-root user and
  keep them across a restart.
