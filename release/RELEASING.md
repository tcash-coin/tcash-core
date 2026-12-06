# Releasing TCASH

How a TCASH release is built, checked, signed and published. The first release is the public
Testnet release (PLAN P24, P25, P48): Linux x86-64 and macOS Apple Silicon binaries, and the
multi-arch `tcash-node` Docker image. Windows users run the Linux release in WSL 2 or the Docker
image; so do Intel Macs and Linux on ARM (Docker). The two archives are built on two machines and
covered by **one `SHA256SUMS`, signed once** ([Release order](#release-order-two-archives-one-signature)).

| File | Purpose |
|---|---|
| [`build.sh`](build.sh) | Builds the release tarball and `SHA256SUMS` from a commit, in the pinned container |
| [`Dockerfile.build`](Dockerfile.build) | The build container: every toolchain and package pin |
| [`build-in-container.sh`](build-in-container.sh) | The build itself, its checks and the packaging |
| [`check-reproducible.sh`](check-reproducible.sh) | Builds twice, or against a published `SHA256SUMS`, and compares (`--macos`: the macOS archive) |
| [`build-macos.sh`](build-macos.sh), [`README-binaries-macos.txt`](README-binaries-macos.txt) | The macOS Apple Silicon archive, built on an Apple Silicon Mac ([macOS](#macos-apple-silicon)) |
| [`build-cuda.sh`](build-cuda.sh), [`Dockerfile.build-cuda`](Dockerfile.build-cuda), [`build-cuda-in-container.sh`](build-cuda-in-container.sh), [`README-cuda.txt`](README-cuda.txt) | The separate GPL GPU miner package ([GPU miner package](#gpu-miner-package)) |
| [`RELEASE-NOTES-TEMPLATE.md`](RELEASE-NOTES-TEMPLATE.md) | Release notes, including the verification instructions for users |
| [`install.sh`](install.sh) | The one-line installer (`curl -fsSL https://tcash.one/install.sh \| sh`, PLAN P57), a release file ([One-line installer](#one-line-installer)); tested by `tools/install-sh-test.sh` |
| [`../docker/tcash-node/`](../docker/tcash-node/README.md) | The `tcash-node` image |

## What a release contains

| Artifact | Contents |
|---|---|
| `tcash-<version>-linux-x86_64.tar.gz` | `zebrad` (release features and the internal miner; TCASH networks only), `tcash-wallet` and `tcash-wallet-zebra`, `tcash-keygen`, `tcash-nheqminer` (CPU solvers only), the `tcash` CLI (`cli/`, PLAN P41), licences, `README.txt`, `BUILD-INFO.txt` |
| `tcash-nheqminer-cuda-<version>-linux-x86_64.tar.gz` | **Separate, GPL-3.0:** `tcash-nheqminer-cuda` (nheqminer with the NVIDIA CUDA solver `cuda_djezo`), its GPU self-test (`gpu-selftest.sh`, `tcash-verify`), `COPYING` (GPL-3.0), MIT licence, tcash-verify's MIT and Apache-2.0 licences, `README.txt`, `BUILD-INFO.txt`. Never inside the main tarball; `tcash install --gpu` fetches it ([GPU miner package](#gpu-miner-package)) |
| `tcash-<version>-macos-aarch64.tar.gz` | The same programs for macOS 11 or newer on Apple Silicon, **without `tcash-nheqminer`** (the pool miner is Linux x86-64 only), unsigned ([macOS](#macos-apple-silicon)) |
| `install.sh` | The one-line installer, `release/install.sh` of the release commit; both build scripts copy it next to their archive and list it in their `SHA256SUMS` |
| `IMAGE-DIGESTS` | The `tcash-node` image's digests (PLAN P56 (6)): the multi-arch index (what `docker pull <image>@sha256:…` names) and the per-architecture image manifests, with the commit it was built from. Generated once the image is pushed, before `SHA256SUMS` is signed ([Release order](#release-order-two-archives-one-signature), step 3) |
| `SHA256SUMS` | The SHA-256 of every archive (Linux, macOS, the GPU package), of `install.sh` and of `IMAGE-DIGESTS`, one line each |
| `SHA256SUMS.minisig` | The minisign signature of `SHA256SUMS`, made once over all lines; with the Testnet release key for Testnet releases, with the Mainnet release key for Mainnet ([Signing](#signing)) |
| `ghcr.io/tcash-coin/tcash-node:<version>` | zebrad and `tcash-keygen` for `linux/amd64` and `linux/arm64`; verified through `IMAGE-DIGESTS` (pull by digest). `:testnet` is a moving tag for the newest Testnet release |

The binaries need glibc 2.36 or newer (Debian 12, Ubuntu 24.04, Fedora 37 or newer), because the
build container is Debian 12. `zebrad` and the wallet bundle RocksDB and use the system's `libstdc++.so.6` and
`libgcc_s.so.1` (GCC 12's or newer, which those systems have); `tcash-nheqminer` bundles Boost,
libsodium and the C++ runtime.

**Never in a release:** the `zcash-networks` feature (CHANGES Z11; both build scripts refuse it),
and the GPL-3.0 CUDA solver `cuda_djezo` (the build passes `-DUSE_CUDA_DJEZO=OFF` and checks it).

## GPU miner package

PLAN-ONBOARDING §7.1 (owner, 2026-12-04): NVIDIA GPU mining ships now, as a **separate GPL-3.0
package**. `cuda_djezo` is GPL-3.0, so a miner built with it is GPL-3.0 as a whole; it stays out of
the main (MIT/Apache) tarball, which `build-in-container.sh` checks.

```sh
release/build-cuda.sh <version>            # -> release/dist-cuda/tcash-nheqminer-cuda-<version>-linux-x86_64.tar.gz
cat release/repro/a/SHA256SUMS release/dist-cuda/SHA256SUMS > SHA256SUMS   # then sign this file
```

- **Build:** `Dockerfile.build-cuda` is the release container's base plus NVIDIA's CUDA 12.6
  compiler and runtime (from NVIDIA's Debian 12 repository, its key checked by fingerprint). No GPU
  is needed to build. Boost, libsodium and the C++ runtime are linked in. From the user's system
  come glibc, the driver's `libcuda.so.1` and, since GPU1 (PLAN P44), the **CUDA runtime
  `libcudart.so.12`**, linked dynamically (CMake `CMAKE_CUDA_RUNTIME_LIBRARY=Shared`; RUNPATH
  `/usr/local/cuda/lib64:/usr/local/cuda-12/lib64`). The build checks all of this (`readelf`
  NEEDED and RUNPATH, `cudaMalloc` imported, no static `cudart` symbols, `ldd`). Users need the
  CUDA runtime 12.6 or newer (12.x) installed: README-cuda.txt says how, `tcash doctor` checks it.
- **GPUs:** GPU code for Maxwell, Pascal, Volta, Turing, Ampere, Ada and Hopper (sm_50, 52, 60, 61,
  70, 75, 80, 86, 89, 90) and PTX for compute_90, which the driver compiles for newer GPUs
  (Blackwell); the build checks the list with `cuobjdump`. `cuda_djezo` uses the `*_sync` warp
  intrinsics and `__syncwarp()` since GPU1 (CHANGES). CUDA 12 is the last series that builds for
  Maxwell and Pascal; CUDA 13 would drop them.
- **Not reproducible like the main tarball:** NVIDIA's repository has no snapshots, so the exact
  CUDA packages are recorded in `BUILD-INFO.txt` rather than pinned; `check-reproducible.sh` does not
  cover this package.
- **Licence obligations:** publish the source of the exact commit first (the miner's "Release
  checklist" in `docs/tcash/mining.md`), name it in the release notes next to the package, and ship
  `COPYING` (the build does). The package contains no NVIDIA code but our own compiled kernels:
  the CUDA runtime is no longer linked in (PLAN P44), so the earlier question of shipping NVIDIA's
  runtime inside a GPL-3.0 program does not arise for this package. The program still uses
  NVIDIA's proprietary driver and runtime at run time (from the user's system), as every CUDA
  program does.
- **Signing:** one `SHA256SUMS` lists both archives and is signed once (`TCASH <version>`).
  `tcash install --gpu` verifies the signature and the trusted comment exactly as for the main
  tarball, then installs `bin/tcash-nheqminer-cuda` with its own manifest (`bin/MANIFEST-gpu.json`).
- **Check on an NVIDIA machine** before publishing (Linux x86-64, driver with CUDA ≥ 12.0, the
  CUDA runtime 12.6 or newer, at least one Volta-or-newer GPU, e.g. Ampere or Ada; Pascal too if
  available): unpack, then the package's own `./gpu-selftest.sh` (it uses the `tcash-verify` next to
  it; from a source tree: `infra/nheqminer/gpu-selftest.sh <miner> <tcash-verify>`) must print `PASS` (every GPU, and all GPUs at once: every solution valid under `TcashPoW` and
  invalid under `ZcashPoW`, at least 1.5 solutions per nonce), and `tcash mine start --pool … --gpu`
  must get shares accepted at a TCASH pool (docs/tcash/mining.md, "Check the GPU miner on an
  NVIDIA GPU").

## macOS (Apple Silicon)

PLAN P48: a native macOS download, unsigned (no Apple developer ID, no notarization) for the
Testnet. Built on an Apple Silicon Mac with the Xcode command line tools, rustup and protoc
(`brew install protobuf`):

```sh
release/build-macos.sh <version>               # -> release/dist-macos/tcash-<version>-macos-aarch64.tar.gz, SHA256SUMS, BINARIES.sha256
release/check-reproducible.sh --macos <version>   # or: build twice and compare (release/repro-macos/a is the release)
```

It builds the same commit with the same pinned Rust versions and features as the Linux build
(`git archive`, `--locked`, `SOURCE_DATE_EPOCH`, remapped paths, sorted archive with fixed owners
and times, `gzip -n`), and runs the same checks plus macOS ones: arm64 only, only macOS's own
libraries (`otool -L`), no outside `LC_RPATH`, the linker's ad-hoc signature verifies, no build
or home path in the binaries. It took about 12 minutes on an Apple Silicon Mac (6 jobs, crates
already downloaded); give it about 30 GB in `/private/tmp`.

**What isn't reproducible like the Linux archive.** There is no pinned build container for macOS:

- The Xcode command line tools (clang for RocksDB and the other C/C++ code, the linker `ld`, the
  macOS SDK) and Homebrew's `protoc` come from the build Mac. `BUILD-INFO.txt` records their
  versions; another Mac with other versions builds different bytes. Two builds on the same Mac
  with the same tools match (`check-reproducible.sh --macos`: REPRODUCIBLE on 2026-12-04, REL3-4).
- The output also depends on the macOS `tar` (bsdtar) and Apple's `gzip`, which come with macOS.
- `MACOSX_DEPLOYMENT_TARGET` is pinned (11.0), so a newer SDK doesn't raise the minimum macOS.
- The binaries carry no debug info (`strip=debuginfo`): on macOS it would only be absolute paths to
  the build's object files. Panics still name source files and lines.
- Whoever checks a published macOS archive needs the same Xcode version; the Linux archive is the
  one anyone can rebuild byte for byte.

**Unsigned binaries.** macOS refuses to run a downloaded program that isn't signed by an Apple
developer ID while it carries the quarantine attribute (`com.apple.quarantine`, set by browsers;
unpacking can pass it on). The archive's `README.txt` (`README-binaries-macos.txt`) and
`cli/AGENTS.md` tell users and agents to verify `SHA256SUMS` with minisign and the archive with
`shasum -a 256 -c` first, and only then `xattr -dr com.apple.quarantine .` in the unpacked
directory (or Control-click > Open in the Finder; on macOS 15 and newer, System Settings > Privacy
& Security > Open Anyway). `tcash install` removes the attribute itself from the binaries it has
verified against the signed `SHA256SUMS`, and only from those, and says so (`macos_quarantine` in
`cli/SCHEMA.md`). Signing with a developer ID and notarizing is for a later, signed release
(PLAN P46).

## One-line installer

PLAN P57: `curl -fsSL https://tcash.one/install.sh | sh` installs the newest release, like
rustup's, uv's and Deno's installers. The script is `release/install.sh`; every release attaches
the copy of its own commit, listed in the signed `SHA256SUMS`, and the website serves
`https://tcash.one/install.sh` from the **latest** release (the website repository's job: fetch
`releases/latest/download/install.sh` and check it against the signed `SHA256SUMS` when
publishing). The script reads the newest version from GitHub's
`releases/latest/download/SHA256SUMS` (or takes `--version`), then downloads `SHA256SUMS`,
`SHA256SUMS.minisig` and the archive from that version's `download/<version>/` (so a release
published meanwhile can't mix files), over HTTPS only, checks the archive's SHA-256 against
`SHA256SUMS`, verifies `SHA256SUMS.minisig` with the Testnet key **only if `minisign` is
installed**, then runs the archive's `tcash install`, which verifies the signature with the key
built into `tcash` in every case. So the first install trusts HTTPS and GitHub for the script and
the `tcash` that checks the rest, like those tools; the manual minisign steps (Verify, below) stay
the way to check everything yourself. The key in the script must equal `names.rs`'s (a `cargo
test` checks it); a new release key changes both in one reviewed change. Test it with
`tools/install-sh-test.sh` (a signed fake release; needs `minisign`) and `shellcheck -s sh
release/install.sh` before a release.

## Release order: two archives, one signature

The Linux and macOS archives and the image are built on different machines, but the release has
one `SHA256SUMS` and one signature over it. `tcash install` picks its platform's line from it.
Everything the signature covers must exist before it is made: the image is built and pushed, and
`IMAGE-DIGESTS` written, **before** the merge and the signature (audit T8; v0.1.0-testnet was
released in this order).

1. **Linux x86-64 machine:** `release/check-reproducible.sh <version>` → `release/repro/a/`
   (`tcash-<version>-linux-x86_64.tar.gz`, `install.sh`, `SHA256SUMS`); the GPU package
   (`release/build-cuda.sh <version>` → `release/dist-cuda/`).
2. **A Mac (Apple Silicon):** `release/check-reproducible.sh --macos <version>` (or
   `release/build-macos.sh <version>`) → `tcash-<version>-macos-aarch64.tar.gz`, `install.sh` and
   its `SHA256SUMS`.
3. **The image:** build and push `ghcr.io/tcash-coin/tcash-node:<version>` for both
   architectures from a `git archive` of the tag (`docker/tcash-node/README.md`, "Multi-arch";
   checklist step 8), then write `IMAGE-DIGESTS` from the registry. `COMMIT` is the full commit
   the image was built from (its `TCASH_COMMIT`); the attestation manifests (`unknown/unknown`)
   are left out. Needs `docker buildx` and `jq`:

   ```sh
   VERSION=<version> COMMIT=<full commit> IMAGE=ghcr.io/tcash-coin/tcash-node
   manifest=$(docker buildx imagetools inspect "$IMAGE:$VERSION" --format '{{json .Manifest}}')
   index=$(printf '%s' "$manifest" | jq -r .digest)
   {
     echo "# TCASH $VERSION: tcash-node Docker image, built from commit $COMMIT"
     echo "# Pull by digest to get exactly this image, e.g.:"
     echo "#   docker pull $IMAGE@$index"
     echo "$IMAGE:$VERSION  $index  multi-arch index"
     printf '%s' "$manifest" | jq -r '.manifests[] | select(.platform.os != "unknown")
       | "\(.platform.os)/\(.platform.architecture)  \(.digest)"'
   } > IMAGE-DIGESTS
   cat IMAGE-DIGESTS        # the index line, then linux/amd64 and linux/arm64
   ```

   (Run against `v0.1.0-testnet` with its commit, this reproduces that release's `IMAGE-DIGESTS`
   byte for byte.)
4. **Collect** every archive, `install.sh`, `IMAGE-DIGESTS` and every partial `SHA256SUMS` in one
   directory, and merge them, adding the line for `IMAGE-DIGESTS`; both builds list the same
   `install.sh` line, which `sort -u` keeps once; every name must then appear once (two different
   `install.sh` lines mean the builds were not of one commit: stop), and every file must match:

   ```sh
   { cat linux/SHA256SUMS cuda/SHA256SUMS macos/SHA256SUMS; sha256sum IMAGE-DIGESTS; } | sort -u > SHA256SUMS
   test "$(awk '{print $2}' SHA256SUMS | sort | uniq -d)" = ""    # no name twice
   grep -q '  IMAGE-DIGESTS$' SHA256SUMS                           # the image is covered
   sha256sum -c SHA256SUMS                                         # with all files here: every line OK
   ```

5. **Sign once** with the release key of the release's network (PLAN P48; [Signing](#signing)):
   `minisign -S -s <secret key> -m SHA256SUMS -t "TCASH <version>"`, then verify as a
   user would: `minisign -V -P <public key> -m SHA256SUMS`. Never sign before step 3: an image
   pushed after the signature is not covered by it, and `SHA256SUMS` can't change once signed.
6. Publish all archives, `install.sh`, `IMAGE-DIGESTS`, `SHA256SUMS` and `SHA256SUMS.minisig`
   together (checklist step 12). Anyone can check the Linux archive against it:
   `release/check-reproducible.sh <version> <version> --against SHA256SUMS` compares only the
   line of the archive it built.

## Reproducible builds

Anyone with git and Docker can rebuild a release and get the same bytes.

**What is pinned**

| Input | Pin |
|---|---|
| Source | A git commit. The build uses `git archive` of it, never the working tree |
| Rust dependencies | Each project's `Cargo.lock` (`--locked`; `cli/` has its own): crates.io checksums, and one git revision (`librocksdb-sys`, wallet backend) |
| Rust | 1.100.0 for zebrad and tcash-keygen (`zebra/rust-toolchain.toml`) and for `tcash` (`cli/rust-toolchain.toml`), 1.95.0 for the wallet (`wallet/rust-toolchain.toml`). The build fails if a `rust-toolchain.toml` names a version the container doesn't have |
| Base image | `rust:1.100.0-bookworm`, by digest, in `Dockerfile.build` |
| Dockerfile syntax (BuildKit frontend) | `docker/dockerfile:1.12`, by digest, in the first line of `Dockerfile.build`, `Dockerfile.build-cuda` and `docker/tcash-node/Dockerfile` |
| The wallet's Rust (1.95.0) | Installed by `rustup` in `Dockerfile.build` by version: rustup checks each component against the SHA-256 in the Rust project's channel manifest, fetched over HTTPS. Not pinned by a hash in this repository (a residual trust in static.rust-lang.org) |
| Build settings | None from the caller's shell: `build.sh` refuses `ZEBRAD_FEATURES`, `WALLET_FEATURES`, `TCASH_SKIP_CHECKS` and `TCASH_COMPONENTS` unless `TCASH_NOT_A_RELEASE=1`, and then `BUILD-INFO.txt` and `check-reproducible.sh` say NOT A RELEASE |
| C/C++ compilers, CMake, fasm, Boost, libsodium, protoc | Debian 12 packages from `snapshot.debian.org` at the time `DEBIAN_SNAPSHOT` in `Dockerfile.build` |
| Paths, time, locale | Fixed paths in the container (also remapped out of the binaries), `SOURCE_DATE_EPOCH` = the commit's time, `LC_ALL=C.UTF-8`, `TZ=UTC`, `CARGO_INCREMENTAL=0` |
| Tarball | Sorted names, fixed owner and times, `gzip -n` |

The build always runs as `linux/amd64`. On another kind of machine (an Apple Silicon Mac), Docker
emulates it, which is several times slower. Give Docker at least 8 GB of memory, and don't run
another build beside it: RocksDB's compiler jobs are killed when memory runs out.

**Check that two builds match byte for byte**

```sh
release/check-reproducible.sh v0.1.0-testnet            # builds the tag twice and compares
```

It prints `REPRODUCIBLE: <sha256>  tcash-v0.1.0-testnet-linux-x86_64.tar.gz` and exits 0, or shows
which binary differs (`BINARIES.sha256`) and exits 1. For a stronger check, run it on a second
machine, or compare one build with what was published:

```sh
release/check-reproducible.sh v0.1.0-testnet v0.1.0-testnet --against SHA256SUMS
```

To try the scripts before a tag exists: `release/check-reproducible.sh v0.0.0-test HEAD`.
`TCASH_BUILD_PLATFORM=linux/arm64` builds for arm64 instead, without the miner. That is only for
testing these scripts on an arm64 machine: it is not a release target.

**Changing a pin** (new Rust, new base image, newer Debian snapshot): change `Dockerfile.build` (and
the matching lines in `docker/tcash-node/Dockerfile`), run `check-reproducible.sh` again, and list
the new pins in the release notes. Old releases stay reproducible from their own commit.

## Signing

**Decided (PLAN P32):** `SHA256SUMS` is signed with **minisign** (Ed25519). Users check the
signature of `SHA256SUMS`, then the archive against `SHA256SUMS`.

> **Testnet releases (PLAN P48)** are signed with a Testnet-only key. It is built into `tcash install`
> (`cli/tcash-core/src/names.rs`). **Mainnet releases will be signed with a separate Mainnet key**,
> created before Mainnet and added in a reviewed change.
>
> ```
> TCASH Testnet release public key (minisign): RWQhQI/O/oXYsI2T87+xYkDtgZ2aSz460gqTzoPbF8yN8XzeYFHmIYaa
> Key ID:                                      B0D885FECE8F4021
> ```

How the secret keys are created, stored and backed up, and who signs, is in the team's private signing
runbook. What the repository needs:

- **Publish the public key** in three places that an attacker would have to change together: this file
  and the README (in the repository), the website, and every release's notes.
- **Build it into `tcash`:** the second line of a minisign `.pub` file goes into
  `RELEASE_PUBLIC_KEYS` in `cli/tcash-core/src/names.rs`, in a reviewed change (CHANGES row).
  Until then `tcash install` can't verify a release (exit 5) and the bootstrap below fails.
- If the key is lost or exposed: announce it on the website and in the repository, create a new
  key, and re-sign the current release's `SHA256SUMS` with it. minisign has no key revocation, so
  the announcement is the revocation (and a `tcash` release that drops the old key from
  `RELEASE_PUBLIC_KEYS`).

**Sign a release (checklist step 9)**

1. Note the SHA-256 of the merged `SHA256SUMS` (`sha256sum SHA256SUMS`) on the machine that merged
   it, and check it again where the key signs. It must list `IMAGE-DIGESTS` (the image is pushed
   and its digests written first: [Release order](#release-order-two-archives-one-signature)).
2. Sign: `minisign -S -s <secret key> -m SHA256SUMS -t "TCASH <version>"`, or with a minimum
   version, `-t "TCASH <version> min=<version>"` ([Revoking a release](#revoking-a-release)).
   This writes `SHA256SUMS.minisig`. The `-t` text is signed too, and shown to users who verify.
   `tcash install` accepts exactly these two forms, and only if every archive in `SHA256SUMS`
   is of `<version>`.
3. Verify `SHA256SUMS.minisig` as a user would before publishing:

**Verify (users)**

```sh
minisign -V -P <TCASH release public key> -m SHA256SUMS      # needs SHA256SUMS.minisig next to it
sha256sum -c --ignore-missing SHA256SUMS                     # macOS: shasum -a 256 -c --ignore-missing SHA256SUMS
```

The first command must print `Signature and comment signature verified` and
`Trusted comment: TCASH <version>`; the second, `tcash-<version>-linux-x86_64.tar.gz: OK` (or
`…-macos-aarch64.tar.gz: OK`), and `IMAGE-DIGESTS: OK` when it was downloaded too; the image is
then pulled by the index digest that file names (`docker pull
ghcr.io/tcash-coin/tcash-node@sha256:<index digest>`). On macOS, then `xattr -dr com.apple.quarantine .` in the unpacked
directory ([macOS](#macos-apple-silicon)).
minisign is packaged by Debian, Ubuntu, Fedora, Arch, Homebrew and others (`minisign`).

**Then install with `tcash` (users; the archive's README.txt).** In the download directory:

```sh
tar -xzf tcash-<version>-linux-x86_64.tar.gz && cd tcash-<version>-linux-x86_64
./tcash init --network testnet
./tcash install --url ..                 # verifies SHA256SUMS.minisig again, with the built-in key
export PATH="$HOME/.tcash/bin:$PATH"     # `tcash` installs itself there too
```

`install --url ..` reads `SHA256SUMS`, `SHA256SUMS.minisig` and the archive from the download
directory (no network), checks the signature with the key built into `tcash` and the trusted
comment `TCASH <version>`, and installs every binary, `tcash` included, into `~/.tcash/bin/`
(`bin/MANIFEST.json` records the release and the signature). The manual minisign check above
comes first all the same: it is what makes the `tcash` being run trustworthy. Plain
`./tcash install` would do the same from the newest release on GitHub; `./tcash install
--from-dir .` installs the unpacked binaries without a signature check (as local builds, which
`tcash doctor` then warns about). `tcash update` later fetches newer releases, `tcash` included.

**Revoking a release (minimum version; audit FC-15).** `tcash install` and `tcash update` refuse
a release older than the installed one (or the same version with another archive) unless
`--allow-downgrade`, and accept release URLs only over `https://` (or `file://` and paths), so a
mirror, the hosting account or a network attacker can't serve an older, validly signed release
in place of the newest. To revoke releases with a known problem, sign the next release with
`-t "TCASH <version> min=<oldest safe version>"`: every `tcash` that installs it records the
minimum (`minimum_version` in `bin/MANIFEST.json`) and from then on refuses anything older, even
with `--allow-downgrade`. The minimum can only rise. Say in the release notes which versions are
revoked and why. A user who has not updated yet is protected once `tcash update` fetches the new
release (the default URL is always the newest).

**The daily update check (PLAN P54).** Every `tcash` (from v0.1.0-testnet on) reads the newest
release's `SHA256SUMS` and `SHA256SUMS.minisig` from GitHub's `releases/latest/download/` once a
day, verifies them like `tcash install`, and tells the person when the version is newer than
theirs; with a `min=` above their version it says that version is no longer supported. So a
release reaches users only once it is GitHub's **latest** release (not a draft or pre-release),
and its signature must verify: a mis-signed release is silently ignored by the check.

**What this does not protect (freshness; FC-15e).** The checks above are relative to what is
already installed; a signature says nothing about how recent a release is. So:

- A **fresh install** (an empty `~/.tcash`, or `tcash install --url` from a copy someone hands
  over) accepts **any** validly signed release, including a revoked one: there is no installed
  minimum to compare with yet. `min=` protects only machines that have installed a release
  carrying it.
- An install **held** on a mirror (or a network path) that keeps serving an old release never
  sees a newer `min=`: it stays on what it has, and `tcash update` reports nothing newer.

The defences are outside `tcash`: publish the newest version and the revoked ones in the release
notes, on the website and in the channels the public key is published in; tell users to check the
version they install against them; keep the default URL on GitHub's `latest`. A signed expiry
date in the trusted comment (refusing a release, on a fresh install, once its date has passed by
more than a grace period) would close the first gap, at the price of re-signing releases
periodically and depending on the local clock; it is not implemented (an owner decision, if
wanted).

**The Docker image (audit FC-16): verified through its digests (decided, PLAN P56 (6)).** The
image itself is not signed (no cosign for the Testnet). Its digests are written to `IMAGE-DIGESTS`
(the multi-arch index and each architecture's manifest), and that file is listed in `SHA256SUMS`
before it is signed, so the minisign signature covers the image: a user verifies `SHA256SUMS`,
checks `IMAGE-DIGESTS` against it, and pulls `ghcr.io/tcash-coin/tcash-node@sha256:<index digest>`;
Docker checks the digest on every pull. The docs and release notes pull by digest; `:testnet` is
only the moving tag for the newest Testnet release, and whoever can push to the registry can move
it. The image is built from a `git archive` of the tag with its full commit as `TCASH_COMMIT` (the
build fails without it), not from a working tree (`docker/tcash-node/README.md`, "Build the
image").

## Checklist

For a release named `<version>` (for example `v0.1.0-testnet`). Tags are `v<major>.<minor>.<patch>`
with `-testnet` while only the Testnet exists. The image carries the same version tag, and the
moving tag `testnet` points at the newest Testnet release. There is no `latest` tag (P32).

**Before the tag**

1. [ ] Everything for the release is merged on `main`, and the full suites pass on Linux x86-64 at
   that commit (CLAUDE.md, "Testing"). For the first release: PQ3 is merged and the Testnet has
   been reset (P24), and the live Testnet runs this code. (On 2026-12-04 a node built from `main`
   connected to the live Testnet nodes but could not sync past the genesis block: the live chain
   was still the one from before the reset.)
   **Checkpoints first (audit T5):** regenerate TCASH Testnet checkpoints from our own synced node
   and compare with the explorer, then merge the new list before the suites run. On a machine whose
   zebrad is fully synced to the live Testnet (cookie auth as in production):
   `tools/tcash-testnet-checkpoints.py --rpc http://127.0.0.1:18532 --cookie <cache_dir>/.cookie > node.txt`,
   then `tools/tcash-testnet-checkpoints.py --explorer https://explorer.tcash.one/testnet/api/v2 --compare node.txt`
   (it must say the file agrees). Copy `node.txt` over
   `zebra/zebra-chain/src/parameters/checkpoint/tcash-test-checkpoints.txt`, update the recorded last
   checkpoint and tip in `zebra-chain/src/parameters/network/tests/tcash.rs`
   (`TCASH_TESTNET_LAST_CHECKPOINT`), and add a CHANGES.md row
   naming the node, the tip and the comparison (PLAN I9). The script stops 1,000 blocks below the
   tip and checks every block's link to its parent. Never take the list from the explorer alone,
   and never ship it after a Testnet reset until the new chain has been regenerated this way (the
   reset leaves it genesis-only).
2. [ ] zebrad's built-in TCASH Testnet seeder list names `testnet.seeder.tcash.one:18533`
   (`DEFAULT_TCASH_TESTNET_PEERS` in `zebra/zebra-network/src/config.rs`; it is empty as of REL1).
   This is a separate, reviewed Zebra change (owner's decision 2026-12-03, P32). Check: a node
   whose config only sets `network = "TcashTestnet"` finds peers.
3. [ ] `cli/Cargo.toml`'s workspace `version` is the release's number (`v0.1.1-testnet` → `0.1.1`), so `tcash --version`
   names it (update `cli/Cargo.lock` with `cargo update -w`). The release public key is built into `tcash` (`RELEASE_PUBLIC_KEYS` in
   `cli/tcash-core/src/names.rs`, "Signing"): without it the archive's `tcash install` fails.
   The facts users will read are current: the genesis hash, ports and seeder in
   `docs/tcash/operators.md`, `docs/tcash/mining.md`, `release/README-binaries.txt` and
   `docker/tcash-node/README.md`.
4. [ ] `release/check-reproducible.sh v0.0.0-test HEAD` passes on the Linux x86-64 machine, with
   no `SKIPPED` line among the miner checks (they need a CPU with AVX2).
5. [ ] `docker/tcash-node/test-entrypoint.sh` passes; the image builds, and
   `docker/tcash-node/test-image.sh <image>` passes on amd64 and on arm64.

**Tag and build**

6. [ ] Tag the commit and push the tag: `git tag -a <version> -m "TCASH <version>"`, then
   `git push origin <version>`. A pushed tag is never moved: a mistake means a new version.
7. [ ] Build the archives: `release/check-reproducible.sh <version>` on the Linux x86-64 machine.
   Keep `release/repro/a/`: the tarball and `SHA256SUMS` in it are the release files. Build the GPU
   package (`release/build-cuda.sh <version>`), check it on an NVIDIA machine
   ([GPU miner package](#gpu-miner-package)), and keep its `SHA256SUMS` line.
   On an Apple Silicon Mac: `release/check-reproducible.sh --macos <version>` (keep
   `release/repro-macos/a/`). **Don't sign yet** (step 9). `BINARIES.sha256` is a build
   diagnostic (it narrows a mismatch down to one binary), not a release file: it is not signed and
   is not published.
8. [ ] Build and push the image for both architectures from a `git archive` of the tag
   (`docker/tcash-node/README.md`, "Multi-arch"), tagged `<version>`. Run
   `docker/tcash-node/test-image.sh ghcr.io/tcash-coin/tcash-node:<version>` on an amd64 and an
   arm64 machine, and sync one node to the Testnet tip. Then write `IMAGE-DIGESTS` with the
   command in [Release order](#release-order-two-archives-one-signature), step 3, and check it
   names the index and both `linux/amd64` and `linux/arm64`. The image is verified through
   these digests in the signed `SHA256SUMS` (decided, PLAN P56 (6); "Signing"); it is not
   cosign-signed. Moving `:testnet` waits for step 9.
9. [ ] Merge and sign. **Required before signing** (audit FC-32 (d)): a second machine, not the one
   that built the release, runs `release/check-reproducible.sh <version> <version> --against
   SHA256SUMS` (the main tarball's line) and prints `REPRODUCIBLE`; the key then signs what two
   machines built. Merge the three partial `SHA256SUMS` and the line for `IMAGE-DIGESTS` into one
   and sign it once with the release key of the network
   ([Release order](#release-order-two-archives-one-signature), steps 4–5; "Signing"). Then move
   the `testnet` tag to the signed image:
   `docker buildx imagetools create -t ghcr.io/tcash-coin/tcash-node:testnet ghcr.io/tcash-coin/tcash-node@<index digest from IMAGE-DIGESTS>`.
10. [ ] Smoke-test the tarball on a clean Debian 12 or Ubuntu 24.04 machine that isn't the build
   machine: unpack, `./zebrad --version` shows the tag's commit, and a node with
   `network = "TcashTestnet"` syncs to the Testnet tip and mines a block. Then, as a new user
   with an empty `~/.tcash`, follow the archive's `README.txt` ("Get started with tcash") once
   `SHA256SUMS.minisig` exists: `./tcash install --url ..` must report `"signature_verified": true`
   and install `tcash` into `~/.tcash/bin`, and `tcash doctor` must pass after `tcash node start`.
   The same on an Apple Silicon Mac that isn't the build Mac, with the macOS archive downloaded
   **in a browser** (so it is quarantined), following its `README.txt`: after `xattr -dr
   com.apple.quarantine .` the programs run, `./tcash install --url ..` reports
   `"macos_quarantine": {"cleared": true, …}`, and the node syncs and mines a block.
**Publish**

11. [ ] Publish the source first (P16, P19): the cleaned public repository, including
   `infra/nheqminer` at the release commit. The miner binary must not be distributed before its
   source is public (`docs/tcash/mining.md`, "Release checklist").
12. [ ] Write the release notes from `RELEASE-NOTES-TEMPLATE.md` (the image's digests copied from
    `IMAGE-DIGESTS`). Create the GitHub release on the
    public repository from the tag, and attach both archives (Linux and macOS), the GPU package,
    `install.sh`, `IMAGE-DIGESTS`, `SHA256SUMS` and `SHA256SUMS.minisig`. Mark it the **latest** release (the
    installer and `tcash update` read `releases/latest/download/`). Then the website serves this
    release's `install.sh` at `https://tcash.one/install.sh` (checked against the signed
    `SHA256SUMS`), and on a clean Linux x86-64 machine and a clean Apple Silicon Mac `curl -fsSL
    https://tcash.one/install.sh | sh`, `tcash init`, `tcash mine start` install this version,
    report `"signature_verified": true` in `tcash install`'s manifest (`~/.tcash/bin/MANIFEST.json`)
    and mine a block.
13. [ ] On a machine that had no part in the build: download the release files, and follow the
    notes' "Verify your download" exactly as written, including the image: `IMAGE-DIGESTS` checks
    against the signed `SHA256SUMS`, and `docker pull` by its index digest works.
14. [ ] Make the `tcash-node` package on ghcr.io public.
15. [ ] Record the release in the project status, and update the website's download links.

**If something is wrong after publishing:** don't replace files or move tags. Publish a new patch
version, and mark the bad release as withdrawn in its notes, with the reason.
