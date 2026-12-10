# OCI image of teamcraft-bridge. Build from the repository root:
#
#   podman build --format docker -f containers/teamcraft-bridge.Containerfile -t teamcraft-bridge .
#
# `--format docker` keeps the HEALTHCHECK instruction (the OCI image format has none); orchestrators
# that run the image should configure the same command themselves: `teamcraft-bridge healthcheck`.
#
# Base images are pinned by tag and multi-arch index digest so builds are reproducible. Dependabot
# bumps both in the FROM lines; by hand, take the index digest
# (`docker buildx imagetools inspect <image>`, the top-level Digest), never a single-platform one.
#
# The encrypted local database (SQLCipher) links the system libcrypto; distroless "cc" ships it
# (OpenSSL 3 from the same Debian release as the build stage) along with libgcc_s.

FROM docker.io/library/rust:1.100.1-trixie@sha256:df62ac7989cb1de3fe91497ed50fdb5148534baafcb75bdabef0a5f7b965f7a2 AS build
ENV CARGO_INCREMENTAL=0 \
    CARGO_PROFILE_RELEASE_STRIP=symbols
WORKDIR /src
COPY . .
# rust-toolchain.toml would make rustup download a toolchain and the wasm target; the image's own
# Rust (pinned by the base image digest) is what we want.
RUN rm rust-toolchain.toml
RUN --mount=type=cache,id=teamcraft-cargo-registry,target=/usr/local/cargo/registry \
    --mount=type=cache,id=teamcraft-bridge-target,target=/src/target \
    cargo build --release --locked -p teamcraft-bridge --bin teamcraft-bridge \
 && install -D target/release/teamcraft-bridge /out/teamcraft-bridge \
 && mkdir -p /out/data

FROM gcr.io/distroless/cc-debian13:nonroot@sha256:147226966a55b5d45e282d5c504872f2b0abcc2ef2a3a7eba44f8e175f872bdd
LABEL org.opencontainers.image.title="teamcraft-bridge" \
      org.opencontainers.image.description="TeamCraft integration bridge: webhooks and logs into encrypted channels" \
      org.opencontainers.image.source="https://github.com/Zeitgleich/TeamCraft" \
      org.opencontainers.image.licenses="AGPL-3.0-or-later"
COPY --from=build /out/teamcraft-bridge /usr/local/bin/teamcraft-bridge
COPY --from=build --chown=65532:65532 /out/data /var/lib/teamcraft-bridge
COPY --from=build --chown=65532:65532 /out/data /var/spool/teamcraft-bridge
# Non-root. The bridge writes its database in the volume at /var/lib/teamcraft-bridge, and the files
# of webhooks while they upload in the volume at /var/spool/teamcraft-bridge (both owned by 65532;
# the spool is narrowed to 0700 at start, and kept apart so files can't fill the database's volume).
# The rest of the filesystem can be read-only.
USER 65532:65532
# Inside a container the endpoints must listen on all interfaces (publish the port on loopback
# only on the host: `-p 127.0.0.1:8088:8088`). `[::]` is dual stack.
ENV TEAMCRAFT_BRIDGE_LISTEN__ADDRS='["[::]:8088"]' \
    TEAMCRAFT_BRIDGE_STORE__PATH=/var/lib/teamcraft-bridge/bridge.db \
    TEAMCRAFT_BRIDGE_FILES__SPOOL_DIR=/var/spool/teamcraft-bridge
VOLUME ["/var/lib/teamcraft-bridge", "/var/spool/teamcraft-bridge"]
EXPOSE 8088/tcp
HEALTHCHECK --interval=30s --timeout=5s --start-period=30s --retries=3 \
  CMD ["/usr/local/bin/teamcraft-bridge", "healthcheck"]
ENTRYPOINT ["/usr/local/bin/teamcraft-bridge"]
