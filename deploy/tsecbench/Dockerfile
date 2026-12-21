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
# NixOS/nix official image is multi-arch (aarch64-linux included), avoiding the
# amd64-only archlinux official image. All tools and the Rust binary are built from
# the same nixpkgs revision so glibc/loader paths match.
FROM nixos/nix:latest

RUN mkdir -p /src /usr/local/bin
# Copy explicit inputs (not the whole repo incl. Dockerfile) so Dockerfile-only edits
# don't invalidate the expensive Nix tool/Rust build cache layers.
COPY Cargo.toml Cargo.lock flake.nix flake.lock ./
COPY crates ./crates
WORKDIR /src

# Build in separate layers: if the Rust build needs another iteration, the large
# prebuilt tool closure (Ghidra/JDK/python/etc.) stays in the Docker cache.
RUN nix --extra-experimental-features 'nix-command flakes' build .#tools -o /tools
RUN nix --extra-experimental-features 'nix-command flakes' build .#ai-harness -o /ai
RUN nix --extra-experimental-features 'nix-command flakes' build .#runtime -o /result \
    && ln -sf /result/bin/ai-harness /usr/local/bin/ai-harness \
    && ln -sf /result/bin/ghidra-analyzeHeadless /usr/local/bin/analyzeHeadless

ENV PATH="/result/bin:/usr/local/bin:${PATH}" \
    SSL_CERT_FILE="/result/etc/ssl/certs/ca-bundle.crt" \
    GIT_SSL_CAINFO="/result/etc/ssl/certs/ca-bundle.crt" \
    SECLISTS_DIR="/usr/share/seclists" \
    GHIDRA_HOME="/result"

# Curated SecLists subset (read-only in the nix-image sense: store paths are immutable;
# the copied wordlists are made a-w below). nixos/nix is a minimal image with no /usr/share.
RUN mkdir -p /usr/share/seclists && \
    git clone --depth 1 --filter=blob:none --sparse https://github.com/danielmiessler/SecLists.git /usr/share/seclists && \
    cd /usr/share/seclists && \
    git sparse-checkout set --no-cone \
        '/Discovery/Web-Content/common.txt' \
        '/Discovery/Web-Content/common_directories.txt' \
        '/Discovery/Web-Content/raft-small-directories.txt' \
        '/Discovery/Web-Content/raft-small-words.txt' \
        '/Discovery/Web-Content/raft-medium-directories.txt' \
        '/Discovery/Web-Content/raft-medium-words.txt' \
        '/Discovery/Web-Content/raft-medium-files.txt' \
        '/Discovery/Web-Content/raft-medium-extensions.txt' \
        '/Discovery/Web-Content/DirBuster-2007_directory-list-2.3-small.txt' \
        '/Discovery/Web-Content/DirBuster-2007_directory-list-2.3-medium.txt' \
        '/Discovery/Web-Content/burp-parameter-names.txt' \
        '/Passwords/Common-Credentials/10k-most-common.txt' \
        '/Passwords/Common-Credentials/100k-most-used-passwords-NCSC.txt' \
        '/Passwords/Common-Credentials/Language-Specific/Chinese-common-password-list-top-100000.txt' && \
    rm -rf .git && chmod -R a-w /usr/share/seclists

WORKDIR /app
COPY profiles /app/profiles
COPY policy.toml policy.tsecbench.toml /app/
COPY deploy/tsecbench/entrypoint.sh /usr/local/bin/entrypoint.sh
RUN chmod +x /usr/local/bin/entrypoint.sh

WORKDIR /workspace
ENV HOME=/root

ENTRYPOINT ["/usr/local/bin/entrypoint.sh"]
