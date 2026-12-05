# syntax=docker/dockerfile:1.12@sha256:93bfd3b68c109427185cd78b4779fc82b484b0b7618e36d0f104d4d801e66d25
#
# The `tcash-node` image (PLAN P25): zebrad on TCASH Testnet with the built-in CPU miner,
# configured by environment (entrypoint.sh), for linux/amd64 and linux/arm64.
#
# Build from a `git archive` of a commit, never from a working tree (README.md in this directory
# has the commands, multi-arch included):
#
#   C=$(git rev-parse HEAD); git archive --format=tar "$C" | docker build \
#     -f docker/tcash-node/Dockerfile --build-arg TCASH_COMMIT="$C" \
#     --build-arg SOURCE_DATE_EPOCH="$(git log -1 --format=%ct "$C")" -t tcash-node -
#
# TCASH_COMMIT is required (the full 40-hex commit); the build fails without it (audit FC-16).
# The build stage uses the same pins as the release build container (release/Dockerfile.build):
# keep the base image digest and the Debian snapshot in step with it.

# rust:1.100.0-bookworm (multi-arch index digest); the toolchain pinned in zebra/rust-toolchain.toml
FROM rust:1.100.0-bookworm@sha256:75d26c23c24cc6ea1cdabf0714a6bff8fd7bf3248716043fd7ae86dac7f41b94 AS build
SHELL ["/bin/bash", "-euo", "pipefail", "-c"]

ARG DEBIAN_SNAPSHOT=20261201T000000Z
RUN rm -f /etc/apt/sources.list /etc/apt/sources.list.d/*; \
    echo "deb [check-valid-until=no] http://snapshot.debian.org/archive/debian/${DEBIAN_SNAPSHOT} bookworm main" \
        > /etc/apt/sources.list; \
    echo "deb [check-valid-until=no] http://snapshot.debian.org/archive/debian/${DEBIAN_SNAPSHOT} bookworm-updates main" \
        >> /etc/apt/sources.list; \
    echo "deb [check-valid-until=no] http://snapshot.debian.org/archive/debian-security/${DEBIAN_SNAPSHOT} bookworm-security main" \
        >> /etc/apt/sources.list; \
    apt-get -o Acquire::Retries=5 update; \
    apt-get -o Acquire::Retries=5 install -y --no-install-recommends clang libclang-dev protobuf-compiler pkg-config; \
    rm -rf /var/lib/apt/lists/*

# Release features plus the internal miner. Never add `zcash-networks` (CHANGES Z11).
ARG FEATURES="default-release-binaries internal-miner"
# The commit zebrad reports in `zebrad --version` and the image's revision label (the build has
# no .git directory). Required: the full commit of the `git archive` the context was made from.
ARG TCASH_COMMIT=""
ARG SOURCE_DATE_EPOCH=0
ARG TARGETARCH

ENV CARGO_HOME=/build/cargo \
    CARGO_INCREMENTAL=0 \
    SOURCE_DATE_EPOCH=${SOURCE_DATE_EPOCH} \
    RUSTFLAGS="--remap-path-prefix=/build/tcash=/tcash --remap-path-prefix=/build/cargo=/cargo"

WORKDIR /build/tcash
# zebrad builds every librustzcash crate from this repository (tools/check-librustzcash-from-repo.sh).
COPY zebra zebra
COPY librustzcash librustzcash
COPY tools/tcash-keygen tools/tcash-keygen

# The registry cache only saves downloads on a rebuild: --locked pins every crate by checksum.
RUN --mount=type=cache,id=tcash-node-registry-${TARGETARCH},target=/build/cargo/registry \
    cd zebra; \
    case " ${FEATURES} " in *zcash-networks*) echo "never build tcash-node with zcash-networks" >&2; exit 1 ;; esac; \
    [[ "${TCASH_COMMIT}" =~ ^[0-9a-f]{40}$ ]] || \
        { echo "--build-arg TCASH_COMMIT=<full commit hash> is required (build from git archive of that commit)" >&2; exit 1; }; \
    export SHORT_SHA="${TCASH_COMMIT:0:9}"; \
    export RUSTUP_TOOLCHAIN="$(sed -n 's/^channel *= *"\(.*\)"/\1/p' rust-toolchain.toml)"; \
    cargo build --release --locked --features "${FEATURES}" --package zebrad --bin zebrad; \
    install -D -m 0755 target/release/zebrad /out/zebrad; \
    # The offline key tool, so that a miner address can be created with the image alone.
    (cd ../tools/tcash-keygen && cargo build --release --locked && \
        install -D -m 0755 target/release/tcash-keygen /out/tcash-keygen); \
    # zebrad must carry its own RocksDB.
    ! ldd /out/zebrad | grep -i rocksdb

# debian:bookworm-slim (multi-arch index digest): the glibc zebrad was built against.
FROM debian:bookworm-slim@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e AS runtime

# A fixed, high UID that owns nothing on the host. Nothing is installed: the base image already
# has bash and coreutils, which is all the entrypoint and the healthcheck use.
RUN groupadd --gid 10001 tcash && \
    useradd --uid 10001 --gid 10001 --home-dir /data --no-create-home --shell /usr/sbin/nologin tcash && \
    mkdir /data && chown 10001:10001 /data && chmod 0700 /data && \
    rm -rf /var/log/* /var/cache/ldconfig/aux-cache

COPY --from=build /out/zebrad /out/tcash-keygen /usr/local/bin/
COPY --chmod=0755 docker/tcash-node/entrypoint.sh /usr/local/bin/tcash-node-entrypoint
COPY --chmod=0755 docker/tcash-node/healthcheck.sh /usr/local/bin/tcash-node-healthcheck

ARG TCASH_COMMIT=""
LABEL org.opencontainers.image.title="tcash-node" \
      org.opencontainers.image.description="TCASH Testnet node (zebrad) with the built-in CPU miner" \
      org.opencontainers.image.licenses="MIT OR Apache-2.0" \
      org.opencontainers.image.revision="${TCASH_COMMIT}"

USER 10001:10001
WORKDIR /data
# The chain state, the generated zebrad.toml and the RPC cookie.
VOLUME /data
# TCASH Testnet P2P. Publishing it is optional (see EXTERNAL_ADDR). The RPC port is not exposed.
EXPOSE 18533

# zebrad shuts down cleanly on SIGINT.
STOPSIGNAL SIGINT
HEALTHCHECK --interval=30s --timeout=10s --start-period=2m --retries=3 CMD ["tcash-node-healthcheck"]

ENTRYPOINT ["tcash-node-entrypoint"]
CMD ["start"]
