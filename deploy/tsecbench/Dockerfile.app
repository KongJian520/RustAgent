# syntax=docker/dockerfile:1.7
ARG BASE_IMAGE=tsecbench-base:v1
FROM --platform=$BUILDPLATFORM rust:1-bookworm AS build
ARG TARGETARCH

# rusqlite bundled 需要 C 编译器配合 musl-gcc
RUN apt-get update && apt-get install -y --no-install-recommends musl-tools gcc \
    && rm -rf /var/lib/apt/lists/*

RUN case "$TARGETARCH" in \
    amd64) echo "x86_64-unknown-linux-musl" > /tmp/rust_target ;; \
    arm64) echo "aarch64-unknown-linux-musl" > /tmp/rust_target ;; \
    *) echo "Unsupported TARGETARCH: $TARGETARCH" >&2; exit 1 ;; \
    esac \
    && rustup target add "$(cat /tmp/rust_target)"

WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates

RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/src/target \
    TARGET="$(cat /tmp/rust_target)" && \
    CC_TARGET="$(echo "$TARGET" | tr '-' '_')" && \
    export "CC_${CC_TARGET}=musl-gcc" && \
    cargo build --release --locked --target "$TARGET" -p ai-harness --bin ai-harness && \
    cp "/src/target/${TARGET}/release/ai-harness" /ai-harness

# ---------- runtime stage ----------
FROM ${BASE_IMAGE}

COPY --from=build /ai-harness /usr/local/bin/ai-harness

WORKDIR /app
COPY profiles /app/profiles
COPY policy.toml policy.tsecbench.toml /app/
COPY deploy/tsecbench/entrypoint.sh /usr/local/bin/entrypoint.sh
RUN chmod +x /usr/local/bin/entrypoint.sh

WORKDIR /workspace
ENTRYPOINT ["/usr/local/bin/entrypoint.sh"]
