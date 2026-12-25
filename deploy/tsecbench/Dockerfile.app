ARG BASE_IMAGE=tsecbench-base:v1
# Optional build provenance. Pass --build-arg GIT_SHA=$(git rev-parse HEAD);
# an unset/empty value is filtered out by TSecBenchSummary and serialized as null.
ARG GIT_SHA=

# bookworm glibc (2.36) < kali-rolling glibc (2.40+)，原生向下兼容，无需 musl
FROM rust:1-bookworm AS build
WORKDIR /src

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY domains/cyber/crates ./domains/cyber/crates

ENV CARGO_REGISTRIES_CRATES_IO_PROTOCOL=sparse \
    CARGO_SOURCE_CRATES_IO_REPLACE_WITH=cernet \
    CARGO_SOURCE_CERNET_REGISTRY="sparse+https://mirrors.cernet.edu.cn/crates.io-index/"

# Build only the headless `tsecbench-runner` binary (zero axum / tower-http / web server deps).
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p tsecbench-cli --bin tsecbench-runner \
    && cp /src/target/release/tsecbench-runner /tsecbench-runner

# ---------- runtime stage ----------
FROM ${BASE_IMAGE}
ARG GIT_SHA
LABEL org.opencontainers.image.revision="${GIT_SHA}"
ENV GIT_SHA="${GIT_SHA}"

COPY --from=build /tsecbench-runner /usr/local/bin/tsecbench-runner

WORKDIR /app
COPY profiles /app/profiles
COPY policy.toml policy.tsecbench.toml /app/
COPY deploy/tsecbench/entrypoint.sh /usr/local/bin/entrypoint.sh
RUN chmod +x /usr/local/bin/entrypoint.sh

WORKDIR /workspace
ENTRYPOINT ["/usr/local/bin/entrypoint.sh"]
