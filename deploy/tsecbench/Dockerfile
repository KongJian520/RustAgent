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
FROM archlinux:latest

ENV PYTHONUNBUFFERED=1

# Arch's official extra repo ships Ghidra 12.2 + a compatible JDK, so no manual
# Adoptium JDK download is needed. dirb/whatweb are intentionally omitted.
RUN pacman -Syu --noconfirm --needed \
        ca-certificates curl wget jq git less vim procps-ng psmisc iproute2 bind \
        openbsd-netcat openssl sqlite file unzip zip tar xz python python-pip \
        python-virtualenv base-devel gcc gdb strace binutils nmap sqlmap gobuster \
        hydra smbclient tcpdump libpcap nodejs npm binwalk 7zip ghidra jdk-openjdk \
        python-requests python-pycryptodome python-pwntools \
    && pacman -Scc --noconfirm

# Offline tooling that the model should never have to download mid-challenge:
# feroxbuster, ffuf, and a curated SecLists subset. Ghidra/JDK come from pacman above.
ARG TARGETARCH
RUN set -eux; \
    case "${TARGETARCH}" in \
        amd64) ferox_arch=x86_64; ffuf_arch=amd64 ;; \
        arm64) ferox_arch=aarch64; ffuf_arch=arm64 ;; \
        *) echo "unsupported TARGETARCH=${TARGETARCH}"; exit 1 ;; \
    esac; \
    curl -fsSL "https://github.com/epi052/feroxbuster/releases/download/v2.14.0/${ferox_arch}-linux-feroxbuster.zip" -o /tmp/feroxbuster.zip; \
    unzip -q /tmp/feroxbuster.zip -d /usr/local/bin; \
    chmod +x /usr/local/bin/feroxbuster; \
    rm -f /tmp/feroxbuster.zip; \
    curl -fsSL "https://github.com/ffuf/ffuf/releases/download/v2.3.0/ffuf_2.3.0_linux_${ffuf_arch}.tar.gz" -o /tmp/ffuf.tar.gz; \
    tar -xzf /tmp/ffuf.tar.gz -C /usr/local/bin ffuf; \
    chmod +x /usr/local/bin/ffuf; \
    rm -f /tmp/ffuf.tar.gz; \
    ln -sf /opt/ghidra/support/analyzeHeadless /usr/local/bin/analyzeHeadless; \
    git clone --depth 1 --filter=blob:none --sparse https://github.com/danielmiessler/SecLists.git /usr/share/seclists; \
    cd /usr/share/seclists; \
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
        '/Passwords/Common-Credentials/Language-Specific/Chinese-common-password-list-top-100000.txt'; \
    rm -rf .git; \
    chmod -R a-w /usr/share/seclists /opt/ghidra

ENV GHIDRA_HOME=/opt/ghidra \
    SECLISTS_DIR=/usr/share/seclists \
    PATH="/opt/ghidra/support:${PATH}"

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
