<!--
Release notes template (release/RELEASING.md, checklist step 12). Copy everything below this comment, replace
every <placeholder>, and delete the sections that don't apply. Write for someone who has never
run a node.
-->

# TCASH <version>

<One paragraph: what this release is and who it is for. For the first release: the first public
TCASH Testnet release. Testnet coins have no value, and the Testnet can be reset. TCASH Mainnet
has not launched.>

## Highlights

- <What is new or changed, in plain words>

## Network

| | |
|---|---|
| Network | TCASH Testnet (`network = "TcashTestnet"`) |
| Genesis block | `<genesis hash>` |
| P2P port | 18533 |
| Peers | found through the DNS seeder `testnet.seeder.tcash.one` |
| Consensus changes since the last release | <none, or what changed and from which height. Say so if every node must upgrade, and by when> |

## Downloads

| File | For | SHA-256 |
|---|---|---|
| `tcash-<version>-linux-x86_64.tar.gz` | Linux, 64-bit x86, glibc 2.36 or newer (Debian 12, Ubuntu 24.04, Fedora 37 or newer) | `<sha256>` |
| `tcash-<version>-macos-aarch64.tar.gz` | macOS 11 or newer on Apple Silicon (M1 and newer). Unsigned: see "Verify your download". No pool miner (`tcash-nheqminer` is Linux only) | `<sha256>` |
| `tcash-nheqminer-cuda-<version>-linux-x86_64.tar.gz` | Optional NVIDIA GPU pool miner (GTX 9xx and newer, compute capability 5.0+; driver with CUDA 12.0 or newer and the CUDA runtime 12.6+ installed, not included). **GPL-3.0**; source: <public repository URL> at commit `<full commit hash>`, `infra/nheqminer`. `tcash install --gpu` installs it | `<sha256>` |
| `install.sh` | The one-line installer (`curl -fsSL https://tcash.one/install.sh \| sh`; the website serves this file) | `<sha256>` |
| `IMAGE-DIGESTS` | The Docker image's digests (multi-arch index, `linux/amd64`, `linux/arm64`), covered by the signature | `<sha256>` |
| `SHA256SUMS` | The checksums above, as a file | |
| `SHA256SUMS.minisig` | The signature of `SHA256SUMS` ([minisign](https://jedisct1.github.io/minisign/)) | |

Windows: no native download yet; use WSL 2 (the Linux archive inside it) or Docker.
Docker (Windows, macOS, Linux; x86-64 and arm64):
`ghcr.io/tcash-coin/tcash-node:<version>`, multi-arch index digest `<sha256:...>` (from
`IMAGE-DIGESTS`; `linux/amd64` `<sha256:...>`, `linux/arm64` `<sha256:...>`). Run it by that
digest (`docker pull ghcr.io/tcash-coin/tcash-node@<sha256:...>`) to get exactly this image:
`IMAGE-DIGESTS` is listed in the signed `SHA256SUMS`, so step 2 of "Verify your download" checks
it (the image itself is not cosign-signed). `:testnet` is a moving tag for the newest release.

The tarball contains `tcash` (one command that installs, runs and mines: node, wallet and
miner), `zebrad` (the node, with the built-in CPU miner), `tcash-wallet`, `tcash-keygen` (offline
key tool) and `tcash-nheqminer` (CPU miner for pools).

## Verify your download

Do both steps before you run anything.

**1. The signature of `SHA256SUMS`**

Install `minisign` (packaged by Debian, Ubuntu, Fedora, Arch and Homebrew). In the directory with
the downloaded files:

```sh
minisign -V -P <TCASH release public key> -m SHA256SUMS
```

It must print `Signature and comment signature verified` and `Trusted comment: TCASH <version>`
(followed by ` min=<version>` when this release revokes older ones: RELEASING.md, "Revoking a release").

> **PLACEHOLDER: the release key does not exist yet (release/RELEASING.md, "Signing").** Replace
> `<TCASH release public key>` with the key, and say here where else it is published (the
> website and the repository's README), so that a reader can compare.

**2. The file against `SHA256SUMS`**

In the directory with the downloaded files:

```sh
sha256sum -c --ignore-missing SHA256SUMS                 # Linux
shasum -a 256 -c --ignore-missing SHA256SUMS             # macOS
```

It must print `tcash-<version>-linux-x86_64.tar.gz: OK` (on macOS
`tcash-<version>-macos-aarch64.tar.gz: OK`) (and the same for the GPU package if you downloaded it; `--ignore-missing` skips files you did not download).
For the Docker image, download `IMAGE-DIGESTS` too: it must print `IMAGE-DIGESTS: OK`, and you
pull the image by the multi-arch index digest it names.

**3. macOS only: let macOS run the unsigned programs.** The macOS binaries are not signed by an
Apple developer ID, so macOS refuses to run them while they carry the quarantine mark a browser
sets. Only after steps 1 and 2 passed, unpack and remove it:

```sh
tar -xzf tcash-<version>-macos-aarch64.tar.gz && cd tcash-<version>-macos-aarch64
xattr -dr com.apple.quarantine .
```

(Or Control-click `tcash` in the Finder and choose Open; on macOS 15 and newer, System Settings >
Privacy & Security > Open Anyway.) `tcash install` removes the mark itself from the binaries it
verifies.

**Optional: rebuild it yourself.** The binaries are reproducible. With git and Docker:

```sh
git clone <public repository URL> tcash && cd tcash
release/check-reproducible.sh <version> <version> --against /path/to/SHA256SUMS
```

`REPRODUCIBLE` means your own build of the source is byte-for-byte the published tarball. This
holds for the Linux archive; the macOS archive matches only when rebuilt with the same Xcode
version as in its `BUILD-INFO.txt` (`release/check-reproducible.sh --macos …`).

## Quick start

**Docker (any OS):**

```
docker run -d --name tcash-node --restart unless-stopped -v tcash-data:/data -e MINER_ADDRESS=<your tcpqtest1... address> ghcr.io/tcash-coin/tcash-node:<version>
```

Leave out `-e MINER_ADDRESS=...` to run a node without mining. Details and how to create an
address: <link to docker/tcash-node/README.md>.

**The quickest way (Linux x86-64, macOS on Apple Silicon):**

```sh
curl -fsSL https://tcash.one/install.sh | sh
tcash init
tcash mine start
```

The installer downloads this release from GitHub, checks the archive against `SHA256SUMS` (and
the signature if `minisign` is installed), lets `tcash` verify the signature with its built-in
key, installs into `~/.tcash/bin` and adds it to your PATH. It is `install.sh` above (covered by
the signed `SHA256SUMS`). Then view your recovery phrase on your own terminal and write it down:
`tcash wallet backup --show`.

**Linux, with the `tcash` command** (after "Verify your download", in the same directory):

```sh
tar -xzf tcash-<version>-linux-x86_64.tar.gz && cd tcash-<version>-linux-x86_64
./tcash install --url ..                 # checks the signature again and installs into ~/.tcash/bin
export PATH="$HOME/.tcash/bin:$PATH"
tcash init && tcash mine start
```

Then back up the recovery phrase (`tcash wallet backup --show`, write it down). `tcash doctor` says what to fix. AI agents: see
`cli/AGENTS.md` in the source (<link>).

`tcash` checks once a day for a newer signed release and tells you ("run `tcash update`"); it never
installs anything by itself. The check asks GitHub, which sees your IP address; turn it off with
`update_check = false` in `~/.tcash/config.toml` or `TCASH_NO_UPDATE_CHECK=1`. <From the second
release on: "If you run an older version, `tcash` has told you about this one; `tcash update`
installs it." If this release is signed with `min=`: "Versions before <min> are no longer
supported: `tcash` says so when it starts.">

**macOS (Apple Silicon), with the `tcash` command:** the same, with
`tcash-<version>-macos-aarch64.tar.gz`, after step 3 of "Verify your download".

**Linux binaries without `tcash`:** unpack the tarball and follow its `README.txt`.

## Build details

| | |
|---|---|
| Source | <public repository URL>, tag `<version>`, commit `<full commit hash>` |
| Miner source (`tcash-nheqminer`) | The same repository and commit, directory `infra/nheqminer`. CPU solvers only (MIT); built without the CUDA solvers |
| zebrad features | `default-release-binaries internal-miner` (TCASH networks only) |
| Rust | 1.100.0 (zebrad, tcash-keygen, tcash), 1.95.0 (tcash-wallet) |
| Build container | `rust:1.100.0-bookworm@<digest>`, Debian snapshot `<DEBIAN_SNAPSHOT>` |
| macOS build | macOS `<version>`, Xcode command line tools `<clang version>`, SDK `<version>`, protoc `<version>` (from the macOS archive's `BUILD-INFO.txt`) |

SHA-256 of each binary in the archives (`BINARIES.sha256` from each build, Linux then macOS):

```
<paste BINARIES.sha256>
```

## Known issues

- <Issue, and what to do about it. Or "None known.">

## Upgrading

<First release: delete this section. Later: what to stop, replace and restart; whether the state
directory is reused or must be resynced; for the Docker image, `docker pull`, `docker rm -f
tcash-node` and the same `docker run`.>
