#!/usr/bin/env bash
set -euo pipefail

cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

(
  cd web
  pnpm lint
  pnpm typecheck
  pnpm test
  pnpm build
)
