# syntax=docker/dockerfile:1

# ---------- build stage ----------
FROM rust:1-bookworm AS build
WORKDIR /src

# Cache dependency compilation using only manifests first where possible; keep it simple
# and correct: copy the workspace and build the single binary in release mode.
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
# BuildKit caches keep repeated rebuilds fast (target dir lives in the cache mount and the
# final binary is copied out into this layer so it survives into the runtime stage).
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p ai-harness --bin ai-harness \
    && cp /src/target/release/ai-harness /usr/local/bin/ai-harness

# ---------- runtime stage ----------
FROM debian:bookworm-slim

ENV DEBIAN_FRONTEND=noninteractive \
    PYTHONUNBUFFERED=1

RUN apt-get update && apt-get install -y --no-install-recommends \
        ca-certificates \
        curl \
        wget \
        jq \
        git \
        less \
        vim-tiny \
        procps \
        psmisc \
        iproute2 \
        dnsutils \
        netcat-openbsd \
        openssl \
        sqlite3 \
        file \
        unzip \
        zip \
        tar \
        xz-utils \
        python3 \
        python3-pip \
        python3-venv \
        python3-dev \
        build-essential \
        gcc \
        gdb \
        strace \
        binutils \
        nmap \
        sqlmap \
        ffuf \
        gobuster \
        dirb \
        whatweb \
        hydra \
        smbclient \
        tcpdump \
        libpcap0.8 \
        nodejs \
        npm \
    && rm -rf /var/lib/apt/lists/*

# Common Python tooling for web / crypto / pwn challenges. Keep versions unpinned here;
# images are rebuilt when the harness is rebuilt.
RUN pip3 install --no-cache-dir --break-system-packages \
        requests \
        pycryptodome \
        pwntools

WORKDIR /app
COPY --from=build /usr/local/bin/ai-harness /usr/local/bin/ai-harness
COPY profiles /app/profiles
COPY policy.toml policy.tsecbench.toml /app/
COPY deploy/tsecbench/entrypoint.sh /usr/local/bin/entrypoint.sh
RUN chmod +x /usr/local/bin/entrypoint.sh && mkdir -p /workspace

# The agent's working directory. Snapshots and artifacts land under /workspace/.harness.
WORKDIR /workspace
ENV HOME=/root

ENTRYPOINT ["/usr/local/bin/entrypoint.sh"]
