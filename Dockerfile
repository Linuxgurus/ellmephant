# syntax=docker/dockerfile:1

# ---------- build ----------
# The dependency layer is prebuilt and published to Harbor (see Dockerfile.builder), so a cold
# build skips compiling ~250 crates. CI passes the exact tag (a fingerprint of the dependency set
# plus the build profile) via --build-arg. The default here is deliberately the plain image: a
# build with no arguments is then self-contained and correct, merely slower. For the fast path
# locally, run `make builder-image` once and then `make docker-build`.
ARG BUILDER=harbor.vn.linuxguru.net/dockerhub/library/rust:1-bookworm
FROM ${BUILDER} AS builder

# These MUST match Dockerfile.builder: BOTH the profile and `RUSTFLAGS` are part of cargo's
# dependency fingerprint, so a mismatch here makes cargo rebuild every dependency the image was
# built to provide. `lld` comes from the builder image; this install is for the no-argument build
# above, whose base is a plain `rust:` image carrying no lld of its own.
ENV CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 \
    CARGO_PROFILE_RELEASE_LTO=false
ENV RUSTFLAGS="-C link-arg=-fuse-ld=lld -C target-cpu=x86-64-v3"
RUN command -v ld.lld > /dev/null || (apt-get update \
 && apt-get install -y --no-install-recommends lld \
 && rm -rf /var/lib/apt/lists/*)

WORKDIR /src

# Warm the dependency cache against a stub crate so editing src/ does not rebuild
# ~400 crates. Invalidated only when Cargo.toml / Cargo.lock change.
COPY Cargo.toml Cargo.lock ./
RUN mkdir -p src \
 && printf 'fn main() {}\n' > src/main.rs \
 && printf '\n' > src/lib.rs \
 && cargo build --release --locked \
 && rm -rf src

COPY . .
RUN touch src/main.rs src/lib.rs && cargo build --release --locked

# ---------- runtime ----------
FROM debian:bookworm-slim AS runtime

# ★ A DIGEST IS HONEST AND UNREADABLE (James, 2026-10-24): "hashes don't show version".
# Every image carries its version, revision and source as OCI labels, so Harbor can answer
# "which build is this?" without a lookup table. CI passes all three.
ARG VERSION=dev
ARG REVISION=unknown
ARG SOURCE=https://git.vn.linuxguru.net/soma/ellmephant
LABEL org.opencontainers.image.title="ellmephant" \
      org.opencontainers.image.description="Single-binary, SQLite-backed long-term memory for AI agents" \
      org.opencontainers.image.version="${VERSION}" \
      org.opencontainers.image.revision="${REVISION}" \
      org.opencontainers.image.source="${SOURCE}" \
      org.opencontainers.image.licenses="MIT"

# ca-certificates is only needed for the first-run HuggingFace download; the binary
# itself needs no interpreter, no Python, no Node.
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --create-home --uid 10001 ellmephant

COPY --from=builder /src/target/release/ellmephant /usr/local/bin/ellmephant

# The MCP server serves Streamable HTTP on a port by default; bind all interfaces so the port
# is reachable from outside the container (localhost is the safer default off Docker).
# `ellmephant` at info (startup, writes, searches, encoder load), `rmcp` at info (client
# session lifecycle); `warn` is the default for everything else.
ENV ELLMEPHANT_HOME=/data \
    RUST_LOG=ellmephant=info,rmcp=info,warn \
    ELLMEPHANT_MCP_HOST=0.0.0.0 \
    ELLMEPHANT_MCP_PORT=8888
RUN install -d -o ellmephant -g ellmephant /data
VOLUME ["/data"]
USER ellmephant

EXPOSE 8888

# Liveness only: `doctor` opens/migrates the store (a write) on every poll, which is both
# wasted work and a failure on a read-only volume.
HEALTHCHECK --interval=30s --timeout=5s --retries=3 CMD ["ellmephant", "--version"]

ENTRYPOINT ["ellmephant"]
# Default to the MCP server on `ELLMEPHANT_MCP_PORT`; use `mcp --stdio` for the stdio transport.
CMD ["mcp"]
